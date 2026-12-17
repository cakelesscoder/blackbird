#!/usr/bin/env bash
# Install the release build under ~/Programs/Blackbird with a desktop entry and icons.
# Usage: scripts/install-linux.sh   (after `cargo build --release -p blackbird`)
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
bin="$root/target/release/blackbird-native"
dest="$HOME/Programs/Blackbird"
[ -x "$bin" ] || { echo "no release build at $bin" >&2; exit 1; }

mkdir -p "$dest"
# Keep the previous binary for a quick rollback.
[ -f "$dest/blackbird" ] && cp -f "$dest/blackbird" "$dest/blackbird.old"
install -m755 "$bin" "$dest/blackbird"
install -m644 "$root/core/icons/icon.png" "$dest/icon.png"

for size in 32 128; do
  src="$root/core/icons/${size}x${size}.png"
  d="$HOME/.local/share/icons/hicolor/${size}x${size}/apps"
  mkdir -p "$d" && install -m644 "$src" "$d/blackbird.png"
done
d="$HOME/.local/share/icons/hicolor/256x256/apps"
mkdir -p "$d" && install -m644 "$root/core/icons/128x128@2x.png" "$d/blackbird.png"

mkdir -p "$HOME/.local/share/applications"
cat > "$HOME/.local/share/applications/blackbird.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Blackbird
GenericName=Music Player
Comment=Navidrome and local music player with a built-in DJ mode
Exec=$dest/blackbird
Icon=blackbird
Terminal=false
Categories=AudioVideo;Audio;Player;Music;
Keywords=music;navidrome;subsonic;dj;mix;player;
StartupWMClass=blackbird
DESKTOP
# Blackbird used to be called Deckify: drop its old menu entry and icons.
rm -f "$HOME/.local/share/applications/deckify.desktop"
for d in "$HOME"/.local/share/icons/hicolor/*/apps; do rm -f "$d/deckify.png"; done
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
gtk-update-icon-cache -q "$HOME/.local/share/icons/hicolor" 2>/dev/null || true
echo "Installed Blackbird to $dest"
