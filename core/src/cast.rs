//! Cast the live mix to a Chromecast / Google Cast speaker on the network.
//!
//! Discovery is mDNS (`_googlecast._tcp`). Control is a small Cast v2 client:
//! TLS to port 8009 (the devices use self-signed certs), length-prefixed
//! protobuf `CastMessage`s with JSON payloads. We launch the Default Media
//! Receiver and point it at our live stream (`/live.wav` or `/live.mp3`), so the speaker plays the
//! exact mix (DJ transitions, EQ, FX) rather than individual songs.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use crate::host::Emitter;

use crate::player::Core;

const DEFAULT_MEDIA_RECEIVER: &str = "CC1AD845";
pub(crate) const NS_CONN: &str = "urn:x-cast:com.google.cast.tp.connection";
pub(crate) const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
pub(crate) const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
const NS_MEDIA: &str = "urn:x-cast:com.google.cast.media";
const SENDER: &str = "sender-blackbird";

#[derive(Clone, Debug, Serialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub model: String,
    pub host: String,
    pub port: u16,
    /// Has a screen (a TV or Chromecast, not a speaker): it gets video.
    pub video: bool,
    /// IPv6 link-local addresses need the interface they were seen on.
    #[serde(skip)]
    pub scope: u32,
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct CastStatus {
    /// "idle" | "connecting" | "playing" | "error"
    pub state: String,
    pub device: Option<Device>,
    pub error: Option<String>,
    pub volume: f32,
    pub mute_local: bool,
    /// How far behind live the speaker is playing (seconds), once measured.
    pub lag: Option<f32>,
    /// How much of that it has fallen behind since the stream started on it (seconds):
    /// the delay it began with is its own buffering, what's added since is stalls.
    pub drift: Option<f32>,
    /// Sending video (to a TV) rather than sound only.
    pub video: bool,
    /// Why it's sound only when video was wanted (e.g. no ffmpeg).
    pub note: Option<String>,
}

/// How the mix is sent to the speaker.
struct Mode {
    path: &'static str,
    mime: &'static str,
    /// Head start: seconds of audio handed over at once.
    backlog: f32,
    /// How much may queue up for the speaker before audio is skipped (seconds).
    max_lag: f32,
}

/// A Cast device doesn't start playing until it has taken in a fixed amount of data
/// (about 350 KB on Google's own), and a live stream only arrives as fast as it's made. So
/// the format decides how far behind live the speaker runs: that's 10-11 s of 256 kbit/s
/// MP3 (measured: a Google TV Streamer sat 10.5 s behind) but under 2 s of uncompressed
/// audio. Low latency therefore sends WAV, with a head start that fills the device at once.
const LOW_LATENCY: Mode = Mode { path: "/live.wav", mime: "audio/wav", backlog: 2.0, max_lag: 4.0 };
/// TVs (Google TV, Android TV) don't count bytes: their player wants about 6 s of sound in hand
/// and, if it runs dry right after starting, stops to rebuffer 5 s. Measured on a Google TV
/// Streamer (2026-12-05): any format or rate with a 0.5-4 s head start played for a moment,
/// buffered 4-6 s and settled about 7.6 s behind; a 6 s head start played at once, with no
/// stall, 6.3 s behind. So TVs get the 6 s up front.
const LOW_LATENCY_TV: Mode = Mode { path: "/live.wav", mime: "audio/wav", backlog: 6.0, max_lag: 9.0 };
/// A fifth of the bandwidth and a cushion of several seconds: for Wi-Fi that can't carry
/// 1.5 Mbit/s steadily.
const SMOOTH: Mode = Mode { path: "/live.mp3", mime: "audio/mpeg", backlog: 4.0, max_lag: 8.0 };
/// Low latency mode jumps the speaker back to live when it has fallen this much further
/// behind than it started (seconds)...
const RESYNC_DRIFT: f32 = 4.0;
/// ...but not more often than this, and not around a transition (a reload is a gap in the
/// sound, and the speaker drops what it had buffered).
const RESYNC_EVERY: Duration = Duration::from_secs(60);
const RESYNC_CLEAR_OF_MIX: Duration = Duration::from_secs(20);

