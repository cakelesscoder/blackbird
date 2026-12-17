//! Offline downloads: saved under ~/Music/Blackbird/Artist/Album/, indexed by song id so
//! playback prefers the local copy. Each is the original file or, to save space, the server's
//! MP3 transcode at a chosen bitrate.
//!
//! Downloads are grouped into collections (an album, a playlist, or single songs) so they can be
//! managed together; playlists can stay in sync with the server. A lost or stalled connection
//! doesn't fail a download: it waits and picks up again (originals resume where they stopped).
//! What's still to download is saved, so quitting doesn't lose it.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use crate::host::{AppHandle, Emitter};
use tokio::io::AsyncWriteExt;

use crate::config;
use crate::netstate;
use crate::player::Song;
use crate::subsonic::Subsonic;

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub path: PathBuf,
    pub size: u64,
    pub song: Song,
    /// "original", or the bitrate it was transcoded to ("320", "192", ...).
    #[serde(default = "original")]
    pub quality: String,
}

fn original() -> String {
    "original".into()
}

/// Downloads kept together: an album, a playlist, or the songs downloaded one by one.
#[derive(Clone, Serialize, Deserialize)]
pub struct Collection {
    /// "album:<id>", "playlist:<id>" or "songs".
    pub key: String,
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub cover_art: Option<String>,
    /// In the collection's own order.
    pub song_ids: Vec<String>,
    /// What it was asked for at ("original" or a bitrate).
    pub quality: String,
    /// Playlists: download songs added on the server, drop ones taken off it.
    #[serde(default)]
    pub sync: bool,
    #[serde(default)]
    pub added: u64,
}

/// What the UI is told about a collection.
#[derive(Clone, Serialize)]
pub struct CollectionView {
    #[serde(flatten)]
    pub c: Collection,
    pub have: usize,
    pub bytes: u64,
}

