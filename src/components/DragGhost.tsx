import { useDnd } from "../lib/dnd";
import { coverUrl } from "../lib/util";

const LABELS: Record<string, string> = {
  "deck-0": "Load to deck A",
  "deck-1": "Load to deck B",
  play: "Play now",
  queue: "Add to queue",
};

/** Follows the pointer while dragging tracks; says what dropping here will do. */
export function DragGhost() {
  const drag = useDnd((s) => s.drag);
  if (!drag) return null;
  const songs = drag.payload.kind === "songs" ? drag.payload.songs : [drag.payload.song];
  const first = songs[0];
  const over = drag.over;
  const action = over ? LABELS[over] ?? (over.startsWith("pad-") ? `Load onto pad ${Number(over.slice(4)) + 1}` : over.startsWith("queue:") ? (drag.payload.kind === "queue" ? "Move here" : "Insert here") : null) : null;
  return (
    <div className={`drag-ghost ${over ? "has-target" : ""}`} style={{ left: drag.x + 14, top: drag.y + 10 }}>
      {first?.coverArt ? <img src={coverUrl(first.coverArt, 64)} alt="" /> : <div className="ph" />}
      <div className="dg-meta">
        <div className="dg-title">{first?.title}{songs.length > 1 && <span className="dg-more"> +{songs.length - 1}</span>}</div>
        <div className="dg-action">{action ?? "Drop on a deck, the queue or the player"}</div>
      </div>
    </div>
  );
}
