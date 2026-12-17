//! Stem separation (vocals / drums / bass / everything else), done locally through ONNX
//! Runtime, then cached on disk. Two models:
//!
//! - **Full**: HTDemucs (MIT licence), the better separation. On the CPU it works in 7.8 s
//!   chunks with overlapping cross-faded edges, at about real time on a 4-core laptop and
//!   ~1 GB of memory (graph optimisation is off: with it on, ONNX Runtime briefly needs ~5 GB
//!   to prepare this model). A GPU makes it much faster.
//! - **Fast**: Deezer's Spleeter 4-stem U-Nets (MIT weights, Apache-2.0 ONNX export), one
//!   small net per stem working on spectrogram magnitudes. Plainer separation (more bleed
//!   between stems), but over ten times real time on the same laptop and a few hundred MB,
//!   so a light machine keeps well ahead of a DJ set.
//!
//! "Auto" (see `pick`) uses the full model where the machine runs it comfortably faster than
//! real time, measured on earlier separations (or guessed from the hardware before there are
//! any), and the fast one elsewhere.
//!
//! Only vocals, drums and bass are stored (16-bit, 44.1 kHz). The fourth stem is the original
//! minus those three, so with every stem at full the deck plays the untouched original, and
//! the cache is a quarter smaller. The cache file is memory-mapped, so a deck's stems cost no
//! RAM to speak of. Each file records the model that made it; a full-quality file is never
//! replaced by a fast one, but a fast one is replaced when the full model separates the song.

use std::io::{BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};

use super::track::TrackBuffer;

/// Both models work on 44.1 kHz stereo.
pub const RATE: u32 = 44_100;
/// Cache layout version (bump if the file format changes). Stored as a u16, followed by the
/// model's id as a u16: files from before there were two models read as layout 1, model 0
/// (HTDemucs), which is what they are.
const CACHE_V: u16 = 1;

/// Stem order everywhere else (UI, gains): vocals, drums, bass, other.
pub const NAMES: [&str; 4] = ["vocals", "drums", "bass", "other"];

/// A separation model. Ordered by quality: `Full > Fast`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Model {
    /// Spleeter 4 stems.
    Fast,
    /// HTDemucs.
    Full,
}

/// One file of a model, pinned by size and hash.
pub struct ModelFile {
    /// Path under the models folder.
    pub name: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

const FULL_FILES: &[ModelFile] = &[ModelFile {
    name: "htdemucs_fp16weights.onnx",
    url: "https://huggingface.co/StemSplitio/htdemucs-onnx/resolve/main/htdemucs_fp16weights.onnx",
    bytes: 165_612_636,
    sha256: "d05c269d0178d2a72ad484b10b11dd370193fc923201c3b27a99f848745db70a",
}];

// Spleeter 4stems (Deezer, MIT) as exported by Best-Practice/spleeter-4stems-onnx (Apache-2.0),
// pinned to a revision. One net per stem, in `NAMES` order; all four are needed for the mask.
const FAST_FILES: &[ModelFile] = &[
    ModelFile {
        name: "spleeter-4stems/vocals.fp16.onnx",
        url: "https://huggingface.co/Best-Practice/spleeter-4stems-onnx/resolve/486643021f18a4d057d282fff1d11b89a30e9887/vocals.fp16.onnx",
        bytes: 19_714_141,
        sha256: "db47148ab1c52709ce694893f532c91abfe3edc4d46238939570e036a22878ca",
    },
    ModelFile {
        name: "spleeter-4stems/drums.fp16.onnx",
        url: "https://huggingface.co/Best-Practice/spleeter-4stems-onnx/resolve/486643021f18a4d057d282fff1d11b89a30e9887/drums.fp16.onnx",
        bytes: 19_714_140,
        sha256: "7ae4002e5633634674f74dc3356d5875b0da894d59ce0f60e844bb8f9cb8aa92",
    },
    ModelFile {
        name: "spleeter-4stems/bass.fp16.onnx",
        url: "https://huggingface.co/Best-Practice/spleeter-4stems-onnx/resolve/486643021f18a4d057d282fff1d11b89a30e9887/bass.fp16.onnx",
        bytes: 19_714_139,
        sha256: "ba4c4949a27222492cca49859901a873b4b71461dc48c7c5a51f93d31eb11f55",
    },
    ModelFile {
        name: "spleeter-4stems/other.fp16.onnx",
        url: "https://huggingface.co/Best-Practice/spleeter-4stems-onnx/resolve/486643021f18a4d057d282fff1d11b89a30e9887/other.fp16.onnx",
        bytes: 19_714_140,
        sha256: "3cc59116cb7195946ab9596d8ca25984d09c0f8a70db8cf85d063132f97bc61d",
    },
];

/// How a model's work is cut up: chunks of `chunk` frames, each overlapping the next by
/// `overlap` (cross-faded: enough to hide the seams, little wasted work).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Geom {
    chunk: usize,
    overlap: usize,
}

impl Geom {
    /// Each chunk adds this many new frames (the rest overlaps the next one).
    const fn stride(self) -> usize {
        self.chunk - self.overlap
    }
}

impl Model {
    pub const ALL: [Model; 2] = [Model::Full, Model::Fast];

    pub fn name(self) -> &'static str {
        match self {
            Model::Full => "full",
            Model::Fast => "fast",
        }
    }

    pub fn parse(s: &str) -> Option<Model> {
        match s {
            "full" => Some(Model::Full),
            "fast" => Some(Model::Fast),
            _ => None,
        }
    }

    /// The model's own name, for the UI.
    pub fn label(self) -> &'static str {
        match self {
            Model::Full => "HTDemucs",
            Model::Fast => "Spleeter",
        }
    }

    pub fn files(self) -> &'static [ModelFile] {
        match self {
            Model::Full => FULL_FILES,
            Model::Fast => FAST_FILES,
        }
    }

    /// Download size.
    pub fn bytes(self) -> u64 {
        self.files().iter().map(|f| f.bytes).sum()
    }

    /// All its files are downloaded.
    pub fn ready(self) -> bool {
        self.files().iter().all(|f| std::fs::metadata(model_file(f)).map(|m| m.len() == f.bytes).unwrap_or(false))
    }

    /// About what one running separation needs (model + working memory).
    pub fn worker_mb(self) -> u64 {
        match self {
            Model::Full => 1100,
            Model::Fast => 400,
        }
    }

    /// The id stored in cache files.
    fn id(self) -> u16 {
        match self {
            Model::Full => 0,
            Model::Fast => 1,
        }
    }

    const fn geom(self) -> Geom {
        match self {
            // HTDemucs takes 343 980-sample (7.8 s) chunks.
            Model::Full => Geom { chunk: 343_980, overlap: 34_398 },
            // One 512-frame Spleeter split (11.8 s), less the STFT's front pad.
            Model::Fast => Geom { chunk: spleeter::CHUNK, overlap: spleeter::CHUNK / 10 },
        }
    }
}

