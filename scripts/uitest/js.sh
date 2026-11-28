#!/bin/bash
# js.sh '<js using dd.*; call dd.log(...) to print>' [wait secs] -> runs in the page, prints what it logged
T=$(dirname "$(readlink -f "$0")"); n=$(grep -a -c "" $T/app.log)
printf '%s\n' "$(echo "$1" | tr '\n' ' ')" >> $T/ctl
sleep ${2:-1.5}; tail -n +$((n+1)) $T/app.log | grep -a "^\[ui\]" | sed 's/^\[ui\] //'
