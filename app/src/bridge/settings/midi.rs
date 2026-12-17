//! Controllers (MIDI) card: devices, presets and MIDI Learn (views/Midi.tsx).

use std::sync::Arc;

use serde_json::Value;
use slint::ComponentHandle;

use blackbird_core::commands as cmd;

use super::util::{js, model, s};
use crate::bridge::shell::{app, toast};
use crate::ctx::Ctx;
use crate::{AppWindow, Midi, MidiDevice, MidiRow, Nav};

/// "client:Device Name 128:0" (ALSA) -> "Device Name".
fn pretty(n: &str) -> String {
    let t = n.split_once(':').map(|(_, r)| r).unwrap_or(n);
    let t = t.trim();
    // Drop a trailing "128:0".
    let t = match t.rsplit_once(' ') {
        Some((head, tail)) if tail.split(':').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) => head,
        _ => t,
    };
    if t.trim().is_empty() { n.to_string() } else { t.trim().to_string() }
}

fn refresh() {
    let a = app();
    let st = js(&cmd::midi_status(a.core()));
    let ui = a.ui();
    let g = ui.global::<Midi>();
    let devices: Vec<MidiDevice> = st
        .get("devices")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|d| {
            let name = d.get(0).and_then(Value::as_str).unwrap_or("");
            MidiDevice { name: pretty(name).into(), preset: d.get(1).and_then(Value::as_str).unwrap_or("").into(), full: name.into() }
        })
        .collect();
    g.set_devices(model(devices));
    let bindings = st.get("bindings").and_then(Value::as_object).cloned().unwrap_or_default();
    let learning = st.get("learning").and_then(Value::as_array).map(|l| (l.first().and_then(Value::as_str).unwrap_or("").to_string(), l.get(1).and_then(Value::as_u64).unwrap_or(0)));
    let row = |action: &str, label: &str, deck: u64| {
        let bound = bindings.iter().find(|(_, b)| b.get("action").and_then(Value::as_str) == Some(action) && b.get("deck").and_then(Value::as_u64).unwrap_or(0) == deck);
        let (key, abs, invert) = match bound {
            Some((k, b)) => (k.clone(), s(b, "mode") == "abs" || b.get("mode").is_none(), b.get("invert").and_then(Value::as_bool).unwrap_or(false)),
            None => (String::new(), false, false),
        };
        MidiRow {
            action: action.into(),
            label: label.into(),
            deck: deck as i32,
            key: key.into(),
            learning: learning.as_ref().is_some_and(|(a, d)| a == action && *d == deck),
            abs,
            invert,
        }
    };
    let actions: Vec<(String, String, bool)> = st
        .get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|a| (a.get(0).and_then(Value::as_str).unwrap_or("").to_string(), a.get(1).and_then(Value::as_str).unwrap_or("").to_string(), a.get(2).and_then(Value::as_bool).unwrap_or(false)))
        .collect();
    g.set_deck_a(model(actions.iter().filter(|a| a.2).map(|a| row(&a.0, &a.1, 0)).collect()));
    g.set_deck_b(model(actions.iter().filter(|a| a.2).map(|a| row(&a.0, &a.1, 1)).collect()));
    g.set_global_rows(model(actions.iter().filter(|a| !a.2).map(|a| row(&a.0, &a.1, 0)).collect()));
}

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    refresh();
    ctx.hub.on("midi-devices", |_| refresh());
    ctx.hub.on("midi-learned", |v| {
        refresh();
        toast(format!("Learned {} → {}", s(v, "action"), s(v, "key")));
    });
    let g = ui.global::<Midi>();
    g.on_learn(|action, deck| {
        let a = app();
        cmd::midi_learn(a.core(), if action.is_empty() { None } else { Some(action.to_string()) }, deck.clamp(0, 1) as u8);
        refresh();
        // Leaving Settings cancels learning (as closing the old page did).
        if !action.is_empty() {
            watch_leave();
        }
    });
    g.on_clear(|action, deck| {
        cmd::midi_clear(app().core(), action.to_string(), deck.clamp(0, 1) as u8);
        refresh();
    });
    g.on_invert(|key, on| {
        cmd::midi_invert(app().core(), key.to_string(), on);
        refresh();
    });
}

/// While learning, stop if you leave the Settings page.
fn watch_leave() {
    super::util::poll("midi-learn", 500, || {
        let a = app();
        let learning = a.core().midi.lock().learning.is_some();
        let here = a.ui().global::<Nav>().get_route() == "settings";
        if learning && !here {
            cmd::midi_learn(a.core(), None, 0);
            refresh();
        }
        learning && here
    });
}
