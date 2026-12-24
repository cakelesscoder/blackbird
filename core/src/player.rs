//! Queue + deck orchestration ("the conductor").
//!
//! The engine only knows about two decks. This module decides what goes on them:
//! in normal/Auto DJ mode it keeps the next queued song preloaded on the idle deck
//! and schedules either a gapless handoff or a (beat-synced) crossfade; in manual
//! DJ mode it just loads what you ask for.
//!
//! Lock order is always player -> engine.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use symphonia::core::io::MediaSource;
use crate::host::{AppHandle, Emitter};

use crate::audio::analysis::{Analyzer, Known};
use crate::audio::structure::cues;
use crate::audio::track::TrackBuffer;
use crate::audio::decode::decode_progressive;
use crate::audio::engine::{octave_ratio, Engine, EngineSnapshot, MixStyle};
use crate::audio::net;
use crate::config::{self, Settings};
use crate::downloads::Downloads;
use crate::netstate;
use crate::library::Library;
use crate::subsonic::Subsonic;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Song {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Where a deck's audio comes from.
#[derive(Clone, Debug, Serialize)]
pub struct SourceInfo {
    /// "file" (local library) | "download" | "stream"
    pub kind: &'static str,
    /// Transcoded to MP3 at this bitrate (None: the original file).
    pub kbps: Option<u32>,
    /// The format played (FLAC, MP3, ...).
    pub format: Option<String>,
}

/// Why a song was passed over while offline (not a failure worth a toast each).
const OFFLINE_SKIP: &str = "not downloaded (offline)";

/// Marks a song radio added to the queue (kept in the song's extra fields).
const RADIO_MARK: &str = "blackbirdRadio";

fn is_radio_pick(s: &Song) -> bool {
    s.extra.get(RADIO_MARK).and_then(Value::as_bool) == Some(true)
}

/// The queue without the songs `gone` picks, keeping the one at `cur` (it's playing) whatever
/// it is; also where that one ends up.
fn queue_without(queue: Vec<Song>, cur: Option<usize>, gone: impl Fn(&Song) -> bool) -> (Vec<Song>, Option<usize>) {
    let mut kept = Vec::with_capacity(queue.len());
    let mut index = None;
    for (k, s) in queue.into_iter().enumerate() {
        if Some(k) == cur {
            index = Some(kept.len());
            kept.push(s);
        } else if !gone(&s) {
            kept.push(s);
        }
    }
    (kept, index)
}

/// Is this song by the artist with this id, or (lower-cased) name?
/// Does this look like a live recording? From the title ("Song (Live)", "Song - Live at
/// Wembley", "[Live]", "Unplugged"), the album ("Live at the Apollo", "Alive 2007" doesn't
/// count) or the server's release type.
pub fn is_live(s: &Song) -> bool {
    let has = |t: &str, pats: &[&str]| pats.iter().any(|p| t.contains(p));
    let title = s.title.to_lowercase();
    const MARKED: [&str; 9] = ["(live", "[live", "- live", "– live", "live)", "live]", "(unplugged", "mtv unplugged", "(en vivo"];
    if has(&title, &MARKED) || title.ends_with(" live") || has(&title, &["live version", "live session", "live recording"]) {
        return true;
    }
    if let Some(album) = s.album.as_deref().map(str::to_lowercase) {
        let starts = ["live at ", "live in ", "live from ", "live on "].iter().any(|p| album.starts_with(p));
        if has(&album, &MARKED) || album == "live" || album.ends_with(" live") || starts || has(&album, &[" live at ", " live in ", " live from ", "unplugged"]) {
            return true;
        }
    }
    let typed = |v: &Value| v.as_str().is_some_and(|t| t.eq_ignore_ascii_case("live"));
    s.extra.get("releaseTypes").and_then(|v| v.as_array()).is_some_and(|a| a.iter().any(typed))
}

pub fn song_is_by(s: &Song, id: Option<&str>, name: Option<&str>) -> bool {
    id.is_some_and(|id| s.extra.get("artistId").and_then(Value::as_str) == Some(id)) || name.is_some_and(|n| s.artist.as_deref().is_some_and(|a| a.trim().to_lowercase() == n))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Repeat {
    Off,
    All,
    One,
}

impl Repeat {
    fn parse(s: &str) -> Self {
        match s {
            "all" => Repeat::All,
            "one" => Repeat::One,
            _ => Repeat::Off,
        }
    }
}

#[derive(Default, Clone, Copy)]
struct ScrobbleState {
    load_id: u64,
    played: f64,
    now_playing_sent: bool,
    submitted: bool,
    /// Auto DJ mixed out of this track as planned (not a skip): it counts as played once
    /// AUTO_SCROBBLE_SECS of it have been heard, since shorter play lengths and late
    /// entries can leave less than half of a song in the mix.
    mixed_out: bool,
}

const AUTO_SCROBBLE_SECS: f64 = 30.0;

struct Pending {
    deck: usize,
    load_id: u64,
    index: usize,
    song_id: String,
}

pub struct Player {
    /// Set by a genre mix (see `GenreFocus`).
    pub genre_focus: Option<GenreFocus>,
    /// Set by an era mix (see `EraFocus`).
    pub era_focus: Option<EraFocus>,
    pub queue: Vec<Song>,
    pub index: Option<usize>,
    pub repeat: Repeat,
    pub shuffle: bool,
    unshuffled: Option<Vec<Song>>,
    /// The queue was started in its own order (Play on an album or playlist, not Shuffle):
    /// it plays straight through, gapless, even in DJ mode. Shuffle, a station or a mix clear it.
    pub ordered: bool,
    /// Queue drives the decks (normal player + Auto DJ). Off = manual DJ.
    pub auto: bool,
    pub active: usize,
    pub deck_song: [Option<Song>; 2],
    /// Where each deck's audio came from (a download, a stream and at what quality).
    pub deck_source: [Option<SourceInfo>; 2],
    deck_load: [u64; 2],
    deck_cancel: [Option<Arc<AtomicBool>>; 2],
    next_load_id: u64,
    preload: Option<Pending>,
    takeover: Option<Pending>,
    advancing: Option<Pending>,
    /// Auto-DJ plan for the upcoming mix (keyed by the incoming load id).
    plan: Option<(u64, MixPlan)>,
    /// The outgoing deck's tempo ramp has been started for this incoming load id.
    ramped: Option<u64>,
    /// Key lock the Auto DJ switched on for a big tempo ramp (switched off again when the deck is reused).
    auto_keylock: [bool; 2],
    /// What the UI last heard about the planned mix (to send updates when it changes).
    automix_sig: u64,
    seen_seq: u64,
    bad: HashSet<String>,
    scrobble: [ScrobbleState; 2],
    analyzing: [u64; 2],
    /// Decks that were running when the global pause was pressed.
    paused_decks: [bool; 2],
    hotcues: std::collections::HashMap<String, Vec<Option<f64>>>,
    /// Mix on cue with Auto off: the outgoing deck's load id it last started a mix for (so
    /// passing the cue again, after a jump back, doesn't start another).
    cue_mixed: Option<u64>,
    pub settings: Settings,
    /// Radio: a lookup is running / the song it was last run for.
    radio_busy: bool,
    radio_seed: Option<String>,
    /// What an album or artist station is built around: all of its songs set the station's
    /// sound (genres, era, tempo, artists), not just the one that happened to play first.
    radio_anchor: Vec<Song>,
    /// The queue was just cleared: radio waits (so you can pick what's next) until the playing
    /// song is nearly over or something is added.
    radio_hold: bool,
    /// Radio adds songs while fewer than this many are to come: RADIO_START for a queue you
    /// made, RADIO_AHEAD once radio runs it, RADIO_FILL while a station is being built out.
    radio_target: usize,
    /// Next was pressed with Auto on: mix into the next track as soon as it's ready.
    skip_at: Option<Instant>,
    /// Since when both decks have been audible with no mix scheduled (a blend started by hand,
    /// or a restored session): Auto DJ finishes it if it carries on.
    blend_since: Option<(Instant, u64)>,
    /// The user's edits to the upcoming Auto DJ transition (simple mixer).
    mix_override: Option<MixOverride>,
    /// Restored decks: position and mixer settings to apply once enough has loaded.
    restore: [Option<DeckResume>; 2],
    /// Separations that hadn't finished when Blackbird last closed: (song id, asked for by you).
    /// They pick up again when those songs are back on a deck.
    resume_stems: Vec<(String, bool)>,
}

/// A genre mix in progress: radio keeps to these genres while what's playing is one of them.
#[derive(Serialize, Clone, Debug)]
pub struct GenreFocus {
    /// The genre it was built around, and how wide (0 just that … 4 anything).
    pub seed: String,
    pub width: u8,
    /// The library genres within that width (exact tag spellings).
    pub genres: Vec<String>,
}

/// An era mix in progress ("Summer 2010", "1990s"): radio keeps to albums released then.
#[derive(Serialize, Clone, Debug)]
pub struct EraFocus {
    pub label: String,
    /// The albums released in that period (ids).
    #[serde(skip)]
    pub albums: Vec<String>,
    pub album_count: usize,
}

#[derive(Serialize, Clone)]
pub struct PlayerView {
    pub genre_focus: Option<GenreFocus>,
    pub era_focus: Option<EraFocus>,
    pub queue: Vec<Song>,
    pub index: Option<usize>,
    pub repeat: Repeat,
    pub shuffle: bool,
    pub auto: bool,
    pub active: usize,
    pub deck_songs: [Option<Song>; 2],
    pub deck_sources: [Option<SourceInfo>; 2],
    /// "auto" | "original" | a bitrate ("320", "192", "128", "64").
    pub stream_quality: String,
    /// What downloads are saved as: "original" | a bitrate.
    pub download_quality: String,
    pub crossfade: f32,
    /// The mix length Auto DJ actually uses (crossfade, or the automatic length in DJ mode).
    pub mix_secs: f64,
    pub sync_mix: bool,
    pub volume: f32,
    pub dj_mode: bool,
    pub other_media: String,
    pub normalize: String,
    pub restore_tempo: bool,
    pub radio: bool,
    pub cast_video: bool,
    pub cast_smooth: bool,
    pub stems_auto: bool,
    pub stems_parallel: u32,
    /// "auto" | "full" | "fast".
    pub stems_model: String,
    pub mix_play: String,
    pub mix_stems: bool,
    pub mix_live: bool,
    pub use_gpu: bool,
    pub hires_out: bool,
    pub mix_cue: u8,
    pub pause_others: bool,
    pub inhibit_idle: bool,
    pub eq: crate::config::EqSettings,
    pub hotcues: [Vec<Option<f64>>; 2],
    /// What's known (from earlier analysis) about songs in the queue: id -> info.
    pub track_info: std::collections::BTreeMap<String, TrackInfoView>,
    /// The Auto DJ's plan for the next mix, once it has one.
    pub automix: Option<AutoMixView>,
}

/// A saved sampler pad (pads.json); its sample is `<sid>.wav` beside it.
#[derive(Serialize, Deserialize)]
struct PadFile {
    pad: usize,
    sid: u64,
    name: String,
    looped: bool,
    beats: f64,
    #[serde(default)]
    origin: f64,
    bpm: Option<f64>,
    #[serde(default)]
    mode: crate::audio::sampler::PadMode,
    #[serde(default)]
    start: f64,
    #[serde(default = "one")]
    end: f64,
    gain: f32,
}

fn one() -> f64 {
    1.0
}

/// Decode up to `max_secs` of audio into a sampler sample.
fn decode_sample(source: Box<dyn MediaSource>, ext: Option<&str>, max_secs: f64) -> anyhow::Result<crate::audio::sampler::Sample> {
    let buf = decode_progressive(source, ext, Some(max_secs), Arc::new(AtomicBool::new(false)), |_| {})?;
    let frames = buf.decoded_frames().min((buf.sample_rate as f64 * max_secs) as usize);
    if frames < 64 {
        anyhow::bail!("no audio in it");
    }
    // Level it like the decks are levelled, so a loaded song or file sits with the music
    // (never boosted past full scale: short sounds measure quiet).
    let g = crate::audio::loudness::measure(&buf).map_or(1.0, |l| crate::audio::loudness::gain_for(l.lufs, l.peak).min(1.0 / l.peak.max(1e-3)));
    let mut data = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let (l, r) = buf.frame(i);
        data.push(l * g);
        data.push(r * g);
    }
    Ok(crate::audio::sampler::Sample { data, rate: buf.sample_rate })
}

/// Manual settings for the next Auto DJ transition into `to_song`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MixOverride {
    pub to_song: String,
    /// Outgoing track position where the mix starts (snapped to a bar).
    pub out_at: Option<f64>,
    /// Where the incoming track starts (snapped to a downbeat).
    pub in_at: Option<f64>,
    pub bars: Option<f64>,
    /// "fade" | "bass" | "filter"
    pub style: Option<String>,
}

#[derive(Serialize, Clone)]
pub struct AutoMixView {
    pub to: usize,
    /// Outgoing position where the mix starts (None: as late as fits).
    pub out_at: Option<f64>,
    /// Where the incoming track starts.
    pub in_at: f64,
    pub secs: f64,
    pub style: String,
    pub sync: bool,
    pub reason: String,
    /// The user has adjusted this transition.
    pub custom: bool,
    /// Bar length (seconds) at the mix tempo.
    pub bar_secs: f64,
    /// BPM both tracks play at during the mix (the incoming track's own, half/double time aware).
    pub target_bpm: Option<f64>,
    /// The outgoing track eases to `target_bpm` over this many seconds before the mix (0: no ramp).
    pub lead_secs: f64,
    /// That ramp is under way.
    pub ramping: bool,
}

#[derive(Serialize, Clone)]
pub struct TrackInfoView {
    pub bpm: Option<f64>,
    /// (tonic pitch class, minor)
    pub key: Option<(u8, bool)>,
}

pub const HOTCUES: usize = 8;
/// A queue you made (an album, a playlist, a mix) gets radio only once it's this close to the
/// end (the last song playing, or the one before it), not part-way through...
const RADIO_START: usize = 2;
/// ...a queue radio is already running tops up when fewer than this many songs are left...
const RADIO_AHEAD: usize = 10;
/// ...and keeps adding batches until this many are queued (a station is built this far at once).
const RADIO_FILL: usize = 50;
/// After the queue is cleared, radio only steps in this close to the end of the playing song.
const RADIO_HOLD_SECS: f64 = 60.0;
/// How many "player" and "queue" events have gone out (shown in the test dump).
static EMITS: [std::sync::atomic::AtomicU64; 2] = [std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(0)];
/// Tempo changes beyond this (3 %) get key lock from the Auto DJ so the pitch doesn't move.
const KEYLOCK_OVER: f64 = 1.03;
/// Mix length when the crossfade is left on automatic in DJ mode.
const AUTO_MIX_SECS: f64 = 16.0;

impl Player {
    /// Where hot cue `n` (1-based) is set in a song, if it is.
    fn hotcue_of(&self, song_id: &str, n: u8) -> Option<f64> {
        if n == 0 {
            return None;
        }
        self.hotcues.get(song_id)?.get(n as usize - 1).copied().flatten()
    }

    /// Analysis (BPM, beat grid, waveform, silence trim) is only worth its CPU
    /// when DJing or auto-mixing. Plain listening skips it entirely.
    /// Fingerprint of what the UI shows about the planned mix.
    fn automix_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if let Some((id, m)) = self.plan.as_ref().filter(|_| self.auto && self.mix_secs() >= 0.5) {
            let q = |x: f64| (x * 4.0).round() as i64;
            (id, m.out_at.map(q), q(m.start_secs), q(m.secs), m.sync, m.target_bpm.map(|b| (b * 10.0).round() as i64)).hash(&mut h);
            (m.lead_tempo.is_some(), self.ramped == Some(*id), format!("{:?}", m.style), &m.reason, self.active).hash(&mut h);
        }
        h.finish()
    }

    /// Crossfade length the Auto DJ works with. Listen mode is always gapless: every song plays
    /// to its real end and the next starts on the following sample. In DJ mode, 0 in the setting
    /// means automatic: a ~16 s mix (rounded to whole bars, points picked from the tracks).
    fn mix_secs(&self) -> f64 {
        if !self.settings.dj_mode || self.straight() {
            0.0
        } else if self.settings.crossfade >= 0.5 {
            self.settings.crossfade as f64
        } else {
            AUTO_MIX_SECS
        }
    }

    /// Songs follow each other as they are (no mixing): a queue played in order, not shuffled.
    /// What radio adds after it isn't part of that order: Auto DJ mixes into its picks.
    fn straight(&self) -> bool {
        self.ordered && !self.shuffle && !self.next_index(true).is_some_and(|i| is_radio_pick(&self.queue[i]))
    }

    /// What's coming up was rearranged for mixing (songs mixed in, a replan): the queue is no
    /// longer the album or playlist in its own order, so Auto DJ mixes it. A gapless handoff
    /// already armed for the next song is planned again as a mix.
    fn unorder(&mut self) -> bool {
        std::mem::take(&mut self.ordered)
    }

    fn wants_analysis(&self) -> bool {
        self.settings.dj_mode
    }

    fn new(settings: Settings) -> Self {
        Self {
            genre_focus: None,
            era_focus: None,
            queue: Vec::new(),
            index: None,
            repeat: Repeat::parse(&settings.repeat),
            shuffle: false,
            unshuffled: None,
            ordered: false,
            auto: true,
            active: 0,
            deck_song: [None, None],
            deck_source: [None, None],
            deck_load: [0; 2],
            deck_cancel: [None, None],
            next_load_id: 1,
            preload: None,
            takeover: None,
            advancing: None,
            plan: None,
            ramped: None,
            auto_keylock: [false; 2],
            automix_sig: 0,
            seen_seq: 0,
            bad: HashSet::new(),
            scrobble: [ScrobbleState::default(); 2],
            analyzing: [0; 2],
            paused_decks: [false; 2],
            hotcues: config::load(&config::hotcues_path()).unwrap_or_default(),
            cue_mixed: None,
            settings,
            radio_busy: false,
            radio_seed: None,
            radio_anchor: Vec::new(),
            radio_hold: false,
            radio_target: RADIO_START,
            skip_at: None,
            blend_since: None,
            mix_override: None,
            restore: [None, None],
            resume_stems: vec![],
        }
    }

    pub fn view(&self) -> PlayerView {
        self.view_with(true)
    }

    /// The player state; `with_queue = false` leaves the (possibly huge) queue out.
    pub fn view_with(&self, with_queue: bool) -> PlayerView {
        PlayerView {
            genre_focus: self.genre_focus.clone(),
            era_focus: self.era_focus.clone(),
            queue: if with_queue { self.queue.clone() } else { Vec::new() },
            index: self.index,
            repeat: self.repeat,
            shuffle: self.shuffle,
            auto: self.auto,
            active: self.active,
            deck_songs: self.deck_song.clone(),
            deck_sources: self.deck_source.clone(),
            stream_quality: self.settings.stream_quality.clone(),
            download_quality: self.settings.download_quality.clone(),
            crossfade: self.settings.crossfade,
            mix_secs: self.mix_secs(),
            sync_mix: self.settings.sync_mix,
            volume: self.settings.volume,
            dj_mode: self.settings.dj_mode,
            other_media: self.settings.other_media.clone(),
            normalize: self.settings.normalize.clone(),
            restore_tempo: self.settings.restore_tempo,
            radio: self.settings.radio,
            cast_video: self.settings.cast_video,
            cast_smooth: self.settings.cast_smooth,
            stems_auto: self.settings.stems_auto,
            stems_parallel: self.settings.stems_parallel,
            stems_model: self.settings.stems_model.clone(),
            mix_play: self.settings.mix_play.clone(),
            mix_stems: self.settings.mix_stems,
            mix_cue: self.settings.mix_cue,
            mix_live: self.settings.mix_live,
            use_gpu: self.settings.use_gpu,
            hires_out: self.settings.hires_out,
            pause_others: self.settings.pause_others,
            inhibit_idle: self.settings.inhibit_idle,
            eq: self.settings.eq.clone(),
            hotcues: [0, 1].map(|d| {
                self.deck_song[d]
                    .as_ref()
                    .and_then(|s| self.hotcues.get(&s.id).cloned())
                    .unwrap_or_else(|| vec![None; HOTCUES])
            }),
            track_info: Default::default(),
            automix: self.plan.as_ref().filter(|_| self.auto && self.mix_secs() >= 0.5).map(|(_, m)| AutoMixView {
                to: 1 - self.active,
                out_at: m.out_at,
                in_at: m.start_secs,
                secs: m.secs,
                style: format!("{:?}", m.style),
                sync: m.sync,
                reason: m.reason.clone(),
                custom: self.mix_override.is_some(),
                bar_secs: m.bar_secs,
                target_bpm: m.target_bpm,
                lead_secs: if m.lead_tempo.is_some() { m.lead_secs } else { 0.0 },
                ramping: self.plan.as_ref().is_some_and(|(id, _)| self.ramped == Some(*id)),
            }),
        }
    }

    /// Next queue position. `natural` = automatic advance (honours repeat-one).
    /// Auto DJ carries on from deck `d` (it's the one playing now): make it the active deck
    /// and point the queue at its song (inserting it after the current one if it isn't queued).
    fn adopt_deck(&mut self, d: usize) {
        self.active = d;
        self.preload = None;
        self.plan = None;
        self.ramped = None;
        self.skip_at = None;
        self.mix_override = None;
        let Some(song) = self.deck_song[d].clone() else { return };
        let cur = self.index;
        let at = match cur {
            Some(i) if self.queue.get(i).is_some_and(|s| s.id == song.id) => Some(i),
            Some(i) if self.queue.get(i + 1).is_some_and(|s| s.id == song.id) => Some(i + 1),
            _ => self
                .queue
                .iter()
                .enumerate()
                .skip(cur.unwrap_or(0))
                .find(|(_, s)| s.id == song.id)
                .map(|(k, _)| k)
                .or_else(|| self.queue.iter().position(|s| s.id == song.id)),
        };
        match at {
            Some(k) => self.index = Some(k),
            None => {
                let k = cur.map(|i| i + 1).unwrap_or(0).min(self.queue.len());
                self.queue.insert(k, song);
                self.index = Some(k);
            }
        }
    }

    fn next_index(&self, natural: bool) -> Option<usize> {
        let i = self.index?;
        let n = self.queue.len();
        if n == 0 {
            return None;
        }
        if natural && self.repeat == Repeat::One {
            return Some(i.min(n - 1));
        }
        let mut j = i + 1;
        for _ in 0..n {
            if j >= n {
                if self.repeat == Repeat::Off {
                    return None;
                }
                j = 0;
            }
            // Auto DJ set to leave out live recordings passes over them.
            let skip_live = natural && self.auto && !self.settings.mix_live && is_live(&self.queue[j]);
            if !self.bad.contains(&self.queue[j].id) && !skip_live {
                return Some(j);
            }
            j += 1;
        }
        None
    }

    /// The next `n` songs the queue will play after the current one, in order: what
    /// `next_index(true)` would pick, then the one after that, and so on.
    fn upcoming(&self, n: usize) -> Vec<&Song> {
        let (Some(i), len) = (self.index, self.queue.len()) else { return Vec::new() };
        if len == 0 || self.repeat == Repeat::One {
            return Vec::new();
        }
        let mut out: Vec<&Song> = Vec::new();
        let mut j = i;
        for _ in 1..len {
            j += 1;
            if j >= len {
                if self.repeat == Repeat::Off {
                    break;
                }
                j = 0;
            }
            if j == i {
                break;
            }
            let s = &self.queue[j];
            let skip_live = self.auto && !self.settings.mix_live && is_live(s);
            if !self.bad.contains(&s.id) && !skip_live && !out.iter().any(|o| o.id == s.id) {
                out.push(s);
                if out.len() == n {
                    break;
                }
            }
        }
        out
    }

    fn resolve_index(&self, p: &Pending) -> Option<usize> {
        if self.queue.get(p.index).is_some_and(|s| s.id == p.song_id) {
            return Some(p.index);
        }
        self.queue.iter().position(|s| s.id == p.song_id)
    }
}

enum LoadKind {
    Manual,
    Preload,
    Takeover,
}

/// How many songs past the playing one to fetch ahead, so a slow or patchy connection never
/// holds up the next track (the next one also gets decoded onto the free deck nearer the time).
const PREFETCH_AHEAD: usize = 3;
/// One song bigger than this isn't kept: it's probably an endless stream.
const PREFETCH_MAX_BYTES: u64 = 300 << 20;
/// No new fetch starts while those held add up to more than this.
const PREFETCH_BUDGET: u64 = 600 << 20;

/// A song's stream, downloading (or downloaded) into memory before it's needed.
struct Prefetched {
    id: String,
    /// The quality asked for (None: the original).
    kbps: Option<u32>,
    reader: net::NetReader,
    cancel: Arc<AtomicBool>,
}

/// Will a stream fetched ahead at quality `have` do for a song now wanted at `want` (None: the
/// original)? The same quality always; with Auto quality, a better one that's all arrived
/// (a part-fetched original could stall on a link that's since slowed).
fn prefetch_fits(have: Option<u32>, want: Option<u32>, auto: bool, done: bool) -> bool {
    let better = match (have, want) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(h), Some(w)) => h >= w,
    };
    have == want || (auto && done && better)
}

#[derive(Default)]
struct Prefetch {
    held: Vec<Prefetched>,
    /// Songs whose fetch failed: not tried again while they stay coming up.
    failed: HashSet<String>,
}

