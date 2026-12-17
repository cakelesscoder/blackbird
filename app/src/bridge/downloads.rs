//! The Downloads page (views/Downloads.tsx): what's downloading, and everything saved, by album
//! and playlist. While you're offline it's the library: server pages land here (an album or
//! playlist opens its download; a search searches the downloads).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use blackbird_core::commands as cmd;
use blackbird_core::player::Song;

use super::library::lists::{self, Opts};
use super::library::model::{Track, T};
use super::shell::{self, app, blocking, confirm, cover_then, open_menu, spawn, toast, MenuHandlers};
use crate::ctx::Ctx;
use crate::{AppWindow, CardData, Detail, Dl, DlBtn, DlCard, DlRow, Nav, Ui};

#[derive(Default)]
struct St {
    status: Value,
    collections: Vec<Value>,
    /// Song id -> (song, quality).
    entries: HashMap<String, (Value, String)>,
    order: Vec<String>,
    storage: Value,
    query: String,
    open: String,
    cards: Option<Rc<VecModel<DlCard>>>,
    covers_for: Vec<String>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

fn g<R>(f: impl FnOnce(&Dl) -> R) -> R {
    let ui = app().ui();
    let d = ui.global::<Dl>();
    f(&d)
}

fn fmt_bytes(n: u64) -> String {
    super::settings::util::fmt_bytes(n)
}

fn fmt_duration(secs: f64) -> String {
    let m = (secs / 60.0).round() as u64;
    if m >= 60 {
        format!("{} hr {} min", m / 60, m % 60)
    } else {
        format!("{m} min")
    }
}

fn fmt_speed(b: f64) -> String {
    if b >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", b / 1024.0 / 1024.0)
    } else {
        format!("{} KB/s", (b / 1024.0).round().max(1.0))
    }
}

fn fmt_eta(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        String::new()
    } else if secs < 60.0 {
        "under a minute".into()
    } else if secs < 3600.0 {
        format!("about {} min", (secs / 60.0).round())
    } else {
        format!("about {} hr {} min", (secs / 3600.0).floor(), ((secs % 3600.0) / 60.0).round())
    }
}

pub fn quality_label(q: &str) -> String {
    match q {
        "original" => "Original".into(),
        "auto" => "Auto".into(),
        q => format!("MP3 {q}"),
    }
}

/// Is the Downloads view on screen? (The shell shows it for "downloads", and for library pages
/// while offline.)
fn showing() -> bool {
    let ui = app().ui();
    let route = ui.global::<Nav>().get_route();
    let u = ui.global::<Ui>();
    route == "downloads"
        || (u.get_server()
            && u.get_offline()
            && matches!(route.as_str(), "home" | "albums" | "songs" | "genres" | "eras" | "artists" | "artist" | "album" | "playlists" | "playlist" | "favorites" | "search"))
}

fn song_of(v: &Value) -> Option<Song> {
    serde_json::from_value(v.clone()).ok()
}

fn tracks(ids: &[String]) -> Vec<T> {
    ST.with(|s| {
        let s = s.borrow();
        ids.iter().filter_map(|id| s.entries.get(id)).filter_map(|(v, _)| song_of(v)).map(|song| Rc::new(Track::from_song(&song))).collect()
    })
}

fn songs_of(ids: &[String]) -> Vec<Song> {
    ST.with(|s| {
        let s = s.borrow();
        ids.iter().filter_map(|id| s.entries.get(id)).filter_map(|(v, _)| song_of(v)).collect()
    })
}

fn all_ids() -> Vec<String> {
    ST.with(|s| s.borrow().order.clone())
}

fn collection(key: &str) -> Option<Value> {
    ST.with(|s| s.borrow().collections.iter().find(|c| c.get("key").and_then(Value::as_str) == Some(key)).cloned())
}

fn ids_of(c: &Value) -> Vec<String> {
    c.get("song_ids").and_then(Value::as_array).into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect()
}

// ---------------------------------------------------------------- loading

fn refresh() {
    let core = app().core().clone();
    let core2 = core.clone();
    blocking(
        move || {
            let entries = cmd::list_downloads(&core);
            let cols: Vec<Value> = cmd::download_collections(&core).iter().map(|c| serde_json::to_value(c).unwrap_or(Value::Null)).collect();
            let status = serde_json::to_value(cmd::download_progress(&core)).unwrap_or(Value::Null);
            let list: Vec<(String, Value, String)> = entries.iter().map(|e| (e.song.id.clone(), serde_json::to_value(&e.song).unwrap_or(Value::Null), e.quality.clone())).collect();
            (list, cols, status)
        },
        |(list, cols, status)| {
            ST.with(|s| {
                let mut s = s.borrow_mut();
                s.order = list.iter().map(|x| x.0.clone()).collect();
                s.entries = list.into_iter().map(|(id, v, q)| (id, (v, q))).collect();
                s.collections = cols;
                s.status = status;
            });
            render();
        },
    );
    // Disk use and free space can take a moment (it adds up the folder): shown when ready.
    blocking(move || serde_json::to_value(cmd::downloads_storage(&core2)).unwrap_or(Value::Null), |storage| {
        ST.with(|s| s.borrow_mut().storage = storage);
        render_summary();
    });
}

