//! Music Assistant: play the live mix on its speakers.
//!
//! Music Assistant (music-assistant.io, often alongside Home Assistant) drives speakers of every
//! kind: AirPlay, Sonos, Chromecast, Snapcast, DLNA, squeezelite and more. Blackbird signs in once
//! (username and password are swapped for a long-lived token, which is all that's kept), lists
//! its players, and asks one to play our live stream (`/live.mp3`) as a URL. The speaker then
//! plays the exact mix (transitions, EQ, effects), like a Cast speaker does.
//!
//! The players appear in the Cast list with ids `ma:<player id>`; `cast::start` hands those to
//! `session` here, so status, volume and "mute this computer" work the same for both.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cast::{set_status, Ctl, Device};
use crate::player::Core;

/// Saved sign-in: the server, its id (a token is only ever sent to the server it came from) and
/// the token.
#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    url: String,
    server_id: String,
    token: String,
}

fn saved_path() -> std::path::PathBuf {
    crate::config::config_dir().join("music_assistant.json")
}

fn load() -> Option<Saved> {
    serde_json::from_slice(&std::fs::read(saved_path()).ok()?).ok()
}

fn save(s: &Saved) -> anyhow::Result<()> {
    let p = saved_path();
    std::fs::create_dir_all(p.parent().unwrap())?;
    std::fs::write(&p, serde_json::to_vec_pretty(s)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn http() -> &'static reqwest::blocking::Client {
    static C: std::sync::OnceLock<reqwest::blocking::Client> = std::sync::OnceLock::new();
    C.get_or_init(|| reqwest::blocking::Client::builder().timeout(Duration::from_secs(10)).build().expect("http client"))
}

/// The server's /info (no sign-in needed).
fn info(url: &str) -> anyhow::Result<Value> {
    let r = http().get(format!("{url}/info")).send().context("couldn't reach Music Assistant")?;
    Ok(r.error_for_status()?.json()?)
}

/// Run an API command with the saved token.
fn call(s: &Saved, command: &str, args: Value) -> anyhow::Result<Value> {
    let r = http()
        .post(format!("{}/api", s.url))
        .bearer_auth(&s.token)
        .json(&json!({ "command": command, "args": args }))
        .send()
        .context("couldn't reach Music Assistant")?;
    let status = r.status();
    let body: Value = r.json().unwrap_or(Value::Null);
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        bail!("Music Assistant refused the sign-in; sign in again");
    }
    if !status.is_success() {
        let why = body.get("error").or_else(|| body.get("details")).and_then(Value::as_str).unwrap_or("");
        bail!("Music Assistant: {command} failed ({status}) {why}");
    }
    Ok(body)
}

/// The saved sign-in, if the server it belongs to is the one answering at its address.
fn session_cfg() -> anyhow::Result<Saved> {
    let s = load().ok_or_else(|| anyhow!("not signed in to Music Assistant"))?;
    let id = info(&s.url)?["server_id"].as_str().unwrap_or("").to_string();
    if id != s.server_id {
        bail!("a different Music Assistant server is answering at {}; sign in again", s.url);
    }
    Ok(s)
}

/// Why the players couldn't be listed last time (shown with the sign-in).
static LAST_ERROR: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);

#[derive(Serialize, Default, Clone)]
pub struct MaStatus {
    pub error: Option<String>,
    /// Signed in (a token is saved).
    pub connected: bool,
    pub url: Option<String>,
    /// A server found on the network (to fill in the address).
    pub found: Option<String>,
    pub found_name: Option<String>,
}

pub fn status() -> MaStatus {
    let s = load();
    MaStatus { connected: s.is_some(), url: s.map(|s| s.url), error: LAST_ERROR.lock().clone(), ..Default::default() }
}

