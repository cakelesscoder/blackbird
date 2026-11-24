import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { cmd, MidiStatus } from "../lib/api";
import { useApp } from "../lib/store";

/** "client:Device Name 128:0" (ALSA) -> "Device Name". */
const prettyPort = (n: string) => n.replace(/^[^:]*:/, "").replace(/\s+\d+:\d+$/, "").trim() || n;

/** Controllers section for Settings: devices, presets and MIDI Learn. */
export function MidiSettings() {
  const [st, setSt] = useState<MidiStatus | null>(null);
  const refresh = () => cmd.midiStatus().then(setSt);
  useEffect(() => {
    refresh();
    const un = [
      listen("midi-devices", refresh),
      listen<{ key: string; action: string }>("midi-learned", (e) => {
        refresh();
        useApp.getState().toast(`Learned ${e.payload.action} → ${e.payload.key}`);
      }),
    ];
    return () => { un.forEach((p) => p.then((f) => f())); cmd.midiLearn(null, 0); };
  }, []);
  if (!st) return null;
  const bound = (action: string, deck: number) => Object.entries(st.bindings).find(([, b]) => b.action === action && b.deck === deck);
  const learning = (action: string, deck: number) => st.learning?.[0] === action && st.learning?.[1] === deck;
  const row = (action: string, label: string, deck: number) => {
    const b = bound(action, deck);
    const isLearning = learning(action, deck);
    return (
      <div key={`${action}-${deck}`} className={`midi-row ${isLearning ? "learning" : ""}`}>
        <span>{label}</span>
        <span className="dim small midi-key">{isLearning ? "move a control…" : b ? b[0] : ""}</span>
        <button className={`btn small ${isLearning ? "accent" : ""}`} onClick={async () => { await cmd.midiLearn(isLearning ? null : action, deck); refresh(); }}>
          {isLearning ? "Cancel" : "Learn"}
        </button>
        {b && b[1].mode === "abs" && (
          <label className="check small" title="Flip the direction of this fader/knob">
            <input type="checkbox" checked={b[1].invert} onChange={async (e) => { await cmd.midiInvert(b[0], e.target.checked); refresh(); }} /> invert
          </label>
        )}
        {b && <button className="text-btn" onClick={async () => { await cmd.midiClear(action, deck); refresh(); }}>Clear</button>}
      </div>
    );
  };
  const perDeck = st.actions.filter((a) => a[2]);
  const global = st.actions.filter((a) => !a[2]);
  return (
    <section className="set-card">
      <h2>Controllers (MIDI)</h2>
      {st.devices.length === 0 ? (
        <p className="dim small">No controller connected. Plug one in and it'll be picked up automatically. The Pioneer DDJ-FLX4 and Hercules DJControl Inpulse 200 work out of the box; anything else can be set up with Learn below.</p>
      ) : (
        <div className="midi-devices">
          {st.devices.map(([name, preset]) => (
            <div key={name} className="midi-dev" title={name}><span className="dot" /> {prettyPort(name)} <span className="dim small">{preset ? `· ${preset} preset` : "· no preset (use Learn)"}</span></div>
          ))}
        </div>
      )}
      <p className="dim small">Learn: click Learn, then move the knob or press the button on your controller. Your own bindings override the preset.</p>
      <details>
        <summary>Deck A</summary>
        <div className="midi-grid">{perDeck.map(([a, l]) => row(a, l, 0))}</div>
      </details>
      <details>
        <summary>Deck B</summary>
        <div className="midi-grid">{perDeck.map(([a, l]) => row(a, l, 1))}</div>
      </details>
      <details>
        <summary>Mixer, sampler & global</summary>
        <div className="midi-grid">{global.map(([a, l]) => row(a, l, 0))}</div>
      </details>
    </section>
  );
}
