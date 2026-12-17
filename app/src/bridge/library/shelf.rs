//! The album shelf at the top of Albums, drawn in 3D by `shelf3d`: record sleeves on a sweeping
//! row with real perspective, spines and a floor reflection.
//!
//! Motion lives here, not in Slint: a time-based spring (so it's smooth whatever the frame rate)
//! that a drag moves directly, a flick carries on with its speed, a touchpad swipe slides
//! continuously and a mouse wheel steps. Frames are drawn on a worker thread, newest position
//! only, so the window never waits for one; while the worker is busy the latest position simply
//! waits for the next frame.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode};

use super::lists::{card_at, cards_len};
use crate::bridge::shell::app;
use crate::{Albums, AppWindow};

const LIST: &str = "albums";
/// Most pixels per frame; bigger shelves are drawn smaller and stretched.
const BUDGET: f32 = 1_300_000.0;
/// Spring stiffness (rad/s): about a quarter of a second to settle on an album.
const OMEGA: f64 = 13.0;
/// A touchpad swipe whose last event is this old has let go.
const SWIPE_IDLE: Duration = Duration::from_millis(90);

struct Drag {
    /// Where the press was (physical px) and the shelf's position then.
    x0: f32,
    pos0: f64,
    moved: bool,
}

struct Shelf {
    pos: f64,
    vel: f64,
    target: f64,
    drag: Option<Drag>,
    /// A touchpad swipe in progress: when its last event came.
    swipe: Option<Instant>,
    /// Last position sample (for the drag/swipe speed).
    sample: (Instant, f64),
    last_tick: Instant,
    /// The shelf's size in physical pixels.
    w: usize,
    h: usize,
    /// A frame is being drawn / another is wanted after it.
    busy: bool,
    dirty: bool,
    /// The last frame's sleeve outlines, and the scale it was drawn at.
    hits: Vec<(i32, [[f32; 2]; 4])>,
    k: f32,
}

struct Job {
    pos: f32,
    w: usize,
    h: usize,
    k: f32,
    items: Vec<(i32, Option<Arc<shelf3d::Tex>>)>,
}

thread_local! {
    static SHELF: RefCell<Shelf> = RefCell::new(Shelf {
        pos: 0.0, vel: 0.0, target: 0.0, drag: None, swipe: None,
        sample: (Instant::now(), 0.0), last_tick: Instant::now(),
        w: 0, h: 0, busy: false, dirty: false, hits: Vec::new(), k: 1.0,
    });
    static TIMER: Timer = Timer::default();
    static WORKER: RefCell<Option<mpsc::Sender<Job>>> = const { RefCell::new(None) };
    /// Covers as textures, by (id, px), with when each was last used (for eviction).
    static TEX: RefCell<HashMap<(String, i32), (Arc<shelf3d::Tex>, u64)>> = RefCell::new(HashMap::new());
    static ASKED: RefCell<HashSet<(String, i32)>> = RefCell::new(HashSet::new());
    static USE: Cell<u64> = const { Cell::new(0) };
    static KICK_QUEUED: Cell<bool> = const { Cell::new(false) };
}

fn albums() -> AppWindow {
    app().ui()
}

fn to_tex(img: &Image) -> Option<shelf3d::Tex> {
    if let Some(b) = img.to_rgba8() {
        return Some(shelf3d::Tex { w: b.width() as usize, h: b.height() as usize, rgba: b.as_bytes().to_vec() });
    }
    let b = img.to_rgb8()?;
    let mut rgba = Vec::with_capacity(b.as_bytes().len() / 3 * 4);
    for p in b.as_bytes().chunks_exact(3) {
        rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
    }
    Some(shelf3d::Tex { w: b.width() as usize, h: b.height() as usize, rgba })
}

