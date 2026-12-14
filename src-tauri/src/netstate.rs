//! Is the server reachable, and how fast is the connection to it? Feeds offline mode (play
//! what's downloaded, don't try the network) and Auto stream quality (ask the server to
//! transcode when the link can't keep up with the original files).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

/// Transcoding steps the server is asked for (MP3, which every server can make and every
/// platform decodes), kbps.
pub const TIERS: [u32; 4] = [320, 192, 128, 64];

/// A throughput measurement older than this doesn't count (the connection may have changed).
const FRESH: Duration = Duration::from_secs(10 * 60);

struct State {
    /// Server answered recently (false after a failed connection that a ping confirmed).
    online: AtomicBool,
    /// You switched to offline mode: no streaming, downloads wait.
    forced: AtomicBool,
    /// A request couldn't connect: check with a ping.
    suspect: AtomicBool,
    /// Smoothed download speed (kbit/s) and when it was last measured.
    speed: Mutex<Option<(f64, Instant)>>,
    /// The "skipping songs that aren't downloaded" notice was shown for this offline spell.
    skip_noted: AtomicBool,
    app: OnceLock<AppHandle>,
}

static NET: LazyLock<State> = LazyLock::new(|| State {
    online: AtomicBool::new(true),
    forced: AtomicBool::new(false),
    suspect: AtomicBool::new(false),
    speed: Mutex::new(None),
    skip_noted: AtomicBool::new(false),
    app: OnceLock::new(),
});

#[derive(Clone, Serialize)]
pub struct NetView {
    /// Can't reach the server (or offline mode is on).
    pub offline: bool,
    /// Offline because you turned offline mode on.
    pub forced: bool,
    /// Measured speed to the server, kbit/s (None: not measured lately).
    pub kbps: Option<f64>,
}

pub fn view() -> NetView {
    NetView { offline: is_offline(), forced: NET.forced.load(Ordering::Relaxed), kbps: kbps() }
}

fn emit() {
    if let Some(app) = NET.app.get() {
        let _ = app.emit("network", view());
    }
}

pub fn is_offline() -> bool {
    NET.forced.load(Ordering::Relaxed) || !NET.online.load(Ordering::Relaxed)
}

pub fn set_forced(on: bool) {
    NET.forced.store(on, Ordering::Relaxed);
    if !on {
        // Check the connection again straight away.
        NET.suspect.store(true, Ordering::Relaxed);
    }
    NET.skip_noted.store(false, Ordering::Relaxed);
    emit();
}

fn set_online(on: bool) {
    if NET.online.swap(on, Ordering::Relaxed) != on {
        NET.skip_noted.store(false, Ordering::Relaxed);
        eprintln!("server {}", if on { "reachable again" } else { "unreachable: offline" });
        emit();
        if on {
            if let Some(f) = ON_ONLINE.get() {
                f();
            }
        }
    }
}

/// Called when the server can be reached again (songs skipped while offline can play).
static ON_ONLINE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// A request to the server worked.
pub fn report_ok() {
    if !NET.online.load(Ordering::Relaxed) {
        set_online(true);
    }
}

/// Was this error the server being unreachable (rather than it answering with an error)?
pub fn is_unreachable(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<reqwest::Error>().is_some_and(|r| r.is_connect() || (r.is_timeout() && !r.is_body()))
            || c.downcast_ref::<std::io::Error>().is_some_and(|io| matches!(io.kind(), std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NetworkUnreachable | std::io::ErrorKind::HostUnreachable | std::io::ErrorKind::TimedOut))
    })
}

/// A request failed: if it couldn't reach the server, have the watcher confirm with a ping.
pub fn report_err(e: &anyhow::Error) {
    if is_unreachable(e) {
        NET.suspect.store(true, Ordering::Relaxed);
    }
}

/// Something went wrong mid-transfer: check the server is still there.
pub fn suspect() {
    NET.suspect.store(true, Ordering::Relaxed);
}

