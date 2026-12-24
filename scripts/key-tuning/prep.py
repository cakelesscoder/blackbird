"""Decode every track to mono at the rate the detector works at (source rate / 4, box filter),
as int16 .npy next to the audio: the same samples the Rust detector sees for a 44.1 kHz file."""
import sys, os, glob, subprocess, numpy as np
from multiprocessing import Pool
def one(p):
    out = p.replace('/audio/', '/pcm/')[:-4] + '.npy'
    if os.path.exists(out): return
    raw = subprocess.run(['ffmpeg', '-loglevel', 'error', '-i', p, '-ac', '1', '-ar', '44100', '-f', 's16le', '-'], capture_output=True).stdout
    x = np.frombuffer(raw, np.int16).astype(np.float32)
    n = len(x) // 4
    np.save(out, np.round(x[:n * 4].reshape(n, 4).mean(axis=1)).astype(np.int16))
if __name__ == '__main__':
    for d in sys.argv[1:]:
        os.makedirs(d + '/pcm', exist_ok=True)
        with Pool(16) as pool: pool.map(one, sorted(glob.glob(d + '/audio/*.mp3')), chunksize=8)
        print(d, len(glob.glob(d + '/pcm/*.npy')))
