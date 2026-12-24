//! The realtime mixer: two decks -> per-deck EQ/filter/fader -> crossfader -> master.
//!
//! All state lives in one `Engine` behind a mutex that the audio callback holds
//! for the duration of one buffer. Control code only takes it briefly.
//!
//! Transitions between decks (gapless handoff, timed crossfades, beat-aligned
//! crossfades) are executed here, per sample, so they're exact regardless of
//! how busy the UI or conductor thread is.

use std::sync::Arc;

use serde::Serialize;

use super::analysis::Analysis;
use super::dsp::{soft_clip, DeckEq, GraphicEq, Limiter, SweepFilter};
use super::fx::{Echo, Reverb};
use super::sampler::{Pad, PadMode, Sample, PADS};
use super::track::TrackBuffer;

pub const DECKS: usize = 2;
/// Key-lock processing block (output frames).
const KS_BLOCK: usize = 256;
/// Visualiser window (samples of master output kept for the spectrum).
pub const VIZ_N: usize = 2048;
/// Per-sample declick ramp length (~5 ms at 48 kHz).
const RAMP_FRAMES: f32 = 240.0;

pub struct Deck {
    pub track: Option<Arc<TrackBuffer>>,
    pub analysis: Option<Arc<Analysis>>,
    pub load_id: u64,
    /// Position in source frames.
    pub pos: f64,
    pub playing: bool,
    pub ended: bool,
    pub buffering: bool,
    pub tempo: f64,
    pub nudge: f64,
    tempo_glide: Option<(f64, f64)>,
    pub gain: f32,
    pub volume: f32,
    pub eq: [f32; 3],
    pub filter: f32,
    pub cue: f64,
    /// Set by SYNC (or a beat-matched mix): this deck follows the other deck's
    /// tempo continuously and a phase-lock loop keeps the beats on top of each other.
    pub synced: bool,
    /// Separated stems for the loaded track, and their gains (vocals, drums, bass, other).
    pub stems: Option<Arc<super::stems::Stems>>,
    pub stem_target: [f32; 4],
    stem_gain: [f32; 4],
    /// Phase-lock correction, a small fraction added to the playback rate.
    pll: f64,
    /// Beat offset (in this deck's beats) the user chose by nudging while synced.
    pll_offset: f64,
    /// Nudging right now: hold the lock and re-learn the offset afterwards.
    pll_hold: bool,
    /// Made a follower while already being heard: keep the bar offset it has (to the beat)
    /// instead of hopping beats to line the bars up.
    pll_learn: bool,
    /// Coming in from a hot cue (mix on cue): when it starts, line up the beat but keep the
    /// cue's place in the bar instead of moving it to match the other deck's bars.
    keep_bar: bool,
    // runtime
    eq_dsp: DeckEq,
    filt: SweepFilter,
    env: f32,
    env_target: f32,
    pending_seek: Option<f64>,
    pause_when_silent: bool,
    smooth_gain: f32,
    smooth_eq: [f32; 3],
    eq_bypassed: bool,
    pub level: f32,
    /// Active loop in source frames [start, end).
    pub loop_: Option<(f64, f64)>,
    loop_in: Option<f64>,
    pub echo: Echo,
    pub reverb: Reverb,
    /// Echo time in beats (falls back to 0.375 s without a BPM).
    pub echo_beats: f64,
    /// Pre-fader listen: send this deck to the headphone (cue) side.
    pub pfl: bool,
    /// Key lock: change tempo without changing pitch (time-stretching).
    pub keylock: bool,
    out_rate_hint: f64,
    stretch: Option<Box<signalsmith_stretch::Stretch>>,
    ks_in: Vec<f32>,
    ks_out: Vec<f32>,
    ks_pos: usize,
    ks_len: usize,
    ks_frac: f64,
    /// Stretcher latency in output frames (for position compensation).
    ks_latency: usize,
    /// Loudness normalisation gain (target) and its slowly smoothed value.
    pub norm: f32,
    norm_s: f32,
    /// Hand on the platter: playhead follows `target` (vinyl-style scratching).
    pub scratch: Option<Scratch>,
    /// After releasing a scratch: blend from the hand's speed back to tempo.
    spin_up: Option<(f64, f64)>,
    /// A thrown record coasting: (platter speed, the speed it settles at, exponential approach
    /// per output sample, steady friction per output sample). Settling at 0 stops the deck.
    coast: Option<(f64, f64, f64, f64)>,
    /// Clicked to another bar: when the read position reaches `.0` (the next bar line, source
    /// frames) it carries on from `.1` (the start of the chosen bar).
    pub bar_jump: Option<(f64, f64)>,
}

#[derive(Debug, Clone, Copy)]
pub struct Scratch {
    /// Where the record is being steered (source frames): glides towards `goal`, so pointer
    /// updates arriving in uneven bursts become steady motion.
    pub target: f64,
    /// Where the hand has moved the record to (source frames).
    pub goal: f64,
    /// How fast `target` travels to `goal` (source frames per output sample).
    pub glide: f64,
    /// When the last hand movement arrived.
    pub last_move: std::time::Instant,
    /// Current platter speed (source frames per output sample, signed).
    pub vel: f64,
    /// Was the deck playing when touched? Then it spins back up on release.
    pub resume: bool,
}

impl Deck {
    fn new(out_rate: f32) -> Self {
        let rate_u = out_rate as u32;
        Self {
            track: None,
            analysis: None,
            load_id: 0,
            pos: 0.0,
            playing: false,
            ended: false,
            buffering: false,
            tempo: 1.0,
            nudge: 0.0,
            tempo_glide: None,
            gain: 1.0,
            volume: 1.0,
            eq: [1.0; 3],
            filter: 0.0,
            cue: 0.0,
            synced: false,
            stems: None,
            stem_target: [1.0; 4],
            stem_gain: [1.0; 4],
            pll: 0.0,
            pll_offset: 0.0,
            pll_hold: false,
            pll_learn: false,
            keep_bar: false,
            eq_dsp: DeckEq::new(out_rate),
            filt: SweepFilter::new(out_rate),
            env: 0.0,
            env_target: 0.0,
            pending_seek: None,
            pause_when_silent: false,
            smooth_gain: 0.0,
            smooth_eq: [1.0; 3],
            eq_bypassed: true,
            level: 0.0,
            loop_: None,
            loop_in: None,
            echo: Echo::new(rate_u),
            reverb: Reverb::new(rate_u),
            echo_beats: 0.75,
            pfl: false,
            scratch: None,
            spin_up: None,
            coast: None,
            bar_jump: None,
            norm: 1.0,
            norm_s: 1.0,
            keylock: false,
            out_rate_hint: out_rate as f64,
            stretch: None,
            ks_in: vec![0.0; KS_BLOCK * 2 * 2 + 8],
            ks_out: vec![0.0; KS_BLOCK * 2],
            ks_pos: 0,
            ks_len: 0,
            ks_frac: 0.0,
            ks_latency: 0,
        }
    }

    /// Where the active loop starts, in seconds of the track.
    pub fn loop_start_secs(&self) -> Option<f64> {
        self.loop_.map(|(s, _)| s / self.src_rate())
    }

    fn src_rate(&self) -> f64 {
        self.track.as_ref().map_or(44100.0, |t| t.sample_rate as f64)
    }

    /// Are the separated stems ready from here through the next `secs` of the mix (checked at
    /// a few points; the separator works ahead of the playhead)?
    pub fn stems_cover(&self, secs: f64) -> bool {
        let Some(st) = self.stems.as_ref() else { return false };
        let ratio = super::stems::RATE as f64 / self.src_rate();
        let span = secs * self.rate().max(0.1);
        let at = self.pos_secs().max(0.0);
        (0..=8).all(|k| {
            let s = (at + span * k as f64 / 8.0) * self.src_rate() * ratio;
            let i = (s as usize).min(st.frames.saturating_sub(1));
            st.ready_at(i)
        })
    }

    pub fn pos_secs(&self) -> f64 {
        (self.pos - self.ks_lag_frames()) / self.src_rate()
    }

    /// How far (in source frames) the audible output lags the read position while key-locked.
    fn ks_lag_frames(&self) -> f64 {
        if self.keylock_active() {
            // Latency, plus what's left of the current block (the source is read a block at a
            // time, so without it the position would stand still and then jump every block,
            // and loop pads locked to it would play stair-stepped and crushed). In output
            // frames; each covers rate x as much source material.
            // `ks_frac` is input owed to the next block (whole frames are read), so it counts
            // as already played.
            let unplayed = self.ks_len.saturating_sub(self.ks_pos);
            ((self.ks_latency + unplayed) as f64 * self.rate() - self.ks_frac) * self.src_rate() / self.out_rate_hint
        } else {
            0.0
        }
    }

    #[inline(always)]
    fn keylock_active(&self) -> bool {
        self.keylock && self.stretch.is_some() && self.scratch.is_none() && self.spin_up.is_none() && self.coast.is_none()
    }

    fn ks_reset(&mut self) {
        if let Some(s) = self.stretch.as_mut() {
            s.reset();
        }
        self.ks_pos = 0;
        self.ks_len = 0;
        self.ks_frac = 0.0;
    }

    /// One key-locked output frame: read source at native pitch, stretch to tempo. A pitch bend
    /// isn't locked: the source is read that much faster or slower, so it's heard in the pitch.
    #[inline(always)]
    fn keylock_frame(&mut self, out_rate: f64) -> (f32, f32) {
        if self.ks_pos >= self.ks_len {
            let rate = self.rate();
            let bend = if self.nudge == 0.0 { 1.0 } else { ((self.tempo + self.nudge) / self.tempo.max(0.01)).clamp(0.5, 2.0) };
            let native = self.src_rate() / out_rate * bend;
            let want = KS_BLOCK as f64 * rate / bend + self.ks_frac;
            let n_in = (want.floor() as usize).min(self.ks_in.len() / 2 - 1).max(1);
            self.ks_frac = want - n_in as f64;
            for k in 0..n_in {
                let (l, r) = self.next_frame(native);
                self.ks_in[k * 2] = l;
                self.ks_in[k * 2 + 1] = r;
            }
            let mut st = self.stretch.take();
            if let Some(s) = st.as_mut() {
                s.process(&self.ks_in[..n_in * 2], &mut self.ks_out[..KS_BLOCK * 2]);
            }
            self.stretch = st;
            self.ks_len = KS_BLOCK;
            self.ks_pos = 0;
        }
        let i = self.ks_pos;
        self.ks_pos += 1;
        (self.ks_out[i * 2], self.ks_out[i * 2 + 1])
    }

    pub fn length_secs(&self) -> f64 {
        self.track.as_ref().map_or(0.0, |t| t.length_secs())
    }

    pub fn rate(&self) -> f64 {
        ((self.tempo + self.nudge) * (1.0 + self.pll)).max(0.01)
    }

    /// Beats since the first beat of the grid (fractional).
    fn beats(&self) -> Option<f64> {
        let a = self.analysis.as_ref()?;
        Some((self.pos_secs() - a.beat_offset) * a.bpm? / 60.0)
    }

    /// Really audible-and-running (not fading out to a pause).
    pub fn running(&self) -> bool {
        self.playing && !self.pause_when_silent && self.track.is_some()
    }

    /// Wall-clock seconds until the end of the track (or the audible end, if trimmed).
    pub fn remaining_secs(&self, trim_outro: bool) -> f64 {
        let mut end = self.length_secs();
        if trim_outro {
            if let (Some(a), Some(t)) = (&self.analysis, &self.track) {
                if t.is_done() && !a.partial && a.outro_end > 1.0 {
                    end = end.min(a.outro_end);
                }
            }
        }
        ((end - self.pos_secs()) / self.rate()).max(0.0)
    }

    pub fn bpm(&self) -> Option<f64> {
        self.analysis.as_ref().and_then(|a| a.bpm)
    }

    /// Effective BPM after tempo.
    pub fn live_bpm(&self) -> Option<f64> {
        self.bpm().map(|b| b * self.rate())
    }

    /// Beat phase in [0, 1) at the current position.
    pub fn beat_phase(&self) -> Option<f64> {
        let a = self.analysis.as_ref()?;
        let bpm = a.bpm?;
        let beats = (self.pos_secs() - a.beat_offset) * bpm / 60.0;
        Some(beats.rem_euclid(1.0))
    }

    fn beat_index(&self) -> Option<i64> {
        let a = self.analysis.as_ref()?;
        let bpm = a.bpm?;
        Some(((self.pos_secs() - a.beat_offset) * bpm / 60.0).floor() as i64)
    }

    fn start(&mut self, ramp: bool) {
        if self.track.is_none() {
            return;
        }
        self.playing = true;
        self.ended = false;
        self.pause_when_silent = false;
        self.env_target = 1.0;
        if !ramp {
            self.env = 1.0;
        }
    }

    fn stop(&mut self) {
        if self.playing {
            self.env_target = 0.0;
            self.pause_when_silent = true;
        }
    }

    fn seek_frames(&mut self, frames: f64) {
        self.bar_jump = None;
        if self.playing && self.env > 0.0 {
            self.pending_seek = Some(frames);
            self.env_target = 0.0;
        } else {
            self.pos = frames.max(0.0);
            self.ended = false;
            self.ks_reset();
        }
    }

    /// Hermite-interpolated stereo read at the current position; advances by `step`.
    #[inline(always)]
    fn next_frame(&mut self, step: f64) -> (f32, f32) {
        let Some(t) = self.track.as_ref() else {
            return (0.0, 0.0);
        };
        let avail = t.decoded_frames();
        let i = self.pos.floor() as isize;
        if i + 2 >= avail as isize {
            if t.is_done() {
                if self.pos >= avail as f64 {
                    self.ended = true;
                    self.playing = false;
                    self.env = 0.0;
                    self.env_target = 0.0;
                    return (0.0, 0.0);
                }
            } else {
                self.buffering = true;
                return (0.0, 0.0);
            }
        }
        self.buffering = false;
        let frac = (self.pos - i as f64) as f32;
        // Stem gains glide (~10 ms) so mutes don't click.
        let mut sg = self.stem_gain;
        for k in 0..4 {
            let d = self.stem_target[k] - sg[k];
            sg[k] = if d.abs() < 1e-4 { self.stem_target[k] } else { sg[k] + d * 0.003 };
        }
        self.stem_gain = sg;
        // With every stem at full this is the untouched original, so skip the stems entirely.
        let stems = if sg == [1.0; 4] { None } else { self.stems.as_deref() };
        let sratio = super::stems::RATE as f64 / t.sample_rate as f64;
        let get = |k: isize| -> (f32, f32) {
            if k < 0 || k as usize >= avail {
                return (0.0, 0.0);
            }
            let (l, r) = t.frame(k as usize);
            match stems {
                None => (l, r),
                // other = original - vocals - drums - bass, so the mix is below. Where the
                // stems aren't separated yet (still running), play the original.
                Some(st) => match st.frame((k as f64 * sratio).round() as usize) {
                    None => (l, r),
                    Some([v, d, b]) => {
                        let go = sg[3];
                        (
                            go * l + (sg[0] - go) * v.0 + (sg[1] - go) * d.0 + (sg[2] - go) * b.0,
                            go * r + (sg[0] - go) * v.1 + (sg[1] - go) * d.1 + (sg[2] - go) * b.1,
                        )
                    }
                },
            }
        };
        let (xm1, x0, x1, x2) = (get(i - 1), get(i), get(i + 1), get(i + 2));
        let herm = |a: f32, b: f32, c: f32, d: f32| -> f32 {
            let c0 = b;
            let c1 = 0.5 * (c - a);
            let c2 = a - 2.5 * b + 2.0 * c - 0.5 * d;
            let c3 = 0.5 * (d - a) + 1.5 * (b - c);
            ((c3 * frac + c2) * frac + c1) * frac + c0
        };
        let l = herm(xm1.0, x0.0, x1.0, x2.0);
        let r = herm(xm1.1, x0.1, x1.1, x2.1);
        self.pos += step;
        if self.pos < 0.0 {
            self.pos = 0.0;
        }
        if let Some((ls, le)) = self.loop_ {
            if self.pos >= le && le > ls {
                self.pos -= le - ls;
            }
        }
        (l, r)
    }
}

