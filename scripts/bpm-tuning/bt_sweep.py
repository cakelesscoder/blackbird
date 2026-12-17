exec(open('bt_rescore2.py').read().split("for m in")[0])
dk={**load('new.tsv'),**load('new_test.tsv')}
def score(e,ids):
    n=ok=0
    for i in ids:
        if i not in rows or i not in e: continue
        c=consensus(list(rows[i].values()))
        if c is None: continue
        n+=1; ok+=near(e[i],c)
    return ok/max(n,1)*100,n
files=glob.glob('bt_small0/*.npz')
raw={os.path.basename(f)[:-4]:est(np.load(f)['beats'],'mode') for f in files}
tune=[i for i in raw if i not in test]; tst=[i for i in raw if i in test]
for name,src in (('BeatThis small0',raw),('Blackbird raw (refold)',dk)):
    best=max(range(140,181,2),key=lambda c:score({i:rule(v,genre.get(i,''),c) for i,v in src.items()},tune)[0])
    for c in (155,best):
        e={i:rule(v,genre.get(i,''),c) for i,v in src.items()}
        print(f'{name:22} cut {c}: tuning {score(e,tune)[0]:.1f}%  test {score(e,tst)[0]:.1f}% (n={score(e,tst)[1]})')
