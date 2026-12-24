import numpy as np, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from lab import REFS, DIRS, TEMP, KK, classify, evaluate, mean_profiles
from feat2 import SHIFTS, SLOPES, KINDS, LO, HI
_c = {}
def load(ds, N, hop, kind):
    k = (ds, N, hop)
    if k not in _c: _c[k] = np.load(f'{DIRS[ds]}/f2_{N}_{hop}.npz')
    z = _c[k]; ids = [str(i) for i in z['ids']]
    keep = [j for j, i in enumerate(ids) if i in REFS[ds]]
    return z[kind][keep], np.array([REFS[ds][ids[j]] for j in keep])
def semis(F, slope=1.6, tune=False):
    """(tracks, shifts, slopes, 64) -> (tracks, 64): the standard tuning, or each track's best one."""
    si = SLOPES.index(slope)
    if not tune: return F[:, SHIFTS.index(0), si]
    e = F[:, :, SLOPES.index(2.0)].sum(2)           # sharpest weighting: most energy when the tuning fits
    return F[np.arange(len(F)), e.argmax(1), si]
def chroma(S, lo=33, hi=96, tilt=0.0):
    c = np.zeros((S.shape[0], 12))
    for m in range(lo, hi + 1):
        c[:, m % 12] += S[:, m - LO] * (2.0 ** (-tilt * (m - 60) / 12.0))
    return c
def run(N, hop, verbose=True):
    rows = []
    for kind in KINDS:
        for slope in SLOPES:
            for tune in (False, True):
                for lo in (33, 40, 45, 52):
                    for hi in (84, 96):
                        Ftr, rtr = load('mtg', N, hop, kind); Fte, rte = load('gs', N, hop, kind)
                        Ctr = chroma(semis(Ftr, slope, tune), lo, hi); Cte = chroma(semis(Fte, slope, tune), lo, hi)
                        for pn, prof in (('temperley', TEMP), ('mean(MTG)', mean_profiles(Ctr, rtr))):
                            a, _ = evaluate(classify(Ctr, prof), rtr); b, d = evaluate(classify(Cte, prof), rte)
                            rows.append((a, b, d, N, kind, slope, tune, lo, hi, pn))
    rows.sort(key=lambda r: -r[0])
    return rows
if __name__ == '__main__':
    for N, hop in [(int(a), int(b)) for a, b in zip(sys.argv[1::2], sys.argv[2::2])]:
        rows = run(N, hop)
        print(f'N={N}: top by tuning-set score')
        for a, b, d, N_, kind, slope, tune, lo, hi, pn in rows[:8]: print(f"  tune {a:5.1f} | test {b:5.1f} same {d['same']} other {d['other']} | frame={kind} slope={slope} tuning={tune} range={lo}-{hi} profile={pn}")
        for a, b, d, N_, kind, slope, tune, lo, hi, pn in rows:
            if (kind, slope, tune, lo, hi, pn) == ('l2', 1.6, False, 33, 96, 'temperley'): print(f"  shipped-like: tune {a:5.1f} | test {b:5.1f} {d}")
        best_t = max(rows, key=lambda r: r[0] if r[9] == 'temperley' else -1)
        print(f"  best with the shipped profile: tune {best_t[0]:5.1f} | test {best_t[1]:5.1f} | {best_t[4:9]}")