#[derive(Debug, Clone)]
pub enum TransitionKind {
    /// Gapless: start `to` the instant `from` runs out.
    Handoff,
    /// Ramp the crossfader over `frames`. If `on_beat`, wait for `from` to cross a
    /// beat first: one whose index is a multiple of `quantum` (4 = a bar, 32 = a phrase),
    /// giving up after `max_wait` frames.
    Fade {
        frames: f64,
        elapsed: f64,
        start_x: f32,
        started: bool,
        on_beat: bool,
        waited: f64,
        last_beat: Option<i64>,
        quantum: u32,
        max_wait: f64,
        /// The outgoing deck's filter and low EQ when the mix began: styles carry on from
        /// where the DJ left them instead of snapping them back to neutral first.
        from_filter: f32,
        from_low: f32,
        /// Stem blend running on separated stems (both decks had them for the whole mix when it
        /// began); false falls back to a bass swap. With the stem gains each deck had then.
        stem_mode: bool,
        from_stems: [f32; 4],
        to_stems: [f32; 4],
    },
}

/// How a mix transition shapes the sound while the crossfader moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixStyle {
    /// Crossfader only.
    Fade,
    /// Incoming bass is cut until halfway, then the basslines swap on a beat.
    BassSwap,
    /// Outgoing deck gets a rising high-pass filter as it fades.
    Filter,
    /// On separated stems: the incoming track arrives as drums and music only, the outgoing
    /// vocal bows out before the incoming one comes in, the basslines swap halfway and the
    /// outgoing drums go last. Without stems for both tracks, a bass swap.
    Stems,
}

impl MixStyle {
    /// From the names the UI and remote use ("fade" for anything unknown).
    pub fn parse(s: &str) -> Self {
        match s {
            "bass" => MixStyle::BassSwap,
            "filter" => MixStyle::Filter,
            "stems" => MixStyle::Stems,
            _ => MixStyle::Fade,
        }
    }
}

/// Stem gains (vocals, drums, bass, other) for the incoming and outgoing deck at mix progress `t`.
pub fn stem_blend(t: f32) -> ([f32; 4], [f32; 4]) {
    let ramp = |a: f32, b: f32| {
        let k = ((t - a) / (b - a)).clamp(0.0, 1.0);
        k * k * (3.0 - 2.0 * k)
    };
    let swap = ramp(0.45, 0.55);
    let inc = [ramp(0.6, 0.8), ramp(0.0, 0.1), swap, ramp(0.1, 0.45)];
    let out = [1.0 - ramp(0.0, 0.35), 1.0 - ramp(0.7, 1.0), 1.0 - swap, 1.0 - ramp(0.55, 0.9)];
    (inc, out)
}

#[derive(Debug, Clone)]
pub struct Transition {
    pub from: usize,
    pub to: usize,
    pub kind: TransitionKind,
    pub style: MixStyle,
    /// Beat-matched mix where the tempo travels: across the crossfade the outgoing deck glides
    /// so the incoming one (following it) arrives at its own BPM. Each track ends up playing at
    /// its native tempo instead of the whole set staying at the first track's.
    pub meet: bool,
    /// The outgoing deck's tempo before the travelling glide began (to put it back on Cancel).
    pub meet_from: Option<f64>,
}

/// Beats in a bar (sync locks bars together, not just beats).
const BAR_BEATS: f64 = 4.0;

pub struct Engine {
    pub decks: [Deck; DECKS],
    pub crossfader: f32,
    smooth_x: f32,
    pub master: f32,
    pub transition: Option<Transition>,
    /// Bumped each time a transition completes; `last_transition_to` says where we ended up.
    pub transition_seq: u64,
    pub last_transition_to: usize,
    pub out_rate: u32,
    pub master_level: f32,
    pub master_eq: GraphicEq,
    /// After a mix completes, ease the incoming track back to its own tempo.
    pub restore_tempo: bool,
    /// Split cue: left ear = master (mono), right ear = cue/PFL (mono).
    pub cue_split: bool,
    pub cue_volume: f32,
    /// Sampler pads, mixed over the decks.
    pub pads: Vec<Pad>,
    /// Mix recorder feed (master output, interleaved stereo).
    pub recorder: Option<rtrb::Producer<f32>>,
    /// Live stream feed for casting / phone listeners (pre master volume, interleaved stereo).
    pub broadcast: Option<rtrb::Producer<f32>>,
    /// Silence the local output (e.g. while casting to a speaker).
    pub local_mute: bool,
    pub rec_frames: u64,
    pub rec_dropped: u64,
    /// Recent master output (left, right) for the visualiser.
    viz: Box<[(f32, f32); VIZ_N]>,
    viz_pos: usize,
    smooth_k: f32,
    meter_decay: f32,
    pub output_error: Option<String>,
    /// Hi-res output: the sample rate the output should be reopened at (None: the device's
    /// default).
    pub want_rate: Option<u32>,
    /// Scrubbing both decks together: (the deck under the hand, how far the other one moves
    /// per second of it, so their beats move in step).
    scratch_pair: Option<(usize, f64)>,
    /// Sampler quantise: pads pressed while the music plays start on the next grid line,
    /// every this many beats (0 = straight away, 1 = beat, 4 = bar).
    pub pad_quant: u32,
    /// The master deck's beat count at the end of the last block (to spot grid lines).
    pad_last_beats: Option<f64>,
    /// Peak limiter on the mix (before master volume, so the stream and recordings get it too).
    limiter: Limiter,
    /// A synced pair where the user moved `.0` by hand (scratch, throw, bar jump): sync holds
    /// off while it's handled, then slides that deck (only) back onto the beat.
    sync_settle: Option<usize>,
    /// When the audio callback last ran. The positions only move there, a buffer at a time
    /// (tens of milliseconds apart on some outputs), so whoever draws them needs to know how
    /// old they are to place the playhead in between.
    rendered_at: Option<std::time::Instant>,
}

/// Tempo ratio that brings `bpm` to `target`, allowing half/double time,
/// choosing whichever needs the smallest change.
pub fn octave_ratio(target: f64, bpm: f64) -> f64 {
    let mut ratio = target / bpm;
    for m in [0.5, 2.0] {
        if ((target * m / bpm).ln()).abs() < ratio.ln().abs() {
            ratio = target * m / bpm;
        }
    }
    ratio
}

fn side(deck: usize) -> f32 {
    if deck == 0 { -1.0 } else { 1.0 }
}

impl Engine {
    pub fn new(out_rate: u32) -> Self {
        let fs = out_rate as f32;
        Self {
            decks: [Deck::new(fs), Deck::new(fs)],
            crossfader: -1.0,
            smooth_x: -1.0,
            master: 0.9,
            transition: None,
            scratch_pair: None,
            pad_quant: 0,
            pad_last_beats: None,
            limiter: Limiter::new(out_rate as f32),
            sync_settle: None,
            transition_seq: 0,
            last_transition_to: 0,
            out_rate,
            master_level: 0.0,
            master_eq: GraphicEq::new(fs),
            restore_tempo: true,
            cue_split: false,
            cue_volume: 0.8,
            pads: vec![Pad::default(); PADS],
            recorder: None,
            broadcast: None,
            local_mute: false,
            rec_frames: 0,
            rec_dropped: 0,
            viz: Box::new([(0.0, 0.0); VIZ_N]),
            viz_pos: 0,
            smooth_k: 1.0 - (-1.0 / (0.008 * fs)).exp(),
            meter_decay: (-1.0 / (0.25 * fs)).exp(),
            output_error: None,
            want_rate: None,
            rendered_at: None,
        }
    }

    pub fn set_out_rate(&mut self, rate: u32) {
        if rate == self.out_rate {
            return;
        }
        let fs = rate as f32;
        self.out_rate = rate;
        self.smooth_k = 1.0 - (-1.0 / (0.008 * fs)).exp();
        self.meter_decay = (-1.0 / (0.25 * fs)).exp();
        self.master_eq.set_rate(fs);
        self.limiter.set_rate(fs);
        for d in &mut self.decks {
            d.out_rate_hint = rate as f64;
            d.stretch = None;
            d.keylock = false;
            d.echo = Echo::new(rate);
            d.reverb = Reverb::new(rate);
            d.eq_dsp = DeckEq::new(fs);
            let v = d.filter;
            d.filt = SweepFilter::new(fs);
            d.filt.set(v);
        }
    }

    // ---------- control API (called with the lock held, briefly) ----------

