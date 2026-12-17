//! USB DAC EQ (views/DacEq.tsx): the hardware parametric EQ of WalkPlay USB DACs. Edits play on
//! the DAC as you make them (one write at a time, always the newest); Save stores them in its
//! flash.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use slint::ComponentHandle;

use blackbird_core::peq::{self, Band, Profile};

use super::util::{js, model, s, strs};
use crate::bridge::shell::{app, confirm, prompt_text, spawn, toast};
use crate::ctx::Ctx;
use crate::{AppWindow, Dac, DacBand, Nav};

const MIN_G: f64 = -10.0;
const MAX_G: f64 = 10.0;
const MIN_Q: f64 = 0.1;
const MAX_Q: f64 = 10.0;
const MIN_F: f64 = 20.0;
const MAX_F: f64 = 20000.0;
const STOCK_F: [f64; 10] = [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
const KINDS: [&str; 3] = ["PK", "LS", "HS"];
const PRESETS_KEY: &str = "blackbird-dac-presets";
const RANGE: f64 = 12.0;

#[derive(Default)]
struct St {
    status: Value,
    device: usize,
    profile: Option<Profile>,
    stored: Option<Profile>,
    extras: Value,
    busy: bool,
    // Live writes.
    inflight: bool,
    pending: Option<Profile>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static DEBOUNCE: slint::Timer = slint::Timer::default();
}

fn g<R>(f: impl FnOnce(&Dac) -> R) -> R {
    let ui = app().ui();
    let d = ui.global::<Dac>();
    f(&d)
}

fn peq_h() -> Arc<peq::Peq> {
    app().ctx.peq.clone()
}

fn dev_id() -> Option<String> {
    ST.with(|s| {
        let s = s.borrow();
        s.status.get("devices").and_then(Value::as_array).and_then(|d| d.get(s.device).or_else(|| d.first())).map(|d| s_(d, "id"))
    })
}

fn s_(v: &Value, k: &str) -> String {
    s(v, k)
}

fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    v.max(lo).min(hi)
}

// ---------------------------------------------------------------- response maths

/// Magnitude (dB) of one RBJ biquad at f, drawn at 48 kHz.
fn band_db(b: &Band, f: f64) -> f64 {
    let fs = 48000.0;
    let gain = b.gain as f64;
    if gain.abs() < 0.01 {
        return 0.0;
    }
    let a = 10f64.powf(gain / 40.0);
    let w0 = 2.0 * PI * (b.freq as f64).min(fs * 0.49) / fs;
    let (sn, c) = (w0.sin(), w0.cos());
    let q = (b.q as f64).max(0.01);
    let (b0, b1, b2, a0, a1, a2);
    if b.kind == "PK" {
        let al = sn / (2.0 * q);
        (b0, b1, b2, a0, a1, a2) = (1.0 + al * a, -2.0 * c, 1.0 - al * a, 1.0 + al / a, -2.0 * c, 1.0 - al / a);
    } else {
        let al = sn / 2.0 * ((a + 1.0 / a) * (1.0 / q - 1.0) + 2.0).max(0.0).sqrt();
        let k = 2.0 * a.sqrt() * al;
        if b.kind == "LS" {
            (b0, b1, b2) = (a * (a + 1.0 - (a - 1.0) * c + k), 2.0 * a * (a - 1.0 - (a + 1.0) * c), a * (a + 1.0 - (a - 1.0) * c - k));
            (a0, a1, a2) = (a + 1.0 + (a - 1.0) * c + k, -2.0 * (a - 1.0 + (a + 1.0) * c), a + 1.0 + (a - 1.0) * c - k);
        } else {
            (b0, b1, b2) = (a * (a + 1.0 + (a - 1.0) * c + k), -2.0 * a * (a - 1.0 + (a + 1.0) * c), a * (a + 1.0 + (a - 1.0) * c - k));
            (a0, a1, a2) = (a + 1.0 - (a - 1.0) * c + k, 2.0 * (a - 1.0 - (a + 1.0) * c), a + 1.0 - (a - 1.0) * c - k);
        }
    }
    let w = 2.0 * PI * f / fs;
    let (cw, c2, sw, s2) = (w.cos(), (2.0 * w).cos(), w.sin(), (2.0 * w).sin());
    let (nr, ni) = (b0 + b1 * cw + b2 * c2, -(b1 * sw + b2 * s2));
    let (dr, di) = (a0 + a1 * cw + a2 * c2, -(a1 * sw + a2 * s2));
    10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10()
}

