//! Appearance: palette presets or pywal, accent overrides, wallpaper, see-through, sizes.
//! Same colour maths as the old interface's theme.ts, so themes look the same. Settings are
//! saved in the config dir (theme.json); the Settings screen edits the `ThemeConfig` global
//! and calls `apply`.

use std::cell::RefCell;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use slint::{Color, ComponentHandle, Model};

use crate::ctx::Ctx;
use crate::{AppWindow, Theme, ThemeConfig};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ThemeSettings {
    pub source: String,
    pub preset: String,
    pub accent: Option<String>,
    pub accent2: Option<String>,
    pub wal_accent: i32,
    pub wal_accent2: i32,
    pub wallpaper: bool,
    pub wall_blur: f32,
    pub wall_dim: f32,
    pub panel_alpha: f32,
    pub see_through: bool,
    pub tint: f32,
    pub blur_strength: Option<u8>,
    pub gap: f32,
    pub radius: f32,
    pub font_scale: f32,
}

impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            source: "preset".into(),
            preset: "Midnight".into(),
            accent: None,
            accent2: None,
            wal_accent: 4,
            wal_accent2: -1,
            wallpaper: false,
            wall_blur: 24.0,
            wall_dim: 0.45,
            panel_alpha: 0.92,
            see_through: false,
            tint: 0.5,
            blur_strength: None,
            gap: 8.0,
            radius: 12.0,
            font_scale: 1.0,
        }
    }
}

type Rgb = [f32; 3];

struct Palette {
    bg: Rgb,
    panel: Rgb,
    text: Rgb,
    accent: Rgb,
    accent2: Rgb,
}

const PRESETS: [(&str, [&str; 5]); 6] = [
    ("Midnight", ["#0a0b0f", "#14161d", "#e4e5ee", "#7c5cff", "#00d1b2"]),
    ("Graphite", ["#0e0e0e", "#1a1a1a", "#ececec", "#ff7a45", "#4cc9f0"]),
    ("Nord", ["#242933", "#2e3440", "#eceff4", "#88c0d0", "#b48ead"]),
    ("Forest", ["#0b100e", "#141d18", "#e2ebe5", "#7bd389", "#f4a261"]),
    ("Rose", ["#120d10", "#1e161b", "#f1e6ec", "#ff5c8a", "#ffd166"]),
    ("Daylight", ["#dfe1e7", "#f7f7fa", "#1b1c22", "#5b4cff", "#e0457b"]),
];

pub fn parse(hex: &str) -> Option<Rgb> {
    let h = hex.trim().trim_start_matches('#');
    let h: String = if h.len() == 3 { h.chars().flat_map(|c| [c, c]).collect() } else { h.chars().take(6).collect() };
    if h.len() != 6 {
        return None;
    }
    let n = u32::from_str_radix(&h, 16).ok()?;
    Some([((n >> 16) & 255) as f32, ((n >> 8) & 255) as f32, (n & 255) as f32])
}

fn hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0].round().clamp(0.0, 255.0) as u8, c[1].round().clamp(0.0, 255.0) as u8, c[2].round().clamp(0.0, 255.0) as u8)
}

pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn lum(c: Rgb) -> f32 {
    let f = |v: f32| {
        let c = v / 255.0;
        if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2])
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn hsl(c: Rgb) -> (f32, f32, f32) {
    let (r, g, b) = (c[0] / 255.0, c[1] / 255.0, c[2] / 255.0);
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let l = (mx + mn) / 2.0;
    if mx == mn {
        return (0.0, 0.0, l);
    }
    let d = mx - mn;
    let s = if l > 0.5 { d / (2.0 - mx - mn) } else { d / (mx + mn) };
    let h = if mx == r { (g - b) / d + if g < b { 6.0 } else { 0.0 } } else if mx == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    (h * 60.0, s, l)
}

