//! Songs, albums and artists as the interface keeps them: compact, cheap to clone (lists share
//! them through `Rc`), turned back into the backend's `Song` only when one is played or queued.

use std::rc::Rc;

use serde_json::{json, Map, Value};
use blackbird_core::player::Song;

pub type S = Rc<str>;

pub fn s(v: &Value, k: &str) -> S {
    match v.get(k) {
        Some(Value::String(x)) => Rc::from(x.as_str()),
        Some(Value::Number(n)) => Rc::from(n.to_string().as_str()),
        _ => Rc::from(""),
    }
}

pub fn n(v: &Value, k: &str) -> f64 {
    match v.get(k) {
        Some(Value::Number(x)) => x.as_f64().unwrap_or(0.0),
        Some(Value::String(x)) => x.parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

#[derive(Clone, Default, Debug)]
pub struct Track {
    pub id: S,
    pub title: S,
    pub artist: S,
    pub artist_id: S,
    pub album: S,
    pub album_id: S,
    pub album_artist: S,
    pub cover: S,
    pub genre: S,
    pub created: S,
    pub suffix: S,
    pub content_type: S,
    pub duration: f32,
    pub track: u16,
    pub disc: u16,
    pub year: u16,
    pub plays: u32,
    pub rating: u8,
    pub starred: bool,
    pub bpm: f32,
    pub bit_rate: u32,
    pub sampling_rate: u32,
    pub bit_depth: u8,
    pub size: u64,
    /// trackGain, trackPeak, albumGain, albumPeak (NaN: missing).
    pub rg: Option<[f32; 4]>,
    pub local: bool,
    /// Anything else the server sent that the backend might want (rare fields), as JSON text.
    pub rest: Option<Box<str>>,
}

pub type T = Rc<Track>;

const KNOWN: &[&str] = &[
    "id", "title", "artist", "artistId", "album", "albumId", "albumArtist", "coverArt", "genre", "created", "suffix",
    "contentType", "duration", "track", "discNumber", "year", "playCount", "userRating", "starred", "bpm", "bitRate",
    "samplingRate", "bitDepth", "size", "replayGain", "local",
    // Not needed by anyone (and big): dropped.
    "path", "parent", "isDir", "isVideo", "type", "mediaType", "genres", "artists", "albumArtists", "displayArtist",
    "displayAlbumArtist", "displayComposer", "contributors", "moods", "musicBrainzId", "sortName", "played", "channelCount",
    "comment", "explicitStatus", "bitDepthPlaceholder", "playCountPlaceholder", "isrc", "discTitle", "lyrics",
];

impl Track {
    pub fn from_value(v: &Value) -> Option<Track> {
        let id = v.get("id")?.as_str()?;
        let rg = v.get("replayGain").and_then(|r| {
            let f = |k: &str| r.get(k).and_then(Value::as_f64).map(|x| x as f32).unwrap_or(f32::NAN);
            let a = [f("trackGain"), f("trackPeak"), f("albumGain"), f("albumPeak")];
            a.iter().any(|x| !x.is_nan()).then_some(a)
        });
        let mut rest = Map::new();
        if let Some(o) = v.as_object() {
            for (k, x) in o {
                if !KNOWN.contains(&k.as_str()) && !x.is_null() {
                    rest.insert(k.clone(), x.clone());
                }
            }
        }
        Some(Track {
            id: Rc::from(id),
            title: s(v, "title"),
            artist: s(v, "artist"),
            artist_id: s(v, "artistId"),
            album: s(v, "album"),
            album_id: s(v, "albumId"),
            album_artist: s(v, "albumArtist"),
            cover: s(v, "coverArt"),
            genre: s(v, "genre"),
            created: s(v, "created"),
            suffix: s(v, "suffix"),
            content_type: s(v, "contentType"),
            duration: n(v, "duration") as f32,
            track: n(v, "track") as u16,
            disc: n(v, "discNumber") as u16,
            year: n(v, "year") as u16,
            plays: n(v, "playCount") as u32,
            rating: n(v, "userRating") as u8,
            starred: v.get("starred").is_some_and(|x| !x.is_null()),
            bpm: n(v, "bpm") as f32,
            bit_rate: n(v, "bitRate") as u32,
            sampling_rate: n(v, "samplingRate") as u32,
            bit_depth: n(v, "bitDepth") as u8,
            size: n(v, "size") as u64,
            rg,
            local: v.get("local").and_then(Value::as_bool).unwrap_or(false) || id.starts_with("lt-"),
            rest: (!rest.is_empty()).then(|| Value::Object(rest).to_string().into_boxed_str()),
        })
    }

    pub fn from_song(s: &Song) -> Track {
        Track::from_value(&serde_json::to_value(s).unwrap_or(Value::Null)).unwrap_or_default()
    }

    pub fn to_value(&self) -> Value {
        let mut o = match &self.rest {
            Some(r) => serde_json::from_str::<Map<String, Value>>(r).unwrap_or_default(),
            None => Map::new(),
        };
        let mut put = |k: &str, v: Value| {
            o.insert(k.to_string(), v);
        };
        put("id", json!(&*self.id));
        put("title", json!(&*self.title));
        let mut text = |k: &str, v: &S| {
            if !v.is_empty() {
                o.insert(k.to_string(), json!(&**v));
            }
        };
        text("artist", &self.artist);
        text("artistId", &self.artist_id);
        text("album", &self.album);
        text("albumId", &self.album_id);
        text("albumArtist", &self.album_artist);
        text("coverArt", &self.cover);
        text("genre", &self.genre);
        text("created", &self.created);
        text("suffix", &self.suffix);
        text("contentType", &self.content_type);
        let mut num = |k: &str, v: f64| {
            if v != 0.0 {
                o.insert(k.to_string(), json!(v));
            }
        };
        num("duration", self.duration as f64);
        num("track", self.track as f64);
        num("discNumber", self.disc as f64);
        num("year", self.year as f64);
        num("playCount", self.plays as f64);
        num("userRating", self.rating as f64);
        num("bpm", self.bpm as f64);
        num("bitRate", self.bit_rate as f64);
        num("samplingRate", self.sampling_rate as f64);
        num("bitDepth", self.bit_depth as f64);
        num("size", self.size as f64);
        if self.starred {
            o.insert("starred".into(), json!("1"));
        }
        if self.local {
            o.insert("local".into(), json!(true));
        }
        if let Some(rg) = self.rg {
            let mut r = Map::new();
            for (k, v) in ["trackGain", "trackPeak", "albumGain", "albumPeak"].iter().zip(rg) {
                if !v.is_nan() {
                    r.insert(k.to_string(), json!(v));
                }
            }
            o.insert("replayGain".into(), Value::Object(r));
        }
        // Integers should look like integers.
        for k in ["track", "discNumber", "year", "playCount", "userRating", "bitRate", "samplingRate", "bitDepth", "size"] {
            if let Some(x) = o.get(k).and_then(Value::as_f64) {
                o.insert(k.to_string(), json!(x as i64));
            }
        }
        Value::Object(o)
    }

    pub fn to_song(&self) -> Song {
        serde_json::from_value(self.to_value()).unwrap_or_else(|_| Song {
            id: self.id.to_string(),
            title: self.title.to_string(),
            artist: None,
            album: None,
            duration: None,
            suffix: None,
            extra: Map::new(),
        })
    }
}

pub fn songs(list: &[T]) -> Vec<Song> {
    list.iter().map(|t| t.to_song()).collect()
}

pub fn tracks_of(v: Option<&Value>) -> Vec<T> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Track::from_value).map(Rc::new).collect()).unwrap_or_default()
}

