import type React from "react";
import { useEffect, useRef } from "react";
import { npCovered, useEngine } from "../lib/store";
import { themeVar } from "../lib/theme";
import { LAMPS, useArtColors, VizCfg, VizStyle } from "../lib/viz";
import { wantViz } from "../lib/demand";

export type { VizStyle } from "../lib/viz";

/** Smoothed bass level (0..1) of the master output, for things that pulse with the kick. */
export function bassLevel(): number {
  const snap = useEngine.getState().snap;
  const s = snap?.spectrum;
  if (!s?.length || !snap!.decks.some((d) => d.playing)) return 0;
  return (s[1] + s[2] + s[3] + s[4] + s[5]) / (5 * 255);
}

type Opts = Partial<Pick<VizCfg, "palette" | "c1" | "c2" | "sensitivity" | "smoothing" | "peaks" | "glow" | "lamp">>;

/** Canvas pixels drawn per frame, at most (it's stretched to fit beyond that): a big
 *  fullscreen canvas at 2x density is 8M pixels, which a software-rendered canvas can't
 *  fill 60 times a second. Styles that redraw the whole frame get less. */
const BUDGET = 2.2e6;
const BUDGET_FULLFRAME = 1.1e6;
const FULLFRAME = new Set<VizStyle>(["trails", "spectrogram", "kaleido", "aurora", "warp", "vortex"]);
/** Styles that paint over the last frame instead of clearing it. */
const FEEDBACK = new Set<VizStyle>(["trails", "kaleido", "warp", "vortex"]);
/** Frames closer together than this are skipped (caps 120/144 Hz screens near 60 fps). */
const MIN_FRAME_MS = 15;

type Rgb = [number, number, number];
const rgbCache = new Map<string, Rgb>();
let probe: CanvasRenderingContext2D | null = null;
/** Any CSS colour as RGB (canvas normalises it for us). */
function toRgb(col: string): Rgb {
  let v = rgbCache.get(col);
  if (v) return v;
  probe ??= document.createElement("canvas").getContext("2d")!;
  probe.fillStyle = "#000";
  probe.fillStyle = col;
  const s = String(probe.fillStyle);
  if (s.startsWith("#")) v = [parseInt(s.slice(1, 3), 16), parseInt(s.slice(3, 5), 16), parseInt(s.slice(5, 7), 16)];
  else {
    const m = s.match(/[\d.]+/g) ?? ["0", "0", "0"];
    v = [+m[0], +m[1], +m[2]];
  }
  rgbCache.set(col, v);
  return v;
}

/**
 * Real-time view of the master output (computed in the Rust engine, so it reflects EQ, FX
 * and the mix). Levels arrive ~30 times a second; drawing runs every display frame (up to
 * ~60 fps) and eases between them, so motion stays smooth.
 */
