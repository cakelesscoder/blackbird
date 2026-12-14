import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { cmd, Lyrics, Song } from "../lib/api";
import { livePos, useApp, useEngine } from "../lib/store";
import { coverUrl } from "../lib/util";
import { ALL_STYLES, CLASSIC, CLASSIC_STYLES, extractArtColors, LAMPS, useArtColors, useViz, VIZ_STYLES, VizCfg, VizStyle } from "../lib/viz";
import { setAccentOverride } from "../lib/theme";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { bassLevel, Visualizer } from "./Visualizer";
import { SeekBar } from "./PlayerBar";
import { QueueList } from "./QueueList";
import { CastButton, ShareButton } from "./Share";
import { IChevronDown, ILyrics, INext, IPause, IPlay, IPrev, IQueue, IRefresh, ISparkle } from "./Icons";
import { AlbumLink, ArtistLink } from "./Links";

const EASE = "cubic-bezier(.16,1,.3,1)";
const CENTRED = new Set(["radial", "rings", "particles"]);

/** The rect transform that makes `to` look like it sits exactly over `from`. */
function flip(from: DOMRect, to: DOMRect) {
  return `translate(${from.left - to.left}px, ${from.top - to.top}px) scale(${from.width / to.width}, ${from.height / to.height})`;
}

/** Enlarged now-playing view. Grows out of the cover you clicked and shrinks back into it. */
export function FullscreenPlayer() {
  const open = useApp((s) => s.fullscreen);
  return open ? <NowPlaying /> : null;
}

