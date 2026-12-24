#!/usr/bin/env bash
# Which windows the built Linux dock leaves out: those on other virtual
# desktops, and with "dockApps": "display" those on other outputs. In a
# compositor of its own without a screen.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   cargo build -p muelle-desktop --example fake-portal   # in Sway
#   scripts/linux/test-filters.sh         # in Sway, on the screen
#   scripts/linux/test-filters.sh kwin    # in KWin, if it is installed: only
#                                         # there virtual desktops are told
#
# Needs dbus-daemon, and gdbus with KWin.
#
# Environment: IDLE (seconds in which nothing may happen, 3) and that of
# harness.sh.
set -euo pipefail

if [[ ${1:-} == kwin ]] && ! command -v gdbus >/dev/null; then
  echo "gdbus is not installed" >&2
  exit 1
fi
# shellcheck disable=SC2034 # for live.sh
KWIN_OUTPUTS=2 KWIN_BUS=1
# shellcheck source=scripts/linux/live.sh
source "$(dirname "${BASH_SOURCE[0]}")/live.sh"

BOTH='"pinned": ["red.desktop", "yellow.desktop"], "dockAllDisplays": true'

# What the dock has saved as used last.
recent() {
  python3 -c '
import json, sys
print(*(name.removesuffix(".desktop") for name in json.load(open(sys.argv[1])).get("recent", [])))' \
    "$WORK/home/muelle/config.json"
}

if [[ $KIND == sway ]]; then
  ONE=$FIRST
  ipc create_output >/dev/null
  expect 2 eval 'outputs | wc -w'
  TWO=$(outputs | tr ' ' '\n' | grep -vx "$ONE")
  ipc output "$ONE" position 0 0 >/dev/null
  ipc output "$TWO" position 1280 0 >/dev/null
  to() { ipc "[app_id=$1]" move container to output "$2" >/dev/null; }
  dock_on() { FIRST=$1 dock; }
  shows_on() { expect "$2" dock_on "$1"; } # output, what `dock` prints

  begin "each dock has the windows on its output"
  in_order red blue green
  to red "$ONE"
  to blue "$ONE"
  to green "$TWO"
  start_dock "{$BOTH, \"dockApps\": \"display\"}"
  shows_on "$ONE" "red. yellow | blue."
  shows_on "$TWO" "red yellow | green."

  begin "a window goes to the other output, and nothing is closed"
  to blue "$TWO"
  shows_on "$ONE" "red. yellow"
  expect "red yellow | blue. green." eval "dock_on $TWO | sed 's/green. blue./blue. green./'"
  to red "$TWO"
  shows_on "$ONE" "red yellow"
  rests
  expect "" recent
  to red "$ONE"
  to blue "$ONE"
  shows_on "$ONE" "red. yellow | blue."
  shows_on "$TWO" "red yellow | green."

  begin "an app closes: both docks have it as used last"
  tell "close blue"
  shows_on "$ONE" "red. yellow | blue"
  shows_on "$TWO" "red yellow | green. | blue"
  expect "blue" recent

  begin "Sway does not tell workspaces: windows on hidden ones stay"
  ipc focus output "$TWO" >/dev/null
  ipc workspace hidden >/dev/null
  sleep 0.5
  shows_on "$TWO" "red yellow | green. | blue"
  ipc workspace back_and_forth >/dev/null
  stop_dock

  begin "by default every dock has all windows"
  start_dock "{$BOTH}"
  for output in $ONE $TWO; do shows_on "$output" "red. yellow | green."; done
  stop_dock

  begin "the labels are those of the dock under the pointer"
  in_order blue
  to blue "$ONE"
  # Nothing of the windows is behind the labels.
  ipc '[app_id=.*]' floating enable, resize set 200 200, move position 20 20 >/dev/null
  # A bar of three icons and a line on either output; the last one is blue
  # on the first and green on the second.
  pointer size 2560 720
  start_dock "{$BOTH, \"dockApps\": \"display\", \"magnification\": false}"
  shows_on "$ONE" "red. yellow | blue."
  shows_on "$TWO" "red yellow | green."
  label_on() { # output: what is above the dock, without its shadow
    isolated env WAYLAND_DISPLAY="$DISPLAY_SOCKET" grim -t ppm -o "$1" - |
      python3 -c '
import hashlib, sys
data = sys.stdin.buffer.read()
rows = data[-1280 * 720 * 3:][580 * 1280 * 3:625 * 1280 * 3]
print(hashlib.md5(rows).hexdigest())'
  }
  still
  bare=$(label_on "$ONE")
  [[ $bare == "$(label_on "$TWO")" ]] || fail "the outputs differ without a label"
  has_label() {
    local now
    # Not so if there is no picture.
    now=$(label_on "$1") && [[ $now != "$bare" ]]
  }
  pointer move 720 680
  eventually has_label "$ONE" || fail "no label on the first"
  still
  first=$(label_on "$ONE")
  pointer move 2000 680
  eventually has_label "$TWO" || fail "no label on the second"
  FIRST=$TWO still
  second=$(label_on "$TWO")
  [[ $first != "$second" ]] || fail "blue and green have the same label"
  pointer move 640 200
  stop_dock

  begin "one dock follows the output that the compositor gives it"
  ipc focus output "$TWO" >/dev/null
  # The first picture waits for a portal that does not answer, so the windows
  # are known before the output is: nothing else has the dock arranged again.
  start_bus "$WORK"
  start_portal "$WORK"
  portal hold >/dev/null
  DOCK_ENV=(DBUS_SESSION_BUS_ADDRESS="$BUS" XDG_DATA_DIRS="$WORK/none")
  start_dock '{"pinned": ["red.desktop", "yellow.desktop"], "dockApps": "display"}'
  shows_on "$TWO" "red yellow | green."
  [[ $(grep -oE 'installed apps|dock shown' "$LOG" | head -n 1) == "installed apps" ]] ||
    fail "the apps came late, so this shows nothing"
  DOCK_ENV=()
  shows_on "$ONE" "none"
  # Its windows go to the other one as well.
  ipc output "$TWO" unplug >/dev/null
  expect "red. yellow | blue. green." eval "dock_on $ONE | sed 's/green. blue./blue. green./'"
  rests
  expect "" recent
  stop_dock

  begin "with one output there is no drawing for its name"
  DOCK_ENV=(WAYLAND_DEBUG=1)
  for mode in all display; do
    rm -f "$WORK/dock.log"
    start_dock "{\"pinned\": [\"red.desktop\"], \"dockApps\": \"$mode\"}"
    expect 1 shown
    rests
    declare "count_$mode=$(drawings)"
    expect_idle
    stop_dock
  done
  # shellcheck disable=SC2154 # declared above
  ((count_display <= count_all)) || fail "$count_display drawings instead of $count_all"
  DOCK_ENV=()
