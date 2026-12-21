#!/bin/bash
# Inner script for dev/nested-kwin.sh: runs inside the private dbus-run-session.
set -u
cd "$RUN"
echo "--- starting private PipeWire"
pipewire > pipewire.log 2>&1 &
PW=$!
wireplumber > wireplumber.log 2>&1 &
sleep 1
echo "--- starting nested KWin (virtual output 1280x800)"
ls /tmp/.X11-unix > x11-before
QT_LOGGING_RULES="kwin_scripting.debug=true;kwin_core.debug=false" kwin_wayland --virtual --socket wayland-nested --no-lockscreen --no-global-shortcuts --no-kactivities \
  --xwayland --xwayland-xauthority "$RUN/xauthority" --width 1280 --height 800 > kwin.log 2>&1 &
KWIN=$!
for i in $(seq 1 40); do [ -S "$RUN/run/wayland-nested" ] && break; sleep 0.25; done
export WAYLAND_DISPLAY=wayland-nested XAUTHORITY="$RUN/xauthority"
# KWin's Xwayland picks a free display number; find the socket that just appeared.
NDISPLAY=""
for i in $(seq 1 60); do
  for f in /tmp/.X11-unix/X*; do
    n=$(basename "$f")
    if ! grep -qx "$n" x11-before; then NDISPLAY=":${n#X}"; break 2; fi
  done
  sleep 0.25
done
export DISPLAY="$NDISPLAY"
for i in $(seq 1 40); do xdotool getdisplaygeometry >/dev/null 2>&1 && break; sleep 0.25; done
echo "--- xwayland ready on $DISPLAY: $(xdotool getdisplaygeometry 2>&1)"
sleep 1
echo "--- bus check"
busctl --user list 2>/dev/null | grep -iE "kwin|pipewire" | awk '{print "  " $1, $2}'
echo "  scripting probe: $(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.isScriptLoaded wingsuit-probe 2>&1)"
echo "  screenshot objects: $(qdbus6 org.kde.KWin 2>/dev/null | grep -iE 'screenshot' | paste -sd ' ' -)"
echo "  scripting API: $(qdbus6 org.kde.KWin /Scripting 2>&1 | grep -E '^method' | paste -sd ' ' -)"
echo "--- portals"
if [ "$FULL" = 1 ]; then
  /usr/lib/xdg-permission-store > permission-store.log 2>&1 &
  # xcb so the consent dialogs become Xwayland windows the harness can drive with xdotool
  QT_QPA_PLATFORM=xcb /usr/lib/xdg-desktop-portal-kde > portal-kde.log 2>&1 &
  gdbus wait --session --timeout 30 org.freedesktop.impl.portal.desktop.kde && echo "  kde backend on the bus" || echo "  kde backend did not appear"
  /usr/lib/xdg-desktop-portal > portal.log 2>&1 &
  sleep 3
  busctl --user list 2>/dev/null | grep -iE "portal" | awk '{print "  " $1, $2}'
fi
echo "--- test window (xmessage under the nested Xwayland)"
xmessage -name wingsuit-probe -geometry 460x260+60+60 -buttons okay:0 "wingsuit nested probe window" > xmessage.log 2>&1 &
XMSG=$!
sleep 1.5
echo "  windows: $(xdotool search --onlyvisible --name . 2>/dev/null | while read w; do xdotool getwindowname "$w" 2>/dev/null; done | paste -sd '|' -)"
if [ "$FULL" = 1 ]; then
  # Accept the portal consent dialogs that appear inside the nested session by pressing Return in them.
  (
    for i in $(seq 1 120); do
      for w in $(xdotool search --onlyvisible --name . 2>/dev/null); do
        name=$(xdotool getwindowname "$w" 2>/dev/null)
        [ -n "$name" ] && echo "window $w: $name"
        case "$name" in
          *hare*|*creen*|*emote*|*llow*|*ontrol*)
            if ! grep -q "accepting $name" dialog-accept.log 2>/dev/null; then
              echo "accepting dialog: $name"
              xdotool windowactivate --sync "$w" 2>/dev/null
              xdotool key --window "$w" Return 2>/dev/null
            fi ;;
        esac
      done
      sleep 0.5
    done
  ) > dialog-accept.log 2>&1 &
fi
dbus-monitor --session > dbus-monitor.log 2>&1 &
echo "--- probe"
if [ "$FULL" = 1 ]; then RUST_LOG=info,wingsuit=info "$PROBE" "$@"; else RUST_LOG=info,wingsuit=info "$PROBE" --no-portal; fi
echo "probe exit: $?"
sleep 1
kill $KWIN $PW $XMSG 2>/dev/null
sleep 1
