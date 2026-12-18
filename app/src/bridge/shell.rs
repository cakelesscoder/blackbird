//! The shell: app-wide services (toasts, menus, the prompt dialog, track drag & drop, async
//! helpers), the panel layout, the sidebar, the top bar and keyboard shortcuts.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use blackbird_core::commands as cmd;
use blackbird_core::host::async_runtime;

use super::library::model::T;
use crate::ctx::Ctx;
use crate::{AppWindow, Dnd, Login, Menu, MenuEntry, Nav, NavItem, NavPlaylist, PanelSlot, Prompt, ToastData, Toasts, Ui};

// ---------------------------------------------------------------- the app singleton

pub struct App {
    pub ctx: Arc<Ctx>,
    pub ui: slint::Weak<AppWindow>,
    pub st: RefCell<State>,
    toasts: Rc<VecModel<ToastData>>,
    toast_actions: RefCell<HashMap<i32, Box<dyn FnOnce()>>>,
    next_toast: Cell<i32>,
    menu: RefCell<Option<MenuHandlers>>,
    prompt: RefCell<Option<Box<dyn FnOnce(Option<String>)>>>,
    bump_pending: Cell<bool>,
}

#[derive(Default)]
pub struct State {
    pub server: bool,
    pub offline: bool,
    pub dj: bool,
    /// Downloaded song ids.
    pub downloaded: HashSet<String>,
    /// Ratings / favourites changed this session (views hold copies from when they loaded).
    pub ratings: HashMap<String, u8>,
    pub starred: HashMap<String, bool>,
    /// Server playlists (id, name), for the sidebar and "Add to playlist".
    pub playlists: Vec<(String, String)>,
    /// The song on the active deck.
    pub playing: Option<String>,
    /// Key and live BPM of what's playing (DJ columns compare against them).
    pub now_key: Option<(u8, bool)>,
    pub now_bpm: f64,
    /// What a track drag carries.
    pub drag: Option<DragLoad>,
    pub layout: Layout,
    pub nav_order: Vec<String>,
    pub search_gen: u64,
    pub dl_going: usize,
}

pub enum DragLoad {
    Songs(Vec<T>),
    /// Queue rows (sorted indices) and the one grabbed.
    Queue(Vec<usize>, T),
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

pub fn app() -> Rc<App> {
    APP.with(|a| a.borrow().clone()).expect("shell installed")
}

impl App {
    pub fn ui(&self) -> AppWindow {
        self.ui.upgrade().expect("window")
    }
    pub fn core(&self) -> &Arc<blackbird_core::player::Core> {
        &self.ctx.core
    }
    pub fn scale(&self) -> f32 {
        self.ui.upgrade().map(|u| u.window().scale_factor()).unwrap_or(1.0)
    }
}

// ---------------------------------------------------------------- async helpers

/// Run `fut` on the backend's runtime, then `done` with its result on the UI thread.
pub fn spawn<F, R>(fut: F, done: impl FnOnce(R) + 'static)
where
    F: std::future::Future<Output = R> + Send + 'static,
    R: Send + 'static,
{
    let h = async_runtime::spawn(fut);
    let _ = slint::spawn_local(async move {
        if let Ok(r) = h.await {
            done(r);
        }
    });
}

/// Run blocking work off the UI thread, then `done` with its result on the UI thread.
pub fn blocking<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static, done: impl FnOnce(R) + 'static) {
    let h = async_runtime::spawn_blocking(f);
    let _ = slint::spawn_local(async move {
        if let Ok(r) = h.await {
            done(r);
        }
    });
}

/// A Subsonic call (`commands::api`): params as a JSON object.
pub fn api(endpoint: &str, params: Value, done: impl FnOnce(Result<Value, String>) + 'static) {
    let core = app().ctx.core.clone();
    let ep = endpoint.to_string();
    let params: HashMap<String, Value> = params.as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
    spawn(async move { cmd::api(&core, ep, Some(params)).await }, done);
}

/// Several Subsonic calls side by side; `done` gets the results in order.
pub fn api_all(calls: Vec<(String, Value)>, done: impl FnOnce(Vec<Result<Value, String>>) + 'static) {
    let core = app().ctx.core.clone();
    spawn(
        async move {
            let futs = calls.into_iter().map(|(ep, params)| {
                let core = core.clone();
                async move {
                    let params: HashMap<String, Value> = params.as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
                    cmd::api(&core, ep, Some(params)).await
                }
            });
            let mut out = Vec::new();
            // A few at a time, in order.
            let futs: Vec<_> = futs.collect();
            let mut it = futs.into_iter();
            loop {
                let batch: Vec<_> = it.by_ref().take(6).collect();
                if batch.is_empty() {
                    break;
                }
                let handles: Vec<_> = batch.into_iter().map(async_runtime::spawn).collect();
                for h in handles {
                    out.push(h.await.unwrap_or_else(|e| Err(e.to_string())));
                }
            }
            out
        },
        done,
    );
}

/// Run `f` once, a moment from now (after the current event).
pub fn later(ms: u64, f: impl FnOnce() + 'static) {
    slint::Timer::single_shot(Duration::from_millis(ms), f);
}

/// Rows and cards ask again for their data (covers arrived, selection or playing changed).
/// Coalesced: many calls in one turn of the event loop make one refresh.
pub fn bump() {
    let a = app();
    if a.bump_pending.replace(true) {
        return;
    }
    later(12, || {
        let a = app();
        a.bump_pending.set(false);
        if let Some(ui) = a.ui.upgrade() {
            let lib = ui.global::<crate::Lib>();
            lib.set_ver(lib.get_ver().wrapping_add(1));
        }
    });
}

thread_local! {
    static COVER_WAIT: RefCell<HashSet<(String, u32)>> = RefCell::new(HashSet::new());
}

/// A cover at `px` physical pixels if it's decoded; otherwise starts loading it (the views
/// refresh when it arrives) and returns None.
pub fn cover(id: &str, px: i32) -> Option<slint::Image> {
    if id.is_empty() {
        return None;
    }
    let a = app();
    let px = crate::covers::bucket(px.max(32) as u32);
    if let Some(img) = a.ctx.covers.cached(id, px) {
        return Some(img);
    }
    let key = (id.to_string(), px);
    let first = COVER_WAIT.with(|w| w.borrow_mut().insert(key.clone()));
    if first {
        // Requested from inside a binding: start the load once this evaluation is over.
        let id = id.to_string();
        later(0, move || {
            app().ctx.covers.load(&id, px, move |_| {
                COVER_WAIT.with(|w| w.borrow_mut().remove(&key));
                bump();
            });
        });
    }
    None
}

/// Like `cover`, for a cover shown at a fixed place (not in a list): `done` gets it when ready.
pub fn cover_then(id: &str, px: u32, done: impl FnOnce(slint::Image) + 'static) {
    if id.is_empty() {
        return;
    }
    app().ctx.covers.load(id, crate::covers::bucket(px), done);
}

// ---------------------------------------------------------------- toasts

pub fn toast(text: impl Into<String>) {
    toast_with(text, None::<(&str, fn())>);
}

pub fn toast_action(text: impl Into<String>, label: &str, run: impl FnOnce() + 'static) {
    toast_with(text, Some((label, run)));
}

fn toast_with<F: FnOnce() + 'static>(text: impl Into<String>, action: Option<(&str, F)>) {
    let a = app();
    let id = a.next_toast.get() + 1;
    a.next_toast.set(id);
    let has_action = action.is_some();
    let label = action.as_ref().map(|(l, _)| l.to_string()).unwrap_or_default();
    if let Some((_, f)) = action {
        a.toast_actions.borrow_mut().insert(id, Box::new(f));
    }
    a.toasts.push(ToastData { id, text: text.into().into(), action: label.into() });
    // At most a few at once.
    while a.toasts.row_count() > 4 {
        let old = a.toasts.row_data(0).map(|t| t.id).unwrap_or(0);
        a.toasts.remove(0);
        a.toast_actions.borrow_mut().remove(&old);
    }
    later(if has_action { 8000 } else { 5000 }, move || dismiss_toast(id));
}

