//! A preview build's first run: copy the installed Blackbird's login and settings (never write to
//! them), so the preview starts signed in with the same library. Only under another app id.

use std::path::Path;

pub fn seed() {
    use blackbird_core::config;
    if config::app_id() == "blackbird" {
        return;
    }
    let (Some(cfg), Some(data)) = (dirs_config(), dirs_data()) else { return };
    let (src_cfg, src_data) = (cfg.join("blackbird"), data.join("blackbird"));
    let (dst_cfg, dst_data) = (config::config_dir(), config::data_dir());
    if dst_cfg.exists() || !src_cfg.exists() {
        return;
    }
    let _ = std::fs::create_dir_all(&dst_cfg);
    let _ = std::fs::create_dir_all(&dst_data);
    copy_dir(&src_cfg, &dst_cfg);
    for f in ["trackinfo.json", "loudness.json", "local_library.json"] {
        let _ = std::fs::copy(src_data.join(f), dst_data.join(f));
    }
    // Big, read-mostly: shared rather than copied.
    #[cfg(unix)]
    for d in ["models", "lyrics", "covers", "pads"] {
        let _ = std::os::unix::fs::symlink(src_data.join(d), dst_data.join(d));
    }
    // Leave other players, sleep and sharing alone while previewing.
    let settings = dst_cfg.join("settings.json");
    if let Ok(text) = std::fs::read_to_string(&settings) {
        if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text) {
            for k in ["pause_others", "inhibit_idle", "share_on", "stems_auto"] {
                if v.get(k).is_some() {
                    v[k] = false.into();
                }
            }
            let _ = std::fs::write(&settings, serde_json::to_string_pretty(&v).unwrap_or(text));
        }
    }
}

fn copy_dir(from: &Path, to: &Path) {
    let Ok(rd) = std::fs::read_dir(from) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            let _ = std::fs::create_dir_all(to.join(e.file_name()));
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            let _ = std::fs::copy(&p, to.join(e.file_name()));
        }
    }
}

fn dirs_config() -> Option<std::path::PathBuf> {
    blackbird_core::config::config_dir().parent().map(Path::to_path_buf)
}

fn dirs_data() -> Option<std::path::PathBuf> {
    blackbird_core::config::data_dir().parent().map(Path::to_path_buf)
}
