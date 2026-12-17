#!/usr/bin/env bash
# Set up the tempo-tuning corpus folder: Python envs and reference models.
# Usage: scripts/bpm-tuning/setup.sh [corpus dir]   (default ~/.cache/blackbird-build/bpmcorpus)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
dir="${1:-$HOME/.cache/blackbird-build/bpmcorpus}"
mkdir -p "$dir" && cd "$dir"
# A small venv just to get uv; the system Python can be too new for essentia.
[ -x uvenv/bin/uv ] || { python3 -m venv uvenv && uvenv/bin/pip install -q uv numpy; }
if [ ! -x py311/bin/python ]; then
  uvenv/bin/uv python install 3.11
  uvenv/bin/uv venv -q -p 3.11 py311
  VIRTUAL_ENV=py311 uvenv/bin/uv pip install -q essentia-tensorflow librosa "numpy<2" cython setuptools soxr einops rotary-embedding-torch
  VIRTUAL_ENV=py311 uvenv/bin/uv pip install -q --no-build-isolation "git+https://github.com/CPJKU/madmom"
  VIRTUAL_ENV=py311 uvenv/bin/uv pip install -q torch torchaudio --index-url https://download.pytorch.org/whl/cpu
  VIRTUAL_ENV=py311 uvenv/bin/uv pip install -q "git+https://github.com/CPJKU/beat_this"
fi
for m in deepsquare-k16-3 deeptemp-k16-3; do
  [ -f $m.pb ] || curl -sSfLo $m.pb https://essentia.upf.edu/models/tempo/tempocnn/$m.pb
done
# The scripts run from the corpus folder.
cp -f "$here"/*.py .
echo "Ready in $dir. See $here/README.md for the steps."
