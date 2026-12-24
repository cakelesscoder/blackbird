#!/usr/bin/env bash
# Cross-build the Windows app and its MSI on Linux: target/dist/Blackbird_X.Y.Z_x64_en-US.msi
# Needs: rustup target x86_64-pc-windows-msvc, cargo-xwin, clang, lld, llvm and wixl (msitools).
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
ver=$(sed -n 's/^version = "\(.*\)"/\1/p' app/Cargo.toml | head -1)
# ONNX Runtime asks for these two SDK libraries in a spelling xwin doesn't link; names are
# case-sensitive here.
cargo xwin cache xwin
sdk="${XWIN_CACHE_DIR:-$HOME/.cache/cargo-xwin}/xwin/sdk/lib/um/x86_64"
for lib in DirectML PathCch; do
  [ -e "$sdk/$lib.lib" ] || ln -s "${lib,,}.lib" "$sdk/$lib.lib"
done
. scripts/clean-paths.sh
cargo xwin build --release -p blackbird --target x86_64-pc-windows-msvc
rel=target/x86_64-pc-windows-msvc/release
stage=target/dist/windows
mkdir -p "$stage"
check_clean "$rel/blackbird-native.exe"
cp "$rel/blackbird-native.exe" "$stage/Blackbird.exe"
cp -L "$rel/DirectML.dll" "$stage/DirectML.dll"
out="target/dist/Blackbird_${ver}_x64_en-US.msi"
wixl -a x64 -D Version="$ver" -D Exe="$stage/Blackbird.exe" -D DirectML="$stage/DirectML.dll" \
  -D Icon=core/icons/icon.ico -o "$out" scripts/windows/blackbird.wxs
ls -l "$out"
