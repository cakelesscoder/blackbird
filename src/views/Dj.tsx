import { useEffect, useMemo, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { AutoMix, cmd, DeckSnapshot, EngineSnapshot, MixStyleName, Song, sub, WAVE_BINS_PER_SEC } from "../lib/api";
import { livePos, useApp, useEngine, useWaves } from "../lib/store";
import { coverUrl, fmtTime, gainToKnob, knobToGain } from "../lib/util";
import { Knob } from "../components/Panels";
import { Fader } from "../components/Fader";
import { JogWheel, grabBoth, pointerSteps, setScrubLink, useScratch, useScrubLink } from "../components/JogWheel";
import { TrackTable } from "../components/TrackTable";
import { QueueList } from "../components/QueueList";
import { INext, IPause, IPlay, ISearch } from "../components/Icons";
import { confirmBox } from "../lib/playlists";
import { SimpleMix } from "./SimpleMix";
import { GenreFocusChip } from "../components/GenreFocusChip";
import { camelot, compatibility, compatibleKeys, keyName, shiftedKey, keyColor } from "../lib/music";
import { themeGeneration, themeVar } from "../lib/theme";
import { ArtistLink } from "../components/Links";

const DECK_NAMES = ["A", "B"];
const setXf = (v: number) => cmd.setCrossfader(v);
const resetXf = () => cmd.setCrossfader(0);
const cssVar = themeVar;
/** Deck colour for canvas drawing (cached until the theme changes). */
const deckColor = (d: number) => themeVar(d === 0 ? "--accent" : "--accent2");
/** Deck colour for DOM styles: a CSS variable, so it follows the theme without re-rendering. */
const deckVar = (d: number) => (d === 0 ? "var(--accent)" : "var(--accent2)");

/** Whether two frame signatures match (the frame would draw the same, so skip it). */
function sameSig(a: unknown[] | null, b: unknown[]) {
  if (!a || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

export function setDjLayout(l: "full" | "simple") {
  localStorage.setItem("deckify-dj-layout", l);
  useApp.setState({ djLayout: l });
}

export function DjView() {
  const auto = useApp((s) => s.player?.auto ?? false);
  const layout = useApp((s) => s.djLayout);
  const [coach, setCoach] = useState(() => localStorage.getItem("deckify-coach") !== "off");
  const toggleCoach = () => {
    localStorage.setItem("deckify-coach", coach ? "off" : "on");
    setCoach(!coach);
  };
  if (layout === "simple")
    return (
      <div className="dj simple">
        <LayoutSwitch />
        <SimpleMix />
        <Browser />
      </div>
    );
  return (
    <div className="dj">
      <LayoutSwitch />
      <div className="dj-waves">
        <ScrollingWave deck={0} />
        <MixScrub />
        <ScrollingWave deck={1} />
      </div>
      <Coach on={coach} toggle={toggleCoach} />
      <div className="dj-console">
        <DeckPanel deck={0} />
        <Mixer auto={auto} />
        <DeckPanel deck={1} />
      </div>
      <Browser />
    </div>
  );
}

function LayoutSwitch() {
  const layout = useApp((s) => s.djLayout);
  const link = useScrubLink();
  return (
    <div className="dj-layout">
      {layout === "full" && (
        <button className={`scrub-link ${link ? "on" : ""}`} onClick={() => setScrubLink(!link)}
          title={link ? "Linked: grabbing either waveform or jog wheel scrubs both decks together, beat for beat. Click to unlink." : "Link the decks so grabbing one scrubs both, beat for beat (or hold Ctrl while you grab)"}>
          ⛓ Link scrub
        </button>
      )}
      <div className="seg mini" title="Full decks, or a simple mixer for transitions and mashups (also in Settings)">
        <button className={layout === "full" ? "on" : ""} onClick={() => setDjLayout("full")}>Full decks</button>
        <button className={layout === "simple" ? "on" : ""} onClick={() => setDjLayout("simple")}>Simple mixer</button>
      </div>
    </div>
  );
}

// ---------------- waveforms ----------------

function useWave(deck: number) {
  const loadId = useEngine((s) => s.snap?.decks[deck].load_id ?? 0);
  return useWaves((s) => (s.waves[deck]?.loadId === loadId ? s.waves[deck] : null));
}

/** A grip between the two waveforms: drag it to scrub both decks together, beat for beat
 *  (same scale as the waveforms, Shift for 4× faster). Let go while moving to throw both. */
function MixScrub() {
  const active = useApp((s) => s.player?.active ?? 0);
  const loaded = useEngine(useShallow((s) => (s.snap ? [s.snap.decks[0].loaded, s.snap.decks[1].loaded] : [false, false])));
  const lead = loaded[active] ? active : 1 - active;
  const both = loaded[0] && loaded[1];
  const scratch = useScratch(lead);
  const ref = useRef<HTMLDivElement>(null);
  const [held, setHeld] = useState(false);
  const onDown = (e: React.PointerEvent) => {
    if (!loaded[lead] || e.button !== 0) return;
    e.preventDefault();
    const el = ref.current!;
    try { el.setPointerCapture(e.pointerId); } catch { /* synthetic pointers */ }
    let lastX = e.clientX;
    let shift = 0;
    scratch.start(both);
    document.body.classList.toggle("scrub-both", both);
    setHeld(true);
    const mv = (ev: PointerEvent) => {
      for (const p of pointerSteps(ev)) {
        const dx = p.clientX - lastX;
        lastX = p.clientX;
        const span = p.shiftKey ? 40 : 10;
        scratch.move((-dx / el.clientWidth) * span, p.timeStamp); // drag right = pull back, like the waveforms
        shift += dx;
      }
      el.style.backgroundPositionX = `${shift}px`;
    };
    const up = () => {
      el.removeEventListener("pointermove", mv);
      el.removeEventListener("pointerup", up);
      el.removeEventListener("pointercancel", up);
      scratch.end();
      setHeld(false);
    };
    el.addEventListener("pointermove", mv);
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
  };
  return (
    <div ref={ref} className={`mix-scrub ${held ? "held" : ""} ${loaded[lead] ? "" : "off"}`} onPointerDown={onDown}
      title={both ? "Drag to scrub both decks together, in step (Shift: faster). Let go while moving to throw them." : "Drag to scrub the loaded deck"}>
      <span>{both ? "⇆ SCRUB BOTH" : `⇆ SCRUB ${DECK_NAMES[lead]}`}</span>
    </div>
  );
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
    let gen = themeGeneration();
    let sig: unknown[] | null = null;
    let strip: { cv: HTMLCanvasElement; s0: number; W: number; H: number; color: string } | null = null;
    const stripColor = () => `${colors.deck}|${colors.text}`;
    let last = 0;
    const draw = (now: number) => {
      raf = requestAnimationFrame(draw);
      // ~60 fps is plenty for a scrolling waveform (high-refresh screens would double the work).
      if (now - last < 15) return;
      last = now;
      if (gen !== themeGeneration()) {
        colors = { deck: deckColor(deck), text: cssVar("--text"), dim: cssVar("--text-faint") };
        gen = themeGeneration();
      }
      const dpr = window.devicePixelRatio || 1;
      const W = Math.floor(c.clientWidth * dpr), H = Math.floor(c.clientHeight * dpr);
      const snap = useEngine.getState().snap?.decks[deck];
      // Nothing moved by a whole pixel and nothing changed: keep the last frame.
      const next = [W, H, gen, snap?.loaded, snap ? Math.round((livePos(deck) / span) * W) : 0, snap?.decoded, snap?.bpm, snap?.beat_offset,
        snap?.loop_start, snap?.loop_end, snap?.cue, useApp.getState().player?.hotcues[deck], snap?.bar_jump?.[0], snap?.bar_jump?.[1],
        useApp.getState().player?.auto ? useApp.getState().player?.automix : null];
      if (sameSig(sig, next)) return;
      sig = next;
      if (c.width !== W || c.height !== H) { c.width = W; c.height = H; }
      ctx.clearRect(0, 0, W, H);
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
        // The waveform is drawn into an offscreen strip three screens wide, only when the view
        // leaves it (or the size, zoom or data change); each frame just blits it. Drawing every
        // column every frame was thousands of canvas calls per deck per frame.
        const stripW = W * 3;
        if (!strip || strip.W !== W || strip.H !== H || strip.color !== stripColor() || t0 < strip.s0 || t0 + span > strip.s0 + span * 3) {
          const s0 = t0 - span;
          const cv = strip?.cv ?? document.createElement("canvas");
          if (cv.width !== stripW || cv.height !== H) { cv.width = stripW; cv.height = H; }
          const sx = cv.getContext("2d")!;
          sx.clearRect(0, 0, stripW, H);
          const step = Math.max(1, Math.round(dpr));
          const layers = [new Path2D(), new Path2D(), new Path2D()];
          for (let x = 0; x < stripW; x += step) {
            const t = s0 + x * secPerPx;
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
            const hL = (lo / 255) * mid * 0.95, hM = (mi / 255) * mid * 0.75, hH = (hi / 255) * mid * 0.55;
            layers[0].rect(x, mid - hL, step, hL * 2);
            layers[1].rect(x, mid - hM, step, hM * 2);
            layers[2].rect(x, mid - hH, step, hH * 2);
          }
          sx.fillStyle = colors.deck;
          sx.fill(layers[0]);
          // Mids and highs in the theme's text colour, so they read on light themes too.
          sx.fillStyle = colors.text;
          sx.globalAlpha = 0.45;
          sx.fill(layers[1]);
          sx.globalAlpha = 0.85;
          sx.fill(layers[2]);
          sx.globalAlpha = 1;
          strip = { cv, s0, W, H, color: stripColor() };
        }
        const dx = Math.round((strip.s0 - t0) / secPerPx);
        // Played part dimmed, the rest full.
        ctx.save();
        ctx.beginPath(); ctx.rect(0, 0, W / 2, H); ctx.clip();
        ctx.globalAlpha = 0.45;
        ctx.drawImage(strip.cv, dx, 0);
        ctx.restore();
        ctx.save();
        ctx.beginPath(); ctx.rect(W / 2, 0, W - W / 2, H); ctx.clip();
        ctx.drawImage(strip.cv, dx, 0);
        ctx.restore();
        ctx.globalAlpha = 1;
        // Loaded but not analysed yet (the waveform fills in as the track streams).
        const analysedEnd = nbins / WAVE_BINS_PER_SEC;
        if (snap.decoded > analysedEnd + 0.05) {
          const xa = Math.max(0, (analysedEnd - t0) / secPerPx), xd = Math.min(W, (snap.decoded - t0) / secPerPx);
          if (xd > xa) { ctx.fillStyle = colors.dim; ctx.fillRect(xa, mid - 1, xd - xa, 2); }
        }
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
      // loop region
      if (snap.loop_start != null && snap.loop_end != null) {
        const x0 = (snap.loop_start - t0) / secPerPx, x1 = (snap.loop_end - t0) / secPerPx;
        ctx.fillStyle = "rgba(107, 220, 107, 0.18)";
        ctx.fillRect(x0, 0, x1 - x0, H);
        ctx.fillStyle = "#6bdc6b";
        ctx.fillRect(x0, 0, dpr * 2, H);
        ctx.fillRect(x1 - dpr * 2, 0, dpr * 2, H);
      }
      // Auto DJ plan: the stretch of this track the mix covers, and where it starts.
      const player = useApp.getState().player;
      const am = player?.auto ? player.automix : null;
      if (am) {
        const span0 = am.to === deck ? am.in_at : am.out_at;
        if (span0 != null) {
          const len = am.to === deck ? am.secs : am.secs * snap.rate;
          const x0 = (span0 - t0) / secPerPx, x1 = (span0 + len - t0) / secPerPx;
          if (x1 > 0 && x0 < W) {
            ctx.fillStyle = colors.text;
            ctx.globalAlpha = 0.13;
            ctx.fillRect(x0, 0, x1 - x0, H);
            ctx.globalAlpha = 0.9;
            ctx.fillRect(x0 - dpr, 0, 2 * dpr, H);
            ctx.font = `bold ${10 * dpr}px system-ui`;
            const label = am.to === deck ? "IN" : "OUT";
            const tw = ctx.measureText(label).width + 8 * dpr;
            ctx.fillRect(x0, H - 14 * dpr, tw, 14 * dpr);
            ctx.globalAlpha = 1;
            ctx.fillStyle = cssVar("--panel-solid");
            ctx.fillText(label, x0 + 4 * dpr, H - 4 * dpr);
          }
        }
      }
      // A click-to-seek waiting for the bar line: where it jumps from and lands.
      if (snap.bar_jump) {
        const [at, to] = snap.bar_jump;
        ctx.fillStyle = "#ffb020";
        const xa = (at - t0) / secPerPx, xt = (to - t0) / secPerPx;
        ctx.fillRect(xa - dpr, 0, 2 * dpr, H);
        ctx.globalAlpha = 0.5;
        ctx.fillRect(xt - dpr, 0, 2 * dpr, H);
        ctx.globalAlpha = 1;
      }
      // hot cues
      const cues = useApp.getState().player?.hotcues[deck] ?? [];
      cues.forEach((t, n) => {
        if (t == null) return;
        const x = (t - t0) / secPerPx;
        if (x < -20 || x > W + 20) return;
        ctx.fillStyle = PAD_COLORS[n];
        ctx.fillRect(x, 0, dpr * 2, H);
        ctx.fillRect(x, 0, 14 * dpr, 12 * dpr);
        ctx.fillStyle = "#111";
        ctx.font = `bold ${9 * dpr}px system-ui`;
        ctx.fillText(String(n + 1), x + 4 * dpr, 9.5 * dpr);
      });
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

  // Grab the waveform to scratch it, like a hand on the record.
  const scratch = useScratch(deck);
  const onDown = (e: React.PointerEvent) => {
    const snap = useEngine.getState().snap?.decks[deck];
    if (!snap?.loaded || e.button !== 0) return;
    const c = ref.current!;
    try { c.setPointerCapture(e.pointerId); } catch { /* synthetic pointers */ }
    let lastX = e.clientX;
    scratch.start(grabBoth(e));
    const mv = (ev: PointerEvent) => {
      for (const p of pointerSteps(ev)) {
        const dx = p.clientX - lastX;
        lastX = p.clientX;
        scratch.move((-dx / c.clientWidth) * span, p.timeStamp); // drag right = pull the record back
      }
    };
    const up = () => {
      c.removeEventListener("pointermove", mv);
      c.removeEventListener("pointerup", up);
      c.removeEventListener("pointercancel", up);
      scratch.end();
    };
    c.addEventListener("pointermove", mv);
    c.addEventListener("pointerup", up);
    c.addEventListener("pointercancel", up);
  };

  return (
    <div className={`wave-strip deck-${deck}`} data-drop={`deck-${deck}`}>
      <span className="wave-tag">{DECK_NAMES[deck]}</span>
      <canvas ref={ref} onPointerDown={onDown} title="Grab to scratch (Ctrl+drag scrubs both decks together). Scroll to zoom." onWheel={(e) => setSpan((s) => Math.max(3, Math.min(40, s * (e.deltaY > 0 ? 1.15 : 0.87))))} />
    </div>
  );
}

/** Auto DJ's mix point on this deck: the incoming start, or the outgoing hand-over (null if none). */
function mixPoint(am: AutoMix | null, deck: number): { t: number; len: number; kind: "in" | "out" } | null {
  if (!am) return null;
  if (am.to === deck) return { t: am.in_at, len: am.secs, kind: "in" };
  return am.out_at != null ? { t: am.out_at, len: am.secs, kind: "out" } : null;
}

const amStyle = (s: string) => (s === "BassSwap" ? "bass" : s === "Filter" ? "filter" : s === "Stems" ? "stems" : "fade");

function Overview({ deck }: { deck: number }) {
  const ref = useRef<HTMLCanvasElement>(null);
  const base = useRef<HTMLCanvasElement | null>(null);
  const wave = useWave(deck);
  // While a mix point is being dragged: where it is (seconds), shown before the plan catches up.
  const dragging = useRef<number | null>(null);
  const [hover, setHover] = useState(false);
  useEffect(() => {
    const c = ref.current!;
    const ctx = c.getContext("2d")!;
    let raf = 0;
    let built: string | null = null;
    let sig: unknown[] | null = null;
    const draw = () => {
      raf = requestAnimationFrame(draw);
      const dpr = window.devicePixelRatio || 1;
      const W = Math.floor(c.clientWidth * dpr), H = Math.floor(c.clientHeight * dpr);
      const snap = useEngine.getState().snap?.decks[deck];
      const player = useApp.getState().player;
      const am = player?.auto ? player.automix : null;
      // The playhead moves a pixel every few seconds here: redraw only when something shows a change.
      const next = [W, H, themeGeneration(), wave, snap?.loaded, snap?.duration, snap ? Math.round((livePos(deck) / (snap.duration || 1)) * W) : 0,
        snap?.decoded, snap?.cue, snap?.rate, am, snap?.stem_map, snap?.bar_jump?.[1], dragging.current];
      if (sameSig(sig, next)) return;
      sig = next;
      if (c.width !== W || c.height !== H) { c.width = W; c.height = H; built = null; }
      ctx.clearRect(0, 0, W, H);
      if (!snap?.loaded) return;
      const dur = snap.duration || 1;
      const col = deckColor(deck);
      const key = `${W}x${H}:${wave?.loadId}:${wave?.bytes.length}:${Math.round(dur)}:${col}`;
      if (wave && built !== key) {
        const off = document.createElement("canvas");
        off.width = W; off.height = H;
        const o = off.getContext("2d")!;
        const n = wave.bytes.length / 4;
        // Map by time, not by bin count: while loading, the waveform covers only part of the track.
        const total = Math.max(n, dur * WAVE_BINS_PER_SEC);
        o.fillStyle = col;
        for (let x = 0; x < W; x++) {
          const a = Math.floor((x / W) * total), b = Math.min(n, Math.max(a + 1, Math.floor(((x + 1) / W) * total)));
          if (a >= n) break;
          let p = 0;
          for (let k = a; k < b; k++) p = Math.max(p, wave.bytes[k * 4]);
          const h = (p / 255) * H * 0.9;
          o.fillRect(x, (H - h) / 2, 1, h);
        }
        base.current = off;
        built = key;
      }
      const waveEnd = wave ? wave.bytes.length / 4 / WAVE_BINS_PER_SEC : 0;
      if (base.current && wave) ctx.drawImage(base.current, 0, 0);
      if (snap.decoded > waveEnd + 0.05) {
        ctx.fillStyle = cssVar("--text-faint");
        const x0 = (waveEnd / dur) * W;
        ctx.fillRect(x0, H / 2 - 1, Math.max(0, (snap.decoded / dur) * W - x0), 2);
      }
      const px = (livePos(deck) / dur) * W;
      const text = cssVar("--text");
      ctx.fillStyle = cssVar("--panel-solid");
      ctx.globalAlpha = 0.55;
      ctx.fillRect(0, 0, px, H);
      ctx.globalAlpha = 1;
      // Stems separated so far, along the bottom (while a separation is still going).
      if (snap.stem_map) {
        const per = (snap.stem_chunk_secs / dur) * W;
        ctx.fillStyle = text;
        ctx.globalAlpha = 0.2;
        ctx.fillRect(0, H - 3 * dpr, W, 3 * dpr);
        ctx.globalAlpha = 0.9;
        for (let k = 0; k < snap.stem_map.length; k++) if (snap.stem_map[k] === "1") ctx.fillRect(k * per, H - 3 * dpr, Math.ceil(per), 3 * dpr);
        ctx.globalAlpha = 1;
      }
      ctx.fillStyle = text;
      ctx.fillRect(px - dpr / 2, 0, Math.max(1, dpr), H);
      ctx.fillStyle = "#ffb020";
      ctx.fillRect((snap.cue / dur) * W - dpr / 2, 0, Math.max(1, dpr), H * 0.3);
      if (snap.bar_jump) {
        const xt = (snap.bar_jump[1] / dur) * W;
        ctx.fillRect(xt - dpr, 0, 2 * dpr, H);
      }
      // Auto DJ plan: where this track hands over / where the next one comes in. Drag to move it.
      const mp = mixPoint(am, deck);
      if (mp) {
        const t = dragging.current ?? mp.t;
        const x0 = (t / dur) * W, x1 = ((t + mp.len * (mp.kind === "out" ? snap.rate : 1)) / dur) * W;
        ctx.fillStyle = text;
        ctx.globalAlpha = 0.3;
        ctx.fillRect(x0, 0, Math.max(3 * dpr, x1 - x0), H);
        ctx.globalAlpha = 1;
        ctx.fillRect(x0 - dpr, 0, 2 * dpr, H);
        // A grab handle on top.
        ctx.beginPath();
        ctx.moveTo(x0 - 5 * dpr, 0); ctx.lineTo(x0 + 5 * dpr, 0); ctx.lineTo(x0, 7 * dpr);
        ctx.fill();
        ctx.font = `bold ${9 * dpr}px system-ui`;
        const label = mp.kind === "in" ? "IN" : "OUT";
        const tw = ctx.measureText(label).width;
        const lx = mp.kind === "in" ? x0 + 3 * dpr : Math.max(0, x0 - tw - 3 * dpr);
        ctx.fillStyle = cssVar("--panel-solid");
        ctx.globalAlpha = 0.8;
        ctx.fillRect(lx - 2 * dpr, H - 12 * dpr, tw + 4 * dpr, 11 * dpr);
        ctx.globalAlpha = 1;
        ctx.fillStyle = text;
        ctx.fillText(label, lx, H - 3.5 * dpr);
      }
    };
    raf = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(raf);
  }, [deck, wave]);

  /** The Auto DJ mix point under the pointer, if it's close enough to grab. */
  const grabbable = (clientX: number) => {
    const snap = useEngine.getState().snap?.decks[deck];
    const player = useApp.getState().player;
    const mp = mixPoint(player?.auto ? player.automix : null, deck);
    if (!snap?.loaded || !mp) return null;
    const r = ref.current!.getBoundingClientRect();
    const x = ((mp.t / (snap.duration || 1)) * r.width) + r.left;
    return Math.abs(clientX - x) <= 7 ? mp : null;
  };

  const onDown = (e: React.PointerEvent) => {
    const snap = useEngine.getState().snap?.decks[deck];
    if (!snap?.loaded || e.button !== 0) return;
    const c = ref.current!;
    const r = c.getBoundingClientRect();
    const at = (x: number) => Math.max(0, Math.min(1, (x - r.left) / r.width)) * snap.duration;
    const mp = grabbable(e.clientX);
    if (!mp) {
      // Seek: on the bar (finish this one, carry on from the nearest bar to the click); Shift = now.
      cmd.deckSeek(deck, at(e.clientX), !e.shiftKey);
      return;
    }
    // Move Auto DJ's in / out point for the next mix (Auto DJ stays on).
    try { c.setPointerCapture(e.pointerId); } catch { /* synthetic pointers */ }
    dragging.current = mp.t;
    const mv = (ev: PointerEvent) => { dragging.current = at(ev.clientX); };
    const up = () => {
      c.removeEventListener("pointermove", mv);
      c.removeEventListener("pointerup", up);
      c.removeEventListener("pointercancel", up);
      const t = dragging.current;
      const p = useApp.getState().player;
      const am = p?.automix;
      const next = am ? p?.deck_songs[am.to] : null;
      if (t != null && am && next && Math.abs(t - mp.t) > 0.05) {
        cmd.automixOverride({
          to_song: next.id,
          out_at: mp.kind === "out" ? t : am.out_at,
          in_at: mp.kind === "in" ? t : am.in_at,
          bars: Math.max(1, Math.round(am.secs / (am.bar_secs || 2))),
          style: amStyle(am.style),
        });
      }
      // Hold the dragged spot until the new plan arrives.
      setTimeout(() => { dragging.current = null; }, 400);
    };
    c.addEventListener("pointermove", mv);
    c.addEventListener("pointerup", up);
    c.addEventListener("pointercancel", up);
  };
  const custom = useApp((s) => s.player?.auto && s.player.automix?.custom && mixPoint(s.player.automix, deck) != null);
  return (
    <div className="overview-wrap">
      <canvas className={`overview ${hover ? "grab" : ""}`} ref={ref} onPointerDown={onDown}
        onPointerMove={(e) => { const g = grabbable(e.clientX) != null; if (g !== hover) setHover(g); }}
        onPointerLeave={() => setHover(false)}
        title="Click to jump there on the next bar (Shift: straight away). Drag the IN / OUT marker to move Auto DJ's mix point." />
      {custom && <button className="overview-reset" onClick={() => cmd.automixOverride(null)} title="Go back to Auto DJ's own mix points">reset mix</button>}
    </div>
  );
}

// ---------------- deck ----------------

const RANGES = [0.08, 0.16, 0.5];

function KeyLockButton({ deck }: { deck: number }) {
  const on = useEngine((s) => s.snap?.decks[deck].keylock ?? false);
  return (
    <button className={`keylock ${on ? "on" : ""}`} onClick={() => cmd.deckKeylock(deck, !on)}
      title={on ? "Key lock on: tempo changes keep the original pitch" : "Key lock off: tempo changes shift pitch like vinyl"}>KEY</button>
  );
}

/** Tempo fader: relative drag, auto-widening range, fine nudges, eased reset. */
function TempoControl({ deck }: { deck: number }) {
  const tempo = useEngine((s) => s.snap?.decks[deck].tempo ?? 1);
  const target = useEngine((s) => s.snap?.decks[deck].tempo_target ?? 1);
  const [range, setRange] = useState(0.08);
  // Never let the tempo sit outside the fader: widen the range to fit.
  const needed = Math.max(Math.abs(tempo - 1), Math.abs(target - 1));
  const shown = needed > range ? RANGES.find((r) => r >= needed - 1e-9) ?? 0.5 : range;
  useEffect(() => { if (shown !== range) setRange(shown); }, [shown, range]);
  // While dragging, track our own value so the thumb follows the hand, not the glide.
  const [local, setLocal] = useState<number | null>(null);
  const clear = useRef<number>(0);
  const set = (t: number) => {
    setLocal(t);
    window.clearTimeout(clear.current);
    clear.current = window.setTimeout(() => setLocal(null), 400);
    cmd.deckSet(deck, "tempo", t);
  };
  const value = (local ?? target) - 1;
  const pct = (tempo - 1) * 100;
  const step = (d: number) => set(Math.max(0.5, Math.min(1.5, (local ?? target) + d)));
  return (
    <div className="tempo">
      <span className="tempo-val" title={target !== tempo ? `gliding to ${((target - 1) * 100).toFixed(2)}%` : undefined}>{pct >= 0 ? "+" : ""}{pct.toFixed(2)}%</span>
      <button className="tempo-nudge" onClick={() => step(0.0005)} title="+0.05%">▲</button>
      <Fader
        vertical
        center
        length={78}
        min={-range}
        max={range}
        value={Math.max(-range, Math.min(range, value))}
        marker={Math.max(-range, Math.min(range, tempo - 1))}
        onChange={(v) => set(1 + v)}
        onReset={() => { setLocal(null); cmd.deckSet(deck, "tempo_reset", 0); }}
        color={deckVar(deck)}
        wheelStep={0.0005}
        title="Tempo: drag (Shift = fine), scroll for 0.05% steps, double-click to ease back to 0%"
      />
      <button className="tempo-nudge" onClick={() => step(-0.0005)} title="−0.05%">▼</button>
      <button className="range-btn" onClick={() => setRange(RANGES[(RANGES.indexOf(range) + 1) % RANGES.length])}
        title="Fader range (widens automatically if the tempo goes past it)">±{Math.round(range * 100)}</button>
      <KeyLockButton deck={deck} />
    </div>
  );
}

/** Elapsed / remaining, ticking on its own so the deck around it doesn't redraw 10× a second. */
function DeckTimes({ deck }: { deck: number }) {
  const duration = useEngine((s) => s.snap?.decks[deck].duration ?? 0);
  const buffering = useEngine((s) => s.snap?.decks[deck].buffering ?? false);
  const [pos, setPos] = useState(0);
  useEffect(() => {
    // Whole seconds are all that's shown: only re-render when one changes.
    const t = setInterval(() => setPos(Math.floor(livePos(deck))), 100);
    return () => clearInterval(t);
  }, [deck]);
  return (
    <div className="deck-times">
      <span>{fmtTime(pos)}</span>
      {buffering && <span className="buffering-tag">buffering</span>}
      <span>-{fmtTime(Math.max(0, duration - pos))}</span>
    </div>
  );
}

function DeckPanel({ deck }: { deck: number }) {
  const song = useApp((s) => s.player?.deck_songs[deck] ?? null);
  const auto = useApp((s) => s.player?.auto ?? false);
  const isLive = useApp((s) => (s.player?.active ?? 0) === deck);
  // Just what this panel shows (a whole-deck selector redrew it on every engine update).
  const d = useEngine(useShallow((s) => {
    const x = s.snap?.decks[deck];
    return x ? { playing: x.playing, synced: x.synced, bpm: x.bpm } : null;
  }));
  if (!d) return null;
  const nudge = (v: number) => cmd.deckSet(deck, "nudge", v);
  const skip = async () => {
    const title = song?.title;
    try {
      await cmd.skipDeck(deck);
      if (title) useApp.getState().toast(`Skipped ${title}`);
    } catch (e) {
      useApp.getState().toast(String(e));
    }
  };
  const skipTip = isLive
    ? "Skip: mix into the next track now"
    : auto
      ? "Skip the track cued here: Auto DJ cues the one after it"
      : "Skipping the cued track needs Auto DJ on (it picks the next one). Load another track here instead.";

  return (
    <div className={`deck deck-${deck}`} data-drop={`deck-${deck}`}>
      <div className="deck-top">
        {song?.coverArt ? <img className="deck-art" src={coverUrl(song.coverArt, 96)} alt="" /> : <div className="deck-art empty">{DECK_NAMES[deck]}</div>}
        <div className="deck-meta">
          <div className="deck-title">{song?.title ?? "Empty deck"}</div>
          <div className="deck-artist">{song ? <ArtistLink id={song.artistId} name={song.artist} /> : "Drag a track here"}</div>
        </div>
        <div className="deck-stats">
          <BpmReadout deck={deck} />
          <KeyReadout deck={deck} />
        </div>
      </div>
      <Overview deck={deck} />
      <DeckTimes deck={deck} />
      <PadSection deck={deck} />
      <StemStrip deck={deck} songId={song?.id} />
      <div className="deck-body">
        <div className="deck-buttons">
          <button className={`deck-btn cue`} onClick={() => cmd.deckCue(deck)} title="Cue: while playing, jump back to the cue point; while paused, set it">CUE</button>
          <button className={`deck-btn play ${d.playing ? "on" : ""}`} onClick={() => cmd.deckToggle(deck)} title="Play/Pause">
            {d.playing ? <IPause size={18} /> : <IPlay size={18} />}
          </button>
          <button className={`deck-btn sync ${d.synced ? "on" : ""}`} disabled={!d.bpm} onClick={async () => { if (!(await cmd.deckSync(deck))) useApp.getState().toast("Can't sync: both decks need a detected BPM within range"); }}
            title={d.synced ? "Synced: following the other deck's tempo and beats. Move the tempo fader to release." : "Match this deck's tempo and beat phase to the other deck, and keep following it"}>SYNC</button>
          <button className="deck-btn skip" disabled={!song || (!isLive && !auto)} onClick={skip} title={skipTip} aria-label="Skip"><INext size={16} /></button>
          <div className="nudge">
            <button onPointerDown={() => nudge(-0.04)} onPointerUp={() => nudge(0)} onPointerLeave={() => nudge(0)} title="Hold to slow down briefly (pitch bend)">‹‹</button>
            <button onPointerDown={() => nudge(0.04)} onPointerUp={() => nudge(0)} onPointerLeave={() => nudge(0)} title="Hold to speed up briefly (pitch bend)">››</button>
          </div>
        </div>
        <JogWheel deck={deck} cover={song?.coverArt} />
        <TempoControl deck={deck} />
      </div>
    </div>
  );
}

const STEMS = ["Vocals", "Drums", "Bass", "Melody"];
const ALL_ON = [1, 1, 1, 1];

/** Make sure the separation model is downloaded (asking first). */
async function ensureStemModel(): Promise<boolean> {
  try {
    const info = await cmd.stemsInfo();
    if (info.model_ready) return true;
    const ok = await confirmBox(`Stem separation runs on this computer and needs a one-time ${Math.round(info.model_bytes / 1e6)} MB download (the HTDemucs model). Separating a song takes a bit over half as long as the song. Download it now?`, "Download");
    if (!ok) return false;
    useApp.setState({ stemModel: [0, info.model_bytes] });
    await cmd.stemsDownloadModel();
    useApp.setState({ stemModel: null });
    return true;
  } catch (e) {
    useApp.setState({ stemModel: null });
    useApp.getState().toast(String(e));
    return false;
  }
}

/** Separate a track into stems (locally) and mute / solo them. */
export function StemStrip({ deck, songId }: { deck: number; songId?: string }) {
  const loaded = useEngine((s) => s.snap?.decks[deck].loaded ?? false);
  const has = useEngine((s) => s.snap?.decks[deck].stems ?? false);
  const ready = useEngine((s) => s.snap?.decks[deck].stems_ready ?? 0);
  const auto = useApp((s) => s.player?.stems_auto ?? false);
  const gains = useEngine(useShallow((s) => s.snap?.decks[deck].stem_gain ?? ALL_ON));
  const job = useApp((s) => s.stemJobs.find((j) => j.song_id === songId && j.state !== "done"));
  const dl = useApp((s) => s.stemModel);
  if (!loaded || !songId) return null;
  if (has) {
    const allOn = gains.every((g) => g > 0.5);
    return (
      <div className="stems">
        {STEMS.map((name, i) => {
          const on = gains[i] > 0.5;
          return (
            <button key={name} className={`stem s${i} ${on ? "on" : ""}`}
              title={`${name}: click to ${on ? "mute" : "bring back"}, right-click to solo`}
              onClick={() => cmd.deckStem(deck, i, on ? 0 : 1)}
              onContextMenu={(e) => { e.preventDefault(); STEMS.forEach((_, k) => cmd.deckStem(deck, k, k === i ? 1 : 0)); }}>
              {name}
            </button>
          );
        })}
        <button className={`stem all ${allOn ? "" : "on"}`} disabled={allOn} title="All stems back on" onClick={() => STEMS.forEach((_, k) => cmd.deckStem(deck, k, 1))}>All</button>
        {ready < 1 && <StemFill deck={deck} ready={ready} />}
      </div>
    );
  }
  if (dl) {
    return <div className="stems busy"><span className="dim small">Downloading the stem model… {Math.round((dl[0] / dl[1]) * 100)}%</span><div className="stem-prog"><i style={{ width: `${(dl[0] / dl[1]) * 100}%` }} /></div></div>;
  }
  if (job) {
    const label = job.state === "error" ? `Couldn't separate: ${job.error}` : job.state === "waiting" ? "Waiting for the track to finish loading…" : job.state === "loading" ? "Starting the separator…" : job.state === "queued" ? "Queued…" : `Separating stems… ${Math.round(job.progress * 100)}%${job.eta != null ? ` · ${Math.ceil(job.eta / 10) * 10 > 60 ? `${Math.ceil(job.eta / 60)} min` : `${Math.ceil(job.eta / 10) * 10} s`} left` : ""}`;
    return (
      <div className={`stems busy ${job.state === "error" ? "err" : ""}`}>
        <span className="dim small">{label}</span>
        {job.state !== "error" && <div className="stem-prog"><i style={{ width: `${job.progress * 100}%` }} /></div>}
        <button className="text-btn" onClick={() => (job.state === "error" ? cmd.stemsSeparate(deck) : cmd.stemsCancel(job.song_id))}>{job.state === "error" ? "Retry" : "Cancel"}</button>
      </div>
    );
  }
  const start = async () => {
    if (!(await ensureStemModel())) return;
    try {
      await cmd.stemsSeparate(deck);
    } catch (e) {
      useApp.getState().toast(String(e));
    }
  };
  return (
    <div className="stems">
      <button className="stem-start" onClick={start} title="Split this track into vocals, drums, bass and melody (runs locally, cached afterwards)">✦ Separate stems</button>
      <button className={`stem-auto ${auto ? "on" : ""}`} onClick={async () => {
        if (!auto && !(await ensureStemModel())) return;
        cmd.setStemsAuto(!auto);
      }}
        title={auto ? "Auto: every track loaded onto a deck is separated in the background. Click to turn off." : "Separate every track loaded onto a deck automatically, in the background"}>Auto</button>
    </div>
  );
}

/**
 * How far along a separation is, laid out along the track: the parts already separated are
 * filled in where they are (it starts at the playhead, or where Auto DJ will bring the track in).
 */
function StemFill({ deck, ready }: { deck: number; ready: number }) {
  const map = useEngine((s) => s.snap?.decks[deck].stem_map ?? "");
  const chunk = useEngine((s) => s.snap?.decks[deck].stem_chunk_secs ?? 1);
  const dur = useEngine((s) => s.snap?.decks[deck].duration ?? 0);
  const inAt = useApp((s) => (s.player?.auto && s.player.automix?.to === deck ? s.player.automix.in_at : null));
  const pct = (t: number) => `${Math.max(0, Math.min(100, (t / (dur || 1)) * 100))}%`;
  // Runs of ready chunks as one gradient: filled where separated, clear elsewhere.
  const stops: string[] = [];
  for (let k = 0; k < map.length; k++) {
    const c = map[k] === "1" ? "var(--stem-ready, currentColor)" : "transparent";
    stops.push(`${c} ${pct(k * chunk)}`, `${c} ${pct((k + 1) * chunk)}`);
  }
  return (
    <div className="stem-fill" title={`Still separating: ${Math.round(ready * 100)}% done, starting ${inAt != null ? "where Auto DJ brings this track in" : "from where it's playing"}. Parts not done yet play the full mix.`}>
      <i style={{ width: "100%", background: stops.length ? `linear-gradient(to right, ${stops.join(", ")})` : "transparent" }} />
      {inAt != null && <b className="stem-fill-in" style={{ left: pct(inAt) }} />}
    </div>
  );
}

/** Just what the key readout uses, as primitives (`key` is a new object on every update). */
function keyFields(d: DeckSnapshot | undefined) {
  return { tonic: d?.key?.tonic, minor: d?.key?.minor, camelot: d?.key?.camelot, loaded: d?.loaded, analyzed: d?.analyzed, partial: d?.analysis_partial, keylock: d?.keylock, rate: d?.rate ?? 1 };
}
const keyOf = (f: ReturnType<typeof keyFields>) => (f.tonic != null ? { tonic: f.tonic, minor: !!f.minor, camelot: f.camelot ?? 0 } : null);

function KeyReadout({ deck }: { deck: number }) {
  const d = useEngine(useShallow((s) => keyFields(s.snap?.decks[deck])));
  const o = useEngine(useShallow((s) => keyFields(s.snap?.decks[1 - deck])));
  const dk = keyOf(d), ok = keyOf(o);
  if (!dk) return d.loaded && (!d.analyzed || d.partial) ? <div className="deck-key dim" title="Key is detected once the whole track has loaded">…</div> : null;
  const { key, semis } = shiftedKey(dk, d.keylock ? 1 : d.rate);
  let compat: string | null = null;
  if (ok && o.loaded) compat = compatibility(key, shiftedKey(ok, o.keylock ? 1 : o.rate).key);
  return (
    <div className={`deck-key ${compat ?? ""}`} style={{ color: "#0b0b10", background: keyColor(key), cursor: "pointer" }} onClick={() => useApp.setState({ keyWheel: true })}
      title={`Key ${keyName(dk)} (${camelot(dk)})${semis ? `, heard as ${keyName(key)} at this tempo (${semis > 0 ? "+" : ""}${semis} semitone)` : ""}.
Mixes well with ${compatibleKeys(key).join(", ")}.${compat ? ` Versus the other deck: ${compat}.` : ""}`}>
      <b>{camelot(key)}</b>
      <span>{keyName(key)}{semis ? "*" : ""}</span>
    </div>
  );
}

const PAD_COLORS = ["#ff5c5c", "#ff9f40", "#ffd93d", "#6bdc6b", "#3ddbd9", "#4d8bff", "#a66bff", "#ff6bd6"];

function HotCues({ deck }: { deck: number }) {
  const cues = useApp((s) => s.player?.hotcues[deck]);
  const loaded = useEngine((s) => s.snap?.decks[deck].loaded ?? false);
  return (
    <div className="padgrid">
      {Array.from({ length: 8 }, (_, n) => {
        const t = cues?.[n];
        const set = t != null;
        return (
          <button key={n} className={`pad ${set ? "set" : ""}`} disabled={!loaded}
            style={set ? { ["--pad" as string]: PAD_COLORS[n] } : undefined}
            onClick={(e) => cmd.deckHotcue(deck, n, e.shiftKey ? "clear" : "press")}
            onContextMenu={(e) => { e.preventDefault(); if (set) cmd.deckHotcue(deck, n, "clear"); }}
            title={set ? `Hot cue ${n + 1} at ${fmtTime(t)}: click to jump, right-click to clear` : `Set hot cue ${n + 1} here (snaps to the beat)`}>
            {n + 1}
          </button>
        );
      })}
    </div>
  );
}

const LOOP_SIZES = [1, 2, 4, 8, 16];

function LoopPads({ deck }: { deck: number }) {
  const d = useEngine(useShallow((s) => {
    const x = s.snap?.decks[deck];
    return x ? { loop_start: x.loop_start, loop_end: x.loop_end, loop_in: x.loop_in, bpm: x.bpm, loaded: x.loaded } : null;
  }));
  if (!d) return null;
  const active = d.loop_start != null && d.loop_end != null;
  const len = active && d.bpm ? ((d.loop_end! - d.loop_start!) * d.bpm) / 60 : null;
  const is = (b: number) => len != null && Math.abs(len - b) < 0.01;
  return (
    <div className="padgrid loops-grid">
      {LOOP_SIZES.map((b) => (
        <button key={b} disabled={!d.loaded} className={`pad loopsz ${is(b) ? "on" : ""}`}
          onClick={() => (is(b) ? cmd.deckLoop(deck, "exit") : cmd.deckLoop(deck, "beats", b))}
          title={`${b}-beat loop from the last beat (press again to exit)`}>{b}</button>
      ))}
      <button className="pad" disabled={!active} onClick={() => cmd.deckLoop(deck, "halve")} title="Halve the loop">½</button>
      <button className="pad" disabled={!active} onClick={() => cmd.deckLoop(deck, "double")} title="Double the loop">×2</button>
      <button className={`pad ${d.loop_in != null ? "on" : ""}`} disabled={!d.loaded}
        onClick={() => (active ? cmd.deckLoop(deck, "exit") : cmd.deckLoop(deck, "mark"))}
        title={active ? "Exit the loop" : "Manual loop: press for IN, again for OUT"}>{active ? "EXIT" : d.loop_in != null ? "OUT" : "IN"}</button>
    </div>
  );
}

type PadMode = "cues" | "loop" | "sampler";

/** Performance pads with modes, like a controller: hot cues, loops, sampler. */
function PadSection({ deck }: { deck: number }) {
  const [mode, setMode] = useState<PadMode>(() => (localStorage.getItem(`deckify-padmode-${deck}`) as PadMode) ?? "cues");
  useEffect(() => localStorage.setItem(`deckify-padmode-${deck}`, mode), [deck, mode]);
  const looping = useEngine((s) => s.snap?.decks[deck].loop_start != null);
  const samplerOn = useEngine((s) => s.snap?.pads.some((p) => p.playing) ?? false);
  return (
    <div className="padsec">
      <div className="padtabs">
        {([["cues", "CUES"], ["loop", "LOOP"], ["sampler", "SAMPLER"]] as [PadMode, string][]).map(([m, l]) => (
          <button key={m} className={`${mode === m ? "on" : ""} ${(m === "loop" && looping) || (m === "sampler" && samplerOn) ? "live" : ""}`} onClick={() => setMode(m)}>{l}</button>
        ))}
      </div>
      {mode === "cues" && <HotCues deck={deck} />}
      {mode === "loop" && <LoopPads deck={deck} />}
      {mode === "sampler" && <SamplerPads deck={deck} />}
    </div>
  );
}

/** BPM display; click to correct (½×, 2×, ⅔×, 1.5×, tap). Corrections stick per song. */
function BpmReadout({ deck }: { deck: number }) {
  const d = useEngine(useShallow((s) => {
    const x = s.snap?.decks[deck];
    return x ? { bpm: x.bpm, bpm_detected: x.bpm_detected, rate: x.rate, loaded: x.loaded, analyzed: x.analyzed, analysis_partial: x.analysis_partial, analyzed_secs: x.analyzed_secs } : null;
  }));
  const [open, setOpen] = useState(false);
  const taps = useRef<number[]>([]);
  const [tapBpm, setTapBpm] = useState<number | null>(null);
  if (!d) return null;
  const set = (bpm: number | null) => cmd.deckSetBpm(deck, bpm);
  const tap = () => {
    const now = performance.now();
    const t = taps.current;
    if (t.length && now - t[t.length - 1] > 2000) t.length = 0;
    t.push(now);
    if (t.length > 9) t.shift();
    if (t.length >= 4) {
      const bpm = (60000 * (t.length - 1)) / (t[t.length - 1] - t[0]);
      setTapBpm(bpm);
    }
  };
  const corrected = d.bpm != null && d.bpm_detected != null && Math.abs(d.bpm - d.bpm_detected) > 0.01;
  return (
    <div className="pop-anchor">
      <button className={`deck-bpm ${corrected ? "corrected" : ""}`} disabled={!d.analyzed} onClick={() => setOpen(!open)}
        title={d.bpm ? `Track BPM ${d.bpm.toFixed(2)}${corrected ? " (corrected)" : ""}${d.analysis_partial ? ` - provisional, from the first ${Math.round(d.analyzed_secs)} s; refines as the track loads` : ""}. Click to fix a wrong tempo.` : "Analysing…"}>
        <b className={d.analysis_partial ? "provisional" : ""}>{d.bpm ? (d.bpm * d.rate).toFixed(1) : d.loaded ? "…" : "-"}</b>
        <span>BPM{corrected ? " ✎" : ""}</span>
      </button>
      {open && d.bpm && (
        <div className="popover bpm-pop" onPointerLeave={() => setOpen(false)}>
          <div className="pop-title">Track tempo {d.bpm.toFixed(2)}</div>
          <div className="dim small">Detected {d.bpm_detected?.toFixed(2)}. If the beat grid looks off, the tempo is often a simple ratio away:</div>
          <div className="bpm-ratios">
            {([["½×", 0.5], ["⅔×", 2 / 3], ["¾×", 0.75], ["4⁄3×", 4 / 3], ["1.5×", 1.5], ["2×", 2]] as const).map(([l, f]) => (
              <button key={l} className="btn small" onClick={() => set(Math.round(d.bpm! * f * 100) / 100)}>{l}<span className="dim"> {(d.bpm! * f).toFixed(1)}</span></button>
            ))}
          </div>
          <div className="row">
            <button className="btn small tap" onPointerDown={tap}>TAP</button>
            <span className="dim small">{tapBpm ? `${tapBpm.toFixed(1)} BPM` : "tap along to the beat"}</span>
            {tapBpm && <button className="btn small accent" onClick={() => set(Math.round(tapBpm * 10) / 10)}>Use</button>}
          </div>
          <div className="pop-title small grid-title">Beat grid</div>
          <div className="dim small">Line the grid up with the kicks on the waveform, then mark bar 1.</div>
          <div className="grid-row">
            <span className="dim small">Shift</span>
            {[-10, -2, 2, 10].map((ms) => (
              <button key={ms} className="btn small" onClick={() => cmd.deckGrid(deck, "shift", ms)} title={`Move the grid ${Math.abs(ms)} ms ${ms < 0 ? "earlier" : "later"}`}>
                {ms < 0 ? (ms <= -10 ? "‹‹" : "‹") : ms >= 10 ? "››" : "›"} {Math.abs(ms)}ms
              </button>
            ))}
          </div>
          <div className="grid-row">
            <span className="dim small">BPM</span>
            <button className="btn small" onClick={() => cmd.deckGrid(deck, "bpm", Math.round((d.bpm! - 0.01) * 100) / 100)}>−0.01</button>
            <span className="grid-bpm">{d.bpm.toFixed(2)}</span>
            <button className="btn small" onClick={() => cmd.deckGrid(deck, "bpm", Math.round((d.bpm! + 0.01) * 100) / 100)}>+0.01</button>
          </div>
          <div className="grid-row">
            <button className="btn small accent" onClick={() => cmd.deckGrid(deck, "downbeat")} title="Make the beat at the playhead bar 1 (phrase counters and Mix line up with it)">Downbeat here</button>
            <button className="text-btn" onClick={() => { cmd.deckGrid(deck, "reset"); setTapBpm(null); }}>Reset grid</button>
          </div>
          {corrected && <button className="text-btn" onClick={() => set(null)}>Reset to detected</button>}
        </div>
      )}
    </div>
  );
}

// ---------------- mixer ----------------

function Channel({ deck }: { deck: number }) {
  const d = useEngine(useShallow((s) => {
    const x = s.snap?.decks[deck];
    return x ? { gain: x.gain, hi: x.eq[2], mid: x.eq[1], low: x.eq[0], filter: x.filter, volume: x.volume } : null;
  }));
  // Stable handlers, so the memoised knobs and fader only redraw when their value moves.
  const on = useMemo(() => {
    const set = (p: string, v: number) => cmd.deckSet(deck, p, v);
    return {
      gain: (v: number) => set("gain", knobToGain(v)),
      high: (v: number) => set("high", knobToGain(v)),
      mid: (v: number) => set("mid", knobToGain(v)),
      low: (v: number) => set("low", knobToGain(v)),
      filter: (v: number) => set("filter", v * 2 - 1),
      volume: (v: number) => set("volume", v),
      volumeReset: () => set("volume", 1),
    };
  }, [deck]);
  if (!d) return null;
  const color = deckVar(deck);
  return (
    <div className={`channel deck-${deck}`}>
      <div className="ch-knobs">
        <Knob size={30} label="GAIN" value={gainToKnob(d.gain)} onChange={on.gain} color={color} bipolar />
        <Knob size={30} label="HI" value={gainToKnob(d.hi)} onChange={on.high} color={color} bipolar />
        <Knob size={30} label="MID" value={gainToKnob(d.mid)} onChange={on.mid} color={color} bipolar />
        <Knob size={30} label="LOW" value={gainToKnob(d.low)} onChange={on.low} color={color} bipolar />
        <Knob size={30} label="FILTER" value={(d.filter + 1) / 2} onChange={on.filter} color={color} bipolar
          title="Filter: left = low-pass, right = high-pass. Double-click to centre." />
      </div>
      <div className="ch-fader">
        <Meter deck={deck} />
        <Fader vertical length={176} value={d.volume} onChange={on.volume} onReset={on.volumeReset} color={color} title="Channel volume" />
      </div>
    </div>
  );
}

/** Level meter: its own subscription (the level changes on every engine update), in 1% steps. */
function Meter({ deck }: { deck: number }) {
  const h = useEngine((s) => {
    const level = s.snap?.decks[deck].level ?? 0;
    const db = level > 0 ? 20 * Math.log10(level) : -60;
    return db > -1 ? 2 : Math.round(Math.max(0, Math.min(1, (db + 40) / 40)) * 100) / 100;
  });
  // 2 = clipping (full and hot).
  return (
    <div className="meter">
      <i style={{ transform: `scaleY(${Math.min(1, h)})` }} className={h > 1 ? "hot" : ""} />
    </div>
  );
}

function Mixer({ auto }: { auto: boolean }) {
  const [more, setMore] = useState(() => localStorage.getItem("deckify-mx-more") === "1");
  const x = useEngine((s) => s.snap?.crossfader ?? -1);
  const transitioning = useEngine((s) => s.snap?.transitioning ?? false);
  return (
    <div className="mixer">
      <div className="mixer-channels">
        <Channel deck={0} />
        <Channel deck={1} />
      </div>
      <button className={`mx-more ${more ? "on" : ""}`} onClick={() => { localStorage.setItem("deckify-mx-more", more ? "0" : "1"); setMore(!more); }}>FX & cue {more ? "▴" : "▾"}</button>
      <div className={`mx-extra ${more ? "open" : ""}`}>
        <FxRow />
        <CueRow />
      </div>
      <BeatMatch />
      <div className="xfader">
        <span>A</span>
        <Fader className="xfader-fader" length="100%" min={-1} max={1} center value={x} onChange={setXf} onReset={resetXf} title="Crossfader (double-click to centre)" />
        <span>B</span>
      </div>
      <MixButton />
      <div className="autodj">
        <RecordButton />
        <button className={`btn small ${auto ? "accent" : ""}`} onClick={() => cmd.setAuto(!auto)}
          title="Auto DJ: the queue mixes itself using the crossfade settings. Loading a deck manually turns it off.">
          Auto DJ {auto ? "on" : "off"}
        </button>
        <GenreFocusChip />
        {auto && <AutoStatus transitioning={transitioning} />}
      </div>
    </div>
  );
}

/** The deck being eased to the next track's tempo, or about to be. */
export function rampText(am: AutoMix | null): string | null {
  if (!am?.target_bpm) return null;
  if (am.ramping) return `ramping ${DECK_NAMES[1 - am.to]} → ${am.target_bpm.toFixed(1)} BPM`;
  if (am.lead_secs > 0) return `will ease to ${Math.round(am.target_bpm)} BPM`;
  return null;
}

/** What Auto DJ is doing or will do next: mixing, a tempo ramp, or the plan for the next mix. */
function AutoStatus({ transitioning }: { transitioning: boolean }) {
  const p = useApp((s) => s.player);
  const am = p?.automix ?? null;
  if (transitioning) return <span className="dim small">mixing…</span>;
  if (!p?.mix_secs) return <span className="dim small">gapless</span>;
  const ramp = rampText(am);
  const kind = am ? (am.sync ? "beat-matched" : "fade") : p.sync_mix ? "beat-matched" : "fade";
  return (
    <span className="dim small autodj-status" title={am?.reason ? `Next mix: ${am.reason}` : undefined}>
      <span className="autodj-what">{ramp ?? `${Math.round(am?.secs ?? p.mix_secs)}s ${kind}${p.crossfade ? "" : " (auto)"}`}</span>
      {am?.reason && !ramp && <span className="autodj-why">{am.reason}</span>}
    </span>
  );
}

type MixStyleUi = MixStyleName;
const MIX_STYLES: [MixStyleUi, string, string][] = [
  ["auto", "Auto", "As Auto DJ mixes: a stem blend when both tracks have stems (vocals handed over, basslines swapped, drums last), otherwise a bass swap"],
  ["bass", "Bass swap", "Incoming bass stays cut until halfway, then the basslines swap on the beat"],
  ["fade", "Fade", "Plain crossfade"],
  ["filter", "Filter", "The outgoing track is filtered away as it fades"],
  ["stems", "Stems", "On separated stems: the new track arrives as drums and music, the old vocal bows out first, basslines swap halfway, old drums go last (a bass swap if either track's stems aren't ready)"],
];

function RecordButton() {
  const secs = useEngine((s) => s.snap?.recording ?? null);
  const toggle = async () => {
    try {
      if (secs == null) {
        const path = await cmd.recordStart();
        useApp.getState().toast(`Recording to ${path.split(/[\\/]/).pop()}`);
      } else {
        const [path, len] = await cmd.recordStop();
        useApp.getState().toast(`Saved ${fmtTime(len)} mix → ${path}`);
      }
    } catch (e) {
      useApp.getState().toast(String(e));
    }
  };
  return (
    <button className={`rec-btn ${secs != null ? "on" : ""}`} onClick={toggle} title={secs != null ? "Stop recording" : "Record your mix (master output) to a WAV file in Music/Deckify Recordings"}>
      <i /> {secs != null ? fmtTime(secs) : "REC"}
    </button>
  );
}

function RestoreTempoToggle() {
  const on = useApp((s) => s.player?.restore_tempo ?? true);
  return (
    <label className="check small restore-tempo" title="After the mix, slowly bring the new track back to its own BPM (Auto DJ and Mix)">
      <input type="checkbox" checked={on} onChange={(e) => cmd.setRestoreTempo(e.target.checked)} /> ↩ BPM
    </label>
  );
}

/** One-button transition: tempo-match, start on the beat, mix across in N bars. */
function MixButton() {
  const s = useEngine(useShallow((st) => (st.snap ? {
    playing0: st.snap.decks[0].playing, playing1: st.snap.decks[1].playing, loaded0: st.snap.decks[0].loaded, loaded1: st.snap.decks[1].loaded,
    xfRight: st.snap.crossfader > 0, mixTo: st.snap.mix_progress?.to ?? null, progress: st.snap.mix_progress ? Math.round(st.snap.mix_progress.progress * 500) / 500 : 0,
  } : null)));
  const [bars, setBars] = useState(() => Number(localStorage.getItem("deckify-mix-bars") ?? 16));
  const [style, setStyle] = useState<MixStyleUi>(() => (localStorage.getItem("deckify-mix-style2") as MixStyleUi) ?? "auto");
  useEffect(() => { localStorage.setItem("deckify-mix-bars", String(bars)); localStorage.setItem("deckify-mix-style2", style); }, [bars, style]);
  if (!s) return null;
  const live = s.playing0 && !(s.playing1 && s.xfRight) ? 0 : s.playing1 ? 1 : null;
  const to = live == null ? null : 1 - live;
  const ready = to != null && (to === 0 ? s.loaded0 : s.loaded1);
  const mixing = s.mixTo != null ? { to: s.mixTo, progress: s.progress } : null;
  if (mixing) {
    return (
      <div className="mixbtn mixing">
        <div className="mix-progress"><i style={{ transform: `scaleX(${mixing.progress})` }} /></div>
        <span className="small">Mixing into {DECK_NAMES[mixing.to]}… {Math.round(mixing.progress * 100)}%</span>
        <button className="text-btn" onClick={() => cmd.mixCancel()} title="Stop the automatic mix where it is">Cancel</button>
      </div>
    );
  }
  const mixInto = async (d: number) => { try { await cmd.mixTo(d, bars, style); } catch (e) { useApp.getState().toast(String(e)); } };
  // Both decks playing: either could be the one to keep, so offer both ways.
  const both = s.playing0 && s.playing1;
  return (
    <div className="mixbtn">
      {both ? (
        <span className="mix-both">
          <button className="btn small accent" onClick={() => mixInto(0)} title={`Both decks are playing: mix across into A over ${bars} bars (B fades out)`}>◂ Mix A</button>
          <button className="btn small accent" onClick={() => mixInto(1)} title={`Both decks are playing: mix across into B over ${bars} bars (A fades out)`}>Mix B ▸</button>
        </span>
      ) : (
        <button className="btn small accent" disabled={!ready}
          title={ready ? `Ease both decks to ${DECK_NAMES[to!]}'s tempo, drop it on the beat and mix across over ${bars} bars` : "Play one deck and load the other to mix"}
          onClick={() => mixInto(to!)}>
          Mix ▸ {to != null ? DECK_NAMES[to] : ""}
        </button>
      )}
      <div className="seg mini">
        {[4, 8, 16, 32].map((n) => <button key={n} className={bars === n ? "on" : ""} onClick={() => setBars(n)} title={`${n} bars`}>{n}</button>)}
      </div>
      <select value={style} onChange={(e) => setStyle(e.target.value as MixStyleUi)} title={MIX_STYLES.find((m) => m[0] === style)?.[2]}>
        {MIX_STYLES.map(([k, l]) => <option key={k} value={k}>{l}</option>)}
      </select>
      <RestoreTempoToggle />
    </div>
  );
}

const ECHO_BEATS = [0.25, 0.5, 0.75, 1, 2];
const beatLabel = (b: number) => ({ 0.25: "¼", 0.5: "½", 0.75: "¾", 1: "1", 2: "2" } as Record<number, string>)[b] ?? String(b);

function FxRow() {
  const f = useEngine(useShallow((s) => (s.snap ? s.snap.decks.flatMap((d) => [d.echo, d.reverb, d.echo_beats]) : null)));
  if (!f) return null;
  const fx = (deck: number) => {
    const d = { echo: f[deck * 3], reverb: f[deck * 3 + 1], echo_beats: f[deck * 3 + 2] };
    const color = deckVar(deck);
    const next = ECHO_BEATS[(ECHO_BEATS.indexOf(d.echo_beats) + 1) % ECHO_BEATS.length] ?? 0.75;
    return (
      <div className={`fx deck-${deck}`}>
        <Knob size={26} label="ECHO" value={d.echo} defaultValue={0} onChange={(v) => cmd.deckSet(deck, "echo", v)} color={color}
          title="Echo amount (synced to the beat). Turn it up, then pull the fader down for an echo-out." />
        <button className="fx-beats" title="Echo time in beats" onClick={() => cmd.deckSet(deck, "echo_beats", next)}>{beatLabel(d.echo_beats)}</button>
        <Knob size={26} label="VERB" value={d.reverb} defaultValue={0} onChange={(v) => cmd.deckSet(deck, "reverb", v)} color={color} title="Reverb amount" />
      </div>
    );
  };
  return <div className="fx-row">{fx(0)}<span className="fx-label">FX</span>{fx(1)}</div>;
}

function CueRow() {
  const s = useEngine(useShallow((st) => (st.snap ? { pfl0: st.snap.decks[0].pfl, pfl1: st.snap.decks[1].pfl, cue_split: st.snap.cue_split, cue_volume: st.snap.cue_volume } : null)));
  if (!s) return null;
  const isOn = (deck: number) => (deck === 0 ? s.pfl0 : s.pfl1);
  const pfl = (deck: number) => (
    <button className={`pfl-btn deck-${deck} ${isOn(deck) ? "on" : ""}`} onClick={() => cmd.deckSet(deck, "pfl", isOn(deck) ? 0 : 1)}
      title={`Headphone cue for deck ${DECK_NAMES[deck]}: hear it in your cue ear before the crowd does`}>
      🎧 {DECK_NAMES[deck]}
    </button>
  );
  return (
    <div className="cue-row">
      {pfl(0)}
      <button className={`btn small ${s.cue_split ? "accent" : ""}`} onClick={() => cmd.setCueMode(!s.cue_split, s.cue_volume)}
        title="Split cue for one pair of earphones: LEFT ear = what the crowd hears (master), RIGHT ear = decks with 🎧 on">
        Split cue {s.cue_split ? "on" : "off"}
      </button>
      {s.cue_split && <Knob size={22} value={s.cue_volume / 1.2} defaultValue={0.8 / 1.2} onChange={(v) => cmd.setCueMode(true, v * 1.2)} title="Cue volume" />}
      {pfl(1)}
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
      const next = { dBpm: bb - ba, phase: both ? diff : null };
      setInfo((i) => (i.dBpm !== null && Math.abs((i.dBpm ?? 0) - next.dBpm) < 0.005 && Math.abs((i.phase ?? 9) - (next.phase ?? 9)) < 0.004 ? i : next));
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

// ---------------- sampler ----------------

type PadInfo = EngineSnapshot["pads"][number];
/** Pads flattened to primitives (progress in 2% steps), so unchanged pads don't re-render. */
const PAD_FIELDS = 7;
const flatPads = (pads: PadInfo[] | undefined) => (pads ?? []).flatMap((p) => [p.loaded, p.name, p.playing, p.looped, p.beats, p.gain, Math.round(p.progress * 50) / 50]);
const unflatPads = (f: unknown[]): PadInfo[] => Array.from({ length: f.length / PAD_FIELDS }, (_, i) => {
  const [loaded, name, playing, looped, beats, gain, progress] = f.slice(i * PAD_FIELDS, (i + 1) * PAD_FIELDS);
  return { loaded, name, playing, looped, beats, gain, progress } as PadInfo;
});

function SamplerPads({ deck }: { deck: number }) {
  const flat = useEngine(useShallow((s) => flatPads(s.snap?.pads)));
  const pads = useMemo(() => unflatPads(flat), [flat]);
  const [menu, setMenu] = useState<{ pad: number; x: number; y: number } | null>(null);
  const toast = useApp.getState().toast;
  const capture = async (pad: number, beats?: number) => {
    setMenu(null);
    try { toast(`Pad ${pad + 1}: ${await cmd.padCapture(deck, pad, beats)}`); } catch (e) { toast(String(e)); }
  };
  return (
    <>
      <div className="padgrid">
        {pads.map((p, i) => (
          <button key={i} data-drop={`pad-${i}`} className={`pad spad ${p.loaded ? "set" : ""} ${p.playing ? "on" : ""} ${p.looped ? "loop" : ""}`}
            onClick={() => cmd.padTrigger(i)}
            onContextMenu={(e) => { e.preventDefault(); setMenu({ pad: i, x: e.clientX, y: e.clientY }); }}
            title={p.loaded ? `${p.name}${p.looped ? " (beat-locked loop)" : ""}. Right-click for options` : `Empty. Right-click to capture a loop from deck ${DECK_NAMES[deck]}, or drag a track here`}>
            <span className="spad-name">{p.loaded ? p.name : "·"}</span>
            {p.looped && <span className="spad-loop">⟲{p.beats}</span>}
            {p.playing && <i className="spad-prog" style={{ width: `${p.progress * 100}%` }} />}
          </button>
        ))}
      </div>
      {menu && (
        <div className="menu" style={{ left: Math.min(menu.x, window.innerWidth - 230), top: Math.min(menu.y, window.innerHeight - 230) }} onPointerLeave={() => setMenu(null)}>
          <div className="menu-head">Pad {menu.pad + 1} · capture from deck {DECK_NAMES[deck]}</div>
          <button onClick={() => capture(menu.pad)}>Active loop, or last 4 beats</button>
          <button onClick={() => capture(menu.pad, 8)}>Last 8 beats</button>
          <button onClick={() => capture(menu.pad, 16)}>Last 16 beats</button>
          <div className="sep" />
          <div className="menu-row">
            <span className="dim small">Volume</span>
            <Fader length={110} value={pads[menu.pad]?.gain ?? 0.8} max={1.5} onChange={(v) => cmd.padGain(menu.pad, v)} onReset={() => cmd.padGain(menu.pad, 0.8)} />
          </div>
          <button onClick={() => { cmd.padClear(menu.pad); setMenu(null); }}>Clear pad</button>
          <button onClick={() => { cmd.padsStop(); setMenu(null); }}>Stop all pads</button>
          <button onClick={() => { cmd.padsReset(); setMenu(null); }}>Reset pads to built-in sounds</button>
        </div>
      )}
    </>
  );
}

// ---------------- coach ----------------

type Tip = { text: string; tone?: "good" | "warn" };

/** Bars/beats into the track from the beat grid (assumes the first beat is a downbeat). */
function barPos(d: { bpm: number | null; beat_offset: number }, pos: number) {
  if (!d.bpm) return null;
  const beats = Math.floor(((pos - d.beat_offset) * d.bpm) / 60);
  if (beats < 0) return null;
  return { bar: Math.floor(beats / 4) + 1, beat: (beats % 4) + 1, toPhrase: 16 - (beats % 16) };
}

function coachTips(): Tip[] {
  const s = useEngine.getState().snap;
  const p = useApp.getState().player;
  if (!s || !p) return [];
  const [a, b] = s.decks;
  const tips: Tip[] = [];
  if (p.auto) return [{ text: "Auto DJ is mixing your queue. Watch the crossfader and tempo move, or load a deck to take over." }];
  if (!a.loaded && !b.loaded) return [{ text: "Drag a track onto each deck from the browser below. Start with two tracks of similar tempo." }];
  if (!a.loaded || !b.loaded) return [{ text: `Load a second track onto deck ${a.loaded ? "B" : "A"}. Pick one within a few BPM of the first.` }];
  if (!a.analyzed || !b.analyzed) return [{ text: "Analysing the tracks for tempo, beats and key…" }];
  const playing = a.playing ? 0 : b.playing ? 1 : null;
  if (playing == null) return [{ text: "Press play on one deck. That's your 'live' track. The other one is what you'll mix in." }];
  const live = s.decks[playing];
  const nextIdx = 1 - playing;
  const next = s.decks[nextIdx];
  const L = DECK_NAMES[playing], N = DECK_NAMES[nextIdx];
  const dBpm = (next.bpm ?? 0) * next.rate - (live.bpm ?? 0) * live.rate;
  const liveBar = barPos(live, livePos(playing));

  if (next.key && live.key) {
    const c = compatibility(shiftedKey(next.key, next.keylock ? 1 : next.rate).key, shiftedKey(live.key, live.keylock ? 1 : live.rate).key);
    if (c === "clash") tips.push({ text: `Keys may clash (${camelot(shiftedKey(live.key, live.keylock ? 1 : live.rate).key)} vs ${camelot(shiftedKey(next.key, next.keylock ? 1 : next.rate).key)}). Mix quickly, or pick a track in ${compatibleKeys(shiftedKey(live.key, live.keylock ? 1 : live.rate).key).join(" / ")}.`, tone: "warn" });
  }
  if (!next.playing) {
    if (Math.abs(dBpm) > 0.05) {
      const pct = (((live.bpm! * live.rate) / next.bpm! - 1) * 100).toFixed(1);
      tips.unshift({ text: `Deck ${N} is ${Math.abs(dBpm).toFixed(1)} BPM ${dBpm > 0 ? "faster" : "slower"} than ${L}. Press SYNC on ${N}, or set its tempo to ${+pct > 0 ? "+" : ""}${pct}% by hand.` });
    } else if (next.eq[0] > 0.3) {
      tips.unshift({ text: `Tempos match. Turn deck ${N}'s LOW all the way down first, so two bass lines don't fight when it comes in.` });
    } else if (liveBar) {
      tips.unshift({ text: `Ready. Start ${N} on a phrase: ${liveBar.toPhrase === 16 ? "now!" : `${liveBar.toPhrase} beat${liveBar.toPhrase > 1 ? "s" : ""} until ${L}'s next 4-bar phrase.`} Keep the crossfader on ${L} and listen in your cue ear.`, tone: liveBar.toPhrase === 16 ? "good" : undefined });
    }
    return tips;
  }
  // both playing
  const ph = (d: typeof a, pos: number) => ((((pos - d.beat_offset) * d.bpm!) / 60) % 1 + 1) % 1;
  let diff = ph(next, livePos(nextIdx)) - ph(live, livePos(playing));
  diff = (((diff % 1) + 1.5) % 1) - 0.5;
  const ms = (diff * 60000) / (live.bpm! * live.rate);
  if (Math.abs(dBpm) > 0.05) tips.unshift({ text: `Tempos differ by ${dBpm.toFixed(2)} BPM, so the beats will drift apart. Press SYNC on ${N}.`, tone: "warn" });
  else if (Math.abs(ms) > 12) tips.unshift({ text: `Beats are ${Math.abs(ms).toFixed(0)} ms apart (${N} ${ms > 0 ? "ahead" : "behind"}). Hold ${ms > 0 ? "‹‹" : "››"} on ${N} briefly to nudge it into line.`, tone: "warn" });
  else {
    const x = s.crossfader, towardNext = nextIdx === 1 ? x : -x;
    if (towardNext < 0.9) tips.unshift({ text: `Locked in. Bring ${N} in: slide the crossfader towards ${N} over 8–16 beats, then swap bass on a downbeat (LOW down on ${L}, up on ${N}). Or press Mix ▸ and watch how it's done.`, tone: "good" });
    else if (live.volume > 0.05 && s.decks[playing].playing) tips.unshift({ text: `Mix done! ${N} is now live. Stop ${L} and load the next track onto it.`, tone: "good" });
  }
  return tips;
}

function Coach({ on, toggle }: { on: boolean; toggle: () => void }) {
  const [tips, setTips] = useState<Tip[]>([]);
  const [bars, setBars] = useState<(ReturnType<typeof barPos>)[]>([null, null]);
  useEffect(() => {
    if (!on) return;
    const t = setInterval(() => {
      const next = coachTips();
      setTips((cur) => (cur.length === next.length && cur.every((x, i) => x.text === next[i].text && x.tone === next[i].tone) ? cur : next));
      const s = useEngine.getState().snap;
      if (!s) return;
      const nb = [0, 1].map((d) => (s.decks[d].loaded ? barPos(s.decks[d], livePos(d)) : null));
      const same = (x: ReturnType<typeof barPos>, y: ReturnType<typeof barPos>) => x === y || (!!x && !!y && x.bar === y.bar && x.beat === y.beat && x.toPhrase === y.toPhrase);
      setBars((cur) => (same(cur[0], nb[0]) && same(cur[1], nb[1]) ? cur : nb));
    }, 150);
    return () => clearInterval(t);
  }, [on]);
  const counter = (d: number) => {
    const b = bars[d];
    return (
      <div className={`phrase deck-${d}`} title="Bar.beat from the beat grid, and progress through the current 4-bar phrase">
        <b>{DECK_NAMES[d]}</b>
        {b ? <>{b.bar}.{b.beat}<span className="dots">{Array.from({ length: 16 }, (_, i) => <i key={i} className={i < 16 - b.toPhrase + 1 ? "on" : ""} />)}</span></> : <span className="dim">-</span>}
      </div>
    );
  };
  return (
    <div className={`coach ${on ? "" : "off"}`}>
      <button className={`coach-toggle ${on ? "on" : ""}`} onClick={toggle} title="Coach mode: live tips for learning to mix">🎓 Coach</button>
      <button className="coach-toggle" onClick={() => useApp.setState({ keyWheel: true })} title="Key wheel: which keys mix with what's on the decks">◐ Keys</button>
      {on && (
        <>
          {counter(0)}
          <div className={`coach-tip ${tips[0]?.tone ?? ""}`}>{tips[0]?.text ?? ""}{tips[1] && <span className="coach-more"> · {tips[1].text}</span>}</div>
          {counter(1)}
        </>
      )}
    </div>
  );
}

// ---------------- browser ----------------

function Browser() {
  const [q, setQ] = useState("");
  const [songs, setSongs] = useState<Song[]>([]);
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
      {tab === "queue" ? (
        <div className="browser-list browser-queue"><QueueList compact /></div>
      ) : (
        <div className="browser-list scroll">
          <TrackTable songs={songs} />
        </div>
      )}
    </div>
  );
}
