import { useEffect, useMemo, useRef, useState } from "react";
import { peq, PeqBand, PeqDevice, PeqExtras, PeqKind, PeqProfile } from "../lib/api";
import { usePeq, watchPeq } from "../lib/peqStore";
import { useApp } from "../lib/store";
import { confirmBox, promptText } from "../lib/playlists";

// Limits of the WalkPlay DSP.
const MIN_G = -10, MAX_G = 10, MIN_Q = 0.1, MAX_Q = 10, MIN_F = 20, MAX_F = 20000;
const STOCK_F = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
const KINDS: [PeqKind, string][] = [["PK", "Peak"], ["LS", "Low shelf"], ["HS", "High shelf"]];
const DAC_FILTERS = ["", "Fast, low latency", "Fast, linear phase", "Slow, low latency", "Slow, linear phase", "Non-oversampling"];
const PRESETS_KEY = "deckify-dac-presets";

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));
const flat = (n: number): PeqProfile => ({ preamp: 0, bands: Array.from({ length: n }, (_, i) => ({ kind: "PK", freq: STOCK_F[i] ?? 1000, gain: 0, q: 0.75 })) });
const same = (a: PeqProfile | null, b: PeqProfile | null) => JSON.stringify(a) === JSON.stringify(b);

// ---------------------------------------------------------------- response maths

/** Magnitude (dB) of one RBJ biquad at f, drawn at 48 kHz. */
function bandDb(b: PeqBand, f: number, fs = 48000): number {
  if (Math.abs(b.gain) < 0.01) return 0;
  const A = Math.pow(10, b.gain / 40);
  const w0 = (2 * Math.PI * Math.min(b.freq, fs * 0.49)) / fs;
  const s = Math.sin(w0), c = Math.cos(w0);
  let b0: number, b1: number, b2: number, a0: number, a1: number, a2: number;
  if (b.kind === "PK") {
    const al = s / (2 * b.q);
    [b0, b1, b2, a0, a1, a2] = [1 + al * A, -2 * c, 1 - al * A, 1 + al / A, -2 * c, 1 - al / A];
  } else {
    const al = (s / 2) * Math.sqrt(Math.max(0, (A + 1 / A) * (1 / b.q - 1) + 2));
    const k = 2 * Math.sqrt(A) * al;
    if (b.kind === "LS") {
      [b0, b1, b2] = [A * (A + 1 - (A - 1) * c + k), 2 * A * (A - 1 - (A + 1) * c), A * (A + 1 - (A - 1) * c - k)];
      [a0, a1, a2] = [A + 1 + (A - 1) * c + k, -2 * (A - 1 + (A + 1) * c), A + 1 + (A - 1) * c - k];
    } else {
      [b0, b1, b2] = [A * (A + 1 + (A - 1) * c + k), -2 * A * (A - 1 + (A + 1) * c), A * (A + 1 + (A - 1) * c - k)];
      [a0, a1, a2] = [A + 1 - (A - 1) * c + k, 2 * (A - 1 - (A + 1) * c), A + 1 - (A - 1) * c - k];
    }
  }
  const w = (2 * Math.PI * f) / fs;
  const cw = Math.cos(w), c2 = Math.cos(2 * w), sw = Math.sin(w), s2 = Math.sin(2 * w);
  const nr = b0 + b1 * cw + b2 * c2, ni = -(b1 * sw + b2 * s2);
  const dr = a0 + a1 * cw + a2 * c2, di = -(a1 * sw + a2 * s2);
  return 10 * Math.log10((nr * nr + ni * ni) / (dr * dr + di * di));
}

const GRID = Array.from({ length: 240 }, (_, i) => MIN_F * Math.pow(MAX_F / MIN_F, i / 239));
const curve = (p: PeqProfile) => GRID.map((f) => p.bands.reduce((s, b) => s + bandDb(b, f), 0));
/** The loudest the bands get anywhere (before the preamp). */
const peakBoost = (p: PeqProfile) => Math.max(0, ...curve(p));

// ---------------------------------------------------------------- text import/export

