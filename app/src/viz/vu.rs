//! A pair of vintage VU meters (left and right): a printed scale lit by lamps at the bottom of
//! the case, and a sprung needle that overshoots a little and knocks against its end stops.
//!
//! The case, the scale and the lighting don't move, so they're drawn once and kept; a frame is
//! a copy of that plus two needles. With the needles at rest nothing is drawn at all.

use slint::{Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::{
    FillRule, LineCap, LineJoin, LinearGradient, Mask, Paint, Path, PathBuilder, Pixmap, Point, Rect, SpreadMode, Stroke, Transform,
};

use super::{mix, scale3, solid, stop, Rgb};

/// Gauge faces: (id, name, paper, ink, red zone).
pub const FACES: [(&str, &str, &str, &str, &str); 7] = [
    ("cream", "Cream", "#f5e7c6", "#1d1611", "#c0261c"),
    ("white", "White", "#f4f4ee", "#16181a", "#c8201c"),
    ("silver", "Silver", "#c4c8cb", "#17191c", "#b8221b"),
    ("amber", "Amber", "#eda544", "#2a1604", "#9c1a0c"),
    ("green", "Green", "#a9d49a", "#10240f", "#a82a18"),
    ("blue", "Blue", "#2f86d0", "#eef7ff", "#ff7a66"),
    ("black", "Black", "#1b1c1f", "#f4eedd", "#ff5a3c"),
];
/// Lamp colours ("" follows the visualiser's colours).
pub const LIGHTS: [(&str, &str); 6] = [("#ffb45e", "Warm bulb"), ("#ff8a2a", "Amber"), ("#fff3e0", "White"), ("#58b4ff", "Blue"), ("#6fe08a", "Green"), ("#ff4a3a", "Red")];
/// Needle colours ("" suits the face).
pub const NEEDLES: [(&str, &str); 4] = [("#14110f", "Black"), ("#d8281c", "Red"), ("#ff8a1f", "Orange"), ("#f6f2e8", "White")];

/// How the meters look and move.
#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    pub paper: Rgb,
    pub ink: Rgb,
    pub red: Rgb,
    pub light: Rgb,
    /// Lamp brightness (0.3 to 1.6).
    pub bright: f32,
    pub needle: Rgb,
    /// 0 slim, 1 tapered, 2 spear.
    pub shape: u8,
    /// 0 (dead still) to 1 (very springy).
    pub bounce: f32,
    /// The little red lamp that flashes on peaks.
    pub peak_lamp: bool,
}

/// What a needle position (0 = rest, 1 = +3 VU) is as an angle from upright.
const SWEEP: f32 = 47.0;
/// 0 VU as a needle position. The scale is linear in voltage, as on the real thing.
const ZERO: f32 = 0.708;
/// The level that reads 0 VU at normal sensitivity (dBFS): about where finished records sit.
const REF_DB: f32 = -14.0;

#[derive(Clone, Copy, Default)]
struct Needle {
    pos: f32,
    vel: f32,
    /// The peak lamp's glow (0 to 1).
    lamp: f32,
}

impl Needle {
    /// Move towards `target` for `dt` seconds. Returns whether it's still moving.
    fn step(&mut self, target: f32, peak: bool, dt: f32, bounce: f32) -> bool {
        // A real VU movement takes 0.3 s to get there; less damping makes it bounce.
        let w = 15.0;
        let zeta = 0.95 - 0.68 * bounce.clamp(0.0, 1.0);
        let n = (dt * 480.0).ceil().max(1.0) as usize;
        let h = dt / n as f32;
        for _ in 0..n {
            self.vel += (w * w * (target - self.pos) - 2.0 * zeta * w * self.vel) * h;
            self.pos += self.vel * h;
            // The end stops.
            if self.pos < 0.0 {
                self.pos = 0.0;
                self.vel = -self.vel * 0.35;
            } else if self.pos > 1.07 {
                self.pos = 1.07;
                self.vel = -self.vel * 0.35;
            }
        }
        self.lamp = if peak { 1.0 } else { self.lamp * (-dt * 7.0).exp() };
        if self.lamp < 0.01 {
            self.lamp = 0.0;
        }
        if (target - self.pos).abs() < 0.0008 && self.vel.abs() < 0.004 {
            self.pos = target;
            self.vel = 0.0;
        }
        self.vel != 0.0 || self.lamp > 0.0
    }
}

