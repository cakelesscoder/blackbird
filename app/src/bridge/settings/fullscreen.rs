//! The full-screen player and the visualiser (components/FullscreenPlayer.tsx, Visualizer.tsx,
//! lib/viz.ts): settings, the frame timer, album-art colours, the blurred backdrop, and synced
//! lyrics.
//!
//! Lightness: the frame timer runs only while a visualiser surface is on screen and the window
//! can be seen; frames are drawn at most at a pixel budget, at 60 fps with the window focused and
//! 30 without (the ambient one at 30). When nothing plays, the picture fades out once and the
//! timer drops to a slow check.

#[path = "../../viz/mod.rs"]
mod viz;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};

use blackbird_core::audio::engine::VIZ_N;
use blackbird_core::audio::spectrum::{scope, Spectrum};
use blackbird_core::commands as cmd;

use super::util::{hex, model, s};
use crate::bridge::shell::{app, cover_then, spawn};
use crate::ctx::Ctx;
use crate::{AppWindow, LampItem, LyLine, Theme, Ui, Viz, VizStyleItem, VuOption, Win};

/// The visualiser settings, saved as "blackbird-viz-cfg" (the old interface's key and shape).
#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
struct Cfg {
    style: String,
    palette: String,
    c1: String,
    c2: String,
    bands: u32,
    sensitivity: f32,
    smoothing: f32,
    peaks: bool,
    glow: bool,
    pulse: bool,
    spin: bool,
    full: bool,
    cycle: u32,
    lamp: String,
    /// The lava lamp is offered (an experiment, off unless ticked).
    lava: bool,
    // VU meters: the face's id, colours as "#rrggbb" (light "": the colours in use; needle "":
    // whatever suits the face), and the needle's shape ("slim", "taper", "spear").
    vu_face: String,
    vu_light: String,
    vu_needle: String,
    vu_shape: String,
    vu_bright: f32,
    vu_bounce: f32,
    vu_peak: bool,
}

impl Default for Cfg {
    fn default() -> Self {
        Self {
            style: "radial".into(),
            palette: "art".into(),
            c1: "#8b7cff".into(),
            c2: "#4fd1c5".into(),
            bands: 56,
            sensitivity: 1.0,
            smoothing: 0.45,
            peaks: true,
            glow: true,
            pulse: true,
            spin: true,
            full: false,
            cycle: 0,
            lamp: String::new(),
            lava: false,
            vu_face: "cream".into(),
            vu_light: "#ffb45e".into(),
            vu_needle: String::new(),
            vu_shape: "slim".into(),
            vu_bright: 1.0,
            vu_bounce: 0.5,
            vu_peak: true,
        }
    }
}

/// The player bar's visualiser, saved as "blackbird-bar-viz": its own settings, so nothing picked
/// for the full-screen one shows up behind the controls. (The Now Playing panel's small spectrum
/// takes its colours and response from here too.)
#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
struct BarCfg {
    style: String,
    palette: String,
    c1: String,
    c2: String,
    bands: u32,
    sensitivity: f32,
    smoothing: f32,
    opacity: f32,
    peaks: bool,
    fade: bool,
}

impl Default for BarCfg {
    fn default() -> Self {
        Self {
            style: "bars".into(),
            palette: "theme".into(),
            c1: "#8b7cff".into(),
            c2: "#4fd1c5".into(),
            bands: 64,
            sensitivity: 1.0,
            smoothing: 0.5,
            opacity: 0.35,
            peaks: false,
            fade: true,
        }
    }
}

/// The styles that suit a wide, low strip.
const BAR_STYLES: [&str; 4] = ["bars", "mirror", "line", "wave"];

#[derive(Default, Clone, Copy)]
struct Surface {
    w: f32,
    h: f32,
    cx: f32,
    cy: f32,
    cw: f32,
}

struct St {
    cfg: Cfg,
    bar: BarCfg,
    np: viz::Viz,
    amb: viz::Viz,
    /// The Now Playing panel's small spectrum under the cover.
    npp: viz::Viz,
    np_surf: Surface,
    amb_surf: Surface,
    npp_surf: Surface,
    amb_seen: bool,
    ambient: bool,
    spectrum: Option<(u32, Spectrum)>,
    buf: Box<[f32; VIZ_N]>,
    last: Instant,
    start: Instant,
    /// Frames since the last one that drew something (slows the timer when silent).
    idle_frames: u32,
    amb_skip: bool,
    art_colors: Option<([f32; 3], [f32; 3])>,
    art_for: String,
    song: Value,
    song_id: String,
    /// The deck it's on.
    deck: usize,
    /// The window was full screen before the visualiser made it so.
    was_fullscreen: Option<bool>,
    accent_set: bool,
    // Lyrics.
    ly: Option<Value>,
    ly_for: String,
    ly_offset: f64,
    ly_loading: bool,
}

thread_local! {
    /// Headless test runs: a made-up signal instead of the engine's (it has no sound card).
    // BLACKBIRD_VIZ_DEMO: the demo signal from the start (to look at the visualisers silently).
    static DEMO: std::cell::Cell<bool> = std::cell::Cell::new(std::env::var_os("BLACKBIRD_VIZ_DEMO").is_some());
    static ST: RefCell<Option<St>> = const { RefCell::new(None) };
    static TIMER: slint::Timer = slint::Timer::default();
    static LY_TIMER: slint::Timer = slint::Timer::default();
}

fn with<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(s.borrow_mut().as_mut().expect("viz installed")))
}

fn save_cfg() {
    let c = with(|s| s.cfg.clone());
    crate::prefs::set_json("blackbird-viz-cfg", &serde_json::to_value(&c).unwrap_or(Value::Null));
}

fn load_cfg() -> Cfg {
    if let Some(v) = crate::prefs::get_json("blackbird-viz-cfg") {
        if let Ok(mut c) = serde_json::from_value::<Cfg>(v) {
            if c.style == "lava" && !c.lava {
                c.style = "aurora".into();
            }
            return c;
        }
    }
    // Older builds stored just the style.
    let mut c = Cfg::default();
    if let Some(st) = crate::prefs::get("blackbird-viz") {
        if viz::STYLES.iter().chain(viz::CLASSIC.iter()).any(|(s, _)| *s == st) {
            c.style = st;
        }
    }
    c
}

