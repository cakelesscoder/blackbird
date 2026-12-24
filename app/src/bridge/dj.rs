//! The DJ view (ui/dj/): decks, mixer, waveforms, pads, stems, coach, track browser and the
//! simple mixer.
//!
//! Lightness: positions, levels and the beat match move a handful of plain properties from a
//! timer that only runs while the DJ view is on screen (60 fps while something plays or moves,
//! 8 a second when all is still, every half second while the window can't be seen). The engine
//! is read directly (lock, copy, unlock), never through the "engine" event. Slow state goes into
//! small models only when it changed. Waveforms are pictures drawn once per track / zoom / size
//! that the frames just slide along.

mod music;
mod tempo;
mod wave;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

use blackbird_core::audio::engine::{DeckSnapshot, EngineSnapshot};
use blackbird_core::commands as cmd;
use blackbird_core::player::{MixOverride, Song};

use crate::ctx::Ctx;
use crate::{AppWindow, DeckCtl, DeckInfo, Dj, DjRow, MixMark, Nav, PadUi, StemUi, WheelCell, Win};
use music::Key;

const FAST: Duration = Duration::from_millis(16);
const IDLE: Duration = Duration::from_millis(125);
const HIDDEN: Duration = Duration::from_millis(500);

type Shared = Rc<RefCell<St>>;

#[derive(Default)]
struct DeckWave {
    load_id: u64,
    seen: String,
    bytes: Rc<Vec<u8>>,
    // Scrolling strip: logical size, what it was drawn for.
    w: f32,
    h: f32,
    strip_start: f64,
    strip_secs: f64,
    strip_key: String,
    // Overview.
    ow: f32,
    oh: f32,
    ov_key: String,
    // Simple mixer lane.
    lane_start: f64,
    lane_key: String,
}

struct Scratch {
    trail: VecDeque<(Instant, f64)>,
    pos: f64,
}

#[derive(Default)]
struct Simple {
    bars: i32,
    style: String,
    out_at: Option<f64>,
    in_at: f64,
    seeded: String,
    dragging: bool,
    w: f32,
    h: f32,
}

#[derive(Default)]
struct Clock {
    shown: f64,
}

struct St {
    ui: slint::Weak<AppWindow>,
    ctx: Arc<Ctx>,
    timer: Timer,
    interval: Duration,
    tick: u64,
    last_coach: Option<Instant>,
    // Player state from the "player" / "queue" events.
    pv: Value,
    // Search results as found, and as shown (sorted by `sort`: column, 1 / -1).
    found: Vec<Value>,
    results: Vec<Value>,
    // Detected BPM / key of the results (by song id).
    results_info: std::collections::HashMap<String, (Option<f64>, Option<Key>)>,
    sort: Option<(&'static str, i32)>,
    // The playing deck's tempo (as heard) and key, which the result rows are compared against.
    now: (f64, Option<Key>),
    jobs: Vec<Value>,
    model_dl: Option<(f64, f64)>,
    snap: Option<EngineSnapshot>,
    clocks: [Clock; 2],
    secs_shown: [i64; 2],
    waves: [DeckWave; 2],
    span: [f64; 2],
    scratch: [Option<Scratch>; 2],
    // Models.
    info: Rc<VecModel<DeckInfo>>,
    ctl: Rc<VecModel<DeckCtl>>,
    stems: Rc<VecModel<StemUi>>,
    marks: Rc<VecModel<MixMark>>,
    cues: [Rc<VecModel<f32>>; 2],
    stem_gain: [Rc<VecModel<f32>>; 2],
    pads: Rc<VecModel<PadUi>>,
    results_model: Rc<VecModel<DjRow>>,
    covers: [(String, Image); 2],
    stem_maps: [String; 2],
    taps: Vec<Instant>,
    search_timer: Timer,
    search_seq: u64,
    sm: Simple,
    wheel_sig: String,
}

fn str_of(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn song_of(v: &Value) -> Option<Song> {
    serde_json::from_value(v.clone()).ok()
}

impl St {
    fn ui(&self) -> Option<AppWindow> {
        self.ui.upgrade()
    }

    fn deck_song(&self, d: usize) -> Option<&Value> {
        self.pv.get("deck_songs").and_then(|s| s.get(d)).filter(|s| !s.is_null())
    }

    fn auto(&self) -> bool {
        self.pv.get("auto").and_then(|v| v.as_bool()).unwrap_or(false)
    }

    fn active(&self) -> usize {
        self.pv.get("active").and_then(|v| v.as_u64()).unwrap_or(0).min(1) as usize
    }

    /// Auto DJ's plan, while Auto DJ is on.
    fn automix(&self) -> Option<&Value> {
        if !self.auto() {
            return None;
        }
        self.pv.get("automix").filter(|v| !v.is_null())
    }

    fn scale(&self) -> f32 {
        self.ui().map(|u| u.window().scale_factor()).unwrap_or(1.0)
    }
}

// ---------------------------------------------------------------------------------------------
// toasts and confirm: the shell's own

fn toast(_st: &Shared, text: impl Into<String>) {
    super::shell::toast(text);
}

fn toast_with(_st: &Shared, text: impl Into<String>, action: &str, run: Option<Rc<dyn Fn()>>) {
    match run {
        Some(run) => super::shell::toast_action(text, action, move || run()),
        None => super::shell::toast(text),
    }
}

fn ask(_st: &Shared, title: &str, message: &str, ok: &str, then: impl FnOnce(bool) + 'static) {
    let danger = ok == "Clear";
    super::shell::confirm_msg(title, message, ok, danger, move || then(true));
}

/// Run `f` off the UI thread; `done` gets its result back on the UI thread.
fn bg<T: Send + 'static>(ctx: &Arc<Ctx>, f: impl FnOnce(&Arc<blackbird_core::player::Core>) -> T + Send + 'static, done: impl FnOnce(T) + Send + 'static) {
    let core = ctx.core.clone();
    blackbird_core::host::async_runtime::spawn_blocking(move || {
        let r = f(&core);
        let _ = slint::invoke_from_event_loop(move || done(r));
    });
}

/// Like `bg`, but `done` may hold UI-thread things (it stays on this thread until called).
fn bg_ui<T: Send + 'static>(ctx: &Arc<Ctx>, f: impl FnOnce(&Arc<blackbird_core::player::Core>) -> T + Send + 'static, done: impl FnOnce(T) + 'static) {
    let cell: Rc<RefCell<Option<Box<dyn FnOnce(T)>>>> = Rc::new(RefCell::new(Some(Box::new(done))));
    let cb = SendCell(cell);
    let core = ctx.core.clone();
    blackbird_core::host::async_runtime::spawn_blocking(move || {
        let r = f(&core);
        let _ = slint::invoke_from_event_loop(move || {
            let cb = cb;
            let f = cb.0.borrow_mut().take();
            if let Some(f) = f {
                f(r);
            }
        });
    });
}

/// Carries a UI-thread value through another thread untouched (it's only used back on the UI
/// thread, inside invoke_from_event_loop).
struct SendCell<T>(T);
unsafe impl<T> Send for SendCell<T> {}

// ---------------------------------------------------------------------------------------------
// install

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    let g = ui.global::<Dj>();
    let mk = || Rc::new(VecModel::from(vec![-1f32; 8]));
    let sg = || Rc::new(VecModel::from(vec![1f32; 4]));
    let st: Shared = Rc::new(RefCell::new(St {
        ui: ui.as_weak(),
        ctx: ctx.clone(),
        timer: Timer::default(),
        interval: Duration::ZERO,
        tick: 0,
        last_coach: None,
        pv: Value::Null,
        found: Vec::new(),
        results: Vec::new(),
        results_info: Default::default(),
        sort: None,
        now: (0.0, None),
        jobs: Vec::new(),
        model_dl: None,
        snap: None,
        clocks: Default::default(),
        secs_shown: [-1, -1],
        waves: Default::default(),
        span: [10.0, 10.0],
        scratch: [None, None],
        info: Rc::new(VecModel::from(vec![DeckInfo::default(), DeckInfo::default()])),
        ctl: Rc::new(VecModel::from(vec![DeckCtl::default(), DeckCtl::default()])),
        stems: Rc::new(VecModel::from(vec![StemUi { mode: "none".into(), in_at: -1.0, ..Default::default() }; 2])),
        marks: Rc::new(VecModel::from(vec![MixMark::default(), MixMark::default()])),
        cues: [mk(), mk()],
        stem_gain: [sg(), sg()],
        pads: Rc::new(VecModel::default()),
        results_model: Rc::new(VecModel::default()),
        covers: Default::default(),
        stem_maps: Default::default(),
        taps: Vec::new(),
        search_timer: Timer::default(),
        search_seq: 0,
        sm: Simple { bars: 8, style: "bass".into(), ..Default::default() },
        wheel_sig: String::new(),
    }));
    {
        let s = st.borrow();
        for d in 0..2 {
            let mut c = s.ctl.row_data(d).unwrap();
            c.cues = ModelRc::from(s.cues[d].clone());
            c.stem_gain = ModelRc::from(s.stem_gain[d].clone());
            s.ctl.set_row_data(d, c);
        }
        g.set_info(ModelRc::from(s.info.clone()));
        g.set_ctl(ModelRc::from(s.ctl.clone()));
        g.set_stems(ModelRc::from(s.stems.clone()));
        g.set_mark(ModelRc::from(s.marks.clone()));
        g.set_pads(ModelRc::from(s.pads.clone()));
        g.set_results(ModelRc::from(s.results_model.clone()));
        g.set_span(ModelRc::from(Rc::new(VecModel::from(vec![10f32, 10f32]))));
        let strs = |v: &[&str]| ModelRc::from(Rc::new(VecModel::from(v.iter().map(|x| SharedString::from(*x)).collect::<Vec<_>>())));
        let bools = |n: usize| ModelRc::from(Rc::new(VecModel::from(vec![false; n])));
        g.set_times(strs(&["0:00", "0:00"]));
        g.set_remain(strs(&["-0:00", "-0:00"]));
        g.set_skip_tip(strs(&["", ""]));
        g.set_bar_text(strs(&["-", "-"]));
        g.set_playing(bools(2));
        g.set_can_skip(bools(2));
        g.set_bank_live(bools(4));
        g.set_bank_used(bools(4));
        g.set_phrase(ModelRc::from(Rc::new(VecModel::from(vec![0i32, 0]))));
    }
    load_prefs(ui, &st);

    // Player state.
    let pv = serde_json::to_value(cmd::player_state(&ctx.core)).unwrap_or(Value::Null);
    on_player(&st, pv);
    {
        let st2 = st.clone();
        ctx.hub.on("player", move |v| on_player(&st2, v.clone()));
        let st2 = st.clone();
        ctx.hub.on("stems", move |v| {
            st2.borrow_mut().jobs = v.as_array().cloned().unwrap_or_default();
            refresh(&st2, true);
        });
        let st2 = st.clone();
        ctx.hub.on("stems-model", move |v| {
            let got = v.get(0).and_then(|x| x.as_f64()).unwrap_or(0.0);
            let total = v.get(1).and_then(|x| x.as_f64()).unwrap_or(1.0);
            st2.borrow_mut().model_dl = if got >= total { None } else { Some((got, total)) };
            refresh(&st2, true);
        });
        let st2 = st.clone();
        ctx.hub.on("deck-analysis", move |v| {
            let d = v.get("deck").and_then(|x| x.as_u64()).unwrap_or(9) as usize;
            if d < 2 {
                fetch_wave(&st2, d);
                refresh(&st2, true);
            }
        });
    }
    st.borrow_mut().jobs = serde_json::to_value(cmd::stems_info(&ctx.core)).ok().and_then(|v| v.get("jobs").and_then(|j| j.as_array()).cloned()).unwrap_or_default();

    callbacks(ui, &st);
    tempo::install(ui, ctx);

    // Start straight away if the app opens on the DJ view.
    let st2 = st.clone();
    Timer::single_shot(Duration::from_millis(50), move || {
        if visible_route(&st2) {
            start(&st2);
        }
    });
}

