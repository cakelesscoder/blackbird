"""Old and new detector against the reference detectors on the library sample, by genre group."""
import sys, os, glob, numpy as np, collections
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), '../keycorpus'))
from multiprocessing import Pool
from score import parse, kind, W
from lab import TEMP, classify
import replica
N = ['C','C#','D','D#','E','F','F#','G','G#','A','A#','B']
def sc(est, ref, ids):
    c = collections.Counter(kind(parse(est[i]), parse(ref[i])) for i in ids); n = max(len(ids), 1)
    return sum(W[k] * v for k, v in c.items()) / n * 100, c['same'] / n * 100, (c['same'] + c['fifth'] + c['relative']) / n * 100, c['other'] / n * 100
if __name__ == '__main__':
    if not os.path.exists('old.tsv'):
        files = sorted(glob.glob('pcm/*.npy'))
        with Pool(18) as pool: res = pool.map(replica.one, files, chunksize=4)
        est = classify(np.stack([c for _, c in res]), TEMP)
        open('old.tsv', 'w').write(''.join(f"{i}\t44100\t{N[t] + ('m' if m else '')}\n" for (i, _), (t, m) in zip(res, est)))
    rd = lambda f: {l.split('\t')[0]: l.rstrip('\n').split('\t')[2] for l in open(f)}
    old = rd('old.tsv'); news = {a: rd(a) for a in sys.argv[1:]} or {'new.tsv': rd('new.tsv')}
    refs = {l.split('\t')[0]: l.rstrip('\n').split('\t')[1:] for l in open('refs.tsv')}
    meta = {l.split('\t')[0]: l.rstrip('\n').split('\t') for l in open('meta.tsv')}
    names = ['madmom CNN', 'Essentia temperley', 'Essentia edma', 'Essentia shaath']
    fmt = lambda r: f"{r[0]:5.1f} / {r[1]:4.1f}% / {r[2]:4.1f}% / {r[3]:4.1f}%"
    for grp, label in (('E', 'electronic'), ('O', 'everything else'), (None, 'all')):
        ids = [i for i in refs if i in old and all(i in n for n in news.values()) and (grp is None or meta[i][1] == grp)]
        print(f"\n== {label} (n={len(ids)}): agreement — weighted / same key / mix-compatible / clashing")
        for k, nm in enumerate(names):
            ref = {i: refs[i][k] for i in ids}
            print(f"  vs {nm:19s} old {fmt(sc(old, ref, ids))}" + ''.join(f"   {a[:-4]} {fmt(sc(n, ref, ids))}" for a, n in news.items()))
        cons = {i: refs[i][0] for i in ids if refs[i][0] in refs[i][1:]}; cid = list(cons)
        print(f"  vs consensus (n={len(cid):3d})   old {fmt(sc(old, cons, cid))}" + ''.join(f"   {a[:-4]} {fmt(sc(n, cons, cid))}" for a, n in news.items()))
        ref0 = {i: refs[i][0] for i in ids}
        print("  for scale, Essentia vs madmom (weighted): " + ', '.join(f"{nm.split()[1]} {sc({i: refs[i][k] for i in ids}, ref0, ids)[0]:.1f}" for k, nm in enumerate(names) if k))
