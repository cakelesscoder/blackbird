import { memo, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Album, cmd, playShuffled, Song } from "../lib/api";
import { useApp } from "../lib/store";
import { clamp, coverUrl } from "../lib/util";
import { getAlbum } from "../lib/source";
import { ArtistLink } from "./Links";
import { IClose, IPlay, IShuffle } from "./Icons";
import { albumMenu } from "../views/Library";

/**
 * The album shelf at the top of Albums: cover flow in the iPod classic / nano style. The album
 * in the middle faces you; the rest fan out on both sides at one fixed angle, evenly spaced, and
 * slide along as you move (only the album crossing the middle turns). Drag its bottom edge to
 * make it taller or shorter; the covers scale with it.
 */

/** Height the shelf squeezes down to as you scroll (px). */
const MIN_SHOWN = 110;

/** Angle of the fanned-out albums (degrees). */
const ANGLE = 76;

export function AlbumShelf({ onClose, ...props }: Props & { onClose: () => void }) {
  const [height, setHeight] = useState(() => Number(localStorage.getItem("deckify-albums-shelf-h")) || 300);
  useEffect(() => { localStorage.setItem("deckify-albums-shelf-h", String(height)); }, [height]);
  // Scrolling down squeezes the shelf up to a strip at the top (the grid moves up with it, not
  // under it); it opens out again as you scroll back to the top.
  const ref = useRef<HTMLElement>(null);
  const [scrolled, setScrolled] = useState(0);
  useEffect(() => {
    let el: HTMLElement | null = ref.current?.parentElement ?? null;
    while (el && !/(auto|scroll)/.test(getComputedStyle(el).overflowY)) el = el.parentElement;
    if (!el) return;
    const box = el;
    let frame = 0;
    const on = () => {
      if (frame) return;
      frame = requestAnimationFrame(() => { frame = 0; setScrolled(box.scrollTop); });
    };
    on();
    box.addEventListener("scroll", on, { passive: true });
    return () => { box.removeEventListener("scroll", on); cancelAnimationFrame(frame); };
  }, []);
  const shown = Math.round(Math.max(Math.min(MIN_SHOWN, height), height - scrolled));
  const onResize = (e: React.PointerEvent) => {
    e.preventDefault();
    const sy = e.clientY, start = height;
    const mv = (ev: PointerEvent) => setHeight(Math.round(clamp(start + ev.clientY - sy, 150, window.innerHeight * 0.75)));
    const up = () => {
      window.removeEventListener("pointermove", mv);
      window.removeEventListener("pointerup", up);
      document.body.classList.remove("resizing");
    };
    document.body.classList.add("resizing");
    window.addEventListener("pointermove", mv);
    window.addEventListener("pointerup", up);
  };
  return (
    <section ref={ref} className={`album-shelf ${shown < height ? "squeezed" : ""}`} style={{ height: shown, marginBottom: height - shown }}>
      <button className="icon-btn album-shelf-close" title="Hide the shelf (bring it back with the button next to the sort)" onClick={onClose}><IClose size={14} /></button>
      <CoverFlow {...props} />
      <div className="album-shelf-resize" title="Drag to resize" onPointerDown={onResize} />
    </section>
  );
}

interface Props {
  albums: Album[];
  /** Ask for the next page of albums (called near the end of the list). */
  more?: () => void;
  /** Change when the order changes, to go back to the start. */
  resetKey?: string;
}

