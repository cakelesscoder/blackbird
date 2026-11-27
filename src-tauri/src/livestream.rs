//! Live stream of the master mix as an endless 16-bit WAV over HTTP, for casting
//! to a speaker and for "listen on this phone" in the share page.
//!
//! The audio thread pushes samples into a lock-free ring (only while someone is
//! listening); a pump thread turns them into PCM bytes and fans them out to
//! every listener. A slow listener just misses chunks; it never stalls the others.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;

use crate::player::Core;

type Chunk = Arc<Vec<u8>>;

/// Seconds of audio a new listener gets straight away.
const BACKLOG_SECS: usize = 3;

#[derive(Default)]
pub struct Hub {
    listeners: Mutex<Vec<SyncSender<Chunk>>>,
    pumping: AtomicBool,
    /// Keep the stream (and its backlog) running with nobody connected yet, e.g. while a
    /// speaker is being set up, so it gets a full cushion the moment it connects.
    holders: std::sync::atomic::AtomicUsize,
    /// The last ~3 s, sent to a new listener straight away so it starts with a cushion
    /// and Wi-Fi hiccups don't drain its buffer (the stream only ever arrives in real time).
    recent: Mutex<std::collections::VecDeque<Chunk>>,
}

impl Hub {
    pub fn listeners(&self) -> usize {
        self.listeners.lock().len()
    }

    /// Start receiving the mix. Returns the WAV stream reader (header first).
    pub fn subscribe(core: &Arc<Core>) -> LiveReader {
        let rate = core.engine.lock().out_rate;
        // ~2.7 s of 20 ms chunks queued per listener before we start dropping.
        let (tx, rx) = sync_channel(512);
        core.live.listeners.lock().push(tx);
        ensure_pump(core, rate);
        let mut buf = wav_header(rate);
        for c in core.live.recent.lock().iter() {
            buf.extend_from_slice(c);
        }
        LiveReader { buf, pos: 0, rx }
    }
}

/// Keeps the stream running while alive (see `Hub::holders`).
pub struct Hold(Arc<Core>);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.live.holders.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Hub {
    pub fn hold(core: &Arc<Core>) -> Hold {
        core.live.holders.fetch_add(1, Ordering::AcqRel);
        let rate = core.engine.lock().out_rate;
        ensure_pump(core, rate);
        Hold(core.clone())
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

fn pump(core: Arc<Core>, rate: u32) {
    let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(rate as usize * 2);
    core.engine.lock().broadcast = Some(prod);
    loop {
        std::thread::sleep(Duration::from_millis(20));
        let n = cons.slots() & !1;
        if n > 0 {
            let mut bytes = Vec::with_capacity(n * 2);
            if cons.slots() >= rate as usize * 2 - 64 {
                eprintln!("livestream: engine ring overflowed (pump stalled)");
            }
            if let Ok(chunk) = cons.read_chunk(n) {
                let (a, b) = chunk.as_slices();
                for &x in a.iter().chain(b) {
                    bytes.extend_from_slice(&((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
                }
                chunk.commit_all();
            }
            let chunk = Arc::new(bytes);
            {
                let mut r = core.live.recent.lock();
                r.push_back(chunk.clone());
                let limit = rate as usize * 4 * BACKLOG_SECS;
                let mut total: usize = r.iter().map(|c| c.len()).sum();
                while total > limit {
                    total -= r.pop_front().map_or(0, |c| c.len());
                }
            }
            let mut full = 0;
            core.live.listeners.lock().retain(|tx| match tx.try_send(chunk.clone()) {
                Err(TrySendError::Disconnected(_)) => false,
                Err(TrySendError::Full(_)) => {
                    full += 1;
                    true
                }
                Ok(()) => true,
            });
            if full > 0 {
                eprintln!("livestream: dropped a chunk for {full} slow listener(s)");
            }
        }
        let l = core.live.listeners.lock();
        if l.is_empty() && core.live.holders.load(Ordering::Acquire) == 0 {
            core.engine.lock().broadcast = None;
            core.live.recent.lock().clear();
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
}

impl Read for LiveReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pos >= self.buf.len() {
            match self.rx.recv_timeout(Duration::from_secs(10)) {
                Ok(c) => {
                    self.buf = c.to_vec();
                    self.pos = 0;
                }
                // No audio for 10 s (output device gone?) or the hub dropped us: end the stream.
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}
