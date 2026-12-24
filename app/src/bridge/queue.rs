//! The queue panel (QueueList.tsx): the "queue" event's songs kept here, rows built as they
//! scroll into view; selection, reordering, removing, saving, replanning.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::Value;
use slint::{ComponentHandle, ModelRc, VecModel};

use blackbird_core::commands as cmd;
use blackbird_core::player::Song;

use super::library::model::{bpm_distance, camelot, fmt_time, key_color, key_fit, Track, T};
use super::shell::{self, app, bump, cover, toast, DragLoad};
use crate::ctx::Ctx;
use crate::{AppWindow, ArtistCount, Queue, QueueRow};

#[derive(Deserialize, Default, Clone, Copy)]
struct Info {
    bpm: Option<f64>,
    key: Option<(u8, bool)>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct QueueEv {
    queue: Vec<Value>,
    track_info: BTreeMap<String, Info>,
}

#[derive(Default)]
struct QState {
    tracks: Vec<T>,
    info: BTreeMap<String, Info>,
    /// Selected positions.
    sel: BTreeSet<usize>,
    anchor: Option<usize>,
    /// Rows being dragged (dimmed).
    dragging: BTreeSet<usize>,
    index: Option<usize>,
    last_removal: Option<std::time::Instant>,
}

thread_local! {
    static Q: RefCell<QState> = RefCell::new(QState::default());
}

/// The queue's song at `i`.
pub fn track_at(i: usize) -> Option<T> {
    Q.with(|q| q.borrow().tracks.get(i).cloned())
}

pub fn len() -> usize {
    Q.with(|q| q.borrow().tracks.len())
}

fn ui_queue<R>(f: impl FnOnce(&Queue) -> R) -> R {
    let ui = app().ui();
    let q = ui.global::<Queue>();
    f(&q)
}

fn push_meta() {
    let (n, total, sel, idx) = Q.with(|q| {
        let q = q.borrow();
        (q.tracks.len(), q.tracks.iter().map(|t| t.duration as f64).sum::<f64>(), q.sel.len(), q.index)
    });
    ui_queue(|u| {
        u.set_count(n as i32);
        u.set_summary(format!("{} tracks · {}", n, fmt_time(total)).into());
        u.set_selected(sel as i32);
        u.set_current(idx.map(|i| i as i32).unwrap_or(-1));
        u.set_ver(u.get_ver().wrapping_add(1));
    });
}

fn set_queue(ev: QueueEv) {
    let tracks: Vec<T> = ev.queue.iter().filter_map(Track::from_value).map(Rc::new).collect();
    Q.with(|q| {
        let mut q = q.borrow_mut();
        // Selections that no longer exist go (positions kept only if the same song is there).
        let old = std::mem::replace(&mut q.tracks, tracks);
        let keep: BTreeSet<usize> = q.sel.iter().copied().filter(|&i| old.get(i).zip(q.tracks.get(i)).is_some_and(|(a, b)| a.id == b.id)).collect();
        q.sel = keep;
        q.info = ev.track_info;
        q.dragging.clear();
    });
    push_meta();
    // The now-playing panel's "up next" reads the queue.
    super::player::poke();
}

fn set_index(i: Option<usize>) {
    let changed = Q.with(|q| {
        let mut q = q.borrow_mut();
        let c = q.index != i;
        q.index = i;
        c
    });
    if changed {
        push_meta();
        ui_queue(|u| u.set_follow(u.get_follow().wrapping_add(1)));
    }
}

fn row(i: usize, px: i32) -> QueueRow {
    let a = app();
    let (dj, now_key, now_bpm, decks, auto, active) = {
        let st = a.st.borrow();
        let p = super::player::with_pv(|p| {
            let ids: Vec<Option<String>> = (0..2).map(|d| p.deck_songs.get(d).and_then(|s| s.as_ref()).and_then(|s| s.get("id")).and_then(Value::as_str).map(String::from)).collect();
            (ids, p.auto, p.active, p.automix.clone())
        });
        (st.dj, st.now_key, st.now_bpm, p.0, p.1, p.2)
    };
    let plan = super::player::with_pv(|p| if p.auto { p.automix.clone() } else { None });
    Q.with(|q| {
        let q = q.borrow();
        let Some(t) = q.tracks.get(i) else { return QueueRow::default() };
        let info = q.info.get(&*t.id).copied().unwrap_or_default();
        let idx = q.index;
        let cur = idx == Some(i);
        let mut r = QueueRow {
            title: t.title.to_string().into(),
            artist: t.artist.to_string().into(),
            artist_id: t.artist_id.to_string().into(),
            dur: fmt_time(t.duration as f64).into(),
            current: cur,
            past: idx.is_some_and(|x| i < x),
            selected: q.sel.contains(&i),
            dragging: q.dragging.contains(&i),
            ..Default::default()
        };
        if let Some(img) = cover(&t.cover, px) {
            r.cover = img;
            r.has_cover = true;
        }
        let _ = dj;
        if let Some(b) = info.bpm {
            r.bpm = format!("{}", b.round() as i64).into();
            r.bpm_far = !cur && now_bpm > 0.0 && bpm_distance(b, now_bpm) > 0.16;
        }
        if let Some((tonic, minor)) = info.key {
            r.key = camelot(tonic, minor).into();
            r.key_color = key_color(tonic, minor);
            r.key_fit = if cur { 0 } else { key_fit((tonic, minor), now_key) };
        }
        // A deck chip where it's loaded (with Auto DJ on, only on the live deck).
        r.deck_a = decks.first().and_then(|d| d.as_deref()) == Some(&*t.id) && (active == 0 || !auto);
        r.deck_b = decks.get(1).and_then(|d| d.as_deref()) == Some(&*t.id) && (active == 1 || !auto);
        if auto && idx.is_some_and(|x| i == x + 1) {
            let mixing = a.core().engine.lock().snapshot().mix_progress.is_some();
            match &plan {
                Some(p) => {
                    r.next = if mixing { "mixing in".into() } else if let Some(o) = p.out_at { format!("mix at {}", fmt_time(o)).into() } else { "next".into() };
                    let style = match p.style.as_str() {
                        "BassSwap" => "bass swap".to_string(),
                        "Stems" => "stem blend".to_string(),
                        s => s.to_lowercase(),
                    };
                    r.next_tip = format!(
                        "Auto DJ: {} {} over {} s{}, in from {}{}",
                        if p.sync { "beat-matched" } else { "quick" },
                        style,
                        p.secs.round(),
                        p.out_at.map(|o| format!(", mixing out at {}", fmt_time(o))).unwrap_or_default(),
                        fmt_time(p.in_at),
                        if p.reason.is_empty() { String::new() } else { format!(" ({})", p.reason) }
                    )
                    .into();
                }
                None => r.next = if mixing { "mixing in".into() } else { "next".into() },
            }
        }
        r
    })
}

fn selected() -> Vec<usize> {
    Q.with(|q| q.borrow().sel.iter().copied().collect())
}

fn removable() -> Vec<usize> {
    Q.with(|q| {
        let q = q.borrow();
        q.sel.iter().copied().filter(|&i| Some(i) != q.index).collect()
    })
}

fn clear_sel() {
    Q.with(|q| q.borrow_mut().sel.clear());
    push_meta();
}

fn remove_many(ix: Vec<usize>) {
    if ix.is_empty() {
        return;
    }
    Q.with(|q| q.borrow_mut().last_removal = Some(std::time::Instant::now()));
    cmd::queue_remove_many(app().core(), ix);
    clear_sel();
}

/// Delete / Backspace in the window: remove the selected queue rows.
pub fn remove_selected_key() -> bool {
    if selected().is_empty() {
        return false;
    }
    remove_many(removable());
    true
}

pub fn select_none_key() -> bool {
    if selected().is_empty() {
        return false;
    }
    clear_sel();
    true
}

fn songs_at(ix: &[usize]) -> Vec<T> {
    Q.with(|q| {
        let q = q.borrow();
        ix.iter().filter_map(|&i| q.tracks.get(i).cloned()).collect()
    })
}

fn menu(i: usize, x: f32, y: f32) {
    let (sel, idx) = Q.with(|q| (q.borrow().sel.clone(), q.borrow().index));
    if !sel.contains(&i) {
        Q.with(|q| {
            let mut q = q.borrow_mut();
            q.sel = BTreeSet::from([i]);
            q.anchor = Some(i);
        });
        push_meta();
    }
    let all: Vec<usize> = if sel.contains(&i) { sel.iter().copied().collect() } else { vec![i] };
    let ix: Vec<usize> = all.iter().copied().filter(|&j| Some(j) != idx).collect();
    let songs = songs_at(if ix.is_empty() { &all } else { &ix });
    super::library::menu::open(
        x,
        y,
        super::library::menu::Target { songs, queue: if ix.is_empty() { None } else { Some(ix) }, ..Default::default() },
    );
}

fn save_as() {
    let n = len();
    let today = chrono_like_today();
    shell::prompt_text("Save queue as playlist", &format!("Queue {today}"), "Save", move |name| {
        let Some(name) = name else { return };
        let songs = Q.with(|q| q.borrow().tracks.clone());
        let nm = name.clone();
        super::library::playlists::create(&nm, &songs, move |_| toast(format!("Saved {n} tracks as \"{name}\"")));
    });
}

/// Today's date like the old interface's toLocaleDateString (d/m/yyyy).
fn chrono_like_today() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let days = secs.div_euclid(86400);
    // Civil from days (Howard Hinnant).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{}/{}/{}", d, m, if m <= 2 { y + 1 } else { y })
}

