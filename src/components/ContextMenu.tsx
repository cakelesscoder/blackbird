import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { cmd, sub } from "../lib/api";
import { useApp } from "../lib/store";

export function ContextMenu() {
  const menu = useApp((s) => s.menu);
  const dj = useApp((s) => s.player?.dj_mode);
  const downloads = useApp((s) => s.downloads);
  const go = useApp((s) => s.go);
  const toast = useApp((s) => s.toast);
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ x: 0, y: 0 });

  useEffect(() => {
    if (!menu) return;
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
  }, [menu]);

  useLayoutEffect(() => {
    if (!menu || !ref.current) return;
    const r = ref.current.getBoundingClientRect();
    setPos({ x: Math.min(menu.x, window.innerWidth - r.width - 8), y: Math.min(menu.y, window.innerHeight - r.height - 8) });
  }, [menu]);

  if (!menu) return null;
  const songs = menu.songs;
  const one = songs.length === 1 ? songs[0] : null;
  const close = () => useApp.setState({ menu: null });
  const act = (f: () => unknown) => () => {
    f();
    close();
  };
  const allDownloaded = songs.every((s) => downloads.has(s.id));
  const anyServer = songs.some((s) => !s.id.startsWith("lt-"));
  const starred = one?.starred;

  return (
    <div className="menu ctx" ref={ref} style={{ left: pos.x, top: pos.y }}>
      {songs.length > 1 && <div className="menu-head">{songs.length} tracks</div>}
      {menu.queueIndices?.length ? (
        <>
          <button onClick={act(() => cmd.queueMoveMany(menu.queueIndices!, null))}>Play next</button>
          <button onClick={act(() => cmd.queueMoveMany(menu.queueIndices!, useApp.getState().player?.queue.length ?? 0))}>Move to end</button>
          <button onClick={act(() => cmd.queueRemoveMany(menu.queueIndices!))}>Remove from queue{menu.queueIndices.length > 1 ? ` (${menu.queueIndices.length})` : ""}</button>
        </>
      ) : (
        <>
          <button onClick={act(() => cmd.playQueue(songs, 0))}>Play</button>
          <button onClick={act(() => cmd.queueAdd(songs, true))}>Play next</button>
          <button onClick={act(() => cmd.queueAdd(songs, false))}>Add to queue</button>
          {menu.queueIndex != null && <button onClick={act(() => cmd.queueRemove(menu.queueIndex!))}>Remove from queue</button>}
        </>
      )}
      {dj && one && (
        <>
          <div className="sep" />
          <button onClick={act(() => cmd.deckLoad(0, one))}><span className="deck-chip a">A</span> Load to deck A</button>
          <button onClick={act(() => cmd.deckLoad(1, one))}><span className="deck-chip b">B</span> Load to deck B</button>
        </>
      )}
      <div className="sep" />
      {!anyServer ? null : !allDownloaded ? (
        <button onClick={act(() => cmd.downloadSongs(songs).then(() => toast(`Downloading ${songs.length > 1 ? songs.length + " tracks" : `"${songs[0].title}"`}`)))}>
          Download{songs.length > 1 ? ` ${songs.length}` : ""}
        </button>
      ) : (
        <button onClick={act(async () => { for (const s of songs) await cmd.deleteDownload(s.id); useApp.getState().refreshDownloads(); })}>
          Remove download
        </button>
      )}
      {one && anyServer && (
        <button onClick={act(() => sub(starred ? "unstar" : "star", { id: one.id }).then(() => toast(starred ? "Removed from favourites" : "Added to favourites")))}>
          {starred ? "Unfavourite" : "Favourite"}
        </button>
      )}
      {one?.albumId && <button onClick={act(() => go({ name: "album", id: one.albumId! }))}>Go to album</button>}
      {one?.artistId && <button onClick={act(() => go({ name: "artist", id: one.artistId! }))}>Go to artist</button>}
    </div>
  );
}

export function Toasts() {
  const toasts = useApp((s) => s.toasts);
  return (
    <div className="toasts">
      {toasts.map((t) => (
        <div key={t.id} className="toast">{t.text}</div>
      ))}
    </div>
  );
}
