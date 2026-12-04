#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// Linux GPU support (see build.rs): every Dawn function ONNX Runtime calls lands here and jumps
// to the copy `gpu::dawn` loads at run time. Nothing calls them until it has.
#[cfg(all(target_os = "linux", target_arch = "x86_64", dawn_embedded))]
mod dawn {
    include!(concat!(env!("OUT_DIR"), "/dawn_syms.rs"));
    #[no_mangle]
    static mut DECKIFY_DAWN_TAB: [usize; DAWN_SYMS.len()] = [0; DAWN_SYMS.len()];
    std::arch::global_asm!(include_str!(concat!(env!("OUT_DIR"), "/dawn_tramp.s")));

    pub fn table() -> *mut usize {
        &raw mut DECKIFY_DAWN_TAB as *mut usize
    }
}

fn main() {
    #[cfg(all(target_os = "linux", target_arch = "x86_64", dawn_embedded))]
    deckify_lib::gpu::set_dawn_table(dawn::table());
    deckify_lib::run()
}
