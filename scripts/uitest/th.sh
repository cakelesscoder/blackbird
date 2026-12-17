#!/bin/bash
# th.sh "<label>" ["body classes"] -> main-thread and compositor-thread CPU of the web process over 5 s
T=$(dirname "$(readlink -f "$0")"); APP=$(pgrep -f "$T/blackbird" | tail -1); WP=$(ps --ppid $APP -o pid,comm | awk '/WebKitWebProc/{print $1}' | head -1)
[ $# -ge 2 ] && { $T/js.sh "document.body.className='$2'" 1 >/dev/null; sleep 2; }
CT=$(for t in /proc/$WP/task/*; do [ "$(cat $t/comm)" = "eadedCompositor" ] && basename $t; done | head -1)
m1=$(awk '{print $14+$15}' /proc/$WP/task/$WP/stat); c1=$(awk '{print $14+$15}' /proc/$WP/task/$CT/stat); sleep 5
m2=$(awk '{print $14+$15}' /proc/$WP/task/$WP/stat); c2=$(awk '{print $14+$15}' /proc/$WP/task/$CT/stat)
printf "%-30s main %3d%%  compositor %3d%%\n" "$1" $(( (m2-m1)/5 )) $(( (c2-c1)/5 ))
