#!/usr/bin/env bash
# Where KWin believes the icons of the windows to be, into which it minimizes
# them: a KWin of its own without a screen, with two outputs side by side.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   scripts/linux/test-minimize.sh [SCALE]
#
# Needs KWin, dbus-daemon and gdbus. There is nothing to test in Sway, which
# cannot minimize.
#
# Environment: IDLE (seconds in which nothing may happen, 3) and that of
# harness.sh.
set -euo pipefail

command -v gdbus >/dev/null || {
  echo "gdbus is not installed" >&2
  exit 1
}
# shellcheck disable=SC2034 # for live.sh
KWIN_BUS=1 KWIN_OUTPUTS=2 KWIN_SCALE=${1:-1}
set -- kwin
# shellcheck source=scripts/linux/live.sh
source "$(dirname "${BASH_SOURCE[0]}")/live.sh"

read -r W H < <(python3 -c "print(int(1280 / $KWIN_SCALE), int(720 / $KWIN_SCALE))")
start_pointer "$WORK" $((2 * W)) "$H"

window() { echo "workspace.windowList().find((w) => w.caption == '$1')"; }
# The icon of a window on the screen, or `none`.
icon() { # window
  print "((r) => r.width ? [r.x, r.y, r.width, r.height].map(Math.round).join(' ') : 'none')($(window "$1").iconGeometry)"
}
# Half a pixel may be rounded either way.
is_at() { # window, x, y of the corner
  local x y width height
  read -r x y width height < <(icon "$1") || true
  [[ -n $height && $width == 48 && $height == 48 ]] || return
  ((x - $2 <= 1 && $2 - x <= 1 && y - $3 <= 1 && $3 - y <= 1))
}
expect_at() { # window, x, y
  eventually is_at "$@" || fail "the icon of $1 is not at $2 $3 but at $(icon "$1")"
}
place() { # window, x, y
  local window
  window=$(window "$1")
  script "$window.frameGeometry = { x: $2, y: $3, width: 64, height: 64 };"
  expect "$2 $3" print "$window.pos.x + ' ' + $window.pos.y"
}
opens() { # words of `open` or `dialog`
  tell "$*"
  expect true print "String(!!$(window "${3:-$2}"))"
}
requests() { grep -cE -- '-> org_kde_plasma_window[@#][0-9]+\.(un)?set_minimized_geometry\(' "$WORK/dock.log" || true; }
# For `requests` and `drawings`.
# shellcheck disable=SC2034 # for harness.sh
DOCK_ENV=(WAYLAND_DEBUG=1)
start() { # settings, number of docks
  rm -f "$WORK/dock.log"
  start_dock "$1"
  expect "${2:-1}" shown
}
ends() {
  alive || fail "the dock is gone"
  stop_dock
}
PINS='"pinned": ["red.desktop", "yellow.desktop"]'
# Of the first output, with these two icons: their corners.
RED=$((W / 2 - 54)) YELLOW=$((W / 2 + 6)) ROW=$((H - 65))

expect "$W" print "workspace.screens[1].geometry.x"
opens open red
opens open red r2
opens open yellow
place red 10 10
place r2 100 10
place yellow 200 10
expect none icon red

begin "each window has the icon of its app"
start "{$PINS, \"dockAllDisplays\": true}" 2
grep -q "at $KWIN_SCALE," "$LOG" || fail "the scale is not $KWIN_SCALE"
expect_at red $RED $ROW
expect_at r2 $RED $ROW
expect_at yellow $YELLOW $ROW

begin "the dock on the output of the window, though the other is nearer"
place red $((W - 70)) 10
expect_at red $RED $ROW
place red $((W + 10)) 10
expect_at red $((W + RED)) $ROW
place red $((2 * W - 70)) 10
expect_at red $((W + RED)) $ROW
place red 10 10
expect_at red $RED $ROW

