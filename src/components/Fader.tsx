/**
 * A div-based fader. Native vertical range inputs render badly in WebKitGTK,
 * so all faders/sliders that matter are drawn by hand.
 */
export function Fader({
  value, onChange, min = 0, max = 1, vertical, length = 120, color, center, onReset, title, wheelStep, className = "",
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
}) {
  const t = Math.max(0, Math.min(1, (value - min) / (max - min)));
  const fromPointer = (el: HTMLElement, x: number, y: number) => {
    const r = el.getBoundingClientRect();
    const f = vertical ? 1 - (y - r.top) / r.height : (x - r.left) / r.width;
    return min + Math.max(0, Math.min(1, f)) * (max - min);
  };
  const onDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const el = e.currentTarget;
    el.setPointerCapture(e.pointerId);
    onChange(fromPointer(el, e.clientX, e.clientY));
    const mv = (ev: PointerEvent) => onChange(fromPointer(el, ev.clientX, ev.clientY));
    const up = () => {
      el.removeEventListener("pointermove", mv);
      el.removeEventListener("pointerup", up);
    };
    el.addEventListener("pointermove", mv);
    el.addEventListener("pointerup", up);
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
      <div className="fader-thumb" style={vertical ? { bottom: `${t * 100}%` } : { left: `${t * 100}%` }} />
    </div>
  );
}
