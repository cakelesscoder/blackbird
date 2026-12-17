//! Dev tool: decode + analyse a file or URL and print what the engine would see.
//! cargo run --release --example probe -- <path-or-url> [ext]
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use blackbird_core::audio::{analysis, decode, net};
use symphonia::core::io::MediaSource;

fn main() -> anyhow::Result<()> {
    let arg = std::env::args().nth(1).expect("path or url");
    let ext = std::env::args().nth(2);
    let cancel = Arc::new(AtomicBool::new(false));
    let t0 = Instant::now();
    let src: Box<dyn MediaSource> = if arg.starts_with("http") {
        Box::new(net::open(&arg, cancel.clone())?)
    } else {
        Box::new(std::fs::File::open(&arg)?)
    };
    let mut first = None;
    let buf = decode::decode_progressive(src, ext.as_deref(), None, cancel, |_| first = Some(t0.elapsed()))?;
    let t_dec = t0.elapsed();
    let a = analysis::analyze(&buf, None);
    let t_an = t0.elapsed() - t_dec;
    println!(
        "ready {:?} | decoded {:.1}s @{}Hz in {:?} | analysis {:?} | bpm {:?} offset {:.3} intro {:.2} outro {:.2}",
        first.unwrap(), buf.length_secs(), buf.sample_rate, t_dec, t_an, a.bpm.map(|b| (b * 100.0).round() / 100.0), a.beat_offset, a.intro_start, a.outro_end
    );
    Ok(())
}
