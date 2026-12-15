/**
 * A lava lamp, simulated rather than animated.
 *
 * Each blob of wax is a soft body of particles, moved by Clavet, Beaudoin & Poulin's
 * "Particle-based viscoelastic fluid simulation" (2005), the usual solver for goo: it moves
 * particles straight to where their neighbours' crowding says they should be (double density
 * relaxation), so a blob keeps its volume and holds together (a sparse surface pulls in:
 * surface tension), stays soft and thick (viscosity), and never blows up. So blobs squash
 * against each other and against the pool and jiggle back, stretch and flatten as the liquid
 * drags at their skin, and round out again when they slow. Separate blobs only push apart:
 * they press together and slide off rather than stick (in a real lamp a film of liquid keeps
 * them apart).
 *
 * Each blob has a temperature, with the lag that makes a real lamp cycle: the bulb warms the
 * pool, which bulges over it and lets go of a hot blob (it necks and pinches off as it pulls
 * away); the blob cools on the way up, slower the bigger it is, so it rises well after it has
 * started cooling, turns, sinks, and melts back into the pool, or warms again near the bottom
 * and turns back up before it gets there.
 *
 * Drawn the way 2D metaball shaders draw goo: every particle adds a soft field, summed within
 * a blob (one smooth shape) and softly maxed between blobs (blobs that touch stay two). A blob
 * leaving or melting into the pool is summed with it instead, so it necks. The field is lit as
 * if it were a surface: from the bulb below, with a glossy highlight in front and a darker,
 * see-through rim.
 */

export type Rgb = [number, number, number];

/** Particle spacing, in lamp widths. */
const D0 = 0.028;
/** How far a particle's neighbours reach. */
const H = D0 * 2.1;
/** How close two blobs come before they push back (they squash meanwhile). */
const APART = D0 * 1.15;
/** Solver steps a second; velocities are in lamp widths a step. */
const TICKS = 180;
/** Rest density, its stiffness, the near-density push, and the push between blobs. */
const RHO0 = 2.6;
const K = 0.035;
const KN = 0.16;
const KX = 0.35;
/** Rise or sink per unit of warmth (a step squared), and the liquid's drag (a step). */
const BUOY = 8e-6;
const DRAG = 0.006;
const VMAX = 0.0012;
/** Thickness inside a blob, and of the liquid film between blobs. */
const VISC = 0.5;
const VISC_APART = 0.08;
/** Share of the lamp the wax fills, and the most free blobs at once. */
const WAX = 0.17;
const MAX_BLOBS = 9;
/** Particle field reach for drawing, and the level the surface sits at. */
const R_DRAW = D0 * 3.1;
const SURFACE = 1.45;
/** Most particles one lamp holds (blobs plus pool). */
const CAP = 520;

interface Blob {
  /** Warmth: above 0.5 it's lighter than the liquid. */
  t: number;
  /** Still joined to the pool (leaving it, or melting back in): drawn as one with it. */
  joined: boolean;
  /** Melting into the pool: 0 (just touched) .. 1 (gone). */
  melt: number;
  /** For the spectrum: which slice it swells with. */
  key: number;
}

export class LavaLamp {
  /** Height over width of the lamp the simulation was set up for. */
  aspect = 0;
  /** The lamp's size: its shorter side is 1 (so wax is the same size in a tall or wide view). */
  w = 1;
  h = 1;
  /** Free particles (in blobs). */
  n = 0;
  x = new Float32Array(CAP);
  y = new Float32Array(CAP);
  vx = new Float32Array(CAP);
  vy = new Float32Array(CAP);
  /** Which blob (index into `blobs`). */
  of = new Int32Array(CAP);
  blobs: Blob[] = [];
  /** Wax in the pool, in particles' worth. */
  pool = 0;
  /** All the wax, in particles' worth. */
  total = 0;
  /** The pool warming towards letting go of its next blob (0..1). */
  charge = 0;
  private bulgeX = 0.5;
  private time = 0;
  private keys = 0;
  private px = new Float32Array(CAP);
  private py = new Float32Array(CAP);
  private rho = new Float32Array(CAP);
  private near = new Float32Array(CAP);
  private pairs: number[] = [];
  // Drawing buffers (per pixel): one blob's field, and all of it together; the pool's surface.
  private one = new Float32Array(0);
  private all = new Float32Array(0);
  private surf = new Float32Array(0);
  private qx = new Float32Array(0);
  private qy = new Float32Array(0);
  private hgt = new Float32Array(0);
  private cov = new Float32Array(0);
  private tmp = new Float32Array(0);
  private lc = new Float32Array(0);
  private lb = new Float32Array(0);
  private bw = 0;
  private bh = 0;

