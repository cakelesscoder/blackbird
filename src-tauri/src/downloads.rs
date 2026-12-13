//! Offline downloads: saved under ~/Music/Deckify/Artist/Album/, indexed by song id so
//! playback prefers the local copy. Each is the original file or, to save space, the server's
//! MP3 transcode at a chosen bitrate.
//!
//! Downloads are grouped into collections (an album, a playlist, or single songs) so they can be
//! managed together; playlists can stay in sync with the server. A lost connection doesn't fail
//! a download: it waits and picks up again (originals resume where they stopped).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter};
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
    /// queued | downloading | waiting (for the connection) | done | error
    pub state: &'static str,
    pub received: u64,
    /// Bytes expected (the server's figure, or an estimate for a transcode).
    pub total: u64,
    pub error: Option<String>,
    pub quality: String,
    pub collection: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct Status {
    pub items: Vec<Progress>,
    /// You paused downloading.
    pub paused: bool,
    /// Waiting for the server to be reachable (or offline mode).
    pub offline: bool,
    /// Bytes per second over the last few seconds.
    pub speed: f64,
    /// Bytes still to come for everything queued.
    pub remaining: u64,
    /// This batch: finished / all of it (resets when the queue empties).
    pub done: usize,
    pub total: usize,
}

#[derive(Clone)]
struct Job {
    song: Song,
    /// None: the original file; Some: MP3 at this bitrate.
    kbps: Option<u32>,
    attempts: u32,
}

#[derive(Serialize)]
pub struct Storage {
    pub dir: String,
    pub used: u64,
    pub free: Option<u64>,
}

pub struct Downloads {
    index: Mutex<HashMap<String, Entry>>,
    index_path: PathBuf,
    collections: Mutex<Vec<Collection>>,
    collections_path: PathBuf,
    pub root: PathBuf,
    covers: PathBuf,
    queue: Mutex<VecDeque<Job>>,
    active: Mutex<HashMap<String, Progress>>,
    /// Order songs were queued in (the UI lists them in this order).
    order: Mutex<Vec<String>>,
    workers: Mutex<usize>,
    paused: std::sync::atomic::AtomicBool,
    /// Downloads to stop (cancelled while running).
    cancelled: Mutex<HashSet<String>>,
    batch: Mutex<(usize, usize)>,
    /// Songs whose download failed, kept so they can be retried.
    failed: Mutex<HashMap<String, Song>>,
    /// Bytes received by all downloads, for the speed readout.
    bytes: AtomicU64,
    speed: Mutex<(f64, u64, Instant)>,
}

