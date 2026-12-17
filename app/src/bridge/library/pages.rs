//! Home, Albums, Songs, Artists, album / artist / playlist pages, Playlists, Favourites, search
//! results and Local Files.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{json, Value};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use blackbird_core::commands as cmd;

use super::fuzzy::{self, Field, Query};
use super::lists::{self, Card, Kind, Opts};
use super::model::{fmt_duration, grouped, initials, is_local, plural, songs, tracks_of, Track, T};
use crate::bridge::shell::{self, api, app, bump, cover_then, toast};
use crate::ctx::Ctx;
use crate::{Albums, AppWindow, ArtistItem, ArtistRowData, Artists, Detail, Disco, DiscoBlock, Favorites, Home, Local, Nav, Search, Songs};

fn win() -> AppWindow {
    app().ui()
}

thread_local! {
    /// Each page's load gets a number; replies to older loads are ignored.
    static GEN: RefCell<std::collections::HashMap<&'static str, u64>> = RefCell::new(Default::default());
}

fn next_gen(page: &'static str) -> u64 {
    GEN.with(|g| {
        let mut g = g.borrow_mut();
        let e = g.entry(page).or_default();
        *e += 1;
        *e
    })
}

fn is_gen(page: &'static str, n: u64) -> bool {
    GEN.with(|g| g.borrow().get(page).copied() == Some(n))
}

pub fn route_changed(route: &str, param: &str) {
    let a = app();
    let (server, offline) = {
        let st = a.st.borrow();
        (st.server, st.offline)
    };
    let lib_page = matches!(route, "home" | "albums" | "songs" | "eras" | "artists" | "playlists" | "playlist" | "favorites");
    if !server && lib_page {
        load_local();
        return;
    }
    if server && offline && matches!(route, "home" | "albums" | "songs" | "genres" | "eras" | "artists" | "artist" | "album" | "playlists" | "playlist" | "favorites" | "search") {
        return;
    }
    match route {
        "home" => load_home(),
        "albums" => ensure_albums(),
        "songs" => load_songs(),
        "artists" => load_artists(),
        "artist" => load_artist(param),
        "album" => load_album(param),
        "playlist" => load_playlist(param),
        "playlists" => {
            win().global::<crate::Playlists>().set_loading(true);
            shell::refresh_playlists(|| win().global::<crate::Playlists>().set_loading(false));
        }
        "favorites" => load_favorites(),
        "search" => search(param),
        "local" => load_local(),
        "genres" => super::mixes::open_genres(param),
        "eras" => super::mixes::open_eras(),
        _ => {}
    }
}

// ---------------------------------------------------------------- home

thread_local! {
    static HOUR: RefCell<Option<u32>> = const { RefCell::new(None) };
}

fn greet() {
    let hour = HOUR.with(|h| *h.borrow());
    let user = serde_json::to_value(cmd::get_session(app().core())).ok().and_then(|v| v.get("user").and_then(Value::as_str).map(String::from));
    let g = match hour {
        // Past midnight it's still the evening until people are up.
        Some(h) if h < 4 => "Good evening",
        Some(h) if h < 12 => "Good morning",
        Some(h) if h < 18 => "Good afternoon",
        _ => "Good evening",
    };
    win().global::<Home>().set_greeting(match user {
        Some(u) if !u.is_empty() => format!("{g}, {u}").into(),
        _ => g.into(),
    });
}

fn load_home() {
    // The local hour (for the greeting), once.
    if HOUR.with(|h| h.borrow().is_none()) {
        shell::blocking(
            || std::process::Command::new("date").arg("+%H").output().ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u32>().ok()),
            |h| {
                HOUR.with(|x| *x.borrow_mut() = h.or(Some(19)));
                greet();
            },
        );
    } else {
        greet();
    }
    let n = next_gen("home");
    for (i, kind) in ["recent", "newest", "frequent", "random"].iter().enumerate() {
        let name = format!("home:{kind}");
        if lists::cards_len(&name) == 0 {
            set_home(i, None, true, "");
        }
        api("getAlbumList2", json!({ "type": kind, "size": 20 }), move |r| {
            if !is_gen("home", n) {
                return;
            }
            match r {
                Ok(v) => {
                    let cards: Vec<Card> = v.pointer("/albumList2/album").and_then(Value::as_array).map(|a| a.iter().filter_map(Card::album).collect()).unwrap_or_default();
                    let c = cards.len();
                    lists::set_cards(&name, cards);
                    set_home(i, Some(c), false, "");
                }
                Err(e) => set_home(i, None, false, &e),
            }
        });
    }
}

fn set_home(i: usize, count: Option<usize>, loading: bool, err: &str) {
    let ui = win();
    let h = ui.global::<Home>();
    let set = |m: ModelRc<i32>, v: i32| slint::Model::set_row_data(&m, i, v);
    if let Some(c) = count {
        set(h.get_counts(), c as i32);
    }
    slint::Model::set_row_data(&h.get_loading(), i, loading);
    slint::Model::set_row_data(&h.get_errors(), i, SharedString::from(err));
}

fn random_mix() {
    api("getRandomSongs", json!({ "size": 100 }), |r| match r {
        Ok(v) => {
            let list = tracks_of(v.pointer("/randomSongs/song"));
            let core = app().core().clone();
            let s = songs(&list);
            shell::blocking(
                {
                    let core = core.clone();
                    move || cmd::flow_order(&core, s)
                },
                move |ordered| cmd::play_queue(&core, ordered, 0, Some(false)),
            );
        }
        Err(e) => toast(e),
    });
}

// ---------------------------------------------------------------- albums

const ALBUM_SORTS: [&str; 7] = ["alphabeticalByName", "alphabeticalByArtist", "newest", "recent", "frequent", "random", "byYear"];

#[derive(Default)]
struct AlbumsSt {
    sort: usize,
    loaded: usize,
    loading: bool,
    done: bool,
    started: bool,
}

thread_local! {
    static ALB: RefCell<AlbumsSt> = RefCell::new(AlbumsSt::default());
}

fn ensure_albums() {
    if !ALB.with(|a| a.borrow().started) {
        reset_albums();
    }
}

fn reset_albums() {
    let n = next_gen("albums");
    ALB.with(|a| {
        let mut a = a.borrow_mut();
        a.loaded = 0;
        a.done = false;
        a.loading = false;
        a.started = true;
    });
    lists::set_cards("albums", vec![]);
    let ui = win();
    let al = ui.global::<Albums>();
    al.set_count(0);
    al.set_done(false);
    al.set_error("".into());
    al.set_cf_reset(al.get_cf_reset() + 1);
    super::shelf::reset();
    more_albums(n);
}

fn more_albums(n: u64) {
    let (sort, offset, busy, done) = ALB.with(|a| {
        let a = a.borrow();
        (a.sort, a.loaded, a.loading, a.done)
    });
    if busy || done {
        return;
    }
    ALB.with(|a| a.borrow_mut().loading = true);
    win().global::<Albums>().set_loading(true);
    let mut params = json!({ "type": ALBUM_SORTS[sort], "size": 120, "offset": offset });
    if ALBUM_SORTS[sort] == "byYear" {
        params["fromYear"] = json!(3000);
        params["toYear"] = json!(0);
    }
    api("getAlbumList2", params, move |r| {
        if !is_gen("albums", n) {
            return;
        }
        let ui = win();
        let al = ui.global::<Albums>();
        ALB.with(|a| a.borrow_mut().loading = false);
        al.set_loading(false);
        match r {
            Ok(v) => {
                let cards: Vec<Card> = v.pointer("/albumList2/album").and_then(Value::as_array).map(|a| a.iter().filter_map(Card::album).collect()).unwrap_or_default();
                let got = cards.len();
                lists::push_cards("albums", cards);
                ALB.with(|a| {
                    let mut a = a.borrow_mut();
                    a.loaded = offset + got;
                    a.done = got < 120;
                });
                al.set_count(lists::cards_len("albums") as i32);
                super::shelf::refresh();
                al.set_done(got < 120);
                if offset == 0 {
                    cf_centered(0);
                }
            }
            Err(e) => al.set_error(e.into()),
        }
    });
}

fn cf_centered(i: i32) {
    let i = i.max(0) as usize;
    if let Some(c) = lists::card_at("albums", i) {
        let ui = win();
        let al = ui.global::<Albums>();
        let px = (300.0 * app().scale()) as i32;
        let d = lists::card_data(&c, px);
        al.set_cf_current(d);
        al.set_cf_center(i as i32);
    }
    if i + 40 > lists::cards_len("albums") {
        more_albums(GEN.with(|g| g.borrow().get("albums").copied().unwrap_or(0)));
    }
}