/// The VU meters as set up.
fn vu_look(c: &Cfg, ca: [f32; 3]) -> viz::vu::Look {
    let f = viz::vu::FACES.iter().find(|f| f.0 == c.vu_face).unwrap_or(&viz::vu::FACES[0]);
    let ink = viz::hex(f.3);
    viz::vu::Look {
        paper: viz::hex(f.2),
        ink,
        red: viz::hex(f.4),
        light: if c.vu_light.is_empty() { ca } else { viz::hex(&c.vu_light) },
        bright: c.vu_bright.clamp(0.3, 1.6),
        needle: if c.vu_needle.is_empty() { ink } else { viz::hex(&c.vu_needle) },
        shape: match c.vu_shape.as_str() {
            "taper" => 1,
            "spear" => 2,
            _ => 0,
        },
        bounce: c.vu_bounce,
        peak_lamp: c.vu_peak,
    }
}

fn rgb(c: slint::Color) -> [f32; 3] {
    [c.red() as f32, c.green() as f32, c.blue() as f32]
}

fn col(c: [f32; 3]) -> slint::Color {
    slint::Color::from_rgb_u8(c[0].clamp(0.0, 255.0) as u8, c[1].clamp(0.0, 255.0) as u8, c[2].clamp(0.0, 255.0) as u8)
}

/// The two colours in use.
fn colors() -> ([f32; 3], [f32; 3]) {
    let (p, c1, c2) = with(|s| (s.cfg.palette.clone(), s.cfg.c1.clone(), s.cfg.c2.clone()));
    palette_colors(&p, &c1, &c2)
}

/// The player bar's two colours.
fn bar_colors() -> ([f32; 3], [f32; 3]) {
    let (p, c1, c2) = with(|s| (s.bar.palette.clone(), s.bar.c1.clone(), s.bar.c2.clone()));
    palette_colors(&p, &c1, &c2)
}

fn palette_colors(palette: &str, c1: &str, c2: &str) -> ([f32; 3], [f32; 3]) {
    let ui = app().ui();
    let t = ui.global::<Theme>();
    let theme = (rgb(t.get_accent()), rgb(t.get_accent2()));
    match palette {
        "custom" => (viz::hex(c1), viz::hex(c2)),
        "art" => with(|s| s.art_colors).unwrap_or(theme),
        _ => theme,
    }
}

/// Change a player bar visualiser setting: save it, show it.
fn set_bar(f: impl FnOnce(&mut BarCfg)) {
    let c = with(|s| {
        f(&mut s.bar);
        s.idle_frames = 0;
        s.bar.clone()
    });
    crate::prefs::set_json("blackbird-bar-viz", &serde_json::to_value(&c).unwrap_or(Value::Null));
    show_bar();
    ensure_timer();
}

fn show_bar() {
    let c = with(|s| s.bar.clone());
    let ui = app().ui();
    let v = ui.global::<Viz>();
    v.set_bar_style(c.style.as_str().into());
    v.set_bar_palette(c.palette.as_str().into());
    v.set_bar_c1(super::util::color(&c.c1).unwrap_or_default());
    v.set_bar_c2(super::util::color(&c.c2).unwrap_or_default());
    v.set_bar_bands(c.bands as i32);
    v.set_bar_sensitivity(c.sensitivity);
    v.set_bar_smoothing(c.smoothing);
    v.set_bar_opacity(c.opacity);
    v.set_bar_peaks(c.peaks);
    v.set_bar_fade(c.fade);
}

fn show_cfg() {
    let c = with(|s| s.cfg.clone());
    let (a, b) = colors();
    let ui = app().ui();
    let v = ui.global::<Viz>();
    v.set_style(c.style.as_str().into());
    v.set_palette(c.palette.as_str().into());
    v.set_c1(super::util::color(&c.c1).unwrap_or_default());
    v.set_c2(super::util::color(&c.c2).unwrap_or_default());
    v.set_bands(c.bands as i32);
    v.set_sensitivity(c.sensitivity);
    v.set_smoothing(c.smoothing);
    v.set_peaks(c.peaks);
    v.set_glow(c.glow);
    v.set_pulse(c.pulse);
    v.set_spin(c.spin);
    v.set_full(c.full);
    v.set_cycle(c.cycle as i32);
    v.set_lamp(c.lamp.as_str().into());
    v.set_is_classic(viz::is_classic(&c.style));
    v.set_centred(matches!(c.style.as_str(), "radial" | "rings" | "particles"));
    if c.palette == "rainbow" {
        v.set_col_a(col(viz::hsl(0.75, 0.85, 0.62)));
        v.set_col_b(col(viz::hsl(0.5, 0.85, 0.62)));
    } else {
        v.set_col_a(col(a));
        v.set_col_b(col(b));
    }
    v.set_lava(c.style == "lava");
    v.set_lava_on(c.lava);
    v.set_vu_face(c.vu_face.as_str().into());
    v.set_vu_light(c.vu_light.as_str().into());
    v.set_vu_light_col(if c.vu_light.is_empty() { col(a) } else { super::util::color(&c.vu_light).unwrap_or_default() });
    v.set_vu_needle(c.vu_needle.as_str().into());
    v.set_vu_needle_col(col(vu_look(&c, a).needle));
    v.set_vu_shape(c.vu_shape.as_str().into());
    v.set_vu_bright(c.vu_bright);
    v.set_vu_bounce(c.vu_bounce);
    v.set_vu_peak(c.vu_peak);
    v.set_classic(model(viz::CLASSIC.iter().filter(|(id, _)| c.lava || *id != "lava").map(|(id, n)| VizStyleItem { id: (*id).into(), name: (*n).into() }).collect()));
    apply_accent();
    window_fullscreen();
    if ST.with(|s| s.borrow().is_some()) {
        ensure_timer();
    }
}

/// While the player is open, accents app-wide take the visualiser's colours (album art or your
/// own); the theme is back the moment it closes.
fn apply_accent() {
    let ui = app().ui();
    let open = ui.global::<Ui>().get_fullscreen();
    let pal = with(|s| s.cfg.palette.clone());
    let want = open && (pal == "art" && with(|s| s.art_colors.is_some()) || pal == "custom");
    if want {
        let (a, b) = colors();
        crate::bridge::theme::set_accent_override(&ui, Some((&hex(col(a)), &hex(col(b)))));
        with(|s| s.accent_set = true);
    } else if with(|s| std::mem::replace(&mut s.accent_set, false)) {
        crate::bridge::theme::set_accent_override(&ui, None);
    }
}

/// Full screen visualiser: the window goes full screen too (and back to how it was after).
fn window_fullscreen() {
    // Headless test runs have no real window to make full screen.
    if std::env::var_os("BLACKBIRD_SILENT").is_some() {
        return;
    }
    let ui = app().ui();
    let open = ui.global::<Ui>().get_fullscreen();
    let full = open && with(|s| s.cfg.full || viz::is_classic(&s.cfg.style));
    let w = ui.window();
    if full {
        if with(|s| s.was_fullscreen.is_none()) {
            let was = w.is_fullscreen();
            with(|s| s.was_fullscreen = Some(was));
            if !was {
                w.set_fullscreen(true);
            }
        }
    } else if let Some(was) = with(|s| s.was_fullscreen.take()) {
        if !was {
            w.set_fullscreen(false);
        }
    }
}