fn from_hsl(h: f32, s: f32, l: f32) -> Rgb {
    let f = |n: f32| {
        let k = (n + h / 30.0) % 12.0;
        let a = s * l.min(1.0 - l);
        (255.0 * (l - a * (-1f32).max((k - 3.0).min(9.0 - k).min(1.0)))).round()
    };
    [f(0.0), f(8.0), f(4.0)]
}

/// Raise lightness (keeping hue, boosting saturation) until readable on `panel`.
fn lift(c: Rgb, panel: Rgb) -> Rgb {
    let (h, s0, mut l) = hsl(c);
    let s = s0.max(0.55);
    let mut out = from_hsl(h, s, l);
    for _ in 0..20 {
        if contrast(out, panel) >= 3.2 {
            break;
        }
        l = (l + 0.04).min(0.85);
        out = from_hsl(h, s, l);
    }
    out
}

/// Second accent for pywal: the palette colour most distinct in hue from the first.
fn auto_second(accent: Rgb, colors: &[Rgb], bg: Rgb, fg: Rgb) -> Rgb {
    let (ha, _, _) = hsl(accent);
    let mut best = (mix(accent, fg, 0.6), -1.0f32);
    for &c in colors {
        let (h, s, _) = hsl(c);
        if s < 0.2 {
            continue; // greys make poor deck colours
        }
        let dh = (h - ha).abs().min(360.0 - (h - ha).abs());
        let score = dh * (0.4 + s);
        if score > best.1 {
            best = (lift(c, mix(bg, fg, 0.06)), score);
        }
    }
    if best.1 < 40.0 {
        // Nothing colourful enough: rotate the accent's hue instead.
        let (h, s, l) = hsl(accent);
        return from_hsl((h + 150.0) % 360.0, s.max(0.35), l);
    }
    best.0
}

fn legible(mut a: Rgb, panel: Rgb, text: Rgb) -> Rgb {
    for _ in 0..6 {
        if contrast(a, panel) >= 2.6 {
            break;
        }
        a = mix(a, text, 0.25);
    }
    a
}

struct Wal {
    bg: Rgb,
    fg: Rgb,
    colors: Vec<Rgb>, // color0..color15
    wallpaper: Option<String>,
    mtime: u64,
}

fn read_wal() -> Result<Wal, String> {
    let v = blackbird_core::commands::read_pywal()?;
    let get = |p: &str| v.pointer(p).and_then(|x| x.as_str()).and_then(parse);
    let colors: Vec<Rgb> = (0..16).map(|i| get(&format!("/colors/color{i}")).unwrap_or([128.0; 3])).collect();
    Ok(Wal {
        bg: get("/special/background").ok_or("pywal colours have no background")?,
        fg: get("/special/foreground").ok_or("pywal colours have no foreground")?,
        colors,
        wallpaper: v.get("wallpaper").and_then(|x| x.as_str()).map(str::to_string),
        mtime: v.get("mtime").and_then(|x| x.as_u64()).unwrap_or(0),
    })
}

fn palette(s: &ThemeSettings, wal: Option<&Wal>) -> Palette {
    let mut p = match (s.source.as_str(), wal) {
        ("pywal", Some(w)) => {
            let pick = |i: i32, dflt: usize| w.colors.get(if (0..16).contains(&i) { i as usize } else { dflt }).copied().unwrap_or(w.fg);
            let accent = pick(s.wal_accent, 4);
            Palette {
                bg: w.bg,
                panel: mix(w.bg, w.fg, 0.06),
                text: w.fg,
                accent,
                accent2: if s.wal_accent2 >= 0 { pick(s.wal_accent2, 12) } else { auto_second(accent, &w.colors, w.bg, w.fg) },
            }
        }
        _ => {
            let c = PRESETS.iter().find(|(n, _)| *n == s.preset).unwrap_or(&PRESETS[0]).1;
            let g = |i: usize| parse(c[i]).unwrap();
            Palette { bg: g(0), panel: g(1), text: g(2), accent: g(3), accent2: g(4) }
        }
    };
    if let Some(a) = s.accent.as_deref().and_then(parse) {
        p.accent = a;
    }
    if let Some(a) = s.accent2.as_deref().and_then(parse) {
        p.accent2 = a;
    }
    p.accent = legible(p.accent, p.panel, p.text);
    p.accent2 = legible(p.accent2, p.panel, p.text);
    p
}

