//! Dev tool: dump every file's onset envelope (f32 LE, 200 per second) as <out>/<id>.onset and
//! print `id<TAB>bpm` from the current analysis, for tuning the tempo detector offline.
//! cargo run --release --example onsets -- <audio dir> <out dir> [meta.tsv with genre in column 3]
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use blackbird_core::audio::{analysis, decode};

fn main() -> anyhow::Result<()> {
    let dir = std::env::args().nth(1).expect("audio dir");
    let out = std::env::args().nth(2).expect("out dir");
    let genres: std::collections::HashMap<String, String> = std::env::args()
        .nth(3)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| t.lines().filter_map(|l| { let c: Vec<&str> = l.split('\t').collect(); (c.len() > 2).then(|| (c[0].to_string(), c[2].to_string())) }).collect())
        .unwrap_or_default();
    std::fs::create_dir_all(&out)?;
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let ext = p.extension().and_then(|e| e.to_str()).map(str::to_string);
        let id = p.file_stem().unwrap().to_string_lossy().to_string();
        let buf = match decode::decode_progressive(Box::new(std::fs::File::open(&p)?), ext.as_deref(), None, Arc::new(AtomicBool::new(false)), |_| {}) {
            Ok(b) => b,
            Err(e) => { eprintln!("{id}\tERR {e}"); continue; }
        };
        let a = analysis::analyze(&buf, genres.get(&id).map(|s| s.as_str()));
        let bytes: Vec<u8> = a.onset.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(format!("{out}/{id}.onset"), bytes)?;
        // Waveform bins (100/s): peak, low, mid, high bytes.
        std::fs::write(format!("{out}/{id}.wave"), &a.waveform)?;
        println!("{id}\t{:.2}", a.bpm.unwrap_or(0.0));
    }
    Ok(())
}
