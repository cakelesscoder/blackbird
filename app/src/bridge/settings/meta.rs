//! Fix metadata: the albums page, the unattended fixer and the review dialog
//! (views/Metadata.tsx, components/MetaFix.tsx).

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use blackbird_core::metafix as mf;

use super::util::{b, js, model, s, strs, u};
use crate::bridge::shell::{app, confirm, cover_then, spawn, toast};
use crate::ctx::Ctx;
use crate::{AppWindow, AutoLogRow, ChangeGroup, ChangeRow, IssueRow, Meta, Nav};

const KINDS: [&str; 4] = ["No genre", "No year", "No cover", "Split in two"];

#[derive(Default)]
struct St {
    issues: Option<Vec<Value>>,
    filter: usize,
    fixed: HashSet<String>,
    rows: Option<Rc<VecModel<IssueRow>>>,
    // The unattended fixer.
    running: bool,
    stop: bool,
    queue: Vec<Value>,
    done: usize,
    total: usize,
    fixed_count: usize,
    log: Vec<(String, String, String, String, String)>,
    // The review dialog.
    album: String,
    proposal: Value,
    release_ids: Vec<Option<String>>,
    picked: HashSet<String>,
    cover: bool,
    /// The album id the page was opened for (reviewed once).
    param_done: String,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

fn g<R>(f: impl FnOnce(&Meta) -> R) -> R {
    let ui = app().ui();
    let m = ui.global::<Meta>();
    f(&m)
}

fn settings_folder() -> String {
    mf::metafix_settings().folder.unwrap_or_default()
}

// ---------------------------------------------------------------- the list

fn check() {
    let folder = settings_folder();
    g(|m| {
        m.set_folder(folder.as_str().into());
        m.set_folder_set(!folder.is_empty());
        m.set_loading(true);
        m.set_error("".into());
    });
    let core = app().core().clone();
    spawn(async move { mf::metafix_check(&core).await }, |r| {
        g(|m| m.set_loading(false));
        match r {
            Ok(v) => {
                ST.with(|s| s.borrow_mut().issues = Some(v.iter().map(js).collect()));
                g(|m| m.set_checked(true));
                show_rows();
            }
            Err(e) => g(|m| m.set_error(e.into())),
        }
    });
    // Opened for one album (an album page's Fix metadata): review it straight away.
    let param = app().ui().global::<Nav>().get_param().to_string();
    let fresh = ST.with(|s| {
        let mut s = s.borrow_mut();
        let fresh = !param.is_empty() && s.param_done != param;
        s.param_done = param.clone();
        fresh
    });
    if fresh && !folder.is_empty() {
        review(param);
    } else if fresh {
        toast("Set your music folder first (Settings → Fix metadata)");
    }
}

fn show_rows() {
    let (issues, filter, fixed) = ST.with(|s| {
        let s = s.borrow();
        (s.issues.clone().unwrap_or_default(), s.filter, s.fixed.clone())
    });
    let has = |a: &Value, k: &str| a.get("issues").and_then(Value::as_array).is_some_and(|l| l.iter().any(|x| x.as_str() == Some(k)));
    let mut counts = vec![issues.len() as i32];
    for k in KINDS {
        counts.push(issues.iter().filter(|a| has(a, k)).count() as i32);
    }
    let shown: Vec<&Value> = issues.iter().filter(|a| filter == 0 || has(a, KINDS[filter - 1])).collect();
    let scale = app().scale();
    let rows: Vec<IssueRow> = shown
        .iter()
        .take(400)
        .map(|a| {
            let year = u(a, "year");
            let issues: Vec<String> = a.get("issues").and_then(Value::as_array).into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
            IssueRow {
                id: s(a, "id").into(),
                name: s(a, "name").into(),
                sub: format!("{}{}", s(a, "artist"), if year > 0 { format!(" · {year}") } else { String::new() }).into(),
                cover: Default::default(),
                has_cover: false,
                issues: strs(&issues),
                fixed: fixed.contains(&s(a, "id")),
            }
        })
        .collect();
    let covers: Vec<(usize, String)> = shown.iter().take(400).enumerate().filter_map(|(i, a)| a.get("cover_art").and_then(Value::as_str).map(|c| (i, c.to_string()))).collect();
    let vm = Rc::new(VecModel::from(rows));
    ST.with(|s| s.borrow_mut().rows = Some(vm.clone()));
    g(|m| {
        m.set_counts(model(counts));
        m.set_filter(filter as i32);
        m.set_listed(shown.len() as i32);
        m.set_more(shown.len().saturating_sub(400) as i32);
        m.set_rows(ModelRc::from(vm.clone()));
    });
    for (i, c) in covers {
        let w = Rc::downgrade(&vm);
        cover_then(&c, (46.0 * scale) as u32, move |img| {
            if let Some(vm) = w.upgrade() {
                if let Some(mut r) = vm.row_data(i) {
                    r.cover = img;
                    r.has_cover = true;
                    vm.set_row_data(i, r);
                }
            }
        });
    }
}

fn mark_fixed(id: &str) {
    ST.with(|s| s.borrow_mut().fixed.insert(id.to_string()));
    if let Some(vm) = ST.with(|s| s.borrow().rows.clone()) {
        for i in 0..vm.row_count() {
            if let Some(mut r) = vm.row_data(i) {
                if r.id.as_str() == id {
                    r.fixed = true;
                    vm.set_row_data(i, r);
                }
            }
        }
    }
}

// ---------------------------------------------------------------- the unattended fixer

fn show_auto() {
    let (running, stop, done, total, log, current) = ST.with(|s| {
        let s = s.borrow();
        let cur = s.queue.first().map(|a| format!("{} · {}", s_(a, "name"), s_(a, "artist"))).unwrap_or_default();
        (s.running, s.stop, s.done, s.total, s.log.clone(), cur)
    });
    let fixed = log.iter().filter(|l| l.3 == "fixed").count();
    let ok = log.iter().filter(|l| l.3 == "ok").count();
    let review = log.iter().filter(|l| l.3 == "skipped" || l.3 == "error").count();
    g(|m| {
        m.set_auto_running(running);
        m.set_auto_stopping(stop);
        m.set_auto_text(format!("Auto-fixing {} of {total}", (done + 1).min(total)).into());
        m.set_auto_current(current.into());
        m.set_auto_progress(if total > 0 { done as f32 / total as f32 } else { 0.0 });
        m.set_auto_summary(format!("{fixed} fixed · {ok} already right · {review} need review").into());
        m.set_auto_log(model(
            log.iter()
                .filter(|l| l.3 != "ok")
                .take(300)
                .map(|(id, name, artist, status, what)| AutoLogRow {
                    id: id.into(),
                    name: name.into(),
                    artist: artist.into(),
                    status: status.into(),
                    what: if status == "fixed" { format!("✓ {what}") } else { what.clone() }.into(),
                })
                .collect(),
        ));
        if !running {
            m.set_log_open(true);
        }
    });
}

fn s_(v: &Value, k: &str) -> String {
    s(v, k)
}

fn run_auto(albums: Vec<Value>) {
    if ST.with(|s| s.borrow().running) || albums.is_empty() {
        return;
    }
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.running = true;
        s.stop = false;
        s.done = 0;
        s.total = albums.len();
        s.fixed_count = 0;
        s.queue = albums;
        s.log.clear();
    });
    show_auto();
    auto_next();
}