/** AutoEQ / Equalizer APO "ParametricEQ.txt". */
function parseText(txt: string, n: number): { profile: PeqProfile; notes: string[] } {
  const notes: string[] = [];
  let preamp = 0;
  const found: PeqBand[] = [];
  for (const line of txt.split(/\r?\n/)) {
    const pre = line.match(/^\s*preamp\s*:\s*([-+]?\d+(?:\.\d+)?)\s*db/i);
    if (pre) { preamp = +pre[1]; continue; }
    const m = line.match(/filter\s*\d*\s*:\s*(on|off)\s+([a-z]+)(?:\s+\d+\s*db)?\s+fc\s+([\d.]+)\s*hz(?:\s+gain\s+([-+]?[\d.]+)\s*db)?(?:\s+q\s+([\d.]+))?/i);
    if (!m || m[1].toLowerCase() === "off") continue;
    const t = m[2].toUpperCase();
    const kind: PeqKind | null = ["PK", "PEQ", "PEAK"].includes(t) ? "PK" : t.startsWith("LS") ? "LS" : t.startsWith("HS") ? "HS" : null;
    if (!kind) { notes.push(`Skipped a ${t} filter (the DAC can do peaks and shelves)`); continue; }
    found.push({ kind, freq: +m[3], gain: m[4] ? +m[4] : 0, q: m[5] ? +m[5] : 0.71 });
  }
  if (!found.length) throw new Error("No filters found. Paste an AutoEQ / Equalizer APO parametric EQ (lines like “Filter 1: ON PK Fc 105 Hz Gain -2.0 dB Q 0.70”).");
  let bands = found;
  if (bands.length > n) {
    notes.push(`The DAC has ${n} bands; kept the ${n} strongest of ${bands.length} filters`);
    bands = [...bands].sort((a, b) => Math.abs(b.gain) - Math.abs(a.gain)).slice(0, n).sort((a, b) => a.freq - b.freq);
  }
  if (bands.some((b) => b.gain < MIN_G || b.gain > MAX_G)) notes.push(`Gains limited to ±${MAX_G} dB`);
  bands = bands.map((b) => ({ kind: b.kind, freq: Math.round(clamp(b.freq, MIN_F, MAX_F)), gain: clamp(b.gain, MIN_G, MAX_G), q: clamp(b.q, MIN_Q, MAX_Q) }));
  // Pad with flat bands at stock frequencies that aren't taken.
  const free = STOCK_F.filter((f) => !bands.some((b) => b.freq === f));
  while (bands.length < n) bands.push({ kind: "PK", freq: free.shift() ?? 1000, gain: 0, q: 0.75 });
  bands.sort((a, b) => a.freq - b.freq);
  const profile = { preamp: Math.max(-30, Math.min(0, Math.floor(preamp))), bands };
  return { profile, notes };
}

function toText(p: PeqProfile): string {
  const lines = [`Preamp: ${p.preamp.toFixed(1)} dB`];
  p.bands.forEach((b, i) => lines.push(`Filter ${i + 1}: ON ${b.kind === "PK" ? "PK" : b.kind + "C"} Fc ${Math.round(b.freq)} Hz Gain ${b.gain.toFixed(1)} dB Q ${b.q.toFixed(2)}`));
  return lines.join("\n") + "\n";
}

/** Deckify's own 10-band EQ, as the DAC's bands (same shapes the software EQ uses). */
function fromDeckify(gains: number[], preamp: number, autoHeadroom: boolean, n: number): PeqProfile {
  const F = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
  const bands: PeqBand[] = F.map((f, i) => ({
    kind: i === 0 ? "LS" : i === 9 ? "HS" : "PK",
    freq: i === 0 ? 48 : i === 9 ? 11200 : f,
    gain: clamp(gains[i] ?? 0, MIN_G, MAX_G),
    q: i === 0 || i === 9 ? 0.71 : 1.41,
  }));
  const p = { preamp: 0, bands: bands.slice(0, n) };
  while (p.bands.length < n) p.bands.push({ kind: "PK", freq: 1000, gain: 0, q: 0.75 });
  const head = autoHeadroom ? Math.max(0, ...gains) : 0;
  p.preamp = Math.min(0, Math.floor(preamp - head));
  return p;
}

