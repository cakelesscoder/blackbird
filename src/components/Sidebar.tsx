import { useEffect } from "react";
import { Route, useApp } from "../lib/store";
import { playlists as pl } from "../lib/playlists";
import { playlistMenu } from "../views/Library";
import { useLayout } from "../lib/layout";
import { usePeq, watchPeq } from "../lib/peqStore";
import { IAlbum, IArtist, ICalendar, IDeck, IDownload, IFolder, IHeadphones, IHeart, IHome, IList, IMix, IMusic, ISettings } from "./Icons";

export function Sidebar() {
  const route = useApp((s) => s.route);
  const go = useApp((s) => s.go);
  const dj = useApp((s) => s.player?.dj_mode);
  const active = useApp((s) => s.progress.filter((p) => p.state !== "error").length);
  const server = useApp((s) => !!s.session);
  const playlists = useApp((s) => s.playlists);
  const genreFocus = useApp((s) => !!s.player?.genre_focus);
  const eraFocus = useApp((s) => !!s.player?.era_focus);
  useEffect(() => {
    if (server) pl.refresh().catch(() => {});
  }, [server]);

  useEffect(watchPeq, []);
  const dac = usePeq((s) => s.status?.devices[0]);
  const navMode = useLayout((s) => s.navMode);
  const setNavMode = useLayout((s) => s.setNavMode);
  const item = (r: Route, label: string, icon: React.ReactNode, extra?: React.ReactNode) => (
    <button className={`nav-item ${route.name === r.name ? "active" : ""}`} onClick={() => go(r)} title={label}>
      {icon}
      <span>{label}</span>
      {extra}
    </button>
  );

  return (
    <nav className="sidebar">
      <div className="brand">
        <span className="brand-dot" />
        <span className="brand-name">Deckify</span>
        <button className="rail-toggle" title="Collapse / expand the sidebar (right-click: automatic)"
          onClick={(e) => {
            const isRail = (e.currentTarget.closest(".region") as HTMLElement | null)?.classList.contains("rail");
            setNavMode(isRail ? "full" : "rail");
          }}
          onContextMenu={(e) => { e.preventDefault(); setNavMode("auto"); }}>
          {navMode === "auto" ? "⇆" : "⇄"}
        </button>
      </div>
      {server && (
        <>
          {item({ name: "home" }, "Home", <IHome size={16} />)}
          {item({ name: "albums" }, "Albums", <IAlbum size={16} />)}
          {item({ name: "songs" }, "Songs", <IMusic size={16} />)}
          {item({ name: "genres" }, "Genres", <IMix size={16} />, genreFocus && <span className="nav-dot" title="A genre mix is steering Auto DJ's radio" />)}
          {item({ name: "eras" }, "Eras", <ICalendar size={16} />, eraFocus && <span className="nav-dot" title="An era mix is steering Auto DJ's radio" />)}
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
            onContextMenu={(e) => { e.preventDefault(); playlistMenu(e, p); }}
            title={p.name}
          >
            <span>{p.name}</span>
          </button>
        ))}
      </div>
      <div className="nav-foot">
        {dac && item({ name: "dac" }, "DAC EQ", <IHeadphones size={16} />)}
        {item({ name: "settings" }, "Settings", <ISettings size={16} />)}
      </div>
    </nav>
  );
}
