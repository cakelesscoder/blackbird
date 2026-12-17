//! Neural beat tracking with Beat This! (Foscarin, Schlüter & Widmer, ISMIR 2024; MIT code and
//! weights, JKU Linz), the `small0` checkpoint exported to ONNX and built into the program.
//!
//! It finds every beat and downbeat in a finished track. The tempo is read from the beats, and
//! the existing onset detector then fine-tunes it and places the grid (see `analysis`). Measured
//! on a 900-song sample of a real library against a 5-detector consensus (scripts/bpm-tuning):
//! the right tempo on 86.8% of held-out songs, against 82.1% for the onset detector alone, with
//! far fewer 3:2 and "slightly off" mistakes.
//!
//! Front end, exactly as the reference: 22 050 Hz mono (mean of the channels), STFT with
//! n_fft 1024 and hop 441 (50 frames/s), periodic Hann, centred with reflect padding, magnitude
//! / sqrt(1024), 128 slaney mel bands 30 Hz–11 kHz (torchaudio's matrix, shipped alongside),
//! then log1p(1000·x). The network sees 1500-frame (30 s) windows that overlap by 6 frames;
//! beats are logit maxima within ±3 frames above 0.

use std::sync::OnceLock;

use parking_lot::Mutex;

use super::track::TrackBuffer;
use crate::gpu::Backend;

const MODEL: &[u8] = include_bytes!("../../models/beat_this_small0.onnx");
const MEL: &[u8] = include_bytes!("../../models/beat_this_mel.f32");

pub const FPS: f64 = 50.0;
const SR: f64 = 22_050.0;
const N_FFT: usize = 1024;
const HOP: usize = 441;
const BINS: usize = N_FFT / 2 + 1;
const MELS: usize = 128;
const CHUNK: usize = 1500;
const BORDER: usize = 6;

#[derive(Debug, Clone, Default)]
pub struct Beats {
    /// Seconds.
    pub beats: Vec<f64>,
    pub downbeats: Vec<f64>,
}

struct Model {
    session: ort::session::Session,
    backend: Backend,
}

/// Loaded on first use and kept: one model for the whole app (analysis runs one track at a time).
fn model() -> anyhow::Result<&'static Mutex<Model>> {
    static M: OnceLock<Mutex<Model>> = OnceLock::new();
    static FAILED: OnceLock<String> = OnceLock::new();
    if let Some(m) = M.get() {
        return Ok(m);
    }
    if let Some(e) = FAILED.get() {
        anyhow::bail!("{e}");
    }
    let path = crate::config::data_dir().join("models").join("beat_this_small0.onnx");
    let load = || -> anyhow::Result<Model> {
        if std::fs::metadata(&path).map(|m| m.len() as usize).ok() != Some(MODEL.len()) {
            std::fs::create_dir_all(path.parent().unwrap())?;
            let tmp = path.with_extension("part");
            std::fs::write(&tmp, MODEL)?;
            std::fs::rename(&tmp, &path)?;
        }
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).div_ceil(2).clamp(1, 4);
        let (session, backend) = crate::gpu::open(&path, true, |b| {
            Ok(b.with_intra_threads(threads)?.with_intra_op_spinning(false)?.with_inter_op_spinning(false)?)
        })?;
        crate::gpu::record_beats(backend);
        Ok(Model { session, backend })
    };
    match load() {
        Ok(m) => Ok(M.get_or_init(|| Mutex::new(m))),
        Err(e) => {
            let msg = format!("couldn't load the beat tracker: {e}");
            let _ = FAILED.set(msg.clone());
            anyhow::bail!(msg)
        }
    }
}

/// Where the beat tracker runs, once it has been used.
pub fn backend() -> Option<Backend> {
    model().ok().map(|m| m.lock().backend)
}

