import { useEffect } from "react";
import { useApp, useEngine } from "../lib/store";
import { camelotColor, camelotNum, fromCamelot, keyName, shiftedKey } from "../lib/music";

/** The Camelot wheel: what each deck is in, and what mixes with it. */
export function KeyWheel() {
  const open = useApp((s) => s.keyWheel);
  // Closed: no engine subscription at all.
  return open ? <Wheel /> : null;
}

function Wheel() {
  // The keys heard on each deck, as a string so the wheel only redraws when one changes.
  const heard = useEngine((s) => (s.snap?.decks ?? [])
    .map((d, i) => {
      if (!d.loaded || !d.key) return "";
      const k = shiftedKey(d.key, d.keylock ? 1 : d.rate).key;
      return `${i}:${k.tonic}:${k.minor ? 1 : 0}`;
    })
    .filter(Boolean).join(","));
  useEffect(() => {
    const f = (e: KeyboardEvent) => e.key === "Escape" && useApp.setState({ keyWheel: false });
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, []);
  const playing = (heard ? heard.split(",") : []).map((x) => {
    const [deck, tonic, minor] = x.split(":").map(Number);
    return { deck, key: { tonic, minor: minor === 1 } };
  });
  const marks = (n: number, minor: boolean) => playing.filter((p) => camelotNum(p.key) === n && p.key.minor === minor).map((p) => "AB"[p.deck]);
  const isCompat = (n: number, minor: boolean) =>
    playing.some((p) => {
      const pn = camelotNum(p.key);
      const step = Math.min((n - pn + 12) % 12, (pn - n + 12) % 12);
      return (p.key.minor === minor && step <= 1) || (pn === n && p.key.minor !== minor);
    });
  const C = 200;
  const ring = (r0: number, r1: number, minor: boolean) =>
    Array.from({ length: 12 }, (_, i) => {
      const n = i + 1;
      // 12 o'clock is 12; numbers go clockwise.
      const a0 = ((n - 1) / 12) * 2 * Math.PI - Math.PI / 12 - Math.PI / 2 + (2 * Math.PI) / 12;
      const a1 = a0 + (2 * Math.PI) / 12;
      const p = (r: number, a: number) => `${C + r * Math.cos(a)},${C + r * Math.sin(a)}`;
      const path = `M${p(r0, a0)} A${r0},${r0} 0 0 1 ${p(r0, a1)} L${p(r1, a1)} A${r1},${r1} 0 0 0 ${p(r1, a0)} Z`;
      const mid = (a0 + a1) / 2, rm = (r0 + r1) / 2;
      const here = marks(n, minor);
      const compat = playing.length > 0 && isCompat(n, minor);
      const dim = playing.length > 0 && !compat;
      return (
        <g key={`${n}${minor}`} opacity={dim ? 0.32 : 1}>
          <path d={path} fill={camelotColor(n, minor, here.length ? 1 : 0.85)} stroke={here.length ? undefined : "rgba(0,0,0,.35)"} style={here.length ? { stroke: "var(--text)" } : undefined} strokeWidth={here.length ? 3 : 1} />
          <text x={C + rm * Math.cos(mid)} y={C + rm * Math.sin(mid) - 5} textAnchor="middle" className="kw-code">{n}{minor ? "A" : "B"}</text>
          <text x={C + rm * Math.cos(mid)} y={C + rm * Math.sin(mid) + 10} textAnchor="middle" className="kw-name">{keyName(fromCamelot(n, minor))}</text>
          {here.length > 0 && <text x={C + rm * Math.cos(mid)} y={C + rm * Math.sin(mid) + 24} textAnchor="middle" className="kw-deck">{here.join("+")}</text>}
        </g>
      );
    });
  return (
    <div className="modal-scrim" onClick={() => useApp.setState({ keyWheel: false })}>
      <div className="modal panel keywheel" onClick={(e) => e.stopPropagation()}>
        <h2>Key wheel</h2>
        <svg viewBox="0 0 400 400" className="kw-svg">
          {ring(190, 128, false)}
          {ring(126, 64, true)}
          <circle cx={C} cy={C} r={60} fill="var(--panel-solid)" />
          <text x={C} y={C - 4} textAnchor="middle" className="kw-centre">Camelot</text>
          <text x={C} y={C + 14} textAnchor="middle" className="kw-centre dim">outer B = major</text>
          <text x={C} y={C + 28} textAnchor="middle" className="kw-centre dim">inner A = minor</text>
        </svg>
        <div className="kw-help">
          <p><b>Mixes cleanly:</b> the same code, one step either way around the wheel (8A → 7A or 9A), or straight in/out between the rings (8A ↔ 8B).</p>
          <p><b>For energy:</b> +1 around the wheel lifts the mood, −1 relaxes it. Two steps (+2, an "energy boost") can work in a drop. Anything further usually clashes.</p>
          <p className="dim">{playing.length ? `Highlighted: ${playing.map((p) => `deck ${"AB"[p.deck]} in ${keyName(p.key)}`).join(", ")} and the keys that mix with ${playing.length > 1 ? "them" : "it"}. Tempo changes without key lock shift the key, and that's accounted for.` : "Load tracks on the decks to see their keys and matches here."}</p>
        </div>
      </div>
    </div>
  );
}
