//! Check beat grids against the kick drum: fold low-band energy rises by the
//! detected beat phase. A good grid peaks near phase 0 (the kick on the beat).
//! cargo run --release --example gridcheck -- <dir>
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use blackbird_core::audio::analysis::{self, WAVE_BINS_PER_SEC};
use blackbird_core::audio::decode;

fn main() -> anyhow::Result<()> {
    let dir = std::env::args().nth(1).expect("dir");
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let ext = p.extension().and_then(|e| e.to_str()).map(str::to_string);
        let name = p.file_stem().unwrap().to_string_lossy().to_string();
        let buf = decode::decode_progressive(Box::new(std::fs::File::open(&p)?), ext.as_deref(), None, Arc::new(AtomicBool::new(false)), |_| {})?;
        let a = analysis::analyze(&buf, None);
        let Some(bpm) = a.bpm else { println!("{name:28} no bpm"); continue };
        let n = a.waveform.len() / 4;
        let low: Vec<f32> = (0..n).map(|i| a.waveform[i * 4 + 1] as f32).collect();
        const B: usize = 16;
        let mut hist = [0f32; B];
        for i in 1..n {
            let rise = (low[i] - low[i - 1]).max(0.0);
            let t = i as f64 / WAVE_BINS_PER_SEC as f64;
            let ph = ((t - a.beat_offset) * bpm / 60.0).rem_euclid(1.0);
            hist[((ph * B as f64) as usize).min(B - 1)] += rise;
        }
        let mean = hist.iter().sum::<f32>() / B as f32;
        let (best, peak) = hist.iter().enumerate().fold((0, 0f32), |m, (i, &v)| if v > m.1 { (i, v) } else { m });
        let ph = best as f64 / B as f64;
        let off_ms = (if ph > 0.5 { ph - 1.0 } else { ph }) * 60000.0 / bpm;
        let bar: String = hist.iter().map(|v| " ▁▂▃▄▅▆▇█".chars().nth(((v / peak) * 8.0) as usize).unwrap()).collect();
        println!("{name:28} {bpm:6.2} BPM  kick peak at phase {ph:.3} ({off_ms:+5.0} ms)  contrast {:.1}  |{bar}|", peak / mean);
    }
    Ok(())
}