// ---------------------------------------------------------------- the frame timer

/// The full-screen player's, the ambient one's, and the Now Playing panel's spectrum.
fn wanted3() -> (bool, bool, bool) {
    let ui = app().ui();
    let visible = ui.global::<Win>().get_visible();
    let u = ui.global::<Ui>();
    let open = u.get_fullscreen();
    let panel = u.get_np_open();
    with(|s| {
        let np = open && visible && s.np_surf.w > 1.0 && s.np_surf.h > 1.0;
        let amb = !open && visible && s.ambient && s.amb_seen && s.amb_surf.w > 1.0;
        let npp = !open && visible && panel && s.npp_surf.w > 1.0 && s.npp_surf.h > 1.0;
        (np, amb, npp)
    })
}

/// Start the timer if a surface wants frames (or slow it / stop it).
fn ensure_timer() {
    let (np, amb, npp) = wanted3();
    let amb = amb || npp;
    let ui = app().ui();
    if !np && !amb {
        TIMER.with(|t| t.stop());
        blackbird_core::player::UI_VIZ.store(false, std::sync::atomic::Ordering::Relaxed);
        return;
    }
    let focused = ui.global::<Win>().get_focused();
    let idle = with(|s| s.idle_frames) > 90;
    // The lava lamp and the spectrogram move slowly: 30 fps is plenty for them.
    let slow = with(|s| matches!(s.cfg.style.as_str(), "lava" | "spectrogram"));
    let ms = if idle { 200 } else if np && focused && !slow { 16 } else { 33 };
    TIMER.with(|t| {
        if !t.running() || t.interval() != Duration::from_millis(ms) {
            with(|s| s.last = Instant::now());
            t.start(slint::TimerMode::Repeated, Duration::from_millis(ms), tick);
        }
    });
}

fn tick() {
    let (want_np, want_amb, want_npp) = wanted3();
    if !want_np && !want_amb && !want_npp {
        ensure_timer();
        return;
    }
    let a = app();
    let ui = a.ui();
    let scale = ui.window().scale_factor();
    // The sound: the last samples of the master output, read straight from the engine.
    let (live, rate, levels) = if DEMO.with(|d| d.get()) {
        let levels = with(|s| {
            let t = (Instant::now() - s.start).as_secs_f32();
            demo_signal(&mut s.buf, t);
            let mean = s.buf.iter().map(|x| x.abs()).sum::<f32>() / VIZ_N as f32;
            let peak = s.buf.iter().fold(0f32, |m, x| m.max(x.abs()));
            // The right channel a little different, as in a real mix.
            let k = 0.85 + 0.2 * (t * 1.7).sin();
            [(mean, peak), (mean * k, peak * k)]
        });
        (true, 48000, levels)
    } else {
        let e = a.core().engine.lock();
        let live = e.decks.iter().any(|d| d.playing && d.track.is_some());
        if live {
            with(|s| e.viz_samples(&mut s.buf));
        }
        (live, e.out_rate, if live { e.viz_levels() } else { [(0.0, 0.0); 2] })
    };
    let bg = rgb(ui.global::<Theme>().get_bg());
    let (ca, cb) = colors();
    let (bar_a, bar_b) = bar_colors();
    let v = ui.global::<Viz>();
    let drew = with(|s| {
        let now = Instant::now();
        let dt = (now - s.last).as_secs_f32();
        s.last = now;
        let t = (now - s.start).as_secs_f32();
        let (spec, wave) = if live {
            if s.spectrum.as_ref().is_none_or(|(r, _)| *r != rate) {
                s.spectrum = Some((rate, Spectrum::new(rate)));
            }
            let sp = s.spectrum.as_mut().unwrap().1.compute(&s.buf);
            (sp, scope(&s.buf))
        } else {
            (Vec::new(), Vec::new())
        };
        let inp = viz::Input { spec: &spec, wave: &wave, levels, live, now: t, dt };
        let c = &s.cfg;
        let bar = &s.bar;
        let rainbow = c.palette == "rainbow";
        let vu = vu_look(c, ca);
        let lamp = viz::LAMPS.iter().find(|l| l.0 == c.lamp).map(|l| (viz::hex(l.1), viz::hex(l.2)));
        let mut drew = false;
        if want_np {
            let full = c.full || viz::is_classic(&c.style);
            let centred = !full && matches!(c.style.as_str(), "radial" | "rings" | "particles");
            let surf = s.np_surf;
            let bands = if viz::is_classic(&c.style) { c.bands } else if full { (c.bands as f32 * 1.5).round() as u32 } else if centred { c.bands } else { (c.bands as f32 * 1.3).round() as u32 };
            let anchor = if centred && surf.cw > 0.0 {
                // Round styles: centred on the cover, sized to twice it (particles further).
                let k = if c.style == "particles" { 3.2 } else { 2.0 };
                Some((surf.cx / surf.w, surf.cy / surf.h, surf.cw * k / surf.w))
            } else {
                None
            };
            let cfg = viz::Cfg {
                style: c.style.clone(),
                rainbow,
                ca,
                cb,
                bg,
                bands: bands as usize,
                sensitivity: c.sensitivity,
                smoothing: c.smoothing,
                peaks: c.peaks,
                glow: c.glow,
                lamp,
                vu,
                inner: if full { 0.16 } else if centred { 0.27 } else { 0.32 },
                anchor,
                fade_top: !full && !centred,
                opacity: 1.0,
                budget: 1.0e6,
            };
            let (w, h) = ((surf.w * scale) as u32, (surf.h * scale) as u32);
            let f = s.np.frame(&cfg, &inp, w.max(1), h.max(1), scale);
            let drew_np = f.main.is_some() || f.lava.is_some();
            v.set_bass(f.bass);
            if let Some(m) = f.main {
                drew = true;
                let has = m.width() > 1;
                v.set_frame(Image::from_rgba8_premultiplied(m));
                v.set_has_frame(has);
            }
            match f.glow {
                Some(g) => v.set_glow_frame(Image::from_rgba8_premultiplied(g)),
                // A style without a glow drew: drop the last one's, or it stays up behind.
                None if drew_np => v.set_glow_frame(Image::default()),
                None => {}
            }
            if let Some(l) = f.lava {
                v.set_liquid_top(col(l.top));
                v.set_liquid_mid(col(l.mid));
                v.set_liquid_bottom(col(l.bottom));
                v.set_bulb(slint::Color::from_argb_u8((l.bulb[3] * 255.0) as u8, l.bulb[0] as u8, l.bulb[1] as u8, l.bulb[2] as u8));
            }
        }
        if want_amb {
            // The ambient one draws every other tick (30 fps is plenty for it).
            s.amb_skip = !s.amb_skip;
            if s.amb_skip || !want_np {
                let surf = s.amb_surf;
                let cfg = viz::Cfg {
                    style: if BAR_STYLES.contains(&bar.style.as_str()) { bar.style.clone() } else { "bars".into() },
                    rainbow: bar.palette == "rainbow",
                    ca: bar_a,
                    cb: bar_b,
                    bg,
                    bands: bar.bands as usize,
                    sensitivity: bar.sensitivity,
                    smoothing: bar.smoothing,
                    peaks: bar.peaks,
                    glow: false,
                    lamp: None,
                    vu,
                    inner: 0.3,
                    anchor: None,
                    // (Only for the styles that stand on the bottom edge.)
                    fade_top: bar.fade && matches!(bar.style.as_str(), "bars" | "line"),
                    opacity: 1.0,
                    budget: 0.12e6,
                };
                let f = s.amb.frame(&cfg, &inp, (surf.w * scale) as u32, (surf.h * scale) as u32, scale);
                if let Some(m) = f.main {
                    drew = true;
                    let has = m.width() > 1;
                    v.set_ambient_frame(Image::from_rgba8_premultiplied(m));
                    v.set_ambient_has_frame(has);
                }
            }
        }
        if want_npp {
            // The Now Playing panel's 32 bars (the old .np-viz), at the ambient one's pace.
            let surf = s.npp_surf;
            let cfg = viz::Cfg {
                style: "bars".into(),
                rainbow: bar.palette == "rainbow",
                ca: bar_a,
                cb: bar_b,
                bg,
                bands: 32,
                sensitivity: bar.sensitivity,
                smoothing: bar.smoothing,
                peaks: true,
                glow: false,
                lamp: None,
                vu,
                inner: 0.3,
                anchor: None,
                fade_top: false,
                opacity: 1.0,
                budget: 0.06e6,
            };
            let f = s.npp.frame(&cfg, &inp, (surf.w * scale) as u32, (surf.h * scale) as u32, scale);
            if let Some(m) = f.main {
                drew = true;
                let has = m.width() > 1;
                v.set_np_panel_frame(Image::from_rgba8_premultiplied(m));
                v.set_np_panel_has_frame(has);
            }
        }
        s.idle_frames = if drew || live { 0 } else { s.idle_frames.saturating_add(1) };
        drew
    });
    let _ = drew;
    ensure_timer();
}

