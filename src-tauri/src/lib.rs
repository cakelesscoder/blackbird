pub mod audio;
mod commands;
mod config;
mod downloads;
mod player;
mod subsonic;

use std::sync::Arc;

use parking_lot::Mutex;
use tauri::Manager;

use audio::engine::Engine;
use player::Core;

pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let engine = Arc::new(Mutex::new(Engine::new(48000)));
            if let Err(e) = audio::output::start(engine.clone()) {
                eprintln!("audio output failed: {e:#}");
                engine.lock().output_error = Some(format!("{e:#}"));
            }
            let core = Core::new(app.handle().clone(), engine);
            if let Some(session) = config::load::<subsonic::Session>(&config::session_path()) {
                *core.api.write() = Some(subsonic::Subsonic::new(session));
            }
            core.spawn_conductor();
            app.manage(core);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_session,
            commands::login,
            commands::import_feishin,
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
            commands::next,
            commands::prev,
            commands::toggle_play,
            commands::seek,
            commands::set_shuffle,
            commands::set_repeat,
            commands::set_crossfade,
            commands::set_volume,
            commands::set_auto,
            commands::set_eq,
            commands::set_dj_mode,
            commands::deck_load,
            commands::deck_toggle,
            commands::deck_cue,
            commands::deck_seek,
            commands::deck_set,
            commands::deck_sync,
            commands::set_crossfader,
            commands::get_waveform,
            commands::waveform_rate,
            commands::download_songs,
            commands::list_downloads,
            commands::download_progress,
            commands::delete_download,
            commands::downloads_dir,
            commands::read_pywal,
            commands::pywal_wallpaper,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
