//! The player bar (Listen and DJ), the now-playing and EQ panels: the "player" event for state,
//! the engine (polled a few times a second, only while something plays and the window shows)
//! for positions.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use blackbird_core::commands as cmd;

use super::library::model::{bpm_distance, camelot, fmt_time, key_color, key_fit, key_name, Track};
use super::shell::{app, cover_then, toast};
use crate::ctx::Ctx;
use crate::{AppWindow, MiniDeck, Nav, Player, Ui, Win};

const PRESETS: [(&str, [f32; 10]); 12] = [
    ("Flat", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Bass Boost", [6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Bass Cut", [-6.0, -5.0, -3.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Treble", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 3.0, 5.0, 6.0]),
    ("Vocal", [-2.0, -2.0, -1.0, 1.0, 3.0, 4.0, 3.0, 1.0, 0.0, -1.0]),
    ("Loudness", [5.0, 4.0, 2.0, 0.0, -1.0, -1.0, 0.0, 2.0, 4.0, 5.0]),
    ("Rock", [4.0, 3.0, 1.0, -1.0, -2.0, -1.0, 1.0, 3.0, 4.0, 4.0]),
    ("Electronic", [5.0, 4.0, 1.0, 0.0, -2.0, 0.0, 1.0, 2.0, 4.0, 5.0]),
    ("Hip Hop", [5.0, 5.0, 2.0, 1.0, -1.0, -1.0, 1.0, 0.0, 2.0, 3.0]),
    ("Acoustic", [2.0, 2.0, 1.0, 1.0, 2.0, 2.0, 2.0, 2.0, 2.0, 1.0]),
    ("Late Night", [-3.0, -2.0, -1.0, 0.0, 1.0, 1.0, 1.0, 0.0, -2.0, -3.0]),
    ("Headphones", [3.0, 2.0, 0.0, -1.0, -1.0, 0.0, 1.0, 2.0, 3.0, 2.0]),
];

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Focus {
    pub seed: String,
    pub width: u8,
    pub genres: Vec<String>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct EraF {
    pub label: String,
    pub album_count: usize,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct AutoMix {
    pub to: usize,
    pub out_at: Option<f64>,
    pub in_at: f64,
    pub secs: f64,
    pub style: String,
    pub sync: bool,
    pub reason: String,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct Source {
    kind: String,
    kbps: Option<u32>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Eq {
    pub enabled: bool,
    pub gains: Vec<f32>,
    pub preamp: f32,
    pub auto_headroom: bool,
    pub preset: String,
}

/// The parts of the backend's PlayerView the interface uses.
#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct PlayerEv {
    pub genre_focus: Option<Focus>,
    pub era_focus: Option<EraF>,
    pub index: Option<usize>,
    pub repeat: String,
    pub shuffle: bool,
    pub auto: bool,
    pub active: usize,
    pub deck_songs: Vec<Option<Value>>,
    deck_sources: Vec<Option<Source>>,
    pub crossfade: f32,
    pub mix_secs: f64,
    pub sync_mix: bool,
    pub volume: f32,
    pub dj_mode: bool,
    pub restore_tempo: bool,
    pub radio: bool,
    pub eq: Eq,
    pub automix: Option<AutoMix>,
}

thread_local! {
    static PV: RefCell<PlayerEv> = RefCell::new(PlayerEv::default());
    static DECKS: RefCell<[Option<Track>; 2]> = const { RefCell::new([None, None]) };
    static TIMER: slint::Timer = slint::Timer::default();
    static LAST_VOL: Cell<f32> = const { Cell::new(0.8) };
    static SHOWN: RefCell<(String, String)> = RefCell::new((String::new(), String::new()));
}

pub fn with_pv<R>(f: impl FnOnce(&PlayerEv) -> R) -> R {
    PV.with(|p| f(&p.borrow()))
}

pub fn toggle_mute() {
    let a = app();
    let v = a.ui().global::<Player>().get_volume();
    if v > 0.0 {
        LAST_VOL.with(|l| l.set(v));
        set_volume(0.0);
    } else {
        set_volume(LAST_VOL.with(|l| l.get()).max(0.05));
    }
}

fn set_volume(v: f32) {
    let a = app();
    a.ui().global::<Player>().set_volume(v);
    cmd::set_volume(a.core(), v);
}

/// The song on the active deck (or the queue's current one before anything's loaded).
fn now_track(p: &PlayerEv) -> Option<Track> {
    let deck = DECKS.with(|d| d.borrow()[p.active.min(1)].clone());
    deck.or_else(|| p.index.and_then(super::queue::track_at).map(|t| (*t).clone()))
}

fn source_text(t: &Track, src: Option<&Source>) -> (String, String) {
    let orig = format!("{}{}", t.suffix.to_uppercase(), if t.bit_rate > 0 { format!(" · {} kbps", t.bit_rate) } else { String::new() });
    match src {
        None => (orig, String::new()),
        Some(s) if s.kind == "download" => (
            format!("{} · Downloaded", s.kbps.map(|k| format!("MP3 · {k} kbps")).unwrap_or(orig)),
            "Playing the downloaded copy (works offline)".into(),
        ),
        Some(s) if s.kind == "file" => (format!("{orig} · Local"), "From your local music folders".into()),
        Some(s) => match s.kbps {
            Some(k) => (
                format!("MP3 · {k} kbps · Streaming, converted from {}", if t.suffix.is_empty() { "original".to_string() } else { t.suffix.to_uppercase() }),
                format!("Your server converts this {orig} file to MP3 {k} kbps while streaming (Settings → Streaming quality)"),
            ),
            None => (format!("{orig} · Streaming"), "Streaming the original file".into()),
        },
    }
}

fn apply(ui: &AppWindow, p: &PlayerEv) {
    let pl = ui.global::<Player>();
    let a = app();
    super::shell::set_dj(p.dj_mode);
    let nav = ui.global::<Nav>();
    let mode = if p.dj_mode { "dj" } else { "listen" };
    if nav.get_mode() != mode {
        nav.set_mode(mode.into());
    }
    // Decks' songs.
    let tracks: [Option<Track>; 2] = [0, 1].map(|i| p.deck_songs.get(i).and_then(|s| s.as_ref()).and_then(Track::from_value));
    DECKS.with(|d| *d.borrow_mut() = tracks.clone());

    let t = now_track(p);
    let playing_id = t.as_ref().map(|t| t.id.to_string());
    if a.st.borrow().playing != playing_id {
        a.st.borrow_mut().playing = playing_id.clone();
        super::shell::bump();
    }
    pl.set_has_song(t.is_some());
    match &t {
        Some(t) => {
            pl.set_song_id(t.id.to_string().into());
            pl.set_title(t.title.to_string().into());
            pl.set_artist(t.artist.to_string().into());
            pl.set_artist_id(t.artist_id.to_string().into());
            pl.set_album(t.album.to_string().into());
            pl.set_album_id(t.album_id.to_string().into());
            pl.set_year(if t.year > 0 { t.year.to_string() } else { String::new() }.into());
            let rating = a.st.borrow().ratings.get(&*t.id).copied().unwrap_or(t.rating);
            pl.set_rating(rating as i32);
            pl.set_can_rate(!t.local && !super::library::model::is_local(&t.id));
            let (src, tip) = source_text(t, p.deck_sources.get(p.active).and_then(|s| s.as_ref()));
            pl.set_source(src.into());
            pl.set_source_tip(tip.into());
            // Covers: small for the bar, big for the now-playing panel.
            let key = (t.id.to_string(), t.cover.to_string());
            let changed = SHOWN.with(|s| *s.borrow() != key);
            if changed {
                SHOWN.with(|s| *s.borrow_mut() = key);
                pl.set_has_cover(false);
                let scale = a.scale();
                let w = ui.as_weak();
                let id = t.id.clone();
                cover_then(&t.cover, (48.0 * scale) as u32, move |img| {
                    if let Some(ui) = w.upgrade() {
                        let pl = ui.global::<Player>();
                        if pl.get_song_id().as_str() == &*id {
                            pl.set_cover(img);
                            pl.set_has_cover(true);
                        }
                    }
                });
                let w = ui.as_weak();
                let id = t.id.clone();
                cover_then(&t.cover, (300.0 * scale) as u32, move |img| {
                    if let Some(ui) = w.upgrade() {
                        let pl = ui.global::<Player>();
                        if pl.get_song_id().as_str() == &*id {
                            pl.set_cover_big(img);
                        }
                    }
                });
            }
        }
        None => {
            pl.set_song_id("".into());
            pl.set_title("Nothing playing".into());
            pl.set_artist("".into());
            pl.set_album("".into());
            pl.set_year("".into());
            pl.set_has_cover(false);
            pl.set_source("".into());
            pl.set_can_rate(false);
            SHOWN.with(|s| *s.borrow_mut() = Default::default());
        }
    }
    // Up next.
    let next = p.index.and_then(|i| super::queue::track_at(i + 1));
    pl.set_next_title(next.as_ref().map(|t| t.title.to_string()).unwrap_or_default().into());
    pl.set_next_artist(next.as_ref().map(|t| t.artist.to_string()).unwrap_or_default().into());
    pl.set_next_artist_id(next.as_ref().map(|t| t.artist_id.to_string()).unwrap_or_default().into());

    pl.set_shuffle(p.shuffle);
    pl.set_repeat(p.repeat.as_str().into());
    pl.set_radio(p.radio);
    let blocked = p.radio && (p.repeat != "off" || p.shuffle);
    pl.set_radio_blocked(blocked);
    pl.set_radio_tip(
        if !p.radio {
            "Radio is off: the queue stops when it runs out. Click to keep it going with similar songs.".to_string()
        } else if blocked {
            format!(
                "Radio is on but isn't adding songs while {} is on. Turn that off, or click to switch radio off.",
                if p.repeat != "off" { format!("repeat ({})", p.repeat) } else { "shuffle".into() }
            )
        } else {
            "Radio: keeps about 50 songs queued with similar music. Click to switch off.".to_string()
        }
        .into(),
    );
    pl.set_mix_on(p.mix_secs > 0.0);
    pl.set_dj_mode(p.dj_mode);
    pl.set_auto(p.auto);
    pl.set_crossfade(p.crossfade);
    pl.set_sync_mix(p.sync_mix);
    pl.set_restore_tempo(p.restore_tempo);
    if (pl.get_volume() - p.volume).abs() > 0.001 {
        pl.set_volume(p.volume);
    }
    // Genre / era focus.
    match (&p.genre_focus, &p.era_focus) {
        (Some(f), _) => {
            pl.set_focus_kind("genre".into());
            pl.set_focus_label(f.seed.as_str().into());
            pl.set_focus_tip(
                format!("Auto DJ's radio keeps to {} genre{} around {}. Click to open Genres.", f.genres.len(), if f.genres.len() == 1 { "" } else { "s" }, f.seed).into(),
            );
        }
        (None, Some(e)) => {
            pl.set_focus_kind("era".into());
            pl.set_focus_label(e.label.as_str().into());
            pl.set_focus_tip(format!("Auto DJ's radio keeps to {} ({} albums). Click to open Eras.", e.label, e.album_count).into());
        }
        _ => {
            pl.set_focus_kind("".into());
            pl.set_focus_label("".into());
        }
    }
    // EQ.
    pl.set_eq_enabled(p.eq.enabled);
    pl.set_eq_preamp(p.eq.preamp);
    pl.set_eq_auto_headroom(p.eq.auto_headroom);
    let gains: Vec<f32> = (0..10).map(|i| p.eq.gains.get(i).copied().unwrap_or(0.0)).collect();
    pl.set_eq_gains(ModelRc::new(VecModel::from(gains)));
    let mut names: Vec<slint::SharedString> = PRESETS.iter().map(|(n, _)| (*n).into()).collect();
    let at = PRESETS.iter().position(|(n, _)| *n == p.eq.preset);
    if at.is_none() {
        names.push("Custom".into());
    }
    pl.set_eq_presets(ModelRc::new(VecModel::from(names)));
    pl.set_eq_preset(at.unwrap_or(PRESETS.len()) as i32);
    super::shell::push_nav();
}

fn eq_now() -> blackbird_core::config::EqSettings {
    let e = with_pv(|p| p.eq.clone());
    blackbird_core::config::EqSettings { enabled: e.enabled, gains: if e.gains.len() == 10 { e.gains } else { vec![0.0; 10] }, preamp: e.preamp, auto_headroom: e.auto_headroom, preset: e.preset }
}

fn set_eq(f: impl FnOnce(&mut blackbird_core::config::EqSettings)) {
    let mut e = eq_now();
    f(&mut e);
    PV.with(|p| {
        let mut p = p.borrow_mut();
        p.eq.enabled = e.enabled;
        p.eq.gains = e.gains.clone();
        p.eq.preamp = e.preamp;
        p.eq.auto_headroom = e.auto_headroom;
        p.eq.preset = e.preset.clone();
    });
    cmd::set_eq(app().core(), e);
}

// ---------------------------------------------------------------- engine polling

fn tick() {
    let a = app();
    let Some(ui) = a.ui.upgrade() else { return };
    let visible = ui.global::<Win>().get_visible();
    let snap = a.core().engine.lock().snapshot();
    let p = with_pv(|p| (p.active.min(1), p.dj_mode, p.automix.clone(), p.auto));
    let (active, dj, plan, auto) = p;
    let pl = ui.global::<Player>();
    // (Screenshot runs play silently: not a problem worth a banner.)
    let err = if std::env::var_os("BLACKBIRD_SILENT").is_some() { String::new() } else { snap.output_error.clone().unwrap_or_default() };
    if pl.get_output_error() != err.as_str() {
        pl.set_output_error(err.into());
    }
    // Key and tempo of what's playing (DJ columns compare against it).
    {
        let d = &snap.decks[active];
        let k = d.key.as_ref().map(|k| (k.tonic, k.minor));
        let bpm = d.bpm.map(|b| (b * d.rate * 10.0).round() / 10.0).unwrap_or(0.0);
        let mut st = a.st.borrow_mut();
        if st.now_key != k || (st.now_bpm - bpm).abs() > 0.05 {
            st.now_key = k;
            st.now_bpm = bpm;
            drop(st);
            if dj {
                super::shell::bump();
            }
        }
    }
    let any_playing = snap.decks.iter().any(|d| d.playing || d.buffering) || snap.mix_progress.is_some();
    if visible {
        let d = &snap.decks[active];
        let dur = d.duration.max(0.0);
        pl.set_playing(d.playing);
        pl.set_buffering(d.buffering);
        pl.set_duration(dur as f32);
        pl.set_pos(if dur > 0.0 { (d.pos / dur).clamp(0.0, 1.0) as f32 } else { 0.0 });
        pl.set_buf(if dur > 0.0 { (d.decoded / dur).clamp(0.0, 1.0) as f32 } else { 0.0 });
        let t = fmt_time(d.pos);
        if pl.get_time() != t.as_str() {
            pl.set_time(t.into());
        }
        let r = format!("-{}", fmt_time((dur - d.pos).max(0.0)));
        if pl.get_remain() != r.as_str() {
            pl.set_remain(r.into());
        }
        if d.loaded && d.bpm.is_some() && dj {
            pl.set_bpm(format!("{:.0}", d.bpm.unwrap() * d.rate).into());
            pl.set_bpm_provisional(d.analysis_partial);
        } else {
            pl.set_bpm("".into());
        }
        match (&d.key, d.loaded && dj) {
            (Some(k), true) => {
                pl.set_key(camelot(k.tonic, k.minor).into());
                pl.set_key_color(key_color(k.tonic, k.minor));
                let o = &snap.decks[1 - active.min(1)];
                let fit = if o.loaded { key_fit((k.tonic, k.minor), o.key.as_ref().map(|k| (k.tonic, k.minor))) } else { 0 };
                let tip = key_tip(k.tonic, k.minor, fit);
                if pl.get_key_tip() != tip.as_str() {
                    pl.set_key_tip(tip.into());
                }
            }
            _ => pl.set_key("".into()),
        }
        if dj {
            let tracks = DECKS.with(|d| d.borrow().clone());
            let decks = pl.get_decks();
            for i in 0..2 {
                let d = &snap.decks[i];
                let o = &snap.decks[1 - i];
                let mut m: MiniDeck = decks.row_data(i).unwrap_or_default();
                let dur = d.duration.max(0.0);
                m.loaded = d.loaded;
                m.playing = d.playing;
                m.buffering = d.buffering;
                m.pos = if dur > 0.0 { (d.pos / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
                m.buf = if dur > 0.0 { (d.decoded / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
                m.remain = format!("-{}", fmt_time((dur - d.pos).max(0.0))).into();
                let live = d.bpm.map(|b| b * d.rate);
                m.bpm = live.map(|b| format!("{b:.1}")).unwrap_or_default().into();
                m.bpm_provisional = d.analysis_partial;
                m.bpm_tip = if (d.tempo - 1.0).abs() > 0.0005 { format!("{:.1} % tempo", d.tempo * 100.0 - 100.0) } else { "BPM".into() }.into();
                m.can_sync = d.bpm.is_some();
                m.synced = d.synced;
                match &d.key {
                    Some(k) => {
                        m.key = camelot(k.tonic, k.minor).into();
                        m.key_color = key_color(k.tonic, k.minor);
                        m.key_fit = if o.loaded { key_fit((k.tonic, k.minor), o.key.as_ref().map(|k| (k.tonic, k.minor))) } else { 0 };
                        m.key_tip = key_tip(k.tonic, k.minor, m.key_fit).into();
                    }
                    None => m.key = "".into(),
                }
                let t = &tracks[i];
                m.has_song = t.is_some();
                if let Some(t) = t {
                    if m.title.as_str() != &*t.title {
                        m.title = t.title.to_string().into();
                        m.artist = t.artist.to_string().into();
                        m.artist_id = t.artist_id.to_string().into();
                        m.has_cover = false;
                        let px = (40.0 * a.scale()) as u32;
                        if let Some(img) = a.ctx.covers.cached(&t.cover, crate::covers::bucket(px)) {
                            m.cover = img;
                            m.has_cover = true;
                        }
                        let w = ui.as_weak();
                        let id = t.id.clone();
                        if !m.has_cover { cover_then(&t.cover, px, move |img| {
                            if let Some(ui) = w.upgrade() {
                                let pl = ui.global::<Player>();
                                let decks = pl.get_decks();
                                if let Some(mut m) = decks.row_data(i) {
                                    if DECKS.with(|d| d.borrow()[i].as_ref().is_some_and(|t| t.id == id)) {
                                        m.cover = img;
                                        m.has_cover = true;
                                        decks.set_row_data(i, m);
                                    }
                                }
                            }
                        }); }
                    }
                } else {
                    m.title = "".into();
                    m.artist = "".into();
                    m.artist_id = "".into();
                    m.has_cover = false;
                }
                // Auto DJ's plan.
                m.am_in = -1.0;
                m.am_out = -1.0;
                m.am_tip = "".into();
                if let (Some(am), true, true) = (&plan, auto, dur > 0.0) {
                    if am.to == i {
                        m.am_in = (am.in_at / dur) as f32;
                        m.am_tip = format!("Auto DJ brings this in from {}{}", fmt_time(am.in_at), if am.reason.is_empty() { String::new() } else { format!(" ({})", am.reason) }).into();
                    } else if let Some(out) = am.out_at {
                        m.am_out = (out / dur) as f32;
                        m.am_w = ((am.secs * d.rate) / dur) as f32;
                        m.am_tip = format!("Auto DJ mixes out at {}{}", fmt_time(out), if am.reason.is_empty() { String::new() } else { format!(" ({})", am.reason) }).into();
                    }
                }
                decks.set_row_data(i, m);
            }
            pl.set_crossfader(snap.crossfader);
            pl.set_mixing(snap.mix_progress.is_some());
            pl.set_mix_progress(snap.mix_progress.as_ref().map(|m| m.progress).unwrap_or(0.0));
            // Mix into the deck that isn't live.
            let (d0, d1) = (&snap.decks[0], &snap.decks[1]);
            let live = if d0.playing && !(d1.playing && snap.crossfader > 0.0) { Some(0) } else if d1.playing { Some(1) } else { None };
            let to = live.map(|l| 1 - l);
            let ready = to.is_some_and(|t| snap.decks[t].loaded);
            let bars = crate::prefs::get("blackbird-mix-bars").and_then(|b| b.parse::<u32>().ok()).unwrap_or(16);
            pl.set_mix_to(if ready { to.unwrap() as i32 } else { -1 });
            pl.set_mix_tip(
                if ready {
                    format!("Ease both decks to {}'s tempo and mix into it over {bars} bars (set length and style in the DJ view)", if to == Some(0) { "A" } else { "B" })
                } else {
                    "Play one deck and load the other to mix".into()
                }
                .into(),
            );
        }
    }
    // Keep ticking while something plays and the window shows; otherwise stop until the next
    // player event or the window showing again.
    // Hidden: nothing to show; Win.visible coming back pokes it again (PlayerBar).
    let interval = if visible && any_playing { Some(250) } else { None };
    TIMER.with(|t| match interval {
        Some(ms) => {
            if !t.running() || t.interval() != Duration::from_millis(ms) {
                t.start(slint::TimerMode::Repeated, Duration::from_millis(ms), tick);
            }
        }
        None => t.stop(),
    });
}

/// Something changed (a player event, a click): look at the engine now and keep ticking.
pub fn poke() {
    later_tick();
}

fn later_tick() {
    slint::Timer::single_shot(Duration::from_millis(30), tick);
}

// ---------------------------------------------------------------- install

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    let pl = ui.global::<Player>();
    pl.set_decks(ModelRc::new(VecModel::from(vec![MiniDeck::default(), MiniDeck::default()])));
    let first: PlayerEv = serde_json::to_value(ctx.core.player_view()).ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    PV.with(|p| *p.borrow_mut() = first.clone());
    apply(ui, &first);
    ctx.hub.on("player", |v| {
        let Ok(p) = serde_json::from_value::<PlayerEv>(v.clone()) else { return };
        PV.with(|x| *x.borrow_mut() = p.clone());
        let a = app();
        apply(&a.ui(), &p);
        poke();
    });
    ctx.hub.on("cast", |v| {
        let st = v.get("state").and_then(Value::as_str).unwrap_or("idle");
        let ui = app().ui();
        let pl = ui.global::<Player>();
        let was = pl.get_casting();
        pl.set_casting(st == "playing" || st == "connecting");
        if st == "error" && was {
            toast(format!("Casting stopped: {}", v.get("error").and_then(Value::as_str).unwrap_or("")));
        }
    });
    pl.set_sharing(cmd::share_status(&ctx.core).on);
    poke();

    let core = ctx.core.clone();
    macro_rules! c {
        () => {{
            let c = core.clone();
            c
        }};
    }
    {
        let c = c!();
        pl.on_toggle_play(move || {
            cmd::toggle_play(&c);
            poke();
        });
    }
    {
        let c = c!();
        pl.on_prev(move || cmd::prev(&c));
    }
    {
        let c = c!();
        pl.on_next(move || cmd::next(&c));
    }
    {
        let c = c!();
        pl.on_seek(move |f| {
            let d = app().ui().global::<Player>().get_duration();
            cmd::seek(&c, (f * d) as f64);
            poke();
        });
    }
    {
        let c = c!();
        pl.on_set_shuffle(move |on| cmd::set_shuffle(&c, on));
    }
    {
        let c = c!();
        pl.on_cycle_repeat(move || {
            let r = with_pv(|p| p.repeat.clone());
            let next = match r.as_str() {
                "off" => "all",
                "all" => "one",
                _ => "off",
            };
            cmd::set_repeat(&c, next.into());
        });
    }
    {
        let c = c!();
        pl.on_set_radio(move |on| cmd::set_radio(&c, on));
    }
    pl.on_set_volume(set_volume);
    pl.on_toggle_mute(toggle_mute);
    {
        let c = c!();
        pl.on_set_crossfade(move |secs, sync| cmd::set_crossfade(&c, secs.round(), sync));
    }
    {
        let c = c!();
        pl.on_set_restore_tempo(move |on| cmd::set_restore_tempo(&c, on));
    }
    pl.on_rate(|n| {
        let id = app().ui().global::<Player>().get_song_id().to_string();
        super::library::rate(&id, n as u8);
        app().ui().global::<Player>().set_rating(n);
    });
    pl.on_open_artist(|id| {
        if !id.is_empty() {
            let ui = app().ui();
            ui.global::<Ui>().set_fullscreen(false);
            ui.global::<Nav>().invoke_navigate_to("artist".into(), id);
        }
    });
    pl.on_open_album(|id| {
        if !id.is_empty() {
            let ui = app().ui();
            ui.global::<Ui>().set_fullscreen(false);
            ui.global::<Nav>().invoke_navigate_to("album".into(), id);
        }
    });
    pl.on_open_fullscreen(|| app().ui().global::<Ui>().set_fullscreen(true));
    {
        let c = c!();
        pl.on_deck_toggle(move |d| {
            if let Err(e) = cmd::deck_toggle(&c, d as usize) {
                toast(e);
            }
            poke();
        });
    }
    {
        let c = c!();
        pl.on_deck_seek(move |d, f, q| {
            let dur = c.engine.lock().decks[d as usize % 2].length_secs();
            if let Err(e) = cmd::deck_seek(&c, d as usize, f as f64 * dur, Some(q)) {
                toast(e);
            }
            poke();
        });
    }
    {
        let c = c!();
        pl.on_deck_sync(move |d| match cmd::deck_sync(&c, d as usize) {
            Ok(true) => poke(),
            Ok(false) => toast("Can't sync: both decks need a BPM within range"),
            Err(e) => toast(e),
        });
    }
    {
        let c = c!();
        pl.on_set_crossfader(move |x| cmd::set_crossfader(&c, x));
    }
    {
        let c = c!();
        pl.on_mix(move || {
            let to = app().ui().global::<Player>().get_mix_to();
            if to < 0 {
                return;
            }
            let bars = crate::prefs::get("blackbird-mix-bars").and_then(|b| b.parse::<f64>().ok()).unwrap_or(16.0);
            let style = crate::prefs::get("blackbird-mix-style2").unwrap_or_else(|| "auto".into());
            if let Err(e) = cmd::mix_to(&c, to as usize, bars, style) {
                toast(e);
            }
            poke();
        });
    }
    {
        let c = c!();
        pl.on_mix_cancel(move || cmd::mix_cancel(&c));
    }
    {
        let c = c!();
        pl.on_set_auto(move |on| cmd::set_auto(&c, on));
    }
    {
        let c = c!();
        pl.on_clear_focus(move || {
            if with_pv(|p| p.genre_focus.is_some()) {
                cmd::clear_genre_focus(&c);
            } else {
                cmd::clear_era_focus(&c);
            }
        });
    }
    pl.on_open_focus(|| {
        let ui = app().ui();
        if let Some(f) = with_pv(|p| p.genre_focus.clone()) {
            ui.global::<Nav>().invoke_navigate_to("genres".into(), f.seed.into());
        } else {
            ui.global::<Nav>().invoke_navigate("eras".into());
        }
    });
    pl.on_eq_set_enabled(|on| set_eq(|e| e.enabled = on));
    pl.on_eq_set_band(|i, v| {
        let v = (v * 2.0).round() / 2.0;
        set_eq(|e| {
            if let Some(g) = e.gains.get_mut(i as usize) {
                *g = v;
            }
            e.preset = "Custom".into();
            e.enabled = true;
        });
        let ui = app().ui();
        let pl = ui.global::<Player>();
        pl.get_eq_gains().set_row_data(i as usize, v);
        pl.set_eq_enabled(true);
    });
    pl.on_eq_set_preamp(|v| {
        let v = (v * 2.0).round() / 2.0;
        set_eq(|e| e.preamp = v);
        app().ui().global::<Player>().set_eq_preamp(v);
    });
    pl.on_eq_pick_preset(|i| {
        if let Some((name, g)) = PRESETS.get(i as usize) {
            set_eq(|e| {
                e.gains = g.to_vec();
                e.preset = name.to_string();
                e.enabled = true;
            });
        }
    });
    pl.on_eq_set_auto_headroom(|on| set_eq(|e| e.auto_headroom = on));
    pl.on_eq_reset(|| {
        set_eq(|e| {
            e.gains = vec![0.0; 10];
            e.preamp = 0.0;
            e.preset = "Flat".into();
        })
    });
    pl.on_open_dac(|| app().ui().global::<Nav>().invoke_navigate("dac".into()));
    pl.on_visible_changed(|_| poke());
    // Keep the BPM distance helper linked for the queue's "far" marks.
    let _ = bpm_distance;
    let _ = key_name;
}

/// A key chip's tooltip (KeyChip.tsx): "Fm (4A) · mixes well with what's playing. Click for the
/// key wheel."
fn key_tip(tonic: u8, minor: bool, fit: i32) -> String {
    let with = match fit {
        3 => " · clashes with what's playing",
        2 => " · same key as what's playing",
        1 => " · mixes well with what's playing",
        _ => "",
    };
    format!("{} ({}){with}. Click for the key wheel.", key_name(tonic, minor), camelot(tonic, minor))
}