/// Where a download in the UI's request belongs.
#[derive(Clone, Deserialize)]
pub struct Target {
    pub kind: String,
    pub id: Option<String>,
    pub name: String,
    pub cover_art: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct Progress {
    pub id: String,
    pub title: String,
    pub artist: Option<String>,
    /// queued | downloading | waiting (to try again) | done | error
    pub state: &'static str,
    pub received: u64,
    /// Bytes expected (the server's figure, or an estimate for a transcode).
    pub total: u64,
    pub error: Option<String>,
    pub quality: String,
    pub collection: Option<String>,
    /// Waiting: seconds until it tries again.
    pub retry_in: Option<u64>,
    /// Waiting: what went wrong last time.
    pub reason: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct Status {
    pub items: Vec<Progress>,
    /// You paused downloading (or the disk filled up).
    pub paused: bool,
    /// Paused because the disk is full.
    pub disk_full: bool,
    /// Waiting for the server to be reachable (or offline mode).
    pub offline: bool,
    /// Bytes per second over the last few seconds.
    pub speed: f64,
    /// Bytes still to come for everything queued.
    pub remaining: u64,
    /// This batch: finished (or failed) / all of it (resets when everything's finished).
    pub done: usize,
    pub total: usize,
}

/// A song to download, as saved between runs.
#[derive(Clone, Serialize, Deserialize)]
struct Job {
    song: Song,
    /// None: the original file; Some: MP3 at this bitrate.
    kbps: Option<u32>,
    collection: Option<String>,
    /// It failed with this (kept so it can be retried after a restart).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed: Option<String>,
}

struct Item {
    job: Job,
    p: Progress,
    /// Waiting: not before this.
    due: Instant,
    /// Tries in a row that got nothing.
    attempts: u32,
    running: bool,
    /// Set to stop it (cancelled).
    cancel: Arc<AtomicBool>,
}

impl Item {
    fn pending(&self) -> bool {
        matches!(self.p.state, "queued" | "downloading" | "waiting")
    }
}

#[derive(Default)]
struct Queue {
    /// In the order they were asked for (the UI lists them so).
    items: Vec<Item>,
    workers: usize,
    ticking: bool,
    /// The saved queue is out of date.
    dirty: bool,
}

#[derive(Serialize)]
pub struct Storage {
    pub dir: String,
    pub used: u64,
    pub free: Option<u64>,
}

/// Why a download stopped.
enum Fail {
    Cancelled,
    Paused,
    /// Worth trying again (a dropped connection, a busy server); bytes it got this time.
    Retry(String, u64),
    /// Trying again won't help.
    Fatal(String),
    DiskFull,
}

pub struct Downloads {
    index: Mutex<HashMap<String, Entry>>,
    index_path: PathBuf,
    collections: Mutex<Vec<Collection>>,
    collections_path: PathBuf,
    queue_path: PathBuf,
    /// Writes of the files above, one at a time (they share a temp file each).
    saving: Mutex<()>,
    pub root: PathBuf,
    covers: PathBuf,
    client: reqwest::Client,
    q: Mutex<Queue>,
    paused: AtomicBool,
    disk_full: AtomicBool,
    /// The server won't give us originals with `download` (no permission): use `stream`.
    no_download: AtomicBool,
    /// Bytes received by all downloads, for the speed readout.
    bytes: AtomicU64,
    speed: Mutex<(f64, u64, Instant)>,
}

const MAX_WORKERS: usize = 3;
/// Tries in a row that get nothing before a download is given up on.
const MAX_ATTEMPTS: u32 = 8;
/// No data for this long: the connection is stuck; drop it and try again.
const STALL: Duration = Duration::from_secs(20);
/// The server must start answering within this (a transcode takes a moment to start).
const ANSWER: Duration = Duration::from_secs(45);

fn clean(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { '_' } else { c })
        .collect();
    let s = s.trim().trim_matches('.').to_string();
    if s.is_empty() { "Unknown".into() } else { s.chars().take(120).collect() }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn label(kbps: Option<u32>) -> String {
    kbps.map(|k| k.to_string()).unwrap_or_else(original)
}

/// Bytes a download should come to.
pub fn expected_bytes(song: &Song, kbps: Option<u32>) -> u64 {
    let secs = song.duration.unwrap_or(240.0);
    match kbps {
        Some(k) => (secs * k as f64 * 125.0) as u64,
        None => song.extra.get("size").and_then(Value::as_u64).unwrap_or((secs * netstate::song_kbps(song) as f64 * 125.0) as u64),
    }
}

/// Seconds to wait before trying again after `attempts` tries that got nothing.
fn backoff(attempts: u32) -> u64 {
    [2, 5, 10, 20, 30][(attempts.saturating_sub(1) as usize).min(4)]
}

fn is_disk_full(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::StorageFull || e.kind() == std::io::ErrorKind::QuotaExceeded || matches!(e.raw_os_error(), Some(28) | Some(112))
}

fn io_fail(e: std::io::Error) -> Fail {
    if is_disk_full(&e) { Fail::DiskFull } else { Fail::Fatal(format!("Couldn't save the file: {e}")) }
}

/// A request that didn't get an answer.
fn send_fail(e: reqwest::Error) -> Fail {
    let e = anyhow::Error::new(e);
    netstate::report_err(&e);
    let r = e.downcast_ref::<reqwest::Error>().unwrap();
    if r.is_timeout() {
        Fail::Retry("The server took too long to answer".into(), 0)
    } else if r.is_connect() || r.is_request() || r.is_body() {
        Fail::Retry("Couldn't reach the server".into(), 0)
    } else {
        Fail::Fatal(format!("{e:#}"))
    }
}

/// The server answered with an HTTP error.
fn status_fail(s: reqwest::StatusCode) -> Fail {
    match s.as_u16() {
        408 | 429 | 500..=599 => Fail::Retry(format!("The server is busy ({})", s.as_u16()), 0),
        404 | 410 => Fail::Fatal("Not on the server any more".into()),
        401 | 403 => Fail::Fatal("The server refused (does your account have download permission?)".into()),
        n => Fail::Fatal(format!("The server answered {n}")),
    }
}

/// The message in a Subsonic error answer.
fn subsonic_message(body: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body).ok()?;
    v.get("subsonic-response")?.get("error")?.get("message")?.as_str().map(str::to_string)
}

impl Downloads {
    pub fn new() -> Arc<Self> {
        let index_path = config::data_dir().join("downloads.json");
        let mut index: HashMap<String, Entry> = config::load(&index_path).unwrap_or_default();
        index.retain(|_, e| e.path.exists());
        let collections_path = config::data_dir().join("download-collections.json");
        let mut collections: Vec<Collection> = config::load(&collections_path).unwrap_or_default();
        // Downloads from before collections (or whose collection went): under Songs.
        let grouped: HashSet<String> = collections.iter().flat_map(|c| c.song_ids.iter().cloned()).collect();
        let mut loose: Vec<&Entry> = index.values().filter(|e| !grouped.contains(&e.song.id)).collect();
        loose.sort_by_key(|e| (e.song.artist.clone(), e.song.album.clone(), e.song.extra.get("track").and_then(Value::as_u64)));
        if !loose.is_empty() {
            let ids: Vec<String> = loose.iter().map(|e| e.song.id.clone()).collect();
            match collections.iter_mut().find(|c| c.key == "songs") {
                Some(c) => c.song_ids.extend(ids),
                None => collections.push(Collection { key: "songs".into(), kind: "songs".into(), name: "Songs".into(), cover_art: None, song_ids: ids, quality: original(), sync: false, added: now() }),
            }
        }
        // What was still to download when Blackbird last closed (it starts once the server's known).
        let queue_path = config::data_dir().join("downloads-queue.json");
        let saved: Vec<Job> = config::load(&queue_path).unwrap_or_default();
        let items = saved
            .into_iter()
            .filter(|j| index.get(&j.song.id).is_none_or(|e| e.quality != label(j.kbps)))
            .map(|j| {
                let mut it = Self::item(j.clone());
                if let Some(e) = j.failed {
                    it.p.state = "error";
                    it.p.error = Some(e);
                }
                it
            })
            .collect();
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .tcp_keepalive(Duration::from_secs(15))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()
            .expect("http client");
        Arc::new(Self {
            index: Mutex::new(index),
            index_path,
            collections: Mutex::new(collections),
            collections_path,
            queue_path,
            saving: Mutex::new(()),
            root: config::music_dir(),
            covers: config::data_dir().join("covers"),
            client,
            q: Mutex::new(Queue { items, ..Default::default() }),
            paused: AtomicBool::new(false),
            disk_full: AtomicBool::new(false),
            no_download: AtomicBool::new(false),
            bytes: AtomicU64::new(0),
            speed: Mutex::new((0.0, 0, Instant::now())),
        })
    }

