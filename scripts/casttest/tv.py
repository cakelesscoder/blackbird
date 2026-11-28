# Act like a Cast device on the live stream: take in data as it comes, start "playing"
# once NEED bytes have arrived, then play in real time. Reports how far behind live it runs.
import json,sys,time,urllib.request,threading,struct
d=json.load(open('state.json')); u=d['share_url']
base,tok=u.split('/?')[0], u.split('k=')[1]
path,params,secs,need=sys.argv[1],sys.argv[2],float(sys.argv[3]),int(sys.argv[4])
# keep the stream warm first, as the cast session does while the speaker is set up
warm=urllib.request.urlopen(f"{base}/live.mp3?k={tok}&b=0",timeout=15)
threading.Thread(target=lambda:[warm.read1(65536) for _ in iter(int,1)],daemon=True).start()
time.sleep(6)
r=urllib.request.urlopen(f"{base}{path}?k={tok}&{params}",timeout=15)
t0=time.time(); total=0; start=None; gaps=[]; last=t0; lags=[]; buf=bytearray()
hdr=44 if path.endswith('wav') else 0; bps=None
while time.time()-t0<secs:
    b=r.read1(65536)
    if not b: print('stream ended'); break
    now=time.time(); gaps.append(now-last); last=now; total+=len(b); buf+=b
    if bps is None and len(buf)>=44:
        bps=struct.unpack('<I',buf[28:32])[0] if hdr else 32000
    if start is None and total>=need: start=now
    if start is not None and bps:
        # audio taken in so far minus audio played so far = cushion; delay behind live = cushion + age of the newest audio (~0)
        lags.append((total-hdr)/bps-(now-start))
open('tv.out','wb').write(buf)
print(f"{path} {params}: byte rate {bps}, started playing {start-t0:.2f} s after connecting")
print(f"  delay behind live: first {lags[0]:.2f} s, min {min(lags):.2f}, max {max(lags):.2f}, last {lags[-1]:.2f}")
print(f"  {total} bytes = {(total-hdr)/bps:.2f} s of audio in {last-t0:.2f} s; longest wait between deliveries {max(gaps[1:])*1000:.0f} ms")
