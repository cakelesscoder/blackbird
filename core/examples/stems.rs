//! Dev tool: time a stem separation with each model (or one), on the GPU where the full model
//! can use one (the CPU with BLACKBIRD_GPU=0), and report speed against real time and memory.
//! cargo run --release --example stems -- <audio file> [threads] [full|fast|both] [--download]
//! Writes to Blackbird's stem cache and model folder: point XDG_DATA_HOME somewhere else to keep
//! it out of the app's. `--download` fetches a model that isn't there yet.
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use blackbird_core::audio::{decode, stems};

/// (current, peak) resident memory of this process in MB.
fn rss_mb() -> (f64, f64) {
    #[cfg(target_os = "linux")]
    {
        let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let get = |k: &str| s.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok()).unwrap_or(0.0) / 1024.0;
        (get("VmRSS:"), get("VmHWM:"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        (0.0, 0.0)
    }
}

/// Reset the peak so each model's is its own (Linux: write 5 to clear_refs).
fn reset_peak() {
    #[cfg(target_os = "linux")]
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--download").collect();
    let download = std::env::args().any(|a| a == "--download");
    let p = std::path::PathBuf::from(args.first().expect("audio file"));
    let threads: usize = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(stems::BACKGROUND_THREADS);
    let models: Vec<stems::Model> = match args.get(2).map(String::as_str) {
        Some("full") => vec![stems::Model::Full],
        Some("fast") => vec![stems::Model::Fast],
        _ => vec![stems::Model::Fast, stems::Model::Full],
    };
    blackbird_core::gpu::set_enabled(std::env::var("BLACKBIRD_GPU").as_deref() != Ok("0"));
    let ext = p.extension().and_then(|e| e.to_str()).map(str::to_string);
    let buf = decode::decode_progressive(Box::new(std::fs::File::open(&p)?), ext.as_deref(), None, Arc::new(AtomicBool::new(false)), |_| {})?;
    let secs = buf.decoded_frames() as f64 / buf.sample_rate as f64;
    println!("{:.0}s of audio, {threads} threads; before any model: {:.0} MB resident", secs, rss_mb().0);
    for model in models {
        if !model.ready() {
            if !download {
                println!("{}: not downloaded (add --download)", model.label());
                continue;
            }
            let t = Instant::now();
            stems::download_model(model, |_, _| {})?;
            println!("{}: downloaded {:.0} MB in {:.0}s", model.label(), model.bytes() as f64 / 1e6, t.elapsed().as_secs_f64());
        }
        reset_peak();
        let base = rss_mb().0;
        let t0 = Instant::now();
        let mut sep = stems::Separator::load(model, threads)?;
        let loaded = rss_mb().0;
        println!("{}: loaded on {} in {:.1}s (+{:.0} MB)", model.label(), sep.backend.label(), t0.elapsed().as_secs_f64(), loaded - base);
        let t1 = Instant::now();
        let cancel = AtomicBool::new(false);
        let id = format!("bench-{}-{}", model.name(), std::process::id());
        stems::separate(&mut sep, &id, &buf, || Some((0, false)), &cancel, |_| {}, |_, _| {})?;
        let el = t1.elapsed().as_secs_f64();
        let (now, peak) = rss_mb();
        drop(sep);
        stems::trim_memory();
        println!(
            "{}: separated {secs:.0}s of audio in {el:.1}s ({:.2}x real time, {:.2}x per thread); peak {:.0} MB resident (+{:.0} over the decoded track), {:.0} MB after unloading",
            model.label(),
            secs / el,
            secs / el / threads as f64,
            peak,
            peak - base,
            rss_mb().0,
        );
        let _ = now;
        let st = stems::Stems::open(&id).expect("cache opens");
        assert_eq!(st.model, model);
    }
    let (m, why, speed) = stems::auto_model();
    println!("Auto would pick {m:?} ({why:?}; full model measured at {speed:?}x real time with the background's threads)");
    Ok(())
}
