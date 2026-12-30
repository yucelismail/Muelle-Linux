#!/usr/bin/env bash
# The windows of an app beside its icon in the built Linux dock, in a compositor
# of its own without a screen: when they come and go, and what a click does.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   scripts/linux/test-preview.sh [sway|kwin] [PART] [SCALE]    # kwin
#
# The parts are open, choose and hide; without one all are run. They may run at
# the same time. With KWin it needs dbus-daemon and gdbus.
#
# Environment: IDLE (seconds in which nothing may happen, 3), ROUNDS (how often
# they open for the memory, 50) and that of harness.sh.
# shellcheck disable=SC2329 # called by `eventually`
set -euo pipefail

OWN_KIND=kwin
if [[ ${1:-} == sway || ${1:-} == kwin ]]; then
  OWN_KIND=$1
  shift
fi
[[ $OWN_KIND == sway ]] || command -v gdbus >/dev/null || {
  echo "gdbus is not installed" >&2
  exit 1
}
PART=${1:-all}
[[ $PART =~ ^(all|open|choose|hide)$ ]] || {
  echo "unknown part $PART" >&2
  exit 2
}
OF=${2:-1}
if [[ $PART == all ]]; then
  for part in open choose hide; do
    LOGS=${LOGS:+$LOGS/$part} bash "${BASH_SOURCE[0]}" "$OWN_KIND" "$part" "$OF"
  done
  exit
fi
wanted() { [[ $PART == "$1" ]]; }
# shellcheck disable=SC2034 # for live.sh
KWIN_BUS=1 KWIN_FOCUS=4 KWIN_SCALE=$OF
set -- "$OWN_KIND"
# shellcheck source=scripts/linux/live.sh
source "$(dirname "${BASH_SOURCE[0]}")/live.sh"

read -r W H < <(python3 -c "print(int(1280 / $OF), int(720 / $OF))")
if [[ $KIND == kwin ]]; then
  start_pointer "$WORK" "$W" "$H"
  names() { print "workspace.windowList().map((w) => w.caption).filter((c) => /^(red[0-9]*|r2|r3|d1|yellow)$/.test(c)).sort().join(' ')"; }
  front() { print "workspace.activeWindow ? workspace.activeWindow.caption : ''"; }
  activate() {
    script "workspace.activeWindow = workspace.windowList().find((w) => w.caption == '$1');"
    expect "$1" front
  }
else
  ipc output "$FIRST" scale "$OF" >/dev/null
  ipc focus_follows_mouse no >/dev/null
  pointer size "$W" "$H"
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
  names() { windows | tr -d '*' | sort | xargs; }
  front() { windows | sed -n 's/\*$//p'; }
  activate() {
    ipc "[title=\"^$1\$\"]" focus >/dev/null
    expect "$1" front
  }
fi
# shellcheck disable=SC2034 # for harness.sh
DOCK_ENV=(WAYLAND_DEBUG=1)

count() { grep -sc "$1" "$LOG" || true; }
shown() { count "preview shown"; }
closed() { count "preview closed"; }
why() { grep "preview closed" "$LOG" | tail -n 1 | sed 's/.*preview closed: //'; }
# Width and height of the last one.
size() { grep -E "preview (shown|smaller)" "$LOG" | tail -n 1 | sed -E 's/.*; ([0-9]+)x([0-9]+).*/\1 \2/'; }
is_shown() { (($(shown) > $(closed))); }

