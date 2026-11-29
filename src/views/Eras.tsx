import { useEffect, useMemo, useRef, useState } from "react";
import { cmd, sub, type Song } from "../lib/api";
import { useApp } from "../lib/store";
import { coverUrl } from "../lib/util";
import { ICalendar, IClose, IRefresh, IShuffle } from "../components/Icons";
import { TrackTable } from "../components/TrackTable";

/** An album with when it first came out: `m` is the month (1-12) when the server knows it. */
interface EraAlbum { id: string; name: string; artist: string; cover?: string; songs: number; y: number; m: number | null }
/** Months counted from year 0: y * 12 + (month - 1). */
type Ym = number;
interface Range { from: Ym; to: Ym }

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTHS_LONG = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const ym = (y: number, m: number) => y * 12 + (m - 1);
const yOf = (v: Ym) => Math.floor(v / 12);
const mOf = (v: Ym) => (v % 12) + 1;
const MIX_SIZE = 300;

type Hemi = "north" | "south";
/** Southern hemisphere time zones (seasons flip). */
const SOUTH = /^(Australia|Antarctica|Pacific\/(Auckland|Chatham|Fiji|Tongatapu|Apia|Noumea|Efate)|America\/(Sao_Paulo|Argentina|Buenos_Aires|Santiago|Montevideo|Asuncion|La_Paz|Lima)|Africa\/(Johannesburg|Maputo|Harare|Lusaka|Windhoek|Gaborone|Maseru|Mbabane)|Indian\/(Mauritius|Reunion))/;
const defaultHemi = (): Hemi => {
  const saved = localStorage.getItem("deckify-hemisphere");
  if (saved === "north" || saved === "south") return saved;
  try { return SOUTH.test(Intl.DateTimeFormat().resolvedOptions().timeZone) ? "south" : "north"; } catch { return "north"; }
};

/** The four seasons around year `y`: the one spanning New Year runs Dec (y-1) - Feb y. */
function seasons(y: number, hemi: Hemi): { name: string; label: string; range: Range }[] {
  const names = hemi === "north" ? ["Winter", "Spring", "Summer", "Autumn"] : ["Summer", "Autumn", "Winter", "Spring"];
  return [
    { name: names[0], label: `${names[0]} ${y - 1}–${String(y).slice(2)}`, range: { from: ym(y - 1, 12), to: ym(y, 2) } },
    { name: names[1], label: `${names[1]} ${y}`, range: { from: ym(y, 3), to: ym(y, 5) } },
    { name: names[2], label: `${names[2]} ${y}`, range: { from: ym(y, 6), to: ym(y, 8) } },
    { name: names[3], label: `${names[3]} ${y}`, range: { from: ym(y, 9), to: ym(y, 11) } },
  ];
}

/** "1990s", "2010", "July 2010", "Summer 2010", or "Mar 2009 – Jun 2010". */
function rangeLabel(r: Range, hemi: Hemi): string {
  const [fy, fm, ty, tm] = [yOf(r.from), mOf(r.from), yOf(r.to), mOf(r.to)];
  if (fm === 1 && tm === 12) {
    if (fy === ty) return String(fy);
    if (fy % 10 === 0 && ty === fy + 9) return `${fy}s`;
    return `${fy}–${ty}`;
  }
  if (r.from === r.to) return `${MONTHS_LONG[fm - 1]} ${fy}`;
  for (const y of [ty, ty + 1]) {
    const s = seasons(y, hemi).find((x) => x.range.from === r.from && x.range.to === r.to);
    if (s) return s.label;
  }
  return fy === ty ? `${MONTHS[fm - 1]}–${MONTHS[tm - 1]} ${fy}` : `${MONTHS[fm - 1]} ${fy} – ${MONTHS[tm - 1]} ${ty}`;
}

/**
 * When an album first came out. The original release date wins (a 2007 reissue of a 1991
 * album is a 1991 album); a month is only taken from a date in that same year.
 */