  /** Set up for a lamp `aspect` times taller than wide: a pool at the bottom, a few blobs about. */
  reset(aspect: number) {
    this.aspect = aspect;
    this.w = aspect >= 1 ? 1 : 1 / aspect;
    this.h = this.w * aspect;
    const total = (this.total = Math.max(60, Math.min(CAP, Math.round((WAX * this.w * this.h) / (D0 * D0 * 0.87)))));
    this.n = 0;
    this.blobs = [];
    this.pool = total;
    this.charge = Math.random() * 0.6;
    this.bulgeX = this.w / 2;
    for (let k = 0; k < 7; k++) {
      const size = 10 + Math.floor(Math.random() * 12);
      if (this.pool - size < total * 0.35) break;
      this.pool -= size;
      const warm = Math.random() < 0.5;
      // Somewhere clear of the others (blobs started on top of each other would burst apart).
      const r = D0 * 0.6 * Math.sqrt(size) + D0;
      let cx = this.w / 2, cy = this.h * 0.4;
      for (let tries = 0; tries < 40; tries++) {
        cx = 0.12 * this.w + r + Math.random() * (0.76 * this.w - 2 * r);
        cy = this.h * (0.1 + Math.random() * 0.55);
        let clear = true;
        for (let i = 0; i < this.n && clear; i++) clear = Math.hypot(this.x[i] - cx, this.y[i] - cy) > r + D0;
        if (clear) break;
      }
      this.spawn(cx, cy, size, warm ? 0.65 : 0.35, false);
    }
  }

  /** Height of the pool's surface at `x` (lamp widths, measured down from the top). */
  surface(x: number) {
    const t = this.time;
    const level = (this.pool * D0 * D0 * 0.87) / this.w;
    const swell = 0.3 * D0 * (Math.sin(x * 7 + t * 0.31) + 0.7 * Math.sin(x * 13 - t * 0.47 + 1.3));
    const bulge = this.charge ** 1.5 * D0 * 1.8 * Math.exp(-(((x - this.bulgeX) / 0.1) ** 2));
    return this.h - level - swell - bulge;
  }

  /** A blob of `size` particles round (cx, cy), packed in a disc. */
  private spawn(cx: number, cy: number, size: number, t: number, joined: boolean) {
    const b = this.blobs.length;
    this.blobs.push({ t, joined, melt: 0, key: this.keys++ });
    for (let k = 0; k < size && this.n < CAP; k++) {
      const a = k * 2.39996, r = D0 * 0.6 * Math.sqrt(k + 0.5);
      const i = this.n++;
      this.x[i] = cx + Math.cos(a) * r;
      this.y[i] = cy + Math.sin(a) * r * 1.1;
      this.vx[i] = 0;
      this.vy[i] = 0;
      this.of[i] = b;
    }
  }

  /** Move on by `dt` seconds. `heat` scales the bulb (1 = normal; the kick turns it up). */
  step(dt: number, heat: number) {
    const ticks = Math.max(1, Math.min(9, Math.round(Math.min(dt, 0.05) * TICKS)));
    const sec = 1 / TICKS;
    for (let s = 0; s < ticks; s++) {
      this.time += sec;
      this.tickBlobs(sec, heat);
      this.tickParticles();
    }
  }