fn grid() -> Vec<f64> {
    (0..240).map(|i| MIN_F * (MAX_F / MIN_F).powf(i as f64 / 239.0)).collect()
}

fn curve(p: &Profile) -> Vec<f64> {
    grid().into_iter().map(|f| p.bands.iter().map(|b| band_db(b, f)).sum()).collect()
}

fn peak_boost(p: &Profile) -> f64 {
    curve(p).into_iter().fold(0.0, f64::max)
}

fn fx(f: f64) -> f64 {
    (f / MIN_F).ln() / (MAX_F / MIN_F).ln()
}

fn gy(g: f64) -> f64 {
    0.5 - g / RANGE * 0.5
}

fn path(ys: &[f64]) -> String {
    let grid = grid();
    let mut out = String::with_capacity(ys.len() * 14);
    for (i, g) in ys.iter().enumerate() {
        let x = fx(grid[i]) * 1000.0;
        let y = gy(clamp(*g, -RANGE - 2.0, RANGE + 2.0)) * 240.0;
        out.push_str(&format!("{}{x:.1} {y:.1} ", if i == 0 { "M" } else { "L" }));
    }
    out
}

fn flat(n: usize) -> Profile {
    Profile { preamp: 0.0, bands: (0..n).map(|i| Band { kind: "PK".into(), freq: STOCK_F.get(i).copied().unwrap_or(1000.0) as f32, gain: 0.0, q: 0.75 }).collect() }
}

fn fit_bands(x: &Profile, n: usize) -> Profile {
    let mut bands: Vec<Band> = x.bands.iter().take(n).cloned().collect();
    while bands.len() < n {
        bands.push(Band { kind: "PK".into(), freq: STOCK_F.get(bands.len()).copied().unwrap_or(1000.0) as f32, gain: 0.0, q: 0.75 });
    }
    Profile { preamp: x.preamp, bands }
}

/// AutoEQ / Equalizer APO "ParametricEQ.txt".
fn parse_text(txt: &str, n: usize) -> Result<(Profile, Vec<String>), String> {
    let mut notes = Vec::new();
    let mut preamp = 0.0;
    let mut found: Vec<Band> = Vec::new();
    for line in txt.lines() {
        let l = line.trim();
        let lower = l.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("preamp") {
            if let Some(v) = rest.trim_start_matches([':', ' ']).split_whitespace().next().and_then(|x| x.parse::<f64>().ok()) {
                preamp = v;
            }
            continue;
        }
        if !lower.starts_with("filter") {
            continue;
        }
        let Some((_, body)) = l.split_once(':') else { continue };
        let toks: Vec<&str> = body.split_whitespace().collect();
        if toks.first().map(|t| t.eq_ignore_ascii_case("off")).unwrap_or(true) {
            continue;
        }
        let t = toks.get(1).map(|t| t.to_ascii_uppercase()).unwrap_or_default();
        let kind = match t.as_str() {
            "PK" | "PEQ" | "PEAK" => "PK",
            x if x.starts_with("LS") => "LS",
            x if x.starts_with("HS") => "HS",
            _ => {
                notes.push(format!("Skipped a {t} filter (the DAC can do peaks and shelves)"));
                continue;
            }
        };
        let after = |key: &str| -> Option<f64> {
            let i = toks.iter().position(|x| x.eq_ignore_ascii_case(key))?;
            toks.get(i + 1)?.parse().ok()
        };
        let Some(fc) = after("Fc") else { continue };
        found.push(Band { kind: kind.into(), freq: fc as f32, gain: after("Gain").unwrap_or(0.0) as f32, q: after("Q").unwrap_or(0.71) as f32 });
    }
    if found.is_empty() {
        return Err("No filters found. Paste an AutoEQ / Equalizer APO parametric EQ (lines like “Filter 1: ON PK Fc 105 Hz Gain -2.0 dB Q 0.70”).".into());
    }
    let mut bands = found;
    if bands.len() > n {
        notes.push(format!("The DAC has {n} bands; kept the {n} strongest of {} filters", bands.len()));
        bands.sort_by(|a, b| b.gain.abs().partial_cmp(&a.gain.abs()).unwrap_or(std::cmp::Ordering::Equal));
        bands.truncate(n);
        bands.sort_by(|a, b| a.freq.partial_cmp(&b.freq).unwrap_or(std::cmp::Ordering::Equal));
    }
    if bands.iter().any(|b| (b.gain as f64) < MIN_G || (b.gain as f64) > MAX_G) {
        notes.push(format!("Gains limited to ±{MAX_G} dB"));
    }
    let mut bands: Vec<Band> = bands
        .into_iter()
        .map(|b| Band { kind: b.kind, freq: clamp(b.freq as f64, MIN_F, MAX_F).round() as f32, gain: clamp(b.gain as f64, MIN_G, MAX_G) as f32, q: clamp(b.q as f64, MIN_Q, MAX_Q) as f32 })
        .collect();
    let mut free: Vec<f64> = STOCK_F.iter().copied().filter(|f| !bands.iter().any(|b| b.freq as f64 == *f)).collect();
    while bands.len() < n {
        let f = if free.is_empty() { 1000.0 } else { free.remove(0) };
        bands.push(Band { kind: "PK".into(), freq: f as f32, gain: 0.0, q: 0.75 });
    }
    bands.sort_by(|a, b| a.freq.partial_cmp(&b.freq).unwrap_or(std::cmp::Ordering::Equal));
    Ok((Profile { preamp: preamp.floor().clamp(-30.0, 0.0) as f32, bands }, notes))
}