function dated(a: Record<string, any>): EraAlbum | null {
  const orig = a.originalReleaseDate, rel = a.releaseDate;
  const y = (orig?.year || 0) || (rel?.year || 0) || (a.year || 0);
  if (!y) return null;
  const m = orig?.year === y && orig?.month ? orig.month : rel?.year === y && rel?.month ? rel.month : null;
  return { id: a.id, name: a.name ?? a.album ?? "", artist: a.displayArtist ?? a.artist ?? "", cover: a.coverArt, songs: a.songCount ?? 0, y, m };
}

// The album list, kept for the session (refresh on the page to reload it).
let cache: { albums: EraAlbum[]; undated: number } | null = null;

async function loadAlbums(): Promise<{ albums: EraAlbum[]; undated: number }> {
  const albums: EraAlbum[] = [];
  let undated = 0;
  for (let offset = 0; ; offset += 500) {
    const r = await sub("getAlbumList2", { type: "alphabeticalByName", size: 500, offset });
    const page: Record<string, any>[] = r.albumList2?.album ?? [];
    for (const a of page) {
      const d = dated(a);
      if (d) albums.push(d);
      else undated++;
    }
    if (page.length < 500) break;
  }
  return { albums, undated };
}

/** Songs of `albums`, a few requests at a time, stopping once there are `enough` (if given). */
async function albumSongs(albums: EraAlbum[], enough?: number): Promise<Song[]> {
  const out: Song[] = [];
  let next = 0;
  const worker = async () => {
    while (next < albums.length && (enough == null || out.length < enough)) {
      const a = albums[next++];
      try {
        const r = await sub("getAlbum", { id: a.id });
        out.push(...((r.album?.song ?? []) as Song[]));
      } catch { /* skip an album that won't load */ }
    }
  };
  await Promise.all(Array.from({ length: 6 }, worker));
  return out;
}

function shuffle<T>(a: T[]): T[] {
  const b = [...a];
  for (let i = b.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [b[i], b[j]] = [b[j], b[i]];
  }
  return b;
}

