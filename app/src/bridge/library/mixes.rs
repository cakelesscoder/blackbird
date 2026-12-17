//! Genres and Eras (views/Genres.tsx, views/Eras.tsx): pick a genre or a period, widen or narrow
//! it, play a mix Auto DJ keeps to, or browse its songs.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use serde_json::{json, Value};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use blackbird_core::commands as cmd;

use super::lists::{self, Opts};
use super::model::{grouped, plural, tracks_of, T};
use crate::bridge::player::with_pv;
use crate::bridge::shell::{self, api, app, toast};
use crate::ctx::Ctx;
use crate::{AppWindow, EraBar, EraCover, EraDecade, EraMonth, Eras, GenreChip, GenreFamily, Genres};

fn win() -> AppWindow {
    app().ui()
}

// ================================================================ genres

const WIDTHS: [(&str, &str); 5] = [
    ("Just this genre", "only songs tagged exactly this"),
    ("Close subgenres", "its parent, children and sibling subgenres (Deep House → Tech House, House)"),
    ("Whole family", "everything in the same family (Deep House → Techno, Trance, Drum & Bass…)"),
    ("Neighbouring styles", "plus families that blend well with it (Electronic → Pop, Hip Hop)"),
    ("Anything", "the whole library"),
];
const DIST: [&str; 5] = ["same genre", "close subgenre", "same family", "neighbouring style", "far"];

#[derive(Clone)]
struct Genre {
    name: String,
    songs: u64,
}

#[derive(Default)]
struct GenresSt {
    genres: Option<Vec<Genre>>,
    /// name -> (tree key, family, style)
    info: BTreeMap<String, (String, Option<String>, Option<String>)>,
    dist: Option<Vec<u8>>,
    seed: Option<String>,
    width: u8,
    filter: String,
}

thread_local! {
    static G: RefCell<GenresSt> = RefCell::new(GenresSt { width: 1, ..Default::default() });
}

pub fn open_genres(param: &str) {
    let focus = with_pv(|p| p.genre_focus.clone());
    let saved_w = crate::prefs::get("blackbird-genre-width").and_then(|w| w.parse::<u8>().ok()).filter(|w| *w <= 4).unwrap_or(1);
    let seed = if !param.is_empty() {
        Some(param.to_string())
    } else {
        G.with(|g| g.borrow().seed.clone()).or(focus.as_ref().map(|f| f.seed.clone())).or(crate::prefs::get("blackbird-genre-seed"))
    };
    let width = match &focus {
        Some(f) if param.is_empty() || param == f.seed => f.width,
        _ => G.with(|g| if g.borrow().genres.is_some() { g.borrow().width } else { saved_w }),
    };
    G.with(|g| {
        let mut g = g.borrow_mut();
        if g.seed != seed {
            g.dist = None;
        }
        g.seed = seed.filter(|s| !s.is_empty());
        g.width = width;
    });
    if G.with(|g| g.borrow().genres.is_none()) {
        let u = win();
        let gl = u.global::<Genres>();
        gl.set_loading(true);
        gl.set_error("".into());
        api("getGenres", json!({}), |r| match r {
            Ok(v) => {
                let list: Vec<Genre> = v
                    .pointer("/genres/genre")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| Some(Genre { name: x.get("value")?.as_str()?.to_string(), songs: x.get("songCount").and_then(Value::as_u64).unwrap_or(0) }))
                            .filter(|g| g.songs > 0)
                            .collect()
                    })
                    .unwrap_or_default();
                let info = cmd::genre_info(list.iter().map(|g| g.name.clone()).collect());
                G.with(|g| {
                    let mut g = g.borrow_mut();
                    g.info = info;
                    g.genres = Some(list);
                });
                win().global::<Genres>().set_loading(false);
                genres_changed();
            }
            Err(e) => {
                let u = win();
                let gl = u.global::<Genres>();
                gl.set_loading(false);
                gl.set_error(e.into());
            }
        });
    } else {
        genres_changed();
    }
}

fn chip(name: &str, count: String, on: bool, d: i32, wide: bool, tip: String) -> GenreChip {
    GenreChip { name: name.into(), count: count.into(), on, d, wide, tip: tip.into() }
}

