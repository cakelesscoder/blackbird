# Key detector tuning

Tools for scoring Blackbird's key detection (`core/src/audio/key.rs`) against annotated keys, for
fitting its templates, and for checking a change on a sample of a real library before it ships.

The data stays outside the repo, under `~/.cache/blackbird-build/`:

| Folder | What | Used for |
|---|---|---|
| `keycorpus-mtg/` | [GiantSteps MTG key dataset](https://github.com/GiantSteps/giantsteps-mtg-key-dataset): 1486 two-minute electronic excerpts, keys annotated by hand with a confidence | tuning (the 1159 with one key at confidence 2) |
| `keycorpus/` | [GiantSteps key dataset](https://github.com/GiantSteps/giantsteps-key-dataset): 604 excerpts, annotated keys | held-out test: never fitted on |
| `keycorpus-lib/` | a sample of your own library (it names your songs, so it never goes in the repo) | cross-genre check against reference detectors |

## Setup

```sh
cd ~/.cache/blackbird-build
git clone --depth 1 https://github.com/GiantSteps/giantsteps-key-dataset keycorpus
git clone --depth 1 https://github.com/GiantSteps/giantsteps-mtg-key-dataset keycorpus-mtg
# audio: every md5/<id>.md5 names one file on the datasets' mirror (834 MB and 2 GB)
(cd keycorpus     && mkdir -p audio && ls md5 | sed 's/\.md5$//' | xargs -P 16 -I{} curl -sfo audio/{}.mp3 https://www.cp.jku.at/datasets/giantsteps/backup/{}.mp3)
(cd keycorpus-mtg && mkdir -p audio && ls md5 | sed 's/\.md5$//' | xargs -P 16 -I{} curl -sfLo audio/{}.mp3 https://www.cp.jku.at/datasets/giantsteps/mtg_key_backup/{}.mp3)
cp <repo>/scripts/key-tuning/*.py keycorpus/          # the scripts run from keycorpus/
python3 keycorpus/prep.py keycorpus keycorpus-mtg     # decoded PCM at the detector's working rate
```

Needs Python 3 with numpy and scipy, and ffmpeg. Set `OMP_NUM_THREADS=1` when running the
scripts that use a process pool (`prep.py`, `feat2.py`, `final.py`), or the maths library's own
threads fight the pool.

## Scoring the detector as built

```sh
cargo build --release -p blackbird-core --example keys
cd ~/.cache/blackbird-build/keycorpus
<repo>/target/release/examples/keys audio 16 > rust.tsv     # 604 tracks, ~6 s
python3 score.py rust.tsv
```

`score.py` gives the MIREX weighted score (same key 1, a fifth out 0.5, relative major/minor 0.3,
parallel 0.2) and each kind of miss. "Mix-compatible" is same + fifth + relative: next to each
other on the Camelot wheel, so a mix still sounds right.

## Where it stands (2026-12-24, 0.5.11)

Held-out test set (604 tracks):

| Detector | Weighted | Same key | Mix-compatible | Clashing |
|---|---|---|---|---|
| 0.5.10 and before: one chroma from 55 Hz, Temperley profiles | 51.9 | 39.2% | 64.2% | 24.3% |
| 0.5.11: two registers, fitted templates | 69.9 | 61.9% | 78.8% | 16.2% |

On the tuning set the new one scores 70.1 (5-fold) and 70.5 fitted on all of it, so the test
number isn't a lucky split.

What made the difference, measured on the way (`lab2.py`, `learn.py`):

- **The profiles**, far more than anything in the signal processing. Temperley's profiles with
  the best frame settings found: 52–53. Tonic-rotated mean profiles of the tuning set: 63–64.
  Templates fitted to tell the 24 keys apart (`learn.py`: one weight per pitch class and mode,
  shared across tonics, softmax loss): 68–70.
- **Two registers** (below middle C, and from it up), each with its own template: +1.5 on the
  tuning set (68.6 to 70.1, 5-fold) and +0.4 on the test set. Three or four registers added at
  most 0.3 on the tuning set.
- **Bin weighting**: a bin counts fully on a semitone and not at all half-way to the next
  (slope 2.0, was 1.6), and notes start at E2 (82 Hz) instead of 55 Hz, where a semitone is
  narrower than a bin and kick drums live. With the Temperley profiles alone, these two took the
  tuning score from 47.4 to 52.3; every best setting with any profile used them.
- **No gain**: longer windows (8192, 16384), tuning correction (±20, ±40 cents), log or square
  root magnitudes, spectral peaks only.

The Rust detector and `final.py` give the same key on all 604 test tracks; `replica.py` does the
same for the old detector (so old-against-new comparisons can be made from PCM alone).

### Sample rate

The old detector averaged every 4 samples whatever the file's rate, so a 96 kHz file was analysed
with bins twice as wide as a 44.1 kHz one. Its lowest notes then fell on single bins near A♯1, F2
and A♯2, and the bass piled up there: the same music resampled got a different key in 7 of 12 test
tracks, and across a library of 6200 analysed songs, tracks above 48 kHz had A♯ as tonic 8.0% of
the time against 3.4% for the rest. The detector now works at about 11 kHz for any input rate
(`WORK_RATE`); the same 12 tracks get one key each at 96 and 44.1 kHz.

### Other genres

Both datasets are electronic music, so the fit was checked on a library sample (`library/`): 360
songs, 120 electronic and 240 of everything else (at most 4 an artist), against madmom's key CNN
and Essentia's KeyExtractor with three profile sets. Agreement with the consensus (songs where
madmom and at least one Essentia result name the same key), old → new, weighted:

| | n | Old | New | Clashing, old → new |
|---|---|---|---|---|
| Electronic | 84 | 70.2 | 82.5 | 9.5% → 6.0% |
| Everything else | 192 | 73.8 | 80.2 | 12.0% → 7.8% |

Against madmom alone: 63.3 → 78.5 and 68.7 → 73.3. The new detector agrees with madmom about as
well as Essentia's best profile sets do (75.1 against 78.3 for `edma` and 76.4 for `shaath`).

```sh
mkdir -p ~/.cache/blackbird-build/keycorpus-lib && cd ~/.cache/blackbird-build/keycorpus-lib
cp <repo>/scripts/key-tuning/library/*.py .
python3 fetch.py                                   # the sample, as 192 kbps MP3 from your server (login from Blackbird's session.json)
python3 ../keycorpus/prep.py "$PWD"
python3.11 -m venv ../keycorpus/py311 && ../keycorpus/py311/bin/pip install essentia "numpy<2" cython setuptools scipy mido \
  && ../keycorpus/py311/bin/pip install --no-build-isolation git+https://github.com/CPJKU/madmom
../keycorpus/py311/bin/python refs.py              # refs.tsv, ~8 min
<repo>/target/release/examples/keys audio 16 > new.tsv
python3 compare.py new.tsv                         # old.tsv is made from replica.py on first run
```

## Changing the detector

1. Try it in Python first: `feat2.py <N> <hop> <corpus>...` caches per-track features for a grid of
   settings, `lab2.py` and `learn.py` sweep over them (tuning-set score first; the test score is
   printed only for reference, don't pick by it).
2. Write the candidate out exactly in `final.py`, `python3 final.py fit` (writes
   `templates.json`, prints both scores), port to `key.rs`, and check the two agree track for track.
3. Run the library check.
4. Bump `TRACK_INFO_VERSION` in `core/src/player.rs`: cached keys are only redone when it moves.