fn render() {
    let a = app();
    let ui = a.ui();
    let u = ui.global::<Ui>();
    let (offline, forced, server) = (u.get_offline(), u.get_offline_forced(), u.get_server());
    let (n, secs, used, free, synced) = ST.with(|s| {
        let s = s.borrow();
        let secs: f64 = s.entries.values().map(|(v, _)| v.get("duration").and_then(Value::as_f64).unwrap_or(0.0)).sum();
        let synced = s.collections.iter().any(|c| c.get("sync").and_then(Value::as_bool).unwrap_or(false));
        (s.entries.len(), secs, s.storage.get("used").and_then(Value::as_u64).unwrap_or(0), s.storage.get("free").and_then(Value::as_u64), synced)
    });
    let _ = (n, secs, used, free);
    render_summary();
    g(|d| {
        d.set_title(if offline { "Your offline library" } else { "Downloads" }.into());
        d.set_offline(offline);
        d.set_forced(forced);
        d.set_server(server);
        d.set_has_songs(n > 0);
        d.set_can_sync(server && synced && !offline);
    });
    render_activity();
    render_cards();
    render_query();
    render_open();
}

fn render_summary() {
    let (n, secs, used, free) = ST.with(|s| {
        let s = s.borrow();
        let secs: f64 = s.entries.values().map(|(v, _)| v.get("duration").and_then(Value::as_f64).unwrap_or(0.0)).sum();
        (s.entries.len(), secs, s.storage.get("used").and_then(Value::as_u64), s.storage.get("free").and_then(Value::as_u64))
    });
    let mut sum = format!("{n} tracks · {} of music", if secs > 0.0 { fmt_duration(secs) } else { "0 min".into() });
    if let Some(u) = used {
        sum.push_str(&format!(" · {}", fmt_bytes(u)));
    }
    if let Some(f) = free {
        sum.push_str(&format!(" · {} free", fmt_bytes(f)));
    }
    g(|d| d.set_summary(sum.into()));
}

fn render_activity() {
    let (st, names) = ST.with(|s| {
        let s = s.borrow();
        let names: HashMap<String, String> = s.collections.iter().map(|c| (c.get("key").and_then(Value::as_str).unwrap_or("").to_string(), c.get("name").and_then(Value::as_str).unwrap_or("").to_string())).collect();
        (s.status.clone(), names)
    });
    let ui = app().ui();
    let u = ui.global::<Ui>();
    let (net_offline, forced) = (u.get_offline(), u.get_offline_forced());
    let items: Vec<Value> = st.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    let state = |p: &Value| p.get("state").and_then(Value::as_str).unwrap_or("").to_string();
    let failed: Vec<&Value> = items.iter().filter(|p| state(p) == "error").collect();
    let going: Vec<&Value> = items.iter().filter(|p| state(p) != "error" && state(p) != "done").collect();
    let paused = st.get("paused").and_then(Value::as_bool).unwrap_or(false);
    let dl_offline = st.get("offline").and_then(Value::as_bool).unwrap_or(false);
    let disk_full = st.get("disk_full").and_then(Value::as_bool).unwrap_or(false);
    let done = st.get("done").and_then(Value::as_u64).unwrap_or(0) as usize;
    let total = st.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
    let speed = st.get("speed").and_then(Value::as_f64).unwrap_or(0.0);
    let remaining = st.get("remaining").and_then(Value::as_u64).unwrap_or(0);
    let frac_of = |p: &Value| {
        let (r, t) = (p.get("received").and_then(Value::as_u64).unwrap_or(0), p.get("total").and_then(Value::as_u64).unwrap_or(0));
        if t > 0 { (r as f64 / t as f64).min(1.0) } else { 0.0 }
    };
    let partial: f64 = going.iter().map(|p| frac_of(p)).sum();
    let finished = done.saturating_sub(failed.len());
    let denom = total.saturating_sub(failed.len()).max(1);
    let frac = if total > 0 { (finished as f64 + partial) / denom as f64 } else { 0.0 };
    let waiting = paused || dl_offline;
    let running = going.iter().filter(|p| state(p) == "downloading").count();
    let head = if going.is_empty() {
        format!("{} download{} failed", failed.len(), if failed.len() == 1 { "" } else { "s" })
    } else if disk_full {
        "Paused: the disk is full".into()
    } else if paused {
        "Paused".into()
    } else if dl_offline {
        if forced { "Waiting: offline mode is on".into() } else { "Waiting for the connection to come back".into() }
    } else {
        format!("Downloading · {finished} of {} done", total.saturating_sub(failed.len()))
    };
    let mut sub = Vec::new();
    if !going.is_empty() {
        sub.push(format!("{} to go", fmt_bytes(remaining)));
        if !waiting && running > 0 && speed > 0.0 {
            sub.push(fmt_speed(speed));
        }
        let eta = if speed > 1000.0 { fmt_eta(remaining as f64 / speed) } else { String::new() };
        if !waiting && !eta.is_empty() {
            sub.push(format!("{eta} left"));
        }
        if disk_full {
            sub.push("free some space, then resume".into());
        }
        if !failed.is_empty() {
            sub.push(format!("{} failed", failed.len()));
        }
    }
    let fmt_row = |p: &Value| -> DlRow {
        let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let stt = state(p);
        let received = p.get("received").and_then(Value::as_u64).unwrap_or(0);
        let tot = p.get("total").and_then(Value::as_u64).unwrap_or(0);
        let q = s("quality");
        let status = match stt.as_str() {
            "error" => p.get("error").and_then(Value::as_str).unwrap_or("Failed").to_string(),
            "downloading" => format!("{} of {}{}", fmt_bytes(received), if q == "original" { "" } else { "≈ " }, fmt_bytes(tot)),
            "waiting" => {
                if dl_offline {
                    "Waiting for the connection".into()
                } else {
                    format!("{} · trying again{}", p.get("reason").and_then(Value::as_str).unwrap_or("Interrupted"), p.get("retry_in").and_then(Value::as_u64).map(|r| format!(" in {r} s")).unwrap_or_default())
                }
            }
            _ => {
                if paused {
                    if received > 0 { format!("Paused at {}", fmt_bytes(received)) } else { "Paused".into() }
                } else if dl_offline {
                    "Waiting for the connection".into()
                } else {
                    format!("Queued · {}", quality_label(&q))
                }
            }
        };
        let from = p.get("collection").and_then(Value::as_str).filter(|c| *c != "songs").and_then(|c| names.get(c)).cloned();
        let artist = s("artist");
        let mut subt = String::new();
        if !artist.is_empty() {
            subt.push_str(&format!("· {artist}"));
        }
        if let Some(f) = &from {
            subt.push_str(&format!(" · {f}"));
        }
        DlRow {
            id: s("id").into(),
            title: s("title").into(),
            sub: subt.trim().into(),
            state: stt.as_str().into(),
            frac: if stt == "error" { 0.0 } else { frac_of(p) as f32 },
            status: status.into(),
            tip: if stt == "error" { s("error") } else { s("reason") }.into(),
            can_retry: (stt == "error" || stt == "waiting") && !net_offline,
        }
    };
    let mut rows: Vec<DlRow> = Vec::new();
    rows.extend(going.iter().filter(|p| state(p) == "downloading").map(|p| fmt_row(p)));
    rows.extend(going.iter().filter(|p| state(p) != "downloading").map(|p| fmt_row(p)));
    rows.extend(failed.iter().map(|p| fmt_row(p)));
    let more = rows.len().saturating_sub(100);
    rows.truncate(100);
    g(|d| {
        d.set_active(!going.is_empty() || !failed.is_empty());
        d.set_head(head.into());
        d.set_sub(sub.join(" · ").into());
        d.set_waiting(waiting);
        d.set_paused(paused);
        d.set_frac(frac as f32);
        d.set_going(going.len() as i32);
        d.set_failed(failed.len() as i32);
        d.set_rows(ModelRc::new(VecModel::from(rows)));
        d.set_rows_more(if more > 0 { format!("and {more} more") } else { String::new() }.into());
        d.set_details(crate::prefs::get_or("dl-details", "1") != "0");
        d.set_empty(ST.with(|s| s.borrow().entries.is_empty()) && items.is_empty());
    });
    // Cards follow their collection's progress.
    if let Some(vm) = ST.with(|s| s.borrow().cards.clone()) {
        for i in 0..vm.row_count() {
            let Some(mut c) = vm.row_data(i) else { continue };
            let (frac, failed) = card_progress(&c.key, &items);
            if (frac - c.frac).abs() > 0.001 || failed != c.failed {
                c.frac = frac;
                c.failed = failed;
                vm.set_row_data(i, c);
            }
        }
    }
    // The open collection's "stop" button.
    let open = ST.with(|s| s.borrow().open.clone());
    if !open.is_empty() {
        let n = items.iter().filter(|p| p.get("collection").and_then(Value::as_str) == Some(open.as_str()) && state(p) != "error" && state(p) != "done").count();
        g(|d| d.set_c_going(n as i32));
    }
}

