import numpy as np
exec(open('sweep3.py').read().split("e={i:rule(i)")[0])
FPS=22050/110
def beats_of(i):
    b=[];d=[]
    for l in open(f'rust_v3_beats/{i}.beats'):
        p=l.split(); b.append(float(p[0])); d.append(len(p)>1)
    return np.array(b),np.array(d)
def feats(i):
    B,D=beats_of(i); raw=info[i][0]
    F=raw
    while F<130: F*=2
    while F>=260: F/=2
    k=round(np.log2(F/raw))
    if k==1: B=np.sort(np.concatenate([B,(B[:-1]+B[1:])/2]))
    elif k!=0: return None
    z=np.load(f'bands/{i}.npz')
    out={}
    for band in ('kick','snare','hat','full'):
        x=z[band]; x=x/(x.mean()+1e-9)
        idx=(B*FPS).astype(int); idx=idx[(idx>8)&(idx<len(x)-8)]
        s=np.array([x[j-6:j+7].max() for j in idx])
        n=len(s)
        if n<20: return None
        a=lambda L: np.mean(np.abs(s[L:]-s[:-L]))
        out[band]=(a(2)+1e-6)/(a(4)+1e-6)
        out[band+'1']=(a(1)+1e-6)/(a(2)+1e-6)
        # mean strength on odd vs even (best phase)
        out[band+'alt']=max(s[0::2].mean(),s[1::2].mean())/(min(s[0::2].mean(),s[1::2].mean())+1e-6)
    return F,out
rowsF=[]
for i in ids:
    r=feats(i)
    if not r: continue
    F,f=r; c=cons(i)
    lab='keep' if near(F,c) else 'half' if near(F/2,c) else None
    if lab and F<185: rowsF.append((i,F,lab,f))
import collections
print(collections.Counter(l for _,_,l,_ in rowsF))
for key in ('kick','snare','hat','full','kick1','snare1','hat1','full1','kickalt','snarealt','hatalt','fullalt'):
    kv=[f[key] for _,F,l,f in rowsF if l=='keep' and F>=150]; hv=[f[key] for _,F,l,f in rowsF if l=='half' and F>=150]
    kk=[f[key] for _,F,l,f in rowsF if l=='keep' and F<150]; hh=[f[key] for _,F,l,f in rowsF if l=='half' and F<150]
    print(f'{key:9} F>=150 keep med {np.median(kv):.2f} (n{len(kv)}) half med {np.median(hv):.2f} (n{len(hv)}) | F<150 keep {np.median(kk):.2f} (n{len(kk)}) half {np.median(hh):.2f} (n{len(hh)})')
import pickle; pickle.dump(rowsF,open('half_feats.pkl','wb'))
