//! Musical key detection: chromagram -> correlation with key profiles.

use realfft::RealFftPlanner;

use super::track::TrackBuffer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    /// Tonic pitch class, 0 = C.
    pub tonic: u8,
    pub minor: bool,
}

impl Key {
    /// Camelot wheel number (1..=12); letter is A for minor, B for major.
    pub fn camelot(&self) -> u8 {
        let p = if self.minor { (self.tonic + 3) % 12 } else { self.tonic } as u32;
        (((7 * p) % 12 + 7) % 12 + 1) as u8
    }
}

// Temperley (Kostka-Payne) profiles: less biased towards the tonic than
// Krumhansl-Kessler, which suits pop/rock chord vocabularies better.
const MAJOR: [f64; 12] = [0.748, 0.060, 0.488, 0.082, 0.670, 0.460, 0.096, 0.715, 0.104, 0.366, 0.057, 0.400];
const MINOR: [f64; 12] = [0.712, 0.084, 0.474, 0.618, 0.049, 0.460, 0.105, 0.747, 0.404, 0.067, 0.133, 0.330];

const DECIMATE: usize = 4;
const N: usize = 4096;
const HOP: usize = 2048;

pub fn chroma(track: &TrackBuffer) -> [f64; 12] {
    let frames = track.decoded_frames();
    let sr = track.sample_rate as f64 / DECIMATE as f64;
    // Decimate (box filter is enough below ~2 kHz, which is all we look at).
    let mono: Vec<f32> = (0..frames / DECIMATE)
        .map(|i| {
            let mut s = 0.0;
            for k in 0..DECIMATE {
                s += track.mono(i * DECIMATE + k);
            }
            s / DECIMATE as f32
        })
        .collect();
    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(N);
    let mut input = fft.make_input_vec();
    let mut spec = fft.make_output_vec();
    let window: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()).collect();
    // Precompute bin -> pitch class (only 55 Hz .. 2 kHz is musically useful here).
    let bin_hz = sr / N as f64;
    let map: Vec<(usize, usize, f64)> = (1..N / 2)
        .filter_map(|b| {
            let f = b as f64 * bin_hz;
            if !(55.0..=2000.0).contains(&f) {
                return None;
            }
            let midi = 69.0 + 12.0 * (f / 440.0).log2();
            let pc = (midi.round() as i64).rem_euclid(12) as usize;
            // Down-weight bins that sit between semitones.
            let w = 1.0 - (midi - midi.round()).abs() * 1.6;
            (w > 0.0).then_some((b, pc, w))
        })
        .collect();
    let mut total = [0f64; 12];
    let mut start = 0;
    while start + N <= mono.len() {
        for i in 0..N {
            input[i] = mono[start + i] * window[i];
        }
        start += HOP;
        if fft.process(&mut input, &mut spec).is_err() {
            continue;
        }
        let mut c = [0f64; 12];
        for &(b, pc, w) in &map {
            c[pc] += spec[b].norm() as f64 * w;
        }
        let norm = c.iter().map(|v| v * v).sum::<f64>().sqrt();
        if norm > 1e-6 {
            for k in 0..12 {
                total[k] += c[k] / norm;
            }
        }
    }
    total
}

fn correlate(a: &[f64; 12], b: &[f64; 12], rot: usize) -> f64 {
    let ma = a.iter().sum::<f64>() / 12.0;
    let mb = b.iter().sum::<f64>() / 12.0;
    let (mut num, mut da, mut db) = (0.0, 0.0, 0.0);
    for i in 0..12 {
        let x = a[(i + rot) % 12] - ma;
        let y = b[i] - mb;
        num += x * y;
        da += x * x;
        db += y * y;
    }
    num / (da.sqrt() * db.sqrt()).max(1e-12)
}

pub fn detect(track: &TrackBuffer) -> Option<Key> {
    let c = chroma(track);
    if c.iter().sum::<f64>() <= 0.0 {
        return None;
    }
    let mut best = (Key { tonic: 0, minor: false }, f64::MIN);
    for tonic in 0..12 {
        for (minor, prof) in [(false, &MAJOR), (true, &MINOR)] {
            let r = correlate(&c, prof, tonic);
            if r > best.1 {
                best = (Key { tonic: tonic as u8, minor }, r);
            }
        }
    }
    Some(best.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    #[test]
    fn camelot_numbers() {
        assert_eq!(Key { tonic: 0, minor: false }.camelot(), 8); // C = 8B
        assert_eq!(Key { tonic: 9, minor: true }.camelot(), 8); // Am = 8A
        assert_eq!(Key { tonic: 7, minor: false }.camelot(), 9); // G = 9B
        assert_eq!(Key { tonic: 5, minor: false }.camelot(), 7); // F = 7B
        assert_eq!(Key { tonic: 4, minor: true }.camelot(), 9); // Em = 9A
    }

    #[test]
    fn detects_a_triad_progression() {
        // I-IV-V-I in G major as sine chords.
        let sr = 44100u32;
        let secs = 16.0;
        let n = (secs * sr as f64) as usize;
        let tb = TrackBuffer::new(sr, n, n, Arc::new(AtomicBool::new(false)));
        let midi = |m: f64| 440.0 * 2f64.powf((m - 69.0) / 12.0);
        let chords = [[55.0, 59.0, 62.0], [60.0, 64.0, 67.0], [62.0, 66.0, 69.0], [55.0, 59.0, 62.0]];
        let mut v = Vec::with_capacity(n * 2);
        for i in 0..n {
            let t = i as f64 / sr as f64;
            let ch = &chords[((t / 4.0) as usize).min(3)];
            let s: f64 = ch.iter().map(|&m| (std::f64::consts::TAU * midi(m) * t).sin()).sum::<f64>() / 4.0;
            let x = (s * 20000.0) as i16;
            v.push(x);
            v.push(x);
        }
        tb.push(&v);
        tb.finish();
        let k = detect(&tb).unwrap();
        assert_eq!(k, Key { tonic: 7, minor: false }, "got {k:?}");
    }
}