pub struct Core {
    pub app: AppHandle,
    pub engine: Arc<Mutex<Engine>>,
    pub player: Mutex<Player>,
    pub api: RwLock<Option<Subsonic>>,
    pub downloads: Arc<Downloads>,
    pub local: Arc<Library>,
    pub media: Mutex<Option<std::sync::mpsc::Sender<crate::media::Msg>>>,
    pub recording: Mutex<Option<crate::audio::recorder::Recording>>,
    pub midi: crate::midi::Shared,
    pub updater: crate::updater::Updater,
    #[cfg(target_os = "linux")]
    pub bus: Mutex<Option<std::sync::mpsc::Sender<crate::mediabus::BusCmd>>>,
    ducked: std::sync::atomic::AtomicBool,
    /// Fingerprint of the queue + track info last sent as a "queue" event: they're sent only
    /// when they change (a big queue is megabytes of JSON the UI would otherwise re-parse and
    /// re-render on every player update).
    queue_sig: Mutex<u64>,
    /// Settings changed at this time and aren't saved yet (saved ~0.4 s after the last change).
    settings_dirty: Mutex<Option<Instant>>,
    /// (song id, playing, last position push) last sent to the OS media controls.
    media_last: Mutex<(Option<String>, bool, Instant, f64)>,
    bpm_overrides: Mutex<std::collections::HashMap<String, f64>>,
    loudness: Mutex<std::collections::HashMap<String, crate::audio::loudness::Loudness>>,
    grids: Mutex<std::collections::HashMap<String, (f64, f64)>>,
    pub track_info: Mutex<std::collections::HashMap<String, TrackInfo>>,
    pub share: crate::share::Share,
    pub cast: crate::cast::Cast,
    pub live: crate::livestream::Hub,
    pub stems: Mutex<StemJobs>,
    bulk: Mutex<BulkAnalysis>,
    /// Replan asked for while too few upcoming songs were analysed: run it when analysis ends.
    replan_pending: AtomicBool,
    pub info_sync: crate::infosync::InfoSync,
    /// The sampler bank shown (a controller's 8 sampler pads play this one).
    pub pad_bank: std::sync::atomic::AtomicUsize,
    /// Pad saves in flight are coalesced: one writer at a time.
    pads_saving: Mutex<()>,
    /// Streams fetched ahead of the queue (see `prefetch_step`).
    prefetch: Mutex<Prefetch>,
}

/// What a replan did: planned now, or started analysing this many songs first.
#[derive(Serialize, Clone, Copy)]
pub struct Replan {
    pub planned: bool,
    pub analysing: usize,
}

/// Background BPM / key detection for whole lists.
#[derive(Default)]
struct BulkAnalysis {
    queue: std::collections::VecDeque<Song>,
    running: bool,
    done: usize,
    total: usize,
    failed: usize,
    /// The first failure of this run, for the closing message.
    first_error: Option<String>,
    current: Option<String>,
    cancel: Arc<AtomicBool>,
}

/// A song's genre tag, which steers how its tempo is counted.
/// A song offered in the tempo check, with its detected tempo and grid.
#[derive(Clone, Debug, Serialize)]
pub struct TempoCheckSong {
    pub song: Song,
    pub bpm: f64,
    pub offset: f64,
}

fn tempo_votes_path() -> std::path::PathBuf {
    config::data_dir().join("tempo-votes.json")
}

/// The answers given in the tempo check so far, by song id.
fn tempo_votes() -> Map<String, Value> {
    config::load(&tempo_votes_path()).unwrap_or_default()
}

fn song_genre(s: &Song) -> Option<String> {
    s.extra.get("genre").and_then(|g| g.as_str()).map(str::to_string)
}

/// Why a song couldn't be analysed, in words for the toast.
fn bulk_failure_reason(e: &anyhow::Error) -> String {
    let msg = format!("{e:#}");
    if msg.contains("no suitable format reader") || msg.contains("no audio") {
        "the file isn't recognisable audio (corrupt or empty on disk?)".into()
    } else {
        format!("{e}")
    }
}

/// What the UI shows (see `ui_demand`): is the window visible, is a visualiser on screen.
pub static UI_VISIBLE: AtomicBool = AtomicBool::new(true);
pub static UI_VIZ: AtomicBool = AtomicBool::new(true);

/// Background stem separation: one song at a time, newest request first.
#[derive(Default)]
pub struct StemJobs {
    /// (song, its audio, asked for by the user rather than Auto)
    queue: std::collections::VecDeque<(Song, Arc<TrackBuffer>, bool)>,
    /// Workers running, and how many of them have their model loaded (~1 GB each).
    running: usize,
    loaded: usize,
    pub jobs: Vec<StemJobView>,
    /// The songs being separated right now, with their cancel flags.
    cancel: Vec<(String, Arc<AtomicBool>)>,
    /// Songs whose separation you asked for (so they resume as yours after a restart).
    asked: Vec<String>,
    /// Songs you cancelled: Auto leaves them alone from then on (asking again still works).
    declined: HashSet<String>,
    /// Separation was stopped: idle workers drop their model (~1 GB) now instead of lingering.
    release: bool,
}

/// How many separations may run at once. Automatic (background) work gets one worker; a second
/// only while something you asked for is waiting, one per 4 CPU threads (max two), and only if
/// it fits in free memory (each needs `worker_mb`: ~1.1 GB for the full model, much less for
/// the fast one) keeping a quarter of RAM (at least 1.5 GB) spare.
/// `running` workers exist, `loaded` of them already hold their model (and are counted in
/// what's used); the rest are about to need theirs.
///
/// `manual` (the Parallel separations setting, 0 = automatic) asks for exactly that many, for
/// background work too; free memory still caps it, so too many can't run the machine out.
fn stem_worker_limit(running: usize, loaded: usize, urgent_waiting: bool, manual: usize, worker_mb: u64) -> usize {
    use crate::audio::stems::{cpu_workers, memory_mb};
    // Powerful machines (12+ threads, 16+ GB) always run two at once, even in the background.
    let powerful = std::thread::available_parallelism().map_or(false, |n| n.get() >= 12) && memory_mb().is_some_and(|(t, _)| t >= 15_000);
    if manual == 0 && !urgent_waiting && !powerful {
        return 1;
    }
    let cpu = if manual > 0 { manual } else if urgent_waiting { cpu_workers().max(if powerful { 2 } else { 1 }) } else { 2 };
    // Memory unknown: trust the CPU count.
    let Some((total, avail)) = memory_mb() else { return cpu.max(1) };
    let reserve = (total / 4).max(1536);
    let pending = running.saturating_sub(loaded) as u64 * worker_mb;
    let room = avail.saturating_sub(reserve + pending) / worker_mb.max(1);
    cpu.min(running + room as usize).max(1)
}

/// What Auto would run at once with nothing running yet: (background work, work you asked for).
pub fn stem_auto_workers() -> (usize, usize) {
    let mb = stem_worker_mb();
    (stem_worker_limit(0, 0, false, 0, mb), stem_worker_limit(0, 0, true, 0, mb))
}

/// Memory one separation takes with the model in use (the full one's if none is usable yet).
fn stem_worker_mb() -> u64 {
    crate::audio::stems::pick().unwrap_or(crate::audio::stems::Model::Full).worker_mb()
}

/// The queue and what's known about its songs (sent as the "queue" event).
#[derive(Serialize, Clone)]
pub struct QueueView {
    pub queue: Vec<Song>,
    pub track_info: std::collections::BTreeMap<String, TrackInfoView>,
}

#[derive(Serialize, Clone, Debug)]
pub struct StemJobView {
    pub song_id: String,
    pub title: String,
    /// "queued" | "waiting" (for the track to finish loading) | "loading" (the model) | "separating" | "done" | "error"
    pub state: String,
    pub progress: f32,
    pub eta: Option<f64>,
    pub error: Option<String>,
}

/// Saved between runs: what was loaded where, and how the decks were set.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Resume {
    index: Option<usize>,
    active: usize,
    auto: bool,
    shuffle: bool,
    ordered: bool,
    crossfader: f32,
    decks: [Option<DeckResume>; 2],
    /// Separations still to finish: (song id, asked for by you rather than Auto).
    stems: Vec<(String, bool)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeckResume {
    song: Song,
    pos: f64,
    volume: f32,
    gain: f32,
    eq: [f32; 3],
    filter: f32,
    tempo: f64,
    keylock: bool,
}

/// The BPM in the song's tags, as the server reports it.
pub(crate) fn tag_bpm(s: &Song) -> Option<f64> {
    s.extra.get("bpm").and_then(Value::as_f64).filter(|b| (40.0..=250.0).contains(b))
}

/// Bump when the detectors change so cached results are recomputed.
/// 2: tempo octave rule (half-time feel over 155 BPM, by genre).
/// 3: neural beat tracking (`audio::beats`): tempo, grid and bar 1 from tracked beats.
/// 4: key detector: fitted templates in two registers, at one working rate whatever the file's
///    sample rate (hi-res files used to get different keys from the same music).
pub(crate) const TRACK_INFO_VERSION: u32 = 4;

/// What tells one file of a song from another: its size on the server. A song keeps its id when
/// its file is replaced (a better rip, a switch to FLAC), but hardly ever its exact size.
fn source_size(s: &Song) -> Option<u64> {
    s.extra.get("size").and_then(Value::as_u64).filter(|n| *n > 0)
}

/// What we remember about a song after analysing it once.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrackInfo {
    pub v: u32,
    pub bpm: Option<f64>,
    pub offset: f64,
    /// (tonic pitch class, minor)
    pub key: Option<(u8, bool)>,
    /// The file this was measured on (`source_size`). None: not known (an entry from before
    /// this was recorded, or one another machine shared).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<u64>,
}

impl TrackInfo {
    fn from_analysis(a: &crate::audio::analysis::Analysis, src: Option<u64>) -> Self {
        Self { v: TRACK_INFO_VERSION, bpm: a.detected_bpm, offset: a.detected_offset, key: a.key.map(|k| (k.tonic, k.minor)), src }
    }

    /// Measured on a different file from the one the song has now: its tempo, grid and key
    /// belong to the old audio (another master can be a few percent faster, or start later).
    fn from_another_file(&self, now: Option<u64>) -> bool {
        matches!((self.src, now), (Some(was), Some(now)) if was != now)
    }

    /// An entry still current, or None when the song needs analysing again: every older
    /// version came from a different beat detector, and fixing that needs the audio.
    pub fn upgrade(&self, _genre: Option<&str>) -> Option<TrackInfo> {
        (self.v == TRACK_INFO_VERSION).then(|| self.clone())
    }

    fn known(&self) -> Known {
        Known { bpm: self.bpm, offset: self.offset, key: self.key.map(|(tonic, minor)| crate::audio::key::Key { tonic, minor }) }
    }
}

const TAKEOVER_BUFFER_SECS: f64 = 1.0;
const PRELOAD_READY_SECS: f64 = 3.0;
/// Start loading the next track this long before the current one ends: enough
/// for a phrase-aligned mix plus a tempo ramp, and for slow connections.
const PRELOAD_AHEAD_SECS: f64 = 90.0;

impl Core {
    pub fn new(app: AppHandle, engine: Arc<Mutex<Engine>>) -> Arc<Self> {
        let settings: Settings = config::load(&config::settings_path()).unwrap_or_default();
        crate::gpu::set_enabled(settings.use_gpu);
        crate::audio::stems::set_choice(crate::audio::stems::Choice::parse(&settings.stems_model));
        {
            let mut e = engine.lock();
            e.master = settings.volume;
            e.restore_tempo = settings.restore_tempo;
            let q = &settings.eq;
            e.master_eq.set(q.enabled, &q.gains, q.preamp, q.auto_headroom);
        }
        Arc::new(Self {
            app,
            engine,
            player: Mutex::new(Player::new(settings)),
            api: RwLock::new(None),
            downloads: Downloads::new(),
            local: Library::new(),
            media: Mutex::new(None),
            recording: Mutex::new(None),
            midi: crate::midi::new_state(),
            #[cfg(target_os = "linux")]
            bus: Mutex::new(None),
            ducked: std::sync::atomic::AtomicBool::new(false),
            updater: Default::default(),
            queue_sig: Mutex::new(0),
            settings_dirty: Mutex::new(None),
            media_last: Mutex::new((None, false, Instant::now(), 0.0)),
            bpm_overrides: Mutex::new(config::load(&config::bpm_overrides_path()).unwrap_or_default()),
            loudness: Mutex::new(config::load(&config::loudness_path()).unwrap_or_default()),
            grids: Mutex::new(config::load(&config::grids_path()).unwrap_or_default()),
            track_info: Mutex::new(config::load(&config::track_info_path()).unwrap_or_default()),
            share: Default::default(),
            cast: Default::default(),
            live: Default::default(),
            stems: Default::default(),
            bulk: Default::default(),
            replan_pending: AtomicBool::new(false),
            info_sync: Default::default(),
            pad_bank: Default::default(),
            pads_saving: Mutex::new(()),
            prefetch: Default::default(),
        })
    }

    /// Send the player state. The queue and its track info travel separately, in a "queue"
    /// event sent only when they've changed; the "player" event carries them empty.
    pub fn emit_player(&self) {
        // Held throughout, so two threads can't send their queues out of order.
        let mut last = self.queue_sig.lock();
        // Cheap fingerprint of what the "queue" event carries (song ids + their BPM/key),
        // taken without cloning the queue. Only when it moves is the queue rebuilt and sent.
        let (sig, mut v) = {
            use std::hash::{Hash, Hasher};
            let p = self.player.lock();
            let info = self.track_info.lock();
            let grids = self.grids.lock();
            let over = self.bpm_overrides.lock();
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for s in p.queue.iter().chain(p.deck_song.iter().flatten()) {
                s.id.hash(&mut h);
                s.title.hash(&mut h);
                let cached = info.get(&s.id);
                let bpm = grids.get(&s.id).map(|g| g.0).or_else(|| over.get(&s.id).copied()).or(cached.and_then(|c| c.bpm)).or_else(|| tag_bpm(s));
                bpm.map(f64::to_bits).hash(&mut h);
                cached.and_then(|c| c.key).hash(&mut h);
            }
            (h.finish(), p.view_with(false))
        };
        let changed = *last != sig;
        *last = sig;
        EMITS[0].fetch_add(1, Ordering::Relaxed);
        if changed {
            EMITS[1].fetch_add(1, Ordering::Relaxed);
            let mut full = self.player_view();
            let q = QueueView { queue: std::mem::take(&mut full.queue), track_info: std::mem::take(&mut full.track_info) };
            let _ = self.app.emit("queue", &q);
        }
        v.track_info = Default::default();
        let _ = self.app.emit("player", v);
    }