    fn item(job: Job) -> Item {
        let s = &job.song;
        let p = Progress {
            id: s.id.clone(),
            title: s.title.clone(),
            artist: s.artist.clone(),
            state: "queued",
            received: 0,
            total: expected_bytes(s, job.kbps),
            error: None,
            quality: label(job.kbps),
            collection: job.collection.clone(),
            retry_in: None,
            reason: None,
        };
        Item { job, p, due: Instant::now(), attempts: 0, running: false, cancel: Arc::new(AtomicBool::new(false)) }
    }

    pub fn local_path(&self, id: &str) -> Option<PathBuf> {
        self.index.lock().get(id).map(|e| e.path.clone()).filter(|p| p.exists())
    }

    /// The bitrate a download was transcoded to (None: the original).
    pub fn entry_kbps(&self, id: &str) -> Option<u32> {
        self.index.lock().get(id).and_then(|e| e.quality.parse().ok())
    }

    pub fn list(&self) -> Vec<Entry> {
        let mut v: Vec<Entry> = self.index.lock().values().cloned().collect();
        v.sort_by(|a, b| {
            let k = |e: &Entry| (e.song.artist.clone().unwrap_or_default().to_lowercase(), e.song.album.clone().unwrap_or_default().to_lowercase(), e.song.extra.get("discNumber").and_then(|v| v.as_u64()).unwrap_or(0), e.song.extra.get("track").and_then(|v| v.as_u64()).unwrap_or(0));
            k(a).cmp(&k(b))
        });
        v
    }

    pub fn collections(&self) -> Vec<CollectionView> {
        let idx = self.index.lock();
        let mut v: Vec<CollectionView> = self
            .collections
            .lock()
            .iter()
            .filter(|c| !c.song_ids.is_empty())
            .map(|c| {
                let (have, bytes) = c.song_ids.iter().filter_map(|id| idx.get(id)).fold((0, 0), |(n, b), e| (n + 1, b + e.size));
                CollectionView { c: c.clone(), have, bytes }
            })
            .collect();
        // Newest first; single songs last.
        v.sort_by_key(|c| (c.c.kind == "songs", std::cmp::Reverse(c.c.added)));
        v
    }

    pub fn storage(&self) -> Storage {
        let used = self.index.lock().values().map(|e| e.size).sum();
        Storage { dir: self.root.display().to_string(), used, free: crate::audio::stems::free_disk(&self.root) }
    }

    pub fn status(&self) -> Status {
        let q = self.q.lock();
        let at = Instant::now();
        let items: Vec<Progress> = q
            .items
            .iter()
            .map(|it| {
                let mut p = it.p.clone();
                if p.state == "waiting" {
                    p.retry_in = Some(it.due.saturating_duration_since(at).as_secs_f64().ceil() as u64);
                }
                p
            })
            .collect();
        let remaining = q.items.iter().filter(|i| i.pending()).map(|i| i.p.total.saturating_sub(i.p.received)).sum();
        let done = q.items.iter().filter(|i| !i.pending()).count();
        let total = q.items.len();
        let speed = self.speed.lock().0;
        Status { items, paused: self.paused.load(Ordering::Relaxed), disk_full: self.disk_full.load(Ordering::Relaxed), offline: netstate::is_offline(), speed, remaining, done, total }
    }

    fn emit(&self, app: &AppHandle) {
        let _ = app.emit("downloads", self.status());
    }

    fn save_index(&self) {
        let idx = self.index.lock().clone();
        let _g = self.saving.lock();
        if let Err(e) = config::save(&self.index_path, &idx) {
            eprintln!("failed to save download index: {e}");
        }
    }

    fn save_collections(&self) {
        let c = self.collections.lock().clone();
        let _g = self.saving.lock();
        if let Err(e) = config::save(&self.collections_path, &c) {
            eprintln!("failed to save download collections: {e}");
        }
    }

    /// Save what's still to download (and what failed), so it carries on after a restart.
    fn save_queue(&self) {
        let jobs: Vec<Job> = {
            let mut q = self.q.lock();
            q.dirty = false;
            q.items
                .iter()
                .filter(|i| i.p.state != "done")
                .map(|i| Job { failed: (i.p.state == "error").then(|| i.p.error.clone().unwrap_or_default()), ..i.job.clone() })
                .collect()
        };
        let _g = self.saving.lock();
        if let Err(e) = config::save(&self.queue_path, &jobs) {
            eprintln!("failed to save download queue: {e}");
        }
    }

    fn remove_file(&self, path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
        // tidy up empty album/artist dirs
        let mut dir = path.parent().map(|p| p.to_path_buf());
        while let Some(d) = dir {
            if d == self.root || std::fs::remove_dir(&d).is_err() {
                break;
            }
            dir = d.parent().map(|p| p.to_path_buf());
        }
    }

    /// Delete one downloaded song (it stays listed in its album / playlist, as not downloaded).
    pub fn delete(&self, id: &str) -> anyhow::Result<()> {
        let entry = self.index.lock().remove(id);
        if let Some(e) = entry {
            self.remove_file(&e.path);
        }
        // A single song goes from Songs altogether.
        if let Some(c) = self.collections.lock().iter_mut().find(|c| c.key == "songs") {
            c.song_ids.retain(|s| s != id);
        }
        self.save_index();
        self.save_collections();
        Ok(())
    }

