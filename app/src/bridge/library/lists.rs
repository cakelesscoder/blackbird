//! The track lists and card lists every page shows, kept here by name ("songs", "detail",
//! "albums", …). Views ask for the rows they draw; nothing big is copied into Slint.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use slint::{ComponentHandle, SharedString};

use blackbird_core::commands as cmd;

use super::model::{camelot, fmt_time, initials, is_local, key_color, key_fit, key_name, Track, T};
use crate::bridge::shell::{self, app, bump, cover, DragLoad};
use crate::{CardData, Lib, Nav, TrackRow};

// ---------------------------------------------------------------- track lists

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Col {
    Num,
    Title,
    Artist,
    Album,
    Genre,
    Bpm,
    Key,
    Time,
    Rating,
}

impl Col {
    fn parse(s: &str) -> Option<Col> {
        Some(match s {
            "num" => Col::Num,
            "title" => Col::Title,
            "artist" => Col::Artist,
            "album" => Col::Album,
            "genre" => Col::Genre,
            "bpm" => Col::Bpm,
            "key" => Col::Key,
            "time" => Col::Time,
            "rating" => Col::Rating,
            _ => return None,
        })
    }
    fn name(self) -> &'static str {
        match self {
            Col::Num => "num",
            Col::Title => "title",
            Col::Artist => "artist",
            Col::Album => "album",
            Col::Genre => "genre",
            Col::Bpm => "bpm",
            Col::Key => "key",
            Col::Time => "time",
            Col::Rating => "rating",
        }
    }
}

#[derive(Clone, Copy)]
enum Row {
    Disc(u16),
    Song(u32),
}

#[derive(Default)]
pub struct TList {
    pub all: Vec<T>,
    /// The page's own order (filters, sort menus): indices into `all`.
    base: Vec<u32>,
    /// What's shown: `base`, re-sorted when a column header is clicked.
    view: Vec<u32>,
    rows: Vec<Row>,
    sort: Option<(Col, i8)>,
    sel: BTreeSet<u32>,
    anchor: Option<u32>,
    pub discs: bool,
    pub numbered_track: bool,
    /// Rows of this server playlist ("Remove from this playlist").
    pub playlist: Option<String>,
}

#[derive(Default, Clone, Copy)]
pub struct Opts {
    pub discs: bool,
    pub numbered_track: bool,
}

