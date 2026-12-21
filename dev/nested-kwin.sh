#!/bin/bash
# Runs wingsuit's end-to-end probe inside a private, nested KWin session on its
# own D-Bus, PipeWire and portals. Nothing here touches the desktop you are
# using: the compositor renders to a virtual output, and the runtime directory,
# config and portals all live under /tmp/opencode/nested.
#
# Usage: dev/nested-kwin.sh [--full]
#   Default mode exercises the KWin scripting bridge and the overlay, which need
#   no consent dialog. --full also starts PipeWire and the portals so capture and
#   input run; that part is unfinished: the portal consent dialog inside the
#   nested session still has to be accepted by hand.
set -u
RUN=/tmp/opencode/nested
FULL=0
[ "${1:-}" = "--full" ] && FULL=1
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PROBE="$ROOT/target/debug/examples/nested_probe"

# Kill anything left over from an earlier run: processes whose environment
# mentions the private runtime directory, plus nested KWin instances.
kill_stale() {
  for p in $(pgrep -u "$USER"); do
    [ "$p" = "$$" ] && continue
    if grep -qs "opencode/nested" "/proc/$p/environ" 2>/dev/null; then
      kill "$p" 2>/dev/null
    fi
  done
  pkill -f "kwin_wayland --virtual" 2>/dev/null
  sleep 1
  return 0
}
kill_stale
rm -rf "$RUN"
mkdir -p "$RUN"/{run,config,data,cache,state,portals,share/dbus-1/services,share/applications,out}
chmod 700 "$RUN/run"
cp "$ROOT/dev/nested-inner.sh" "$RUN/inner.sh"
# (no service file for the KDE backend: it is started by hand with the right display environment)
cp /usr/share/dbus-1/services/org.freedesktop.portal.Desktop.service "$RUN/share/dbus-1/services/" 2>/dev/null
cat > "$RUN/portals/kde.portal" <<'EOF'
[portal]
DBusName=org.freedesktop.impl.portal.desktop.kde
Interfaces=org.freedesktop.impl.portal.ScreenCast;org.freedesktop.impl.portal.RemoteDesktop;org.freedesktop.impl.portal.Settings;
UseIn=KDE
EOF
export XDG_RUNTIME_DIR="$RUN/run" XDG_CONFIG_HOME="$RUN/config" XDG_DATA_HOME="$RUN/data" XDG_CACHE_HOME="$RUN/cache" XDG_STATE_HOME="$RUN/state"
export XDG_DATA_DIRS="$RUN/share:/usr/share" XDG_CONFIG_DIRS="/etc/xdg" XDG_DESKTOP_PORTAL_DIR="$RUN/portals"
export XDG_CURRENT_DESKTOP=KDE XDG_SESSION_DESKTOP=KDE XDG_SESSION_TYPE=wayland
unset WAYLAND_DISPLAY DISPLAY DBUS_SESSION_BUS_ADDRESS PIPEWIRE_REMOTE XAUTHORITY
export RUN FULL PROBE
dbus-run-session -- bash "$RUN/inner.sh" "$@"
kill_stale
echo "--- logs in $RUN; screenshots in $RUN/out"