// ---------------------------------------------------------------- songs

const SONG_SORTS: [&str; 9] = ["added", "title", "artist", "album", "genre", "year", "duration", "plays", "bpm"];

struct SongsSt {
    all: Rc<Vec<T>>,
    fields: Vec<[Field; 4]>,
    filter: String,
    sort: usize,
    gen: u64,
}

thread_local! {
    static SONGS: RefCell<SongsSt> = RefCell::new(SongsSt { all: Rc::new(Vec::new()), fields: Vec::new(), filter: String::new(), sort: 0, gen: 0 });
}

fn load_songs() {
    let ui = win();
    let s = ui.global::<Songs>();
    let sort = crate::prefs::get("blackbird-songs-sort").and_then(|k| SONG_SORTS.iter().position(|x| *x == k)).unwrap_or(0);
    SONGS.with(|x| x.borrow_mut().sort = sort);
    s.set_sort(sort as i32);
    s.set_error("".into());
    super::fetch::on_partial(Some(Box::new(|all| songs_arrived(all, false))));
    super::fetch::all_songs(|all, done| songs_arrived(all, done));
}

fn songs_arrived(all: Rc<Vec<T>>, done: bool) {
    let same = SONGS.with(|s| Rc::ptr_eq(&s.borrow().all, &all));
    if !same {
        SONGS.with(|s| {
            let mut s = s.borrow_mut();
            s.all = all.clone();
            s.fields.clear();
        });
        lists::set_tracks("songs", (*all).clone(), Opts::default());
    }
    let ui = win();
    let s = ui.global::<Songs>();
    s.set_total(all.len() as i32);
    s.set_done(done);
    apply_songs();
    if done {
        super::fetch::on_partial(None);
    }
}

fn song_fields(t: &Track) -> [Field; 4] {
    [fuzzy::field(&t.title, 1.0), fuzzy::field(&t.artist, 1.0), fuzzy::field(&t.album, 1.0), fuzzy::field(&t.genre, 1.0)]
}

/// Filter and sort the songs (Songs page), then show them.
fn apply_songs() {
    let (all, filter, sort) = SONGS.with(|s| {
        let s = s.borrow();
        (s.all.clone(), s.filter.clone(), s.sort)
    });
    let mut order: Vec<u32> = match fuzzy::query(&filter) {
        Some(q) => {
            SONGS.with(|s| {
                let mut s = s.borrow_mut();
                if s.fields.len() != all.len() {
                    s.fields = all.iter().map(|t| song_fields(t)).collect();
                }
            });
            SONGS.with(|s| {
                let s = s.borrow();
                (0..all.len() as u32).filter(|&i| fuzzy::score(&q, &s.fields[i as usize]) > 0.0).collect()
            })
        }
        None => (0..all.len() as u32).collect(),
    };
    let lc = |x: &str| x.to_lowercase();
    let info = if SONG_SORTS[sort] == "bpm" { Some(app().core().player_view().track_info) } else { None };
    let bpm = |t: &Track| -> f64 {
        if t.bpm > 0.0 {
            t.bpm as f64
        } else {
            info.as_ref().and_then(|i| i.get(&*t.id)).and_then(|x| x.bpm).unwrap_or(0.0)
        }
    };
    let genre_keys: std::collections::HashMap<String, String> = if SONG_SORTS[sort] == "genre" {
        let mut names: Vec<String> = all.iter().filter(|t| !t.genre.is_empty()).map(|t| t.genre.to_string()).collect();
        names.sort();
        names.dedup();
        let info = cmd::genre_info(names.clone());
        names.into_iter().map(|g| {
            let k = info.get(&g).map(|x| x.0.clone()).unwrap_or_else(|| format!("~{}", g.to_lowercase()));
            (g, k)
        }).collect()
    } else {
        Default::default()
    };
    let by_artist = |a: &Track, b: &Track| lc(&a.artist).cmp(&lc(&b.artist)).then_with(|| lc(&a.album).cmp(&lc(&b.album))).then(a.track.cmp(&b.track));
    order.sort_by(|&i, &j| {
        let (a, b) = (&*all[i as usize], &*all[j as usize]);
        match SONG_SORTS[sort] {
            "added" => b.created.cmp(&a.created),
            "title" => lc(&a.title).cmp(&lc(&b.title)),
            "artist" => by_artist(a, b),
            "album" => lc(&a.album).cmp(&lc(&b.album)).then(a.disc.cmp(&b.disc)).then(a.track.cmp(&b.track)),
            "year" => b.year.cmp(&a.year).then_with(|| lc(&a.album).cmp(&lc(&b.album))).then(a.track.cmp(&b.track)),
            "duration" => b.duration.partial_cmp(&a.duration).unwrap_or(std::cmp::Ordering::Equal),
            "plays" => b.plays.cmp(&a.plays),
            "bpm" => {
                let (x, y) = (bpm(a), bpm(b));
                let x = if x > 0.0 { x } else { 999.0 };
                let y = if y > 0.0 { y } else { 999.0 };
                x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
            }
            _ => {
                let k = |t: &Track| (!t.genre.is_empty()).then(|| genre_keys.get(&*t.genre).cloned().unwrap_or_default());
                match (k(a), k(b)) {
                    (Some(x), Some(y)) => x.cmp(&y).then_with(|| lc(&a.genre).cmp(&lc(&b.genre))).then_with(|| by_artist(a, b)),
                    (None, None) => std::cmp::Ordering::Equal,
                    (None, _) => std::cmp::Ordering::Greater,
                    (_, None) => std::cmp::Ordering::Less,
                }
            }
        }
        .then(i.cmp(&j))
    });
    let n = order.len();
    lists::set_order("songs", order);
    let ui = win();
    ui.global::<Songs>().set_count(n as i32);
}

// ---------------------------------------------------------------- artists

#[derive(Clone)]
struct ArtistC {
    id: String,
    name: String,
    albums: usize,
    cover: String,
}

#[derive(Clone, Copy)]
enum ARow {
    Head,
    Items(usize, usize),
}

#[derive(Default)]
struct ArtistsSt {
    groups: Vec<(String, Vec<ArtistC>)>,
    /// What's shown: letters and the artists in order.
    letters: Vec<String>,
    items: Vec<ArtistC>,
    rows: Vec<ARow>,
    ys: Vec<f32>,
    /// Item index where each letter starts.
    starts: Vec<usize>,
    cols: usize,
    cw: f32,
}

thread_local! {
    static ART: RefCell<ArtistsSt> = RefCell::new(ArtistsSt { cols: 4, cw: 130.0, ..Default::default() });
}

