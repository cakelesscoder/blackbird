# Sourced by the release scripts: keeps this computer's folder names (which include the user
# name) out of the programs. Run from the repo root.
_cargo="${CARGO_HOME:-$HOME/.cargo}"
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/home --remap-path-prefix=$_cargo=/cargo --remap-path-prefix=$PWD=/blackbird"
# Stops a release whose program still names the home folder.
check_clean() {
  if LC_ALL=C grep -qaF "$HOME" "$1"; then
    echo "$1 still contains $HOME: build it with scripts/build-linux.sh or build-windows.sh" >&2
    exit 1
  fi
}
