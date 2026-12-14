import { Playlist, Song, sub } from "./api";
import { useApp } from "./store";

/** Must match PLAYLIST_NAME in src-tauri/src/infosync.rs. */
const SYNC_PLAYLIST = "Skylark · BPM & key data";
/** Its name from when Skylark was Deckify. */
const OLD_SYNC_PLAYLIST = "Deckify · BPM & key data";

/** Server playlists (Subsonic). Local-only tracks can't go into them. */
export const playlists = {
  async refresh() {
    if (!useApp.getState().session) return;
    const r = await sub("getPlaylists");
    // Skylark's own BPM / key store (shared between machines) isn't a playlist to show.
    const all = (r.playlists?.playlist ?? []) as Playlist[];
    useApp.setState({ playlists: all.filter((p) => p.name !== SYNC_PLAYLIST && p.name !== OLD_SYNC_PLAYLIST) });
  },
  async create(name: string, songs: Song[] = []) {
    const r = await sub("createPlaylist", { name, songId: serverIds(songs) });
    await playlists.refresh();
    return (r.playlist as Playlist | undefined)?.id;
  },
  async add(id: string, songs: Song[]) {
    await sub("updatePlaylist", { playlistId: id, songIdToAdd: serverIds(songs) });
    await playlists.refresh();
  },
  async removeIndices(id: string, indices: number[]) {
    await sub("updatePlaylist", { playlistId: id, songIndexToRemove: indices.map(String) });
    await playlists.refresh();
  },
  /** Replace the whole track list (used for reordering). */
  async replace(id: string, songs: Song[]) {
    await sub("createPlaylist", { playlistId: id, songId: serverIds(songs) });
    await playlists.refresh();
  },
  async rename(id: string, name: string) {
    await sub("updatePlaylist", { playlistId: id, name });
    await playlists.refresh();
  },
  async remove(id: string) {
    await sub("deletePlaylist", { id });
    await playlists.refresh();
  },
};

const serverIds = (songs: Song[]) => songs.filter((s) => !s.id.startsWith("lt-")).map((s) => s.id);

/** Ask for some text in a small dialog. Resolves null when cancelled. */
export function promptText(title: string, value = "", ok = "Save"): Promise<string | null> {
  return new Promise((resolve) => useApp.setState({ prompt: { title, value, ok, resolve } }));
}

/** Ask a yes/no question. */
export function confirmBox(title: string, ok = "Delete"): Promise<boolean> {
  return new Promise((resolve) => useApp.setState({ prompt: { title, ok, confirm: true, resolve: (v) => resolve(v !== null) } }));
}