/// A kick on every beat at 124 BPM, a bassline, a chord and some hiss.
fn demo_signal(buf: &mut [f32; VIZ_N], t0: f32) {
    let mut seed = (t0 * 1000.0) as u32 | 1;
    for (i, x) in buf.iter_mut().enumerate() {
        let t = t0 - (VIZ_N - i) as f32 / 48000.0;
        let beat = (t * 124.0 / 60.0).fract();
        let kick = (-beat * 18.0).exp() * (std::f32::consts::TAU * (50.0 + 80.0 * (-beat * 30.0).exp()) * t).sin();
        let bass = 0.35 * (std::f32::consts::TAU * 55.0 * (1.0 + (t * 0.5).floor() % 2.0 * 0.5) * t).sin();
        let chord: f32 = [220.0f32, 277.2, 329.6, 440.0].iter().map(|f| (std::f32::consts::TAU * f * t).sin()).sum::<f32>() * 0.08 * (1.0 + (t * 0.7).sin()) ;
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let hiss = (seed as f32 / u32::MAX as f32 - 0.5) * 0.05 * (1.0 + (t * 3.1).sin());
        *x = (kick * 0.8 + bass + chord + hiss) * 0.6;
    }
}

// ---------------------------------------------------------------- the song: art, backdrop

/// The deck you're hearing: the only one playing, or the active one.
fn current_song(p: &Value) -> Value {
    let active = p.get("active").and_then(Value::as_u64).unwrap_or(0) as usize;
    let playing: Vec<bool> = {
        let a = app();
        let e = a.core().engine.lock();
        e.decks.iter().map(|d| d.playing && d.track.is_some()).collect()
    };
    let deck = match (playing.first().copied().unwrap_or(false), playing.get(1).copied().unwrap_or(false)) {
        (true, false) => 0,
        (false, true) => 1,
        _ => active,
    };
    let dj = p.get("dj_mode").and_then(Value::as_bool).unwrap_or(false);
    let from_deck = p.pointer(&format!("/deck_songs/{deck}")).filter(|v| !v.is_null()).cloned();
    let song = from_deck.or_else(|| p.get("index").and_then(Value::as_u64).and_then(|i| p.pointer(&format!("/queue/{i}"))).cloned()).unwrap_or(Value::Null);
    let ui = app().ui();
    ui.global::<Viz>().set_deck_label(if dj { format!("DECK {}", ["A", "B"][deck.min(1)]) } else { "NOW PLAYING".into() }.into());
    with(|s| s.deck = deck.min(1));
    song
}

fn song_changed(p: &Value) {
    let song = current_song(p);
    let id = s(&song, "id");
    let same = with(|st| st.song_id == id);
    with(|st| {
        st.song = song.clone();
        st.song_id = id.clone();
    });
    if same {
        return;
    }
    let cover = s(&song, "coverArt");
    let ui = app().ui();
    let v = ui.global::<Viz>();
    if cover.is_empty() {
        v.set_has_art(false);
        v.set_has_backdrop(false);
        with(|st| st.art_colors = None);
        show_cfg();
    } else {
        let scale = app().scale();
        let want = id.clone();
        cover_then(&cover, (420.0 * scale) as u32, move |img| {
            if with(|st| st.song_id == want) {
                let ui = app().ui();
                let v = ui.global::<Viz>();
                v.set_art(img);
                v.set_has_art(true);
            }
        });
        let want = id.clone();
        cover_then(&cover, 64, move |img| {
            if !with(|st| st.song_id == want) {
                return;
            }
            let Some(px) = img.to_rgba8() else { return };
            let colors = art_colors(&px);
            with(|st| {
                st.art_colors = colors;
                st.art_for = want.clone();
            });
            let ui = app().ui();
            let v = ui.global::<Viz>();
            v.set_backdrop(Image::from_rgba8(backdrop(&px)));
            v.set_has_backdrop(true);
            show_cfg();
        });
    }
    // Lyrics follow the song.
    if ui.global::<Ui>().get_fullscreen() {
        lyrics_load(false);
    }
}

