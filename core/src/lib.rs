pub mod host;
pub mod appearance;
pub mod audio;
pub mod commands;
pub mod config;
pub mod downloads;
pub mod netstate;
pub mod library;
mod awake;
mod cast;
pub mod castvideo;
mod livestream;
mod ma;
mod genres;
pub mod infosync;
mod flow;
mod lyrics;
pub mod metafix;
pub mod updater;
mod radio;
mod sendspin;
mod share;
pub mod media;
mod midi;
pub mod peq;
pub mod gpu;
#[cfg(target_os = "linux")]
mod mediabus;
pub mod player;
pub mod subsonic;

use std::sync::Arc;

use parking_lot::Mutex;

use audio::engine::Engine;
use player::Core;

// Linux GPU support (see build.rs): every Dawn function ONNX Runtime calls lands here and jumps
// to the copy `gpu::dawn` loads at run time. Nothing calls them until it has. (Unit tests have
// their own, in gpu.rs.)
#[cfg(all(target_os = "linux", target_arch = "x86_64", dawn_embedded, not(test)))]
mod dawn_tramp {
    include!(concat!(env!("OUT_DIR"), "/dawn_syms.rs"));
    #[no_mangle]
    static mut BLACKBIRD_DAWN_TAB: [usize; DAWN_SYMS.len()] = [0; DAWN_SYMS.len()];
    std::arch::global_asm!(include_str!(concat!(env!("OUT_DIR"), "/dawn_tramp.s")));

    pub fn table() -> *mut usize {
        &raw mut BLACKBIRD_DAWN_TAB as *mut usize
    }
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

/// Cover art served from disk: local albums (`la-…`) and covers saved with downloads (`dl/<id>`).
pub fn cover_bytes(core: &Core, id: &str) -> Option<(Vec<u8>, String)> {
    match id.strip_prefix("dl/") {
        Some(c) => core.downloads.cover(&percent_decode(c)).map(|b| (b, "image/jpeg".to_string())),
        None => core.local.cover(id).map(|(b, m)| (b, m.to_string())),
    }
}

/// The backend and its DAC equaliser watcher, running.
pub struct Started {
    pub core: Arc<Core>,
    pub peq: Arc<peq::Peq>,
}

/// Start everything behind the interface. `app` receives the backend's events; `hwnd` is the
/// main window's handle on Windows (media keys need it).
pub fn start(app: host::AppHandle, hwnd: Option<usize>) -> Started {
    config::migrate_old_names();
    #[cfg(all(target_os = "linux", target_arch = "x86_64", dawn_embedded, not(test)))]
    gpu::set_dawn_table(dawn_tramp::table());
    // Name our audio stream properly in PipeWire/Pulse (volume mixers, "now playing" UIs).
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("PIPEWIRE_PROPS").is_none() {
            std::env::set_var(
                "PIPEWIRE_PROPS",
                format!(r#"{{ application.name = "Blackbird" application.icon-name = "blackbird" media.role = "Music" media.name = "Blackbird" node.name = "{}" }}"#, config::app_label()),
            );
        }
        if std::env::var_os("PULSE_PROP").is_none() {
            std::env::set_var("PULSE_PROP", "application.name=Blackbird application.icon_name=blackbird media.role=music");
        }
    }
    // BLACKBIRD_SILENT (headless screenshot runs): no audio device, media keys, MIDI or sharing.
    let silent = std::env::var_os("BLACKBIRD_SILENT").is_some();
    let engine = Arc::new(Mutex::new(Engine::new(48000)));
    if silent {
        engine.lock().output_error = Some("silent run".into());
    } else if let Err(e) = audio::output::start(engine.clone()) {
        eprintln!("audio output failed: {e:#}");
        engine.lock().output_error = Some(format!("{e:#}"));
    }
    let core = Core::new(app.clone(), engine);
    if let Some(session) = config::load::<subsonic::Session>(&config::session_path()) {
        *core.api.write() = Some(subsonic::Subsonic::new(session));
        core.sync_track_info();
    }
    core.load_pads();
    if core.player.lock().settings.hires_out {
        audio::output::allow_rate_switching(true);
        netstate::PREFER_HIRES.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if !silent {
        midi::spawn(core.clone(), core.midi.clone());
    }
    core.restore_session();
    // Results from an older detector stay in use (lists, Auto DJ); a song is analysed
    // again only when it's loaded on a deck, or when you ask (Settings). Not here: a
    // whole library at start brings a small machine to its knees.
    if !silent && core.player.lock().settings.share_on {
        if let Err(e) = share::start(&core) {
            eprintln!("couldn't restart sharing: {e:#}");
        }
    }
    {
        let c = core.clone();
        let c2 = core.clone();
        let forced = core.player.lock().settings.offline_mode;
        netstate::spawn_watcher(
            app.clone(),
            forced,
            Arc::new(move || c.api.read().clone()),
            Box::new(move || c2.back_online()),
        );
        // Carry on with downloads left over from last time (they wait while offline).
        if let Some(api) = core.api.read().clone() {
            core.downloads.resume(app.clone(), api);
        }
        // Playlists kept in sync for offline: catch up with the server shortly after start.
        let c3 = core.clone();
        let app3 = app.clone();
        crate::host::async_runtime::spawn(async move {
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
    // A preview build (another app id) never replaces itself with a release.
    if !silent && config::app_id() == "blackbird" {
        updater::spawn(core.clone());
    }
    // OS media keys / now-playing widgets.
    if !silent {
        *core.media.lock() = Some(media::spawn(core.clone(), hwnd));
        #[cfg(target_os = "linux")]
        {
            *core.bus.lock() = Some(mediabus::spawn(core.clone()));
        }
    }
    let peq = peq::Peq::new();
    peq::spawn_watcher(peq.clone(), app.clone());
    Started { core, peq }
}

/// Before quitting: settings are saved shortly after changes; write any still pending.
pub fn shutdown(core: &Core) {
    core.flush_settings(true);
}
