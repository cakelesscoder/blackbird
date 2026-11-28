//! "Share": a small web server on the local network so people can scan a QR
//! code and see / edit the queue, control playback and do simple mixing from
//! their phone. It also serves the live mix stream used for casting.
//!
//! Access needs the random key in the QR link (`?k=`); without it only the
//! app icon is served. Guests can be limited to viewing.

use std::collections::HashMap;
use std::io::Read;
use std::net::{IpAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::player::{Core, Song};

const PAGE: &str = include_str!("share.html");
const ICON: &[u8] = include_bytes!("../icons/128x128.png");
const PORTS: [u16; 3] = [7311, 7312, 7313];

pub struct Running {
    server: Arc<Server>,
    pub origin: String,
    pub token: String,
}

#[derive(Default)]
pub struct Share {
    running: Mutex<Option<Arc<Running>>>,
    /// Guests (the QR link) are allowed in. Off while only casting.
    guests: AtomicBool,
    perms: Mutex<Perms>,
    clients: Mutex<HashMap<IpAddr, (Instant, String)>>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Perms {
    pub queue: bool,
    pub playback: bool,
    pub mix: bool,
}

impl Default for Perms {
    fn default() -> Self {
        Self { queue: true, playback: true, mix: true }
    }
}

#[derive(Serialize)]
pub struct ShareStatus {
    pub on: bool,
    pub url: Option<String>,
    pub qr_svg: Option<String>,
    pub perms: Perms,
    pub clients: Vec<String>,
    pub listeners: usize,
    /// A local firewall that probably blocks phones from reaching us.
    pub firewall: Option<String>,
    /// The subnet guests come from, for the firewall hint (e.g. 192.168.0.0/24).
    pub subnet: Option<String>,
}

/// Is a host firewall active that drops incoming connections by default?
fn firewall() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let active = |unit: &str| std::process::Command::new("systemctl").args(["is-active", "--quiet", unit]).status().is_ok_and(|s| s.success());
        if active("ufw") {
            return Some("ufw".into());
        }
        if active("firewalld") {
            return Some("firewalld".into());
        }
    }
    None
}

pub fn status(core: &Core) -> ShareStatus {
    let on = core.share.guests.load(Ordering::Acquire);
    let r = core.share.running.lock().clone();
    let url = r.filter(|_| on).map(|r| format!("{}/?k={}", r.origin, r.token));
    let qr_svg = url.as_ref().and_then(|u| qr_svg(u));
    let cutoff = Instant::now() - Duration::from_secs(12);
    let clients = {
        let mut c = core.share.clients.lock();
        c.retain(|_, (t, _)| *t > cutoff);
        let mut v: Vec<String> = c.values().map(|(_, n)| n.clone()).collect();
        v.sort();
        v
    };
    let subnet = lan_ip().and_then(|ip| match ip {
        IpAddr::V4(v) => Some(format!("{}.{}.{}.0/24", v.octets()[0], v.octets()[1], v.octets()[2])),
        IpAddr::V6(_) => None,
    });
    ShareStatus { on, url, qr_svg, perms: *core.share.perms.lock(), clients, listeners: core.live.listeners(), firewall: firewall(), subnet }
}

pub fn start(core: &Arc<Core>) -> anyhow::Result<ShareStatus> {
    ensure_server(core)?;
    core.share.guests.store(true, Ordering::Release);
    remember(core, true);
    Ok(status(core))
}

pub fn stop(core: &Arc<Core>) {
    core.share.guests.store(false, Ordering::Release);
    core.share.clients.lock().clear();
    remember(core, false);
    let casting = matches!(core.cast.status().state.as_str(), "connecting" | "playing");
    if !casting {
        if let Some(r) = core.share.running.lock().take() {
            r.server.unblock();
        }
    }
}

fn remember(core: &Core, on: bool) {
    let changed = {
        let mut p = core.player.lock();
        let c = p.settings.share_on != on;
        p.settings.share_on = on;
        c
    };
    if changed {
        core.save_settings();
    }
}

pub fn set_perms(core: &Core, p: Perms) {
    *core.share.perms.lock() = p;
}

