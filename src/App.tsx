import { useEffect, useRef, useState } from "react";
import { cmd } from "./lib/api";
import { PanelId, Place } from "./lib/layout";
import { useApp, useEngine } from "./lib/store";
import { warmSearch } from "./lib/searchIndex";
import { Shell, useWindowSize } from "./components/Shell";
import { PlayerBar } from "./components/PlayerBar";
import { Sidebar } from "./components/Sidebar";
import { DacEq } from "./views/DacEq";
import { EqPanel, NowPlayingPanel, QueuePanel } from "./components/Panels";
import { ContextMenu, PromptDialog, Toasts } from "./components/ContextMenu";
import { DragGhost } from "./components/DragGhost";
import { FullscreenPlayer } from "./components/FullscreenPlayer";
import { IntegrationView } from "./views/Integrations";
import { ShareDialog } from "./components/Share";
import { KeyWheel } from "./components/KeyWheel";
import { IBack, IDeck, IForward, IPlane, ISearch, IWifiOff } from "./components/Icons";
import { Login } from "./views/Login";
import { AnalysePill, Albums, AlbumView, Artists, ArtistView, Favorites, Home, PlaylistView, Playlists, Search, Songs } from "./views/Library";
import { Downloads } from "./views/Downloads";
import { Genres } from "./views/Genres";
import { Eras } from "./views/Eras";
import { DjView } from "./views/Dj";
import { Settings } from "./views/Settings";
import { Metadata } from "./views/Metadata";
import { LocalView } from "./views/Local";

export default function App() {
  const ready = useApp((s) => s.ready);
  const session = useApp((s) => s.session);
  const localOnly = useApp((s) => s.localOnly);
  useWindowSize();
  useKeys();
  if (!ready) return null;
  if (!session && !localOnly) return <Login />;
  return (
    <>
      <Shell main={<Main />} render={renderPanel} />
      <ContextMenu />
      <PromptDialog />
      <Toasts />
      <DragGhost />
      <FullscreenPlayer />
      <ShareDialog />
      <KeyWheel />
      <Shortcuts />
      <OutputError />
    </>
  );
}

function renderPanel(id: PanelId, _place: Place) {
  switch (id) {
    case "nav": return <Sidebar />;
    case "player": return <PlayerBar />;
    case "queue": return <QueuePanel />;
    case "eq": return <EqPanel />;
    case "nowplaying": return <NowPlayingPanel />;
  }
}

function Main() {
  const route = useApp((s) => s.route);
  const dj = route.name === "dj";
  return (
    <div className="main">
      <TopBar />
      <div className={`scroll main-scroll ${dj ? "no-pad" : ""}`} key={dj ? "dj" : "lib"}>
        <RouteView />
      </div>
    </div>
  );
}

function RouteView() {
  const r = useApp((s) => s.route);
  const server = useApp((s) => !!s.session);
  const offline = useApp((s) => s.net.offline);
  const collections = useApp((s) => s.collections);
  // Without a server, the server-backed pages fall back to the local library.
  if (!server && ["home", "albums", "songs", "eras", "artists", "playlists", "playlist", "favorites", "downloads"].includes(r.name)) return <LocalView />;
  // Offline, they're the downloads: an album or playlist that's downloaded opens as one.
  if (server && offline && ["home", "albums", "songs", "genres", "eras", "artists", "artist", "album", "playlists", "playlist", "favorites", "search"].includes(r.name)) {
    const key = r.name === "album" ? `album:${r.id}` : r.name === "playlist" ? `playlist:${r.id}` : undefined;
    return <Downloads open={key && collections.some((c) => c.key === key) ? key : undefined} q={r.name === "search" ? r.q : undefined} />;
  }
  switch (r.name) {
    case "local": return <LocalView />;
    case "home": return <Home />;
    case "albums": return <Albums />;
    case "songs": return <Songs />;
    case "genres": return <Genres />;
    case "eras": return <Eras />;
    case "artists": return <Artists />;
    case "artist": return <ArtistView id={r.id} />;
    case "album": return <AlbumView id={r.id} />;
    case "playlists": return <Playlists />;
    case "playlist": return <PlaylistView id={r.id} />;
    case "favorites": return <Favorites />;
    case "search": return <Search q={r.q} />;
    case "downloads": return <Downloads />;
    case "dj": return <DjView />;
    case "metadata": return <Metadata />;
    case "dac": return <DacEq />;
    case "integration": return <IntegrationView id={r.id} />;
    default: return <Settings />;
  }
}

function TopBar() {
  // Narrow selectors: the whole store changes on every player update.
  const { back, forward, go } = useApp.getState();
  const canBack = useApp((s) => s.history.length > 0);
  const canForward = useApp((s) => s.future.length > 0);
  const route = useApp((s) => s.route);
  const [q, setQ] = useState(() => (route.name === "search" ? route.q : ""));
  // The query this box last sent, so its own navigation doesn't overwrite what's still being typed.
  const sent = useRef(q);
  // The box shows the search you're on: empty once you leave it, the old query when Back returns to it.
  useEffect(() => {
    const now = route.name === "search" ? route.q : "";
    if (route.name === "search" && now === sent.current) return;
    sent.current = now;
    setQ(now);
  }, [route]);
  useEffect(() => {
    if (q === sent.current) return;
    const t = setTimeout(() => {
      const r = useApp.getState().route;
      sent.current = q;
      // Emptied: back to wherever the search started from.
      if (!q.trim()) { if (r.name === "search") back(); return; }
      // Refining a search replaces it, so Back skips the half-typed versions.
      go({ name: "search", q }, { replace: r.name === "search" });
    }, 300);
    return () => clearTimeout(t);
  }, [q, go, back]);
  return (
    <div className="topbar">
      <button className="icon-btn" disabled={!canBack} onClick={back}><IBack size={16} /></button>
      <button className="icon-btn" disabled={!canForward} onClick={forward}><IForward size={16} /></button>
      <div className="search-box">
        <ISearch size={14} />
        <input id="global-search" placeholder="Search artists, albums, tracks  (Ctrl+F)" value={q} onFocus={() => warmSearch()} onChange={(e) => setQ(e.target.value)}
          onKeyDown={(e) => { if (e.key === "Escape") { setQ(""); e.currentTarget.blur(); } }} />
      </div>
      <span className="spacer" />
      <NetPill />
      <UpdatePill />
      <AnalysePill />
      <ModeSwitch />
    </div>
  );
}

