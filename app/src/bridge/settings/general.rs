//! The Settings page: appearance extras, layout, playback, stems, streaming, updates, fix
//! metadata, desktop, local music and the server (views/Settings.tsx).

use std::cell::RefCell;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use blackbird_core::commands as cmd;

use super::util::{b, f, fmt_bytes, fmt_date, fmt_when, hex, js, model, s, u};
use crate::bridge::shell::{self, app, blocking, confirm, later, spawn, toast};
use crate::ctx::Ctx;
use crate::{AppWindow, Local, Nav, NoteLine, PresetSwatch, Settings, StemModelRow, ThemeConfig, Ui, UndoRow};

/// The player settings the page shows (from the "player" event).
#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct Pv {
    dj_mode: bool,
    hires_out: bool,
    normalize: String,
    crossfade: f32,
    sync_mix: bool,
    restore_tempo: bool,
    mix_play: String,
    mix_cue: u8,
    mix_stems: bool,
    mix_live: bool,
    radio: bool,
    stems_auto: bool,
    stems_parallel: u32,
    stems_model: String,
    use_gpu: bool,
    other_media: String,
    pause_others: bool,
    inhibit_idle: bool,
    stream_quality: String,
    download_quality: String,
}

#[derive(Default)]
struct St {
    pv: Pv,
    /// A stem model download: (model, got, total).
    stems_dl: Option<(String, u64, u64)>,
    stems_info: Value,
    update: Value,
    /// Theme accents being dragged in the picker (applied live, saved on release).
    live_accent: Option<(String, String)>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

fn win() -> AppWindow {
    app().ui()
}

fn on_settings() -> bool {
    win().global::<Nav>().get_route() == "settings"
}

// ---------------------------------------------------------------- player settings

fn apply_pv(p: &Pv) {
    let ui = win();
    let g = ui.global::<Settings>();
    g.set_dj_mode(p.dj_mode);
    g.set_hires_out(p.hires_out);
    g.set_normalize(p.normalize.as_str().into());
    g.set_crossfade(p.crossfade);
    g.set_sync_mix(p.sync_mix);
    g.set_restore_tempo(p.restore_tempo);
    g.set_mix_play(if p.mix_play.is_empty() { "varied".into() } else { p.mix_play.as_str().into() });
    g.set_mix_cue(p.mix_cue as i32);
    g.set_mix_stems(p.mix_stems);
    g.set_mix_live(p.mix_live);
    g.set_radio(p.radio);
    g.set_stems_auto(p.stems_auto);
    g.set_stems_parallel(p.stems_parallel.min(4) as i32);
    g.set_use_gpu(p.use_gpu);
    g.set_other_media(p.other_media.as_str().into());
    g.set_pause_others(p.pause_others);
    g.set_inhibit_idle(p.inhibit_idle);
    g.set_stream_quality(p.stream_quality.as_str().into());
    g.set_download_quality(p.download_quality.as_str().into());
    g.set_download_note(download_note(&p.download_quality).into());
    stream_note();
}

fn download_note(q: &str) -> String {
    let d = match q {
        "320" => "MP3 320 kbps: sounds the same to most ears, a third of a FLAC",
        "192" => "MP3 192 kbps: good on headphones, about 1.4 MB a minute",
        "128" => "MP3 128 kbps: fits the most music, about 1 MB a minute",
        _ => "The file as it is on the server (FLAC stays lossless)",
    };
    format!("{d}. The arrow next to any Download button picks another for that album.")
}

fn stream_note() {
    let q = ST.with(|s| s.borrow().pv.stream_quality.clone());
    let net = js(&cmd::network_state());
    let ui = win();
    let g = ui.global::<Settings>();
    g.set_offline_forced(b(&net, "forced"));
    let kbps = net.get("kbps").and_then(Value::as_f64);
    let text = match q.as_str() {
        "auto" | "" => match kbps {
            Some(k) => {
                let speed = if k >= 1000.0 { format!("{:.1} Mbit/s", k / 1000.0) } else { format!("{} kbit/s", k.round()) };
                let now = if k >= 3000.0 { "originals".to_string() } else { format!("{} kbps MP3", [320.0, 192.0, 128.0].into_iter().find(|t| k >= t * 3.0).unwrap_or(64.0)) };
                format!("Connection to your server: {speed}, so Auto streams {now}. It re-measures as you listen and download.")
            }
            None => "Auto times the start of each song while it has no recent measurement, and switches to a smaller MP3 if the original can't keep up.".into(),
        },
        "original" => "Always the original file. FLAC needs about 1 Mbit/s to keep up.".into(),
        q => format!("Songs above {q} kbps are converted to MP3 by your server (it needs ffmpeg, which Navidrome normally has). Smaller files play as they are."),
    };
    g.set_stream_note(format!("{text} Downloaded songs always play from disk.").into());
}

// ---------------------------------------------------------------- stems

fn stems_refresh() {
    let core = app().core().clone();
    blocking(move || (js(&cmd::stems_info(&core)), js(&cmd::stems_machine())), |(info, machine)| {
        ST.with(|s| s.borrow_mut().stems_info = info);
        stems_show();
        machine_show(&machine);
    });
}

fn model_title(id: &str) -> &'static str {
    if id == "fast" {
        "Fast"
    } else {
        "Full quality"
    }
}

