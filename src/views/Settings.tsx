import type React from "react";
import { useEffect, useState } from "react";
import { cmd, MetaUndo, StemsMachine, UpdateStatus } from "../lib/api";
import { confirmBox } from "../lib/playlists";
import { PANEL_TITLES, PanelId, useLayout } from "../lib/layout";
import { useApp } from "../lib/store";
import { setDjLayout } from "./Dj";
import { isMac, palette, PRESETS, useTheme } from "../lib/theme";
import { invoke } from "@tauri-apps/api/core";
import { LocalFolders } from "./Local";
import { TempoCheckDialog } from "../components/TempoCheck";
import { resetNavOrder } from "../components/Sidebar";
import { MidiSettings } from "./Midi";
import { IntegrationsCard } from "./Integrations";
import { DL_QUALITIES, STREAM_QUALITIES } from "./Downloads";

export function Settings() {
  const t = useTheme();
  const layout = useLayout();
  const player = useApp((s) => s.player);
  const djLayout = useApp((s) => s.djLayout);
  const session = useApp((s) => s.session);
  const ambientViz = useApp((s) => s.ambientViz);
  const [machine, setMachine] = useState<StemsMachine | null>(null);
  const [tempoCheck, setTempoCheck] = useState(false);
  const [outdated, setOutdated] = useState(0);
  useEffect(() => { cmd.analysisOutdated().then(setOutdated).catch(() => {}); }, []);
  useEffect(() => {
    cmd.stemsMachine().then(setMachine).catch(() => {});
  }, [player?.stems_parallel, player?.use_gpu]);
  const p = palette(t);

  const slider = (label: string, value: number, min: number, max: number, step: number, on: (v: number) => void, fmt = (v: number) => String(v)) => (
    <label className="set-row">
      <span>{label}</span>
      <input type="range" className="slider" min={min} max={max} step={step} value={value}
        style={{ ["--p" as string]: `${((value - min) / (max - min)) * 100}%` }}
        onChange={(e) => on(+e.target.value)} />
      <span className="dim small val">{fmt(value)}</span>
    </label>
  );

  return (
    <div className="page settings">
      <div className="page-head"><h1>Settings</h1></div>

      <section className="set-card">
        <h2>Appearance</h2>
        <div className="set-row">
          <span>Colours from</span>
          <div className="seg">
            <button className={t.source === "preset" ? "on" : ""} onClick={() => t.set({ source: "preset" })}>Theme</button>
            {!navigator.userAgent.includes("Windows") && <button className={t.source === "pywal" ? "on" : ""} onClick={() => t.set({ source: "pywal" })}>Pywal</button>}
          </div>
        </div>

        {t.source === "preset" ? (
          <div className="swatches">
            {Object.entries(PRESETS).map(([name, pal]) => (
              <button key={name} className={`swatch ${t.preset === name ? "on" : ""}`} onClick={() => t.set({ preset: name })}
                style={{ background: pal.bg, color: pal.text, borderColor: t.preset === name ? pal.accent : undefined }}>
                <span className="sw-panel" style={{ background: pal.panel }}>
                  <i style={{ background: pal.accent }} /><i style={{ background: pal.accent2 }} />
                </span>
                {name}
              </button>
            ))}
          </div>
        ) : (
          <div className="pywal">
            {t.walError && <div className="error small">{t.walError}</div>}
            {t.wal && (
              <>
                <div className="dim small">Following ~/.cache/wal/colors.json. Re-run <code>wal</code> and the app updates live.</div>
                <div className="set-row">
                  <span>Accent</span>
                  <WalPicker value={t.walAccent} onPick={(i) => t.set({ walAccent: i, accent: null })} colors={t.wal.colors} />
                </div>
                <div className="set-row">
                  <span>Deck B accent</span>
                  <div className="row">
                    <button className={`btn small ${t.walAccent2 < 0 ? "accent" : ""}`} onClick={() => t.set({ walAccent2: -1, accent2: null })} title="Pick the palette colour most different from the main accent">Auto</button>
                    <WalPicker value={t.walAccent2} onPick={(i) => t.set({ walAccent2: i, accent2: null })} colors={t.wal.colors} />
                  </div>
                </div>
                <label className="set-row check">
                  <input type="checkbox" checked={t.wallpaper} onChange={(e) => t.set({ wallpaper: e.target.checked })} />
                  <span>Show wallpaper behind panels</span>
                </label>
                {t.wallpaper && !t.seeThrough && (
                  <>
                    {slider("Wallpaper blur", t.wallBlur, 0, 60, 1, (v) => t.set({ wallBlur: v }), (v) => `${v}px`)}
                    {slider("Wallpaper dim", t.wallDim, 0, 0.9, 0.05, (v) => t.set({ wallDim: v }), (v) => `${Math.round(v * 100)}%`)}
                    {slider("Panel opacity", t.panelAlpha, 0.4, 1, 0.02, (v) => t.set({ panelAlpha: v }), (v) => `${Math.round(v * 100)}%`)}
                  </>
                )}
              </>
            )}
          </div>
        )}

        <div className="set-row">
          <span>Accent colours</span>
          <input type="color" value={p.accent} onChange={(e) => t.set({ accent: e.target.value })} title="Main accent / deck A" />
          <input type="color" value={p.accent2} onChange={(e) => t.set({ accent2: e.target.value })} title="Second accent / deck B" />
          {(t.accent || t.accent2) && <button className="text-btn" onClick={() => t.set({ accent: null, accent2: null })}>Use theme accents</button>}
        </div>
        {!isMac && <Transparency slider={slider} />}
        <label className="set-row check">
          <input type="checkbox" checked={ambientViz} onChange={(e) => { localStorage.setItem("skylark-ambient", e.target.checked ? "on" : "off"); useApp.setState({ ambientViz: e.target.checked }); }} />
          <span>Ambient visualiser behind the player bar</span>
        </label>
        {slider("Panel gaps", t.gap, 0, 20, 1, (v) => t.set({ gap: v }), (v) => `${v}px`)}
        {slider("Corner radius", t.radius, 0, 24, 1, (v) => t.set({ radius: v }), (v) => `${v}px`)}
        {slider("Text size", t.fontScale, 0.85, 1.25, 0.05, (v) => t.set({ fontScale: v }), (v) => `${Math.round(v * 100)}%`)}
        <div className="set-row"><span /><button className="text-btn" onClick={() => t.reset()}>Reset appearance</button></div>
      </section>

      <section className="set-card">
        <h2>Layout</h2>
        <p className="dim small">Drag a panel by its ⠿ handle (top-right, on hover). Drop it on a window edge to dock it there, next to another panel to stack with it, or anywhere else to float it.</p>
        <div className="panel-toggles">
          {(Object.keys(PANEL_TITLES) as PanelId[]).map((id) => (
            <label key={id} className="check">
              <input type="checkbox" checked={layout.panels[id].open} disabled={id === "player"} onChange={(e) => layout.setOpen(id, e.target.checked)} />
              {PANEL_TITLES[id]} <span className="dim small">({layout.panels[id].place})</span>
            </label>
          ))}
        </div>
        <div className="set-row">
          <span>Sidebar</span>
          <div className="seg">
            {([["auto", "Auto"], ["rail", "Icons only"], ["full", "Full"]] as const).map(([k, l]) => (
              <button key={k} className={layout.navMode === k ? "on" : ""} onClick={() => layout.setNavMode(k)}>{l}</button>
            ))}
          </div>
          <span className="dim small">Auto shows icons when the window is narrow</span>
        </div>
        <label className="set-row check">
          <input type="checkbox" checked={layout.locked} onChange={(e) => layout.setLocked(e.target.checked)} />
          <span>Lock layout (hide panel handles)</span>
        </label>
        <div className="set-row"><span /><button className="text-btn" onClick={() => { layout.reset(); resetNavOrder(); }} title="Panels, and the order of the pages in the sidebar">Reset layout</button></div>
      </section>

      {player && (
        <section className="set-card">
          <h2>Playback</h2>
          <label className="set-row check">
            <input type="checkbox" checked={player.dj_mode} onChange={(e) => cmd.setDjMode(e.target.checked)} />
            <span>DJ mode <span className="dim small">(analyses each track for BPM, beat grid and waveform; off = lean listening)</span></span>
          </label>
          {!navigator.userAgent.includes("Windows") && (
            <label className="set-row check">
              <input type="checkbox" checked={player.hires_out ?? false} onChange={(e) => cmd.setHiresOut(e.target.checked)} />
              <span>Hi-res output <span className="dim small">(sends each song at its own sample rate, 96 or 192 kHz included, so a DAC shows hi-res. Not in DJ mode, which mixes at one rate. There's a short gap when the rate changes between songs)</span></span>
            </label>
          )}
          <div className="set-row">
            <span>Volume levelling</span>
            <div className="seg">
              {([["off", "Off"], ["track", "Per track"], ["album", "Per album"]] as const).map(([k, l]) => (
                <button key={k} className={player.normalize === k ? "on" : ""} onClick={() => cmd.setNormalize(k)}>{l}</button>
              ))}
            </div>
            <span className="dim small">to −14 LUFS</span>
          </div>
          {slider("Crossfade", player.crossfade, 0, 16, 1, (v) => cmd.setCrossfade(v, player.sync_mix), (v) => (v ? `${v}s (DJ mode only; Listen, and albums or playlists played in order, are always gapless)` : "Auto (DJ mode: ~16 s, points picked per track; Listen, and albums or playlists played in order, are always gapless)"))}
          <label className="set-row check">
            <input type="checkbox" checked={player.sync_mix} onChange={(e) => cmd.setCrossfade(player.crossfade, e.target.checked)} />
            <span>Beat-match crossfades <span className="dim small">(the outgoing track eases to the next track's BPM, then it drops in on the beat, half/double time aware. Turn on KEY lock to stop big ramps shifting pitch.)</span></span>
          </label>
          <label className="set-row check">
            <input type="checkbox" checked={player.restore_tempo} onChange={(e) => cmd.setRestoreTempo(e.target.checked)} />
            <span>Return to original tempo after mixing <span className="dim small">(Auto DJ and the Mix button ease the new track back to its own BPM)</span></span>
          </label>
          <div className="set-row">
            <span title="Where Auto DJ mixes out of each track. Varied picks differently for each track (some short, some most of the way, some in full) and sometimes brings the next track in early or late; Full plays to the outro; Most of it mixes out after the second chorus or drop; Highlights after the first, with a quicker blend. Falls back to the outro when a track has no clear sections.">Auto DJ plays</span>
            <div className="seg">
              {([["varied", "Varied"], ["full", "Full track"], ["medium", "Most of it"], ["short", "Highlights"]] as const).map(([k, l]) => (
                <button key={k} className={(player.mix_play ?? "varied") === k ? "on" : ""} onClick={() => cmd.setMixPlay(k)}>{l}</button>
              ))}
            </div>
          </div>
          <div className="set-row">
            <span title="Use a hot cue as each song's way in and out">Mix on cue</span>
            <span className="dim small">When the playing song reaches this hot cue, the other deck comes in from its own cue with the same number (Auto DJ uses them as the mix points; songs without that cue mix as usual).</span>
            <select value={player.mix_cue ?? 0} onChange={(e) => cmd.setMixCue(Number(e.target.value))}>
              <option value={0}>Off</option>
              {[1, 2, 3, 4, 5, 6, 7, 8].map((k) => <option key={k} value={k}>Cue {k}</option>)}
            </select>
          </div>
          <label className="set-row check">
            <input type="checkbox" checked={player.mix_stems ?? true} onChange={(e) => cmd.setMixStems(e.target.checked)} />
            <span>Stem blends in Auto DJ <span className="dim small">(when both tracks have stems: vocals hand over without clashing, basslines swap, drums carry the mix. Pair with "Separate stems automatically".)</span></span>
          </label>
          <label className="set-row check">
            <input type="checkbox" checked={player.mix_live ?? true} onChange={(e) => cmd.setMixLive(e.target.checked)} />
            <span>Live recordings in Auto DJ <span className="dim small">(off: Auto DJ passes over live versions in the queue, "Song (Live)", "Live at…" albums, and radio doesn't add them)</span></span>
          </label>
          <label className="set-row check">
            <input type="checkbox" checked={player.stems_auto} onChange={(e) => cmd.setStemsAuto(e.target.checked)} disabled={!player.stems_auto && !player.dj_mode} />
            <span>Separate stems automatically <span className="dim small">(every track loaded onto a deck in DJ mode, in the background, so stems are ready when you want them)</span></span>
          </label>
          <div className="set-row">
            <span title="Auto: two at once on a powerful machine (12+ threads, 16+ GB), otherwise one in the background and two for ones you ask for. A number runs that many at once, splitting the CPU between them; free memory still caps it at about 1.1 GB each.">Parallel separations</span>
            <div className="seg">
              {[0, 1, 2, 3, 4].map((n) => (
                <button key={n} className={(player.stems_parallel ?? 0) === n ? "on" : ""} onClick={() => cmd.setStemsParallel(n)}>{n === 0 ? "Auto" : n}</button>
              ))}
            </div>
          </div>
          {machine && (
            <p className="dim small set-note">
              This computer: {machine.threads} CPU threads
              {machine.memory_gb != null ? `, ${Math.round(machine.memory_gb)} GB memory (${machine.free_gb!.toFixed(1)} GB free)` : ", memory unknown"}.{" "}
              {(player.stems_parallel ?? 0) === 0
                ? `Auto runs ${machine.background} at once in the background and ${machine.asked} for songs you ask for.`
                : `Running up to ${player.stems_parallel} at once, if there's free memory for them (about 1.1 GB each).`}
            </p>
          )}
          {machine?.gpu_api && (
            <>
              <label className="set-row check">
                <input type="checkbox" checked={player.use_gpu ?? true} onChange={(e) => cmd.setUseGpu(e.target.checked)} />
                <span>Use the GPU <span className="dim small">(stem separation and beat detection run on the graphics chip through {machine.gpu_api}, integrated laptop ones included: much faster, and it leaves the CPU to the audio. Off, or with no suitable GPU, they use the CPU)</span></span>
              </label>
              {(machine.stems_on || machine.beats_on) && (
                <p className="dim small set-note">
                  {[machine.stems_on && `Stems last ran on: ${machine.stems_on}.`, machine.beats_on && `Beat detection runs on: ${machine.beats_on}.`].filter(Boolean).join(" ")}
                  {player.use_gpu === false && machine.beats_on?.startsWith("GPU") ? " Beat detection moves to the CPU when Skylark next starts." : ""}
                </p>
              )}
            </>
          )}
          <div className="set-row">
            <span>Tempo check</span>
            <span className="dim small">Rate borderline songs by ear: hear a click at each likely tempo and pick the right one. About 5 minutes for 40 songs. Your answers fix those songs and tune the detector.</span>
            <button className="btn" onClick={() => setTempoCheck(true)}>Check tempos by ear…</button>
          </div>
          {tempoCheck && <TempoCheckDialog onClose={() => setTempoCheck(false)} />}
          {outdated > 0 && (
            <div className="set-row">
              <span>Re-analyse library</span>
              <span className="dim small">{outdated.toLocaleString()} songs have BPM / key from an older detector. They still work; each one is redone when it's loaded on a deck. Redoing them all at once is heavy, so it only runs when you start it (cancel from the progress pill).</span>
              <button className="btn" onClick={() => { cmd.updateLibraryAnalysis(); setOutdated(0); }}>Re-analyse {outdated.toLocaleString()}</button>
            </div>
          )}
          <div className="set-row">
            <span title="Full decks, or a simple mixer for transitions and mashups">DJ view</span>
            <div className="seg">
              <button className={djLayout === "full" ? "on" : ""} onClick={() => setDjLayout("full")}>Full decks</button>
              <button className={djLayout === "simple" ? "on" : ""} onClick={() => setDjLayout("simple")}>Simple mixer</button>
            </div>
          </div>
          <label className="set-row check">
            <input type="checkbox" checked={player.radio} onChange={(e) => cmd.setRadio(e.target.checked)} />
            <span>Radio when the queue runs out <span className="dim small">(Auto DJ keeps going with songs like the one playing: play one song, turn Auto on, done)</span></span>
          </label>
        </section>
      )}

      {player && session && <StreamingSettings />}

      <UpdatesSettings />

      {session && <MetaFixSettings />}

      {player && !navigator.userAgent.includes("Windows") && (
        <section className="set-card">
          <h2>Other apps & your desktop</h2>
          <p className="dim small">Skylark announces what it's playing to your desktop (media keys, now-playing widgets) and plays nicely with other media apps.</p>
          <div className="set-row">
            <span>When another app plays</span>
            <div className="seg">
              {([["pause", "Pause Skylark"], ["duck", "Lower volume"], ["ignore", "Keep playing"]] as const).map(([k, l]) => (
                <button key={k} className={player.other_media === k ? "on" : ""} onClick={() => cmd.setMediaBehaviour(k, player.pause_others, player.inhibit_idle)}>{l}</button>
              ))}
            </div>
          </div>
          <label className="set-row check">
            <input type="checkbox" checked={player.pause_others} onChange={(e) => cmd.setMediaBehaviour(player.other_media, e.target.checked, player.inhibit_idle)} />
            <span>Pause other players when Skylark starts</span>
          </label>
          <label className="set-row check">
            <input type="checkbox" checked={player.inhibit_idle} onChange={(e) => cmd.setMediaBehaviour(player.other_media, player.pause_others, e.target.checked)} />
            <span>Keep the screen awake while music plays</span>
          </label>
        </section>
      )}

      <MidiSettings />

      <section className="set-card">
        <h2>Local music</h2>
        <p className="dim small">Folders on this computer. Local tracks show up under Local Files and in search, and work in DJ mode.</p>
        <LocalFolders />
      </section>

      <IntegrationsCard />

      <section className="set-card">
        <h2>Server</h2>
        {session ? (
          <>
            <div className="set-row"><span>Connected to</span><span>{session.name ? `${session.name} · ` : ""}{session.url} as <b>{session.user}</b></span></div>
            <div className="set-row"><span /><button className="btn danger small" onClick={async () => { await cmd.logout(); useApp.setState({ session: null }); }}>Sign out</button></div>
          </>
        ) : (
          <div className="set-row"><span>Not connected</span><button className="btn small accent" onClick={() => { localStorage.removeItem("skylark-local-only"); useApp.setState({ localOnly: false }); }}>Connect to a Navidrome server…</button></div>
        )}
      </section>
    </div>
  );
}

function WalPicker({ value, onPick, colors }: { value: number; onPick: (i: number) => void; colors: Record<string, string> }) {
  return (
    <div className="wal-picker">
      {Array.from({ length: 16 }, (_, i) => (
        <button key={i} className={value === i ? "on" : ""} style={{ background: colors[`color${i}`] }} title={`color${i}`} onClick={() => onPick(i)} />
      ))}
    </div>
  );
}

/** The music folder for fixing metadata, and the fixes so far (each can be undone). */
function MetaFixSettings() {
  const go = useApp((s) => s.go);
  const toast = useApp((s) => s.toast);
  const [folder, setFolder] = useState("");
  const [saved, setSaved] = useState<string | null>(null);
  const [history, setHistory] = useState<MetaUndo[]>([]);
  const refresh = () => cmd.metafixHistory().then(setHistory).catch(() => {});
  useEffect(() => {
    cmd.metafixSettings().then((s) => { setFolder(s.folder ?? ""); setSaved(s.folder); });
    refresh();
  }, []);
  const save = async (f: string) => {
    try {
      await cmd.metafixSetFolder(f || null);
      setFolder(f);
      setSaved(f || null);
      toast(f ? "Music folder set" : "Music folder cleared");
    } catch (e) {
      toast(String(e));
    }
  };
  const browse = async () => {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const f = await open({ directory: true, multiple: false, title: "The folder Navidrome scans" });
    if (typeof f === "string") save(f);
  };
  return (
    <section className="set-card">
      <h2>Fix metadata</h2>
      <p className="dim small">
        Skylark can look your albums up on MusicBrainz and fix genres, release dates, cover art, names and track numbers in the files on your server, then have Navidrome rescan.
        It needs to reach the files: choose the folder Navidrome scans, as this computer sees it (the same machine, or a mounted share).
      </p>
      <div className="set-row">
        <span>Music folder</span>
        <input className="input mono" value={folder} placeholder="/mnt/music" onChange={(e) => setFolder(e.target.value)} onBlur={() => folder !== (saved ?? "") && save(folder.trim())} />
        <button className="btn" onClick={browse}>Browse…</button>
      </div>
      <div className="set-row">
        <span />
        <div className="row-gap">
          <button className="btn accent" disabled={!saved} onClick={() => go({ name: "metadata" })}>Find albums to fix</button>
          <span className="dim small">or open any album and choose Fix metadata. Rescans need a Navidrome admin account.</span>
        </div>
        <span />
      </div>
      {history.length > 0 && (
        <div className="metafix-history">
          <div className="dim small">Recent fixes</div>
          {history.slice(0, 8).map((h) => (
            <div key={h.id} className="metafix-hrow">
              <span><b>{h.album}</b> <span className="dim">· {h.artist} · {h.files.length} files · {new Date(h.when * 1000).toLocaleString()}</span></span>
              <button className="btn small" onClick={async () => {
                try { const n = await cmd.metafixUndo(h.id); toast(`Put back the old tags on ${n} files`); refresh(); } catch (e) { toast(String(e)); }
              }}>Undo</button>
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

/** Version, automatic checks, and installing a newer release (after you confirm). */
function UpdatesSettings() {
  const toast = useApp((s) => s.toast);
  const progress = useApp((s) => s.updateProgress);
  const [st, setSt] = useState<UpdateStatus | null>(null);
  const [checking, setChecking] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const publish = (s: UpdateStatus) => {
    setSt(s);
    useApp.setState({ update: s.available ? s : null });
  };
  const check = async () => {
    setChecking(true);
    setError(null);
    try { publish(await cmd.updateCheck()); } catch (e) { setError(String(e)); } finally { setChecking(false); }
  };
  useEffect(() => {
    cmd.updateStatus().then((s) => (s.checked_at ? setSt(s) : check()));
  }, []);
  const install = async () => {
    const r = st?.latest;
    if (!r?.asset) return;
    const mb = (r.asset.size / 1048576).toFixed(0);
    const how = navigator.userAgent.includes("Windows")
      ? "Skylark will close, the installer runs, and the new version opens."
      : navigator.userAgent.includes("Mac")
        ? "Skylark will close, replace itself, and open again."
        : "Skylark will replace itself and restart.";
    if (!(await confirmBox(`Install Skylark ${r.version}? Downloads ${r.asset.name} (${mb} MB), checks it against GitHub's checksum, then installs it. ${how} Your queue and decks are restored.`, "Install"))) return;
    setInstalling(true);
    setError(null);
    try {
      await cmd.updateInstall();
    } catch (e) {
      setError(String(e));
      setInstalling(false);
      useApp.setState({ updateProgress: null });
    }
  };
  const latest = st?.latest;
  const skipped = !!latest && st?.settings.skip === latest.version;
  return (
    <section className="set-card" id="updates">
      <h2>Updates</h2>
      <div className="set-row">
        <span>Version</span>
        <span>
          Skylark {st?.current ?? "…"}
          {st && !st.available && latest && <span className="dim small"> · up to date</span>}
          {st?.checked_at && <span className="dim small"> · checked {new Date(st.checked_at * 1000).toLocaleString()}</span>}
        </span>
        <button className="btn" disabled={checking || installing} onClick={check}>{checking ? "Checking…" : "Check now"}</button>
      </div>
      <label className="set-row check">
        <input type="checkbox" checked={st?.settings.auto_check ?? true} onChange={async (e) => { const settings = await cmd.updateSettings({ autoCheck: e.target.checked }); st && setSt({ ...st, settings }); }} />
        <span>Check for updates automatically <span className="dim small">(at start and every six hours; nothing installs without asking you)</span></span>
      </label>
      {st?.error && <div className="metafix-error">Couldn't check: {st.error}</div>}
      {error && <div className="metafix-error">{error}</div>}
      {st?.available && latest && (
        <div className="update-card">
          <div className="update-head">
            <div>
              <b>Skylark {latest.version}</b> <span className="dim small">· {new Date(latest.published).toLocaleDateString()}</span>
              {skipped && <span className="dim small"> · skipped</span>}
            </div>
            <a className="small" href={latest.url} target="_blank" rel="noreferrer">Release page ↗</a>
          </div>
          <div className="update-notes">{notesToLines(latest.notes)}</div>
          {st.cant_install && <div className="metafix-note">{st.cant_install}</div>}
          {!latest.asset && <div className="metafix-note">This release has no download for this system yet (the macOS build can take a few minutes after a release). Check again shortly.</div>}
          {installing && progress && (
            <div className="update-progress">
              <div style={{ width: `${Math.min(100, (progress[0] / Math.max(1, progress[1])) * 100)}%` }} />
              <span className="dim small">{progress[0] >= progress[1] ? "Installing…" : `Downloading ${(progress[0] / 1048576).toFixed(1)} of ${(progress[1] / 1048576).toFixed(1)} MB`}</span>
            </div>
          )}
          <div className="row-gap">
            <button className="btn accent" disabled={installing || !latest.asset || !!st.cant_install} onClick={install}>{installing ? "Installing…" : `Install ${latest.version}`}</button>
            {!skipped
              ? <button className="btn" disabled={installing} onClick={async () => { const settings = await cmd.updateSettings({ skip: latest.version }); setSt({ ...st, settings }); useApp.setState({ update: null }); toast(`Skipping ${latest.version}; you'll hear about the next one`); }}>Skip this version</button>
              : <button className="btn" onClick={async () => { const settings = await cmd.updateSettings({ clearSkip: true }); setSt({ ...st, settings }); }}>Don't skip</button>}
          </div>
        </div>
      )}
    </section>
  );
}

/** Release notes (Markdown) as plain lines: headings bold, bullets kept, the Downloads list dropped. */
function notesToLines(md: string) {
  const lines = md.split(/\r?\n/);
  const cut = lines.findIndex((l) => /^\*\*Downloads\*\*/.test(l.trim()));
  return (cut >= 0 ? lines.slice(0, cut) : lines)
    .filter((l) => l.trim())
    .map((l, i) => {
      const t = l.replace(/\*\*(.+?)\*\*/g, "$1").replace(/`([^`]+)`/g, "$1").trim();
      if (/^#+\s/.test(t)) return <div key={i} className="update-h">{t.replace(/^#+\s*/, "")}</div>;
      if (/^[-*]\s/.test(t)) return <div key={i} className="update-li">• {t.replace(/^[-*]\s*/, "")}</div>;
      return <div key={i} className={l.trim().startsWith("**") ? "update-h" : ""}>{t}</div>;
    });
}

type BlurMode = "off" | "windows" | "wallpaper";
let blurTimer: ReturnType<typeof setTimeout> | undefined;
type SliderFn = (label: string, value: number, min: number, max: number, step: number, on: (v: number) => void, fmt?: (v: number) => string) => React.ReactNode;

/** See-through window, panel opacity and (on niri) the blur behind the window. */
function Transparency({ slider }: { slider: SliderFn }) {
  const t = useTheme();
  const [niri, setNiri] = useState<{ available: boolean; mode?: BlurMode } | null>(null);
  const [note, setNote] = useState<string | null>(null);
  useEffect(() => {
    invoke<{ available: boolean; mode?: BlurMode }>("niri_blur_state").then(setNiri).catch(() => setNiri({ available: false }));
  }, []);
  const applyBlur = async (mode: BlurMode, strength: number | null) => {
    try {
      setNote((await invoke<string>("set_niri_blur", { mode, strength })) || null);
      setNiri({ available: true, mode });
    } catch (e) {
      setNote(String(e));
    }
  };
  return (
    <>
      <label className="set-row check">
        <input type="checkbox" checked={t.seeThrough} onChange={(e) => t.set({ seeThrough: e.target.checked })} />
        <span>See-through window: show the real desktop behind Skylark</span>
      </label>
      {t.seeThrough && (
        <>
          {slider("Background tint", t.tint, 0, 0.95, 0.05, (v) => t.set({ tint: v }), (v) => `${Math.round(v * 100)}%`)}
          {slider("Panel opacity", t.panelAlpha, 0.2, 1, 0.02, (v) => t.set({ panelAlpha: v }), (v) => `${Math.round(v * 100)}%`)}
          {niri?.available && (
            <>
              <div className="set-row">
                <span>Blur behind</span>
                <div className="seg">
                  {([["off", "Off"], ["windows", "Windows behind"], ["wallpaper", "Wallpaper only"]] as [BlurMode, string][]).map(([m, l]) => (
                    <button key={m} className={(niri.mode ?? "off") === m ? "on" : ""} onClick={() => applyBlur(m, t.blurStrength)}>{l}</button>
                  ))}
                </div>
              </div>
              {slider("Blur strength", t.blurStrength ?? 3, 1, 5, 1, (v) => {
                t.set({ blurStrength: v });
                // Writing niri's config on every step of a drag is wasteful: wait until it settles.
                clearTimeout(blurTimer);
                blurTimer = setTimeout(() => void applyBlur(niri.mode ?? "windows", v), 350);
              }, (v) => (t.blurStrength === null ? "niri's" : ["", "Light", "Soft", "Medium", "Strong", "Heavy"][v]))}
              <div className="dim small">Blur is done by niri, in <code>~/.config/niri/skylark.kdl</code>. niri has one blur strength for every window, so the strength also changes other apps' blur.</div>
            </>
          )}
          {niri && !niri.available && <div className="dim small">To blur what's behind the window, use your desktop's blur setting for the app <code>skylark</code>.</div>}
          {note && <div className="dim small">{note}</div>}
        </>
      )}
    </>
  );
}

/** Streaming quality (with Auto), download quality, offline mode. */
function StreamingSettings() {
  const player = useApp((s) => s.player)!;
  const net = useApp((s) => s.net);
  const go = useApp((s) => s.go);
  const kbps = net.kbps;
  // What Auto picks now for a lossless file (the same rule as the player: 3x headroom).
  const autoNow = kbps == null ? null : kbps >= 3000 ? "originals" : ([320, 192, 128].find((t) => kbps >= t * 3) ?? 64) + " kbps MP3";
  const speed = kbps == null ? null : kbps >= 1000 ? `${(kbps / 1000).toFixed(1)} Mbit/s` : `${Math.round(kbps)} kbit/s`;
  return (
    <section className="set-card">
      <h2>Streaming & offline</h2>
      <div className="set-row">
        <span title="Your server converts songs to MP3 on the fly when asked: less data on a slow or metered connection">Streaming quality</span>
        <div className="seg">
          {STREAM_QUALITIES.map((o) => (
            <button key={o.q} title={o.detail} className={player.stream_quality === o.q ? "on" : ""} onClick={() => cmd.setStreamQuality(o.q)}>{o.name}</button>
          ))}
        </div>
      </div>
      <p className="dim small set-note">
        {player.stream_quality === "auto"
          ? speed
            ? `Connection to your server: ${speed}, so Auto streams ${autoNow}. It re-measures as you listen and download.`
            : "Auto times the start of each song while it has no recent measurement, and switches to a smaller MP3 if the original can't keep up."
          : player.stream_quality === "original"
            ? "Always the original file. FLAC needs about 1 Mbit/s to keep up."
            : `Songs above ${player.stream_quality} kbps are converted to MP3 by your server (it needs ffmpeg, which Navidrome normally has). Smaller files play as they are.`}
        {" "}Downloaded songs always play from disk.
      </p>
      <div className="set-row">
        <span>Download as</span>
        <div className="seg">
          {DL_QUALITIES.map((o) => (
            <button key={o.q} title={o.detail} className={player.download_quality === o.q ? "on" : ""} onClick={() => cmd.setDownloadQuality(o.q)}>{o.name}</button>
          ))}
        </div>
      </div>
      <p className="dim small set-note">{DL_QUALITIES.find((o) => o.q === player.download_quality)?.detail}. The arrow next to any Download button picks another for that album.</p>
      <label className="set-row check">
        <input type="checkbox" checked={net.forced} onChange={(e) => cmd.setOfflineMode(e.target.checked)} />
        <span>Offline mode <span className="dim small">(only downloads play and the library shows what's downloaded; nothing streams. Skylark also switches to this by itself when it can't reach your server.)</span></span>
      </label>
      <div className="set-row"><span /><button className="text-btn" onClick={() => go({ name: "downloads" })}>Manage downloads →</button></div>
    </section>
  );
}
