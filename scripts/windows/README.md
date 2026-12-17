# Windows installer (MSI) built on Linux

`blackbird.wxs` is the installer definition for `wixl` (msitools). Its UpgradeCode must never
change, or new versions stop upgrading old ones in place.

```sh
# 1. Cross-build the exe in a clone kept on disk (not /tmp, which is RAM on the dev machine):
PATH="$HOME/.cargo/bin:$PATH" npm run tauri build -- --runner cargo-xwin --target x86_64-pc-windows-msvc --no-bundle
# 2. Put Blackbird.exe and DirectML.dll (from target/x86_64-pc-windows-msvc/release) next to blackbird.wxs, then:
wixl -a x64 -D Version=X.Y.Z -D Exe=Blackbird.exe -D DirectML=DirectML.dll \
  -D Icon=../../src-tauri/icons/icon.ico -o Blackbird_X.Y.Z_x64_en-US.msi blackbird.wxs
# 3. Check: msiinfo streams *.msi lists Icon.BlackbirdIcon; msiinfo export *.msi Property shows the version.
```

The MSI doesn't bundle the VC++ runtime or WebView2, and isn't signed.
