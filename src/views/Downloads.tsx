import type React from "react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { cmd, DownloadCollection, DownloadTarget, playShuffled, Song } from "../lib/api";
import { useApp } from "../lib/store";
import { coverUrl, fmtBytes, fmtDuration } from "../lib/util";
import { confirmBox } from "../lib/playlists";
import { TrackTable } from "../components/TrackTable";
import { ICheck, IChevronDown, IClose, IDownload, IPause, IPlane, IPlay, IRefresh, IShuffle, ITrash } from "../components/Icons";
import type { DownloadProgress } from "../lib/api";

// ---------- quality ----------

export interface QualityOpt { q: string; name: string; detail: string }

/** What downloads can be saved as. */
export const DL_QUALITIES: QualityOpt[] = [
  { q: "original", name: "Original", detail: "The file as it is on the server (FLAC stays lossless)" },
  { q: "320", name: "High", detail: "MP3 320 kbps: sounds the same to most ears, a third of a FLAC" },
  { q: "192", name: "Standard", detail: "MP3 192 kbps: good on headphones, about 1.4 MB a minute" },
  { q: "128", name: "Space saver", detail: "MP3 128 kbps: fits the most music, about 1 MB a minute" },
];

/** What streaming can ask the server for. */
export const STREAM_QUALITIES: QualityOpt[] = [
  { q: "auto", name: "Auto", detail: "The original on a fast connection, a smaller MP3 when it's slow" },
  { q: "original", name: "Original", detail: "Always the file as it is" },
  { q: "320", name: "320", detail: "MP3 320 kbps" },
  { q: "192", name: "192", detail: "MP3 192 kbps" },
  { q: "128", name: "128", detail: "MP3 128 kbps" },
  { q: "64", name: "64", detail: "MP3 64 kbps: for very slow connections (in-flight Wi-Fi)" },
];

export function qualityLabel(q: string): string {
  if (q === "original") return "Original";
  if (q === "auto") return "Auto";
  return `MP3 ${q}`;
}

/** The song's own bitrate (kbps): the server's figure, or a guess from its format. */
function songKbps(s: Song): number {
  if (s.bitRate) return s.bitRate;
  const x = (s.suffix ?? "").toLowerCase();
  return ["flac", "alac", "wav", "aiff", "aif", "ape", "wv", "dsf"].includes(x) ? 1000 : ["m4a", "aac", "ogg", "opus"].includes(x) ? 256 : 320;
}

/** Bytes `songs` take saved at `q` (a lossy file already under the bitrate is kept as it is). */
export function estimateBytes(songs: Song[], q: string): number {
  let n = 0;
  for (const s of songs) {
    const secs = s.duration ?? 240;
    const own = typeof s.size === "number" ? (s.size as number) : (secs * songKbps(s) * 1000) / 8;
    const k = Number(q);
    n += q === "original" || !k || songKbps(s) <= k + 16 ? own : (secs * k * 1000) / 8;
  }
  return n;
}

export function fmtSpeed(bytesPerSec: number): string {
  if (bytesPerSec >= 1024 * 1024) return `${(bytesPerSec / 1024 / 1024).toFixed(1)} MB/s`;
  return `${Math.max(1, Math.round(bytesPerSec / 1024))} KB/s`;
}

function fmtEta(secs: number): string {
  if (!isFinite(secs) || secs <= 0) return "";
  if (secs < 60) return "under a minute";
  if (secs < 3600) return `about ${Math.round(secs / 60)} min`;
  return `about ${Math.floor(secs / 3600)} hr ${Math.round((secs % 3600) / 60)} min`;
}

/** A small menu under a button; closes on an outside click or Escape. */
function Popover({ anchor, onClose, children, align = "left" }: { anchor: HTMLElement; onClose: () => void; children: React.ReactNode; align?: "left" | "right" }) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);
  useLayoutEffect(() => {
    const r = anchor.getBoundingClientRect();
    const w = ref.current?.offsetWidth ?? 280;
    const h = ref.current?.offsetHeight ?? 200;
    let left = align === "right" ? r.right - w : r.left;
    left = Math.max(8, Math.min(left, window.innerWidth - w - 8));
    let top = r.bottom + 6;
    if (top + h > window.innerHeight - 8) top = Math.max(8, r.top - h - 6);
    setPos({ left, top });
  }, [anchor, align]);
  useEffect(() => {
    const down = (e: PointerEvent) => {
      if (!ref.current?.contains(e.target as Node) && !anchor.contains(e.target as Node)) onClose();
    };
    const key = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("pointerdown", down);
    window.addEventListener("keydown", key);
    return () => { window.removeEventListener("pointerdown", down); window.removeEventListener("keydown", key); };
  }, [anchor, onClose]);
  return (
    <div ref={ref} className="menu dl-pop" style={{ left: pos?.left ?? -9999, top: pos?.top ?? -9999 }}>
      {children}
    </div>
  );
}