# Red is the first icon and yellow the second.
EDGE=bottom
over() { # which icon, and how far beside its middle
  local along=$((60 * $1 - 30 + ${2:-0}))
  case $EDGE in
    bottom) pointer move $((W / 2 + along)) $((H - 41)) ;;
    left) pointer move 41 $((H / 2 + along)) ;;
    right) pointer move $((W - 41)) $((H / 2 + along)) ;;
  esac
}
away() { pointer move $((W / 2)) $((H / 6)); }
left() {
  pointer press
  pointer release
}
rest_on_red() { # how many cards beside and below each other
  local before
  before=$(shown)
  over 0
  expect $((before + 1)) shown
  locate "$@"
}
# Where it is: in the middle of the icon, 8 above the bar.
locate() {
  read -r PW PH < <(size)
  # Whole pixels may take some more.
  ((PW >= 222 * $1 + 6 && PW <= 222 * $1 + 10)) || fail "it is $PW wide"
  ((PH >= 36 * $2 + 6 && PH <= 36 * $2 + 10)) || fail "it is $PH high"
  # Where the compositor has put it on the dock's surface.
  local x y width height
  read -r x y _ < <(grep -oE 'xdg_popup[@#][0-9]+\.configure[^(]*\([^)]*' "$WORK/dock.log" | tail -n 1 | sed 's/.*(//' | tr -d ,)
  IFS=x read -r width height < <(grep -oE '[0-9]+x[0-9]+ at' "$LOG" | tail -n 1 | tr -d ' at')
  case $EDGE in
    bottom) PX=$((x + (W - width) / 2)) PY=$((y + H - height)) ;;
    left) PX=$x PY=$((y + (H - height) / 2)) ;;
    right) PX=$((x + W - width)) PY=$((y + (H - height) / 2)) ;;
  esac
}
card() { # which one of those beside each other, x and y in it
  local x=$((PX + 6 + 222 * $1 + $2)) y=$((PY + 6 + $3))
  pointer move $((x - 1)) "$y"
  pointer move "$x" "$y"
}
closes() { # how many have by then, why
  expect "$1" closed
  [[ $(why) == "$2" ]] || fail "closed: $(why), instead of: $2"
}
opens() { # words of `open` or `dialog`
  tell "$*"
  is_there() { [[ " $(names) " == *" $1 "* ]]; }
  eventually is_there "${3:-$2}" || fail "there is no window: $*"
}
start() { # settings besides the pins
  away
  rm -f "$WORK/dock.log"
  start_dock "{\"pinned\": [\"red.desktop\", \"yellow.desktop\"], \"showRecents\": false${1:+, $1}}"
  expect 1 count "windows at the start"
  ready() { grep -q "labels ready" "$LOG"; }
  [[ ${1:-} == *Hide* ]] || eventually ready || fail "there are no labels"
  rests
}
ends() {
  alive || fail "the dock is gone"
  ! grep -qwE 'r2|r3|d1' "$LOG" || fail "a title is in the log"
  stop_dock
}

opens open red
opens open red r2
opens open yellow

if wanted open; then
  for EDGE in bottom left right; do
    begin "$EDGE: they come for a pointer that rests, and go when it has left"
    start "\"dockPosition\": \"$EDGE\""
    if [[ $EDGE == bottom ]]; then rest_on_red 2 1; else rest_on_red 1 2; fi
    ((PX >= 0 && PY >= 0 && PX + PW <= W && PY + PH <= H)) || fail "it is at $PX $PY"
    case $EDGE in
      bottom) ((PY + PH < H - 65 && PX < W / 2 - 30 && PX + PW > W / 2 - 30)) ;;
      left) ((PX > 65 && PY < H / 2 - 30 && PY + PH > H / 2 - 30)) ;;
      right) ((PX + PW < W - 65 && PY < H / 2 - 30 && PY + PH > H / 2 - 30)) ;;
    esac || fail "it is at $PX $PY, $PW x $PH"
    # Moving on the icon changes nothing.
    over 0 6
    sleep 0.6
    expect 0 closed
    away
    closes 1 "the pointer has left"
    ends
  done
  EDGE=bottom

  begin "not for one window, nor for a pointer that passes"
  start
  over 1
  sleep 0.7
  for _ in 1 2 3; do
    over 0
    sleep 0.2
    over 1
    sleep 0.1
  done
  sleep 0.5
  expect 0 shown

  begin "from the icon to a card, and back"
  rest_on_red 2 1
  # Slower than any hand over what is between.
  pointer move $((W / 2 - 30)) $((H - 78))
  sleep 0.2
  card 0 40 15
  sleep 0.8
  expect 0 closed
  over 0
  sleep 0.8
  expect 0 closed

  begin "to another icon, and out"
  over 1
  closes 1 "the pointer has left"
  sleep 0.6
  expect 1 shown
  away

  begin "at rest nothing happens, open or not"
  rest_on_red 2 1
  sleep 0.4
  rests
  expect_idle
  away
  closes 2 "the pointer has left"
  rests
  expect_idle

  # Sway does not tell of parents.
  if [[ $KIND == kwin ]]; then
    begin "a dialog has no card of its own"
    opens dialog red d1 red
    rest_on_red 2 1
    away
    closes 3 "the pointer has left"
    tell "close d1"
  fi
  ends

  begin "with the setting for all apps, and for none"
  start '"windowPreviews": "always"'
  over 1
  expect 1 shown
  locate 1 1
  ends
  start '"windowPreviews": "never"'
  over 0
  sleep 0.8
  expect 0 shown
  ends

  begin "many windows are in several rows"
  for number in 3 4 5 6 7; do opens open red "red$number"; done
  start
  across=$(((W - 6) / 222))
  ((across <= 5)) || across=5
  rest_on_red "$across" $(((7 + across - 1) / across))
  ends