fn to_text(p: &Profile) -> String {
    let mut lines = vec![format!("Preamp: {:.1} dB", p.preamp)];
    for (i, b) in p.bands.iter().enumerate() {
        let k = if b.kind == "PK" { "PK".to_string() } else { format!("{}C", b.kind) };
        lines.push(format!("Filter {}: ON {k} Fc {} Hz Gain {:.1} dB Q {:.2}", i + 1, b.freq.round(), b.gain, b.q));
    }
    lines.join("\n") + "\n"
}

/// Blackbird's own 10-band EQ, as the DAC's bands (same shapes the software EQ uses).
fn from_app(gains: &[f32], preamp: f32, auto_headroom: bool, n: usize) -> Profile {
    let f = [32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
    let mut bands: Vec<Band> = f
        .iter()
        .enumerate()
        .map(|(i, &fr)| Band {
            kind: if i == 0 { "LS" } else if i == 9 { "HS" } else { "PK" }.into(),
            freq: if i == 0 { 48.0 } else if i == 9 { 11200.0 } else { fr },
            gain: clamp(gains.get(i).copied().unwrap_or(0.0) as f64, MIN_G, MAX_G) as f32,
            q: if i == 0 || i == 9 { 0.71 } else { 1.41 },
        })
        .take(n)
        .collect();
    while bands.len() < n {
        bands.push(Band { kind: "PK".into(), freq: 1000.0, gain: 0.0, q: 0.75 });
    }
    let head = if auto_headroom { gains.iter().copied().fold(0.0f32, f32::max) } else { 0.0 };
    Profile { preamp: (preamp - head).floor().min(0.0), bands }
}

fn load_presets() -> BTreeMap<String, Profile> {
    crate::prefs::get_json(PRESETS_KEY).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

fn save_presets(p: &BTreeMap<String, Profile>) {
    crate::prefs::set_json(PRESETS_KEY, &js(p));
    show_presets();
}

fn show_presets() {
    let names: Vec<String> = load_presets().keys().cloned().collect();
    let mut a = vec!["My presets…".to_string()];
    a.extend(names.iter().cloned());
    let mut d = vec!["Delete…".to_string()];
    d.extend(names);
    g(|m| {
        m.set_presets(strs(&a));
        m.set_presets_del(strs(&d));
    });
}

// ---------------------------------------------------------------- showing

fn show_status() {
    let (st, dev) = ST.with(|s| (s.borrow().status.clone(), s.borrow().device));
    let devices: Vec<Value> = st.get("devices").and_then(Value::as_array).cloned().unwrap_or_default();
    let d = devices.get(dev).or(devices.first()).cloned();
    g(|m| {
        m.set_loaded(true);
        m.set_devices(strs(&devices.iter().map(|d| s_(d, "name")).collect::<Vec<_>>()));
        m.set_device(dev.min(devices.len().saturating_sub(1)) as i32);
        m.set_has_device(d.is_some());
        m.set_can_grant(st.get("can_grant").and_then(Value::as_bool).unwrap_or(false));
        let rule = s_(&st, "rule");
        let cmdline = format!(
            "printf '%s' '{}' | sudo tee {} >/dev/null && sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=hidraw --action=change",
            rule.replace('\'', "'\\''"),
            s_(&st, "rule_path")
        );
        m.set_grant_cmd(cmdline.into());
        if let Some(d) = &d {
            m.set_access(d.get("access").and_then(Value::as_bool).unwrap_or(false));
            m.set_name(s_(d, "name").into());
        }
    });
}

fn show_profile() {
    let (p, stored, busy, extras, st, dev) = ST.with(|s| {
        let s = s.borrow();
        (s.profile.clone(), s.stored.clone(), s.busy, s.extras.clone(), s.status.clone(), s.device)
    });
    let Some(p) = p else {
        g(|m| m.set_ready(false));
        return;
    };
    let hover = g(|m| m.get_hover());
    let boost = peak_boost(&p);
    let headroom = p.preamp as f64 + boost;
    let total = curve(&p);
    let with_pre: Vec<f64> = total.iter().map(|x| x + p.preamp as f64).collect();
    let one = if hover >= 0 { p.bands.get(hover as usize).map(|b| grid().into_iter().map(|f| band_db(b, f)).collect::<Vec<_>>()) } else { None };
    let dirty = stored.as_ref() != Some(&p);
    let d = st.get("devices").and_then(Value::as_array).and_then(|a| a.get(dev).or(a.first())).cloned().unwrap_or(Value::Null);
    let n = p.bands.len();
    let mut info = format!("{n} bands");
    if let Some(fw) = extras.get("firmware").and_then(Value::as_str) {
        info.push_str(&format!(" · firmware {fw}"));
    }
    if !d.get("tested").and_then(Value::as_bool).unwrap_or(true) {
        info.push_str(" · untested model");
    }
    let bands: Vec<DacBand> = p
        .bands
        .iter()
        .map(|b| {
            let kind = KINDS.iter().position(|k| *k == b.kind).unwrap_or(0) as i32;
            let name = ["Peak", "Low shelf", "High shelf"][kind as usize];
            DacBand {
                kind,
                freq: b.freq.round(),
                gain: (b.gain * 100.0).round() / 100.0,
                q: (b.q * 100.0).round() / 100.0,
                x: fx(b.freq as f64) as f32,
                y: gy(b.gain as f64) as f32,
                idle: b.gain.abs() < 0.05,
                tip: format!("{name} {} Hz, {}{:.1} dB, Q {:.2}", b.freq.round(), if b.gain > 0.0 { "+" } else { "" }, b.gain, b.q).into(),
            }
        })
        .collect();
    g(|m| {
        m.set_ready(true);
        m.set_info(info.into());
        m.set_dirty(dirty);
        m.set_busy(busy);
        m.set_state_text(if busy { "Working…" } else if dirty { "Playing now, not saved" } else { "Saved on the DAC" }.into());
        m.set_preamp(p.preamp);
        m.set_bands(model(bands));
        m.set_curve(path(&total).into());
        m.set_curve_pre(path(&with_pre).into());
        m.set_curve_one(one.map(|o| path(&o)).unwrap_or_default().into());
        m.set_clip_warn(headroom > 0.5);
        m.set_boost_text(
            if headroom > 0.5 {
                format!("Boosts reach +{boost:.1} dB: loud songs can clip. Lower the preamp to {} dB.", -(boost - 0.05).ceil())
            } else {
                format!("Peak boost {boost:.1} dB")
            }
            .into(),
        );
        m.set_as_text(to_text(&p).into());
        let eq = app().core().player.lock().settings.eq.clone();
        m.set_can_copy_app(eq.gains.iter().any(|g| g.abs() > 0.01) || eq.enabled);
        m.set_has_gain(extras.get("high_gain").is_some_and(|x| !x.is_null()));
        m.set_high_gain(extras.get("high_gain").and_then(Value::as_bool).unwrap_or(false));
        m.set_has_filter(extras.get("dac_filter").is_some_and(|x| !x.is_null()));
        m.set_filter((extras.get("dac_filter").and_then(Value::as_u64).unwrap_or(1).max(1) - 1) as i32);
    });
}

// ---------------------------------------------------------------- talking to the DAC

fn refresh_status(read: bool) {
    let p = peq_h();
    // Cheap (the watcher keeps the list current): read it here.
    let st = js(&p.status());
    {
        let same = ST.with(|s| {
            let mut s = s.borrow_mut();
            let old_id = s.status.get("devices").and_then(Value::as_array).and_then(|d| d.get(s.device)).map(|d| s_(d, "id"));
            s.status = st;
            let new_id = s.status.get("devices").and_then(Value::as_array).and_then(|d| d.get(s.device)).map(|d| s_(d, "id"));
            if new_id.is_none() {
                s.device = 0;
            }
            old_id == new_id && s.profile.is_some()
        });
        show_status();
        let access = g(|m| m.get_access() && m.get_has_device());
        if access && (read || !same) {
            load();
        } else if !g(|m| m.get_has_device()) {
            ST.with(|s| {
                let mut s = s.borrow_mut();
                s.profile = None;
                s.stored = None;
            });
            show_profile();
        }
    }
}

fn load() {
    let Some(id) = dev_id() else { return };
    ST.with(|s| s.borrow_mut().busy = true);
    g(|m| {
        m.set_status("Reading the DAC…".into());
        m.set_busy(true);
        m.set_error("".into());
        m.set_ready(false);
    });
    let p = peq_h();
    let id2 = id.clone();
    spawn(async move { peq::peq_read(&p, id2).await }, move |r| {
        ST.with(|s| s.borrow_mut().busy = false);
        g(|m| m.set_busy(false));
        match r {
            Ok(prof) => {
                ST.with(|s| {
                    let mut s = s.borrow_mut();
                    s.profile = Some(prof.clone());
                    s.stored = Some(prof);
                });
                show_profile();
                let p = peq_h();
                spawn(async move { peq::peq_extras(&p, id).await }, |r| {
                    if let Ok(x) = r {
                        ST.with(|s| s.borrow_mut().extras = js(&x));
                        show_profile();
                    }
                });
            }
            Err(e) => g(|m| {
                m.set_status(format!("Couldn't read the EQ: {e}").into());
                m.set_error(e.into());
            }),
        }
    });
}

/// An edit: show it, and play it on the DAC a moment later (not saved to flash).
fn edit(f: impl FnOnce(&mut Profile)) {
    let next = ST.with(|s| {
        let mut s = s.borrow_mut();
        let p = s.profile.as_mut()?;
        f(p);
        let n = p.clone();
        s.pending = Some(n.clone());
        Some(n)
    });
    if next.is_none() {
        return;
    }
    show_profile();
    DEBOUNCE.with(|t| t.start(slint::TimerMode::SingleShot, Duration::from_millis(120), pump));
}

fn pump() {
    let Some(id) = dev_id() else { return };
    let next = ST.with(|s| {
        let mut s = s.borrow_mut();
        if s.inflight {
            return None;
        }
        let n = s.pending.take()?;
        s.inflight = true;
        Some(n)
    });
    let Some(next) = next else { return };
    let p = peq_h();
    spawn(async move { peq::peq_write(&p, id, next, false).await }, |r| {
        ST.with(|s| s.borrow_mut().inflight = false);
        match r {
            Ok(_) => g(|m| m.set_error("".into())),
            Err(e) => g(|m| m.set_error(e.into())),
        }
        pump();
    });
}

fn save() {
    let Some(id) = dev_id() else { return };
    let Some(p) = ST.with(|s| s.borrow().profile.clone()) else { return };
    DEBOUNCE.with(|t| t.stop());
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.pending = None;
        s.busy = true;
    });
    show_profile();
    let name = g(|m| m.get_name().to_string());
    let ph = peq_h();
    // Wait for a live write still going, then store.
    let go = move || {
        spawn(async move { peq::peq_write(&ph, id, p, true).await }, move |r| {
            ST.with(|s| s.borrow_mut().busy = false);
            match r {
                Ok(prof) => {
                    ST.with(|s| {
                        let mut s = s.borrow_mut();
                        s.profile = Some(prof.clone());
                        s.stored = Some(prof);
                    });
                    g(|m| m.set_error("".into()));
                    toast(format!("Saved to the {name}"));
                }
                Err(e) => g(|m| m.set_error(e.into())),
            }
            show_profile();
        });
    };
    super::util::poll("dac-save", 30, {
        let mut go = Some(go);
        move || {
            if ST.with(|s| s.borrow().inflight) {
                return true;
            }
            if let Some(f) = go.take() {
                f();
            }
            false
        }
    });
}

