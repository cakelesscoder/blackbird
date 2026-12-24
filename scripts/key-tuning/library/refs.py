"""Reference key detectors on audio/*.mp3: madmom's CNN and Essentia's KeyExtractor with three profile sets.
usage: ../keycorpus/py311/bin/python refs.py  ->  refs.tsv (id, madmom, essentia temperley, edma, shaath)"""
import os, glob, sys
from multiprocessing import Pool
def one(p):
    import essentia; essentia.log.infoActive = False; essentia.log.warningActive = False
    import essentia.standard as es
    from madmom.features.key import CNNKeyRecognitionProcessor, key_prediction_to_label
    i = os.path.basename(p)[:-4]
    try:
        lab = key_prediction_to_label(CNNKeyRecognitionProcessor()(p))        # 'A minor'
        t, m = lab.split(); mk = t + ('m' if m.startswith('min') else '')
        audio = es.MonoLoader(filename=p, sampleRate=44100)()
        out = [mk]
        for prof in ('temperley', 'edma', 'shaath'):
            k, sc, _ = es.KeyExtractor(profileType=prof)(audio); out.append(k + ('m' if sc == 'minor' else ''))
        return i + '\t' + '\t'.join(out)
    except Exception as e:
        return i + '\tERR ' + str(e)[:80]
if __name__ == '__main__':
    files = sorted(glob.glob('audio/*.mp3'))
    with Pool(10) as pool:
        with open('refs.tsv', 'w') as f:
            for r in pool.imap_unordered(one, files, chunksize=2): f.write(r + '\n'); f.flush()
    print(len(files))
