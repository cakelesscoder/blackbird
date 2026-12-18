//! Blackbird's native interface (Slint). The backend is `blackbird-core`; this crate draws it.

// No console window beside the app on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod bridge;
mod covers;
mod prefs;
mod ctx;
mod sandbox;
mod shot;
mod window;

slint::include_modules!();

use std::sync::Arc;

fn main() {
    let shot = shot::Script::from_args();
    // BLACKBIRD_APP_ID=blackbird-native runs a preview under its own name: own settings, data and
    // downloads folder, own media-player name, so the installed Blackbird is never touched.
    let app_id: &'static str = Box::leak(std::env::var("BLACKBIRD_APP_ID").unwrap_or_else(|_| "blackbird".into()).into_boxed_str());
    blackbird_core::config::set_app_id(app_id);
    sandbox::seed();
    if let Some(s) = &shot {
        std::env::set_var("BLACKBIRD_SILENT", "1");
        shot::install_platform(s);
    } else {
        window::select_backend(app_id);
    }

    let ui = AppWindow::new().expect("create window");
    let hub = ctx::Hub::new();
    let app = blackbird_core::host::AppHandle::new(hub.sink(), |code| {
        let _ = slint::invoke_from_event_loop(move || {
            let _ = slint::quit_event_loop();
            std::process::exit(code);
        });
    })
    .with_filter(hub.filter());
    // The window first, so its handle exists for the media keys (Windows); it draws once the
    // event loop runs, after everything below is wired up.
    let hwnd = if shot.is_none() {
        ui.show().expect("show window");
        window::hwnd(&ui)
    } else {
        None
    };
    let started = blackbird_core::start(app, hwnd);
    let ctx = Arc::new(ctx::Ctx { core: started.core.clone(), peq: started.peq, hub, covers: covers::Covers::new(started.core.clone()) });
    if shot.is_none() {
        window::install(&ui, &ctx);
    }
    bridge::install(&ui, &ctx);
    // Hand the media keys their window as soon as there is one.
    #[cfg(windows)]
    let window_wait = std::rc::Rc::new(slint::Timer::default());
    #[cfg(windows)]
    if shot.is_none() && hwnd.is_none() {
        let weak = ui.as_weak();
        let timer = std::rc::Rc::downgrade(&window_wait);
        window_wait.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(100), move || {
            if let Some(h) = weak.upgrade().and_then(|ui| window::hwnd(&ui)) {
                let _ = blackbird_core::media::WINDOW.set(h);
                if let Some(t) = timer.upgrade() {
                    t.stop();
                }
            }
        });
    }

    match shot {
        Some(s) => shot::run(&ui, &ctx, s),
        None => ui.run().expect("run"),
    }
    prefs::save_now();
    blackbird_core::shutdown(&started.core);
}
