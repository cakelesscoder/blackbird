//! Dev tool: time a stem separation on the GPU (or the CPU with DECKIFY_GPU=0).
//! cargo run --release --example stems -- <audio file> [threads]
//! Writes to Deckify's stem cache: point XDG_DATA_HOME somewhere else to keep it out of the app's.
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use deckify_lib::audio::{decode, stems};

fn main() -> anyhow::Result<()> {
    let p = std::path::PathBuf::from(std::env::args().nth(1).expect("audio file"));
    let threads: usize = std::env::args().nth(2).and_then(|v| v.parse().ok()).unwrap_or(stems::BACKGROUND_THREADS);
    deckify_lib::gpu::set_enabled(std::env::var("DECKIFY_GPU").as_deref() != Ok("0"));
    let ext = p.extension().and_then(|e| e.to_str()).map(str::to_string);
    let buf = decode::decode_progressive(Box::new(std::fs::File::open(&p)?), ext.as_deref(), None, Arc::new(AtomicBool::new(false)), |_| {})?;
    let secs = buf.decoded_frames() as f64 / buf.sample_rate as f64;
    let t0 = Instant::now();
    let mut sep = stems::Separator::load(threads)?;
    println!("loaded on {} in {:.1}s", sep.backend.label(), t0.elapsed().as_secs_f64());
    let t1 = Instant::now();
    let cancel = AtomicBool::new(false);
    let id = format!("bench-{}", std::process::id());
    stems::separate(&mut sep, &id, &buf, || Some((0, false)), &cancel, |_| {}, |_, _| {})?;
    let el = t1.elapsed().as_secs_f64();
    println!("separated {secs:.0}s of audio in {el:.1}s ({:.2}x real time)", secs / el);
    Ok(())
}
