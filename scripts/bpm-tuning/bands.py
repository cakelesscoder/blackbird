"""Band-limited onset envelopes (kick <150 Hz, snare 1.5-5 kHz, hats >7 kHz) at 200 fps, saved as .npz per song."""
import os,sys,glob,numpy as np
os.environ['OMP_NUM_THREADS']='1'
from multiprocessing import Pool
def work(p):
    import librosa
    id=os.path.basename(p).rsplit('.',1)[0]; out=f'bands/{id}.npz'
    if os.path.exists(out): return
    try:
        y,sr=librosa.load(p,sr=22050,mono=True)
        S=np.abs(librosa.stft(y,n_fft=1024,hop_length=110))  # ~200 fps
        f=librosa.fft_frequencies(sr=sr,n_fft=1024)
        L=np.log1p(100*S)
        def flux(lo,hi):
            b=L[(f>=lo)&(f<hi)]; d=np.maximum(np.diff(b,axis=1,prepend=b[:,:1]),0).sum(0); return d.astype(np.float32)
        np.savez_compressed(out,kick=flux(30,150),snare=flux(1500,5000),hat=flux(7000,11000),full=flux(30,11000))
    except Exception as e: print(id,e,file=sys.stderr)
if __name__=='__main__':
    os.makedirs('bands',exist_ok=True)
    files=sorted(p for p in glob.glob('audio/*') if not p.endswith('.tmp'))
    with Pool(6) as pool: list(pool.imap_unordered(work,files,chunksize=4))
