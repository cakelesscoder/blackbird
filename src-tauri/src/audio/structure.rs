//! Track structure for the Auto DJ: where the beat comes in, where the first
//! drop is, and where the outro starts, all on the bar/phrase grid.
//!
//! Works from the analysis waveform (per-bin peak + low/mid/high energy). Bar
//! energy leans on the low band (kick + bass), which is what changes most at
//! the structural boundaries of dance music and most pop. Phrases are 8 bars;
//! their alignment is chosen as the offset where energy changes line up best.

use super::analysis::{Analysis, WAVE_BINS_PER_SEC};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cues {
    pub bar_secs: f64,
    /// First bar where the kick/bass is established (a good beat-matched start).
    pub beat_in: Option<f64>,
    /// First big rise into full energy (the "drop" / first chorus).
    pub drop: Option<f64>,
    /// Start of the outro: the last phrase boundary after which the track never
    /// returns to full energy. Mixing out here skips a long tail.
    pub outro: Option<f64>,
    /// Phrase boundaries (seconds), for snapping.
    pub phrases: Vec<f64>,
    /// Full-energy sections (choruses / drops) as (start, end) on phrase lines, in order.
    pub peaks: Vec<(f64, f64)>,
    /// End of audible audio.
    pub end: f64,
}

pub const PHRASE_BARS: usize = 8;

/// Bar-energy profile: (energy per bar, time of bar 0, bar length).
fn bar_energy(an: &Analysis) -> Option<(Vec<f32>, Vec<f32>, f64, f64)> {
    let bpm = an.bpm?;
    if !(40.0..=250.0).contains(&bpm) || an.waveform.len() < 4 * WAVE_BINS_PER_SEC * 20 {
        return None;
    }
    let bar = 240.0 / bpm;
    // Bar 0 is the first full bar at or after the start, on the grid.
    let t0 = an.beat_offset - (an.beat_offset / bar).floor() * bar;
    let bins = an.waveform.len() / 4;
    let mut low = Vec::new();
    let mut all = Vec::new();
    let mut k = 0usize;
    loop {
        let a = ((t0 + k as f64 * bar) * WAVE_BINS_PER_SEC as f64) as usize;
        let z = ((t0 + (k + 1) as f64 * bar) * WAVE_BINS_PER_SEC as f64) as usize;
        if z > bins {
            break;
        }
        let (mut l, mut e) = (0f32, 0f32);
        for b in a..z {
            let w = &an.waveform[b * 4..b * 4 + 4];
            l += w[1] as f32;
            e += w[0] as f32 * 0.4 + w[1] as f32 * 0.4 + w[2] as f32 * 0.15 + w[3] as f32 * 0.05;
        }
        let n = (z - a).max(1) as f32 * 255.0;
        low.push(l / n);
        all.push(e / n);
        k += 1;
    }
    (low.len() >= 16).then_some((low, all, t0, bar))
}

fn pct(v: &[f32], q: f32) -> f32 {
    let mut s: Vec<f32> = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    s[((s.len() - 1) as f32 * q) as usize]
}

fn mean(v: &[f32]) -> f32 {
    if v.is_empty() { 0.0 } else { v.iter().sum::<f32>() / v.len() as f32 }
}

