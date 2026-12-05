//! Live stream of the master mix over HTTP, for casting to a speaker and for
//! "listen on this phone" in the share page.
//!
//! The audio thread pushes samples into a lock-free ring (only while the stream
//! is wanted); a pump thread encodes them and fans the bytes out to every
//! listener. Two formats: MP3 (256 kbit/s CBR, what Cast devices and phones
//! handle best, ~1/5 of the bandwidth) and raw 16-bit WAV. A slow listener
//! just misses chunks; it never stalls the others.

use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;

use crate::player::Core;

type Chunk = Arc<Vec<u8>>;

/// Most audio a new listener can be given straight away (see `subscribe`).
const BACKLOG_SECS: usize = 7;
const MP3_KBPS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Mp3,
    Wav,
}

#[derive(Default)]
pub struct Hub {
    listeners: Mutex<Vec<(Format, SyncSender<Chunk>)>>,
    pumping: AtomicBool,
    /// Keep the stream (and its backlog) running with nobody connected yet, e.g.
    /// while a speaker is being set up, so it gets a full cushion when it connects.
    holders: AtomicUsize,
    recent_mp3: Mutex<std::collections::VecDeque<Chunk>>,
    recent_wav: Mutex<std::collections::VecDeque<Chunk>>,
    /// Bytes handed to each tagged connection (`cid`), so the cast session can work out
    /// how far behind live the speaker is.
    sent: Mutex<std::collections::HashMap<String, Arc<std::sync::atomic::AtomicU64>>>,
}

/// MP3 bytes per second of audio.
pub const MP3_BYTES_PER_SEC: f64 = (MP3_KBPS * 1000 / 8) as f64;

impl Hub {
    pub fn listeners(&self) -> usize {
        self.listeners.lock().len()
    }

    /// Start receiving the mix. Returns the stream reader. `backlog` seconds of recent
    /// audio are sent first: more means a full buffer straight away (smooth on shaky
    /// Wi-Fi), less means the listener runs closer to live (controls feel quicker).
    /// `max_lag`: if more than this many seconds pile up waiting to be sent (the listener
    /// stalled), skip ahead so it stays close to live instead of drifting further behind.
    pub fn subscribe(core: &Arc<Core>, fmt: Format, backlog: f32, max_lag: f32, cid: Option<String>) -> LiveReader {
        let rate = core.engine.lock().out_rate;
        // ~10 s of chunks queued per listener before we start dropping.
        let (tx, rx) = sync_channel(512);
        let mut buf = match fmt {
            Format::Wav => wav_header(rate),
            Format::Mp3 => Vec::new(),
        };
        {
            // Take the backlog and register under the listeners lock (the pump updates
            // both under it), so nothing is missed or sent twice.
            let mut l = core.live.listeners.lock();
            let recent = match fmt {
                Format::Mp3 => core.live.recent_mp3.lock(),
                Format::Wav => core.live.recent_wav.lock(),
            };
            let per_sec = match fmt {
                Format::Mp3 => MP3_KBPS * 1000 / 8,
                Format::Wav => rate as usize * 4,
            };
            let want = (backlog.clamp(0.0, BACKLOG_SECS as f32) * per_sec as f32) as usize;
            let mut have = 0;
            let start = recent.iter().rev().position(|c| {
                have += c.len();
                have >= want
            });
            let skip = match start {
                Some(k) => recent.len() - 1 - k,
                None => 0,
            };
            if want > 0 {
                for c in recent.iter().skip(skip) {
                    buf.extend_from_slice(c);
                }
            }
            drop(recent);
            l.push((fmt, tx));
        }
        ensure_pump(core, rate);
        let per_sec = match fmt {
            Format::Mp3 => MP3_BYTES_PER_SEC,
            Format::Wav => rate as f64 * 4.0,
        };
        let sent = cid.map(|c| {
            let a = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let mut m = core.live.sent.lock();
            if m.len() > 16 {
                m.clear();
            }
            m.insert(c, a.clone());
            a
        });
        LiveReader { buf, pos: 0, rx, max_pending: (max_lag.max(0.3) as f64 * per_sec) as usize, sent }
    }