    /// Swap in a new track. Returns the old buffer so the caller can drop it outside the lock.
    pub fn load(&mut self, deck: usize, track: Arc<TrackBuffer>, load_id: u64) -> Option<Arc<TrackBuffer>> {
        // The other deck is playing and synced to this one: it's the one being heard, so it
        // keeps its tempo and becomes the leader; the new track will follow it instead.
        let hand_over = self.decks[1 - deck].synced && self.decks[1 - deck].running();
        self.cancel_transition_involving(deck);
        let d = &mut self.decks[deck];
        let old = d.track.replace(track);
        if let Some(o) = &old {
            o.cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        d.analysis = None;
        d.load_id = load_id;
        d.pos = 0.0;
        d.cue = 0.0;
        d.playing = false;
        d.ended = false;
        d.buffering = false;
        d.env = 0.0;
        d.env_target = 0.0;
        d.pending_seek = None;
        d.tempo_glide = None;
        d.nudge = 0.0;
        d.synced = false;
        d.stems = None;
        d.stem_target = [1.0; 4];
        d.stem_gain = [1.0; 4];
        d.pll = 0.0;
        d.pll_offset = 0.0;
        d.pll_hold = false;
        d.loop_ = None;
        d.loop_in = None;
        d.norm = 1.0;
        d.norm_s = 1.0;
        d.ks_reset();
        d.eq_dsp.reset();
        if hand_over {
            self.decks[1 - deck].synced = false;
            self.decks[1 - deck].pll = 0.0;
            self.decks[deck].synced = true;
        }
        old
    }

    pub fn eject(&mut self, deck: usize) -> Option<Arc<TrackBuffer>> {
        self.cancel_transition_involving(deck);
        let d = &mut self.decks[deck];
        d.playing = false;
        d.analysis = None;
        let old = d.track.take();
        if let Some(o) = &old {
            o.cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        old
    }

    // ---------- sampler ----------

    /// The built-in sounds on the first bank (the other banks are left alone).
    pub fn load_builtin_pads(&mut self) {
        for (i, (name, s)) in super::sampler::builtin(self.out_rate).into_iter().enumerate().take(PADS) {
            self.pads[i] = Pad { sample: Some(s), name, sid: rand::random(), ..Pad::default() };
        }
    }

    /// Put a pad back as it was saved.
    pub fn pad_restore(&mut self, i: usize, pad: Pad) -> Option<Arc<Sample>> {
        let p = self.pads.get_mut(i)?;
        std::mem::replace(p, pad).sample
    }

    /// Is there music to quantise to (a playing deck with a beat grid)?
    fn pad_grid_live(&self) -> bool {
        self.decks.iter().any(|d| d.running() && d.bpm().is_some())
    }

    pub fn pad_press(&mut self, i: usize) {
        let wait = self.pad_quant > 0 && self.pad_grid_live();
        if let Some(p) = self.pads.get_mut(i) {
            p.press(wait);
        }
    }

    pub fn pad_release(&mut self, i: usize) {
        if let Some(p) = self.pads.get_mut(i) {
            p.release();
        }
    }

    pub fn pad_trigger(&mut self, i: usize) {
        self.pad_press(i);
    }

    /// Put a sample on a pad; returns the previous one to drop outside the lock.
    pub fn pad_set(&mut self, i: usize, sample: Arc<Sample>, name: String, looped: bool, beats: f64, bpm: Option<f64>) -> Option<Arc<Sample>> {
        self.pad_set_at(i, sample, name, looped, beats, bpm, 0.0)
    }

    /// `pad_set` for a loop that starts `origin` beats after a downbeat.
    #[allow(clippy::too_many_arguments)]
    pub fn pad_set_at(&mut self, i: usize, sample: Arc<Sample>, name: String, looped: bool, beats: f64, bpm: Option<f64>, origin: f64) -> Option<Arc<Sample>> {
        let p = self.pads.get_mut(i)?;
        let gain = p.gain;
        let old = p.sample.take();
        *p = Pad {
            sample: Some(sample),
            name,
            looped,
            beats,
            origin: origin.rem_euclid(4.0),
            bpm,
            gain,
            mode: if looped { PadMode::Toggle } else { PadMode::Oneshot },
            sid: rand::random(),
            ..Pad::default()
        };
        old
    }

    pub fn pad_clear(&mut self, i: usize) -> Option<Arc<Sample>> {
        let p = self.pads.get_mut(i)?;
        let old = p.sample.take();
        *p = Pad::default();
        old
    }

    pub fn pad_gain(&mut self, i: usize, g: f32) {
        if let Some(p) = self.pads.get_mut(i) {
            p.gain = g.clamp(0.0, 1.5);
        }
    }

    /// Change a pad's settings (any of them).
    pub fn pad_edit(&mut self, i: usize, name: Option<String>, mode: Option<PadMode>, start: Option<f64>, end: Option<f64>, gain: Option<f32>) {
        let Some(p) = self.pads.get_mut(i) else { return };
        if let Some(n) = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) {
            p.name = n.chars().take(40).collect();
        }
        if let Some(m) = mode {
            p.mode = m;
        }
        if let Some(a) = start {
            p.start = a.clamp(0.0, 0.99);
        }
        if let Some(b) = end {
            p.end = b.clamp(0.01, 1.0);
        }
        if p.end <= p.start + 0.005 {
            p.end = (p.start + 0.005).min(1.0);
        }
        if let Some(g) = gain {
            p.gain = g.clamp(0.0, 1.5);
        }
    }

    /// Swap two pads (drag one onto another).
    pub fn pad_swap(&mut self, a: usize, b: usize) {
        if a < self.pads.len() && b < self.pads.len() && a != b {
            self.pads.swap(a, b);
        }
    }

    pub fn pads_stop(&mut self) {
        for p in &mut self.pads {
            p.stop();
        }
    }

    /// Set a deck's normalisation gain. `immediate` jumps (before playback);
    /// otherwise it eases in so a late measurement never causes a volume jump.
    pub fn set_norm(&mut self, deck: usize, load_id: u64, gain: f32, immediate: bool) {
        let d = &mut self.decks[deck];
        if d.load_id != load_id {
            return;
        }
        d.norm = gain;
        if immediate {
            d.norm_s = gain;
        }
    }

    pub fn set_analysis(&mut self, deck: usize, load_id: u64, a: Arc<Analysis>) -> Option<Arc<Analysis>> {
        let d = &mut self.decks[deck];
        if d.load_id != load_id {
            return Some(a);
        }
        d.analysis.replace(a)
    }

    /// Beat length in source frames, if the deck has a tempo.
    fn beat_frames(&self, deck: usize) -> Option<f64> {
        let d = &self.decks[deck];
        d.bpm().map(|b| 60.0 / b * d.src_rate())
    }

    /// Start (or resize) an auto-loop of `beats` beats, quantised to the beat grid.
    pub fn loop_beats(&mut self, deck: usize, beats: f64) {
        let bf = self.beat_frames(deck);
        let d = &mut self.decks[deck];
        if d.track.is_none() {
            return;
        }
        let len = match bf {
            Some(b) => b * beats,
            None => d.src_rate() * 0.5 * beats, // no grid: assume 120 BPM
        };
        let start = match (d.loop_, bf, &d.analysis) {
            (Some((s, _)), _, _) => s, // resizing an active loop keeps its start
            (None, Some(b), Some(a)) => {
                let off = a.beat_offset * d.src_rate();
                off + ((d.pos - off) / b).floor() * b
            }
            _ => d.pos,
        };
        d.loop_ = Some((start.max(0.0), start.max(0.0) + len));
    }

    pub fn loop_scale(&mut self, deck: usize, factor: f64) {
        let d = &mut self.decks[deck];
        if let Some((s, e)) = d.loop_ {
            let len = ((e - s) * factor).max(d.src_rate() * 0.01);
            d.loop_ = Some((s, s + len));
            if d.pos >= s + len {
                d.pos = s + (d.pos - s) % len;
            }
        }
    }

    pub fn loop_exit(&mut self, deck: usize) {
        self.decks[deck].loop_ = None;
        self.decks[deck].loop_in = None;
    }

    /// Manual loop: first call marks IN, second marks OUT and engages.
    pub fn loop_mark(&mut self, deck: usize) {
        let d = &mut self.decks[deck];
        match d.loop_in.take() {
            Some(i) if d.pos > i + d.src_rate() * 0.01 => d.loop_ = Some((i, d.pos)),
            _ => d.loop_in = Some(d.pos),
        }
    }

    /// Turn key lock on (with a stretcher built off the audio thread) or off.
    /// Returns the old stretcher so it is freed outside the lock.
    pub fn set_keylock(&mut self, deck: usize, stretch: Option<Box<signalsmith_stretch::Stretch>>) -> Option<Box<signalsmith_stretch::Stretch>> {
        let d = &mut self.decks[deck];
        let latency = stretch.as_ref().map_or(0, |s| s.input_latency() + s.output_latency());
        let old = std::mem::replace(&mut d.stretch, stretch);
        d.keylock = d.stretch.is_some();
        d.ks_latency = latency;
        d.ks_pos = 0;
        d.ks_len = 0;
        d.ks_frac = 0.0;
        old
    }

    /// Hand down on the platter. Playing decks stop under the hand.
    pub fn scratch_start(&mut self, deck: usize) {
        let out_rate = self.out_rate as f64;
        let d = &mut self.decks[deck];
        if d.track.is_none() {
            return;
        }
        // Catching a thrown record: it was still spinning, so it springs back up when let go.
        let coasting = d.coast.take();
        let resume = match coasting {
            Some(c) => c.1 != 0.0,
            None => d.playing && !d.pause_when_silent,
        };
        let vel = match (coasting, d.spin_up) {
            (Some(c), _) => c.0,
            (None, Some((v0, _))) => v0,
            _ if resume => d.rate() * d.src_rate() / out_rate,
            _ => 0.0,
        };
        d.scratch = Some(Scratch { target: d.pos, goal: d.pos, glide: 0.0, last_move: std::time::Instant::now(), vel, resume });
        d.spin_up = None;
        d.bar_jump = None;
        d.pending_seek = None;
        d.pause_when_silent = false;
        d.playing = true;
        d.ended = false;
        d.env = 1.0;
        d.env_target = 1.0;
    }

    /// Hand on both records at once (scrubbing both decks): `deck` is the one being dragged; the
    /// other moves with it, scaled by their speeds so the beats stay in step.
    pub fn scratch_start_pair(&mut self, deck: usize) {
        let o = 1 - deck;
        self.scratch_start(deck);
        self.scratch_pair = None;
        if self.decks[o].track.is_some() && self.decks[deck].scratch.is_some() {
            let base = |d: &Deck| (d.tempo + d.nudge).max(0.01);
            let ratio = base(&self.decks[o]) / base(&self.decks[deck]);
            self.scratch_start(o);
            self.scratch_pair = Some((deck, ratio));
        }
    }

    /// Move the record by `delta_secs` (positive = forward).
    pub fn scratch_move(&mut self, deck: usize, delta_secs: f64) {
        if let Some((d, ratio)) = self.scratch_pair.filter(|(d, _)| *d == deck) {
            self.scratch_move_one(1 - d, delta_secs * ratio);
        }
        self.scratch_move_one(deck, delta_secs);
    }

    fn scratch_move_one(&mut self, deck: usize, delta_secs: f64) {
        let out_rate = self.out_rate as f64;
        let d = &mut self.decks[deck];
        let rate = d.src_rate();
        let max = d.track.as_ref().map_or(0.0, |t| t.decoded_frames() as f64 - 2.0).max(0.0);
        if let Some(sc) = d.scratch.as_mut() {
            // Spread the movement over about the time it took the hand (the gap since the last
            // update, within reason), instead of jumping the record there.
            let gap = sc.last_move.elapsed().as_secs_f64().clamp(0.008, 0.05);
            sc.last_move = std::time::Instant::now();
            sc.goal = (sc.goal + delta_secs * rate).clamp(0.0, max);
            sc.glide = (sc.goal - sc.target).abs() / (gap * out_rate);
        }
    }

    /// Hand off: spin back up to tempo if it was playing, otherwise stop right where the hand
    /// put it. `throw` is the record's speed as the hand let go (1 = normal play, negative =
    /// backwards): on a playing deck a fast flick keeps it spinning, easing to the motor's speed.
    pub fn scratch_end(&mut self, deck: usize, throw: f64) {
        if let Some((d, _)) = self.scratch_pair.take() {
            if d == deck {
                self.scratch_end_one(1 - d, throw);
            }
        }
        self.scratch_end_one(deck, throw);
    }

    fn scratch_end_one(&mut self, deck: usize, throw: f64) {
        let out_rate = self.out_rate as f64;
        let d = &mut self.decks[deck];
        if let Some(sc) = d.scratch.take() {
            d.ks_reset();
            if !sc.resume {
                // A paused record stays exactly where the hand left it: no throw, no coasting,
                // and no catching up on movement the platter hadn't followed yet.
                d.playing = false;
                d.env = 0.0;
                d.env_target = 0.0;
                d.pos = sc.goal;
                d.ended = false;
                return;
            }
            let normal = d.rate() * d.src_rate() / out_rate;
            let flung = throw * d.src_rate() / out_rate;
            if throw.abs() > 0.25 && throw.is_finite() {
                let flung = flung.clamp(-8.0 * d.src_rate() / out_rate, 8.0 * d.src_rate() / out_rate);
                // The motor pulls a playing record back to speed in under a quarter of a second; a
                // free one just slows on its friction (about 1.2x normal speed lost per second).
                let unit = d.src_rate() / out_rate / out_rate;
                d.coast = Some(if sc.resume { (flung, normal, 1.0 / (0.23 * out_rate), 0.3 * unit) } else { (flung, 0.0, 0.0, 1.2 * unit) });
            } else if sc.resume {
                d.spin_up = Some((sc.vel, 0.0));
            } else {
                d.playing = false;
                d.env = 0.0;
                d.env_target = 0.0;
            }
        }
    }

    /// Jump to the bar nearest `secs`, seamlessly: the deck finishes the bar it's in and carries
    /// on from the start of that one, so the beat never breaks. `now` (or a stopped deck, or no
    /// beat grid) jumps straight there.
    pub fn seek_on_bar(&mut self, deck: usize, secs: f64, now: bool) {
        let d = &self.decks[deck];
        let grid = d.analysis.as_ref().and_then(|a| Some((a.bpm?, a.beat_offset)));
        let running = d.playing && !d.pause_when_silent && d.scratch.is_none() && d.loop_.is_none();
        let (Some((bpm, off)), true, false) = (grid, running, now) else {
            self.seek(deck, secs);
            return;
        };
        let d = &mut self.decks[deck];
        let bar = 240.0 / bpm;
        let rate = d.src_rate();
        let max = d.track.as_ref().map_or(0, |t| t.decoded_frames()) as f64 - 1.0;
        let here = d.pos / rate;
        let to = (off + ((secs - off) / bar).round() * bar).max(0.0);
        let mut at = off + (((here - off) / bar).floor() + 1.0) * bar;
        // Too close to the line to fade out in time: take the one after.
        if at - here < 0.02 {
            at += bar;
        }
        if to * rate >= max.max(0.0) {
            self.seek(deck, secs);
            return;
        }
        d.bar_jump = Some((at * rate, to * rate));
    }

    /// Hot cue jump: CDJ style, starts playing if stopped.
    pub fn jump(&mut self, deck: usize, secs: f64) {
        let synced_follow = self.decks[deck].synced && self.decks[1 - deck].playing;
        self.seek(deck, secs);
        if !self.decks[deck].playing {
            if synced_follow {
                self.align_phase(deck);
            }
            self.decks[deck].start(true);
        }
    }

    /// Set the beat grid explicitly (user edit). Returns the old analysis to drop outside the lock.
    pub fn set_grid(&mut self, deck: usize, bpm: f64, offset: f64) -> Option<Arc<Analysis>> {
        let d = &mut self.decks[deck];
        let a = d.analysis.as_ref()?;
        let mut na = (**a).clone();
        na.bpm = Some(bpm.clamp(40.0, 250.0));
        na.beat_offset = offset.max(0.0);
        d.synced = false;
        d.analysis.replace(Arc::new(na))
    }

    /// Current grid of a deck: (bpm, offset, playhead secs).
    pub fn grid(&self, deck: usize) -> Option<(f64, f64, f64)> {
        let d = &self.decks[deck];
        let a = d.analysis.as_ref()?;
        Some((a.bpm?, a.beat_offset, d.pos_secs()))
    }

    /// Override a deck's BPM (user correction) and re-fit the beat grid to it.
    pub fn set_bpm(&mut self, deck: usize, bpm: f64) -> Option<Arc<Analysis>> {
        let d = &mut self.decks[deck];
        let a = d.analysis.as_ref()?;
        let mut na = (**a).clone();
        na.bpm = Some(bpm.clamp(40.0, 250.0));
        na.beat_offset = super::tempo::phase_for(&na.onset, bpm);
        d.synced = false;
        d.analysis.replace(Arc::new(na))
    }

    pub fn play(&mut self, deck: usize) {
        if self.decks[deck].ended {
            self.decks[deck].pos = 0.0;
        }
        // Starting the stopped leader while the other deck plays synced to it: the playing
        // deck keeps its tempo and leads; this one follows it.
        let other = 1 - deck;
        if !self.decks[deck].synced && self.decks[other].synced && self.decks[other].running() && self.decks[deck].bpm().is_some() {
            self.decks[other].synced = false;
            self.decks[other].pll = 0.0;
            if let (Some(lb), Some(fb)) = (self.decks[other].live_bpm(), self.decks[deck].bpm()) {
                let mut r = lb / fb;
                for m in [0.5, 2.0] {
                    if ((lb * m / fb) - 1.0).abs() < (r - 1.0).abs() {
                        r = lb * m / fb;
                    }
                }
                if (0.5..=1.5).contains(&r) {
                    self.decks[deck].tempo = r;
                    self.decks[deck].tempo_glide = None;
                }
            }
            self.make_follower(deck);
        }
        if self.decks[deck].synced && self.decks[1 - deck].playing {
            self.align_phase(deck);
        }
        self.decks[deck].start(true);
    }

    /// Move `deck` so its bars line up with the other deck's (downbeat on downbeat), by the
    /// shortest way (at most two beats either way).
    fn align_phase(&mut self, deck: usize) {
        let o = 1 - deck;
        let (Some(lbeats), Some(lb)) = (self.decks[o].beats(), self.decks[o].live_bpm()) else { return };
        let d = &mut self.decks[deck];
        let (Some(fbeats), Some(bpm)) = (d.beats(), d.bpm()) else { return };
        // Leader beats in this deck's beats (half / double time aware).
        let live = bpm * d.tempo.max(0.01);
        let m = [0.5, 1.0, 2.0].into_iter().min_by(|x, y| ((live / lb) - x).abs().total_cmp(&((live / lb) - y).abs())).unwrap_or(1.0);
        // Bars line up (downbeat on downbeat), or for a cue start just the beats.
        let span = if d.keep_bar { 1.0 } else { BAR_BEATS };
        let diff = (lbeats * m - fbeats + span / 2.0).rem_euclid(span) - span / 2.0;
        let beat_frames = 60.0 / bpm * d.src_rate();
        let p = (d.pos + diff * beat_frames).max(0.0);
        d.pll_offset = 0.0;
        // Keeping the cue's place in the bar: sync holds the bar offset it starts with.
        d.pll_learn = std::mem::take(&mut d.keep_bar);
        if d.playing && d.env > 0.0 {
            d.seek_frames(p);
        } else {
            d.pos = p;
        }
    }

    pub fn pause(&mut self, deck: usize) {
        self.decks[deck].stop();
    }

    /// Play/pause by hand (deck button, controller, phone). Starting a deck while the
    /// other one plays beat-matches it automatically: it takes the playing deck's tempo,
    /// lines up its beats and follows it (moving its tempo fader lets go).
    pub fn toggle(&mut self, deck: usize) {
        if self.decks[deck].playing && !self.decks[deck].pause_when_silent {
            self.pause(deck)
        } else {
            let other = 1 - deck;
            if self.decks[other].playing && !self.decks[deck].synced && self.transition.is_none() {
                self.sync(deck);
            }
            self.play(deck)
        }
    }

    pub fn seek(&mut self, deck: usize, secs: f64) {
        let d = &mut self.decks[deck];
        let max = d.track.as_ref().map_or(0, |t| t.decoded_frames()) as f64;
        let f = (secs * d.src_rate()).clamp(0.0, (max - 1.0).max(0.0));
        d.seek_frames(f);
    }

    /// CDJ-style cue: while playing jump back to the cue point and pause;
    /// while paused set the cue point here.
    pub fn cue(&mut self, deck: usize) {
        let d = &mut self.decks[deck];
        if d.playing && !d.pause_when_silent {
            let c = d.cue;
            d.stop();
            d.pending_seek = Some(c);
        } else {
            d.cue = d.pos;
        }
    }

    pub fn set_tempo(&mut self, deck: usize, tempo: f64) {
        let d = &mut self.decks[deck];
        d.tempo = tempo.clamp(0.5, 1.5);
        d.tempo_glide = None;
    }

    /// No tempo glide in progress on this deck.
    pub fn tempo_settled(&self, deck: usize) -> bool {
        self.decks[deck].tempo_glide.is_none()
    }

    pub fn glide_tempo(&mut self, deck: usize, target: f64, secs: f64) {
        let d = &mut self.decks[deck];
        let per_frame = (target - d.tempo).abs() / (secs * self.out_rate as f64).max(1.0);
        d.tempo_glide = Some((target, per_frame));
    }

    /// Match `deck`'s tempo to the other deck and line its bars up with the other deck's.
    pub fn sync(&mut self, deck: usize) -> bool {
        let other = 1 - deck;
        let (Some(target_bpm), Some(_)) = (self.decks[other].live_bpm(), self.decks[other].beat_phase()) else {
            return false;
        };
        let d = &mut self.decks[deck];
        let Some(bpm) = d.bpm() else { return false };
        // Pick the tempo multiple (half/double time) closest to 1.0.
        let mut ratio = target_bpm / bpm;
        for m in [0.5, 2.0] {
            if ((target_bpm * m) / bpm - 1.0).abs() < (ratio - 1.0).abs() {
                ratio = target_bpm * m / bpm;
            }
        }
        if !(0.5..=1.5).contains(&ratio) {
            return false;
        }
        d.tempo = ratio;
        d.tempo_glide = None;
        self.make_follower(deck);
        self.align_phase(deck);
        true
    }

    /// Set one stem's gain (0..1; 0 = muted). Index: vocals, drums, bass, other.
    pub fn set_stem(&mut self, deck: usize, stem: usize, gain: f32) {
        if stem < 4 {
            self.decks[deck].stem_target[stem] = gain.clamp(0.0, 1.5);
        }
    }

    /// Give a deck its separated stems (if it still has the same track loaded).
    pub fn attach_stems(&mut self, deck: usize, load_id: u64, stems: Arc<super::stems::Stems>) {
        if self.decks[deck].load_id == load_id {
            self.decks[deck].stems = Some(stems);
        }
    }

    /// `deck` follows the other deck (which becomes the leader).
    /// The next start of `deck` (from a hot cue) keeps its place in the bar under sync.
    pub fn keep_cue_bar(&mut self, deck: usize) {
        self.decks[deck].keep_bar = true;
    }

    pub fn make_follower(&mut self, deck: usize) {
        self.decks[deck].synced = true;
        self.decks[deck].pll = 0.0;
        self.decks[deck].pll_offset = 0.0;
        self.decks[deck].pll_hold = false;
        self.decks[deck].pll_learn = self.decks[deck].running();
        self.decks[1 - deck].synced = false;
        self.decks[1 - deck].pll = 0.0;
    }

    /// Beat sync, once per audio block: a synced deck takes the leader's tempo
    /// (so it follows tempo moves and glides) and a gentle phase-lock loop trims
    /// any drift, so the beats stay locked for the whole mix.
    fn follow_sync(&mut self) {
        // In the user's hands: being scratched, coasting from a throw, spinning back up, or
        // waiting to jump to another bar. Sync mustn't fight the hand (or jolt the other deck
        // while it's moved).
        let handled = |d: &Deck| d.scratch.is_some() || d.coast.is_some() || d.spin_up.is_some() || d.bar_jump.is_some();
        let mut paired = false;
        for f in 0..DECKS {
            let l = 1 - f;
            let active = self.decks[f].synced && self.decks[f].running() && self.decks[l].running() && !self.decks[l].synced;
            let (lb, fb) = match (self.decks[l].bpm(), self.decks[f].bpm()) {
                (Some(lb), Some(fb)) if active => (lb, fb),
                _ => continue,
            };
            // The leader's own speed: a settling bend on it isn't something to copy.
            let l_live = lb * ((self.decks[l].tempo + self.decks[l].nudge) * (1.0 + if self.sync_settle == Some(l) { 0.0 } else { self.decks[l].pll })).max(0.01);
            // Pick the octave (half/double time) nearest to where the follower already is.
            let cur = self.decks[f].tempo;
            let mut best = (1.0, l_live / fb);
            for m in [0.5, 2.0] {
                let r = l_live * m / fb;
                if (r - cur).abs() < (best.1 - cur).abs() {
                    best = (m, r);
                }
            }
            let (m, ratio) = best;
            if !(0.5..=1.5).contains(&ratio) {
                continue;
            }
            let (Some(lbeats), Some(fbeats)) = (self.decks[l].beats(), self.decks[f].beats()) else { continue };
            paired = true;
            let (hf, hl) = (handled(&self.decks[f]), handled(&self.decks[l]));
            if hf || hl {
                // Hold the phase where the hand puts it; tidy up once it's let go.
                self.decks[f].pll = 0.0;
                self.decks[l].pll = 0.0;
                self.sync_settle = Some(if hl && !hf { l } else { f });
                if !hf && self.decks[f].tempo_glide.is_none() {
                    self.decks[f].tempo = ratio;
                }
                continue;
            }
            if self.decks[f].tempo_glide.is_none() {
                self.decks[f].tempo = ratio;
            }
            // Phase error in follower beats; positive = follower is behind. Locked by the bar
            // (downbeat on downbeat), not just the beat, so phrases line up.
            let span = BAR_BEATS;
            let wrap = |x: f64| (x + span / 2.0).rem_euclid(span) - span / 2.0;
            let raw = wrap(lbeats * m - fbeats);
            if self.decks[f].pll_learn {
                // Already playing when it became the follower: keep its bar offset (to the beat).
                self.decks[f].pll_learn = false;
                self.decks[f].pll_offset = raw.round();
            }
            let beat_secs = 60.0 / (fb * self.decks[f].tempo.max(0.01));
            if let Some(x) = self.sync_settle {
                // Let go after moving a deck by hand: whole beats (where the user put the bar)
                // stay as they are; the fraction of a beat left over is taken up by the deck that
                // was moved, so the other deck plays on untouched.
                self.decks[f].pll_offset = raw.round();
                self.decks[f].pll_hold = false;
                let err_secs = (raw - raw.round()) * beat_secs;
                let d = &mut self.decks[x];
                // In the moved deck's direction: the follower catches up, the leader backs off.
                let sign = if x == f { 1.0 } else { -1.0 };
                if err_secs.abs() < 0.002 {
                    d.pll = 0.0;
                    self.sync_settle = None;
                } else if err_secs.abs() > 0.06 {
                    // Too far to slide: one declicked hop onto the beat.
                    if d.pending_seek.is_none() {
                        d.pll = 0.0;
                        let fade = if d.env > 0.0 { RAMP_FRAMES as f64 * d.env as f64 * d.rate() * d.src_rate() / d.out_rate_hint } else { 0.0 };
                        let p = (d.pos + sign * err_secs * d.rate() * d.src_rate() + fade).max(0.0);
                        d.seek_frames(p);
                        self.sync_settle = None;
                    }
                } else {
                    // Slide it in over about half a second, like a hand easing the platter.
                    d.pll = (sign * err_secs / 0.5).clamp(-0.04, 0.04);
                }
                continue;
            }
            let fd = &mut self.decks[f];
            if fd.nudge != 0.0 {
                fd.pll = 0.0;
                fd.pll_hold = true;
                continue;
            }
            if fd.pll_hold {
                // The user pushed it where they want it: keep that offset.
                fd.pll_hold = false;
                fd.pll_offset = raw;
            }
            let err = wrap(raw - fd.pll_offset);
            let err_secs = err * beat_secs;
            if err_secs.abs() > 0.06 && fd.pending_seek.is_none() {
                // Way off (a jump, or the grid was refined while loading): snap into phase.
                fd.pll = 0.0;
                // The seek happens after a declick fade-out, during which the leader moves on.
                let fade = if fd.env > 0.0 { RAMP_FRAMES as f64 * fd.env as f64 * fd.rate() * fd.src_rate() / fd.out_rate_hint } else { 0.0 };
                let p = (fd.pos + err * beat_secs * fd.src_rate() + fade).max(0.0);
                fd.seek_frames(p);
            } else if err_secs.abs() < 0.0015 {
                fd.pll = 0.0;
            } else {
                // Close the gap over ~2 s, bending the pitch by at most 0.6 % (inaudible).
                // The BPM shown leaves this correction out, so it doesn't wander.
                fd.pll = (err_secs / 2.0).clamp(-0.006, 0.006);
            }
        }
        if !paired {
            // No synced pair playing: nothing to correct.
            self.sync_settle = None;
            for d in self.decks.iter_mut() {
                d.pll = 0.0;
            }
        }
    }

    pub fn set_param(&mut self, deck: usize, name: &str, v: f64) {
        let d = &mut self.decks[deck];
        match name {
            "gain" => d.gain = v.clamp(0.0, 4.0) as f32,
            "volume" => d.volume = v.clamp(0.0, 1.0) as f32,
            "low" => d.eq[0] = v.clamp(0.0, 4.0) as f32,
            "mid" => d.eq[1] = v.clamp(0.0, 4.0) as f32,
            "high" => d.eq[2] = v.clamp(0.0, 4.0) as f32,
            "filter" => {
                d.filter = v.clamp(-1.0, 1.0) as f32;
                let f = d.filter;
                d.filt.set(f);
            }
            "tempo" => {
                // Manual moves slew (30 %/s) so the speed glides instead of stepping.
                let target = v.clamp(0.5, 1.5);
                let per_frame = 0.30 / self.out_rate as f64;
                let d = &mut self.decks[deck];
                d.tempo_glide = Some((target, per_frame));
                d.synced = false;
            }
            "tempo_reset" => {
                // Ease back to the track's own speed.
                let d = &self.decks[deck];
                let secs = ((d.tempo - 1.0).abs() / 0.05 * 1.5).clamp(0.3, 3.0);
                self.glide_tempo(deck, 1.0, secs);
                self.decks[deck].synced = false;
            }
            "tempo_target" => {
                // Report back the target the deck is gliding toward (no-op setter).
                let _ = v;
            }
            "nudge" => d.nudge = v.clamp(-0.2, 0.2),
            "echo" => d.echo.wet = v.clamp(0.0, 1.0) as f32,
            "reverb" => d.reverb.wet = v.clamp(0.0, 1.0) as f32,
            "echo_beats" => d.echo_beats = v.clamp(0.125, 4.0),
            "pfl" => d.pfl = v > 0.5,
            _ => {}
        }
    }

    /// Back to the dry track, keeping its tempo, sync and levels: loops off, EQ flat, filter
    /// open, echo and reverb off, every stem back in, any pitch bend let go.
    pub fn reset_fx(&mut self, deck: usize) {
        let d = &mut self.decks[deck];
        d.loop_ = None;
        d.loop_in = None;
        d.eq = [1.0; 3];
        d.filter = 0.0;
        d.filt.set(0.0);
        d.echo.wet = 0.0;
        d.reverb.wet = 0.0;
        d.nudge = 0.0;
        d.stem_target = [1.0; 4];
    }

    pub fn reset_mixer_channel(&mut self, deck: usize) {
        let d = &mut self.decks[deck];
        d.eq = [1.0; 3];
        d.filter = 0.0;
        d.filt.set(0.0);
        d.volume = 1.0;
        d.gain = 1.0;
        d.tempo = 1.0;
        d.tempo_glide = None;
    }

    pub fn set_crossfader(&mut self, x: f32) {
        self.crossfader = x.clamp(-1.0, 1.0);
    }

    pub fn cancel_transition_involving(&mut self, deck: usize) {
        if self.transition.as_ref().is_some_and(|t| t.from == deck || t.to == deck) {
            self.cancel_transition();
        }
    }

    /// Drop the transition; a travelling-tempo glide on the outgoing deck stops where it is.
    pub fn cancel_transition(&mut self) {
        if let Some(t) = self.transition.take() {
            if let TransitionKind::Fade { started: true, stem_mode: true, from_stems, to_stems, .. } = t.kind {
                self.decks[t.from].stem_target = from_stems;
                self.decks[t.to].stem_target = to_stems;
            }
            if t.meet_from.is_some() {
                self.decks[t.from].tempo_glide = None;
            }
        }
    }

    /// The Cancel button: back to how things were before the mix. The incoming deck stops,
    /// the crossfader returns to the outgoing side (smoothed), and the outgoing deck's filter
    /// and bass go back to where the DJ had them.
    pub fn abort_transition(&mut self) {
        let Some(t) = self.transition.take() else { return };
        let (from, to) = (t.from, t.to);
        if let TransitionKind::Fade { started: true, from_filter, from_low, stem_mode, from_stems, to_stems, .. } = t.kind {
            if self.decks[to].playing {
                self.decks[to].stop();
            }
            if stem_mode {
                self.decks[from].stem_target = from_stems;
                self.decks[to].stem_target = to_stems;
            }
            self.decks[to].eq[0] = 1.0;
            let d = &mut self.decks[from];
            d.eq[0] = from_low;
            d.filter = from_filter;
            d.filt.set(from_filter);
        }
        if let Some(t0) = t.meet_from {
            // Ease the outgoing track back to the tempo it had before the mix; the incoming
            // one (stopped) goes back to its own.
            self.glide_tempo(from, t0, 2.0);
            // (It's fading out over a few ms; its tempo display shouldn't stay bent.)
            let d = &mut self.decks[to];
            d.tempo = 1.0;
            d.tempo_glide = None;
            d.synced = false;
        }
        self.crossfader = side(from);
    }

    /// Gapless: start `to` exactly when `from` ends.
    pub fn arm_handoff(&mut self, from: usize, to: usize) {
        self.transition = Some(Transition { from, to, kind: TransitionKind::Handoff, style: MixStyle::Fade, meet: false, meet_from: None });
    }

    /// Crossfade from `from` to `to` over `secs`. With `on_beat`, the incoming
    /// deck starts on the outgoing deck's next beat.
    pub fn start_fade(&mut self, from: usize, to: usize, secs: f64, on_beat: bool) {
        self.start_mix(from, to, secs, on_beat, MixStyle::Fade, 1);
    }

    /// `quantum`: with `on_beat`, start on a beat index that's a multiple of this.
    pub fn start_mix(&mut self, from: usize, to: usize, secs: f64, on_beat: bool, style: MixStyle, quantum: u32) {
        let frames = (secs * self.out_rate as f64).max(1.0);
        let quantum = quantum.max(1);
        let beat_secs = self.decks[from].live_bpm().map_or(0.5, |b| 60.0 / b);
        let max_wait = ((quantum as f64 * beat_secs).max(1.0) + 0.3) * self.out_rate as f64;
        self.transition = Some(Transition {
            from,
            to,
            style,
            meet: false,
            meet_from: None,
            kind: TransitionKind::Fade {
                frames,
                elapsed: 0.0,
                start_x: self.crossfader,
                started: false,
                on_beat,
                waited: 0.0,
                last_beat: None,
                quantum,
                max_wait,
                from_filter: 0.0,
                from_low: 1.0,
                stem_mode: false,
                from_stems: [1.0; 4],
                to_stems: [1.0; 4],
            },
        });
    }

    /// Make the transition just started with `start_mix` a travelling-tempo mix (see `Transition::meet`).
    pub fn meet_tempo(&mut self) {
        if let Some(t) = self.transition.as_mut() {
            t.meet = true;
        }
    }

    /// One-button DJ transition: tempo-match `to` to the live deck, start it on the
    /// beat and mix across over `bars` bars in the chosen style.
    pub fn mix_to(&mut self, to: usize, bars: f64, style: MixStyle) -> Result<f64, &'static str> {
        self.mix_to_on(to, bars, style, None, None)
    }

