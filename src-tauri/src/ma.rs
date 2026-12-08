//! Music Assistant: play the live mix on its speakers.
//!
//! Music Assistant (music-assistant.io, often alongside Home Assistant) drives speakers of every
//! kind: AirPlay, Sonos, Chromecast, Snapcast, DLNA, squeezelite and more. Deckify signs in once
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

/// Sign in with a Music Assistant username and password: keeps a long-lived token (a year),
/// never the password.
pub fn login(url: &str, username: &str, password: &str) -> anyhow::Result<MaStatus> {
    let url = norm_url(url);
    let server_id = info(&url)?["server_id"].as_str().ok_or_else(|| anyhow!("that isn't a Music Assistant server"))?.to_string();
    let r: Value = http()
        .post(format!("{url}/auth/login"))
        .json(&json!({ "credentials": { "username": username, "password": password }, "device_name": "Deckify" }))
        .send()
        .context("couldn't reach Music Assistant")?
        .json()
        .context("unexpected answer from Music Assistant")?;
    let short = match r["token"].as_str() {
        Some(t) if r["success"].as_bool() != Some(false) => t.to_string(),
        _ => bail!("{}", r["error"].as_str().unwrap_or("wrong username or password")),
    };
    let tmp = Saved { url: url.clone(), server_id: server_id.clone(), token: short };
    let long = call(&tmp, "auth/token/create", json!({ "name": format!("Deckify ({})", crate::cast::hostname()) }))?;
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
    // (each speaker type buffers in its own way, so this is never sample-tight).
    let url = format!("{}/live.mp3?k={}&b=4&l=10", base.origin, base.token);
    if let Some(v) = player(&s, &id)?["volume_level"].as_f64() {
        set_status(core, |st| st.volume = (v / 100.0) as f32);
    }
    let play = || call(&s, "player_queues/play_media", json!({ "queue_id": id, "media": [url.clone()], "option": "replace" }));
    play()?;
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
            Ok(Ctl::Resync) => {
                play()?;
                seen_playing = false;
                not_playing_since = None;
            }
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
