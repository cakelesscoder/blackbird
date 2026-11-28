import { useEffect, useState, useDeferredValue } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Album, Artist, cmd, Song } from "../lib/api";
import { local } from "../lib/source";
import { useApp } from "../lib/store";
import { coverUrl } from "../lib/util";
import { AlbumCard } from "./Library";
import { TrackTable } from "../components/TrackTable";
import { IPlay, IShuffle } from "../components/Icons";

/** Pick folders and manage the local index. Used on the Local page and in Settings. */
export function LocalFolders({ compact }: { compact?: boolean }) {
  const st = useApp((s) => s.localStatus);
  const folders = st?.folders ?? [];
  const add = async () => {
    const picked = await open({ directory: true, multiple: true, title: "Add music folders" });
    if (!picked) return;
    const list = Array.isArray(picked) ? picked : [picked];
    await local.setFolders([...new Set([...folders, ...list])]);
    useApp.setState({ localStatus: await local.status() });
  };
  const remove = async (f: string) => {
    await local.setFolders(folders.filter((x) => x !== f));
    useApp.setState({ localStatus: await local.status() });
  };
  return (
    <div className={`local-folders ${compact ? "compact" : ""}`}>
      {folders.map((f) => (
        <div key={f} className="folder-row">
          <span className="folder-path" title={f}>{f}</span>
          <button className="text-btn" onClick={() => remove(f)}>Remove</button>
        </div>
      ))}
      <div className="row">
        <button className="btn small accent" onClick={add}>Add folder…</button>
        {folders.length > 0 && <button className="btn small" disabled={st?.scanning} onClick={() => local.rescan()}>Rescan</button>}
        <span className="dim small">
          {st?.scanning ? `Scanning… ${st.done} / ${st.total}` : `${st?.tracks ?? 0} tracks indexed`}
        </span>
      </div>
    </div>
  );
}

const SORTS: Record<string, string> = {
  alphabeticalByName: "Name",
  alphabeticalByArtist: "Artist",
  newest: "Recently added",
  byYear: "Year",
  random: "Random",
};

export function LocalView() {
  const st = useApp((s) => s.localStatus);
  const version = useApp((s) => s.localVersion);
  const go = useApp((s) => s.go);
  const [tab, setTab] = useState<"albums" | "artists" | "tracks">("albums");
  const [sort, setSort] = useState("alphabeticalByArtist");
  const [albums, setAlbums] = useState<Album[]>([]);
  const [artists, setArtists] = useState<Artist[]>([]);
  const [tracks, setTracks] = useState<Song[]>([]);
  const [filter, setFilter] = useState("");

  useEffect(() => {
    if (tab === "albums") local.albums(sort).then(setAlbums);
    if (tab === "artists") local.artists().then(setArtists);
    if (tab === "tracks") local.tracks().then(setTracks);
  }, [tab, sort, version, st?.tracks]);

  const f = useDeferredValue(filter).toLowerCase();
  const empty = !st?.folders.length;
  return (
    <div className="page">
      <div className="page-head">
        <h1>Local Files</h1>
        {!empty && (
          <>
            <div className="seg">
              {(["albums", "artists", "tracks"] as const).map((t) => (
                <button key={t} className={tab === t ? "on" : ""} onClick={() => setTab(t)}>{t[0].toUpperCase() + t.slice(1)}</button>
              ))}
            </div>
            {tab === "albums" && (
              <select value={sort} onChange={(e) => setSort(e.target.value)}>
                {Object.entries(SORTS).map(([k, v]) => <option key={k} value={k}>{v}</option>)}
              </select>
            )}
            <input className="input" placeholder="Filter…" value={filter} onChange={(e) => setFilter(e.target.value)} />
            <span className="spacer" />
            <button className="btn accent" onClick={async () => { const t = await local.tracks(); cmd.playQueue([...t].sort(() => Math.random() - 0.5), 0); }}>
              <IShuffle size={14} /> Shuffle all
            </button>
          </>
        )}
      </div>
      {empty ? (
        <section className="set-card">
          <h2>Play music from this computer</h2>
          <p className="dim">Add the folders where your music lives. Deckify reads the tags and cover art and keeps the index up to date when you rescan. Everything works the same as with your server, including DJ mode.</p>
          <LocalFolders />
        </section>
      ) : (
        <>
          <details className="folders-details">
            <summary className="dim small">{st?.folders.length} folder{st?.folders.length === 1 ? "" : "s"} · {st?.scanning ? `scanning ${st.done}/${st.total}` : `${st?.tracks} tracks`}</summary>
            <LocalFolders compact />
          </details>
          {tab === "albums" && (
            <div className="grid">
              {albums.filter((a) => !f || `${a.name} ${a.artist}`.toLowerCase().includes(f)).map((a) => <AlbumCard key={a.id} a={a} />)}
            </div>
          )}
          {tab === "artists" && (
            <div className="artist-list">
              {artists.filter((a) => !f || a.name.toLowerCase().includes(f)).map((a) => (
                <button key={a.id} className="artist-chip" onClick={() => go({ name: "artist", id: a.id })}>
                  {a.coverArt ? <img src={coverUrl(a.coverArt, 80)} alt="" loading="lazy" /> : <span className="ph" />}
                  <span className="name">{a.name}</span>
                  <span className="dim small">{a.albumCount}</span>
                </button>
              ))}
            </div>
          )}
          {tab === "tracks" && (
            <>
              <div className="row"><button className="btn small" onClick={() => cmd.playQueue(tracks, 0)}><IPlay size={12} /> Play all</button></div>
              <TrackTable songs={tracks.filter((t) => !f || `${t.title} ${t.artist} ${t.album}`.toLowerCase().includes(f))} />
            </>
          )}
        </>
      )}
    </div>
  );
}
