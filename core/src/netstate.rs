//! Is the server reachable, and how fast is the connection to it? Feeds offline mode (play
//! what's downloaded, don't try the network) and Auto stream quality (ask the server to
//! transcode when the link can't keep up with the original files).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Serialize;
use crate::host::{AppHandle, Emitter};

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
    /// Smoothed download speed (kbit/s), when it was last measured, and whether it's only a
    /// rough guess (a quick timing, or a transfer that only shows the link is at least this
    /// fast): a guess gives way to the next real measurement outright.
    speed: Mutex<Option<(f64, Instant, bool)>>,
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
    NetView { offline: is_offline(), forced: NET.forced.load(Ordering::Relaxed), kbps: kbps_hint() }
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

/// Fold a speed sample into the estimate. `at_least`: the transfer was held back by something
/// other than the link (the server transcoding, a download writing to disk), so it only shows
/// the link is at least this fast: it can raise the estimate, never lower it.
fn fold(sample: f64, at_least: bool) {
    {
        let mut s = NET.speed.lock();
        let cur = s.filter(|x| x.1.elapsed() < FRESH);
        let next = match (cur, at_least) {
            // Recent measurements count most; an old one is replaced outright.
            (Some((old, _, false)), false) => (old * 0.6 + sample * 0.4, false),
            (Some((old, _, false)), true) if sample > old => (old * 0.5 + sample * 0.5, false),
            (Some((old, _, true)), true) if sample <= old => return,
            (Some((_, _, false)), true) => return,
            // A guess (or nothing): replaced. A lower bound alone stays a guess.
            (_, lb) => (sample, lb),
        };
        *s = Some((next.0, Instant::now(), next.1));
    }
    report_ok();
}

/// Note a transfer that only shows the link is at least this fast: `bytes` arrived in `secs`
/// but something else may have set the pace (see `fold`).
pub fn record_throughput(bytes: u64, secs: f64) {
    // Small transfers mostly measure latency.
    if bytes < 256 * 1024 || secs < 0.05 {
        return;
    }
    fold(bytes as f64 * 8.0 / 1000.0 / secs, true);
}

/// The link's speed, measured across every original-file stream together: bytes over the time
/// at least one was running. Two at once (a deck loading while the next songs are fetched)
/// share the link, so timing each alone would make it look slower than it is.
struct Meter {
    active: usize,
    bytes: u64,
    busy: f64,
    since: Option<Instant>,
}

static METER: Mutex<Meter> = Mutex::new(Meter { active: 0, bytes: 0, busy: 0.0, since: None });

/// One transfer the meter is timing (see `Meter`); it stops counting when dropped.
pub struct Metered(());

/// Start timing a transfer that runs as fast as the link allows (an original file).
pub fn metered() -> Metered {
    let mut m = METER.lock();
    if m.active == 0 {
        m.since = Some(Instant::now());
    }
    m.active += 1;
    Metered(())
}

impl Meter {
    fn busy_now(&self) -> f64 {
        self.busy + self.since.map_or(0.0, |s| s.elapsed().as_secs_f64())
    }

    /// A sample once there's enough to go on; the count starts again.
    fn take(&mut self, min_secs: f64, min_bytes: u64) -> Option<f64> {
        let busy = self.busy_now();
        if busy < min_secs || self.bytes < min_bytes {
            return None;
        }
        let k = self.bytes as f64 * 8.0 / 1000.0 / busy;
        self.bytes = 0;
        self.busy = 0.0;
        self.since = (self.active > 0).then(Instant::now);
        Some(k)
    }
}

impl Metered {
    pub fn add(&self, n: u64) {
        let sample = {
            let mut m = METER.lock();
            m.bytes += n;
            m.take(3.0, 512 * 1024)
        };
        if let Some(k) = sample {
            fold(k, false);
        }
    }
}

impl Drop for Metered {
    fn drop(&mut self) {
        let sample = {
            let mut m = METER.lock();
            m.active -= 1;
            if m.active == 0 {
                if let Some(s) = m.since.take() {
                    m.busy += s.elapsed().as_secs_f64();
                }
                // A fast link finishes a file in well under the usual 3 s window.
                m.take(0.5, 2 << 20)
            } else {
                None
            }
        };
        if let Some(k) = sample {
            fold(k, false);
        }
    }
}

/// A quick timing of a stream's first seconds: a guess, replaced by the next full measurement.
/// It never overrides a real measurement.
pub fn note_probe(kbps: f64) {
    {
        let mut s = NET.speed.lock();
        if s.is_some_and(|x| !x.2 && x.1.elapsed() < FRESH) {
            return;
        }
        *s = Some((kbps, Instant::now(), true));
    }
    report_ok();
}

/// Measured speed (kbit/s), if there's a recent real measurement (not just a guess).
pub fn kbps() -> Option<f64> {
    NET.speed.lock().filter(|x| x.1.elapsed() < FRESH && !x.2).map(|x| x.0)
}

/// The best idea of the speed there is: a real measurement, or failing that a guess.
pub fn kbps_hint() -> Option<f64> {
    NET.speed.lock().filter(|x| x.1.elapsed() < FRESH).map(|x| x.0)
}

