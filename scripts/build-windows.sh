#!/usr/bin/env bash
# Cross-compile the Windows NSIS installer from Linux.
# Needs: rustup target x86_64-pc-windows-msvc, cargo-xwin (cargo install cargo-xwin),
# clang/lld/llvm-rc, and makensis (v3.x) on PATH.
# Memory-friendly settings: 2 jobs + thin LTO (the default fat LTO can exhaust 8 GB laptops).
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
export CARGO_PROFILE_RELEASE_LTO="${CARGO_PROFILE_RELEASE_LTO:-thin}"
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS="${CARGO_PROFILE_RELEASE_CODEGEN_UNITS:-4}"
npm run tauri build -- --runner cargo-xwin --target x86_64-pc-windows-msvc --bundles nsis
ls -la src-tauri/target/x86_64-pc-windows-msvc/release/bundle/nsis/
