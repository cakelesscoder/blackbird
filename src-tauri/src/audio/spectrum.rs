//! Real-time spectrum of the master output for the visualiser (runs on the
//! conductor thread at ~30 Hz, never in the audio callback).

use std::sync::Arc;

use realfft::{RealFftPlanner, RealToComplex};

use super::engine::VIZ_N;

pub const BANDS: usize = 64;

pub struct Spectrum {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    input: Vec<f32>,
    out: Vec<realfft::num_complex::Complex<f32>>,
    /// FFT bin edges for each band.
    edges: Vec<(usize, usize)>,
}

impl Spectrum {
    pub fn new(sample_rate: u32) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(VIZ_N);
        let window = (0..VIZ_N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / VIZ_N as f32).cos()).collect();
        let input = fft.make_input_vec();
        let out = fft.make_output_vec();
        let bin_hz = sample_rate as f32 / VIZ_N as f32;
        let (lo, hi) = (35.0f32, 16000.0f32);
        let edges = (0..BANDS)
            .map(|b| {
                let f0 = lo * (hi / lo).powf(b as f32 / BANDS as f32);
                let f1 = lo * (hi / lo).powf((b + 1) as f32 / BANDS as f32);
                let a = (f0 / bin_hz).floor().max(1.0) as usize;
                let z = ((f1 / bin_hz).ceil() as usize).max(a + 1).min(VIZ_N / 2);
                (a, z)
            })
            .collect();
        Self { fft, window, input, out, edges }
    }

    pub fn compute(&mut self, samples: &[f32; VIZ_N]) -> Vec<u8> {
        for i in 0..VIZ_N {
            self.input[i] = samples[i] * self.window[i];
        }
        if self.fft.process(&mut self.input, &mut self.out).is_err() {
            return vec![0; BANDS];
        }
        let norm = 2.0 / VIZ_N as f32;
        self.edges
            .iter()
            .enumerate()
            .map(|(b, &(a, z))| {
                let mut peak = 0f32;
                for k in a..z {
                    peak = peak.max(self.out[k].norm() * norm);
                }
                // Tilt up the highs a little (music falls off ~3-4.5 dB/oct) so the display looks even.
                let tilt = 1.0 + 3.0 * (b as f32 / BANDS as f32);
                let db = 20.0 * (peak * tilt).max(1e-6).log10();
                (((db + 72.0) / 66.0).clamp(0.0, 1.0) * 255.0) as u8
            })
            .collect()
    }
}

/// A trigger-aligned oscilloscope trace: starts at a rising zero crossing so the
/// picture stands still on steady tones, 256 points covering ~21 ms at 48 kHz.
pub fn scope(samples: &[f32; VIZ_N]) -> Vec<i8> {
    const SPAN: usize = 1024;
    const POINTS: usize = 256;
    let mut start = 0;
    for i in 1..(VIZ_N - SPAN) {
        if samples[i - 1] <= 0.0 && samples[i] > 0.0 {
            start = i;
            break;
        }
    }
    let peak = samples.iter().fold(0f32, |m, x| m.max(x.abs())).max(0.05);
    let gain = 0.9 / peak;
    (0..POINTS)
        .map(|p| {
            let i = start + p * SPAN / POINTS;
            (samples[i] * gain * 127.0).clamp(-127.0, 127.0) as i8
        })
        .collect()
}