pub(crate) enum Ctl {
    Volume(f32),
    /// Switch between video and sound only while casting.
    Video(bool),
    Resync,
    Stop,
}

#[derive(Default)]
pub struct Cast {
    pub devices: Mutex<Vec<Device>>,
    status: Mutex<CastStatus>,
    ctl: Mutex<Option<Sender<Ctl>>>,
}

impl Cast {
    pub fn status(&self) -> CastStatus {
        let mut s = self.status.lock().clone();
        if s.state.is_empty() {
            s.state = "idle".into();
        }
        s
    }
}

pub(crate) fn set_status(core: &Core, f: impl FnOnce(&mut CastStatus)) {
    let s = {
        let mut s = core.cast.status.lock();
        f(&mut s);
        s.clone()
    };
    let _ = core.app.emit("cast", s);
}

/// Browse for Cast devices for `wait`, plus the speakers of Music Assistant if you've signed in
/// to it, merging into the known list.
pub fn discover(core: &Core, wait: Duration) -> anyhow::Result<Vec<Device>> {
    use mdns_sd::{ServiceDaemon, ServiceEvent};
    let ma = std::thread::spawn(crate::ma::players);
    let mdns = ServiceDaemon::new().context("mDNS unavailable")?;
    let rx = mdns.browse("_googlecast._tcp.local.").context("mDNS browse failed")?;
    let end = Instant::now() + wait;
    let mut found: Vec<Device> = Vec::new();
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let txt = |k: &str| info.get_property_val_str(k).map(str::to_string);
                // Prefer IPv4; a speaker may first answer with only an IPv6 link-local address.
                let addrs = info.get_addresses();
                let pick = addrs.iter().find(|a| matches!(a, mdns_sd::ScopedIp::V4(_))).or_else(|| addrs.iter().next());
                let Some((host, scope)) = pick.map(|a| match a {
                    mdns_sd::ScopedIp::V6(v6) => (v6.addr().to_string(), v6.scope_id().index),
                    other => (other.to_ip_addr().to_string(), 0),
                }) else {
                    continue;
                };
                let id = txt("id").unwrap_or_else(|| info.get_fullname().to_string());
                let name = txt("fn").unwrap_or_else(|| info.get_fullname().split('.').next().unwrap_or("Cast device").to_string());
                // "ca" is a capability bitmask; bit 0 is video out.
                let video = txt("ca").and_then(|c| c.parse::<u32>().ok()).is_some_and(|c| c & 1 != 0);
                let d = Device { id, name, model: txt("md").unwrap_or_default(), host, port: info.get_port(), video, scope };
                match found.iter_mut().find(|f| f.id == d.id) {
                    // Upgrade an IPv6-only entry once its IPv4 address turns up.
                    Some(f) if f.host.contains(':') && !d.host.contains(':') => *f = d,
                    Some(_) => {}
                    None => found.push(d),
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = mdns.shutdown();
    found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    match ma.join() {
        Ok(Ok(players)) => found.extend(players),
        _ => {} // the reason shows with the Music Assistant sign-in
    }
    *core.cast.devices.lock() = found.clone();
    Ok(found)
}

/// Counts cast sessions, so one that's ending doesn't undo what a newer one set up.
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn start(core: &Arc<Core>, id: &str, mute_local: bool) -> anyhow::Result<()> {
    let dev = core.cast.devices.lock().iter().find(|d| d.id == id).cloned().ok_or_else(|| anyhow!("device not found; search again"))?;
    // Counted before the old session is stopped, so it knows it's been replaced.
    let gen = GENERATION.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
    stop(core);
    let base = crate::share::ensure_server(core)?;
    let (tx, rx) = channel();
    *core.cast.ctl.lock() = Some(tx);
    set_status(core, |s| {
        *s = CastStatus { state: "connecting".into(), device: Some(dev.clone()), error: None, volume: s.volume, mute_local, ..Default::default() };
    });
    let core = core.clone();
    std::thread::Builder::new()
        .name("cast".into())
        .spawn(move || {
            // Guests can join the mix while it's cast (the TV shows the QR code).
            let r = if dev.id.starts_with("ma:") {
                crate::ma::session(&core, &dev, &base, mute_local, rx)
            } else {
                let join = crate::share::open_for_cast(&core).ok();
                session(&core, &dev, &base, mute_local, rx, join.as_deref())
            };
            // Replaced by a newer cast: that one owns the status, the mute and the share page now.
            if GENERATION.load(std::sync::atomic::Ordering::Acquire) != gen {
                return;
            }
            {
                crate::share::end_cast(&core);
                // The music was on the TV or speaker: don't carry on out of this computer's
                // speakers (often muted until now, and sometimes in another room); pause.
                // A newer cast taking over isn't an end.
                if core.cast.status.lock().state == "playing" {
                    core.pause_all();
                }
            }
            core.engine.lock().local_mute = false;
            set_status(&core, |s| match r {
                Ok(()) => {
                    s.state = "idle".into();
                    s.error = None;
                }
                Err(e) => {
                    s.state = "error".into();
                    s.error = Some(format!("{e:#}"));
                }
            });
        })?;
    Ok(())
}

pub fn stop(core: &Core) {
    match core.cast.ctl.lock().take() {
        // The session pauses the music before it unmutes this computer (no blip of sound).
        Some(tx) => {
            let _ = tx.send(Ctl::Stop);
        }
        None => core.engine.lock().local_mute = false,
    }
}

/// Switch the running cast between video and sound only (a TV only; a short gap).
pub fn set_video(core: &Core, on: bool) {
    if let Some(tx) = core.cast.ctl.lock().as_ref() {
        let _ = tx.send(Ctl::Video(on));
    }
}

/// Restart the stream on the speaker so it jumps back to live.
pub fn resync(core: &Core) {
    if let Some(tx) = core.cast.ctl.lock().as_ref() {
        let _ = tx.send(Ctl::Resync);
    }
}

pub fn set_volume(core: &Core, v: f32) {
    if let Some(tx) = core.cast.ctl.lock().as_ref() {
        let _ = tx.send(Ctl::Volume(v.clamp(0.0, 1.0)));
    }
}

pub fn set_mute_local(core: &Core, on: bool) {
    let casting = core.cast.status.lock().state == "playing";
    core.engine.lock().local_mute = on && casting;
    set_status(core, |s| s.mute_local = on);
}

// ---------------- the session ----------------

/// The LOAD request's media: the live stream, called "Blackbird" (the speaker only takes the
/// details once, when a stream starts, so a song name would soon be wrong).
fn media(url: &str, mime: &str, base: &crate::share::Running) -> Value {
    let meta = json!({ "metadataType": 3, "title": "Blackbird", "artist": format!("Live from {}", hostname()), "images": [{ "url": format!("{}/icon.png", base.origin) }] });
    json!({ "contentId": url, "contentType": mime, "streamType": "BUFFERED", "metadata": meta })
}

/// Sound goes through the Sendspin receiver (under a second behind, see sendspin.rs); video,
/// and devices that can't run that receiver, through Google's Default Media Receiver.
fn session(core: &Arc<Core>, dev: &Device, base: &crate::share::Running, mute_local: bool, ctl: Receiver<Ctl>, join: Option<&str>) -> anyhow::Result<()> {
    let mut sendspin = true;
    loop {
        let video = dev.video && core.player.lock().settings.cast_video;
        if sendspin && !video {
            match crate::sendspin::session(core, dev, base, mute_local, &ctl)? {
                crate::sendspin::End::Done => return Ok(()),
                crate::sendspin::End::Fallback(why) => {
                    eprintln!("cast: no Sendspin receiver on {} ({why}); using the default one", dev.name);
                    sendspin = false;
                }
                crate::sendspin::End::Video => {}
            }
        }
        if !dmr_session(core, dev, base, mute_local, &ctl, join, sendspin)? {
            return Ok(());
        }
    }
}

/// Cast through the Default Media Receiver. Ok(true): video was turned off and `sendspin` is
/// allowed, so carry on through the Sendspin receiver.
fn dmr_session(core: &Arc<Core>, dev: &Device, base: &crate::share::Running, mute_local: bool, ctl: &Receiver<Ctl>, join: Option<&str>, sendspin: bool) -> anyhow::Result<bool> {
    // Start buffering the mix now, so the speaker gets a few seconds' cushion when it connects
    // (and again whenever it reconnects for new song details).
    let _hold = crate::livestream::Hub::hold(core);
    // Nobody touches the computer during a long cast: keep it from idling into sleep (the
    // screens may still turn off), for as long as this session runs.
    let _awake = crate::awake::keep_awake("Casting to a TV or speaker");
    // TVs get a now-playing video (started first: it needs a few seconds to have segments).
    let mut video = None;
    if dev.video && core.player.lock().settings.cast_video {
        match crate::castvideo::start(core, &base.origin, &base.token, join.map(str::to_string)) {
            Ok(v) => video = Some(v),
            Err(e) => set_status(core, |s| s.note = Some(format!("{e:#}"))),
        }
    }
    let mut ch = Channel::connect(dev)?;
    ch.send(NS_CONN, "receiver-0", json!({"type": "CONNECT"}))?;
    ch.send(NS_RECEIVER, "receiver-0", json!({"type": "LAUNCH", "appId": DEFAULT_MEDIA_RECEIVER, "requestId": ch.next_id()}))?;

    // Wait for the receiver app to come up.
    let deadline = Instant::now() + Duration::from_secs(20);
    let (transport, session_id) = loop {
        if Instant::now() > deadline {
            bail!("the device didn't start the media receiver");
        }
        if let Some((ns, _, msg)) = ch.recv()? {
            if ns == NS_RECEIVER && msg["type"] == "RECEIVER_STATUS" {
                if let Some(v) = msg.pointer("/status/volume/level").and_then(Value::as_f64) {
                    set_status(core, |s| s.volume = v as f32);
                }
                let apps = msg.pointer("/status/applications").and_then(Value::as_array).cloned().unwrap_or_default();
                if let Some(a) = apps.iter().find(|a| a["appId"] == DEFAULT_MEDIA_RECEIVER) {
                    if let (Some(t), Some(s)) = (a["transportId"].as_str(), a["sessionId"].as_str()) {
                        break (t.to_string(), s.to_string());
                    }
                }
            } else if ns == NS_RECEIVER && msg["type"] == "LAUNCH_ERROR" {
                bail!("the device refused to launch the media receiver: {}", msg["reason"]);
            }
        }
    };

    ch.send(NS_CONN, &transport, json!({"type": "CONNECT"}))?;
    // Video: wait (keeping the connection alive) until there's enough of it to start on.
    if let Some(v) = video.as_mut() {
        let until = Instant::now() + Duration::from_secs(15);
        let mut ping = Instant::now();
        while !v.ready() {
            if let Some(why) = v.failed() {
                set_status(core, |s| s.note = Some(why));
                break;
            }
            if Instant::now() > until {
                set_status(core, |s| s.note = Some("the video took too long to start, so it's sound only".into()));
                break;
            }
            if ping.elapsed() > Duration::from_secs(4) {
                ch.send(NS_HEARTBEAT, "receiver-0", json!({"type": "PING"}))?;
                ping = Instant::now();
            }
            if let Some((ns, src, msg)) = ch.recv()? {
                if ns == NS_HEARTBEAT && msg["type"] == "PING" {
                    ch.send(NS_HEARTBEAT, &src, json!({"type": "PONG"}))?;
                }
            }
        }
        if !v.ready() {
            video = None;
        }
    }
    set_status(core, |s| s.video = video.is_some());
    // Each load is a fresh connection, tagged so we can tell how much we've sent it.
    let load = |ch: &mut Channel, video: bool| -> anyhow::Result<Loaded> {
        if video {
            let m = crate::castvideo::media(&base.origin, &base.token, &hostname());
            ch.send(NS_MEDIA, &transport, json!({ "type": "LOAD", "requestId": ch.next_id(), "sessionId": session_id, "autoplay": true, "media": m }))?;
            return Ok(Loaded { cid: String::new(), per_sec: 1.0, header: 0.0, at: Instant::now(), wav: false });
        }
        let smooth = core.player.lock().settings.cast_smooth;
        let mode = if smooth { SMOOTH } else if dev.video { LOW_LATENCY_TV } else { LOW_LATENCY };
        let cid: String = {
            use rand::Rng;
            let mut r = rand::thread_rng();
            (0..8).map(|_| char::from(b'a' + r.gen_range(0..26))).collect()
        };
        let url = format!("{}{}?k={}&b={}&l={}&cid={cid}", base.origin, mode.path, base.token, mode.backlog, mode.max_lag);
        let m = media(&url, mode.mime, base);
        let rid = ch.next_id();
        ch.send(NS_MEDIA, &transport, json!({ "type": "LOAD", "requestId": rid, "sessionId": session_id, "autoplay": true, "media": m }))?;
        let wav = mode.path.ends_with(".wav");
        let (per_sec, header) = if wav { (core.engine.lock().out_rate as f64 * 4.0, 44.0) } else { (crate::livestream::MP3_BYTES_PER_SEC, 0.0) };
        Ok(Loaded { cid, per_sec, header, at: Instant::now(), wav })
    };
    let mut cur = load(&mut ch, video.is_some())?;

    let mut playing = false;
    let mut last_ping = Instant::now();
    let mut last_poll = Instant::now();
    let mut media_session: Option<i64> = None;
    let mut high = 0u32;
    // The smallest delay measured since the last load: what this speaker runs at when all is well.
    let mut base_lag: Option<f32> = None;
    let mut last_mix = Instant::now() - RESYNC_CLEAR_OF_MIX;
    loop {
        if core.engine.lock().transition.is_some() {
            last_mix = Instant::now();
        }
        // Ask the speaker where it's up to, to measure the delay.
        if playing && last_poll.elapsed() > Duration::from_millis(2500) {
            last_poll = Instant::now();
            let rid = ch.next_id();
            let mut req = json!({ "type": "GET_STATUS", "requestId": rid });
            if let Some(m) = media_session {
                req["mediaSessionId"] = json!(m);
            }
            ch.send(NS_MEDIA, &transport, req)?;
        }
        // The video encoder stopped: carry on with sound only.
        if let Some(why) = video.as_mut().and_then(|v| v.failed()) {
            video = None;
            set_status(core, |s| {
                s.video = false;
                s.note = Some(why);
            });
            cur = load(&mut ch, false)?;
            media_session = None;
            base_lag = None;
            high = 0;
        }
        match ctl.try_recv() {
            Ok(Ctl::Stop) | Err(TryRecvError::Disconnected) => {
                let _ = ch.send(NS_RECEIVER, "receiver-0", json!({"type": "STOP", "sessionId": session_id, "requestId": ch.next_id()}));
                return Ok(false);
            }
            Ok(Ctl::Resync) => {
                cur = load(&mut ch, video.is_some())?;
                media_session = None;
                base_lag = None;
                high = 0;
                set_status(core, |s| {
                    s.lag = None;
                    s.drift = None;
                });
            }
            Ok(Ctl::Video(on)) if dev.video && on != video.is_some() => {
                if on {
                    match crate::castvideo::start(core, &base.origin, &base.token, join.map(str::to_string)) {
                        Ok(mut v) => {
                            // Give it a moment to have segments (the sound carries on meanwhile).
                            let until = Instant::now() + Duration::from_secs(15);
                            while !v.ready() && v.failed().is_none() && Instant::now() < until {
                                if let Some((ns, src, msg)) = ch.recv()? {
                                    if ns == NS_HEARTBEAT && msg["type"] == "PING" {
                                        ch.send(NS_HEARTBEAT, &src, json!({"type": "PONG"}))?;
                                    }
                                }
                            }
                            if v.ready() {
                                video = Some(v);
                                set_status(core, |s| s.note = None);
                            } else {
                                let why = v.failed().unwrap_or_else(|| "the video took too long to start".into());
                                set_status(core, |s| s.note = Some(why));
                            }
                        }
                        Err(e) => set_status(core, |s| s.note = Some(format!("{e:#}"))),
                    }
                } else if sendspin {
                    return Ok(true);
                } else {
                    video = None;
                }
                set_status(core, |s| {
                    s.video = video.is_some();
                    s.lag = None;
                    s.drift = None;
                });
                cur = load(&mut ch, video.is_some())?;
                media_session = None;
                base_lag = None;
                high = 0;
            }
            Ok(Ctl::Video(_)) => {}
            Ok(Ctl::Volume(v)) => {
                ch.send(NS_RECEIVER, "receiver-0", json!({"type": "SET_VOLUME", "volume": {"level": v}, "requestId": ch.next_id()}))?;
                set_status(core, |s| s.volume = v);
            }
            Err(TryRecvError::Empty) => {}
        }
        if last_ping.elapsed() > Duration::from_secs(5) {
            ch.send(NS_HEARTBEAT, "receiver-0", json!({"type": "PING"}))?;
            last_ping = Instant::now();
        }
        if ch.last_rx.elapsed() > Duration::from_secs(20) {
            bail!("lost contact with {}", dev.name);
        }
        let Some((ns, src, msg)) = ch.recv()? else { continue };
        match (ns.as_str(), msg["type"].as_str().unwrap_or("")) {
            (NS_HEARTBEAT, "PING") => ch.send(NS_HEARTBEAT, &src, json!({"type": "PONG"}))?,
            (NS_CONN, "CLOSE") if src == transport || src == "receiver-0" => return Ok(false),
            (NS_RECEIVER, "RECEIVER_STATUS") => {
                if let Some(v) = msg.pointer("/status/volume/level").and_then(Value::as_f64) {
                    set_status(core, |s| s.volume = v as f32);
                }
                let apps = msg.pointer("/status/applications").and_then(Value::as_array).cloned().unwrap_or_default();
                if !apps.iter().any(|a| a["sessionId"] == session_id.as_str()) {
                    return Ok(false); // someone else took over the speaker, or it was stopped from a phone
                }
            }
            (NS_MEDIA, "MEDIA_STATUS") => {
                let st = msg.pointer("/status/0/playerState").and_then(Value::as_str).unwrap_or("");
                if let Some(m) = msg.pointer("/status/0/mediaSessionId").and_then(Value::as_i64) {
                    media_session = Some(m);
                }
                // Delay = audio we've sent this connection minus what the speaker has played.
                if let (Some(t), Some(sent)) = (msg.pointer("/status/0/currentTime").and_then(Value::as_f64), core.live.sent_bytes(&cur.cid)) {
                    if st == "PLAYING" && t > 0.5 && cur.at.elapsed() > Duration::from_secs(4) {
                        let lag = ((sent as f64 - cur.header).max(0.0) / cur.per_sec - t).max(0.0) as f32;
                        let base = base_lag.map_or(lag, |b| b.min(lag));
                        base_lag = Some(base);
                        let drift = lag - base;
                        set_status(core, |s| {
                            s.lag = Some(lag);
                            s.drift = Some(drift);
                        });
                        // Low latency mode: if it has fallen well behind where it started (it
                        // stalled and re-buffered), jump back to live. Rarely, and well clear of
                        // a transition: a reload is a gap in the sound.
                        let smooth = core.player.lock().settings.cast_smooth;
                        high = if drift > RESYNC_DRIFT { high + 1 } else { 0 };
                        if !smooth && high >= 3 && cur.at.elapsed() > RESYNC_EVERY && last_mix.elapsed() >= RESYNC_CLEAR_OF_MIX && !mix_coming(core) {
                            high = 0;
                            base_lag = None;
                            cur = load(&mut ch, video.is_some())?;
                            media_session = None;
                            continue;
                        }
                    }
                }
                if !playing && (st == "PLAYING" || st == "BUFFERING") {
                    playing = true;
                    let mute = core.cast.status.lock().mute_local && mute_local;
                    core.engine.lock().local_mute = mute;
                    set_status(core, |s| s.state = "playing".into());
                }
                if st == "IDLE" && playing {
                    let reason = msg.pointer("/status/0/idleReason").and_then(Value::as_str).unwrap_or("");
                    if reason == "ERROR" {
                        if video.take().is_some() {
                            // The TV didn't take to the video: carry on with sound only.
                            set_status(core, |s| {
                                s.video = false;
                                s.note = Some("the TV couldn't play the video".into());
                            });
                            cur = load(&mut ch, false)?;
                            media_session = None;
                            base_lag = None;
                            high = 0;
                            continue;
                        }
                        bail!("the speaker couldn't play the stream");
                    }
                    // A reload for new song details interrupts the previous load: that's us, not a stop.
                    if (reason == "CANCELLED" || reason == "INTERRUPTED") && cur.at.elapsed() > Duration::from_secs(8) {
                        return Ok(false);
                    }
                    // A WAV file can only claim 4 GB, about six hours: when the speaker reaches
                    // the end of that, start it again.
                    if reason == "FINISHED" && cur.wav && cur.at.elapsed() > Duration::from_secs(3600) {
                        cur = load(&mut ch, video.is_some())?;
                        media_session = None;
                        base_lag = None;
                        high = 0;
                    }
                }
            }
            (NS_MEDIA, "LOAD_FAILED") | (NS_MEDIA, "LOAD_CANCELLED") => {
                if video.take().is_some() {
                    set_status(core, |s| {
                        s.video = false;
                        s.note = Some("the TV couldn't load the video".into());
                    });
                    cur = load(&mut ch, false)?;
                    media_session = None;
                    base_lag = None;
                    high = 0;
                    continue;
                }
                bail!("the speaker couldn't load the stream");
            }
            _ => {}
        }
    }
}

/// One LOAD of the stream on the speaker.
struct Loaded {
    /// Tag of its stream connection (see `Hub::sent_bytes`).
    cid: String,
    /// Stream bytes per second of audio, and bytes sent before the audio starts.
    per_sec: f64,
    header: f64,
    at: Instant,
    wav: bool,
}

/// Is the Auto DJ about to start a transition (within half a minute)? Not the time to
/// restart the stream.
pub(crate) fn mix_coming(core: &Core) -> bool {
    core.mix_due_in().is_some_and(|secs| secs < 30.0)
}

pub(crate) fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_else(|| "Blackbird".into())
}