fn dismiss_toast(id: i32) {
    let a = app();
    if let Some(i) = (0..a.toasts.row_count()).find(|&i| a.toasts.row_data(i).is_some_and(|t| t.id == id)) {
        a.toasts.remove(i);
    }
    a.toast_actions.borrow_mut().remove(&id);
}

// ---------------------------------------------------------------- menus

pub struct MenuHandlers {
    pub on: Rc<dyn Fn(&str)>,
    pub rate: Option<Rc<dyn Fn(i32)>>,
    pub sub: Option<Rc<dyn Fn(&str) -> Vec<MenuEntry>>>,
}

pub fn item(id: &str, label: impl Into<String>, icon: &str) -> MenuEntry {
    MenuEntry { id: id.into(), label: label.into().into(), icon: icon.into(), kind: "item".into(), danger: false, more: false }
}
pub fn danger(mut e: MenuEntry) -> MenuEntry {
    e.danger = true;
    e
}
pub fn more(mut e: MenuEntry) -> MenuEntry {
    e.more = true;
    e
}
pub fn sep() -> MenuEntry {
    MenuEntry { kind: "sep".into(), ..Default::default() }
}
pub fn kind(id: &str, label: &str, k: &str) -> MenuEntry {
    MenuEntry { id: id.into(), label: label.into(), kind: k.into(), ..Default::default() }
}

pub fn open_menu(x: f32, y: f32, title: &str, title_icon: &str, entries: Vec<MenuEntry>, rating: i32, h: MenuHandlers) {
    let a = app();
    let ui = a.ui();
    let m = ui.global::<Menu>();
    // No separators at the edges or doubled.
    let mut clean: Vec<MenuEntry> = Vec::new();
    for e in entries {
        if e.kind == "sep" && clean.last().map_or(true, |l| l.kind == "sep") {
            continue;
        }
        clean.push(e);
    }
    while clean.last().is_some_and(|l| l.kind == "sep") {
        clean.pop();
    }
    m.set_x(x);
    m.set_y(y);
    m.set_title(title.into());
    m.set_title_icon(title_icon.into());
    m.set_entries(ModelRc::new(VecModel::from(clean)));
    m.set_rating(rating);
    m.set_sub_open(false);
    *a.menu.borrow_mut() = Some(h);
    m.set_open(true);
}

pub fn close_menu() {
    let a = app();
    if let Some(ui) = a.ui.upgrade() {
        ui.global::<Menu>().set_open(false);
        ui.global::<Menu>().set_sub_open(false);
    }
    *a.menu.borrow_mut() = None;
}

// ---------------------------------------------------------------- prompt

/// Ask for some text; `done` gets None when cancelled.
pub fn prompt_text(title: &str, value: &str, ok: &str, done: impl FnOnce(Option<String>) + 'static) {
    let a = app();
    let ui = a.ui();
    let p = ui.global::<Prompt>();
    p.set_title(title.into());
    p.set_message("".into());
    p.set_value(value.into());
    p.set_ok(ok.into());
    p.set_confirm(false);
    *a.prompt.borrow_mut() = Some(Box::new(done));
    p.set_open(true);
}

/// A yes / no question.
pub fn confirm(title: &str, ok: &str, done: impl FnOnce() + 'static) {
    // Red only for the ones that take something away.
    let danger = ["Delete", "Remove", "Clear", "Stop all", "Sign out", "Undo"].iter().any(|w| ok.starts_with(w));
    confirm_msg(title, "", ok, danger, done);
}

/// A yes / no question with an explanation under it; `danger` shows OK in red.
pub fn confirm_msg(title: &str, message: &str, ok: &str, danger: bool, done: impl FnOnce() + 'static) {
    let a = app();
    let ui = a.ui();
    let p = ui.global::<Prompt>();
    p.set_title(title.into());
    p.set_message(message.into());
    p.set_danger(danger);
    p.set_value("".into());
    p.set_ok(ok.into());
    p.set_confirm(true);
    *a.prompt.borrow_mut() = Some(Box::new(move |v: Option<String>| {
        if v.is_some() {
            done()
        }
    }));
    p.set_open(true);
}

