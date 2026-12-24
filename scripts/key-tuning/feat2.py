"""Semitone profiles (MIDI 33..96) per track, the way the Rust detector weights FFT bins
(1 - slope * distance to the nearest semitone), for several tunings (cents), slopes and frame
treatments. usage: python3 feat2.py <N> <hop> <corpus dir> ...  ->  <dir>/f2_<N>_<hop>.npz"""
import sys, os, glob, numpy as np
from scipy import sparse
from multiprocessing import Pool
SR = 11025.0
LO, HI = 33, 96
SHIFTS = (-40, -20, 0, 20, 40)
SLOPES = (0.0, 1.6, 2.0)
KINDS = ('l2', 'lin', 'sqrt', 'log')
def matrix(N):
    f = np.arange(1, N // 2) * SR / N
    rows = []
    for sh in SHIFTS:
        midi = 69 + 12 * np.log2(f / 440.0) - sh / 100.0
        near = np.round(midi); d = np.abs(midi - near); m = near.astype(int)
        for sl in SLOPES:
            M = np.zeros((HI - LO + 1, len(f)))
            ok = (m >= LO) & (m <= HI)
            M[m[ok] - LO, np.nonzero(ok)[0]] = np.maximum(1 - sl * d[ok], 0)
            rows.append(M)
    return sparse.csr_matrix(np.concatenate(rows).astype(np.float32))   # (shifts*slopes*64, bins), ~15 entries per bin
def one(args):
    p, N, hop = args
    x = np.load(p).astype(np.float32) / 32768.0
    if len(x) < N: return os.path.basename(p)[:-4], None
    M = one.M
    nb = HI - LO + 1; ref = (SHIFTS.index(0) * len(SLOPES) + SLOPES.index(1.6)) * nb
    win = (0.5 - 0.5 * np.cos(2 * np.pi * np.arange(N) / N)).astype(np.float32)
    nfr = 1 + (len(x) - N) // hop
    out = {k: np.zeros(M.shape[0]) for k in KINDS}
    for s in range(0, nfr, 64):
        fr = np.stack([x[i * hop:i * hop + N] for i in range(s, min(nfr, s + 64))]) * win
        mag = np.abs(np.fft.rfft(fr, axis=1))[:, 1:N // 2].astype(np.float32)
        P = (M @ mag.T).T
        out['lin'] += P.sum(0)
        n = np.linalg.norm(P[:, ref:ref + nb], axis=1, keepdims=True)
        out['l2'] += (P / np.maximum(n, 1e-12))[n[:, 0] > 1e-6].sum(0)
        out['sqrt'] += (M @ np.sqrt(mag).T).T.sum(0)
        out['log'] += (M @ np.log1p(mag * (1000.0 / N)).T).T.sum(0)
    return os.path.basename(p)[:-4], out
def init(N): one.M = matrix(N)
if __name__ == '__main__':
    N, hop = int(sys.argv[1]), int(sys.argv[2])
    for d in sys.argv[3:]:
        files = sorted(glob.glob(d + '/pcm/*.npy'))
        with Pool(18, initializer=init, initargs=(N,)) as pool: res = pool.map(one, [(f, N, hop) for f in files], chunksize=4)
        ok = [(i, o) for i, o in res if o is not None]
        np.savez(f'{d}/f2_{N}_{hop}.npz', ids=np.array([i for i, _ in ok]), **{k: np.stack([o[k] for _, o in ok]).reshape(len(ok), len(SHIFTS), len(SLOPES), HI - LO + 1) for k in KINDS})
        print(d, N, hop, len(ok))
