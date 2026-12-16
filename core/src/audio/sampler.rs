//! Sampler pads: one-shots and beat-locked loops that layer over the decks.
//!
//! Loop pads don't keep their own clock: every sample their position is derived
//! from the live deck's beat grid, so any number of them stay locked together
//! and to the music (they even follow scratching).

use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// Pads per bank, and banks (switched in the UI; a controller's 8 pads play the shown bank).
pub const BANK_PADS: usize = 8;
pub const BANKS: usize = 4;
pub const PADS: usize = BANK_PADS * BANKS;

pub struct Sample {
    /// Interleaved stereo.
    pub data: Vec<f32>,
    pub rate: u32,
}

impl Sample {
    pub fn frames(&self) -> usize {
        self.data.len() / 2
    }

    /// Peak level per bin across the whole sample (0..255), for the trim display.
    pub fn peaks(&self, bins: usize) -> Vec<u8> {
        let n = self.frames();
        let mut out = vec![0u8; bins];
        if n == 0 {
            return out;
        }
        let max = self.data.iter().fold(0f32, |a, &b| a.max(b.abs())).max(1e-6);
        for (k, o) in out.iter_mut().enumerate() {
            let (a, b) = (k * n / bins, ((k + 1) * n / bins).max(k * n / bins + 1).min(n));
            let p = (a..b).fold(0f32, |m, i| m.max(self.data[i * 2].abs()).max(self.data[i * 2 + 1].abs()));
            *o = ((p / max).sqrt() * 255.0) as u8;
        }
        out
    }
}

/// How a pad responds to being pressed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PadMode {
    /// Plays through once; pressing again restarts it.
    #[default]
    Oneshot,
    /// Plays while held, stops on release.
    Hold,
    /// Press to start, press again to stop (loops keep going until then).
    Toggle,
}

#[derive(Clone)]
pub struct Pad {
    pub sample: Option<Arc<Sample>>,
    pub name: String,
    /// Loop pads are beat-locked; one-shots just play through.
    pub looped: bool,
    /// Loop length in beats (loop pads).
    pub beats: f64,
    /// Where in the bar the loop starts (beats past a downbeat, 0..4), so it plays with its
    /// downbeat on the music's downbeat.
    pub origin: f64,
    pub mode: PadMode,
    /// Trim: the part of the sample that plays, as fractions of its length (one-shots).
    pub start: f64,
    pub end: f64,
    pub playing: bool,
    /// Pressed with quantise on: starts on the next beat / bar line of the music.
    pub pending: bool,
    pub pos: f64,
    pub gain: f32,
    /// Free-running tempo of a loop when no deck is playing.
    pub bpm: Option<f64>,
    /// Fade envelope so starts/stops never click.
    pub env: f32,
    pub env_target: f32,
    /// Identifies the sample's saved file (changes whenever the sample does).
    pub sid: u64,
}

impl Default for Pad {
    fn default() -> Self {
        Self {
            sample: None,
            name: String::new(),
            looped: false,
            beats: 0.0,
            origin: 0.0,
            mode: PadMode::Oneshot,
            start: 0.0,
            end: 1.0,
            playing: false,
            pending: false,
            pos: 0.0,
            gain: 0.8,
            bpm: None,
            env: 0.0,
            env_target: 0.0,
            sid: 0,
        }
    }
}

impl Pad {
    /// Sounding (or about to): what the pad lights up for.
    pub fn active(&self) -> bool {
        self.pending || (self.playing && self.env_target > 0.0)
    }

    /// Frames [from, to) that play.
    fn region(&self, s: &Sample) -> (f64, f64) {
        let n = s.frames() as f64;
        if self.looped {
            return (0.0, n);
        }
        let a = (self.start.clamp(0.0, 1.0) * n).floor();
        let b = (self.end.clamp(0.0, 1.0) * n).ceil().max(a + 1.0);
        (a, b.min(n))
    }

    /// Start sounding now (from the top of the trimmed part for one-shots).
    pub fn begin(&mut self) {
        self.pending = false;
        let Some(s) = self.sample.clone() else { return };
        if !self.looped {
            self.pos = self.region(&s).0;
            self.env = 1.0;
        }
        self.playing = true;
        self.env_target = 1.0;
    }

    pub fn stop(&mut self) {
        self.pending = false;
        self.env_target = 0.0;
    }

    /// Pressed. `wait`: hold the start for the next grid line (quantise).
    pub fn press(&mut self, wait: bool) {
        if self.sample.is_none() {
            return;
        }
        let toggle = self.mode == PadMode::Toggle || (self.looped && self.mode == PadMode::Oneshot);
        if toggle && self.active() {
            self.stop();
            return;
        }
        if wait {
            self.pending = true;
        } else {
            self.begin();
        }
    }

    /// Released (only hold pads care).
    pub fn release(&mut self) {
        if self.mode == PadMode::Hold {
            self.stop();
        }
    }

    /// Kept for callers that only press (old API).
    pub fn trigger(&mut self) {
        self.press(false);
    }

