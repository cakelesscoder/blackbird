//! The Settings screen and the pages reached from it (Fix metadata, USB DAC EQ, integrations),
//! plus the Share / Cast dialogs and the full-screen player with its visualiser.

use std::sync::Arc;

use crate::ctx::Ctx;
use crate::AppWindow;

mod dac;
mod fullscreen;
mod general;
mod integrations;
mod meta;
mod midi;
mod share;
pub mod util;

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    general::install(ui, ctx);
    midi::install(ui, ctx);
    integrations::install(ui, ctx);
    meta::install(ui, ctx);
    dac::install(ui, ctx);
    share::install(ui, ctx);
    fullscreen::install(ui, ctx);
}
