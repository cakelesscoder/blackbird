//! Cast video: a now-playing picture for TVs.
//!
//! Google's Default Media Receiver only shows the details it was given when a stream starts,
//! so a live mix cast as audio is stuck on one song. For TVs we send video instead: this
//! module draws a 1280x720 now-playing screen (blurred cover backdrop, cover, title, artist,
//! progress, what's up next and a visualiser) 30 times a second and pipes it into ffmpeg,
//! which muxes it with the live mix (our own `/live.wav`) into a live HLS stream. The share
//! server serves the playlist and segments under `/hls/<key>/`.
//!
//! The picture is drawn here rather than in the web view so it keeps going with the window
//! minimised (web views throttle hidden pages).

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context};
use parking_lot::Mutex;
use serde_json::Value;
use tiny_skia::{Color, FillRule, FilterQuality, Paint, Path as SkPath, PathBuilder, Pattern, Pixmap, Rect, Shader, SpreadMode, Transform};

use crate::player::{Core, Song};

const W: u32 = 1280;
const H: u32 = 720;
const FPS: u32 = 30;
const BANDS: usize = 64;

/// The sound for one frame, for a visualiser the app draws.
pub struct Sound<'a> {
    /// The engine's log spectrum (0..255 a band).
    pub spec: &'a [u8],
    /// The last samples of the master output.
    pub samples: &'a [f32; crate::audio::engine::VIZ_N],
    /// Left and right: (mean of |sample|, peak).
    pub levels: [(f32, f32); 2],
    pub live: bool,
    pub dt: f32,
}

/// Draws the visualiser for TVs (the app's visualisers live in the app, not here).
pub trait Painter: Send {
    /// Paint the frame (premultiplied RGBA, `w` × `h`, holding the backdrop) for this moment;
    /// false when there's nothing to draw it with (the now-playing page is shown instead).
    fn paint(&mut self, rgba: &mut [u8], w: u32, h: u32, sound: &Sound) -> bool;
}

type MakePainter = Box<dyn Fn() -> Box<dyn Painter> + Send + Sync>;
static PAINTER: OnceLock<MakePainter> = OnceLock::new();

/// The app's visualiser, for TVs (Settings: "Picture: Visualiser").
pub fn set_painter(make: impl Fn() -> Box<dyn Painter> + Send + Sync + 'static) {
    let _ = PAINTER.set(Box::new(make));
}

/// Where the running stream's files are, for the share server.
static DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

// ---------------- ffmpeg ----------------

fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flashing up
    }
    cmd
}

/// ffmpeg, if it's installed: on the PATH, or where Homebrew and Linux distros put it (apps
/// started from the macOS Dock don't get the shell's PATH).
pub fn ffmpeg() -> Option<PathBuf> {
    static FOUND: OnceLock<PathBuf> = OnceLock::new();
    if let Some(p) = FOUND.get() {
        return Some(p.clone());
    }
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let mut cands = vec![PathBuf::from(exe)];
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/snap/bin"] {
        cands.push(Path::new(d).join(exe));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        cands.push(Path::new(&local).join("Microsoft").join("WinGet").join("Links").join(exe));
    }
    let found = cands.into_iter().find(|c| {
        quiet(Command::new(c).arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).stdin(Stdio::null()))
            .status()
            .is_ok_and(|s| s.success())
    })?;
    let _ = FOUND.set(found.clone());
    Some(found)
}

/// A file of the running stream, for the share server: (bytes, content type).
pub fn hls_file(name: &str) -> Option<(Vec<u8>, &'static str)> {
    if name.is_empty() || name.starts_with('.') || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-') {
        return None;
    }
    let dir = DIR.lock().clone()?;
    let mime = match name.rsplit('.').next()? {
        "m3u8" => "application/vnd.apple.mpegurl",
        "m4s" => "video/iso.segment",
        "mp4" => "video/mp4",
        _ => return None,
    };
    Some((std::fs::read(dir.join(name)).ok()?, mime))
}

/// The running video stream. Dropping it stops ffmpeg and removes its files.
pub struct Video {
    child: Child,
    dir: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Video {
    /// Enough of the stream is there for the TV to start (a few segments).
    pub fn ready(&self) -> bool {
        std::fs::read_to_string(self.dir.join("live.m3u8")).is_ok_and(|p| p.matches("#EXTINF").count() >= 3)
    }

    /// None while it runs; why it stopped once it has.
    pub fn failed(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(None) => None,
            _ => Some(self.log_tail()),
        }
    }

