//! Local music library: scan folders, read tags, serve albums/artists/tracks in
//! the same shapes the Subsonic API uses so the UI treats both sources alike.
//!
//! Ids are stable hashes of paths/names (so per-song BPM fixes and hot cues stick):
//!   lt-<hash> track, la-<hash> album, lr-<hash> artist.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::{MetadataOptions, MetadataRevision, StandardTagKey, Visual};
use symphonia::core::probe::Hint;

use crate::config;

pub const AUDIO_EXTS: &[&str] = &["mp3", "flac", "m4a", "mp4", "aac", "ogg", "oga", "wav", "aiff", "aif", "alac", "caf"];
const FOLDER_ART: &[&str] = &["cover", "folder", "front", "album", "albumart"];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocalTrack {
    pub id: String,
    pub path: PathBuf,
    pub mtime: u64,
    pub size: u64,
    pub title: String,
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub track: Option<u32>,
    pub disc: Option<u32>,
    pub year: Option<u32>,
    pub genre: Option<String>,
    pub duration: Option<f64>,
    pub suffix: String,
    pub album_id: String,
    pub artist_id: String,
    /// Added to the index (unix secs), for "recently added".
    #[serde(default)]
    pub added: u64,
    #[serde(default)]
    pub rg_track: Option<f64>,
    #[serde(default)]
    pub rg_track_peak: Option<f64>,
    #[serde(default)]
    pub rg_album: Option<f64>,
    #[serde(default)]
    pub rg_album_peak: Option<f64>,
}

#[derive(Default, Serialize, Deserialize)]
struct Index {
    folders: Vec<PathBuf>,
    tracks: Vec<LocalTrack>,
}

pub struct Library {
    index: RwLock<Index>,
    by_id: RwLock<HashMap<String, usize>>,
    path: PathBuf,
    pub scanning: AtomicBool,
    pub done: AtomicUsize,
    pub total: AtomicUsize,
}