const loadPresets = (): Record<string, PeqProfile> => {
  try { return JSON.parse(localStorage.getItem(PRESETS_KEY) ?? "{}"); } catch { return {}; }
};

// ---------------------------------------------------------------- page

export function DacEq() {
  useEffect(watchPeq, []);
  const status = usePeq((s) => s.status);
  const [pick, setPick] = useState<string | null>(null);
  const devices = status?.devices ?? [];
  const dev = devices.find((d) => d.id === pick) ?? devices[0];

  return (
    <div className="page dac-page">
      <div className="page-head">
        <h1>USB DAC EQ</h1>
        {devices.length > 1 && (
          <select value={dev?.id} onChange={(e) => setPick(e.target.value)}>
            {devices.map((d) => <option key={d.id} value={d.id}>{d.name}</option>)}
          </select>
        )}
      </div>
      {!status ? null : !dev ? (
        <section className="set-card">
          <p>No USB DAC with a hardware EQ is plugged in.</p>
          <p className="dim small">Deckify can tune the built-in parametric EQ of dongles with a WalkPlay DSP, such as the EPZ TP35 Pro. Plug one in and it shows up here (no driver needed). The EQ runs inside the DAC, so it applies to every app and stays on the dongle when you take it to another computer or your phone.</p>
        </section>
      ) : !dev.access ? (
        <AccessCard canGrant={status.can_grant} rule={status.rule} rulePath={status.rule_path} name={dev.name} />
      ) : (
        <Editor key={dev.id} dev={dev} />
      )}
    </div>
  );
}

function AccessCard({ canGrant, rule, rulePath, name }: { canGrant: boolean; rule: string; rulePath: string; name: string }) {
  const toast = useApp((s) => s.toast);
  const [busy, setBusy] = useState(false);
  const cmdline = `printf '%s' '${rule.replace(/'/g, "'\\''")}' | sudo tee ${rulePath} >/dev/null && sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=hidraw --action=change`;
  return (
    <section className="set-card">
      <h2>Allow Deckify to talk to the {name}</h2>
      <p className="dim small">On Linux, only the system may talk to a DAC's control interface until a small rule lets the signed-in user do it too. It's a one-time step: the rule covers this DAC (and other WalkPlay dongles) in any USB port. Nothing else changes.</p>
      {canGrant && (
        <div className="row">
          <button className="btn accent" disabled={busy} onClick={async () => {
            setBusy(true);
            try {
              const s = await peq.grantAccess();
              usePeq.getState().set(s);
              if (s.devices.some((d) => !d.access)) toast("Rule installed. Unplug the DAC and plug it back in if it still isn't available.");
            } catch (e) {
              if (String(e) !== "cancelled") toast(String(e));
            } finally { setBusy(false); }
          }}>{busy ? "Waiting for your password…" : "Allow access"}</button>
          <span className="dim small">Asks for your password once.</span>
        </div>
      )}
      <details>
        <summary className="small">Or run it yourself in a terminal</summary>
        <pre className="dac-cmd">{cmdline}</pre>
        <button className="btn small" onClick={() => navigator.clipboard.writeText(cmdline).then(() => toast("Copied"))}>Copy</button>
      </details>
    </section>
  );
}

