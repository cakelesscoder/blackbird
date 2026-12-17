exec(open('bt_sweep.py').read().split("files=glob")[0])
import sys
f=sys.argv[1]
rs={}; raw={}
for l in open(f):
    p=l.rstrip('\n').split('\t')
    if len(p)>=3 and not p[1].startswith('ERR'): rs[p[0]]=float(p[2]); raw[p[0]]=float(p[1])
ids=list(rs); tune=[i for i in ids if i not in test]; tst=[i for i in ids if i in test]
print('songs',len(ids))
print('Rust beat tracker   tuning %.1f%% test %.1f%% (n=%d)'%(score(rs,tune)[0],score(rs,tst)[0],score(rs,tst)[1]))
print('Blackbird 0.3.27 same tuning %.1f%% test %.1f%%'%(score(dk,tune)[0],score(dk,tst)[0]))
errs=[]
for i in rs:
    if i not in rows: continue
    c=consensus(list(rows[i].values()))
    if c and near(rs[i],c): errs.append(abs(rs[i]/c-1)*100)
print('median |err| among right %.3f%%'%np.median(errs))
py={i:rule(v,genre.get(i,''),168) for i,v in ((os.path.basename(f)[:-4],est(np.load(f)['beats'],'mode')) for f in glob.glob('bt_small0/*.npz'))}
print('Python prototype same songs tuning %.1f%% test %.1f%%'%(score(py,tune)[0],score(py,tst)[0]))
d=[i for i in rs if i in py and rs[i]>0 and py[i]>0 and abs(np.log(rs[i]/py[i]))>0.04]
print('songs where Rust and Python differ in tempo:',len(d), [(round(raw[i],1),round(rs[i],1),round(py[i],1)) for i in d[:12]])
