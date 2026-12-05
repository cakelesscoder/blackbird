exec(open('lr.py').read().split("for LO in")[0])
import collections
meta={}
for f in ('meta.tsv','meta_test.tsv'):
    for l in open(f):
        p=l.rstrip('\n').split('\t'); meta[p[0]]=p
cols=[0,1,2,3,4]; LO=140
# k-fold on all labelled to get robust estimate
rng=np.random.default_rng(0); lab=[(i,l=='half') for i,F,l,f in rowsF if F>=LO]
for thr in (.3,.4,.5,.6):
    accs=[]
    for seed in range(5):
        idx=np.random.default_rng(seed).permutation(len(lab)); folds=np.array_split(idx,5)
        e=dict(rs)
        for fo in folds:
            tr=[lab[j] for j in range(len(lab)) if j not in set(fo)]
            w=fit([a for a,_ in tr],[b for _,b in tr],cols=cols)
            for j in fo: e[lab[j][0]]=decide(lab[j][0],w,cols,thr)
        accs.append(sc(e,ids))
    print('thr',thr,'5x5-fold all songs %.1f%% (now %.1f%%)'%(np.mean(accs),sc(rs,ids)))
I=[i for i,_ in lab]; w=fit(I,[b for _,b in lab],cols=cols); print('w',np.round(w,2))
e={i:decide(i,w,cols,.5) for i in ids}
ch=[i for i in ids if abs(np.log(e[i]/rs[i]))>.3]
print('changed',len(ch),'right after',sum(near(e[i],cons(i)) for i in ch),'right before',sum(near(rs[i],cons(i)) for i in ch))
for i in ch: print(f'{rs[i]:6.1f} -> {e[i]:6.1f} cons {cons(i):6.1f} {genre[i][:18]:18} {meta[i][1][:18]} - {meta[i][3][:30]}')
pickle.dump(w,open('half_w.pkl','wb'))