function Editor({ dev }: { dev: PeqDevice }) {
  const toast = useApp((s) => s.toast);
  const appEq = useApp((s) => s.player?.eq);
  const [p, setP] = useState<PeqProfile | null>(null);
  /** What's in the DAC's flash (last read or saved). */
  const [stored, setStored] = useState<PeqProfile | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [extras, setExtras] = useState<PeqExtras | null>(null);
  const [presets, setPresets] = useState(loadPresets);
  const [importing, setImporting] = useState(false);
  const n = p?.bands.length || dev.bands || 10;

  const load = async () => {
    setBusy("Reading the DAC…");
    setErr(null);
    try {
      const r = await peq.read(dev.id);
      setP(r);
      setStored(r);
    } catch (e) { setErr(String(e)); } finally { setBusy(null); }
  };
  useEffect(() => {
    load().then(() => peq.extras(dev.id).then(setExtras).catch(() => {}));
  }, [dev.id]);

  // Live: every edit plays on the DAC straight away (not saved to flash). One write at a time,
  // always sending the newest profile.
  const inflight = useRef(false);
  const pending = useRef<PeqProfile | null>(null);
  const timer = useRef(0);
  const pump = async () => {
    if (inflight.current || !pending.current) return;
    const next = pending.current;
    pending.current = null;
    inflight.current = true;
    try { await peq.write(dev.id, next, false); setErr(null); } catch (e) { setErr(String(e)); }
    inflight.current = false;
    pump();
  };
  const edit = (next: PeqProfile) => {
    setP(next);
    pending.current = next;
    clearTimeout(timer.current);
    timer.current = window.setTimeout(pump, 120);
  };
  const setBand = (i: number, b: Partial<PeqBand>) => p && edit({ ...p, bands: p.bands.map((x, j) => (j === i ? { ...x, ...b } : x)) });

  const save = async () => {
    if (!p) return;
    clearTimeout(timer.current);
    pending.current = null;
    while (inflight.current) await new Promise((r) => setTimeout(r, 30));
    setBusy("Saving to the DAC…");
    try {
      const r = await peq.write(dev.id, p, true);
      setP(r);
      setStored(r);
      setErr(null);
      toast(`Saved to the ${dev.name}`);
    } catch (e) { setErr(String(e)); } finally { setBusy(null); }
  };

  const savePresets = (next: Record<string, PeqProfile>) => {
    setPresets(next);
    localStorage.setItem(PRESETS_KEY, JSON.stringify(next));
  };

  const boost = useMemo(() => (p ? peakBoost(p) : 0), [p]);
  const headroom = p ? p.preamp + boost : 0;
  const dirty = !!p && !!stored && !same(p, stored);

  if (!p) {
    return (
      <section className="set-card">
        <p>{busy ?? (err ? `Couldn't read the EQ: ${err}` : "")}</p>
        {err && <div className="row"><button className="btn" onClick={load}>Try again</button></div>}
      </section>
    );
  }

  return (
    <>
      <section className="set-card dac-card">
        <div className="dac-top">
          <div className="dac-name">
            <span className="dot" /> {dev.name}
            <span className="dim small">
              {n} bands{extras?.firmware ? ` · firmware ${extras.firmware}` : ""}{!dev.tested ? " · untested model" : ""}
            </span>
          </div>
          <span className="spacer" />
          <span className={`small ${dirty ? "" : "dim"}`}>{busy ?? (dirty ? "Playing now, not saved" : "Saved on the DAC")}</span>
          <button className="btn small" onClick={load} disabled={!!busy} title="Discard edits and read what's stored on the DAC">Revert</button>
          <button className="btn accent" onClick={save} disabled={!!busy || !dirty} title="Store this EQ in the DAC so it stays after unplugging">Save to DAC</button>
        </div>
        <Graph p={p} onBand={setBand} />
        <div className="dac-pre">
          <label className="row small">
            Preamp
            <NumIn value={p.preamp} step={1} min={-30} max={0} suffix="dB" onChange={(v) => edit({ ...p, preamp: Math.round(v) })} />
          </label>
          <button className="btn small" onClick={() => edit({ ...p, preamp: -Math.ceil(boost - 0.05) })} title="Lower the preamp by the biggest boost so loud songs can't clip">Auto</button>
          {headroom > 0.5 ? (
            <span className="dac-warn small">Boosts reach +{boost.toFixed(1)} dB: loud songs can clip. Lower the preamp to {-Math.ceil(boost - 0.05)} dB.</span>
          ) : (
            <span className="dim small">Peak boost {boost.toFixed(1)} dB</span>
          )}
        </div>
        <div className="dac-bands">
          <div className="dac-row head dim small"><span>#</span><span>Type</span><span>Frequency</span><span>Gain</span><span>Q</span><span /></div>
          {p.bands.map((b, i) => (
            <div key={i} className={`dac-row ${Math.abs(b.gain) < 0.05 ? "idle" : ""}`}>
              <span className="dim">{i + 1}</span>
              <select value={b.kind} onChange={(e) => setBand(i, { kind: e.target.value as PeqKind })}>
                {KINDS.map(([k, l]) => <option key={k} value={k}>{l}</option>)}
              </select>
              <NumIn value={b.freq} step={1} min={MIN_F} max={MAX_F} suffix="Hz" onChange={(v) => setBand(i, { freq: Math.round(v) })} />
              <NumIn value={b.gain} step={0.5} min={MIN_G} max={MAX_G} suffix="dB" onChange={(v) => setBand(i, { gain: v })} />
              <NumIn value={b.q} step={0.05} min={MIN_Q} max={MAX_Q} onChange={(v) => setBand(i, { q: v })} />
              <button className="text-btn small" title="Zero this band's gain" onClick={() => setBand(i, { gain: 0 })}>0</button>
            </div>
          ))}
        </div>
        <div className="row dac-actions">
          <button className="btn small" onClick={() => edit(flat(n))}>Flat</button>
          {appEq && (
            <button className="btn small" title="Copy Deckify's 10-band EQ to the DAC (then switch the software EQ off so it isn't applied twice)"
              onClick={() => edit(fromDeckify(appEq.gains, appEq.preamp, appEq.auto_headroom, n))}>Copy Deckify's EQ</button>
          )}
          <button className="btn small" onClick={() => setImporting(true)}>Import AutoEQ…</button>
          <button className="btn small" onClick={() => navigator.clipboard.writeText(toText(p)).then(() => toast("Copied as Equalizer APO / AutoEQ text"))}>Copy as text</button>
          <span className="spacer" />
          <select value="" onChange={(e) => { const x = presets[e.target.value]; if (x) edit(fitBands(x, n)); }}>
            <option value="">My presets…</option>
            {Object.keys(presets).sort().map((k) => <option key={k} value={k}>{k}</option>)}
          </select>
          <button className="btn small" onClick={async () => {
            const name = await promptText("Save this EQ as", "");
            if (name?.trim()) savePresets({ ...presets, [name.trim()]: p });
          }}>Save preset</button>
          {Object.keys(presets).length > 0 && (
            <select value="" title="Delete a preset" onChange={async (e) => {
              const k = e.target.value;
              if (k && (await confirmBox(`Delete the preset “${k}”?`))) { const next = { ...presets }; delete next[k]; savePresets(next); }
            }}>
              <option value="">Delete…</option>
              {Object.keys(presets).sort().map((k) => <option key={k} value={k}>{k}</option>)}
            </select>
          )}
        </div>
        {err && <p className="dac-warn small">{err}</p>}
        <p className="dim small">Edits play on the DAC as you make them. Save to DAC keeps them after unplugging, on any computer or phone. Drag a dot on the graph to move a band; scroll on it to change its width (Q).</p>
      </section>
      {importing && <ImportBox n={n} onClose={() => setImporting(false)} onImport={(x) => { edit(x); setImporting(false); }} />}
      {extras && (extras.high_gain !== null || extras.dac_filter !== null) && (
        <section className="set-card">
          <h2>DAC settings</h2>
          {extras.high_gain !== null && (
            <label className="set-row">
              <span>Gain</span>
              <select value={extras.high_gain ? "high" : "low"} onChange={async (e) => {
                const on = e.target.value === "high";
                try { await peq.setHighGain(dev.id, on); setExtras({ ...extras, high_gain: on }); } catch (er) { toast(String(er)); }
              }}>
                <option value="low">Low gain (sensitive IEMs)</option>
                <option value="high">High gain (harder-to-drive headphones)</option>
              </select>
            </label>
          )}
          {extras.dac_filter !== null && (
            <label className="set-row">
              <span>Digital filter</span>
              <select value={extras.dac_filter} onChange={async (e) => {
                const v = +e.target.value;
                try { await peq.setDacFilter(dev.id, v); setExtras({ ...extras, dac_filter: v }); } catch (er) { toast(String(er)); }
              }}>
                {DAC_FILTERS.map((l, i) => i > 0 && <option key={i} value={i}>{l}</option>)}
              </select>
            </label>
          )}
          <p className="dim small">These are stored in the DAC straight away.</p>
        </section>
      )}
    </>
  );
}

