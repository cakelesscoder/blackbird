//! Offline track analysis: colour waveform, BPM + beat grid, and silence trimming.

use super::dsp::{Biquad, Coeffs};
use super::tempo::{self, ONSET_FPS};
use super::track::TrackBuffer;

/// Waveform resolution sent to the UI.
pub const WAVE_BINS_PER_SEC: usize = 100;

#[derive(Debug, Clone)]
pub struct Analysis {
    pub bpm: Option<f64>,
    /// What the detector found (bpm may be a user correction).
    pub detected_bpm: Option<f64>,
    /// Detected first-beat time, for "reset grid".
    pub detected_offset: f64,
    pub key: Option<super::key::Key>,
    /// Onset envelope (tempo::ONSET_FPS), kept so a corrected BPM can be re-phased.
    pub onset: Vec<f32>,
    /// Time of the first beat (seconds). The grid is `beat_offset + n * 60/bpm`.
    pub beat_offset: f64,
    /// 4 bytes per bin: [peak, low, mid, high], WAVE_BINS_PER_SEC bins per second.
    pub waveform: Vec<u8>,
    /// First / last audible moment, for trimming silence when auto-mixing.
    pub intro_start: f64,
    pub outro_end: f64,
}

/// `genre` (from tags) only nudges the octave choice where convention is clear.
pub fn analyze(track: &TrackBuffer, genre: Option<&str>) -> Analysis {
    let fs = track.sample_rate as f32;
    let frames = track.decoded_frames();
    let sr = track.sample_rate as u64;
    // Exact rational bin mapping so the bin rates hold at any sample rate (44100/200 isn't an integer).
    let wave_of = |i: usize| (i as u64 * WAVE_BINS_PER_SEC as u64 / sr) as usize;

    let mut lp = Biquad::new(Coeffs::lowpass(fs, 180.0, 0.707));
    let mut hp = Biquad::new(Coeffs::highpass(fs, 3500.0, 0.707));

    let n_wave = if frames == 0 { 0 } else { wave_of(frames - 1) + 1 };
    let wave_bin = sr as f32 / WAVE_BINS_PER_SEC as f32;
    let mut peak = vec![0f32; n_wave];
    let mut e_low = vec![0f32; n_wave];
    let mut e_mid = vec![0f32; n_wave];
    let mut e_high = vec![0f32; n_wave];


    for i in 0..frames {
        let x = track.mono(i);
        let l = lp.process(0, x);
        let h = hp.process(0, x);
        let m = x - l - h;
        let w = wave_of(i);
        peak[w] = peak[w].max(x.abs());
        e_low[w] += l * l;
        e_mid[w] += m * m;
        e_high[w] += h * h;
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
    let onset = tempo::onset_strength(track);
    let (bpm, beat_offset) = match tempo::estimate(&onset).map(|(b, p)| tempo::genre_octave(&onset, b, p, genre)) {
        Some((bpm, phase_frames)) => (Some(bpm), phase_frames / ONSET_FPS as f64),
        None => (None, 0.0),
    };

    let key = super::key::detect(track);
    Analysis { bpm, detected_bpm: bpm, detected_offset: beat_offset, key, onset, beat_offset, waveform, intro_start, outro_end }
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
            let a = analyze(&tb, None);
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