/// Beats and downbeats of a fully decoded track.
pub fn track(track: &TrackBuffer) -> anyhow::Result<Beats> {
    let t0 = std::time::Instant::now();
    let audio = mono_22k(track);
    if audio.len() < SR as usize * 2 {
        anyhow::bail!("too short");
    }
    let t1 = std::time::Instant::now();
    let spect = log_mel(&audio);
    let t2 = std::time::Instant::now();
    let (beat, downbeat) = predict(&spect)?;
    if std::env::var_os("BLACKBIRD_BEATS_TIMING").is_some() {
        eprintln!("beats: resample {:.2}s, mel {:.2}s, network {:.2}s", (t1 - t0).as_secs_f64(), (t2 - t1).as_secs_f64(), t2.elapsed().as_secs_f64());
    }
    let beats = peaks(&beat);
    let mut downbeats = peaks(&downbeat);
    // Each downbeat onto its nearest beat, as the reference does.
    if !beats.is_empty() {
        for d in downbeats.iter_mut() {
            let i = beats.partition_point(|&b| b < *d);
            let near = [i.checked_sub(1), Some(i)].into_iter().flatten().filter(|&k| k < beats.len()).min_by(|&a, &b| (beats[a] - *d).abs().total_cmp(&(beats[b] - *d).abs()));
            if let Some(k) = near {
                *d = beats[k];
            }
        }
        downbeats.dedup();
    }
    Ok(Beats { beats, downbeats })
}

