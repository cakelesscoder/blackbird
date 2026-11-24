import { invoke } from "@tauri-apps/api/core";
import { Album, Artist, Song, sub } from "./api";

/** Local-library ids: lt- (track), la- (album), lr- (artist). */
export const isLocal = (id?: string | null) => !!id && /^l[atr]-/.test(id);

export interface LocalStatus {
  folders: string[];
  scanning: boolean;
  done: number;
  total: number;
  tracks: number;
}

export const local = {
  status: () => invoke<LocalStatus>("local_status"),
  setFolders: (folders: string[]) => invoke("local_set_folders", { folders }),
  rescan: () => invoke("local_rescan"),
  albums: (sort?: string) => invoke<Album[]>("local_albums", { sort }),
  album: (id: string) => invoke<Album>("local_album", { id }),
  artists: () => invoke<Artist[]>("local_artists"),
  artist: (id: string) => invoke<Artist>("local_artist", { id }),
  tracks: () => invoke<Song[]>("local_tracks"),
  search: (q: string) => invoke<{ artist: Artist[]; album: Album[]; song: Song[] }>("local_search", { q }),
};

export async function getAlbum(id: string): Promise<Album> {
  return isLocal(id) ? local.album(id) : (await sub("getAlbum", { id })).album;
}

export async function getArtist(id: string): Promise<Artist> {
  return isLocal(id) ? local.artist(id) : (await sub("getArtist", { id })).artist;
}
