//! MIDI controller support: hot-plugged inputs, built-in presets for popular
//! beginner controllers, and MIDI Learn for everything else.
//!
//! Messages are keyed as "<status hex>:<number hex>" with note-off folded into
//! note-on (velocity 0), e.g. "90:0b" = channel 1 note 0x0B.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use crate::host::Emitter;

use crate::config;
use crate::player::Core;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Absolute 0..127 (faders, knobs).
    #[default]
    Abs,
    /// Relative, 64 = no movement (Pioneer jogs).
    Rel64,
    /// Relative two's complement, 1 = +1, 127 = -1 (Hercules jogs).
    Rel2c,
    /// Note on/off.
    Button,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Binding {
    pub action: String,
    #[serde(default)]
    pub deck: u8,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub invert: bool,
}

/// Actions the UI can offer for learning: (id, label, per-deck?).
pub const ACTIONS: &[(&str, &str, bool)] = &[
    ("play", "Play / pause", true),
    ("cue", "Cue", true),
    ("sync", "Sync", true),
    ("pfl", "Headphone cue", true),
    ("tempo", "Tempo fader", true),
    ("volume", "Channel fader", true),
    ("gain", "Gain / trim", true),
    ("eq_high", "EQ high", true),
    ("eq_mid", "EQ mid", true),
    ("eq_low", "EQ low", true),
    ("filter", "Filter", true),
    ("echo", "Echo amount", true),
    ("reverb", "Reverb amount", true),
    ("jog_scratch", "Jog wheel (top, scratch)", true),
    ("jog_bend", "Jog wheel (side, pitch bend)", true),
    ("jog_touch", "Jog wheel touch", true),
    ("hotcue1", "Hot cue 1", true),
    ("hotcue2", "Hot cue 2", true),
    ("hotcue3", "Hot cue 3", true),
    ("hotcue4", "Hot cue 4", true),
    ("hotcue5", "Hot cue 5", true),
    ("hotcue6", "Hot cue 6", true),
    ("hotcue7", "Hot cue 7", true),
    ("hotcue8", "Hot cue 8", true),
    ("loop4", "4-beat loop", true),
    ("loop8", "8-beat loop", true),
    ("loop_halve", "Loop ½", true),
    ("loop_double", "Loop ×2", true),
    ("loop_in", "Loop in", true),
    ("loop_out", "Loop out", true),
    ("loop_exit", "Loop exit / reloop", true),
    ("reset", "Reset effects and loops", true),
    ("mix_to", "Mix into this deck", true),
    ("crossfader", "Crossfader", false),
    ("master", "Master volume", false),
    ("record", "Record mix", false),
    ("sampler1", "Sampler pad 1", false),
    ("sampler2", "Sampler pad 2", false),
    ("sampler3", "Sampler pad 3", false),
    ("sampler4", "Sampler pad 4", false),
    ("sampler5", "Sampler pad 5", false),
    ("sampler6", "Sampler pad 6", false),
    ("sampler7", "Sampler pad 7", false),
    ("sampler8", "Sampler pad 8", false),
];

fn key(status: u8, num: u8) -> String {
    format!("{status:02x}:{num:02x}")
}

fn b(action: &str, deck: u8, mode: Mode) -> Binding {
    Binding { action: action.into(), deck, mode, invert: false }
}

/// Pioneer DDJ-FLX4 (codes from Mixxx's published mapping).
fn preset_flx4() -> HashMap<String, Binding> {
    let mut m = HashMap::new();
    for d in 0..2u8 {
        let note = 0x90 + d;
        let cc = 0xB0 + d;
        for (n, a) in [(0x0B, "play"), (0x0C, "cue"), (0x58, "sync"), (0x54, "pfl"), (0x10, "loop_in"), (0x11, "loop_out"), (0x4D, "loop_exit")] {
            m.insert(key(note, n), b(a, d, Mode::Button));
        }
        m.insert(key(note, 0x36), b("jog_touch", d, Mode::Button));
        m.insert(key(cc, 0x22), b("jog_scratch", d, Mode::Rel64));
        m.insert(key(cc, 0x21), b("jog_bend", d, Mode::Rel64));
        m.insert(key(cc, 0x23), b("jog_bend", d, Mode::Rel64));
        for (n, a) in [(0x13, "volume"), (0x04, "gain"), (0x07, "eq_high"), (0x0B, "eq_mid"), (0x0F, "eq_low"), (0x00, "tempo")] {
            m.insert(key(cc, n), b(a, d, Mode::Abs));
        }
        m.insert(key(0xB6, 0x17 + d), b("filter", d, Mode::Abs));
        let pads = if d == 0 { 0x97 } else { 0x99 };
        for i in 0..8u8 {
            m.insert(key(pads, i), b(&format!("hotcue{}", i + 1), d, Mode::Button));
            m.insert(key(pads, 0x30 + i), b(&format!("sampler{}", i + 1), 0, Mode::Button));
        }
    }
    m.insert(key(0xB6, 0x1F), b("crossfader", 0, Mode::Abs));
    m
}