    /// Remove a collection, deleting its songs unless another collection has them too.
    pub fn remove_collection(&self, app: &AppHandle, key: &str) {
        let gone = {
            let mut cs = self.collections.lock();
            let Some(i) = cs.iter().position(|c| c.key == key) else { return };
            let c = cs.remove(i);
            let kept: HashSet<&String> = cs.iter().flat_map(|c| c.song_ids.iter()).collect();
            c.song_ids.into_iter().filter(|id| !kept.contains(id)).collect::<Vec<_>>()
        };
        let set: HashSet<&String> = gone.iter().collect();
        self.stop_where(|it| set.contains(&it.p.id) || it.job.collection.as_deref() == Some(key));
        for id in &gone {
            if let Some(e) = self.index.lock().remove(id) {
                self.remove_file(&e.path);
            }
        }
        self.save_index();
        self.save_collections();
        self.save_queue();
        self.emit(app);
    }

    /// Take downloads out of the queue (stopping any that are running). Finished ones stay.
    /// Returns the ids taken out.
    fn stop_where(&self, f: impl Fn(&Item) -> bool) -> Vec<String> {
        let mut q = self.q.lock();
        let mut ids = Vec::new();
        q.items.retain(|it| {
            if it.p.state != "done" && f(it) {
                it.cancel.store(true, Ordering::Relaxed);
                ids.push(it.p.id.clone());
                false
            } else {
                true
            }
        });
        q.dirty = true;
        ids
    }

    /// After songs were cancelled: ones that never downloaded leave Songs, and an album or
    /// playlist with nothing downloaded (and nothing still coming) goes.
    fn forget_undownloaded(&self, ids: &[String]) {
        let coming: HashSet<String> = self.q.lock().items.iter().filter(|i| i.pending()).filter_map(|i| i.job.collection.clone()).collect();
        let idx = self.index.lock();
        let set: HashSet<&String> = ids.iter().collect();
        let mut cs = self.collections.lock();
        if let Some(c) = cs.iter_mut().find(|c| c.key == "songs") {
            c.song_ids.retain(|id| !set.contains(id) || idx.contains_key(id));
        }
        cs.retain(|c| c.song_ids.iter().any(|id| idx.contains_key(id)) || coming.contains(&c.key));
    }

    /// Stop downloading: everything (no key or id), one collection's songs, or one song.
    /// Failed downloads are cleared too.
    pub fn cancel(&self, app: &AppHandle, key: Option<&str>, id: Option<&str>) {
        let ids = self.stop_where(|it| match (key, id) {
            (_, Some(id)) => it.p.id == id,
            (Some(k), None) => it.job.collection.as_deref() == Some(k),
            (None, None) => true,
        });
        self.forget_undownloaded(&ids);
        self.save_collections();
        self.save_queue();
        self.emit(app);
        let _ = app.emit("downloads-changed", ());
    }

    /// Clear failed downloads from the list (all, or one).
    pub fn dismiss(&self, app: &AppHandle, id: Option<&str>) {
        let ids = self.stop_where(|it| it.p.state == "error" && id.is_none_or(|id| it.p.id == id));
        self.forget_undownloaded(&ids);
        self.save_collections();
        self.save_queue();
        self.emit(app);
        let _ = app.emit("downloads-changed", ());
    }

    pub fn set_paused(self: &Arc<Self>, app: AppHandle, api: Option<Subsonic>, on: bool) {
        self.paused.store(on, Ordering::Relaxed);
        if !on {
            self.disk_full.store(false, Ordering::Relaxed);
            if let Some(api) = api {
                self.start(app, api);
                return;
            }
        }
        self.emit(&app);
    }

    /// Try failed downloads again (all, or one), and ones waiting to try again straight away.
    pub fn retry(self: &Arc<Self>, app: AppHandle, api: Subsonic, id: Option<&str>) {
        {
            let mut q = self.q.lock();
            for it in q.items.iter_mut().filter(|i| matches!(i.p.state, "error" | "waiting") && id.is_none_or(|id| i.p.id == id)) {
                if it.p.state == "waiting" {
                    it.due = Instant::now();
                    continue;
                }
                it.p.state = "queued";
                it.p.error = None;
                it.p.received = 0;
                it.attempts = 0;
                it.due = Instant::now();
            }
            q.dirty = true;
        }
        self.start(app, api);
    }

    /// Carry on with what was left to download last time (once the server's known).
    pub fn resume(self: &Arc<Self>, app: AppHandle, api: Subsonic) {
        if self.q.lock().items.iter().any(|i| i.pending()) {
            self.start(app, api);
        } else {
            self.emit(&app);
        }
    }

    fn target_path(&self, s: &Song, ext: &str) -> PathBuf {
        let artist = s.extra.get("albumArtist").and_then(|v| v.as_str()).map(str::to_string).or_else(|| s.artist.clone()).unwrap_or_default();
        let album = s.album.clone().unwrap_or_default();
        let track = s.extra.get("track").and_then(|v| v.as_u64());
        let disc = s.extra.get("discNumber").and_then(|v| v.as_u64()).filter(|&d| d > 1);
        let mut name = String::new();
        if let Some(d) = disc {
            name.push_str(&format!("{d}-"));
        }
        if let Some(t) = track {
            name.push_str(&format!("{t:02} - "));
        }
        name.push_str(&clean(&s.title));
        let dir = self.root.join(clean(&artist)).join(clean(&album));
        let ext = clean(ext);
        let path = dir.join(format!("{name}.{ext}"));
        // Another song with the same name (a second take, a remaster) keeps its own file.
        if self.index.lock().values().any(|e| e.path == path && e.song.id != s.id) {
            return dir.join(format!("{name} [{}].{ext}", clean(&s.id).chars().take(8).collect::<String>()));
        }
        path
    }