fn hash(prefix: &str, s: &str) -> String {
    let d = md5::compute(s.as_bytes());
    format!("{prefix}-{}", &format!("{d:x}")[..16])
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn leading_int(s: &str) -> Option<u32> {
    let digits: String = s.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn covers_dir() -> PathBuf {
    config::data_dir().join("covers")
}

impl Library {
    pub fn new() -> Arc<Self> {
        let path = config::data_dir().join("local_library.json");
        let index: Index = config::load(&path).unwrap_or_default();
        let lib = Arc::new(Self {
            index: RwLock::new(index),
            by_id: RwLock::new(HashMap::new()),
            path,
            scanning: AtomicBool::new(false),
            done: AtomicUsize::new(0),
            total: AtomicUsize::new(0),
        });
        lib.reindex();
        lib
    }

    fn reindex(&self) {
        let idx = self.index.read();
        let map = idx.tracks.iter().enumerate().map(|(i, t)| (t.id.clone(), i)).collect();
        *self.by_id.write() = map;
    }

    pub fn folders(&self) -> Vec<PathBuf> {
        self.index.read().folders.clone()
    }

    pub fn set_folders(&self, folders: Vec<PathBuf>) {
        let mut idx = self.index.write();
        idx.folders = folders;
        // Forget tracks that are no longer under any folder.
        let f = idx.folders.clone();
        idx.tracks.retain(|t| f.iter().any(|d| t.path.starts_with(d)));
        drop(idx);
        self.reindex();
        self.save();
    }

    pub fn path_of(&self, id: &str) -> Option<PathBuf> {
        let i = *self.by_id.read().get(id)?;
        self.index.read().tracks.get(i).map(|t| t.path.clone()).filter(|p| p.exists())
    }

    pub fn track_count(&self) -> usize {
        self.index.read().tracks.len()
    }

    fn save(&self) {
        let idx = self.index.read();
        if let Err(e) = config::save(&self.path, &*idx) {
            eprintln!("failed to save local library: {e}");
        }
    }

    /// Rescan all folders (blocking). Only re-reads files whose size/mtime changed.
    pub fn scan(&self, progress: impl Fn(usize, usize)) {
        if self.scanning.swap(true, Ordering::SeqCst) {
            return;
        }
        let folders = self.folders();
        let mut files = Vec::new();
        for f in &folders {
            walk(f, &mut files, 0);
        }
        self.total.store(files.len(), Ordering::Relaxed);
        self.done.store(0, Ordering::Relaxed);
        let old: HashMap<PathBuf, LocalTrack> = self.index.read().tracks.iter().map(|t| (t.path.clone(), t.clone())).collect();
        let mut tracks = Vec::with_capacity(files.len());
        for (i, (path, size, mtime)) in files.into_iter().enumerate() {
            match old.get(&path) {
                Some(t) if t.size == size && t.mtime == mtime => tracks.push(t.clone()),
                prev => {
                    if let Some(mut t) = read_tags(&path, size, mtime) {
                        t.added = prev.map(|p| p.added).filter(|&a| a > 0).unwrap_or_else(now);
                        tracks.push(t);
                    }
                }
            }
            self.done.store(i + 1, Ordering::Relaxed);
            if i % 50 == 0 {
                progress(i + 1, self.total.load(Ordering::Relaxed));
            }
        }
        self.index.write().tracks = tracks;
        self.reindex();
        self.save();
        self.scanning.store(false, Ordering::SeqCst);
        progress(self.total.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed));
    }

    // ---------- Subsonic-shaped views ----------

    fn song_json(t: &LocalTrack) -> Value {
        json!({
            "id": t.id, "title": t.title, "artist": t.artist, "artistId": t.artist_id,
            "album": t.album, "albumId": t.album_id, "albumArtist": t.album_artist,
            "coverArt": t.album_id, "duration": t.duration, "track": t.track, "discNumber": t.disc,
            "year": t.year, "genre": t.genre, "suffix": t.suffix, "local": true,
            "replayGain": { "trackGain": t.rg_track, "trackPeak": t.rg_track_peak, "albumGain": t.rg_album, "albumPeak": t.rg_album_peak },
        })
    }

    fn sorted_album_tracks(tracks: &mut [&LocalTrack]) {
        tracks.sort_by(|a, b| (a.disc.unwrap_or(1), a.track.unwrap_or(9999), &a.title).cmp(&(b.disc.unwrap_or(1), b.track.unwrap_or(9999), &b.title)));
    }

    fn album_json(id: &str, tracks: &[&LocalTrack], with_songs: bool) -> Value {
        let first = tracks[0];
        let duration: f64 = tracks.iter().filter_map(|t| t.duration).sum();
        let mut v = json!({
            "id": id, "name": first.album, "artist": first.album_artist,
            "artistId": hash("lr", &norm(&first.album_artist)), "coverArt": id,
            "songCount": tracks.len(), "duration": duration.round(),
            "year": tracks.iter().filter_map(|t| t.year).max(), "genre": first.genre, "local": true,
            "added": tracks.iter().map(|t| t.added).max(),
        });
        if with_songs {
            v["song"] = Value::Array(tracks.iter().map(|t| Self::song_json(t)).collect());
        }
        v
    }

    fn albums_map(idx: &Index) -> HashMap<&str, Vec<&LocalTrack>> {
        let mut m: HashMap<&str, Vec<&LocalTrack>> = HashMap::new();
        for t in &idx.tracks {
            m.entry(t.album_id.as_str()).or_default().push(t);
        }
        m
    }

    pub fn albums(&self, sort: &str) -> Value {
        let idx = self.index.read();
        let map = Self::albums_map(&idx);
        let mut list: Vec<Value> = map.iter().map(|(id, ts)| Self::album_json(id, ts, false)).collect();
        let key = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_lowercase();
        match sort {
            "newest" => list.sort_by_key(|v| std::cmp::Reverse(v["added"].as_u64().unwrap_or(0))),
            "byYear" => list.sort_by_key(|v| std::cmp::Reverse(v["year"].as_u64().unwrap_or(0))),
            "alphabeticalByArtist" => list.sort_by(|a, b| (key(a, "artist"), key(a, "name")).cmp(&(key(b, "artist"), key(b, "name")))),
            "random" => {
                use rand::seq::SliceRandom;
                list.shuffle(&mut rand::thread_rng());
            }
            _ => list.sort_by_key(|v| key(v, "name")),
        }
        Value::Array(list)
    }

    pub fn album(&self, id: &str) -> Option<Value> {
        let idx = self.index.read();
        let mut ts: Vec<&LocalTrack> = idx.tracks.iter().filter(|t| t.album_id == id).collect();
        if ts.is_empty() {
            return None;
        }
        Self::sorted_album_tracks(&mut ts);
        Some(Self::album_json(id, &ts, true))
    }

    pub fn artists(&self) -> Value {
        let idx = self.index.read();
        let mut m: HashMap<String, (String, std::collections::HashSet<&str>, Option<&str>)> = HashMap::new();
        for t in &idx.tracks {
            let e = m.entry(hash("lr", &norm(&t.album_artist))).or_insert_with(|| (t.album_artist.clone(), Default::default(), None));
            e.1.insert(&t.album_id);
            e.2.get_or_insert(&t.album_id);
        }
        let mut list: Vec<Value> = m
            .into_iter()
            .map(|(id, (name, albums, cover))| json!({ "id": id, "name": name, "albumCount": albums.len(), "coverArt": cover, "local": true }))
            .collect();
        list.sort_by_key(|v| v["name"].as_str().unwrap_or("").to_lowercase());
        Value::Array(list)
    }

    pub fn artist(&self, id: &str) -> Option<Value> {
        let idx = self.index.read();
        let map = Self::albums_map(&idx);
        let mut name = None;
        let albums: Vec<Value> = map
            .iter()
            .filter(|(_, ts)| hash("lr", &norm(&ts[0].album_artist)) == id)
            .map(|(aid, ts)| {
                name.get_or_insert_with(|| ts[0].album_artist.clone());
                Self::album_json(aid, ts, false)
            })
            .collect();
        let name = name?;
        let cover = albums.first().map(|a| a["id"].clone()).unwrap_or(Value::Null);
        Some(json!({ "id": id, "name": name, "albumCount": albums.len(), "album": albums, "coverArt": cover, "local": true }))
    }

    pub fn tracks(&self) -> Value {
        let idx = self.index.read();
        let mut ts: Vec<&LocalTrack> = idx.tracks.iter().collect();
        ts.sort_by(|a, b| (a.album_artist.to_lowercase(), a.album.to_lowercase(), a.disc, a.track).cmp(&(b.album_artist.to_lowercase(), b.album.to_lowercase(), b.disc, b.track)));
        Value::Array(ts.iter().map(|t| Self::song_json(t)).collect())
    }

    pub fn search(&self, q: &str) -> Value {
        let words: Vec<String> = q.split_whitespace().map(norm).collect();
        if words.is_empty() {
            return json!({ "artist": [], "album": [], "song": [] });
        }
        let idx = self.index.read();
        let hit = |s: &str| {
            let s = s.to_lowercase();
            words.iter().all(|w| s.contains(w.as_str()))
        };
        let songs: Vec<Value> = idx
            .tracks
            .iter()
            .filter(|t| hit(&format!("{} {} {}", t.title, t.artist, t.album)))
            .take(100)
            .map(Self::song_json)
            .collect();
        let map = Self::albums_map(&idx);
        let albums: Vec<Value> = map
            .iter()
            .filter(|(_, ts)| hit(&format!("{} {}", ts[0].album, ts[0].album_artist)))
            .take(30)
            .map(|(id, ts)| Self::album_json(id, ts, false))
            .collect();
        drop(idx);
        let artists: Vec<Value> = self
            .artists()
            .as_array()
            .map(|a| a.iter().filter(|v| hit(v["name"].as_str().unwrap_or(""))).take(12).cloned().collect())
            .unwrap_or_default();
        json!({ "artist": artists, "album": albums, "song": songs })
    }

    /// Cover art for an album id: cached file, else embedded art, else a folder image.
    pub fn cover(&self, album_id: &str) -> Option<(Vec<u8>, String)> {
        if !album_id.starts_with("la-") || album_id.contains(['/', '\\', '.']) {
            return None;
        }
        let dir = covers_dir();
        for (ext, mime) in [("jpg", "image/jpeg"), ("png", "image/png"), ("webp", "image/webp")] {
            if let Ok(b) = std::fs::read(dir.join(format!("{album_id}.{ext}"))) {
                return Some((b, mime.into()));
            }
        }
        if dir.join(format!("{album_id}.none")).exists() {
            return None;
        }
        let paths: Vec<PathBuf> = {
            let idx = self.index.read();
            idx.tracks.iter().filter(|t| t.album_id == album_id).map(|t| t.path.clone()).take(3).collect()
        };
        let _ = std::fs::create_dir_all(&dir);
        let found = paths.iter().find_map(|p| embedded_art(p)).or_else(|| paths.first().and_then(|p| folder_art(p)));
        match found {
            Some((bytes, mime)) => {
                let ext = if mime.contains("png") { "png" } else if mime.contains("webp") { "webp" } else { "jpg" };
                let _ = std::fs::write(dir.join(format!("{album_id}.{ext}")), &bytes);
                Some((bytes, mime))
            }
            None => {
                let _ = std::fs::write(dir.join(format!("{album_id}.none")), b"");
                None
            }
        }
    }
}

fn walk(dir: &Path, out: &mut Vec<(PathBuf, u64, u64)>, depth: usize) {
    if depth > 24 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            if !e.file_name().to_string_lossy().starts_with('.') {
                walk(&p, out, depth + 1);
            }
        } else if ft.is_file() || ft.is_symlink() {
            let ext = p.extension().and_then(|x| x.to_str()).map(|x| x.to_lowercase()).unwrap_or_default();
            if AUDIO_EXTS.contains(&ext.as_str()) {
                if let Ok(m) = std::fs::metadata(&p) {
                    let mtime = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
                    out.push((p, m.len(), mtime));
                }
            }
        }
    }
}

