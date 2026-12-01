//! Fixes album metadata on the server. Subsonic can't edit tags, so this works on the music
//! files themselves: you point Deckify at the folder Navidrome scans, it finds an album's files,
//! looks the album up on MusicBrainz (and its cover on the Cover Art Archive), proposes changes
//! you pick from, writes them into the files (keeping an undo record), then asks the server to
//! rescan.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use lofty::prelude::*;
use lofty::tag::{ItemKey, Tag};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::State;

use crate::config;
use crate::player::Core;

type S<'a> = State<'a, Arc<Core>>;
type R<T> = Result<T, String>;

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

// ---------- settings ----------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MetaSettings {
    /// The folder Navidrome scans, as this computer sees it.
    pub folder: Option<String>,
}

fn settings_path() -> PathBuf {
    config::config_dir().join("metafix.json")
}

fn settings() -> MetaSettings {
    config::load(&settings_path()).unwrap_or_default()
}

fn folder() -> anyhow::Result<PathBuf> {
    let f = settings().folder.ok_or_else(|| anyhow!("Set your music folder first (Settings → Fix metadata)"))?;
    let p = PathBuf::from(f);
    if !p.is_dir() {
        bail!("The music folder {} isn't reachable from this computer", p.display());
    }
    Ok(p)
}

fn undo_dir() -> PathBuf {
    config::data_dir().join("metafix-undo")
}

// ---------- tags in files ----------

const AUDIO: [&str; 11] = ["mp3", "flac", "m4a", "mp4", "aac", "ogg", "opus", "oga", "wav", "aiff", "wv"];

fn is_audio(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| AUDIO.contains(&e.to_ascii_lowercase().as_str()))
}

/// Text fields Deckify edits, with the tag key each is stored under.
const TEXT_FIELDS: [(&str, ItemKey); 13] = [
    ("title", ItemKey::TrackTitle),
    ("artist", ItemKey::TrackArtist),
    ("album", ItemKey::AlbumTitle),
    ("album_artist", ItemKey::AlbumArtist),
    ("date", ItemKey::RecordingDate),
    ("original_date", ItemKey::OriginalReleaseDate),
    ("genre", ItemKey::Genre),
    ("mb_release", ItemKey::MusicBrainzReleaseId),
    ("mb_release_group", ItemKey::MusicBrainzReleaseGroupId),
    ("mb_recording", ItemKey::MusicBrainzRecordingId),
    ("mb_track", ItemKey::MusicBrainzTrackId),
    ("mb_artist", ItemKey::MusicBrainzArtistId),
    ("mb_album_artist", ItemKey::MusicBrainzReleaseArtistId),
];

fn key_of(field: &str) -> Option<ItemKey> {
    TEXT_FIELDS.iter().find(|(f, _)| *f == field).map(|(_, k)| k.clone())
}

/// A file's current values for every field Deckify edits (missing = absent).
fn read_tags(path: &Path) -> anyhow::Result<HashMap<String, String>> {
    let file = lofty::read_from_path(path).with_context(|| format!("couldn't read {}", path.display()))?;
    let mut out = HashMap::new();
    let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) else { return Ok(out) };
    for (f, k) in TEXT_FIELDS.iter() {
        // Several values (two GENRE entries, say) read as one "A; B", which is how they're
        // written back: Navidrome splits on ";".
        let vals: Vec<&str> = tag.get_strings(k.clone()).map(str::trim).filter(|v| !v.is_empty()).collect();
        if !vals.is_empty() {
            out.insert(f.to_string(), vals.join("; "));
        }
    }
    if !out.contains_key("date") {
        if let Some(y) = tag.get_string(ItemKey::Year).filter(|v| !v.trim().is_empty()) {
            out.insert("date".into(), y.trim().into());
        }
    }
    let nums = [("track", tag.track()), ("track_total", tag.track_total()), ("disc", tag.disk()), ("disc_total", tag.disk_total())];
    for (f, v) in nums {
        if let Some(v) = v {
            out.insert(f.into(), v.to_string());
        }
    }
    Ok(out)
}

/// The largest embedded picture's size, if any.
fn embedded_art(path: &Path) -> Option<(u32, u32)> {
    let file = lofty::read_from_path(path).ok()?;
    file.tags()
        .iter()
        .flat_map(|t| t.pictures())
        .filter_map(|p| imagesize::blob_size(p.data()).ok())
        .map(|s| (s.width as u32, s.height as u32))
        .max_by_key(|(w, h)| w * h)
}

/// Set (or with None remove) fields in one file. Returns the old values of what it touched.
fn write_tags(path: &Path, values: &[(String, Option<String>)]) -> anyhow::Result<Vec<(String, Option<String>)>> {
    let mut file = lofty::read_from_path(path).with_context(|| format!("couldn't read {}", path.display()))?;
    let before = read_tags(path)?;
    let kind = file.primary_tag_type();
    if file.tag(kind).is_none() {
        file.insert_tag(Tag::new(kind));
    }
    let tag = file.tag_mut(kind).expect("just inserted");
    let mut old = Vec::new();
    for (field, value) in values {
        old.push((field.clone(), before.get(field).cloned()));
        if let Some(k) = key_of(field) {
            match value {
                Some(v) => {
                    tag.insert_text(k, v.clone());
                }
                None => tag.remove_key(k),
            }
            if field == "date" {
                // Some files keep the year separately; keep it consistent.
                tag.remove_key(ItemKey::Year);
            }
            continue;
        }
        let n = value.as_deref().and_then(|v| v.parse::<u32>().ok());
        match (field.as_str(), n) {
            ("track", Some(n)) => tag.set_track(n),
            ("track", None) => tag.remove_track(),
            ("track_total", Some(n)) => tag.set_track_total(n),
            ("track_total", None) => tag.remove_track_total(),
            ("disc", Some(n)) => tag.set_disk(n),
            ("disc", None) => tag.remove_disk(),
            ("disc_total", Some(n)) => tag.set_disk_total(n),
            ("disc_total", None) => tag.remove_disk_total(),
            _ => {}
        }
    }
    file.save_to_path(path, lofty::config::WriteOptions::default()).with_context(|| format!("couldn't write {}", path.display()))?;
    Ok(old)
}

// ---------- finding the files ----------

/// The file a server path names under `root`: Navidrome reports paths relative to its library
/// (or its real path, with "Report real path" on), so try the path with fewer and fewer
/// leading folders until it's there.
fn resolve(root: &Path, server_path: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = server_path.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".").collect();
    let min = if parts.len() > 1 { 2 } else { 1 };
    (0..=parts.len().saturating_sub(min)).map(|i| parts[i..].iter().fold(root.to_path_buf(), |a, b| a.join(b))).find(|p| p.is_file())
}

