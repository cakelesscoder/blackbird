import numpy as np,pickle
exec(open('half.py').read().split("rowsF=[]")[0])
rowsF=pickle.load(open('half_feats.pkl','rb'))
fd={i:(F,f) for i,F,l,f in rowsF}
allf={}
for i in ids:
    r=feats(i)
    if r: allf[i]=r
def X(i):
    F,f=allf[i]; g=genre.get(i,'')
    fast=float(any(x in g for x in FAST))
    return np.array([1,(F-150)/20,fast,np.log(f['snarealt']),np.log(f['fullalt']),np.log(f['snare']),np.log(f['hatalt']),np.log(f['kickalt'])])
def fit(I,y,lam=1.0,cols=None):
    A=np.array([X(i)[cols] for i in I]); y=np.array(y,float); w=np.zeros(A.shape[1])
    for _ in range(3000):
        p=1/(1+np.exp(-A@w)); g=A.T@(p-y)/len(y)+lam*np.r_[0,w[1:]]/len(y); w-=0.5*g
    return w
def decide(i,w,cols,thr=.5):
    # returns final bpm
    if i not in allf: return rs[i]
    F,_=allf[i]
    if F>=185 or F<LO: return rs[i]
    p=1/(1+np.exp(-X(i)[cols]@w))
    b=F/2 if p>thr else F
    f=rs[i]
    while f>b*1.41: f/=2
    while f<b/1.41: f*=2
    return f
for LO in (130,140,150):
  for cols in ([0,1,2],[0,1,2,3],[0,1,2,3,4],[0,1,2,3,4,5,6,7]):
    I=[i for i,F,l,f in rowsF if i not in test and F>=LO]; y=[l=='half' for i,F,l,f in rowsF if i not in test and F>=LO]
    w=fit(I,y,cols=cols)
    e={i:decide(i,w,cols) for i in ids}
    print(LO,cols,'tune %.1f test %.1f'%(sc(e,tune),sc(e,tst)),'| now %.1f %.1f'%(sc(rs,tune),sc(rs,tst)), np.round(w,2))