function NowPlaying() {
  const p = useApp((s) => s.player);
  const closing = useApp((s) => s.npClosing);
  // The deck you're hearing: the only one playing, or the master deck if both (or neither) are.
  const playingDecks = useEngine((s) => (s.snap ? s.snap.decks.map((d) => d.playing && d.loaded) : [false, false]).join());
  const active = playingDecks === "true,false" ? 0 : playingDecks === "false,true" ? 1 : p?.active ?? 0;
  const playing = useEngine((s) => s.snap?.decks.some((d) => d.playing) ?? false);
  const viz = useViz();
  const [side, setSide] = useState<"lyrics" | "queue" | null>(() => (localStorage.getItem("deckify-np-side") as "lyrics" | "queue" | null) || "lyrics");
  const [vizOpen, setVizOpen] = useState(false);
  const artWrap = useRef<HTMLDivElement>(null);
  // While it's open, menus, lyrics and buttons take the visualiser's colours (album art or
  // your own); the theme is back the moment it closes.
  const artColors = useArtColors((st) => st.colors);
  const accentPair: [string, string] | null = viz.palette === "art" ? artColors : viz.palette === "custom" ? [viz.c1, viz.c2] : null;
  const accentKey = accentPair?.join("|") ?? "";
  useLayoutEffect(() => {
    setAccentOverride(accentPair);
  }, [accentKey]);
  useLayoutEffect(() => () => setAccentOverride(null), []);
  useEffect(() => { localStorage.setItem("deckify-np-side", side ?? ""); }, [side]);

  const root = useRef<HTMLDivElement>(null);
  const fly = useRef<HTMLDivElement>(null);
  const pulse = useRef<HTMLDivElement>(null);

  const song = p?.deck_songs[active] ?? (p?.index != null ? p.queue[p.index] : null);
  const art = coverUrl(song?.coverArt, 800);
  useEffect(() => extractArtColors(art), [art]);

  // Opening: the cover flies from where it was clicked; everything else fades in around it.
  useLayoutEffect(() => {
    const from = useApp.getState().npFrom;
    const el = fly.current!;
    const r = root.current!;
    r.querySelectorAll<HTMLElement>(".npv-backdrop").forEach((b) => b.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 320, easing: "ease-out" }));
    r.querySelectorAll<HTMLElement>(".npv-fade").forEach((b, i) =>
      b.animate([{ opacity: 0, transform: "translateY(14px)" }, { opacity: 1, transform: "none" }], { duration: 420, delay: 120 + i * 40, easing: EASE, fill: "backwards" }),
    );
    if (from?.isConnected) {
      const a = from.getBoundingClientRect();
      el.animate([{ transform: flip(a, el.getBoundingClientRect()), borderRadius: "8px" }, { transform: "none" }], { duration: 560, easing: EASE });
    } else {
      el.animate([{ transform: "scale(.85)", opacity: 0 }, { transform: "none", opacity: 1 }], { duration: 380, easing: EASE });
    }
  }, []);

  // Once it has grown in, the app underneath is hidden (and its animations stop drawing): the
  // page doesn't pay for repainting what nobody can see. Shown again as soon as closing starts.
  useEffect(() => {
    if (closing) return;
    const t = setTimeout(() => document.body.classList.add("np-covered"), 650);
    return () => { clearTimeout(t); document.body.classList.remove("np-covered"); };
  }, [closing]);

  // Closing: the reverse, then unmount.
  useEffect(() => {
    if (!closing) return;
    const done = () => useApp.setState({ fullscreen: false, npClosing: false });
    const from = useApp.getState().npFrom;
    const el = fly.current!;
    const r = root.current!;
    const dur = 380;
    r.querySelectorAll<HTMLElement>(".npv-backdrop, .npv-fade, .npv-side, .npv-top").forEach((b) => b.animate([{ opacity: 1 }, { opacity: 0 }], { duration: dur * 0.8, easing: "ease-in", fill: "forwards" }));
    const anim = from?.isConnected && from.getBoundingClientRect().width > 0
      ? el.animate([{ transform: "none" }, { transform: flip(from.getBoundingClientRect(), el.getBoundingClientRect()), borderRadius: "8px" }], { duration: dur, easing: "cubic-bezier(.5,0,.2,1)", fill: "forwards" })
      : el.animate([{ opacity: 1 }, { opacity: 0, transform: "scale(.9)" }], { duration: dur * 0.7, fill: "forwards" });
    anim.onfinish = done;
    const t = setTimeout(done, dur + 200); // in case the animation is dropped
    return () => clearTimeout(t);
  }, [closing]);

  const full = viz.full || CLASSIC.has(viz.style);
  // Step through every style (staying full screen when it is).
  const stepStyle = (d: number) => {
    const v = useViz.getState();
    const i = ALL_STYLES.indexOf(v.style);
    const style = ALL_STYLES[(i + d + ALL_STYLES.length) % ALL_STYLES.length];
    v.set({ style, full: v.full || CLASSIC.has(v.style) });
  };
  const toggleFull = () => {
    const v = useViz.getState();
    if (full) v.set({ full: false, ...(CLASSIC.has(v.style) ? { style: "radial" as VizStyle } : {}) });
    else v.set({ full: true });
  };

  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement).tagName;
      if (tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA") return;
      if (e.key === "Escape") {
        e.stopPropagation();
        if (vizOpen) setVizOpen(false);
        else if (full) toggleFull();
        else useApp.getState().closeNowPlaying();
      } else if ((e.key === "f" || e.key === "F") && !e.ctrlKey && !e.metaKey) toggleFull();
      else if (e.key === "]") stepStyle(1);
      else if (e.key === "[") stepStyle(-1);
    };
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, [vizOpen, full]);

  // Full screen: the window goes full screen too (and back to how it was after).
  useEffect(() => {
    if (!full) return;
    const win = getCurrentWindow();
    let was: boolean | null = null;
    win.isFullscreen().then((w) => { was = w; if (!w) win.setFullscreen(true).catch(() => {}); }).catch(() => {});
    return () => { if (was === false) win.setFullscreen(false).catch(() => {}); };
  }, [full]);

  // Full screen: controls and the cursor get out of the way when the mouse rests.
  const [idle, setIdle] = useState(false);
  useEffect(() => {
    if (!full) { setIdle(false); return; }
    let t = 0;
    const wake = () => { setIdle(false); clearTimeout(t); t = window.setTimeout(() => setIdle(true), 2800); };
    wake();
    window.addEventListener("pointermove", wake);
    window.addEventListener("pointerdown", wake);
    window.addEventListener("keydown", wake);
    return () => { clearTimeout(t); window.removeEventListener("pointermove", wake); window.removeEventListener("pointerdown", wake); window.removeEventListener("keydown", wake); };
  }, [full]);

  // Classic auto-cycle between styles.
  useEffect(() => {
    if (!full || !viz.cycle) return;
    const t = setTimeout(() => stepStyle(1), viz.cycle * 1000);
    return () => clearTimeout(t);
  }, [full, viz.cycle, viz.style]);

  // The cover breathes with the kick. Only the picture scales (its shadow is a separate layer
  // that stays put: a scaled shadow is re-blurred every frame), and only when the size changes.
  useEffect(() => {
    if (!viz.pulse) { if (pulse.current) pulse.current.style.transform = ""; return; }
    let raf = 0, lv = 0, shown = "";
    const loop = () => {
      raf = requestAnimationFrame(loop);
      const b = bassLevel();
      lv += (b - lv) * (b > lv ? 0.5 : 0.12);
      const s = `scale(${(1 + Math.max(0, lv - 0.25) * 0.07).toFixed(4)})`;
      if (s !== shown && pulse.current) { shown = s; pulse.current.style.transform = s; }
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, [viz.pulse]);

  const next = p && p.index != null ? p.queue[p.index + 1] : undefined;
  const centred = !full && CENTRED.has(viz.style);
  const opts = { palette: viz.palette, c1: viz.c1, c2: viz.c2, sensitivity: viz.sensitivity, smoothing: viz.smoothing, peaks: viz.peaks, glow: viz.glow, lamp: viz.lamp };
  const close = () => useApp.getState().closeNowPlaying();

  return (
    <div className={`npv-view ${side ? "has-side" : ""} ${full ? "full" : ""} ${idle && !vizOpen ? "idle" : ""}`} ref={root}>
      <div className="npv-backdrop npv-base" />
      {art && <div className="npv-backdrop npv-bg" style={{ backgroundImage: `url(${art})` }} />}
      <div className="npv-backdrop npv-shade" />
      {full ? (
        <div className="npv-backdrop npv-full-viz"><Visualizer style={viz.style} bands={CLASSIC.has(viz.style) ? viz.bands : Math.round(viz.bands * 1.5)} innerRadius={0.16} opts={opts} /></div>
      ) : centred ? (
        // Across the whole view, centred on the cover: nothing gets cut off at a box edge.
        <div className="npv-backdrop npv-center-viz"><Visualizer style={viz.style} bands={viz.bands} innerRadius={0.27} anchor={artWrap} scale={viz.style === "particles" ? 3.2 : 2} opts={opts} /></div>
      ) : <div className="npv-backdrop npv-bottom-viz"><Visualizer style={viz.style} bands={Math.round(viz.bands * 1.3)} opts={opts} /></div>}

      <div className="npv-top">
        <button className="icon-btn" title="Close (Esc)" onClick={close}><IChevronDown size={20} /></button>
        <div className="npv-top-title dim">{p?.dj_mode ? `Deck ${"AB"[active]}` : "Now playing"}</div>
        <div className="npv-top-right">
          <button className={`icon-btn ${side === "lyrics" ? "on" : ""}`} title="Lyrics" onClick={() => setSide(side === "lyrics" ? null : "lyrics")}><ILyrics size={18} /></button>
          <button className={`icon-btn ${side === "queue" ? "on" : ""}`} title="Up next" onClick={() => setSide(side === "queue" ? null : "queue")}><IQueue size={18} /></button>
          <div className="pop-anchor">
            <button className={`icon-btn ${vizOpen ? "on" : ""}`} title="Visualiser" onClick={() => setVizOpen(!vizOpen)}><ISparkle size={18} /></button>
            {vizOpen && <VizSettings onClose={() => setVizOpen(false)} full={full} toggleFull={toggleFull} />}
          </div>
          <CastButton size={18} up={false} />
          <ShareButton size={18} />
        </div>
      </div>

      <div className="npv-main">
        <div className="npv-left">
          <div className={`npv-art-wrap ${viz.style}`} ref={artWrap}>
            <div className="npv-fly" ref={fly}>
              <div className={`npv-shadow ${viz.style === "radial" ? "round" : ""}`} />
              <div className="npv-pulse" ref={pulse}>
                {art ? <img className={`npv-art ${viz.style === "radial" ? "round" : ""} ${viz.style === "radial" && viz.spin && playing ? "spinning" : ""}`} src={art} alt="" /> : <div className="npv-art ph" />}
              </div>
            </div>
          </div>
          <div className="npv-meta npv-fade">
            <div className="npv-title">{song?.title ?? "Nothing playing"}</div>
            <div className="npv-artist dim"><ArtistLink id={song?.artistId} name={song?.artist} />{song?.album ? <span> · <AlbumLink id={song.albumId} name={song.album} /></span> : null}</div>
          </div>
          <div className="npv-seek npv-fade"><SeekBar deck={active} /></div>
          <div className="npv-controls npv-fade">
            <button className="icon-btn" onClick={() => cmd.prev()}><IPrev size={22} /></button>
            <button className="play-btn big" onClick={() => cmd.togglePlay()}>{playing ? <IPause size={24} /> : <IPlay size={24} />}</button>
            <button className="icon-btn" onClick={() => cmd.next()}><INext size={22} /></button>
          </div>
          {next && <div className="npv-next dim npv-fade">Up next: <b>{next.title}</b> · <ArtistLink id={next.artistId} name={next.artist} /></div>}
        </div>
        {side && (
          <div className="npv-side npv-fade">
            {side === "lyrics" ? <LyricsPane song={song ?? null} deck={active} /> : <div className="npv-queue"><QueueList compact /></div>}
          </div>
        )}
      </div>
    </div>
  );
}

// ---------------- lyrics ----------------

function lyricOffsets(): Record<string, number> {
  try { return JSON.parse(localStorage.getItem("deckify-lyric-offsets") ?? "{}"); } catch { return {}; }
}

function LyricsPane({ song, deck }: { song: Song | null; deck: number }) {
  const [online, setOnline] = useState(() => localStorage.getItem("deckify-lyrics-online") !== "off");
  const [ly, setLy] = useState<Lyrics | null>(null);
  const [loading, setLoading] = useState(false);
  const [cur, setCur] = useState(-1);
  const box = useRef<HTMLDivElement>(null);
  // Per-song timing nudge (seconds; positive = lines arrive earlier).
  const [off, setOff] = useState(0);
  useEffect(() => setOff(song ? lyricOffsets()[song.id] ?? 0 : 0), [song?.id]);
  const nudge = (d: number) => {
    if (!song) return;
    const v = Math.round((off + d) * 100) / 100;
    setOff(v);
    const all = lyricOffsets();
    if (v) all[song.id] = v; else delete all[song.id];
    localStorage.setItem("deckify-lyric-offsets", JSON.stringify(all));
  };
  const offRef = useRef(0);
  offRef.current = off;

  const load = useCallback((refresh = false) => {
    if (!song) { setLy(null); return; }
    setLoading(true);
    cmd.lyrics(song, online, refresh).then(setLy).catch(() => setLy(null)).finally(() => setLoading(false));
  }, [song?.id, online]);
  useEffect(() => { setLy(null); setCur(-1); load(); }, [load]);

  // Follow the playhead: which line is on, and how far through it we are (written straight to
  // the line's style every frame, so the sweep is smooth without re-rendering the list).
  const INTRO = -2; // the dots before the first line, when it starts late
  const hasIntro = !!ly?.synced && (ly.lines[0]?.t ?? 0) > 4;
  useEffect(() => {
    if (!ly?.synced) return;
    let raf = 0, last = -3;
    const loop = () => {
      const t = livePos(deck) + 0.1 + offRef.current;
      let i = -1;
      for (let k = 0; k < ly.lines.length; k++) { if ((ly.lines[k].t ?? 0) <= t) i = k; else break; }
      if (i < 0 && hasIntro) i = INTRO;
      if (i !== last) { last = i; setCur(i); }
      const el = box.current?.querySelector<HTMLElement>(".ly-line.cur");
      if (el) {
        const from = i === INTRO ? 0 : ly.lines[i]?.t ?? 0;
        const to = i === INTRO ? ly.lines[0].t ?? 1 : ly.lines[i + 1]?.t ?? from + 4;
        // Sung lines sweep over most of the time to the next one; a pause after it stays lit.
        const gap = el.classList.contains("gap") || i === INTRO;
        const span = gap ? to - from : Math.min(to - from, Math.max(1.2, (to - from) * 0.85), 9);
        const pr = Math.max(0, Math.min(1, (t - from) / Math.max(0.1, span)));
        el.style.setProperty("--pn", pr.toFixed(4));
        el.style.setProperty("--p", `${(pr * 112 - 6).toFixed(2)}%`);
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, [ly, deck, hasIntro]);

  // Synced lyrics glide (a GPU transform) to keep the current line about 40 % down. A wheel or
  // drag scrolls freely for a few seconds, then it glides back.
  const list = useRef<HTMLDivElement>(null);
  const shift = useRef(0);
  const [free, setFree] = useState(false);
  const freeTimer = useRef(0);
  const place = useCallback((y: number, animate: boolean) => {
    const l = list.current, b = box.current;
    if (!l || !b) return;
    const max = Math.max(0, l.scrollHeight - b.clientHeight * 0.5);
    shift.current = Math.max(-b.clientHeight * 0.45, Math.min(max, y));
    l.style.transition = animate ? "transform .7s cubic-bezier(.22,1,.36,1)" : "none";
    l.style.transform = `translate3d(0, ${-shift.current}px, 0)`;
  }, []);
  const follow = useCallback((animate = true) => {
    const b = box.current, l = list.current;
    if (!b || !l || !ly?.synced) return;
    const el = l.querySelector<HTMLElement>(".ly-line.cur") ?? l.querySelector<HTMLElement>(".ly-line");
    if (el) place(el.offsetTop + el.offsetHeight / 2 - b.clientHeight * 0.4, animate);
  }, [ly, place]);
  useEffect(() => { if (!free) follow(); }, [cur, free, follow]);
  useEffect(() => { follow(false); }, [ly, follow]);
  useEffect(() => {
    const b = box.current;
    if (!b) return;
    const ro = new ResizeObserver(() => !free && follow(false));
    ro.observe(b);
    return () => ro.disconnect();
  }, [free, follow]);
  const scrollBy = (dy: number) => {
    if (!ly?.synced) return;
    setFree(true);
    place(shift.current + dy, false);
    clearTimeout(freeTimer.current);
    freeTimer.current = window.setTimeout(() => setFree(false), 3500);
  };
  useEffect(() => () => clearTimeout(freeTimer.current), []);
  const drag = useRef<number | null>(null);
  const dragged = useRef(false);

  const toggleOnline = () => {
    const v = !online;
    setOnline(v);
    localStorage.setItem("deckify-lyrics-online", v ? "on" : "off");
  };

  let body: React.ReactNode;
  if (!song) body = <div className="ly-empty">Nothing playing</div>;
  else if (loading && !ly) body = <div className="ly-empty"><span className="spinner" /> Looking for lyrics…</div>;
  else if (ly?.instrumental) body = <div className="ly-empty">♪ Instrumental ♪</div>;
  else if (!ly?.lines.length)
    body = (
      <div className="ly-empty">
        No lyrics found for this song.
        {!online && <button className="btn small" onClick={toggleOnline}>Search online (LRCLIB)</button>}
      </div>
    );
  else {
    const dots = <span className="ly-dots"><i /><i /><i /></span>;
    const at = cur === INTRO ? -1 : cur;
    body = (
      <>
        {hasIntro && <div className={`ly-line gap ${cur === INTRO ? "cur" : "past"}`} style={{ ["--d" as string]: cur === INTRO ? 0 : 1 + Math.max(0, at) }}>{dots}</div>}
        {ly.lines.map((l, i) => {
          const d = Math.abs(i - at);
          const gap = !l.text.trim();
          return (
            <div key={i} data-i={i} style={ly.synced ? { ["--d" as string]: Math.min(d, 6) } : undefined}
              className={`ly-line ${ly.synced ? (i === cur ? "cur" : i < cur ? "past" : "") : "plain"} ${gap ? "gap" : ""}`}
              onClick={() => !dragged.current && ly.synced && l.t != null && cmd.seek(Math.max(0, l.t - off))}>
              {gap ? (ly.synced ? dots : "♪") : l.text}
            </div>
          );
        })}
      </>
    );
  }

  return (
    <div className="lyrics">
      {ly?.synced && ly.lines.length ? (
        <div className={`ly-scroll synced ${free ? "free" : ""}`} ref={box}
          onWheel={(e) => scrollBy(e.deltaMode === 1 ? e.deltaY * 32 : e.deltaY)}
          onPointerDown={(e) => { drag.current = e.clientY; dragged.current = false; }}
          onPointerMove={(e) => { if (drag.current != null && e.buttons) { const dy = drag.current - e.clientY; if (Math.abs(dy) > 2) { scrollBy(dy); drag.current = e.clientY; dragged.current = true; } } }}
          onPointerUp={() => { drag.current = null; }}>
          <div className="ly-list" ref={list}>{body}</div>
        </div>
      ) : (
        <div className="ly-scroll" ref={box}>
          <div className="ly-pad" />
          {body}
          <div className="ly-pad" />
        </div>
      )}
      <div className="ly-foot dim">
        {ly?.lines.length ? <span>{ly.synced ? "Synced" : "Unsynced"} lyrics · {ly.source}</span> : <span />}
        <span className="ly-acts">
          {ly?.synced && (
            <span className="ly-nudge" title="Lyrics out of time? Nudge them (saved for this song)">
              <button className="btn small" onClick={() => nudge(-0.25)}>Later</button>
              <button className="ly-off" onClick={() => nudge(-off)} title="Reset">{off ? `${off > 0 ? "+" : ""}${off.toFixed(2)} s` : "±0"}</button>
              <button className="btn small" onClick={() => nudge(0.25)}>Earlier</button>
            </span>
          )}
          <label className="check" title="Look up lyrics on lrclib.net when the server has none"><input type="checkbox" checked={online} onChange={toggleOnline} /> Online</label>
          <button className="icon-btn" title="Look again" onClick={() => load(true)}><IRefresh size={14} /></button>
        </span>
      </div>
    </div>
  );
}

// ---------------- visualiser settings ----------------

function VizSettings({ onClose, full, toggleFull }: { onClose: () => void; full: boolean; toggleFull: () => void }) {
  const v = useViz();
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const f = (e: PointerEvent) => ref.current && !ref.current.parentElement!.contains(e.target as Node) && onClose();
    window.addEventListener("pointerdown", f, true);
    return () => window.removeEventListener("pointerdown", f, true);
  }, [onClose]);
  const slider = (label: string, k: keyof VizCfg, min: number, max: number, step: number, fmt: (x: number) => string) => {
    const val = v[k] as number;
    return (
      <label className="row"><span>{label} <span className="dim">{fmt(val)}</span></span>
        <input type="range" className="slider" min={min} max={max} step={step} value={val}
          style={{ ["--p" as string]: `${((val - min) / (max - min)) * 100}%` }}
          onChange={(e) => v.set({ [k]: +e.target.value } as Partial<VizCfg>)} />
      </label>
    );
  };
  const tick = (label: string, k: keyof VizCfg) => (
    <label className="check viz-tick"><input type="checkbox" checked={v[k] as boolean} onChange={(e) => v.set({ [k]: e.target.checked } as Partial<VizCfg>)} /> {label}</label>
  );
  return (
    <div className="popover viz-pop down" ref={ref}>
      <div className="pop-title">Visualiser</div>
      <div className="viz-styles">
        {VIZ_STYLES.map(([s, name]) => (
          <button key={s} className={`chip-btn ${v.style === s ? "on" : ""}`} onClick={() => v.set({ style: s })}>{name}</button>
        ))}
      </div>
      <div className="pop-title sub">Classic (full screen)</div>
      <div className="viz-styles">
        {CLASSIC_STYLES.map(([s, name]) => (
          <button key={s} className={`chip-btn ${v.style === s ? "on" : ""}`} onClick={() => v.set({ style: s })}>{name}</button>
        ))}
      </div>
      <div className="row viz-full-row">
        <button className={`btn small ${full ? "accent" : ""}`} onClick={toggleFull} title="F">{full ? "Exit full screen" : "Full screen"}</button>
        <span className="dim small">Cycle</span>
        <div className="seg">
          {([[0, "Off"], [20, "20 s"], [45, "45 s"], [90, "90 s"]] as const).map(([k, n]) => (
            <button key={k} className={v.cycle === k ? "on" : ""} onClick={() => v.set({ cycle: k })}>{n}</button>
          ))}
        </div>
      </div>
      <div className="dim small">F: full screen · [ and ]: change style · Esc: back</div>
      <div className="pop-title sub">Colours</div>
      <div className="seg viz-pal">
        {([["art", "Album art"], ["theme", "Theme"], ["rainbow", "Rainbow"], ["custom", "Custom"]] as const).map(([k, n]) => (
          <button key={k} className={v.palette === k ? "on" : ""} onClick={() => v.set({ palette: k })}>{n}</button>
        ))}
      </div>
      {v.style === "lava" && (
        <>
          <div className="pop-title sub">Lamp</div>
          <div className="viz-lamps">
            <button className={`viz-lamp ${!v.lamp ? "on" : ""}`} title="Follow the colours above" onClick={() => v.set({ lamp: "" })}><span className="dim small">Aa</span></button>
            {LAMPS.map(([name, wax, liquid]) => (
              <button key={name} className={`viz-lamp ${v.lamp === name ? "on" : ""}`} title={`${name} (wax / liquid)`} onClick={() => v.set({ lamp: name })}
                style={{ background: `linear-gradient(${liquid}88, ${liquid})` }}><i style={{ background: wax }} /></button>
            ))}
          </div>
        </>
      )}
      {v.palette === "custom" && (
        <div className="row viz-colors">
          <input type="color" value={v.c1} onChange={(e) => v.set({ c1: e.target.value })} />
          <input type="color" value={v.c2} onChange={(e) => v.set({ c2: e.target.value })} />
        </div>
      )}
      {slider("Sensitivity", "sensitivity", 0.4, 2.5, 0.05, (x) => `${Math.round(x * 100)}%`)}
      {slider("Smoothing", "smoothing", 0, 1, 0.05, (x) => `${Math.round(x * 100)}%`)}
      {slider("Detail", "bands", 16, 128, 4, (x) => `${x}`)}
      <div className="viz-ticks">
        {tick("Glow", "glow")}
        {tick("Peak caps", "peaks")}
        {tick("Cover pulses", "pulse")}
        {tick("Spin record", "spin")}
      </div>
      <button className="btn small" onClick={v.reset}>Reset</button>
    </div>
  );
}
