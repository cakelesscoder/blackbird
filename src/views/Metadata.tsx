import { useEffect, useMemo, useState } from "react";
import { create } from "zustand";
import { AlbumIssue, cmd } from "../lib/api";
import { useApp } from "../lib/store";
import { coverUrl } from "../lib/util";
import { MetaFixDialog } from "../components/MetaFix";

const KINDS = ["No genre", "No year", "No cover", "Split in two"] as const;

type AutoRow = { id: string; name: string; artist: string; status: "fixed" | "ok" | "skipped" | "error"; what: string };

/** The unattended fixer. Kept outside the page so it carries on if you browse elsewhere. */
const useAuto = create<{
  running: boolean; stop: boolean; done: number; total: number; current: string | null; log: AutoRow[];
}>(() => ({ running: false, stop: false, done: 0, total: 0, current: null, log: [] }));

async function runAuto(albums: AlbumIssue[], onFixed: (id: string) => void) {
  if (useAuto.getState().running) return;
  useAuto.setState({ running: true, stop: false, done: 0, total: albums.length, current: null, log: [] });
  let fixed = 0;
  for (const a of albums) {
    if (useAuto.getState().stop) break;
    useAuto.setState({ current: `${a.name} · ${a.artist}` });
    let row: AutoRow;
    try {
      const r = await cmd.metafixAuto(a.id);
      const bits = [r.changes ? `${r.changes} tag change${r.changes === 1 ? "" : "s"} in ${r.files} file${r.files === 1 ? "" : "s"}` : "", r.cover ? "new cover" : ""].filter(Boolean);
      row = { id: a.id, name: a.name, artist: a.artist, status: r.status, what: r.status === "fixed" ? bits.join(", ") : r.status === "ok" ? "already right" : r.reason ?? "needs review" };
      if (r.status === "fixed") { fixed++; onFixed(a.id); }
    } catch (e) {
      row = { id: a.id, name: a.name, artist: a.artist, status: "error", what: String(e) };
    }
    useAuto.setState((s) => ({ done: s.done + 1, log: [row, ...s.log] }));
  }
  useAuto.setState({ running: false, current: null });
  const toast = useApp.getState().toast;
  if (fixed) {
    cmd.serverRescan().then(() => toast(`Fixed ${fixed} album${fixed === 1 ? "" : "s"}; Navidrome is rescanning`), (e) => toast(`Fixed ${fixed} album${fixed === 1 ? "" : "s"}. ${e}`));
  } else {
    toast("Auto-fix finished: nothing it could safely change");
  }
}

