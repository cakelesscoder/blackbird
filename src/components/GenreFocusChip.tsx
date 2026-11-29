import { cmd } from "../lib/api";
import { useApp } from "../lib/store";
import { ICalendar, IClose, IMix } from "./Icons";

export const LEAVE_GENRE_TIP = "Auto DJ's radio stops keeping to these genres; playback continues";

/** Shown wherever Auto DJ is controlled, while a genre mix steers its radio. */
export function GenreFocusChip({ compact }: { compact?: boolean }) {
  const focus = useApp((s) => s.player?.genre_focus ?? null);
  const era = useApp((s) => s.player?.era_focus ?? null);
  const go = useApp((s) => s.go);
  if (!focus && era) {
    return (
      <span className={`chip focus-chip ${compact ? "compact" : ""}`}>
        <button className="focus-chip-label" onClick={() => go({ name: "eras" })}
          title={`Auto DJ's radio keeps to ${era.label} (${era.album_count} albums). Click to open Eras.`}>
          <ICalendar size={12} /><span>{compact ? era.label : `Era: ${era.label}`}</span>
        </button>
        <button className="focus-chip-x" onClick={() => cmd.clearEraFocus()} title="Auto DJ's radio stops keeping to this period; playback continues" aria-label="Leave era"><IClose size={11} /></button>
      </span>
    );
  }
  if (!focus) return null;
  return (
    <span className={`chip focus-chip ${compact ? "compact" : ""}`}>
      <button className="focus-chip-label" onClick={() => go({ name: "genres", seed: focus.seed })}
        title={`Auto DJ's radio keeps to ${focus.genres.length} genre${focus.genres.length === 1 ? "" : "s"} around ${focus.seed}. Click to open Genres.`}>
        <IMix size={12} /><span>{compact ? focus.seed : `Genre: ${focus.seed}`}</span>
      </button>
      <button className="focus-chip-x" onClick={() => cmd.clearGenreFocus()} title={LEAVE_GENRE_TIP} aria-label="Leave genre"><IClose size={11} /></button>
    </span>
  );
}
