import { useEffect, useRef, useState } from "react";
import { cmd, Repeat } from "../lib/api";
import { useLayout } from "../lib/layout";
import { livePos, useApp, useEngine } from "../lib/store";
import { coverUrl, fmtTime } from "../lib/util";
import { Visualizer } from "./Visualizer";
import {
  IMix, IMute, INext, IPause, IPlay, IPrev, IQueue, IRepeat, IShuffle, ISliders, IVolume,
} from "./Icons";

export function PlayerBar() {
  const player = useApp((s) => s.player);
  const go = useApp((s) => s.go);
  const toggle = useLayout((s) => s.toggle);
  const queueOpen = useLayout((s) => s.panels.queue.open);
  const eqOpen = useLayout((s) => s.panels.eq.open);
  const active = player?.active ?? 0;
  const playing = useEngine((s) => s.snap?.decks[active].playing ?? false);
  const buffering = useEngine((s) => s.snap?.decks[active].buffering ?? false);
  const song = player?.deck_songs[active] ?? (player?.index != null ? player.queue[player.index] : null);
  const [xfOpen, setXfOpen] = useState(false);
  const ambient = useApp((s) => s.ambientViz);

  const cycleRepeat = () => {
    const order: Repeat[] = ["off", "all", "one"];
    const r = player?.repeat ?? "off";
    cmd.setRepeat(order[(order.indexOf(r) + 1) % 3]);
  };

  return (
    <div className="playerbar" data-drop="play">
      {ambient && <Visualizer style="mirror" className="pb-ambient" bands={64} opacity={0.13} />}
      <div className="pb-now">
        <button className="pb-art-btn" title="Full-screen player and visualiser (V)" onClick={() => useApp.setState({ fullscreen: true })}>
          {song?.coverArt ? <img className="pb-art" src={coverUrl(song.coverArt, 128)} alt="" /> : <div className="pb-art empty" />}
        </button>
        <div className="pb-meta">
          <div className="pb-title" title={song?.title}>{song?.title ?? "Nothing playing"}</div>
          <div className="pb-artist">
            {song?.artistId ? (
              <a onClick={() => go({ name: "artist", id: song.artistId! })}>{song.artist}</a>
            ) : (
              song?.artist
            )}
            {song?.album && song.albumId && (
              <>
                {" · "}
                <a onClick={() => go({ name: "album", id: song.albumId! })}>{song.album}</a>
              </>
            )}
          </div>
        </div>
      </div>

      <div className="pb-center">
        <div className="pb-controls">
          <button className={`icon-btn ${player?.shuffle ? "on" : ""}`} title="Shuffle" onClick={() => cmd.setShuffle(!player?.shuffle)}>
            <IShuffle size={15} />
          </button>
          <button className="icon-btn" title="Previous" onClick={() => cmd.prev()}>
            <IPrev size={16} />
          </button>
          <button className={`play-btn ${buffering ? "buffering" : ""}`} title="Play/Pause (Space)" onClick={() => cmd.togglePlay()}>
            {playing ? <IPause size={16} /> : <IPlay size={16} />}
          </button>
          <button className="icon-btn" title="Next" onClick={() => cmd.next()}>
            <INext size={16} />
          </button>
          <button className={`icon-btn ${player?.repeat !== "off" ? "on" : ""}`} title={`Repeat: ${player?.repeat}`} onClick={cycleRepeat}>
            <IRepeat size={15} />
            {player?.repeat === "one" && <span className="badge-1">1</span>}
          </button>
        </div>
        <SeekBar deck={active} />
      </div>

      <div className="pb-right">
        <div className="pop-anchor">
          <button className={`icon-btn ${player?.crossfade ? "on" : ""}`} title="Crossfade / automix" onClick={() => setXfOpen(!xfOpen)}>
            <IMix size={16} />
          </button>
          {xfOpen && <CrossfadePop onClose={() => setXfOpen(false)} />}
        </div>
        <button className={`icon-btn ${eqOpen ? "on" : ""}`} title="Equalizer" onClick={() => toggle("eq")}>
          <ISliders size={16} />
        </button>
        <button className={`icon-btn ${queueOpen ? "on" : ""}`} title="Queue" onClick={() => toggle("queue")}>
          <IQueue size={16} />
        </button>
        <Volume />
      </div>
    </div>
  );
}