const MAX_WORKERS: usize = 3;
/// Tries before a download is given up on (a connection that drops often).
const MAX_ATTEMPTS: u32 = 6;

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
        Arc::new(Self {
            index: Mutex::new(index),
            index_path,
            collections: Mutex::new(collections),
            collections_path,
            root: config::music_dir(),
            covers: config::data_dir().join("covers"),
            queue: Mutex::new(VecDeque::new()),
            active: Mutex::new(HashMap::new()),
            order: Mutex::new(Vec::new()),
            workers: Mutex::new(0),
            paused: Default::default(),
            cancelled: Mutex::new(HashSet::new()),
            batch: Mutex::new((0, 0)),
            failed: Mutex::new(HashMap::new()),
            bytes: AtomicU64::new(0),
            speed: Mutex::new((0.0, 0, Instant::now())),
        })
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
        let order = self.order.lock();
        let active = self.active.lock();
        let items: Vec<Progress> = order.iter().filter_map(|id| active.get(id)).cloned().collect();
        let remaining = items.iter().filter(|p| matches!(p.state, "queued" | "downloading" | "waiting")).map(|p| p.total.saturating_sub(p.received)).sum();
        let (done, total) = *self.batch.lock();
        let speed = self.speed.lock().0;
        Status { items, paused: self.paused.load(Ordering::Relaxed), offline: netstate::is_offline(), speed, remaining, done, total }
    }

    fn emit(&self, app: &AppHandle) {
        let _ = app.emit("downloads", self.status());
    }

    fn save_index(&self) {
        let idx = self.index.lock().clone();
        if let Err(e) = config::save(&self.index_path, &idx) {
            eprintln!("failed to save download index: {e}");
        }
    }

    fn save_collections(&self) {
        let c = self.collections.lock().clone();
        if let Err(e) = config::save(&self.collections_path, &c) {
            eprintln!("failed to save download collections: {e}");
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
        self.cancel_ids(&gone);
        for id in &gone {
            if let Some(e) = self.index.lock().remove(id) {
                self.remove_file(&e.path);
            }
        }
        self.save_index();
        self.save_collections();
        self.emit(app);
    }

    fn cancel_ids(&self, ids: &[String]) {
        let set: HashSet<&String> = ids.iter().collect();
        self.queue.lock().retain(|j| !set.contains(&j.song.id));
        let mut active = self.active.lock();
        let mut cancelled = self.cancelled.lock();
        for id in ids {
            if let Some(p) = active.get(id) {
                if p.state == "downloading" {
                    cancelled.insert(id.clone());
                }
            }
            if active.remove(id).is_some() {
                let mut b = self.batch.lock();
                b.1 = b.1.saturating_sub(1);
            }
        }
        self.order.lock().retain(|id| active.contains_key(id));
    }

    /// Stop downloading: everything (None) or one collection's songs.
    pub fn cancel(&self, app: &AppHandle, key: Option<&str>) {
        let ids: Vec<String> = match key {
            None => self.active.lock().keys().cloned().collect(),
            Some(k) => self.active.lock().values().filter(|p| p.collection.as_deref() == Some(k)).map(|p| p.id.clone()).collect(),
        };
        self.cancel_ids(&ids);
        self.emit(app);
    }

    pub fn set_paused(&self, app: &AppHandle, on: bool) {
        self.paused.store(on, Ordering::Relaxed);
        self.emit(app);
    }

    /// Try failed downloads again.
    pub fn retry(self: &Arc<Self>, app: AppHandle, api: Subsonic) {
        let failed: Vec<(Song, Option<u32>, Option<String>)> = self
            .active
            .lock()
            .values()
            .filter(|p| p.state == "error")
            .filter_map(|p| Some((self.failed_song(&p.id)?, p.quality.parse().ok(), p.collection.clone())))
            .collect();
        {
            let mut a = self.active.lock();
            for (s, _, _) in &failed {
                a.remove(&s.id);
            }
        }
        let mut b = self.batch.lock();
        b.1 = b.1.saturating_sub(failed.len());
        drop(b);
        for (song, kbps, col) in failed {
            self.push(vec![(song, kbps)], col);
        }
        self.start(app, api);
    }

    /// Songs whose download failed are kept here so they can be retried.
    fn failed_song(&self, id: &str) -> Option<Song> {
        self.failed.lock().get(id).cloned()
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
        self.root.join(clean(&artist)).join(clean(&album)).join(format!("{name}.{}", clean(ext)))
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
        let jobs: Vec<(Song, Option<u32>)> = songs
            .into_iter()
            .filter(|s| !s.id.starts_with("lt-"))
            .map(|s| {
                let kbps = netstate::resolve(quality, &s);
                (s, kbps)
            })
            .filter(|(s, kbps)| self.index.lock().get(&s.id).is_none_or(|e| e.quality != label(*kbps)))
            .collect();
        self.push(jobs, Some(key));
        self.start(app, api);
    }

    fn push(&self, jobs: Vec<(Song, Option<u32>)>, collection: Option<String>) {
        let mut q = self.queue.lock();
        let mut active = self.active.lock();
        let mut order = self.order.lock();
        let mut batch = self.batch.lock();
        for (s, kbps) in jobs {
            if active.get(&s.id).is_some_and(|p| p.state != "error" && p.state != "done") {
                continue;
            }
            if active.remove(&s.id).is_some() {
                order.retain(|x| x != &s.id);
            }
            active.insert(
                s.id.clone(),
                Progress { id: s.id.clone(), title: s.title.clone(), artist: s.artist.clone(), state: "queued", received: 0, total: expected_bytes(&s, kbps), error: None, quality: label(kbps), collection: collection.clone() },
            );
            order.push(s.id.clone());
            batch.1 += 1;
            q.push_back(Job { song: s, kbps, attempts: 0 });
        }
    }

    fn start(self: &Arc<Self>, app: AppHandle, api: Subsonic) {
        self.emit(&app);
        let mut w = self.workers.lock();
        let first = *w == 0;
        while *w < MAX_WORKERS && *w < self.queue.lock().len().max(1) && !self.queue.lock().is_empty() {
            *w += 1;
            let me = self.clone();
            let app = app.clone();
            let api = api.clone();
            tauri::async_runtime::spawn(async move { me.worker(app, api).await });
        }
        if first && *w > 0 {
            let me = self.clone();
            tauri::async_runtime::spawn(async move { me.ticker(app).await });
        }
    }

    /// While downloads run: measure the speed (also the connection speed Auto quality goes by)
    /// and keep the UI up to date.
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
                s.0 = if s.0 == 0.0 { rate } else { s.0 * 0.7 + rate * 0.3 };
                s.1 += got;
                // Feed the connection estimate every few seconds of transfer.
                if s.2.elapsed() > Duration::from_secs(4) {
                    netstate::record_throughput(s.1, s.2.elapsed().as_secs_f64());
                    s.1 = 0;
                    s.2 = Instant::now();
                }
            }
            self.emit(&app);
            if *self.workers.lock() == 0 {
                *self.speed.lock() = (0.0, 0, Instant::now());
                self.emit(&app);
                break;
            }
        }
    }

    async fn worker(self: Arc<Self>, app: AppHandle, api: Subsonic) {
        loop {
            // Paused, or no connection: wait (the queue stays as it is).
            while self.paused.load(Ordering::Relaxed) || netstate::is_offline() {
                if self.queue.lock().is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1000)).await;
            }
            let next = self.queue.lock().pop_front();
            let Some(mut job) = next else { break };
            let id = job.song.id.clone();
            // Cancelled between being queued and now.
            if !self.active.lock().contains_key(&id) {
                continue;
            }
            self.set_state(&id, "downloading", None);
            let result = self.fetch(&app, &api, &job).await;
            let cancelled = self.cancelled.lock().remove(&id);
            if cancelled {
                continue;
            }
            match result {
                Ok(()) => {
                    self.failed.lock().remove(&id);
                    self.set_state(&id, "done", None);
                    self.batch.lock().0 += 1;
                    let _ = app.emit("downloads-changed", ());
                }
                // The connection went: try again once it's back.
                Err(e) if job.attempts + 1 < MAX_ATTEMPTS && is_network(&e) => {
                    netstate::suspect();
                    eprintln!("download of {} interrupted ({e:#}); will retry", job.song.title);
                    job.attempts += 1;
                    let wait = Duration::from_secs(2 * job_backoff(job.attempts));
                    self.set_state(&id, "waiting", None);
                    self.queue.lock().push_front(job);
                    tokio::time::sleep(wait).await;
                }
                Err(e) => {
                    self.failed.lock().insert(id.clone(), job.song.clone());
                    self.set_state(&id, "error", Some(format!("{e:#}")));
                    self.batch.lock().0 += 1;
                }
            }
            self.emit(&app);
        }
        let idle = {
            let mut w = self.workers.lock();
            *w -= 1;
            *w == 0
        };
        // Clear finished entries once everything is idle.
        if idle && self.queue.lock().is_empty() {
            let mut a = self.active.lock();
            a.retain(|_, p| p.state == "error");
            let errors = a.len();
            self.order.lock().retain(|id| a.contains_key(id));
            *self.batch.lock() = (errors, errors);
            drop(a);
            self.emit(&app);
        }
    }

    fn set_state(&self, id: &str, state: &'static str, error: Option<String>) {
        if let Some(p) = self.active.lock().get_mut(id) {
            p.state = state;
            if error.is_some() {
                p.error = error;
            }
        }
    }

    async fn fetch(&self, app: &AppHandle, api: &Subsonic, job: &Job) -> anyhow::Result<()> {
        let song = &job.song;
        let client = reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).read_timeout(Duration::from_secs(30)).build()?;
        // The original resumes from a partial file; a transcode starts over.
        let part = self.root.join(".partial").join(format!("{}.{}", clean(&song.id), label(job.kbps)));
        tokio::fs::create_dir_all(part.parent().unwrap()).await?;
        let have = if job.kbps.is_none() { tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0) } else { 0 };
        let url = match job.kbps {
            None => api.download_url(&song.id),
            Some(k) => api.stream_url_at(&song.id, Some(k)),
        };
        let mut req = client.get(url);
        if have > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
        }
        let resp = req.send().await?.error_for_status()?;
        netstate::report_ok();
        let ct = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        if ct.contains("json") || ct.contains("xml") {
            anyhow::bail!("server refused download (is downloading enabled for your user?)");
        }
        let resumed = have > 0 && resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        let mut received = if resumed { have } else { 0 };
        let total = match resp.content_length() {
            Some(n) => n + received,
            None => expected_bytes(song, job.kbps),
        };
        // A server that can't transcode sends the original: keep it as that.
        let kbps = job.kbps.filter(|_| ct.contains("mpeg") || ct.is_empty());
        let ext = match kbps {
            Some(_) => "mp3".to_string(),
            None => song.suffix.clone().unwrap_or_else(|| "mp3".into()),
        };
        let mut file = if resumed {
            tokio::fs::OpenOptions::new().append(true).open(&part).await?
        } else {
            tokio::fs::File::create(&part).await?
        };
        let mut stream = resp.bytes_stream();
        let mut last_update = Instant::now();
        while let Some(chunk) = stream.next().await {
            if self.cancelled.lock().contains(&song.id) {
                drop(file);
                let _ = tokio::fs::remove_file(&part).await;
                anyhow::bail!("cancelled");
            }
            let chunk = chunk?;
            file.write_all(&chunk).await?;
            received += chunk.len() as u64;
            self.bytes.fetch_add(chunk.len() as u64, Ordering::Relaxed);
            if last_update.elapsed().as_millis() > 200 {
                last_update = Instant::now();
                if let Some(p) = self.active.lock().get_mut(&song.id) {
                    p.received = received;
                    p.total = total.max(received);
                }
            }
        }
        file.flush().await?;
        drop(file);
        // A transcode that came back as the original (the server couldn't transcode) is kept,
        // under the original's name.
        let path = self.target_path(song, &ext);
        if let Some(dir) = path.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        tokio::fs::rename(&part, &path).await?;
        let old = self.index.lock().insert(song.id.clone(), Entry { path: path.clone(), size: received, song: song.clone(), quality: label(kbps) });
        if let Some(old) = old.filter(|o| o.path != path) {
            self.remove_file(&old.path);
        }
        self.save_index();
        // The album art, for browsing downloads offline.
        if let Some(cover) = song.extra.get("coverArt").and_then(Value::as_str) {
            self.cache_cover(&client, api, cover).await;
        }
        let _ = app;
        Ok(())
    }

    fn cover_path(&self, id: &str) -> PathBuf {
        self.covers.join(format!("{}.jpg", clean(id)))
    }

    async fn cache_cover(&self, client: &reqwest::Client, api: &Subsonic, id: &str) {
        let path = self.cover_path(id);
        if path.exists() {
            return;
        }
        let Ok(resp) = client.get(api.cover_url(id, 600)).send().await else { return };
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

    /// Download a collection again at another quality (replacing what's there).
    pub fn set_quality(self: &Arc<Self>, app: AppHandle, api: Subsonic, key: &str, quality: &str) {
        let Some(c) = self.collections.lock().iter().find(|c| c.key == key).cloned() else { return };
        let songs: Vec<Song> = {
            let idx = self.index.lock();
            c.song_ids.iter().filter_map(|id| idx.get(id).map(|e| e.song.clone())).collect()
        };
        if c.key == "songs" {
            if let Some(c) = self.collections.lock().iter_mut().find(|c| c.key == key) {
                c.quality = quality.into();
            }
            self.enqueue(app, api, songs, quality, None);
        } else {
            let (kind, id) = c.key.split_once(':').unwrap_or((&c.kind, ""));
            let target = Target { kind: kind.into(), id: Some(id.into()), name: c.name.clone(), cover_art: c.cover_art.clone() };
            // Songs that never downloaded stay in the collection.
            let mut all = songs;
            let missing: Vec<&String> = c.song_ids.iter().filter(|id| !all.iter().any(|s| &s.id == *id)).collect();
            let keep_ids: Vec<String> = c.song_ids.clone();
            let failed = self.failed.lock();
            all.extend(missing.into_iter().filter_map(|id| failed.get(id).cloned()));
            drop(failed);
            all.sort_by_key(|s| keep_ids.iter().position(|k| k == &s.id));
            self.enqueue(app, api, all, quality, Some(target));
        }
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
            for d in dropped.iter().filter(|d| !others.contains(*d)) {
                self.cancel_ids(std::slice::from_ref(d));
                if let Some(e) = self.index.lock().remove(d) {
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

/// Seconds to wait (x2) before trying a dropped download again.
fn job_backoff(attempts: u32) -> u64 {
    (attempts as u64).min(5)
}

/// A dropped or unreachable connection (worth retrying), not the server saying no.
fn is_network(e: &anyhow::Error) -> bool {
    netstate::is_unreachable(e)
        || e.chain().any(|c| {
            c.downcast_ref::<reqwest::Error>().is_some_and(|r| r.is_body() || r.is_timeout() || r.is_request() || r.is_decode())
                || c.downcast_ref::<std::io::Error>().is_some_and(|io| matches!(io.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::BrokenPipe))
        })
}
