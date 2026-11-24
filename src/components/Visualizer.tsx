import { useEffect, useRef } from "react";
import { useEngine } from "../lib/store";

export type VizStyle = "bars" | "mirror" | "radial";

const cssVar = (n: string) => getComputedStyle(document.documentElement).getPropertyValue(n).trim();

/**
 * Real-time spectrum of the master output (computed in the Rust engine, so it
 * reflects EQ, FX and the mix). Rises fast and falls gently, with peak caps.
 */
export function Visualizer({
  style = "bars",
  className = "",
  bands = 48,
  opacity = 1,
  innerRadius = 0.32,
}: {
  style?: VizStyle;
  className?: string;
  bands?: number;
  opacity?: number;
  /** Radial only: inner radius as a fraction of the smaller side. */
  innerRadius?: number;
}) {
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const c = ref.current!;
    const ctx = c.getContext("2d")!;
    const level = new Float32Array(bands);
    const peak = new Float32Array(bands);
    let colors = { a: cssVar("--accent"), b: cssVar("--accent2") };
    let colorAt = 0;
    let raf = 0;
    let last = performance.now();
    const draw = (now: number) => {
      raf = requestAnimationFrame(draw);
      const dt = Math.min(0.1, (now - last) / 1000);
      last = now;
      if (now - colorAt > 1000) {
        colors = { a: cssVar("--accent"), b: cssVar("--accent2") };
        colorAt = now;
      }
      const dpr = window.devicePixelRatio || 1;
      const W = Math.floor(c.clientWidth * dpr), H = Math.floor(c.clientHeight * dpr);
      if (!W || !H) return;
      if (c.width !== W || c.height !== H) { c.width = W; c.height = H; }
      const snap = useEngine.getState().snap;
      const spec = snap?.spectrum ?? [];
      const live = spec.length > 0 && snap!.decks.some((d) => d.playing);
      let any = false;
      for (let i = 0; i < bands; i++) {
        // resample 64 engine bands onto `bands`
        const src = live ? spec[Math.min(spec.length - 1, Math.floor((i / bands) * spec.length))] / 255 : 0;
        const k = src > level[i] ? 1 - Math.exp(-dt * 30) : 1 - Math.exp(-dt * 5);
        level[i] += (src - level[i]) * k;
        peak[i] = Math.max(level[i], peak[i] - dt * 0.35);
        if (level[i] > 0.002 || peak[i] > 0.002) any = true;
      }
      ctx.clearRect(0, 0, W, H);
      if (!any) return;
      ctx.globalAlpha = opacity;
      if (style === "radial") {
        const cx = W / 2, cy = H / 2;
        const r0 = Math.min(W, H) * innerRadius;
        const len = Math.min(W, H) * 0.5 - r0 - 4 * dpr;
        const n = bands * 2; // mirror around the circle
        for (let j = 0; j < n; j++) {
          const i = j < bands ? j : n - 1 - j;
          const a = (j / n) * Math.PI * 2 - Math.PI / 2;
          const v = level[i];
          const l = 2 * dpr + v * len;
          ctx.strokeStyle = j % 2 ? colors.b : colors.a;
          ctx.lineWidth = Math.max(2 * dpr, ((Math.PI * 2 * r0) / n) * 0.55);
          ctx.lineCap = "round";
          ctx.beginPath();
          ctx.moveTo(cx + Math.cos(a) * r0, cy + Math.sin(a) * r0);
          ctx.lineTo(cx + Math.cos(a) * (r0 + l), cy + Math.sin(a) * (r0 + l));
          ctx.stroke();
        }
      } else {
        const gap = Math.max(1, Math.round(W / bands / 4));
        const bw = (W - gap * (bands - 1)) / bands;
        const grad = ctx.createLinearGradient(0, H, 0, 0);
        grad.addColorStop(0, colors.a);
        grad.addColorStop(1, colors.b);
        for (let i = 0; i < bands; i++) {
          const x = i * (bw + gap);
          if (style === "mirror") {
            const h = Math.max(dpr, level[i] * H * 0.5);
            ctx.fillStyle = grad;
            ctx.fillRect(x, H / 2 - h, bw, h * 2);
          } else {
            const h = Math.max(dpr, level[i] * H);
            ctx.fillStyle = grad;
            ctx.beginPath();
            ctx.roundRect(x, H - h, bw, h, [Math.min(bw / 2, 3 * dpr), Math.min(bw / 2, 3 * dpr), 0, 0]);
            ctx.fill();
            ctx.fillStyle = colors.b;
            ctx.fillRect(x, H - peak[i] * H - 2 * dpr, bw, Math.max(1, 2 * dpr));
          }
        }
      }
      ctx.globalAlpha = 1;
    };
    raf = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(raf);
  }, [style, bands, opacity, innerRadius]);
  return <canvas ref={ref} className={`viz ${className}`} />;
}
