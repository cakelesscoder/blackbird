import { invoke } from "@tauri-apps/api/core";

// ---------- Subsonic types (only the fields we use) ----------
export interface Song {
  id: string;
  title: string;
  artist?: string;
  artistId?: string;
  album?: string;
  albumId?: string;
  albumArtist?: string;
  coverArt?: string;
  duration?: number;
  track?: number;
  discNumber?: number;
  year?: number;
  suffix?: string;
  bitRate?: number;
  /** OpenSubsonic (Navidrome): Hz, bits and channels of the file. */
  samplingRate?: number;
  bitDepth?: number;
  channelCount?: number;
  starred?: string;
  /** 1–5 stars, absent when unrated. */
  userRating?: number;
  genre?: string;
  [k: string]: unknown;
}

export interface Album {
  id: string;
  name: string;
  artist?: string;
  artistId?: string;
  coverArt?: string;
  songCount?: number;
  duration?: number;
  year?: number;
  genre?: string;
  starred?: string;
  song?: Song[];
}

export interface Artist {
  id: string;
  name: string;
  albumCount?: number;
  coverArt?: string;
  artistImageUrl?: string;
  album?: Album[];
}

export interface Playlist {
  id: string;
  name: string;
  songCount?: number;
  duration?: number;
  coverArt?: string;
  entry?: Song[];
}

export interface SessionInfo {
  url: string;
  user: string;
  name?: string;
  auth: string;
}

/** "auto": a stem blend when both decks have stems, else a bass swap (as Auto DJ chooses). */
export type MixStyleName = "auto" | "fade" | "bass" | "filter" | "stems";

export type Repeat = "off" | "all" | "one";

export interface EqSettings {
  enabled: boolean;
  gains: number[];
  preamp: number;
  auto_headroom: boolean;
  preset: string;
}

export interface GenreFocus { seed: string; width: number; genres: string[] }
/** An era mix steering Auto DJ's radio ("Summer 2010"). */
export interface EraFocus { label: string; album_count: number }

export interface PlayerView {
  /** A genre mix is playing: Auto DJ's radio keeps to these genres. */
  genre_focus: GenreFocus | null;
  era_focus: EraFocus | null;
  queue: Song[];
  index: number | null;
  repeat: Repeat;
  shuffle: boolean;
  auto: boolean;
  active: number;
  deck_songs: [Song | null, Song | null];
  /** Where each deck's audio came from. */
  deck_sources: [SourceInfo | null, SourceInfo | null];
  /** "auto" | "original" | a bitrate the server transcodes to. */
  stream_quality: string;
  /** What downloads are saved as: "original" | a bitrate. */
  download_quality: string;
  crossfade: number;
  /** Mix length Auto DJ actually uses (crossfade, or automatic ~16 s in DJ mode; 0 = gapless). */
  mix_secs: number;
  sync_mix: boolean;
  volume: number;
  dj_mode: boolean;
  other_media: "pause" | "duck" | "ignore";
  normalize: "off" | "track" | "album";
  restore_tempo: boolean;
  /** Auto DJ continues past the queue with similar songs. */
  radio: boolean;
  /** Re-send song details to a Cast speaker on each new track. */
  cast_video: boolean;
  cast_smooth: boolean;
  /** DJ mode: separate stems for every track loaded onto a deck. */
  stems_auto: boolean;
  /** How much of each track Auto DJ plays before mixing out. */
  mix_play: "full" | "medium" | "short" | "varied";
  /** Auto DJ blends on separated stems when both tracks have them. */
  mix_stems: boolean;
  /** Auto DJ plays live recordings (false: skips them). */
  mix_live: boolean;
  /** Mix on hot cue N (1-8): out at the playing song's cue N, in from the next one's. 0 = off. */
  mix_cue?: number;
  /** Separations run side by side: 0 = automatic, otherwise exactly this many. */
  stems_parallel: number;
  use_gpu: boolean;
  /** Output at each track's own sample rate. */
  hires_out?: boolean;
  pause_others: boolean;
  inhibit_idle: boolean;
  eq: EqSettings;
  hotcues: [(number | null)[], (number | null)[]];
  /** Cached BPM / key ([tonic, minor]) for queued songs analysed before. */
  track_info: Record<string, { bpm: number | null; key: [number, boolean] | null }>;
  /** The Auto DJ's plan for the next mix. */
  automix: AutoMix | null;
}

