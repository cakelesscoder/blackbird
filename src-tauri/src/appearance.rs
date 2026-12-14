//! See-through window and, on niri, the blur behind it (same method as Nexus Local).
//!
//! The window is created with an RGBA surface; `set_window_color` keeps it opaque in the
//! theme's colour, or clears it (alpha 00) for See-through. Blur behind the window is the
//! compositor's: on niri the app keeps its own file (~/.config/niri/skylark.kdl), included once
//! from config.kdl, and checks every change with `niri validate`, undoing it if rejected.

use std::path::PathBuf;

fn parse_hex(s: &str) -> Option<tauri::window::Color> {
    let h = s.trim().strip_prefix('#')?;
    if h.len() != 6 && h.len() != 8 {
        return None;
    }
    let v = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    let a = if h.len() == 8 { v(6)? } else { 255 };
    Some(tauri::window::Color(v(0)?, v(2)?, v(4)?, a))
}

/// The window's own background: `#rrggbb`, or `#rrggbb00` for see-through.
#[tauri::command]
pub fn set_window_color(window: tauri::WebviewWindow, color: String) -> Result<(), String> {
    let c = parse_hex(&color).ok_or("not a #rrggbb or #rrggbbaa colour")?;
    window.set_background_color(Some(c)).map_err(|e| e.to_string())
}

const NIRI_FILE: &str = "skylark.kdl";
const INCLUDE: &str = "include \"skylark.kdl\"";

fn niri_dir() -> Option<PathBuf> {
    std::env::var_os("NIRI_SOCKET")?;
    let d = dirs::config_dir()?.join("niri");
    d.join("config.kdl").is_file().then_some(d)
}

fn niri_validate() -> Result<(), String> {
    let out = std::process::Command::new("niri").arg("validate").output().map_err(|e| format!("couldn't run niri: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stderr);
    Err(text.lines().map(str::trim).filter(|l| l.contains('×')).last().unwrap_or("niri rejected the change").split('×').last().unwrap_or("").trim().to_string())
}

fn niri_text(mode: &str, strength: Option<u8>) -> String {
    let effect = match mode {
        "windows" => "background-effect { blur true; xray false; }",
        "wallpaper" => "background-effect { blur true; xray true; }",
        _ => "background-effect { blur false; }",
    };
    let mut s = format!(
        "// Written by Skylark (Settings → Appearance → Transparency). Changes here are replaced.\nwindow-rule {{\n    match app-id=\"^skylark$\"\n    {effect}\n}}\n"
    );
    if let Some(n) = strength {
        // niri's blur strength is global: it applies to every blurred window.
        let (passes, offset) = match n.clamp(1, 5) {
            1 => (1, 2.0),
            2 => (2, 2.5),
            3 => (3, 3.0),
            4 => (3, 4.5),
            _ => (4, 5.0),
        };
        s += &format!("blur {{\n    passes {passes}\n    offset {offset:.1}\n}}\n");
    }
    s
}

/// Blur behind the window on niri: mode "off" | "windows" | "wallpaper"; strength 1–5 sets
/// niri's (global) blur strength, None leaves it to the niri config. Returns a note to show.
#[tauri::command]
pub fn set_niri_blur(mode: String, strength: Option<u8>) -> Result<String, String> {
    let dir = niri_dir().ok_or("Blur behind the window is set by the window manager. This works on niri; on other desktops, use its own blur setting.")?;
    let cfg_path = dir.join("config.kdl");
    let file_path = dir.join(NIRI_FILE);
    let cfg_before = std::fs::read_to_string(&cfg_path).map_err(|e| e.to_string())?;
    let file_before = std::fs::read_to_string(&file_path).ok();
    let mut cfg = cfg_before.clone();
    // From when Skylark was Deckify: its include becomes Skylark's.
    if cfg.contains("include \"deckify.kdl\"") {
        cfg = cfg.replace("include \"deckify.kdl\"", INCLUDE).replace("// Deckify's own settings", "// Skylark's own settings");
        let _ = std::fs::remove_file(dir.join("deckify.kdl"));
    }
    if !cfg.contains(INCLUDE) {
        if !cfg.ends_with('\n') {
            cfg.push('\n');
        }
        cfg += &format!("\n// Skylark's own settings (blur behind its window).\n{INCLUDE}\n");
    }
    let restore = |why: String| {
        let _ = std::fs::write(&cfg_path, &cfg_before);
        match &file_before {
            Some(t) => {
                let _ = std::fs::write(&file_path, t);
            }
            None => {
                let _ = std::fs::remove_file(&file_path);
            }
        }
        why
    };
    if cfg != cfg_before {
        let backup = dir.join(format!("config.kdl.bak-skylark-{}", chrono::Local::now().format("%Y%m%d-%H%M%S")));
        std::fs::write(&backup, &cfg_before).map_err(|e| e.to_string())?;
    }
    std::fs::write(&file_path, niri_text(&mode, strength)).map_err(|e| e.to_string())?;
    std::fs::write(&cfg_path, &cfg).map_err(|e| restore(e.to_string()))?;
    match niri_validate() {
        Ok(()) => Ok(String::new()),
        Err(_) if strength.is_some() => {
            // The niri config (or another app, such as Nexus Local) already sets `blur { }`.
            std::fs::write(&file_path, niri_text(&mode, None)).map_err(|e| restore(e.to_string()))?;
            niri_validate().map_err(restore)?;
            Ok("Blur strength is already set elsewhere in your niri config (or by Nexus Local), so that one is used.".into())
        }
        Err(e) => Err(restore(e)),
    }
}

/// Whether niri blur can be managed here, and what's set now.
#[tauri::command]
pub fn niri_blur_state() -> serde_json::Value {
    let Some(dir) = niri_dir() else { return serde_json::json!({ "available": false }) };
    let text = std::fs::read_to_string(dir.join(NIRI_FILE)).unwrap_or_default();
    let mode = if text.contains("xray true") {
        "wallpaper"
    } else if text.contains("blur true") {
        "windows"
    } else {
        "off"
    };
    serde_json::json!({ "available": true, "mode": mode })
}

#[cfg(test)]
mod tests {
    /// Against a copy of ~/.config: `NIRI_TEST_DIR=<copy> cargo test --lib niri -- --ignored`
    #[test]
    #[ignore]
    fn niri_include_rule_and_validate() {
        let dir = std::env::var("NIRI_TEST_DIR").expect("NIRI_TEST_DIR");
        std::env::set_var("XDG_CONFIG_HOME", &dir);
        let niri = std::path::Path::new(&dir).join("niri");
        assert_eq!(super::niri_blur_state()["mode"], "off");
        super::set_niri_blur("wallpaper".into(), None).unwrap();
        super::set_niri_blur("windows".into(), None).unwrap();
        let cfg = std::fs::read_to_string(niri.join("config.kdl")).unwrap();
        assert_eq!(cfg.matches("include \"skylark.kdl\"").count(), 1);
        assert_eq!(super::niri_blur_state()["mode"], "windows");
    }

    #[test]
    fn colours() {
        assert_eq!(super::parse_hex("#0a0b0f00").map(|c| c.3), Some(0));
        assert_eq!(super::parse_hex("#0a0b0f").map(|c| c.3), Some(255));
        assert!(super::parse_hex("red").is_none());
    }
}
