//! Hardware parametric EQ for USB DACs with a WalkPlay DSP (EPZ TP35 Pro and friends).
//!
//! The dongle exposes a vendor HID report (id 0x4B, 63 bytes each way) next to its volume
//! keys. No driver is needed on any OS: Windows and macOS hand the HID interface to any app,
//! and on Linux the only hurdle is that /dev/hidraw* is root-only until a udev rule tags it
//! `uaccess` (see [`grant_access`]).
//!
//! Protocol (from the devicePEQ project's captures of WalkPlay's own app):
//!   read  band i : 80 09 00 00 i 00            -> reply echoes 80 09 .. i, then the band
//!   write band i : 01 09 18 00 i 00 00 + 20 coeff bytes + freq u16 + Q*256 u16 + gain*256 i16 + type + 00 + tag + 00
//!   read  gain   : 80 03 00                    -> reply byte 4 = global gain (i8, dB)
//!   write gain   : 01 03 02 00 g
//!   apply + save : 01 0A 04 00 00 FF FF 00, then 01 01 01 00
//! Reply offsets below count from the first byte after the report id.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

pub const WALKPLAY_VID: u16 = 0x3302;
const REPORT: u8 = 0x4B;
const READ: u8 = 0x80;
const WRITE: u8 = 0x01;
const CMD_FLASH: u8 = 0x01;
const CMD_GAIN: u8 = 0x03;
const CMD_PEQ: u8 = 0x09;
const CMD_APPLY: u8 = 0x0A;
const CMD_VERSION: u8 = 0x0C;
const CMD_DAC_FILTER: u8 = 0x11;
const CMD_GAIN_MODE: u8 = 0x19;
/// The "Custom" EQ group every WalkPlay app writes to.
const EQ_TAG: u8 = 101;
/// After a DAC filter / gain mode change the codec drops writes for up to ~600 ms.
const DAC_SETTLE: Duration = Duration::from_millis(700);

