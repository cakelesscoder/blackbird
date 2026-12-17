//! Low-latency casting through the Sendspin Cast receiver.
//!
//! Google's Default Media Receiver keeps seconds of audio in hand before it plays (about 6 s on a
//! Google TV, see cast.rs). Sendspin is an open protocol for synced multi-room audio
//! (sendspin-audio.com) with a public Cast receiver app that plays timestamped PCM through Web
//! Audio instead, at the moment the sender stamps it. So we launch that app, tell it where our
//! Sendspin server is, and send the mix stamped a fraction of a second ahead: the speaker plays
//! that far behind live.
//!
//! Only the parts of the protocol that receiver speaks (sendspin-js 3.x): `client/hello` →
//! `server/hello`, clock sync (`client/time` → `server/time`), `stream/start`, binary audio chunks
//! (type 4, then the play time as a big-endian i64 of server µs, then 16-bit little-endian
//! interleaved PCM), now-playing details in `server/state`, and `stream/end`. The WebSocket side
//! is a minimal server of our own (text, binary, ping and close frames are all it needs).

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use serde_json::{json, Value};

use crate::cast::{set_status, Channel, Ctl, Device, NS_CONN, NS_HEARTBEAT, NS_RECEIVER};
use crate::player::Core;

/// The Sendspin Cast receiver (its "ma-2.9" release channel: the one Music Assistant 2.9-2.10
/// launches, so it stays put).
const APP_ID: &str = "DD107DDB";
const NS: &str = "urn:x-cast:sendspin";
/// How far ahead of now the audio is stamped: the delay you hear. The receiver schedules
/// 0.2 s ahead of a chunk's time and takes off the TV's own output delay, so this has to cover
/// that, Wi-Fi hiccups and the 20 ms our pump batches up.
const LEAD: f32 = 0.6;
/// Smooth mode: a cushion that rides out a weak Wi-Fi link.
const SMOOTH_LEAD: f32 = 2.5;
const PORTS: [u16; 3] = [7312, 7313, 7311];
/// The receiver plays this much after a chunk's stamp (its scheduling headroom).
const HEADROOM: f32 = 0.2;

static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

/// The server clock the receiver syncs to: µs since we started.
fn now_us() -> i64 {
    EPOCH.elapsed().as_micros() as i64
}

pub(crate) enum End {
    /// Stopped, or the speaker was taken over.
    Done,
    /// This device couldn't run the receiver: use the Default Media Receiver instead.
    Fallback(String),
    /// Video was asked for (only the Default Media Receiver plays it).
    Video,
}

pub(crate) fn lead(core: &Core) -> f32 {
    if core.player.lock().settings.cast_smooth {
        SMOOTH_LEAD
    } else {
        LEAD
    }
}

/// The receiver hands audio to the device `out` seconds (its reported output latency) before
/// it's heard, so it must arrive that much earlier: a Google TV reports ~1 s, and with only
/// the base lead every chunk came in late and it played silence.
fn lead_for(core: &Core, out: f32) -> f32 {
    lead(core) + (out - HEADROOM + 0.1).max(0.0)
}

