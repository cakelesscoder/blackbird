import { memo, useEffect, useRef, useState } from "react";
import { cmd, EqSettings, Song, SourceInfo } from "../lib/api";
import { Fader } from "./Fader";
import { Visualizer } from "./Visualizer";
import { useApp } from "../lib/store";
import { coverUrl } from "../lib/util";
import { QueueList } from "./QueueList";
import { AlbumLink, ArtistLink } from "./Links";
import { usePeq } from "../lib/peqStore";

// ---------------- queue ----------------

export function QueuePanel() {
  return (
    <div className="queue">
      <div className="panel-head">
        <span className="panel-title">Queue</span>
      </div>
      <QueueList />
    </div>
  );
}

// ---------------- listening EQ ----------------

const BANDS = ["32", "64", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
export const EQ_PRESETS: Record<string, number[]> = {
  Flat: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
  "Bass Boost": [6, 5, 4, 2, 0, 0, 0, 0, 0, 0],
  "Bass Cut": [-6, -5, -3, -1, 0, 0, 0, 0, 0, 0],
  Treble: [0, 0, 0, 0, 0, 0, 1, 3, 5, 6],
  Vocal: [-2, -2, -1, 1, 3, 4, 3, 1, 0, -1],
  Loudness: [5, 4, 2, 0, -1, -1, 0, 2, 4, 5],
  Rock: [4, 3, 1, -1, -2, -1, 1, 3, 4, 4],
  Electronic: [5, 4, 1, 0, -2, 0, 1, 2, 4, 5],
  "Hip Hop": [5, 5, 2, 1, -1, -1, 1, 0, 2, 3],
  Acoustic: [2, 2, 1, 1, 2, 2, 2, 2, 2, 1],
  "Late Night": [-3, -2, -1, 0, 1, 1, 1, 0, -2, -3],
  Headphones: [3, 2, 0, -1, -1, 0, 1, 2, 3, 2],
};

export function EqPanel() {
  const eq = useApp((s) => s.player?.eq);
  const [local, setLocal] = useState<EqSettings | null>(null);
  useEffect(() => { if (eq) setLocal(eq); }, [eq]);
  const timer = useRef<number>(0);
  const dac = usePeq((s) => s.status?.devices[0]);
  if (!local) return null;

  const push = (next: EqSettings, now = false) => {
    setLocal(next);
    clearTimeout(timer.current);
    if (now) cmd.setEq(next);
    else timer.current = window.setTimeout(() => cmd.setEq(next), 30);
  };
  const setBand = (i: number, v: number) => {
    const gains = [...local.gains];
    gains[i] = v;
    push({ ...local, gains, preset: "Custom", enabled: true });
  };

  return (
    <div className={`eqpanel ${local.enabled ? "" : "off"}`}>
      <div className="panel-head">
        <span className="panel-title">Equalizer</span>
        <label className="switch" title="Enable EQ">
          <input type="checkbox" checked={local.enabled} onChange={(e) => push({ ...local, enabled: e.target.checked }, true)} />
          <i />
        </label>
        <select value={EQ_PRESETS[local.preset] ? local.preset : "Custom"} onChange={(e) => {
          const g = EQ_PRESETS[e.target.value];
          if (g) push({ ...local, gains: [...g], preset: e.target.value, enabled: true }, true);
        }}>
          {Object.keys(EQ_PRESETS).map((k) => <option key={k}>{k}</option>)}
          {!EQ_PRESETS[local.preset] && <option>Custom</option>}
        </select>
        <span className="spacer" />
        <label className="row check small" title="Lower the preamp by the biggest boost so boosted bands never clip">
          <input type="checkbox" checked={local.auto_headroom} onChange={(e) => push({ ...local, auto_headroom: e.target.checked }, true)} />
          Auto headroom
        </label>
        <button className="text-btn" onClick={() => push({ ...local, gains: [...EQ_PRESETS.Flat], preamp: 0, preset: "Flat" }, true)}>Reset</button>
        {dac && <button className="text-btn" title={`Tune the EQ built into your ${dac.name}`} onClick={() => useApp.getState().go({ name: "dac" })}>DAC EQ ▸</button>}
      </div>
      <div className="eq-bands">
        <EqSlider label="Pre" value={local.preamp} onChange={(v) => push({ ...local, preamp: v })} pre />
        <div className="eq-divider" />
        {BANDS.map((b, i) => (
          <EqSlider key={b} label={b} value={local.gains[i] ?? 0} onChange={(v) => setBand(i, v)} />
        ))}
      </div>
    </div>
  );
}

function EqSlider({ label, value, onChange, pre }: { label: string; value: number; onChange: (v: number) => void; pre?: boolean }) {
  return (
    <div className={`eq-band ${pre ? "pre" : ""}`} title="Drag or scroll; double-click to reset">
      <span className="eq-val">{value > 0 ? "+" : ""}{value.toFixed(value % 1 ? 1 : 0)}</span>
      <Fader vertical center length="100%" min={-12} max={12} value={value} wheelStep={0.5}
        onChange={(v) => onChange(Math.round(v * 2) / 2)} onReset={() => onChange(0)}
        color={pre ? "var(--accent2)" : undefined} />
      <span className="eq-label">{label}</span>
    </div>
  );
}

// ---------------- now playing ----------------

/** Where the playing audio comes from: downloaded, or streamed (and transcoded to what). */
export function SourceBadge({ src, song }: { src: SourceInfo | null; song: Song }) {
  const orig = `${song.suffix?.toUpperCase() ?? ""}${song.bitRate ? ` · ${song.bitRate} kbps` : ""}`;
  if (!src) return <>{orig}</>;
  if (src.kind === "download")
    return <span title="Playing the downloaded copy (works offline)">{src.kbps ? `MP3 · ${src.kbps} kbps` : orig} · <span className="src-tag dl">Downloaded</span></span>;
  if (src.kind === "file") return <span title="From your local music folders">{orig} · <span className="src-tag">Local</span></span>;
  if (src.kbps)
    return <span title={`Your server converts this ${orig} file to MP3 ${src.kbps} kbps while streaming (Settings → Streaming quality)`}>MP3 · {src.kbps} kbps · <span className="src-tag tc">Streaming, converted from {song.suffix?.toUpperCase() ?? "original"}</span></span>;
  return <span title="Streaming the original file">{orig} · <span className="src-tag">Streaming</span></span>;
}

export function NowPlayingPanel() {
  const p = useApp((s) => s.player);
  const song = p ? p.deck_songs[p.active] : null;
  const next = p && p.index != null ? p.queue[p.index + 1] : undefined;
  return (
    <div className="nowplaying">
      {song?.coverArt ? <img className="np-art" src={coverUrl(song.coverArt, 600)} alt="" onClick={(e) => useApp.getState().openNowPlaying(e.currentTarget)} title="Now playing (V)" /> : <div className="np-art empty" />}
      <Visualizer style="bars" className="np-viz" bands={32} />
      <div className="np-title">{song?.title ?? "Nothing playing"}</div>
      <div className="np-sub"><ArtistLink id={song?.artistId} name={song?.artist} /></div>
      <div className="np-sub dim"><AlbumLink id={song?.albumId} name={song?.album} />{song?.year ? ` · ${song.year}` : ""}</div>
      {song && (
        <div className="np-tech dim small">
          <SourceBadge src={p?.deck_sources?.[p.active] ?? null} song={song} />
        </div>
      )}
      {next && <div className="np-next small"><span className="dim">Up next</span> {next.title} <span className="dim">· <ArtistLink id={next.artistId} name={next.artist} /></span></div>}
    </div>
  );
}

// ---------------- knob ----------------

/** Memoised: pass stable callbacks to skip re-renders when the value hasn't moved. */
export const Knob = memo(function Knob({
  value, onChange, label, size = 34, bipolar, color, title, defaultValue = 0.5,
}: {
  value: number; // 0..1
  onChange: (v: number) => void;
  label?: string;
  size?: number;
  bipolar?: boolean;
  color?: string;
  title?: string;
  defaultValue?: number;
}) {
  const onDown = (e: React.PointerEvent) => {
    e.preventDefault();
    const sy = e.clientY;
    const start = value;
    (e.target as HTMLElement).setPointerCapture(e.pointerId);
    const fine = e.shiftKey ? 0.25 : 1;
    const mv = (ev: PointerEvent) => onChange(Math.max(0, Math.min(1, start + ((sy - ev.clientY) / 160) * fine)));
    const up = () => {
      window.removeEventListener("pointermove", mv);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", mv);
    window.addEventListener("pointerup", up);
  };
  const ang = -135 + value * 270;
  const r = size / 2 - 3;
  const c = size / 2;
  const arc = (from: number, to: number) => {
    const p = (a: number) => [c + r * Math.sin((a * Math.PI) / 180), c - r * Math.cos((a * Math.PI) / 180)];
    const [x1, y1] = p(from);
    const [x2, y2] = p(to);
    return `M ${x1} ${y1} A ${r} ${r} 0 ${Math.abs(to - from) > 180 ? 1 : 0} ${to > from ? 1 : 0} ${x2} ${y2}`;
  };
  const from = bipolar ? 0 : -135;
  return (
    <div className="knob" title={title ?? label} onDoubleClick={() => onChange(defaultValue)}
      onWheel={(e) => onChange(Math.max(0, Math.min(1, value - Math.sign(e.deltaY) * 0.03)))}>
      <svg width={size} height={size} viewBox={`0 0 ${size} ${size}`} onPointerDown={onDown}>
        <path d={arc(-135, 135)} className="knob-track" />
        {Math.abs(ang - from) > 0.5 && <path d={arc(Math.min(from, ang), Math.max(from, ang))} className="knob-fill" style={color ? { stroke: color } : undefined} />}
        <circle cx={c} cy={c} r={r - 5} className="knob-cap" />
        <line x1={c} y1={c} x2={c + (r - 6) * Math.sin((ang * Math.PI) / 180)} y2={c - (r - 6) * Math.cos((ang * Math.PI) / 180)} className="knob-pointer" />
      </svg>
      {label && <span className="knob-label">{label}</span>}
    </div>
  );
});