fn put_tex(key: (String, i32), img: &Image) -> Option<Arc<shelf3d::Tex>> {
    let t = Arc::new(to_tex(img)?);
    let stamp = USE.get();
    TEX.with(|m| {
        let mut m = m.borrow_mut();
        // Keep the most recently used; a long fling through the library mustn't grow it forever.
        if m.len() >= 240 {
            let mut v: Vec<_> = m.iter().map(|(k, (_, s))| (*s, k.clone())).collect();
            v.sort();
            for (_, k) in v.into_iter().take(80) {
                m.remove(&k);
            }
        }
        m.insert(key, (t.clone(), stamp));
    });
    Some(t)
}

/// The cover as a texture if it's ready; otherwise note it for loading (a new frame follows).
fn tex(id: &str, px: i32, wanted: &mut Vec<(String, i32)>) -> Option<Arc<shelf3d::Tex>> {
    if id.is_empty() {
        return None;
    }
    let key = (id.to_string(), px);
    let stamp = USE.get();
    let have = TEX.with(|m| {
        m.borrow_mut().get_mut(&key).map(|e| {
            e.1 = stamp;
            e.0.clone()
        })
    });
    if have.is_some() {
        return have;
    }
    if let Some(img) = app().ctx.covers.cached(id, px as u32) {
        return put_tex(key, &img);
    }
    if ASKED.with(|a| a.borrow_mut().insert(key.clone())) {
        wanted.push(key);
    }
    None
}

/// Draw a new frame soon (after this event; once the current one is done).
fn request() {
    if KICK_QUEUED.replace(true) {
        return;
    }
    Timer::single_shot(Duration::ZERO, || {
        KICK_QUEUED.set(false);
        kick();
    });
}

/// Hand the worker a frame for the current position, unless it's still drawing one.
fn kick() {
    let job = SHELF.with(|s| {
        let mut s = s.borrow_mut();
        if s.w < 8 || s.h < 8 {
            return None;
        }
        if s.busy {
            s.dirty = true;
            return None;
        }
        s.busy = true;
        s.dirty = false;
        let k = (BUDGET / (s.w as f32 * s.h as f32)).sqrt().min(1.0);
        Some((s.pos as f32, s.w, s.h, k))
    });
    let Some((pos, w, h, k)) = job else { return };
    let (fw, fh) = (((w as f32) * k) as usize, ((h as f32) * k) as usize);
    let look = shelf3d::Look::default();
    let reach = shelf3d::reach(fw as f32, fh as f32, &look);
    let n = cards_len(LIST) as i32;
    let (size, _) = shelf3d::layout(fw as f32, fh as f32);
    let px = if size > 270.0 { 512 } else { 256 };
    USE.set(USE.get() + 1);
    let mut wanted = Vec::new();
    let lo = ((pos - reach).floor() as i32).max(0);
    let hi = ((pos + reach).ceil() as i32).min(n - 1);
    // Nearest first, so the middle covers are asked for first.
    let mut order: Vec<i32> = (lo..=hi).collect();
    order.sort_by(|a, b| (*a as f32 - pos).abs().total_cmp(&(*b as f32 - pos).abs()));
    let items: Vec<(i32, Option<Arc<shelf3d::Tex>>)> = order
        .into_iter()
        .map(|i| {
            let id = card_at(LIST, i as usize).map(|c| c.cover).unwrap_or_default();
            (i, tex(&id, px, &mut wanted))
        })
        .collect();
    // The loader takes the newest request first: queue the farthest first.
    for (id, px) in wanted.into_iter().rev() {
        let key = (id.clone(), px);
        app().ctx.covers.load(&id, px as u32, move |img| {
            ASKED.with(|a| a.borrow_mut().remove(&key));
            put_tex(key, &img);
            request();
        });
    }
    let job = Job { pos, w: fw, h: fh, k, items };
    let sent = WORKER.with(|wk| {
        let mut wk = wk.borrow_mut();
        let tx = wk.get_or_insert_with(spawn_worker);
        tx.send(job).is_ok()
    });
    if !sent {
        WORKER.with(|wk| *wk.borrow_mut() = None);
        SHELF.with(|s| s.borrow_mut().busy = false);
    }
}

