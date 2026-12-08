#!/bin/bash
# Test harness: drives an isolated Deckify under Xvfb (:99) with audio to a null sink.
T=$(dirname "$(readlink -f "$0")")
export DISPLAY=:99
case "$1" in
  up)
    pgrep -f "Xvfb :99" >/dev/null || (Xvfb :99 -screen 0 1700x1300x24 -nolisten tcp >/dev/null 2>&1 &)
    # Lowest priority, so nothing else ever falls back to it (a real Deckify started while it
    # existed once played into it, silently). Never move streams between sinks while testing.
    pactl list short sinks | grep -q deckify_test || pactl load-module module-null-sink sink_name=deckify_test "sink_properties='device.description=DeckifyTest priority.session=0 priority.driver=0'" >/dev/null
    sleep 1
    env -u WAYLAND_DISPLAY XDG_CONFIG_HOME=$T/config XDG_DATA_HOME=$T/data XDG_CACHE_HOME=$T/cache GDK_BACKEND=x11 \
      PIPEWIRE_NODE=deckify_test PULSE_SINK=deckify_test DECKIFY_NO_SCROBBLE=1 DECKIFY_CTL=$T/ctl DECKIFY_DEBUG_FLAGS=$FLAGS DECKIFY_DEBUG_DIR=$T \
      setsid -f dbus-run-session -- "$T/deckify" >$T/app.log 2>&1
    ;;
  down) for p in $(pgrep -x deckify); do [ "$(readlink /proc/$p/exe)" = "$T/deckify" ] && kill $p; done; sleep 1
    m=$(pactl list short modules | awk '/sink_name=deckify_test/{print $1}'); [ -n "$m" ] && pactl unload-module $m ;;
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