fn model_file(f: &ModelFile) -> PathBuf {
    crate::config::data_dir().join("models").join(f.name)
}

/// The Stem model setting: "auto" | "full" | "fast".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Auto,
    Only(Model),
}

impl Choice {
    /// Anything unknown is Auto.
    pub fn parse(s: &str) -> Choice {
        Model::parse(s).map_or(Choice::Auto, Choice::Only)
    }

    pub fn name(self) -> &'static str {
        match self {
            Choice::Auto => "auto",
            Choice::Only(m) => m.name(),
        }
    }
}

/// The setting, mirrored here so every part of the stem code sees it (0 auto, 1 full, 2 fast).
static CHOICE: AtomicU8 = AtomicU8::new(0);

pub fn set_choice(c: Choice) {
    CHOICE.store(
        match c {
            Choice::Auto => 0,
            Choice::Only(Model::Full) => 1,
            Choice::Only(Model::Fast) => 2,
        },
        Ordering::Relaxed,
    );
}

pub fn choice() -> Choice {
    match CHOICE.load(Ordering::Relaxed) {
        1 => Choice::Only(Model::Full),
        2 => Choice::Only(Model::Fast),
        _ => Choice::Auto,
    }
}

/// The model separations use now; None when the one needed isn't downloaded. Auto takes the
/// model it prefers on this machine if that's downloaded, else whichever one is (so nothing
/// changes for someone with only the full model until they get the fast one too).
pub fn pick() -> Option<Model> {
    pick_from(choice(), auto_model().0, Model::Full.ready(), Model::Fast.ready())
}

fn pick_from(choice: Choice, preferred: Model, full_ready: bool, fast_ready: bool) -> Option<Model> {
    let ready = |m: Model| if m == Model::Full { full_ready } else { fast_ready };
    match choice {
        Choice::Only(m) => ready(m).then_some(m),
        Choice::Auto => [preferred, if preferred == Model::Full { Model::Fast } else { Model::Full }].into_iter().find(|&m| ready(m)),
    }
}

/// Why Auto prefers the model it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Why {
    /// The full model's speed here was measured.
    Measured,
    /// Not measured yet: going by the hardware.
    Guessed,
}

/// The full model must run at least this much faster than real time for Auto to use it: a
/// DJ set needs the next track separated before it's mixed in, and separation runs at low
/// priority beside playback, decoding and analysis.
const FULL_MIN_SPEED: f64 = 1.25;

/// What Auto prefers on this machine, and why; with the full model's expected speed (times real
/// time, for background separation) where it's been measured.
pub fn auto_model() -> (Model, Why, Option<f64>) {
    // A GPU measurement means the GPU worked here before, so it counts whenever the GPU setting
    // is on (from startup, before anything has run on it this session).
    let measured = full_speed_estimate(&speeds(), crate::gpu::enabled(), background_threads());
    let total_mb = memory_mb().map(|(t, _)| t);
    let (m, why) = decide(measured, cpus(), total_mb, gpu_working(), cfg!(all(target_os = "macos", target_arch = "aarch64")));
    (m, why, measured)
}

/// A GPU is on and has worked here this session (for stems or beat tracking).
fn gpu_working() -> bool {
    let (s, b) = crate::gpu::last();
    crate::gpu::enabled() && [s, b].into_iter().flatten().any(|b| matches!(b, crate::gpu::Backend::Gpu(_)))
}

fn decide(measured: Option<f64>, threads: usize, total_mb: Option<u64>, gpu: bool, apple_silicon: bool) -> (Model, Why) {
    if let Some(speed) = measured {
        return (if speed >= FULL_MIN_SPEED { Model::Full } else { Model::Fast }, Why::Measured);
    }
    // Before any measurement: a working GPU (or Apple silicon's Neural Engine) runs HTDemucs
    // many times faster than real time; on the CPU alone it takes a big machine. A 4-core laptop
    // (8 threads) manages about real time flat out, and less with only the background's share.
    let big = threads >= 12 && total_mb.is_some_and(|t| t >= 12_000);
    let small_memory = total_mb.is_some_and(|t| t < 6_000);
    let full = !small_memory && (gpu || apple_silicon || big);
    (if full { Model::Full } else { Model::Fast }, Why::Guessed)
}

// --- measured speed, remembered per machine ---

/// One model's measured speed on one kind of hardware: times real time, on the CPU per thread
/// (it scales about linearly with threads at these counts), on a GPU overall.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Measured {
    pub speed: f64,
    pub runs: u32,
}

/// Measurements by "<model>-<cpu|gpu>".
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Speeds {
    pub by: std::collections::BTreeMap<String, Measured>,
}

impl Speeds {
    fn key(model: Model, gpu: bool) -> String {
        format!("{}-{}", model.name(), if gpu { "gpu" } else { "cpu" })
    }

    pub fn get(&self, model: Model, gpu: bool) -> Option<Measured> {
        self.by.get(&Self::key(model, gpu)).copied()
    }

    /// Fold in a run: the latest counts for a third, so one odd run (the machine busy with
    /// something else) doesn't flip the choice, but a lasting change shows through.
    fn add(&mut self, model: Model, gpu: bool, speed: f64) {
        let e = self.by.entry(Self::key(model, gpu)).or_default();
        e.speed = if e.runs == 0 { speed } else { e.speed * (2.0 / 3.0) + speed / 3.0 };
        e.runs += 1;
    }
}

/// The full model's expected speed (times real time) with `threads` CPU threads, if measured:
/// on the GPU when one is in use and it's been measured there, else on the CPU.
fn full_speed_estimate(s: &Speeds, gpu: bool, threads: usize) -> Option<f64> {
    if gpu {
        if let Some(m) = s.get(Model::Full, true) {
            return Some(m.speed);
        }
    }
    s.get(Model::Full, false).map(|m| m.speed * threads as f64)
}

fn speeds_path() -> PathBuf {
    crate::config::data_dir().join("gpu").join("stems-speed.json")
}

static SPEEDS: parking_lot::Mutex<Option<Speeds>> = parking_lot::Mutex::new(None);

