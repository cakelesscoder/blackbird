//! Per-deck effects: beat-synced echo and a small Freeverb-style reverb.
//! Both are send-style ("dry + wet") so turning the knob down lets tails ring out,
//! and both bypass entirely once silent so idle FX cost nothing.

/// Stereo feedback delay with a damped feedback path (each repeat gets darker).
pub struct Echo {
    buf: [Vec<f32>; 2],
    pos: usize,
    lp: [f32; 2],
    pub wet: f32,
    /// Delay in output samples (set from the deck's live BPM).
    delay: usize,
    idle: usize,
    max: usize,
}

const FEEDBACK: f32 = 0.55;

impl Echo {
    pub fn new(out_rate: u32) -> Self {
        let max = out_rate as usize * 3;
        Self { buf: [vec![0.0; max], vec![0.0; max]], pos: 0, lp: [0.0; 2], wet: 0.0, delay: out_rate as usize / 2, idle: usize::MAX / 2, max }
    }

    pub fn set_delay_secs(&mut self, secs: f64, out_rate: u32) {
        self.delay = ((secs * out_rate as f64) as usize).clamp(1, self.max - 1);
    }

    #[inline(always)]
    pub fn active(&self) -> bool {
        self.wet > 0.0 || self.idle < self.max * 4
    }

    #[inline(always)]
    pub fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.wet > 0.0 {
            self.idle = 0;
        } else {
            self.idle += 1;
        }
        let read = (self.pos + self.max - self.delay) % self.max;
        let mut out = [0f32; 2];
        for (c, x) in [l, r].into_iter().enumerate() {
            let d = self.buf[c][read];
            // gentle low-pass in the feedback loop
            self.lp[c] += (d - self.lp[c]) * 0.45;
            self.buf[c][self.pos] = x * self.wet + self.lp[c] * FEEDBACK;
            out[c] = x + d;
        }
        self.pos = (self.pos + 1) % self.max;
        (out[0], out[1])
    }
}

struct Comb {
    buf: Vec<f32>,
    pos: usize,
    store: f32,
}

impl Comb {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(1)], pos: 0, store: 0.0 }
    }
    #[inline(always)]
    fn process(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let y = self.buf[self.pos];
        self.store = y * (1.0 - damp) + self.store * damp;
        self.buf[self.pos] = x + self.store * feedback;
        self.pos = (self.pos + 1) % self.buf.len();
        y
    }
}

struct AllPass {
    buf: Vec<f32>,
    pos: usize,
}

impl AllPass {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(1)], pos: 0 }
    }
    #[inline(always)]
    fn process(&mut self, x: f32) -> f32 {
        let b = self.buf[self.pos];
        let y = -x + b;
        self.buf[self.pos] = x + b * 0.5;
        self.pos = (self.pos + 1) % self.buf.len();
        y
    }
}

/// Freeverb-lite: 4 parallel combs + 2 series all-passes per channel.
pub struct Reverb {
    combs: [Vec<Comb>; 2],
    aps: [Vec<AllPass>; 2],
    pub wet: f32,
    idle: usize,
    tail: usize,
}

impl Reverb {
    pub fn new(out_rate: u32) -> Self {
        let k = out_rate as f32 / 44100.0;
        let sz = |n: usize, spread: usize| ((n + spread) as f32 * k) as usize;
        let mk = |spread: usize| {
            (
                [1116, 1188, 1277, 1356].iter().map(|&n| Comb::new(sz(n, spread))).collect::<Vec<_>>(),
                [556, 441].iter().map(|&n| AllPass::new(sz(n, spread))).collect::<Vec<_>>(),
            )
        };
        let (c0, a0) = mk(0);
        let (c1, a1) = mk(23);
        Self { combs: [c0, c1], aps: [a0, a1], wet: 0.0, idle: usize::MAX / 2, tail: out_rate as usize * 5 }
    }

    #[inline(always)]
    pub fn active(&self) -> bool {
        self.wet > 0.0 || self.idle < self.tail
    }

    #[inline(always)]
    pub fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.wet > 0.0 {
            self.idle = 0;
        } else {
            self.idle += 1;
        }
        let input = (l + r) * 0.5 * self.wet * 0.3;
        let mut out = [0f32; 2];
        for c in 0..2 {
            let mut acc = 0.0;
            for comb in &mut self.combs[c] {
                acc += comb.process(input, 0.84, 0.25);
            }
            for ap in &mut self.aps[c] {
                acc = ap.process(acc);
            }
            out[c] = acc;
        }
        (l + out[0], r + out[1])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_repeats_after_delay_and_decays() {
        let mut e = Echo::new(48000);
        e.set_delay_secs(0.1, 48000);
        e.wet = 1.0;
        let mut out = Vec::new();
        for i in 0..48000 {
            let x = if i == 0 { 1.0 } else { 0.0 };
            out.push(e.process(x, x).0);
        }
        assert!(out[4800].abs() > 0.3, "first repeat {}", out[4800]);
        assert!(out[9600].abs() < out[4800].abs(), "repeats should decay");
    }

    #[test]
    fn idle_fx_bypass() {
        let mut e = Echo::new(48000);
        assert!(!e.active());
        e.wet = 0.5;
        e.process(0.0, 0.0);
        e.wet = 0.0;
        assert!(e.active(), "tail still ringing");
        let r = Reverb::new(48000);
        assert!(!r.active());
    }
}
