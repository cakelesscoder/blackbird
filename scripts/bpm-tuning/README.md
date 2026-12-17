# Tempo detector tuning

Tools for measuring Blackbird's BPM detection against independent detectors on a sample of a real
library, and for trying changes offline before they go into `src-tauri/src/audio/tempo.rs`.

The data (song lists, results, audio) stays in a corpus folder outside the repo, by default
`~/.cache/blackbird-build/bpmcorpus`, since it names the songs in a personal library. Everything
below runs from that folder.

## Setup

```sh
scripts/bpm-tuning/setup.sh            # Python 3.11 env (essentia, madmom, librosa, Beat This!), models; copies the scripts
cd ~/.cache/blackbird-build/bpmcorpus
uvenv/bin/python sample.py             # songs.json, meta.tsv (tuning set), meta_test.tsv (held-out test set)
uvenv/bin/python fetch.py              # original audio for both sets into audio/ (~20 GB for 900 songs)
```

`sample.py` reads the server login from Blackbird's own `~/.config/blackbird/session.json` and the
cached BPMs from `~/.local/share/blackbird/trackinfo.json`. It keeps existing `meta*.tsv` files, so
results stay comparable between rounds.

## Steps

| Step | Command | Output | Time (22 threads, idle machine) |
|---|---|---|---|
| Blackbird's own answer | `~/Programs/blackbird-src/src-tauri/target/release/examples/onsets audio dump meta_all.tsv > new.tsv` (build with `cargo build --release --example onsets`) | `new.tsv` (id, BPM); `dump/` onset envelopes and waveforms | ~10 min |
| Reference detectors | `py311/bin/python refs.py` (resumable) | `refs.tsv`: id, TempoCNN deepsquare, TempoCNN deeptemp, madmom, madmom 2nd, Essentia RhythmExtractor2013, librosa | ~1.5 h |
| Drum-band onsets | `py311/bin/python bands.py` | `bands/*.npz` (kick, snare, hat, full flux at ~200 fps) | ~15 min |
| Beat This! | `BT_THREADS=16 py311/bin/python bt.py small0`, then `final0` (resumable) | `bt_<model>.tsv` (id, BPM, seconds), `bt_<model>/*.npz` (beats, downbeats) | ~1 h each |
| Score | `uvenv/bin/python score.py` | accuracy of every detector against the 5-detector consensus | seconds |

`score.py` counts a song only when at least 3 of the 5 reference detectors agree (within 4%), and
leaves a detector's own vote out when scoring it. It reports the whole set and the held-out test set
separately: tune on `meta.tsv` songs, quote the test-set number.

`snare.py` has the drum-band features tried in round 2 (where kick, snare and hats fall on a 4-count
cycle); they didn't help.

## Where it stands (2026-12-05, round 2 done)

Round 1 (0.3.27): the octave rule in `tempo::octave` (halve 155+ BPM unless the genre is fast),
picked against TempoCNN on the 504-song tuning set.

Round 2: `refs.tsv` covers 902 of 904 songs; at least 3 of the 5 detectors agree on 823. Right
tempo against that consensus:

| Detector | All | Held-out test |
|---|---|---|
| TempoCNN deeptemp / deepsquare | 93.3% / 91.3% | |
| Essentia RhythmExtractor2013 | 90.8% | |
| Blackbird 0.3.27 (onset detector + octave rule) | 83.5% | 82.1% |
| Beat This! small0, tempo from the median beat interval | 77.4% | 73.7% |
| Beat This! small0, most common interval + octave rule (halve from 168) | 88.5% | 86.8% |
| Blackbird 0.3.28 (`examples/beats`: tracker + 8-beat spans + fine-tune) | 90.0% | 88.7% (0.3.27 on the same songs: 81.6%) |

Beat This! gets the tempo right up to octave more often (95.8% of test songs ignoring double/half,
against 92.4%), so it makes far fewer 3:2 and "slightly off" mistakes. Reading the tempo as the most common interval (`bt_rescore.py`) rather than the median
matters, as does picking the halving point on the tuning half (`bt_sweep.py`: flat 166–172).
That is what 0.3.28 ships (`src/audio/beats.rs`, `tempo::from_beats`), with the onset detector
fine-tuning the BPM around the tracker's tempo and the downbeats setting bar 1.

Check the Rust implementation end to end: `cargo build --release --example beats`, run
`target/release/examples/beats audio <out> meta_all.tsv > rust.tsv` here, then
`uvenv/bin/python rust_score.py rust.tsv` (and `rust_sweep.py rust.tsv` for the halving point,
flat from 166 to 176 on the tuning songs). The ONNX model comes from `export_beat_this.py`.

## What didn't work

- Deezer's BPM (`api.deezer.com/track/<id>`, field `bpm`): only about 1 song in 3 has one, and as an
  octave tie-breaker it was wrong on 28 of 30 changes.
- Off-beat strength, ACF ratios, onset density, band energy ratios and the drum-band features added
  nothing over tempo + genre in leave-one-out cross-validation.
- Online sources: AcousticBrainz is closed (its BPM came from the same Essentia extractor run here);
  GetSongBPM needs an API key; Spotify's audio features aren't available to new apps.

## Round 3 (0.3.29): the reference can't settle the octave

After 0.3.28 the library had 453 songs at 155–167 BPM, many of them half-time grooves read
double (Gorillaz' *Hallelujah Money* at 162). Scripts, run on `rust_v3.tsv` (0.3.28's
`examples/beats` output; `rust_v3_beats/` holds its beats):

- `oct.py`: errors by tempo band. At 155–168, 43 songs agree with the reference, 11 are double.
- `sweep3.py`: fold floor and halving point. Nothing beats the current 78 / 168 on test songs;
  lowering the halving point to 155 breaks about 3 songs (by the reference) for each one it fixes.
- `tb.py`: taking the octave from TempoCNN / Essentia / madmom instead is worse on every split.
- `half.py`, `lr.py`, `lr2.py`: snare-band alternation on the tracked beats (`bands/`) does
  separate half-time grooves (median 1.32 vs 1.09), but a logistic rule on it gains only
  0.5 points in 5×5-fold cross-validation.

The reference is the limit: the five detectors split on the octave of exactly these songs
(*Leave Out All the Rest* comes out at 161, Pendulum's *Sounds of Life* at 87). So 0.3.29 adds
Settings → DJ → *Check tempos by ear*: the user rates borderline songs against a click at
either reading, and the answers land in `<data dir>/tempo-votes.json` (detected, chosen, genre).
Fit the halving rule to those next, with the snare feature from `half.py` as a candidate.