/// Start the HTTP server if it isn't running. Returns its origin and key.
pub fn ensure_server(core: &Arc<Core>) -> anyhow::Result<Arc<Running>> {
    if let Some(r) = core.share.running.lock().clone() {
        return Ok(r);
    }
    let ip = lan_ip().ok_or_else(|| anyhow!("not connected to a network"))?;
    let server = PORTS
        .iter()
        .find_map(|p| Server::http(("0.0.0.0", *p)).ok())
        .map(Ok)
        .unwrap_or_else(|| Server::http("0.0.0.0:0"))
        .map_err(|e| anyhow!("couldn't start the share server: {e}"))?;
    let port = server.server_addr().to_ip().map(|a| a.port()).context("no port")?;
    let token: String = {
        use rand::Rng;
        const A: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
        let mut r = rand::thread_rng();
        (0..10).map(|_| A[r.gen_range(0..A.len())] as char).collect()
    };
    let running = Arc::new(Running { server: Arc::new(server), origin: format!("http://{ip}:{port}"), token });
    *core.share.running.lock() = Some(running.clone());
    let (srv, core2, key) = (running.server.clone(), core.clone(), running.token.clone());
    std::thread::Builder::new()
        .name("share".into())
        .spawn(move || {
            for req in srv.incoming_requests() {
                let (core, key) = (core2.clone(), key.clone());
                let _ = std::thread::Builder::new().name("share-req".into()).spawn(move || handle(&core, &key, req));
            }
        })?;
    Ok(running)
}

/// The address other devices on the network can reach us at.
fn lan_ip() -> Option<IpAddr> {
    // Connecting a UDP socket sends nothing; it just picks the outgoing interface.
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("10.255.255.255:1").or_else(|_| s.connect("8.8.8.8:80")).ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

fn qr_svg(text: &str) -> Option<String> {
    use qrcode::render::svg;
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M).ok()?;
    Some(code.render::<svg::Color>().quiet_zone(true).min_dimensions(220, 220).dark_color(svg::Color("#111")).light_color(svg::Color("#fff")).build())
}

// ---------------- requests ----------------

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("valid header")
}

fn json_resp(v: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_data(v.to_string().into_bytes())
        .with_header(header("Content-Type", "application/json"))
        .with_header(header("Cache-Control", "no-store"))
}

fn err(code: u16, msg: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    json_resp(&json!({ "error": msg })).with_status_code(code)
}

fn query(url: &str) -> HashMap<String, String> {
    let q = url.split_once('?').map(|(_, q)| q).unwrap_or("");
    reqwest::Url::parse(&format!("http://x/?{q}")).map(|u| u.query_pairs().into_owned().collect()).unwrap_or_default()
}

fn handle(core: &Arc<Core>, key: &str, mut req: Request) {
    let url = req.url().to_string();
    let path = url.split('?').next().unwrap_or("/").to_string();
    let q = query(&url);
    let authed = q.get("k").map(String::as_str) == Some(key)
        || req.headers().iter().any(|h| h.field.equiv("X-Deckify-Key") && h.value.as_str() == key);
    let guests = core.share.guests.load(Ordering::Acquire);

    match (req.method(), path.as_str()) {
        (Method::Get, "/icon.png") => {
            let _ = req.respond(Response::from_data(ICON).with_header(header("Content-Type", "image/png")));
            return;
        }
        (Method::Get, "/live.mp3" | "/live.wav") if authed => {
            use crate::livestream::{Format, Hub};
            let (fmt, mime) = if path == "/live.wav" { (Format::Wav, "audio/wav") } else { (Format::Mp3, "audio/mpeg") };
            let backlog = q.get("b").and_then(|b| b.parse::<f32>().ok()).unwrap_or(1.0);
            let max_lag = q.get("l").and_then(|b| b.parse::<f32>().ok()).unwrap_or(3.0);
            let r = Hub::subscribe(core, fmt, backlog, max_lag, q.get("cid").cloned());
            let resp = Response::new(
                tiny_http::StatusCode(200),
                vec![header("Content-Type", mime), header("Cache-Control", "no-store"), header("Access-Control-Allow-Origin", "*")],
                r,
                None,
                None,
            );
            let _ = req.respond(resp);
            return;
        }
        _ => {}
    }
    if !guests {
        let _ = req.respond(err(403, "Sharing is off"));
        return;
    }
    if path == "/" || path == "/index.html" {
        let page = PAGE.replace("{{HOST}}", &html_escape(&host_name()));
        let _ = req.respond(Response::from_data(page.into_bytes()).with_header(header("Content-Type", "text/html; charset=utf-8")));
        return;
    }
    if !authed {
        let _ = req.respond(err(401, "This link has expired. Scan the QR code again."));
        return;
    }
    if let Some(ip) = req.remote_addr().map(|a| a.ip()) {
        let ua = req.headers().iter().find(|h| h.field.equiv("User-Agent")).map(|h| h.value.as_str().to_string()).unwrap_or_default();
        core.share.clients.lock().insert(ip, (Instant::now(), device_name(&ua, ip)));
    }

    let resp = match (req.method().clone(), path.as_str()) {
        (Method::Get, "/api/state") => json_resp(&state(core, q.get("rev").and_then(|r| r.parse().ok()))),
        (Method::Get, "/api/search") => match search(core, q.get("q").map(String::as_str).unwrap_or("")) {
            Ok(v) => json_resp(&v),
            Err(e) => err(502, &format!("{e:#}")),
        },
        (Method::Post, "/api/cmd") => {
            let mut body = String::new();
            let _ = req.as_reader().take(1 << 20).read_to_string(&mut body);
            match serde_json::from_str::<Value>(&body).map_err(|e| anyhow!(e)).and_then(|v| command(core, &v)) {
                Ok(v) => json_resp(&v),
                Err(e) => err(400, &format!("{e:#}")),
            }
        }
        (Method::Get, p) if p.starts_with("/cover/") => {
            let id = p.trim_start_matches("/cover/");
            let size = q.get("s").and_then(|s| s.parse::<u32>().ok()).unwrap_or(300).clamp(32, 1200);
            match cover(core, id, size) {
                Some((bytes, mime)) => Response::from_data(bytes).with_header(header("Content-Type", &mime)).with_header(header("Cache-Control", "max-age=86400")),
                None => err(404, "no cover"),
            }
        }
        _ => err(404, "not found"),
    };
    let _ = req.respond(resp);
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn host_name() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_else(|| "Deckify".into())
}