function fitBands(x: PeqProfile, n: number): PeqProfile {
  const bands = x.bands.slice(0, n);
  while (bands.length < n) bands.push({ kind: "PK", freq: STOCK_F[bands.length] ?? 1000, gain: 0, q: 0.75 });
  return { preamp: x.preamp, bands };
}

function ImportBox({ n, onClose, onImport }: { n: number; onClose: () => void; onImport: (p: PeqProfile) => void }) {
  const toast = useApp((s) => s.toast);
  const [txt, setTxt] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const go = (t: string) => {
    try {
      const { profile, notes } = parseText(t, n);
      if (notes.length) toast(notes.join(". "));
      onImport(profile);
    } catch (e) { setErr((e as Error).message); }
  };
  return (
    <section className="set-card">
      <h2>Import a parametric EQ</h2>
      <p className="dim small">Paste the “ParametricEQ.txt” from AutoEQ (autoeq.app, pick “Equalizer APO” or “Parametric EQ”) or any Equalizer APO config, or open the file.</p>
      <textarea className="input dac-import" value={txt} onChange={(e) => setTxt(e.target.value)} placeholder={"Preamp: -6.2 dB\nFilter 1: ON LSC Fc 105 Hz Gain 6.0 dB Q 0.70\nFilter 2: ON PK Fc 2800 Hz Gain -3.1 dB Q 1.80\n…"} />
      {err && <p className="dac-warn small">{err}</p>}
      <div className="row">
        <button className="btn accent" disabled={!txt.trim()} onClick={() => go(txt)}>Import</button>
        <label className="btn">
          Open file…
          <input type="file" accept=".txt,text/plain" hidden onChange={async (e) => {
            const f = e.target.files?.[0];
            if (f) { const t = await f.text(); setTxt(t); go(t); }
          }} />
        </label>
        <button className="btn" onClick={onClose}>Cancel</button>
      </div>
    </section>
  );
}

