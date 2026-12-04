import { useEffect, useRef, useState, type ReactNode } from "react";
import { Dock, DropTarget, PANEL_TITLES, PanelId, Place, Rect, useDrag, useLayout } from "../lib/layout";
import { useTheme } from "../lib/theme";
import { IClose, IFloat, IGrip, IMore } from "./Icons";

const EDGE = 70; // px from the window edge that docks to that side
const MIN_FLOAT = { w: 220, h: 80 };
/** Panels that draw their own header (it doubles as the drag handle when floating). */
const OWN_HEADER: Partial<Record<PanelId, boolean>> = { queue: true, eq: true };
/** Panels that size to their content when stacked top/bottom. */
const NATURAL: Partial<Record<PanelId, boolean>> = { player: true };
const DOCK_DEFAULT_HEIGHT = 260;

export interface ShellProps {
  main: ReactNode;
  render: (id: PanelId, place: Place) => ReactNode;
}

export function Shell({ main, render }: ShellProps) {
  const panels = useLayout((s) => s.panels);
  const regions = useLayout((s) => s.regions);
  const z = useLayout((s) => s.z);
  const drag = useDrag((s) => s.drag);
  const wallpaper = useTheme((s) => (s.wallpaper && !s.seeThrough ? s.wallpaperUrl : null));

  const ids = Object.keys(panels) as PanelId[];
  const inDock = (d: Dock) =>
    ids.filter((k) => panels[k].open && panels[k].place === d).sort((a, b) => panels[a].order - panels[b].order);
  const floating = ids
    .filter((k) => panels[k].open && panels[k].place === "float")
    .sort((a, b) => z.indexOf(a) - z.indexOf(b));

  const left = inDock("left");
  // Collapse the library sidebar to an icon rail when the window is narrow.
  const navMode = useLayout((s) => s.navMode);
  const railWanted = navMode === "rail" || (navMode === "auto" && window.innerWidth < 1000);
  const rail = railWanted && left.length === 1 && left[0] === "nav";
  const right = inDock("right");
  const top = inDock("top");
  const bottom = inDock("bottom");

  const stackV = (d: "top" | "bottom", list: PanelId[]) =>
    list.length > 0 && (
      <div className={`region region-${d}`}>
        {list.map((id) => {
          const h = NATURAL[id] ? undefined : panels[id].height || DOCK_DEFAULT_HEIGHT;
          return (
            <div key={id} className="stack-item" style={{ height: h, flex: "none" }}>
              {!NATURAL[id] && <HResizer id={id} edge={d === "bottom" ? "top" : "bottom"} />}
              <PanelFrame id={id} place={d}>{render(id, d)}</PanelFrame>
            </div>
          );
        })}
      </div>
    );

  const stackH = (d: "left" | "right", list: PanelId[]) =>
    list.length > 0 && (
      <>
        {d === "right" && <VSplitter dock="right" />}
        <div className={`region region-${d} ${d === "left" && rail ? "rail" : ""}`} style={{ width: d === "left" && rail ? 62 : regions[d] }}>
          {list.map((id) => (
            <div key={id} className="stack-item" style={{ flex: NATURAL[id] ? "none" : "1 1 0" }}>
              <PanelFrame id={id} place={d}>{render(id, d)}</PanelFrame>
            </div>
          ))}
        </div>
        {d === "left" && !rail && <VSplitter dock="left" />}
        {d === "left" && rail && <div style={{ width: "var(--gap)", flex: "none" }} />}
      </>
    );

  return (
    <div className={`shell ${drag ? "dragging" : ""}`}>
      {wallpaper && (
        <>
          <div className="wall" style={{ backgroundImage: `url(${wallpaper})` }} />
          <div className="wall-dim" />
        </>
      )}
      <div className="frame">
        {stackV("top", top)}
        <div className="middle">
          {stackH("left", left)}
          <main className="panel main-panel">{main}</main>
          {stackH("right", right)}
        </div>
        {stackV("bottom", bottom)}
      </div>
      {floating.map((id, i) => (
        <FloatingPanel key={id} id={id} zIndex={20 + i}>
          {render(id, "float")}
        </FloatingPanel>
      ))}
      {drag && <DropOverlay />}
    </div>
  );
}

// ---------------- panel chrome ----------------

function PanelFrame({ id, place, children }: { id: PanelId; place: Place; children: ReactNode }) {
  const order = useLayout((s) => s.panels[id].order);
  const dragging = useDrag((s) => s.drag?.id === id);
  return (
    <section
      className={`panel panel-${id} ${dragging && place !== "float" ? "drag-source" : ""}`}
      data-panel={id}
      data-place={place}
      data-order={order}
    >
      <PanelControls id={id} place={place} />
      <div className="panel-body">{children}</div>
    </section>
  );
}

