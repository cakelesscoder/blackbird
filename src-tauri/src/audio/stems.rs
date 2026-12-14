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
/// While a separation is running the same file fills in, a chunk at a time: always the
/// next one the playhead needs (it follows seeks and the Auto DJ's mix-in point), and
/// the rest once that's covered. Outside what's ready the deck simply plays the original.
pub struct Stems {
    map: memmap2::Mmap,
    /// Frames at `RATE`.
    pub frames: usize,
    prog: Arc<Ready>,
}

/// Each chunk the model does adds this many new frames (the rest overlaps the next one).
const STRIDE: usize = CHUNK - OVERLAP;

/// What's separated so far, a flag per chunk: frame `i` belongs to chunk `i / STRIDE` (the
/// last chunk takes whatever is left). Empty = a finished file, everything is there.
#[derive(Default)]
struct Ready {
    done: Box<[AtomicBool]>,
    count: std::sync::atomic::AtomicUsize,
}

fn chunk_count(frames: usize) -> usize {
    if frames <= CHUNK {
        1
    } else {
        (frames - OVERLAP).div_ceil(STRIDE)
    }
}

/// The chunk to separate next: the first one still missing from where the listener is (or,
/// if the deck is moving, will be once a chunk taking `lead` frames of playback is done) to
/// the end, and after that from the beginning.
fn next_chunk(done: &[bool], want: usize, lead: usize) -> Option<usize> {
    let chunks = done.len();
    let here = (want / STRIDE).min(chunks.saturating_sub(1));
    // Not worth starting the chunk under the playhead if it will have left it by the time
    // the chunk is ready.
    let kt = ((want + lead) / STRIDE).min(chunks.saturating_sub(1)).max(here);
    (kt..chunks).chain(0..kt).find(|&k| !done[k])
}

const Q: f32 = 32767.0;