pub fn cues(an: &Analysis) -> Option<Cues> {
    if an.partial {
        return None;
    }
    let (low, all, t0, bar) = bar_energy(an)?;
    let n = all.len();
    let time = |b: usize| t0 + b as f64 * bar;
    // Combined per-bar energy, bass-weighted.
    let en: Vec<f32> = (0..n).map(|i| 0.6 * low[i] + 0.4 * all[i]).collect();
    let main = pct(&en, 0.75).max(1e-3);
    let low_main = pct(&low, 0.75).max(1e-3);

    // Phrase alignment: the offset (in bars) whose boundaries see the biggest energy changes.
    let off = (0..PHRASE_BARS)
        .max_by(|&x, &y| {
            let score = |o: usize| -> f32 {
                (o..n).step_by(PHRASE_BARS).filter(|&b| b >= 1).map(|b| (en[b] - en[b - 1]).abs() + 0.5 * (mean(&en[b..(b + 2).min(n)]) - mean(&en[b.saturating_sub(2)..b])).abs()).sum()
            };
            score(x).partial_cmp(&score(y)).unwrap()
        })
        .unwrap_or(0);
    let starts: Vec<usize> = (off..n).step_by(PHRASE_BARS).collect();
    let phrase = |b: usize| mean(&en[b..(b + PHRASE_BARS).min(n)]);
    let before = |b: usize| mean(&en[b.saturating_sub(PHRASE_BARS)..b]);

    // Beat in: two consecutive bars with a solid low end.
    let beat_in = (0..n.saturating_sub(1)).find(|&b| low[b] >= 0.4 * low_main && low[b + 1] >= 0.4 * low_main).map(time);

    // Drop: first phrase that reaches full energy after something clearly lower, in the first half.
    let drop = starts
        .iter()
        .copied()
        .filter(|&b| b >= PHRASE_BARS && (b as f64) < n as f64 * 0.5)
        .find(|&b| phrase(b) >= 0.85 * main && before(b) < 0.7 * main && phrase(b) - before(b) > 0.12 * main)
        .map(time);

    // Outro: the last boundary after which energy stays below full for the rest of the track.
    let len_bars = n;
    let earliest = ((len_bars as f64 * 0.55) as usize).max(len_bars.saturating_sub((150.0 / bar) as usize));
    let mut outro = None;
    for &b in starts.iter().rev() {
        if b < earliest || b + 2 > n {
            continue;
        }
        let tail_max = (b..n).step_by(2).map(|i| mean(&en[i..(i + 2).min(n)])).fold(0f32, f32::max);
        if before(b) >= 0.8 * main && tail_max < 0.78 * main && mean(&en[b..n]) < 0.7 * main {
            outro = Some(time(b));
            break;
        }
        if before(b) >= 0.8 * main {
            // Still at full energy right up to here: the outro (if any) starts later.
            break;
        }
    }

    // Full-energy sections: runs of phrases at (near) full energy.
    let mut peaks = Vec::new();
    let mut run: Option<usize> = None;
    for (k, &b) in starts.iter().enumerate() {
        let hot = phrase(b) >= 0.85 * main;
        match (hot, run) {
            (true, None) => run = Some(b),
            (false, Some(s)) => {
                peaks.push((time(s), time(b)));
                run = None;
            }
            _ => {}
        }
        if k + 1 == starts.len() {
            if let Some(s) = run {
                peaks.push((time(s), time(n)));
            }
        }
    }

    Some(Cues {
        bar_secs: bar,
        peaks,
        beat_in,
        drop,
        outro,
        phrases: starts.iter().map(|&b| time(b)).collect(),
        end: an.outro_end,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic track at 120 BPM (2 s bars): sections of (bars, low, overall) energy.
    fn track(sections: &[(usize, u8, u8)]) -> Analysis {
        let mut wave = Vec::new();
        for &(bars, low, e) in sections {
            for _ in 0..bars * 2 * WAVE_BINS_PER_SEC {
                wave.extend_from_slice(&[e, low, e / 2, e / 3]);
            }
        }
        let secs = wave.len() as f64 / 4.0 / WAVE_BINS_PER_SEC as f64;
        Analysis {
            bpm: Some(120.0), detected_bpm: Some(120.0), detected_offset: 0.0, key: None, onset: vec![], beat_offset: 0.0,
            waveform: wave, intro_start: 0.0, outro_end: secs, partial: false, covered: secs,
        }
    }

    #[test]
    fn finds_intro_drop_breakdown_and_outro() {
        // 16-bar beatless intro, 16 bars with kick, drop at bar 32, breakdown, second drop, 16-bar outro.
        let a = track(&[(16, 10, 60), (16, 150, 130), (32, 240, 230), (16, 40, 90), (32, 240, 230), (16, 120, 110)]);
        let c = cues(&a).unwrap();
        assert_eq!(c.bar_secs, 2.0);
        assert_eq!(c.beat_in, Some(32.0));
        assert_eq!(c.drop, Some(64.0));
        assert_eq!(c.outro, Some(224.0));
        assert!(c.phrases.contains(&64.0));
    }

    #[test]
    fn no_outro_when_it_ends_at_full_energy() {
        let a = track(&[(8, 120, 110), (64, 240, 230)]);
        let c = cues(&a).unwrap();
        assert_eq!(c.outro, None);
        assert_eq!(c.beat_in, Some(0.0));
    }
}
