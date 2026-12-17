import json,os,urllib.request,urllib.parse
from concurrent.futures import ThreadPoolExecutor
s=json.load(open(os.path.expanduser('~/.config/blackbird/session.json')))
songs={x['id']:x for x in json.load(open('songs.json'))}
auth={'u':s['user'],'t':s['token'],'s':s['salt'],'v':'1.16.1','c':'blackbird-bpm'}
def get(id):
    ext=songs[id].get('suffix') or 'mp3'; p=f'audio/{id}.{ext}'
    if os.path.exists(p) or os.path.exists(f'audio/{id}.mp3'): return
    try:
        d=urllib.request.urlopen(s['url'].rstrip('/')+'/rest/download?'+urllib.parse.urlencode(dict(auth,id=id)),timeout=300).read()
        open(p+'.tmp','wb').write(d); os.rename(p+'.tmp',p)
    except Exception as e: print(id,e)
with ThreadPoolExecutor(4) as ex: list(ex.map(get,[l.split('\t')[0] for l in open('meta_all.tsv')]))