/// Folders under the music folder holding audio, kept a few minutes (walking a NAS is slow).
fn audio_dirs(root: &Path) -> Vec<PathBuf> {
    static CACHE: parking_lot::Mutex<Option<(PathBuf, Instant, Vec<PathBuf>)>> = parking_lot::Mutex::new(None);
    let mut c = CACHE.lock();
    if let Some((r, at, dirs)) = c.as_ref() {
        if r == root && at.elapsed() < Duration::from_secs(600) {
            return dirs.clone();
        }
    }
    let dirs = walk_dirs(root);
    *c = Some((root.to_path_buf(), Instant::now(), dirs.clone()));
    dirs
}

fn walk_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = walkdir::WalkDir::new(root)
        .follow_links(true)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && is_audio(e.path()))
        .filter_map(|e| e.path().parent().map(Path::to_path_buf))
        .collect();
    dirs.dedup();
    dirs.sort();
    dirs.dedup();
    dirs
}

fn audio_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_file() && is_audio(p)).collect();
    v.sort();
    v
}

/// Lower-case letters and digits only, for loose comparisons.
fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (norm(a), norm(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let sub = prev[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            cur[j] = sub.min(prev[j] + 1).min(cur[j - 1] + 1);
        }
        prev = cur;
    }
    1.0 - prev[b.len()] as f64 / a.len().max(b.len()) as f64
}

/// Each song's file (None where it couldn't be found).
fn locate(root: &Path, album: &str, artist: &str, songs: &[Value]) -> Vec<Option<PathBuf>> {
    let mut found: Vec<Option<PathBuf>> = songs.iter().map(|s| s.get("path").and_then(Value::as_str).and_then(|p| resolve(root, p))).collect();
    if found.iter().all(Option::is_some) {
        return found;
    }
    // Look in the folders the found ones are in, else in folders named like the album.
    let mut dirs: Vec<PathBuf> = found.iter().flatten().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
    dirs.dedup();
    if dirs.is_empty() {
        let (a, by) = (norm(album), norm(artist));
        if a.len() >= 2 {
            // The artist's own folder first (a quick look), the whole library if that fails.
            let artist_roots: Vec<PathBuf> = std::fs::read_dir(root)
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.is_dir() && by.len() >= 2 && {
                    let n = norm(&p.file_name().unwrap_or_default().to_string_lossy());
                    n == by || n.contains(&by) || (n.len() >= 4 && by.contains(&n))
                })
                .collect();
            let under_artist: Vec<PathBuf> = artist_roots.iter().flat_map(|r| walk_dirs(r)).collect();
            let matches = |d: &PathBuf| {
                let name = d.file_name().map(|n| norm(&n.to_string_lossy())).unwrap_or_default();
                let parent = d.parent().and_then(Path::file_name).map(|n| norm(&n.to_string_lossy())).unwrap_or_default();
                // The album's folder, or a disc folder inside it ("CD1", "DualDisc (CD side) 01").
                name.contains(&a) || parent.contains(&a)
            };
            let pool = if under_artist.iter().any(matches) { under_artist } else { audio_dirs(root) };
            let mut c: Vec<(bool, PathBuf)> = pool
                .into_iter()
                .filter(matches)
                .map(|d| (by.len() >= 2 && norm(&d.to_string_lossy()).contains(&by), d))
                .collect();
            // Folders under the artist's first ("Greatest Hits" is everywhere).
            c.sort_by_key(|(artist_match, _)| !artist_match);
            dirs = c.into_iter().map(|(_, d)| d).take(12).collect();
        }
    }
    let mut pool: Vec<(PathBuf, String, Option<u32>)> = Vec::new();
    for d in &dirs {
        for f in audio_files(d) {
            if found.iter().flatten().any(|p| *p == f) {
                continue;
            }
            let t = read_tags(&f).unwrap_or_default();
            let title = t.get("title").cloned().unwrap_or_else(|| f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
            pool.push((f, title, t.get("track").and_then(|n| n.parse().ok())));
        }
    }
    for (k, s) in songs.iter().enumerate() {
        if found[k].is_some() {
            continue;
        }
        let title = s.get("title").and_then(Value::as_str).unwrap_or("");
        let track = s.get("track").and_then(Value::as_u64).map(|n| n as u32);
        let best = pool
            .iter()
            .enumerate()
            .map(|(i, (_, t, n))| {
                let file_sim = similarity(title, t).max(if norm(t).contains(&norm(title)) && norm(title).len() > 3 { 0.9 } else { 0.0 });
                (i, file_sim + if track.is_some() && *n == track { 0.1 } else { 0.0 })
            })
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((i, _)) = best.filter(|b| b.1 >= 0.75) {
            found[k] = Some(pool.remove(i).0);
        }
    }
    found
}

// ---------- MusicBrainz ----------

fn http() -> &'static reqwest::Client {
    static C: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(concat!("Deckify/", env!("CARGO_PKG_VERSION"), " ( https://github.com/cakelesscoder/deckify )"))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .expect("http client")
    })
}

/// MusicBrainz allows one request a second.
async fn mb(path: &str, query: &[(&str, &str)]) -> anyhow::Result<Value> {
    static LAST: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);
    let mut last = LAST.lock().await;
    if let Some(t) = *last {
        let wait = Duration::from_millis(1100).saturating_sub(t.elapsed());
        tokio::time::sleep(wait).await;
    }
    let mut q: Vec<(&str, &str)> = query.to_vec();
    q.push(("fmt", "json"));
    // It answers 503 when busy or when requests come too fast: back off and try again.
    for attempt in 0..4u64 {
        let resp = http().get(format!("https://musicbrainz.org/ws/2/{path}")).query(&q).send().await.context("couldn't reach MusicBrainz");
        *last = Some(Instant::now());
        let resp = resp?;
        if resp.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE || resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            tokio::time::sleep(Duration::from_millis(1500 * (attempt + 1))).await;
            continue;
        }
        if !resp.status().is_success() {
            bail!("MusicBrainz said {}", resp.status());
        }
        return Ok(resp.json().await?);
    }
    bail!("MusicBrainz is busy; try again in a minute")
}

fn lucene(s: &str) -> String {
    s.chars().filter(|c| !matches!(c, '"' | '\\')).collect()
}

/// MusicBrainz's typography, in the plain characters most libraries use.
fn plain(s: &str) -> String {
    s.replace(['\u{2019}', '\u{2018}', '\u{02BC}'], "'")
        .replace(['\u{201C}', '\u{201D}'], "\"")
        .replace(['\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}'], "-")
        .replace('\u{2026}', "...")
        .replace('\u{00A0}', " ")
}

