import { memo } from "react";

/**
 * A div-based fader. Native vertical range inputs render badly in WebKitGTK,
 * so all faders/sliders that matter are drawn by hand.
 */
export const Fader = memo(function Fader({
  value, onChange, min = 0, max = 1, vertical, length = 120, color, center, onReset, title, wheelStep, className = "", jump = false, marker,
}: {
  value: number;
  onChange: (v: number) => void;
  min?: number;
  max?: number;
  vertical?: boolean;
  /** CSS length along the travel axis (px number or any CSS size). */
  length?: number | string;
  color?: string;
  /** Fill from the middle (bipolar controls like tempo, EQ, crossfader). */
  center?: boolean;
  onReset?: () => void;
  title?: string;
  wheelStep?: number;
  className?: string;
  /** Click on the track jumps the value there (default: relative drag only). */
  jump?: boolean;
  /** Optional ghost marker (e.g. where a glide is heading). */
  marker?: number;
}) {
  const t = Math.max(0, Math.min(1, (value - min) / (max - min)));
  const fromPointer = (el: HTMLElement, x: number, y: number) => {
    const r = el.getBoundingClientRect();
    const f = vertical ? 1 - (y - r.top) / r.height : (x - r.left) / r.width;
    return min + Math.max(0, Math.min(1, f)) * (max - min);
  };
  // Relative drag: the value moves from wherever you grab it (no jump on click).
  // Hold Shift for 5x finer control.
  const onDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const el = e.currentTarget;
    try { el.setPointerCapture(e.pointerId); } catch { /* synthetic pointers */ }
    const r = el.getBoundingClientRect();
    const span = vertical ? r.height : r.width;
    if (jump) onChange(fromPointer(el, e.clientX, e.clientY));
    let base = jump ? fromPointer(el, e.clientX, e.clientY) : value;
    let anchor = vertical ? e.clientY : e.clientX;
    let fine = e.shiftKey;
    const mv = (ev: PointerEvent) => {
      const p = vertical ? ev.clientY : ev.clientX;
      if (ev.shiftKey !== fine) {
        // re-anchor when switching precision so the thumb doesn't leap
        base = base + ((vertical ? anchor - p : p - anchor) / span) * (max - min) * (fine ? 0.2 : 1);
        anchor = p;
        fine = ev.shiftKey;
      }
      const d = ((vertical ? anchor - p : p - anchor) / span) * (max - min) * (fine ? 0.2 : 1);
      onChange(Math.max(min, Math.min(max, base + d)));
    };
    const up = () => {
      el.removeEventListener("pointermove", mv);
      el.removeEventListener("pointerup", up);
      el.removeEventListener("pointercancel", up);
    };
    el.addEventListener("pointermove", mv);
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
  };
  const lo = center ? Math.min(t, 0.5) : 0;
  const hi = center ? Math.max(t, 0.5) : t;
  const fill = vertical
    ? { bottom: `${lo * 100}%`, height: `${(hi - lo) * 100}%` }
    : { left: `${lo * 100}%`, width: `${(hi - lo) * 100}%` };
  const size = typeof length === "number" ? `${length}px` : length;
  return (
    <div
      className={`fader ${vertical ? "v" : "h"} ${className}`}
      style={{ [vertical ? "height" : "width"]: size, ["--fc" as string]: color }}
      title={title}
      onPointerDown={onDown}
      onDoubleClick={onReset}
      onWheel={(e) => {
        const step = wheelStep ?? (max - min) / 40;
        onChange(Math.max(min, Math.min(max, value - Math.sign(e.deltaY) * step)));
      }}
    >
      <div className="fader-track">
        <div className="fader-fill" style={fill} />
      </div>
      {center && <div className="fader-centre" />}
      {marker != null && Math.abs(marker - value) > (max - min) * 0.004 && (
        <div className="fader-marker" style={vertical ? { bottom: `${Math.max(0, Math.min(1, (marker - min) / (max - min))) * 100}%` } : { left: `${Math.max(0, Math.min(1, (marker - min) / (max - min))) * 100}%` }} />
      )}
      <div className="fader-thumb" style={vertical ? { bottom: `${t * 100}%` } : { left: `${t * 100}%` }} />
    </div>
  );
});