/** Albums whose server data looks incomplete, each a click away from a MusicBrainz fix. */
export function Metadata() {
  const go = useApp((s) => s.go);
  const [folder, setFolder] = useState<string | null | undefined>(undefined);
  const [issues, setIssues] = useState<AlbumIssue[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState<string | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [fixed, setFixed] = useState<Set<string>>(new Set());
  const auto = useAuto();
  const markFixed = (id: string) => setFixed((s) => new Set(s).add(id));
  const autoAll = async () => {
    try {
      const all = await cmd.metafixAlbums();
      if (confirm(`Check all ${all.length} albums against MusicBrainz and the Cover Art Archive? It takes a few seconds an album (MusicBrainz allows one lookup a second). Only confident matches are changed, and every change can be undone in Settings.`)) runAuto(all, markFixed);
    } catch (e) {
      useApp.getState().toast(String(e));
    }
  };

  const check = () => {
    setIssues(null);
    setError(null);
    cmd.metafixCheck().then(setIssues, (e) => setError(String(e)));
  };
  useEffect(() => {
    cmd.metafixSettings().then((s) => setFolder(s.folder));
    check();
  }, []);

  const shown = useMemo(() => (issues ?? []).filter((a) => !filter || a.issues.includes(filter)), [issues, filter]);
  const counts = useMemo(() => Object.fromEntries(KINDS.map((k) => [k, (issues ?? []).filter((a) => a.issues.includes(k)).length])), [issues]);

  return (
    <div className="page">
      <div className="page-head">
        <h1>Fix metadata</h1>
        <button className="btn" onClick={check}>Check again</button>
        <button className="btn" onClick={() => cmd.serverRescan().then(() => useApp.getState().toast("Navidrome is rescanning"), (e) => useApp.getState().toast(String(e)))}>Rescan server</button>
      </div>
      <p className="dim">
        Albums on your server with missing or messy tags. Open one to compare it with MusicBrainz, choose what to change, and Deckify writes the fixes into the files and has Navidrome rescan.
      </p>
      {folder === null && (
        <div className="metafix-note">
          Set your music folder in <a onClick={() => go({ name: "settings" })}>Settings → Fix metadata</a> first. It's the folder Navidrome scans, as this computer sees it (for example a mounted NAS share).
        </div>
      )}
      {folder && <p className="dim small mono">Music folder: {folder}</p>}
      {error && <div className="metafix-error">{error}</div>}
      {!issues && !error && <div className="dim">Checking your library…</div>}
      {issues && (
        <>
          <div className="seg metafix-filter">
            <button className={!filter ? "on" : ""} onClick={() => setFilter(null)}>All ({issues.length})</button>
            {KINDS.map((k) => <button key={k} className={filter === k ? "on" : ""} disabled={!counts[k]} onClick={() => setFilter(k)}>{k} ({counts[k]})</button>)}
          </div>
          <div className="metafix-auto">
            {auto.running ? (
              <>
                <span>Auto-fixing {auto.done + 1} of {auto.total}<span className="dim"> · {auto.current}</span></span>
                <button className="btn" disabled={auto.stop} onClick={() => useAuto.setState({ stop: true })}>{auto.stop ? "Stopping…" : "Stop"}</button>
              </>
            ) : (
              <>
                <span className="dim small">Auto-fix applies what MusicBrainz is sure of (tags and a missing or small cover) and skips anything that needs a look. Every change can be undone in Settings.</span>
                <button className="btn accent" disabled={!folder || !shown.length} onClick={() => runAuto(shown, markFixed)}>Auto-fix {shown.length} listed</button>
                <button className="btn" disabled={!folder} onClick={autoAll} title="Also finds missing or low-resolution covers the server doesn't report">Auto-fix whole library</button>
              </>
            )}
          </div>
          {auto.log.length > 0 && (
            <details className="metafix-autolog" open={!auto.running}>
              <summary>
                {auto.log.filter((r) => r.status === "fixed").length} fixed · {auto.log.filter((r) => r.status === "ok").length} already right · {auto.log.filter((r) => r.status === "skipped" || r.status === "error").length} need review
              </summary>
              {auto.log.filter((r) => r.status !== "ok").slice(0, 300).map((r) => (
                <div key={r.id} className={`metafix-hrow ${r.status}`}>
                  <span><a onClick={() => go({ name: "album", id: r.id })}>{r.name}</a> <span className="dim small">{r.artist}</span></span>
                  <span className="dim small">{r.status === "fixed" ? "✓ " : ""}{r.what}</span>
                  {r.status !== "fixed" && <button className="btn" disabled={!folder} onClick={() => setOpen(r.id)}>Review</button>}
                </div>
              ))}
            </details>
          )}
          {!issues.length && <div className="empty-note">Every album has a genre, a year and a cover. Open any album and use "Fix metadata" to check names and numbering against MusicBrainz.</div>}
          <div className="metafix-albums">
            {shown.slice(0, 400).map((a) => (
              <div key={a.id} className={`metafix-album ${fixed.has(a.id) ? "done" : ""}`}>
                {a.cover_art ? <img src={coverUrl(a.cover_art, 80)} alt="" loading="lazy" /> : <div className="art-ph" />}
                <div className="metafix-album-meta">
                  <a onClick={() => go({ name: "album", id: a.id })}>{a.name}</a>
                  <div className="dim small">{a.artist}{a.year ? ` · ${a.year}` : ""}</div>
                </div>
                <div className="metafix-tags">{a.issues.map((i) => <span key={i} className="chip">{i}</span>)}</div>
                <button className="btn" disabled={!folder} onClick={() => setOpen(a.id)}>{fixed.has(a.id) ? "Fixed ✓" : "Review"}</button>
              </div>
            ))}
            {shown.length > 400 && <div className="dim small">…and {shown.length - 400} more. Fix some, then check again.</div>}
          </div>
        </>
      )}
      {open && <MetaFixDialog albumId={open} onClose={() => setOpen(null)} onDone={() => markFixed(open)} />}
    </div>
  );
}