export interface AutoMix {
  to: number;
  /** Outgoing position where the mix starts (null: as late as fits). */
  out_at: number | null;
  /** Where the incoming track starts. */
  in_at: number;
  secs: number;
  style: string;
  sync: boolean;
  reason: string;
  custom: boolean;
  bar_secs: number;
  /** BPM both tracks play at during the mix (the incoming track's own tempo). */
  target_bpm: number | null;
  /** Seconds the outgoing track takes to ease to target_bpm before the mix (0 = no ramp). */
  lead_secs: number;
  /** That ramp is under way. */
  ramping: boolean;
}

export interface LyricLine { t: number | null; text: string }
export interface Lyrics { source: string; synced: boolean; instrumental: boolean; lines: LyricLine[] }

export interface SharePerms { queue: boolean; playback: boolean; mix: boolean }
export interface ShareStatus { on: boolean; url: string | null; qr_svg: string | null; perms: SharePerms; clients: string[]; listeners: number; firewall: string | null; subnet: string | null }
export interface CastDevice { id: string; name: string; model: string; host: string; port: number; video: boolean }
export interface MaStatus { connected: boolean; url: string | null; found: string | null; found_name: string | null; error: string | null }
export interface CastStatus { state: "idle" | "connecting" | "playing" | "error"; device: CastDevice | null; error: string | null; volume: number; mute_local: boolean; lag: number | null; drift: number | null; video: boolean; note: string | null }

export interface StemJob {
  song_id: string;
  title: string;
  state: "queued" | "waiting" | "loading" | "separating" | "done" | "error";
  progress: number;
  eta: number | null;
  error: string | null;
}
export interface MetaRelease { id: string; title: string; artist: string; date: string; country: string; tracks: number; format: string; score: number }
export interface MetaChange { id: string; track: number | null; label: string; old: string; new: string; suggested: boolean }
export interface MetaProposal {
  album_id: string; album: string; artist: string; folder: string | null;
  tracks: { song_id: string; title: string; file: string | null }[];
  release: MetaRelease | null; candidates: MetaRelease[]; changes: MetaChange[];
  cover: { url: string; current: [number, number] | null } | null; note: string | null;
}
export interface MetaApplied { files: number; cover: boolean; rescan: { Ok: null } | { Err: string }; undo_id: string }
export interface MetaUndo { id: string; when: number; album: string; artist: string; files: { path: string }[] }
export interface MetaAuto { status: "fixed" | "ok" | "skipped"; files: number; cover: boolean; changes: number; reason: string | null }
export interface AlbumIssue { id: string; name: string; artist: string; year: number | null; cover_art: string | null; issues: string[] }
export interface TempoCheckSong { song: Song; bpm: number; offset: number }
export interface UpdateRelease { version: string; name: string; notes: string; url: string; published: string; asset: { name: string; url: string; size: number; sha256: string | null } | null }
export interface UpdateStatus {
  current: string; latest: UpdateRelease | null; available: boolean; checked_at: number | null; error: string | null;
  cant_install: string | null; settings: { auto_check: boolean; skip: string | null };
}
export interface StemsMachine { threads: number; memory_gb: number | null; free_gb: number | null; background: number; asked: number; gpu_api: string; stems_on: string | null; beats_on: string | null }
export interface StemsInfo { model_ready: boolean; model_bytes: number; cache_bytes: number; jobs: StemJob[] }