    /// `mix_to`, starting on the next outgoing beat index that's a multiple of `force_quantum`
    /// when given (1 = the next beat) instead of picking beat or bar from where the track comes
    /// in, and bringing the track in from `in_secs` (snapped to a beat) instead of its cue point.
    pub fn mix_to_on(&mut self, to: usize, bars: f64, style: MixStyle, force_quantum: Option<u32>, in_secs: Option<f64>) -> Result<f64, &'static str> {
        let from = 1 - to;
        if self.decks[to].track.is_none() {
            return Err("load a track on the other deck first");
        }
        if !self.decks[from].playing {
            return Err("nothing is playing to mix out of");
        }
        let live_bpm = self.decks[from].live_bpm();
        let mut on_beat = false;
        let mut quantum = 1;
        if let (Some(ob), Some(ib)) = (live_bpm, self.decks[to].bpm()) {
            // Always beat-match (half / double time keeps the ratio within ~0.7..1.4).
            let ratio = octave_ratio(ob, ib);
            if (0.5..=1.5).contains(&ratio) {
                let d = &mut self.decks[to];
                d.tempo = ratio;
                d.tempo_glide = None;
                // Start from a beat on the incoming track (its cue point if set, else the nearest beat).
                // Already playing: leave it where it is, the follower lines the beats up.
                if let Some(a) = d.analysis.clone().filter(|_| !d.playing) {
                    let period = 60.0 / ib;
                    let from_secs = in_secs.unwrap_or(if d.cue > 0.0 { d.cue / d.src_rate() } else { d.pos_secs() });
                    d.keep_bar = in_secs.is_some();
                    let k = ((from_secs - a.beat_offset) / period).round().max(0.0);
                    d.pos = (a.beat_offset + k * period) * d.src_rate();
                    // Starting on a bar line? Then drop it in on the outgoing track's next bar too.
                    if (k as i64) % 4 == 0 {
                        quantum = 4;
                    }
                }
                self.make_follower(to);
                on_beat = true;
            }
        }
        if !self.decks[to].playing && matches!(style, MixStyle::BassSwap | MixStyle::Stems) {
            self.decks[to].eq[0] = 0.0;
        }
        let secs = match live_bpm {
            Some(b) => bars * 4.0 * 60.0 / b,
            None => bars * 2.0,
        };
        self.start_mix(from, to, secs, on_beat, style, force_quantum.unwrap_or(quantum));
        if on_beat {
            // Over the mix both tracks travel to the incoming one's own tempo.
            self.meet_tempo();
        }
        Ok(secs)
    }

    /// Instant switch to `to` (with a few ms of crossfade so it doesn't click).
    pub fn takeover(&mut self, to: usize) {
        let from = 1 - to;
        if !self.decks[from].playing {
            self.transition = None;
            self.crossfader = side(to);
            self.smooth_x = self.crossfader;
            self.decks[to].start(true);
            self.transition_seq += 1;
            self.last_transition_to = to;
            return;
        }
        self.start_fade(from, to, 0.03, false);
    }

    fn complete_transition(&mut self, to: usize) {
        self.transition = None;
        self.transition_seq += 1;
        self.last_transition_to = to;
    }

    // ---------- realtime ----------

    fn step_transition(&mut self) {
        let Some(mut tr) = self.transition.take() else { return };
        let (from, to) = (tr.from, tr.to);
        let style = tr.style;
        let meet = tr.meet;
        // Globally paused mid-mix: hold the crossfade where it is.
        if let TransitionKind::Fade { started: true, .. } = tr.kind {
            if !self.decks[from].playing && !self.decks[to].playing {
                self.transition = Some(tr);
                return;
            }
        }
        let mut done = false;
        match &mut tr.kind {
            TransitionKind::Handoff => {
                if self.decks[from].ended {
                    self.decks[to].start(false);
                    self.crossfader = side(to);
                    self.smooth_x = self.crossfader;
                    done = true;
                }
            }
            TransitionKind::Fade { frames, elapsed, start_x, started, on_beat, waited, last_beat, quantum, max_wait, from_filter, from_low, stem_mode, from_stems, to_stems } => {
                if !*started {
                    let go = if *on_beat {
                        let b = self.decks[from].beat_index();
                        let q = *quantum as i64;
                        let crossed = matches!((b, *last_beat), (Some(now), Some(prev)) if now != prev && now.rem_euclid(q) == 0);
                        *last_beat = b;
                        *waited += 1.0;
                        crossed || b.is_none() || !self.decks[from].playing || *waited > *max_wait
                    } else {
                        true
                    };
                    if go {
                        *from_filter = self.decks[from].filter;
                        *from_low = self.decks[from].eq[0];
                        if style == MixStyle::Stems {
                            let secs = *frames / self.out_rate as f64;
                            *stem_mode = self.decks[from].stems_cover(secs) && self.decks[to].stems_cover(secs);
                            *from_stems = self.decks[from].stem_target;
                            *to_stems = self.decks[to].stem_target;
                            if *stem_mode {
                                // The stems do the low-end swap; the EQ stays where it is.
                                self.decks[to].eq[0] = 1.0;
                            }
                        }
                        self.decks[to].start(*frames > RAMP_FRAMES as f64 * 4.0 && !*on_beat);
                        if *on_beat {
                            self.decks[to].env = 1.0;
                        }
                        // From a hot cue: sync keeps the cue's place in the bar (whole beats).
                        if std::mem::take(&mut self.decks[to].keep_bar) {
                            self.decks[to].pll_learn = true;
                        }
                        if meet && *on_beat && self.decks[to].synced && self.decks[to].tempo > 0.0 {
                            // The incoming deck follows the outgoing one; take the outgoing deck to where
                            // the incoming plays at 1.0, over the whole mix - but no faster than ~2 % a
                            // bar (a short mix leaves the rest to the tempo restore afterwards).
                            let secs = *frames / self.out_rate as f64;
                            let cur = self.decks[from].tempo;
                            let want = (cur / self.decks[to].tempo).clamp(0.5, 1.5);
                            let bar = self.decks[from].live_bpm().map_or(2.0, |b| 240.0 / b.max(1.0));
                            let max = (1.02f64).ln() * secs / bar;
                            let target = cur * (want / cur).ln().clamp(-max, max).exp();
                            tr.meet_from = Some(cur);
                            self.glide_tempo(from, target, secs);
                        }
                        *started = true;
                    }
                }
                if *started {
                    *elapsed += 1.0;
                    let t = (*elapsed / *frames).min(1.0) as f32;
                    // Eased (smoothstep): the outgoing track glides out with a gentle tail rather
                    // than still falling steeply when it stops, and the new one eases in.
                    let ease = t * t * (3.0 - 2.0 * t);
                    let stems_now = style == MixStyle::Stems && *stem_mode;
                    let x = if stems_now {
                        // Both decks sit at the centre for the middle of the mix: the stems are
                        // what move, so neither has to be faded down to keep things clear.
                        let s = |a: f32| {
                            let k = ((t - a) / 0.3).clamp(0.0, 1.0);
                            k * k * (3.0 - 2.0 * k)
                        };
                        0.5 * s(0.0) + 0.5 * s(0.7)
                    } else {
                        ease
                    };
                    self.crossfader = *start_x + (side(to) - *start_x) * x;
                    match style {
                        MixStyle::Fade => {}
                        MixStyle::Stems if stems_now => {
                            let (inc, out) = stem_blend(t);
                            for k in 0..4 {
                                self.decks[to].stem_target[k] = to_stems[k] * inc[k];
                                self.decks[from].stem_target[k] = from_stems[k] * out[k];
                            }
                        }
                        MixStyle::BassSwap | MixStyle::Stems => {
                            // Swap the low end exactly halfway (the EQ smoothing makes it a ~10 ms move).
                            // The basslines trade places across the middle tenth of the mix (about a
                            // bar of an 8-bar mix); the outgoing low end stays where the DJ had it until then.
                            let k = ((t - 0.45) / 0.1).clamp(0.0, 1.0);
                            let (lo_in, lo_out) = (k, *from_low * (1.0 - k));
                            self.decks[to].eq[0] = lo_in;
                            self.decks[from].eq[0] = lo_out;
                        }
                        MixStyle::Filter => {
                            // Sweep on from the filter already in use: deeper into a low-pass if one
                            // is on, otherwise a rising high-pass, never back through neutral.
                            let start = *from_filter;
                            let target = if start < -0.02 { -0.92 } else { 0.92 };
                            let k = (t * 1.15).min(1.0);
                            let f = start + (target - start) * k;
                            if (self.decks[from].filter - f).abs() > 0.004 {
                                self.decks[from].filter = f;
                                self.decks[from].filt.set(f);
                            }
                        }
                    }
                    if t >= 1.0 {
                        self.decks[from].stop();
                        if meet && self.decks[to].synced && (self.decks[to].tempo - 1.0).abs() < 0.01 {
                            // Arrived at its own tempo: let go of the stopped deck, land exactly on 1.0.
                            self.decks[to].synced = false;
                            self.decks[to].tempo = 1.0;
                            self.decks[to].tempo_glide = None;
                        }
                        // A real mix (not a few-ms track switch): optionally return to the track's own BPM.
                        if self.restore_tempo && *frames > 4800.0 && (self.decks[to].tempo - 1.0).abs() > 1e-6 {
                            let secs = ((self.decks[to].tempo - 1.0).abs() * 100.0 * 3.0).clamp(6.0, 24.0);
                            self.decks[to].synced = false;
                            self.glide_tempo(to, 1.0, secs);
                        }
                        if stems_now {
                            self.decks[from].stem_target = [1.0; 4];
                            self.decks[to].stem_target = *to_stems;
                        }
                        if style != MixStyle::Fade {
                            // Leave both channels neutral for the next mix.
                            let fd = &mut self.decks[from];
                            fd.eq[0] = 1.0;
                            fd.filter = 0.0;
                            fd.filt.set(0.0);
                            self.decks[to].eq[0] = 1.0;
                        }
                        done = true;
                    }
                }
            }
        }
        if done {
            self.complete_transition(to);
        } else {
            self.transition = Some(tr);
        }
    }

    /// Fill an interleaved output buffer.
    pub fn render(&mut self, out: &mut [f32], channels: usize) {
        self.rendered_at = Some(std::time::Instant::now());
        let channels = channels.max(1);
        self.follow_sync();
        let out_rate = self.out_rate as f64;
        let k = self.smooth_k;
        let out_rate_u = self.out_rate;
        let norm_k = 1.0 - (-1.0 / (2.0 * self.out_rate as f32)).exp();
        for d in &mut self.decks {
            if d.echo.active() {
                let secs = d.live_bpm().map_or(0.375, |b| d.echo_beats * 60.0 / b);
                d.echo.set_delay_secs(secs, out_rate_u);
            }
        }
        // The deck sampler loops lock to: audible, playing, with a beat grid.
        let master = (0..DECKS)
            .filter(|&i| self.decks[i].playing && self.decks[i].bpm().is_some())
            .max_by(|&a, &b| {
                let w = |i: usize| self.decks[i].volume * if i == 0 { 1.0 - self.crossfader } else { 1.0 + self.crossfader };
                w(a).partial_cmp(&w(b)).unwrap_or(std::cmp::Ordering::Equal)
            });
        let pads_active = self.pads.iter().any(|p| p.playing || p.pending);
        if self.pads.iter().any(|p| p.pending) && (master.is_none() || self.pad_quant == 0) {
            // Nothing to wait for: start now.
            for p in self.pads.iter_mut().filter(|p| p.pending) {
                p.begin();
            }
        }
        for frame in out.chunks_mut(channels) {
            let mut cue = (0.0f32, 0.0f32);
            if self.transition.is_some() {
                self.step_transition();
            }
            self.smooth_x += (self.crossfader - self.smooth_x) * k;
            let t = (self.smooth_x + 1.0) * 0.5 * std::f32::consts::FRAC_PI_2;
            let xg = [t.cos(), t.sin()];

            let mut mix = (0.0f32, 0.0f32);
            for (di, d) in self.decks.iter_mut().enumerate() {
                // Glides only move while the deck plays (a paused ramp resumes where it was).
                if let Some((target, per)) = d.tempo_glide.filter(|_| d.playing) {
                    let delta = target - d.tempo;
                    if delta.abs() <= per {
                        d.tempo = target;
                        d.tempo_glide = None;
                    } else {
                        d.tempo += per * delta.signum();
                    }
                }
                // declick envelope
                if d.env != d.env_target {
                    let step = 1.0 / RAMP_FRAMES;
                    if d.env < d.env_target {
                        d.env = (d.env + step).min(d.env_target);
                    } else {
                        d.env = (d.env - step).max(d.env_target);
                    }
                }
                if d.env <= 0.0 && d.env_target <= 0.0 {
                    if let Some(p) = d.pending_seek.take() {
                        d.pos = p;
                        d.ended = false;
                        d.ks_reset();
                        if !d.pause_when_silent {
                            d.env_target = 1.0;
                        }
                    }
                    if d.pause_when_silent {
                        d.playing = false;
                        d.pause_when_silent = false;
                    }
                }
                let target_gain = d.gain * d.volume * xg[di];
                d.smooth_gain += (target_gain - d.smooth_gain) * k;
                for b in 0..3 {
                    d.smooth_eq[b] += (d.eq[b] - d.smooth_eq[b]) * k;
                }
                if !d.playing || d.track.is_none() {
                    d.level *= self.meter_decay;
                    continue;
                }
                let normal = d.rate() * d.src_rate() / out_rate;
                let (dpos, src_rate) = (d.pos, d.src_rate());
                // Bar jump: fade out just before the bar line so the jump lands right on it.
                if let Some((at, to)) = d.bar_jump {
                    if d.scratch.is_none() && d.pending_seek.is_none() && dpos + RAMP_FRAMES as f64 * normal >= at {
                        d.bar_jump = None;
                        d.pending_seek = Some(to + (dpos + RAMP_FRAMES as f64 * normal - at).max(0.0));
                        d.env_target = 0.0;
                    }
                }
                let step = if let Some(sc) = d.scratch.as_mut() {
                    // The steering point glides to where the hand is, then a critically damped
                    // follower has the platter chase it: bursts of pointer updates become smooth,
                    // continuous motion with the inertia of a real record.
                    let gap = sc.goal - sc.target;
                    sc.target = if gap.abs() <= sc.glide { sc.goal } else { sc.target + sc.glide * gap.signum() };
                    let want = (sc.target - dpos) / (0.018 * out_rate);
                    let max = 8.0 * src_rate / out_rate;
                    sc.vel += (want.clamp(-max, max) - sc.vel) * (1.0 / (0.007 * out_rate));
                    sc.vel
                } else if let Some((v, to, k, lin)) = d.coast.as_mut() {
                    *v += (*to - *v) * *k;
                    let left = *to - *v;
                    *v += left.signum() * left.abs().min(*lin);
                    if dpos + *v < 0.0 {
                        *v = 0.0; // ran back to the start
                    }
                    let v = *v;
                    if (v - *to).abs() < 1e-6 * src_rate / out_rate {
                        let stop = *to == 0.0;
                        d.coast = None;
                        if stop {
                            d.playing = false;
                            d.env = 0.0;
                            d.env_target = 0.0;
                        }
                    }
                    v
                } else if let Some((v0, t)) = d.spin_up.as_mut() {
                    *t += 1.0 / (0.053 * out_rate);
                    if *t >= 1.0 {
                        let v = normal;
                        d.spin_up = None;
                        v
                    } else {
                        *v0 + (normal - *v0) * *t
                    }
                } else {
                    normal
                };
                let (l, r) = if d.keylock_active() { d.keylock_frame(out_rate) } else { d.next_frame(step) };
                // Isolator EQ costs nothing until a knob leaves unity.
                let flat = d.eq == [1.0; 3] && d.smooth_eq.iter().all(|g| (g - 1.0).abs() < 1e-4);
                let (l, r) = if flat {
                    d.eq_bypassed = true;
                    (l, r)
                } else {
                    if d.eq_bypassed {
                        d.eq_dsp.reset();
                        d.eq_bypassed = false;
                    }
                    let g = d.smooth_eq;
                    (d.eq_dsp.process(0, l, &g), d.eq_dsp.process(1, r, &g))
                };
                let l = d.filt.process(0, l);
                let r = d.filt.process(1, r);
                let (l, r) = if d.echo.active() { d.echo.process(l, r) } else { (l, r) };
                let (l, r) = if d.reverb.active() { d.reverb.process(l, r) } else { (l, r) };
                d.norm_s += (d.norm - d.norm_s) * norm_k;
                let l = l * d.env * d.norm_s;
                let r = r * d.env * d.norm_s;
                // pre-fader (post-trim) meter, which is what a DJ wants to see
                let peak = l.abs().max(r.abs()) * d.gain;
                d.level = if peak > d.level { peak } else { d.level * self.meter_decay };
                mix.0 += l * d.smooth_gain;
                mix.1 += r * d.smooth_gain;
                if d.pfl {
                    cue.0 += l * d.gain;
                    cue.1 += r * d.gain;
                }
            }
            let mut mix = mix;
            if pads_active {
                let (mb, mbpm) = match master {
                    Some(m) => {
                        let d = &self.decks[m];
                        let a = d.analysis.as_ref();
                        let bpm = d.bpm().unwrap_or(120.0);
                        let beats = (d.pos_secs() - a.map_or(0.0, |a| a.beat_offset)) * bpm / 60.0;
                        (Some(beats), d.live_bpm())
                    }
                    None => (None, None),
                };
                // Quantised presses start as the music crosses a beat / bar line.
                if let Some(b) = mb {
                    let q = self.pad_quant.max(1) as f64;
                    if let Some(last) = self.pad_last_beats {
                        if (b / q).floor() > (last / q).floor() && b - last < 1.0 {
                            for p in self.pads.iter_mut().filter(|p| p.pending) {
                                p.begin();
                            }
                        }
                    }
                    self.pad_last_beats = Some(b);
                } else {
                    self.pad_last_beats = None;
                }
                for p in self.pads.iter_mut() {
                    let (l, r) = p.next(out_rate, mb, mbpm);
                    mix.0 += l;
                    mix.1 += r;
                }
            }
            let mix = if self.master_eq.active() { self.master_eq.process(mix.0, mix.1) } else { mix };
            let mix = self.limiter.process(mix.0, mix.1);
            // Visualiser taps the mix before master volume, so it moves even when you're quiet.
            self.viz[self.viz_pos] = mix;
            self.viz_pos = (self.viz_pos + 1) % VIZ_N;
            if let Some(bc) = self.broadcast.as_mut() {
                if bc.slots() >= 2 {
                    let _ = bc.push(soft_clip(mix.0));
                    let _ = bc.push(soft_clip(mix.1));
                }
            }
            let l = soft_clip(mix.0 * self.master);
            let r = soft_clip(mix.1 * self.master);
            if let Some(rec) = self.recorder.as_mut() {
                if rec.slots() >= 2 {
                    let _ = rec.push(l);
                    let _ = rec.push(r);
                    self.rec_frames += 1;
                } else {
                    self.rec_dropped += 1;
                }
            }
            let peak = l.abs().max(r.abs());
            self.master_level = if peak > self.master_level { peak } else { self.master_level * self.meter_decay };
            let (l, r, cue) = if self.local_mute { (0.0, 0.0, (0.0, 0.0)) } else { (l, r, cue) };
            if self.cue_split && channels >= 2 {
                // Laptop DJ mode: master in the left ear, headphone cue in the right.
                frame[0] = (l + r) * 0.5;
                frame[1] = soft_clip((cue.0 + cue.1) * 0.5 * self.cue_volume);
                for s in frame.iter_mut().skip(2) {
                    *s = 0.0;
                }
            } else if channels == 1 {
                frame[0] = (l + r) * 0.5;
            } else {
                frame[0] = l;
                frame[1] = r;
                for s in frame.iter_mut().skip(2) {
                    *s = 0.0;
                }
            }
        }
    }

    /// The last VIZ_N output samples in mono, oldest first.
    pub fn viz_samples(&self, out: &mut [f32; VIZ_N]) {
        let (a, b) = self.viz.split_at(self.viz_pos);
        for (o, (l, r)) in out.iter_mut().zip(b.iter().chain(a)) {
            *o = (l + r) * 0.5;
        }
    }

    /// Each channel's level over the last VIZ_N output samples: (mean of |sample|, peak).
    pub fn viz_levels(&self) -> [(f32, f32); 2] {
        let mut out = [(0f32, 0f32); 2];
        for &(l, r) in self.viz.iter() {
            for (o, x) in out.iter_mut().zip([l.abs(), r.abs()]) {
                o.0 += x;
                o.1 = o.1.max(x);
            }
        }
        out.map(|(sum, peak)| (sum / VIZ_N as f32, peak))
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        EngineSnapshot {
            age: self.rendered_at.map_or(0.0, |t| t.elapsed().as_secs_f64()),
            decks: [self.deck_snapshot(0), self.deck_snapshot(1)],
            crossfader: self.crossfader,
            master: self.master,
            master_level: self.master_level,
            transitioning: matches!(
                &self.transition,
                Some(Transition { kind: TransitionKind::Fade { started: true, frames, .. }, .. }) if *frames > 4800.0
            ),
            output_error: self.output_error.clone(),
            cue_split: self.cue_split,
            cue_volume: self.cue_volume,
            restore_tempo: self.restore_tempo,
            spectrum: Vec::new(),
            wave: Vec::new(),
            recording: self.recorder.as_ref().map(|_| self.rec_frames as f64 / self.out_rate as f64),
            pad_quant: self.pad_quant,
            pads: self
                .pads
                .iter()
                .map(|p| PadSnapshot {
                    loaded: p.sample.is_some(),
                    name: p.name.clone(),
                    playing: p.playing && p.env_target > 0.0,
                    pending: p.pending,
                    looped: p.looped,
                    beats: p.beats,
                    gain: p.gain,
                    mode: p.mode,
                    trimmed: !p.looped && (p.start > 0.0 || p.end < 1.0),
                    start: p.start,
                    end: p.end,
                    progress: p.progress(),
                })
                .collect(),
            mix_progress: match &self.transition {
                Some(Transition { kind: TransitionKind::Fade { started, frames, elapsed, .. }, to, .. }) if *frames > 4800.0 => {
                    Some(MixProgress { to: *to, progress: if *started { (*elapsed / *frames) as f32 } else { 0.0 } })
                }
                _ => None,
            },
        }
    }

    fn deck_snapshot(&self, i: usize) -> DeckSnapshot {
        let d = &self.decks[i];
        let t = d.track.as_ref();
        DeckSnapshot {
            load_id: d.load_id,
            loaded: t.is_some(),
            playing: d.playing && !d.pause_when_silent,
            pos: d.pos_secs(),
            duration: d.length_secs(),
            decoded: t.map_or(0.0, |t| t.decoded_frames() as f64 / t.sample_rate as f64),
            done: t.is_some_and(|t| t.is_done()),
            buffering: d.buffering && d.playing,
            ended: d.ended,
            tempo: d.tempo,
            tempo_target: d.tempo_glide.map_or(d.tempo, |g| g.0),
            // Without the sync phase-lock correction: it moves the tempo shown by fractions of a
            // BPM back and forth, which reads as wandering. (Positions still come from `pos`.)
            rate: ((d.tempo + d.nudge).max(0.01)),
            gain: d.gain,
            volume: d.volume,
            eq: d.eq,
            filter: d.filter,
            cue: d.cue / d.src_rate(),
            bpm: d.bpm(),
            bpm_detected: d.analysis.as_ref().and_then(|a| a.detected_bpm),
            key: d.analysis.as_ref().and_then(|a| a.key).map(|k| KeyInfo { tonic: k.tonic, minor: k.minor, camelot: k.camelot() }),
            beat_offset: d.analysis.as_ref().map_or(0.0, |a| a.beat_offset),
            analyzed: d.analysis.is_some(),
            analysis_partial: d.analysis.as_ref().is_some_and(|a| a.partial),
            analyzed_secs: d.analysis.as_ref().map_or(0.0, |a| a.covered),
            synced: d.synced,
            stems: d.stems.is_some(),
            stems_ready: d.stems.as_ref().map_or(0.0, |s| s.ready_frames() as f64 / s.frames.max(1) as f64) as f32,
            stem_map: d.stems.as_ref().map_or(String::new(), |s| s.chunk_map().iter().map(|&c| if c != 0 { '1' } else { '0' }).collect()),
            stem_chunk_secs: d.stems.as_ref().map_or(0, |s| s.chunk_frames()) as f64 / super::stems::RATE as f64,
            bar_jump: d.bar_jump.map(|j| (j.0 / d.src_rate(), j.1 / d.src_rate())),
            stem_gain: d.stem_target,
            level: d.level,
            loop_start: d.loop_.map(|l| l.0 / d.src_rate()),
            loop_end: d.loop_.map(|l| l.1 / d.src_rate()),
            loop_in: d.loop_in.map(|l| l / d.src_rate()),
            echo: d.echo.wet,
            reverb: d.reverb.wet,
            echo_beats: d.echo_beats,
            pfl: d.pfl,
            scratching: d.scratch.is_some(),
            norm_db: 20.0 * d.norm.max(1e-6).log10(),
            keylock: d.keylock,
        }
    }
}