/// Mean of the channels at 22 050 Hz, through a Blackman-windowed sinc low-pass just under the
/// lower Nyquist (no aliasing into the top mel bands). The kernel is tabulated (512 steps per
/// sample, linearly interpolated), so this costs a few dozen multiply-adds per output sample.
fn mono_22k(track: &TrackBuffer) -> Vec<f32> {
    let n = track.decoded_frames();
    let sr = track.sample_rate as f64;
    if (sr - SR).abs() < 1e-9 {
        return (0..n).map(|i| track.mono(i)).collect();
    }
    let src: Vec<f32> = (0..n).map(|i| track.mono(i)).collect();
    let out_n = (n as f64 * SR / sr).floor() as usize;
    let cutoff = 0.5 * SR.min(sr) / sr * 0.94; // cycles per source sample
    const ZC: f64 = 16.0;
    const STEPS: usize = 512;
    let half = (ZC / (2.0 * cutoff)).ceil() as usize;
    // kernel(x) for x = 0..=half in 1/STEPS steps (it's symmetric).
    let table: Vec<f32> = (0..=half * STEPS + 1)
        .map(|i| {
            let x = i as f64 / STEPS as f64;
            let w = x / half as f64;
            if w >= 1.0 {
                return 0.0;
            }
            let t = 2.0 * cutoff * x;
            let sinc = if t < 1e-12 { 1.0 } else { (std::f64::consts::PI * t).sin() / (std::f64::consts::PI * t) };
            let a = std::f64::consts::PI * (w + 1.0);
            (2.0 * cutoff * sinc * (0.42 - 0.5 * a.cos() + 0.08 * (2.0 * a).cos())) as f32
        })
        .collect();
    let kernel = |x: f64| -> f32 {
        let f = x.abs() * STEPS as f64;
        let i = f as usize;
        if i + 1 >= table.len() {
            return 0.0;
        }
        let fr = (f - i as f64) as f32;
        table[i] + (table[i + 1] - table[i]) * fr
    };
    // Output j sits at source position j·M/L: only L different fractional offsets, so the
    // weights for each are worked out once (L = 1 for 44.1 kHz, 147 for 48 kHz).
    let (a, b) = (sr.round() as u64, SR as u64);
    let g = gcd(a, b);
    let (m, l) = (a / g, b / g);
    let taps = 2 * half;
    let phases: Vec<Vec<f32>> = (0..l)
        .map(|ph| {
            let frac = ((ph * m) % l) as f64 / l as f64;
            (0..taps).map(|t| kernel(t as f64 - (half as f64 - 1.0) - frac)).collect()
        })
        .collect();
    let mut out = Vec::with_capacity(out_n);
    for j in 0..out_n as u64 {
        let c = (j * m / l) as isize;
        let w = &phases[(j % l) as usize];
        let base = c - half as isize + 1;
        let mut acc = 0f32;
        if base >= 0 && (base as usize + taps) <= n {
            let s = &src[base as usize..base as usize + taps];
            for (x, k) in s.iter().zip(w) {
                acc += x * k;
            }
        } else {
            for (t, k) in w.iter().enumerate() {
                let i = base + t as isize;
                if i >= 0 && (i as usize) < n {
                    acc += src[i as usize] * k;
                }
            }
        }
        out.push(acc);
    }
    out
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

fn mel_matrix() -> &'static [f32] {
    static M: OnceLock<Vec<f32>> = OnceLock::new();
    M.get_or_init(|| MEL.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

/// [frames][128] log-mel spectrogram.
fn log_mel(x: &[f32]) -> Vec<[f32; MELS]> {
    use realfft::RealFftPlanner;
    let pad = N_FFT / 2;
    let n = x.len();
    // Reflect padding (torch.stft center=True).
    let at = |i: isize| -> f32 {
        let mut i = i;
        if i < 0 {
            i = -i;
        }
        if i as usize >= n {
            i = 2 * (n as isize - 1) - i;
        }
        x[i.clamp(0, n as isize - 1) as usize]
    };
    let frames = 1 + n / HOP;
    let window: Vec<f32> = (0..N_FFT).map(|k| (0.5 - 0.5 * (std::f64::consts::TAU * k as f64 / N_FFT as f64).cos()) as f32).collect();
    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(N_FFT);
    let mut buf = fft.make_input_vec();
    let mut spec = fft.make_output_vec();
    let fb = mel_matrix();
    let norm = 1.0 / (N_FFT as f32).sqrt();
    let mut mag = [0f32; BINS];
    let mut out = Vec::with_capacity(frames);
    for f in 0..frames {
        let start = (f * HOP) as isize - pad as isize;
        for k in 0..N_FFT {
            buf[k] = at(start + k as isize) * window[k];
        }
        fft.process(&mut buf, &mut spec).expect("fft");
        for (m, c) in mag.iter_mut().zip(&spec) {
            *m = c.norm() * norm;
        }
        let mut row = [0f32; MELS];
        for (b, &m) in mag.iter().enumerate() {
            if m == 0.0 {
                continue;
            }
            let w = &fb[b * MELS..(b + 1) * MELS];
            for (r, &wv) in row.iter_mut().zip(w) {
                *r += m * wv;
            }
        }
        for r in row.iter_mut() {
            *r = (1000.0 * *r).ln_1p();
        }
        out.push(row);
    }
    out
}

/// Network logits for every frame (`split_piece` / `aggregate_prediction`, keep_first).
fn predict(spect: &[[f32; MELS]]) -> anyhow::Result<(Vec<f32>, Vec<f32>)> {
    use ort::value::Tensor;
    let n = spect.len();
    let step = CHUNK - 2 * BORDER;
    let mut starts: Vec<isize> = (0..).map(|i| i * step as isize - BORDER as isize).take_while(|&s| s < n as isize - BORDER as isize).collect();
    if n > step {
        *starts.last_mut().unwrap() = n as isize - (CHUNK - BORDER) as isize;
    }
    let mut beat = vec![-1000f32; n];
    let mut down = vec![-1000f32; n];
    let m = model()?;
    let mut m = m.lock();
    // keep_first: later windows only fill what earlier ones didn't.
    for &s in starts.iter().rev() {
        let mut input = vec![0f32; CHUNK * MELS];
        for t in 0..CHUNK {
            let i = s + t as isize;
            if i >= 0 && (i as usize) < n {
                input[t * MELS..(t + 1) * MELS].copy_from_slice(&spect[i as usize]);
            }
        }
        let tensor = Tensor::from_array(([1usize, CHUNK, MELS], input))?;
        let outputs = m.session.run(ort::inputs!["spect" => tensor])?;
        let b = outputs["beat"].try_extract_tensor::<f32>()?.1.to_vec();
        let d = outputs["downbeat"].try_extract_tensor::<f32>()?.1.to_vec();
        for t in BORDER..CHUNK - BORDER {
            let i = s + t as isize;
            if i >= 0 && (i as usize) < n {
                beat[i as usize] = b[t];
                down[i as usize] = d[t];
            }
        }
    }
    Ok((beat, down))
}

/// Logit maxima within ±3 frames above 0, adjacent ones merged, in seconds.
fn peaks(logits: &[f32]) -> Vec<f64> {
    let n = logits.len();
    let mut frames = Vec::new();
    for i in 0..n {
        let v = logits[i];
        if v <= 0.0 {
            continue;
        }
        let lo = i.saturating_sub(3);
        let hi = (i + 3).min(n - 1);
        if logits[lo..=hi].iter().all(|&w| w <= v) {
            frames.push(i);
        }
    }
    let mut out = Vec::new();
    let mut it = frames.into_iter();
    if let Some(first) = it.next() {
        let (mut p, mut c) = (first as f64, 1.0);
        for q in it {
            let q = q as f64;
            if q - p <= 1.0 {
                c += 1.0;
                p += (q - p) / c;
            } else {
                out.push(p);
                p = q;
                c = 1.0;
            }
        }
        out.push(p);
    }
    out.into_iter().map(|f| f / FPS).collect()
}

/// Tempo the beats keep. The most common beat-to-beat interval first (each interval votes for
/// tempos within 3% of its own, so beats that land on alternating 20 ms frames still agree), then
/// the precise value from 8-beat spans of steady beats around it: frame rounding shrinks
/// eightfold, and skipped or doubled beats don't count.
pub fn tempo(beats: &[f64]) -> Option<f64> {
    if beats.len() < 8 {
        return None;
    }
    let ivals: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).collect();
    let mut hist = [0f64; 400]; // 40..240 BPM in half-BPM bins
    for &d in &ivals {
        if !(0.25..1.5).contains(&d) {
            continue;
        }
        let v = 60.0 / d;
        for (i, h) in hist.iter_mut().enumerate() {
            let c = 40.0 + i as f64 * 0.5 + 0.25;
            let r = (c / v - 1.0).abs();
            if r < 0.03 {
                *h += 1.0 - r / 0.03;
            }
        }
    }
    let (bin, &peak) = hist.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
    if peak <= 0.0 {
        return None;
    }
    let centre = 40.0 + bin as f64 * 0.5 + 0.25;
    let period = 60.0 / centre;
    let steady = |d: f64| (d / period - 1.0).abs() < 0.08;
    const SPAN: usize = 8;
    let mut spans: Vec<f64> = (0..ivals.len().saturating_sub(SPAN - 1))
        .filter(|&i| ivals[i..i + SPAN].iter().all(|&d| steady(d)))
        .map(|i| (beats[i + SPAN] - beats[i]) / SPAN as f64)
        .collect();
    if spans.len() < 4 {
        spans = ivals.into_iter().filter(|&d| steady(d)).collect();
    }
    if spans.is_empty() {
        return None;
    }
    spans.sort_by(f64::total_cmp);
    let m = spans.len() / 2;
    let med = if spans.len() % 2 == 1 { spans[m] } else { 0.5 * (spans[m - 1] + spans[m]) };
    Some(60.0 / med)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempo_from_beats() {
        let beats: Vec<f64> = (0..100).map(|i| 0.3 + i as f64 * 60.0 / 123.0).collect();
        assert!((tempo(&beats).unwrap() - 123.0).abs() < 0.01);
        // A few missed beats don't move it.
        let gappy: Vec<f64> = beats.iter().enumerate().filter(|(i, _)| i % 9 != 4).map(|(_, &b)| b).collect();
        assert!((tempo(&gappy).unwrap() - 123.0).abs() < 0.01);
        // On 20 ms frames 128 BPM alternates 460 and 480 ms intervals; the spans still find 128.
        let framed: Vec<f64> = (0..100).map(|i| ((0.3 + i as f64 * 60.0 / 128.0) * FPS).round() / FPS).collect();
        assert!((tempo(&framed).unwrap() - 128.0).abs() < 0.1, "{:?}", tempo(&framed));
    }

    #[test]
    fn peak_picking_merges_neighbours() {
        let mut l = vec![-5f32; 200];
        l[50] = 2.0;
        l[51] = 2.0; // a flat top: one beat between them
        l[120] = 1.0;
        l[122] = -1.0;
        let p = peaks(&l);
        assert_eq!(p.len(), 2);
        assert!((p[0] - 50.5 / FPS).abs() < 1e-9);
        assert!((p[1] - 120.0 / FPS).abs() < 1e-9);
    }
}
#[cfg(test)]
mod gpu_probe {
    #[test]
    #[ignore]
    fn runs_through_the_program_jumps() {
        let n = 44100 * 40;
        let tb = crate::audio::track::TrackBuffer::new(44100, n, n, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let v: Vec<i16> = (0..n * 2).map(|i| if (i / 2) % 22050 < 2000 { ((i as f32 * 0.01).sin() * 20000.0) as i16 } else { 0 }).collect();
        tb.push(&v);
        tb.finish();
        let _ = super::track(&tb);
        eprintln!("PROBE backend: {:?}", super::backend());
    }
}
