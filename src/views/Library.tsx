import { useEffect, useMemo, useRef, useState } from "react";
import { Album, Artist, cmd, Playlist, Song, sub } from "../lib/api";
import { useApp } from "../lib/store";
import { coverUrl, fmtBytes, fmtDuration } from "../lib/util";
import { TrackTable } from "../components/TrackTable";
import { IDownload, IPlay, IShuffle, ITrash } from "../components/Icons";
import { getAlbum, getArtist, isLocal, local } from "../lib/source";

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

// ---------------- album grid ----------------

export function AlbumCard({ a }: { a: Album }) {
  const go = useApp((s) => s.go);
  const play = async (e: React.MouseEvent) => {
    e.stopPropagation();
    const al = await getAlbum(a.id);
    cmd.playQueue(al.song ?? [], 0);
  };
  return (
    <div className="card" onClick={() => go({ name: "album", id: a.id })}>
      <div className="card-art">
        {a.coverArt ? <img src={coverUrl(a.coverArt, 300)} alt="" loading="lazy" /> : <div className="art-ph" />}
        <button className="card-play" title="Play" onClick={play}><IPlay size={16} /></button>
      </div>
      <div className="card-title" title={a.name}>{a.name}</div>
      <div className="card-sub">{a.artist}{a.year ? ` · ${a.year}` : ""}</div>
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
    cmd.playQueue(r.randomSongs?.song ?? [], 0);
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
  const sentinel = useRef<HTMLDivElement>(null);

  const load = async (reset = false) => {
    if (busy.current) return;
    busy.current = true;
    const offset = reset ? 0 : albums.length;
    const params: Record<string, string | number> = { type: sort, size: 120, offset };
    if (sort === "byYear") Object.assign(params, { fromYear: 3000, toYear: 0 });
    const r = await sub("getAlbumList2", params).catch(() => null);
    const list: Album[] = r?.albumList2?.album ?? [];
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
      </div>
      <div className="grid">{albums.map((a) => <AlbumCard key={a.id} a={a} />)}</div>
      {!done && <div ref={sentinel}><Loading /></div>}
    </div>
  );
}

export function Artists() {
  const go = useApp((s) => s.go);
  const { data, error } = useAsync(
    () => sub("getArtists").then((r) => (r.artists?.index ?? []) as { name: string; artist: Artist[] }[]),
    [],
  );
  const [filter, setFilter] = useState("");
  if (!data) return <div className="page"><Loading error={error} /></div>;
  const f = filter.toLowerCase();
  return (
    <div className="page">
      <div className="page-head">
        <h1>Artists</h1>
        <input className="input" placeholder="Filter…" value={filter} onChange={(e) => setFilter(e.target.value)} />
      </div>
      {data.map((idx) => {
        const list = idx.artist.filter((a) => !f || a.name.toLowerCase().includes(f));
        if (!list.length) return null;
        return (
          <section key={idx.name} className="artist-index">
            <h3>{idx.name}</h3>
            <div className="artist-list">
              {list.map((a) => (
                <button key={a.id} className="artist-chip" onClick={() => go({ name: "artist", id: a.id })}>
                  {a.coverArt ? <img src={coverUrl(a.coverArt, 80)} alt="" loading="lazy" /> : <span className="ph" />}
                  <span className="name">{a.name}</span>
                  <span className="dim small">{a.albumCount}</span>
                </button>
              ))}
            </div>
          </section>
        );
      })}
    </div>
  );
}

export function ArtistView({ id }: { id: string }) {
  const { data, error } = useAsync(() => getArtist(id), [id]);
  const top = useAsync(
    () => (data && !isLocal(id) ? sub("getTopSongs", { artist: data.name, count: 10 }).then((r) => (r.topSongs?.song ?? []) as Song[]) : Promise.resolve([] as Song[])),
    [data?.name],
  );
  if (!data) return <div className="page"><Loading error={error} /></div>;
  const albums = [...(data.album ?? [])].sort((a, b) => (b.year ?? 0) - (a.year ?? 0));
  const playAll = async (shuffle: boolean) => {
    const all = (await Promise.all(albums.map((a) => getAlbum(a.id)))).flatMap((al) => (al.song ?? []) as Song[]);
    if (shuffle) all.sort(() => Math.random() - 0.5);
    cmd.playQueue(all, 0);
  };
  return (
    <div className="page">
      <div className="hero">
        {data.coverArt && <div className="hero-bg" style={{ backgroundImage: `url(${coverUrl(data.coverArt, 300)})` }} />}
        {data.coverArt ? <img className="hero-art round" src={coverUrl(data.coverArt, 400)} alt="" /> : <div className="hero-art round ph" />}
        <div className="hero-meta">
          <div className="eyebrow">Artist</div>
          <h1>{data.name}</h1>
          <div className="dim">{albums.length} albums</div>
          <div className="hero-actions">
            <button className="btn accent" onClick={() => playAll(false)}><IPlay size={14} /> Play</button>
            <button className="btn" onClick={() => playAll(true)}><IShuffle size={14} /> Shuffle</button>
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
        <div className="shelf-head"><h2>Albums</h2></div>
        <div className="grid">{albums.map((a) => <AlbumCard key={a.id} a={a} />)}</div>
      </section>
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
  if (!data) return <div className="page"><Loading error={error} /></div>;
  const songs = data.song ?? [];
  return (
    <div className="page">
      <div className="hero">
        {data.coverArt && <div className="hero-bg" style={{ backgroundImage: `url(${coverUrl(data.coverArt, 300)})` }} />}
        {data.coverArt ? <img className="hero-art" src={coverUrl(data.coverArt, 500)} alt="" /> : <div className="hero-art ph" />}
        <div className="hero-meta">
          <div className="eyebrow">Album</div>
          <h1>{data.name}</h1>
          <div>
            {data.artistId ? <a onClick={() => go({ name: "artist", id: data.artistId! })}>{data.artist}</a> : data.artist}
            <span className="dim"> · {data.year ?? ""} · {songs.length} tracks · {fmtDuration(data.duration)}</span>
          </div>
          <div className="hero-actions">
            <button className="btn accent" onClick={() => cmd.playQueue(songs, 0)}><IPlay size={14} /> Play</button>
            <button className="btn" onClick={() => cmd.playQueue([...songs].sort(() => Math.random() - 0.5), 0)}><IShuffle size={14} /> Shuffle</button>
            <button className="btn" onClick={() => cmd.queueAdd(songs)}>Add to queue</button>
            {!isLocal(id) && <DownloadButton songs={songs} />}
          </div>
        </div>
      </div>
      <TrackTable songs={songs} showAlbum={false} numbered="track" discs />
    </div>
  );
}

export function Playlists() {
  const go = useApp((s) => s.go);
  const { data, error } = useAsync(() => sub("getPlaylists").then((r) => (r.playlists?.playlist ?? []) as Playlist[]), []);
  if (!data) return <div className="page"><Loading error={error} /></div>;
  return (
    <div className="page">
      <div className="page-head"><h1>Playlists</h1></div>
      <div className="grid">
        {data.map((p) => (
          <div key={p.id} className="card" onClick={() => go({ name: "playlist", id: p.id })}>
            <div className="card-art">{p.coverArt ? <img src={coverUrl(p.coverArt, 300)} alt="" loading="lazy" /> : <div className="art-ph" />}</div>
            <div className="card-title">{p.name}</div>
            <div className="card-sub">{p.songCount} tracks</div>
          </div>
        ))}
      </div>
    </div>
  );
}

export function PlaylistView({ id }: { id: string }) {
  const { data, error } = useAsync(() => sub("getPlaylist", { id }).then((r) => r.playlist as Playlist), [id]);
  if (!data) return <div className="page"><Loading error={error} /></div>;
  const songs = data.entry ?? [];
  return (
    <div className="page">
      <div className="hero">
        {data.coverArt && <div className="hero-bg" style={{ backgroundImage: `url(${coverUrl(data.coverArt, 300)})` }} />}
        {data.coverArt ? <img className="hero-art" src={coverUrl(data.coverArt, 500)} alt="" /> : <div className="hero-art ph" />}
        <div className="hero-meta">
          <div className="eyebrow">Playlist</div>
          <h1>{data.name}</h1>
          <div className="dim">{songs.length} tracks · {fmtDuration(data.duration)}</div>
          <div className="hero-actions">
            <button className="btn accent" onClick={() => cmd.playQueue(songs, 0)}><IPlay size={14} /> Play</button>
            <button className="btn" onClick={() => cmd.playQueue([...songs].sort(() => Math.random() - 0.5), 0)}><IShuffle size={14} /> Shuffle</button>
            <DownloadButton songs={songs} />
          </div>
        </div>
      </div>
      <TrackTable songs={songs} />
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
  const go = useApp((s) => s.go);
  if (!data) return <div className="page"><Loading error={error} /></div>;
  const { artist = [], album = [], song = [] } = data as { artist?: Artist[]; album?: Album[]; song?: Song[] };
  return (
    <div className="page">
      <div className="page-head"><h1>Results for “{q}”</h1></div>
      {artist.length > 0 && (
        <section className="shelf">
          <div className="shelf-head"><h2>Artists</h2></div>
          <div className="artist-list">
            {artist.map((a) => (
              <button key={a.id} className="artist-chip" onClick={() => go({ name: "artist", id: a.id })}>
                {a.coverArt ? <img src={coverUrl(a.coverArt, 80)} alt="" /> : <span className="ph" />}
                <span className="name">{a.name}</span>
              </button>
            ))}
          </div>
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