/// What's been measured on this machine.
pub fn speeds() -> Speeds {
    SPEEDS.lock().get_or_insert_with(|| crate::config::load(&speeds_path()).unwrap_or_default()).clone()
}

/// Remember how fast a separation ran: `audio_secs` of new audio in `work_secs` of model time
/// (waits not counted).
fn record_speed(model: Model, backend: crate::gpu::Backend, threads: usize, audio_secs: f64, work_secs: f64) {
    // Too little to go by (a cancelled job, a tiny file).
    if work_secs < 3.0 || audio_secs < 20.0 {
        return;
    }
    let gpu = matches!(backend, crate::gpu::Backend::Gpu(_));
    let speed = audio_secs / work_secs / if gpu { 1.0 } else { threads.max(1) as f64 };
    let mut g = SPEEDS.lock();
    let s = g.get_or_insert_with(|| crate::config::load(&speeds_path()).unwrap_or_default());
    s.add(model, gpu, speed);
    let path = speeds_path();
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let tmp = path.with_extension("part");
    if serde_json::to_vec_pretty(s).ok().is_some_and(|b| std::fs::write(&tmp, b).is_ok()) {
        let _ = std::fs::rename(&tmp, &path);
    }
}

// --- the cache ---

fn cache_dir() -> PathBuf {
    crate::config::data_dir().join("stems")
}

fn cache_path(song_id: &str, model: Model) -> PathBuf {
    let safe: String = song_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    // The full model's files keep the name they had before there was a fast one.
    match model {
        Model::Full => cache_dir().join(format!("{safe}.v{CACHE_V}.stems")),
        Model::Fast => cache_dir().join(format!("{safe}.v{CACHE_V}.fast.stems")),
    }
}

/// The best model this song has been separated with, if any.
pub fn cached_model(song_id: &str) -> Option<Model> {
    Model::ALL.into_iter().find(|&m| cache_path(song_id, m).exists())
}

pub fn is_cached(song_id: &str) -> bool {
    cached_model(song_id).is_some()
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

/// Download a model (once; files already there are kept), reporting (bytes so far, total).
pub fn download_model(model: Model, mut progress: impl FnMut(u64, u64)) -> anyhow::Result<()> {
    let total = model.bytes();
    let client = reqwest::blocking::Client::builder().timeout(None).user_agent(concat!("Blackbird/", env!("CARGO_PKG_VERSION"))).build()?;
    let mut done = 0u64;
    for f in model.files() {
        let path = model_file(f);
        if std::fs::metadata(&path).map(|m| m.len() == f.bytes).unwrap_or(false) {
            done += f.bytes;
            progress(done, total);
            continue;
        }
        std::fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension("part");
        let mut resp = client.get(f.url).send()?.error_for_status().context("couldn't download the stem model")?;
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
            progress(done + got.min(f.bytes), total);
        }
        out.flush()?;
        drop(out);
        if got != f.bytes || hasher.hex() != f.sha256 {
            let _ = std::fs::remove_file(&tmp);
            bail!("the stem model download was corrupted; try again");
        }
        std::fs::rename(&tmp, &path)?;
        done += f.bytes;
    }
    Ok(())
}

/// A song's separated stems, read straight from the (memory-mapped) cache file.
/// While a separation is running the same file fills in, a chunk at a time: always the
/// next one the playhead needs (it follows seeks and the Auto DJ's mix-in point), and
/// the rest once that's covered. Outside what's ready the deck simply plays the original,
/// or, while a fast separation is being redone with the full model, the fast one.
pub struct Stems {
    map: memmap2::Mmap,
    /// Frames at `RATE`.
    pub frames: usize,
    prog: Arc<Ready>,
    /// Frames per chunk of `prog` (the model's stride).
    stride: usize,
    /// The model that made them.
    pub model: Model,
    /// A finished, lower-quality separation of the same song, heard wherever this one isn't
    /// ready yet (an upgrade in progress).
    fallback: Option<Arc<Stems>>,
}

/// What's separated so far, a flag per chunk: frame `i` belongs to chunk `i / stride` (the
/// last chunk takes whatever is left). Empty = a finished file, everything is there.
#[derive(Default)]
struct Ready {
    done: Box<[AtomicBool]>,
    count: std::sync::atomic::AtomicUsize,
}

fn chunk_count(frames: usize, g: Geom) -> usize {
    if frames <= g.chunk {
        1
    } else {
        (frames - g.overlap).div_ceil(g.stride())
    }
}

/// The chunk to separate next: the first one still missing from where the listener is (or,
/// if the deck is moving, will be once a chunk taking `lead` frames of playback is done) to
/// the end, and after that from the beginning.
fn next_chunk(done: &[bool], want: usize, lead: usize, stride: usize) -> Option<usize> {
    let chunks = done.len();
    let here = (want / stride).min(chunks.saturating_sub(1));
    // Not worth starting the chunk under the playhead if it will have left it by the time
    // the chunk is ready.
    let kt = ((want + lead) / stride).min(chunks.saturating_sub(1)).max(here);
    (kt..chunks).chain(0..kt).find(|&k| !done[k])
}

const Q: f32 = 32767.0;

/// Write chunk `k`'s separated audio (`at(channel 0..6, i)`) into the cache image. Where it
/// overlaps a neighbour that's already there the two are cross-faded, whichever came first;
/// where the neighbour is still missing the chunk's own audio stands until it arrives.
fn lay_chunk(map: &mut [u8], frames: usize, k: usize, done: &[bool], g: Geom, at: impl Fn(usize, usize) -> f32) {
    let chunks = done.len();
    let stride = g.stride();
    let start = k * stride;
    let len = g.chunk.min(frames - start);
    let prev = k > 0 && done[k - 1];
    let next = k + 1 < chunks && done[k + 1];
    for i in 0..len {
        let o = HEADER + (start + i) * 12;
        for c in 0..6 {
            let mut v = at(c, i);
            let b = &mut map[o + c * 2..o + c * 2 + 2];
            let stored = || i16::from_le_bytes([b[0], b[1]]) as f32 / Q;
            if i < g.overlap && prev {
                let w = i as f32 / g.overlap as f32; // this chunk fading in
                v = stored() * (1.0 - w) + v * w;
            } else if i >= stride && next {
                let w = (i - stride) as f32 / g.overlap as f32; // the next chunk fading in
                v = v * (1.0 - w) + stored() * w;
            }
            b.copy_from_slice(&((v.clamp(-1.0, 1.0) * Q) as i16).to_le_bytes());
        }
    }
}

