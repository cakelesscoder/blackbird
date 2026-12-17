//! Software 3D for Blackbird's album shelf: record sleeves standing on a sweeping arc, drawn with
//! real perspective (texture-mapped quads), visible spines, simple lighting, depth fog and a
//! mirrored floor reflection. Pure Rust, no GPU: one frame is a few hundred thousand pixels, and
//! the app only asks for one while the shelf moves or a cover arrives.
//!
//! World space is left-handed: X right, Y up, Z away from the viewer. Sleeves stand on the floor
//! (Y = 0); the one in the middle faces the camera at Z = 0.

/// A cover picture, straight (non-premultiplied) RGBA.
pub struct Tex {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

impl Tex {
    /// Bilinear sample at (u, v) in 0..1 (clamped), as linear-ish 0..1 floats.
    #[inline]
    fn sample(&self, u: f32, v: f32) -> [f32; 3] {
        let fx = (u.clamp(0.0, 1.0) * (self.w - 1) as f32).max(0.0);
        let fy = (v.clamp(0.0, 1.0) * (self.h - 1) as f32).max(0.0);
        let x0 = fx as usize;
        let y0 = fy as usize;
        let x1 = (x0 + 1).min(self.w - 1);
        let y1 = (y0 + 1).min(self.h - 1);
        let ax = fx - x0 as f32;
        let ay = fy - y0 as f32;
        let (i00, i10, i01, i11) = ((y0 * self.w + x0) * 4, (y0 * self.w + x1) * 4, (y1 * self.w + x0) * 4, (y1 * self.w + x1) * 4);
        let px = &self.rgba;
        let mut out = [0.0; 3];
        for (c, o) in out.iter_mut().enumerate() {
            let (p00, p10, p01, p11) = (px[i00 + c] as f32, px[i10 + c] as f32, px[i01 + c] as f32, px[i11 + c] as f32);
            let top = p00 + (p10 - p00) * ax;
            let bot = p01 + (p11 - p01) * ax;
            *o = (top + (bot - top) * ay) * (1.0 / 255.0);
        }
        out
    }
}

/// One sleeve to draw: `d` is its distance from the middle in albums (fractional while moving).
pub struct Item<'a> {
    pub idx: i32,
    pub d: f32,
    pub tex: Option<&'a Tex>,
    /// Colour of a sleeve with no cover yet (0..1).
    pub blank: [f32; 3],
}

/// A finished frame: premultiplied RGBA, and the outline of each sleeve on screen (front face and
/// spine, nearest first) for hit-testing.
pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
    pub hits: Vec<(i32, [[f32; 2]; 4])>,
}

impl Frame {
    /// The sleeve under (x, y) (`hits` is nearest first).
    pub fn hit(&self, x: f32, y: f32) -> Option<i32> {
        hit(&self.hits, x, y)
    }
}

/// The sleeve under (x, y) in a frame's outlines (nearest first).
pub fn hit(hits: &[(i32, [[f32; 2]; 4])], x: f32, y: f32) -> Option<i32> {
    hits.iter().find(|(_, q)| inside(q, x, y)).map(|(i, _)| *i)
}

fn inside(q: &[[f32; 2]; 4], x: f32, y: f32) -> bool {
    let mut pos = false;
    let mut neg = false;
    for i in 0..4 {
        let a = q[i];
        let b = q[(i + 1) % 4];
        let c = (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0]);
        if c > 0.0 {
            pos = true;
        } else if c < 0.0 {
            neg = true;
        }
    }
    !(pos && neg)
}

/// Shape of the shelf. Lengths are in cover sizes.
#[derive(Clone, Copy)]
pub struct Look {
    /// Distance from the middle to the first neighbour, and between neighbours after that.
    pub near: f32,
    pub step: f32,
    /// How far the row curves away from you by eight albums out (cover sizes): the sweep.
    pub curve: f32,
    /// How far a side sleeve turns to face the middle (radians), plus this much of the curve's
    /// own turn (far ones show more spine).
    pub yaw: f32,
    pub yaw_sweep: f32,
    /// Sleeve thickness.
    pub thick: f32,
    /// Focal length (smaller = stronger perspective).
    pub focal: f32,
    /// Reflection strength (0 = none).
    pub reflect: f32,
}

