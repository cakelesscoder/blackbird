import numpy as np,re,math
FPS=22050/110
def fold_tempo(b):
    while b<78:b*=2
    while b>=180:b/=2
    return b
def cyc(env,P,k,bins=96):
    """Fold env over a k-count cycle; return smoothed histogram (bins over k*P)."""
    n=len(env); ph=(np.arange(n)/(k*P))%1.0
    h=np.bincount((ph*bins).astype(int)%bins,weights=env,minlength=bins)
    return np.convolve(np.r_[h[-3:],h,h[:3]],[.25,.5,1,.5,.25],'same')[3:-3]
def at(h,phase_counts,k,bins=96):  # value at a phase measured in counts
    i=int(round(phase_counts/k*bins))%bins
    return h[(i-1)%bins:i+2].max() if 0<i<bins-1 else max(h[i%bins],h[(i-1)%bins],h[(i+1)%bins])
def feats(id,T):
    z=np.load(f'bands/{id}.npz'); P=60*FPS/T; out={}
    for b in ('kick','snare','hat','full'):
        e=z[b].astype(np.float64); e=e-np.convolve(e,np.ones(400)/400,'same'); e=np.maximum(e,0)
        h=cyc(e,P,4); k=int(np.argmax(h)); ph=k/96*4
        s0=at(h,ph,4); s1=max(at(h,ph+1,4),at(h,ph+3,4)); s2=at(h,ph+2,4); sh=max(at(h,ph+.5,4),at(h,ph+1.5,4),at(h,ph+2.5,4),at(h,ph+3.5,4))
        m=h.mean()+1e-9
        out[b+'_2']=s2/s0; out[b+'_1']=s1/s0; out[b+'_h']=sh/s0; out[b+'_pk']=s0/m
    return out
