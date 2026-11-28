//! Stem separation (vocals / drums / bass / everything else), done locally with
//! HTDemucs (MIT licence) through ONNX Runtime, then cached on disk.
//!
//! Separation runs on the CPU in 7.8 s chunks with overlapping cross-faded
//! edges, at about half real time and ~1 GB of memory (graph optimisation is
//! off: with it on, ONNX Runtime briefly needs ~5 GB to prepare this model).
//!
//! Only vocals, drums and bass are stored (16-bit, 44.1 kHz). The fourth stem
//! is the original minus those three, so with every stem at full the deck
//! plays the untouched original, and the cache is a quarter smaller. The cache
//! file is memory-mapped, so a deck's stems cost no RAM to speak of.

use std::io::{BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, bail, Context};

use super::track::TrackBuffer;

pub const MODEL_URL: &str = "https://huggingface.co/StemSplitio/htdemucs-onnx/resolve/main/htdemucs_fp16weights.onnx";
pub const MODEL_BYTES: u64 = 165_612_636;
const MODEL_SHA256: &str = "d05c269d0178d2a72ad484b10b11dd370193fc923201c3b27a99f848745db70a";
/// The model works on 343 980-sample (7.8 s) chunks of 44.1 kHz stereo.
pub const RATE: u32 = 44_100;
const CHUNK: usize = 343_980;
/// Overlap between chunks, cross-faded (a tenth: enough to hide the seams, little wasted work).
const OVERLAP: usize = CHUNK / 10;
/// Model output order.
const OUT_DRUMS: usize = 0;
const OUT_BASS: usize = 1;
const OUT_VOCALS: usize = 3;
/// Cache layout version (bump if the file format changes).
const CACHE_V: u32 = 1;

/// Stem order everywhere else (UI, gains): vocals, drums, bass, other.
pub const NAMES: [&str; 4] = ["vocals", "drums", "bass", "other"];

pub fn model_path() -> PathBuf {
    crate::config::data_dir().join("models").join("htdemucs_fp16weights.onnx")
}

pub fn model_ready() -> bool {
    std::fs::metadata(model_path()).map(|m| m.len() == MODEL_BYTES).unwrap_or(false)
}

fn cache_dir() -> PathBuf {
    crate::config::data_dir().join("stems")
}

fn cache_path(song_id: &str) -> PathBuf {
    let safe: String = song_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    cache_dir().join(format!("{safe}.v{CACHE_V}.stems"))
}

pub fn is_cached(song_id: &str) -> bool {
    cache_path(song_id).exists()
}

/// Total size of the stem cache in bytes.
pub fn cache_bytes() -> u64 {
    std::fs::read_dir(cache_dir())
        .map(|d| d.filter_map(|e| e.ok()?.metadata().ok()).map(|m| m.len()).sum())
        .unwrap_or(0)
}

pub fn clear_cache() {
    let _ = std::fs::remove_dir_all(cache_dir());
}

/// Download the model (once), reporting (bytes so far, total).
pub fn download_model(mut progress: impl FnMut(u64, u64)) -> anyhow::Result<()> {
    if model_ready() {
        return Ok(());
    }
    let path = model_path();
    std::fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension("part");
    let client = reqwest::blocking::Client::builder().timeout(None).user_agent(concat!("Deckify/", env!("CARGO_PKG_VERSION"))).build()?;
    let mut resp = client.get(MODEL_URL).send()?.error_for_status().context("couldn't download the stem model")?;
    let mut out = BufWriter::new(std::fs::File::create(&tmp)?);
    let mut hasher = Sha256::new();
    let mut got = 0u64;
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = resp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
        got += n as u64;
        progress(got, MODEL_BYTES);
    }
    out.flush()?;
    drop(out);
    if got != MODEL_BYTES || hasher.hex() != MODEL_SHA256 {
        let _ = std::fs::remove_file(&tmp);
        bail!("the stem model download was corrupted; try again");
    }
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// A song's separated stems, read straight from the (memory-mapped) cache file.
/// While a separation is running the same file fills in: first from where you're
/// playing to the end, then the beginning. Outside what's ready the deck simply
/// plays the original.
pub struct Stems {
    map: memmap2::Mmap,
    /// Frames at `RATE`.
    pub frames: usize,
    prog: Arc<Ready>,
}