// ---------------------------------------------------------------- drag & drop

/// A drag of tracks starts: the ghost shows the first one.
pub fn begin_drag(load: DragLoad) {
    let a = app();
    let ui = a.ui();
    let d = ui.global::<Dnd>();
    let (first, extra, kind) = match &load {
        DragLoad::Songs(s) => (s.first().cloned(), s.len().saturating_sub(1), "songs"),
        DragLoad::Queue(ix, t) => (Some(t.clone()), ix.len().saturating_sub(1), "queue"),
    };
    let Some(first) = first else { return };
    d.set_title(first.title.to_string().into());
    d.set_extra(extra as i32);
    let px = (36.0 * a.scale()) as i32;
    match cover(&first.cover, px) {
        Some(img) => {
            d.set_cover(img);
            d.set_has_cover(true);
        }
        None => d.set_has_cover(false),
    }
    a.st.borrow_mut().drag = Some(load);
    d.invoke_begin(kind.into());
}

fn drop_on(target: &str) {
    let a = app();
    let load = a.st.borrow_mut().drag.take();
    let Some(load) = load else { return };
    let core = a.core().clone();
    match load {
        DragLoad::Queue(ix, t) => {
            if let Some(n) = target.strip_prefix("queue:").and_then(|n| n.parse().ok()) {
                cmd::queue_move_many(&core, ix, Some(n));
            } else if target == "queue" {
                let len = core.player_view().queue.len();
                cmd::queue_move_many(&core, ix, Some(len));
            } else if let Some(d) = target.strip_prefix("deck-").and_then(|n| n.parse().ok()) {
                if let Err(e) = cmd::deck_load(&core, d, t.to_song()) {
                    toast(e);
                }
            } else if let Some(p) = target.strip_prefix("pad-").and_then(|n| n.parse().ok()) {
                cmd::pad_load(&core, p, t.to_song());
            }
        }
        DragLoad::Songs(songs) => {
            if songs.is_empty() {
                return;
            }
            if let Some(d) = target.strip_prefix("deck-").and_then(|n| n.parse().ok()) {
                if let Err(e) = cmd::deck_load(&core, d, songs[0].to_song()) {
                    toast(e);
                }
            } else if let Some(p) = target.strip_prefix("pad-").and_then(|n| n.parse().ok()) {
                cmd::pad_load(&core, p, songs[0].to_song());
            } else if target == "play" {
                cmd::play_queue(&core, super::library::model::songs(&songs), 0, None);
            } else if target == "queue" {
                cmd::queue_add(&core, super::library::model::songs(&songs), false);
            } else if let Some(n) = target.strip_prefix("queue:").and_then(|n| n.parse().ok()) {
                cmd::queue_insert(&core, super::library::model::songs(&songs), n);
            }
        }
    }
}

// ---------------------------------------------------------------- panel layout (lib/layout.ts)

fn title_of(id: &str) -> &'static str {
    match id {
        "nav" => "LIBRARY",
        "player" => "PLAYER",
        "queue" => "QUEUE",
        "eq" => "EQUALIZER",
        _ => "NOW PLAYING",
    }
}

#[derive(Clone, Debug)]
pub struct PanelState {
    pub place: String,
    pub open: bool,
    pub order: i32,
    pub height: f32,
    pub float: (f32, f32, f32, f32),
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub panels: HashMap<String, PanelState>,
    pub left: f32,
    pub right: f32,
    pub z: Vec<String>,
    pub locked: bool,
    pub nav_mode: String,
}

impl Default for Layout {
    fn default() -> Self {
        let p = |place: &str, open: bool, order: i32, height: f32, f: (f32, f32, f32, f32)| PanelState { place: place.into(), open, order, height, float: f };
        let panels = HashMap::from([
            ("nav".to_string(), p("left", true, 0, 0.0, (40.0, 60.0, 240.0, 520.0))),
            ("nowplaying".to_string(), p("left", false, 1, 0.0, (60.0, 80.0, 260.0, 340.0))),
            ("queue".to_string(), p("right", false, 0, 0.0, (820.0, 80.0, 340.0, 520.0))),
            ("eq".to_string(), p("float", false, 0, 250.0, (260.0, 140.0, 560.0, 270.0))),
            ("player".to_string(), p("bottom", true, 10, 0.0, (200.0, 500.0, 760.0, 92.0))),
        ]);
        Layout { panels, left: 230.0, right: 330.0, z: vec![], locked: false, nav_mode: "auto".into() }
    }
}

impl Layout {
    fn load() -> Layout {
        let mut l = Layout::default();
        let Some(v) = crate::prefs::get_json("blackbird-layout") else { return l };
        let st = v.get("state").unwrap_or(&v);
        if let Some(ps) = st.get("panels").and_then(Value::as_object) {
            for (id, p) in ps {
                let Some(cur) = l.panels.get_mut(id) else { continue };
                if let Some(x) = p.get("place").and_then(Value::as_str) {
                    cur.place = x.into();
                }
                if let Some(x) = p.get("open").and_then(Value::as_bool) {
                    cur.open = x;
                }
                if let Some(x) = p.get("order").and_then(Value::as_f64) {
                    cur.order = x as i32;
                }
                if let Some(x) = p.get("height").and_then(Value::as_f64) {
                    cur.height = x as f32;
                }
                if let Some(f) = p.get("float") {
                    let g = |k: &str, d: f32| f.get(k).and_then(Value::as_f64).map(|x| x as f32).unwrap_or(d);
                    cur.float = (g("x", cur.float.0), g("y", cur.float.1), g("w", cur.float.2), g("h", cur.float.3));
                }
            }
        }
        if let Some(r) = st.get("regions") {
            l.left = r.get("left").and_then(Value::as_f64).map(|x| x as f32).unwrap_or(230.0);
            l.right = r.get("right").and_then(Value::as_f64).map(|x| x as f32).unwrap_or(330.0);
        }
        l.locked = st.get("locked").and_then(Value::as_bool).unwrap_or(false);
        l.nav_mode = st.get("navMode").and_then(Value::as_str).unwrap_or("auto").into();
        l.z = st.get("z").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        // The nav and the player can't be closed.
        for id in ["nav", "player"] {
            if let Some(p) = l.panels.get_mut(id) {
                p.open = true;
            }
        }
        l
    }