function PanelControls({ id, place }: { id: PanelId; place: Place }) {
  const locked = useLayout((s) => s.locked);
  const [menu, setMenu] = useState(false);
  const move = useLayout((s) => s.move);
  const setOpen = useLayout((s) => s.setOpen);
  if (locked) return null;
  const opts: [string, () => void][] = [
    ["Float", () => move(id, "float")],
    ["Dock left", () => move(id, "left")],
    ["Dock right", () => move(id, "right")],
    ["Dock top", () => move(id, "top", 0)],
    ["Dock bottom", () => move(id, "bottom")],
  ];
  return (
    <div className="panel-ctl" onPointerLeave={() => setMenu(false)}>
      <button className="ctl grip" title={`Drag to move ${PANEL_TITLES[id]}`} onPointerDown={(e) => startDrag(e, id, place)}>
        <IGrip size={12} />
      </button>
      <button className="ctl" title="Panel options" onClick={() => setMenu(!menu)}>
        <IMore size={12} />
      </button>
      {id !== "player" && id !== "nav" && (
        <button className="ctl" title="Close" onClick={() => setOpen(id, false)}>
          <IClose size={12} />
        </button>
      )}
      {menu && (
        <div className="menu panel-menu">
          {opts
            .filter(([label]) => !label.endsWith(place) && !(label === "Float" && place === "float"))
            .map(([label, f]) => (
              <button key={label} onClick={() => { f(); setMenu(false); }}>
                {label === "Float" && <IFloat size={12} />} {label}
              </button>
            ))}
        </div>
      )}
    </div>
  );
}

