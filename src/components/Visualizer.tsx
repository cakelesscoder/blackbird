import { useEffect, useRef } from "react";
import { useEngine } from "../lib/store";
import { themeVar } from "../lib/theme";
import { useArtColors, VizCfg, VizStyle } from "../lib/viz";

export type { VizStyle } from "../lib/viz";


/** Smoothed bass level (0..1) of the master output, for things that pulse with the kick. */
export function bassLevel(): number {
  const snap = useEngine.getState().snap;
  const s = snap?.spectrum;
  if (!s?.length || !snap!.decks.some((d) => d.playing)) return 0;
  return (s[1] + s[2] + s[3] + s[4] + s[5]) / (5 * 255);
}

type Opts = Partial<Pick<VizCfg, "palette" | "c1" | "c2" | "sensitivity" | "smoothing" | "peaks" | "glow">>;

/**
 * Real-time view of the master output (computed in the Rust engine, so it
 * reflects EQ, FX and the mix). Spectrum styles rise fast and fall gently.
 */
export function Visualizer({
  style = "bars",
  className = "",
  bands = 48,
  opacity = 1,
  innerRadius = 0.32,
  opts = {},
}: {
  style?: VizStyle;
  className?: string;
  bands?: number;
  opacity?: number;
  /** Radial / rings: inner radius as a fraction of the smaller side. */
  innerRadius?: number;
  opts?: Opts;
}) {
  const ref = useRef<HTMLCanvasElement>(null);
  const optsRef = useRef(opts);
  optsRef.current = opts;
  useEffect(() => {
    const c = ref.current!;
    const ctx = c.getContext("2d")!;
    const level = new Float32Array(bands);
    const peak = new Float32Array(bands);
    const wave = new Float32Array(256);
    let parts: { x: number; y: number; vx: number; vy: number; life: number; hue: number; r: number }[] = [];
    let raf = 0;
    let last = performance.now();
    let spinAngle = 0;
    let drew = true;
    const draw = (now: number) => {
      raf = requestAnimationFrame(draw);
      // ~30 fps: smooth enough for a visualiser, half the work on 60 Hz screens.
      if (now - last < 28) return;
      const o = optsRef.current;
      const dt = Math.min(0.1, (now - last) / 1000);
      last = now;
      const theme = { a: themeVar("--accent"), b: themeVar("--accent2") };
      const art = useArtColors.getState().colors;
      const pal = o.palette ?? "theme";
      const [ca, cb] = pal === "custom" ? [o.c1 ?? theme.a, o.c2 ?? theme.b] : pal === "art" && art ? art : [theme.a, theme.b];
      const rainbow = pal === "rainbow";
      const colorAt = (f: number) => (rainbow ? `hsl(${Math.round((f * 300 + now / 40) % 360)} 85% 62%)` : null);

      const dpr = window.devicePixelRatio || 1;
      const W = Math.floor(c.clientWidth * dpr), H = Math.floor(c.clientHeight * dpr);
      if (!W || !H) return;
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
      // Silent: clear once, then leave the empty canvas alone.
      if (drew) ctx.clearRect(0, 0, W, H);
      drew = any || parts.length > 0;
      if (!drew) return;
      ctx.globalAlpha = opacity;
      ctx.shadowBlur = o.glow ? 14 * dpr : 0;
      ctx.shadowColor = ca;
      const bass = (level[0] + level[1] + level[2] + level[3]) / 4;

      if (style === "radial") {
        const cx = W / 2, cy = H / 2;
        const r0 = Math.min(W, H) * innerRadius;
        const len = Math.min(W, H) * 0.5 - r0 - 4 * dpr;
        const n = bands * 2; // mirror around the circle
        spinAngle += dt * 0.05;
        ctx.lineCap = "round";
        ctx.lineWidth = Math.max(2 * dpr, ((Math.PI * 2 * r0) / n) * 0.55);
        for (let j = 0; j < n; j++) {
          const i = j < bands ? j : n - 1 - j;
          const a = (j / n) * Math.PI * 2 - Math.PI / 2 + spinAngle;
          const l = 2 * dpr + level[i] * len;
          ctx.strokeStyle = colorAt(i / bands) ?? (j % 2 ? cb : ca);
          ctx.beginPath();
          ctx.moveTo(cx + Math.cos(a) * r0, cy + Math.sin(a) * r0);
          ctx.lineTo(cx + Math.cos(a) * (r0 + l), cy + Math.sin(a) * (r0 + l));
          ctx.stroke();
        }
      } else if (style === "line") {
        const grad = ctx.createLinearGradient(0, H, 0, 0);
        grad.addColorStop(0, ca);
        grad.addColorStop(1, cb);
        const pts = Array.from({ length: bands }, (_, i) => [(i / (bands - 1)) * W, H - level[i] * H * 0.92] as const);
        const path = new Path2D();
        path.moveTo(0, H);
        path.lineTo(pts[0][0], pts[0][1]);
        for (let i = 1; i < pts.length; i++) {
          const [x0, y0] = pts[i - 1], [x1, y1] = pts[i];
          path.quadraticCurveTo(x0, y0, (x0 + x1) / 2, (y0 + y1) / 2);
        }
        path.lineTo(W, pts[pts.length - 1][1]);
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
        const cx = W / 2, cy = H / 2;
        const base = Math.min(W, H) * innerRadius;
        const groups = 6;
        for (let g = 0; g < groups; g++) {
          const from = Math.floor((g / groups) * bands), to = Math.floor(((g + 1) / groups) * bands);
          let v = 0;
          for (let i = from; i < to; i++) v += level[i];
          v /= Math.max(1, to - from);
          const r = base + (g + 1) * Math.min(W, H) * 0.045 + v * Math.min(W, H) * 0.08;
          ctx.globalAlpha = opacity * (0.25 + v * 0.75);
          ctx.strokeStyle = colorAt(g / groups) ?? (g % 2 ? cb : ca);
          ctx.lineWidth = (2 + v * 7) * dpr;
          ctx.beginPath();
          ctx.arc(cx, cy, r, 0, Math.PI * 2);
          ctx.stroke();
        }
      } else if (style === "particles") {
        const cx = W / 2, cy = H / 2;
        const r0 = Math.min(W, H) * innerRadius;
        const spawn = live ? Math.floor(bass * bass * 26 + (level[Math.floor(bands * 0.6)] ?? 0) * 6) : 0;
        for (let s = 0; s < spawn && parts.length < 700; s++) {
          const a = Math.random() * Math.PI * 2;
          const sp = (60 + Math.random() * 220 + bass * 420) * dpr;
          parts.push({ x: cx + Math.cos(a) * r0, y: cy + Math.sin(a) * r0, vx: Math.cos(a) * sp, vy: Math.sin(a) * sp, life: 1, hue: Math.random(), r: (1 + Math.random() * 2.5) * dpr });
        }
        ctx.shadowBlur = 0;
        parts = parts.filter((p) => {
          p.x += p.vx * dt; p.y += p.vy * dt;
          p.vx *= 1 - dt * 0.6; p.vy *= 1 - dt * 0.6;
          p.life -= dt * 0.55;
          if (p.life <= 0 || p.x < -20 || p.y < -20 || p.x > W + 20 || p.y > H + 20) return false;
          ctx.globalAlpha = opacity * p.life;
          ctx.fillStyle = rainbow ? colorAt(p.hue)! : p.hue > 0.5 ? cb : ca;
          ctx.beginPath();
          ctx.arc(p.x, p.y, p.r * (1 + bass), 0, Math.PI * 2);
          ctx.fill();
          return true;
        });
        ctx.shadowBlur = o.glow ? 14 * dpr : 0;
        ctx.globalAlpha = opacity * (0.3 + bass * 0.7);
        ctx.strokeStyle = ca;
        ctx.lineWidth = (2 + bass * 6) * dpr;
        ctx.beginPath();
        ctx.arc(cx, cy, r0 * (1 + bass * 0.08), 0, Math.PI * 2);
        ctx.stroke();
      } else {
        const gap = Math.max(1, Math.round(W / bands / 4));
        const bw = (W - gap * (bands - 1)) / bands;
        const grad = ctx.createLinearGradient(0, H, 0, 0);
        grad.addColorStop(0, ca);
        grad.addColorStop(1, cb);
        for (let i = 0; i < bands; i++) {
          const x = i * (bw + gap);
          ctx.fillStyle = colorAt(i / bands) ?? grad;
          if (style === "mirror") {
            const h = Math.max(dpr, level[i] * H * 0.5);
            ctx.fillRect(x, H / 2 - h, bw, h * 2);
          } else {
            const h = Math.max(dpr, level[i] * H);
            ctx.beginPath();
            ctx.roundRect(x, H - h, bw, h, [Math.min(bw / 2, 3 * dpr), Math.min(bw / 2, 3 * dpr), 0, 0]);
            ctx.fill();
            if (o.peaks ?? true) {
              ctx.fillStyle = colorAt(i / bands) ?? cb;
              ctx.fillRect(x, H - peak[i] * H - 2 * dpr, bw, Math.max(1, 2 * dpr));
            }
          }
        }
      }
      ctx.globalAlpha = 1;
      ctx.shadowBlur = 0;
    };
    raf = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(raf);
  }, [style, bands, opacity, innerRadius]);
  return <canvas ref={ref} className={`viz ${className}`} />;
}
