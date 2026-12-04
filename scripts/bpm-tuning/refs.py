import os,sys,glob
os.environ['CUDA_VISIBLE_DEVICES']=''; os.environ['TF_CPP_MIN_LOG_LEVEL']='3'; os.environ['OMP_NUM_THREADS']='1'
from multiprocessing import Pool
def work(p):
    import warnings; warnings.filterwarnings('ignore')
    import essentia; essentia.log.infoActive=False; essentia.log.warningActive=False
    import essentia.standard as es, numpy as np, librosa
    from madmom.features.beats import RNNBeatProcessor
    from madmom.features.tempo import TempoEstimationProcessor
    g=globals()
    if 'sq' not in g:
        g['sq']=es.TempoCNN(graphFilename='deepsquare-k16-3.pb'); g['dt']=es.TempoCNN(graphFilename='deeptemp-k16-3.pb')
        g['rx']=es.RhythmExtractor2013(method='multifeature'); g['rnn']=RNNBeatProcessor(); g['tep']=TempoEstimationProcessor(fps=100)
    id=os.path.basename(p).rsplit('.',1)[0]
    try:
        a44=es.MonoLoader(filename=p,sampleRate=44100)()
        a11=es.MonoLoader(filename=p,sampleRate=11025)()
        s=g['sq'](a11)[0]; d=g['dt'](a11)[0]
        e=g['rx'](a44)[0]
        act=g['rnn'](a44.astype(np.float32)); t=g['tep'](act); m=float(t[0][0]); m2=float(t[1][0]) if len(t)>1 else 0
        l=float(np.atleast_1d(librosa.feature.tempo(y=librosa.resample(a44,orig_sr=44100,target_sr=22050),sr=22050))[0])
        return f'{id}\t{s:.2f}\t{d:.2f}\t{m:.2f}\t{m2:.2f}\t{e:.2f}\t{l:.2f}\n'
    except Exception as ex:
        return f'#ERR {id} {ex}\n'
if __name__=='__main__':
    done={l.split('\t')[0] for l in open('refs.tsv')} if os.path.exists('refs.tsv') else set()
    files=[p for p in sorted(glob.glob('audio/*')) if not p.endswith('.tmp') and os.path.basename(p).rsplit('.',1)[0] not in done]
    with open('refs.tsv','a') as out, Pool(int(os.environ.get("WORKERS","8"))) as pool:
        for line in pool.imap_unordered(work,files):
            out.write(line); out.flush()
