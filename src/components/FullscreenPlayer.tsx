import { useEffect, useState } from "react";
import { cmd } from "../lib/api";
import { useApp, useEngine } from "../lib/store";
import { coverUrl } from "../lib/util";
import { Visualizer, VizStyle } from "./Visualizer";
import { SeekBar } from "./PlayerBar";
import { IClose, INext, IPause, IPlay, IPrev } from "./Icons";

/** Immersive now-playing view with the live visualiser. Toggle with V or by clicking the cover. */
export function FullscreenPlayer() {
  const open = useApp((s) => s.fullscreen);
  const p = useApp((s) => s.player);
  const active = p?.active ?? 0;
  const playing = useEngine((s) => s.snap?.decks.some((d) => d.playing) ?? false);
  const [style, setStyle] = useState<VizStyle>(() => (localStorage.getItem("deckify-viz") as VizStyle) ?? "radial");
  useEffect(() => localStorage.setItem("deckify-viz", style), [style]);
  useEffect(() => {
    if (!open) return;
    const f = (e: KeyboardEvent) => e.key === "Escape" && useApp.setState({ fullscreen: false });
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, [open]);
  if (!open) return null;
  const song = p?.deck_songs[active] ?? null;
  const art = coverUrl(song?.coverArt, 800);
  const next = p && p.index != null ? p.queue[p.index + 1] : undefined;
  return (
    <div className="fs">
      {art && <div className="fs-bg" style={{ backgroundImage: `url(${art})` }} />}
      <div className="fs-shade" />
      <button className="icon-btn fs-close" title="Close (Esc)" onClick={() => useApp.setState({ fullscreen: false })}><IClose size={18} /></button>
      <div className="fs-styles seg">
        {(["radial", "bars", "mirror"] as VizStyle[]).map((s) => (
          <button key={s} className={style === s ? "on" : ""} onClick={() => setStyle(s)}>{s[0].toUpperCase() + s.slice(1)}</button>
        ))}
      </div>
      <div className={`fs-centre ${style}`}>
        <div className="fs-art-wrap">
          {style === "radial" && <Visualizer style="radial" className="fs-radial" bands={56} innerRadius={0.3} />}
          {art ? <img className="fs-art" src={art} alt="" /> : <div className="fs-art ph" />}
        </div>
        <div className="fs-meta">
          <div className="fs-title">{song?.title ?? "Nothing playing"}</div>
          <div className="fs-artist">{song?.artist}{song?.album ? <span className="dim"> · {song.album}</span> : null}</div>
        </div>
        <div className="fs-seek"><SeekBar deck={active} /></div>
        <div className="fs-controls">
          <button className="icon-btn" onClick={() => cmd.prev()}><IPrev size={20} /></button>
          <button className="play-btn big" onClick={() => cmd.togglePlay()}>{playing ? <IPause size={22} /> : <IPlay size={22} />}</button>
          <button className="icon-btn" onClick={() => cmd.next()}><INext size={20} /></button>
        </div>
        {next && <div className="fs-next dim">Up next: <b>{next.title}</b> · {next.artist}</div>}
      </div>
      {style !== "radial" && <Visualizer style={style} className="fs-bottom" bands={72} />}
    </div>
  );
}