    /// Bytes sent so far on the connection tagged `cid` (None until it connects).
    pub fn sent_bytes(&self, cid: &str) -> Option<u64> {
        self.sent.lock().get(cid).map(|a| a.load(Ordering::Relaxed))
    }

    pub fn hold(core: &Arc<Core>) -> Hold {
        core.live.holders.fetch_add(1, Ordering::AcqRel);
        let rate = core.engine.lock().out_rate;
        ensure_pump(core, rate);
        Hold(core.clone())
    }
}

/// Keeps the stream running while alive (see `Hub::holders`).
pub struct Hold(Arc<Core>);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.live.holders.fetch_sub(1, Ordering::AcqRel);
    }
}

fn ensure_pump(core: &Arc<Core>, rate: u32) {
    if !core.live.pumping.swap(true, Ordering::AcqRel) {
        let core = core.clone();
        std::thread::Builder::new()
            .name("livestream".into())
            .spawn(move || pump(core, rate))
            .expect("spawn livestream");
    }
}

fn mp3_encoder(rate: u32) -> Option<mp3lame_encoder::Encoder> {
    use mp3lame_encoder::{Bitrate, Builder, Mode, Quality};
    let mut b = Builder::new()?;
    b.set_num_channels(2).ok()?;
    b.set_sample_rate(rate).ok()?;
    b.set_brate(Bitrate::Kbps256).ok()?;
    b.set_mode(Mode::JointStereo).ok()?;
    b.set_quality(Quality::Good).ok()?;
    b.build().ok()
}

fn push_recent(q: &Mutex<std::collections::VecDeque<Chunk>>, c: &Chunk, limit: usize) {
    let mut r = q.lock();
    r.push_back(c.clone());
    let mut total: usize = r.iter().map(|c| c.len()).sum();
    while total > limit {
        total -= r.pop_front().map_or(0, |c| c.len());
    }
}

fn pump(core: Arc<Core>, rate: u32) {
    let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(rate as usize * 2);
    core.engine.lock().broadcast = Some(prod);
    let mut enc = mp3_encoder(rate);
    if enc.is_none() {
        eprintln!("livestream: MP3 encoder unavailable");
    }
    let mut pcm: Vec<i16> = Vec::new();
    loop {
        std::thread::sleep(Duration::from_millis(20));
        let n = cons.slots() & !1;
        if n > 0 {
            if cons.slots() >= rate as usize * 2 - 64 {
                eprintln!("livestream: engine ring overflowed (pump stalled)");
            }
            pcm.clear();
            if let Ok(chunk) = cons.read_chunk(n) {
                let (a, b) = chunk.as_slices();
                pcm.extend(a.iter().chain(b).map(|&x| (x.clamp(-1.0, 1.0) * 32767.0) as i16));
                chunk.commit_all();
            }
            let wav: Chunk = Arc::new(pcm.iter().flat_map(|s| s.to_le_bytes()).collect());
            let mp3: Option<Chunk> = enc.as_mut().and_then(|e| {
                let mut out = Vec::with_capacity(mp3lame_encoder::max_required_buffer_size(pcm.len() / 2));
                e.encode_to_vec(mp3lame_encoder::InterleavedPcm(&pcm[..]), &mut out).ok()?;
                (!out.is_empty()).then(|| Arc::new(out))
            });
            let mut l = core.live.listeners.lock();
            push_recent(&core.live.recent_wav, &wav, rate as usize * 4 * BACKLOG_SECS);
            if let Some(m) = &mp3 {
                push_recent(&core.live.recent_mp3, m, MP3_KBPS * 1000 / 8 * BACKLOG_SECS);
            }
            let mut full = 0;
            l.retain(|(fmt, tx)| {
                let c = match fmt {
                    Format::Wav => &wav,
                    Format::Mp3 => match &mp3 {
                        Some(m) => m,
                        None => return true, // the encoder is still filling a frame
                    },
                };
                match tx.try_send(c.clone()) {
                    Err(TrySendError::Disconnected(_)) => false,
                    Err(TrySendError::Full(_)) => {
                        full += 1;
                        true
                    }
                    Ok(()) => true,
                }
            });
            if full > 0 {
                eprintln!("livestream: dropped audio for {full} slow listener(s)");
            }
        }
        let l = core.live.listeners.lock();
        if l.is_empty() && core.live.holders.load(Ordering::Acquire) == 0 {
            core.engine.lock().broadcast = None;
            core.live.recent_wav.lock().clear();
            core.live.recent_mp3.lock().clear();
            core.live.pumping.store(false, Ordering::Release);
            return;
        }
    }
}

