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
    /// Only part of the track has been analysed so far (it's still loading).
    /// BPM/grid are provisional, the key is unknown and `outro_end` isn't real yet.
    pub partial: bool,
    /// Seconds of audio covered by this analysis.
    pub covered: f64,
}

/// `genre` (from tags) only nudges the octave choice where convention is clear.
pub fn analyze(track: &TrackBuffer, genre: Option<&str>) -> Analysis {
    let mut a = Analyzer::new(track.sample_rate);
    while !a.feed(track, usize::MAX) {}
    a.result(track, genre, true)
}

/// A previous complete detection for the same track (cached per song).
#[derive(Debug, Clone, Copy)]
pub struct Known {
    pub bpm: Option<f64>,
    pub offset: f64,
    pub key: Option<super::key::Key>,
}

/// Streaming analysis: feed it as the decoder fills the buffer and take
/// provisional results at any point. The final result (after the whole track
/// has been fed) is identical to [`analyze`].
pub struct Analyzer {
    sr: u64,
    lp: Biquad,
    hp: Biquad,
    /// Source frames consumed by the waveform pass.
    wave_frames: usize,
    peak: Vec<f32>,
    e_low: Vec<f32>,
    e_mid: Vec<f32>,
    e_high: Vec<f32>,
    onset: tempo::OnsetStream,
}

impl Analyzer {
    pub fn new(sample_rate: u32) -> Self {
        let fs = sample_rate as f32;
        Self {
            sr: sample_rate as u64,
            lp: Biquad::new(Coeffs::lowpass(fs, 180.0, 0.707)),
            hp: Biquad::new(Coeffs::highpass(fs, 3500.0, 0.707)),
            wave_frames: 0,
            peak: Vec::new(),
            e_low: Vec::new(),
            e_mid: Vec::new(),
            e_high: Vec::new(),
            onset: tempo::OnsetStream::new(sample_rate),
        }
    }

    /// Seconds of audio fully analysed (both passes).
    pub fn covered_secs(&self) -> f64 {
        let w = self.wave_frames as f64 / self.sr as f64;
        let o = self.onset.len() as f64 / ONSET_FPS as f64;
        w.min(o)
    }

    /// Everything decoded so far has been analysed and the track is finished.
    pub fn complete(&self, track: &TrackBuffer) -> bool {
        self.onset.is_complete() && track.is_done() && self.wave_frames >= track.decoded_frames()
    }

    /// Analyse up to `max_frames` more source frames of the decoded audio.
    /// Returns true once caught up with the decoder.
    pub fn feed(&mut self, track: &TrackBuffer, max_frames: usize) -> bool {
        let frames = track.decoded_frames();
        let sr = self.sr;
        let wave_of = |i: usize| (i as u64 * WAVE_BINS_PER_SEC as u64 / sr) as usize;
        let end = frames.min(self.wave_frames.saturating_add(max_frames));
        if end > self.wave_frames {
            let need = wave_of(end - 1) + 1;
            for v in [&mut self.peak, &mut self.e_low, &mut self.e_mid, &mut self.e_high] {
                if v.len() < need {
                    v.resize(need, 0.0);
                }
            }
            for i in self.wave_frames..end {
                let x = track.mono(i);
                let l = self.lp.process(0, x);
                let h = self.hp.process(0, x);
                let m = x - l - h;
                let w = wave_of(i);
                self.peak[w] = self.peak[w].max(x.abs());
                self.e_low[w] += l * l;
                self.e_mid[w] += m * m;
                self.e_high[w] += h * h;
            }
            self.wave_frames = end;
        }
        // Onset frames are 1/ONSET_FPS s apart: budget the same amount of audio.
        let onset_budget = (max_frames as u64).saturating_mul(ONSET_FPS as u64) / sr;
        let onset_caught_up = self.onset.feed(track, onset_budget.max(1) as usize);
        onset_caught_up && self.wave_frames >= track.decoded_frames()
    }

    /// Current results. `with_key` runs key detection (needs the whole track to be
    /// meaningful and costs a second or so, so only do it at the end). `known`
    /// is a cached detection for this exact track: tempo/key estimation is skipped.
    pub fn result(&self, track: &TrackBuffer, genre: Option<&str>, with_key: bool) -> Analysis {
        self.result_known(track, genre, with_key, None)
    }