fn stems_show() {
    let (info, dl) = ST.with(|s| (s.borrow().stems_info.clone(), s.borrow().stems_dl.clone()));
    if info.is_null() {
        return;
    }
    let ui = win();
    let g = ui.global::<Settings>();
    let setting = s(&info, "setting");
    let in_use = s(&info, "in_use");
    let pick = s(&info, "auto_pick");
    let why = s(&info, "auto_why");
    let speed = info.get("full_speed").and_then(Value::as_f64);
    g.set_stems_setting(if setting.is_empty() { "auto".into() } else { setting.as_str().into() });
    g.set_stems_ready(b(&info, "model_ready"));
    let rows: Vec<StemModelRow> = info
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|m| {
            let id = s(m, "id");
            let (progress, ptext) = match &dl {
                Some((mid, got, total)) if *mid == id => {
                    let fr = if *total > 0 { *got as f32 / *total as f32 } else { 0.0 };
                    (fr, format!("Downloading {} of {}", fmt_bytes(*got), fmt_bytes(*total)))
                }
                _ => (-1.0, String::new()),
            };
            let mem = u(m, "memory_mb");
            StemModelRow {
                id: id.as_str().into(),
                name: s(m, "name").into(),
                title: model_title(&id).into(),
                blurb: if id == "fast" {
                    "Separates several times faster, with less memory. A little more bleed between the stems; right for modest laptops."
                } else {
                    "The cleanest separation: crisp vocals and drums with little bleed. Needs a reasonably quick computer (or a GPU) to keep up."
                }
                .into(),
                size: fmt_bytes(u(m, "bytes")).into(),
                memory: if mem >= 1024 { format!("{:.1} GB", mem as f64 / 1024.0) } else { format!("{mem} MB") }.into(),
                downloaded: b(m, "downloaded"),
                in_use: id == in_use,
                chosen: if setting == "full" || setting == "fast" { id == setting } else { id == pick },
                progress,
                progress_text: ptext.into(),
            }
        })
        .collect();
    let pick_name = model_title(&pick);
    let auto_line = match (pick.as_str(), why.as_str(), speed) {
        ("full", "measured", Some(x)) => format!("Auto picks Full quality on this computer: it separated a track at {x:.1}× real time here, quick enough to have stems ready while a song plays."),
        ("fast", "measured", Some(x)) => format!("Auto picks Fast on this computer: the full model ran at only {x:.1}× real time here, too slow to have stems ready in time."),
        ("full", _, _) => "Auto picks Full quality: this computer looks quick enough for it. It times the first separation and switches to Fast if that turns out too slow.".to_string(),
        _ => "Auto picks Fast: this computer looks too modest to run the full model in time. It times a separation once it can and moves up to Full quality if it keeps up.".to_string(),
    };
    let auto_line = if setting == "auto" || setting.is_empty() { auto_line } else { format!("{auto_line} You've chosen {} instead.", model_title(&setting)) };
    g.set_stems_auto_line(auto_line.into());
    let wanted = if setting == "full" || setting == "fast" { setting.clone() } else { pick.clone() };
    let wanted_ready = rows.iter().any(|r| r.id.as_str() == wanted && r.downloaded);
    let status = if !b(&info, "model_ready") {
        format!("Nothing downloaded yet: download {} ({}) to separate stems.", model_title(&wanted), fmt_bytes(u(&info, "model_bytes")))
    } else if !wanted_ready {
        format!("{} isn't downloaded, so separations use {} for now. Download it to switch.", model_title(&wanted), model_title(&in_use))
    } else {
        let jobs = info.get("jobs").and_then(Value::as_array).map_or(0, |j| j.len());
        if jobs > 0 {
            format!("Separating {jobs} track{} now.", if jobs == 1 { "" } else { "s" })
        } else {
            String::new()
        }
    };
    let _ = pick_name;
    g.set_stems_status(status.into());
    g.set_stems_models(model(rows));
    let cache = u(&info, "cache_bytes");
    g.set_stems_cache(if cache > 0 { format!("{} of separated stems kept on disk, so tracks you've separated load straight away.", fmt_bytes(cache)) } else { "No separated stems on disk yet.".into() }.into());
}

