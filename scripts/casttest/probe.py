#!/usr/bin/env python3
"""Measure how far behind live a Cast device plays a real-time stream, per format.
Serves silence at exactly real time (like Blackbird's /live stream) and asks the device
where it's up to. Usage: probe.py DEVICE_IP MY_IP test[,test...]"""
import json, socket, ssl, struct, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

PORT = 7312
RATE = 48000
MP3 = open(__file__.rsplit('/', 1)[0] + '/sil.mp3', 'rb').read()  # make it: see docs/casting.md
MP3_BPS = 32000
WAV_BPS = RATE * 4
sent = {}      # cid -> [audio bytes sent, bytes per second, t0, total bytes]

def wav_header():
    return (b'RIFF' + struct.pack('<I', 0xFFFFFFFF) + b'WAVEfmt ' + struct.pack('<IHHIIHH', 16, 1, 2, RATE, RATE * 4, 4, 16)
            + b'data' + struct.pack('<I', 0xFFFFFFFF - 36))

def id3_pad(n):
    size = n - 10
    ss = bytes([(size >> 21) & 0x7f, (size >> 14) & 0x7f, (size >> 7) & 0x7f, size & 0x7f])
    return b'ID3\x04\x00\x00' + ss + bytes(size)

class H(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    def log_message(self, *a): pass
    def do_GET(self):
        u = urlparse(self.path); q = {k: v[0] for k, v in parse_qs(u.query).items()}
        wav = u.path.endswith('.wav')
        bps = WAV_BPS if wav else MP3_BPS
        b = float(q.get('b', 1.5)); pad = int(q.get('pad', 0)); cid = q.get('cid', '?')
        lump = float(q.get('lump', 0.26))
        self.send_response(200)
        self.send_header('Content-Type', 'audio/wav' if wav else 'audio/mpeg')
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Transfer-Encoding', 'chunked')
        self.end_headers()
        st = sent[cid] = [0, bps, time.monotonic(), 0]
        print(f'    [http] {cid} connected: {self.path} range={self.headers.get("Range")} ua={self.headers.get("User-Agent", "")[:60]}', flush=True)
        pos = 0
        def audio(n):
            nonlocal pos
            if wav:
                n -= n % 4
                return bytes(n)
            n -= n % 768
            out = bytearray()
            while len(out) < n:
                k = min(n - len(out), len(MP3) - pos)
                out += MP3[pos:pos + k]; pos = (pos + k) % len(MP3)
            return bytes(out)
        def put(data, is_audio=True):
            self.wfile.write(b'%x\r\n' % len(data) + data + b'\r\n'); self.wfile.flush()
            st[3] += len(data)
            if is_audio: st[0] += len(data)
        try:
            if wav: put(wav_header(), False)
            if pad: put(id3_pad(pad), False)
            t0 = time.monotonic()
            put(audio(int(b * bps)))
            due = 0.0
            while True:
                time.sleep(lump)
                now = time.monotonic() - t0
                n = int((now - due) * bps)
                d = audio(n)
                due += len(d) / bps
                put(d)
        except (BrokenPipeError, ConnectionResetError, OSError):
            print(f'    [http] {cid} closed after {st[3]} bytes', flush=True)

# ---- Cast v2 ----
def varint(v):
    out = bytearray()
    while v >= 0x80:
        out.append((v & 0x7f) | 0x80); v >>= 7
    out.append(v); return bytes(out)
def pstr(f, s):
    s = s.encode(); return varint((f << 3) | 2) + varint(len(s)) + s
def pvar(f, v): return varint(f << 3) + varint(v)

class Chan:
    def __init__(self, ip):
        ctx = ssl.create_default_context(); ctx.check_hostname = False; ctx.verify_mode = ssl.CERT_NONE
        self.s = ctx.wrap_socket(socket.create_connection((ip, 8009), 5)); self.s.settimeout(0.25)
        self.buf = b''; self.rid = 0
    def send(self, ns, dest, payload):
        m = pvar(1, 0) + pstr(2, 'sender-probe') + pstr(3, dest) + pstr(4, ns) + pvar(5, 0) + pstr(6, json.dumps(payload))
        self.s.sendall(struct.pack('>I', len(m)) + m)
    def nid(self):
        self.rid += 1; return self.rid
    def recv(self):
        while True:
            if len(self.buf) >= 4:
                n = struct.unpack('>I', self.buf[:4])[0]
                if len(self.buf) >= 4 + n:
                    msg, self.buf = self.buf[4:4 + n], self.buf[4 + n:]
                    return self.parse(msg)
            try:
                d = self.s.recv(4096)
            except (socket.timeout, ssl.SSLWantReadError, TimeoutError):
                return None
            if not d: raise SystemExit('device closed the connection')
            self.buf += d
    @staticmethod
    def parse(b):
        i = 0; out = {}
        def rv():
            nonlocal i
            v = 0; sh = 0
            while True:
                x = b[i]; i += 1; v |= (x & 0x7f) << sh; sh += 7
                if not x & 0x80: return v
        while i < len(b):
            key = rv()
            if key & 7 == 0: rv()
            elif key & 7 == 2:
                n = rv(); out[key >> 3] = b[i:i + n]; i += n
            else: break
        try: payload = json.loads(out.get(6, b'null'))
        except Exception: payload = None
        return out.get(4, b'').decode(), out.get(2, b'').decode(), payload

NS_CONN = 'urn:x-cast:com.google.cast.tp.connection'; NS_HB = 'urn:x-cast:com.google.cast.tp.heartbeat'
NS_RCV = 'urn:x-cast:com.google.cast.receiver'; NS_MEDIA = 'urn:x-cast:com.google.cast.media'

TESTS = {
    'mp3':        ('live.mp3', 'b=1.5', 'BUFFERED'),
    'mp3live':    ('live.mp3', 'b=1.5', 'LIVE'),
    'mp3pad':     ('live.mp3', 'b=1.5&pad=400000', 'BUFFERED'),
    'mp3burst':   ('live.mp3', 'b=11', 'BUFFERED'),
    'wav':        ('live.wav', 'b=1.5', 'BUFFERED'),
    'wav05':      ('live.wav', 'b=0.5', 'BUFFERED'),
    'wav1':       ('live.wav', 'b=1.0', 'BUFFERED'),
    'wav3':       ('live.wav', 'b=3.0', 'BUFFERED'),
    'wavlive':    ('live.wav', 'b=1.5', 'LIVE'),
}

def main():
    dev, me, tests = sys.argv[1], sys.argv[2], sys.argv[3].split(',')
    secs = float(sys.argv[4]) if len(sys.argv) > 4 else 22
    srv = ThreadingHTTPServer(('0.0.0.0', PORT), H); srv.daemon_threads = True
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    ch = Chan(dev)
    ch.send(NS_CONN, 'receiver-0', {'type': 'CONNECT'})
    ch.send(NS_RCV, 'receiver-0', {'type': 'LAUNCH', 'appId': 'CC1AD845', 'requestId': ch.nid()})
    transport = session = None; end = time.monotonic() + 20
    while not transport and time.monotonic() < end:
        m = ch.recv()
        if m and m[0] == NS_RCV and m[2] and m[2].get('type') == 'RECEIVER_STATUS':
            for a in (m[2].get('status', {}).get('applications') or []):
                if a.get('appId') == 'CC1AD845' and a.get('transportId'):
                    transport, session = a['transportId'], a['sessionId']
    if not transport: raise SystemExit('receiver did not launch')
    ch.send(NS_CONN, transport, {'type': 'CONNECT'})
    results = []
    try:
        for name in tests:
            path, qs, stype = TESTS[name]
            cid = f'{name}{int(time.time()) % 10000}'
            url = f'http://{me}:{PORT}/{path}?{qs}&cid={cid}'
            ctype = 'audio/wav' if path.endswith('.wav') else 'audio/mpeg'
            print(f'== {name}: {url} ({stype})', flush=True)
            t_load = time.monotonic()
            ch.send(NS_MEDIA, transport, {'type': 'LOAD', 'requestId': ch.nid(), 'sessionId': session, 'autoplay': True,
                'media': {'contentId': url, 'contentType': ctype, 'streamType': stype,
                          'metadata': {'metadataType': 3, 'title': f'Blackbird delay test: {name}', 'artist': 'silent'}}})
            msid = None; t_play = None; lags = []; states = []; last_poll = last_ping = time.monotonic()
            while time.monotonic() - t_load < secs:
                now = time.monotonic()
                if now - last_poll > 1.0:
                    last_poll = now
                    req = {'type': 'GET_STATUS', 'requestId': ch.nid()}
                    if msid is not None: req['mediaSessionId'] = msid
                    ch.send(NS_MEDIA, transport, req)
                if now - last_ping > 5:
                    last_ping = now; ch.send(NS_HB, 'receiver-0', {'type': 'PING'})
                m = ch.recv()
                if not m: continue
                ns, src, p = m
                if ns == NS_HB and p and p.get('type') == 'PING': ch.send(NS_HB, src, {'type': 'PONG'})
                if ns == NS_MEDIA and p and p.get('type') in ('LOAD_FAILED', 'LOAD_CANCELLED'):
                    print('   ', p, flush=True)
                if ns == NS_MEDIA and p and p.get('type') == 'MEDIA_STATUS' and p.get('status'):
                    s = p['status'][0]; msid = s.get('mediaSessionId', msid)
                    st = s.get('playerState'); t = s.get('currentTime') or 0
                    el = time.monotonic() - t_load
                    if not states or states[-1][1] != st:
                        states.append((round(el, 2), st)); 
                        if st == 'IDLE': print('    idle:', s.get('idleReason'), flush=True)
                    if st == 'PLAYING' and t_play is None: t_play = el - t   # when playback began
                    if st == 'PLAYING' and cid in sent and t > 0.3:
                        a = sent[cid]; lag = a[0] / a[1] - t
                        lags.append(round(lag, 2))
            r = (name, t_play, lags, states)
            results.append(r)
            print(f'   started playing {t_play and round(t_play, 2)} s after LOAD; lag samples {lags}', flush=True)
            print(f'   states {states}', flush=True)
    finally:
        try: ch.send(NS_RCV, 'receiver-0', {'type': 'STOP', 'sessionId': session, 'requestId': ch.nid()})
        except Exception: pass
        time.sleep(0.5)
    print('\nSUMMARY')
    for name, t_play, lags, states in results:
        tail = lags[-5:] if lags else []
        print(f'{name:10s} start {t_play and round(t_play, 1)!s:>5} s   lag min {min(lags) if lags else None}  last {tail}')

if __name__ == "__main__":
    main()
