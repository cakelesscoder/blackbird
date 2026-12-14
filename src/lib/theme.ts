import { create } from "zustand";
import { persist } from "zustand/middleware";
import { invoke } from "@tauri-apps/api/core";

export interface Palette {
  bg: string;
  panel: string;
  text: string;
  accent: string;
  accent2: string;
}

export const PRESETS: Record<string, Palette> = {
  Midnight: { bg: "#0a0b0f", panel: "#14161d", text: "#e4e5ee", accent: "#7c5cff", accent2: "#00d1b2" },
  Graphite: { bg: "#0e0e0e", panel: "#1a1a1a", text: "#ececec", accent: "#ff7a45", accent2: "#4cc9f0" },
  Nord: { bg: "#242933", panel: "#2e3440", text: "#eceff4", accent: "#88c0d0", accent2: "#b48ead" },
  Forest: { bg: "#0b100e", panel: "#141d18", text: "#e2ebe5", accent: "#7bd389", accent2: "#f4a261" },
  Rose: { bg: "#120d10", panel: "#1e161b", text: "#f1e6ec", accent: "#ff5c8a", accent2: "#ffd166" },
  Daylight: { bg: "#dfe1e7", panel: "#f7f7fa", text: "#1b1c22", accent: "#5b4cff", accent2: "#e0457b" },
};

export interface ThemeSettings {
  source: "preset" | "pywal";
  preset: string;
  /** Optional accent overrides (hex). */
  accent: string | null;
  accent2: string | null;
  /** Which pywal colours to use as accents (-1 = pick automatically). */
  walAccent: number;
  walAccent2: number;
  wallpaper: boolean;
  wallBlur: number;
  wallDim: number;
  panelAlpha: number;
  /** See-through window: the real desktop behind Deckify, under a tint of the background colour. */
  seeThrough: boolean;
  tint: number;
  /** niri's blur strength 1–5 (global in niri), or null to leave it to the niri config. */
  blurStrength: number | null;
  gap: number;
  radius: number;
  fontScale: number;
}

const DEFAULTS: ThemeSettings = {
  source: "preset",
  preset: "Midnight",
  accent: null,
  accent2: null,
  walAccent: 4,
  walAccent2: -1,
  wallpaper: false,
  wallBlur: 24,
  wallDim: 0.45,
  panelAlpha: 0.92,
  seeThrough: false,
  tint: 0.5,
  blurStrength: null,
  gap: 8,
  radius: 12,
  fontScale: 1,
};

interface Wal {
  wallpaper?: string;
  special: { background: string; foreground: string };
  colors: Record<string, string>;
  mtime: number;
}

interface ThemeState extends ThemeSettings {
  wal: Wal | null;
  walError: string | null;
  wallpaperUrl: string | null;
  set: (p: Partial<ThemeSettings>) => void;
  reset: () => void;
}

export const useTheme = create<ThemeState>()(
  persist(
    (set) => ({
      ...DEFAULTS,
      wal: null,
      walError: null,
      wallpaperUrl: null,
      set: (p) => set(p),
      reset: () => set(DEFAULTS),
    }),
    {
      name: "deckify-theme",
      partialize: (s) => {
        const { wal, walError, wallpaperUrl, set, reset, ...rest } = s;
        void wal, walError, wallpaperUrl, set, reset;
        return rest;
      },
    },
  ),
);