fn machine_show(m: &Value) {
    let ui = win();
    let g = ui.global::<Settings>();
    let par = ST.with(|s| s.borrow().pv.stems_parallel);
    let mem = match (m.get("memory_gb").and_then(Value::as_f64), m.get("free_gb").and_then(Value::as_f64)) {
        (Some(t), Some(fr)) => format!(", {} GB memory ({fr:.1} GB free)", t.round()),
        _ => ", memory unknown".into(),
    };
    let what = if par == 0 {
        format!("Auto runs {} at once in the background and {} for songs you ask for.", u(m, "background"), u(m, "asked"))
    } else {
        format!("Running up to {par} at once, if there's free memory for them (about 1.1 GB each).")
    };
    g.set_machine_note(format!("This computer: {} CPU threads{mem}. {what}", u(m, "threads")).into());
    let api = s(m, "gpu_api");
    g.set_gpu_api(api.as_str().into());
    let mut note = Vec::new();
    if let Some(x) = m.get("stems_on").and_then(Value::as_str) {
        note.push(format!("Stems last ran on: {x}."));
    }
    if let Some(x) = m.get("beats_on").and_then(Value::as_str) {
        note.push(format!("Beat detection runs on: {x}."));
        if !ST.with(|s| s.borrow().pv.use_gpu) && x.starts_with("GPU") {
            note.push("Beat detection moves to the CPU when Blackbird next starts.".into());
        }
    }
    g.set_gpu_note(note.join(" ").into());
}

fn stems_download(id: String) {
    let a = app();
    let core = a.core().clone();
    let handle = core.app.clone();
    ST.with(|s| s.borrow_mut().stems_dl = Some((id.clone(), 0, 0)));
    stems_show();
    spawn(async move { cmd::stems_download_model(&core, handle, id).await }, |r| {
        ST.with(|s| s.borrow_mut().stems_dl = None);
        match r {
            Ok(()) => toast("Stem model downloaded"),
            Err(e) => toast(format!("Couldn't download the model: {e}")),
        }
        stems_refresh();
    });
}

// ---------------------------------------------------------------- updates

