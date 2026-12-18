//! OS media integration: MPRIS on Linux (media keys, desktop now-playing widgets)
//! and System Media Transport Controls on Windows, via souvlaki.

use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::Duration;

use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig, SeekDirection};
use crate::host::Emitter;

use crate::player::Core;

pub enum Msg {
    Meta { title: String, artist: String, album: String, cover: Option<String>, duration: Option<f64> },
    State { playing: bool, pos: f64 },
    Stopped,
}

/// The main window's handle on Windows, set once the window exists (the toolkit only makes it
/// when the event loop runs, after the backend has started).
#[cfg(windows)]
pub static WINDOW: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

/// Start the media-controls thread. `hwnd` is the main window handle (Windows only).
pub fn spawn(core: Arc<Core>, hwnd: Option<usize>) -> Sender<Msg> {
    let (tx, rx) = channel::<Msg>();
    std::thread::Builder::new()
        .name("media-controls".into())
        .spawn(move || {
            // Without a window there are no media keys on Windows: wait for it (updates queue up).
            #[cfg(windows)]
            let hwnd = {
                let mut h = hwnd;
                for _ in 0..600 {
                    h = h.or_else(|| WINDOW.get().copied());
                    if h.is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                if h.is_none() {
                    eprintln!("media controls unavailable: no window");
                    return;
                }
                h
            };
            let config = PlatformConfig {
                dbus_name: crate::config::app_id(),
                display_name: "Blackbird",
                hwnd: hwnd.map(|h| h as *mut std::ffi::c_void),
            };
            let mut controls = match MediaControls::new(config) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("media controls unavailable: {e:?}");
                    return;
                }
            };
            let c = core.clone();
            let attached = controls.attach(move |ev: MediaControlEvent| {
                let playing = c.engine.lock().decks.iter().any(|d| d.playing);
                match ev {
                    MediaControlEvent::Toggle => c.toggle_play(),
                    MediaControlEvent::Play if !playing => c.toggle_play(),
                    MediaControlEvent::Pause | MediaControlEvent::Stop if playing => c.toggle_play(),
                    MediaControlEvent::Next => c.next(),
                    MediaControlEvent::Previous => c.prev(),
                    MediaControlEvent::SetPosition(MediaPosition(p)) => c.seek(p.as_secs_f64()),
                    MediaControlEvent::SeekBy(dir, d) => {
                        let cur = c.active_pos();
                        let d = d.as_secs_f64();
                        c.seek(if matches!(dir, SeekDirection::Forward) { cur + d } else { (cur - d).max(0.0) });
                    }
                    MediaControlEvent::Seek(dir) => {
                        let cur = c.active_pos();
                        c.seek(if matches!(dir, SeekDirection::Forward) { cur + 10.0 } else { (cur - 10.0).max(0.0) });
                    }
                    MediaControlEvent::Raise => {
                        let _ = c.app.emit("window-raise", ());
                    }
                    _ => {}
                }
            });
            if let Err(e) = attached {
                eprintln!("media controls attach failed: {e:?}");
                return;
            }
            while let Ok(msg) = rx.recv() {
                let r = match msg {
                    Msg::Meta { title, artist, album, cover, duration } => controls.set_metadata(MediaMetadata {
                        title: Some(&title),
                        artist: Some(&artist),
                        album: Some(&album),
                        cover_url: cover.as_deref(),
                        duration: duration.map(Duration::from_secs_f64),
                    }),
                    Msg::State { playing, pos } => {
                        let progress = Some(MediaPosition(Duration::from_secs_f64(pos.max(0.0))));
                        controls.set_playback(if playing { MediaPlayback::Playing { progress } } else { MediaPlayback::Paused { progress } })
                    }
                    Msg::Stopped => controls.set_playback(MediaPlayback::Stopped),
                };
                if let Err(e) = r {
                    eprintln!("media controls update failed: {e:?}");
                }
            }
        })
        .expect("spawn media thread");
    tx
}
