import numpy as np, os, glob, itertools, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from score import parse, kind, W, load_refs
R = os.path.expanduser('~/.cache/blackbird-build/')
def mtg_refs():
    out = {}
    for l in list(open(R + 'keycorpus-mtg/annotations/annotations.txt'))[1:]:
        f = l.rstrip('\n').split('\t')
        if len(f) < 3 or f[1].strip() in ('-', '') or '/' in f[1] or f[2].strip() != '2': continue
        try: out[f[0] + '.LOFI'] = parse(f[1])
        except Exception: pass
    return out
REFS = {'gs': load_refs(R + 'keycorpus/annotations/key'), 'mtg': mtg_refs()}
DIRS = {'gs': R + 'keycorpus', 'mtg': R + 'keycorpus-mtg'}
LO, HI, SUB = 33, 96, 3
_cache = {}
def feats(ds, N, hop, kind_):
    k = (ds, N, hop)
    if k not in _cache: _cache[k] = np.load(f'{DIRS[ds]}/feat_{N}_{hop}.npz')
    z = _cache[k]; ids = [str(i) for i in z['ids']]
    keep = [j for j, i in enumerate(ids) if i in REFS[ds]]
    return [ids[j] for j in keep], z[kind_][keep], np.array([REFS[ds][ids[j]] for j in keep])
def semis(F, tune=True):
    """(tracks, 192) third-semitone bins -> (tracks, 64) semitones, optionally re-centred on the track's tuning."""
    T = F.reshape(F.shape[0], -1, SUB)
    if not tune: return T.sum(2)
    e = T.sum(1)                                   # energy per sub-bin position: flat, centre, sharp
    off = e.argmax(1) - 1                           # -1, 0, +1 thirds of a semitone
    flat = F
    out = np.zeros((F.shape[0], T.shape[1]))
    for i, o in enumerate(off):
        s = np.roll(flat[i], -o)                    # bring the strongest position to the centre
        out[i] = s.reshape(-1, SUB).sum(1)
    return out
def chroma(S, lo=33, hi=96, wts=None):
    """semitone profile -> 12 pitch classes (C = 0) over MIDI lo..hi."""
    c = np.zeros((S.shape[0], 12))
    for m in range(max(lo, LO), min(hi, HI) + 1):
        c[:, m % 12] += S[:, m - LO] * (1.0 if wts is None else wts[m - LO])
    return c
TEMP = (np.array([0.748, 0.060, 0.488, 0.082, 0.670, 0.460, 0.096, 0.715, 0.104, 0.366, 0.057, 0.400]),
        np.array([0.712, 0.084, 0.474, 0.618, 0.049, 0.460, 0.105, 0.747, 0.404, 0.067, 0.133, 0.330]))
KK = (np.array([6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88]),
      np.array([6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17]))
def classify(C, prof):
    """correlation with rotated profiles; returns (tonic, minor) per track"""
    Cn = C - C.mean(1, keepdims=True); Cn /= np.maximum(np.linalg.norm(Cn, axis=1, keepdims=True), 1e-12)
    best = np.full(len(C), -9.0); out = np.zeros((len(C), 2), int)
    for mi, p in enumerate(prof):
        pn = p - p.mean(); pn /= np.linalg.norm(pn)
        for t in range(12):
            r = Cn @ np.roll(pn, t)
            b = r > best; best[b] = r[b]; out[b] = (t, mi)
    return out
def evaluate(est, ref):
    c = dict.fromkeys(W, 0)
    for (et, em), (rt, rm) in zip(est, ref): c[kind((int(et), bool(em)), (int(rt), bool(rm)))] += 1
    n = len(ref); return sum(W[k] * v for k, v in c.items()) / n * 100, {k: round(v / n * 100, 1) for k, v in c.items()}
def mean_profiles(C, ref):
    """tonic-rotated mean chroma for major and minor"""
    Cn = C / np.maximum(C.sum(1, keepdims=True), 1e-12)
    out = []
    for mi in (0, 1):
        rows = [np.roll(Cn[i], -int(t)) for i, (t, m) in enumerate(ref) if int(m) == mi]
        out.append(np.mean(rows, axis=0))
    return tuple(out)
if __name__ == '__main__':
    print(f"tuning set (MTG, confidence 2): {len(REFS['mtg'])}   test set (GiantSteps): {len(REFS['gs'])}")
    rows = []
    for N, hop in ((4096, 2048), (16384, 4096)):
        for fk in ('l2', 'lin', 'sqrt', 'log', 'peak'):
            for tune in (False, True):
                for lo in (33, 45):
                    tr = feats('mtg', N, hop, fk); te = feats('gs', N, hop, fk)
                    Ctr = chroma(semis(tr[1], tune), lo, 96); Cte = chroma(semis(te[1], tune), lo, 96)
                    for pn, prof in (('temperley', TEMP), ('krumhansl', KK), ('mean(MTG)', mean_profiles(Ctr, tr[2]))):
                        a, _ = evaluate(classify(Ctr, prof), tr[2]); b, d = evaluate(classify(Cte, prof), te[2])
                        rows.append((b, a, N, fk, tune, lo, pn, d))
    rows.sort(key=lambda r: -r[1])
    print('top by tuning-set score (test score shown for reference):')
    for b, a, N, fk, tune, lo, pn, d in rows[:14]: print(f"  tune-set {a:5.1f} | test {b:5.1f} {d} | N={N} frame={fk} tuning={tune} lo={lo} profile={pn}")
    print('reference points:')
    for b, a, N, fk, tune, lo, pn, d in rows:
        if (N, fk, tune, lo, pn) in ((4096, 'l2', False, 33, 'temperley'), (16384, 'l2', False, 33, 'temperley'), (16384, 'l2', True, 33, 'temperley')): print(f"  tune-set {a:5.1f} | test {b:5.1f} {d} | N={N} frame={fk} tuning={tune} lo={lo} profile={pn}")