fn update_show(st: &Value) {
    ST.with(|s| s.borrow_mut().update = st.clone());
    let ui = win();
    let g = ui.global::<Settings>();
    g.set_upd_version(s(st, "current").into());
    let checked = st.get("checked_at").and_then(Value::as_i64);
    g.set_upd_checked(checked.map(fmt_when).unwrap_or_default().into());
    g.set_upd_auto_check(st.pointer("/settings/auto_check").and_then(Value::as_bool).unwrap_or(true));
    let latest = st.get("latest").cloned().unwrap_or(Value::Null);
    let available = b(st, "available");
    g.set_upd_available(available && !latest.is_null());
    g.set_upd_up_to_date(!available && !latest.is_null());
    g.set_upd_error(st.get("error").and_then(Value::as_str).map(|e| format!("Couldn't check: {e}")).unwrap_or_default().into());
    g.set_upd_cant_install(s(st, "cant_install").into());
    if !latest.is_null() {
        let ver = s(&latest, "version");
        g.set_upd_latest(ver.as_str().into());
        g.set_upd_latest_date(fmt_date(&s(&latest, "published")).into());
        g.set_upd_latest_url(s(&latest, "url").into());
        g.set_upd_has_asset(latest.get("asset").is_some_and(|a| !a.is_null()));
        g.set_upd_skipped(st.pointer("/settings/skip").and_then(Value::as_str) == Some(ver.as_str()));
        g.set_upd_notes(model(notes(&s(&latest, "notes"))));
    }
}

/// Release notes (Markdown) as plain lines: headings bold, bullets kept, the Downloads list dropped.
fn notes(md: &str) -> Vec<NoteLine> {
    let mut out = Vec::new();
    for l in md.lines() {
        let t = l.trim();
        if t.starts_with("**Downloads**") {
            break;
        }
        if t.is_empty() {
            continue;
        }
        let clean = t.replace("**", "").replace('`', "");
        if let Some(h) = clean.strip_prefix('#') {
            out.push(NoteLine { kind: 1, text: h.trim_start_matches('#').trim().into() });
        } else if let Some(x) = clean.strip_prefix("- ").or_else(|| clean.strip_prefix("* ")) {
            out.push(NoteLine { kind: 2, text: x.trim().into() });
        } else {
            out.push(NoteLine { kind: if t.starts_with("**") { 1 } else { 0 }, text: clean.into() });
        }
    }
    out
}

fn update_check() {
    let ui = win();
    ui.global::<Settings>().set_upd_checking(true);
    let core = app().core().clone();
    spawn(async move { blackbird_core::updater::update_check(&core).await }, |r| {
        let ui = win();
        let g = ui.global::<Settings>();
        g.set_upd_checking(false);
        match r {
            Ok(st) => update_show(&js(&st)),
            Err(e) => g.set_upd_error(e.into()),
        }
    });
}

fn update_install() {
    let st = ST.with(|s| s.borrow().update.clone());
    let Some(asset) = st.pointer("/latest/asset").filter(|a| !a.is_null()).cloned() else { return };
    let ver = st.pointer("/latest/version").and_then(Value::as_str).unwrap_or("").to_string();
    let mb = u(&asset, "size") as f64 / 1048576.0;
    let how = if cfg!(windows) {
        "Blackbird will close, the installer runs, and the new version opens."
    } else if cfg!(target_os = "macos") {
        "Blackbird will close, replace itself, and open again."
    } else {
        "Blackbird will replace itself and restart."
    };
    let title = format!("Install Blackbird {ver}? Downloads {} ({mb:.0} MB), checks it against GitHub's checksum, then installs it. {how} Your queue and decks are restored.", s(&asset, "name"));
    confirm(&title, "Install", || {
        let ui = win();
        let g = ui.global::<Settings>();
        g.set_upd_installing(true);
        g.set_upd_error("".into());
        g.set_upd_progress(-1.0);
        let core = app().core().clone();
        spawn(async move { blackbird_core::updater::update_install(&core).await }, |r| {
            if let Err(e) = r {
                let ui = win();
                let g = ui.global::<Settings>();
                g.set_upd_installing(false);
                g.set_upd_progress(-1.0);
                g.set_upd_error(e.into());
            }
        });
    });
}

