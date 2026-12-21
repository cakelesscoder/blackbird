//! The OS window: title and "raise" requests from the backend (MPRIS), and whether the window
//! can be seen (minimised or covered: the backend sends fewer updates and views pause).

use std::sync::atomic::Ordering;
use std::sync::Arc;

use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::ComponentHandle;

use crate::ctx::Ctx;
use crate::{AppWindow, Typing, Win};

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    let weak = ui.as_weak();
    ctx.hub.on("window-title", move |v| {
        if let (Some(ui), Some(t)) = (weak.upgrade(), v.as_str()) {
            let t = t.to_string();
            ui.window().with_winit_window(|w| w.set_title(&t));
        }
    });
    let weak = ui.as_weak();
    ctx.hub.on("window-raise", move |_| {
        if let Some(ui) = weak.upgrade() {
            let _ = ui.show();
            ui.window().with_winit_window(|w| {
                w.set_minimized(false);
                w.focus_window();
            });
        }
    });
    let weak = ui.as_weak();
    // Where the pointer is (logical pixels), for clicks outside a text box.
    let cursor = std::cell::Cell::new((0f32, 0f32));
    ui.window().on_winit_window_event(move |win, ev| {
        let Some(ui) = weak.upgrade() else { return EventResult::Propagate };
        let g = ui.global::<Win>();
        match ev {
            winit::event::WindowEvent::CursorMoved { position, .. } => {
                let s = win.scale_factor();
                cursor.set((position.x as f32 / s, position.y as f32 / s));
            }
            // Clicking away from the box being typed in gives the keyboard back to the window
            // (Slint keeps it in the box otherwise, and Space, arrows etc. stop working).
            winit::event::WindowEvent::MouseInput { state: winit::event::ElementState::Pressed, .. } => {
                let t = ui.global::<Typing>();
                if t.get_active() {
                    let (x, y) = cursor.get();
                    let inside = x >= t.get_x() && x <= t.get_x() + t.get_w() && y >= t.get_y() && y <= t.get_y() + t.get_h();
                    if !inside {
                        t.set_active(false);
                        ui.invoke_release_keys();
                    }
                }
            }
            winit::event::WindowEvent::Occluded(o) => set_visible(&g, !o),
            winit::event::WindowEvent::Focused(f) => {
                g.set_focused(*f);
                // Minimising takes the focus; check whether that's what happened.
                let min = win.with_winit_window(|w| w.is_minimized().unwrap_or(false)).unwrap_or(false);
                set_visible(&g, !min);
            }
            winit::event::WindowEvent::Resized(s) if s.width == 0 || s.height == 0 => set_visible(&g, false),
            _ => {}
        }
        EventResult::Propagate
    });
}

fn set_visible(g: &Win, v: bool) {
    if g.get_visible() != v {
        g.set_visible(v);
        blackbird_core::player::UI_VISIBLE.store(v, Ordering::Relaxed);
    }
}

/// The native window handle on Windows (media keys need it); None elsewhere.
pub fn hwnd(ui: &AppWindow) -> Option<usize> {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let h = ui.window().window_handle();
        if let Ok(RawWindowHandle::Win32(w)) = h.window_handle().map(|x| x.as_raw()) {
            return Some(w.hwnd.get() as usize);
        }
    }
    let _ = ui;
    None
}

/// winit with the GPU renderer (BLACKBIRD_RENDERER=software for the CPU one), and the window's
/// app id set to the app's id, which window managers match rules on (niri's blur rule matches
/// "blackbird").
pub fn select_backend(app_id: &'static str) {
    let renderer = std::env::var("BLACKBIRD_RENDERER").unwrap_or_else(|_| "femtovg".into());
    let r = slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name(renderer)
        .with_winit_window_attributes_hook(move |a| {
            #[cfg(all(unix, not(target_os = "macos")))]
            let a = {
                use winit::platform::wayland::WindowAttributesExtWayland;
                use winit::platform::x11::WindowAttributesExtX11;
                let a = WindowAttributesExtWayland::with_name(a, app_id, app_id);
                WindowAttributesExtX11::with_name(a, app_id, app_id)
            };
            a.with_transparent(true)
        })
        .select();
    if let Err(e) = r {
        eprintln!("couldn't select the winit backend: {e}");
    }
    let _ = app_id;
}
