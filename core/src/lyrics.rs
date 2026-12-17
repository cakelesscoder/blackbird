//! Lyrics: synced where possible. Sources, in order: a sidecar .lrc/.txt next
//! to a local file, the Navidrome server (OpenSubsonic `getLyricsBySongId`,
//! then classic `getLyrics`), then LRCLIB (lrclib.net, free, no key) if online
//! lookups are allowed. Results (including "nothing found") are cached on disk.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::player::{Core, Song};

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct Line {
    /// Start time in seconds (None for unsynced lyrics).
    pub t: Option<f64>,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Lyrics {
    pub source: String,
    pub synced: bool,
    pub instrumental: bool,
    pub lines: Vec<Line>,
    /// Unix seconds when looked up (for re-trying misses later).
    #[serde(default)]
    pub fetched: u64,
}

fn cache_dir() -> PathBuf {
    crate::config::data_dir().join("lyrics")
}

fn cache_path(id: &str) -> PathBuf {
    let safe: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    cache_dir().join(format!("{safe}.json"))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Parse LRC text. Handles several stamps per line, `[offset:]`, and drops metadata tags.
pub fn parse_lrc(text: &str) -> (Vec<Line>, bool) {
    let mut offset = 0.0;
    let mut out: Vec<Line> = Vec::new();
    let mut synced = false;
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(body) = rest.strip_prefix('[') {
            let Some(end) = body.find(']') else { break };
            let tag = &body[..end];
            rest = body[end + 1..].trim_start();
            if let Some(v) = tag.strip_prefix("offset:") {
                offset = v.trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
            } else if let Some(t) = parse_stamp(tag) {
                stamps.push(t);
            }
        }
        if stamps.is_empty() {
            if raw.trim_start().starts_with('[') {
                continue; // [ar:], [ti:] etc.
            }
            out.push(Line { t: None, text: rest.to_string() });
        } else {
            synced = true;
            for t in stamps {
                out.push(Line { t: Some(t), text: rest.to_string() });
            }
        }
    }
    if synced {
        out.retain(|l| l.t.is_some());
        for l in out.iter_mut() {
            l.t = l.t.map(|t| (t - offset).max(0.0));
        }
        out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    }
    trim_blank(&mut out);
    (out, synced)
}

fn parse_stamp(tag: &str) -> Option<f64> {
    let (m, s) = tag.split_once(':')?;
    let m: f64 = m.trim().parse().ok()?;
    let s: f64 = s.trim().replace(',', ".").parse().ok()?;
    (s < 60.0 + 1e-9).then_some(m * 60.0 + s)
}

fn trim_blank(lines: &mut Vec<Line>) {
    while lines.first().is_some_and(|l| l.text.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.text.trim().is_empty()) {
        lines.pop();
    }
}

fn plain(text: &str, source: &str) -> Option<Lyrics> {
    let (lines, synced) = parse_lrc(text);
    (!lines.is_empty()).then(|| Lyrics { source: source.into(), synced, instrumental: false, lines, fetched: now() })
}

pub async fn get(core: &Core, song: &Song, online: bool, refresh: bool) -> Lyrics {
    let path = cache_path(&song.id);
    if !refresh {
        if let Some(c) = crate::config::load::<Lyrics>(&path) {
            // Misses are re-tried after a week (or right away if online lookups were just enabled).
            let fresh_miss = c.lines.is_empty() && !c.instrumental && (now().saturating_sub(c.fetched) > 7 * 86400 || (online && c.source == "offline"));
            if !fresh_miss {
                return c;
            }
        }
    }
    let found = lookup(core, song, online).await;
    let result = found.unwrap_or_else(|| Lyrics { source: if online { "none".into() } else { "offline".into() }, fetched: now(), ..Default::default() });
    let _ = std::fs::create_dir_all(cache_dir());
    let _ = crate::config::save(&path, &result);
    result
}

async fn lookup(core: &Core, song: &Song, online: bool) -> Option<Lyrics> {
    // 1. Sidecar files for local tracks.
    if let Some(p) = core.local.path_of(&song.id) {
        for ext in ["lrc", "txt"] {
            if let Ok(t) = std::fs::read_to_string(p.with_extension(ext)) {
                if let Some(l) = plain(&t, "Local file") {
                    return Some(l);
                }
            }
        }
    }
    let artist = song.artist.clone().unwrap_or_default();
    // 2. The Navidrome server.
    let api = core.api.read().clone();
    if let Some(api) = api.filter(|_| !song.id.starts_with("lt-")) {
        if let Ok(r) = api.get("getLyricsBySongId", &[("id".into(), song.id.clone())]).await {
            let list = r.pointer("/lyricsList/structuredLyrics").and_then(Value::as_array).cloned().unwrap_or_default();
            let best = list.iter().find(|l| l["synced"].as_bool() == Some(true)).or(list.first());
            if let Some(l) = best {
                let synced = l["synced"].as_bool().unwrap_or(false);
                let offset = l["offset"].as_f64().unwrap_or(0.0) / 1000.0;
                let mut lines: Vec<Line> = l["line"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|x| Line {
                                t: synced.then(|| (x["start"].as_f64().unwrap_or(0.0) / 1000.0 - offset).max(0.0)),
                                text: x["value"].as_str().unwrap_or("").to_string(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                trim_blank(&mut lines);
                if !lines.is_empty() {
                    return Some(Lyrics { source: "Navidrome".into(), synced, instrumental: false, lines, fetched: now() });
                }
            }
        }
        if !artist.is_empty() {
            if let Ok(r) = api.get("getLyrics", &[("artist".into(), artist.clone()), ("title".into(), song.title.clone())]).await {
                if let Some(t) = r.pointer("/lyrics/value").and_then(Value::as_str) {
                    if let Some(l) = plain(t, "Navidrome") {
                        return Some(l);
                    }
                }
            }
        }
    }
    // 3. LRCLIB.
    if online && !artist.is_empty() && !song.title.is_empty() {
        return lrclib(song, &artist).await;
    }
    None
}

async fn lrclib(song: &Song, artist: &str) -> Option<Lyrics> {
    let http = reqwest::Client::builder()
        .user_agent(concat!("Blackbird/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(10))
        .build()
        .ok()?;
    let from = |v: &Value| -> Option<Lyrics> {
        if v["instrumental"].as_bool() == Some(true) {
            return Some(Lyrics { source: "LRCLIB".into(), instrumental: true, fetched: now(), ..Default::default() });
        }
        v["syncedLyrics"].as_str().and_then(|t| plain(t, "LRCLIB")).or_else(|| v["plainLyrics"].as_str().and_then(|t| plain(t, "LRCLIB")))
    };
    let mut q: Vec<(&str, String)> = vec![("track_name", song.title.clone()), ("artist_name", artist.to_string())];
    if let Some(a) = &song.album {
        q.push(("album_name", a.clone()));
    }
    if let Some(d) = song.duration {
        q.push(("duration", format!("{}", d.round() as i64)));
    }
    if let Ok(r) = http.get("https://lrclib.net/api/get").query(&q).send().await {
        if r.status().is_success() {
            if let Ok(v) = r.json::<Value>().await {
                if let Some(l) = from(&v) {
                    return Some(l);
                }
            }
        }
    }
    // Fuzzy fallback: search and take the closest duration.
    let r = http.get("https://lrclib.net/api/search").query(&[("track_name", song.title.as_str()), ("artist_name", artist)]).send().await.ok()?;
    let list: Vec<Value> = r.json().await.ok()?;
    let dur = song.duration.unwrap_or(0.0);
    let mut best: Vec<&Value> = list.iter().filter(|v| dur <= 0.0 || (v["duration"].as_f64().unwrap_or(0.0) - dur).abs() < 8.0).collect();
    best.sort_by_key(|v| (v["syncedLyrics"].is_null(), ((v["duration"].as_f64().unwrap_or(0.0) - dur).abs() * 10.0) as i64));
    best.into_iter().find_map(from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_parses_multi_stamps_and_offset() {
        let t = "[ti:Song]\n[offset:500]\n[00:01.00]Hello\n[00:05.50][00:20.00]Chorus\n\n[00:10,25]World\n";
        let (lines, synced) = parse_lrc(t);
        assert!(synced);
        let got: Vec<(f64, &str)> = lines.iter().map(|l| ((l.t.unwrap() * 100.0).round() / 100.0, l.text.as_str())).collect();
        assert_eq!(got, vec![(0.5, "Hello"), (5.0, "Chorus"), (9.75, "World"), (19.5, "Chorus")]);
    }

    #[test]
    fn plain_text_stays_unsynced() {
        let (lines, synced) = parse_lrc("\nOne\n\nTwo\n");
        assert!(!synced);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "One");
    }
}
