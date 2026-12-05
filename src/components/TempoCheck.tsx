import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { cmd, Song, TempoCheckSong } from "../lib/api";
import { themeVar } from "../lib/theme";
import { coverUrl } from "../lib/util";

const CLIP_SECS = 20;

interface Clip { start: number; buffer: AudioBuffer; peaks: Float32Array }

/** The tempos a song could really be, given the detected one: half and double, and the
 *  3:2 readings either side (the usual ways a detector goes wrong), from 60 to 200 BPM. */
export function candidates(bpm: number): { bpm: number; label: string }[] {
  const all = [
    { bpm: bpm / 2, label: "half" },
    { bpm: (bpm * 2) / 3, label: "×⅔" },
    { bpm, label: "Deckify's reading" },
    { bpm: (bpm * 3) / 2, label: "×1½" },
    { bpm: bpm * 2, label: "double" },
  ];
  return all.filter((c) => c.bpm >= 60 && c.bpm <= 200);
}

/** Peak level per waveform column. */
function peaksOf(buffer: AudioBuffer, cols: number): Float32Array {
  const out = new Float32Array(cols);
  const chans = Array.from({ length: buffer.numberOfChannels }, (_, c) => buffer.getChannelData(c));
  const per = buffer.length / cols;
  for (let i = 0; i < cols; i++) {
    let m = 0;
    const a = Math.floor(i * per), b = Math.min(buffer.length, Math.floor((i + 1) * per));
    for (const d of chans) for (let j = a; j < b; j += 4) m = Math.max(m, Math.abs(d[j]));
    out[i] = m;
  }
  const top = Math.max(...out, 1e-6);
  return out.map((v) => v / top);
}

/** Rate borderline songs by ear: a clip plays with a click at any of the likely tempos, and
 *  the user picks the one that matches the beat. Answers are applied to the songs and kept
 *  for tuning the detector. */