fn card_progress(key: &str, items: &[Value]) -> (f32, bool) {
    let Some(c) = collection(key) else { return (-1.0, false) };
    let total = ids_of(&c).len().max(1);
    let have = c.get("have").and_then(Value::as_u64).unwrap_or(0) as usize;
    let mine: Vec<&Value> = items.iter().filter(|p| p.get("collection").and_then(Value::as_str) == Some(key)).collect();
    let failed = mine.iter().any(|p| p.get("state").and_then(Value::as_str) == Some("error"));
    if have >= total {
        return (-1.0, false);
    }
    let partial: f64 = mine
        .iter()
        .filter(|p| !matches!(p.get("state").and_then(Value::as_str), Some("error") | Some("done")))
        .map(|p| {
            let (r, t) = (p.get("received").and_then(Value::as_u64).unwrap_or(0), p.get("total").and_then(Value::as_u64).unwrap_or(0));
            if t > 0 { (r as f64 / t as f64).min(1.0) } else { 0.0 }
        })
        .sum();
    (((have as f64 + partial) / total as f64) as f32, failed)
}

fn render_cards() {
    let (cols, items) = ST.with(|s| {
        let s = s.borrow();
        (s.collections.clone(), s.status.get("items").and_then(Value::as_array).cloned().unwrap_or_default())
    });
    let albums: Vec<&Value> = cols.iter().filter(|c| c.get("kind").and_then(Value::as_str) != Some("songs")).collect();
    let scale = app().scale();
    let mut covers = Vec::new();
    let cards: Vec<DlCard> = albums
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let key = c.get("key").and_then(Value::as_str).unwrap_or("").to_string();
            let ids = ids_of(c);
            let total = ids.len();
            let have = c.get("have").and_then(Value::as_u64).unwrap_or(0) as usize;
            let bytes = c.get("bytes").and_then(Value::as_u64).unwrap_or(0);
            let kind = c.get("kind").and_then(Value::as_str).unwrap_or("");
            let cover = c.get("cover_art").and_then(Value::as_str).map(String::from).or_else(|| {
                ST.with(|s| ids.iter().find_map(|id| s.borrow().entries.get(id).and_then(|(v, _)| v.get("coverArt").and_then(Value::as_str).map(String::from))))
            });
            if let Some(cv) = &cover {
                covers.push((i, cv.clone()));
            }
            let (frac, failed) = card_progress(&key, &items);
            let going = items.iter().any(|p| p.get("collection").and_then(Value::as_str) == Some(key.as_str()) && !matches!(p.get("state").and_then(Value::as_str), Some("error") | Some("done")));
            let mut extra = format!(
                "{}{} · {}",
                if kind == "playlist" { "Playlist · " } else { "" },
                if have < total { format!("{have} of {total}") } else { format!("{total} {}", if total == 1 { "track" } else { "tracks" }) },
                fmt_bytes(bytes)
            );
            if going {
                extra.push_str(" · downloading");
            }
            if failed {
                extra.push_str(" · some failed");
            }
            DlCard {
                key: key.into(),
                data: CardData { id: "".into(), title: c.get("name").and_then(Value::as_str).unwrap_or("").into(), extra: extra.into(), ..Default::default() },
                frac,
                failed,
            }
        })
        .collect();
    let vm = Rc::new(VecModel::from(cards));
    ST.with(|s| s.borrow_mut().cards = Some(vm.clone()));
    g(|d| {
        d.set_cards(ModelRc::from(vm.clone()));
        let singles = cols.iter().find(|c| c.get("kind").and_then(Value::as_str) == Some("songs")).map(ids_of).unwrap_or_default();
        let t = tracks(&singles);
        d.set_singles(t.len() as i32);
        lists::set_tracks("dl-songs", t, Opts::default());
    });
    for (i, cv) in covers {
        let w = Rc::downgrade(&vm);
        cover_then(&cv, (180.0 * scale) as u32, move |img| {
            if let Some(vm) = w.upgrade() {
                if let Some(mut c) = vm.row_data(i) {
                    c.data.cover = img;
                    c.data.has_cover = true;
                    vm.set_row_data(i, c);
                }
            }
        });
    }
}

