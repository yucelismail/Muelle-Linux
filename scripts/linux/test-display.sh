#!/usr/bin/env bash
# The screen of the one dock in KWin, which knows a main one: there, or on the
# one of the settings (`dockMonitor`), also when screens come and go. For Sway,
# which knows none, see test-headless.sh.
#
# Usage, after `cargo build -p muelle-linux` and
# `cargo build -p muelle-wayland --example client --example pointer`:
#   scripts/linux/test-display.sh
#
# Needs KWin, dbus-daemon, gdbus and kscreen-doctor besides what live.sh needs.
# Environment: that of harness.sh.
set -euo pipefail

command -v kscreen-doctor >/dev/null || {
  echo "kscreen-doctor is not installed" >&2
  exit 1
}
# shellcheck disable=SC2034 # for live.sh
KWIN_BUS=1 KWIN_OUTPUTS=2
set -- kwin
# shellcheck source=scripts/linux/live.sh
source "$(dirname "${BASH_SOURCE[0]}")/live.sh"

# Only ever for the KWin of this test.
screens() { # settings of kscreen-doctor
  isolated "${OWN_HOME[@]}" DBUS_SESSION_BUS_ADDRESS="$BUS" WAYLAND_DISPLAY="$DISPLAY_SOCKET" \
    QT_QPA_PLATFORM=wayland KSCREEN_BACKEND=kwayland KSCREEN_BACKEND_INPROCESS=1 \
    kscreen-doctor "$@" >>"$WORK/screens.log" 2>&1 || fail "kscreen-doctor $*: $(tail -n 3 "$WORK/screens.log")"
}
main_is() { # the main screen, the other one
  screens "output.$1.priority.1" "output.$2.priority.2"
}
# Both, side by side: KWin may put one that comes back on top of the other, and
# then the dock keeps space free on both.
both() { # the main screen, the other one
  screens "output.$ONE.enable" "output.$TWO.enable" "output.$ONE.position.0,0" "output.$TWO.position.1280,0" \
    "output.$1.priority.1" "output.$2.priority.2"
}
# The screens that keep space free for a dock, which is where it is.
docks() {
  print "workspace.screens.filter((s) => workspace.clientArea(KWin.MaximizeArea, s, workspace.currentDesktop).height < s.geometry.height).map((s) => s.name).join(' ')"
}
start() { # settings
  start_dock "$1"
  expect 1 shown
}
moves() { grep -c "goes to another output" "$LOG" || true; }

NAMES=$(print "workspace.screens.map((s) => s.name).join(' ')")
read -r ONE TWO <<<"$NAMES"
[[ -n $TWO ]] || fail "there are no two screens: $NAMES"
PIN='"pinned": ["red.desktop"]'

for main in "$ONE" "$TWO"; do
  other=$([[ $main == "$ONE" ]] && echo "$TWO" || echo "$ONE")
  main_is "$main" "$other"

  begin "$main is the main screen: the dock starts there, whichever is active"
  for active in "$ONE" "$TWO"; do
    script "workspace.activeScreen = workspace.screens.find((s) => s.name == '$active');"
    start "{$PIN}"
    expect "$main" docks
    [[ $(moves) == 0 ]] || fail "it was on another one first"
    stop_dock
  done

  begin "$other in the settings: the dock is there"
  start "{$PIN, \"dockMonitor\": \"$other\"}"
  expect "$other" docks
  [[ $(moves) == 0 ]] || fail "it was on another one first"
  stop_dock
done

begin "one in the settings that is not there: the main one"
start "{$PIN, \"dockMonitor\": \"DP-77\"}"
expect "$TWO" docks

begin "another screen becomes the main one: the dock goes there, once"
main_is "$ONE" "$TWO"
expect "$ONE" docks
main_is "$TWO" "$ONE"
expect "$TWO" docks
[[ $(moves) == 2 ]] || fail "it went $(moves) times"

begin "the main screen goes and comes back: so does the dock"
for _ in 1 2 3; do
  screens "output.$TWO.disable"
  expect "$ONE" docks
  both "$TWO" "$ONE"
  expect "$TWO" docks
done

begin "the other screen goes and comes back: the dock stays"
before=$(moves)
screens "output.$ONE.disable"
sleep 1
expect "$TWO" docks
both "$TWO" "$ONE"
sleep 1
expect "$TWO" docks
[[ $(moves) == "$before" ]] || fail "it went to another screen"
stop_dock

begin "the screen of the settings goes and comes back: so does the dock"
start "{$PIN, \"dockMonitor\": \"$ONE\"}"
expect "$ONE" docks
screens "output.$ONE.disable"
expect "$TWO" docks
both "$TWO" "$ONE"
expect "$ONE" docks
main_is "$ONE" "$TWO"
main_is "$TWO" "$ONE"
sleep 0.5
expect "$ONE" docks
stop_dock

begin "its menu is open when it goes: the menu closes, and opens on the other screen"
both "$TWO" "$ONE"
start_pointer "$WORK" 2560 720
start "{$PIN}"
expect "$TWO" docks
menu_on() { # where the screen begins
  pointer move $(($1 + 640)) 300
  pointer move $(($1 + 640)) $((720 - 41))
  pointer right-press
  pointer right-release
}
menus() { grep -c "menu shown" "$LOG" || true; }
menu_on 1280
expect 1 menus
main_is "$ONE" "$TWO"
expect "$ONE" docks
expect 1 grep -c "menu closed" "$LOG"
menu_on 0
expect 2 menus
main_is "$TWO" "$ONE"
expect "$TWO" docks
alive || fail "the dock is gone"
stop_dock

begin "a dock on every screen: none goes anywhere"
start_dock "{$PIN, \"dockAllDisplays\": true, \"dockMonitor\": \"$ONE\"}"
expect 2 shown
main_is "$ONE" "$TWO"
sleep 0.5
expect "$NAMES" docks
[[ $(moves) == 0 ]] || fail "one went"
stop_dock

echo "ok: $CASES cases"
