import { useEffect, useRef, useState } from "react";
import { cmd, Song, sub, WAVE_BINS_PER_SEC } from "../lib/api";
import { livePos, useApp, useEngine, useWaves } from "../lib/store";
import { coverUrl, fmtTime, gainToKnob, knobToGain } from "../lib/util";
import { Knob } from "../components/Panels";
import { TrackTable } from "../components/TrackTable";
import { IPause, IPlay, ISearch } from "../components/Icons";

const DECK_NAMES = ["A", "B"];
const cssVar = (n: string) => getComputedStyle(document.documentElement).getPropertyValue(n).trim();
const deckColor = (d: number) => cssVar(d === 0 ? "--accent" : "--accent2");

export function DjView() {
  const auto = useApp((s) => s.player?.auto ?? false);
  return (
    <div className="dj">
      <div className="dj-waves">
        <ScrollingWave deck={0} />
        <ScrollingWave deck={1} />
      </div>
      <div className="dj-console">
        <DeckPanel deck={0} />
        <Mixer auto={auto} />
        <DeckPanel deck={1} />
      </div>
      <Browser />
    </div>
  );
}

// ---------------- waveforms ----------------

function useWave(deck: number) {
  const loadId = useEngine((s) => s.snap?.decks[deck].load_id ?? 0);
  return useWaves((s) => (s.waves[deck]?.loadId === loadId ? s.waves[deck] : null));
}

