# Tempo detector tuning

Tools for measuring Deckify's BPM detection against independent detectors on a sample of a real
library, and for trying changes offline before they go into `src-tauri/src/audio/tempo.rs`.

The data (song lists, results, audio) stays in a corpus folder outside the repo, by default
`~/.cache/deckify-build/bpmcorpus`, since it names the songs in a personal library. Everything
below runs from that folder.

## Setup

```sh
scripts/bpm-tuning/setup.sh            # Python 3.11 env (essentia, madmom, librosa, Beat This!), models; copies the scripts
cd ~/.cache/deckify-build/bpmcorpus
uvenv/bin/python sample.py             # songs.json, meta.tsv (tuning set), meta_test.tsv (held-out test set)
uvenv/bin/python fetch.py              # original audio for both sets into audio/ (~20 GB for 900 songs)
```

`sample.py` reads the server login from Deckify's own `~/.config/deckify/session.json` and the
cached BPMs from `~/.local/share/deckify/trackinfo.json`. It keeps existing `meta*.tsv` files, so
results stay comparable between rounds.

## Steps

| Step | Command | Output | Time (22 threads, idle machine) |
|---|---|---|---|
| Deckify's own answer | `~/Programs/deckify-src/src-tauri/target/release/examples/onsets audio dump meta_all.tsv > new.tsv` (build with `cargo build --release --example onsets`) | `new.tsv` (id, BPM); `dump/` onset envelopes and waveforms | ~10 min |
| Reference detectors | `py311/bin/python refs.py` (resumable) | `refs.tsv`: id, TempoCNN deepsquare, TempoCNN deeptemp, madmom, madmom 2nd, Essentia RhythmExtractor2013, librosa | ~1.5 h |
| Drum-band onsets | `py311/bin/python bands.py` | `bands/*.npz` (kick, snare, hat, full flux at ~200 fps) | ~15 min |
| Beat This! | `BT_THREADS=16 py311/bin/python bt.py small0`, then `final0` (resumable) | `bt_<model>.tsv` (id, BPM, seconds), `bt_<model>/*.npz` (beats, downbeats) | ~1 h each |
| Score | `uvenv/bin/python score.py` | accuracy of every detector against the 5-detector consensus | seconds |

`score.py` counts a song only when at least 3 of the 5 reference detectors agree (within 4%), and
leaves a detector's own vote out when scoring it. It reports the whole set and the held-out test set
separately: tune on `meta.tsv` songs, quote the test-set number.

`snare.py` has the drum-band features tried in round 2 (where kick, snare and hats fall on a 4-count
cycle); they didn't help.

## Where it stands (2026-12-05)

Round 1 (0.3.27): the octave rule in `tempo::octave` (halve 155+ BPM unless the genre is fast),
picked against TempoCNN on the 504-song tuning set.

Round 2 was stopped early: `refs.tsv` covers 342 of the 904 songs, and Beat This! only 11 (`small0`).
Against the consensus on those, Deckify 0.3.27 is right on 85.6% (83.5% on the test set); Essentia's
RhythmExtractor 92.6% and TempoCNN deeptemp 92.2%. Deckify's misses: 20 half, 6 double, 10 at 3:2,
9 slightly off.

To resume: rerun `refs.py` (it skips finished songs), then `bt.py small0` and `bt.py final0`, then
add a Beat This! line to `score.py` (BPM from the median beat interval, as `bt.py` writes it).
If Beat This! comes out on top, it can run inside Deckify on the ONNX Runtime the stem separator
uses: MIT code and weights, ONNX export at `huggingface.co/musetric/beat-this-onnx` with the exact
preprocessing on its card (22050 Hz mono, n_fft 1024, hop 441 = 50 fps, periodic Hann, centred
reflect padding, magnitude / sqrt(1024), 128-band mel filterbank, `log1p(1000 x)`, 1500-frame
windows). It also finds downbeats, which would help the bar grid.

## What didn't work

- Deezer's BPM (`api.deezer.com/track/<id>`, field `bpm`): only about 1 song in 3 has one, and as an
  octave tie-breaker it was wrong on 28 of 30 changes.
- Off-beat strength, ACF ratios, onset density, band energy ratios and the drum-band features added
  nothing over tempo + genre in leave-one-out cross-validation.
- Online sources: AcousticBrainz is closed (its BPM came from the same Essentia extractor run here);
  GetSongBPM needs an API key; Spotify's audio features aren't available to new apps.