#[derive(Serialize, Clone, Copy)]
pub struct KeyInfo {
    pub tonic: u8,
    pub minor: bool,
    pub camelot: u8,
}

#[derive(Serialize, Clone)]
pub struct DeckSnapshot {
    pub load_id: u64,
    pub loaded: bool,
    pub playing: bool,
    pub pos: f64,
    pub duration: f64,
    pub decoded: f64,
    pub done: bool,
    pub buffering: bool,
    pub ended: bool,
    pub tempo: f64,
    /// Where the tempo is heading (equals `tempo` when not gliding).
    pub tempo_target: f64,
    pub rate: f64,
    pub gain: f32,
    pub volume: f32,
    pub eq: [f32; 3],
    pub filter: f32,
    pub cue: f64,
    pub bpm: Option<f64>,
    pub bpm_detected: Option<f64>,
    pub key: Option<KeyInfo>,
    pub beat_offset: f64,
    pub analyzed: bool,
    /// Analysis so far only covers part of the track (still loading): BPM is provisional.
    pub analysis_partial: bool,
    pub analyzed_secs: f64,
    /// Beat-synced to the other deck (follows its tempo and phase).
    pub synced: bool,
    /// Stems are separated (or separating) and loaded for this track.
    pub stems: bool,
    /// How much of the track the stems cover so far (1 when finished).
    pub stems_ready: f32,
    /// Which parts are separated while it's still going: a '1' or '0' per chunk of
    /// `stem_chunk_secs` seconds of the track (empty once finished).
    pub stem_map: String,
    pub stem_chunk_secs: f64,
    /// A click-to-seek waiting for the bar line: (jumps at, lands on), track seconds.
    pub bar_jump: Option<(f64, f64)>,
    /// Stem gains: vocals, drums, bass, other.
    pub stem_gain: [f32; 4],
    pub level: f32,
    pub loop_start: Option<f64>,
    pub loop_end: Option<f64>,
    pub loop_in: Option<f64>,
    pub echo: f32,
    pub reverb: f32,
    pub echo_beats: f64,
    pub pfl: bool,
    pub scratching: bool,
    pub norm_db: f32,
    pub keylock: bool,
}