impl Default for Look {
    fn default() -> Self {
        Look { near: 0.95, step: 0.42, curve: 0.0, yaw: 0.95, yaw_sweep: 0.5, thick: 0.06, focal: 2.6, reflect: 0.26 }
    }
}

/// The cover size in pixels for a `w` × `h` frame, and the floor line (screen y of the middle
/// sleeve's bottom edge).
pub fn layout(w: f32, h: f32) -> (f32, f32) {
    let size = (h * 0.7).min(w * 0.27).max(16.0);
    let floor = (h * 0.05 + size * 1.03).min(h * 0.82);
    (size, floor)
}

/// `look` stretched to the frame: the row reaches both edges about eight albums out, and curves
/// back by the same depth however wide the frame is.
fn fit(look: &Look, w: f32, size: f32) -> Look {
    // On screen a sleeve x along the row sits at x·f/(f + c·x²), which is widest at
    // x = sqrt(f/c): ½·sqrt(f/c). Pick the curve that makes that the frame's edge, so the row
    // sweeps round and recedes into both edges however wide the frame is.
    let half = (w / 2.0 / size * 0.98).max(1.2);
    Look { curve: look.focal / (4.0 * half * half), ..*look }
}

/// How far out (in albums) sleeves are drawn in a `w` × `h` frame: to where the row turns away.
pub fn reach(w: f32, h: f32, look: &Look) -> f32 {
    let (size, _) = layout(w, h);
    let c = fit(look, w, size).curve;
    let x_turn = (look.focal / c).sqrt();
    (1.0 + (x_turn - look.near) / look.step).clamp(3.0, 40.0)
}

struct Cam {
    cx: f32,
    floor: f32,
    f: f32,
    eye: f32,
}

impl Cam {
    #[inline]
    fn project(&self, p: [f32; 3]) -> [f32; 2] {
        let s = self.f / (p[2] + self.f);
        [self.cx + p[0] * s, self.floor - self.eye - (p[1] - self.eye) * s]
    }
}

#[derive(Clone, Copy, PartialEq)]
enum FaceKind {
    Front,
    Back,
    SpineLeft,
    SpineRight,
    Top,
}

/// Draw the shelf.
/// How high (in sleeve heights) a reflection shows before it has faded out.
const REFL_H: f32 = 0.3;

