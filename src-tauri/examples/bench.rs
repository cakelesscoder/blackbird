//! Dev tool: analyse every file in a directory; prints `id<TAB>bpm<TAB>offset<TAB>ms`.
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use deckify_lib::audio::{analysis, decode};

fn main() -> anyhow::Result<()> {
    let dir = std::env::args().nth(1).expect("dir");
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
        let a = analysis::analyze(&buf);
        let key = a.key.map(|k| format!("{}{}", k.tonic, if k.minor { "m" } else { "" })).unwrap_or_default();
        println!("{id}\t{:.2}\t{:.3}\t{}\t{key}", a.bpm.unwrap_or(0.0), a.beat_offset, t.elapsed().as_millis());
    }
    Ok(())
}