/// One meter's place: the window the scale shows through.
#[derive(Clone, Copy)]
struct Meter {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Meter {
    fn pivot(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h * 1.08)
    }
    fn radius(&self) -> f32 {
        self.h * 0.79
    }
}

#[derive(PartialEq)]
struct Key {
    w: u32,
    h: u32,
    look: Look,
}

#[derive(Default)]
pub struct Vu {
    needles: [Needle; 2],
    key: Option<Key>,
    base: Option<Pixmap>,
    /// The two windows, to keep the needles inside them.
    mask: Option<Mask>,
    meters: Vec<Meter>,
}

impl Vu {
    /// Draw again even if nothing moved (another style was showing).
    pub fn invalidate(&mut self) {
        self.key = None;
    }

    /// `levels`: each channel's (mean of |sample|, peak). None: nothing has changed.
    pub fn frame(&mut self, look: &Look, levels: [(f32, f32); 2], sensitivity: f32, dt: f32, w: u32, h: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
        let gain = sensitivity / 10f32.powf(REF_DB / 20.0);
        let mut moving = false;
        for (n, (mean, peak)) in self.needles.iter_mut().zip(levels) {
            // Meters average the rectified signal and are marked for a sine wave (x 1.11).
            let target = (mean * 1.11 * gain * ZERO).min(1.3);
            let target = if target < 0.002 { 0.0 } else { target };
            moving |= n.step(target, look.peak_lamp && peak * gain > 4.2, dt, look.bounce);
        }
        let key = Key { w, h, look: *look };
        if self.key.as_ref() != Some(&key) {
            self.build(look, w, h)?;
            self.key = Some(key);
        } else if !moving {
            return None;
        }
        let mut c = self.base.clone()?;
        for (m, n) in self.meters.iter().zip(&self.needles) {
            draw_needle(&mut c, self.mask.as_ref(), m, look, n.pos);
            draw_skirt(&mut c, self.mask.as_ref(), m, look);
            if look.peak_lamp {
                draw_peak_lamp(&mut c, m, n.lamp);
            }
        }
        let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
        out.make_mut_bytes().copy_from_slice(c.data());
        Some(out)
    }

