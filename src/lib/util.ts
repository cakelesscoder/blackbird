import { useApp } from "./store";

export function fmtTime(secs: number | undefined | null): string {
  if (secs == null || !isFinite(secs) || secs < 0) return "0:00";
  const s = Math.floor(secs);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
}

export function fmtDuration(secs: number | undefined): string {
  if (!secs) return "";
  const h = Math.floor(secs / 3600);
  const m = Math.round((secs % 3600) / 60);
  return h ? `${h} hr ${m} min` : `${m} min`;
}

export function fmtBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(0)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

const WINDOWS = navigator.userAgent.includes("Windows");

export function coverUrl(id: string | undefined, size = 300): string | undefined {
  if (id?.startsWith("la-")) {
    // Local album art via the app's custom protocol (Windows webviews use http://<scheme>.localhost).
    return WINDOWS ? `http://skylark-cover.localhost/${id}` : `skylark-cover://localhost/${id}`;
  }
  const st = useApp.getState();
  const s = st.session;
  if (!id || !s) return undefined;
  // Saved with a download: from disk (works offline, and is quicker).
  if (st.savedCovers.has(id.replace(/[/\\:*?"<>|]/g, "_"))) {
    const path = `dl/${encodeURIComponent(id)}`;
    return WINDOWS ? `http://skylark-cover.localhost/${path}` : `skylark-cover://localhost/${path}`;
  }
  if (st.net.offline) return undefined;
  return `${s.url}/rest/getCoverArt?id=${encodeURIComponent(id)}&size=${size}&${s.auth}`;
}

export const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** Knob value (0..1, 0.5 = unity) -> linear EQ gain. Below centre fades to a full kill. */
export function knobToGain(v: number): number {
  if (v >= 0.5) return Math.pow(10, ((v - 0.5) * 2 * 6) / 20); // up to +6 dB
  if (v <= 0.02) return 0;
  return Math.pow(10, ((0.5 - v) * 2 * -30) / 20); // down to -30 dB, then kill
}

export function gainToKnob(g: number): number {
  if (g <= 0) return 0;
  const db = 20 * Math.log10(g);
  if (db >= 0) return 0.5 + db / 12;
  return 0.5 + db / 60;
}