pub fn render(w: usize, h: usize, items: &[Item], look: &Look) -> Frame {
    let mut px = vec![0u8; w * h * 4];
    let (size, floor) = layout(w as f32, h as f32);
    let look = &fit(look, w as f32, size);
    let cam = Cam { cx: w as f32 / 2.0, floor, f: look.focal * size, eye: size * 0.52 };
    let t = look.thick * size;
    let half = size / 2.0;
    let light = norm([-0.38, 0.5, -0.78]);
    let front_lit = dot([0.0, 0.0, -1.0], light);

    struct Placed<'a> {
        it: &'a Item<'a>,
        pos: [f32; 3],
        yaw: f32,
        fade: f32,
        fog: f32,
    }
    let mut placed: Vec<Placed> = Vec::new();
    let last = reach(w as f32, h as f32, look);
    let far_z = look.curve * (look.focal / look.curve) * size;
    for it in items {
        let a = it.d.abs();
        let sg = it.d.signum();
        // Along the row (in cover sizes), then curving away: z = curve·x².
        let xs = if a <= 1.0 { a * look.near } else { look.near + (a - 1.0) * look.step };
        // The middle one opens flat a little ahead of its slide; side ones also follow the curve,
        // and stand a little further back so the middle one stands out.
        let turn = (a * 1.3).min(1.0);
        let zs = look.curve * xs * xs + 0.38 * turn;
        let pos = [sg * xs * size, 0.0, zs * size];
        let slope = (2.0 * look.curve * xs).atan();
        let yaw = sg * (turn * look.yaw + slope * look.yaw_sweep).min(1.45);
        let fog = (1.0 - 0.5 * (pos[2] / far_z).min(1.0)) * (1.0 - 0.12 * turn);
        let fade = (1.0 - (a - (last - 3.0)) / 3.0).clamp(0.0, 1.0);
        if fade <= 0.0 {
            continue;
        }
        placed.push(Placed { it, pos, yaw, fade, fog });
    }
    // Near ones first: everything is composited *under* what's already drawn, so a pixel a
    // nearer sleeve covers is skipped before any work is done for it.
    placed.sort_by(|a, b| a.pos[2].partial_cmp(&b.pos[2]).unwrap_or(std::cmp::Ordering::Equal));

    let mut hits = Vec::new();
    let mut ops: Vec<Op> = Vec::new();
    let cam_pos = [0.0, cam.eye, -cam.f];
    for pass in [false, true] {
        // pass false: the sleeves; true: their reflections (under everything already drawn).
        for p in &placed {
            let (cs, sn) = (p.yaw.cos(), p.yaw.sin());
            let world = |l: [f32; 3]| -> [f32; 3] {
                let x = l[0] * cs + l[2] * sn;
                let z = -l[0] * sn + l[2] * cs;
                [p.pos[0] + x, l[1], p.pos[2] + z]
            };
            let rot = |n: [f32; 3]| -> [f32; 3] { [n[0] * cs + n[2] * sn, n[1], -n[0] * sn + n[2] * cs] };
            // A reflection only shows within REFL_H of the floor: draw just that strip of it.
            let size = if pass { size * REFL_H } else { size };
            let faces: [(FaceKind, [[f32; 3]; 4], [f32; 3]); 5] = [
                (FaceKind::Front, [[-half, size, -t / 2.0], [half, size, -t / 2.0], [half, 0.0, -t / 2.0], [-half, 0.0, -t / 2.0]], [0.0, 0.0, -1.0]),
                (FaceKind::Back, [[half, size, t / 2.0], [-half, size, t / 2.0], [-half, 0.0, t / 2.0], [half, 0.0, t / 2.0]], [0.0, 0.0, 1.0]),
                (FaceKind::SpineRight, [[half, size, -t / 2.0], [half, size, t / 2.0], [half, 0.0, t / 2.0], [half, 0.0, -t / 2.0]], [1.0, 0.0, 0.0]),
                (FaceKind::SpineLeft, [[-half, size, t / 2.0], [-half, size, -t / 2.0], [-half, 0.0, -t / 2.0], [-half, 0.0, t / 2.0]], [-1.0, 0.0, 0.0]),
                (FaceKind::Top, [[-half, size, t / 2.0], [half, size, t / 2.0], [half, size, -t / 2.0], [-half, size, -t / 2.0]], [0.0, 1.0, 0.0]),
            ];
            for (kind, corners, n) in faces {
                if pass && kind == FaceKind::Top {
                    continue;
                }
                let nw = rot(n);
                let wc: Vec<[f32; 3]> = corners.iter().map(|c| world(*c)).collect();
                let center = [(wc[0][0] + wc[2][0]) / 2.0, (wc[0][1] + wc[2][1]) / 2.0, (wc[0][2] + wc[2][2]) / 2.0];
                // Facing the camera? (The reflection is seen from below the floor: mirror the eye.)
                let eye = if pass { [cam_pos[0], -cam_pos[1], cam_pos[2]] } else { cam_pos };
                let to_eye = [eye[0] - center[0], eye[1] - center[1], eye[2] - center[2]];
                if dot(nw, to_eye) <= 0.0 {
                    continue;
                }
                let q: [[f32; 2]; 4] = std::array::from_fn(|i| {
                    let c = wc[i];
                    cam.project(if pass { [c[0], -c[1], c[2]] } else { c })
                });
                let lit = (0.42 + 0.58 * dot(nw, light).max(0.0)) / (0.42 + 0.58 * front_lit);
                let shade = match kind {
                    FaceKind::Front => lit,
                    FaceKind::Back => lit * 0.45,
                    FaceKind::SpineLeft | FaceKind::SpineRight => lit * 0.78,
                    FaceKind::Top => lit * 0.9,
                } * p.fog;
                ops.push(Op { q, kind, shade, alpha: p.fade, refl: if pass { look.reflect } else { 0.0 }, pass, tex: p.it.tex, blank: p.it.blank });
                if !pass && matches!(kind, FaceKind::Front | FaceKind::SpineLeft | FaceKind::SpineRight) {
                    hits.push((p.it.idx, q));
                }
            }
        }
    }
    // Rasterise in horizontal bands, one thread each (every band runs the whole list in order).
    let bands = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 8);
    let rows = h.div_ceil(bands).max(1);
    std::thread::scope(|sc| {
        for (bi, chunk) in px.chunks_mut(rows * w * 4).enumerate() {
            let ops = &ops;
            let y0 = bi * rows;
            sc.spawn(move || {
                let y1 = y0 + chunk.len() / (w * 4);
                for op in ops {
                    fill_quad(chunk, w, y0, y1, &op.q, |s, t| shade_op(op, s, t));
                }
            });
        }
    });
    Frame { w, h, px, hits }
}

