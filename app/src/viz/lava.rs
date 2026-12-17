//! A lava lamp, simulated rather than animated (a port of the old interface's lib/lava.ts).
//!
//! Each blob of wax is a soft body of particles, moved by Clavet, Beaudoin & Poulin's
//! "Particle-based viscoelastic fluid simulation" (2005): particles move straight to where their
//! neighbours' crowding says they should be (double density relaxation), so a blob keeps its
//! volume and holds together, stays soft and thick, and never blows up. Separate blobs only push
//! apart: they press together and slide off rather than stick.
//!
//! Each blob has a temperature, with the lag that makes a real lamp cycle: the bulb warms the
//! pool, which bulges and lets go of a hot blob; it cools on the way up (slower the bigger it
//! is), turns, sinks and melts back in, or warms again near the bottom and turns back up.
//!
//! Drawn the way 2D metaball shaders draw goo: every particle adds a soft field, summed within a
//! blob and softly maxed between blobs, lit as soft, matte wax from the bulb below.

/// Particle spacing, in lamp widths.
const D0: f32 = 0.028;
const H: f32 = D0 * 2.1;
const APART: f32 = D0 * 1.15;
const TICKS: f32 = 180.0;
const RHO0: f32 = 2.6;
const K: f32 = 0.035;
const KN: f32 = 0.16;
const KX: f32 = 0.35;
const BUOY: f32 = 8e-6;
const DRAG: f32 = 0.006;
const VMAX: f32 = 0.0012;
const VISC: f32 = 0.5;
const VISC_APART: f32 = 0.08;
const WAX: f32 = 0.17;
const MAX_BLOBS: usize = 9;
const R_DRAW: f32 = D0 * 3.1;
const SURFACE: f32 = 1.45;
const CAP: usize = 520;

pub type Rgb = [f32; 3];

#[derive(Clone)]
struct Blob {
    t: f32,
    joined: bool,
    melt: f32,
    key: u32,
}

pub struct LavaLamp {
    pub aspect: f32,
    w: f32,
    h: f32,
    n: usize,
    x: Vec<f32>,
    y: Vec<f32>,
    vx: Vec<f32>,
    vy: Vec<f32>,
    of: Vec<usize>,
    blobs: Vec<Blob>,
    pool: f32,
    total: f32,
    charge: f32,
    bulge_x: f32,
    time: f32,
    keys: u32,
    px: Vec<f32>,
    py: Vec<f32>,
    rho: Vec<f32>,
    near: Vec<f32>,
    pairs: Vec<(u32, u32)>,
    rng: u64,
    // Drawing buffers.
    one: Vec<f32>,
    all: Vec<f32>,
    surf: Vec<f32>,
    qx: Vec<f32>,
    qy: Vec<f32>,
    hgt: Vec<f32>,
    tmp: Vec<f32>,
    /// Gradients on the field grid (wax field x/y, height x/y), sampled smoothly when drawn.
    grad: [Vec<f32>; 4],
    lc: Vec<f32>,
    lb: Vec<f32>,
    bw: usize,
    bh: usize,
}

