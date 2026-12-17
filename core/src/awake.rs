//! Keep the computer from going to sleep while it's casting (the screens may still turn off).
//!
//! A cast runs on its own for hours with nobody touching the computer, so idle sleep would cut
//! it off. Each platform's "system required, display not" lock is held for as long as the
//! returned guard lives:
//!  - Linux: a logind "sleep" + "idle" inhibitor (blocks `systemctl suspend` from idle
//!    daemons like swayidle, which ignore idle-only inhibitors);
//!  - Windows: SetThreadExecutionState(ES_SYSTEM_REQUIRED) on the cast thread;
//!  - macOS: `caffeinate -i` (prevent idle system sleep) tied to our process.

pub struct KeepAwake {
    #[cfg(target_os = "linux")]
    _fd: Option<dbus::arg::OwnedFd>,
    #[cfg(target_os = "macos")]
    child: Option<std::process::Child>,
}

/// Hold the lock until the guard is dropped. On Windows the guard must stay on the thread that
/// made it (the setting belongs to the thread).
pub fn keep_awake(why: &str) -> KeepAwake {
    #[cfg(target_os = "linux")]
    {
        use dbus::blocking::Connection;
        let fd = Connection::new_system().ok().and_then(|c| {
            let p = c.with_proxy("org.freedesktop.login1", "/org/freedesktop/login1", std::time::Duration::from_secs(3));
            p.method_call::<(dbus::arg::OwnedFd,), _, _, _>("org.freedesktop.login1.Manager", "Inhibit", ("sleep:idle", "Blackbird", why, "block"))
                .map(|(fd,)| fd)
                .map_err(|e| eprintln!("sleep inhibit failed: {e}"))
                .ok()
        });
        KeepAwake { _fd: fd }
    }
    #[cfg(windows)]
    {
        let _ = why;
        // SAFETY: plain Win32 call with flag constants.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
        KeepAwake {}
    }
    #[cfg(target_os = "macos")]
    {
        let _ = why;
        let child = std::process::Command::new("/usr/bin/caffeinate")
            .args(["-i", "-w", &std::process::id().to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok();
        KeepAwake { child }
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = why;
        KeepAwake {}
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        // Linux: dropping the fd releases the inhibitor.
        #[cfg(windows)]
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
        #[cfg(target_os = "macos")]
        if let Some(c) = self.child.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[cfg(windows)]
const ES_CONTINUOUS: u32 = 0x8000_0000;
#[cfg(windows)]
const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SetThreadExecutionState(flags: u32) -> u32;
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    /// Takes the lock and checks logind lists it: cargo test -- --ignored keeps_awake
    #[test]
    #[ignore]
    fn keeps_awake() {
        let list = || String::from_utf8(std::process::Command::new("systemd-inhibit").args(["--list", "--no-pager"]).output().unwrap().stdout).unwrap();
        let g = super::keep_awake("test lock");
        let held = list();
        eprintln!("{held}");
        assert!(held.lines().any(|l| l.contains("test lock") && l.contains("sleep:idle") && l.contains("block")), "not held");
        drop(g);
        assert!(!list().contains("test lock"), "not released");
    }
}