/// Write chunk `k`'s separated audio (`at(channel 0..6, i)`) into the cache image. Where it
/// overlaps a neighbour that's already there the two are cross-faded, whichever came first;
/// where the neighbour is still missing the chunk's own audio stands until it arrives.
fn lay_chunk(map: &mut [u8], frames: usize, k: usize, done: &[bool], at: impl Fn(usize, usize) -> f32) {
    let chunks = done.len();
    let start = k * STRIDE;
    let len = CHUNK.min(frames - start);
    let prev = k > 0 && done[k - 1];
    let next = k + 1 < chunks && done[k + 1];
    for i in 0..len {
        let o = HEADER + (start + i) * 12;
        for c in 0..6 {
            let mut v = at(c, i);
            let b = &mut map[o + c * 2..o + c * 2 + 2];
            let stored = || i16::from_le_bytes([b[0], b[1]]) as f32 / Q;
            if i < OVERLAP && prev {
                let w = i as f32 / OVERLAP as f32; // this chunk fading in
                v = stored() * (1.0 - w) + v * w;
            } else if i >= STRIDE && next {
                let w = (i - STRIDE) as f32 / OVERLAP as f32; // the next chunk fading in
                v = v * (1.0 - w) + stored() * w;
            }
            b.copy_from_slice(&((v.clamp(-1.0, 1.0) * Q) as i16).to_le_bytes());
        }
    }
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
        Some(Arc::new(Stems { map, frames, prog: Arc::new(Ready::default()) }))
    }

    /// Frames separated so far (`frames` once finished).
    pub fn ready_frames(&self) -> usize {
        let p = &self.prog;
        let done = p.count.load(Ordering::Acquire);
        if done >= p.done.len() {
            self.frames
        } else {
            (done * STRIDE).min(self.frames)
        }
    }

    /// Which chunks are separated (one byte each, 1 = ready), empty once the whole song is.
    /// Chunk `k` covers frames from `k * STRIDE` (see `chunk_frames`).
    pub fn chunk_map(&self) -> Vec<u8> {
        let d = &self.prog.done;
        if d.is_empty() || self.prog.count.load(Ordering::Acquire) >= d.len() {
            return Vec::new();
        }
        d.iter().map(|c| c.load(Ordering::Relaxed) as u8).collect()
    }

    /// Frames each entry of `chunk_map` stands for (at `RATE`).
    pub const fn chunk_frames() -> usize {
        STRIDE
    }

    /// Is frame `i` separated yet?
    #[inline(always)]
    pub fn ready_at(&self, i: usize) -> bool {
        let d = &self.prog.done;
        i < self.frames && (d.is_empty() || d[(i / STRIDE).min(d.len() - 1)].load(Ordering::Relaxed))
    }

    /// (vocals, drums, bass) stereo samples at frame `i` (44.1 kHz); None if not separated yet.
    #[inline(always)]
    pub fn frame(&self, i: usize) -> Option<[(f32, f32); 3]> {
        if !self.ready_at(i) {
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
    /// Where it runs (GPU when there is a usable one, see `gpu`).
    pub backend: crate::gpu::Backend,
}

impl Separator {
    /// Load the model. Runs at low priority with `threads` threads: separation uses whatever
    /// CPU is spare, and playback and the UI always come first. On a GPU the CPU threads only
    /// feed it.
    pub fn load(threads: usize) -> anyhow::Result<Self> {
        if !model_ready() {
            bail!("the stem model isn't downloaded");
        }
        lower_priority();
        use ort::session::builder::GraphOptimizationLevel;
        // Graph optimisation off: with it on, ONNX Runtime needs 3–5 GB to prepare this model,
        // and it's barely faster.
        let threads = threads.max(1);
        let (session, backend) = crate::gpu::open(&model_path(), true, |b| {
            Ok(b.with_optimization_level(GraphOptimizationLevel::Disable)?
                .with_intra_threads(threads)?
                .with_memory_pattern(false)?
                // Idle worker threads sleep instead of spinning: spinning burns CPU, and with two
                // separations side by side they fight. Measured ~20% faster with it off.
                .with_intra_op_spinning(false)?
                .with_inter_op_spinning(false)?)
        })
        .map_err(|e| anyhow!("couldn't load the stem model: {e}"))?;
        crate::gpu::record_stems(backend);
        Ok(Self { session, backend })
    }
}

/// ONNX Runtime allows one environment per process, ever (ort refuses a second `build()` even
/// after the first is dropped), so every worker shares this one. Built on first use.
pub(crate) fn environment() -> ort::Result<ort::environment::Environment> {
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

/// Threads for Auto's background work: fewer on a small machine, where three of eight
/// threads busy for minutes makes everything else stutter.
pub fn background_threads() -> usize {
    if cpus() <= 8 { 2 } else { BACKGROUND_THREADS }
}

/// Running on battery (a laptop that's unplugged)? Desktops and unknown: no.
pub fn on_battery() -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(dir) = std::fs::read_dir("/sys/class/power_supply") else { return false };
        let mut mains = None;
        let mut battery = false;
        for e in dir.flatten() {
            let p = e.path();
            let kind = std::fs::read_to_string(p.join("type")).unwrap_or_default();
            match kind.trim() {
                "Mains" => {
                    let on = std::fs::read_to_string(p.join("online")).map(|s| s.trim() == "1").unwrap_or(true);
                    mains = Some(mains.unwrap_or(false) || on);
                }
                "Battery" if p.join("scope").exists().then(|| std::fs::read_to_string(p.join("scope")).unwrap_or_default().trim() != "Device").unwrap_or(true) => battery = true,
                _ => {}
            }
        }
        battery && mains == Some(false)
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Threads for a separation you asked for, when `workers` run at once: together they use the
/// CPU minus two cores (kept for audio and the UI), never oversubscribing it.
pub fn urgent_threads(workers: usize) -> usize {
    (cpus().saturating_sub(2) / workers.max(1)).clamp(2, 6)
}

/// Threads for a single separation using most of the machine (examples / benchmarks).
pub fn default_threads() -> usize {
    urgent_threads(1)
}

/// (total, available) memory in MB, if the OS tells us. Without it only one separation runs at
/// a time, so every platform needs this.
#[cfg(target_os = "linux")]
pub fn memory_mb() -> Option<(u64, u64)> {
    let m = std::fs::read_to_string("/proc/meminfo").ok()?;
    let get = |k: &str| m.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok()).map(|kb| kb / 1024);
    Some((get("MemTotal:")?, get("MemAvailable:")?))
}

#[cfg(target_os = "windows")]
pub fn memory_mb() -> Option<(u64, u64)> {
    #[repr(C)]
    struct MemoryStatusEx {
        length: u32,
        memory_load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page_file: u64,
        avail_page_file: u64,
        total_virtual: u64,
        avail_virtual: u64,
        avail_extended_virtual: u64,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(buf: *mut MemoryStatusEx) -> i32;
    }
    let mut s: MemoryStatusEx = unsafe { std::mem::zeroed() };
    s.length = std::mem::size_of::<MemoryStatusEx>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut s) } == 0 {
        return None;
    }
    Some((s.total_phys >> 20, s.avail_phys >> 20))
}