fn load_artists() {
    let (tracks, idx) = Q.with(|q| (q.borrow().tracks.clone(), q.borrow().index));
    let mut by: Vec<(String, Option<String>, String, i32)> = Vec::new();
    for (i, t) in tracks.iter().enumerate() {
        if Some(i) == idx || t.artist.trim().is_empty() {
            continue;
        }
        let k = t.artist.trim().to_lowercase();
        match by.iter_mut().find(|a| a.0 == k) {
            Some(a) => {
                if a.1.as_deref() != Some(&*t.artist_id) {
                    a.1 = None;
                }
                a.3 += 1;
            }
            None => by.push((k, (!t.artist_id.is_empty()).then(|| t.artist_id.to_string()), t.artist.trim().to_string(), 1)),
        }
    }
    by.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.2.to_lowercase().cmp(&b.2.to_lowercase())));
    let v: Vec<ArtistCount> = by.into_iter().map(|(_, id, name, n)| ArtistCount { id: id.unwrap_or_default().into(), name: name.into(), n }).collect();
    ui_queue(|u| u.set_artists(ModelRc::new(VecModel::from(v))));
}

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    let q = ui.global::<Queue>();
    // What's queued now (the "queue" event only comes when it changes).
    let pv = ctx.core.player_view();
    let info: BTreeMap<String, Info> = serde_json::to_value(&pv.track_info).ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    set_queue(QueueEv { queue: pv.queue.iter().filter_map(|s| serde_json::to_value(s).ok()).collect(), track_info: info });
    set_index(pv.index);
    ctx.hub.on("queue", |v| {
        if let Ok(ev) = serde_json::from_value::<QueueEv>(v.clone()) {
            set_queue(ev);
        }
    });
    ctx.hub.on("player", |v| {
        set_index(v.get("index").and_then(Value::as_u64).map(|i| i as usize));
        bump();
    });

    q.on_row(|i, px, _| row(i.max(0) as usize, px));
    q.on_click(|i, ctrl, shift| {
        let i = i as usize;
        Q.with(|q| {
            let mut q = q.borrow_mut();
            if shift && q.anchor.is_some() {
                let a = q.anchor.unwrap();
                if !ctrl {
                    q.sel.clear();
                }
                for j in a.min(i)..=a.max(i) {
                    q.sel.insert(j);
                }
            } else if ctrl {
                if !q.sel.remove(&i) {
                    q.sel.insert(i);
                }
                q.anchor = Some(i);
            } else {
                if q.sel.len() == 1 && q.sel.contains(&i) {
                    q.sel.clear();
                } else {
                    q.sel = BTreeSet::from([i]);
                }
                q.anchor = Some(i);
            }
        });
        push_meta();
        app().ui().global::<crate::KeyFocus>().invoke_release();
    });
    {
        let core = ctx.core.clone();
        q.on_play(move |i| {
            // Not right after a removal moved another track under the pointer.
            if Q.with(|q| q.borrow().last_removal.is_some_and(|t| t.elapsed().as_millis() < 800)) {
                return;
            }
            cmd::play_index(&core, i as usize);
        });
    }
    {
        let core = ctx.core.clone();
        q.on_remove(move |i| {
            Q.with(|q| q.borrow_mut().last_removal = Some(std::time::Instant::now()));
            cmd::queue_remove(&core, i as usize);
        });
    }
    q.on_menu(|i, x, y| menu(i as usize, x, y));
    q.on_drag(|i| {
        let i = i as usize;
        let s = selected();
        let ix = if s.contains(&i) { s } else { vec![i] };
        let Some(t) = track_at(i) else { return };
        Q.with(|q| q.borrow_mut().dragging = ix.iter().copied().collect());
        push_meta();
        shell::begin_drag(DragLoad::Queue(ix, t));
    });
    {
        let core = ctx.core.clone();
        q.on_play_next(move || {
            cmd::queue_move_many(&core, selected(), None);
            clear_sel();
        });
    }
    {
        let core = ctx.core.clone();
        q.on_to_end(move || {
            cmd::queue_move_many(&core, selected(), Some(len()));
            clear_sel();
        });
    }
    q.on_remove_selected(|| remove_many(removable()));
    q.on_more(|x, y| {
        // The same menu as a right-click on the selection: moving and removing included (in a
        // narrow panel the bar has no room for those by name). The playing row stays where it is.
        let all = selected();
        let idx = Q.with(|q| q.borrow().index);
        let ix: Vec<usize> = all.iter().copied().filter(|&j| Some(j) != idx).collect();
        let songs = songs_at(if ix.is_empty() { &all } else { &ix });
        super::library::menu::open(x, y, super::library::menu::Target { songs, queue: if ix.is_empty() { None } else { Some(ix) }, ..Default::default() });
    });
    q.on_actions(|x, y| {
        let ui = app().ui();
        let q = ui.global::<Queue>();
        let mut e = Vec::new();
        if q.get_server() {
            e.push(shell::item("save", "Save as playlist", ""));
        }
        e.push(shell::item("replan", "Replan for mixing", ""));
        e.push(shell::item("shuffle", "Shuffle rest", ""));
        if q.get_current() > 0 {
            e.push(shell::item("played", "Clear played", ""));
        }
        e.push(shell::sep());
        e.push(shell::danger(shell::item("clear", "Clear", "")));
        let on = std::rc::Rc::new(|id: &str| {
            let ui = app().ui();
            let q = ui.global::<Queue>();
            match id {
                "save" => q.invoke_save(),
                "replan" => q.invoke_replan(),
                "shuffle" => q.invoke_shuffle_rest(),
                "played" => q.invoke_clear_played(),
                "clear" => q.invoke_clear(),
                _ => {}
            }
        });
        shell::open_menu(x, y, "", "", e, 0, shell::MenuHandlers { on, rate: None, sub: None });
    });
    q.on_select_none(clear_sel);
    q.on_save(save_as);
    {
        let core = ctx.core.clone();
        q.on_replan(move || {
            let c = core.clone();
            shell::blocking(move || cmd::queue_replan(&c), |r| {
                toast(if r.planned {
                    "Queue replanned for smooth mixing".to_string()
                } else if r.analysing > 0 {
                    format!("Analysing {} new song{} first. The queue is replanned when that's done", r.analysing, if r.analysing == 1 { "" } else { "s" })
                } else {
                    "Nothing to replan yet: add a few more songs".to_string()
                })
            });
        });
    }
    {
        let core = ctx.core.clone();
        q.on_shuffle_rest(move || cmd::queue_shuffle_upcoming(&core));
    }
    {
        let core = ctx.core.clone();
        q.on_clear_played(move || cmd::queue_clear_played(&core));
    }
    {
        let core = ctx.core.clone();
        q.on_clear(move || cmd::queue_clear(&core));
    }
    q.on_load_artists(load_artists);
    {
        let core = ctx.core.clone();
        q.on_remove_artist(move |id, name| {
            let n = cmd::queue_remove_artist(&core, (!id.is_empty()).then(|| id.to_string()), Some(name.to_string()));
            toast(format!("Removed {n} song{} by {name}", if n == 1 { "" } else { "s" }));
            later_artists();
        });
    }
    let _: Option<Song> = None;
}

/// A drag of queue rows ended (dropped or cancelled).
pub fn drag_done() {
    if Q.with(|q| !q.borrow().dragging.is_empty()) {
        Q.with(|q| q.borrow_mut().dragging.clear());
        push_meta();
    }
}

fn later_artists() {
    shell::later(50, load_artists);
}