/** Choose a quality, with what each would take on disk. */
function QualityList({ songs, current, onPick, title }: { songs: Song[]; current?: string; onPick: (q: string) => void; title: string }) {
  const free = useFreeSpace();
  return (
    <>
      <div className="menu-head"><span>{title}</span></div>
      {DL_QUALITIES.map((o) => {
        const bytes = estimateBytes(songs, o.q);
        const tight = free != null && bytes > free;
        return (
          <button key={o.q} className={`dl-q ${current === o.q ? "on" : ""}`} onClick={() => onPick(o.q)} disabled={tight} title={tight ? "Not enough free space" : o.detail}>
            <span className="dl-q-main">
              <b>{o.name}</b>
              <span className="dim small">{o.q === "original" ? "as on the server" : `MP3 ${o.q} kbps`}</span>
            </span>
            <span className="dl-q-size">{o.q === "original" ? "" : "≈ "}{fmtBytes(bytes)}</span>
            {current === o.q && <ICheck size={13} />}
          </button>
        );
      })}
      <div className="dl-pop-foot dim small">
        {songs.length} {songs.length === 1 ? "track" : "tracks"} · {fmtDuration(songs.reduce((a, s) => a + (s.duration ?? 0), 0))}
        {free != null && ` · ${fmtBytes(free)} free`}
      </div>
    </>
  );
}

function useFreeSpace(): number | null {
  const [free, setFree] = useState<number | null>(null);
  useEffect(() => { cmd.downloadsStorage().then((s) => setFree(s.free)).catch(() => {}); }, []);
  return free;
}

/**
 * Download an album / playlist / list of songs. One click downloads at your usual quality;
 * the arrow picks another (with the size each would take), which becomes the usual one.
 */