// ---------- colour maths ----------
function parse(hex: string): [number, number, number] {
  let h = hex.replace("#", "");
  if (h.length === 3) h = h.split("").map((c) => c + c).join("");
  const n = parseInt(h.slice(0, 6), 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}
const toHex = (c: number[]) => "#" + c.map((v) => Math.round(Math.max(0, Math.min(255, v))).toString(16).padStart(2, "0")).join("");
export const mix = (a: string, b: string, t: number) => {
  const x = parse(a), y = parse(b);
  return toHex(x.map((v, i) => v + (y[i] - v) * t));
};
const lum = (hex: string) => {
  const [r, g, b] = parse(hex).map((v) => {
    const c = v / 255;
    return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const contrast = (a: string, b: string) => {
  const [l1, l2] = [lum(a), lum(b)].sort((x, y) => y - x);
  return (l1 + 0.05) / (l2 + 0.05);
};
const rgba = (hex: string, a: number) => {
  const [r, g, b] = parse(hex);
  return `rgba(${r}, ${g}, ${b}, ${a})`;
};

function hsl(hex: string): [number, number, number] {
  const [r, g, b] = parse(hex).map((v) => v / 255);
  const mx = Math.max(r, g, b), mn = Math.min(r, g, b);
  const l = (mx + mn) / 2;
  if (mx === mn) return [0, 0, l];
  const d = mx - mn;
  const s = l > 0.5 ? d / (2 - mx - mn) : d / (mx + mn);
  const h = mx === r ? (g - b) / d + (g < b ? 6 : 0) : mx === g ? (b - r) / d + 2 : (r - g) / d + 4;
  return [h * 60, s, l];
}

function fromHsl(h: number, s: number, l: number): string {
  const f = (n: number) => {
    const k = (n + h / 30) % 12;
    const a = s * Math.min(l, 1 - l);
    return Math.round(255 * (l - a * Math.max(-1, Math.min(k - 3, 9 - k, 1))));
  };
  return toHex([f(0), f(8), f(4)]);
}

/** Raise lightness (keeping hue, boosting saturation) until readable on `panel`. */
function liftHsl(c: string, panel: string): string {
  const [h, s0, l0] = hsl(c);
  const s = Math.max(s0, 0.55);
  let l = l0;
  let out = fromHsl(h, s, l);
  for (let i = 0; i < 20 && contrast(out, panel) < 3.2; i++) {
    l = Math.min(0.85, l + 0.04);
    out = fromHsl(h, s, l);
  }
  return out;
}

/** Second accent for Pywal: the palette colour most distinct in hue from the first. */
function autoSecond(accent: string, colors: Record<string, string>, bg: string, fg: string): string {
  const [ha] = hsl(accent);
  let best = { c: mix(accent, fg, 0.6), score: -1 };
  for (const c of Object.values(colors)) {
    const [h, s] = hsl(c);
    if (s < 0.2) continue; // greys make poor deck colours
    const dh = Math.min(Math.abs(h - ha), 360 - Math.abs(h - ha));
    const score = dh * (0.4 + s);
    if (score > best.score) best = { c: liftHsl(c, mix(bg, fg, 0.06)), score };
  }
  // Nothing colourful enough: rotate the accent's hue instead.
  if (best.score < 40) {
    const [h, s, l] = hsl(accent);
    const h2 = (h + 150) % 360;
    const f = (n: number) => {
      const k = (n + h2 / 30) % 12;
      const a = Math.max(0.35, s) * Math.min(l, 1 - l);
      return Math.round(255 * (l - a * Math.max(-1, Math.min(k - 3, 9 - k, 1))));
    };
    return toHex([f(0), f(8), f(4)]);
  }
  return best.c;
}

/** Make sure an accent is readable against the panel colour. */
function legibleAccent(accent: string, panel: string, text: string): string {
  let a = accent;
  for (let i = 0; i < 6 && contrast(a, panel) < 2.6; i++) a = mix(a, text, 0.25);
  return a;
}

export function palette(s: ThemeState): Palette {
  let base: Palette;
  if (s.source === "pywal" && s.wal) {
    const c = s.wal.colors;
    const bg = s.wal.special.background;
    const fg = s.wal.special.foreground;
    base = {
      bg,
      panel: mix(bg, fg, 0.06),
      text: fg,
      accent: c[`color${s.walAccent}`] ?? c.color4,
      accent2: s.walAccent2 >= 0 ? c[`color${s.walAccent2}`] ?? c.color12 : autoSecond(c[`color${s.walAccent}`] ?? c.color4, c, bg, fg),
    };
  } else {
    base = PRESETS[s.preset] ?? PRESETS.Midnight;
  }
  const p = { ...base };
  if (s.accent) p.accent = s.accent;
  if (s.accent2) p.accent2 = s.accent2;
  p.accent = legibleAccent(p.accent, p.panel, p.text);
  p.accent2 = legibleAccent(p.accent2, p.panel, p.text);
  return p;
}

// Canvas code reads theme colours every frame: cache them, cleared whenever the theme changes.
const varCache = new Map<string, string>();
let generation = 0;
/** A theme CSS variable's value (cached until the theme is next applied). */
export function themeVar(n: string): string {
  let v = varCache.get(n);
  if (v === undefined) {
    v = getComputedStyle(document.documentElement).getPropertyValue(n).trim();
    varCache.set(n, v);
  }
  return v;
}
/** Bumped on every theme change, so cached drawings know to redo themselves. */
export const themeGeneration = () => generation;

/** macOS needs a private API for see-through windows, so it isn't offered there. */
export const isMac = navigator.userAgent.includes("Mac OS X") && !navigator.userAgent.includes("iPhone");
let lastWindowColor = "";
const hex6 = (c: string) => {
  const [r, g, b] = parse(c);
  return "#" + [r, g, b].map((v) => Math.round(v).toString(16).padStart(2, "0")).join("");
};

export function applyTheme(s: ThemeState) {
  const p = palette(s);
  const light = lum(p.bg) > 0.4;
  const r = document.documentElement.style;
  const see = s.seeThrough && !isMac;
  const wall = !see && s.wallpaper && !!s.wallpaperUrl;
  const alpha = wall || see ? s.panelAlpha : 1;
  r.setProperty("--bg", p.bg);
  r.setProperty("--panel", rgba(p.panel, alpha));
  r.setProperty("--panel-solid", p.panel);
  r.setProperty("--panel-2", mix(p.panel, p.text, light ? 0.06 : 0.05));
  r.setProperty("--panel-3", mix(p.panel, p.text, light ? 0.12 : 0.1));
  // DJ surfaces (decks, mixer, waveforms, track browser): with see-through or a wallpaper they
  // tint the translucent panel instead of covering it, so what's behind still shows through.
  r.setProperty("--glass-2", wall || see ? rgba(p.text, light ? 0.07 : 0.055) : mix(p.panel, p.text, light ? 0.06 : 0.05));
  r.setProperty("--glass-3", wall || see ? rgba(p.text, light ? 0.13 : 0.1) : mix(p.panel, p.text, light ? 0.12 : 0.1));
  r.setProperty("--border", rgba(p.text, light ? 0.12 : 0.08));
  r.setProperty("--text", p.text);
  r.setProperty("--text-dim", mix(p.text, p.panel, 0.42));
  r.setProperty("--text-faint", mix(p.text, p.panel, 0.62));
  r.setProperty("--accent", p.accent);
  r.setProperty("--accent-soft", rgba(p.accent, 0.16));
  r.setProperty("--accent-text", lum(p.accent) > 0.45 ? "#111" : "#fff");
  r.setProperty("--accent2", p.accent2);
  r.setProperty("--accent2-soft", rgba(p.accent2, 0.16));
  r.setProperty("--accent2-text", lum(p.accent2) > 0.45 ? "#111" : "#fff");
  r.setProperty("--ok", light ? "#1f9d3a" : "#6bdc6b");
  r.setProperty("--warn", light ? "#b86e00" : "#ffb020");
  r.setProperty("--danger", light ? "#d02f2f" : "#ff6b6b");
  r.setProperty("--gap", `${s.gap}px`);
  r.setProperty("--radius", `${s.radius}px`);
  r.setProperty("--radius-sm", `${Math.max(3, Math.round(s.radius * 0.55))}px`);
  r.setProperty("--font-scale", String(s.fontScale));
  r.setProperty("--wall-blur", `${s.wallBlur}px`);
  r.setProperty("--wall-dim", String(s.wallDim));
  r.setProperty("--panel-blur", wall ? "18px" : "0px");
  // No wallpaper: no backdrop filter at all (even blur(0) makes every panel a compositing layer).
  // See-through: the desktop is blurred by the window manager, not inside the page.
  r.setProperty("--panel-backdrop", wall ? "blur(18px)" : "none");
  // See-through: the page has no background of its own; the shell carries the tint.
  r.setProperty("--page-bg", see ? "transparent" : p.bg);
  r.setProperty("--shell-bg", see ? rgba(p.bg, s.tint) : "transparent");
  const windowColor = see ? "#00000000" : hex6(p.bg);
  if (windowColor !== lastWindowColor) {
    lastWindowColor = windowColor;
    void invoke("set_window_color", { color: windowColor }).catch(() => {});
  }
  r.setProperty("color-scheme", light ? "light" : "dark");
  varCache.clear();
  generation++;
}

// ---------- pywal ----------
let lastWallpaper: string | undefined;

export async function refreshPywal() {
  const st = useTheme.getState();
  if (st.source !== "pywal") return;
  try {
    const wal = await invoke<Wal>("read_pywal");
    if (st.wal && st.wal.mtime === wal.mtime && (!st.wallpaper || st.wallpaperUrl)) return;
    useTheme.setState({ wal, walError: null });
    await refreshWallpaper(wal.wallpaper);
  } catch (e) {
    useTheme.setState({ walError: String(e) });
  }
}

export async function refreshWallpaper(path?: string) {
  const st = useTheme.getState();
  if (!st.wallpaper || st.source !== "pywal") {
    if (st.wallpaperUrl) URL.revokeObjectURL(st.wallpaperUrl);
    lastWallpaper = undefined;
    useTheme.setState({ wallpaperUrl: null });
    return;
  }
  const p = path ?? st.wal?.wallpaper;
  if (!p || (p === lastWallpaper && st.wallpaperUrl)) return;
  try {
    const buf = await invoke<ArrayBuffer>("pywal_wallpaper");
    const url = URL.createObjectURL(new Blob([buf]));
    if (st.wallpaperUrl) URL.revokeObjectURL(st.wallpaperUrl);
    lastWallpaper = p;
    useTheme.setState({ wallpaperUrl: url });
  } catch (e) {
    useTheme.setState({ walError: String(e) });
  }
}

export function initTheme() {
  const run = () => applyTheme(useTheme.getState());
  run();
  useTheme.subscribe((s, prev) => {
    applyTheme(s);
    if (s.source !== prev.source || s.wallpaper !== prev.wallpaper) {
      if (s.source === "pywal") refreshPywal().then(() => refreshWallpaper());
      else refreshWallpaper();
    }
  });
  refreshPywal().then(() => refreshWallpaper());
  // Follow `wal` being re-run (e.g. by a wallpaper switcher).
  setInterval(refreshPywal, 4000);
}

let probe: CanvasRenderingContext2D | null = null;
/** Any CSS colour as #rrggbb. */
function cssHex(c: string): string {
  probe ??= document.createElement("canvas").getContext("2d")!;
  probe.fillStyle = "#000";
  probe.fillStyle = c;
  const v = String(probe.fillStyle);
  if (v.startsWith("#")) return v;
  const m = v.match(/[\d.]+/g) ?? ["0", "0", "0"];
  return toHex([+m[0], +m[1], +m[2]]);
}

/**
 * Accents (and a tint of them in the panels) from somewhere other than the theme: the full-screen
 * player takes them from the visualiser's colours (album art, your own). null puts the theme
 * back, straight away.
 */
export function setAccentOverride(pair: [string, string] | null) {
  const s = useTheme.getState();
  if (!pair) {
    applyTheme(s);
    return;
  }
  const p = palette(s);
  const light = lum(p.bg) > 0.4;
  const a = legibleAccent(cssHex(pair[0]), p.panel, p.text);
  const b = legibleAccent(cssHex(pair[1]), p.panel, p.text);
  const panel = mix(p.panel, a, light ? 0.08 : 0.12);
  const r = document.documentElement.style;
  r.setProperty("--accent", a);
  r.setProperty("--accent-soft", rgba(a, 0.18));
  r.setProperty("--accent-text", lum(a) > 0.45 ? "#111" : "#fff");
  r.setProperty("--accent2", b);
  r.setProperty("--accent2-soft", rgba(b, 0.18));
  r.setProperty("--accent2-text", lum(b) > 0.45 ? "#111" : "#fff");
  r.setProperty("--panel-solid", panel);
  r.setProperty("--panel", rgba(panel, s.seeThrough || s.wallpaper ? s.panelAlpha : 1));
  r.setProperty("--panel-2", mix(panel, p.text, light ? 0.06 : 0.05));
  r.setProperty("--panel-3", mix(panel, p.text, light ? 0.12 : 0.1));
  r.setProperty("--border", rgba(a, light ? 0.2 : 0.16));
  varCache.clear();
  generation++;
}
