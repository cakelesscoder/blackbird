//! Shares the BPM / key cache between machines through the Subsonic server, so a library is
//! analysed once rather than on every computer. Subsonic has no per-song storage a client can
//! write, so the cache travels in the comment of one private, empty playlist (per server user).
//! Each sync reads it, takes in what this machine lacks, and writes it back if this machine
//! knows songs it doesn't. Entries are only ever added, so machines can't undo each other.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::Context;
use serde_json::Value;

use crate::player::{Core, TrackInfo, TRACK_INFO_VERSION};

/// The playlist that carries the data. The UI hides it.
pub const PLAYLIST_NAME: &str = "Deckify · BPM & key data";
const HEADER: &str = "deckify-trackinfo";

#[derive(Default)]
pub struct InfoSync {
    /// Something was analysed since the last sync.
    pub dirty: AtomicBool,
    running: AtomicBool,
}

/// `deckify-trackinfo <v>` then `id,bpm,offset,key;` per song (key `9m` / `0M`; blanks for unknown).
pub fn encode(info: &HashMap<String, TrackInfo>) -> String {
    let mut ids: Vec<&String> = info.iter().filter(|(id, t)| t.v == TRACK_INFO_VERSION && shareable(id)).map(|(id, _)| id).collect();
    ids.sort();
    let mut s = format!("{HEADER} {TRACK_INFO_VERSION}\n");
    for id in ids {
        let t = &info[id];
        let bpm = t.bpm.map(|b| format!("{}", (b * 10_000.0).round() / 10_000.0)).unwrap_or_default();
        let off = (t.offset * 10_000.0).round() / 10_000.0;
        let key = t.key.map(|(k, minor)| format!("{k}{}", if minor { 'm' } else { 'M' })).unwrap_or_default();
        s.push_str(&format!("{id},{bpm},{off},{key};"));
    }
    s
}

/// Entries from a comment written by `encode`. Another detector version's results are skipped.
pub fn decode(s: &str) -> HashMap<String, TrackInfo> {
    let mut out = HashMap::new();
    let Some((head, body)) = s.split_once('\n') else { return out };
    let mut h = head.split_whitespace();
    if h.next() != Some(HEADER) || h.next().and_then(|v| v.parse::<u32>().ok()) != Some(TRACK_INFO_VERSION) {
        return out;
    }
    for rec in body.split(';') {
        let f: Vec<&str> = rec.trim().split(',').collect();
        let [id, bpm, off, key] = f[..] else { continue };
        if id.is_empty() {
            continue;
        }
        let bpm = bpm.parse::<f64>().ok().filter(|b| b.is_finite() && *b > 0.0);
        let Ok(offset) = off.parse::<f64>() else { continue };
        let key = (key.len() >= 2)
            .then(|| {
                let (n, m) = key.split_at(key.len() - 1);
                Some((n.parse::<u8>().ok().filter(|n| *n < 12)?, m == "m"))
            })
            .flatten();
        out.insert(id.to_string(), TrackInfo { v: TRACK_INFO_VERSION, bpm, offset, key });
    }
    out
}

/// Songs in your local folders have ids only this machine knows.
fn shareable(id: &str) -> bool {
    !id.starts_with("lt-")
}

impl Core {
    /// Sync in the background, unless a sync is already running or there's no server.
    pub fn sync_track_info(self: &Arc<Self>) {
        if self.api.read().is_none() || self.info_sync.running.swap(true, Ordering::SeqCst) {
            return;
        }
        self.info_sync.dirty.store(false, Ordering::Relaxed);
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(e) = me.sync_track_info_now().await {
                eprintln!("BPM / key sync with the server failed: {e:#}");
                // Try again on the next round.
                me.info_sync.dirty.store(true, Ordering::Relaxed);
            }
            me.info_sync.running.store(false, Ordering::SeqCst);
        });
    }

    async fn sync_track_info_now(&self) -> anyhow::Result<()> {
        let Some(api) = self.api.read().clone() else { return Ok(()) };
        let lists = api.get("getPlaylists", &[]).await?;
        let mine = lists
            .pointer("/playlists/playlist")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|p| p["name"].as_str() == Some(PLAYLIST_NAME) && p["owner"].as_str().map_or(true, |o| o == api.session.user))
            .and_then(|p| p["id"].as_str().map(str::to_string));
        let remote = match &mine {
            Some(id) => {
                let p = api.get("getPlaylist", &[("id".into(), id.clone())]).await?;
                decode(p.pointer("/playlist/comment").and_then(Value::as_str).unwrap_or(""))
            }
            None => HashMap::new(),
        };

        // Take in what the server knows and this machine doesn't (or knows from an older detector).
        let (added, local_extra, body) = {
            let mut info = self.track_info.lock();
            let mut added = 0;
            for (id, t) in remote.iter() {
                if info.get(id).map_or(true, |l| l.v != TRACK_INFO_VERSION) {
                    info.insert(id.clone(), t.clone());
                    added += 1;
                }
            }
            let local_extra = info.iter().filter(|(id, t)| t.v == TRACK_INFO_VERSION && shareable(id) && !remote.contains_key(*id)).count();
            (added, local_extra, (local_extra > 0).then(|| encode(&info)))
        };
        if added > 0 {
            self.save_track_info();
            // Taking in the server's entries isn't news for the server (and anything only this
            // machine knows is sent below).
            self.info_sync.dirty.store(false, Ordering::Relaxed);
            self.emit_player();
            let _ = tauri::Emitter::emit(&self.app, "track-info-synced", added);
        }

        // Hand back what only this machine knows.
        if let Some(body) = body {
            let id = match mine {
                Some(id) => id,
                None => {
                    let r = api.get("createPlaylist", &[("name".into(), PLAYLIST_NAME.into())]).await?;
                    r.pointer("/playlist/id").and_then(Value::as_str).map(str::to_string).context("server didn't return the new playlist")?
                }
            };
            api.post(
                "updatePlaylist",
                &[("playlistId".into(), id), ("comment".into(), body), ("public".into(), "false".into())],
            )
            .await?;
        }
        if added > 0 || local_extra > 0 {
            eprintln!("BPM / key sync: {added} from the server, {local_extra} sent to it");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let mut m = HashMap::new();
        m.insert("abc".to_string(), TrackInfo { v: TRACK_INFO_VERSION, bpm: Some(128.00004), offset: 0.12345, key: Some((9, true)) });
        m.insert("def".to_string(), TrackInfo { v: TRACK_INFO_VERSION, bpm: None, offset: 0.0, key: None });
        m.insert("lt-local".to_string(), TrackInfo { v: TRACK_INFO_VERSION, bpm: Some(90.0), offset: 0.0, key: None });
        m.insert("old".to_string(), TrackInfo { v: 0, bpm: Some(90.0), offset: 0.0, key: None });
        let d = decode(&encode(&m));
        assert_eq!(d.len(), 2);
        let a = &d["abc"];
        assert_eq!(a.bpm, Some(128.0));
        assert!((a.offset - 0.1235).abs() < 1e-9);
        assert_eq!(a.key, Some((9, true)));
        assert_eq!(d["def"].bpm, None);
        assert_eq!(d["def"].key, None);
        assert!(decode("something else\nabc,1,2,3M;").is_empty());
    }
}