fn auto_next() {
    let next = ST.with(|s| {
        let s = s.borrow();
        if s.stop {
            None
        } else {
            s.queue.first().cloned()
        }
    });
    let Some(a) = next else {
        let fixed = ST.with(|s| {
            let mut s = s.borrow_mut();
            s.running = false;
            s.queue.clear();
            s.fixed_count
        });
        show_auto();
        let core = app().core().clone();
        if fixed > 0 {
            let n = fixed;
            spawn(async move { mf::server_rescan(&core).await }, move |r| match r {
                Ok(()) => toast(format!("Fixed {n} album{}; Navidrome is rescanning", if n == 1 { "" } else { "s" })),
                Err(e) => toast(format!("Fixed {n} album{}. {e}", if n == 1 { "" } else { "s" })),
            });
        } else {
            toast("Auto-fix finished: nothing it could safely change");
        }
        return;
    };
    show_auto();
    let core = app().core().clone();
    let id = s(&a, "id");
    spawn(async move { mf::metafix_auto(&core, id).await.map(|r| js(&r)) }, move |r| {
        let (id, name, artist) = (s(&a, "id"), s(&a, "name"), s(&a, "artist"));
        let row = match r {
            Ok(r) => {
                let status = s(&r, "status");
                let changes = u(&r, "changes");
                let files = u(&r, "files");
                let mut bits = Vec::new();
                if changes > 0 {
                    bits.push(format!("{changes} tag change{} in {files} file{}", if changes == 1 { "" } else { "s" }, if files == 1 { "" } else { "s" }));
                }
                if b(&r, "cover") {
                    bits.push("new cover".into());
                }
                let what = match status.as_str() {
                    "fixed" => bits.join(", "),
                    "ok" => "already right".into(),
                    _ => r.get("reason").and_then(Value::as_str).unwrap_or("needs review").to_string(),
                };
                if status == "fixed" {
                    ST.with(|s| s.borrow_mut().fixed_count += 1);
                    mark_fixed(&id);
                }
                (id, name, artist, status, what)
            }
            Err(e) => (id, name, artist, "error".to_string(), e),
        };
        ST.with(|s| {
            let mut s = s.borrow_mut();
            s.done += 1;
            if !s.queue.is_empty() {
                s.queue.remove(0);
            }
            s.log.insert(0, row);
        });
        auto_next();
    });
}