function ScrollingWave({ deck }: { deck: number }) {
  const ref = useRef<HTMLCanvasElement>(null);
  const wave = useWave(deck);
  const [span, setSpan] = useState(10); // seconds visible

  useEffect(() => {
    const c = ref.current!;
    const ctx = c.getContext("2d")!;
    let raf = 0;
    let colors = { deck: deckColor(deck), text: cssVar("--text"), dim: cssVar("--text-faint") };
    let colorAt = performance.now();
    const draw = () => {
      raf = requestAnimationFrame(draw);
      if (performance.now() - colorAt > 1000) {
        colors = { deck: deckColor(deck), text: cssVar("--text"), dim: cssVar("--text-faint") };
        colorAt = performance.now();
      }
      const dpr = window.devicePixelRatio || 1;
      const W = Math.floor(c.clientWidth * dpr), H = Math.floor(c.clientHeight * dpr);
      if (c.width !== W || c.height !== H) { c.width = W; c.height = H; }
      ctx.clearRect(0, 0, W, H);
      const snap = useEngine.getState().snap?.decks[deck];
      if (!snap?.loaded) {
        ctx.fillStyle = colors.dim;
        ctx.font = `${12 * dpr}px system-ui`;
        ctx.fillText(`Deck ${DECK_NAMES[deck]} - drop a track here or right-click one → Load`, 12 * dpr, H / 2 + 4 * dpr);
        return;
      }
      const pos = livePos(deck);
      const t0 = pos - span / 2;
      const secPerPx = span / W;
      const mid = H / 2;
      const bytes = wave?.bytes;
      if (bytes) {
        const nbins = bytes.length / 4;
        const step = Math.max(1, Math.round(dpr));
        for (let x = 0; x < W; x += step) {
          const t = t0 + x * secPerPx;
          const b = Math.floor(t * WAVE_BINS_PER_SEC);
          if (b < 0 || b >= nbins) continue;
          // max over the bins this column covers
          const b2 = Math.min(nbins, Math.max(b + 1, Math.floor((t + secPerPx * step) * WAVE_BINS_PER_SEC)));
          let lo = 0, mi = 0, hi = 0;
          for (let k = b; k < b2; k++) {
            lo = Math.max(lo, bytes[k * 4 + 1]);
            mi = Math.max(mi, bytes[k * 4 + 2]);
            hi = Math.max(hi, bytes[k * 4 + 3]);
          }
          const past = t < pos;
          ctx.globalAlpha = past ? 0.45 : 1;
          const hL = (lo / 255) * mid * 0.95, hM = (mi / 255) * mid * 0.75, hH = (hi / 255) * mid * 0.55;
          ctx.fillStyle = colors.deck;
          ctx.fillRect(x, mid - hL, step, hL * 2);
          ctx.fillStyle = "rgba(255,255,255,0.45)";
          ctx.fillRect(x, mid - hM, step, hM * 2);
          ctx.fillStyle = "rgba(255,255,255,0.85)";
          ctx.fillRect(x, mid - hH, step, hH * 2);
        }
        ctx.globalAlpha = 1;
      } else {
        // still decoding/analysing: show buffered extent
        ctx.fillStyle = colors.dim;
        const xEnd = (snap.decoded - t0) / secPerPx;
        ctx.fillRect(Math.max(0, -t0 / secPerPx), mid - 1, Math.max(0, xEnd), 2);
      }
      // beat grid
      if (snap.bpm) {
        const period = 60 / snap.bpm;
        const first = Math.ceil((t0 - snap.beat_offset) / period);
        for (let k = first; ; k++) {
          const t = snap.beat_offset + k * period;
          const x = (t - t0) / secPerPx;
          if (x > W) break;
          const down = ((k % 4) + 4) % 4 === 0;
          ctx.fillStyle = down ? colors.text : colors.dim;
          ctx.globalAlpha = down ? 0.7 : 0.35;
          ctx.fillRect(x, 0, Math.max(1, dpr), down ? H : H * 0.12);
          if (!down) ctx.fillRect(x, H - H * 0.12, Math.max(1, dpr), H * 0.12);
        }
        ctx.globalAlpha = 1;
      }
      // cue marker
      const cx = (snap.cue - t0) / secPerPx;
      if (cx >= 0 && cx <= W) {
        ctx.fillStyle = "#ffb020";
        ctx.beginPath();
        ctx.moveTo(cx - 5 * dpr, 0); ctx.lineTo(cx + 5 * dpr, 0); ctx.lineTo(cx, 7 * dpr);
        ctx.fill();
      }
      // playhead
      ctx.fillStyle = colors.text;
      ctx.fillRect(W / 2 - dpr, 0, 2 * dpr, H);
    };
    raf = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(raf);
  }, [deck, wave, span]);

  // Drag on the waveform to scrub (like jogging a platter).
  const onDown = (e: React.PointerEvent) => {
    const snap = useEngine.getState().snap?.decks[deck];
    if (!snap?.loaded) return;
    const c = ref.current!;
    c.setPointerCapture(e.pointerId);
    const sx = e.clientX;
    const start = livePos(deck);
    const mv = (ev: PointerEvent) => cmd.deckSeek(deck, Math.max(0, start - ((ev.clientX - sx) / c.clientWidth) * span));
    const up = () => { c.removeEventListener("pointermove", mv); c.removeEventListener("pointerup", up); };
    c.addEventListener("pointermove", mv);
    c.addEventListener("pointerup", up);
  };

  return (
    <div className={`wave-strip deck-${deck}`} onDragOver={(e) => e.preventDefault()} onDrop={(e) => dropToDeck(e, deck)}>
      <span className="wave-tag">{DECK_NAMES[deck]}</span>
      <canvas ref={ref} onPointerDown={onDown} onWheel={(e) => setSpan((s) => Math.max(3, Math.min(40, s * (e.deltaY > 0 ? 1.15 : 0.87))))} />
    </div>
  );
}

function dropToDeck(e: React.DragEvent, deck: number) {
  e.preventDefault();
  const raw = e.dataTransfer.getData("application/x-deckdrome-songs");
  if (!raw) return;
  const songs: Song[] = JSON.parse(raw);
  if (songs[0]) cmd.deckLoad(deck, songs[0]);
}