    #[inline(always)]
    fn read(&self, s: &Sample, pos: f64) -> (f32, f32) {
        let n = s.frames();
        if n == 0 {
            return (0.0, 0.0);
        }
        let i = pos.floor() as usize % n;
        let j = (i + 1) % n;
        let f = (pos - pos.floor()) as f32;
        let a = (s.data[i * 2], s.data[i * 2 + 1]);
        let b = (s.data[j * 2], s.data[j * 2 + 1]);
        (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f)
    }

    /// One output frame. `master_beats` is the live deck's position in beats (if any).
    #[inline(always)]
    pub fn next(&mut self, out_rate: f64, master_beats: Option<f64>, master_bpm: Option<f64>) -> (f32, f32) {
        if !self.playing {
            return (0.0, 0.0);
        }
        let Some(s) = self.sample.clone() else { return (0.0, 0.0) };
        let step = 1.0 / (out_rate * 0.004);
        if self.env < self.env_target {
            self.env = (self.env + step as f32).min(self.env_target);
        } else if self.env > self.env_target {
            self.env = (self.env - step as f32).max(self.env_target);
            if self.env <= 0.0 {
                self.playing = false;
                return (0.0, 0.0);
            }
        }
        let n = s.frames() as f64;
        let (l, r) = if self.looped && self.beats > 0.0 {
            match master_beats {
                // Locked: position comes straight from the master's beat count.
                Some(b) => {
                    let phase = ((b - self.origin) / self.beats).rem_euclid(1.0);
                    self.pos = phase * n;
                    self.read(&s, self.pos)
                }
                // Free-run at the loop's own tempo (or the master tempo if known).
                None => {
                    let own = self.bpm.unwrap_or(120.0);
                    let rate = master_bpm.unwrap_or(own) / own * s.rate as f64 / out_rate;
                    self.pos = (self.pos + rate).rem_euclid(n);
                    self.read(&s, self.pos)
                }
            }
        } else {
            let (_, to) = self.region(&s);
            if self.pos >= to {
                self.playing = false;
                self.env = 0.0;
                return (0.0, 0.0);
            }
            // A short fade at the trimmed end so a cut mid-sound doesn't click.
            let tail = ((to - self.pos) / (out_rate * 0.004)).min(1.0) as f32;
            let v = self.read(&s, self.pos);
            self.pos += s.rate as f64 / out_rate;
            (v.0 * tail, v.1 * tail)
        };
        let g = self.gain * self.env;
        (l * g, r * g)
    }

    /// Where it is in what it plays (0..1), for the progress line.
    pub fn progress(&self) -> f32 {
        let Some(s) = self.sample.as_ref() else { return 0.0 };
        let (a, b) = self.region(s);
        (((self.pos - a) / (b - a).max(1.0)).clamp(0.0, 1.0)) as f32
    }
}

// ---------------- built-in sounds (synthesised, no assets) ----------------