// ---------------------------------------------------------------- the review dialog

fn review(id: String) {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.album = id;
        s.proposal = Value::Null;
    });
    g(|m| m.set_d_open(true));
    load(None);
}

fn rel_label(r: &Value) -> String {
    let date = s(r, "date");
    let tracks = u(r, "tracks");
    [s(r, "title"), s(r, "artist"), if date.is_empty() { "no date".into() } else { date }, s(r, "country"), format!("{tracks} tracks"), s(r, "format")]
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn load(release: Option<String>) {
    let album = ST.with(|s| s.borrow().album.clone());
    g(|m| {
        m.set_d_loading(true);
        m.set_d_error("".into());
        m.set_d_groups(model(vec![]));
        m.set_d_has_cover(false);
        m.set_d_nothing(false);
        m.set_d_note("".into());
        m.set_d_busy(false);
    });
    let core = app().core().clone();
    spawn(async move { mf::metafix_propose(&core, album, release).await.map(|p| js(&p)) }, |r| {
        g(|m| m.set_d_loading(false));
        match r {
            Ok(p) => {
                let picked: HashSet<String> = p.get("changes").and_then(Value::as_array).into_iter().flatten().filter(|c| b(c, "suggested")).map(|c| s(c, "id")).collect();
                let cover = p.get("cover").is_some_and(|c| !c.is_null());
                ST.with(|s| {
                    let mut s = s.borrow_mut();
                    s.proposal = p.clone();
                    s.picked = picked;
                    s.cover = cover;
                });
                show_proposal();
                // The cover the archive has.
                if let Some(url) = p.pointer("/cover/url").and_then(Value::as_str) {
                    let url = url.to_string();
                    crate::bridge::shell::blocking(
                        move || -> Option<(Vec<u8>, u32, u32)> {
                            let bytes = reqwest::blocking::Client::builder().timeout(std::time::Duration::from_secs(20)).build().ok()?.get(&url).send().ok()?.bytes().ok()?;
                            let img = image::load_from_memory(&bytes).ok()?.thumbnail(200, 200).to_rgba8();
                            let (w, h) = img.dimensions();
                            Some((img.into_raw(), w, h))
                        },
                        |r| {
                            if let Some((px, w, h)) = r {
                                let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&px, w, h);
                                g(|m| {
                                    m.set_d_cover(slint::Image::from_rgba8(buf));
                                    m.set_d_cover_loaded(true);
                                });
                            }
                        },
                    );
                }
            }
            Err(e) => g(|m| m.set_d_error(e.into())),
        }
    });
}