/// Look for a Music Assistant server on the network (mDNS `_mass._tcp`).
pub fn find(wait: Duration) -> Option<(String, String)> {
    use mdns_sd::{ServiceDaemon, ServiceEvent};
    let mdns = ServiceDaemon::new().ok()?;
    let rx = mdns.browse("_mass._tcp.local.").ok()?;
    let end = Instant::now() + wait;
    let mut out = None;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let txt = |k: &str| info.get_property_val_str(k).map(str::to_string);
                let url = txt("base_url").filter(|u| !u.is_empty()).or_else(|| {
                    let ip = info.get_addresses().iter().find(|a| matches!(a, mdns_sd::ScopedIp::V4(_)))?.to_ip_addr();
                    Some(format!("http://{ip}:{}", info.get_port()))
                });
                if let Some(url) = url {
                    out = Some((url, txt("name").unwrap_or_else(|| "Music Assistant".into())));
                    break;
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = mdns.shutdown();
    out
}

fn norm_url(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    if u.starts_with("http://") || u.starts_with("https://") {
        u.to_string()
    } else if u.contains(':') {
        format!("http://{u}")
    } else {
        format!("http://{u}:8095")
    }
}

/// A sign-in in the browser is waiting; set to give up on it.
static BROWSER_CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn cancel_browser_login() {
    BROWSER_CANCEL.store(true, std::sync::atomic::Ordering::Release);
}

fn open_in_browser(url: &str) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    r.map(|_| ()).context("couldn't open the browser")
}

/// Sign in through Music Assistant's own sign-in page in the browser: works for every way it
/// offers (its own accounts and Home Assistant). The page hands a session token back to a
/// one-off address on this computer (127.0.0.1, which Music Assistant trusts for this), and
/// that's swapped for a long-lived token. Returns when signed in, cancelled or after 5 minutes.
pub fn login_browser(url: &str) -> anyhow::Result<MaStatus> {
    use std::sync::atomic::Ordering;
    let url = norm_url(url);
    let server_id = info(&url)?["server_id"].as_str().ok_or_else(|| anyhow!("that isn't a Music Assistant server"))?.to_string();
    let server = tiny_http::Server::http("127.0.0.1:0").map_err(|e| anyhow!("couldn't listen for the sign-in: {e}"))?;
    let port = server.server_addr().to_ip().map(|a| a.port()).context("no port")?;
    let back = format!("http://127.0.0.1:{port}/signed-in");
    let enc = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    let device = format!("Blackbird ({})", crate::cast::hostname());
    open_in_browser(&format!("{url}/login?return_url={}&device_name={}", enc(&back), enc(&device)))?;
    BROWSER_CANCEL.store(false, Ordering::Release);
    let end = Instant::now() + Duration::from_secs(300);
    let page = |msg: &str| {
        let html = format!("<!doctype html><meta charset=utf-8><title>Blackbird</title><body style=\"font:16px system-ui;background:#111;color:#eee;display:grid;place-items:center;height:90vh\"><div>{msg}</div>");
        tiny_http::Response::from_string(html).with_header("Content-Type: text/html; charset=utf-8".parse::<tiny_http::Header>().unwrap())
    };
    let (req, code) = loop {
        if BROWSER_CANCEL.load(Ordering::Acquire) {
            bail!("cancelled");
        }
        if Instant::now() > end {
            bail!("the sign-in wasn't finished in time; try again");
        }
        let Ok(Some(req)) = server.recv_timeout(Duration::from_millis(300)) else { continue };
        let code = req.url().split_once('?').and_then(|(_, q)| {
            q.split('&').find_map(|kv| kv.strip_prefix("code=")).map(|v| {
                let b = v.as_bytes();
                let mut out = Vec::with_capacity(b.len());
                let mut i = 0;
                while i < b.len() {
                    if b[i] == b'%' && i + 2 < b.len() {
                        if let Ok(x) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16) {
                            out.push(x);
                            i += 3;
                            continue;
                        }
                    }
                    out.push(if b[i] == b'+' { b' ' } else { b[i] });
                    i += 1;
                }
                String::from_utf8_lossy(&out).into_owned()
            })
        });
        match code {
            Some(c) if !c.is_empty() => break (req, c),
            _ => {
                let _ = req.respond(page("Waiting for Music Assistant…").with_status_code(404));
            }
        }
    };
    let tmp = Saved { url: url.clone(), server_id: server_id.clone(), token: code };
    let long = call(&tmp, "auth/token/create", json!({ "name": device })).and_then(|long| {
        long.as_str().or_else(|| long["token"].as_str()).map(str::to_string).ok_or_else(|| anyhow!("Music Assistant didn't give a token"))
    });
    // Tell the browser tab how it went.
    let _ = req.respond(match &long {
        Ok(_) => page("Blackbird is signed in to Music Assistant. You can close this tab."),
        Err(e) => page(&format!("Blackbird couldn't finish signing in: {e:#}")),
    });
    let token = long?;
    // The browser's session token isn't needed any more.
    let _ = call(&tmp, "auth/logout", json!({}));
    save(&Saved { url, server_id, token })?;
    *LAST_ERROR.lock() = None;
    Ok(status())
}

