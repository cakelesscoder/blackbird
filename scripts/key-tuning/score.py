"""Score key results against the annotations, MIREX style.
usage: python3 score.py results.tsv [more.tsv ...]   (id <TAB> rate <TAB> key ...)
Weighted score: same key 1, a fifth out 0.5, relative major/minor 0.3, parallel 0.2.
For mixing, 'compatible' = same, fifth or relative: next to each other on the Camelot wheel."""
import sys, os, glob
PC = {'C':0,'C#':1,'Db':1,'D':2,'D#':3,'Eb':3,'E':4,'F':5,'F#':6,'Gb':6,'G':7,'G#':8,'Ab':8,'A':9,'A#':10,'Bb':10,'B':11}
def parse(s):
    s = s.strip()
    if ' ' in s:
        n, m = s.split()[:2]; return PC[n], m.startswith('min')
    return (PC[s[:-1]], True) if s.endswith('m') else (PC[s], False)
def kind(est, ref):
    (et, em), (rt, rm) = est, ref
    if est == ref: return 'same'
    if em == rm and (et - rt) % 12 in (7, 5): return 'fifth'
    if em != rm and ((rm and (et - rt) % 12 == 3) or (not rm and (et - rt) % 12 == 9)): return 'relative'
    if em != rm and et == rt: return 'parallel'
    return 'other'
W = {'same':1.0, 'fifth':0.5, 'relative':0.3, 'parallel':0.2, 'other':0.0}
def load_refs(d='annotations/key'):
    return {os.path.basename(f)[:-4]: parse(open(f).read()) for f in glob.glob(d + '/*.key')}
def score(rows, refs):
    c = dict.fromkeys(W, 0); n = 0
    for i, k in rows.items():
        if i in refs and k != '?':
            c[kind(parse(k), refs[i])] += 1; n += 1
    return n, c
if __name__ == '__main__':
    refs = load_refs()
    for f in sys.argv[1:]:
        rows = {l.split('\t')[0]: l.split('\t')[2] for l in open(f) if l.strip()}
        n, c = score(rows, refs)
        w = sum(W[k] * v for k, v in c.items()) / n
        print(f"{f:22s} n={n}  weighted {w*100:5.1f}  same {c['same']/n*100:5.1f}%  fifth {c['fifth']/n*100:4.1f}%  relative {c['relative']/n*100:4.1f}%  parallel {c['parallel']/n*100:4.1f}%  other {c['other']/n*100:4.1f}%  | mix-compatible {(c['same']+c['fifth']+c['relative'])/n*100:5.1f}%")
