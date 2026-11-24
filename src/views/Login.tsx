import { useState } from "react";
import { cmd } from "../lib/api";
import { useApp } from "../lib/store";

export function Login() {
  const [url, setUrl] = useState("");
  const [user, setUser] = useState("");
  const [pass, setPass] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const done = (s: Awaited<ReturnType<typeof cmd.login>>) => useApp.setState({ session: s });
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
        <div className="brand big"><span className="brand-dot" /> Deckdrome</div>
        <p className="dim">Connect to your Navidrome server.</p>
        <label>Server<input className="input" placeholder="http://navidrome.local:4533" value={url} onChange={(e) => setUrl(e.target.value)} autoFocus /></label>
        <label>Username<input className="input" value={user} onChange={(e) => setUser(e.target.value)} /></label>
        <label>Password<input className="input" type="password" value={pass} onChange={(e) => setPass(e.target.value)} /></label>
        {error && <div className="error">{error}</div>}
        <button className="btn accent wide" disabled={busy || !url || !user}>{busy ? "Connecting…" : "Connect"}</button>
      </form>
    </div>
  );
}
