import { memo, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Album, cmd, playShuffled, Song } from "../lib/api";
import { useApp } from "../lib/store";
import { clamp, coverUrl } from "../lib/util";
import { getAlbum } from "../lib/source";
import { ArtistLink } from "./Links";
import { IClose, IPlay, IShuffle } from "./Icons";
import { albumMenu } from "../views/Library";

/**
 * An iPod-style shelf of albums: the one in the middle faces you in full resolution, its
 * neighbours swing away, and the rest stand on edge as spines (title and artist down the side,
 * coloured from their art). Scroll, drag, arrow keys or click a spine to move along it.
 */

/** Albums kept in the page on each side of the middle one (the rest are off-screen). */
const WINDOW = 26;
/** How far the near neighbours turn away (degrees); spines turn the full 90. */
const NEAR_TURN = 62;

// Spine colours (average of a tiny thumbnail), shared across mounts. Fetched a few at a time,
// newest first, skipping albums that have already scrolled out of the window, so flinging
// across a big library doesn't leave a backlog behind the albums you stopped on.
const spineColors = new Map<string, string | null>();
const waiting = new Map<string, Array<() => void>>();
const queue: string[] = [];
let wanted = new Set<string>();
let active = 0;

function pump() {
  while (active < 4 && queue.length) {
    const art = queue.pop()!;
    if (!wanted.has(art)) { waiting.delete(art); continue; }
    active++;
    const img = new Image();
    img.crossOrigin = "anonymous";
    const finish = (c: string | null) => {
      active--;
      spineColors.set(art, c);
      waiting.get(art)?.forEach((f) => f());
      waiting.delete(art);
      pump();
    };
    img.onload = () => {
      try {
        const c = document.createElement("canvas");
        c.width = c.height = 12;
        const ctx = c.getContext("2d", { willReadFrequently: true })!;
        ctx.drawImage(img, 0, 0, 12, 12);
        const d = ctx.getImageData(0, 0, 12, 12).data;
        let r = 0, g = 0, b = 0;
        for (let i = 0; i < d.length; i += 4) { r += d[i]; g += d[i + 1]; b += d[i + 2]; }
        const n = d.length / 4;
        finish(`${Math.round(r / n)},${Math.round(g / n)},${Math.round(b / n)}`);
      } catch {
        finish(null);
      }
    };
    img.onerror = () => finish(null);
    img.src = coverUrl(art, 32) ?? "";
  }
}

function spineColor(art: string, done: () => void): string | null | undefined {
  if (spineColors.has(art)) return spineColors.get(art);
  const w = waiting.get(art);
  if (w) { if (!w.includes(done)) w.push(done); return undefined; }
  waiting.set(art, [done]);
  queue.push(art);
  queueMicrotask(pump);
  return undefined;
}

const isLight = (rgb: string) => {
  const [r, g, b] = rgb.split(",").map(Number);
  return 0.299 * r + 0.587 * g + 0.114 * b > 150;
};

interface Props {
  albums: Album[];
  /** Cover size in px. */
  size: number;
  /** Ask for the next page of albums (called near the end of the list). */
  more?: () => void;
  onClose: () => void;
  /** Change when the order changes, to go back to the start. */
  resetKey?: string;
}

