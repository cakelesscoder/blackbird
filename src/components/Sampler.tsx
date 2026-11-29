import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { useShallow } from "zustand/react/shallow";
import { open } from "@tauri-apps/plugin-dialog";
import { BANK_PADS, cmd, PAD_BANKS, PadMode, PadSnap } from "../lib/api";
import { useApp, useEngine } from "../lib/store";
import { Fader } from "./Fader";

const DECKS = ["A", "B"];

// ---------------- bank on screen (shared by both decks' pad sections) ----------------

let bank = Math.min(PAD_BANKS - 1, Math.max(0, Number(localStorage.getItem("deckify-pad-bank") ?? 0) || 0));
const bankSubs = new Set<() => void>();
let bankSent = false;
function setBank(b: number) {
  bank = b;
  localStorage.setItem("deckify-pad-bank", String(b));
  cmd.padBank(b);
  bankSubs.forEach((f) => f());
}
// Quantise choice, remembered here (the engine starts with it off).
const savedQuant = Number(localStorage.getItem("deckify-pad-quant") ?? 0) || 0;
function setQuant(q: number) {
  localStorage.setItem("deckify-pad-quant", String(q));
  cmd.padQuant(q);
}
function useBank(): number {
  if (!bankSent) {
    bankSent = true;
    cmd.padBank(bank);
    cmd.padQuant(savedQuant);
  }
  return useSyncExternalStore((f) => { bankSubs.add(f); return () => bankSubs.delete(f); }, () => bank);
}

// ---------------- pads ----------------

/** Pads flattened to primitives (progress in 2% steps), so unchanged pads don't re-render. */
const FIELDS = 12;
const flatPads = (pads: PadSnap[] | undefined) =>
  (pads ?? []).flatMap((p) => [p.loaded, p.name, p.playing, p.pending, p.looped, p.beats, p.gain, p.mode, p.trimmed, p.start, p.end, Math.round(p.progress * 50) / 50]);
const unflat = (f: unknown[]): PadSnap[] =>
  Array.from({ length: f.length / FIELDS }, (_, i) => {
    const [loaded, name, playing, pending, looped, beats, gain, mode, trimmed, start, end, progress] = f.slice(i * FIELDS, (i + 1) * FIELDS);
    return { loaded, name, playing, pending, looped, beats, gain, mode, trimmed, start, end, progress } as PadSnap;
  });

const MODE_ICON: Record<PadMode, string> = { oneshot: "▸", hold: "✋", toggle: "⏯" };
const MODE_TIP: Record<PadMode, string> = {
  oneshot: "plays through once (press again to restart)",
  hold: "plays while you hold it",
  toggle: "press to start, press again to stop",
};
const QUANT: [number, string, string][] = [
  [0, "Off", "Pads start the moment you press them"],
  [1, "Beat", "Pads start on the next beat of the music"],
  [4, "Bar", "Pads start on the next bar of the music"],
];

/** The sampler: four banks of eight pads, quantised to the music, with an editor per pad. */
export function SamplerPads({ deck }: { deck: number }) {
  const flat = useEngine(useShallow((s) => flatPads(s.snap?.pads)));
  const pads = useMemo(() => unflat(flat), [flat]);
  const quant = useEngine((s) => s.snap?.pad_quant ?? 0);
  const b = useBank();
  const [edit, setEdit] = useState<{ pad: number; x: number; y: number } | null>(null);
  const held = useRef<number | null>(null);
  const base = b * BANK_PADS;
  const openEditor = (pad: number, el: Element) => {
    const r = el.getBoundingClientRect();
    setEdit({ pad, x: r.left, y: r.bottom + 6 });
  };
  const release = () => {
    if (held.current != null) cmd.padRelease(held.current);
    held.current = null;
  };
  useEffect(() => {
    window.addEventListener("pointerup", release);
    window.addEventListener("blur", release);
    return () => { window.removeEventListener("pointerup", release); window.removeEventListener("blur", release); };
  }, []);

  return (
    <div className="sampler">
      <div className="sampler-bar">
        <div className="seg mini sampler-banks" title="Pad banks (a controller's sampler pads play the bank shown)">
          {Array.from({ length: PAD_BANKS }, (_, k) => {
            const live = pads.slice(k * BANK_PADS, (k + 1) * BANK_PADS).some((p) => p.playing || p.pending);
            const used = pads.slice(k * BANK_PADS, (k + 1) * BANK_PADS).some((p) => p.loaded);
            return (
              <button key={k} className={`${b === k ? "on" : ""} ${live ? "live" : ""} ${used ? "" : "unused"}`} onClick={() => setBank(k)}>{k + 1}</button>
            );
          })}
        </div>
        <div className="seg mini" title="Quantise: line pad starts up with the music">
          {QUANT.map(([q, l, t]) => <button key={q} className={quant === q ? "on" : ""} title={t} onClick={() => setQuant(q)}>{l}</button>)}
        </div>
        <button className="sampler-stop" onClick={() => cmd.padsStop()} title="Stop all pads">■</button>
      </div>
      <div className="padgrid">
        {pads.slice(base, base + BANK_PADS).map((p, k) => {
          const i = base + k;
          return (
            <button key={i} data-drop={`pad-${i}`}
              className={`pad spad ${p.loaded ? "set" : ""} ${p.playing ? "on" : ""} ${p.pending ? "wait" : ""} ${p.looped ? "loop" : ""}`}
              onPointerDown={(e) => {
                if (e.button !== 0) return;
                if (!p.loaded) { openEditor(i, e.currentTarget); return; }
                held.current = i;
                cmd.padTrigger(i);
              }}
              onContextMenu={(e) => { e.preventDefault(); openEditor(i, e.currentTarget); }}
              title={p.loaded
                ? `${p.name}: ${p.looped ? `beat-locked loop (${p.beats} beats), ` : ""}${MODE_TIP[p.mode]}. Right-click to edit`
                : "Empty: click to load a sound, capture a loop from a deck, or drag a track here"}>
              <span className="spad-name">{p.loaded ? p.name : "+"}</span>
              {p.loaded && <span className="spad-tag">{p.looped ? `⟲${p.beats}` : ""}{p.mode !== "oneshot" || !p.looped ? ` ${MODE_ICON[p.mode]}` : ""}</span>}
              {p.loaded && (
                <span className="spad-more" title="Edit pad" onPointerDown={(e) => { e.stopPropagation(); openEditor(i, e.currentTarget.parentElement!); }}>⋯</span>
              )}
              {p.playing && <i className="spad-prog" style={{ width: `${p.progress * 100}%` }} />}
            </button>
          );
        })}
      </div>
      {edit && <PadEditor pad={edit.pad} deck={deck} at={edit} info={pads[edit.pad]} onClose={() => setEdit(null)} />}
    </div>
  );
}