fn update_settings(auto: Option<bool>, skip: Option<String>, clear: bool) {
    match blackbird_core::updater::update_settings(auto, skip.clone(), if clear { Some(true) } else { None }) {
        Ok(set) => {
            let mut st = ST.with(|s| s.borrow().update.clone());
            if let Some(o) = st.as_object_mut() {
                o.insert("settings".into(), js(&set));
            }
            update_show(&st);
            if let Some(v) = skip {
                win().global::<Ui>().set_update_version("".into());
                toast(format!("Skipping {v}; you'll hear about the next one"));
            }
        }
        Err(e) => toast(e),
    }
}

// ---------------------------------------------------------------- fix metadata settings

fn meta_refresh() {
    blocking(|| (js(&blackbird_core::metafix::metafix_settings()), js(&blackbird_core::metafix::metafix_history())), |(set, hist)| {
        let ui = win();
        let g = ui.global::<Settings>();
        let folder = s(&set, "folder");
        g.set_meta_folder(folder.as_str().into());
        g.set_meta_folder_set(!folder.is_empty());
        let rows: Vec<UndoRow> = hist
            .as_array()
            .into_iter()
            .flatten()
            .take(8)
            .map(|h| {
                let files = h.get("files").and_then(Value::as_array).map_or(0, |a| a.len());
                UndoRow {
                    id: s(h, "id").into(),
                    album: s(h, "album").into(),
                    detail: format!("{} · {files} file{} · {}", s(h, "artist"), if files == 1 { "" } else { "s" }, fmt_when(h.get("when").and_then(Value::as_i64).unwrap_or(0))).into(),
                }
            })
            .collect();
        g.set_meta_history(model(rows));
    });
}

fn meta_set_folder(folder: String) {
    let folder = folder.trim().to_string();
    let saved = blackbird_core::metafix::metafix_settings().folder.unwrap_or_default();
    if folder == saved {
        return;
    }
    match blackbird_core::metafix::metafix_set_folder(if folder.is_empty() { None } else { Some(folder.clone()) }) {
        Ok(()) => toast(if folder.is_empty() { "Music folder cleared" } else { "Music folder set" }),
        Err(e) => toast(e),
    }
    meta_refresh();
}

// ---------------------------------------------------------------- the rest

fn session_show() {
    let a = app();
    let ui = a.ui();
    let g = ui.global::<Settings>();
    match cmd::get_session(a.core()).map(|x| js(&x)) {
        Some(v) => {
            g.set_connected(true);
            let name = s(&v, "name");
            g.set_session_text(format!("{}{} as {}", if name.is_empty() { String::new() } else { format!("{name} · ") }, s(&v, "url"), s(&v, "user")).into());
        }
        None => {
            g.set_connected(false);
            g.set_session_text("".into());
        }
    }
}

fn local_show() {
    let core = app().core().clone();
    blocking(move || js(&cmd::local_status(&core)), |st| {
        let ui = win();
        let l = ui.global::<Local>();
        let folders: Vec<SharedString> = st.get("folders").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(SharedString::from)).collect()).unwrap_or_default();
        let scanning = b(&st, "scanning");
        l.set_folders(ModelRc::new(VecModel::from(folders)));
        l.set_scanning(scanning);
        let n = u(&st, "tracks");
        l.set_status(if scanning { format!("Scanning… {} / {}", u(&st, "done"), u(&st, "total")) } else { format!("{n} tracks indexed") }.into());
    });
}

fn wal_colors() {
    let ui = win();
    let cols: Vec<slint::Color> = match cmd::read_pywal() {
        Ok(v) => (0..16).filter_map(|i| v.pointer(&format!("/colors/color{i}")).and_then(Value::as_str).and_then(super::util::color)).collect(),
        Err(_) => Vec::new(),
    };
    ui.global::<Settings>().set_wal_colors(model(cols));
}

fn niri_show() {
    let st = blackbird_core::appearance::niri_blur_state();
    let ui = win();
    let g = ui.global::<Settings>();
    g.set_niri_available(b(&st, "available"));
    g.set_niri_mode(s(&st, "mode").into());
}