export function CoverFlow({ albums, size, more, onClose, resetKey }: Props) {
  const go = useApp((s) => s.go);
  const stage = useRef<HTMLDivElement>(null);
  const items = useRef(new Map<number, HTMLDivElement>());
  const pos = useRef(0); // animated position (fractional index)
  const target = useRef(0);
  const raf = useRef(0);
  const [center, setCenter] = useState(0); // rounded position: which albums are in the page
  const [, setPainted] = useState(0); // bumped when spine colours arrive
  const n = albums.length;
  const spine = Math.round(size * 0.13);

  useEffect(() => { pos.current = target.current = 0; setCenter(0); }, [resetKey]);

  const layout = () => {
    const S = size, T = spine;
    const near = S * 0.62; // where the first neighbour sits
    const step = T + 3; // spine-to-spine on the shelf
    for (const [i, el] of items.current) {
      const d = i - pos.current;
      const a = Math.abs(d), s = Math.sign(d);
      const x = a <= 1 ? d * near : s * (near + (a - 1) * step);
      const turn = s * (Math.min(a, 1) * NEAR_TURN + clamp(a - 1, 0, 1) * (90 - NEAR_TURN));
      // Pull the middle one forward; push spines back so they don't stand in front of it.
      const z = a <= 1 ? S * 0.12 - a * S * 0.62 : -S * 0.5;
      el.style.transform = `translate3d(${x}px,0,${z}px) rotateY(${turn}deg)`;
      el.style.zIndex = String(1000 - Math.round(a * 10));
      el.classList.toggle("front", a < 0.5);
    }
  };

  const tick = () => {
    const diff = target.current - pos.current;
    pos.current = Math.abs(diff) < 0.002 ? target.current : pos.current + diff * 0.16;
    const c = Math.round(pos.current);
    setCenter((old) => (old === c ? old : c));
    layout();
    raf.current = pos.current === target.current ? 0 : requestAnimationFrame(tick);
  };
  const kick = () => { if (!raf.current) raf.current = requestAnimationFrame(tick); };
  const moveTo = (i: number) => {
    target.current = clamp(Math.round(i), 0, Math.max(0, n - 1));
    if (target.current > n - WINDOW - 10) more?.();
    kick();
  };
  useEffect(() => () => cancelAnimationFrame(raf.current), []);
  // New items (scrolled into the window, new size) need placing before they paint.
  useLayoutEffect(layout);

  // Wheel: either direction moves along the shelf; trackpads add up small deltas.
  const wheelAcc = useRef(0);
  useEffect(() => {
    const el = stage.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const delta = Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY;
      wheelAcc.current += e.deltaMode === 1 ? delta * 30 : delta;
      const steps = Math.trunc(wheelAcc.current / 45);
      if (steps) { wheelAcc.current -= steps * 45; moveTo(target.current + steps); }
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  });

  // Drag: the shelf follows the pointer, then coasts to the nearest album.
  const drag = useRef<{ x: number; from: number; moved: boolean; t: number; v: number } | null>(null);
  const onPointerDown = (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    drag.current = { x: e.clientX, from: pos.current, moved: false, t: performance.now(), v: 0 };
  };
  const onPointerMove = (e: React.PointerEvent) => {
    const g = drag.current;
    if (!g) return;
    const dx = e.clientX - g.x;
    if (!g.moved && Math.abs(dx) < 5) return;
    if (!g.moved) { g.moved = true; stage.current?.setPointerCapture(e.pointerId); }
    const p = clamp(g.from - dx / (spine * 2.2), 0, n - 1);
    const now = performance.now();
    g.v = (p - pos.current) / Math.max(1, now - g.t);
    g.t = now;
    pos.current = target.current = p;
    cancelAnimationFrame(raf.current); raf.current = 0;
    setCenter(Math.round(p));
    layout();
  };
  const dragged = useRef(false); // the click that ends a drag isn't a click on an album
  const onPointerUp = () => {
    const g = drag.current;
    drag.current = null;
    dragged.current = !!g?.moved;
    if (g?.moved) moveTo(pos.current + g.v * 220);
  };

  const open = (a: Album) => go({ name: "album", id: a.id });
  const play = async (a: Album, shuffle = false) => {
    const al = await getAlbum(a.id);
    const songs = (al.song ?? []) as Song[];
    if (shuffle) await playShuffled(songs);
    else cmd.playQueue(songs, 0);
  };
  const clickItem = (i: number) => {
    if (dragged.current) { dragged.current = false; return; }
    if (i === target.current) open(albums[i]);
    else moveTo(i);
  };
  const onKey = (e: React.KeyboardEvent) => {
    const k = e.key;
    if (k === "ArrowRight" || k === "ArrowLeft") moveTo(target.current + (k === "ArrowRight" ? 1 : -1) * (e.shiftKey ? 10 : 1));
    else if (k === "Home") moveTo(0);
    else if (k === "End") moveTo(n - 1);
    else if (k === "Enter" && albums[target.current]) open(albums[target.current]);
    else if (k === " " && albums[target.current]) play(albums[target.current]);
    else return;
    e.preventDefault();
  };

  const repaint = useRef(() => setPainted((v) => v + 1)).current;
  const lo = Math.max(0, center - WINDOW), hi = Math.min(n - 1, center + WINDOW);
  const shown: number[] = [];
  for (let i = lo; i <= hi; i++) shown.push(i);
  // Middle-out, so the albums nearest the centre get their colours first (the queue is LIFO).
  wanted = new Set(shown.map((i) => albums[i].coverArt).filter((x): x is string => !!x));
  const byDistance = [...shown].sort((x, y) => Math.abs(y - center) - Math.abs(x - center));
  const colors = new Map(byDistance.map((i) => [i, albums[i].coverArt ? spineColor(albums[i].coverArt!, repaint) : null]));
  const cur = albums[clamp(center, 0, Math.max(0, n - 1))];

  return (
    <section className="coverflow" style={{ "--cf-size": `${size}px`, "--cf-spine": `${spine}px` } as React.CSSProperties}>
      <button className="icon-btn cf-close" title="Hide the shelf (bring it back with the button next to the sort)" onClick={onClose}><IClose size={14} /></button>
      <div
        ref={stage}
        className="cf-stage"
        tabIndex={0}
        onKeyDown={onKey}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
      >
        <div className="cf-floor" />
        {shown.map((i) => {
          const a = albums[i];
          const rgb = colors.get(i);
          return (
            <CfItem
              key={a.id}
              a={a}
              rgb={rgb ?? null}
              art={Math.abs(i - center) <= 4}
              hires={size * (window.devicePixelRatio || 1) > 300}
              ref={(el) => { if (el) items.current.set(i, el); else items.current.delete(i); }}
              onClick={() => clickItem(i)}
              onContextMenu={(e) => { e.preventDefault(); albumMenu(e, a); }}
            />
          );
        })}
      </div>
      <div className="cf-info">
        {cur && (
          <>
            <div className="cf-title" title={cur.name} onClick={() => open(cur)}>{cur.name}</div>
            <div className="cf-sub dim"><ArtistLink id={cur.artistId} name={cur.artist} />{cur.year ? ` · ${cur.year}` : ""}{cur.songCount ? ` · ${cur.songCount} tracks` : ""}</div>
            <div className="cf-actions">
              <button className="cf-btn primary" onClick={() => play(cur)}><IPlay size={13} /> Play</button>
              <button className="cf-btn" onClick={() => play(cur, true)}><IShuffle size={13} /> Shuffle</button>
            </div>
          </>
        )}
      </div>
      {n > 1 && (
        <input type="range" className="slider cf-scrub" min={0} max={n - 1} value={center}
          onChange={(e) => moveTo(Number(e.target.value))}
          style={{ ["--p" as string]: `${(center / (n - 1)) * 100}%` }} />
      )}
    </section>
  );
}