function Overview({ deck }: { deck: number }) {
  const ref = useRef<HTMLCanvasElement>(null);
  const base = useRef<HTMLCanvasElement | null>(null);
  const wave = useWave(deck);
  useEffect(() => {
    const c = ref.current!;
    const ctx = c.getContext("2d")!;
    let raf = 0;
    let built: string | null = null;
    const draw = () => {
      raf = requestAnimationFrame(draw);
      const dpr = window.devicePixelRatio || 1;
      const W = Math.floor(c.clientWidth * dpr), H = Math.floor(c.clientHeight * dpr);
      if (c.width !== W || c.height !== H) { c.width = W; c.height = H; built = null; }
      const snap = useEngine.getState().snap?.decks[deck];
      ctx.clearRect(0, 0, W, H);
      if (!snap?.loaded) return;
      const dur = snap.duration || 1;
      const key = `${W}x${H}:${wave?.loadId}`;
      if (wave && built !== key) {
        const off = document.createElement("canvas");
        off.width = W; off.height = H;
        const o = off.getContext("2d")!;
        const n = wave.bytes.length / 4;
        o.fillStyle = deckColor(deck);
        for (let x = 0; x < W; x++) {
          const a = Math.floor((x / W) * n), b = Math.max(a + 1, Math.floor(((x + 1) / W) * n));
          let p = 0;
          for (let k = a; k < b; k++) p = Math.max(p, wave.bytes[k * 4]);
          const h = (p / 255) * H * 0.9;
          o.fillRect(x, (H - h) / 2, 1, h);
        }
        base.current = off;
        built = key;
      }
      if (base.current && wave) ctx.drawImage(base.current, 0, 0);
      else {
        ctx.fillStyle = cssVar("--text-faint");
        ctx.fillRect(0, H / 2 - 1, (snap.decoded / dur) * W, 2);
      }
      const px = (livePos(deck) / dur) * W;
      ctx.fillStyle = "rgba(0,0,0,0.45)";
      ctx.fillRect(0, 0, px, H);
      ctx.fillStyle = cssVar("--text");
      ctx.fillRect(px - dpr / 2, 0, Math.max(1, dpr), H);
      ctx.fillStyle = "#ffb020";
      ctx.fillRect((snap.cue / dur) * W - dpr / 2, 0, Math.max(1, dpr), H * 0.3);
    };
    raf = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(raf);
  }, [deck, wave]);
  const seek = (e: React.MouseEvent) => {
    const snap = useEngine.getState().snap?.decks[deck];
    if (!snap?.loaded) return;
    const r = ref.current!.getBoundingClientRect();
    cmd.deckSeek(deck, ((e.clientX - r.left) / r.width) * snap.duration);
  };
  return <canvas className="overview" ref={ref} onClick={seek} />;
}

// ---------------- deck ----------------

const RANGES = [0.08, 0.16, 0.5];

function DeckPanel({ deck }: { deck: number }) {
  const song = useApp((s) => s.player?.deck_songs[deck] ?? null);
  const d = useEngine((s) => s.snap?.decks[deck]);
  const [range, setRange] = useState(0.08);
  const [pos, setPos] = useState(0);
  useEffect(() => {
    const t = setInterval(() => setPos(livePos(deck)), 100);
    return () => clearInterval(t);
  }, [deck]);
  if (!d) return null;
  const tempoPct = (d.tempo - 1) * 100;
  const nudge = (v: number) => cmd.deckSet(deck, "nudge", v);

  return (
    <div className={`deck deck-${deck}`} onDragOver={(e) => e.preventDefault()} onDrop={(e) => dropToDeck(e, deck)}>
      <div className="deck-top">
        {song?.coverArt ? <img className="deck-art" src={coverUrl(song.coverArt, 96)} alt="" /> : <div className="deck-art empty">{DECK_NAMES[deck]}</div>}
        <div className="deck-meta">
          <div className="deck-title">{song?.title ?? "Empty deck"}</div>
          <div className="deck-artist">{song?.artist ?? "Drag a track here"}</div>
        </div>
        <div className="deck-bpm" title={d.bpm ? `Track BPM ${d.bpm.toFixed(2)}` : "Analysing…"}>
          <b>{d.bpm ? (d.bpm * d.rate).toFixed(1) : d.loaded ? "…" : "-"}</b>
          <span>BPM</span>
        </div>
      </div>
      <Overview deck={deck} />
      <div className="deck-times">
        <span>{fmtTime(pos)}</span>
        {d.buffering && <span className="buffering-tag">buffering</span>}
        <span>-{fmtTime(Math.max(0, d.duration - pos))}</span>
      </div>
      <div className="deck-body">
        <div className="deck-buttons">
          <button className={`deck-btn cue`} onClick={() => cmd.deckCue(deck)} title="Cue: while playing, jump back to the cue point; while paused, set it">CUE</button>
          <button className={`deck-btn play ${d.playing ? "on" : ""}`} onClick={() => cmd.deckToggle(deck)} title="Play/Pause">
            {d.playing ? <IPause size={18} /> : <IPlay size={18} />}
          </button>
          <button className="deck-btn sync" disabled={!d.analyzed} onClick={async () => { if (!(await cmd.deckSync(deck))) useApp.getState().toast("Can't sync: both decks need a detected BPM within range"); }}
            title="Match this deck's tempo and beat phase to the other deck">SYNC</button>
          <div className="nudge">
            <button onPointerDown={() => nudge(-0.04)} onPointerUp={() => nudge(0)} onPointerLeave={() => nudge(0)} title="Hold to slow down briefly (pitch bend)">‹‹</button>
            <button onPointerDown={() => nudge(0.04)} onPointerUp={() => nudge(0)} onPointerLeave={() => nudge(0)} title="Hold to speed up briefly (pitch bend)">››</button>
          </div>
        </div>
        <div className="tempo">
          <span className="tempo-val">{tempoPct >= 0 ? "+" : ""}{tempoPct.toFixed(2)}%</span>
          <input
            type="range"
            className="vslider tempo-slider"
            min={-range}
            max={range}
            step={0.0005}
            value={Math.max(-range, Math.min(range, d.tempo - 1))}
            onChange={(e) => cmd.deckSet(deck, "tempo", 1 + +e.target.value)}
            onDoubleClick={() => cmd.deckSet(deck, "tempo", 1)}
            style={{ ["--p" as string]: `${((d.tempo - 1 + range) / (2 * range)) * 100}%` }}
            title="Tempo (double-click to reset)"
          />
          <button className="range-btn" onClick={() => setRange(RANGES[(RANGES.indexOf(range) + 1) % RANGES.length])}>±{Math.round(range * 100)}</button>
        </div>
      </div>
    </div>
  );
}