fn render_query() {
    let q = ST.with(|s| s.borrow().query.trim().to_lowercase());
    g(|d| {
        d.set_query(ST.with(|s| s.borrow().query.clone()).into());
        d.set_searching(!q.is_empty());
    });
    if q.is_empty() {
        return;
    }
    let ids = all_ids();
    let found: Vec<String> = ST.with(|s| {
        let s = s.borrow();
        ids.into_iter()
            .filter(|id| {
                s.entries.get(id).is_some_and(|(v, _)| ["title", "artist", "album", "albumArtist"].iter().any(|k| v.get(*k).and_then(Value::as_str).is_some_and(|x| x.to_lowercase().contains(&q))))
            })
            .collect()
    });
    let t = tracks(&found);
    g(|d| d.set_found(t.len() as i32));
    lists::set_tracks("dl-found", t, Opts::default());
}

fn render_open() {
    let key = ST.with(|s| s.borrow().open.clone());
    let Some(c) = (!key.is_empty()).then(|| collection(&key)).flatten() else {
        if !key.is_empty() {
            ST.with(|s| s.borrow_mut().open.clear());
        }
        g(|d| d.set_open("".into()));
        return;
    };
    let ids = ids_of(&c);
    let t = tracks(&ids);
    let songs = songs_of(&ids);
    let kind = c.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
    let missing = ids.len().saturating_sub(songs.len());
    let qualities: std::collections::HashSet<String> = ST.with(|s| ids.iter().filter_map(|id| s.borrow().entries.get(id).map(|e| e.1.clone())).collect());
    let q = if qualities.len() == 1 { qualities.into_iter().next() } else { None };
    let secs: f64 = songs.iter().filter_map(|s| s.duration).sum();
    let bytes = c.get("bytes").and_then(Value::as_u64).unwrap_or(0);
    let mut meta = format!("{} tracks · {} · {} · {}", songs.len(), fmt_duration(secs), fmt_bytes(bytes), q.as_deref().map(quality_label).unwrap_or_else(|| "mixed quality".into()));
    if missing > 0 {
        meta.push_str(&format!(" · {missing} not downloaded yet"));
    }
    let cover = c.get("cover_art").and_then(Value::as_str).map(String::from).or_else(|| songs.iter().find_map(|s| s.extra.get("coverArt").and_then(Value::as_str).map(String::from)));
    lists::set_tracks("dl-col", t, Opts { discs: false, numbered_track: kind == "album" });
    g(|d| {
        d.set_open(key.as_str().into());
        d.set_c_kind(kind.as_str().into());
        d.set_c_name(c.get("name").and_then(Value::as_str).unwrap_or("").into());
        d.set_c_meta(meta.into());
        d.set_c_songs(songs.len() as i32);
        d.set_c_missing(missing as i32);
        d.set_c_quality(q.as_deref().map(quality_label).unwrap_or_else(|| "mixed".into()).into());
        d.set_c_playlist(kind == "playlist");
        d.set_c_album(kind == "album");
        d.set_c_sync(c.get("sync").and_then(Value::as_bool).unwrap_or(false));
    });
    render_activity();
    if let Some(cv) = cover {
        let want = key.clone();
        cover_then(&cv, (380.0 * app().scale()) as u32, move |img| {
            if ST.with(|s| s.borrow().open == want) {
                g(|d| {
                    d.set_c_cover(img);
                    d.set_c_has_cover(true);
                });
            }
        });
    } else {
        g(|d| d.set_c_has_cover(false));
    }
}

// ---------------------------------------------------------------- actions

fn play(songs: Vec<Song>, shuffle: bool) {
    if songs.is_empty() {
        return;
    }
    let core = app().core().clone();
    if shuffle {
        let t: Vec<T> = songs.iter().map(|s| Rc::new(Track::from_song(s))).collect();
        super::library::play_shuffled(t, None);
    } else {
        cmd::play_queue(&core, songs, 0, None);
    }
}