/// What's separated so far: [from, hi) and then [0, lo).
#[derive(Default)]
struct Ready {
    from: std::sync::atomic::AtomicUsize,
    hi: std::sync::atomic::AtomicUsize,
    lo: std::sync::atomic::AtomicUsize,
}

const HEADER: usize = 16;

impl Stems {
    pub fn open(song_id: &str) -> Option<Arc<Stems>> {
        let f = std::fs::File::open(cache_path(song_id)).ok()?;
        // SAFETY: finished cache files are never modified (they're written under another name).
        let map = unsafe { memmap2::Mmap::map(&f) }.ok()?;
        if map.len() < HEADER || &map[..4] != b"DKST" {
            return None;
        }
        let frames = u64::from_le_bytes(map[8..16].try_into().ok()?) as usize;
        if map.len() < HEADER + frames * 12 {
            return None;
        }
        let prog = Arc::new(Ready::default());
        prog.hi.store(frames, Ordering::Release);
        Some(Arc::new(Stems { map, frames, prog }))
    }

    /// Frames separated so far (`frames` once finished).
    pub fn ready_frames(&self) -> usize {
        let p = &self.prog;
        (p.hi.load(Ordering::Acquire) - p.from.load(Ordering::Acquire).min(p.hi.load(Ordering::Acquire))) + p.lo.load(Ordering::Acquire)
    }

    /// (vocals, drums, bass) stereo samples at frame `i` (44.1 kHz); None if not separated yet.
    #[inline(always)]
    pub fn frame(&self, i: usize) -> Option<[(f32, f32); 3]> {
        let p = &self.prog;
        let ok = (i >= p.from.load(Ordering::Relaxed) && i < p.hi.load(Ordering::Relaxed)) || i < p.lo.load(Ordering::Relaxed);
        if !ok || i >= self.frames {
            return None;
        }
        const S: f32 = 1.0 / 32768.0;
        let b = &self.map[HEADER + i * 12..HEADER + i * 12 + 12];
        let s = |k: usize| i16::from_le_bytes([b[k * 2], b[k * 2 + 1]]) as f32 * S;
        Some([(s(0), s(1)), (s(2), s(3)), (s(4), s(5))])
    }
}

/// A loaded separation model, kept between songs (loading it takes ~15 s).
pub struct Separator {
    session: ort::session::Session,
}

impl Separator {
    /// Load the model. Runs at low priority with `threads` threads: separation uses whatever
    /// CPU is spare, and playback and the UI always come first.
    pub fn load(threads: usize) -> anyhow::Result<Self> {
        if !model_ready() {
            bail!("the stem model isn't downloaded");
        }
        lower_priority();
        use ort::session::{builder::GraphOptimizationLevel, Session};
        // Graph optimisation off: with it on, ONNX Runtime needs 3–5 GB to prepare this model,
        // and it's barely faster.
        fn open(threads: usize) -> ort::Result<Session> {
            Ok(Session::builder(&environment()?)?
                .with_optimization_level(GraphOptimizationLevel::Disable)?
                .with_intra_threads(threads)?
                .with_memory_pattern(false)?
                // Idle worker threads sleep instead of spinning: spinning burns CPU, and with two
                // separations side by side they fight. Measured ~20% faster with it off.
                .with_intra_op_spinning(false)?
                .with_inter_op_spinning(false)?
                .commit_from_file(model_path())?)
        }
        let session = open(threads.max(1)).map_err(|e| anyhow!("couldn't load the stem model: {e}"))?;
        Ok(Self { session })
    }
}

/// ONNX Runtime allows one environment per process, ever (ort refuses a second `build()` even
/// after the first is dropped), so every worker shares this one. Built on first use.
fn environment() -> ort::Result<ort::environment::Environment> {
    static ENV: parking_lot::Mutex<Option<ort::environment::Environment>> = parking_lot::Mutex::new(None);
    let mut env = ENV.lock();
    if let Some(e) = env.as_ref() {
        return Ok(e.clone());
    }
    let e = ort::init().with_name("deckify-stems").build()?;
    *env = Some(e.clone());
    Ok(e)
}

fn cpus() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
}

/// Most separations to run side by side (only for ones you asked for): one per 4 threads,
/// at most two. More than that just fights playback and the UI for the CPU.
pub fn cpu_workers() -> usize {
    (cpus() / 4).clamp(1, 2)
}

