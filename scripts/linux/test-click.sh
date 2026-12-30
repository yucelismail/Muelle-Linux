#!/usr/bin/env bash
# What a click on an app in the built Linux dock does with its windows, in a
# compositor of its own without a screen.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   scripts/linux/test-click.sh                # in Sway, at three scales
#   scripts/linux/test-click.sh kwin [SCALE]   # in KWin, if it is installed:
#                                              # only there windows can be
#                                              # minimized
#
# Needs dbus-daemon and gdbus with KWin.
#
# Environment: IDLE (seconds in which nothing may happen, 3) and that of
# harness.sh.
set -euo pipefail

if [[ ${1:-} == kwin ]] && ! command -v gdbus >/dev/null; then
  echo "gdbus is not installed" >&2
  exit 1
fi
# shellcheck disable=SC2034 # for live.sh
KWIN_BUS=1 KWIN_SCALE=${2:-1}
# shellcheck source=scripts/linux/live.sh
source "$(dirname "${BASH_SOURCE[0]}")/live.sh"

# How many dots an app has is not what this is about.
with_all_dots=$(declare -f dock)
eval "${with_all_dots/dock/dotted}"
dock() { dotted | tr -s .; }

# In KWin the windows of an app take turns only with this setting off. Sway
# cannot minimize them, so there it is left on, and they do all the same.
TOGETHER=true
[[ $KIND == sway ]] || TOGETHER=false
only_pins=$(declare -f pins)
eval "${only_pins/pins/pinned}"
pins() { # names
  local settings
  settings=$(pinned "$@")
  echo "${settings%\}}, \"clickShowsWindows\": $TOGETHER}"
}

# Places on the output, in logical pixels: red and yellow are the only icons,
# or blue comes after them and a line. These two are then 36 further to the
# left, for which X is set.
W=1280 H=720 X=0
place_of() { # app
  case $1 in
    red) echo $((X + W / 2 - 30)) $((H - 41)) ;;
    yellow) echo $((X + W / 2 + 30)) $((H - 41)) ;;
    blue) echo $((X + W / 2 + 66)) $((H - 41)) ;;
  esac
}
over() { # app
  # shellcheck disable=SC2046 # two numbers
  pointer move $(place_of "$1")
}
# Without waiting for each step.
press_and_release() {
  local before
  before=$(wc -l <"$POINTER_FILES.out")
  printf '%s\n' press release 1<>"$POINTER_FILES.in"
  # shellcheck disable=SC2329 # called by eventually
  is_done() { (($(wc -l <"$POINTER_FILES.out") >= before + 2)); }
  eventually is_done || fail "the pointer does not answer"
}
# Not so soon after the one before that it is a double click.
click() { # app
  sleep 0.35
  over "$1"
  # A click is for what is drawn: here the frame before may have a gap.
  sleep 0.15
  press_and_release
}
# Slow enough for the first click to show, and far from 0.3 s.
double_click() { # app
  click "$1"
  sleep 0.1
  press_and_release
}
# Whatever was to happen has happened.
stays() { # what `state` prints
  sleep 0.4
  equals "$1" state || fail "expected '$1' to stay, got '$(state)'"
}
is_front() { # window
  [[ $(front) == "$1" ]]
}
# The compositor tells the dock of a window before it tells of a click that
# comes later, so it is enough that the compositor knows.
opens() { # words of `open` or `dialog`
  tell "$*"
  # shellcheck disable=SC2329 # called by eventually
  is_there() { is_front "${3:-$2}"; }
  eventually is_there "$@" || fail "the new window is not in front: $*, but '$(front)'"
}
closes() { # window
  tell "close $1"
  # shellcheck disable=SC2329 # called by eventually
  is_gone() { [[ " $(names) " != *" $1 "* ]]; }
  eventually is_gone "$1" || fail "it does not close: $1"
}
# The names of windows are their titles, which are for no log.
ends() {
  alive || fail "the dock is gone"
  ! grep -qwE 'r2|d1' "$LOG" || fail "a title is in the log"
  stop_dock
}

