import { useEffect, useMemo, useState } from "react";
import { cmd, MetaProposal } from "../lib/api";
import { useApp } from "../lib/store";

/** Review and apply MusicBrainz fixes to one album's files. */
export function MetaFixDialog({ albumId, onClose, onDone }: { albumId: string; onClose: () => void; onDone?: () => void }) {
  const toast = useApp((s) => s.toast);
  const [p, setP] = useState<MetaProposal | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [cover, setCover] = useState(true);

  const load = (release?: string) => {
    setP(null);
    setError(null);
    cmd.metafixPropose(albumId, release).then(
      (r) => {
        setP(r);
        setPicked(new Set(r.changes.filter((c) => c.suggested).map((c) => c.id)));
        setCover(!!r.cover);
      },
      (e) => setError(String(e)),
    );
  };
  useEffect(() => load(), [albumId]);

  const groups = useMemo(() => {
    if (!p) return [];
    const album = p.changes.filter((c) => c.track == null);
    const byTrack = new Map<number, typeof p.changes>();
    for (const c of p.changes) if (c.track != null) byTrack.set(c.track, [...(byTrack.get(c.track) ?? []), c]);
    return [
      ...(album.length ? [{ title: "Whole album", changes: album }] : []),
      ...[...byTrack.entries()].sort((a, b) => a[0] - b[0]).map(([i, cs]) => ({ title: p.tracks[i]?.title ?? `Track ${i + 1}`, changes: cs })),
    ];
  }, [p]);

  const toggle = (id: string) => setPicked((s) => { const n = new Set(s); n.has(id) ? n.delete(id) : n.add(id); return n; });
  const setAll = (ids: string[], on: boolean) => setPicked((s) => { const n = new Set(s); ids.forEach((id) => (on ? n.add(id) : n.delete(id))); return n; });

  const apply = async () => {
    if (!p) return;
    setBusy(true);
    try {
      const r = await cmd.metafixApply(p.album_id, [...picked], cover && !!p.cover);
      const scan = "Err" in r.rescan ? ` Rescan: ${r.rescan.Err}` : " Navidrome is rescanning; the album updates in a minute or so.";
      toast(`Updated ${r.files} file${r.files === 1 ? "" : "s"}${r.cover ? " and the cover" : ""}.${scan}`);
      onDone?.();
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const count = picked.size + (cover && p?.cover ? 1 : 0);
  return (
    <div className="modal-scrim" onClick={onClose}>
      <div className="modal panel metafix" onClick={(e) => e.stopPropagation()}>
        <h2>Fix metadata</h2>
        {!p && !error && <div className="dim">Finding the files and looking the album up on MusicBrainz…</div>}
        {error && <div className="metafix-error">{error}</div>}
        {p && (
          <>
            <div className="metafix-head">
              <div>
                <b>{p.album}</b> <span className="dim">· {p.artist}</span>
                {p.folder && <div className="dim small mono">{p.folder}</div>}
              </div>
              {p.candidates.length > 0 && (
                <label className="metafix-release">
                  <span className="dim small">MusicBrainz release</span>
                  <select value={p.release?.id ?? ""} onChange={(e) => e.target.value && load(e.target.value)}>
                    {!p.release && <option value="">Pick a release…</option>}
                    {p.release && !p.candidates.some((c) => c.id === p.release!.id) && <option value={p.release.id}>{relLabel(p.release)}</option>}
                    {p.candidates.map((c) => <option key={c.id} value={c.id}>{relLabel(c)}</option>)}
                  </select>
                </label>
              )}
            </div>
            {p.release && (
              <a className="small" href={`https://musicbrainz.org/release/${p.release.id}`} target="_blank" rel="noreferrer">View this release on MusicBrainz ↗</a>
            )}
            {p.note && <div className="metafix-note">{p.note}</div>}
            {p.release && !p.changes.length && !p.cover && <div className="metafix-ok">Nothing to fix: the tags already match MusicBrainz.</div>}
            <div className="metafix-list">
              {p.cover && (
                <div className="metafix-group">
                  <div className="metafix-gtitle">Cover art</div>
                  <label className="metafix-cover">
                    <input type="checkbox" checked={cover} onChange={(e) => setCover(e.target.checked)} />
                    <img src={p.cover.url} alt="" />
                    <span>
                      {p.cover.current ? `Current cover is ${p.cover.current[0]}×${p.cover.current[1]}` : "No cover in the album folder or files"}
                      <span className="dim small"> → saves the Cover Art Archive's front cover as cover.jpg in the album folder</span>
                    </span>
                  </label>
                </div>
              )}
              {groups.map((g) => (
                <div key={g.title} className="metafix-group">
                  <div className="metafix-gtitle">
                    {g.title}
                    {g.changes.length > 1 && (
                      <button className="link small" onClick={() => setAll(g.changes.map((c) => c.id), !g.changes.every((c) => picked.has(c.id)))}>
                        {g.changes.every((c) => picked.has(c.id)) ? "none" : "all"}
                      </button>
                    )}
                  </div>
                  {g.changes.map((c) => (
                    <label key={c.id} className="metafix-row">
                      <input type="checkbox" checked={picked.has(c.id)} onChange={() => toggle(c.id)} />
                      <span className="metafix-label">{c.label}</span>
                      <span className="metafix-old">{c.old}</span>
                      <span className="dim">→</span>
                      <span className="metafix-new">{c.new}</span>
                    </label>
                  ))}
                </div>
              ))}
            </div>
          </>
        )}
        <div className="metafix-foot">
          <span className="dim small">Writes into your music files. Each fix can be undone from Settings → Fix metadata.</span>
          <button className="btn" onClick={onClose}>Cancel</button>
          <button className="btn accent" disabled={!p || busy || count === 0} onClick={apply}>{busy ? "Writing…" : `Apply ${count || ""}`.trim()}</button>
        </div>
      </div>
    </div>
  );
}

function relLabel(r: { title: string; artist: string; date: string; country: string; tracks: number; format: string }) {
  return [r.title, r.artist, r.date || "no date", r.country, `${r.tracks} tracks`, r.format].filter(Boolean).join(" · ");
}
