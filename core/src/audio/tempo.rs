//! Tempo + beat-phase estimation.
//!
//! 1. Onset strength: log-magnitude spectral flux (STFT, 1024-pt Hann, 200 fps).
//! 2. Coarse tempo (after Percival & Tzanetakis 2014): for overlapping ~8 s windows,
//!    a generalised autocorrelation (|X|^0.5) with harmonic enhancement proposes
//!    candidate periods, each scored by cross-correlating pulse trains against the
//!    onset signal. Window winners vote into a tempo histogram.
//! 3. Fine tempo + phase: fold the whole track's onsets onto candidate periods
//!    near the coarse estimate and keep the one whose beats line up best.

use realfft::RealFftPlanner;

use super::track::TrackBuffer;

pub const ONSET_FPS: usize = 200;
const FFT_N: usize = 1024;
const MIN_BPM: f64 = 70.0;
const MAX_BPM: f64 = 210.0;
/// Final answers are folded into this octave (DJ-friendly range).
const FOLD_LO: f64 = 78.0;
const FOLD_HI: f64 = 180.0;

/// Spectral-flux onset strength at exactly ONSET_FPS frames per second.
pub fn onset_strength(track: &TrackBuffer) -> Vec<f32> {
    let mut s = OnsetStream::new(track.sample_rate);
    s.feed(track, usize::MAX);
    s.envelope()
}

/// Incremental onset detector: computes spectral flux as audio arrives, so a
/// track can be analysed while it is still downloading. Once the track is fully
/// decoded and fed, [`OnsetStream::envelope`] is identical to a one-shot pass.
pub struct OnsetStream {
    sr: usize,
    fft: std::sync::Arc<dyn realfft::RealToComplex<f32>>,
    input: Vec<f32>,
    spec: Vec<realfft::num_complex::Complex<f32>>,
    scratch: Vec<realfft::num_complex::Complex<f32>>,
    window: Vec<f32>,
    max_bin: usize,
    prev: Vec<f32>,
    /// Raw flux per onset frame computed so far.
    raw: Vec<f32>,
    /// All frames computed (track finished and fed to the end).
    complete: bool,
}