export function TempoCheckDialog({ onClose, songs: from }: { onClose: () => void; songs?: Song[] }) {
  const [songs, setSongs] = useState<TempoCheckSong[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [idx, setIdx] = useState(0);
  const [clip, setClip] = useState<Clip | null>(null);
  const [clipError, setClipError] = useState<string | null>(null);
  const [pick, setPick] = useState<number | null>(null);
  const [answered, setAnswered] = useState(0);
  const ctx = useRef<AudioContext | null>(null);
  const cache = useRef(new Map<string, Promise<Clip>>());
  const play = useRef<{ src: AudioBufferSourceNode; t0: number; timer: number; clicks: AudioScheduledSourceNode[]; next: number } | null>(null);
  const canvas = useRef<HTMLCanvasElement | null>(null);

  const audio = () => (ctx.current ??= new AudioContext());

  const fetchClip = (s: Song): Promise<Clip> => {
    let p = cache.current.get(s.id);
    if (!p) {
      const at = Math.max(0, (s.duration ?? 120) * 0.35);
      p = cmd.tempoClip(s, at, CLIP_SECS).then(async (bytes) => {
        const start = new DataView(bytes, 0, 8).getFloat64(0, true);
        const buffer = await audio().decodeAudioData(bytes.slice(8));
        return { start, buffer, peaks: peaksOf(buffer, 600) };
      });
      p.catch(() => cache.current.delete(s.id));
      cache.current.set(s.id, p);
    }
    return p;
  };

  useEffect(() => {
    cmd.tempoCheckSongs(40, from).then(
      (l) => (l.length ? setSongs(l) : setError(from
        ? "Nothing to check here: none of these songs has a tempo that could be read more than one way (or they're not analysed yet, or you've rated them)."
        : "No songs to check: none of your analysed songs sit in the range where the tempo is ambiguous, or you've rated them all.")),
      (e) => setError(String(e)),
    );
    return () => {
      stop();
      ctx.current?.close();
    };
  }, []);

  const cur = songs?.[idx];
  const options = cur ? candidates(cur.bpm) : [];

  useEffect(() => {
    if (!cur) return;
    stop();
    setClip(null);
    setClipError(null);
    setPick(null);
    taps.current = [];
    setTapped(null);
    let live = true;
    fetchClip(cur.song).then((c) => live && setClip(c), (e) => live && setClipError(String(e)));
    const next = songs?.[idx + 1];
    if (next) fetchClip(next.song).catch(() => {});
    return () => {
      live = false;
    };
  }, [cur]);

  useEffect(() => {
    if (clip) start(clip);
  }, [clip]);

  function stop() {
    const p = play.current;
    if (!p) return;
    window.clearInterval(p.timer);
    try { p.src.stop(); } catch { /* already stopped */ }
    p.clicks.forEach((c) => { try { c.stop(); } catch { /* done */ } });
    play.current = null;
  }

  function start(c: Clip) {
    stop();
    const a = audio();
    a.resume();
    const src = a.createBufferSource();
    src.buffer = c.buffer;
    src.loop = true;
    const g = a.createGain();
    g.gain.value = 0.8;
    src.connect(g).connect(a.destination);
    const t0 = a.currentTime + 0.05;
    src.start(t0);
    play.current = { src, t0, clicks: [], next: t0, timer: window.setInterval(schedule, 50) };
  }

  const pickRef = useRef<number | null>(null);
  pickRef.current = pick;
  const curRef = useRef(cur);
  curRef.current = cur;
  const clipRef = useRef(clip);
  clipRef.current = clip;

  /** Click times (seconds into the clip) for a tempo, on the detected grid's beat at `offset`. */
  function clickTimes(c: Clip, s: TempoCheckSong, bpm: number): number[] {
    const period = 60 / bpm;
    const len = c.buffer.duration;
    const out: number[] = [];
    let k = Math.ceil((c.start - s.offset) / period - 1e-6);
    for (;;) {
      const t = s.offset + k * period - c.start;
      if (t >= len) break;
      out.push(t);
      k++;
    }
    return out;
  }

  /** Queue the clicks of the previewed tempo for the next stretch of playback. */
  function schedule() {
    const p = play.current, c = clipRef.current, s = curRef.current, bpm = pickRef.current;
    if (!p || !c || !s) return;
    const a = audio();
    const horizon = a.currentTime + 0.25;
    if (!bpm) {
      p.next = horizon;
      return;
    }
    const times = clickTimes(c, s, bpm);
    const len = c.buffer.duration;
    const from = Math.max(p.next, a.currentTime);
    const loop0 = Math.floor((from - p.t0) / len);
    for (let loop = Math.max(0, loop0); loop <= loop0 + 1; loop++) {
      for (const t of times) {
        const at = p.t0 + loop * len + t;
        if (at < from || at >= horizon) continue;
        const o = a.createOscillator();
        const env = a.createGain();
        o.frequency.value = 1800;
        env.gain.setValueAtTime(0.0001, at);
        env.gain.exponentialRampToValueAtTime(0.6, at + 0.002);
        env.gain.exponentialRampToValueAtTime(0.0001, at + 0.04);
        o.connect(env).connect(a.destination);
        o.start(at);
        o.stop(at + 0.05);
        p.clicks.push(o);
        o.onended = () => { if (play.current) play.current.clicks = play.current.clicks.filter((x) => x !== o); };
      }
    }
    p.next = horizon;
  }

  const preview = (bpm: number | null) => {
    setPick(bpm);
    pickRef.current = bpm;
    const p = play.current;
    if (!p) return;
    p.clicks.forEach((c) => { try { c.stop(); } catch { /* done */ } });
    p.clicks = [];
    p.next = audio().currentTime;
  };

  // Tap along: the tempo of the taps (median gap of the last 8), which picks the nearest card.
  const taps = useRef<number[]>([]);
  const [tapped, setTapped] = useState<{ bpm: number; n: number } | null>(null);
  const [flash, setFlash] = useState(0);
  const tap = () => {
    const now = performance.now();
    const t = taps.current;
    if (t.length && now - t[t.length - 1] > 2000) t.length = 0;
    t.push(now);
    if (t.length > 9) t.shift();
    setFlash((f) => f + 1);
    if (t.length < 3) {
      if (t.length === 1) setTapped(null);
      return;
    }
    const gaps = t.slice(1).map((x, i) => x - t[i]).sort((a, b) => a - b);
    const bpm = 60000 / gaps[Math.floor(gaps.length / 2)];
    setTapped({ bpm, n: t.length });
    if (t.length >= 4) {
      const near = optRef.current.reduce((a, b) => (Math.abs(Math.log(b.bpm / bpm)) < Math.abs(Math.log(a.bpm / bpm)) ? b : a), optRef.current[0]);
      if (near && Math.abs(Math.log(near.bpm / bpm)) < 0.08 && pickRef.current !== near.bpm) preview(near.bpm);
    }
  };
  const tapRef = useRef(tap);
  tapRef.current = tap;

  const answer = (chosen: number | null) => {
    if (!cur) return;
    cmd.tempoVote(cur.song, cur.bpm, chosen);
    setAnswered((n) => n + 1);
    setIdx((i) => i + 1);
  };

  // Waveform, playhead and the previewed tempo's beats.
  useEffect(() => {
    let raf = 0;
    const draw = () => {
      raf = requestAnimationFrame(draw);
      const cv = canvas.current, c = clipRef.current, s = curRef.current;
      if (!cv) return;
      const dpr = window.devicePixelRatio || 1;
      const W = cv.clientWidth, H = cv.clientHeight;
      if (cv.width !== Math.round(W * dpr)) { cv.width = Math.round(W * dpr); cv.height = Math.round(H * dpr); }
      const g = cv.getContext("2d")!;
      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.clearRect(0, 0, W, H);
      if (!c || !s) return;
      const len = c.buffer.duration;
      g.fillStyle = themeVar("--text-dim") || "#888";
      g.globalAlpha = 0.55;
      const n = c.peaks.length;
      for (let i = 0; i < n; i++) {
        const h = Math.max(1, c.peaks[i] * (H / 2 - 2));
        g.fillRect((i / n) * W, H / 2 - h, Math.max(1, W / n - 0.5), 2 * h);
      }
      g.globalAlpha = 1;
      if (pickRef.current) {
        g.fillStyle = themeVar("--accent") || "#8b5cf6";
        for (const t of clickTimes(c, s, pickRef.current)) g.fillRect((t / len) * W - 1, 0, 2, H);
      }
      const p = play.current;
      if (p && ctx.current) {
        const pos = (((ctx.current.currentTime - p.t0) % len) + len) % len;
        g.fillStyle = themeVar("--text") || "#fff";
        g.fillRect((pos / len) * W - 1, 0, 2, H);
      }
    };
    draw();
    return () => cancelAnimationFrame(raf);
  }, []);

  const optRef = useRef(options);
  optRef.current = options;
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      // The dialog has the keyboard: keep the app's shortcuts (Space = play, DJ keys) out.
      if (!e.ctrlKey && !e.metaKey) e.stopImmediatePropagation();
      if (e.key === " " || e.key.toLowerCase() === "t") {
        e.preventDefault();
        if (!e.repeat) tapRef.current();
        return;
      }
      const n = Number(e.key);
      if (n >= 1 && n <= optRef.current.length) {
        const b = optRef.current[n - 1].bpm;
        preview(pickRef.current === b ? null : b);
      } else if (e.key === "Enter" && pickRef.current) {
        e.preventDefault();
        answer(pickRef.current);
      }
      else if (e.key === "Escape") onClose();
    };
    // Space would also press whichever button has focus (on key-up).
    const up = (e: KeyboardEvent) => {
      if (e.key === " ") e.preventDefault();
      if (!e.ctrlKey && !e.metaKey) e.stopImmediatePropagation();
    };
    window.addEventListener("keydown", key, true);
    window.addEventListener("keyup", up, true);
    return () => {
      window.removeEventListener("keydown", key, true);
      window.removeEventListener("keyup", up, true);
    };
  }, [cur]);

  const done = songs && idx >= songs.length;
  const art = cur?.song.coverArt ? coverUrl(cur.song.coverArt, 160) : undefined;
  const genre = (cur?.song as (Song & { genre?: string }) | undefined)?.genre;

  // On the page's top level: inside a track list it would sit under the list's rows.
  return createPortal(
    <div className="modal-scrim" onClick={onClose}>
      <div className="modal panel tempo-check" onClick={(e) => e.stopPropagation()}>
        <h2>Check tempos by ear</h2>
        {error && <div className="dim">{error}</div>}
        {!songs && !error && <div className="dim">Finding songs whose tempo could be read more than one way…</div>}
        {cur && (
          <>
            <div className="dim small">
              Song {idx + 1} of {songs!.length}. Try the clicks and pick the tempo that matches the beat you'd nod your head or count along to.
            </div>
            <div className="tempo-check-song">
              {art ? <img src={art} alt="" draggable={false} /> : <div className="tempo-check-art" />}
              <div>
                <div className="tempo-check-title">{cur.song.title}</div>
                <div className="dim">{cur.song.artist}</div>
                <div className="dim small">{[cur.song.album, genre].filter(Boolean).join(" · ")}</div>
              </div>
            </div>
            <canvas ref={canvas} className="tempo-check-wave" />
            {!clip && !clipError && <div className="dim small">Loading a clip…</div>}
            {clipError && <div className="metafix-error">Couldn't play this song: {clipError}</div>}
            <div className="tempo-check-tap">
              <button key={flash} className={`tempo-tap-pad ${flash ? "hit" : ""}`} disabled={!clip} onMouseDown={(e) => { e.preventDefault(); tap(); }} title="Tap along to the beat (or press Space / T)">
                TAP
              </button>
              <div>
                <div className="tempo-tap-bpm">{tapped ? `${tapped.bpm.toFixed(1)} BPM` : "– BPM"}</div>
                <div className="dim small">
                  {tapped
                    ? tapped.n < 4
                      ? "Keep tapping…"
                      : options.some((o) => Math.abs(Math.log(o.bpm / tapped.bpm)) < 0.08)
                        ? "From your taps: the nearest tempo is picked for you"
                        : "None of the tempos below is close: keep tapping, or use your tapped tempo"
                    : "Tap along with the beat you feel (click here or press Space) to see its tempo"}
                </div>
              </div>
            </div>
            <div className="tempo-check-options">
              {options.map((o, i) => (
                <button
                  key={o.label}
                  className={`tempo-opt ${pick === o.bpm ? "on" : ""}`}
                  disabled={!clip}
                  onClick={() => preview(pick === o.bpm ? null : o.bpm)}
                  title={`Click along at ${o.bpm.toFixed(1)} BPM (key ${i + 1})`}
                >
                  <span className="tempo-opt-bpm">{Math.round(o.bpm)}</span>
                  <span className="tempo-opt-label">{o.label}</span>
                </button>
              ))}
            </div>
            <div className="tempo-check-answers">
              <button className="btn accent" disabled={!pick} onClick={() => pick && answer(pick)} title="Enter">
                {pick ? `It's ${Math.round(pick)} BPM` : "Pick a tempo above"}
              </button>
              {tapped && tapped.n >= 4 && !options.some((o) => Math.abs(Math.log(o.bpm / tapped.bpm)) < 0.08) && (
                <button className="btn" onClick={() => answer(Math.round(tapped.bpm * 10) / 10)} title="None of the cards is close to your taps: use the tapped tempo">
                  Use my taps: {Math.round(tapped.bpm)} BPM
                </button>
              )}
              <button className="btn" onClick={() => answer(null)} title="None fits, or several feel right">Can't tell</button>
              <button className="btn" onClick={() => setIdx((i) => i + 1)} title="Leave this one out">Skip</button>
            </div>
            <div className="dim small">Your answer becomes this song's BPM, and the answers will be used to tune the detector.</div>
          </>
        )}
        {done && <div>{answered ? `Thanks: ${answered} answer${answered === 1 ? "" : "s"} saved and applied to those songs.` : "That's all of them."}</div>}
        <div className="tempo-check-foot">
          <button className="btn" onClick={onClose}>{done ? "Close" : "Stop here"}</button>
        </div>
      </div>
    </div>,
    document.body,
  );
}
