//! Headless screenshots for development: draws the real interface with Slint's software
//! renderer, no window, no sound (BLACKBIRD_SILENT), and saves PNGs.
//!
//!   blackbird-native --shot "size:1600x1000;route:albums;wait:3;shot:/tmp/a.png;click:120,300;wait:1;shot:/tmp/b.png"
//!
//! Steps (separated by `;`): `size:WxH`, `scale:F`, `route:NAME` (Nav.navigate; `route:NAME=PARAM`
//! for Nav.navigate-to), `mode:listen|dj`,
//! `wait:SECS`, `click:X,Y`, `rclick:X,Y`, `dclick:X,Y`, `move:X,Y`, `drag:X,Y,X2,Y2`, `press:X,Y`, `release:X,Y`,
//! `scroll:X,Y,DY`, `key:TEXT` (one key; `Enter`, `Escape`, `Tab`, `Space` by name),
//! `type:TEXT`, `draw` (render without saving), `shot:PATH`. Coordinates are logical pixels.
//! DJ testing: `deck:A,N` loads queue song N (default 0) onto deck A or B, `play:A` toggles a
//! deck, `seek:A,SECS` moves it, `tempocheck` opens the by-ear tempo check.
//! Overlays: `open:fullscreen|share|cast` and `close:…` show and hide them; `viz:STYLE` picks
//! the visualiser style (`viz:full` / `viz:window` for full screen or not; `viz:demo` feeds it a
//! made-up signal, as a silent run has no sound); `cpu:SECS` reports
//! the process's CPU use over that long (the event loop keeps running).

use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::Rgb8Pixel;
use slint::platform::{EventLoopProxy, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize};

use crate::ctx::Ctx;
use crate::{AppWindow, Nav};

pub struct Script {
    steps: Vec<String>,
    size: (u32, u32),
    scale: f32,
}

impl Script {
    pub fn from_args() -> Option<Self> {
        let mut args = std::env::args().skip(1);
        while let Some(a) = args.next() {
            if a == "--shot" {
                let s = args.next()?;
                let steps: Vec<String> = s.split(';').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
                let mut size = (1600, 1000);
                let mut scale = 1.0;
                for st in &steps {
                    if let Some(v) = st.strip_prefix("size:") {
                        if let Some((w, h)) = v.split_once('x') {
                            size = (w.parse().unwrap_or(1600), h.parse().unwrap_or(1000));
                        }
                    }
                    if let Some(v) = st.strip_prefix("scale:") {
                        scale = v.parse().unwrap_or(1.0);
                    }
                }
                return Some(Self { steps, size, scale });
            }
        }
        None
    }
}

type Queue = Arc<Mutex<VecDeque<Box<dyn FnOnce() + Send>>>>;

struct ShotPlatform {
    window: Rc<MinimalSoftwareWindow>,
    queue: Queue,
    start: Instant,
}

struct Proxy(Queue);

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        Ok(())
    }
    fn invoke_from_event_loop(&self, event: Box<dyn FnOnce() + Send>) -> Result<(), slint::EventLoopError> {
        self.0.lock().push_back(event);
        Ok(())
    }
}

impl Platform for ShotPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }
    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy(self.queue.clone())))
    }
}

thread_local! {
    static WIN: std::cell::RefCell<Option<(Rc<MinimalSoftwareWindow>, Queue)>> = Default::default();
}

pub fn install_platform(s: &Script) {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new((s.size.0 as f32 * s.scale) as u32, (s.size.1 as f32 * s.scale) as u32));
    let queue: Queue = Default::default();
    WIN.with(|w| *w.borrow_mut() = Some((window.clone(), queue.clone())));
    slint::platform::set_platform(Box::new(ShotPlatform { window, queue, start: Instant::now() })).expect("set platform");
}

