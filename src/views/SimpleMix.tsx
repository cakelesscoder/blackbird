import { useEffect, useRef, useState } from "react";
import { cmd, WAVE_BINS_PER_SEC } from "../lib/api";
import { livePos, useApp, useEngine, useWaves } from "../lib/store";
import { coverUrl, fmtTime } from "../lib/util";
import { Fader } from "../components/Fader";
import { KeyChip } from "../components/KeyChip";
import { IPause, IPlay } from "../components/Icons";
import { StemStrip } from "./Dj";

const STYLES: [string, string, string][] = [
  ["fade", "Fade", "A plain crossfade"],
  ["bass", "Bass swap", "Bring the new track in without its bass, then swap the basslines halfway"],
  ["filter", "Filter", "Sweep a filter over the outgoing track as it fades"],
];
const BARS = [4, 8, 16, 32];

/**
 * A simpler DJ view, in the spirit of Spotify's Mix: what's playing, what's next,
 * and the transition between them laid out on one timeline you can drag.
 */
export function SimpleMix() {
  const p = useApp((s) => s.player);
  const auto = p?.auto ?? false;
  const am = auto ? p?.automix ?? null : null;
  const a = p?.active ?? 0;
  const b = 1 - a;
  const snapA = useEngine((s) => s.snap?.decks[a]);
  const snapB = useEngine((s) => s.snap?.decks[b]);
  const xf = useEngine((s) => s.snap?.crossfader ?? 0);
  const mixing = useEngine((s) => s.snap?.mix_progress ?? null);
  const nextSong = p?.deck_songs[b] ?? null;

  // The transition being edited: starts from the Auto DJ's plan.
  const barA = snapA?.bpm ? 240 / (snapA.bpm * (snapA.rate || 1)) : 2;
  const [bars, setBars] = useState(8);
  const [style, setStyle] = useState("bass");
  const [outAt, setOutAt] = useState<number | null>(null);
  const [inAt, setInAt] = useState(0);
  const planKey = `${nextSong?.id}|${am?.custom}`;
  const seeded = useRef("");
  useEffect(() => {
    if (!nextSong || seeded.current === planKey) return;
    seeded.current = planKey;
    if (am) {
      setBars(Math.max(1, Math.round(am.secs / (am.bar_secs || barA))));
      setStyle(am.style === "BassSwap" ? "bass" : am.style === "Filter" ? "filter" : "fade");
      setOutAt(am.out_at);
      setInAt(am.in_at);
    } else {
      setOutAt(null);
      setInAt(0);
    }
  }, [planKey, am, nextSong, barA]);

  const push = (o: { out_at?: number | null; in_at?: number; bars?: number; style?: string }) => {
    if (!auto || !nextSong) return;
    cmd.automixOverride({
      to_song: nextSong.id,
      out_at: (o.out_at !== undefined ? o.out_at : outAt) ?? null,
      in_at: o.in_at ?? inAt,
      bars: o.bars ?? bars,
      style: o.style ?? style,
    });
  };

  const mixNow = async () => {
    try {
      await cmd.deckSeek(b, inAt);
      await cmd.mixTo(b, bars, style as "fade" | "bass" | "filter");
    } catch (e) {
      useApp.getState().toast(String(e));
    }
  };

  return (
    <div className="smix">
      <div className="smix-cards">
        <TrackCard deck={a} label="Now playing" />
        <div className="smix-arrow">→</div>
        <TrackCard deck={b} label={auto ? "Up next" : "Other deck"} />
      </div>

      <div className="smix-panel">
        <div className="smix-head">
          <b>Transition</b>
          {am && <span className="dim small">{am.custom ? "your settings" : `Auto DJ's plan${am.reason ? ` · ${am.reason}` : ""}`}</span>}
          <span className="spacer" />
          {am?.custom && <button className="text-btn" onClick={() => { cmd.automixOverride(null); seeded.current = ""; }}>Reset to Auto DJ's plan</button>}
        </div>
        <Timeline a={a} b={b} outAt={outAt} inAt={inAt} mixSecs={bars * (am?.bar_secs || barA)}
          onOut={(t, done) => { setOutAt(t); if (done) push({ out_at: t }); }}
          onIn={(t, done) => { setInAt(t); if (done) push({ in_at: t }); }} />
        <div className="smix-controls">
          <div className="seg">
            {BARS.map((n) => <button key={n} className={bars === n ? "on" : ""} onClick={() => { setBars(n); push({ bars: n }); }}>{n} bars</button>)}
          </div>
          <div className="seg">
            {STYLES.map(([k, name, tip]) => <button key={k} title={tip} className={style === k ? "on" : ""} onClick={() => { setStyle(k); push({ style: k }); }}>{name}</button>)}
          </div>
          <span className="spacer" />
          <span className="dim small">{bars} bars ≈ {Math.round(bars * (am?.bar_secs || barA))} s</span>
        </div>
        <div className="smix-actions">
          {mixing ? (
            <>
              <div className="smix-prog"><i style={{ width: `${mixing.progress * 100}%` }} /></div>
              <button className="btn" onClick={() => cmd.mixCancel()}>Cancel</button>
            </>
          ) : (
            <button className="btn accent big" disabled={!snapB?.loaded} onClick={mixNow} title="Start the transition on the next bar">Mix now ▸</button>
          )}
          <button className={`btn ${auto ? "on-soft" : ""}`} onClick={() => cmd.setAuto(!auto)} title="Auto DJ: mixes through the queue on its own (and your edits above apply to the next transition)">
            Auto DJ {auto ? "on" : "off"}
          </button>
          <div className="smix-xf">
            <span className="deck-chip a">A</span>
            <Fader value={xf} min={-1} max={1} center onChange={(v) => cmd.setCrossfader(v)} onReset={() => cmd.setCrossfader(0)} length={220} title="Crossfader" />
            <span className="deck-chip b">B</span>
          </div>
        </div>
        {!auto && <p className="hint">Auto DJ is off: “Mix now” starts the transition on the next bar, bringing the other deck in from the point marked on its lane.</p>}
      </div>
    </div>
  );
}

function TrackCard({ deck, label }: { deck: number; label: string }) {
  const song = useApp((s) => s.player?.deck_songs[deck] ?? null);
  const d = useEngine((s) => s.snap?.decks[deck]);
  const [pos, setPos] = useState(0);
  useEffect(() => {
    const t = setInterval(() => setPos(livePos(deck)), 250);
    return () => clearInterval(t);
  }, [deck]);
  return (
    <div className={`smix-card deck-${deck}`} data-drop={`deck-${deck}`}>
      <div className="smix-label"><span className={`deck-chip ${deck ? "b" : "a"}`}>{"AB"[deck]}</span> {label}</div>
      <div className="smix-track">
        {song?.coverArt ? <img src={coverUrl(song.coverArt, 200)} alt="" /> : <div className="art-ph" />}
        <div className="smix-meta">
          <div className="smix-title">{song?.title ?? "Empty: drop a track here"}</div>
          <div className="dim">{song?.artist}</div>
          <div className="smix-tags">
            {d?.bpm ? <span className="smix-bpm">{(d.bpm * d.rate).toFixed(1)} BPM</span> : null}
            {d?.key && <KeyChip k={d.key} big />}
            {d?.loaded && <span className="dim small">{fmtTime(pos)} / {fmtTime(d.duration)}</span>}
          </div>
        </div>
        {d?.loaded && (
          <button className="play-btn" onClick={() => cmd.deckToggle(deck)} title="Play / pause this deck">
            {d.playing ? <IPause size={16} /> : <IPlay size={16} />}
          </button>
        )}
      </div>
      <StemStrip deck={deck} songId={song?.id} />
    </div>
  );
}

const LANE = 54;

/** The two tracks on one timeline, lined up as they'll overlap. Drag either lane to move its point. */
function Timeline({ a, b, outAt, inAt, mixSecs, onOut, onIn }: {
  a: number; b: number; outAt: number | null; inAt: number; mixSecs: number;
  onOut: (t: number, done: boolean) => void; onIn: (t: number, done: boolean) => void;
}) {
  const ref = useRef<HTMLCanvasElement>(null);
  const waves = useWaves((s) => s.waves);
  const da = useEngine((s) => s.snap?.decks[a]);
  const db = useEngine((s) => s.snap?.decks[b]);
  const durA = da?.duration ?? 0;
  // With no plan (Auto off): the mix would start about now.
  const out = outAt ?? Math.min(durA, livePos(a) + 4);
  const span = Math.max(40, mixSecs + 30);
  const t0 = out - 12; // outgoing-track time at the left edge
  const drag = useRef<{ lane: 0 | 1; x: number; v: number } | null>(null);

  useEffect(() => {
    const c = ref.current;
    if (!c) return;
    let raf = 0;
    const css = (n: string) => getComputedStyle(document.documentElement).getPropertyValue(n).trim();
    let colA = css("--accent"), colB = css("--accent2"), themeAt = 0;
    const draw = () => {
      raf = requestAnimationFrame(draw);
      if (performance.now() - themeAt > 1000) {
        colA = css("--accent");
        colB = css("--accent2");
        themeAt = performance.now();
      }
      const dpr = window.devicePixelRatio || 1;
      const W = Math.floor(c.clientWidth * dpr), H = Math.floor(c.clientHeight * dpr);
      if (c.width !== W || c.height !== H) { c.width = W; c.height = H; }
      const ctx = c.getContext("2d")!;
      ctx.clearRect(0, 0, W, H);
      const pxs = W / span;
      const lane = LANE * dpr;
      const xOf = (tOut: number) => (tOut - t0) * pxs;
      // Mix window.
      ctx.globalAlpha = 0.14;
      ctx.fillStyle = colA;
      ctx.fillRect(xOf(out), 0, mixSecs * pxs, H);
      ctx.globalAlpha = 1;
      const lanes: [number, number, number, string][] = [[a, 0, 0, colA], [b, inAt - out, lane + 10 * dpr, colB]];
      for (const [deck, shift, y, col] of lanes) {
        const wd = waves[deck];
        const snap = deck === a ? da : db;
        if (!wd || !snap || wd.loadId !== snap.load_id) continue;
        const bins = wd.bytes.length / 4;
        ctx.fillStyle = col;
        for (let x = 0; x < W; x += dpr) {
          const t = t0 + x / pxs + shift; // this deck's own time
          const i = Math.floor(t * WAVE_BINS_PER_SEC);
          if (i < 0 || i >= bins) continue;
          const v = wd.bytes[i * 4] / 255;
          const h = v * (lane / 2 - 2 * dpr);
          ctx.globalAlpha = deck === a ? (t > out + mixSecs ? 0.3 : 0.9) : t < inAt ? 0.3 : 0.9;
          ctx.fillRect(x, y + lane / 2 - h, dpr, h * 2);
        }
        ctx.globalAlpha = 1;
        // Bar lines on this lane.
        if (snap.bpm) {
          const bar = 240 / snap.bpm;
          ctx.fillStyle = "rgba(255,255,255,.10)";
          for (let k = Math.ceil((t0 + shift - snap.beat_offset) / bar); ; k++) {
            const tb = snap.beat_offset + k * bar - shift;
            const x = xOf(tb);
            if (x > W) break;
            ctx.fillRect(x, y, dpr, lane);
          }
        }
      }
      // Fade curves across the window.
      const x0 = xOf(out), x1 = xOf(out + mixSecs);
      ctx.lineWidth = 2 * dpr;
      ctx.strokeStyle = colA;
      ctx.beginPath(); ctx.moveTo(x0, 4 * dpr); ctx.lineTo(x1, lane - 4 * dpr); ctx.stroke();
      ctx.strokeStyle = colB;
      ctx.beginPath(); ctx.moveTo(x0, 2 * lane + 6 * dpr); ctx.lineTo(x1, lane + 14 * dpr); ctx.stroke();
      // Playhead of the outgoing track.
      const ph = xOf(livePos(a));
      if (ph >= 0 && ph <= W) { ctx.fillStyle = "#fff"; ctx.fillRect(ph, 0, dpr, lane); }
    };
    raf = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(raf);
  }, [waves, da?.load_id, db?.load_id, da?.bpm, db?.bpm, out, inAt, mixSecs, span, t0, a, b]);

  const secsPerPx = () => span / (ref.current?.clientWidth || 1);
  const down = (e: React.PointerEvent) => {
    const r = ref.current!.getBoundingClientRect();
    const lane: 0 | 1 = e.clientY - r.top < LANE + 5 ? 0 : 1;
    (e.target as HTMLElement).setPointerCapture(e.pointerId);
    drag.current = { lane, x: e.clientX, v: lane === 0 ? out : inAt };
  };
  const move = (e: React.PointerEvent, done = false) => {
    const d = drag.current;
    if (!d) return;
    const dt = (e.clientX - d.x) * secsPerPx();
    if (d.lane === 0) onOut(Math.max(0, Math.min(durA, d.v + dt)), done);
    else onIn(Math.max(0, d.v - dt), done);
    if (done) drag.current = null;
  };
  return (
    <div className="smix-timeline">
      <div className="smix-lane-labels"><span>Mixes out at {fmtTime(out)}</span><span>Comes in from {fmtTime(inAt)}</span></div>
      <canvas ref={ref} style={{ height: LANE * 2 + 10 }} onPointerDown={down} onPointerMove={(e) => move(e)} onPointerUp={(e) => move(e, true)}
        title="Drag the top lane to change where the current track mixes out; drag the bottom lane to change where the next one comes in" />
    </div>
  );
}