fn spawn_worker() -> mpsc::Sender<Job> {
    let (tx, rx) = mpsc::channel::<Job>();
    let _ = std::thread::Builder::new().name("shelf".into()).spawn(move || {
        while let Ok(mut job) = rx.recv() {
            // Only the newest position matters.
            while let Ok(j) = rx.try_recv() {
                job = j;
            }
            let look = shelf3d::Look::default();
            let items: Vec<shelf3d::Item> = job
                .items
                .iter()
                .map(|(i, t)| shelf3d::Item { idx: *i, d: *i as f32 - job.pos, tex: t.as_deref(), blank: [0.2, 0.2, 0.22] })
                .collect();
            let t0 = Instant::now();
            let f = shelf3d::render(job.w, job.h, &items, &look);
            bench::frame(t0.elapsed());
            let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&f.px, job.w as u32, job.h as u32);
            let (hits, k) = (f.hits, job.k);
            let _ = slint::invoke_from_event_loop(move || {
                let again = SHELF.with(|s| {
                    let mut s = s.borrow_mut();
                    s.hits = hits;
                    s.k = k;
                    s.busy = false;
                    s.dirty
                });
                albums().global::<Albums>().set_cf_image(Image::from_rgba8_premultiplied(buf));
                if again {
                    kick();
                }
            });
        }
    });
    tx
}

fn last() -> f64 {
    (cards_len(LIST) as f64 - 1.0).max(0.0)
}

/// Past either end the shelf gives, with growing resistance (never more than 0.6 albums).
fn rubber(p: f64) -> f64 {
    let hi = last();
    let band = |o: f64| 0.6 * o / (o + 0.6);
    if p < 0.0 {
        -band(-p)
    } else if p > hi {
        hi + band(p - hi)
    } else {
        p
    }
}

/// Keep the shelf moving: advance the spring (or follow a drag/swipe), publish the position,
/// and stop once it has settled.
fn tick() {
    let now = Instant::now();
    let (pos, settled) = SHELF.with(|s| {
        let mut s = s.borrow_mut();
        let dt = now.duration_since(s.last_tick).as_secs_f64().min(0.1);
        s.last_tick = now;
        if let Some(t) = s.swipe {
            if now.duration_since(t) > SWIPE_IDLE {
                // The swipe ended: carry on with its speed and settle on an album.
                s.swipe = None;
                let v = s.vel.clamp(-40.0, 40.0);
                s.vel = v;
                s.target = (s.pos + v * 0.12).round().clamp(0.0, last());
            }
        }
        if s.drag.is_none() && s.swipe.is_none() {
            // Critically damped spring towards the target, in small steps.
            let mut left = dt;
            while left > 0.0 {
                let h = left.min(0.004);
                let a = -OMEGA * OMEGA * (s.pos - s.target) - 2.0 * OMEGA * s.vel;
                s.vel += a * h;
                s.pos += s.vel * h;
                left -= h;
            }
        }
        let settled = s.drag.is_none() && s.swipe.is_none() && (s.pos - s.target).abs() < 0.0005 && s.vel.abs() < 0.01;
        if settled {
            s.pos = s.target;
            s.vel = 0.0;
        }
        (s.pos, settled)
    });
    albums().global::<Albums>().set_cf_pos(pos as f32);
    request();
    if settled {
        TIMER.with(|t| t.stop());
    }
}

fn run() {
    TIMER.with(|t| {
        if !t.running() {
            SHELF.with(|s| s.borrow_mut().last_tick = Instant::now());
            t.start(TimerMode::Repeated, Duration::from_millis(8), tick);
        }
    });
}

