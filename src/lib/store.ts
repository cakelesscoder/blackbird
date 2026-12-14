import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import {
  CastStatus,
  StemJob,
  cmd,
  DownloadCollection,
  DownloadEntry,
  DownloadStatus,
  NetState,
  EngineSnapshot,
  Playlist,
  PlayerView,
  SessionInfo,
  Song,
} from "./api";

export type Route =
  | { name: "home" }
  | { name: "albums" }
  | { name: "songs" }
  | { name: "genres"; seed?: string }
  | { name: "eras" }
  | { name: "artists" }
  | { name: "artist"; id: string }
  | { name: "album"; id: string }
  | { name: "playlists" }
  | { name: "playlist"; id: string }
  | { name: "favorites" }
  | { name: "search"; q: string }
  | { name: "downloads" }
  | { name: "dj" }
  | { name: "settings" }
  | { name: "metadata" }
  | { name: "local" }
  | { name: "dac" }
  | { name: "integration"; id: string };

export interface ToastAction { label: string; run: () => void }
export interface Toast { id: number; text: string; action?: ToastAction }

interface AppState {
  session: SessionInfo | null;
  ready: boolean;
  route: Route;
  history: Route[];
  future: Route[];
  player: PlayerView | null;
  queueOpen: boolean;
  eqOpen: boolean;
  downloads: Map<string, DownloadEntry>;
  /** Downloads in progress (and failed ones), speed, what's left. */
  dl: DownloadStatus;
  collections: DownloadCollection[];
  /** Album covers saved with downloads (shown from disk, so they work offline). */
  savedCovers: Set<string>;
  /** Can the server be reached; offline mode; measured speed. */
  net: NetState;
  toasts: Toast[];
  /** `queueIndices`: the menu was opened on queue rows (not the playing one). */
  menu: Menu | null;
  /** Server playlists (for the sidebar and "Add to playlist"). */
  playlists: Playlist[];
  stemJobs: StemJob[];
  keyWheel: boolean;
  /** DJ view: the full decks or the simple mixer. */
  djLayout: "full" | "simple";
  /** Background BPM / key analysis of lists. */
  analysing: { running: boolean; done: number; total: number; current: string | null; failed: number } | null;
  /** Bumped when BPM / key results arrive from the server (analysed on another machine). */
  infoSynced: number;
  /** Stem model download progress [got, total], while downloading. */
  stemModel: [number, number] | null;
  /** Bumped when a playlist's contents change, so open views reload. */
  playlistVersion: number;
  /** Small text / confirm dialog. */
  /** A newer release, once the background check finds one (and it isn't skipped). */
  update: import("./api").UpdateStatus | null;
  /** Bytes [got, total] while an update downloads. */
  updateProgress: [number, number] | null;
  prompt: { title: string; value?: string; ok: string; confirm?: boolean; resolve: (v: string | null) => void } | null;
  /** Running without a Navidrome server. */
  localOnly: boolean;
  localStatus: import("./source").LocalStatus | null;
  /** Bumped when the local index changes, so views refetch. */
  localVersion: number;
  fullscreen: boolean;
  /** Element the now-playing view grew out of (it shrinks back into it). */
  npFrom: HTMLElement | null;
  npClosing: boolean;
  openNowPlaying: (from?: HTMLElement | null) => void;
  closeNowPlaying: () => void;
  shareOpen: boolean;
  cast: CastStatus | null;
  shortcuts: boolean;
  ambientViz: boolean;

  /** `replace`: swap the current page instead of adding to the history (refining a search). */
  go: (r: Route, opts?: { replace?: boolean }) => void;
  back: () => void;
  forward: () => void;
  toast: (text: string, action?: ToastAction) => void;
  refreshDownloads: () => Promise<void>;
}

/** What a right-click menu is about. Songs are given directly, or fetched on demand
 *  for an album / artist / playlist. */
export interface Menu {
  x: number;
  y: number;
  songs: Song[];
  queueIndex?: number;
  queueIndices?: number[];
  album?: { id: string; name: string; artistId?: string; starred?: string };
  artist?: { id: string; name: string };
  playlist?: { id: string; name: string };
  /** The songs are rows of this playlist, at these positions. */
  inPlaylist?: { id: string; indices: number[] };
}

