//! Offline track analysis: colour waveform, BPM + beat grid, and silence trimming.

use super::dsp::{Biquad, Coeffs};
use super::track::TrackBuffer;

/// Waveform resolution sent to the UI.
pub const WAVE_BINS_PER_SEC: usize = 100;
/// Onset envelope resolution used for tempo detection.
const ONSET_FPS: usize = 200;

#[derive(Debug, Clone)]
pub struct Analysis {
    pub bpm: Option<f64>,
    /// Time of the first beat (seconds). The grid is `beat_offset + n * 60/bpm`.
    pub beat_offset: f64,
    /// 4 bytes per bin: [peak, low, mid, high], WAVE_BINS_PER_SEC bins per second.
    pub waveform: Vec<u8>,
    /// First / last audible moment, for trimming silence when auto-mixing.
    pub intro_start: f64,
    pub outro_end: f64,
}

pub fn analyze(track: &TrackBuffer) -> Analysis {
    let fs = track.sample_rate as f32;
    let frames = track.decoded_frames();
    let sr = track.sample_rate as u64;
    // Exact rational bin mapping so the bin rates hold at any sample rate (44100/200 isn't an integer).
    let wave_of = |i: usize| (i as u64 * WAVE_BINS_PER_SEC as u64 / sr) as usize;
    let onset_of = |i: usize| (i as u64 * ONSET_FPS as u64 / sr) as usize;

    let mut lp = Biquad::new(Coeffs::lowpass(fs, 180.0, 0.707));
    let mut hp = Biquad::new(Coeffs::highpass(fs, 3500.0, 0.707));
    // Separate kick-emphasis filter for the onset detector.
    let mut kick = Biquad::new(Coeffs::lowpass(fs, 130.0, 0.707));

    let n_wave = if frames == 0 { 0 } else { wave_of(frames - 1) + 1 };
    let wave_bin = sr as f32 / WAVE_BINS_PER_SEC as f32;
    let mut peak = vec![0f32; n_wave];
    let mut e_low = vec![0f32; n_wave];
    let mut e_mid = vec![0f32; n_wave];
    let mut e_high = vec![0f32; n_wave];

    let n_onset = onset_of(frames);
    let mut o_low = vec![0f32; n_onset];
    let mut o_full = vec![0f32; n_onset];

    for i in 0..frames {
        let x = track.mono(i);
        let l = lp.process(0, x);
        let h = hp.process(0, x);
        let m = x - l - h;
        let k = kick.process(0, x);
        let w = wave_of(i);
        peak[w] = peak[w].max(x.abs());
        e_low[w] += l * l;
        e_mid[w] += m * m;
        e_high[w] += h * h;
        let o = onset_of(i);
        if o < n_onset {
            o_low[o] += k * k;
            o_full[o] += h * h + m * m * 0.5;
        }
    }

    // --- waveform bytes ---
    let rms = |v: &mut Vec<f32>| {
        for e in v.iter_mut() {
            *e = (*e / wave_bin).sqrt();
        }
    };
    rms(&mut e_low);
    rms(&mut e_mid);
    rms(&mut e_high);
    let norm = |v: &[f32]| {
        let m = percentile(v, 0.995).max(1e-6);
        1.0 / m
    };
    let (np, nl, nm, nh) = (norm(&peak), norm(&e_low), norm(&e_mid), norm(&e_high));
    let mut waveform = Vec::with_capacity(n_wave * 4);
    for i in 0..n_wave {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u8;
        waveform.extend_from_slice(&[q(peak[i] * np), q(e_low[i] * nl), q(e_mid[i] * nm), q(e_high[i] * nh)]);
    }

    // --- silence trim ---
    let threshold = 0.02; // ~ -34 dBFS
    let first = peak.iter().position(|&p| p > threshold).unwrap_or(0);
    let last = peak.iter().rposition(|&p| p > threshold).map(|i| i + 1).unwrap_or(n_wave);
    let intro_start = first as f64 / WAVE_BINS_PER_SEC as f64;
    let outro_end = (last as f64 / WAVE_BINS_PER_SEC as f64).min(frames as f64 / fs as f64);

    // --- tempo ---
    let onset = onset_envelope(&o_low, &o_full);
    let (bpm, beat_offset) = match detect_tempo(&onset, ONSET_FPS as f64) {
        Some((bpm, phase_frames)) => (Some(bpm), phase_frames / ONSET_FPS as f64),
        None => (None, 0.0),
    };

    Analysis { bpm, beat_offset, waveform, intro_start, outro_end }
}