export interface DeckSnapshot {
  load_id: number;
  loaded: boolean;
  playing: boolean;
  pos: number;
  duration: number;
  decoded: number;
  done: boolean;
  buffering: boolean;
  ended: boolean;
  tempo: number;
  tempo_target: number;
  rate: number;
  gain: number;
  volume: number;
  eq: [number, number, number];
  filter: number;
  cue: number;
  bpm: number | null;
  bpm_detected: number | null;
  beat_offset: number;
  analyzed: boolean;
  /** Analysis covers only what has loaded so far: BPM/grid are provisional. */
  analysis_partial: boolean;
  analyzed_secs: number;
  /** Beat-synced to the other deck (follows its tempo and phase). */
  synced: boolean;
  level: number;
  key: { tonic: number; minor: boolean; camelot: number } | null;
  /** Stems are separated (or separating) and loaded. */
  stems: boolean;
  /** How much of the track the stems cover so far (1 = finished). */
  stems_ready: number;
  /** While separating: '1' / '0' per chunk of `stem_chunk_secs` of the track ('' once finished). */
  stem_map: string;
  stem_chunk_secs: number;
  /** A click-to-seek waiting for the bar line: [jumps at, lands on] in track seconds. */
  bar_jump: [number, number] | null;
  /** Stem gains: vocals, drums, bass, other. */
  stem_gain: number[];
  loop_start: number | null;
  loop_end: number | null;
  loop_in: number | null;
  echo: number;
  reverb: number;
  echo_beats: number;
  pfl: boolean;
  scratching: boolean;
  keylock: boolean;
}

export interface EngineSnapshot {
  decks: [DeckSnapshot, DeckSnapshot];
  crossfader: number;
  master: number;
  master_level: number;
  transitioning: boolean;
  output_error: string | null;
  cue_split: boolean;
  cue_volume: number;
  /** 64 log-spaced bands, 0..255 (empty when nothing is playing). */
  spectrum: number[];
  /** Oscilloscope trace of the output, -127..127 (empty when idle). */
  wave: number[];
  mix_progress: { to: number; progress: number } | null;
  /** Seconds recorded, while recording. */
  recording: number | null;
  pads: PadSnap[];
  /** Sampler quantise: 0 off, 1 next beat, 4 next bar. */
  pad_quant: number;
}

export type PadMode = "oneshot" | "hold" | "toggle";
export interface PadSnap {
  loaded: boolean;
  name: string;
  playing: boolean;
  /** Waiting for the next beat / bar (quantise). */
  pending: boolean;
  looped: boolean;
  beats: number;
  gain: number;
  mode: PadMode;
  trimmed: boolean;
  start: number;
  end: number;
  progress: number;
}
export const BANK_PADS = 8;
export const PAD_BANKS = 4;

export interface SourceInfo {
  kind: "file" | "download" | "stream";
  /** Transcoded to MP3 at this bitrate (null: the original file). */
  kbps: number | null;
  format: string | null;
}

export interface DownloadEntry {
  path: string;
  size: number;
  song: Song;
  /** "original" or the bitrate it was transcoded to. */
  quality: string;
}

export interface DownloadProgress {
  id: string;
  title: string;
  artist?: string;
  state: "queued" | "downloading" | "waiting" | "done" | "error";
  received: number;
  total: number;
  error?: string;
  quality: string;
  collection?: string;
  /** Waiting: seconds until it tries again. */
  retry_in?: number | null;
  /** Waiting: what went wrong last time. */
  reason?: string | null;
}

export interface DownloadStatus {
  items: DownloadProgress[];
  paused: boolean;
  /** Paused because the disk filled up. */
  disk_full: boolean;
  offline: boolean;
  /** Bytes per second. */
  speed: number;
  /** Bytes still to come. */
  remaining: number;
  done: number;
  total: number;
}

