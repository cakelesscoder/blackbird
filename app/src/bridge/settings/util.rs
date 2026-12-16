//! Small helpers shared by the settings-side modules.

use serde_json::Value;
use slint::{ModelRc, SharedString, VecModel};

use crate::bridge::shell;

pub fn strs(v: &[String]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.iter().map(SharedString::from).collect::<Vec<_>>()))
}

pub fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

pub fn js<T: serde::Serialize>(x: &T) -> Value {
    serde_json::to_value(x).unwrap_or(Value::Null)
}

pub fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

pub fn b(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(false)
}

pub fn f(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

pub fn u(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

/// "1.4 GB", "820 MB", "12 KB".
pub fn fmt_bytes(n: u64) -> String {
    let n = n as f64;
    if n >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} GB", n / 1024.0 / 1024.0 / 1024.0)
    } else if n >= 1024.0 * 1024.0 {
        format!("{:.0} MB", n / 1024.0 / 1024.0)
    } else if n >= 1024.0 {
        format!("{:.0} KB", n / 1024.0)
    } else {
        format!("{n:.0} B")
    }
}

/// A Unix time as local date and time ("16 Dec 2026, 14:05").
pub fn fmt_when(secs: i64) -> String {
    use chrono::{Local, TimeZone};
    match Local.timestamp_opt(secs, 0).single() {
        Some(t) => t.format("%-d %b %Y, %H:%M").to_string(),
        None => String::new(),
    }
}

/// An RFC 3339 date as a local date ("16 Dec 2026").
pub fn fmt_date(iso: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(iso).map(|d| d.with_timezone(&chrono::Local).format("%-d %b %Y").to_string()).unwrap_or_else(|_| iso.chars().take(10).collect())
}

pub fn hex(c: slint::Color) -> String {
    format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue())
}

pub fn color(hex: &str) -> Option<slint::Color> {
    let h = hex.trim().trim_start_matches('#');
    if h.len() < 6 {
        return None;
    }
    let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some(slint::Color::from_rgb_u8(p(0)?, p(2)?, p(4)?))
}

/// Ask the desktop for a folder (zenity / kdialog); `done(None)` when cancelled. Without either,
/// asks for the path as text.
pub fn pick_folder(title: &str, done: impl FnOnce(Option<String>) + 'static) {
    let t = title.to_string();
    shell::blocking(
        move || {
            let zen = ["--file-selection".to_string(), "--directory".into(), format!("--title={t}")];
            let kd = ["--getexistingdirectory".to_string(), dirs_home(), "--title".into(), t.clone()];
            run_dialog(&[("zenity", &zen[..]), ("kdialog", &kd[..])])
        },
        move |r| match r {
            Ok(p) => done(p),
            Err(()) => shell::prompt_text("Folder (full path)", "", "Use", done),
        },
    );
}

/// Ask the desktop for a text file; `done` gets its contents.
pub fn pick_text_file(title: &str, done: impl FnOnce(Option<String>) + 'static) {
    let t = title.to_string();
    shell::blocking(
        move || {
            let zen = ["--file-selection".to_string(), format!("--title={t}"), "--file-filter=Text files | *.txt *.cfg *.conf".into(), "--file-filter=All files | *".into()];
            let kd = ["--getopenfilename".to_string(), dirs_home(), "Text files (*.txt *.cfg *.conf)".into(), "--title".into(), t.clone()];
            run_dialog(&[("zenity", &zen[..]), ("kdialog", &kd[..])]).map(|p| p.and_then(|p| std::fs::read_to_string(p).ok()))
        },
        move |r| match r {
            Ok(text) => done(text),
            Err(()) => {
                shell::toast("No file dialog here (install zenity or kdialog): paste the text instead");
                done(None)
            }
        },
    );
}

fn dirs_home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

/// Ok(None): cancelled; Err: no dialog program.
fn run_dialog(tries: &[(&str, &[String])]) -> Result<Option<String>, ()> {
    for (bin, args) in tries {
        if let Ok(o) = std::process::Command::new(bin).args(*args).output() {
            let p = String::from_utf8_lossy(&o.stdout).trim().to_string();
            return Ok(if o.status.success() && !p.is_empty() { Some(p) } else { None });
        }
    }
    Err(())
}

thread_local! {
    static POLLS: std::cell::RefCell<std::collections::HashMap<&'static str, std::rc::Rc<slint::Timer>>> = Default::default();
}

/// Run `f` every `ms` until it returns false (one poller per name; starting it again replaces it).
pub fn poll(name: &'static str, ms: u64, mut f: impl FnMut() -> bool + 'static) {
    let t = POLLS.with(|p| p.borrow_mut().entry(name).or_insert_with(|| std::rc::Rc::new(slint::Timer::default())).clone());
    t.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(ms), move || {
        if !f() {
            POLLS.with(|p| {
                if let Some(t) = p.borrow().get(name) {
                    t.stop();
                }
            });
        }
    });
}

/// Stop a poller.
pub fn stop_poll(name: &'static str) {
    POLLS.with(|p| {
        if let Some(t) = p.borrow().get(name) {
            t.stop();
        }
    });
}
