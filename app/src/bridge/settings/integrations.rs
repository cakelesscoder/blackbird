//! Integrations: Music Assistant sign-in and its speakers (views/Integrations.tsx).

use std::cell::Cell;
use std::sync::Arc;

use slint::ComponentHandle;

use blackbird_core::commands as cmd;

use serde_json::Value;

use super::util::{b, js, s};
use crate::bridge::shell::{app, spawn};
use crate::ctx::Ctx;
use crate::{AppWindow, Integ, Nav};

thread_local! {
    static GEN: Cell<u64> = const { Cell::new(0) };
}

fn show(st: &Value) {
    let connected = b(st, "connected");
    let found = st.get("found").and_then(Value::as_str).map(String::from);
    let ui = app().ui();
    let g = ui.global::<Integ>();
    g.set_ma_loaded(true);
    g.set_ma_connected(connected);
    g.set_ma_status(if connected { "Connected" } else { "Not set up" }.into());
    g.set_ma_url(s(st, "url").into());
    g.set_ma_error(s(st, "error").into());
    g.set_ma_found_name(s(st, "found_name").into());
    if g.get_url().is_empty() {
        if let Some(f) = &found {
            g.set_url(f.as_str().into());
        }
    }
}

/// Look at Music Assistant again (and for one on the network when not signed in); when signed
/// in, list its speakers.
pub fn refresh() {
    let gen = GEN.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    spawn(async move { js(&cmd::ma_status(true).await) }, move |st| {
        if GEN.with(|g| g.get()) != gen {
            return;
        }
        show(&st);
        if b(&st, "connected") {
            let a = app();
            let ui = a.ui();
            let g = ui.global::<Integ>();
            g.set_ma_looking(true);
            let core = a.core().clone();
            spawn(async move { cmd::cast_discover(&core).await.map(|l| l.iter().map(js).collect::<Vec<Value>>()) }, |r| {
                let names: Vec<String> = r.into_iter().flatten().filter(|d| s(d, "id").starts_with("ma:")).map(|d| s(&d, "name")).collect();
                let ui = app().ui();
                let g = ui.global::<Integ>();
                g.set_ma_looking(false);
                g.set_ma_players(names.join(", ").into());
                // The look-up may have noticed a problem.
                spawn(async move { js(&cmd::ma_status(false).await) }, |st| show(&st));
            });
        }
    });
}

/// The status line for the Settings list (no network search).
fn quick_status() {
    spawn(async move { js(&cmd::ma_status(false).await) }, |st| {
        let ui = app().ui();
        let g = ui.global::<Integ>();
        g.set_ma_connected(b(&st, "connected"));
        g.set_ma_status(if b(&st, "connected") { "Connected" } else { "Not set up" }.into());
    });
}

pub fn install(ui: &AppWindow, _ctx: &Arc<Ctx>) {
    quick_status();
    let g = ui.global::<Integ>();
    g.on_refresh(refresh);
    g.on_login_browser(|| {
        let ui = app().ui();
        let g = ui.global::<Integ>();
        let url = g.get_url().to_string();
        g.set_waiting(true);
        g.set_err("".into());
        // Leaving the page cancels the browser sign-in.
        super::util::poll("ma-login", 600, || {
            let ui = app().ui();
            if !ui.global::<Integ>().get_waiting() {
                return false;
            }
            if ui.global::<Nav>().get_route() != "integration" {
                cmd::ma_login_cancel();
                return false;
            }
            true
        });
        spawn(async move { cmd::ma_login_browser(url).await.map(|x| js(&x)) }, |r| {
            let ui = app().ui();
            let g = ui.global::<Integ>();
            g.set_waiting(false);
            match r {
                Ok(st) => {
                    show(&st);
                    refresh();
                }
                Err(e) if e == "cancelled" => {}
                Err(e) => g.set_err(e.into()),
            }
        });
    });
    g.on_login_cancel(cmd::ma_login_cancel);
    g.on_login(|| {
        let ui = app().ui();
        let g = ui.global::<Integ>();
        let (url, user, pass) = (g.get_url().to_string(), g.get_user().to_string(), g.get_pass().to_string());
        g.set_busy(true);
        g.set_err("".into());
        spawn(async move { cmd::ma_login(url, user, pass).await.map(|x| js(&x)) }, |r| {
            let ui = app().ui();
            let g = ui.global::<Integ>();
            g.set_busy(false);
            match r {
                Ok(st) => {
                    g.set_pass("".into());
                    show(&st);
                    refresh();
                }
                Err(e) => g.set_err(e.into()),
            }
        });
    });
    g.on_logout(|| {
        spawn(async move { cmd::ma_logout().await }, |_| {
            let ui = app().ui();
            ui.global::<Integ>().set_ma_players("".into());
            refresh();
        });
    });
}
