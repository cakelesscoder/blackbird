import { useApp } from "../lib/store";

/** Keep a click on a name from also selecting, dragging or playing the row it sits in. */
const stop = (e: React.SyntheticEvent) => e.stopPropagation();

function NavLink({ route, children, title }: { route: { name: "artist" | "album"; id: string }; children: React.ReactNode; title: string }) {
  return (
    <a
      className="nav-link"
      title={title}
      onPointerDown={stop}
      onDoubleClick={stop}
      onClick={(e) => {
        e.stopPropagation();
        const st = useApp.getState();
        st.closeNowPlaying();
        st.go(route);
      }}
    >
      {children}
    </a>
  );
}

/** An artist's name that goes to the artist; plain text when there's no id to go to. */
export function ArtistLink({ id, name }: { id?: string | null; name?: string | null }) {
  if (!name) return null;
  return id ? <NavLink route={{ name: "artist", id }} title={`Go to ${name}`}>{name}</NavLink> : <>{name}</>;
}

/** An album's name that goes to the album; plain text when there's no id to go to. */
export function AlbumLink({ id, name }: { id?: string | null; name?: string | null }) {
  if (!name) return null;
  return id ? <NavLink route={{ name: "album", id }} title={`Go to ${name}`}>{name}</NavLink> : <>{name}</>;
}