fn shown() {
    let a = app();
    session_show();
    stream_note();
    stems_refresh();
    meta_refresh();
    local_show();
    wal_colors();
    niri_show();
    let core = a.core().clone();
    blocking(move || cmd::analysis_outdated(&core), |n| win().global::<Settings>().set_outdated(n as i32));
    // Updates: what's known, or a check now if there's never been one.
    let st = js(&blackbird_core::updater::update_status(a.core()));
    if st.get("checked_at").is_some_and(|c| !c.is_null()) {
        update_show(&st);
    } else {
        update_show(&st);
        update_check();
    }
}

fn set_bool(key: &str, v: bool) {
    let a = app();
    let core = a.core();
    let p = ST.with(|s| s.borrow().pv.clone());
    match key {
        "dj-mode" => cmd::set_dj_mode(core, v),
        "hires-out" => cmd::set_hires_out(core, v),
        "sync-mix" => cmd::set_crossfade(core, p.crossfade, v),
        "restore-tempo" => cmd::set_restore_tempo(core, v),
        "mix-stems" => cmd::set_mix_stems(core, v),
        "mix-live" => cmd::set_mix_live(core, v),
        "radio" => cmd::set_radio(core, v),
        "stems-auto" => cmd::set_stems_auto(core, v),
        "use-gpu" => {
            cmd::set_use_gpu(core, v);
            later(300, stems_refresh);
        }
        "pause-others" => cmd::set_media_behaviour(core, p.other_media.clone(), v, p.inhibit_idle),
        "inhibit-idle" => cmd::set_media_behaviour(core, p.other_media.clone(), p.pause_others, v),
        "offline" => {
            cmd::set_offline_mode(core, v);
            later(100, stream_note);
        }
        "update-auto" => update_settings(Some(v), None, false),
        "ambient" => {
            crate::prefs::set("blackbird-ambient", if v { "on" } else { "off" });
            a.ui().global::<Settings>().set_ambient(v);
            super::fullscreen::set_ambient(v);
        }
        "layout-locked" => {
            a.ui().global::<Ui>().set_locked(v);
            crate::bridge::shell::set_locked(v);
        }
        _ => {}
    }
}

fn set_str(key: &str, v: &str) {
    let a = app();
    let core = a.core();
    let p = ST.with(|s| s.borrow().pv.clone());
    match key {
        "normalize" => cmd::set_normalize(core, v.into()),
        "mix-play" => cmd::set_mix_play(core, v.into()),
        "stems-model" => {
            cmd::set_stems_model(core, v.into());
            later(150, stems_refresh);
        }
        "stream-quality" => cmd::set_stream_quality(core, v.into()),
        "download-quality" => cmd::set_download_quality(core, v.into()),
        "other-media" => cmd::set_media_behaviour(core, v.into(), p.pause_others, p.inhibit_idle),
        "meta-folder" => meta_set_folder(v.to_string()),
        "niri-mode" => {
            let strength = a.ui().global::<ThemeConfig>().get_blur_strength();
            let r = blackbird_core::appearance::set_niri_blur(v.into(), if strength > 0 { Some(strength as u8) } else { None });
            let ui = a.ui();
            ui.global::<ThemeConfig>().set_niri_note(r.unwrap_or_else(|e| e).into());
            niri_show();
        }
        _ => {}
    }
}

fn set_num(key: &str, v: f32) {
    let a = app();
    let core = a.core();
    let p = ST.with(|s| s.borrow().pv.clone());
    match key {
        "crossfade" => cmd::set_crossfade(core, v.round(), p.sync_mix),
        "mix-cue" => cmd::set_mix_cue(core, v.round().clamp(0.0, 8.0) as u8),
        "stems-parallel" => {
            cmd::set_stems_parallel(core, v.round().max(0.0) as u32);
            later(200, stems_refresh);
        }
        "niri-strength" => {
            let ui = a.ui();
            let cfg = ui.global::<ThemeConfig>();
            let n = v.round().clamp(1.0, 5.0) as i32;
            cfg.set_blur_strength(n);
            cfg.invoke_apply();
            // The theme re-applies "windows behind"; keep "wallpaper only" if that's chosen.
            let mode = s(&blackbird_core::appearance::niri_blur_state(), "mode");
            let want = ui.global::<Settings>().get_niri_mode().to_string();
            if want == "wallpaper" && mode != "wallpaper" {
                let r = blackbird_core::appearance::set_niri_blur("wallpaper".into(), Some(n as u8));
                cfg.set_niri_note(r.unwrap_or_else(|e| e).into());
            }
            niri_show();
        }
        _ => {}
    }
}