// ---------------- wire protocol ----------------

type Tls = rustls::StreamOwned<rustls::ClientConnection, TcpStream>;

pub(crate) struct Channel {
    tls: Tls,
    buf: Vec<u8>,
    id: std::cell::Cell<u64>,
    pub(crate) last_rx: Instant,
}

impl Channel {
    pub(crate) fn connect(dev: &Device) -> anyhow::Result<Self> {
        let ip: IpAddr = dev.host.parse().context("bad device address")?;
        let sock = match ip {
            IpAddr::V6(v6) => SocketAddr::V6(std::net::SocketAddrV6::new(v6, dev.port, 0, dev.scope)),
            v4 => SocketAddr::new(v4, dev.port),
        };
        let tcp = TcpStream::connect_timeout(&sock, Duration::from_secs(5)).with_context(|| format!("couldn't reach {}", dev.name))?;
        tcp.set_read_timeout(Some(Duration::from_millis(250)))?;
        tcp.set_nodelay(true)?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAny(provider)))
            .with_no_client_auth();
        let conn = rustls::ClientConnection::new(Arc::new(config), rustls::pki_types::ServerName::IpAddress(ip.into()))?;
        Ok(Self { tls: rustls::StreamOwned::new(conn, tcp), buf: Vec::new(), id: Default::default(), last_rx: Instant::now() })
    }

    pub(crate) fn next_id(&self) -> u64 {
        self.id.set(self.id.get() + 1);
        self.id.get()
    }

    pub(crate) fn send(&mut self, ns: &str, dest: &str, payload: Value) -> anyhow::Result<()> {
        let mut m = Vec::new();
        pb_varint_field(&mut m, 1, 0); // protocol_version CASTV2_1_0
        pb_str(&mut m, 2, SENDER);
        pb_str(&mut m, 3, dest);
        pb_str(&mut m, 4, ns);
        pb_varint_field(&mut m, 5, 0); // payload_type STRING
        pb_str(&mut m, 6, &payload.to_string());
        let mut frame = (m.len() as u32).to_be_bytes().to_vec();
        frame.extend_from_slice(&m);
        self.tls.write_all(&frame)?;
        self.tls.flush()?;
        Ok(())
    }

    /// One message if one arrives within the read timeout: (namespace, source, payload).
    pub(crate) fn recv(&mut self) -> anyhow::Result<Option<(String, String, Value)>> {
        loop {
            if self.buf.len() >= 4 {
                let n = u32::from_be_bytes(self.buf[..4].try_into().unwrap()) as usize;
                if n > 1 << 20 {
                    bail!("bad message from device");
                }
                if self.buf.len() >= 4 + n {
                    let msg: Vec<u8> = self.buf.drain(..4 + n).skip(4).collect();
                    self.last_rx = Instant::now();
                    let (src, ns, payload) = pb_parse(&msg);
                    let v = serde_json::from_str(&payload).unwrap_or(Value::Null);
                    return Ok(Some((ns, src, v)));
                }
            }
            let mut tmp = [0u8; 4096];
            match self.tls.read(&mut tmp) {
                Ok(0) => bail!("the device closed the connection"),
                Ok(k) => self.buf.extend_from_slice(&tmp[..k]),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
    }
}

fn pb_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn pb_varint_field(out: &mut Vec<u8>, field: u64, v: u64) {
    pb_varint(out, field << 3);
    pb_varint(out, v);
}

fn pb_str(out: &mut Vec<u8>, field: u64, s: &str) {
    pb_varint(out, (field << 3) | 2);
    pb_varint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

/// Pull (source_id, namespace, payload_utf8) out of a CastMessage.
fn pb_parse(mut b: &[u8]) -> (String, String, String) {
    fn varint(b: &mut &[u8]) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let (&x, rest) = b.split_first()?;
            *b = rest;
            v |= ((x & 0x7f) as u64) << shift;
            if x & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
    let (mut src, mut ns, mut payload) = (String::new(), String::new(), String::new());
    while let Some(key) = varint(&mut b) {
        match key & 7 {
            0 => {
                if varint(&mut b).is_none() {
                    break;
                }
            }
            2 => {
                let Some(n) = varint(&mut b) else { break };
                let n = n as usize;
                if n > b.len() {
                    break;
                }
                let s = String::from_utf8_lossy(&b[..n]).into_owned();
                b = &b[n..];
                match key >> 3 {
                    2 => src = s,
                    4 => ns = s,
                    6 => payload = s,
                    _ => {}
                }
            }
            _ => break,
        }
    }
    (src, ns, payload)
}

/// Cast devices present certificates signed by Google's device CA, not a web
/// CA, so ordinary verification can't work; like every Cast sender we skip it.
/// (The stream itself is plain HTTP on the LAN anyway.)
#[derive(Debug)]
struct AcceptAny(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cast_message_round_trip() {
        let mut m = Vec::new();
        pb_varint_field(&mut m, 1, 0);
        pb_str(&mut m, 2, "receiver-0");
        pb_str(&mut m, 3, SENDER);
        pb_str(&mut m, 4, NS_HEARTBEAT);
        pb_varint_field(&mut m, 5, 0);
        let long = format!("{{\"type\":\"PING\",\"pad\":\"{}\"}}", "x".repeat(300));
        pb_str(&mut m, 6, &long);
        let (src, ns, payload) = pb_parse(&m);
        assert_eq!(src, "receiver-0");
        assert_eq!(ns, NS_HEARTBEAT);
        assert_eq!(payload, long);
    }
}
