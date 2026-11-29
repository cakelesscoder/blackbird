//! Small DSP building blocks: biquads, a DJ-style 3-band EQ (full kill capable),
//! and a single-knob sweep filter (left = low-pass, right = high-pass).

use std::f32::consts::PI;

#[derive(Clone, Copy, Default, Debug)]
pub struct Coeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coeffs {
    /// RBJ cookbook low-pass.
    pub fn lowpass(fs: f32, f: f32, q: f32) -> Self {
        let w0 = 2.0 * PI * (f / fs).min(0.49);
        let (s, c) = w0.sin_cos();
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 - c) / 2.0) / a0,
            b1: (1.0 - c) / a0,
            b2: ((1.0 - c) / 2.0) / a0,
            a1: (-2.0 * c) / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    /// RBJ cookbook peaking EQ.
    pub fn peaking(fs: f32, f: f32, q: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * (f / fs).min(0.49);
        let (s, c) = w0.sin_cos();
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        Self {
            b0: (1.0 + alpha * a) / a0,
            b1: (-2.0 * c) / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: (-2.0 * c) / a0,
            a2: (1.0 - alpha / a) / a0,
        }
    }

    /// RBJ cookbook shelf (slope 1). `high` selects a high shelf.
    pub fn shelf(fs: f32, f: f32, gain_db: f32, high: bool) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * (f / fs).min(0.49);
        let (s, c) = w0.sin_cos();
        let alpha = s / 2.0 * std::f32::consts::SQRT_2;
        let sa = 2.0 * a.sqrt() * alpha;
        let (b0, b1, b2, a0, a1, a2) = if high {
            (
                a * ((a + 1.0) + (a - 1.0) * c + sa),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
                a * ((a + 1.0) + (a - 1.0) * c - sa),
                (a + 1.0) - (a - 1.0) * c + sa,
                2.0 * ((a - 1.0) - (a + 1.0) * c),
                (a + 1.0) - (a - 1.0) * c - sa,
            )
        } else {
            (
                a * ((a + 1.0) - (a - 1.0) * c + sa),
                2.0 * a * ((a - 1.0) - (a + 1.0) * c),
                a * ((a + 1.0) - (a - 1.0) * c - sa),
                (a + 1.0) + (a - 1.0) * c + sa,
                -2.0 * ((a - 1.0) + (a + 1.0) * c),
                (a + 1.0) + (a - 1.0) * c - sa,
            )
        };
        Self { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    /// RBJ cookbook all-pass.
    pub fn allpass(fs: f32, f: f32, q: f32) -> Self {
        let w0 = 2.0 * PI * (f / fs).min(0.49);
        let (s, c) = w0.sin_cos();
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: (1.0 - alpha) / a0,
            b1: (-2.0 * c) / a0,
            b2: (1.0 + alpha) / a0,
            a1: (-2.0 * c) / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    /// RBJ cookbook high-pass.
    pub fn highpass(fs: f32, f: f32, q: f32) -> Self {
        let w0 = 2.0 * PI * (f / fs).min(0.49);
        let (s, c) = w0.sin_cos();
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + c) / 2.0) / a0,
            b1: (-(1.0 + c)) / a0,
            b2: ((1.0 + c) / 2.0) / a0,
            a1: (-2.0 * c) / a0,
            a2: (1.0 - alpha) / a0,
        }
    }
}

/// Stereo transposed direct form II biquad.
#[derive(Clone, Copy, Default, Debug)]
pub struct Biquad {
    c: Coeffs,
    z1: [f32; 2],
    z2: [f32; 2],
}

impl Biquad {
    pub fn new(c: Coeffs) -> Self {
        Self { c, ..Default::default() }
    }

    pub fn set(&mut self, c: Coeffs) {
        self.c = c;
    }

    pub fn reset(&mut self) {
        self.z1 = [0.0; 2];
        self.z2 = [0.0; 2];
    }

    #[inline(always)]
    pub fn process(&mut self, ch: usize, x: f32) -> f32 {
        let c = &self.c;
        let y = c.b0 * x + self.z1[ch];
        self.z1[ch] = c.b1 * x - c.a1 * y + self.z2[ch];
        self.z2[ch] = c.b2 * x - c.a2 * y;
        y
    }
}

