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

/// What came back: its type (the server may transcode) and how fast it's arriving.
pub struct NetInfo {
    pub content_type: String,
    started: std::time::Instant,
}

pub struct NetBuf {
    state: Mutex<Shared>,
    cond: Condvar,
    total: Option<u64>,
    cancelled: Arc<AtomicBool>,
    /// This reader alone was dropped (a speed probe that lost to a transcode).
    aborted: AtomicBool,
}

pub struct NetReader {
    pub info: NetInfo,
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
    let mut resp = match client.get(url).send().and_then(|r| r.error_for_status()) {
        Ok(r) => r,
        Err(e) => {
            let e = anyhow::Error::new(e);
            crate::netstate::report_err(&e);
            return Err(e);
        }
    };
    crate::netstate::report_ok();
    let content_type = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    {
        // Subsonic reports errors as JSON/XML with a 200.
        let ct = content_type.as_str();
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
        aborted: AtomicBool::new(false),
    });
    let writer = buf.clone();
    let started = std::time::Instant::now();
    std::thread::Builder::new()
        .name("net-fetch".into())
        .spawn(move || {
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                if writer.cancelled.load(Ordering::Relaxed) || writer.aborted.load(Ordering::Relaxed) {
                    let mut s = writer.state.lock();
                    s.error = Some("cancelled".into());
                    s.done = true;
                    break;
                }
                match resp.read(&mut chunk) {
                    Ok(0) => {
                        let got = {
                            let mut s = writer.state.lock();
                            s.done = true;
                            s.data.len() as u64
                        };
                        crate::netstate::record_throughput(got, started.elapsed().as_secs_f64());
                        break;
                    }
                    Ok(n) => writer.state.lock().data.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        crate::netstate::report_err(&anyhow::Error::new(io::Error::new(e.kind(), e.to_string())));
                        crate::netstate::suspect();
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
    Ok(NetReader { info: NetInfo { content_type, started }, buf, pos: 0, trace: std::env::var_os("DECKIFY_TRACE").map(|_| std::time::Instant::now()) })
}

impl NetReader {
    /// How fast the stream is arriving (kbit/s): waits until `bytes` have come in, the stream
    /// ends, or `max` has passed. None when too little arrived to tell.
    pub fn probe_kbps(&self, bytes: u64, max: Duration) -> Option<f64> {
        let deadline = std::time::Instant::now() + max;
        let mut s = self.buf.state.lock();
        while (s.data.len() as u64) < bytes && !s.done && std::time::Instant::now() < deadline {
            if self.buf.cancelled.load(Ordering::Relaxed) {
                return None;
            }
            self.buf.cond.wait_for(&mut s, Duration::from_millis(50));
        }
        let got = s.data.len() as u64;
        let secs = self.info.started.elapsed().as_secs_f64();
        drop(s);
        // All of a short file arrived: at least this fast.
        if got < 64 * 1024 {
            return None;
        }
        Some(got as f64 * 8.0 / 1000.0 / secs.max(0.01))
    }

    /// Stop fetching (this reader only).
    pub fn abort(&self) {
        self.buf.aborted.store(true, Ordering::Relaxed);
    }

    /// The file extension that matches what the server sent (a transcode is MP3).
    pub fn ext_hint(&self) -> Option<&'static str> {
        let ct = self.info.content_type.as_str();
        if ct.contains("mpeg") || ct.contains("mp3") {
            Some("mp3")
        } else if ct.contains("aac") || ct.contains("mp4") {
            Some("m4a")
        } else if ct.contains("ogg") {
            Some("ogg")
        } else if ct.contains("flac") {
            Some("flac")
        } else {
            None
        }
    }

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
