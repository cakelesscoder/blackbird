//! Progressive HTTP media source: a background thread downloads into a growing
//! buffer while symphonia reads from it, blocking only when it gets ahead of the
//! network.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::{Condvar, Mutex};
use symphonia::core::io::MediaSource;

struct Shared {
    data: Vec<u8>,
    done: bool,
    error: Option<String>,
}

pub struct NetBuf {
    state: Mutex<Shared>,
    cond: Condvar,
    total: Option<u64>,
    cancelled: Arc<AtomicBool>,
}

pub struct NetReader {
    buf: Arc<NetBuf>,
    pos: u64,
    trace: Option<std::time::Instant>,
}

/// Start downloading `url`. Returns once response headers have arrived.
pub fn open(url: &str, cancelled: Arc<AtomicBool>) -> anyhow::Result<NetReader> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(None)
        .build()?;
    let mut resp = client.get(url).send()?.error_for_status()?;
    if let Some(ct) = resp.headers().get(reqwest::header::CONTENT_TYPE) {
        // Subsonic reports errors as JSON/XML with a 200.
        let ct = ct.to_str().unwrap_or("");
        if ct.contains("json") || ct.contains("xml") {
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("server returned an error instead of audio: {}", body.chars().take(200).collect::<String>());
        }
    }
    let total = resp.content_length();
    let buf = Arc::new(NetBuf {
        state: Mutex::new(Shared {
            data: Vec::with_capacity(total.unwrap_or(8 << 20) as usize),
            done: false,
            error: None,
        }),
        cond: Condvar::new(),
        total,
        cancelled,
    });
    let writer = buf.clone();
    std::thread::Builder::new()
        .name("net-fetch".into())
        .spawn(move || {
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                if writer.cancelled.load(Ordering::Relaxed) {
                    let mut s = writer.state.lock();
                    s.error = Some("cancelled".into());
                    s.done = true;
                    break;
                }
                match resp.read(&mut chunk) {
                    Ok(0) => {
                        writer.state.lock().done = true;
                        break;
                    }
                    Ok(n) => writer.state.lock().data.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let mut s = writer.state.lock();
                        s.error = Some(e.to_string());
                        s.done = true;
                        break;
                    }
                }
                writer.cond.notify_all();
            }
            writer.cond.notify_all();
        })?;
    Ok(NetReader { buf, pos: 0, trace: std::env::var_os("DECKDROME_TRACE").map(|_| std::time::Instant::now()) })
}

impl NetReader {
    /// Block until `want` bytes are available (or the stream ends). Returns available length.
    fn wait_for(&self, want: u64) -> io::Result<u64> {
        let mut s = self.buf.state.lock();
        loop {
            let len = s.data.len() as u64;
            if len >= want || s.done {
                if let Some(e) = &s.error {
                    if len < want {
                        return Err(io::Error::other(e.clone()));
                    }
                }
                return Ok(len);
            }
            if self.buf.cancelled.load(Ordering::Relaxed) {
                return Err(io::Error::other("cancelled"));
            }
            self.buf.cond.wait_for(&mut s, Duration::from_millis(200));
        }
    }
}

impl Read for NetReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let avail = self.wait_for(self.pos + 1)?;
        if let Some(t) = self.trace {
            eprintln!("[net {:>6}ms] read @{} len {}", t.elapsed().as_millis(), self.pos, out.len());
        }
        if self.pos >= avail {
            return Ok(0);
        }
        let s = self.buf.state.lock();
        let start = self.pos as usize;
        let n = out.len().min(s.data.len() - start);
        out[..n].copy_from_slice(&s.data[start..start + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for NetReader {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let target = match from {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => {
                let len = match self.buf.total {
                    Some(t) => t,
                    None => self.wait_for(u64::MAX)?,
                };
                len as i64 + d
            }
        };
        if let Some(t) = self.trace {
            eprintln!("[net {:>6}ms] seek {:?} -> {}", t.elapsed().as_millis(), from, target);
        }
        if target < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek before start"));
        }
        self.pos = target as u64;
        Ok(self.pos)
    }
}

impl MediaSource for NetReader {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.buf.total
    }
}
