import { create } from "zustand";
import { persist } from "zustand/middleware";

export type Dock = "left" | "right" | "top" | "bottom";
export type Place = Dock | "float";
export type PanelId = "nav" | "player" | "queue" | "eq" | "nowplaying";

export const PANEL_TITLES: Record<PanelId, string> = {
  nav: "Library",
  player: "Player",
  queue: "Queue",
  eq: "Equalizer",
  nowplaying: "Now Playing",
};

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface PanelState {
  place: Place;
  open: boolean;
  order: number;
  /** Height when stacked in a top/bottom dock (0 = natural height). */
  height: number;
  float: Rect;
}

interface LayoutState {
  panels: Record<PanelId, PanelState>;
  regions: Record<Dock, number>;
  z: PanelId[];
  locked: boolean;
  /** Sidebar style: icon rail when narrow ("auto"), always icons, or always full. */
  navMode: "auto" | "rail" | "full";
  setNavMode: (m: "auto" | "rail" | "full") => void;
  move: (id: PanelId, place: Place, order?: number, rect?: Rect) => void;
  setFloat: (id: PanelId, rect: Rect) => void;
  setOpen: (id: PanelId, open: boolean) => void;
  toggle: (id: PanelId) => void;
  setRegion: (d: Dock, px: number) => void;
  setHeight: (id: PanelId, px: number) => void;
  front: (id: PanelId) => void;
  setLocked: (l: boolean) => void;
  reset: () => void;
}

const DEFAULT_PANELS: Record<PanelId, PanelState> = {
  nav: { place: "left", open: true, order: 0, height: 0, float: { x: 40, y: 60, w: 240, h: 520 } },
  nowplaying: { place: "left", open: false, order: 1, height: 0, float: { x: 60, y: 80, w: 260, h: 340 } },
  queue: { place: "right", open: false, order: 0, height: 0, float: { x: 820, y: 80, w: 340, h: 520 } },
  eq: { place: "float", open: false, order: 0, height: 250, float: { x: 260, y: 140, w: 560, h: 270 } },
  player: { place: "bottom", open: true, order: 10, height: 0, float: { x: 200, y: 500, w: 760, h: 92 } },
};

const DEFAULT_REGIONS: Record<Dock, number> = { left: 230, right: 330, top: 0, bottom: 0 };

const clone = <T,>(v: T): T => JSON.parse(JSON.stringify(v));

export const useLayout = create<LayoutState>()(
  persist(
    (set, get) => ({
      panels: clone(DEFAULT_PANELS),
      regions: { ...DEFAULT_REGIONS },
      z: [],
      locked: false,
      navMode: "auto",
      setNavMode: (navMode) => set({ navMode }),
      move: (id, place, order, rect) => {
        const panels = { ...get().panels };
        const p = { ...panels[id], place, open: true };
        if (rect) p.float = rect;
        if (place !== "float") {
          // Renumber the destination dock so `order` slots in cleanly.
          const peers = (Object.keys(panels) as PanelId[])
            .filter((k) => k !== id && panels[k].place === place)
            .sort((a, b) => panels[a].order - panels[b].order);
          const at = Math.max(0, Math.min(order ?? peers.length, peers.length));
          peers.splice(at, 0, id);
          peers.forEach((k, i) => (panels[k] = { ...(k === id ? p : panels[k]), order: i }));
        } else {
          panels[id] = p;
        }
        if (place !== "float") panels[id] = { ...panels[id], place, open: true };
        set({ panels });
        get().front(id);
      },
      setFloat: (id, rect) => set({ panels: { ...get().panels, [id]: { ...get().panels[id], float: rect } } }),
      setOpen: (id, open) => {
        set({ panels: { ...get().panels, [id]: { ...get().panels[id], open } } });
        if (open) get().front(id);
      },
      toggle: (id) => get().setOpen(id, !get().panels[id].open),
      setRegion: (d, px) => set({ regions: { ...get().regions, [d]: px } }),
      setHeight: (id, px) => set({ panels: { ...get().panels, [id]: { ...get().panels[id], height: px } } }),
      front: (id) => set({ z: [...get().z.filter((k) => k !== id), id] }),
      setLocked: (locked) => set({ locked }),
      reset: () => set({ panels: clone(DEFAULT_PANELS), regions: { ...DEFAULT_REGIONS }, z: [] }),
    }),
    {
      name: "deckify-layout",
      version: 1,
      merge: (persisted, current) => {
        // Tolerate new panels appearing in later versions.
        const p = persisted as Partial<LayoutState>;
        // Drop panels this version doesn't have (0.3.38's album shelf panel).
        const saved = Object.fromEntries(Object.entries(p.panels ?? {}).filter(([k]) => k in DEFAULT_PANELS));
        const z = (p.z ?? []).filter((k) => k in DEFAULT_PANELS);
        return { ...current, ...p, z, panels: { ...clone(DEFAULT_PANELS), ...saved } } as LayoutState;
      },
    },
  ),
);

/** In-flight drag (not persisted). */
export interface DragState {
  id: PanelId;
  /** Pointer offset inside the panel header. */
  dx: number;
  dy: number;
  x: number;
  y: number;
  w: number;
  h: number;
  target: DropTarget | null;
}

export type DropTarget = { place: Dock; order: number; rect: Rect } | { place: "float"; rect: Rect };

export const useDrag = create<{ drag: DragState | null }>(() => ({ drag: null }));
