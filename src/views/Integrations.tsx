import { useEffect, useState } from "react";
import { CastDevice, cmd, MaStatus } from "../lib/api";
import { useApp } from "../lib/store";

/** Other services Deckify works with. Each has its own page under Settings → Integrations. */
const INTEGRATIONS: { id: string; name: string; blurb: string }[] = [
  { id: "music-assistant", name: "Music Assistant", blurb: "Play the live mix on its speakers: AirPlay, Sonos, Snapcast, DLNA, squeezelite and more." },
];

/** Status line for an integration, for the list in Settings. */
function useStatus(id: string): string | null {
  const [s, setS] = useState<string | null>(null);
  useEffect(() => {
    if (id === "music-assistant") cmd.maStatus().then((m) => setS(m.connected ? "Connected" : "Not set up")).catch(() => setS(null));
  }, [id]);
  return s;
}

function IntegrationRow({ id, name, blurb }: { id: string; name: string; blurb: string }) {
  const go = useApp((s) => s.go);
  const status = useStatus(id);
  return (
    <button className="integ-row" onClick={() => go({ name: "integration", id })}>
      <span className="integ-text"><b>{name}</b><span className="dim small">{blurb}</span></span>
      {status && <span className={`chip ${status === "Connected" ? "on" : ""}`}>{status}</span>}
      <span className="integ-chev">›</span>
    </button>
  );
}

/** The Integrations card in Settings. */
export function IntegrationsCard() {
  return (
    <section className="set-card">
      <h2>Integrations</h2>
      <p className="dim small">Connect Deckify to other apps and services.</p>
      <div className="integ-list">
        {INTEGRATIONS.map((i) => <IntegrationRow key={i.id} {...i} />)}
      </div>
    </section>
  );
}

/** One integration's own page. */
export function IntegrationView({ id }: { id: string }) {
  const go = useApp((s) => s.go);
  const it = INTEGRATIONS.find((i) => i.id === id);
  return (
    <div className="page settings">
      <div className="page-head">
        <h1><button className="integ-crumb" onClick={() => go({ name: "settings" })}>Settings</button> <span className="dim">›</span> {it?.name ?? "Integration"}</h1>
      </div>
      {id === "music-assistant" ? <MusicAssistant /> : <p className="dim">Unknown integration.</p>}
    </div>
  );
}

function MusicAssistant() {
  const [st, setSt] = useState<MaStatus | null>(null);
  const [url, setUrl] = useState("");
  const [user, setUser] = useState("");
  const [pass, setPass] = useState("");
  const [busy, setBusy] = useState(false);
  const [waiting, setWaiting] = useState(false);
  const [withPassword, setWithPassword] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [players, setPlayers] = useState<CastDevice[] | null>(null);
  const refresh = () => {
    cmd.maStatus(true).then((s) => {
      setSt(s);
      if (s.found) setUrl((u) => u || s.found!);
      if (s.connected) cmd.castDiscover().then((d) => { setPlayers(d.filter((x) => x.id.startsWith("ma:"))); cmd.maStatus().then(setSt); }).catch(() => setPlayers([]));
    }).catch(() => {});
  };
  useEffect(refresh, []);
  const browser = () => {
    setWaiting(true);
    setErr(null);
    cmd.maLoginBrowser(url).then(() => refresh()).catch((e) => String(e) !== "cancelled" && setErr(String(e))).finally(() => setWaiting(false));
  };
  useEffect(() => () => { cmd.maLoginCancel(); }, []);
  const login = () => {
    setBusy(true);
    setErr(null);
    cmd.maLogin(url, user, pass).then(() => { setPass(""); refresh(); }).catch((e) => setErr(String(e))).finally(() => setBusy(false));
  };
  return (
    <>
      <section className="set-card">
        <h2>Music Assistant</h2>
        <p className="dim small">
          Music Assistant runs your speakers, often alongside Home Assistant. Once Deckify is signed in, its speakers show up under the Cast button
          and play the whole live mix (transitions, EQ and effects). Expect a few seconds' delay: each kind of speaker buffers in its own way.
        </p>
        {!st ? null : st.connected ? (
          <>
            <div className="set-row"><span>Connected to</span><span>{st.url}</span><button className="btn small danger" onClick={() => cmd.maLogout().then(() => { setPlayers(null); refresh(); })}>Sign out</button></div>
            {st.error && <p className="hint err">{st.error}</p>}
            <div className="set-row"><span>Speakers</span>
              <span className="dim small">{players == null ? "Looking…" : players.length ? players.map((p) => p.name).join(", ") : "None available right now"}</span>
              <button className="btn small" onClick={refresh}>Refresh</button>
            </div>
          </>
        ) : (
          <form className="integ-form" onSubmit={(e) => { e.preventDefault(); login(); }}>
            {st.found_name && <p className="dim small">Found <b>{st.found_name}</b> on your network.</p>}
            <label className="set-row"><span>Server</span><input className="input" placeholder="192.168.1.20:8095" value={url} onChange={(e) => setUrl(e.target.value)} /></label>
            <div className="set-row"><span /><span className="dim small">{waiting ? "Finish signing in in your browser, then come back here." : "Opens Music Assistant's sign-in page in your browser: sign in there with your Music Assistant or Home Assistant account."}</span>
              {waiting
                ? <button className="btn small" type="button" onClick={() => cmd.maLoginCancel()}>Cancel</button>
                : <button className="btn small accent" type="button" disabled={!url} onClick={browser}>Sign in in your browser</button>}
            </div>
            {!withPassword && !waiting && <div className="set-row"><span /><button className="text-btn integ-alt" type="button" onClick={() => setWithPassword(true)}>Or use a Music Assistant username and password</button></div>}
            {withPassword && (
              <>
                <label className="set-row"><span>Username</span><input className="input" autoComplete="username" value={user} onChange={(e) => setUser(e.target.value)} /></label>
                <label className="set-row"><span>Password</span><input className="input" type="password" autoComplete="current-password" value={pass} onChange={(e) => setPass(e.target.value)} /></label>
                <div className="set-row"><span /><span className="dim small">Music Assistant's own accounts only (not Home Assistant ones).</span>
                  <button className="btn small accent" type="submit" disabled={busy || !url || !user || !pass}>{busy ? "Signing in…" : "Sign in"}</button>
                </div>
              </>
            )}
            {err && <p className="hint err">{err}</p>}
            <p className="dim small">Deckify keeps only a sign-in token (valid for a year), never a password.</p>
          </form>
        )}
      </section>
    </>
  );
}