/// Threads automatic (background) separations get: light enough that playback and the UI
/// never notice.
pub const BACKGROUND_THREADS: usize = 3;

/// Threads for a separation you asked for, when `workers` run at once: together they use the
/// CPU minus two cores (kept for audio and the UI), never oversubscribing it.
pub fn urgent_threads(workers: usize) -> usize {
    (cpus().saturating_sub(2) / workers.max(1)).clamp(2, 6)
}

/// Threads for a single separation using most of the machine (examples / benchmarks).
pub fn default_threads() -> usize {
    urgent_threads(1)
}

/// (total, available) memory in MB, if the OS tells us.
pub fn memory_mb() -> Option<(u64, u64)> {
    let m = std::fs::read_to_string("/proc/meminfo").ok()?;
    let get = |k: &str| m.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok()).map(|kb| kb / 1024);
    Some((get("MemTotal:")?, get("MemAvailable:")?))
}

/// About what one running separation needs (model + working memory).
pub const WORKER_MB: u64 = 1100;

/// Make this thread (and the model's worker threads, which inherit it) low priority.
/// SCHED_BATCH (never preempts interactive threads on wakeup) at nice 19 (~1.5% of a normal
/// thread's weight, where nice 10 was ~10%): separation only gets the CPU that's spare.
fn lower_priority() {
    #[cfg(target_os = "linux")]
    unsafe {
        let tid = libc::syscall(libc::SYS_gettid) as libc::pid_t;
        let param = libc::sched_param { sched_priority: 0 };
        libc::sched_setscheduler(tid, libc::SCHED_BATCH, &param);
        libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, 19);
    }
}

/// Read the whole track as 44.1 kHz stereo f32 (planar), resampling if needed.
fn input_at_model_rate(track: &TrackBuffer) -> (Vec<f32>, Vec<f32>) {
    let n = track.decoded_frames();
    let sr = track.sample_rate;
    if sr == RATE {
        let mut l = Vec::with_capacity(n);
        let mut r = Vec::with_capacity(n);
        for i in 0..n {
            let (a, b) = track.frame(i);
            l.push(a);
            r.push(b);
        }
        return (l, r);
    }
    // Hermite interpolation, as the decks use for varispeed; plenty for the model's input.
    let ratio = sr as f64 / RATE as f64;
    let out_n = (n as f64 / ratio).floor() as usize;
    let get = |k: isize| -> (f32, f32) { if k < 0 || k as usize >= n { (0.0, 0.0) } else { track.frame(k as usize) } };
    let mut l = Vec::with_capacity(out_n);
    let mut r = Vec::with_capacity(out_n);
    for j in 0..out_n {
        let p = j as f64 * ratio;
        let i = p.floor() as isize;
        let t = (p - i as f64) as f32;
        let (a, b, c, d) = (get(i - 1), get(i), get(i + 1), get(i + 2));
        let h = |a: f32, b: f32, c: f32, d: f32| {
            let c1 = 0.5 * (c - a);
            let c2 = a - 2.5 * b + 2.0 * c - 0.5 * d;
            let c3 = 0.5 * (d - a) + 1.5 * (b - c);
            ((c3 * t + c2) * t + c1) * t + b
        };
        l.push(h(a.0, b.0, c.0, d.0));
        r.push(h(a.1, b.1, c.1, d.1));
    }
    (l, r)
}