// ---------------- mixer ----------------

function Channel({ deck }: { deck: number }) {
  const d = useEngine((s) => s.snap?.decks[deck]);
  if (!d) return null;
  const set = (p: string, v: number) => cmd.deckSet(deck, p, v);
  const color = deckColor(deck);
  return (
    <div className={`channel deck-${deck}`}>
      <Knob label="GAIN" value={gainToKnob(d.gain)} onChange={(v) => set("gain", knobToGain(v))} color={color} bipolar />
      <Knob label="HI" value={gainToKnob(d.eq[2])} onChange={(v) => set("high", knobToGain(v))} color={color} bipolar />
      <Knob label="MID" value={gainToKnob(d.eq[1])} onChange={(v) => set("mid", knobToGain(v))} color={color} bipolar />
      <Knob label="LOW" value={gainToKnob(d.eq[0])} onChange={(v) => set("low", knobToGain(v))} color={color} bipolar />
      <Knob label="FILTER" value={(d.filter + 1) / 2} onChange={(v) => set("filter", v * 2 - 1)} color={color} bipolar />
      <div className="ch-fader">
        <Meter level={d.level} />
        <input type="range" className="vslider" min={0} max={1} step={0.01} value={d.volume}
          style={{ ["--p" as string]: `${d.volume * 100}%` }}
          onChange={(e) => set("volume", +e.target.value)} onDoubleClick={() => set("volume", 1)} />
      </div>
    </div>
  );
}

function Meter({ level }: { level: number }) {
  const db = level > 0 ? 20 * Math.log10(level) : -60;
  const h = Math.max(0, Math.min(1, (db + 40) / 40));
  return (
    <div className="meter">
      <i style={{ height: `${h * 100}%` }} className={db > -1 ? "hot" : ""} />
    </div>
  );
}

