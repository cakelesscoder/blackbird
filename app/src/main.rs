//! Skylark's native interface (Slint). The backend is `skylark-core`; this crate draws it.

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
    // SKYLARK_APP_ID=skylark-native runs a preview under its own name: own settings, data and
    // downloads folder, own media-player name, so the installed Skylark is never touched.
    let app_id: &'static str = Box::leak(std::env::var("SKYLARK_APP_ID").unwrap_or_else(|_| "skylark".into()).into_boxed_str());
    skylark_core::config::set_app_id(app_id);
    sandbox::seed();
    if let Some(s) = &shot {
        std::env::set_var("SKYLARK_SILENT", "1");
        shot::install_platform(s);
    } else {
        window::select_backend(app_id);
    }

    let ui = AppWindow::new().expect("create window");
    let hub = ctx::Hub::new();
    let app = skylark_core::host::AppHandle::new(hub.sink(), |code| {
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
    let started = skylark_core::start(app, hwnd);
    let ctx = Arc::new(ctx::Ctx { core: started.core.clone(), peq: started.peq, hub, covers: covers::Covers::new(started.core.clone()) });
    if shot.is_none() {
        window::install(&ui, &ctx);
    }
    bridge::install(&ui, &ctx);

    match shot {
        Some(s) => shot::run(&ui, &ctx, s),
        None => ui.run().expect("run"),
    }
    prefs::save_now();
    skylark_core::shutdown(&started.core);
}