// ---------------- pad editor ----------------

function PadEditor({ pad, deck, at, info, onClose }: { pad: number; deck: number; at: { x: number; y: number }; info?: PadSnap; onClose: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const toast = useApp.getState().toast;
  const [name, setName] = useState(info?.name ?? "");
  useEffect(() => setName(info?.name ?? ""), [info?.name]);
  useEffect(() => {
    const away = (e: PointerEvent) => { if (ref.current && !ref.current.contains(e.target as Node)) onClose(); };
    const esc = (e: KeyboardEvent) => { if (e.key === "Escape") onClose(); };
    // Next tick, so the click that opened it doesn't close it.
    const t = setTimeout(() => window.addEventListener("pointerdown", away), 0);
    window.addEventListener("keydown", esc);
    return () => { clearTimeout(t); window.removeEventListener("pointerdown", away); window.removeEventListener("keydown", esc); };
  }, [onClose]);
  const capture = async (beats?: number) => {
    try { toast(`Pad ${(pad % BANK_PADS) + 1}: ${await cmd.padCapture(deck, pad, beats)}`); } catch (e) { toast(String(e)); }
  };
  const loadFile = async () => {
    const f = await open({ multiple: false, directory: false, title: "Load a sound onto the pad", filters: [{ name: "Audio", extensions: ["wav", "mp3", "flac", "ogg", "opus", "m4a", "aac", "aif", "aiff"] }] });
    if (typeof f === "string") cmd.padLoadFile(pad, f);
  };
  const loaded = !!info?.loaded;
  const w = 320;
  const left = Math.max(8, Math.min(at.x, window.innerWidth - w - 8));
  const top = Math.min(at.y, window.innerHeight - 420);
  return (
    <div className="pad-editor" ref={ref} style={{ left, top: Math.max(8, top), width: w }}>
      <div className="pe-head">
        <span>Pad {(pad % BANK_PADS) + 1} · bank {Math.floor(pad / BANK_PADS) + 1}</span>
        <button className="pe-x" onClick={onClose} aria-label="Close">✕</button>
      </div>
      {loaded && info && (
        <>
          <input className="pe-name" value={name} onChange={(e) => setName(e.target.value)} maxLength={40}
            onBlur={() => name.trim() && name !== info.name && cmd.padEdit(pad, { name })}
            onKeyDown={(e) => { if (e.key === "Enter") (e.target as HTMLInputElement).blur(); }} />
          <div className="pe-row">
            <span className="dim small">Play</span>
            <div className="seg mini">
              {(["oneshot", "hold", "toggle"] as PadMode[]).map((m) => (
                <button key={m} className={info.mode === m || (info.looped && m === "toggle" && info.mode === "oneshot") ? "on" : ""} title={MODE_TIP[m]}
                  onClick={() => cmd.padEdit(pad, { mode: m })}>{MODE_ICON[m]} {m === "oneshot" ? (info.looped ? "Toggle" : "One-shot") : m === "hold" ? "Hold" : "Toggle"}</button>
              )).filter((_, k) => !(info.looped && k === 0))}
            </div>
          </div>
          <div className="pe-row">
            <span className="dim small">Volume</span>
            <Fader length={180} value={info.gain} max={1.5} onChange={(v) => cmd.padEdit(pad, { gain: v })} onReset={() => cmd.padEdit(pad, { gain: 0.8 })} title="Pad volume (double-click to reset)" />
          </div>
          {!info.looped && <Trim pad={pad} name={info.name} start={info.start} end={info.end} />}
          {info.looped && <div className="dim small">Beat-locked loop of {info.beats} beats: it plays in time with the master deck.</div>}
        </>
      )}
      <div className="pe-sec">{loaded ? "Replace with" : "Load"}</div>
      <div className="pe-btns">
        <button className="btn small" onClick={loadFile}>Audio file…</button>
        <button className="btn small" onClick={() => capture()} title={`Deck ${DECKS[deck]}'s active loop, or its last 4 beats`}>Loop from {DECKS[deck]}</button>
        <button className="btn small" onClick={() => capture(8)} title={`The last 8 beats of deck ${DECKS[deck]}`}>8 beats</button>
        <button className="btn small" onClick={() => capture(16)} title={`The last 16 beats of deck ${DECKS[deck]}`}>16 beats</button>
      </div>
      <div className="dim small">Or drag a track from the library onto a pad.</div>
      <div className="pe-foot">
        {loaded && <button className="text-btn danger" onClick={() => { cmd.padClear(pad); onClose(); }}>Clear pad</button>}
        <button className="text-btn" onClick={() => { cmd.padsReset(); onClose(); }} title="Put the built-in sounds back on bank 1">Built-in sounds → bank 1</button>
      </div>
    </div>
  );
}

/** The sample's waveform with start / end handles: drag them to trim what the pad plays. */
function Trim({ pad, name, start, end }: { pad: number; name: string; start: number; end: number }) {
  const ref = useRef<HTMLCanvasElement>(null);
  const [peaks, setPeaks] = useState<number[]>([]);
  const [range, setRange] = useState<[number, number] | null>(null);
  useEffect(() => { cmd.padPeaks(pad, 300).then(setPeaks); }, [pad, name]);
  // While dragging, the local range; otherwise what the engine has.
  useEffect(() => setRange(null), [start, end]);
  const r = range ?? [start, end];
  useEffect(() => {
    const c = ref.current;
    if (!c) return;
    const dpr = window.devicePixelRatio || 1;
    const W = Math.floor(c.clientWidth * dpr), H = Math.floor(c.clientHeight * dpr);
    c.width = W; c.height = H;
    const ctx = c.getContext("2d")!;
    ctx.clearRect(0, 0, W, H);
    const css = getComputedStyle(c);
    const on = css.getPropertyValue("--accent").trim() || "#8b7cff";
    const off = css.getPropertyValue("--text-faint").trim() || "#666";
    const n = peaks.length || 1;
    for (let x = 0; x < W; x++) {
      const k = Math.floor((x / W) * n);
      const h = ((peaks[k] ?? 0) / 255) * H * 0.92;
      const f = x / W;
      ctx.fillStyle = f >= r[0] && f <= r[1] ? on : off;
      ctx.globalAlpha = f >= r[0] && f <= r[1] ? 1 : 0.35;
      ctx.fillRect(x, (H - h) / 2, 1, Math.max(1, h));
    }
    ctx.globalAlpha = 1;
    ctx.fillStyle = css.getPropertyValue("--text").trim() || "#fff";
    for (const f of r) ctx.fillRect(Math.round(f * W) - dpr, 0, 2 * dpr, H);
  }, [peaks, r[0], r[1]]);
  const drag = (e: React.PointerEvent) => {
    const c = ref.current!;
    const box = c.getBoundingClientRect();
    const at = (x: number) => Math.max(0, Math.min(1, (x - box.left) / box.width));
    const f0 = at(e.clientX);
    const which = Math.abs(f0 - r[0]) <= Math.abs(f0 - r[1]) ? 0 : 1;
    c.setPointerCapture(e.pointerId);
    let cur: [number, number] = [r[0], r[1]];
    const move = (ev: PointerEvent) => {
      const f = at(ev.clientX);
      cur = which === 0 ? [Math.min(f, cur[1] - 0.01), cur[1]] : [cur[0], Math.max(f, cur[0] + 0.01)];
      setRange(cur);
    };
    move(e.nativeEvent);
    const up = () => {
      c.removeEventListener("pointermove", move);
      c.removeEventListener("pointerup", up);
      cmd.padEdit(pad, { start: cur[0], end: cur[1] });
    };
    c.addEventListener("pointermove", move);
    c.addEventListener("pointerup", up);
  };
  const reset = () => { setRange([0, 1]); cmd.padEdit(pad, { start: 0, end: 1 }); };
  return (
    <div className="pe-trim">
      <div className="pe-row"><span className="dim small">Trim</span>
        <span className="pe-trim-btns">
          <button className="btn small" onPointerDown={() => cmd.padTrigger(pad)} onPointerUp={() => cmd.padRelease(pad)} title="Play the pad">▶ Play</button>
          <button className="text-btn" onClick={reset} disabled={r[0] === 0 && r[1] === 1}>Reset</button>
        </span>
      </div>
      <canvas ref={ref} className="pe-wave" onPointerDown={drag} title="Drag the start or end line to trim what the pad plays" />
    </div>
  );
}