export const useApp = create<AppState>((set, get) => ({
  session: null,
  ready: false,
  route: { name: "home" },
  history: [],
  future: [],
  player: null,
  queueOpen: false,
  eqOpen: false,
  downloads: new Map(),
  dl: { items: [], paused: false, disk_full: false, offline: false, speed: 0, remaining: 0, done: 0, total: 0 },
  collections: [],
  savedCovers: new Set(),
  net: { offline: false, forced: false, kbps: null },
  toasts: [],
  menu: null,
  playlists: [],
  stemJobs: [],
  keyWheel: false,
  djLayout: (localStorage.getItem("deckify-dj-layout") as "full" | "simple" | null) ?? "full",
  analysing: null,
  infoSynced: 0,
  stemModel: null,
  playlistVersion: 0,
  prompt: null,
  update: null,
  updateProgress: null,
  localOnly: localStorage.getItem("deckify-local-only") === "1",
  localStatus: null,
  localVersion: 0,
  fullscreen: false,
  npFrom: null,
  npClosing: false,
  openNowPlaying: (from) => set({ fullscreen: true, npClosing: false, npFrom: from ?? null }),
  closeNowPlaying: () => get().fullscreen && set({ npClosing: true }),
  shareOpen: false,
  cast: null,
  shortcuts: false,
  ambientViz: localStorage.getItem("deckify-ambient") !== "off",

  go: (r, opts) => {
    const cur = get().route;
    if (JSON.stringify(cur) === JSON.stringify(r)) return;
    if (opts?.replace) set({ route: r, future: [], menu: null });
    else set({ route: r, history: [...get().history.slice(-50), cur], future: [], menu: null });
  },
  back: () => {
    const h = get().history;
    if (!h.length) return;
    set({ route: h[h.length - 1], history: h.slice(0, -1), future: [get().route, ...get().future], menu: null });
  },
  forward: () => {
    const f = get().future;
    if (!f.length) return;
    set({ route: f[0], future: f.slice(1), history: [...get().history, get().route] });
  },
  toast: (text, action) => {
    const id = Date.now() + Math.random();
    set({ toasts: [...get().toasts, { id, text, action }] });
    setTimeout(() => set({ toasts: get().toasts.filter((t) => t.id !== id) }), action ? 8000 : 5000);
  },
  refreshDownloads: async () => {
    const [list, collections, covers] = await Promise.all([cmd.listDownloads(), cmd.downloadCollections(), cmd.downloadCoverIds()]);
    set({ downloads: new Map(list.map((e) => [e.song.id, e])), collections, savedCovers: new Set(covers) });
  },
}));

/** High-frequency engine state lives in its own store so it doesn't re-render the app. */
export const useEngine = create<{ snap: EngineSnapshot | null; at: number }>(() => ({ snap: null, at: 0 }));

/** Waveforms per deck, keyed by load id. */
export const useWaves = create<{ waves: [WaveData | null, WaveData | null] }>(() => ({ waves: [null, null] }));
export interface WaveData {
  loadId: number;
  bytes: Uint8Array;
}

async function fetchWave(deck: number, loadId: number) {
  const buf = await cmd.getWaveform(deck);
  const bytes = new Uint8Array(buf);
  const waves = [...useWaves.getState().waves] as [WaveData | null, WaveData | null];
  waves[deck] = { loadId, bytes };
  useWaves.setState({ waves });
}