/// Bytes `songs` take saved at `q` (a lossy file already under the bitrate is kept as it is).
fn estimate(songs: &[Song], q: &str) -> u64 {
    let k: f64 = q.parse().unwrap_or(0.0);
    songs
        .iter()
        .map(|s| {
            let secs = s.duration.unwrap_or(240.0);
            let kbps = s.extra.get("bitRate").and_then(Value::as_f64).unwrap_or_else(|| match s.suffix.as_deref().unwrap_or("").to_lowercase().as_str() {
                "flac" | "alac" | "wav" | "aiff" | "aif" | "ape" | "wv" | "dsf" => 1000.0,
                "m4a" | "aac" | "ogg" | "opus" => 256.0,
                _ => 320.0,
            });
            let own = s.extra.get("size").and_then(Value::as_f64).unwrap_or(secs * kbps * 1000.0 / 8.0);
            if q == "original" || k == 0.0 || kbps <= k + 16.0 {
                own
            } else {
                secs * k * 1000.0 / 8.0
            }
        })
        .sum::<f64>() as u64
}

fn quality_menu(x: f32, y: f32) {
    let key = ST.with(|s| s.borrow().open.clone());
    let Some(c) = collection(&key) else { return };
    let songs = songs_of(&ids_of(&c));
    let cur = g(|d| d.get_c_quality().to_string());
    let free = ST.with(|s| s.borrow().storage.get("free").and_then(Value::as_u64));
    let opts = [("original", "Original", "as on the server"), ("320", "High", "MP3 320 kbps"), ("192", "Standard", "MP3 192 kbps"), ("128", "Space saver", "MP3 128 kbps")];
    let entries: Vec<crate::MenuEntry> = opts
        .iter()
        .map(|(q, name, what)| {
            let bytes = estimate(&songs, q);
            let tight = free.is_some_and(|f| bytes > f);
            shell::item(if tight { "tight" } else { q }, format!("{name} · {what} · {}{}{}", if *q == "original" { "" } else { "≈ " }, fmt_bytes(bytes), if tight { " (not enough space)" } else { "" }), if quality_label(q) == cur { "check" } else { "" })
        })
        .collect();
    let name = c.get("name").and_then(Value::as_str).unwrap_or("").to_string();
    open_menu(
        x,
        y,
        "Download again as",
        "download",
        entries,
        -1,
        MenuHandlers {
            on: Rc::new(move |q: &str| {
                let (q, key, name) = (q.to_string(), key.clone(), name.clone());
                if q == "tight" {
                    toast("Not enough free space for that");
                    return;
                }
                if quality_label(&q) == g(|d| d.get_c_quality().to_string()) {
                    return;
                }
                let a = app();
                let core = a.core().clone();
                let handle = core.app.clone();
                let q2 = q.clone();
                spawn(async move { cmd::download_collection_quality(&core, handle, key, q2).await }, move |r| match r {
                    Ok(_) => toast(format!("Re-downloading {name} as {}; the old files are replaced as each finishes", quality_label(&q))),
                    Err(e) => toast(format!("Couldn't start: {e}")),
                });
            }),
            rate: None,
            sub: None,
        },
    );
}

fn card_menu(key: String, x: f32, y: f32) {
    let Some(c) = collection(&key) else { return };
    let name = c.get("name").and_then(Value::as_str).unwrap_or("").to_string();
    let entries = vec![shell::item("play", "Play", "play"), shell::item("shuffle", "Shuffle", "shuffle"), shell::item("open", "Open", "list"), shell::sep(), shell::danger(shell::item("remove", "Remove download", "trash"))];
    open_menu(
        x,
        y,
        &name,
        "download",
        entries,
        -1,
        MenuHandlers {
            on: Rc::new(move |id: &str| {
                let songs = collection(&key).map(|c| songs_of(&ids_of(&c))).unwrap_or_default();
                match id {
                    "play" => play(songs, false),
                    "shuffle" => play(songs, true),
                    "open" => open(&key),
                    "remove" => remove(key.clone()),
                    _ => {}
                }
            }),
            rate: None,
            sub: None,
        },
    );
}

fn open(key: &str) {
    ST.with(|s| s.borrow_mut().open = key.to_string());
    render_open();
}

fn remove(key: String) {
    let Some(c) = collection(&key) else { return };
    let name = c.get("name").and_then(Value::as_str).unwrap_or("").to_string();
    let bytes = c.get("bytes").and_then(Value::as_u64).unwrap_or(0);
    confirm(&format!("Remove \"{name}\" from downloads? {} is freed (songs another album or playlist also has stay).", fmt_bytes(bytes)), "Remove", move || {
        let a = app();
        cmd::remove_download_collection(a.core(), a.core().app.clone(), key.clone());
        ST.with(|s| {
            let mut s = s.borrow_mut();
            if s.open == key {
                s.open.clear();
            }
        });
        shell::refresh_downloads();
        refresh();
    });
}

// ---------------------------------------------------------------- the page's Download button

/// The album / playlist page's songs (kind, id, songs); None on other pages.
fn hero_target() -> Option<(String, String, Vec<Song>)> {
    let ui = app().ui();
    let d = ui.global::<Detail>();
    let kind = d.get_kind().to_string();
    if kind != "album" && kind != "playlist" {
        return None;
    }
    let songs = super::library::model::songs(&lists::all("detail"));
    (!songs.is_empty()).then(|| (kind, d.get_id().to_string(), songs))
}

