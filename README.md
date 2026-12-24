# Blackbird

[![Buy Me a Coffee](https://img.shields.io/badge/Buy%20me%20a%20coffee-cakelesscoder-FFDD00?logo=buymeacoffee&logoColor=000)](https://buymeacoffee.com/cakelesscoder)

Blackbird is a desktop music player for your Navidrome (or other Subsonic) server and for
music folders on your computer. It has a built-in two-deck DJ mode, so you can learn to mix
with your own library: beat and bar sync, an Auto DJ that mixes your queue on the beat,
stem separation that runs on your own machine, a sampler, MIDI controllers, and a phone
remote for the people around you.

It runs on Linux, Windows and macOS (Apple Silicon). Everything is native Rust: the audio engine, and
an interface drawn with [Slint](https://slint.dev). There's no web browser inside, so it
starts fast and stays light on memory.

![Two decks in DJ mode](docs/images/dj.webp)

## Features

### Listening

- Gapless playback and optional crossfades, a 10-band EQ with presets, and volume levelling
  (EBU R128 loudness, per track or per album, with a master limiter).
- Albums, songs, artists, playlists, favourites and search, in the same shapes for your
  server and your local folders.
- Offline downloads: originals are saved under `~/Music/Blackbird/Artist/Album/` and played
  from disk afterwards.
- Lyrics, synced where possible, in a full-screen player with visualisers: round and bar
  styles around the cover, and classic full-screen ones (vintage VU meters, aurora, synthwave, tunnel,
  starfield, kaleidoscope and more) that cycle on their own if you like.
- A 3D album shelf to flick through your records, and quality badges (Hi-Res, bit depth and
  sample rate) on every album and track.
- Media keys and desktop now-playing widgets (MPRIS on Linux, System Media Transport Controls
  on Windows). On Linux it can pause or duck other players, pause them when it starts, keep
  the screen awake while music plays, and pause before the system suspends.
- Themes, accent colours, Pywal colours (with the wallpaper), and panels you can float, dock
  and rearrange. A see-through window shows the real desktop behind it with a tint (Linux and
  Windows); on niri, Settings also sets the blur behind it (windows behind or wallpaper only).
- Listening mode skips BPM and waveform analysis, so plain playback stays light.
- USB DAC EQ: tune the parametric EQ built into dongles with a WalkPlay DSP (tested on the
  EPZ TP35 Pro): drag bands on a response graph and hear it live, save it to the DAC so it
  follows the dongle to any computer or phone, import AutoEQ / Equalizer APO presets, copy
  Blackbird's own EQ across, and set the DAC's gain and digital filter. No driver needed on
  Windows or macOS; on Linux, "Allow access" installs a one-line udev rule (asks once for
  your password).

### DJ mode

- Two decks with colour waveforms, jog wheels (grab or scroll on them to scratch, Ctrl+drag
  scrubs both decks), cue, 8 hot cues per song, beat loops (halve/double), a tempo fader with
  a spring-loaded pitch bend fader beside it, and key lock.
- RESET FX (or R with the pointer over a deck) drops every effect, loop, EQ cut and muted stem
  on that deck at once, so you can build something up and then drop it out.
- New music never cuts off a live mix: playing an album, a playlist, a shuffle or a radio
  station while a deck is playing queues it after the current track instead.
- Next (media keys, Ctrl+→, the deck's skip button) mixes into the track waiting on the other
  deck, beat-matched over 8 bars.
- BPM, beat grid and musical key detection, done once per song and cached. The grid can be
  nudged, reset, and given a downbeat ("make this bar 1").
- SYNC with beat and bar lock, a beat-match meter, bar.beat and phrase counters, and a key
  wheel that shows which keys mix with what's on the decks (Camelot notation).
- Mixer: 3-band isolator EQ with full kills, a low-pass/high-pass filter, beat-synced echo,
  reverb, channel faders, crossfader, and headphone cue (including split cue for one pair
  of earphones: master in the left ear, cued decks in the right).
- "Mix A ▸ / Mix B ▸" blends across over a chosen number of bars, starting on the bar.
- A simple mixer view for transitions and mashups, as an alternative to the full decks.

![The simple mixer](docs/images/simple.webp)

- Coach mode: live tips while you learn to mix.
- Record the master output to WAV (saved in a `Blackbird Recordings` folder next to your
  music folder).
- MIDI controllers: hot-plugged, with built-in presets for the Pioneer DDJ-FLX4 and the
  Hercules DJControl Inpulse 200, and MIDI Learn for anything else.

### Auto DJ

- The queue mixes itself: each transition is beat-matched and placed on the bar and phrase
  grid, using the track structure (where the beat comes in, the first drop, the outro).
- Choose how much of each track it plays: full, most of it, highlights, or varied.
- Optionally blends on separated stems when both tracks have them, eases the new track back
  to its own tempo after the mix, and can skip live recordings.
- Move its mix-in and mix-out points by dragging them on the waveform, or stop a mix where
  it is. Hand blends you start yourself are finished by Auto DJ, and pressing Mix early
  still brings the next track in at the point Auto DJ chose.
- Shuffles, random mixes and radio starts are put in a mixable running order: each step is
  close in tempo (half and double time count), harmonically compatible, and not the same
  artist twice in a row. "Replan" re-orders the rest of the queue the same way.

### Stem separation

- Splits a track into vocals, drums, bass and the rest with HTDemucs (MIT licence) through
  ONNX Runtime, on your own computer. Nothing is uploaded.
- Mute or solo each stem on a deck. Separations are cached on disk; they can run
  automatically for every track that lands on a deck, and several at once when there's
  enough memory. It uses the GPU where it can, with a faster, lighter model to choose from.
- The model is a one-time download of about 166 MB (see [Privacy](#privacy-and-network-use)),
  fetched only when you first ask for stems. It's checked against a SHA-256 hash.

### Sampler

- 4 banks of pads, each one-shot, hold or toggle, with built-in sounds on bank 1.
- Capture the last 4, 8 or 16 beats (or the active loop) from a deck: captured loops start on
  a bar line and stay locked to the playing deck's beat grid, even while scratching.
- Load audio files or drag a track from the library onto a pad; trim, set volume, and
  quantise pad starts to the beat or bar. Pads are saved between sessions.

### Phone remote and casting

<img src="docs/images/remote.webp" alt="The phone remote" width="300" align="right">

- "Share the party" starts a small web server on your local network and shows a QR code.
  Guests scan it to see the queue, and, if you allow it, add songs, control playback, or mix
  (crossfader, decks, Auto DJ). A phone can also listen to the live mix.
- Access needs the random key in the QR link; without it only the app icon is served.
- Cast the live mix (transitions, EQ and effects included) to a Chromecast or Google Cast
  speaker, in low-latency (WAV) or smooth (MP3) mode. See [docs/casting.md](docs/casting.md).

<br clear="right">

### Library, genres, eras and radio

![Genres](docs/images/genres.webp)

- **Genres**: a genre family tree that cleans up messy tags, with a Focus to Wide slider so
  a mix can stay inside one subgenre or wander to its relatives.
- **Eras**: browse by decade, year and season (northern or southern), and keep Auto DJ to an
  era.
- **Radio**: when the queue runs out it keeps going with songs that fit: tracks the server
  lists as similar, the same and similar artists, shared genres, tempo and era, without
  the same artist over and over. Album and artist radio are built around the whole album or
  artist, not just the first song.
- BPM and key results are shared between your computers through your own server, so a
  library is only analysed once (see below).

### Fix metadata

- **Fix metadata** on an album looks it up on MusicBrainz and shows what it would change:
  genre, first release date, album artist, titles, artists, track and disc numbers, and a
  missing or low-resolution cover from the Cover Art Archive. Tick the changes you want.
- Blackbird writes them into the music files (point it at the folder your server scans, on
  the same computer or a mounted share) and asks Navidrome to rescan (needs an admin account).
- **Find albums to fix** lists albums with no genre, year or cover, and albums split in two
  by inconsistent tags.
- Every fix can be undone from Settings; replaced covers are backed up first.

### Updates

- Blackbird checks GitHub for a new release at start and every six hours (you can turn this
  off), and shows an Update button when one is out.
- Install downloads the build for your system, checks it against the SHA-256 GitHub
  publishes, installs it and restarts. Nothing installs without asking you.

## Screenshots

| | |
|---|---|
| ![An album, with its Hi-Res badge](docs/images/album.webp) | ![Artists](docs/images/artists.webp) |
| ![Eras: browse by decade, year and season](docs/images/eras.webp) | ![The aurora visualiser](docs/images/visualiser.webp) |
| ![DJ mode](docs/images/dj.webp) | ![The simple mixer](docs/images/simple.webp) |

## Install

Downloads are on the [releases page](https://github.com/cakelesscoder/blackbird/releases).
None of the builds are signed.

**Linux (x86_64):** `blackbird-X.Y.Z-linux-x86_64.tar.gz`

Needs ALSA or PipeWire, D-Bus and fontconfig, which desktop Linux almost always has. Unpack it
and run `./install.sh` (installs to `~/Programs/Blackbird` and adds a launcher entry), or just
run `./blackbird`. If you used it under its old names (Deckify, Skylark), your settings,
login, downloads and recordings move over on first start.

**macOS (Apple Silicon):** `Blackbird_X.Y.Z_aarch64.dmg`

The app isn't signed or notarised. On first launch, right-click it and choose Open, or run
`xattr -dr com.apple.quarantine /Applications/Blackbird.app`.

**Windows (x64):** `Blackbird_X.Y.Z_x64_en-US.msi`

Needs the [Microsoft Visual C++ 2015-2022 Redistributable](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist)
(x64). It's cross-built on Linux and gets little testing on real Windows, so please report
problems. SmartScreen may warn about an unknown publisher.

## Requirements

- A [Navidrome](https://www.navidrome.org/) server, or another Subsonic-compatible server
  (Blackbird uses OpenSubsonic extensions such as lyrics when the server has them). Or no
  server at all: choose "Use music on this computer" at the login screen, and add folders
  under Local Files. Local tracks work everywhere, including DJ mode.
- Stem separation runs on the CPU and needs about 1 GB of free memory per separation.

## Building from source

You need a stable Rust toolchain. On Linux, also the ALSA, D-Bus and fontconfig development
files (`alsa-lib`, `dbus`, `fontconfig` on Arch; `libasound2-dev`, `libdbus-1-dev`,
`libfontconfig-dev` on Debian and Ubuntu).

```sh
cargo build --release -p blackbird     # target/release/blackbird-native
cargo test -p blackbird-core
scripts/build-linux.sh                 # release build + tarball in target/dist, without your folder names in it
```

The `ort` crate downloads a prebuilt ONNX Runtime during the first build. On macOS,
[.github/workflows/macos.yml](.github/workflows/macos.yml) builds the `.dmg` on a GitHub
runner when a release is published and attaches it to the release.

The Windows installer is cross-built on Linux with `scripts/build-windows.sh`; see
[scripts/windows/README.md](scripts/windows/README.md).

Development tooling:

- `BLACKBIRD_APP_ID=<id>` runs a separate copy with its own settings and data, next to the
  one you're listening with.
- `--shot "size:1600x1000;route:albums;wait:3;shot:/tmp/a.png"` draws the real interface
  without a window and saves screenshots; it can click, type, load decks and open the
  visualiser too (see `app/src/shot.rs`). The README screenshots are made this way.
- `core/examples/`: `probe.rs` (decode and analyse one file or URL), `bench.rs` (BPM analysis
  over a directory), `stemtest.rs`, and others.

## Architecture

```
core/src/         the engine, with no UI
  audio/          the realtime engine: two decks, mixer, crossfader, transitions (engine.rs),
                  DSP and FX, decoding (symphonia), output (cpal), tempo/key/structure
                  analysis, loudness, stems (ONNX Runtime), sampler, recorder
  player.rs       the "conductor": queue, preloading, gapless/crossfade/Auto DJ, scrobbles
  subsonic.rs     Subsonic/OpenSubsonic client
  library.rs      local folders, served in the same shapes as the Subsonic API
  radio.rs, flow.rs, genres.rs   radio, running order, the genre tree
  share.rs, share.html, livestream.rs, cast.rs   phone remote, live stream, Cast
  infosync.rs     BPM/key sharing through the server
  metafix.rs      tag fixes from MusicBrainz (lofty), with undo
  updater.rs      release check, download, checksum and install
  peq.rs          USB DAC hardware EQ over HID (hidraw on Linux, hidapi elsewhere)
  midi.rs, media.rs, mediabus.rs, lyrics.rs, downloads.rs, config.rs
app/ui/           the interface in Slint: shell, library, player, queue, DJ, settings
app/src/          the window, the bridge between the interface and the core, the
                  visualisers (viz/) and the screenshot tool (shot.rs)
shelf3d/          software 3D for the album shelf
```

The interface never touches audio. The engine runs the mix sample by sample on its own
thread, so transitions land exactly on the beat however busy the interface is.

## Privacy and network use

Blackbird has no accounts, analytics or telemetry. Here is every network connection it makes:

- **Your server.** Browsing, streaming, cover art, downloads, favourites, playlists, lyrics
  (when the server has them), similar artists for radio, and scrobbles (play counts) all go
  to the Subsonic server you log in to. Your password isn't stored: the app keeps the server
  address, your username and a salted token in `session.json` in its config folder
  (`~/.config/blackbird` on Linux).
- **BPM and key sync.** So a library is only analysed once, Blackbird stores song ids with
  their BPM, beat offset and key in the comment of one private playlist on your own server
  ("Blackbird · BPM & key data", hidden in the app). Nothing else is put there.
- **LRCLIB.** When a song has no lyrics locally or on your server, Blackbird looks them up on
  [lrclib.net](https://lrclib.net) by artist, title, album and duration. This is on by
  default; untick the online lookup in the lyrics view to turn it off. Results are cached.
- **Hugging Face.** The stem model is downloaded once from huggingface.co, only when you
  first ask for stems.
- **Your local network, only while you use them.** The phone remote serves a web page on your
  LAN (protected by a random key); casting finds speakers with mDNS and connects to them.
- **MusicBrainz and the Cover Art Archive**, only when you use Fix metadata: album and
  artist names are searched on musicbrainz.org, and covers come from coverartarchive.org.
- **GitHub.** The update check reads the latest release from api.github.com (turn it off in
  Settings → Updates); updates download from github.com when you choose Install.
- **Links you click.** "Open in Spotify" opens a Spotify search in your browser.

Analysis results, loudness, hot cues, lyrics, stems, sampler pads and the queue stay in the
app's data and config folders on your computer.

## Support

Blackbird is free. If it's become part of how you listen or mix, you can
[buy me a coffee](https://buymeacoffee.com/cakelesscoder). Bug reports and feature ideas in
[Issues](https://github.com/cakelesscoder/blackbird/issues) help just as much.

## License

TODO: no license has been chosen yet. Until there is a LICENSE file, the code is not licensed
for reuse. The bundled stem model, HTDemucs, is MIT-licensed.

The interface is built with [Slint](https://slint.dev), used under its royalty-free licence.

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)
