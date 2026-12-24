//! Dev tool: run the key detector over audio files and print
//! `id<TAB>sample rate<TAB>key<TAB>pitch classes C..B below middle C, then from it up`.
//! cargo run --release --example keys -- <audio dir> [threads]
//! See scripts/key-tuning/README.md for the corpus and how it is scored.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use blackbird_core::audio::{decode, key};

fn main() -> anyhow::Result<()> {
    let dir = std::env::args().nth(1).expect("audio dir");
    let threads: usize = std::env::args().nth(2).and_then(|v| v.parse().ok()).unwrap_or(8);
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file()).collect();
    entries.sort();
    let entries = Arc::new(entries);
    let next = Arc::new(AtomicUsize::new(0));
    const N: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let workers: Vec<_> = (0..threads.max(1))
        .map(|_| {
            let (entries, next) = (entries.clone(), next.clone());
            std::thread::spawn(move || loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(p) = entries.get(i) else { break };
                let ext = p.extension().and_then(|e| e.to_str()).map(str::to_string);
                let id = p.file_stem().unwrap().to_string_lossy().to_string();
                let Ok(file) = std::fs::File::open(p) else { continue };
                let buf = match decode::decode_progressive(Box::new(file), ext.as_deref(), None, Arc::new(AtomicBool::new(false)), |_| {}) {
                    Ok(b) => b,
                    Err(e) => {
                        eprintln!("{id}\tERR {e}");
                        continue;
                    }
                };
                let k = key::detect(&buf).map(|k| format!("{}{}", N[k.tonic as usize], if k.minor { "m" } else { "" })).unwrap_or_else(|| "?".into());
                let r = key::registers(&buf);
                let mx = r.iter().flatten().cloned().fold(0.0, f64::max).max(1e-12);
                let chroma: Vec<String> = r.iter().flatten().map(|v| format!("{:.3}", v / mx)).collect();
                println!("{id}\t{}\t{k}\t{}", buf.sample_rate, chroma.join(" "));
            })
        })
        .collect();
    for w in workers {
        let _ = w.join();
    }
    Ok(())
}
