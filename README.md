# Deckify

A desktop Navidrome (Subsonic) player with a built-in DJ mode, so you can learn to mix with your own library.

- **Listening:** gapless playback, crossfades, a 10-band EQ, offline downloads, and a compact Feishin-style UI.
- **DJ mode:** two decks with a 3-band isolator EQ, filter, tempo, BPM detection, SYNC with beat-lock, waveforms, cue, a beat-match meter, and Auto DJ (beat-matched transitions through your queue).
- **Customisable:** theme presets, accent colours, Pywal (with wallpaper), and floating or docked panels you can drag around.

Listening mode skips all BPM and waveform analysis, so plain playback stays lightweight.

## Stack

- Tauri 2. The audio engine is native Rust (cpal + symphonia); the webview never touches audio.
- React + TypeScript UI (Vite, zustand).

```
src-tauri/src/audio/   engine (mixer, decks, transitions), dsp, decode, tempo/analysis
src-tauri/src/player.rs  queue + "conductor" (preload, gapless/crossfade/automix, scrobbles)
src/                   UI
```

## Develop

```sh
npm install
npm run tauri dev        # run
cd src-tauri && cargo test --lib
```

Dev-only tooling:
- `DECKIFY_CTL=<file>`: each line appended to the file is evaluated in the webview (debug builds only).
- `examples/probe.rs`: decode and analyse a single file or URL.
- `examples/bench.rs`: run BPM analysis over a directory.