const HEADER: usize = 16;

impl Stems {
    /// The best stems cached for this song.
    pub fn open(song_id: &str) -> Option<Arc<Stems>> {
        Model::ALL.into_iter().find_map(|m| Self::open_model(song_id, m))
    }

    fn open_model(song_id: &str, model: Model) -> Option<Arc<Stems>> {
        Self::open_file(&cache_path(song_id, model), model)
    }

    /// A finished cache file, if it's in the current layout and made by `model`.
    fn open_file(path: &std::path::Path, model: Model) -> Option<Arc<Stems>> {
        let f = std::fs::File::open(path).ok()?;
        // SAFETY: finished cache files are never modified (they're written under another name).
        let map = unsafe { memmap2::Mmap::map(&f) }.ok()?;
        if map.len() < HEADER || &map[..4] != b"DKST" {
            return None;
        }
        let layout = u16::from_le_bytes([map[4], map[5]]);
        let id = u16::from_le_bytes([map[6], map[7]]);
        if layout != CACHE_V || id != model.id() {
            return None;
        }
        let frames = u64::from_le_bytes(map[8..16].try_into().ok()?) as usize;
        if map.len() < HEADER + frames * 12 {
            return None;
        }
        Some(Arc::new(Stems { map, frames, prog: Arc::new(Ready::default()), stride: model.geom().stride(), model, fallback: None }))
    }

    /// Is the separation finished (not counting a fallback)?
    pub fn finished(&self) -> bool {
        let p = &self.prog;
        p.done.is_empty() || p.count.load(Ordering::Acquire) >= p.done.len()
    }

    /// Frames separated so far (`frames` once finished, or while a finished fallback covers
    /// the rest).
    pub fn ready_frames(&self) -> usize {
        if self.fallback.is_some() || self.finished() {
            return self.frames;
        }
        (self.prog.count.load(Ordering::Acquire) * self.stride).min(self.frames)
    }

    /// Which chunks are separated (one byte each, 1 = ready), empty once the whole song is.
    /// Chunk `k` covers frames from `k * chunk_frames()`.
    pub fn chunk_map(&self) -> Vec<u8> {
        if self.fallback.is_some() || self.finished() {
            return Vec::new();
        }
        self.prog.done.iter().map(|c| c.load(Ordering::Relaxed) as u8).collect()
    }

    /// Frames each entry of `chunk_map` stands for (at `RATE`).
    pub fn chunk_frames(&self) -> usize {
        self.stride
    }

    #[inline(always)]
    fn own_ready(&self, i: usize) -> bool {
        let d = &self.prog.done;
        i < self.frames && (d.is_empty() || d[(i / self.stride).min(d.len() - 1)].load(Ordering::Relaxed))
    }

    /// Is frame `i` separated yet?
    #[inline(always)]
    pub fn ready_at(&self, i: usize) -> bool {
        self.own_ready(i) || (i < self.frames && self.fallback.is_some())
    }

    /// (vocals, drums, bass) stereo samples at frame `i` (44.1 kHz); None if not separated yet.
    #[inline(always)]
    pub fn frame(&self, i: usize) -> Option<[(f32, f32); 3]> {
        if !self.own_ready(i) {
            return self.fallback.as_ref().and_then(|f| f.frame(i));
        }
        const S: f32 = 1.0 / 32768.0;
        let b = &self.map[HEADER + i * 12..HEADER + i * 12 + 12];
        let s = |k: usize| i16::from_le_bytes([b[k * 2], b[k * 2 + 1]]) as f32 * S;
        Some([(s(0), s(1)), (s(2), s(3)), (s(4), s(5))])
    }
}

/// After a model is dropped: hand the freed heap back to the system (glibc otherwise keeps
/// much of the ~1 GB a model used, and the app looks as big as while separating).
pub fn trim_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::malloc_trim(0);
    }
}

/// A loaded separation model, kept between songs (loading HTDemucs takes ~15 s, Spleeter
/// well under one).
pub struct Separator {
    net: Net,
    pub model: Model,
    /// Where it runs (GPU when there is a usable one, see `gpu`).
    pub backend: crate::gpu::Backend,
    /// CPU threads it was loaded with.
    pub threads: usize,
}

enum Net {
    Demucs(ort::session::Session),
    Spleeter(Box<spleeter::Spleeter>),
}

impl Separator {
    /// Load a model. Runs at low priority with `threads` threads: separation uses whatever
    /// CPU is spare, and playback and the UI always come first. On a GPU the CPU threads only
    /// feed it.
    pub fn load(model: Model, threads: usize) -> anyhow::Result<Self> {
        if !model.ready() {
            bail!("the stem model isn't downloaded");
        }
        lower_priority();
        let threads = threads.max(1);
        let (net, backend) = match model {
            Model::Full => {
                use ort::session::builder::GraphOptimizationLevel;
                // Graph optimisation off: with it on, ONNX Runtime needs 3–5 GB to prepare this
                // model, and it's barely faster.
                let (session, backend) = crate::gpu::open(&model_file(&FULL_FILES[0]), true, |b| {
                    Ok(b.with_optimization_level(GraphOptimizationLevel::Disable)?
                        .with_intra_threads(threads)?
                        .with_memory_pattern(false)?
                        // Idle worker threads sleep instead of spinning: spinning burns CPU, and with
                        // two separations side by side they fight. Measured ~20% faster with it off.
                        .with_intra_op_spinning(false)?
                        .with_inter_op_spinning(false)?)
                })
                .map_err(|e| anyhow!("couldn't load the stem model: {e}"))?;
                (Net::Demucs(session), backend)
            }
            Model::Fast => (Net::Spleeter(Box::new(spleeter::Spleeter::load(threads)?)), crate::gpu::Backend::Cpu),
        };
        crate::gpu::record_stems(backend);
        Ok(Self { net, model, backend, threads })
    }

