# Built-in models

`beat_this_small0.onnx` and `beat_this_mel.f32` are compiled into Blackbird (`src/audio/beats.rs`).

- **Beat This!** (`small0` checkpoint): Foscarin, Schlüter & Widmer, *Beat this! Accurate beat
  tracking without DBN postprocessing*, ISMIR 2024. Code and weights from
  https://github.com/CPJKU/beat_this, MIT licence, Copyright (c) 2024 Institute of Computational
  Perception, JKU Linz, Austria.
- `beat_this_small0.onnx`: the PyTorch checkpoint exported with `torch.onnx.export` (opset 17) for
  one window of 1500 frames × 128 mel bands; outputs `beat` and `downbeat` logits. Matches the
  PyTorch model to 4e-6.
- `beat_this_mel.f32`: torchaudio's mel filterbank for the reference front end (513 × 128,
  row-major little-endian float32; slaney scale, 30 Hz–11 kHz).

Re-export: `scripts/bpm-tuning/export_beat_this.py`.

MIT licence (Beat This!):

    Permission is hereby granted, free of charge, to any person obtaining a copy of this software
    and associated documentation files (the "Software"), to deal in the Software without
    restriction, including without limitation the rights to use, copy, modify, merge, publish,
    distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the
    Software is furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all copies or
    substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING
    BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
    NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
    DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
