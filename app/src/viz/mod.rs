//! The visualiser's drawing (a port of components/Visualizer.tsx): spectrum and scope styles,
//! the classic full-screen ones, the VU meters and the lava lamp, drawn with tiny-skia into a picture at most a
//! pixel budget big (Slint stretches it smooth over the surface). Only runs while a surface is
//! on screen; see bridge/settings/fullscreen.rs for the timer that drives it.

mod lava;
pub mod vu;

use std::f32::consts::{PI, TAU};

use slint::{Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::{
    BlendMode, Color, FillRule, FilterQuality, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Paint, PathBuilder, Pixmap, PixmapPaint, Point, RadialGradient, Rect, Shader,
    SpreadMode, Stroke, Transform,
};

pub type Rgb = [f32; 3];

pub const STYLES: [(&str, &str); 7] = [("radial", "Radial"), ("bars", "Bars"), ("mirror", "Mirror"), ("line", "Curve"), ("wave", "Scope"), ("rings", "Rings"), ("particles", "Particles")];
pub const CLASSIC: [(&str, &str); 12] = [
    ("vu", "VU meters"),
    ("trails", "Trails"),
    ("tunnel", "Tunnel"),
    ("stars", "Starfield"),
    ("spectrogram", "Spectrogram"),
    ("kaleido", "Kaleidoscope"),
    ("aurora", "Aurora"),
    ("ridges", "Ridges"),
    ("synthwave", "Synthwave"),
    ("warp", "Warp"),
    ("vortex", "Vortex"),
    ("lava", "Lava lamp"),
];
/// Lava lamp colourways: (name, wax, liquid).
pub const LAMPS: [(&str, &str, &str); 9] = [
    ("Red / Yellow", "#e0281e", "#f4c51c"),
    ("Violet / Turquoise", "#7d3cc0", "#18b3ad"),
    ("Pink / Purple", "#ff4f9e", "#5c2788"),
    ("Orange / Red", "#ff8a1a", "#b3121d"),
    ("Yellow / Red", "#ffd11f", "#c0141c"),
    ("Blue / Violet", "#2f6fe6", "#6a3db6"),
    ("Green / Blue", "#3fd14c", "#1b4fb0"),
    ("White / Blue", "#f4f1e6", "#2462cc"),
    ("Red / Clear", "#e3231b", "#cfd6dc"),
];

pub fn is_classic(style: &str) -> bool {
    CLASSIC.iter().any(|(s, _)| *s == style)
}

/// Styles that redraw the whole frame (they get a smaller pixel budget).
fn full_frame(style: &str) -> bool {
    matches!(style, "trails" | "spectrogram" | "kaleido" | "aurora" | "warp" | "vortex")
}

/// Styles that paint over the last frame instead of clearing it.
fn feedback(style: &str) -> bool {
    matches!(style, "trails" | "kaleido" | "warp" | "vortex")
}

pub fn hex(h: &str) -> Rgb {
    let h = h.trim_start_matches('#');
    let p = |i: usize| u8::from_str_radix(h.get(i..i + 2).unwrap_or("80"), 16).unwrap_or(128) as f32;
    [p(0), p(2), p(4)]
}

pub fn hsl(h: f32, s: f32, l: f32) -> Rgb {
    let h = h.rem_euclid(1.0);
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let f = |mut t: f32| {
        t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [f(h + 1.0 / 3.0) * 255.0, f(h) * 255.0, f(h - 1.0 / 3.0) * 255.0]
}

/// What to draw and how.
#[derive(Clone)]
pub struct Cfg {
    pub style: String,
    pub rainbow: bool,
    pub ca: Rgb,
    pub cb: Rgb,
    /// Ridges and synthwave fill with the page's background.
    pub bg: Rgb,
    pub bands: usize,
    pub sensitivity: f32,
    pub smoothing: f32,
    pub peaks: bool,
    pub glow: bool,
    pub lamp: Option<(Rgb, Rgb)>,
    pub vu: vu::Look,
    /// Radial / rings: inner radius as a fraction of the smaller side.
    pub inner: f32,
    /// Centre the round styles here (fractions of the surface) with this diameter (fraction of
    /// its width), or the middle of the surface.
    pub anchor: Option<(f32, f32, f32)>,
    /// Fade the top of the picture out (the strip along the bottom of the player).
    pub fade_top: bool,
    pub opacity: f32,
    /// Most pixels to draw (the picture is stretched beyond that).
    pub budget: f32,
}

/// The sound, this frame.
pub struct Input<'a> {
    pub spec: &'a [u8],
    pub wave: &'a [i8],
    /// Left and right: (mean of |sample|, peak), for the VU meters.
    pub levels: [(f32, f32); 2],
    pub live: bool,
    pub now: f32,
    pub dt: f32,
}

pub struct LavaBg {
    pub top: Rgb,
    pub mid: Rgb,
    pub bottom: Rgb,
    pub bulb: [f32; 4],
}

pub struct Frame {
    /// None: nothing new (silence, already cleared).
    pub main: Option<SharedPixelBuffer<Rgba8Pixel>>,
    pub glow: Option<SharedPixelBuffer<Rgba8Pixel>>,
    pub lava: Option<LavaBg>,
    pub bass: f32,
}

const MAXP: usize = 700;
const NSTARS: usize = 420;
const HIST: usize = 480;
const RROWS: usize = 34;
const RPTS: usize = 72;

pub struct Viz {
    rng: u64,
    level: Vec<f32>,
    peak: Vec<f32>,
    wave: [f32; 256],
    // Particles.
    px: Vec<f32>,
    py: Vec<f32>,
    pvx: Vec<f32>,
    pvy: Vec<f32>,
    plife: Vec<f32>,
    phue: Vec<f32>,
    pr: Vec<f32>,
    pn: usize,
    // Stars.
    sx: Vec<f32>,
    sy: Vec<f32>,
    sz: Vec<f32>,
    // Spectrogram history (RGBA columns) and its colour table.
    hist: Vec<u8>,
    hist_bands: usize,
    hist_at: usize,
    lut: Vec<[u8; 3]>,
    lut_key: String,
    // Ridges.
    ridge: Vec<f32>,
    ridge_at: usize,
    ridge_t: f32,
    vu: vu::Vu,
    lava: lava::LavaLamp,
    lava_px: Vec<u8>,
    canvas: Option<Pixmap>,
    prev: Option<Pixmap>,
    /// Synthwave: the sun and mountains, drawn apart and clipped to the horizon.
    layer: Option<(Pixmap, Mask, u32)>,
    spin: f32,
    travel: f32,
    hue_t: f32,
    quiet: f32,
    drew: bool,
    style: String,
}

impl Viz {
    pub fn new() -> Self {
        let mut v = Self {
            rng: 0x2545f4914f6cdd1d ^ (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1)),
            level: Vec::new(),
            peak: Vec::new(),
            wave: [0.0; 256],
            px: vec![0.0; MAXP],
            py: vec![0.0; MAXP],
            pvx: vec![0.0; MAXP],
            pvy: vec![0.0; MAXP],
            plife: vec![0.0; MAXP],
            phue: vec![0.0; MAXP],
            pr: vec![0.0; MAXP],
            pn: 0,
            sx: vec![0.0; NSTARS],
            sy: vec![0.0; NSTARS],
            sz: vec![0.0; NSTARS],
            hist: Vec::new(),
            hist_bands: 0,
            hist_at: 0,
            lut: Vec::new(),
            lut_key: String::new(),
            ridge: vec![0.0; RROWS * RPTS],
            ridge_at: 0,
            ridge_t: 0.0,
            vu: vu::Vu::default(),
            lava: lava::LavaLamp::new(),
            lava_px: Vec::new(),
            canvas: None,
            prev: None,
            layer: None,
            spin: 0.0,
            travel: 0.0,
            hue_t: 0.0,
            quiet: 0.0,
            drew: true,
            style: String::new(),
        };
        for i in 0..NSTARS {
            v.sx[i] = v.rand() * 2.0 - 1.0;
            v.sy[i] = v.rand() * 2.0 - 1.0;
            v.sz[i] = v.rand();
        }
        v
    }

    fn rand(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        (x >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Smoothed bass (0..1), for things that pulse with the kick.
    pub fn bass(&self) -> f32 {
        if self.level.len() < 4 {
            return 0.0;
        }
        (self.level[0] + self.level[1] + self.level[2] + self.level[3]) / 4.0
    }

    /// Draw a frame for a surface `w` × `h` physical pixels (`scale`: physical pixels per
    /// logical one).
    pub fn frame(&mut self, cfg: &Cfg, inp: &Input, w: u32, h: u32, scale: f32) -> Frame {
        let style = cfg.style.as_str();
        if self.style != style {
            self.style = style.to_string();
            self.pn = 0;
            if let Some(p) = self.canvas.as_mut() {
                p.fill(Color::TRANSPARENT);
            }
            self.drew = true;
            self.vu.invalidate();
        }
        let bands = cfg.bands.clamp(8, 160);
        if self.level.len() != bands {
            self.level = vec![0.0; bands];
            self.peak = vec![0.0; bands];
        }
        let dt = inp.dt.clamp(0.0, 0.1);
        // Levels: the engine's 64 log bands resampled to `bands`, eased (fast up, slow down).
        let sens = cfg.sensitivity;
        let fall = 2.0 + (1.0 - cfg.smoothing) * 10.0;
        let mut any = false;
        for i in 0..bands {
            let raw = if inp.live && !inp.spec.is_empty() { inp.spec[((i * inp.spec.len()) / bands).min(inp.spec.len() - 1)] as f32 / 255.0 } else { 0.0 };
            let src = (raw.powf(1.0 / sens.max(0.3)) * (0.6 + 0.4 * sens)).min(1.0);
            let k = if src > self.level[i] { 1.0 - (-dt * 30.0).exp() } else { 1.0 - (-dt * fall).exp() };
            self.level[i] += (src - self.level[i]) * k;
            self.peak[i] = self.level[i].max(self.peak[i] - dt * 0.35);
            if self.level[i] > 0.002 || self.peak[i] > 0.002 {
                any = true;
            }
        }
        for i in 0..256 {
            let t = if inp.live && !inp.wave.is_empty() { inp.wave[(i * inp.wave.len()) / 256] as f32 / 127.0 * sens.min(1.4) } else { 0.0 };
            self.wave[i] += (t - self.wave[i]) * (1.0 - (-dt * 25.0).exp());
            if self.wave[i].abs() > 0.002 {
                any = true;
            }
        }
        self.quiet = if any { 0.0 } else { self.quiet + dt };
        self.hue_t = (self.hue_t + dt * 25.0) % 360.0;
        let bass = self.bass();

        // The meters stay lit in the quiet; their needles come to rest on their own.
        if style == "vu" {
            let k = (cfg.budget * 1.6 / (w as f32 * h as f32).max(1.0)).sqrt().min(1.0);
            let (cw, ch) = (((w as f32 * k) as u32).max(16), ((h as f32 * k) as u32).max(16));
            let levels = if inp.live { inp.levels } else { [(0.0, 0.0); 2] };
            self.drew = true;
            return Frame { main: self.vu.frame(&cfg.vu, levels, sens, dt, cw, ch), glow: None, lava: None, bass };
        }

        let stateful = feedback(style) || matches!(style, "spectrogram" | "stars" | "tunnel" | "ridges" | "aurora" | "synthwave" | "lava") || self.pn > 0;
        // A lava lamp stays lit in the quiet (paused, or a soft passage): it just cools down.
        if !any && !(stateful && self.quiet < 4.0) && style != "lava" {
            if self.drew {
                self.drew = false;
                return Frame { main: Some(SharedPixelBuffer::new(1, 1)), glow: Some(SharedPixelBuffer::new(1, 1)), lava: None, bass };
            }
            return Frame { main: None, glow: None, lava: None, bass };
        }
        self.drew = true;

        // Small pictures stretched by Slint.
        if style == "spectrogram" {
            return Frame { main: Some(self.spectrogram(cfg, bands)), glow: None, lava: None, bass };
        }
        if style == "lava" {
            return self.lava_frame(cfg, inp, w, h, bands, bass);
        }

        // Size: within the pixel budget.
        let budget = if full_frame(style) { cfg.budget * 0.5 } else { cfg.budget };
        let k = (budget / (w as f32 * h as f32).max(1.0)).sqrt().min(1.0);
        let (cw, ch) = (((w as f32 * k) as u32).max(16), ((h as f32 * k) as u32).max(16));
        if self.canvas.as_ref().is_none_or(|c| c.width() != cw || c.height() != ch) {
            self.canvas = Pixmap::new(cw, ch);
            self.prev = Pixmap::new(cw, ch);
        }
        let dpr = scale * k;
        let mut c = self.canvas.take().unwrap();
        let (fw, fh) = (cw as f32, ch as f32);

        if feedback(style) {
            // The last frame, zoomed, turned a touch and faded: everything leaves trails.
            let mut prev = self.prev.take().unwrap();
            prev.data_mut().copy_from_slice(c.data());
            c.fill(Color::TRANSPARENT);
            let t = inp.now;
            let sm = cfg.smoothing * 0.1;
            let mids = self.level[(bands as f32 * 0.45) as usize];
            let (mut alpha, mut rot, mut z, mut dx, mut dy, mut mirror) = (0.86 + sm, dt * (0.25 + bass * 0.8), 1.0 + dt * (0.9 + bass * 2.2), 0.0, 0.0, false);
            match style {
                "kaleido" => {
                    alpha = 0.8 + sm;
                    rot = -dt * (0.15 + bass * 0.5);
                    z = 1.0 - dt * (0.25 + bass * 0.6);
                }
                "warp" => {
                    alpha = 0.9 + sm * 0.6;
                    rot = dt * 0.9 * (t * 0.37).sin() + dt * bass * 0.6;
                    z = 1.0 + dt * (0.5 + bass * 2.6) * (1.0 + 0.6 * (t * 0.71).sin());
                    dx = (t * 0.53).sin() * fw * 0.004;
                    dy = (t * 0.41).cos() * fh * 0.004;
                }
                "vortex" => {
                    alpha = 0.84 + sm;
                    rot = dt * (1.1 + mids * 2.5);
                    z = 1.0 - dt * (0.35 + bass * 0.9);
                    mirror = true;
                }
                _ => {}
            }
            let tr = Transform::from_translate(fw / 2.0 + dx, fh / 2.0 + dy).pre_rotate(rot.to_degrees()).pre_scale(z, z).pre_translate(-fw / 2.0, -fh / 2.0);
            let pp = PixmapPaint { opacity: alpha.min(1.0), blend_mode: BlendMode::SourceOver, quality: FilterQuality::Bilinear };
            c.draw_pixmap(0, 0, prev.as_ref(), &pp, tr, None);
            if mirror {
                let tr2 = Transform::from_translate(fw / 2.0 + dx, fh / 2.0 + dy).pre_rotate(rot.to_degrees()).pre_scale(-z, z).pre_translate(-fw / 2.0, -fh / 2.0);
                let pp2 = PixmapPaint { opacity: (alpha * 0.45).min(1.0), blend_mode: BlendMode::SourceOver, quality: FilterQuality::Bilinear };
                c.draw_pixmap(0, 0, prev.as_ref(), &pp2, tr2, None);
            }
            self.prev = Some(prev);
        } else {
            c.fill(Color::TRANSPARENT);
        }

        let mut d = Draw { c: &mut c, w: fw, h: fh, dpr, cfg, hue_t: self.hue_t };
        let mut side = fw.min(fh);
        let (mut cx, mut cy) = (fw / 2.0, fh / 2.0);
        if let Some((ax, ay, aw)) = cfg.anchor {
            cx = ax * fw;
            cy = ay * fh;
            side = aw * fw;
        }
        match style {
            "radial" => self.radial(&mut d, cx, cy, side, bands, dt),
            "line" => self.line(&mut d, bands),
            "wave" => self.scope(&mut d),
            "rings" => self.rings(&mut d, cx, cy, side, bands),
            "particles" => self.particles(&mut d, cx, cy, side, bands, dt, inp.live),
            "trails" => self.trails(&mut d, side, bands, dt),
            "tunnel" => self.tunnel(&mut d, side, bands, dt, inp.now),
            "stars" => self.stars(&mut d, side, dt, inp.live),
            "kaleido" => self.kaleido(&mut d, side, bands, dt),
            "warp" => self.warp(&mut d, side, bands, dt, inp.now),
            "vortex" => self.vortex(&mut d, side, bands, dt),
            "aurora" => self.aurora(&mut d, bands, inp.now),
            "ridges" => self.ridges(&mut d, bands, dt),
            "synthwave" => self.synthwave(&mut d, side, bands, dt),
            _ => self.bars(&mut d, bands, style == "mirror"),
        }

        // The picture out: optionally faded at the top, and a soft copy for the glow behind it.
        let mut main = SharedPixelBuffer::<Rgba8Pixel>::new(cw, ch);
        main.make_mut_bytes().copy_from_slice(c.data());
        if cfg.fade_top {
            fade_top(main.make_mut_bytes(), cw as usize, ch as usize, 0.45);
        }
        let glow = (cfg.glow && !feedback(style) && style != "ridges").then(|| glow_of(c.data(), cw as usize, ch as usize, cfg.fade_top));
        self.canvas = Some(c);
        Frame { main: Some(main), glow, lava: None, bass }
    }

    // ------------------------------------------------------------ styles

    fn radial(&mut self, d: &mut Draw, cx: f32, cy: f32, side: f32, bands: usize, dt: f32) {
        let r0 = side * d.cfg.inner;
        let len = side * 0.5 - r0 - 4.0 * d.dpr;
        let n = bands * 2;
        self.spin += dt * 0.05;
        let width = (2.0 * d.dpr).max(TAU * r0 / n as f32 * 0.55);
        let mut paths = [PathBuilder::new(), PathBuilder::new()];
        for j in 0..n {
            let i = if j < bands { j } else { n - 1 - j };
            let a = j as f32 / n as f32 * TAU - PI / 2.0 + self.spin;
            let l = 2.0 * d.dpr + self.level[i] * len;
            let (c, s) = (a.cos(), a.sin());
            if d.cfg.rainbow {
                let mut pb = PathBuilder::new();
                pb.move_to(cx + c * r0, cy + s * r0);
                pb.line_to(cx + c * (r0 + l), cy + s * (r0 + l));
                d.stroke(pb, d.rainbow(i as f32 / bands as f32), 1.0, width, true);
            } else {
                let p = &mut paths[j % 2];
                p.move_to(cx + c * r0, cy + s * r0);
                p.line_to(cx + c * (r0 + l), cy + s * (r0 + l));
            }
        }
        if !d.cfg.rainbow {
            let [a, b] = paths;
            d.stroke(a, d.cfg.ca, 1.0, width, true);
            d.stroke(b, d.cfg.cb, 1.0, width, true);
        }
    }

    fn line(&mut self, d: &mut Draw, bands: usize) {
        let (w, h) = (d.w, d.h);
        let mut pb = PathBuilder::new();
        pb.move_to(0.0, h);
        let (mut x0, mut y0) = (0.0, h - self.level[0] * h * 0.92);
        pb.line_to(x0, y0);
        for i in 1..bands {
            let x1 = i as f32 / (bands - 1) as f32 * w;
            let y1 = h - self.level[i] * h * 0.92;
            pb.quad_to(x0, y0, (x0 + x1) / 2.0, (y0 + y1) / 2.0);
            x0 = x1;
            y0 = y1;
        }
        pb.line_to(w, y0);
        pb.line_to(w, h);
        pb.close();
        let Some(path) = pb.finish() else { return };
        let grad = LinearGradient::new(Point::from_xy(0.0, h), Point::from_xy(0.0, 0.0), vec![stop(0.0, d.cfg.ca, 0.35), stop(1.0, d.cfg.cb, 0.35)], SpreadMode::Pad, Transform::identity());
        if let Some(g) = grad {
            let paint = Paint { shader: g, anti_alias: true, ..Default::default() };
            d.c.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        }
        let col = if d.cfg.rainbow { d.rainbow(0.5) } else { d.cfg.cb };
        d.stroke_path(&path, col, 1.0, 2.5 * d.dpr, false);
    }

    fn scope(&mut self, d: &mut Draw) {
        let (w, h) = (d.w, d.h);
        for (k, col, a) in [(1.0, d.cfg.ca, 1.0), (0.6, d.cfg.cb, 0.5)] {
            let mut pb = PathBuilder::new();
            for i in 0..256 {
                let x = i as f32 / 255.0 * w;
                let y = h / 2.0 + self.wave[i] * h * 0.42 * k;
                if i == 0 {
                    pb.move_to(x, y);
                } else {
                    pb.line_to(x, y);
                }
            }
            let col = if d.cfg.rainbow { d.rainbow(k) } else { col };
            d.stroke(pb, col, a, 3.0 * d.dpr, false);
        }
    }

    fn rings(&mut self, d: &mut Draw, cx: f32, cy: f32, side: f32, bands: usize) {
        let base = side * d.cfg.inner;
        let groups = 6;
        for g in 0..groups {
            let (from, to) = (g * bands / groups, (g + 1) * bands / groups);
            let v = self.level[from..to.max(from + 1).min(bands)].iter().sum::<f32>() / (to - from).max(1) as f32;
            let r = base + (g + 1) as f32 * side * 0.045 + v * side * 0.08;
            let col = if d.cfg.rainbow { d.rainbow(g as f32 / groups as f32) } else if g % 2 == 1 { d.cfg.cb } else { d.cfg.ca };
            if let Some(p) = PathBuilder::from_circle(cx, cy, r) {
                d.stroke_path(&p, col, 0.25 + v * 0.75, (2.0 + v * 7.0) * d.dpr, false);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn particles(&mut self, d: &mut Draw, cx: f32, cy: f32, side: f32, bands: usize, dt: f32, live: bool) {
        let r0 = side * d.cfg.inner;
        let bass = self.bass();
        let mids = self.level[(bands as f32 * 0.45) as usize];
        let spawn = if live { (bass * bass * 26.0 + mids * 6.0) as usize } else { 0 };
        for _ in 0..spawn {
            if self.pn >= MAXP {
                break;
            }
            let a = self.rand() * TAU;
            let sp = (60.0 + self.rand() * 220.0 + bass * 420.0) * d.dpr;
            let i = self.pn;
            self.px[i] = cx + a.cos() * r0;
            self.py[i] = cy + a.sin() * r0;
            self.pvx[i] = a.cos() * sp;
            self.pvy[i] = a.sin() * sp;
            self.plife[i] = 1.0;
            self.phue[i] = self.rand();
            self.pr[i] = (1.0 + self.rand() * 2.5) * d.dpr;
            self.pn += 1;
        }
        const BUCKETS: usize = 4;
        let mut batch: Vec<PathBuilder> = (0..BUCKETS * 2).map(|_| PathBuilder::new()).collect();
        let drag = 1.0 - dt * 0.6;
        let grow = 1.0 + bass;
        let mut k = 0;
        for i in 0..self.pn {
            let x = self.px[i] + self.pvx[i] * dt;
            let y = self.py[i] + self.pvy[i] * dt;
            let life = self.plife[i] - dt * 0.55;
            if life <= 0.0 || x < -20.0 || y < -20.0 || x > d.w + 20.0 || y > d.h + 20.0 {
                continue;
            }
            self.px[k] = x;
            self.py[k] = y;
            self.pvx[k] = self.pvx[i] * drag;
            self.pvy[k] = self.pvy[i] * drag;
            self.plife[k] = life;
            self.phue[k] = self.phue[i];
            self.pr[k] = self.pr[i];
            let r = self.pr[k] * grow;
            if d.cfg.rainbow {
                if let Some(p) = PathBuilder::from_circle(x, y, r) {
                    d.fill_path(&p, d.rainbow(self.phue[k]), life);
                }
            } else {
                let bi = ((life * BUCKETS as f32) as usize).min(BUCKETS - 1) * 2 + usize::from(self.phue[k] > 0.5);
                batch[bi].push_circle(x, y, r);
            }
            k += 1;
        }
        self.pn = k;
        if !d.cfg.rainbow {
            for (b, pb) in batch.into_iter().enumerate() {
                if let Some(p) = pb.finish() {
                    d.fill_path(&p, if b % 2 == 1 { d.cfg.cb } else { d.cfg.ca }, ((b / 2) as f32 + 0.5) / BUCKETS as f32);
                }
            }
        }
        if let Some(p) = PathBuilder::from_circle(cx, cy, r0 * (1.0 + bass * 0.08)) {
            d.stroke_path(&p, d.cfg.ca, 0.3 + bass * 0.7, (2.0 + bass * 6.0) * d.dpr, false);
        }
    }

    fn trails(&mut self, d: &mut Draw, side: f32, bands: usize, dt: f32) {
        let (cx, cy) = (d.w / 2.0, d.h / 2.0);
        let bass = self.bass();
        let mids = self.level[(bands as f32 * 0.45) as usize];
        let r = side * (0.16 + bass * 0.06);
        let mut pb = PathBuilder::new();
        for i in 0..=256 {
            let a = i as f32 / 256.0 * TAU + self.spin;
            let rr = r + self.wave[i % 256] * side * 0.12;
            let (x, y) = (cx + a.cos() * rr, cy + a.sin() * rr);
            if i == 0 {
                pb.move_to(x, y);
            } else {
                pb.line_to(x, y);
            }
        }
        let col = if d.cfg.rainbow { d.rainbow(0.2) } else { d.cfg.ca };
        d.stroke(pb, col, 1.0, (2.0 + bass * 3.0) * d.dpr, false);
        self.spin += dt * (0.3 + mids);
        let n = bands;
        let width = (1.5 * d.dpr).max(TAU * r * 1.6 / n as f32 * 0.4);
        let mut p = PathBuilder::new();
        for i in 0..n {
            let a = i as f32 / n as f32 * TAU - self.spin * 0.5;
            let r1 = r * 1.6;
            let r2 = r1 + self.level[i] * side * 0.22;
            p.move_to(cx + a.cos() * r1, cy + a.sin() * r1);
            p.line_to(cx + a.cos() * r2, cy + a.sin() * r2);
        }
        let col = if d.cfg.rainbow { d.rainbow(0.7) } else { d.cfg.cb };
        d.stroke(p, col, 1.0, width, true);
    }

    fn tunnel(&mut self, d: &mut Draw, side: f32, bands: usize, dt: f32, now: f32) {
        let bass = self.bass();
        let mids = self.level[(bands as f32 * 0.45) as usize];
        let cx = d.w / 2.0 + (now * 1000.0 / 2300.0).sin() * d.w * 0.04;
        let cy = d.h / 2.0 + (now * 1000.0 / 3100.0).cos() * d.h * 0.04;
        self.travel += dt * (0.35 + bass * 2.2);
        self.spin += dt * (0.15 + mids * 0.6);
        const RINGS: usize = 22;
        const SIDES: usize = 6;
        let diag = (d.w * d.w + d.h * d.h).sqrt();
        for k in (0..RINGS).rev() {
            let dd = (k as f32 + 1.0 - self.travel.fract()) / RINGS as f32;
            let r = side * 0.035 / dd.max(0.03);
            if r > diag {
                continue;
            }
            let id = self.travel.floor() as i64 - k as i64;
            let col = if d.cfg.rainbow { d.rainbow((id as f32 * 0.07).rem_euclid(1.0)) } else if id.rem_euclid(2) == 1 { d.cfg.cb } else { d.cfg.ca };
            let mut pb = PathBuilder::new();
            for j in 0..=SIDES {
                let a = j as f32 / SIDES as f32 * TAU + self.spin + k as f32 * 0.12;
                let lv = self.level[(((j % SIDES) as f32 / SIDES as f32) * bands as f32 * 0.7) as usize];
                let rr = r * (1.0 + lv * 0.35);
                let (x, y) = (cx + a.cos() * rr, cy + a.sin() * rr);
                if j == 0 {
                    pb.move_to(x, y);
                } else {
                    pb.line_to(x, y);
                }
            }
            let width = ((1.5 + bass * 4.0) * d.dpr * (1.0 / dd.max(0.15)) * 0.25).max(1.0);
            d.stroke(pb, col, ((1.0 - dd) * 1.6).min(1.0), width, false);
        }
    }

    fn stars(&mut self, d: &mut Draw, side: f32, dt: f32, live: bool) {
        let (cx, cy) = (d.w / 2.0, d.h / 2.0);
        let bass = self.bass();
        let speed = 0.12 + bass * 1.8 + if live { 0.05 } else { 0.0 };
        let f = side * 0.5;
        let mut paths = [PathBuilder::new(), PathBuilder::new()];
        for i in 0..NSTARS {
            let z0 = self.sz[i];
            let z = z0 - dt * speed;
            if z <= 0.02 {
                self.sx[i] = self.rand() * 2.0 - 1.0;
                self.sy[i] = self.rand() * 2.0 - 1.0;
                self.sz[i] = 1.0;
                continue;
            }
            self.sz[i] = z;
            let (x1, y1) = (cx + self.sx[i] / z * f, cy + self.sy[i] / z * f);
            if x1 < 0.0 || y1 < 0.0 || x1 > d.w || y1 > d.h {
                self.sz[i] = 1.0;
                self.sx[i] = self.rand() * 2.0 - 1.0;
                self.sy[i] = self.rand() * 2.0 - 1.0;
                continue;
            }
            let (x0, y0) = (cx + self.sx[i] / z0 * f, cy + self.sy[i] / z0 * f);
            let p = &mut paths[i % 2];
            p.move_to(x0, y0);
            p.line_to(x1 + 0.01, y1);
        }
        let w = (1.2 + bass * 1.5) * d.dpr;
        let [a, b] = paths;
        let ca = if d.cfg.rainbow { d.rainbow(0.1) } else { d.cfg.ca };
        let cb = if d.cfg.rainbow { d.rainbow(0.6) } else { d.cfg.cb };
        d.stroke(a, ca, 1.0, w, true);
        d.stroke(b, cb, 1.0, w, true);
        let r = side * (0.08 + bass * 0.2);
        if let Some(g) = RadialGradient::new(Point::from_xy(cx, cy), Point::from_xy(cx, cy), r.max(1.0), vec![stop(0.0, d.cfg.ca, 0.15 + bass * 0.5), stop(1.0, d.cfg.ca, 0.0)], SpreadMode::Pad, Transform::identity()) {
            let paint = Paint { shader: g, anti_alias: false, ..Default::default() };
            if let Some(rect) = Rect::from_xywh(cx - r, cy - r, r * 2.0, r * 2.0) {
                d.c.fill_rect(rect, &paint, Transform::identity(), None);
            }
        }
    }

    fn kaleido(&mut self, d: &mut Draw, side: f32, bands: usize, dt: f32) {
        let (cx, cy) = (d.w / 2.0, d.h / 2.0);
        const SEG: usize = 8;
        let half = PI / SEG as f32;
        let mids = self.level[(bands as f32 * 0.45) as usize];
        let bass = self.bass();
        self.spin += dt * (0.12 + mids * 0.5);
        let n = (bands as f32 * 0.7) as usize;
        let mut petal = PathBuilder::new();
        let mut dots = PathBuilder::new();
        for i in 0..n {
            let r = side * (0.04 + i as f32 / n as f32 * 0.5);
            let a = (self.level[i] * half * 1.4).min(half * 0.95);
            let (x, y) = (a.cos() * r, a.sin() * r);
            if i == 0 {
                petal.move_to(x, y);
            } else {
                petal.line_to(x, y);
            }
            if self.level[i] > 0.55 {
                dots.push_circle(x, y, (1.5 + self.level[i] * 4.0) * d.dpr);
            }
        }
        let (Some(petal), dots) = (petal.finish(), dots.finish()) else { return };
        let stroke = Stroke { width: (1.5 + bass * 3.0) * d.dpr, line_join: LineJoin::Round, ..Default::default() };
        for g in 0..SEG {
            for m in [1.0f32, -1.0] {
                let tr = Transform::from_translate(cx, cy).pre_rotate((self.spin + g as f32 / SEG as f32 * TAU).to_degrees()).pre_scale(1.0, m);
                let sc = if d.cfg.rainbow { d.rainbow((g as f32 / SEG as f32 + self.hue_t / 360.0) % 1.0) } else if m > 0.0 { d.cfg.ca } else { d.cfg.cb };
                let fc = if d.cfg.rainbow { d.rainbow((g as f32 / SEG as f32 + 0.5 + self.hue_t / 360.0) % 1.0) } else if m > 0.0 { d.cfg.cb } else { d.cfg.ca };
                d.c.stroke_path(&petal, &solid(sc, d.cfg.opacity), &stroke, tr, None);
                if let Some(dots) = &dots {
                    d.c.fill_path(dots, &solid(fc, d.cfg.opacity), FillRule::Winding, tr, None);
                }
            }
        }
    }

    fn warp(&mut self, d: &mut Draw, side: f32, bands: usize, dt: f32, now: f32) {
        let (cx, cy) = (d.w / 2.0, d.h / 2.0);
        let mids = self.level[(bands as f32 * 0.45) as usize];
        let bass = self.bass();
        self.spin += dt * (0.4 + mids * 1.5);
        let lobes = 3.0 + (((now * 0.13).sin() + 1.0) * 2.0).round();
        let r0 = side * (0.12 + bass * 0.12);
        for (k, off) in [(0.0f32, 0.0f32), (1.0, 0.5)] {
            let mut pb = PathBuilder::new();
            for i in 0..=256 {
                let a = i as f32 / 256.0 * TAU;
                let rr = r0 * (1.0 + 0.45 * (a * lobes + self.spin * if k > 0.0 { -1.3 } else { 1.0 }).sin()) + self.wave[i % 256] * side * 0.16;
                let (x, y) = (cx + (a + self.spin * 0.3).cos() * rr, cy + (a + self.spin * 0.3).sin() * rr);
                if i == 0 {
                    pb.move_to(x, y);
                } else {
                    pb.line_to(x, y);
                }
            }
            let col = if d.cfg.rainbow || d.cfg.ca == d.cfg.cb {
                hsl(((self.hue_t * 2.0 + off * 360.0 + bass * 90.0) % 360.0) / 360.0, 0.9, (55.0 + bass * 20.0) / 100.0)
            } else if k > 0.0 {
                d.cfg.cb
            } else {
                d.cfg.ca
            };
            d.stroke(pb, col, 1.0, (1.5 + bass * 4.0) * d.dpr, false);
        }
    }

    fn vortex(&mut self, d: &mut Draw, side: f32, bands: usize, dt: f32) {
        let (cx, cy) = (d.w / 2.0, d.h / 2.0);
        let bass = self.bass();
        self.spin += dt * (0.6 + bass * 2.0);
        let n = (bands as f32 * 0.6) as usize;
        for i in 0..n {
            let lv = self.level[i];
            if lv < 0.08 {
                continue;
            }
            let a = i as f32 / n as f32 * TAU + self.spin;
            let r1 = side * 0.04;
            let r2 = r1 + lv * side * 0.38;
            let col = if d.cfg.rainbow { d.rainbow(i as f32 / n as f32) } else { hsl((((i as f32 / n as f32) * 200.0 + self.hue_t * 3.0) % 360.0) / 360.0, 0.85, 0.6) };
            let mut pb = PathBuilder::new();
            pb.move_to(cx + a.cos() * r1, cy + a.sin() * r1);
            pb.line_to(cx + (a + lv * 0.6).cos() * r2, cy + (a + lv * 0.6).sin() * r2);
            d.stroke(pb, col, 1.0, (1.0 + lv * 4.0) * d.dpr, true);
        }
    }

    fn aurora(&mut self, d: &mut Draw, bands: usize, now: f32) {
        const RIB: usize = 5;
        let (w, h) = (d.w, d.h);
        for r in 0..RIB {
            let from = (r as f32 / RIB as f32 * bands as f32 * 0.8) as usize;
            let to = (((r + 1) as f32 / RIB as f32) * bands as f32 * 0.8) as usize;
            let gl = self.level[from..to.max(from + 1).min(bands)].iter().sum::<f32>() / (to - from).max(1) as f32;
            let base = h * (0.3 + r as f32 * 0.08);
            let amp = h * (0.04 + gl * 0.12);
            let tall = h * (0.12 + gl * 0.35);
            let col = if d.cfg.rainbow { d.rainbow(r as f32 / RIB as f32) } else if r % 2 == 1 { d.cfg.cb } else { d.cfg.ca };
            let step = (w / 90.0).round().max(6.0);
            let mut ys = Vec::new();
            let mut top = PathBuilder::new();
            let mut x = 0.0;
            while x <= w + step {
                let y = base + (x / w * 5.5 + now * (0.35 + r as f32 * 0.11) + r as f32 * 1.7).sin() * amp + (x / w * 13.0 - now * (0.6 + r as f32 * 0.07)).sin() * amp * 0.35;
                if ys.is_empty() {
                    top.move_to(x, y);
                } else {
                    top.line_to(x, y);
                }
                ys.push(y);
                x += step;
            }
            let mut sheet = PathBuilder::new();
            for (k, y) in ys.iter().enumerate() {
                if k == 0 {
                    sheet.move_to(0.0, *y);
                } else {
                    sheet.line_to(k as f32 * step, *y);
                }
            }
            for k in (0..ys.len()).rev() {
                sheet.line_to(k as f32 * step, ys[k] + tall);
            }
            sheet.close();
            if let (Some(sheet), Some(g)) = (
                sheet.finish(),
                LinearGradient::new(Point::from_xy(0.0, base - amp), Point::from_xy(0.0, base + tall + amp), vec![stop(0.0, col, 0.12 + gl * 0.45), stop(1.0, col, 0.0)], SpreadMode::Pad, Transform::identity()),
            ) {
                let paint = Paint { shader: g, anti_alias: true, blend_mode: BlendMode::Plus, ..Default::default() };
                d.c.fill_path(&sheet, &paint, FillRule::Winding, Transform::identity(), None);
            }
            if let Some(top) = top.finish() {
                let mut paint = solid(col, 0.35 + gl * 0.65);
                paint.blend_mode = BlendMode::Plus;
                let stroke = Stroke { width: (1.0 + gl * 2.5) * d.dpr, line_join: LineJoin::Round, ..Default::default() };
                d.c.stroke_path(&top, &paint, &stroke, Transform::identity(), None);
            }
        }
    }

    fn ridges(&mut self, d: &mut Draw, bands: usize, dt: f32) {
        self.ridge_t += dt;
        if self.ridge_t > 0.06 {
            self.ridge_t = 0.0;
            self.ridge_at = (self.ridge_at + 1) % RROWS;
            for i in 0..RPTS {
                let f = (i as f32 / (RPTS - 1) as f32 - 0.5).abs() * 2.0;
                let lv = self.level[((f * bands as f32 * 0.75) as usize).min(bands - 1)];
                let win = (1.0 - f * 1.15).max(0.0).powf(1.6);
                let jitter = 0.85 + self.rand() * 0.3;
                self.ridge[self.ridge_at * RPTS + i] = lv * win * jitter;
            }
        }
        let (x0, x1, top, bottom) = (d.w * 0.2, d.w * 0.8, d.h * 0.16, d.h * 0.86);
        let gap = (bottom - top) / RROWS as f32;
        let amp = gap * 7.0;
        for k in 0..RROWS {
            let row = (self.ridge_at + 1 + k) % RROWS;
            let y = top + k as f32 * gap;
            let mut line = PathBuilder::new();
            let mut fill = PathBuilder::new();
            for i in 0..RPTS {
                let x = x0 + i as f32 / (RPTS - 1) as f32 * (x1 - x0);
                let v = y - self.ridge[row * RPTS + i] * amp;
                if i == 0 {
                    line.move_to(x, v);
                    fill.move_to(x, v);
                } else {
                    line.line_to(x, v);
                    fill.line_to(x, v);
                }
            }
            fill.line_to(x1, y + gap);
            fill.line_to(x0, y + gap);
            fill.close();
            if let Some(f) = fill.finish() {
                d.c.fill_path(&f, &solid(d.cfg.bg, 1.0), FillRule::Winding, Transform::identity(), None);
            }
            let col = if d.cfg.rainbow { d.rainbow(k as f32 / RROWS as f32) } else if k == RROWS - 1 { d.cfg.cb } else { d.cfg.ca };
            d.stroke(line, col, 0.35 + k as f32 / RROWS as f32 * 0.65, 1.6 * d.dpr, false);
        }
    }

    fn synthwave(&mut self, d: &mut Draw, side: f32, bands: usize, dt: f32) {
        let (w, h) = (d.w, d.h);
        let hz = h * 0.58;
        let bass = self.bass();
        self.travel += dt * (0.5 + bass * 3.0);
        let sun_r = side * (0.2 + bass * 0.025);
        let (sx0, sy0) = (w / 2.0, hz - sun_r * 0.35);
        // The sun, above the horizon only, with slits scrolling down its lower half.
        let (cw, ch) = (d.c.width(), d.c.height());
        let hz_px = hz as u32;
        if self.layer.as_ref().is_none_or(|(p, _, k)| p.width() != cw || p.height() != ch || *k != hz_px) {
            let mut mask = Mask::new(cw, ch).unwrap();
            if let Some(r) = Rect::from_xywh(0.0, 0.0, w, hz) {
                mask.fill_path(&PathBuilder::from_rect(r), FillRule::Winding, false, Transform::identity());
            }
            self.layer = Some((Pixmap::new(cw, ch).unwrap(), mask, hz_px));
        }
        let (mut sun, mask, _) = self.layer.take().unwrap();
        sun.fill(Color::TRANSPARENT);
        let c1 = if d.cfg.rainbow { d.rainbow(0.12) } else { d.cfg.cb };
        let c2 = if d.cfg.rainbow { d.rainbow(0.85) } else { d.cfg.ca };
        if let (Some(g), Some(circle)) = (
            LinearGradient::new(Point::from_xy(0.0, sy0 - sun_r), Point::from_xy(0.0, sy0 + sun_r), vec![stop(0.0, c1, 1.0), stop(1.0, c2, 1.0)], SpreadMode::Pad, Transform::identity()),
            PathBuilder::from_circle(sx0, sy0, sun_r),
        ) {
            let paint = Paint { shader: g, anti_alias: true, ..Default::default() };
            sun.fill_path(&circle, &paint, FillRule::Winding, Transform::identity(), None);
        }
        let mut cut = solid([0.0; 3], 1.0);
        cut.blend_mode = BlendMode::DestinationOut;
        for k in 0..7 {
            let f = (k as f32 + (self.travel * 0.3).fract()) / 7.0;
            let y = sy0 + f * sun_r;
            if let Some(r) = Rect::from_xywh(sx0 - sun_r, y, sun_r * 2.0, (f * sun_r * 0.09).max(1.0)) {
                sun.fill_rect(r, &cut, Transform::identity(), None);
            }
        }
        // Mountains: the spectrum mirrored about the middle.
        let mut m = PathBuilder::new();
        const NM: usize = 48;
        m.move_to(0.0, hz);
        for i in 0..=NM {
            let f = (i as f32 / NM as f32 - 0.5).abs() * 2.0;
            let lv = self.level[(((1.0 - f) * bands as f32 * 0.6) as usize).min(bands - 1)];
            m.line_to(i as f32 / NM as f32 * w, hz - (0.02 + lv * 0.22 * (0.4 + f)) * h);
        }
        m.line_to(w, hz);
        m.close();
        let m = m.finish();
        if let Some(m) = &m {
            sun.fill_path(m, &solid(d.cfg.bg, 1.0), FillRule::Winding, Transform::identity(), None);
            let col = if d.cfg.rainbow { d.rainbow(0.6) } else { d.cfg.ca };
            let stroke = Stroke { width: 1.5 * d.dpr, line_join: LineJoin::Round, ..Default::default() };
            sun.stroke_path(m, &solid(col, 1.0), &stroke, Transform::identity(), None);
        }
        d.c.draw_pixmap(0, 0, sun.as_ref(), &PixmapPaint { opacity: d.cfg.opacity, ..Default::default() }, Transform::identity(), Some(&mask));
        self.layer = Some((sun, mask, hz_px));
        // The grid.
        let mut grid = PathBuilder::new();
        for k in 0..14 {
            let z = 1.0 + k as f32 - self.travel.fract();
            let y = hz + (h - hz) / z;
            grid.move_to(0.0, y);
            grid.line_to(w, y);
        }
        for i in -18i32..=18 {
            grid.move_to(w / 2.0 + i as f32 * w * 0.012, hz);
            grid.line_to(w / 2.0 + i as f32 * w * 0.16, h);
        }
        let col = if d.cfg.rainbow { d.rainbow(0.8) } else { d.cfg.cb };
        let a = 0.6 + bass * 0.4;
        if let (Some(grid), Some(g)) = (grid.finish(), LinearGradient::new(Point::from_xy(0.0, hz), Point::from_xy(0.0, h), vec![stop(0.0, col, 0.0), stop(1.0, col, a)], SpreadMode::Pad, Transform::identity())) {
            let paint = Paint { shader: g, anti_alias: true, ..Default::default() };
            let stroke = Stroke { width: (1.0 + bass * 1.5) * d.dpr, ..Default::default() };
            d.c.stroke_path(&grid, &paint, &stroke, Transform::identity(), None);
        }
    }

    fn bars(&mut self, d: &mut Draw, bands: usize, mirror: bool) {
        let (w, h) = (d.w, d.h);
        let gap = (w / bands as f32 / 4.0).round().max(1.0);
        let bw = (w - gap * (bands - 1) as f32) / bands as f32;
        let rad = (bw / 2.0).min(3.0 * d.dpr);
        let show_peaks = !mirror && d.cfg.peaks;
        let mut body = PathBuilder::new();
        let mut caps = PathBuilder::new();
        for i in 0..bands {
            let x = i as f32 * (bw + gap);
            let mut p = PathBuilder::new();
            let target = if d.cfg.rainbow { &mut p } else { &mut body };
            if mirror {
                let hh = (self.level[i] * h * 0.5).max(d.dpr);
                if let Some(r) = Rect::from_xywh(x, h / 2.0 - hh, bw, hh * 2.0) {
                    target.push_rect(r);
                }
            } else {
                let hh = (self.level[i] * h).max(d.dpr);
                round_top_rect(target, x, h - hh, bw, hh, rad);
            }
            if d.cfg.rainbow {
                if let Some(p) = p.finish() {
                    d.fill_path(&p, d.rainbow(i as f32 / bands as f32), 1.0);
                }
            }
            if show_peaks {
                if let Some(r) = Rect::from_xywh(x, h - self.peak[i] * h - 2.0 * d.dpr, bw, (2.0 * d.dpr).max(1.0)) {
                    caps.push_rect(r);
                }
            }
        }
        if !d.cfg.rainbow {
            if let (Some(body), Some(g)) = (body.finish(), LinearGradient::new(Point::from_xy(0.0, h), Point::from_xy(0.0, 0.0), vec![stop(0.0, d.cfg.ca, d.cfg.opacity), stop(1.0, d.cfg.cb, d.cfg.opacity)], SpreadMode::Pad, Transform::identity())) {
                let paint = Paint { shader: g, anti_alias: true, ..Default::default() };
                d.c.fill_path(&body, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
        if let Some(caps) = caps.finish() {
            d.fill_path(&caps, if d.cfg.rainbow { d.rainbow(0.5) } else { d.cfg.cb }, 1.0);
        }
    }

    // ------------------------------------------------------------ small pictures

    /// A scrolling picture of the spectrum: time runs right to left, bass at the bottom.
    fn spectrogram(&mut self, cfg: &Cfg, bands: usize) -> SharedPixelBuffer<Rgba8Pixel> {
        if self.hist_bands != bands {
            self.hist_bands = bands;
            self.hist = vec![0; HIST * bands * 4];
            self.hist_at = 0;
        }
        let key = if cfg.rainbow { "rainbow".to_string() } else { format!("{:?}{:?}", cfg.ca, cfg.cb) };
        if key != self.lut_key {
            self.lut_key = key;
            self.lut = (0..256)
                .map(|i| {
                    let t = i as f32 / 255.0;
                    let (a, b) = (cfg.ca, cfg.cb);
                    let rgb = if cfg.rainbow {
                        hsl((1.0 - t) * 260.0 / 360.0, 0.85, t * 0.6)
                    } else if t < 0.5 {
                        let u = t * 2.0;
                        [a[0] * u, a[1] * u, a[2] * u]
                    } else if t < 0.85 {
                        let u = (t - 0.5) / 0.35;
                        [a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u, a[2] + (b[2] - a[2]) * u]
                    } else {
                        let u = (t - 0.85) / 0.15;
                        [b[0] + (255.0 - b[0]) * u, b[1] + (255.0 - b[1]) * u, b[2] + (255.0 - b[2]) * u]
                    };
                    [rgb[0] as u8, rgb[1] as u8, rgb[2] as u8]
                })
                .collect();
        }
        // Write this frame's column.
        for i in 0..bands {
            let v = ((self.level[i].powf(1.35) * 255.0).round() as usize).min(255);
            let row = bands - 1 - i;
            let o = (row * HIST + self.hist_at) * 4;
            let c = self.lut[v];
            self.hist[o..o + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
        }
        self.hist_at = (self.hist_at + 1) % HIST;
        // Oldest on the left.
        let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(HIST as u32, bands as u32);
        let bytes = out.make_mut_bytes();
        let left = HIST - self.hist_at;
        for row in 0..bands {
            let src = &self.hist[row * HIST * 4..(row + 1) * HIST * 4];
            let dst = &mut bytes[row * HIST * 4..(row + 1) * HIST * 4];
            dst[..left * 4].copy_from_slice(&src[self.hist_at * 4..]);
            dst[left * 4..].copy_from_slice(&src[..self.hist_at * 4]);
        }
        out
    }

    /// The lava lamp: the wax as a small picture (Slint stretches it smooth), with the liquid
    /// and the bulb's glow drawn behind it by the surface.
    fn lava_frame(&mut self, cfg: &Cfg, inp: &Input, w: u32, h: u32, bands: usize, bass: f32) -> Frame {
        let big = w.max(h).max(1) as f32;
        let ls = (big / 2.5).clamp(140.0, 360.0).round() / big;
        let lw = ((w as f32 * ls).round() as usize).max(40);
        let lh = ((h as f32 * ls).round() as usize).max(40);
        let aspect = lh as f32 / lw as f32;
        if self.lava.aspect == 0.0 || (aspect / self.lava.aspect - 1.0).abs() > 0.12 {
            self.lava.reset(aspect);
        }
        self.lava.step(inp.dt.clamp(0.0, 0.1), 1.0 + bass * 1.5);
        let t = inp.now;
        let (edge, core) = match cfg.lamp {
            Some((wax, _)) => (wax, [wax[0] + (255.0 - wax[0]) * 0.3, wax[1] + (225.0 - wax[1]) * 0.3, wax[2] + (160.0 - wax[2]) * 0.3]),
            None => {
                if cfg.rainbow {
                    (hsl((t * 0.02) % 1.0, 0.85, 0.62), hsl((t * 0.02 + 0.15) % 1.0, 0.85, 0.62))
                } else {
                    (cfg.ca, cfg.cb)
                }
            }
        };
        let level = self.level.clone();
        let slice = move |key: u32| {
            let n = 7;
            let k = key as usize % n;
            let from = (k as f32 / n as f32 * bands as f32 * 0.8) as usize;
            let to = ((((k + 1) as f32 / n as f32) * bands as f32 * 0.8) as usize).max(from + 1).min(bands);
            level[from..to].iter().sum::<f32>() / (to - from).max(1) as f32
        };
        // The picture itself near full size (the outline is worked out per pixel, so it stays
        // sharp), within about a million pixels.
        let ko = (1.0e6 / (w as f32 * h as f32).max(1.0)).sqrt().min(1.0);
        let (ow, oh) = (((w as f32 * ko) as usize).max(lw), ((h as f32 * ko) as usize).max(lh));
        if self.lava_px.len() != ow * oh * 4 {
            self.lava_px = vec![0; ow * oh * 4];
        }
        self.lava.draw(&mut self.lava_px, ow, oh, lw, lh, edge, core, &slice);
        let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(ow as u32, oh as u32);
        out.make_mut_bytes().copy_from_slice(&self.lava_px);
        // The room is dark; a lamp's liquid is lit by the bulb at the bottom.
        let room = [6.0, 5.0, 8.0];
        let (top, mid, bottom) = match cfg.lamp {
            Some((_, liq)) => (mix(room, scale3(liq, 0.08), 0.9), mix(room, scale3(liq, 0.2), 0.9), mix(room, scale3(liq, 0.45), 0.9 + bass * 0.1)),
            None => (room, room, room),
        };
        Frame { main: Some(out), glow: None, lava: Some(LavaBg { top, mid, bottom, bulb: [edge[0], edge[1], edge[2], 0.12 + bass * 0.14] }), bass }
    }
}

fn scale3(c: Rgb, k: f32) -> Rgb {
    [c[0] * k, c[1] * k, c[2] * k]
}

/// `b` laid over `a` at opacity `t`.
fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn color(c: Rgb, a: f32) -> Color {
    Color::from_rgba8(c[0].clamp(0.0, 255.0) as u8, c[1].clamp(0.0, 255.0) as u8, c[2].clamp(0.0, 255.0) as u8, (a.clamp(0.0, 1.0) * 255.0) as u8)
}

fn stop(pos: f32, c: Rgb, a: f32) -> GradientStop {
    GradientStop::new(pos, color(c, a))
}

fn solid(c: Rgb, a: f32) -> Paint<'static> {
    Paint { shader: Shader::SolidColor(color(c, a)), anti_alias: true, ..Default::default() }
}

fn round_top_rect(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    let r = r.min(h).min(w / 2.0).max(0.0);
    pb.move_to(x, y + h);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h);
    pb.close();
}

struct Draw<'a> {
    c: &'a mut Pixmap,
    w: f32,
    h: f32,
    dpr: f32,
    cfg: &'a Cfg,
    hue_t: f32,
}

impl Draw<'_> {
    fn rainbow(&self, f: f32) -> Rgb {
        hsl(((f * 300.0 + self.hue_t) % 360.0) / 360.0, 0.85, 0.62)
    }
    fn stroke(&mut self, pb: PathBuilder, c: Rgb, a: f32, width: f32, round: bool) {
        if let Some(p) = pb.finish() {
            self.stroke_path(&p, c, a, width, round);
        }
    }
    fn stroke_path(&mut self, p: &tiny_skia::Path, c: Rgb, a: f32, width: f32, round: bool) {
        let stroke = Stroke { width, line_cap: if round { LineCap::Round } else { LineCap::Butt }, line_join: LineJoin::Round, ..Default::default() };
        self.c.stroke_path(p, &solid(c, a * self.cfg.opacity), &stroke, Transform::identity(), None);
    }
    fn fill_path(&mut self, p: &tiny_skia::Path, c: Rgb, a: f32) {
        self.c.fill_path(p, &solid(c, a * self.cfg.opacity), FillRule::Winding, Transform::identity(), None);
    }
}

/// Fade the top `frac` of a premultiplied picture to nothing.
fn fade_top(px: &mut [u8], w: usize, h: usize, frac: f32) {
    let edge = (h as f32 * frac).max(1.0);
    for y in 0..(edge as usize).min(h) {
        let k = y as f32 / edge;
        let k = (k * 256.0) as u32;
        for v in &mut px[y * w * 4..(y + 1) * w * 4] {
            *v = ((*v as u32 * k) >> 8) as u8;
        }
    }
}

/// A soft copy of the picture for the glow behind it: a fifth of the size, blurred a little.
fn glow_of(px: &[u8], w: usize, h: usize, fade: bool) -> SharedPixelBuffer<Rgba8Pixel> {
    const F: usize = 5;
    let (gw, gh) = ((w / F).max(1), (h / F).max(1));
    let mut acc = vec![0f32; gw * gh * 4];
    for gy in 0..gh {
        for gx in 0..gw {
            let mut s = [0u32; 4];
            for y in gy * F..((gy + 1) * F).min(h) {
                let row = &px[(y * w + gx * F) * 4..(y * w + ((gx + 1) * F).min(w)) * 4];
                for p in row.chunks_exact(4) {
                    s[0] += p[0] as u32;
                    s[1] += p[1] as u32;
                    s[2] += p[2] as u32;
                    s[3] += p[3] as u32;
                }
            }
            let o = (gy * gw + gx) * 4;
            for c in 0..4 {
                acc[o + c] = s[c] as f32 / (F * F) as f32;
            }
        }
    }
    // Spread it: a box blur twice (radius 2), across then down.
    let mut tmp = vec![0f32; acc.len()];
    for _ in 0..2 {
        box_blur4(&acc, &mut tmp, gw, gh, 2, true);
        box_blur4(&tmp, &mut acc, gw, gh, 2, false);
    }
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(gw as u32, gh as u32);
    let b = out.make_mut_bytes();
    for (i, v) in acc.iter().enumerate() {
        b[i] = (v * 1.6).min(255.0) as u8;
    }
    // Keep it premultiplied (colour never above alpha).
    for p in b.chunks_exact_mut(4) {
        p[0] = p[0].min(p[3]);
        p[1] = p[1].min(p[3]);
        p[2] = p[2].min(p[3]);
    }
    if fade {
        fade_top(b, gw, gh, 0.45);
    }
    out
}

fn box_blur4(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize, across: bool) {
    let inv = 1.0 / (2 * r + 1) as f32;
    let (n, lines) = if across { (w, h) } else { (h, w) };
    let at = |line: usize, i: usize| if across { (line * w + i) * 4 } else { (i * w + line) * 4 };
    for line in 0..lines {
        for c in 0..4 {
            let mut s = 0.0;
            for k in 0..=2 * r {
                s += src[at(line, (k as isize - r as isize).clamp(0, n as isize - 1) as usize) + c];
            }
            for i in 0..n {
                dst[at(line, i) + c] = s * inv;
                let add = (i + r + 1).min(n - 1);
                let sub = (i as isize - r as isize).max(0) as usize;
                s += src[at(line, add) + c] - src[at(line, sub) + c];
            }
        }
    }
}