fn load_artists() {
    let ui = win();
    let a = ui.global::<Artists>();
    a.set_sort(if crate::prefs::get("blackbird-artists-sort").as_deref() == Some("albums") { 1 } else { 0 });
    a.set_view(if crate::prefs::get("blackbird-artists-view").as_deref() == Some("list") { 1 } else { 0 });
    a.set_size(crate::prefs::get("blackbird-artists-size").and_then(|s| s.parse().ok()).unwrap_or(130.0));
    let have = ART.with(|s| !s.borrow().groups.is_empty());
    a.set_loading(!have);
    a.set_error("".into());
    let n = next_gen("artists");
    api("getArtists", json!({}), move |r| {
        if !is_gen("artists", n) {
            return;
        }
        let ui = win();
        let a = ui.global::<Artists>();
        a.set_loading(false);
        match r {
            Ok(v) => {
                let groups: Vec<(String, Vec<ArtistC>)> = v
                    .pointer("/artists/index")
                    .and_then(Value::as_array)
                    .map(|idx| {
                        idx.iter()
                            .map(|g| {
                                let name = g.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                                let list = g
                                    .get("artist")
                                    .and_then(Value::as_array)
                                    .map(|a| {
                                        a.iter()
                                            .filter_map(|x| {
                                                Some(ArtistC {
                                                    id: x.get("id")?.as_str()?.to_string(),
                                                    name: x.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                                                    albums: x.get("albumCount").and_then(Value::as_u64).unwrap_or(0) as usize,
                                                    cover: x.get("coverArt").and_then(Value::as_str).unwrap_or("").to_string(),
                                                })
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                (name, list)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                ART.with(|s| s.borrow_mut().groups = groups);
                artists_layout();
            }
            Err(e) => a.set_error(e.into()),
        }
    });
}

/// Rebuild the shown artists and their rows (filter, sort, view, columns).
fn artists_layout() {
    let ui = win();
    let a = ui.global::<Artists>();
    let f = a.get_filter().to_lowercase();
    let sort = a.get_sort();
    let view = a.get_view();
    let total = ART.with(|s| {
        let mut s = s.borrow_mut();
        let groups: Vec<(String, Vec<ArtistC>)> = s
            .groups
            .iter()
            .map(|(l, v)| (l.clone(), v.iter().filter(|x| f.is_empty() || x.name.to_lowercase().contains(&f)).cloned().collect::<Vec<_>>()))
            .filter(|(_, v)| !v.is_empty())
            .collect();
        let shown: Vec<(String, Vec<ArtistC>)> = if sort == 1 {
            let mut all: Vec<ArtistC> = groups.iter().flat_map(|g| g.1.clone()).collect();
            all.sort_by(|x, y| y.albums.cmp(&x.albums).then_with(|| x.name.to_lowercase().cmp(&y.name.to_lowercase())));
            vec![(String::new(), all)]
        } else {
            groups
        };
        let cols = s.cols.max(1);
        let cw = s.cw;
        let (head_h, row_h) = (44.0, if view == 0 { cw + 46.0 + 16.0 } else { 54.0 });
        s.items.clear();
        s.rows.clear();
        s.ys.clear();
        s.letters.clear();
        s.starts.clear();
        let mut y = 0.0f32;
        for (letter, list) in shown.iter() {
            let start = s.items.len();
            if !letter.is_empty() {
                s.letters.push(letter.clone());
                s.starts.push(start);
                s.rows.push(ARow::Head);
                s.ys.push(y);
                y += head_h;
            }
            s.items.extend(list.iter().cloned());
            let mut k = 0;
            while k < list.len() {
                let n = (list.len() - k).min(cols);
                s.rows.push(ARow::Items(start + k, n));
                s.ys.push(y);
                y += row_h;
                k += n;
            }
        }
        s.ys.push(y);
        let letters: Vec<SharedString> = s.letters.iter().map(|l| l.as_str().into()).collect();
        a.set_letters(ModelRc::new(VecModel::from(letters)));
        a.set_rows(s.rows.len() as i32);
        a.set_height(y);
        s.items.len()
    });
    a.set_total(total as i32);
    bump();
}

fn artist_row(i: usize) -> ArtistRowData {
    ART.with(|s| {
        let s = s.borrow();
        match s.rows.get(i) {
            Some(ARow::Head) => {
                // The heading's letter: the group whose start is next.
                let li = s.rows[..=i].iter().filter(|r| matches!(r, ARow::Head)).count() - 1;
                ArtistRowData { letter: s.letters.get(li).cloned().unwrap_or_default().into(), ..Default::default() }
            }
            Some(ARow::Items(st, n)) => {
                // The letter group it's in (none when sorted by album count).
                let g = s.starts.partition_point(|&x| x <= *st).checked_sub(1);
                ArtistRowData {
                    letter: "".into(),
                    start: *st as i32,
                    n: *n as i32,
                    group: g.and_then(|g| s.letters.get(g)).cloned().unwrap_or_default().into(),
                    first: g.map(|g| s.starts[g] as i32).unwrap_or(0),
                }
            }
            None => ArtistRowData::default(),
        }
    })
}

fn artist_item(i: usize, px: i32) -> ArtistItem {
    let Some(c) = ART.with(|s| s.borrow().items.get(i).cloned()) else { return ArtistItem::default() };
    let mut it = ArtistItem {
        id: c.id.as_str().into(),
        name: c.name.as_str().into(),
        albums: if c.albums > 0 { plural(c.albums, "album", "albums").into() } else { "".into() },
        ..Default::default()
    };
    match shell::cover(&c.cover, px) {
        Some(img) => {
            it.cover = img;
            it.has_cover = true;
        }
        None => {
            let (ini, hue) = initials(&c.name);
            it.initials = ini.into();
            it.hue = hue;
        }
    }
    it
}

fn artist_at(i: usize) -> Option<ArtistC> {
    ART.with(|s| s.borrow().items.get(i).cloned())
}

// ---------------------------------------------------------------- album / playlist / artist pages

/// The album's quality badge: tier (0 lossy, 1 lossless, 2 hi-res; the lowest format sets
/// it), the label beside it ("FLAC 24-bit · 192 kHz") and its tip: each format (with its
/// track count when there are several) and what the tier means. Tier -1: nothing to show.
fn quality(songs: &[T]) -> (i32, String, String) {
    const LOSSLESS: [&str; 11] = ["flac", "alac", "wav", "aiff", "aif", "ape", "wv", "dsf", "dff", "tta", "shn"];
    let mut by: Vec<(String, Vec<&T>)> = Vec::new();
    for s in songs {
        let f = if !s.suffix.is_empty() { s.suffix.to_lowercase() } else { s.content_type.split('/').nth(1).unwrap_or("").to_lowercase() };
        if f.is_empty() {
            continue;
        }
        match by.iter_mut().find(|x| x.0 == f) {
            Some(x) => x.1.push(s),
            None => by.push((f, vec![s])),
        }
    }
    if by.is_empty() {
        return (-1, String::new(), String::new());
    }
    by.sort_by(|a, b| b.1.len().cmp(&a.1.len()));
    let mut tier = 2;
    let mut labels = Vec::new();
    for (f, ss) in &by {
        let depth = ss.iter().map(|s| s.bit_depth as u32).max().unwrap_or(0);
        let rate = ss.iter().map(|s| s.sampling_rate).max().unwrap_or(0);
        let lossless = LOSSLESS.contains(&f.as_str()) || (f == "m4a" && depth > 0);
        let name = if f == "m4a" && lossless { "ALAC".to_string() } else { f.to_uppercase() };
        if lossless {
            let t = if depth > 16 || rate > 48000 || f == "dsf" || f == "dff" { 2 } else { 1 };
            tier = tier.min(t);
            let khz = if rate > 0 { format!(" · {} kHz", if rate % 1000 != 0 { format!("{:.1}", rate as f64 / 1000.0) } else { (rate / 1000).to_string() }) } else { String::new() };
            labels.push(format!("{name}{}{khz}", if depth > 0 { format!(" {depth}-bit") } else { String::new() }));
        } else {
            tier = 0;
            let rates: Vec<u32> = ss.iter().map(|s| s.bit_rate).filter(|&b| b > 0).collect();
            labels.push(if rates.is_empty() {
                name
            } else {
                let (lo, hi) = (*rates.iter().min().unwrap(), *rates.iter().max().unwrap());
                if hi - lo <= 8 {
                    format!("{name} {hi} kbps")
                } else {
                    format!("{name} ~{} kbps", (rates.iter().sum::<u32>() as f64 / rates.len() as f64).round() as u32)
                }
            });
        }
    }
    let label = if labels.len() == 1 { labels[0].clone() } else { format!("Mixed · {}", labels.iter().map(|l| l.split(' ').next().unwrap_or("")).collect::<Vec<_>>().join(" / ")) };
    let mut tip: Vec<String> = labels
        .iter()
        .zip(&by)
        .map(|(l, (_, ss))| if by.len() > 1 { format!("{l} ({})", plural(ss.len(), "track", "tracks")) } else { l.clone() })
        .collect();
    tip.push(
        match tier {
            2 => "Hi-Res: more than CD quality (over 16-bit or 48 kHz)",
            1 => "Lossless: CD quality, nothing thrown away",
            _ => "Lossy: compressed, some detail thrown away",
        }
        .into(),
    );
    (tier, label, tip.join("\n"))
}

fn detail_start(kind: &str, id: &str) {
    let ui = win();
    let d = ui.global::<Detail>();
    if d.get_id() != id || d.get_kind() != kind {
        d.set_has_cover(false);
        d.set_title("".into());
        d.set_rows(0);
        d.set_top_rows(0);
        d.set_albums(0);
        d.set_tracks(0);
        d.set_quality("".into());
        d.set_quality_tip("".into());
        d.set_quality_tier(-1);
        d.set_info("".into());
        d.set_artist("".into());
        d.set_artist_id("".into());
        ui.global::<Disco>().set_count(0);
        d.set_loading(true);
    }
    d.set_kind(kind.into());
    d.set_id(id.into());
    d.set_local(is_local(id));
    d.set_error("".into());
}

fn detail_cover(id: &str, cover: &str) {
    let w = app().ui.clone();
    let id = id.to_string();
    {
        let (w, id) = (w.clone(), id.clone());
        cover_then(cover, 32, move |img| {
            if let Some(ui) = w.upgrade() {
                let d = ui.global::<Detail>();
                if d.get_id() == id.as_str() {
                    d.set_cover_bg(blurred(&img).unwrap_or(img));
                }
            }
        });
    }
    cover_then(cover, (190.0 * app().scale()) as u32, move |img| {
        if let Some(ui) = w.upgrade() {
            let d = ui.global::<Detail>();
            if d.get_id() == id.as_str() {
                d.set_cover(img);
                d.set_has_cover(true);
            }
        }
    });
}

/// A soft, blurred version of a (small) cover for the hero's backdrop (.hero-bg).
fn blurred(img: &slint::Image) -> Option<slint::Image> {
    let buf = img.to_rgba8()?;
    let src = image::RgbaImage::from_raw(buf.width(), buf.height(), buf.as_bytes().to_vec())?;
    let mut small = image::imageops::resize(&src, 48, 48, image::imageops::FilterType::Triangle);
    // saturate(1.3), as the old backdrop's filter.
    for p in small.pixels_mut() {
        let [r, g, b, _] = p.0.map(|v| v as f32);
        let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        for (i, c) in [r, g, b].into_iter().enumerate() {
            p.0[i] = (l + (c - l) * 1.3).clamp(0.0, 255.0) as u8;
        }
    }
    let soft = image::imageops::blur(&small, 4.0);
    let mut big = image::imageops::resize(&soft, 192, 192, image::imageops::FilterType::Triangle);
    // Fading into the page towards the bottom (.hero::after: transparent → the page by 95%).
    // The hero stretches this over its box and 40px past each edge; a hero is about 234px tall.
    for (_, y, p) in big.enumerate_pixels_mut() {
        let t = (((y as f32 + 0.5) / 192.0) * (234.0 + 80.0) - 40.0) / 234.0;
        let a = (1.0 - t / 0.95).clamp(0.0, 1.0);
        p.0[3] = (p.0[3] as f32 * a) as u8;
    }
    let out = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(big.as_raw(), 192, 192);
    Some(slint::Image::from_rgba8(out))
}

fn update_download_label() {
    let ui = win();
    let d = ui.global::<Detail>();
    let all = lists::all("detail");
    let st = app();
    let st = st.st.borrow();
    let have = all.iter().filter(|s| st.downloaded.contains(&*s.id)).count();
    let done = !all.is_empty() && have == all.len();
    d.set_downloaded(done);
    d.set_download_label(if done { "Downloaded".into() } else if have > 0 { format!("Download ({have}/{})", all.len()).into() } else { "Download".into() });
}

fn load_album(id: &str) {
    if id.is_empty() {
        return;
    }
    detail_start("album", id);
    let n = next_gen("detail");
    let idc = id.to_string();
    super::fetch::album(id, move |r| {
        if !is_gen("detail", n) {
            return;
        }
        let ui = win();
        let d = ui.global::<Detail>();
        d.set_loading(false);
        match r {
            Ok((a, songs)) => {
                let dur: f64 = songs.iter().map(|s| s.duration as f64).sum();
                let year = a.get("year").and_then(Value::as_u64).map(|y| y.to_string()).unwrap_or_default();
                d.set_eyebrow("ALBUM".into());
                d.set_title(a.get("name").and_then(Value::as_str).unwrap_or("").into());
                d.set_artist(a.get("artist").and_then(Value::as_str).unwrap_or("").into());
                d.set_artist_id(a.get("artistId").and_then(Value::as_str).unwrap_or("").into());
                d.set_info([year, plural(songs.len(), "track", "tracks"), fmt_duration(dur)].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ").into());
                let (tier, label, tip) = quality(&songs);
                d.set_quality_tier(tier);
                d.set_quality(label.into());
                d.set_quality_tip(tip.into());
                d.set_starred(a.get("starred").is_some_and(|x| !x.is_null()));
                d.set_tracks(songs.len() as i32);
                let cover = a.get("coverArt").and_then(Value::as_str).unwrap_or("").to_string();
                ALBUM_REF.with(|r| {
                    *r.borrow_mut() = Some(super::menu::AlbumRef {
                        id: idc.clone(),
                        name: d.get_title().to_string(),
                        artist_id: d.get_artist_id().to_string(),
                        starred: d.get_starred(),
                        cover: cover.clone(),
                    })
                });
                detail_cover(&idc, &cover);
                lists::set_tracks("detail", songs, Opts { discs: true, numbered_track: true });
                lists::set_playlist("detail", None);
                d.set_rows(lists::rows("detail") as i32);
                update_download_label();
            }
            Err(e) => d.set_error(e.into()),
        }
    });
}

thread_local! {
    static ALBUM_REF: RefCell<Option<super::menu::AlbumRef>> = const { RefCell::new(None) };
}

fn load_playlist(id: &str) {
    if id.is_empty() {
        return;
    }
    detail_start("playlist", id);
    let n = next_gen("detail");
    let idc = id.to_string();
    super::fetch::playlist(id, move |r| {
        if !is_gen("detail", n) {
            return;
        }
        let ui = win();
        let d = ui.global::<Detail>();
        d.set_loading(false);
        match r {
            Ok((p, songs)) => {
                let dur: f64 = songs.iter().map(|s| s.duration as f64).sum();
                d.set_eyebrow("PLAYLIST".into());
                d.set_title(p.get("name").and_then(Value::as_str).unwrap_or("").into());
                d.set_artist("".into());
                d.set_info([plural(songs.len(), "track", "tracks"), fmt_duration(dur)].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ").into());
                d.set_tracks(songs.len() as i32);
                let cover = p.get("coverArt").and_then(Value::as_str).unwrap_or("").to_string();
                detail_cover(&idc, &cover);
                lists::set_tracks("detail", songs, Opts::default());
                lists::set_playlist("detail", Some(idc.clone()));
                d.set_rows(lists::rows("detail") as i32);
                update_download_label();
            }
            Err(e) => d.set_error(e.into()),
        }
    });
}

/// A playlist's rows or name changed: reload it if it's open.
pub fn playlist_changed(id: &str) {
    let ui = win();
    let nav = ui.global::<Nav>();
    if nav.get_route() == "playlist" && nav.get_param() == id {
        load_playlist(id);
    }
}

#[derive(Default)]
struct ArtistSt {
    name: String,
    albums: Vec<Value>,
    full: Vec<(Value, Vec<T>)>,
    top: Vec<T>,
    blocks: Vec<(f32, f32)>,
}

thread_local! {
    static ARTIST: RefCell<ArtistSt> = RefCell::new(ArtistSt::default());
}

fn album_year(a: &Value) -> u64 {
    a.get("year").and_then(Value::as_u64).unwrap_or(9999)
}

fn load_artist(id: &str) {
    if id.is_empty() {
        return;
    }
    detail_start("artist", id);
    let ui = win();
    let d = ui.global::<Detail>();
    d.set_artist_mode(if crate::prefs::get("blackbird-artist-view").as_deref() == Some("grid") { 1 } else { 0 });
    d.set_newest_first(crate::prefs::get("blackbird-artist-order").as_deref() == Some("newest"));
    d.set_disco_loading(true);
    let n = next_gen("detail");
    let idc = id.to_string();
    super::fetch::artist(id, move |r| {
        if !is_gen("detail", n) {
            return;
        }
        let ui = win();
        let d = ui.global::<Detail>();
        d.set_loading(false);
        let a = match r {
            Ok(a) => a,
            Err(e) => {
                d.set_error(e.into());
                return;
            }
        };
        let name = a.get("name").and_then(Value::as_str).unwrap_or("").to_string();
        let albums: Vec<Value> = a.get("album").and_then(Value::as_array).cloned().unwrap_or_default();
        d.set_eyebrow("ARTIST".into());
        d.set_title(name.as_str().into());
        d.set_tracks(0);
        let cover = a.get("coverArt").and_then(Value::as_str).unwrap_or("").to_string();
        detail_cover(&idc, &cover);
        ARTIST.with(|s| {
            *s.borrow_mut() = ArtistSt { name: name.clone(), albums: albums.clone(), ..Default::default() };
        });
        artist_info();
        artist_order();
        // Top tracks (server only).
        if !is_local(&idc) {
            api("getTopSongs", json!({ "artist": name, "count": 10 }), move |r| {
                if !is_gen("detail", n) {
                    return;
                }
                let top = r.ok().map(|v| tracks_of(v.pointer("/topSongs/song"))).unwrap_or_default();
                ARTIST.with(|s| s.borrow_mut().top = top.clone());
                lists::set_tracks("top", top, Opts::default());
                win().global::<Detail>().set_top_rows(lists::rows("top") as i32);
            });
        }
        // Every album's tracks, for the discography and Play.
        let ids: Vec<String> = albums.iter().filter_map(|x| x.get("id").and_then(Value::as_str).map(String::from)).collect();
        super::fetch::albums(ids, move |full| {
            if !is_gen("detail", n) {
                return;
            }
            ARTIST.with(|s| s.borrow_mut().full = full);
            win().global::<Detail>().set_disco_loading(false);
            artist_info();
            artist_order();
        });
    });
}

fn artist_info() {
    let ui = win();
    let d = ui.global::<Detail>();
    ARTIST.with(|s| {
        let s = s.borrow();
        let years: Vec<u64> = s.albums.iter().filter_map(|a| a.get("year").and_then(Value::as_u64)).filter(|&y| y > 0).collect();
        let span = match (years.iter().min(), years.iter().max()) {
            (Some(a), Some(b)) if a == b => a.to_string(),
            (Some(a), Some(b)) => format!("{a}–{b}"),
            _ => String::new(),
        };
        let tracks: usize = s.full.iter().map(|f| f.1.len()).sum();
        let mut parts = vec![plural(s.albums.len(), "album", "albums")];
        if tracks > 0 {
            parts.push(plural(tracks, "track", "tracks"));
        }
        if !span.is_empty() {
            parts.push(span);
        }
        d.set_info(parts.join(" · ").into());
        d.set_tracks(tracks as i32);
    });
}

/// Sort the artist's albums (oldest / newest first) into the grid and the discography.
fn artist_order() {
    let ui = win();
    let d = ui.global::<Detail>();
    let newest = d.get_newest_first();
    let ord = |x: &Value, y: &Value| {
        let o = album_year(x).cmp(&album_year(y)).then_with(|| x.get("name").and_then(Value::as_str).unwrap_or("").cmp(y.get("name").and_then(Value::as_str).unwrap_or("")));
        if newest {
            o.reverse()
        } else {
            o
        }
    };
    let artist_name = ARTIST.with(|s| s.borrow().name.clone());
    ARTIST.with(|s| {
        let mut s = s.borrow_mut();
        s.albums.sort_by(ord);
        s.full.sort_by(|a, b| ord(&a.0, &b.0));
        let cards: Vec<Card> = s.albums.iter().filter_map(Card::album).collect();
        d.set_albums(cards.len() as i32);
        lists::set_cards("artist:albums", cards);
        // Discography blocks: cover beside each album's tracks.
        let mut y = 0.0f32;
        let mut blocks = Vec::new();
        let old = ui.global::<Disco>().get_count().max(0) as usize;
        for i in 0..old.max(s.full.len()) {
            lists::drop_list(&format!("disco:{i}"));
        }
        for (i, (_, songs)) in s.full.iter().enumerate() {
            let name = format!("disco:{i}");
            lists::set_tracks(&name, songs.clone(), Opts { discs: true, numbered_track: true });
            let rows = lists::rows(&name);
            let h = (33.0 + rows as f32 * 34.0 + 6.0).max(190.0 + 78.0);
            blocks.push((y, h));
            y += h + 26.0;
        }
        s.blocks = blocks;
        let disco = ui.global::<Disco>();
        disco.set_count(s.full.len() as i32);
        disco.set_height((y - 26.0).max(0.0));
    });
    let _ = artist_name;
    bump();
}

fn disco_block(i: usize, px: i32) -> DiscoBlock {
    ARTIST.with(|s| {
        let s = s.borrow();
        let Some((a, songs)) = s.full.get(i) else { return DiscoBlock::default() };
        let (y, h) = s.blocks.get(i).copied().unwrap_or((0.0, 0.0));
        let dur: f64 = a.get("duration").and_then(Value::as_f64).unwrap_or_else(|| songs.iter().map(|x| x.duration as f64).sum());
        let artist = a.get("artist").and_then(Value::as_str).unwrap_or("");
        let mut b = DiscoBlock {
            id: a.get("id").and_then(Value::as_str).unwrap_or("").into(),
            title: a.get("name").and_then(Value::as_str).unwrap_or("").into(),
            year: a.get("year").and_then(Value::as_u64).map(|y| y.to_string()).unwrap_or_default().into(),
            info: format!("{} · {}", plural(songs.len(), "track", "tracks"), fmt_duration(dur)).into(),
            rows: lists::rows(&format!("disco:{i}")) as i32,
            y,
            h,
            show_artist: songs.iter().any(|x| !x.artist.is_empty() && &*x.artist != artist),
            ..Default::default()
        };
        if let Some(img) = shell::cover(a.get("coverArt").and_then(Value::as_str).unwrap_or(""), px) {
            b.cover = img;
            b.has_cover = true;
        }
        b
    })
}

fn disco_at(y: f32) -> i32 {
    ARTIST.with(|s| {
        let s = s.borrow();
        if s.blocks.is_empty() {
            return 0;
        }
        let i = s.blocks.partition_point(|b| b.0 + b.1 < y);
        i.min(s.blocks.len() - 1) as i32
    })
}

fn artist_all_songs() -> Vec<T> {
    ARTIST.with(|s| s.borrow().full.iter().flat_map(|f| f.1.clone()).collect())
}

/// Play / Shuffle / Radio / … on the album, playlist or artist page.
fn detail_action(what: &str) {
    let ui = win();
    let d = ui.global::<Detail>();
    let kind = d.get_kind().to_string();
    let id = d.get_id().to_string();
    let core = app().core().clone();
    let list: Vec<T> = if kind == "artist" { artist_all_songs() } else { lists::all("detail") };
    match what {
        "play" => {
            if !list.is_empty() {
                cmd::play_queue(&core, songs(&list), 0, None);
            }
        }
        "shuffle" => {
            if !list.is_empty() {
                super::play_shuffled(list, None);
            }
        }
        "radio" => {
            let title = d.get_title().to_string();
            let top = ARTIST.with(|s| s.borrow().top.clone());
            let seeds = if kind == "artist" && !top.is_empty() { top.into_iter().take(8).collect() } else { list };
            if seeds.is_empty() {
                return;
            }
            super::start_radio(seeds);
            toast(if kind == "artist" { format!("{title} radio: building a station of them and similar artists") } else { format!("{title} radio: building a station of similar music") });
        }
        "queue" => cmd::queue_add(&core, songs(&list), false),
        "mix" => {
            if cmd::queue_scatter(&core, songs(&list)) == 0 {
                toast("Already in the queue");
            }
        }
        "download" => {
            if d.get_downloaded() {
                toast("Already downloaded: it plays offline");
                return;
            }
            let name = d.get_title().to_string();
            let cover = list.iter().find(|s| !s.cover.is_empty()).map(|s| s.cover.to_string());
            let target = blackbird_core::downloads::Target { kind: kind.clone(), id: Some(id), name, cover_art: cover };
            match cmd::download_songs(&core, core.app.clone(), songs(&list), None, Some(target)) {
                Ok(()) => toast(format!("Downloading {} tracks", list.len())),
                Err(e) => toast(e),
            }
        }
        _ => {}
    }
}

fn detail_menu(x: f32, y: f32) {
    let ui = win();
    let d = ui.global::<Detail>();
    let id = d.get_id().to_string();
    let title = d.get_title().to_string();
    let t = match d.get_kind().as_str() {
        "album" => super::menu::Target { album: ALBUM_REF.with(|r| r.borrow().clone()), ..Default::default() },
        "artist" => super::menu::Target { artist: Some((id, title)), ..Default::default() },
        _ => super::menu::Target { playlist: Some((id, title)), ..Default::default() },
    };
    super::menu::open(x, y, t);
}

// ---------------------------------------------------------------- favourites

fn load_favorites() {
    let ui = win();
    let f = ui.global::<Favorites>();
    if lists::rows("fav") == 0 && lists::cards_len("fav:albums") == 0 {
        f.set_loading(true);
    }
    f.set_error("".into());
    let n = next_gen("fav");
    api("getStarred2", json!({}), move |r| {
        if !is_gen("fav", n) {
            return;
        }
        let ui = win();
        let f = ui.global::<Favorites>();
        f.set_loading(false);
        match r {
            Ok(v) => {
                let songs = tracks_of(v.pointer("/starred2/song"));
                let albums: Vec<Card> = v.pointer("/starred2/album").and_then(Value::as_array).map(|a| a.iter().filter_map(Card::album).collect()).unwrap_or_default();
                f.set_albums(albums.len() as i32);
                lists::set_cards("fav:albums", albums);
                lists::set_tracks("fav", songs, Opts::default());
                f.set_rows(lists::rows("fav") as i32);
            }
            Err(e) => f.set_error(e.into()),
        }
    });
}

pub fn favorites_changed() {
    if win().global::<Nav>().get_route() == "favorites" {
        load_favorites();
    }
}

pub fn downloads_changed() {
    if win().global::<Nav>().get_route() == "album" || win().global::<Nav>().get_route() == "playlist" {
        update_download_label();
    }
}

// ---------------------------------------------------------------- search (lib/searchIndex.ts)

struct Index {
    artists: Vec<(Value, Field)>,
    albums: Vec<(Value, [Field; 2], f32)>,
    at: Instant,
}

thread_local! {
    static INDEX: RefCell<Option<Rc<Index>>> = const { RefCell::new(None) };
    static INDEX_LOADING: RefCell<bool> = const { RefCell::new(false) };
    static INDEX_WAIT: RefCell<Vec<Box<dyn FnOnce()>>> = RefCell::new(Vec::new());
    static SONG_FIELDS: RefCell<(usize, Vec<[Field; 3]>)> = RefCell::new((0, Vec::new()));
}

/// Start loading the search index (artists, albums, songs) if it's missing or ten minutes old.
pub fn warm_search() {
    if !app().st.borrow().server {
        return;
    }
    let stale = INDEX.with(|i| i.borrow().as_ref().map_or(true, |x| x.at.elapsed().as_secs() > 600));
    if !stale || INDEX_LOADING.with(|l| std::mem::replace(&mut *l.borrow_mut(), true)) {
        return;
    }
    super::fetch::all_songs(|_, _| {});
    api("getArtists", json!({}), |r| {
        let artists: Vec<Value> = r
            .ok()
            .and_then(|v| v.pointer("/artists/index").and_then(Value::as_array).cloned())
            .map(|idx| idx.iter().flat_map(|g| g.get("artist").and_then(Value::as_array).cloned().unwrap_or_default()).collect())
            .unwrap_or_default();
        album_pages(0, Vec::new(), artists);
    });
}

fn album_pages(off: usize, mut got: Vec<Value>, artists: Vec<Value>) {
    api("getAlbumList2", json!({ "type": "alphabeticalByName", "size": 500, "offset": off }), move |r| {
        let page: Vec<Value> = r.ok().and_then(|v| v.pointer("/albumList2/album").and_then(Value::as_array).cloned()).unwrap_or_default();
        let last = page.len() < 500 || off > 200_000;
        got.extend(page);
        if !last {
            album_pages(off + 500, got, artists);
            return;
        }
        let plays = |x: &Value| ((1.0 + x.get("playCount").and_then(Value::as_f64).unwrap_or(0.0)).log10() * 0.03).min(0.08) as f32;
        let idx = Index {
            artists: artists.into_iter().map(|a| {
                let f = fuzzy::field(a.get("name").and_then(Value::as_str).unwrap_or(""), 1.0);
                (a, f)
            }).collect(),
            albums: got
                .into_iter()
                .map(|a| {
                    let f = [fuzzy::field(a.get("name").and_then(Value::as_str).unwrap_or(""), 1.0), fuzzy::field(a.get("artist").and_then(Value::as_str).unwrap_or(""), 0.85)];
                    let p = plays(&a);
                    (a, f, p)
                })
                .collect(),
            at: Instant::now(),
        };
        INDEX.with(|i| *i.borrow_mut() = Some(Rc::new(idx)));
        INDEX_LOADING.with(|l| *l.borrow_mut() = false);
        let waiting: Vec<_> = INDEX_WAIT.with(|w| std::mem::take(&mut *w.borrow_mut()));
        for f in waiting {
            f();
        }
    });
}

fn rank<X: Clone>(items: impl Iterator<Item = (X, f32)>, limit: usize) -> Vec<X> {
    let mut hits: Vec<(f32, X)> = items.filter(|x| x.1 > 0.0).map(|(x, s)| (s, x)).collect();
    hits.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    hits.into_iter().take(limit).map(|x| x.1).collect()
}

fn search(q: &str) {
    let ui = win();
    let s = ui.global::<Search>();
    s.set_query(q.into());
    let Some(fq) = fuzzy::query(q) else {
        s.set_loading(false);
        return;
    };
    s.set_loading(true);
    let n = next_gen("search");
    let server = app().st.borrow().server;
    let qs = q.to_string();
    let qs2 = qs.clone();
    // The server's own search (in case the index is stale), and the local library's.
    let core = app().core().clone();
    let q2 = qs.clone();
    shell::blocking(move || cmd::local_search(&core, q2), move |local| {
        if !is_gen("search", n) {
            return;
        }
        let go = move |srv: Value| {
            if !is_gen("search", n) {
                return;
            }
            let have_index = INDEX.with(|i| i.borrow().is_some());
            let finish = Rc::new(move || {
                if !is_gen("search", n) {
                    return;
                }
                if let Some(fq) = fuzzy::query(&qs) {
                    finish_search(&fq, &srv, &local);
                }
            });
            // Show what there is now; again once the index is in (forgiving matches).
            finish();
            if server && !have_index {
                let f = finish.clone();
                INDEX_WAIT.with(|w| w.borrow_mut().push(Box::new(move || f())));
                warm_search();
            }
        };
        if server {
            api("search3", json!({ "query": qs2, "artistCount": 12, "albumCount": 24, "songCount": 80 }), move |r| go(r.ok().and_then(|v| v.get("searchResult3").cloned()).unwrap_or(json!({}))));
        } else {
            go(json!({}));
        }
    });
    let _ = fq;
}

fn finish_search(fq: &Query, srv: &Value, local: &Value) {
    let idx = INDEX.with(|i| i.borrow().clone());
    let arr = |v: &Value, k: &str| v.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut seen = HashSet::new();
    // Artists.
    let mut artists: Vec<Value> = Vec::new();
    let pool_art: Vec<Value> = arr(srv, "artist").into_iter().chain(idx.iter().flat_map(|i| i.artists.iter().map(|a| a.0.clone()))).chain(arr(local, "artist")).collect();
    let ranked = rank(pool_art.iter().filter(|a| seen.insert(a.get("id").and_then(Value::as_str).unwrap_or("").to_string())).map(|a| {
        let f = fuzzy::field(a.get("name").and_then(Value::as_str).unwrap_or(""), 1.0);
        (a.clone(), fuzzy::score(fq, &[f]))
    }), 12);
    artists.extend(ranked);
    for x in arr(srv, "artist").into_iter().chain(arr(local, "artist")) {
        if artists.len() >= 12 {
            break;
        }
        if !artists.iter().any(|a| a.get("id") == x.get("id")) {
            artists.push(x);
        }
    }
    // Albums.
    let mut seen = HashSet::new();
    let pool_alb: Vec<(Value, f32)> = arr(srv, "album")
        .into_iter()
        .map(|a| (a, 0.0))
        .chain(idx.iter().flat_map(|i| i.albums.iter().map(|a| (a.0.clone(), a.2))))
        .chain(arr(local, "album").into_iter().map(|a| (a, 0.0)))
        .filter(|(a, _)| seen.insert(a.get("id").and_then(Value::as_str).unwrap_or("").to_string()))
        .collect();
    let mut albums = rank(pool_alb.iter().map(|(a, p)| {
        let f = [fuzzy::field(a.get("name").and_then(Value::as_str).unwrap_or(""), 1.0), fuzzy::field(a.get("artist").and_then(Value::as_str).unwrap_or(""), 0.85)];
        let s = fuzzy::score(fq, &f);
        (a.clone(), if s > 0.0 { s + p } else { 0.0 })
    }), 24);
    for x in arr(srv, "album").into_iter().chain(arr(local, "album")) {
        if albums.len() >= 24 {
            break;
        }
        if !albums.iter().any(|a| a.get("id") == x.get("id")) {
            albums.push(x);
        }
    }
    // Songs: the index's songs (cached fields), plus the server's and local hits.
    let all = super::fetch::songs_cached().unwrap_or_default();
    SONG_FIELDS.with(|f| {
        let mut f = f.borrow_mut();
        if f.0 != Rc::as_ptr(&all) as usize || f.1.len() != all.len() {
            *f = (Rc::as_ptr(&all) as usize, all.iter().map(|t| [fuzzy::field(&t.title, 1.0), fuzzy::field(&t.artist, 0.85), fuzzy::field(&t.album, 0.75)]).collect());
        }
    });
    let extra: Vec<T> = tracks_of(srv.get("song")).into_iter().chain(tracks_of(local.get("song"))).collect();
    let mut scored: Vec<(T, f32)> = SONG_FIELDS.with(|f| {
        let f = f.borrow();
        all.iter()
            .zip(f.1.iter())
            .map(|(t, fs)| {
                let s = fuzzy::score(fq, fs);
                (t.clone(), if s > 0.0 { s + ((1.0 + t.plays as f32).log10() * 0.03).min(0.08) } else { 0.0 })
            })
            .filter(|x| x.1 > 0.0)
            .collect()
    });
    for t in &extra {
        if !scored.iter().any(|x| x.0.id == t.id) {
            let s = fuzzy::score(fq, &[fuzzy::field(&t.title, 1.0), fuzzy::field(&t.artist, 0.85), fuzzy::field(&t.album, 0.75)]);
            scored.push((t.clone(), s));
        }
    }
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut songs: Vec<T> = scored.into_iter().filter(|x| x.1 > 0.0).take(80).map(|x| x.0).collect();
    for t in extra {
        if songs.len() >= 80 {
            break;
        }
        if !songs.iter().any(|s| s.id == t.id) {
            songs.push(t);
        }
    }
    let ui = win();
    let s = ui.global::<Search>();
    let ac: Vec<Card> = artists.iter().filter_map(Card::artist).collect();
    let bc: Vec<Card> = albums.iter().filter_map(Card::album).collect();
    s.set_artists(ac.len() as i32);
    s.set_albums(bc.len() as i32);
    lists::set_cards("search:artists", ac);
    lists::set_cards("search:albums", bc);
    lists::set_tracks("search", songs, Opts::default());
    s.set_rows(lists::rows("search") as i32);
    s.set_loading(false);
}

// ---------------------------------------------------------------- local files

const LOCAL_SORTS: [&str; 5] = ["alphabeticalByName", "alphabeticalByArtist", "newest", "byYear", "random"];

thread_local! {
    static LOCAL: RefCell<(Vec<Card>, Vec<Card>, Vec<T>)> = RefCell::new(Default::default());
}

fn load_local() {
    let core = app().core().clone();
    shell::blocking(move || serde_json::to_value(cmd::local_status(&core)).unwrap_or(Value::Null), |st| {
        let ui = win();
        let l = ui.global::<Local>();
        let folders: Vec<SharedString> = st.get("folders").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(SharedString::from)).collect()).unwrap_or_default();
        let scanning = st.get("scanning").and_then(Value::as_bool).unwrap_or(false);
        let tracks = st.get("tracks").and_then(Value::as_u64).unwrap_or(0);
        let (done, total) = (st.get("done").and_then(Value::as_u64).unwrap_or(0), st.get("total").and_then(Value::as_u64).unwrap_or(0));
        l.set_empty(folders.is_empty());
        l.set_folders(ModelRc::new(VecModel::from(folders)));
        l.set_scanning(scanning);
        l.set_status(if scanning { format!("Scanning… {done} / {total}") } else { format!("{} tracks indexed", grouped(tracks as usize)) }.into());
        local_tab();
    });
}

fn local_tab() {
    let ui = win();
    let l = ui.global::<Local>();
    let core = app().core().clone();
    match l.get_tab() {
        0 => {
            let sort = LOCAL_SORTS.get(l.get_sort().max(0) as usize).copied().unwrap_or("alphabeticalByArtist").to_string();
            shell::blocking(move || cmd::local_albums(&core, Some(sort)), |v| {
                let cards: Vec<Card> = v.as_array().map(|a| a.iter().filter_map(Card::album).collect()).unwrap_or_default();
                LOCAL.with(|x| x.borrow_mut().0 = cards);
                local_filter();
            });
        }
        1 => {
            shell::blocking(move || cmd::local_artists(&core), |v| {
                let cards: Vec<Card> = v.as_array().map(|a| a.iter().filter_map(Card::artist).collect()).unwrap_or_default();
                LOCAL.with(|x| x.borrow_mut().1 = cards);
                local_filter();
            });
        }
        _ => {
            shell::blocking(move || cmd::local_tracks(&core), |v| {
                let t = tracks_of(Some(&v));
                LOCAL.with(|x| x.borrow_mut().2 = t.clone());
                lists::set_tracks("local", t, Opts::default());
                local_filter();
            });
        }
    }
}

fn local_filter() {
    let ui = win();
    let l = ui.global::<Local>();
    let f = l.get_filter().to_lowercase();
    let (albums, artists, tracks) = LOCAL.with(|x| x.borrow().clone());
    let a: Vec<Card> = albums.into_iter().filter(|c| f.is_empty() || format!("{} {}", c.title, c.sub).to_lowercase().contains(&f)).collect();
    let r: Vec<Card> = artists.into_iter().filter(|c| f.is_empty() || c.title.to_lowercase().contains(&f)).collect();
    l.set_albums(a.len() as i32);
    l.set_artists(r.len() as i32);
    lists::set_cards("local:albums", a);
    lists::set_cards("local:artists", r);
    let order: Vec<u32> = tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| f.is_empty() || format!("{} {} {}", t.title, t.artist, t.album).to_lowercase().contains(&f))
        .map(|(i, _)| i as u32)
        .collect();
    let n = order.len();
    lists::set_order("local", order);
    l.set_rows(n as i32);
}

/// Pick a folder with the desktop's dialog (zenity / kdialog), or type a path.
fn pick_folder(done: impl FnOnce(Option<String>) + 'static) {
    shell::blocking(
        || {
            let tries: [(&str, &[&str]); 2] = [("zenity", &["--file-selection", "--directory", "--title=Add music folders"]), ("kdialog", &["--getexistingdirectory", "~"])];
            for (bin, args) in tries {
                if let Ok(o) = std::process::Command::new(bin).args(args).output() {
                    let p = String::from_utf8_lossy(&o.stdout).trim().to_string();
                    return Ok(if o.status.success() && !p.is_empty() { Some(p) } else { None });
                }
            }
            Err(())
        },
        |r| match r {
            Ok(p) => done(p),
            Err(()) => shell::prompt_text("Add music folder (full path)", "", "Add", done),
        },
    );
}

fn set_folders(f: impl FnOnce(&mut Vec<String>)) {
    let core = app().core().clone();
    let mut folders: Vec<String> = serde_json::to_value(cmd::local_status(&core))
        .ok()
        .and_then(|v| v.get("folders").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()))
        .unwrap_or_default();
    f(&mut folders);
    folders.dedup();
    cmd::local_set_folders(&core, folders);
    load_local();
}

// ---------------------------------------------------------------- install

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    let h = ui.global::<Home>();
    h.on_random_mix(random_mix);
    h.on_see_all(|| ui_nav("albums"));

    let al = ui.global::<Albums>();
    al.set_shelf(crate::prefs::get("blackbird-albums-shelf").as_deref() != Some("off"));
    al.set_shelf_h(crate::prefs::get("blackbird-albums-shelf-h").and_then(|s| s.parse().ok()).unwrap_or(300.0));
    al.on_set_sort(|i| {
        ALB.with(|a| a.borrow_mut().sort = i.max(0) as usize);
        win().global::<Albums>().set_sort(i);
        reset_albums();
    });
    al.on_more(|| more_albums(GEN.with(|g| g.borrow().get("albums").copied().unwrap_or(0))));
    al.on_set_shelf(|on| {
        win().global::<Albums>().set_shelf(on);
        crate::prefs::set("blackbird-albums-shelf", if on { "on" } else { "off" });
    });
    al.on_set_shelf_h(|h| crate::prefs::set("blackbird-albums-shelf-h", (h.round() as i64).to_string()));
    al.on_cf_centered(cf_centered);
    al.on_cf_play(|i, shuffle| {
        let Some(c) = lists::card_at("albums", i.max(0) as usize) else { return };
        super::fetch::album(&c.id, move |r| match r {
            Ok((_, s)) if shuffle => super::play_shuffled(s, None),
            Ok((_, s)) => cmd::play_queue(app().core(), songs(&s), 0, None),
            Err(e) => toast(e),
        });
    });

    let s = ui.global::<Songs>();
    s.on_set_filter(|f| {
        win().global::<Songs>().set_filter(f.clone());
        SONGS.with(|s| {
            let mut s = s.borrow_mut();
            s.filter = f.to_string();
            s.gen += 1;
        });
        let g = SONGS.with(|s| s.borrow().gen);
        // Typing stays quick on big libraries: filter once it pauses.
        shell::later(120, move || {
            if SONGS.with(|s| s.borrow().gen) == g {
                apply_songs();
                win().global::<Songs>().set_reset(win().global::<Songs>().get_reset() + 1);
            }
        });
    });
    s.on_set_sort(|i| {
        let i = i.max(0) as usize;
        SONGS.with(|s| s.borrow_mut().sort = i);
        win().global::<Songs>().set_sort(i as i32);
        crate::prefs::set("blackbird-songs-sort", SONG_SORTS[i]);
        apply_songs();
        win().global::<Songs>().set_reset(win().global::<Songs>().get_reset() + 1);
    });
    s.on_play(|| {
        let list = lists::shown("songs");
        cmd::play_queue(app().core(), songs(&list[..list.len().min(1000)]), 0, None);
    });
    s.on_shuffle(|| super::play_shuffled(lists::shown("songs"), Some(500)));

    let a = ui.global::<Artists>();
    a.on_set_filter(|f| {
        win().global::<Artists>().set_filter(f);
        artists_layout();
        let ui = win();
        ui.global::<Artists>().set_reset(ui.global::<Artists>().get_reset() + 1);
    });
    a.on_set_sort(|i| {
        win().global::<Artists>().set_sort(i);
        crate::prefs::set("blackbird-artists-sort", if i == 1 { "albums" } else { "az" });
        artists_layout();
    });
    a.on_set_view(|i| {
        win().global::<Artists>().set_view(i);
        crate::prefs::set("blackbird-artists-view", if i == 1 { "list" } else { "cards" });
    });
    a.on_set_size(|v| {
        win().global::<Artists>().set_size(v);
        crate::prefs::set("blackbird-artists-size", (v.round() as i64).to_string());
    });
    a.on_set_cols(|cols, cw| {
        let changed = ART.with(|s| {
            let mut s = s.borrow_mut();
            let c = s.cols != cols.max(1) as usize || (s.cw - cw).abs() > 0.5;
            s.cols = cols.max(1) as usize;
            s.cw = cw;
            c
        });
        if changed {
            artists_layout();
        }
    });
    a.on_row(|i, _| artist_row(i.max(0) as usize));
    a.on_row_y(|i, _| ART.with(|s| s.borrow().ys.get(i.max(0) as usize).copied().unwrap_or(0.0)));
    a.on_row_at(|y, _| {
        ART.with(|s| {
            let s = s.borrow();
            if s.rows.is_empty() {
                return 0;
            }
            let i = s.ys.partition_point(|&v| v <= y);
            (i.saturating_sub(1)).min(s.rows.len() - 1) as i32
        })
    });
    a.on_item(|i, px, _| artist_item(i.max(0) as usize, px));
    a.on_letter_y(|l, _| {
        ART.with(|s| {
            let s = s.borrow();
            let Some(li) = s.letters.iter().position(|x| x.as_str() == l.as_str()) else { return 0.0 };
            let mut seen = 0;
            for (ri, r) in s.rows.iter().enumerate() {
                if matches!(r, ARow::Head) {
                    if seen == li {
                        return s.ys[ri];
                    }
                    seen += 1;
                }
            }
            0.0
        })
    });
    a.on_letter_index(|l, _| ART.with(|s| s.borrow().letters.iter().position(|x| x.as_str() == l.as_str()).map(|i| i as i32).unwrap_or(-1)));
    a.on_letter_at(|y, _| {
        ART.with(|s| {
            let s = s.borrow();
            let mut cur = s.letters.first().cloned().unwrap_or_default();
            let mut seen = 0;
            for (ri, r) in s.rows.iter().enumerate() {
                if matches!(r, ARow::Head) {
                    if s.ys[ri] <= y {
                        cur = s.letters.get(seen).cloned().unwrap_or_default();
                    } else {
                        break;
                    }
                    seen += 1;
                }
            }
            cur.into()
        })
    });
    a.on_open(|i| {
        if let Some(c) = artist_at(i.max(0) as usize) {
            ui_nav_to("artist", &c.id);
        }
    });
    a.on_shuffle(|i| {
        if let Some(c) = artist_at(i.max(0) as usize) {
            lists::card_play(&Card { kind: Kind::Artist, id: c.id, ..Default::default() });
        }
    });
    a.on_menu(|i, x, y| {
        if let Some(c) = artist_at(i.max(0) as usize) {
            super::menu::open(x, y, super::menu::Target { artist: Some((c.id, c.name)), ..Default::default() });
        }
    });

    let d = ui.global::<Detail>();
    d.on_play(|| detail_action("play"));
    d.on_shuffle(|| detail_action("shuffle"));
    d.on_radio(|| detail_action("radio"));
    d.on_add_to_queue(|| detail_action("queue"));
    d.on_mix_into_queue(|| detail_action("mix"));
    d.on_download(|| detail_action("download"));
    d.on_fix_metadata(|| {
        let ui = win();
        let id = ui.global::<Detail>().get_id();
        ui.global::<Nav>().invoke_navigate_to("metadata".into(), id);
    });
    d.on_rename(|| {
        let ui = win();
        let d = ui.global::<Detail>();
        let (id, name) = (d.get_id().to_string(), d.get_title().to_string());
        let old = name.clone();
        shell::prompt_text("Rename playlist", &old, "Save", move |n| {
            if let Some(n) = n.filter(|n| *n != name) {
                let id2 = id.clone();
                super::playlists::rename(&id, &n, move || playlist_changed(&id2));
            }
        });
    });
    d.on_more(detail_menu);
    d.on_menu(detail_menu);
    d.on_set_artist_mode(|m| {
        win().global::<Detail>().set_artist_mode(m);
        crate::prefs::set("blackbird-artist-view", if m == 1 { "grid" } else { "discography" });
    });
    d.on_set_newest_first(|on| {
        win().global::<Detail>().set_newest_first(on);
        crate::prefs::set("blackbird-artist-order", if on { "newest" } else { "oldest" });
        artist_order();
    });
    d.on_open_artist(|| {
        let id = win().global::<Detail>().get_artist_id().to_string();
        if !id.is_empty() {
            ui_nav_to("artist", &id);
        }
    });
    let disco = ui.global::<Disco>();
    disco.on_block(|i, px, _| disco_block(i.max(0) as usize, px));
    disco.on_block_at(|y, _| disco_at(y));
    disco.on_open(|i| {
        let id = ARTIST.with(|s| s.borrow().full.get(i.max(0) as usize).and_then(|f| f.0.get("id").and_then(Value::as_str).map(String::from)));
        if let Some(id) = id {
            ui_nav_to("album", &id);
        }
    });
    disco.on_play(|i| {
        let s = ARTIST.with(|s| s.borrow().full.get(i.max(0) as usize).map(|f| f.1.clone()));
        if let Some(s) = s {
            cmd::play_queue(app().core(), songs(&s), 0, None);
        }
    });
    disco.on_menu(|i, x, y| {
        let c = ARTIST.with(|s| s.borrow().full.get(i.max(0) as usize).and_then(|f| Card::album(&f.0)));
        if let Some(c) = c {
            lists::card_menu(&c, x, y);
        }
    });

    ui.global::<crate::Playlists>().on_create(|| {
        shell::prompt_text("New playlist", "", "Create", |name| {
            if let Some(name) = name {
                super::playlists::create(&name, &[], |id| {
                    if let Some(id) = id {
                        ui_nav_to("playlist", &id);
                    }
                });
            }
        });
    });
    ui.global::<Favorites>().on_play_all(|| {
        let s = lists::all("fav");
        cmd::play_queue(app().core(), songs(&s), 0, None);
    });

    let l = ui.global::<Local>();
    l.on_set_tab(|t| {
        win().global::<Local>().set_tab(t);
        local_tab();
    });
    l.on_set_sort(|s| {
        win().global::<Local>().set_sort(s);
        local_tab();
    });
    l.on_set_filter(|f| {
        win().global::<Local>().set_filter(f);
        local_filter();
    });
    {
        let core = ctx.core.clone();
        l.on_shuffle_all(move || {
            let core = core.clone();
            shell::blocking(move || cmd::local_tracks(&core), |v| super::play_shuffled(tracks_of(Some(&v)), None));
        });
    }
    l.on_play_all(|| {
        let s = lists::shown("local");
        cmd::play_queue(app().core(), songs(&s), 0, None);
    });
    l.on_add_folder(|| {
        pick_folder(|p| {
            if let Some(p) = p {
                set_folders(|f| f.push(p));
            }
        })
    });
    l.on_remove_folder(|p| set_folders(|f| f.retain(|x| x.as_str() != p.as_str())));
    {
        let core = ctx.core.clone();
        l.on_rescan(move || cmd::local_rescan(&core));
    }
    l.on_set_show_folders(|on| win().global::<Local>().set_show_folders(on));
    ctx.hub.on("local-scan", |v| {
        let ui = win();
        let l = ui.global::<Local>();
        let (done, total) = (v.get("done").and_then(Value::as_u64).unwrap_or(0), v.get("total").and_then(Value::as_u64).unwrap_or(0));
        l.set_scanning(done < total);
        if done < total {
            l.set_status(format!("Scanning… {done} / {total}").into());
        }
    });
    ctx.hub.on("local-changed", |_| {
        let r = win().global::<Nav>().get_route();
        if r == "local" || !app().st.borrow().server {
            load_local();
        }
    });
}

fn ui_nav(route: &str) {
    win().global::<Nav>().invoke_navigate(route.into());
}

fn ui_nav_to(route: &str, param: &str) {
    win().global::<Nav>().invoke_navigate_to(route.into(), param.into());
}
