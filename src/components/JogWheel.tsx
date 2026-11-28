import { useEffect, useRef } from "react";
import { cmd } from "../lib/api";
import { livePos, useEngine } from "../lib/store";
import { coverUrl } from "../lib/util";

/** Seconds per revolution: a 33⅓ rpm record. */
const SECS_PER_TURN = 1.8;

/**
 * Grab-and-scratch helper shared by the jog wheel and the waveform: pointer
 * motion is summed and sent once per animation frame; the engine smooths it
 * into continuous platter motion.
 */
export function useScratch(deck: number) {
  const pending = useRef(0);
  const raf = useRef(0);
  const flush = () => {
    raf.current = 0;
    if (pending.current !== 0) {
      cmd.deckScratch(deck, "move", pending.current);
      pending.current = 0;
    }
  };
  return {
    start: () => cmd.deckScratch(deck, "start"),
    move: (secs: number) => {
      pending.current += secs;
      if (!raf.current) raf.current = requestAnimationFrame(flush);
    },
    end: () => {
      if (raf.current) cancelAnimationFrame(raf.current);
      flush();
      cmd.deckScratch(deck, "end");
    },
  };
}

export function JogWheel({ deck, cover }: { deck: number; cover?: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const platter = useRef<HTMLDivElement>(null);
  const scratch = useScratch(deck);
  const loaded = useEngine((s) => s.snap?.decks[deck].loaded ?? false);
  const scratching = useEngine((s) => s.snap?.decks[deck].scratching ?? false);

  // Spin with the music.
  useEffect(() => {
    let raf = 0;
    let last = NaN;
    const f = () => {
      raf = requestAnimationFrame(f);
      const deg = ((livePos(deck) / SECS_PER_TURN) * 360) % 360;
      // Only touch the style when it moved (a stopped deck costs nothing; each change repaints).
      if (Math.abs(deg - last) < 0.25) return;
      last = deg;
      if (platter.current) platter.current.style.transform = `rotate(${deg.toFixed(1)}deg)`;
    };
    raf = requestAnimationFrame(f);
    return () => cancelAnimationFrame(raf);
  }, [deck]);

  const onDown = (e: React.PointerEvent) => {
    if (!loaded || e.button !== 0) return;
    e.preventDefault();
    const el = ref.current!;
    try { el.setPointerCapture(e.pointerId); } catch { /* synthetic pointers */ }
    const r = el.getBoundingClientRect();
    const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
    let last = Math.atan2(e.clientY - cy, e.clientX - cx);
    scratch.start();
    const mv = (ev: PointerEvent) => {
      const a = Math.atan2(ev.clientY - cy, ev.clientX - cx);
      let d = a - last;
      if (d > Math.PI) d -= Math.PI * 2;
      if (d < -Math.PI) d += Math.PI * 2;
      last = a;
      scratch.move((d / (Math.PI * 2)) * SECS_PER_TURN);
    };
    const up = () => {
      el.removeEventListener("pointermove", mv);
      el.removeEventListener("pointerup", up);
      el.removeEventListener("pointercancel", up);
      scratch.end();
    };
    el.addEventListener("pointermove", mv);
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
  };

  return (
    <div ref={ref} className={`jog deck-${deck} ${scratching ? "touch" : ""} ${loaded ? "" : "empty"}`} onPointerDown={onDown}
      title="Grab and turn to scratch. Hold still to stop the record; let go and it spins back up.">
      <div ref={platter} className="jog-platter">
        <div className="jog-grooves" />
        {cover ? <img className="jog-label" src={coverUrl(cover, 128)} alt="" draggable={false} /> : <div className="jog-label blank" />}
        <i className="jog-mark" />
      </div>
    </div>
  );
}