fn show_proposal() {
    let (p, picked, cover_on) = ST.with(|s| {
        let s = s.borrow();
        (s.proposal.clone(), s.picked.clone(), s.cover)
    });
    if p.is_null() {
        return;
    }
    let changes: Vec<Value> = p.get("changes").and_then(Value::as_array).cloned().unwrap_or_default();
    let tracks: Vec<Value> = p.get("tracks").and_then(Value::as_array).cloned().unwrap_or_default();
    // Whole album first, then each song in order.
    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    let album: Vec<Value> = changes.iter().filter(|c| c.get("track").is_none_or(Value::is_null)).cloned().collect();
    if !album.is_empty() {
        groups.push(("Whole album".into(), album));
    }
    let mut idx: Vec<u64> = changes.iter().filter_map(|c| c.get("track").and_then(Value::as_u64)).collect();
    idx.sort();
    idx.dedup();
    for i in idx {
        let title = tracks.get(i as usize).map(|t| s(t, "title")).filter(|t| !t.is_empty()).unwrap_or_else(|| format!("Track {}", i + 1));
        groups.push((title, changes.iter().filter(|c| c.get("track").and_then(Value::as_u64) == Some(i)).cloned().collect()));
    }
    let groups: Vec<ChangeGroup> = groups
        .into_iter()
        .map(|(title, cs)| {
            let rows: Vec<ChangeRow> = cs
                .iter()
                .map(|c| ChangeRow { id: s(c, "id").into(), label: s(c, "label").into(), old: s(c, "old").into(), new: s(c, "new").into(), picked: picked.contains(&s(c, "id")) })
                .collect();
            let all = rows.iter().all(|r| r.picked);
            ChangeGroup { title: title.into(), changes: model(rows), all_picked: all }
        })
        .collect();
    // Releases to pick from.
    let release = p.get("release").filter(|r| !r.is_null()).cloned();
    let cands: Vec<Value> = p.get("candidates").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut labels = Vec::new();
    let mut ids = Vec::new();
    if release.is_none() {
        labels.push("Pick a release…".to_string());
        ids.push(None);
    } else if let Some(r) = &release {
        if !cands.iter().any(|c| s(c, "id") == s(r, "id")) {
            labels.push(rel_label(r));
            ids.push(Some(s(r, "id")));
        }
    }
    for c in &cands {
        labels.push(rel_label(c));
        ids.push(Some(s(c, "id")));
    }
    let cur = release.as_ref().and_then(|r| ids.iter().position(|x| x.as_deref() == Some(s(r, "id").as_str()))).unwrap_or(0);
    ST.with(|s| s.borrow_mut().release_ids = ids);
    let has_cover = p.get("cover").is_some_and(|c| !c.is_null());
    let cover_text = match p.pointer("/cover/current").and_then(Value::as_array) {
        Some(wh) if wh.len() == 2 => format!("Current cover is {}×{}", wh[0].as_u64().unwrap_or(0), wh[1].as_u64().unwrap_or(0)),
        _ => "No cover in the album folder or files".into(),
    };
    let count = picked.len() + usize::from(cover_on && has_cover);
    g(|m| {
        m.set_d_album(s(&p, "album").into());
        m.set_d_artist(s(&p, "artist").into());
        m.set_d_folder(s(&p, "folder").into());
        m.set_d_releases(strs(&labels));
        m.set_d_release(cur as i32);
        m.set_d_has_release(release.is_some());
        m.set_d_note(s(&p, "note").into());
        m.set_d_nothing(release.is_some() && changes.is_empty() && !has_cover);
        m.set_d_has_cover(has_cover);
        m.set_d_cover_text(cover_text.into());
        m.set_d_cover_on(cover_on);
        m.set_d_groups(model(groups));
        m.set_d_count(count as i32);
    });
}