begin "a magnified icon is told as it is seen, from either surface"
# Larger, its lower side where it was, and still around the one at rest.
is_large() { # window, x of the corner at rest
  local x y width height
  read -r x y width height < <(icon "$1") || true
  [[ -n $height ]] && ((width > 70 && height > 70)) || return
  ((y + height - ROW - 48 <= 1 && ROW + 48 - y - height <= 1)) || return
  ((x < $2 && x + width > $2 + 48))
}
# In the corner, where the anchor is nearer at every scale.
place yellow 0 0
rests
before=$(requests)
pointer move $((YELLOW + 24)) $((ROW + 24))
eventually is_large yellow "$YELLOW" || fail "the icon of yellow is at $(icon yellow)"
# Once it has all its size.
rests
large=$(icon yellow)
# With each frame, not only once: three windows and two surfaces make six.
((before >= 3 && $(requests) - before > 8)) || fail "$(($(requests) - before)) requests, after $before"
# From next to the dock, whose own surface is nearer than the anchor.
place yellow $((W / 2 - 60)) $((H - 140))
sleep 0.4
same_place() { # two of what `icon` prints; half a pixel may be rounded either way
  local a b i
  read -ra a <<<"$1"
  read -ra b <<<"$2"
  ((${#a[@]} == 4 && ${#b[@]} == 4)) || return
  for i in 0 1 2 3; do
    ((a[i] - b[i] <= 1 && b[i] - a[i] <= 1)) || return
  done
}
same_place "$(icon yellow)" "$large" || fail "from the dock $(icon yellow), from the anchor $large"
place yellow 200 10
pointer move $((RED + 24)) $((ROW + 24))
eventually is_large red "$RED" || fail "the icon of red is at $(icon red)"

begin "and at rest where it was"
pointer move $((W / 2)) 100
expect_at red $RED $ROW
expect_at yellow $YELLOW $ROW

begin "nothing is told twice"
rests
before=$(requests)
other="workspace.windowList().filter((w) => w.caption == 'other').length"
tell "title red other"
expect 1 print "$other"
tell "title red red"
expect 0 print "$other"
script "workspace.activeWindow = $(window red);"
script "workspace.activeWindow = $(window yellow);"
place r2 120 40
sleep 0.4
[[ $(requests) == "$before" ]] || fail "$(($(requests) - before)) requests for nothing"
expect_at red $RED $ROW

begin "minimized windows keep it, and come back"
script "$(window red).minimized = true;"
expect true print "String($(window red).minimized)"
# Until the dock has heard of it.
sleep 0.4
is_at red $RED $ROW || fail "minimized, it is at $(icon red)"
script "$(window red).minimized = false;"
expect false print "String($(window red).minimized)"
sleep 0.4
is_at red $RED $ROW || fail "back again, it is at $(icon red)"
[[ $(requests) == "$before" ]] || fail "$(($(requests) - before)) requests for nothing"

begin "the icons move with a new app"
before=$(requests)
opens open blue
# Half of an icon, of the line with its margins, and of two gaps: 43.5.
expect_at red $((RED - 44)) $ROW
expect_at blue $((YELLOW + 43)) $ROW

begin "a dialog has the icon of its app"
opens dialog red d1 red
expect_at d1 $((RED - 44)) $ROW
tell "close d1"

begin "a window on another desktop is in no dock"
script "workspace.createDesktop(1, 'two');"
expect 2 print "workspace.desktops.length"
script "$(window yellow).desktops = [workspace.desktops[1]];"
expect none icon yellow
script "$(window yellow).desktops = [workspace.desktops[0]];"
expect_at yellow $((YELLOW - 44)) $ROW

begin "the user goes to another desktop"
script "workspace.currentDesktop = workspace.desktops[1];"
expect none icon red
expect none icon yellow
script "workspace.currentDesktop = workspace.desktops[0];"
expect_at red $((RED - 44)) $ROW
expect_at yellow $((YELLOW - 44)) $ROW

begin "a window that is to be in no list has no icon"
script "$(window yellow).skipTaskbar = true;"
expect none icon yellow
script "$(window yellow).skipTaskbar = false;"
expect_at yellow $((YELLOW - 44)) $ROW

begin "a window goes from one app to another, and the dock stays as it is"
opens open red r3
place r3 100 100
expect_at r3 $((RED - 44)) $ROW
# From now on the client calls it by its app, KWin by its title.
tell "rename r3 yellow"
expect_at r3 $((YELLOW - 44)) $ROW
expect_at red $((RED - 44)) $ROW
script "$(window r3).closeWindow();"
expect false print "String(!!$(window r3))"

begin "at rest"
rests
before=$(requests)
expect_idle
[[ $before == "$(requests)" ]] || fail "it tells more"

begin "an app that closes stays as the last used one, and moves no icon"
drawn=$(drawings)
grows() { (($(drawings) > drawn)); }
tell "close blue"
expect false print "String(!!$(window blue))"
# Its dot goes: the dock has heard of it.
eventually grows || fail "the dock was not drawn without the dot"
sleep 0.4
is_at red $((RED - 44)) $ROW || fail "it is at $(icon red)"
[[ $(requests) == "$before" ]] || fail "$(($(requests) - before)) requests for nothing"
ends

begin "without the dock there is no icon"
expect none icon red

begin "the windows of a group have its icon"
start "{\"pinned\": [\"yellow.desktop\", \"muelle:group:1\"], \"showRecents\": false, \"dockAllDisplays\": true,
  \"groups\": [{\"id\": \"muelle:group:1\", \"apps\": [\"red.desktop\", \"blue.desktop\"]}]}" 2
expect_at red $YELLOW $ROW
expect_at r2 $YELLOW $ROW
expect_at yellow $RED $ROW
ends
expect none icon red

begin "docks on a side"
start "{$PINS, \"showRecents\": false, \"dockAllDisplays\": true, \"dockPosition\": \"left\"}" 2
# The dot is on the side of the edge.
SIDE=17 UPPER=$((H / 2 - 54))
expect_at yellow $SIDE $((UPPER + 60))
# In the right half, where the other dock is nearer.
place red $((W / 2 + 100)) $((H / 2))
expect_at red $SIDE $UPPER
place red $((W + 100)) $((H / 2))
expect_at red $((W + SIDE)) $UPPER
# Otherwise Magic Lamp takes each dock for one at the bottom.
expect 2 print "workspace.windowList().filter((w) => w.dock).length"
ends
start "{$PINS, \"showRecents\": false, \"dockAllDisplays\": true, \"dockPosition\": \"right\"}" 2
expect_at red $((2 * W - SIDE - 48)) $UPPER
expect_at yellow $((W - SIDE - 48)) $((UPPER + 60))
# There it grows to the left.
pointer move $((W - SIDE - 24)) $((UPPER + 84))
is_wide() {
  local x y width height
  read -r x y width height < <(icon yellow) || true
  [[ -n $height ]] && ((width > 70 && height > 70)) || return
  ((x + width - W + SIDE <= 1 && W - SIDE - x - width <= 1)) || return
  ((y < UPPER + 60 && y + height > UPPER + 108))
}
eventually is_wide || fail "the icon of yellow is at $(icon yellow)"
pointer move $((W / 2)) 100
expect_at yellow $((W - SIDE - 48)) $((UPPER + 60))
ends

begin "each dock has only the windows on its output"
start "{$PINS, \"showRecents\": false, \"dockAllDisplays\": true, \"dockApps\": \"display\"}" 2
opens open blue
place blue $((W + 10)) 10
expect_at blue $((W + YELLOW + 43)) $ROW
expect_at red $((W + RED - 44)) $ROW
expect_at yellow $YELLOW $ROW
place blue 10 10
expect_at blue $((YELLOW + 43)) $ROW
expect_at red $((W + RED)) $ROW
expect_at yellow $((YELLOW - 44)) $ROW
tell "close blue"
# Nothing of it is left, so the icons move back.
expect_at yellow $YELLOW $ROW
ends

begin "a single dock tells for all outputs"
start "{$PINS, \"showRecents\": false}"
at_one_dock() { is_at red $RED $ROW || is_at red $((W + RED)) $ROW; }
eventually at_one_dock || fail "it is at $(icon red)"
one=$(icon red)
place red $((W + 10)) 10
sleep 0.4
[[ $(icon red) == "$one" ]] || fail "it went to $(icon red)"
place red 10 10
sleep 0.4
[[ $(icon red) == "$one" ]] || fail "it went to $(icon red)"
ends

begin "a hidden one comes out for a window on either output"
start "{$PINS, \"showRecents\": false, \"autoHide\": true}"
sleep 1
for x in 10 $((W + 10)); do
  place red "$x" 10
  sleep 0.5
  before=$(drawings)
  script "$(window red).minimized = true;"
  comes_out() { (($(drawings) >= before + 5)); }
  eventually comes_out || fail "it stays away, with the window at $x"
  # Until it has gone again.
  sleep 2.5
  script "$(window red).minimized = false;"
  sleep 0.5
done
ends
# Another dock stands for the panel of Plasma: longer, so that its corner is more
# to the left. Its icons are larger too.
panel() {
  mkdir -p "$WORK/panel/muelle"
  # A dock adds to it.
  rm -f "$WORK/panel/muelle/muelle.log"
  printf '%s\n' '{"pinned": ["0.desktop", "1.desktop", "2.desktop", "3.desktop", "4.desktop", "5.desktop"],
    "iconSize": 96, "dockAllDisplays": true}' >"$WORK/panel/muelle/config.json"
  isolated_bg "${OWN_HOME[@]}" "${PLAIN[@]}" XDG_CONFIG_HOME="$WORK/panel" XDG_STATE_HOME="$WORK/panel" \
    WAYLAND_DISPLAY="$DISPLAY_SOCKET" "$BIN" 2>/dev/null
  PANEL=$ISO_LAST
  is_there() { [[ $(grep -c "dock shown" "$WORK/panel/muelle/muelle.log") == 2 ]]; }
  eventually is_there || fail "there is no panel"
}
no_panel() {
  kill "$PANEL"
  wait "$PANEL" || fail "the panel failed"
}
# A window next to the dock has the dock's own place; one far from it the same.
same_from() { # near x and y, then far ones
  local place x y
  place red "$1" "$2"
  is_small() { [[ $(icon red) == *" 48 48" ]]; }
  eventually is_small || fail "the icon is not in the dock but at $(icon red)"
  # The places of a dock that has just moved come a moment later.
  sleep 0.4
  read -r x y _ < <(icon red)
  for place in "${@:3}"; do
    # shellcheck disable=SC2086 # two words
    place red $place
    expect_at red "$x" "$y"
  done
}
ALL="{$PINS, \"showRecents\": false, \"dockAllDisplays\": true"

begin "a panel in the corner is no nearer than the dock"
panel
start "$ALL}" 2
same_from "$RED" $((H / 2)) "0 0" "10 $((H / 2))" "$((W - 80)) 10" "300 10"
same_from $((W + RED)) $((H / 2)) "$W 0" "$((W + 10)) $((H / 2))"

begin "nor after the dock has become longer, and shorter again"
at=$(icon red)
opens open blue
goes() { [[ $(icon red) != "$at" ]]; }
eventually goes || fail "the icon did not move"
same_from "$RED" $((H / 2)) "0 0" "10 $((H / 2))"
at=$(icon red)
tell "close blue"
expect false print "String(!!$(window blue))"
eventually goes || fail "the icon did not move back"
same_from "$RED" $((H / 2)) "0 0" "10 $((H / 2))"
ends

begin "nor for a single dock, on the output that KWin chooses"
start "{$PINS, \"showRecents\": false}"
# Its output is known once there is something on it.
is_beside() {
  for base in 0 "$W"; do
    place red $((base + RED)) $((H / 2))
    [[ $(icon red) != *" 48 48" ]] || return 0
  done
  return 1
}
eventually is_beside || fail "no output has the dock"
same_from $((base + RED)) $((H / 2)) "$base 0" "$((base + 10)) $((H / 2))"
ends

begin "nor for a dock on the right"
# In the lower half a panel at the bottom may be nearer.
start "$ALL, \"dockPosition\": \"right\"}" 2
same_from $((W - 80)) 200 "0 0" "300 10" "10 60"
ends
no_panel

begin "a panel that comes later lies between the dock and the windows"
start "$ALL}" 2
panel
same_from "$RED" $((H - 66)) "0 $((H - 66))"

begin "another panel that goes and comes is nothing to the dock"
before=$(requests)
answers() { grep -c "ack_configure(" "$WORK/dock.log" || true; }
answered=$(answers)
no_panel
panel
sleep 0.4
[[ $(requests) == "$before" ]] || fail "$(($(requests) - before)) requests for nothing"
[[ $(answers) == "$answered" ]] || fail "KWin asked $(($(answers) - answered)) times"
anchors() { grep -c 'get_layer_surface(.*"muelle-anchor"' "$WORK/dock.log" || true; }
[[ $(anchors) == 2 ]] || fail "$(anchors) anchors instead of 2"

if command -v kscreen-doctor >/dev/null; then
  begin "the output gets another scale"
  scale=1.25
  [[ $KWIN_SCALE == 1 ]] || scale=1
  isolated "${OWN_HOME[@]}" DBUS_SESSION_BUS_ADDRESS="$BUS" WAYLAND_DISPLAY="$DISPLAY_SOCKET" \
    kscreen-doctor "output.Virtual-0.scale.$scale" >"$WORK/kscreen.log" 2>&1 || true
  read -r w h < <(python3 -c "print(int(1280 / $scale), int(720 / $scale))")
  expect "$w" print "workspace.screens.find((s) => s.name == 'Virtual-0').geometry.width"
  resized() { grep -q "layer_surface_v1[@#][0-9]*\.set_size($w, [0-9][0-9]" "$WORK/dock.log"; }
  eventually resized || fail "the anchor is not as long as the output"
  same_from $((w / 2 - 54)) $((h - 66)) "0 $((h - 66))"
  [[ $(anchors) == 2 ]] || fail "$(anchors) anchors instead of 2"
else
  echo "not tested: another scale, there is no kscreen-doctor" >&2
fi
ends
no_panel
kill "$WINDOWS"

echo "$CASES cases passed"
