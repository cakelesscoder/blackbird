import numpy as np, os, sys, glob
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from multiprocessing import Pool
from lab import REFS, DIRS, TEMP, classify, evaluate
def rust_chroma(p, N=4096, hop=2048, sr=11025.0, fmin=55.0, fmax=2000.0, slope=1.6):
    x = np.load(p).astype(np.float32) / 32768.0
    win = (0.5 - 0.5 * np.cos(2 * np.pi * np.arange(N) / N)).astype(np.float32)
    f = np.arange(1, N // 2) * sr / N
    midi = 69 + 12 * np.log2(f / 440.0); pc = np.round(midi).astype(int) % 12
    w = 1 - np.abs(midi - np.round(midi)) * slope
    ok = (f >= fmin) & (f <= fmax) & (w > 0)
    M = np.zeros((12, ok.sum())); M[pc[ok], np.arange(ok.sum())] = w[ok]
    tot = np.zeros(12); nfr = 1 + (len(x) - N) // hop if len(x) >= N else 0
    for s in range(0, nfr, 128):
        fr = np.stack([x[i * hop:i * hop + N] for i in range(s, min(nfr, s + 128))]) * win
        mag = np.abs(np.fft.rfft(fr, axis=1))[:, 1:N // 2][:, ok]
        c = mag @ M.T; n = np.linalg.norm(c, axis=1, keepdims=True)
        tot += (c / np.maximum(n, 1e-12))[n[:, 0] > 1e-6].sum(0)
    return tot
def one(p): return os.path.basename(p)[:-4], rust_chroma(p)
if __name__ == '__main__':
    files = [f for f in sorted(glob.glob(DIRS['gs'] + '/pcm/*.npy'))]
    with Pool(18) as pool: res = pool.map(one, files, chunksize=4)
    ids = [i for i, _ in res]; C = np.stack([c for _, c in res]); ref = np.array([REFS['gs'][i] for i in ids])
    print('python replica of the shipped detector on the test set:', evaluate(classify(C, TEMP), ref))
    # agreement with the Rust output
    N = ['C','C#','D','D#','E','F','F#','G','G#','A','A#','B']
    rust = {l.split('\t')[0]: l.split('\t')[2] for l in open('base.tsv')}
    est = classify(C, TEMP); same = sum(1 for i, (t, m) in zip(ids, est) if rust[i] == N[t] + ('m' if m else ''))
    print('same key as the Rust build on', same, 'of', len(ids))
