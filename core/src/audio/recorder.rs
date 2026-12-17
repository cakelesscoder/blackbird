//! Record the master output to a WAV file. The audio thread only pushes into a
//! lock-free ring buffer; a writer thread does the file I/O.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};

pub struct Recording {
    pub path: PathBuf,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<anyhow::Result<u64>>>,
}

pub fn recordings_dir() -> PathBuf {
    crate::config::music_dir().parent().map(|p| p.join("Blackbird Recordings")).unwrap_or_else(|| PathBuf::from("Blackbird Recordings"))
}

/// Start recording at `rate` Hz stereo. Returns the producer for the audio thread.
pub fn start(rate: u32) -> anyhow::Result<(Recording, Producer<f32>)> {
    let dir = recordings_dir();
    std::fs::create_dir_all(&dir)?;
    let name = chrono::Local::now().format("Blackbird mix %Y-%m-%d %H-%M-%S.wav").to_string();
    let path = dir.join(name);
    // ~4 s of headroom so a slow disk never makes the audio thread drop samples.
    let (prod, cons) = RingBuffer::<f32>::new(rate as usize * 2 * 4);
    let spec = hound::WavSpec { channels: 2, sample_rate: rate, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
    let writer = hound::WavWriter::create(&path, spec)?;
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let handle = std::thread::Builder::new().name("recorder".into()).spawn(move || writer_loop(writer, cons, s))?;
    Ok((Recording { path, stop, handle: Some(handle) }, prod))
}

fn writer_loop(mut w: hound::WavWriter<std::io::BufWriter<std::fs::File>>, mut cons: Consumer<f32>, stop: Arc<AtomicBool>) -> anyhow::Result<u64> {
    const FULL: f32 = 8_388_607.0;
    let mut written = 0u64;
    loop {
        let n = cons.slots();
        if n > 0 {
            let chunk = cons.read_chunk(n)?;
            let (a, b) = chunk.as_slices();
            for &x in a.iter().chain(b) {
                w.write_sample((x.clamp(-1.0, 1.0) * FULL) as i32)?;
            }
            written += n as u64;
            chunk.commit_all();
        } else if stop.load(Ordering::Acquire) {
            break;
        } else {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    w.finalize()?;
    Ok(written / 2)
}

impl Recording {
    /// Stop and finalise. Returns (path, frames written).
    pub fn finish(mut self) -> anyhow::Result<(PathBuf, u64)> {
        self.stop.store(true, Ordering::Release);
        let frames = match self.handle.take() {
            Some(h) => h.join().map_err(|_| anyhow::anyhow!("recorder thread panicked"))??,
            None => 0,
        };
        Ok((self.path.clone(), frames))
    }
}