fn rgb_hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let (r, g, b) = (r / 255.0, g / 255.0, b / 255.0);
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let l = (mx + mn) / 2.0;
    if mx == mn {
        return (0.0, 0.0, l);
    }
    let d = mx - mn;
    let s = if l > 0.5 { d / (2.0 - mx - mn) } else { d / (mx + mn) };
    let h = if mx == r { (g - b) / d + if g < b { 6.0 } else { 0.0 } } else if mx == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    (h / 6.0, s, l)
}

/// Two vivid, distinct colours from the cover (None for greyscale art: the theme's stay).
fn art_colors(px: &SharedPixelBuffer<Rgba8Pixel>) -> Option<([f32; 3], [f32; 3])> {
    const H: usize = 24;
    let mut w = [0f32; H];
    let mut r = [0f32; H];
    let mut g = [0f32; H];
    let mut b = [0f32; H];
    for p in px.as_slice() {
        let (h, s, l) = rgb_hsl(p.r as f32, p.g as f32, p.b as f32);
        let k = s * (1.0 - (l - 0.55).abs() * 1.6);
        if k <= 0.05 {
            continue;
        }
        let bin = ((h * H as f32) as usize) % H;
        w[bin] += k;
        r[bin] += p.r as f32 * k;
        g[bin] += p.g as f32 * k;
        b[bin] += p.b as f32 * k;
    }
    let mut order: Vec<usize> = (0..H).collect();
    order.sort_by(|x, y| w[*y].partial_cmp(&w[*x]).unwrap_or(std::cmp::Ordering::Equal));
    let first = order[0];
    if w[first] <= 0.0 {
        return None;
    }
    let vivid = |i: usize| {
        let (h, s, l) = rgb_hsl(r[i] / w[i], g[i] / w[i], b[i] / w[i]);
        (h, (s * 1.25).clamp(0.55, 1.0), l.clamp(0.55, 0.72))
    };
    let far = order.iter().copied().find(|&i| {
        let d = (i as isize - first as isize).unsigned_abs();
        d.min(H - d) >= 3 && w[i] > w[first] * 0.08
    });
    let (h, s, l) = vivid(first);
    let a = viz::hsl(h, s, l);
    let z = match far {
        Some(i) => {
            let (h, s, l) = vivid(i);
            viz::hsl(h, s, l)
        }
        None => viz::hsl(h + 0.12, s, l),
    };
    Some((a, z))
}

/// The cover, small, blurred and a bit more saturated: Slint stretches it over the backdrop.
fn backdrop(px: &SharedPixelBuffer<Rgba8Pixel>) -> SharedPixelBuffer<Rgba8Pixel> {
    let (w, h) = (px.width() as usize, px.height() as usize);
    const N: usize = 32;
    let mut img = vec![[0f32; 3]; N * N];
    for y in 0..N {
        for x in 0..N {
            let (sx, sy) = ((x * w / N).min(w - 1), (y * h / N).min(h - 1));
            let p = px.as_slice()[sy * w + sx];
            let (hh, s, l) = rgb_hsl(p.r as f32, p.g as f32, p.b as f32);
            img[y * N + x] = viz::hsl(hh, (s * 1.5).min(1.0), l);
        }
    }
    // Blur: box, radius 3, three times each way.
    for _ in 0..3 {
        let src = img.clone();
        for y in 0..N {
            for x in 0..N {
                let mut acc = [0f32; 3];
                let mut n = 0.0;
                for dx in -3i32..=3 {
                    let xx = (x as i32 + dx).clamp(0, N as i32 - 1) as usize;
                    for c in 0..3 {
                        acc[c] += src[y * N + xx][c];
                    }
                    n += 1.0;
                }
                img[y * N + x] = [acc[0] / n, acc[1] / n, acc[2] / n];
            }
        }
        let src = img.clone();
        for y in 0..N {
            for x in 0..N {
                let mut acc = [0f32; 3];
                let mut n = 0.0;
                for dy in -3i32..=3 {
                    let yy = (y as i32 + dy).clamp(0, N as i32 - 1) as usize;
                    for c in 0..3 {
                        acc[c] += src[yy * N + x][c];
                    }
                    n += 1.0;
                }
                img[y * N + x] = [acc[0] / n, acc[1] / n, acc[2] / n];
            }
        }
    }
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(N as u32, N as u32);
    for (o, c) in out.make_mut_slice().iter_mut().zip(img) {
        *o = Rgba8Pixel { r: c[0] as u8, g: c[1] as u8, b: c[2] as u8, a: 255 };
    }
    out
}

// ---------------------------------------------------------------- lyrics