/** Downloads kept together: an album, a playlist, or single songs. */
export interface DownloadCollection {
  key: string;
  kind: "album" | "playlist" | "songs";
  name: string;
  cover_art?: string | null;
  song_ids: string[];
  quality: string;
  sync: boolean;
  added: number;
  have: number;
  bytes: number;
}

export interface DownloadTarget { kind: "album" | "playlist" | "songs"; id?: string; name: string; cover_art?: string | null }

export interface NetState {
  offline: boolean;
  /** You turned offline mode on. */
  forced: boolean;
  /** Measured speed to the server, kbit/s. */
  kbps: number | null;
}

// ---------- commands ----------
type Params = Record<string, string | number | boolean | string[] | undefined>;

export const sub = <T = any>(endpoint: string, params?: Params) =>
  invoke<T>("api", { endpoint, params: params ?? {} });

export const cmd = {
  getSession: () => invoke<SessionInfo | null>("get_session"),
  login: (url: string, user: string, password: string) => invoke<SessionInfo>("login", { url, user, password }),
  logout: () => invoke("logout"),

  playerState: () => invoke<PlayerView>("player_state"),
  engineState: () => invoke<EngineSnapshot>("engine_state"),
  /** `ordered` (default): your order, played straight through; false for a shuffle or mix (Auto DJ mixes it). */
  playQueue: (songs: Song[], index: number, ordered = true) => invoke("play_queue", { songs, index, ordered }),
  playIndex: (index: number) => invoke("play_index", { index }),
  queueAdd: (songs: Song[], next = false) => invoke("queue_add", { songs, next }),
  queueRemove: (index: number) => invoke("queue_remove", { index }),
  queueMove: (from: number, to: number) => invoke("queue_move", { from, to }),
  queueClear: () => invoke("queue_clear"),
  queueInsert: (songs: Song[], at: number) => invoke("queue_insert", { songs, at }),
  queueRemoveMany: (indices: number[]) => invoke("queue_remove_many", { indices }),
  /** Take every song by an artist out of the queue (the one playing stays); how many went. */
  queueRemoveArtist: (id: string | null, name: string | null) => invoke<number>("queue_remove_artist", { id, name }),
  /** Move entries so they start at `to` (current positions); null = right after the playing song. */
  queueMoveMany: (indices: number[], to: number | null) => invoke("queue_move_many", { indices, to }),
  queueClearPlayed: () => invoke("queue_clear_played"),
  queueShuffleUpcoming: () => invoke("queue_shuffle_upcoming"),
  queueReplan: () => invoke<{ planned: boolean; analysing: number }>("queue_replan"),
  next: () => invoke("next"),
  debugFlags: () => invoke<string[]>("debug_flags"),
  /** Mix songs into the rest of the queue, spread through it; resolves to how many were added. */
  queueScatter: (songs: Song[]) => invoke<number>("queue_scatter", { songs }),
  flowOrder: (songs: Song[]) => invoke<Song[]>("flow_order", { songs }),
  skipDeck: (deck: number) => invoke("skip_deck", { deck }),
  prev: () => invoke("prev"),
  togglePlay: () => invoke("toggle_play"),
  seek: (secs: number) => invoke("seek", { secs }),
  setShuffle: (on: boolean) => invoke("set_shuffle", { on }),
  setRepeat: (mode: Repeat) => invoke("set_repeat", { mode }),
  setCrossfade: (secs: number, sync: boolean) => invoke("set_crossfade", { secs, sync }),
  setVolume: (volume: number) => invoke("set_volume", { volume }),
  setAuto: (on: boolean) => invoke("set_auto", { on }),
  setEq: (eq: EqSettings) => invoke("set_eq", { eq }),
  setDjMode: (on: boolean) => invoke("set_dj_mode", { on }),
  setNormalize: (mode: string) => invoke("set_normalize", { mode }),
  setRestoreTempo: (on: boolean) => invoke("set_restore_tempo", { on }),
  setMixPlay: (play: "full" | "medium" | "short" | "varied") => invoke("set_mix_play", { play }),
  setMixStems: (on: boolean) => invoke("set_mix_stems", { on }),
  setMixCue: (n: number) => invoke("set_mix_cue", { n }),
  setMixLive: (on: boolean) => invoke("set_mix_live", { on }),
  radioStation: () => invoke("radio_station"),
  setRadio: (on: boolean) => invoke("set_radio", { on }),
  setCastVideo: (on: boolean) => invoke("set_cast_video", { on }),
  debugCastVideo: (on: boolean) => invoke<string | null>("debug_cast_video", { on }),
  debugSendspin: (on: boolean, lead?: number) => invoke<string | null>("debug_sendspin", { on, lead }),
  setCastSmooth: (on: boolean) => invoke("set_cast_smooth", { on }),
  openUrl: (url: string) => invoke("open_url", { url }),
  castResync: () => invoke("cast_resync"),
  metafixSettings: () => invoke<{ folder: string | null }>("metafix_settings"),
  metafixSetFolder: (folder: string | null) => invoke<void>("metafix_set_folder", { folder }),
  metafixPropose: (albumId: string, release?: string) => invoke<MetaProposal>("metafix_propose", { albumId, release: release ?? null }),
  metafixApply: (albumId: string, changes: string[], cover: boolean) => invoke<MetaApplied>("metafix_apply", { albumId, changes, cover }),
  metafixHistory: () => invoke<MetaUndo[]>("metafix_history"),
  metafixUndo: (id: string) => invoke<number>("metafix_undo", { id }),
  metafixCheck: () => invoke<AlbumIssue[]>("metafix_check"),
  metafixAuto: (albumId: string) => invoke<MetaAuto>("metafix_auto", { albumId }),
  metafixAlbums: () => invoke<AlbumIssue[]>("metafix_albums"),
  serverRescan: () => invoke<void>("server_rescan"),
  updateStatus: () => invoke<UpdateStatus>("update_status"),
  updateCheck: () => invoke<UpdateStatus>("update_check"),
  updateSettings: (p: { autoCheck?: boolean; skip?: string; clearSkip?: boolean }) => invoke<UpdateStatus["settings"]>("update_settings", { autoCheck: p.autoCheck ?? null, skip: p.skip ?? null, clearSkip: p.clearSkip ?? null }),
  updateInstall: () => invoke<void>("update_install"),
  stemsMachine: () => invoke<StemsMachine>("stems_machine"),
  stemsInfo: () => invoke<StemsInfo>("stems_info"),
  stemsDownloadModel: () => invoke("stems_download_model"),
  stemsSeparate: (deck: number) => invoke("stems_separate", { deck }),
  stemsCancel: (songId: string) => invoke("stems_cancel", { songId }),
  deckStem: (deck: number, stem: number, gain: number) => invoke("deck_stem", { deck, stem, gain }),
  stemsClearCache: () => invoke("stems_clear_cache"),
  setStemsAuto: (on: boolean) => invoke("set_stems_auto", { on }),
  setUseGpu: (on: boolean) => invoke("set_use_gpu", { on }),
  setHiresOut: (on: boolean) => invoke("set_hires_out", { on }),
  uiDemand: (visible: boolean, viz: boolean) => invoke("ui_demand", { visible, viz }),
  setStemsParallel: (n: number) => invoke("set_stems_parallel", { n }),
  /** Genre name -> [tree sort key, family]. */
  genreInfo: (genres: string[]) => invoke<Record<string, [string, string | null, string | null]>>("genre_info", { genres }),
  genreDistances: (seed: string, genres: string[]) => invoke<number[]>("genre_distances", { seed, genres }),
  /** A shuffled mix from genres within `width` of `genre` (0 just it … 4 anything); Auto DJ radio then keeps to them. */
  /** Songs to browse for a picked genre (narrow or wide), and whether the list was cut short. */
  genreSongs: (genre: string, width: number, limit?: number) => invoke<[Song[], boolean]>("genre_songs", { genre, width, limit }),
  genreMix: (genre: string, width: number, size?: number) => invoke<Song[]>("genre_mix", { genre, width, size }),
  clearGenreFocus: () => invoke("clear_genre_focus"),
  eraMix: (songs: Song[], label: string, albums: string[]) => invoke<Song[]>("era_mix", { songs, label, albums }),
  clearEraFocus: () => invoke("clear_era_focus"),
  analyseSongs: (songs: Song[]) => invoke("analyse_songs", { songs }),
  analyseCancel: () => invoke("analyse_cancel"),
  analysisOutdated: () => invoke<number>("analysis_outdated"),
  updateLibraryAnalysis: () => invoke("update_library_analysis"),
  automixOverride: (o: { to_song: string; out_at: number | null; in_at: number; bars: number; style: string } | null) => invoke("automix_override", { o }),
  trackInfo: (ids: string[]) => invoke<Record<string, { bpm: number | null; key: [number, boolean] | null }>>("track_info", { ids }),
  setMediaBehaviour: (otherMedia: string, pauseOthers: boolean, inhibitIdle: boolean) =>
    invoke("set_media_behaviour", { otherMedia, pauseOthers, inhibitIdle }),

  deckLoad: (deck: number, song: Song) => invoke("deck_load", { deck, song }),
  deckToggle: (deck: number) => invoke("deck_toggle", { deck }),
  deckCue: (deck: number) => invoke("deck_cue", { deck }),
  /** `quantize`: finish the current bar, then carry on from the bar nearest `secs`. */
  deckSeek: (deck: number, secs: number, quantize = false) => invoke("deck_seek", { deck, secs, quantize }),
  deckSet: (deck: number, param: string, value: number) => invoke("deck_set", { deck, param, value }),
  deckSync: (deck: number) => invoke<boolean>("deck_sync", { deck }),
  deckSetBpm: (deck: number, bpm: number | null) => invoke("deck_set_bpm", { deck, bpm }),
  deckLoop: (deck: number, action: "beats" | "halve" | "double" | "mark" | "exit", beats?: number) => invoke("deck_loop", { deck, action, beats }),
  mixTo: (to: number, bars: number, style: MixStyleName) => invoke<number>("mix_to", { to, bars, style }),
  mixCancel: () => invoke("mix_cancel"),
  deckKeylock: (deck: number, on: boolean) => invoke("deck_keylock", { deck, on }),
  padTrigger: (pad: number) => invoke("pad_trigger", { pad }),
  padRelease: (pad: number) => invoke("pad_release", { pad }),
  padLoadFile: (pad: number, path: string) => invoke("pad_load_file", { pad, path }),
  padEdit: (pad: number, edit: { name?: string; mode?: PadMode; start?: number; end?: number; gain?: number }) => invoke("pad_edit", { pad, edit }),
  padSwap: (a: number, b: number) => invoke("pad_swap", { a, b }),
  padPeaks: (pad: number, bins?: number) => invoke<number[]>("pad_peaks", { pad, bins }),
  padQuant: (beats: number) => invoke("pad_quant", { beats }),
  padBank: (bank: number) => invoke("pad_bank", { bank }),
  padCapture: (deck: number, pad: number, beats?: number) => invoke<string>("pad_capture", { deck, pad, beats }),
  padLoad: (pad: number, song: Song) => invoke("pad_load", { pad, song }),
  padClear: (pad: number) => invoke("pad_clear", { pad }),
  padGain: (pad: number, gain: number) => invoke("pad_gain", { pad, gain }),
  padsStop: () => invoke("pads_stop"),
  padsReset: () => invoke("pads_reset"),
  midiStatus: () => invoke<MidiStatus>("midi_status"),
  midiLearn: (action: string | null, deck: number) => invoke("midi_learn", { action, deck }),
  midiClear: (action: string, deck: number) => invoke("midi_clear", { action, deck }),
  midiInvert: (key: string, invert: boolean) => invoke("midi_invert", { key, invert }),
  deckGrid: (deck: number, action: "shift" | "downbeat" | "bpm" | "reset", value?: number) => invoke<[number, number]>("deck_grid", { deck, action, value }),
  recordStart: () => invoke<string>("record_start"),
  recordStop: () => invoke<[string, number]>("record_stop"),
  deckScratch: (deck: number, action: "start" | "move" | "end", delta?: number, both?: boolean) => invoke("deck_scratch", { deck, action, delta, both }),
  deckHotcue: (deck: number, n: number, action?: "press" | "clear") => invoke("deck_hotcue", { deck, n, action }),
  setCueMode: (split: boolean, volume: number) => invoke("set_cue_mode", { split, volume }),
  setCrossfader: (x: number) => invoke("set_crossfader", { x }),
  /** Songs for the by-ear tempo check (see TempoCheck). */
  /** From `songs` when given, else the whole library. */
  tempoCheckSongs: (count: number, songs?: Song[]) => invoke<TempoCheckSong[]>("tempo_check_songs", { count, songs: songs ?? null }),
  /** A WAV clip of a song, prefixed with its start in seconds (little-endian f64). */
  tempoClip: (song: Song, at: number, secs: number) => invoke<ArrayBuffer>("tempo_clip", { song, at, secs }),
  tempoVote: (song: Song, detected: number, chosen: number | null) => invoke("tempo_vote", { song, detected, chosen }),
  getWaveform: (deck: number) => invoke<ArrayBuffer>("get_waveform", { deck }),

  /** `quality`: "original" or a bitrate (default: the download quality setting). */
  downloadSongs: (songs: Song[], target?: DownloadTarget, quality?: string) => invoke("download_songs", { songs, target: target ?? null, quality: quality ?? null }),
  listDownloads: () => invoke<DownloadEntry[]>("list_downloads"),
  downloadCollections: () => invoke<DownloadCollection[]>("download_collections"),
  downloadProgress: () => invoke<DownloadStatus>("download_progress"),
  deleteDownload: (id: string) => invoke("delete_download", { id }),
  removeDownloadCollection: (key: string) => invoke("remove_download_collection", { key }),
  downloadsPause: (on: boolean) => invoke("downloads_pause", { on }),
  /** Stop downloads: all, one collection's (`key`), or one song (`id`). */
  downloadsCancel: (key?: string, id?: string) => invoke("downloads_cancel", { key: key ?? null, id: id ?? null }),
  /** Try failed downloads again (all, or one); ones waiting to retry go straight away. */
  downloadsRetry: (id?: string) => invoke("downloads_retry", { id: id ?? null }),
  /** Clear failed downloads from the list (all, or one). */
  downloadsDismiss: (id?: string) => invoke("downloads_dismiss", { id: id ?? null }),
  /** Returns how many songs are to download. */
  downloadCollectionQuality: (key: string, quality: string) => invoke<number>("download_collection_quality", { key, quality }),
  downloadCollectionSync: (key: string, on: boolean) => invoke("download_collection_sync", { key, on }),
  downloadsSync: () => invoke<number>("downloads_sync"),
  downloadsStorage: () => invoke<{ dir: string; used: number; free: number | null }>("downloads_storage"),
  downloadCoverIds: () => invoke<string[]>("download_cover_ids"),
  downloadsDir: () => invoke<string>("downloads_dir"),
  networkState: () => invoke<NetState>("network_state"),
  setOfflineMode: (on: boolean) => invoke("set_offline_mode", { on }),
  setStreamQuality: (quality: string) => invoke("set_stream_quality", { quality }),
  setDownloadQuality: (quality: string) => invoke("set_download_quality", { quality }),

  lyrics: (song: Song, online: boolean, refresh = false) => invoke<Lyrics>("lyrics", { song, online, refresh }),
  shareStart: () => invoke<ShareStatus>("share_start"),
  shareStop: () => invoke("share_stop"),
  shareStatus: () => invoke<ShareStatus>("share_status"),
  shareSetPerms: (perms: SharePerms) => invoke("share_set_perms", { perms }),
  castDiscover: () => invoke<CastDevice[]>("cast_discover"),
  castStart: (id: string, muteLocal: boolean) => invoke("cast_start", { id, muteLocal }),
  castStop: () => invoke("cast_stop"),
  maStatus: (find = false) => invoke<MaStatus>("ma_status", { find }),
  maLogin: (url: string, username: string, password: string) => invoke<MaStatus>("ma_login", { url, username, password }),
  maLogout: () => invoke("ma_logout"),
  maLoginBrowser: (url: string) => invoke<MaStatus>("ma_login_browser", { url }),
  maLoginCancel: () => invoke("ma_login_cancel"),
  castStatus: () => invoke<CastStatus>("cast_status"),
  castVolume: (volume: number) => invoke("cast_volume", { volume }),
  castMuteLocal: (on: boolean) => invoke("cast_mute_local", { on }),
};