fn col(c: Rgb) -> Color {
    Color::from_rgb_u8(c[0].round().clamp(0.0, 255.0) as u8, c[1].round().clamp(0.0, 255.0) as u8, c[2].round().clamp(0.0, 255.0) as u8)
}

fn cola(c: Rgb, a: f32) -> Color {
    col(c).with_alpha(a.clamp(0.0, 1.0))
}

fn on(c: Rgb) -> Color {
    if lum(c) > 0.45 { Color::from_rgb_u8(0x11, 0x11, 0x11) } else { Color::from_rgb_u8(255, 255, 255) }
}

struct State {
    settings: ThemeSettings,
    wal: Option<Wal>,
    wallpaper_for: Option<(String, u32, u32)>,
    accent_override: Option<(Rgb, Rgb)>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn path() -> std::path::PathBuf {
    blackbird_core::config::config_dir().join("theme.json")
}

fn apply(ui: &AppWindow) {
    STATE.with(|st| {
        let mut st = st.borrow_mut();
        let Some(st) = st.as_mut() else { return };
        let s = st.settings.clone();
        let cfg = ui.global::<ThemeConfig>();
        if s.source == "pywal" {
            match read_wal() {
                Ok(w) => {
                    st.wal = Some(w);
                    cfg.set_wal_error("".into());
                }
                Err(e) => cfg.set_wal_error(e.into()),
            }
        }
        let p = palette(&s, if s.source == "pywal" { st.wal.as_ref() } else { None });
        let see = s.see_through && !cfg!(target_os = "macos");
        let wall = !see && s.wallpaper && s.source == "pywal" && st.wal.as_ref().is_some_and(|w| w.wallpaper.is_some());
        let alpha = if wall || see { s.panel_alpha } else { 1.0 };
        let light = lum(p.bg) > 0.4;
        let (mut accent, mut accent2, mut panel) = (p.accent, p.accent2, p.panel);
        if let Some((a, b)) = st.accent_override {
            accent = legible(a, p.panel, p.text);
            accent2 = legible(b, p.panel, p.text);
            panel = mix(p.panel, accent, if light { 0.08 } else { 0.12 });
        }
        let t = ui.global::<Theme>();
        t.set_light(light);
        t.set_bg(col(p.bg));
        t.set_window_bg(if see { Color::from_argb_u8(0, 0, 0, 0) } else { col(p.bg) });
        t.set_shell_tint(if see { cola(p.bg, s.tint) } else { Color::from_argb_u8(0, 0, 0, 0) });
        t.set_panel(cola(panel, alpha));
        t.set_panel_solid(col(panel));
        t.set_panel_2(col(mix(panel, p.text, if light { 0.06 } else { 0.05 })));
        t.set_panel_3(col(mix(panel, p.text, if light { 0.12 } else { 0.1 })));
        t.set_glass_2(if wall || see { cola(p.text, if light { 0.07 } else { 0.055 }) } else { col(mix(panel, p.text, if light { 0.06 } else { 0.05 })) });
        t.set_glass_3(if wall || see { cola(p.text, if light { 0.13 } else { 0.1 }) } else { col(mix(panel, p.text, if light { 0.12 } else { 0.1 })) });
        t.set_border(if st.accent_override.is_some() { cola(accent, if light { 0.2 } else { 0.16 }) } else { cola(p.text, if light { 0.12 } else { 0.08 }) });
        t.set_text(col(p.text));
        t.set_text_dim(col(mix(p.text, p.panel, 0.42)));
        t.set_text_faint(col(mix(p.text, p.panel, 0.62)));
        t.set_accent(col(accent));
        t.set_accent_soft(cola(accent, 0.16));
        t.set_accent_text(on(accent));
        t.set_accent2(col(accent2));
        t.set_accent2_soft(cola(accent2, 0.16));
        t.set_accent2_text(on(accent2));
        let (ok, warn, danger) = if light { ("#1f9d3a", "#b86e00", "#d02f2f") } else { ("#6bdc6b", "#ffb020", "#ff6b6b") };
        t.set_ok(col(parse(ok).unwrap()));
        t.set_warn(col(parse(warn).unwrap()));
        t.set_danger(col(parse(danger).unwrap()));
        t.set_panel_alpha(alpha);
        t.set_gap(s.gap);
        t.set_radius(s.radius);
        t.set_radius_sm((s.radius * 0.55).round().max(3.0));
        t.set_font_scale(s.font_scale);
        t.set_wallpaper_dim(s.wall_dim);
        // Wallpaper: blurred once here (a blur per frame would cost a lot), at window size.
        if wall {
            let w = st.wal.as_ref().unwrap();
            let key = (w.wallpaper.clone().unwrap_or_default(), (s.wall_blur * 10.0) as u32, w.mtime as u32);
            if st.wallpaper_for.as_ref() != Some(&key) {
                st.wallpaper_for = Some(key);
                let blur = s.wall_blur;
                let size = ui.window().size();
                let weak = ui.as_weak();
                std::thread::spawn(move || {
                    let Ok(bytes) = blackbird_core::commands::pywal_wallpaper() else { return };
                    let Ok(img) = image::load_from_memory(&bytes) else { return };
                    // Blur a small copy (the blur hides the lost detail) and let it scale up.
                    let target = (size.width.max(640) / 4).max(320);
                    let small = img.resize(target, target * size.height.max(1) / size.width.max(1), image::imageops::FilterType::Triangle);
                    let sigma = (blur / 4.0).max(0.5);
                    let blurred = image::imageops::blur(&small.to_rgba8(), sigma);
                    let (bw, bh) = blurred.dimensions();
                    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(blurred.as_raw(), bw, bh);
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            let t = ui.global::<Theme>();
                            t.set_wallpaper(slint::Image::from_rgba8(buf));
                            t.set_has_wallpaper(true);
                        }
                    });
                });
            }
        } else {
            st.wallpaper_for = None;
            t.set_has_wallpaper(false);
            t.set_wallpaper(slint::Image::default());
        }
    });
}