/// Separate a fully loaded track into its stem cache, starting at `start_frame` (44.1 kHz
/// frames: where it's playing, or where it'll come in) and working to the end, then filling
/// in the beginning. `on_start` gets the (still filling) stems straight away, so decks use
/// them as they arrive; `progress(fraction, eta_secs)`.
pub fn separate(
    sep: &mut Separator,
    song_id: &str,
    track: &TrackBuffer,
    start_frame: usize,
    cancel: &AtomicBool,
    on_start: impl FnOnce(Arc<Stems>),
    mut progress: impl FnMut(f32, Option<f64>),
) -> anyhow::Result<()> {
    use ort::value::Tensor;
    if !track.is_done() {
        bail!("the track hasn't finished loading");
    }
    let input_name = sep.session.inputs()[0].name().to_string();
    let (inl, inr) = input_at_model_rate(track);
    let n = inl.len();
    if n == 0 {
        bail!("empty track");
    }
    let stride = CHUNK - OVERLAP;
    let chunks = if n <= CHUNK { 1 } else { (n - OVERLAP).div_ceil(stride) };

    // The cache file at full size up front, filled in place through a shared mapping.
    std::fs::create_dir_all(cache_dir())?;
    let path = cache_path(song_id);
    let tmp = path.with_extension("part");
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&tmp)?;
    file.set_len((HEADER + n * 12) as u64)?;
    // SAFETY: only this function writes the file, and readers only look at what's marked ready.
    let mut wmap = unsafe { memmap2::MmapMut::map_mut(&file) }?;
    wmap[..4].copy_from_slice(b"DKST");
    wmap[4..8].copy_from_slice(&CACHE_V.to_le_bytes());
    wmap[8..16].copy_from_slice(&(n as u64).to_le_bytes());

    // Start at the chunk under the playhead, run to the end, then do the beginning.
    let k0 = if chunks > 1 { (start_frame / stride).min(chunks - 1) } else { 0 };
    let prog = Arc::new(Ready::default());
    prog.from.store(k0 * stride, Ordering::Release);
    prog.hi.store(k0 * stride, Ordering::Release);
    let rmap = unsafe { memmap2::Mmap::map(&file) }?;
    on_start(Arc::new(Stems { map: rmap, frames: n, prog: prog.clone() }));

    let fail = |e: anyhow::Error| {
        let _ = std::fs::remove_file(&tmp);
        e
    };
    const Q: f32 = 32767.0;
    let put = |m: &mut memmap2::MmapMut, frame: usize, c: usize, v: f32| {
        let o = HEADER + frame * 12 + c * 2;
        m[o..o + 2].copy_from_slice(&((v.clamp(-1.0, 1.0) * Q) as i16).to_le_bytes());
    };
    let get = |m: &memmap2::MmapMut, frame: usize, c: usize| -> f32 {
        let o = HEADER + frame * 12 + c * 2;
        i16::from_le_bytes([m[o], m[o + 1]]) as f32 / Q
    };

    let passes: Vec<std::ops::Range<usize>> = if k0 == 0 { vec![0..chunks] } else { vec![k0..chunks, 0..k0] };
    let started = Instant::now();
    let mut done_chunks = 0usize;
    let mut input = vec![0f32; 2 * CHUNK];
    for (pass, range) in passes.into_iter().enumerate() {
        // Rolling overlap-add buffer for the 3 kept stems x 2 channels, covering [start, start + CHUNK).
        let mut acc = vec![[0f32; 6]; CHUNK];
        for k in range.clone() {
            if cancel.load(Ordering::Relaxed) {
                return Err(fail(anyhow!("cancelled")));
            }
            let start = k * stride;
            let len = CHUNK.min(n - start);
            input.fill(0.0);
            input[..len].copy_from_slice(&inl[start..start + len]);
            input[CHUNK..CHUNK + len].copy_from_slice(&inr[start..start + len]);
            let tensor = Tensor::from_array(([1usize, 2, CHUNK], input.clone().into_boxed_slice())).map_err(|e| fail(anyhow!("{e}")))?;
            let outputs = sep.session.run(ort::inputs![input_name.as_str() => tensor]).map_err(|e| fail(anyhow!("separation failed: {e}")))?;
            let (_, stems) = outputs[0].try_extract_tensor::<f32>().map_err(|e| fail(anyhow!("{e}")))?;
            // stems: [1, 4, 2, CHUNK]
            let at = |s: usize, c: usize, i: usize| stems[(s * 2 + c) * CHUNK + i];
            // No fade-in on the first chunk of a pass (nothing before it), no fade-out on the
            // track's last chunk, and the beginning pass's last chunk runs into audio the first
            // pass already wrote: it's cross-faded under that below, as a straight run would.
            let first = k == range.start;
            let last = k + 1 == chunks;
            let joins_first_pass = pass == 1 && k + 1 == range.end;
            for i in 0..len {
                let mut w = 1.0f32;
                if !first && i < OVERLAP {
                    w = i as f32 / OVERLAP as f32;
                }
                if !last && !joins_first_pass && i >= stride {
                    w = 1.0 - (i - stride) as f32 / OVERLAP as f32;
                }
                let a = &mut acc[i];
                for (slot, s) in [OUT_VOCALS, OUT_DRUMS, OUT_BASS].into_iter().enumerate() {
                    a[slot * 2] += w * at(s, 0, i);
                    a[slot * 2 + 1] += w * at(s, 1, i);
                }
            }
            let done_upto = if last { len } else { stride };
            for (j, a) in acc[..done_upto].iter().enumerate() {
                for (c, v) in a.iter().enumerate() {
                    put(&mut wmap, start + j, c, *v);
                }
            }
            if joins_first_pass {
                for i in stride..len {
                    let wn = (i - stride) as f32 / OVERLAP as f32; // the next chunk fading in
                    for c in 0..6 {
                        let next = get(&wmap, start + i, c);
                        put(&mut wmap, start + i, c, next * wn + acc[i][c] * (1.0 - wn));
                    }
                }
            }
            if pass == 0 {
                prog.hi.store(start + done_upto, Ordering::Release);
            } else {
                prog.lo.store(start + done_upto, Ordering::Release);
            }
            acc.copy_within(done_upto.., 0);
            let tail = CHUNK - done_upto;
            acc[tail..].fill([0.0; 6]);

            done_chunks += 1;
            let frac = done_chunks as f32 / chunks as f32;
            let el = started.elapsed().as_secs_f64();
            progress(frac, Some(el / frac as f64 - el));
        }
    }
    wmap.flush()?;
    drop(wmap);
    std::fs::rename(&tmp, &path)?;
    prune_cache(cache_limit(), &path);
    Ok(())
}