fn credit(v: &Value) -> String {
    let mut s = String::new();
    for c in v.as_array().into_iter().flatten() {
        s.push_str(c.get("name").and_then(Value::as_str).unwrap_or(""));
        s.push_str(c.get("joinphrase").and_then(Value::as_str).unwrap_or(""));
    }
    plain(s.trim())
}

fn credit_ids(v: &Value) -> String {
    v.as_array().into_iter().flatten().filter_map(|c| c.pointer("/artist/id").and_then(Value::as_str)).collect::<Vec<_>>().join("; ")
}

#[derive(Serialize, Clone, Debug)]
pub struct ReleaseInfo {
    id: String,
    title: String,
    artist: String,
    date: String,
    country: String,
    tracks: usize,
    format: String,
    score: f64,
}

async fn search_releases(album: &str, artist: &str, tracks: usize) -> anyhow::Result<Vec<ReleaseInfo>> {
    let various = norm(artist) == "variousartists" || artist.is_empty();
    let q = if various { format!("release:\"{}\"", lucene(album)) } else { format!("release:\"{}\" AND artist:\"{}\"", lucene(album), lucene(artist)) };
    let r = mb("release/", &[("query", &q), ("limit", "15")]).await?;
    let mut out: Vec<ReleaseInfo> = r
        .get("releases")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|x| {
            let n = x.get("track-count").and_then(Value::as_u64).unwrap_or(0) as usize;
            let mb_score = x.get("score").and_then(Value::as_f64).unwrap_or(0.0);
            let official = x.get("status").and_then(Value::as_str) == Some("Official");
            let diff = (n as f64 - tracks as f64).abs();
            let formats: Vec<String> = x.get("media").and_then(Value::as_array).into_iter().flatten().filter_map(|m| m.get("format").and_then(Value::as_str).map(String::from)).collect();
            let digital = formats.iter().any(|f| f == "Digital Media" || f == "CD");
            ReleaseInfo {
                id: x.get("id").and_then(Value::as_str).unwrap_or("").into(),
                title: plain(x.get("title").and_then(Value::as_str).unwrap_or("")),
                artist: credit(x.get("artist-credit").unwrap_or(&Value::Null)),
                date: x.get("date").and_then(Value::as_str).unwrap_or("").into(),
                country: x.get("country").and_then(Value::as_str).unwrap_or("").into(),
                tracks: n,
                format: formats.join(" + "),
                score: mb_score + if diff == 0.0 { 40.0 } else { -6.0 * diff.min(8.0) } + if official { 5.0 } else { 0.0 } + if digital { 3.0 } else { 0.0 } + 10.0 * similarity(album, x.get("title").and_then(Value::as_str).unwrap_or("")),
            }
        })
        .filter(|r| !r.id.is_empty())
        .collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out.truncate(6);
    Ok(out)
}