fn to_ui(ui: &AppWindow, s: &ThemeSettings) {
    let c = ui.global::<ThemeConfig>();
    c.set_source(s.source.clone().into());
    c.set_preset(s.preset.clone().into());
    c.set_accent(s.accent.clone().unwrap_or_default().into());
    c.set_accent2(s.accent2.clone().unwrap_or_default().into());
    c.set_wal_accent(s.wal_accent);
    c.set_wal_accent2(s.wal_accent2);
    c.set_wallpaper(s.wallpaper);
    c.set_wall_blur(s.wall_blur);
    c.set_wall_dim(s.wall_dim);
    c.set_panel_alpha(s.panel_alpha);
    c.set_see_through(s.see_through);
    c.set_tint(s.tint);
    c.set_blur_strength(s.blur_strength.unwrap_or(0) as i32);
    c.set_gap(s.gap);
    c.set_radius(s.radius);
    c.set_font_scale(s.font_scale);
    c.set_see_through_supported(!cfg!(target_os = "macos"));
}

fn from_ui(ui: &AppWindow) -> ThemeSettings {
    let c = ui.global::<ThemeConfig>();
    let opt = |s: slint::SharedString| if s.trim().is_empty() || parse(&s).is_none() { None } else { Some(s.to_string()) };
    ThemeSettings {
        source: c.get_source().into(),
        preset: c.get_preset().into(),
        accent: opt(c.get_accent()),
        accent2: opt(c.get_accent2()),
        wal_accent: c.get_wal_accent(),
        wal_accent2: c.get_wal_accent2(),
        wallpaper: c.get_wallpaper(),
        wall_blur: c.get_wall_blur(),
        wall_dim: c.get_wall_dim(),
        panel_alpha: c.get_panel_alpha(),
        see_through: c.get_see_through(),
        tint: c.get_tint(),
        blur_strength: match c.get_blur_strength() {
            n @ 1..=5 => Some(n as u8),
            _ => None,
        },
        gap: c.get_gap().clamp(0.0, 24.0),
        radius: c.get_radius().clamp(0.0, 24.0),
        font_scale: c.get_font_scale().clamp(0.8, 1.4),
    }
}

