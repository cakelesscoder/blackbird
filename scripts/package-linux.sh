#!/usr/bin/env bash
# Stage and tar the Linux release: target/dist/blackbird-<ver>-linux-x86_64{,.tar.gz}.
# Run by scripts/build-linux.sh, which builds the program first.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
ver="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/core/Cargo.toml" | head -1)"
name="blackbird-$ver-linux-x86_64"
out="$root/target/dist/$name"
rm -rf "$out" && mkdir -p "$out"
install -m755 "$root/target/release/blackbird-native" "$out/blackbird"
strip "$out/blackbird"
(cd "$root" && . scripts/clean-paths.sh && check_clean "$out/blackbird")
# Skylark's built-in updater only takes a file named "skylark" from the tarball (a link won't
# do). Ship one copy under that name for the switch-over release, then drop it.
cp "$out/blackbird" "$out/skylark"
install -m644 "$root/core/icons/icon.png" "$out/blackbird.png"

cat > "$out/install.sh" <<'INSTALL'
#!/usr/bin/env bash
# Install Blackbird for the current user: ~/Programs/Blackbird + launcher entry.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
dest="$HOME/Programs/Blackbird"
apps="$HOME/.local/share/applications"
mkdir -p "$dest" "$apps" "$HOME/.local/share/icons/hicolor/512x512/apps"
# Keep the previous program for a quick rollback.
if [ -f "$dest/blackbird" ]; then
  cp -f "$dest/blackbird" "$dest/blackbird.old"
elif [ -f "$HOME/Programs/Skylark/skylark" ]; then
  cp -f "$HOME/Programs/Skylark/skylark" "$dest/blackbird.old"
fi
install -m755 "$here/blackbird" "$dest/blackbird"
install -m644 "$here/blackbird.png" "$dest/icon.png"
install -m644 "$here/blackbird.png" "$HOME/.local/share/icons/hicolor/512x512/apps/blackbird.png"
cat > "$apps/blackbird.desktop" <<DESKTOP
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
# Blackbird used to be called Skylark, and Deckify before that: drop their menu entries and icons.
for old in skylark deckify; do
  rm -f "$apps/$old.desktop"
  for d in "$HOME"/.local/share/icons/hicolor/*/apps; do rm -f "$d/$old.png"; done
done
update-desktop-database "$apps" 2>/dev/null || true
echo "Installed to $dest. Launch Blackbird from your app menu."
[ -d "$HOME/Programs/Skylark" ] && echo "Your settings, login and downloads move over on first start. The old ~/Programs/Skylark folder isn't used any more and can be deleted."
exit 0
INSTALL
chmod 755 "$out/install.sh"

cat > "$out/README.txt" <<README
Blackbird $ver for Linux (x86_64)

A single native program: no WebKitGTK or browser engine needed, just ALSA/PipeWire.
Stem separation and beat detection use the GPU through Vulkan when there's a driver for it
(Mesa or NVIDIA); otherwise they run on the CPU. Settings → Use the GPU turns it off.
Run ./install.sh, or just ./blackbird.

Blackbird used to be called Skylark. The "skylark" file here is the same program, so
Skylark's built-in updater (which looks for that name) can install this version. Settings,
login and downloads move over on the first start.

USB DAC EQ (EPZ TP35 Pro and other WalkPlay dongles): the first time, the DAC EQ page's
"Allow access" button installs /etc/udev/rules.d/70-blackbird-usb-dac.rules (asks for your
password once) so Blackbird can talk to the DAC without root.

Built with Slint (https://slint.dev) under its royalty-free licence.
README

tar -C "$root/target/dist" -czf "$root/target/dist/$name.tar.gz" "$name"
echo "$root/target/dist/$name.tar.gz"