fn usual_quality() -> String {
    app().core().player.lock().settings.download_quality.clone()
}

/// The quality every downloaded song of these has, if they all have the same.
fn have_quality(songs: &[Song]) -> Option<String> {
    let ids: std::collections::HashSet<&str> = songs.iter().map(|s| s.id.as_str()).collect();
    let mut qs: Vec<String> = cmd::list_downloads(app().core()).into_iter().filter(|e| ids.contains(e.song.id.as_str())).map(|e| e.quality).collect();
    qs.sort();
    qs.dedup();
    (qs.len() == 1).then(|| qs.remove(0))
}

/// Downloaded of these, and the ones still downloading (with how far each is).
fn hero_counts(songs: &[Song], status: &Value) -> (usize, Vec<f64>) {
    let have = {
        let a = app();
        let st = a.st.borrow();
        songs.iter().filter(|s| st.downloaded.contains(&s.id)).count()
    };
    let ids: std::collections::HashSet<&str> = songs.iter().map(|s| s.id.as_str()).collect();
    let active: Vec<f64> = status
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|p| p.get("id").and_then(Value::as_str).is_some_and(|id| ids.contains(id)) && !matches!(p.get("state").and_then(Value::as_str), Some("error") | Some("done")))
        .map(|p| {
            let (r, t) = (p.get("received").and_then(Value::as_u64).unwrap_or(0), p.get("total").and_then(Value::as_u64).unwrap_or(0));
            if t > 0 { (r as f64 / t as f64).min(1.0) } else { 0.0 }
        })
        .collect();
    (have, active)
}

fn hero_status() -> Value {
    serde_json::to_value(cmd::download_progress(app().core())).unwrap_or(Value::Null)
}

/// Work the button out again (the page or the downloads changed).
fn hero_render(status: Option<&Value>) {
    let ui = app().ui();
    let b = ui.global::<DlBtn>();
    let Some((_, _, songs)) = hero_target() else {
        b.set_mode("".into());
        return;
    };
    let fresh;
    let status = match status {
        Some(v) => v,
        None => {
            fresh = hero_status();
            &fresh
        }
    };
    let n = songs.len();
    let (have, active) = hero_counts(&songs, status);
    let paused = status.get("paused").and_then(Value::as_bool).unwrap_or(false);
    b.set_paused(paused);
    b.set_disabled(false);
    if !active.is_empty() {
        let got = n.saturating_sub(active.len());
        b.set_mode("going".into());
        b.set_label(format!("{got}/{n}").into());
        b.set_sub("".into());
        b.set_frac(((got as f64 + active.iter().sum::<f64>()) / n as f64) as f32);
        b.set_tip(if paused { "Downloads are paused" } else { "Downloading: click for options" }.into());
    } else if have == n {
        let q = have_quality(&songs);
        b.set_mode("done".into());
        b.set_label(format!("Downloaded{}", q.filter(|q| q != "original").map(|q| format!(" · {q}")).unwrap_or_default()).into());
        b.set_sub("".into());
        b.set_tip("Downloaded: plays offline. Click to change quality or remove".into());
    } else {
        let q = usual_quality();
        b.set_mode("idle".into());
        b.set_label(if have > 0 { format!("Download rest ({})", n - have) } else { "Download".into() }.into());
        b.set_sub(if q == "original" { "".into() } else { q.clone().into() });
        b.set_tip(format!("Save for offline listening as {}", quality_label(&q)).into());
        b.set_disabled(ui.global::<Ui>().get_offline());
    }
}

/// Download (again) at `q`; it becomes the usual quality.
fn hero_start(q: String) {
    let Some((kind, id, songs)) = hero_target() else { return };
    let a = app();
    let core = a.core().clone();
    if q != usual_quality() {
        cmd::set_download_quality(&core, q.clone());
    }
    let (have, _) = hero_counts(&songs, &Value::Null);
    let n = songs.len();
    let done = have == n;
    let key = format!("{kind}:{id}");
    if done && collection_exists(&key) {
        // Already downloaded: the files are replaced at the new quality as each finishes.
        let handle = core.app.clone();
        let q2 = q.clone();
        spawn(async move { cmd::download_collection_quality(&core, handle, key, q2).await }, move |r| match r {
            Ok(_) => toast(format!("Downloading {n} tracks · {}", quality_label(&q))),
            Err(e) => toast(format!("Couldn't start: {e}")),
        });
        return;
    }
    let name = a.ui().global::<Detail>().get_title().to_string();
    let cover = songs.iter().find_map(|s| s.extra.get("coverArt").and_then(Value::as_str).map(String::from));
    let one = (n == 1).then(|| songs[0].title.clone());
    let target = blackbird_core::downloads::Target { kind, id: Some(id), name, cover_art: cover };
    match cmd::download_songs(&core, core.app.clone(), songs, Some(q.clone()), Some(target)) {
        Ok(()) => {
            let todo = if done { n } else { n - have };
            toast(match one {
                Some(t) if todo == 1 => format!("Downloading \"{t}\" · {}", quality_label(&q)),
                _ => format!("Downloading {todo} tracks · {}", quality_label(&q)),
            });
            shell::later(300, || hero_render(None));
        }
        Err(e) => toast(e),
    }
}

fn collection_exists(key: &str) -> bool {
    cmd::download_collections(app().core()).iter().any(|c| c.c.key == key)
}