export function DownloadButton({ songs, target }: { songs: Song[]; target?: DownloadTarget }) {
  const downloads = useApp((s) => s.downloads);
  const items = useApp((s) => s.dl.items);
  const toast = useApp((s) => s.toast);
  const quality = useApp((s) => s.player?.download_quality ?? "original");
  const offline = useApp((s) => s.net.offline);
  const paused = useApp((s) => s.dl.paused);
  const [menu, setMenu] = useState<HTMLElement | null>(null);
  const have = songs.filter((s) => downloads.has(s.id)).length;
  const ids = useMemo(() => new Set(songs.map((s) => s.id)), [songs]);
  const active = items.filter((p) => ids.has(p.id) && p.state !== "error" && p.state !== "done");
  const pending = active.length;
  const qualities = new Set(songs.map((s) => downloads.get(s.id)?.quality).filter(Boolean));
  const haveQ = qualities.size === 1 ? [...qualities][0]! : null;

  const start = async (q: string) => {
    setMenu(null);
    if (q !== quality) cmd.setDownloadQuality(q);
    await cmd.downloadSongs(songs, target, q);
    const todo = songs.length - (haveQ === q ? have : 0);
    toast(`Downloading ${todo === 1 && songs.length === 1 ? `"${songs[0].title}"` : `${todo} tracks`} · ${qualityLabel(q)}`);
  };
  const remove = async () => {
    setMenu(null);
    if (target && target.kind !== "songs" && target.id) await cmd.removeDownloadCollection(`${target.kind}:${target.id}`);
    else for (const s of songs) await cmd.deleteDownload(s.id);
    useApp.getState().refreshDownloads();
    toast("Removed downloads");
  };

  if (pending > 0) {
    const got = songs.length - pending;
    const frac = active.reduce((a, p) => a + (p.total ? Math.min(1, p.received / p.total) : 0), 0);
    const key = target?.id && target.kind !== "songs" ? `${target.kind}:${target.id}` : null;
    const stop = () => {
      setMenu(null);
      if (key) cmd.downloadsCancel(key);
      else for (const p of active) cmd.downloadsCancel(undefined, p.id);
      toast("Stopped downloading");
    };
    return (
      <span className="dl-split">
        <button className="btn dl-going" title={paused ? "Downloads are paused" : "Downloading: click for options"} onClick={(e) => setMenu(menu ? null : e.currentTarget.parentElement)}
          style={{ ["--p" as string]: `${((got + frac) / songs.length) * 100}%` }}>
          {paused ? <IPause size={14} /> : <IDownload size={14} />} {got}/{songs.length}
        </button>
        {menu && (
          <Popover anchor={menu} onClose={() => setMenu(null)}>
            <div className="menu-head"><span>{paused ? "Paused" : "Downloading"} · {got} of {songs.length}</span></div>
            {paused
              ? <button className="menu-item" onClick={() => { setMenu(null); cmd.downloadsPause(false); }}><span className="mi-icon"><IPlay size={14} /></span><span className="mi-label">Resume downloads</span></button>
              : <button className="menu-item" onClick={() => { setMenu(null); cmd.downloadsPause(true); }}><span className="mi-icon"><IPause size={14} /></span><span className="mi-label">Pause all downloads</span></button>}
            <button className="menu-item" onClick={() => { setMenu(null); useApp.getState().go({ name: "downloads" }); }}><span className="mi-icon"><IDownload size={14} /></span><span className="mi-label">Show progress</span></button>
            <div className="sep" />
            <button className="menu-item danger" onClick={stop}><span className="mi-icon"><IClose size={14} /></span><span className="mi-label">Stop downloading{got > 0 ? " (keep the finished ones)" : ""}</span></button>
          </Popover>
        )}
      </span>
    );
  }
  const done = songs.length > 0 && have === songs.length;
  return (
    <span className="dl-split">
      {done ? (
        <button className="btn dl-done" onClick={(e) => setMenu(e.currentTarget.parentElement)} title="Downloaded: plays offline. Click to change quality or remove">
          <ICheck size={14} /> Downloaded{haveQ && haveQ !== "original" ? ` · ${haveQ}` : ""}
        </button>
      ) : (
        <>
          <button className="btn" disabled={offline} onClick={() => start(quality)} title={`Save for offline listening as ${qualityLabel(quality)}`}>
            <IDownload size={14} /> {have > 0 ? `Download rest (${songs.length - have})` : "Download"}
            <span className="dim small">{quality === "original" ? "" : quality}</span>
          </button>
          <button className="btn dl-caret" disabled={offline} title="Choose quality" onClick={(e) => setMenu(menu ? null : e.currentTarget.parentElement)}><IChevronDown size={13} /></button>
        </>
      )}
      {menu && (
        <Popover anchor={menu} onClose={() => setMenu(null)}>
          <QualityList songs={songs} current={done ? haveQ ?? undefined : quality} title={done ? "Download again as" : "Download as"} onPick={(q) => (done && q === haveQ ? setMenu(null) : start(q))} />
          {(done || have > 0) && (
            <>
              <div className="sep" />
              <button className="menu-item danger" onClick={remove}><span className="mi-icon"><ITrash size={14} /></span><span className="mi-label">Remove download{have > 1 ? "s" : ""}</span></button>
            </>
          )}
        </Popover>
      )}
    </span>
  );
}

// ---------- the Downloads page (and the library while offline) ----------

/** Offline mode switch: the plane button. */
export function OfflineToggle({ compact }: { compact?: boolean }) {
  const net = useApp((s) => s.net);
  const on = net.forced;
  return (
    <button className={`btn ${on ? "accent" : ""} ${compact ? "small" : ""}`} onClick={() => cmd.setOfflineMode(!on)}
      title={on ? "Offline mode is on: only downloads play. Click to go back online" : "Offline mode: play only what's downloaded and don't use the network for music (on a plane, or a metered connection)"}>
      <IPlane size={14} /> {on ? "Offline mode on" : "Offline mode"}
    </button>
  );
}