impl OnsetStream {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate as usize;
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_N);
        let input = fft.make_input_vec();
        let spec = fft.make_output_vec();
        let scratch = fft.make_scratch_vec();
        let window: Vec<f32> = (0..FFT_N)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / FFT_N as f32).cos())
            .collect();
        // Ignore the very top of the spectrum (noise, encoder lowpass shelf).
        let max_bin = ((11000.0 / (sr as f32 / 2.0)) * (FFT_N / 2) as f32).min((FFT_N / 2) as f32) as usize;
        Self { sr, fft, input, spec, scratch, window, max_bin, prev: vec![0f32; max_bin], raw: Vec::new(), complete: false }
    }

    /// Onset frames computed so far.
    pub fn len(&self) -> usize {
        self.raw.len()
    }

    pub fn is_complete(&self) -> bool {
        self.complete
    }

    /// Compute up to `max_new` more onset frames from whatever has been decoded.
    /// Returns true when it has caught up with the decoder.
    pub fn feed(&mut self, track: &TrackBuffer, max_new: usize) -> bool {
        if self.complete {
            return true;
        }
        let sr = self.sr;
        // Snapshot `done` before `decoded` so a frame count read after it is final.
        let done = track.is_done();
        let frames = track.decoded_frames();
        let n_total = (frames as u64 * ONSET_FPS as u64 / sr as u64) as usize;
        let norm = 2.0 / FFT_N as f32;
        let mut budget = max_new;
        loop {
            let k = self.raw.len();
            if k >= n_total {
                if done {
                    self.complete = true;
                }
                return true;
            }
            let centre = (k as u64 * sr as u64 / ONSET_FPS as u64) as isize;
            let start = centre - (FFT_N / 2) as isize;
            // Every sample this window reads must be decoded (or past the true end).
            if !done && start + FFT_N as isize > frames as isize {
                return true;
            }
            if budget == 0 {
                return false;
            }
            budget -= 1;
            for i in 0..FFT_N {
                let j = start + i as isize;
                self.input[i] = if j >= 0 && (j as usize) < frames { track.mono(j as usize) * self.window[i] } else { 0.0 };
            }
            let mut flux = 0f32;
            if self.fft.process_with_scratch(&mut self.input, &mut self.spec, &mut self.scratch).is_ok() {
                for b in 1..self.max_bin {
                    let m = self.spec[b].norm() * norm;
                    let c = (1.0 + 1000.0 * m).ln();
                    let d = c - self.prev[b];
                    if d > 0.0 {
                        flux += d;
                    }
                    self.prev[b] = c;
                }
            }
            self.raw.push(flux);
        }
    }

    /// The processed onset envelope (smoothed, baseline removed) for what's been computed.
    pub fn envelope(&self) -> Vec<f32> {
        let n_out = self.raw.len();
        if n_out < 2 {
            return Vec::new();
        }
        let mut out = self.raw.clone();
        out[0] = 0.0;
        // Light smoothing, then remove the slowly varying baseline.
        let mut sm = vec![0f32; n_out];
        for i in 0..n_out {
            let a = out[i.saturating_sub(1)];
            let c = out[(i + 1).min(n_out - 1)];
            sm[i] = 0.25 * a + 0.5 * out[i] + 0.25 * c;
        }
        let win = ONSET_FPS / 2;
        let mut acc = 0f64;
        let mut res = vec![0f32; n_out];
        for i in 0..n_out {
            acc += sm[i] as f64;
            if i >= win {
                acc -= sm[i - win] as f64;
            }
            let mean = acc / win.min(i + 1) as f64;
            res[i] = (sm[i] as f64 - mean).max(0.0) as f32;
        }
        res
    }
}

/// Returns (bpm, phase in onset frames of the first beat).
pub fn estimate(onset: &[f32]) -> Option<(f64, f64)> {
    let fps = ONSET_FPS as f64;
    if onset.len() < ONSET_FPS * 6 {
        return None;
    }
    let coarse = fold(coarse_tempo(onset, fps)?);
    Some(fine(onset, coarse))
}

/// Fine search over the whole track within ±1.5% of `around`. Returns (bpm, phase in frames).
fn fine(onset: &[f32], around: f64) -> (f64, f64) {
    let fps = ONSET_FPS as f64;
    let mut best = (around, 0f64, 0f64);
    let try_bpm = |bpm: f64, best: &mut (f64, f64, f64)| {
        let (score, phase) = phase_score(onset, 60.0 * fps / bpm);
        if score > best.1 {
            *best = (bpm, score, phase);
        }
    };
    let mut b = around * 0.985;
    while b <= around * 1.015 {
        try_bpm(b, &mut best);
        b += 0.02;
    }
    let centre = best.0;
    let mut b = centre - 0.03;
    while b <= centre + 0.03 {
        try_bpm(b, &mut best);
        b += 0.002;
    }
    // Most produced music sits on a whole BPM; snap when that grid fits about as well.
    let rounded = best.0.round();
    let (rs, rp) = phase_score(onset, 60.0 * fps / rounded);
    if rs >= best.1 * 0.97 {
        best = (rounded, rs, rp);
    }
    (best.0, best.2)
}

fn fold(mut bpm: f64) -> f64 {
    while bpm < FOLD_LO {
        bpm *= 2.0;
    }
    while bpm >= FOLD_HI {
        bpm /= 2.0;
    }
    bpm
}