pub const MIN_GAIN: f32 = -10.0;
pub const MAX_GAIN: f32 = 10.0;
pub const MIN_Q: f32 = 0.1;
pub const MAX_Q: f32 = 10.0;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Band {
    /// "PK" (peak), "LS" (low shelf) or "HS" (high shelf).
    pub kind: String,
    pub freq: f32,
    pub gain: f32,
    pub q: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Profile {
    /// Whole-dB pre-gain the DSP applies before the bands (it stores a signed byte).
    pub preamp: f32,
    pub bands: Vec<Band>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Device {
    /// OS path of the HID interface; pass it back to the other commands.
    pub id: String,
    pub name: String,
    pub vid: u16,
    pub pid: u16,
    pub serial: String,
    /// Bands the DSP has (0 = not known yet; found when the EQ is first read).
    pub bands: usize,
    /// Checked on this exact model; other WalkPlay dongles should work but haven't been tried.
    pub tested: bool,
    /// False on Linux until the udev rule is installed.
    pub access: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Extras {
    /// 1 FAST-LL, 2 FAST-PC, 3 SLOW-LL, 4 SLOW-PC, 5 NON-OS.
    pub dac_filter: Option<u8>,
    /// High gain on/off.
    pub high_gain: Option<bool>,
    pub firmware: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Status {
    pub devices: Vec<Device>,
    /// Linux only: whether Deckify can install the udev rule itself (pkexec present).
    pub can_grant: bool,
    pub rule_path: String,
    pub rule: String,
}

/// Known models: (pid, bands, name override). Everything else from the vendor is probed.
const KNOWN: &[(u16, usize, &str)] = &[(0x43E6, 10, "EPZ TP35 Pro")];

pub const UDEV_RULE_PATH: &str = "/etc/udev/rules.d/70-deckify-usb-dac.rules";
pub const UDEV_RULE: &str = "# Deckify: let the signed-in user tune the EQ of WalkPlay USB DACs (EPZ TP35 Pro, ...)\nSUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"3302\", TAG+=\"uaccess\"\n";

// ---------------------------------------------------------------- transport

trait Link {
    /// Send one output report: `payload` goes after the report id, zero padded to 63 bytes.
    fn send(&mut self, payload: &[u8]) -> Result<()>;
    /// One input report (report id first), or None after `ms` with nothing.
    fn recv(&mut self, ms: i32) -> Result<Option<Vec<u8>>>;
}

fn frame(payload: &[u8]) -> [u8; 64] {
    let mut buf = [0u8; 64];
    buf[0] = REPORT;
    let n = payload.len().min(63);
    buf[1..1 + n].copy_from_slice(&payload[..n]);
    buf
}

#[cfg(target_os = "linux")]
mod os {
    use super::*;
    use std::fs::{self, File, OpenOptions};
    use std::io::{Read, Write};
    use std::os::unix::io::AsRawFd;

    pub struct Hidraw(File);

    impl Link for Hidraw {
        fn send(&mut self, payload: &[u8]) -> Result<()> {
            self.0.write_all(&frame(payload))?;
            Ok(())
        }
        fn recv(&mut self, ms: i32) -> Result<Option<Vec<u8>>> {
            let mut p = libc::pollfd { fd: self.0.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let r = unsafe { libc::poll(&mut p, 1, ms) };
            if r < 0 {
                bail!("poll: {}", std::io::Error::last_os_error());
            }
            if r == 0 {
                return Ok(None);
            }
            if p.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                bail!("the DAC was unplugged");
            }
            let mut buf = [0u8; 64];
            let n = self.0.read(&mut buf)?;
            Ok(Some(buf[..n].to_vec()))
        }
    }

    pub fn open(id: &str) -> Result<Box<dyn Link>> {
        let f = OpenOptions::new().read(true).write(true).open(id).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                anyhow!("no permission to talk to the DAC yet (allow access first)")
            } else {
                anyhow!("couldn't open the DAC: {e}")
            }
        })?;
        Ok(Box::new(Hidraw(f)))
    }

    fn uevent(dir: &std::path::Path) -> Option<(u16, u16, String, String)> {
        let txt = fs::read_to_string(dir.join("device/uevent")).ok()?;
        let (mut vid, mut pid, mut name, mut serial) = (None, None, String::new(), String::new());
        for line in txt.lines() {
            if let Some(v) = line.strip_prefix("HID_ID=") {
                let mut it = v.split(':');
                let bus = it.next()?;
                if bus != "0003" {
                    return None; // USB only
                }
                vid = u32::from_str_radix(it.next()?, 16).ok().and_then(|v| u16::try_from(v).ok());
                pid = u32::from_str_radix(it.next()?, 16).ok().and_then(|v| u16::try_from(v).ok());
            } else if let Some(v) = line.strip_prefix("HID_NAME=") {
                name = v.to_string();
            } else if let Some(v) = line.strip_prefix("HID_UNIQ=") {
                serial = v.to_string();
            }
        }
        Some((vid?, pid?, name, serial))
    }

    pub fn enumerate() -> Vec<(String, u16, u16, String, String, bool)> {
        let mut out = vec![];
        let Ok(rd) = fs::read_dir("/sys/class/hidraw") else { return out };
        for e in rd.flatten() {
            let dir = e.path();
            let Some((vid, pid, name, serial)) = uevent(&dir) else { continue };
            if vid != WALKPLAY_VID {
                continue;
            }
            // Only the interface that carries the vendor report (Report ID 0x4B).
            let desc = fs::read(dir.join("device/report_descriptor")).unwrap_or_default();
            if !desc.windows(2).any(|w| w == [0x85, REPORT]) {
                continue;
            }
            let dev = format!("/dev/{}", e.file_name().to_string_lossy());
            let c = std::ffi::CString::new(dev.clone()).unwrap();
            let access = unsafe { libc::access(c.as_ptr(), libc::R_OK | libc::W_OK) } == 0;
            out.push((dev, vid, pid, name, serial, access));
        }
        out.sort();
        out
    }
}

#[cfg(not(target_os = "linux"))]
mod os {
    use super::*;
    use hidapi::{HidApi, HidDevice};
    use std::ffi::CString;

    static API: Mutex<Option<HidApi>> = Mutex::new(None);

    fn with_api<T>(f: impl FnOnce(&mut HidApi) -> Result<T>) -> Result<T> {
        let mut g = API.lock();
        if g.is_none() {
            *g = Some(HidApi::new_without_enumerate().map_err(|e| anyhow!("HID: {e}"))?);
        }
        f(g.as_mut().unwrap())
    }

    pub struct Hid(HidDevice);

    impl Link for Hid {
        fn send(&mut self, payload: &[u8]) -> Result<()> {
            self.0.write(&frame(payload)).map_err(|e| anyhow!("HID write: {e}"))?;
            Ok(())
        }
        fn recv(&mut self, ms: i32) -> Result<Option<Vec<u8>>> {
            let mut buf = [0u8; 64];
            let n = self.0.read_timeout(&mut buf, ms).map_err(|e| anyhow!("HID read: {e}"))?;
            Ok(if n == 0 { None } else { Some(buf[..n].to_vec()) })
        }
    }

    pub fn open(id: &str) -> Result<Box<dyn Link>> {
        with_api(|api| {
            let c = CString::new(id)?;
            let d = api.open_path(&c).map_err(|e| anyhow!("couldn't open the DAC: {e}"))?;
            Ok(Box::new(Hid(d)) as Box<dyn Link>)
        })
    }

    pub fn enumerate() -> Vec<(String, u16, u16, String, String, bool)> {
        let r = with_api(|api| {
            api.reset_devices().ok();
            api.add_devices(WALKPLAY_VID, 0).ok();
            let mut out: Vec<(String, u16, u16, String, String, bool, bool)> = vec![];
            for d in api.device_list() {
                let path = d.path().to_string_lossy().to_string();
                if out.iter().any(|o| o.0 == path) {
                    continue;
                }
                // The vendor report lives in the consumer-control collection on interface 0.
                let preferred = d.usage_page() == 0x0C || d.usage_page() >= 0xFF00;
                let name = format!("{} {}", d.manufacturer_string().unwrap_or(""), d.product_string().unwrap_or("")).trim().to_string();
                out.push((path, d.vendor_id(), d.product_id(), name, d.serial_number().unwrap_or("").to_string(), true, preferred));
            }
            // One entry per physical dongle: keep the preferred collection when there are several.
            let mut keep: Vec<(String, u16, u16, String, String, bool)> = vec![];
            for o in out.iter().filter(|o| o.6).chain(out.iter().filter(|o| !o.6)) {
                if !keep.iter().any(|k| k.2 == o.2 && k.4 == o.4) {
                    keep.push((o.0.clone(), o.1, o.2, o.3.clone(), o.4.clone(), o.5));
                }
            }
            keep.sort();
            Ok(keep)
        });
        r.unwrap_or_default()
    }
}

// ---------------------------------------------------------------- protocol

/// Send a read request and wait for its reply (matched on direction, command and `ok`).
fn query(link: &mut dyn Link, req: &[u8], ok: impl Fn(&[u8]) -> bool) -> Result<Vec<u8>> {
    for _attempt in 0..3 {
        while link.recv(0)?.is_some() {} // drop stale replies and volume-key reports
        link.send(req)?;
        let deadline = Instant::now() + Duration::from_millis(400);
        loop {
            let left = deadline.saturating_duration_since(Instant::now()).as_millis() as i32;
            if left <= 0 {
                break;
            }
            let Some(r) = link.recv(left)? else { break };
            if r.len() >= 4 && r[0] == REPORT && r[1] == READ && r[2] == req[1] && ok(&r[1..]) {
                return Ok(r[1..].to_vec());
            }
        }
    }
    bail!("the DAC didn't answer (command {:#04x})", req[1])
}

fn kind_byte(kind: &str) -> u8 {
    match kind {
        "LS" => 1,
        "HS" => 3,
        _ => 2,
    }
}

fn kind_name(b: u8) -> &'static str {
    match b {
        1 => "LS",
        3 => "HS",
        _ => "PK",
    }
}