/** What a download in the list is doing, in words. */
function rowStatus(p: DownloadProgress, paused: boolean, offline: boolean): string {
  switch (p.state) {
    case "error": return p.error ?? "Failed";
    case "downloading": return `${fmtBytes(p.received)} of ${p.quality === "original" ? "" : "≈ "}${fmtBytes(p.total)}`;
    case "waiting":
      if (offline) return "Waiting for the connection";
      return `${p.reason ?? "Interrupted"} · trying again${p.retry_in ? ` in ${p.retry_in} s` : ""}`;
    default:
      if (paused) return p.received > 0 ? `Paused at ${fmtBytes(p.received)}` : "Paused";
      if (offline) return "Waiting for the connection";
      return `Queued · ${qualityLabel(p.quality)}`;
  }
}

function Activity() {
  const dl = useApp((s) => s.dl);
  const net = useApp((s) => s.net);
  const collections = useApp((s) => s.collections);
  const [open, setOpen] = useState(() => localStorage.getItem("dl-details") !== "0");
  const toggle = () => { localStorage.setItem("dl-details", open ? "0" : "1"); setOpen(!open); };
  const failed = dl.items.filter((p) => p.state === "error");
  const going = dl.items.filter((p) => p.state !== "error" && p.state !== "done");
  if (!going.length && !failed.length) return null;
  const partial = going.reduce((a, p) => a + (p.total ? Math.min(1, p.received / p.total) : 0), 0);
  const finished = dl.done - failed.length;
  const frac = dl.total ? (finished + partial) / Math.max(1, dl.total - failed.length) : 0;
  const waiting = dl.paused || dl.offline;
  const running = going.filter((p) => p.state === "downloading").length;
  const head = !going.length
    ? `${failed.length} download${failed.length > 1 ? "s" : ""} failed`
    : dl.disk_full
      ? "Paused: the disk is full"
      : dl.paused
        ? "Paused"
        : dl.offline
          ? net.forced ? "Waiting: offline mode is on" : "Waiting for the connection to come back"
          : `Downloading · ${finished} of ${dl.total - failed.length} done`;
  const eta = dl.speed > 1000 ? fmtEta(dl.remaining / dl.speed) : "";
  const names = new Map(collections.map((c) => [c.key, c.name]));
  // Running ones first, then the rest in order; failed at the end.
  const rows = [...going.filter((p) => p.state === "downloading"), ...going.filter((p) => p.state !== "downloading"), ...failed];
  const shown = rows.slice(0, 100);
  return (
    <section className={`dl-activity ${waiting ? "waiting" : ""}`}>
      <div className="dl-act-head">
        <div className="dl-act-text">
          <b>{head}</b>
          {going.length > 0 && (
            <span className="dim small">
              {fmtBytes(dl.remaining)} to go
              {!waiting && running > 0 && dl.speed > 0 ? ` · ${fmtSpeed(dl.speed)}` : ""}
              {!waiting && eta ? ` · ${eta} left` : ""}
              {dl.disk_full ? " · free some space, then resume" : ""}
              {failed.length > 0 ? ` · ${failed.length} failed` : ""}
            </span>
          )}
        </div>
        <span className="spacer" />
        {going.length > 0 && (dl.paused
          ? <button className="btn small accent" onClick={() => cmd.downloadsPause(false)}><IPlay size={12} /> Resume</button>
          : <button className="btn small" onClick={() => cmd.downloadsPause(true)}><IPause size={12} /> Pause</button>)}
        {net.forced && going.length > 0 && <button className="btn small" onClick={() => cmd.setOfflineMode(false)}>Go online</button>}
        {failed.length > 0 && !net.offline && <button className="btn small" onClick={() => cmd.downloadsRetry()}><IRefresh size={12} /> Retry {failed.length > 1 ? `${failed.length} failed` : "failed"}</button>}
        {failed.length > 0 && <button className="btn small" title="Clear failed downloads from this list" onClick={() => cmd.downloadsDismiss()}>Clear failed</button>}
        {going.length > 0 && <button className="btn small" onClick={async () => {
          if (going.length > 3 && !(await confirmBox(`Stop all ${going.length} downloads? Songs already downloaded stay.`, "Stop all"))) return;
          cmd.downloadsCancel();
        }}>Cancel all</button>}
        <button className="text-btn" onClick={toggle}>{open ? "Hide" : `Show ${rows.length}`}</button>
      </div>
      {going.length > 0 && <div className="dl-bar big"><i style={{ width: `${Math.max(2, frac * 100)}%` }} /></div>}
      {open && (
        <div className="dl-list">
          {shown.map((p) => {
            const from = p.collection && p.collection !== "songs" ? names.get(p.collection) : null;
            return (
              <div key={p.id} className={`dl-row ${p.state} ${dl.paused && p.state === "queued" ? "paused" : ""}`}>
                <span className="dl-title" title={[p.title, p.artist, from].filter(Boolean).join(" · ")}>
                  {p.title}<span className="dim small">{p.artist ? ` · ${p.artist}` : ""}{from ? ` · ${from}` : ""}</span>
                </span>
                <div className="dl-bar"><i style={{ width: `${p.state === "error" ? 0 : p.total ? Math.min(100, (p.received / p.total) * 100) : 0}%` }} /></div>
                <span className={`dl-status small ${p.state === "error" ? "" : "dim"}`} title={p.state === "error" ? p.error ?? "" : p.reason ?? ""}>{rowStatus(p, dl.paused, dl.offline)}</span>
                <span className="dl-row-acts">
                  {(p.state === "error" || p.state === "waiting") && !net.offline && (
                    <button className="icon-btn small" title={p.state === "error" ? "Try again" : "Try again now"} onClick={() => cmd.downloadsRetry(p.id)}><IRefresh size={13} /></button>
                  )}
                  <button className="icon-btn small" title={p.state === "error" ? "Clear" : "Cancel this song"} onClick={() => (p.state === "error" ? cmd.downloadsDismiss(p.id) : cmd.downloadsCancel(undefined, p.id))}><IClose size={13} /></button>
                </span>
              </div>
            );
          })}
          {rows.length > shown.length && <div className="dim small">and {rows.length - shown.length} more</div>}
        </div>
      )}
    </section>
  );
}