    /// Separate one chunk (`l`, `r`: the model's chunk length, zero-padded past the audio).
    /// Returns vocals L, vocals R, drums L, drums R, bass L, bass R, one after the other,
    /// each `chunk` long.
    fn run(&mut self, l: &[f32], r: &[f32], opts: &ort::session::RunOptions) -> anyhow::Result<Vec<f32>> {
        match &mut self.net {
            Net::Demucs(session) => {
                use ort::value::Tensor;
                let chunk = Model::Full.geom().chunk;
                let input_name = session.inputs()[0].name().to_string();
                let mut input = Vec::with_capacity(2 * chunk);
                input.extend_from_slice(l);
                input.extend_from_slice(r);
                let tensor = Tensor::from_array(([1usize, 2, chunk], input.into_boxed_slice()))?;
                let outputs = session.run_with_options(ort::inputs![input_name.as_str() => tensor], opts)?;
                let (_, stems) = outputs[0].try_extract_tensor::<f32>()?;
                // stems: [1, 4, 2, chunk] as drums, bass, other, vocals; kept: vocals, drums, bass.
                const KEEP: [usize; 3] = [3, 0, 1];
                let mut out = Vec::with_capacity(6 * chunk);
                for s in KEEP {
                    out.extend_from_slice(&stems[s * 2 * chunk..(s * 2 + 2) * chunk]);
                }
                Ok(out)
            }
            Net::Spleeter(s) => s.run(l, r, opts),
        }
    }
}

/// Spleeter 4stems: a U-Net per stem estimates that stem's magnitude spectrogram, the four
/// estimates make soft masks (they sum to one), and each mask is applied to the song's own
/// spectrum, so the original phase is kept and the stems add back up to the input exactly.
mod spleeter {
    use std::sync::Arc;

    use anyhow::anyhow;
    use realfft::num_complex::Complex;
    use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

    /// The STFT the nets were trained on: periodic Hann, 4096 / 1024 hop, at 44.1 kHz.
    const N_FFT: usize = 4096;
    const HOP: usize = 1024;
    const BINS: usize = N_FFT / 2 + 1;
    /// The nets see the lowest 1024 bins (to ~11 kHz), 512 frames at a time.
    const F: usize = 1024;
    const T: usize = 512;
    /// Zeros put before the audio, so its first samples sit under fully overlapped windows
    /// (Hann is ~0 at its edges, and dividing by it there would blow up rounding noise).
    const PAD: usize = N_FFT - HOP;
    /// Samples per chunk: exactly one 512-frame split.
    pub const CHUNK: usize = T * HOP - PAD;

    pub struct Spleeter {
        /// vocals, drums, bass, other.
        nets: Vec<ort::session::Session>,
        fft: Arc<dyn RealToComplex<f32>>,
        ifft: Arc<dyn ComplexToReal<f32>>,
        window: Vec<f32>,
    }