interface ItemProps {
  a: Album;
  rgb: string | null;
  art: boolean;
  hires: boolean;
  ref: (el: HTMLDivElement | null) => void;
  onClick: () => void;
  onContextMenu: (e: React.MouseEvent) => void;
}

const CfItem = memo(function CfItem({ a, rgb, art, hires, ref, onClick, onContextMenu }: ItemProps) {
  // Once the big cover has loaded keep it, so scrolling back doesn't flash.
  const [seen, setSeen] = useState(art);
  useEffect(() => { if (art) setSeen(true); }, [art]);
  const bg = rgb ? `rgb(${rgb})` : undefined;
  const ink = rgb && isLight(rgb) ? "dark" : "";
  const spineText = (
    <>
      <span className="cf-spine-title">{a.name}</span>
      <span className="cf-spine-artist">{a.artist}</span>
    </>
  );
  return (
    <div className="cf-item" ref={ref} onClick={onClick} onContextMenu={onContextMenu}>
      {/* The grid's 300px thumbnail (usually cached) shows at once; the big one fades over it. */}
      <div className="cf-face" style={{ backgroundColor: bg, backgroundImage: seen && a.coverArt ? `url("${coverUrl(a.coverArt, 300)}")` : undefined }}>
        {seen && a.coverArt && <img src={coverUrl(a.coverArt, hires ? 800 : 400)} alt="" draggable={false} onLoad={(e) => e.currentTarget.classList.add("in")} />}
      </div>
      <div className={`cf-spine left ${ink}`} style={{ background: bg }}>{spineText}</div>
      <div className={`cf-spine right ${ink}`} style={{ background: bg }}>{spineText}</div>
    </div>
  );
});
