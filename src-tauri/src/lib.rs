mod appearance;
pub mod audio;
mod commands;
mod config;
mod downloads;
mod netstate;
mod library;
mod awake;
mod cast;
mod castvideo;
mod livestream;
mod ma;
mod genres;
mod infosync;
mod flow;
mod lyrics;
mod metafix;
mod updater;
mod radio;
mod sendspin;
mod share;
mod media;
mod midi;
mod peq;
pub mod gpu;
#[cfg(target_os = "linux")]
mod mediabus;
mod player;
mod subsonic;

use std::sync::Arc;

use parking_lot::Mutex;
use tauri::Manager;

use audio::engine::Engine;
use player::Core;

/// Dev-only test hook: if SKYLARK_CTL points at a file, each line appended to it
/// is sent to the webview as JS to evaluate (see `window.__dd` in main.tsx). The page only
/// listens when served by the dev server, so in a packaged app this does nothing.
fn dev_ctl(app: tauri::AppHandle) {
    use tauri::Emitter;
    let Some(path) = std::env::var_os("SKYLARK_CTL") else { return };
    std::thread::spawn(move || {
        let mut seen = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            if (text.len() as u64) < seen {
                seen = 0;
            }
            for line in text[seen as usize..].lines().filter(|l| !l.trim().is_empty()) {
                let _ = app.emit("dev-eval", line.to_string());
            }
            seen = text.len() as u64;
        }
    });
}