/// Track the speed of a drag or swipe from how the position moves.
fn sample(s: &mut Shelf) {
    let now = Instant::now();
    let dt = now.duration_since(s.sample.0).as_secs_f64();
    if dt > 0.004 {
        let v = (s.pos - s.sample.1) / dt;
        s.vel = if dt > 0.1 { v } else { s.vel * 0.4 + v * 0.6 };
        s.sample = (now, s.pos);
    }
}

/// Physical pixels of drag per album: about half a sleeve, so the shelf follows the pointer.
fn unit(s: &Shelf) -> f32 {
    (shelf3d::layout(s.w as f32, s.h as f32).0 * 0.5).max(12.0)
}

fn scale() -> f32 {
    app().scale()
}

fn go(i: f64) {
    SHELF.with(|s| {
        let mut s = s.borrow_mut();
        s.target = i.round().clamp(0.0, last());
    });
    run();
}

fn step(n: i32) {
    let t = SHELF.with(|s| s.borrow().target);
    go(t.round() + n as f64);
}

/// Back to the start without sliding (a new sort or library).
pub fn reset() {
    TIMER.with(|t| t.stop());
    SHELF.with(|s| {
        let mut s = s.borrow_mut();
        s.pos = 0.0;
        s.vel = 0.0;
        s.target = 0.0;
        s.drag = None;
        s.swipe = None;
        s.hits.clear();
    });
    ASKED.with(|a| a.borrow_mut().clear());
    albums().global::<Albums>().set_cf_pos(0.0);
    request();
}

/// The albums changed (more loaded, a new sort): draw the shelf again.
pub fn refresh() {
    let n = last();
    SHELF.with(|s| {
        let mut s = s.borrow_mut();
        s.target = s.target.min(n);
    });
    request();
}

/// The album under (x, y) in logical pixels of the shelf, or -1.
fn hit(x: f32, y: f32) -> i32 {
    let sc = scale();
    SHELF.with(|s| {
        let s = s.borrow();
        let (x, y) = (x * sc * s.k, y * sc * s.k);
        shelf3d::hit(&s.hits, x, y).unwrap_or(-1)
    })
}

pub fn install(ui: &AppWindow) {
    let al = ui.global::<Albums>();
    al.on_cf_size(|w, h| {
        let (w, h) = (w.max(0.0).round() as usize, h.max(0.0).round() as usize);
        let changed = SHELF.with(|s| {
            let mut s = s.borrow_mut();
            let c = (s.w, s.h) != (w, h);
            s.w = w;
            s.h = h;
            c
        });
        if changed {
            request();
        }
    });
    al.on_cf_press(|x| {
        let x = x * scale();
        SHELF.with(|s| {
            let mut s = s.borrow_mut();
            let pos = s.pos;
            s.drag = Some(Drag { x0: x, pos0: pos, moved: false });
            s.swipe = None;
            s.sample = (Instant::now(), pos);
        });
    });
    al.on_cf_move(|x| {
        let sc = scale();
        let x = x * sc;
        let moved = SHELF.with(|s| {
            let mut s = s.borrow_mut();
            let u = unit(&s);
            let Some(d) = s.drag.as_mut() else { return false };
            if !d.moved && (x - d.x0).abs() > 5.0 * sc {
                d.moved = true;
            }
            if !d.moved {
                return false;
            }
            let raw = d.pos0 - ((x - d.x0) / u) as f64;
            s.pos = rubber(raw);
            s.target = s.pos;
            sample(&mut s);
            true
        });
        if moved {
            run();
        }
    });
    al.on_cf_release(|| {
        let moved = SHELF.with(|s| {
            let mut s = s.borrow_mut();
            let Some(d) = s.drag.take() else { return false };
            if d.moved {
                // Held still before letting go: no flick.
                if s.sample.0.elapsed() > Duration::from_millis(60) {
                    s.vel = 0.0;
                }
                // A flick carries on: aim where its speed would take it.
                s.vel = s.vel.clamp(-40.0, 40.0);
                s.target = (s.pos + s.vel * 0.18).round().clamp(0.0, last());
            }
            d.moved
        });
        run();
        moved
    });
    al.on_cf_wheel(|dx, dy| {
        // Content follows the fingers on a sideways swipe; wheel or swipe down goes forward.
        let d = if dx.abs() > dy.abs() { dx } else { dy };
        if d == 0.0 {
            return;
        }
        // Slint gives a wheel notch as 60 px; a touchpad sends small pixel steps.
        if d.abs() >= 59.0 && ((d.abs() / 60.0).fract() < 0.02 || (d.abs() / 60.0).fract() > 0.98) {
            // A mouse wheel notch: one album.
            step(if d < 0.0 { 1 } else { -1 });
            return;
        }
        let sc = scale();
        SHELF.with(|s| {
            let mut s = s.borrow_mut();
            if s.swipe.is_none() {
                s.sample = (Instant::now(), s.pos);
            }
            let u = unit(&s);
            let p = s.pos - (d * sc / u) as f64;
            s.pos = p.clamp(0.0, last());
            s.target = s.pos;
            s.swipe = Some(Instant::now());
            sample(&mut s);
        });
        run();
    });
    al.on_cf_step(step);
    al.on_cf_go(|i| go(i as f64));
    al.on_cf_hit(hit);
    if std::env::var_os("BLACKBIRD_SHELF_BENCH").is_some() {
        bench::start(ui);
    }
}