/// One face to draw.
struct Op<'a> {
    q: [[f32; 2]; 4],
    kind: FaceKind,
    shade: f32,
    alpha: f32,
    refl: f32,
    pass: bool,
    tex: Option<&'a Tex>,
    blank: [f32; 3],
}

/// The colour (straight, 0..1) and opacity of face `op` at (s, t): 0..1 across and down it.
#[inline]
fn shade_op(op: &Op, s: f32, tt: f32) -> ([f32; 3], f32) {
    let kind = op.kind;
    let mut a = op.alpha;
    let mut tt = tt;
    if op.pass {
        // The strip drawn is the bottom REFL_H of the face: back to the whole face's t.
        tt = 1.0 - REFL_H * (1.0 - tt);
        // Fades out with height above the floor.
        let above = 1.0 - tt;
        a *= op.refl * (1.0 - above / REFL_H).max(0.0);
        if a <= 0.004 {
            return ([0.0; 3], 0.0);
        }
    }
    let (u, v) = match kind {
        FaceKind::Front => (s, tt),
        FaceKind::Back => (1.0 - s, tt),
        // The cover's edge wraps round onto the spine.
        FaceKind::SpineRight => (0.985 + 0.015 * s, tt),
        FaceKind::SpineLeft => (0.015 * s, tt),
        FaceKind::Top => (s, 0.012 * (1.0 - tt)),
    };
    let mut c = match op.tex {
        Some(t) => t.sample(u, v),
        None => op.blank,
    };
    let mut k = op.shade;
    if matches!(kind, FaceKind::SpineLeft | FaceKind::SpineRight) {
        // A crease of light down the middle of the spine, darker at its edges.
        let e = (s - 0.5).abs() * 2.0;
        k *= 1.08 - 0.35 * e * e;
    }
    for ch in c.iter_mut() {
        *ch *= k;
    }
    if kind == FaceKind::Front && !op.pass {
        // Gloss: a soft sheen from the top-left corner.
        let g = (1.0 - (s * 0.75 + tt * 0.45) / 0.55).max(0.0) * 0.16;
        for ch in c.iter_mut() {
            *ch += (1.0 - *ch) * g;
        }
    }
    (c, a)
}