thread_local! {
    static LISTS: RefCell<HashMap<String, TList>> = RefCell::new(HashMap::new());
    static INFO: RefCell<HashMap<Rc<str>, Option<(Option<f64>, Option<(u8, bool)>)>>> = RefCell::new(HashMap::new());
    static INFO_WANT: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static GENRE_KEYS: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

/// Put `tracks` in list `name` (resets its sort and selection).
pub fn set_tracks(name: &str, tracks: Vec<T>, o: Opts) {
    LISTS.with(|l| {
        let mut l = l.borrow_mut();
        let base: Vec<u32> = (0..tracks.len() as u32).collect();
        let mut t = TList { all: tracks, base, discs: o.discs, numbered_track: o.numbered_track, ..Default::default() };
        t.rebuild();
        l.insert(name.to_string(), t);
    });
    bump();
}

/// The page re-ordered or filtered: show `order` (indices into the list's tracks).
pub fn set_order(name: &str, order: Vec<u32>) {
    LISTS.with(|l| {
        if let Some(t) = l.borrow_mut().get_mut(name) {
            t.base = order;
            t.sel.clear();
            t.anchor = None;
            t.rebuild();
        }
    });
    bump();
}

pub fn set_playlist(name: &str, id: Option<String>) {
    LISTS.with(|l| {
        if let Some(t) = l.borrow_mut().get_mut(name) {
            t.playlist = id;
        }
    });
}

pub fn drop_list(name: &str) {
    LISTS.with(|l| l.borrow_mut().remove(name));
}

pub fn rows(name: &str) -> usize {
    LISTS.with(|l| l.borrow().get(name).map(|t| t.rows.len()).unwrap_or(0))
}

/// The tracks shown, in the order shown.
pub fn shown(name: &str) -> Vec<T> {
    LISTS.with(|l| l.borrow().get(name).map(|t| t.view.iter().map(|&i| t.all[i as usize].clone()).collect()).unwrap_or_default())
}

pub fn all(name: &str) -> Vec<T> {
    LISTS.with(|l| l.borrow().get(name).map(|t| t.all.clone()).unwrap_or_default())
}

pub fn with_list<R>(name: &str, f: impl FnOnce(&mut TList) -> R) -> Option<R> {
    LISTS.with(|l| l.borrow_mut().get_mut(name).map(f))
}

impl TList {
    fn rebuild(&mut self) {
        self.view = self.base.clone();
        if let Some((col, dir)) = self.sort {
            let all = &self.all;
            let needs_genre = col == Col::Genre;
            if needs_genre {
                let names: Vec<String> = {
                    let mut v: Vec<String> = all.iter().filter(|t| !t.genre.is_empty()).map(|t| t.genre.to_string()).collect();
                    v.sort();
                    v.dedup();
                    v.into_iter().filter(|g| !GENRE_KEYS.with(|k| k.borrow().contains_key(g))).collect()
                };
                if !names.is_empty() {
                    let info = cmd::genre_info(names.clone());
                    GENRE_KEYS.with(|k| {
                        let mut k = k.borrow_mut();
                        for g in names {
                            let key = info.get(&g).map(|x| x.0.clone()).unwrap_or_else(|| format!("~{}", g.to_lowercase()));
                            k.insert(g, key);
                        }
                    });
                }
            }
            let (now_key, ratings) = {
                let a = app();
                let st = a.st.borrow();
                (st.now_key, st.ratings.clone())
            };
            let bpm_of = |t: &Track| info_of(&t.id).and_then(|i| i.0).or((t.bpm > 0.0).then_some(t.bpm as f64));
            let key_rank = |t: &Track| -> Option<i32> {
                let (tonic, minor) = info_of(&t.id).and_then(|i| i.1)?;
                let fit = match key_fit((tonic, minor), now_key) {
                    2 => 0,
                    1 => 1,
                    3 => 2,
                    _ => 0,
                };
                Some(fit * 1000 + super::model::camelot_num(tonic, minor) as i32 * 2 + if minor { 0 } else { 1 })
            };
            let lc = |s: &str| s.to_lowercase();
            let rating = |t: &Track| ratings.get(&*t.id).copied().unwrap_or(t.rating);
            let gk = |t: &Track| -> Option<String> {
                if t.genre.is_empty() {
                    return None;
                }
                Some(GENRE_KEYS.with(|k| k.borrow().get(&*t.genre).cloned()).unwrap_or_else(|| format!("~{}", t.genre.to_lowercase())))
            };
            let d = dir as i32;
            self.view.sort_by(|&i, &j| {
                let (a, b) = (&*all[i as usize], &*all[j as usize]);
                let o = match col {
                    Col::Num => (a.disc.max(1), a.track).cmp(&(b.disc.max(1), b.track)).then(i.cmp(&j)),
                    Col::Title => lc(&a.title).cmp(&lc(&b.title)),
                    Col::Artist => lc(&a.artist).cmp(&lc(&b.artist)).then_with(|| lc(&a.album).cmp(&lc(&b.album))).then(a.track.cmp(&b.track)),
                    Col::Album => lc(&a.album).cmp(&lc(&b.album)).then(a.disc.cmp(&b.disc)).then(a.track.cmp(&b.track)),
                    Col::Time => a.duration.partial_cmp(&b.duration).unwrap_or(Ordering::Equal),
                    Col::Rating => rating(a).cmp(&rating(b)),
                    // Unknowns always last, whichever way round.
                    Col::Bpm | Col::Key | Col::Genre => {
                        let o = match col {
                            Col::Bpm => match (bpm_of(a), bpm_of(b)) {
                                (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
                                (None, None) => Ordering::Equal,
                                (None, _) => return Ordering::Greater,
                                (_, None) => return Ordering::Less,
                            },
                            Col::Key => match (key_rank(a), key_rank(b)) {
                                (Some(x), Some(y)) => x.cmp(&y),
                                (None, None) => Ordering::Equal,
                                (None, _) => return Ordering::Greater,
                                (_, None) => return Ordering::Less,
                            },
                            _ => match (gk(a), gk(b)) {
                                (Some(x), Some(y)) => x.cmp(&y).then_with(|| lc(&a.genre).cmp(&lc(&b.genre))),
                                (None, None) => Ordering::Equal,
                                (None, _) => return Ordering::Greater,
                                (_, None) => return Ordering::Less,
                            },
                        };
                        let o = if d < 0 { o.reverse() } else { o };
                        return o
                            .then_with(|| lc(&a.artist).cmp(&lc(&b.artist)))
                            .then_with(|| lc(&a.album).cmp(&lc(&b.album)))
                            .then(a.track.cmp(&b.track))
                            .then(i.cmp(&j));
                    }
                };
                let o = if d < 0 { o.reverse() } else { o };
                o.then(i.cmp(&j))
            });
        }
        // Disc headings for albums with several discs (in their own order).
        self.rows.clear();
        let multi = self.discs && self.sort.is_none() && {
            let mut ds: Vec<u16> = self.view.iter().map(|&i| self.all[i as usize].disc.max(1)).collect();
            ds.dedup();
            ds.len() > 1
        };
        let mut last = None;
        for (p, &i) in self.view.iter().enumerate() {
            let disc = self.all[i as usize].disc.max(1);
            if multi && last != Some(disc) {
                last = Some(disc);
                self.rows.push(Row::Disc(disc));
            }
            self.rows.push(Row::Song(p as u32));
        }
    }

    fn pos_of_row(&self, row: usize) -> Option<u32> {
        match self.rows.get(row)? {
            Row::Song(p) => Some(*p),
            Row::Disc(_) => None,
        }
    }

    fn track_at(&self, pos: u32) -> Option<&T> {
        self.view.get(pos as usize).and_then(|&i| self.all.get(i as usize))
    }

    fn picked(&self, pos: u32) -> Vec<u32> {
        if self.sel.contains(&pos) {
            self.sel.iter().copied().collect()
        } else {
            vec![pos]
        }
    }
}

// ---------------------------------------------------------------- BPM / key for DJ columns

fn info_of(id: &str) -> Option<(Option<f64>, Option<(u8, bool)>)> {
    INFO.with(|i| i.borrow().get(id).copied().flatten())
}

/// What's known about `id` (asks the backend for unknown ones, a moment later).
fn info_or_ask(id: &Rc<str>) -> Option<(Option<f64>, Option<(u8, bool)>)> {
    let known = INFO.with(|i| i.borrow().get(id).copied());
    match known {
        Some(v) => v,
        None => {
            INFO.with(|i| i.borrow_mut().insert(id.clone(), None));
            let first = INFO_WANT.with(|w| {
                let mut w = w.borrow_mut();
                w.push(id.to_string());
                w.len() == 1
            });
            if first {
                shell::later(30, fetch_info);
            }
            None
        }
    }
}

fn fetch_info() {
    let ids = INFO_WANT.with(|w| std::mem::take(&mut *w.borrow_mut()));
    if ids.is_empty() {
        return;
    }
    let core = app().core().clone();
    shell::blocking(move || cmd::track_info(&core, ids), |r| {
        INFO.with(|i| {
            let mut i = i.borrow_mut();
            for (id, v) in r {
                let v = serde_json::to_value(&v).ok();
                let bpm = v.as_ref().and_then(|v| v.get("bpm")).and_then(|b| b.as_f64());
                let key = v.as_ref().and_then(|v| v.get("key")).and_then(|k| k.as_array()).and_then(|a| Some((a.first()?.as_u64()? as u8, a.get(1)?.as_bool()?)));
                i.insert(Rc::from(id.as_str()), Some((bpm, key)));
            }
        });
        bump();
    });
}

/// New analysis results: ask again.
pub fn forget_info() {
    INFO.with(|i| i.borrow_mut().clear());
    bump();
}

// ---------------------------------------------------------------- rows

/// Ends the key chip's tip: what clicking it does (the shell's key wheel).
const KEY_TIP_TAIL: &str = ". Click for the key wheel.";

fn track_row(name: &str, row: usize) -> TrackRow {
    let a = app();
    let st = a.st.borrow();
    LISTS.with(|l| {
        let l = l.borrow();
        let Some(t) = l.get(name) else { return TrackRow::default() };
        match t.rows.get(row) {
            None => TrackRow::default(),
            Some(Row::Disc(n)) => TrackRow { disc: true, num: format!("Disc {n}").into(), ..Default::default() },
            Some(&Row::Song(p)) => {
                let Some(s) = t.track_at(p) else { return TrackRow::default() };
                let downloaded = st.downloaded.contains(&*s.id);
                let mut r = TrackRow {
                    num: if t.numbered_track { if s.track > 0 { s.track.to_string() } else { String::new() } } else { (p + 1).to_string() }.into(),
                    title: s.title.to_string().into(),
                    artist: s.artist.to_string().into(),
                    artist_id: s.artist_id.to_string().into(),
                    album: s.album.to_string().into(),
                    album_id: s.album_id.to_string().into(),
                    genre: s.genre.to_string().into(),
                    rating: st.ratings.get(&*s.id).copied().unwrap_or(s.rating) as i32,
                    can_rate: !s.local && !is_local(&s.id),
                    downloaded,
                    dur: fmt_time(s.duration as f64).into(),
                    quality: quality(s).into(),
                    selected: t.sel.contains(&p),
                    playing: st.playing.as_deref() == Some(&*s.id),
                    unavailable: st.offline && !downloaded && !s.local,
                    ..Default::default()
                };
                if st.dj {
                    let info = info_or_ask(&s.id);
                    let known = info.and_then(|i| i.0);
                    let tag = (s.bpm > 0.0).then_some(s.bpm as f64);
                    if let Some(b) = known.or(tag) {
                        r.bpm = if known.is_some() { if b.fract().abs() > 0.05 { format!("{b:.1}") } else { format!("{}", b.round()) } } else { format!("{}", b.round()) }.into();
                        r.bpm_tagged = known.is_none();
                        r.bpm_tip = if known.is_some() { "Detected BPM" } else { "BPM from the file's tags (not analysed yet)" }.into();
                        if st.now_bpm > 0.0 {
                            let x = (b / st.now_bpm).ln().abs();
                            r.bpm_near = x.min((x - std::f64::consts::LN_2).abs()) < 0.03;
                        }
                    }
                    if let Some((tonic, minor)) = info.and_then(|i| i.1) {
                        r.key = camelot(tonic, minor).into();
                        r.key_color = key_color(tonic, minor);
                        r.key_fit = key_fit((tonic, minor), st.now_key);
                        // KeyChip's title: the key, and how it sits with what's playing.
                        let fit = match r.key_fit {
                            2 => " · same key as what's playing",
                            1 => " · mixes well with what's playing",
                            3 => " · clashes with what's playing",
                            _ => "",
                        };
                        r.key_tip = format!("{} ({}){fit}{}", key_name(tonic, minor), camelot(tonic, minor), KEY_TIP_TAIL).into();
                    }
                }
                r
            }
        }
    })
}

/// One track's file quality for its row: "24/192" (bit depth / kHz) for lossless files,
/// "MP3 320" for lossy ones, "" when the server doesn't say.
fn quality(s: &super::model::Track) -> String {
    let f = s.suffix.to_lowercase();
    let lossless = matches!(f.as_str(), "flac" | "alac" | "wav" | "aiff" | "aif" | "ape" | "wv" | "dsf" | "dff" | "tta" | "shn") || (f == "m4a" && s.bit_depth > 0);
    let r = s.sampling_rate;
    let khz = if r % 1000 != 0 { format!("{:.1}", r as f64 / 1000.0) } else { (r / 1000).to_string() };
    match (lossless, s.bit_depth, r) {
        (true, d, r) if d > 0 && r > 0 => format!("{d}/{khz}"),
        (true, _, r) if r > 0 => format!("{khz} kHz"),
        (false, _, _) if s.bit_rate > 0 => format!("{} {}", f.to_uppercase(), s.bit_rate),
        _ => f.to_uppercase(),
    }
}

fn sort_state(name: &str) -> SharedString {
    LISTS.with(|l| l.borrow().get(name).and_then(|t| t.sort).map(|(c, d)| format!("{}:{}", c.name(), d)).unwrap_or_default().into())
}

fn sort_by(name: &str, col: &str) {
    let Some(col) = Col::parse(col) else { return };
    with_list(name, |t| {
        t.sort = match t.sort {
            Some((c, 1)) if c == col => Some((col, -1)),
            Some((c, -1)) if c == col => None,
            _ => Some((col, 1)),
        };
        t.sel.clear();
        t.anchor = None;
        t.rebuild();
    });
    bump();
}

fn click(name: &str, row: usize, ctrl: bool, shift: bool) {
    with_list(name, |t| {
        let Some(p) = t.pos_of_row(row) else { return };
        let mut next = if ctrl { t.sel.clone() } else { BTreeSet::new() };
        if shift && t.anchor.is_some() {
            let a = t.anchor.unwrap();
            for k in a.min(p)..=a.max(p) {
                next.insert(k);
            }
        } else if ctrl && t.sel.contains(&p) {
            next.remove(&p);
        } else {
            next.insert(p);
            t.anchor = Some(p);
        }
        t.sel = next;
    });
    // Other lists lose their selection (one selection at a time, like the old app's focus).
    LISTS.with(|l| {
        for (k, t) in l.borrow_mut().iter_mut() {
            if k != name {
                t.sel.clear();
            }
        }
    });
    bump();
}

/// Escape: clear selections. True if there was one.
pub fn select_none() -> bool {
    let had = LISTS.with(|l| {
        let mut any = false;
        for t in l.borrow_mut().values_mut() {
            any |= !t.sel.is_empty();
            t.sel.clear();
        }
        any
    });
    if had {
        bump();
    }
    had
}

/// Double-click / play button: play the list from this row. Long lists send the row and the
/// next thousand (the queue doesn't need the whole library).
pub fn play_from(name: &str, row: usize) {
    let picked = LISTS.with(|l| {
        let l = l.borrow();
        let t = l.get(name)?;
        let p = t.pos_of_row(row)? as usize;
        let n = t.view.len();
        let (from, to) = if n > 1000 { (p, (p + 1000).min(n)) } else { (0, n) };
        let songs: Vec<_> = t.view[from..to].iter().map(|&i| t.all[i as usize].to_song()).collect();
        Some((songs, p - from))
    });
    if let Some((songs, i)) = picked {
        cmd::play_queue(app().core(), songs, i, None);
    }
}

fn drag(name: &str, row: usize) {
    let songs = LISTS.with(|l| {
        let l = l.borrow();
        let t = l.get(name)?;
        let p = t.pos_of_row(row)?;
        Some(t.picked(p).into_iter().filter_map(|q| t.track_at(q).cloned()).collect::<Vec<_>>())
    });
    if let Some(s) = songs {
        shell::begin_drag(DragLoad::Songs(s));
    }
}

fn menu(name: &str, row: usize, x: f32, y: f32) {
    let target = LISTS.with(|l| {
        let mut l = l.borrow_mut();
        let t = l.get_mut(name)?;
        let p = t.pos_of_row(row)?;
        if !t.sel.contains(&p) {
            t.sel = BTreeSet::from([p]);
            t.anchor = Some(p);
        }
        let picked = t.picked(p);
        let songs: Vec<T> = picked.iter().filter_map(|&q| t.track_at(q).cloned()).collect();
        let in_playlist = t.playlist.clone().map(|id| {
            let mut ix: Vec<usize> = picked.iter().filter_map(|&q| t.view.get(q as usize).map(|&i| i as usize)).collect();
            ix.sort();
            (id, ix)
        });
        Some(super::menu::Target { songs, in_playlist, ..Default::default() })
    });
    bump();
    if let Some(t) = target {
        super::menu::open(x, y, t);
    }
}

fn rate(name: &str, row: usize, n: i32) {
    let id = LISTS.with(|l| {
        let l = l.borrow();
        let t = l.get(name)?;
        t.track_at(t.pos_of_row(row)?).map(|s| s.id.to_string())
    });
    if let Some(id) = id {
        super::rate(&id, n.clamp(0, 5) as u8);
    }
}

// ---------------------------------------------------------------- cards

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Kind {
    #[default]
    Album,
    Artist,
    Playlist,
}

#[derive(Clone, Default, Debug)]
pub struct Card {
    pub kind: Kind,
    pub id: String,
    pub title: String,
    pub sub: String,
    pub sub_id: String,
    pub extra: String,
    pub cover: String,
    pub starred: bool,
}

impl Card {
    pub fn album(v: &serde_json::Value) -> Option<Card> {
        let id = v.get("id")?.as_str()?.to_string();
        let year = v.get("year").and_then(|y| y.as_u64()).unwrap_or(0) as u16;
        Some(Card {
            kind: Kind::Album,
            id,
            title: v.get("name").or(v.get("title")).or(v.get("album")).and_then(|x| x.as_str()).unwrap_or("").to_string(),
            sub: v.get("artist").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            sub_id: v.get("artistId").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            extra: if year > 0 { format!(" · {year}") } else { String::new() },
            cover: v.get("coverArt").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            starred: v.get("starred").is_some_and(|x| !x.is_null()),
        })
    }
    pub fn artist(v: &serde_json::Value) -> Option<Card> {
        let n = v.get("albumCount").and_then(|x| x.as_u64());
        Some(Card {
            kind: Kind::Artist,
            id: v.get("id")?.as_str()?.to_string(),
            title: v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            sub: n.map(|n| format!("{n} album{}", if n == 1 { "" } else { "s" })).unwrap_or_default(),
            cover: v.get("coverArt").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            ..Default::default()
        })
    }
    pub fn playlist(v: &serde_json::Value) -> Option<Card> {
        let n = v.get("songCount").and_then(|x| x.as_u64()).unwrap_or(0);
        Some(Card {
            kind: Kind::Playlist,
            id: v.get("id")?.as_str()?.to_string(),
            title: v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            sub: format!("{n} tracks"),
            cover: v.get("coverArt").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            ..Default::default()
        })
    }
}

thread_local! {
    static CARDS: RefCell<HashMap<String, Vec<Card>>> = RefCell::new(HashMap::new());
}

pub fn set_cards(name: &str, cards: Vec<Card>) {
    CARDS.with(|c| c.borrow_mut().insert(name.to_string(), cards));
    bump();
}

pub fn push_cards(name: &str, more: Vec<Card>) {
    CARDS.with(|c| c.borrow_mut().entry(name.to_string()).or_default().extend(more));
    bump();
}

pub fn cards_len(name: &str) -> usize {
    CARDS.with(|c| c.borrow().get(name).map(Vec::len).unwrap_or(0))
}

pub fn card_at(name: &str, i: usize) -> Option<Card> {
    CARDS.with(|c| c.borrow().get(name).and_then(|v| v.get(i).cloned()))
}

pub fn card_data(c: &Card, px: i32) -> CardData {
    let mut d = CardData {
        id: c.id.as_str().into(),
        title: c.title.as_str().into(),
        sub: c.sub.as_str().into(),
        sub_id: c.sub_id.as_str().into(),
        extra: c.extra.as_str().into(),
        round: c.kind == Kind::Artist,
        ..Default::default()
    };
    if let Some(img) = cover(&c.cover, px) {
        d.cover = img;
        d.has_cover = true;
    } else if c.kind == Kind::Artist && c.cover.is_empty() {
        let (i, hue) = initials(&c.title);
        d.initials = i.into();
        d.hue = hue;
    }
    d
}

fn card_open(c: &Card) {
    let ui = app().ui();
    let route = match c.kind {
        Kind::Album => "album",
        Kind::Artist => "artist",
        Kind::Playlist => "playlist",
    };
    ui.global::<Nav>().invoke_navigate_to(route.into(), c.id.as_str().into());
}

pub fn card_play(c: &Card) {
    match c.kind {
        Kind::Album => super::fetch::album(&c.id, |r| match r {
            Ok((_, songs)) => cmd::play_queue(app().core(), super::model::songs(&songs), 0, None),
            Err(e) => shell::toast(e),
        }),
        Kind::Playlist => super::fetch::playlist(&c.id, |r| match r {
            Ok((_, songs)) => cmd::play_queue(app().core(), super::model::songs(&songs), 0, None),
            Err(e) => shell::toast(e),
        }),
        Kind::Artist => super::fetch::artist_songs(&c.id, |r| match r {
            Ok(songs) if !songs.is_empty() => super::play_shuffled(songs, None),
            Ok(_) => shell::toast("Nothing to play here"),
            Err(e) => shell::toast(e),
        }),
    }
}

pub fn card_menu(c: &Card, x: f32, y: f32) {
    use super::menu::{AlbumRef, Target};
    let t = match c.kind {
        Kind::Album => Target { album: Some(AlbumRef { id: c.id.clone(), name: c.title.clone(), artist_id: c.sub_id.clone(), starred: c.starred, cover: c.cover.clone() }), ..Default::default() },
        Kind::Artist => Target { artist: Some((c.id.clone(), c.title.clone())), ..Default::default() },
        Kind::Playlist => Target { playlist: Some((c.id.clone(), c.title.clone())), ..Default::default() },
    };
    super::menu::open(x, y, t);
}

// ---------------------------------------------------------------- install

pub fn install(lib: &Lib) {
    lib.on_track_row(|name, row, _| track_row(&name, row.max(0) as usize));
    lib.on_sort_state(|name, _| sort_state(&name));
    lib.on_sort(|name, col| sort_by(&name, &col));
    lib.on_track_click(|name, row, ctrl, shift| {
        click(&name, row as usize, ctrl, shift);
        app().ui().global::<crate::KeyFocus>().invoke_release();
    });
    lib.on_track_play(|name, row| play_from(&name, row as usize));
    lib.on_track_menu(|name, row, x, y| menu(&name, row as usize, x, y));
    lib.on_track_drag(|name, row| drag(&name, row as usize));
    lib.on_track_rate(|name, row, n| rate(&name, row as usize, n));
    lib.on_select_none(|name| {
        with_list(&name, |t| t.sel.clear());
        bump();
    });
    lib.on_card(|name, i, px, _| card_at(&name, i.max(0) as usize).map(|c| card_data(&c, px)).unwrap_or_default());
    lib.on_card_open(|name, i| {
        if let Some(c) = card_at(&name, i as usize) {
            card_open(&c);
        }
    });
    lib.on_card_play(|name, i| {
        if let Some(c) = card_at(&name, i as usize) {
            card_play(&c);
        }
    });
    lib.on_card_menu(|name, i, x, y| {
        if let Some(c) = card_at(&name, i as usize) {
            card_menu(&c, x, y);
        }
    });
    lib.on_card_sub(|name, i| {
        if let Some(c) = card_at(&name, i as usize) {
            if !c.sub_id.is_empty() {
                app().ui().global::<Nav>().invoke_navigate_to("artist".into(), c.sub_id.as_str().into());
            }
        }
    });
    lib.on_open_artist(|id| {
        if !id.is_empty() {
            app().ui().global::<Nav>().invoke_navigate_to("artist".into(), id);
        }
    });
    lib.on_open_album(|id| {
        if !id.is_empty() {
            app().ui().global::<Nav>().invoke_navigate_to("album".into(), id);
        }
    });
    lib.on_open_genre(|g| {
        if !g.is_empty() {
            app().ui().global::<Nav>().invoke_navigate_to("genres".into(), g);
        }
    });
}