/// %XX escapes in a URL path segment.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn run() {
    config::migrate_from_deckify();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        // The window only ever shows the app: a picture or link dropped on it (or anything else
        // that would load another page in its place) is refused, or there'd be no way back.
        .plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("stay-in-app")
                .on_navigation(|_, url| {
                    // The app's own origin: tauri://localhost (Linux, macOS), http://tauri.localhost
                    // (Windows), the dev server; never a picture's own address (covers come from the
                    // server, or skylark-cover:// for local albums).
                    let ours = matches!(url.scheme(), "tauri" | "about")
                        || matches!(url.scheme(), "http" | "https") && matches!(url.host_str(), Some("tauri.localhost" | "localhost" | "127.0.0.1"));
                    if !ours {
                        eprintln!("kept the window on the app (it tried to load {url})");
                    }
                    ours
                })
                .build(),
        )
        // Local album art: skylark-cover://localhost/<album id>; covers saved with downloads:
        // skylark-cover://localhost/dl/<cover id>
        .register_asynchronous_uri_scheme_protocol("skylark-cover", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            let id = request.uri().path().trim_start_matches('/').to_string();
            std::thread::spawn(move || {
                let core = app.state::<Arc<Core>>();
                let found = match id.strip_prefix("dl/") {
                    Some(c) => core.downloads.cover(&percent_decode(c)).map(|b| (b, "image/jpeg".to_string())),
                    None => core.local.cover(&id).map(|(b, m)| (b, m.to_string())),
                };
                let resp = match found {
                    Some((bytes, mime)) => tauri::http::Response::builder()
                        .header(tauri::http::header::CONTENT_TYPE, mime)
                        .header(tauri::http::header::CACHE_CONTROL, "max-age=86400")
                        .header(tauri::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                        .body(bytes),
                    None => tauri::http::Response::builder().status(404).body(Vec::new()),
                };
                responder.respond(resp.expect("valid response"));
            });
        })
        .setup(|app| {
            // Name our audio stream properly in PipeWire/Pulse (volume mixers, "now playing" UIs).
            #[cfg(target_os = "linux")]
            {
                if std::env::var_os("PIPEWIRE_PROPS").is_none() {
                    std::env::set_var(
                        "PIPEWIRE_PROPS",
                        r#"{ application.name = "Skylark" application.icon-name = "skylark" media.role = "Music" media.name = "Skylark" node.name = "Skylark" }"#,
                    );
                }
                if std::env::var_os("PULSE_PROP").is_none() {
                    std::env::set_var("PULSE_PROP", "application.name=Skylark application.icon_name=skylark media.role=music");
                }
            }
            let engine = Arc::new(Mutex::new(Engine::new(48000)));
            if let Err(e) = audio::output::start(engine.clone()) {
                eprintln!("audio output failed: {e:#}");
                engine.lock().output_error = Some(format!("{e:#}"));
            }
            let core = Core::new(app.handle().clone(), engine);
            if let Some(session) = config::load::<subsonic::Session>(&config::session_path()) {
                *core.api.write() = Some(subsonic::Subsonic::new(session));
                core.sync_track_info();
            }
            core.load_pads();
            if core.player.lock().settings.hires_out {
                audio::output::allow_rate_switching(true);
                netstate::PREFER_HIRES.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            midi::spawn(core.clone(), core.midi.clone());
            core.restore_session();
            // Results from an older detector stay in use (lists, Auto DJ); a song is analysed
            // again only when it's loaded on a deck, or when you ask (Settings). Not here: a
            // whole library at start brings a small machine to its knees.
            if core.player.lock().settings.share_on {
                if let Err(e) = share::start(&core) {
                    eprintln!("couldn't restart sharing: {e:#}");
                }
            }
            {
                let c = core.clone();
                let c2 = core.clone();
                let forced = core.player.lock().settings.offline_mode;
                netstate::spawn_watcher(
                    app.handle().clone(),
                    forced,
                    Arc::new(move || c.api.read().clone()),
                    Box::new(move || c2.back_online()),
                );
                // Carry on with downloads left over from last time (they wait while offline).
                if let Some(api) = core.api.read().clone() {
                    core.downloads.resume(app.handle().clone(), api);
                }
                // Playlists kept in sync for offline: catch up with the server shortly after start.
                let c3 = core.clone();
                let app3 = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    let api = c3.api.read().clone();
                    if let (Some(api), false) = (api, netstate::is_offline()) {
                        if let Err(e) = c3.downloads.sync(app3, api).await {
                            eprintln!("download sync failed: {e:#}");
                        }
                    }
                });
            }
            core.spawn_conductor();
            core.spawn_prefetcher();
            updater::spawn(core.clone());
            // OS media keys / now-playing widgets.
            #[cfg(windows)]
            let hwnd = app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map(|h| h.0 as usize);
            #[cfg(not(windows))]
            let hwnd = None;
            *core.media.lock() = Some(media::spawn(core.clone(), hwnd));
            #[cfg(target_os = "linux")]
            {
                *core.bus.lock() = Some(mediabus::spawn(core.clone()));
            }
            dev_ctl(app.handle().clone());
            app.manage(core);
            let dac = peq::Peq::new();
            peq::spawn_watcher(dac.clone(), app.handle().clone());
            app.manage(dac);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            appearance::set_window_color,
            appearance::set_niri_blur,
            appearance::niri_blur_state,
            commands::get_session,
            commands::login,
            commands::logout,
            commands::api,
            commands::player_state,
            commands::engine_state,
            commands::play_queue,
            commands::play_index,
            commands::queue_add,
            commands::queue_remove,
            commands::queue_move,
            commands::queue_clear,
            commands::queue_insert,
            commands::queue_remove_many,
            commands::queue_remove_artist,
            commands::queue_move_many,
            commands::queue_clear_played,
            commands::queue_shuffle_upcoming,
            commands::queue_replan,
            commands::next,
            commands::skip_deck,
            commands::flow_order,
            commands::queue_scatter,
            commands::debug_flags,
            commands::prev,
            commands::toggle_play,
            commands::seek,
            commands::set_shuffle,
            commands::set_repeat,
            commands::set_crossfade,
            commands::set_volume,
            commands::set_auto,
            commands::set_media_behaviour,
            commands::set_normalize,
            commands::set_restore_tempo,
            commands::set_mix_play,
            commands::set_mix_stems,
            commands::set_mix_cue,
            commands::set_mix_live,
            commands::set_eq,
            commands::set_dj_mode,
            commands::deck_load,
            commands::deck_toggle,
            commands::deck_cue,
            commands::deck_seek,
            commands::deck_set,
            commands::deck_sync,
            commands::deck_set_bpm,
            commands::deck_loop,
            commands::deck_hotcue,
            commands::deck_scratch,
            commands::deck_keylock,
            commands::mix_to,
            commands::deck_grid,
            commands::record_start,
            commands::record_stop,
            commands::pad_trigger,
            commands::pad_release,
            commands::pad_load_file,
            commands::pad_edit,
            commands::pad_swap,
            commands::pad_peaks,
            commands::pad_quant,
            commands::pad_bank,
            commands::pad_capture,
            commands::pad_load,
            commands::pad_clear,
            commands::pad_gain,
            commands::pads_stop,
            commands::pads_reset,
            commands::midi_status,
            peq::peq_status,
            peq::peq_read,
            peq::peq_write,
            peq::peq_extras,
            peq::peq_set_dac_filter,
            peq::peq_set_high_gain,
            peq::peq_grant_access,
            commands::midi_learn,
            commands::midi_clear,
            commands::midi_invert,
            commands::mix_cancel,
            commands::set_cue_mode,
            commands::set_crossfader,
            commands::get_waveform,
            commands::waveform_rate,
            commands::tempo_check_songs,
            commands::tempo_clip,
            commands::tempo_vote,
            commands::download_songs,
            commands::list_downloads,
            commands::download_progress,
            commands::delete_download,
            commands::downloads_dir,
            commands::download_collections,
            commands::remove_download_collection,
            commands::downloads_pause,
            commands::downloads_cancel,
            commands::downloads_retry,
            commands::downloads_dismiss,
            commands::download_collection_quality,
            commands::download_collection_sync,
            commands::downloads_sync,
            commands::downloads_storage,
            commands::download_cover_ids,
            commands::network_state,
            commands::set_offline_mode,
            commands::set_stream_quality,
            commands::set_download_quality,
            commands::read_pywal,
            commands::local_status,
            commands::local_set_folders,
            commands::local_rescan,
            commands::local_albums,
            commands::local_album,
            commands::local_artists,
            commands::local_artist,
            commands::local_tracks,
            commands::local_search,
            commands::pywal_wallpaper,
            commands::dev_log,
            commands::lyrics,
            commands::share_start,
            commands::share_stop,
            commands::share_status,
            commands::share_set_perms,
            commands::cast_discover,
            commands::cast_start,
            commands::cast_stop,
            commands::ma_status,
            commands::ma_login,
            commands::ma_logout,
            commands::ma_login_browser,
            commands::ma_login_cancel,
            commands::cast_status,
            commands::cast_volume,
            commands::cast_mute_local,
            commands::set_radio,
            commands::radio_station,
            commands::set_cast_video,
            commands::debug_cast_video,
            commands::debug_sendspin,
            commands::set_cast_smooth,
            commands::open_url,
            commands::cast_resync,
            commands::stems_info,
            commands::stems_download_model,
            commands::stems_separate,
            commands::stems_cancel,
            commands::deck_stem,
            commands::stems_clear_cache,
            commands::track_info,
            commands::analyse_songs,
            commands::analyse_cancel,
            commands::analysis_outdated,
            commands::set_hires_out,
            commands::ui_demand,
            commands::update_library_analysis,
            commands::automix_override,
            commands::set_stems_auto,
            commands::set_stems_parallel,
            commands::stems_machine,
            commands::set_use_gpu,
            metafix::metafix_settings,
            metafix::metafix_set_folder,
            metafix::metafix_propose,
            metafix::metafix_apply,
            metafix::metafix_history,
            metafix::metafix_undo,
            metafix::metafix_check,
            metafix::metafix_auto,
            metafix::metafix_albums,
            metafix::server_rescan,
            updater::update_status,
            updater::update_check,
            updater::update_settings,
            updater::update_install,
            commands::genre_info,
            commands::genre_distances,
            commands::genre_mix,
            commands::genre_songs,
            commands::clear_genre_focus,
            commands::era_mix,
            commands::clear_era_focus,
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app, ev| {
            if let tauri::RunEvent::Exit = ev {
                // Settings are saved shortly after changes; write any still pending.
                if let Some(core) = app.try_state::<std::sync::Arc<player::Core>>() {
                    core.flush_settings(true);
                }
            }
        });
}
