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

#[derive(Default)]
pub struct Hub {
    listeners: Mutex<Vec<SyncSender<Chunk>>>,
    pumping: AtomicBool,
    /// The last ~0.6 s, so a new listener (a speaker reconnecting) starts with a full buffer.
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
        let (tx, rx) = sync_channel(128);
        core.live.listeners.lock().push(tx);
        if !core.live.pumping.swap(true, Ordering::AcqRel) {
            let core = core.clone();
            std::thread::Builder::new()
                .name("livestream".into())
                .spawn(move || pump(core, rate))
                .expect("spawn livestream");
        }
        let mut buf = wav_header(rate);
        for c in core.live.recent.lock().iter() {
            buf.extend_from_slice(c);
        }
        LiveReader { buf, pos: 0, rx }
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
                while r.len() > 30 {
                    r.pop_front();
                }
            }
            core.live.listeners.lock().retain(|tx| !matches!(tx.try_send(chunk.clone()), Err(TrySendError::Disconnected(_))));
        }
        let l = core.live.listeners.lock();
        if l.is_empty() {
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