/// Play the live mix on `dev` through the Sendspin receiver until stopped.
pub(crate) fn session(core: &Arc<Core>, dev: &Device, base: &crate::share::Running, mute_local: bool, ctl: &Receiver<Ctl>) -> anyhow::Result<End> {
    let host = base.origin.trim_start_matches("http://").rsplit_once(':').map(|(h, _)| h.to_string()).context("no address")?;
    // The receiver connects from whichever address it likes (a TV found over IPv6 still dials
    // our IPv4 URL), so it proves who it is with a one-off player id sent over the Cast channel.
    let player_id = format!("blackbird-{}", secret());
    let srv = serve(core, &host, lead(core), Some(player_id.clone()))?;
    let mut ch = Channel::connect(dev)?;
    ch.send(NS_CONN, "receiver-0", json!({"type": "CONNECT"}))?;
    ch.send(NS_RECEIVER, "receiver-0", json!({"type": "LAUNCH", "appId": APP_ID, "requestId": ch.next_id()}))?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let (transport, session_id) = loop {
        if Instant::now() > deadline {
            return Ok(End::Fallback("the receiver didn't start".into()));
        }
        if let Some((ns, _, msg)) = ch.recv()? {
            if ns == NS_RECEIVER && msg["type"] == "RECEIVER_STATUS" {
                if let Some(v) = msg.pointer("/status/volume/level").and_then(Value::as_f64) {
                    set_status(core, |s| s.volume = v as f32);
                }
                let apps = msg.pointer("/status/applications").and_then(Value::as_array).cloned().unwrap_or_default();
                if let Some(a) = apps.iter().find(|a| a["appId"] == APP_ID) {
                    if let (Some(t), Some(s)) = (a["transportId"].as_str(), a["sessionId"].as_str()) {
                        break (t.to_string(), s.to_string());
                    }
                }
            } else if ns == NS_RECEIVER && msg["type"] == "LAUNCH_ERROR" {
                return Ok(End::Fallback(format!("the device can't launch the receiver: {}", msg["reason"])));
            }
        }
    };
    ch.send(NS_CONN, &transport, json!({"type": "CONNECT"}))?;
    let config = json!({
        "type": "config",
        "serverUrl": srv.url,
        "playerId": player_id,
        "playerName": dev.name,
        "syncDelay": 0,
        "codecs": ["pcm"],
    });
    // The app's message listener may not be up the moment it launches: repeat until it connects.
    ch.send(NS, &transport, config.clone())?;
    let started = Instant::now();
    let mut config_sent = Instant::now();
    let mut playing = false;
    let mut last_ping = Instant::now();
    let mut out_latency = 0.0f32;
    loop {
        let connected = srv.shared.connected.load(Ordering::Acquire);
        if !connected && !playing {
            if started.elapsed() > Duration::from_secs(10) {
                return Ok(End::Fallback("the receiver didn't connect back".into()));
            }
            if config_sent.elapsed() > Duration::from_secs(2) {
                ch.send(NS, &transport, config.clone())?;
                config_sent = Instant::now();
            }
        }
        // Sound has been going out for longer than the lead: it's playing (in case the app's
        // own status messages don't come).
        let sent_for = srv.shared.audio_since.load(Ordering::Acquire);
        if !playing && sent_for > 0 && now_us() - sent_for as i64 > ((srv.lead() + 1.0) * 1e6) as i64 {
            playing = true;
            started_playing(core, mute_local, srv.lead());
        }
        match ctl.try_recv() {
            Ok(Ctl::Stop) | Err(TryRecvError::Disconnected) => {
                drop(srv);
                let _ = ch.send(NS_RECEIVER, "receiver-0", json!({"type": "STOP", "sessionId": session_id, "requestId": ch.next_id()}));
                return Ok(End::Done);
            }
            Ok(Ctl::Volume(v)) => {
                ch.send(NS_RECEIVER, "receiver-0", json!({"type": "SET_VOLUME", "volume": {"level": v}, "requestId": ch.next_id()}))?;
                set_status(core, |s| s.volume = v);
            }
            Ok(Ctl::Resync) => {
                srv.set_lead(lead_for(core, out_latency));
                srv.shared.resync.store(true, Ordering::Release);
                set_status(core, |s| s.lag = Some(srv.lead() + HEADROOM));
            }
            Ok(Ctl::Video(true)) if dev.video => return Ok(End::Video),
            Ok(Ctl::Video(_)) => {}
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
            (NS_CONN, "CLOSE") if src == transport || src == "receiver-0" => {
                return Ok(if playing { End::Done } else { End::Fallback("the receiver closed".into()) });
            }
            (NS_RECEIVER, "RECEIVER_STATUS") => {
                if let Some(v) = msg.pointer("/status/volume/level").and_then(Value::as_f64) {
                    set_status(core, |s| s.volume = v as f32);
                }
                let apps = msg.pointer("/status/applications").and_then(Value::as_array).cloned().unwrap_or_default();
                if !apps.iter().any(|a| a["sessionId"] == session_id.as_str()) {
                    // Someone else took over the speaker, or it was stopped from a phone (or the
                    // app quit on an error before it ever played).
                    return Ok(if playing { End::Done } else { End::Fallback("the receiver quit".into()) });
                }
            }
            (NS, "status") => {
                if let Some(ms) = msg.pointer("/syncInfo/outputLatencyMs").and_then(Value::as_f64) {
                    out_latency = (ms as f32 / 1000.0).clamp(0.0, 5.0);
                    let want = lead_for(core, out_latency);
                    if (want - srv.lead()).abs() > 0.1 {
                        srv.set_lead(want);
                        srv.shared.resync.store(true, Ordering::Release);
                        if playing {
                            set_status(core, |s| s.lag = Some(want + HEADROOM));
                        }
                    }
                }
                match msg["state"].as_str().unwrap_or("") {
                    "playing" if !playing => {
                        playing = true;
                        started_playing(core, mute_local, srv.lead());
                    }
                    "error" if !playing => {
                        let why = msg["message"].as_str().unwrap_or("error").to_string();
                        // A failed connection is retried by the app itself; anything else is fatal.
                        if !why.to_lowercase().contains("connection failed") {
                            return Ok(End::Fallback(format!("the receiver failed: {why}")));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

fn started_playing(core: &Core, mute_local: bool, lead: f32) {
    let mute = core.cast.status().mute_local && mute_local;
    core.engine.lock().local_mute = mute;
    set_status(core, |s| {
        s.state = "playing".into();
        s.video = false;
        s.lag = Some(lead + HEADROOM);
        s.drift = None;
    });
}

// ---------------- the Sendspin server ----------------

/// Test runs: a server with nobody casting (see commands::debug_sendspin).
pub(crate) fn debug(core: &Arc<Core>, on: bool, lead_secs: Option<f32>) -> anyhow::Result<Option<String>> {
    static S: parking_lot::Mutex<Option<Server>> = parking_lot::Mutex::new(None);
    let mut s = S.lock();
    *s = None;
    if !on {
        return Ok(None);
    }
    let base = crate::share::ensure_server(core)?;
    let host = base.origin.trim_start_matches("http://").rsplit_once(':').map(|(h, _)| h.to_string()).context("no address")?;
    let srv = serve(core, &host, lead_secs.unwrap_or(LEAD), Some("blackbird-test".into()))?;
    let url = srv.url.clone();
    *s = Some(srv);
    Ok(Some(url))
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    /// Bumped by each new connection: an older one (the app reconnecting) closes.
    conn: AtomicU64,
    connected: AtomicBool,
    /// Restamp the audio from now (back to `lead` behind live).
    resync: AtomicBool,
    lead_ms: AtomicU64,
    /// When audio first went out (server µs), 0 before.
    audio_since: AtomicU64,
}

pub(crate) struct Server {
    url: String,
    shared: Arc<Shared>,
}

impl Server {
    fn lead(&self) -> f32 {
        self.shared.lead_ms.load(Ordering::Relaxed) as f32 / 1000.0
    }
    fn set_lead(&self, secs: f32) {
        self.shared.lead_ms.store((secs * 1000.0) as u64, Ordering::Relaxed);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
    }
}

/// A random 24-character id, unguessable on the network.
fn secret() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 18];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect::<String>()[..24].to_string()
}

/// Start a Sendspin server for one receiver on our LAN address `host`. It runs until dropped.
/// The receiver always connects to `/sendspin` (it drops any path it's given), so there's no
/// secret in the address: when `key` is set, only a receiver saying hello with that player id gets audio.
fn serve(core: &Arc<Core>, host: &str, lead: f32, key: Option<String>) -> anyhow::Result<Server> {
    let listener = PORTS
        .iter()
        .find_map(|p| TcpListener::bind(("0.0.0.0", *p)).ok())
        .map(Ok)
        .unwrap_or_else(|| TcpListener::bind("0.0.0.0:0"))
        .context("couldn't start the Sendspin server")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let shared = Arc::new(Shared::default());
    shared.lead_ms.store((lead * 1000.0) as u64, Ordering::Relaxed);
    let (core, sh) = (core.clone(), shared.clone());
    std::thread::Builder::new().name("sendspin".into()).spawn(move || {
        while !sh.stop.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((s, _)) => {
                    let (core, sh, key) = (core.clone(), sh.clone(), key.clone());
                    let _ = std::thread::Builder::new().name("sendspin-conn".into()).spawn(move || {
                        if let Err(e) = connection(&core, &sh, s, key.as_deref()) {
                            eprintln!("sendspin: {e:#}");
                        }
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(50)),
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    })?;
    let host = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
    Ok(Server { url: format!("ws://{host}:{port}"), shared })
}

fn connection(core: &Arc<Core>, sh: &Shared, s: TcpStream, key: Option<&str>) -> anyhow::Result<()> {
    s.set_nonblocking(false)?;
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    s.set_write_timeout(Some(Duration::from_secs(3)))?;
    s.set_nodelay(true)?;
    let mut ws = Ws::accept(s, "/sendspin")?;
    // The first message must be the hello; check it before this connection can take over.
    let start = Instant::now();
    let hello = loop {
        match ws.recv()? {
            Some(Frame::Text(t)) => break t,
            Some(Frame::Close) => return Ok(()),
            Some(_) => {}
            None if start.elapsed() > Duration::from_secs(10) => bail!("no hello"),
            None => {}
        }
    };
    let v: Value = serde_json::from_str(&hello).unwrap_or(Value::Null);
    if v["type"] != "client/hello" || key.is_some_and(|k| v.pointer("/payload/client_id").and_then(Value::as_str) != Some(k)) {
        let _ = ws.send(8, &[]);
        bail!("a receiver we didn't send said hello");
    }
    // A new connection (the app reconnecting) takes over from an older one.
    let me = sh.conn.fetch_add(1, Ordering::AcqRel) + 1;
    let r = stream(core, sh, &mut ws, me, hello);
    if sh.conn.load(Ordering::Acquire) == me {
        sh.connected.store(false, Ordering::Release);
    }
    r
}

fn stream(core: &Arc<Core>, sh: &Shared, ws: &mut Ws, me: u64, hello: String) -> anyhow::Result<()> {
    ws.s.set_read_timeout(Some(Duration::from_millis(5)))?;
    let current = || sh.conn.load(Ordering::Acquire) == me && !sh.stop.load(Ordering::Acquire);

    let mut audio: Option<Receiver<crate::livestream::Chunk>> = None;
    let mut stamp = Stamp::default();
    let mut rate = 0u32;
    let mut out: Vec<i16> = Vec::new();
    let mut frame: Vec<u8> = Vec::new();
    let mut meta_key = String::new();
    let mut meta_at = Instant::now();
    let mut first = Some(Frame::Text(hello));
    while current() {
        while let Some(f) = match first.take() { Some(f) => Some(f), None => ws.recv()? } {
            let received = now_us();
            match f {
                Frame::Text(t) => {
                    let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                    match v["type"].as_str().unwrap_or("") {
                        "client/hello" => {
                            ws.text(&json!({"type": "server/hello", "payload": {
                                "server_id": "blackbird",
                                "name": format!("Blackbird ({})", crate::cast::hostname()),
                                "version": 1,
                                "active_roles": ["player@v1", "metadata@v1"],
                                "connection_reason": "playback",
                            }}))?;
                            sh.connected.store(true, Ordering::Release);
                            audio = Some(crate::livestream::Hub::subscribe_pcm(core));
                            rate = 0;
                            meta_key.clear();
                        }
                        "client/time" => ws.text(&json!({"type": "server/time", "payload": {
                            "client_transmitted": v.pointer("/payload/client_transmitted"),
                            "server_received": received,
                            "server_transmitted": now_us(),
                        }}))?,
                        "client/goodbye" => return Ok(()),
                        _ => {}
                    }
                }
                Frame::Ping(d) => ws.send(10, &d)?,
                Frame::Close => return Ok(()),
                Frame::Other => {}
            }
        }
        let Some(rx) = &audio else { continue };
        loop {
            let chunk = match rx.try_recv() {
                Ok(c) => c,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => bail!("the mix stopped"),
            };
            let in_rate = core.engine.lock().out_rate;
            // The receiver takes 44.1 or 48 kHz; anything else is resampled to 48.
            let want = if in_rate == 44100 || in_rate == 48000 { in_rate } else { 48000 };
            if want != rate {
                rate = want;
                ws.text(&json!({"type": "stream/start", "payload": {"player": {"codec": "pcm", "sample_rate": rate, "channels": 2, "bit_depth": 16}}}))?;
                stamp = Stamp::default();
            }
            let lead_us = sh.lead_ms.load(Ordering::Relaxed) as i64 * 1000;
            let samples: Vec<i16> = chunk.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            let (at, step) = stamp.next(lead_us, sh.resync.swap(false, Ordering::AcqRel), in_rate as f64 / rate as f64);
            out.clear();
            stamp.rs.process(&samples, step, &mut out);
            if out.is_empty() {
                continue;
            }
            frame.clear();
            frame.push(4);
            frame.extend_from_slice(&at.to_be_bytes());
            frame.extend(out.iter().flat_map(|s| s.to_le_bytes()));
            ws.send(2, &frame)?;
            stamp.advance(out.len() / 2, rate);
            let _ = sh.audio_since.compare_exchange(0, now_us() as u64, Ordering::AcqRel, Ordering::Acquire);
        }
        // Now playing, for the receiver's screen: on a change, and every few seconds to keep
        // its progress bar honest. Stamped for when this moment's audio plays there.
        if meta_at.elapsed() > Duration::from_millis(500) {
            meta_at = Instant::now();
            if let Some((key, m)) = metadata(core, &meta_key, sh.lead_ms.load(Ordering::Relaxed) as i64 * 1000) {
                meta_key = key;
                ws.text(&json!({"type": "server/state", "payload": {"metadata": m}}))?;
            }
        }
    }
    let _ = ws.text(&json!({"type": "stream/end", "payload": {"roles": ["player"]}}));
    let _ = ws.send(8, &[]);
    Ok(())
}

/// The song details if they changed (or it's been 5 s): (change key, metadata).
fn metadata(core: &Core, last: &str, lead_us: i64) -> Option<(String, Value)> {
    let (deck, song) = core.now_playing();
    let (pos, len, playing, tempo) = {
        let e = core.engine.lock();
        let d = &e.decks[deck];
        (d.pos_secs(), d.length_secs(), d.playing, d.tempo)
    };
    let tick = (Instant::now().duration_since(*EPOCH).as_secs() / 5).to_string();
    let key = format!("{:?}|{playing}|{tempo:.3}|{tick}", song.as_ref().map(|s| &s.id));
    if key == last {
        return None;
    }
    let art = song.as_ref().and_then(|s| s.extra.get("coverArt").and_then(Value::as_str)).and_then(|id| {
        let r = core.share.running()?;
        Some(format!("{}/cover/{id}?k={}&s=600", r.origin, r.token))
    });
    let m = json!({
        "timestamp": now_us() + lead_us,
        "title": song.as_ref().map(|s| s.title.clone()),
        "artist": song.as_ref().and_then(|s| s.artist.clone()),
        "album": song.as_ref().and_then(|s| s.album.clone()),
        "artwork_url": art,
        "progress": (len > 0.0).then(|| json!({
            "track_progress": (pos * 1000.0) as i64,
            "track_duration": (len * 1000.0) as i64,
            "playback_speed": if playing { (tempo * 1000.0).round() as i64 } else { 0 },
        })),
    });
    Some((key, m))
}

/// Play times for the audio as it goes out. Each chunk is stamped where the last one ended, so
/// the sound is seamless; the stamps stay `lead` ahead of the clock by resampling a hair
/// faster or slower (the sound card's clock and ours never run at quite the same speed), and
/// jump back to `lead` if we fell far behind (the pump stalled).
#[derive(Default)]
struct Stamp {
    /// Play time of the next sample (server µs); 0 = not started.
    next: f64,
    /// How far ahead of the clock each chunk was stamped, recently: (when, µs ahead).
    ahead: VecDeque<(i64, i64)>,
    trim: f64,
    rs: Resampler,
}

impl Stamp {
    /// The stamp for the chunk going out now, and the resampling step for it.
    fn next(&mut self, lead_us: i64, resync: bool, ratio: f64) -> (i64, f64) {
        let now = now_us();
        if self.next == 0.0 || resync || (self.next as i64) - now < lead_us / 4 || (self.next as i64) - now > lead_us * 2 + 1_000_000 {
            self.next = (now + lead_us) as f64;
            self.ahead.clear();
            self.trim = 0.0;
        }
        // Chunks reach us up to a few tens of ms late, never early: the most ahead one in the
        // last couple of seconds shows where the stamps really are against the clock.
        self.ahead.push_back((now, self.next as i64 - now));
        while self.ahead.front().is_some_and(|(t, _)| now - t > 3_000_000) {
            self.ahead.pop_front();
        }
        if self.ahead.front().is_some_and(|(t, _)| now - t > 2_000_000) {
            let most = self.ahead.iter().map(|(_, a)| *a).max().unwrap_or(lead_us);
            let off = most - lead_us;
            // 0.2 % faster or slower (inaudible) until within 5 ms of the lead.
            if off > 15_000 {
                self.trim = 0.002;
            } else if off < -15_000 {
                self.trim = -0.002;
            } else if off.abs() < 5_000 {
                self.trim = 0.0;
            }
        }
        (self.next as i64, ratio * (1.0 + self.trim))
    }

    fn advance(&mut self, frames: usize, rate: u32) {
        self.next += frames as f64 * 1e6 / rate as f64;
    }
}

/// Linear resampler for interleaved stereo, carrying its position across chunks. At a step of
/// exactly 1 it passes the samples through untouched (one frame late).
#[derive(Default)]
struct Resampler {
    /// Read position in the current chunk, in frames; -1..0 is between the last chunk's final
    /// frame and this one's first.
    pos: f64,
    last: [f32; 2],
}

impl Resampler {
    fn process(&mut self, inp: &[i16], step: f64, out: &mut Vec<i16>) {
        let n = inp.len() / 2;
        if n == 0 {
            return;
        }
        let get = |i: isize, c: usize, last: &[f32; 2]| if i < 0 { last[c] } else { inp[i as usize * 2 + c] as f32 };
        while self.pos < n as f64 - 1.0 {
            let i = self.pos.floor();
            let f = (self.pos - i) as f32;
            let i = i as isize;
            for c in 0..2 {
                let a = get(i, c, &self.last);
                let b = get(i + 1, c, &self.last);
                out.push((a + (b - a) * f).round().clamp(-32768.0, 32767.0) as i16);
            }
            self.pos += step;
        }
        self.pos -= n as f64;
        self.last = [inp[(n - 1) * 2] as f32, inp[(n - 1) * 2 + 1] as f32];
    }
}

// ---------------- WebSocket (just what the receiver needs) ----------------

enum Frame {
    Text(String),
    Ping(Vec<u8>),
    Close,
    Other,
}

struct Ws {
    s: TcpStream,
    buf: Vec<u8>,
}

impl Ws {
    /// Read the HTTP upgrade request and accept it if it's for `path`.
    fn accept(mut s: TcpStream, path: &str) -> anyhow::Result<Self> {
        let mut head = Vec::new();
        let mut tmp = [0u8; 2048];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let k = s.read(&mut tmp)?;
            if k == 0 || head.len() > 16 * 1024 {
                bail!("bad request");
            }
            head.extend_from_slice(&tmp[..k]);
        }
        let end = head.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let text = String::from_utf8_lossy(&head[..end]).to_string();
        let mut lines = text.lines();
        let first = lines.next().unwrap_or("");
        let target = first.split_whitespace().nth(1).unwrap_or("");
        let key = lines.filter_map(|l| l.split_once(':')).find(|(k, _)| k.trim().eq_ignore_ascii_case("sec-websocket-key")).map(|(_, v)| v.trim().to_string());
        let (true, Some(key)) = (target.split('?').next() == Some(path), key) else {
            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            bail!("not a Sendspin connection ({target})");
        };
        let accept = accept_key(&key);
        write!(s, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n")?;
        Ok(Self { s, buf: head[end..].to_vec() })
    }

    fn send(&mut self, op: u8, data: &[u8]) -> std::io::Result<()> {
        let mut h = Vec::with_capacity(data.len() + 10);
        h.push(0x80 | op);
        match data.len() {
            n if n < 126 => h.push(n as u8),
            n if n < 65536 => {
                h.push(126);
                h.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                h.push(127);
                h.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        h.extend_from_slice(data);
        self.s.write_all(&h)
    }

    fn text(&mut self, v: &Value) -> std::io::Result<()> {
        self.send(1, v.to_string().as_bytes())
    }

    /// A whole frame if one has come in (waiting up to the read timeout for it).
    fn recv(&mut self) -> anyhow::Result<Option<Frame>> {
        loop {
            if let Some((f, used)) = parse_frame(&self.buf)? {
                self.buf.drain(..used);
                return Ok(Some(f));
            }
            let mut tmp = [0u8; 4096];
            match self.s.read(&mut tmp) {
                Ok(0) => bail!("the receiver hung up"),
                Ok(k) => self.buf.extend_from_slice(&tmp[..k]),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
    }
}

fn parse_frame(b: &[u8]) -> anyhow::Result<Option<(Frame, usize)>> {
    if b.len() < 2 {
        return Ok(None);
    }
    let op = b[0] & 0x0f;
    let masked = b[1] & 0x80 != 0;
    let mut len = (b[1] & 0x7f) as usize;
    let mut i = 2;
    if len == 126 {
        if b.len() < 4 {
            return Ok(None);
        }
        len = u16::from_be_bytes([b[2], b[3]]) as usize;
        i = 4;
    } else if len == 127 {
        if b.len() < 10 {
            return Ok(None);
        }
        len = u64::from_be_bytes(b[2..10].try_into().unwrap()) as usize;
        i = 10;
    }
    if len > 1 << 20 {
        bail!("message too big");
    }
    let mask = if masked {
        if b.len() < i + 4 {
            return Ok(None);
        }
        i += 4;
        Some([b[i - 4], b[i - 3], b[i - 2], b[i - 1]])
    } else {
        None
    };
    if b.len() < i + len {
        return Ok(None);
    }
    let mut data = b[i..i + len].to_vec();
    if let Some(m) = mask {
        for (k, x) in data.iter_mut().enumerate() {
            *x ^= m[k % 4];
        }
    }
    let f = match op {
        1 => Frame::Text(String::from_utf8_lossy(&data).into_owned()),
        8 => Frame::Close,
        9 => Frame::Ping(data),
        _ => Frame::Other,
    };
    Ok(Some((f, i + len)))
}

fn accept_key(key: &str) -> String {
    let d = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes());
    base64(d.as_ref())
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                s.push(A[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websocket_accept_key() {
        // The example from RFC 6455.
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn masked_text_frame() {
        let mask = [1u8, 2, 3, 4];
        let mut f = vec![0x81, 0x80 | 5];
        f.extend_from_slice(&mask);
        f.extend(b"hello".iter().enumerate().map(|(i, c)| c ^ mask[i % 4]));
        let (fr, used) = parse_frame(&f).unwrap().unwrap();
        assert_eq!(used, f.len());
        assert!(matches!(fr, Frame::Text(t) if t == "hello"));
        assert!(parse_frame(&f[..5]).unwrap().is_none());
    }

    #[test]
    fn resampler_passes_through_at_one() {
        let mut r = Resampler::default();
        let a: Vec<i16> = (0..20).collect();
        let b: Vec<i16> = (20..40).collect();
        let mut out = Vec::new();
        r.process(&a, 1.0, &mut out);
        r.process(&b, 1.0, &mut out);
        // One frame (two samples) held back for the next chunk.
        assert_eq!(out, (0..38).collect::<Vec<i16>>());
    }

    #[test]
    fn resampler_rate_change() {
        let mut r = Resampler::default();
        let mut out = Vec::new();
        let n_in = 44100;
        let inp = vec![1000i16; n_in * 2];
        for c in inp.chunks(882 * 2) {
            r.process(c, 96000.0 / 48000.0, &mut out);
        }
        let frames = out.len() / 2;
        assert!((frames as i64 - (n_in as i64 / 2)).abs() <= 2, "{frames}");
        assert!(out.iter().all(|&s| s == 1000));
    }
}