function Cover({ id, size = 300, className = "" }: { id?: string | null; size?: number; className?: string }) {
  const url = coverUrl(id ?? undefined, size);
  return url ? <img className={className} src={url} alt="" loading="lazy" /> : <div className={`${className} art-ph`} />;
}

function collectionSongs(c: DownloadCollection, entries: Map<string, { song: Song }>): Song[] {
  return c.song_ids.map((id) => entries.get(id)?.song).filter((s): s is Song => !!s);
}

function CollectionCard({ c, onOpen }: { c: DownloadCollection; onOpen: () => void }) {
  const downloads = useApp((s) => s.downloads);
  const items = useApp((s) => s.dl.items);
  const mine = items.filter((p) => p.collection === c.key && p.state !== "error" && p.state !== "done");
  const going = mine.length;
  const failed = items.filter((p) => p.collection === c.key && p.state === "error").length;
  const partial = mine.reduce((a, p) => a + (p.total ? Math.min(1, p.received / p.total) : 0), 0);
  const songs = collectionSongs(c, downloads);
  const cover = c.cover_art ?? songs.find((s) => s.coverArt)?.coverArt;
  const total = c.song_ids.length;
  return (
    <div className="card dl-card" onClick={onOpen}>
      <div className="card-art">
        <Cover id={cover} />
        {songs.length > 0 && <button className="card-play" title="Play" onClick={(e) => { e.stopPropagation(); cmd.playQueue(songs, 0); }}><IPlay size={16} /></button>}
        {c.have < total && <div className="dl-card-bar"><i style={{ width: `${((c.have + partial) / total) * 100}%` }} /></div>}
      </div>
      <div className="card-title" title={c.name}>{c.name}</div>
      <div className="card-sub">
        {c.kind === "playlist" ? "Playlist · " : c.kind === "songs" ? "" : ""}
        {c.have < total ? `${c.have} of ${total}` : `${total} ${total === 1 ? "track" : "tracks"}`} · {fmtBytes(c.bytes)}
        {going > 0 && " · downloading"}
        {failed > 0 && <span className="dl-failed"> · {failed} failed</span>}
      </div>
    </div>
  );
}

