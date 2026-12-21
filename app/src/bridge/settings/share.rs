//! Share the party (a page for guests on the same Wi-Fi) and Cast to a speaker
//! (components/Share.tsx).

use std::cell::RefCell;
use std::sync::Arc;

use slint::{ComponentHandle, Rgba8Pixel, SharedPixelBuffer};

use blackbird_core::commands as cmd;
use serde_json::{json, Value};

use super::util::{b, f, js, model, s as sv, strs};
use crate::bridge::shell::{app, later, spawn};
use crate::ctx::Ctx;
use crate::{AppWindow, CastDev, Nav, Share, Ui};

thread_local! {
    static QR_FOR: RefCell<String> = const { RefCell::new(String::new()) };
}

fn g<R>(f: impl FnOnce(&Share) -> R) -> R {
    let ui = app().ui();
    let s = ui.global::<Share>();
    f(&s)
}

/// A QR code as a picture (black modules on white, a pixel each; drawn pixelated).
fn qr_image(text: &str) -> Option<slint::Image> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let w = code.width();
    let colors = code.to_colors();
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w as u32, w as u32);
    for (px, c) in buf.make_mut_slice().iter_mut().zip(colors) {
        let v = if c == qrcode::Color::Dark { 0 } else { 255 };
        *px = Rgba8Pixel { r: v, g: v, b: v, a: 255 };
    }
    Some(slint::Image::from_rgba8(buf))
}

fn show(st: &Value) {
    let url = sv(st, "url");
    let fw = sv(st, "firewall");
    let net = Some(sv(st, "subnet")).filter(|x| !x.is_empty()).unwrap_or_else(|| "192.168.0.0/24".into());
    let on = b(st, "on");
    let clients: Vec<String> = st.get("clients").and_then(Value::as_array).into_iter().flatten().filter_map(|c| c.as_str().map(String::from)).collect();
    let fw_cmd = if fw == "ufw" {
        format!("sudo ufw allow from {net} to any port 7311:7313 proto tcp && sudo ufw allow from {net} to any port 5353 proto udp")
    } else {
        "sudo firewall-cmd --permanent --add-port=7311-7313/tcp --add-service=mdns && sudo firewall-cmd --reload".to_string()
    };
    let new_qr = QR_FOR.with(|q| {
        let mut q = q.borrow_mut();
        if *q != url {
            *q = url.clone();
            true
        } else {
            false
        }
    });
    let ui = app().ui();
    ui.global::<crate::Player>().set_sharing(on);
    g(|s| {
        s.set_on(on);
        s.set_url(url.as_str().into());
        if new_qr {
            if let Some(img) = qr_image(&url) {
                s.set_qr(img);
            }
        }
        s.set_q_queue(st.pointer("/perms/queue").and_then(Value::as_bool).unwrap_or(true));
        s.set_q_playback(st.pointer("/perms/playback").and_then(Value::as_bool).unwrap_or(true));
        s.set_q_mix(st.pointer("/perms/mix").and_then(Value::as_bool).unwrap_or(true));
        s.set_clients(strs(&clients));
        s.set_listeners(st.get("listeners").and_then(Value::as_u64).unwrap_or(0) as i32);
        s.set_firewall(fw.as_str().into());
        s.set_firewall_cmd(fw_cmd.into());
    });
}

fn poll_share() {
    let core = app().core().clone();
    crate::bridge::shell::blocking(move || js(&cmd::share_status(&core)), |st| show(&st));
}

// ---------------------------------------------------------------- cast

fn cast_status() -> Value {
    js(&cmd::cast_status(app().core()))
}

fn cast_show(st: &Value) {
    let (want_video, smooth, cast_viz) = {
        let a = app();
        let p = a.core().player.lock();
        (p.settings.cast_video, p.settings.cast_smooth, p.settings.cast_viz)
    };
    let state = sv(st, "state");
    let dev = st.get("device").filter(|d| !d.is_null()).cloned();
    let via_ma = dev.as_ref().is_some_and(|d| sv(d, "id").starts_with("ma:"));
    let lag = st.get("lag").and_then(Value::as_f64);
    let drift = st.get("drift").and_then(Value::as_f64);
    let video = b(st, "video");
    let status = match state.as_str() {
        "connecting" => {
            if via_ma {
                "Starting on Music Assistant…".to_string()
            } else if want_video && dev.as_ref().is_some_and(|d| b(d, "video")) {
                "Starting video…".into()
            } else {
                "Connecting…".into()
            }
        }
        _ if via_ma && lag.is_none() => "Playing via Music Assistant".into(),
        _ if video => "Playing video".into(),
        _ => match lag {
            Some(l) => format!("Playing {l:.1} s behind"),
            None => "Playing".into(),
        },
    };
    let d = drift.unwrap_or(0.0);
    let level = if d > 4.0 { "bad" } else if d > 2.0 { "mid" } else { "ok" };
    let tip = match (lag, drift) {
        (Some(l), Some(d)) if d > 0.5 => format!("It started {:.1} s behind (its own buffer) and has slipped another {d:.1} s", l - d),
        (Some(_), _) => "The speaker's own buffer".into(),
        _ => String::new(),
    };
    let note = sv(st, "note");
    g(|s| {
        s.set_state(state.as_str().into());
        s.set_active_name(dev.as_ref().map(|d| sv(d, "name")).unwrap_or_default().into());
        s.set_active_status(status.into());
        s.set_lag_level(level.into());
        s.set_lag_tip(tip.into());
        if state == "playing" || state == "connecting" {
            s.set_volume(f(st, "volume") as f32);
        }
        s.set_mute_local(crate::prefs::get_or("blackbird-cast-mute", "on") != "off");
        s.set_smooth(smooth);
        s.set_video(want_video);
        s.set_cast_viz(cast_viz);
        s.set_note(if note.is_empty() { String::new() } else if video { note } else { format!("Sound only: {note}") }.into());
        s.set_last_error(if state == "error" { sv(st, "error") } else { String::new() }.into());
    });
}