  /** Temperatures, the pool letting go of blobs, and blobs melting back in. */
  private tickBlobs(sec: number, heat: number) {
    const { blobs, x, y, of } = this;
    const A = this.h;
    const nb = blobs.length;
    // Each blob's middle, lowest point and size.
    const cx = new Float32Array(nb), cy = new Float32Array(nb), low = new Float32Array(nb), size = new Int32Array(nb);
    for (let i = 0; i < this.n; i++) {
      const b = of[i];
      cx[b] += x[i]; cy[b] += y[i]; size[b]++;
      if (y[i] > low[b]) low[b] = y[i];
    }
    for (let b = 0; b < nb; b++) {
      const bl = blobs[b];
      if (!size[b]) continue;
      cx[b] /= size[b]; cy[b] /= size[b];
      const floor = this.surface(cx[b]);
      // Leaving the pool, it's still being heated by the bulb. Free, it eases towards the
      // liquid's temperature through its surface (big blobs slower): cool up top, and warm
      // enough right down by the pool that a sinking blob may turn back up before it lands.
      const depth = cy[b] / A;
      if (bl.joined && !bl.melt) bl.t += (1 - bl.t) * 0.35 * heat * sec;
      else {
        // The cap at the top is the coolest place: wax that reaches it loses heat faster.
        const cap = depth < 0.12 ? 3 : 1;
        bl.t += (0.05 + 0.6 * depth ** 4 - bl.t) * ((0.16 * cap) / Math.sqrt(size[b])) * sec;
      }
      // Leaving the pool: joined until it's clear of the surface.
      if (bl.joined && !bl.melt && low[b] < floor - D0 * 1.3) bl.joined = false;
      // Cool wax that settles onto the pool melts in.
      if (!bl.joined && bl.t < 0.5 && low[b] > floor - D0 * 0.8) {
        bl.joined = true;
        bl.melt = 0.001;
      }
      if (bl.melt > 0) bl.melt = Math.min(1, bl.melt + sec / 2.2);
    }
    // Melted away: its wax goes into the pool.
    for (let b = nb - 1; b >= 0; b--) {
      if (blobs[b].melt < 1 && size[b] > 0) continue;
      this.pool += size[b];
      let w = 0;
      for (let i = 0; i < this.n; i++) {
        if (of[i] === b) continue;
        this.x[w] = x[i]; this.y[w] = y[i]; this.vx[w] = this.vx[i]; this.vy[w] = this.vy[i];
        this.rho[w] = this.rho[i];
        of[w] = of[i] > b ? of[i] - 1 : of[i];
        w++;
      }
      this.n = w;
      blobs.splice(b, 1);
    }
    // The pool warms and bulges over the bulb, and lets go of a blob when it's ready.
    const room = blobs.length < MAX_BLOBS && this.pool > this.total * 0.32;
    this.charge = Math.max(0, Math.min(1, this.charge + (room ? 0.14 * heat * sec : -0.1 * sec)));
    if (this.charge >= 1) {
      const sizeNew = Math.min(this.pool - Math.round(this.total * 0.22), 10 + Math.floor(Math.random() * 14));
      const bx = this.bulgeX;
      const top = this.surface(bx);
      this.charge = 0;
      this.pool -= sizeNew;
      const r = D0 * 0.6 * Math.sqrt(sizeNew);
      this.spawn(bx, top + r * 0.35, sizeNew, 0.95, true);
      this.bulgeX = this.w * (0.5 + (Math.random() - 0.5) * 0.24);
    }
  }

