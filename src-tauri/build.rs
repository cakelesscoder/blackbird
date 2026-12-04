fn main() {
    // macOS: ONNX Runtime's prebuilt library uses `@available` checks, which need
    // `___isPlatformVersionAtLeast` from clang's runtime; rustc doesn't link that by default.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        if let Ok(out) = std::process::Command::new("clang").arg("--print-resource-dir").output() {
            let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !dir.is_empty() {
                println!("cargo:rustc-link-search=native={dir}/lib/darwin");
                println!("cargo:rustc-link-lib=static=clang_rt.osx");
            }
        }
    }
    dawn::prepare();
    tauri_build::build()
}

/// Linux GPU support: ONNX Runtime's WebGPU provider runs on Dawn, which only comes as a shared
/// library (`libwebgpu_dawn.so`). A hard link to it would stop Deckify starting wherever the file
/// is missing, including after an update from a version whose updater only replaces the program.
/// So the program carries the library (compressed) and loads it at run time, and every Dawn
/// function ONNX Runtime calls goes through a jump in `main.rs` to the loaded copy. With all of
/// them defined in the program, the linker (`--as-needed`) drops the library from its imports.
mod dawn {
    use std::io::Write;
    use std::path::PathBuf;

    /// sha256 of pyke's x86_64 Linux "webgpu" build of ONNX Runtime 1.31.0 (ort-sys 2.0.0-rc.15),
    /// which is where ort-sys unpacks it.
    const DIST: &str = "28903773a7a8fcde725f3f599d406692e947a0c1356e3d39d6dae41d6452f959";

    fn pyke_dirs() -> Vec<PathBuf> {
        let mut v = Vec::new();
        if let Some(x) = std::env::var_os("XDG_CACHE_HOME") {
            let x = PathBuf::from(x);
            v.push(x.join("dfbin"));
            v.push(x.join("ort.pyke.io").join("dfbin"));
        }
        if let Some(h) = std::env::var_os("HOME") {
            v.push(PathBuf::from(h).join(".cache").join("ort.pyke.io").join("dfbin"));
        }
        v.into_iter().map(|d| d.join("x86_64-unknown-linux-gnu").join(DIST)).collect()
    }

    pub fn prepare() {
        let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
        let linux = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux")
            && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64");
        let syms_src = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("dawn-symbols.txt");
        println!("cargo:rerun-if-changed={}", syms_src.display());
        let syms: Vec<String> = std::fs::read_to_string(&syms_src).unwrap().lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect();

        // Names, for the loader (always generated so the code compiles everywhere).
        let mut f = std::fs::File::create(out.join("dawn_syms.rs")).unwrap();
        writeln!(f, "pub const DAWN_SYMS: [&str; {}] = [", syms.len()).unwrap();
        for s in &syms {
            writeln!(f, "    {s:?},").unwrap();
        }
        writeln!(f, "];").unwrap();

        // Jumps through the table the loader fills (main.rs assembles these on x86_64 Linux).
        let mut f = std::fs::File::create(out.join("dawn_tramp.s")).unwrap();
        writeln!(f, ".text").unwrap();
        for (i, s) in syms.iter().enumerate() {
            writeln!(f, ".globl {s}\n.type {s},@function\n.p2align 4\n{s}:\n    jmp qword ptr [rip + DECKIFY_DAWN_TAB + {}]", i * 8).unwrap();
        }

        let gz = out.join("libwebgpu_dawn.so.gz");
        let found = if linux { pyke_dirs().into_iter().map(|d| d.join("libwebgpu_dawn.so")).find(|p| p.exists()) } else { None };
        match found {
            Some(so) => {
                println!("cargo:rerun-if-changed={}", so.display());
                let data = std::fs::read(&so).unwrap();
                let mut enc = flate2::write::GzEncoder::new(std::fs::File::create(&gz).unwrap(), flate2::Compression::best());
                enc.write_all(&data).unwrap();
                enc.finish().unwrap();
                println!("cargo:rustc-cfg=dawn_embedded");
                // Examples link the library itself (they don't have main.rs's jumps): let them
                // find it where ort-sys unpacked it. (Unit tests get their own jumps, in gpu.rs.)
                let dir = so.parent().unwrap().display().to_string();
                println!("cargo:rustc-link-arg-examples=-Wl,-rpath,{dir}");
            }
            None => {
                std::fs::write(&gz, []).unwrap();
                if linux {
                    println!("cargo:warning=libwebgpu_dawn.so not found in the ort cache: this build has no GPU support");
                }
            }
        }
        println!("cargo:rustc-check-cfg=cfg(dawn_embedded)");
    }
}