fn noise(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    (*seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
}

fn render(rate: u32, secs: f32, mut f: impl FnMut(f32, f32) -> f32) -> Arc<Sample> {
    let n = (secs * rate as f32) as usize;
    let mut data = Vec::with_capacity(n * 2);
    for i in 0..n {
        let t = i as f32 / rate as f32;
        let v = f(t, t / secs).clamp(-1.0, 1.0);
        data.push(v);
        data.push(v);
    }
    Arc::new(Sample { data, rate })
}

pub fn builtin(rate: u32) -> Vec<(String, Arc<Sample>)> {
    use std::f32::consts::TAU;
    let mut seed = 0x1234_5678u32;
    let horn = render(rate, 1.6, |t, p| {
        let vib = 1.0 + 0.006 * (TAU * 5.5 * t).sin();
        let saw = |f: f32| 2.0 * ((t * f * vib).fract()) - 1.0;
        let env = (t * 30.0).min(1.0) * (1.0 - p).powf(0.4);
        (saw(440.0) + saw(554.4) * 0.8 + saw(659.3) * 0.6) * 0.22 * env
    });
    let kick = render(rate, 0.5, |t, _| {
        let f = 45.0 + 110.0 * (-t * 28.0).exp();
        let ph = TAU * (45.0 * t + 110.0 / 28.0 * (1.0 - (-t * 28.0).exp()));
        let _ = f;
        ph.sin() * (-t * 7.0).exp() * 0.95
    });
    let mut s2 = seed;
    let clap = render(rate, 0.4, |t, _| {
        let bursts = [0.0f32, 0.012, 0.024, 0.036];
        let mut e = 0.0;
        for b in bursts {
            if t >= b {
                e += (-(t - b) * if b < 0.03 { 180.0 } else { 18.0 }).exp();
            }
        }
        noise(&mut s2) * e.min(1.2) * 0.55
    });
    let siren = render(rate, 2.2, |t, p| {
        let f = 600.0 + 350.0 * (TAU * 1.6 * t).sin();
        let ph = TAU * (600.0 * t - 350.0 / (TAU * 1.6) * (TAU * 1.6 * t).cos());
        let _ = f;
        (ph.sin() * 0.5 + (2.0 * ph).sin() * 0.15) * (t * 20.0).min(1.0) * (1.0 - p).powf(0.3) * 0.7
    });
    let mut lp = 0.0f32;
    let riser = render(rate, 4.0, |t, p| {
        // Noise through a rising one-pole: a classic build-up sweep.
        let k = 0.01 + 0.6 * p * p;
        lp += (noise(&mut seed) - lp) * k;
        let tone = (TAU * (200.0 * t + 400.0 * t * p)).sin() * 0.15;
        (lp * 0.9 + tone) * p.powf(1.5) * 0.8
    });
    let laser = render(rate, 0.35, |t, p| {
        let ph = TAU * (2400.0 * t - 1500.0 * t * p);
        ph.sin().signum() * 0.25 * (1.0 - p)
    });
    vec![
        ("Air horn".into(), horn),
        ("Kick".into(), kick),
        ("Clap".into(), clap),
        ("Siren".into(), siren),
        ("Riser".into(), riser),
        ("Laser".into(), laser),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_pad_locks_to_master_beats() {
        // 4-beat loop of a ramp; at master beat 1.0 we should be 1/4 of the way in.
        let rate = 48000;
        let n = 4 * 24000; // 4 beats at 120 BPM
        let data: Vec<f32> = (0..n).flat_map(|i| [i as f32 / n as f32; 2]).collect();
        let mut p = Pad { sample: Some(Arc::new(Sample { data, rate })), looped: true, beats: 4.0, env: 1.0, env_target: 1.0, gain: 1.0, playing: true, ..Default::default() };
        let (l, _) = p.next(rate as f64, Some(1.0), Some(120.0));
        assert!((l - 0.25).abs() < 0.001, "{l}");
        let (l, _) = p.next(rate as f64, Some(5.0), Some(120.0)); // wraps every 4 beats
        assert!((l - 0.25).abs() < 0.001, "{l}");
    }

    #[test]
    fn loop_captured_mid_bar_keeps_its_place_in_the_bar() {
        // A loop that started one beat after a downbeat: at master beat 1 it's at its top.
        let rate = 48000;
        let n = 4 * 24000;
        let data: Vec<f32> = (0..n).flat_map(|i| [i as f32 / n as f32; 2]).collect();
        let mut p = Pad { sample: Some(Arc::new(Sample { data, rate })), looped: true, beats: 4.0, origin: 1.0, env: 1.0, env_target: 1.0, gain: 1.0, playing: true, ..Default::default() };
        let (l, _) = p.next(rate as f64, Some(5.0), Some(120.0));
        assert!(l.abs() < 0.001, "{l}");
    }

    #[test]
    fn one_shot_plays_once_and_stops() {
        let rate = 48000;
        let s = render(rate, 0.01, |_, _| 0.5);
        let mut p = Pad { sample: Some(s), gain: 1.0, ..Default::default() };
        p.trigger();
        let mut heard = 0;
        for _ in 0..1000 {
            if p.next(rate as f64, None, None).0.abs() > 0.0 {
                heard += 1;
            }
        }
        assert!(heard >= 470 && heard <= 481, "played {heard} frames");
        assert!(!p.playing);
    }

    #[test]
    fn modes_and_trim() {
        let rate = 48000;
        let s = render(rate, 1.0, |_, _| 0.5);
        // Hold: plays while held.
        let mut p = Pad { sample: Some(s.clone()), gain: 1.0, mode: PadMode::Hold, ..Default::default() };
        p.press(false);
        for _ in 0..100 {
            p.next(rate as f64, None, None);
        }
        assert!(p.playing);
        p.release();
        for _ in 0..1000 {
            p.next(rate as f64, None, None);
        }
        assert!(!p.playing, "hold pad should stop on release");
        // Toggle: second press stops.
        let mut p = Pad { sample: Some(s.clone()), gain: 1.0, mode: PadMode::Toggle, ..Default::default() };
        p.press(false);
        p.press(false);
        assert!(!p.active());
        // Trim: only the middle half plays.
        let mut p = Pad { sample: Some(s), gain: 1.0, start: 0.25, end: 0.75, ..Default::default() };
        p.press(false);
        let mut heard = 0;
        for _ in 0..48000 {
            if p.next(rate as f64, None, None).0.abs() > 0.0 {
                heard += 1;
            }
        }
        assert!((23900..=24100).contains(&heard), "played {heard} frames");
        // Quantised: waits until begun.
        let mut p = Pad { sample: Some(render(rate, 0.1, |_, _| 0.5)), gain: 1.0, ..Default::default() };
        p.press(true);
        assert!(p.pending && !p.playing);
        p.begin();
        assert!(p.playing && !p.pending);
    }

    #[test]
    fn builtins_are_sane() {
        for (name, s) in builtin(48000) {
            let peak = s.data.iter().fold(0f32, |a, &b| a.max(b.abs()));
            assert!(peak > 0.05 && peak <= 1.0, "{name} peak {peak}");
        }
    }
}