const BUTTERWORTH_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Three band "isolator" EQ built as a Linkwitz-Riley (LR4) crossover tree:
///
///   x -> LR4 LP(f1) -> AP(f2) ............ low
///   x -> LR4 HP(f1) -> LR4 LP(f2) ........ mid
///                   -> LR4 HP(f2) ........ high
///
/// LR4 LP + HP sums to a 2nd order all-pass, and the low band gets a matching
/// all-pass, so at unity the bands sum to a flat magnitude response. Each band
/// can be fully killed with a 24 dB/oct slope.
#[derive(Clone, Debug)]
pub struct DeckEq {
    lp1: [Biquad; 2],
    hp1: [Biquad; 2],
    lp2: [Biquad; 2],
    hp2: [Biquad; 2],
    ap2: Biquad,
}

pub const EQ_LOW_HZ: f32 = 250.0;
pub const EQ_HIGH_HZ: f32 = 2500.0;

impl DeckEq {
    pub fn new(fs: f32) -> Self {
        let q = BUTTERWORTH_Q;
        let lp1 = Biquad::new(Coeffs::lowpass(fs, EQ_LOW_HZ, q));
        let hp1 = Biquad::new(Coeffs::highpass(fs, EQ_LOW_HZ, q));
        let lp2 = Biquad::new(Coeffs::lowpass(fs, EQ_HIGH_HZ, q));
        let hp2 = Biquad::new(Coeffs::highpass(fs, EQ_HIGH_HZ, q));
        Self {
            lp1: [lp1; 2],
            hp1: [hp1; 2],
            lp2: [lp2; 2],
            hp2: [hp2; 2],
            ap2: Biquad::new(Coeffs::allpass(fs, EQ_HIGH_HZ, q)),
        }
    }

    pub fn reset(&mut self) {
        for b in self
            .lp1
            .iter_mut()
            .chain(self.hp1.iter_mut())
            .chain(self.lp2.iter_mut())
            .chain(self.hp2.iter_mut())
        {
            b.reset();
        }
        self.ap2.reset();
    }

    #[inline(always)]
    pub fn process(&mut self, ch: usize, x: f32, g: &[f32; 3]) -> f32 {
        let low = cascade(&mut self.lp1, ch, x);
        let low = self.ap2.process(ch, low);
        let rest = cascade(&mut self.hp1, ch, x);
        let mid = cascade(&mut self.lp2, ch, rest);
        let high = cascade(&mut self.hp2, ch, rest);
        low * g[0] + mid * g[1] + high * g[2]
    }
}

#[inline(always)]
fn cascade(stages: &mut [Biquad; 2], ch: usize, x: f32) -> f32 {
    let y = stages[0].process(ch, x);
    stages[1].process(ch, y)
}

/// One knob filter: -1..0 sweeps a low-pass down, 0..1 sweeps a high-pass up.
#[derive(Clone, Debug)]
pub struct SweepFilter {
    bq: [Biquad; 2],
    fs: f32,
    value: f32,
    active: bool,
}

const FILTER_DEADZONE: f32 = 0.02;
const FILTER_Q: f32 = 1.1;

impl SweepFilter {
    pub fn new(fs: f32) -> Self {
        Self { bq: [Biquad::default(); 2], fs, value: 0.0, active: false }
    }

    pub fn set(&mut self, v: f32) {
        let v = v.clamp(-1.0, 1.0);
        if (v - self.value).abs() < 1e-4 {
            return;
        }
        self.value = v;
        if v.abs() < FILTER_DEADZONE {
            self.active = false;
            return;
        }
        let t = (v.abs() - FILTER_DEADZONE) / (1.0 - FILTER_DEADZONE);
        let c = if v < 0.0 {
            // 20 kHz -> 80 Hz, exponential so the sweep feels even.
            let f = 20000.0 * (80.0f32 / 20000.0).powf(t);
            Coeffs::lowpass(self.fs, f, FILTER_Q)
        } else {
            // 20 Hz -> 9 kHz
            let f = 20.0 * (9000.0f32 / 20.0).powf(t);
            Coeffs::highpass(self.fs, f, FILTER_Q)
        };
        if !self.active {
            for b in &mut self.bq {
                b.reset();
            }
        }
        for b in &mut self.bq {
            b.set(c);
        }
        self.active = true;
    }