/// Hercules DJControl Inpulse 200 (codes from Mixxx's published mapping).
fn preset_inpulse200() -> HashMap<String, Binding> {
    let mut m = HashMap::new();
    for d in 0..2u8 {
        let note = 0x91 + d;
        let cc = 0xB1 + d;
        for (n, a) in [(0x07, "play"), (0x06, "cue"), (0x05, "sync"), (0x0C, "pfl"), (0x09, "loop4"), (0x0A, "loop_exit"), (0x08, "jog_touch")] {
            m.insert(key(note, n), b(a, d, Mode::Button));
        }
        m.insert(key(0x94 + d, 0x09), b("loop_halve", d, Mode::Button));
        m.insert(key(0x94 + d, 0x0A), b("loop_double", d, Mode::Button));
        for (n, a) in [(0x00, "volume"), (0x02, "eq_low"), (0x04, "eq_high"), (0x05, "gain"), (0x01, "filter"), (0x08, "tempo")] {
            m.insert(key(cc, n), b(a, d, Mode::Abs));
        }
        m.insert(key(cc, 0x0A), b("jog_scratch", d, Mode::Rel2c));
        m.insert(key(cc, 0x09), b("jog_bend", d, Mode::Rel2c));
        let pads = 0x96 + d;
        for i in 0..4u8 {
            m.insert(key(pads, i), b(&format!("hotcue{}", i + 1), d, Mode::Button));
            m.insert(key(pads, 0x30 + i), b(&format!("sampler{}", i + 1 + 4 * d), 0, Mode::Button));
        }
    }
    m.insert(key(0xB0, 0x00), b("crossfader", 0, Mode::Abs));
    m
}

pub fn preset_for(port: &str) -> Option<(&'static str, HashMap<String, Binding>)> {
    let p = port.to_lowercase();
    if p.contains("flx4") {
        Some(("Pioneer DDJ-FLX4", preset_flx4()))
    } else if p.contains("inpulse 200") || p.contains("inpulse200") {
        Some(("Hercules DJControl Inpulse 200", preset_inpulse200()))
    } else {
        None
    }
}

/// Ticks per jog revolution (scratch resolution).
fn ticks_per_rev(mode: Mode) -> f64 {
    match mode {
        Mode::Rel2c => 248.0,
        _ => 720.0,
    }
}