# What is the same in both compositors. There are the windows red, r2 and
# yellow, and the dock has the pins red and yellow. Each defines
# - `front`: the window with the keyboard;
# - `focus`: gives it to a window;
# - `names`: of all windows;
# - `state`: at least what `front` prints.
common() {
  local before

  begin "a double click is one click"
  focus r2
  focus yellow
  double_click red
  expect r2 front
  stays "$(state)"
  double_click red
  expect red front
  stays "$(state)"

  begin "a click on another app right after one is no double click"
  # The dock may read both clicks before it hears what the first one did.
  focus r2
  click red
  over yellow
  press_and_release
  expect yellow front

  begin "only a press and a release on the same icon are a click"
  before=$(state)
  sleep 0.35
  over red
  pointer press
  # Over its middle it would make a group.
  pointer move $((W / 2 + 8)) $((H - 41))
  pointer release
  stays "$before"
  over red
  pointer press
  pointer move $((W / 2)) 200
  pointer release
  stays "$before"
  # Picked up and put back.
  over red
  pointer press
  pointer move $((W / 2)) 200
  over red
  pointer release
  stays "$before"
  click red
  expect red front

  begin "at the very edge of the screen"
  sleep 0.35
  pointer move $((W / 2 + 30)) $((H - 1))
  press_and_release
  expect yellow front

  begin "a window closes between press and release"
  opens open blue
  shows "red. yellow. | blue."
  over blue
  sleep 0.35
  pointer press
  closes blue
  # It was used last, so it keeps its place.
  shows "red. yellow. | blue"
  before=$(state)
  pointer release
  stays "$before"
  focus red
  X=-36 click yellow
  expect yellow front
  ends

  begin "the icons move between press and release"
  start_dock "$(pins red yellow)"
  shows "red. yellow."
  # On the right part of red, where yellow is once green has come.
  pointer move $((W / 2 - 16)) $((H - 41))
  pointer press
  opens open green
  shows "red. yellow. | green."
  # Until they stand where they belong.
  sleep 0.4
  before=$(state)
  pointer release
  stays "$before"
  # It is yellow now.
  press_and_release
  expect yellow front
  closes green
  ends

  begin "at rest after the clicks"
  # So that `expect_idle` sees each drawing.
  DOCK_ENV=(WAYLAND_DEBUG=1)
  start_dock "$(pins red yellow)"
  shows "red. yellow."
  focus r2
  focus yellow
  click red
  expect r2 front
  click yellow
  expect yellow front
  away
  rests
  expect_idle
  ends
  DOCK_ENV=()
}