fn probe(path: &Path) -> Option<symphonia::core::probe::ProbeResult> {
    let file = std::fs::File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());
    let mut hint = Hint::new();
    if let Some(e) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(e);
    }
    symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default()).ok()
}

fn revisions(probed: &mut symphonia::core::probe::ProbeResult) -> Vec<MetadataRevision> {
    let mut out = Vec::new();
    if let Some(m) = probed.metadata.get() {
        if let Some(r) = m.current() {
            out.push(r.clone());
        }
    }
    if let Some(r) = probed.format.metadata().current() {
        out.push(r.clone());
    }
    out
}

fn read_tags(path: &Path, size: u64, mtime: u64) -> Option<LocalTrack> {
    let mut probed = probe(path)?;
    let (duration, _) = probed
        .format
        .default_track()
        .map(|t| {
            let p = &t.codec_params;
            let d = match (p.n_frames, p.sample_rate) {
                (Some(n), Some(sr)) if sr > 0 => Some(n as f64 / sr as f64),
                _ => None,
            };
            (d, ())
        })
        .unwrap_or((None, ()));
    let mut get: HashMap<StandardTagKey, String> = HashMap::new();
    for rev in revisions(&mut probed) {
        for tag in rev.tags() {
            if let Some(k) = tag.std_key {
                get.entry(k).or_insert_with(|| tag.value.to_string());
            }
        }
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let parent = path.parent();
    let dir_name = |p: Option<&Path>| p.and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string());
    let title = get.remove(&StandardTagKey::TrackTitle).filter(|s| !s.trim().is_empty()).unwrap_or(stem);
    let artist = get.remove(&StandardTagKey::Artist).filter(|s| !s.trim().is_empty()).or_else(|| dir_name(parent.and_then(|p| p.parent()))).unwrap_or_else(|| "Unknown Artist".into());
    let album_artist = get.remove(&StandardTagKey::AlbumArtist).filter(|s| !s.trim().is_empty()).unwrap_or_else(|| artist.clone());
    let album = get.remove(&StandardTagKey::Album).filter(|s| !s.trim().is_empty()).or_else(|| dir_name(parent)).unwrap_or_else(|| "Unknown Album".into());
    let year = get
        .remove(&StandardTagKey::Date)
        .or_else(|| get.remove(&StandardTagKey::OriginalDate))
        .and_then(|d| leading_int(&d))
        .filter(|&y| y > 1000);
    let album_id = hash("la", &format!("{}\u{1}{}", norm(&album_artist), norm(&album)));
    Some(LocalTrack {
        id: hash("lt", &path.to_string_lossy()),
        path: path.to_path_buf(),
        mtime,
        size,
        title,
        artist_id: hash("lr", &norm(&artist)),
        artist,
        album_artist,
        album,
        track: get.get(&StandardTagKey::TrackNumber).and_then(|s| leading_int(s)),
        disc: get.get(&StandardTagKey::DiscNumber).and_then(|s| leading_int(s)),
        year,
        genre: get.remove(&StandardTagKey::Genre),
        duration,
        suffix: path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default(),
        album_id,
        added: 0,
        rg_track: get.get(&StandardTagKey::ReplayGainTrackGain).and_then(|s| parse_db(s)),
        rg_track_peak: get.get(&StandardTagKey::ReplayGainTrackPeak).and_then(|s| parse_db(s)),
        rg_album: get.get(&StandardTagKey::ReplayGainAlbumGain).and_then(|s| parse_db(s)),
        rg_album_peak: get.get(&StandardTagKey::ReplayGainAlbumPeak).and_then(|s| parse_db(s)),
    })
}

