#!/usr/bin/env python3
import json,sys,os
d=json.load(open(os.path.join(os.path.dirname(os.path.abspath(__file__)),'state.json')))
p,e,x=d['player'],d['engine'],d['extra']
print(f"idx={p['index']} active={'AB'[p['active']]} auto={p['auto']} dj={p['dj_mode']} xf={p['crossfade']} mix_secs={p['mix_secs']} next={x['next']!r}")
for i,dk in enumerate(e['decks']):
    s=p['deck_songs'][i]
    print(f" {'AB'[i]}: {(s or {}).get('title')!r:32} play={dk['playing']} pos={dk['pos']:.1f}/{dk['duration']:.1f} bpm={dk.get('bpm')} tempo={dk['tempo']:.4f} synced={dk['synced']} keylock={dk['keylock']} analyzed={dk['analyzed']} partial={dk['analysis_partial']} load={dk['load_id']}")
print(f" xfader={e['crossfader']:.2f} mix_progress={e.get('mix_progress')}")
print(f" automix={json.dumps(p['automix'])}")
print(f" extra={ {k:v for k,v in x.items() if k not in ('plan','next')} }")
if len(sys.argv)>1: print(' plan=',x['plan'])
for i,s in enumerate(d.get('stems') or []):
    if s: print(f" stems {'AB'[i]}: [{s['map']}] playhead at {s['at']*100:.0f}% ready_here={s['here']}")
    else: print(f" stems {'AB'[i]}: none")
