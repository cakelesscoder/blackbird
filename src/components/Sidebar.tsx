import { useEffect, useState } from "react";
import { Playlist, sub } from "../lib/api";
import { Route, useApp } from "../lib/store";
import { IAlbum, IArtist, IDeck, IDownload, IFolder, IHeart, IHome, IList, ISettings } from "./Icons";

export function Sidebar() {
  const route = useApp((s) => s.route);
  const go = useApp((s) => s.go);
  const dj = useApp((s) => s.player?.dj_mode);
  const active = useApp((s) => s.progress.filter((p) => p.state !== "error").length);
  const server = useApp((s) => !!s.session);
  const [playlists, setPlaylists] = useState<Playlist[]>([]);
  useEffect(() => {
    if (server) sub("getPlaylists").then((r) => setPlaylists(r.playlists?.playlist ?? [])).catch(() => {});
  }, [server]);

  const item = (r: Route, label: string, icon: React.ReactNode, extra?: React.ReactNode) => (
    <button className={`nav-item ${route.name === r.name ? "active" : ""}`} onClick={() => go(r)}>
      {icon}
      <span>{label}</span>
      {extra}
    </button>
  );

  return (
    <nav className="sidebar">
      <div className="brand">
        <span className="brand-dot" />
        Deckify
      </div>
      {server && (
        <>
          {item({ name: "home" }, "Home", <IHome size={16} />)}
          {item({ name: "albums" }, "Albums", <IAlbum size={16} />)}
          {item({ name: "artists" }, "Artists", <IArtist size={16} />)}
          {item({ name: "playlists" }, "Playlists", <IList size={16} />)}
          {item({ name: "favorites" }, "Favourites", <IHeart size={16} />)}
          {item({ name: "downloads" }, "Downloads", <IDownload size={16} />, active > 0 && <span className="pill">{active}</span>)}
        </>
      )}
      {item({ name: "local" }, "Local Files", <IFolder size={16} />)}
      {dj && item({ name: "dj" }, "DJ Decks", <IDeck size={16} />)}
      {playlists.length > 0 && <div className="nav-section">Playlists</div>}
      <div className="nav-playlists">
        {playlists.map((p) => (
          <button
            key={p.id}
            className={`nav-item small ${route.name === "playlist" && route.id === p.id ? "active" : ""}`}
            onClick={() => go({ name: "playlist", id: p.id })}
            title={p.name}
          >
            <span>{p.name}</span>
          </button>
        ))}
      </div>
      <div className="nav-foot">{item({ name: "settings" }, "Settings", <ISettings size={16} />)}</div>
    </nav>
  );
}
