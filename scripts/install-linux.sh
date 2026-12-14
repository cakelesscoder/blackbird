#!/usr/bin/env bash
# Install the release build under ~/Programs/Skylark with a desktop entry and icons.
# Usage: scripts/install-linux.sh   (after `npm run tauri build -- --no-bundle`)
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
bin="$root/src-tauri/target/release/skylark"
dest="$HOME/Programs/Skylark"
[ -x "$bin" ] || { echo "no release build at $bin" >&2; exit 1; }

mkdir -p "$dest"
# Keep the previous binary for a quick rollback.
[ -f "$dest/skylark" ] && cp -f "$dest/skylark" "$dest/skylark.old"
install -m755 "$bin" "$dest/skylark"
install -m644 "$root/src-tauri/icons/icon.png" "$dest/icon.png"

for size in 32 128; do
  src="$root/src-tauri/icons/${size}x${size}.png"
  d="$HOME/.local/share/icons/hicolor/${size}x${size}/apps"
  mkdir -p "$d" && install -m644 "$src" "$d/skylark.png"
done
d="$HOME/.local/share/icons/hicolor/256x256/apps"
mkdir -p "$d" && install -m644 "$root/src-tauri/icons/128x128@2x.png" "$d/skylark.png"

mkdir -p "$HOME/.local/share/applications"
cat > "$HOME/.local/share/applications/skylark.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Skylark
GenericName=Music Player
Comment=Navidrome and local music player with a built-in DJ mode
Exec=$dest/skylark
Icon=skylark
Terminal=false
Categories=AudioVideo;Audio;Player;Music;
Keywords=music;navidrome;subsonic;dj;mix;player;
StartupWMClass=skylark
DESKTOP
# Skylark used to be called Deckify: drop its old menu entry and icons.
rm -f "$HOME/.local/share/applications/deckify.desktop"
for d in "$HOME"/.local/share/icons/hicolor/*/apps; do rm -f "$d/deckify.png"; done
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
gtk-update-icon-cache -q "$HOME/.local/share/icons/hicolor" 2>/dev/null || true
echo "Installed Skylark to $dest"