if [[ $KIND == sway ]]; then
  # With `*` after the one with the keyboard.
  windows() {
    ipc -t get_tree | python3 -c '
import json, sys
def walk(node):
    if node.get("pid"):
        print(node["name"] + "*" * node["focused"])
    for child in node["nodes"] + node["floating_nodes"]:
        walk(child)
walk(json.load(sys.stdin))'
  }
  front() { windows | sed -n 's/\*$//p'; }
  names() { windows | tr -d '*' | xargs; }
  # There is nothing else that a click changes here.
  state() { front; }
  focus() { # window
    ipc "[title=\"^$1\$\"]" focus >/dev/null
    expect "$1" front
  }
  ipc focus_follows_mouse no >/dev/null
  opens open red
  opens open red r2
  opens open yellow

  begin "windows from before the dock, of which one was active"
  focus red
  start_dock "$(pins red yellow)"
  shows "red. yellow."
  # So the dock knows that red is in front.
  click red
  expect r2 state

  for SCALE in 1 1.25 2; do
    ipc output "$FIRST" mode "$(python3 -c "print('%dx%d' % ($W * $SCALE, $H * $SCALE))")" scale "$SCALE" >/dev/null
    drawn_at() { grep -oE ' at [0-9.]+, buffer' "$LOG" | tail -n 1 | tr -dc 0-9.; }
    expect "$SCALE" drawn_at
    shows "red. yellow."

    begin "scale $SCALE: an app behind comes back with its last window"
    focus red
    focus yellow
    click red
    expect red state
    focus r2
    click yellow
    expect yellow state
    click red
    expect r2 state

    begin "scale $SCALE: windows take turns"
    click red
    expect red state
    click red
    expect r2 state

    begin "scale $SCALE: the only window in front stays, as Sway cannot minimize"
    click yellow
    expect yellow state
    click yellow
    stays yellow
  done
  SCALE=1
  ipc output "$FIRST" mode "${W}x$H" scale 1 >/dev/null
  shows "red. yellow."

  begin "windows on a hidden workspace: the user goes there"
  click red
  expect r2 state
  ipc '[title="^yellow$"]' move container to workspace other >/dev/null
  click yellow
  expect yellow state
  click red
  expect r2 state
  ipc '[title="^yellow$"]' move container to workspace current >/dev/null

  common

  begin "each dock clicks the windows on its output"
  ONE=$FIRST
  ipc create_output >/dev/null
  expect 2 eval 'outputs | wc -w'
  TWO=$(outputs | tr ' ' '\n' | grep -vx "$ONE")
  ipc output "$ONE" position 0 0 >/dev/null
  ipc output "$TWO" position 1280 0 >/dev/null
  pointer size 2560 720
  ipc '[title="^r2$"]' move container to output "$TWO" >/dev/null
  start_dock '{"pinned": ["red.desktop", "yellow.desktop"], "dockAllDisplays": true, "dockApps": "display"}'
  FIRST=$TWO shows "red. yellow"
  shows "red. yellow."
  focus yellow
  X=0 click red
  expect red state
  X=1280 click red
  expect r2 state
  # It is not there.
  X=1280 click yellow
  stays r2
  ends