fn search() {
    g(|s| {
        s.set_searching(true);
        s.set_cast_error("".into());
    });
    let core = app().core().clone();
    spawn(async move { cmd::cast_discover(&core).await.map(|l| l.iter().map(js).collect::<Vec<Value>>()) }, |r| {
        let active = cast_status().get("device").filter(|d| !d.is_null()).map(|d| sv(d, "id"));
        g(|s| {
            s.set_searching(false);
            s.set_searched(true);
            match r {
                Ok(list) => s.set_devices(model(
                    list.into_iter()
                        .filter(|d| Some(sv(d, "id")) != active)
                        .map(|d| {
                            let mut detail = String::new();
                            let m = sv(&d, "model");
                            if !m.is_empty() {
                                detail.push_str(&format!("· {m}"));
                            }
                            if b(&d, "video") {
                                detail.push_str(" · TV");
                            }
                            CastDev { id: sv(&d, "id").into(), name: sv(&d, "name").into(), detail: detail.trim().into() }
                        })
                        .collect(),
                )),
                Err(e) => s.set_cast_error(e.into()),
            }
        });
    });
    spawn(async move { js(&cmd::ma_status(false).await) }, |st| {
        g(|s| s.set_ma(if !b(&st, "connected") { "setup".to_string() } else { sv(&st, "error") }.into()));
    });
}

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    let s = ui.global::<Share>();
    s.on_opened(|open| {
        if open {
            poll_share();
            super::util::poll("share", 2000, || {
                let ui = app().ui();
                if !ui.global::<Ui>().get_share_open() {
                    return false;
                }
                poll_share();
                true
            });
        } else {
            super::util::stop_poll("share");
        }
    });
    s.on_start(|| {
        let core = app().core().clone();
        crate::bridge::shell::blocking(move || cmd::share_start(&core).map(|x| js(&x)), |r| match r {
            Ok(st) => {
                g(|s| s.set_error("".into()));
                show(&st);
            }
            Err(e) => g(|s| s.set_error(e.into())),
        });
    });
    s.on_stop(|| {
        let core = app().core().clone();
        crate::bridge::shell::blocking(
            move || {
                cmd::share_stop(&core);
                js(&cmd::share_status(&core))
            },
            |st| show(&st),
        );
    });
    s.on_set_perm(|k, v| {
        let a = app();
        let ui = a.ui();
        let sh = ui.global::<Share>();
        let (mut q, mut pb, mut mx) = (sh.get_q_queue(), sh.get_q_playback(), sh.get_q_mix());
        match k.as_str() {
            "queue" => q = v,
            "playback" => pb = v,
            _ => mx = v,
        }
        sh.set_q_queue(q);
        sh.set_q_playback(pb);
        sh.set_q_mix(mx);
        if let Ok(p) = serde_json::from_value(json!({ "queue": q, "playback": pb, "mix": mx })) {
            cmd::share_set_perms(a.core(), p);
        }
    });
    s.on_copy_url(|| {
        g(|s| s.set_copied(true));
        later(1500, || g(|s| s.set_copied(false)));
    });
    s.on_copy_firewall(|| {
        g(|s| s.set_fw_copied(true));
        later(1500, || g(|s| s.set_fw_copied(false)));
    });

    // Cast.
    s.on_cast_opened(|| {
        cast_show(&cast_status());
        search();
    });
    s.on_search(search);
    s.on_cast_start(|id| {
        let a = app();
        let mute = crate::prefs::get_or("blackbird-cast-mute", "on") != "off";
        if let Err(e) = cmd::cast_start(a.core(), id.to_string(), mute) {
            g(|s| s.set_cast_error(e.into()));
        }
        cast_show(&cast_status());
    });
    s.on_cast_stop(|| cmd::cast_stop(app().core()));
    s.on_resync(|| cmd::cast_resync(app().core()));
    s.on_set_volume(|v| cmd::cast_volume(app().core(), v));
    s.on_set_mute_local(|on| {
        crate::prefs::set("blackbird-cast-mute", if on { "on" } else { "off" });
        cmd::cast_mute_local(app().core(), on);
        g(|s| s.set_mute_local(on));
    });
    s.on_set_smooth(|on| {
        cmd::set_cast_smooth(app().core(), on);
        g(|s| s.set_smooth(on));
    });
    s.on_set_cast_viz(|on| {
        cmd::set_cast_viz(app().core(), on);
        g(|s| s.set_cast_viz(on));
    });
    s.on_set_video(|on| {
        cmd::set_cast_video(app().core(), on);
        g(|s| s.set_video(on));
    });
    s.on_open_ma(|| {
        let ui = app().ui();
        ui.global::<Ui>().set_cast_open(false);
        ui.global::<Ui>().set_fullscreen(false);
        ui.global::<Nav>().invoke_navigate_to("integration".into(), "music-assistant".into());
    });
    ctx.hub.on("cast", |_| {
        if app().ui().global::<Ui>().get_cast_open() {
            cast_show(&cast_status());
        }
    });
    cast_show(&js(&cmd::cast_status(&ctx.core)));
}
