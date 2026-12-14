import { memo, useMemo, useRef, useState, useEffect } from "react";
import { cmd, Song } from "../lib/api";
import { useApp, useEngine } from "../lib/store";
import { KeyChip } from "./KeyChip";
import { camelotNum, compatibility } from "../lib/music";
import { beginDrag, consumeDragClick } from "../lib/dnd";
import { fmtTime } from "../lib/util";
import { ICheck, IPlay } from "./Icons";
import { AlbumLink, ArtistLink } from "./Links";
import { Stars } from "./Stars";
import { ratingOf, useRatings } from "../lib/ratings";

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
type SortCol = "title" | "artist" | "album" | "genre" | "bpm" | "key" | "time" | "num" | "rating";

export const TrackTable = memo(function TrackTable({ songs: input, showAlbum: wantAlbum = true, showArtist: wantArtist = true, numbered = "index", discs, playlistId }: Props) {
  let showAlbum = wantAlbum;
  let showArtist = wantArtist;
  const playing = useApp((s) => {
    const p = s.player;
    return p ? p.deck_songs[p.active]?.id : undefined;
  });
  const downloads = useApp((s) => s.downloads);
  // Offline, only downloaded (and local) songs can play: the rest are dimmed.
  const offline = useApp((s) => s.net.offline);
  // DJ mode: BPM and key columns (what's been detected before, else the file's BPM tag).
  const dj = useApp((s) => s.player?.dj_mode ?? false);
  const [info, setInfo] = useState<Record<string, { bpm: number | null; key: [number, boolean] | null }>>({});
  // Refetch as background analysis progresses (every 25 tracks, and when it finishes), not on every tick.
  const analysed = useApp((s) => `${s.analysing ? Math.floor(s.analysing.done / 25) : -1}:${s.infoSynced}`);
  const fetchInfo = (ids: string[], live: () => boolean) => {
    if (!ids.length) return;
    cmd.trackInfo(ids).then((r) => live() && setInfo((cur) => ({ ...cur, ...r }))).catch(() => {});
  };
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
  // Click a header to sort; again to reverse; a third time for the original order.
  const [sort, setSort] = useState<{ col: SortCol; dir: 1 | -1 } | null>(null);
  const rated = useRatings((s) => s.r);
  // Sorting by genre follows the genre tree (relatives sit together): keys for the genres here.
  const [gkeys, setGkeys] = useState<Record<string, string>>({});
  useEffect(() => {
    if (sort?.col !== "genre") return;
    const names = [...new Set(input.map((s) => s.genre).filter(Boolean) as string[])].filter((g) => !(g in gkeys));
    if (!names.length) return;
    let live = true;
    cmd.genreInfo(names).then((r) => live && setGkeys((k) => ({ ...k, ...Object.fromEntries(Object.entries(r).map(([g, [key]]) => [g, key])) })));
    return () => { live = false; };
  }, [sort?.col, input]);
  const nkObj = nowKey ? { tonic: +nowKey.split(",")[0], minor: nowKey.endsWith("true") } : null;
  const order = useMemo(() => {
    const idx = input.map((_, i) => i);
    if (!sort) return idx;
    const str = (x?: string) => (x ?? "").toLowerCase();
    const bpmOf = (s: Song) => info[s.id]?.bpm ?? (typeof s.bpm === "number" && s.bpm > 0 ? s.bpm : null);
    const keyRank = (s: Song) => {
      const k = info[s.id]?.key;
      if (!k) return 1e6;
      const kk = { tonic: k[0], minor: k[1] };
      // Keys that mix with what's playing first (same key, then compatible), then around the wheel.
      const fit = nkObj ? ({ perfect: 0, good: 1, clash: 2 } as const)[compatibility(kk, nkObj)] : 0;
      return fit * 1000 + camelotNum(kk) * 2 + (kk.minor ? 0 : 1);
    };
    const cmp: Record<SortCol, (a: Song, b: Song) => number> = {
      num: (a, b) => (a.discNumber ?? 1) - (b.discNumber ?? 1) || (a.track ?? 0) - (b.track ?? 0),
      title: (a, b) => str(a.title).localeCompare(str(b.title)),
      artist: (a, b) => str(a.artist).localeCompare(str(b.artist)) || str(a.album).localeCompare(str(b.album)) || (a.track ?? 0) - (b.track ?? 0),
      album: (a, b) => str(a.album).localeCompare(str(b.album)) || (a.discNumber ?? 1) - (b.discNumber ?? 1) || (a.track ?? 0) - (b.track ?? 0),
      // Untagged always last; then along the genre tree, artist and album within a genre.
      // (Tree keys compare by code unit: off-tree tags are "~/…", which a locale compare would put first.)
      genre: (a, b) => {
        const x = a.genre ? gkeys[a.genre] ?? `~${str(a.genre)}` : null, y = b.genre ? gkeys[b.genre] ?? `~${str(b.genre)}` : null;
        if (x == null || y == null) return x == null ? (y == null ? 0 : 1) : -1;
        return ((x < y ? -1 : x > y ? 1 : 0) || str(a.genre).localeCompare(str(b.genre))) * sort.dir || str(a.artist).localeCompare(str(b.artist)) || str(a.album).localeCompare(str(b.album)) || (a.track ?? 0) - (b.track ?? 0);
      },
      // Unknown BPMs / keys always last, whichever way round.
      bpm: (a, b) => { const x = bpmOf(a), y = bpmOf(b); return x == null ? (y == null ? 0 : 1) : y == null ? -1 : (x - y) * sort.dir; },
      key: (a, b) => { const x = keyRank(a), y = keyRank(b); return x >= 1e6 ? (y >= 1e6 ? 0 : 1) : y >= 1e6 ? -1 : (x - y) * sort.dir; },
      time: (a, b) => (a.duration ?? 0) - (b.duration ?? 0),
      rating: (a, b) => ratingOf(a, rated) - ratingOf(b, rated),
    };
    const f = cmp[sort.col];
    const signed = sort.col === "bpm" || sort.col === "key" || sort.col === "genre";
    return idx.sort((i, j) => (signed ? f(input[i], input[j]) : f(input[i], input[j]) * sort.dir) || i - j);
  }, [input, sort, info, nowKey, gkeys, sort?.col === "rating" ? rated : null]);
  const songs = useMemo(() => order.map((i) => input[i]), [order, input]);
  // BPM / key sorting needs every row's info; otherwise only the rows in view are looked up (below).
  const sortNeedsAll = sort?.col === "bpm" || sort?.col === "key";
  useEffect(() => {
    if (!dj || !sortNeedsAll || !input.length) return;
    let live = true;
    fetchInfo(input.map((s) => s.id), () => live);
    return () => { live = false; };
  }, [dj, sortNeedsAll, input, analysed]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { setSel(new Set()); }, [sort]);
  const sortBy = (col: SortCol) =>
    setSort((s) => (!s || s.col !== col ? { col, dir: 1 } : s.dir === 1 ? { col, dir: -1 } : null));
  const head = (col: SortCol, label: string, cls = "") => (
    <span className={`sortable ${cls} ${sort?.col === col ? "sorted" : ""}`} onClick={() => sortBy(col)}
      title={col === "key" ? (nkObj ? "Sort by key: what mixes with the playing track first" : "Sort by key (Camelot)") : `Sort by ${label.toLowerCase()}`}>
      {label}{sort?.col === col ? (sort.dir === 1 ? " ▲" : " ▼") : ""}
    </span>
  );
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
  const showGenre = width >= 900 && input.some((s) => s.genre);
  const artistInline = showArtist && width < 500;
  showArtist = showArtist && !artistInline;

  // Rows with optional disc headers.
  const rows = useMemo(() => {
    const out: ({ kind: "song"; i: number } | { kind: "disc"; n: number })[] = [];
    const multi = discs && !sort && new Set(songs.map((s) => s.discNumber ?? 1)).size > 1;
    let last: number | undefined;
    songs.forEach((s, i) => {
      if (multi && s.discNumber !== last) {
        last = s.discNumber;
        out.push({ kind: "disc", n: s.discNumber ?? 1 });
      }
      out.push({ kind: "song", i });
    });
    return out;
  }, [songs, discs, sort]);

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

  // Info for the rows in view (with the scroll margin), looked up as they come into view.
  const visibleIds = useMemo(() => rows.slice(range[0], range[1]).flatMap((r) => (r.kind === "song" ? [songs[r.i].id] : [])).join(","), [rows, songs, range]);
  const asked = useRef({ analysed, ids: new Set<string>() });
  useEffect(() => {
    if (!dj || !visibleIds) return;
    // Ask for each row once (again after more analysis has finished).
    if (asked.current.analysed !== analysed) asked.current = { analysed, ids: new Set() };
    const ids = visibleIds.split(",").filter((id) => !asked.current.ids.has(id));
    ids.forEach((id) => asked.current.ids.add(id));
    fetchInfo(ids, () => true);
  }, [dj, visibleIds, analysed]); // eslint-disable-line react-hooks/exhaustive-deps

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
    useApp.setState({ menu: { x: e.clientX, y: e.clientY, songs: picked, inPlaylist: playlistId ? { id: playlistId, indices: idx.map((k) => order[k]).sort((a, b) => a - b) } : undefined } });
  };

  const dragStart = (e: React.PointerEvent, i: number) =>
    beginDrag(e, () => ({
      kind: "songs",
      songs: sel.has(i) ? [...sel].sort((a, b) => a - b).map((k) => songs[k]) : [songs[i]],
    }));

  const cols = `36px minmax(160px, 2fr) ${showArtist ? "minmax(100px, 1.2fr)" : ""} ${showAlbum ? "minmax(100px, 1.2fr)" : ""} ${showGenre ? "minmax(80px, 0.8fr)" : ""} ${dj ? "46px 40px" : ""} 74px 22px 54px`;
  const keyOf = (s: Song) => info[s.id]?.key;
  const nk = nowKey ? { tonic: +nowKey.split(",")[0], minor: nowKey.endsWith("true") } : null;
  const [a, b] = range;
  return (
    <div className="tracks" ref={scroller} style={{ ["--cols" as string]: cols }}>
      <div className="tr head">
        {head("num", "#", "num")}
        {head("title", "Title")}
        {showArtist && head("artist", "Artist")}
        {showAlbum && head("album", "Album")}
        {showGenre && head("genre", "Genre")}
        {dj && head("bpm", "BPM", "bpmcol")}
        {dj && head("key", "Key")}
        {head("rating", "Rating", "ratecol")}
        <span />
        {head("time", "Time", "dur")}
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
              className={`tr ${sel.has(r.i) ? "sel" : ""} ${isPlaying ? "playing" : ""} ${offline && !downloads.has(s.id) && !s.id.startsWith("lt-") ? "unavail" : ""}`}
              title={offline && !downloads.has(s.id) && !s.id.startsWith("lt-") ? "Not downloaded: plays when you're back online" : undefined}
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
                {artistInline && <span className="sub"><ArtistLink id={s.artistId} name={s.artist} /></span>}
              </span>
              {showArtist && <span className="dim"><ArtistLink id={s.artistId} name={s.artist} /></span>}
              {showAlbum && <span className="dim"><AlbumLink id={s.albumId} name={s.album} /></span>}
              {showGenre && (
                <span className="dim">
                  {s.genre && <a onPointerDown={(e) => e.stopPropagation()} onClick={(e) => { e.stopPropagation(); useApp.getState().go({ name: "genres", seed: s.genre! }); }}
                    title={`Mix ${s.genre} and related genres`}>{s.genre}</a>}
                </span>
              )}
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
              <span className="ratecol"><Stars song={s} /></span>
              <span className="dl">{downloads.has(s.id) && <ICheck size={12} />}</span>
              <span className="dur dim">{fmtTime(s.duration)}</span>
            </div>
          );
        })}
      </div>
    </div>
  );
});
