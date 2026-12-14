import { useEffect, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { cmd, MixStyleName, Repeat } from "../lib/api";
import { useLayout } from "../lib/layout";
import { livePos, useApp, useEngine } from "../lib/store";
import { coverUrl, fmtTime } from "../lib/util";
import { Visualizer } from "./Visualizer";
import { Fader } from "./Fader";
import { GenreFocusChip } from "./GenreFocusChip";
import { KeyChip } from "./KeyChip";
import { CastButton, ShareButton } from "./Share";
import {
  IMix, IMute, INext, IPause, IPlay, IPrev, IQueue, IRepeat, IShuffle, ISliders, IVolume,
} from "./Icons";
import { AlbumLink, ArtistLink } from "./Links";
import { Stars } from "./Stars";

export function PlayerBar() {
  const dj = useApp((s) => s.player?.dj_mode ?? false);
  return dj ? <DjBar /> : <ListenBar />;
}

function ListenBar() {
  const player = useApp((s) => s.player);
  const toggle = useLayout((s) => s.toggle);
  const queueOpen = useLayout((s) => s.panels.queue.open);
  const eqOpen = useLayout((s) => s.panels.eq.open);
  const active = player?.active ?? 0;
  const playing = useEngine((s) => s.snap?.decks[active].playing ?? false);
  const buffering = useEngine((s) => s.snap?.decks[active].buffering ?? false);
  const song = player?.deck_songs[active] ?? (player?.index != null ? player.queue[player.index] : null);
  const tk = useEngine(useShallow((s) => {
    const x = s.snap?.decks[active];
    return x?.loaded ? { bpm: x.bpm ? x.bpm * x.rate : null, partial: x.analysis_partial, tonic: x.key?.tonic ?? null, minor: x.key?.minor ?? false } : null;
  }));
  const [xfOpen, setXfOpen] = useState(false);
  const ambient = useApp((s) => s.ambientViz);

  const cycleRepeat = () => {
    const order: Repeat[] = ["off", "all", "one"];
    const r = player?.repeat ?? "off";
    cmd.setRepeat(order[(order.indexOf(r) + 1) % 3]);
  };

  return (
    <div className="playerbar" data-drop="play">
      {ambient && <Visualizer style="mirror" className="pb-ambient" bands={64} opacity={0.13} fps={24} />}
      <div className="pb-now">
        <button className="pb-art-btn" title="Now playing: lyrics and visualiser (V)" onClick={(e) => useApp.getState().openNowPlaying(e.currentTarget.querySelector<HTMLElement>(".pb-art") ?? e.currentTarget)}>
          {song?.coverArt ? <img className="pb-art" src={coverUrl(song.coverArt, 128)} alt="" /> : <div className="pb-art empty" />}
        </button>
        <div className="pb-meta">
          <div className="pb-title-row">
            <div className="pb-title" title={song?.title}>{song?.title ?? "Nothing playing"}</div>
            {song && tk?.bpm != null && <span className={`pb-bpm ${tk.partial ? "provisional" : ""}`} title="BPM">{tk.bpm.toFixed(0)}</span>}
            {song && tk?.tonic != null && <KeyChip k={{ tonic: tk.tonic, minor: tk.minor }} />}
            {song && <Stars song={song} className="pb-stars" />}
          </div>
          <div className="pb-artist">
            <ArtistLink id={song?.artistId} name={song?.artist} />
            {song?.album && (
              <>
                {" · "}
                <AlbumLink id={song.albumId} name={song.album} />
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
          <button className={`icon-btn ${player?.mix_secs ? "on" : ""}`} title={player?.dj_mode ? "Crossfade / automix" : "Transitions (gapless)"} onClick={() => setXfOpen(!xfOpen)}>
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

  // 10 updates a second (a CSS transition smooths the bar); every frame cost a lot of CPU.
  useEffect(() => {
    const t = setInterval(() => setPos(livePos(deck)), 100);
    return () => clearInterval(t);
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
          <div className="seek-fill" style={{ transform: `scaleX(${p / 100})` }} />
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

function CrossfadePop({ onClose, down = false }: { onClose: () => void; down?: boolean }) {
  const p = useApp((s) => s.player);
  const [secs, setSecs] = useState(p?.crossfade ?? 0);
  useEffect(() => setSecs(p?.crossfade ?? 0), [p?.crossfade]);
  if (!p) return null;
  return (
    <div className={`popover xf-pop ${down ? "down" : ""}`} onPointerLeave={onClose}>
      <div className="pop-title">Transitions</div>
      {!p.dj_mode ? (
        <p className="hint">Listen mode is gapless: every song plays to its end and the next one starts straight after, exactly as the album intends. Crossfades and Auto DJ mixing are in DJ mode.</p>
      ) : (<>
      <label className="row">
        <span>{secs === 0 ? "Crossfade: auto" : `Crossfade ${secs}s`}</span>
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
      </>)}
      <label className="row check" title="When the queue runs out, Auto DJ adds songs like the one playing">
        <input type="checkbox" checked={p.radio} onChange={(e) => cmd.setRadio(e.target.checked)} />
        <span>Radio when the queue ends</span>
      </label>
      {p.dj_mode && <p className="hint">
        {p.sync_mix
            ? `${secs === 0 ? "Auto DJ picks each mix's length (about 16 s, whole bars) and its in and out points from the tracks. " : ""}The outgoing track eases to the next track's BPM, then it drops in on the beat (half/double time aware). Silence at the ends is trimmed.`
            : "Plain crossfade. Silence at the ends is trimmed."}
      </p>}
    </div>
  );
}

// ---------------- DJ mode: both decks + a tiny mixer ----------------

const DECK = ["A", "B"];
const setXf = (v: number) => cmd.setCrossfader(v);
const resetXf = () => cmd.setCrossfader(0);

/** DJ-mode player bar: deck A | crossfader, Mix and Auto DJ | deck B. */
function DjBar() {
  const toggle = useLayout((s) => s.toggle);
  const queueOpen = useLayout((s) => s.panels.queue.open);
  const auto = useApp((s) => s.player?.auto ?? false);
  const ambient = useApp((s) => s.ambientViz);
  return (
    <div className="playerbar djbar" data-drop="play">
      {ambient && <Visualizer style="mirror" className="pb-ambient" bands={64} opacity={0.1} fps={24} />}
      <MiniDeck deck={0} />
      <div className="djb-mid">
        <MiniMixer auto={auto} />
      </div>
      <MiniDeck deck={1} />
      <div className="pb-right djb-right">
        <PlayModes />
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

/** Shuffle, repeat, radio and the transitions popover, for DJ mode (Listen mode has its own
 *  in the transport). Radio says when repeat or shuffle is stopping it from adding songs. */
export function PlayModes({ up = true }: { up?: boolean }) {
  const m = useApp(useShallow((s) => (s.player ? { shuffle: s.player.shuffle, repeat: s.player.repeat, radio: s.player.radio, mix: s.player.mix_secs } : null)));
  const [xfOpen, setXfOpen] = useState(false);
  if (!m) return null;
  const order: Repeat[] = ["off", "all", "one"];
  const blocked = m.radio && (m.repeat !== "off" || m.shuffle);
  const radioTitle = !m.radio
    ? "Radio is off: the queue stops when it runs out. Click to keep it going with similar songs."
    : blocked
      ? `Radio is on but isn't adding songs while ${m.repeat !== "off" ? `repeat (${m.repeat})` : "shuffle"} is on. Turn that off, or click to switch radio off.`
      : "Radio: keeps about 50 songs queued with similar music. Click to switch off.";
  return (
    <div className={`play-modes ${up ? "" : "down"}`}>
      <button className={`icon-btn ${m.shuffle ? "on" : ""}`} title={`Shuffle ${m.shuffle ? "on" : "off"}`} onClick={() => cmd.setShuffle(!m.shuffle)}>
        <IShuffle size={15} />
      </button>
      <button className={`icon-btn ${m.repeat !== "off" ? "on" : ""}`} title={`Repeat: ${m.repeat} (click to change)`} onClick={() => cmd.setRepeat(order[(order.indexOf(m.repeat) + 1) % 3])}>
        <IRepeat size={15} />
        {m.repeat === "one" && <span className="badge-1">1</span>}
      </button>
      <button className={`text-btn radio-btn ${m.radio ? "on" : ""} ${blocked ? "blocked" : ""}`} title={radioTitle} onClick={() => cmd.setRadio(!m.radio)}>
        Radio{blocked ? " ⚠" : ""}
      </button>
      <div className="pop-anchor">
        <button className={`icon-btn ${xfOpen ? "on" : ""}`} title="Transitions: crossfade length, beat-matching, radio" onClick={() => setXfOpen(!xfOpen)}>
          <IMix size={16} />
        </button>
        {xfOpen && <CrossfadePop onClose={() => setXfOpen(false)} down={!up} />}
      </div>
    </div>
  );
}

function MiniDeck({ deck }: { deck: number }) {
  const song = useApp((s) => s.player?.deck_songs[deck] ?? null);
  const am = useApp((s) => (s.player?.auto ? s.player.automix : null));
  // Only the fields shown (the whole deck changes on every engine update).
  const d = useEngine(useShallow((s) => {
    const x = s.snap?.decks[deck];
    return x ? { playing: x.playing, buffering: x.buffering, loaded: x.loaded, duration: x.duration, decoded: x.decoded, bpm: x.bpm, rate: x.rate, tempo: x.tempo, analysis_partial: x.analysis_partial, synced: x.synced, tonic: x.key?.tonic ?? null, minor: x.key?.minor ?? false } : null;
  }));
  // The other deck's key, to show whether the two mix well.
  const other = useEngine(useShallow((s) => {
    const x = s.snap?.decks[1 - deck];
    return x?.loaded && x.key ? { tonic: x.key.tonic, minor: x.key.minor } : null;
  }));
  const [pos, setPos] = useState(0);
  const bar = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const t = setInterval(() => setPos(livePos(deck)), 100);
    return () => clearInterval(t);
  }, [deck]);
  if (!d) return <div />;
  const dur = d.duration || 0;
  const p = dur ? (pos / dur) * 100 : 0;
  const buf = dur ? Math.min(100, (d.decoded / dur) * 100) : 0;
  const seek = (e: React.MouseEvent) => {
    if (!dur) return;
    const r = bar.current!.getBoundingClientRect();
    cmd.deckSeek(deck, Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * dur, !e.shiftKey);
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
          {d.tonic != null && <KeyChip k={{ tonic: d.tonic, minor: d.minor }} against={other} />}
          <button className={`mdeck-sync ${d.synced ? "on" : ""}`} disabled={!d.bpm} title="Sync to the other deck"
            onClick={async () => { if (!(await cmd.deckSync(deck))) useApp.getState().toast("Can't sync: both decks need a BPM within range"); }}>SYNC</button>
        </div>
        <div className="mdeck-sub"><ArtistLink id={song?.artistId} name={song?.artist} /></div>
        <div className="mdeck-seek" ref={bar} onClick={seek}>
          <i className="buf" style={{ width: `${buf}%` }} />
          <i className="fill" style={{ transform: `scaleX(${p / 100})` }} />
          {am && dur > 0 && (am.to === deck
            ? <i className="am-in" style={{ left: `${(am.in_at / dur) * 100}%` }} title={`Auto DJ brings this in from ${fmtTime(am.in_at)}${am.reason ? ` (${am.reason})` : ""}`} />
            : am.out_at != null && <i className="am-out" style={{ left: `${(am.out_at / dur) * 100}%`, width: `${((am.secs * d.rate) / dur) * 100}%` }} title={`Auto DJ mixes out at ${fmtTime(am.out_at)}${am.reason ? ` (${am.reason})` : ""}`} />)}
          <span className="mdeck-time">-{fmtTime(Math.max(0, dur - pos))}</span>
        </div>
      </div>
    </div>
  );
}

const mixPrefs = () => ({
  bars: Number(localStorage.getItem("skylark-mix-bars") ?? 16),
  style: (localStorage.getItem("skylark-mix-style2") as MixStyleName) ?? "auto",
});

function MiniMixer({ auto }: { auto: boolean }) {
  const s = useEngine(useShallow((st) => (st.snap ? {
    playing0: st.snap.decks[0].playing, playing1: st.snap.decks[1].playing, loaded0: st.snap.decks[0].loaded, loaded1: st.snap.decks[1].loaded,
    crossfader: st.snap.crossfader, mixing: st.snap.mix_progress != null, progress: st.snap.mix_progress ? Math.round(st.snap.mix_progress.progress * 500) / 500 : 0,
  } : null)));
  // Length and style are set in the DJ view: re-read them when the pointer comes over the button.
  const [prefs, setPrefs] = useState(mixPrefs);
  if (!s) return null;
  const live = s.playing0 && !(s.playing1 && s.crossfader > 0) ? 0 : s.playing1 ? 1 : null;
  const to = live == null ? null : 1 - live;
  const ready = to != null && (to === 0 ? s.loaded0 : s.loaded1);
  const mixing = s.mixing ? { progress: s.progress } : null;
  const { bars } = prefs;
  return (
    <div className="mmixer">
      <div className="mm-x">
        <span className="deck-chip a">A</span>
        <Fader className="mm-fader" length="100%" min={-1} max={1} center value={s.crossfader}
          onChange={setXf} onReset={resetXf} title="Crossfader (double-click to centre)" />
        <span className="deck-chip b">B</span>
      </div>
      <div className="mm-row">
        {mixing ? (
          <>
            <div className="mix-progress mm-prog"><i style={{ transform: `scaleX(${mixing.progress})` }} /></div>
            <button className="text-btn" onClick={() => cmd.mixCancel()} title="Stop the mix where it is">Cancel</button>
          </>
        ) : (
          <button className="btn small accent" disabled={!ready}
            title={ready ? `Ease both decks to ${DECK[to!]}'s tempo and mix into it over ${bars} bars (set length and style in the DJ view)` : "Play one deck and load the other to mix"}
            onPointerEnter={() => setPrefs(mixPrefs())}
            onClick={async () => { const p = mixPrefs(); try { await cmd.mixTo(to!, p.bars, p.style); } catch (e) { useApp.getState().toast(String(e)); } }}>
            {to === 0 ? "◂ Mix A" : `Mix ${to != null ? DECK[to] : ""} ▸`}
          </button>
        )}
        <button className={`btn small ${auto ? "on-soft" : ""}`} onClick={() => cmd.setAuto(!auto)}
          title="Auto DJ: the queue mixes itself, and carries on with similar songs when it runs out (radio)">
          Auto {auto ? "on" : "off"}
        </button>
        <GenreFocusChip compact />
      </div>
    </div>
  );
}
