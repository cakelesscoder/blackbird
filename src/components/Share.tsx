import { useEffect, useRef, useState } from "react";
import { CastDevice, cmd, MaStatus, SharePerms, ShareStatus } from "../lib/api";
import { useApp } from "../lib/store";
import { ICast, IClose, IRefresh, IShare } from "./Icons";

function useOutside(ref: React.RefObject<HTMLElement | null>, onOut: () => void) {
  useEffect(() => {
    const f = (e: PointerEvent) => ref.current && !ref.current.contains(e.target as Node) && onOut();
    window.addEventListener("pointerdown", f, true);
    return () => window.removeEventListener("pointerdown", f, true);
  }, [ref, onOut]);
}

// ---------------- share ----------------

export function ShareButton({ size = 16 }: { size?: number }) {
  const [on, setOn] = useState(false);
  const open = useApp((s) => s.shareOpen);
  useEffect(() => {
    cmd.shareStatus().then((s) => setOn(s.on)).catch(() => {});
  }, [open]);
  return (
    <button className={`icon-btn ${on ? "on" : ""}`} title={on ? "Sharing on the network" : "Share: let people on your Wi-Fi see and add to the queue"} onClick={() => useApp.setState({ shareOpen: true })}>
      <IShare size={size} />
    </button>
  );
}

