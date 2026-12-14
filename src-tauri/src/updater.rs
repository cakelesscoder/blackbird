//! Updates: checks GitHub for a newer release (at start and every few hours, if allowed),
//! tells the UI, and on your say-so downloads this platform's build, checks its SHA-256
//! against the one GitHub publishes, installs it and restarts.
//!
//! - Linux: the tarball's binary replaces the running one (renaming over a running binary is
//!   fine on Linux), then the app restarts.
//! - Windows: the MSI runs with a progress window once the app has quit, then starts Skylark.
//! - macOS: the dmg's Skylark.app replaces the running bundle once the app has quit, then it opens.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, State};

use crate::config;
use crate::player::Core;

const REPO: &str = "cakelesscoder/deckify";
const EVERY: Duration = Duration::from_secs(6 * 3600);

type R<T> = Result<T, String>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    /// Look for updates at start and every six hours.
    pub auto_check: bool,
    /// A version you chose to skip (no reminders for it).
    pub skip: Option<String>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self { auto_check: true, skip: None }
    }
}

fn settings_path() -> PathBuf {
    config::config_dir().join("updates.json")
}

fn settings() -> UpdateSettings {
    config::load(&settings_path()).unwrap_or_default()
}

#[derive(Clone, Debug, Serialize)]
pub struct Release {
    pub version: String,
    pub name: String,
    pub notes: String,
    pub url: String,
    pub published: String,
    /// This platform's download, if the release has one.
    pub asset: Option<Asset>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateStatus {
    pub current: String,
    pub latest: Option<Release>,
    /// The latest is newer than this build.
    pub available: bool,
    pub checked_at: Option<i64>,
    pub error: Option<String>,
    /// Why this build can't update itself (a dev build, or installed somewhere read-only).
    pub cant_install: Option<String>,
    pub settings: UpdateSettings,
}

#[derive(Default)]
pub struct Updater {
    last: parking_lot::Mutex<Option<(i64, Result<Release, String>)>>,
    busy: std::sync::atomic::AtomicBool,
}

pub fn current() -> &'static str {
    // SKYLARK_UPDATE_AS pretends to be another version (for testing updates).
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| std::env::var("SKYLARK_UPDATE_AS").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into()))
}

