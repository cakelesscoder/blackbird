//! Linux desktop media etiquette over D-Bus:
//!  - watch other MPRIS players: pause (or duck) when they start playing,
//!    and pause them when Deckify starts;
//!  - hold a logind idle inhibitor while music plays;
//!  - keep the screen on while the sound goes out through a display (HDMI / DisplayPort audio
//!    on a monitor or TV): when that screen powers off, its speakers go with it;
//!  - pause before the system suspends.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use dbus::arg::{OwnedFd, PropMap, RefArg};
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::Connection;
use dbus::message::MatchRule;

use crate::player::Core;

const MPRIS: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER_IFACE: &str = "org.mpris.MediaPlayer2.Player";
const TIMEOUT: Duration = Duration::from_millis(800);

pub enum BusCmd {
    /// Deckify started/stopped playing.
    Playing(bool),
}

enum Event {
    Status { owner: String, status: String },
    Owner { name: String, old: String, new: String },
    Sleep(bool),
}

#[derive(Clone)]
struct Player {
    name: String,
    status: String,
}

/// Names we must never react to: ourselves, and playerctld (which mirrors whoever is active).
fn ignored(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("deckify") || n.contains("playerctld")
}

fn pretty(name: &str) -> String {
    let base = name.trim_start_matches(MPRIS);
    let base = base.split(".instance").next().unwrap_or(base);
    let mut c = base.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => base.to_string(),
    }
}

pub fn spawn(core: Arc<Core>) -> Sender<BusCmd> {
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("media-bus".into())
        .spawn(move || {
            if let Err(e) = run(core, rx) {
                eprintln!("media bus disabled: {e}");
            }
        })
        .expect("spawn media bus");
    tx
}

fn run(core: Arc<Core>, rx: Receiver<BusCmd>) -> Result<(), dbus::Error> {
    let session = Connection::new_session()?;
    let system = Connection::new_system().ok();
    let events: Arc<StdMutex<Vec<Event>>> = Arc::new(StdMutex::new(Vec::new()));

    // Initial picture of who's out there.
    let mut players: HashMap<String, Player> = HashMap::new(); // keyed by unique bus name
    {
        let bus = session.with_proxy("org.freedesktop.DBus", "/org/freedesktop/DBus", TIMEOUT);
        let (names,): (Vec<String>,) = bus.method_call("org.freedesktop.DBus", "ListNames", ())?;
        for name in names.into_iter().filter(|n| n.starts_with(MPRIS) && !ignored(n)) {
            if let Ok((owner,)) = bus.method_call::<(String,), _, _, _>("org.freedesktop.DBus", "GetNameOwner", (name.clone(),)) {
                let status: String = session.with_proxy(name.as_str(), PATH, TIMEOUT).get(PLAYER_IFACE, "PlaybackStatus").unwrap_or_default();
                players.insert(owner, Player { name, status });
            }
        }
    }

    let ev = events.clone();
    session.add_match(
        MatchRule::new_signal("org.freedesktop.DBus.Properties", "PropertiesChanged").with_path(PATH),
        move |(iface, props, _inv): (String, PropMap, Vec<String>), _, msg| {
            if iface == PLAYER_IFACE {
                if let (Some(status), Some(sender)) = (props.get("PlaybackStatus").and_then(|v| v.0.as_str()), msg.sender()) {
                    ev.lock().unwrap().push(Event::Status { owner: sender.to_string(), status: status.to_string() });
                }
            }
            true
        },
    )?;
    let ev = events.clone();
    session.add_match(
        MatchRule::new_signal("org.freedesktop.DBus", "NameOwnerChanged"),
        move |(name, old, new): (String, String, String), _, _| {
            if name.starts_with(MPRIS) {
                ev.lock().unwrap().push(Event::Owner { name, old, new });
            }
            true
        },
    )?;
    if let Some(sys) = &system {
        let ev = events.clone();
        let _ = sys.add_match(
            MatchRule::new_signal("org.freedesktop.login1.Manager", "PrepareForSleep"),
            move |(going,): (bool,), _, _| {
                ev.lock().unwrap().push(Event::Sleep(going));
                true
            },
        );
    }

    let mut we_playing = false;
    let mut inhibitor: Option<OwnedFd> = None;
    let mut ducked = false;
    let mut started_at = Instant::now() - Duration::from_secs(60);
    // org.freedesktop.ScreenSaver inhibit cookie while playing through a display.
    let mut screen_cookie: Option<u32> = None;
    let mut screen_checked = Instant::now() - Duration::from_secs(60);
    let mut screen_warned = false;

    loop {
        session.process(Duration::from_millis(150))?;
        if let Some(sys) = &system {
            let _ = sys.process(Duration::from_millis(0));
        }

        // Commands from the player.
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                BusCmd::Playing(on) => {
                    let s = core.player.lock().settings.clone();
                    we_playing = on;
                    if on {
                        started_at = Instant::now();
                        if s.pause_others {
                            for p in players.values().filter(|p| p.status == "Playing") {
                                let _ = session.with_proxy(p.name.as_str(), PATH, TIMEOUT).method_call::<(), _, _, _>(PLAYER_IFACE, "Pause", ());
                            }
                        }
                        if s.inhibit_idle && inhibitor.is_none() {
                            inhibitor = take_inhibitor(system.as_ref());
                        }
                    } else {
                        inhibitor = None; // dropping the fd releases it
                    }
                    screen_checked = Instant::now() - Duration::from_secs(60); // look again now
                }
            }
        }

        // Screen on while the music plays through a display (checked every few seconds: the
        // output can be switched while playing).
        if screen_checked.elapsed() > Duration::from_secs(5) {
            screen_checked = Instant::now();
            let want = we_playing && core.player.lock().settings.inhibit_idle && plays_through_display();
            let saver = || session.with_proxy("org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver", TIMEOUT);
            match (want, screen_cookie) {
                (true, None) => match saver().method_call::<(u32,), _, _, _>("org.freedesktop.ScreenSaver", "Inhibit", ("Deckify", "Playing music through this display")) {
                    Ok((c,)) => {
                        eprintln!("keeping the screen on: playing through a display");
                        screen_cookie = Some(c);
                    }
                    Err(e) if !screen_warned => {
                        screen_warned = true;
                        eprintln!("screen inhibit failed: {e}");
                    }
                    Err(_) => {}
                },
                (false, Some(c)) => {
                    let _ = saver().method_call::<(), _, _, _>("org.freedesktop.ScreenSaver", "UnInhibit", (c,));
                    screen_cookie = None;
                    eprintln!("screen may sleep again");
                }
                _ => {}
            }
        }

        // Signals we collected.
        let batch: Vec<Event> = std::mem::take(&mut *events.lock().unwrap());
        for e in batch {
            match e {
                Event::Owner { name, old, new } => {
                    if !old.is_empty() {
                        players.remove(&old);
                    }
                    if !new.is_empty() && !ignored(&name) {
                        players.insert(new, Player { name, status: String::new() });
                    }
                }
                Event::Status { owner, status } => {
                    let Some(p) = players.get_mut(&owner) else { continue }; // ourselves / playerctld / unknown
                    p.status = status.clone();
                    let name = p.name.clone();
                    let mode = core.player.lock().settings.other_media.clone();
                    // Ignore the echo of players we just paused ourselves.
                    if status == "Playing" && we_playing && started_at.elapsed() > Duration::from_millis(1500) {
                        match mode.as_str() {
                            "pause" => {
                                core.pause_all();
                                core.toast(format!("Paused while {} plays", pretty(&name)));
                            }
                            "duck" if !ducked => {
                                ducked = true;
                                core.set_duck(true);
                            }
                            _ => {}
                        }
                    }
                }
                Event::Sleep(true) => core.pause_all(),
                Event::Sleep(false) => {}
            }
        }
        // Un-duck once nobody else is playing.
        if ducked && !players.values().any(|p| p.status == "Playing") {
            ducked = false;
            core.set_duck(false);
        }
    }
}