function NumIn({ value, onChange, step, min, max, suffix }: { value: number; onChange: (v: number) => void; step: number; min: number; max: number; suffix?: string }) {
  const [txt, setTxt] = useState(String(value));
  const focused = useRef(false);
  useEffect(() => { if (!focused.current) setTxt(String(+value.toFixed(2))); }, [value]);
  const commit = (s: string) => { const v = parseFloat(s); if (Number.isFinite(v)) onChange(clamp(v, min, max)); };
  return (
    <span className="dac-num">
      <input className="input" value={txt} inputMode="decimal"
        onFocus={() => { focused.current = true; }}
        onBlur={() => { focused.current = false; commit(txt); setTxt(String(+value.toFixed(2))); }}
        onChange={(e) => setTxt(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") commit(txt);
          if (e.key === "ArrowUp" || e.key === "ArrowDown") {
            e.preventDefault();
            const v = clamp(+(value + (e.key === "ArrowUp" ? step : -step)).toFixed(2), min, max);
            setTxt(String(v));
            onChange(v);
          }
        }} />
      {suffix && <span className="dim small">{suffix}</span>}
    </span>
  );
}

// ---------------------------------------------------------------- graph

const W = 1000, H = 240, RANGE = 12;
const fx = (f: number) => (Math.log(f / MIN_F) / Math.log(MAX_F / MIN_F)) * W;
const xf = (x: number) => MIN_F * Math.pow(MAX_F / MIN_F, clamp(x, 0, W) / W);
const gy = (g: number) => H / 2 - (g / RANGE) * (H / 2);
const yg = (y: number) => ((H / 2 - y) / (H / 2)) * RANGE;

