import { memo, useEffect, useMemo, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { cmd, Song } from "../lib/api";
import { beginDrag, consumeDragClick, useDnd } from "../lib/dnd";
import { replanQueue, useApp, useEngine } from "../lib/store";
import { coverUrl, fmtTime } from "../lib/util";
import { ITrash } from "./Icons";
import { KeyChip } from "./KeyChip";
import { playlists, promptText } from "../lib/playlists";
import { ArtistLink } from "./Links";


/** When a track was last removed from the queue (a double-click right after doesn't play). */
let lastRemoval = 0;
/**
 * The play queue as an editable list: click / Ctrl-click / Shift-click to select,
 * drag to reorder (the whole selection moves), Delete to remove, right-click for
 * "Play next". Shows cached BPM and key so you can line up an Auto DJ set.
 */
const ROW = 44, ROW_COMPACT = 40;

/** What a row needs from the parent that changes (handlers live in a ref, so rows stay memoised). */
interface Handlers {
  click: (e: React.MouseEvent, i: number) => void;
  drag: (e: React.PointerEvent, i: number) => void;
  menu: (e: React.MouseEvent, i: number) => void;
}

export function QueueList({ compact = false }: { compact?: boolean }) {
  // Separate subscriptions: player updates that don't touch the queue don't re-render it.
  const queue = useApp((s) => s.player?.queue) ?? EMPTY;
  const idx = useApp((s) => s.player?.index ?? -1);
  const info = useApp((s) => s.player?.track_info) ?? NO_INFO;
  const [deckA, deckB, active, auto, hasPlayer] = useApp(useShallow((s) => [s.player?.deck_songs[0]?.id, s.player?.deck_songs[1]?.id, s.player?.active ?? 0, s.player?.auto ?? false, !!s.player] as const));
  const over = useDnd((s) => s.drag?.over ?? null);
  const draggingList = useDnd((s) => (s.drag?.payload.kind === "queue" ? s.drag.payload.indices : null));
  const dragging = useMemo(() => new Set(draggingList ?? []), [draggingList]);
  const mixing = useEngine((s) => s.snap?.mix_progress != null);
  // The Auto DJ plan, reduced to the two strings the "next" badge shows.
  const [planTitle, planLabel] = useApp(useShallow((s) => {
    const plan = s.player?.auto ? s.player.automix : null;
    if (!plan) return [undefined, "next"] as const;
    return [
      `Auto DJ: ${plan.sync ? "beat-matched" : "quick"} ${plan.style === "BassSwap" ? "bass swap" : plan.style === "Stems" ? "stem blend" : plan.style.toLowerCase()} over ${Math.round(plan.secs)} s${plan.out_at != null ? `, mixing out at ${fmtTime(plan.out_at)}` : ""}, in from ${fmtTime(plan.in_at)}${plan.reason ? ` (${plan.reason})` : ""}`,
      plan.out_at != null ? `mix at ${fmtTime(plan.out_at)}` : "next",
    ] as const;
  }));
  const server = useApp((s) => !!s.session);
  const saveAs = async () => {
    const name = await promptText("Save queue as playlist", `Queue ${new Date().toLocaleDateString()}`, "Save");
    if (!name) return;
    await playlists.create(name, queue);
    useApp.getState().toast(`Saved ${queue.length} tracks as "${name}"`);
  };
  const ref = useRef<HTMLDivElement>(null);
  const [sel, setSel] = useState<Set<string>>(new Set());
  const anchor = useRef<number | null>(null);
  const rowH = compact ? ROW_COMPACT : ROW;

  // Only the rows in view (plus a margin) are rendered.
  const [range, setRange] = useState<[number, number]>([0, 40]);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const f = () => {
      const start = Math.max(0, Math.floor(el.scrollTop / rowH) - 8);
      const end = start + Math.ceil(el.clientHeight / rowH) + 16;
      setRange(([a, b]) => (a === start && b === end ? [a, b] : [start, end]));
    };
    f();
    el.addEventListener("scroll", f, { passive: true });
    const ro = new ResizeObserver(f);
    ro.observe(el);
    return () => { el.removeEventListener("scroll", f); ro.disconnect(); };
  }, [rowH]);

  // Drop selections that no longer exist after the queue changes.
  useEffect(() => {
    setSel((cur) => {
      if (!cur.size) return cur;
      const keys = new Set(queue.map(keyOf));
      const next = new Set([...cur].filter((k) => keys.has(k)));
      return next.size === cur.size ? cur : next;
    });
  }, [queue]);

  // Keep the playing track in view.
  useEffect(() => {
    const el = ref.current;
    if (!el || idx < 0) return;
    // What's coming up matters most: when the playing row has left the view (or sits too low
    // to show the next few), put it near the top with one played row above it.
    const top = idx * rowH;
    const room = el.clientHeight - Math.min(4 * rowH, el.clientHeight / 2);
    if (top < el.scrollTop || top > el.scrollTop + room) el.scrollTop = Math.max(0, top - rowH);
  }, [idx, rowH]);

  const selected = () => queue.map((s, i) => (sel.has(keyOf(s, i)) ? i : -1)).filter((i) => i >= 0);
  const removable = () => selected().filter((i) => i !== idx);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!sel.size || (e.target as HTMLElement)?.closest?.("input, textarea")) return;
      if (!ref.current?.isConnected || ref.current.offsetParent == null) return;
      if (e.key === "Delete" || e.key === "Backspace") {
        e.preventDefault();
        lastRemoval = performance.now();
        cmd.queueRemoveMany(removable());
        setSel(new Set());
      } else if (e.key === "Escape") setSel(new Set());
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const click = (e: React.MouseEvent, i: number) => {
    if (consumeDragClick()) return;
    const k = keyOf(queue[i], i);
    if (e.shiftKey && anchor.current != null) {
      const [a, b] = [Math.min(anchor.current, i), Math.max(anchor.current, i)];
      const next = new Set(e.ctrlKey || e.metaKey ? sel : []);
      for (let j = a; j <= b; j++) next.add(keyOf(queue[j], j));
      setSel(next);
    } else if (e.ctrlKey || e.metaKey) {
      const next = new Set(sel);
      next.has(k) ? next.delete(k) : next.add(k);
      setSel(next);
      anchor.current = i;
    } else {
      setSel(sel.size === 1 && sel.has(k) ? new Set() : new Set([k]));
      anchor.current = i;
    }
  };

  const dragIndices = (i: number) => {
    const s = selected();
    return s.includes(i) ? s : [i];
  };
  const handlers = useRef<Handlers>(null!);
  handlers.current = {
    click,
    drag: (e, i) => beginDrag(e, () => ({ kind: "queue", index: i, indices: dragIndices(i), song: queue[i] })),
    menu: (e, i) => {
      e.preventDefault();
      const s = queue[i];
      let ix = selected().includes(i) ? selected() : [i];
      ix = ix.filter((j) => j !== idx);
      if (!selected().includes(i)) setSel(new Set([keyOf(s, i)]));
      useApp.setState({ menu: { x: e.clientX, y: e.clientY, songs: ix.length ? ix.map((j) => queue[j]) : [s], queueIndices: ix.length ? ix : undefined } });
    },
  };
  const totalTime = useMemo(() => queue.reduce((a, s) => a + (s.duration ?? 0), 0), [queue]);

  if (!hasPlayer) return null;
  const cur = idx >= 0 ? queue[idx] : null;
  const curKey = cur ? info[cur.id]?.key ?? null : null;
  const curBpm = cur ? info[cur.id]?.bpm ?? null : null;
  const nSel = sel.size;
  const [a, b] = range;

  return (
    <div className={`qlist ${compact ? "compact" : ""}`}>
      <div className="q-tools">
        {nSel > 0 ? (
          <>
            <span className="dim small">{nSel} selected</span>
            <span className="spacer" />
            <button className="text-btn" onClick={() => { cmd.queueMoveMany(selected(), null); setSel(new Set()); }} title="Move the selection to right after the playing track">Play next</button>
            <button className="text-btn" onClick={() => { cmd.queueMoveMany(selected(), queue.length); setSel(new Set()); }}>To end</button>
            <button className="text-btn danger" onClick={() => { lastRemoval = performance.now(); cmd.queueRemoveMany(removable()); setSel(new Set()); }} title="Remove (Delete)">Remove</button>
            {server && <button className="text-btn" onClick={(e) => useApp.setState({ menu: { x: e.clientX, y: e.clientY, songs: selected().map((i) => queue[i]) } })} title="Add to playlist and more">More…</button>}
            <button className="text-btn" onClick={() => setSel(new Set())} title="Esc">✕</button>
          </>
        ) : (
          <>
            <span className="dim small">{queue.length} tracks · {fmtTime(totalTime)}</span>
            <span className="spacer" />
            <QueueArtists queue={queue} idx={idx} />
            {server && queue.length > 0 && <button className="text-btn" onClick={saveAs} title="Save the whole queue as a new playlist">Save</button>}
            <button className="text-btn" onClick={replanQueue} title="Re-plan the tracks still to come into a smooth running order (tempo, key, artist variety), keeping the next track if it's already cued">Replan</button>
            <button className="text-btn" onClick={() => cmd.queueShuffleUpcoming()} title="Shuffle only the tracks still to come">Shuffle rest</button>
            {idx > 0 && <button className="text-btn" onClick={() => cmd.queueClearPlayed()} title="Remove the tracks before the current one">Clear played</button>}
            <button className="text-btn" onClick={() => cmd.queueClear()} title="Clear everything except the current track">Clear</button>
          </>
        )}
      </div>
      <div className="q-list scroll" ref={ref} data-drop="queue">
        {queue.length === 0 && <div className="empty-note">Queue is empty. Double-click a track to start, or drag tracks here.</div>}
        <div className="q-rows" style={{ height: queue.length * rowH }}>
          {queue.slice(a, b).map((s, k) => {
            const i = a + k;
            const ti = info[s.id];
            // A deck chip where the song is loaded (with Auto DJ on, only on the live deck).
            const decks = (deckA === s.id && (active === 0 || !auto) ? "A" : "") + (deckB === s.id && (active === 1 || !auto) ? "B" : "");
            return (
              <QueueRow key={keyOf(s, i)} s={s} i={i} top={i * rowH} h={handlers}
                current={i === idx} past={i < idx} sel={sel.has(keyOf(s, i))} dragging={dragging.has(i)} dropAbove={over === `queue:${i}`}
                decks={decks} next={i === idx + 1 && auto ? (mixing ? "mixing in" : planLabel) : null} nextTitle={planTitle}
                bpm={ti?.bpm ?? null} k0={ti?.key?.[0] ?? null} k1={ti?.key?.[1] ?? null}
                curBpm={i !== idx ? curBpm : null} ck0={i !== idx ? curKey?.[0] ?? null : null} ck1={i !== idx ? curKey?.[1] ?? null : null} />
            );
          })}
        </div>
      </div>
      {!compact && <div className="q-hint dim small">Click, Ctrl- or Shift-click to select · drag to reorder · Del removes</div>}
    </div>
  );
}

