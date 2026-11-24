//! Linux desktop media etiquette over D-Bus:
//!  - watch other MPRIS players: pause (or duck) when they start playing,
//!    and pause them when Deckify starts;
//!  - hold a logind idle inhibitor while music plays;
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
                }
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