    /// Download songs at `quality` ("original" or a bitrate), into a collection (an album or
    /// playlist; None: single songs). Songs already downloaded at that quality are skipped;
    /// ones at another quality are replaced.
    pub fn enqueue(self: &Arc<Self>, app: AppHandle, api: Subsonic, songs: Vec<Song>, quality: &str, target: Option<Target>) {
        let key = match &target {
            Some(t) if t.kind != "songs" => format!("{}:{}", t.kind, t.id.clone().unwrap_or_default()),
            _ => "songs".into(),
        };
        {
            let mut cs = self.collections.lock();
            let ids = songs.iter().map(|s| s.id.clone());
            match cs.iter_mut().find(|c| c.key == key) {
                Some(c) if key == "songs" => {
                    let have: HashSet<String> = c.song_ids.iter().cloned().collect();
                    c.song_ids.extend(ids.filter(|id| !have.contains(id)));
                }
                Some(c) => {
                    c.song_ids = ids.collect();
                    c.quality = quality.into();
                    if let Some(t) = &target {
                        c.name = t.name.clone();
                        c.cover_art = t.cover_art.clone().or(c.cover_art.take());
                    }
                }
                None => {
                    let t = target.clone();
                    cs.push(Collection {
                        key: key.clone(),
                        kind: t.as_ref().map(|t| t.kind.clone()).filter(|k| k != "songs").unwrap_or_else(|| "songs".into()),
                        name: t.as_ref().filter(|_| key != "songs").map(|t| t.name.clone()).unwrap_or_else(|| "Songs".into()),
                        cover_art: t.and_then(|t| t.cover_art),
                        song_ids: ids.collect(),
                        quality: quality.into(),
                        sync: key.starts_with("playlist:"),
                        added: now(),
                    });
                }
            }
        }
        self.save_collections();
        let jobs: Vec<Job> = songs
            .into_iter()
            .filter(|s| !s.id.starts_with("lt-"))
            .map(|s| {
                let kbps = netstate::resolve(quality, &s);
                Job { song: s, kbps, collection: Some(key.clone()), failed: None }
            })
            .filter(|j| self.index.lock().get(&j.song.id).is_none_or(|e| e.quality != label(j.kbps)))
            .collect();
        self.push(jobs);
        self.save_queue();
        self.start(app, api);
    }

    fn push(&self, jobs: Vec<Job>) {
        let mut q = self.q.lock();
        for job in jobs {
            if let Some(i) = q.items.iter().position(|i| i.p.id == job.song.id) {
                let it = &mut q.items[i];
                if it.running || it.p.state == "waiting" {
                    continue;
                }
                // Not started yet: take the new quality, keep its place.
                if it.p.state == "queued" {
                    *it = Self::item(job);
                    continue;
                }
                q.items.remove(i);
            }
            q.items.push(Self::item(job));
        }
        q.dirty = true;
    }

    fn start(self: &Arc<Self>, app: AppHandle, api: Subsonic) {
        self.emit(&app);
        let mut q = self.q.lock();
        let pending = q.items.iter().filter(|i| i.pending() && !i.running).count();
        while q.workers < MAX_WORKERS && q.workers < pending {
            q.workers += 1;
            let me = self.clone();
            let app = app.clone();
            let api = api.clone();
            crate::host::async_runtime::spawn(async move { me.worker(app, api).await });
        }
        if q.workers > 0 && !q.ticking {
            q.ticking = true;
            let me = self.clone();
            crate::host::async_runtime::spawn(async move { me.ticker(app).await });
        }
    }

