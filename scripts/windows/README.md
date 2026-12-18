# Windows installer (MSI) built on Linux

`blackbird.wxs` is the installer definition for `wixl` (msitools). Its UpgradeCode must never
change, or new versions stop upgrading old ones in place (it has been the same since Deckify).

`scripts/build-windows.sh` cross-builds the app with `cargo-xwin` and packs it with DirectML.dll
(used for stem separation on the GPU) into `target/dist/Blackbird_X.Y.Z_x64_en-US.msi`.

To check it: `msiinfo export *.msi Property` shows the version, and
`msiinfo streams *.msi` lists Icon.BlackbirdIcon.

The MSI doesn't bundle the VC++ runtime, and isn't signed.
