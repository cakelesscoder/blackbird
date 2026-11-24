import { useState } from "react";
import { cmd } from "../lib/api";
import { useApp } from "../lib/store";

export function Login() {
  const [url, setUrl] = useState("");
  const [user, setUser] = useState("");
  const [pass, setPass] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const done = (s: Awaited<ReturnType<typeof cmd.login>>) => {
    localStorage.removeItem("deckify-local-only");
    useApp.setState({ session: s, localOnly: false });
  };
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      done(await cmd.login(url, user, pass));
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="login">
      <form className="panel login-card" onSubmit={submit}>
        <div className="brand big"><span className="brand-dot" /> Deckify</div>
        <p className="dim">Connect to your Navidrome server.</p>
        <label>Server<input className="input" placeholder="http://navidrome.local:4533" value={url} onChange={(e) => setUrl(e.target.value)} autoFocus /></label>
        <label>Username<input className="input" value={user} onChange={(e) => setUser(e.target.value)} /></label>
        <label>Password<input className="input" type="password" value={pass} onChange={(e) => setPass(e.target.value)} /></label>
        {error && <div className="error">{error}</div>}
        <button className="btn accent wide" disabled={busy || !url || !user}>{busy ? "Connecting…" : "Connect"}</button>
        <div className="or"><span>or</span></div>
        <button type="button" className="btn wide" onClick={() => {
          localStorage.setItem("deckify-local-only", "1");
          useApp.setState({ localOnly: true, route: { name: "local" } });
        }}>Use music on this computer</button>
      </form>
    </div>
  );
}