/// Note a transfer: `bytes` arrived in `secs` (from the first byte to the last).
pub fn record_throughput(bytes: u64, secs: f64) {
    // Small transfers mostly measure latency.
    if bytes < 256 * 1024 || secs < 0.05 {
        return;
    }
    let sample = bytes as f64 * 8.0 / 1000.0 / secs;
    {
        let mut s = NET.speed.lock();
        let v = match *s {
            // Recent measurements count most; an old one is replaced outright.
            Some((old, at)) if at.elapsed() < FRESH => old * 0.6 + sample * 0.4,
            _ => sample,
        };
        *s = Some((v, Instant::now()));
    }
    report_ok();
}

/// A quick timing of a stream's first second (less reliable than a whole transfer: it's
/// replaced by the next full measurement).
pub fn note_probe(kbps: f64) {
    *NET.speed.lock() = Some((kbps, Instant::now()));
    report_ok();
}

/// Measured speed (kbit/s), if there's a recent measurement.
pub fn kbps() -> Option<f64> {
    NET.speed.lock().filter(|(_, at)| at.elapsed() < FRESH).map(|(v, _)| v)
}

/// The song's own bitrate (kbps), from the server's info or guessed from its format.
pub fn song_kbps(song: &crate::player::Song) -> u32 {
    let tagged = song.extra.get("bitRate").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    if tagged > 0 {
        return tagged;
    }
    match song.suffix.as_deref().map(str::to_ascii_lowercase).as_deref() {
        Some("flac" | "alac" | "wav" | "aiff" | "aif" | "ape" | "wv" | "dsf") => 1000,
        Some("m4a" | "aac" | "ogg" | "opus") => 256,
        _ => 320,
    }
}

/// A lossy file at or under `kbps` gains nothing from being transcoded to `kbps`.
pub fn worth_transcoding(song: &crate::player::Song, kbps: u32) -> bool {
    song_kbps(song) > kbps + 16
}

/// What a "quality" setting asks the server for: None = the original file, Some(kbps) = MP3
/// at that bitrate. "auto" decides from the measured speed (None until there's a measurement:
/// the caller probes).
pub fn resolve(setting: &str, song: &crate::player::Song) -> Option<u32> {
    let want = match setting {
        "auto" => auto_kbps(song, kbps()?)?,
        s => s.parse::<u32>().ok()?,
    };
    worth_transcoding(song, want).then_some(want)
}

/// With hi-res output on, hi-res files (above 48 kHz or 16 bits) stream as the original
/// whenever the link fetches 1.5x faster than playback (rather than 3x): an MP3 of them would
/// throw away exactly what that setting is for.
pub static PREFER_HIRES: AtomicBool = AtomicBool::new(false);

pub fn is_hires(song: &crate::player::Song) -> bool {
    let n = |k: &str| song.extra.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
    n("samplingRate") > 48_000 || n("bitDepth") > 16
}

/// How much faster than playback the link must fetch for Auto to stream the original.
pub fn headroom(song: &crate::player::Song) -> f64 {
    if PREFER_HIRES.load(Ordering::Relaxed) && is_hires(song) {
        1.5
    } else {
        3.0
    }
}

/// Auto quality for a measured speed: the original when the link fetches it at least 3x faster
/// than it plays (the whole song loads ahead, and the next one preloads, without stalling);
/// otherwise the best MP3 step the link fetches at 3x; the lowest one as a last resort.
pub fn auto_kbps(song: &crate::player::Song, link_kbps: f64) -> Option<u32> {
    if link_kbps >= song_kbps(song) as f64 * headroom(song) {
        return None;
    }
    Some(TIERS.iter().copied().find(|&t| link_kbps >= t as f64 * 3.0).unwrap_or(TIERS[TIERS.len() - 1]))
}