fn load_prefs(ui: &AppWindow, st: &Shared) {
    use crate::prefs;
    let g = ui.global::<Dj>();
    g.set_layout(if prefs::get_or("blackbird-dj-layout", "full") == "simple" { "simple" } else { "full" }.into());
    g.set_coach(prefs::get_or("blackbird-coach", "on") != "off");
    g.set_scrub_link(prefs::get_or("blackbird-scrub-link", "0") == "1");
    let more = prefs::get("blackbird-mx-more");
    g.set_mx_more_set(more.is_some());
    g.set_mx_more(more.as_deref() == Some("1"));
    let pm = |d: usize| match prefs::get_or(&format!("blackbird-padmode-{d}"), "cues").as_str() {
        "loop" => 1,
        "sampler" => 2,
        _ => 0,
    };
    g.set_pad_mode(ModelRc::from(Rc::new(VecModel::from(vec![pm(0), pm(1)]))));
    let bars = prefs::get_or("blackbird-mix-bars", "16").parse::<i32>().ok().filter(|b| [4, 8, 16, 32].contains(b)).unwrap_or(16);
    g.set_mix_bars(bars);
    let style = prefs::get_or("blackbird-mix-style2", "auto");
    g.set_mix_style(if ["auto", "bass", "fade", "filter", "stems"].contains(&style.as_str()) { style } else { "auto".into() }.into());
    // The sampler bank on screen and quantise (the engine starts with them at 0).
    let s = st.borrow();
    let bank = prefs::get_or("blackbird-pad-bank", "0").parse::<usize>().unwrap_or(0).min(3);
    let quant = prefs::get_or("blackbird-pad-quant", "0").parse::<u32>().unwrap_or(0);
    cmd::pad_bank(&s.ctx.core, bank);
    cmd::pad_quant(&s.ctx.core, quant);
    g.set_bank(bank as i32);
}

fn visible_route(st: &Shared) -> bool {
    let Some(ui) = st.borrow().ui() else { return false };
    ui.global::<Nav>().get_route() == "dj"
}

/// The view came on screen: run the timer.
fn start(st: &Shared) {
    {
        let mut s = st.borrow_mut();
        s.interval = Duration::ZERO;
        s.waves.iter_mut().for_each(|w| w.strip_key.clear());
        s.secs_shown = [-1, -1];
    }
    for d in 0..2 {
        fetch_wave(st, d);
    }
    refresh(st, true);
    ensure_timer(st);
}

fn ensure_timer(st: &Shared) {
    let want = {
        let s = st.borrow();
        let Some(ui) = s.ui() else { return };
        if ui.global::<Nav>().get_route() != "dj" {
            None
        } else if !ui.global::<Win>().get_visible() {
            Some(HIDDEN)
        } else {
            let busy = s.snap.as_ref().is_some_and(|e| {
                e.decks.iter().any(|d| d.playing || d.scratching) || e.mix_progress.is_some() || e.recording.is_some() || e.pads.iter().any(|p| p.playing || p.pending)
            }) || s.scratch.iter().any(|x| x.is_some());
            Some(if busy { FAST } else { IDLE })
        }
    };
    let mut s = st.borrow_mut();
    match want {
        None => {
            s.timer.stop();
            s.interval = Duration::ZERO;
        }
        Some(iv) if iv != s.interval || !s.timer.running() => {
            s.interval = iv;
            let st2 = st.clone();
            s.timer.start(TimerMode::Repeated, iv, move || on_tick(&st2));
        }
        _ => {}
    }
}

fn on_tick(st: &Shared) {
    let (route_ok, visible) = {
        let s = st.borrow();
        let Some(ui) = s.ui() else { return };
        (ui.global::<Nav>().get_route() == "dj", ui.global::<Win>().get_visible())
    };
    if !route_ok {
        ensure_timer(st);
        return;
    }
    if visible {
        let full = {
            let mut s = st.borrow_mut();
            s.tick += 1;
            s.interval != FAST || s.tick % 3 == 0
        };
        refresh(st, full);
    }
    ensure_timer(st);
}

// ---------------------------------------------------------------------------------------------
// player / queue events

fn on_player(st: &Shared, v: Value) {
    {
        let mut s = st.borrow_mut();
        let was_index = s.pv.get("index").cloned();
        let was_decks = s.pv.get("deck_songs").cloned();
        s.pv = v;
        let changed = s.pv.get("index").cloned() != was_index || s.pv.get("deck_songs").cloned() != was_decks;
        drop(s);
        if changed {
            rebuild_rows(st);
        }
    }
    let Some(ui) = st.borrow().ui() else { return };
    let s = st.borrow();
    let g = ui.global::<Dj>();
    let b = |k: &str| s.pv.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
    g.set_auto(b("auto"));
    g.set_active(s.active() as i32);
    g.set_stems_auto(b("stems_auto"));
    g.set_restore_tempo(s.pv.get("restore_tempo").and_then(|x| x.as_bool()).unwrap_or(true));
    g.set_mix_cue(s.pv.get("mix_cue").and_then(|x| x.as_i64()).unwrap_or(0) as i32);
    let model = s.pv.get("stems_model").and_then(|x| x.as_str()).map(|m| match m {
        "full" => "Full",
        "fast" => "Fast",
        _ => "Auto",
    });
    g.set_stems_model(model.unwrap_or("").into());
    // Hot cues.
    for d in 0..2 {
        let cues = s.pv.get("hotcues").and_then(|h| h.get(d)).and_then(|h| h.as_array()).cloned().unwrap_or_default();
        for n in 0..8 {
            let t = cues.get(n).and_then(|x| x.as_f64()).map(|x| x as f32).unwrap_or(-1.0);
            if s.cues[d].row_data(n) != Some(t) {
                s.cues[d].set_row_data(n, t);
            }
        }
    }
    drop(s);
    refresh(st, true);
}

/// A result's BPM: (value, from the analysis rather than the file's tags).
fn bpm_of(s: &St, song: &Value) -> Option<(f64, bool)> {
    let known = s.results_info.get(&str_of(song, "id")).and_then(|i| i.0);
    let tag = song.get("bpm").and_then(|b| b.as_f64()).filter(|b| *b > 0.0);
    known.map(|b| (b, true)).or(tag.map(|b| (b, false)))
}

fn key_of_row(s: &St, song: &Value) -> Option<Key> {
    s.results_info.get(&str_of(song, "id")).and_then(|i| i.1)
}

/// 0 nothing to compare, 1 good, 2 same key, 3 clash (as the shared key chip shows it).
fn key_fit(k: Key, now: Option<Key>) -> i32 {
    match now.map(|n| music::compatibility(k, n)) {
        Some("perfect") => 2,
        Some("good") => 1,
        Some(_) => 3,
        None => 0,
    }
}

fn row_of(s: &St, song: &Value) -> DjRow {
    let id = str_of(song, "id");
    let key = key_of_row(s, song);
    let deck = (0..2).find(|&d| s.deck_song(d).is_some_and(|x| str_of(x, "id") == id)).map(|d| d as i32).unwrap_or(-1);
    let cover = str_of(song, "coverArt");
    let px = (28.0 * s.scale()).ceil() as u32;
    let (now_bpm, now_key) = s.now;
    let mut r = DjRow {
        title: str_of(song, "title").into(),
        artist: str_of(song, "artist").into(),
        artist_id: str_of(song, "artistId").into(),
        dur: song.get("duration").and_then(|d| d.as_f64()).map(music::fmt_time).unwrap_or_default().into(),
        cover: s.ctx.covers.cached(&cover, px).unwrap_or_default(),
        deck,
        ..Default::default()
    };
    if let Some((b, known)) = bpm_of(s, song) {
        r.bpm = if known && b.fract().abs() > 0.05 { format!("{b:.1}") } else { format!("{}", b.round()) }.into();
        r.bpm_tagged = !known;
        r.bpm_tip = if known { "Detected BPM" } else { "BPM from the file's tags (not analysed yet)" }.into();
        if now_bpm > 0.0 {
            let x = (b / now_bpm).ln().abs();
            r.bpm_near = x.min((x - std::f64::consts::LN_2).abs()) < 0.03;
        }
    }
    if let Some(k) = key {
        let fit = key_fit(k, now_key);
        r.key_code = music::camelot(k).into();
        r.key_color = music::key_color(k);
        r.key_fit = fit;
        r.key_tip = format!(
            "{} ({}){}",
            music::key_name(k),
            music::camelot(k),
            match fit {
                3 => " · clashes with what's playing",
                2 => " · same key as what's playing",
                1 => " · mixes well with what's playing",
                _ => "",
            }
        )
        .into();
    }
    r
}

/// Put the results in the chosen order: BPM, or key (what mixes with the playing track first,
/// then around the Camelot wheel). Unknowns always last, whichever way round.
fn sort_results(s: &mut St) {
    let mut ix: Vec<usize> = (0..s.found.len()).collect();
    if let Some((col, dir)) = s.sort {
        let now_key = s.now.1;
        let rank = |v: &Value| -> Option<f64> {
            if col == "bpm" {
                bpm_of(s, v).map(|b| b.0)
            } else {
                let k = key_of_row(s, v)?;
                let fit = match key_fit(k, now_key) {
                    1 => 1,
                    3 => 2,
                    _ => 0,
                };
                Some((fit * 1000 + music::camelot_num(k) as i32 * 2 + if k.minor { 0 } else { 1 }) as f64)
            }
        };
        let ranks: Vec<Option<f64>> = s.found.iter().map(rank).collect();
        ix.sort_by(|&i, &j| {
            use std::cmp::Ordering;
            match (ranks[i], ranks[j]) {
                (Some(x), Some(y)) => {
                    let o = x.partial_cmp(&y).unwrap_or(Ordering::Equal);
                    if dir < 0 {
                        o.reverse()
                    } else {
                        o
                    }
                }
                (None, None) => Ordering::Equal,
                (None, _) => Ordering::Greater,
                (_, None) => Ordering::Less,
            }
            .then(i.cmp(&j))
        });
    }
    s.results = ix.into_iter().map(|i| s.found[i].clone()).collect();
}

/// Rebuild the search result rows.
fn rebuild_rows(st: &Shared) {
    rebuild_rows_as(st, false);
}

/// `fresh`: new rows rather than updates in place (after a re-sort: each row then asks for its
/// cover again, and the list starts from the top).
fn rebuild_rows_as(st: &Shared, fresh: bool) {
    let s = st.borrow();
    let Some(ui) = s.ui() else { return };
    let rows: Vec<DjRow> = s.results.iter().map(|x| row_of(&s, x)).collect();
    let model = s.results_model.clone();
    let g = ui.global::<Dj>();
    g.set_sort_col(s.sort.map_or("", |x| x.0).into());
    g.set_sort_dir(s.sort.map_or(1, |x| x.1));
    g.set_has_now_key(s.now.1.is_some());
    drop(s);
    // Same length: update rows in place (keeps the list's scroll position).
    if model.row_count() == rows.len() && !fresh {
        for (i, r) in rows.into_iter().enumerate() {
            let old = model.row_data(i).unwrap();
            let r = if r.cover == Image::default() && r.title == old.title { DjRow { cover: old.cover.clone(), ..r } } else { r };
            if old != r {
                model.set_row_data(i, r);
            }
        }
    } else {
        model.set_vec(rows);
    }
}