fn set_color(key: &str, c: slint::Color, done: bool) {
    let ui = win();
    let cfg = ui.global::<ThemeConfig>();
    let h = hex(c);
    let (a1, a2) = ST.with(|s| {
        let mut s = s.borrow_mut();
        let cur = s.live_accent.clone().unwrap_or_else(|| super::super::theme::accents(&ui));
        let next = if key == "accent2" { (cur.0, h.clone()) } else { (h.clone(), cur.1) };
        s.live_accent = if done { None } else { Some(next.clone()) };
        next
    });
    if done {
        if key == "accent2" {
            cfg.set_accent2(h.as_str().into());
        } else {
            cfg.set_accent(h.as_str().into());
        }
        crate::bridge::theme::set_accent_override(&ui, None);
        cfg.invoke_apply();
    } else {
        // While dragging: show it without saving each step.
        crate::bridge::theme::set_accent_override(&ui, Some((&a1, &a2)));
    }
}

fn act(key: &str, arg: &str) {
    let a = app();
    let core = a.core().clone();
    match key {
        "wal-refresh" => wal_colors(),
        "niri-refresh" => later(200, niri_show),
        "reanalyse" => {
            cmd::update_library_analysis(&core);
            a.ui().global::<Settings>().set_outdated(0);
        }
        "stems-download" => stems_download(arg.to_string()),
        "stems-clear" => confirm("Delete the separated stems kept on disk? Tracks are separated again when they're needed.", "Delete", || {
            blocking(cmd::stems_clear_cache, |_| {
                toast("Cleared the saved stems");
                stems_refresh();
            });
        }),
        "update-check" => update_check(),
        "update-install" => update_install(),
        "update-skip" => {
            let v = ST.with(|s| s.borrow().update.pointer("/latest/version").and_then(Value::as_str).map(String::from));
            if let Some(v) = v {
                update_settings(None, Some(v), false);
            }
        }
        "update-unskip" => update_settings(None, None, true),
        "update-page" => {
            let url = a.ui().global::<Settings>().get_upd_latest_url().to_string();
            if let Err(e) = cmd::open_url(url) {
                toast(e);
            }
        }
        "meta-browse" => super::util::pick_folder("The folder Navidrome scans", |p| {
            if let Some(p) = p {
                meta_set_folder(p);
            }
        }),
        "meta-undo" => {
            let id = arg.to_string();
            spawn(async move { blackbird_core::metafix::metafix_undo(&core, id).await }, |r| {
                match r {
                    Ok(n) => toast(format!("Put back the old tags on {n} file{}", if n == 1 { "" } else { "s" })),
                    Err(e) => toast(e),
                }
                meta_refresh();
            });
        }
        "layout-reset" => {
            // The shell keeps the layout in memory: drop the saved one and the sidebar order,
            // then show the defaults by toggling through what's open.
            reset_layout();
        }
        "logout" => confirm("Sign out of your server? Downloads stay; streaming stops until you sign in again.", "Sign out", || {
            let a = app();
            cmd::logout(a.core());
            shell::set_server(false);
            let ui = a.ui();
            ui.global::<Ui>().set_logged_in(false);
            session_show();
        }),
        "connect" => {
            crate::prefs::set("blackbird-local-only", "0");
            a.ui().global::<Ui>().set_logged_in(false);
        }
        _ => {}
    }
}

