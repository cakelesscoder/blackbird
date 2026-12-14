import { create } from "zustand";
import { sub } from "./api";
import { isLocal } from "./source";

/** Ratings set this session, so every view updates at once (the songs the views hold
 *  are copies from when they were fetched). 0 = no rating. */
export const useRatings = create<{ r: Record<string, number> }>(() => ({ r: {} }));

export const ratingOf = (s: { id: string; userRating?: unknown }, r: Record<string, number>) =>
  r[s.id] ?? (typeof s.userRating === "number" ? s.userRating : 0);

export const canRate = (id?: string) => !!id && !isLocal(id);

/** Rate a song on the server (Subsonic setRating, 1–5; 0 clears it). */
export async function setRating(id: string, rating: number) {
  const before = useRatings.getState().r[id];
  useRatings.setState((s) => ({ r: { ...s.r, [id]: rating } }));
  try {
    await sub("setRating", { id, rating });
  } catch (e) {
    useRatings.setState((s) => {
      const r = { ...s.r };
      if (before == null) delete r[id];
      else r[id] = before;
      return { r };
    });
    throw e;
  }
}