/// A friendly label for a connected guest ("iPhone", "Android phone"...).
fn device_name(ua: &str, ip: IpAddr) -> String {
    let kind = if ua.contains("iPhone") {
        "iPhone"
    } else if ua.contains("iPad") {
        "iPad"
    } else if ua.contains("Android") {
        "Android"
    } else if ua.contains("Mac OS") {
        "Mac"
    } else if ua.contains("Windows") {
        "Windows PC"
    } else if ua.contains("Linux") {
        "Linux PC"
    } else {
        "Device"
    };
    match ip {
        IpAddr::V4(v) => format!("{kind} #{}", v.octets()[3]),
        IpAddr::V6(_) => kind.to_string(),
    }
}

fn song_json(s: &Song) -> Value {
    json!({
        "id": s.id,
        "title": s.title,
        "artist": s.artist,
        "album": s.album,
        "duration": s.duration,
        "cover": s.extra.get("coverArt").and_then(Value::as_str),
    })
}

fn state(core: &Arc<Core>, rev: Option<u64>) -> Value {
    let view = core.player_view();
    let snap = core.snapshot();
    let perms = *core.share.perms.lock();
    let qrev = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        view.index.hash(&mut h);
        for s in &view.queue {
            s.id.hash(&mut h);
        }
        h.finish() >> 11 // keep it exact in JS numbers
    };
    // The deck you're hearing (in DJ mode that isn't always the master deck).
    let active = core.now_playing().0;
    let decks: Vec<Value> = (0..2)
        .map(|i| {
            let d = &snap.decks[i];
            json!({
                "song": view.deck_songs[i].as_ref().map(song_json),
                "playing": d.playing,
                "pos": d.pos,
                "duration": d.duration,
                "rate": d.rate,
                "bpm": d.bpm.map(|b| b * d.tempo),
                "volume": d.volume,
                "synced": d.synced,
                "loaded": d.loaded,
                "key": d.key.as_ref().map(|k| format!("{}{}", k.camelot, if k.minor { "A" } else { "B" })),
                "eq": d.eq,
                "filter": d.filter,
                "tempo": d.tempo,
                "stems": d.stems,
                "stems_ready": d.stems_ready,
                "stem_gain": d.stem_gain,
            })
        })
        .collect();
    let mut v = json!({
        "host": host_name(),
        "active": active,
        "decks": decks,
        "index": view.index,
        "rev": qrev,
        "dj": view.dj_mode,
        "auto": view.auto,
        "crossfade": view.crossfade,
        "crossfader": snap.crossfader,
        "mixing": snap.mix_progress.as_ref().map(|m| json!({ "to": m.to, "progress": m.progress })),
        "mix_play": view.mix_play,
        "mix_stems": view.mix_stems,
        "automix": view.automix.as_ref().map(|m| json!({ "to": m.to, "out_at": m.out_at, "secs": m.secs, "style": m.style, "reason": m.reason })),
        "perms": perms,
    });
    if rev != Some(qrev) {
        v["queue"] = Value::Array(view.queue.iter().map(song_json).collect());
    }
    v
}