export function Visualizer({
  style = "bars",
  className = "",
  bands = 48,
  opacity = 1,
  innerRadius = 0.32,
  anchor,
  scale = 2,
  opts = {},
  fps,
}: {
  style?: VizStyle;
  className?: string;
  bands?: number;
  opacity?: number;
  /** Radial / rings: inner radius as a fraction of the smaller side. */
  innerRadius?: number;
  /** Centre the round styles on this element, sized `scale` times its width (the canvas
   *  itself can be much bigger, so nothing is cut off at its edges). */
  anchor?: React.RefObject<HTMLElement | null>;
  scale?: number;
  opts?: Opts;
  /** Frame-rate cap (the subtle ambient one doesn't need 60). */
  fps?: number;
}) {
  const ref = useRef<HTMLCanvasElement>(null);
  const optsRef = useRef(opts);
  optsRef.current = opts;
  const scaleRef = useRef(scale);
  scaleRef.current = scale;
  useEffect(() => {
    const c = ref.current!;
    const ctx = c.getContext("2d")!;
    const underNp = !c.closest(".npv-view");
    const minFrame = fps ? 1000 / fps - 2 : MIN_FRAME_MS;
    const unwant = wantViz();
    const level = new Float32Array(bands);
    const peak = new Float32Array(bands);
    const wave = new Float32Array(256);
    // Particles live in flat arrays (no allocation per frame).
    const MAXP = 700;
    const px = new Float32Array(MAXP), py = new Float32Array(MAXP), pvx = new Float32Array(MAXP), pvy = new Float32Array(MAXP);
    const plife = new Float32Array(MAXP), phue = new Float32Array(MAXP), pr = new Float32Array(MAXP);
    let pn = 0;
    // Starfield.
    const NSTARS = 420;
    const sx = new Float32Array(NSTARS), sy = new Float32Array(NSTARS), sz = new Float32Array(NSTARS);
    for (let i = 0; i < NSTARS; i++) { sx[i] = Math.random() * 2 - 1; sy[i] = Math.random() * 2 - 1; sz[i] = Math.random(); }
    // Scratch canvases: glow, the previous frame (trails), spectrogram history.
    const glowC = document.createElement("canvas"), glowX = glowC.getContext("2d")!;
    const glow2C = document.createElement("canvas"), glow2X = glow2C.getContext("2d")!;
    const prevC = document.createElement("canvas"), prevX = prevC.getContext("2d")!;
    const HIST = 480;
    const histC = document.createElement("canvas"), histX = histC.getContext("2d")!;
    histC.width = HIST; histC.height = bands;
    const column = histX.createImageData(1, bands);
    let histAt = 0;
    let lut: Uint8ClampedArray | null = null, lutKey = "";
    // Ridges: a history of spectrum rows.
    const RROWS = 34, RPTS = 72;
    const ridge = new Float32Array(RROWS * RPTS);
    let ridgeAt = 0, ridgeT = 0;
    // Lava lamp: wax blobs (position 0..1, rising speed, temperature) and a small canvas the
    // goo is worked out on, then stretched smooth over the view.
    const NLAVA = 9;
    const lx = new Float32Array(NLAVA), ly = new Float32Array(NLAVA), lvy = new Float32Array(NLAVA), lt = new Float32Array(NLAVA);
    for (let i = 0; i < NLAVA; i++) { lx[i] = 0.25 + Math.random() * 0.5; ly[i] = 0.2 + Math.random() * 0.75; lt[i] = Math.random(); }
    const lavaC = document.createElement("canvas"), lavaX = lavaC.getContext("2d")!;
    let lavaImg: ImageData | null = null;
    let lavaF = new Float32Array(0);
    const bx = new Float32Array(NLAVA + 2), by = new Float32Array(NLAVA + 2), br2 = new Float32Array(NLAVA + 2), bsx = new Float32Array(NLAVA + 2);

    let raf = 0;
    let last = performance.now();
    let spin = 0, travel = 0, hueT = 0;
    let drew = true;
    let quiet = 0; // seconds of silence (stateful styles keep fading for a moment)

    const draw = (now: number) => {
      raf = requestAnimationFrame(draw);
      if (now - last < minFrame) return;
      if (underNp && npCovered()) { last = now; return; }
      const o = optsRef.current;
      const dt = Math.min(0.1, (now - last) / 1000);
      last = now;
      const theme = { a: themeVar("--accent"), b: themeVar("--accent2") };
      const art = useArtColors.getState().colors;
      const pal = o.palette ?? "theme";
      const [ca, cb] = pal === "custom" ? [o.c1 ?? theme.a, o.c2 ?? theme.b] : pal === "art" && art ? art : [theme.a, theme.b];
      const rainbow = pal === "rainbow";
      hueT = (hueT + dt * 25) % 360;
      const colorAt = (f: number) => (rainbow ? `hsl(${Math.round((f * 300 + hueT) % 360)} 85% 62%)` : null);

      // Canvas size: CSS size x density, within the pixel budget.
      const cw = c.clientWidth, ch = c.clientHeight;
      if (!cw || !ch) return;
      const budget = FULLFRAME.has(style) ? BUDGET_FULLFRAME : BUDGET;
      const dpr = Math.min(window.devicePixelRatio || 1, Math.sqrt(budget / (cw * ch)));
      const W = Math.max(1, Math.floor(cw * dpr)), H = Math.max(1, Math.floor(ch * dpr));
      if (c.width !== W || c.height !== H) { c.width = W; c.height = H; drew = false; }

      const snap = useEngine.getState().snap;
      const spec = snap?.spectrum ?? [];
      const live = spec.length > 0 && snap!.decks.some((d) => d.playing);
      const sens = o.sensitivity ?? 1;
      const fall = 2 + (1 - (o.smoothing ?? 0.45)) * 10;
      let any = false;
      for (let i = 0; i < bands; i++) {
        // resample the engine's 64 log bands onto `bands`
        const raw = live ? spec[Math.min(spec.length - 1, Math.floor((i / bands) * spec.length))] / 255 : 0;
        const src = Math.min(1, Math.pow(raw, 1 / Math.max(0.3, sens)) * (0.6 + 0.4 * sens));
        const k = src > level[i] ? 1 - Math.exp(-dt * 30) : 1 - Math.exp(-dt * fall);
        level[i] += (src - level[i]) * k;
        peak[i] = Math.max(level[i], peak[i] - dt * 0.35);
        if (level[i] > 0.002 || peak[i] > 0.002) any = true;
      }
      const wv = snap?.wave ?? [];
      for (let i = 0; i < 256; i++) {
        const t = live && wv.length ? (wv[Math.floor((i * wv.length) / 256)] / 127) * Math.min(1.4, sens) : 0;
        wave[i] += (t - wave[i]) * (1 - Math.exp(-dt * 25));
        if (Math.abs(wave[i]) > 0.002) any = true;
      }
      quiet = any ? 0 : quiet + dt;
      // Silent: clear once, then leave the empty canvas alone (stateful styles fade out first).
      const stateful = FEEDBACK.has(style) || style === "spectrogram" || style === "stars" || style === "tunnel" || style === "ridges" || style === "aurora" || style === "synthwave" || style === "lava" || pn > 0;
      if (!any && !(stateful && quiet < 4)) {
        if (drew) ctx.clearRect(0, 0, W, H);
        drew = false;
        return;
      }
      drew = true;
      const bass = (level[0] + level[1] + level[2] + level[3]) / 4;
      const mids = level[Math.floor(bands * 0.45)] ?? 0;
      let side = Math.min(W, H);
      // Centre for the round styles: the anchor's middle, or the canvas's.
      let CX = W / 2, CY = H / 2;
      const an = anchor?.current;
      if (an) {
        const ar = an.getBoundingClientRect(), cr = c.getBoundingClientRect();
        const k = W / cw;
        CX = (ar.left + ar.width / 2 - cr.left) * k;
        CY = (ar.top + ar.height / 2 - cr.top) * k;
        side = ar.width * scaleRef.current * k;
      }

      if (FEEDBACK.has(style)) {
        // The last frame, zoomed and turned a touch and faded: everything leaves trails.
        if (prevC.width !== W || prevC.height !== H) { prevC.width = W; prevC.height = H; }
        prevX.clearRect(0, 0, W, H);
        prevX.drawImage(c, 0, 0);
        ctx.clearRect(0, 0, W, H);
        ctx.save();
        // How each style moves its echoes (the MilkDrop idea: zoom, turn, drift, fade).
        const t = now / 1000, sm = (o.smoothing ?? 0.45) * 0.1;
        let alpha = 0.86 + sm, rot = dt * (0.25 + bass * 0.8), z = 1 + dt * (0.9 + bass * 2.2), dx = 0, dy = 0, mirror = false;
        if (style === "kaleido") { alpha = 0.8 + sm; rot = -dt * (0.15 + bass * 0.5); z = 1 - dt * (0.25 + bass * 0.6); }
        else if (style === "warp") {
          alpha = 0.9 + sm * 0.6;
          rot = dt * 0.9 * Math.sin(t * 0.37) + dt * bass * 0.6;
          z = 1 + dt * (0.5 + bass * 2.6) * (1 + 0.6 * Math.sin(t * 0.71));
          dx = Math.sin(t * 0.53) * W * 0.004; dy = Math.cos(t * 0.41) * H * 0.004;
        } else if (style === "vortex") {
          alpha = 0.84 + sm;
          rot = dt * (1.1 + mids * 2.5);
          z = 1 - dt * (0.35 + bass * 0.9);
          mirror = true;
        }
        ctx.globalAlpha = alpha;
        ctx.translate(W / 2 + dx, H / 2 + dy);
        ctx.rotate(rot);
        ctx.scale(z, z);
        ctx.drawImage(prevC, -W / 2, -H / 2);
        if (mirror) {
          // A mirror image of the echoes on top: everything swirls symmetrically.
          ctx.scale(-1, 1);
          ctx.globalAlpha = alpha * 0.45;
          ctx.drawImage(prevC, -W / 2, -H / 2);
        }
        ctx.restore();
      } else if (style !== "spectrogram") {
        ctx.clearRect(0, 0, W, H);
      }
      ctx.globalAlpha = opacity;

      if (style === "radial") {
        const cx = CX, cy = CY;
        const r0 = side * innerRadius;
        const len = side * 0.5 - r0 - 4 * dpr;
        const n = bands * 2; // mirror around the circle
        spin += dt * 0.05;
        ctx.lineCap = "round";
        ctx.lineWidth = Math.max(2 * dpr, ((Math.PI * 2 * r0) / n) * 0.55);
        const paths = [new Path2D(), new Path2D()];
        for (let j = 0; j < n; j++) {
          const i = j < bands ? j : n - 1 - j;
          const a = (j / n) * Math.PI * 2 - Math.PI / 2 + spin;
          const l = 2 * dpr + level[i] * len;
          const cos = Math.cos(a), sin = Math.sin(a);
          if (rainbow) {
            ctx.strokeStyle = colorAt(i / bands)!;
            ctx.beginPath();
            ctx.moveTo(cx + cos * r0, cy + sin * r0);
            ctx.lineTo(cx + cos * (r0 + l), cy + sin * (r0 + l));
            ctx.stroke();
          } else {
            const p = paths[j % 2];
            p.moveTo(cx + cos * r0, cy + sin * r0);
            p.lineTo(cx + cos * (r0 + l), cy + sin * (r0 + l));
          }
        }
        if (!rainbow) {
          ctx.strokeStyle = ca; ctx.stroke(paths[0]);
          ctx.strokeStyle = cb; ctx.stroke(paths[1]);
        }
      } else if (style === "line") {
        const grad = ctx.createLinearGradient(0, H, 0, 0);
        grad.addColorStop(0, ca);
        grad.addColorStop(1, cb);
        const path = new Path2D();
        path.moveTo(0, H);
        let x0 = 0, y0 = H - level[0] * H * 0.92;
        path.lineTo(x0, y0);
        for (let i = 1; i < bands; i++) {
          const x1 = (i / (bands - 1)) * W, y1 = H - level[i] * H * 0.92;
          path.quadraticCurveTo(x0, y0, (x0 + x1) / 2, (y0 + y1) / 2);
          x0 = x1; y0 = y1;
        }
        path.lineTo(W, y0);
        path.lineTo(W, H);
        path.closePath();
        ctx.globalAlpha = opacity * 0.35;
        ctx.fillStyle = grad;
        ctx.fill(path);
        ctx.globalAlpha = opacity;
        ctx.strokeStyle = rainbow ? colorAt(0.5)! : cb;
        ctx.lineWidth = 2.5 * dpr;
        ctx.stroke(path);
      } else if (style === "wave") {
        ctx.lineWidth = 3 * dpr;
        ctx.lineJoin = "round";
        for (const [k, col, a] of [[1, ca, 1], [0.6, cb, 0.5]] as const) {
          ctx.globalAlpha = opacity * a;
          ctx.strokeStyle = rainbow ? colorAt(k)! : col;
          ctx.beginPath();
          for (let i = 0; i < 256; i++) {
            const x = (i / 255) * W;
            const y = H / 2 + wave[i] * H * 0.42 * k;
            i ? ctx.lineTo(x, y) : ctx.moveTo(x, y);
          }
          ctx.stroke();
        }
      } else if (style === "rings") {
        const cx = CX, cy = CY;
        const base = side * innerRadius;
        const groups = 6;
        for (let g = 0; g < groups; g++) {
          const from = Math.floor((g / groups) * bands), to = Math.floor(((g + 1) / groups) * bands);
          let v = 0;
          for (let i = from; i < to; i++) v += level[i];
          v /= Math.max(1, to - from);
          const r = base + (g + 1) * side * 0.045 + v * side * 0.08;
          ctx.globalAlpha = opacity * (0.25 + v * 0.75);
          ctx.strokeStyle = colorAt(g / groups) ?? (g % 2 ? cb : ca);
          ctx.lineWidth = (2 + v * 7) * dpr;
          ctx.beginPath();
          ctx.arc(cx, cy, r, 0, Math.PI * 2);
          ctx.stroke();
        }
      } else if (style === "particles") {
        const cx = CX, cy = CY;
        const r0 = side * innerRadius;
        const spawn = live ? Math.floor(bass * bass * 26 + mids * 6) : 0;
        for (let s = 0; s < spawn && pn < MAXP; s++, pn++) {
          const a = Math.random() * Math.PI * 2;
          const sp = (60 + Math.random() * 220 + bass * 420) * dpr;
          px[pn] = cx + Math.cos(a) * r0; py[pn] = cy + Math.sin(a) * r0;
          pvx[pn] = Math.cos(a) * sp; pvy[pn] = Math.sin(a) * sp;
          plife[pn] = 1; phue[pn] = Math.random(); pr[pn] = (1 + Math.random() * 2.5) * dpr;
        }
        // Move, drop the dead (in place), and draw in a few batches by colour and fade.
        const BUCKETS = 4;
        const batch: Path2D[] = Array.from({ length: BUCKETS * 2 }, () => new Path2D());
        let k = 0;
        const drag = 1 - dt * 0.6, grow = 1 + bass;
        for (let i = 0; i < pn; i++) {
          let x = px[i] + pvx[i] * dt, y = py[i] + pvy[i] * dt;
          const life = plife[i] - dt * 0.55;
          if (life <= 0 || x < -20 || y < -20 || x > W + 20 || y > H + 20) continue;
          px[k] = x; py[k] = y; pvx[k] = pvx[i] * drag; pvy[k] = pvy[i] * drag; plife[k] = life; phue[k] = phue[i]; pr[k] = pr[i];
          if (rainbow) {
            ctx.globalAlpha = opacity * life;
            ctx.fillStyle = colorAt(phue[k])!;
            ctx.beginPath();
            ctx.arc(x, y, pr[k] * grow, 0, Math.PI * 2);
            ctx.fill();
          } else {
            const p = batch[Math.min(BUCKETS - 1, Math.floor(life * BUCKETS)) * 2 + (phue[k] > 0.5 ? 1 : 0)];
            const r = pr[k] * grow;
            p.moveTo(x + r, y);
            p.arc(x, y, r, 0, Math.PI * 2);
          }
          k++;
        }
        pn = k;
        if (!rainbow) {
          for (let b = 0; b < BUCKETS * 2; b++) {
            ctx.globalAlpha = opacity * ((Math.floor(b / 2) + 0.5) / BUCKETS);
            ctx.fillStyle = b % 2 ? cb : ca;
            ctx.fill(batch[b]);
          }
        }
        ctx.globalAlpha = opacity * (0.3 + bass * 0.7);
        ctx.strokeStyle = ca;
        ctx.lineWidth = (2 + bass * 6) * dpr;
        ctx.beginPath();
        ctx.arc(cx, cy, r0 * (1 + bass * 0.08), 0, Math.PI * 2);
        ctx.stroke();
      } else if (style === "trails") {
        // A circular scope over a spectrum ring, painted onto the trails.
        const cx = W / 2, cy = H / 2;
        const r = side * (0.16 + bass * 0.06);
        ctx.lineWidth = (2 + bass * 3) * dpr;
        ctx.lineJoin = "round";
        ctx.strokeStyle = colorAt(0.2) ?? ca;
        ctx.beginPath();
        for (let i = 0; i <= 256; i++) {
          const a = (i / 256) * Math.PI * 2 + spin;
          const rr = r + wave[i % 256] * side * 0.12;
          const x = cx + Math.cos(a) * rr, y = cy + Math.sin(a) * rr;
          i ? ctx.lineTo(x, y) : ctx.moveTo(x, y);
        }
        ctx.stroke();
        spin += dt * (0.3 + mids);
        const n = bands;
        ctx.lineWidth = Math.max(1.5 * dpr, ((Math.PI * 2 * r * 1.6) / n) * 0.4);
        ctx.lineCap = "round";
        const p = new Path2D();
        for (let i = 0; i < n; i++) {
          const a = (i / n) * Math.PI * 2 - spin * 0.5;
          const r1 = r * 1.6, r2 = r1 + level[i] * side * 0.22;
          p.moveTo(cx + Math.cos(a) * r1, cy + Math.sin(a) * r1);
          p.lineTo(cx + Math.cos(a) * r2, cy + Math.sin(a) * r2);
        }
        ctx.strokeStyle = colorAt(0.7) ?? cb;
        ctx.stroke(p);
      } else if (style === "tunnel") {
        // Polygons flying out of the middle; their corners kick with the spectrum.
        const cx = W / 2 + Math.sin(now / 2300) * W * 0.04, cy = H / 2 + Math.cos(now / 3100) * H * 0.04;
        travel += dt * (0.35 + bass * 2.2);
        spin += dt * (0.15 + mids * 0.6);
        const RINGS = 22, SIDES = 6;
        ctx.lineJoin = "round";
        for (let k = RINGS - 1; k >= 0; k--) {
          const d = (k + 1 - (travel % 1)) / RINGS; // 1 = far, ~0 = at the screen
          const r = (side * 0.035) / Math.max(0.03, d);
          if (r > Math.hypot(W, H)) continue;
          const id = Math.floor(travel) - k; // which ring this is, for its colour
          ctx.globalAlpha = opacity * Math.min(1, (1 - d) * 1.6);
          ctx.strokeStyle = colorAt((id * 0.07) % 1) ?? (id % 2 ? cb : ca);
          ctx.lineWidth = Math.max(1, (1.5 + bass * 4) * dpr * (1 / Math.max(0.15, d)) * 0.25);
          ctx.beginPath();
          for (let j = 0; j <= SIDES; j++) {
            const a = (j / SIDES) * Math.PI * 2 + spin + k * 0.12;
            const lv = level[Math.floor(((j % SIDES) / SIDES) * bands * 0.7)];
            const rr = r * (1 + lv * 0.35);
            const x = cx + Math.cos(a) * rr, y = cy + Math.sin(a) * rr;
            j ? ctx.lineTo(x, y) : ctx.moveTo(x, y);
          }
          ctx.stroke();
        }
      } else if (style === "stars") {
        // Flying through stars; the kick hits the throttle.
        const cx = W / 2, cy = H / 2;
        const speed = 0.12 + bass * 1.8 + (live ? 0.05 : 0);
        const f = side * 0.5;
        const paths = [new Path2D(), new Path2D()];
        ctx.lineCap = "round";
        for (let i = 0; i < NSTARS; i++) {
          const z0 = sz[i];
          let z = z0 - dt * speed;
          if (z <= 0.02) { sx[i] = Math.random() * 2 - 1; sy[i] = Math.random() * 2 - 1; sz[i] = 1; continue; }
          sz[i] = z;
          const x1 = cx + (sx[i] / z) * f, y1 = cy + (sy[i] / z) * f;
          if (x1 < 0 || y1 < 0 || x1 > W || y1 > H) { sz[i] = 1; sx[i] = Math.random() * 2 - 1; sy[i] = Math.random() * 2 - 1; continue; }
          const x0 = cx + (sx[i] / z0) * f, y0 = cy + (sy[i] / z0) * f;
          const p = paths[i % 2];
          p.moveTo(x0, y0);
          p.lineTo(x1 + 0.01, y1);
        }
        ctx.lineWidth = (1.2 + bass * 1.5) * dpr;
        ctx.strokeStyle = colorAt(0.1) ?? ca; ctx.stroke(paths[0]);
        ctx.strokeStyle = colorAt(0.6) ?? cb; ctx.stroke(paths[1]);
        const g = ctx.createRadialGradient(cx, cy, 0, cx, cy, side * (0.08 + bass * 0.2));
        g.addColorStop(0, ca);
        g.addColorStop(1, "transparent");
        ctx.globalAlpha = opacity * (0.15 + bass * 0.5);
        ctx.fillStyle = g;
        ctx.fillRect(0, 0, W, H);
      } else if (style === "spectrogram") {
        // A scrolling picture of the spectrum: time runs right to left, bass at the bottom.
        const key = rainbow ? "rainbow" : ca + cb;
        if (key !== lutKey) {
          lutKey = key;
          lut = new Uint8ClampedArray(256 * 3);
          const a = toRgb(ca), b = toRgb(cb);
          for (let i = 0; i < 256; i++) {
            const t = i / 255;
            let rgb: Rgb;
            if (rainbow) {
              const h = (1 - t) * 260, s = 0.85, l = t * 0.6;
              const q = l < 0.5 ? l * (1 + s) : l + s - l * s, pp = 2 * l - q;
              const hue = (x: number) => { x = ((x % 1) + 1) % 1; return x < 1 / 6 ? pp + (q - pp) * 6 * x : x < 0.5 ? q : x < 2 / 3 ? pp + (q - pp) * (2 / 3 - x) * 6 : pp; };
              rgb = [hue(h / 360 + 1 / 3) * 255, hue(h / 360) * 255, hue(h / 360 - 1 / 3) * 255];
            } else if (t < 0.5) {
              const u = t * 2;
              rgb = [a[0] * u, a[1] * u, a[2] * u];
            } else if (t < 0.85) {
              const u = (t - 0.5) / 0.35;
              rgb = [a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u, a[2] + (b[2] - a[2]) * u];
            } else {
              const u = (t - 0.85) / 0.15;
              rgb = [b[0] + (255 - b[0]) * u, b[1] + (255 - b[1]) * u, b[2] + (255 - b[2]) * u];
            }
            lut[i * 3] = rgb[0]; lut[i * 3 + 1] = rgb[1]; lut[i * 3 + 2] = rgb[2];
          }
        }
        const d = column.data;
        for (let i = 0; i < bands; i++) {
          const v = Math.min(255, Math.round(Math.pow(level[i], 1.35) * 255)) * 3;
          const row = (bands - 1 - i) * 4;
          d[row] = lut![v]; d[row + 1] = lut![v + 1]; d[row + 2] = lut![v + 2]; d[row + 3] = 255;
        }
        histX.putImageData(column, histAt, 0);
        histAt = (histAt + 1) % HIST;
        // Oldest on the left: the part after the write point, then the part before it.
        ctx.clearRect(0, 0, W, H);
        ctx.imageSmoothingEnabled = true;
        const left = HIST - histAt;
        const wl = (left / HIST) * W;
        if (left > 0) ctx.drawImage(histC, histAt, 0, left, bands, 0, 0, wl, H);
        if (histAt > 0) ctx.drawImage(histC, 0, 0, histAt, bands, wl, 0, W - wl, H);
      } else if (style === "kaleido") {
        // A spectrum petal mirrored round the middle, over its own fading echoes.
        const cx = W / 2, cy = H / 2;
        const SEG = 8, half = Math.PI / SEG;
        spin += dt * (0.12 + mids * 0.5);
        const n = Math.floor(bands * 0.7);
        const petal = new Path2D(), dots = new Path2D();
        for (let i = 0; i < n; i++) {
          const r = side * (0.04 + (i / n) * 0.5);
          const a = Math.min(half * 0.95, level[i] * half * 1.4);
          const x = Math.cos(a) * r, y = Math.sin(a) * r;
          i ? petal.lineTo(x, y) : petal.moveTo(x, y);
          if (level[i] > 0.55) { const d = (1.5 + level[i] * 4) * dpr; dots.moveTo(x + d, y); dots.arc(x, y, d, 0, Math.PI * 2); }
        }
        ctx.lineWidth = (1.5 + bass * 3) * dpr;
        ctx.lineJoin = "round";
        for (let g = 0; g < SEG; g++) {
          ctx.save();
          ctx.translate(cx, cy);
          ctx.rotate(spin + (g / SEG) * Math.PI * 2);
          for (const m of [1, -1]) {
            ctx.save();
            ctx.scale(1, m);
            ctx.strokeStyle = colorAt(((g / SEG) + hueT / 360) % 1) ?? (m > 0 ? ca : cb);
            ctx.stroke(petal);
            ctx.fillStyle = colorAt(((g / SEG) + 0.5 + hueT / 360) % 1) ?? (m > 0 ? cb : ca);
            ctx.fill(dots);
            ctx.restore();
          }
          ctx.restore();
        }
      } else if (style === "warp") {
        // A spirograph of the waveform, colours cycling, thrown into the warping echoes.
        const cx = W / 2, cy = H / 2;
        const t = now / 1000;
        spin += dt * (0.4 + mids * 1.5);
        const lobes = 3 + Math.round((Math.sin(t * 0.13) + 1) * 2); // 3..7, drifting
        const r0 = side * (0.12 + bass * 0.12);
        for (const [k, off] of [[0, 0], [1, 0.5]] as const) {
          ctx.beginPath();
          for (let i = 0; i <= 256; i++) {
            const a = (i / 256) * Math.PI * 2;
            const rr = r0 * (1 + 0.45 * Math.sin(a * lobes + spin * (k ? -1.3 : 1))) + wave[i % 256] * side * 0.16;
            const x = cx + Math.cos(a + spin * 0.3) * rr, y = cy + Math.sin(a + spin * 0.3) * rr;
            i ? ctx.lineTo(x, y) : ctx.moveTo(x, y);
          }
          ctx.lineWidth = (1.5 + bass * 4) * dpr;
          ctx.strokeStyle = `hsl(${Math.round((hueT * 2 + off * 360 + bass * 90) % 360)} 90% ${55 + bass * 20}%)`;
          if (pal === "custom") ctx.strokeStyle = k ? cb : ca;
          ctx.stroke();
        }
      } else if (style === "vortex") {
        // Spectrum spokes spun into a mirrored whirlpool.
        const cx = W / 2, cy = H / 2;
        spin += dt * (0.6 + bass * 2);
        const n = Math.floor(bands * 0.6);
        ctx.lineCap = "round";
        for (let i = 0; i < n; i++) {
          if (level[i] < 0.08) continue;
          const a = (i / n) * Math.PI * 2 + spin;
          const r1 = side * 0.04, r2 = r1 + level[i] * side * 0.38;
          ctx.strokeStyle = colorAt(i / n) ?? `hsl(${Math.round((i / n) * 200 + hueT * 3) % 360} 85% 60%)`;
          ctx.lineWidth = (1 + level[i] * 4) * dpr;
          ctx.beginPath();
          ctx.moveTo(cx + Math.cos(a) * r1, cy + Math.sin(a) * r1);
          ctx.lineTo(cx + Math.cos(a + level[i] * 0.6) * r2, cy + Math.sin(a + level[i] * 0.6) * r2);
          ctx.stroke();
        }
      } else if (style === "lava") {
        // A lava lamp: wax warms at the bottom and rises, cools at the top and sinks, and blobs
        // merge and pinch apart on the way (a metaball field). The kick turns up the heat; each
        // blob swells with its slice of the spectrum.
        const t = now / 1000;
        // Worked out at up to 420 px across (each blob only touches the pixels it reaches), then
        // stretched smooth over the view.
        const LW = Math.max(160, Math.min(420, Math.round(W / 2.5))), LH = Math.max(60, Math.round((LW * H) / W));
        if (lavaC.width !== LW || lavaC.height !== LH) { lavaC.width = LW; lavaC.height = LH; lavaImg = lavaX.createImageData(LW, LH); lavaF = new Float32Array(LW * LH); }
        const heat = 0.18 + bass * 1.4;
        for (let b = 0; b < NLAVA; b++) {
          if (ly[b] > 0.78) lt[b] = Math.min(1, lt[b] + dt * heat);
          else if (ly[b] < 0.3) lt[b] = Math.max(0, lt[b] - dt * 0.3);
          // Warm wax (t > .5) floats up (y shrinks), cool wax sinks.
          lvy[b] += (0.5 - lt[b]) * 0.22 * dt;
          lvy[b] *= 1 - dt * 0.7;
          lvy[b] = Math.max(-0.16, Math.min(0.16, lvy[b]));
          ly[b] += lvy[b] * dt * (0.7 + bass * 1.2);
          if (ly[b] < 0.04) { ly[b] = 0.04; lvy[b] = Math.abs(lvy[b]) * 0.3; }
          if (ly[b] > 0.97) { ly[b] = 0.97; lvy[b] = -Math.abs(lvy[b]) * 0.3; }
          lx[b] = Math.max(0.15, Math.min(0.85, lx[b] + Math.sin(t * 0.27 + b * 1.9) * dt * 0.018));
          const from = Math.floor((b / NLAVA) * bands * 0.8), to = Math.max(from + 1, Math.floor(((b + 1) / NLAVA) * bands * 0.8));
          let g = 0;
          for (let k = from; k < to; k++) g += level[k];
          g /= to - from;
          // Size on screen (radius, in lamp pixels); the field reaches a bit further so neighbours
          // reach out and merge.
          const rr = (0.035 + (b % 3) * 0.01 + g * 0.035) * LW;
          bx[b] = lx[b] * LW; by[b] = ly[b] * LH; br2[b] = (rr / 0.61) ** 2; bsx[b] = 1;
        }
        // The pool of wax at the bottom and a little at the top, wide and flat.
        const poolR = LH * (0.16 + bass * 0.03), capR = LH * 0.07;
        bx[NLAVA] = LW / 2; by[NLAVA] = LH * 1.08; br2[NLAVA] = (poolR / 0.61) ** 2; bsx[NLAVA] = poolR / (LW * 0.6);
        bx[NLAVA + 1] = LW / 2; by[NLAVA + 1] = -LH * 0.03; br2[NLAVA + 1] = (capR / 0.61) ** 2; bsx[NLAVA + 1] = capR / (LW * 0.3);
        // A lamp colourway: its wax, lit brighter in the middle, in its coloured liquid.
        const lamp = o.lamp ? LAMPS.find((l) => l[0] === o.lamp) : undefined;
        const waxRgb = lamp ? toRgb(lamp[1]) : null;
        const edge = waxRgb ?? toRgb(colorAt(t * 0.02 % 1) ?? ca);
        // Thick wax glows warmer and brighter where the bulb shines through it.
        const core: Rgb = waxRgb ? [waxRgb[0] + (255 - waxRgb[0]) * 0.3, waxRgb[1] + (225 - waxRgb[1]) * 0.3, waxRgb[2] + (160 - waxRgb[2]) * 0.3] : toRgb(colorAt((t * 0.02 + 0.15) % 1) ?? cb);
        if (lamp) {
          // The liquid: brightest over the bulb at the bottom, darker up top.
          const liq = toRgb(lamp[2]);
          const lg = ctx.createLinearGradient(0, 0, 0, H);
          lg.addColorStop(0, `rgba(${liq[0] * 0.35}, ${liq[1] * 0.35}, ${liq[2] * 0.35}, 0.85)`);
          lg.addColorStop(1, `rgba(${liq[0]}, ${liq[1]}, ${liq[2]}, ${0.85 + bass * 0.15})`);
          ctx.fillStyle = lg;
          ctx.fillRect(0, 0, W, H);
        }
        const d = lavaImg!.data;
        const NB = NLAVA + 2;
        // Each blob's pull fades to nothing at its reach ((1 - d²/R²)³), so blobs stay apart
        // until they're close, then bridge and merge. Added up over just the box it reaches.
        lavaF.fill(0);
        for (let b = 0; b < NB; b++) {
          const R = Math.sqrt(br2[b]);
          const rx = R / bsx[b], ry = R / 0.8; // a touch taller than wide
          const x0 = Math.max(0, Math.floor(bx[b] - rx)), x1 = Math.min(LW - 1, Math.ceil(bx[b] + rx));
          const y0 = Math.max(0, Math.floor(by[b] - ry)), y1 = Math.min(LH - 1, Math.ceil(by[b] + ry));
          const inv = 1 / br2[b], sxb = bsx[b];
          for (let y = y0; y <= y1; y++) {
            const ddy = (y - by[b]) * 0.8, dy2 = ddy * ddy;
            let o = y * LW + x0;
            for (let x = x0; x <= x1; x++, o++) {
              const ddx = (x - bx[b]) * sxb;
              const q = (ddx * ddx + dy2) * inv;
              if (q < 1) { const u = 1 - q; lavaF[o] += u * u * u; }
            }
          }
        }
        for (let y = 0, p = 0, o = 0; y < LH; y++) {
          for (let x = 0; x < LW; x++, p += 4, o++) {
            const f = lavaF[o];
            if (f < 0.2) { d[p + 3] = 0; continue; }
            const a = f >= 0.26 ? 1 : (f - 0.2) / 0.06;
            const k = Math.min(1, (f - 0.26) / 0.6);
            const m = k > 0 ? k : 0;
            // Lit from below and inside: the edges darker, the thick middle bright.
            const lift = 0.65 + 0.35 * (y / LH);
            d[p] = (edge[0] + (core[0] - edge[0]) * m) * lift;
            d[p + 1] = (edge[1] + (core[1] - edge[1]) * m) * lift;
            d[p + 2] = (edge[2] + (core[2] - edge[2]) * m) * lift;
            d[p + 3] = a * 255;
          }
        }
        lavaX.putImageData(lavaImg!, 0, 0);
        // The lamp's glow behind, from the bulb at the bottom.
        const glow = ctx.createRadialGradient(W / 2, H * 1.05, 0, W / 2, H * 1.05, H * (0.9 + bass * 0.3));
        glow.addColorStop(0, `rgba(${edge[0]}, ${edge[1]}, ${edge[2]}, ${0.22 + bass * 0.25})`);
        glow.addColorStop(1, "transparent");
        ctx.fillStyle = glow;
        ctx.fillRect(0, 0, W, H);
        ctx.imageSmoothingEnabled = true;
        ctx.imageSmoothingQuality = "high";
        ctx.drawImage(lavaC, 0, 0, W, H);
      } else if (style === "aurora") {
        // Curtains of light: each a slice of the spectrum, swaying and lifting with it.
        const t = now / 1000;
        const RIB = 5;
        ctx.globalCompositeOperation = "lighter";
        for (let r = 0; r < RIB; r++) {
          const from = Math.floor((r / RIB) * bands * 0.8), to = Math.floor(((r + 1) / RIB) * bands * 0.8);
          let g = 0;
          for (let i = from; i < to; i++) g += level[i];
          g /= Math.max(1, to - from);
          const base = H * (0.3 + r * 0.08);
          const amp = H * (0.04 + g * 0.12);
          const tall = H * (0.12 + g * 0.35);
          const col = colorAt(r / RIB) ?? (r % 2 ? cb : ca);
          const top = new Path2D();
          const STEP = Math.max(6, Math.round(W / 90));
          const ys: number[] = [];
          for (let x = 0; x <= W + STEP; x += STEP) {
            const y = base + Math.sin(x / W * 5.5 + t * (0.35 + r * 0.11) + r * 1.7) * amp + Math.sin(x / W * 13 - t * (0.6 + r * 0.07)) * amp * 0.35;
            ys.push(y);
            x ? top.lineTo(x, y) : top.moveTo(x, y);
          }
          const sheet = new Path2D(top);
          for (let k = ys.length - 1; k >= 0; k--) sheet.lineTo(k * STEP, ys[k] + tall);
          sheet.closePath();
          const grad = ctx.createLinearGradient(0, base - amp, 0, base + tall + amp);
          grad.addColorStop(0, col);
          grad.addColorStop(1, "transparent");
          ctx.globalAlpha = opacity * (0.12 + g * 0.45);
          ctx.fillStyle = grad;
          ctx.fill(sheet);
          ctx.globalAlpha = opacity * (0.35 + g * 0.65);
          ctx.strokeStyle = col;
          ctx.lineWidth = (1 + g * 2.5) * dpr;
          ctx.stroke(top);
        }
        ctx.globalCompositeOperation = "source-over";
      } else if (style === "ridges") {
        // Stacked lines, newest at the front, like the old pulsar plot on that album cover.
        ridgeT += dt;
        if (ridgeT > 0.06) {
          ridgeT = 0;
          ridgeAt = (ridgeAt + 1) % RROWS;
          for (let i = 0; i < RPTS; i++) {
            const f = Math.abs(i / (RPTS - 1) - 0.5) * 2; // 0 middle .. 1 edge
            const lv = level[Math.min(bands - 1, Math.floor(f * bands * 0.75))];
            const win = Math.pow(Math.max(0, 1 - f * 1.15), 1.6);
            ridge[ridgeAt * RPTS + i] = lv * win * (0.85 + Math.random() * 0.3);
          }
        }
        const x0 = W * 0.2, x1 = W * 0.8, top = H * 0.16, bottom = H * 0.86;
        const gapY = (bottom - top) / RROWS;
        const amp = gapY * 7;
        const bg = themeVar("--bg") || "#000";
        ctx.lineWidth = 1.6 * dpr;
        ctx.lineJoin = "round";
        for (let k = 0; k < RROWS; k++) {
          const row = (ridgeAt + 1 + k) % RROWS; // oldest first (at the top, behind)
          const y = top + k * gapY;
          const path = new Path2D();
          for (let i = 0; i < RPTS; i++) {
            const x = x0 + (i / (RPTS - 1)) * (x1 - x0);
            const v = y - ridge[row * RPTS + i] * amp;
            i ? path.lineTo(x, v) : path.moveTo(x, v);
          }
          const fill = new Path2D(path);
          fill.lineTo(x1, y + gapY);
          fill.lineTo(x0, y + gapY);
          fill.closePath();
          ctx.globalAlpha = 1;
          ctx.fillStyle = bg;
          ctx.fill(fill);
          ctx.globalAlpha = opacity * (0.35 + (k / RROWS) * 0.65);
          ctx.strokeStyle = colorAt(k / RROWS) ?? (k === RROWS - 1 ? cb : ca);
          ctx.stroke(path);
        }
      } else if (style === "synthwave") {
        // A striped sun over spectrum mountains and a grid that races with the kick.
        const hz = H * 0.58;
        travel += dt * (0.5 + bass * 3);
        const sunR = side * (0.2 + bass * 0.025);
        const sx0 = W / 2, sy0 = hz - sunR * 0.35;
        const sg = ctx.createLinearGradient(0, sy0 - sunR, 0, sy0 + sunR);
        sg.addColorStop(0, colorAt(0.12) ?? cb);
        sg.addColorStop(1, colorAt(0.85) ?? ca);
        ctx.save();
        ctx.beginPath();
        ctx.rect(0, 0, W, hz);
        ctx.clip();
        ctx.fillStyle = sg;
        ctx.beginPath();
        ctx.arc(sx0, sy0, sunR, 0, Math.PI * 2);
        ctx.fill();
        // Slits through the lower half of the sun, scrolling down.
        ctx.globalCompositeOperation = "destination-out";
        for (let k = 0; k < 7; k++) {
          const f = ((k + (travel * 0.3) % 1) / 7);
          const y = sy0 + f * sunR;
          ctx.fillRect(sx0 - sunR, y, sunR * 2, Math.max(1, f * sunR * 0.09));
        }
        ctx.globalCompositeOperation = "source-over";
        // Mountains: the spectrum mirrored about the middle.
        const m = new Path2D();
        const NM = 48;
        m.moveTo(0, hz);
        for (let i = 0; i <= NM; i++) {
          const f = Math.abs(i / NM - 0.5) * 2;
          const lv = level[Math.min(bands - 1, Math.floor((1 - f) * bands * 0.6))];
          m.lineTo((i / NM) * W, hz - (0.02 + lv * 0.22 * (0.4 + f)) * H);
        }
        m.lineTo(W, hz);
        m.closePath();
        ctx.fillStyle = themeVar("--bg") || "#000";
        ctx.fill(m);
        ctx.strokeStyle = colorAt(0.6) ?? ca;
        ctx.lineWidth = 1.5 * dpr;
        ctx.stroke(m);
        ctx.restore();
        // The grid.
        const grid = new Path2D();
        const LINES = 14;
        for (let k = 0; k < LINES; k++) {
          const z = 1 + k - (travel % 1);
          const y = hz + (H - hz) / z;
          grid.moveTo(0, y); grid.lineTo(W, y);
        }
        const V = 18;
        for (let i = -V; i <= V; i++) {
          grid.moveTo(W / 2 + i * W * 0.012, hz);
          grid.lineTo(W / 2 + i * W * 0.16, H);
        }
        const gg = ctx.createLinearGradient(0, hz, 0, H);
        gg.addColorStop(0, "transparent");
        gg.addColorStop(1, colorAt(0.8) ?? cb);
        ctx.globalAlpha = opacity * (0.6 + bass * 0.4);
        ctx.strokeStyle = gg;
        ctx.lineWidth = (1 + bass * 1.5) * dpr;
        ctx.stroke(grid);
      } else {
        const gap = Math.max(1, Math.round(W / bands / 4));
        const bw = (W - gap * (bands - 1)) / bands;
        const grad = ctx.createLinearGradient(0, H, 0, 0);
        grad.addColorStop(0, ca);
        grad.addColorStop(1, cb);
        const rad = Math.min(bw / 2, 3 * dpr);
        const body = new Path2D(), caps = new Path2D();
        const showPeaks = style !== "mirror" && (o.peaks ?? true);
        for (let i = 0; i < bands; i++) {
          const x = i * (bw + gap);
          const p = rainbow ? new Path2D() : body;
          if (style === "mirror") {
            const h = Math.max(dpr, level[i] * H * 0.5);
            p.rect(x, H / 2 - h, bw, h * 2);
          } else {
            const h = Math.max(dpr, level[i] * H);
            p.roundRect(x, H - h, bw, h, [rad, rad, 0, 0]);
          }
          if (rainbow) { ctx.fillStyle = colorAt(i / bands)!; ctx.fill(p); }
          if (showPeaks) caps.rect(x, H - peak[i] * H - 2 * dpr, bw, Math.max(1, 2 * dpr));
        }
        if (!rainbow) { ctx.fillStyle = grad; ctx.fill(body); }
        if (showPeaks) { ctx.fillStyle = rainbow ? colorAt(0.5)! : cb; ctx.fill(caps); }
      }
      ctx.globalAlpha = 1;

      // Glow: a soft copy of the frame added on top, made by drawing it small and stretching it
      // back (far cheaper than canvas shadows, which blur every shape separately).
      // (Not for trails: each frame copies the last, so the glow would build up to white.)
      if (o.glow && style !== "spectrogram" && !FEEDBACK.has(style) && style !== "ridges") {
        const gw = Math.max(1, Math.round(W / 5)), gh = Math.max(1, Math.round(H / 5));
        if (glowC.width !== gw || glowC.height !== gh) { glowC.width = gw; glowC.height = gh; }
        const gw2 = Math.max(1, Math.round(W / 14)), gh2 = Math.max(1, Math.round(H / 14));
        if (glow2C.width !== gw2 || glow2C.height !== gh2) { glow2C.width = gw2; glow2C.height = gh2; }
        glowX.clearRect(0, 0, gw, gh);
        glowX.drawImage(c, 0, 0, gw, gh);
        glow2X.clearRect(0, 0, gw2, gh2);
        glow2X.drawImage(glowC, 0, 0, gw2, gh2);
        ctx.save();
        ctx.globalCompositeOperation = "lighter";
        ctx.imageSmoothingEnabled = true;
        ctx.globalAlpha = 0.45;
        ctx.drawImage(glowC, 0, 0, W, H);
        ctx.globalAlpha = 0.35;
        ctx.drawImage(glow2C, 0, 0, W, H);
        ctx.restore();
      }
    };
    raf = requestAnimationFrame(draw);
    return () => { cancelAnimationFrame(raf); unwant(); };
  }, [style, bands, opacity, innerRadius, anchor, fps]);
  return <canvas ref={ref} className={`viz ${className}`} />;
}
