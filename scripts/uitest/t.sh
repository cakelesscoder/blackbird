#!/bin/bash
# Test harness: drives an isolated Blackbird under Xvfb (:99) with audio to a null sink.
T=$(dirname "$(readlink -f "$0")")
export DISPLAY=:99
case "$1" in
  up)
    pgrep -f "Xvfb :99" >/dev/null || (Xvfb :99 -screen 0 1700x1300x24 -nolisten tcp >/dev/null 2>&1 &)
    # Lowest priority, so nothing else ever falls back to it (a real Blackbird started while it
    # existed once played into it, silently). Never move streams between sinks while testing.
    pactl list short sinks | grep -q blackbird_test || pactl load-module module-null-sink sink_name=blackbird_test "sink_properties='device.description=BlackbirdTest priority.session=0 priority.driver=0'" >/dev/null
    sleep 1
    env -u WAYLAND_DISPLAY XDG_CONFIG_HOME=$T/config XDG_DATA_HOME=$T/data XDG_CACHE_HOME=$T/cache GDK_BACKEND=x11 \
      PIPEWIRE_NODE=blackbird_test PULSE_SINK=blackbird_test BLACKBIRD_NO_SCROBBLE=1 BLACKBIRD_CTL=$T/ctl BLACKBIRD_DEBUG_FLAGS=$FLAGS BLACKBIRD_DEBUG_DIR=$T \
      setsid -f dbus-run-session -- "$T/blackbird" >$T/app.log 2>&1
    ;;
  down) for p in $(pgrep -x blackbird); do [ "$(readlink /proc/$p/exe)" = "$T/blackbird" ] && kill $p; done; sleep 1
    m=$(pactl list short modules | awk '/sink_name=blackbird_test/{print $1}'); [ -n "$m" ] && pactl unload-module $m ;;
  shot) import -window root "$T/shots/$2.png" ;;
  click) xdotool mousemove "$2" "$3" click 1 ;;
  rclick) xdotool mousemove "$2" "$3" click 3 ;;
  dbl) xdotool mousemove "$2" "$3" click --repeat 2 --delay 80 1 ;;
  move) xdotool mousemove "$2" "$3" ;;
  drag) xdotool mousemove "$2" "$3" mousedown 1 mousemove --sync "$4" "$5" sleep 0.2 mouseup 1 ;;
  type) xdotool type --delay 30 "$2" ;;
  key) xdotool key "$2" ;;
  scroll) xdotool mousemove "$2" "$3" click --repeat "${5:-3}" "$4" ;;
esac