fn search(core: &Arc<Core>, q: &str) -> anyhow::Result<Value> {
    let q = q.trim();
    if q.is_empty() {
        return Ok(json!({ "songs": [] }));
    }
    let api = core.api.read().clone();
    let songs = match api {
        Some(api) => {
            let params = [("query".to_string(), q.to_string()), ("songCount".into(), "40".into()), ("artistCount".into(), "0".into()), ("albumCount".into(), "0".into())];
            let r = tauri::async_runtime::block_on(api.get("search3", &params))?;
            r.pointer("/searchResult3/song").cloned().unwrap_or(json!([]))
        }
        None => core.local.search(q).get("song").cloned().unwrap_or(json!([])),
    };
    let list: Vec<Value> = songs
        .as_array()
        .map(|a| a.iter().map(|s| json!({ "song": s, "view": serde_json::from_value::<Song>(s.clone()).ok().map(|s| song_json(&s)) })).collect())
        .unwrap_or_default();
    Ok(json!({ "songs": list }))
}

fn need(ok: bool, what: &str) -> anyhow::Result<()> {
    if ok { Ok(()) } else { Err(anyhow!("The host turned off {what} for guests")) }
}

fn command(core: &Arc<Core>, v: &Value) -> anyhow::Result<Value> {
    let p = *core.share.perms.lock();
    let op = v["op"].as_str().unwrap_or("");
    let idx = |k: &str| v[k].as_u64().map(|x| x as usize).ok_or_else(|| anyhow!("missing {k}"));
    let deck = || v["deck"].as_u64().filter(|d| *d < 2).map(|d| d as usize).ok_or_else(|| anyhow!("bad deck"));
    match op {
        "toggle" => {
            need(p.playback, "playback control")?;
            core.toggle_play();
        }
        "next" => {
            need(p.playback, "playback control")?;
            core.next();
        }
        "prev" => {
            need(p.playback, "playback control")?;
            core.prev();
        }
        "seek" => {
            need(p.playback, "playback control")?;
            core.seek(v["secs"].as_f64().unwrap_or(0.0).max(0.0));
        }
        "play_index" => {
            need(p.playback, "playback control")?;
            core.play_index(idx("i")?);
        }
        "remove" => {
            need(p.queue, "queue editing")?;
            core.queue_remove(idx("i")?);
        }
        "move" => {
            need(p.queue, "queue editing")?;
            core.queue_move(idx("from")?, idx("to")?);
        }
        "play_next" => {
            need(p.queue, "queue editing")?;
            let i = idx("i")?;
            let cur = core.player_view().index;
            let to = cur.map_or(0, |c| if i > c { c + 1 } else { c });
            core.queue_move_many(vec![i], Some(to));
        }
        "add" => {
            need(p.queue, "queue editing")?;
            let song: Song = serde_json::from_value(v["song"].clone()).context("bad song")?;
            core.queue_add(vec![song], v["next"].as_bool().unwrap_or(false));
        }
        "crossfader" => {
            need(p.mix, "mixing")?;
            core.engine.lock().set_crossfader(v["x"].as_f64().unwrap_or(0.0).clamp(-1.0, 1.0) as f32);
        }
        "deck_toggle" => {
            need(p.mix, "mixing")?;
            core.engine.lock().toggle(deck()?);
        }
        "deck_volume" => {
            need(p.mix, "mixing")?;
            core.engine.lock().set_param(deck()?, "volume", v["v"].as_f64().unwrap_or(1.0));
        }
        "deck_eq" => {
            need(p.mix, "mixing")?;
            let (band, lo, hi, def) = match v["band"].as_str() {
                Some("low") => ("low", 0.0, 2.0, 1.0),
                Some("mid") => ("mid", 0.0, 2.0, 1.0),
                Some("high") => ("high", 0.0, 2.0, 1.0),
                Some("filter") => ("filter", -1.0, 1.0, 0.0),
                _ => return Err(anyhow!("bad band")),
            };
            core.engine.lock().set_param(deck()?, band, v["v"].as_f64().unwrap_or(def).clamp(lo, hi));
        }
        "deck_tempo" => {
            need(p.mix, "mixing")?;
            let d = deck()?;
            match v["v"].as_f64() {
                Some(t) => core.engine.lock().set_param(d, "tempo", t.clamp(0.84, 1.16)),
                None => core.engine.lock().set_param(d, "tempo_reset", 1.0),
            }
        }
        "deck_seek" => {
            need(p.mix, "mixing")?;
            core.engine.lock().seek(deck()?, v["secs"].as_f64().unwrap_or(0.0).max(0.0));
        }
        "deck_stem" => {
            need(p.mix, "mixing")?;
            let stem = v["stem"].as_u64().filter(|s| *s < 4).ok_or_else(|| anyhow!("bad stem"))? as usize;
            core.engine.lock().set_stem(deck()?, stem, v["v"].as_f64().unwrap_or(1.0).clamp(0.0, 1.0) as f32);
        }
        "stems_separate" => {
            need(p.mix, "mixing")?;
            core.stems_separate(deck()?)?;
        }
        "deck_load" => {
            need(p.mix, "mixing")?;
            let d = deck()?;
            let song: Song = match v.get("song").filter(|s| !s.is_null()) {
                Some(s) => serde_json::from_value(s.clone()).context("bad song")?,
                None => core.player_view().queue.get(idx("i")?).cloned().ok_or_else(|| anyhow!("no such song"))?,
            };
            if core.engine.lock().decks[d].playing {
                return Err(anyhow!("Deck {} is playing: pause it first", ["A", "B"][d]));
            }
            core.deck_load(d, song);
        }
        "mix_play" => {
            need(p.mix, "mixing")?;
            core.set_mix_play(v["v"].as_str().unwrap_or("varied"));
        }
        "mix_stems" => {
            need(p.mix, "mixing")?;
            core.set_mix_stems(v["on"].as_bool().unwrap_or(true));
        }
        "replan" => {
            need(p.queue, "queue editing")?;
            return Ok(json!({ "ok": true, "replanned": core.queue_replan() }));
        }
        "deck_sync" => {
            need(p.mix, "mixing")?;
            core.engine.lock().sync(deck()?);
        }
        "mix" => {
            need(p.mix, "mixing")?;
            use crate::audio::engine::MixStyle;
            let style = MixStyle::parse(v["style"].as_str().unwrap_or(""));
            let bars = v["bars"].as_f64().unwrap_or(8.0).clamp(1.0, 32.0);
            core.mix_to(deck()?, bars, style).map_err(|e| anyhow!(e.to_string()))?;
        }
        "mix_cancel" => {
            need(p.mix, "mixing")?;
            core.engine.lock().abort_transition();
        }
        "auto" => {
            need(p.mix, "mixing")?;
            core.set_auto(v["on"].as_bool().unwrap_or(true));
        }
        _ => return Err(anyhow!("unknown command")),
    }
    Ok(json!({ "ok": true }))
}