    fn save(&self) {
        let panels: serde_json::Map<String, Value> = self
            .panels
            .iter()
            .map(|(id, p)| {
                (id.clone(), json!({ "place": p.place, "open": p.open, "order": p.order, "height": p.height,
                    "float": { "x": p.float.0, "y": p.float.1, "w": p.float.2, "h": p.float.3 } }))
            })
            .collect();
        crate::prefs::set_json(
            "blackbird-layout",
            &json!({ "state": { "panels": panels, "regions": { "left": self.left, "right": self.right, "top": 0, "bottom": 0 },
                "z": self.z, "locked": self.locked, "navMode": self.nav_mode }, "version": 1 }),
        );
    }

    fn front(&mut self, id: &str) {
        self.z.retain(|k| k != id);
        self.z.push(id.into());
    }

    fn move_to(&mut self, id: &str, place: &str, order: Option<i32>, rect: Option<(f32, f32)>) {
        if !self.panels.contains_key(id) {
            return;
        }
        {
            let p = self.panels.get_mut(id).unwrap();
            p.place = place.into();
            p.open = true;
            if let Some((x, y)) = rect {
                p.float.0 = x;
                p.float.1 = y;
            }
        }
        if place != "float" {
            let mut peers: Vec<String> = self.panels.iter().filter(|(k, p)| k.as_str() != id && p.place == place).map(|(k, _)| k.clone()).collect();
            peers.sort_by_key(|k| self.panels[k].order);
            let at = order.unwrap_or(peers.len() as i32).clamp(0, peers.len() as i32) as usize;
            peers.insert(at, id.to_string());
            for (i, k) in peers.iter().enumerate() {
                self.panels.get_mut(k).unwrap().order = i as i32;
            }
        }
        self.front(id);
    }
}

fn push_layout() {
    let a = app();
    let ui = a.ui();
    let u = ui.global::<Ui>();
    let st = a.st.borrow();
    let l = &st.layout;
    let slots = |place: &str| -> ModelRc<PanelSlot> {
        let mut v: Vec<(&String, &PanelState)> = l.panels.iter().filter(|(_, p)| p.open && p.place == place).collect();
        if place == "float" {
            v.sort_by_key(|(k, _)| l.z.iter().position(|z| z == *k).map(|i| i as i32).unwrap_or(-1));
        } else {
            v.sort_by_key(|(_, p)| p.order);
        }
        let slots: Vec<PanelSlot> = v
            .into_iter()
            .map(|(k, p)| PanelSlot {
                id: k.as_str().into(),
                title: title_of(k).into(),
                order: p.order,
                height: p.height,
                x: p.float.0,
                y: p.float.1,
                w: p.float.2,
                h: p.float.3,
                z: l.z.iter().position(|z| z == k).map(|i| i as i32 + 1).unwrap_or(0),
            })
            .collect();
        ModelRc::new(VecModel::from(slots))
    };
    u.set_left(slots("left"));
    u.set_right(slots("right"));
    u.set_top(slots("top"));
    u.set_bottom(slots("bottom"));
    u.set_floating(slots("float"));
    u.set_left_w(l.left);
    u.set_right_w(l.right);
    u.set_nav_mode(l.nav_mode.as_str().into());
    u.set_locked(l.locked);
    u.set_queue_open(l.panels.get("queue").is_some_and(|p| p.open));
    u.set_eq_open(l.panels.get("eq").is_some_and(|p| p.open));
    u.set_np_open(l.panels.get("nowplaying").is_some_and(|p| p.open));
}

fn layout_changed() {
    push_layout();
    app().st.borrow().layout.save();
}

/// Settings → Layout → Lock panels.
pub fn set_locked(v: bool) {
    app().st.borrow_mut().layout.locked = v;
    layout_changed();
}

/// Settings → Layout → Reset: the default panels and sidebar order.
pub fn reset_layout() {
    {
        let a = app();
        let mut st = a.st.borrow_mut();
        st.layout = Layout::default();
    }
    crate::prefs::set_json("blackbird-nav-order", &json!([]));
    app().st.borrow_mut().nav_order = saved_nav_order();
    push_nav();
    layout_changed();
}

/// A floating panel was pressed: in front of the others. The floating panels' stacking is
/// changed in place (rebuilding the list would drop a drag that's just starting).
fn front_panel(id: &str) {
    let a = app();
    {
        let mut st = a.st.borrow_mut();
        if st.layout.z.last().map(String::as_str) == Some(id) {
            return;
        }
        st.layout.front(id);
    }
    let ui = a.ui();
    let m = ui.global::<Ui>().get_floating();
    {
        let st = a.st.borrow();
        for i in 0..m.row_count() {
            if let Some(mut p) = m.row_data(i) {
                let z = st.layout.z.iter().position(|z| z.as_str() == p.id.as_str()).map(|i| i as i32 + 1).unwrap_or(0);
                if p.z != z {
                    p.z = z;
                    m.set_row_data(i, p);
                }
            }
        }
        st.layout.save();
    }
}

// ---------------------------------------------------------------- the key wheel

