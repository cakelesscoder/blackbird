//! Dev tool: analyse every file in a directory; prints `id<TAB>bpm<TAB>offset<TAB>ms`.
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use blackbird_core::audio::{analysis, decode};

fn main() -> anyhow::Result<()> {
    let dir = std::env::args().nth(1).expect("dir");
    // Optional: tsv of id<TAB>…<TAB>genre (3rd column) to pass genre hints.
    let genres: std::collections::HashMap<String, String> = std::env::args()
        .nth(2)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| t.lines().filter_map(|l| { let c: Vec<&str> = l.split('\t').collect(); (c.len() > 2).then(|| (c[0].to_string(), c[2].to_string())) }).collect())
        .unwrap_or_default();
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let ext = p.extension().and_then(|e| e.to_str()).map(str::to_string);
        let id = p.file_stem().unwrap().to_string_lossy().to_string();
        let f = std::fs::File::open(&p)?;
        let buf = match decode::decode_progressive(Box::new(f), ext.as_deref(), None, Arc::new(AtomicBool::new(false)), |_| {}) {
            Ok(b) => b,
            Err(e) => { println!("{id}\tERR {e}"); continue; }
        };
        let t = Instant::now();
        let a = analysis::analyze(&buf, genres.get(&id).map(|s| s.as_str()));
        let key = a.key.map(|k| format!("{}{}", k.tonic, if k.minor { "m" } else { "" })).unwrap_or_default();
        println!("{id}\t{:.2}\t{:.3}\t{}\t{key}", a.bpm.unwrap_or(0.0), a.beat_offset, t.elapsed().as_millis());
    }
    Ok(())
}
