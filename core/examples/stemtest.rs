//! Separate one file end to end through the app's stem code and report on the cache.
//! XDG_DATA_HOME=<dir with blackbird/models/...> [STEMS_MODEL=fast] cargo run --example stemtest -- <file>
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use blackbird_core::audio::{decode, stems};

fn main() -> anyhow::Result<()> {
    let p = std::path::PathBuf::from(std::env::args().nth(1).expect("file"));
    let ext = p.extension().and_then(|e| e.to_str()).map(str::to_string);
    let buf = decode::decode_progressive(Box::new(std::fs::File::open(&p)?), ext.as_deref(), None, Arc::new(AtomicBool::new(false)), |_| {})?;
    println!("decoded {:.1} s at {} Hz", buf.length_secs(), buf.sample_rate);
    let t = Instant::now();
    let cancel = AtomicBool::new(false);
    let mut last = 0.0;
    let tl = Instant::now();
    let model = if std::env::var("STEMS_MODEL").as_deref() == Ok("fast") { stems::Model::Fast } else { stems::Model::Full };
    let mut sep = stems::Separator::load(model, stems::default_threads())?;
    println!("model loaded in {:.1} s ({} threads)", tl.elapsed().as_secs_f64(), stems::default_threads());
    let first = std::cell::Cell::new(None::<f64>);
    let start: f64 = std::env::args().nth(2).and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let name = std::env::args().nth(3).unwrap_or_else(|| "stemtest".into());
    let ready_at = std::cell::Cell::new(None::<f64>);
    let live = std::cell::RefCell::new(None);
    stems::separate(&mut sep, &name, &buf, || Some(((start * 44100.0) as usize, false)), &cancel, |st| { *live.borrow_mut() = Some(st); }, |f, eta| {
        if ready_at.get().is_none() {
            if let Some(st) = live.borrow().as_ref() {
                if st.frame((start * 44100.0) as usize + 1000).is_some() { ready_at.set(Some(t.elapsed().as_secs_f64())); }
            }
        }
        if first.get().is_none() {
            first.set(Some(t.elapsed().as_secs_f64()));
        }
        if f - last >= 0.2 || f >= 1.0 {
            last = f;
            println!("  {:3.0}%  eta {:.0}s", f * 100.0, eta.unwrap_or(0.0));
        }
    })?;
    let el = t.elapsed().as_secs_f64();
    println!("separated in {el:.0} s ({:.2}x real time); first chunk done after {:.1} s; stems at the start point ({start:.0} s) usable after {:.1} s", el / buf.length_secs(), first.get().unwrap_or(0.0), ready_at.get().unwrap_or(f64::NAN));
    let st = stems::Stems::open(&name).expect("cache opens");
    println!("cache frames {} (expected {})", st.frames, (buf.length_secs() * 44100.0).round());
    // Smoothness at chunk joins: mean |step| of the vocal stem near joins vs everywhere.
    let stride = st.chunk_frames();
    let step = |i: usize| { let a = st.frame(i).unwrap()[0].0; let b = st.frame(i + 1).unwrap()[0].0; (a - b).abs() };
    let all: f32 = (0..st.frames - 1).step_by(7).map(step).sum::<f32>() / ((st.frames - 1) / 7) as f32;
    let mut joins = Vec::new();
    let mut k = stride;
    while k + 1 < st.frames {
        joins.push((k - 64..k + 64).map(step).sum::<f32>() / 128.0);
        k += stride;
    }
    println!("vocal |step| overall {all:.5}, around joins {:?}", joins.iter().map(|j| format!("{j:.5}")).collect::<Vec<_>>());
    let rms = |s: usize| { let v: f32 = (0..st.frames).step_by(11).map(|i| { let x = st.frame(i).unwrap()[s]; x.0 * x.0 }).sum(); (v / (st.frames / 11) as f32).sqrt() };
    println!("rms vocals {:.4} drums {:.4} bass {:.4}", rms(0), rms(1), rms(2));
    Ok(())
}