export async function initStore() {
  // Test runs only: hide parts of the interface to measure their cost.
  cmd.debugFlags().then((f) => f.forEach((x) => document.body.classList.add(`dbg-${x}`))).catch(() => {});
  const [session, player, snap] = await Promise.all([cmd.getSession(), cmd.playerState(), cmd.engineState()]);
  useApp.setState({ session, player, ready: true });
  useEngine.setState({ snap, at: performance.now() });
  useApp.getState().refreshDownloads();
  cmd.downloadProgress().then((dl) => useApp.setState({ dl }));
  cmd.networkState().then((net) => useApp.setState({ net }));
  snap.decks.forEach((d, i) => d.analyzed && fetchWave(i, d.load_id));

  // The queue and its track info come in their own event, only when they change (a big queue
  // is megabytes): keep the last ones (same object, so lists and memos don't redo their work)
  // and put them back on each player update.
  let q: Pick<PlayerView, "queue" | "track_info"> = { queue: player.queue, track_info: player.track_info };
  let queueEvents = 0;
  await listen<Pick<PlayerView, "queue" | "track_info">>("queue", (e) => {
    q = e.payload;
    queueEvents++;
    const cur = useApp.getState().player;
    if (cur) useApp.setState({ player: { ...cur, ...q } });
  });
  await listen<PlayerView>("player", (e) => useApp.setState({ player: { ...e.payload, ...q } }));
  // Anything that changed between the first fetch and listening (a queue update isn't re-sent).
  // A queue event that arrives while this is in flight is newer than the reply's queue: keep it.
  const before = queueEvents;
  cmd.playerState().then((p) => {
    if (queueEvents === before) q = { queue: p.queue, track_info: p.track_info };
    useApp.setState({ player: { ...p, ...q } });
  });
  // A deck's waveform is fetched whenever its analysis moves on. Watching the snapshots (not
  // just the "deck-analysis" events) also covers analysis that finished while the app was
  // starting up, before anything was listening.
  const waveSeen = ["", ""];
  const syncWaves = (s: EngineSnapshot) => s.decks.forEach((d, i) => {
    const key = d.analyzed ? `${d.load_id}:${d.analysis_partial}` : "";
    if (key && key !== waveSeen[i]) {
      waveSeen[i] = key;
      fetchWave(i, d.load_id);
    }
  });
  await listen<EngineSnapshot>("engine", (e) => {
    useEngine.setState({ snap: e.payload, at: performance.now() });
    syncWaves(e.payload);
  });
  await listen<number>("track-info-synced", () => useApp.setState((s) => ({ infoSynced: s.infoSynced + 1 })));
  await listen<string>("toast", (e) => useApp.getState().toast(e.payload));
  await listen<StemJob[]>("stems", (e) => useApp.setState({ stemJobs: e.payload }));
  await listen<{ running: boolean; done: number; total: number; current: string | null; failed: number }>("analyse", (e) => useApp.setState({ analysing: e.payload.running ? e.payload : null }));
  await listen<[number, number]>("stems-model", (e) => useApp.setState({ stemModel: e.payload[0] >= e.payload[1] ? null : e.payload }));
  await listen<CastStatus>("cast", (e) => {
    const prev = useApp.getState().cast;
    useApp.setState({ cast: e.payload });
    if (e.payload.state === "error" && prev?.state !== "error") useApp.getState().toast(`Casting stopped: ${e.payload.error}`);
  });
  await listen<DownloadStatus>("downloads", (e) => {
    const was = useApp.getState().dl;
    useApp.setState({ dl: e.payload });
    const going = (d: DownloadStatus) => d.items.filter((p) => p.state === "queued" || p.state === "downloading" || p.state === "waiting").length;
    const toast = useApp.getState().toast;
    if (going(was) > 0 && going(e.payload) === 0) {
      // Finished (not cancelled: then nothing's left in the list either).
      const failed = e.payload.items.filter((p) => p.state === "error").length;
      const done = was.total - (was.items.filter((p) => p.state === "error").length);
      if (failed) toast(`Downloads finished · ${failed} failed`, { label: "See why", run: () => useApp.getState().go({ name: "downloads" }) });
      else if (was.done + 1 >= was.total && done > 0) toast(done === 1 ? "Download finished" : `${done} downloads finished`);
    }
    if (e.payload.disk_full && !was.disk_full) toast("Downloads paused: the disk is full", { label: "Downloads", run: () => useApp.getState().go({ name: "downloads" }) });
  });
  await listen<NetState>("network", (e) => {
    const was = useApp.getState().net;
    useApp.setState({ net: e.payload });
    if (!was.offline && e.payload.offline && !e.payload.forced) useApp.getState().toast("Can't reach your server: playing downloads only");
    if (was.offline && !e.payload.offline && !was.forced) useApp.getState().toast("Back online");
  });
  await listen("downloads-changed", () => useApp.getState().refreshDownloads());
  await listen<import("./api").UpdateStatus>("update-available", (e) => {
    const had = useApp.getState().update;
    useApp.setState({ update: e.payload });
    if (!had && e.payload.latest) useApp.getState().toast(`Deckify ${e.payload.latest.version} is available`, { label: "See what's new", run: () => useApp.getState().go({ name: "settings" }) });
  });
  await listen<[number, number]>("update-progress", (e) => useApp.setState({ updateProgress: e.payload }));
  await listen<string>("update-installed", (e) => useApp.getState().toast(`Installed Deckify ${e.payload}. Restarting…`));
  const { local } = await import("./source");
  const refreshLocal = () => local.status().then((localStatus) => useApp.setState({ localStatus }));
  refreshLocal();
  await listen<{ done: number; total: number }>("local-scan", (e) => {
    const st = useApp.getState().localStatus;
    useApp.setState({ localStatus: st ? { ...st, scanning: e.payload.done < e.payload.total, done: e.payload.done, total: e.payload.total } : st });
  });
  await listen("local-changed", () => {
    refreshLocal();
    useApp.setState({ localVersion: useApp.getState().localVersion + 1 });
  });
  await listen<{ deck: number; loadId: number }>("deck-analysis", (e) => fetchWave(e.payload.deck, e.payload.loadId));
}

/** The big now-playing view covers the app (open and settled): what's under it needn't draw. */
export function npCovered(): boolean {
  return document.body.classList.contains("np-covered");
}

/** Interpolated playback position for smooth animation between 30 Hz engine events. */
export function livePos(deck: number): number {
  const { snap, at } = useEngine.getState();
  if (!snap) return 0;
  const d = snap.decks[deck];
  // Under the hand the record moves with the hand, not at the deck's speed: no projecting ahead.
  if (!d.playing || d.buffering || d.scratching) return d.pos;
  const dt = (performance.now() - at) / 1000;
  return Math.min(d.pos + Math.min(dt, 0.25) * d.rate, d.duration || Infinity);
}

function replanMessage(planned: boolean, analysing: number) {
  if (planned) return "Queue replanned for smooth mixing";
  if (analysing) return `Analysing ${analysing} new song${analysing === 1 ? "" : "s"} first. The queue is replanned when that's done`;
  return "Nothing to replan yet: add a few more songs";
}

/** Re-plan the rest of the queue into one smooth running order. */
export async function replanQueue() {
  const r = await cmd.queueReplan().catch(() => null);
  useApp.getState().toast(replanMessage(r?.planned ?? false, r?.analysing ?? 0));
}

/** Mix songs through the rest of the queue, with a toast offering to replan the lot. */
export async function mixIntoQueue(songs: Song[]) {
  const n = await cmd.queueScatter(songs);
  if (!n) useApp.getState().toast("Already in the queue");
}