/// Any key chip (or the DJ view): the wheel, with what's on the decks marked. The DJ view keeps
/// it up to date while it's on screen (bridge/dj.rs); elsewhere it's worked out here.
fn open_key_wheel() {
    use super::library::model::{camelot_num, key_color, key_name};
    let a = app();
    let ui = a.ui();
    let snap = a.core().engine.lock().snapshot();
    // The keys heard (varispeed shifts them unless key lock is on).
    let playing: Vec<(usize, u8, bool)> = (0..2)
        .filter(|&d| snap.decks[d].loaded)
        .filter_map(|d| {
            let ds = &snap.decks[d];
            ds.key.as_ref().map(|k| {
                let semis = if ds.keylock { 0 } else { (12.0 * ds.rate.max(0.01).log2()).round() as i32 };
                (d, (k.tonic as i32 + semis).rem_euclid(12) as u8, k.minor)
            })
        })
        .collect();
    // The key at a Camelot position.
    let from_camelot = |n: u8, minor: bool| -> u8 {
        let p = (7 * (n as i32 - 8)).rem_euclid(12);
        if minor { ((p + 9) % 12) as u8 } else { p as u8 }
    };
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
            let here: Vec<&str> = playing.iter().filter(|(_, t, m)| camelot_num(*t, *m) == n && *m == minor).map(|(d, _, _)| if *d == 0 { "A" } else { "B" }).collect();
            let compat = playing.iter().any(|(_, t, m)| {
                let pn = camelot_num(*t, *m) as i32;
                let step = (n as i32 - pn).rem_euclid(12).min((pn - n as i32).rem_euclid(12));
                (*m == minor && step <= 1) || (pn == n as i32 && *m != minor)
            });
            let tonic = from_camelot(n, minor);
            cells.push(crate::WheelCell {
                commands: path.into(),
                fill: key_color(tonic, minor),
                lx: (c + rm * mid.cos()) as f32,
                ly: (c + rm * mid.sin()) as f32,
                code: format!("{n}{}", if minor { "A" } else { "B" }).into(),
                name: key_name(tonic, minor).into(),
                decks: here.join("+").into(),
                dim: !playing.is_empty() && !compat,
                here: !here.is_empty(),
            });
        }
    }
    let note = if playing.is_empty() {
        "Load tracks on the decks to see their keys and matches here.".to_string()
    } else {
        format!(
            "Highlighted: {} and the keys that mix with {}. Tempo changes without key lock shift the key, and that's accounted for.",
            playing.iter().map(|(d, t, m)| format!("deck {} in {}", if *d == 0 { "A" } else { "B" }, key_name(*t, *m))).collect::<Vec<_>>().join(", "),
            if playing.len() > 1 { "them" } else { "it" }
        )
    };
    let dj = ui.global::<crate::Dj>();
    dj.set_wheel(ModelRc::new(VecModel::from(cells)));
    dj.set_wheel_note(note.into());
    dj.set_key_wheel(true);
    ui.global::<Ui>().set_key_wheel_open(true);
}

/// Open or close a panel (player bar buttons, shortcuts).
pub fn toggle_panel(id: &str) {
    {
        let a = app();
        let mut st = a.st.borrow_mut();
        if let Some(p) = st.layout.panels.get_mut(id) {
            p.open = !p.open;
        }
        st.layout.front(id);
    }
    layout_changed();
}

// ---------------------------------------------------------------- sidebar

const NAV_DEFAULT: [&str; 11] = ["home", "albums", "songs", "genres", "eras", "artists", "playlists", "favorites", "downloads", "local", "dj"];

fn saved_nav_order() -> Vec<String> {
    let saved: Vec<String> = crate::prefs::get_json("blackbird-nav-order")
        .and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()))
        .unwrap_or_default();
    let mut out: Vec<String> = saved.into_iter().filter(|k| NAV_DEFAULT.contains(&k.as_str())).collect();
    for k in NAV_DEFAULT {
        if !out.iter().any(|x| x == k) {
            out.push(k.into());
        }
    }
    out
}

fn shown_nav() -> Vec<String> {
    let a = app();
    let st = a.st.borrow();
    st.nav_order
        .iter()
        .filter(|k| match k.as_str() {
            "local" => true,
            "dj" => st.dj,
            _ => st.server,
        })
        .cloned()
        .collect()
}

/// Rebuild the sidebar's pages (badges, dots, what's shown).
pub fn push_nav() {
    let a = app();
    let ui = a.ui();
    let (genre_dot, era_dot) = {
        let p = a.core().player.lock();
        (p.genre_focus.is_some(), p.era_focus.is_some())
    };
    let going = a.st.borrow().dl_going;
    let items: Vec<NavItem> = shown_nav()
        .iter()
        .map(|k| {
            let (label, icon) = match k.as_str() {
                "home" => ("Home", "home"),
                "albums" => ("Albums", "album"),
                "songs" => ("Songs", "music"),
                "genres" => ("Genres", "mix"),
                "eras" => ("Eras", "calendar"),
                "artists" => ("Artists", "artist"),
                "playlists" => ("Playlists", "list"),
                "favorites" => ("Favourites", "heart"),
                "downloads" => ("Downloads", "download"),
                "local" => ("Local Files", "folder"),
                _ => ("DJ Decks", "deck"),
            };
            let dot = (k == "genres" && genre_dot) || (k == "eras" && era_dot);
            NavItem {
                key: k.as_str().into(),
                label: label.into(),
                icon: icon.into(),
                badge: if k == "downloads" && going > 0 { going.to_string().into() } else { "".into() },
                dot,
                dot_tip: if dot { format!("A{} mix is steering Auto DJ's radio", if k == "genres" { " genre" } else { "n era" }).into() } else { "".into() },
            }
        })
        .collect();
    // Only when something changed (the player sends many events).
    let sig: String = items.iter().map(|i| format!("{}{}{}|", i.key, i.badge, i.dot)).collect();
    let same = NAV_SIG.with(|s| std::mem::replace(&mut *s.borrow_mut(), sig.clone()) == sig);
    if !same {
        ui.global::<Ui>().set_nav_items(ModelRc::new(VecModel::from(items)));
    }
}

thread_local! {
    static NAV_SIG: RefCell<String> = RefCell::new(String::new());
}

pub fn push_playlists() {
    let a = app();
    let ui = a.ui();
    let v: Vec<NavPlaylist> = a.st.borrow().playlists.iter().map(|(id, name)| NavPlaylist { id: id.as_str().into(), name: name.as_str().into() }).collect();
    ui.global::<Ui>().set_playlists(ModelRc::new(VecModel::from(v)));
}

// ---------------------------------------------------------------- search box