/// Look up what's known about the results' BPM and key (in the background).
fn fetch_results_info(st: &Shared) {
    let (ids, seq, ctx) = {
        let s = st.borrow();
        (s.found.iter().map(|v| str_of(v, "id")).filter(|x| !x.is_empty()).collect::<Vec<_>>(), s.search_seq, s.ctx.clone())
    };
    if ids.is_empty() {
        return;
    }
    let st2 = st.clone();
    bg_ui(
        &ctx,
        move |core| cmd::track_info(core, ids),
        move |info| {
            let mut s = st2.borrow_mut();
            if s.search_seq != seq {
                return;
            }
            s.results_info = info.into_iter().map(|(id, i)| (id, (i.bpm, i.key.map(|(tonic, minor)| Key { tonic, minor })))).collect();
            let sorted = s.sort.is_some();
            if sorted {
                sort_results(&mut s);
            }
            drop(s);
            rebuild_rows_as(&st2, sorted);
        },
    );
}

/// The playing deck's tempo and key moved on: re-compare the results (and re-sort by key).
fn update_now(st: &Shared, snap: &EngineSnapshot) {
    let now = {
        let s = st.borrow();
        let ds = &snap.decks[s.active()];
        if ds.loaded {
            let bpm = ds.bpm.map_or(0.0, |b| (b * ds.rate * 10.0).round() / 10.0);
            (bpm, key_of(ds))
        } else {
            (0.0, None)
        }
    };
    let mut s = st.borrow_mut();
    if s.now == now {
        return;
    }
    let key_moved = s.now.1 != now.1;
    s.now = now;
    if s.found.is_empty() {
        drop(s);
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().set_has_now_key(now.1.is_some());
        }
        return;
    }
    let resort = key_moved && s.sort.is_some_and(|x| x.0 == "key");
    if resort {
        sort_results(&mut s);
    }
    drop(s);
    rebuild_rows_as(st, resort);
}

fn row_shown(st: &Shared, idx: usize) {
    let (id, px, ctx) = {
        let s = st.borrow();
        let Some(song) = s.results.get(idx) else { return };
        if s.results_model.row_data(idx).is_some_and(|r| r.cover != Image::default()) {
            return;
        }
        (str_of(song, "coverArt"), (28.0 * s.scale()).ceil() as u32, s.ctx.clone())
    };
    if id.is_empty() {
        return;
    }
    let st2 = st.clone();
    let id2 = id.clone();
    ctx.covers.load(&id, px, move |img| {
        let s = st2.borrow();
        if s.results.get(idx).is_some_and(|x| str_of(x, "coverArt") == id2) {
            if let Some(mut r) = s.results_model.row_data(idx) {
                r.cover = img;
                s.results_model.set_row_data(idx, r);
            }
        }
    });
}

// ---------------------------------------------------------------------------------------------
// waveforms

fn fetch_wave(st: &Shared, d: usize) {
    let mut s = st.borrow_mut();
    let core = s.ctx.core.clone();
    let (load_id, seen) = {
        let e = core.engine.lock();
        let dk = &e.decks[d];
        let partial = dk.analysis.as_ref().map(|a| a.partial);
        (dk.load_id, partial.map(|p| format!("{}:{p}:{}", dk.load_id, dk.analysis.as_ref().map_or(0, |a| a.waveform.len()))).unwrap_or_default())
    };
    if seen == s.waves[d].seen && load_id == s.waves[d].load_id {
        return;
    }
    let bytes = cmd::get_waveform(&core, d).unwrap_or_default();
    let w = &mut s.waves[d];
    w.load_id = load_id;
    w.seen = seen;
    w.bytes = Rc::new(bytes);
    w.strip_key.clear();
    w.ov_key.clear();
    w.lane_key.clear();
}

