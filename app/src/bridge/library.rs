//! The library pages (views/Library.tsx and friends): what they load, and the lists, cards and
//! menus they share. Big lists live here; the views ask for the rows they show.

pub mod fetch;
pub mod fuzzy;
pub mod lists;
pub mod menu;
pub mod mixes;
pub mod model;
pub mod pages;
pub mod playlists;
pub mod shelf;

use std::cell::Cell;
use std::sync::Arc;

use serde_json::{json, Value};
use slint::ComponentHandle;

use blackbird_core::commands as cmd;

use self::model::{songs, T};
use super::shell::{self, api, app, bump, toast};
use crate::ctx::Ctx;
use crate::{AppWindow, Lib};

// ---------------------------------------------------------------- small shared things

thread_local! {
    static SEED: Cell<u64> = Cell::new(
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0x9e3779b97f4a7c15) | 1,
    );
}

/// A random number (xorshift; good enough for shuffling).
pub fn rand() -> u64 {
    SEED.with(|s| {
        let mut x = s.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        s.set(x);
        x
    })
}

pub fn shuffle<X>(v: &mut [X]) {
    for i in (1..v.len()).rev() {
        let j = (rand() % (i as u64 + 1)) as usize;
        v.swap(i, j);
    }
}

/// Shuffle and play: a random order that, where the songs are analysed, is arranged so each
/// transition is close in tempo and key.
pub fn play_shuffled(mut list: Vec<T>, limit: Option<usize>) {
    shuffle(&mut list);
    if let Some(n) = limit {
        list.truncate(n);
    }
    let core = app().core().clone();
    let s = songs(&list);
    shell::blocking(
        {
            let core = core.clone();
            move || cmd::flow_order(&core, s)
        },
        move |ordered| cmd::play_queue(&core, ordered, 0, Some(false)),
    );
}

/// Start a station: one of `seeds` plays now and radio builds a queue of similar music.
pub fn start_radio(seeds: Vec<T>) {
    if seeds.is_empty() {
        return;
    }
    let seed = seeds[(rand() % seeds.len() as u64) as usize].clone();
    let core = app().core().clone();
    cmd::play_queue(&core, vec![seed.to_song()], 0, None);
    cmd::set_auto(&core, true);
    // Several seeds (an album, an artist's top songs): the station is built around all of them.
    let anchor = if seeds.len() > 1 { seeds.iter().map(|s| s.to_song()).collect() } else { Vec::new() };
    cmd::radio_station(&core, anchor);
}

/// Rate a song on the server (1–5; 0 clears). Shown at once; put back if the server says no.
pub fn rate(id: &str, n: u8) {
    if id.is_empty() || model::is_local(id) {
        return;
    }
    let before = app().st.borrow().ratings.get(id).copied();
    app().st.borrow_mut().ratings.insert(id.to_string(), n);
    bump();
    let id2 = id.to_string();
    api("setRating", json!({ "id": id, "rating": n }), move |r| {
        if let Err(e) = r {
            let a = app();
            let mut st = a.st.borrow_mut();
            match before {
                Some(b) => st.ratings.insert(id2, b),
                None => st.ratings.remove(&id2),
            };
            drop(st);
            bump();
            toast(format!("Couldn't save rating: {e}"));
        }
    });
}

/// Escape: clear a list's selection.
pub fn select_none_key() -> bool {
    lists::select_none()
}

pub fn playlist_menu(id: &str, x: f32, y: f32) {
    let name = app().st.borrow().playlists.iter().find(|p| p.0 == id).map(|p| p.1.clone()).unwrap_or_default();
    menu::open(x, y, menu::Target { playlist: Some((id.to_string(), name)), ..Default::default() });
}

/// New BPM / key results arrived.
pub fn info_changed() {
    lists::forget_info();
}

pub fn downloads_changed() {
    pages::downloads_changed();
}

pub fn favorites_changed() {
    pages::favorites_changed();
}

pub fn playlist_contents_changed(id: &str) {
    pages::playlist_changed(id);
}

/// The sidebar's playlist list was refreshed: the Playlists page shows the same.
pub fn playlists_changed(v: &Value) {
    let cards: Vec<lists::Card> = v
        .pointer("/playlists/playlist")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(lists::Card::playlist)
                .filter(|c| c.title != blackbird_core::infosync::PLAYLIST_NAME && !blackbird_core::infosync::OLD_PLAYLIST_NAMES.contains(&c.title.as_str()))
                .collect()
        })
        .unwrap_or_default();
    let n = cards.len();
    lists::set_cards("playlists", cards);
    let ui = app().ui();
    let p = ui.global::<crate::Playlists>();
    p.set_count(n as i32);
    p.set_loading(false);
}

/// The search box got focus: start loading the search index so the first search is quick.
pub fn warm_search() {
    pages::warm_search();
}

pub fn route_changed(route: &str, param: &str) {
    pages::route_changed(route, param);
}

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    let lib = ui.global::<Lib>();
    lists::install(&lib);
    shelf::install(ui);
    {
        let core = ctx.core.clone();
        lib.on_analyse(move |which| {
            let list = list_for(&which);
            if list.is_empty() {
                return;
            }
            let n = list.len();
            cmd::analyse_songs(&core, songs(&list));
            toast(format!("Analysing {n} tracks for BPM and key…"));
        });
    }
    lib.on_tempo_check(|which| {
        let list = list_for(&which);
        if !list.is_empty() {
            super::dj::tempo_check(Some(songs(&list)));
        }
    });
    ctx.hub.on("track-info-synced", |_| info_changed());
    pages::install(ui, ctx);
    mixes::install(ui, ctx);
    // The first page (the shell announced it before anyone listened).
    shell::later(0, || {
        let ui = app().ui();
        let nav = ui.global::<crate::Nav>();
        route_changed(&nav.get_route(), &nav.get_param());
    });
}

/// The songs a page's "Analyse" / "Check tempos" button is about.
fn list_for(which: &str) -> Vec<T> {
    match which {
        "songs" => lists::shown("songs"),
        "detail" => lists::all("detail"),
        "artist" => (0..ui_disco_count()).flat_map(|i| lists::all(&format!("disco:{i}"))).collect(),
        other => lists::all(other),
    }
}

fn ui_disco_count() -> usize {
    app().ui().global::<crate::Disco>().get_count().max(0) as usize
}