fn http() -> &'static reqwest::blocking::Client {
    static C: std::sync::OnceLock<reqwest::blocking::Client> = std::sync::OnceLock::new();
    C.get_or_init(|| reqwest::blocking::Client::builder().timeout(Duration::from_secs(15)).build().expect("http client"))
}

fn cover(core: &Core, id: &str, size: u32) -> Option<(Vec<u8>, String)> {
    if id.starts_with("la-") || id.starts_with("lt-") {
        return core.local.cover(id);
    }
    let api = core.api.read().clone()?;
    let url = api.url("getCoverArt", &[("id".into(), id.into()), ("size".into(), size.to_string())]);
    let r = http().get(url).send().ok()?.error_for_status().ok()?;
    let mime = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("image/jpeg").to_string();
    if !mime.starts_with("image/") {
        return None;
    }
    Some((r.bytes().ok()?.to_vec(), mime))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_renders() {
        let s = qr_svg("http://192.168.1.20:7311/?k=abcdefghjk").unwrap();
        assert!(s.starts_with("<?xml") || s.contains("<svg"));
    }

    #[test]
    fn query_parses() {
        let q = query("/api/search?k=abc&q=daft%20punk");
        assert_eq!(q["k"], "abc");
        assert_eq!(q["q"], "daft punk");
    }
}