/// Redraw what's out of date: the strip when the view leaves it (or anything it shows changed),
/// the overview on a new size or waveform.
fn update_waves(st: &Shared, snap: &EngineSnapshot, pos: [f64; 2]) {
    let scale = st.borrow().scale();
    for d in 0..2 {
        let ds = &snap.decks[d];
        if !ds.loaded {
            continue;
        }
        // Waveform grew (loading) or a new track: fetch it again.
        if st.borrow().waves[d].load_id != ds.load_id {
            fetch_wave(st, d);
        }
        let mut s = st.borrow_mut();
        let span = s.span[d];
        let w = &s.waves[d];
        let (pw, ph) = ((w.w * scale).round() as u32, (w.h * scale).round() as u32);
        if pw > 4 && ph > 4 {
            let t0 = pos[d] - span / 2.0;
            let key = format!("{}:{}:{pw}x{ph}:{span}:{:?}:{}", ds.load_id, w.bytes.len(), ds.bpm, ds.beat_offset);
            let inside = t0 >= w.strip_start && t0 + span <= w.strip_start + w.strip_secs;
            if key != w.strip_key || !inside {
                let start = t0 - span;
                let secs = span * 3.0;
                let grid = ds.bpm.map(|b| wave::Grid { bpm: b, offset: ds.beat_offset });
                let (lo, hi) = wave::strip(&w.bytes, start, secs, pw * 3, ph, grid.as_ref(), scale);
                let w = &mut s.waves[d];
                w.strip_start = start;
                w.strip_secs = secs;
                w.strip_key = key;
                if let Some(ui) = s.ui() {
                    let g = ui.global::<Dj>();
                    if d == 0 {
                        g.set_wave_low_a(lo);
                        g.set_wave_hi_a(hi);
                        g.set_strip_start_a(start as f32);
                        g.set_strip_secs_a(secs as f32);
                    } else {
                        g.set_wave_low_b(lo);
                        g.set_wave_hi_b(hi);
                        g.set_strip_start_b(start as f32);
                        g.set_strip_secs_b(secs as f32);
                    }
                }
            }
        }
        let w = &s.waves[d];
        let (ow, oh) = ((w.ow * scale).round() as u32, (w.oh * scale).round() as u32);
        if ow > 4 && oh > 4 {
            let key = format!("{}:{}:{ow}x{oh}:{}", ds.load_id, w.bytes.len(), ds.duration.round());
            if key != w.ov_key {
                let img = wave::overview(&w.bytes, ds.duration, ow, oh);
                s.waves[d].ov_key = key;
                if let Some(ui) = s.ui() {
                    if d == 0 {
                        ui.global::<Dj>().set_overview_a(img);
                    } else {
                        ui.global::<Dj>().set_overview_b(img);
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// the regular update

fn level_of(l: f32) -> (f32, bool) {
    let db = if l > 0.0 { 20.0 * l.log10() } else { -60.0 };
    if db > -1.0 {
        (1.0, true)
    } else {
        ((((db + 40.0) / 40.0).clamp(0.0, 1.0) * 100.0).round() / 100.0, false)
    }
}

/// Read the engine and move the view: positions every time, the rest when `full`.
fn refresh(st: &Shared, full: bool) {
    let Some(ui) = st.borrow().ui() else { return };
    let snap = {
        let core = st.borrow().ctx.core.clone();
        let e = core.engine.lock();
        e.snapshot()
    };
    let now = Instant::now();
    let g = ui.global::<Dj>();
    // Positions, carried on between the audio thread's updates. Those come a buffer at a time
    // (25 to 45 ms apart on some outputs, slower than the frames here), so the playhead is
    // placed from when the audio thread says it last moved them. Timing it from the frame that
    // first saw the change instead was up to a frame late, differently each buffer: the
    // waveform shook by a pixel or two.
    let mut pos = [0.0; 2];
    {
        let mut s = st.borrow_mut();
        let age = snap.age.clamp(0.0, 0.25);
        for d in 0..2 {
            let ds = &snap.decks[d];
            let c = &mut s.clocks[d];
            let moving = ds.playing && !ds.buffering && !ds.scratching;
            let mut p = if moving { ds.pos + age * ds.rate } else { ds.pos };
            if ds.duration > 0.0 {
                p = p.min(ds.duration);
            }
            // Never step back a hair while playing forward.
            if moving && p < c.shown && c.shown - p < 0.05 {
                p = c.shown;
            }
            c.shown = p;
            pos[d] = p;
        }
    }
    g.set_pos_a(pos[0] as f32);
    g.set_pos_b(pos[1] as f32);
    let (la, ca) = level_of(snap.decks[0].level);
    let (lb, cb) = level_of(snap.decks[1].level);
    g.set_level_a(la);
    g.set_clip_a(ca);
    g.set_level_b(lb);
    g.set_clip_b(cb);
    g.set_xf(snap.crossfader);
    g.set_mixing(snap.mix_progress.is_some());
    if let Some(m) = &snap.mix_progress {
        g.set_mixing_to(m.to as i32);
        g.set_mix_progress((m.progress * 500.0).round() / 500.0);
    }
    g.set_recording(snap.recording.is_some());
    if let Some(r) = snap.recording {
        g.set_rec_time(music::fmt_time(r).into());
    }
    {
        let mut s = st.borrow_mut();
        for d in 0..2 {
            let whole = pos[d].floor() as i64;
            if whole != s.secs_shown[d] || full {
                s.secs_shown[d] = whole;
                let dur = snap.decks[d].duration;
                set_str_row(&g.get_times(), d, music::fmt_time(pos[d]));
                set_str_row(&g.get_remain(), d, format!("-{}", music::fmt_time((dur - pos[d]).max(0.0))));
            }
        }
    }
    beat_match(&g, &snap, pos);
    update_waves(st, &snap, pos);
    if g.get_layout() == "simple" {
        simple_fast(st, &snap, pos);
    }
    if full {
        slow(st, &ui, &snap, pos);
    }
    let coach_due = {
        let s = st.borrow();
        s.last_coach.map_or(true, |t| now.duration_since(t) > Duration::from_millis(150))
    };
    if coach_due && g.get_coach() {
        st.borrow_mut().last_coach = Some(now);
        coach(st, &g, &snap, pos);
    }
    st.borrow_mut().snap = Some(snap);
}

fn set_str_row(m: &ModelRc<SharedString>, i: usize, v: String) {
    if m.row_data(i).map_or(true, |x| x != v.as_str()) {
        m.set_row_data(i, v.into());
    }
}

fn beat_match(g: &Dj, snap: &EngineSnapshot, pos: [f64; 2]) {
    let (a, b) = (&snap.decks[0], &snap.decks[1]);
    let (Some(ba), Some(bb)) = (a.bpm, b.bpm) else {
        g.set_bm_text("Load both decks to compare".into());
        g.set_bm_phase_on(false);
        g.set_bm_locked(false);
        return;
    };
    if !a.loaded || !b.loaded {
        g.set_bm_text("Load both decks to compare".into());
        g.set_bm_phase_on(false);
        g.set_bm_locked(false);
        return;
    }
    let d_bpm = bb * b.rate - ba * a.rate;
    let ph = |bpm: f64, off: f64, p: f64| ((p - off) * bpm / 60.0).rem_euclid(1.0);
    let mut diff = ph(bb, b.beat_offset, pos[1]) - ph(ba, a.beat_offset, pos[0]);
    diff = (diff + 1.5).rem_euclid(1.0) - 0.5;
    let both = a.playing && b.playing;
    let shown = (d_bpm * 100.0).round() / 100.0;
    g.set_bm_text(format!("Δ {}{:.2} BPM", if shown >= 0.0 { "+" } else { "−" }, shown.abs()).into());
    g.set_bm_phase_on(both);
    g.set_bm_phase(((diff * 250.0).round() / 250.0) as f32);
    g.set_bm_locked(d_bpm.abs() < 0.05 && both && diff.abs() < 0.03);
}

fn key_of(ds: &DeckSnapshot) -> Option<Key> {
    ds.key.map(|k| Key { tonic: k.tonic, minor: k.minor })
}

fn heard(ds: &DeckSnapshot) -> Option<(Key, i32)> {
    key_of(ds).map(|k| music::shifted(k, if ds.keylock { 1.0 } else { ds.rate }))
}

fn slow(st: &Shared, ui: &AppWindow, snap: &EngineSnapshot, pos: [f64; 2]) {
    let g = ui.global::<Dj>();
    let scale = st.borrow().scale();
    // Covers for the decks.
    for d in 0..2 {
        let (cid, ctx) = {
            let s = st.borrow();
            (s.deck_song(d).map(|x| str_of(x, "coverArt")).unwrap_or_default(), s.ctx.clone())
        };
        if st.borrow().covers[d].0 != cid {
            st.borrow_mut().covers[d] = (cid.clone(), Image::default());
            if !cid.is_empty() {
                let st2 = st.clone();
                let want = cid.clone();
                ctx.covers.load(&cid, (128.0 * scale).ceil() as u32, move |img| {
                    let mut s = st2.borrow_mut();
                    if s.covers[d].0 == want {
                        s.covers[d].1 = img;
                    }
                    drop(s);
                    refresh(&st2, true);
                });
            }
        }
    }
    let s = st.borrow();
    let auto = s.auto();
    let active = s.active();
    let am = s.automix().cloned();
    for d in 0..2 {
        let ds = &snap.decks[d];
        let other = &snap.decks[1 - d];
        let song = s.deck_song(d);
        let bpm = ds.bpm.unwrap_or(0.0);
        let det = ds.bpm_detected.unwrap_or(bpm);
        let mut info = DeckInfo {
            loaded: ds.loaded,
            title: song.map(|x| str_of(x, "title")).filter(|t| !t.is_empty()).unwrap_or_else(|| if ds.loaded { "Unknown track".into() } else { String::new() }).into(),
            artist: song.map(|x| str_of(x, "artist")).unwrap_or_default().into(),
            artist_id: song.map(|x| str_of(x, "artistId")).unwrap_or_default().into(),
            song_id: song.map(|x| str_of(x, "id")).unwrap_or_default().into(),
            has_cover: s.covers[d].1 != Image::default(),
            cover: s.covers[d].1.clone(),
            duration: ds.duration as f32,
            bpm: bpm as f32,
            bpm_detected: det as f32,
            bpm_text: music::fmt_bpm(bpm).into(),
            corrected: ds.bpm.is_some() && ds.bpm_detected.is_some() && (bpm - det).abs() > 0.01,
            analyzed: ds.analyzed,
            partial: ds.analysis_partial,
            analyzed_secs: ds.analyzed_secs as f32,
            buffering: ds.buffering,
            decoded_frac: if ds.duration > 0.0 { (ds.decoded / ds.duration).min(1.0) as f32 } else { 0.0 },
            wave_frac: if ds.duration > 0.0 { (s.waves[d].bytes.len() as f64 / 4.0 / wave::BINS_PER_SEC / ds.duration).min(1.0) as f32 } else { 0.0 },
            ..Default::default()
        };
        if !ds.loaded {
            info.title = SharedString::new();
        }
        if let Some((k, semis)) = heard(ds).filter(|_| ds.loaded) {
            let orig = key_of(ds).unwrap();
            info.key_code = music::camelot(k).into();
            info.key_name = music::key_name(k).into();
            info.key_color = music::key_color(k);
            info.key_shifted = semis != 0;
            let compat = heard(other).filter(|_| other.loaded).map(|(ok, _)| music::compatibility(k, ok));
            info.key_compat = compat.unwrap_or("").into();
            let mut tip = format!("Key {} ({})", music::key_name(orig), music::camelot(orig));
            if semis != 0 {
                tip += &format!(", heard as {} at this tempo ({}{} semitone)", music::key_name(k), if semis > 0 { "+" } else { "" }, semis);
            }
            tip += &format!(". Mixes well with {}.", music::compatible_keys(k).join(", "));
            if let Some(c) = compat {
                tip += &format!(" Versus the other deck: {c}.");
            }
            tip += " Click for the key wheel.";
            info.key_tip = tip.into();
        } else {
            info.key_pending = ds.loaded && (!ds.analyzed || ds.analysis_partial);
        }
        if s.info.row_data(d).as_ref() != Some(&info) {
            s.info.set_row_data(d, info);
        }
        // Controls.
        let loop_beats = match (ds.loop_start, ds.loop_end, ds.bpm) {
            (Some(a), Some(b), Some(bpm)) => (b - a) * bpm / 60.0,
            _ => 0.0,
        };
        for k in 0..4 {
            let v = ds.stem_gain[k];
            if s.stem_gain[d].row_data(k) != Some(v) {
                s.stem_gain[d].set_row_data(k, v);
            }
        }
        let ctl = DeckCtl {
            playing: ds.playing,
            synced: ds.synced,
            keylock: ds.keylock,
            pfl: ds.pfl,
            scratching: ds.scratching,
            tempo: ds.tempo as f32,
            tempo_target: ds.tempo_target as f32,
            tempo_text: tempo_text(ds.tempo).into(),
            tempo_tip: if (ds.tempo_target - ds.tempo).abs() > 0.000_05 { format!("gliding to {}", tempo_text(ds.tempo_target)) } else { String::new() }.into(),
            rate: ds.rate as f32,
            cue: ds.cue as f32,
            loop_on: ds.loop_start.is_some() && ds.loop_end.is_some(),
            loop_start: ds.loop_start.unwrap_or(0.0) as f32,
            loop_end: ds.loop_end.unwrap_or(0.0) as f32,
            loop_in_on: ds.loop_in.is_some(),
            loop_in: ds.loop_in.unwrap_or(0.0) as f32,
            loop_beats: loop_beats as f32,
            bar_jump: ds.bar_jump.is_some(),
            bar_jump_at: ds.bar_jump.map_or(0.0, |j| j.0) as f32,
            bar_jump_to: ds.bar_jump.map_or(0.0, |j| j.1) as f32,
            gain: music::gain_to_knob(ds.gain as f64) as f32,
            hi: music::gain_to_knob(ds.eq[2] as f64) as f32,
            mid: music::gain_to_knob(ds.eq[1] as f64) as f32,
            low: music::gain_to_knob(ds.eq[0] as f64) as f32,
            filter: ((ds.filter + 1.0) / 2.0),
            volume: ds.volume,
            echo: ds.echo,
            reverb: ds.reverb,
            echo_beats: ds.echo_beats as f32,
            echo_label: match ds.echo_beats {
                b if (b - 0.25).abs() < 0.01 => "¼",
                b if (b - 0.5).abs() < 0.01 => "½",
                b if (b - 0.75).abs() < 0.01 => "¾",
                b if (b - 1.0).abs() < 0.01 => "1",
                b if (b - 2.0).abs() < 0.01 => "2",
                _ => "·",
            }
            .into(),
            cues: ModelRc::from(s.cues[d].clone()),
            stem_gain: ModelRc::from(s.stem_gain[d].clone()),
        };
        if s.ctl.row_data(d).as_ref() != Some(&ctl) {
            s.ctl.set_row_data(d, ctl);
        }
        // Auto DJ's mix point on this deck.
        let mark = am
            .as_ref()
            .and_then(|am| {
                let to = am.get("to")?.as_u64()? as usize;
                let secs = am.get("secs")?.as_f64()?;
                if to == d {
                    Some(MixMark { on: true, kind: "in".into(), at: am.get("in_at")?.as_f64()? as f32, len: secs as f32 })
                } else {
                    let out = am.get("out_at")?.as_f64()?;
                    Some(MixMark { on: true, kind: "out".into(), at: out as f32, len: (secs * ds.rate) as f32 })
                }
            })
            .filter(|_| ds.loaded)
            .unwrap_or_default();
        if s.marks.row_data(d).as_ref() != Some(&mark) {
            s.marks.set_row_data(d, mark);
        }
    }
    g.set_plan_custom(am.as_ref().and_then(|a| a.get("custom")).and_then(|c| c.as_bool()).unwrap_or(false));
    let playing = g.get_playing();
    for d in 0..2 {
        if playing.row_data(d) != Some(snap.decks[d].playing) {
            playing.set_row_data(d, snap.decks[d].playing);
        }
    }
    // Skip buttons.
    let can = g.get_can_skip();
    let tip = g.get_skip_tip();
    for d in 0..2 {
        let has = s.deck_song(d).is_some();
        let live = active == d;
        can.set_row_data(d, has && (live || auto));
        let t = if live {
            "Skip: mix into the next track now"
        } else if auto {
            "Skip the track cued here: Auto DJ cues the one after it"
        } else {
            "Skipping the cued track needs Auto DJ on (it picks the next one). Load another track here instead."
        };
        if tip.row_data(d).map_or(true, |x| x != t) {
            tip.set_row_data(d, t.into());
        }
    }
    // Auto DJ status.
    let mix_secs = s.pv.get("mix_secs").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let (what, why) = if snap.transitioning {
        ("mixing…".to_string(), String::new())
    } else if mix_secs <= 0.0 {
        ("gapless".to_string(), String::new())
    } else {
        let ramp = am.as_ref().and_then(ramp_text);
        let sync = am.as_ref().and_then(|a| a.get("sync")).and_then(|x| x.as_bool()).unwrap_or_else(|| s.pv.get("sync_mix").and_then(|x| x.as_bool()).unwrap_or(false));
        let secs = am.as_ref().and_then(|a| a.get("secs")).and_then(|x| x.as_f64()).unwrap_or(mix_secs);
        let manual = s.pv.get("crossfade").and_then(|x| x.as_f64()).unwrap_or(0.0) > 0.0;
        let reason = am.as_ref().map(|a| str_of(a, "reason")).unwrap_or_default();
        match ramp {
            Some(r) => (r, String::new()),
            None => (format!("{}s {}{}", secs.round(), if sync { "beat-matched" } else { "fade" }, if manual { "" } else { " (auto)" }), reason),
        }
    };
    g.set_auto_what(what.into());
    g.set_auto_why(why.into());
    g.set_cue_split(snap.cue_split);
    g.set_cue_volume(snap.cue_volume);
    g.set_quant(snap.pad_quant as i32);
    drop(s);
    stems_ui(st, &g, snap);
    pads_ui(st, &g, snap);
    update_now(st, snap);
    if g.get_key_wheel() {
        key_wheel(st, &g, snap);
    }
    if g.get_layout() == "simple" {
        simple_slow(st, &g, snap, pos);
    }
}

/// A tempo as the change from the track's own: always signed, two decimals ("+0.00%").
fn tempo_text(tempo: f64) -> String {
    let pct = (tempo - 1.0) * 100.0;
    let pct = if pct.abs() < 0.005 { 0.0 } else { pct };
    format!("{pct:+.2}%")
}

fn ramp_text(am: &Value) -> Option<String> {
    let target = am.get("target_bpm")?.as_f64()?;
    let to = am.get("to")?.as_u64()? as usize;
    if am.get("ramping").and_then(|x| x.as_bool()).unwrap_or(false) {
        return Some(format!("ramping {} → {:.1} BPM", if to == 1 { "A" } else { "B" }, target));
    }
    if am.get("lead_secs").and_then(|x| x.as_f64()).unwrap_or(0.0) > 0.0 {
        return Some(format!("will ease to {} BPM", target.round()));
    }
    None
}

fn stems_ui(st: &Shared, _g: &Dj, snap: &EngineSnapshot) {
    let mut maps = Vec::new();
    {
        let s = st.borrow();
        let am = s.automix().cloned();
        for d in 0..2 {
            let ds = &snap.decks[d];
            let id = s.deck_song(d).map(|x| str_of(x, "id")).unwrap_or_default();
            let mut u = StemUi { mode: "none".into(), in_at: -1.0, ..Default::default() };
            if ds.loaded && !id.is_empty() {
                let job = s.jobs.iter().find(|j| str_of(j, "song_id") == id && str_of(j, "state") != "done");
                if ds.stems {
                    u.mode = "stems".into();
                    u.can_stop = ds.stems_ready < 1.0 && job.is_some_and(|j| str_of(j, "state") != "error");
                    u.map_on = ds.stems_ready < 1.0 && !ds.stem_map.is_empty();
                    if u.map_on {
                        maps.push((d, ds.stem_map.clone()));
                    }
                    if let Some(am) = &am {
                        if am.get("to").and_then(|x| x.as_u64()) == Some(d as u64) && ds.duration > 0.0 {
                            u.in_at = (am.get("in_at").and_then(|x| x.as_f64()).unwrap_or(0.0) / ds.duration) as f32;
                        }
                    }
                    u.tip = format!(
                        "Still separating: {}% done, starting {}. Parts not done yet play the full mix.",
                        (ds.stems_ready * 100.0).round(),
                        if u.in_at >= 0.0 { "where Auto DJ brings this track in" } else { "from where it's playing" }
                    )
                    .into();
                } else if let Some((got, total)) = s.model_dl {
                    u.mode = "model".into();
                    u.progress = (got / total.max(1.0)) as f32;
                    u.label = format!("Downloading the stem model… {}%", (u.progress * 100.0).round()).into();
                } else if let Some(j) = job {
                    let state = str_of(j, "state");
                    let progress = j.get("progress").and_then(|x| x.as_f64()).unwrap_or(0.0);
                    u.mode = "job".into();
                    u.error = state == "error";
                    u.progress = progress as f32;
                    u.label = match state.as_str() {
                        "error" => format!("Couldn't separate: {}", str_of(j, "error")),
                        "waiting" => "Waiting for the track to finish loading…".into(),
                        "loading" => "Starting the separator…".into(),
                        "queued" => "Queued…".into(),
                        _ => {
                            let eta = j.get("eta").and_then(|x| x.as_f64()).map(|e| {
                                let r = (e / 10.0).ceil() * 10.0;
                                if r > 60.0 {
                                    format!(" · {} min left", (e / 60.0).ceil())
                                } else {
                                    format!(" · {} s left", r)
                                }
                            });
                            format!("Separating stems… {}%{}", (progress * 100.0).round(), eta.unwrap_or_default())
                        }
                    }
                    .into();
                } else {
                    u.mode = "idle".into();
                }
            }
            let old = s.stems.row_data(d).unwrap_or_default();
            u.map = old.map.clone();
            if old != u {
                s.stems.set_row_data(d, u);
            }
        }
    }
    // The separated-so-far picture, redrawn only when it changes.
    for (d, map) in maps {
        let mut s = st.borrow_mut();
        if s.stem_maps[d] != map {
            s.stem_maps[d] = map.clone();
            if let Some(mut u) = s.stems.row_data(d) {
                u.map = wave::chunk_map(&map);
                s.stems.set_row_data(d, u);
            }
        }
    }
}

fn pads_ui(st: &Shared, g: &Dj, snap: &EngineSnapshot) {
    let s = st.borrow();
    let mut live = [false; 4];
    let mut used = [false; 4];
    let mut any = false;
    let rows: Vec<PadUi> = snap
        .pads
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mode = serde_json::to_value(p.mode).ok().and_then(|m| m.as_str().map(|x| x.to_string())).unwrap_or_else(|| "oneshot".into());
            let b = i / 8;
            if b < 4 {
                live[b] |= p.playing || p.pending;
                used[b] |= p.loaded;
            }
            any |= p.playing;
            let icon = match mode.as_str() {
                "hold" => "✋",
                "toggle" => "⏯",
                _ => "▸",
            };
            let mut tag = if p.looped { format!("⟲{}", p.beats) } else { String::new() };
            if mode != "oneshot" || !p.looped {
                tag = format!("{tag} {icon}").trim().to_string();
            }
            let how = match mode.as_str() {
                "hold" => "plays while you hold it",
                "toggle" => "press to start, press again to stop",
                _ => "plays through once (press again to restart)",
            };
            PadUi {
                loaded: p.loaded,
                name: p.name.clone().into(),
                playing: p.playing,
                pending: p.pending,
                looped: p.looped,
                mode: mode.into(),
                tag: tag.into(),
                tip: if p.loaded {
                    format!("{}: {}{}. Right-click to edit", p.name, if p.looped { format!("beat-locked loop ({} beats), ", p.beats) } else { String::new() }, how).into()
                } else {
                    "Empty: click to load a sound, capture a loop from a deck, or drag a track here".into()
                },
                progress: (p.progress * 50.0).round() / 50.0,
                gain: p.gain,
                start: p.start as f32,
                end: p.end as f32,
                beats: p.beats as f32,
            }
        })
        .collect();
    if s.pads.row_count() != rows.len() {
        s.pads.set_vec(rows);
    } else {
        for (i, r) in rows.into_iter().enumerate() {
            if s.pads.row_data(i).as_ref() != Some(&r) {
                s.pads.set_row_data(i, r);
            }
        }
    }
    let bl = g.get_bank_live();
    let bu = g.get_bank_used();
    for k in 0..4 {
        if bl.row_data(k) != Some(live[k]) {
            bl.set_row_data(k, live[k]);
        }
        if bu.row_data(k) != Some(used[k]) {
            bu.set_row_data(k, used[k]);
        }
    }
    g.set_sampler_live(any);
}

// ---------------------------------------------------------------------------------------------
// coach

fn bar_pos(ds: &DeckSnapshot, p: f64) -> Option<(i64, i64, i64)> {
    let bpm = ds.bpm?;
    let beats = ((p - ds.beat_offset) * bpm / 60.0).floor() as i64;
    if beats < 0 {
        return None;
    }
    Some((beats / 4 + 1, beats % 4 + 1, 16 - beats % 16))
}

fn coach(st: &Shared, g: &Dj, snap: &EngineSnapshot, pos: [f64; 2]) {
    let s = st.borrow();
    let bars = g.get_bar_text();
    let phrase = g.get_phrase();
    for d in 0..2 {
        let b = if snap.decks[d].loaded { bar_pos(&snap.decks[d], pos[d]) } else { None };
        let (t, n) = match b {
            Some((bar, beat, to)) => (format!("{bar}.{beat}"), (16 - to + 1) as i32),
            None => ("-".to_string(), 0),
        };
        if bars.row_data(d).map_or(true, |x| x != t.as_str()) {
            bars.set_row_data(d, t.into());
        }
        if phrase.row_data(d) != Some(n) {
            phrase.set_row_data(d, n);
        }
    }
    let tips = coach_tips(&s, snap, pos);
    let (t0, tone) = tips.first().cloned().unwrap_or_default();
    g.set_tip(t0.into());
    g.set_tip_tone(tone.into());
    g.set_tip_more(tips.get(1).map(|x| x.0.clone()).unwrap_or_default().into());
}

fn coach_tips(s: &St, snap: &EngineSnapshot, pos: [f64; 2]) -> Vec<(String, &'static str)> {
    let [a, b] = &snap.decks;
    let names = ["A", "B"];
    if s.auto() {
        return vec![("Auto DJ is mixing your queue. Watch the crossfader and tempo move, or load a deck to take over.".into(), "")];
    }
    if !a.loaded && !b.loaded {
        return vec![("Drag a track onto each deck from the list below. Start with two tracks of similar tempo.".into(), "")];
    }
    if !a.loaded || !b.loaded {
        return vec![(format!("Load a second track onto deck {}. Pick one within a few BPM of the first.", if a.loaded { "B" } else { "A" }), "")];
    }
    if !a.analyzed || !b.analyzed {
        return vec![("Analysing the tracks for tempo, beats and key…".into(), "")];
    }
    let playing = if a.playing { 0 } else if b.playing { 1 } else { 9 };
    if playing == 9 {
        return vec![("Press play on one deck. That's your 'live' track. The other one is what you'll mix in.".into(), "")];
    }
    let live = &snap.decks[playing];
    let ni = 1 - playing;
    let next = &snap.decks[ni];
    let (l, n) = (names[playing], names[ni]);
    let (Some(lbpm), Some(nbpm)) = (live.bpm, next.bpm) else { return vec![] };
    let d_bpm = nbpm * next.rate - lbpm * live.rate;
    let mut tips: Vec<(String, &'static str)> = Vec::new();
    if let (Some((nk, _)), Some((lk, _))) = (heard(next), heard(live)) {
        if music::compatibility(nk, lk) == "clash" {
            tips.push((
                format!(
                    "Keys may clash ({} vs {}). Mix quickly, or pick a track in {}.",
                    music::camelot(lk),
                    music::camelot(nk),
                    music::compatible_keys(lk).join(" / ")
                ),
                "warn",
            ));
        }
    }
    if !next.playing {
        if d_bpm.abs() > 0.05 {
            let pct = ((lbpm * live.rate) / nbpm - 1.0) * 100.0;
            tips.insert(
                0,
                (
                    format!(
                        "Deck {n} is {:.1} BPM {} than {l}. Press SYNC on {n}, or set its tempo to {}{:.1}% by hand.",
                        d_bpm.abs(),
                        if d_bpm > 0.0 { "faster" } else { "slower" },
                        if pct > 0.0 { "+" } else { "" },
                        pct
                    ),
                    "",
                ),
            );
        } else if next.eq[0] > 0.3 {
            tips.insert(0, (format!("Tempos match. Turn deck {n}'s LOW all the way down first, so two bass lines don't fight when it comes in."), ""));
        } else if let Some((_, _, to)) = bar_pos(live, pos[playing]) {
            let when = if to == 16 { "now!".to_string() } else { format!("{to} beat{} until {l}'s next 4-bar phrase.", if to > 1 { "s" } else { "" }) };
            tips.insert(0, (format!("Ready. Start {n} on a phrase: {when} Keep the crossfader on {l} and listen in your cue ear."), if to == 16 { "good" } else { "" }));
        }
        return tips;
    }
    let ph = |d: &DeckSnapshot, bpm: f64, p: f64| ((p - d.beat_offset) * bpm / 60.0).rem_euclid(1.0);
    let mut diff = ph(next, nbpm, pos[ni]) - ph(live, lbpm, pos[playing]);
    diff = (diff + 1.5).rem_euclid(1.0) - 0.5;
    let ms = diff * 60000.0 / (lbpm * live.rate);
    if d_bpm.abs() > 0.05 {
        tips.insert(0, (format!("Tempos differ by {:.2} BPM, so the beats will drift apart. Press SYNC on {n}.", d_bpm), "warn"));
    } else if ms.abs() > 12.0 {
        tips.insert(
            0,
            (format!("Beats are {:.0} ms apart ({n} {}). Move {n}'s BEND slider {} briefly to nudge it into line.", ms.abs(), if ms > 0.0 { "ahead" } else { "behind" }, if ms > 0.0 { "down" } else { "up" }), "warn"),
        );
    } else {
        let x = snap.crossfader as f64;
        let toward = if ni == 1 { x } else { -x };
        if toward < 0.9 {
            tips.insert(0, (format!("Locked in. Bring {n} in: slide the crossfader towards {n} over 8–16 beats, then swap bass on a downbeat (LOW down on {l}, up on {n}). Or press Mix ▸ and watch how it's done."), "good"));
        } else if live.volume > 0.05 {
            tips.insert(0, (format!("Mix done! {n} is now live. Stop {l} and load the next track onto it."), "good"));
        }
    }
    tips
}

// ---------------------------------------------------------------------------------------------
// key wheel

fn key_wheel(st: &Shared, g: &Dj, snap: &EngineSnapshot) {
    let playing: Vec<(usize, Key)> = (0..2).filter(|&d| snap.decks[d].loaded).filter_map(|d| heard(&snap.decks[d]).map(|(k, _)| (d, k))).collect();
    let sig = format!("{playing:?}");
    let mut s = st.borrow_mut();
    if s.wheel_sig == sig && g.get_wheel().row_count() > 0 {
        return;
    }
    s.wheel_sig = sig;
    drop(s);
    let c = 200.0f64;
    let mut cells = Vec::new();
    for (r0, r1, minor) in [(190.0f64, 128.0f64, false), (126.0, 64.0, true)] {
        for i in 0..12 {
            let n = (i + 1) as u8;
            let a0 = (n as f64 - 1.0) / 12.0 * std::f64::consts::TAU - std::f64::consts::PI / 12.0 - std::f64::consts::FRAC_PI_2 + std::f64::consts::TAU / 12.0;
            let a1 = a0 + std::f64::consts::TAU / 12.0;
            let p = |r: f64, a: f64| format!("{:.2} {:.2}", c + r * a.cos(), c + r * a.sin());
            let path = format!("M {} A {r0} {r0} 0 0 1 {} L {} A {r1} {r1} 0 0 0 {} Z", p(r0, a0), p(r0, a1), p(r1, a1), p(r1, a0));
            let mid = (a0 + a1) / 2.0;
            let rm = (r0 + r1) / 2.0;
            let here: Vec<&str> = playing.iter().filter(|(_, k)| music::camelot_num(*k) == n && k.minor == minor).map(|(d, _)| if *d == 0 { "A" } else { "B" }).collect();
            let compat = playing.iter().any(|(_, k)| {
                let pn = music::camelot_num(*k) as i32;
                let step = (n as i32 - pn).rem_euclid(12).min((pn - n as i32).rem_euclid(12));
                (k.minor == minor && step <= 1) || (pn == n as i32 && k.minor != minor)
            });
            cells.push(WheelCell {
                commands: path.into(),
                fill: music::camelot_color(n, minor),
                lx: (c + rm * mid.cos()) as f32,
                ly: (c + rm * mid.sin()) as f32,
                code: format!("{n}{}", if minor { "A" } else { "B" }).into(),
                name: music::key_name(music::from_camelot(n, minor)).into(),
                decks: here.join("+").into(),
                dim: !playing.is_empty() && !compat,
                here: !here.is_empty(),
            });
        }
    }
    g.set_wheel(ModelRc::from(Rc::new(VecModel::from(cells))));
    let note = if playing.is_empty() {
        "Load tracks on the decks to see their keys and matches here.".to_string()
    } else {
        format!(
            "Highlighted: {} and the keys that mix with {}. Tempo changes without key lock shift the key, and that's accounted for.",
            playing.iter().map(|(d, k)| format!("deck {} in {}", if *d == 0 { "A" } else { "B" }, music::key_name(*k))).collect::<Vec<_>>().join(", "),
            if playing.len() > 1 { "them" } else { "it" }
        )
    };
    g.set_wheel_note(note.into());
}

// ---------------------------------------------------------------------------------------------
// simple mixer

fn simple_slow(st: &Shared, g: &Dj, snap: &EngineSnapshot, pos: [f64; 2]) {
    let mut s = st.borrow_mut();
    let a = s.active();
    let b = 1 - a;
    let am = s.automix().cloned();
    let next = s.deck_song(b).map(|x| str_of(x, "id"));
    let key = format!("{:?}|{:?}", next, am.as_ref().and_then(|x| x.get("custom")).and_then(|x| x.as_bool()));
    let da = &snap.decks[a];
    let bar_a = da.bpm.map_or(2.0, |bpm| 240.0 / (bpm * da.rate.max(0.01)));
    if next.is_some() && s.sm.seeded != key && !s.sm.dragging {
        s.sm.seeded = key;
        if let Some(am) = &am {
            let bar = am.get("bar_secs").and_then(|x| x.as_f64()).filter(|x| *x > 0.0).unwrap_or(bar_a);
            s.sm.bars = ((am.get("secs").and_then(|x| x.as_f64()).unwrap_or(16.0) / bar).round() as i32).max(1);
            s.sm.style = match str_of(am, "style").as_str() {
                "BassSwap" => "bass",
                "Filter" => "filter",
                "Stems" => "stems",
                _ => "fade",
            }
            .into();
            s.sm.out_at = am.get("out_at").and_then(|x| x.as_f64());
            s.sm.in_at = am.get("in_at").and_then(|x| x.as_f64()).unwrap_or(0.0);
        } else {
            s.sm.out_at = None;
            s.sm.in_at = 0.0;
        }
    }
    let bar = am.as_ref().and_then(|x| x.get("bar_secs")).and_then(|x| x.as_f64()).filter(|x| *x > 0.0).unwrap_or(bar_a);
    let mix_secs = s.sm.bars as f64 * bar;
    g.set_sm_bars(s.sm.bars);
    g.set_sm_style(s.sm.style.clone().into());
    g.set_sm_bars_secs(mix_secs as f32);
    g.set_sm_span(mix_secs.max(10.0).max(40.0f64.max(mix_secs + 30.0)) as f32);
    g.set_sm_in_at(s.sm.in_at as f32);
    g.set_sm_custom(am.as_ref().and_then(|x| x.get("custom")).and_then(|x| x.as_bool()).unwrap_or(false));
    let head = match &am {
        Some(am) => {
            let custom = am.get("custom").and_then(|x| x.as_bool()).unwrap_or(false);
            let reason = str_of(am, "reason");
            let mut h = if custom { "your settings".to_string() } else if reason.is_empty() { "Auto DJ's plan".to_string() } else { format!("Auto DJ's plan · {reason}") };
            if let Some(r) = ramp_text(am) {
                h += &format!(" · {r}");
            }
            h
        }
        None => String::new(),
    };
    g.set_sm_head(head.into());
    let out = s.sm.out_at.unwrap_or_else(|| (pos[a] + 4.0).min(da.duration));
    g.set_sm_out_text(format!("Mixes out at {}", music::fmt_time(out)).into());
    g.set_sm_in_text(format!("Comes in from {}", music::fmt_time(s.sm.in_at)).into());
}

/// Every frame in the simple mixer: the mix-out point follows the playhead when there's no
/// plan, and the lane pictures are redrawn when the view leaves them.
fn simple_fast(st: &Shared, snap: &EngineSnapshot, pos: [f64; 2]) {
    let scale = st.borrow().scale();
    let Some(ui) = st.borrow().ui() else { return };
    let g = ui.global::<Dj>();
    let (a, out, in_at, span, w, h) = {
        let s = st.borrow();
        let a = s.active();
        let out = s.sm.out_at.unwrap_or_else(|| (pos[a] + 4.0).min(snap.decks[a].duration));
        (a, out, s.sm.in_at, g.get_sm_span() as f64, s.sm.w, s.sm.h)
    };
    g.set_sm_out_at(out as f32);
    let (pw, ph) = ((w * scale).round() as u32, (h * scale).round() as u32);
    if pw < 8 || ph < 8 {
        return;
    }
    let t0 = out - 12.0;
    for (lane, d, view) in [(0, a, t0), (1, 1 - a, t0 + in_at - out)] {
        let ds = &snap.decks[d];
        let mut s = st.borrow_mut();
        let wv = &s.waves[d];
        let key = format!("{}:{}:{pw}x{ph}:{span}:{:?}:{}", ds.load_id, wv.bytes.len(), ds.bpm, ds.beat_offset);
        let inside = view >= wv.lane_start && view + span <= wv.lane_start + span * 3.0;
        if key == wv.lane_key && inside {
            continue;
        }
        let start = view - span;
        let grid = ds.bpm.map(|b| wave::Grid { bpm: b, offset: ds.beat_offset });
        let (img, lines) = if ds.loaded { wave::lane(&wv.bytes, start, span * 3.0, pw * 3, ph, grid.as_ref(), scale) } else { (Image::default(), Image::default()) };
        s.waves[d].lane_key = key;
        s.waves[d].lane_start = start;
        drop(s);
        g.set_lane_secs((span * 3.0) as f32);
        if lane == 0 {
            g.set_lane_a(img);
            g.set_lane_grid_a(lines);
            g.set_lane_start_a(start as f32);
        } else {
            g.set_lane_b(img);
            g.set_lane_grid_b(lines);
            g.set_lane_start_b(start as f32);
        }
    }
}

fn sm_push(st: &Shared) {
    let s = st.borrow();
    if !s.auto() {
        return;
    }
    let b = 1 - s.active();
    let Some(next) = s.deck_song(b).map(|x| str_of(x, "id")) else { return };
    let o = MixOverride { to_song: next, out_at: s.sm.out_at, in_at: Some(s.sm.in_at), bars: Some(s.sm.bars as f64), style: Some(s.sm.style.clone()) };
    let core = s.ctx.core.clone();
    drop(s);
    cmd::automix_override(&core, Some(o));
}

// ---------------------------------------------------------------------------------------------
// actions

fn ensure_stem_model(st: &Shared, then: impl FnOnce() + 'static) {
    let ctx = st.borrow().ctx.clone();
    let info = serde_json::to_value(cmd::stems_info(&ctx.core)).unwrap_or(Value::Null);
    // The model the setting resolves to (Auto: what Auto picks on this computer) must be there.
    let setting = info.get("setting").and_then(|x| x.as_str()).unwrap_or("auto");
    let wanted = if setting == "auto" { info.get("auto_pick").and_then(|x| x.as_str()).unwrap_or("full") } else { setting };
    let ready = info
        .get("models")
        .and_then(|m| m.as_array())
        .and_then(|m| m.iter().find(|x| x.get("id").and_then(|i| i.as_str()) == Some(wanted)))
        .and_then(|x| x.get("downloaded").and_then(|d| d.as_bool()))
        .unwrap_or_else(|| info.get("model_ready").and_then(|x| x.as_bool()).unwrap_or(false));
    if ready {
        then();
        return;
    }
    let mb = info.get("model_bytes").and_then(|x| x.as_f64()).unwrap_or(0.0) / 1e6;
    let st2 = st.clone();
    ask(
        st,
        &format!("Download the stem model ({} MB)?", mb.round()),
        "Stem separation runs on this computer and needs this one-time download. Separating a song takes a bit over half as long as the song.",
        "Download",
        move |ok| {
            if !ok {
                return;
            }
            st2.borrow_mut().model_dl = Some((0.0, 1.0));
            refresh(&st2, true);
            let st3 = st2.clone();
            let core = ctx.core.clone();
            let app = core.app.clone();
            let cell = SendCell(Some(Box::new(then) as Box<dyn FnOnce()>));
            let st_cell = SendCell(st3);
            blackbird_core::host::async_runtime::spawn(async move {
                let r = cmd::stems_download_model(&core, app, String::new()).await;
                let _ = slint::invoke_from_event_loop(move || {
                    let (mut cell, st_cell) = (cell, st_cell);
                    st_cell.0.borrow_mut().model_dl = None;
                    match r {
                        Ok(()) => {
                            if let Some(f) = cell.0.take() {
                                f();
                            }
                        }
                        Err(e) => toast(&st_cell.0, e),
                    }
                    refresh(&st_cell.0, true);
                });
            });
        },
    );
}

fn result_song(st: &Shared, idx: i32) -> Option<Song> {
    let s = st.borrow();
    song_of(s.results.get(usize::try_from(idx).ok()?)?)
}

fn result_track(st: &Shared, idx: i32) -> Option<super::library::model::T> {
    let s = st.borrow();
    super::library::model::Track::from_value(s.results.get(usize::try_from(idx).ok()?)?).map(Rc::new)
}

fn search(st: &Shared, q: String) {
    let seq = {
        let mut s = st.borrow_mut();
        s.search_seq += 1;
        s.search_seq
    };
    let q = q.trim().to_string();
    if q.is_empty() {
        {
            let mut s = st.borrow_mut();
            s.found.clear();
            s.results.clear();
            s.results_info.clear();
        }
        rebuild_rows(st);
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().set_search_note("Type above to search your library.".into());
        }
        return;
    }
    let st2 = st.clone();
    let ctx = st.borrow().ctx.clone();
    st.borrow().search_timer.start(TimerMode::SingleShot, Duration::from_millis(250), move || {
        if let Some(ui) = st2.borrow().ui() {
            ui.global::<Dj>().set_search_note("Searching…".into());
        }
        let q2 = q.clone();
        let st3 = st2.clone();
        bg_ui(
            &ctx,
            move |core| {
                let mut p = std::collections::HashMap::new();
                p.insert("query".to_string(), json!(q2));
                p.insert("songCount".to_string(), json!(100));
                p.insert("artistCount".to_string(), json!(0));
                p.insert("albumCount".to_string(), json!(0));
                let r = blackbird_core::host::async_runtime::block_on(cmd::api(core, "search3".into(), Some(p)));
                let songs = |v: &Value| -> Option<Vec<Value>> {
                    let sr = v.get("searchResult3").or_else(|| v.get("subsonic-response").and_then(|x| x.get("searchResult3")))?;
                    Some(sr.get("song").and_then(|x| x.as_array()).cloned().unwrap_or_default())
                };
                match r {
                    Ok(v) => songs(&v).unwrap_or_default(),
                    Err(_) => {
                        let v = cmd::local_search(core, q2.clone());
                        v.get("song").and_then(|x| x.as_array()).cloned().or_else(|| songs(&v)).unwrap_or_default()
                    }
                }
            },
            move |songs| {
                if st3.borrow().search_seq != seq {
                    return;
                }
                let n = songs.len();
                {
                    let mut s = st3.borrow_mut();
                    s.found = songs;
                    s.results_info.clear();
                    sort_results(&mut s);
                }
                rebuild_rows(&st3);
                fetch_results_info(&st3);
                if let Some(ui) = st3.borrow().ui() {
                    ui.global::<Dj>().set_search_note(if n == 0 { "Nothing found.".into() } else { SharedString::new() });
                }
            },
        );
    });
}

fn pick_file(then: impl FnOnce(String) + Send + 'static) {
    std::thread::spawn(move || {
        let tries: [(&str, &[&str]); 2] = [
            ("zenity", &["--file-selection", "--title=Load a sound onto the pad", "--file-filter=Audio | *.wav *.mp3 *.flac *.ogg *.opus *.m4a *.aac *.aif *.aiff"]),
            ("kdialog", &["--getopenfilename", ".", "*.wav *.mp3 *.flac *.ogg *.opus *.m4a *.aac *.aif *.aiff"]),
        ];
        for (prog, args) in tries {
            if let Ok(out) = std::process::Command::new(prog).args(args).output() {
                let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !path.is_empty() {
                    then(path);
                }
                return;
            }
        }
    });
}

fn callbacks(ui: &AppWindow, st: &Shared) {
    let g = ui.global::<Dj>();
    let ctx = st.borrow().ctx.clone();
    let core = ctx.core.clone();
    macro_rules! on {
        ($name:ident, |$st:ident, $core:ident $(, $a:ident : $t:ty)*| $body:expr) => {{
            let stc = st.clone();
            let corec = core.clone();
            #[allow(unused_variables)]
            g.$name(move |$($a: $t),*| {
                let $st = &stc;
                #[allow(unused_variables)]
                let $core = &corec;
                $body;
                refresh($st, true);
                ensure_timer($st);
            });
        }};
    }
    {
        let st = st.clone();
        g.on_shown(move || start(&st));
    }
    // ---- view ----
    on!(on_set_layout, |st, core, l: SharedString| {
        crate::prefs::set("blackbird-dj-layout", l.as_str());
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().set_layout(l);
        }
        st.borrow_mut().waves.iter_mut().for_each(|w| w.lane_key.clear());
    });
    on!(on_set_coach, |st, core, on: bool| {
        crate::prefs::set("blackbird-coach", if on { "on" } else { "off" });
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().set_coach(on);
        }
    });
    on!(on_set_scrub_link, |st, core, on: bool| {
        crate::prefs::set("blackbird-scrub-link", if on { "1" } else { "0" });
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().set_scrub_link(on);
        }
    });
    on!(on_set_mx_more, |st, core, on: bool| {
        crate::prefs::set("blackbird-mx-more", if on { "1" } else { "0" });
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().set_mx_more(on);
            ui.global::<Dj>().set_mx_more_set(true);
        }
    });
    on!(on_set_pad_mode, |st, core, d: i32, m: i32| {
        crate::prefs::set(&format!("blackbird-padmode-{d}"), ["cues", "loop", "sampler"][m.clamp(0, 2) as usize]);
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().get_pad_mode().set_row_data(d as usize, m);
        }
    });

    // ---- decks ----
    on!(on_deck_toggle, |st, core, d: i32| { let _ = cmd::deck_toggle(core, d as usize); });
    on!(on_deck_cue, |st, core, d: i32| { let _ = cmd::deck_cue(core, d as usize); });
    on!(on_deck_sync, |st, core, d: i32| {
        if !cmd::deck_sync(core, d as usize).unwrap_or(false) {
            toast(st, "Can't sync: both decks need a detected BPM within range");
        }
    });
    on!(on_deck_skip, |st, core, d: i32| {
        let title = st.borrow().deck_song(d as usize).map(|x| str_of(x, "title"));
        let st2 = st.clone();
        bg_ui(&st.borrow().ctx, move |c| cmd::skip_deck(c, d as usize), move |_| {
            if let Some(t) = title.filter(|t| !t.is_empty()) {
                toast(&st2, format!("Skipped {t}"));
            }
            refresh(&st2, true);
        });
    });
    on!(on_deck_set, |st, core, d: i32, p: SharedString, v: f32| {
        let v = v as f64;
        let (param, value) = match p.as_str() {
            "gain" | "high" | "mid" | "low" => (p.as_str(), music::knob_to_gain(v)),
            "filter" => ("filter", v * 2.0 - 1.0),
            other => (other, v),
        };
        let _ = cmd::deck_set(core, d as usize, param.to_string(), value);
    });
    on!(on_deck_nudge, |st, core, d: i32, v: f32| { let _ = cmd::deck_set(core, d as usize, "nudge".into(), v as f64); });
    on!(on_tempo_reset, |st, core, d: i32| { let _ = cmd::deck_set(core, d as usize, "tempo_reset".into(), 0.0); });
    on!(on_deck_keylock, |st, core, d: i32| {
        let on = core.engine.lock().decks[d as usize].keylock;
        let _ = cmd::deck_keylock(core, d as usize, !on);
    });
    on!(on_deck_seek, |st, core, d: i32, f: f32, q: bool| {
        let dur = core.engine.lock().decks[d as usize].length_secs();
        let _ = cmd::deck_seek(core, d as usize, f as f64 * dur, Some(q));
    });
    on!(on_hotcue, |st, core, d: i32, n: i32, a: SharedString| { let _ = cmd::deck_hotcue(core, d as usize, n as usize, Some(a.to_string())); });
    on!(on_deck_reset, |st, core, d: i32| { let _ = cmd::deck_reset(core, d as usize); });
    on!(on_deck_loop, |st, core, d: i32, a: SharedString, b: f32| { let _ = cmd::deck_loop(core, d as usize, a.to_string(), Some(b as f64)); });
    on!(on_grid, |st, core, d: i32, a: SharedString, v: f32| {
        if let Err(e) = cmd::deck_grid(core, d as usize, a.to_string(), Some(v as f64)) {
            toast(st, e);
        }
        st.borrow_mut().waves[d as usize].strip_key.clear();
    });
    on!(on_set_bpm, |st, core, d: i32, b: f32| {
        let _ = cmd::deck_set_bpm(core, d as usize, if b > 0.0 { Some(b as f64) } else { None });
        st.borrow_mut().waves[d as usize].strip_key.clear();
    });
    on!(on_tap, |st, core| {
        let mut s = st.borrow_mut();
        let now = Instant::now();
        if s.taps.last().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(2)) {
            s.taps.clear();
        }
        s.taps.push(now);
        if s.taps.len() > 9 {
            s.taps.remove(0);
        }
        if let Some(ui) = s.ui() {
            let g = ui.global::<Dj>();
            if s.taps.len() >= 4 {
                let span = s.taps.last().unwrap().duration_since(s.taps[0]).as_secs_f64();
                let bpm = 60.0 * (s.taps.len() - 1) as f64 / span;
                g.set_tap_bpm(bpm as f32);
                g.set_tap_text(format!("{:.1} BPM", bpm).into());
            } else {
                g.set_tap_text("keep tapping…".into());
            }
        }
    });
    on!(on_tap_clear, |st, core| {
        st.borrow_mut().taps.clear();
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().set_tap_bpm(0.0);
            ui.global::<Dj>().set_tap_text("tap along to the beat".into());
        }
    });
    on!(on_scratch_start, |st, core, d: i32, both: bool| {
        let d = d as usize;
        st.borrow_mut().scratch[d] = Some(Scratch { trail: VecDeque::from([(Instant::now(), 0.0)]), pos: 0.0 });
        let _ = cmd::deck_scratch(core, d, "start".into(), None, Some(both));
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().set_scrubbing_both(both);
        }
    });
    on!(on_scratch_move, |st, core, d: i32, secs: f32| {
        let d = d as usize;
        let now = Instant::now();
        if let Some(sc) = st.borrow_mut().scratch[d].as_mut() {
            sc.pos += secs as f64;
            let p = sc.pos;
            sc.trail.push_back((now, p));
            while sc.trail.len() > 2 && now.duration_since(sc.trail[0].0) > Duration::from_millis(120) {
                sc.trail.pop_front();
            }
        }
        let _ = cmd::deck_scratch(core, d, "move".into(), Some(secs as f64), None);
    });
    on!(on_scratch_end, |st, core, d: i32| {
        let d = d as usize;
        // Speed over the last ~60 ms of movement; a hand that stopped first doesn't throw.
        let mut rate = 0.0;
        if let Some(sc) = st.borrow_mut().scratch[d].take() {
            let now = Instant::now();
            if let Some(last) = sc.trail.back() {
                if now.duration_since(last.0) < Duration::from_millis(45) {
                    let from = sc.trail.iter().find(|p| last.0.duration_since(p.0) <= Duration::from_millis(60)).unwrap_or(&sc.trail[0]);
                    let dt = last.0.duration_since(from.0).as_secs_f64();
                    if dt > 0.012 {
                        rate = (last.1 - from.1) / dt;
                    }
                }
            }
        }
        let _ = cmd::deck_scratch(core, d, "end".into(), Some(rate.clamp(-6.0, 6.0)), None);
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().set_scrubbing_both(false);
        }
    });
    on!(on_move_mark, |st, core, d: i32, t: f32| {
        let s = st.borrow();
        let Some(am) = s.automix().cloned() else { return };
        let to = am.get("to").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
        let Some(next) = s.deck_song(to).map(|x| str_of(x, "id")) else { return };
        let kind_in = to == d as usize;
        let bar = am.get("bar_secs").and_then(|x| x.as_f64()).filter(|x| *x > 0.0).unwrap_or(2.0);
        let o = MixOverride {
            to_song: next,
            out_at: if kind_in { am.get("out_at").and_then(|x| x.as_f64()) } else { Some(t as f64) },
            in_at: Some(if kind_in { t as f64 } else { am.get("in_at").and_then(|x| x.as_f64()).unwrap_or(0.0) }),
            bars: Some((am.get("secs").and_then(|x| x.as_f64()).unwrap_or(16.0) / bar).round().max(1.0)),
            style: Some(
                match str_of(&am, "style").as_str() {
                    "BassSwap" => "bass",
                    "Filter" => "filter",
                    "Stems" => "stems",
                    _ => "fade",
                }
                .into(),
            ),
        };
        drop(s);
        cmd::automix_override(core, Some(o));
    });
    on!(on_reset_plan, |st, core| { cmd::automix_override(core, None); });

    // ---- waveforms ----
    on!(on_wave_size, |st, core, d: i32, w: f32, h: f32| {
        let mut s = st.borrow_mut();
        let wv = &mut s.waves[d as usize];
        wv.w = w;
        wv.h = h;
    });
    on!(on_overview_size, |st, core, d: i32, w: f32, h: f32| {
        let mut s = st.borrow_mut();
        let wv = &mut s.waves[d as usize];
        wv.ow = w;
        wv.oh = h;
    });
    on!(on_wave_zoom, |st, core, d: i32, f: f32| {
        let mut s = st.borrow_mut();
        let d = d as usize;
        s.span[d] = (s.span[d] * f as f64).clamp(3.0, 40.0);
        let sp = s.span[d] as f32;
        if let Some(ui) = s.ui() {
            ui.global::<Dj>().get_span().set_row_data(d, sp);
        }
    });

    // ---- mixer ----
    on!(on_set_xf, |st, core, x: f32| { cmd::set_crossfader(core, x); });
    on!(on_mix_to, |st, core, to: i32| {
        if to < 0 {
            return;
        }
        let (bars, style) = st.borrow().ui().map(|u| (u.global::<Dj>().get_mix_bars(), u.global::<Dj>().get_mix_style().to_string())).unwrap_or((16, "auto".into()));
        if let Err(e) = cmd::mix_to(core, to as usize, bars as f64, style) {
            toast(st, e);
        }
    });
    on!(on_mix_cancel, |st, core| { cmd::mix_cancel(core); });
    on!(on_set_mix_bars, |st, core, b: i32| {
        crate::prefs::set("blackbird-mix-bars", b.to_string());
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().set_mix_bars(b);
        }
    });
    on!(on_set_mix_style, |st, core, m: SharedString| {
        crate::prefs::set("blackbird-mix-style2", m.as_str());
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().set_mix_style(m);
        }
    });
    on!(on_set_restore_tempo, |st, core, on: bool| { cmd::set_restore_tempo(core, on); });
    on!(on_set_auto, |st, core, on: bool| { bg(&st.borrow().ctx, move |c| cmd::set_auto(c, on), |_| {}); });
    on!(on_record, |st, core| {
        let recording = core.engine.lock().recorder.is_some();
        if recording {
            match cmd::record_stop(core) {
                Ok((path, len)) => toast(st, format!("Saved {} mix → {path}", music::fmt_time(len))),
                Err(e) => toast(st, e),
            }
        } else {
            match cmd::record_start(core) {
                Ok(path) => toast(st, format!("Recording to {}", path.rsplit(['/', '\\']).next().unwrap_or(&path))),
                Err(e) => toast(st, e),
            }
        }
    });
    on!(on_set_cue_mode, |st, core, split: bool, v: f32| { cmd::set_cue_mode(core, split, v); });
    on!(on_set_mix_cue, |st, core, n: i32| {
        let n = if n < 0 { crate::prefs::get_or("blackbird-cue-mix", "2").parse::<i32>().unwrap_or(2).clamp(1, 8) } else { n };
        if n > 0 {
            crate::prefs::set("blackbird-cue-mix", n.to_string());
        }
        cmd::set_mix_cue(core, n as u8);
    });

    // ---- stems ----
    on!(on_stems_separate, |st, core, d: i32| {
        let st2 = st.clone();
        let core2 = core.clone();
        ensure_stem_model(st, move || {
            if let Err(e) = cmd::stems_separate(&core2, d as usize) {
                toast(&st2, e);
            }
            refresh(&st2, true);
        });
    });
    on!(on_stems_stop, |st, core, d: i32| {
        let s = st.borrow();
        let Some(id) = s.deck_song(d as usize).map(|x| str_of(x, "id")) else { return };
        let others = s.jobs.iter().filter(|j| str_of(j, "song_id") != id && !["done", "error"].contains(&str_of(j, "state").as_str())).count();
        let auto = s.pv.get("stems_auto").and_then(|x| x.as_bool()).unwrap_or(false);
        drop(s);
        cmd::stems_cancel(core, id);
        let c2 = core.clone();
        if others > 0 {
            toast_with(st, format!("Stopped. {others} more {} still separating", if others == 1 { "song is" } else { "songs are" }), "Stop all", Some(Rc::new(move || cmd::stems_stop_all(&c2, false))));
        } else if auto {
            toast_with(st, "Stopped. Auto won't separate this song again", "Turn Auto off", Some(Rc::new(move || cmd::set_stems_auto(&c2, false))));
        }
    });
    on!(on_stems_stop_all, |st, core| {
        cmd::stems_stop_all(core, false);
        toast(st, "Stopped all stem separation");
    });
    on!(on_stems_auto_toggle, |st, core| {
        let on = st.borrow().pv.get("stems_auto").and_then(|x| x.as_bool()).unwrap_or(false);
        if on {
            cmd::set_stems_auto(core, false);
        } else {
            let c2 = core.clone();
            ensure_stem_model(st, move || cmd::set_stems_auto(&c2, true));
        }
    });
    on!(on_stems_model_next, |st, core| {
        let cur = st.borrow().pv.get("stems_model").and_then(|x| x.as_str()).unwrap_or("auto").to_string();
        let next = match cur.as_str() {
            "auto" => "full",
            "full" => "fast",
            _ => "auto",
        };
        cmd::set_stems_model(core, next.into());
    });
    on!(on_stem_toggle, |st, core, d: i32, i: i32| {
        let on = core.engine.lock().decks[d as usize].stem_target[i as usize] > 0.5;
        let _ = cmd::deck_stem(core, d as usize, i as usize, if on { 0.0 } else { 1.0 });
    });
    on!(on_stem_solo, |st, core, d: i32, i: i32| {
        for k in 0..4 {
            let _ = cmd::deck_stem(core, d as usize, k, if k == i as usize { 1.0 } else { 0.0 });
        }
    });
    on!(on_stems_all_on, |st, core, d: i32| {
        for k in 0..4 {
            let _ = cmd::deck_stem(core, d as usize, k, 1.0);
        }
    });

    // ---- sampler ----
    on!(on_pad_press, |st, core, p: i32| { cmd::pad_trigger(core, p as usize); });
    on!(on_pad_release, |st, core, p: i32| { cmd::pad_release(core, p as usize); });
    on!(on_set_bank, |st, core, b: i32| {
        crate::prefs::set("blackbird-pad-bank", b.to_string());
        cmd::pad_bank(core, b as usize);
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().set_bank(b);
        }
    });
    on!(on_set_quant, |st, core, q: i32| {
        crate::prefs::set("blackbird-pad-quant", q.to_string());
        cmd::pad_quant(core, q as u32);
    });
    on!(on_pads_stop, |st, core| { cmd::pads_stop(core); });
    on!(on_pad_edit, |st, core, p: i32, d: i32| {
        let scale = st.borrow().scale();
        let peaks = cmd::pad_peaks(core, p as usize, Some(300));
        if let Some(ui) = st.borrow().ui() {
            let g = ui.global::<Dj>();
            g.set_edit_pad(p);
            g.set_edit_deck(d);
            g.set_edit_peaks(wave::peaks(&peaks, (296.0 * scale) as u32, (46.0 * scale) as u32));
        }
    });
    on!(on_pad_edit_close, |st, core| {});
    on!(on_pad_rename, |st, core, p: i32, name: SharedString| {
        if let Ok(e) = serde_json::from_value(json!({ "name": name.trim() })) {
            cmd::pad_edit(core, p as usize, e);
        }
    });
    on!(on_pad_mode_set, |st, core, p: i32, m: SharedString| {
        if let Ok(e) = serde_json::from_value(json!({ "mode": m.as_str() })) {
            cmd::pad_edit(core, p as usize, e);
        }
    });
    on!(on_pad_gain, |st, core, p: i32, v: f32| {
        if let Ok(e) = serde_json::from_value(json!({ "gain": v })) {
            cmd::pad_edit(core, p as usize, e);
        }
    });
    on!(on_pad_trim, |st, core, p: i32, a: f32, b: f32| {
        if let Ok(e) = serde_json::from_value(json!({ "start": a, "end": b })) {
            cmd::pad_edit(core, p as usize, e);
        }
    });
    on!(on_pad_capture, |st, core, d: i32, p: i32, beats: f32| {
        match cmd::pad_capture(core, d as usize, p as usize, if beats > 0.0 { Some(beats as f64) } else { None }) {
            Ok(m) => toast(st, format!("Pad {}: {m}", p % 8 + 1)),
            Err(e) => toast(st, e),
        }
        let peaks = cmd::pad_peaks(core, p as usize, Some(300));
        let scale = st.borrow().scale();
        if let Some(ui) = st.borrow().ui() {
            ui.global::<Dj>().set_edit_peaks(wave::peaks(&peaks, (296.0 * scale) as u32, (46.0 * scale) as u32));
        }
    });
    on!(on_pad_load_file, |st, core, p: i32| {
        let c2 = core.clone();
        pick_file(move |path| cmd::pad_load_file(&c2, p as usize, path));
    });
    on!(on_pad_clear, |st, core, p: i32| { cmd::pad_clear(core, p as usize); });
    on!(on_pads_reset, |st, core| { cmd::pads_reset(core); });

    // ---- browser ----
    {
        let st = st.clone();
        g.on_search(move |q| search(&st, q.to_string()));
    }
    {
        let st = st.clone();
        g.on_row_shown(move |idx| row_shown(&st, idx.max(0) as usize));
    }
    on!(on_play_row, |st, core, idx: i32| {
        if let Some(song) = result_song(st, idx) {
            let t = song.title.clone();
            cmd::queue_add(core, vec![song], true);
            toast(st, format!("{t} plays next"));
        }
    });
    on!(on_drag_row, |st, core, idx: i32| {
        if let Some(t) = result_track(st, idx) {
            super::shell::begin_drag(super::shell::DragLoad::Songs(vec![t]));
        }
    });
    on!(on_row_menu, |st, core, idx: i32, x: f32, y: f32| {
        if let Some(t) = result_track(st, idx) {
            super::library::menu::open(x, y, super::library::menu::Target { songs: vec![t], ..Default::default() });
        }
    });
    on!(on_sort_by, |st, core, col: SharedString| {
        {
            let mut s = st.borrow_mut();
            let col: &'static str = if col == "key" { "key" } else { "bpm" };
            // Click: sort; again: reverse; a third time: back to the order found.
            s.sort = match s.sort {
                Some((c, 1)) if c == col => Some((col, -1)),
                Some((c, _)) if c == col => None,
                _ => Some((col, 1)),
            };
            sort_results(&mut s);
        }
        rebuild_rows_as(st, true);
    });

    // ---- simple mixer ----
    on!(on_sm_size, |st, core, w: f32, h: f32| {
        let mut s = st.borrow_mut();
        s.sm.w = w;
        s.sm.h = h;
    });
    on!(on_sm_drag, |st, core, lane: i32, v: f32, done: bool| {
        {
            let mut s = st.borrow_mut();
            s.sm.dragging = !done;
            if lane == 0 {
                let dur = s.snap.as_ref().map(|e| e.decks[s.active()].duration).unwrap_or(f64::MAX);
                s.sm.out_at = Some((v as f64).clamp(0.0, dur));
            } else {
                s.sm.in_at = (v as f64).max(0.0);
            }
        }
        if done {
            sm_push(st);
        }
    });
    on!(on_sm_set_bars, |st, core, b: i32| {
        st.borrow_mut().sm.bars = b;
        sm_push(st);
    });
    on!(on_sm_set_style, |st, core, m: SharedString| {
        st.borrow_mut().sm.style = m.to_string();
        sm_push(st);
    });
    on!(on_sm_mix_now, |st, core| {
        let (b, in_at, bars, style) = {
            let s = st.borrow();
            (1 - s.active(), s.sm.in_at, s.sm.bars, s.sm.style.clone())
        };
        let _ = cmd::deck_seek(core, b, in_at, None);
        if let Err(e) = cmd::mix_to(core, b, bars as f64, style) {
            toast(st, e);
        }
    });
    on!(on_sm_reset, |st, core| {
        cmd::automix_override(core, None);
        st.borrow_mut().sm.seeded.clear();
    });
}

/// Open the by-ear tempo check for these songs (None: the whole library).
#[allow(dead_code)]
pub fn tempo_check(songs: Option<Vec<Song>>) {
    tempo::open(songs);
}