function CoverFlow({ albums, more, resetKey }: Props) {
  const go = useApp((s) => s.go);
  const stage = useRef<HTMLDivElement>(null);
  const items = useRef(new Map<number, HTMLDivElement>());
  const pos = useRef(0); // animated position (fractional index)
  const target = useRef(0);
  const raf = useRef(0);
  const [center, setCenter] = useState(0); // rounded position: which albums are in the page
  const [box, setBox] = useState({ w: 0, h: 0 });
  const n = albums.length;

  // The cover size follows the stage: tall enough to leave room for the reflection, never so
  // wide that the fan has nowhere to go.
  const size = Math.round(clamp(Math.min(box.h * 0.72, box.w * 0.3), 48, 600));
  const near = size * 0.8; // centre of the first fanned album
  const step = size * 0.34; // album-to-album along the fan
  const zSide = -size * 0.45;
  const top = Math.max(0, (box.h - size) * 0.22);
  const perSide = clamp(Math.ceil((box.w / 2 - near) / (step * 0.75)) + 2, 3, 40);

  useLayoutEffect(() => {
    const el = stage.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setBox({ w: el.clientWidth, h: el.clientHeight }));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => { pos.current = target.current = 0; setCenter(0); }, [resetKey]);

  const layout = () => {
    for (const [i, el] of items.current) {
      const d = i - pos.current;
      const a = Math.abs(d), s = Math.sign(d);
      const t = Math.min(a, 1);
      const x = a <= 1 ? d * near : s * (near + (a - 1) * step);
      // The one crossing the middle turns a little ahead of its slide, so it opens flat quickly.
      const turn = -s * ANGLE * Math.min(1, t * 1.3);
      const z = size * 0.08 * (1 - t) + zSide * t;
      el.style.transform = `translate3d(${x}px,0,${z}px) rotateY(${turn}deg)`;
      el.style.zIndex = String(1000 - Math.round(a * 10));
      el.classList.toggle("front", a < 0.5);
    }
  };

  const tick = () => {
    const diff = target.current - pos.current;
    pos.current = Math.abs(diff) < 0.002 ? target.current : pos.current + diff * 0.17;
    const c = Math.round(pos.current);
    setCenter((old) => (old === c ? old : c));
    layout();
    raf.current = pos.current === target.current ? 0 : requestAnimationFrame(tick);
  };
  const kick = () => { if (!raf.current) raf.current = requestAnimationFrame(tick); };
  const moveTo = (i: number) => {
    target.current = clamp(Math.round(i), 0, Math.max(0, n - 1));
    if (target.current > n - perSide - 10) more?.();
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

  // Drag: the fan follows the pointer, then coasts to the nearest album.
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
    const p = clamp(g.from - dx / Math.max(12, step), 0, n - 1);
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

  const lo = Math.max(0, center - perSide), hi = Math.min(n - 1, center + perSide);
  const shown: number[] = [];
  for (let i = lo; i <= hi; i++) shown.push(i);
  const cur = albums[clamp(center, 0, Math.max(0, n - 1))];
  const hires = size * (window.devicePixelRatio || 1) > 300;

  return (
    <div className="coverflow" style={{ "--cf-size": `${size}px`, "--cf-top": `${top}px` } as React.CSSProperties}>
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
        {box.w > 0 && shown.map((i) => {
          const a = albums[i];
          return (
            <CfItem
              key={a.id}
              a={a}
              big={Math.abs(i - center) <= 1 && hires}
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
            <button className="icon-btn cf-play" title="Play" onClick={() => play(cur)}><IPlay size={14} /></button>
            <div className="cf-text">
              <div className="cf-title" title={cur.name} onClick={() => open(cur)}>{cur.name}</div>
              <div className="cf-sub dim"><ArtistLink id={cur.artistId} name={cur.artist} />{cur.year ? ` · ${cur.year}` : ""}</div>
            </div>
            <button className="icon-btn" title="Shuffle" onClick={() => play(cur, true)}><IShuffle size={14} /></button>
          </>
        )}
      </div>
      {n > 1 && (
        <input type="range" className="slider cf-scrub" min={0} max={n - 1} value={center}
          onChange={(e) => moveTo(Number(e.target.value))}
          style={{ ["--p" as string]: `${(center / (n - 1)) * 100}%` }} />
      )}
    </div>
  );
}

interface ItemProps {
  a: Album;
  big: boolean;
  ref: (el: HTMLDivElement | null) => void;
  onClick: () => void;
  onContextMenu: (e: React.MouseEvent) => void;
}

const CfItem = memo(function CfItem({ a, big, ref, onClick, onContextMenu }: ItemProps) {
  // Once the big cover has loaded keep it, so scrolling back doesn't flash.
  const [seen, setSeen] = useState(big);
  useEffect(() => { if (big) setSeen(true); }, [big]);
  return (
    <div className="cf-item" ref={ref} onClick={onClick} onContextMenu={onContextMenu}>
      {/* The grid's 300px thumbnail (usually cached) shows at once; the big one fades over it. */}
      <div className="cf-face" style={{ backgroundImage: a.coverArt ? `url("${coverUrl(a.coverArt, 300)}")` : undefined }}>
        {!a.coverArt && <div className="cf-noart">{a.name}</div>}
        {seen && a.coverArt && <img src={coverUrl(a.coverArt, 800)} alt="" draggable={false} onLoad={(e) => e.currentTarget.classList.add("in")} />}
      </div>
      <div className="cf-refl" style={{ backgroundImage: a.coverArt ? `url("${coverUrl(a.coverArt, 300)}")` : undefined }} />
    </div>
  );
});
