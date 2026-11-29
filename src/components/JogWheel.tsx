import { useEffect, useRef } from "react";
import { cmd } from "../lib/api";
import { livePos, useEngine } from "../lib/store";
import { coverUrl } from "../lib/util";

/** Seconds per revolution: a 33⅓ rpm record. */
const SECS_PER_TURN = 1.8;

/**
 * Grab-and-scratch helper shared by the jog wheel and the waveform: pointer
 * motion is summed and sent once per animation frame; the engine glides the
 * record between updates, so it moves smoothly instead of in steps. Letting
 * go while the hand is still moving throws the record: it keeps that speed and
 * eases back to the motor's (or coasts to a stop if the deck was paused).
 */
export function useScratch(deck: number) {
  const pending = useRef(0);
  const raf = useRef(0);
  // Recent hand movement: [time ms, record position in seconds], for the throw speed.
  const trail = useRef<[number, number][]>([]);
  const flush = () => {
    raf.current = 0;
    if (pending.current !== 0) {
      cmd.deckScratch(deck, "move", pending.current);
      pending.current = 0;
    }
  };
  return {
    start: () => {
      trail.current = [[performance.now(), 0]];
      cmd.deckScratch(deck, "start");
    },
    move: (secs: number, at = performance.now()) => {
      pending.current += secs;
      const t = trail.current;
      t.push([at, (t.length ? t[t.length - 1][1] : 0) + secs]);
      while (t.length > 2 && at - t[0][0] > 120) t.shift();
      if (!raf.current) raf.current = requestAnimationFrame(flush);
    },
    end: () => {
      if (raf.current) cancelAnimationFrame(raf.current);
      flush();
      // Speed over the last ~60 ms of movement (records per second of playback = 1 at normal
      // speed); a hand that stopped before letting go doesn't throw.
      const now = performance.now();
      const t = trail.current;
      let rate = 0;
      const last = t[t.length - 1];
      if (last && now - last[0] < 45) {
        const from = t.find((p) => last[0] - p[0] <= 60) ?? t[0];
        const dt = (last[0] - from[0]) / 1000;
        if (dt > 0.012) rate = (last[1] - from[1]) / dt;
      }
      trail.current = [];
      cmd.deckScratch(deck, "end", Math.max(-6, Math.min(6, rate)));
    },
  };
}

/** Pointer events between frames too (the browser merges them), for finer hand tracking. */
export function pointerSteps(ev: PointerEvent): PointerEvent[] {
  const c = typeof ev.getCoalescedEvents === "function" ? ev.getCoalescedEvents() : [];
  return c.length ? c : [ev];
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
      for (const p of pointerSteps(ev)) {
        const a = Math.atan2(p.clientY - cy, p.clientX - cx);
        let d = a - last;
        if (d > Math.PI) d -= Math.PI * 2;
        if (d < -Math.PI) d += Math.PI * 2;
        last = a;
        scratch.move((d / (Math.PI * 2)) * SECS_PER_TURN, p.timeStamp);
      }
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
      title="Grab and turn to scratch. Hold still to stop the record; let go and it spins back up. Flick and let go to throw it.">
      <div ref={platter} className="jog-platter">
        <div className="jog-grooves" />
        {cover ? <img className="jog-label" src={coverUrl(cover, 128)} alt="" draggable={false} /> : <div className="jog-label blank" />}
        <i className="jog-mark" />
      </div>
    </div>
  );
}
