import { Song } from "../lib/api";

const LOSSLESS = new Set(["flac", "alac", "wav", "aiff", "aif", "ape", "wv", "dsf", "dff", "tta", "shn"]);

type Tier = "hires" | "lossless" | "lossy";
const RANK: Record<Tier, number> = { lossy: 0, lossless: 1, hires: 2 };

const khz = (hz: number) => `${(hz / 1000).toFixed(hz % 1000 ? 1 : 0)} kHz`;

/** One format's description, e.g. "FLAC 24-bit · 96 kHz" or "MP3 320 kbps". */
function describe(fmt: string, songs: Song[]): { label: string; tier: Tier } {
  const name = fmt.toUpperCase();
  const max = (k: "samplingRate" | "bitDepth") => Math.max(0, ...songs.map((s) => s[k] ?? 0));
  // ALAC hides in .m4a: a bit depth means it's lossless.
  const lossless = LOSSLESS.has(fmt) || (fmt === "m4a" && max("bitDepth") > 0);
  if (lossless) {
    const depth = max("bitDepth"), rate = max("samplingRate");
    const tier: Tier = depth > 16 || rate > 48000 || fmt === "dsf" || fmt === "dff" ? "hires" : "lossless";
    return { label: [fmt === "m4a" ? "ALAC" : name, depth ? `${depth}-bit` : "", rate ? `· ${khz(rate)}` : ""].filter(Boolean).join(" "), tier };
  }
  const rates = songs.map((s) => s.bitRate ?? 0).filter((b) => b > 0);
  if (!rates.length) return { label: name, tier: "lossy" };
  const lo = Math.min(...rates), hi = Math.max(...rates);
  const avg = Math.round(rates.reduce((a, b) => a + b, 0) / rates.length);
  return { label: hi - lo <= 8 ? `${name} ${hi} kbps` : `${name} ~${avg} kbps`, tier: "lossy" };
}

/** The album's audio quality at a glance (the lowest-quality format sets the colour). */
export function QualityBadge({ songs }: { songs: Song[] }) {
  const by = new Map<string, Song[]>();
  for (const s of songs) {
    const f = (s.suffix ?? (typeof s.contentType === "string" ? s.contentType.split("/")[1] : "") ?? "").toLowerCase();
    if (!f) continue;
    by.set(f, [...(by.get(f) ?? []), s]);
  }
  if (!by.size) return null;
  const parts = [...by.entries()].sort((a, b) => b[1].length - a[1].length).map(([f, ss]) => ({ ...describe(f, ss), n: ss.length }));
  const tier = parts.reduce<Tier>((t, p) => (RANK[p.tier] < RANK[t] ? p.tier : t), "hires");
  const tierName = { hires: "Hi-Res", lossless: "Lossless", lossy: "Lossy" }[tier];
  const label = parts.length === 1 ? parts[0].label : `Mixed · ${parts.map((p) => p.label.split(" ")[0]).join(" / ")}`;
  const title = parts.map((p) => `${p.label}${parts.length > 1 ? ` (${p.n} track${p.n === 1 ? "" : "s"})` : ""}`).join("\n")
    + (tier === "hires" ? "\nHi-Res: more than CD quality (over 16-bit or 48 kHz)" : tier === "lossless" ? "\nLossless: CD quality, nothing thrown away" : "\nLossy: compressed, some detail thrown away");
  return (
    <span className={`quality-badge ${tier}`} title={title}>
      <b>{tierName}</b>
      <span>{label}</span>
    </span>
  );
}
