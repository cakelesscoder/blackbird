//! Navigation history (back / forward) and the Listen / DJ switch.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use slint::ComponentHandle;

use crate::ctx::Ctx;
use crate::{AppWindow, Nav};

#[derive(Default)]
struct History {
    back: Vec<(String, String)>,
    forward: Vec<(String, String)>,
}

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    let h = Rc::new(RefCell::new(History::default()));
    let nav = ui.global::<Nav>();
    let go = {
        let ui = ui.as_weak();
        let h = h.clone();
        move |route: String, param: String| {
            let Some(ui) = ui.upgrade() else { return };
            let nav = ui.global::<Nav>();
            let cur = (nav.get_route().to_string(), nav.get_param().to_string());
            if cur == (route.clone(), param.clone()) {
                return;
            }
            let mut h = h.borrow_mut();
            h.back.push(cur);
            if h.back.len() > 100 {
                h.back.remove(0);
            }
            h.forward.clear();
            nav.set_route(route.into());
            nav.set_param(param.into());
            nav.set_can_back(true);
            nav.set_can_forward(false);
        }
    };
    {
        let go = go.clone();
        nav.on_navigate(move |r| go(r.to_string(), String::new()));
    }
    nav.on_navigate_to(move |r, p| go(r.to_string(), p.to_string()));
    let step = |ui: slint::Weak<AppWindow>, h: Rc<RefCell<History>>, back: bool| {
        move || {
            let Some(ui) = ui.upgrade() else { return };
            let nav = ui.global::<Nav>();
            let mut h = h.borrow_mut();
            let cur = (nav.get_route().to_string(), nav.get_param().to_string());
            let next = if back { h.back.pop() } else { h.forward.pop() };
            if let Some((r, p)) = next {
                if back {
                    h.forward.push(cur);
                } else {
                    h.back.push(cur);
                }
                nav.set_route(r.into());
                nav.set_param(p.into());
            }
            nav.set_can_back(!h.back.is_empty());
            nav.set_can_forward(!h.forward.is_empty());
        }
    };
    nav.on_back(step(ui.as_weak(), h.clone(), true));
    nav.on_forward(step(ui.as_weak(), h, false));
    // Listen / DJ follows the backend's setting.
    nav.set_mode(if ctx.core.player.lock().settings.dj_mode { "dj" } else { "listen" }.into());
    {
        let ctx = ctx.clone();
        let ui_w = ui.as_weak();
        nav.on_set_mode(move |m| {
            let dj = m == "dj";
            ctx.core.set_dj_mode(dj);
            if let Some(ui) = ui_w.upgrade() {
                ui.global::<Nav>().set_mode(m);
            }
        });
    }
}