#[derive(Serialize, Clone)]
pub struct EngineSnapshot {
    /// Seconds since the audio callback last ran: how old the deck positions are. A playing
    /// deck is really at `pos + age * rate` (0 before the output has started).
    pub age: f64,
    pub decks: [DeckSnapshot; DECKS],
    pub crossfader: f32,
    pub master: f32,
    pub master_level: f32,
    pub transitioning: bool,
    pub output_error: Option<String>,
    pub cue_split: bool,
    pub cue_volume: f32,
    pub restore_tempo: bool,
    /// Log-spaced spectrum bands (0..255), filled in by the conductor when playing.
    pub spectrum: Vec<u8>,
    /// Oscilloscope trace of the master output (-127..127), trigger-aligned; filled by the conductor.
    pub wave: Vec<i8>,
    /// Seconds recorded so far, while recording.
    pub recording: Option<f64>,
    pub pads: Vec<PadSnapshot>,
    /// Sampler quantise (0 off, 1 beat, 4 bar).
    pub pad_quant: u32,
    /// A timed mix in progress (Auto DJ or the Mix button).
    pub mix_progress: Option<MixProgress>,
}

#[derive(Serialize, Clone)]
pub struct PadSnapshot {
    pub loaded: bool,
    pub name: String,
    pub playing: bool,
    /// Waiting for the next beat / bar (quantise).
    pub pending: bool,
    pub looped: bool,
    pub beats: f64,
    pub gain: f32,
    pub mode: PadMode,
    pub trimmed: bool,
    /// Trim points (fractions of the sample).
    pub start: f64,
    pub end: f64,
    pub progress: f32,
}

#[derive(Serialize, Clone, Copy)]
pub struct MixProgress {
    pub to: usize,
    pub progress: f32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::analysis::Analysis;
    use std::sync::atomic::AtomicBool;

    fn tone_track(secs: f64, rate: u32) -> Arc<TrackBuffer> {
        let n = (secs * rate as f64) as usize;
        let t = TrackBuffer::new(rate, n, n, Arc::new(AtomicBool::new(false)));
        let mut v = Vec::with_capacity(n * 2);
        for i in 0..n {
            let s = ((i as f64 * 0.05).sin() * 16000.0) as i16;
            v.push(s);
            v.push(s);
        }
        t.push(&v);
        t.finish();
        Arc::new(t)
    }

    fn run(e: &mut Engine, secs: f64) -> Vec<f32> {
        let mut out = vec![0f32; (secs * e.out_rate as f64) as usize * 2];
        for c in out.chunks_mut(1024) {
            e.render(c, 2);
        }
        out
    }

    /// The positions move a buffer at a time; the snapshot says how old they are, so a view
    /// can place the playhead between two buffers instead of guessing when they changed.
    #[test]
    fn snapshot_says_how_old_the_positions_are() {
        let mut e = Engine::new(48000);
        assert_eq!(e.snapshot().age, 0.0, "nothing rendered yet");
        e.load(0, tone_track(2.0, 48000), 1);
        e.play(0);
        run(&mut e, 0.1);
        let fresh = e.snapshot();
        assert!(fresh.age < 0.02, "just rendered: {}", fresh.age);
        std::thread::sleep(std::time::Duration::from_millis(30));
        let later = e.snapshot();
        assert_eq!(later.decks[0].pos, fresh.decks[0].pos);
        assert!(later.age >= 0.03 && later.age >= fresh.age + 0.03, "aged: {} -> {}", fresh.age, later.age);
        run(&mut e, 0.01);
        assert!(e.snapshot().age < 0.02);
    }