/// Rasterise a convex quad (corners in the order of the face's (0,0) (1,0) (1,1) (0,1)), with
/// perspective-correct face coordinates and anti-aliased edges. `shade(s, t)` gives the colour
/// (0..1, straight) and opacity there.
fn fill_quad(px: &mut [u8], w: usize, band0: usize, band1: usize, q: &[[f32; 2]; 4], shade: impl Fn(f32, f32) -> ([f32; 3], f32)) {
    let area: f32 = (0..4).map(|i| q[i][0] * q[(i + 1) % 4][1] - q[(i + 1) % 4][0] * q[i][1]).sum();
    if area.abs() < 0.5 {
        return;
    }
    let sgn = area.signum();
    // Edge lines, normalised so the value is the signed distance in pixels (inside positive).
    let edges: [[f32; 3]; 4] = std::array::from_fn(|i| {
        let a = q[i];
        let b = q[(i + 1) % 4];
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len = (dx * dx + dy * dy).sqrt().max(1e-6);
        // cross = dx*(y-ay) - dy*(x-ax)
        [-dy * sgn / len, dx * sgn / len, (dy * a[0] - dx * a[1]) * sgn / len]
    });
    let Some(inv) = square_to_quad(q).and_then(|m| invert(&m)) else { return };
    let minx = q.iter().map(|p| p[0]).fold(f32::MAX, f32::min).floor().max(0.0) as usize;
    let maxx = (q.iter().map(|p| p[0]).fold(f32::MIN, f32::max).ceil() as isize).min(w as isize - 1);
    let miny = (q.iter().map(|p| p[1]).fold(f32::MAX, f32::min).floor().max(0.0) as usize).max(band0);
    let maxy = (q.iter().map(|p| p[1]).fold(f32::MIN, f32::max).ceil() as isize).min(band1 as isize - 1);
    if maxx < 0 || maxy < 0 {
        return;
    }
    let inv: [f32; 9] = std::array::from_fn(|i| inv[i] as f32);
    for y in miny..=maxy as usize {
        let fy = y as f32 + 0.5;
        // This row's span: where every edge is at least -0.5 px.
        let (mut xl, mut xr) = (minx as f32, maxx as f32 + 1.0);
        for e in &edges {
            let rest = e[1] * fy + e[2] + 0.5;
            if e[0] > 1e-6 {
                xl = xl.max(-rest / e[0]);
            } else if e[0] < -1e-6 {
                xr = xr.min(-rest / e[0]);
            } else if rest < 0.0 {
                xr = -1.0;
            }
        }
        if xr < xl {
            continue;
        }
        let x0 = (xl - 0.5).floor().max(minx as f32) as usize;
        let x1 = ((xr - 0.5).ceil() as isize).min(maxx) as isize;
        if x1 < x0 as isize {
            continue;
        }
        let row = (y - band0) * w;
        for x in x0..=x1 as usize {
            let o = (row + x) * 4;
            let under = px[o + 3];
            if under == 255 {
                continue;
            }
            let fx = x as f32 + 0.5;
            let mut cov = 1.0f32;
            for e in &edges {
                cov = cov.min(e[0] * fx + e[1] * fy + e[2] + 0.5);
            }
            if cov <= 0.0 {
                continue;
            }
            let den = inv[6] * fx + inv[7] * fy + inv[8];
            if den.abs() < 1e-9 {
                continue;
            }
            let s = (inv[0] * fx + inv[1] * fy + inv[2]) / den;
            let t = (inv[3] * fx + inv[4] * fy + inv[5]) / den;
            let (c, a) = shade(s.clamp(0.0, 1.0), t.clamp(0.0, 1.0));
            let a = (a * cov.min(1.0)).clamp(0.0, 1.0);
            if a <= 0.0 {
                continue;
            }
            // Under what's there: it shows only through what's still uncovered.
            let k = a * (1.0 - under as f32 / 255.0);
            px[o] = (px[o] as f32 + c[0].clamp(0.0, 1.0) * 255.0 * k).min(255.0) as u8;
            px[o + 1] = (px[o + 1] as f32 + c[1].clamp(0.0, 1.0) * 255.0 * k).min(255.0) as u8;
            px[o + 2] = (px[o + 2] as f32 + c[2].clamp(0.0, 1.0) * 255.0 * k).min(255.0) as u8;
            px[o + 3] = (under as f32 + 255.0 * k + 0.5).min(255.0) as u8;
        }
    }
}