function CollectionView({ c, onBack }: { c: DownloadCollection; onBack: () => void }) {
  const downloads = useApp((s) => s.downloads);
  const offline = useApp((s) => s.net.offline);
  const toast = useApp((s) => s.toast);
  const songs = collectionSongs(c, downloads);
  const [qMenu, setQMenu] = useState<HTMLElement | null>(null);
  const cover = c.cover_art ?? songs.find((s) => s.coverArt)?.coverArt;
  const missing = c.song_ids.length - songs.length;
  const going = useApp((s) => s.dl.items.filter((p) => p.collection === c.key && p.state !== "error" && p.state !== "done").length);
  const qualities = new Set(songs.map((s) => downloads.get(s.id)?.quality ?? "original"));
  const q = qualities.size === 1 ? [...qualities][0] : null;
  const remove = async () => {
    if (!(await confirmBox(`Remove "${c.name}" from downloads? ${fmtBytes(c.bytes)} is freed (songs another album or playlist also has stay).`, "Remove"))) return;
    await cmd.removeDownloadCollection(c.key);
    await useApp.getState().refreshDownloads();
    onBack();
  };
  return (
    <div className="page">
      <div className="hero">
        <Cover id={cover} size={500} className="hero-art" />
        <div className="hero-meta">
          <button className="text-btn eyebrow-btn" onClick={onBack}>← Downloads</button>
          <div className="eyebrow">{c.kind === "album" ? "Album" : c.kind === "playlist" ? "Playlist" : "Songs"} · downloaded</div>
          <h1>{c.name}</h1>
          <div className="dim">
            {songs.length} tracks · {fmtDuration(songs.reduce((a, s) => a + (s.duration ?? 0), 0))} · {fmtBytes(c.bytes)} · {q ? qualityLabel(q) : "mixed quality"}
            {missing > 0 && ` · ${missing} not downloaded yet`}
          </div>
          <div className="hero-actions">
            <button className="btn accent" disabled={!songs.length} onClick={() => cmd.playQueue(songs, 0)}><IPlay size={14} /> Play</button>
            <button className="btn" disabled={!songs.length} onClick={() => playShuffled(songs)}><IShuffle size={14} /> Shuffle</button>
            {missing > 0 && !offline && !going && <button className="btn" onClick={() => cmd.downloadCollectionQuality(c.key, c.quality).then((n) => toast(n ? `Downloading ${n} more` : "Couldn't find the rest on the server"), (e) => toast(`Couldn't start: ${e}`))}><IDownload size={14} /> Download the rest</button>}
            {going > 0 && <button className="btn" onClick={() => cmd.downloadsCancel(c.key)}><IClose size={14} /> Stop downloading ({going} left)</button>}
            {!offline && songs.length > 0 && <button className="btn" onClick={(e) => setQMenu(qMenu ? null : e.currentTarget)}>Quality: {q ? qualityLabel(q) : "mixed"} <IChevronDown size={12} /></button>}
            {c.kind === "playlist" && (
              <label className="btn" title="Songs added to this playlist on the server download by themselves; songs taken off it are removed">
                <input type="checkbox" checked={c.sync} onChange={async (e) => { await cmd.downloadCollectionSync(c.key, e.target.checked); useApp.getState().refreshDownloads(); }} /> Keep in sync
              </label>
            )}
            <button className="btn" onClick={remove}><ITrash size={14} /> Remove</button>
          </div>
        </div>
      </div>
      {qMenu && (
        <Popover anchor={qMenu} onClose={() => setQMenu(null)}>
          <QualityList songs={songs} current={q ?? undefined} title="Download again as" onPick={async (nq) => {
            setQMenu(null);
            if (nq === q) return;
            try {
              await cmd.downloadCollectionQuality(c.key, nq);
              toast(`Re-downloading ${c.name} as ${qualityLabel(nq)}; the old files are replaced as each finishes`);
            } catch (e) { toast(`Couldn't start: ${e}`); }
          }} />
        </Popover>
      )}
      <section className="shelf"><TrackTable songs={songs} numbered={c.kind === "album" ? "track" : "index"} showAlbum={c.kind !== "album"} /></section>
    </div>
  );
}

/**
 * Downloads: what's downloading, and everything saved, by album and playlist. While you're
 * offline it's the library: server pages land here (`open` a collection, or filter by `q`).
 */