else
  call() { # path, method, arguments
    isolated env DBUS_SESSION_BUS_ADDRESS="$BUS" gdbus call --session --dest org.kde.KWin \
      --object-path "$1" --method "$2" "${@:3}"
  }
  # Runs JavaScript in KWin. `find` there is the window with an app ID.
  script() {
    local number
    scripts=$((${scripts:-0} + 1))
    printf '%s\n' 'const find = (id) => workspace.windowList().find((w) => w.resourceClass == id);' "$1" \
      >"$WORK/script$scripts.js"
    number=$(call /Scripting org.kde.kwin.Scripting.loadScript "$WORK/script$scripts.js" "s$scripts" | tr -dc 0-9-)
    [[ $number =~ ^[0-9]+$ ]] || fail "KWin does not take the script: $1"
    call "/Scripting/Script$number" org.kde.kwin.Script.run >/dev/null
  }
  desktop() { script "workspace.currentDesktop = workspace.desktops[$1];"; }
  to() { script "workspace.sendClientToScreen(find('$1'), workspace.screens.find((s) => s.name == '$2'));"; }
  bus_works() { call /Scripting org.freedesktop.DBus.Peer.Ping >/dev/null 2>&1; }
  eventually bus_works || fail "KWin is not on the bus"
  script "workspace.createDesktop(1, 'two');"
  two_desktops() {
    call /VirtualDesktopManager org.freedesktop.DBus.Properties.Get org.kde.KWin.VirtualDesktopManager count | grep -q 2
  }
  eventually two_desktops || fail "there is no second desktop"

  begin "windows on another desktop are left out, and not closed"
  start_dock "$(pins red yellow)"
  tell "open red" "open blue"
  shows "red. yellow | blue."
  rests
  saved=$(cat "$WORK/home/muelle/config.json")
  desktop 1
  shows "red yellow"
  tell "open green"
  shows "red yellow | green."
  desktop 0
  shows "red. yellow | blue."
  rests
  [[ $saved == "$(cat "$WORK/home/muelle/config.json")" ]] || fail "it was saved"

  begin "the pictures for the other desktop are still there"
  pictures=$(grep -c 'icons shown' "$LOG")
  desktop 1
  shows "red yellow | green."
  desktop 0
  shows "red. yellow | blue."
  rests
  [[ $pictures == "$(grep -c 'icons shown' "$LOG")" ]] || fail "they were drawn again"

  begin "a window goes to another desktop, and to all of them"
  script "find('blue').desktops = [workspace.desktops[1]];"
  shows "red yellow"
  script "find('blue').desktops = [];"
  shows "red yellow | blue."
  desktop 1
  shows "red yellow | blue. green."
  tell "close blue"
  shows "red yellow | green. | blue"
  expect "blue" recent
  desktop 0
  shows "red yellow | blue"
  stop_dock

  begin "the settings bring in the windows on other desktops"
  DOCK_ENV=(WAYLAND_DEBUG=1)
  rm -f "$WORK/dock.log"
  start_dock '{"pinned": ["red.desktop", "yellow.desktop"], "showOtherWorkspaces": true}'
  shows "red yellow | green."
  rests
  before=$(drawings)
  desktop 1
  sleep 0.5
  [[ $before == "$(drawings)" ]] || fail "the other desktop has the dock drawn"
  expect_idle
  desktop 0
  stop_dock

  begin "at rest after the desktops have changed"
  rm -f "$WORK/dock.log"
  start_dock "$(pins red yellow)"
  shows "red yellow"
  for number in 1 0 1; do
    desktop "$number"
    sleep 0.3
  done
  shows "red yellow | green."
  rests
  expect_idle
  desktop 0
  tell "close green" "close red"
  stop_dock
  DOCK_ENV=()

  begin "each dock has the windows on its output"
  start_dock "{$BOTH, \"dockApps\": \"display\"}"
  expect 2 shown
  read -r ONE TWO <<<"$(grep -oE 'dock shown; output [^;]+' "$LOG" | sed 's/.* //' | sort | xargs)"
  width_on() { grep -E "output $1;" "$LOG" | grep -oE '[0-9]+x[0-9]+ at' | tail -n 1 | cut -dx -f1; }
  shows_on() { # output, as for `shows`
    local icons lines
    icons=$(tr ' ' '\n' <<<"$2" | grep -cv '|')
    lines=$(tr ' ' '\n' <<<"$2" | grep -c '|' || true)
    expect $((REST + 60 * icons + LINE * lines)) width_on "$1"
  }
  tell "open blue"
  has_blue() { [[ $(width_on "$ONE") != "$(width_on "$TWO")" ]]; }
  eventually has_blue || fail "blue is in no dock, or in both"
  to blue "$ONE"
  shows_on "$ONE" "red yellow | blue."
  shows_on "$TWO" "red yellow"
  to blue "$TWO"
  shows_on "$ONE" "red yellow"
  shows_on "$TWO" "red yellow | blue."

  begin "a new window is not in the other dock for a moment"
  rests
  since=$(wc -l <"$LOG")
  # Every width that a dock has been drawn with since then.
  widths() {
    tail -n +$((since + 1)) "$LOG" | sed -nE "s/.*dock redrawn; output $1; ([0-9]+)x.*/\1/p" | sort -nu | xargs
  }
  plain=$((REST + 120))
  one_more=$((plain + 60 + LINE)) two_more=$((plain + 120 + LINE))
  # Blue is in the second dock. KWin chooses where green goes.
  tell "open green"
  is_there() {
    local one two
    one=$(widths "$ONE") two=$(widths "$TWO")
    # The dock without it need not be drawn, but not with another width.
    [[ $one =~ ^($plain )?$one_more$ && $two =~ ^($one_more)?$ ]] ||
      [[ $one =~ ^($plain)?$ && $two =~ ^($one_more )?$two_more$ ]]
  }
  eventually is_there || fail "the docks had the widths '$(widths "$ONE")' and '$(widths "$TWO")'"
  rests
  is_there || fail "the docks had the widths '$(widths "$ONE")' and '$(widths "$TWO")'"
  tell "close green" "close blue"
  stop_dock
fi
kill "$WINDOWS"

echo "$CASES cases passed ($KIND)"
