#!/usr/bin/env bash
# Build the Linux release and pack it: target/dist/blackbird-<ver>-linux-x86_64.tar.gz
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
. scripts/clean-paths.sh
_map="-ffile-prefix-map=$HOME=/home -ffile-prefix-map=$_cargo=/cargo"
export CFLAGS="${CFLAGS:-} $_map" CXXFLAGS="${CXXFLAGS:-} $_map"
cargo build --release -p blackbird
scripts/package-linux.sh