fn hero_remove() {
    let Some((kind, id, songs)) = hero_target() else { return };
    let a = app();
    let core = a.core().clone();
    let key = format!("{kind}:{id}");
    if collection_exists(&key) {
        cmd::remove_download_collection(&core, core.app.clone(), key);
    } else {
        for s in &songs {
            let _ = cmd::delete_download(&core, s.id.clone());
        }
    }
    toast("Removed downloads");
    shell::later(300, || hero_render(None));
}

/// The qualities with the size each would take (and whether it fits), `current` ticked.
fn quality_entries(songs: &[Song], current: &str) -> Vec<crate::MenuEntry> {
    let free = cmd::downloads_storage(app().core()).free;
    let opts = [("original", "Original", "as on the server"), ("320", "High", "MP3 320 kbps"), ("192", "Standard", "MP3 192 kbps"), ("128", "Space saver", "MP3 128 kbps")];
    let mut v: Vec<crate::MenuEntry> = opts
        .iter()
        .map(|(q, name, what)| {
            let bytes = estimate(songs, q);
            let tight = free.is_some_and(|f| bytes > f);
            shell::item(if tight { "tight" } else { q }, format!("{name} · {what} · {}{}{}", if *q == "original" { "" } else { "≈ " }, fmt_bytes(bytes), if tight { " (not enough space)" } else { "" }), if *q == current { "check" } else { "" })
        })
        .collect();
    // The foot: how much it is, and the room there is.
    let secs: f64 = songs.iter().filter_map(|s| s.duration).sum();
    v.push(shell::sep());
    let mut e = shell::item(
        "free",
        format!("{} {} · {}{}", songs.len(), if songs.len() == 1 { "track" } else { "tracks" }, fmt_duration(secs), free.map(|f| format!(" · {} free", fmt_bytes(f))).unwrap_or_default()),
        "",
    );
    e.kind = "note".into();
    v.push(e);
    v
}

/// The arrow (and a downloaded page's button): pick a quality; remove what's downloaded.
fn hero_quality_menu(x: f32, y: f32) {
    let Some((_, _, songs)) = hero_target() else { return };
    let (have, _) = hero_counts(&songs, &Value::Null);
    let done = have == songs.len();
    let have_q = if done { have_quality(&songs) } else { None };
    let current = if done { have_q.clone().unwrap_or_default() } else { usual_quality() };
    let mut entries = quality_entries(&songs, &current);
    if have > 0 {
        entries.push(shell::sep());
        entries.push(shell::danger(shell::item("remove", if have > 1 { "Remove downloads" } else { "Remove download" }, "trash")));
    }
    open_menu(
        x,
        y,
        if done { "Download again as" } else { "Download as" },
        "download",
        entries,
        -1,
        MenuHandlers {
            on: Rc::new(move |q: &str| match q {
                "tight" => toast("Not enough free space for that"),
                "free" => {}
                "remove" => hero_remove(),
                q if done && have_q.as_deref() == Some(q) => {}
                q => hero_start(q.to_string()),
            }),
            rate: None,
            sub: None,
        },
    );
}

