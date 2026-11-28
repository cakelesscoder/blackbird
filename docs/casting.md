# Casting: how it works and where the delay comes from

Notes from chasing "the TV plays ~10 s behind" (November 2026). Code: `src-tauri/src/cast.rs`
(Cast v2 client, session, delay readout) and `src-tauri/src/livestream.rs` (the `/live.mp3`
and `/live.wav` streams, served by the share server in `share.rs`).

## What is known

- The delay shown in the cast panel is `audio sent on the speaker's connection - the
  speaker's currentTime`. "Slipped" (drift) is how much that has grown since the stream was
  loaded: the starting delay is the device's own buffering, growth is stalls.
- Device tested by the user: Google TV Streamer ("Living room TV").
- With 256 kbit/s MP3 it settled **10.5 s** behind. `ss -tnpmi` on the running app showed
  the TV reading in real time with an empty send queue, so none of that was on this
  machine: the TV waits before it starts and stays that far behind.
- 10.5 s x 32 KB/s = 336 KB. Other senders report the same thing: Cast devices take in
  about 350 KB before they start playing
  (github.com/SamDel/ChromeCast-Desktop-Audio-Streamer/issues/27: WAV < 5 s, MP3 320 < 10 s,
  MP3 128 > 20 s). A live stream arrives in real time, so the format's byte rate sets the delay.
- Earlier findings that still hold: `streamType: LIVE` made receivers speed up and slow
  down to chase the live edge (so we send `BUFFERED`); re-sending LOAD (for new song
  details, or to resync) makes the TV drop its buffer, which is a gap in the sound.

## What was changed (after 0.3.5)

- **Low latency** sends `/live.wav` (16-bit, the output rate, ~1.4-1.5 Mbit/s) with a 2 s
  head start. **Smooth** still sends MP3 with a 4 s head start.
- Switching mode while casting reloads the stream; a WAV stream that reaches the end of
  its 4 GB header (about six hours) is reloaded.
- Off-device check (`scripts/casttest/tv.py`, a listener that waits for 350 KB and then
  plays in real time): MP3 11.0 s behind, WAV 2.0 s, steady for 40 s through a transition.

## Result on the real TV: only a little better

The user's report after the change: "little better but not much" (no number given). So the
350 KB model does **not** fully describe this TV. Not yet known: the new delay figure, and
whether the TV buffers by time, by a much larger byte count for WAV, or re-buffers.

## Next steps

1. Get the number from the cast panel in Low latency (and whether it's red/slipping).
2. Measure on the TV itself with `scripts/casttest/probe.py` (needs the user's OK: it takes
   over the TV with silent streams and ends their cast session; they said no once).
   It streams silence in real time and prints, per variant, when playback started and the
   delay: `mp3`, `mp3pad` (400 KB ID3 tag in front, to see if padding bytes count),
   `mp3burst` (11 s head start), `wav`, `wav05`, `wav3`, `mp3live`, `wavlive`.
   ```sh
   ffmpeg -f lavfi -i anullsrc=r=48000:cl=stereo -t 60 -c:a libmp3lame -b:a 256k \
     -write_xing 0 -id3v2_version 0 -write_id3v1 0 scripts/casttest/sil.mp3
   python3 scripts/casttest/probe.py 192.168.0.36 192.168.0.100 mp3,mp3pad,wav,wav05,wavlive
   ```
   It serves on port 7312 (ufw here allows 7311-7313 from the LAN).
3. Depending on what that shows:
   - bytes still matter: raise the byte rate (24-bit / 96 kHz WAV) or pad;
   - the TV buffers by time whatever the format: the Default Media Receiver can't be
     tuned, so the options are a custom receiver app (registered Cast app id, plays the
     stream through its own low-buffer player) or accepting the delay and hiding it
     (delay the local output and the on-screen position to match the speaker).

## Checking a stream without a Cast device

Start the test copy (`scripts/uitest/README.md`) with `share_on: true`, play something, then
in the test directory: `python3 tv.py /live.wav 'b=2&l=4' 40 350000`
(path, query, seconds to listen, bytes the pretend device needs before it plays).
