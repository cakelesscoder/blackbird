import { useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import { Album, Artist, cmd, playShuffled, Playlist, Song, startRadio, sub } from "../lib/api";
import { mixIntoQueue, useApp } from "../lib/store";
import { coverUrl, fmtBytes, fmtDuration } from "../lib/util";
import { TrackTable } from "../components/TrackTable";
import { IAlbum, IDownload, IMix, IPlay, IShuffle, ITrash } from "../components/Icons";
import { getAlbum, getArtist, isLocal, local } from "../lib/source";
import { playlists, promptText } from "../lib/playlists";
import { ArtistLink } from "../components/Links";
import { MetaFixDialog } from "../components/MetaFix";
import { TempoCheckDialog } from "../components/TempoCheck";
import { QualityBadge } from "../components/QualityBadge";
import { CoverFlow } from "../components/CoverFlow";

function useAsync<T>(f: () => Promise<T>, deps: unknown[]): { data: T | null; error: string | null; loading: boolean } {
  const [st, set] = useState<{ data: T | null; error: string | null; loading: boolean }>({ data: null, error: null, loading: true });
  useEffect(() => {
    let live = true;
    set((s) => ({ ...s, loading: true, error: null }));
    f().then(
      (data) => live && set({ data, error: null, loading: false }),
      (e) => live && set({ data: null, error: String(e), loading: false }),
    );
    return () => { live = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);
  return st;
}

const Loading = ({ error }: { error?: string | null }) =>
  error ? <div className="empty-note error">{error}</div> : <div className="empty-note"><span className="spinner" /> Loading…</div>;

// ---------------- menus ----------------

export const albumMenu = (e: React.MouseEvent, a: Album) =>
  useApp.setState({ menu: { x: e.clientX, y: e.clientY, songs: [], album: { id: a.id, name: a.name, artistId: a.artistId, starred: a.starred } } });
export const artistMenu = (e: React.MouseEvent, a: { id: string; name: string }) =>
  useApp.setState({ menu: { x: e.clientX, y: e.clientY, songs: [], artist: { id: a.id, name: a.name } } });
export const playlistMenu = (e: React.MouseEvent, p: { id: string; name: string }) =>
  useApp.setState({ menu: { x: e.clientX, y: e.clientY, songs: [], playlist: { id: p.id, name: p.name } } });

// ---------------- DJ: detect BPM / key for a list ----------------

/** In DJ mode: detect BPM and key for these songs in the background (fills the list columns). */
export function AnalyseButton({ songs }: { songs: Song[] | (() => Promise<Song[]>) }) {
  const dj = useApp((s) => s.player?.dj_mode ?? false);
  const known = useApp((s) => s.player?.track_info);
  if (!dj) return null;
  const list = Array.isArray(songs) ? songs : null;
  const missing = list ? list.filter((s) => !known?.[s.id]).length : null;
  return (
    <>
    <button className="btn" title="Detect BPM and key for these tracks in the background (downloads each one once; results are saved)"
      onClick={async () => {
        const all = Array.isArray(songs) ? songs : await songs();
        await cmd.analyseSongs(all);
        useApp.getState().toast(`Analysing ${all.length} tracks for BPM and key…`);
      }}>
      ♩ Analyse BPM &amp; key{missing != null && list && list.length > 1 ? ` (${list.length})` : ""}
    </button>
    <TempoCheckButton songs={songs} />
    </>
  );
}

/** Next to "Analyse BPM & key": rate these songs' borderline tempos by ear. */
function TempoCheckButton({ songs }: { songs: Song[] | (() => Promise<Song[]>) }) {
  const [open, setOpen] = useState<Song[] | null>(null);
  return (
    <>
      <button className="btn" title="Some tempos can be counted two ways (81 or 162?). Hear a click at each likely tempo for these songs and pick the one that matches the beat: your answer becomes the song's BPM"
        onClick={async () => setOpen(Array.isArray(songs) ? songs : await songs())}>
        ♩? Check tempos by ear
      </button>
      {open && <TempoCheckDialog songs={open} onClose={() => setOpen(null)} />}
    </>
  );
}

/** Progress of background BPM / key analysis (top bar). */
export function AnalysePill() {
  const a = useApp((s) => s.analysing);
  if (!a || !a.total) return null;
  return (
    <div className="analyse-pill" title={a.current ? `Now: ${a.current}` : ""}>
      <span className="spinner" />
      <span>Analysing {Math.min(a.done + 1, a.total)}/{a.total}{a.failed ? ` · ${a.failed} failed` : ""}</span>
      <button className="text-btn" onClick={() => cmd.analyseCancel()}>Stop</button>
    </div>
  );
}

// ---------------- album grid ----------------

export function AlbumCard({ a }: { a: Album }) {
  const go = useApp((s) => s.go);
  const play = async (e: React.MouseEvent) => {
    e.stopPropagation();
    const al = await getAlbum(a.id);
    cmd.playQueue(al.song ?? [], 0);
  };
  return (
    <div className="card" onClick={() => go({ name: "album", id: a.id })}
      onContextMenu={(e) => { e.preventDefault(); albumMenu(e, a); }}>
      <div className="card-art">
        {a.coverArt ? <img src={coverUrl(a.coverArt, 300)} alt="" loading="lazy" /> : <div className="art-ph" />}
        <button className="card-play" title="Play" onClick={play}><IPlay size={16} /></button>
      </div>
      <div className="card-title" title={a.name}>{a.name}</div>
      <div className="card-sub"><ArtistLink id={a.artistId} name={a.artist} />{a.year ? ` · ${a.year}` : ""}</div>
    </div>
  );
}

function AlbumRow({ title, type }: { title: string; type: string }) {
  const { data, error } = useAsync(() => sub("getAlbumList2", { type, size: 20 }).then((r) => (r.albumList2?.album ?? []) as Album[]), [type]);
  const go = useApp((s) => s.go);
  return (
    <section className="shelf">
      <div className="shelf-head">
        <h2>{title}</h2>
        <button className="text-btn" onClick={() => go({ name: "albums" })}>See all</button>
      </div>
      {data ? <div className="shelf-row">{data.map((a) => <AlbumCard key={a.id} a={a} />)}</div> : <Loading error={error} />}
    </section>
  );
}

export function Home() {
  const user = useApp((s) => s.session?.user);
  const hour = new Date().getHours();
  const greet = hour < 12 ? "Good morning" : hour < 18 ? "Good afternoon" : "Good evening";
  const mix = async () => {
    const r = await sub("getRandomSongs", { size: 100 });
    // Analysed songs come back in a smooth running order (tempo, key, artist variety).
    const songs = await cmd.flowOrder(r.randomSongs?.song ?? []);
    cmd.playQueue(songs, 0);
  };
  return (
    <div className="page">
      <div className="page-head">
        <h1>{greet}{user ? `, ${user}` : ""}</h1>
        <button className="btn accent" onClick={mix}><IShuffle size={14} /> Random mix</button>
      </div>
      <AlbumRow title="Recently played" type="recent" />
      <AlbumRow title="Recently added" type="newest" />
      <AlbumRow title="Most played" type="frequent" />
      <AlbumRow title="Rediscover" type="random" />
    </div>
  );
}

const SORTS: Record<string, string> = {
  alphabeticalByName: "Name",
  alphabeticalByArtist: "Artist",
  newest: "Recently added",
  recent: "Recently played",
  frequent: "Most played",
  random: "Random",
  byYear: "Year",
};

export function Albums() {
  const [sort, setSort] = useState("alphabeticalByName");
  const [albums, setAlbums] = useState<Album[]>([]);
  const [done, setDone] = useState(false);
  const busy = useRef(false);
  const loaded = useRef(0);
  const sentinel = useRef<HTMLDivElement>(null);
  const [shelf, setShelf] = useState(() => localStorage.getItem("deckify-albums-shelf") !== "off");
  const [shelfSize, setShelfSize] = useState(() => Number(localStorage.getItem("deckify-albums-shelf-size")) || 230);
  useEffect(() => { localStorage.setItem("deckify-albums-shelf", shelf ? "on" : "off"); }, [shelf]);
  useEffect(() => { localStorage.setItem("deckify-albums-shelf-size", String(shelfSize)); }, [shelfSize]);

  const load = async (reset = false) => {
    if (busy.current) return;
    busy.current = true;
    // From a ref: the shelf can call this from an older render, whose `albums` is stale.
    const offset = reset ? 0 : loaded.current;
    const params: Record<string, string | number> = { type: sort, size: 120, offset };
    if (sort === "byYear") Object.assign(params, { fromYear: 3000, toYear: 0 });
    const r = await sub("getAlbumList2", params).catch(() => null);
    const list: Album[] = r?.albumList2?.album ?? [];
    loaded.current = offset + list.length;
    setAlbums((prev) => (reset ? list : [...prev, ...list]));
    setDone(list.length < 120);
    busy.current = false;
  };
  useEffect(() => { setAlbums([]); setDone(false); load(true); }, [sort]); // eslint-disable-line

  useEffect(() => {
    const el = sentinel.current;
    if (!el) return;
    const io = new IntersectionObserver((e) => e[0].isIntersecting && !done && load());
    io.observe(el);
    return () => io.disconnect();
  });

  return (
    <div className="page">
      <div className="page-head">
        <h1>Albums</h1>
        <select value={sort} onChange={(e) => setSort(e.target.value)}>
          {Object.entries(SORTS).map(([k, v]) => <option key={k} value={k}>{v}</option>)}
        </select>
        <button className={`icon-btn ${shelf ? "on" : ""}`} title={shelf ? "Hide the album shelf" : "Show the album shelf"} onClick={() => setShelf(!shelf)}><IAlbum size={16} /></button>
        {shelf && (
          <label className="size-ctl" title="Shelf size">
            <span className="size-dot small" />
            <input type="range" className="slider" min={140} max={380} step={10} value={shelfSize} onChange={(e) => setShelfSize(Number(e.target.value))}
              style={{ ["--p" as string]: `${((shelfSize - 140) / 240) * 100}%` }} />
            <span className="size-dot" />
          </label>
        )}
      </div>
      {shelf && albums.length > 0 && <CoverFlow albums={albums} size={shelfSize} resetKey={sort} more={() => !done && load()} onClose={() => setShelf(false)} />}
      <div className="grid">{albums.map((a) => <AlbumCard key={a.id} a={a} />)}</div>
      {!done && <div ref={sentinel}><Loading /></div>}
    </div>
  );
}

/** An artist as a card: round photo (or their initials), name, album count. */
export function ArtistCard({ a, letter }: { a: Artist; letter?: string }) {
  const go = useApp((s) => s.go);
  const play = async (e: React.MouseEvent) => {
    e.stopPropagation();
    const ar = await getArtist(a.id);
    const albums = await Promise.all((ar.album ?? []).map((al) => getAlbum(al.id)));
    const songs = albums.flatMap((al) => (al.song ?? []) as Song[]);
    if (songs.length) await playShuffled(songs);
  };
  return (
    <div className="card artist-card" data-letter={letter} onClick={() => go({ name: "artist", id: a.id })}
      onContextMenu={(e) => { e.preventDefault(); artistMenu(e, a); }}>
      <div className="card-art round">
        {a.coverArt ? <img src={coverUrl(a.coverArt, 300)} alt="" loading="lazy" /> : <ArtistInitials name={a.name} />}
        <button className="card-play" title="Shuffle everything by them" onClick={play}><IShuffle size={15} /></button>
      </div>
      <div className="card-title" title={a.name}>{a.name}</div>
      {a.albumCount != null && <div className="card-sub">{a.albumCount} album{a.albumCount === 1 ? "" : "s"}</div>}
    </div>
  );
}

export function Artists() {
  const { data, error } = useAsync(
    () => sub("getArtists").then((r) => (r.artists?.index ?? []) as { name: string; artist: Artist[] }[]),
    [],
  );
  const [filter, setFilter] = useState("");
  const [sort, setSort] = useState<"az" | "albums">(() => (localStorage.getItem("deckify-artists-sort") as "albums" | null) ?? "az");
  const [view, setView] = useState<"cards" | "list">(() => (localStorage.getItem("deckify-artists-view") as "list" | null) ?? "cards");
  const [size, setSize] = useState(() => Number(localStorage.getItem("deckify-artists-size")) || 130);
  useEffect(() => { localStorage.setItem("deckify-artists-sort", sort); }, [sort]);
  useEffect(() => { localStorage.setItem("deckify-artists-view", view); }, [view]);
  useEffect(() => { localStorage.setItem("deckify-artists-size", String(size)); }, [size]);
  // Big libraries: typing stays instant, the list catches up. (Hooks stay above the early return.)
  const f = useDeferredValue(filter).toLowerCase();
  if (!data) return <div className="page"><Loading error={error} /></div>;
  const groups = data
    .map((idx) => ({ name: idx.name, list: idx.artist.filter((a) => !f || a.name.toLowerCase().includes(f)) }))
    .filter((g) => g.list.length);
  const total = groups.reduce((n, g) => n + g.list.length, 0);
  const flat = sort === "albums"
    ? [{ name: "", list: groups.flatMap((g) => g.list).sort((x, y) => (y.albumCount ?? 0) - (x.albumCount ?? 0) || x.name.localeCompare(y.name)) }]
    : groups;
  return (
    <div className="page" style={{ "--artist-size": `${size}px` } as React.CSSProperties}>
      <div className="page-head">
        <h1>Artists</h1>
        <span className="dim">{total}</span>
        <input className="input" placeholder="Filter…" value={filter} onChange={(e) => setFilter(e.target.value)} />
        <div className="seg mini">
          <button className={sort === "az" ? "on" : ""} onClick={() => setSort("az")}>A–Z</button>
          <button className={sort === "albums" ? "on" : ""} onClick={() => setSort("albums")}>Most albums</button>
        </div>
        <div className="seg mini">
          <button className={view === "cards" ? "on" : ""} onClick={() => setView("cards")}>Cards</button>
          <button className={view === "list" ? "on" : ""} onClick={() => setView("list")}>List</button>
        </div>
        {view === "cards" && (
          <label className="size-ctl" title="Card size">
            <span className="size-dot small" />
            <input type="range" className="slider" min={90} max={220} step={5} value={size} onChange={(e) => setSize(Number(e.target.value))}
              style={{ ["--p" as string]: `${((size - 90) / 130) * 100}%` }} />
            <span className="size-dot" />
          </label>
        )}
      </div>
      {!total && <div className="empty-note">No artists match “{filter}”.</div>}
      <div className={`artists-az ${sort === "az" && groups.length > 1 ? "" : "no-bar"}`}>
        <div className={view === "cards" ? "grid artist-grid" : "artist-rows"}>
          {flat.flatMap((g) => [
            ...(g.name ? [<h3 key={`l-${g.name}`} id={`artists-${g.name}`} data-letter={g.name} className="letter-head">{g.name}</h3>] : []),
            ...g.list.map((a) => (view === "cards" ? <ArtistCard key={a.id} a={a} letter={g.name} /> : <ArtistRow key={a.id} a={a} letter={g.name} />)),
          ])}
        </div>
        {sort === "az" && groups.length > 1 && <JumpBar letters={groups.map((g) => g.name)} />}
      </div>
    </div>
  );
}

/** An artist as a list row: photo (or initials), name, album count. */
function ArtistRow({ a, letter }: { a: Artist; letter?: string }) {
  const go = useApp((s) => s.go);
  return (
    <button className="artist-row" data-letter={letter} onClick={() => go({ name: "artist", id: a.id })}
      onContextMenu={(e) => { e.preventDefault(); artistMenu(e, a); }}>
      {a.coverArt ? <img src={coverUrl(a.coverArt, 80)} alt="" loading="lazy" /> : <ArtistInitials name={a.name} />}
      <span className="name">{a.name}</span>
      {a.albumCount != null && <span className="dim small">{a.albumCount} album{a.albumCount === 1 ? "" : "s"}</span>}
    </button>
  );
}

function ArtistInitials({ name }: { name: string }) {
  const initials = name.replace(/^the\s+/i, "").split(/\s+/).filter(Boolean).slice(0, 2).map((w) => [...w][0]).join("").toUpperCase();
  const hue = [...name].reduce((h, c) => (h * 31 + c.charCodeAt(0)) % 360, 7);
  return <div className="artist-initials" style={{ background: `hsl(${hue} 35% 30%)` }}><span>{initials || "?"}</span></div>;
}

/**
 * The A–Z bar down the side: a highlight follows the letter you're looking at, letters
 * magnify under the pointer, and pressing and dragging along it scrubs through the
 * letters (with a big letter bubble). Landing on a letter flashes its header and its
 * artists arrive with a small staggered animation.
 */
function JumpBar({ letters }: { letters: string[] }) {
  const bar = useRef<HTMLElement | null>(null);
  const [active, setActive] = useState(letters[0]);
  const [drag, setDrag] = useState<string | null>(null);
  const [pill, setPill] = useState<{ top: number; height: number } | null>(null);
  const lock = useRef(0);

  // Which letter is at the top of the view.
  useEffect(() => {
    const scroller = bar.current?.closest(".main-scroll") as HTMLElement | null;
    if (!scroller) return;
    const onScroll = () => {
      if (performance.now() < lock.current) return;
      const top = scroller.getBoundingClientRect().top + 24;
      let cur = letters[0];
      for (const h of scroller.querySelectorAll<HTMLElement>(".letter-head")) {
        if (h.getBoundingClientRect().top <= top) cur = h.dataset.letter ?? cur;
        else break;
      }
      setActive(cur);
    };
    onScroll();
    scroller.addEventListener("scroll", onScroll, { passive: true });
    return () => scroller.removeEventListener("scroll", onScroll);
  }, [letters.join()]);

  // The highlight slides to the active letter's button.
  useEffect(() => {
    const b = bar.current?.querySelector<HTMLElement>(`button[data-l="${CSS.escape(drag ?? active)}"]`);
    if (b) setPill({ top: b.offsetTop, height: b.offsetHeight });
  }, [active, drag, letters.join()]);

  const land = (letter: string, smooth: boolean) => {
    const h = document.getElementById(`artists-${letter}`);
    if (!h) return;
    setActive(letter);
    // Hold the highlight on the chosen letter while the smooth scroll travels.
    lock.current = performance.now() + (smooth ? 700 : 150);
    h.scrollIntoView({ behavior: smooth ? "smooth" : "auto", block: "start" });
    h.classList.remove("flash");
    void h.offsetWidth;
    h.classList.add("flash");
    let i = 0;
    for (const el of document.querySelectorAll<HTMLElement>(`[data-letter="${CSS.escape(letter)}"]:not(.letter-head)`)) {
      el.classList.remove("arrive");
      void el.offsetWidth;
      el.style.animationDelay = `${Math.min(i++, 12) * 28}ms`;
      el.classList.add("arrive");
    }
  };

  const letterAt = (y: number) => {
    const bs = [...(bar.current?.querySelectorAll<HTMLElement>("button") ?? [])];
    const hit = bs.find((b) => { const r = b.getBoundingClientRect(); return y >= r.top && y < r.bottom; });
    if (hit) return hit.dataset.l!;
    if (!bs.length) return null;
    return y < bs[0].getBoundingClientRect().top ? bs[0].dataset.l! : bs[bs.length - 1].dataset.l!;
  };

  const onDown = (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const el = bar.current!;
    try { el.setPointerCapture(e.pointerId); } catch { /* synthetic */ }
    let last: string | null = null;
    const at = (y: number, smooth: boolean) => {
      const l = letterAt(y);
      if (l && l !== last) {
        last = l;
        setDrag(l);
        land(l, smooth);
      }
    };
    at(e.clientY, true);
    const mv = (ev: PointerEvent) => at(ev.clientY, false);
    const up = () => {
      el.removeEventListener("pointermove", mv);
      el.removeEventListener("pointerup", up);
      el.removeEventListener("pointercancel", up);
      setDrag(null);
    };
    el.addEventListener("pointermove", mv);
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
  };

  return (
    <nav ref={bar} className={`letter-bar ${drag ? "dragging" : ""}`} aria-label="Jump to letter" onPointerDown={onDown}
      style={{ height: `min(calc(100vh - 230px), ${letters.length * 24 + 8}px)` }}>
      {pill && <span className="letter-pill" style={{ transform: `translateY(${pill.top}px)`, height: pill.height }} />}
      {letters.map((l) => (
        <button key={l} data-l={l} className={(drag ?? active) === l ? "on" : ""}>{l === "[Unknown]" ? "?" : l}</button>
      ))}
      {drag && pill && <span className="letter-bubble" style={{ top: pill.top + pill.height / 2 }}>{drag === "[Unknown]" ? "?" : drag}</span>}
    </nav>
  );
}

export function ArtistView({ id }: { id: string }) {
  const { data, error } = useAsync(() => getArtist(id), [id]);
  const top = useAsync(
    () => (data && !isLocal(id) ? sub("getTopSongs", { artist: data.name, count: 10 }).then((r) => (r.topSongs?.song ?? []) as Song[]) : Promise.resolve([] as Song[])),
    [data?.name],
  );
  const [mode, setMode] = useState<"discography" | "grid">(() => (localStorage.getItem("deckify-artist-view") as "grid" | null) ?? "discography");
  const [newest, setNewest] = useState(() => localStorage.getItem("deckify-artist-order") === "newest");
  useEffect(() => { localStorage.setItem("deckify-artist-view", mode); }, [mode]);
  useEffect(() => { localStorage.setItem("deckify-artist-order", newest ? "newest" : "oldest"); }, [newest]);
  // Every album's tracks, for the discography view and Play all.
  const full = useAsync(
    () => (data ? Promise.all((data.album ?? []).map((a) => getAlbum(a.id))) : Promise.resolve([] as Album[])),
    [data?.id],
  );
  if (!data) return <div className="page"><Loading error={error} /></div>;
  const order = (x: Album, y: Album) => ((x.year ?? 9999) - (y.year ?? 9999) || x.name.localeCompare(y.name)) * (newest ? -1 : 1);
  const albums = [...(data.album ?? [])].sort(order);
  const fullAlbums = full.data ? [...full.data].sort(order) : null;
  const playAll = async (shuffle: boolean) => {
    const all = (fullAlbums ?? (await Promise.all(albums.map((a) => getAlbum(a.id))))).flatMap((al) => (al.song ?? []) as Song[]);
    if (shuffle) await playShuffled(all);
    else cmd.playQueue(all, 0);
  };
  const radio = async () => {
    // Seeded from their top tracks when the server knows them, else anything of theirs.
    const seeds = top.data?.length ? top.data.slice(0, 8) : (fullAlbums ?? (await Promise.all(albums.slice(0, 6).map((a) => getAlbum(a.id))))).flatMap((al) => (al.song ?? []) as Song[]);
    if (!seeds.length) return;
    await startRadio(seeds, useApp.getState().player?.radio ?? false);
    useApp.getState().toast(`${data.name} radio: building a station of them and similar artists`);
  };
  const years = albums.map((a) => a.year).filter(Boolean) as number[];
  const span = years.length ? (Math.min(...years) === Math.max(...years) ? `${years[0]}` : `${Math.min(...years)}–${Math.max(...years)}`) : "";
  const trackCount = full.data?.reduce((n, a) => n + (a.song?.length ?? 0), 0);
  return (
    <div className="page">
      <div className="hero" onContextMenu={(e) => { e.preventDefault(); artistMenu(e, data); }}>
        {data.coverArt && <div className="hero-bg" style={{ backgroundImage: `url(${coverUrl(data.coverArt, 300)})` }} />}
        {data.coverArt ? <img className="hero-art round" src={coverUrl(data.coverArt, 400)} alt="" /> : <div className="hero-art round ph" />}
        <div className="hero-meta">
          <div className="eyebrow">Artist</div>
          <h1>{data.name}</h1>
          <div className="dim">{albums.length} albums{trackCount ? ` · ${trackCount} tracks` : ""}{span ? ` · ${span}` : ""}</div>
          <div className="hero-actions">
            <button className="btn accent" onClick={() => playAll(false)}><IPlay size={14} /> Play</button>
            <button className="btn" onClick={() => playAll(true)}><IShuffle size={14} /> Shuffle</button>
            <button className="btn" onClick={radio} title="A few of their best-known songs, then Auto DJ carries on with similar artists"><IMix size={14} /> Radio</button>
            <AnalyseButton songs={async () => (fullAlbums ?? (await Promise.all(albums.map((a) => getAlbum(a.id))))).flatMap((al) => al.song ?? [])} />
          </div>
        </div>
      </div>
      {top.data && top.data.length > 0 && (
        <section className="shelf">
          <div className="shelf-head"><h2>Top tracks</h2></div>
          <TrackTable songs={top.data} showArtist={false} />
        </section>
      )}
      <section className="shelf">
        <div className="shelf-head">
          <h2>{mode === "discography" ? "Discography" : "Albums"}</h2>
          <div className="shelf-tools">
            <div className="seg mini">
              <button className={!newest ? "on" : ""} onClick={() => setNewest(false)}>Oldest first</button>
              <button className={newest ? "on" : ""} onClick={() => setNewest(true)}>Newest first</button>
            </div>
            <div className="seg mini">
              <button className={mode === "discography" ? "on" : ""} onClick={() => setMode("discography")}>Albums + tracks</button>
              <button className={mode === "grid" ? "on" : ""} onClick={() => setMode("grid")}>Grid</button>
            </div>
          </div>
        </div>
        {mode === "grid" ? (
          <div className="grid">{albums.map((a) => <AlbumCard key={a.id} a={a} />)}</div>
        ) : !fullAlbums ? (
          <Loading error={full.error} />
        ) : (
          <div className="disco">
            {fullAlbums.map((a) => <DiscoAlbum key={a.id} a={a} />)}
          </div>
        )}
      </section>
    </div>
  );
}

/** One release in an artist's discography: cover and details beside its track list. */
function DiscoAlbum({ a }: { a: Album }) {
  const go = useApp((s) => s.go);
  const songs = a.song ?? [];
  return (
    <div className="disco-album">
      <div className="disco-side" onContextMenu={(e) => { e.preventDefault(); albumMenu(e, a); }}>
        <div className="disco-art" onClick={() => go({ name: "album", id: a.id })}>
          {a.coverArt ? <img src={coverUrl(a.coverArt, 300)} alt="" loading="lazy" /> : <div className="art-ph" />}
          <button className="card-play" title="Play" onClick={(e) => { e.stopPropagation(); cmd.playQueue(songs, 0); }}><IPlay size={16} /></button>
        </div>
        <div className="disco-year">{a.year ?? ""}</div>
        <a className="disco-name" onClick={() => go({ name: "album", id: a.id })}>{a.name}</a>
        <div className="dim small">{songs.length} tracks · {fmtDuration(a.duration)}</div>
      </div>
      <div className="disco-tracks">
        <TrackTable songs={songs} showAlbum={false} showArtist={songs.some((s) => s.artist && s.artist !== a.artist)} numbered="track" discs />
      </div>
    </div>
  );
}

function DownloadButton({ songs }: { songs: Song[] }) {
  const downloads = useApp((s) => s.downloads);
  const progress = useApp((s) => s.progress);
  const toast = useApp((s) => s.toast);
  const have = songs.filter((s) => downloads.has(s.id)).length;
  const pending = songs.filter((s) => progress.some((p) => p.id === s.id && p.state !== "error" && p.state !== "done")).length;
  if (songs.length && have === songs.length) {
    return (
      <button className="btn" title="Downloaded; click to remove" onClick={async () => {
        for (const s of songs) await cmd.deleteDownload(s.id);
        useApp.getState().refreshDownloads();
        toast("Removed downloads");
      }}><IDownload size={14} /> Downloaded</button>
    );
  }
  return (
    <button className="btn" disabled={pending > 0} onClick={() => cmd.downloadSongs(songs).then(() => toast(`Downloading ${songs.length - have} tracks`))}>
      <IDownload size={14} /> {pending > 0 ? `Downloading ${have}/${songs.length}` : have > 0 ? `Download rest (${songs.length - have})` : "Download"}
    </button>
  );
}

export function AlbumView({ id }: { id: string }) {
  const go = useApp((s) => s.go);
  const { data, error } = useAsync(() => getAlbum(id), [id]);
  const [fixing, setFixing] = useState(false);
  if (!data) return <div className="page"><Loading error={error} /></div>;
  const songs = data.song ?? [];
  return (
    <div className="page">
      <div className="hero">
        {data.coverArt && <div className="hero-bg" style={{ backgroundImage: `url(${coverUrl(data.coverArt, 300)})` }} />}
        {data.coverArt ? <img className="hero-art" src={coverUrl(data.coverArt, 500)} alt="" /> : <div className="hero-art ph" />}
        <div className="hero-meta">
          <div className="eyebrow album-eyebrow">Album <QualityBadge songs={songs} /></div>
          <h1>{data.name}</h1>
          <div>
            {data.artistId ? <a onClick={() => go({ name: "artist", id: data.artistId! })}>{data.artist}</a> : data.artist}
            <span className="dim"> · {data.year ?? ""} · {songs.length} tracks · {fmtDuration(data.duration)}</span>
          </div>
          <div className="hero-actions">
            <button className="btn accent" onClick={() => cmd.playQueue(songs, 0)}><IPlay size={14} /> Play</button>
            <button className="btn" onClick={() => playShuffled(songs)}><IShuffle size={14} /> Shuffle</button>
            <button className="btn" disabled={!songs.length} title="A few songs from this album, then Auto DJ carries on with similar music"
              onClick={async () => { await startRadio(songs, useApp.getState().player?.radio ?? false); useApp.getState().toast(`${data.name} radio: building a station of similar music`); }}>
              <IMix size={14} /> Radio
            </button>
            <button className="btn" onClick={() => cmd.queueAdd(songs)}>Add to queue</button>
            <button className="btn" onClick={() => mixIntoQueue(songs)} title="Spread these songs through the rest of the queue">Mix into queue</button>
            {!isLocal(id) && <DownloadButton songs={songs} />}
            <AnalyseButton songs={songs} />
            {!isLocal(id) && <button className="btn" onClick={() => setFixing(true)} title="Compare this album with MusicBrainz and fix its tags, dates, genres and cover in the files">Fix metadata</button>}
          </div>
        </div>
      </div>
      {fixing && <MetaFixDialog albumId={id} onClose={() => setFixing(false)} />}
      <TrackTable songs={songs} showAlbum={false} numbered="track" discs />
    </div>
  );
}

export function Playlists() {
  const go = useApp((s) => s.go);
  const data = useApp((s) => s.playlists);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => { playlists.refresh().then(() => setLoaded(true), (e) => setError(String(e))); }, []);
  if (!loaded && !data.length) return <div className="page"><Loading error={error} /></div>;
  const create = async () => {
    const name = await promptText("New playlist", "", "Create");
    if (!name) return;
    const id = await playlists.create(name);
    if (id) go({ name: "playlist", id });
  };
  return (
    <div className="page">
      <div className="page-head">
        <h1>Playlists</h1>
        <button className="btn accent" onClick={create}>＋ New playlist</button>
      </div>
      {!data.length && <div className="empty-note">No playlists yet. Make one here, or right-click any song, album or artist and choose “Add to playlist”.</div>}
      <div className="grid">
        {data.map((p) => (
          <div key={p.id} className="card" onClick={() => go({ name: "playlist", id: p.id })} onContextMenu={(e) => { e.preventDefault(); playlistMenu(e, p); }}>
            <div className="card-art">
              {p.coverArt ? <img src={coverUrl(p.coverArt, 300)} alt="" loading="lazy" /> : <div className="art-ph" />}
              <button className="card-play" title="Play" onClick={async (e) => {
                e.stopPropagation();
                const r = await sub("getPlaylist", { id: p.id });
                cmd.playQueue((r.playlist?.entry ?? []) as Song[], 0);
              }}><IPlay size={16} /></button>
            </div>
            <div className="card-title">{p.name}</div>
            <div className="card-sub">{p.songCount} tracks</div>
          </div>
        ))}
      </div>
    </div>
  );
}

export function PlaylistView({ id }: { id: string }) {
  const version = useApp((s) => s.playlistVersion);
  const listed = useApp((s) => s.playlists.find((p) => p.id === id));
  const { data, error } = useAsync(() => sub("getPlaylist", { id }).then((r) => r.playlist as Playlist), [id, version, listed?.name, listed?.songCount]);
  if (!data) return <div className="page"><Loading error={error} /></div>;
  const songs = data.entry ?? [];
  const rename = async () => {
    const name = await promptText("Rename playlist", data.name);
    if (name && name !== data.name) await playlists.rename(id, name);
  };
  return (
    <div className="page">
      <div className="hero" onContextMenu={(e) => { e.preventDefault(); playlistMenu(e, data); }}>
        {data.coverArt && <div className="hero-bg" style={{ backgroundImage: `url(${coverUrl(data.coverArt, 300)})` }} />}
        {data.coverArt ? <img className="hero-art" src={coverUrl(data.coverArt, 500)} alt="" /> : <div className="hero-art ph" />}
        <div className="hero-meta">
          <div className="eyebrow">Playlist</div>
          <h1 className="editable" title="Rename" onClick={rename}>{data.name}</h1>
          <div className="dim">{songs.length} tracks · {fmtDuration(data.duration)}</div>
          <div className="hero-actions">
            <button className="btn accent" disabled={!songs.length} onClick={() => cmd.playQueue(songs, 0)}><IPlay size={14} /> Play</button>
            <button className="btn" disabled={!songs.length} onClick={() => playShuffled(songs)}><IShuffle size={14} /> Shuffle</button>
            {songs.length > 0 && <DownloadButton songs={songs} />}
            {songs.length > 0 && <AnalyseButton songs={songs} />}
            <button className="btn" onClick={(e) => playlistMenu(e, data)}>More…</button>
          </div>
        </div>
      </div>
      {songs.length ? (
        <TrackTable songs={songs} playlistId={id} />
      ) : (
        <div className="empty-note">This playlist is empty. Right-click songs, albums or artists anywhere and choose “Add to playlist”, or use “Save as playlist” on the queue.</div>
      )}
    </div>
  );
}

// ---------------- all songs ----------------

type SongSort = "added" | "title" | "artist" | "album" | "genre" | "year" | "duration" | "plays" | "bpm";
const SONG_SORTS: [SongSort, string][] = [["added", "Recently added"], ["title", "Title"], ["artist", "Artist"], ["album", "Album"], ["genre", "Genre"], ["year", "Year"], ["duration", "Length"], ["plays", "Most played"], ["bpm", "BPM"]];

/** Lower-cased search text per song, built once as songs arrive. */
const hayOf = new WeakMap<Song, string>();
/** Case-insensitive, number-aware text order. */
const byText = new Intl.Collator(undefined, { sensitivity: "base", numeric: true });

/** Every song in the library: sortable, filterable, loads in the background. */
export function Songs() {
  const [all, setAll] = useState<Song[]>([]);
  const [done, setDone] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [sort, setSort] = useState<SongSort>(() => (localStorage.getItem("deckify-songs-sort") as SongSort) ?? "added");
  const [filter, setFilter] = useState("");
  const bpms = useApp((s) => s.player?.track_info);
  useEffect(() => { localStorage.setItem("deckify-songs-sort", sort); }, [sort]);
  // Genre order follows the genre tree: fetch keys for the genres seen so far.
  const [gkeys, setGkeys] = useState<Record<string, string> | null>(null);
  useEffect(() => {
    if (sort !== "genre") return;
    const names = [...new Set(all.map((s) => s.genre).filter(Boolean) as string[])].filter((g) => !gkeys || !(g in gkeys));
    if (!names.length) return;
    let live = true;
    cmd.genreInfo(names)
      .then((r) => live && setGkeys((k) => ({ ...k, ...Object.fromEntries(names.map((g) => [g, r[g]?.[0] ?? `~${g.toLowerCase()}`])) })))
      .catch(() => live && setGkeys((k) => k ?? {}));
    return () => { live = false; };
  }, [sort, all]); // eslint-disable-line
  // Until the first keys arrive, keep the previous order rather than jumping twice.
  const shownSort = useRef<SongSort>(sort === "genre" ? "added" : sort);
  if (sort !== "genre" || gkeys) shownSort.current = sort;
  const applied = shownSort.current;
  useEffect(() => {
    let live = true;
    (async () => {
      const page = 500;
      const got: Song[] = [];
      let shown = 0, count = 0;
      for (let off = 0; off < 100000; off += page) {
        const r = await sub("search3", { query: "", songCount: page, songOffset: off, artistCount: 0, albumCount: 0 });
        const s = (r.searchResult3?.song ?? []) as Song[];
        for (const x of s) hayOf.set(x, `${x.title} ${x.artist ?? ""} ${x.album ?? ""} ${x.genre ?? ""}`.toLowerCase());
        got.push(...s);
        if (!live) return;
        // Re-sorting 50k songs per page is the expensive part: publish the first page, then every ~half second.
        if (!shown || performance.now() - shown > 500 || s.length < page) {
          setAll([...got]);
          shown = performance.now();
          count = got.length;
        }
        if (s.length < page) break;
      }
      if (!live) return;
      if (count !== got.length) setAll([...got]);
      setDone(true);
    })().catch((e) => live && setError(String(e)));
    return () => { live = false; };
  }, []);
  // Filtering 50k songs per keystroke: typing stays instant, the list catches up.
  const lagFilter = useDeferredValue(filter);
  const view = useMemo(() => {
    const f = lagFilter.trim().toLowerCase().split(/\s+/).filter(Boolean);
    let v = f.length ? all.filter((s) => {
      const hay = hayOf.get(s) ?? "";
      return f.every((w) => hay.includes(w));
    }) : [...all];
    const c = (x?: string, y?: string) => byText.compare(x ?? "", y ?? "");
    const bpm = (s: Song) => (typeof s.bpm === "number" && s.bpm > 0 ? s.bpm : bpms?.[s.id]?.bpm ?? 0);
    const cmp: Record<SongSort, (a: Song, b: Song) => number> = {
      // ISO timestamps: a plain comparison is right (and much cheaper than a locale one).
      added: (a, b) => { const x = String(a.created ?? ""), y = String(b.created ?? ""); return x < y ? 1 : x > y ? -1 : 0; },
      title: (a, b) => c(a.title, b.title),
      artist: (a, b) => c(a.artist, b.artist) || c(a.album, b.album) || (a.track ?? 0) - (b.track ?? 0),
      album: (a, b) => c(a.album, b.album) || (a.discNumber ?? 1) - (b.discNumber ?? 1) || (a.track ?? 0) - (b.track ?? 0),
      year: (a, b) => (b.year ?? 0) - (a.year ?? 0) || c(a.album, b.album) || (a.track ?? 0) - (b.track ?? 0),
      duration: (a, b) => (b.duration ?? 0) - (a.duration ?? 0),
      plays: (a, b) => Number(b.playCount ?? 0) - Number(a.playCount ?? 0),
      bpm: (a, b) => (bpm(a) || 999) - (bpm(b) || 999),
      // Untagged last; along the tree, then artist and album within a genre.
      genre: (a, b) => {
        const x = a.genre ? gkeys?.[a.genre] ?? `~${a.genre.toLowerCase()}` : null, y = b.genre ? gkeys?.[b.genre] ?? `~${b.genre.toLowerCase()}` : null;
        if (x == null || y == null) return x == null ? (y == null ? 0 : 1) : -1;
        return (x < y ? -1 : x > y ? 1 : 0) || c(a.genre, b.genre) || cmp.artist(a, b);
      },
    };
    v.sort(cmp[applied]);
    return v;
  }, [all, lagFilter, applied, bpms, gkeys]);
  if (!all.length) return <div className="page"><Loading error={error} /></div>;
  return (
    <div className="page">
      <div className="page-head">
        <h1>Songs</h1>
        <span className="dim">{filter ? `${view.length} of ` : ""}{all.length}{done ? "" : "…"} songs</span>
        <div className="page-tools">
          <input className="input" placeholder="Filter by title, artist, album, genre…" value={filter} onChange={(e) => setFilter(e.target.value)} />
          <select className="input" value={sort} onChange={(e) => setSort(e.target.value as SongSort)}>
            {SONG_SORTS.map(([k, n]) => <option key={k} value={k}>{n}</option>)}
          </select>
          <button className="btn accent" disabled={!view.length} onClick={() => cmd.playQueue(view.slice(0, 1000), 0)}><IPlay size={14} /> Play</button>
          <button className="btn" disabled={!view.length} onClick={() => playShuffled(view, 500)}><IShuffle size={14} /> Shuffle</button>
          <AnalyseButton songs={view} />
        </div>
      </div>
      <TrackTable songs={view} />
    </div>
  );
}

export function Favorites() {
  const { data, error } = useAsync(() => sub("getStarred2").then((r) => r.starred2 ?? {}), []);
  if (!data) return <div className="page"><Loading error={error} /></div>;
  const songs: Song[] = data.song ?? [];
  const albums: Album[] = data.album ?? [];
  return (
    <div className="page">
      <div className="page-head">
        <h1>Favourites</h1>
        {songs.length > 0 && <button className="btn accent" onClick={() => cmd.playQueue(songs, 0)}><IPlay size={14} /> Play all</button>}
      </div>
      {albums.length > 0 && (
        <section className="shelf">
          <div className="shelf-head"><h2>Albums</h2></div>
          <div className="shelf-row">{albums.map((a) => <AlbumCard key={a.id} a={a} />)}</div>
        </section>
      )}
      <section className="shelf">
        <div className="shelf-head"><h2>Tracks</h2></div>
        {songs.length ? <TrackTable songs={songs} /> : <div className="empty-note">No favourite tracks yet. Right-click a track and choose Favourite.</div>}
      </section>
    </div>
  );
}

export function Search({ q }: { q: string }) {
  const hasServer = useApp((s) => !!s.session);
  const { data, error } = useAsync(async () => {
    if (!q.trim()) return {};
    // Search the server and the local library together.
    const [srv, loc] = await Promise.all([
      hasServer ? sub("search3", { query: q, artistCount: 12, albumCount: 24, songCount: 80 }).then((r) => r.searchResult3 ?? {}).catch(() => ({})) : Promise.resolve({}),
      local.search(q).catch(() => ({ artist: [], album: [], song: [] })),
    ]);
    const s = srv as { artist?: Artist[]; album?: Album[]; song?: Song[] };
    return { artist: [...(s.artist ?? []), ...loc.artist], album: [...(s.album ?? []), ...loc.album], song: [...(s.song ?? []), ...loc.song] };
  }, [q, hasServer]);
  if (!data) return <div className="page"><Loading error={error} /></div>;
  const { artist = [], album = [], song = [] } = data as { artist?: Artist[]; album?: Album[]; song?: Song[] };
  return (
    <div className="page">
      <div className="page-head"><h1>Results for “{q}”</h1></div>
      {artist.length > 0 && (
        <section className="shelf">
          <div className="shelf-head"><h2>Artists</h2></div>
          <div className="shelf-row artist-row">{artist.map((a) => <ArtistCard key={a.id} a={a} />)}</div>
        </section>
      )}
      {album.length > 0 && (
        <section className="shelf">
          <div className="shelf-head"><h2>Albums</h2></div>
          <div className="shelf-row">{album.map((a) => <AlbumCard key={a.id} a={a} />)}</div>
        </section>
      )}
      {song.length > 0 && (
        <section className="shelf">
          <div className="shelf-head"><h2>Tracks</h2></div>
          <TrackTable songs={song} />
        </section>
      )}
      {!artist.length && !album.length && !song.length && <div className="empty-note">Nothing found.</div>}
    </div>
  );
}

export function Downloads() {
  const downloads = useApp((s) => s.downloads);
  const progress = useApp((s) => s.progress);
  const [dir, setDir] = useState("");
  useEffect(() => { cmd.downloadsDir().then(setDir); }, []);
  const entries = useMemo(() => [...downloads.values()], [downloads]);
  const songs = entries.map((e) => e.song);
  const total = entries.reduce((a, e) => a + e.size, 0);
  const active = progress.filter((p) => p.state !== "done");
  return (
    <div className="page">
      <div className="page-head">
        <h1>Downloads</h1>
        <span className="dim">{entries.length} tracks · {fmtBytes(total)} · {dir}</span>
        <span className="spacer" />
        {songs.length > 0 && <button className="btn accent" onClick={() => cmd.playQueue(songs, 0)}><IPlay size={14} /> Play all</button>}
      </div>
      {active.length > 0 && (
        <section className="shelf">
          <div className="shelf-head"><h2>In progress</h2></div>
          <div className="dl-list">
            {active.map((p) => (
              <div key={p.id} className={`dl-row ${p.state}`}>
                <span className="dl-title">{p.title}</span>
                <div className="dl-bar"><i style={{ width: `${p.total ? (p.received / p.total) * 100 : p.state === "queued" ? 0 : 50}%` }} /></div>
                <span className="dim small">{p.state === "error" ? p.error : p.state === "queued" ? "Queued" : `${fmtBytes(p.received)}${p.total ? " / " + fmtBytes(p.total) : ""}`}</span>
              </div>
            ))}
          </div>
        </section>
      )}
      <section className="shelf">
        {songs.length ? (
          <>
            <TrackTable songs={songs} />
            <div className="row" style={{ marginTop: 12 }}>
              <button className="btn danger" onClick={async () => {
                if (!confirm(`Delete all ${songs.length} downloaded tracks from disk?`)) return;
                for (const s of songs) await cmd.deleteDownload(s.id);
                useApp.getState().refreshDownloads();
              }}><ITrash size={14} /> Delete all</button>
            </div>
          </>
        ) : (
          <div className="empty-note">Nothing downloaded yet. Use the Download button on an album or playlist, or right-click tracks. Downloads play offline.</div>
        )}
      </section>
    </div>
  );
}
