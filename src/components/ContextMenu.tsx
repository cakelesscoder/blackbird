import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { cmd, playShuffled, Song, startRadio as startRadioFrom, sub } from "../lib/api";
import { Stars } from "./Stars";
import { Menu, mixIntoQueue, useApp } from "../lib/store";
import { getAlbum, getArtist, isLocal } from "../lib/source";
import { confirmBox, playlists, promptText } from "../lib/playlists";
import {
  IAlbum, IArtist, IDownload, IForward, IHeart, IHeartFill, IList, IMix, INext, IPlay, IQueue, IShare, IShuffle, ITrash,
} from "./Icons";

/** All the songs a menu is about (fetched for albums / artists / playlists). */
export async function menuSongs(m: Menu): Promise<Song[]> {
  if (m.songs.length) return m.songs;
  if (m.album) return (await getAlbum(m.album.id)).song ?? [];
  if (m.playlist) return ((await sub("getPlaylist", { id: m.playlist.id })).playlist?.entry ?? []) as Song[];
  if (m.artist) {
    const a = await getArtist(m.artist.id);
    const albums = [...(a.album ?? [])].sort((x, y) => (x.year ?? 0) - (y.year ?? 0));
    return (await Promise.all(albums.map((al) => getAlbum(al.id)))).flatMap((al) => al.song ?? []);
  }
  return [];
}

const NO_SONGS: Song[] = [];

export const spotifyUrl = (s: { title?: string; name?: string; artist?: string }) =>
  "https://open.spotify.com/search/" + encodeURIComponent([s.title ?? s.name, s.artist].filter(Boolean).join(" "));

