//! Small interface preferences (sort orders, panel layout, visualiser style…), the native
//! replacement for the old interface's localStorage. Keys keep their old names
//! ("blackbird-songs-sort", "blackbird-layout", …) and values are the same strings, so the first
//! run imports them from the old webview's storage.
//!
//! Saved to the config dir (ui-prefs.json) a moment after the last change.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use parking_lot::Mutex;

struct Store {
    map: BTreeMap<String, String>,
    dirty: bool,
}

fn store() -> &'static Mutex<Store> {
    static S: OnceLock<Mutex<Store>> = OnceLock::new();
    S.get_or_init(|| {
        let mut map = blackbird_core::config::load::<BTreeMap<String, String>>(&path()).unwrap_or_else(import_webview);
        let dirty = rename_old_keys(&mut map);
        let s = Mutex::new(Store { map, dirty });
        std::thread::Builder::new()
            .name("prefs".into())
            .spawn(|| loop {
                std::thread::sleep(Duration::from_millis(800));
                save_now();
            })
            .ok();
        s
    })
}

/// Blackbird was Skylark (and Deckify before that), and the keys carried the name: take each old
/// one over unless the new one has been set since. The old keys stay, so going back still works.
fn rename_old_keys(map: &mut BTreeMap<String, String>) -> bool {
    let old: Vec<(String, String)> = map
        .iter()
        .filter_map(|(k, v)| {
            let rest = k.strip_prefix("skylark-").or_else(|| k.strip_prefix("deckify-"))?;
            Some((format!("blackbird-{rest}"), v.clone()))
        })
        .collect();
    let mut changed = false;
    // Skylark's sort after Deckify's, so a key under both names takes Skylark's (the newer).
    for (k, v) in old.into_iter().rev() {
        if !map.contains_key(&k) {
            map.insert(k, v);
            changed = true;
        }
    }
    changed
}

fn path() -> PathBuf {
    blackbird_core::config::config_dir().join("ui-prefs.json")
}

pub fn get(key: &str) -> Option<String> {
    store().lock().map.get(key).cloned()
}

pub fn get_or(key: &str, default: &str) -> String {
    get(key).unwrap_or_else(|| default.to_string())
}

/// JSON value stored under `key` (e.g. "blackbird-layout" holds {"state": …}).
pub fn get_json(key: &str) -> Option<serde_json::Value> {
    get(key).and_then(|s| serde_json::from_str(&s).ok())
}

pub fn set(key: &str, value: impl Into<String>) {
    let mut s = store().lock();
    let v = value.into();
    if s.map.get(key) != Some(&v) {
        s.map.insert(key.to_string(), v);
        s.dirty = true;
    }
}

pub fn set_json(key: &str, value: &serde_json::Value) {
    set(key, value.to_string());
}

/// Write pending changes now (also called before quitting).
pub fn save_now() {
    let mut s = store().lock();
    if s.dirty {
        s.dirty = false;
        let _ = blackbird_core::config::save(&path(), &s.map);
    }
}

/// First run: the old interface's localStorage (a WebKitGTK SQLite file on Linux; WebView2 and
/// WKWebView keep theirs in formats not worth reading, so elsewhere you start from defaults).
fn import_webview() -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    #[cfg(target_os = "linux")]
    {
        let Some(data) = dirs_data() else { return out };
        let file = data.join("dev.blackbird.app/localstorage/tauri_localhost_0.localstorage");
        if let Ok(bytes) = std::fs::read(&file) {
            out = read_localstorage(&bytes);
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn dirs_data() -> Option<PathBuf> {
    blackbird_core::config::data_dir().parent().map(|p| p.to_path_buf())
}

/// Minimal reader for WebKit's localStorage SQLite file (table ItemTable(key TEXT, value BLOB
/// as UTF-16LE)): walks the table's b-tree leaf pages. Small and only ever run once.
#[cfg(target_os = "linux")]
fn read_localstorage(db: &[u8]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if db.len() < 100 || &db[..16] != b"SQLite format 3\0" {
        return out;
    }
    let page_size = match u16::from_be_bytes([db[16], db[17]]) {
        1 => 65536usize,
        n => n as usize,
    };
    let pages = db.len() / page_size;
    let varint = |b: &[u8], mut i: usize| -> (u64, usize) {
        let mut v = 0u64;
        for k in 0..9 {
            let Some(&c) = b.get(i) else { return (v, i) };
            i += 1;
            if k == 8 {
                return ((v << 8) | c as u64, i);
            }
            v = (v << 7) | (c & 0x7f) as u64;
            if c & 0x80 == 0 {
                break;
            }
        }
        (v, i)
    };
    // Every table-leaf page (0x0d): read each cell's record; keep rows of two text/blob columns.
    for p in 0..pages {
        let base = p * page_size;
        let hdr = if p == 0 { base + 100 } else { base };
        if db.get(hdr) != Some(&0x0d) {
            continue;
        }
        let cells = u16::from_be_bytes([db[hdr + 3], db[hdr + 4]]) as usize;
        for c in 0..cells {
            let at = hdr + 8 + c * 2;
            let off = base + u16::from_be_bytes([db[at], db[at + 1]]) as usize;
            let (len, i) = varint(db, off);
            let (_rowid, i) = varint(db, i);
            let len = len as usize;
            // Payloads that spill onto overflow pages are skipped (values over ~4 KB).
            if i + len > db.len() || len > page_size - 35 {
                continue;
            }
            let rec = &db[i..i + len];
            let (hlen, mut j) = varint(rec, 0);
            let mut types = Vec::new();
            while j < hlen as usize {
                let (t, n) = varint(rec, j);
                types.push(t);
                j = n;
            }
            if types.len() != 2 {
                continue;
            }
            let mut pos = hlen as usize;
            let mut cols = Vec::new();
            for t in types {
                let n = if t >= 12 { ((t - 12) / 2) as usize } else { 0 };
                if pos + n > rec.len() {
                    break;
                }
                cols.push((t, &rec[pos..pos + n]));
                pos += n;
            }
            if cols.len() != 2 {
                continue;
            }
            let key = String::from_utf8_lossy(cols[0].1).to_string();
            let v = cols[1].1;
            let value = if cols[1].0 % 2 == 0 {
                // BLOB: UTF-16LE.
                let u: Vec<u16> = v.chunks_exact(2).map(|x| u16::from_le_bytes([x[0], x[1]])).collect();
                String::from_utf16_lossy(&u)
            } else {
                String::from_utf8_lossy(v).to_string()
            };
            if key.starts_with("blackbird-") || key.starts_with("skylark-") || key.starts_with("deckify-") {
                out.insert(key, value);
            }
        }
    }
    out
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    /// Against the machine's own old storage, when there is one.
    #[test]
    fn reads_webkit_localstorage() {
        let Some(home) = std::env::var_os("HOME") else { return };
        let f = std::path::Path::new(&home).join(".local/share/dev.blackbird.app/localstorage/tauri_localhost_0.localstorage");
        let Ok(bytes) = std::fs::read(&f) else { return };
        let m = super::read_localstorage(&bytes);
        assert!(m.contains_key("blackbird-theme"), "keys: {:?}", m.keys().collect::<Vec<_>>());
        let v: serde_json::Value = serde_json::from_str(&m["blackbird-theme"]).unwrap();
        assert!(v["state"]["source"].is_string());
        eprintln!("{} keys: {:?}", m.len(), m.keys().collect::<Vec<_>>());
    }
}
