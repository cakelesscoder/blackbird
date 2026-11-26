import { create } from "zustand";
import { cmd, Song } from "./api";

/**
 * Pointer-driven drag & drop for tracks. Native HTML5 DnD is unreliable inside
 * WebKitGTK/Tauri, and this gives us a proper ghost and live target highlights.
 *
 * Drop targets are any element with `data-drop`:
 *   deck-0 / deck-1   load onto a DJ deck
 *   play              play now (replace queue)
 *   queue             append to queue
 *   queue:N           insert before queue position N
 */
export type Payload =
  | { kind: "songs"; songs: Song[] }
  /** Queue rows being rearranged: `indices` (sorted) are moved together; `song` is the one grabbed. */
  | { kind: "queue"; index: number; indices: number[]; song: Song };

interface DndState {
  drag: { payload: Payload; x: number; y: number; over: string | null } | null;
}
export const useDnd = create<DndState>(() => ({ drag: null }));

let suppressClick = false;
/** True right after a drag ended, so the row's click handler can ignore it. */
export const consumeDragClick = () => {
  const s = suppressClick;
  suppressClick = false;
  return s;
};

export function beginDrag(e: React.PointerEvent, payload: () => Payload) {
  if (e.button !== 0) return;
  const sx = e.clientX, sy = e.clientY;
  let started = false;
  let p: Payload | null = null;

  const mv = (ev: PointerEvent) => {
    if (!started) {
      if (Math.hypot(ev.clientX - sx, ev.clientY - sy) < 6) return;
      started = true;
      p = payload();
      document.body.classList.add("dnd-active");
    }
    const over = targetAt(ev.clientX, ev.clientY);
    document.body.dataset.dropOver = over ?? "";
    useDnd.setState({ drag: { payload: p!, x: ev.clientX, y: ev.clientY, over } });
  };
  const up = (ev: PointerEvent) => {
    window.removeEventListener("pointermove", mv);
    window.removeEventListener("pointerup", up);
    window.removeEventListener("keydown", esc);
    document.body.classList.remove("dnd-active");
    delete document.body.dataset.dropOver;
    const d = useDnd.getState().drag;
    useDnd.setState({ drag: null });
    if (!started || !d) return;
    suppressClick = true;
    setTimeout(() => (suppressClick = false), 50);
    const over = targetAt(ev.clientX, ev.clientY);
    if (over) drop(over, d.payload);
  };
  const esc = (ev: KeyboardEvent) => {
    if (ev.key !== "Escape") return;
    started = false;
    useDnd.setState({ drag: null });
    document.body.classList.remove("dnd-active");
  };
  window.addEventListener("pointermove", mv);
  window.addEventListener("pointerup", up);
  window.addEventListener("keydown", esc);
}

function targetAt(x: number, y: number): string | null {
  for (const el of document.elementsFromPoint(x, y)) {
    const t = (el as HTMLElement).closest?.("[data-drop]") as HTMLElement | null;
    if (t) return t.dataset.drop ?? null;
  }
  return null;
}

async function drop(target: string, p: Payload) {
  if (p.kind === "queue") {
    if (target.startsWith("queue:")) {
      await cmd.queueMoveMany(p.indices, Number(target.slice(6)));
    } else if (target === "queue") {
      const { useApp } = await import("./store");
      await cmd.queueMoveMany(p.indices, useApp.getState().player?.queue.length ?? 0);
    } else if (target.startsWith("deck-")) {
      await cmd.deckLoad(Number(target.slice(5)), p.song);
    }
    return;
  }
  const songs = p.songs;
  if (!songs.length) return;
  if (target.startsWith("deck-")) await cmd.deckLoad(Number(target.slice(5)), songs[0]);
  else if (target.startsWith("pad-")) await cmd.padLoad(Number(target.slice(4)), songs[0]);
  else if (target === "play") await cmd.playQueue(songs, 0);
  else if (target === "queue") await cmd.queueAdd(songs, false);
  else if (target.startsWith("queue:")) {
    await cmd.queueInsert(songs, Number(target.slice(6)));
  }
}
