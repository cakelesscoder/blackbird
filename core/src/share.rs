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
    /// Guests were let in by casting (not by the user), so casting closes it again.
    cast_opened: AtomicBool,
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
    core.share.cast_opened.store(false, Ordering::Release); // the user's now: casting leaves it on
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

/// Casting opens the share page to guests (the TV shows its QR code). Returns its link.
pub fn open_for_cast(core: &Arc<Core>) -> anyhow::Result<String> {
    let r = ensure_server(core)?;
    if !core.share.guests.swap(true, Ordering::AcqRel) {
        core.share.cast_opened.store(true, Ordering::Release);
    }
    Ok(format!("{}/?k={}", r.origin, r.token))
}

/// Casting stopped: close the share page again if casting was what opened it (and sharing
/// wasn't switched on meanwhile).
pub fn end_cast(core: &Arc<Core>) {
    if core.share.cast_opened.swap(false, Ordering::AcqRel) && !core.player.lock().settings.share_on {
        core.share.guests.store(false, Ordering::Release);
        core.share.clients.lock().clear();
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
impl Share {
    /// The share server's address and key, if it's running.
    pub fn running(&self) -> Option<Arc<Running>> {
        self.running.lock().clone()
    }
}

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
        || req.headers().iter().any(|h| h.field.equiv("X-Blackbird-Key") && h.value.as_str() == key);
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
        // Cast video (see castvideo.rs): the key is in the path, since the TV asks for each
        // segment by a name relative to the playlist.
        (Method::Get, p) if p.starts_with("/hls/") => {
            let mut parts = p.trim_start_matches("/hls/").splitn(2, '/');
            let (k, name) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let resp = match (k == key).then(|| crate::castvideo::hls_file(name)).flatten() {
                Some((bytes, mime)) => Response::from_data(bytes)
                    .with_header(header("Content-Type", mime))
                    .with_header(header("Cache-Control", if mime.contains("mpegurl") { "no-store" } else { "max-age=60" }))
                    .with_header(header("Access-Control-Allow-Origin", "*")),
                None => err(404, "not found").with_header(header("Access-Control-Allow-Origin", "*")),
            };
            let _ = req.respond(resp);
            return;
        }
        (Method::Options, p) if p.starts_with("/hls/") => {
            let _ = req.respond(
                Response::empty(204)
                    .with_header(header("Access-Control-Allow-Origin", "*"))
                    .with_header(header("Access-Control-Allow-Methods", "GET, OPTIONS"))
                    .with_header(header("Access-Control-Allow-Headers", "*")),
            );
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
        (Method::Get, "/api/album") => match album(core, q.get("id").map(String::as_str).unwrap_or("")) {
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
        .unwrap_or_else(|| "Blackbird".into())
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
                "stem_map": d.stem_map,
                "cue": d.cue,
                "keylock": d.keylock,
                "loop": d.loop_start.zip(d.loop_end).map(|(a, b)| json!([a, b])),
                "loop_beats": d.loop_start.zip(d.loop_end).zip(d.bpm.filter(|b| *b > 0.0)).map(|((a, b), bpm)| ((b - a) * bpm / 60.0 * 4.0).round() / 4.0),
                "bar_jump": d.bar_jump,
                "hotcues": view.hotcues[i],
                "echo": d.echo,
                "reverb": d.reverb,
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
        "automix": view.automix.as_ref().map(|m| json!({ "to": m.to, "out_at": m.out_at, "in_at": m.in_at, "secs": m.secs, "style": m.style, "reason": m.reason, "custom": m.custom, "bar_secs": m.bar_secs })),
        "mix_due": core.mix_due_in(),
        "shuffle": view.shuffle,
        "repeat": view.repeat,
        "volume": view.volume,
        "mix_live": view.mix_live,
        "focus": view.genre_focus.as_ref().map(|g| json!({ "kind": "genre", "label": g.seed }))
            .or_else(|| view.era_focus.as_ref().map(|e| json!({ "kind": "era", "label": e.label }))),
        "pads": snap.pads.iter().enumerate().filter(|(_, p)| p.loaded).map(|(i, p)| json!({ "i": i, "name": p.name, "playing": p.playing, "pending": p.pending, "looped": p.looped, "mode": p.mode })).collect::<Vec<_>>(),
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
        return Ok(json!({ "songs": [], "albums": [], "artists": [] }));
    }
    let api = core.api.read().clone();
    let (songs, albums, artists) = match api {
        Some(api) => {
            let params = [("query".to_string(), q.to_string()), ("songCount".into(), "40".into()), ("artistCount".into(), "6".into()), ("albumCount".into(), "12".into())];
            let r = crate::host::async_runtime::block_on(api.get("search3", &params))?;
            let get = |k: &str| r.pointer(&format!("/searchResult3/{k}")).cloned().unwrap_or(json!([]));
            (get("song"), get("album"), get("artist"))
        }
        None => {
            let r = core.local.search(q);
            let get = |k: &str| r.get(k).cloned().unwrap_or(json!([]));
            (get("song"), get("album"), get("artist"))
        }
    };
    let list: Vec<Value> = songs
        .as_array()
        .map(|a| a.iter().map(|s| json!({ "song": s, "view": serde_json::from_value::<Song>(s.clone()).ok().map(|s| song_json(&s)) })).collect())
        .unwrap_or_default();
    let albums: Vec<Value> = albums.as_array().map(|a| a.iter().take(12).map(album_json).collect()).unwrap_or_default();
    let artists: Vec<Value> = artists
        .as_array()
        .map(|a| a.iter().take(6).map(|a| json!({ "id": a["id"], "name": a["name"], "albums": a["albumCount"], "cover": a["coverArt"].as_str().or(a["id"].as_str()) })).collect())
        .unwrap_or_default();
    Ok(json!({ "songs": list, "albums": albums, "artists": artists }))
}

fn album_json(a: &Value) -> Value {
    json!({
        "id": a["id"],
        "name": a["name"].as_str().or(a["title"].as_str()),
        "artist": a["artist"],
        "year": a["year"],
        "count": a["songCount"],
        "cover": a["coverArt"].as_str().or(a["id"].as_str()),
    })
}

/// All of an artist's songs, album by album, oldest first (for "add artist").
fn artist_songs(core: &Arc<Core>, id: &str) -> anyhow::Result<Vec<Value>> {
    let artist = match core.api.read().clone() {
        Some(api) => crate::host::async_runtime::block_on(api.get("getArtist", &[("id".to_string(), id.to_string())]))?.pointer("/artist").cloned(),
        None => core.local.artist(id),
    }
    .ok_or_else(|| anyhow!("no such artist"))?;
    let mut albums: Vec<Value> = artist["album"].as_array().cloned().unwrap_or_default();
    albums.sort_by_key(|a| a["year"].as_i64().unwrap_or(0));
    let mut out = Vec::new();
    for a in albums {
        if let Some(id) = a["id"].as_str() {
            out.extend(album_songs(core, id)?);
        }
    }
    Ok(out)
}

/// An album's songs, in order (for "add album").
fn album_songs(core: &Arc<Core>, id: &str) -> anyhow::Result<Vec<Value>> {
    let album = match core.api.read().clone() {
        Some(api) => crate::host::async_runtime::block_on(api.get("getAlbum", &[("id".to_string(), id.to_string())]))?.pointer("/album").cloned(),
        None => core.local.album(id),
    }
    .ok_or_else(|| anyhow!("no such album"))?;
    Ok(album["song"].as_array().cloned().unwrap_or_default())
}

fn album(core: &Arc<Core>, id: &str) -> anyhow::Result<Value> {
    let songs = album_songs(core, id)?;
    let list: Vec<Value> = songs.iter().map(|s| json!({ "song": s, "view": serde_json::from_value::<Song>(s.clone()).ok().map(|s| song_json(&s)) })).collect();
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
        "shuffle" => {
            need(p.playback, "playback control")?;
            core.set_shuffle(v["on"].as_bool().unwrap_or(false));
        }
        "repeat" => {
            need(p.playback, "playback control")?;
            core.set_repeat(match v["mode"].as_str() {
                Some(m @ ("all" | "one")) => m,
                _ => "off",
            });
        }
        "volume" => {
            need(p.playback, "playback control")?;
            core.set_volume(v["v"].as_f64().unwrap_or(1.0).clamp(0.0, 1.0) as f32);
        }
        "play_index" => {
            need(p.playback, "playback control")?;
            core.play_index(idx("i")?);
        }
        "remove" => {
            need(p.queue, "queue editing")?;
            core.queue_remove(idx("i")?);
        }
        "remove_artist" => {
            // Everything by the artist of queue entry i (the song playing now stays).
            need(p.queue, "queue editing")?;
            let i = idx("i")?;
            let song = core.player_view().queue.get(i).cloned().ok_or_else(|| anyhow!("no such queue entry"))?;
            let id = song.extra.get("artistId").and_then(Value::as_str).map(String::from);
            core.queue_remove_artist(id, song.artist.clone());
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
        "clear_played" => {
            need(p.queue, "queue editing")?;
            core.queue_clear_played();
        }
        "shuffle_upcoming" => {
            need(p.queue, "queue editing")?;
            core.queue_shuffle_upcoming();
        }
        "clear_upcoming" => {
            need(p.queue, "queue editing")?;
            core.queue_clear();
        }
        // A whole album or artist: "mix" spreads it through the rest of the queue (each song
        // where it fits), otherwise it goes at the end or next as a block.
        "add_album" | "add_artist" => {
            need(p.queue, "queue editing")?;
            let id = v["id"].as_str().unwrap_or("");
            let raw = if op == "add_album" { album_songs(core, id)? } else { artist_songs(core, id)? };
            let songs: Vec<Song> = raw.into_iter().filter_map(|s| serde_json::from_value(s).ok()).collect();
            let n = songs.len();
            if n == 0 {
                return Err(anyhow!("No songs there"));
            }
            let added = if v["mix"].as_bool().unwrap_or(false) {
                core.queue_scatter(songs)
            } else {
                core.queue_add(songs, v["next"].as_bool().unwrap_or(false));
                n
            };
            return Ok(json!({ "ok": true, "added": added }));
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
            let (d, secs) = (deck()?, v["secs"].as_f64().unwrap_or(0.0).max(0.0));
            let mut e = core.engine.lock();
            if v["bar"].as_bool().unwrap_or(false) && e.decks[d].playing {
                // Carry on from the bar nearest `secs` once this bar ends, as clicks in the app do.
                e.seek_on_bar(d, secs, false);
            } else {
                e.seek(d, secs);
            }
        }
        "deck_cue" => {
            need(p.mix, "mixing")?;
            core.engine.lock().cue(deck()?);
        }
        "deck_skip" => {
            need(p.mix, "mixing")?;
            core.skip_deck(deck()?);
        }
        "deck_hotcue" => {
            need(p.mix, "mixing")?;
            let n = v["n"].as_u64().filter(|n| (*n as usize) < crate::player::HOTCUES).ok_or_else(|| anyhow!("bad cue"))? as usize;
            core.hotcue(deck()?, n, if v["clear"].as_bool().unwrap_or(false) { "clear" } else { "press" });
        }
        "deck_loop" => {
            need(p.mix, "mixing")?;
            let d = deck()?;
            let mut e = core.engine.lock();
            match v["action"].as_str().unwrap_or("") {
                "beats" => e.loop_beats(d, v["beats"].as_f64().unwrap_or(4.0).clamp(0.125, 64.0)),
                "halve" => e.loop_scale(d, 0.5),
                "double" => e.loop_scale(d, 2.0),
                _ => e.loop_exit(d),
            }
        }
        "deck_keylock" => {
            need(p.mix, "mixing")?;
            let d = deck()?;
            let rate = core.engine.lock().out_rate;
            let st = v["on"].as_bool().unwrap_or(true).then(|| Box::new(signalsmith_stretch::Stretch::preset_default(2, rate)));
            let old = core.engine.lock().set_keylock(d, st);
            drop(old);
        }
        "deck_fx" => {
            need(p.mix, "mixing")?;
            let fx = match v["fx"].as_str() {
                Some("echo") => "echo",
                Some("reverb") => "reverb",
                _ => return Err(anyhow!("bad effect")),
            };
            core.engine.lock().set_param(deck()?, fx, v["v"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0));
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
            let r = core.queue_replan();
            return Ok(json!({ "ok": true, "replanned": r.planned, "analysing": r.analysing }));
        }
        "deck_sync" => {
            need(p.mix, "mixing")?;
            core.engine.lock().sync(deck()?);
        }
        "mix" => {
            need(p.mix, "mixing")?;
            let d = deck()?;
            let bars = v["bars"].as_f64().unwrap_or(8.0).clamp(1.0, 32.0);
            let style = crate::commands::mix_style(core, d, bars, v["style"].as_str().unwrap_or("auto"));
            core.mix_to(d, bars, style).map_err(|e| anyhow!(e.to_string()))?;
        }
        "mix_now" => {
            // Auto DJ: mix into the next track on the next bar instead of waiting.
            need(p.mix, "mixing")?;
            core.next();
        }
        "automix_adjust" => {
            need(p.mix, "mixing")?;
            if v["reset"].as_bool().unwrap_or(false) {
                core.set_mix_override(None);
                return Ok(json!({ "ok": true }));
            }
            let view = core.player_view();
            let style = |s: &str| match s {
                "BassSwap" => "bass",
                "Filter" => "filter",
                "Stems" => "stems",
                _ => "fade",
            };
            // Start from the current plan or, while Auto DJ is re-planning after the last
            // nudge, from that nudge.
            let (to_song, bar, mut bars, mut out_at, in0, mut st) = match (view.automix.as_ref(), core.mix_override()) {
                (Some(am), _) => {
                    let to_song = view.deck_songs[am.to].as_ref().ok_or_else(|| anyhow!("Nothing is cued for the next mix"))?.id.clone();
                    let bar = if am.bar_secs > 0.0 { am.bar_secs } else { 2.0 };
                    (to_song, bar, (am.secs / bar).round().max(1.0), am.out_at, am.in_at, style(&am.style).to_string())
                }
                (None, Some(o)) if view.auto => {
                    let bpm = core.snapshot().decks[view.active].bpm.filter(|b| *b > 0.0);
                    let bar = bpm.map_or(2.0, |b| 240.0 / b);
                    (o.to_song, bar, o.bars.unwrap_or(8.0), o.out_at, o.in_at.unwrap_or(0.0), o.style.unwrap_or_else(|| "bass".into()))
                }
                _ => return Err(anyhow!("Auto DJ hasn't planned the next mix yet")),
            };
            let mut in_at = Some(in0);
            // Nudges are in bars: out / in move the mix points, len changes its length.
            if let Some(n) = v["out"].as_f64() {
                let now = core.engine.lock().decks[view.active].pos_secs();
                let base = out_at.unwrap_or(now + 30.0);
                out_at = Some((base + n * bar).max(now + bar));
            }
            if let Some(n) = v["in"].as_f64() {
                in_at = Some((in0 + n * bar).max(0.0));
            }
            if let Some(n) = v["len"].as_f64() {
                bars = (bars + n).clamp(1.0, 64.0);
            }
            if let Some(s) = v["style"].as_str() {
                st = match s {
                    "bass" | "filter" | "stems" | "fade" => s.to_string(),
                    _ => return Err(anyhow!("bad style")),
                };
            }
            core.set_mix_override(Some(crate::player::MixOverride { to_song, out_at, in_at, bars: Some(bars), style: Some(st) }));
        }
        "mix_live" => {
            need(p.mix, "mixing")?;
            core.set_mix_live(v["on"].as_bool().unwrap_or(true));
        }
        "leave_focus" => {
            need(p.queue, "queue editing")?;
            core.set_genre_focus(None);
            core.set_era_focus(None);
        }
        "pad" | "pad_up" => {
            need(p.mix, "mixing")?;
            let i = idx("i")?;
            let mut e = core.engine.lock();
            if i >= e.pads.len() {
                return Err(anyhow!("bad pad"));
            }
            if op == "pad" {
                e.pad_press(i);
            } else {
                e.pad_release(i);
            }
        }
        "pads_stop" => {
            need(p.mix, "mixing")?;
            core.engine.lock().pads_stop();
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

/// A cover image's bytes and type (also used to draw the cast video).
pub fn cover_bytes(core: &Core, id: &str, size: u32) -> Option<(Vec<u8>, String)> {
    cover(core, id, size)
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