export function ContextMenu() {
  const menu = useApp((s) => s.menu);
  const dj = useApp((s) => s.player?.dj_mode);
  const radioOn = useApp((s) => s.player?.radio ?? true);
  const downloads = useApp((s) => s.downloads);
  const server = useApp((s) => !!s.session);
  const lists = useApp((s) => s.playlists);
  const queue = useApp((s) => s.player?.queue) ?? NO_SONGS;
  const queueAt = useApp((s) => s.player?.index ?? null);
  const go = useApp((s) => s.go);
  const toast = useApp((s) => s.toast);
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ x: 0, y: 0 });
  const [subOpen, setSubOpen] = useState(false);

  useEffect(() => {
    if (!menu) return;
    setSubOpen(false);
    if (server && !useApp.getState().playlists.length) playlists.refresh().catch(() => {});
    const close = () => useApp.setState({ menu: null });
    const t = setTimeout(() => {
      window.addEventListener("pointerdown", onDown);
      window.addEventListener("blur", close);
      window.addEventListener("keydown", onKey);
    });
    function onDown(e: PointerEvent) {
      if (!ref.current?.contains(e.target as Node)) close();
    }
    function onKey(e: KeyboardEvent) {
      if (e.key === "Escape") close();
    }
    return () => {
      clearTimeout(t);
      window.removeEventListener("pointerdown", onDown);
      window.removeEventListener("blur", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [menu, server]);

  useLayoutEffect(() => {
    if (!menu || !ref.current) return;
    const r = ref.current.getBoundingClientRect();
    setPos({ x: Math.max(8, Math.min(menu.x, window.innerWidth - r.width - 8)), y: Math.max(8, Math.min(menu.y, window.innerHeight - r.height - 8)) });
  }, [menu]);

  if (!menu) return null;
  const m = menu;
  const songs = m.songs;
  const one = songs.length === 1 ? songs[0] : null;
  const close = () => useApp.setState({ menu: null });
  /** Run an action on the menu's songs (fetching them first for albums / artists / playlists). */
  const withSongs = (f: (s: Song[]) => unknown) => async () => {
    close();
    try {
      const s = await menuSongs(m);
      if (!s.length) return toast("Nothing to play here");
      await f(s);
    } catch (e) {
      toast(String(e));
    }
  };
  const act = (f: () => unknown) => async () => {
    close();
    try {
      await f();
    } catch (e) {
      toast(String(e));
    }
  };

  const what = m.album?.name ?? m.artist?.name ?? m.playlist?.name ?? (one ? one.title : `${songs.length} tracks`);
  const allDownloaded = songs.length > 0 && songs.every((s) => downloads.has(s.id));
  const serverSongs = m.album ? !isLocal(m.album.id) : m.artist ? !isLocal(m.artist.id) : !!m.playlist || songs.some((s) => !isLocal(s.id));
  const starredSong = one?.starred;
  // Whose songs "remove this artist from the queue" would take out: the menu's artist, or
  // the artist of the queue rows it was opened on (when they're all by the same one).
  const who = m.artist
    ? { id: isLocal(m.artist.id) ? null : m.artist.id, name: m.artist.name }
    : m.queueIndices?.length && songs.length && songs[0].artist && songs.every((s) => s.artist === songs[0].artist)
      ? { id: songs.every((s) => s.artistId && s.artistId === songs[0].artistId) ? songs[0].artistId! : null, name: songs[0].artist }
      : null;
  const whoName = who?.name.trim().toLowerCase();
  const byWho = who ? queue.filter((s, i) => i !== queueAt && ((who.id != null && s.artistId === who.id) || (s.artist ?? "").trim().toLowerCase() === whoName)).length : 0;
  const removeArtist = act(async () => {
    const n = await cmd.queueRemoveArtist(who!.id, who!.name);
    toast(n ? `Removed ${n} song${n === 1 ? "" : "s"} by ${who!.name} from the queue` : `Nothing by ${who!.name} left in the queue`);
  });
  const pickPlaylist = (id: string, name: string) =>
    withSongs(async (s) => {
      await playlists.add(id, s);
      toast(`Added ${s.length > 1 ? `${s.length} tracks` : `"${s[0].title}"`} to ${name}`);
    });
  const newPlaylist = withSongs(async (s) => {
    const name = await promptText("New playlist", m.album?.name ?? m.playlist?.name ?? "");
    if (!name) return;
    await playlists.create(name, s);
    toast(`Created "${name}" with ${s.length} track${s.length === 1 ? "" : "s"}`);
  });
  const startRadio = withSongs(async (s) => {
    // A song seeds the station; an album or artist starts it from one of its songs.
    await startRadioFrom(one && !m.album && !m.artist ? [s[0]] : s, radioOn);
    const name = m.album ? m.album.name : m.artist ? m.artist.name : `"${s[0].title}"`;
    toast(`${name} radio: building a station of similar music`);
  });

  return (
    <div className={`menu ctx ${pos.x + 470 > window.innerWidth ? "flip" : ""}`} ref={ref} style={{ left: pos.x, top: pos.y }}>
      <div className="menu-head" title={what}>
        {m.album ? <IAlbum size={12} /> : m.artist ? <IArtist size={12} /> : m.playlist ? <IList size={12} /> : null}
        <span>{what}</span>
      </div>

      {m.queueIndices?.length ? (
        <>
          <Item icon={<INext size={14} />} onClick={act(() => cmd.queueMoveMany(m.queueIndices!, null))}>Play next</Item>
          <Item icon={<IQueue size={14} />} onClick={act(() => cmd.queueMoveMany(m.queueIndices!, useApp.getState().player?.queue.length ?? 0))}>Move to end</Item>
          <Item icon={<ITrash size={14} />} onClick={act(() => cmd.queueRemoveMany(m.queueIndices!))}>Remove from queue{m.queueIndices.length > 1 ? ` (${m.queueIndices.length})` : ""}</Item>
          {who && byWho > (m.queueIndices.includes(queueAt ?? -1) ? 0 : 1) && <Item icon={<IArtist size={14} />} onClick={removeArtist}>Remove all by {who.name} ({byWho})</Item>}
        </>
      ) : (
        <>
          <Item icon={<IPlay size={14} />} onClick={withSongs((s) => cmd.playQueue(s, 0))}>Play</Item>
          {(!one || m.album || m.artist || m.playlist) && <Item icon={<IShuffle size={14} />} onClick={withSongs((s) => playShuffled(s))}>Shuffle</Item>}
          <Item icon={<INext size={14} />} onClick={withSongs((s) => cmd.queueAdd(s, true))}>Play next</Item>
          <Item icon={<IQueue size={14} />} onClick={withSongs((s) => cmd.queueAdd(s, false))}>Add to end of queue</Item>
          <Item icon={<IShuffle size={14} />} onClick={withSongs(mixIntoQueue)}>Mix into queue</Item>
          {m.queueIndex != null && <Item icon={<ITrash size={14} />} onClick={act(() => cmd.queueRemove(m.queueIndex!))}>Remove from queue</Item>}
          {m.artist && byWho > 0 && <Item icon={<ITrash size={14} />} onClick={removeArtist}>Remove from queue ({byWho})</Item>}
          {(one || m.artist || m.album) && <Item icon={<IMix size={14} />} onClick={startRadio}>{m.album ? "Album radio" : m.artist ? "Artist radio" : "Start radio"}</Item>}
        </>
      )}

      {server && serverSongs && (
        <div className="menu-sub-anchor" onPointerEnter={() => setSubOpen(true)} onPointerLeave={() => setSubOpen(false)}>
          <Item icon={<IList size={14} />} onClick={() => setSubOpen(!subOpen)} more>Add to playlist</Item>
          {subOpen && (
            <div className="menu sub">
              <Item onClick={newPlaylist}>＋ New playlist…</Item>
              {lists.length > 0 && <div className="sep" />}
              <div className="menu-scroll">
                {lists.filter((p) => p.id !== m.playlist?.id && p.id !== m.inPlaylist?.id).map((p) => (
                  <Item key={p.id} onClick={pickPlaylist(p.id, p.name)}>{p.name}</Item>
                ))}
              </div>
            </div>
          )}
        </div>
      )}
      {m.inPlaylist && (
        <Item icon={<ITrash size={14} />} onClick={act(async () => {
          await playlists.removeIndices(m.inPlaylist!.id, m.inPlaylist!.indices);
          useApp.setState({ playlistVersion: useApp.getState().playlistVersion + 1 });
          toast(`Removed ${m.inPlaylist!.indices.length > 1 ? `${m.inPlaylist!.indices.length} tracks` : "track"} from the playlist`);
        })}>Remove from this playlist</Item>
      )}

      {dj && one && (
        <>
          <div className="sep" />
          <Item icon={<span className="deck-chip a">A</span>} onClick={act(() => cmd.deckLoad(0, one))}>Load to deck A</Item>
          <Item icon={<span className="deck-chip b">B</span>} onClick={act(() => cmd.deckLoad(1, one))}>Load to deck B</Item>
        </>
      )}

      <div className="sep" />
      {serverSongs && (m.album || m.playlist || m.artist ? (
        <Item icon={<IDownload size={14} />} onClick={withSongs((s) => cmd.downloadSongs(s, m.album ? { kind: "album", id: m.album.id, name: m.album.name, cover_art: s.find((x) => x.coverArt)?.coverArt } : m.playlist ? { kind: "playlist", id: m.playlist.id, name: m.playlist.name } : undefined).then(() => toast(`Downloading ${s.length} tracks`)))}>Download</Item>
      ) : !allDownloaded ? (
        <Item icon={<IDownload size={14} />} onClick={act(() => cmd.downloadSongs(songs).then(() => toast(`Downloading ${songs.length > 1 ? songs.length + " tracks" : `"${songs[0].title}"`}`)))}>
          Download{songs.length > 1 ? ` ${songs.length}` : ""}
        </Item>
      ) : (
        <Item icon={<ITrash size={14} />} onClick={act(async () => { for (const s of songs) await cmd.deleteDownload(s.id); useApp.getState().refreshDownloads(); })}>Remove download</Item>
      ))}
      {one && serverSongs && !m.album && (
        <div className="ctx-rating"><span>Rating</span><Stars song={one} size={14} /></div>
      )}
      {one && serverSongs && !m.album && (
        <Item icon={starredSong ? <IHeartFill size={14} /> : <IHeart size={14} />} onClick={act(() => sub(starredSong ? "unstar" : "star", { id: one.id }).then(() => toast(starredSong ? "Removed from favourites" : "Added to favourites")))}>
          {starredSong ? "Unfavourite" : "Favourite"}
        </Item>
      )}
      {m.album && !isLocal(m.album.id) && (
        <Item icon={m.album.starred ? <IHeartFill size={14} /> : <IHeart size={14} />} onClick={act(() => sub(m.album!.starred ? "unstar" : "star", { albumId: m.album!.id }).then(() => toast(m.album!.starred ? "Album removed from favourites" : "Album added to favourites")))}>
          {m.album.starred ? "Unfavourite album" : "Favourite album"}
        </Item>
      )}
      {(one?.albumId && !m.album) && <Item icon={<IAlbum size={14} />} onClick={act(() => go({ name: "album", id: one.albumId! }))}>Go to album</Item>}
      {(one?.artistId || m.album?.artistId) && !m.artist && (
        <Item icon={<IArtist size={14} />} onClick={act(() => go({ name: "artist", id: (one?.artistId ?? m.album?.artistId)! }))}>Go to artist</Item>
      )}
      {(one || m.album) && (
        <Item icon={<IShare size={14} />} onClick={act(() => cmd.openUrl(spotifyUrl(one ?? { name: m.album!.name, artist: undefined })))}>Open in Spotify</Item>
      )}

      {m.playlist && (
        <>
          <div className="sep" />
          <Item onClick={act(async () => {
            const name = await promptText("Rename playlist", m.playlist!.name);
            if (name && name !== m.playlist!.name) await playlists.rename(m.playlist!.id, name);
          })}>Rename…</Item>
          <Item icon={<ITrash size={14} />} danger onClick={act(async () => {
            if (!(await confirmBox(`Delete the playlist "${m.playlist!.name}"?`))) return;
            await playlists.remove(m.playlist!.id);
            const r = useApp.getState().route;
            if (r.name === "playlist" && r.id === m.playlist!.id) go({ name: "playlists" });
            toast("Playlist deleted");
          })}>Delete playlist</Item>
        </>
      )}
    </div>
  );
}

function Item({ icon, children, onClick, more, danger }: { icon?: React.ReactNode; children: React.ReactNode; onClick: () => void; more?: boolean; danger?: boolean }) {
  return (
    <button className={`menu-item ${danger ? "danger" : ""}`} onClick={onClick}>
      <span className="mi-icon">{icon}</span>
      <span className="mi-label">{children}</span>
      {more && <IForward size={12} className="mi-more" />}
    </button>
  );
}

/** A small text / confirm dialog (see promptText / confirmBox). */
export function PromptDialog() {
  const p = useApp((s) => s.prompt);
  const [v, setV] = useState("");
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (!p) return;
    setV(p.value ?? "");
    setTimeout(() => input.current?.select(), 30);
  }, [p]);
  if (!p) return null;
  const done = (val: string | null) => {
    useApp.setState({ prompt: null });
    p.resolve(val);
  };
  return (
    <div className="modal-scrim" onClick={() => done(null)}>
      <form className="modal panel prompt" onClick={(e) => e.stopPropagation()} onSubmit={(e) => { e.preventDefault(); done(p.confirm ? "yes" : v.trim() || null); }}>
        <h3>{p.title}</h3>
        {!p.confirm && <input ref={input} className="input" value={v} onChange={(e) => setV(e.target.value)} onKeyDown={(e) => e.key === "Escape" && done(null)} />}
        <div className="prompt-actions">
          <button type="button" className="btn" onClick={() => done(null)}>Cancel</button>
          <button type="submit" className={`btn ${p.confirm ? "danger" : "accent"}`} autoFocus={p.confirm} disabled={!p.confirm && !v.trim()}>{p.ok}</button>
        </div>
      </form>
    </div>
  );
}

export function Toasts() {
  const toasts = useApp((s) => s.toasts);
  return (
    <div className="toasts">
      {toasts.map((t) => (
        <div key={t.id} className="toast">
          {t.text}
          {t.action && (
            <button className="toast-act" onClick={() => { t.action!.run(); useApp.setState({ toasts: useApp.getState().toasts.filter((x) => x.id !== t.id) }); }}>{t.action.label}</button>
          )}
        </div>
      ))}
    </div>
  );
}