const EMPTY: Song[] = [];
const NO_INFO: Record<string, { bpm: number | null; key: [number, boolean] | null }> = {};
const keyOf = (s: Song, i: number) => `${i}:${s.id}`;

const QueueRow = memo(function QueueRow({ s, i, top, h, current, past, sel, dragging, dropAbove, decks, next, nextTitle, bpm, k0, k1, curBpm, ck0, ck1 }: {
  s: Song; i: number; top: number; h: React.MutableRefObject<Handlers>;
  current: boolean; past: boolean; sel: boolean; dragging: boolean; dropAbove: boolean;
  decks: string; next: string | null; nextTitle: string | undefined;
  bpm: number | null; k0: number | null; k1: boolean | null; curBpm: number | null; ck0: number | null; ck1: boolean | null;
}) {
  const key = k0 != null ? { tonic: k0, minor: !!k1 } : null;
  const bpmFar = bpm && curBpm ? bpmDistance(bpm, curBpm) > 0.16 : false;
  return (
    <div
      data-drop={`queue:${i}`}
      style={{ top }}
      className={`q-row ${current ? "current" : ""} ${past ? "past" : ""} ${sel ? "sel" : ""} ${dragging ? "dragging" : ""} ${dropAbove ? "drop-above" : ""}`}
      onPointerDown={(e) => h.current.drag(e, i)}
      onClick={(e) => h.current.click(e, i)}
      onDoubleClick={(e) => {
        // Not from a button (two quick clicks on Remove), and not right after a removal moved
        // another track under the pointer.
        if ((e.target as HTMLElement).closest("button") || performance.now() - lastRemoval < 800) return;
        cmd.playIndex(i);
      }}
      onContextMenu={(e) => h.current.menu(e, i)}
    >
      {s.coverArt ? <img src={coverUrl(s.coverArt, 64)} alt="" loading="lazy" draggable={false} /> : <div className="q-art" />}
      <div className="q-meta">
        <div className="q-title">
          {[...decks].map((d) => <span key={d} className={`deck-chip ${d === "B" ? "b" : "a"}`}>{d}</span>)}
          {next && <span className="q-next" title={nextTitle}>{next}</span>}
          {s.title}
        </div>
        <div className="q-artist"><ArtistLink id={s.artistId} name={s.artist} /></div>
      </div>
      <div className="q-tags">
        {bpm != null && <span className={`q-bpm ${bpmFar ? "far" : ""}`} title={bpmFar ? "Tempo is far from the current track: Auto DJ will do a short fade rather than a beat-matched blend" : "BPM"}>{Math.round(bpm)}</span>}
        {key && <KeyChip k={key} against={ck0 != null ? { tonic: ck0, minor: !!ck1 } : null} />}
      </div>
      <span className="q-dur">{fmtTime(s.duration)}</span>
      {!current ? (
        <button className="icon-btn q-del" title="Remove" onPointerDown={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()} onClick={(e) => { e.stopPropagation(); lastRemoval = performance.now(); cmd.queueRemove(i); }}>
          <ITrash size={13} />
        </button>
      ) : <span />}
    </div>
  );
});

