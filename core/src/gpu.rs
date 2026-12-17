//! GPU inference for the on-device models (stem separation, beat tracking), with the CPU as
//! the fallback: WebGPU (Vulkan, through Dawn) on Linux, DirectML on Windows, Core ML on macOS.
//! Any GPU those cover works, integrated laptop ones (Intel, AMD) included, and it takes the work
//! off the CPU the audio runs on.

use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use ort::ep::ExecutionProviderDispatch;
use ort::session::builder::SessionBuilder;
use ort::session::Session;

/// Settings → "Use the GPU": on unless turned off.
static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// What each model last ran on: (stem separation, beat tracking).
static LAST: parking_lot::Mutex<(Option<Backend>, Option<Backend>)> = parking_lot::Mutex::new((None, None));

pub fn record_stems(b: Backend) {
    LAST.lock().0 = Some(b);
}

pub fn record_beats(b: Backend) {
    LAST.lock().1 = Some(b);
}

pub fn last() -> (Option<Backend>, Option<Backend>) {
    *LAST.lock()
}

/// The GPU interface this build would use.
pub fn api_name() -> &'static str {
    if cfg!(target_os = "linux") {
        "WebGPU"
    } else if cfg!(target_os = "windows") {
        "DirectML"
    } else if cfg!(target_os = "macos") {
        "Core ML"
    } else {
        ""
    }
}

/// Where a model ended up running.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Backend {
    Gpu(&'static str),
    Cpu,
}

impl Backend {
    pub fn label(self) -> String {
        match self {
            Backend::Gpu(name) => format!("GPU ({name})"),
            Backend::Cpu => "CPU".into(),
        }
    }
}

/// The GPU provider this build has, if it can be used here.
fn provider() -> Option<(ExecutionProviderDispatch, &'static str)> {
    #[cfg(target_os = "linux")]
    {
        if !dawn::load() {
            return None;
        }
        Some((ort::ep::WebGPU::default().build().error_on_failure(), "WebGPU"))
    }
    #[cfg(target_os = "windows")]
    {
        Some((ort::ep::DirectML::default().build().error_on_failure(), "DirectML"))
    }
    #[cfg(target_os = "macos")]
    {
        Some((ort::ep::CoreML::default().build().error_on_failure(), "Core ML"))
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

/// Open a model on the GPU when allowed and possible, otherwise on the CPU. `configure` sets up
/// the builder (threads, optimisation…) and is called again for the CPU attempt.
pub fn open(
    model: &std::path::Path,
    allow_gpu: bool,
    configure: impl Fn(SessionBuilder) -> ort::Result<SessionBuilder>,
) -> anyhow::Result<(Session, Backend)> {
    let env = crate::audio::stems::environment().map_err(|e| anyhow::anyhow!("{e}"))?;
    if allow_gpu && enabled() {
        if let Some((ep, name)) = provider() {
            let attempt = (|| -> ort::Result<Session> {
                let b = configure(Session::builder(&env)?)?;
                b.with_execution_providers([ep])?.commit_from_file(model)
            })();
            match attempt {
                Ok(s) => return Ok((s, Backend::Gpu(name))),
                Err(e) => eprintln!("blackbird: {name} unavailable for {}, using the CPU: {e}", model.display()),
            }
        }
    }
    let s = configure(Session::builder(&env).map_err(|e| anyhow::anyhow!("{e}"))?)
        .and_then(|mut b| b.commit_from_file(model))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok((s, Backend::Cpu))
}

static DAWN_TABLE: AtomicPtr<usize> = AtomicPtr::new(std::ptr::null_mut());

/// The program's jump table for Dawn (main.rs). Without one (tests, examples) Dawn is linked
/// directly instead.
pub fn set_dawn_table(t: *mut usize) {
    DAWN_TABLE.store(t, Ordering::Relaxed);
}

#[cfg(target_os = "linux")]
mod dawn {
    use super::*;
    use std::io::Read;
    use std::sync::OnceLock;

    include!(concat!(env!("OUT_DIR"), "/dawn_syms.rs"));
    static GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libwebgpu_dawn.so.gz"));

    /// Load the bundled Dawn and point the program's jumps at it (once). False if this build
    /// has no Dawn or it won't load here.
    pub fn load() -> bool {
        static OK: OnceLock<bool> = OnceLock::new();
        *OK.get_or_init(|| match try_load() {
            Ok(v) => v,
            Err(e) => {
                eprintln!("blackbird: no GPU support: {e}");
                false
            }
        })
    }

    fn try_load() -> anyhow::Result<bool> {
        if GZ.is_empty() || !cfg!(target_arch = "x86_64") {
            return Ok(false);
        }
        #[allow(unused_mut)]
        let mut table = DAWN_TABLE.load(Ordering::Relaxed);
        #[cfg(all(test, dawn_embedded))]
        if table.is_null() {
            table = test_jumps::table();
        }
        if table.is_null() {
            // A test or example: it links the library itself.
            return Ok(true);
        }
        let mut data = Vec::new();
        flate2::read::GzDecoder::new(GZ).read_to_end(&mut data)?;
        let dir = crate::config::data_dir().join("gpu");
        std::fs::create_dir_all(&dir)?;
        // Named by size and a cheap checksum, so a different build never loads a stale copy.
        let sum = data.iter().step_by(4099).fold(0u64, |h, &b| h.wrapping_mul(1_099_511_628_211).wrapping_add(b as u64));
        let path = dir.join(format!("libwebgpu_dawn-{}-{sum:016x}.so", data.len()));
        if std::fs::metadata(&path).map(|m| m.len() as usize) .ok() != Some(data.len()) {
            let tmp = path.with_extension("part");
            std::fs::write(&tmp, &data)?;
            std::fs::rename(&tmp, &path)?;
            // Old copies from earlier builds.
            for e in std::fs::read_dir(&dir)?.flatten() {
                if e.path() != path && e.file_name().to_string_lossy().starts_with("libwebgpu_dawn-") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())?;
        let handle = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            let err = unsafe { std::ffi::CStr::from_ptr(libc::dlerror()) }.to_string_lossy().into_owned();
            anyhow::bail!("couldn't load Dawn: {err}");
        }
        let mut addrs = Vec::with_capacity(DAWN_SYMS.len());
        for name in DAWN_SYMS {
            let n = std::ffi::CString::new(name)?;
            let p = unsafe { libc::dlsym(handle, n.as_ptr()) };
            if p.is_null() {
                anyhow::bail!("Dawn is missing {name}");
            }
            addrs.push(p as usize);
        }
        for (i, a) in addrs.into_iter().enumerate() {
            unsafe { table.add(i).write_volatile(a) };
        }
        Ok(true)
    }
}

/// Unit tests get the same jumps as the program (see main.rs), so they exercise the real loader.
#[cfg(all(test, target_os = "linux", target_arch = "x86_64", dawn_embedded))]
mod test_jumps {
    include!(concat!(env!("OUT_DIR"), "/dawn_syms.rs"));
    #[no_mangle]
    static mut BLACKBIRD_DAWN_TAB: [usize; DAWN_SYMS.len()] = [0; DAWN_SYMS.len()];
    std::arch::global_asm!(include_str!(concat!(env!("OUT_DIR"), "/dawn_tramp.s")));

    pub fn table() -> *mut usize {
        &raw mut BLACKBIRD_DAWN_TAB as *mut usize
    }
}
