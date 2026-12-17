"""List the server library (songs.json) and pick a tuning set (meta.tsv) and a held-out test set
(meta_test.tsv): id, artist, genre, title, cached BPM. Credentials come from Blackbird's own
session file. Re-running keeps existing meta files, so earlier results stay comparable.
Usage (in the corpus folder): uvenv/bin/python sample.py"""
import json, os, random, collections, urllib.request, urllib.parse

s = json.load(open(os.path.expanduser('~/.config/blackbird/session.json')))
auth = {'u': s['user'], 't': s['token'], 's': s['salt'], 'v': '1.16.1', 'c': 'blackbird-bpm', 'f': 'json'}
if not os.path.exists('songs.json'):
    songs, off = [], 0
    while True:
        q = dict(auth, query='', songCount=500, songOffset=off, artistCount=0, albumCount=0)
        r = json.load(urllib.request.urlopen(s['url'].rstrip('/') + '/rest/search3?' + urllib.parse.urlencode(q)))
        page = r['subsonic-response'].get('searchResult3', {}).get('song', [])
        songs += page; off += 500
        if len(page) < 500: break
    json.dump(songs, open('songs.json', 'w'))
songs = json.load(open('songs.json'))
ti = json.load(open(os.path.expanduser('~/.local/share/blackbird/trackinfo.json')))
ok = lambda x: x['id'] in ti and ti[x['id']].get('bpm') and (x.get('duration') or 0) > 60
row = lambda x: '\t'.join([x['id'], x.get('artist') or '', x.get('genre') or '', x['title'], str(round(ti[x['id']]['bpm'], 2))]) + '\n'

if not os.path.exists('meta.tsv'):
    # Tuning set: proportional by genre (at least 2 per genre), plus every Gorillaz track.
    random.seed(7)
    by = collections.defaultdict(list)
    for x in songs:
        if ok(x): by[x.get('genre') or '?'].append(x)
    pick = []
    for g, l in by.items():
        k = max(min(2, len(l)), round(len(l) * 300 / len(songs)))
        pick += random.sample(l, min(k, len(l)))
    ids = {x['id'] for x in pick}
    pick += [x for x in songs if 'gorillaz' in (x.get('artist') or '').lower() and ok(x) and x['id'] not in ids]
    open('meta.tsv', 'w').writelines(row(x) for x in pick)
if not os.path.exists('meta_test.tsv'):
    # Held-out test set: 400 random songs not in the tuning set. Don't tune on these.
    train = {l.split('\t')[0] for l in open('meta.tsv')}
    random.seed(2026)
    test = random.sample([x for x in songs if ok(x) and x['id'] not in train], 400)
    open('meta_test.tsv', 'w').writelines(row(x) for x in test)
with open('meta_all.tsv', 'w') as f:
    f.writelines(open('meta.tsv').readlines() + open('meta_test.tsv').readlines())
print(sum(1 for _ in open('meta.tsv')), 'tuning,', sum(1 for _ in open('meta_test.tsv')), 'test songs')