/// An endless WAV header: sizes set to the maximum, which players treat as "until the stream ends".
fn wav_header(rate: u32) -> Vec<u8> {
    let mut h = Vec::with_capacity(44);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&u32::MAX.to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&1u16.to_le_bytes()); // PCM
    h.extend_from_slice(&2u16.to_le_bytes()); // stereo
    h.extend_from_slice(&rate.to_le_bytes());
    h.extend_from_slice(&(rate * 4).to_le_bytes());
    h.extend_from_slice(&4u16.to_le_bytes());
    h.extend_from_slice(&16u16.to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&(u32::MAX - 36).to_le_bytes());
    h
}

pub struct LiveReader {
    buf: Vec<u8>,
    pos: usize,
    rx: Receiver<Chunk>,
    /// Most bytes allowed to wait for this listener before we skip ahead.
    max_pending: usize,
    sent: Option<Arc<std::sync::atomic::AtomicU64>>,
}

impl Read for LiveReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pos >= self.buf.len() {
            match self.rx.recv_timeout(Duration::from_secs(10)) {
                Ok(c) => {
                    // Take everything that's waiting. If the listener stalled and a lot piled
                    // up, drop the oldest so it rejoins close to live (a skip, not a growing delay).
                    let mut chunks = vec![c];
                    while let Ok(more) = self.rx.try_recv() {
                        chunks.push(more);
                    }
                    let mut total: usize = chunks.iter().map(|c| c.len()).sum();
                    let mut skip = 0;
                    if total > self.max_pending {
                        while total > self.max_pending / 2 && skip + 1 < chunks.len() {
                            total -= chunks[skip].len();
                            skip += 1;
                        }
                    }
                    self.buf = chunks[skip..].iter().flat_map(|c| c.iter().copied()).collect();
                    self.pos = 0;
                }
                // No audio for 10 s (output device gone?) or the hub dropped us: end the stream.
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        if let Some(s) = &self.sent {
            s.fetch_add(n as u64, Ordering::Relaxed);
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_listener_skips_ahead_to_near_live() {
        let (tx, rx) = sync_channel(512);
        let per_sec = MP3_BYTES_PER_SEC as usize;
        // 3 s piled up in 100 ms chunks, each tagged with its index.
        for i in 0..30u8 {
            tx.send(Arc::new(vec![i; per_sec / 10])).unwrap();
        }
        let mut r = LiveReader { buf: Vec::new(), pos: 0, rx, max_pending: (0.8 * MP3_BYTES_PER_SEC) as usize, sent: None };
        let mut out = vec![0u8; 1 << 20];
        let n = r.read(&mut out).unwrap();
        let secs = n as f64 / MP3_BYTES_PER_SEC;
        assert!(secs <= 0.8 && secs >= 0.3, "kept {secs:.2} s");
        // What's kept is the newest audio.
        assert_eq!(out[n - 1], 29);
    }

    #[test]
    fn keeping_up_listener_loses_nothing() {
        let (tx, rx) = sync_channel(512);
        for i in 0..3u8 {
            tx.send(Arc::new(vec![i; 1000])).unwrap();
        }
        let mut r = LiveReader { buf: Vec::new(), pos: 0, rx, max_pending: (0.8 * MP3_BYTES_PER_SEC) as usize, sent: None };
        let mut out = vec![0u8; 10000];
        assert_eq!(r.read(&mut out).unwrap(), 3000);
    }
}