    #[test]
    fn gapless_handoff_has_no_gap() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(0.5, 48000), 1);
        e.load(1, tone_track(0.5, 48000), 2);
        e.play(0);
        e.arm_handoff(0, 1);
        let out = run(&mut e, 0.9);
        assert_eq!(e.transition_seq, 1);
        assert!(e.decks[1].playing);
        // Look for a run of silence across the boundary (after the start ramp).
        let mut longest_silence = 0;
        let mut cur = 0;
        for f in out.chunks(2).skip(2000).take(40000) {
            if f[0].abs() < 1e-6 { cur += 1 } else { cur = 0 }
            longest_silence = longest_silence.max(cur);
        }
        // a sine crosses zero briefly; anything longer than a few samples would be a gap
        assert!(longest_silence < 4, "gap of {longest_silence} samples");
    }

    #[test]
    fn crossfade_completes_and_stops_outgoing() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(4.0, 48000), 1);
        e.load(1, tone_track(4.0, 48000), 2);
        e.play(0);
        run(&mut e, 0.2);
        e.start_fade(0, 1, 1.0, false);
        run(&mut e, 1.3);
        assert!(e.transition.is_none());
        assert_eq!(e.last_transition_to, 1);
        assert!(!e.decks[0].playing);
        assert!(e.decks[1].playing);
        assert!((e.crossfader - 1.0).abs() < 1e-6);
    }

    #[test]
    fn synced_deck_starts_in_phase() {
        use super::super::analysis::Analysis;
        let mut e = Engine::new(48000);
        e.load(0, tone_track(20.0, 48000), 1);
        e.load(1, tone_track(20.0, 48000), 2);
        let an = |bpm: f64, off: f64| Arc::new(Analysis { bpm: Some(bpm), detected_bpm: Some(bpm), detected_offset: off, key: None, onset: vec![], beat_offset: off, waveform: vec![], intro_start: 0.0, outro_end: 20.0, partial: false, covered: 20.0 });
        e.set_analysis(0, 1, an(128.0, 0.10));
        e.set_analysis(1, 2, an(123.0, 0.37));
        e.play(0);
        run(&mut e, 0.5);
        assert!(e.sync(1));
        run(&mut e, 0.3); // deck A moves on while B waits
        e.play(1);
        run(&mut e, 0.5);
        let (pa, pb) = (e.decks[0].beat_phase().unwrap(), e.decks[1].beat_phase().unwrap());
        let mut d = (pa - pb).abs();
        d = d.min(1.0 - d);
        assert!(d < 0.01, "phase error {d}");
        assert!((e.decks[1].live_bpm().unwrap() - 128.0).abs() < 1e-6);
    }

    fn grid(bpm: f64, off: f64, len: f64) -> Arc<Analysis> {
        Arc::new(Analysis { bpm: Some(bpm), detected_bpm: Some(bpm), detected_offset: off, key: None, onset: vec![], beat_offset: off, waveform: vec![], intro_start: 0.0, outro_end: len, partial: false, covered: len })
    }

    fn phase_err_secs(e: &Engine, f: usize) -> f64 {
        let (lb, fb) = (e.decks[1 - f].beats().unwrap(), e.decks[f].beats().unwrap());
        let mut d = (lb - fb).rem_euclid(1.0);
        if d > 0.5 {
            d -= 1.0;
        }
        d.abs() * 60.0 / e.decks[f].live_bpm().unwrap()
    }

    /// A synced deck keeps following when the leader's tempo moves, and the
    /// phase lock pulls a small drift back in without a jump.
    #[test]
    fn sync_follows_tempo_and_locks_phase() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(40.0, 48000), 1);
        e.load(1, tone_track(40.0, 48000), 2);
        e.set_analysis(0, 1, grid(128.0, 0.10, 40.0));
        e.set_analysis(1, 2, grid(124.0, 0.31, 40.0));
        e.play(0);
        run(&mut e, 0.4);
        assert!(e.sync(1));
        e.play(1);
        run(&mut e, 1.0);
        assert!(phase_err_secs(&e, 1) < 0.002);
        // Leader speeds up 3 % over 2 s: the follower comes along.
        e.glide_tempo(0, 1.03, 2.0);
        run(&mut e, 3.0);
        let (la, lb) = (e.decks[0].live_bpm().unwrap(), e.decks[1].live_bpm().unwrap());
        assert!((la - 128.0 * 1.03).abs() < 1e-6);
        assert!((lb - la).abs() < la * 0.009, "follower {lb} vs leader {la}");
        assert!(phase_err_secs(&e, 1) < 0.003, "err {}", phase_err_secs(&e, 1));
        // 25 ms of drift (as if the grid were slightly off) is corrected smoothly.
        e.decks[1].pos -= 0.025 * 48000.0;
        let before = e.decks[1].pos;
        run(&mut e, 0.05);
        assert!(e.decks[1].pos > before, "no jump back");
        assert!(e.decks[1].pll > 0.0, "speeds up to catch up");
        run(&mut e, 8.0);
        assert!(phase_err_secs(&e, 1) < 0.002, "still off by {}", phase_err_secs(&e, 1));
        assert!(e.decks[1].pll.abs() < 0.002);
    }

    /// A filter the DJ already has on the outgoing deck is carried through a Filter mix,
    /// never snapped back to neutral first.
    #[test]
    fn filter_mix_continues_from_the_current_filter() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(40.0, 48000), 1);
        e.load(1, tone_track(40.0, 48000), 2);
        e.set_analysis(0, 1, grid(120.0, 0.0, 40.0));
        e.set_analysis(1, 2, grid(120.0, 0.0, 40.0));
        e.play(0);
        e.set_crossfader(-1.0);
        e.set_param(0, "filter", -0.5); // low-pass on
        run(&mut e, 0.5);
        e.mix_to(1, 2.0, MixStyle::Filter).unwrap();
        let mut max_f = f32::MIN;
        for _ in 0..60 {
            run(&mut e, 0.1);
            if e.transition.is_none() {
                break;
            }
            max_f = max_f.max(e.decks[0].filter);
        }
        assert!(max_f <= -0.5 + 1e-3, "filter jumped back towards neutral: {max_f}");
    }

    /// Loading a new track onto the leader while the synced deck plays: the playing deck
    /// keeps its tempo and leads; the new track follows it once started.
    #[test]
    fn new_track_on_the_leader_follows_the_playing_deck() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(40.0, 48000), 1);
        e.load(1, tone_track(40.0, 48000), 2);
        e.set_analysis(0, 1, grid(128.0, 0.10, 40.0));
        e.set_analysis(1, 2, grid(124.0, 0.31, 40.0));
        e.play(0);
        run(&mut e, 0.4);
        assert!(e.sync(1));
        e.play(1);
        run(&mut e, 1.0);
        let b_bpm = e.decks[1].bpm().unwrap() * e.decks[1].tempo;
        assert!((b_bpm - 128.0).abs() < 0.01);
        // Stop A and load a 140 BPM track onto it.
        e.toggle(0);
        run(&mut e, 0.2);
        e.load(0, tone_track(40.0, 48000), 3);
        e.set_analysis(0, 3, grid(140.0, 0.05, 40.0));
        run(&mut e, 0.5);
        assert!(!e.decks[1].synced && e.decks[0].synced, "B leads now, A follows");
        assert!((e.decks[1].bpm().unwrap() * e.decks[1].tempo - b_bpm).abs() < 1e-9, "B kept its tempo");
        // Start A: it comes in at B's tempo, B doesn't budge.
        e.play(0);
        run(&mut e, 1.0);
        assert!((e.decks[1].bpm().unwrap() * e.decks[1].tempo - b_bpm).abs() < 1e-9);
        assert!((e.decks[0].bpm().unwrap() * e.decks[0].tempo - b_bpm).abs() < 0.05, "A matched B");
    }

    /// Big phase errors (a jump) snap straight back into phase instead of a long bend.
    #[test]
    fn sync_snaps_after_a_jump() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(30.0, 48000), 1);
        e.load(1, tone_track(30.0, 48000), 2);
        e.set_analysis(0, 1, grid(120.0, 0.0, 30.0));
        e.set_analysis(1, 2, grid(120.0, 0.0, 30.0));
        e.play(0);
        run(&mut e, 0.2);
        e.sync(1);
        e.play(1);
        run(&mut e, 0.5);
        e.seek(1, 10.13); // a quarter beat off
        run(&mut e, 0.3);
        assert!(phase_err_secs(&e, 1) < 0.002, "err {}", phase_err_secs(&e, 1));
    }

    /// With a bar quantum the incoming deck waits for the outgoing deck's next bar line.
    #[test]
    fn quantised_mix_starts_on_the_bar() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(30.0, 48000), 1);
        e.load(1, tone_track(30.0, 48000), 2);
        e.set_analysis(0, 1, grid(120.0, 0.05, 30.0));
        e.set_analysis(1, 2, grid(120.0, 0.20, 30.0));
        e.play(0);
        run(&mut e, 0.9); // mid-bar
        e.decks[1].pos = 0.20 * 48000.0; // incoming on its first downbeat
        e.make_follower(1);
        e.start_mix(0, 1, 4.0, true, MixStyle::Fade, 4);
        let mut started_at = None;
        for _ in 0..400 {
            run(&mut e, 0.01);
            if e.decks[1].playing && started_at.is_none() {
                started_at = Some(e.decks[0].beats().unwrap() - e.decks[1].beats().unwrap());
            }
        }
        let d = started_at.expect("never started");
        let off = d.rem_euclid(4.0).min(4.0 - d.rem_euclid(4.0));
        assert!(off < 0.01, "incoming landed {d} beats off the bar");
    }

    /// A travelling-tempo mix from 120 into 126 BPM: the incoming deck starts matched to 120
    /// and arrives at its own 126 (tempo 1.0) as the mix completes, no longer synced.
    #[test]
    fn meeting_mix_lands_incoming_at_its_own_tempo() {
        let mut e = Engine::new(48000);
        e.restore_tempo = false;
        e.load(0, tone_track(40.0, 48000), 1);
        e.load(1, tone_track(40.0, 48000), 2);
        e.set_analysis(0, 1, grid(120.0, 0.0, 40.0));
        e.set_analysis(1, 2, grid(126.0, 0.0, 40.0));
        e.play(0);
        run(&mut e, 0.3);
        e.decks[1].tempo = octave_ratio(120.0, 126.0);
        e.make_follower(1);
        e.start_mix(0, 1, 8.0, true, MixStyle::Fade, 1);
        e.meet_tempo();
        run(&mut e, 4.0);
        assert!(e.transition.is_some(), "still mixing halfway");
        let mid = e.decks[1].live_bpm().unwrap();
        assert!(mid > 121.0 && mid < 125.5, "halfway the tempo is between the two: {mid}");
        run(&mut e, 6.0);
        assert!(e.transition.is_none());
        assert_eq!(e.decks[1].tempo, 1.0);
        assert!(!e.decks[1].synced);
        assert!((e.decks[1].live_bpm().unwrap() - 126.0).abs() < 1e-6);
    }

    #[test]
    fn beat_loop_wraps_on_the_grid() {
        use super::super::analysis::Analysis;
        let mut e = Engine::new(48000);
        e.load(0, tone_track(20.0, 48000), 1);
        e.set_analysis(0, 1, Arc::new(Analysis { bpm: Some(120.0), detected_bpm: Some(120.0), detected_offset: 0.1, key: None, onset: vec![], beat_offset: 0.1, waveform: vec![], intro_start: 0.0, outro_end: 20.0, partial: false, covered: 20.0 }));
        e.seek(0, 2.33);
        e.loop_beats(0, 2.0); // 1 s loop starting on the beat at/before 2.33 s -> 2.1 s
        let (s, en) = e.decks[0].loop_.unwrap();
        assert!((s / 48000.0 - 2.1).abs() < 1e-6 && (en / 48000.0 - 3.1).abs() < 1e-6);
        e.play(0);
        run(&mut e, 3.0);
        let p = e.decks[0].pos_secs();
        assert!((2.1..3.1).contains(&p), "pos {p} escaped loop");
        e.loop_scale(0, 0.5);
        let (s2, e2) = e.decks[0].loop_.unwrap();
        assert!(((e2 - s2) / 48000.0 - 0.5).abs() < 1e-6);
    }

    #[test]
    fn split_cue_routes_pfl_to_right_ear() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(2.0, 48000), 1);
        e.load(1, tone_track(2.0, 48000), 2);
        e.cue_split = true;
        e.set_crossfader(-1.0); // master = deck A only
        e.decks[1].pfl = true;
        e.play(1); // B audible only in the cue ear
        let out = run(&mut e, 0.5);
        let (mut l, mut r) = (0f32, 0f32);
        for f in out.chunks(2).skip(4000) {
            l = l.max(f[0].abs());
            r = r.max(f[1].abs());
        }
        assert!(l < 1e-3, "deck B leaked to master: {l}");
        assert!(r > 0.1, "cue ear silent: {r}");
    }

    #[test]
    fn scratch_follows_hand_smoothly_and_spins_back_up() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(10.0, 48000), 1);
        e.seek(0, 5.0);
        e.play(0);
        run(&mut e, 0.1);
        e.scratch_start(0);
        // Drag back 0.5 s in 10 ms steps (like 100 Hz pointer events), recording the speed.
        let mut speeds = Vec::new();
        for _ in 0..25 {
            e.scratch_move(0, -0.02);
            let before = e.decks[0].pos;
            run(&mut e, 0.01);
            speeds.push((e.decks[0].pos - before) / 480.0);
        }
        run(&mut e, 0.1);
        let p = e.decks[0].pos_secs();
        assert!((p - 4.6).abs() < 0.02, "should land ~0.5 s back, at {p}");
        // Smooth: no sample-to-sample jumps in speed bigger than the hand allows.
        for w in speeds.windows(2) {
            assert!((w[1] - w[0]).abs() < 1.5, "jerky scratch: {:?}", speeds);
        }
        assert!(speeds[10..20].iter().all(|v| *v < 0.0), "should be moving backwards");
        e.scratch_end(0, 0.0);
        run(&mut e, 0.2);
        let p2 = e.decks[0].pos_secs();
        assert!(e.decks[0].playing && p2 > p + 0.1, "should spin back up: {p} -> {p2}");
    }

    /// Scratching the leader while the other deck is synced: the synced deck plays on smoothly
    /// (no catch-up hops while the hand moves), and on release the leader slides onto the beat,
    /// keeping the whole beats (the bar) the user shuffled it by.
    #[test]
    fn scratching_one_synced_deck_leaves_the_other_alone() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(40.0, 48000), 1);
        e.load(1, tone_track(40.0, 48000), 2);
        e.set_analysis(0, 1, grid(120.0, 0.0, 40.0));
        e.set_analysis(1, 2, grid(120.0, 0.0, 40.0));
        e.seek(0, 10.0);
        e.seek(1, 10.0);
        e.play(0);
        run(&mut e, 0.2);
        e.sync(1);
        e.play(1);
        run(&mut e, 1.0);
        assert!(phase_err_secs(&e, 1) < 0.002);
        let apart0 = e.decks[1].beats().unwrap() - e.decks[0].beats().unwrap();
        // Shuffle A back by a bar and a fraction (2.1 s), jiggling as a hand does.
        e.scratch_start(0);
        let mut steps = Vec::new();
        for k in 0..60 {
            e.scratch_move(0, if k % 2 == 0 { -0.12 } else { 0.05 });
            let before = e.decks[1].pos;
            run(&mut e, 0.01);
            steps.push((e.decks[1].pos - before) / 480.0);
        }
        for v in &steps {
            assert!((v - 1.0).abs() < 0.01, "the synced deck jittered: {steps:?}");
        }
        let b_before = e.decks[1].pos_secs();
        e.scratch_end(0, 0.0);
        run(&mut e, 2.0);
        // B played straight through.
        assert!((e.decks[1].pos_secs() - (b_before + 2.0)).abs() < 0.01, "B moved: {}", e.decks[1].pos_secs() - b_before);
        // A is back on the beat, still a bar (4 beats) away from where it was relative to B.
        assert!(phase_err_secs(&e, 1) < 0.003, "err {}", phase_err_secs(&e, 1));
        let beats_apart = e.decks[1].beats().unwrap() - e.decks[0].beats().unwrap();
        // (B kept playing while A was held, so A ends up a few whole beats further back.)
        let moved = beats_apart - apart0;
        assert!(moved >= 4.0 && (moved - moved.round()).abs() < 0.05, "A should be whole beats further behind: {apart0} -> {beats_apart}");
    }

    /// SYNC lines the bars up (downbeat on downbeat), not just the beats; a deck that's
    /// already heard when it becomes the follower keeps its bar offset instead of hopping.
    #[test]
    fn sync_locks_bars_not_just_beats() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(40.0, 48000), 1);
        e.load(1, tone_track(40.0, 48000), 2);
        e.set_analysis(0, 1, grid(120.0, 0.0, 40.0));
        e.set_analysis(1, 2, grid(120.0, 0.0, 40.0));
        e.seek(0, 10.0);
        e.seek(1, 15.0 + 1.0); // two beats into a bar against A's downbeat
        e.play(0);
        e.play(1);
        run(&mut e, 0.5);
        e.sync(1);
        run(&mut e, 1.0);
        let apart = e.decks[0].beats().unwrap() - e.decks[1].beats().unwrap();
        assert!(((apart / 4.0) - (apart / 4.0).round()).abs() < 0.01, "bars should line up: {apart} beats apart");
        // Becoming the follower while playing (as when Auto DJ takes over a blend): no hop.
        e.decks[1].synced = false;
        e.seek(1, 20.0 + 0.5); // one beat off the bar
        run(&mut e, 0.3);
        let before = e.decks[1].pos_secs();
        e.make_follower(1);
        run(&mut e, 1.0);
        assert!((e.decks[1].pos_secs() - before - 1.0).abs() < 0.02, "the follower hopped");
    }

    /// Quantised pads wait for the music's next beat; with nothing playing they start at once.
    #[test]
    fn quantised_pad_starts_on_the_beat() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(30.0, 48000), 1);
        e.set_analysis(0, 1, grid(120.0, 0.0, 30.0)); // beats every 0.5 s
        let s = super::super::sampler::builtin(48000).remove(1).1; // kick
        e.pad_set(0, s, "Kick".into(), false, 0.0, None);
        e.pad_quant = 1;
        e.pad_press(0);
        assert!(e.pads[0].playing && !e.pads[0].pending, "nothing playing: straight away");
        e.pads_stop();
        run(&mut e, 0.1);
        e.seek(0, 10.1);
        e.play(0);
        run(&mut e, 0.05);
        e.pad_press(0);
        assert!(e.pads[0].pending);
        run(&mut e, 0.25); // ~10.4 s: not yet
        assert!(e.pads[0].pending && !e.pads[0].playing);
        run(&mut e, 0.15); // past 10.5 s
        assert!(e.pads[0].playing && !e.pads[0].pending, "should start on the beat at 10.5 s");
    }

    /// Scrubbing both decks together moves them in step and keeps them in phase.
    #[test]
    fn scrubbing_both_decks_moves_them_together() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(40.0, 48000), 1);
        e.load(1, tone_track(40.0, 48000), 2);
        e.set_analysis(0, 1, grid(120.0, 0.0, 40.0));
        e.set_analysis(1, 2, grid(120.0, 0.0, 40.0));
        e.seek(0, 20.0);
        e.seek(1, 20.0);
        e.play(0);
        run(&mut e, 0.2);
        e.sync(1);
        e.play(1);
        run(&mut e, 1.0);
        let (a0, b0) = (e.decks[0].pos_secs(), e.decks[1].pos_secs());
        e.scratch_start_pair(0);
        for _ in 0..50 {
            e.scratch_move(0, -0.04);
            run(&mut e, 0.01);
        }
        run(&mut e, 0.1);
        let (a1, b1) = (e.decks[0].pos_secs(), e.decks[1].pos_secs());
        assert!((a1 - (a0 - 2.0)).abs() < 0.03 && (b1 - (b0 - 2.0)).abs() < 0.03, "A {a0}->{a1}, B {b0}->{b1}");
        e.scratch_end(0, 0.0);
        run(&mut e, 1.5);
        assert!(e.decks[0].playing && e.decks[1].playing);
        assert!(phase_err_secs(&e, 1) < 0.003, "err {}", phase_err_secs(&e, 1));
    }

    #[test]
    fn thrown_record_coasts_then_settles() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(20.0, 48000), 1);
        e.seek(0, 10.0);
        e.play(0);
        run(&mut e, 0.1);
        // Flung backwards at twice normal speed: keeps going back for a moment, then the motor
        // brings it forward to normal speed.
        e.scratch_start(0);
        e.scratch_end(0, -2.0);
        let p0 = e.decks[0].pos_secs();
        run(&mut e, 0.05);
        assert!(e.decks[0].pos_secs() < p0 - 0.05, "should still be spinning backwards");
        run(&mut e, 2.0);
        let p1 = e.decks[0].pos_secs();
        run(&mut e, 0.5);
        let v = (e.decks[0].pos_secs() - p1) / 0.5;
        assert!((v - 1.0).abs() < 0.02 && e.decks[0].coast.is_none(), "back at normal speed: {v}");
        // A paused record let go while the hand is moving stops dead where the hand put it,
        // even if the platter hadn't caught up with the hand yet.
        e.pause(0);
        run(&mut e, 0.1);
        let p2 = e.decks[0].pos_secs();
        e.scratch_start(0);
        e.scratch_move(0, 0.5);
        e.scratch_end(0, 1.5);
        let p3 = e.decks[0].pos_secs();
        run(&mut e, 2.0);
        let p4 = e.decks[0].pos_secs();
        assert!(!e.decks[0].playing, "should stay paused");
        assert!((p3 - (p2 + 0.5)).abs() < 1e-3 && (p4 - p3).abs() < 1e-9, "should land on the hand: {p2} -> {p3} -> {p4}");
    }

    #[test]
    fn clicked_seek_waits_for_the_bar_line() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(40.0, 48000), 1);
        e.set_analysis(0, 1, grid(120.0, 0.0, 40.0)); // bars every 2 s
        e.seek(0, 4.5);
        e.play(0);
        run(&mut e, 0.1);
        // Clicked at 20.7 s: plays on to the bar line at 6 s, then carries on from 20 s.
        e.seek_on_bar(0, 20.7, false);
        assert_eq!(e.decks[0].bar_jump.map(|j| ((j.0 / 48000.0).round(), (j.1 / 48000.0).round())), Some((6.0, 20.0)));
        run(&mut e, 1.0);
        let p = e.decks[0].pos_secs();
        assert!(p > 5.5 && p < 6.0, "still in the old bar: {p}");
        run(&mut e, 1.0);
        let p = e.decks[0].pos_secs();
        assert!((p - 20.6).abs() < 0.02, "should have jumped on the line, keeping the beat: {p}");
        // Shift: straight away.
        e.seek_on_bar(0, 30.0, true);
        run(&mut e, 0.05);
        assert!((e.decks[0].pos_secs() - 30.0).abs() < 0.1);
    }

    #[test]
    fn manual_tempo_moves_glide_smoothly() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(10.0, 48000), 1);
        e.play(0);
        e.set_param(0, "tempo", 1.06);
        run(&mut e, 0.05);
        let mid = e.decks[0].tempo;
        assert!(mid > 1.0 && mid < 1.06, "should be gliding, at {mid}");
        run(&mut e, 0.3);
        assert!((e.decks[0].tempo - 1.06).abs() < 1e-9);
        e.set_param(0, "tempo_reset", 0.0);
        run(&mut e, 3.5);
        assert!((e.decks[0].tempo - 1.0).abs() < 1e-9);
    }

    #[test]
    fn mix_to_bass_swaps_and_lands_on_other_deck() {
        use super::super::analysis::Analysis;
        let mut e = Engine::new(48000);
        e.load(0, tone_track(30.0, 48000), 1);
        e.load(1, tone_track(30.0, 48000), 2);
        let an = |bpm: f64| Arc::new(Analysis { bpm: Some(bpm), detected_bpm: Some(bpm), detected_offset: 0.0, key: None, onset: vec![], beat_offset: 0.0, waveform: vec![], intro_start: 0.0, outro_end: 30.0, partial: false, covered: 30.0 });
        e.set_analysis(0, 1, an(120.0));
        e.set_analysis(1, 2, an(125.0));
        e.play(0);
        run(&mut e, 0.3);
        let secs = e.mix_to(1, 1.0, MixStyle::BassSwap).unwrap(); // 1 bar at 120 = 2 s
        assert!((secs - 2.0).abs() < 1e-9);
        assert!((e.decks[1].live_bpm().unwrap() - 120.0).abs() < 1e-6, "tempo-matched");
        // It waits for the outgoing deck's next bar line (beat 4, at 2.0 s).
        run(&mut e, 1.0);
        assert!(!e.decks[1].playing, "waits for the bar");
        run(&mut e, 0.75);
        assert!(e.decks[1].playing, "started on the bar");
        run(&mut e, 0.5);
        assert!(e.decks[1].playing && e.decks[1].eq[0] == 0.0, "incoming bass cut in first half");
        run(&mut e, 0.7);
        assert!(e.decks[0].eq[0] == 0.0 && e.decks[1].eq[0] == 1.0, "bass swapped");
        run(&mut e, 1.0);
        assert!(e.transition.is_none() && !e.decks[0].playing && (e.crossfader - 1.0).abs() < 1e-6);
        assert_eq!(e.decks[0].eq[0], 1.0, "outgoing EQ reset for next time");
        // Beat-matched mixes travel toward the incoming deck's own 125 BPM, at most ~2 % a bar:
        // this 1-bar mix gets halfway, and the tempo restore eases in the rest.
        assert!((e.decks[1].tempo - 0.98).abs() < 0.002, "partway after one bar: {}", e.decks[1].tempo);
        run(&mut e, 13.0);
        assert!((e.decks[1].tempo - 1.0).abs() < 1e-9, "landed on its own tempo: {}", e.decks[1].tempo);
        assert!((e.decks[1].live_bpm().unwrap() - 125.0).abs() < 1e-6);
        // Far-apart tempos are matched too (125 into 93: the incoming track starts pitched to 125).
        e.load(0, tone_track(30.0, 48000), 3);
        e.set_analysis(0, 3, an(93.0));
        e.mix_to(0, 1.0, MixStyle::Fade).unwrap();
        assert!((e.decks[0].live_bpm().unwrap() - e.decks[1].live_bpm().unwrap()).abs() < 1e-6, "matched from the start");
    }

    #[test]
    fn mix_on_cue_starts_on_the_next_beat_from_the_incoming_cue() {
        use super::super::analysis::Analysis;
        let mut e = Engine::new(48000);
        e.load(0, tone_track(30.0, 48000), 1);
        e.load(1, tone_track(30.0, 48000), 2);
        let an = |bpm: f64| Arc::new(Analysis { bpm: Some(bpm), detected_bpm: Some(bpm), detected_offset: 0.0, key: None, onset: vec![], beat_offset: 0.0, waveform: vec![], intro_start: 0.0, outro_end: 30.0, partial: false, covered: 30.0 });
        e.set_analysis(0, 1, an(120.0));
        e.set_analysis(1, 2, an(120.0));
        e.play(0);
        // Just before the beat at 1.0 s (cue on beat 2, not a bar line): the mix starts on that
        // beat, not the next bar, and the other deck comes in from its cue (10.0 s).
        run(&mut e, 0.6);
        e.mix_to_on(1, 2.0, MixStyle::Fade, Some(1), Some(10.0)).unwrap();
        run(&mut e, 0.35);
        assert!(!e.decks[1].playing, "waits for the beat");
        run(&mut e, 0.1);
        assert!(e.decks[1].playing, "started on the beat at 1.0 s");
        let b = e.decks[1].pos_secs();
        assert!(b > 10.0 && b < 10.1, "came in from its cue: {b}");
        // And sync keeps it there (no hop onto the other deck's bar line later).
        let a0 = e.decks[0].pos_secs();
        run(&mut e, 1.5);
        let drift = (e.decks[1].pos_secs() - b) - (e.decks[0].pos_secs() - a0);
        assert!(drift.abs() < 0.01, "stays on its cue's beat: {drift}");
    }

    #[test]
    fn keylock_keeps_pitch_and_tempo() {
        // 440 Hz tone played 10% fast with key lock: still ~440 Hz, but 10% faster through the track.
        let sr = 48000u32;
        let n = 20 * sr as usize;
        let tb = TrackBuffer::new(sr, n, n, Arc::new(AtomicBool::new(false)));
        let v: Vec<i16> = (0..n).flat_map(|i| { let s = ((i as f64 * std::f64::consts::TAU * 440.0 / sr as f64).sin() * 12000.0) as i16; [s, s] }).collect();
        tb.push(&v);
        tb.finish();
        let mut e = Engine::new(sr);
        e.load(0, Arc::new(tb), 1);
        e.set_tempo(0, 1.1);
        let st = Box::new(signalsmith_stretch::Stretch::preset_default(2, sr));
        e.set_keylock(0, Some(st));
        e.play(0);
        let out = run(&mut e, 3.0);
        // Count zero crossings over the last second (left channel) -> frequency.
        let tail: Vec<f32> = out.chunks(2).skip(2 * sr as usize).map(|f| f[0]).collect();
        let crossings = tail.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        assert!((crossings as f64 - 440.0).abs() < 8.0, "pitch moved: {crossings} Hz");
        // Source is consumed 10 % faster...
        let read = e.decks[0].pos / sr as f64;
        assert!((read - 3.3).abs() < 0.03, "tempo: read {read}s after 3 s");
        // ...and the reported (audible) position allows for the stretcher's latency.
        let d = &e.decks[0];
        let lag = ((d.ks_latency + d.ks_len - d.ks_pos) as f64 * 1.1 - d.ks_frac) / sr as f64;
        let p = e.decks[0].pos_secs();
        assert!((p - (read - lag)).abs() < 1e-9 && lag > 0.0 && lag < 0.25, "audible {p}, lag {lag}");
    }

    #[test]
    fn bend_moves_the_pitch_with_key_lock_on() {
        // 440 Hz, key lock on, bent 5 % up: about 462 Hz, and 5 % faster through the track.
        let sr = 48000u32;
        let n = 20 * sr as usize;
        let tb = TrackBuffer::new(sr, n, n, Arc::new(AtomicBool::new(false)));
        let v: Vec<i16> = (0..n).flat_map(|i| { let s = ((i as f64 * std::f64::consts::TAU * 440.0 / sr as f64).sin() * 12000.0) as i16; [s, s] }).collect();
        tb.push(&v);
        tb.finish();
        let mut e = Engine::new(sr);
        e.load(0, Arc::new(tb), 1);
        e.set_keylock(0, Some(Box::new(signalsmith_stretch::Stretch::preset_default(2, sr))));
        e.play(0);
        e.set_param(0, "nudge", 0.05);
        let out = run(&mut e, 3.0);
        let tail: Vec<f32> = out.chunks(2).skip(2 * sr as usize).map(|f| f[0]).collect();
        let crossings = tail.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        assert!((crossings as f64 - 462.0).abs() < 8.0, "pitch: {crossings} Hz");
        let read = e.decks[0].pos / sr as f64;
        assert!((read - 3.15).abs() < 0.03, "tempo: read {read}s after 3 s");
    }

    #[test]
    fn keylocked_position_moves_every_frame() {
        // Loop pads lock to this position sample by sample: it mustn't stand still for a
        // stretcher block and then jump.
        let sr = 48000u32;
        let mut e = Engine::new(sr);
        e.load(0, tone_track(10.0, sr), 1);
        e.set_tempo(0, 1.1);
        e.set_keylock(0, Some(Box::new(signalsmith_stretch::Stretch::preset_default(2, sr))));
        e.play(0);
        run(&mut e, 0.5);
        let want = 1.1 / sr as f64;
        let mut last = e.decks[0].pos_secs();
        let mut frame = [0f32; 2];
        for _ in 0..4 * KS_BLOCK {
            e.render(&mut frame, 2);
            let p = e.decks[0].pos_secs();
            let step = p - last;
            assert!((step - want).abs() < want * 0.01, "step {step}, want {want}");
            last = p;
        }
    }

    #[test]
    fn tempo_changes_playback_speed() {
        let mut e = Engine::new(48000);
        e.load(0, tone_track(10.0, 44100), 1);
        e.set_tempo(0, 1.08);
        e.play(0);
        run(&mut e, 1.0);
        let p = e.decks[0].pos_secs();
        assert!((p - 1.08).abs() < 0.01, "pos {p}");
    }
}
