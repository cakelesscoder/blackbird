import { useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import { cmd, sub } from "../lib/api";
import { useApp } from "../lib/store";
import { IClose, IMix, IShuffle } from "../components/Icons";
import { LEAVE_GENRE_TIP } from "../components/GenreFocusChip";

interface Genre { value: string; songCount: number; albumCount: number }

/** Focus ↔ Wide: how far from the chosen genre a mix may go (matches the backend's distances). */
const WIDTHS = [
  { label: "Just this genre", hint: "only songs tagged exactly this" },
  { label: "Close subgenres", hint: "its parent, children and sibling subgenres (Deep House → Tech House, House)" },
  { label: "Whole family", hint: "everything in the same family (Deep House → Techno, Trance, Drum & Bass…)" },
  { label: "Neighbouring styles", hint: "plus families that blend well with it (Electronic → Pop, Hip Hop)" },
  { label: "Anything", hint: "the whole library" },
];
/** How a matched genre relates to the chosen one, by distance. */
const DIST = ["same genre", "close subgenre", "same family", "neighbouring style", "far"];

const lastSeed = () => localStorage.getItem("deckify-genre-seed");
const lastWidth = () => {
  const w = Number(localStorage.getItem("deckify-genre-width") ?? 1);
  return Number.isInteger(w) && w >= 0 && w <= 4 ? w : 1;
};

export function Genres() {
  const focus = useApp((s) => s.player?.genre_focus ?? null);
  const radio = useApp((s) => s.player?.radio ?? true);
  const routeSeed = useApp((s) => (s.route.name === "genres" ? s.route.seed : undefined));
  const [genres, setGenres] = useState<Genre[] | null>(null);
  const [info, setInfo] = useState<Record<string, [string, string | null]>>({});
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState("");
  const [seed, setSeed] = useState<string | null>(routeSeed ?? focus?.seed ?? lastSeed());
  const [width, setWidth] = useState(focus && (!routeSeed || routeSeed === focus.seed) ? focus.width : lastWidth());
  const [dist, setDist] = useState<number[] | null>(null);
  const [distError, setDistError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [built, setBuilt] = useState<number | null>(null);
  const mixer = useRef<HTMLElement>(null);
  useEffect(() => { if (routeSeed) setSeed(routeSeed); }, [routeSeed]);
  useEffect(() => {
    if (seed) localStorage.setItem("deckify-genre-seed", seed);
    else localStorage.removeItem("deckify-genre-seed");
    localStorage.setItem("deckify-genre-width", String(width));
  }, [seed, width]);
  // Picking a genre further down the page: bring the mixer into view.
  useEffect(() => {
    if (!seed) return;
    const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    mixer.current?.scrollIntoView({ behavior: reduce ? "auto" : "smooth", block: "nearest" });
    setBuilt(null);
  }, [seed]);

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
    setDist(null);
    setDistError(null);
    if (!seed || !genres) return;
    let live = true;
    cmd.genreDistances(seed, genres.map((g) => g.value))
      .then((d) => live && setDist(d))
      .catch((e) => live && setDistError(String(e)));
    return () => { live = false; };
  }, [seed, genres]);

  // Families in tree order, genres along the tree inside them.
  const q = useDeferredValue(filter.trim().toLowerCase());
  const families = useMemo(() => {
    if (!genres) return [];
    const by = new Map<string, Genre[]>();
    const sorted = [...genres].filter((g) => !q || g.value.toLowerCase().includes(q)).sort((a, b) => { const x = info[a.value]?.[0] ?? "~", y = info[b.value]?.[0] ?? "~"; return (x < y ? -1 : x > y ? 1 : 0) || a.value.localeCompare(b.value); });
    for (const g of sorted) {
      const f = info[g.value]?.[1] ?? "Other";
      if (!by.has(f)) by.set(f, []);
      by.get(f)!.push(g);
    }
    // Tags that aren't on the tree go last.
    return [...by.entries()].sort((x, y) => +(x[0] === "Other") - +(y[0] === "Other"));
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
      // Builds the mix in a smooth running order, plays it with Auto DJ on and sets the focus.
      const songs = await cmd.genreMix(seed, width);
      if (!songs.length) return useApp.getState().toast("No songs found for that mix");
      setBuilt(songs.length);
      useApp.getState().toast(`${WIDTHS[width].label}: ${songs.length} songs from ${matched.length} genre${matched.length === 1 ? "" : "s"}${radio ? ", then Auto DJ's radio keeps to these genres" : ""}`);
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
          <button className="text-btn" onClick={() => cmd.clearGenreFocus()} title={LEAVE_GENRE_TIP}>Leave genre</button>
        </div>
      )}

      {seed && (
        <section className="genre-mixer" ref={mixer}>
          <div className="genre-mixer-head">
            <h2>{seed}</h2>
            <span className="dim">{info[seed]?.[1] ?? "Not on the genre tree: matches by name"}</span>
            <button className="icon-btn genre-mixer-x" onClick={() => setSeed(null)} title="Deselect this genre"><IClose size={14} /></button>
          </div>
          <label className="genre-width">
            <span className="dim small">Focus</span>
            <input type="range" className="slider" min={0} max={4} step={1} value={width} onChange={(e) => setWidth(+e.target.value)}
              style={{ ["--p" as string]: `${(width / 4) * 100}%` }} aria-valuetext={WIDTHS[width].label} title={`${WIDTHS[width].label}: ${WIDTHS[width].hint}`} />
            <span className="dim small">Wide</span>
          </label>
          <div className="genre-width-label"><b>{WIDTHS[width].label}</b> <span className="dim small">{WIDTHS[width].hint}</span></div>
          <div className="genre-chips">
            {distError ? <span className="error small">Couldn't find related genres: {distError}</span>
              : !dist ? <span className="dim small">Finding related genres…</span>
              : matched.slice(0, 60).map(({ g, d }) => (
                <button key={g.value} className={`genre-chip d${d}`} title={`${g.songCount} songs · ${DIST[d] ?? DIST[4]}`} onClick={() => setSeed(g.value)}>{g.value}<span>{g.songCount}</span></button>
              ))}
            {matched.length > 60 && <span className="dim small">+{matched.length - 60} more</span>}
          </div>
          <div className="genre-mixer-actions">
            <button className="btn accent" disabled={busy || !matched.length} onClick={play}><IShuffle size={14} /> {busy ? "Building…" : "Play mix"}</button>
            <span className="dim small">{matched.length} genre{matched.length === 1 ? "" : "s"} · {total.toLocaleString()} songs</span>
          </div>
          {!radio && (
            <div className="genre-radio-hint dim small">
              <span>Radio is off: the mix stops after {built != null ? `these ${built} songs` : "its songs"}.</span>
              <button className="text-btn" onClick={() => cmd.setRadio(true)} title="When the queue runs out, Auto DJ carries on with songs from these genres">Turn radio on</button>
            </div>
          )}
        </section>
      )}

      {!genres.length && <p className="dim">No genres yet: tag your songs with genres on the server and they'll show up here.</p>}
      {genres.length > 0 && !families.length && <p className="dim">No genres match “{filter.trim()}”.</p>}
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