    /// Like `track_info_for`, falling back on the BPM in the file's tags for songs that haven't
    /// been analysed (the server passes it on), so tagged libraries mix in tempo order at once.
    pub fn track_info_songs<'a>(&self, songs: impl IntoIterator<Item = &'a Song>) -> std::collections::HashMap<String, TrackInfoView> {
        let songs: Vec<&Song> = songs.into_iter().collect();
        let ids: Vec<String> = songs.iter().map(|s| s.id.clone()).collect();
        let mut info = self.track_info_for(&ids);
        for s in songs {
            if let Some(b) = tag_bpm(s) {
                info.entry(s.id.clone()).or_insert(TrackInfoView { bpm: None, key: None }).bpm.get_or_insert(b);
            }
        }
        info
    }

    /// The player state plus cached BPM/key for queued songs (user corrections win).
    /// What's known (from earlier analysis or corrections) about these songs' BPM and key.
    pub fn track_info_for(&self, ids: &[String]) -> std::collections::HashMap<String, TrackInfoView> {
        let info = self.track_info.lock();
        let grids = self.grids.lock();
        let over = self.bpm_overrides.lock();
        ids.iter()
            .filter_map(|id| {
                let cached = info.get(id);
                let bpm = grids.get(id).map(|g| g.0).or_else(|| over.get(id).copied()).or(cached.and_then(|c| c.bpm));
                let key = cached.and_then(|c| c.key);
                (bpm.is_some() || key.is_some()).then(|| (id.clone(), TrackInfoView { bpm, key }))
            })
            .collect()
    }

    pub fn player_view(&self) -> PlayerView {
        let mut v = self.player.lock().view();
        // Lock order matches edit_grid: grids before bpm_overrides.
        let info = self.track_info.lock();
        let grids = self.grids.lock();
        let over = self.bpm_overrides.lock();
        for s in v.queue.iter().chain(v.deck_songs.iter().flatten()) {
            let cached = info.get(&s.id);
            let bpm = grids.get(&s.id).map(|g| g.0).or_else(|| over.get(&s.id).copied()).or(cached.and_then(|c| c.bpm)).or_else(|| tag_bpm(s));
            let key = cached.and_then(|c| c.key);
            if bpm.is_some() || key.is_some() {
                v.track_info.insert(s.id.clone(), TrackInfoView { bpm, key });
            }
        }
        v
    }

    pub fn toast(&self, msg: impl Into<String>) {
        let _ = self.app.emit("toast", msg.into());
    }

    /// Settings are written shortly after the last change (sliders send dozens a second).
    pub fn save_settings(&self) {
        *self.settings_dirty.lock() = Some(Instant::now());
    }

    pub fn flush_settings(&self, force: bool) {
        let due = {
            let mut d = self.settings_dirty.lock();
            let due = d.is_some_and(|t| force || t.elapsed() >= Duration::from_millis(400));
            if due {
                *d = None;
            }
            due
        };
        if due {
            let s = self.player.lock().settings.clone();
            let _ = config::save(&config::settings_path(), &s);
        }
    }

    /// Write the BPM / key cache (serialised under the lock, written outside it).
    pub(crate) fn save_track_info(&self) {
        self.info_sync.dirty.store(true, Ordering::Relaxed);
        let bytes = serde_json::to_vec(&*self.track_info.lock());
        if let Ok(b) = bytes {
            let path = config::track_info_path();
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let tmp = path.with_extension("tmp");
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(tmp, path);
            }
        }
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        self.engine.lock().snapshot()
    }

    // ---------------- loading ----------------

    /// Begin loading `song` onto `deck`. Must be called with the player lock held (passed in).
    fn start_load(self: &Arc<Self>, p: &mut Player, deck: usize, song: Song, kind: LoadKind, index: Option<usize>) -> u64 {
        let load_id = p.next_load_id;
        p.next_load_id += 1;
        if let Some(c) = p.deck_cancel[deck].take() {
            c.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        p.deck_cancel[deck] = Some(cancel.clone());
        p.deck_load[deck] = load_id;
        // A saved position / mixer state waiting for the track that was here doesn't apply to this one.
        p.restore[deck] = None;
        {
            // The Auto DJ reuses a deck: back to the track's own tempo (the last mix may have left
            // it ramped). Key lock goes off again if the Auto DJ was the one that turned it on.
            let mut e = self.engine.lock();
            if !matches!(kind, LoadKind::Manual) && !e.decks[deck].playing {
                e.set_tempo(deck, 1.0);
            }
            if std::mem::take(&mut p.auto_keylock[deck]) {
                let old = e.set_keylock(deck, None);
                drop(e);
                drop(old);
            }
        }
        let pending = |idx: usize| Pending { deck, load_id, index: idx, song_id: song.id.clone() };
        match kind {
            LoadKind::Preload => p.preload = index.map(pending),
            LoadKind::Takeover => p.takeover = index.map(pending),
            LoadKind::Manual => {}
        }
        let me = self.clone();
        std::thread::Builder::new()
            .name(format!("load-deck-{deck}"))
            .spawn(move || me.load_thread(deck, song, load_id, cancel))
            .expect("spawn loader");
        load_id
    }

    /// Open a song's audio: a local file or download if there is one, else the server stream.
    fn open_song(&self, song: &Song, cancel: &Arc<AtomicBool>) -> anyhow::Result<(Box<dyn MediaSource>, Option<String>)> {
        self.open_song_src(song, cancel).map(|(m, e, _)| (m, e))
    }

    /// `open_song`, and where the audio comes from (shown by the player).
    fn open_song_src(&self, song: &Song, cancel: &Arc<AtomicBool>) -> anyhow::Result<(Box<dyn MediaSource>, Option<String>, SourceInfo)> {
        let local = self.local.path_of(&song.id).map(|p| (p, "file")).or_else(|| self.downloads.local_path(&song.id).map(|p| (p, "download")));
        if song.id.starts_with("lt-") && local.is_none() {
            anyhow::bail!("file is missing from your local library (moved or deleted?)");
        }
        if let Some((path, kind)) = local {
            let ext = path.extension().and_then(|e| e.to_str()).map(str::to_string);
            let kbps = (kind == "download").then(|| self.downloads.entry_kbps(&song.id)).flatten();
            return Ok((Box::new(std::fs::File::open(&path)?), ext.clone(), SourceInfo { kind, kbps, format: ext.map(|e| e.to_ascii_uppercase()) }));
        }
        if netstate::is_offline() {
            anyhow::bail!("{OFFLINE_SKIP}");
        }
        let api = self.api.read().clone().ok_or_else(|| anyhow::anyhow!("not connected to a server"))?;
        let setting = self.player.lock().settings.stream_quality.clone();
        let kbps = netstate::resolve(&setting, song);
        let probe = setting == "auto" && kbps.is_none() && netstate::needs_probe(song);
        let (reader, kbps) = if let Some(hit) = self.take_prefetched(&song.id, kbps, &setting, cancel) {
            hit
        } else if probe {
            // No recent measurement: start on the original and time the first second of it; if
            // it arrives too slowly to stay ahead of playback, switch to a transcode.
            let r = net::open(&api.stream_url_at(&song.id, None), cancel.clone())?;
            let need = netstate::song_kbps(song) as f64 * netstate::headroom(song);
            let rate = r.probe_kbps((need * 2.0 * 125.0) as u64, Duration::from_millis(2500));
            // The first seconds of a connection are its slowest (it's still speeding up), so
            // an original that's already arriving faster than it plays is kept.
            let keeps_up = |k: f64| k >= netstate::song_kbps(song) as f64 * 1.1;
            match rate.and_then(|k| {
                netstate::note_probe(k);
                if keeps_up(k) { None } else { netstate::auto_kbps(song, k) }
            }) {
                Some(k) if !cancel.load(Ordering::Relaxed) => {
                    r.abort();
                    (self.open_transcode(&api, song, k, cancel, false)?, Some(k))
                }
                _ => (r, None),
            }
        } else if let Some(k) = kbps {
            (self.open_transcode(&api, song, k, cancel, false)?, Some(k))
        } else {
            (net::open(&api.stream_url_at(&song.id, None), cancel.clone())?, None)
        };
        let ext = reader.ext_hint().map(str::to_string).or_else(|| song.suffix.clone());
        let transcoded = kbps.is_some() && reader.ext_hint() == Some("mp3");
        if !transcoded {
            netstate::note_original(song);
        }
        let info = SourceInfo { kind: "stream", kbps: if transcoded { kbps } else { None }, format: ext.as_ref().map(|e| e.to_ascii_uppercase()) };
        Ok((Box::new(reader), ext, info))
    }

    /// The server's MP3 transcode of a song; the original if the server can't transcode.
    /// `background`: a fetch ahead of the queue (see `net::open_background`).
    fn open_transcode(&self, api: &crate::subsonic::Subsonic, song: &Song, kbps: u32, cancel: &Arc<AtomicBool>, background: bool) -> anyhow::Result<net::NetReader> {
        let open = |url: &str| if background { net::open_background(url, cancel.clone()) } else { net::open(url, cancel.clone()) };
        match open(&api.stream_url_at(&song.id, Some(kbps))) {
            Ok(r) => Ok(r),
            Err(e) if netstate::is_unreachable(&e) => Err(e),
            Err(e) => {
                eprintln!("transcode failed for {} ({e:#}); streaming the original", song.title);
                open(&api.stream_url_at(&song.id, None))
            }
        }
    }

    /// The stream fetched ahead for this song, if there's one at the quality wanted (with Auto
    /// quality, any that has finished arriving will do). It stops reading when `cancel` is set.
    fn take_prefetched(&self, id: &str, kbps: Option<u32>, setting: &str, cancel: &Arc<AtomicBool>) -> Option<(net::NetReader, Option<u32>)> {
        let mut pf = self.prefetch.lock();
        let i = pf.held.iter().position(|e| e.id == id)?;
        let e = pf.held.remove(i);
        let (_, done, failed) = e.reader.progress();
        if failed || !prefetch_fits(e.kbps, kbps, setting == "auto", done) {
            e.cancel.store(true, Ordering::Relaxed);
            return None;
        }
        Some((e.reader.share(cancel.clone()), e.kbps))
    }

    /// Fetch ahead every second (see `prefetch_step`).
    pub fn spawn_prefetcher(self: &Arc<Self>) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("prefetch".into()).spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            me.prefetch_step();
        });
    }

    /// Keep the next few streamed songs in the queue downloading into memory, one at a time and
    /// only while nothing else is downloading (a deck that's loading comes first), so playback
    /// never waits on the network. A song added to the queue close to the top joins in; ones
    /// moved away, removed, or already loading onto a deck are let go.
    fn prefetch_step(&self) {
        let setting;
        let connected = self.api.read().is_some();
        let want: Vec<Song> = {
            let p = self.player.lock();
            setting = p.settings.stream_quality.clone();
            if !p.auto || netstate::is_offline() || !connected {
                Vec::new()
            } else {
                let busy: Vec<&str> = p.deck_song.iter().flatten().map(|s| s.id.as_str())
                    .chain([&p.preload, &p.takeover, &p.advancing].into_iter().flatten().map(|x| x.song_id.as_str()))
                    .collect();
                p.upcoming(PREFETCH_AHEAD).into_iter().filter(|s| !busy.contains(&s.id.as_str())).cloned().collect()
            }
        };
        // Only songs that would stream: not local files or downloads.
        let want: Vec<Song> = want
            .into_iter()
            .filter(|s| !s.id.starts_with("lt-") && self.local.path_of(&s.id).is_none() && self.downloads.local_path(&s.id).is_none())
            .collect();
        let next = {
            let mut pf = self.prefetch.lock();
            pf.failed.retain(|id| want.iter().any(|s| &s.id == id));
            let mut failed = Vec::new();
            pf.held.retain(|e| {
                let (got, done, bad) = e.reader.progress();
                let song = want.iter().find(|s| s.id == e.id);
                let right_quality = song.is_some_and(|s| prefetch_fits(e.kbps, netstate::resolve(&setting, s), setting == "auto", done));
                let keep = !bad && got <= PREFETCH_MAX_BYTES && right_quality;
                if !keep {
                    e.cancel.store(true, Ordering::Relaxed);
                    if bad || got > PREFETCH_MAX_BYTES {
                        failed.push(e.id.clone());
                    }
                }
                keep
            });
            pf.failed.extend(failed);
            let downloading = pf.held.iter().any(|e| !e.reader.progress().1);
            let held: u64 = pf.held.iter().map(|e| e.reader.progress().0).sum();
            if downloading || held > PREFETCH_BUDGET || net::foreground_busy() {
                return;
            }
            // The nearest one not fetched yet.
            let held_ids: Vec<&str> = pf.held.iter().map(|e| e.id.as_str()).collect();
            match want.iter().find(|s| !held_ids.contains(&s.id.as_str()) && !pf.failed.contains(&s.id)) {
                Some(s) => s.clone(),
                None => return,
            }
        };
        let Some(api) = self.api.read().clone() else { return };
        let kbps = netstate::resolve(&setting, &next);
        let cancel = Arc::new(AtomicBool::new(false));
        let opened = match kbps {
            Some(k) => self.open_transcode(&api, &next, k, &cancel, true),
            None => net::open_background(&api.stream_url_at(&next.id, None), cancel.clone()),
        };
        let mut pf = self.prefetch.lock();
        match opened {
            Ok(reader) => pf.held.push(Prefetched { id: next.id, kbps, reader, cancel }),
            Err(e) => {
                eprintln!("prefetch failed for {} ({e:#})", next.title);
                pf.failed.insert(next.id);
            }
        }
    }

    /// The cached analysis of a song, brought up to date for the current detector where that
    /// needs no audio (see `TrackInfo::upgrade`). None: it has to be analysed (again).
    fn cached_info(&self, song: &Song) -> Option<TrackInfo> {
        let (id, genre, size) = (song.id.as_str(), song_genre(song), source_size(song));
        let mut info = self.track_info.lock();
        let old = info.get_mut(id)?;
        // The song's file was replaced since: analyse the new one.
        if old.from_another_file(size) {
            return None;
        }
        if old.v == TRACK_INFO_VERSION {
            // Not known which file it came from: taken to be this one, so a later swap shows.
            if old.src.is_none() {
                old.src = size;
            }
            return Some(old.clone());
        }
        let mut new = old.upgrade(genre.as_deref())?;
        new.src = new.src.or(size);
        info.insert(id.to_string(), new.clone());
        self.info_sync.dirty.store(true, Ordering::Relaxed);
        Some(new)
    }

    /// Detect BPM and key for songs in the background (one at a time), filling the cache
    /// that the track lists and the Auto DJ read.
    pub fn analyse_songs(self: &Arc<Self>, songs: Vec<Song>) {
        let before = self.track_info.lock().values().filter(|t| t.v != TRACK_INFO_VERSION).count();
        let todo: Vec<Song> = songs.into_iter().filter(|s| self.cached_info(s).is_none()).collect();
        if self.track_info.lock().values().filter(|t| t.v != TRACK_INFO_VERSION).count() != before {
            self.save_track_info();
            self.sync_track_info();
        }
        let start = {
            let mut a = self.bulk.lock();
            let known: HashSet<String> = a.queue.iter().map(|s| s.id.clone()).collect();
            let fresh: Vec<Song> = todo.into_iter().filter(|s| !known.contains(&s.id)).collect();
            a.total += fresh.len();
            a.queue.extend(fresh);
            let start = !a.running && !a.queue.is_empty();
            if start {
                a.running = true;
                a.cancel.store(false, Ordering::Relaxed);
            }
            start
        };
        self.emit_bulk();
        if start {
            let me = self.clone();
            let _ = std::thread::Builder::new().name("analyse".into()).spawn(move || me.bulk_worker());
        }
    }

    /// Cached results from an older detector.
    pub fn outdated_analysis(&self) -> usize {
        self.track_info.lock().values().filter(|t| t.v != TRACK_INFO_VERSION).count()
    }

    /// After the detector changes: bring every cached analysis up to date, when you ask for
    /// it. Most entries are upgraded in place straight away (see `TrackInfo::upgrade`); the rest
    /// are analysed again in the background, like "Analyse BPM & key" (progress in the top bar).
    pub fn upgrade_library_analysis(self: &Arc<Self>) {
        let stale: HashSet<String> = self.track_info.lock().iter().filter(|(_, t)| t.v != TRACK_INFO_VERSION).map(|(k, _)| k.clone()).collect();
        if stale.is_empty() {
            return;
        }
        let me = self.clone();
        crate::host::async_runtime::spawn(async move {
            let mut songs = me.library_songs().await;
            songs.retain(|s| stale.contains(&s.id));
            eprintln!("updating cached BPM / key analysis for {} songs", songs.len());
            me.analyse_songs(songs);
        });
    }

    /// Every song in the library: local folders plus the whole server (paged search).
    async fn library_songs(&self) -> Vec<Song> {
        let parse = |v: &Value| -> Vec<Song> { v.as_array().into_iter().flatten().filter_map(|s| serde_json::from_value::<Song>(s.clone()).ok()).collect() };
        let mut songs = parse(&self.local.tracks());
        let api = self.api.read().clone();
        if let Some(api) = api {
            let mut offset = 0usize;
            loop {
                let q = [("query", String::new()), ("songCount", "500".into()), ("songOffset", offset.to_string()), ("artistCount", "0".into()), ("albumCount", "0".into())];
                let params: Vec<(String, String)> = q.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
                let page = match api.get("search3", &params).await {
                    Ok(r) => parse(r.pointer("/searchResult3/song").unwrap_or(&Value::Null)),
                    Err(e) => {
                        eprintln!("couldn't list the library: {e:#}");
                        break;
                    }
                };
                let n = page.len();
                songs.extend(page);
                offset += n;
                if n < 500 {
                    break;
                }
            }
        }
        songs
    }

    /// Songs for "Check tempos by ear": analysed ones whose tempo could be read at half or
    /// double, mostly from the band where that's least clear (140–168), a few from either side,
    /// leaving out songs already corrected or rated.
    pub async fn tempo_check_songs(&self, n: usize, only: Option<Vec<Song>>) -> Vec<TempoCheckSong> {
        use rand::seq::SliceRandom;
        let songs = match only {
            Some(list) => list,
            None => self.library_songs().await,
        };
        let rated = tempo_votes();
        let info = self.track_info.lock().clone();
        let over = self.bpm_overrides.lock().clone();
        let mut bands: [Vec<TempoCheckSong>; 3] = Default::default();
        let mut seen = HashSet::new();
        for s in songs {
            if over.contains_key(&s.id) || rated.contains_key(&s.id) || !seen.insert(s.id.clone()) {
                continue;
            }
            let Some(t) = info.get(&s.id) else { continue };
            let Some(bpm) = t.bpm else { continue };
            if t.v != TRACK_INFO_VERSION || s.duration.unwrap_or(0.0) < 60.0 {
                continue;
            }
            let band = if (140.0..168.0).contains(&bpm) {
                0
            } else if (120.0..140.0).contains(&bpm) {
                1
            } else if (78.0..92.0).contains(&bpm) {
                2
            } else {
                continue;
            };
            bands[band].push(TempoCheckSong { song: s, bpm, offset: t.offset });
        }
        let mut rng = rand::thread_rng();
        let want = [n * 6 / 10, n * 2 / 10, n - n * 6 / 10 - n * 2 / 10];
        let mut out = Vec::new();
        for (b, k) in bands.iter_mut().zip(want) {
            b.shuffle(&mut rng);
            // One song per artist where possible, so a few big artists don't fill the list.
            let mut artists = HashSet::new();
            let (first, rest): (Vec<_>, Vec<_>) = b.drain(..).partition(|x| artists.insert(x.song.artist.clone().unwrap_or_default().to_lowercase()));
            out.extend(first.into_iter().chain(rest).take(k));
        }
        out.shuffle(&mut rng);
        out
    }

    /// A WAV clip of a song for the tempo check: `secs` long from `at` (clamped into the song),
    /// prefixed with the clip's real start in seconds (8 bytes, little-endian f64).
    pub fn tempo_clip(&self, song: &Song, at: f64, secs: f64) -> anyhow::Result<Vec<u8>> {
        let cancel = Arc::new(AtomicBool::new(false));
        let (source, ext) = self.open_song(song, &cancel)?;
        let buf = decode_progressive(source, ext.as_deref(), song.duration, cancel, |_| {})?;
        let sr = buf.sample_rate as usize;
        let n = buf.decoded_frames();
        let len = ((secs * sr as f64) as usize).min(n);
        let start = ((at.max(0.0) * sr as f64) as usize).min(n - len);
        let mut wav = Vec::with_capacity(52 + len * 4);
        wav.extend_from_slice(&(start as f64 / sr as f64).to_le_bytes());
        let data = (len * 4) as u32;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&(sr as u32).to_le_bytes());
        wav.extend_from_slice(&(sr as u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data.to_le_bytes());
        for i in start..start + len {
            let (l, r) = buf.frame(i);
            for x in [l, r] {
                wav.extend_from_slice(&((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
            }
        }
        Ok(wav)
    }

    /// The user's answer for one song in the tempo check: kept (for tuning the detector), and
    /// when it differs from the detected tempo, applied as their BPM for the song.
    pub fn tempo_vote(&self, song: &Song, detected: f64, chosen: Option<f64>) {
        let mut votes = tempo_votes();
        votes.insert(
            song.id.clone(),
            serde_json::json!({ "detected": detected, "chosen": chosen, "title": song.title, "artist": song.artist, "genre": song_genre(song) }),
        );
        let _ = config::save(&tempo_votes_path(), &votes);
        if let Some(c) = chosen {
            if (c / detected - 1.0).abs() > 0.1 {
                let mut o = self.bpm_overrides.lock();
                o.insert(song.id.clone(), c);
                let _ = config::save(&config::bpm_overrides_path(), &*o);
            }
        }
    }

    pub fn analyse_cancel(&self) {
        let mut a = self.bulk.lock();
        a.queue.clear();
        a.cancel.store(true, Ordering::Relaxed);
        drop(a);
        self.emit_bulk();
    }

    fn emit_bulk(&self) {
        let a = self.bulk.lock();
        let v = serde_json::json!({ "running": a.running, "done": a.done, "total": a.total, "current": a.current, "failed": a.failed });
        drop(a);
        let _ = self.app.emit("analyse", v);
    }

    fn bulk_worker(self: Arc<Self>) {
        let mut unsaved = 0;
        loop {
            let (song, cancel) = {
                let mut a = self.bulk.lock();
                match a.queue.pop_front() {
                    Some(s) => {
                        a.current = Some(s.title.clone());
                        (s, a.cancel.clone())
                    }
                    None => {
                        if a.failed > 0 {
                            let n = a.failed;
                            let first = a.first_error.take().unwrap_or_default();
                            self.toast(if n == 1 { format!("Couldn't analyse {first}") } else { format!("Couldn't analyse {n} songs, e.g. {first}") });
                        }
                        a.running = false;
                        a.current = None;
                        a.done = 0;
                        a.total = 0;
                        a.failed = 0;
                        a.first_error = None;
                        break;
                    }
                }
            };
            self.emit_bulk();
            let r = (|| -> anyhow::Result<()> {
                let (source, ext) = self.open_song(&song, &cancel)?;
                let buf = decode_progressive(source, ext.as_deref(), song.duration, cancel.clone(), |_| {})?;
                if cancel.load(Ordering::Relaxed) {
                    anyhow::bail!("cancelled");
                }
                let a = crate::audio::analysis::analyze(&buf, song_genre(&song).as_deref());
                self.track_info.lock().insert(song.id.clone(), TrackInfo::from_analysis(&a, source_size(&song)));
                Ok(())
            })();
            {
                let mut a = self.bulk.lock();
                a.done += 1;
                if let Err(e) = &r {
                    if !cancel.load(Ordering::Relaxed) {
                        let why = bulk_failure_reason(e);
                        eprintln!("couldn't analyse \"{}\" ({}): {e:#}", song.title, song.id);
                        a.failed += 1;
                        if a.first_error.is_none() {
                            a.first_error = Some(format!("\"{}\": {why}", song.title));
                        }
                    }
                }
            }
            unsaved += 1;
            if unsaved >= 25 {
                unsaved = 0;
                self.save_track_info();
            }
            // Lists refresh their BPM / key columns from this.
            self.emit_player();
        }
        self.save_track_info();
        self.emit_bulk();
        self.emit_player();
        self.sync_track_info();
        if self.replan_pending.swap(false, Ordering::AcqRel) {
            self.queue_replan_with(0.0);
        }
    }

    fn load_thread(self: Arc<Self>, deck: usize, song: Song, load_id: u64, cancel: Arc<AtomicBool>) {
        let result = (|| -> anyhow::Result<()> {
            let (source, ext, src) = self.open_song_src(&song, &cancel)?;
            let me = self.clone();
            let song_for_ready = song.clone();
            let buf = decode_progressive(source, ext.as_deref(), song.duration, cancel.clone(), move |buf| {
                let mut p = me.player.lock();
                if p.deck_load[deck] != load_id {
                    buf.cancelled.store(true, Ordering::Relaxed);
                    return;
                }
                let mode = p.settings.normalize.clone();
                let known = me.norm_gain(&song_for_ready, &mode);
                p.deck_song[deck] = Some(song_for_ready);
                p.deck_source[deck] = Some(src.clone());
                // With Auto on, every track on a deck (the ones put back at startup too); and a
                // separation that was still going when Blackbird last closed carries on, as yours if
                // you'd asked for it.
                let id = p.deck_song[deck].as_ref().unwrap().id.clone();
                let resumed = p.resume_stems.iter().position(|x| x.0 == id).map(|i| p.resume_stems.remove(i).1);
                let stem_job = if !p.settings.dj_mode {
                    None
                } else if let Some(asked) = resumed {
                    Some((p.deck_song[deck].clone().unwrap(), buf.clone(), asked))
                } else if p.settings.stems_auto {
                    Some((p.deck_song[deck].clone().unwrap(), buf.clone(), false))
                } else {
                    None
                };
                let mut e = me.engine.lock();
                let old = e.load(deck, buf, load_id);
                if let Some(g) = known {
                    e.set_norm(deck, load_id, g, true);
                }
                // Stems separated earlier for this song: ready straight away.
                if let Some(st) = crate::audio::stems::Stems::open(&p.deck_song[deck].as_ref().unwrap().id) {
                    e.attach_stems(deck, load_id, st);
                }
                drop(e);
                drop(p);
                drop(old); // free the previous track's memory outside the locks
                // The song that was on this deck may have been waiting for (or getting) stems.
                me.prune_stem_jobs();
                if let Some((song, track, asked)) = stem_job {
                    me.queue_stems(song, track, asked);
                }
                me.emit_player();
            })?;
            // Measure loudness once per song if there were no tags / cached value.
            let mode = self.player.lock().settings.normalize.clone();
            if !cancel.load(Ordering::Relaxed) && mode != "off" && self.norm_gain(&song, &mode).is_none() {
                if let Some(l) = crate::audio::loudness::measure(&buf) {
                    {
                        let mut cache = self.loudness.lock();
                        cache.insert(song.id.clone(), l);
                        let _ = config::save(&config::loudness_path(), &*cache);
                    }
                    let g = crate::audio::loudness::gain_for(l.lufs, l.peak);
                    let mut e = self.engine.lock();
                    let immediate = !e.decks[deck].playing || e.decks[deck].pos_secs() < 0.3;
                    e.set_norm(deck, load_id, g, immediate);
                }
            }
            drop(buf);
            Ok(())
        })();
        if let Err(e) = result {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            eprintln!("load failed for {}: {e:#}", song.title);
            let offline_skip = e.to_string() == OFFLINE_SKIP;
            {
                let mut p = self.player.lock();
                p.bad.insert(song.id.clone());
                if let Some(t) = p.takeover.take_if(|t| t.load_id == load_id) {
                    // Offline and you picked a song that isn't downloaded: play the next one that is.
                    if offline_skip {
                        let n = p.queue.len();
                        let next = (t.index + 1..n).find(|&j| {
                            let id = &p.queue[j].id;
                            !p.bad.contains(id) && (self.downloads.local_path(id).is_some() || self.local.path_of(id).is_some())
                        });
                        if let Some(j) = next {
                            self.start_index_locked(&mut p, j);
                        }
                    }
                }
                if p.preload.as_ref().is_some_and(|t| t.load_id == load_id) {
                    p.preload = None;
                }
            }
            if !offline_skip {
                self.toast(format!("Couldn't play \"{}\": {e}", song.title));
            } else if netstate::first_skip_notice() {
                self.toast("Offline: skipping songs that aren't downloaded");
            }
        }
    }

    // ---------------- queue / transport ----------------

    /// `ordered`: the songs are in the order you chose (an album, a playlist) and play straight
    /// through; false for a shuffle or a mix, which Auto DJ mixes in DJ mode.
    pub fn play_queue(self: &Arc<Self>, songs: Vec<Song>, index: usize, ordered: bool) {
        let mut p = self.player.lock();
        // A new queue ends any genre / era focus (genre_mix and era_mix set it again after this).
        p.genre_focus = None;
        p.era_focus = None;
        p.radio_anchor.clear();
        p.radio_target = RADIO_START;
        // DJ mode with a track playing: never cut it off mid-mix. It stays on and the new music
        // becomes the queue after it, ready to mix into.
        let playing = p.settings.dj_mode && !songs.is_empty() && {
            let e = self.engine.lock();
            e.decks[p.active].playing || e.transition.is_some()
        };
        if let Some(cur) = p.index.and_then(|i| p.queue.get(i).cloned()).filter(|_| playing) {
            let mut q = vec![cur];
            q.extend(songs.into_iter().skip(index));
            p.queue = q;
            p.index = Some(0);
            p.shuffle = false;
            p.unshuffled = None;
            p.ordered = ordered;
            p.bad.clear();
            self.revalidate_next(&mut p);
            drop(p);
            self.toast("Queued after the playing track");
            self.emit_player();
            return;
        }
        p.queue = songs;
        if p.queue.is_empty() {
            p.index = None;
        }
        p.shuffle = false;
        p.unshuffled = None;
        p.ordered = ordered;
        p.bad.clear();
        let i = index.min(p.queue.len().saturating_sub(1));
        self.start_index_locked(&mut p, i);
        drop(p);
        self.emit_player();
    }

    pub fn play_index(self: &Arc<Self>, index: usize) {
        let mut p = self.player.lock();
        if index < p.queue.len() {
            self.start_index_locked(&mut p, index);
        }
        drop(p);
        self.emit_player();
    }

    fn start_index_locked(self: &Arc<Self>, p: &mut Player, i: usize) {
        let Some(song) = p.queue.get(i).cloned() else { return };
        p.auto = true;
        p.advancing = None;
        let mut e = self.engine.lock();
        e.cancel_transition();
        // Already preloaded? Then it's an instant switch.
        if let Some(pre) = p.preload.take() {
            if pre.song_id == song.id && e.decks[pre.deck].load_id == pre.load_id && e.decks[pre.deck].track.is_some() {
                // Mid-mix it's already playing: carry on from where it is.
                if !e.decks[pre.deck].playing {
                    e.decks[pre.deck].pos = 0.0;
                }
                p.takeover = Some(Pending { index: i, ..pre });
                return;
            }
        }
        let active = p.active;
        let deck = if e.decks[active].playing { 1 - active } else { active };
        drop(e);
        self.start_load(p, deck, song, LoadKind::Takeover, Some(i));
    }

    pub fn next(self: &Arc<Self>) {
        // DJ mode with Auto DJ off and a track waiting on the other deck: Next (media keys,
        // Ctrl+→, the deck's Skip button) mixes into it, beat-matched over 8 bars, as Mix does.
        {
            let p = self.player.lock();
            if p.settings.dj_mode && !p.auto {
                let (from, to) = (p.active, 1 - p.active);
                drop(p);
                let ready = {
                    let e = self.engine.lock();
                    e.decks[from].playing && e.decks[to].track.is_some() && !e.decks[to].playing && e.transition.is_none()
                };
                if ready {
                    let style = crate::commands::mix_style(self, to, 8.0, "auto");
                    if self.mix_to(to, 8.0, style).is_ok() {
                        self.emit_player();
                        return;
                    }
                }
            }
        }
        let mut p = self.player.lock();
        if let Some(i) = p.next_index(false) {
            // Auto DJ on and something playing: mix into the next track on the next bar
            // (beat-matched, short) instead of cutting.
            let mixable = p.auto
                && p.mix_secs() >= 0.5
                && p.advancing.is_none()
                && p.takeover.is_none()
                && p.skip_at.is_none()
                && Some(i) == p.next_index(true)
                && {
                    let e = self.engine.lock();
                    e.transition.is_none() && e.decks[p.active].playing
                };
            if mixable {
                p.skip_at = Some(Instant::now());
                p.plan = None;
                p.ramped = None;
            } else {
                p.skip_at = None;
                self.start_index_locked(&mut p, i);
            }
        }
        drop(p);
        self.emit_player();
    }

    /// A deck's Skip button. On the deck you're hearing it's Next (with Auto DJ on, a quick
    /// mix on the next bar). On the other deck it skips the track cued there: that song is
    /// marked as passed (moved to just before the current one) and the Auto DJ cues the one
    /// after it instead, staying on. A mix into it that has already begun is called off.
    pub fn skip_deck(self: &Arc<Self>, deck: usize) {
        let mut p = self.player.lock();
        if deck >= 2 {
            return;
        }
        let active = p.active;
        let hearing_other = {
            let e = self.engine.lock();
            !e.decks[active].playing && e.decks[deck].playing && e.transition.is_none()
        };
        if deck == active || hearing_other {
            drop(p);
            return self.next();
        }
        {
            let mut e = self.engine.lock();
            if e.transition.as_ref().is_some_and(|t| t.to == deck) {
                e.abort_transition();
            }
            if e.decks[deck].playing {
                e.pause(deck);
            }
        }
        p.advancing = None;
        p.preload = None;
        p.plan = None;
        p.ramped = None;
        p.skip_at = None;
        p.mix_override = None;
        let cued = p.deck_song[deck].as_ref().map(|s| s.id.clone());
        // (Not the repeat-one "next": that's the current song again.)
        if let (Some(ni), Some(cur)) = (p.next_index(false), p.index) {
            if ni != cur && cued.as_ref().map_or(true, |id| *id == p.queue[ni].id) {
                // Into the played part of the queue, so "next" is now the song after it.
                let s = p.queue.remove(ni);
                let at = if ni < cur { cur - 1 } else { cur };
                p.queue.insert(at, s);
                p.index = Some(if ni < cur { cur } else { cur + 1 });
            }
        }
        self.revalidate_next(&mut p);
        drop(p);
        self.emit_player();
    }

    pub fn prev(self: &Arc<Self>) {
        let mut p = self.player.lock();
        let active = p.active;
        let pos = self.engine.lock().decks[active].pos_secs();
        match p.index {
            Some(i) if pos < 3.0 && i > 0 => self.start_index_locked(&mut p, i - 1),
            Some(i) if pos < 3.0 && p.repeat == Repeat::All && !p.queue.is_empty() => {
                let last = p.queue.len() - 1;
                if last != i {
                    self.start_index_locked(&mut p, last)
                } else {
                    self.engine.lock().seek(active, 0.0)
                }
            }
            _ => self.engine.lock().seek(active, 0.0),
        }
        drop(p);
        self.emit_player();
    }

    pub fn toggle_play(self: &Arc<Self>) {
        let mut p = self.player.lock();
        let active = p.active;
        let has_track = self.engine.lock().decks[active].track.is_some();
        let mut e = self.engine.lock();
        let any_playing = e.decks.iter().any(|d| d.playing);
        if any_playing {
            // Global pause: stop everything that's running, remember it for resume.
            p.paused_decks = [e.decks[0].playing, e.decks[1].playing];
            for d in 0..2 {
                if e.decks[d].playing {
                    e.pause(d);
                }
            }
        } else if p.paused_decks.iter().any(|&b| b) {
            for d in 0..2 {
                if p.paused_decks[d] && e.decks[d].track.is_some() && !e.decks[d].ended {
                    e.play(d);
                }
            }
            p.paused_decks = [false; 2];
            if !e.decks.iter().any(|d| d.playing) {
                drop(e);
                if let Some(i) = p.index {
                    self.start_index_locked(&mut p, i);
                }
            }
        } else if has_track {
            if e.decks[active].ended {
                drop(e);
                if let Some(i) = p.index {
                    self.start_index_locked(&mut p, i);
                }
            } else {
                e.play(active);
            }
        } else if !p.queue.is_empty() {
            drop(e);
            let i = p.index.unwrap_or(0);
            self.start_index_locked(&mut p, i);
        }
        drop(p);
        self.emit_player();
    }

    /// Normalisation gain for a song from tags or the loudness cache (None = unknown yet).
    /// Takes the mode as an argument: callers often hold the player lock already.
    fn norm_gain(&self, song: &Song, mode: &str) -> Option<f32> {
        use crate::audio::loudness::{gain_for, lufs_from_replaygain};
        if mode == "off" {
            return Some(1.0);
        }
        let rg = song.extra.get("replayGain");
        let num = |k: &str| rg.and_then(|r| r.get(k)).and_then(|v| v.as_f64());
        let (gain_key, peak_key) = if mode == "album" { ("albumGain", "albumPeak") } else { ("trackGain", "trackPeak") };
        if let Some(g) = num(gain_key).or_else(|| num("trackGain")) {
            let peak = num(peak_key).or_else(|| num("trackPeak")).unwrap_or(0.0) as f32;
            return Some(gain_for(lufs_from_replaygain(g), peak));
        }
        self.loudness.lock().get(&song.id).map(|l| gain_for(l.lufs, l.peak))
    }

    /// Re-apply normalisation to whatever is loaded (after a settings change).
    /// The queue now holds a station's seed: radio builds it out to a full station right away
    /// (and keeps it that long) instead of waiting until it's nearly played out.
    pub fn radio_station(self: &Arc<Self>, anchor: Vec<Song>) {
        // A station never runs out, and radio only adds to a queue that plays through once:
        // with repeat or shuffle left on it would never fill, and the seed would play on a loop.
        self.set_shuffle(false);
        let mut p = self.player.lock();
        p.repeat = Repeat::Off;
        p.settings.repeat = "off".into();
        p.radio_target = RADIO_FILL;
        p.radio_hold = false;
        p.ordered = false;
        // The seed may have seeded radio before; it must be free to seed this station.
        p.radio_seed = None;
        p.radio_anchor = anchor;
        p.settings.radio = true;
        self.revalidate_next(&mut p);
        drop(p);
        self.save_settings();
        self.emit_player();
    }

    pub fn set_stream_quality(&self, q: &str) {
        self.player.lock().settings.stream_quality = q.to_string();
        self.save_settings();
        self.emit_player();
    }

    pub fn set_download_quality(&self, q: &str) {
        self.player.lock().settings.download_quality = q.to_string();
        self.save_settings();
        self.emit_player();
    }

    /// Offline mode (you chose it): play only downloads; downloads wait until it's off.
    pub fn set_offline_mode(&self, on: bool) {
        self.player.lock().settings.offline_mode = on;
        self.save_settings();
        netstate::set_forced(on);
        if !on {
            // Songs skipped while offline can play again.
            self.player.lock().bad.clear();
        }
        self.emit_player();
    }

    /// The server can be reached again: songs passed over while offline can play.
    pub fn back_online(&self) {
        self.player.lock().bad.clear();
        self.emit_player();
    }

    pub fn set_radio(&self, on: bool) {
        self.player.lock().settings.radio = on;
        self.save_settings();
        self.emit_player();
    }

    pub fn set_era_focus(&self, f: Option<EraFocus>) {
        self.player.lock().era_focus = f;
        self.emit_player();
    }

    pub fn set_genre_focus(&self, f: Option<GenreFocus>) {
        self.player.lock().genre_focus = f;
        self.emit_player();
    }

    /// The Parallel separations setting (0 = automatic).
    fn stems_parallel(&self) -> usize {
        self.player.lock().settings.stems_parallel as usize
    }

    pub fn set_stems_parallel(self: &Arc<Self>, n: u32) {
        self.player.lock().settings.stems_parallel = n.min(4);
        self.save_settings();
        self.emit_player();
        // More allowed now: start the extra workers for whatever is waiting.
        self.spawn_stem_workers();
    }

    /// Hi-res output on or off (see `Settings::hires_out`).
    pub fn set_hires_out(&self, on: bool) {
        self.player.lock().settings.hires_out = on;
        netstate::PREFER_HIRES.store(on, Ordering::Relaxed);
        crate::audio::output::allow_rate_switching(on);
        if !on {
            self.engine.lock().want_rate = None;
        }
        self.save_settings();
        self.emit_player();
    }

    /// Hi-res output: the rate the output should run at now. Only one track playing outside
    /// DJ mode counts (a mix of two tracks, keylock and the rest stay at the device's rate,
    /// and a switch mid-mix would gap the sound).
    fn update_out_rate(&self) {
        let (on, dj) = {
            let p = self.player.lock();
            (p.settings.hires_out, p.settings.dj_mode)
        };
        let mut e = self.engine.lock();
        if !on {
            return;
        }
        if dj {
            e.want_rate = None;
            return;
        }
        let playing: Vec<u32> = e.decks.iter().filter(|d| d.playing).filter_map(|d| d.track.as_ref().map(|t| t.sample_rate)).collect();
        if let [r] = playing[..] {
            e.want_rate = Some(r);
        }
    }

    /// GPU on or off: the beat tracker and any stem model loaded now keep running where they
    /// are; separations started from now on, and the next app start, follow the setting.
    pub fn set_use_gpu(&self, on: bool) {
        self.player.lock().settings.use_gpu = on;
        crate::gpu::set_enabled(on);
        self.save_settings();
        self.emit_player();
    }

    /// The Stem model setting ("auto" | "full" | "fast"). Separations already running finish
    /// with the model they started with; from then on the new choice is used, and with Auto on,
    /// tracks on the decks that only have fast stems are redone if the full model is now in use.
    pub fn set_stems_model(self: &Arc<Self>, model: &str) {
        let c = crate::audio::stems::Choice::parse(model);
        self.player.lock().settings.stems_model = c.name().to_string();
        crate::audio::stems::set_choice(c);
        self.save_settings();
        self.emit_player();
        self.requeue_deck_stems();
    }

    /// With Auto on in DJ mode: queue what's loaded for separation (the deck you're hearing
    /// first), as when Auto is switched on. Songs already done with the model in use are
    /// skipped.
    pub fn requeue_deck_stems(self: &Arc<Self>) {
        let on = {
            let p = self.player.lock();
            p.settings.stems_auto && p.settings.dj_mode
        };
        if !on {
            return;
        }
        let (first, _) = self.now_playing();
        for d in [first, 1 - first] {
            let song = self.player.lock().deck_song[d].clone();
            let track = self.engine.lock().decks[d].track.clone();
            if let (Some(song), Some(track)) = (song, track) {
                self.queue_stems(song, track, false);
            }
        }
    }

    pub fn set_stems_auto(self: &Arc<Self>, on: bool) {
        self.player.lock().settings.stems_auto = on;
        self.save_settings();
        self.emit_player();
        if !on {
            // Auto off stops what Auto started (ones you asked for carry on).
            self.stems_stop_all(true);
        }
        if on {
            // Start on what's loaded right now: the deck you're hearing first.
            let (first, _) = self.now_playing();
            for d in [first, 1 - first] {
                let song = self.player.lock().deck_song[d].clone();
                let track = self.engine.lock().decks[d].track.clone();
                if let (Some(song), Some(track)) = (song, track) {
                    self.queue_stems(song, track, false);
                }
            }
        }
    }

    pub fn set_cast_smooth(&self, on: bool) {
        let changed = std::mem::replace(&mut self.player.lock().settings.cast_smooth, on) != on;
        self.save_settings();
        self.emit_player();
        // The two modes are different streams: move a speaker that's playing onto the new one.
        if changed {
            crate::cast::resync(self);
        }
    }

    /// What TVs are shown: the visualiser or the now-playing page (switches live).
    pub fn set_cast_viz(&self, on: bool) {
        self.player.lock().settings.cast_viz = on;
        self.save_settings();
        self.emit_player();
    }

    pub fn set_cast_video(&self, on: bool) {
        self.player.lock().settings.cast_video = on;
        crate::cast::set_video(self, on);
        self.save_settings();
        self.emit_player();
    }

    /// Append radio picks for `seed` to the queue.
    async fn radio_fill(self: Arc<Self>, seed: Song) {
        let (queued, bpms, recent) = {
            let p = self.player.lock();
            let queued: HashSet<String> = p.queue.iter().map(|s| s.id.clone()).collect();
            // The station: the last few tracks up to the one the radio follows.
            let at = p.queue.iter().rposition(|s| s.id == seed.id);
            let mut recent: Vec<Song> = match at {
                Some(i) => p.queue[i.saturating_sub(3)..=i].to_vec(),
                None => vec![seed.clone()],
            };
            // An album or artist station: up to 8 of its songs, spread through it, go first, so
            // the whole record shapes the station (the song playing now still counts most).
            if !p.radio_anchor.is_empty() {
                let a = &p.radio_anchor;
                let n = a.len().min(8);
                let mut head: Vec<Song> = (0..n).map(|k| a[k * a.len() / n].clone()).filter(|s| !recent.iter().any(|r| r.id == s.id)).collect();
                head.extend(recent);
                recent = head;
            }
            drop(p);
            let info = self.track_info.lock();
            let over = self.bpm_overrides.lock();
            let mut bpms: std::collections::HashMap<String, f64> = info.iter().filter_map(|(k, v)| v.bpm.map(|b| (k.clone(), b))).collect();
            bpms.extend(over.iter().map(|(k, v)| (k.clone(), *v)));
            (queued, bpms, recent)
        };
        let mut picks = crate::radio::pick(&self, &recent, &queued, &bpms).await;
        {
            let mut p = self.player.lock();
            p.radio_busy = false;
            // The queue may have been replaced while the station was being put together (a genre
            // mix, an album…): its picks belong to what was playing then, not to this queue.
            // Songs added meanwhile (an album or two after clearing) also make these picks stale.
            let upcoming = p.index.map_or(p.queue.len(), |i| p.queue.len().saturating_sub(i + 1));
            let still = p.queue.last().is_some_and(|s| s.id == seed.id) && upcoming < p.radio_target;
            // Loop was switched on while the batch was being picked: the queue loops as it is.
            if !p.auto || !still || p.radio_hold || p.repeat != Repeat::Off {
                // Free the seed so the radio can look again once the queue runs short.
                p.radio_seed = None;
                return;
            }
            // A genre mix is on: nothing from outside its genres gets in.
            if let Some(f) = &p.genre_focus {
                let inside: HashSet<String> = f.genres.iter().map(|g| crate::genres::norm(g)).collect();
                picks.retain(|s| crate::radio::genres(s).iter().any(|g| inside.contains(&crate::genres::norm(g))));
            }
            // An era mix: only albums from that period.
            if let Some(f) = &p.era_focus {
                picks.retain(|s| s.extra.get("albumId").and_then(Value::as_str).is_some_and(|a| f.albums.iter().any(|x| x == a)));
            }
            let have: HashSet<&str> = p.queue.iter().map(|s| s.id.as_str()).collect();
            picks.retain(|s| !have.contains(s.id.as_str()));
            // Album / artist radio comes back to the record now and then: two of its songs not
            // played yet in each batch (the running order below fits them in).
            if !p.radio_anchor.is_empty() {
                use rand::seq::SliceRandom;
                let fresh: Vec<Song> = p.radio_anchor.iter().filter(|s| !have.contains(s.id.as_str()) && !picks.iter().any(|x| x.id == s.id)).cloned().collect();
                picks.extend(fresh.choose_multiple(&mut rand::thread_rng(), 2).cloned());
            }
            if !p.settings.mix_live {
                picks.retain(|s| !is_live(s));
            }
            // No second take on a song that's just been on (or is about to be), and one
            // version of each song per batch.
            let tail = p.queue.len().saturating_sub(12);
            let mut heard: HashSet<String> = p.queue[tail..].iter().map(|s| crate::flow::work(&s.title)).collect();
            picks.retain(|s| {
                let w = crate::flow::work(&s.title);
                w.is_empty() || heard.insert(w)
            });
            // Fit the batch into the running order: tempo and key flowing on from the song
            // before it (the batch's own tempo-sorted order if too few are analysed).
            let from = p.queue.last().cloned();
            drop(p);
            let info = self.track_info_songs(picks.iter().chain(from.iter()));
            if let Some(ordered) = crate::flow::order(from.as_ref(), picks.clone(), &info) {
                picks = ordered;
            }
            let mut p = self.player.lock();
            if p.queue.last().map(|s| &s.id) != from.as_ref().map(|s| &s.id) || p.repeat != Repeat::Off {
                p.radio_seed = None;
                return; // the queue changed meanwhile, or loop went on
            }
            // Marked as radio's, so switching loop on can take back the ones not played yet.
            for s in &mut picks {
                s.extra.insert(RADIO_MARK.into(), Value::Bool(true));
            }
            p.queue.extend(picks.iter().cloned());
            self.revalidate_next(&mut p);
        }
        let n = picks.len();
        if n > 0 {
        } else {
            self.toast("Radio couldn't find any more songs");
        }
        self.emit_player();
    }

    /// Save the queue (if it changed) and the deck state (if it changed).
    fn save_resume(&self, last: &mut (u64, String)) {
        let (queue_hash, queue, resume) = {
            let p = self.player.lock();
            // Queue work first: the engine lock is shared with the audio callback.
            let qh = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                for s in &p.queue {
                    s.id.hash(&mut h);
                }
                h.finish()
            };
            let queue = (qh != last.0).then(|| p.queue.clone());
            let e = self.engine.lock();
            let decks = std::array::from_fn(|i| {
                let d = &e.decks[i];
                // A restore that hasn't been applied yet keeps its saved state.
                if let Some(r) = &p.restore[i] {
                    return Some(r.clone());
                }
                let song = p.deck_song[i].clone()?;
                d.track.as_ref()?;
                Some(DeckResume {
                    song,
                    pos: (d.pos_secs() * 10.0).round() / 10.0,
                    volume: d.volume,
                    gain: d.gain,
                    eq: d.eq,
                    filter: d.filter,
                    tempo: d.tempo,
                    keylock: d.keylock,
                })
            });
            let r = Resume { index: p.index, active: p.active, auto: p.auto, shuffle: p.shuffle, ordered: p.ordered, crossfader: e.crossfader, decks, stems: p.resume_stems.clone() };
            (qh, queue, r)
        };
        let mut resume = resume;
        // Unfinished separations: queued, running, and ones from last time not resumed yet.
        {
            let s = self.stems.lock();
            let mut v: Vec<(String, bool)> = s.queue.iter().map(|(q, _, urgent)| (q.id.clone(), *urgent)).collect();
            for (id, c) in &s.cancel {
                if !c.load(Ordering::Relaxed) && !v.iter().any(|x| x.0 == *id) {
                    v.push((id.clone(), s.asked.contains(id)));
                }
            }
            for x in resume.stems.drain(..) {
                if !v.iter().any(|y| y.0 == x.0) {
                    v.push(x);
                }
            }
            resume.stems = v;
        }
        if let Some(q) = queue {
            if config::save(&config::queue_path(), &q).is_ok() {
                last.0 = queue_hash;
            }
        }
        let json = serde_json::to_string(&resume).unwrap_or_default();
        if json != last.1 {
            let _ = std::fs::create_dir_all(config::config_dir());
            if std::fs::write(config::resume_path(), &json).is_ok() {
                last.1 = json;
            }
        }
    }

    /// Put back what was playing last time: queue, decks (paused, at their positions) and mixer.
    pub fn restore_session(self: &Arc<Self>) {
        let queue: Vec<Song> = config::load(&config::queue_path()).unwrap_or_default();
        let r: Resume = config::load(&config::resume_path()).unwrap_or_default();
        let mut p = self.player.lock();
        p.queue = queue;
        p.index = r.index.filter(|&i| i < p.queue.len());
        p.active = r.active.min(1);
        p.auto = r.auto;
        p.shuffle = r.shuffle;
        p.ordered = r.ordered;
        p.resume_stems = r.stems;
        self.engine.lock().set_crossfader(r.crossfader);
        for (i, d) in r.decks.into_iter().enumerate() {
            if let Some(d) = d {
                self.start_load(&mut p, i, d.song.clone(), LoadKind::Manual, None);
                p.restore[i] = Some(d);
            }
        }
        drop(p);
        self.emit_player();
    }

    // ---------------- stems ----------------

    fn emit_stems(&self) {
        let jobs = self.stems.lock().jobs.clone();
        let _ = self.app.emit("stems", jobs);
    }

    fn stem_job(&self, song_id: &str, f: impl FnOnce(&mut StemJobView)) {
        {
            let mut s = self.stems.lock();
            if let Some(j) = s.jobs.iter_mut().find(|j| j.song_id == song_id) {
                f(j);
            }
        }
        self.emit_stems();
    }

    /// Separate the stems of the song on `deck` (or load them if they're cached).
    pub fn stems_separate(self: &Arc<Self>, deck: usize) -> anyhow::Result<()> {
        let (song, load_id) = {
            let p = self.player.lock();
            (p.deck_song[deck].clone().ok_or_else(|| anyhow::anyhow!("load a track first"))?, p.deck_load[deck])
        };
        let want = crate::audio::stems::pick();
        if let Some(st) = crate::audio::stems::Stems::open(&song.id) {
            let model = st.model;
            self.engine.lock().attach_stems(deck, load_id, st);
            // Made by the fast model while the full one is in use now: redo it (the fast stems
            // play meanwhile). Otherwise that's it.
            if want.is_none_or(|w| model >= w) {
                return Ok(());
            }
        }
        if want.is_none() {
            anyhow::bail!("download the stem model first");
        }
        let track = self.engine.lock().decks[deck].track.clone().ok_or_else(|| anyhow::anyhow!("load a track first"))?;
        self.queue_stems(song, track, true);
        Ok(())
    }

    /// Queue a separation (`urgent`: ahead of anything queued automatically).
    pub fn queue_stems(self: &Arc<Self>, song: Song, track: Arc<TrackBuffer>, urgent: bool) {
        // Nothing to do if it's been separated by the model in use now (or a better one); a
        // fast separation is redone when the full model is in use.
        let Some(want) = crate::audio::stems::pick() else { return };
        if crate::audio::stems::cached_model(&song.id).is_some_and(|m| m >= want) {
            return;
        }
        {
            let mut s = self.stems.lock();
            if urgent {
                s.declined.remove(&song.id);
            } else if s.declined.contains(&song.id) {
                return;
            }
            if s.queue.iter().any(|(q, _, _)| q.id == song.id) || s.cancel.iter().any(|(id, _)| *id == song.id) {
                return; // already on it
            }
            s.jobs.retain(|j| j.song_id != song.id);
            s.asked.retain(|id| *id != song.id);
            if urgent {
                s.asked.push(song.id.clone());
            }
            s.jobs.push(StemJobView { song_id: song.id.clone(), title: song.title.clone(), state: "queued".into(), progress: 0.0, eta: None, error: None });
            if s.jobs.len() > 12 {
                s.jobs.remove(0);
            }
            if urgent {
                s.queue.push_front((song, track, true));
            } else {
                s.queue.push_back((song, track, false));
            }
            s.release = false;
        }
        self.emit_stems();
        self.spawn_stem_workers();
    }

    /// Start another worker if songs are waiting and every running worker is busy
    /// (up to the number of separations allowed side by side).
    fn spawn_stem_workers(self: &Arc<Self>) {
        let manual = self.stems_parallel();
        let mb = stem_worker_mb();
        let spawn = {
            let mut s = self.stems.lock();
            let busy = s.cancel.len().min(s.running);
            let idle = s.running - busy;
            let urgent_waiting = s.queue.iter().any(|j| j.2);
            let limit = stem_worker_limit(s.running, s.loaded, urgent_waiting, manual, mb);
            if s.queue.len() > idle && s.running < limit {
                s.running += 1;
                true
            } else {
                false
            }
        };
        if spawn {
            let me = self.clone();
            let _ = std::thread::Builder::new().name("stems".into()).spawn(move || me.stem_worker());
        }
    }

    /// Drop separations for songs that are no longer on a deck (queued ones are removed,
    /// running ones cancelled) so the next one can get going.
    fn prune_stem_jobs(&self) {
        let on_decks: Vec<String> = self.player.lock().deck_song.iter().flatten().map(|s| s.id.clone()).collect();
        let mut s = self.stems.lock();
        let before = s.queue.len();
        s.queue.retain(|(q, _, _)| on_decks.contains(&q.id));
        let mut changed = s.queue.len() != before;
        for (id, c) in &s.cancel {
            if !on_decks.contains(id) && !c.load(Ordering::Relaxed) {
                c.store(true, Ordering::Relaxed);
                changed = true;
            }
        }
        let keep: Vec<String> = s.queue.iter().map(|(q, _, _)| q.id.clone()).chain(s.cancel.iter().map(|(id, _)| id.clone())).collect();
        s.jobs.retain(|j| j.state == "done" || j.state == "error" || (keep.contains(&j.song_id) && on_decks.contains(&j.song_id)));
        drop(s);
        if changed {
            self.emit_stems();
        }
    }

    pub fn stems_cancel(&self, song_id: &str) {
        let mut s = self.stems.lock();
        s.declined.insert(song_id.to_string());
        s.queue.retain(|(q, _, _)| q.id != song_id);
        for (id, c) in &s.cancel {
            if id == song_id {
                c.store(true, Ordering::Relaxed);
            }
        }
        s.jobs.retain(|j| j.song_id != song_id);
        // Nothing else waiting: give the model's memory back as soon as the worker stops.
        if s.queue.is_empty() && s.cancel.iter().all(|(_, c)| c.load(Ordering::Relaxed)) {
            s.release = true;
        }
        drop(s);
        self.emit_stems();
    }

    /// Stop separating: queued songs are dropped, running ones cancelled (`only_auto`: just
    /// the ones Auto started, not ones you asked for), and the model is unloaded once nothing
    /// is left. Not remembered as declined: asking again, or Auto later, works as before.
    pub fn stems_stop_all(&self, only_auto: bool) {
        let mut s = self.stems.lock();
        let asked = s.asked.clone();
        let mine = |id: &String| only_auto && asked.contains(id);
        s.queue.retain(|(q, _, urgent)| only_auto && (*urgent || asked.contains(&q.id)));
        let mut stopped: Vec<String> = vec![];
        for (id, c) in &s.cancel {
            if !mine(id) {
                c.store(true, Ordering::Relaxed);
                stopped.push(id.clone());
            }
        }
        let keep: Vec<String> = s.queue.iter().map(|(q, _, _)| q.id.clone()).chain(s.cancel.iter().map(|(id, _)| id.clone())).filter(|id| !stopped.contains(id)).collect();
        s.jobs.retain(|j| j.state == "done" || keep.contains(&j.song_id));
        if keep.is_empty() {
            s.release = true;
        }
        drop(s);
        self.emit_stems();
    }

    fn stem_worker(self: Arc<Self>) {
        // The model stays loaded while there's work, and for a couple of minutes after
        // (loading it takes ~15 s); then it's dropped to give the memory back.
        let mut sep: Option<crate::audio::stems::Separator> = None;
        // Threads the loaded model runs with (fixed when it's loaded).
        let mut sep_threads = 0usize;
        let mut idle_since = Instant::now();
        loop {
            let next = {
                let mut s = self.stems.lock();
                match s.queue.pop_front() {
                    Some(j) => {
                        let c = Arc::new(AtomicBool::new(false));
                        s.cancel.push((j.0.id.clone(), c.clone()));
                        Some((j, c))
                    }
                    None => {
                        // A second worker gives its memory back quickly; the last one lingers,
                        // unless separation was stopped.
                        let linger = if s.release { 0 } else if s.running > 1 { 10 } else { 120 };
                        if idle_since.elapsed() >= Duration::from_secs(linger) {
                            s.running -= 1;
                            if sep.is_some() {
                                s.loaded -= 1;
                            }
                            drop(s);
                            if sep.take().is_some() {
                                crate::audio::stems::trim_memory();
                            }
                            return;
                        }
                        None
                    }
                }
            };
            let Some(((song, track, urgent), cancel)) = next else {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            };
            self.spawn_stem_workers();
            let id = song.id.clone();
            // The model needs the whole track.
            while !track.is_done() && !cancel.load(Ordering::Relaxed) && !track.cancelled.load(Ordering::Relaxed) {
                self.stem_job(&id, |j| j.state = "waiting".into());
                std::thread::sleep(Duration::from_millis(500));
            }
            // The model to use, decided now (the setting, or what's downloaded, may have changed
            // since the song was queued).
            let Some(model) = crate::audio::stems::pick() else {
                self.stems.lock().cancel.retain(|(i, _)| *i != id);
                self.stem_job(&id, |j| {
                    j.state = "error".into();
                    j.error = Some("download the stem model first".into());
                });
                continue;
            };
            if cancel.load(Ordering::Relaxed) || crate::audio::stems::cached_model(&id).is_some_and(|m| m >= model) {
                idle_since = Instant::now();
                self.stems.lock().cancel.retain(|(i, _)| *i != id);
                continue;
            }
            if !track.is_done() {
                self.stems.lock().cancel.retain(|(i, _)| *i != id);
                self.stem_job(&id, |j| {
                    j.state = "error".into();
                    j.error = Some("the track was unloaded before it finished loading".into());
                });
                continue;
            }
            // A model loaded heavy for a song you asked for isn't kept for background work: that
            // would run automatic separations flat out. Reload it light.
            let manual = self.stems_parallel();
            if manual == 0 && sep.is_some() && !urgent && sep_threads > crate::audio::stems::background_threads() {
                sep = None;
                self.stems.lock().loaded -= 1;
            }
            // The GPU setting changed since the model was loaded: load it again where it now belongs
            // (the fast model always runs on the CPU).
            if sep.as_ref().is_some_and(|s| s.model == crate::audio::stems::Model::Full && matches!(s.backend, crate::gpu::Backend::Gpu(_)) != crate::gpu::enabled()) {
                sep = None;
                self.stems.lock().loaded -= 1;
            }
            // The other model is wanted now: give this one's memory back before loading that.
            if sep.as_ref().is_some_and(|s| s.model != model) {
                sep = None;
                self.stems.lock().loaded -= 1;
                crate::audio::stems::trim_memory();
            }
            if sep.is_none() {
                self.stem_job(&id, |j| j.state = "loading".into());
                // Background (Auto) work stays light; ones you ask for share the CPU minus two cores
                // between the workers running (all low priority, so playback and the UI come first).
                let threads = if manual > 0 {
                    // Your setting: that many side by side, sharing the CPU minus two cores.
                    crate::audio::stems::urgent_threads(manual)
                } else if urgent {
                    // Sized for as many workers as may run side by side, so a second one starting
                    // later doesn't oversubscribe the CPU.
                    let mb = model.worker_mb();
                    let workers = {
                        let s = self.stems.lock();
                        stem_worker_limit(s.running, s.loaded, true, 0, mb)
                    };
                    crate::audio::stems::urgent_threads(workers)
                } else {
                    crate::audio::stems::background_threads()
                };
                match crate::audio::stems::Separator::load(model, threads) {
                    Ok(s) => {
                        sep = Some(s);
                        sep_threads = threads;
                        self.stems.lock().loaded += 1;
                    }
                    Err(e) => {
                        self.stems.lock().cancel.retain(|(i, _)| *i != id);
                        let msg = format!("{e:#}");
                        self.stem_job(&id, |j| {
                            j.state = "error".into();
                            j.error = Some(msg.clone());
                        });
                        continue;
                    }
                }
            }
            // Work where it matters, asked afresh before every chunk: the playhead if it's playing,
            // where the Auto DJ will bring it in if it's the next track, else where it's cued. So
            // a mix-in point chosen after the separation began, or a seek, moves the work there.
            // For a track Auto DJ will bring in, the mix-in point comes from the finished analysis
            // (beat-in, drop), which is usually still running when the download completes: wait for
            // it (a little while at most) rather than starting on the provisional intro point.
            let waiting_since = Instant::now();
            let target = || -> Option<(usize, bool)> {
                let p = self.player.lock();
                let e = self.engine.lock();
                let on: Vec<usize> = (0..2).filter(|&d| p.deck_song[d].as_ref().is_some_and(|s| s.id == id)).collect();
                let patient = waiting_since.elapsed() < Duration::from_secs(25);
                // (The same song on both decks: the one that's playing counts.)
                let (secs, moving) = match on.iter().find(|&&d| e.decks[d].playing).or(on.first()) {
                    // Looping: the playhead never gets past the loop end, so don't aim ahead of
                    // it (that worked on from the loop end while the loop itself stayed
                    // unseparated). Do the loop first, then carry on from there.
                    Some(&d) if e.decks[d].loop_.is_some() => (e.decks[d].loop_start_secs().unwrap_or(0.0), false),
                    Some(&d) if e.decks[d].playing => (e.decks[d].pos_secs(), true),
                    Some(&d) if p.auto && d != p.active && p.mix_secs() >= 0.5 => {
                        let dk = &e.decks[d];
                        let settled = dk.analysis.as_ref().is_some_and(|a| !a.partial);
                        match p.plan.as_ref().filter(|(lid, _)| *lid == dk.load_id) {
                            Some((_, m)) if settled => (m.start_secs, false),
                            _ if patient => return None,
                            Some((_, m)) => (m.start_secs, false),
                            None => (dk.pos_secs(), false),
                        }
                    }
                    Some(&d) => (e.decks[d].pos_secs(), false),
                    None => (0.0, false),
                };
                // (A second early, so the stems are there when a mix starts just before the point.)
                Some((((secs - 1.0).max(0.0) * crate::audio::stems::RATE as f64) as usize, moving))
            };
            let mut last = Instant::now() - Duration::from_secs(1);
            let me = self.clone();
            let id2 = id.clone();
            let r = crate::audio::stems::separate(
                sep.as_mut().unwrap(),
                &id,
                &track,
                target,
                &cancel,
                // Decks with this song get the stems straight away and use them as they fill in.
                move |st| {
                    let p = me.player.lock();
                    let mut e = me.engine.lock();
                    for d in 0..2 {
                        if p.deck_song[d].as_ref().is_some_and(|s| s.id == id2) {
                            e.attach_stems(d, p.deck_load[d], st.clone());
                        }
                    }
                },
                |frac, eta| {
                    if last.elapsed() >= Duration::from_millis(400) || frac >= 1.0 {
                        last = Instant::now();
                        self.stem_job(&id, |j| {
                            j.state = "separating".into();
                            j.progress = frac;
                            j.eta = eta;
                        });
                    }
                },
            );
            idle_since = Instant::now();
            self.stems.lock().cancel.retain(|(i, _)| *i != id);
            match r {
                Ok(()) => {
                    self.stem_job(&id, |j| {
                        j.state = "done".into();
                        j.progress = 1.0;
                        j.eta = None;
                    });
                }
                Err(_) if cancel.load(Ordering::Relaxed) => {
                    // Cancelled: a deck may hold the half-made stems; drop them, back to what's
                    // cached (the fast stems, when it was redoing those with the full model).
                    let p = self.player.lock();
                    let mut e = self.engine.lock();
                    for d in 0..2 {
                        if p.deck_song[d].as_ref().is_some_and(|s| s.id == id) && e.decks[d].stems.as_ref().is_some_and(|s| !s.finished()) {
                            e.decks[d].stems = crate::audio::stems::Stems::open(&id);
                        }
                    }
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    self.stem_job(&id, |j| {
                        j.state = "error".into();
                        j.error = Some(msg.clone());
                    });
                    self.toast(format!("Couldn't separate \"{}\": {msg}", song.title));
                }
            }
        }
    }

    /// Set (or clear) the user's edits to the next Auto DJ transition.
    /// The user's settings for the next Auto DJ transition, if any.
    pub fn mix_override(&self) -> Option<MixOverride> {
        self.player.lock().mix_override.clone()
    }

    pub fn set_mix_override(&self, o: Option<MixOverride>) {
        {
            let mut p = self.player.lock();
            p.mix_override = o;
            p.plan = None; // re-plan with it on the next tick
            p.ramped = None;
        }
        self.emit_player();
    }

    /// The deck you're hearing and its song: the only deck playing, else the master deck.
    pub fn now_playing(&self) -> (usize, Option<Song>) {
        let p = self.player.lock();
        let e = self.engine.lock();
        let on = |d: usize| e.decks[d].playing && e.decks[d].track.is_some();
        let deck = match (on(0), on(1)) {
            (true, false) => 0,
            (false, true) => 1,
            _ => p.active,
        };
        (deck, p.deck_song[deck].clone().or_else(|| p.index.and_then(|i| p.queue.get(i).cloned()).filter(|_| deck == p.active)))
    }

    pub fn set_mix_play(&self, play: &str) {
        let play = match play { "full" | "short" | "medium" => play, _ => "varied" };
        self.player.lock().settings.mix_play = play.to_string();
        self.save_settings();
        self.emit_player();
    }

    pub fn set_mix_live(&self, on: bool) {
        {
            let mut p = self.player.lock();
            p.settings.mix_live = on;
            // A live track may already be lined up as the next one: plan again.
            p.preload = None;
            p.plan = None;
        }
        self.save_settings();
        self.emit_player();
    }

    /// Mix on hot cue `n` (1-8), or 0 for off.
    pub fn set_mix_cue(&self, n: u8) {
        self.player.lock().settings.mix_cue = n.min(HOTCUES as u8);
        self.save_settings();
        self.emit_player();
    }

    pub fn set_mix_stems(&self, on: bool) {
        self.player.lock().settings.mix_stems = on;
        self.save_settings();
        self.emit_player();
    }

    pub fn set_restore_tempo(&self, on: bool) {
        self.player.lock().settings.restore_tempo = on;
        self.engine.lock().restore_tempo = on;
        self.save_settings();
        self.emit_player();
    }

    pub fn set_normalize(&self, mode: &str) {
        self.player.lock().settings.normalize = mode.to_string();
        self.save_settings();
        let songs = self.player.lock().deck_song.clone();
        for (d, s) in songs.iter().enumerate() {
            let g = s.as_ref().and_then(|s| self.norm_gain(s, mode)).unwrap_or(1.0);
            let mut e = self.engine.lock();
            let lid = e.decks[d].load_id;
            e.set_norm(d, lid, g, false);
        }
        self.emit_player();
    }

    // ---------- recording ----------

    pub fn record_start(&self) -> anyhow::Result<String> {
        let mut rec = self.recording.lock();
        if let Some(r) = rec.as_ref() {
            return Ok(r.path.display().to_string());
        }
        let rate = self.engine.lock().out_rate;
        let (r, prod) = crate::audio::recorder::start(rate)?;
        {
            let mut e = self.engine.lock();
            e.rec_frames = 0;
            e.rec_dropped = 0;
            e.recorder = Some(prod);
        }
        let path = r.path.display().to_string();
        *rec = Some(r);
        Ok(path)
    }

    pub fn record_stop(&self) -> anyhow::Result<(String, f64)> {
        let Some(r) = self.recording.lock().take() else { anyhow::bail!("not recording") };
        let rate = {
            let mut e = self.engine.lock();
            e.recorder = None;
            e.out_rate
        };
        let (path, frames) = r.finish()?;
        Ok((path.display().to_string(), frames as f64 / rate as f64))
    }

    pub fn toggle_recording(&self) {
        let recording = self.recording.lock().is_some();
        let msg = if recording {
            self.record_stop().map(|(p, s)| format!("Saved {:.0}s mix → {p}", s))
        } else {
            self.record_start().map(|p| format!("Recording to {p}"))
        };
        self.toast(msg.unwrap_or_else(|e| e.to_string()));
    }

    // ---------- sampler ----------

    /// A controller's sampler pad `i` (0..8): plays that pad of the bank on screen.
    pub fn sampler_pad(&self, i: usize) {
        let bank = self.pad_bank.load(Ordering::Relaxed);
        self.engine.lock().pad_press(bank * crate::audio::sampler::BANK_PADS + i);
    }

    pub fn sampler_release(&self, i: usize) {
        let bank = self.pad_bank.load(Ordering::Relaxed);
        self.engine.lock().pad_release(bank * crate::audio::sampler::BANK_PADS + i);
    }

    /// Save the pads (samples as WAV files, settings in pads.json), off the caller's thread.
    pub fn save_pads(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || {
            let _one = me.pads_saving.lock();
            if let Err(e) = me.save_pads_now() {
                eprintln!("saving sampler pads failed: {e:#}");
            }
        });
    }

    fn save_pads_now(&self) -> anyhow::Result<()> {
        use crate::audio::sampler::Sample;
        let pads: Vec<(usize, Arc<Sample>, PadFile)> = {
            let e = self.engine.lock();
            e.pads
                .iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    let s = p.sample.clone()?;
                    Some((i, s, PadFile { pad: i, sid: p.sid, name: p.name.clone(), looped: p.looped, beats: p.beats, origin: p.origin, bpm: p.bpm, mode: p.mode, start: p.start, end: p.end, gain: p.gain }))
                })
                .collect()
        };
        let dir = config::pads_dir();
        std::fs::create_dir_all(&dir)?;
        let file = |sid: u64| dir.join(format!("{sid:016x}.wav"));
        for (_, s, meta) in &pads {
            let f = file(meta.sid);
            if f.exists() {
                continue;
            }
            let tmp = f.with_extension("tmp");
            let spec = hound::WavSpec { channels: 2, sample_rate: s.rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
            let mut w = hound::WavWriter::create(&tmp, spec)?;
            for v in &s.data {
                w.write_sample(*v)?;
            }
            w.finalize()?;
            std::fs::rename(tmp, f)?;
        }
        let metas: Vec<&PadFile> = pads.iter().map(|(_, _, m)| m).collect();
        config::save(&dir.join("pads.json"), &metas)?;
        // Samples no pad uses any more.
        let keep: std::collections::HashSet<std::path::PathBuf> = pads.iter().map(|(_, _, m)| file(m.sid)).collect();
        for e in std::fs::read_dir(&dir)?.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "wav") && !keep.contains(&p) {
                let _ = std::fs::remove_file(p);
            }
        }
        Ok(())
    }

    /// Load the saved pads; the first time, the built-in sounds.
    pub fn load_pads(self: &Arc<Self>) {
        use crate::audio::sampler::{Pad, Sample};
        let dir = config::pads_dir();
        let Some(metas) = config::load::<Vec<PadFile>>(&dir.join("pads.json")) else {
            self.engine.lock().load_builtin_pads();
            self.save_pads();
            return;
        };
        for m in metas {
            let read = || -> anyhow::Result<Sample> {
                let mut r = hound::WavReader::open(dir.join(format!("{:016x}.wav", m.sid)))?;
                let spec = r.spec();
                let data: Vec<f32> = match spec.sample_format {
                    hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>()?,
                    hound::SampleFormat::Int => {
                        let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
                        r.samples::<i32>().map(|v| v.map(|v| v as f32 * scale)).collect::<Result<_, _>>()?
                    }
                };
                let data = if spec.channels == 1 { data.iter().flat_map(|v| [*v, *v]).collect() } else { data };
                Ok(Sample { data, rate: spec.sample_rate })
            };
            match read() {
                Ok(sample) if m.pad < crate::audio::sampler::PADS => {
                    let pad = Pad {
                        sample: Some(Arc::new(sample)),
                        name: m.name,
                        looped: m.looped,
                        beats: m.beats,
                        origin: m.origin,
                        bpm: m.bpm,
                        mode: m.mode,
                        start: m.start,
                        end: m.end,
                        gain: m.gain,
                        sid: m.sid,
                        ..Pad::default()
                    };
                    let old = self.engine.lock().pad_restore(m.pad, pad);
                    drop(old);
                }
                Ok(_) => {}
                Err(e) => eprintln!("sampler pad {} couldn't be loaded: {e:#}", m.pad + 1),
            }
        }
    }

    /// Decode an audio file (its first minute) onto a pad as a one-shot.
    pub fn pad_load_file(self: &Arc<Self>, pad: usize, path: std::path::PathBuf) {
        let me = self.clone();
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<String> {
                let ext = path.extension().and_then(|e| e.to_str()).map(str::to_string);
                let source: Box<dyn MediaSource> = Box::new(std::fs::File::open(&path)?);
                let sample = decode_sample(source, ext.as_deref(), 60.0)?;
                let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Sample".into());
                let old = me.engine.lock().pad_set(pad, Arc::new(sample), name.clone(), false, 0.0, None);
                drop(old);
                me.save_pads();
                Ok(name)
            })();
            match result {
                Ok(name) => me.toast(format!("Pad {}: {name}", pad % crate::audio::sampler::BANK_PADS + 1)),
                Err(e) => me.toast(format!("Couldn't load that file onto the pad: {e}")),
            }
        });
    }

    /// Capture the deck's active loop (or the last `beats` beats) onto a pad as a beat-locked loop.
    pub fn capture_loop(&self, deck: usize, pad: usize, beats: f64) -> anyhow::Result<String> {
        let (track, start, end, bpm, src_rate, origin, level) = {
            let e = self.engine.lock();
            let d = &e.decks[deck];
            let track = d.track.clone().ok_or_else(|| anyhow::anyhow!("deck is empty"))?;
            let bpm = d.bpm().ok_or_else(|| anyhow::anyhow!("this deck has no beat grid yet"))?;
            let sr = track.sample_rate as f64;
            let period = 60.0 / bpm * sr;
            let off = d.analysis.as_ref().map_or(0.0, |a| a.beat_offset) * sr;
            let (s, en) = match d.loop_ {
                Some((s, en)) => (s, en),
                None => {
                    // The last whole `beats` ending on a bar line (or a beat, for short loops),
                    // so the loop starts on a downbeat.
                    let now = ((d.pos - off) / period).floor();
                    let unit = if beats >= 4.0 { 4.0 } else { 1.0 };
                    let end_beat = (now / unit).floor() * unit;
                    let start = (off + (end_beat - beats) * period).max(0.0);
                    (start, start + beats * period)
                }
            };
            // Its place in the bar, so it plays downbeat on downbeat.
            let origin = ((s - off) / period).rem_euclid(4.0);
            // At the level the deck plays it (after loudness levelling), not the raw file's.
            let rate = track.sample_rate;
            (track, s, en, bpm, rate, origin, d.norm)
        };
        let (s, en) = (start.round() as usize, (end.round() as usize).min(track.decoded_frames()));
        if en <= s + 64 {
            anyhow::bail!("nothing to capture there yet");
        }
        let mut data = Vec::with_capacity((en - s) * 2);
        for i in s..en {
            let (l, r) = track.frame(i);
            data.push(l * level);
            data.push(r * level);
        }
        let len_beats = ((en - s) as f64 / src_rate as f64) * bpm / 60.0;
        let len_beats = (len_beats * 4.0).round() / 4.0; // tidy float noise
        let name = format!("Loop {} · {} beats", ["A", "B"][deck], len_beats);
        let sample = Arc::new(crate::audio::sampler::Sample { data, rate: src_rate });
        let old = self.engine.lock().pad_set_at(pad, sample, name.clone(), true, len_beats, Some(bpm), origin);
        drop(old);
        Ok(name)
    }

    /// Decode a song (first 60 s) onto a pad as a one-shot.
    pub fn pad_load_song(self: &Arc<Self>, pad: usize, song: Song) {
        let me = self.clone();
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<()> {
                let cancel = Arc::new(AtomicBool::new(false));
                let (source, ext) = me.open_song(&song, &cancel)?;
                let sample = Arc::new(decode_sample(source, ext.as_deref(), 60.0_f64.min(song.duration.unwrap_or(60.0)))?);
                let old = me.engine.lock().pad_set(pad, sample, song.title.clone(), false, 0.0, None);
                drop(old);
                me.save_pads();
                Ok(())
            })();
            if let Err(e) = result {
                me.toast(format!("Couldn't load pad: {e}"));
            }
        });
    }

    /// Pause everything (no-op if nothing is playing). Resume restores the same decks.
    pub fn pause_all(self: &Arc<Self>) {
        if self.engine.lock().decks.iter().any(|d| d.playing) {
            self.toggle_play();
        }
    }

    /// Temporarily drop the volume while another app plays.
    pub fn set_duck(&self, on: bool) {
        self.ducked.store(on, Ordering::Relaxed);
        let v = self.player.lock().settings.volume;
        self.engine.lock().master = if on { v * 0.25 } else { v };
    }

    pub fn active_pos(&self) -> f64 {
        let a = self.player.lock().active;
        self.engine.lock().decks[a].pos_secs()
    }

    /// Keep the OS media controls (MPRIS/SMTC) and the window title in step.
    fn media_update(&self) {
        let (song, active) = {
            let p = self.player.lock();
            (p.deck_song[p.active].clone(), p.active)
        };
        let (playing, pos, len) = {
            let e = self.engine.lock();
            (e.decks.iter().any(|d| d.playing), e.decks[active].pos_secs(), e.decks[active].length_secs())
        };
        let id = song.as_ref().map(|s| s.id.clone());
        let mut last = self.media_last.lock();
        let changed = last.0 != id;
        let state_changed = last.1 != playing;
        let periodic = playing && last.2.elapsed() > Duration::from_secs(3);
        // A seek/hot cue/loop moves the playhead: tell the desktop straight away.
        let expected = last.3 + if playing { last.2.elapsed().as_secs_f64() } else { 0.0 };
        let jumped = (pos - expected).abs() > 1.5;
        if !changed && !state_changed && !periodic && !jumped {
            return;
        }
        *last = (id, playing, Instant::now(), pos);
        drop(last);
        let tx = self.media.lock().clone();
        if changed {
            let title = match &song {
                Some(s) => format!("{} — {} · Blackbird", s.title, s.artist.clone().unwrap_or_default()),
                None => "Blackbird".into(),
            };
            let _ = self.app.emit("window-title", &title);
            if let (Some(tx), Some(s)) = (&tx, &song) {
                let cover_id = s.extra.get("coverArt").and_then(|v| v.as_str()).map(str::to_string);
                let cover = cover_id.and_then(|c| {
                    if c.starts_with("la-") {
                        ["jpg", "png", "webp"].iter().map(|x| config::data_dir().join("covers").join(format!("{c}.{x}"))).find(|p| p.exists()).map(|p| format!("file://{}", p.display()))
                    } else {
                        self.api.read().as_ref().map(|a| a.url("getCoverArt", &[("id".into(), c), ("size".into(), "512".into())]))
                    }
                });
                let _ = tx.send(crate::media::Msg::Meta {
                    title: s.title.clone(),
                    artist: s.artist.clone().unwrap_or_default(),
                    album: s.album.clone().unwrap_or_default(),
                    cover,
                    duration: s.duration.or(Some(len)).filter(|d| *d > 0.0),
                });
            }
        }
        if let Some(tx) = tx {
            let _ = tx.send(if song.is_some() { crate::media::Msg::State { playing, pos } } else { crate::media::Msg::Stopped });
        }
        #[cfg(target_os = "linux")]
        if state_changed {
            if let Some(bus) = self.bus.lock().as_ref() {
                let _ = bus.send(crate::mediabus::BusCmd::Playing(playing));
            }
        }
    }

    pub fn seek(&self, secs: f64) {
        let p = self.player.lock();
        self.engine.lock().seek(p.active, secs);
    }

    /// Queue content changed: drop any preload/handoff that no longer matches the next song.
    fn revalidate_next(&self, p: &mut Player) {
        let next_id = p.next_index(true).map(|i| p.queue[i].id.clone());
        if p.preload.as_ref().is_some_and(|pre| Some(&pre.song_id) != next_id.as_ref()) {
            p.preload = None;
        }
        if let Some(adv) = &p.advancing {
            if Some(&adv.song_id) != next_id.as_ref() {
                let mut e = self.engine.lock();
                let started = matches!(
                    &e.transition,
                    Some(t) if matches!(t.kind, crate::audio::engine::TransitionKind::Fade { started: true, .. })
                );
                if !started {
                    e.cancel_transition();
                    p.advancing = None;
                }
            }
        }
        // Keep the index pointing at what's actually playing.
        let active = p.active;
        if let Some(cur) = &p.deck_song[active] {
            if p.index.and_then(|i| p.queue.get(i)).map(|s| &s.id) != Some(&cur.id) {
                p.index = p.queue.iter().position(|s| s.id == cur.id).or(p.index.filter(|&i| i < p.queue.len()));
            }
        }
    }

    pub fn queue_add(self: &Arc<Self>, songs: Vec<Song>, next: bool) {
        let mut p = self.player.lock();
        if let Some(orig) = &mut p.unshuffled {
            orig.extend(songs.iter().cloned());
        }
        let at = match (next, p.index) {
            (true, Some(i)) => (i + 1).min(p.queue.len()),
            _ => p.queue.len(),
        };
        p.queue.splice(at..at, songs);
        self.revalidate_next(&mut p);
        drop(p);
        self.emit_player();
    }

    pub fn queue_remove(self: &Arc<Self>, index: usize) {
        let mut p = self.player.lock();
        if index >= p.queue.len() || Some(index) == p.index {
            return;
        }
        p.queue.remove(index);
        if let Some(i) = p.index {
            if index < i {
                p.index = Some(i - 1);
            }
        }
        self.revalidate_next(&mut p);
        drop(p);
        self.emit_player();
    }

    pub fn queue_move(self: &Arc<Self>, from: usize, to: usize) {
        let mut p = self.player.lock();
        let n = p.queue.len();
        if from >= n || to >= n || from == to {
            return;
        }
        let s = p.queue.remove(from);
        p.queue.insert(to, s);
        if let Some(i) = p.index {
            p.index = Some(if i == from {
                to
            } else if from < i && to >= i {
                i - 1
            } else if from > i && to <= i {
                i + 1
            } else {
                i
            });
        }
        self.revalidate_next(&mut p);
        drop(p);
        self.emit_player();
    }

    /// Insert songs at a queue position.
    pub fn queue_insert(self: &Arc<Self>, songs: Vec<Song>, at: usize) {
        let mut p = self.player.lock();
        if let Some(orig) = &mut p.unshuffled {
            orig.extend(songs.iter().cloned());
        }
        let at = at.min(p.queue.len());
        let n = songs.len();
        p.queue.splice(at..at, songs);
        if let Some(i) = p.index {
            if at <= i {
                p.index = Some(i + n);
            }
        }
        self.revalidate_next(&mut p);
        drop(p);
        self.emit_player();
    }

    /// Remove several queue entries (never the one playing).
    pub fn queue_remove_many(self: &Arc<Self>, mut indices: Vec<usize>) {
        let mut p = self.player.lock();
        indices.sort_unstable();
        indices.dedup();
        for &k in indices.iter().rev() {
            if k >= p.queue.len() || Some(k) == p.index {
                continue;
            }
            p.queue.remove(k);
            if let Some(i) = p.index {
                if k < i {
                    p.index = Some(i - 1);
                }
            }
        }
        self.revalidate_next(&mut p);
        drop(p);
        self.emit_player();
    }

    /// Take every song by an artist out of the queue, played and upcoming (the song playing now
    /// stays). Matched by the artist's id, or by name where a song has none. Returns how many went.
    pub fn queue_remove_artist(self: &Arc<Self>, id: Option<String>, name: Option<String>) -> usize {
        let name = name.map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty());
        let by = |s: &Song| song_is_by(s, id.as_deref(), name.as_deref());
        let mut p = self.player.lock();
        let cur = p.index;
        let before = p.queue.len();
        let playing = cur.and_then(|i| p.queue.get(i)).map(|s| s.id.clone());
        let (kept, index) = queue_without(std::mem::take(&mut p.queue), cur, by);
        p.queue = kept;
        p.index = index;
        // Turning shuffle off later mustn't bring them back.
        if let Some(orig) = &mut p.unshuffled {
            orig.retain(|s| !by(s) || Some(&s.id) == playing.as_ref());
        }
        let removed = before - p.queue.len();
        if removed > 0 {
            self.revalidate_next(&mut p);
        }
        drop(p);
        if removed > 0 {
            self.emit_player();
        }
        removed
    }

    /// Move entries (in their current order) to `to`, the position they should
    /// start at in the queue as it is now; `None` = right after the current song.
    pub fn queue_move_many(self: &Arc<Self>, mut indices: Vec<usize>, to: Option<usize>) {
        let mut p = self.player.lock();
        let n = p.queue.len();
        indices.sort_unstable();
        indices.dedup();
        indices.retain(|&k| k < n);
        if indices.is_empty() {
            return;
        }
        let to = to.unwrap_or_else(|| p.index.map_or(0, |i| i + 1)).min(n);
        let order = reorder(n, &indices, to);
        let old = std::mem::take(&mut p.queue);
        let mut slots: Vec<Option<Song>> = old.into_iter().map(Some).collect();
        p.queue = order.iter().map(|&k| slots[k].take().unwrap()).collect();
        if let Some(ci) = p.index {
            p.index = order.iter().position(|&k| k == ci);
        }
        self.revalidate_next(&mut p);
        drop(p);
        self.emit_player();
    }

    /// Drop everything before the current song.
    pub fn queue_clear_played(self: &Arc<Self>) {
        let mut p = self.player.lock();
        if let Some(i) = p.index.filter(|&i| i < p.queue.len()) {
            p.queue.drain(..i);
            p.index = Some(0);
        }
        self.revalidate_next(&mut p);
        drop(p);
        self.emit_player();
    }

    /// Shuffle only what's still to come (the history and current song stay put).
    /// Known BPM / key for every queued song (taken without holding the player lock).
    fn queue_info(&self) -> std::collections::HashMap<String, TrackInfoView> {
        let queue = self.player.lock().queue.clone();
        self.track_info_songs(&queue)
    }

    /// Shuffle for mixing: when most songs are analysed, a smooth running order
    /// (tempo, key, artist variety) instead of a plain shuffle.
    fn flow_shuffle(from: Option<&Song>, mut songs: Vec<Song>, info: &std::collections::HashMap<String, TrackInfoView>) -> Vec<Song> {
        use rand::seq::SliceRandom;
        match crate::flow::order(from, songs.clone(), info) {
            Some(v) => v,
            None => {
                songs.shuffle(&mut rand::thread_rng());
                crate::flow::spread_versions(from, songs)
            }
        }
    }

    /// Order songs for smooth mixing (Random mix, genre mixes, shuffles). With too few analysed
    /// the order stays as given, except that versions of the same song are moved apart.
    pub fn flow_order(&self, songs: Vec<Song>) -> Vec<Song> {
        let info = self.track_info_songs(&songs);
        crate::flow::order(None, songs.clone(), &info).unwrap_or_else(|| crate::flow::spread_versions(None, songs))
    }

    /// Mix songs into what's coming up: spread evenly through the rest of the queue (each
    /// where it fits its neighbours best, when analysed) instead of added as a block.
    pub fn queue_scatter(self: &Arc<Self>, songs: Vec<Song>) -> usize {
        let mut ids: Vec<String> = songs.iter().map(|s| s.id.clone()).collect();
        ids.extend(self.player.lock().queue.iter().map(|s| s.id.clone()));
        let info = self.track_info_for(&ids);
        let mut p = self.player.lock();
        let before = p.queue.len();
        if let Some(orig) = &mut p.unshuffled {
            orig.extend(songs.iter().cloned());
        }
        let start = p.index.map_or(0, |i| i + 1).min(p.queue.len());
        let rest = p.queue.split_off(start);
        let rest = crate::flow::scatter(rest, songs, &info);
        p.queue.extend(rest);
        let added = p.queue.len() - before;
        if added > 0 && p.unorder() {
            self.replan_pending(&mut p);
        }
        self.revalidate_next(&mut p);
        drop(p);
        self.emit_player();
        added
    }

    /// Re-plan what's coming up as one smooth running order (tempo, key, artist variety),
    /// e.g. after mixing an album in. The next track stays put when it's already cued or
    /// mixing in on the other deck. Returns false (queue untouched) when too few of the
    /// upcoming songs are analysed to plan.
    pub fn queue_replan(self: &Arc<Self>) -> Replan {
        let r = self.queue_replan_with(crate::flow::MIN_KNOWN);
        if r.planned {
            return r;
        }
        // Too many new songs (an album or a few just added): analyse them, then plan.
        let todo: Vec<Song> = {
            let p = self.player.lock();
            let start = p.index.map_or(0, |i| i + 1).min(p.queue.len());
            let info = self.track_info.lock();
            p.queue[start..].iter().filter(|s| !info.contains_key(&s.id)).cloned().collect()
        };
        if todo.is_empty() {
            return r;
        }
        let n = todo.len();
        self.replan_pending.store(true, Ordering::Release);
        self.analyse_songs(todo);
        Replan { planned: false, analysing: n }
    }

    fn queue_replan_with(self: &Arc<Self>, min_known: f64) -> Replan {
        let none = Replan { planned: false, analysing: 0 };
        let info = self.queue_info();
        let mut p = self.player.lock();
        let mut start = p.index.map_or(0, |i| i + 1).min(p.queue.len());
        if let Some(next) = p.queue.get(start) {
            let cued = p.preload.as_ref().is_some_and(|pre| pre.song_id == next.id)
                || p.advancing.as_ref().is_some_and(|adv| adv.song_id == next.id);
            if cued {
                start += 1;
            }
        }
        let from = start.checked_sub(1).and_then(|i| p.queue.get(i).cloned());
        let rest = p.queue[start..].to_vec();
        let Some(rest) = crate::flow::order_with(from.as_ref(), rest, &info, min_known) else {
            return none;
        };
        p.queue.truncate(start);
        p.queue.extend(rest);
        if p.unorder() {
            self.replan_pending(&mut p);
        }
        self.revalidate_next(&mut p);
        drop(p);
        self.emit_player();
        Replan { planned: true, analysing: 0 }
    }

    pub fn queue_shuffle_upcoming(self: &Arc<Self>) {
        let info = self.queue_info();
        let mut p = self.player.lock();
        let start = p.index.map_or(0, |i| i + 1).min(p.queue.len());
        let rest = p.queue.split_off(start);
        let from = p.index.and_then(|i| p.queue.get(i).cloned());
        let rest = Self::flow_shuffle(from.as_ref(), rest, &info);
        p.queue.extend(rest);
        if p.unorder() {
            self.replan_pending(&mut p);
        }
        self.revalidate_next(&mut p);
        drop(p);
        self.emit_player();
    }

    pub fn queue_clear(self: &Arc<Self>) {
        let mut p = self.player.lock();
        let keep = p.index.and_then(|i| p.queue.get(i).cloned());
        p.queue = keep.into_iter().collect();
        p.index = if p.queue.is_empty() { None } else { Some(0) };
        p.unshuffled = None;
        p.shuffle = false;
        p.ordered = false;
        p.radio_hold = !p.queue.is_empty();
        p.radio_target = RADIO_START;
        self.revalidate_next(&mut p);
        drop(p);
        self.emit_player();
    }

    pub fn set_shuffle(self: &Arc<Self>, on: bool) {
        let info = if on { self.queue_info() } else { Default::default() };
        let mut p = self.player.lock();
        if on == p.shuffle {
            return;
        }
        let current = p.index.and_then(|i| p.queue.get(i).cloned());
        if on {
            p.unshuffled = Some(p.queue.clone());
            let mut rest: Vec<Song> = p.queue.clone();
            if let Some(i) = p.index.filter(|&i| i < rest.len()) {
                rest.remove(i);
            }
            let rest = Self::flow_shuffle(current.as_ref(), rest, &info);
            p.queue = current.iter().cloned().chain(rest).collect();
            p.index = current.map(|_| 0);
        } else if let Some(orig) = p.unshuffled.take() {
            p.index = current.and_then(|c| orig.iter().position(|s| s.id == c.id));
            p.queue = orig;
        }
        p.shuffle = on;
        self.revalidate_next(&mut p);
        drop(p);
        self.emit_player();
    }

    pub fn set_repeat(self: &Arc<Self>, mode: &str) {
        {
            let mut p = self.player.lock();
            p.repeat = Repeat::parse(mode);
            p.settings.repeat = mode.to_string();
            // Loop on: what you queued loops, not radio's picks after it. The ones still to come
            // go (ones already played stay where they are).
            if p.repeat != Repeat::Off {
                let start = p.index.map_or(0, |i| i + 1).min(p.queue.len());
                let before = p.queue.len();
                let mut k = 0;
                p.queue.retain(|s| {
                    k += 1;
                    k <= start || !is_radio_pick(s)
                });
                if p.queue.len() != before {
                    p.radio_seed = None;
                    if let Some(orig) = &mut p.unshuffled {
                        orig.retain(|s| !is_radio_pick(s));
                    }
                }
            }
            self.revalidate_next(&mut p);
        }
        self.save_settings();
        self.emit_player();
    }

    pub fn set_crossfade(self: &Arc<Self>, secs: f32, sync: bool) {
        {
            let mut p = self.player.lock();
            p.settings.crossfade = secs.clamp(0.0, 30.0);
            p.settings.sync_mix = sync;
            self.replan_pending(&mut p);
        }
        self.save_settings();
        self.emit_player();
    }

    pub fn set_eq(&self, eq: crate::config::EqSettings) {
        self.engine.lock().master_eq.set(eq.enabled, &eq.gains, eq.preamp, eq.auto_headroom);
        self.player.lock().settings.eq = eq;
        self.save_settings();
        self.emit_player();
    }

    /// The Mix button: a beat-matched transition into `to`. A big tempo difference gets key lock
    /// on both decks for the mix (off again when the Auto DJ reuses the deck), so the incoming
    /// track isn't pitched up or down while the tempos travel.
    pub fn mix_to(&self, to: usize, bars: f64, style: crate::audio::engine::MixStyle) -> Result<f64, &'static str> {
        let from = 1 - to;
        let (ratio, rate, locked) = {
            let e = self.engine.lock();
            let r = match (e.decks[from].live_bpm(), e.decks[to].bpm()) {
                (Some(ob), Some(ib)) => octave_ratio(ob, ib),
                _ => 1.0,
            };
            (r, e.out_rate, [e.decks[0].keylock, e.decks[1].keylock])
        };
        let big = ratio.ln().abs() > KEYLOCK_OVER.ln();
        let mut fresh: Vec<(usize, Box<signalsmith_stretch::Stretch>)> = Vec::new();
        if big {
            for d in 0..2 {
                if !locked[d] {
                    fresh.push((d, Box::new(signalsmith_stretch::Stretch::preset_default(2, rate))));
                }
            }
        }
        let mut p = self.player.lock();
        let mut e = self.engine.lock();
        for (d, st) in fresh {
            if !e.decks[d].keylock {
                let old = e.set_keylock(d, Some(st));
                drop(old);
                p.auto_keylock[d] = true;
            }
        }
        // Auto DJ already chose where the cued track comes in (past its intro, on the beat-in or a
        // drop): a mix forced early comes in there too, unless you've moved that deck yourself.
        let d = &e.decks[to];
        let planned = p
            .plan
            .as_ref()
            .filter(|(lid, _)| p.auto && *lid == d.load_id && !d.playing && d.cue <= 0.0 && d.pos_secs() < 0.5)
            .map(|(_, m)| m.start_secs)
            .filter(|s| *s > 0.0);
        e.mix_to_on(to, bars, style, None, planned)
    }

    /// Seconds until the Auto DJ's planned transition begins on the playing deck, if one is set up.
    pub fn mix_due_in(&self) -> Option<f64> {
        let (deck, out_at) = {
            let p = self.player.lock();
            match &p.plan {
                Some((_, plan)) if p.auto => (p.active, plan.out_at?),
                _ => return None,
            }
        };
        let e = self.engine.lock();
        let d = &e.decks[deck];
        d.playing.then(|| out_at - d.pos_secs())
    }

    /// Test runs (BLACKBIRD_DEBUG_DIR): what the player and engine think, once a second.
    fn debug_dump(&self) {
        let Some(dir) = std::env::var_os("BLACKBIRD_DEBUG_DIR") else { return };
        let (view, extra) = {
            let p = self.player.lock();
            let plan = p.plan.as_ref().map(|(id, m)| format!("{id}: {m:?}"));
            (p.view_with(false), serde_json::json!({
                "ramped": p.ramped, "advancing": p.advancing.as_ref().map(|a| a.load_id), "preload": p.preload.as_ref().map(|a| a.load_id),
                "takeover": p.takeover.is_some(), "plan": plan, "auto_keylock": p.auto_keylock, "queue_len": p.queue.len(),
                "player_emits": EMITS[0].load(Ordering::Relaxed), "queue_emits": EMITS[1].load(Ordering::Relaxed),
                "next": p.next_index(true).and_then(|i| p.queue.get(i)).map(|s| s.title.clone()),
            }))
        };
        // Which parts of each deck's stems are separated ('#' per 50th of the track) and where
        // the playhead is in that.
        let (snap, stems) = {
            let e = self.engine.lock();
            let stems: Vec<serde_json::Value> = e
                .decks
                .iter()
                .map(|d| match &d.stems {
                    None => serde_json::Value::Null,
                    Some(st) => {
                        let map: String = (0..50).map(|i| if st.ready_at(st.frames * (2 * i + 1) / 100) { '#' } else { '.' }).collect();
                        let at = (d.pos_secs().max(0.0) * crate::audio::stems::RATE as f64) as usize;
                        serde_json::json!({ "map": map, "at": at as f64 / st.frames.max(1) as f64, "here": st.ready_at(at) })
                    }
                })
                .collect();
            (e.snapshot(), stems)
        };
        let share = crate::share::status(self).url;
        let v = serde_json::json!({ "player": view, "engine": snap, "extra": extra, "share_url": share, "stems": stems });
        let path = std::path::Path::new(&dir).join("state.json");
        let _ = std::fs::write(path.with_extension("tmp"), v.to_string()).and_then(|_| std::fs::rename(path.with_extension("tmp"), &path));
    }

    /// The transition settings changed: an armed gapless handoff or a mix that hasn't begun
    /// is planned again with the new settings, and a tempo ramp towards it is undone.
    fn replan_pending(&self, p: &mut Player) {
        let mut e = self.engine.lock();
        if p.advancing.is_some() {
            let started = matches!(&e.transition, Some(t) if matches!(t.kind, crate::audio::engine::TransitionKind::Fade { started: true, .. }));
            if started {
                return;
            }
            e.cancel_transition();
            p.advancing = None;
        }
        p.plan = None;
        if p.ramped.take().is_some() && e.transition.is_none() {
            e.glide_tempo(p.active, 1.0, 4.0);
        }
    }

    pub fn set_dj_mode(self: &Arc<Self>, on: bool) {
        {
            let mut p = self.player.lock();
            p.settings.dj_mode = on;
            self.replan_pending(&mut p);
        }
        if !on {
            // Back to plain listening: the queue drives the decks again, and nothing more is
            // separated (the model's memory goes back straight away).
            self.set_auto(true);
            self.stems_stop_all(false);
        }
        self.save_settings();
        self.emit_player();
    }

    /// Hot cue pad: set (if empty), jump (if set), or clear.
    pub fn hotcue(&self, deck: usize, n: usize, action: &str) {
        if n >= HOTCUES {
            return;
        }
        let mut p = self.player.lock();
        let Some(id) = p.deck_song[deck].as_ref().map(|s| s.id.clone()) else { return };
        let mut cues = p.hotcues.get(&id).cloned().unwrap_or_else(|| vec![None; HOTCUES]);
        cues.resize(HOTCUES, None);
        let mut e = self.engine.lock();
        match (action, cues[n]) {
            ("clear", _) => cues[n] = None,
            (_, Some(t)) => e.jump(deck, t),
            (_, None) => {
                // Snap new cues to the beat grid when there is one.
                let d = &e.decks[deck];
                let mut t = d.pos_secs();
                if let (Some(a), Some(bpm)) = (&d.analysis, d.bpm()) {
                    let period = 60.0 / bpm;
                    let k = ((t - a.beat_offset) / period).round();
                    let snapped = a.beat_offset + k * period;
                    if (snapped - t).abs() < period * 0.25 {
                        t = snapped.max(0.0);
                    }
                }
                cues[n] = Some(t);
            }
        }
        drop(e);
        p.hotcues.insert(id, cues);
        let _ = config::save(&config::hotcues_path(), &p.hotcues);
        drop(p);
        self.emit_player();
    }

    /// Beat-grid edit: "shift" (value = ms), "downbeat" (bar 1 at the playhead),
    /// "bpm" (value = new bpm, keeping the beat at the playhead), "reset".
    pub fn edit_grid(&self, deck: usize, action: &str, value: f64) -> Option<(f64, f64)> {
        let p = self.player.lock();
        let song_id = p.deck_song[deck].as_ref().map(|s| s.id.clone());
        let mut e = self.engine.lock();
        let (bpm, off, pos) = e.grid(deck)?;
        let period = 60.0 / bpm;
        let bar = 4.0 * period;
        let (nbpm, noff) = match action {
            "shift" => (bpm, (off + value / 1000.0).rem_euclid(bar)),
            "downbeat" => (bpm, pos.rem_euclid(bar)),
            "bpm" => {
                // Keep the beat nearest the playhead where it is.
                let anchor = off + ((pos - off) / period).round() * period;
                let np = 60.0 / value;
                (value, anchor.rem_euclid(4.0 * np))
            }
            "reset" => {
                let a = e.decks[deck].analysis.clone()?;
                (a.detected_bpm.unwrap_or(bpm), a.detected_offset)
            }
            _ => return None,
        };
        let old = e.set_grid(deck, nbpm, noff);
        drop(e);
        drop(p);
        drop(old);
        if let Some(id) = song_id {
            let mut g = self.grids.lock();
            if action == "reset" {
                g.remove(&id);
                self.bpm_overrides.lock().remove(&id);
                let _ = config::save(&config::bpm_overrides_path(), &*self.bpm_overrides.lock());
            } else {
                g.insert(id, (nbpm, noff));
            }
            let _ = config::save(&config::grids_path(), &*g);
        }
        Some((nbpm, noff))
    }

    /// User BPM correction for whatever is on `deck`; remembered for that song.
    pub fn set_deck_bpm(&self, deck: usize, bpm: Option<f64>) {
        let p = self.player.lock();
        let song_id = p.deck_song[deck].as_ref().map(|s| s.id.clone());
        let mut e = self.engine.lock();
        let detected = e.decks[deck].analysis.as_ref().and_then(|a| a.detected_bpm);
        let Some(target) = bpm.or(detected) else { return };
        let old = e.set_bpm(deck, target);
        drop(e);
        drop(p);
        drop(old);
        if let Some(id) = song_id {
            if self.grids.lock().remove(&id).is_some() {
                let _ = config::save(&config::grids_path(), &*self.grids.lock());
            }
            let mut o = self.bpm_overrides.lock();
            if bpm.is_some() {
                o.insert(id, target);
            } else {
                o.remove(&id);
            }
            let _ = config::save(&config::bpm_overrides_path(), &*o);
        }
    }

    pub fn set_media_behaviour(&self, other_media: String, pause_others: bool, inhibit_idle: bool) {
        {
            let mut p = self.player.lock();
            p.settings.other_media = other_media;
            p.settings.pause_others = pause_others;
            p.settings.inhibit_idle = inhibit_idle;
        }
        self.save_settings();
        self.emit_player();
    }

    pub fn set_volume(&self, v: f32) {
        let v = v.clamp(0.0, 1.0);
        let ducked = self.ducked.load(Ordering::Relaxed);
        self.engine.lock().master = if ducked { v * 0.25 } else { v };
        self.player.lock().settings.volume = v;
        self.save_settings();
    }

    // ---------------- DJ ----------------

    pub fn deck_load(self: &Arc<Self>, deck: usize, song: Song) {
        let mut p = self.player.lock();
        self.leave_auto(&mut p);
        self.start_load(&mut p, deck, song, LoadKind::Manual, None);
        drop(p);
        self.emit_player();
    }

    fn leave_auto(&self, p: &mut Player) {
        if p.auto {
            p.auto = false;
            p.advancing = None;
            p.takeover = None;
            p.preload = None;
            self.engine.lock().cancel_transition();
        }
    }

    pub fn set_auto(self: &Arc<Self>, on: bool) {
        let mut p = self.player.lock();
        if on == p.auto {
            return;
        }
        if !on {
            p.genre_focus = None;
            p.era_focus = None;
            self.leave_auto(&mut p);
        } else {
            // Continue from whichever deck is audible.
            let e = self.engine.lock();
            let audible = |d: usize| e.decks[d].playing && e.decks[d].volume > 0.0;
            let x = e.crossfader;
            let active = match (audible(0), audible(1)) {
                (true, true) => if x > 0.0 { 1 } else { 0 },
                (false, true) => 1,
                (true, false) => 0,
                _ => p.active,
            };
            drop(e);
            p.active = active;
            if let Some(song) = p.deck_song[active].clone() {
                match p.queue.iter().position(|s| s.id == song.id) {
                    Some(i) => p.index = Some(i),
                    None => {
                        let at = p.index.map(|i| i + 1).unwrap_or(0).min(p.queue.len());
                        p.queue.insert(at, song);
                        p.index = Some(at);
                    }
                }
            }
            p.auto = true;
            p.preload = None;
        }
        drop(p);
        self.emit_player();
    }

    // ---------------- conductor ----------------

    pub fn spawn_conductor(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::Builder::new()
            .name("conductor".into())
            .spawn(move || {
                let mut last = Instant::now();
                let mut last_emit = Instant::now() - Duration::from_secs(1);
                let mut viz_buf = Box::new([0f32; crate::audio::engine::VIZ_N]);
                let mut spectrum: Option<(u32, crate::audio::spectrum::Spectrum)> = None;
                let mut saved = (0u64, String::new());
                let mut last_save = Instant::now();
                let mut last_debug = Instant::now();
                let mut last_sync = Instant::now();
                let mut last_rate_check = Instant::now();
                loop {
                    me.flush_settings(false);
                    if last_rate_check.elapsed() >= Duration::from_millis(250) {
                        last_rate_check = Instant::now();
                        me.update_out_rate();
                    }
                    // New BPM / key results go to the server once a minute at most.
                    if last_sync.elapsed() >= Duration::from_secs(60) {
                        last_sync = Instant::now();
                        if me.info_sync.dirty.load(Ordering::Relaxed) {
                            me.sync_track_info();
                        }
                    }
                    if last_debug.elapsed() >= Duration::from_secs(1) {
                        last_debug = Instant::now();
                        me.debug_dump();
                    }
                    if last_save.elapsed() >= Duration::from_secs(3) {
                        last_save = Instant::now();
                        me.save_resume(&mut saved);
                    }
                    std::thread::sleep(Duration::from_millis(33));
                    let now = Instant::now();
                    let dt = (now - last).as_secs_f64();
                    last = now;
                    let busy = me.tick(dt);
                    // Hidden window: a few updates a second keep it current without the UI
                    // working for nobody. Spectrum only goes out while a visualiser is on screen.
                    let visible = UI_VISIBLE.load(Ordering::Relaxed);
                    let viz = busy && visible && UI_VIZ.load(Ordering::Relaxed);
                    let interval = if !busy { 250 } else if !visible { 500 } else { 33 };
                    if last_emit.elapsed() >= Duration::from_millis(interval) {
                        last_emit = Instant::now();
                        let (mut snap, rate) = {
                            let e = me.engine.lock();
                            if viz {
                                e.viz_samples(&mut viz_buf);
                            }
                            (e.snapshot(), e.out_rate)
                        };
                        if viz {
                            if spectrum.as_ref().map_or(true, |(r, _)| *r != rate) {
                                spectrum = Some((rate, crate::audio::spectrum::Spectrum::new(rate)));
                            }
                            snap.spectrum = spectrum.as_mut().unwrap().1.compute(&viz_buf);
                            snap.wave = crate::audio::spectrum::scope(&viz_buf);
                        }
                        let _ = me.app.emit("engine", snap);
                    }
                }
            })
            .expect("spawn conductor");
    }

    /// One conductor step. Returns true if anything is playing (so the UI wants fast updates).
    fn tick(self: &Arc<Self>, dt: f64) -> bool {
        let mut p = self.player.lock();
        let mut changed = false;
        let mut load: Option<(usize, Song, LoadKind, usize)> = None;
        let mut scrobbles: Vec<(String, bool)> = Vec::new();
        let mut stale_stretch = Vec::new();
        let mut radio: Option<Song> = None;
        let busy;
        {
            let mut e = self.engine.lock();

            // 1. A requested song finished buffering: switch to it.
            if let Some(t) = &p.takeover {
                let d = &e.decks[t.deck];
                let ready = d.load_id == t.load_id
                    && d.track.as_ref().is_some_and(|tr| tr.is_done() || tr.decoded_frames() as f64 >= TAKEOVER_BUFFER_SECS * tr.sample_rate as f64);
                if ready {
                    let t = p.takeover.take().unwrap();
                    e.reset_mixer_channel(t.deck);
                    e.takeover(t.deck);
                    p.active = t.deck;
                    p.index = p.resolve_index(&t).or(Some(t.index));
                    p.preload = None;
                    changed = true;
                }
            }

            // 2. The engine finished a handoff/crossfade we scheduled.
            if e.transition_seq != p.seen_seq {
                p.seen_seq = e.transition_seq;
                let to = e.last_transition_to;
                match p.advancing.take() {
                    Some(adv) if to == adv.deck => {
                        p.active = adv.deck;
                        p.index = p.resolve_index(&adv).or(Some(adv.index));
                        p.preload = None;
                        // (The engine eases the tempo back itself when restore_tempo is on.)
                        changed = true;
                    }
                    // A mix the Auto DJ didn't schedule (the Mix button, the phone, a controller):
                    // carry on from the deck it landed on.
                    _ if p.auto && to != p.active && p.deck_song[to].is_some() => {
                        p.adopt_deck(to);
                        changed = true;
                    }
                    _ => {}
                }
            } else if p.advancing.is_some() && e.transition.is_none() && p.takeover.is_none() {
                // The mix we scheduled was cancelled: stop waiting for it and plan again.
                let adv = p.advancing.take().unwrap();
                if e.decks[adv.deck].playing && !e.decks[p.active].playing {
                    p.adopt_deck(adv.deck);
                } else {
                    p.preload = None;
                    p.plan = None;
                    p.ramped = None;
                }
                changed = true;
            }

            // Auto DJ follows what you hear: if its deck stopped while the other one plays
            // (crossfader moved by hand, track ended), carry on from the playing deck.
            if p.auto && p.advancing.is_none() && p.takeover.is_none() && e.transition.is_none() {
                let (a, b) = (p.active, 1 - p.active);
                if !e.decks[a].playing && e.decks[b].playing && e.decks[b].track.is_some() && p.deck_song[b].is_some() {
                    p.adopt_deck(b);
                    changed = true;
                }
            }

            // Both decks audible and nothing scheduled: a blend started by hand (play pressed on the
            // cued deck, the phone, a controller) or a restored session. Left alone, Auto DJ would
            // plan around the old deck as if the other weren't playing and the two tracks would
            // run over each other until one ran out. While the hand is still at work (crossfader
            // or channel faders moving) it's left alone; once they've sat still for 16 bars,
            // Auto DJ finishes the blend into the newer track (never back to the old one).
            let restoring = p.restore.iter().any(Option::is_some);
            let blend = p.auto && p.advancing.is_none() && p.takeover.is_none() && e.transition.is_none() && p.skip_at.is_none() && !restoring && {
                let x = e.crossfader as f64;
                let heard = |d: usize| {
                    let dk = &e.decks[d];
                    let side = if d == 0 { (1.0 - x) / 2.0 } else { (1.0 + x) / 2.0 };
                    dk.running() && p.deck_song[d].is_some() && dk.volume > 0.1 && side > 0.1 && dk.scratch.is_none() && dk.remaining_secs(true) > 1.0
                };
                heard(0) && heard(1)
            };
            if !blend {
                p.blend_since = None;
            } else {
                // What the hand would move: any change restarts the wait.
                let q = |v: f32| (v * 50.0).round() as i64 as u64;
                let sig = q(e.crossfader + 1.0) | q(e.decks[0].volume) << 8 | q(e.decks[1].volume) << 16 | q(e.decks[0].filter + 1.0) << 24 | q(e.decks[1].filter + 1.0) << 32;
                if p.blend_since.map_or(true, |(_, s)| s != sig) {
                    p.blend_since = Some((Instant::now(), sig));
                }
                let since = p.blend_since.unwrap().0;
                let a = p.active;
                let bar = e.decks[a].live_bpm().map_or(2.0, |b| 240.0 / b);
                if since.elapsed().as_secs_f64() > (16.0 * bar).clamp(20.0, 45.0) {
                    p.blend_since = None;
                    let rem = |d: usize| e.decks[d].remaining_secs(true);
                    // The newer track: the one that isn't Auto DJ's current deck. (Time left
                    // can't decide it: a track still streaming in only counts what's decoded.)
                    let keep = 1 - p.active;
                    let from = p.active;
                    // Whatever was planned assumed the other deck was free.
                    p.plan = None;
                    p.ramped = None;
                    p.preload = None;
                    let both_bpm = e.decks[0].bpm().is_some() && e.decks[1].bpm().is_some();
                    let bar = e.decks[from].live_bpm().map_or(2.0, |b| 240.0 / b);
                    // Eight bars, or what the outgoing track has left.
                    let secs = (8.0 * bar).min(p.mix_secs().max(4.0 * bar)).min((rem(from) - 0.5).max(1.0));
                    let style = if both_bpm && secs >= 2.0 * bar { crate::audio::engine::MixStyle::BassSwap } else { crate::audio::engine::MixStyle::Fade };
                    if both_bpm && !e.decks[0].synced && !e.decks[1].synced {
                        // Keep the beats together while they're both heard.
                        e.make_follower(from);
                    }
                    e.start_mix(from, keep, secs, both_bpm, style, if both_bpm { 4 } else { 1 });
                    let song = p.deck_song[keep].clone().unwrap();
                    let index = p.queue.iter().position(|s| s.id == song.id).unwrap_or_else(|| p.index.map_or(0, |i| i + 1));
                    p.advancing = Some(Pending { deck: keep, load_id: e.decks[keep].load_id, index, song_id: song.id.clone() });
                    eprintln!("Auto DJ: both decks playing, finishing the blend into {} over {secs:.1} s", ["A", "B"][keep]);
                    changed = true;
                }
            }

            // Restored decks: once loaded far enough, seek back to where we were and reapply the mixer.
            for i in 0..2 {
                let Some(r) = p.restore[i].as_ref() else { continue };
                let d = &e.decks[i];
                if d.load_id != p.deck_load[i] {
                    continue;
                }
                let Some(t) = d.track.as_ref() else { continue };
                let rate = t.sample_rate as f64;
                if t.is_done() || t.decoded_frames() as f64 >= (r.pos + 2.0) * rate {
                    let r = p.restore[i].take().unwrap();
                    e.seek(i, r.pos);
                    let d = &mut e.decks[i];
                    d.volume = r.volume;
                    d.gain = r.gain;
                    d.eq = r.eq;
                    d.tempo = r.tempo;
                    e.set_param(i, "filter", r.filter as f64);
                    if r.keylock {
                        let rate = e.out_rate;
                        e.set_keylock(i, Some(Box::new(signalsmith_stretch::Stretch::preset_default(2, rate))));
                    }
                }
            }

            // Radio: the queue is getting short, so find more like what's at the end of it (topped
            // up a few songs ahead, so Auto DJ always has the next mixes to plan).
            let upcoming = p.index.map_or(p.queue.len(), |i| p.queue.len().saturating_sub(i + 1));
            if p.radio_hold && (upcoming > 0 || e.decks[p.active].remaining_secs(false) < RADIO_HOLD_SECS) {
                p.radio_hold = false;
            }
            // A station radio has filled: from now on keep it topped up a few songs ahead. (A long
            // queue of your own isn't one: radio waits for its end.)
            if upcoming >= RADIO_FILL && p.radio_target == RADIO_FILL {
                p.radio_target = RADIO_AHEAD;
            }
            if p.auto && p.settings.radio && p.repeat == Repeat::Off && !p.radio_busy && !p.radio_hold && !p.shuffle && upcoming < p.radio_target {
                // Once it starts, keep adding batches until the queue is well stocked.
                p.radio_target = RADIO_FILL;
                if let Some(seed) = p.queue.last().cloned().filter(|_| p.index.is_some()) {
                    if p.radio_seed.as_deref() != Some(seed.id.as_str()) {
                        p.radio_busy = true;
                        p.radio_seed = Some(seed.id.clone());
                        radio = Some(seed);
                    }
                }
            }

            // Mix on cue with Auto off: when the playing deck reaches its cue N, mix into the
            // other (loaded, stopped) deck from that deck's cue N.
            if !p.auto && p.settings.mix_cue > 0 && e.transition.is_none() {
                let n = p.settings.mix_cue;
                for a in 0..2 {
                    let b = 1 - a;
                    let (da, db) = (&e.decks[a], &e.decks[b]);
                    if !da.running() || db.playing || db.track.is_none() || p.cue_mixed == Some(da.load_id) {
                        continue;
                    }
                    let Some(out_cue) = p.deck_song[a].as_ref().and_then(|s| p.hotcue_of(&s.id, n)) else { continue };
                    let beat = da.live_bpm().map_or(0.5, |bpm| 60.0 / bpm);
                    let until = (out_cue - da.pos_secs()) / da.rate().max(0.01);
                    // Inside the last beat before the cue: the engine starts on the next beat.
                    if !(until > -0.05 && until <= beat * 0.9) {
                        continue;
                    }
                    let in_cue = p.deck_song[b].as_ref().and_then(|s| p.hotcue_of(&s.id, n));
                    let lid = da.load_id;
                    let secs = if p.settings.crossfade >= 0.5 { p.settings.crossfade as f64 } else { AUTO_MIX_SECS };
                    let bars = [2.0f64, 4.0, 8.0, 16.0, 32.0]
                        .into_iter()
                        .min_by(|x, y| (x * 4.0 * beat / secs).ln().abs().partial_cmp(&(y * 4.0 * beat / secs).ln().abs()).unwrap())
                        .unwrap();
                    let stems = p.settings.mix_stems && e.decks[a].stems.is_some() && e.decks[b].stems.is_some();
                    let style = if bars >= 8.0 && stems { MixStyle::Stems } else if bars >= 4.0 { MixStyle::BassSwap } else { MixStyle::Fade };
                    if e.mix_to_on(b, bars, style, Some(1), in_cue).is_ok() {
                        p.cue_mixed = Some(lid);
                        changed = true;
                    }
                    break;
                }
            }

            // 3. Auto-advance planning.
            if p.auto && p.takeover.is_none() && p.advancing.is_none() && p.index.is_some() {
                let a = p.active;
                let b = 1 - a;
                if e.decks[a].track.is_some() {
                    if let Some(ni) = p.next_index(true) {
                        let next_song = p.queue[ni].clone();
                        let pre = p.preload.as_ref().filter(|pr| pr.deck == b && pr.song_id == next_song.id);
                        match pre {
                            None => {
                                let cur = &e.decks[a];
                                let cur_done = cur.track.as_ref().is_some_and(|t| t.is_done());
                                // In DJ mode the next track goes onto the free deck early, so you can see
                                // (and the Auto DJ can plan) the next mix well ahead.
                                let early = p.settings.dj_mode && cur.pos_secs() > 8.0;
                                if (cur_done || early || cur.remaining_secs(false) < PRELOAD_AHEAD_SECS || p.skip_at.is_some()) && !e.decks[b].playing && e.transition.is_none() {
                                    load = Some((b, next_song, LoadKind::Preload, ni));
                                }
                            }
                            Some(pre) => {
                                let lid = pre.load_id;
                                let (ready, next_len) = {
                                    let nb = &e.decks[b];
                                    let r = nb.load_id == lid
                                        && nb.track.as_ref().is_some_and(|t| t.is_done() || t.decoded_frames() as f64 >= PRELOAD_READY_SECS * t.sample_rate as f64);
                                    (r, nb.length_secs())
                                };
                                if ready && e.transition.is_none() {
                                    let skipping = p.skip_at.is_some();
                                    let xf = p.mix_secs();
                                    let xf = if !skipping { xf } else if xf < 0.5 { 8.0 } else { xf.min(8.0) };
                                    let cur_len = e.decks[a].length_secs();
                                    if xf >= 0.5 && cur_len > xf * 2.5 && next_len > xf * 2.5 {
                                        let rem = e.decks[a].remaining_secs(true);
                                        // (Re)plan while nothing has been committed yet; the incoming
                                        // BPM may still be refining while it loads.
                                        // Re-planned each tick until the ramp has begun (tempos may still be settling).
                                        // Re-planned each tick (tempos may still be settling) until the ramp has
                                        // begun or the handover is close; then the plan is fixed.
                                        let close = p.plan.as_ref().filter(|(id, _)| *id == lid).and_then(|(_, m)| {
                                            let d = &e.decks[a];
                                            let bar = d.live_bpm().map_or(m.bar_secs, |b| 240.0 / b);
                                            m.out_at.map(|o| (o - d.pos_secs()) / d.rate() <= m.lead_secs + 2.0 * bar + 1.0)
                                        }) == Some(true);
                                        let replan = skipping || !close && (p.ramped != Some(lid) || p.plan.as_ref().map_or(true, |(id, _)| *id != lid));
                                        if replan {
                                            let opts = MixOpts { play: PlayLength::parse(&p.settings.mix_play), stems: p.settings.mix_stems };
                                            let mut np = plan_mix_with(&e, a, b, xf, p.settings.sync_mix, opts);
                                            if let Some(o) = p.mix_override.as_ref().filter(|o| o.to_song == next_song.id) {
                                                apply_override(&mut np, &e, a, b, o);
                                            }
                                            let cue_n = p.settings.mix_cue;
                                            if cue_n > 0 {
                                                let o = p.mix_override.as_ref().filter(|o| o.to_song == next_song.id);
                                                let out_cue = p.deck_song[a].as_ref().and_then(|s| p.hotcue_of(&s.id, cue_n));
                                                let in_cue = p.hotcue_of(&next_song.id, cue_n);
                                                apply_cues(&mut np, &e, a, out_cue.filter(|_| o.map_or(true, |o| o.out_at.is_none())), in_cue.filter(|_| o.map_or(true, |o| o.in_at.is_none())), cue_n);
                                            }
                                            let key = |m: &MixPlan| (m.out_at.map(|o| (o * 4.0).round() as i64), (m.start_secs * 4.0).round() as i64, (m.secs * 4.0).round() as i64);
                                            if p.plan.as_ref().map_or(true, |(id, old)| *id != lid || key(old) != key(&np)) {
                                                changed = true;
                                            }
                                            p.plan = Some((lid, np));
                                        }
                                        let mut plan = p.plan.as_ref().unwrap().1.clone();
                                        if skipping {
                                            // Right now: on the next bar, no tempo ramp first.
                                            plan.out_at = None;
                                            plan.lead_tempo = None;
                                            plan.quantum = if plan.on_beat { 4 } else { 1 };
                                            plan.wait_secs = plan.bar_secs + 0.3;
                                        }
                                        let window = plan.secs + plan.wait_secs;
                                        // Time (wall clock) until the planned handover point, if it's still ahead.
                                        let da = &e.decks[a];
                                        let until = plan.out_at.map(|o| (o - da.pos_secs()) / da.rate()).filter(|u| *u > -0.05);
                                        let bar_wall = da.live_bpm().map_or(plan.bar_secs, |b| 240.0 / b);
                                        let lead_due = match until {
                                            Some(u) => u <= plan.lead_secs + 0.05,
                                            None => rem <= window + plan.lead_secs,
                                        };
                                        if let Some(lead) = plan.lead_tempo {
                                            if p.ramped != Some(lid) && lead_due && e.decks[a].playing {
                                                // Meet in the middle: ease the outgoing track toward the next one's tempo first.
                                                let left = until.unwrap_or(rem - window);
                                                let secs = plan.lead_secs.min(left.max(2.0));
                                                // No faster than ~2 % a bar: short of time, the mix itself
                                                // travels the rest of the way.
                                                let cur = e.decks[a].tempo;
                                                let bar = e.decks[a].live_bpm().map_or(plan.bar_secs, |b| 240.0 / b.max(1.0));
                                                let max = (1.02f64).ln() * secs / bar;
                                                let lead = cur * (lead / cur).ln().clamp(-max, max).exp();
                                                if (lead / cur).ln().abs() > KEYLOCK_OVER.ln() && !e.decks[a].keylock {
                                                    // A ramp this big would audibly shift the pitch: hold the key.
                                                    let rate = e.out_rate;
                                                    let old = e.set_keylock(a, Some(Box::new(signalsmith_stretch::Stretch::preset_default(2, rate))));
                                                    drop(old);
                                                    p.auto_keylock[a] = true;
                                                }
                                                e.glide_tempo(a, lead, secs);
                                                changed = true;
                                                p.ramped = Some(lid);
                                            }
                                        }
                                        // How far ahead the engine waits for its start: a bar, or a beat when the
                                        // mix starts on a beat (a hot cue).
                                        let start_wall = if plan.quantum <= 1 { bar_wall / 4.0 } else { bar_wall };
                                        let due = skipping || match until {
                                            // Inside the last bar (beat) before the handover: the engine starts on the next one.
                                            Some(u) => u <= start_wall * 0.9,
                                            None => rem <= window,
                                        };
                                        if due && e.decks[a].playing {
                                            let mut plan = plan;
                                            if !skipping && until.is_none() && rem < window - 0.5 {
                                                // Got here late (slow load): no time to wait for a phrase.
                                                plan.quantum = if rem > plan.secs + plan.bar_secs { 4 } else { 1 };
                                                plan.secs = plan.secs.min((rem - 0.2).max(1.0));
                                            }
                                            prepare_incoming(&mut e, a, b, &plan);
                                            e.start_mix(a, b, plan.secs, plan.on_beat, plan.style, plan.quantum);
                                            if !skipping {
                                                p.scrobble[a].mixed_out = true;
                                            }
                                            if plan.sync {
                                                e.meet_tempo();
                                            }
                                            p.advancing = Some(Pending { deck: b, load_id: lid, index: ni, song_id: next_song.id.clone() });
                                            p.plan = None;
                                            p.skip_at = None;
                                            p.mix_override = None;
                                        }
                                    } else {
                                        // Gapless: no plan to show, and no ramp left running towards one.
                                        if p.plan.take().is_some() {
                                            changed = true;
                                        }
                                        if p.ramped.take().is_some() {
                                            e.glide_tempo(a, 1.0, 4.0);
                                        }
                                        e.reset_mixer_channel(b);
                                        e.decks[b].pos = 0.0;
                                        e.arm_handoff(a, b);
                                        p.advancing = Some(Pending { deck: b, load_id: lid, index: ni, song_id: next_song.id.clone() });
                                    }
                                }
                            }
                        }
                        // Fallback: current track ran out before the next one was ready.
                        if e.decks[a].ended && p.advancing.is_none() && load.is_none() {
                            match p.preload.take() {
                                Some(pre) if pre.deck == b && pre.song_id == p.queue[ni].id => {
                                    p.takeover = Some(Pending { index: ni, ..pre });
                                }
                                _ => {
                                    if !e.decks[b].playing {
                                        load = Some((b, p.queue[ni].clone(), LoadKind::Takeover, ni));
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // 4. On-demand analysis, started as soon as a deck has audio: the
            //    waveform and a provisional BPM arrive while the track streams in.
            if p.wants_analysis() {
                for d in 0..2 {
                    let deck = &e.decks[d];
                    let Some(t) = deck.track.clone() else { continue };
                    if p.analyzing[d] != deck.load_id && deck.analysis.is_none() {
                        p.analyzing[d] = deck.load_id;
                        let (me, load_id) = (self.clone(), deck.load_id);
                        let song = p.deck_song[d].clone();
                        std::thread::Builder::new()
                            .name(format!("analyze-{d}"))
                            .spawn(move || me.analysis_thread(d, load_id, t, song))
                            .ok();
                    }
                }
            }

            // 5. Scrobbling.
            for d in 0..2 {
                let deck = &e.decks[d];
                let st = &mut p.scrobble[d];
                if st.load_id != deck.load_id {
                    *st = ScrobbleState { load_id: deck.load_id, ..Default::default() };
                }
                if deck.playing && !deck.buffering {
                    st.played += dt * deck.rate();
                }
            }
            for d in 0..2 {
                let Some(song) = p.deck_song[d].clone() else { continue };
                let (playing, len) = (e.decks[d].playing, e.decks[d].length_secs());
                let st = &mut p.scrobble[d];
                if song.id.starts_with("lt-") {
                    continue; // local files aren't on the server
                }
                if playing && !st.now_playing_sent && st.played > 2.0 {
                    st.now_playing_sent = true;
                    scrobbles.push((song.id.clone(), false));
                }
                let enough = st.played >= (len / 2.0).min(240.0) || (st.mixed_out && st.played >= AUTO_SCROBBLE_SECS);
                if !st.submitted && len > 30.0 && enough {
                    st.submitted = true;
                    scrobbles.push((song.id.clone(), true));
                }
            }

            // Key lock the Auto DJ turned on isn't needed once the deck is back at its own tempo.
            if e.transition.is_none() && p.ramped.is_none() {
                for d in 0..2 {
                    if p.auto_keylock[d] && e.tempo_settled(d) && (e.decks[d].tempo - 1.0).abs() < 1e-9 {
                        p.auto_keylock[d] = false;
                        stale_stretch.push(e.set_keylock(d, None));
                    }
                }
            }

            busy = e.decks.iter().any(|d| d.playing) || e.transition.is_some();
        }
        drop(stale_stretch);

        if let Some((deck, song, kind, idx)) = load {
            self.start_load(&mut p, deck, song, kind, Some(idx));
        }
        // A skip-mix that couldn't start (slow load, too-short track): just cut over.
        if p.skip_at.is_some_and(|t| t.elapsed() > Duration::from_secs(10)) && p.advancing.is_none() {
            p.skip_at = None;
            if let Some(i) = p.next_index(true) {
                self.start_index_locked(&mut p, i);
                changed = true;
            }
        }
        let fp = p.automix_fingerprint();
        if fp != p.automix_sig {
            p.automix_sig = fp;
            changed = true;
        }
        drop(p);
        self.media_update();
        if changed {
            self.emit_player();
        }
        if let Some(seed) = radio {
            let me = self.clone();
            crate::host::async_runtime::spawn(async move { me.radio_fill(seed).await });
        }
        // (BLACKBIRD_NO_SCROBBLE: test runs don't touch the server's play history.)
        if !scrobbles.is_empty() && std::env::var_os("BLACKBIRD_NO_SCROBBLE").is_none() {
            if let Some(api) = self.api.read().clone() {
                crate::host::async_runtime::spawn(async move {
                    for (id, submission) in scrobbles {
                        if let Err(e) = api.get("scrobble", &[("id".into(), id.clone()), ("submission".into(), submission.to_string())]).await {
                            eprintln!("scrobble {id} (submission={submission}) failed: {e:#}");
                        }
                    }
                });
            }
        }
        busy
    }

    /// Analyse `t` progressively while it decodes, publishing provisional results
    /// (waveform so far, BPM/grid once there are ~8 s of audio) and a final one.
    fn analysis_thread(self: Arc<Self>, d: usize, load_id: u64, t: Arc<TrackBuffer>, song: Option<Song>) {
        let id = song.as_ref().map(|s| s.id.clone());
        let genre = song.as_ref().and_then(song_genre);
        let known = song.as_ref().and_then(|s| self.cached_info(s)).map(|i| i.known());
        let sr = t.sample_rate as usize;
        let mut az = Analyzer::new(t.sample_rate);
        let mut published_secs = -1.0f64;
        let mut last_pub = Instant::now() - Duration::from_secs(10);
        let stale = |me: &Self| t.cancelled.load(Ordering::Relaxed) || me.engine.lock().decks[d].load_id != load_id;
        loop {
            if stale(&self) {
                return;
            }
            // Small slices keep the first results quick even for a local file that decodes in a blink.
            let caught_up = az.feed(&t, sr * 4);
            let finished = az.complete(&t);
            let covered = az.covered_secs();
            let due = if published_secs < 0.0 {
                // First look: as soon as there's a cached grid or a couple of seconds of waveform.
                known.is_some() || covered >= 2.0
            } else {
                let grown = covered - published_secs;
                let need = if published_secs < 8.0 { 8.0 - published_secs } else { (published_secs * 0.15).max(5.0) };
                grown >= need && last_pub.elapsed() >= Duration::from_millis(900)
            };
            if finished || due {
                let mut a = az.result_known(&t, genre.as_deref(), finished, known.as_ref());
                self.apply_user_grid(id.as_deref(), &mut a);
                if finished && known.is_none() {
                    if let Some(id) = &id {
                        let info = TrackInfo::from_analysis(&a, song.as_ref().and_then(source_size));
                        self.track_info.lock().insert(id.clone(), info);
                        self.save_track_info();
                    }
                }
                let a = Arc::new(a);
                let old = self.engine.lock().set_analysis(d, load_id, a);
                drop(old);
                let _ = self.app.emit("deck-analysis", serde_json::json!({ "deck": d, "loadId": load_id, "partial": !finished }));
                if finished {
                    self.emit_player();
                    return;
                }
                published_secs = covered;
                last_pub = Instant::now();
            }
            if caught_up {
                std::thread::sleep(Duration::from_millis(120));
            }
        }
    }

    /// Hand edits win over detection: a saved grid, else a BPM correction re-phased to the onsets.
    fn apply_user_grid(&self, id: Option<&str>, a: &mut crate::audio::analysis::Analysis) {
        let Some(id) = id else { return };
        if let Some(&(bpm, off)) = self.grids.lock().get(id) {
            a.bpm = Some(bpm);
            a.beat_offset = off;
        } else if let Some(&bpm) = self.bpm_overrides.lock().get(id) {
            a.bpm = Some(bpm);
            a.beat_offset = crate::audio::tempo::phase_for(&a.onset, bpm);
        }
    }
}

/// New order (as old indices) after moving `picked` (sorted, unique, < n) so
/// they start where position `to` is in the current order.
fn reorder(n: usize, picked: &[usize], to: usize) -> Vec<usize> {
    let set: HashSet<usize> = picked.iter().copied().collect();
    let mut rest: Vec<usize> = (0..n).filter(|k| !set.contains(k)).collect();
    let at = (to - picked.iter().filter(|&&k| k < to).count()).min(rest.len());
    let tail = rest.split_off(at);
    rest.extend_from_slice(picked);
    rest.extend(tail);
    rest
}

/// How the Auto DJ will get from one track to the next.
#[derive(Clone, Debug)]
pub struct MixPlan {
    /// Crossfade length (seconds).
    pub secs: f64,
    pub on_beat: bool,
    /// Start on an outgoing beat index that's a multiple of this (16 = every 4 bars).
    pub quantum: u32,
    /// Longest wait for that beat.
    pub wait_secs: f64,
    pub bar_secs: f64,
    pub style: MixStyle,
    /// Beat-match: the incoming deck follows the outgoing one.
    pub sync: bool,
    /// Ease the outgoing deck to this tempo before the mix (meet in the middle).
    pub lead_tempo: Option<f64>,
    pub lead_secs: f64,
    /// BPM the mix runs at (the incoming track's own tempo, half/double time aware).
    pub target_bpm: Option<f64>,
    /// Where the incoming track starts (seconds).
    pub start_secs: f64,
    /// Where in the outgoing track the mix starts (its position, seconds), chosen
    /// from the track structure. None: mix at the end, as late as fits.
    pub out_at: Option<f64>,
    /// Why these points were chosen (shown in the UI).
    pub reason: String,
    /// The incoming track comes in from a hot cue (mix on cue): keep the cue's place in the bar.
    pub from_cue: bool,
}

/// Below this tempo difference the incoming track simply follows the outgoing one (inaudible).
const FOLLOW_MAX: f64 = 0.005;
/// Ramp length scale: 16 bars per 3 % of tempo change (16..32 bars).
const RAMP_STEP: f64 = 0.03;
/// Up to this difference the outgoing track ramps to the incoming tempo (key-locked, so the
/// pitch stays put). Beyond it even a stretched ramp sounds wrong: those get a short filter
/// fade on the bar instead. (Half / double time counts, so few pairs are this far apart.)
const MEET_MAX: f64 = 0.25;

/// Decide how to mix from deck `a` into deck `b` given the crossfade length the user set.
///
/// - Tempos within 0.5 %: the incoming track is synced to the outgoing one.
/// - Otherwise: the outgoing track eases to the new track's BPM over the bars
///   before the mix, so the incoming track plays at its own tempo from its first beat.
/// - Beyond 25 %: a short filtered fade dropped in on a bar line.
///
/// Beat-matched mixes are rounded to whole bars, start on a 4-bar boundary of the
/// outgoing track and land the incoming one on its first downbeat after any silence.
#[cfg(test)]
pub fn plan_mix(e: &Engine, a: usize, b: usize, xf: f64, sync: bool) -> MixPlan {
    plan_mix_with(e, a, b, xf, sync, MixOpts::default())
}

/// How much of each track Auto DJ plays before mixing out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlayLength {
    /// Right through to the outro.
    #[default]
    Full,
    /// Out after the second full-energy section (second chorus / drop).
    Medium,
    /// Out after the first one, with a quicker blend.
    Short,
    /// A different one for each track (some short, most medium, some full), and the next
    /// track sometimes comes in early or late too.
    Varied,
}

impl PlayLength {
    pub fn parse(s: &str) -> Self {
        match s {
            "full" => PlayLength::Full,
            "short" => PlayLength::Short,
            "medium" => PlayLength::Medium,
            _ => PlayLength::Varied,
        }
    }

    /// Varied picks one of the others from `roll` (0..1): mostly the full track or most of
    /// it, now and then just the highlights (too many short ones felt rushed).
    fn resolve(self, roll: f64) -> Self {
        match self {
            PlayLength::Varied if roll < 0.12 => PlayLength::Short,
            PlayLength::Varied if roll < 0.45 => PlayLength::Medium,
            PlayLength::Varied => PlayLength::Full,
            p => p,
        }
    }
}

/// Two numbers in 0..1 fixed for this pairing of loaded tracks: the plan is redone every
/// tick, and a varied choice mustn't change its mind halfway.
fn mix_rolls(a: u64, b: u64) -> (f64, f64) {
    let mut x = a.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ b.rotate_left(29) ^ 0xD1B5_4A32_D192_ED03;
    let mut next = || {
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = x;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    };
    (next(), next())
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MixOpts {
    pub play: PlayLength,
    /// Blend on stems when both decks have them.
    pub stems: bool,
}

/// `plan_mix` with the Auto DJ's play length and stem options.
pub fn plan_mix_with(e: &Engine, a: usize, b: usize, xf: f64, sync: bool, opts: MixOpts) -> MixPlan {
    let (da, db) = (&e.decks[a], &e.decks[b]);
    let varied = opts.play == PlayLength::Varied;
    let (roll_out, roll_in) = mix_rolls(da.load_id, db.load_id);
    let opts = MixOpts { play: opts.play.resolve(roll_out), ..opts };
    let intro = db.analysis.as_ref().map_or(0.0, |an| an.intro_start.max(0.0));
    let mut plan = MixPlan {
        secs: xf,
        on_beat: false,
        quantum: 1,
        wait_secs: 0.0,
        bar_secs: 2.0,
        style: MixStyle::Fade,
        sync: false,
        lead_tempo: None,
        lead_secs: 0.0,
        target_bpm: None,
        start_secs: intro,
        out_at: None,
        reason: String::new(),
        from_cue: false,
    };
    let (Some(ob), Some(ib), Some(an)) = (da.live_bpm(), db.bpm(), db.analysis.as_ref()) else { return plan };
    if !sync {
        return plan;
    }
    let ca = da.analysis.as_ref().and_then(|x| cues(x));
    let cb = cues(an);
    // First downbeat of the incoming track at/after its audible start.
    let period = 60.0 / ib;
    let k = ((intro - an.beat_offset) / period - 1e-6).ceil().max(0.0);
    let k = (k / 4.0).ceil() * 4.0;
    plan.start_secs = an.beat_offset + k * period;
    plan.on_beat = true;

    let need = octave_ratio(ob, ib);
    let dev = need.ln().abs();
    if dev > (1.0 + MEET_MAX).ln() {
        // Too far apart to blend: quick filter fade, the new track landing on a bar.
        plan.style = MixStyle::Filter;
        plan.secs = xf.min(6.0);
        plan.quantum = 4;
        plan.bar_secs = 240.0 / ob;
        plan.wait_secs = plan.bar_secs + 0.3;
        if let Some(bi) = cb.as_ref().and_then(|c| c.beat_in).filter(|&t| t > plan.start_secs && t < 90.0) {
            plan.start_secs = bi;
        }
        let content = plan.secs * da.rate();
        place_out(&mut plan, da, ca.as_ref(), content, opts.play);
        return plan;
    }
    plan.sync = true;
    plan.target_bpm = Some(ob / need);
    let meet_ratio = if dev > (1.0 + FOLLOW_MAX).ln() {
        // The outgoing track eases all the way to the incoming one's BPM before the
        // mix, so the new track drops in at its own tempo and stays there. Bigger
        // changes ramp over more bars (16 bars for 3 %, up to 32) so they're gradual.
        plan.lead_tempo = Some((da.tempo / need).clamp(0.5, 1.5));
        let bars = (16.0 * dev / (1.0 + RAMP_STEP).ln()).clamp(16.0, 32.0);
        plan.lead_secs = (bars * 240.0 / ob).clamp(8.0, 45.0);
        1.0
    } else {
        need
    };
    let meet_bpm = ib * meet_ratio;
    let bar = 240.0 / meet_bpm;
    // Whole bars, a power of two, as close to the requested length as possible.
    let want = (xf / bar).max(1.0);
    let mut bars = [2.0f64, 4.0, 8.0, 16.0, 32.0]
        .into_iter()
        .min_by(|x, y| (x / want).ln().abs().partial_cmp(&(y / want).ln().abs()).unwrap())
        .unwrap();
    if opts.play == PlayLength::Short {
        bars = bars.min(8.0);
    }
    plan.secs = bars * bar;
    plan.bar_secs = bar;
    // Stem blends need room for their stages; the engine falls back to a bass swap if the
    // stems aren't separated over the whole mix when it starts.
    let stems = opts.stems && da.stems.is_some() && db.stems.is_some();
    plan.style = if bars >= 8.0 && stems { MixStyle::Stems } else if bars >= 4.0 { MixStyle::BassSwap } else { MixStyle::Fade };
    plan.quantum = 16;
    plan.wait_secs = 4.0 * bar + 0.3;

    // Incoming: skip a beatless intro (nothing to beat-match), and if there's a
    // drop, start so it lands right as the mix completes.
    let b_bar = 240.0 / ib;
    let mut why = Vec::new();
    if let Some(cb) = &cb {
        if let Some(bi) = cb.beat_in.filter(|&t| t > plan.start_secs + 1e-6 && t < 120.0) {
            plan.start_secs = bi;
            why.push("skips the beatless intro");
        }
        // Varied: now and then come in from the first beat (a longer run-up), or late, with
        // the second big section landing as the mix ends (skipping the first verse and chorus).
        let late = cb.peaks.get(1).map(|&(s, _)| s - bars * b_bar).filter(|&s| s > plan.start_secs && s < cb.end * 0.45);
        if varied && roll_in >= 0.9 && late.is_some() {
            plan.start_secs = late.unwrap();
            why.push("comes in late, at its second section");
        } else if varied && roll_in < 0.25 {
            // From the beat in, as set above.
        } else if let Some(drop) = cb.drop {
            let s = drop - bars * b_bar;
            if s >= plan.start_secs - 1e-6 {
                plan.start_secs = s;
                why.push("drop lands as the mix ends");
            }
        }
    }
    let rate_a = plan.lead_tempo.map_or(da.rate(), |t| t * (da.rate() / da.tempo.max(1e-6)));
    let content = plan.secs * rate_a;
    place_out(&mut plan, da, ca.as_ref(), content, opts.play);
    match plan.reason.as_str() {
        "outro" if plan.out_at.is_some() => why.insert(0, "mixes out at the outro"),
        "early" if plan.out_at.is_some() => why.insert(0, "mixes out after the main section"),
        _ => {}
    }
    if plan.style == MixStyle::Stems {
        why.push("stem blend");
    }
    plan.reason = why.join(", ");
    plan
}

/// Choose where the outgoing track hands over: at the start of its outro if it
/// has one (skipping a long tail), otherwise on the last phrase line that leaves
/// room for the whole mix. `content` is how much of the outgoing track the mix covers.
///
/// With a shorter play length it hands over earlier: as the second (Medium) or first (Short)
/// full-energy section ends, when that's far enough in and still ahead.
fn place_out(plan: &mut MixPlan, da: &crate::audio::engine::Deck, ca: Option<&crate::audio::structure::Cues>, content: f64, play: PlayLength) {
    let Some(c) = ca else { return };
    let pos = da.pos_secs();
    let end = c.end;
    // Leave time to wait for the bar and to ease the tempo.
    let earliest = pos + (plan.lead_secs + plan.bar_secs) * da.rate();
    let fits = |t: f64| t >= earliest && t + content <= end + 0.5 * c.bar_secs;
    let early = match play {
        PlayLength::Full => None,
        PlayLength::Medium => early_outs(c, 1, 0.45, 90.0),
        PlayLength::Short => early_outs(c, 0, 0.25, 45.0),
        PlayLength::Varied => unreachable!("resolved before placing"),
    }
    // The first still ahead, and never later than the outro would be.
    .and_then(|v| v.into_iter().find(|&t| fits(t) && c.outro.map_or(true, |o| t < o)));
    plan.out_at = early
        .inspect(|_| plan.reason = "early".into())
        .or_else(|| c.outro.filter(|&t| fits(t)).inspect(|_| plan.reason = "outro".into()))
        .or_else(|| c.phrases.iter().rev().copied().find(|&t| fits(t) && t + content >= end - 16.0 * c.bar_secs));
    if plan.out_at.is_some() {
        // Bar-aligned handover: start on the bar line itself.
        plan.quantum = 4;
        plan.wait_secs = plan.bar_secs + 0.3;
    }
}

/// Where a shortened play can hand over, best first: the ends of full-energy sections from
/// number `nth` on (0 = the first), skipping any too soon (before `min_frac` of the track or
/// `min_secs` in) or too near the end to be worth it.
fn early_outs(c: &crate::audio::structure::Cues, nth: usize, min_frac: f64, min_secs: f64) -> Option<Vec<f64>> {
    let floor = (c.end * min_frac).max(min_secs);
    let v: Vec<f64> = c.peaks.iter().skip(nth).map(|&(_, e)| e).filter(|&e| e >= floor && e < c.end - 8.0 * c.bar_secs).collect();
    (!v.is_empty()).then_some(v)
}

/// Mix on cue: hand over where the outgoing song's cue sits (if it's still ahead) and bring
/// the next one in from its cue, both starting on the beat the cue is on.
fn apply_cues(plan: &mut MixPlan, e: &Engine, a: usize, out_cue: Option<f64>, in_cue: Option<f64>, n: u8) {
    let mut why = Vec::new();
    let pos = e.decks[a].pos_secs();
    // Far enough ahead to ease the tempo first, as for any planned handover.
    if let Some(t) = out_cue.filter(|&t| t > pos + (plan.lead_secs + plan.bar_secs * 0.25) * e.decks[a].rate()) {
        plan.out_at = Some(t);
        plan.quantum = 1;
        plan.wait_secs = plan.bar_secs / 4.0 + 0.3;
        why.push(format!("mixes out at cue {n}"));
    }
    if let Some(t) = in_cue {
        plan.start_secs = t.max(0.0);
        plan.from_cue = true;
        why.push(format!("comes in from cue {n}"));
    }
    if !why.is_empty() {
        plan.reason = why.join(", ");
    }
}

/// Apply the user's edits to an Auto DJ plan, snapping to the beat grids.
fn apply_override(plan: &mut MixPlan, e: &Engine, a: usize, b: usize, o: &MixOverride) {
    let grid = |d: usize| e.decks[d].analysis.as_ref().and_then(|an| Some((an.bpm?, an.beat_offset)));
    if let Some(style) = o.style.as_deref() {
        plan.style = MixStyle::parse(style);
    }
    if let Some(bars) = o.bars {
        plan.secs = (bars.clamp(1.0, 64.0) * plan.bar_secs).max(1.0);
    }
    if let Some(t) = o.out_at {
        let t = match grid(a) {
            Some((bpm, off)) => {
                let bar = 240.0 / bpm;
                off + ((t - off) / bar).round() * bar
            }
            None => t,
        };
        plan.out_at = Some(t.max(0.0));
        plan.quantum = 4;
        plan.wait_secs = plan.bar_secs + 0.3;
        plan.lead_tempo = plan.lead_tempo.filter(|_| plan.sync);
    }
    if let Some(t) = o.in_at {
        plan.start_secs = match grid(b) {
            Some((bpm, off)) => {
                let beat = 60.0 / bpm;
                off + (((t - off) / beat / 4.0).round() * 4.0) * beat
            }
            None => t,
        }
        .max(0.0);
    }
    plan.reason = "your settings".into();
}

/// Put the incoming deck in position for `plan`.
pub fn prepare_incoming(e: &mut Engine, a: usize, b: usize, plan: &MixPlan) {
    // Started by hand already (play on the cued deck): leave it where and how it plays.
    let started = e.decks[b].playing;
    if !started {
        e.reset_mixer_channel(b);
    }
    if plan.sync {
        if let (Some(ob), Some(ib)) = (e.decks[a].live_bpm(), e.decks[b].bpm()) {
            e.decks[b].tempo = octave_ratio(ob, ib);
        }
        e.make_follower(b);
    }
    if started {
        return;
    }
    if matches!(plan.style, MixStyle::BassSwap | MixStyle::Stems) {
        e.decks[b].eq[0] = 0.0;
    }
    let nb = &mut e.decks[b];
    let rate = nb.track.as_ref().map_or(44100.0, |t| t.sample_rate as f64);
    nb.pos = plan.start_secs.max(0.0) * rate;
    if plan.from_cue {
        e.keep_cue_bar(b);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn upcoming_follows_the_queue() {
        let song = |id: &str| Song { id: id.into(), title: id.into(), artist: None, album: None, duration: None, suffix: None, extra: Map::new() };
        let mut p = Player::new(Settings::default());
        p.queue = ["a", "b", "c", "d", "e"].map(song).to_vec();
        p.index = Some(1);
        p.repeat = Repeat::Off;
        let ids = |p: &Player, n| p.upcoming(n).iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&p, 3), ["c", "d", "e"]);
        // A song added right after the playing one comes up first.
        p.queue.insert(2, song("new"));
        assert_eq!(ids(&p, 3), ["new", "c", "d"]);
        // Near the end: only what's left, unless the queue repeats.
        p.index = Some(4);
        assert_eq!(ids(&p, 3), ["e"]);
        p.repeat = Repeat::All;
        assert_eq!(ids(&p, 3), ["e", "a", "b"]);
        // Repeat one plays the same song again: nothing to fetch.
        p.repeat = Repeat::One;
        assert!(ids(&p, 3).is_empty());
        // Songs that failed to play are passed over.
        p.repeat = Repeat::Off;
        p.index = Some(0);
        p.bad.insert("b".into());
        assert_eq!(ids(&p, 2), ["new", "c"]);
    }

    #[test]
    fn an_album_plays_straight_until_radio_takes_over() {
        let song = |id: &str| Song { id: id.into(), title: id.into(), artist: None, album: None, duration: None, suffix: None, extra: Map::new() };
        let mut p = Player::new(Settings::default());
        p.settings.dj_mode = true;
        p.repeat = Repeat::Off;
        p.queue = ["a", "b", "c"].map(song).to_vec();
        p.index = Some(0);
        // A mix or a shuffle: Auto DJ mixes it.
        assert!(p.mix_secs() >= 0.5);
        // An album in its own order plays gapless, even in DJ mode...
        p.ordered = true;
        assert_eq!(p.mix_secs(), 0.0);
        // ...up to its last song: radio's pick after it is mixed into, and so are the rest.
        let mut pick = song("r1");
        pick.extra.insert(RADIO_MARK.into(), Value::Bool(true));
        p.queue.push(pick.clone());
        p.queue.push(pick);
        p.index = Some(1);
        assert_eq!(p.mix_secs(), 0.0);
        p.index = Some(2);
        assert!(p.mix_secs() >= 0.5);
        p.index = Some(3);
        assert!(p.mix_secs() >= 0.5);
        // Mixed in or replanned: no longer the album's order.
        p.index = Some(0);
        assert!(p.unorder());
        assert!(p.mix_secs() >= 0.5);
        assert!(!p.unorder());
    }

    #[test]
    fn a_replaced_file_is_analysed_again() {
        let info = |src| TrackInfo { v: TRACK_INFO_VERSION, bpm: Some(123.0), offset: 0.1, key: None, src };
        // Same id, another file (the album was swapped for FLAC): what was measured is stale.
        assert!(info(Some(9_000_000)).from_another_file(Some(112_000_000)));
        assert!(!info(Some(9_000_000)).from_another_file(Some(9_000_000)));
        // Nothing to compare (an entry another machine shared, a local file with no size): kept.
        assert!(!info(None).from_another_file(Some(9_000_000)));
        assert!(!info(Some(9_000_000)).from_another_file(None));
        // The size travels in the saved cache, and older caches without it still load.
        let saved = serde_json::to_string(&info(Some(42))).unwrap();
        assert_eq!(serde_json::from_str::<TrackInfo>(&saved).unwrap().src, Some(42));
        assert_eq!(serde_json::from_str::<TrackInfo>(r#"{"v":3,"bpm":120.0,"offset":0.0,"key":[0,false]}"#).unwrap().src, None);
        assert!(!serde_json::to_string(&info(None)).unwrap().contains("src"));
    }

    #[test]
    fn old_tempo_cache_is_reanalysed() {
        let old = |v: u32| TrackInfo { v, bpm: Some(128.0), offset: 0.25, key: Some((9, true)), src: None };
        assert!(old(1).upgrade(None).is_none());
        assert!(old(2).upgrade(Some("Electronic")).is_none());
        assert!(old(3).upgrade(None).is_none());
        let cur = old(TRACK_INFO_VERSION).upgrade(None).unwrap();
        assert_eq!((cur.bpm, cur.offset), (Some(128.0), 0.25));
    }

    use super::*;
    use crate::audio::analysis::Analysis;

    fn engine_with(bpm_a: f64, bpm_b: f64, intro_b: f64) -> Engine {
        let mut e = Engine::new(48000);
        for (d, bpm) in [(0, bpm_a), (1, bpm_b)] {
            let n = 48000 * 60;
            let t = TrackBuffer::new(48000, n, n, Arc::new(AtomicBool::new(false)));
            t.push(&vec![0i16; n * 2]);
            t.finish();
            e.load(d, Arc::new(t), d as u64 + 1);
            let intro = if d == 1 { intro_b } else { 0.0 };
            e.set_analysis(d, d as u64 + 1, Arc::new(Analysis {
                bpm: Some(bpm), detected_bpm: Some(bpm), detected_offset: 0.1, key: None, onset: vec![], beat_offset: 0.1,
                waveform: vec![], intro_start: intro, outro_end: 60.0, partial: false, covered: 60.0,
            }));
        }
        e
    }

    #[test]
    fn removing_an_artist_keeps_the_playing_song_and_its_place() {
        let song = |id: &str, artist: &str, aid: Option<&str>| -> Song {
            let mut v = serde_json::json!({ "id": id, "title": id, "artist": artist });
            if let Some(a) = aid {
                v["artistId"] = serde_json::json!(a);
            }
            serde_json::from_value(v).unwrap()
        };
        let q = vec![
            song("1", "Halsey", Some("h")),
            song("2", "Tool", Some("t")),
            song("3", "Halsey", Some("h")), // playing
            song("4", "halsey ", None),      // a local file: only the name to go by
            song("5", "Halsey & Friends", Some("x")),
            song("6", "Renamed on this album", Some("h")),
        ];
        let by = |s: &Song| song_is_by(s, Some("h"), Some("halsey"));
        let (kept, index) = queue_without(q.clone(), Some(2), by);
        assert_eq!(kept.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["2", "3", "5"]);
        assert_eq!(index, Some(1), "the playing song is still the current one");
        // Nothing playing: all of theirs go.
        let (kept, index) = queue_without(q, None, by);
        assert_eq!(kept.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["2", "5"]);
        assert_eq!(index, None);
    }

    #[test]
    fn spots_live_recordings() {
        let song = |title: &str, album: &str| Song { id: "x".into(), title: title.into(), artist: None, album: Some(album.into()), duration: None, suffix: None, extra: Default::default() };
        assert!(is_live(&song("Yellow (Live)", "Parachutes")));
        assert!(is_live(&song("Yellow - Live at Glastonbury", "x")));
        assert!(is_live(&song("Yellow", "Live in Buenos Aires")));
        assert!(is_live(&song("About a Girl", "MTV Unplugged in New York")));
        assert!(!is_live(&song("Live Forever", "Definitely Maybe")));
        assert!(!is_live(&song("One More Time", "Alive 2007")));
        assert!(!is_live(&song("Live and Let Die", "Red Rose Speedway")));
        assert!(!is_live(&song("Delivery", "Olive")));
    }

    #[test]
    fn reorder_moves_blocks() {
        // Move 4 and 6 to right after 1 (i.e. to position 2).
        assert_eq!(reorder(7, &[4, 6], 2), vec![0, 1, 4, 6, 2, 3, 5]);
        // Move 0 and 1 down to the end.
        assert_eq!(reorder(5, &[0, 1], 5), vec![2, 3, 4, 0, 1]);
        // Moving onto its own spot changes nothing.
        assert_eq!(reorder(4, &[2], 2), vec![0, 1, 2, 3]);
        assert_eq!(reorder(4, &[1, 3], 2), vec![0, 1, 3, 2]);
    }

    #[test]
    fn close_tempos_follow_and_round_to_bars() {
        let e = engine_with(128.0, 127.6, 1.3);
        let p = plan_mix(&e, 0, 1, 8.0, true);
        assert!(p.sync && p.on_beat && p.lead_tempo.is_none());
        // 8 s at ~128 BPM is ~4.3 bars -> 4 bars at the matched tempo (128).
        assert!((p.secs - 4.0 * 240.0 / 128.0).abs() < 1e-6, "{}", p.secs);
        // 2 % apart: the outgoing track ramps to 126 rather than pitching the new one.
        let e = engine_with(128.0, 126.0, 1.3);
        let p = plan_mix(&e, 0, 1, 8.0, true);
        assert!((p.lead_tempo.unwrap() - 126.0 / 128.0).abs() < 1e-9);
        assert_eq!(p.style, MixStyle::BassSwap);
        // Starts on a downbeat (multiple of 4 beats from the grid) after the 1.3 s intro.
        let beats = (p.start_secs - 0.1) * 126.0 / 60.0;
        assert!(p.start_secs >= 1.3 && (beats / 4.0 - (beats / 4.0).round()).abs() < 1e-9);
    }

    #[test]
    fn wider_gaps_ramp_outgoing_to_incoming_tempo() {
        let e = engine_with(120.0, 132.0, 0.0); // 10 % apart
        let p = plan_mix(&e, 0, 1, 16.0, true);
        let lead = p.lead_tempo.expect("outgoing should ramp");
        assert!((lead - 132.0 / 120.0).abs() < 1e-9, "outgoing speeds up all the way to 132");
        // The mix runs at the incoming track's own tempo: 16 s at 132 BPM -> 8 bars.
        assert!((p.secs - 8.0 * 240.0 / 132.0).abs() < 1e-6, "{}", p.secs);
        assert!(p.lead_secs >= 8.0 && p.sync);
        // Half time counts as close: 174 into 88 ramps to 176, not to 88.
        let e = engine_with(174.0, 88.0, 0.0);
        let p = plan_mix(&e, 0, 1, 8.0, true);
        assert!(p.sync && (p.lead_tempo.unwrap() - 176.0 / 174.0).abs() < 1e-9);
    }

    #[test]
    fn mix_on_cue_uses_the_cues_as_way_out_and_in() {
        let e = engine_with(120.0, 120.0, 0.0);
        let mut p = plan_mix(&e, 0, 1, 16.0, true);
        apply_cues(&mut p, &e, 0, Some(61.5), Some(12.5), 2);
        assert_eq!(p.out_at, Some(61.5), "out at the outgoing song's cue, on its beat");
        assert_eq!(p.quantum, 1);
        assert!(p.start_secs == 12.5 && p.from_cue, "in from the incoming song's cue");
        assert_eq!(p.reason, "mixes out at cue 2, comes in from cue 2");
        // A cue already behind the playhead leaves the planned way out alone.
        let mut q = plan_mix(&e, 0, 1, 16.0, true);
        let planned = q.out_at;
        apply_cues(&mut q, &e, 0, Some(-1.0), None, 2);
        assert_eq!(q.out_at, planned);
        assert!(!q.from_cue);
    }

    #[test]
    fn far_apart_tempos_ramp_up_to_a_quarter() {
        // 100 into 120 BPM: the outgoing track ramps 20 % (key-locked) to 120.
        let e = engine_with(100.0, 120.0, 0.0);
        let p = plan_mix(&e, 0, 1, 12.0, true);
        assert!(p.sync && (p.lead_tempo.unwrap() - 1.2).abs() < 1e-9);
        assert_eq!(p.lead_secs, 45.0);
        assert!((p.target_bpm.unwrap() - 120.0).abs() < 1e-9);
        // 100 into 130 is too far even stretched: a short filter fade on the bar.
        let e = engine_with(100.0, 130.0, 0.0);
        let p = plan_mix(&e, 0, 1, 12.0, true);
        assert!(!p.sync && p.lead_tempo.is_none() && p.style == MixStyle::Filter && p.secs <= 6.0 && p.on_beat);
        // Beat-matching off: a plain crossfade of the requested length.
        let p = plan_mix(&e, 0, 1, 12.0, false);
        assert!(p.style == MixStyle::Fade && p.secs == 12.0 && !p.on_beat);
    }

    /// 120 BPM tracks built from (bars, low, overall) energy sections.
    fn structured(a: &[(usize, u8, u8)], b: &[(usize, u8, u8)]) -> Engine {
        use crate::audio::analysis::WAVE_BINS_PER_SEC;
        let mut e = Engine::new(48000);
        for (d, sections) in [(0usize, a), (1, b)] {
            let mut wave = Vec::new();
            for &(bars, low, en) in sections {
                for _ in 0..bars * 2 * WAVE_BINS_PER_SEC {
                    wave.extend_from_slice(&[en, low, en / 2, en / 3]);
                }
            }
            let secs = wave.len() as f64 / 4.0 / WAVE_BINS_PER_SEC as f64;
            let n = (secs * 48000.0) as usize;
            let t = TrackBuffer::new(48000, n, n, Arc::new(AtomicBool::new(false)));
            t.push(&vec![0i16; n * 2]);
            t.finish();
            e.load(d, Arc::new(t), d as u64 + 1);
            e.set_analysis(d, d as u64 + 1, Arc::new(Analysis {
                bpm: Some(120.0), detected_bpm: Some(120.0), detected_offset: 0.0, key: None, onset: vec![], beat_offset: 0.0,
                waveform: wave, intro_start: 0.0, outro_end: secs, partial: false, covered: secs,
            }));
        }
        e
    }

    #[test]
    fn shorter_play_lengths_mix_out_after_an_earlier_section() {
        // Pop shape at 120 BPM (2 s bars): verse, chorus, verse, chorus, bridge, chorus, outro.
        let a = [(16, 120, 110), (16, 240, 230), (16, 120, 110), (16, 240, 230), (16, 120, 110), (16, 240, 230), (16, 110, 100)];
        let b = [(16, 10, 60), (16, 150, 130), (64, 240, 230)];
        let e = structured(&a, &b);
        let plan = |play| plan_mix_with(&e, 0, 1, 16.0, true, MixOpts { play, stems: false });
        let full = plan(PlayLength::Full).out_at.unwrap();
        let medium = plan(PlayLength::Medium).out_at.unwrap();
        let short = plan(PlayLength::Short).out_at.unwrap();
        // Choruses end at 64, 128 and 192 s; the outro starts at 192 s.
        assert_eq!(full, 192.0);
        assert_eq!(medium, 128.0, "after the second chorus");
        assert_eq!(short, 64.0, "after the first chorus");
        assert!(plan(PlayLength::Short).secs <= 16.0 + 1e-9);
    }

    #[test]
    fn varied_play_lengths_spread_and_stay_put() {
        let mut seen = [0usize; 3];
        for a in 1..200u64 {
            let (r, _) = mix_rolls(a, a + 1);
            assert_eq!(mix_rolls(a, a + 1).0, r, "same pairing, same roll");
            match PlayLength::Varied.resolve(r) {
                PlayLength::Short => seen[0] += 1,
                PlayLength::Medium => seen[1] += 1,
                PlayLength::Full => seen[2] += 1,
                PlayLength::Varied => unreachable!(),
            }
        }
        // Mostly full or most of the track; highlights only now and then.
        assert!(seen[0] > 8 && seen[0] < 40 && seen[1] > 45 && seen[2] > 85, "{seen:?}");
    }

    #[test]
    fn stem_blend_hands_vocals_over_without_overlap() {
        use crate::audio::engine::stem_blend;
        let (i0, o0) = stem_blend(0.0);
        assert_eq!((i0[0], i0[2]), (0.0, 0.0), "incoming vocals and bass start muted");
        assert_eq!(o0, [1.0; 4]);
        for k in 0..=100 {
            let (inc, out) = stem_blend(k as f32 / 100.0);
            assert!(inc[0] == 0.0 || out[0] == 0.0, "vocals overlap at {k}");
        }
        let (i1, o1) = stem_blend(1.0);
        assert_eq!(i1, [1.0; 4]);
        assert_eq!(o1, [0.0; 4]);
    }

    #[test]
    fn mixes_out_at_the_outro_and_drops_the_next_track_on_time() {
        // Outgoing: full energy until a 24-bar outro at bar 96 (192 s).
        let a = [(8, 120, 110), (88, 240, 230), (24, 110, 100)];
        // Incoming: 16 beatless bars, 16 with kick, drop at bar 32 (64 s).
        let b = [(16, 10, 60), (16, 150, 130), (64, 240, 230)];
        let e = structured(&a, &b);
        let p = plan_mix(&e, 0, 1, 16.0, true);
        assert_eq!(p.out_at, Some(192.0), "{p:?}");
        // 16 s ~ 8 bars of 2 s: the incoming starts 8 bars before its drop.
        assert!((p.secs - 16.0).abs() < 1e-9);
        assert!((p.start_secs - 48.0).abs() < 1e-9, "{}", p.start_secs);
        assert_eq!(p.quantum, 4);

        // No outro (full energy to the end): hand over on the last phrase that fits.
        let a = [(8, 120, 110), (96, 240, 230)];
        let e = structured(&a, &b);
        let p = plan_mix(&e, 0, 1, 16.0, true);
        let out = p.out_at.unwrap();
        assert!(out + 16.0 <= 208.0 && out >= 208.0 - 32.0 - 16.0, "{out}");
        assert_eq!((out / 2.0) % 8.0, 0.0, "on a phrase line");
    }
}