    /// Everything that stays still.
    fn build(&mut self, look: &Look, w: u32, h: u32) -> Option<()> {
        let (fw, fh) = (w as f32, h as f32);
        const ASPECT: f32 = 1.55;
        // Side by side, or one above the other in a tall window; a little above the middle, so
        // the song and the controls have the bottom to themselves.
        let wide = fw > fh * 1.05;
        let (mw, gap) = if wide {
            let gap = fw * 0.05;
            (((fw * 0.88 - gap) / 2.0).min(fh * 0.6 * ASPECT), gap)
        } else {
            let gap = fh * 0.05;
            ((fw * 0.84).min((fh * 0.74 - gap) / 2.0 * ASPECT), gap)
        };
        let mh = mw / ASPECT;
        self.meters = (0..2)
            .map(|i| {
                let k = i as f32 - 0.5;
                if wide {
                    Meter { x: fw / 2.0 + k * (mw + gap) - mw / 2.0, y: fh * 0.44 - mh / 2.0, w: mw, h: mh }
                } else {
                    Meter { x: (fw - mw) / 2.0, y: fh * 0.43 + k * (mh + gap) - mh / 2.0, w: mw, h: mh }
                }
            })
            .collect();

        let mut c = Pixmap::new(w, h)?;
        let mut windows = PathBuilder::new();
        for m in &self.meters {
            round_rect(&mut windows, m.x, m.y, m.w, m.h, m.h * 0.045);
        }
        let windows = windows.finish()?;
        let mut mask = Mask::new(w, h)?;
        mask.fill_path(&windows, FillRule::Winding, true, Transform::identity());

        // The case goes down first (the windows are painted over it).
        for m in &self.meters {
            draw_case(&mut c, m);
        }
        // The printed card, as it would look in daylight...
        for (i, m) in self.meters.iter().enumerate() {
            let mut pb = PathBuilder::new();
            round_rect(&mut pb, m.x, m.y, m.w, m.h, m.h * 0.045);
            c.fill_path(&pb.finish()?, &solid(look.paper, 1.0), FillRule::Winding, Transform::identity(), None);
            draw_scale(&mut c, Some(&mask), m, look, ["L", "R"][i]);
        }
        // ... then the lamps' light on it.
        let data = c.data_mut();
        for m in &self.meters {
            let (x0, x1) = (m.x.max(0.0) as usize, ((m.x + m.w).ceil() as usize).min(w as usize));
            let (y0, y1) = (m.y.max(0.0) as usize, ((m.y + m.h).ceil() as usize).min(h as usize));
            for y in y0..y1 {
                for x in x0..x1 {
                    let cover = mask.data()[y * w as usize + x] as f32 / 255.0;
                    if cover <= 0.0 {
                        continue;
                    }
                    let l = light_at(m, look, x as f32 + 0.5, y as f32 + 0.5);
                    let p = &mut data[(y * w as usize + x) * 4..][..4];
                    for k in 0..3 {
                        let lit = (p[k] as f32 * l[k]).min(p[3] as f32);
                        p[k] = (p[k] as f32 + (lit - p[k] as f32) * cover) as u8;
                    }
                }
            }
        }
        self.mask = Some(mask);
        self.base = Some(c);
        Some(())
    }
}

/// How much of each colour reaches a point on the card: two bulbs behind the bottom edge, a
/// little light bounced around the case, and the shade of the frame around the edges.
fn light_at(m: &Meter, look: &Look, x: f32, y: f32) -> Rgb {
    let mut l = 0.0;
    for side in [-0.27, 0.27] {
        let dx = (x - (m.x + m.w * (0.5 + side))) / m.h;
        let dy = (y - (m.y + m.h * 1.02)) / m.h;
        l += 0.72 / (1.0 + (dx * dx + dy * dy) * 3.6);
    }
    let edge = (x - m.x).min(m.x + m.w - x).min((y - m.y) * 0.8).max(0.0) / (m.h * 0.09);
    let edge = edge.min(1.0);
    let shade = 0.5 + 0.5 * edge * (2.0 - edge);
    let l = (0.05 + l) * shade * look.bright;
    // Bulbs wash out towards white, so a coloured lamp still shows the card's own colour.
    let lamp = mix(look.light, [255.0; 3], 0.22);
    // A soft shoulder instead of clipping near the bulbs.
    lamp.map(|c| {
        let v = c / 255.0 * l;
        if v > 0.8 { 0.8 + 0.25 * (1.0 - (-(v - 0.8) / 0.25).exp()) } else { v }
    })
}

fn draw_case(c: &mut Pixmap, m: &Meter) {
    let b = m.h * 0.055;
    let u = m.h * 0.006;
    let id = Transform::identity();
    let mut pb = PathBuilder::new();
    round_rect(&mut pb, m.x - b, m.y - b, m.w + 2.0 * b, m.h + 2.0 * b, m.h * 0.085);
    let Some(case) = pb.finish() else { return };
    // A soft shadow on the panel.
    for i in (1..=5).rev() {
        let s = Stroke { width: i as f32 * 4.0 * u, line_join: LineJoin::Round, ..Default::default() };
        c.stroke_path(&case, &solid([0.0; 3], 0.10), &s, Transform::from_translate(0.0, 2.0 * u), None);
    }
    let g = LinearGradient::new(
        Point::from_xy(0.0, m.y - b),
        Point::from_xy(0.0, m.y + m.h + b),
        vec![stop(0.0, [58.0, 56.0, 54.0], 1.0), stop(0.08, [34.0, 33.0, 32.0], 1.0), stop(1.0, [17.0, 16.0, 16.0], 1.0)],
        SpreadMode::Pad,
        id,
    );
    if let Some(shader) = g {
        c.fill_path(&case, &Paint { shader, anti_alias: true, ..Default::default() }, FillRule::Winding, id, None);
    }
    c.stroke_path(&case, &solid([96.0, 92.0, 87.0], 0.55), &Stroke { width: u.max(0.8), ..Default::default() }, id, None);
    // The dark lip around the window.
    let mut pb = PathBuilder::new();
    let r = 1.6 * u;
    round_rect(&mut pb, m.x - r, m.y - r, m.w + 2.0 * r, m.h + 2.0 * r, m.h * 0.05);
    if let Some(p) = pb.finish() {
        c.fill_path(&p, &solid([5.0, 5.0, 5.0], 1.0), FillRule::Winding, id, None);
    }
}

