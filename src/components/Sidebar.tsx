import { useEffect, useRef, useState } from "react";
import { Route, useApp } from "../lib/store";
import { playlists as pl } from "../lib/playlists";
import { playlistMenu } from "../views/Library";
import { useLayout } from "../lib/layout";
import { usePeq, watchPeq } from "../lib/peqStore";
import { IAlbum, IArtist, ICalendar, IDeck, IDownload, IFolder, IHeadphones, IHeart, IHome, IList, IMix, IMusic, ISettings } from "./Icons";

/** The library pages in the sidebar, in their default order (drag to reorder; saved). */
const NAV_DEFAULT = ["home", "albums", "songs", "genres", "eras", "artists", "playlists", "favorites", "downloads", "local", "dj"];
const NAV_KEY = "deckify-nav-order";
function savedOrder(): string[] {
  try {
    const v = JSON.parse(localStorage.getItem(NAV_KEY) ?? "null") as string[] | null;
    if (Array.isArray(v)) return [...v.filter((k) => NAV_DEFAULT.includes(k)), ...NAV_DEFAULT.filter((k) => !v.includes(k))];
  } catch { /* bad value: default */ }
  return NAV_DEFAULT;
}
/** Back to the default sidebar order (Settings → Layout → Reset layout). */
export function resetNavOrder() {
  localStorage.removeItem(NAV_KEY);
  window.dispatchEvent(new Event("deckify-nav-order"));
}

export function Sidebar() {
  const route = useApp((s) => s.route);
  const go = useApp((s) => s.go);
  const dj = useApp((s) => s.player?.dj_mode);
  const active = useApp((s) => s.dl.items.filter((p) => p.state !== "error" && p.state !== "done").length);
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

  // Drag a page up or down to reorder the list.
  const [order, setOrder] = useState(savedOrder);
  const [dragging, setDragging] = useState<string | null>(null);
  const navRef = useRef<HTMLDivElement | null>(null);
  const justDragged = useRef(false);
  useEffect(() => {
    const f = () => setOrder(savedOrder());
    window.addEventListener("deckify-nav-order", f);
    return () => window.removeEventListener("deckify-nav-order", f);
  }, []);
  const onDown = (key: string) => (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    const startY = e.clientY;
    let live = false;
    let cur = order;
    const el = e.currentTarget as HTMLElement;
    const mv = (ev: PointerEvent) => {
      if (!live) {
        if (Math.abs(ev.clientY - startY) < 6) return;
        live = true;
        try { el.setPointerCapture(ev.pointerId); } catch { /* synthetic */ }
        setDragging(key);
      }
      // Move it to the slot whose middle the pointer has passed.
      const rows = [...(navRef.current?.querySelectorAll<HTMLElement>("[data-nav]") ?? [])];
      const shown = rows.map((r) => r.dataset.nav!);
      let to = shown.length - 1;
      for (let i = 0; i < rows.length; i++) {
        const r = rows[i].getBoundingClientRect();
        if (ev.clientY < r.top + r.height / 2) { to = i; break; }
      }
      const without = shown.filter((k) => k !== key);
      const from = shown.indexOf(key);
      const at = to > from ? to - 1 : to;
      const nextShown = [...without.slice(0, at), key, ...without.slice(at)];
      if (nextShown.join() !== shown.join()) {
        // Keep pages that aren't shown right now (no server, DJ off) where they were.
        const hidden = cur.filter((k) => !shown.includes(k));
        cur = [...nextShown, ...hidden.filter((k) => !nextShown.includes(k))];
        setOrder(cur);
      }
    };
    const up = () => {
      window.removeEventListener("pointermove", mv);
      window.removeEventListener("pointerup", up);
      if (live) {
        justDragged.current = true;
        setTimeout(() => (justDragged.current = false), 0);
        setDragging(null);
        localStorage.setItem(NAV_KEY, JSON.stringify(cur));
      }
    };
    window.addEventListener("pointermove", mv);
    window.addEventListener("pointerup", up);
  };
  const entries: Record<string, React.ReactNode | null> = {
    home: server ? item({ name: "home" }, "Home", <IHome size={16} />) : null,
    albums: server ? item({ name: "albums" }, "Albums", <IAlbum size={16} />) : null,
    songs: server ? item({ name: "songs" }, "Songs", <IMusic size={16} />) : null,
    genres: server ? item({ name: "genres" }, "Genres", <IMix size={16} />, genreFocus && <span className="nav-dot" title="A genre mix is steering Auto DJ's radio" />) : null,
    eras: server ? item({ name: "eras" }, "Eras", <ICalendar size={16} />, eraFocus && <span className="nav-dot" title="An era mix is steering Auto DJ's radio" />) : null,
    artists: server ? item({ name: "artists" }, "Artists", <IArtist size={16} />) : null,
    playlists: server ? item({ name: "playlists" }, "Playlists", <IList size={16} />) : null,
    favorites: server ? item({ name: "favorites" }, "Favourites", <IHeart size={16} />) : null,
    downloads: server ? item({ name: "downloads" }, "Downloads", <IDownload size={16} />, active > 0 && <span className="pill">{active}</span>) : null,
    local: item({ name: "local" }, "Local Files", <IFolder size={16} />),
    dj: dj ? item({ name: "dj" }, "DJ Decks", <IDeck size={16} />) : null,
  };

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
      <div ref={navRef} className={`nav-pages ${dragging ? "reordering" : ""}`}
        onClickCapture={(e) => { if (justDragged.current) { e.stopPropagation(); e.preventDefault(); } }}>
        {order.filter((k) => entries[k]).map((k) => (
          <div key={k} data-nav={k} className={`nav-slot ${dragging === k ? "dragging" : ""}`} onPointerDown={onDown(k)}>
            {entries[k]}
          </div>
        ))}
      </div>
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
