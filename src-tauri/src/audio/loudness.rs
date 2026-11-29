//! Integrated loudness (EBU R128 / ITU-R BS.1770) for volume normalisation.

use super::dsp::{Biquad, Coeffs};
use super::track::TrackBuffer;

/// Normalisation target (LUFS): where today's club and pop masters sit after a few dB off
/// (most land around -9), so quiet, dynamic tracks are lifted to meet them rather than
/// everything dropping to the level of the quietest. The master limiter catches their peaks.
pub const TARGET_LUFS: f64 = -12.0;
/// How far a track may be lifted past its own sample peak (6 dB): brief transients over full
/// scale are held by the master limiter; more than this would start to squash the music.
const PEAK_HEADROOM: f32 = 2.0;
/// ReplayGain 2.0 reference level.
const RG_REFERENCE_LUFS: f64 = -18.0;

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Loudness {
    pub lufs: f64,
    /// Sample peak (linear, 0..1+).
    pub peak: f32,
}

/// K-weighting: high-shelf (+4 dB @ ~1.68 kHz) then the RLB high-pass (~38 Hz).
fn k_filters(fs: f32) -> (Biquad, Biquad) {
    (Biquad::new(Coeffs::shelf(fs, 1681.97, 3.99984, true)), Biquad::new(Coeffs::highpass(fs, 38.135, 0.5003)))
}

pub fn measure(track: &TrackBuffer) -> Option<Loudness> {
    let fs = track.sample_rate as f32;
    let frames = track.decoded_frames();
    let sub = (track.sample_rate as usize / 10).max(1); // 100 ms
    if frames < sub * 4 {
        return None;
    }
    let (mut shelf, mut hp) = k_filters(fs);
    let mut sub_ms = Vec::with_capacity(frames / sub + 1);
    let mut acc = 0f64;
    let mut n = 0usize;
    let mut peak = 0f32;
    for i in 0..frames {
        let (l, r) = track.frame(i);
        peak = peak.max(l.abs()).max(r.abs());
        let kl = hp.process(0, shelf.process(0, l));
        let kr = hp.process(1, shelf.process(1, r));
        acc += (kl * kl + kr * kr) as f64;
        n += 1;
        if n == sub {
            sub_ms.push(acc / sub as f64);
            acc = 0.0;
            n = 0;
        }
    }
    // 400 ms blocks with 75 % overlap = mean of 4 consecutive 100 ms sub-blocks.
    let blocks: Vec<f64> = sub_ms.windows(4).map(|w| w.iter().sum::<f64>() / 4.0).collect();
    let lufs_of = |z: f64| -0.691 + 10.0 * z.max(1e-12).log10();
    let abs_gated: Vec<f64> = blocks.into_iter().filter(|&z| lufs_of(z) > -70.0).collect();
    if abs_gated.is_empty() {
        return None;
    }
    let rel_threshold = lufs_of(abs_gated.iter().sum::<f64>() / abs_gated.len() as f64) - 10.0;
    let gated: Vec<f64> = abs_gated.into_iter().filter(|&z| lufs_of(z) > rel_threshold).collect();
    if gated.is_empty() {
        return None;
    }
    Some(Loudness { lufs: lufs_of(gated.iter().sum::<f64>() / gated.len() as f64), peak })
}

/// Linear gain to bring a track to the target. Boosts stop where its peaks would go more than
/// `PEAK_HEADROOM` over full scale (the limiter holds what's over); cuts are never limited.
pub fn gain_for(lufs: f64, peak: f32) -> f32 {
    let db = (TARGET_LUFS - lufs).clamp(-15.0, 9.0);
    let mut g = 10f64.powf(db / 20.0) as f32;
    if peak > 0.0 && g > 1.0 {
        g = g.min((PEAK_HEADROOM / peak).max(1.0));
    }
    g
}

/// Convert a ReplayGain tag (dB relative to -18 LUFS) to an equivalent loudness.
pub fn lufs_from_replaygain(gain_db: f64) -> f64 {
    RG_REFERENCE_LUFS - gain_db
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn sine(db: f64, secs: f64) -> TrackBuffer {
        let sr = 48000u32;
        let n = (secs * sr as f64) as usize;
        let tb = TrackBuffer::new(sr, n, n, Arc::new(AtomicBool::new(false)));
        let amp = 10f64.powf(db / 20.0);
        let mut v = Vec::with_capacity(n * 2);
        for i in 0..n {
            let s = ((i as f64 * std::f64::consts::TAU * 1000.0 / sr as f64).sin() * amp * 32767.0) as i16;
            v.push(s);
            v.push(s);
        }
        tb.push(&v);
        tb.finish();
        tb
    }

    #[test]
    fn full_scale_1k_stereo_sine_is_about_0_lufs() {
        // BS.1770: a 0 dBFS ~1 kHz sine reads -3.01 LUFS per channel, so ~0 LUFS in both.
        let l = measure(&sine(0.0, 5.0)).unwrap();
        assert!(l.lufs.abs() < 0.5, "got {}", l.lufs);
        let quiet = measure(&sine(-20.0, 5.0)).unwrap();
        assert!(((l.lufs - quiet.lufs) - 20.0).abs() < 0.3);
    }

    #[test]
    fn gain_hits_target_and_respects_peak() {
        let g = gain_for(-20.0, 0.1);
        assert!((20.0 * (g as f64).log10() - 8.0).abs() < 0.01);
        let g = gain_for(-30.0, 0.9); // wants +18 dB (capped at +9) but the peak caps it
        assert!(g * 0.9 <= PEAK_HEADROOM + 1e-6);
        // A typical case: a dynamic -18 LUFS track peaking at full scale still comes up 6 dB.
        let g = gain_for(-18.0, 1.0);
        assert!((20.0 * (g as f64).log10() - 6.0).abs() < 0.05);
        // Loud masters come down regardless of their peak.
        let g = gain_for(-8.0, 1.0);
        assert!((20.0 * (g as f64).log10() + 4.0).abs() < 0.01);
    }
}