function FloatingPanel({ id, zIndex, children }: { id: PanelId; zIndex: number; children: ReactNode }) {
  const rect = useLayout((s) => s.panels[id].float);
  const front = useLayout((s) => s.front);
  const setFloat = useLayout((s) => s.setFloat);
  const drag = useDrag((s) => (s.drag?.id === id ? s.drag : null));
  const r = fitRect(drag ? { x: drag.x, y: drag.y, w: rect.w, h: rect.h } : rect);

  const onResize = (e: React.PointerEvent) => {
    e.preventDefault();
    e.stopPropagation();
    const sx = e.clientX, sy = e.clientY;
    const start = { ...rect };
    const mv = (ev: PointerEvent) =>
      setFloat(id, {
        ...start,
        w: Math.max(MIN_FLOAT.w, start.w + ev.clientX - sx),
        h: Math.max(MIN_FLOAT.h, start.h + ev.clientY - sy),
      });
    const up = () => {
      window.removeEventListener("pointermove", mv);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", mv);
    window.addEventListener("pointerup", up);
  };

  return (
    <section
      className="panel floating"
      data-panel={id}
      data-place="float"
      style={{ left: r.x, top: r.y, width: r.w, height: id === "player" ? undefined : r.h, zIndex }}
      onPointerDown={(e) => {
        front(id);
        // A panel's own header is its title bar when floating.
        const t = e.target as HTMLElement;
        if (OWN_HEADER[id] && t.closest(".panel-head") && !t.closest("button, input, select, label, .fader")) startDrag(e, id, "float");
      }}
    >
      <PanelControls id={id} place="float" />
      {!OWN_HEADER[id] && <div className="float-title" onPointerDown={(e) => startDrag(e, id, "float")}>{PANEL_TITLES[id]}</div>}
      <div className="panel-body">{children}</div>
      <div className="resize-corner" onPointerDown={onResize} />
    </section>
  );
}

function fitRect(r: Rect): Rect {
  const W = window.innerWidth, H = window.innerHeight;
  const w = Math.min(r.w, W - 16);
  const h = Math.min(r.h, H - 16);
  return { w, h, x: Math.max(8 - w + 80, Math.min(r.x, W - 80)), y: Math.max(0, Math.min(r.y, H - 40)) };
}

// ---------------- drag & drop ----------------

function startDrag(e: React.PointerEvent, id: PanelId, place: Place) {
  if (e.button !== 0) return;
  e.preventDefault();
  e.stopPropagation();
  const layout = useLayout.getState();
  const panelEl = (e.currentTarget as HTMLElement).closest("[data-panel]") as HTMLElement | null;
  const pr = panelEl?.getBoundingClientRect();
  const f = layout.panels[id].float;
  const sx = e.clientX, sy = e.clientY;
  // Keep the grab point in proportion when the panel changes size on undock.
  const dx = place === "float" && pr ? sx - pr.left : Math.min(40, f.w / 2);
  const dy = place === "float" && pr ? sy - pr.top : 14;
  let moved = false;
  layout.front(id);

  const mv = (ev: PointerEvent) => {
    if (!moved && Math.hypot(ev.clientX - sx, ev.clientY - sy) < 5) return;
    moved = true;
    const x = ev.clientX - dx, y = ev.clientY - dy;
    const target = computeTarget(id, ev.clientX, ev.clientY, { x, y, w: f.w, h: f.h });
    useDrag.setState({ drag: { id, dx, dy, x, y, w: f.w, h: f.h, target } });
  };
  const up = () => {
    window.removeEventListener("pointermove", mv);
    window.removeEventListener("pointerup", up);
    const d = useDrag.getState().drag;
    useDrag.setState({ drag: null });
    if (!moved || !d?.target) return;
    const t = d.target;
    if (t.place === "float") useLayout.getState().move(id, "float", undefined, fitRect(t.rect));
    else useLayout.getState().move(id, t.place, t.order);
  };
  window.addEventListener("pointermove", mv);
  window.addEventListener("pointerup", up);
}

function computeTarget(id: PanelId, px: number, py: number, floatRect: Rect): DropTarget {
  const W = window.innerWidth, H = window.innerHeight;
  const { panels, regions } = useLayout.getState();
  const count = (d: Dock) => (Object.keys(panels) as PanelId[]).filter((k) => k !== id && panels[k].open && panels[k].place === d).length;
  // 1. window edges
  if (px < EDGE) return { place: "left", order: count("left"), rect: { x: 0, y: 0, w: regions.left || 230, h: H } };
  if (px > W - EDGE) return { place: "right", order: count("right"), rect: { x: W - (regions.right || 330), y: 0, w: regions.right || 330, h: H } };
  if (py < EDGE * 0.6) return { place: "top", order: 0, rect: { x: 0, y: 0, w: W, h: 90 } };
  if (py > H - EDGE * 0.6) return { place: "bottom", order: count("bottom"), rect: { x: 0, y: H - 90, w: W, h: 90 } };
  // 2. beside another docked panel (before/after it)
  for (const el of document.elementsFromPoint(px, py)) {
    const h = el as HTMLElement;
    const pid = h.dataset?.panel as PanelId | undefined;
    const place = h.dataset?.place as Place | undefined;
    if (!pid || pid === id || !place || place === "float") continue;
    const r = h.getBoundingClientRect();
    const order = Number(h.dataset.order ?? 0);
    const vertical = place === "left" || place === "right" || place === "top" || place === "bottom";
    if (vertical) {
      const after = py > r.top + r.height / 2;
      return {
        place,
        order: order + (after ? 1 : 0),
        rect: { x: r.left, y: after ? r.top + r.height / 2 : r.top, w: r.width, h: r.height / 2 },
      };
    }
  }
  // 3. float where dropped
  return { place: "float", rect: floatRect };
}

function DropOverlay() {
  const drag = useDrag((s) => s.drag);
  if (!drag) return null;
  const t = drag.target;
  const floatingSelf = useLayout.getState().panels[drag.id].place === "float";
  return (
    <div className="drop-overlay">
      <div className="edge-hint left" />
      <div className="edge-hint right" />
      <div className="edge-hint top" />
      <div className="edge-hint bottom" />
      {t && (t.place !== "float" || !floatingSelf) && (
        <div
          className={`drop-preview ${t.place === "float" ? "float" : "dock"}`}
          style={{ left: t.rect.x, top: t.rect.y, width: t.rect.w, height: t.rect.h }}
        >
          <span>{PANEL_TITLES[drag.id]}</span>
        </div>
      )}
    </div>
  );
}

// ---------------- splitters ----------------

function VSplitter({ dock }: { dock: "left" | "right" }) {
  const setRegion = useLayout((s) => s.setRegion);
  const onDown = (e: React.PointerEvent) => {
    e.preventDefault();
    const mv = (ev: PointerEvent) => {
      const px = dock === "left" ? ev.clientX : window.innerWidth - ev.clientX;
      setRegion(dock, Math.max(170, Math.min(560, px - 8)));
    };
    const up = () => {
      window.removeEventListener("pointermove", mv);
      window.removeEventListener("pointerup", up);
      document.body.classList.remove("resizing");
    };
    document.body.classList.add("resizing");
    window.addEventListener("pointermove", mv);
    window.addEventListener("pointerup", up);
  };
  return <div className="vsplit" onPointerDown={onDown} />;
}

function HResizer({ id, edge }: { id: PanelId; edge: "top" | "bottom" }) {
  const setHeight = useLayout((s) => s.setHeight);
  const ref = useRef<HTMLDivElement>(null);
  const onDown = (e: React.PointerEvent) => {
    e.preventDefault();
    const item = ref.current?.parentElement;
    if (!item) return;
    const start = item.getBoundingClientRect().height;
    const sy = e.clientY;
    const mv = (ev: PointerEvent) => {
      const d = edge === "top" ? sy - ev.clientY : ev.clientY - sy;
      setHeight(id, Math.max(120, Math.min(window.innerHeight * 0.7, start + d)));
    };
    const up = () => {
      window.removeEventListener("pointermove", mv);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", mv);
    window.addEventListener("pointerup", up);
  };
  return <div ref={ref} className={`hsplit hsplit-${edge}`} onPointerDown={onDown} />;
}

/** Re-render on window resize so floating panels stay on screen. */
export function useWindowSize() {
  const [, set] = useState(0);
  useEffect(() => {
    const f = () => set((n) => n + 1);
    window.addEventListener("resize", f);
    return () => window.removeEventListener("resize", f);
  }, []);
}