function Graph({ p, onBand }: { p: PeqProfile; onBand: (i: number, b: Partial<PeqBand>) => void }) {
  const svg = useRef<SVGSVGElement>(null);
  const drag = useRef<number | null>(null);
  const [hover, setHover] = useState<number | null>(null);
  const total = useMemo(() => curve(p), [p]);
  const path = (ys: number[]) => ys.map((g, i) => `${i ? "L" : "M"}${fx(GRID[i]).toFixed(1)},${gy(clamp(g, -RANGE - 2, RANGE + 2)).toFixed(1)}`).join("");
  const toSvg = (e: React.PointerEvent | React.WheelEvent) => {
    const r = svg.current!.getBoundingClientRect();
    return [((e.clientX - r.left) / r.width) * W, ((e.clientY - r.top) / r.height) * H];
  };
  const show = hover ?? drag.current;
  // Scrolling on a dot changes its Q; keep the page from scrolling too (React's onWheel is passive).
  useEffect(() => {
    const el = svg.current;
    if (!el) return;
    const stop = (e: WheelEvent) => { if ((e.target as Element).closest(".dot")) e.preventDefault(); };
    el.addEventListener("wheel", stop, { passive: false });
    return () => el.removeEventListener("wheel", stop);
  }, []);
  return (
    <svg ref={svg} className="dac-graph" viewBox={`0 0 ${W} ${H}`}
      onPointerMove={(e) => {
        const i = drag.current;
        if (i == null) return;
        const [x, y] = toSvg(e);
        onBand(i, { freq: Math.round(xf(x)), gain: Math.round(clamp(yg(y), MIN_G, MAX_G) * 10) / 10 });
      }}
      onPointerUp={() => { drag.current = null; }}>
      {[50, 100, 200, 500, 1000, 2000, 5000, 10000].map((f) => (
        <g key={f}>
          <line x1={fx(f)} x2={fx(f)} y1={0} y2={H} className="grid" />
          <text x={fx(f) + 3} y={H - 4} className="lbl">{f >= 1000 ? `${f / 1000}k` : f}</text>
        </g>
      ))}
      {[-10, -5, 5, 10].map((g) => (
        <g key={g}>
          <line x1={0} x2={W} y1={gy(g)} y2={gy(g)} className="grid" />
          <text x={4} y={gy(g) - 3} className="lbl">{g > 0 ? `+${g}` : g}</text>
        </g>
      ))}
      <line x1={0} x2={W} y1={gy(0)} y2={gy(0)} className="zero" />
      {show != null && p.bands[show] && <path d={path(GRID.map((f) => bandDb(p.bands[show], f)))} className="one" />}
      <path d={path(total)} className="total" />
      <path d={path(total.map((g) => g + p.preamp))} className="withpre" />
      {p.bands.map((b, i) => (
        <g key={i} className={`dot ${show === i ? "on" : ""}`}
          onPointerEnter={() => setHover(i)} onPointerLeave={() => setHover(null)}
          onPointerDown={(e) => { drag.current = i; (e.currentTarget.ownerSVGElement as SVGSVGElement).setPointerCapture(e.pointerId); }}
          onWheel={(e) => onBand(i, { q: Math.round(clamp(b.q * (e.deltaY < 0 ? 1.1 : 1 / 1.1), MIN_Q, MAX_Q) * 100) / 100 })}>
          <circle cx={fx(b.freq)} cy={gy(b.gain)} r={11} />
          <text x={fx(b.freq)} y={gy(b.gain) + 4}>{i + 1}</text>
          <title>{`${b.kind === "PK" ? "Peak" : b.kind === "LS" ? "Low shelf" : "High shelf"} ${Math.round(b.freq)} Hz, ${b.gain > 0 ? "+" : ""}${b.gain.toFixed(1)} dB, Q ${b.q.toFixed(2)}`}</title>
        </g>
      ))}
    </svg>
  );
}
