#!/bin/bash
# fps.sh "<label>" ["class list to set on body"] -> frames per second + worst frame gap over 4 s, plus web CPU
T=$(dirname "$(readlink -f "$0")"); APP=$(pgrep -f "$T/blackbird" | tail -1); WP=$(ps --ppid $APP -o pid,comm | awk '/WebKitWebProc/{print $1}' | head -1)
[ $# -ge 2 ] && { $T/js.sh "document.body.className='$2'" 1 >/dev/null; sleep 1.5; }
a1=$(awk '{print $14+$15}' /proc/$WP/stat)
out=$($T/js.sh 'const t0=performance.now(); let n=0, worst=0, last=t0, over=0; await new Promise(res=>{ const f=(t)=>{ n++; const g=t-last; if(g>worst) worst=g; if(g>34) over++; last=t; if(t-t0<4000) requestAnimationFrame(f); else res(); }; requestAnimationFrame(f); }); dd.log("fps", (n/4).toFixed(1), "worst_gap_ms", worst.toFixed(0), "frames_over_34ms", over)' 6.5)
a2=$(awk '{print $14+$15}' /proc/$WP/stat)
printf "%-34s %s  web_cpu %d%%\n" "$1" "$out" $(( (a2-a1)*100/650 ))
