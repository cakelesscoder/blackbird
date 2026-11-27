import { useEffect, useRef, useState } from "react";
import { cmd, Repeat } from "../lib/api";
import { useLayout } from "../lib/layout";
import { livePos, useApp, useEngine } from "../lib/store";
import { coverUrl, fmtTime } from "../lib/util";
import { Visualizer } from "./Visualizer";
import { Fader } from "./Fader";
import { CastButton, ShareButton } from "./Share";
import {
  IMix, IMute, INext, IPause, IPlay, IPrev, IQueue, IRepeat, IShuffle, ISliders, IVolume,
} from "./Icons";

export function PlayerBar() {
  const dj = useApp((s) => s.player?.dj_mode ?? false);
  return dj ? <DjBar /> : <ListenBar />;
}

function ListenBar() {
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
        <button className="pb-art-btn" title="Now playing: lyrics and visualiser (V)" onClick={(e) => useApp.getState().openNowPlaying(e.currentTarget.querySelector<HTMLElement>(".pb-art") ?? e.currentTarget)}>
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
        <CastButton />
        <ShareButton />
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
      <label className="row check" title="When the queue runs out, Auto DJ adds songs like the one playing">
        <input type="checkbox" checked={p.radio} onChange={(e) => cmd.setRadio(e.target.checked)} />
        <span>Radio when the queue ends</span>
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

// ---------------- DJ mode: both decks + a tiny mixer ----------------

const DECK = ["A", "B"];

/** DJ-mode player bar: deck A | crossfader, Mix and Auto DJ | deck B. */
function DjBar() {
  const toggle = useLayout((s) => s.toggle);
  const queueOpen = useLayout((s) => s.panels.queue.open);
  const auto = useApp((s) => s.player?.auto ?? false);
  const ambient = useApp((s) => s.ambientViz);
  return (
    <div className="playerbar djbar" data-drop="play">
      {ambient && <Visualizer style="mirror" className="pb-ambient" bands={64} opacity={0.1} />}
      <MiniDeck deck={0} />
      <div className="djb-mid">
        <MiniMixer auto={auto} />
      </div>
      <MiniDeck deck={1} />
      <div className="pb-right djb-right">
        <button className={`icon-btn ${queueOpen ? "on" : ""}`} title="Queue" onClick={() => toggle("queue")}>
          <IQueue size={16} />
        </button>
        <CastButton />
        <ShareButton />
        <Volume />
      </div>
    </div>
  );
}

function MiniDeck({ deck }: { deck: number }) {
  const song = useApp((s) => s.player?.deck_songs[deck] ?? null);
  const am = useApp((s) => (s.player?.auto ? s.player.automix : null));
  const d = useEngine((s) => s.snap?.decks[deck]);
  const [pos, setPos] = useState(0);
  const bar = useRef<HTMLDivElement>(null);
  useEffect(() => {
    let raf = 0;
    const loop = () => { setPos(livePos(deck)); raf = requestAnimationFrame(loop); };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, [deck]);
  if (!d) return <div />;
  const dur = d.duration || 0;
  const p = dur ? (pos / dur) * 100 : 0;
  const buf = dur ? Math.min(100, (d.decoded / dur) * 100) : 0;
  const seek = (e: React.MouseEvent) => {
    if (!dur) return;
    const r = bar.current!.getBoundingClientRect();
    cmd.deckSeek(deck, Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * dur);
  };
  const live = d.bpm ? d.bpm * d.rate : null;
  return (
    <div className={`mdeck mdeck-${deck} ${d.playing ? "playing" : ""}`} data-drop={`deck-${deck}`}>
      <button className={`mdeck-play ${d.buffering ? "buffering" : ""}`} disabled={!d.loaded} onClick={() => cmd.deckToggle(deck)} title={`Play/pause deck ${DECK[deck]}`}>
        {d.playing ? <IPause size={14} /> : <IPlay size={14} />}
      </button>
      {song?.coverArt ? (
        <img className="mdeck-art clickable" src={coverUrl(song.coverArt, 96)} alt="" title="Now playing: lyrics and visualiser"
          onClick={(e) => useApp.getState().openNowPlaying(e.currentTarget)} />
      ) : <div className="mdeck-art empty">{DECK[deck]}</div>}
      <div className="mdeck-body">
        <div className="mdeck-top">
          <span className="mdeck-title" title={song?.title}>{song?.title ?? `Deck ${DECK[deck]} - drop a track`}</span>
          {live != null && <span className={`mdeck-bpm ${d.analysis_partial ? "provisional" : ""}`} title={d.tempo !== 1 ? `${(d.tempo * 100 - 100).toFixed(1)} % tempo` : "BPM"}>{live.toFixed(1)}</span>}
          <button className={`mdeck-sync ${d.synced ? "on" : ""}`} disabled={!d.bpm} title="Sync to the other deck"
            onClick={async () => { if (!(await cmd.deckSync(deck))) useApp.getState().toast("Can't sync: both decks need a BPM within range"); }}>SYNC</button>
        </div>
        <div className="mdeck-sub">{song?.artist ?? ""}</div>
        <div className="mdeck-seek" ref={bar} onClick={seek}>
          <i className="buf" style={{ width: `${buf}%` }} />
          <i className="fill" style={{ width: `${p}%` }} />
          {am && dur > 0 && (am.to === deck
            ? <i className="am-in" style={{ left: `${(am.in_at / dur) * 100}%` }} title={`Auto DJ brings this in from ${fmtTime(am.in_at)}${am.reason ? ` (${am.reason})` : ""}`} />
            : am.out_at != null && <i className="am-out" style={{ left: `${(am.out_at / dur) * 100}%`, width: `${((am.secs * d.rate) / dur) * 100}%` }} title={`Auto DJ mixes out at ${fmtTime(am.out_at)}${am.reason ? ` (${am.reason})` : ""}`} />)}
          <span className="mdeck-time">-{fmtTime(Math.max(0, dur - pos))}</span>
        </div>
      </div>
    </div>
  );
}

function MiniMixer({ auto }: { auto: boolean }) {
  const s = useEngine((st) => st.snap);
  if (!s) return null;
  const [a, b] = s.decks;
  const live = a.playing && !(b.playing && s.crossfader > 0) ? 0 : b.playing ? 1 : null;
  const to = live == null ? null : 1 - live;
  const ready = to != null && s.decks[to].loaded;
  const mixing = s.mix_progress;
  const bars = Number(localStorage.getItem("deckify-mix-bars") ?? 16);
  const style = (localStorage.getItem("deckify-mix-style") as "fade" | "bass" | "filter") ?? "bass";
  return (
    <div className="mmixer">
      <div className="mm-x">
        <span className="deck-chip a">A</span>
        <Fader className="mm-fader" length="100%" min={-1} max={1} center value={s.crossfader}
          onChange={(v) => cmd.setCrossfader(v)} onReset={() => cmd.setCrossfader(0)} title="Crossfader (double-click to centre)" />
        <span className="deck-chip b">B</span>
      </div>
      <div className="mm-row">
        {mixing ? (
          <>
            <div className="mix-progress mm-prog"><i style={{ width: `${mixing.progress * 100}%` }} /></div>
            <button className="text-btn" onClick={() => cmd.mixCancel()} title="Stop the mix where it is">Cancel</button>
          </>
        ) : (
          <button className="btn small accent" disabled={!ready}
            title={ready ? `Beat-match deck ${DECK[to!]} and mix into it over ${bars} bars (set length and style in the DJ view)` : "Play one deck and load the other to mix"}
            onClick={async () => { try { await cmd.mixTo(to!, bars, style); } catch (e) { useApp.getState().toast(String(e)); } }}>
            {to === 0 ? "◂ Mix A" : `Mix ${to != null ? DECK[to] : ""} ▸`}
          </button>
        )}
        <button className={`btn small ${auto ? "on-soft" : ""}`} onClick={() => cmd.setAuto(!auto)}
          title="Auto DJ: the queue mixes itself, and carries on with similar songs when it runs out (radio)">
          Auto {auto ? "on" : "off"}
        </button>
      </div>
    </div>
  );
}
