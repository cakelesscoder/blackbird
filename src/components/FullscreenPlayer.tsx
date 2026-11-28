import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { cmd, Lyrics, Song } from "../lib/api";
import { livePos, useApp, useEngine } from "../lib/store";
import { coverUrl } from "../lib/util";
import { extractArtColors, useViz, VIZ_STYLES, VizCfg } from "../lib/viz";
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

  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      if (e.key === "Escape") { e.stopPropagation(); vizOpen ? setVizOpen(false) : useApp.getState().closeNowPlaying(); }
    };
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, [vizOpen]);

  // The cover breathes with the kick.
  useEffect(() => {
    if (!viz.pulse) { if (pulse.current) pulse.current.style.transform = ""; return; }
    let raf = 0, lv = 0;
    const loop = () => {
      const b = bassLevel();
      lv += (b - lv) * (b > lv ? 0.5 : 0.12);
      if (pulse.current) pulse.current.style.transform = `scale(${1 + Math.max(0, lv - 0.25) * 0.07})`;
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, [viz.pulse]);

  const next = p && p.index != null ? p.queue[p.index + 1] : undefined;
  const centred = CENTRED.has(viz.style);
  const opts = { palette: viz.palette, c1: viz.c1, c2: viz.c2, sensitivity: viz.sensitivity, smoothing: viz.smoothing, peaks: viz.peaks, glow: viz.glow };
  const close = () => useApp.getState().closeNowPlaying();

  return (
    <div className={`npv-view ${side ? "has-side" : ""}`} ref={root}>
      <div className="npv-backdrop npv-base" />
      {art && <div className="npv-backdrop npv-bg" style={{ backgroundImage: `url(${art})` }} />}
      <div className="npv-backdrop npv-shade" />
      {!centred && <div className="npv-backdrop npv-bottom-viz"><Visualizer style={viz.style} bands={Math.round(viz.bands * 1.3)} opts={opts} /></div>}

      <div className="npv-top">
        <button className="icon-btn" title="Close (Esc)" onClick={close}><IChevronDown size={20} /></button>
        <div className="npv-top-title dim">{p?.dj_mode ? `Deck ${"AB"[active]}` : "Now playing"}</div>
        <div className="npv-top-right">
          <button className={`icon-btn ${side === "lyrics" ? "on" : ""}`} title="Lyrics" onClick={() => setSide(side === "lyrics" ? null : "lyrics")}><ILyrics size={18} /></button>
          <button className={`icon-btn ${side === "queue" ? "on" : ""}`} title="Up next" onClick={() => setSide(side === "queue" ? null : "queue")}><IQueue size={18} /></button>
          <div className="pop-anchor">
            <button className={`icon-btn ${vizOpen ? "on" : ""}`} title="Visualiser" onClick={() => setVizOpen(!vizOpen)}><ISparkle size={18} /></button>
            {vizOpen && <VizSettings onClose={() => setVizOpen(false)} />}
          </div>
          <CastButton size={18} up={false} />
          <ShareButton size={18} />
        </div>
      </div>

      <div className="npv-main">
        <div className="npv-left">
          <div className={`npv-art-wrap ${viz.style}`}>
            {centred && <Visualizer style={viz.style} className="npv-ring-viz" bands={viz.bands} innerRadius={0.27} opts={opts} />}
            <div className="npv-fly" ref={fly}>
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
  const userScroll = useRef(0);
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

  // Follow the playhead.
  useEffect(() => {
    if (!ly?.synced) return;
    let raf = 0, last = -2;
    const loop = () => {
      const t = livePos(deck) + 0.1 + offRef.current;
      let i = -1;
      for (let k = 0; k < ly.lines.length; k++) { if ((ly.lines[k].t ?? 0) <= t) i = k; else break; }
      if (i !== last) { last = i; setCur(i); }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, [ly, deck]);
  useEffect(() => {
    if (cur < 0 || Date.now() - userScroll.current < 3500) return;
    const el = box.current?.querySelector<HTMLElement>(`[data-i="${cur}"]`);
    if (el && box.current) box.current.scrollTo({ top: el.offsetTop - box.current.clientHeight * 0.4, behavior: "smooth" });
  }, [cur]);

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
  else
    body = ly.lines.map((l, i) => (
      <div key={i} data-i={i}
        className={`ly-line ${ly.synced ? (i === cur ? "cur" : i < cur ? "past" : "") : "plain"} ${l.text.trim() ? "" : "gap"}`}
        onClick={() => ly.synced && l.t != null && cmd.seek(Math.max(0, l.t - off))}>
        {l.text.trim() || "♪"}
      </div>
    ));

  return (
    <div className="lyrics">
      <div className="ly-scroll" ref={box} onWheel={() => (userScroll.current = Date.now())} onTouchMove={() => (userScroll.current = Date.now())}>
        <div className="ly-pad" />
        {body}
        <div className="ly-pad" />
      </div>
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

function VizSettings({ onClose }: { onClose: () => void }) {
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
      <div className="pop-title sub">Colours</div>
      <div className="seg viz-pal">
        {([["art", "Album art"], ["theme", "Theme"], ["rainbow", "Rainbow"], ["custom", "Custom"]] as const).map(([k, n]) => (
          <button key={k} className={v.palette === k ? "on" : ""} onClick={() => v.set({ palette: k })}>{n}</button>
        ))}
      </div>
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
