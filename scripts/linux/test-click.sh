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

# Places on the output, in logical pixels: red and yellow are the only icons,
# or blue comes after them and a line. These two are then 36 further to the
# left, for which X is set.
W=1280 H=720 X=0
size_of_output() { W=$1 H=$2; }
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
# Not so soon after the one before that it is a double click.
click() { # app
  sleep 0.35
  over "$1"
  pointer press
  pointer release
}
double_click() { # app
  click "$1"
  sleep 0.1
  pointer press
  pointer release
}
# Whatever was to happen has happened.
stays() { # state
  sleep 0.4
  [[ $(state) == "$1" ]] || fail "expected '$1' to stay, got '$(state)'"
}
# Every window is there, and the dock knows of it.
opens() { # words of `open` or `dialog`
  tell "$*"
  # shellcheck disable=SC2329 # called by eventually
  is_there() { [[ " $(state) " =~ \ ${2:-$1}[*-]*\  || $KIND == sway && $(state) == "${2:-$1}" ]]; }
  shift
  eventually is_there "$@" || fail "there is no window: $*, but '$(state)'"
}

if [[ $KIND == sway ]]; then
  # The name of the window with the keyboard.
  state() {
    ipc -t get_tree | python3 -c '
import json, sys
def walk(node):
    if node.get("pid") and node["focused"]:
        print(node["name"])
    for child in node["nodes"] + node["floating_nodes"]:
        walk(child)
walk(json.load(sys.stdin))'
  }
  focus() { ipc "[title=\"^$1\$\"]" focus >/dev/null; }
  ipc focus_follows_mouse no >/dev/null
  opens open red
  opens open red r2
  opens open yellow

  begin "windows from before the dock, of which one was active"
  start_dock "$(pins red yellow)"
  shows "red. yellow."
  # Nobody saw which one of red was active last.
  click red
  expect 1 eval 'state | grep -cE "^r(ed|2)$"'

  for SCALE in 1 1.25 2; do
    ipc output "$FIRST" mode "$(python3 -c "print('%dx%d' % ($W * $SCALE, $H * $SCALE))")" scale "$SCALE" >/dev/null
    shows "red. yellow."

    begin "scale $SCALE: an app behind comes back with its last window"
    focus red
    expect red state
    focus yellow
    expect yellow state
    click red
    expect red state
    focus r2
    expect r2 state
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
  stop_dock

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
  stop_dock
else
  # What an expression in KWin's scripts is.
  print() { # JavaScript
    local mark
    mark=$(mktemp -u MARKXXXXXXXX)
    # The brackets end it, also if it is empty.
    script "print('$mark<' + ($1) + '>');"
    eventually grep -q "$mark<" "$WORK/sway.log" || return
    sed -n "s/.*$mark<\(.*\)>.*/\1/p" "$WORK/sway.log"
  }
  # The windows from back to front: `-` minimized, `*` with the keyboard.
  state() {
    print "workspace.stackingOrder.filter((w) => w.caption != '')
      .map((w) => w.caption + (w.minimized ? '-' : '') + (w.active ? '*' : '')).join(' ')"
  }
  # A property of the window with this name.
  set_window() { # name, property, value
    script "workspace.windowList().find((w) => w.caption == '$1').$2 = $3;"
  }
  size_of_output "$(python3 -c "print(int(1280 / $KWIN_SCALE), int(720 / $KWIN_SCALE))" | cut -d' ' -f1)" \
    "$(python3 -c "print(int(720 / $KWIN_SCALE))")"
  start_pointer "$WORK" "$W" "$H"
  opens open red
  opens open red r2
  opens open yellow
  DOCK_ENV=(WAYLAND_DEBUG=1)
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

  begin "a double click is one click"
  click red
  expect "yellow red r2*" state
  double_click yellow
  expect "red r2 yellow*" state
  stays "red r2 yellow*"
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
  set_window red minimized false
  click yellow
  expect 1 eval 'state | grep -c "yellow\*$"'

  begin "only a press and a release on the same icon are a click"
  before=$(state)
  sleep 0.35
  over red
  pointer press
  over yellow
  pointer release
  stays "$before"
  over red
  pointer press
  pointer move $((W / 2)) 200
  pointer release
  stays "$before"
  over red
  pointer press
  pointer move $((W / 2)) 200
  over red
  pointer release
  expect 1 eval 'state | grep -cE "^yellow .*\*$"'

  begin "at the very edge of the screen"
  sleep 0.35
  pointer move $((W / 2 + 30)) $((H - 1))
  pointer press
  pointer release
  expect 1 eval 'state | grep -c "yellow\*$"'

  begin "a window closes between press and release"
  opens open blue
  shows "red. yellow. | blue."
  X=-36 click red
  expect 1 eval 'state | grep -cE "r(ed|2)\*$"'
  before=$(state | sed 's/blue //')
  over blue
  sleep 0.35
  pointer press
  tell "close blue"
  # It was used last, so it keeps its place.
  shows "red. yellow. | blue"
  pointer release
  stays "$before"
  alive || fail "the dock is gone"
  X=-36 click yellow
  expect 1 eval 'state | grep -c "yellow\*$"'
  stop_dock

  begin "the icons move between press and release"
  start_dock "$(pins red yellow)"
  shows "red. yellow."
  sleep 0.35
  # On the right part of red, where yellow is once green has come.
  pointer move $((W / 2 - 16)) $((H - 41))
  pointer press
  opens open green
  shows "red. yellow. | green."
  sleep 0.4
  before=$(state)
  pointer release
  stays "$before"
  # It is yellow now.
  pointer press
  pointer release
  expect 1 eval 'state | grep -c "yellow\*$"'
  tell "close green"
  stop_dock

  begin "a window and its dialog are one"
  tell "close r2"
  start_dock "$(pins red yellow)"
  shows "red. yellow."
  opens dialog red d1 red
  click yellow
  expect 1 eval 'state | grep -c "yellow\*$"'
  click red
  expect "yellow red d1*" state
  click red
  expect "yellow*" open_ones
  click red
  expect "yellow red d1*" state

  begin "a dialog that is in no list still counts for its window"
  set_window d1 skipTaskbar true
  sleep 0.3
  click red
  expect "yellow*" open_ones
  click red
  # KWin has brought it back with its window.
  expect "yellow red* d1" state
  tell "close d1"

  begin "windows on another desktop are not for the click"
  script "workspace.createDesktop(1, 'two');"
  sleep 0.3
  set_window yellow desktops "[workspace.desktops[1]]"
  shows "red. yellow"
  click yellow
  sleep 0.4
  expect "0" eval 'state | grep -c "yellow\*" || true'

  begin "at rest after the clicks"
  pointer move $((W / 2)) 100
  rests
  expect_idle
  stop_dock

  begin "with all desktops, those on this one come first"
  opens open red r2
  opens open green
  set_window r2 desktops "[workspace.desktops[1]]"
  start_dock '{"pinned": ["red.desktop", "yellow.desktop"], "showOtherWorkspaces": true, "showRecents": false}'
  shows "red. yellow. | green."
  desktop_now() { print "workspace.desktops.indexOf(workspace.currentDesktop)"; }
  X=-36 click red
  expect 1 eval 'state | grep -c "red\*"'
  [[ $(desktop_now) == 0 ]] || fail "the user is on another desktop"
  X=-36 click yellow
  expect 1 eval 'state | grep -c "yellow\*"'
  [[ $(desktop_now) == 1 ]] || fail "the user is not where the window is"
  stop_dock
fi
kill "$WINDOWS"

echo "$CASES cases passed ($KIND)"