fn offsets() -> BTreeMap<String, f64> {
    crate::prefs::get_json("blackbird-lyric-offsets").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

fn lyrics_load(refresh: bool) {
    let (song, id) = with(|s| (s.song.clone(), s.song_id.clone()));
    let ui = app().ui();
    let v = ui.global::<Viz>();
    if id.is_empty() {
        with(|s| {
            s.ly = None;
            s.ly_for.clear();
        });
        v.set_ly_lines(model(vec![]));
        v.set_ly_loading(false);
        v.set_ly_empty("Nothing playing".into());
        v.set_ly_source("".into());
        return;
    }
    if !refresh && with(|s| s.ly_for == id && (s.ly.is_some() || s.ly_loading)) {
        return;
    }
    let online = crate::prefs::get_or("blackbird-lyrics-online", "on") != "off";
    let off = offsets().get(&id).copied().unwrap_or(0.0);
    with(|s| {
        s.ly_for = id.clone();
        s.ly = None;
        s.ly_loading = true;
        s.ly_offset = off;
    });
    v.set_ly_online(online);
    v.set_ly_loading(true);
    v.set_ly_lines(model(vec![]));
    v.set_ly_cur(-1);
    show_offset();
    let Ok(song) = serde_json::from_value::<blackbird_core::player::Song>(song) else { return };
    let core = app().core().clone();
    spawn(async move { cmd::lyrics(&core, song, online, Some(refresh)).await.map(|l| serde_json::to_value(l).unwrap_or(Value::Null)) }, move |r| {
        if with(|s| s.ly_for != id) {
            return;
        }
        let ly = r.ok().filter(|l| !l.is_null());
        with(|s| {
            s.ly = ly.clone();
            s.ly_loading = false;
        });
        let ui = app().ui();
        let v = ui.global::<Viz>();
        v.set_ly_loading(false);
        let ly = ly.unwrap_or(Value::Null);
        let synced = ly.get("synced").and_then(Value::as_bool).unwrap_or(false);
        let lines: Vec<LyLine> = ly.get("lines").and_then(Value::as_array).into_iter().flatten().map(|l| LyLine { text: s(l, "text").into(), gap: s(l, "text").trim().is_empty() }).collect();
        let first_t = ly.pointer("/lines/0/t").and_then(Value::as_f64).unwrap_or(0.0);
        v.set_ly_synced(synced && !lines.is_empty());
        v.set_ly_intro(synced && first_t > 4.0);
        v.set_ly_instrumental(ly.get("instrumental").and_then(Value::as_bool).unwrap_or(false));
        v.set_ly_empty("No lyrics found for this song.".into());
        v.set_ly_source(if lines.is_empty() { String::new() } else { format!("{} lyrics · {}", if synced { "Synced" } else { "Unsynced" }, s(&ly, "source")) }.into());
        v.set_ly_lines(model(lines));
        v.set_ly_cur(-1);
        lyrics_timer();
    });
}

fn show_offset() {
    let off = with(|s| s.ly_offset);
    let ui = app().ui();
    ui.global::<Viz>().set_ly_offset(if off.abs() < 0.001 { "±0".to_string() } else { format!("{}{:.2} s", if off > 0.0 { "+" } else { "" }, off) }.into());
}

/// Follow the playhead (20 times a second) while synced lyrics are on screen.
fn lyrics_timer() {
    let ui = app().ui();
    let on = ui.global::<Ui>().get_fullscreen() && ui.global::<Viz>().get_side() == "lyrics" && ui.global::<Viz>().get_ly_synced() && ui.global::<Win>().get_visible();
    LY_TIMER.with(|t| {
        if on && !t.running() {
            t.start(slint::TimerMode::Repeated, Duration::from_millis(50), lyrics_tick);
        } else if !on {
            t.stop();
        }
    });
}

fn lyrics_tick() {
    let a = app();
    let ui = a.ui();
    let on = ui.global::<Ui>().get_fullscreen() && ui.global::<Viz>().get_side() == "lyrics" && ui.global::<Win>().get_visible();
    if !on {
        LY_TIMER.with(|t| t.stop());
        return;
    }
    let (ly, off, deck) = with(|s| (s.ly.clone(), s.ly_offset, s.deck));
    let Some(ly) = ly else { return };
    // The position of the deck playing this song.
    let pos = {
        let e = a.core().engine.lock();
        e.decks.get(deck).map(|d| d.pos_secs()).unwrap_or(0.0)
    };
    let t = pos + 0.1 + off;
    let times: Vec<f64> = ly.get("lines").and_then(Value::as_array).into_iter().flatten().map(|l| l.get("t").and_then(Value::as_f64).unwrap_or(0.0)).collect();
    if times.is_empty() {
        return;
    }
    let mut i: i32 = -1;
    for (k, lt) in times.iter().enumerate() {
        if *lt <= t {
            i = k as i32;
        } else {
            break;
        }
    }
    let intro = times[0] > 4.0;
    if i < 0 && intro {
        i = -2;
    }
    let (from, to, gap) = if i == -2 {
        (0.0, times[0], true)
    } else if i >= 0 {
        let from = times[i as usize];
        let to = times.get(i as usize + 1).copied().unwrap_or(from + 4.0);
        let text_gap = ly.pointer(&format!("/lines/{i}/text")).and_then(Value::as_str).is_some_and(|x| x.trim().is_empty());
        (from, to, text_gap)
    } else {
        (0.0, 1.0, true)
    };
    // Sung lines sweep over most of the time to the next one; a pause after stays lit.
    let span = if gap { to - from } else { (to - from).min(((to - from) * 0.85).max(1.2)).min(9.0) };
    let pr = ((t - from) / span.max(0.1)).clamp(0.0, 1.0);
    let v = ui.global::<Viz>();
    if v.get_ly_cur() != i {
        v.set_ly_cur(i);
    }
    v.set_ly_prog(pr as f32);
}

// ---------------------------------------------------------------- install

pub fn set_ambient(on: bool) {
    with(|s| s.ambient = on);
    let ui = app().ui();
    ui.global::<Viz>().set_ambient(on);
    ensure_timer();
}

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    // The UI computes its own spectrum (only while a visualiser shows); the engine needn't.
    blackbird_core::player::UI_VIZ.store(false, std::sync::atomic::Ordering::Relaxed);
    let ambient = crate::prefs::get_or("blackbird-ambient", "on") != "off";
    ST.with(|s| {
        *s.borrow_mut() = Some(St {
            cfg: load_cfg(),
            bar: crate::prefs::get_json("blackbird-bar-viz").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default(),
            np: viz::Viz::new(),
            amb: viz::Viz::new(),
            npp: viz::Viz::new(),
            np_surf: Surface::default(),
            amb_surf: Surface::default(),
            npp_surf: Surface::default(),
            amb_seen: false,
            ambient,
            spectrum: None,
            buf: Box::new([0.0; VIZ_N]),
            last: Instant::now(),
            start: Instant::now(),
            idle_frames: 0,
            amb_skip: false,
            art_colors: None,
            art_for: String::new(),
            song: Value::Null,
            song_id: String::new(),
            deck: 0,
            was_fullscreen: None,
            accent_set: false,
            ly: None,
            ly_for: String::new(),
            ly_offset: 0.0,
            ly_loading: false,
        })
    });
    install_cast_painter();
    let v = ui.global::<Viz>();
    v.set_ambient(ambient);
    v.set_styles(model(viz::STYLES.iter().map(|(id, n)| VizStyleItem { id: (*id).into(), name: (*n).into() }).collect()));
    v.set_lamps(model(
        viz::LAMPS.iter().map(|(n, w, l)| LampItem { name: (*n).into(), wax: super::util::color(w).unwrap_or_default(), liquid: super::util::color(l).unwrap_or_default() }).collect(),
    ));
    v.set_vu_faces(model(viz::vu::FACES.iter().map(|f| VuOption { id: f.0.into(), name: f.1.into(), col: super::util::color(f.2).unwrap_or_default(), ink: super::util::color(f.3).unwrap_or_default() }).collect()));
    let swatches = |l: &[(&str, &str)]| model(l.iter().map(|(c, n)| VuOption { id: (*c).into(), name: (*n).into(), col: super::util::color(c).unwrap_or_default(), ink: Default::default() }).collect());
    v.set_vu_lights(swatches(&viz::vu::LIGHTS));
    v.set_vu_needles(swatches(&viz::vu::NEEDLES));
    v.set_side(crate::prefs::get("blackbird-np-side").unwrap_or_else(|| "lyrics".into()).into());
    show_cfg();
    show_bar();

    let first = serde_json::to_value(ctx.core.player_view()).unwrap_or(Value::Null);
    song_changed(&first);
    ctx.hub.on("player", song_changed);

    v.on_set_str(|k, val| {
        with(|s| match k.as_str() {
            "style" => {
                if viz::is_classic(&val) && !viz::is_classic(&s.cfg.style) {
                    // The classic styles fill the screen.
                } else if !viz::is_classic(&val) && viz::is_classic(&s.cfg.style) {
                    s.cfg.full = false;
                }
                s.cfg.style = val.to_string();
            }
            "palette" => s.cfg.palette = val.to_string(),
            "lamp" => s.cfg.lamp = val.to_string(),
            "vu-face" => s.cfg.vu_face = val.to_string(),
            "vu-light" => s.cfg.vu_light = val.to_string(),
            "vu-needle" => s.cfg.vu_needle = val.to_string(),
            "vu-shape" => s.cfg.vu_shape = val.to_string(),
            _ => {}
        });
        save_cfg();
        show_cfg();
    });
    v.on_set_num(|k, val| {
        with(|s| match k.as_str() {
            "bands" => s.cfg.bands = val.round().clamp(16.0, 128.0) as u32,
            "cycle" => s.cfg.cycle = val.round().max(0.0) as u32,
            "sensitivity" => s.cfg.sensitivity = val.clamp(0.4, 2.5),
            "smoothing" => s.cfg.smoothing = val.clamp(0.0, 1.0),
            "vu-bright" => s.cfg.vu_bright = val.clamp(0.3, 1.6),
            "vu-bounce" => s.cfg.vu_bounce = val.clamp(0.0, 1.0),
            _ => {}
        });
        save_cfg();
        show_cfg();
    });
    v.on_set_bool(|k, val| {
        with(|s| match k.as_str() {
            "peaks" => s.cfg.peaks = val,
            "glow" => s.cfg.glow = val,
            "pulse" => s.cfg.pulse = val,
            "spin" => s.cfg.spin = val,
            "full" => s.cfg.full = val,
            "vu-peak" => s.cfg.vu_peak = val,
            "lava" => {
                s.cfg.lava = val;
                if !val && s.cfg.style == "lava" {
                    s.cfg.style = "aurora".into();
                }
            }
            _ => {}
        });
        save_cfg();
        show_cfg();
    });
    v.on_set_color(|k, c| {
        with(|s| {
            match k.as_str() {
                "c2" => s.cfg.c2 = hex(c),
                "vu-light" => s.cfg.vu_light = hex(c),
                "vu-needle" => s.cfg.vu_needle = hex(c),
                _ => s.cfg.c1 = hex(c),
            }
        });
        save_cfg();
        show_cfg();
    });
    v.on_set_bar_str(|k, val| {
        set_bar(|b| match k.as_str() {
            "style" => b.style = val.to_string(),
            "palette" => b.palette = val.to_string(),
            _ => {}
        });
    });
    v.on_set_bar_num(|k, val| {
        set_bar(|b| match k.as_str() {
            "bands" => b.bands = val.round().clamp(16.0, 128.0) as u32,
            "sensitivity" => b.sensitivity = val.clamp(0.4, 2.5),
            "smoothing" => b.smoothing = val.clamp(0.0, 1.0),
            "opacity" => b.opacity = val.clamp(0.05, 1.0),
            _ => {}
        });
    });
    v.on_set_bar_bool(|k, val| {
        set_bar(|b| match k.as_str() {
            "peaks" => b.peaks = val,
            "fade" => b.fade = val,
            _ => {}
        });
    });
    v.on_set_bar_color(|k, c| {
        set_bar(|b| if k == "c2" { b.c2 = hex(c) } else { b.c1 = hex(c) });
    });
    v.on_reset_bar(|| set_bar(|b| *b = BarCfg::default()));
    v.on_step_style(|d| {
        with(|s| {
            let lava = s.cfg.lava;
            let all: Vec<&str> = viz::STYLES.iter().chain(viz::CLASSIC.iter()).map(|(s, _)| *s).filter(|x| lava || *x != "lava").collect();
            let i = all.iter().position(|x| *x == s.cfg.style).unwrap_or(0) as i32;
            let n = all.len() as i32;
            let was_classic = viz::is_classic(&s.cfg.style);
            s.cfg.style = all[((i + d).rem_euclid(n)) as usize].to_string();
            // Stay full screen when it is.
            s.cfg.full = s.cfg.full || was_classic;
        });
        save_cfg();
        show_cfg();
    });
    v.on_reset(|| {
        with(|s| s.cfg = Cfg::default());
        crate::prefs::set("blackbird-viz-cfg", "null");
        show_cfg();
    });
    v.on_surface(|id, w, h, cx, cy, cw| {
        let same = with(|s| {
            let surf = Surface { w, h, cx, cy, cw };
            let old = match id.as_str() {
                "amb" => std::mem::replace(&mut s.amb_surf, surf),
                "npp" => std::mem::replace(&mut s.npp_surf, surf),
                _ => std::mem::replace(&mut s.np_surf, surf),
            };
            let same = (old.w, old.h, old.cx, old.cy, old.cw) == (w, h, cx, cy, cw);
            if !same {
                s.idle_frames = 0;
            }
            same
        });
        if same && TIMER.with(|t| t.running()) {
            return;
        }
        ensure_timer();
        lyrics_timer();
    });
    v.on_demo(|on| {
        DEMO.with(|d| d.set(on));
        ensure_timer();
    });
    v.on_ambient_shown(|| {
        with(|s| s.amb_seen = true);
        ensure_timer();
    });
    v.on_set_side(|side| {
        crate::prefs::set("blackbird-np-side", side.as_str());
        let ui = app().ui();
        ui.global::<Viz>().set_side(side.clone());
        if side == "lyrics" {
            lyrics_load(false);
        }
        lyrics_timer();
    });
    v.on_opened(|open| {
        if open {
            let p = serde_json::to_value(app().core().player_view()).unwrap_or(Value::Null);
            with(|s| s.song_id.clear());
            song_changed(&p);
            with(|s| s.idle_frames = 0);
            if app().ui().global::<Viz>().get_side() == "lyrics" {
                lyrics_load(false);
            }
        } else {
            let ui = app().ui();
            ui.global::<Viz>().set_idle(false);
        }
        apply_accent();
        window_fullscreen();
        ensure_timer();
        lyrics_timer();
    });
    v.on_ly_seek(|i| {
        let (t, off) = with(|s| (s.ly.as_ref().and_then(|l| l.pointer(&format!("/lines/{i}/t")).and_then(Value::as_f64)), s.ly_offset));
        if let Some(t) = t {
            cmd::seek(app().core(), (t - off).max(0.0));
        }
    });
    v.on_ly_nudge(|d| {
        let (id, off) = with(|s| {
            s.ly_offset = ((s.ly_offset + d as f64) * 100.0).round() / 100.0;
            (s.song_id.clone(), s.ly_offset)
        });
        let mut all = offsets();
        if off.abs() > 0.001 {
            all.insert(id, off);
        } else {
            all.remove(&id);
        }
        crate::prefs::set_json("blackbird-lyric-offsets", &serde_json::to_value(all).unwrap_or(Value::Null));
        show_offset();
    });
    v.on_ly_reset_offset(|| {
        let off = with(|s| s.ly_offset);
        if off.abs() > 0.001 {
            app().ui().global::<Viz>().invoke_ly_nudge(-off as f32);
        }
    });
    v.on_ly_set_online(|on| {
        crate::prefs::set("blackbird-lyrics-online", if on { "on" } else { "off" });
        app().ui().global::<Viz>().set_ly_online(on);
        lyrics_load(true);
    });
    v.on_ly_reload(|| lyrics_load(true));
}