    #[inline(always)]
    pub fn process(&mut self, ch: usize, x: f32) -> f32 {
        if !self.active {
            return x;
        }
        // Two cascaded sections = 24 dB/oct, sounds properly "DJ".
        let y = self.bq[0].process(ch, x);
        self.bq[1].process(ch, y)
    }
}

/// 10-band graphic EQ for listening, on the master bus.
/// Band 0 is a low shelf, band 9 a high shelf, the rest octave-wide peaks.
pub const GEQ_FREQS: [f32; 10] = [32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
const GEQ_Q: f32 = 1.41;

#[derive(Clone, Debug)]
pub struct GraphicEq {
    bands: [Biquad; 10],
    gains: [f32; 10],
    fs: f32,
    pub enabled: bool,
    /// Linear gain applied before the bands (preamp + auto headroom).
    pre: f32,
    flat: bool,
}

impl GraphicEq {
    pub fn new(fs: f32) -> Self {
        let mut eq = Self { bands: [Biquad::default(); 10], gains: [0.0; 10], fs, enabled: false, pre: 1.0, flat: true };
        eq.rebuild();
        eq
    }

    pub fn set(&mut self, enabled: bool, gains: &[f32], preamp_db: f32, auto_headroom: bool) {
        let mut g = [0f32; 10];
        for (o, v) in g.iter_mut().zip(gains) {
            *o = v.clamp(-12.0, 12.0);
        }
        let was_active = self.enabled && !self.flat;
        self.gains = g;
        self.enabled = enabled;
        // Boosting any band can push peaks over 0 dBFS; pull the preamp down by the largest boost.
        let headroom = if auto_headroom { g.iter().cloned().fold(0.0f32, f32::max) } else { 0.0 };
        let pre_db = preamp_db.clamp(-12.0, 12.0) - headroom;
        self.pre = 10f32.powf(pre_db / 20.0);
        self.flat = g.iter().all(|v| v.abs() < 0.05) && pre_db.abs() < 0.05;
        self.rebuild();
        if !was_active {
            for b in &mut self.bands {
                b.reset();
            }
        }
    }

    pub fn set_rate(&mut self, fs: f32) {
        self.fs = fs;
        self.rebuild();
    }

    fn rebuild(&mut self) {
        for (i, b) in self.bands.iter_mut().enumerate() {
            let f = GEQ_FREQS[i];
            let c = match i {
                0 => Coeffs::shelf(self.fs, f * 1.5, self.gains[i], false),
                9 => Coeffs::shelf(self.fs, f * 0.7, self.gains[i], true),
                _ => Coeffs::peaking(self.fs, f, GEQ_Q, self.gains[i]),
            };
            b.set(c);
        }
    }

    #[inline(always)]
    pub fn active(&self) -> bool {
        self.enabled && !self.flat
    }

    #[inline(always)]
    pub fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        let (mut l, mut r) = (l * self.pre, r * self.pre);
        for (i, b) in self.bands.iter_mut().enumerate() {
            if self.gains[i].abs() >= 0.05 {
                l = b.process(0, l);
                r = b.process(1, r);
            }
        }
        (l, r)
    }
}

/// Master peak limiter: holds the mix under `CEIL` so loudness normalisation can lift quiet,
/// dynamic tracks to the level of loud ones (their brief peaks are caught here rather than
/// clipping). Instant attack, smooth release; both channels share one gain so the image holds.
#[derive(Debug, Clone)]
pub struct Limiter {
    g: f32,
    release: f32,
}

impl Limiter {
    /// Just under where the soft clipper starts bending, so the clipper stays out of the way.
    const CEIL: f32 = 0.84;

    pub fn new(fs: f32) -> Self {
        let mut l = Self { g: 1.0, release: 0.0 };
        l.set_rate(fs);
        l
    }

    pub fn set_rate(&mut self, fs: f32) {
        // Back to unity over ~150 ms.
        self.release = 1.0 - (-1.0 / (0.15 * fs)).exp();
    }

    #[inline(always)]
    pub fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        let peak = l.abs().max(r.abs());
        let want = if peak > Self::CEIL { Self::CEIL / peak } else { 1.0 };
        if want < self.g {
            self.g = want;
        } else {
            self.g += (want - self.g) * self.release;
        }
        (l * self.g, r * self.g)
    }
}