fn band_count() -> usize {
    ST.with(|s| s.borrow().profile.as_ref().map(|p| p.bands.len()).unwrap_or(10)).max(1)
}

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    show_presets();
    ctx.hub.on("peq-devices", |v| {
        ST.with(|s| s.borrow_mut().status = v.clone());
        if app().ui().global::<Nav>().get_route() == "dac" {
            refresh_status(false);
        }
    });
    let d = ui.global::<Dac>();
    d.on_shown(|| {
        refresh_status(ST.with(|s| s.borrow().profile.is_none()))
    });
    d.on_pick_device(|i| {
        ST.with(|s| {
            let mut s = s.borrow_mut();
            s.device = i.max(0) as usize;
            s.profile = None;
            s.extras = Value::Null;
        });
        show_status();
        load();
    });
    d.on_grant(|| {
        g(|m| m.set_granting(true));
        let p = peq_h();
        spawn(async move { peq::peq_grant_access(&p).await }, |r| {
            g(|m| m.set_granting(false));
            match r {
                Ok(st) => {
                    let st = js(&st);
                    let still = st.get("devices").and_then(Value::as_array).is_some_and(|d| d.iter().any(|d| !d.get("access").and_then(Value::as_bool).unwrap_or(false)));
                    ST.with(|s| s.borrow_mut().status = st);
                    show_status();
                    if still {
                        toast("Rule installed. Unplug the DAC and plug it back in if it still isn't available.");
                    } else {
                        load();
                    }
                }
                Err(e) if e == "cancelled" => {}
                Err(e) => toast(e),
            }
        });
    });
    d.on_copy_command(|| toast("Copied"));
    d.on_reload(load);
    d.on_save(save);
    d.on_set_preamp(|v| edit(|p| p.preamp = (v as f64).round().clamp(-30.0, 0.0) as f32));
    d.on_auto_preamp(|| edit(|p| p.preamp = -(peak_boost(p) - 0.05).ceil().max(0.0) as f32));
    d.on_set_kind(|i, k| edit(|p| {
        if let Some(b) = p.bands.get_mut(i as usize) {
            b.kind = KINDS[k.clamp(0, 2) as usize].into();
        }
    }));
    d.on_set_freq(|i, v| edit(|p| {
        if let Some(b) = p.bands.get_mut(i as usize) {
            b.freq = clamp(v as f64, MIN_F, MAX_F).round() as f32;
        }
    }));
    d.on_set_gain(|i, v| edit(|p| {
        if let Some(b) = p.bands.get_mut(i as usize) {
            b.gain = clamp(v as f64, MIN_G, MAX_G) as f32;
        }
    }));
    d.on_set_q(|i, v| edit(|p| {
        if let Some(b) = p.bands.get_mut(i as usize) {
            b.q = clamp(v as f64, MIN_Q, MAX_Q) as f32;
        }
    }));
    d.on_drag(|i, x, y| edit(|p| {
        if let Some(b) = p.bands.get_mut(i as usize) {
            b.freq = (MIN_F * (MAX_F / MIN_F).powf(clamp(x as f64, 0.0, 1.0))).round() as f32;
            let gain = (0.5 - y as f64) / 0.5 * RANGE;
            b.gain = ((clamp(gain, MIN_G, MAX_G) * 10.0).round() / 10.0) as f32;
        }
    }));
    d.on_wheel(|i, wider| edit(|p| {
        if let Some(b) = p.bands.get_mut(i as usize) {
            let q = b.q as f64 * if wider { 1.0 / 1.1 } else { 1.1 };
            b.q = ((clamp(q, MIN_Q, MAX_Q) * 100.0).round() / 100.0) as f32;
        }
    }));
    d.on_flat(|| {
        let n = band_count();
        edit(|p| *p = flat(n));
    });
    d.on_copy_app_eq(|| {
        let n = band_count();
        let eq = app().core().player.lock().settings.eq.clone();
        edit(|p| *p = from_app(&eq.gains, eq.preamp, eq.auto_headroom, n));
        toast("Copied Blackbird's EQ to the DAC: switch the software EQ off so it isn't applied twice");
    });
    d.on_copy_text(|| toast("Copied as Equalizer APO / AutoEQ text"));
    d.on_load_preset(|i| {
        let presets = load_presets();
        if let Some(x) = presets.values().nth(i.max(0) as usize).cloned() {
            let n = band_count();
            edit(|p| *p = fit_bands(&x, n));
        }
    });
    d.on_save_preset(|| {
        prompt_text("Save this EQ as", "", "Save", |name| {
            let Some(name) = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) else { return };
            if let Some(p) = ST.with(|s| s.borrow().profile.clone()) {
                let mut all = load_presets();
                all.insert(name.clone(), p);
                save_presets(&all);
                toast(format!("Saved the preset “{name}”"));
            }
        });
    });
    d.on_delete_preset(|i| {
        let all = load_presets();
        let Some(name) = all.keys().nth(i.max(0) as usize).cloned() else { return };
        confirm(&format!("Delete the preset “{name}”?"), "Delete", move || {
            let mut all = load_presets();
            all.remove(&name);
            save_presets(&all);
        });
    });
    d.on_do_import(|txt| {
        let n = band_count();
        match parse_text(&txt, n) {
            Ok((prof, notes)) => {
                if !notes.is_empty() {
                    toast(notes.join(". "));
                }
                edit(|p| *p = prof);
                g(|m| {
                    m.set_importing(false);
                    m.set_import_error("".into());
                    m.set_import_text("".into());
                });
            }
            Err(e) => g(|m| m.set_import_error(e.into())),
        }
    });
    d.on_open_file(|| {
        super::util::pick_text_file("Open a parametric EQ", |t| {
            if let Some(t) = t {
                g(|m| m.set_import_text(t.as_str().into()));
                g(|m| m.invoke_do_import(t.into()));
            }
        });
    });
    d.on_set_high_gain(|on| {
        let Some(id) = dev_id() else { return };
        let p = peq_h();
        spawn(async move { peq::peq_set_high_gain(&p, id, on).await }, move |r| match r {
            Ok(()) => {
                ST.with(|s| {
                    if let Some(o) = s.borrow_mut().extras.as_object_mut() {
                        o.insert("high_gain".into(), Value::Bool(on));
                    }
                });
                show_profile();
            }
            Err(e) => toast(e),
        });
    });
    d.on_set_filter(|i| {
        let Some(id) = dev_id() else { return };
        let v = (i.clamp(0, 4) + 1) as u8;
        let p = peq_h();
        spawn(async move { peq::peq_set_dac_filter(&p, id, v).await }, move |r| match r {
            Ok(()) => {
                ST.with(|s| {
                    if let Some(o) = s.borrow_mut().extras.as_object_mut() {
                        o.insert("dac_filter".into(), Value::from(v));
                    }
                });
                show_profile();
            }
            Err(e) => toast(e),
        });
    });
    d.on_hovered(show_profile);
}