/// Everything shown on the Genres page, from the state.
fn genres_changed() {
    let u = win();
    let gl = u.global::<Genres>();
    // Distances for the picked genre.
    let need = G.with(|g| {
        let g = g.borrow();
        g.seed.is_some() && g.dist.is_none() && g.genres.is_some()
    });
    if need {
        let (seed, names) = G.with(|g| {
            let g = g.borrow();
            (g.seed.clone().unwrap(), g.genres.as_ref().unwrap().iter().map(|x| x.name.clone()).collect::<Vec<_>>())
        });
        let d = cmd::genre_distances(seed.clone(), names);
        let missing = G.with(|g| !g.borrow().info.contains_key(&seed));
        let extra = if missing { cmd::genre_info(vec![seed.clone()]) } else { Default::default() };
        G.with(|g| {
            let mut g = g.borrow_mut();
            g.dist = Some(d);
            g.info.extend(extra);
        });
    }
    let focus = with_pv(|p| p.genre_focus.clone());
    let radio = with_pv(|p| p.radio);
    G.with(|g| {
        let g = g.borrow();
        let Some(genres) = &g.genres else { return };
        gl.set_total(genres.len() as i32);
        // Families in tree order, genres along the tree inside them.
        let q = g.filter.trim().to_lowercase();
        let mut sorted: Vec<&Genre> = genres.iter().filter(|x| q.is_empty() || x.name.to_lowercase().contains(&q)).collect();
        let key = |x: &Genre| g.info.get(&x.name).map(|i| i.0.clone()).unwrap_or_else(|| "~".into());
        sorted.sort_by(|a, b| key(a).cmp(&key(b)).then_with(|| a.name.cmp(&b.name)));
        let mut fams: Vec<(String, Vec<&Genre>, BTreeMap<String, (u64, usize)>)> = Vec::new();
        for x in sorted {
            let fam = g.info.get(&x.name).and_then(|i| i.1.clone()).unwrap_or_else(|| "Other".into());
            let at = match fams.iter().position(|f| f.0 == fam) {
                Some(i) => i,
                None => {
                    fams.push((fam.clone(), Vec::new(), BTreeMap::new()));
                    fams.len() - 1
                }
            };
            fams[at].1.push(x);
            if let Some(st) = g.info.get(&x.name).and_then(|i| i.2.clone()) {
                let e = fams[at].2.entry(st).or_default();
                e.0 += x.songs;
                e.1 += 1;
            }
        }
        fams.sort_by_key(|f| f.0 == "Other");
        let seed = g.seed.clone().unwrap_or_default();
        let families: Vec<GenreFamily> = fams
            .iter()
            .map(|(name, list, styles)| {
                let mut wide = Vec::new();
                if name != "Other" && q.is_empty() {
                    wide.push(chip(&format!("All {name}"), plural(list.len(), "genre", "genres"), seed == *name, -1, true, format!("Everything in {name}")));
                    for (st, (_, tags)) in styles {
                        if *tags > 1 || !list.iter().any(|x| x.name == *st) {
                            wide.push(chip(st, plural(*tags, "genre", "genres"), seed == *st, -1, true, format!("{st} and everything under it")));
                        }
                    }
                }
                let chips = list.iter().map(|x| chip(&x.name, x.songs.to_string(), x.name == seed, -1, false, String::new())).collect::<Vec<_>>();
                GenreFamily { name: name.to_uppercase().into(), wide: ModelRc::new(VecModel::from(wide)), chips: ModelRc::new(VecModel::from(chips)) }
            })
            .collect();
        gl.set_families(ModelRc::new(VecModel::from(families)));
        gl.set_filter(g.filter.as_str().into());

        // The mixer.
        gl.set_seed(seed.as_str().into());
        gl.set_width(g.width as i32);
        if let Some(i) = g.info.get(&seed) {
            gl.set_seed_info(
                if i.1.is_none() {
                    "Not on the genre tree: matches by name".to_string()
                } else if i.1.as_deref() == Some(&seed) {
                    "Genre family".to_string()
                } else {
                    [i.2.clone().filter(|s| *s != seed), i.1.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ")
                }
                .into(),
            );
        } else {
            gl.set_seed_info("".into());
        }
        let dist = g.dist.clone().unwrap_or_default();
        let covers = dist.iter().filter(|&&d| d == 0).count();
        let wide = !seed.is_empty() && (covers > 1 || !genres.iter().any(|x| x.name == seed));
        let mut labels: Vec<SharedString> = WIDTHS.iter().map(|w| w.0.into()).collect();
        let mut hint = WIDTHS.get(g.width as usize).map(|w| w.1.to_string()).unwrap_or_default();
        if wide {
            labels[0] = format!("All of {seed}").into();
            if g.width == 0 {
                hint = format!("every genre filed under it ({covers})");
            }
        }
        gl.set_width_labels(ModelRc::new(VecModel::from(labels)));
        gl.set_width_hint(hint.into());
        let mut matched: Vec<(&Genre, u8)> = genres.iter().zip(dist.iter().copied()).filter(|(_, d)| *d <= g.width).collect();
        matched.sort_by(|a, b| a.1.cmp(&b.1).then(b.0.songs.cmp(&a.0.songs)));
        let total: u64 = matched.iter().map(|m| m.0.songs).sum();
        gl.set_matched_note(if g.dist.is_none() && !seed.is_empty() { "Finding related genres…".into() } else { "".into() });
        let shown: Vec<GenreChip> = matched
            .iter()
            .take(60)
            .map(|(x, d)| chip(&x.name, x.songs.to_string(), false, *d as i32, false, format!("{} songs · {}", x.songs, DIST.get(*d as usize).unwrap_or(&DIST[4]))))
            .collect();
        gl.set_matched(ModelRc::new(VecModel::from(shown)));
        gl.set_matched_more(if matched.len() > 60 { format!("+{} more", matched.len() - 60).into() } else { "".into() });
        gl.set_covered(wide);
        gl.set_summary(format!("{} · {}{} songs", plural(matched.len(), "genre", "genres"), if matched.len() > 1 { "up to " } else { "" }, grouped(total as usize)).into());
        gl.set_radio_off(!radio);
        if !radio {
            let built = gl.get_rows();
            let _ = built;
            gl.set_radio_note("Radio is off: the mix stops after its songs.".into());
        }
        gl.set_focus_text(
            focus
                .map(|f| {
                    format!(
                        "Auto DJ is keeping to {} · {} ({} genre{})",
                        f.seed,
                        if f.width == 0 && f.genres.len() > 1 { "all of it".to_string() } else { WIDTHS.get(f.width as usize).map(|w| w.0.to_lowercase()).unwrap_or_default() },
                        f.genres.len(),
                        if f.genres.len() == 1 { "" } else { "s" }
                    )
                })
                .unwrap_or_default()
                .into(),
        );
        // Remember the pick.
        match &g.seed {
            Some(s) => crate::prefs::set("blackbird-genre-seed", s.as_str()),
            None => crate::prefs::set("blackbird-genre-seed", ""),
        }
        crate::prefs::set("blackbird-genre-width", g.width.to_string());
    });
}

fn pick(name: &str, width: Option<u8>) {
    G.with(|g| {
        let mut g = g.borrow_mut();
        g.seed = Some(name.to_string());
        g.dist = None;
        if let Some(w) = width {
            g.width = w;
        }
    });
    let u = win();
    u.global::<Genres>().set_browsing(false);
    genres_changed();
}

// ================================================================ eras

#[derive(Clone)]
struct EraAlbum {
    id: String,
    name: String,
    artist: String,
    cover: String,
    songs: u64,
    y: i32,
    m: Option<i32>,
}

#[derive(Default)]
struct ErasSt {
    albums: Option<Vec<EraAlbum>>,
    undated: usize,
    loading: bool,
    /// Months from year 0: y * 12 + (m - 1).
    range: Option<(i32, i32)>,
    year: Option<i32>,
    loose: bool,
    drag_from: Option<i32>,
}

thread_local! {
    static E: RefCell<ErasSt> = RefCell::new(ErasSt::default());
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTHS_LONG: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn ym(y: i32, m: i32) -> i32 {
    y * 12 + (m - 1)
}
fn y_of(v: i32) -> i32 {
    v.div_euclid(12)
}
fn m_of(v: i32) -> i32 {
    v.rem_euclid(12) + 1
}

fn south() -> bool {
    match crate::prefs::get("blackbird-hemisphere").as_deref() {
        Some("south") => true,
        Some("north") => false,
        _ => {
            let tz = std::env::var("TZ").ok().or_else(|| std::fs::read_link("/etc/localtime").ok().map(|p| p.to_string_lossy().to_string())).unwrap_or_default();
            ["Australia", "Antarctica", "Pacific/Auckland", "Pacific/Chatham", "Pacific/Fiji", "America/Sao_Paulo", "America/Argentina", "America/Buenos_Aires", "America/Santiago", "America/Montevideo", "Africa/Johannesburg", "Africa/Maputo", "Africa/Harare", "Indian/Mauritius"]
                .iter()
                .any(|z| tz.contains(z))
        }
    }
}

/// The four seasons around year `y` (the one spanning New Year runs Dec (y-1) – Feb y).
fn seasons(y: i32, south: bool) -> [(String, String, (i32, i32)); 4] {
    let n = if south { ["Summer", "Autumn", "Winter", "Spring"] } else { ["Winter", "Spring", "Summer", "Autumn"] };
    [
        (n[0].into(), format!("{} {}–{:02}", n[0], y - 1, y % 100), (ym(y - 1, 12), ym(y, 2))),
        (n[1].into(), format!("{} {y}", n[1]), (ym(y, 3), ym(y, 5))),
        (n[2].into(), format!("{} {y}", n[2]), (ym(y, 6), ym(y, 8))),
        (n[3].into(), format!("{} {y}", n[3]), (ym(y, 9), ym(y, 11))),
    ]
}

fn range_label(r: (i32, i32), south: bool) -> String {
    let (fy, fm, ty, tm) = (y_of(r.0), m_of(r.0), y_of(r.1), m_of(r.1));
    if fm == 1 && tm == 12 {
        if fy == ty {
            return fy.to_string();
        }
        if fy % 10 == 0 && ty == fy + 9 {
            return format!("{fy}s");
        }
        return format!("{fy}–{ty}");
    }
    if r.0 == r.1 {
        return format!("{} {fy}", MONTHS_LONG[(fm - 1) as usize]);
    }
    for y in [ty, ty + 1] {
        if let Some(s) = seasons(y, south).iter().find(|s| s.2 == r) {
            return s.1.clone();
        }
    }
    if fy == ty {
        format!("{}–{} {fy}", MONTHS[(fm - 1) as usize], MONTHS[(tm - 1) as usize])
    } else {
        format!("{} {fy} – {} {ty}", MONTHS[(fm - 1) as usize], MONTHS[(tm - 1) as usize])
    }
}

/// When an album first came out: the original release date wins, a month only from a date in
/// that same year.
fn dated(a: &Value) -> Option<EraAlbum> {
    let n = |v: Option<&Value>, k: &str| v.and_then(|x| x.get(k)).and_then(Value::as_i64).unwrap_or(0) as i32;
    let (orig, rel) = (a.get("originalReleaseDate"), a.get("releaseDate"));
    let y = [n(orig, "year"), n(rel, "year"), a.get("year").and_then(Value::as_i64).unwrap_or(0) as i32].into_iter().find(|&y| y > 0)?;
    let m = if n(orig, "year") == y && n(orig, "month") > 0 {
        Some(n(orig, "month"))
    } else if n(rel, "year") == y && n(rel, "month") > 0 {
        Some(n(rel, "month"))
    } else {
        None
    };
    let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Some(EraAlbum {
        id: s("id"),
        name: if a.get("name").is_some() { s("name") } else { s("album") },
        artist: if a.get("displayArtist").is_some() { s("displayArtist") } else { s("artist") },
        cover: s("coverArt"),
        songs: a.get("songCount").and_then(Value::as_u64).unwrap_or(0),
        y,
        m,
    })
}

pub fn open_eras() {
    let u = win();
    let e = u.global::<Eras>();
    e.set_hemi(if south() { 1 } else { 0 });
    if E.with(|x| x.borrow().albums.is_none()) {
        if E.with(|x| x.borrow().range.is_none()) {
            let saved: Option<(i32, i32)> = crate::prefs::get_json("blackbird-era-range").and_then(|v| Some((v.get("from")?.as_i64()? as i32, v.get("to")?.as_i64()? as i32)));
            E.with(|x| {
                let mut x = x.borrow_mut();
                x.range = saved;
                x.year = saved.map(|r| y_of(r.1));
            });
        }
        load_eras();
    } else {
        eras_changed();
    }
}

fn load_eras() {
    if E.with(|x| std::mem::replace(&mut x.borrow_mut().loading, true)) {
        return;
    }
    let u = win();
    let e = u.global::<Eras>();
    e.set_loading(true);
    e.set_error("".into());
    page(0, Vec::new(), 0);
}

fn page(off: usize, mut got: Vec<EraAlbum>, mut undated: usize) {
    api("getAlbumList2", json!({ "type": "alphabeticalByName", "size": 500, "offset": off }), move |r| match r {
        Ok(v) => {
            let list = v.pointer("/albumList2/album").and_then(Value::as_array).cloned().unwrap_or_default();
            for a in &list {
                match dated(a) {
                    Some(d) => got.push(d),
                    None => undated += 1,
                }
            }
            if list.len() < 500 {
                E.with(|x| {
                    let mut x = x.borrow_mut();
                    x.albums = Some(got);
                    x.undated = undated;
                    x.loading = false;
                });
                win().global::<Eras>().set_loading(false);
                eras_changed();
            } else {
                page(off + 500, got, undated);
            }
        }
        Err(err) => {
            E.with(|x| x.borrow_mut().loading = false);
            let u = win();
            let e = u.global::<Eras>();
            e.set_loading(false);
            e.set_error(err.into());
        }
    });
}

struct YearInfo {
    songs: u64,
    albums: usize,
    months: [u64; 12],
    undated: u64,
}

fn years(albums: &[EraAlbum]) -> BTreeMap<i32, YearInfo> {
    let mut by: BTreeMap<i32, YearInfo> = BTreeMap::new();
    for a in albums {
        let e = by.entry(a.y).or_insert(YearInfo { songs: 0, albums: 0, months: [0; 12], undated: 0 });
        e.songs += a.songs;
        e.albums += 1;
        match a.m {
            Some(m) if (1..=12).contains(&m) => e.months[(m - 1) as usize] += a.songs,
            _ => e.undated += a.songs,
        }
    }
    by
}

/// Albums in the range: those with a month inside it, and (whole years, or if asked) those from
/// a year in it whose month isn't known. Also how many such loose ones there are.
fn picked(albums: &[EraAlbum], r: (i32, i32), loose: bool) -> (Vec<EraAlbum>, usize) {
    let mut n = 0;
    let mut out: Vec<EraAlbum> = albums
        .iter()
        .filter(|a| {
            if let Some(m) = a.m {
                let v = ym(a.y, m);
                return v >= r.0 && v <= r.1;
            }
            let in_year = a.y >= y_of(r.0) && a.y <= y_of(r.1);
            let whole = (a.y > y_of(r.0) || m_of(r.0) == 1) && (a.y < y_of(r.1) || m_of(r.1) == 12);
            if in_year && !whole {
                n += 1;
            }
            in_year && (whole || loose)
        })
        .cloned()
        .collect();
    out.sort_by(|x, y| x.y.cmp(&y.y).then(x.m.unwrap_or(13).cmp(&y.m.unwrap_or(13))).then_with(|| x.artist.to_lowercase().cmp(&y.artist.to_lowercase())));
    (out, n)
}

fn eras_changed() {
    let u = win();
    let e = u.global::<Eras>();
    let south = south();
    let focus = with_pv(|p| p.era_focus.clone());
    e.set_focus_text(
        focus.map(|f| format!("Auto DJ is keeping to {} ({} album{})", f.label, f.album_count, if f.album_count == 1 { "" } else { "s" })).unwrap_or_default().into(),
    );
    E.with(|x| {
        let x = x.borrow();
        let Some(albums) = &x.albums else { return };
        e.set_summary(format!("{} dated albums{}", grouped(albums.len()), if x.undated > 0 { format!(" · {} without a date", x.undated) } else { String::new() }).into());
        let ys = years(albums);
        let real: Vec<i32> = ys.keys().copied().filter(|&y| y > 1800 && y < 2200).collect();
        let (Some(&lo), Some(&hi)) = (real.iter().min(), real.iter().max()) else {
            e.set_empty(true);
            e.set_bars(ModelRc::default());
            return;
        };
        e.set_empty(false);
        let min = lo.div_euclid(10) * 10;
        let peak = ys.values().map(|v| v.songs).max().unwrap_or(1).max(1) as f64;
        let in_range = |v: i32| x.range.is_some_and(|r| v >= r.0 && v <= r.1);
        let bars: Vec<EraBar> = (min..=hi)
            .map(|y| {
                let info = ys.get(&y);
                let on = in_range(ym(y, 1)) || in_range(ym(y, 12)) || x.range.is_some_and(|r| r.0 <= ym(y, 1) && r.1 >= ym(y, 12));
                EraBar {
                    year: y,
                    h: info.map(|i| ((i.songs as f64 / peak).sqrt()).max(0.04) as f32).unwrap_or(0.0),
                    on,
                    focus: x.year == Some(y),
                    tip: match info {
                        Some(i) => format!("{y}: {} songs on {}", i.songs, plural(i.albums, "album", "albums")),
                        None => format!("{y}: nothing"),
                    }
                    .into(),
                }
            })
            .collect();
        // In place: the timeline's touch area and hover stay put while a drag changes the pick.
        sync(e.get_bars(), bars, |m| e.set_bars(m));
        let decades: Vec<EraDecade> = (min..=hi)
            .step_by(10)
            .map(|d| EraDecade { label: format!("{d}s").into(), start: d - min, span: (hi - d + 1).min(10), on: x.range == Some((ym(d, 1), ym(d + 9, 12))) })
            .collect();
        sync(e.get_decades(), decades, |m| e.set_decades(m));
        // The year's months and seasons.
        match x.year.and_then(|y| ys.get(&y).map(|i| (y, i))) {
            Some((y, info)) => {
                e.set_year(y);
                e.set_year_info(format!("{} songs{}", info.songs, if info.undated > 0 { format!(" · {} on albums without a month", info.undated) } else { String::new() }).into());
                let mut chips = vec![GenreChip {
                    name: format!("All of {y}").into(),
                    count: info.songs.to_string().into(),
                    on: x.range == Some((ym(y, 1), ym(y, 12))),
                    d: -1,
                    wide: true,
                    tip: "".into(),
                }];
                for s in seasons(y, south) {
                    let n: u64 = [s.2 .0, s.2 .0 + 1, s.2 .1].iter().map(|&v| ys.get(&y_of(v)).map(|i| i.months[(m_of(v) - 1) as usize]).unwrap_or(0)).sum();
                    chips.push(GenreChip {
                        name: s.1.into(),
                        count: n.to_string().into(),
                        on: x.range == Some(s.2),
                        d: -1,
                        wide: true,
                        tip: format!("{}–{}", MONTHS[(m_of(s.2 .0) - 1) as usize], MONTHS[(m_of(s.2 .1) - 1) as usize]).into(),
                    });
                }
                sync(e.get_seasons(), chips, |m| e.set_seasons(m));
                let mp = info.months.iter().copied().max().unwrap_or(1).max(1) as f32;
                let months: Vec<EraMonth> = (0..12)
                    .map(|i| EraMonth {
                        label: MONTHS[i].into(),
                        h: info.months[i] as f32 / mp,
                        on: in_range(ym(y, i as i32 + 1)),
                        enabled: info.months[i] > 0,
                        tip: format!("{} {y}: {} songs (Shift-click to stretch the selection)", MONTHS_LONG[i], info.months[i]).into(),
                    })
                    .collect();
                sync(e.get_months(), months, |m| e.set_months(m));
            }
            None => e.set_year(0),
        }
        // The selection.
        match x.range {
            Some(r) => {
                e.set_has_range(true);
                let (list, loose) = picked(albums, r, x.loose);
                let songs: u64 = list.iter().map(|a| a.songs).sum();
                e.set_label(range_label(r, south).into());
                e.set_picked(format!("{} · {} songs", plural(list.len(), "album", "albums"), grouped(songs as usize)).into());
                let partial = !(m_of(r.0) == 1 && m_of(r.1) == 12);
                e.set_loose(if partial { loose as i32 } else { 0 });
                e.set_loose_on(x.loose);
                e.set_loose_text(
                    format!(
                        "Include {} from {} whose month isn't known",
                        plural(loose, "album", "albums"),
                        if y_of(r.0) == y_of(r.1) { y_of(r.0).to_string() } else { "those years".into() }
                    )
                    .into(),
                );
                let covers: Vec<EraCover> = list
                    .iter()
                    .take(24)
                    .map(|a| EraCover {
                        id: a.id.as_str().into(),
                        label: a.name.chars().take(2).collect::<String>().into(),
                        tip: format!("{} · {} · {}{}", a.name, a.artist, a.m.map(|m| format!("{} ", MONTHS[(m - 1).clamp(0, 11) as usize])).unwrap_or_default(), a.y).into(),
                        ..Default::default()
                    })
                    .collect();
                let model = Rc::new(VecModel::from(covers));
                e.set_covers(ModelRc::from(model.clone()));
                let px = (44.0 * app().scale()) as u32;
                for (i, a) in list.iter().take(24).enumerate() {
                    let m = model.clone();
                    let id = a.id.clone();
                    shell::cover_then(&a.cover, px, move |img| {
                        if let Some(mut c) = m.row_data(i) {
                            if c.id.as_str() == id {
                                c.cover = img;
                                c.has_cover = true;
                                m.set_row_data(i, c);
                            }
                        }
                    });
                }
                e.set_covers_more(if list.len() > 24 { format!("+{}", list.len() - 24).into() } else { "".into() });
                crate::prefs::set_json("blackbird-era-range", &json!({ "from": r.0, "to": r.1 }));
            }
            None => {
                e.set_has_range(false);
                crate::prefs::set("blackbird-era-range", "null");
            }
        }
    });
}

/// Show `new` in the model `cur`: row by row (only the rows that differ) when it's a VecModel of
/// the same length, so the elements built for its rows survive; otherwise a new model.
fn sync<V: Clone + PartialEq + 'static>(cur: ModelRc<V>, new: Vec<V>, set: impl FnOnce(ModelRc<V>)) {
    if let Some(vm) = cur.as_any().downcast_ref::<VecModel<V>>() {
        if vm.row_count() == new.len() {
            for (i, v) in new.into_iter().enumerate() {
                if vm.row_data(i).as_ref() != Some(&v) {
                    vm.set_row_data(i, v);
                }
            }
            return;
        }
    }
    set(ModelRc::new(VecModel::from(new)));
}

fn era_pick(r: (i32, i32), shift: bool) {
    E.with(|x| {
        let mut x = x.borrow_mut();
        x.range = Some(match (shift, x.range) {
            (true, Some(c)) => (c.0.min(r.0), c.1.max(r.1)),
            _ => r,
        });
    });
    let u = win();
    let e = u.global::<Eras>();
    e.set_browsing(false);
    eras_changed();
    // The view brings the mix box into sight (scrollIntoView, nearest, smooth).
    e.set_reveal(e.get_reveal() + 1);
}

/// Songs of `albums`, a few requests at a time, stopping at `enough` (if given).
fn album_songs(albums: Vec<String>, enough: Option<usize>, done: impl FnOnce(Vec<T>) + 'static) {
    let batch: Vec<String> = match enough {
        // Enough albums to make the songs wanted (about 10 songs an album), a few spare.
        Some(n) => albums.into_iter().take(n / 6 + 10).collect(),
        None => albums,
    };
    super::fetch::albums(batch, move |v| done(v.into_iter().flat_map(|(_, s)| s).collect()));
}

// ================================================================ install

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    let g = ui.global::<Genres>();
    g.on_set_filter(|f| {
        G.with(|g| g.borrow_mut().filter = f.to_string());
        genres_changed();
    });
    g.on_pick(|n| pick(&n, None));
    g.on_pick_wide(|n| pick(&n, Some(0)));
    g.on_deselect(|| {
        G.with(|g| {
            let mut g = g.borrow_mut();
            g.seed = None;
            g.dist = None;
        });
        let u = win();
        u.global::<Genres>().set_browsing(false);
        genres_changed();
    });
    g.on_set_width(|w| {
        let w = w.clamp(0, 4) as u8;
        if G.with(|g| g.borrow().width) == w {
            return;
        }
        G.with(|g| g.borrow_mut().width = w);
        win().global::<Genres>().set_browsing(false);
        genres_changed();
    });
    {
        let core = ctx.core.clone();
        g.on_play(move || {
            let (seed, width) = G.with(|g| (g.borrow().seed.clone(), g.borrow().width));
            let Some(seed) = seed else { return };
            win().global::<Genres>().set_busy(true);
            let c = core.clone();
            shell::spawn(async move { cmd::genre_mix(&c, seed, width, None).await }, |r| {
                let u = win();
                let gl = u.global::<Genres>();
                gl.set_busy(false);
                match r {
                    Ok(s) if s.is_empty() => toast("No songs found for that mix"),
                    Ok(s) => {
                        if !with_pv(|p| p.radio) {
                            gl.set_radio_note(format!("Radio is off: the mix stops after these {} songs.", s.len()).into());
                        }
                    }
                    Err(e) => toast(e),
                }
            });
        });
    }
    {
        let core = ctx.core.clone();
        g.on_browse(move || {
            let u = win();
            let gl = u.global::<Genres>();
            if gl.get_browsing() {
                gl.set_browsing(false);
                return;
            }
            let (seed, width) = G.with(|g| (g.borrow().seed.clone(), g.borrow().width));
            let Some(seed) = seed else { return };
            gl.set_loading_songs(true);
            let c = core.clone();
            shell::spawn(async move { cmd::genre_songs(&c, seed, width, None).await }, |r| {
                let u = win();
                let gl = u.global::<Genres>();
                gl.set_loading_songs(false);
                match r {
                    Ok((songs, cut)) => {
                        let t: Vec<T> = songs.iter().map(|s| Rc::new(super::model::Track::from_song(s))).collect();
                        let n = t.len();
                        lists::set_tracks("genre", t, Opts::default());
                        gl.set_rows(lists::rows("genre") as i32);
                        gl.set_browse_note(format!("{} song{}{}", grouped(n), if n == 1 { "" } else { "s" }, if cut { " (a share of each genre: narrow the pick to see them all)" } else { "" }).into());
                        gl.set_browsing(true);
                    }
                    Err(e) => toast(e),
                }
            });
        });
    }
    {
        let core = ctx.core.clone();
        g.on_leave(move || cmd::clear_genre_focus(&core));
    }
    {
        let core = ctx.core.clone();
        g.on_radio_on(move || cmd::set_radio(&core, true));
    }
    // The focus banner and radio note follow the player.
    ctx.hub.on("player", |_| {
        let r = win().global::<crate::Nav>().get_route();
        if r == "genres" && G.with(|g| g.borrow().genres.is_some()) {
            let focus_now = with_pv(|p| (p.genre_focus.as_ref().map(|f| f.seed.clone()), p.radio));
            thread_local!(static LAST: RefCell<Option<(Option<String>, bool)>> = const { RefCell::new(None) });
            let changed = LAST.with(|l| l.borrow_mut().replace(focus_now.clone()) != Some(focus_now));
            if changed {
                genres_changed();
            }
        } else if r == "eras" && E.with(|e| e.borrow().albums.is_some()) {
            let f = with_pv(|p| p.era_focus.as_ref().map(|f| f.label.clone()));
            thread_local!(static LAST_E: RefCell<Option<Option<String>>> = const { RefCell::new(None) });
            if LAST_E.with(|l| l.borrow_mut().replace(f.clone()) != Some(f)) {
                eras_changed();
            }
        }
    });

    let e = ui.global::<Eras>();
    e.on_set_hemi(|h| {
        crate::prefs::set("blackbird-hemisphere", if h == 1 { "south" } else { "north" });
        eras_changed();
    });
    e.on_refresh(|| {
        E.with(|x| x.borrow_mut().albums = None);
        load_eras();
    });
    e.on_bar_down(|y, shift| {
        let from = E.with(|x| {
            let x = x.borrow();
            if shift { x.range.map(|r| y_of(r.0)).unwrap_or(y) } else { y }
        });
        E.with(|x| {
            let mut x = x.borrow_mut();
            x.drag_from = Some(from);
            x.year = Some(y);
        });
        era_pick((ym(y, 1), ym(y, 12)), shift);
    });
    e.on_bar_enter(|y| {
        let Some(from) = E.with(|x| x.borrow().drag_from) else { return };
        let (a, b) = (from.min(y), from.max(y));
        let same = E.with(|x| x.borrow().range == Some((ym(a, 1), ym(b, 12))) && x.borrow().year == Some(y));
        if same {
            return;
        }
        E.with(|x| {
            let mut x = x.borrow_mut();
            x.year = Some(y);
            x.range = Some((ym(a, 1), ym(b, 12)));
        });
        eras_changed();
    });
    e.on_bar_up(|| E.with(|x| x.borrow_mut().drag_from = None));
    e.on_decade(|start, shift| {
        let min = win().global::<Eras>().get_bars().row_data(0).map(|b| b.year).unwrap_or(1900);
        let d = min + start;
        E.with(|x| x.borrow_mut().year = None);
        era_pick((ym(d, 1), ym(d + 9, 12)), shift);
    });
    e.on_set_year(|y| {
        E.with(|x| x.borrow_mut().year = Some(y));
        eras_changed();
    });
    e.on_season(|i, shift| {
        let Some(y) = E.with(|x| x.borrow().year) else { return };
        if i == 0 {
            era_pick((ym(y, 1), ym(y, 12)), shift);
        } else if let Some(s) = seasons(y, south()).get(i as usize - 1) {
            era_pick(s.2, shift);
        }
    });
    e.on_month(|i, shift| {
        let Some(y) = E.with(|x| x.borrow().year) else { return };
        era_pick((ym(y, i + 1), ym(y, i + 1)), shift);
    });
    e.on_clear(|| {
        E.with(|x| x.borrow_mut().range = None);
        win().global::<Eras>().set_browsing(false);
        eras_changed();
    });
    e.on_set_loose(|on| {
        E.with(|x| x.borrow_mut().loose = on);
        eras_changed();
    });
    e.on_open_album(|id| win().global::<crate::Nav>().invoke_navigate_to("album".into(), id));
    {
        let core = ctx.core.clone();
        e.on_play(move || {
            let (list, label) = E.with(|x| {
                let x = x.borrow();
                let Some(r) = x.range else { return (vec![], String::new()) };
                (picked(x.albums.as_deref().unwrap_or(&[]), r, x.loose).0, range_label(r, south()))
            });
            if list.is_empty() {
                return;
            }
            win().global::<Eras>().set_busy(true);
            let mut ids: Vec<String> = list.iter().map(|a| a.id.clone()).collect();
            let all_ids = ids.clone();
            super::shuffle(&mut ids);
            let core = core.clone();
            album_songs(ids, Some(450), move |mut songs| {
                super::shuffle(&mut songs);
                songs.truncate(300);
                let s = super::model::songs(&songs);
                let c = core.clone();
                shell::blocking(move || cmd::era_mix(&c, s, label, all_ids), |r| {
                    win().global::<Eras>().set_busy(false);
                    if let Err(e) = r {
                        toast(e);
                    }
                });
            });
        });
    }
    e.on_browse(|| {
        let u = win();
        let er = u.global::<Eras>();
        if er.get_browsing() {
            er.set_browsing(false);
            return;
        }
        let list = E.with(|x| {
            let x = x.borrow();
            x.range.map(|r| picked(x.albums.as_deref().unwrap_or(&[]), r, x.loose).0).unwrap_or_default()
        });
        er.set_loading_songs(true);
        let more = list.len() > 300;
        album_songs(list.into_iter().take(300).map(|a| a.id).collect(), None, move |songs| {
            let u = win();
            let er = u.global::<Eras>();
            er.set_loading_songs(false);
            let n = songs.len();
            lists::set_tracks("era", songs, Opts::default());
            er.set_rows(lists::rows("era") as i32);
            er.set_browse_note(format!("{} songs{}", grouped(n), if more { " (from the first 300 albums: narrow the period to see them all)" } else { "" }).into());
            er.set_browsing(true);
        });
    });
    {
        let core = ctx.core.clone();
        e.on_leave(move || cmd::clear_era_focus(&core));
    }
    let _: HashMap<(), ()> = HashMap::new();
    let _ = tracks_of;
}
