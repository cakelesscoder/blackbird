import numpy as np, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from lab import evaluate, TEMP
from lab2 import load, semis, chroma
from feat2 import LO, HI
def bands(S, edges):
    """semitone profile -> (tracks, nb, 12) chroma per register"""
    out = np.zeros((S.shape[0], len(edges) - 1, 12))
    for b in range(len(edges) - 1):
        for m in range(edges[b], edges[b + 1]):
            out[:, b, m % 12] += S[:, m - LO]
    return out
def prep(B, mode):
    """normalise each register's chroma"""
    X = B / np.maximum(B.sum(2, keepdims=True), 1e-12)
    if mode == 'z':
        X = X - X.mean(2, keepdims=True); X = X / np.maximum(np.linalg.norm(X, axis=2, keepdims=True), 1e-12)
    elif mode == 'sqrt':
        X = np.sqrt(X); X = X - X.mean(2, keepdims=True); X = X / np.maximum(np.linalg.norm(X, axis=2, keepdims=True), 1e-12)
    return X
def scores(X, Wt):
    """X (n, nb, 12), Wt (2, nb, 12) -> (n, 24) scores, class = mode*12 + tonic"""
    n = X.shape[0]; out = np.zeros((n, 24))
    for t in range(12):
        Xr = np.roll(X, -t, axis=2).reshape(n, -1)
        out[:, t] = Xr @ Wt[0].ravel(); out[:, 12 + t] = Xr @ Wt[1].ravel()
    return out
def fit(X, ref, l2=1e-3, steps=600, lr=0.5, scale=10.0):
    n, nb, _ = X.shape
    Wt = np.zeros((2, nb, 12)); y = ref[:, 1] * 12 + ref[:, 0]
    m = np.zeros_like(Wt); v = np.zeros_like(Wt)
    for it in range(1, steps + 1):
        s = scores(X, Wt) * scale; s -= s.max(1, keepdims=True); p = np.exp(s); p /= p.sum(1, keepdims=True)
        g = p.copy(); g[np.arange(n), y] -= 1; g *= scale / n
        G = np.zeros_like(Wt)
        for t in range(12):
            Xr = np.roll(X, -t, axis=2).reshape(n, -1)
            G[0] += (g[:, t] @ Xr).reshape(nb, 12); G[1] += (g[:, 12 + t] @ Xr).reshape(nb, 12)
        G += l2 * Wt
        m = 0.9 * m + 0.1 * G; v = 0.999 * v + 0.001 * G * G
        Wt -= lr * 0.05 * (m / (1 - 0.9 ** it)) / (np.sqrt(v / (1 - 0.999 ** it)) + 1e-8)
    return Wt
def predict(X, Wt):
    k = scores(X, Wt).argmax(1); return np.stack([k % 12, k // 12], 1)
def cv(X, ref, **kw):
    rng = np.random.default_rng(0); idx = rng.permutation(len(X)); est = np.zeros_like(ref)
    for f in range(5):
        te = idx[f::5]; tr = np.setdiff1d(idx, te)
        est[te] = predict(X[te], fit(X[tr], ref[tr], **kw))
    return evaluate(est, ref)[0]
if __name__ == '__main__':
    N, hop = int(sys.argv[1]), int(sys.argv[2])
    EDGES = {'1 band 40-96': [40, 97], '2 bands 40/60': [40, 60, 97], '3 bands 40/55/72': [40, 55, 72, 97], '3 bands 33/52/72': [33, 52, 72, 97], '4 bands 33/48/60/72': [33, 48, 60, 72, 97]}
    out = []
    for kind in ('l2',):
        for slope in (2.0,):
            Ftr, rtr = load('mtg', N, hop, kind); Fte, rte = load('gs', N, hop, kind)
            Str, Ste = semis(Ftr, slope), semis(Fte, slope)
            for en, ed in EDGES.items():
                for mode in ('z', 'sqrt'):
                    for l2 in (1e-3, 1e-2):
                        Xtr, Xte = prep(bands(Str, ed), mode), prep(bands(Ste, ed), mode)
                        c = cv(Xtr, rtr, l2=l2, steps=300)
                        Wt = fit(Xtr, rtr, l2=l2, steps=300); b, d = evaluate(predict(Xte, Wt), rte)
                        print(f"{en:20s} norm={mode:4s} l2={l2:g} | tune (5-fold) {c:5.1f} | test {b:5.1f} same {d['same']} fifth {d['fifth']} rel {d['relative']} par {d['parallel']} other {d['other']}", flush=True)
