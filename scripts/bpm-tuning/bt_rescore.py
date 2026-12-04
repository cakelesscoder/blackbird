import numpy as np,glob,os,sys
exec(open('score.py').read().split("print(")[0])  # load(), near, consensus, acc, rows
def est(b,how):
    b=np.asarray(b)
    if len(b)<8: return 0
    if how=='med1': return 60/np.median(np.diff(b))
    if how=='med4':
        d=(b[4:]-b[:-4])/4; return 60/np.median(d)
    if how=='mode':
        d=np.diff(b); d=d[(d>.25)&(d<1.5)]
        if not len(d): return 0
        h,e=np.histogram(60/d,bins=np.arange(40,240,1)); c=e[h.argmax()]+.5
        m=d[np.abs(60/d-c)<c*.04]; return 60/np.median(m)
    if how=='mode4':
        c=est(b,'mode'); ib=60/c
        d=(b[4:]-b[:-4]); d=d[np.abs(d/4-ib)<ib*.05]
        return 60/(np.median(d)/4) if len(d) else c
test=set(l.split('\t')[0] for l in open('meta_test.tsv'))
import importlib
oct_cache={}
for m in ('small0','final0'):
    files=glob.glob(f'bt_{m}/*.npz')
    for how in ('med1','med4','mode','mode4'):
        e={os.path.basename(f)[:-4]:est(np.load(f)['beats'],how) for f in files}
        ids=list(e)
        print(acc(f'BT {m} {how}',e,ids))
        print(acc(f'BT {m} {how} test',e,[i for i in ids if i in test]))