/// Most disk the stem cache may use (a 4-minute song is ~125 MB): a quarter of the free
/// space (counting what the cache already holds), between 2 and 100 GB.
pub fn cache_limit() -> u64 {
    let have = cache_bytes();
    let free = free_disk(&cache_dir()).unwrap_or(12 << 30);
    ((free + have) / 4).clamp(2 << 30, 100 << 30)
}

fn free_disk(dir: &std::path::Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let _ = std::fs::create_dir_all(dir);
        let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return None;
        }
        Some(st.f_bavail as u64 * st.f_frsize as u64)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

/// Delete the oldest separations until the cache fits in `limit` (never `keep`).
fn prune_cache(limit: u64, keep: &std::path::Path) {
    let Ok(dir) = std::fs::read_dir(cache_dir()) else { return };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = dir
        .filter_map(|e| {
            let e = e.ok()?;
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort_by_key(|f| f.0);
    for (_, len, path) in files {
        if total <= limit {
            break;
        }
        if path != keep && std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

// --- a tiny SHA-256 so the model download can be verified without another dependency ---

struct Sha256 {
    h: [u32; 8],
    buf: Vec<u8>,
    len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self { h: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19], buf: Vec::with_capacity(64), len: 0 }
    }
    fn update(&mut self, mut data: &[u8]) {
        self.len += data.len() as u64;
        while !data.is_empty() {
            let take = (64 - self.buf.len()).min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buf.len() == 64 {
                let block: [u8; 64] = self.buf[..].try_into().unwrap();
                self.block(&block);
                self.buf.clear();
            }
        }
    }
    fn block(&mut self, b: &[u8; 64]) {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
            0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
            0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
            0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
        ];
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = self.h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for (h, x) in self.h.iter_mut().zip(v) {
            *h = h.wrapping_add(x);
        }
    }
    fn hex(mut self) -> String {
        let bits = self.len * 8;
        self.update(&[0x80]);
        while self.buf.len() != 56 {
            self.update(&[0]);
        }
        let tail = bits.to_be_bytes();
        self.buf.extend_from_slice(&tail);
        let block: [u8; 64] = self.buf[..].try_into().unwrap();
        self.block(&block);
        self.h.iter().map(|x| format!("{x:08x}")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vectors() {
        let h = |s: &[u8]| {
            let mut x = Sha256::new();
            x.update(s);
            x.hex()
        };
        assert_eq!(h(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(h(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let long = vec![b'a'; 1000];
        assert_eq!(h(&long), "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3");
    }
}

#[cfg(test)]
mod env_tests {
    /// Every worker (and every reload) asks for the environment; only the first builds it.
    /// Building a second one used to fail with "only one environment is allowed per process".
    #[test]
    fn environment_is_shared_between_loads() {
        let threads: Vec<_> = (0..4).map(|_| std::thread::spawn(|| super::environment().map(|_| ()).map_err(|e| e.to_string()))).collect();
        for t in threads {
            t.join().unwrap().expect("environment");
        }
        super::environment().expect("again after the others");
    }
}