/// "-6.54 dB" / "0.98765" -> number.
fn parse_db(s: &str) -> Option<f64> {
    s.trim().trim_end_matches(|c: char| c.is_alphabetic() || c.is_whitespace()).trim().parse().ok()
}

fn embedded_art(path: &Path) -> Option<(Vec<u8>, String)> {
    let mut probed = probe(path)?;
    let mut pick: Option<Visual> = None;
    for rev in revisions(&mut probed) {
        for v in rev.visuals() {
            let front = matches!(v.usage, Some(symphonia::core::meta::StandardVisualKey::FrontCover));
            if pick.is_none() || front {
                pick = Some(v.clone());
            }
        }
    }
    pick.map(|v| (v.data.to_vec(), if v.media_type.is_empty() { "image/jpeg".into() } else { v.media_type }))
}

fn folder_art(track: &Path) -> Option<(Vec<u8>, String)> {
    let dir = track.parent()?;
    let mut best: Option<PathBuf> = None;
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        let ext = p.extension().and_then(|x| x.to_str()).map(|x| x.to_lowercase()).unwrap_or_default();
        if !matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp") {
            continue;
        }
        let stem = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        if FOLDER_ART.iter().any(|n| stem == *n || stem.starts_with(n)) {
            best = Some(p);
            break;
        }
        best.get_or_insert(p);
    }
    let p = best?;
    let mime = match p.extension().and_then(|x| x.to_str()).map(|x| x.to_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        _ => "image/jpeg",
    };
    Some((std::fs::read(&p).ok()?, mime.into()))
}
