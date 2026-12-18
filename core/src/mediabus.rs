//! Linux desktop media etiquette over D-Bus:
//!  - watch other MPRIS players: pause (or duck) when they start playing,
//!    and pause them when Blackbird starts;
//!  - keep the computer from sleeping while music plays (the screen may still turn off), on
//!    battery too, until the battery is nearly flat;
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
    /// Blackbird started/stopped playing.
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
    /// Playing since (we react only once it's kept going a moment).
    since: Option<Instant>,
    /// We already paused / ducked for this spell of playing (so playing again yourself sticks).
    acted: bool,
}

/// Another player must keep playing this long before Blackbird gets out of the way: a browser
/// tab's preview, a notification or a stray autoplay doesn't count.
const OTHER_PLAYS_FOR: Duration = Duration::from_secs(3);

/// Names we must never react to: ourselves, and playerctld (which mirrors whoever is active).
fn ignored(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("blackbird") || n.contains("playerctld")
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
                let since = (status == "Playing").then(Instant::now);
                // Already playing when we started: not something to pause for.
                players.insert(owner, Player { name, status, since, acted: true });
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
    // We paused because another player started: play again when it stops.
    let mut paused_for: Option<String> = None;
    let mut others_quiet_since: Option<Instant> = None;
    // Last time we asked the sound server whether a "playing" player is really making sound.
    let mut heard_checked = Instant::now() - Duration::from_secs(60);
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
                        // Playing again (you, or our own resume): don't resume later on top.
                        paused_for = None;
                        started_at = Instant::now();
                        if s.pause_others {
                            for p in players.values().filter(|p| p.status == "Playing") {
                                let _ = session.with_proxy(p.name.as_str(), PATH, TIMEOUT).method_call::<(), _, _, _>(PLAYER_IFACE, "Pause", ());
                            }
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
            let awake = we_playing && core.player.lock().settings.inhibit_idle;
            // Nearly flat: let go, so the system can still sleep or hibernate to save itself.
            if !awake || battery_nearly_flat() {
                inhibitor = None;
            } else if inhibitor.is_none() {
                inhibitor = take_inhibitor(system.as_ref());
            }
            let want = awake && plays_through_display();
            let saver = || session.with_proxy("org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver", TIMEOUT);
            match (want, screen_cookie) {
                (true, None) => match saver().method_call::<(u32,), _, _, _>("org.freedesktop.ScreenSaver", "Inhibit", ("Blackbird", "Playing music through this display")) {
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
                        players.insert(new, Player { name, status: String::new(), since: None, acted: false });
                    }
                }
                Event::Status { owner, status } => {
                    let Some(p) = players.get_mut(&owner) else { continue }; // ourselves / playerctld / unknown
                    if status == "Playing" {
                        if p.since.is_none() {
                            p.since = Some(Instant::now());
                            p.acted = false;
                        }
                    } else {
                        p.since = None;
                    }
                    p.status = status;
                }
                Event::Sleep(true) => core.pause_all(),
                Event::Sleep(false) => {}
            }
        }
        // Another player has kept playing a moment: pause or duck (once per spell of playing).
        let mode = core.player.lock().settings.other_media.clone();
        if we_playing && mode != "ignore" && started_at.elapsed() > Duration::from_millis(1500) {
            let candidate = players.iter().find(|(_, p)| !p.acted && p.status == "Playing" && p.since.is_some_and(|t| t.elapsed() >= OTHER_PLAYS_FOR)).map(|(o, _)| o.clone());
            // Saying it's playing isn't enough (players open in that state, browsers report a
            // silent tab): it must have sound going out. Asked at most once a second.
            let audible = candidate.filter(|_| heard_checked.elapsed() > Duration::from_secs(1)).filter(|owner| {
                heard_checked = Instant::now();
                let bus = session.with_proxy("org.freedesktop.DBus", "/org/freedesktop/DBus", TIMEOUT);
                bus.method_call::<(u32,), _, _, _>("org.freedesktop.DBus", "GetConnectionUnixProcessID", (owner.as_str(),))
                    .is_ok_and(|(pid,)| makes_sound(pid))
            });
            if let Some(p) = audible.and_then(|o| players.get_mut(&o)) {
                p.acted = true;
                let name = pretty(&p.name);
                match mode.as_str() {
                    "pause" => {
                        core.pause_all();
                        we_playing = false;
                        paused_for = Some(name.clone());
                        core.toast(format!("Paused while {name} plays: carries on when it stops"));
                    }
                    "duck" if !ducked => {
                        ducked = true;
                        core.set_duck(true);
                    }
                    _ => {}
                }
            }
        }
        let others_playing = players.values().any(|p| p.status == "Playing");
        others_quiet_since = if others_playing { None } else { others_quiet_since.or(Some(Instant::now())) };
        // Un-duck once nobody else is playing.
        if ducked && !others_playing {
            ducked = false;
            core.set_duck(false);
        }
        // Paused for another player: carry on a moment after it stops.
        if paused_for.is_some() && !we_playing && others_quiet_since.is_some_and(|t| t.elapsed() > Duration::from_millis(1200)) {
            paused_for = None;
            if !core.engine.lock().decks.iter().any(|d| d.playing) {
                core.toggle_play();
            }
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

/// Is this process (or one of its children: browsers play from a helper process) sending
/// sound right now, by the sound server's account? Unknown (no `pactl`): no.
fn makes_sound(pid: u32) -> bool {
    let json = |what: &str| -> Option<serde_json::Value> {
        let out = std::process::Command::new("pactl").args(["-f", "json", "list", what]).stderr(std::process::Stdio::null()).output().ok()?;
        serde_json::from_slice(&out.stdout).ok()
    };
    let (Some(clients), Some(inputs)) = (json("clients"), json("sink-inputs")) else { return false };
    let theirs: Vec<u64> = clients.as_array().into_iter().flatten()
        .filter(|c| c.pointer("/properties/application.process.id").and_then(|v| v.as_str()).and_then(|v| v.parse::<u32>().ok()).is_some_and(|p| descends_from(p, pid)))
        .filter_map(|c| c["index"].as_u64())
        .collect();
    inputs.as_array().into_iter().flatten().any(|i| {
        let client = i["client"].as_u64().or_else(|| i["client"].as_str()?.parse().ok());
        client.is_some_and(|c| theirs.contains(&c)) && i["corked"].as_bool() != Some(true) && i["mute"].as_bool() != Some(true)
    })
}

/// `pid` is `ancestor` or a few generations below it.
fn descends_from(mut pid: u32, ancestor: u32) -> bool {
    for _ in 0..6 {
        if pid == ancestor {
            return true;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return false };
        // The parent is the second field after the ")" that ends the command name.
        let Some(ppid) = stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse::<u32>().ok()) else { return false };
        if ppid <= 1 {
            return false;
        }
        pid = ppid;
    }
    false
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

/// Running on a battery with 5 % or less left.
fn battery_nearly_flat() -> bool {
    let Ok(dir) = std::fs::read_dir("/sys/class/power_supply") else { return false };
    dir.flatten().any(|d| {
        let read = |f: &str| std::fs::read_to_string(d.path().join(f)).unwrap_or_default().trim().to_string();
        // ("scope" is "Device" for a mouse's or headset's own battery.)
        read("type") == "Battery" && read("scope") != "Device" && read("status") == "Discharging" && read("capacity").parse::<u32>().is_ok_and(|c| c <= 5)
    })
}

/// "sleep" as well as "idle": idle daemons (swayidle) just run `systemctl suspend`, which an
/// idle lock alone doesn't stop. Closing the lid still sleeps (logind ignores the lock for it).
fn take_inhibitor(system: Option<&Connection>) -> Option<OwnedFd> {
    let sys = system?;
    let p = sys.with_proxy("org.freedesktop.login1", "/org/freedesktop/login1", TIMEOUT);
    match p.method_call::<(OwnedFd,), _, _, _>("org.freedesktop.login1.Manager", "Inhibit", ("sleep:idle", "Blackbird", "Playing music", "block")) {
        Ok((fd,)) => Some(fd),
        Err(e) => {
            eprintln!("sleep inhibit failed: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    /// Which sink a running Blackbird plays to: BLACKBIRD_PID=<pid> cargo test -- --ignored display_sink
    #[test]
    #[ignore]
    fn display_sink() {
        let pid = std::env::var("BLACKBIRD_PID").expect("BLACKBIRD_PID");
        eprintln!("through a display: {}", super::plays_through_display_pid(&pid));
        let out = std::process::Command::new("pactl").args(["-f", "json", "list", "sinks"]).output().unwrap();
        let sinks: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        for s in sinks.as_array().unwrap() {
            eprintln!("  {} display={}", s["name"], super::sink_is_display(s));
        }
    }
}