/// Is our sound going to a display's speakers (HDMI / DisplayPort audio)? Asks the sound server
/// (PipeWire or PulseAudio, via `pactl`) which output our stream is on.
fn plays_through_display() -> bool {
    plays_through_display_pid(&std::process::id().to_string())
}

fn plays_through_display_pid(pid: &str) -> bool {
    let json = |what: &str| -> Option<serde_json::Value> {
        let out = std::process::Command::new("pactl").args(["-f", "json", "list", what]).stderr(std::process::Stdio::null()).output().ok()?;
        serde_json::from_slice(&out.stdout).ok()
    };
    let (Some(clients), Some(inputs), Some(sinks)) = (json("clients"), json("sink-inputs"), json("sinks")) else { return false };
    let ours: Vec<u64> = clients.as_array().into_iter().flatten()
        .filter(|c| c.pointer("/properties/application.process.id").and_then(|v| v.as_str()) == Some(pid))
        .filter_map(|c| c["index"].as_u64())
        .collect();
    let our_sinks: Vec<u64> = inputs.as_array().into_iter().flatten()
        // (pactl prints this one as a string)
        .filter(|i| i["client"].as_u64().or_else(|| i["client"].as_str()?.parse().ok()).is_some_and(|c| ours.contains(&c)))
        .filter_map(|i| i["sink"].as_u64())
        .collect();
    sinks.as_array().into_iter().flatten()
        .filter(|s| s["index"].as_u64().is_some_and(|i| our_sinks.contains(&i)))
        .any(|s| sink_is_display(s))
}

fn sink_is_display(s: &serde_json::Value) -> bool {
    let p = &s["properties"];
    let text = [s["name"].as_str(), s["active_port"].as_str(), s["description"].as_str(), p["device.profile.name"].as_str()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    p["device.icon_name"].as_str() == Some("video-display") || text.contains("hdmi") || text.contains("displayport")
}

fn take_inhibitor(system: Option<&Connection>) -> Option<OwnedFd> {
    let sys = system?;
    let p = sys.with_proxy("org.freedesktop.login1", "/org/freedesktop/login1", TIMEOUT);
    match p.method_call::<(OwnedFd,), _, _, _>("org.freedesktop.login1.Manager", "Inhibit", ("idle", "Deckify", "Playing music", "block")) {
        Ok((fd,)) => Some(fd),
        Err(e) => {
            eprintln!("idle inhibit failed: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    /// Which sink a running Deckify plays to: DECKIFY_PID=<pid> cargo test -- --ignored display_sink
    #[test]
    #[ignore]
    fn display_sink() {
        let pid = std::env::var("DECKIFY_PID").expect("DECKIFY_PID");
        eprintln!("through a display: {}", super::plays_through_display_pid(&pid));
        let out = std::process::Command::new("pactl").args(["-f", "json", "list", "sinks"]).output().unwrap();
        let sinks: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        for s in sinks.as_array().unwrap() {
            eprintln!("  {} display={}", s["name"], super::sink_is_display(s));
        }
    }
}