/// While it downloads: pause / resume, show progress, stop.
fn hero_going_menu(x: f32, y: f32) {
    let Some((kind, id, songs)) = hero_target() else { return };
    let status = hero_status();
    let (_, active) = hero_counts(&songs, &status);
    let n = songs.len();
    let got = n.saturating_sub(active.len());
    let paused = status.get("paused").and_then(Value::as_bool).unwrap_or(false);
    let entries = vec![
        if paused { shell::item("resume", "Resume downloads", "play") } else { shell::item("pause", "Pause all downloads", "pause") },
        shell::item("show", "Show progress", "download"),
        shell::sep(),
        shell::danger(shell::item("stop", if got > 0 { "Stop downloading (keep the finished ones)" } else { "Stop downloading" }, "close")),
    ];
    let key = format!("{kind}:{id}");
    open_menu(
        x,
        y,
        &format!("{} · {got} of {n}", if paused { "Paused" } else { "Downloading" }),
        "download",
        entries,
        -1,
        MenuHandlers {
            on: Rc::new(move |what: &str| {
                let a = app();
                let core = a.core().clone();
                match what {
                    "pause" | "resume" => cmd::downloads_pause(&core, core.app.clone(), what == "pause"),
                    "show" => a.ui().global::<Nav>().invoke_navigate("downloads".into()),
                    "stop" => {
                        if collection_exists(&key) {
                            cmd::downloads_cancel(&core, core.app.clone(), Some(key.clone()), None);
                        } else {
                            let ids: Vec<String> = hero_target().map(|(_, _, s)| s.into_iter().map(|s| s.id).collect()).unwrap_or_default();
                            for id in ids {
                                cmd::downloads_cancel(&core, core.app.clone(), None, Some(id));
                            }
                        }
                        toast("Stopped downloading");
                    }
                    _ => {}
                }
                shell::later(300, || hero_render(None));
            }),
            rate: None,
            sub: None,
        },
    );
}

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    let b = ui.global::<DlBtn>();
    b.on_refresh(|_| hero_render(None));
    b.on_main(|x, y| {
        let mode = app().ui().global::<DlBtn>().get_mode();
        match mode.as_str() {
            "idle" => hero_start(usual_quality()),
            "going" => hero_going_menu(x, y),
            "done" => hero_quality_menu(x, y),
            _ => {}
        }
    });
    b.on_caret(|x, y| hero_quality_menu(x, y));
    let d = ui.global::<Dl>();
    d.on_shown(|route, param| {
        let (route, param) = (route.to_string(), param.to_string());
        // Offline, server pages land here: an album or playlist opens its download, a search
        // searches the downloads.
        ST.with(|s| {
            let mut s = s.borrow_mut();
            match route.as_str() {
                "album" => s.open = format!("album:{param}"),
                "playlist" => s.open = format!("playlist:{param}"),
                "search" => {
                    s.query = param.clone();
                    s.open.clear();
                }
                "downloads" if param.contains(':') => s.open = param.clone(),
                "downloads" => {}
                _ => s.open.clear(),
            }
        });
        refresh();
    });
    d.on_set_query(|q| {
        ST.with(|s| s.borrow_mut().query = q.to_string());
        render_query();
    });
    d.on_toggle_details(|| {
        let open = crate::prefs::get_or("dl-details", "1") != "0";
        crate::prefs::set("dl-details", if open { "0" } else { "1" });
        g(|d| d.set_details(!open));
    });
    d.on_play_all(|| play(songs_of(&all_ids()), false));
    d.on_shuffle_all(|| play(songs_of(&all_ids()), true));
    d.on_sync(|| {
        g(|d| d.set_syncing(true));
        let core = app().core().clone();
        let handle = core.app.clone();
        spawn(async move { cmd::downloads_sync(&core, handle).await }, |r| {
            g(|d| d.set_syncing(false));
            match r {
                Ok(0) => toast("Synced playlists are up to date"),
                Ok(n) => toast(format!("Downloading {n} new songs")),
                Err(e) => toast(e),
            }
        });
    });
    d.on_set_offline(|on| {
        cmd::set_offline_mode(app().core(), on);
    });
    d.on_pause(|on| {
        let a = app();
        cmd::downloads_pause(a.core(), a.core().app.clone(), on);
    });
    d.on_retry(|id| {
        let a = app();
        if let Err(e) = cmd::downloads_retry(a.core(), a.core().app.clone(), if id.is_empty() { None } else { Some(id.to_string()) }) {
            toast(e);
        }
    });
    d.on_dismiss(|id| {
        let a = app();
        cmd::downloads_dismiss(a.core(), a.core().app.clone(), if id.is_empty() { None } else { Some(id.to_string()) });
    });
    d.on_cancel(|id| {
        let a = app();
        cmd::downloads_cancel(a.core(), a.core().app.clone(), None, Some(id.to_string()));
    });
    d.on_cancel_all(|| {
        let n = g(|d| d.get_going());
        let go = || {
            let a = app();
            cmd::downloads_cancel(a.core(), a.core().app.clone(), None, None);
        };
        if n > 3 {
            confirm(&format!("Stop all {n} downloads? Songs already downloaded stay."), "Stop all", go);
        } else {
            go();
        }
    });
    d.on_go_online(|| cmd::set_offline_mode(app().core(), false));
    d.on_open_card(|k| open(&k));
    d.on_play_card(|k| play(collection(&k).map(|c| songs_of(&ids_of(&c))).unwrap_or_default(), false));
    d.on_card_menu(|k, x, y| card_menu(k.to_string(), x, y));
    d.on_back(|| {
        ST.with(|s| s.borrow_mut().open.clear());
        g(|d| d.set_open("".into()));
        // Offline, an album page landed here: go back to where you were.
        let ui = app().ui();
        if ui.global::<Nav>().get_route() != "downloads" {
            ui.global::<Nav>().invoke_back();
        }
    });
    d.on_c_play(|| {
        let key = ST.with(|s| s.borrow().open.clone());
        play(collection(&key).map(|c| songs_of(&ids_of(&c))).unwrap_or_default(), false);
    });
    d.on_c_shuffle(|| {
        let key = ST.with(|s| s.borrow().open.clone());
        play(collection(&key).map(|c| songs_of(&ids_of(&c))).unwrap_or_default(), true);
    });
    d.on_c_download_rest(|| {
        let key = ST.with(|s| s.borrow().open.clone());
        let Some(c) = collection(&key) else { return };
        let q = c.get("quality").and_then(Value::as_str).unwrap_or("original").to_string();
        let core = app().core().clone();
        let handle = core.app.clone();
        spawn(async move { cmd::download_collection_quality(&core, handle, key, q).await }, |r| match r {
            Ok(0) => toast("Couldn't find the rest on the server"),
            Ok(n) => toast(format!("Downloading {n} more")),
            Err(e) => toast(format!("Couldn't start: {e}")),
        });
    });
    d.on_c_stop(|| {
        let key = ST.with(|s| s.borrow().open.clone());
        let a = app();
        cmd::downloads_cancel(a.core(), a.core().app.clone(), Some(key), None);
        toast("Stopped downloading");
    });
    d.on_c_quality_menu(|x, y| quality_menu(x, y));
    d.on_c_set_sync(|on| {
        let key = ST.with(|s| s.borrow().open.clone());
        cmd::download_collection_sync(app().core(), key, on);
        refresh();
    });
    d.on_c_remove(|| {
        let key = ST.with(|s| s.borrow().open.clone());
        remove(key);
    });

    ctx.hub.on("downloads", |v| {
        ST.with(|s| s.borrow_mut().status = v.clone());
        if showing() {
            render_activity();
        }
        if !app().ui().global::<DlBtn>().get_mode().is_empty() {
            hero_render(Some(v));
        }
    });
    ctx.hub.on("downloads-changed", |_| {
        if showing() {
            refresh();
        }
        if !app().ui().global::<DlBtn>().get_mode().is_empty() {
            // The library's downloaded set catches up first.
            shell::later(150, || hero_render(None));
        }
    });
    ctx.hub.on("network", |_| {
        if showing() {
            shell::later(50, render);
        }
    });
    let _ = ST.with(|s| s.borrow().covers_for.len());
}