fn coarse_tempo(onset: &[f32], fps: f64) -> Option<f64> {
    let win = (8.0 * fps) as usize;
    let hop = (2.0 * fps) as usize;
    let n = onset.len();
    let win = win.min(n);
    let fft_n = (2 * win).next_power_of_two();
    let mut planner = RealFftPlanner::<f32>::new();
    let fwd = planner.plan_fft_forward(fft_n);
    let inv = planner.plan_fft_inverse(fft_n);
    let mut buf = fwd.make_input_vec();
    let mut spec = fwd.make_output_vec();
    let mut acf = inv.make_output_vec();

    let lag_min = (60.0 * fps / MAX_BPM).floor() as usize;
    let lag_max = (60.0 * fps / MIN_BPM).ceil() as usize;
    // Tempo histogram, 0.5 BPM bins.
    let bins = ((MAX_BPM * 2.0) as usize) + 2;
    let mut hist = vec![0f64; bins];

    let mut start = 0;
    loop {
        let seg = &onset[start..start + win];
        let mean = seg.iter().map(|&v| v as f64).sum::<f64>() / win as f64;
        let energy: f64 = seg.iter().map(|&v| (v as f64 - mean).powi(2)).sum();
        if energy > 1e-9 {
            for (i, v) in buf.iter_mut().enumerate() {
                *v = if i < win { (seg[i] as f64 - mean) as f32 } else { 0.0 };
            }
            if fwd.process(&mut buf, &mut spec).is_ok() {
                for c in spec.iter_mut() {
                    let m = c.norm().sqrt();
                    *c = realfft::num_complex::Complex::new(m, 0.0);
                }
                if inv.process(&mut spec, &mut acf).is_ok() {
                    if let Some((bpm, weight)) = best_in_window(seg, &acf, lag_min, lag_max, fps) {
                        let centre = bpm * 2.0;
                        // Gaussian vote, sigma = 1 BPM.
                        for (bi, h) in hist.iter_mut().enumerate() {
                            let d = (bi as f64 - centre) / 2.0;
                            if d.abs() < 4.0 {
                                *h += weight * (-0.5 * d * d).exp();
                            }
                        }
                    }
                }
            }
        }
        if start + win >= n {
            break;
        }
        start = (start + hop).min(n - win);
    }
    let (bi, &v) = hist.iter().enumerate().max_by(|a, b| a.1.partial_cmp(b.1).unwrap())?;
    if v <= 0.0 {
        return None;
    }
    Some(bi as f64 / 2.0)
}

/// Pick this window's most convincing beat period. Returns (bpm, confidence).
fn best_in_window(seg: &[f32], acf: &[f32], lag_min: usize, lag_max: usize, fps: f64) -> Option<(f64, f64)> {
    let at = |l: usize| -> f64 { acf.get(l).copied().unwrap_or(0.0) as f64 };
    // Harmonically enhanced ACF: a true beat period also correlates at 2x and 4x.
    let enh: Vec<f64> = (0..=lag_max + 1).map(|l| at(l) + at(2 * l) + at(4 * l)).collect();
    let mut peaks: Vec<(usize, f64)> = (lag_min.max(1)..=lag_max)
        .filter(|&l| enh[l] > enh[l - 1] && enh[l] >= enh[l + 1] && enh[l] > 0.0)
        .map(|l| (l, enh[l]))
        .collect();
    peaks.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    peaks.truncate(10);
    if peaks.is_empty() {
        return None;
    }
    // Score each candidate by how strongly a pulse train at that period lines up with onsets.
    let mut scored: Vec<(f64, f64, f64)> = Vec::new(); // (lag, max, var)
    for &(l, _) in &peaks {
        // sub-sample peak position
        let (y0, y1, y2) = (enh[l - 1], enh[l], enh[l + 1]);
        let denom = y0 - 2.0 * y1 + y2;
        let lag = if denom.abs() > 1e-12 { l as f64 + 0.5 * (y0 - y2) / denom } else { l as f64 };
        let phases = lag.round() as usize;
        let mut vals = Vec::with_capacity(phases);
        for ph in 0..phases {
            let mut s = 0f64;
            let mut k = 0usize;
            loop {
                let pos = ph as f64 + k as f64 * lag;
                let i = pos.round() as usize;
                if i >= seg.len() {
                    break;
                }
                // Beat pulses plus weaker pulses at 2x and 4x the period (bars).
                s += seg[i] as f64;
                k += 1;
            }
            // Sum, not mean: a long period gets fewer pulses and must not look sharper for it.
            vals.push(s);
            let _ = k;
        }
        let mx = vals.iter().cloned().fold(0.0, f64::max);
        let mean = vals.iter().sum::<f64>() / vals.len() as f64;
        let var = vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / vals.len() as f64;
        scored.push((lag, mx, var));
    }
    let smax: f64 = scored.iter().map(|s| s.1).sum::<f64>().max(1e-12);
    let svar: f64 = scored.iter().map(|s| s.2).sum::<f64>().max(1e-12);
    let best = scored
        .iter()
        .map(|&(lag, m, v)| (lag, m / smax + v / svar))
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap())?;
    Some((60.0 * fps / best.0, best.1))
}