  /** One solver step for the particles. */
  private tickParticles() {
    const { n, x, y, vx, vy, of, blobs, px, py, rho, near } = this;
    const A = this.h;
    // Buoyancy, and the liquid's drag (harder on a blob's skin: it streams and flattens).
    for (let i = 0; i < n; i++) {
      const bl = blobs[of[i]];
      // Wax's density changes sharply around its melting point: a little warmer or cooler than
      // that and it's well on its way up or down (no dawdling at the turn).
      const lift = bl.melt > 0 ? -0.6 : 0.5 * Math.tanh((bl.t - 0.5) * 5);
      vy[i] -= lift * BUOY;
      const skin = Math.max(0, Math.min(1, 1 - rho[i] / (RHO0 * 1.1)));
      const drag = DRAG * (0.4 + 2 * skin);
      vx[i] *= 1 - drag; vy[i] *= 1 - drag;
      // Never faster than wax moves (keeps a hard knock from flinging it).
      const sp = Math.hypot(vx[i], vy[i]);
      if (sp > VMAX) { vx[i] *= VMAX / sp; vy[i] *= VMAX / sp; }
    }
    // Neighbours within H, and thickness: closing speed soaked up.
    const pairs = this.pairs;
    pairs.length = 0;
    for (let i = 0; i < n; i++) {
      const xi = x[i], yi = y[i];
      for (let j = i + 1; j < n; j++) {
        const dx = x[j] - xi;
        if (dx > H || dx < -H) continue;
        const dy = y[j] - yi, d2 = dx * dx + dy * dy;
        if (d2 >= H * H) continue;
        pairs.push(i, j);
        const d = Math.sqrt(d2) || 1e-6, ux = dx / d, uy = dy / d;
        const u = (vx[i] - vx[j]) * ux + (vy[i] - vy[j]) * uy;
        if (u > 0) {
          const imp = (1 - d / H) * (of[i] === of[j] ? VISC : VISC_APART) * u * 0.5;
          vx[i] -= imp * ux; vy[i] -= imp * uy;
          vx[j] += imp * ux; vy[j] += imp * uy;
        }
      }
    }
    // Move, then relax: towards rest density inside a blob, apart between blobs.
    for (let i = 0; i < n; i++) { px[i] = x[i]; py[i] = y[i]; x[i] += vx[i]; y[i] += vy[i]; }
    rho.fill(0, 0, n); near.fill(0, 0, n);
    for (let k = 0; k < pairs.length; k += 2) {
      const i = pairs[k], j = pairs[k + 1];
      if (of[i] !== of[j]) continue;
      const dx = x[j] - x[i], dy = y[j] - y[i], d = Math.sqrt(dx * dx + dy * dy);
      if (d >= H) continue;
      const q = 1 - d / H, q2 = q * q;
      rho[i] += q2; rho[j] += q2; near[i] += q2 * q; near[j] += q2 * q;
    }
    for (let k = 0; k < pairs.length; k += 2) {
      const i = pairs[k], j = pairs[k + 1];
      const dx = x[j] - x[i], dy = y[j] - y[i], d = Math.sqrt(dx * dx + dy * dy) || 1e-6;
      let D: number;
      if (of[i] === of[j]) {
        if (d >= H) continue;
        const q = 1 - d / H;
        const P = K * (rho[i] + rho[j] - 2 * RHO0) * 0.5, Pn = KN * (near[i] + near[j]) * 0.5;
        D = H * (P * q + Pn * q * q);
      } else {
        if (d >= APART) continue;
        const q = 1 - d / APART;
        D = H * KX * q * q;
      }
      const ux = (dx / d) * D * 0.5, uy = (dy / d) * D * 0.5;
      x[i] -= ux; y[i] -= uy; x[j] += ux; y[j] += uy;
    }
    // The glass, and the pool's surface (which blobs rest on and squash against, unless
    // they're leaving or melting into it); velocity from how far each actually moved.
    const wall = D0 * 0.5;
    for (let i = 0; i < n; i++) {
      if (x[i] < wall) x[i] = wall;
      if (x[i] > this.w - wall) x[i] = this.w - wall;
      if (y[i] < wall) y[i] = wall;
      const bl = blobs[of[i]];
      // Melting wax settles down into the pool.
      if (bl.melt > 0) y[i] += 0.0005 + bl.melt * 0.001;
      const floor = bl.joined ? A + D0 * 3 : this.surface(x[i]) - D0 * 0.45;
      if (y[i] > floor) y[i] += (floor - y[i]) * 0.5;
      vx[i] = x[i] - px[i]; vy[i] = y[i] - py[i];
    }
  }