pub fn is_local(id: &str) -> bool {
    id.starts_with("lt-") || id.starts_with("la-") || id.starts_with("lr-")
}

// ---------------- formatting ----------------

pub fn fmt_time(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "0:00".into();
    }
    let s = secs.floor() as u64;
    let (h, m, ss) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{ss:02}")
    } else {
        format!("{m}:{ss:02}")
    }
}

pub fn fmt_duration(secs: f64) -> String {
    if secs <= 0.0 {
        return String::new();
    }
    let h = (secs / 3600.0).floor() as u64;
    let m = ((secs % 3600.0) / 60.0).round() as u64;
    if h > 0 {
        format!("{h} hr {m} min")
    } else {
        format!("{m} min")
    }
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Thousands separators: 12,345.
pub fn grouped(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// ---------------- keys (lib/music.ts) ----------------

pub fn camelot_num(tonic: u8, minor: bool) -> u8 {
    let p = if minor { (tonic + 3) % 12 } else { tonic } as i32;
    ((((7 * p) % 12) + 7) % 12 + 1) as u8
}

pub fn camelot(tonic: u8, minor: bool) -> String {
    format!("{}{}", camelot_num(tonic, minor), if minor { "A" } else { "B" })
}

const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

pub fn key_name(tonic: u8, minor: bool) -> String {
    format!("{}{}", NAMES[tonic as usize % 12], if minor { "m" } else { "" })
}

/// 0 nothing to compare, 1 good, 2 same key, 3 clash.
pub fn key_fit(a: (u8, bool), b: Option<(u8, bool)>) -> i32 {
    let Some(b) = b else { return 0 };
    let (na, nb) = (camelot_num(a.0, a.1) as i32, camelot_num(b.0, b.1) as i32);
    if na == nb && a.1 == b.1 {
        return 2;
    }
    if na == nb {
        return 1;
    }
    let step = ((na - nb + 12) % 12).min((nb - na + 12) % 12);
    if step == 1 && a.1 == b.1 {
        1
    } else {
        3
    }
}

const WHEEL_HUE: [f32; 13] = [0.0, 168.0, 135.0, 95.0, 58.0, 36.0, 16.0, 350.0, 322.0, 290.0, 258.0, 225.0, 192.0];

pub fn hsl(h: f32, s: f32, l: f32) -> slint::Color {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = (h % 360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let f = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    slint::Color::from_rgb_u8(f(r), f(g), f(b))
}

pub fn key_color(tonic: u8, minor: bool) -> slint::Color {
    let n = camelot_num(tonic, minor) as usize;
    let h = WHEEL_HUE[((n - 1) % 12) + 1];
    if minor {
        hsl(h, 0.70, 0.58)
    } else {
        hsl(h, 0.78, 0.68)
    }
}

/// Relative tempo gap, allowing half / double time.
pub fn bpm_distance(a: f64, b: f64) -> f64 {
    [1.0, 0.5, 2.0].iter().map(|m| ((a * m) / b).ln().abs()).fold(f64::MAX, f64::min)
}

/// Artist initials and a colour from the name (ArtistInitials).
pub fn initials(name: &str) -> (String, slint::Color) {
    let base = name.trim();
    let base = base.strip_prefix("The ").or_else(|| base.strip_prefix("the ")).unwrap_or(base);
    let init: String = base.split_whitespace().take(2).filter_map(|w| w.chars().next()).flat_map(char::to_uppercase).collect();
    let hue = name.chars().fold(7u32, |h, c| (h.wrapping_mul(31).wrapping_add(c as u32)) % 360);
    (if init.is_empty() { "?".into() } else { init }, hsl(hue as f32, 0.35, 0.30))
}
