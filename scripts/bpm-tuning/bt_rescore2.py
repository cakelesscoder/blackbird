import numpy as np,glob,os
exec(open('score.py').read().split("print(")[0])
exec(open('bt_rescore.py').read().split("test=set")[0].split("exec(")[0])
src=open('bt_rescore.py').read(); exec(src[src.index('def est'):src.index('test=set')])
genre={}
for f in ('meta.tsv','meta_test.tsv'):
    for l in open(f):
        p=l.rstrip('\n').split('\t'); genre[p[0]]=p[2].lower()
FAST=["drum","dnb","jungle","neurofunk","punk","hardcore","metalcore","thrash","speed metal","grind","breakbeat","gabber","ska","psytrance","hardstyle","death metal","black metal"]
DBL=["drum and bass","drum & bass","drum n bass","dnb","jungle","neurofunk"]
def rule(b,g,cut=155,lo=78):
    if b<=0: return b
    while b<lo: b*=2
    while b>=180: b/=2  # fold to 78..180 like Blackbird
    if b>=cut and not any(x in g for x in FAST): b/=2
    elif b<100 and any(x in g for x in DBL): b*=2
    return b
test=set(l.split('\t')[0] for l in open('meta_test.tsv'))
for m in ('small0','final0'):
    files=glob.glob(f'bt_{m}/*.npz')
    raw={os.path.basename(f)[:-4]:est(np.load(f)['beats'],'mode') for f in files}
    for cut in (150,155,160):
        e={i:rule(v,genre.get(i,''),cut) for i,v in raw.items()}
        ids=list(e)
        print(acc(f'BT {m} mode+rule{cut}',e,ids)); print(acc(f'BT {m} mode+rule{cut} test',e,[i for i in ids if i in test]))