/// Sign in with a Music Assistant username and password: keeps a long-lived token (a year),
/// never the password.
pub fn login(url: &str, username: &str, password: &str) -> anyhow::Result<MaStatus> {
    let url = norm_url(url);
    let server_id = info(&url)?["server_id"].as_str().ok_or_else(|| anyhow!("that isn't a Music Assistant server"))?.to_string();
    let r: Value = http()
        .post(format!("{url}/auth/login"))
        .json(&json!({ "credentials": { "username": username, "password": password }, "device_name": "Blackbird" }))
        .send()
        .context("couldn't reach Music Assistant")?
        .json()
        .context("unexpected answer from Music Assistant")?;
    let short = match r["token"].as_str() {
        Some(t) if r["success"].as_bool() != Some(false) => t.to_string(),
        _ => bail!("{}", r["error"].as_str().unwrap_or("wrong username or password")),
    };
    let tmp = Saved { url: url.clone(), server_id: server_id.clone(), token: short };
    let long = call(&tmp, "auth/token/create", json!({ "name": format!("Blackbird ({})", crate::cast::hostname()) }))?;
    let token = long.as_str().or_else(|| long["token"].as_str()).ok_or_else(|| anyhow!("Music Assistant didn't give a token"))?.to_string();
    save(&Saved { url, server_id, token })?;
    *LAST_ERROR.lock() = None;
    Ok(status())
}

pub fn logout() {
    if let Some(s) = load() {
        let _ = call(&s, "auth/logout", json!({}));
    }
    let _ = std::fs::remove_file(saved_path());
    *LAST_ERROR.lock() = None;
}

/// Its players, as Cast list entries (ids `ma:<player id>`). Empty when not signed in.
pub fn players() -> anyhow::Result<Vec<Device>> {
    let r = list_players();
    *LAST_ERROR.lock() = r.as_ref().err().map(|e| format!("{e:#}"));
    r
}