export function Downloads({ open, q: initialQ }: { open?: string; q?: string }) {
  const downloads = useApp((s) => s.downloads);
  const collections = useApp((s) => s.collections);
  const net = useApp((s) => s.net);
  const session = useApp((s) => s.session);
  const toast = useApp((s) => s.toast);
  const [sel, setSel] = useState<string | null>(open ?? null);
  const [q, setQ] = useState(initialQ ?? "");
  const [storage, setStorage] = useState<{ dir: string; used: number; free: number | null } | null>(null);
  const [syncing, setSyncing] = useState(false);
  useEffect(() => setSel(open ?? null), [open]);
  useEffect(() => setQ(initialQ ?? ""), [initialQ]);
  useEffect(() => { cmd.downloadsStorage().then(setStorage).catch(() => {}); }, [downloads]);
  const entries = useMemo(() => [...downloads.values()], [downloads]);
  const allSongs = useMemo(() => entries.map((e) => e.song), [entries]);
  const found = useMemo(() => {
    const t = q.trim().toLowerCase();
    if (!t) return null;
    return allSongs.filter((s) => [s.title, s.artist, s.album, s.albumArtist].some((v) => typeof v === "string" && v.toLowerCase().includes(t)));
  }, [q, allSongs]);
  const current = collections.find((c) => c.key === sel);
  if (current) return <CollectionView c={current} onBack={() => setSel(null)} />;

  const albums = collections.filter((c) => c.kind !== "songs");
  const singles = collections.find((c) => c.kind === "songs");
  const singleSongs = singles ? collectionSongs(singles, downloads) : [];
  const hours = allSongs.reduce((a, s) => a + (s.duration ?? 0), 0);
  const synced = collections.some((c) => c.sync);

  return (
    <div className="page downloads">
      <div className="page-head">
        <h1>{net.offline ? "Your offline library" : "Downloads"}</h1>
        <span className="dim">
          {entries.length} tracks · {fmtDuration(hours) || "0 min"} of music · {fmtBytes(storage?.used ?? 0)}
          {storage?.free != null && ` · ${fmtBytes(storage.free)} free`}
        </span>
        <span className="spacer" />
        {allSongs.length > 0 && <button className="btn accent" onClick={() => cmd.playQueue(allSongs, 0)}><IPlay size={14} /> Play all</button>}
        {allSongs.length > 0 && <button className="btn" onClick={() => playShuffled(allSongs)}><IShuffle size={14} /> Shuffle all</button>}
        {session && synced && !net.offline && (
          <button className="btn" disabled={syncing} title="Download what's been added to playlists you keep in sync" onClick={async () => {
            setSyncing(true);
            try { const n = await cmd.downloadsSync(); toast(n ? `Downloading ${n} new songs` : "Synced playlists are up to date"); } catch (e) { toast(String(e)); }
            setSyncing(false);
          }}><IRefresh size={14} /> {syncing ? "Syncing…" : "Sync"}</button>
        )}
        <OfflineToggle />
      </div>

      {net.offline && (
        <div className="offline-note">
          <IPlane size={16} />
          <span>
            {net.forced
              ? "Offline mode is on: everything here plays without a connection. The rest of your library is back when you turn it off."
              : "Can't reach your server, so here's everything you've downloaded. Skylark reconnects on its own when it can."}
          </span>
        </div>
      )}

      <Activity />

      {entries.length > 0 && (
        <div className="dl-filter">
          <input className="input" placeholder="Search downloads" value={q} onChange={(e) => setQ(e.target.value)} />
        </div>
      )}

      {found ? (
        <section className="shelf">
          {found.length ? <TrackTable songs={found} /> : <div className="empty-note">No downloaded songs match "{q}".</div>}
        </section>
      ) : entries.length === 0 && !useApp.getState().dl.items.length ? (
        <div className="dl-empty">
          <IPlane size={28} />
          <h2>Take your music with you</h2>
          <p className="dim">
            Use <b>Download</b> on an album or playlist (or right-click songs) to keep them on this computer. They play
            with no connection at all, on a plane or anywhere the Wi-Fi isn't up to it.
          </p>
          <p className="dim small">
            Short on space? The arrow next to Download saves an MP3 copy instead of the original: a 320 kbps album is about a
            third the size of FLAC, 128 kbps about a tenth. Playlists you download stay in sync with the server.
          </p>
        </div>
      ) : (
        <>
          {albums.length > 0 && (
            <section className="shelf">
              <div className="shelf-head"><h2>Albums & playlists</h2></div>
              <div className="grid">{albums.map((c) => <CollectionCard key={c.key} c={c} onOpen={() => setSel(c.key)} />)}</div>
            </section>
          )}
          {singleSongs.length > 0 && (
            <section className="shelf">
              <div className="shelf-head"><h2>Songs</h2></div>
              <TrackTable songs={singleSongs} />
            </section>
          )}
        </>
      )}
    </div>
  );
}
