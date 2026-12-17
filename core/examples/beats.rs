//! Dev tool: run the beat tracker over audio files and print
//! `id<TAB>tracker tempo<TAB>final bpm<TAB>offset<TAB>beats<TAB>downbeats<TAB>seconds<TAB>backend`,
//! and write `<out>/<id>.beats` (one beat time per line, downbeats marked with a `*`).
//! cargo run --release --example beats -- <audio dir> <out dir> [meta.tsv with genre in column 3] [max files]
//! BLACKBIRD_GPU=0 forces the CPU.
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use blackbird_core::audio::{analysis, beats, decode, tempo};

fn main() -> anyhow::Result<()> {
    let dir = std::env::args().nth(1).expect("audio dir");
    let out = std::env::args().nth(2).expect("out dir");
    let genres: std::collections::HashMap<String, String> = std::env::args()
        .nth(3)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| t.lines().filter_map(|l| { let c: Vec<&str> = l.split('\t').collect(); (c.len() > 2).then(|| (c[0].to_string(), c[2].to_string())) }).collect())
        .unwrap_or_default();
    let max: usize = std::env::args().nth(4).and_then(|v| v.parse().ok()).unwrap_or(usize::MAX);
    blackbird_core::gpu::set_enabled(std::env::var("BLACKBIRD_GPU").as_deref() != Ok("0"));
    std::fs::create_dir_all(&out)?;
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| !p.to_string_lossy().ends_with(".tmp")).collect();
    entries.sort();
    for p in entries.into_iter().take(max) {
        let ext = p.extension().and_then(|e| e.to_str()).map(str::to_string);
        let id = p.file_stem().unwrap().to_string_lossy().to_string();
        let buf = match decode::decode_progressive(Box::new(std::fs::File::open(&p)?), ext.as_deref(), None, Arc::new(AtomicBool::new(false)), |_| {}) {
            Ok(b) => b,
            Err(e) => { eprintln!("{id}\tERR {e}"); continue; }
        };
        let genre = genres.get(&id).map(|s| s.as_str());
        let t0 = Instant::now();
        let b = match beats::track(&buf) {
            Ok(b) => b,
            Err(e) => { eprintln!("{id}\tERR {e}"); continue; }
        };
        let secs = t0.elapsed().as_secs_f64();
        let onset = tempo::onset_strength(&buf);
        let fin = tempo::from_beats(&onset, &b, genre);
        let _ = analysis::WAVE_BINS_PER_SEC;
        let mut lines = String::new();
        for &t in &b.beats {
            let down = b.downbeats.iter().any(|&d| (d - t).abs() < 1e-9);
            lines.push_str(&format!("{t:.3}{}\n", if down { " *" } else { "" }));
        }
        std::fs::write(format!("{out}/{id}.beats"), lines)?;
        println!(
            "{id}\t{:.2}\t{:.2}\t{:.3}\t{}\t{}\t{secs:.2}\t{}",
            beats::tempo(&b.beats).unwrap_or(0.0),
            fin.map(|f| f.0).unwrap_or(0.0),
            fin.map(|f| f.1).unwrap_or(0.0),
            b.beats.len(),
            b.downbeats.len(),
            beats::backend().map(|x| x.label()).unwrap_or_default()
        );
    }
    Ok(())
}
