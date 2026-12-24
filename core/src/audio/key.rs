//! Musical key detection: how much of each pitch class sounds (in two registers), matched
//! against fitted major / minor templates for all twelve tonics.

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

// Each pitch class's weight in a major and a minor key, tonic first, for the notes below
// middle C and for those from it up (the bass says more about the tonic; the third and the
// seventh, which tell major from minor, sit higher). Fitted on the 1159 confidently annotated
// tracks of the GiantSteps MTG key set; see scripts/key-tuning/README.md for how, and for the
// scores (held-out GiantSteps set, MIREX weighted: 51.9 with the Temperley profiles these
// replaced, 69.9 with these).
const MAJOR: [[f64; 12]; 2] = [
    [0.3253, -0.2491, -0.0999, -0.1424, 0.0679, -0.0663, -0.3487, 0.1598, -0.0710, -0.1377, -0.0713, -0.3598],
    [0.2850, -0.2990, 0.0813, -0.2980, 0.2878, -0.1545, -0.1939, 0.2860, -0.3528, 0.0025, -0.1817, -0.0121],
];
const MINOR: [[f64; 12]; 2] = [
    [0.2704, -0.2299, -0.2883, 0.0926, -0.0052, -0.2002, -0.2310, 0.2313, -0.0694, -0.3650, 0.0839, -0.2625],
    [0.3650, -0.4052, -0.0753, -0.0053, -0.0709, -0.1236, -0.3237, 0.3779, -0.3792, -0.2185, 0.0647, -0.3184],
];

/// The detector works at about this rate whatever the file's own: every `round(rate / this)`
/// samples are averaged into one. (It used to take every 4 for any file, so a 96 kHz file was
/// analysed at half the pitch resolution of a 44.1 kHz one and its bass piled up on A♯ and F,
/// where the coarse bins happened to fall: hi-res files got different keys from the same music.)
const WORK_RATE: f64 = 11025.0;
const N: usize = 4096;
const HOP: usize = 2048;
/// Notes counted, as MIDI numbers: E2 (82 Hz) to C7 (2.1 kHz). Lower, a semitone is narrower than
/// the analysis can tell apart, and kick drums land there.
const LOW: i64 = 40;
const HIGH: i64 = 96;
/// Middle C: where the low register ends and the high one starts.
const SPLIT: i64 = 60;

/// How much of each pitch class (C first) sounds in the track, below middle C and from it up.
pub fn registers(track: &TrackBuffer) -> [[f64; 12]; 2] {
    let frames = track.decoded_frames();
    let dec = ((track.sample_rate as f64 / WORK_RATE).round() as usize).max(1);
    let sr = track.sample_rate as f64 / dec as f64;
    // Decimate (box filter is enough below ~2 kHz, which is all we look at).
    let mono: Vec<f32> = (0..frames / dec)
        .map(|i| {
            let mut s = 0.0;
            for k in 0..dec {
                s += track.mono(i * dec + k);
            }
            s / dec as f32
        })
        .collect();
    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(N);
    let mut input = fft.make_input_vec();
    let mut spec = fft.make_output_vec();
    let window: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()).collect();
    // Bin -> (note, weight): full weight on the semitone, none half-way to the next one.
    let bin_hz = sr / N as f64;
    let map: Vec<(usize, usize, f64)> = (1..N / 2)
        .filter_map(|b| {
            let midi = 69.0 + 12.0 * (b as f64 * bin_hz / 440.0).log2();
            let note = midi.round();
            let w = 1.0 - (midi - note).abs() * 2.0;
            let note = note as i64;
            (w > 0.0 && (LOW..=HIGH).contains(&note)).then_some((b, (note - LOW) as usize, w))
        })
        .collect();
    const NOTES: usize = (HIGH - LOW + 1) as usize;
    let mut total = [0f64; NOTES];
    let mut start = 0;
    while start + N <= mono.len() {
        for i in 0..N {
            input[i] = mono[start + i] * window[i];
        }
        start += HOP;
        if fft.process(&mut input, &mut spec).is_err() {
            continue;
        }
        let mut c = [0f64; NOTES];
        for &(b, note, w) in &map {
            c[note] += spec[b].norm() as f64 * w;
        }
        // Every frame counts the same, loud or quiet.
        let norm = c.iter().map(|v| v * v).sum::<f64>().sqrt();
        if norm > 1e-6 {
            for k in 0..NOTES {
                total[k] += c[k] / norm;
            }
        }
    }
    let mut out = [[0f64; 12]; 2];
    for (k, v) in total.iter().enumerate() {
        let note = LOW + k as i64;
        out[usize::from(note >= SPLIT)][note.rem_euclid(12) as usize] += v;
    }
    out
}

/// A register's pitch classes as the templates expect them: shares of the whole, square-rooted
/// (so one loud note doesn't drown the rest), centred, at unit length. All zero when silent.
fn shaped(c: &[f64; 12]) -> [f64; 12] {
    let sum: f64 = c.iter().sum();
    if sum <= 0.0 {
        return [0.0; 12];
    }
    let mut x = c.map(|v| (v / sum).sqrt());
    let mean = x.iter().sum::<f64>() / 12.0;
    x.iter_mut().for_each(|v| *v -= mean);
    let len = x.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-12);
    x.map(|v| v / len)
}

pub fn detect(track: &TrackBuffer) -> Option<Key> {
    let r = registers(track);
    if r.iter().flatten().sum::<f64>() <= 0.0 {
        return None;
    }
    let x = [shaped(&r[0]), shaped(&r[1])];
    let mut best = (Key { tonic: 0, minor: false }, f64::MIN);
    for tonic in 0..12 {
        for (minor, prof) in [(false, &MAJOR), (true, &MINOR)] {
            let score: f64 = (0..2).map(|reg| (0..12).map(|i| x[reg][(i + tonic) % 12] * prof[reg][i]).sum::<f64>()).sum();
            if score > best.1 {
                best = (Key { tonic: tonic as u8, minor }, score);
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