export function SeekBar({ deck }: { deck: number }) {
  const duration = useEngine((s) => s.snap?.decks[deck].duration ?? 0);
  const decoded = useEngine((s) => s.snap?.decks[deck].decoded ?? 0);
  const [drag, setDrag] = useState<number | null>(null);
  const [pos, setPos] = useState(0);
  const bar = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let raf = 0;
    const loop = () => {
      setPos(livePos(deck));
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, [deck]);

  const frac = (clientX: number) => {
    const r = bar.current!.getBoundingClientRect();
    return Math.max(0, Math.min(1, (clientX - r.left) / r.width));
  };
  const onDown = (e: React.PointerEvent) => {
    if (!duration) return;
    (e.target as HTMLElement).setPointerCapture(e.pointerId);
    setDrag(frac(e.clientX));
  };
  const onMove = (e: React.PointerEvent) => drag != null && setDrag(frac(e.clientX));
  const onUp = () => {
    if (drag != null) cmd.seek(drag * duration);
    setDrag(null);
  };
  const shown = drag != null ? drag * duration : pos;
  const p = duration ? (shown / duration) * 100 : 0;
  const b = duration ? Math.min(100, (decoded / duration) * 100) : 0;
  return (
    <div className="seek">
      <span className="time">{fmtTime(shown)}</span>
      <div className="seek-bar" ref={bar} onPointerDown={onDown} onPointerMove={onMove} onPointerUp={onUp}>
        <div className="seek-track">
          <div className="seek-buffer" style={{ width: `${b}%` }} />
          <div className="seek-fill" style={{ width: `${p}%` }} />
        </div>
        <div className="seek-thumb" style={{ left: `${p}%` }} />
      </div>
      <span className="time">-{fmtTime(Math.max(0, duration - shown))}</span>
    </div>
  );
}

function Volume() {
  const vol = useApp((s) => s.player?.volume ?? 0.9);
  const [v, setV] = useState(vol);
  const [last, setLast] = useState(0.9);
  useEffect(() => setV(vol), [vol]);
  const set = (x: number) => {
    setV(x);
    cmd.setVolume(x);
  };
  return (
    <div className="volume" onWheel={(e) => set(Math.max(0, Math.min(1, v - Math.sign(e.deltaY) * 0.05)))}>
      <button className="icon-btn" title="Mute" onClick={() => (v > 0 ? (setLast(v), set(0)) : set(last || 0.8))}>
        {v === 0 ? <IMute size={16} /> : <IVolume size={16} />}
      </button>
      <input type="range" className="slider" min={0} max={1} step={0.01} value={v} onChange={(e) => set(+e.target.value)} style={{ ["--p" as string]: `${v * 100}%` }} />
    </div>
  );
}

function CrossfadePop({ onClose }: { onClose: () => void }) {
  const p = useApp((s) => s.player);
  const [secs, setSecs] = useState(p?.crossfade ?? 0);
  useEffect(() => setSecs(p?.crossfade ?? 0), [p?.crossfade]);
  if (!p) return null;
  return (
    <div className="popover xf-pop" onPointerLeave={onClose}>
      <div className="pop-title">Transitions</div>
      <label className="row">
        <span>{secs === 0 ? "Gapless" : `Crossfade ${secs}s`}</span>
        <input type="range" className="slider" min={0} max={16} step={1} value={secs}
          style={{ ["--p" as string]: `${(secs / 16) * 100}%` }}
          onChange={(e) => setSecs(+e.target.value)}
          onPointerUp={() => cmd.setCrossfade(secs, p.sync_mix)} />
      </label>
      <label className="row check">
        <input type="checkbox" checked={p.sync_mix} onChange={(e) => cmd.setCrossfade(secs, e.target.checked)} />
        <span>Beat-match crossfades (auto-DJ)</span>
      </label>
      <label className="row check" title="After a beat-matched mix, slowly bring the new track back to its own BPM">
        <input type="checkbox" checked={p.restore_tempo} onChange={(e) => cmd.setRestoreTempo(e.target.checked)} />
        <span>Return to original tempo after mixing</span>
      </label>
      <p className="hint">
        {secs === 0
          ? "Tracks play back to back with no gap, exactly as the album intends."
          : p.sync_mix
            ? "Tracks within ±8% BPM are tempo-matched and dropped in on the beat. Silence at the ends is trimmed."
            : "Plain crossfade. Silence at the ends is trimmed."}
      </p>
    </div>
  );
}