/// BLACKBIRD_SHELF_BENCH=1: open Albums, sweep the shelf back and forth by itself and print the
/// window's frame rate and the shelf's draw times once a second (for tuning; no input needed).
mod bench {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use slint::{ComponentHandle, Timer, TimerMode};

    static FRAMES: AtomicU64 = AtomicU64::new(0);
    static DRAWN: AtomicU64 = AtomicU64::new(0);
    static DRAW_US: AtomicU64 = AtomicU64::new(0);
    static DRAW_MAX: AtomicU64 = AtomicU64::new(0);

    pub fn frame(d: Duration) {
        let us = d.as_micros() as u64;
        DRAWN.fetch_add(1, Ordering::Relaxed);
        DRAW_US.fetch_add(us, Ordering::Relaxed);
        DRAW_MAX.fetch_max(us, Ordering::Relaxed);
    }

    pub fn start(ui: &crate::AppWindow) {
        // (niri sends a window one frame a second while the screen is off: measure with it on.)
        let _ = ui.window().set_rendering_notifier(|state, _| {
            if matches!(state, slint::RenderingState::AfterRendering) {
                FRAMES.fetch_add(1, Ordering::Relaxed);
            }
        });
        let w = ui.as_weak();
        Timer::single_shot(Duration::from_secs(3), move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<crate::Nav>().invoke_navigate_to("albums".into(), "".into());
            }
        });
        let t0 = Instant::now();
        let timer = Box::leak(Box::new(Timer::default()));
        let mut n = 0u32;
        timer.start(TimerMode::Repeated, Duration::from_millis(700), move || {
            if t0.elapsed() < Duration::from_secs(6) {
                return;
            }
            n += 1;
            // Sweeps of 1, 3 and 8 albums, both ways.
            let step = [1, 3, 8, -8, -3, -1][(n % 6) as usize];
            super::step(step);
        });
        let log = Box::leak(Box::new(Timer::default()));
        log.start(TimerMode::Repeated, Duration::from_secs(1), || {
            let f = FRAMES.swap(0, Ordering::Relaxed);
            let d = DRAWN.swap(0, Ordering::Relaxed);
            let us = DRAW_US.swap(0, Ordering::Relaxed);
            let mx = DRAW_MAX.swap(0, Ordering::Relaxed);
            eprintln!("bench: window {f} fps, shelf {d} frames, draw avg {:.1} ms max {:.1} ms", if d > 0 { us as f64 / d as f64 / 1000.0 } else { 0.0 }, mx as f64 / 1000.0);
        });
    }
}