    impl Spleeter {
        pub fn load(threads: usize) -> anyhow::Result<Self> {
            use ort::session::builder::GraphOptimizationLevel;
            let mut nets = Vec::with_capacity(4);
            for f in super::FAST_FILES {
                // CPU only: it's already many times faster than real time there, which is the
                // point of it, and four small sessions on a GPU cost more to set up than they save.
                // Basic optimisation only and no memory arena: measured as fast as full optimisation
                // (which lays out a second copy of the weights), and the arenas, one per net, held
                // on to ~1 GB between them where ~300 MB is enough.
                let (s, _) = crate::gpu::open(&super::model_file(f), false, |b| {
                    Ok(b.with_optimization_level(GraphOptimizationLevel::Level1)?
                        .with_memory_pattern(false)?
                        .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])?
                        .with_intra_threads(threads)?
                        .with_intra_op_spinning(false)?
                        .with_inter_op_spinning(false)?)
                })
                .map_err(|e| anyhow!("couldn't load the stem model: {e}"))?;
                nets.push(s);
            }
            let mut planner = RealFftPlanner::<f32>::new();
            Ok(Self { nets, fft: planner.plan_fft_forward(N_FFT), ifft: planner.plan_fft_inverse(N_FFT), window: hann() })
        }

        pub fn run(&mut self, l: &[f32], r: &[f32], opts: &ort::session::RunOptions) -> anyhow::Result<Vec<f32>> {
            use ort::value::Tensor;
            // The song's spectrum, [channel][frame][bin], and the nets' input: its magnitudes
            // over the lowest F bins, as [2 channels, 1 split, T frames, F bins].
            let spec = [stft(&*self.fft, &self.window, l), stft(&*self.fft, &self.window, r)];
            let mut mag = vec![0f32; 2 * T * F];
            for c in 0..2 {
                for t in 0..T {
                    for k in 0..F {
                        mag[(c * T + t) * F + k] = spec[c][t * BINS + k].norm();
                    }
                }
            }
            let mut est: Vec<Vec<f32>> = Vec::with_capacity(4);
            for net in &mut self.nets {
                let name = net.inputs()[0].name().to_string();
                let tensor = Tensor::from_array(([2usize, 1, T, F], mag.clone().into_boxed_slice()))?;
                let out = net.run_with_options(ort::inputs![name.as_str() => tensor], opts)?;
                let (_, y) = out[0].try_extract_tensor::<f32>()?;
                if y.len() != 2 * T * F {
                    return Err(anyhow!("unexpected stem model output size {}", y.len()));
                }
                est.push(y.to_vec());
            }
            Ok(unmix(&*self.ifft, &self.window, &spec, &est))
        }
    }

    /// Periodic Hann (not the symmetric one: the nets were trained with this).
    fn hann() -> Vec<f32> {
        (0..N_FFT).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / N_FFT as f64).cos()) as f32).collect()
    }

    /// T frames of the chunk (after PAD zeros), [frame][bin].
    fn stft(fft: &dyn RealToComplex<f32>, window: &[f32], x: &[f32]) -> Vec<Complex<f32>> {
        let mut out = vec![Complex::default(); T * BINS];
        let mut buf = vec![0f32; N_FFT];
        let mut scratch = fft.make_scratch_vec();
        for t in 0..T {
            for (j, b) in buf.iter_mut().enumerate() {
                let at = (t * HOP + j).wrapping_sub(PAD);
                *b = x.get(at).copied().unwrap_or(0.0) * window[j];
            }
            let _ = fft.process_with_scratch(&mut buf, &mut out[t * BINS..(t + 1) * BINS], &mut scratch);
        }
        out
    }

    /// Masks from the four estimates, applied to the spectrum and turned back into sound:
    /// vocals, drums, bass (L, R each), CHUNK samples apiece.
    fn unmix(ifft: &dyn ComplexToReal<f32>, window: &[f32], spec: &[Vec<Complex<f32>>; 2], est: &[Vec<f32>]) -> Vec<f32> {
        const EPS: f32 = 1e-10;
        let span = (T - 1) * HOP + N_FFT;
        // Overlap-add normalisation: the sum of squared windows over each sample.
        let mut wsum = vec![0f32; span];
        for t in 0..T {
            for j in 0..N_FFT {
                wsum[t * HOP + j] += window[j] * window[j];
            }
        }
        let mut out = vec![0f32; 6 * CHUNK];
        let mut acc = vec![0f32; span];
        let mut bins = vec![Complex::<f32>::default(); BINS];
        let mut frame = vec![0f32; N_FFT];
        let mut mask = vec![0f32; F];
        let mut scratch = ifft.make_scratch_vec();
        for s in 0..3 {
            for c in 0..2 {
                acc.fill(0.0);
                for t in 0..T {
                    let row = (c * T + t) * F;
                    let mut mean = 0f32;
                    for k in 0..F {
                        let total: f32 = est.iter().map(|e| e[row + k] * e[row + k]).sum::<f32>() + EPS;
                        let e = est[s][row + k];
                        mask[k] = (e * e + EPS / 4.0) / total;
                        mean += mask[k];
                    }
                    // Above the nets' range each bin gets the frame's average mask, so the top
                    // of the spectrum is shared out too instead of lost.
                    mean /= F as f32;
                    let sp = &spec[c][t * BINS..(t + 1) * BINS];
                    for k in 0..BINS {
                        bins[k] = sp[k] * if k < F { mask[k] } else { mean };
                    }
                    // A real signal's DC and Nyquist bins have no imaginary part.
                    bins[0].im = 0.0;
                    bins[BINS - 1].im = 0.0;
                    let _ = ifft.process_with_scratch(&mut bins, &mut frame, &mut scratch);
                    let a = &mut acc[t * HOP..t * HOP + N_FFT];
                    for j in 0..N_FFT {
                        // realfft's inverse isn't normalised.
                        a[j] += frame[j] * window[j] / N_FFT as f32;
                    }
                }
                let o = &mut out[(s * 2 + c) * CHUNK..(s * 2 + c + 1) * CHUNK];
                for (i, v) in o.iter_mut().enumerate() {
                    let w = wsum[PAD + i];
                    *v = if w > 1e-8 { acc[PAD + i] / w } else { 0.0 };
                }
            }
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The analysis and resynthesis around the nets: with every mask at 1, a chunk comes
        /// back as it went in, and with the masks the nets' estimates make, the three stems
        /// plus "other" add up to the input.
        #[test]
        fn stft_round_trip_and_masks_sum_to_the_input() {
            let mut planner = RealFftPlanner::<f32>::new();
            let (fft, ifft, w) = (planner.plan_fft_forward(N_FFT), planner.plan_fft_inverse(N_FFT), hann());
            let sig = |c: usize| -> Vec<f32> { (0..CHUNK).map(|i| 0.3 * ((i as f32) * (0.01 + 0.003 * c as f32)).sin() + 0.1 * ((i * 7919 % 1000) as f32 / 1000.0 - 0.5)).collect() };
            let (l, r) = (sig(0), sig(1));
            let spec = [stft(&*fft, &w, &l), stft(&*fft, &w, &r)];
            // Vocals estimate everything, the rest nothing: vocals = the input.
            let mut est = vec![vec![0f32; 2 * T * F]; 4];
            est[0].fill(1.0);
            let out = unmix(&*ifft, &w, &spec, &est);
            let worst = (0..CHUNK).map(|i| (out[i] - l[i]).abs().max((out[CHUNK + i] - r[i]).abs())).fold(0f32, f32::max);
            assert!(worst < 1e-4, "round trip off by {worst}");
            // Arbitrary estimates: vocals + drums + bass + other (whose mask is what's left)
            // must still be the input, so the deck's "other" (input minus the three) is right.
            let est: Vec<Vec<f32>> = (0..4).map(|s| (0..2 * T * F).map(|i| ((i * (s + 3)) % 17) as f32 * 0.1).collect()).collect();
            let three = unmix(&*ifft, &w, &spec, &est);
            let mut est_o = est.clone();
            est_o.swap(0, 3); // "other" in the vocals slot
            let other = unmix(&*ifft, &w, &spec, &est_o);
            let worst = (0..CHUNK)
                .map(|i| (three[i] + three[2 * CHUNK + i] + three[4 * CHUNK + i] + other[i] - l[i]).abs())
                .fold(0f32, f32::max);
            assert!(worst < 1e-3, "stems don't add up: off by {worst}");
        }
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
    let e = ort::init().with_name("blackbird-stems").build()?;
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
/// they arrive; `progress(fraction, eta_secs)`. Redoing a fast separation with the full model,
/// the fast stems are heard wherever the new ones aren't ready yet, and removed once they are.
pub fn separate(
    sep: &mut Separator,
    song_id: &str,
    track: &TrackBuffer,
    mut target: impl FnMut() -> Option<(usize, bool)>,
    cancel: &AtomicBool,
    on_start: impl FnOnce(Arc<Stems>),
    mut progress: impl FnMut(f32, Option<f64>),
) -> anyhow::Result<()> {
    if !track.is_done() {
        bail!("the track hasn't finished loading");
    }
    let model = sep.model;
    let g = model.geom();
    let stride = g.stride();
    let (inl, inr) = input_at_model_rate(track);
    let n = inl.len();
    if n == 0 {
        bail!("empty track");
    }
    let chunks = chunk_count(n, g);

    // The cache file at full size up front, filled in place through a shared mapping.
    std::fs::create_dir_all(cache_dir())?;
    let path = cache_path(song_id, model);
    let tmp = path.with_extension("part");
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&tmp)?;
    file.set_len((HEADER + n * 12) as u64)?;
    // SAFETY: only this function writes the file, and readers only look at what's marked ready.
    let mut wmap = unsafe { memmap2::MmapMut::map_mut(&file) }?;
    wmap[..4].copy_from_slice(b"DKST");
    wmap[4..6].copy_from_slice(&CACHE_V.to_le_bytes());
    wmap[6..8].copy_from_slice(&model.id().to_le_bytes());
    wmap[8..16].copy_from_slice(&(n as u64).to_le_bytes());

    // A finished separation by a lesser model stands in until this one is done.
    let fallback = Model::ALL.into_iter().filter(|&m| m < model).find_map(|m| Stems::open_model(song_id, m)).filter(|f| f.frames == n);
    let prog = Arc::new(Ready { done: (0..chunks).map(|_| AtomicBool::new(false)).collect(), count: Default::default() });
    let rmap = unsafe { memmap2::Mmap::map(&file) }?;
    on_start(Arc::new(Stems { map: rmap, frames: n, prog: prog.clone(), stride, model, fallback }));

    let fail = |e: anyhow::Error| {
        let _ = std::fs::remove_file(&tmp);
        e
    };
    let started = Instant::now();
    let mut done = vec![false; chunks];
    let mut done_chunks = 0usize;
    // How long a chunk takes, in frames of playback: a moving deck is aimed that far ahead.
    let mut chunk_frames = 0usize;
    // For the speed record: new audio separated, and the time the model spent on it.
    let mut new_frames = 0usize;
    let mut work_secs = 0f64;
    let opts = ort::session::RunOptions::new().map_err(|e| fail(anyhow!("{e}")))?;
    let mut inputl = vec![0f32; g.chunk];
    let mut inputr = vec![0f32; g.chunk];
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
        let Some(k) = next_chunk(&done, want.min(n - 1), if moving { chunk_frames } else { 0 }, stride) else { break };
        let t0 = Instant::now();
        let start = k * stride;
        let len = g.chunk.min(n - start);
        inputl.fill(0.0);
        inputr.fill(0.0);
        inputl[..len].copy_from_slice(&inl[start..start + len]);
        inputr[..len].copy_from_slice(&inr[start..start + len]);
        let out = match sep.run(&inputl, &inputr, &opts) {
            Ok(o) => o,
            Err(_) if cancel.load(Ordering::Relaxed) => return Err(fail(anyhow!("cancelled"))),
            Err(e) => return Err(fail(anyhow!("separation failed: {e}"))),
        };
        lay_chunk(&mut wmap, n, k, &done, g, |c, i| out[c * g.chunk + i]);
        done[k] = true;
        prog.done[k].store(true, Ordering::Release);
        prog.count.fetch_add(1, Ordering::Release);
        let took = t0.elapsed().as_secs_f64();
        chunk_frames = (took * RATE as f64) as usize;
        work_secs += took;
        new_frames += len.min(stride);

        done_chunks += 1;
        let frac = done_chunks as f32 / chunks as f32;
        let el = started.elapsed().as_secs_f64();
        progress(frac, Some(el / frac as f64 - el));
    } Ok(()) };
    // Cancelling stops the chunk being worked on (one takes up to a minute on a small CPU),
    // not just the next one.
    let finished = AtomicBool::new(false);
    let r = std::thread::scope(|sc| {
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
    });
    // Remembered even for a cancelled run: it says as much about this machine.
    record_speed(model, sep.backend, sep.threads, new_frames as f64 / RATE as f64, work_secs);
    r?;
    wmap.flush()?;
    drop(wmap);
    std::fs::rename(&tmp, &path)?;
    // Superseded: the lesser separations go (a deck still holding one keeps its mapping; where
    // the OS won't delete a mapped file, the cache limit clears it later).
    for m in Model::ALL.into_iter().filter(|&m| m < model) {
        let _ = std::fs::remove_file(cache_path(song_id, m));
    }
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

    const G: Geom = Model::Full.geom();
    const STRIDE: usize = G.stride();
    const OVERLAP: usize = G.overlap;

    #[test]
    fn next_chunk_follows_the_playhead() {
        let mut done = vec![false; 20];
        let f = |k: usize| k * STRIDE + 10;
        // Starts under the playhead, wherever that is.
        assert_eq!(next_chunk(&done, f(7), 0, STRIDE), Some(7));
        done[7] = true;
        done[8] = true;
        // Carries on ahead of it...
        assert_eq!(next_chunk(&done, f(7), 0, STRIDE), Some(9));
        // ...jumps when the playhead does (a seek, or a mix-in point picked later)...
        assert_eq!(next_chunk(&done, f(14), 0, STRIDE), Some(14));
        // ...and comes back for what's missing behind once everything ahead is there.
        for d in &mut done[9..] {
            *d = true;
        }
        assert_eq!(next_chunk(&done, f(14), 0, STRIDE), Some(0));
        // A moving deck: the chunk it will have left by the time it's ready is skipped for now.
        let mut done = vec![false; 20];
        assert_eq!(next_chunk(&done, f(3), STRIDE / 2, STRIDE), Some(3));
        assert_eq!(next_chunk(&done, (4 * STRIDE) - 100, STRIDE / 2, STRIDE), Some(4));
        // Past the end is the last chunk; all done is None.
        assert_eq!(next_chunk(&done, 100 * STRIDE, 0, STRIDE), Some(19));
        done.fill(true);
        assert_eq!(next_chunk(&done, f(3), 0, STRIDE), None);
    }

    #[test]
    fn chunks_laid_in_any_order_give_the_same_audio() {
        // A stand-in for the model: every chunk "hears" the same underlying signal, plus a
        // little of its own colour (as real chunks differ slightly), so the cross-fades matter.
        let frames = 5 * STRIDE + OVERLAP + 12_345;
        let chunks = chunk_count(frames, G);
        assert_eq!(chunks, 6);
        let out = |k: usize, c: usize, i: usize| -> f32 {
            let f = k * STRIDE + i;
            0.5 * ((f as f32) * 0.0007 + c as f32).sin() + 0.02 * (k as f32 - 2.5)
        };
        let lay = |order: &[usize]| -> Vec<u8> {
            let mut map = vec![0u8; HEADER + frames * 12];
            let mut done = vec![false; chunks];
            for &k in order {
                lay_chunk(&mut map, frames, k, &done, G, |c, i| out(k, c, i));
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
        let prog = Arc::new(Ready { done: (0..chunk_count(frames, G)).map(|_| AtomicBool::new(false)).collect(), count: Default::default() });
        let file = tempfile();
        file.set_len((HEADER + frames * 12) as u64).unwrap();
        let st = Stems { map: unsafe { memmap2::Mmap::map(&file) }.unwrap(), frames, prog: prog.clone(), stride: STRIDE, model: Model::Full, fallback: None };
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

    /// A cache image of `frames` frames by `model`, every sample `v`.
    fn image(frames: usize, model: Model, v: i16) -> std::fs::File {
        let mut b = vec![0u8; HEADER + frames * 12];
        b[..4].copy_from_slice(b"DKST");
        b[4..6].copy_from_slice(&CACHE_V.to_le_bytes());
        b[6..8].copy_from_slice(&model.id().to_le_bytes());
        b[8..16].copy_from_slice(&(frames as u64).to_le_bytes());
        for x in b[HEADER..].chunks_exact_mut(2) {
            x.copy_from_slice(&v.to_le_bytes());
        }
        let mut f = tempfile();
        f.write_all(&b).unwrap();
        f
    }

    #[test]
    fn cache_files_say_which_model_made_them() {
        let dir = std::env::temp_dir().join(format!("blackbird-stems-hdr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for m in Model::ALL {
            let p = dir.join(m.name());
            let mut f = image(1000, m, 100);
            let mut bytes = Vec::new();
            use std::io::Seek;
            f.rewind().unwrap();
            f.read_to_end(&mut bytes).unwrap();
            std::fs::write(&p, &bytes).unwrap();
            let st = Stems::open_file(&p, m).expect("opens as its own model");
            assert_eq!((st.model, st.frames), (m, 1000));
            assert!(st.finished() && st.frame(999).is_some());
            // Never taken for the other model's.
            let other = if m == Model::Full { Model::Fast } else { Model::Full };
            assert!(Stems::open_file(&p, other).is_none());
        }
        // A file from before there were two models (layout 1 as a u32) is a full one.
        let mut old = vec![0u8; HEADER + 12];
        old[..4].copy_from_slice(b"DKST");
        old[4..8].copy_from_slice(&1u32.to_le_bytes());
        old[8..16].copy_from_slice(&1u64.to_le_bytes());
        let p = dir.join("old");
        std::fs::write(&p, &old).unwrap();
        assert!(Stems::open_file(&p, Model::Full).is_some());
        assert!(Stems::open_file(&p, Model::Fast).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_upgrade_plays_the_fast_stems_where_the_full_ones_are_missing() {
        let fast_g = Model::Fast.geom();
        let frames = 2 * STRIDE + 100;
        let ff = image(frames, Model::Fast, 1000);
        let fast = Arc::new(Stems { map: unsafe { memmap2::Mmap::map(&ff) }.unwrap(), frames, prog: Arc::new(Ready::default()), stride: fast_g.stride(), model: Model::Fast, fallback: None });
        let prog = Arc::new(Ready { done: (0..chunk_count(frames, G)).map(|_| AtomicBool::new(false)).collect(), count: Default::default() });
        let full_f = image(frames, Model::Full, 2000);
        let up = Stems { map: unsafe { memmap2::Mmap::map(&full_f) }.unwrap(), frames, prog: prog.clone(), stride: STRIDE, model: Model::Full, fallback: Some(fast) };
        let val = |i: usize| (up.frame(i).unwrap()[0].0 * 32768.0).round() as i32;
        // Nothing of the new one yet: the fast stems everywhere, and the deck counts it as all ready.
        assert_eq!(val(10), 1000);
        assert!(up.ready_at(frames - 1) && !up.ready_at(frames));
        assert_eq!(up.ready_frames(), frames);
        assert!(up.chunk_map().is_empty() && !up.finished());
        // A chunk of the full one arrives: heard there, the fast one elsewhere.
        prog.done[1].store(true, Ordering::Release);
        prog.count.fetch_add(1, Ordering::Release);
        assert_eq!(val(STRIDE + 5), 2000);
        assert_eq!(val(5), 1000);
    }

    #[test]
    fn spleeter_chunks_are_one_split() {
        let g = Model::Fast.geom();
        assert_eq!(g.chunk, 512 * 1024 - 3072);
        assert_eq!(chunk_count(g.chunk, g), 1);
        assert_eq!(chunk_count(g.chunk + 1, g), 2);
        // A 4-minute song.
        assert_eq!(chunk_count(240 * 44_100, g), (240 * 44_100 - g.overlap).div_ceil(g.stride()));
    }

    #[test]
    fn auto_picks_by_measured_speed_then_by_hardware() {
        // Measured: the full model only where it beats real time with room to spare.
        assert_eq!(decide(Some(3.0), 4, Some(4000), false, false), (Model::Full, Why::Measured));
        assert_eq!(decide(Some(1.0), 32, Some(64_000), true, false), (Model::Fast, Why::Measured));
        // Guessed: a GPU, Apple silicon or a big CPU take the full model...
        assert_eq!(decide(None, 8, Some(16_000), true, false).0, Model::Full);
        assert_eq!(decide(None, 8, Some(16_000), false, true).0, Model::Full);
        assert_eq!(decide(None, 16, Some(32_000), false, false), (Model::Full, Why::Guessed));
        // ...a 4-core laptop the fast one, as does anything short of memory.
        assert_eq!(decide(None, 8, Some(16_000), false, false).0, Model::Fast);
        assert_eq!(decide(None, 16, Some(8_000), false, false).0, Model::Fast);
        assert_eq!(decide(None, 16, Some(4_000), true, false).0, Model::Fast);
    }

    #[test]
    fn measured_speeds_scale_with_threads_and_settle() {
        let mut s = Speeds::default();
        assert_eq!(full_speed_estimate(&s, false, 2), None);
        // 0.4x real time per thread on the CPU: 0.8x with the background's two threads.
        s.add(Model::Full, false, 0.4);
        assert!((full_speed_estimate(&s, false, 2).unwrap() - 0.8).abs() < 1e-9);
        // A GPU measurement counts while the GPU is in use, not otherwise.
        s.add(Model::Full, true, 6.0);
        assert_eq!(full_speed_estimate(&s, true, 2), Some(6.0));
        assert!((full_speed_estimate(&s, false, 2).unwrap() - 0.8).abs() < 1e-9);
        // One odd run moves it a third of the way.
        s.add(Model::Full, false, 1.0);
        let m = s.get(Model::Full, false).unwrap();
        assert!((m.speed - 0.6).abs() < 1e-9 && m.runs == 2);
        // Survives the file.
        let back: Speeds = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.get(Model::Full, true), s.get(Model::Full, true));
    }

    #[test]
    fn pick_uses_what_is_downloaded() {
        use Model::*;
        let auto = Choice::Auto;
        // Auto: its preference when downloaded, else the other model, else nothing.
        assert_eq!(pick_from(auto, Fast, true, true), Some(Fast));
        assert_eq!(pick_from(auto, Fast, true, false), Some(Full));
        assert_eq!(pick_from(auto, Full, false, true), Some(Fast));
        assert_eq!(pick_from(auto, Full, false, false), None);
        // A model chosen by hand is used only if it's there.
        assert_eq!(pick_from(Choice::Only(Full), Fast, true, true), Some(Full));
        assert_eq!(pick_from(Choice::Only(Fast), Full, true, false), None);
        assert_eq!(Choice::parse("fast"), Choice::Only(Fast));
        assert_eq!(Choice::parse("whatever"), Choice::Auto);
        assert!(Full > Fast);
    }

    fn tempfile() -> std::fs::File {
        let p = std::env::temp_dir().join(format!("blackbird-stems-test-{}-{:?}", std::process::id(), std::thread::current().id()));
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
