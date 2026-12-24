"""The key detector as it goes into core/src/audio/key.rs, written out exactly, with the fit of its
templates. Works on the decimated mono PCM (prep.py).
  python3 final.py fit      -> templates.json (fitted on the MTG tuning set), scores on both sets
  python3 final.py run DIR  -> DIR/final.tsv for DIR/pcm/*.npy (id, rate, key)"""
import sys, os, glob, json, numpy as np
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from scipy import sparse
from multiprocessing import Pool
N, HOP = 4096, 2048
LO, SPLIT, HI = 40, 60, 96          # MIDI: E2 .. C7; registers below / from middle C
SLOPE = 2.0
NAMES = ['C', 'C#', 'D', 'D#', 'E', 'F', 'F#', 'G', 'G#', 'A', 'A#', 'B']
def bin_map(sr):
    """FFT bin -> (semitone, weight): 1 on the semitone, falling to 0 half-way to the next."""
    f = np.arange(1, N // 2) * sr / N
    midi = 69 + 12 * np.log2(f / 440.0); near = np.round(midi); w = np.maximum(1 - SLOPE * np.abs(midi - near), 0)
    m = near.astype(int); ok = (m >= LO) & (m <= HI) & (w > 0)
    M = sparse.csr_matrix((w[ok], (m[ok] - LO, np.nonzero(ok)[0])), shape=(HI - LO + 1, len(f)), dtype=np.float32)
    return M
def registers(x, sr=11025.0):
    """PCM at the working rate -> (2, 12) pitch-class sums: [below middle C, middle C and up]."""
    M = bin_map(sr)
    win = (0.5 - 0.5 * np.cos(2 * np.pi * np.arange(N) / N)).astype(np.float32)
    tot = np.zeros(HI - LO + 1)
    nfr = 1 + (len(x) - N) // HOP if len(x) >= N else 0
    for s in range(0, nfr, 128):
        fr = np.stack([x[i * HOP:i * HOP + N] for i in range(s, min(nfr, s + 128))]) * win
        mag = np.abs(np.fft.rfft(fr, axis=1))[:, 1:N // 2].astype(np.float32)
        P = (M @ mag.T).T.astype(np.float64)
        n = np.linalg.norm(P, axis=1, keepdims=True)
        tot += (P / np.maximum(n, 1e-12))[n[:, 0] > 1e-6].sum(0)
    out = np.zeros((2, 12))
    for m in range(LO, HI + 1): out[0 if m < SPLIT else 1, m % 12] += tot[m - LO]
    return out
def shape(R):
    """(.., 2, 12) register sums -> what the templates are matched against."""
    X = np.sqrt(R / np.maximum(R.sum(-1, keepdims=True), 1e-12))
    X = X - X.mean(-1, keepdims=True)
    return X / np.maximum(np.linalg.norm(X, axis=-1, keepdims=True), 1e-12)
def one(p):
    return os.path.basename(p)[:-4], registers(np.load(p).astype(np.float32) / 32768.0)
def collect(d):
    files = sorted(glob.glob(d + '/pcm/*.npy'))
    with Pool(18) as pool: res = pool.map(one, files, chunksize=8)
    return [i for i, _ in res], np.stack([r for _, r in res])
def label(k): return NAMES[int(k[0])] + ('m' if int(k[1]) else '')
if __name__ == '__main__':
    from lab import REFS, DIRS, evaluate
    from learn import fit, predict, cv
    if sys.argv[1] == 'fit':
        data = {}
        for ds in ('mtg', 'gs'):
            ids, R = collect(DIRS[ds]); keep = [j for j, i in enumerate(ids) if i in REFS[ds]]
            data[ds] = (shape(R[keep]), np.array([REFS[ds][ids[j]] for j in keep]))
        Xtr, rtr = data['mtg']; Xte, rte = data['gs']
        print('tuning set, 5-fold:', round(cv(Xtr, rtr, l2=1e-3, steps=300), 1))
        Wt = fit(Xtr, rtr, l2=1e-3, steps=300)
        a = evaluate(predict(Xtr, Wt), rtr); b = evaluate(predict(Xte, Wt), rte)
        print('fitted on the tuning set: tuning', round(a[0], 1), a[1], '\n held-out test', round(b[0], 1), b[1])
        json.dump({'major': Wt[0].tolist(), 'minor': Wt[1].tolist()}, open('templates.json', 'w'))
        for mi, mn in enumerate(('major', 'minor')):
            for bi, bn in enumerate(('low ', 'high')): print(mn, bn, ' '.join(f'{v:6.3f}' for v in Wt[mi, bi]))
    else:
        d = sys.argv[2]; T = json.load(open(os.path.join(os.path.dirname(os.path.abspath(__file__)), 'templates.json')))
        Wt = np.array([T['major'], T['minor']])
        ids, R = collect(d); est = predict(shape(R), Wt)
        with open(d + '/final.tsv', 'w') as f:
            for i, k in zip(ids, est): f.write(f'{i}\t11025\t{label(k)}\n')
        print(d, len(ids))