/// Once per offline spell: true the first time a song is skipped for not being downloaded.
pub fn first_skip_notice() -> bool {
    !NET.skip_noted.swap(true, Ordering::Relaxed)
}

/// Keep `online` true to life: ping the server when a request failed to connect, and every
/// few seconds while it's unreachable, so playback and downloads pick up again on their own.
pub fn spawn_watcher(app: AppHandle, forced: bool, api: Arc<dyn Fn() -> Option<crate::subsonic::Subsonic> + Send + Sync>, on_online: Box<dyn Fn() + Send + Sync>) {
    let _ = NET.app.set(app);
    let _ = ON_ONLINE.set(on_online);
    NET.forced.store(forced, Ordering::Relaxed);
    // Check at startup (opened on a plane: offline straight away).
    NET.suspect.store(true, Ordering::Relaxed);
    std::thread::Builder::new()
        .name("net-watch".into())
        .spawn(move || {
            let mut last_check = Instant::now() - Duration::from_secs(60);
            loop {
                std::thread::sleep(Duration::from_millis(500));
                if NET.forced.load(Ordering::Relaxed) {
                    continue;
                }
                let offline = !NET.online.load(Ordering::Relaxed);
                let due = NET.suspect.swap(false, Ordering::Relaxed) || (offline && last_check.elapsed() > Duration::from_secs(8));
                if !due {
                    continue;
                }
                last_check = Instant::now();
                let Some(api) = api() else { continue };
                // On Tauri's runtime: the HTTP client's pooled connections live there.
                let t = Instant::now();
                let ok = tauri::async_runtime::block_on(async move { tokio::time::timeout(Duration::from_secs(6), api.ping()).await });
                let rtt = t.elapsed().as_secs_f64();
                match ok {
                    Ok(Ok(())) => {
                        set_online(true);
                        // A second-long answer to a tiny request is a slow link (in-flight Wi-Fi,
                        // a weak signal): until something is measured, Auto starts small rather
                        // than timing the original first.
                        if rtt >= 1.0 && kbps().is_none() {
                            note_probe(if rtt >= 2.5 { 150.0 } else { 400.0 });
                        }
                    }
                    // Reached it, but it said no (signed out?): that's not offline.
                    Ok(Err(e)) if !is_unreachable(&e) => set_online(true),
                    _ => set_online(false),
                }
            }
        })
        .expect("spawn net watcher");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(suffix: &str, kbps: u64) -> crate::player::Song {
        let mut extra = serde_json::Map::new();
        if kbps > 0 {
            extra.insert("bitRate".into(), kbps.into());
        }
        crate::player::Song { id: "x".into(), title: "t".into(), artist: None, album: None, duration: Some(200.0), suffix: Some(suffix.into()), extra }
    }

    #[test]
    fn auto_picks_original_on_fast_links() {
        assert_eq!(auto_kbps(&song("flac", 900), 50_000.0), None);
        assert_eq!(auto_kbps(&song("mp3", 320), 1_000.0), None);
    }

    #[test]
    fn auto_steps_down_on_slow_links() {
        assert_eq!(auto_kbps(&song("flac", 900), 1_500.0), Some(320));
        assert_eq!(auto_kbps(&song("flac", 900), 700.0), Some(192));
        assert_eq!(auto_kbps(&song("flac", 900), 400.0), Some(128));
        assert_eq!(auto_kbps(&song("flac", 900), 100.0), Some(64));
    }

    #[test]
    fn never_upscales() {
        let s = song("mp3", 192);
        assert!(!worth_transcoding(&s, 192));
        assert!(!worth_transcoding(&s, 320));
        assert!(worth_transcoding(&s, 128));
        assert_eq!(resolve("320", &s), None);
        assert_eq!(resolve("128", &s), Some(128));
        assert_eq!(resolve("original", &s), None);
        // Unknown bitrate: a FLAC is assumed lossless-sized.
        assert_eq!(resolve("192", &song("flac", 0)), Some(192));
    }
}
