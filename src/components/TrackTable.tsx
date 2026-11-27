import { memo, useMemo, useRef, useState, useEffect } from "react";
import { cmd, Song } from "../lib/api";
import { useApp, useEngine } from "../lib/store";
import { KeyChip } from "./KeyChip";
import { beginDrag, consumeDragClick } from "../lib/dnd";
import { fmtTime } from "../lib/util";
import { ICheck, IPlay } from "./Icons";

interface Props {
  songs: Song[];
  showAlbum?: boolean;
  showArtist?: boolean;
  showCover?: boolean;
  numbered?: "track" | "index";
  /** Group album tracks by disc. */
  discs?: boolean;
  /** These rows are a server playlist (enables "Remove from this playlist"). */
  playlistId?: string;
}

const ROW_H = 34;

/** Virtualised, compact track list. Double-click plays, right-click for the menu. */
export const TrackTable = memo(function TrackTable({ songs, showAlbum: wantAlbum = true, showArtist: wantArtist = true, numbered = "index", discs, playlistId }: Props) {
  let showAlbum = wantAlbum;
  let showArtist = wantArtist;
  const playing = useApp((s) => {
    const p = s.player;
    return p ? p.deck_songs[p.active]?.id : undefined;
  });
  const downloads = useApp((s) => s.downloads);
  // DJ mode: BPM and key columns (what's been detected before, else the file's BPM tag).
  const dj = useApp((s) => s.player?.dj_mode ?? false);
  const [info, setInfo] = useState<Record<string, { bpm: number | null; key: [number, boolean] | null }>>({});
  // Refetch as background analysis progresses (and when it finishes).
  const analysed = useApp((s) => s.analysing?.done ?? -1);
  useEffect(() => {
    if (!dj || !songs.length) return;
    let live = true;
    cmd.trackInfo(songs.map((s) => s.id)).then((r) => live && setInfo(r)).catch(() => {});
    return () => { live = false; };
  }, [dj, songs, analysed]);
  const nowKey = useEngine((s) => {
    const p = useApp.getState().player;
    const k = s.snap?.decks[p?.active ?? 0]?.key;
    return k ? `${k.tonic},${k.minor}` : "";
  });
  const nowBpm = useEngine((s) => {
    const p = useApp.getState().player;
    const d = s.snap?.decks[p?.active ?? 0];
    return d?.bpm ? Math.round(d.bpm * d.rate * 10) / 10 : 0;
  });
  const [sel, setSel] = useState<Set<number>>(new Set());
  const [anchor, setAnchor] = useState<number | null>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const [range, setRange] = useState([0, 60]);
  const [width, setWidth] = useState(1000);
  useEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const ro = new ResizeObserver(([e]) => setWidth(e.contentRect.width));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  // Drop columns as the table narrows; the artist moves under the title.
  showAlbum = showAlbum && width >= 720;
  const artistInline = showArtist && width < 500;
  showArtist = showArtist && !artistInline;

  // Rows with optional disc headers.
  const rows = useMemo(() => {
    const out: ({ kind: "song"; i: number } | { kind: "disc"; n: number })[] = [];
    const multi = discs && new Set(songs.map((s) => s.discNumber ?? 1)).size > 1;
    let last: number | undefined;
    songs.forEach((s, i) => {
      if (multi && s.discNumber !== last) {
        last = s.discNumber;
        out.push({ kind: "disc", n: s.discNumber ?? 1 });
      }
      out.push({ kind: "song", i });
    });
    return out;
  }, [songs, discs]);

  useEffect(() => {
    const el = scroller.current?.closest(".scroll") as HTMLElement | null;
    if (!el) return;
    const tableTop = () => scroller.current!.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop;
    const f = () => {
      const top = el.scrollTop - tableTop();
      const start = Math.max(0, Math.floor(top / ROW_H) - 10);
      const end = start + Math.ceil(el.clientHeight / ROW_H) + 20;
      setRange(([a, b]) => (a === start && b === end ? [a, b] : [start, end]));
    };
    f();
    el.addEventListener("scroll", f, { passive: true });
    window.addEventListener("resize", f);
    return () => {
      el.removeEventListener("scroll", f);
      window.removeEventListener("resize", f);
    };
  }, [rows.length]);

  const click = (e: React.MouseEvent, i: number) => {
    if (consumeDragClick()) return;
    const next = new Set(e.ctrlKey || e.metaKey ? sel : []);
    if (e.shiftKey && anchor != null) {
      const [a, b] = [Math.min(anchor, i), Math.max(anchor, i)];
      for (let k = a; k <= b; k++) next.add(k);
    } else if ((e.ctrlKey || e.metaKey) && sel.has(i)) {
      next.delete(i);
    } else {
      next.add(i);
      setAnchor(i);
    }
    setSel(next);
  };

  const context = (e: React.MouseEvent, i: number) => {
    e.preventDefault();
    const idx = sel.has(i) ? [...sel].sort((a, b) => a - b) : [i];
    const picked = idx.map((k) => songs[k]);
    if (!sel.has(i)) setSel(new Set([i]));
    useApp.setState({ menu: { x: e.clientX, y: e.clientY, songs: picked, inPlaylist: playlistId ? { id: playlistId, indices: idx } : undefined } });
  };

  const dragStart = (e: React.PointerEvent, i: number) =>
    beginDrag(e, () => ({
      kind: "songs",
      songs: sel.has(i) ? [...sel].sort((a, b) => a - b).map((k) => songs[k]) : [songs[i]],
    }));

  const cols = `36px minmax(160px, 2fr) ${showArtist ? "minmax(100px, 1.2fr)" : ""} ${showAlbum ? "minmax(100px, 1.2fr)" : ""} ${dj ? "46px 40px" : ""} 22px 54px`;
  const keyOf = (s: Song) => info[s.id]?.key;
  const nk = nowKey ? { tonic: +nowKey.split(",")[0], minor: nowKey.endsWith("true") } : null;
  const [a, b] = range;
  return (
    <div className="tracks" ref={scroller} style={{ ["--cols" as string]: cols }}>
      <div className="tr head">
        <span className="num">#</span>
        <span>Title</span>
        {showArtist && <span>Artist</span>}
        {showAlbum && <span>Album</span>}
        {dj && <span className="bpmcol">BPM</span>}
        {dj && <span>Key</span>}
        <span />
        <span className="dur">Time</span>
      </div>
      <div style={{ height: rows.length * ROW_H, position: "relative" }}>
        {rows.slice(a, b).map((r, k) => {
          const top = (a + k) * ROW_H;
          if (r.kind === "disc")
            return (
              <div key={`d${r.n}`} className="tr disc" style={{ top }}>
                Disc {r.n}
              </div>
            );
          const s = songs[r.i];
          const isPlaying = s.id === playing;
          return (
            <div
              key={`${s.id}-${r.i}`}
              className={`tr ${sel.has(r.i) ? "sel" : ""} ${isPlaying ? "playing" : ""}`}
              style={{ top }}
              onClick={(e) => click(e, r.i)}
              onDoubleClick={() => cmd.playQueue(songs, r.i)}
              onContextMenu={(e) => context(e, r.i)}
              onPointerDown={(e) => dragStart(e, r.i)}
            >
              <span className="num">
                {isPlaying ? <span className="eq-anim"><i /><i /><i /></span> : <span className="n">{numbered === "track" ? s.track ?? "" : r.i + 1}</span>}
                <button className="row-play" title="Play" onPointerDown={(e) => e.stopPropagation()} onClick={(e) => { e.stopPropagation(); cmd.playQueue(songs, r.i); }}><IPlay size={11} /></button>
              </span>
              <span className="title">
                {s.title}
                {artistInline && <span className="sub">{s.artist}</span>}
              </span>
              {showArtist && <span className="dim">{s.artist}</span>}
              {showAlbum && <span className="dim">{s.album}</span>}
              {dj && (() => {
                const known = info[s.id]?.bpm;
                const tag = typeof s.bpm === "number" && s.bpm > 0 ? s.bpm : null;
                const b = known ?? tag;
                if (!b) return <span className="bpmcol dim">–</span>;
                const r = nowBpm ? Math.abs(Math.log(b / nowBpm)) : 0;
                const near = nowBpm && Math.min(r, Math.abs(r - Math.LN2)) < 0.03;
                return (
                  <span className={`bpmcol ${known ? "" : "tagged"} ${near ? "near" : ""}`} title={known ? "Detected BPM" : "BPM from the file's tags (not analysed yet)"}>
                    {known ? b.toFixed(b % 1 ? 1 : 0) : Math.round(b)}
                  </span>
                );
              })()}
              {dj && (() => {
                const k = keyOf(s);
                if (!k) return <span className="dim">–</span>;
                return <span><KeyChip k={{ tonic: k[0], minor: k[1] }} against={nk} /></span>;
              })()}
              <span className="dl">{downloads.has(s.id) && <ICheck size={12} />}</span>
              <span className="dur dim">{fmtTime(s.duration)}</span>
            </div>
          );
        })}
      </div>
    </div>
  );
});