/** Offline (no server, or offline mode), or downloads running: a chip that leads to Downloads. */
function NetPill() {
  const net = useApp((s) => s.net);
  const server = useApp((s) => !!s.session);
  const going = useApp((s) => s.dl.items.filter((p) => p.state !== "error" && p.state !== "done").length);
  const go = useApp((s) => s.go);
  if (!server) return null;
  if (net.offline)
    return (
      <button className={`net-pill ${net.forced ? "forced" : ""}`} onClick={() => go({ name: "downloads" })}
        title={net.forced ? "Offline mode: only downloads play. Turn it off on the Downloads page" : "Can't reach your server: playing downloads only. Deckify reconnects by itself"}>
        {net.forced ? <IPlane size={13} /> : <IWifiOff size={13} />} {net.forced ? "Offline mode" : "Offline"}
      </button>
    );
  if (going)
    return <button className="net-pill dl" onClick={() => go({ name: "downloads" })} title="Downloads in progress">↓ {going}</button>;
  return null;
}

function UpdatePill() {
  const update = useApp((s) => s.update);
  if (!update?.available || !update.latest) return null;
  return (
    <button className="update-pill" title="A new version of Deckify is ready to install" onClick={() => {
      useApp.getState().go({ name: "settings" });
      setTimeout(() => document.getElementById("updates")?.scrollIntoView({ behavior: "smooth", block: "start" }), 80);
    }}>Update to {update.latest.version}</button>
  );
}

const SHORTCUTS: [string, string][] = [
  ["Space", "Play / pause everything"],
  ["Ctrl + → / ←", "Next / previous track"],
  ["V", "Full-screen player and visualiser"],
  ["M", "Mute / unmute"],
  ["Ctrl + F", "Search"],
  ["Alt + ← / →", "Back / forward"],
  ["?", "This list"],
  ["Double-click a track", "Play it (and queue the rest of the list)"],
  ["Drag a track", "Onto a deck, the queue or the player"],
  ["Right-click a hot cue", "Clear it (DJ)"],
  ["Double-click a knob/fader", "Reset it"],
  ["Shift + drag a knob", "Fine adjustment"],
];

function Shortcuts() {
  const open = useApp((s) => s.shortcuts);
  if (!open) return null;
  return (
    <div className="modal-scrim" onClick={() => useApp.setState({ shortcuts: false })}>
      <div className="modal panel" onClick={(e) => e.stopPropagation()}>
        <h2>Keyboard & mouse</h2>
        <div className="kbd-list">
          {SHORTCUTS.map(([k, d]) => (
            <div key={k} className="kbd-row"><kbd>{k}</kbd><span>{d}</span></div>
          ))}
        </div>
      </div>
    </div>
  );
}

/** Listening vs DJ mode. Lives in the top bar so it never crowds the transport. */
function ModeSwitch() {
  const dj = useApp((s) => s.player?.dj_mode ?? false);
  const go = useApp((s) => s.go);
  return (
    <div className="seg mode-switch" title="Listen is lean; DJ analyses tracks for BPM, key and waveforms">
      <button className={!dj ? "on" : ""} onClick={() => { cmd.setDjMode(false); if (useApp.getState().route.name === "dj") go({ name: "home" }); }}>Listen</button>
      <button className={dj ? "on" : ""} onClick={() => { cmd.setDjMode(true); go({ name: "dj" }); }}><IDeck size={13} /> DJ</button>
    </div>
  );
}

function OutputError() {
  const err = useEngine((s) => s.snap?.output_error);
  if (!err) return null;
  return <div className="output-error">Audio output problem: {err}</div>;
}

function useKeys() {
  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement).tagName;
      if (tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA") return;
      if (e.code === "Space") { e.preventDefault(); cmd.togglePlay(); }
      else if (e.ctrlKey && e.key === "f") { e.preventDefault(); document.getElementById("global-search")?.focus(); }
      else if (e.altKey && e.key === "ArrowLeft") useApp.getState().back();
      else if (e.altKey && e.key === "ArrowRight") useApp.getState().forward();
      else if (e.ctrlKey && e.key === "ArrowRight") cmd.next();
      else if (e.ctrlKey && e.key === "ArrowLeft") cmd.prev();
      else if (e.key === "v" || e.key === "V") {
        const st = useApp.getState();
        if (st.fullscreen) st.closeNowPlaying();
        else st.openNowPlaying(document.querySelector<HTMLElement>(".pb-art"));
      }
      else if (e.key === "?") useApp.setState({ shortcuts: !useApp.getState().shortcuts });
      else if (e.key === "m" || e.key === "M") {
        const v = useApp.getState().player?.volume ?? 0.8;
        cmd.setVolume(v > 0 ? 0 : 0.8);
      }
      else if (e.key === "Escape" && useApp.getState().shortcuts) useApp.setState({ shortcuts: false });
    };
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, []);
}