    pub fn result_known(&self, track: &TrackBuffer, genre: Option<&str>, with_key: bool, known: Option<&Known>) -> Analysis {
        let frames = self.wave_frames;
        let fs = self.sr as f32;
        let n_wave = if frames == 0 { 0 } else { ((frames as u64 - 1) * WAVE_BINS_PER_SEC as u64 / self.sr) as usize + 1 };
        let wave_bin = self.sr as f32 / WAVE_BINS_PER_SEC as f32;
        let peak = &self.peak[..n_wave];
        let rms = |v: &[f32]| -> Vec<f32> { v[..n_wave].iter().map(|e| (e / wave_bin).sqrt()).collect() };
        let (e_low, e_mid, e_high) = (rms(&self.e_low), rms(&self.e_mid), rms(&self.e_high));

        // --- waveform bytes ---
        let norm = |v: &[f32]| {
            let m = percentile(v, 0.995).max(1e-6);
            1.0 / m
        };
        let (np, nl, nm, nh) = (norm(peak), norm(&e_low), norm(&e_mid), norm(&e_high));
        let mut waveform = Vec::with_capacity(n_wave * 4);
        for i in 0..n_wave {
            let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u8;
            waveform.extend_from_slice(&[q(peak[i] * np), q(e_low[i] * nl), q(e_mid[i] * nm), q(e_high[i] * nh)]);
        }

        // --- silence trim ---
        let partial = !self.complete(track);
        let threshold = 0.02; // ~ -34 dBFS
        let first = peak.iter().position(|&p| p > threshold).unwrap_or(0);
        let last = peak.iter().rposition(|&p| p > threshold).map(|i| i + 1).unwrap_or(n_wave);
        let intro_start = first as f64 / WAVE_BINS_PER_SEC as f64;
        let covered = frames as f64 / fs as f64;
        let outro_end = if partial { covered } else { (last as f64 / WAVE_BINS_PER_SEC as f64).min(covered) };

        // --- tempo ---
        let onset = self.onset.envelope();
        // The neural beat tracker needs the whole track: while it's still loading (and if the
        // tracker can't run) the onset detector alone gives a provisional tempo.
        let tracked = match known {
            None if with_key && !partial => match super::beats::track(track) {
                Ok(b) => tempo::from_beats(&onset, &b, genre),
                Err(e) => {
                    eprintln!("blackbird: beat tracking failed: {e}");
                    None
                }
            },
            _ => None,
        };
        let (bpm, beat_offset) = match (known, tracked) {
            (Some(k), _) => (k.bpm, k.offset),
            (None, Some((bpm, offset))) => (Some(bpm), offset),
            (None, None) => match tempo::estimate(&onset).map(|(b, p)| tempo::octave(&onset, b, p, genre)) {
                Some((bpm, phase_frames)) => (Some(bpm), phase_frames / ONSET_FPS as f64),
                None => (None, 0.0),
            },
        };

        let key = match known {
            Some(k) => k.key,
            None if with_key => super::key::detect(track),
            None => None,
        };
        Analysis {
            bpm,
            detected_bpm: bpm,
            detected_offset: beat_offset,
            key,
            onset,
            beat_offset,
            waveform,
            intro_start,
            outro_end,
            partial,
            covered: self.covered_secs(),
        }
    }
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
        // (played, genre tag, counted): past 155 a tempo is read as half-time unless the genre
        // really runs that fast.
        for &(played, genre, bpm) in &[(90.0, None, 90.0), (120.0, None, 120.0), (128.0, None, 128.0), (140.0, None, 140.0), (174.0, Some("Drum And Bass"), 174.0), (174.0, None, 87.0), (174.0, Some("Electronic"), 87.0)] {
            let tb = synth_track(played, 60.0, 0.3);
            let a = analyze(&tb, genre);
            assert!(!a.partial);
            let got = a.bpm.expect("no bpm");
            assert!((got - bpm).abs() < 0.2, "{played} BPM ({genre:?}): expected {bpm}, got {got}");
            // beat offset should land on a kick: any kick, when the kicks come twice a counted beat
            let period = 60.0 / bpm;
            let kick = 60.0 / played;
            let d = ((a.beat_offset - 0.3) / kick).rem_euclid(1.0);
            let d = d.min(1.0 - d) * kick;
            assert!(d < 0.02, "beat phase off by {d}s at {bpm} (period {period})");
        }
    }

    /// Feeding a track in small pieces while it "decodes" ends up exactly where
    /// a one-shot analysis does, and gives a usable BPM long before the end.
    #[test]
    fn streaming_matches_one_shot() {
        let full = synth_track(126.0, 45.0, 0.2);
        let once = analyze(&full, None);
        let sr = full.sample_rate as usize;
        let n = full.decoded_frames();
        let tb = TrackBuffer::new(full.sample_rate, n, n, Arc::new(AtomicBool::new(false)));
        let mut az = Analyzer::new(full.sample_rate);
        let mut early = None;
        let chunk = sr / 3;
        let mut i = 0;
        while i < n {
            let j = (i + chunk).min(n);
            let mut v = Vec::with_capacity((j - i) * 2);
            for k in i..j {
                let (l, r) = full.frame(k);
                v.push((l * 32768.0).round() as i16);
                v.push((r * 32768.0).round() as i16);
            }
            tb.push(&v);
            i = j;
            if i == n {
                tb.finish();
            }
            az.feed(&tb, sr / 2);
            if early.is_none() && az.covered_secs() >= 10.0 {
                early = Some(az.result(&tb, None, false));
            }
        }
        while !az.feed(&tb, usize::MAX) {}
        let early = early.unwrap();
        assert!(early.partial);
        assert!((early.bpm.unwrap() - 126.0).abs() < 0.3, "early bpm {:?}", early.bpm);
        let fin = az.result(&tb, None, true);
        assert!(!fin.partial);
        assert_eq!(fin.bpm, once.bpm);
        assert_eq!(fin.beat_offset, once.beat_offset);
        assert_eq!(fin.waveform, once.waveform);
        assert_eq!(fin.onset, once.onset);
        assert_eq!(fin.outro_end, once.outro_end);
    }
}