/// The needle position for a reading in VU.
fn at_vu(vu: f32) -> f32 {
    ZERO * 10f32.powf(vu / 20.0)
}

fn angle(pos: f32) -> f32 {
    (pos * 2.0 - 1.0) * SWEEP
}

/// The point `r` from the pivot at `deg` from upright.
fn polar(m: &Meter, deg: f32, r: f32) -> (f32, f32) {
    let (px, py) = m.pivot();
    let a = deg.to_radians();
    (px + a.sin() * r, py - a.cos() * r)
}

fn arc(m: &Meter, r: f32, from: f32, to: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let n = 48;
    for i in 0..=n {
        let (x, y) = polar(m, from + (to - from) * i as f32 / n as f32, r);
        if i == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    pb.finish()
}

fn draw_scale(c: &mut Pixmap, mask: Option<&Mask>, m: &Meter, look: &Look, channel: &str) {
    let id = Transform::identity();
    let r = m.radius();
    let h = m.h;
    let line = |width: f32| Stroke { width, line_cap: LineCap::Butt, line_join: LineJoin::Round, ..Default::default() };
    let zero = angle(ZERO);
    let end = angle(1.0);
    // The arc, thin up to 0 and a thick red band past it.
    if let Some(p) = arc(m, r, angle(at_vu(-20.0)), zero) {
        c.stroke_path(&p, &solid(look.ink, 1.0), &line(h * 0.007), id, mask);
    }
    if let Some(p) = arc(m, r + h * 0.0115, zero, end) {
        c.stroke_path(&p, &solid(look.red, 1.0), &line(h * 0.030), id, mask);
    }
    // Percent below it: 100 is 0 VU.
    if let Some(p) = arc(m, r - h * 0.045, angle(0.0), zero) {
        c.stroke_path(&p, &solid(look.ink, 0.85), &line(h * 0.004), id, mask);
    }
    let mut tick = |deg: f32, r0: f32, r1: f32, width: f32, col: Rgb| {
        let mut pb = PathBuilder::new();
        let (a, b) = (polar(m, deg, r0), polar(m, deg, r1));
        pb.move_to(a.0, a.1);
        pb.line_to(b.0, b.1);
        if let Some(p) = pb.finish() {
            c.stroke_path(&p, &solid(col, 1.0), &line(width), id, mask);
        }
    };
    // VU marks above the arc.
    let marks: [(f32, &str); 11] = [(-20.0, "20"), (-10.0, "10"), (-7.0, "7"), (-5.0, "5"), (-3.0, "3"), (-2.0, "2"), (-1.0, "1"), (0.0, "0"), (1.0, "1"), (2.0, "2"), (3.0, "3")];
    for (vu, _) in marks {
        tick(angle(at_vu(vu)), r - h * 0.0035, r + h * 0.055, h * 0.0085, if vu > 0.0 { look.red } else { look.ink });
    }
    for vu in [-15.0, -9.0, -8.0, -6.0, -4.0, -2.5, -1.5, -0.5, 0.5, 1.5, 2.5] {
        tick(angle(at_vu(vu)), r, r + h * 0.032, h * 0.0045, if vu > 0.0 { look.red } else { look.ink });
    }
    for i in 0..=10 {
        let len = if i % 2 == 0 { 0.026 } else { 0.015 };
        tick(angle(ZERO * i as f32 / 10.0), r - h * 0.045, r - h * (0.045 + len), h * 0.0045, look.ink);
    }
    for (vu, t) in marks {
        let col = if vu > 0.0 { look.red } else { look.ink };
        let size = if vu == 0.0 { 0.078 } else { 0.064 };
        text_on_arc(c, mask, m, t, angle(at_vu(vu)), r + h * 0.073, h * size, col);
    }
    for i in 0..=5 {
        let t = ["0", "20", "40", "60", "80", "100"][i];
        text_on_arc(c, mask, m, t, angle(ZERO * i as f32 / 5.0), r - h * 0.118, h * 0.034, look.ink);
    }
    // A minus and a plus at the ends of the scale, the name in the middle, the channel below.
    text_on_arc(c, mask, m, "-", angle(at_vu(-20.0)) - 6.5, r + h * 0.07, h * 0.085, look.ink);
    text_on_arc(c, mask, m, "+", angle(1.0) + 5.0, r + h * 0.07, h * 0.085, look.red);
    let cx = m.x + m.w / 2.0;
    text(c, mask, "VU", Transform::from_translate(cx, m.y + h * 0.66), h * 0.125, 0.10, look.ink);
    text(c, mask, channel, Transform::from_translate(m.x + m.w * 0.075, m.y + h * 0.82), h * 0.06, 0.12, look.ink);
    if look.peak_lamp {
        text(c, mask, "PEAK", Transform::from_translate(m.x + m.w * 0.915, m.y + h * 0.82), h * 0.034, 0.12, look.ink);
    }
}

fn draw_needle(c: &mut Pixmap, mask: Option<&Mask>, m: &Meter, look: &Look, pos: f32) {
    let h = m.h;
    let deg = angle(pos);
    let a = deg.to_radians();
    let (px, py) = m.pivot();
    // From under the cover at the bottom to just over the arc.
    let r0 = h * 0.12 / a.cos();
    let r1 = m.radius() + h * 0.045;
    // Drawn upright from the pivot, then turned.
    let shape = |r0: f32, r1: f32, grow: f32| -> Option<Path> {
        let mut pb = PathBuilder::new();
        let (base, tip) = match look.shape {
            1 => (h * 0.0135 + grow, h * 0.0018 + grow),
            _ => (h * 0.0042 + grow, h * 0.0032 + grow),
        };
        pb.move_to(-base, -r0);
        if look.shape == 2 {
            // A spear: a slim stem with a long leaf near the end.
            let (s0, s1) = (r1 - h * 0.20, r1 - h * 0.13);
            pb.line_to(-tip, -s0);
            pb.quad_to(-tip, -s0 - h * 0.03, -(h * 0.0135 + grow), -s1);
            pb.line_to(0.0, -r1);
            pb.line_to(h * 0.0135 + grow, -s1);
            pb.quad_to(tip, -s0 - h * 0.03, tip, -s0);
        } else {
            pb.line_to(-tip, -r1);
            pb.line_to(tip, -r1);
        }
        pb.line_to(base, -r0);
        pb.close();
        pb.finish()
    };
    // Its shadow on the card, thrown up and away from the bulbs.
    for (grow, alpha) in [(h * 0.006, 0.10), (h * 0.003, 0.12), (0.0, 0.14)] {
        if let Some(p) = shape(r0, r1, grow) {
            let t = Transform::from_translate(px + a.sin() * h * 0.018 + h * 0.004, py - h * 0.012).pre_rotate(deg);
            c.fill_path(&p, &solid([0.0; 3], alpha), FillRule::Winding, t, mask);
        }
    }
    // Lit like the card: bright near the bulbs, dimmer at the tip.
    let lit = |r: f32| {
        let (x, y) = polar(m, deg, r);
        let l = light_at(m, look, x, y.min(m.y + h));
        [0, 1, 2].map(|k| look.needle[k] * (l[k] * 1.05).min(1.0))
    };
    let mid = (r0 + r1) / 2.0;
    let g = LinearGradient::new(
        Point::from_xy(0.0, -r0),
        Point::from_xy(0.0, -r1),
        vec![stop(0.0, lit(r0), 1.0), stop(0.5, lit(mid), 1.0), stop(1.0, lit(r1), 1.0)],
        SpreadMode::Pad,
        Transform::identity(),
    );
    if let (Some(p), Some(shader)) = (shape(r0, r1, 0.0), g) {
        let t = Transform::from_translate(px, py).pre_rotate(deg);
        c.fill_path(&p, &Paint { shader, anti_alias: true, ..Default::default() }, FillRule::Winding, t, mask);
    }
}

/// The black cover over the movement, along the bottom of the window, with its screw.
fn draw_skirt(c: &mut Pixmap, mask: Option<&Mask>, m: &Meter, look: &Look) {
    let h = m.h;
    let id = Transform::identity();
    let cx = m.x + m.w / 2.0;
    let bottom = m.y + h + 2.0;
    let side = m.y + h * 0.945;
    let mut pb = PathBuilder::new();
    pb.move_to(m.x - 2.0, bottom);
    pb.line_to(m.x - 2.0, side);
    pb.line_to(cx - h * 0.30, side);
    pb.cubic_to(cx - h * 0.20, side, cx - h * 0.18, m.y + h * 0.86, cx, m.y + h * 0.86);
    pb.cubic_to(cx + h * 0.18, m.y + h * 0.86, cx + h * 0.20, side, cx + h * 0.30, side);
    pb.line_to(m.x + m.w + 2.0, side);
    pb.line_to(m.x + m.w + 2.0, bottom);
    pb.close();
    let Some(p) = pb.finish() else { return };
    c.fill_path(&p, &solid([16.0, 15.0, 15.0], 1.0), FillRule::Winding, id, mask);
    // The bulbs catch its top edge.
    let rim = scale3(look.light, (0.45 * look.bright).min(0.8));
    c.stroke_path(&p, &solid(rim, 0.6), &Stroke { width: h * 0.005, ..Default::default() }, id, mask);
    let (sy, sr) = (m.y + h * 0.935, h * 0.021);
    if let Some(s) = PathBuilder::from_circle(cx, sy, sr) {
        c.fill_path(&s, &solid([62.0, 59.0, 56.0], 1.0), FillRule::Winding, id, mask);
    }
    let mut pb = PathBuilder::new();
    pb.move_to(cx - sr * 0.72, sy + sr * 0.35);
    pb.line_to(cx + sr * 0.72, sy - sr * 0.35);
    if let Some(s) = pb.finish() {
        c.stroke_path(&s, &solid([14.0, 13.0, 13.0], 1.0), &Stroke { width: h * 0.0065, ..Default::default() }, id, mask);
    }
}

fn draw_peak_lamp(c: &mut Pixmap, m: &Meter, glow: f32) {
    let (x, y, r) = (m.x + m.w * 0.915, m.y + m.h * 0.75, m.h * 0.016);
    let id = Transform::identity();
    if glow > 0.0 {
        for (k, a) in [(3.4, 0.10), (2.5, 0.16), (1.7, 0.28)] {
            if let Some(p) = PathBuilder::from_circle(x, y, r * k) {
                c.fill_path(&p, &solid([255.0, 50.0, 30.0], a * glow), FillRule::Winding, id, None);
            }
        }
    }
    if let Some(p) = PathBuilder::from_circle(x, y, r * 1.25) {
        c.fill_path(&p, &solid([18.0, 14.0, 13.0], 1.0), FillRule::Winding, id, None);
    }
    if let Some(p) = PathBuilder::from_circle(x, y, r) {
        c.fill_path(&p, &solid(mix([74.0, 14.0, 11.0], [255.0, 92.0, 66.0], glow), 1.0), FillRule::Winding, id, None);
    }
}

fn round_rect(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    let r = r.min(w / 2.0).min(h / 2.0);
    // Control points for a quarter circle.
    let k = r * 0.4477;
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - k, y, x + w, y + k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - k, x + w - k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + k, y + h, x, y + h - k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + k, x + k, y, x + r, y);
    pb.close();
}