    fn log_tail(&self) -> String {
        let log = std::fs::read_to_string(self.dir.join("ffmpeg.log")).unwrap_or_default();
        let last = log.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
        if last.is_empty() { "the video encoder stopped".into() } else { format!("the video encoder stopped: {last}") }
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let mut d = DIR.lock();
        if d.as_deref() == Some(self.dir.as_path()) {
            *d = None;
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Start drawing and encoding. `origin` and `key` are the share server's, for the audio;
/// `join` is the share page, shown as a QR code so people can join the mix.
pub fn start(core: &Arc<Core>, origin: &str, key: &str, join: Option<String>) -> anyhow::Result<Video> {
    let ffmpeg = ffmpeg().ok_or_else(|| anyhow!("ffmpeg isn't installed, so TVs get sound only (install ffmpeg to send video)"))?;
    let dir = std::env::temp_dir().join(format!("blackbird-cast-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let log = std::fs::File::create(dir.join("ffmpeg.log"))?;
    // The mix from now on (no backlog), so sound and picture start together.
    let audio = format!("{origin}/live.wav?k={key}&b=0&l=4&cid=castvideo");
    let size = format!("{W}x{H}");
    let fps = FPS.to_string();
    let gop = FPS.to_string();
    let seg = dir.join("seg%05d.m4s");
    let playlist = dir.join("live.m3u8");
    #[rustfmt::skip]
    let args: &[&str] = &[
        "-hide_banner", "-loglevel", "error",
        "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &size, "-framerate", &fps, "-i", "pipe:0",
        // The sound's format is in its header: don't spend seconds sizing the stream up first
        // (measured: the first segments came 3.6 s sooner).
        "-f", "wav", "-probesize", "32", "-analyzeduration", "0", "-i", &audio,
        "-map", "0:v", "-map", "1:a",
        "-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency", "-pix_fmt", "yuv420p", "-profile:v", "high",
        "-b:v", "3500k", "-maxrate", "3500k", "-bufsize", "7000k", "-g", &gop, "-keyint_min", &gop, "-sc_threshold", "0",
        "-c:a", "aac", "-b:a", "192k", "-ar", "48000", "-ac", "2",
        "-f", "hls", "-hls_time", "1", "-hls_list_size", "8",
        // temp_file: each segment and playlist appears whole (written, then renamed), so the TV
        // never fetches one half-written.
        "-hls_flags", "delete_segments+independent_segments+omit_endlist+temp_file",
        "-hls_segment_type", "fmp4", "-hls_fmp4_init_filename", "init.mp4",
        "-hls_segment_filename",
    ];
    let mut cmd = Command::new(&ffmpeg);
    cmd.args(args).arg(&seg).arg(&playlist).current_dir(&dir).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::from(log));
    let mut child = quiet(&mut cmd).spawn().context("couldn't start ffmpeg")?;
    let stdin = child.stdin.take().ok_or_else(|| anyhow!("no pipe to ffmpeg"))?;
    *DIR.lock() = Some(dir.clone());
    let stop = Arc::new(AtomicBool::new(false));
    let (core2, stop2) = (core.clone(), stop.clone());
    let thread = std::thread::Builder::new()
        .name("cast-video".into())
        .spawn(move || {
            let _ = draw_loop(&core2, stdin, &stop2, join.as_deref());
        })?;
    Ok(Video { child, dir, stop, thread: Some(thread) })
}

/// Draw frames and feed them to ffmpeg in real time (repeating a frame to keep the picture's
/// clock with the sound's if drawing ever falls behind).
fn draw_loop(core: &Arc<Core>, mut out: ChildStdin, stop: &AtomicBool, join: Option<&str>) -> anyhow::Result<()> {
    let fonts = Fonts::get();
    let qr = join.and_then(qr_modules);
    let mut scene = Scene::build(String::new(), None, &[], None, &fonts, qr.as_ref());
    let mut frame = Pixmap::new(W, H).ok_or_else(|| anyhow!("no frame"))?;
    let mut viz_buf = Box::new([0f32; crate::audio::engine::VIZ_N]);
    let mut spectrum: Option<(u32, crate::audio::spectrum::Spectrum)> = None;
    let mut level = [0f32; BANDS];
    let covers: Arc<Mutex<HashMap<String, Option<Arc<image::RgbaImage>>>>> = Arc::default();
    let mut painter = PAINTER.get().map(|make| make());
    let start = Instant::now();
    let per = Duration::from_secs_f64(1.0 / FPS as f64);
    let mut sent: u64 = 0;
    let mut last = Instant::now();
    while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        let dt = (now - last).as_secs_f32().min(0.2);
        last = now;

        // What's on: the song, what's next, where it's up to, and the levels.
        // (now_playing locks the player and the engine itself: call it before taking either.)
        let (deck, song) = core.now_playing();
        let (next, viz_on): (Vec<Song>, bool) = {
            let p = core.player.lock();
            let from = p.index.map_or(0, |i| i + 1);
            (p.queue.iter().skip(from).filter(|s| Some(&s.id) != song.as_ref().map(|x| &x.id)).take(3).cloned().collect(), p.settings.cast_viz)
        };
        let (pos, len, mixing, playing, rate, levels) = {
            let e = core.engine.lock();
            let deck = &e.decks[deck];
            let playing = e.decks.iter().any(|d| d.playing);
            if playing {
                e.viz_samples(&mut viz_buf);
            }
            let levels = if playing { e.viz_levels() } else { [(0.0, 0.0); 2] };
            (deck.pos_secs(), deck.length_secs(), e.transition.is_some(), playing, e.out_rate, levels)
        };
        let spec = if playing {
            if spectrum.as_ref().map_or(true, |(r, _)| *r != rate) {
                spectrum = Some((rate, crate::audio::spectrum::Spectrum::new(rate)));
            }
            spectrum.as_mut().unwrap().1.compute(&viz_buf)
        } else {
            Vec::new()
        };
        for (i, l) in level.iter_mut().enumerate() {
            let raw = spec.get(i * spec.len().max(1) / BANDS).copied().unwrap_or(0) as f32 / 255.0;
            let k = if raw > *l { 1.0 - (-dt * 30.0).exp() } else { 1.0 - (-dt * 5.0).exp() };
            *l += (raw - *l) * k;
        }

        // The cover arrives in the background (a server fetch); the scene is redrawn when
        // the song, what's next or the cover changes.
        let cover_id = song.as_ref().and_then(|s| s.extra.get("coverArt").and_then(Value::as_str).map(str::to_string));
        if let Some(id) = &cover_id {
            let mut c = covers.lock();
            if !c.contains_key(id) {
                c.insert(id.clone(), None);
                if c.len() > 8 {
                    let keep = id.clone();
                    c.retain(|k, v| *k == keep || v.is_none());
                }
                let (core, covers, id) = (core.clone(), covers.clone(), id.clone());
                std::thread::spawn(move || {
                    let img = crate::share::cover_bytes(&core, &id, 600).and_then(|(b, _)| image::load_from_memory(&b).ok()).map(|i| Arc::new(i.to_rgba8()));
                    if let Some(img) = img {
                        covers.lock().insert(id, Some(img));
                    }
                });
            }
        }
        let cover = cover_id.as_ref().and_then(|id| covers.lock().get(id).cloned().flatten());
        let key = format!("{:?}|{:?}|{}", song.as_ref().map(|s| &s.id), next.iter().map(|s| &s.id).collect::<Vec<_>>(), cover.is_some());
        if key != scene.key {
            scene = Scene::build(key, song.as_ref(), &next, cover.as_deref(), &fonts, qr.as_ref());
        }

        // The visualiser (if picked and the app gave one), else the now-playing page.
        let mut drew_viz = false;
        if viz_on {
            if let Some(p) = painter.as_mut() {
                frame.data_mut().copy_from_slice(scene.viz_bg.data());
                let sound = Sound { spec: &spec, samples: &viz_buf, levels, live: playing, dt };
                drew_viz = p.paint(frame.data_mut(), W, H, &sound);
                if drew_viz {
                    frame.draw_pixmap(0, 0, scene.viz_top.as_ref(), &tiny_skia::PixmapPaint::default(), Transform::identity(), None);
                    draw_caption_live(&mut frame, &scene, &fonts, pos, len, mixing);
                }
            }
        }
        if !drew_viz {
            frame.data_mut().copy_from_slice(scene.base.data());
            draw_live(&mut frame, &scene, &fonts, pos, len, mixing, &level);
        }

        // Send this frame for every frame slot that has come due (normally one).
        let due = (start.elapsed().as_secs_f64() * FPS as f64) as u64 + 1;
        let n = due.saturating_sub(sent).clamp(1, FPS as u64 * 2);
        for _ in 0..n {
            out.write_all(frame.data())?;
        }
        sent = sent.max(due.saturating_sub(1)) + 1;
        let next_at = start + per * sent as u32;
        if let Some(wait) = next_at.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
    Ok(())
}

// ---------------- the picture ----------------

const PAD: f32 = 64.0;
const COVER: f32 = 400.0;
const COL_X: f32 = PAD + COVER + 56.0;
const COL_W: f32 = W as f32 - COL_X - PAD;
const PROGRESS_Y: f32 = 404.0;
const BARS_H: f32 = 108.0;

struct Scene {
    key: String,
    base: Pixmap,
    /// The visualiser picture: the backdrop behind it, and what goes over it (the caption).
    viz_bg: Pixmap,
    viz_top: Pixmap,
    accent: [u8; 3],
    accent2: [u8; 3],
}

impl Scene {
    /// Everything that only changes with the song: backdrop, cover, words, up next.
    fn build(key: String, song: Option<&Song>, next: &[Song], cover: Option<&image::RgbaImage>, f: &Fonts, qr: Option<&Qr>) -> Scene {
        let mut px = Pixmap::new(W, H).unwrap();
        let (accent, accent2) = cover.map(palette).unwrap_or(([139, 124, 255], [79, 209, 197]));
        // Backdrop: the cover shrunk to a few pixels and stretched back (a cheap, deep blur),
        // darkened, with the bottom darker still for the visualiser.
        match cover {
            Some(c) => {
                let small = image::imageops::resize(c, 16, 9, image::imageops::FilterType::Triangle);
                let big = image::imageops::resize(&small, W, H, image::imageops::FilterType::Triangle);
                let d = px.data_mut();
                for (i, p) in big.pixels().enumerate() {
                    let y = (i as u32 / W) as f32 / H as f32;
                    let k = 0.42 - 0.22 * y.powf(1.5);
                    d[i * 4] = (p[0] as f32 * k) as u8;
                    d[i * 4 + 1] = (p[1] as f32 * k) as u8;
                    d[i * 4 + 2] = (p[2] as f32 * k) as u8;
                    d[i * 4 + 3] = 255;
                }
            }
            None => px.fill(Color::from_rgba8(14, 14, 20, 255)),
        }
        // Behind the visualiser: the same backdrop, darker, so the picture stands out.
        let mut viz_bg = px.clone();
        for v in viz_bg.data_mut().chunks_exact_mut(4) {
            for c in &mut v[..3] {
                *c = (*c as u16 * 3 / 5) as u8;
            }
        }
        let viz_top = caption(song, cover, f, qr);

        // Cover (or a placeholder), with rounded corners and a soft shadow.
        let (cx, cy) = (PAD, (H as f32 - BARS_H - COVER) / 2.0 - 10.0);
        for (grow, a) in [(18.0, 18u8), (10.0, 28), (4.0, 40)] {
            fill(&mut px, &rounded(cx - grow + 6.0, cy - grow + 14.0, COVER + grow * 2.0, COVER + grow * 2.0, 22.0 + grow), [0, 0, 0], a);
        }
        let shape = rounded(cx, cy, COVER, COVER, 18.0);
        match cover.and_then(|c| to_pixmap(&image::imageops::resize(c, COVER as u32, COVER as u32, image::imageops::FilterType::CatmullRom))) {
            Some(img) => {
                let paint = Paint {
                    shader: Pattern::new(img.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, Transform::from_translate(cx, cy)),
                    anti_alias: true,
                    ..Default::default()
                };
                px.fill_path(&shape, &paint, FillRule::Winding, Transform::identity(), None);
            }
            None => {
                fill(&mut px, &shape, [40, 40, 52], 255);
                f.draw(&mut px, &f.bold, "♪", 140.0, cx + COVER / 2.0 - 40.0, cy + COVER / 2.0 + 50.0, [120, 120, 140, 255], 200.0);
            }
        }

        // "Scan to join the mix", top right; the words beside it make room.
        let text_w = match qr {
            Some(q) => {
                let qx = W as f32 - PAD - QR_BOX;
                draw_qr(&mut px, q, qx, cy);
                let cap = "Scan to join the mix";
                let cw = f.measure(&f.bold, cap, 15.0);
                f.draw(&mut px, &f.bold, cap, 15.0, qx + (QR_BOX - cw) / 2.0, cy + QR_BOX + 24.0, [255, 255, 255, 200], QR_BOX + 40.0);
                COL_W - QR_BOX - 36.0
            }
            None => COL_W,
        };
        let short = |y: f32| if y < cy + QR_BOX + 40.0 { text_w } else { COL_W };

        // Words.
        let white = [255, 255, 255, 255];
        let dim = [255, 255, 255, 170];
        let mut y = cy + 34.0;
        f.draw(&mut px, &f.bold, "BLACKBIRD", 20.0, COL_X, y, [accent[0], accent[1], accent[2], 255], short(y));
        y += 72.0;
        let title = song.map(|s| s.title.as_str()).unwrap_or("Nothing playing");
        let lines = f.wrap(&f.bold, title, 52.0, short(y + 62.0), 2);
        for l in &lines {
            f.draw(&mut px, &f.bold, l, 52.0, COL_X, y, white, short(y));
            y += 62.0;
        }
        if let Some(s) = song {
            if let Some(a) = &s.artist {
                y += 2.0;
                f.draw(&mut px, &f.regular, a, 32.0, COL_X, y, white, short(y));
                y += 42.0;
            }
            if let Some(al) = &s.album {
                let year = s.extra.get("year").and_then(Value::as_u64).map(|y| format!(" · {y}")).unwrap_or_default();
                f.draw(&mut px, &f.regular, &format!("{al}{year}"), 24.0, COL_X, y, dim, short(y));
            }
        }

        // Up next.
        if !next.is_empty() {
            let mut y = PROGRESS_Y + 92.0;
            f.draw(&mut px, &f.bold, "UP NEXT", 18.0, COL_X, y, [accent2[0], accent2[1], accent2[2], 255], COL_W);
            y += 34.0;
            for s in next {
                let w = f.draw(&mut px, &f.bold, &s.title, 24.0, COL_X, y, [255, 255, 255, 225], COL_W * 0.62);
                if let Some(a) = &s.artist {
                    f.draw(&mut px, &f.regular, a, 24.0, COL_X + w + 14.0, y, [255, 255, 255, 140], COL_W - w - 14.0);
                }
                y += 32.0;
            }
        }
        Scene { key, base: px, viz_bg, viz_top, accent, accent2 }
    }
}

// The visualiser picture's caption, bottom left: cover, title, artist, and a thin progress line.
const CAP_PAD: f32 = 48.0;
const CAP_COVER: f32 = 104.0;
const CAP_X: f32 = CAP_PAD + CAP_COVER + 26.0;
const CAP_Y: f32 = H as f32 - CAP_PAD - CAP_COVER;

/// What goes over the visualiser and only changes with the song (transparent elsewhere).
fn caption(song: Option<&Song>, cover: Option<&image::RgbaImage>, f: &Fonts, qr: Option<&Qr>) -> Pixmap {
    let mut px = Pixmap::new(W, H).unwrap();
    // A shade along the bottom keeps the words readable over a busy picture.
    let shade_from = CAP_Y - 70.0;
    let d = px.data_mut();
    for y in shade_from as u32..H {
        let a = ((y as f32 - shade_from) / (H as f32 - shade_from)).powf(1.3) * 190.0;
        for x in 0..W {
            d[((y * W + x) * 4 + 3) as usize] = a as u8;
        }
    }
    let (cx, cy) = (CAP_PAD, CAP_Y);
    fill(&mut px, &rounded(cx + 3.0, cy + 6.0, CAP_COVER, CAP_COVER, 12.0), [0, 0, 0], 70);
    let shape = rounded(cx, cy, CAP_COVER, CAP_COVER, 10.0);
    match cover.and_then(|c| to_pixmap(&image::imageops::resize(c, CAP_COVER as u32, CAP_COVER as u32, image::imageops::FilterType::CatmullRom))) {
        Some(img) => {
            let paint = Paint {
                shader: Pattern::new(img.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, Transform::from_translate(cx, cy)),
                anti_alias: true,
                ..Default::default()
            };
            px.fill_path(&shape, &paint, FillRule::Winding, Transform::identity(), None);
        }
        None => fill(&mut px, &shape, [40, 40, 52], 255),
    }
    let w = W as f32 - CAP_X - CAP_PAD;
    let title = song.map(|s| s.title.as_str()).unwrap_or("Nothing playing");
    f.draw(&mut px, &f.bold, title, 36.0, CAP_X, cy + 38.0, [255, 255, 255, 255], w);
    if let Some(a) = song.and_then(|s| s.artist.as_deref()) {
        f.draw(&mut px, &f.regular, a, 24.0, CAP_X, cy + 72.0, [255, 255, 255, 190], w);
    }
    // "Scan to join the mix", top right (drawn sharp, not scaled, so phones can read it).
    if let Some(q) = qr {
        draw_qr(&mut px, q, W as f32 - CAP_PAD - QR_BOX, CAP_PAD);
    }
    px
}

/// The caption's moving parts: progress and the mixing tag.
fn draw_caption_live(px: &mut Pixmap, s: &Scene, f: &Fonts, pos: f64, len: f64, mixing: bool) {
    let y = CAP_Y + CAP_COVER - 4.0;
    let w = W as f32 - CAP_X - CAP_PAD;
    let frac = if len > 0.0 { (pos / len).clamp(0.0, 1.0) as f32 } else { 0.0 };
    fill(px, &rounded(CAP_X, y, w, 4.0, 2.0), [255, 255, 255], 50);
    if frac > 0.0 {
        fill(px, &rounded(CAP_X, y, (w * frac).max(4.0), 4.0, 2.0), s.accent, 255);
    }
    let t = |x: f64| format!("{}:{:02}", (x.max(0.0) as u64) / 60, (x.max(0.0) as u64) % 60);
    let times = format!("{} / {}", t(pos), t(len));
    let tw = f.measure(&f.regular, &times, 18.0);
    f.draw(px, &f.regular, &times, 18.0, CAP_X + w - tw, y - 14.0, [255, 255, 255, 160], tw + 4.0);
    if mixing {
        let mw = f.measure(&f.bold, "MIXING", 14.0);
        let x = CAP_X + w - tw - mw - 48.0;
        fill(px, &rounded(x, y - 36.0, mw + 24.0, 26.0, 13.0), s.accent, 255);
        f.draw(px, &f.bold, "MIXING", 14.0, x + 12.0, y - 17.0, [12, 12, 18, 255], mw + 4.0);
    }
}

/// The parts that move: progress, times, the mixing tag and the visualiser.
fn draw_live(px: &mut Pixmap, s: &Scene, f: &Fonts, pos: f64, len: f64, mixing: bool, level: &[f32; BANDS]) {
    // Progress.
    let frac = if len > 0.0 { (pos / len).clamp(0.0, 1.0) as f32 } else { 0.0 };
    fill(px, &rounded(COL_X, PROGRESS_Y, COL_W, 6.0, 3.0), [255, 255, 255], 50);
    if frac > 0.0 {
        fill(px, &rounded(COL_X, PROGRESS_Y, (COL_W * frac).max(6.0), 6.0, 3.0), s.accent, 255);
    }
    let t = |x: f64| format!("{}:{:02}", (x.max(0.0) as u64) / 60, (x.max(0.0) as u64) % 60);
    let dim = [255, 255, 255, 170];
    f.draw(px, &f.regular, &t(pos), 20.0, COL_X, PROGRESS_Y + 34.0, dim, 200.0);
    let rest = format!("-{}", t(len - pos));
    let rw = f.measure(&f.regular, &rest, 20.0);
    f.draw(px, &f.regular, &rest, 20.0, COL_X + COL_W - rw, PROGRESS_Y + 34.0, dim, 200.0);
    if mixing {
        let tw = f.measure(&f.bold, "MIXING", 16.0);
        let x = COL_X + COL_W - tw - 28.0;
        fill(px, &rounded(x, PROGRESS_Y - 56.0, tw + 28.0, 30.0, 15.0), s.accent, 255);
        f.draw(px, &f.bold, "MIXING", 16.0, x + 14.0, PROGRESS_Y - 35.0, [12, 12, 18, 255], tw + 4.0);
    }

    // Visualiser along the bottom.
    let gap = 5.0;
    let bw = (W as f32 - PAD * 2.0 - gap * (BANDS as f32 - 1.0)) / BANDS as f32;
    let bottom = H as f32 - 18.0;
    for (i, &l) in level.iter().enumerate() {
        let h = (l * BARS_H).max(3.0);
        let k = i as f32 / (BANDS - 1) as f32;
        let c = [0, 1, 2].map(|j| (s.accent[j] as f32 + (s.accent2[j] as f32 - s.accent[j] as f32) * k) as u8);
        let x = PAD + i as f32 * (bw + gap);
        fill(px, &rounded(x, bottom - h, bw, h, (bw / 2.0).min(3.0)), c, 230);
    }
}

const QR_BOX: f32 = 132.0;

/// A QR code's modules (dark = true), row by row, and its width.
struct Qr {
    width: usize,
    dark: Vec<bool>,
}

fn qr_modules(text: &str) -> Option<Qr> {
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M).ok()?;
    let width = code.width();
    let dark = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
    Some(Qr { width, dark })
}

/// Black modules on a white rounded card (with the quiet zone phones need), whole pixels
/// per module so it stays sharp after encoding.
fn draw_qr(px: &mut Pixmap, q: &Qr, x: f32, y: f32) {
    fill(px, &rounded(x, y, QR_BOX, QR_BOX, 12.0), [255, 255, 255], 255);
    let m = ((QR_BOX - 16.0) / q.width as f32).floor().max(1.0);
    let size = m * q.width as f32;
    let (ox, oy) = ((x + (QR_BOX - size) / 2.0).round(), (y + (QR_BOX - size) / 2.0).round());
    let mut p = PathBuilder::new();
    for r in 0..q.width {
        for c in 0..q.width {
            if q.dark[r * q.width + c] {
                if let Some(rect) = Rect::from_xywh(ox + c as f32 * m, oy + r as f32 * m, m, m) {
                    p.push_rect(rect);
                }
            }
        }
    }
    if let Some(path) = p.finish() {
        let paint = Paint { shader: Shader::SolidColor(Color::from_rgba8(10, 10, 14, 255)), anti_alias: false, ..Default::default() };
        px.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn fill(px: &mut Pixmap, path: &SkPath, rgb: [u8; 3], a: u8) {
    let paint = Paint { shader: Shader::SolidColor(Color::from_rgba8(rgb[0], rgb[1], rgb[2], a)), anti_alias: true, ..Default::default() };
    px.fill_path(path, &paint, FillRule::Winding, Transform::identity(), None);
}

fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> SkPath {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let mut p = PathBuilder::new();
    p.move_to(x + r, y);
    p.line_to(x + w - r, y);
    p.quad_to(x + w, y, x + w, y + r);
    p.line_to(x + w, y + h - r);
    p.quad_to(x + w, y + h, x + w - r, y + h);
    p.line_to(x + r, y + h);
    p.quad_to(x, y + h, x, y + h - r);
    p.line_to(x, y + r);
    p.quad_to(x, y, x + r, y);
    p.close();
    p.finish().unwrap_or_else(|| PathBuilder::from_rect(Rect::from_xywh(x, y, w.max(1.0), h.max(1.0)).unwrap()))
}

fn to_pixmap(img: &image::RgbaImage) -> Option<Pixmap> {
    let mut px = Pixmap::new(img.width(), img.height())?;
    for (d, s) in px.data_mut().chunks_exact_mut(4).zip(img.pixels()) {
        let a = s[3] as u16;
        d[0] = (s[0] as u16 * a / 255) as u8;
        d[1] = (s[1] as u16 * a / 255) as u8;
        d[2] = (s[2] as u16 * a / 255) as u8;
        d[3] = s[3];
    }
    Some(px)
}

/// Two vivid colours from the cover: its most colourful one and a neighbour on the wheel.
fn palette(img: &image::RgbaImage) -> ([u8; 3], [u8; 3]) {
    let small = image::imageops::resize(img, 24, 24, image::imageops::FilterType::Triangle);
    let best = small
        .pixels()
        .map(|p| {
            let (r, g, b) = (p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0);
            let mx = r.max(g).max(b);
            let mn = r.min(g).min(b);
            let sat = if mx > 0.0 { (mx - mn) / mx } else { 0.0 };
            (sat * (1.0 - (mx - 0.75).abs()), [r, g, b])
        })
        .max_by(|a, b| a.0.total_cmp(&b.0));
    let Some((score, rgb)) = best.filter(|b| b.0 > 0.12) else { return ([139, 124, 255], [79, 209, 197]) };
    let _ = score;
    let (h, _, _) = hsv(rgb);
    (from_hsv(h, 0.65, 0.95), from_hsv((h + 0.11) % 1.0, 0.55, 0.95))
}

fn hsv([r, g, b]: [f32; 3]) -> (f32, f32, f32) {
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let d = mx - mn;
    let h = if d == 0.0 {
        0.0
    } else if mx == r {
        ((g - b) / d).rem_euclid(6.0) / 6.0
    } else if mx == g {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    (h, if mx > 0.0 { d / mx } else { 0.0 }, mx)
}

fn from_hsv(h: f32, s: f32, v: f32) -> [u8; 3] {
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - f * s), v * (1.0 - (1.0 - f) * s));
    let (r, g, b) = match i as i32 % 6 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [(r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8]
}

// ---------------- text ----------------

/// System fonts: a main face plus fallbacks (for scripts it lacks, e.g. Japanese titles).
struct Fonts {
    regular: Vec<fontdue::Font>,
    bold: Vec<fontdue::Font>,
}

impl Fonts {
    fn get() -> Arc<Fonts> {
        static F: OnceLock<Arc<Fonts>> = OnceLock::new();
        F.get_or_init(|| Arc::new(Fonts::load())).clone()
    }

    fn load() -> Fonts {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        const MAIN: &[&str] = &["Inter", "Noto Sans", "Cantarell", "Segoe UI", "SF Pro Display", "SF Pro Text", "Helvetica Neue", "Roboto", "Open Sans", "Ubuntu", "DejaVu Sans", "Liberation Sans", "Arial"];
        const FALLBACK: &[&str] = &["Noto Sans CJK JP", "Noto Sans CJK SC", "Noto Sans JP", "Source Han Sans", "Microsoft YaHei", "Yu Gothic", "Meiryo", "Hiragino Sans", "PingFang SC", "Apple SD Gothic Neo", "Malgun Gothic", "Noto Sans Arabic", "Noto Sans Hebrew", "Noto Sans Devanagari", "Noto Sans Thai", "DejaVu Sans", "Arial Unicode MS", "Segoe UI Symbol", "Noto Sans Symbols2"];
        let load = |weight: fontdb::Weight| -> Vec<fontdue::Font> {
            let face = |name: &str| -> Option<fontdue::Font> {
                let id = db.query(&fontdb::Query { families: &[fontdb::Family::Name(name)], weight, stretch: fontdb::Stretch::Normal, style: fontdb::Style::Normal })?;
                db.with_face_data(id, |data, index| fontdue::Font::from_bytes(data, fontdue::FontSettings { collection_index: index, ..Default::default() }).ok()).flatten()
            };
            let mut v: Vec<fontdue::Font> = MAIN.iter().find_map(|n| face(n)).into_iter().collect();
            v.extend(FALLBACK.iter().filter_map(|n| face(n)));
            if v.is_empty() {
                // Anything at all.
                if let Some(f) = db.faces().next().and_then(|f| db.with_face_data(f.id, |d, i| fontdue::Font::from_bytes(d, fontdue::FontSettings { collection_index: i, ..Default::default() }).ok()).flatten()) {
                    v.push(f);
                }
            }
            v
        };
        Fonts { regular: load(fontdb::Weight::NORMAL), bold: load(fontdb::Weight::BOLD) }
    }

    fn face<'a>(faces: &'a [fontdue::Font], c: char) -> Option<&'a fontdue::Font> {
        faces.iter().find(|f| f.lookup_glyph_index(c) != 0).or(faces.first())
    }

    fn measure(&self, faces: &[fontdue::Font], text: &str, size: f32) -> f32 {
        text.chars().filter_map(|c| Self::face(faces, c).map(|f| f.metrics(c, size).advance_width)).sum()
    }

    /// Up to `max` lines no wider than `width` (the last one cut short with "…").
    fn wrap(&self, faces: &[fontdue::Font], text: &str, size: f32, width: f32, max: usize) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut cur = String::new();
        for word in text.split(' ') {
            let trial = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if self.measure(faces, &trial, size) <= width || cur.is_empty() {
                cur = trial;
            } else {
                lines.push(std::mem::take(&mut cur));
                cur = word.to_string();
                if lines.len() == max - 1 {
                    // Everything left goes on the last line (cut to fit when drawn).
                    let rest: Vec<&str> = text.split(' ').collect();
                    let used: usize = lines.iter().map(|l| l.split(' ').count()).sum();
                    cur = rest[used..].join(" ");
                    break;
                }
            }
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
        lines
    }

    /// Draw one line with its baseline at `y`, cut short with "…" past `max_w`. Returns the
    /// width drawn.
    #[allow(clippy::too_many_arguments)]
    fn draw(&self, px: &mut Pixmap, faces: &[fontdue::Font], text: &str, size: f32, x: f32, y: f32, rgba: [u8; 4], max_w: f32) -> f32 {
        let mut text = text.to_string();
        if self.measure(faces, &text, size) > max_w {
            let ell = self.measure(faces, "…", size);
            while !text.is_empty() && self.measure(faces, &text, size) + ell > max_w {
                text.pop();
            }
            text = format!("{}…", text.trim_end());
        }
        let (pw, ph) = (px.width() as i32, px.height() as i32);
        let data = px.data_mut();
        let mut pen = x;
        for c in text.chars() {
            let Some(font) = Self::face(faces, c) else { continue };
            let (m, bmp) = font.rasterize(c, size);
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = (y - m.height as f32 - m.ymin as f32).round() as i32;
            for row in 0..m.height as i32 {
                let yy = gy + row;
                if yy < 0 || yy >= ph {
                    continue;
                }
                for col in 0..m.width as i32 {
                    let xx = gx + col;
                    if xx < 0 || xx >= pw {
                        continue;
                    }
                    let cov = bmp[(row * m.width as i32 + col) as usize] as u32 * rgba[3] as u32 / 255;
                    if cov == 0 {
                        continue;
                    }
                    let o = ((yy * pw + xx) * 4) as usize;
                    for k in 0..3 {
                        data[o + k] = ((data[o + k] as u32 * (255 - cov) + rgba[k] as u32 * cov) / 255) as u8;
                    }
                    data[o + 3] = (cov + data[o + 3] as u32 * (255 - cov) / 255).min(255) as u8;
                }
            }
            pen += m.advance_width;
        }
        pen - x
    }
}

/// The video's details for the Cast LOAD: a live HLS stream (fMP4 segments).
pub fn media(origin: &str, key: &str, host: &str) -> Value {
    serde_json::json!({
        "contentId": format!("{origin}/hls/{key}/live.m3u8"),
        "contentUrl": format!("{origin}/hls/{key}/live.m3u8"),
        "contentType": "application/x-mpegurl",
        "streamType": "LIVE",
        "hlsSegmentFormat": "fmp4",
        "hlsVideoSegmentFormat": "fmp4",
        "metadata": { "metadataType": 0, "title": "Blackbird", "subtitle": format!("Live from {host}"), "images": [{ "url": format!("{origin}/icon.png") }] },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws a frame with a made-up song (no cover) and checks text and bars landed.
    #[test]
    fn draws_a_frame() {
        let fonts = Fonts::get();
        let mut extra = serde_json::Map::new();
        extra.insert("year".into(), 2003.into());
        let song = Song { id: "1".into(), title: "Breakfast With Blockhead".into(), artist: Some("Aesop Rock".into()), album: Some("Float".into()), duration: Some(200.0), suffix: None, extra };
        let next = vec![song.clone(), song.clone()];
        let qr = qr_modules("http://192.168.0.100:7312/?k=abcdefghjk");
        let scene = Scene::build("k".into(), Some(&song), &next, None, &fonts, qr.as_ref());
        let mut frame = Pixmap::new(W, H).unwrap();
        frame.data_mut().copy_from_slice(scene.base.data());
        let mut level = [0f32; BANDS];
        for (i, l) in level.iter_mut().enumerate() {
            *l = (i as f32 / BANDS as f32).sin().abs();
        }
        draw_live(&mut frame, &scene, &fonts, 30.0, 200.0, true, &level);
        assert!(frame.data().chunks_exact(4).all(|p| p[3] == 255), "frame must be opaque for ffmpeg");
        if !fonts.bold.is_empty() {
            // Some bright pixels where the title is.
            let lit = (120..220).flat_map(|y| (COL_X as u32..COL_X as u32 + 400).map(move |x| (x, y))).filter(|&(x, y)| frame.data()[((y * W + x) * 4) as usize] > 200).count();
            assert!(lit > 200, "title not drawn ({lit} bright pixels)");
        }
        if let Ok(dir) = std::env::var("BLACKBIRD_FRAME_OUT") {
            let img = image::RgbaImage::from_raw(W, H, frame.data().to_vec()).unwrap();
            img.save_with_format(Path::new(&dir).join("castframe.png"), image::ImageFormat::Png).unwrap();
        }
    }

    #[test]
    fn hls_names_are_checked() {
        assert!(hls_file("../etc/passwd").is_none());
        assert!(hls_file("live.m3u8/../x").is_none());
        assert!(hls_file(".hidden.m3u8").is_none());
        assert!(hls_file("ffmpeg.log").is_none());
    }
}
