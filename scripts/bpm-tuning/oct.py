import numpy as np,collections
exec(open('score.py').read().split("def acc")[0])
genre={}
for f in ('meta.tsv','meta_test.tsv'):
    for l in open(f):
        p=l.rstrip('\n').split('\t'); genre[p[0]]=p[2].lower()
rs={};info={}
for l in open('rust_v3.tsv'):
    p=l.split('\t'); rs[p[0]]=float(p[2]); info[p[0]]=(float(p[1]),int(p[4]),int(p[5]))
def cons(i,ex=None):
    return consensus([v for k,v in rows[i].items() if k!=ex])
ids=[i for i in rs if i in rows and cons(i)]
tst=[i for i in ids if i in test]; tune=[i for i in ids if i not in test]
def sc(e,S): return sum(near(e[i],cons(i)) for i in S)/len(S)*100
print('n',len(ids),'rust v3 tune %.1f test %.1f'%(sc(rs,tune),sc(rs,tst)))
# by band
for lo,hi in ((140,155),(155,168),(168,200)):
    S=[i for i in ids if lo<=rs[i]<hi]
    c=collections.Counter('right' if near(rs[i],cons(i)) else 'double' if near(rs[i],2*cons(i)) else 'half' if near(rs[i],cons(i)/2) else 'other' for i in S)
    print(lo,hi,len(S),dict(c))
# using deeptemp octave on rust tempo
def pick(b,ref):
    c=[b,b/2,b*2]
    return min(c,key=lambda x:abs(np.log(x/ref)))
for k in ('dt','sq','ess'):
    e={i:pick(rs[i],rows[i][k]) for i in ids}
    # score vs consensus excluding k
    S=[i for i in ids if cons(i,k)]
    f=lambda S2: sum(near(e[i],cons(i,k)) for i in S2)/len(S2)*100
    print(k,'octave from it: all %.1f  test %.1f | rust same songs %.1f'%(f(S),f([i for i in S if i in test]),sum(near(rs[i],cons(i,k)) for i in S)/len(S)*100), ' raw',k,'%.1f'%(sum(near(rows[i][k],cons(i,k)) for i in S)/len(S)*100))
print()
meta={}
for f in ('meta.tsv','meta_test.tsv'):
    for l in open(f):
        p=l.rstrip('\n').split('\t'); meta[p[0]]=p
S=[i for i in ids if 140<=rs[i]]
for i in sorted(S,key=lambda i:rs[i]):
    c=cons(i); tag='OK' if near(rs[i],c) else 'DBL' if near(rs[i],2*c) else '??'
    raw,nb,nd=info[i]
    print(f'{tag:3} {rs[i]:6.1f} cons {c:6.1f} raw {raw:6.1f} b/bar {nb/max(nd,1):4.2f} {genre[i][:22]:22} {" | ".join(meta[i][3:5])[:40] if len(meta[i])>4 else meta[i][1][:40]}  {[round(v) for v in rows[i].values()]}')
