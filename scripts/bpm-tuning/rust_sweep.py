# Halving cut-off for the Rust tracker tempo (column 2), picked on the tuning songs only.
exec(open('bt_sweep.py').read().split("files=glob")[0])
import sys
raw={}; fin={}
for l in open(sys.argv[1]):
    p=l.rstrip('\n').split('\t')
    if len(p)>=3 and not p[1].startswith('ERR') and float(p[1])>0: raw[p[0]]=float(p[1]); fin[p[0]]=float(p[2])
tune=[i for i in raw if i not in test]; tst=[i for i in raw if i in test]
res=[]
for c in range(150,182,2):
    e={i:rule(v,genre.get(i,''),c) for i,v in raw.items()}
    res.append((c,score(e,tune)[0],score(e,tst)[0]))
for r in res: print('cut %d: tuning %.1f%%  test %.1f%%'%r)
print('as built (168 + fine-tune): tuning %.1f%% test %.1f%% (n=%d)'%(score(fin,tune)[0],score(fin,tst)[0],score(fin,tst)[1]))
print('Blackbird 0.3.27 same songs: tuning %.1f%% test %.1f%%'%(score(dk,tune)[0],score(dk,tst)[0]))