/// The projective map taking the unit square ((0,0) (1,0) (1,1) (0,1)) to the quad, as a 3×3
/// row-major matrix (Heckbert).
fn square_to_quad(q: &[[f32; 2]; 4]) -> Option<[f64; 9]> {
    let [x0, y0] = [q[0][0] as f64, q[0][1] as f64];
    let [x1, y1] = [q[1][0] as f64, q[1][1] as f64];
    let [x2, y2] = [q[2][0] as f64, q[2][1] as f64];
    let [x3, y3] = [q[3][0] as f64, q[3][1] as f64];
    let (dx1, dx2, dx3) = (x1 - x2, x3 - x2, x0 - x1 + x2 - x3);
    let (dy1, dy2, dy3) = (y1 - y2, y3 - y2, y0 - y1 + y2 - y3);
    let det = dx1 * dy2 - dx2 * dy1;
    if det.abs() < 1e-12 {
        return None;
    }
    let g = (dx3 * dy2 - dx2 * dy3) / det;
    let hh = (dx1 * dy3 - dx3 * dy1) / det;
    Some([x1 - x0 + g * x1, x3 - x0 + hh * x3, x0, y1 - y0 + g * y1, y3 - y0 + hh * y3, y0, g, hh, 1.0])
}

fn invert(m: &[f64; 9]) -> Option<[f64; 9]> {
    let [a, b, c, d, e, f, g, h, i] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if det.abs() < 1e-12 {
        return None;
    }
    let k = 1.0 / det;
    Some([
        (e * i - f * h) * k,
        (c * h - b * i) * k,
        (b * f - c * e) * k,
        (f * g - d * i) * k,
        (a * i - c * g) * k,
        (c * d - a * f) * k,
        (d * h - e * g) * k,
        (b * g - a * h) * k,
        (a * e - b * d) * k,
    ])
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm(v: [f32; 3]) -> [f32; 3] {
    let l = dot(v, v).sqrt();
    [v[0] / l, v[1] / l, v[2] / l]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker() -> Tex {
        let (w, h) = (64, 64);
        let mut rgba = vec![0; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let on = (x / 8 + y / 8) % 2 == 0;
                let o = (y * w + x) * 4;
                rgba[o..o + 4].copy_from_slice(if on { &[230, 80, 60, 255] } else { &[40, 60, 200, 255] });
            }
        }
        Tex { w, h, rgba }
    }

    #[test]
    fn middle_sleeve_is_drawn_and_hit() {
        let t = checker();
        let items: Vec<Item> = (-6..=6).map(|i| Item { idx: i + 6, d: i as f32, tex: Some(&t), blank: [0.3; 3] }).collect();
        let f = render(800, 300, &items, &Look::default());
        let (size, floor) = layout(800.0, 300.0);
        // The middle of the front cover is opaque and belongs to the middle album.
        let (cx, cy) = (400.0, floor - size / 2.0);
        let o = (cy as usize * 800 + cx as usize) * 4;
        assert_eq!(f.px[o + 3], 255);
        assert_eq!(f.hit(cx, cy), Some(6));
        // Something is drawn on both sides, and the reflection below the floor is faint.
        assert!(f.hits.iter().any(|(i, _)| *i < 6) && f.hits.iter().any(|(i, _)| *i > 6));
        let below = ((floor + 6.0) as usize * 800 + 400) * 4;
        assert!(f.px[below + 3] > 0 && f.px[below + 3] < 120);
    }

    #[test]
    fn square_maps_onto_its_quad() {
        let q = [[10.0, 10.0], [110.0, 20.0], [100.0, 90.0], [20.0, 100.0]];
        let m = square_to_quad(&q).unwrap();
        let map = |s: f64, t: f64| {
            let d = m[6] * s + m[7] * t + m[8];
            [(m[0] * s + m[1] * t + m[2]) / d, (m[3] * s + m[4] * t + m[5]) / d]
        };
        for (i, (s, t)) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].into_iter().enumerate() {
            let p = map(s, t);
            assert!((p[0] - q[i][0] as f64).abs() < 1e-6 && (p[1] - q[i][1] as f64).abs() < 1e-6);
        }
    }
}