export const WAVE_BINS_PER_SEC = 100;

// ---------- USB DAC hardware EQ (WalkPlay DSP: EPZ TP35 Pro, ...) ----------
export type PeqKind = "PK" | "LS" | "HS";
export interface PeqBand { kind: PeqKind; freq: number; gain: number; q: number }
export interface PeqProfile { preamp: number; bands: PeqBand[] }
export interface PeqDevice { id: string; name: string; vid: number; pid: number; serial: string; bands: number; tested: boolean; access: boolean }
export interface PeqStatus { devices: PeqDevice[]; can_grant: boolean; rule_path: string; rule: string }
export interface PeqExtras { dac_filter: number | null; high_gain: boolean | null; firmware: string | null }
export const peq = {
  status: () => invoke<PeqStatus>("peq_status"),
  read: (id: string) => invoke<PeqProfile>("peq_read", { id }),
  /** save: also store in the DAC's flash (and read it back); otherwise just play it now. */
  write: (id: string, profile: PeqProfile, save: boolean) => invoke<PeqProfile>("peq_write", { id, profile, save }),
  extras: (id: string) => invoke<PeqExtras>("peq_extras", { id }),
  setDacFilter: (id: string, value: number) => invoke("peq_set_dac_filter", { id, value }),
  setHighGain: (id: string, on: boolean) => invoke("peq_set_high_gain", { id, on }),
  grantAccess: () => invoke<PeqStatus>("peq_grant_access"),
};