fi

if wanted choose; then
  begin "a card brings its window to the front"
  start
  # Those from before the dock come in any order.
  chosen=()
  for index in 0 1; do
    activate yellow
    away
    sleep 0.5
    before=$(closed)
    rest_on_red 2 1
    card "$index" 60 15
    left
    closes $((before + 1)) "a row is chosen"
    not_yellow() { [[ $(front) == r* ]]; }
    eventually not_yellow || fail "nothing comes to the front"
    chosen+=("$(front)")
  done
  [[ $(printf '%s\n' "${chosen[@]}" | sort | xargs) == "r2 red" ]] || fail "they bring ${chosen[*]}"

  begin "a click on the icon is one, and nothing comes after it"
  activate yellow
  away
  sleep 0.5
  before=$(closed)
  rest_on_red 2 1
  left
  expect "${chosen[1]}" front
  closes $((before + 1)) "a click on the dock"
  before=$(shown)
  over 0 4
  sleep 0.8
  expect "$before" shown
  # Until the pointer has been elsewhere.
  away
  sleep 0.2
  rest_on_red 2 1

  begin "the right button opens the menu instead"
  pointer right-press
  pointer right-release
  expect 1 count "menu shown"
  [[ $(why) == "a click on the dock" ]] || fail "closed: $(why)"
  before=$(shown)
  sleep 0.8
  expect "$before" shown
  over 1
  left
  away

  begin "the button of a card closes its window, and the others stay"
  opens open red r3
  sleep 0.5
  before=$(shown)
  rest_on_red 3 1
  # The middle of the button: 15 from the right and the top.
  card 1 201 15
  left
  expect "$(printf '%s\n' "${chosen[0]}" r3 yellow | sort | xargs)" names
  smaller() { count "preview smaller"; }
  expect 1 smaller
  locate 2 1
  # Still under the pointer, which has not moved, and now on the next card.
  sleep 0.8
  is_shown || fail "it is gone: $(why)"
  card 1 60 15
  sleep 0.8
  is_shown || fail "it is gone: $(why)"

  begin "so does the middle button"
  pointer middle-press
  pointer middle-release
  expect "$(printf '%s\n' "${chosen[0]}" yellow | sort | xargs)" names
  # The last one also stays.
  expect 2 smaller
  locate 1 1
  expect $((before + 1)) shown
  card 0 201 15
  left
  expect yellow names
  gone() { ! is_shown; }
  eventually gone || fail "it is still there"
  ends

  begin "opened again and again it takes no more memory"
  opens open red
  opens open red r2
  start
  ROUNDS=${ROUNDS:-50}
  private() { awk '/^Private_Dirty/ {sum += $2} END {print sum}' "/proc/$DOCK/smaps_rollup"; }
  for ((round = 1; round <= ROUNDS; round++)); do
    over 0
    expect "$round" shown
    # Closes it at once.
    left
    expect "$round" closed
    away
    ((round != 10)) || first=$(private)
  done
  last=$(private)
  echo "  private memory: $first KiB after 10 times, $last KiB after $ROUNDS"
  ((last - first < 1024)) || fail "it grows from $first to $last KiB"
  ends
fi

if wanted hide; then
  begin "a dock that hides stays for them, and goes after them"
  start '"autoHide": true'
  pointer move $((W / 2 - 30)) $((H - 1))
  sleep 0.8
  over 0
  expect 1 shown
  locate 2 1
  card 0 60 15
  sleep 1
  expect 0 closed
  away
  closes 1 "the pointer has left"
  sleep 0.8
  # It is not there any more: no icon under the pointer.
  over 0
  sleep 0.8
  expect 1 shown
  ends

  begin "none while something is dragged"
  start
  over 0
  pointer press
  pointer move $((W / 2 - 24)) $((H - 41))
  sleep 0.8
  expect 0 shown
  pointer move $((W / 2 - 12)) $((H - 41))
  sleep 0.8
  expect 0 shown
  pointer release
  ends

  begin "the windows close while they are shown"
  start
  rest_on_red 2 1
  tell "close r2"
  expect 1 count "preview smaller"
  locate 1 1
  tell "close red"
  gone() { ! is_shown; }
  eventually gone || fail "it is still there"
  ends
fi
kill "$WINDOWS"

echo "$CASES cases passed ($KIND, $PART)"
