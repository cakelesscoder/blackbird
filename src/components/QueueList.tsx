import { useEffect, useRef, useState } from "react";
import { cmd, Song } from "../lib/api";
import { beginDrag, consumeDragClick, useDnd } from "../lib/dnd";
import { useApp, useEngine } from "../lib/store";
import { camelot, compatibility } from "../lib/music";
import { coverUrl, fmtTime } from "../lib/util";
import { ITrash } from "./Icons";
import { playlists, promptText } from "../lib/playlists";

/**
 * The play queue as an editable list: click / Ctrl-click / Shift-click to select,
 * drag to reorder (the whole selection moves), Delete to remove, right-click for
 * "Play next". Shows cached BPM and key so you can line up an Auto DJ set.
 */
export function QueueList({ compact = false }: { compact?: boolean }) {
  const p = useApp((s) => s.player);
  const over = useDnd((s) => s.drag?.over ?? null);
  const dragging = useDnd((s) => (s.drag?.payload.kind === "queue" ? s.drag.payload.indices : null));
  const mixing = useEngine((s) => s.snap?.mix_progress ?? null);
  const plan = useApp((s) => (s.player?.auto ? s.player.automix : null));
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
  const idx = p?.index ?? -1;
  const queue = p?.queue ?? [];
  const keyOf = (s: Song, i: number) => `${i}:${s.id}`;

  // Drop selections that no longer exist after the queue changes.
  useEffect(() => {
    setSel((cur) => {
      const keys = new Set(queue.map(keyOf));
      const next = new Set([...cur].filter((k) => keys.has(k)));
      return next.size === cur.size ? cur : next;
    });
  }, [queue]);

  useEffect(() => {
    const el = ref.current?.querySelector(".q-row.current") as HTMLElement | null;
    el?.scrollIntoView({ block: "nearest" });
  }, [idx]);

  const selected = () => queue.map((s, i) => (sel.has(keyOf(s, i)) ? i : -1)).filter((i) => i >= 0);
  const removable = () => selected().filter((i) => i !== idx);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!sel.size || (e.target as HTMLElement)?.closest?.("input, textarea")) return;
      if (!ref.current?.isConnected || ref.current.offsetParent == null) return;
      if (e.key === "Delete" || e.key === "Backspace") {
        e.preventDefault();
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

  if (!p) return null;
  const info = p.track_info ?? {};
  const deckOf = (s: Song) => [0, 1].filter((d) => p.deck_songs[d]?.id === s.id && (d === p.active || !p.auto));
  const cur = idx >= 0 ? queue[idx] : null;
  const curKey = cur && info[cur.id]?.key;
  const curBpm = cur && info[cur.id]?.bpm;
  const nSel = sel.size;

  return (
    <div className={`qlist ${compact ? "compact" : ""}`}>
      <div className="q-tools">
        {nSel > 0 ? (
          <>
            <span className="dim small">{nSel} selected</span>
            <span className="spacer" />
            <button className="text-btn" onClick={() => { cmd.queueMoveMany(selected(), null); setSel(new Set()); }} title="Move the selection to right after the playing track">Play next</button>
            <button className="text-btn" onClick={() => { cmd.queueMoveMany(selected(), queue.length); setSel(new Set()); }}>To end</button>
            <button className="text-btn danger" onClick={() => { cmd.queueRemoveMany(removable()); setSel(new Set()); }} title="Remove (Delete)">Remove</button>
            {server && <button className="text-btn" onClick={(e) => useApp.setState({ menu: { x: e.clientX, y: e.clientY, songs: selected().map((i) => queue[i]) } })} title="Add to playlist and more">More…</button>}
            <button className="text-btn" onClick={() => setSel(new Set())} title="Esc">✕</button>
          </>
        ) : (
          <>
            <span className="dim small">{queue.length} tracks · {fmtTime(queue.reduce((a, s) => a + (s.duration ?? 0), 0))}</span>
            <span className="spacer" />
            {server && queue.length > 0 && <button className="text-btn" onClick={saveAs} title="Save the whole queue as a new playlist">Save</button>}
            <button className="text-btn" onClick={() => cmd.queueShuffleUpcoming()} title="Shuffle only the tracks still to come">Shuffle rest</button>
            {idx > 0 && <button className="text-btn" onClick={() => cmd.queueClearPlayed()} title="Remove the tracks before the current one">Clear played</button>}
            <button className="text-btn" onClick={() => cmd.queueClear()} title="Clear everything except the current track">Clear</button>
          </>
        )}
      </div>
      <div className="q-list scroll" ref={ref} data-drop="queue">
        {queue.length === 0 && <div className="empty-note">Queue is empty. Double-click a track to start, or drag tracks here.</div>}
        {queue.map((s, i) => {
          const ti = info[s.id];
          const key = ti?.key ? { tonic: ti.key[0], minor: ti.key[1] } : null;
          const keyFit = key && curKey && i !== idx ? compatibility(key, { tonic: curKey[0], minor: curKey[1] }) : null;
          const bpmFar = ti?.bpm && curBpm && i !== idx ? bpmDistance(ti.bpm, curBpm) > 0.16 : false;
          const decks = deckOf(s);
          const isSel = sel.has(keyOf(s, i));
          const isNext = i === idx + 1 && p.auto;
          return (
            <div
              key={keyOf(s, i)}
              data-drop={`queue:${i}`}
              className={`q-row ${i === idx ? "current" : ""} ${i < idx ? "past" : ""} ${isSel ? "sel" : ""} ${dragging?.includes(i) ? "dragging" : ""} ${over === `queue:${i}` ? "drop-above" : ""}`}
              onPointerDown={(e) => beginDrag(e, () => ({ kind: "queue", index: i, indices: dragIndices(i), song: s }))}
              onClick={(e) => click(e, i)}
              onDoubleClick={() => cmd.playIndex(i)}
              onContextMenu={(e) => {
                e.preventDefault();
                let ix = selected().includes(i) ? selected() : [i];
                ix = ix.filter((j) => j !== idx);
                if (!selected().includes(i)) setSel(new Set([keyOf(s, i)]));
                useApp.setState({ menu: { x: e.clientX, y: e.clientY, songs: ix.length ? ix.map((j) => queue[j]) : [s], queueIndices: ix.length ? ix : undefined } });
              }}
            >
              {s.coverArt ? <img src={coverUrl(s.coverArt, 64)} alt="" loading="lazy" draggable={false} /> : <div className="q-art" />}
              <div className="q-meta">
                <div className="q-title">
                  {decks.map((d) => <span key={d} className={`deck-chip ${d ? "b" : "a"}`}>{d ? "B" : "A"}</span>)}
                  {isNext && (
                    <span className="q-next" title={plan ? `Auto DJ: ${plan.sync ? "beat-matched" : "quick"} ${plan.style === "BassSwap" ? "bass swap" : plan.style.toLowerCase()} over ${Math.round(plan.secs)} s${plan.out_at != null ? `, mixing out at ${fmtTime(plan.out_at)}` : ""}, in from ${fmtTime(plan.in_at)}${plan.reason ? ` (${plan.reason})` : ""}` : undefined}>
                      {mixing ? "mixing in" : plan?.out_at != null ? `mix at ${fmtTime(plan.out_at)}` : "next"}
                    </span>
                  )}
                  {s.title}
                </div>
                <div className="q-artist">{s.artist}</div>
              </div>
              <div className="q-tags">
                {ti?.bpm != null && <span className={`q-bpm ${bpmFar ? "far" : ""}`} title={bpmFar ? "Tempo is far from the current track: Auto DJ will do a short fade rather than a beat-matched blend" : "BPM"}>{Math.round(ti.bpm)}</span>}
                {key && <span className={`q-key ${keyFit ?? ""}`} title={keyFit ? `Key vs the current track: ${keyFit}` : "Key (Camelot)"}>{camelot(key)}</span>}
              </div>
              <span className="q-dur">{fmtTime(s.duration)}</span>
              {i !== idx ? (
                <button className="icon-btn q-del" title="Remove" onPointerDown={(e) => e.stopPropagation()} onClick={(e) => { e.stopPropagation(); cmd.queueRemove(i); }}>
                  <ITrash size={13} />
                </button>
              ) : <span />}
            </div>
          );
        })}
      </div>
      {!compact && <div className="q-hint dim small">Click, Ctrl- or Shift-click to select · drag to reorder · Del removes</div>}
    </div>
  );
}

/** Relative tempo gap, allowing half/double time. */
function bpmDistance(a: number, b: number) {
  return Math.min(...[1, 0.5, 2].map((m) => Math.abs(Math.log((a * m) / b))));
}
