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
  /** Which pywal colours to use as accents. */
  walAccent: number;
  walAccent2: number;
  wallpaper: boolean;
  wallBlur: number;
  wallDim: number;
  panelAlpha: number;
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
  walAccent2: 12,
  wallpaper: false,
  wallBlur: 24,
  wallDim: 0.45,
  panelAlpha: 0.92,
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
      name: "deckdrome-theme",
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
      accent2: c[`color${s.walAccent2}`] ?? c.color12 ?? c.color6,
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

export function applyTheme(s: ThemeState) {
  const p = palette(s);
  const light = lum(p.bg) > 0.4;
  const r = document.documentElement.style;
  const alpha = s.wallpaper && s.wallpaperUrl ? s.panelAlpha : 1;
  r.setProperty("--bg", p.bg);
  r.setProperty("--panel", rgba(p.panel, alpha));
  r.setProperty("--panel-solid", p.panel);
  r.setProperty("--panel-2", mix(p.panel, p.text, light ? 0.06 : 0.05));
  r.setProperty("--panel-3", mix(p.panel, p.text, light ? 0.12 : 0.1));
  r.setProperty("--border", rgba(p.text, light ? 0.12 : 0.08));
  r.setProperty("--text", p.text);
  r.setProperty("--text-dim", mix(p.text, p.panel, 0.42));
  r.setProperty("--text-faint", mix(p.text, p.panel, 0.62));
  r.setProperty("--accent", p.accent);
  r.setProperty("--accent-soft", rgba(p.accent, 0.16));
  r.setProperty("--accent-text", lum(p.accent) > 0.45 ? "#111" : "#fff");
  r.setProperty("--accent2", p.accent2);
  r.setProperty("--accent2-soft", rgba(p.accent2, 0.16));
  r.setProperty("--gap", `${s.gap}px`);
  r.setProperty("--radius", `${s.radius}px`);
  r.setProperty("--radius-sm", `${Math.max(3, Math.round(s.radius * 0.55))}px`);
  r.setProperty("--font-scale", String(s.fontScale));
  r.setProperty("--wall-blur", `${s.wallBlur}px`);
  r.setProperty("--wall-dim", String(s.wallDim));
  r.setProperty("--panel-blur", s.wallpaper && s.wallpaperUrl ? "18px" : "0px");
  r.setProperty("color-scheme", light ? "light" : "dark");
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