fn title_case(s: &str) -> String {
    s.split(' ')
        .map(|w| {
            w.split('-')
                .map(|p| {
                    let mut c = p.chars();
                    match c.next() {
                        Some(f) => f.to_uppercase().chain(c).collect::<String>(),
                        None => String::new(),
                    }
                })
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect::<Vec<_>>()
        .join(" ")
        .replace("Hip-Hop", "Hip Hop")
        .replace("R&b", "R&B")
        .replace("Uk ", "UK ")
        .replace("Edm", "EDM")
        .replace("Idm", "IDM")
}

/// The best few genres from MusicBrainz tag votes (release, then its group, then the artist).
fn pick_genres(lists: &[&Value]) -> Vec<String> {
    for list in lists {
        let mut g: Vec<(String, u64)> = list.as_array().into_iter().flatten().filter_map(|x| Some((x.get("name")?.as_str()?.to_string(), x.get("count").and_then(Value::as_u64).unwrap_or(1)))).collect();
        if g.is_empty() {
            continue;
        }
        g.sort_by(|a, b| b.1.cmp(&a.1));
        let top = g[0].1;
        return g.into_iter().filter(|(_, c)| *c * 2 >= top).take(3).map(|(n, _)| title_case(&n)).collect();
    }
    Vec::new()
}

struct MbTrack {
    disc: u32,
    pos: u32,
    title: String,
    artist: String,
    artist_ids: String,
    secs: Option<f64>,
    recording: String,
    track: String,
}

struct MbRelease {
    info: ReleaseInfo,
    group: String,
    original_date: String,
    album_artist: String,
    album_artist_ids: String,
    genres: Vec<String>,
    discs: u32,
    disc_counts: HashMap<u32, u32>,
    tracks: Vec<MbTrack>,
}

async fn fetch_release(id: &str) -> anyhow::Result<MbRelease> {
    let r = mb(&format!("release/{id}"), &[("inc", "recordings+artist-credits+release-groups+genres+media")]).await?;
    let group = r.pointer("/release-group/id").and_then(Value::as_str).unwrap_or("").to_string();
    let mut genres = pick_genres(&[r.get("genres").unwrap_or(&Value::Null)]);
    if genres.is_empty() && !group.is_empty() {
        if let Ok(g) = mb(&format!("release-group/{group}"), &[("inc", "genres")]).await {
            genres = pick_genres(&[g.get("genres").unwrap_or(&Value::Null)]);
        }
    }
    let ac = r.get("artist-credit").cloned().unwrap_or(Value::Null);
    if genres.is_empty() {
        if let Some(aid) = ac.pointer("/0/artist/id").and_then(Value::as_str).filter(|a| *a != "89ad4ac3-39f7-470e-963a-56509c546377") {
            if let Ok(a) = mb(&format!("artist/{aid}"), &[("inc", "genres")]).await {
                genres = pick_genres(&[a.get("genres").unwrap_or(&Value::Null)]);
            }
        }
    }
    let mut tracks = Vec::new();
    let mut disc_counts = HashMap::new();
    let media = r.get("media").and_then(Value::as_array).cloned().unwrap_or_default();
    for m in &media {
        let disc = m.get("position").and_then(Value::as_u64).unwrap_or(1) as u32;
        let list = m.get("tracks").and_then(Value::as_array).cloned().unwrap_or_default();
        disc_counts.insert(disc, list.len() as u32);
        for t in list {
            let ac = t.get("artist-credit").or_else(|| t.pointer("/recording/artist-credit")).cloned().unwrap_or(Value::Null);
            tracks.push(MbTrack {
                disc,
                pos: t.get("position").and_then(Value::as_u64).unwrap_or(0) as u32,
                title: plain(t.get("title").and_then(Value::as_str).unwrap_or("")),
                artist: credit(&ac),
                artist_ids: credit_ids(&ac),
                secs: t.get("length").and_then(Value::as_f64).map(|ms| ms / 1000.0),
                recording: t.pointer("/recording/id").and_then(Value::as_str).unwrap_or("").into(),
                track: t.get("id").and_then(Value::as_str).unwrap_or("").into(),
            });
        }
    }
    let n = tracks.len();
    Ok(MbRelease {
        info: ReleaseInfo {
            id: id.into(),
            title: plain(r.get("title").and_then(Value::as_str).unwrap_or("")),
            artist: credit(&ac),
            date: r.get("date").and_then(Value::as_str).unwrap_or("").into(),
            country: r.get("country").and_then(Value::as_str).unwrap_or("").into(),
            tracks: n,
            format: media.iter().filter_map(|m| m.get("format").and_then(Value::as_str)).collect::<Vec<_>>().join(" + "),
            score: 0.0,
        },
        group,
        original_date: r.pointer("/release-group/first-release-date").and_then(Value::as_str).unwrap_or("").into(),
        album_artist: credit(&ac),
        album_artist_ids: credit_ids(&ac),
        genres,
        discs: media.len().max(1) as u32,
        disc_counts,
        tracks,
    })
}

/// The front cover's URL on the Cover Art Archive, at about 1200 px.
async fn cover_url(release: &str, group: &str) -> Option<String> {
    for path in [format!("release/{release}"), format!("release-group/{group}")] {
        if path.ends_with('/') {
            continue;
        }
        let Ok(resp) = http().get(format!("https://coverartarchive.org/{path}")).send().await else { continue };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(v) = resp.json::<Value>().await else { continue };
        let img = v.get("images").and_then(Value::as_array).and_then(|a| a.iter().find(|i| i.get("front").and_then(Value::as_bool) == Some(true)).or(a.first()).cloned())?;
        let t = img.get("thumbnails");
        let url = t.and_then(|t| t.get("1200")).or_else(|| img.get("image")).and_then(Value::as_str)?;
        return Some(url.replacen("http://", "https://", 1));
    }
    None
}

// ---------- proposals ----------

#[derive(Serialize, Clone, Debug)]
pub struct Change {
    id: String,
    /// Which song (index into `tracks`), or None for the whole album.
    track: Option<usize>,
    label: String,
    old: String,
    new: String,
    /// Ticked to start with.
    suggested: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct TrackRow {
    song_id: String,
    title: String,
    file: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct CoverChange {
    url: String,
    current: Option<(u32, u32)>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Proposal {
    album_id: String,
    album: String,
    artist: String,
    folder: Option<String>,
    tracks: Vec<TrackRow>,
    release: Option<ReleaseInfo>,
    candidates: Vec<ReleaseInfo>,
    changes: Vec<Change>,
    cover: Option<CoverChange>,
    note: Option<String>,
    /// Safe to apply unattended: a confident release, and every song found and matched to it.
    confident: bool,
}

/// What applying each change writes: (file, field, value).
#[derive(Clone)]
struct Plan {
    album: String,
    artist: String,
    writes: HashMap<String, Vec<(PathBuf, String, Option<String>)>>,
    cover: Option<(String, PathBuf)>,
}

static PLANS: parking_lot::Mutex<Option<HashMap<String, Plan>>> = parking_lot::Mutex::new(None);

fn summary(vals: &[Option<&String>]) -> String {
    let mut distinct: Vec<&str> = vals.iter().map(|v| v.map(String::as_str).unwrap_or("")).collect();
    distinct.sort();
    distinct.dedup();
    match distinct.as_slice() {
        [] | [""] => "(none)".into(),
        [one] => one.to_string(),
        many => format!("mixed: {}", many.iter().map(|v| if v.is_empty() { "(none)" } else { v }).take(3).collect::<Vec<_>>().join(" / ")),
    }
}

fn year(s: &str) -> &str {
    s.get(..4).unwrap_or(s)
}

async fn propose(core: &Arc<Core>, album_id: &str, release: Option<String>) -> anyhow::Result<Proposal> {
    let api = core.api.read().clone().ok_or_else(|| anyhow!("not connected"))?;
    let a = api.get("getAlbum", &[("id".into(), album_id.into())]).await?;
    let a = a.get("album").cloned().ok_or_else(|| anyhow!("no such album"))?;
    let album = a.get("name").and_then(Value::as_str).unwrap_or("").to_string();
    let artist = a.get("artist").and_then(Value::as_str).unwrap_or("").to_string();
    let songs = a.get("song").and_then(Value::as_array).cloned().unwrap_or_default();
    let root = folder()?;
    let files = {
        let (root, album, artist, songs) = (root.clone(), album.clone(), artist.clone(), songs.clone());
        tokio::task::spawn_blocking(move || locate(&root, &album, &artist, &songs)).await?
    };
    let tracks: Vec<TrackRow> = songs
        .iter()
        .zip(&files)
        .map(|(s, f)| TrackRow {
            song_id: s.get("id").and_then(Value::as_str).unwrap_or("").into(),
            title: s.get("title").and_then(Value::as_str).unwrap_or("").into(),
            file: f.as_ref().map(|p| p.strip_prefix(&root).unwrap_or(p).display().to_string()),
        })
        .collect();
    let mut proposal = Proposal { album_id: album_id.into(), album: album.clone(), artist: artist.clone(), folder: None, tracks, release: None, candidates: Vec::new(), changes: Vec::new(), cover: None, note: None, confident: false };
    if files.iter().all(Option::is_none) {
        proposal.note = Some(format!(
            "Couldn't find this album's files in {}. Is that the folder Navidrome scans? Turning on \"Report real path\" for Deckify in Navidrome's player settings helps it find them.",
            root.display()
        ));
        return Ok(proposal);
    }
    let found: Vec<(usize, PathBuf)> = files.iter().enumerate().filter_map(|(i, f)| f.clone().map(|f| (i, f))).collect();
    let tags: Vec<HashMap<String, String>> = {
        let paths: Vec<PathBuf> = found.iter().map(|(_, p)| p.clone()).collect();
        tokio::task::spawn_blocking(move || paths.iter().map(|p| read_tags(p).unwrap_or_default()).collect()).await?
    };
    let dir = found[0].1.parent().map(Path::to_path_buf);
    proposal.folder = dir.as_ref().map(|d| d.strip_prefix(&root).unwrap_or(d).display().to_string());

    // Which release: the one asked for, the one the files are tagged with, or the best search hit.
    let tagged = tags.iter().find_map(|t| t.get("mb_release").cloned());
    let candidates = search_releases(&album, tags.iter().find_map(|t| t.get("album_artist")).unwrap_or(&artist), songs.len()).await.unwrap_or_default();
    let chosen = release.or(tagged).or_else(|| candidates.first().filter(|c| c.score >= 90.0).map(|c| c.id.clone()));
    proposal.candidates = candidates;
    let Some(chosen) = chosen else {
        proposal.note = Some("MusicBrainz has no confident match for this album. Pick one of the releases below if it's there.".into());
        return Ok(proposal);
    };
    let rel = fetch_release(&chosen).await?;
    let mut info = rel.info.clone();
    info.score = proposal.candidates.iter().find(|c| c.id == rel.info.id).map_or(100.0, |c| c.score);
    proposal.release = Some(info);

    // Match each found file to a MusicBrainz track: by disc and track number when the title
    // agrees, otherwise by title and length.
    let mut used = vec![false; rel.tracks.len()];
    let mut matched: Vec<Option<usize>> = vec![None; found.len()];
    for (k, ((i, _), t)) in found.iter().zip(&tags).enumerate() {
        let title = t.get("title").cloned().unwrap_or_else(|| songs[*i].get("title").and_then(Value::as_str).unwrap_or("").into());
        let disc = t.get("disc").and_then(|d| d.parse::<u32>().ok()).unwrap_or(1);
        let num = t.get("track").and_then(|d| d.parse::<u32>().ok());
        let secs = songs[*i].get("duration").and_then(Value::as_f64);
        let by_pos = num.and_then(|n| rel.tracks.iter().position(|m| m.disc == disc && m.pos == n)).filter(|&j| {
            let m = &rel.tracks[j];
            !used[j] && (similarity(&title, &m.title) >= 0.6 || matches!((secs, m.secs), (Some(a), Some(b)) if (a - b).abs() < 3.0) && similarity(&title, &m.title) >= 0.3)
        });
        let pick = by_pos.or_else(|| {
            rel.tracks
                .iter()
                .enumerate()
                .filter(|(j, _)| !used[*j])
                .map(|(j, m)| {
                    let len = match (secs, m.secs) {
                        (Some(a), Some(b)) => (1.0 - (a - b).abs() / 20.0).max(0.0) * 0.3,
                        _ => 0.0,
                    };
                    (j, similarity(&title, &m.title) + len)
                })
                .filter(|(_, s)| *s >= 0.75)
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(j, _)| j)
        });
        if let Some(j) = pick {
            used[j] = true;
            matched[k] = Some(j);
        }
    }

    let mut writes: HashMap<String, Vec<(PathBuf, String, Option<String>)>> = HashMap::new();
    let mut changes = Vec::new();
    let all_paths: Vec<PathBuf> = found.iter().map(|(_, p)| p.clone()).collect();
    // Album-wide fields.
    let mut album_change = |id: &str, label: &str, fields: &[(&str, String)], shown: &str, suggested: bool| {
        let new = fields[0].1.clone();
        if new.is_empty() {
            return;
        }
        let olds: Vec<Option<&String>> = tags.iter().map(|t| t.get(shown)).collect();
        let same = |t: &HashMap<String, String>| fields.iter().all(|(f, v)| t.get(*f).map(String::as_str) == Some(v.as_str()));
        if tags.iter().all(same) {
            return;
        }
        let mut w = Vec::new();
        for p in &all_paths {
            for (f, v) in fields {
                if !v.is_empty() {
                    w.push((p.clone(), f.to_string(), Some(v.clone())));
                }
            }
        }
        writes.insert(id.into(), w);
        changes.push(Change { id: id.into(), track: None, label: label.into(), old: summary(&olds), new: if shown == "date" { fields.iter().find(|(f, _)| *f == "date").map(|(_, v)| v.clone()).unwrap_or(new) } else { new }, suggested });
    };
    album_change("album", "Album title", &[("album", rel.info.title.clone())], "album", true);
    album_change("album_artist", "Album artist", &[("album_artist", rel.album_artist.clone()), ("mb_album_artist", rel.album_artist_ids.clone())], "album_artist", true);
    if !rel.original_date.is_empty() {
        // Only when the year differs or is missing: a fuller date alone isn't worth a change.
        let years_ok = tags.iter().all(|t| t.get("date").is_some_and(|d| year(d) == year(&rel.original_date)));
        if !years_ok {
            album_change("date", "Release date (first released)", &[("date", rel.original_date.clone()), ("original_date", rel.original_date.clone())], "date", true);
        }
    }
    if !rel.genres.is_empty() {
        let joined = rel.genres.join("; ");
        let has = |t: &HashMap<String, String>| t.get("genre").is_some_and(|g| g.split([';', '/', ',']).any(|x| rel.genres.iter().any(|r| norm(r) == norm(x))));
        if !tags.iter().all(has) {
            let missing = tags.iter().any(|t| !t.contains_key("genre"));
            album_change("genre", "Genre", &[("genre", joined)], "genre", missing);
        }
    }
    if tags.iter().any(|t| t.get("mb_release").map(String::as_str) != Some(rel.info.id.as_str())) {
        let mut w = Vec::new();
        for p in &all_paths {
            w.push((p.clone(), "mb_release".into(), Some(rel.info.id.clone())));
            if !rel.group.is_empty() {
                w.push((p.clone(), "mb_release_group".into(), Some(rel.group.clone())));
            }
        }
        writes.insert("mbids".into(), w);
        changes.push(Change { id: "mbids".into(), track: None, label: "MusicBrainz IDs".into(), old: "(none or different)".into(), new: "add (helps Navidrome and future lookups)".into(), suggested: true });
    }
    // Per track.
    for (k, ((i, path), t)) in found.iter().zip(&tags).enumerate() {
        let Some(j) = matched[k] else { continue };
        let m = &rel.tracks[j];
        let mut track_change = |field: &str, label: &str, new: String, extra: Vec<(&str, String)>| {
            if new.is_empty() || t.get(field).map(String::as_str) == Some(new.as_str()) {
                return;
            }
            let id = format!("t{i}:{field}");
            let mut w = vec![(path.clone(), field.to_string(), Some(new.clone()))];
            w.extend(extra.into_iter().filter(|(_, v)| !v.is_empty()).map(|(f, v)| (path.clone(), f.to_string(), Some(v))));
            writes.insert(id.clone(), w);
            changes.push(Change { id, track: Some(*i), label: label.into(), old: t.get(field).cloned().unwrap_or_else(|| "(none)".into()), new, suggested: true });
        };
        track_change("title", "Title", m.title.clone(), vec![]);
        track_change("artist", "Artist", m.artist.clone(), vec![("mb_artist", m.artist_ids.clone())]);
        track_change("track", "Track number", m.pos.to_string(), vec![("track_total", rel.disc_counts.get(&m.disc).map(|n| n.to_string()).unwrap_or_default())]);
        if rel.discs > 1 || t.contains_key("disc") {
            track_change("disc", "Disc number", m.disc.to_string(), vec![("disc_total", rel.discs.to_string())]);
        }
        if let Some(w) = writes.get_mut("mbids") {
            w.push((path.clone(), "mb_recording".into(), Some(m.recording.clone())));
            w.push((path.clone(), "mb_track".into(), Some(m.track.clone())));
        }
    }
    let unmatched = matched.iter().filter(|m| m.is_none()).count();
    let missing = files.iter().filter(|f| f.is_none()).count();
    let mut notes = Vec::new();
    if missing > 0 {
        notes.push(format!("{missing} song(s) have no file found, so they're left alone."));
    }
    if unmatched > 0 {
        notes.push(format!("{unmatched} song(s) don't match a track on this release, so only album-wide changes apply to them."));
    }
    if songs.len() != rel.tracks.len() {
        notes.push(format!("You have {} songs; this release has {}. If that's wrong, pick another release.", songs.len(), rel.tracks.len()));
    }
    proposal.note = (!notes.is_empty()).then(|| notes.join(" "));
    proposal.confident = missing == 0 && unmatched == 0 && !found.is_empty();

    // Cover art: when there's none, or it's small.
    let mut cover = None;
    if let Some(dir) = &dir {
        let current = {
            let (dir, first) = (dir.clone(), found[0].1.clone());
            tokio::task::spawn_blocking(move || folder_art(&dir).map(|(_, s)| s).or_else(|| embedded_art(&first))).await.ok().flatten()
        };
        if current.is_none_or(|(w, h)| w.max(h) < 800) {
            if let Some(url) = cover_url(&rel.info.id, &rel.group).await {
                proposal.cover = Some(CoverChange { url: url.clone(), current });
                cover = Some((url, dir.clone()));
            }
        }
    }
    proposal.changes = changes;
    PLANS.lock().get_or_insert_with(HashMap::new).insert(album_id.into(), Plan { album, artist, writes, cover });
    Ok(proposal)
}

/// The album folder's own cover image (what Navidrome uses first), with its size.
fn folder_art(dir: &Path) -> Option<(PathBuf, (u32, u32))> {
    let mut best: Option<(PathBuf, (u32, u32))> = None;
    // A disc folder's album cover is usually one level up.
    let entries = std::fs::read_dir(dir).into_iter().flatten().chain(dir.parent().and_then(|p| std::fs::read_dir(p).ok()).into_iter().flatten());
    for e in entries.filter_map(Result::ok) {
        let p = e.path();
        let name = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        let ext = p.extension().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !["cover", "folder", "front", "album"].contains(&name.as_str()) || !["jpg", "jpeg", "png", "webp"].contains(&ext.as_str()) {
            continue;
        }
        if let Ok(s) = imagesize::size(&p) {
            let size = (s.width as u32, s.height as u32);
            if best.as_ref().is_none_or(|(_, b)| size.0 * size.1 > b.0 * b.1) {
                best = Some((p, size));
            }
        }
    }
    best
}

// ---------- applying and undoing ----------

#[derive(Serialize, Deserialize, Clone, Debug)]
struct UndoFile {
    path: PathBuf,
    old: Vec<(String, Option<String>)>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct UndoRecord {
    id: String,
    when: i64,
    album: String,
    artist: String,
    files: Vec<UndoFile>,
    /// Cover written, and where the one it replaced was moved (to put it back).
    cover: Option<(PathBuf, Vec<(PathBuf, PathBuf)>)>,
}

#[derive(Serialize)]
pub struct Applied {
    files: usize,
    cover: bool,
    rescan: Result<(), String>,
    undo_id: String,
}

async fn rescan(core: &Arc<Core>) -> Result<(), String> {
    let api = core.api.read().clone().ok_or("not connected")?;
    api.get("startScan", &[]).await.map(|_| ()).map_err(|e| {
        let e = format!("{e:#}");
        if e.to_lowercase().contains("admin") || e.contains("authoriz") || e.contains("permission") {
            "your Navidrome account isn't an admin, so Deckify can't start a scan. Navidrome picks up changed files on its next scan.".into()
        } else {
            e
        }
    })
}

async fn apply(core: &Arc<Core>, album_id: &str, accepted: Vec<String>, cover: bool, scan: bool) -> anyhow::Result<Applied> {
    let plan = PLANS.lock().as_ref().and_then(|p| p.get(album_id).cloned()).ok_or_else(|| anyhow!("Look the album up again first"))?;
    let mut per_file: HashMap<PathBuf, Vec<(String, Option<String>)>> = HashMap::new();
    for id in &accepted {
        for (p, f, v) in plan.writes.get(id).into_iter().flatten() {
            let list = per_file.entry(p.clone()).or_default();
            list.retain(|(g, _)| g != f);
            list.push((f.clone(), v.clone()));
        }
    }
    let when = chrono::Utc::now().timestamp();
    let undo_id = format!("{when}-{:08x}", rand::random::<u32>());
    let dir = undo_dir();
    std::fs::create_dir_all(&dir)?;
    let mut record = UndoRecord { id: undo_id.clone(), when, album: plan.album.clone(), artist: plan.artist.clone(), files: Vec::new(), cover: None };
    let written = tokio::task::spawn_blocking(move || -> anyhow::Result<UndoRecord> {
        let mut errors = Vec::new();
        for (path, values) in per_file {
            match write_tags(&path, &values) {
                Ok(old) => record.files.push(UndoFile { path, old }),
                Err(e) => errors.push(format!("{e:#}")),
            }
        }
        if !errors.is_empty() && record.files.is_empty() {
            bail!("{}", errors.join("; "));
        }
        Ok(record)
    })
    .await??;
    let mut record = written;
    let mut cover_done = false;
    if let (true, Some((url, folder))) = (cover, plan.cover.clone()) {
        let bytes = http().get(&url).send().await?.error_for_status()?.bytes().await?;
        let ext = match imagesize::image_type(&bytes) {
            Ok(imagesize::ImageType::Png) => "png",
            Ok(imagesize::ImageType::Webp) => "webp",
            _ => "jpg",
        };
        let backups = dir.join(&undo_id);
        let mut moved = Vec::new();
        for e in std::fs::read_dir(&folder)?.filter_map(Result::ok) {
            let p = e.path();
            if p.file_stem().is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case("cover")) && p.is_file() {
                std::fs::create_dir_all(&backups)?;
                let to = backups.join(p.file_name().unwrap());
                std::fs::copy(&p, &to)?;
                std::fs::remove_file(&p)?;
                moved.push((p, to));
            }
        }
        let target = folder.join(format!("cover.{ext}"));
        std::fs::write(&target, &bytes)?;
        record.cover = Some((target, moved));
        cover_done = true;
    }
    let files = record.files.len();
    config::save(&dir.join(format!("{undo_id}.json")), &record)?;
    let rescan = if scan { rescan(core).await } else { Ok(()) };
    Ok(Applied { files, cover: cover_done, rescan, undo_id })
}

fn undo_records() -> Vec<UndoRecord> {
    let mut v: Vec<UndoRecord> = std::fs::read_dir(undo_dir())
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| config::load(&e.path()))
        .collect();
    v.sort_by(|a, b| b.when.cmp(&a.when));
    v
}

async fn undo(core: &Arc<Core>, id: &str) -> anyhow::Result<usize> {
    let path = undo_dir().join(format!("{id}.json"));
    let rec: UndoRecord = config::load(&path).ok_or_else(|| anyhow!("that change can't be undone any more"))?;
    let r = rec.clone();
    let n = tokio::task::spawn_blocking(move || -> anyhow::Result<usize> {
        let mut n = 0;
        for f in &r.files {
            write_tags(&f.path, &f.old)?;
            n += 1;
        }
        if let Some((written, moved)) = &r.cover {
            let _ = std::fs::remove_file(written);
            for (orig, backup) in moved {
                std::fs::copy(backup, orig)?;
            }
        }
        Ok(n)
    })
    .await??;
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(undo_dir().join(id));
    let _ = rescan(core).await;
    Ok(n)
}

// ---------- unattended fixing ----------

#[derive(Serialize)]
pub struct AutoResult {
    /// "fixed", "ok" (nothing to change) or "skipped" (needs a person to look).
    status: &'static str,
    files: usize,
    cover: bool,
    changes: usize,
    reason: Option<String>,
}

/// Look an album up and apply what the review dialog would tick by default, plus a better
/// cover, but only when the match is confident. Doesn't rescan: the caller does once at the end.
async fn auto_fix(core: &Arc<Core>, album_id: &str) -> anyhow::Result<AutoResult> {
    let p = propose(core, album_id, None).await?;
    let skip = |why: String| AutoResult { status: "skipped", files: 0, cover: false, changes: 0, reason: Some(why) };
    if p.release.is_none() {
        return Ok(skip(p.note.unwrap_or_else(|| "no confident MusicBrainz match".into())));
    }
    if !p.confident {
        return Ok(skip(p.note.unwrap_or_else(|| "not every song matched the release".into())));
    }
    let picked: Vec<String> = p.changes.iter().filter(|c| c.suggested).map(|c| c.id.clone()).collect();
    let cover = p.cover.is_some();
    if picked.is_empty() && !cover {
        return Ok(AutoResult { status: "ok", files: 0, cover: false, changes: 0, reason: None });
    }
    let n = picked.len();
    let r = apply(core, album_id, picked, cover, false).await?;
    Ok(AutoResult { status: "fixed", files: r.files, cover: r.cover, changes: n, reason: None })
}

// ---------- library check ----------

#[derive(Serialize, Clone, Debug)]
pub struct AlbumIssue {
    id: String,
    name: String,
    artist: String,
    year: Option<u64>,
    cover_art: Option<String>,
    issues: Vec<String>,
}

/// Albums whose server-side data looks incomplete: no genre, no year, no cover, or one album
/// split in two by inconsistent tags.
async fn all_albums(core: &Arc<Core>) -> anyhow::Result<Vec<Value>> {
    let api = core.api.read().clone().ok_or_else(|| anyhow!("not connected"))?;
    let mut all = Vec::new();
    for page in 0..200 {
        let r = api.get("getAlbumList2", &[("type".into(), "alphabeticalByName".into()), ("size".into(), "500".into()), ("offset".into(), (page * 500).to_string())]).await?;
        let list = r.pointer("/albumList2/album").and_then(Value::as_array).cloned().unwrap_or_default();
        let n = list.len();
        all.extend(list);
        if n < 500 {
            break;
        }
    }
    Ok(all)
}

async fn check_library(core: &Arc<Core>) -> anyhow::Result<Vec<AlbumIssue>> {
    let all = all_albums(core).await?;
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, a) in all.iter().enumerate() {
        by_name.entry(norm(a.get("name").and_then(Value::as_str).unwrap_or(""))).or_default().push(i);
    }
    let mut out = Vec::new();
    for (i, a) in all.iter().enumerate() {
        let mut issues = Vec::new();
        let genre = a.get("genre").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if genre.is_empty() || genre.eq_ignore_ascii_case("unknown") || genre.eq_ignore_ascii_case("other") {
            issues.push("No genre".to_string());
        }
        let year = a.get("year").and_then(Value::as_u64).filter(|y| *y > 0);
        if year.is_none() {
            issues.push("No year".into());
        }
        if a.get("coverArt").and_then(Value::as_str).is_none_or(str::is_empty) {
            issues.push("No cover".into());
        }
        let name = norm(a.get("name").and_then(Value::as_str).unwrap_or(""));
        let artist = a.get("artist").and_then(Value::as_str).unwrap_or("");
        if name.len() > 2 {
            let split = by_name[&name].iter().any(|&j| {
                j != i && {
                    let other = all[j].get("artist").and_then(Value::as_str).unwrap_or("");
                    let (x, y) = (norm(artist), norm(other));
                    x == y || x.contains(&y) && !y.is_empty() || y.contains(&x) && !x.is_empty()
                }
            });
            if split {
                issues.push("Split in two".into());
            }
        }
        if issues.is_empty() {
            continue;
        }
        out.push(AlbumIssue {
            id: a.get("id").and_then(Value::as_str).unwrap_or("").into(),
            name: a.get("name").and_then(Value::as_str).unwrap_or("").into(),
            artist: artist.into(),
            year,
            cover_art: a.get("coverArt").and_then(Value::as_str).map(String::from),
            issues,
        });
    }
    Ok(out)
}

// ---------- commands ----------

#[tauri::command]
pub fn metafix_settings() -> MetaSettings {
    settings()
}

#[tauri::command]
pub fn metafix_set_folder(folder: Option<String>) -> R<()> {
    let folder = folder.map(|f| f.trim().to_string()).filter(|f| !f.is_empty());
    if let Some(f) = &folder {
        if !Path::new(f).is_dir() {
            return Err(format!("{f} isn't a folder this computer can reach"));
        }
    }
    config::save(&settings_path(), &MetaSettings { folder }).map_err(err)
}

#[tauri::command]
pub async fn metafix_propose(core: S<'_>, album_id: String, release: Option<String>) -> R<Proposal> {
    propose(&core, &album_id, release).await.map_err(err)
}

#[tauri::command]
pub async fn metafix_apply(core: S<'_>, album_id: String, changes: Vec<String>, cover: bool) -> R<Applied> {
    apply(&core, &album_id, changes, cover, true).await.map_err(err)
}

#[tauri::command]
pub fn metafix_history() -> Vec<UndoRecord> {
    undo_records()
}

#[tauri::command]
pub async fn metafix_undo(core: S<'_>, id: String) -> R<usize> {
    undo(&core, &id).await.map_err(err)
}

#[tauri::command]
pub async fn metafix_auto(core: S<'_>, album_id: String) -> R<AutoResult> {
    auto_fix(&core, &album_id).await.map_err(err)
}

/// Every album on the server, for an unattended pass over the whole library.
#[tauri::command]
pub async fn metafix_albums(core: S<'_>) -> R<Vec<AlbumIssue>> {
    let all = all_albums(&core).await.map_err(err)?;
    Ok(all
        .iter()
        .map(|a| AlbumIssue {
            id: a.get("id").and_then(Value::as_str).unwrap_or("").into(),
            name: a.get("name").and_then(Value::as_str).unwrap_or("").into(),
            artist: a.get("artist").and_then(Value::as_str).unwrap_or("").into(),
            year: a.get("year").and_then(Value::as_u64).filter(|y| *y > 0),
            cover_art: a.get("coverArt").and_then(Value::as_str).map(String::from),
            issues: Vec::new(),
        })
        .collect())
}

#[tauri::command]
pub async fn metafix_check(core: S<'_>) -> R<Vec<AlbumIssue>> {
    check_library(&core).await.map_err(err)
}

#[tauri::command]
pub async fn server_rescan(core: S<'_>) -> R<()> {
    rescan(&core).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_server_paths_under_a_local_folder() {
        let root = std::env::temp_dir().join(format!("deckify-metafix-{}", std::process::id()));
        let album = root.join("Artist").join("Album");
        std::fs::create_dir_all(&album).unwrap();
        std::fs::write(album.join("01 Song.flac"), b"x").unwrap();
        assert_eq!(resolve(&root, "Artist/Album/01 Song.flac"), Some(album.join("01 Song.flac")));
        assert_eq!(resolve(&root, "/srv/music/Artist/Album/01 Song.flac"), Some(album.join("01 Song.flac")));
        assert_eq!(resolve(&root, "Other/01 Song.flac"), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Against the real library and MusicBrainz: DECKIFY_MUSIC=/path cargo test -- --ignored live_album
    #[test]
    #[ignore]
    fn live_album() {
        let root = PathBuf::from(std::env::var("DECKIFY_MUSIC").unwrap());
        let s = crate::config::load::<crate::subsonic::Session>(&crate::config::session_path()).unwrap();
        let api = crate::subsonic::Subsonic::new(s);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let name = std::env::var("DECKIFY_ALBUM").unwrap_or("Wasting Light".into());
            let r = api.get("search3", &[("query".into(), name.clone()), ("albumCount".into(), "1".into()), ("songCount".into(), "0".into()), ("artistCount".into(), "0".into())]).await.unwrap();
            let id = r.pointer("/searchResult3/album/0/id").and_then(Value::as_str).unwrap().to_string();
            let a = api.get("getAlbum", &[("id".into(), id)]).await.unwrap()["album"].clone();
            let songs = a["song"].as_array().unwrap().clone();
            let t = Instant::now();
            let files = locate(&root, a["name"].as_str().unwrap(), a["artist"].as_str().unwrap_or(""), &songs);
            eprintln!("located {}/{} in {:?}", files.iter().flatten().count(), files.len(), t.elapsed());
            for f in files.iter().take(3) {
                eprintln!("  {f:?}");
            }
            let c = search_releases(a["name"].as_str().unwrap(), a["artist"].as_str().unwrap_or(""), songs.len()).await.unwrap();
            for r in &c {
                eprintln!("  {:.0} {} · {} · {} · {} tracks · {}", r.score, r.title, r.artist, r.date, r.tracks, r.format);
            }
            let rel = fetch_release(&c[0].id).await.unwrap();
            eprintln!("first released {} genres {:?} album artist {}", rel.original_date, rel.genres, rel.album_artist);
            let first = files.iter().flatten().next().unwrap();
            eprintln!("tags {:?}", read_tags(first).unwrap());
            eprintln!("cover {:?} / folder {:?}", cover_url(&rel.info.id, &rel.group).await, first.parent().and_then(folder_art));
        });
    }

    /// Write and undo on a copy of a real file: DECKIFY_COPY=/tmp/x.flac cargo test -- --ignored copy_roundtrip
    #[test]
    #[ignore]
    fn copy_roundtrip() {
        let p = PathBuf::from(std::env::var("DECKIFY_COPY").unwrap());
        let before = read_tags(&p).unwrap();
        let old = write_tags(&p, &[("genre".into(), Some("Test Genre".into())), ("date".into(), Some("1999-01-02".into())), ("original_date".into(), Some("1999".into())), ("track".into(), Some("7".into())), ("mb_release".into(), Some("abc".into()))]).unwrap();
        let mid = read_tags(&p).unwrap();
        eprintln!("written: {mid:?}");
        assert_eq!(mid["genre"], "Test Genre");
        assert_eq!(mid["track"], "7");
        write_tags(&p, &old).unwrap();
        let after = read_tags(&p).unwrap();
        assert_eq!(before, after, "undo restores every field");
        assert!(lofty::read_from_path(&p).unwrap().properties().duration().as_secs() > 10);
    }

    #[test]
    fn genres_and_typography() {
        assert_eq!(title_case("alternative rock"), "Alternative Rock");
        assert_eq!(title_case("hip-hop"), "Hip Hop");
        assert_eq!(plain("Don\u{2019}t Stop \u{2026}"), "Don't Stop ...");
        assert!(similarity("Don't Stop Me Now", "Dont Stop Me Now") > 0.99);
        assert!(similarity("Bohemian Rhapsody", "Another One Bites the Dust") < 0.5);
    }

    #[test]
    fn writes_and_restores_tags() {
        // A minimal FLAC needs real stream info; use an ID3 tag on a dummy MP3-less file instead.
        let p = std::env::temp_dir().join(format!("deckify-metafix-{}.mp3", std::process::id()));
        // One silent MPEG-1 Layer III frame (128 kbps, 44.1 kHz), repeated.
        let mut frame = vec![0xFF, 0xFB, 0x90, 0x64];
        frame.resize(417, 0);
        std::fs::write(&p, frame.repeat(20)).unwrap();
        let old = write_tags(&p, &[("title".into(), Some("New".into())), ("track".into(), Some("3".into())), ("genre".into(), Some("Rock; Pop".into()))]).unwrap();
        let t = read_tags(&p).unwrap();
        assert_eq!(t.get("title").map(String::as_str), Some("New"));
        assert_eq!(t.get("track").map(String::as_str), Some("3"));
        assert_eq!(t.get("genre").map(String::as_str), Some("Rock; Pop"));
        write_tags(&p, &old).unwrap();
        let t = read_tags(&p).unwrap();
        assert!(t.get("title").is_none() && t.get("track").is_none());
        std::fs::remove_file(&p).unwrap();
    }
}