  /**
   * How deep in the wax each pixel of `src`'s field is, within (x0, y0)-(x1, y1), as a dome
   * over each shape, maxed into `hgt`: the wax's coverage blurred about a blob's radius `r`
   * (twice each way). Near an edge that's about half; in the middle of a blob, full. Rescaled
   * and rounded off like a circle's profile, it's highest in the middle, as a ball of wax is.
   */
  private dome(src: Float32Array, LW: number, LH: number, x0: number, y0: number, x1: number, y1: number, r: number) {
    const w = x1 - x0 + 1, h = y1 - y0 + 1;
    if (w <= 0 || h <= 0) return;
    const { lc, lb, tmp, hgt } = this;
    for (let yy = 0; yy < h; yy++) {
      const gy0 = y0 + yy;
      const up = gy0 > 0 ? -LW : 0, dn = gy0 < LH - 1 ? LW : 0;
      for (let xx = 0, o = gy0 * LW + x0, l = yy * w; xx < w; xx++, o++, l++) {
        const f = src[o];
        if (f < SURFACE * 0.5) { lc[l] = 0; continue; }
        const gx0 = x0 + xx;
        const lt = gx0 > 0 ? -1 : 0, rt = gx0 < LW - 1 ? 1 : 0;
        const gx = (src[o + rt] - src[o + lt]) * 0.5, gy = (src[o + dn] - src[o + up]) * 0.5;
        const a0 = (f - SURFACE) / (Math.sqrt(gx * gx + gy * gy) + 1e-4) + 0.5;
        lc[l] = a0 <= 0 ? 0 : a0 >= 1 ? 1 : a0;
      }
    }
    blur(lc, lb, tmp, w, h, r);
    blur(lb, lb, tmp, w, h, r);
    // Scaled to its own deepest point: a small blob is as round as a big one.
    let peak = 0.35;
    for (let l = 0; l < w * h; l++) if (lc[l] > 0 && lb[l] > peak) peak = lb[l];
    const lo = peak * 0.3, span = peak - lo;
    for (let yy = 0; yy < h; yy++) {
      for (let xx = 0, o = (y0 + yy) * LW + x0, l = yy * w; xx < w; xx++, o++, l++) {
        if (lc[l] <= 0) continue;
        const k = (lb[l] - lo) / span;
        if (k <= 0) continue;
        const v = Math.sqrt(k >= 1 ? 1 : k);
        if (v > hgt[o]) hgt[o] = v;
      }
    }
  }