fn apply() {
    let (album, picked, cover, has_cover) = ST.with(|s| {
        let s = s.borrow();
        (s.album.clone(), s.picked.iter().cloned().collect::<Vec<_>>(), s.cover, s.proposal.get("cover").is_some_and(|c| !c.is_null()))
    });
    g(|m| m.set_d_busy(true));
    let core = app().core().clone();
    let id = album.clone();
    spawn(async move { mf::metafix_apply(&core, id, picked, cover && has_cover).await.map(|r| js(&r)) }, move |r| {
        g(|m| m.set_d_busy(false));
        match r {
            Ok(r) => {
                let files = u(&r, "files");
                let scan = match r.pointer("/rescan/Err").and_then(Value::as_str) {
                    Some(e) => format!(" Rescan: {e}"),
                    None => " Navidrome is rescanning; the album updates in a minute or so.".into(),
                };
                toast(format!("Updated {files} file{}{}.{scan}", if files == 1 { "" } else { "s" }, if b(&r, "cover") { " and the cover" } else { "" }));
                mark_fixed(&album);
                g(|m| m.set_d_open(false));
            }
            Err(e) => g(|m| m.set_d_error(e.into())),
        }
    });
}

pub fn install(ui: &AppWindow, _ctx: &Arc<Ctx>) {
    let m = ui.global::<Meta>();
    m.on_check(check);
    m.on_rescan(|| {
        let core = app().core().clone();
        spawn(async move { mf::server_rescan(&core).await }, |r| match r {
            Ok(()) => toast("Navidrome is rescanning"),
            Err(e) => toast(e),
        });
    });
    m.on_set_filter(|i| {
        ST.with(|s| s.borrow_mut().filter = i.clamp(0, 4) as usize);
        show_rows();
    });
    m.on_auto_listed(|| {
        let (issues, filter) = ST.with(|s| (s.borrow().issues.clone().unwrap_or_default(), s.borrow().filter));
        let list: Vec<Value> = issues.into_iter().filter(|a| filter == 0 || a.get("issues").and_then(Value::as_array).is_some_and(|l| l.iter().any(|x| x.as_str() == Some(KINDS[filter - 1])))).collect();
        run_auto(list);
    });
    m.on_auto_all(|| {
        let core = app().core().clone();
        spawn(async move { mf::metafix_albums(&core).await }, |r| match r {
            Ok(all) => {
                let all: Vec<Value> = all.iter().map(js).collect();
                let n = all.len();
                confirm(
                    &format!("Check all {n} albums against MusicBrainz and the Cover Art Archive? It takes a few seconds an album (MusicBrainz allows one lookup a second). Only confident matches are changed, and every change can be undone in Settings."),
                    "Auto-fix",
                    move || run_auto(all),
                );
            }
            Err(e) => toast(e),
        });
    });
    m.on_auto_stop(|| {
        ST.with(|s| s.borrow_mut().stop = true);
        show_auto();
    });
    m.on_review(|id| review(id.to_string()));
    m.on_open_album(|id| app().ui().global::<Nav>().invoke_navigate_to("album".into(), id));
    m.on_d_pick_release(|i| {
        let id = ST.with(|s| s.borrow().release_ids.get(i.max(0) as usize).cloned().flatten());
        if id.is_some() {
            load(id);
        }
    });
    m.on_d_toggle(|id| {
        ST.with(|s| {
            let mut s = s.borrow_mut();
            let id = id.to_string();
            if !s.picked.remove(&id) {
                s.picked.insert(id);
            }
        });
        show_proposal();
    });
    m.on_d_group(|gi, on| {
        let ids: Vec<String> = g(|m| m.get_d_groups().row_data(gi.max(0) as usize).map(|gr| gr.changes.iter().map(|c| c.id.to_string()).collect()).unwrap_or_default());
        ST.with(|s| {
            let mut s = s.borrow_mut();
            for id in ids {
                if on {
                    s.picked.insert(id);
                } else {
                    s.picked.remove(&id);
                }
            }
        });
        show_proposal();
    });
    m.on_d_set_cover(|on| {
        ST.with(|s| s.borrow_mut().cover = on);
        show_proposal();
    });
    m.on_d_apply(apply);
    m.on_d_close(|| g(|m| m.set_d_open(false)));
    m.on_d_open_release(|| {
        let id = ST.with(|s| s.borrow().proposal.pointer("/release/id").and_then(Value::as_str).map(String::from));
        if let Some(id) = id {
            if let Err(e) = blackbird_core::commands::open_url(format!("https://musicbrainz.org/release/{id}")) {
                toast(e);
            }
        }
    });
    let _ = SharedString::default();
}
