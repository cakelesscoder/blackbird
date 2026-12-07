import { memo, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Album, cmd, playShuffled, Song, sub } from "../lib/api";
import { useApp } from "../lib/store";
import { clamp, coverUrl } from "../lib/util";
import { getAlbum, local } from "../lib/source";
import { ArtistLink } from "./Links";
import { IPlay, IShuffle } from "./Icons";
import { albumMenu } from "../views/Library";

/**
 * The album shelf panel: cover flow in the iPod classic / nano style. The album in the middle
 * faces you; the rest fan out on both sides at one fixed angle, evenly spaced, and slide along
 * as you move (only the album crossing the middle turns). Its size follows the panel's height.
 */

/** Angle of the fanned-out albums (degrees). */
const ANGLE = 76;
const PAGE = 120;

const SORTS: Record<string, string> = {
  alphabeticalByName: "Name",
  alphabeticalByArtist: "Artist",
  newest: "Recently added",
  recent: "Recently played",
  frequent: "Most played",
  random: "Random",
  byYear: "Year",
};

// Kept across mounts: docking or floating the panel remounts it, and it should stay where it was.
const kept = { key: "", albums: [] as Album[], done: false, pos: 0 };

export function ShelfPanel() {
  const server = useApp((s) => !!s.session);
  const [sort, setSort] = useState(() => localStorage.getItem("deckify-shelf-sort") || "alphabeticalByName");
  const key = `${server}:${sort}`;
  const warm = kept.key === key;
  const [albums, setAlbums] = useState<Album[]>(() => (warm ? kept.albums : []));
  const [done, setDone] = useState(() => warm && kept.done);
  const busy = useRef(false);
  const loaded = useRef(warm ? kept.albums.length : 0);
  useEffect(() => { kept.key = key; kept.albums = albums; kept.done = done; }, [key, albums, done]);
  const gen = useRef(0);
  useEffect(() => { localStorage.setItem("deckify-shelf-sort", sort); }, [sort]);

  const load = async (reset = false) => {
    if (busy.current && !reset) return;
    busy.current = true;
    const g = reset ? ++gen.current : gen.current;
    const offset = reset ? 0 : loaded.current;
    let list: Album[];
    if (server) {
      const params: Record<string, string | number> = { type: sort, size: PAGE, offset };
      if (sort === "byYear") Object.assign(params, { fromYear: 3000, toYear: 0 });
      const r = await sub("getAlbumList2", params).catch(() => null);
      list = r?.albumList2?.album ?? [];
    } else {
      list = await local.albums(sort).catch(() => []);
    }
    if (g !== gen.current) return; // the sort changed while this page was loading
    loaded.current = offset + list.length;
    setAlbums((prev) => (reset ? list : [...prev, ...list]));
    setDone(!server || list.length < PAGE);
    busy.current = false;
  };
  const shownKey = useRef(warm && albums.length > 0 ? key : "");
  useEffect(() => {
    if (shownKey.current === key) return;
    shownKey.current = key;
    kept.pos = 0;
    setAlbums([]); setDone(false); load(true);
  }, [sort, server]); // eslint-disable-line

  return (
    <div className="shelf">
      <select className="shelf-sort" value={sort} onChange={(e) => setSort(e.target.value)} title="Order of the shelf">
        {Object.entries(SORTS).map(([k, v]) => <option key={k} value={k}>{v}</option>)}
      </select>
      {albums.length > 0 ? (
        <CoverFlow albums={albums} resetKey={sort} more={() => !done && load()} />
      ) : (
        <div className="shelf-empty dim">{done ? "No albums yet" : ""}</div>
      )}
    </div>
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
  const start = clamp(kept.pos, 0, Math.max(0, albums.length - 1));
  const pos = useRef(start); // animated position (fractional index)
  const target = useRef(start);
  const raf = useRef(0);
  const [center, setCenter] = useState(start); // rounded position: which albums are in the page
  useEffect(() => { kept.pos = center; }, [center]);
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

  const firstKey = useRef(resetKey);
  useEffect(() => {
    if (firstKey.current === resetKey) return;
    firstKey.current = resetKey;
    pos.current = target.current = 0; setCenter(0);
  }, [resetKey]);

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
