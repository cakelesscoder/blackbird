import { create } from "zustand";

export type VizStyle = "radial" | "bars" | "mirror" | "line" | "wave" | "rings" | "particles" | "trails" | "tunnel" | "stars" | "spectrogram" | "kaleido" | "aurora" | "ridges" | "synthwave" | "warp" | "vortex" | "lava";
export type VizPalette = "art" | "theme" | "rainbow" | "custom";

export interface VizCfg {
  style: VizStyle;
  palette: VizPalette;
  c1: string;
  c2: string;
  /** Bands drawn (spectrum styles). */
  bands: number;
  /** Level multiplier. */
  sensitivity: number;
  /** 0 = snappy, 1 = slow and smooth. */
  smoothing: number;
  peaks: boolean;
  glow: boolean;
  /** Album art breathes with the kick. */
  pulse: boolean;
  /** Radial: spin the record. */
  spin: boolean;
  /** The visualiser fills the screen (the classic styles always do). */
  full: boolean;
  /** Seconds between style changes while full screen; 0 = stay put. */
  cycle: number;
  /** Lava lamp: a lamp colourway (wax / liquid) from `LAMPS`, or "" to follow the palette. */
  lamp: string;
}

/** Lava lamp colourways, after the classic lamps': [name, wax, liquid]. */
export const LAMPS: [string, string, string][] = [
  ["Red / Yellow", "#e0281e", "#f4c51c"],
  ["Violet / Turquoise", "#7d3cc0", "#18b3ad"],
  ["Pink / Purple", "#ff4f9e", "#5c2788"],
  ["Orange / Red", "#ff8a1a", "#b3121d"],
  ["Yellow / Red", "#ffd11f", "#c0141c"],
  ["Blue / Violet", "#2f6fe6", "#6a3db6"],
  ["Green / Blue", "#3fd14c", "#1b4fb0"],
  ["White / Blue", "#f4f1e6", "#2462cc"],
  ["Red / Clear", "#e3231b", "#cfd6dc"],
];

export const VIZ_STYLES: [VizStyle, string][] = [
  ["radial", "Radial"],
  ["bars", "Bars"],
  ["mirror", "Mirror"],
  ["line", "Curve"],
  ["wave", "Scope"],
  ["rings", "Rings"],
  ["particles", "Particles"],
];

/** Classic full-screen visualisers: they fill the whole view, with the cover tucked away. */
export const CLASSIC_STYLES: [VizStyle, string][] = [
  ["trails", "Trails"],
  ["tunnel", "Tunnel"],
  ["stars", "Starfield"],
  ["spectrogram", "Spectrogram"],
  ["kaleido", "Kaleidoscope"],
  ["aurora", "Aurora"],
  ["ridges", "Ridges"],
  ["synthwave", "Synthwave"],
  ["warp", "Warp"],
  ["vortex", "Vortex"],
  ["lava", "Lava lamp"],
];
export const CLASSIC = new Set<VizStyle>(CLASSIC_STYLES.map(([s]) => s));
export const ALL_STYLES: VizStyle[] = [...VIZ_STYLES, ...CLASSIC_STYLES].map(([s]) => s);

const DEFAULT: VizCfg = {
  style: "radial",
  palette: "art",
  c1: "#8b7cff",
  c2: "#4fd1c5",
  bands: 56,
  sensitivity: 1,
  smoothing: 0.45,
  peaks: true,
  glow: true,
  pulse: true,
  spin: true,
  full: false,
  cycle: 0,
  lamp: "",
};

function load(): VizCfg {
  try {
    const old = localStorage.getItem("skylark-viz"); // older builds stored just the style
    const saved = JSON.parse(localStorage.getItem("skylark-viz-cfg") ?? "null");
    return { ...DEFAULT, ...(old && !saved ? { style: old as VizStyle } : {}), ...(saved ?? {}) };
  } catch {
    return DEFAULT;
  }
}