/// Parse a band reply (offsets without the report id). None when the slot is unset/garbage.
fn parse_band(d: &[u8]) -> Option<Band> {
    if d.len() < 36 {
        return None;
    }
    let freq = u16::from_le_bytes([d[27], d[28]]);
    let q = u16::from_le_bytes([d[29], d[30]]);
    let gain = i16::from_le_bytes([d[31], d[32]]);
    if freq == 0 || freq == 0xFFFF || q == 0 || q == 0xFFFF {
        return None;
    }
    Some(Band {
        kind: kind_name(d[33]).into(),
        freq: freq as f32,
        gain: (gain as f32 / 256.0 * 100.0).round() / 100.0,
        q: (q as f32 / 256.0 * 100.0).round() / 100.0,
    })
}

fn read_band(link: &mut dyn Link, i: u8) -> Result<Vec<u8>> {
    query(link, &[READ, CMD_PEQ, 0x00, 0x00, i, 0x00], |d| d.len() >= 36 && d[4] == i)
}

/// RBJ biquad at the DSP's 96 kHz design rate, as 5 LE i32 at 2^30: b0 b1 b2 -a1 -a2.
/// (The firmware appears to design its own filters from freq/Q/gain/type, but WalkPlay's
/// apps always send matching coefficients too, so we do the same.)
fn coeffs(b: &Band) -> [u8; 20] {
    let a = 10f64.powf(b.gain as f64 / 40.0);
    let w0 = 2.0 * std::f64::consts::PI * b.freq as f64 / 96000.0;
    let (s, c) = w0.sin_cos();
    let q = b.q as f64;
    let (b0, b1, b2, a0, a1, a2) = match b.kind.as_str() {
        "LS" | "HS" => {
            let alpha = s / 2.0 * ((a + 1.0 / a) * (1.0 / q - 1.0) + 2.0).max(0.0).sqrt();
            let k = 2.0 * a.sqrt() * alpha;
            if b.kind == "LS" {
                (
                    a * ((a + 1.0) - (a - 1.0) * c + k),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * c),
                    a * ((a + 1.0) - (a - 1.0) * c - k),
                    (a + 1.0) + (a - 1.0) * c + k,
                    -2.0 * ((a - 1.0) + (a + 1.0) * c),
                    (a + 1.0) + (a - 1.0) * c - k,
                )
            } else {
                (
                    a * ((a + 1.0) + (a - 1.0) * c + k),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
                    a * ((a + 1.0) + (a - 1.0) * c - k),
                    (a + 1.0) - (a - 1.0) * c + k,
                    2.0 * ((a - 1.0) - (a + 1.0) * c),
                    (a + 1.0) - (a - 1.0) * c - k,
                )
            }
        }
        _ => {
            let alpha = s / (2.0 * q);
            (1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a)
        }
    };
    let fx = |v: f64| ((v * 1073741824.0).round() as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    let vals = [fx(b0 / a0), fx(b1 / a0), fx(b2 / a0), -fx(a1 / a0), -fx(a2 / a0)];
    let mut out = [0u8; 20];
    for (i, v) in vals.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

fn clamp_band(b: &Band) -> Band {
    let kind = if matches!(b.kind.as_str(), "LS" | "HS") { b.kind.clone() } else { "PK".into() };
    Band {
        kind,
        freq: b.freq.round().clamp(20.0, 20000.0),
        gain: ((b.gain.clamp(MIN_GAIN, MAX_GAIN) * 256.0).round() / 256.0),
        q: ((b.q.clamp(MIN_Q, MAX_Q) * 256.0).round() / 256.0),
    }
}

fn band_packet(i: u8, b: &Band) -> Vec<u8> {
    let mut p = vec![WRITE, CMD_PEQ, 0x18, 0x00, i, 0x00, 0x00];
    p.extend_from_slice(&coeffs(b));
    p.extend_from_slice(&(b.freq as u16).to_le_bytes());
    p.extend_from_slice(&((b.q * 256.0).round() as u16).to_le_bytes());
    p.extend_from_slice(&((b.gain * 256.0).round() as i16).to_le_bytes());
    p.extend_from_slice(&[kind_byte(&b.kind), 0x00, EQ_TAG, 0x00]);
    p
}

/// How many bands the DSP really has. Past its last band some firmwares answer with a copy of
/// band 0 or with junk, so a band counts only if it echoes its index, looks sane, and isn't a
/// byte-for-byte copy of band 0.
fn probe_bands(link: &mut dyn Link) -> Result<usize> {
    let mut first: Option<Vec<u8>> = None;
    for i in 0..16u8 {
        let Ok(d) = read_band(link, i) else { return Ok(i as usize) };
        let freq = u16::from_le_bytes([d[27], d[28]]);
        let q = u16::from_le_bytes([d[29], d[30]]);
        if !(10..=24000).contains(&freq) || q == 0 || !(1..=5).contains(&d[33]) {
            return Ok(i as usize);
        }
        let sig = d[7..29].to_vec();
        match &first {
            None => first = Some(sig),
            Some(f) if *f == sig => return Ok(i as usize),
            _ => {}
        }
    }
    Ok(16)
}

// ---------------------------------------------------------------- state

pub struct Peq {
    devices: Mutex<Vec<Device>>,
    /// Detected band counts by device path.
    bands: Mutex<Vec<(String, usize)>>,
    /// One conversation with the hardware at a time.
    io: Mutex<Option<Instant>>, // = DAC busy-until
    app: std::sync::OnceLock<AppHandle>,
}

impl Peq {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { devices: Mutex::new(vec![]), bands: Mutex::new(vec![]), io: Mutex::new(None), app: Default::default() })
    }

    fn scan(&self) -> Vec<Device> {
        let known_bands = self.bands.lock().clone();
        os::enumerate()
            .into_iter()
            .map(|(id, vid, pid, name, serial, access)| {
                let known = KNOWN.iter().find(|k| k.0 == pid);
                let bands = known.map(|k| k.1).or_else(|| known_bands.iter().find(|b| b.0 == id).map(|b| b.1)).unwrap_or(0);
                let name = known.map(|k| k.2.to_string()).unwrap_or(if name.is_empty() { format!("USB DAC {vid:04x}:{pid:04x}") } else { name });
                Device { id, name, vid, pid, serial, bands, tested: known.is_some(), access }
            })
            .collect()
    }

    /// Rescan, and tell the UI when anything changed (plugged in/out, access granted).
    pub fn refresh(&self) {
        let now = self.scan();
        let changed = {
            let mut g = self.devices.lock();
            let changed = *g != now;
            *g = now;
            changed
        };
        if changed {
            if let Some(app) = self.app.get() {
                let _ = app.emit("peq-devices", self.status());
            }
        }
    }

    pub fn status(&self) -> Status {
        Status {
            devices: self.devices.lock().clone(),
            can_grant: cfg!(target_os = "linux") && which("pkexec"),
            rule_path: UDEV_RULE_PATH.into(),
            rule: UDEV_RULE.into(),
        }
    }

    fn with_link<T>(&self, id: &str, f: impl FnOnce(&mut dyn Link) -> Result<T>) -> Result<T> {
        let mut busy = self.io.lock();
        if let Some(t) = *busy {
            let now = Instant::now();
            if t > now {
                std::thread::sleep(t - now);
            }
            *busy = None;
        }
        if !self.devices.lock().iter().any(|d| d.id == id) {
            bail!("that DAC isn't connected any more");
        }
        let mut link = os::open(id)?;
        f(link.as_mut())
    }

    fn band_count(&self, id: &str, link: &mut dyn Link) -> Result<usize> {
        if let Some(d) = self.devices.lock().iter().find(|d| d.id == id && d.bands > 0) {
            return Ok(d.bands);
        }
        let n = probe_bands(link)?;
        if n == 0 {
            bail!("this DAC didn't answer the EQ read; it may not have a WalkPlay DSP");
        }
        self.bands.lock().push((id.to_string(), n));
        if let Some(d) = self.devices.lock().iter_mut().find(|d| d.id == id) {
            d.bands = n;
        }
        Ok(n)
    }

    pub fn read(&self, id: &str) -> Result<Profile> {
        self.with_link(id, |link| {
            let n = self.band_count(id, link)?;
            let mut bands = Vec::with_capacity(n);
            for i in 0..n as u8 {
                let d = read_band(link, i)?;
                // An unset slot reads as all 0xFF; show it as a flat peak at the stock frequency.
                bands.push(parse_band(&d).unwrap_or(Band { kind: "PK".into(), freq: default_freq(i as usize, n), gain: 0.0, q: 0.75 }));
            }
            let g = query(link, &[READ, CMD_GAIN, 0x00], |d| d.len() >= 5)?;
            Ok(Profile { preamp: g[4] as i8 as f32, bands })
        })
    }

    /// Write every band and the pre-gain and apply them. With `save` also store them in the
    /// DAC's flash (so they survive unplugging) and read everything back; without, the DSP
    /// plays them at once (for live editing) and the clamped profile as sent is returned.
    pub fn write(&self, id: &str, p: &Profile, save: bool) -> Result<Profile> {
        let mut sent = vec![];
        self.with_link(id, |link| {
            let n = self.band_count(id, link)?;
            for i in 0..n {
                let b = p.bands.get(i).map(clamp_band).unwrap_or(Band { kind: "PK".into(), freq: default_freq(i, n), gain: 0.0, q: 0.75 });
                link.send(&band_packet(i as u8, &b))?;
                sent.push(b);
                std::thread::sleep(Duration::from_millis(20));
            }
            std::thread::sleep(Duration::from_millis(100));
            let pre = p.preamp.round().clamp(-30.0, 0.0) as i8;
            link.send(&[WRITE, CMD_GAIN, 0x02, 0x00, pre as u8])?;
            std::thread::sleep(Duration::from_millis(50));
            link.send(&[WRITE, CMD_APPLY, 0x04, 0x00, 0x00, 0xFF, 0xFF, 0x00])?;
            if save {
                std::thread::sleep(Duration::from_millis(50));
                link.send(&[WRITE, CMD_FLASH, 0x01, 0x00])?;
                std::thread::sleep(Duration::from_millis(150));
            }
            Ok(Profile { preamp: pre as f32, bands: std::mem::take(&mut sent) })
        })
        .and_then(|sent| if save { self.read(id) } else { Ok(sent) })
    }

    pub fn extras(&self, id: &str) -> Result<Extras> {
        self.with_link(id, |link| {
            let mut x = Extras::default();
            if let Ok(v) = query(link, &[READ, CMD_VERSION, 0x00], |d| d.len() >= 6) {
                let s: String = v[3..6].iter().filter(|c| c.is_ascii_graphic()).map(|&c| c as char).collect();
                if !s.is_empty() {
                    x.firmware = Some(s);
                }
            }
            if let Ok(v) = query(link, &[READ, CMD_DAC_FILTER, 0x00], |d| d.len() >= 4) {
                if (1..=5).contains(&v[3]) {
                    x.dac_filter = Some(v[3]);
                }
            }
            if let Ok(v) = query(link, &[READ, CMD_GAIN_MODE, 0x00], |d| d.len() >= 4) {
                if v[3] <= 1 {
                    x.high_gain = Some(v[3] == 1);
                }
            }
            Ok(x)
        })
    }

    pub fn set_dac_filter(&self, id: &str, v: u8) -> Result<()> {
        if !(1..=5).contains(&v) {
            bail!("unknown DAC filter {v}");
        }
        self.with_link(id, |link| link.send(&[WRITE, CMD_DAC_FILTER, 0x01, v]))?;
        *self.io.lock() = Some(Instant::now() + DAC_SETTLE);
        Ok(())
    }

    pub fn set_high_gain(&self, id: &str, on: bool) -> Result<()> {
        self.with_link(id, |link| link.send(&[WRITE, CMD_GAIN_MODE, 0x01, on as u8]))?;
        *self.io.lock() = Some(Instant::now() + DAC_SETTLE);
        Ok(())
    }
}