else
  # The windows from back to front: `-` minimized, `*` with the keyboard.
  state() {
    print "workspace.stackingOrder.filter((w) => w.caption != '')
      .map((w) => w.caption + (w.minimized ? '-' : '') + (w.active ? '*' : '')).join(' ')"
  }
  names() { state | tr -d '*-'; }
  front() { state | tr ' ' '\n' | sed -n 's/\*$//p'; }
  focus() { # window
    script "workspace.activeWindow = workspace.windowList().find((w) => w.caption == '$1');"
    expect "$1" front
  }
  # Sets a property of the window with this name.
  set_window() { # name, property, value
    local window="workspace.windowList().find((w) => w.caption == '$1')"
    script "$window.$2 = $3;"
    expect true print "String($window.$2) == String($3)"
  }
  read -r W H < <(python3 -c "print(int(1280 / $KWIN_SCALE), int(720 / $KWIN_SCALE))")
  start_pointer "$WORK" "$W" "$H"
  opens open red
  opens open red r2
  opens open yellow
  start_dock "$(pins red yellow)"
  shows "red. yellow."
  grep -q "at $KWIN_SCALE," "$LOG" || fail "the scale is not $KWIN_SCALE"
  expect "red r2 yellow*" state

  begin "an app behind comes to the front with all its windows"
  click red
  expect "yellow red r2*" state

  begin "windows take turns"
  click red
  expect "yellow r2 red*" state
  click red
  expect "yellow red r2*" state

  begin "the only window in front is minimized, and comes back"
  click yellow
  expect "red r2 yellow*" state
  click yellow
  minimized() { [[ " $(state) " == *" yellow- "* ]]; }
  eventually minimized || fail "it is not minimized: $(state)"
  click yellow
  expect "red r2 yellow*" state

  begin "a double click minimizes, or brings back, once"
  double_click yellow
  eventually minimized || fail "it is not minimized: $(state)"
  sleep 0.4
  minimized || fail "it came back: $(state)"
  double_click yellow
  expect "red r2 yellow*" state
  stays "red r2 yellow*"

  begin "minimized windows stay so while another one is open"
  set_window r2 minimized true
  click red
  open_ones() { state | tr ' ' '\n' | grep -v -e - | xargs; }
  expect "yellow red*" open_ones
  click red
  expect "yellow*" open_ones

  begin "windows that are all minimized come back"
  click red
  both_back() { [[ $(open_ones) =~ ^yellow\ (red\ r2|r2\ red)\*$ ]]; }
  eventually both_back || fail "got $(state)"
  click yellow
  expect yellow front

  common

  begin "a window and its dialog are one"
  closes r2
  start_dock "$(pins red yellow)"
  shows "red. yellow."
  opens dialog red d1 red
  click yellow
  expect yellow front
  click red
  expect "yellow red d1*" state
  click red
  expect "yellow*" open_ones
  click red
  expect "yellow red d1*" state

  begin "a dialog that is in no list still counts for its window"
  set_window d1 skipTaskbar true
  click red
  expect "yellow*" open_ones
  click red
  # KWin has brought it back with its window.
  expect "yellow red* d1" state
  closes d1

  begin "windows on another desktop are not for the click"
  script "workspace.createDesktop(1, 'two');"
  expect 2 print "workspace.desktops.length"
  set_window yellow desktops "[workspace.desktops[1]]"
  expect red front
  before=$(state)
  click yellow
  stays "$before"
  ends

  begin "with all desktops, those on this one come first"
  opens open red r2
  opens open green
  set_window r2 desktops "[workspace.desktops[1]]"
  start_dock '{"pinned": ["red.desktop", "yellow.desktop"], "showOtherWorkspaces": true, "showRecents": false}'
  shows "red. yellow. | green."
  desktop_now() { print "workspace.desktops.indexOf(workspace.currentDesktop)"; }
  X=-36 click red
  expect red front
  expect 0 desktop_now
  X=-36 click yellow
  expect yellow front
  expect 1 desktop_now
  ends

  # From here on with the setting as it is by default.
  TOGETHER=true
  script "workspace.currentDesktop = workspace.desktops[0];"
  expect 0 desktop_now
  closes green
  set_window r2 desktops "[workspace.desktops[0]]"
  set_window yellow desktops "[workspace.desktops[0]]"

  begin "all windows are minimized together, and come back"
  opens open red r3
  start_dock "$(pinned red yellow)"
  shows "red. yellow."
  focus red
  focus r2
  focus yellow
  click red
  expect r2 front
  expect "yellow r3 red r2*" state
  for _ in 1 2; do
    click red
    expect "yellow*" open_ones
    stays "$(state)"
    click red
    expect "yellow r3 red r2*" open_ones
    stays "$(state)"
  done

  begin "a double click minimizes all, or brings all back, once"
  double_click red
  expect "yellow*" open_ones
  stays "$(state)"
  double_click red
  expect "yellow r3 red r2*" open_ones
  stays "$(state)"

  begin "one that was minimized before comes back with the others"
  set_window r3 minimized true
  click red
  expect "yellow*" open_ones
  click red
  expect 4 eval 'open_ones | wc -w'
  closes r3

  begin "dialogs are minimized with the windows"
  focus red
  opens dialog red d1 red
  click red
  expect "yellow*" open_ones
  click red
  expect 4 eval 'open_ones | wc -w'
  closes d1
  ends

  begin "windows on another desktop are not minimized"
  set_window r2 desktops "[workspace.desktops[1]]"
  opens open red r3
  start_dock '{"pinned": ["red.desktop", "yellow.desktop"], "showOtherWorkspaces": true, "showRecents": false}'
  shows "red. yellow."
  focus red
  click red
  here() { [[ $(open_ones | tr ' ' '\n' | sort | xargs) == "$1" ]]; }
  eventually here "r2 yellow*" || fail "got $(state)"
  # The open one there does not keep them from coming back.
  click red
  eventually here "r2 r3 red* yellow" || fail "got $(state)"
  expect 0 desktop_now
  ends
fi
kill "$WINDOWS"

echo "$CASES cases passed ($KIND)"