export function ShareDialog() {
  const open = useApp((s) => s.shareOpen);
  const [st, setSt] = useState<ShareStatus | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!open) return;
    let live = true;
    const poll = () => cmd.shareStatus().then((s) => live && setSt(s)).catch(() => {});
    poll();
    const t = setInterval(poll, 2000);
    return () => { live = false; clearInterval(t); };
  }, [open]);
  if (!open) return null;
  const close = () => useApp.setState({ shareOpen: false });
  const start = () => cmd.shareStart().then((s) => { setSt(s); setErr(null); }).catch((e) => setErr(String(e)));
  const stop = () => cmd.shareStop().then(() => cmd.shareStatus().then(setSt));
  const perm = (k: keyof SharePerms, v: boolean) => {
    if (!st) return;
    const perms = { ...st.perms, [k]: v };
    setSt({ ...st, perms });
    cmd.shareSetPerms(perms);
  };
  const copy = () => {
    if (!st?.url) return;
    navigator.clipboard.writeText(st.url).then(() => { setCopied(true); setTimeout(() => setCopied(false), 1500); });
  };
  return (
    <div className="modal-scrim" onClick={close}>
      <div className="modal panel share-modal" onClick={(e) => e.stopPropagation()}>
        <div className="share-hd">
          <h2>Share the party</h2>
          <button className="icon-btn" onClick={close} title="Close"><IClose size={16} /></button>
        </div>
        {!st?.on ? (
          <>
            <p className="hint">
              Starts a small web page on this computer. Anyone on the same Wi-Fi can scan a QR code to see what's playing,
              open it in Spotify, edit the queue and add songs, and even do some simple mixing from their phone. Nothing is sent outside your network.
            </p>
            {err && <p className="hint err">{err}</p>}
            <button className="btn accent" onClick={start}>Start sharing</button>
          </>
        ) : (
          <div className="share-body">
            <div className="share-qr" dangerouslySetInnerHTML={{ __html: st.qr_svg ?? "" }} />
            <div className="share-side">
              <p className="hint">Scan with a phone camera on the same Wi-Fi, or open:</p>
              <div className="share-url">
                <code>{st.url}</code>
                <button className="btn small" onClick={copy}>{copied ? "Copied" : "Copy"}</button>
              </div>
              {st.firewall && !st.clients.length && <FirewallHint fw={st.firewall} subnet={st.subnet} />}
              <div className="pop-title">Guests can</div>
              <label className="row check"><input type="checkbox" checked={st.perms.queue} onChange={(e) => perm("queue", e.target.checked)} /><span>Edit the queue and add songs</span></label>
              <label className="row check"><input type="checkbox" checked={st.perms.playback} onChange={(e) => perm("playback", e.target.checked)} /><span>Play, pause, skip and seek</span></label>
              <label className="row check"><input type="checkbox" checked={st.perms.mix} onChange={(e) => perm("mix", e.target.checked)} /><span>Mix (crossfader, decks, Auto DJ)</span></label>
              <div className="pop-title">Connected</div>
              <div className="share-clients">
                {st.clients.length ? st.clients.map((c) => <span key={c} className="chip">{c}</span>) : <span className="hint">Nobody yet</span>}
                {st.listeners > 0 && <span className="chip">🎧 {st.listeners} listening</span>}
              </div>
              <button className="btn" onClick={stop}>Stop sharing</button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

// ---------------- cast ----------------

export function CastButton({ size = 16, up = true }: { size?: number; up?: boolean }) {
  const [open, setOpen] = useState(false);
  const cast = useApp((s) => s.cast);
  const on = cast?.state === "playing" || cast?.state === "connecting";
  const ref = useRef<HTMLDivElement>(null);
  useOutside(ref, () => setOpen(false));
  useEffect(() => {
    cmd.castStatus().then((c) => useApp.setState({ cast: c })).catch(() => {});
  }, []);
  return (
    <div className="pop-anchor" ref={ref}>
      <button className={`icon-btn ${on ? "on" : ""} ${cast?.state === "connecting" ? "pulsing" : ""}`} title={on ? `Casting to ${cast?.device?.name}` : "Cast to a speaker"} onClick={() => setOpen(!open)}>
        <ICast size={size} />
      </button>
      {open && <CastPop up={up} />}
    </div>
  );
}

function CastPop({ up }: { up: boolean }) {
  const cast = useApp((s) => s.cast);
  const wantVideo = useApp((s) => s.player?.cast_video ?? true);
  const smooth = useApp((s) => s.player?.cast_smooth ?? false);
  const [devices, setDevices] = useState<CastDevice[] | null>(null);
  const [searching, setSearching] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [mute, setMute] = useState(() => localStorage.getItem("deckify-cast-mute") !== "off");
  const [vol, setVol] = useState(cast?.volume ?? 0.5);
  useEffect(() => setVol(cast?.volume ?? 0.5), [cast?.volume]);
  const search = () => {
    setSearching(true);
    setErr(null);
    cmd.castDiscover().then(setDevices).catch((e) => setErr(String(e))).finally(() => setSearching(false));
  };
  useEffect(search, []);
  const active = cast && (cast.state === "playing" || cast.state === "connecting") ? cast : null;
  const viaMa = !!active?.device?.id.startsWith("ma:");
  return (
    <div className={`popover cast-pop ${up ? "" : "down"}`}>
      <div className="row">
        <span className="pop-title">Cast to a speaker</span>
        <button className="icon-btn" title="Search again" onClick={search} disabled={searching}><IRefresh size={14} className={searching ? "spin" : ""} /></button>
      </div>
      {active && (
        <div className="cast-now">
          <div>
            <b>{active.device?.name}</b>
            <div className="hint">
              {active.state === "connecting" ? (viaMa ? "Starting on Music Assistant…" : wantVideo && active.device?.video ? "Starting video…" : "Connecting…") : viaMa ? "Playing the live mix through Music Assistant" : active.video ? "Playing video and sound · TVs run a few seconds behind" : active.lag != null ? <>Playing <b className={(active.drift ?? 0) > 4 ? "lag-bad" : (active.drift ?? 0) > 2 ? "lag-mid" : "lag-ok"} title={active.drift != null && active.drift > 0.5 ? `It started ${(active.lag - active.drift).toFixed(1)} s behind (its own buffer) and has slipped another ${active.drift.toFixed(1)} s` : "The speaker's own buffer"}>{active.lag.toFixed(1)} s</b> behind</> : "Playing the live mix · measuring delay…"}
            </div>
          </div>
          <div className="cast-now-acts">
            {active.state === "playing" && <button className="btn small" title="Restart the stream on the speaker so it jumps back to live (a short gap)" onClick={() => cmd.castResync()}>Resync</button>}
            <button className="btn small" onClick={() => cmd.castStop()}>Stop</button>
          </div>
        </div>
      )}
      {active && (
        <label className="row"><span>Speaker volume</span>
          <input type="range" className="slider" min={0} max={1} step={0.01} value={vol} style={{ ["--p" as string]: `${vol * 100}%` }}
            onChange={(e) => { setVol(+e.target.value); cmd.castVolume(+e.target.value); }} />
        </label>
      )}
      <div className="cast-list">
        {devices?.filter((d) => d.id !== active?.device?.id).map((d) => (
          <button key={d.id} className="cast-dev" onClick={() => cmd.castStart(d.id, mute).catch((e) => setErr(String(e)))}>
            <ICast size={14} /><span><b>{d.name}</b>{d.model && <span className="hint"> · {d.model}</span>}{d.video && <span className="hint"> · TV</span>}</span>
          </button>
        ))}
        {searching && !devices?.length && <div className="hint">Looking for Chromecasts and Cast speakers…</div>}
        {!searching && devices?.length === 0 && <div className="hint">No Cast devices found. They need to be on the same network as this computer.</div>}
      </div>
      <MaSignIn />
      {err && <div className="hint err">{err}</div>}
      <label className="row check">
        <input type="checkbox" checked={mute} onChange={(e) => { setMute(e.target.checked); localStorage.setItem("deckify-cast-mute", e.target.checked ? "on" : "off"); cmd.castMuteLocal(e.target.checked); }} />
        <span>Mute this computer while casting</span>
      </label>
      <div className="row">
        <span title="Low latency: uncompressed sound (about 1.5 Mbit/s), around 2 s behind live. Smooth: MP3, a fifth of the data with a cushion of several seconds for shaky Wi-Fi, but most Cast devices then run about 10 s behind; it never restarts on its own.">Playback</span>
        <div className="seg mini">
          <button className={!smooth ? "on" : ""} onClick={() => cmd.setCastSmooth(false)}>Low latency</button>
          <button className={smooth ? "on" : ""} onClick={() => cmd.setCastSmooth(true)}>Smooth</button>
        </div>
      </div>
      <div className="row">
        <span title="TVs and Chromecasts can show a now-playing screen (cover, song, up next and a visualiser) with the sound. Needs ffmpeg installed; a few seconds more delay than sound only. Speakers always get sound only.">On TVs</span>
        <div className="seg mini">
          <button className={wantVideo ? "on" : ""} onClick={() => cmd.setCastVideo(true)}>Video</button>
          <button className={!wantVideo ? "on" : ""} onClick={() => cmd.setCastVideo(false)}>Sound only</button>
        </div>
      </div>
      {active?.note && <p className="hint">{active.video ? "" : "Sound only: "}{active.note}</p>}
      <p className="hint">Sends the whole live mix (transitions, EQ and effects). Speakers wait until they've taken in a set amount of data before they play, so Low latency sends uncompressed sound, which fills that in about 2 s; Smooth sends MP3, which takes about 10 s. TVs (Google TV) hold about 6 s of sound whatever you send, so they run about 6 s behind (video too). Manual moves are heard that much later; Mix and Auto DJ transitions are timed to the beat, so they land right regardless. If the speaker stalls and falls well behind in Low latency mode, Deckify jumps it back to live (a short gap), but never around a transition; Resync does the same on demand.</p>
      {cast?.state === "error" && cast.error && <p className="hint err">Last attempt: {cast.error}</p>}
    </div>
  );
}

/** Music Assistant's speakers are in the list once it's set up (Settings → Integrations). */
function MaSignIn() {
  const [st, setSt] = useState<MaStatus | null>(null);
  useEffect(() => { cmd.maStatus().then(setSt).catch(() => {}); }, []);
  if (!st || (st.connected && !st.error)) return null;
  const open = () => useApp.getState().go({ name: "integration", id: "music-assistant" });
  return st.connected
    ? <div className="hint err">Music Assistant: {st.error} <button className="text-btn" onClick={open}>Fix</button></div>
    : <button className="cast-dev" onClick={open}><ICast size={14} /><span><b>Music Assistant</b><span className="hint"> · set up in Settings → Integrations</span></span></button>;
}

/** Linux desktops often run a firewall that silently drops phones' connections. */
function FirewallHint({ fw, subnet }: { fw: string; subnet: string | null }) {
  const net = subnet ?? "192.168.0.0/24";
  const command = fw === "ufw"
    ? `sudo ufw allow from ${net} to any port 7311:7313 proto tcp && sudo ufw allow from ${net} to any port 5353 proto udp`
    : `sudo firewall-cmd --permanent --add-port=7311-7313/tcp --add-service=mdns && sudo firewall-cmd --reload`;
  const [copied, setCopied] = useState(false);
  return (
    <div className="fw-hint">
      <b>Phone shows a blank page or can't connect?</b>
      <span className="hint">This computer's firewall ({fw}) is on and probably blocks it. Allow your local network once (this also lets Cast speakers be found):</span>
      <div className="share-url">
        <code title={command}>{command}</code>
        <button className="btn small" onClick={() => navigator.clipboard.writeText(command).then(() => { setCopied(true); setTimeout(() => setCopied(false), 1500); })}>{copied ? "Copied" : "Copy"}</button>
      </div>
    </div>
  );
}