#[derive(Default)]
pub struct MidiState {
    /// User bindings (learned), layered over the device preset.
    pub user: HashMap<String, Binding>,
    pub learning: Option<(String, u8)>,
    pub devices: Vec<(String, Option<&'static str>)>,
    touched: [bool; 2],
    bend_until: [Option<Instant>; 2],
    last_activity: Option<Instant>,
}

pub type Shared = Arc<Mutex<MidiState>>;

pub fn new_state() -> Shared {
    Arc::new(Mutex::new(MidiState { user: load_user(), ..Default::default() }))
}

pub fn load_user() -> HashMap<String, Binding> {
    config::load(&config::config_dir().join("midi.json")).unwrap_or_default()
}

pub fn save_user(m: &HashMap<String, Binding>) {
    let _ = config::save(&config::config_dir().join("midi.json"), m);
}

/// Background thread: keep every MIDI input connected (hot-plug aware).
pub fn spawn(core: Arc<Core>, state: Shared) {
    std::thread::Builder::new()
        .name("midi".into())
        .spawn(move || {
            let mut conns: HashMap<String, midir::MidiInputConnection<()>> = HashMap::new();
            let mut last_scan = Instant::now() - Duration::from_secs(10);
            loop {
                if last_scan.elapsed() >= Duration::from_secs(2) {
                    last_scan = Instant::now();
                    scan(&core, &state, &mut conns);
                }
                // Release pitch bends that have stopped turning.
                {
                    let mut st = state.lock();
                    for d in 0..2 {
                        if st.bend_until[d].is_some_and(|t| Instant::now() > t) {
                            st.bend_until[d] = None;
                            core.engine.lock().set_param(d, "nudge", 0.0);
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(60));
            }
        })
        .expect("spawn midi thread");
}

fn scan(core: &Arc<Core>, state: &Shared, conns: &mut HashMap<String, midir::MidiInputConnection<()>>) {
    let Ok(probe) = midir::MidiInput::new("Blackbird probe") else { return };
    let names: Vec<(String, midir::MidiInputPort)> = probe
        .ports()
        .into_iter()
        .filter_map(|p| probe.port_name(&p).ok().map(|n| (n, p)))
        .filter(|(n, _)| !n.to_lowercase().contains("through") && !n.starts_with("Blackbird"))
        .collect();
    // Drop unplugged devices.
    conns.retain(|n, _| names.iter().any(|(m, _)| m == n));
    for (name, port) in names {
        if conns.contains_key(&name) {
            continue;
        }
        let Ok(input) = midir::MidiInput::new("Blackbird") else { continue };
        let preset = preset_for(&name);
        let preset_map = preset.as_ref().map(|p| p.1.clone()).unwrap_or_default();
        let (c, st) = (core.clone(), state.clone());
        match input.connect(&port, "blackbird-in", move |_t, msg, _| handle(&c, &st, &preset_map, msg), ()) {
            Ok(conn) => {
                let label = preset.as_ref().map(|p| p.0.to_string()).unwrap_or_else(|| name.clone());
                eprintln!("MIDI connected: {name} -> {label}");
                let _ = core.app.emit("toast", format!("Controller connected: {label}"));
                conns.insert(name, conn);
            }
            Err(e) => eprintln!("MIDI connect failed for {name}: {e}"),
        }
    }
    let list: Vec<(String, Option<&'static str>)> = conns.keys().map(|n| (n.clone(), preset_for(n).map(|p| p.0))).collect();
    let mut st = state.lock();
    if st.devices != list {
        st.devices = list;
        drop(st);
        let _ = core.app.emit("midi-devices", ());
    }
}

fn handle(core: &Arc<Core>, state: &Shared, preset: &HashMap<String, Binding>, msg: &[u8]) {
    #[cfg(debug_assertions)]
    eprintln!("[midi] in {:02x?}", msg);
    if msg.len() < 3 {
        return;
    }
    let (mut status, num, val) = (msg[0], msg[1], msg[2]);
    if status & 0xF0 == 0x80 {
        status = 0x90 | (status & 0x0F); // note-off == note-on velocity 0
    }
    let kind = status & 0xF0;
    if kind != 0x90 && kind != 0xB0 {
        return;
    }
    let k = key(status, num);
    let value = if msg[0] & 0xF0 == 0x80 { 0 } else { val };

    // MIDI Learn: bind the next control that moves.
    {
        let mut st = state.lock();
        st.last_activity = Some(Instant::now());
        if let Some((action, deck)) = st.learning.clone() {
            if kind == 0x90 && value == 0 {
                return; // wait for the press, not the release
            }
            let mode = if kind == 0x90 {
                Mode::Button
            } else if action.starts_with("jog_scratch") || action.starts_with("jog_bend") {
                if (56..=72).contains(&value) { Mode::Rel64 } else { Mode::Rel2c }
            } else {
                Mode::Abs
            };
            st.user.retain(|_, b| !(b.action == action && b.deck == deck));
            st.user.insert(k.clone(), Binding { action: action.clone(), deck, mode, invert: false });
            st.learning = None;
            save_user(&st.user);
            let _ = core.app.emit("midi-learned", serde_json::json!({ "key": k, "action": action, "deck": deck }));
            return;
        }
    }
    let binding = state.lock().user.get(&k).cloned().or_else(|| preset.get(&k).cloned());
    let Some(bnd) = binding else { return };
    dispatch(core, state, &bnd, value);
}

fn knob_gain(v: f64) -> f64 {
    // Centre = unity, up = +6 dB, down = -30 dB then a full kill at the bottom.
    if v >= 0.5 {
        10f64.powf(((v - 0.5) * 2.0 * 6.0) / 20.0)
    } else if v <= 0.02 {
        0.0
    } else {
        10f64.powf(((0.5 - v) * 2.0 * -30.0) / 20.0)
    }
}

fn rel(mode: Mode, v: u8) -> f64 {
    match mode {
        Mode::Rel64 => v as f64 - 64.0,
        Mode::Rel2c => {
            if v >= 64 {
                v as f64 - 128.0
            } else {
                v as f64
            }
        }
        _ => 0.0,
    }
}

fn dispatch(core: &Arc<Core>, state: &Shared, b: &Binding, value: u8) {
    let d = (b.deck as usize).min(1);
    let press = value > 0;
    let mut v = value as f64 / 127.0;
    if b.invert {
        v = 1.0 - v;
    }
    let a = b.action.as_str();
    // Buttons act on press only (except touch).
    // (Sampler pads hear the release too, for hold-mode pads.)
    if b.mode == Mode::Button && !press && a != "jog_touch" && !a.starts_with("sampler") {
        return;
    }
    match a {
        "play" => core.engine.lock().toggle(d),
        "cue" => core.engine.lock().cue(d),
        "sync" => {
            core.engine.lock().sync(d);
        }
        "pfl" => {
            let mut e = core.engine.lock();
            let on = !e.decks[d].pfl;
            e.decks[d].pfl = on;
        }
        "tempo" => {
            // Centre detent: 7-bit faders can't land exactly on 0.5.
            let c = v * 2.0 - 1.0;
            let c = if c.abs() < 0.012 { 0.0 } else { c };
            core.engine.lock().set_param(d, "tempo", 1.0 + c * 0.08)
        }
        "volume" => core.engine.lock().set_param(d, "volume", v),
        "gain" => core.engine.lock().set_param(d, "gain", knob_gain(v)),
        "eq_high" => core.engine.lock().set_param(d, "high", knob_gain(v)),
        "eq_mid" => core.engine.lock().set_param(d, "mid", knob_gain(v)),
        "eq_low" => core.engine.lock().set_param(d, "low", knob_gain(v)),
        "filter" => {
            let f = (v - 0.5) * 2.0;
            core.engine.lock().set_param(d, "filter", if f.abs() < 0.04 { 0.0 } else { f });
        }
        "echo" => core.engine.lock().set_param(d, "echo", v),
        "reverb" => core.engine.lock().set_param(d, "reverb", v),
        "crossfader" => core.engine.lock().set_crossfader((v * 2.0 - 1.0) as f32),
        "master" => core.set_volume(v as f32),
        "jog_touch" => {
            let mut st = state.lock();
            st.touched[d] = press;
            drop(st);
            let mut e = core.engine.lock();
            if press {
                e.scratch_start(d);
            } else {
                e.scratch_end(d, 0.0);
            }
        }
        "jog_scratch" | "jog_bend" => {
            let ticks = rel(b.mode, value);
            let touched = state.lock().touched[d];
            if a == "jog_scratch" && touched {
                let secs = ticks / ticks_per_rev(b.mode) * 1.8;
                core.engine.lock().scratch_move(d, secs);
            } else {
                // Pitch bend while the side of the wheel turns; released by the MIDI thread.
                let nudge = (ticks * 0.004).clamp(-0.12, 0.12);
                core.engine.lock().set_param(d, "nudge", nudge);
                state.lock().bend_until[d] = Some(Instant::now() + Duration::from_millis(90));
            }
        }
        "loop4" => core.engine.lock().loop_beats(d, 4.0),
        "loop8" => core.engine.lock().loop_beats(d, 8.0),
        "loop_halve" => core.engine.lock().loop_scale(d, 0.5),
        "loop_double" => core.engine.lock().loop_scale(d, 2.0),
        "loop_in" | "loop_out" => core.engine.lock().loop_mark(d),
        "reset" => core.engine.lock().reset_fx(d),
        "loop_exit" => {
            let mut e = core.engine.lock();
            if e.decks[d].loop_.is_some() {
                e.loop_exit(d);
            } else {
                e.loop_beats(d, 4.0);
            }
        }
        "mix_to" => {
            let _ = core.mix_to(d, 16.0, crate::audio::engine::MixStyle::BassSwap);
        }
        "record" => core.toggle_recording(),
        a if a.starts_with("hotcue") => {
            if let Ok(n) = a[6..].parse::<usize>() {
                core.hotcue(d, n.saturating_sub(1), "press");
            }
        }
        a if a.starts_with("sampler") => {
            if let Ok(n) = a[7..].parse::<usize>() {
                if press {
                    core.sampler_pad(n.saturating_sub(1));
                } else {
                    core.sampler_release(n.saturating_sub(1));
                }
            }
        }
        _ => {}
    }
}