/// Stock layout of an n-band WalkPlay EQ: octaves from 31 Hz.
fn default_freq(i: usize, n: usize) -> f32 {
    const F: [f32; 10] = [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
    if n <= 10 {
        F[i.min(9)]
    } else {
        (20.0 * (1000f32).powf(i as f32 / (n - 1) as f32)).round()
    }
}

fn which(bin: &str) -> bool {
    std::env::var_os("PATH").map(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file())).unwrap_or(false)
}

/// Watch for DACs being plugged in or out (and for access being granted) and tell the UI.
pub fn spawn_watcher(peq: Arc<Peq>, app: AppHandle) {
    let _ = peq.app.set(app);
    std::thread::Builder::new()
        .name("peq-watch".into())
        .spawn(move || loop {
            peq.refresh();
            std::thread::sleep(Duration::from_secs(2));
        })
        .ok();
}

/// Linux: install the udev rule through pkexec (a desktop password prompt) and re-trigger
/// hidraw devices so the plugged-in DAC is usable straight away.
#[cfg(target_os = "linux")]
pub fn grant_access() -> Result<()> {
    let script = format!(
        "set -e; printf '%s' '{}' > {}; chmod 644 {}; udevadm control --reload-rules; udevadm trigger --action=change --subsystem-match=hidraw; udevadm settle --timeout=5 || true",
        UDEV_RULE.replace('\'', "'\\''"),
        UDEV_RULE_PATH,
        UDEV_RULE_PATH
    );
    let out = std::process::Command::new("pkexec").args(["/bin/sh", "-c", &script]).output()?;
    if !out.status.success() {
        // 126: the user dismissed the password prompt; 127: not authorised / no agent.
        match out.status.code() {
            Some(126) => bail!("cancelled"),
            _ => bail!("couldn't install the rule: {}", String::from_utf8_lossy(&out.stderr).trim()),
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn grant_access() -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_captured_band() {
        // Band 0 from a real WalkPlay capture (report id stripped): 31 Hz, +1.9 dB, Q 0.75, peak.
        let hex = "80 09 00 00 00 00 00 fd d9 04 40 0c c0 27 80 36 77 d3 3f f4 3f d8 7f cd ae 27 c0 1f 00 c0 00 e6 01 02 00 65 00";
        let d: Vec<u8> = hex.split(' ').map(|h| u8::from_str_radix(h, 16).unwrap()).collect();
        let b = parse_band(&d).unwrap();
        assert_eq!(b.freq, 31.0);
        assert_eq!(b.q, 0.75);
        assert!((b.gain - 1.9).abs() < 0.01, "{}", b.gain);
        assert_eq!(b.kind, "PK");
    }

    #[test]
    fn packet_layout_round_trips() {
        let b = Band { kind: "HS".into(), freq: 8000.0, gain: -3.5, q: 0.7 };
        let b = clamp_band(&b);
        let p = band_packet(4, &b);
        assert_eq!(p.len(), 7 + 20 + 2 + 2 + 2 + 4);
        assert_eq!(&p[..7], &[1, 9, 0x18, 0, 4, 0, 0]);
        // The write layout from byte 7 on matches the read reply's, so parse it back.
        let back = parse_band(&p).unwrap();
        assert_eq!(back.kind, "HS");
        assert_eq!(back.freq, 8000.0);
        assert!((back.gain + 3.5).abs() < 0.01);
        assert!((back.q - 0.7).abs() < 0.01);
        assert_eq!(p[35], EQ_TAG);
    }

    #[test]
    fn flat_peak_is_identity() {
        let c = coeffs(&Band { kind: "PK".into(), freq: 1000.0, gain: 0.0, q: 1.0 });
        let v: Vec<i32> = c.chunks(4).map(|x| i32::from_le_bytes([x[0], x[1], x[2], x[3]])).collect();
        // b0 = 1, b1 = a1, b2 = a2 (as -a1, -a2 stored negated).
        assert_eq!(v[0], 1 << 30);
        assert_eq!(v[1], -v[3]);
        assert_eq!(v[2], -v[4]);
    }

    #[test]
    fn coefficients_match_capture() {
        // Same band 0 as above: the WalkPlay app's own coefficients for 31 Hz +1.9 dB Q 0.75 PK.
        let hex = "fd d9 04 40 0c c0 27 80 36 77 d3 3f f4 3f d8 7f cd ae 27 c0";
        let want: Vec<u8> = hex.split(' ').map(|h| u8::from_str_radix(h, 16).unwrap()).collect();
        let gain = i16::from_le_bytes([0xe6, 0x01]) as f32 / 256.0;
        let got = coeffs(&Band { kind: "PK".into(), freq: 31.0, gain, q: 0.75 });
        let w: Vec<i64> = want.chunks(4).map(|x| i32::from_le_bytes([x[0], x[1], x[2], x[3]]) as i64).collect();
        let g: Vec<i64> = got.chunks(4).map(|x| i32::from_le_bytes([x[0], x[1], x[2], x[3]]) as i64).collect();
        for (a, b) in w.iter().zip(&g) {
            assert!((a - b).abs() < 4096, "want {w:?} got {g:?}");
        }
    }
}

// ---------------------------------------------------------------- commands

type St<'a> = tauri::State<'a, Arc<Peq>>;

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn peq_status(peq: St<'_>) -> Status {
    peq.refresh();
    peq.status()
}

#[tauri::command]
pub async fn peq_read(peq: St<'_>, id: String) -> Result<Profile, String> {
    let peq = peq.inner().clone();
    blocking(move || peq.read(&id)).await
}

#[tauri::command]
pub async fn peq_write(peq: St<'_>, id: String, profile: Profile, save: bool) -> Result<Profile, String> {
    let peq = peq.inner().clone();
    blocking(move || peq.write(&id, &profile, save)).await
}

#[tauri::command]
pub async fn peq_extras(peq: St<'_>, id: String) -> Result<Extras, String> {
    let peq = peq.inner().clone();
    blocking(move || peq.extras(&id)).await
}

#[tauri::command]
pub async fn peq_set_dac_filter(peq: St<'_>, id: String, value: u8) -> Result<(), String> {
    let peq = peq.inner().clone();
    blocking(move || peq.set_dac_filter(&id, value)).await
}

#[tauri::command]
pub async fn peq_set_high_gain(peq: St<'_>, id: String, on: bool) -> Result<(), String> {
    let peq = peq.inner().clone();
    blocking(move || peq.set_high_gain(&id, on)).await
}

#[tauri::command]
pub async fn peq_grant_access(peq: St<'_>) -> Result<Status, String> {
    let peq = peq.inner().clone();
    blocking(move || {
        grant_access()?;
        // uaccess ACLs land a moment after udev settles.
        for _ in 0..10 {
            peq.refresh();
            if peq.status().devices.iter().all(|d| d.access) {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        Ok(peq.status())
    })
    .await
}
