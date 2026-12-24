"""A sample of the library, as 192 kbps MP3 from the server: 120 electronic, 240 everything else."""
import sys, json, os, random, urllib.request, urllib.parse, collections
from concurrent.futures import ThreadPoolExecutor
s = json.load(open(os.path.expanduser('~/.config/blackbird/session.json')))
def url(method, **kw):
    return s['url'] + '/rest/' + method + '?' + urllib.parse.urlencode(dict(u=s['user'], t=s['token'], s=s['salt'], v='1.16.1', c='blackbird', f='json', **kw))
def api(method, **kw):
    with urllib.request.urlopen(url(method, **kw), timeout=60) as r: return json.load(r)['subsonic-response']
songs = []; off = 0
while True:
    r = api('search3', query='', songCount=500, songOffset=off, artistCount=0, albumCount=0).get('searchResult3', {}).get('song', [])
    if not r: break
    songs += r; off += 500
ELEC = ('electro', 'house', 'techno', 'trance', 'edm', 'dance', 'drum', 'dubstep', 'synth', 'disco', 'idm', 'ambient', 'downtempo', 'trip', 'breakbeat', 'garage', 'industrial')
def elec(g): return any(k in (g or '').lower() for k in ELEC)
ok = [x for x in songs if 90 <= (x.get('duration') or 0) <= 600 and x.get('genre')]
random.Random(7).shuffle(ok)
pick, per_artist = [], collections.Counter()
want = {True: 120, False: 240}; got = collections.Counter()
for x in ok:
    e = elec(x['genre'])
    if got[e] >= want[e] or per_artist[x.get('artist')] >= 4: continue
    pick.append(x); got[e] += 1; per_artist[x.get('artist')] += 1
with open('meta.tsv', 'w') as f:
    for x in pick: f.write('\t'.join([x['id'], 'E' if elec(x['genre']) else 'O', x.get('genre', ''), x.get('artist', ''), x.get('title', '')]) + '\n')
def get(x):
    p = f"audio/{x['id']}.mp3"
    if os.path.exists(p) and os.path.getsize(p) > 100000: return 1
    try:
        urllib.request.urlretrieve(url('stream', id=x['id'], format='mp3', maxBitRate=192), p); return 1
    except Exception as e:
        return 0
with ThreadPoolExecutor(6) as ex: n = sum(ex.map(get, pick))
print('picked', len(pick), dict(got), 'downloaded', n)
print(collections.Counter(x['genre'] for x in pick).most_common(14))