// ---------------------------------------------------------------- lettering

/// Text standing on the scale: its foot `r` from the pivot, upright along the radius.
#[allow(clippy::too_many_arguments)]
fn text_on_arc(c: &mut Pixmap, mask: Option<&Mask>, m: &Meter, s: &str, deg: f32, r: f32, size: f32, col: Rgb) {
    let (x, y) = polar(m, deg, r);
    text(c, mask, s, Transform::from_translate(x, y).pre_rotate(deg), size, 0.11, col);
}

/// Text centred on the origin of `at`, standing on it, `size` tall, in round-ended strokes
/// `weight` of the height thick (like the engraved lettering on old instruments).
fn text(c: &mut Pixmap, mask: Option<&Mask>, s: &str, at: Transform, size: f32, weight: f32, col: Rgb) {
    const GAP: f32 = 0.24;
    let total = s.chars().map(advance).sum::<f32>() + GAP * (s.chars().count() as f32 - 1.0).max(0.0);
    let mut pb = PathBuilder::new();
    let mut x = -total / 2.0;
    for ch in s.chars() {
        glyph(&mut pb, ch, x);
        x += advance(ch) + GAP;
    }
    let Some(p) = pb.finish() else { return };
    let stroke = Stroke { width: weight, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
    c.stroke_path(&p, &solid(col, 1.0), &stroke, at.pre_scale(size, size).pre_translate(0.0, -1.0), mask);
}

/// A character's width, for a height of 1.
fn advance(ch: char) -> f32 {
    match ch {
        '1' => 0.34,
        '-' | '+' => 0.5,
        'V' | 'U' | 'A' => 0.66,
        _ => 0.56,
    }
}

/// A character as strokes: 1 tall (0 at the top), its left edge at `x`.
fn glyph(pb: &mut PathBuilder, ch: char, x: f32) {
    match ch {
        '0' => {
            if let Some(r) = Rect::from_xywh(x, 0.0, 0.56, 1.0) {
                pb.push_oval(r);
            }
        }
        '1' => {
            pb.move_to(x + 0.04, 0.22);
            pb.line_to(x + 0.28, 0.0);
            pb.line_to(x + 0.28, 1.0);
        }
        '2' => {
            pb.move_to(x + 0.03, 0.26);
            pb.cubic_to(x + 0.05, -0.08, x + 0.53, -0.08, x + 0.53, 0.27);
            pb.cubic_to(x + 0.53, 0.5, x + 0.15, 0.68, x + 0.02, 1.0);
            pb.line_to(x + 0.55, 1.0);
        }
        '3' => {
            pb.move_to(x + 0.04, 0.14);
            pb.cubic_to(x + 0.18, -0.07, x + 0.5, -0.03, x + 0.5, 0.24);
            pb.cubic_to(x + 0.5, 0.42, x + 0.36, 0.47, x + 0.2, 0.47);
            pb.cubic_to(x + 0.4, 0.47, x + 0.55, 0.55, x + 0.55, 0.74);
            pb.cubic_to(x + 0.55, 1.05, x + 0.15, 1.08, x + 0.02, 0.84);
        }
        '4' => {
            pb.move_to(x + 0.42, 1.0);
            pb.line_to(x + 0.42, 0.0);
            pb.line_to(x, 0.7);
            pb.line_to(x + 0.56, 0.7);
        }
        '5' => {
            pb.move_to(x + 0.5, 0.0);
            pb.line_to(x + 0.1, 0.0);
            pb.line_to(x + 0.06, 0.45);
            pb.cubic_to(x + 0.2, 0.33, x + 0.55, 0.35, x + 0.55, 0.67);
            pb.cubic_to(x + 0.55, 1.05, x + 0.14, 1.08, x + 0.02, 0.85);
        }
        '6' => {
            pb.move_to(x + 0.46, 0.03);
            pb.cubic_to(x + 0.14, 0.12, x + 0.02, 0.45, x + 0.02, 0.68);
            pb.cubic_to(x + 0.02, 1.1, x + 0.55, 1.1, x + 0.55, 0.69);
            pb.cubic_to(x + 0.55, 0.32, x + 0.1, 0.32, x + 0.03, 0.62);
        }
        '7' => {
            pb.move_to(x + 0.02, 0.0);
            pb.line_to(x + 0.55, 0.0);
            pb.line_to(x + 0.2, 1.0);
        }
        '8' => {
            for (dx, y, w, h) in [(0.06, 0.0, 0.44, 0.46), (0.01, 0.46, 0.54, 0.54)] {
                if let Some(r) = Rect::from_xywh(x + dx, y, w, h) {
                    pb.push_oval(r);
                }
            }
        }
        '-' | '+' => {
            pb.move_to(x + 0.03, 0.5);
            pb.line_to(x + 0.47, 0.5);
            if ch == '+' {
                pb.move_to(x + 0.25, 0.28);
                pb.line_to(x + 0.25, 0.72);
            }
        }
        'V' => {
            pb.move_to(x, 0.0);
            pb.line_to(x + 0.33, 1.0);
            pb.line_to(x + 0.66, 0.0);
        }
        'U' => {
            pb.move_to(x + 0.04, 0.0);
            pb.line_to(x + 0.04, 0.66);
            pb.cubic_to(x + 0.04, 1.11, x + 0.62, 1.11, x + 0.62, 0.66);
            pb.line_to(x + 0.62, 0.0);
        }
        'L' => {
            pb.move_to(x + 0.04, 0.0);
            pb.line_to(x + 0.04, 1.0);
            pb.line_to(x + 0.5, 1.0);
        }
        'R' | 'P' => {
            pb.move_to(x + 0.04, 1.0);
            pb.line_to(x + 0.04, 0.0);
            pb.line_to(x + 0.28, 0.0);
            pb.cubic_to(x + 0.62, 0.0, x + 0.62, 0.52, x + 0.28, 0.52);
            pb.line_to(x + 0.04, 0.52);
            if ch == 'R' {
                pb.move_to(x + 0.28, 0.52);
                pb.line_to(x + 0.55, 1.0);
            }
        }
        'E' => {
            pb.move_to(x + 0.52, 0.0);
            pb.line_to(x + 0.04, 0.0);
            pb.line_to(x + 0.04, 1.0);
            pb.line_to(x + 0.52, 1.0);
            pb.move_to(x + 0.04, 0.48);
            pb.line_to(x + 0.44, 0.48);
        }
        'A' => {
            pb.move_to(x, 1.0);
            pb.line_to(x + 0.33, 0.0);
            pb.line_to(x + 0.66, 1.0);
            pb.move_to(x + 0.11, 0.66);
            pb.line_to(x + 0.55, 0.66);
        }
        'K' => {
            pb.move_to(x + 0.04, 0.0);
            pb.line_to(x + 0.04, 1.0);
            pb.move_to(x + 0.52, 0.0);
            pb.line_to(x + 0.04, 0.6);
            pb.move_to(x + 0.21, 0.4);
            pb.line_to(x + 0.55, 1.0);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needle_bounces_then_settles() {
        let mut n = Needle::default();
        let mut top = 0f32;
        for _ in 0..40 {
            n.step(ZERO, false, 1.0 / 60.0, 0.5);
            top = top.max(n.pos);
        }
        assert!(top > ZERO * 1.02 && top < 1.0, "overshoots a little: {top}");
        let mut moving = true;
        for _ in 0..240 {
            moving = n.step(ZERO, false, 1.0 / 60.0, 0.5);
        }
        assert!(!moving && n.pos == ZERO);
    }

    #[test]
    fn scale_is_marked_like_a_vu_meter() {
        assert!((at_vu(3.0) - 1.0).abs() < 0.001);
        assert!((at_vu(0.0) - ZERO).abs() < 1e-6);
    }
}