// ---------------- the visualiser on TVs ----------------

/// The TV's visualiser settings: the full-screen visualiser's, taken on the UI thread (where
/// they live) and refreshed twice a second while casting.
static CAST_CFG: std::sync::Mutex<Option<viz::Cfg>> = std::sync::Mutex::new(None);

fn publish_cast_cfg() {
    let ui = app().ui();
    let bg = rgb(ui.global::<Theme>().get_bg());
    let (ca, cb) = colors();
    let c = with(|s| s.cfg.clone());
    let classic = viz::is_classic(&c.style);
    let cfg = viz::Cfg {
        style: c.style.clone(),
        rainbow: c.palette == "rainbow",
        ca,
        cb,
        bg,
        bands: (if classic { c.bands } else { (c.bands as f32 * 1.5).round() as u32 }) as usize,
        sensitivity: c.sensitivity,
        smoothing: c.smoothing,
        peaks: c.peaks,
        glow: c.glow,
        lamp: viz::LAMPS.iter().find(|l| l.0 == c.lamp).map(|l| (viz::hex(l.1), viz::hex(l.2))),
        vu: vu_look(&c, ca),
        inner: 0.16,
        anchor: None,
        fade_top: false,
        opacity: 1.0,
        // Stretched a little onto the 1280 × 720 picture: the encoder runs alongside.
        budget: 0.5e6,
    };
    *CAST_CFG.lock().unwrap() = Some(cfg);
}