/// Should Auto time the start of this song's original before deciding? Only when nothing
/// says yet whether the link can carry it: no measurement, and no guess fast enough.
pub fn needs_probe(song: &crate::player::Song) -> bool {
    kbps().is_none() && worth_transcoding(song, TIERS[0]) && kbps_hint().is_none_or(|k| auto_kbps(song, k).is_some())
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

/// How much faster than playback the link must fetch for Auto to stream the original. The
/// player fetches the next few songs while one plays, so a song only has to arrive a little
/// faster than it plays to stay ahead; hi-res with hi-res output on gets the least margin.
pub fn headroom(song: &crate::player::Song) -> f64 {
    if PREFER_HIRES.load(Ordering::Relaxed) && is_hires(song) {
        1.25
    } else {
        1.5
    }
}

/// While an album plays as originals, its next songs stay originals unless the link falls
/// below this much faster than playback: one slow measurement mid-album shouldn't switch it
/// to MP3 partway through.
const ALBUM_HOLD: f64 = 1.1;

/// The album last streamed as the original, and when.
static ORIGINAL_ALBUM: Mutex<Option<(String, Instant)>> = Mutex::new(None);

fn album_of(song: &crate::player::Song) -> Option<&str> {
    song.extra.get("albumId").and_then(|v| v.as_str()).filter(|a| !a.is_empty())
}

/// A song is streaming as the original file (see `ALBUM_HOLD`).
pub fn note_original(song: &crate::player::Song) {
    if let Some(a) = album_of(song) {
        *ORIGINAL_ALBUM.lock() = Some((a.to_string(), Instant::now()));
    }
}

fn album_held(song: &crate::player::Song) -> bool {
    let held = ORIGINAL_ALBUM.lock();
    matches!((&*held, album_of(song)), (Some((a, at)), Some(b)) if a == b && at.elapsed() < Duration::from_secs(30 * 60))
}

/// Auto quality for a measured speed: the original when the link fetches it fast enough to
/// stay ahead of playback (see `headroom`, `ALBUM_HOLD`); otherwise the best MP3 step the link
/// fetches with the same margin; the lowest one as a last resort.
pub fn auto_kbps(song: &crate::player::Song, link_kbps: f64) -> Option<u32> {
    let need = song_kbps(song) as f64;
    let margin = if album_held(song) { ALBUM_HOLD.min(headroom(song)) } else { headroom(song) };
    if link_kbps >= need * margin {
        return None;
    }
    Some(TIERS.iter().copied().find(|&t| link_kbps >= t as f64 * 1.5).unwrap_or(TIERS[TIERS.len() - 1]))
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
                let ok = crate::host::async_runtime::block_on(async move { tokio::time::timeout(Duration::from_secs(6), api.ping()).await });
                match ok {
                    // A slow answer isn't taken as a slow link: a server waking its disks or a
                    // cold start answers slowly too, and guessing low from that streamed MP3s
                    // on fast connections. Auto times the first stream instead.
                    Ok(Ok(())) => set_online(true),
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
        // The original needs 1.5x its bitrate (the queue is fetched ahead).
        assert_eq!(auto_kbps(&song("flac", 900), 1_400.0), None);
        assert_eq!(auto_kbps(&song("flac", 900), 1_300.0), Some(320));
        assert_eq!(auto_kbps(&song("flac", 900), 400.0), Some(192));
        assert_eq!(auto_kbps(&song("flac", 900), 250.0), Some(128));
        assert_eq!(auto_kbps(&song("flac", 900), 100.0), Some(64));
    }

    #[test]
    fn an_album_playing_as_originals_stays_that_way() {
        let mut a = song("flac", 3_000);
        a.extra.insert("albumId".into(), "hold-test".into());
        // 3500 kbps is under 1.5x a 3000 kbps hi-res FLAC...
        assert_eq!(auto_kbps(&a, 3_500.0), Some(320));
        // ...but once the album is playing as originals, a dip that still keeps up holds it.
        note_original(&a);
        assert_eq!(auto_kbps(&a, 3_500.0), None);
        // A link that can't keep up still steps down.
        assert_eq!(auto_kbps(&a, 2_500.0), Some(320));
        // Another album isn't held.
        let mut b = a.clone();
        b.extra.insert("albumId".into(), "other".into());
        assert_eq!(auto_kbps(&b, 3_500.0), Some(320));
    }

    #[test]
    fn speed_estimate() {
        *NET.speed.lock() = None;
        // A transcode only shows the link is at least this fast: a guess.
        fold(2_000.0, true);
        assert_eq!(kbps(), None);
        assert_eq!(kbps_hint(), Some(2_000.0));
        // A real measurement replaces a guess outright.
        fold(40_000.0, false);
        assert_eq!(kbps(), Some(40_000.0));
        // A slow transcode can't drag it down; a faster one lifts it.
        fold(1_000.0, true);
        assert_eq!(kbps(), Some(40_000.0));
        // A quick probe doesn't override it either.
        note_probe(500.0);
        assert_eq!(kbps(), Some(40_000.0));
        // Real measurements blend.
        fold(20_000.0, false);
        assert_eq!(kbps(), Some(32_000.0));
        *NET.speed.lock() = None;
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