/// Beat offset (seconds) that best fits a given BPM.
pub fn phase_for(onset: &[f32], bpm: f64) -> f64 {
    phase_score(onset, 60.0 * ONSET_FPS as f64 / bpm).1 / ONSET_FPS as f64
}

/// Fold onsets onto one beat period. Returns (peakiness, peak phase in frames).
pub fn phase_score(onset: &[f32], period: f64) -> (f64, f64) {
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

/// Above this a tempo is usually a double-counted half-time feel (an 85 BPM groove read as
/// 170), unless the genre is one that really runs that fast. Measured on a 500-song library
/// against a reference tempo model: octave agreement went from 72% (fold only, plus a hip-hop
/// rule) to 82%, and the result is flat anywhere between 152 and 160.
pub const HALF_TIME_ABOVE: f64 = 155.0;

fn genre_has(genre: Option<&str>, words: &[&str]) -> bool {
    let Some(g) = genre.map(|g| g.to_lowercase()) else { return false };
    words.iter().any(|w| g.contains(w))
}

/// Genres that are genuinely counted fast (drum & bass at 170, punk, hardcore, thrash…).
fn fast_genre(genre: Option<&str>) -> bool {
    genre_has(genre, &[
        "drum", "dnb", "jungle", "neurofunk", "punk", "hardcore", "metalcore", "thrash", "speed metal", "grind",
        "breakbeat", "gabber", "ska", "psytrance", "hardstyle", "death metal", "black metal",
    ])
}

/// Genres counted at double the felt pulse even when that reads under 100 (drum & bass at 170
/// over an 85 half-time groove).
fn double_genre(genre: Option<&str>) -> bool {
    genre_has(genre, &["drum and bass", "drum & bass", "drum n bass", "dnb", "jungle", "neurofunk"])
}

/// What to multiply a folded tempo (78..180) by to count it the usual way: 0.5, 1 or 2.
pub fn octave_factor(bpm: f64, genre: Option<&str>) -> f64 {
    if bpm >= HALF_TIME_ABOVE && !fast_genre(genre) {
        0.5
    } else if bpm < 100.0 && double_genre(genre) {
        2.0
    } else {
        1.0
    }
}

/// Fold an older detector's answer back into 78..180, the range [`octave_factor`] decides from.
pub fn fold_tempo(bpm: f64) -> f64 {
    fold(bpm)
}

/// Count the tempo the usual way (see [`octave_factor`]). Halving keeps whichever alternate
/// beat carries more onsets (the kick and snare rather than the off-beats) as the grid.
pub fn octave(onset: &[f32], bpm: f64, phase: f64, genre: Option<&str>) -> (f64, f64) {
    let f = octave_factor(bpm, genre);
    if f > 1.0 {
        return (bpm * 2.0, phase);
    }
    if f < 1.0 {
        let period = 60.0 * ONSET_FPS as f64 / bpm;
        let strength = |start: f64| {
            let mut s = 0.0;
            let mut pos = start;
            while (pos as usize) < onset.len() {
                let c = pos.round() as isize;
                s += (c - 3..=c + 3).filter(|&i| i >= 0 && (i as usize) < onset.len()).map(|i| onset[i as usize] as f64).fold(0.0, f64::max);
                pos += 2.0 * period;
            }
            s
        };
        let p = if strength(phase) >= strength(phase + period) { phase } else { phase + period };
        return (bpm / 2.0, p);
    }
    (bpm, phase)
}

/// With the neural tracker's beats the octave is clearer, so halving starts higher: picked on the
/// tuning half of the scripts/bpm-tuning sample (flat from 166 to 172).
pub const BEATS_HALF_TIME_ABOVE: f64 = 168.0;

/// Tempo and grid from neural beat tracking (`beats`). The tempo comes from the beats, counted
/// the usual way (as [`octave_factor`], halving from [`BEATS_HALF_TIME_ABOVE`]); the onset
/// envelope then fine-tunes it to a hundredth of a BPM. The grid sits on the tracked beats, and
/// its first beat is moved onto a downbeat so bar and phrase counts line up with the music.
/// Returns (bpm, offset of a bar-1 beat in seconds).
pub fn from_beats(onset: &[f32], beats: &super::beats::Beats, genre: Option<&str>) -> Option<(f64, f64)> {
    let raw = super::beats::tempo(&beats.beats)?;
    let mut t = fold(raw);
    if t >= BEATS_HALF_TIME_ABOVE && !fast_genre(genre) {
        t /= 2.0;
    } else if t < 100.0 && double_genre(genre) {
        t *= 2.0;
    }
    let bpm = if onset.len() >= ONSET_FPS * 6 { fine(onset, t).0 } else { t };
    let period = 60.0 / bpm;
    // The tracker's own beat period at the precise tempo (a power of two away).
    let ratio = (raw / bpm).log2().round().exp2();
    let own = period / ratio;
    // Where its beats fall within that period (circular mean).
    let (mut sx, mut sy) = (0.0, 0.0);
    for &b in &beats.beats {
        let a = std::f64::consts::TAU * (b / own).fract();
        sx += a.cos();
        sy += a.sin();
    }
    let phase = (sy.atan2(sx) / std::f64::consts::TAU).rem_euclid(1.0) * own;
    let near = |grid0: f64, step: f64, t: f64| ((t - grid0) / step - ((t - grid0) / step).round()).abs() * step < 0.07;
    let count = |grid0: f64, step: f64| beats.downbeats.iter().filter(|&&d| near(grid0, step, d)).count();
    // Counting slower than the tracker: which of its beats are ours. The one more downbeats fall
    // on, or failing that the one with more onsets (the kick and snare, not the off-beats).
    let mut start = phase;
    if ratio > 1.0 {
        let strength = |p: f64| -> f64 {
            let mut s = 0.0;
            let mut x = p;
            while ((x * ONSET_FPS as f64) as usize) < onset.len() {
                s += onset[(x * ONSET_FPS as f64) as usize] as f64;
                x += period;
            }
            s
        };
        start = (0..ratio as usize)
            .map(|j| phase + j as f64 * own)
            .max_by(|&a, &b| (count(a, period), strength(a)).partial_cmp(&(count(b, period), strength(b))).unwrap())
            .unwrap_or(phase);
    }
    // Bar 1: the beat of the four the downbeats land on most.
    let bar = 4.0 * period;
    let k = (0..4).max_by_key(|&k| (count(start + k as f64 * period, bar), std::cmp::Reverse(k))).unwrap_or(0);
    Some((bpm, (start + k as f64 * period).rem_euclid(bar)))
}