fn percentile(v: &[f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s: Vec<f32> = v.to_vec();
    let k = ((s.len() - 1) as f32 * p) as usize;
    s.select_nth_unstable_by(k, |a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    s[k]
}

/// Half-wave rectified log-energy flux, weighted towards the kick band.
fn onset_envelope(low: &[f32], full: &[f32]) -> Vec<f32> {
    let n = low.len();
    let mut out = vec![0f32; n];
    let lg = |e: f32| (1.0 + 1000.0 * e).ln();
    for i in 1..n {
        let dl = (lg(low[i]) - lg(low[i - 1])).max(0.0);
        let df = (lg(full[i]) - lg(full[i - 1])).max(0.0);
        out[i] = dl + 0.5 * df;
    }
    // Remove slow trend so autocorrelation isn't dominated by loudness changes.
    let win = 50;
    let mut acc = 0f32;
    let mut smooth = vec![0f32; n];
    for i in 0..n {
        acc += out[i];
        if i >= win {
            acc -= out[i - win];
        }
        smooth[i] = acc / win.min(i + 1) as f32;
    }
    for i in 0..n {
        out[i] = (out[i] - smooth[i]).max(0.0);
    }
    out
}

/// Returns (bpm, first beat position in onset frames).
fn detect_tempo(onset: &[f32], fps: f64) -> Option<(f64, f64)> {
    // Need a reasonable chunk of audio to say anything.
    if onset.len() < (fps as usize) * 8 {
        return None;
    }
    // Use the middle of the track (up to 4 min) for the coarse estimate: intros/outros are often beatless.
    let n = onset.len();
    let span = n.min((fps as usize) * 240);
    let start = (n - span) / 2;
    let seg = &onset[start..start + span];

    let (min_bpm, max_bpm) = (60.0, 200.0);
    let min_lag = (60.0 * fps / max_bpm).floor() as usize;
    let max_lag = (60.0 * fps / min_bpm).ceil() as usize;
    let mut ac = vec![0f64; max_lag + 2];
    for lag in min_lag..=max_lag + 1 {
        let mut s = 0f64;
        for i in lag..seg.len() {
            s += (seg[i] * seg[i - lag]) as f64;
        }
        ac[lag] = s / (seg.len() - lag) as f64;
    }
    // Perceptual prior centred around 125 BPM; also reward lags whose double has energy (metrical support).
    let mut best = (0usize, f64::MIN);
    for lag in min_lag..=max_lag {
        let bpm = 60.0 * fps / lag as f64;
        let prior = (-0.5 * ((bpm / 125.0).log2() / 0.7).powi(2)).exp();
        let support = if lag * 2 < ac.len() { 0.5 * ac[lag * 2] } else { 0.0 };
        let score = (ac[lag] + support) * prior;
        if score > best.1 {
            best = (lag, score);
        }
    }
    if best.1 <= 0.0 {
        return None;
    }
    let coarse = 60.0 * fps / best.0 as f64;

    // Fine search over the whole track: the BPM whose beat grid best concentrates onsets in phase.
    let mut best_fine = (coarse, 0f64, 0f64); // bpm, score, phase
    let eval = |bpm: f64| -> (f64, f64) { phase_score(onset, 60.0 * fps / bpm) };
    let mut b = coarse * 0.97;
    while b <= coarse * 1.03 {
        let (score, phase) = eval(b);
        if score > best_fine.1 {
            best_fine = (b, score, phase);
        }
        b += 0.02;
    }
    // Polish around the winner.
    let centre = best_fine.0;
    let mut b = centre - 0.03;
    while b <= centre + 0.03 {
        let (score, phase) = eval(b);
        if score > best_fine.1 {
            best_fine = (b, score, phase);
        }
        b += 0.002;
    }
    // Most produced music sits on a whole BPM; snap if that grid fits about as well.
    let rounded = best_fine.0.round();
    let (rs, rp) = eval(rounded);
    if rs >= best_fine.1 * 0.97 {
        best_fine = (rounded, rs, rp);
    }
    Some((best_fine.0, best_fine.2))
}

/// Fold the onset envelope onto one beat period. Returns (peakiness, peak phase in frames).
fn phase_score(onset: &[f32], period: f64) -> (f64, f64) {
    const BINS: usize = 48;
    let mut hist = [0f64; BINS];
    let mut total = 0f64;
    for (i, &v) in onset.iter().enumerate() {
        if v <= 0.0 {
            continue;
        }
        let ph = (i as f64 / period).fract();
        hist[(ph * BINS as f64) as usize % BINS] += v as f64;
        total += v as f64;
    }
    if total <= 0.0 {
        return (0.0, 0.0);
    }
    let mut best = (0usize, 0f64);
    for b in 0..BINS {
        let s = hist[(b + BINS - 1) % BINS] * 0.5 + hist[b] + hist[(b + 1) % BINS] * 0.5;
        if s > best.1 {
            best = (b, s);
        }
    }
    let phase = (best.0 as f64 + 0.5) / BINS as f64 * period;
    (best.1 / total, phase)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn synth_track(bpm: f64, secs: f64, offset: f64) -> TrackBuffer {
        let sr = 44100u32;
        let n = (secs * sr as f64) as usize;
        let tb = TrackBuffer::new(sr, n, n, Arc::new(AtomicBool::new(false)));
        let period = 60.0 / bpm;
        let mut v = Vec::with_capacity(n * 2);
        let mut rng = 12345u32;
        for i in 0..n {
            let t = i as f64 / sr as f64;
            let since = if t >= offset { (t - offset) % period } else { 1e9 };
            // decaying 55 Hz kick on every beat + some hats noise
            let kick = if since < 0.15 { (std::f64::consts::TAU * 55.0 * since).sin() * (-since * 30.0).exp() } else { 0.0 };
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = ((rng >> 16) as f64 / 32768.0 - 1.0) * 0.03;
            let s = ((kick * 0.8 + noise) * 32767.0) as i16;
            v.push(s);
            v.push(s);
        }
        tb.push(&v);
        tb.finish();
        tb
    }

    #[test]
    fn detects_common_tempos() {
        for &bpm in &[90.0, 120.0, 128.0, 140.0, 174.0] {
            let tb = synth_track(bpm, 60.0, 0.3);
            let a = analyze(&tb);
            let got = a.bpm.expect("no bpm");
            assert!((got - bpm).abs() < 0.2, "expected {bpm}, got {got}");
            // beat offset should land on a kick (mod period)
            let period = 60.0 / bpm;
            let d = ((a.beat_offset - 0.3) / period).rem_euclid(1.0);
            let d = d.min(1.0 - d) * period;
            assert!(d < 0.02, "beat phase off by {d}s at {bpm}");
        }
    }
}
