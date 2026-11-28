import { useDeferredValue, useEffect, useMemo, useState } from "react";
import { cmd, sub } from "../lib/api";
import { useApp } from "../lib/store";
import { IMix, IShuffle } from "../components/Icons";

interface Genre { value: string; songCount: number; albumCount: number }

/** Focus ↔ Wide: how far from the chosen genre a mix may go (matches the backend's distances). */
const WIDTHS = [
  { label: "Just this genre", hint: "only songs tagged exactly this" },
  { label: "Close subgenres", hint: "its parent, children and sibling subgenres (Deep House → Tech House, House)" },
  { label: "Whole family", hint: "everything in the same family (Deep House → Techno, Trance, Drum & Bass…)" },
  { label: "Neighbouring styles", hint: "plus families that blend well with it (Electronic → Pop, Hip Hop)" },
  { label: "Anything", hint: "the whole library" },
];

export function Genres() {
  const focus = useApp((s) => s.player?.genre_focus ?? null);
  const [genres, setGenres] = useState<Genre[] | null>(null);
  const [info, setInfo] = useState<Record<string, [string, string | null]>>({});
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState("");
  const [seed, setSeed] = useState<string | null>(focus?.seed ?? null);
  const [width, setWidth] = useState(focus?.width ?? 1);
  const [dist, setDist] = useState<number[] | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let live = true;
    sub("getGenres")
      .then(async (r) => {
        const list: Genre[] = (r.genres?.genre ?? []).filter((g: Genre) => g.songCount > 0);
        const inf = await cmd.genreInfo(list.map((g) => g.value));
        if (!live) return;
        setInfo(inf);
        setGenres(list);
      })
      .catch((e) => live && setError(String(e)));
    return () => { live = false; };
  }, []);

  useEffect(() => {
    if (!seed || !genres) return setDist(null);
    let live = true;
    cmd.genreDistances(seed, genres.map((g) => g.value)).then((d) => live && setDist(d));
    return () => { live = false; };
  }, [seed, genres]);

  // Families in tree order, genres along the tree inside them.
  const q = useDeferredValue(filter.trim().toLowerCase());
  const families = useMemo(() => {
    if (!genres) return [];
    const by = new Map<string, Genre[]>();
    const sorted = [...genres].filter((g) => !q || g.value.toLowerCase().includes(q)).sort((a, b) => (info[a.value]?.[0] ?? "~").localeCompare(info[b.value]?.[0] ?? "~") || a.value.localeCompare(b.value));
    for (const g of sorted) {
      const f = info[g.value]?.[1] ?? "Other";
      if (!by.has(f)) by.set(f, []);
      by.get(f)!.push(g);
    }
    return [...by.entries()];
  }, [genres, info, q]);

  const matched = useMemo(() => {
    if (!genres || !dist) return [];
    return genres.map((g, i) => ({ g, d: dist[i] })).filter((x) => x.d <= width).sort((a, b) => a.d - b.d || b.g.songCount - a.g.songCount);
  }, [genres, dist, width]);
  const total = matched.reduce((n, x) => n + x.g.songCount, 0);

  const play = async () => {
    if (!seed) return;
    setBusy(true);
    try {
      const songs = await cmd.genreMix(seed, width);
      if (!songs.length) return useApp.getState().toast("No songs found for that mix");
      await cmd.playQueue(songs, 0);
      await cmd.setAuto(true);
      useApp.getState().toast(`${WIDTHS[width].label}: ${songs.length} songs from ${matched.length} genre${matched.length === 1 ? "" : "s"}; Auto DJ will keep to them`);
    } catch (e) {
      useApp.getState().toast(String(e));
    } finally {
      setBusy(false);
    }
  };

  if (error) return <div className="page"><p className="dim">Couldn't load genres: {error}</p></div>;
  if (!genres) return <div className="page"><p className="dim">Loading genres…</p></div>;
  return (
    <div className="page genres-page">
      <div className="page-head">
        <h1>Genres</h1>
        <span className="dim">{genres.length} genres</span>
        <div className="page-tools">
          <input className="input" placeholder="Find a genre…" value={filter} onChange={(e) => setFilter(e.target.value)} />
        </div>
      </div>

      {focus && (
        <div className="genre-focus">
          <IMix size={14} />
          <span>Auto DJ is keeping to <b>{focus.seed}</b> · {WIDTHS[focus.width]?.label.toLowerCase()} ({focus.genres.length} genre{focus.genres.length === 1 ? "" : "s"})</span>
          <button className="text-btn" onClick={() => cmd.clearGenreFocus()}>Stop</button>
        </div>
      )}

      {seed && (
        <section className="genre-mixer">
          <div className="genre-mixer-head">
            <h2>{seed}</h2>
            <span className="dim">{info[seed]?.[1] ?? "Not on the genre tree: matches by name"}</span>
          </div>
          <label className="genre-width">
            <span className="dim small">Focus</span>
            <input type="range" min={0} max={4} step={1} value={width} onChange={(e) => setWidth(+e.target.value)} />
            <span className="dim small">Wide</span>
          </label>
          <div className="genre-width-label"><b>{WIDTHS[width].label}</b> <span className="dim small">{WIDTHS[width].hint}</span></div>
          <div className="genre-chips">
            {matched.slice(0, 60).map(({ g, d }) => (
              <button key={g.value} className={`genre-chip d${d}`} title={`${g.songCount} songs`} onClick={() => setSeed(g.value)}>{g.value}<span>{g.songCount}</span></button>
            ))}
            {matched.length > 60 && <span className="dim small">+{matched.length - 60} more</span>}
          </div>
          <div className="genre-mixer-actions">
            <button className="btn accent" disabled={busy || !matched.length} onClick={play}><IShuffle size={14} /> {busy ? "Building…" : "Play mix"}</button>
            <span className="dim small">{matched.length} genre{matched.length === 1 ? "" : "s"} · {total.toLocaleString()} songs</span>
          </div>
        </section>
      )}

      {families.map(([fam, list]) => (
        <section key={fam} className="genre-family">
          <h3>{fam}</h3>
          <div className="genre-chips">
            {list.map((g) => (
              <button key={g.value} className={`genre-chip ${g.value === seed ? "on" : ""}`} onClick={() => setSeed(g.value)}>{g.value}<span>{g.songCount}</span></button>
            ))}
          </div>
        </section>
      ))}
    </div>
  );
}