  /**
   * Draw into `img` (LW x LH pixels, the lamp stretched over it): wax only, the rest left clear.
   * `wax`: its colour at the edges; `core`: where it's thick and lit through. `swell`: 0..1 for a
   * blob's key (a slice of the spectrum), each blob a touch bigger with its share.
   */
  draw(img: ImageData, wax: Rgb, core: Rgb, swell: (key: number) => number) {
    const LW = img.width, LH = img.height, d = img.data;
    if (this.bw !== LW || this.bh !== LH) {
      this.bw = LW; this.bh = LH;
      this.one = new Float32Array(LW * LH);
      this.all = new Float32Array(LW * LH);
      this.surf = new Float32Array(LW);
    }
    const N = LW * LH;
    if (this.cov.length !== N) {
      this.cov = new Float32Array(N); this.hgt = new Float32Array(N); this.tmp = new Float32Array(N);
      this.lc = new Float32Array(N); this.lb = new Float32Array(N);
    }
    const { n, x, y, of, blobs, one, all, surf, hgt } = this;
    const sx = LW / this.w, sy = LH / this.h;
    const Rpx = R_DRAW * sx;
    // How far in the wax's depth is reckoned (about a blob's radius): see `dome`.
    const r = Math.max(2, Math.round(D0 * 2.6 * sx));
    hgt.fill(0);
    // The pool: its field rises steadily below its surface (so it lights as a rounded edge).
    const G = 1.1 / Rpx;
    let top = LH;
    for (let c = 0; c < LW; c++) {
      surf[c] = this.surface(((c + 0.5) / LW) * this.w) * sy;
      if (surf[c] < top) top = surf[c];
    }
    for (let yy = 0, o = 0; yy < LH; yy++) {
      for (let c = 0; c < LW; c++, o++) {
        const f = SURFACE + (yy - surf[c]) * G;
        all[o] = f > 0 ? Math.min(f, 4) : 0;
      }
    }
    // The blobs: joined ones first (summed with the pool, so they neck), then free ones.
    const members: number[][] = blobs.map(() => []);
    for (let i = 0; i < n; i++) members[of[i]].push(i);
    const order = blobs.map((_, b) => b).sort((a, b) => Number(blobs[b].joined) - Number(blobs[a].joined));
    const qxs = this.qx.length >= n ? this.qx : (this.qx = new Float32Array(CAP));
    const qys = this.qy.length >= n ? this.qy : (this.qy = new Float32Array(CAP));
    let pooled = false;
    for (const b of order.concat(-1)) {
      // The pool and the blobs joined to it are all in: give them their dome (one, together).
      if (!pooled && (b < 0 || !blobs[b].joined)) {
        pooled = true;
        this.dome(all, LW, LH, 0, Math.max(0, Math.floor(top) - 2 * r), LW - 1, LH - 1, r);
      }
      if (b < 0) break;
      const ps = members[b];
      if (!ps.length) continue;
      const bl = blobs[b];
      // Drawn stretched along its way, the faster the longer (keeping its size): rising wax
      // pulls out tall, and rounds up again as it slows.
      let mx = 0, my = 0, mvx = 0, mvy = 0;
      for (const i of ps) { mx += x[i]; my += y[i]; mvx += this.vx[i]; mvy += this.vy[i]; }
      mx /= ps.length; my /= ps.length; mvx /= ps.length; mvy /= ps.length;
      const sp = Math.hypot(mvx, mvy) * TICKS;
      const st = 1 + Math.min(0.3, sp * 5);
      const ux = sp > 1e-5 ? (mvx * TICKS) / sp : 0, uy = sp > 1e-5 ? (mvy * TICKS) / sp : 1;
      for (const i of ps) {
        const dx = x[i] - mx, dy = y[i] - my;
        const along = dx * ux + dy * uy, across = dy * ux - dx * uy;
        const a2 = along * st, c2 = across / Math.sqrt(st);
        qxs[i] = (mx + a2 * ux - c2 * uy) * sx;
        qys[i] = (my + a2 * uy + c2 * ux) * sy;
      }
      const shrink = bl.melt > 0 ? 1 - bl.melt * 0.3 : 1;
      const R = Rpx * (1 + 0.12 * swell(bl.key)) * shrink;
      const R2 = R * R, inv = 1 / R2;
      let x0 = LW, x1 = 0, y0 = LH, y1 = 0;
      for (const i of ps) {
        const qx = qxs[i], qy = qys[i];
        x0 = Math.min(x0, qx - R); x1 = Math.max(x1, qx + R);
        y0 = Math.min(y0, qy - R); y1 = Math.max(y1, qy + R);
      }
      if (bl.joined) top = Math.min(top, y0);
      // A margin round it for its dome's blur.
      x0 = Math.max(0, Math.floor(x0) - r); x1 = Math.min(LW - 1, Math.ceil(x1) + r);
      y0 = Math.max(0, Math.floor(y0) - r); y1 = Math.min(LH - 1, Math.ceil(y1) + r);
      if (x0 > x1 || y0 > y1) continue;
      const target = bl.joined ? all : one;
      if (!bl.joined) for (let yy = y0; yy <= y1; yy++) one.fill(0, yy * LW + x0, yy * LW + x1 + 1);
      for (const i of ps) {
        const qx = qxs[i], qy = qys[i];
        const a0 = Math.max(x0, Math.floor(qx - R)), a1 = Math.min(x1, Math.ceil(qx + R));
        const b0 = Math.max(y0, Math.floor(qy - R)), b1 = Math.min(y1, Math.ceil(qy + R));
        for (let yy = b0; yy <= b1; yy++) {
          const dy = yy - qy, dy2 = dy * dy;
          if (dy2 >= R2) continue;
          let o = yy * LW + a0;
          for (let xx = a0; xx <= a1; xx++, o++) {
            const dx = xx - qx;
            const q = (dx * dx + dy2) * inv;
            if (q < 1) { const u = 1 - q; target[o] += u * u * u; }
          }
        }
      }
      if (bl.joined) continue;
      // Its own dome: where it presses against another, each surface dips into the crease
      // between them, so they read as two balls of wax, not one.
      this.dome(one, LW, LH, x0, y0, x1, y1, r);
      // Softly maxed with the rest: blobs that touch press together, with a little fillet
      // where they meet, but stay two.
      const KS = 0.8;
      for (let yy = y0; yy <= y1; yy++) {
        let o = yy * LW + x0;
        for (let xx = x0; xx <= x1; xx++, o++) {
          const a = all[o], v = one[o];
          if (v === 0) continue;
          const m = a > v ? a : v;
          const g = KS - Math.abs(a - v);
          all[o] = g > 0 ? m + (g * g) / (4 * KS) : m;
        }
      }
    }
    // Light it as 3D wax, over the domes. First where the wax is: each pixel's coverage, a crisp edge smoothed
    // over about one pixel whatever the blob's size (from the field's slope there).
    const { cov } = this;
    for (let yy = 0, o = 0; yy < LH; yy++) {
      const up = yy > 0 ? -LW : 0, dn = yy < LH - 1 ? LW : 0;
      for (let xx = 0; xx < LW; xx++, o++) {
        const f = all[o];
        if (f < SURFACE * 0.5) { cov[o] = 0; continue; }
        const lt = xx > 0 ? -1 : 0, rt = xx < LW - 1 ? 1 : 0;
        const gx = (all[o + rt] - all[o + lt]) * 0.5, gy = (all[o + dn] - all[o + up]) * 0.5;
        // Feathered over a pixel and a half: it stays smooth stretched up to the view.
        const a0 = (f - SURFACE) / (1.5 * (Math.sqrt(gx * gx + gy * gy) + 1e-4)) + 0.5;
        cov[o] = a0 <= 0 ? 0 : a0 >= 1 ? 1 : a0;
      }
    }
    const slope = r * 0.9;
    // A soft light in front, above and to the left (a hint of roundness), and the bulb below
    // shining up through the wax.
    const kn = Math.sqrt(0.45 * 0.45 + 0.7 * 0.7 + 1), kx = -0.45 / kn, ky = -0.7 / kn, kz = 1 / kn;
    const bn = Math.sqrt(0.9 * 0.9 + 0.44 * 0.44), by = 0.9 / bn, bz = 0.44 / bn;
    for (let yy = 0, p = 0, o = 0; yy < LH; yy++) {
      const down = yy / LH;
      const bulb = 0.3 + 0.7 * down * down;
      const up = yy > 0 ? -LW : 0, dn = yy < LH - 1 ? LW : 0;
      for (let xx = 0; xx < LW; xx++, p += 4, o++) {
        const alpha = cov[o];
        if (alpha <= 0) { d[p + 3] = 0; continue; }
        const lt = xx > 0 ? -1 : 0, rt = xx < LW - 1 ? 1 : 0;
        let nx = (hgt[o + lt] - hgt[o + rt]) * slope, ny = (hgt[o + up] - hgt[o + dn]) * slope;
        const inv = 1 / Math.sqrt(nx * nx + ny * ny + 1);
        nx *= inv; ny *= inv;
        const nz = inv;
        // Rounded shading from the key light, never fully dark (the wax glows).
        const lam = nx * kx + ny * ky + nz * kz;
        const key = lam > 0 ? lam : 0;
        // The bulb through the wax: the underside catches it, and the thick middle glows.
        const ul = ny * by + nz * bz;
        const under = (ul > 0 ? ul : 0) * bulb;
        // Real wax (Mathmos' lamps, say) reads as soft, matte, almost flat colour: lit through
        // from the bulb below, a little brighter where it's thick, a touch deeper at its edges.
        // So the roundness is only a hint, and there's no shine.
        const g0 = hgt[o] * 0.35 + under * 0.45 + down * 0.25, glow = g0 > 1 ? 1 : g0;
        const shade = 0.8 + 0.12 * key + 0.15 * under - 0.12 * (1 - nz);
        for (let c = 0; c < 3; c++) {
          const v = (wax[c] + (core[c] - wax[c]) * glow) * shade;
          d[p + c] = v > 255 ? 255 : v;
        }
        d[p + 3] = alpha * 255;
      }
    }
  }
}

/** Box blur of `src` into `out` (may be the same array), radius `r`, across then down. */
function blur(src: Float32Array, out: Float32Array, tmp: Float32Array, w: number, h: number, r: number) {
  const inv = 1 / (2 * r + 1);
  for (let y = 0; y < h; y++) {
    const row = y * w;
    let acc = 0;
    for (let x = -r; x <= r; x++) acc += src[row + Math.min(w - 1, Math.max(0, x))];
    for (let x = 0; x < w; x++) {
      tmp[row + x] = acc * inv;
      acc += src[row + Math.min(w - 1, x + r + 1)] - src[row + Math.max(0, x - r)];
    }
  }
  for (let x = 0; x < w; x++) {
    let acc = 0;
    for (let y = -r; y <= r; y++) acc += tmp[Math.min(h - 1, Math.max(0, y)) * w + x];
    for (let y = 0; y < h; y++) {
      out[y * w + x] = acc * inv;
      acc += tmp[Math.min(h - 1, y + r + 1) * w + x] - tmp[Math.max(0, y - r) * w + x];
    }
  }
}
