#!/bin/bash
# Memory and CPU of a Blackbird build, run as a real window on this desktop, with its own
# profile (copied from your installed Blackbird), its own D-Bus session and a silent audio sink.
#
#   scripts/bench/bench.sh LABEL /path/to/binary [APP_ID]
#
# APP_ID: the data folder name the binary uses (blackbird for 0.3.x, blackbird-native for the new
# one). Scenarios: idle (listen mode), playing (listen mode), dj (DJ mode, playing).
# Results: one line per scenario in scripts/bench/results.tsv.
set -u
LABEL=$1; BIN=$2; ID=${3:-blackbird}
HERE=$(dirname "$(readlink -f "$0")")
OUT=$HERE/results.tsv
W=$(mktemp -d /tmp/blackbird-bench.XXXX)
SETTLE=${SETTLE:-40}; SAMPLE=${SAMPLE:-30}

pactl list short sinks | grep -q blackbird_bench || pactl load-module module-null-sink sink_name=blackbird_bench "sink_properties='device.description=BlackbirdBench priority.session=0 priority.driver=0'" >/dev/null

profile() { # $1 = dj_mode true|false
  rm -rf "$W/home"; mkdir -p "$W/home/config" "$W/home/data/$ID" "$W/home/cache"
  cp -r ~/.config/blackbird "$W/home/config/$ID"
  for f in trackinfo.json loudness.json local_library.json; do cp ~/.local/share/blackbird/$f "$W/home/data/$ID/" 2>/dev/null; done
  ln -s ~/.local/share/blackbird/models "$W/home/data/$ID/models"
  # The UI's own settings (theme, wallpaper, layout) live in the webview's storage; both builds
  # read them from there (the native one imports them on first run), so both look like yours.
  ln -s ~/.cache/wal "$W/home/cache/wal"
  mkdir -p "$W/home/data/dev.blackbird.app"; cp -r ~/.local/share/dev.blackbird.app/localstorage "$W/home/data/dev.blackbird.app/"
  python3 - "$W/home/config/$ID/settings.json" "$1" <<'PY'
import json,sys
p=sys.argv[1]; v=json.load(open(p))
for k in ["pause_others","inhibit_idle","share_on","stems_auto"]: v[k]=False
v["dj_mode"]=sys.argv[2]=="true"
json.dump(v,open(p,"w"))
PY
}

tree() { # pids of $1 and all descendants
  local p=$1; echo $p; for c in $(pgrep -P $p); do tree $c; done
}

mem() { # PSS and swap (MB) summed over the tree
  local pss=0 swp=0
  for p in $(tree $1); do
    read a b < <(awk '/^Pss:/{p=$2} /^SwapPss:/{s=$2} END{print p+0, s+0}' /proc/$p/smaps_rollup 2>/dev/null)
    pss=$((pss + ${a:-0})); swp=$((swp + ${b:-0}))
  done
  echo "$((pss/1024)) $((swp/1024))"
}

ticks() { local t=0; for p in $(tree $1); do t=$((t + $(awk '{print $14+$15+$16+$17}' /proc/$p/stat 2>/dev/null || echo 0))); done; echo $t; }

run() { # $1 scenario, $2 dj_mode, $3 play?
  profile $2
  cat > "$W/inner.sh" <<IN
#!/bin/bash
export XDG_CONFIG_HOME=$W/home/config XDG_DATA_HOME=$W/home/data XDG_CACHE_HOME=$W/home/cache
export PIPEWIRE_NODE=blackbird_bench PULSE_SINK=blackbird_bench BLACKBIRD_NO_SCROBBLE=1 BLACKBIRD_APP_ID=$ID
"$BIN" >"$W/app.log" 2>&1 &
APP=\$!
echo \$APP > "$W/pid"
sleep 8
if [ "$3" = play ]; then
  for i in 1 2 3 4 5; do playerctl -p $ID play 2>/dev/null && break; sleep 2; done
fi
sleep $((SETTLE + SAMPLE + 5))
kill \$APP 2>/dev/null; sleep 1; kill -9 \$APP 2>/dev/null
IN
  chmod +x "$W/inner.sh"
  dbus-run-session -- "$W/inner.sh" &
  local runner=$!
  sleep $((8 + SETTLE))
  local pid=$(cat "$W/pid")
  local t0=$(ticks $pid) s0=$(date +%s.%N)
  sleep $SAMPLE
  local t1=$(ticks $pid) s1=$(date +%s.%N)
  read pss swp < <(mem $pid)
  local hz=$(getconf CLK_TCK)
  local cpu=$(python3 -c "print(round(($t1-$t0)/$hz/($s1-$s0)*100,1))")
  local n=$(tree $pid | wc -l)
  printf "%s\t%s\t%s\tpss_mb=%s\tswap_mb=%s\ttotal_mb=%s\tcpu_pct=%s\tprocs=%s\t%s\n" "$(date +%F)" "$LABEL" "$1" "$pss" "$swp" "$((pss+swp))" "$cpu" "$n" "$(basename "$BIN")" | tee -a "$OUT"
  wait $runner 2>/dev/null
}

run idle false noplay
run playing false play
run dj true play
rm -rf "$W"