export function Eras() {
  const focus = useApp((s) => s.player?.era_focus ?? null);
  const radio = useApp((s) => s.player?.radio ?? true);
  const [data, setData] = useState(cache);
  const [error, setError] = useState<string | null>(null);
  const [hemi, setHemi] = useState<Hemi>(defaultHemi);
  const [range, setRange] = useState<Range | null>(() => {
    try { return JSON.parse(localStorage.getItem("deckify-era-range") ?? "null"); } catch { return null; }
  });
  // The year whose months are shown.
  const [year, setYear] = useState<number | null>(() => (range ? yOf(range.to) : null));
  const [loose, setLoose] = useState(false);
  const [busy, setBusy] = useState(false);
  const [browse, setBrowse] = useState<Song[] | null>(null);
  const [loadingSongs, setLoadingSongs] = useState(false);
  const mixer = useRef<HTMLElement>(null);

  const reload = (force = false) => {
    if (cache && !force) return;
    setError(null);
    loadAlbums().then((d) => { cache = d; setData(d); }).catch((e) => setError(String(e)));
  };
  useEffect(() => reload(), []);
  useEffect(() => { localStorage.setItem("deckify-hemisphere", hemi); }, [hemi]);
  useEffect(() => {
    if (range) localStorage.setItem("deckify-era-range", JSON.stringify(range));
    else localStorage.removeItem("deckify-era-range");
    setBrowse(null);
  }, [range]);

  // Per year: songs, and how many of them are on albums without a month.
  const years = useMemo(() => {
    const by = new Map<number, { songs: number; albums: number; months: number[]; undatedSongs: number }>();
    for (const a of data?.albums ?? []) {
      const e = by.get(a.y) ?? { songs: 0, albums: 0, months: Array(12).fill(0), undatedSongs: 0 };
      e.songs += a.songs;
      e.albums++;
      if (a.m) e.months[a.m - 1] += a.songs;
      else e.undatedSongs += a.songs;
      by.set(a.y, e);
    }
    return by;
  }, [data]);
  const span = useMemo(() => {
    const ys = [...years.keys()].filter((y) => y > 1800 && y < 2200);
    if (!ys.length) return null;
    return { min: Math.floor(Math.min(...ys) / 10) * 10, max: Math.max(...ys) };
  }, [years]);
  const peak = useMemo(() => Math.max(1, ...[...years.values()].map((e) => e.songs)), [years]);

  const partial = !!range && !(mOf(range.from) === 1 && mOf(range.to) === 12);
  // Albums in the range: those with a month inside it, and (whole years, or if asked) those
  // from a year in it whose month isn't known.
  const picked = useMemo(() => {
    if (!range || !data) return { albums: [] as EraAlbum[], loose: 0 };
    let looseN = 0;
    const albums = data.albums.filter((a) => {
      if (a.m) return ym(a.y, a.m) >= range.from && ym(a.y, a.m) <= range.to;
      const inYear = a.y >= yOf(range.from) && a.y <= yOf(range.to);
      const whole = (a.y > yOf(range.from) || mOf(range.from) === 1) && (a.y < yOf(range.to) || mOf(range.to) === 12);
      if (inYear && !whole) looseN++;
      return inYear && (whole || loose);
    });
    albums.sort((x, y) => x.y - y.y || (x.m ?? 13) - (y.m ?? 13) || x.artist.localeCompare(y.artist));
    return { albums, loose: looseN };
  }, [range, data, loose]);
  const songCount = picked.albums.reduce((n, a) => n + a.songs, 0);
  const label = range ? rangeLabel(range, hemi) : "";

  /** Select `r`; with Shift, stretch the current selection to take it in too. */
  const pick = (r: Range, shift: boolean) => {
    setRange(shift && range ? { from: Math.min(range.from, r.from), to: Math.max(range.to, r.to) } : r);
    window.requestAnimationFrame(() => mixer.current?.scrollIntoView({ block: "nearest", behavior: "smooth" }));
  };
  const pickYear = (y: number, shift: boolean) => { setYear(y); pick({ from: ym(y, 1), to: ym(y, 12) }, shift); };

  // Drag across the timeline to pick several years.
  const drag = useRef<number | null>(null);
  const onBarDown = (y: number, e: React.PointerEvent) => {
    if (e.button !== 0) return;
    drag.current = e.shiftKey && range ? yOf(range.from) : y;
    pickYear(y, e.shiftKey);
  };
  const onBarEnter = (y: number) => {
    if (drag.current == null) return;
    const a = Math.min(drag.current, y), b = Math.max(drag.current, y);
    setYear(y);
    setRange({ from: ym(a, 1), to: ym(b, 12) });
  };
  useEffect(() => {
    const up = () => { drag.current = null; };
    window.addEventListener("pointerup", up);
    return () => window.removeEventListener("pointerup", up);
  }, []);

  const play = async () => {
    if (!range || !picked.albums.length) return;
    setBusy(true);
    try {
      // Enough albums for the mix, picked at random across the period.
      const songs = await albumSongs(shuffle(picked.albums), MIX_SIZE * 1.5);
      const mix = shuffle(songs).slice(0, MIX_SIZE);
      const played = await cmd.eraMix(mix, label, picked.albums.map((a) => a.id));
      useApp.getState().toast(`${label}: ${played.length} songs${radio ? `, then Auto DJ's radio keeps to ${label}` : ""}`);
    } catch (e) {
      useApp.getState().toast(String(e));
    } finally {
      setBusy(false);
    }
  };

  const openSongs = async () => {
    setLoadingSongs(true);
    try {
      // In release order (albums are sorted by date already).
      setBrowse(await albumSongs(picked.albums.slice(0, 300)));
    } catch (e) {
      useApp.getState().toast(String(e));
    } finally {
      setLoadingSongs(false);
    }
  };

  if (error) return <div className="page"><p className="dim">Couldn't load albums: {error}</p></div>;
  if (!data) return <div className="page"><p className="dim">Reading release dates…</p></div>;
  if (!span) return <div className="page"><h1>Eras</h1><p className="dim">None of your albums have release dates yet: tag them on the server and they'll show up here.</p></div>;

  const decades: number[] = [];
  for (let d = span.min; d <= span.max; d += 10) decades.push(d);
  const inRange = (v: Ym) => !!range && v >= range.from && v <= range.to;
  const ys = year != null ? years.get(year) : undefined;
  const monthPeak = ys ? Math.max(1, ...ys.months) : 1;

  return (
    <div className="page eras-page">
      <div className="page-head">
        <h1>Eras</h1>
        <span className="dim">{data.albums.length.toLocaleString()} dated albums{data.undated ? ` · ${data.undated} without a date` : ""}</span>
        <div className="page-tools">
          <div className="seg mini" title="Which months the seasons cover">
            <button className={hemi === "north" ? "on" : ""} onClick={() => setHemi("north")}>Northern seasons</button>
            <button className={hemi === "south" ? "on" : ""} onClick={() => setHemi("south")}>Southern seasons</button>
          </div>
          <button className="icon-btn" onClick={() => { cache = null; setData(null); reload(true); }} title="Read the release dates again"><IRefresh size={14} /></button>
        </div>
      </div>

      {focus && (
        <div className="genre-focus">
          <ICalendar size={14} />
          <span>Auto DJ is keeping to <b>{focus.label}</b> ({focus.album_count} album{focus.album_count === 1 ? "" : "s"})</span>
          <button className="text-btn" onClick={() => cmd.clearEraFocus()} title="Auto DJ's radio stops keeping to this period; playback continues">Leave era</button>
        </div>
      )}

      <section className="era-timeline" title="Click a year, drag across years, Shift-click to stretch the selection">
        <div className="era-bars">
          {Array.from({ length: span.max - span.min + 1 }, (_, i) => span.min + i).map((y) => {
            const e = years.get(y);
            const on = inRange(ym(y, 1)) || inRange(ym(y, 12)) || (range != null && range.from <= ym(y, 1) && range.to >= ym(y, 12));
            return (
              <button key={y} className={`era-bar ${on ? "on" : ""} ${y === year ? "focus" : ""}`} onPointerDown={(ev) => onBarDown(y, ev)} onPointerEnter={() => onBarEnter(y)}
                title={`${y}: ${e ? `${e.songs} songs on ${e.albums} album${e.albums === 1 ? "" : "s"}` : "nothing"}`}>
                <i style={{ height: `${e ? Math.max(4, Math.sqrt(e.songs / peak) * 100) : 0}%` }} />
              </button>
            );
          })}
        </div>
        <div className="era-decades">
          {decades.map((d) => (
            <button key={d} style={{ flex: Math.min(10, span.max - d + 1) }} className={range && range.from === ym(d, 1) && range.to === ym(d + 9, 12) ? "on" : ""}
              onClick={(e) => { setYear(null); pick({ from: ym(d, 1), to: ym(d + 9, 12) }, e.shiftKey); }} title={`All of the ${d}s`}>{d}s</button>
          ))}
        </div>
      </section>

      {year != null && ys && (
        <section className="era-year">
          <div className="era-year-head">
            <button className="icon-btn" onClick={() => setYear(year - 1)} title="Previous year">‹</button>
            <h2>{year}</h2>
            <button className="icon-btn" onClick={() => setYear(year + 1)} title="Next year">›</button>
            <span className="dim small">{ys.songs} songs{ys.undatedSongs ? ` · ${ys.undatedSongs} on albums without a month` : ""}</span>
          </div>
          <div className="genre-chips">
            <button className={`genre-chip wide ${range?.from === ym(year, 1) && range?.to === ym(year, 12) ? "on" : ""}`} onClick={(e) => pickYear(year, e.shiftKey)}>All of {year}<span>{ys.songs}</span></button>
            {seasons(year, hemi).map((s) => {
              const n = [s.range.from, s.range.from + 1, s.range.to].reduce((t, v) => t + (years.get(yOf(v))?.months[mOf(v) - 1] ?? 0), 0);
              return (
                <button key={s.name} className={`genre-chip wide ${range?.from === s.range.from && range?.to === s.range.to ? "on" : ""}`} disabled={!n}
                  onClick={(e) => pick(s.range, e.shiftKey)} title={`${MONTHS[mOf(s.range.from) - 1]}–${MONTHS[mOf(s.range.to) - 1]}`}>{s.label}<span>{n}</span></button>
              );
            })}
          </div>
          <div className="era-months">
            {ys.months.map((n, i) => (
              <button key={i} className={`era-month ${inRange(ym(year, i + 1)) ? "on" : ""}`} disabled={!n}
                onClick={(e) => pick({ from: ym(year, i + 1), to: ym(year, i + 1) }, e.shiftKey)} title={`${MONTHS_LONG[i]} ${year}: ${n} songs (Shift-click to stretch the selection)`}>
                <i style={{ height: `${(n / monthPeak) * 100}%` }} />
                <span>{MONTHS[i]}</span>
              </button>
            ))}
          </div>
        </section>
      )}

      {range && (
        <section className="genre-mixer" ref={mixer}>
          <div className="genre-mixer-head">
            <h2>{label}</h2>
            <span className="dim">{picked.albums.length} album{picked.albums.length === 1 ? "" : "s"} · {songCount.toLocaleString()} songs</span>
            <button className="icon-btn genre-mixer-x" onClick={() => setRange(null)} title="Clear the selection"><IClose size={14} /></button>
          </div>
          {partial && picked.loose > 0 && (
            <label className="check small">
              <input type="checkbox" checked={loose} onChange={(e) => setLoose(e.target.checked)} />
              Include {picked.loose} album{picked.loose === 1 ? "" : "s"} from {yOf(range.from) === yOf(range.to) ? yOf(range.from) : "those years"} whose month isn't known
            </label>
          )}
          <div className="era-covers">
            {picked.albums.slice(0, 24).map((a) => (
              <button key={a.id} className="era-cover" onClick={() => useApp.getState().go({ name: "album", id: a.id })} title={`${a.name} · ${a.artist} · ${a.m ? `${MONTHS[a.m - 1]} ` : ""}${a.y}`}>
                {a.cover ? <img src={coverUrl(a.cover, 96)} alt="" loading="lazy" /> : <span>{a.name.slice(0, 2)}</span>}
              </button>
            ))}
            {picked.albums.length > 24 && <span className="dim small">+{picked.albums.length - 24}</span>}
          </div>
          <div className="genre-mixer-actions">
            <button className="btn accent" disabled={busy || !picked.albums.length} onClick={play}
              title="Up to 300 songs from this period, in a smooth running order, mixed by Auto DJ"><IShuffle size={14} /> {busy ? "Building…" : "Play mix"}</button>
            <button className="btn" disabled={loadingSongs || !picked.albums.length} onClick={browse ? () => setBrowse(null) : openSongs}
              title="List the songs from this period in release order, to play, queue or load onto a deck">{loadingSongs ? "Loading…" : browse ? "Hide songs" : "Browse songs"}</button>
          </div>
        </section>
      )}

      {browse && (
        <section className="genre-songs">
          <div className="dim small">{browse.length.toLocaleString()} songs{picked.albums.length > 300 ? " (from the first 300 albums: narrow the period to see them all)" : ""}</div>
          <TrackTable songs={browse} />
        </section>
      )}
    </div>
  );
}