function Mixer({ auto }: { auto: boolean }) {
  const x = useEngine((s) => s.snap?.crossfader ?? -1);
  const transitioning = useEngine((s) => s.snap?.transitioning ?? false);
  const p = useApp((s) => s.player);
  return (
    <div className="mixer">
      <div className="mixer-channels">
        <Channel deck={0} />
        <Channel deck={1} />
      </div>
      <BeatMatch />
      <div className="xfader">
        <span>A</span>
        <input type="range" className="slider xslider" min={-1} max={1} step={0.005} value={x}
          onChange={(e) => cmd.setCrossfader(+e.target.value)} onDoubleClick={() => cmd.setCrossfader(0)}
          style={{ ["--p" as string]: `${((x + 1) / 2) * 100}%` }} />
        <span>B</span>
      </div>
      <div className="autodj">
        <button className={`btn small ${auto ? "accent" : ""}`} onClick={() => cmd.setAuto(!auto)}
          title="Auto DJ: the queue mixes itself using the crossfade settings. Loading a deck manually turns it off.">
          Auto DJ {auto ? "on" : "off"}
        </button>
        {auto && <span className="dim small">{transitioning ? "mixing…" : p?.crossfade ? `${p.crossfade}s ${p.sync_mix ? "beat-matched" : "fades"}` : "gapless (set a crossfade)"}</span>}
      </div>
    </div>
  );
}

/** Learning aid: how far apart are the two decks in tempo and beat phase? */
function BeatMatch() {
  const ref = useRef<HTMLDivElement>(null);
  const [info, setInfo] = useState<{ dBpm: number | null; phase: number | null }>({ dBpm: null, phase: null });
  useEffect(() => {
    let raf = 0;
    const f = () => {
      raf = requestAnimationFrame(f);
      const s = useEngine.getState().snap;
      if (!s) return;
      const [a, b] = s.decks;
      if (!a.bpm || !b.bpm || !a.loaded || !b.loaded) { setInfo((i) => (i.dBpm === null ? i : { dBpm: null, phase: null })); return; }
      const ba = a.bpm * a.rate, bb = b.bpm * b.rate;
      const ph = (d: typeof a, pos: number) => (((pos - d.beat_offset) * d.bpm!) / 60) % 1;
      let diff = ph(b, livePos(1)) - ph(a, livePos(0));
      diff = ((diff % 1) + 1.5) % 1 - 0.5;
      const both = a.playing && b.playing;
      setInfo({ dBpm: bb - ba, phase: both ? diff : null });
    };
    raf = requestAnimationFrame(f);
    return () => cancelAnimationFrame(raf);
  }, []);
  const { dBpm, phase } = info;
  const locked = dBpm != null && Math.abs(dBpm) < 0.05 && phase != null && Math.abs(phase) < 0.03;
  return (
    <div className={`beatmatch ${locked ? "locked" : ""}`} ref={ref} title="Beat match: tempo difference, and how far deck B's beats are ahead (right) or behind (left) deck A's">
      <div className="bm-label">
        {dBpm == null ? "Load both decks to compare" : <>Δ <b>{dBpm >= 0 ? "+" : ""}{dBpm.toFixed(2)}</b> BPM {locked && <span className="lock">IN SYNC</span>}</>}
      </div>
      <div className="bm-bar">
        <i className="centre" />
        {phase != null && <i className="dot" style={{ left: `${50 + phase * 100}%` }} />}
      </div>
    </div>
  );
}

// ---------------- browser ----------------

function Browser() {
  const [q, setQ] = useState("");
  const [songs, setSongs] = useState<Song[]>([]);
  const queue = useApp((s) => s.player?.queue ?? []);
  const [tab, setTab] = useState<"queue" | "search">("queue");
  useEffect(() => {
    if (!q.trim()) return;
    const t = setTimeout(() => {
      sub("search3", { query: q, songCount: 100, albumCount: 0, artistCount: 0 }).then((r) => setSongs(r.searchResult3?.song ?? []));
      setTab("search");
    }, 250);
    return () => clearTimeout(t);
  }, [q]);
  return (
    <div className="browser">
      <div className="browser-head">
        <div className="seg">
          <button className={tab === "queue" ? "on" : ""} onClick={() => setTab("queue")}>Queue</button>
          <button className={tab === "search" ? "on" : ""} onClick={() => setTab("search")}>Search</button>
        </div>
        <div className="search-box">
          <ISearch size={14} />
          <input placeholder="Find a track to load…" value={q} onChange={(e) => setQ(e.target.value)} />
        </div>
        <span className="dim small">Drag onto a deck, or right-click → Load to A/B</span>
      </div>
      <div className="browser-list scroll">
        <TrackTable songs={tab === "queue" ? queue : songs} />
      </div>
    </div>
  );
}
