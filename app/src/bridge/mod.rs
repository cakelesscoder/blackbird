//! Wiring between the Slint interface and the backend, one module per area. Each module's
//! `install` sets up its globals, models and callbacks, and subscribes to backend events.

use std::sync::Arc;

use crate::ctx::Ctx;
use crate::AppWindow;

mod nav;
// Areas (each owned by one piece of work; add helpers inside your own module).
mod theme;
mod shell;
mod player;
mod library;
mod queue;
mod dj;
mod settings;
mod downloads;

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    nav::install(ui, ctx);
    theme::install(ui, ctx);
    shell::install(ui, ctx);
    player::install(ui, ctx);
    library::install(ui, ctx);
    queue::install(ui, ctx);
    dj::install(ui, ctx);
    settings::install(ui, ctx);
    downloads::install(ui, ctx);
}
