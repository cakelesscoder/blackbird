"""Beat This! beats/downbeats for every song; saves beats per model as npz and prints bpm from median IBI."""
import os,sys,glob,numpy as np,time,torch
torch.set_num_threads(int(os.environ.get("BT_THREADS","4")))
from beat_this.inference import File2Beats
model=sys.argv[1]
f2b=File2Beats(checkpoint_path=model,device='cpu',dbn=False)
os.makedirs(f'bt_{model}',exist_ok=True)
out=open(f'bt_{model}.tsv','a'); done={l.split('\t')[0] for l in open(f'bt_{model}.tsv')} if os.path.exists(f'bt_{model}.tsv') else set()
for p in sorted(glob.glob('audio/*')):
    id=os.path.basename(p).rsplit('.',1)[0]
    if id in done or p.endswith('.tmp'): continue
    t=time.time()
    try:
        b,d=f2b(p)
    except Exception as e:
        print(id,e,file=sys.stderr); continue
    np.savez(f'bt_{model}/{id}.npz',beats=b,downbeats=d)
    ibi=np.diff(b); bpm=60/np.median(ibi) if len(ibi)>4 else 0
    out.write(f'{id}\t{bpm:.2f}\t{time.time()-t:.2f}\n'); out.flush()
