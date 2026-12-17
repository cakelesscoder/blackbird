import numpy as np
rows={}
for l in open('refs.tsv'):
    if l.startswith('#'): continue
    id,sq,dt,mm,mm2,ess,lib=l.split('\t'); rows[id]=dict(sq=float(sq),dt=float(dt),mm=float(mm),ess=float(ess),lib=float(lib))
def load(f): 
    try: return {a:float(b) for a,b,*_ in (l.split('\t') for l in open(f))}
    except FileNotFoundError: return {}
new={**load('new.tsv'),**load('new_test.tsv')}; old=load('current.tsv')
test={l.split('\t')[0] for l in open('meta_test.tsv')}
near=lambda a,b: a>0 and b>0 and abs(a/b-1)<.04
def consensus(votes):
    best=None
    for v in votes:
        c=[u for u in votes if near(u,v)]
        if len(c)>=3 and (best is None or len(c)>len(best)): best=c
    return np.median(best) if best else None
def acc(name, est, ids, exclude=None):
    ok=n=0; oct=0
    for i in ids:
        if i not in est or i not in rows: continue
        votes=[v for k,v in rows[i].items() if k!=exclude]
        c=consensus(votes)
        if c is None: continue
        n+=1; ok+=near(est[i],c); oct+=any(near(est[i]*k,c) for k in (1,2,.5))
    return f'{name:28s} n={n:3d}  right tempo {ok/n:5.1%}   right ignoring octave {oct/n:5.1%}' if n else name
ids=list(rows)
print('songs with all five votes:',len(rows),' of which held-out test:',len([i for i in rows if i in test]))
print('songs where >=3 of 5 detectors agree:',sum(consensus(list(r.values())) is not None for r in rows.values()))
print()
for k in ['sq','dt','mm','ess','lib']:
    print(acc({'sq':'TempoCNN (deepsquare)','dt':'TempoCNN (deeptemp)','mm':'madmom','ess':'Essentia RhythmExtractor','lib':'librosa'}[k], {i:r[k] for i,r in rows.items()}, ids, exclude=k))
for m in ('small0','final0'):
    bt=load(f'bt_{m}.tsv')
    if bt: print(acc(f'Beat This! {m}', bt, ids))
print(acc('Blackbird 0.3.26 (old)', old, ids))
print(acc('Blackbird 0.3.27 (now)', new, ids))
print(acc('Blackbird 0.3.27, test set only', new, [i for i in ids if i in test]))
print(acc('Blackbird 0.3.27, tuning set', new, [i for i in ids if i not in test]))
for m in ('small0','final0'):
    bt=load(f'bt_{m}.tsv')
    if bt: print(acc(f'Beat This! {m}, test set only', bt, [i for i in ids if i in test]))