fn search_edited(q: String) {
    let a = app();
    let gen = {
        let mut st = a.st.borrow_mut();
        st.search_gen += 1;
        st.search_gen
    };
    later(300, move || {
        let a = app();
        if a.st.borrow().search_gen != gen {
            return;
        }
        let ui = a.ui();
        let nav = ui.global::<Nav>();
        let on_search = nav.get_route() == "search";
        if q.trim().is_empty() {
            if on_search {
                nav.invoke_back();
            }
            return;
        }
        if on_search {
            // Refining a search replaces it, so Back skips the half-typed versions.
            nav.set_param(q.into());
        } else {
            nav.invoke_navigate_to("search".into(), q.into());
        }
    });
}

// ---------------------------------------------------------------- keys

fn key(text: &str, ctrl: bool, alt: bool, _shift: bool) -> bool {
    use slint::platform::Key;
    let a = app();
    let ui = a.ui();
    let core = a.core().clone();
    let is = |k: Key| text == SharedString::from(k).as_str();
    if alt {
        return false;
    }
    if ctrl && is(Key::RightArrow) {
        cmd::next(&core);
        return true;
    }
    if ctrl && is(Key::LeftArrow) {
        cmd::prev(&core);
        return true;
    }
    if ctrl {
        return false;
    }
    match text {
        " " => {
            cmd::toggle_play(&core);
            true
        }
        "v" | "V" => {
            let u = ui.global::<Ui>();
            if !u.get_fullscreen() {
                // Not from a cover: it fades in.
                u.set_np_from_w(0.0);
            }
            u.set_fullscreen(!u.get_fullscreen());
            true
        }
        "?" => {
            let u = ui.global::<Ui>();
            u.set_shortcuts_open(!u.get_shortcuts_open());
            true
        }
        "m" | "M" => {
            super::player::toggle_mute();
            true
        }
        // R over a deck: reset its effects and loops (as its RESET FX button).
        "r" | "R" => {
            let d = ui.global::<crate::Dj>().get_hover_deck();
            if d < 0 || ui.global::<Nav>().get_route() != "dj" {
                return false;
            }
            let _ = cmd::deck_reset(&core, d as usize);
            true
        }
        _ if is(Key::Delete) || is(Key::Backspace) => super::queue::remove_selected_key(),
        _ if is(Key::Escape) => {
            let u = ui.global::<Ui>();
            if u.get_fullscreen() {
                u.set_fullscreen(false);
                return true;
            }
            if u.get_share_open() || u.get_cast_open() {
                u.set_share_open(false);
                u.set_cast_open(false);
                return true;
            }
            super::queue::select_none_key() || super::library::select_none_key()
        }
        _ => false,
    }
}

// ---------------------------------------------------------------- net, downloads, updates, analysis

#[derive(serde::Deserialize, Default, Clone, Copy)]
struct Net {
    offline: bool,
    forced: bool,
}

#[derive(serde::Deserialize, Default)]
struct DlItem {
    state: String,
}

#[derive(serde::Deserialize, Default)]
struct DlStatus {
    items: Vec<DlItem>,
    disk_full: bool,
    done: usize,
    total: usize,
}

fn going(d: &DlStatus) -> usize {
    d.items.iter().filter(|p| p.state == "queued" || p.state == "downloading" || p.state == "waiting").count()
}

/// Reload the set of downloaded songs (for tick marks and offline dimming).
pub fn refresh_downloads() {
    let core = app().core().clone();
    blocking(
        move || cmd::list_downloads(&core).into_iter().map(|e| e.song.id).collect::<HashSet<String>>(),
        |ids| {
            app().st.borrow_mut().downloaded = ids;
            bump();
            super::library::downloads_changed();
        },
    );
}

fn set_net(n: Net, toasts: bool) {
    let a = app();
    let was = a.st.borrow().offline;
    a.st.borrow_mut().offline = n.offline;
    let ui = a.ui();
    let u = ui.global::<Ui>();
    let was_forced = u.get_offline_forced();
    u.set_offline(n.offline);
    u.set_offline_forced(n.forced);
    ui.global::<crate::Lib>().set_offline(n.offline);
    if toasts {
        if !was && n.offline && !n.forced {
            toast("Can't reach your server: playing downloads only");
        }
        if was && !n.offline && !was_forced {
            toast("Back online");
        }
    }
    bump();
}

pub fn set_server(on: bool) {
    let a = app();
    a.st.borrow_mut().server = on;
    let ui = a.ui();
    ui.global::<Ui>().set_server(on);
    ui.global::<crate::Lib>().set_server(on);
    ui.global::<crate::Queue>().set_server(on);
    push_nav();
}

pub fn set_dj(on: bool) {
    let a = app();
    if a.st.borrow().dj == on {
        return;
    }
    a.st.borrow_mut().dj = on;
    a.ui().global::<crate::Lib>().set_dj(on);
    push_nav();
    bump();
}

/// Refresh the server playlists (sidebar, "Add to playlist").
pub fn refresh_playlists(done: impl FnOnce() + 'static) {
    if !app().st.borrow().server {
        done();
        return;
    }
    api("getPlaylists", json!({}), move |r| {
        if let Ok(v) = r {
            let list: Vec<(String, String)> = v
                .pointer("/playlists/playlist")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|p| Some((p.get("id")?.as_str()?.to_string(), p.get("name")?.as_str()?.to_string())))
                        .filter(|(_, n)| n != blackbird_core::infosync::PLAYLIST_NAME && !blackbird_core::infosync::OLD_PLAYLIST_NAMES.contains(&n.as_str()))
                        .collect()
                })
                .unwrap_or_default();
            app().st.borrow_mut().playlists = list;
            push_playlists();
            super::library::playlists_changed(&v);
        }
        done();
    });
}