fn list_players() -> anyhow::Result<Vec<Device>> {
    if load().is_none() {
        return Ok(vec![]);
    }
    let s = session_cfg()?;
    let all = call(&s, "players/all", json!({ "return_unavailable": false }))?;
    let mut out: Vec<Device> = all
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["available"].as_bool() != Some(false) && p["enabled"].as_bool() != Some(false) && p["hide_in_ui"].as_bool() != Some(true))
        // A speaker synced to another plays whatever the group leader does: offer the leader.
        .filter(|p| p["synced_to"].is_null())
        .filter_map(|p| {
            let id = p["player_id"].as_str()?;
            let name = p["display_name"].as_str().or_else(|| p["name"].as_str()).unwrap_or(id);
            let model = p.pointer("/device_info/model").and_then(Value::as_str).filter(|m| !m.is_empty() && *m != "Unknown model");
            let kind = p["provider"].as_str().unwrap_or("");
            Some(Device {
                id: format!("ma:{id}"),
                name: name.to_string(),
                model: format!("Music Assistant{}", model.map(|m| format!(" · {m}")).or_else(|| (!kind.is_empty()).then(|| format!(" · {kind}"))).unwrap_or_default()),
                host: String::new(),
                port: 0,
                video: false,
                scope: 0,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(out)
}

/// How far behind live a Music Assistant speaker plays: the audio MA has taken from us on this
/// play, less what the speaker has played of it (MA's `elapsed_time`, brought up to now).
struct Lag {
    cid: String,
    /// Our clock minus MA's (smallest seen: the reading taken soonest after an update).
    offset: Option<f64>,
    /// Smallest delay so far: what it runs at when all is well.
    base: Option<f32>,
    at: Instant,
    /// Latest delay measured, and readings since the last hold.
    last: Option<f32>,
    readings: u32,
    /// When we last held back audio (see `catch_up`), and whether we ever have.
    held_at: Option<Instant>,
}

impl Lag {
    fn new() -> Self {
        use rand::Rng;
        let mut r = rand::thread_rng();
        Self { cid: (0..8).map(|_| char::from(b'a' + r.gen_range(0..26))).collect(), offset: None, base: None, at: Instant::now(), last: None, readings: 0, held_at: None }
    }

    /// Speakers fill their buffer with everything sent before they start playing (a Bluetooth
    /// bridge waking its speaker took 9 s: measured 10 s behind) and pile up more with every
    /// dropout, and never drain it while the stream is live. So when it runs well behind
    /// `target`, hold back the difference: it plays out the backlog meanwhile and carries on
    /// from live. Draining it right down made that speaker run dry and Music Assistant stop,
    /// hence the target of a few seconds. It's a jump in the music: once at the start, then
    /// (Low latency only) for big slips, at most once a minute and never during a transition.
    fn catch_up(&mut self, core: &Core, lag: f32, target: f32, smooth: bool) {
        self.readings += 1;
        let excess = lag - target;
        if self.readings < 2 || excess < 1.5 {
            return;
        }
        if let Some(t) = self.held_at {
            let busy = core.engine.lock().transition.is_some() || crate::cast::mix_coming(core);
            if smooth || busy || excess < 3.0 || t.elapsed() < Duration::from_secs(60) {
                return;
            }
        }
        self.hold(core, excess);
    }

    fn hold(&mut self, core: &Core, secs: f32) {
        // Some speakers give up on a stream that's silent for long: big backlogs go in steps.
        core.live.hold_back(&self.cid, secs.min(10.0));
        self.held_at = Some(Instant::now());
        self.readings = 0;
        self.base = None;
    }

    /// (delay, how much it has slipped since the start) from a `player_queues/get` reply.
    fn measure(&mut self, core: &Core, q: &Value) -> Option<(f32, f32)> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
        let (elapsed, updated) = (q["elapsed_time"].as_f64()?, q["elapsed_time_last_updated"].as_f64()?);
        let off = self.offset.map_or(now - updated, |o: f64| o.min(now - updated));
        self.offset = Some(off);
        let sent = core.live.sent_bytes(&self.cid)? as f64 / crate::livestream::MP3_BYTES_PER_SEC;
        // Give it a few seconds to settle, and a couple of readings for the clock offset.
        if self.at.elapsed() < Duration::from_secs(6) || elapsed < 1.0 {
            return None;
        }
        let played = elapsed + (now - off - updated).max(0.0);
        let lag = (sent - played).max(0.0) as f32;
        self.last = Some(lag);
        let base = self.base.map_or(lag, |b| b.min(lag));
        self.base = Some(base);
        Some((lag, lag - base))
    }
}

fn player(s: &Saved, id: &str) -> anyhow::Result<Value> {
    call(s, "players/get", json!({ "player_id": id }))
}

/// Play the live mix on a Music Assistant player until stopped (or someone plays something else
/// on it).
pub fn session(core: &Arc<Core>, dev: &Device, base: &crate::share::Running, mute_local: bool, ctl: Receiver<Ctl>) -> anyhow::Result<()> {
    let s = session_cfg()?;
    let id = dev.id.trim_start_matches("ma:").to_string();
    let _hold = crate::livestream::Hub::hold(core);
    let _awake = crate::awake::keep_awake("Playing to a Music Assistant speaker");
    // MP3: Music Assistant reads it like an internet radio station and passes it on to the speaker
    // (each speaker type buffers in its own way, so this is never sample-tight). Whatever head
    // start we hand over sits in the speaker's buffer as delay, and MA keeps a second or two of
    // its own for radio, so it gets just enough to start on (1 s; Smooth: 3 s). If it falls
    // further behind than that (a stall), skip ahead rather than stay late.
    let smooth = core.player.lock().settings.cast_smooth;
    let (head, cap) = if smooth { (3, 8) } else { (1, 4) };
    // How far behind it should run once caught up (see `Lag::catch_up`).
    let target = if smooth { 6.0 } else { 4.0 };
    if let Some(v) = player(&s, &id)?["volume_level"].as_f64() {
        set_status(core, |st| st.volume = (v / 100.0) as f32);
    }
    // Each play is tagged, so we can tell how much audio MA has taken from us (see `Lag`).
    let play = |lag: &mut Lag| {
        *lag = Lag::new();
        let url = format!("{}/live.mp3?k={}&b={head}&l={cap}&cid={}", base.origin, base.token, lag.cid);
        call(&s, "player_queues/play_media", json!({ "queue_id": id, "media": [url], "option": "replace" }))
    };
    let mut lag = Lag::new();
    play(&mut lag)?;
    let started = Instant::now();
    let mut seen_playing = false;
    let mut not_playing_since: Option<Instant> = None;
    let mut last_poll = Instant::now();
    loop {
        match ctl.try_recv() {
            Ok(Ctl::Stop) | Err(TryRecvError::Disconnected) => {
                let _ = call(&s, "player_queues/stop", json!({ "queue_id": id }));
                return Ok(());
            }
            Ok(Ctl::Volume(v)) => {
                let _ = call(&s, "players/cmd/volume_set", json!({ "player_id": id, "volume_level": (v * 100.0).round() as i64 }));
            }
            // Back to live: hold back the excess if we know it (instant, no restart; a restart
            // makes some speakers wait seconds again), else start it over.
            Ok(Ctl::Resync) => match lag.last.filter(|l| *l > target + 0.5) {
                Some(l) => {
                    lag.hold(core, l - target);
                    set_status(core, |st| st.drift = None);
                }
                None => {
                    play(&mut lag)?;
                    set_status(core, |st| {
                        st.lag = None;
                        st.drift = None;
                    });
                    seen_playing = false;
                    not_playing_since = None;
                }
            },
            Ok(Ctl::Video(_)) => {}
            Err(TryRecvError::Empty) => {}
        }
        if last_poll.elapsed() > Duration::from_secs(3) {
            last_poll = Instant::now();
            match player(&s, &id) {
                Ok(p) => {
                    let playing = p["playback_state"].as_str().or_else(|| p["state"].as_str()) == Some("playing");
                    if playing && !seen_playing {
                        seen_playing = true;
                        set_status(core, |st| {
                            st.state = "playing".into();
                            st.note = None;
                        });
                        // Muting this computer waits until the speaker is really playing.
                        if core.cast.status().mute_local && mute_local {
                            core.engine.lock().local_mute = true;
                        }
                    }
                    if playing {
                        if let Ok(q) = call(&s, "player_queues/get", json!({ "queue_id": id })) {
                            if let Some((l, d)) = lag.measure(core, &q) {
                                set_status(core, |st| {
                                    st.lag = Some(l);
                                    st.drift = Some(d);
                                });
                                lag.catch_up(core, l, target, smooth);
                            }
                        }
                    }
                    if let Some(v) = p["volume_level"].as_f64() {
                        let v = (v / 100.0) as f32;
                        if (core.cast.status().volume - v).abs() > 0.005 {
                            set_status(core, |st| st.volume = v);
                        }
                    }
                    // Stopped, paused or switched to something else from Music Assistant (or Home
                    // Assistant): the session is over.
                    if playing {
                        not_playing_since = None;
                    } else {
                        let since = *not_playing_since.get_or_insert_with(Instant::now);
                        let grace = if seen_playing { 8 } else { 25 };
                        if since.elapsed() > Duration::from_secs(grace) && started.elapsed() > Duration::from_secs(grace) {
                            if !seen_playing {
                                bail!("{} didn't start playing", dev.name);
                            }
                            return Ok(());
                        }
                    }
                }
                Err(e) if started.elapsed() > Duration::from_secs(20) => return Err(e),
                Err(_) => {}
            }
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}
