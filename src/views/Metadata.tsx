import { useEffect, useMemo, useState } from "react";
import { AlbumIssue, cmd } from "../lib/api";
import { useApp } from "../lib/store";
import { coverUrl } from "../lib/util";
import { MetaFixDialog } from "../components/MetaFix";

const KINDS = ["No genre", "No year", "No cover", "Split in two"] as const;

/** Albums whose server data looks incomplete, each a click away from a MusicBrainz fix. */
export function Metadata() {
  const go = useApp((s) => s.go);
  const [folder, setFolder] = useState<string | null | undefined>(undefined);
  const [issues, setIssues] = useState<AlbumIssue[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState<string | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [fixed, setFixed] = useState<Set<string>>(new Set());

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
      {open && <MetaFixDialog albumId={open} onClose={() => setOpen(null)} onDone={() => setFixed((s) => new Set(s).add(open))} />}
    </div>
  );
}