/// Back to the default panels (Queue, Equalizer, Now Playing closed; sidebar auto) and the
/// default sidebar order.
fn reset_layout() {
    crate::bridge::shell::reset_layout();
    set_bool("layout-locked", false);
    toast("Layout reset");
}

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    let g = ui.global::<Settings>();
    g.set_is_windows(cfg!(windows));
    g.set_is_mac(cfg!(target_os = "macos"));
    g.set_ambient(crate::prefs::get_or("blackbird-ambient", "on") != "off");
    let presets = [
        ("Midnight", ["#0a0b0f", "#14161d", "#e4e5ee", "#7c5cff", "#00d1b2"]),
        ("Graphite", ["#0e0e0e", "#1a1a1a", "#ececec", "#ff7a45", "#4cc9f0"]),
        ("Nord", ["#242933", "#2e3440", "#eceff4", "#88c0d0", "#b48ead"]),
        ("Forest", ["#0b100e", "#141d18", "#e2ebe5", "#7bd389", "#f4a261"]),
        ("Rose", ["#120d10", "#1e161b", "#f1e6ec", "#ff5c8a", "#ffd166"]),
        ("Daylight", ["#dfe1e7", "#f7f7fa", "#1b1c22", "#5b4cff", "#e0457b"]),
    ];
    let c = |h: &str| super::util::color(h).unwrap_or_default();
    g.set_presets(model(
        presets.iter().map(|(n, p)| PresetSwatch { name: (*n).into(), bg: c(p[0]), panel: c(p[1]), text: c(p[2]), accent: c(p[3]), accent2: c(p[4]) }).collect(),
    ));

    let pv: Pv = serde_json::from_value(js(&ctx.core.player_view())).unwrap_or_default();
    ST.with(|s| s.borrow_mut().pv = pv.clone());
    apply_pv(&pv);
    session_show();
    ctx.hub.on("player", |v| {
        let Ok(p) = serde_json::from_value::<Pv>(v.clone()) else { return };
        let changed_parallel = ST.with(|s| {
            let mut s = s.borrow_mut();
            let c = s.pv.stems_parallel != p.stems_parallel || s.pv.stems_model != p.stems_model;
            s.pv = p.clone();
            c
        });
        apply_pv(&p);
        if changed_parallel && on_settings() {
            stems_refresh();
        }
    });
    ctx.hub.on("network", |_| stream_note());
    ctx.hub.on("stems-model", |v| {
        let a = v.as_array();
        let got = a.and_then(|a| a.first()).and_then(Value::as_u64).unwrap_or(0);
        let total = a.and_then(|a| a.get(1)).and_then(Value::as_u64).unwrap_or(0);
        let m = a.and_then(|a| a.get(2)).and_then(Value::as_str).unwrap_or("").to_string();
        ST.with(|s| s.borrow_mut().stems_dl = Some((m, got, total)));
        if on_settings() {
            stems_show();
        }
    });
    ctx.hub.on("stems", |_| {
        if on_settings() {
            stems_refresh();
        }
    });
    ctx.hub.on("update-progress", |v| {
        let got = v.get(0).and_then(Value::as_u64).unwrap_or(0);
        let total = v.get(1).and_then(Value::as_u64).unwrap_or(1).max(1);
        let ui = win();
        let g = ui.global::<Settings>();
        g.set_upd_progress((got as f64 / total as f64).min(1.0) as f32);
        g.set_upd_progress_text(
            if got >= total { "Installing…".to_string() } else { format!("Downloading {:.1} of {:.1} MB", got as f64 / 1048576.0, total as f64 / 1048576.0) }.into(),
        );
    });
    ctx.hub.on("update-available", |v| {
        if on_settings() {
            update_show(v);
        }
    });
    ctx.hub.on("local-scan", |_| {
        if on_settings() {
            local_show();
        }
    });
    ctx.hub.on("local-changed", |_| {
        if on_settings() {
            local_show();
        }
    });

    g.on_shown(shown);
    g.on_set_bool(|k, v| set_bool(&k, v));
    g.on_set_str(|k, v| set_str(&k, &v));
    g.on_set_num(|k, v| set_num(&k, v));
    g.on_set_color(|k, c, done| set_color(&k, c, done));
    g.on_act(|k| act(&k, ""));
    g.on_act_arg(|k, a| act(&k, &a));
    let _ = (f, ModelRc::<SharedString>::default().row_count());
}