export const useViz = create<VizCfg & { set: (p: Partial<VizCfg>) => void; reset: () => void }>((set, get) => ({
  ...load(),
  set: (p) => {
    set(p);
    const { set: _s, reset: _r, ...cfg } = get();
    localStorage.setItem("skylark-viz-cfg", JSON.stringify(cfg));
  },
  reset: () => {
    set(DEFAULT);
    localStorage.removeItem("skylark-viz-cfg");
  },
}));

// ---------- colours from album art ----------

export const useArtColors = create<{ url: string | null; colors: [string, string] | null }>(() => ({ url: null, colors: null }));

/** Pick two vivid, distinct colours from an image (falls back to the theme if it can't be read). */
export function extractArtColors(url: string | undefined) {
  if (!url || useArtColors.getState().url === url) return;
  useArtColors.setState({ url, colors: null });
  const img = new Image();
  img.crossOrigin = "anonymous";
  img.onload = () => {
    try {
      const c = document.createElement("canvas");
      c.width = c.height = 40;
      const ctx = c.getContext("2d", { willReadFrequently: true })!;
      ctx.drawImage(img, 0, 0, 40, 40);
      const d = ctx.getImageData(0, 0, 40, 40).data;
      // Hue histogram weighted by saturation x brightness.
      const H = 24;
      const w = new Float32Array(H), r = new Float32Array(H), g = new Float32Array(H), b = new Float32Array(H);
      for (let i = 0; i < d.length; i += 4) {
        const [h, s, l] = rgbToHsl(d[i], d[i + 1], d[i + 2]);
        const k = s * (1 - Math.abs(l - 0.55) * 1.6);
        if (k <= 0.05) continue;
        const bin = Math.floor(h * H) % H;
        w[bin] += k; r[bin] += d[i] * k; g[bin] += d[i + 1] * k; b[bin] += d[i + 2] * k;
      }
      const order = [...w.keys()].sort((x, y) => w[y] - w[x]);
      const first = order[0];
      if (!w[first]) throw new Error("grey");
      const far = order.find((i) => Math.min(Math.abs(i - first), H - Math.abs(i - first)) >= 3 && w[i] > w[first] * 0.08);
      const col = (i: number) => vivid(r[i] / w[i], g[i] / w[i], b[i] / w[i]);
      const a = col(first);
      const z = far != null ? col(far) : shiftHue(a, 0.12);
      if (useArtColors.getState().url === url) useArtColors.setState({ colors: [a, z] });
    } catch {
      /* tainted canvas or greyscale art: keep theme colours */
    }
  };
  img.src = url;
}

function rgbToHsl(r: number, g: number, b: number): [number, number, number] {
  r /= 255; g /= 255; b /= 255;
  const mx = Math.max(r, g, b), mn = Math.min(r, g, b);
  const l = (mx + mn) / 2;
  if (mx === mn) return [0, 0, l];
  const dd = mx - mn;
  const s = l > 0.5 ? dd / (2 - mx - mn) : dd / (mx + mn);
  const h = mx === r ? (g - b) / dd + (g < b ? 6 : 0) : mx === g ? (b - r) / dd + 2 : (r - g) / dd + 4;
  return [h / 6, s, l];
}

function hsl(h: number, s: number, l: number) {
  return `hsl(${Math.round(((h % 1) + 1) % 1 * 360)} ${Math.round(s * 100)}% ${Math.round(l * 100)}%)`;
}

/** Push a colour to something that reads well on a dark backdrop. */
function vivid(r: number, g: number, b: number) {
  const [h, s, l] = rgbToHsl(r, g, b);
  return hsl(h, Math.max(0.55, Math.min(1, s * 1.25)), Math.max(0.55, Math.min(0.72, l)));
}

function shiftHue(c: string, by: number) {
  const m = c.match(/hsl\((\d+) (\d+)% (\d+)%\)/);
  if (!m) return c;
  return hsl(+m[1] / 360 + by, +m[2] / 100, +m[3] / 100);
}