// ---------------------------------------------------------------- install

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    let toasts = Rc::new(VecModel::<ToastData>::default());
    ui.global::<Toasts>().set_items(ModelRc::from(toasts.clone()));
    let server = ctx.core.api.read().is_some();
    let dj = ctx.core.player.lock().settings.dj_mode;
    let app_rc = Rc::new(App {
        ctx: ctx.clone(),
        ui: ui.as_weak(),
        st: RefCell::new(State { server, dj, layout: Layout::load(), nav_order: saved_nav_order(), ..Default::default() }),
        toasts,
        toast_actions: Default::default(),
        next_toast: Cell::new(0),
        menu: RefCell::new(None),
        prompt: RefCell::new(None),
        bump_pending: Cell::new(false),
    });
    APP.with(|a| *a.borrow_mut() = Some(app_rc));

    let u = ui.global::<Ui>();
    let local_only = crate::prefs::get("blackbird-local-only").as_deref() == Some("1");
    u.set_logged_in(server || local_only);
    u.set_server(server);
    ui.global::<crate::Lib>().set_server(server);
    ui.global::<crate::Lib>().set_dj(dj);
    if !server && local_only && ui.global::<Nav>().get_route() == "home" {
        ui.global::<Nav>().set_route("local".into());
    }

    // Services.
    ui.global::<Toasts>().on_act(|id| {
        let f = app().toast_actions.borrow_mut().remove(&id);
        dismiss_toast(id);
        if let Some(f) = f {
            f();
        }
    });
    ui.global::<Toasts>().on_dismiss(dismiss_toast);
    let m = ui.global::<Menu>();
    m.on_close(close_menu);
    m.on_activate(|id| {
        let h = app().menu.borrow().as_ref().map(|h| h.on.clone());
        close_menu();
        if let Some(f) = h {
            f(&id);
        }
    });
    m.on_rate(|n| {
        let h = app().menu.borrow().as_ref().and_then(|h| h.rate.clone());
        close_menu();
        if let Some(f) = h {
            f(n);
        }
    });
    m.on_open_sub(|id, _i| {
        let a = app();
        let h = a.menu.borrow().as_ref().and_then(|h| h.sub.clone());
        if let Some(f) = h {
            let entries = f(&id);
            let ui = a.ui();
            let m = ui.global::<Menu>();
            m.set_sub_entries(ModelRc::new(VecModel::from(entries)));
            m.set_sub_open(true);
        }
    });
    ui.global::<Prompt>().on_done(|ok, v| {
        let a = app();
        a.ui().global::<Prompt>().set_open(false);
        let f = a.prompt.borrow_mut().take();
        if let Some(f) = f {
            let v = v.trim().to_string();
            f(if ok && (!v.is_empty() || a.ui().global::<Prompt>().get_confirm()) { Some(v) } else { None });
        }
    });
    let d = ui.global::<Dnd>();
    d.on_drop(|t| {
        drop_on(&t);
        super::queue::drag_done();
        bump();
    });
    d.on_cancel(|| {
        let a = app();
        a.st.borrow_mut().drag = None;
        a.ui().global::<Dnd>().set_active(false);
        super::queue::drag_done();
        bump();
    });

    // Layout.
    push_layout();
    u.on_toggle_panel(|id| toggle_panel(&id));
    u.on_close_panel(|id| {
        if let Some(p) = app().st.borrow_mut().layout.panels.get_mut(id.as_str()) {
            p.open = false;
        }
        layout_changed();
    });
    u.on_dock_panel(|id, place, order| {
        app().st.borrow_mut().layout.move_to(&id, &place, Some(order), None);
        layout_changed();
    });
    u.on_float_panel(|id, x, y| {
        {
            let a = app();
            let mut st = a.st.borrow_mut();
            let rect = (x >= 0.0 && y >= 0.0).then_some((x, y));
            st.layout.move_to(&id, "float", None, rect);
        }
        layout_changed();
    });
    u.on_set_float_rect(|id, x, y, w, h| {
        if let Some(p) = app().st.borrow_mut().layout.panels.get_mut(id.as_str()) {
            p.float = (x, y, w, h);
        }
        layout_changed();
    });
    u.on_set_region(|side, px| {
        {
            let a = app();
            let mut st = a.st.borrow_mut();
            if side == "left" {
                st.layout.left = px;
            } else {
                st.layout.right = px;
            }
        }
        let a = app();
        let ui = a.ui();
        if side == "left" {
            ui.global::<Ui>().set_left_w(px);
        } else {
            ui.global::<Ui>().set_right_w(px);
        }
        a.st.borrow().layout.save();
    });
    u.on_set_panel_height(|id, px| {
        if let Some(p) = app().st.borrow_mut().layout.panels.get_mut(id.as_str()) {
            p.height = px;
        }
        layout_changed();
    });
    u.on_set_nav_mode(|m| {
        app().st.borrow_mut().layout.nav_mode = m.to_string();
        layout_changed();
    });

    // Sidebar.
    push_nav();
    u.on_nav_click(|k| {
        let ui = app().ui();
        ui.global::<Nav>().invoke_navigate(k);
    });
    u.on_nav_move(|k, to| {
        let shown = shown_nav();
        let a = app();
        {
            let mut st = a.st.borrow_mut();
            let Some(from) = shown.iter().position(|x| x.as_str() == k.as_str()) else { return };
            let mut next = shown.clone();
            let item = next.remove(from);
            next.insert((to.max(0) as usize).min(next.len()), item);
            // Pages not shown right now (no server, DJ off) keep their place at the end.
            let hidden: Vec<String> = st.nav_order.iter().filter(|x| !next.contains(x)).cloned().collect();
            next.extend(hidden);
            st.nav_order = next;
            crate::prefs::set_json("blackbird-nav-order", &json!(st.nav_order));
        }
        push_nav();
    });
    u.on_playlist_menu(|id, x, y| super::library::playlist_menu(&id, x, y));

    // Top bar.
    u.on_search_edited(|q| search_edited(q.to_string()));
    u.on_search_focused(|| super::library::warm_search());
    u.on_search_escape(|| {
        let a = app();
        let ui = a.ui();
        ui.global::<Ui>().set_search_text("".into());
        search_edited(String::new());
    });
    u.on_analyse_stop({
        let core = ctx.core.clone();
        move || cmd::analyse_cancel(&core)
    });
    // The "Update to …" pill: Settings, scrolled to Updates.
    u.on_open_update(|| app().ui().global::<Nav>().invoke_navigate_to("settings".into(), "updates".into()));
    u.on_open_key_wheel(open_key_wheel);
    u.on_front_panel(|id| front_panel(&id));
    u.on_key(|t, c, al, s| key(&t, c, al, s));
    // The search box shows the search you're on (and empties when you leave it).
    u.on_route_changed(|route, param| {
        let a = app();
        let ui = a.ui();
        let u = ui.global::<Ui>();
        if route == "search" {
            if u.get_search_text() != param {
                u.set_search_text(param.clone());
            }
        } else if !u.get_search_text().is_empty() {
            u.set_search_text("".into());
        }
        super::library::route_changed(&route, &param);
    });

    // Login.
    let l = ui.global::<Login>();
    l.on_submit(|| {
        let a = app();
        let ui = a.ui();
        let l = ui.global::<Login>();
        let (url, user, pass) = (l.get_url().to_string(), l.get_user().to_string(), l.get_password().to_string());
        l.set_busy(true);
        l.set_error("".into());
        let core = a.core().clone();
        spawn(async move { cmd::login(&core, url, user, pass).await }, |r| {
            let a = app();
            let ui = a.ui();
            let l = ui.global::<Login>();
            l.set_busy(false);
            match r {
                Ok(_) => {
                    crate::prefs::set("blackbird-local-only", "0");
                    set_server(true);
                    ui.global::<Ui>().set_logged_in(true);
                    refresh_playlists(|| {});
                    ui.global::<Nav>().invoke_navigate("home".into());
                    super::library::route_changed("home", "");
                }
                Err(e) => l.set_error(e.into()),
            }
        });
    });
    l.on_local_only(|| {
        crate::prefs::set("blackbird-local-only", "1");
        let ui = app().ui();
        ui.global::<Ui>().set_logged_in(true);
        ui.global::<Nav>().invoke_navigate("local".into());
    });

    // Backend events.
    let hub = &ctx.hub;
    hub.on("toast", |v| {
        if let Some(t) = v.as_str() {
            toast(t);
        }
    });
    {
        let n: Net = serde_json::to_value(cmd::network_state()).ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        set_net(n, false);
    }
    hub.on("network", |v| {
        if let Ok(n) = serde_json::from_value::<Net>(v.clone()) {
            set_net(n, true);
        }
    });
    let last_dl: Rc<RefCell<DlStatus>> = Default::default();
    hub.on("downloads", move |v| {
        let Ok(now) = serde_json::from_value::<DlStatus>(v.clone()) else { return };
        let a = app();
        let n = going(&now);
        a.st.borrow_mut().dl_going = n;
        a.ui().global::<Ui>().set_downloads_active(n as i32);
        let was = std::mem::replace(&mut *last_dl.borrow_mut(), now);
        let now = last_dl.borrow();
        if going(&was) > 0 && n == 0 {
            let failed = now.items.iter().filter(|p| p.state == "error").count();
            let done = was.total.saturating_sub(was.items.iter().filter(|p| p.state == "error").count());
            if failed > 0 {
                toast_action(format!("Downloads finished · {failed} failed"), "See why", || app().ui().global::<Nav>().invoke_navigate("downloads".into()));
            } else if was.done + 1 >= was.total && done > 0 {
                toast(if done == 1 { "Download finished".to_string() } else { format!("{done} downloads finished") });
            }
        }
        if now.disk_full && !was.disk_full {
            toast_action("Downloads paused: the disk is full", "Downloads", || app().ui().global::<Nav>().invoke_navigate("downloads".into()));
        }
        drop(now);
        push_nav();
    });
    hub.on("downloads-changed", |_| refresh_downloads());
    refresh_downloads();
    hub.on("analyse", |v| {
        let a = app();
        let ui = a.ui();
        let u = ui.global::<Ui>();
        let running = v.get("running").and_then(Value::as_bool).unwrap_or(false);
        let total = v.get("total").and_then(Value::as_u64).unwrap_or(0);
        if !running || total == 0 {
            u.set_analyse_text("".into());
            return;
        }
        let done = v.get("done").and_then(Value::as_u64).unwrap_or(0);
        let failed = v.get("failed").and_then(Value::as_u64).unwrap_or(0);
        u.set_analyse_text(format!("Analysing {}/{}{}", (done + 1).min(total), total, if failed > 0 { format!(" · {failed} failed") } else { String::new() }).into());
        u.set_analyse_tip(v.get("current").and_then(Value::as_str).map(|c| format!("Now: {c}")).unwrap_or_default().into());
        // New BPM / key results: lists with DJ columns look again every 25 tracks.
        if done % 25 == 0 {
            super::library::info_changed();
        }
    });
    hub.on("update-available", |v| {
        let ver = v.pointer("/latest/version").and_then(Value::as_str).unwrap_or("").to_string();
        let a = app();
        let ui = a.ui();
        let u = ui.global::<Ui>();
        let had = !u.get_update_version().is_empty();
        u.set_update_version(ver.as_str().into());
        if !had && !ver.is_empty() {
            toast_action(format!("Blackbird {ver} is available"), "See what's new", || app().ui().global::<Nav>().invoke_navigate("settings".into()));
        }
    });
    hub.on("update-installed", |v| toast(format!("Installed Blackbird {}. Restarting…", v.as_str().unwrap_or(""))));
    hub.on("peq-devices", |v| {
        let has = v.get("devices").and_then(Value::as_array).is_some_and(|d| !d.is_empty());
        let ui = app().ui();
        ui.global::<Ui>().set_dac_present(has);
        ui.global::<crate::Player>().set_dac_present(has);
    });
    {
        let has = serde_json::to_value(ctx.peq.status()).ok().and_then(|v| v.get("devices").and_then(Value::as_array).map(|d| !d.is_empty())).unwrap_or(false);
        u.set_dac_present(has);
        ui.global::<crate::Player>().set_dac_present(has);
    }
    refresh_playlists(|| {});
    u.set_ready(true);
}