fn to_pixmap(b: SharedPixelBuffer<Rgba8Pixel>) -> Option<tiny_skia::Pixmap> {
    if b.width() <= 1 {
        return None;
    }
    tiny_skia::Pixmap::from_vec(b.as_bytes().to_vec(), tiny_skia::IntSize::from_wh(b.width(), b.height())?)
}

/// Draws the visualiser into the cast video's frames (on the cast thread).
struct CastPainter {
    viz: viz::Viz,
    main: Option<tiny_skia::Pixmap>,
    glow: Option<tiny_skia::Pixmap>,
    lava: Option<viz::LavaBg>,
    asked: Option<Instant>,
    start: Instant,
}

impl blackbird_core::castvideo::Painter for CastPainter {
    fn paint(&mut self, rgba: &mut [u8], w: u32, h: u32, s: &blackbird_core::castvideo::Sound) -> bool {
        use tiny_skia::{FilterQuality, GradientStop, LinearGradient, Paint, PixmapPaint, Point, RadialGradient, Rect, SpreadMode, Transform};
        if self.asked.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
            self.asked = Some(Instant::now());
            let _ = slint::invoke_from_event_loop(publish_cast_cfg);
        }
        let Some(cfg) = CAST_CFG.lock().unwrap().clone() else { return false };
        let wave = scope(s.samples);
        let inp = viz::Input { spec: s.spec, wave: &wave, levels: s.levels, live: s.live, now: self.start.elapsed().as_secs_f32(), dt: s.dt };
        let f = self.viz.frame(&cfg, &inp, w, h, 1.0);
        // As on screen: a frame that drew replaces the last (and its glow); None keeps it.
        if f.main.is_some() || f.lava.is_some() {
            self.glow = f.glow.and_then(to_pixmap);
            self.lava = f.lava;
        }
        if let Some(m) = f.main {
            self.main = to_pixmap(m);
        }
        let Some(mut px) = tiny_skia::PixmapMut::from_bytes(rgba, w, h) else { return false };
        let (fw, fh) = (w as f32, h as f32);
        let c = |c: [f32; 3], a: f32| tiny_skia::Color::from_rgba8(c[0] as u8, c[1] as u8, c[2] as u8, (a * 255.0) as u8);
        if let Some(l) = &self.lava {
            let stops = vec![GradientStop::new(0.0, c(l.top, 1.0)), GradientStop::new(0.6, c(l.mid, 1.0)), GradientStop::new(1.0, c(l.bottom, 1.0))];
            if let (Some(g), Some(r)) = (LinearGradient::new(Point::from_xy(0.0, 0.0), Point::from_xy(0.0, fh), stops, SpreadMode::Pad, Transform::identity()), Rect::from_xywh(0.0, 0.0, fw, fh)) {
                px.fill_rect(r, &Paint { shader: g, ..Default::default() }, Transform::identity(), None);
            }
            let bulb = [l.bulb[0], l.bulb[1], l.bulb[2]];
            let rad = fh * (1.4 + self.viz.bass() * 0.4) / 2.0;
            let (cx, cy) = (fw / 2.0, fh * 1.05);
            if let (Some(g), Some(r)) = (
                RadialGradient::new(Point::from_xy(cx, cy), Point::from_xy(cx, cy), rad * 0.7, vec![GradientStop::new(0.0, c(bulb, l.bulb[3])), GradientStop::new(1.0, c(bulb, 0.0))], SpreadMode::Pad, Transform::identity()),
                Rect::from_xywh(0.0, 0.0, fw, fh),
            ) {
                px.fill_rect(r, &Paint { shader: g, ..Default::default() }, Transform::identity(), None);
            }
        }
        let mut layer = |p: &tiny_skia::Pixmap, opacity: f32| {
            let t = Transform::from_scale(fw / p.width() as f32, fh / p.height() as f32);
            px.draw_pixmap(0, 0, p.as_ref(), &PixmapPaint { opacity, quality: FilterQuality::Bilinear, ..Default::default() }, t, None);
        };
        if cfg.glow && self.lava.is_none() {
            if let Some(g) = &self.glow {
                layer(g, 0.9);
            }
        }
        if let Some(m) = &self.main {
            layer(m, 1.0);
        }
        true
    }
}

/// TVs can show the visualiser (Sharing → "On TVs: Visualiser").
fn install_cast_painter() {
    // The settings arrive with its first frame (taken on the UI thread).
    blackbird_core::castvideo::set_painter(|| Box::new(CastPainter { viz: viz::Viz::new(), main: None, glow: None, lava: None, asked: None, start: Instant::now() }));
}
