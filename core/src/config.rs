//! Persistent app files: session + settings in the config dir, download index in the data dir.

use std::path::PathBuf;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

static APP_ID: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// Run under another name (own settings, data, downloads folder and media-player name), so a
/// test or preview build never touches the installed Blackbird's files. Call before anything else.
pub fn set_app_id(id: &'static str) {
    let _ = APP_ID.set(id);
}

/// "blackbird" normally.
pub fn app_id() -> &'static str {
    APP_ID.get().copied().unwrap_or("blackbird")
}

/// How the app names itself to the audio system ("Blackbird", or "Blackbird (<id>)" under another id).
pub fn app_label() -> String {
    match app_id() {
        "blackbird" => "Blackbird".into(),
        id => format!("Blackbird ({id})"),
    }
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join(app_id())
}

pub fn data_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join(app_id())
}

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(|| PathBuf::from(".")).join(app_id())
}

pub fn music_dir() -> PathBuf {
    dirs::audio_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Music")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join(if app_id() == "blackbird" { "Blackbird".to_string() } else { format!("Blackbird ({})", app_id()) })
}

/// Blackbird was called Skylark, and Deckify before that: move the old folders to the new
/// names the first time Blackbird runs (settings and login, the library caches, the browser
/// storage the old UI kept, and downloads, whose index is updated to their new place).
/// Anything already under the new name stays.
pub fn migrate_old_names() {
    if app_id() != "blackbird" {
        return;
    }
    let mv = |from: Option<PathBuf>, to: Option<PathBuf>| -> bool {
        let (Some(from), Some(to)) = (from, to) else { return false };
        if !from.exists() || to.exists() {
            return false;
        }
        match std::fs::rename(&from, &to) {
            Ok(()) => {
                eprintln!("moved {} to {}", from.display(), to.display());
                true
            }
            Err(e) => {
                eprintln!("couldn't move {} to {}: {e}", from.display(), to.display());
                false
            }
        }
    };
    let join = |d: Option<PathBuf>, n: &str| d.map(|d| d.join(n));
    let music = dirs::audio_dir().or_else(|| dirs::home_dir().map(|h| h.join("Music")));
    // Newest name first: if both are there, Skylark's are the ones in use.
    for (id, name) in [("skylark", "Skylark"), ("deckify", "Deckify")] {
        mv(join(dirs::config_dir(), id), join(dirs::config_dir(), "blackbird"));
        mv(join(dirs::data_dir(), id), join(dirs::data_dir(), "blackbird"));
        mv(join(dirs::cache_dir(), id), join(dirs::cache_dir(), "blackbird"));
        for base in [dirs::data_dir(), dirs::cache_dir(), dirs::config_dir(), dirs::data_local_dir()] {
            mv(join(base.clone(), &format!("dev.{id}.app")), join(base, "dev.blackbird.app"));
        }
        mv(join(music.clone(), &format!("{name} Recordings")), join(music.clone(), "Blackbird Recordings"));
        let (old_music, new_music) = (join(music.clone(), name), join(music.clone(), "Blackbird"));
        if mv(old_music.clone(), new_music.clone()) {
            // The download index holds full paths: point them at the new folder.
            let index = data_dir().join("downloads.json");
            if let (Ok(text), Some(old), Some(new)) = (std::fs::read_to_string(&index), old_music, new_music) {
                let esc = |p: PathBuf| serde_json::to_string(&p.display().to_string()).unwrap_or_default().trim_matches('"').to_string();
                let _ = std::fs::write(&index, text.replace(&esc(old), &esc(new)));
            }
        }
    }
}

pub fn load<T: DeserializeOwned>(path: &PathBuf) -> Option<T> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn save<T: Serialize>(path: &PathBuf, value: &T) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

/// Sampler pads: their samples (WAV) and settings (pads.json).
pub fn pads_dir() -> PathBuf {
    data_dir().join("pads")
}

pub fn session_path() -> PathBuf {
    config_dir().join("session.json")
}

/// Per-song hot cues: { song id: [secs or null; 8] }.
pub fn hotcues_path() -> PathBuf {
    config_dir().join("hotcues.json")
}

/// Measured loudness per song id (so each track is analysed once).
pub fn loudness_path() -> PathBuf {
    data_dir().join("loudness.json")
}

/// Per-song beat grids edited by hand: { song id: [bpm, first-beat secs] }.
pub fn grids_path() -> PathBuf {
    config_dir().join("grids.json")
}

/// Per-song BPM corrections: { song id: bpm }.
pub fn bpm_overrides_path() -> PathBuf {
    config_dir().join("bpm.json")
}