/// Accents taken from elsewhere (the full-screen player's visualiser colours); None puts the
/// theme back.
#[allow(dead_code)]
pub fn set_accent_override(ui: &AppWindow, pair: Option<(&str, &str)>) {
    STATE.with(|st| {
        if let Some(st) = st.borrow_mut().as_mut() {
            st.accent_override = pair.and_then(|(a, b)| Some((parse(a)?, parse(b)?)));
        }
    });
    apply(ui);
}

/// Hex of the current accents, e.g. for drawing code that needs plain colours.
#[allow(dead_code)]
pub fn accents(ui: &AppWindow) -> (String, String) {
    let t = ui.global::<Theme>();
    let h = |c: Color| format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue());
    (h(t.get_accent()), h(t.get_accent2()))
}

pub fn install(ui: &AppWindow, _ctx: &Arc<Ctx>) {
    // First run: the old interface's theme ("blackbird-theme" in its storage, {"state": {...}}).
    let settings: ThemeSettings = blackbird_core::config::load(&path())
        .or_else(|| crate::prefs::get_json("blackbird-theme").and_then(|v| serde_json::from_value(v["state"].clone()).ok()))
        .unwrap_or_default();
    to_ui(ui, &settings);
    let last_see = settings.see_through;
    STATE.with(|st| *st.borrow_mut() = Some(State { settings, wal: None, wallpaper_for: None, accent_override: None }));
    apply(ui);
    let _ = last_see;
    let cfg = ui.global::<ThemeConfig>();
    {
        let weak = ui.as_weak();
        cfg.on_apply(move || {
            let Some(ui) = weak.upgrade() else { return };
            let new = from_ui(&ui);
            let (old_see, old_blur) = STATE.with(|st| {
                let mut st = st.borrow_mut();
                let st = st.as_mut().unwrap();
                let old = (st.settings.see_through, st.settings.blur_strength);
                st.settings = new.clone();
                old
            });
            let _ = blackbird_core::config::save(&path(), &new);
            apply(&ui);
            // niri: blur behind the see-through window.
            if old_see != new.see_through || old_blur != new.blur_strength {
                let mode = if new.see_through { "windows" } else { "off" };
                let note = blackbird_core::appearance::set_niri_blur(mode.into(), new.blur_strength).unwrap_or_else(|e| e);
                ui.global::<ThemeConfig>().set_niri_note(note.into());
            }
        });
    }
    {
        let weak = ui.as_weak();
        cfg.on_reset(move || {
            let Some(ui) = weak.upgrade() else { return };
            to_ui(&ui, &ThemeSettings::default());
            ui.global::<ThemeConfig>().invoke_apply();
        });
    }
    // Follow `wal` being re-run (a wallpaper switcher): check its file now and then.
    let weak = ui.as_weak();
    let timer = Box::leak(Box::new(slint::Timer::default()));
    timer.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(4), move || {
        let Some(ui) = weak.upgrade() else { return };
        let changed = STATE.with(|st| {
            let st = st.borrow();
            let Some(st) = st.as_ref() else { return false };
            if st.settings.source != "pywal" {
                return false;
            }
            let now = blackbird_core::commands::read_pywal().ok().and_then(|v| v.get("mtime").and_then(|m| m.as_u64()));
            now.is_some() && now != st.wal.as_ref().map(|w| w.mtime)
        });
        if changed {
            apply(&ui);
        }
    });
    let _ = ui.global::<ThemeConfig>().get_presets().row_count();
    let _ = hex([0.0; 3]);
}