/// "0.3.10" → [0, 3, 10]; anything after a "-" (pre-release) is ignored.
fn parse(v: &str) -> Vec<u64> {
    v.trim_start_matches('v').split('-').next().unwrap_or("").split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

pub fn newer(a: &str, b: &str) -> bool {
    parse(a) > parse(b)
}

fn asset_matches(name: &str) -> bool {
    let n = name.to_lowercase();
    if cfg!(target_os = "linux") {
        n.ends_with("linux-x86_64.tar.gz") && cfg!(target_arch = "x86_64")
    } else if cfg!(target_os = "windows") {
        n.ends_with(".msi") && n.contains("x64")
    } else if cfg!(target_os = "macos") {
        n.ends_with(".dmg") && (n.contains("aarch64") == cfg!(target_arch = "aarch64"))
    } else {
        false
    }
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("Skylark/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .expect("http client")
}

async fn fetch_latest() -> anyhow::Result<Release> {
    let r = http()
        .get(format!("https://api.github.com/repos/{REPO}/releases/latest"))
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .context("couldn't reach GitHub")?;
    if !r.status().is_success() {
        bail!("GitHub said {}", r.status());
    }
    let v: Value = r.json().await?;
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let asset = v.get("assets").and_then(Value::as_array).into_iter().flatten().find(|a| a.get("name").and_then(Value::as_str).is_some_and(asset_matches)).map(|a| Asset {
        name: a["name"].as_str().unwrap_or("").into(),
        url: a.get("browser_download_url").and_then(Value::as_str).unwrap_or("").into(),
        size: a.get("size").and_then(Value::as_u64).unwrap_or(0),
        sha256: a.get("digest").and_then(Value::as_str).and_then(|d| d.strip_prefix("sha256:")).map(str::to_lowercase),
    });
    Ok(Release { version: s("tag_name").trim_start_matches('v').into(), name: s("name"), notes: s("body"), url: s("html_url"), published: s("published_at"), asset })
}

/// Why this copy can't replace itself, if it can't.
fn cant_install() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let s = exe.to_string_lossy();
    if s.contains("/target/") || s.contains("\\target\\") {
        return Some("This is a development build; update it from source.".into());
    }
    #[cfg(target_os = "linux")]
    {
        let dir = exe.parent()?;
        let probe = dir.join(".skylark-update-probe");
        if std::fs::write(&probe, b"").is_err() {
            return Some(format!("Skylark is installed in {}, which this user can't write to. Install the update with your package manager or the release's install.sh.", dir.display()));
        }
        let _ = std::fs::remove_file(probe);
    }
    #[cfg(target_os = "macos")]
    {
        if app_bundle().is_none() {
            return Some("Skylark isn't running from an app bundle.".into());
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf)
}

impl Updater {
    pub fn status(&self) -> UpdateStatus {
        let last = self.last.lock().clone();
        let (checked_at, latest, error) = match last {
            Some((at, Ok(r))) => (Some(at), Some(r), None),
            Some((at, Err(e))) => (Some(at), None, Some(e)),
            None => (None, None, None),
        };
        let available = latest.as_ref().is_some_and(|r| newer(&r.version, current()));
        UpdateStatus { current: current().into(), latest, available, checked_at, error, cant_install: cant_install(), settings: settings() }
    }

    pub async fn check(&self) -> UpdateStatus {
        let r = fetch_latest().await.map_err(|e| format!("{e:#}"));
        *self.last.lock() = Some((chrono::Utc::now().timestamp(), r));
        self.status()
    }
}

/// Checks at start (after a short wait) and every six hours while auto-check is on, and tells
/// the UI when there's a version you haven't skipped.
pub fn spawn(core: Arc<Core>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            let s = settings();
            if s.auto_check {
                let st = core.updater.check().await;
                if let (true, Some(r)) = (st.available, &st.latest) {
                    if s.skip.as_deref() != Some(r.version.as_str()) {
                        let _ = core.app.emit("update-available", &st);
                    }
                }
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}

/// Download with progress events ("update-progress": [got, total]) and check the SHA-256.
async fn download(app: &AppHandle, asset: &Asset, to: &Path) -> anyhow::Result<()> {
    use sha2::Digest;
    use tokio::io::AsyncWriteExt;
    let mut resp = http().get(&asset.url).send().await.context("couldn't download the update")?.error_for_status()?;
    let total = resp.content_length().unwrap_or(asset.size);
    let mut file = tokio::fs::File::create(to).await?;
    let mut hash = sha2::Sha256::new();
    let mut got = 0u64;
    let mut last_emit = std::time::Instant::now();
    while let Some(chunk) = resp.chunk().await? {
        hash.update(&chunk);
        file.write_all(&chunk).await?;
        got += chunk.len() as u64;
        if last_emit.elapsed() > Duration::from_millis(150) {
            let _ = app.emit("update-progress", (got, total));
            last_emit = std::time::Instant::now();
        }
    }
    file.flush().await?;
    let _ = app.emit("update-progress", (got, total));
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    match &asset.sha256 {
        Some(want) if *want != digest => bail!("the download is damaged (checksum mismatch), so it wasn't installed"),
        Some(_) => Ok(()),
        None => bail!("GitHub didn't publish a checksum for this file, so Skylark won't install it automatically; download it from the release page"),
    }
}

#[cfg(target_os = "linux")]
fn install(file: &Path, _work: &Path) -> anyhow::Result<()> {
    use std::io::Read;
    let exe = std::env::current_exe()?;
    let dir = exe.parent().ok_or_else(|| anyhow!("no install folder"))?;
    let gz = flate2::read::GzDecoder::new(std::fs::File::open(file)?);
    let mut ar = tar::Archive::new(gz);
    let staged = dir.join(".skylark-update");
    let mut found = false;
    for entry in ar.entries()? {
        let mut e = entry?;
        let p = e.path()?.into_owned();
        if p.file_name().is_some_and(|n| n == "skylark" || n == "deckify") && e.header().entry_type().is_file() {
            let mut bytes = Vec::new();
            e.read_to_end(&mut bytes)?;
            if bytes.len() < 1_000_000 || &bytes[..4] != b"\x7fELF" {
                bail!("the update doesn't contain a Skylark program");
            }
            std::fs::write(&staged, bytes)?;
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
            found = true;
        } else if p.file_name().is_some_and(|n| n == "skylark.png") {
            // Keep the menu icon current, if it's where install.sh put it.
            if let Some(icon) = dirs::data_dir().map(|d| d.join("icons/hicolor/512x512/apps/skylark.png")).filter(|i| i.exists()) {
                let mut bytes = Vec::new();
                e.read_to_end(&mut bytes)?;
                let _ = std::fs::write(icon, bytes);
            }
        }
    }
    if !found {
        bail!("the update doesn't contain a Skylark program");
    }
    // Atomic swap: the running process keeps its (now unlinked) old file.
    std::fs::rename(&staged, &exe).context("couldn't replace the program")?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn install(file: &Path, work: &Path) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    let exe = std::env::current_exe()?;
    // Runs once Skylark has quit: install with a progress window, then start the new version.
    let script = work.join("install.cmd");
    std::fs::write(
        &script,
        format!(
            "@echo off\r\n:wait\r\ntasklist /FI \"PID eq {pid}\" | find \"{pid}\" >nul && (timeout /t 1 /nobreak >nul & goto wait)\r\nmsiexec /i \"{msi}\" /passive /norestart\r\nstart \"\" \"{exe}\"\r\n",
            pid = std::process::id(),
            msi = file.display(),
            exe = exe.display()
        ),
    )?;
    const DETACHED: u32 = 0x0000_0008;
    const NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("cmd").arg("/C").arg(&script).creation_flags(DETACHED | NO_WINDOW).spawn().context("couldn't start the installer")?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn install(file: &Path, work: &Path) -> anyhow::Result<()> {
    let bundle = app_bundle().ok_or_else(|| anyhow!("Skylark isn't running from an app bundle"))?;
    let mount = work.join("mnt");
    std::fs::create_dir_all(&mount)?;
    let ok = std::process::Command::new("hdiutil").args(["attach", "-nobrowse", "-readonly", "-mountpoint"]).arg(&mount).arg(file).status()?.success();
    if !ok {
        bail!("couldn't open the disk image");
    }
    let app = std::fs::read_dir(&mount)?.filter_map(Result::ok).map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "app"));
    let Some(app) = app else {
        let _ = std::process::Command::new("hdiutil").args(["detach", "-quiet"]).arg(&mount).status();
        bail!("the disk image has no app in it");
    };
    let staged = work.join("Skylark.app");
    let _ = std::fs::remove_dir_all(&staged);
    let ok = std::process::Command::new("ditto").arg(&app).arg(&staged).status()?.success();
    let _ = std::process::Command::new("hdiutil").args(["detach", "-quiet"]).arg(&mount).status();
    if !ok {
        bail!("couldn't copy the new app");
    }
    // Once Skylark has quit: swap the bundles and open the new one.
    let script = work.join("install.sh");
    let q = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', "'\\''"));
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nwhile kill -0 {pid} 2>/dev/null; do sleep 0.5; done\nrm -rf {old}.old && mv {old} {old}.old && mv {new} {old} && rm -rf {old}.old\nxattr -dr com.apple.quarantine {old} 2>/dev/null\nopen {old}\n",
            pid = std::process::id(),
            old = q(&bundle),
            new = q(&staged)
        ),
    )?;
    std::process::Command::new("/bin/sh").arg(&script).spawn().context("couldn't start the installer")?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn install(_file: &Path, _work: &Path) -> anyhow::Result<()> {
    bail!("updates aren't supported on this system")
}

async fn update(core: &Arc<Core>) -> anyhow::Result<()> {
    if let Some(why) = cant_install() {
        bail!("{why}");
    }
    let st = core.updater.check().await;
    let r = st.latest.ok_or_else(|| anyhow!(st.error.unwrap_or_else(|| "couldn't check for updates".into())))?;
    if !newer(&r.version, current()) {
        bail!("Skylark {} is already the latest", current());
    }
    let asset = r.asset.ok_or_else(|| anyhow!("Release {} has no download for this system", r.version))?;
    let work = std::env::temp_dir().join(format!("skylark-update-{}", r.version));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;
    let file = work.join(&asset.name);
    download(&core.app, &asset, &file).await?;
    let (f, w) = (file.clone(), work.clone());
    tokio::task::spawn_blocking(move || install(&f, &w)).await??;
    let _ = core.app.emit("update-installed", &r.version);
    // Give the UI a moment to say so, then restart into the new version (the exit hook saves
    // settings; the session restores itself).
    tokio::time::sleep(Duration::from_millis(1200)).await;
    #[cfg(target_os = "linux")]
    {
        // Start the new binary once this process has gone (not alongside it: they'd fight over
        // the audio device and the saved session).
        use std::os::unix::process::CommandExt;
        let exe = std::env::current_exe()?;
        let exe = PathBuf::from(exe.to_string_lossy().trim_end_matches(" (deleted)"));
        std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("while kill -0 {} 2>/dev/null; do sleep 0.3; done; exec \"$0\"", std::process::id()))
            .arg(&exe)
            .process_group(0)
            .spawn()
            .context("couldn't schedule the restart")?;
    }
    core.app.exit(0);
    Ok(())
}

