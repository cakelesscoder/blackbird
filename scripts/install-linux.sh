#!/usr/bin/env bash
# Install the release build under ~/Programs/Deckify with a desktop entry and icons.
# Usage: scripts/install-linux.sh   (after `npm run tauri build -- --no-bundle`)
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
bin="$root/src-tauri/target/release/deckify"
dest="$HOME/Programs/Deckify"
[ -x "$bin" ] || { echo "no release build at $bin" >&2; exit 1; }

mkdir -p "$dest"
# Keep the previous binary for a quick rollback.
[ -f "$dest/deckify" ] && cp -f "$dest/deckify" "$dest/deckify.old"
install -m755 "$bin" "$dest/deckify"
install -m644 "$root/src-tauri/icons/icon.png" "$dest/icon.png"

for size in 32 128; do
  src="$root/src-tauri/icons/${size}x${size}.png"
  d="$HOME/.local/share/icons/hicolor/${size}x${size}/apps"
  mkdir -p "$d" && install -m644 "$src" "$d/deckify.png"
done
d="$HOME/.local/share/icons/hicolor/256x256/apps"
mkdir -p "$d" && install -m644 "$root/src-tauri/icons/128x128@2x.png" "$d/deckify.png"

mkdir -p "$HOME/.local/share/applications"
cat > "$HOME/.local/share/applications/deckify.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Deckify
GenericName=Music Player
Comment=Navidrome and local music player with a built-in DJ mode
Exec=$dest/deckify
Icon=deckify
Terminal=false
Categories=AudioVideo;Audio;Player;Music;
Keywords=music;navidrome;subsonic;dj;mix;player;
StartupWMClass=deckify
DESKTOP
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
gtk-update-icon-cache -q "$HOME/.local/share/icons/hicolor" 2>/dev/null || true
echo "Installed Deckify to $dest"