fn pump(win: &MinimalSoftwareWindow, queue: &Queue, secs: f32) {
    let until = Instant::now() + Duration::from_secs_f32(secs);
    loop {
        loop {
            let job = queue.lock().pop_front();
            match job {
                Some(j) => j(),
                None => break,
            }
        }
        slint::platform::update_timers_and_animations();
        let _ = win;
        if Instant::now() >= until {
            break;
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}

fn pos(v: &str) -> Vec<f32> {
    v.split(',').filter_map(|x| x.trim().parse().ok()).collect()
}

pub fn run(ui: &AppWindow, ctx: &Arc<Ctx>, s: Script) {
    let (win, queue) = WIN.with(|w| w.borrow().clone()).expect("platform installed");
    win.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: s.scale });
    ui.show().expect("show");
    pump(&win, &queue, 0.3);
    let click = |x: f32, y: f32, b: PointerEventButton, n: usize| {
        let p = LogicalPosition::new(x, y);
        win.dispatch_event(WindowEvent::PointerMoved { position: p });
        for _ in 0..n {
            win.dispatch_event(WindowEvent::PointerPressed { position: p, button: b });
            win.dispatch_event(WindowEvent::PointerReleased { position: p, button: b });
        }
    };
    let key = |t: &str| {
        let text: slint::SharedString = match t {
            "Enter" => slint::platform::Key::Return.into(),
            "Escape" => slint::platform::Key::Escape.into(),
            "Tab" => slint::platform::Key::Tab.into(),
            "Space" => " ".into(),
            "Backspace" => slint::platform::Key::Backspace.into(),
            "Down" => slint::platform::Key::DownArrow.into(),
            "Up" => slint::platform::Key::UpArrow.into(),
            "Left" => slint::platform::Key::LeftArrow.into(),
            "Right" => slint::platform::Key::RightArrow.into(),
            other => other.into(),
        };
        win.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        win.dispatch_event(WindowEvent::KeyReleased { text });
    };
    for st in &s.steps {
        let (cmd, arg) = st.split_once(':').unwrap_or((st.as_str(), ""));
        match cmd {
            // `route:NAME` or `route:NAME=PARAM` (album id, search text…).
            "route" => match arg.split_once('=') {
                Some((r, p)) => ui.global::<Nav>().invoke_navigate_to(r.into(), p.into()),
                None => ui.global::<Nav>().invoke_navigate(arg.into()),
            },
            "mode" => ui.global::<Nav>().invoke_set_mode(arg.into()),
            "wait" => pump(&win, &queue, arg.parse().unwrap_or(1.0)),
            "click" | "rclick" | "dclick" => {
                let p = pos(arg);
                let b = if cmd == "rclick" { PointerEventButton::Right } else { PointerEventButton::Left };
                click(p[0], p[1], b, if cmd == "dclick" { 2 } else { 1 });
            }
            "move" => {
                let p = pos(arg);
                win.dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(p[0], p[1]) });
            }
            // `press:X,Y` / `release:X,Y`: hold the left button (move in between with `move:`).
            "press" | "release" => {
                let p = pos(arg);
                let at = LogicalPosition::new(p[0], p[1]);
                win.dispatch_event(WindowEvent::PointerMoved { position: at });
                win.dispatch_event(if cmd == "press" {
                    WindowEvent::PointerPressed { position: at, button: PointerEventButton::Left }
                } else {
                    WindowEvent::PointerReleased { position: at, button: PointerEventButton::Left }
                });
            }
            "drag" => {
                let p = pos(arg);
                let a = LogicalPosition::new(p[0], p[1]);
                win.dispatch_event(WindowEvent::PointerMoved { position: a });
                win.dispatch_event(WindowEvent::PointerPressed { position: a, button: PointerEventButton::Left });
                for i in 1..=10 {
                    let t = i as f32 / 10.0;
                    let q = LogicalPosition::new(p[0] + (p[2] - p[0]) * t, p[1] + (p[3] - p[1]) * t);
                    win.dispatch_event(WindowEvent::PointerMoved { position: q });
                    pump(&win, &queue, 0.02);
                }
                win.dispatch_event(WindowEvent::PointerReleased { position: LogicalPosition::new(p[2], p[3]), button: PointerEventButton::Left });
            }
            "scroll" => {
                let p = pos(arg);
                win.dispatch_event(WindowEvent::PointerScrolled { position: LogicalPosition::new(p[0], p[1]), delta_x: 0.0, delta_y: p[2] });
            }
            "key" => key(arg),
            "type" => {
                for ch in arg.chars() {
                    key(&ch.to_string());
                }
            }
            "shot" => {
                pump(&win, &queue, 0.05);
                let size = win.size();
                let (w, h) = (size.width as usize, size.height as usize);
                let mut buf = vec![Rgb8Pixel { r: 0, g: 0, b: 0 }; w * h];
                win.request_redraw();
                win.draw_if_needed(|r| {
                    r.render(&mut buf, w);
                });
                let raw: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
                match image::RgbImage::from_raw(w as u32, h as u32, raw).map(|i| i.save(arg)) {
                    Some(Ok(())) => eprintln!("shot: {arg}"),
                    other => eprintln!("shot failed: {arg}: {other:?}"),
                }
            }
            "deck" => {
                let p: Vec<&str> = arg.split(',').collect();
                let deck = if p[0].eq_ignore_ascii_case("b") { 1 } else { 0 };
                let n: usize = p.get(1).and_then(|x| x.trim().parse().ok()).unwrap_or(0);
                let song = blackbird_core::commands::player_state(&ctx.core).queue.get(n).cloned();
                match song {
                    Some(song) => {
                        let _ = blackbird_core::commands::deck_load(&ctx.core, deck, song);
                    }
                    None => eprintln!("shot: no queue song {n}"),
                }
            }
            "play" => {
                let deck = if arg.eq_ignore_ascii_case("b") { 1 } else { 0 };
                let _ = blackbird_core::commands::deck_toggle(&ctx.core, deck);
            }
            "seek" => {
                let p: Vec<&str> = arg.split(',').collect();
                let deck = if p[0].eq_ignore_ascii_case("b") { 1 } else { 0 };
                let secs: f64 = p.get(1).and_then(|x| x.trim().parse().ok()).unwrap_or(0.0);
                let _ = blackbird_core::commands::deck_seek(&ctx.core, deck, secs, None);
            }
            "tempocheck" => ui.global::<crate::Dj>().invoke_tc_start(),
            "open" | "close" => {
                let u = ui.global::<crate::Ui>();
                let on = cmd == "open";
                match arg {
                    "fullscreen" => u.set_fullscreen(on),
                    "share" => u.set_share_open(on),
                    "cast" => u.set_cast_open(on),
                    other => eprintln!("shot: nothing called {other} to open"),
                }
            }
            "viz" => {
                let v = ui.global::<crate::Viz>();
                match arg {
                    "demo" => v.invoke_demo(true),
                    "full" => v.invoke_set_bool("full".into(), true),
                    "window" => v.invoke_set_bool("full".into(), false),
                    style => v.invoke_set_str("style".into(), style.into()),
                }
            }
            "cpu" => {
                let ticks = || -> Option<u64> {
                    let s = std::fs::read_to_string("/proc/self/stat").ok()?;
                    let rest = s.rsplit_once(')')?.1;
                    let f: Vec<&str> = rest.split_whitespace().collect();
                    Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?)
                };
                let secs: f32 = arg.parse().unwrap_or(5.0);
                let (t0, w0) = (ticks().unwrap_or(0), Instant::now());
                pump(&win, &queue, secs);
                let (t1, el) = (ticks().unwrap_or(0), w0.elapsed().as_secs_f64());
                // Clock ticks are 1/100 s on Linux.
                eprintln!("cpu: {:.1}% of one core over {el:.1} s", (t1 - t0) as f64 / 100.0 / el * 100.0);
            }
            // Draw without saving: bindings are evaluated (lists ask for their rows, covers start
            // loading), as a real window would have done by now.
            "draw" => {
                let size = win.size();
                let (w, h) = (size.width as usize, size.height as usize);
                let mut buf = vec![Rgb8Pixel { r: 0, g: 0, b: 0 }; w * h];
                win.request_redraw();
                win.draw_if_needed(|r| {
                    r.render(&mut buf, w);
                });
            }
            "size" | "scale" => {}
            other => eprintln!("shot: unknown step {other}"),
        }
    }
}
