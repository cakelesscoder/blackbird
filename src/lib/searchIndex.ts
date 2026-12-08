import { Album, Artist, Song, sub } from "./api";
import { Field, field, query, rank } from "./fuzzy";
import { local } from "./source";
import { useApp } from "./store";

/**
 * The whole server library in memory, so search can be forgiving (see fuzzy.ts) instead of
 * Navidrome's exact word-prefix match. Loaded on first use, refreshed when it's 10 minutes old.
 */
type Index = { artists: Artist[]; albums: Album[]; songs: Song[]; at: number };
let index: Promise<Index> | null = null;
let loadedAt = 0;
const fields = new WeakMap<object, Field[]>();

async function load(): Promise<Index> {
  const page = 500;
  const artistsP = sub("getArtists").then((r) =>
    ((r.artists?.index ?? []) as { artist: Artist[] }[]).flatMap((i) => i.artist ?? []));
  const albumsP = (async () => {
    const out: Album[] = [];
    for (let off = 0; off < 200000; off += page) {
      const r = await sub("getAlbumList2", { type: "alphabeticalByName", size: page, offset: off });
      const a = (r.albumList2?.album ?? []) as Album[];
      out.push(...a);
      if (a.length < page) break;
    }
    return out;
  })();
  const songsP = (async () => {
    const out: Song[] = [];
    for (let off = 0; off < 1000000; off += page) {
      const r = await sub("search3", { query: "", songCount: page, songOffset: off, artistCount: 0, albumCount: 0 });
      const s = (r.searchResult3?.song ?? []) as Song[];
      out.push(...s);
      if (s.length < page) break;
    }
    return out;
  })();
  const [artists, albums, songs] = await Promise.all([artistsP, albumsP, songsP]);
  loadedAt = Date.now();
  return { artists, albums, songs, at: loadedAt };
}

/** Start loading the index (e.g. when the search box gets focus) so the first search is quick. */
export function warmSearch(): Promise<Index> | null {
  if (!useApp.getState().session) return null;
  if (!index || Date.now() - loadedAt > 10 * 60_000) {
    const p = load();
    // Keep the old index until the new one is in; a failed load is retried next time.
    const old = index;
    index = old ? p.catch(() => old) : p;
    p.catch(() => { if (index === p) index = null; });
  }
  return index;
}

function cached<T extends object>(x: T, make: (x: T) => Field[]): Field[] {
  let f = fields.get(x);
  if (!f) { f = make(x); fields.set(x, f); }
  return f;
}
const artistFields = (a: Artist) => cached(a, () => [field(a.name)]);
const albumFields = (a: Album) => cached(a, () => [field(a.name), field(a.artist, 0.85)]);
export const songFields = (s: Song) => cached(s, () => [field(s.title), field(s.artist, 0.85), field(s.album, 0.75)]);
/** Played a lot: a nudge up among otherwise equal matches. */
const plays = (x: object) => Math.min(Math.log10(1 + (Number((x as { playCount?: unknown }).playCount) || 0)) * 0.03, 0.08);

function dedupe<T extends { id: string }>(xs: T[]): T[] {
  const seen = new Set<string>();
  return xs.filter((x) => (seen.has(x.id) ? false : (seen.add(x.id), true)));
}

export type Results = { artist: Artist[]; album: Album[]; song: Song[] };

/**
 * Search the server library (fuzzy, from the index), the server's own search (in case the index
 * is stale or missing something) and the local library, merged and ranked together.
 */
export async function searchAll(q: string, limits = { artist: 12, album: 24, song: 80 }): Promise<Results> {
  const fq = query(q);
  if (!fq) return { artist: [], album: [], song: [] };
  const hasServer = !!useApp.getState().session;
  const [idx, srv, loc] = await Promise.all([
    hasServer ? warmSearch()?.catch(() => null) ?? null : null,
    hasServer
      ? sub("search3", { query: q, artistCount: limits.artist, albumCount: limits.album, songCount: limits.song })
          .then((r) => (r.searchResult3 ?? {}) as Partial<Results>).catch(() => ({} as Partial<Results>))
      : ({} as Partial<Results>),
    local.search(q).catch(() => ({ artist: [], album: [], song: [] } as Results)),
  ]);
  const artists = dedupe([...(srv.artist ?? []), ...(idx?.artists ?? []), ...loc.artist]);
  const albums = dedupe([...(srv.album ?? []), ...(idx?.albums ?? []), ...loc.album]);
  const songs = dedupe([...(srv.song ?? []), ...(idx?.songs ?? []), ...loc.song]);
  // Whatever the server or the local index found but the fuzzy match doesn't (a hit on a field we
  // don't look at), keep at the end rather than drop.
  const tail = <T extends { id: string }>(ranked: T[], extra: T[] | undefined, limit: number) =>
    dedupe([...ranked, ...(extra ?? [])]).slice(0, limit);
  return {
    artist: tail(rank(fq, artists, artistFields, limits.artist), [...(srv.artist ?? []), ...loc.artist], limits.artist),
    album: tail(rank(fq, albums, albumFields, limits.album, plays), [...(srv.album ?? []), ...loc.album], limits.album),
    song: tail(rank(fq, songs, songFields, limits.song, plays), [...(srv.song ?? []), ...loc.song], limits.song),
  };
}
