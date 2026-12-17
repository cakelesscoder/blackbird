//! Print the Auto DJ structure cues for every audio file in a folder.
//! cargo run --release --example cues -- <dir>
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use blackbird_core::audio::{analysis, decode, structure};

fn mmss(t: f64) -> String {
    format!("{}:{:04.1}", (t / 60.0) as u32, t % 60.0)
}

fn main() -> anyhow::Result<()> {
    let dir = std::env::args().nth(1).expect("dir");
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let ext = p.extension().and_then(|e| e.to_str()).map(str::to_string);
        let name = p.file_stem().unwrap().to_string_lossy().to_string();
        let buf = decode::decode_progressive(Box::new(std::fs::File::open(&p)?), ext.as_deref(), None, Arc::new(AtomicBool::new(false)), |_| {})?;
        let a = analysis::analyze(&buf, None);
        let f = |t: Option<f64>| t.map(mmss).unwrap_or_else(|| "-".into());
        match structure::cues(&a) {
            Some(c) => println!(
                "{name:32} {:6.1} BPM  beat-in {:>7}  drop {:>7}  outro {:>7}  end {}  phrases from {}",
                a.bpm.unwrap_or(0.0), f(c.beat_in), f(c.drop), f(c.outro), mmss(c.end), c.phrases.first().map(|t| mmss(*t)).unwrap_or_default()
            ),
            None => println!("{name:32} no cues"),
        }
    }
    Ok(())
}