/// Cached detection results per song id (BPM, first beat, key) so a track that
/// has been analysed once gets its beat grid the moment it loads.
pub fn track_info_path() -> PathBuf {
    data_dir().join("trackinfo.json")
}

/// What was playing, deck positions and mixer settings (saved every few seconds).
pub fn resume_path() -> PathBuf {
    config_dir().join("resume.json")
}

/// The play queue (saved when it changes).
pub fn queue_path() -> PathBuf {
    config_dir().join("queue.json")
}

pub fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub crossfade: f32,
    pub sync_mix: bool,
    pub volume: f32,
    pub repeat: String,
    /// DJ mode: run BPM/waveform analysis and show the decks. Off = lean listening mode.
    pub dj_mode: bool,
    pub eq: EqSettings,
    /// When another app starts playing media: "pause" | "duck" | "ignore".
    pub other_media: String,
    /// Pause other media players when Blackbird starts playing.
    pub pause_others: bool,
    /// Keep the session from idling (screen blank/lock) while music plays.
    pub inhibit_idle: bool,
    /// Loudness normalisation: "off" | "track" | "album".
    pub normalize: String,
    /// Ease a mixed-in track back to its own BPM after the transition.
    pub restore_tempo: bool,
    /// Auto DJ keeps going past the end of the queue with similar songs.
    pub radio: bool,
    /// Re-send the current song's details to a Cast speaker when the track changes
    /// (it re-buffers, cutting off transitions it hasn't played yet).
    /// Cast a now-playing video to TVs (sound only to speakers).
    pub cast_video: bool,
    /// TV video shows the visualiser (the full-screen one's look) instead of the now-playing page.
    pub cast_viz: bool,
    /// DJ mode: separate stems for every track that lands on a deck, in the background.
    pub stems_auto: bool,
    /// Separations to run side by side: 0 = automatic (one in the background, two for ones
    /// you ask for when there's memory), otherwise exactly this many for all of them.
    pub stems_parallel: u32,
    /// Stem model: "auto" (the fast one where the full one can't keep up), "full" (HTDemucs)
    /// or "fast" (Spleeter).
    pub stems_model: String,
    /// Casting favours smooth playback (bigger head start) over low latency.
    pub cast_smooth: bool,
    /// Sharing was on when the app last closed: start it again.
    pub share_on: bool,
    /// How much of each track Auto DJ plays before mixing out: "full" (to the outro),
    /// "medium" (after the second big section), "short" (after the first) or "varied"
    /// (a different one each track).
    pub mix_play: String,
    /// Auto DJ blends on separated stems when both tracks have them.
    pub mix_stems: bool,
    /// Auto DJ plays live recordings (false: it skips them, and radio doesn't add them).
    pub mix_live: bool,
    /// Run stem separation and beat tracking on the GPU when there's one (else the CPU).
    pub use_gpu: bool,
    /// Mix on hot cue N (1-8; 0 = off): songs mix out at their cue N, and the next one comes
    /// in from its cue N.
    pub mix_cue: u8,
    /// Streaming: "auto" (original on a fast link, an MP3 transcode on a slow one),
    /// "original", or a bitrate the server transcodes to ("320", "192", "128", "64").
    pub stream_quality: String,
    /// What downloads are saved as: "original" or a bitrate (MP3).
    pub download_quality: String,
    /// Offline mode: play only what's downloaded, never touch the network for audio.
    pub offline_mode: bool,
    /// Hi-res output: open the sound output at each track's own sample rate (and let
    /// PipeWire switch to it) instead of resampling everything to the device's default.
    pub hires_out: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct EqSettings {
    pub enabled: bool,
    pub gains: Vec<f32>,
    pub preamp: f32,
    pub auto_headroom: bool,
    pub preset: String,
}

impl Default for EqSettings {
    fn default() -> Self {
        Self { enabled: false, gains: vec![0.0; 10], preamp: 0.0, auto_headroom: true, preset: "Flat".into() }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self { crossfade: 0.0, sync_mix: true, volume: 0.9, repeat: "off".into(), dj_mode: false, eq: EqSettings::default(), other_media: "pause".into(), pause_others: true, inhibit_idle: true, normalize: "track".into(), restore_tempo: true, radio: true, cast_video: true, cast_viz: false, share_on: false, cast_smooth: false, stems_auto: false, stems_parallel: 0, stems_model: "auto".into(), mix_play: "varied".into(), mix_stems: true, mix_live: true, use_gpu: true, mix_cue: 0, stream_quality: "auto".into(), download_quality: "original".into(), offline_mode: false, hires_out: false }
    }
}