/** Relative tempo gap, allowing half/double time. */
function bpmDistance(a: number, b: number) {
  return Math.min(...[1, 0.5, 2].map((m) => Math.abs(Math.log((a * m) / b))));
}

/** Every artist still in the queue, with a one-click "take them all out" (the playing song stays). */
function QueueArtists({ queue, idx }: { queue: Song[]; idx: number }) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const f = (e: PointerEvent) => { if (!ref.current?.contains(e.target as Node)) setOpen(false); };
    window.addEventListener("pointerdown", f, true);
    return () => window.removeEventListener("pointerdown", f, true);
  }, [open]);
  const artists = useMemo(() => {
    if (!open) return [];
    const by = new Map<string, { name: string; id: string | null; n: number }>();
    queue.forEach((s, i) => {
      if (i === idx || !s.artist?.trim()) return;
      const k = s.artist.trim().toLowerCase();
      const a = by.get(k) ?? { name: s.artist.trim(), id: s.artistId ?? null, n: 0 };
      if (a.id !== (s.artistId ?? null)) a.id = null;
      a.n++;
      by.set(k, a);
    });
    return [...by.values()].sort((a, b) => b.n - a.n || a.name.localeCompare(b.name));
  }, [open, queue, idx]);
  if (queue.length < 2) return null;
  const remove = async (a: { name: string; id: string | null }) => {
    try {
      const n = await cmd.queueRemoveArtist(a.id, a.name);
      useApp.getState().toast(`Removed ${n} song${n === 1 ? "" : "s"} by ${a.name}`);
    } catch (e) {
      useApp.getState().toast(String(e));
    }
  };
  return (
    <div className="pop-anchor" ref={ref}>
      <button className={`text-btn ${open ? "on" : ""}`} onClick={() => setOpen(!open)} title="Artists in the queue: take one out entirely">Artists</button>
      {open && (
        <div className="popover down q-artists">
          <div className="pop-title">Artists in the queue</div>
          {!artists.length && <div className="dim small">Nothing else queued.</div>}
          <div className="q-artists-list scroll">
            {artists.map((a) => (
              <div key={a.name} className="q-artists-row">
                <span className="q-artist-name" title={a.name}>{a.name}</span>
                <span className="dim small">{a.n}</span>
                <button className="icon-btn" title={`Remove all ${a.n} by ${a.name}`} onClick={() => remove(a)}><ITrash size={13} /></button>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