/// Soft clipper so a hot mix saturates gently instead of hard clipping.
#[inline(always)]
pub fn soft_clip(x: f32) -> f32 {
    const T: f32 = 0.85;
    let a = x.abs();
    if a <= T {
        x
    } else {
        let over = (a - T) / (1.0 - T);
        let y = T + (1.0 - T) * (over / (1.0 + over));
        y.copysign(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peak_through(eq: &mut DeckEq, fs: f32, f: f32, g: [f32; 3]) -> f32 {
        // RMS ratio (sampled peaks are unreliable at high frequencies).
        let (mut ein, mut eout) = (0f64, 0f64);
        for i in 0..(fs as usize) {
            let x = (2.0 * PI * f * i as f32 / fs).sin();
            let y = eq.process(0, x, &g);
            if i > fs as usize / 2 {
                ein += (x * x) as f64;
                eout += (y * y) as f64;
            }
        }
        (eout / ein).sqrt() as f32
    }

    #[test]
    fn eq_unity_is_flat() {
        let fs = 48000.0;
        for f in [30.0, 120.0, 250.0, 800.0, 2500.0, 6000.0, 15000.0] {
            let mut eq = DeckEq::new(fs);
            let p = peak_through(&mut eq, fs, f, [1.0; 3]);
            assert!((p - 1.0).abs() < 0.02, "{f} Hz -> {p}");
        }
    }

    #[test]
    fn kills_isolate_bands() {
        let fs = 48000.0;
        let mut eq = DeckEq::new(fs);
        assert!(peak_through(&mut eq, fs, 40.0, [0.0, 1.0, 1.0]) < 0.02);
        let mut eq = DeckEq::new(fs);
        assert!(peak_through(&mut eq, fs, 10000.0, [1.0, 1.0, 0.0]) < 0.05);
        let mut eq = DeckEq::new(fs);
        assert!(peak_through(&mut eq, fs, 800.0, [1.0, 0.0, 1.0]) < 0.2);
    }

    #[test]
    fn graphic_eq_boosts_and_cuts_bands() {
        let fs = 48000.0;
        let measure = |eq: &mut GraphicEq, f: f32| {
            let (mut ein, mut eout) = (0f64, 0f64);
            for i in 0..(fs as usize) {
                let x = (2.0 * PI * f * i as f32 / fs).sin() * 0.25;
                let (y, _) = eq.process(x, x);
                if i > fs as usize / 2 {
                    ein += (x * x) as f64;
                    eout += (y * y) as f64;
                }
            }
            20.0 * ((eout / ein).sqrt()).log10()
        };
        let mut gains = [0f32; 10];
        gains[5] = 6.0; // +6 dB at 1 kHz
        gains[1] = -6.0; // -6 dB at 64 Hz
        let mut eq = GraphicEq::new(fs);
        eq.set(true, &gains, 0.0, false);
        let at_1k = measure(&mut eq, 1000.0);
        let at_64 = measure(&mut eq, 64.0);
        let at_8k = measure(&mut eq, 8000.0);
        assert!((at_1k - 6.0).abs() < 0.6, "1k {at_1k}");
        assert!((at_64 + 6.0).abs() < 0.8, "64 {at_64}");
        assert!(at_8k.abs() < 0.5, "8k {at_8k}");
        // auto headroom pulls everything down by the max boost
        let mut eq = GraphicEq::new(fs);
        eq.set(true, &gains, 0.0, true);
        assert!(measure(&mut eq, 1000.0).abs() < 0.6);
    }

    #[test]
    fn limiter_holds_peaks_and_recovers() {
        let mut lim = Limiter::new(48000.0);
        // A +6 dB burst is held at the ceiling...
        for _ in 0..100 {
            let (l, r) = lim.process(1.6, -1.6);
            assert!(l.abs() <= 0.8401 && r.abs() <= 0.8401);
        }
        // ...and quiet material afterwards comes back to unity within half a second.
        for _ in 0..24000 {
            lim.process(0.1, 0.1);
        }
        let (l, _) = lim.process(0.1, 0.1);
        assert!((l - 0.1).abs() < 0.002, "{l}");
    }

    #[test]
    fn soft_clip_is_bounded() {
        for i in -100..100 {
            let x = i as f32 * 0.1;
            assert!(soft_clip(x).abs() <= 1.0);
        }
    }
}