export interface MidiBinding {
  action: string;
  deck: number;
  mode: "abs" | "rel64" | "rel2c" | "button";
  invert: boolean;
}

export interface MidiStatus {
  devices: [string, string | null][];
  bindings: Record<string, MidiBinding>;
  learning: [string, number] | null;
  actions: [string, string, boolean][];
}

/** Shuffle and play: a random order that, where the songs are analysed, is arranged so each
 *  transition is close in tempo and key (unanalysed songs are shuffled in after them). */
/** Start a station: one song from `seeds` (a song, or one picked from an album or artist)
 *  plays now, and radio builds a full queue of similar music after it straight away.
 *  `_radioOn` is unused: starting a station always switches radio on. */
export async function startRadio(seeds: Song[], _radioOn?: boolean) {
  const seed = seeds[Math.floor(Math.random() * seeds.length)];
  if (!seed) return;
  await cmd.playQueue([seed], 0);
  await cmd.setAuto(true);
  await cmd.radioStation();
}

export async function playShuffled(songs: Song[], limit?: number) {
  const a = [...songs];
  for (let i = a.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [a[i], a[j]] = [a[j], a[i]];
  }
  const pick = limit ? a.slice(0, limit) : a;
  await cmd.playQueue(await cmd.flowOrder(pick).catch(() => pick), 0, false);
}