    /// While downloads run: measure the speed (also the connection speed Auto quality goes by),
    /// save the queue, and keep the UI up to date.
    async fn ticker(self: Arc<Self>, app: AppHandle) {
        let mut last = self.bytes.load(Ordering::Relaxed);
        let mut at = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_millis(1000)).await;
            let b = self.bytes.load(Ordering::Relaxed);
            let secs = at.elapsed().as_secs_f64();
            let got = b - last;
            last = b;
            at = Instant::now();
            {
                let mut s = self.speed.lock();
                let rate = got as f64 / secs;
                s.0 = if s.0 == 0.0 { rate } else { s.0 * 0.6 + rate * 0.4 };
                s.1 += got;
                // Feed the connection estimate every few seconds of transfer.
                if s.2.elapsed() > Duration::from_secs(4) {
                    netstate::record_throughput(s.1, s.2.elapsed().as_secs_f64());
                    s.1 = 0;
                    s.2 = Instant::now();
                }
            }
            if self.q.lock().dirty {
                self.save_queue();
            }
            self.emit(&app);
            let stop = {
                let mut q = self.q.lock();
                if q.workers == 0 {
                    q.ticking = false;
                }
                !q.ticking
            };
            if stop {
                *self.speed.lock() = (0.0, 0, Instant::now());
                self.save_queue();
                self.emit(&app);
                break;
            }
        }
    }

    async fn worker(self: Arc<Self>, app: AppHandle, api: Subsonic) {
        enum Next {
            Go(Job, Arc<AtomicBool>),
            Wait,
            Exit,
        }
        loop {
            let next = {
                let mut q = self.q.lock();
                let at = Instant::now();
                if !q.items.iter().any(|i| i.pending() && !i.running) {
                    q.workers -= 1;
                    // All finished: clear the finished ones from the list (failed ones stay).
                    if q.workers == 0 && !q.items.iter().any(|i| i.pending()) {
                        q.items.retain(|i| i.p.state == "error");
                    }
                    Next::Exit
                } else if self.paused.load(Ordering::Relaxed) || netstate::is_offline() {
                    Next::Wait
                } else if let Some(it) = q.items.iter_mut().find(|i| i.pending() && !i.running && i.due <= at) {
                    it.running = true;
                    it.p.state = "downloading";
                    it.p.error = None;
                    Next::Go(it.job.clone(), it.cancel.clone())
                } else {
                    Next::Wait
                }
            };
            let (job, cancel) = match next {
                Next::Exit => break,
                Next::Wait => {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    continue;
                }
                Next::Go(j, c) => (j, c),
            };
            self.emit(&app);
            let result = self.fetch(&api, &job, &cancel).await;
            let finished = {
                let mut q = self.q.lock();
                q.dirty = true;
                // Gone: cancelled (or replaced) while it ran.
                let Some(it) = q.items.iter_mut().find(|i| Arc::ptr_eq(&i.cancel, &cancel)) else { continue };
                it.running = false;
                it.p.reason = None;
                match result {
                    Ok(()) => {
                        it.p.state = "done";
                        it.p.received = it.p.received.max(it.p.total);
                        true
                    }
                    Err(Fail::Cancelled) => false,
                    Err(Fail::Paused) => {
                        it.p.state = "queued";
                        // A transcode starts over; an original resumes.
                        if job.kbps.is_some() {
                            it.p.received = 0;
                        }
                        false
                    }
                    Err(Fail::Retry(why, got)) => {
                        if got > 0 {
                            it.attempts = 0;
                        }
                        it.attempts += 1;
                        if it.attempts < MAX_ATTEMPTS {
                            eprintln!("download of {} interrupted ({why}); will retry", job.song.title);
                            it.p.state = "waiting";
                            it.p.reason = Some(why);
                            it.due = Instant::now() + Duration::from_secs(backoff(it.attempts));
                            if job.kbps.is_some() {
                                it.p.received = 0;
                            }
                            netstate::suspect();
                        } else {
                            it.p.state = "error";
                            it.p.error = Some(why);
                        }
                        false
                    }
                    Err(Fail::Fatal(why)) => {
                        eprintln!("download of {} failed: {why}", job.song.title);
                        it.p.state = "error";
                        it.p.error = Some(why);
                        false
                    }
                    Err(Fail::DiskFull) => {
                        // Put it back and stop everything: the others would fail too.
                        it.p.state = "queued";
                        it.p.received = 0;
                        self.paused.store(true, Ordering::Relaxed);
                        self.disk_full.store(true, Ordering::Relaxed);
                        false
                    }
                }
            };
            if finished {
                let _ = app.emit("downloads-changed", ());
            }
            self.emit(&app);
        }
    }

    /// Send a request, giving up if it's cancelled or paused, or the server doesn't answer.
    async fn send(&self, req: reqwest::RequestBuilder, cancel: &AtomicBool) -> Result<reqwest::Response, Fail> {
        let mut fut = std::pin::pin!(req.send());
        let start = Instant::now();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Fail::Cancelled);
            }
            if self.paused.load(Ordering::Relaxed) {
                return Err(Fail::Paused);
            }
            if start.elapsed() > ANSWER {
                return Err(Fail::Retry("The server took too long to answer".into(), 0));
            }
            if let Ok(r) = tokio::time::timeout(Duration::from_millis(250), fut.as_mut()).await {
                return r.map_err(send_fail);
            }
        }
    }

    async fn fetch(&self, api: &Subsonic, job: &Job, cancel: &AtomicBool) -> Result<(), Fail> {
        let song = &job.song;
        // The original resumes from a partial file; a transcode starts over.
        let part = self.root.join(".partial").join(format!("{}.{}", clean(&song.id), label(job.kbps)));
        tokio::fs::create_dir_all(part.parent().unwrap()).await.map_err(io_fail)?;
        let mut have = if job.kbps.is_none() { tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0) } else { 0 };
        // Originals: `download`, or `stream` as-is when the server won't let us download.
        let urls: Vec<String> = match job.kbps {
            None if self.no_download.load(Ordering::Relaxed) => vec![api.stream_url_at(&song.id, None)],
            None => vec![api.download_url(&song.id), api.stream_url_at(&song.id, None)],
            Some(k) => vec![api.stream_url_at(&song.id, Some(k))],
        };
        let mut refused: Option<String> = None;
        let mut answer = None;
        for (n, url) in urls.iter().enumerate() {
            let mut req = self.client.get(url);
            if have > 0 {
                req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
            }
            let resp = self.send(req, cancel).await?;
            netstate::report_ok();
            let status = resp.status();
            // The partial file is no good (already whole, or the file changed): start over.
            if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
                let _ = tokio::fs::remove_file(&part).await;
                have = 0;
                let resp = self.send(self.client.get(url), cancel).await?;
                if !resp.status().is_success() {
                    return Err(status_fail(resp.status()));
                }
                answer = Some(resp);
                break;
            }
            if !status.is_success() {
                return Err(status_fail(status));
            }
            let ct = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            if ct.contains("json") || ct.contains("xml") {
                // The server said no (in a Subsonic error): try the next way.
                let body = resp.text().await.unwrap_or_default();
                refused = Some(subsonic_message(&body).unwrap_or_else(|| "the server wouldn't send it".into()));
                if n == 0 && job.kbps.is_none() {
                    self.no_download.store(true, Ordering::Relaxed);
                }
                continue;
            }
            answer = Some(resp);
            break;
        }
        let Some(resp) = answer else {
            return Err(Fail::Fatal(format!("The server refused: {}", refused.unwrap_or_default())));
        };
        let ct = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let resumed = have > 0 && resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        let mut received = if resumed { have } else { 0 };
        let length = resp.content_length().map(|n| n + received);
        let total = length.unwrap_or_else(|| expected_bytes(song, job.kbps));
        // A server that can't transcode sends the original: keep it as that.
        let kbps = job.kbps.filter(|_| ct.contains("mpeg") || ct.is_empty());
        let ext = match kbps {
            Some(_) => "mp3".to_string(),
            None => song.suffix.clone().unwrap_or_else(|| "mp3".into()),
        };
        let file = if resumed {
            tokio::fs::OpenOptions::new().append(true).open(&part).await
        } else {
            tokio::fs::File::create(&part).await
        }
        .map_err(io_fail)?;
        let mut file = tokio::io::BufWriter::with_capacity(256 * 1024, file);
        self.set_progress(cancel, received, total);
        let mut stream = resp.bytes_stream();
        let mut last_byte = Instant::now();
        let mut last_update = Instant::now();
        let mut got = 0u64;
        // Keep what came for an original (it resumes); a transcode's is no use.
        let keep = job.kbps.is_none();
        let stop = |file: tokio::io::BufWriter<tokio::fs::File>, fail: Fail| {
            let part = part.clone();
            async move {
                let mut file = file;
                let _ = file.flush().await;
                drop(file);
                if !keep || matches!(fail, Fail::Cancelled) {
                    let _ = tokio::fs::remove_file(&part).await;
                }
                Err(fail)
            }
        };
        loop {
            if cancel.load(Ordering::Relaxed) {
                return stop(file, Fail::Cancelled).await;
            }
            if self.paused.load(Ordering::Relaxed) {
                return stop(file, Fail::Paused).await;
            }
            match tokio::time::timeout(Duration::from_millis(250), stream.next()).await {
                Err(_) => {
                    if last_byte.elapsed() > STALL {
                        return stop(file, Fail::Retry("The connection stalled".into(), got)).await;
                    }
                }
                Ok(None) => break,
                Ok(Some(Err(_))) => return stop(file, Fail::Retry("The connection dropped".into(), got)).await,
                Ok(Some(Ok(chunk))) => {
                    if let Err(e) = file.write_all(&chunk).await {
                        return stop(file, io_fail(e)).await;
                    }
                    received += chunk.len() as u64;
                    got += chunk.len() as u64;
                    self.bytes.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                    last_byte = Instant::now();
                    if last_update.elapsed() > Duration::from_millis(200) {
                        last_update = Instant::now();
                        self.set_progress(cancel, received, total.max(received));
                    }
                }
            }
        }
        if let Err(e) = file.flush().await {
            return stop(file, io_fail(e)).await;
        }
        drop(file);
        // The connection closed before it was all there.
        if length.is_some_and(|n| received < n) {
            if !keep {
                let _ = tokio::fs::remove_file(&part).await;
            }
            return Err(Fail::Retry("The download ended early".into(), got));
        }
        if received == 0 {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(Fail::Retry("The server sent an empty file".into(), 0));
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(Fail::Cancelled);
        }
        let path = self.target_path(song, &ext);
        if let Some(dir) = path.parent() {
            tokio::fs::create_dir_all(dir).await.map_err(io_fail)?;
        }
        tokio::fs::rename(&part, &path).await.map_err(io_fail)?;
        let old = self.index.lock().insert(song.id.clone(), Entry { path: path.clone(), size: received, song: song.clone(), quality: label(kbps) });
        if let Some(old) = old.filter(|o| o.path != path) {
            self.remove_file(&old.path);
        }
        self.save_index();
        // The album art, for browsing downloads offline.
        if let Some(cover) = song.extra.get("coverArt").and_then(Value::as_str) {
            let _ = tokio::time::timeout(Duration::from_secs(15), self.cache_cover(api, cover)).await;
        }
        Ok(())
    }

    fn set_progress(&self, cancel: &AtomicBool, received: u64, total: u64) {
        let mut q = self.q.lock();
        if let Some(it) = q.items.iter_mut().find(|i| std::ptr::eq(Arc::as_ptr(&i.cancel), cancel)) {
            it.p.received = received;
            it.p.total = total;
        }
    }

    fn cover_path(&self, id: &str) -> PathBuf {
        self.covers.join(format!("{}.jpg", clean(id)))
    }

    async fn cache_cover(&self, api: &Subsonic, id: &str) {
        let path = self.cover_path(id);
        if path.exists() {
            return;
        }
        let Ok(resp) = self.client.get(api.cover_url(id, 600)).send().await else { return };
        if !resp.status().is_success() || resp.headers().get(reqwest::header::CONTENT_TYPE).is_some_and(|v| v.to_str().unwrap_or("").contains("json")) {
            return;
        }
        if let Ok(bytes) = resp.bytes().await {
            let _ = tokio::fs::create_dir_all(&self.covers).await;
            let _ = tokio::fs::write(&path, &bytes).await;
        }
    }

    /// A saved album cover (offline browsing).
    pub fn cover(&self, id: &str) -> Option<Vec<u8>> {
        std::fs::read(self.cover_path(id)).ok()
    }

    /// Cover ids saved on disk.
    pub fn cover_ids(&self) -> Vec<String> {
        let Ok(dir) = std::fs::read_dir(&self.covers) else { return Vec::new() };
        dir.filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".jpg").map(str::to_string)).collect()
    }

    /// Keep or stop keeping a playlist in sync.
    pub fn set_sync(&self, key: &str, on: bool) {
        if let Some(c) = self.collections.lock().iter_mut().find(|c| c.key == key) {
            c.sync = on;
        }
        self.save_collections();
    }

    /// Download a collection again at another quality (replacing what's there), or the rest of
    /// it at its own. Songs it has that aren't downloaded are looked up on the server.
    /// Returns how many songs are to download.
    pub async fn set_quality(self: &Arc<Self>, app: AppHandle, api: Subsonic, key: &str, quality: &str) -> anyhow::Result<usize> {
        let Some(c) = self.collections.lock().iter().find(|c| c.key == key).cloned() else { return Ok(0) };
        let mut known: HashMap<String, Song> = self.index.lock().iter().map(|(id, e)| (id.clone(), e.song.clone())).collect();
        known.extend(self.q.lock().items.iter().map(|i| (i.p.id.clone(), i.job.song.clone())));
        let (kind, id) = c.key.split_once(':').unwrap_or((&c.kind, ""));
        if c.song_ids.iter().any(|id| !known.contains_key(id)) {
            let listed: Vec<Song> = match kind {
                "album" => api.get("getAlbum", &[("id".into(), id.into())]).await.ok().and_then(|r| serde_json::from_value(r.get("album")?.get("song")?.clone()).ok()).unwrap_or_default(),
                "playlist" => api.get("getPlaylist", &[("id".into(), id.into())]).await.ok().and_then(|r| serde_json::from_value(r.get("playlist")?.get("entry")?.clone()).ok()).unwrap_or_default(),
                _ => Vec::new(),
            };
            known.extend(listed.into_iter().map(|s| (s.id.clone(), s)));
            for sid in c.song_ids.iter().filter(|id| !known.contains_key(*id)).cloned().collect::<Vec<_>>() {
                match api.get("getSong", &[("id".into(), sid.clone())]).await {
                    Ok(r) => {
                        if let Some(s) = r.get("song").and_then(|s| serde_json::from_value::<Song>(s.clone()).ok()) {
                            known.insert(sid, s);
                        }
                    }
                    Err(e) if netstate::is_unreachable(&e) => return Err(e),
                    Err(_) => {}
                }
            }
        }
        let songs: Vec<Song> = c.song_ids.iter().filter_map(|id| known.get(id).cloned()).collect();
        let todo = songs.iter().filter(|s| self.index.lock().get(&s.id).is_none_or(|e| e.quality != label(netstate::resolve(quality, s)))).count();
        if c.key == "songs" {
            if let Some(c) = self.collections.lock().iter_mut().find(|c| c.key == key) {
                c.quality = quality.into();
            }
            self.enqueue(app, api, songs, quality, None);
        } else {
            let target = Target { kind: kind.into(), id: Some(id.into()), name: c.name.clone(), cover_art: c.cover_art.clone() };
            self.enqueue(app, api, songs, quality, Some(target));
        }
        Ok(todo)
    }

    /// Bring playlists kept in sync up to date with the server (and finish albums whose
    /// downloads didn't all complete).
    pub async fn sync(self: &Arc<Self>, app: AppHandle, api: Subsonic) -> anyhow::Result<usize> {
        let cols: Vec<Collection> = self.collections.lock().iter().filter(|c| c.sync && c.key.starts_with("playlist:")).cloned().collect();
        let mut added = 0;
        for c in cols {
            let id = c.key.trim_start_matches("playlist:");
            let r = match api.get("getPlaylist", &[("id".into(), id.into())]).await {
                Ok(r) => r,
                Err(e) if netstate::is_unreachable(&e) => return Err(e),
                // Deleted on the server: leave what's downloaded alone.
                Err(_) => continue,
            };
            let pl = r.get("playlist").cloned().unwrap_or_default();
            let songs: Vec<Song> = pl.get("entry").and_then(|e| serde_json::from_value(e.clone()).ok()).unwrap_or_default();
            let ids: HashSet<&String> = songs.iter().map(|s| &s.id).collect();
            // Taken off the playlist: delete unless something else has it.
            let dropped: Vec<String> = c.song_ids.iter().filter(|s| !ids.contains(s)).cloned().collect();
            let others: HashSet<String> = self.collections.lock().iter().filter(|o| o.key != c.key).flat_map(|o| o.song_ids.clone()).collect();
            let gone: HashSet<&String> = dropped.iter().filter(|d| !others.contains(*d)).collect();
            self.stop_where(|it| gone.contains(&it.p.id));
            for d in &gone {
                if let Some(e) = self.index.lock().remove(*d) {
                    self.remove_file(&e.path);
                }
            }
            let new = songs.iter().filter(|s| !self.index.lock().contains_key(&s.id)).count();
            added += new;
            let name = pl.get("name").and_then(Value::as_str).unwrap_or(&c.name).to_string();
            let cover = pl.get("coverArt").and_then(Value::as_str).map(str::to_string).or(c.cover_art.clone());
            self.enqueue(app.clone(), api.clone(), songs, &c.quality, Some(Target { kind: "playlist".into(), id: Some(id.into()), name, cover_art: cover }));
        }
        self.save_index();
        let _ = app.emit("downloads-changed", ());
        Ok(added)
    }
}