#[cfg(target_os = "macos")]
#[allow(deprecated)]
pub fn memory_mb() -> Option<(u64, u64)> {
    unsafe {
        let mut total: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        if libc::sysctlbyname(c"hw.memsize".as_ptr(), (&mut total as *mut u64).cast(), &mut len, std::ptr::null_mut(), 0) != 0 {
            return None;
        }
        let mut vm: libc::vm_statistics64 = std::mem::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        if libc::host_statistics64(libc::mach_host_self(), libc::HOST_VM_INFO64, (&mut vm as *mut libc::vm_statistics64).cast(), &mut count) != 0 {
            return None;
        }
        // Like Activity Monitor: free pages plus what macOS gives back on demand (inactive
        // file cache, purgeable, speculative).
        let pages = vm.free_count as u64 + vm.inactive_count as u64 + vm.purgeable_count as u64 + vm.speculative_count as u64;
        let avail = pages * libc::vm_page_size as u64;
        Some((total >> 20, avail >> 20))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub fn memory_mb() -> Option<(u64, u64)> {
    None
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

/// Separate a fully loaded track into its stem cache, a chunk at a time, always doing next
/// the chunk the listener needs soonest: `target()` says where that is before every chunk
/// (44.1 kHz frame, and whether the deck is moving), so the work follows the playhead through
/// seeks and to the point a mix will bring the track in, instead of grinding on from wherever
/// it began. `on_start` gets the (still filling) stems straight away, so decks use them as
/// they arrive; `progress(fraction, eta_secs)`.
pub fn separate(
    sep: &mut Separator,
    song_id: &str,
    track: &TrackBuffer,
    mut target: impl FnMut() -> Option<(usize, bool)>,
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
    let chunks = chunk_count(n);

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

    let prog = Arc::new(Ready { done: (0..chunks).map(|_| AtomicBool::new(false)).collect(), count: Default::default() });
    let rmap = unsafe { memmap2::Mmap::map(&file) }?;
    on_start(Arc::new(Stems { map: rmap, frames: n, prog: prog.clone() }));

    let fail = |e: anyhow::Error| {
        let _ = std::fs::remove_file(&tmp);
        e
    };
    let started = Instant::now();
    let mut done = vec![false; chunks];
    let mut done_chunks = 0usize;
    // How long a chunk takes, in frames of playback: a moving deck is aimed that far ahead.
    let mut chunk_frames = 0usize;
    let opts = ort::session::RunOptions::new().map_err(|e| fail(anyhow!("{e}")))?;
    let mut input = vec![0f32; 2 * CHUNK];
    let mut work = || -> anyhow::Result<()> { loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(fail(anyhow!("cancelled")));
        }
        // None: where it's wanted isn't known yet (the mix-in point still being worked out).
        let (want, moving) = match target() {
            Some(t) => t,
            None => {
                std::thread::sleep(std::time::Duration::from_millis(150));
                continue;
            }
        };
        let Some(k) = next_chunk(&done, want.min(n - 1), if moving { chunk_frames } else { 0 }) else { break };
        let t0 = Instant::now();
        let start = k * STRIDE;
        let len = CHUNK.min(n - start);
        input.fill(0.0);
        input[..len].copy_from_slice(&inl[start..start + len]);
        input[CHUNK..CHUNK + len].copy_from_slice(&inr[start..start + len]);
        let tensor = Tensor::from_array(([1usize, 2, CHUNK], input.clone().into_boxed_slice())).map_err(|e| fail(anyhow!("{e}")))?;
        let outputs = match sep.session.run_with_options(ort::inputs![input_name.as_str() => tensor], &opts) {
            Ok(o) => o,
            Err(_) if cancel.load(Ordering::Relaxed) => return Err(fail(anyhow!("cancelled"))),
            Err(e) => return Err(fail(anyhow!("separation failed: {e}"))),
        };
        let (_, stems) = outputs[0].try_extract_tensor::<f32>().map_err(|e| fail(anyhow!("{e}")))?;
        // stems: [1, 4, 2, CHUNK]; kept: vocals, drums, bass (x 2 channels).
        const KEEP: [usize; 3] = [OUT_VOCALS, OUT_DRUMS, OUT_BASS];
        lay_chunk(&mut wmap, n, k, &done, |c, i| stems[(KEEP[c / 2] * 2 + c % 2) * CHUNK + i]);
        done[k] = true;
        prog.done[k].store(true, Ordering::Release);
        prog.count.fetch_add(1, Ordering::Release);
        chunk_frames = (t0.elapsed().as_secs_f64() * RATE as f64) as usize;

        done_chunks += 1;
        let frac = done_chunks as f32 / chunks as f32;
        let el = started.elapsed().as_secs_f64();
        progress(frac, Some(el / frac as f64 - el));
    } Ok(()) };
    // Cancelling stops the chunk being worked on (one takes up to a minute on a small CPU),
    // not just the next one.
    let finished = AtomicBool::new(false);
    std::thread::scope(|sc| {
        sc.spawn(|| {
            while !finished.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) {
                    let _ = opts.terminate();
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
        let r = work();
        finished.store(true, Ordering::Relaxed);
        r
    })?;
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

pub fn free_disk(dir: &std::path::Path) -> Option<u64> {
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
    fn next_chunk_follows_the_playhead() {
        let mut done = vec![false; 20];
        let f = |k: usize| k * STRIDE + 10;
        // Starts under the playhead, wherever that is.
        assert_eq!(next_chunk(&done, f(7), 0), Some(7));
        done[7] = true;
        done[8] = true;
        // Carries on ahead of it...
        assert_eq!(next_chunk(&done, f(7), 0), Some(9));
        // ...jumps when the playhead does (a seek, or a mix-in point picked later)...
        assert_eq!(next_chunk(&done, f(14), 0), Some(14));
        // ...and comes back for what's missing behind once everything ahead is there.
        for d in &mut done[9..] {
            *d = true;
        }
        assert_eq!(next_chunk(&done, f(14), 0), Some(0));
        // A moving deck: the chunk it will have left by the time it's ready is skipped for now.
        let mut done = vec![false; 20];
        assert_eq!(next_chunk(&done, f(3), STRIDE / 2), Some(3));
        assert_eq!(next_chunk(&done, (4 * STRIDE) - 100, STRIDE / 2), Some(4));
        // Past the end is the last chunk; all done is None.
        assert_eq!(next_chunk(&done, 100 * STRIDE, 0), Some(19));
        done.fill(true);
        assert_eq!(next_chunk(&done, f(3), 0), None);
    }

    #[test]
    fn chunks_laid_in_any_order_give_the_same_audio() {
        // A stand-in for the model: every chunk "hears" the same underlying signal, plus a
        // little of its own colour (as real chunks differ slightly), so the cross-fades matter.
        let frames = 5 * STRIDE + OVERLAP + 12_345;
        let chunks = chunk_count(frames);
        assert_eq!(chunks, 6);
        let out = |k: usize, c: usize, i: usize| -> f32 {
            let f = k * STRIDE + i;
            0.5 * ((f as f32) * 0.0007 + c as f32).sin() + 0.02 * (k as f32 - 2.5)
        };
        let lay = |order: &[usize]| -> Vec<u8> {
            let mut map = vec![0u8; HEADER + frames * 12];
            let mut done = vec![false; chunks];
            for &k in order {
                lay_chunk(&mut map, frames, k, &done, |c, i| out(k, c, i));
                done[k] = true;
            }
            map
        };
        let sample = |m: &[u8], f: usize, c: usize| i16::from_le_bytes([m[HEADER + f * 12 + c * 2], m[HEADER + f * 12 + c * 2 + 1]]) as i32;
        let straight = lay(&[0, 1, 2, 3, 4, 5]);
        for order in [[3, 4, 5, 0, 1, 2], [5, 4, 3, 2, 1, 0], [2, 0, 4, 1, 5, 3], [1, 3, 5, 0, 2, 4]] {
            let m = lay(&order);
            let worst = (0..frames).flat_map(|f| (0..6).map(move |c| (f, c))).map(|(f, c)| (sample(&m, f, c) - sample(&straight, f, c)).abs()).max().unwrap();
            assert!(worst <= 2, "order {order:?}: off by {worst}");
        }
        // And the seams really are cross-faded: half way through an overlap sits half way
        // between the two chunks' versions.
        let f = 2 * STRIDE + OVERLAP / 2;
        let want = (out(1, 0, STRIDE + OVERLAP / 2) + out(2, 0, OVERLAP / 2)) / 2.0;
        assert!((sample(&straight, f, 0) as f32 / Q - want).abs() < 1e-3);
    }

    #[test]
    fn frames_are_ready_chunk_by_chunk() {
        let frames = 3 * STRIDE + 500;
        let prog = Arc::new(Ready { done: (0..chunk_count(frames)).map(|_| AtomicBool::new(false)).collect(), count: Default::default() });
        let file = tempfile();
        file.set_len((HEADER + frames * 12) as u64).unwrap();
        let st = Stems { map: unsafe { memmap2::Mmap::map(&file) }.unwrap(), frames, prog: prog.clone() };
        assert_eq!(st.ready_frames(), 0);
        assert!(st.frame(10).is_none());
        prog.done[2].store(true, Ordering::Release);
        prog.count.fetch_add(1, Ordering::Release);
        assert!(st.frame(2 * STRIDE).is_some() && st.frame(frames - 1).is_some(), "the last chunk covers the tail");
        assert!(st.frame(2 * STRIDE - 1).is_none() && st.frame(0).is_none() && st.frame(frames).is_none());
        assert!(st.ready_frames() > 0 && st.ready_frames() < frames);
        for k in [0, 1] {
            prog.done[k].store(true, Ordering::Release);
            prog.count.fetch_add(1, Ordering::Release);
        }
        assert_eq!(st.ready_frames(), frames);
    }

    fn tempfile() -> std::fs::File {
        let p = std::env::temp_dir().join(format!("deckify-stems-test-{}-{:?}", std::process::id(), std::thread::current().id()));
        let f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        f
    }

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