// ---------- commands ----------

type S<'a> = State<'a, Arc<Core>>;

#[tauri::command]
pub fn update_status(core: S<'_>) -> UpdateStatus {
    core.updater.status()
}

#[tauri::command]
pub async fn update_check(core: S<'_>) -> R<UpdateStatus> {
    Ok(core.updater.check().await)
}

#[tauri::command]
pub fn update_settings(auto_check: Option<bool>, skip: Option<String>, clear_skip: Option<bool>) -> R<UpdateSettings> {
    let mut s = settings();
    if let Some(a) = auto_check {
        s.auto_check = a;
    }
    if skip.is_some() {
        s.skip = skip;
    }
    if clear_skip == Some(true) {
        s.skip = None;
    }
    config::save(&settings_path(), &s).map_err(|e| format!("{e:#}"))?;
    Ok(s)
}

/// Download, verify and install the latest release, then restart. Only on your say-so: the
/// UI asks first.
#[tauri::command]
pub async fn update_install(core: S<'_>) -> R<()> {
    use std::sync::atomic::Ordering;
    if core.updater.busy.swap(true, Ordering::SeqCst) {
        return Err("An update is already being installed".into());
    }
    let r = update(&core).await.map_err(|e| format!("{e:#}"));
    core.updater.busy.store(false, Ordering::SeqCst);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_numerically() {
        assert!(newer("0.3.10", "0.3.9"));
        assert!(newer("v1.0.0", "0.9.99"));
        assert!(!newer("0.3.10", "0.3.10"));
        assert!(!newer("0.3.9", "0.3.10"));
        assert!(newer("0.4.0", "0.3.10-beta"));
    }
}
