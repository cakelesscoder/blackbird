import numpy as np,itertools
exec(open('oct.py').read().split("print('n'")[0])
FAST=["drum","dnb","jungle","neurofunk","punk","hardcore","metalcore","thrash","speed metal","grind","breakbeat","gabber","ska","psytrance","hardstyle","death metal","black metal"]
DBL=["drum and bass","drum & bass","drum n bass","dnb","jungle","neurofunk"]
def rule(i,lo=78,hi=180,cut=168,dbl=100):
    raw=info[i][0]; g=genre.get(i,'')
    if raw<=0: return rs[i]
    b=raw
    while b<lo: b*=2
    while b>=hi: b/=2
    if b>=cut and not any(x in g for x in FAST): b/=2
    elif b<dbl and any(x in g for x in DBL): b*=2
    f=rs[i]
    while f>b*1.41: f/=2
    while f<b/1.41: f*=2
    return f
e={i:rule(i) for i in ids}; print('sim current', round(sc(e,tune),1), round(sc(e,tst),1), 'actual', round(sc(rs,tune),1), round(sc(rs,tst),1))
res=[]
for lo in range(56,82,2):
  for cut in list(range(140,182,2))+[999]:
    if cut<=lo*2: continue
    e={i:rule(i,lo,max(cut,2*lo),cut) for i in ids}
    res.append((sc(e,tune),sc(e,tst),lo,cut))
res.sort(reverse=True)
for r in res[:15]: print('tune %.1f test %.1f lo %d cut %s'%r)