impl LavaLamp {
    pub fn new() -> Self {
        Self {
            aspect: 0.0,
            w: 1.0,
            h: 1.0,
            n: 0,
            x: vec![0.0; CAP],
            y: vec![0.0; CAP],
            vx: vec![0.0; CAP],
            vy: vec![0.0; CAP],
            of: vec![0; CAP],
            blobs: Vec::new(),
            pool: 0.0,
            total: 0.0,
            charge: 0.0,
            bulge_x: 0.5,
            time: 0.0,
            keys: 0,
            px: vec![0.0; CAP],
            py: vec![0.0; CAP],
            rho: vec![0.0; CAP],
            near: vec![0.0; CAP],
            pairs: Vec::with_capacity(CAP * 8),
            rng: 0x9e3779b97f4a7c15 ^ (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(7)),
            one: Vec::new(),
            all: Vec::new(),
            surf: Vec::new(),
            qx: vec![0.0; CAP],
            qy: vec![0.0; CAP],
            hgt: Vec::new(),
            tmp: Vec::new(),
            grad: [Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            lc: Vec::new(),
            lb: Vec::new(),
            bw: 0,
            bh: 0,
        }
    }

    fn rand(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        (x >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Set up for a lamp `aspect` times taller than wide: a pool at the bottom, a few blobs about.
    pub fn reset(&mut self, aspect: f32) {
        self.aspect = aspect;
        self.w = if aspect >= 1.0 { 1.0 } else { 1.0 / aspect };
        self.h = self.w * aspect;
        let total = ((WAX * self.w * self.h) / (D0 * D0 * 0.87)).round().clamp(60.0, CAP as f32);
        self.total = total;
        self.n = 0;
        self.blobs.clear();
        self.pool = total;
        self.charge = self.rand() * 0.6;
        self.bulge_x = self.w / 2.0;
        for _ in 0..7 {
            let size = 10 + (self.rand() * 12.0) as usize;
            if self.pool - (size as f32) < total * 0.35 {
                break;
            }
            self.pool -= size as f32;
            let warm = self.rand() < 0.5;
            let r = D0 * 0.6 * (size as f32).sqrt() + D0;
            let (mut cx, mut cy) = (self.w / 2.0, self.h * 0.4);
            for _ in 0..40 {
                cx = 0.12 * self.w + r + self.rand() * (0.76 * self.w - 2.0 * r);
                cy = self.h * (0.1 + self.rand() * 0.55);
                let clear = (0..self.n).all(|i| ((self.x[i] - cx).powi(2) + (self.y[i] - cy).powi(2)).sqrt() > r + D0);
                if clear {
                    break;
                }
            }
            self.spawn(cx, cy, size, if warm { 0.65 } else { 0.35 }, false);
        }
    }

    /// Height of the pool's surface at `x` (lamp widths, measured down from the top).
    fn surface(&self, x: f32) -> f32 {
        let t = self.time;
        let level = (self.pool * D0 * D0 * 0.87) / self.w;
        let swell = 0.3 * D0 * ((x * 7.0 + t * 0.31).sin() + 0.7 * (x * 13.0 - t * 0.47 + 1.3).sin());
        let bulge = self.charge.powf(1.5) * D0 * 1.8 * (-((x - self.bulge_x) / 0.1).powi(2)).exp();
        self.h - level - swell - bulge
    }

    fn spawn(&mut self, cx: f32, cy: f32, size: usize, t: f32, joined: bool) {
        let b = self.blobs.len();
        self.blobs.push(Blob { t, joined, melt: 0.0, key: self.keys });
        self.keys += 1;
        for k in 0..size {
            if self.n >= CAP {
                break;
            }
            let a = k as f32 * 2.39996;
            let r = D0 * 0.6 * (k as f32 + 0.5).sqrt();
            let i = self.n;
            self.n += 1;
            self.x[i] = cx + a.cos() * r;
            self.y[i] = cy + a.sin() * r * 1.1;
            self.vx[i] = 0.0;
            self.vy[i] = 0.0;
            self.of[i] = b;
        }
    }

    /// Move on by `dt` seconds. `heat` scales the bulb (1 = normal; the kick turns it up).
    pub fn step(&mut self, dt: f32, heat: f32) {
        let ticks = ((dt.min(0.05) * TICKS).round() as usize).clamp(1, 9);
        let sec = 1.0 / TICKS;
        for _ in 0..ticks {
            self.time += sec;
            self.tick_blobs(sec, heat);
            self.tick_particles();
        }
    }

    fn tick_blobs(&mut self, sec: f32, heat: f32) {
        let a_h = self.h;
        let nb = self.blobs.len();
        let mut cx = vec![0f32; nb];
        let mut cy = vec![0f32; nb];
        let mut low = vec![0f32; nb];
        let mut size = vec![0usize; nb];
        for i in 0..self.n {
            let b = self.of[i];
            cx[b] += self.x[i];
            cy[b] += self.y[i];
            size[b] += 1;
            if self.y[i] > low[b] {
                low[b] = self.y[i];
            }
        }
        for b in 0..nb {
            if size[b] == 0 {
                continue;
            }
            cx[b] /= size[b] as f32;
            cy[b] /= size[b] as f32;
            let floor = self.surface(cx[b]);
            let depth = cy[b] / a_h;
            let bl = &mut self.blobs[b];
            if bl.joined && bl.melt == 0.0 {
                bl.t += (1.0 - bl.t) * 0.35 * heat * sec;
            } else {
                let cap = if depth < 0.12 { 3.0 } else { 1.0 };
                bl.t += (0.05 + 0.6 * depth.powi(4) - bl.t) * ((0.16 * cap) / (size[b] as f32).sqrt()) * sec;
            }
            if bl.joined && bl.melt == 0.0 && low[b] < floor - D0 * 1.3 {
                bl.joined = false;
            }
            if !bl.joined && bl.t < 0.5 && low[b] > floor - D0 * 0.8 {
                bl.joined = true;
                bl.melt = 0.001;
            }
            if bl.melt > 0.0 {
                bl.melt = (bl.melt + sec / 2.2).min(1.0);
            }
        }
        // Melted away: its wax goes into the pool.
        for b in (0..nb).rev() {
            if self.blobs[b].melt < 1.0 && size[b] > 0 {
                continue;
            }
            self.pool += size[b] as f32;
            let mut w = 0;
            for i in 0..self.n {
                if self.of[i] == b {
                    continue;
                }
                self.x[w] = self.x[i];
                self.y[w] = self.y[i];
                self.vx[w] = self.vx[i];
                self.vy[w] = self.vy[i];
                self.rho[w] = self.rho[i];
                self.of[w] = if self.of[i] > b { self.of[i] - 1 } else { self.of[i] };
                w += 1;
            }
            self.n = w;
            self.blobs.remove(b);
        }
        let room = self.blobs.len() < MAX_BLOBS && self.pool > self.total * 0.32;
        self.charge = (self.charge + if room { 0.14 * heat * sec } else { -0.1 * sec }).clamp(0.0, 1.0);
        if self.charge >= 1.0 {
            let want = 10 + (self.rand() * 14.0) as usize;
            let size_new = ((self.pool - (self.total * 0.22).round()).max(0.0) as usize).min(want);
            let bx = self.bulge_x;
            let top = self.surface(bx);
            self.charge = 0.0;
            if size_new > 3 {
                self.pool -= size_new as f32;
                let r = D0 * 0.6 * (size_new as f32).sqrt();
                self.spawn(bx, top + r * 0.35, size_new, 0.95, true);
            }
            self.bulge_x = self.w * (0.5 + (self.rand() - 0.5) * 0.24);
        }
    }

    fn tick_particles(&mut self) {
        let n = self.n;
        let a_h = self.h;
        for i in 0..n {
            let bl = &self.blobs[self.of[i]];
            let lift = if bl.melt > 0.0 { -0.6 } else { 0.5 * ((bl.t - 0.5) * 5.0).tanh() };
            self.vy[i] -= lift * BUOY;
            let skin = (1.0 - self.rho[i] / (RHO0 * 1.1)).clamp(0.0, 1.0);
            let drag = DRAG * (0.4 + 2.0 * skin);
            self.vx[i] *= 1.0 - drag;
            self.vy[i] *= 1.0 - drag;
            let sp = (self.vx[i] * self.vx[i] + self.vy[i] * self.vy[i]).sqrt();
            if sp > VMAX {
                self.vx[i] *= VMAX / sp;
                self.vy[i] *= VMAX / sp;
            }
        }
        // Neighbours within H, and thickness: closing speed soaked up.
        self.pairs.clear();
        for i in 0..n {
            let (xi, yi) = (self.x[i], self.y[i]);
            for j in i + 1..n {
                let dx = self.x[j] - xi;
                if !(-H..=H).contains(&dx) {
                    continue;
                }
                let dy = self.y[j] - yi;
                let d2 = dx * dx + dy * dy;
                if d2 >= H * H {
                    continue;
                }
                self.pairs.push((i as u32, j as u32));
                let d = d2.sqrt().max(1e-6);
                let (ux, uy) = (dx / d, dy / d);
                let u = (self.vx[i] - self.vx[j]) * ux + (self.vy[i] - self.vy[j]) * uy;
                if u > 0.0 {
                    let imp = (1.0 - d / H) * if self.of[i] == self.of[j] { VISC } else { VISC_APART } * u * 0.5;
                    self.vx[i] -= imp * ux;
                    self.vy[i] -= imp * uy;
                    self.vx[j] += imp * ux;
                    self.vy[j] += imp * uy;
                }
            }
        }
        for i in 0..n {
            self.px[i] = self.x[i];
            self.py[i] = self.y[i];
            self.x[i] += self.vx[i];
            self.y[i] += self.vy[i];
        }
        self.rho[..n].fill(0.0);
        self.near[..n].fill(0.0);
        for &(i, j) in &self.pairs {
            let (i, j) = (i as usize, j as usize);
            if self.of[i] != self.of[j] {
                continue;
            }
            let (dx, dy) = (self.x[j] - self.x[i], self.y[j] - self.y[i]);
            let d = (dx * dx + dy * dy).sqrt();
            if d >= H {
                continue;
            }
            let q = 1.0 - d / H;
            let q2 = q * q;
            self.rho[i] += q2;
            self.rho[j] += q2;
            self.near[i] += q2 * q;
            self.near[j] += q2 * q;
        }
        for k in 0..self.pairs.len() {
            let (i, j) = self.pairs[k];
            let (i, j) = (i as usize, j as usize);
            let (dx, dy) = (self.x[j] - self.x[i], self.y[j] - self.y[i]);
            let d = (dx * dx + dy * dy).sqrt().max(1e-6);
            let dd;
            if self.of[i] == self.of[j] {
                if d >= H {
                    continue;
                }
                let q = 1.0 - d / H;
                let p = K * (self.rho[i] + self.rho[j] - 2.0 * RHO0) * 0.5;
                let pn = KN * (self.near[i] + self.near[j]) * 0.5;
                dd = H * (p * q + pn * q * q);
            } else {
                if d >= APART {
                    continue;
                }
                let q = 1.0 - d / APART;
                dd = H * KX * q * q;
            }
            let (ux, uy) = (dx / d * dd * 0.5, dy / d * dd * 0.5);
            self.x[i] -= ux;
            self.y[i] -= uy;
            self.x[j] += ux;
            self.y[j] += uy;
        }
        let wall = D0 * 0.5;
        for i in 0..n {
            self.x[i] = self.x[i].clamp(wall, self.w - wall);
            if self.y[i] < wall {
                self.y[i] = wall;
            }
            let (joined, melt) = {
                let bl = &self.blobs[self.of[i]];
                (bl.joined, bl.melt)
            };
            if melt > 0.0 {
                self.y[i] += 0.0005 + melt * 0.001;
            }
            let floor = if joined { a_h + D0 * 3.0 } else { self.surface(self.x[i]) - D0 * 0.45 };
            if self.y[i] > floor {
                self.y[i] += (floor - self.y[i]) * 0.5;
            }
            self.vx[i] = self.x[i] - self.px[i];
            self.vy[i] = self.y[i] - self.py[i];
        }
    }

    /// How deep in the wax each pixel of `src`'s field is, within (x0, y0)-(x1, y1), as a dome
    /// over each shape, maxed into `hgt`.
    #[allow(clippy::too_many_arguments)]
    fn dome(&mut self, use_all: bool, lw: usize, lh: usize, x0: usize, y0: usize, x1: usize, y1: usize, r: usize) {
        if x1 < x0 || y1 < y0 {
            return;
        }
        let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
        {
            let src = if use_all { &self.all } else { &self.one };
            for yy in 0..h {
                let gy0 = y0 + yy;
                for xx in 0..w {
                    let gx0 = x0 + xx;
                    let o = gy0 * lw + gx0;
                    let l = yy * w + xx;
                    let fv = src[o];
                    if fv < SURFACE * 0.5 {
                        self.lc[l] = 0.0;
                        continue;
                    }
                    let lt = if gx0 > 0 { o - 1 } else { o };
                    let rt = if gx0 < lw - 1 { o + 1 } else { o };
                    let up = if gy0 > 0 { o - lw } else { o };
                    let dn = if gy0 < lh - 1 { o + lw } else { o };
                    let gx = (src[rt] - src[lt]) * 0.5;
                    let gy = (src[dn] - src[up]) * 0.5;
                    let a0 = (fv - SURFACE) / ((gx * gx + gy * gy).sqrt() + 1e-4) + 0.5;
                    self.lc[l] = a0.clamp(0.0, 1.0);
                }
            }
        }
        self.lb[..w * h].copy_from_slice(&self.lc[..w * h]);
        blur(&mut self.lb, &mut self.tmp, w, h, r);
        blur(&mut self.lb, &mut self.tmp, w, h, r);
        let mut peak = 0.35f32;
        for l in 0..w * h {
            if self.lc[l] > 0.0 && self.lb[l] > peak {
                peak = self.lb[l];
            }
        }
        let lo = peak * 0.3;
        let span = peak - lo;
        for yy in 0..h {
            for xx in 0..w {
                let l = yy * w + xx;
                if self.lc[l] <= 0.0 {
                    continue;
                }
                let k = (self.lb[l] - lo) / span;
                if k <= 0.0 {
                    continue;
                }
                let v = k.min(1.0).sqrt();
                let o = (y0 + yy) * lw + x0 + xx;
                if v > self.hgt[o] {
                    self.hgt[o] = v;
                }
            }
        }
    }

    /// Draw into `img` (premultiplied RGBA, ow × oh): wax only, the rest left clear. The wax's
    /// field is worked out at lw × lh (cheap), then its edge and light at every output pixel,
    /// sampled smoothly from it, so the outline stays sharp however big the picture.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, img: &mut [u8], ow: usize, oh: usize, lw: usize, lh: usize, wax: Rgb, core: Rgb, swell: &dyn Fn(u32) -> f32) {
        let nn = lw * lh;
        if self.bw != lw || self.bh != lh {
            self.bw = lw;
            self.bh = lh;
            self.one = vec![0.0; nn];
            self.all = vec![0.0; nn];
            self.surf = vec![0.0; lw];
            self.hgt = vec![0.0; nn];
            self.tmp = vec![0.0; nn];
            self.lc = vec![0.0; nn];
            self.lb = vec![0.0; nn];
            self.grad = [vec![0.0; nn], vec![0.0; nn], vec![0.0; nn], vec![0.0; nn]];
        }
        let sx = lw as f32 / self.w;
        let sy = lh as f32 / self.h;
        let rpx = R_DRAW * sx;
        let r = ((D0 * 2.6 * sx).round() as usize).max(2);
        self.hgt.fill(0.0);
        // The pool: its field rises steadily below its surface.
        let gg = 1.1 / rpx;
        let mut top = lh as f32;
        for c in 0..lw {
            self.surf[c] = self.surface((c as f32 + 0.5) / lw as f32 * self.w) * sy;
            if self.surf[c] < top {
                top = self.surf[c];
            }
        }
        for yy in 0..lh {
            for c in 0..lw {
                let fv = SURFACE + (yy as f32 - self.surf[c]) * gg;
                self.all[yy * lw + c] = if fv > 0.0 { fv.min(4.0) } else { 0.0 };
            }
        }
        // Joined blobs first (summed with the pool, so they neck), then free ones.
        let nb = self.blobs.len();
        let mut members: Vec<Vec<usize>> = vec![Vec::new(); nb];
        for i in 0..self.n {
            members[self.of[i]].push(i);
        }
        let mut order: Vec<usize> = (0..nb).collect();
        order.sort_by_key(|&b| !self.blobs[b].joined);
        let mut pooled = false;
        let mut seq: Vec<Option<usize>> = order.into_iter().map(Some).collect();
        seq.push(None);
        for b in seq {
            if !pooled && b.is_none_or(|b| !self.blobs[b].joined) {
                pooled = true;
                let y0 = (top.floor() as isize - 2 * r as isize).max(0) as usize;
                self.dome(true, lw, lh, 0, y0.min(lh - 1), lw - 1, lh - 1, r);
            }
            let Some(b) = b else { break };
            let ps = &members[b];
            if ps.is_empty() {
                continue;
            }
            let bl = self.blobs[b].clone();
            let (mut mx, mut my, mut mvx, mut mvy) = (0.0, 0.0, 0.0, 0.0);
            for &i in ps {
                mx += self.x[i];
                my += self.y[i];
                mvx += self.vx[i];
                mvy += self.vy[i];
            }
            let pn = ps.len() as f32;
            mx /= pn;
            my /= pn;
            mvx /= pn;
            mvy /= pn;
            let sp = (mvx * mvx + mvy * mvy).sqrt() * TICKS;
            let st = 1.0 + (sp * 5.0).min(0.3);
            let (ux, uy) = if sp > 1e-5 { (mvx * TICKS / sp, mvy * TICKS / sp) } else { (0.0, 1.0) };
            for &i in ps {
                let (dx, dy) = (self.x[i] - mx, self.y[i] - my);
                let along = dx * ux + dy * uy;
                let across = dy * ux - dx * uy;
                let a2 = along * st;
                let c2 = across / st.sqrt();
                self.qx[i] = (mx + a2 * ux - c2 * uy) * sx;
                self.qy[i] = (my + a2 * uy + c2 * ux) * sy;
            }
            let shrink = if bl.melt > 0.0 { 1.0 - bl.melt * 0.3 } else { 1.0 };
            let rr = rpx * (1.0 + 0.12 * swell(bl.key)) * shrink;
            let r2 = rr * rr;
            let inv = 1.0 / r2;
            let (mut x0, mut x1, mut y0, mut y1) = (lw as f32, 0f32, lh as f32, 0f32);
            for &i in ps {
                x0 = x0.min(self.qx[i] - rr);
                x1 = x1.max(self.qx[i] + rr);
                y0 = y0.min(self.qy[i] - rr);
                y1 = y1.max(self.qy[i] + rr);
            }
            if bl.joined {
                top = top.min(y0);
            }
            let x0 = (x0.floor() as isize - r as isize).max(0) as usize;
            let x1 = ((x1.ceil() as isize + r as isize).min(lw as isize - 1)).max(-1);
            let y0 = (y0.floor() as isize - r as isize).max(0) as usize;
            let y1 = ((y1.ceil() as isize + r as isize).min(lh as isize - 1)).max(-1);
            if x1 < x0 as isize || y1 < y0 as isize {
                continue;
            }
            let (x1, y1) = (x1 as usize, y1 as usize);
            if !bl.joined {
                for yy in y0..=y1 {
                    self.one[yy * lw + x0..=yy * lw + x1].fill(0.0);
                }
            }
            for &i in ps {
                let (qx, qy) = (self.qx[i], self.qy[i]);
                let a0 = ((qx - rr).floor().max(x0 as f32)) as usize;
                let a1 = ((qx + rr).ceil().min(x1 as f32)) as usize;
                let b0 = ((qy - rr).floor().max(y0 as f32)) as usize;
                let b1 = ((qy + rr).ceil().min(y1 as f32)) as usize;
                for yy in b0..=b1 {
                    let dy = yy as f32 - qy;
                    let dy2 = dy * dy;
                    if dy2 >= r2 {
                        continue;
                    }
                    for xx in a0..=a1 {
                        let dx = xx as f32 - qx;
                        let q = (dx * dx + dy2) * inv;
                        if q < 1.0 {
                            let u = 1.0 - q;
                            let o = yy * lw + xx;
                            if bl.joined {
                                self.all[o] += u * u * u;
                            } else {
                                self.one[o] += u * u * u;
                            }
                        }
                    }
                }
            }
            if bl.joined {
                continue;
            }
            self.dome(false, lw, lh, x0, y0, x1, y1, r);
            // Smoothly joined with the rest: blobs that touch melt into one shape with a soft
            // neck between them, as wax does, and the neck stretches as they pull apart.
            let ks = 2.2;
            for yy in y0..=y1 {
                for xx in x0..=x1 {
                    let o = yy * lw + xx;
                    let (a, v) = (self.all[o], self.one[o]);
                    if v == 0.0 {
                        continue;
                    }
                    let m = a.max(v);
                    let gk = ks - (a - v).abs();
                    self.all[o] = if gk > 0.0 { m + gk * gk / (4.0 * ks) } else { m };
                }
            }
        }
        let slope = r as f32 * 0.9;
        // The light: the bulb under the lamp, shining up through the wax (thick wax glows, thin
        // edges let it through and catch it at the rim), and a soft highlight from the room.
        let kn = (0.45f32 * 0.45 + 0.7 * 0.7 + 1.0).sqrt();
        let (kx, ky, kz) = (-0.45 / kn, -0.7 / kn, 1.0 / kn);
        let bn = (0.9f32 * 0.9 + 0.44 * 0.44).sqrt();
        let (by, bz) = (0.9 / bn, 0.44 / bn);
        // Deep, saturated wax at the edges; the hot core is the lighter, warmer colour.
        let deep = [wax[0] * 0.42, wax[1] * 0.42, wax[2] * 0.42];
        // Soften the height a little, so blobs that join meet in a smooth valley, not a crease.
        blur(&mut self.hgt, &mut self.tmp, lw, lh, 1);
        // Central differences on the grid, interpolated per pixel: the edge and the light stay
        // smooth between grid points instead of stepping at each one.
        for yy in 0..lh {
            for xx in 0..lw {
                let o = yy * lw + xx;
                let lt = if xx > 0 { o - 1 } else { o };
                let rt = if xx < lw - 1 { o + 1 } else { o };
                let up = if yy > 0 { o - lw } else { o };
                let dn = if yy < lh - 1 { o + lw } else { o };
                self.grad[0][o] = (self.all[rt] - self.all[lt]) * 0.5;
                self.grad[1][o] = (self.all[dn] - self.all[up]) * 0.5;
                self.grad[2][o] = (self.hgt[lt] - self.hgt[rt]) * 0.5;
                self.grad[3][o] = (self.hgt[up] - self.hgt[dn]) * 0.5;
            }
        }
        let (all, hgt) = (&self.all, &self.hgt);
        let [gax, gay, ghx, ghy] = &self.grad;
        // Output pixels per field cell.
        let (kxs, kys) = (ow as f32 / lw as f32, oh as f32 / lh as f32);
        let k = kxs.min(kys);
        // Bilinear sample of a field at field coordinates.
        let sample = |f: &[f32], fx: f32, fy: f32| -> f32 {
            let fx = fx.clamp(0.0, (lw - 1) as f32);
            let fy = fy.clamp(0.0, (lh - 1) as f32);
            let (x0, y0) = (fx as usize, fy as usize);
            let (x1, y1) = ((x0 + 1).min(lw - 1), (y0 + 1).min(lh - 1));
            let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
            let a = f[y0 * lw + x0] + (f[y0 * lw + x1] - f[y0 * lw + x0]) * tx;
            let b = f[y1 * lw + x0] + (f[y1 * lw + x1] - f[y1 * lw + x0]) * tx;
            a + (b - a) * ty
        };
        let shade_row = |yy: usize, row: &mut [u8]| {
            let down = yy as f32 / oh as f32;
            // Nearer the bulb, brighter.
            let bulb = 0.35 + 0.65 * down * down;
            let fy = (yy as f32 + 0.5) / kys - 0.5;
            for xx in 0..ow {
                let p = xx * 4;
                let fx = (xx as f32 + 0.5) / kxs - 0.5;
                let fv = sample(all, fx, fy);
                if fv < SURFACE * 0.5 {
                    row[p..p + 4].fill(0);
                    continue;
                }
                // The edge, about a pixel wide at this size.
                let gx = sample(gax, fx, fy) / kxs;
                let gy = sample(gay, fx, fy) / kys;
                let alpha = ((fv - SURFACE) / ((gx * gx + gy * gy).sqrt() + 1e-5) * 0.9 + 0.5).clamp(0.0, 1.0);
                if alpha <= 0.0 {
                    row[p..p + 4].fill(0);
                    continue;
                }
                let h = sample(hgt, fx, fy);
                let mut nx = sample(ghx, fx, fy) * 2.0 * slope;
                let mut ny = sample(ghy, fx, fy) * 2.0 * slope;
                let inv = 1.0 / (nx * nx + ny * ny + 1.0).sqrt();
                nx *= inv;
                ny *= inv;
                let nz = inv;
                // How thick the wax is here (0 at the edge).
                let thick = (h * 0.8).clamp(0.0, 1.0);
                let thick = thick * thick * (3.0 - 2.0 * thick);
                // Light from below, through the underside.
                let under = (ny * by + nz * bz).max(0.0);
                // Rim: the bulb's light scattering out through the thin edge.
                let rim = (1.0 - nz).powf(1.6);
                let key = (nx * kx + ny * ky + nz * kz).max(0.0);
                let spec = key.powi(18) * 0.28;
                let heat = (thick * 0.75 + under * bulb * 0.5).min(1.0);
                let lit = 0.5 + 0.55 * bulb + 0.25 * under;
                for c in 0..3 {
                    let base = deep[c] + (wax[c] - deep[c]) * (0.35 + 0.65 * thick);
                    let hot = base + (core[c] - base) * heat * 0.8;
                    let v = hot * lit + core[c] * rim * bulb * 0.55 + 255.0 * spec;
                    // Premultiplied.
                    row[p + c] = (v.min(255.0) * alpha) as u8;
                }
                row[p + 3] = (alpha * 255.0) as u8;
            }
        };
        let _ = k;
        // Across the cores, in bands of rows.
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
        let band = oh.div_ceil(threads).max(1);
        std::thread::scope(|sc| {
            for (b, chunk) in img[..ow * oh * 4].chunks_mut(band * ow * 4).enumerate() {
                let shade_row = &shade_row;
                sc.spawn(move || {
                    for (i, row) in chunk.chunks_mut(ow * 4).enumerate() {
                        shade_row(b * band + i, row);
                    }
                });
            }
        });
    }
}



/// Box blur of `buf` in place (radius `r`, across into `tmp`, then down back into `buf`).
fn blur(buf: &mut [f32], tmp: &mut [f32], w: usize, h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    let ri = r as isize;
    for y in 0..h {
        let row = y * w;
        let mut acc = 0.0;
        for x in -ri..=ri {
            acc += buf[row + x.clamp(0, w as isize - 1) as usize];
        }
        for x in 0..w {
            tmp[row + x] = acc * inv;
            let add = (x as isize + ri + 1).min(w as isize - 1) as usize;
            let sub = (x as isize - ri).max(0) as usize;
            acc += buf[row + add] - buf[row + sub];
        }
    }
    for x in 0..w {
        let mut acc = 0.0;
        for y in -ri..=ri {
            acc += tmp[y.clamp(0, h as isize - 1) as usize * w + x];
        }
        for y in 0..h {
            buf[y * w + x] = acc * inv;
            let add = (y as isize + ri + 1).min(h as isize - 1) as usize;
            let sub = (y as isize - ri).max(0) as usize;
            acc += tmp[add * w + x] - tmp[sub * w + x];
        }
    }
}
