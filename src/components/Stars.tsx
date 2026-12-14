import { memo, useState } from "react";
import { canRate, ratingOf, setRating, useRatings } from "../lib/ratings";
import { useApp } from "../lib/store";

const STAR = "M12 2.8l2.8 5.9 6.4.8-4.7 4.4 1.2 6.4L12 17.2l-5.7 3.1 1.2-6.4-4.7-4.4 6.4-.8z";

/** Five stars: click one to rate, click the current rating again to clear it. */
export const Stars = memo(function Stars({ song, size = 12, className = "" }: { song: { id: string; userRating?: unknown }; size?: number; className?: string }) {
  const rating = useRatings((s) => ratingOf(song, s.r));
  const [hover, setHover] = useState(0);
  if (!canRate(song.id)) return null;
  const shown = hover || rating;
  const pick = (n: number) => setRating(song.id, n === rating ? 0 : n).catch((e) => useApp.getState().toast(`Couldn't save rating: ${e}`));
  return (
    <span className={`stars ${rating ? "rated" : ""} ${className}`} onMouseLeave={() => setHover(0)} onPointerDown={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()}>
      {[1, 2, 3, 4, 5].map((n) => (
        <button key={n} className={n <= shown ? "on" : ""} title={n === rating ? "Clear rating" : `Rate ${n} star${n > 1 ? "s" : ""}`}
          onMouseEnter={() => setHover(n)} onClick={(e) => { e.stopPropagation(); pick(n); }}>
          <svg width={size} height={size} viewBox="0 0 24 24"><path d={STAR} /></svg>
        </button>
      ))}
    </span>
  );
});
