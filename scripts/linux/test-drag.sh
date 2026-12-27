#!/usr/bin/env bash
# Items of the built Linux dock that are dragged to another place, in a
# compositor of its own without a screen.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   scripts/linux/test-drag.sh sway [WHERE]   # in Sway, at 1 and 1.25; WHERE
#                                             # the icon is: `dock`, `beside` as
#                                             # in Hyprland, or without it both
#   scripts/linux/test-drag.sh kwin [SCALE]   # in KWin, if it is installed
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
KWIN_BUS=1 KWIN_SCALE=1
WHERE=
[[ ${1:-} == kwin ]] && KWIN_SCALE=${2:-1} || WHERE=${2:-}
[[ $WHERE == @(|dock|beside) ]] || {
  echo "usage: $0 [sway [dock|beside] | kwin [SCALE]]" >&2
  exit 2
}
# shellcheck source=scripts/linux/live.sh
source "$(dirname "${BASH_SOURCE[0]}")/live.sh"

W=1280 H=720
CONFIG=$WORK/home/muelle/config.json
# The dock with red, yellow and blue, each time from the start.
start() { # more settings
  stat_of_config=''
  start_dock "{\"pinned\": [\"red.desktop\", \"yellow.desktop\", \"blue.desktop\"], \"showRecents\": false${1:+, $1}}"
  shows "${2:-red yellow blue}"
  # All apps are known a moment later, and only then anything can be dragged.
  quiet_for 0.8
  stat_of_config=$(stat -c %y "$CONFIG")
}
# The pinned items in the settings; `|` for a separator, and for a group its
# apps with a `+` between them.
pinned() {
  python3 - "$CONFIG" <<'PY'
import json, sys
config = json.load(open(sys.argv[1]))
name = lambda id: id.removesuffix(".desktop")
groups = {group["id"]: "+".join(map(name, group["apps"])) for group in config.get("groups", [])}
print(*("|" if ":separator:" in id else groups.get(id) or name(id) for id in config["pinned"]))
PY
}
is_untouched() {
  # They are written by another thread.
  sleep 0.3
  [[ $(stat -c %y "$CONFIG") == "$stat_of_config" ]]
}
drags() { grep -c 'drag started' "$LOG" || true; }
ended() { sed -n 's/.*drag ended: //p' "$LOG" | tail -n 1; }

# Takes an item along to other places, and holds it at the last one.
hold() { # x y, and more of these
  sleep 0.35
  pointer move "$1" "$2"
  # A press is for what is drawn.
  sleep 0.2
  pointer press
  local started
  started=$(drags)
  while (($# > 2)); do
    shift 2
    pointer move "$1" "$2"
  done
  expect $((started + 1)) drags
}
drop() {
  pointer release
  away
}
# The middle of an item in the resting dock at the bottom, of three.
Y=$((H - 41))
x_of() { echo $((W / 2 - 60 + 60 * $1)); } # 0, 1 or 2

# The color of the screen at a place.
color_at() { # x y
  picture screen || return
  python3 - "$WORK/screen.ppm" "${SCALE:-1}" "$1" "$2" <<'PY'
import re, sys
data = open(sys.argv[1], "rb").read()
header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
scale, x, y = float(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
at = header.end() + (int(y * scale) * int(header[1]) + int(x * scale)) * 3
print(data[at:at + 3].hex())
PY
}

# `dock` cannot read a picture in which the dock is half away.
# shellcheck disable=SC2329 # called by expect
hidden() { dock 2>/dev/null; }

# What is the same in both compositors, wherever the icon is.
common() {
  begin "$1: an item goes to the end, and back to the start"
  start
  hold "$(x_of 0)" $Y "$(x_of 1)" $Y $((W / 2 + 100)) $Y
  if [[ $KIND == sway ]]; then
    # The others have made room, and it is under the pointer.
    expect ff0000 color_at $((W / 2 + 100)) $Y
  fi
  is_untouched || fail "the settings are written during a drag"
  drop
  expect "yellow blue red" pinned
  shows "yellow blue red"
  expect moved ended
  hold "$(x_of 2)" $Y "$(x_of 1)" $Y $((W / 2 - 100)) $Y
  drop
  expect "red yellow blue" pinned
  shows "red yellow blue"

  begin "$1: far from the dock nothing changes"
  stat_of_config=$(stat -c %y "$CONFIG")
  [[ $KIND == kwin ]] || empty=$(color_at $((W / 2 + 100)) $((H - 400)))
  hold "$(x_of 0)" $Y $((W / 2 + 100)) $Y $((W / 2 + 100)) $((H - 400))
  if [[ $KIND == sway ]]; then
    # Its place is empty, and nothing of it is seen.
    expect "yellow blue" dock
    expect "$empty" color_at $((W / 2 + 100)) $((H - 400))
  fi
  drop
  expect "let go away from the dock" ended
  shows "red yellow blue"
  is_untouched || fail "the settings are written"

  begin "$1: the right button gives up, and opens nothing"
  hold "$(x_of 0)" $Y $((W / 2 + 100)) $Y
  pointer right-press
  expect "the right button" ended
  pointer right-release
  drop
  sleep 0.4
  ! grep -q 'menu opened\|menu shown' "$LOG" || fail "a menu is there"
  shows "red yellow blue"
  is_untouched || fail "the settings are written"

  begin "$1: a motion of 5 is a click, and one there and back is none"
  focus yellow
  sleep 0.35
  pointer move "$(x_of 0)" $Y
  sleep 0.2
  pointer press
  pointer move $(($(x_of 0) + 5)) $Y
  pointer release
  expect red front
  focus yellow
  hold "$(x_of 0)" $Y "$(x_of 0)" $((Y - 40)) "$(x_of 0)" $Y
  drop
  sleep 0.4
  expect "let go in its own place" ended
  equals yellow front || fail "it was a click: $(front)"
  is_untouched || fail "the settings are written"

  begin "$1: at rest while it is held, and after"
  hold "$(x_of 0)" $Y $((W / 2 + 100)) $Y
  rests
  before=$(runs)
  sleep 1
  [[ $before == "$(runs)" ]] || fail "the dock is busy while nothing moves"
  drop
  expect "yellow blue red" pinned
  rests
  before=$(runs)
  sleep 1
  [[ $before == "$(runs)" ]] || fail "the dock is busy after a drag"
  alive || fail "the dock is gone"
  stop_dock

  begin "$1: an app joins the one under it, and the next one their group"
  start
  local three
  three=$(width)
  hold "$(x_of 0)" $Y "$(x_of 1)" $Y
  is_untouched || fail "the settings are written during a drag"
  # Given up over it, nothing has happened.
  pointer right-press
  expect "the right button" ended
  pointer right-release
  drop
  sleep 0.4
  is_untouched || fail "the settings are written"
  hold "$(x_of 0)" $Y "$(x_of 1)" $Y $((W / 2)) $((H - 400))
  drop
  expect "let go away from the dock" ended
  is_untouched || fail "the settings are written"
  hold "$(x_of 0)" $Y "$(x_of 1)" $Y
  drop
  expect "put together" ended
  expect "yellow+red blue" pinned
  expect $((three - 60)) width
  # A group only finds a place, also over the middle of an app.
  hold $((W / 2 - 30)) $Y $((W / 2 + 44)) $Y
  drop
  expect "blue yellow+red" pinned
  hold $((W / 2 - 30)) $Y $((W / 2 + 30)) $Y
  drop
  expect "yellow+red+blue" pinned
  expect $((three - 120)) width
  alive || fail "the dock is gone"
  stop_dock
}

# With windows, in Sway.
windows_change() {
  begin "$1: an app that opens ends it, one more window does not"
  start
  hold "$(x_of 1)" $Y $((W / 2 + 100)) $Y
  tell "open red"
  sleep 0.5
  equals 1 drags && [[ -z $(ended) ]] || fail "the drag has ended: $(ended)"
  tell "open green"
  expect "the dock has changed" ended
  drop
  equals "red yellow blue" pinned || fail "the order is another one"
  shows "red. yellow blue | green."

  begin "$1: an open app moves among the open ones"
  tell "open yellow" "open blue"
  stop_dock
  start_dock '{"pinned": ["red.desktop"], "showRecents": false}'
  expect 5 eval 'dock | wc -w'
  quiet_for 0.8
  shown_before=$(dock)
  read -r _ _ one two three <<<"$shown_before"
  # Five places: red, the line, and the three.
  hold $((W / 2 - 36)) $Y $((W / 2)) $Y $((W / 2 + 160)) $Y
  drop
  shows "red. | $two $three $one"
  equals red pinned || fail "an open app is pinned"
  # Not as far as the pinned one.
  hold $((W / 2 + 96)) $Y $((W / 2)) $Y $((W / 2 - 50)) $Y
  drop
  shows "red. | $one $two $three"
  equals red pinned || fail "an open app is pinned"

  begin "$1: among the pinned ones it is pinned"
  hold $((W / 2 + 96)) $Y $((W / 2)) $Y $((W / 2 - 150)) $Y
  drop
  expect "moved to another part" ended
  expect "${three%.} red" pinned
  shows "$three red. | $one $two"
  # And stays pinned over the open ones.
  hold $((W / 2 - 96)) $Y $((W / 2)) $Y $((W / 2 + 160)) $Y
  drop
  expect "red ${three%.}" pinned
  shows "red. $three | $one $two"

  begin "$1: an open app joins a pinned one"
  # Under the pointer the first icon is farther out than at rest.
  hold $((W / 2 + 96)) $Y $((W / 2)) $Y $((W / 2 - 125)) $Y
  drop
  expect "red+${two%.} ${three%.}" pinned
  # Over one that is only open it joins nothing.
  hold $((W / 2 - 6)) $Y $((W / 2 + 66)) $Y
  drop
  sleep 0.4
  equals "red+${two%.} ${three%.}" pinned || fail "something has joined: $(pinned)"
  tell "close red" "close green" "close yellow" "close blue"
  stop_dock

  begin "$1: a window without an app cannot be pinned"
  start_dock '{"pinned": ["red.desktop", "yellow.desktop"], "showRecents": false}'
  shows "red yellow"
  tell "open nobody"
  shows "red yellow | program."
  quiet_for 0.8
  stat_of_config=$(stat -c %y "$CONFIG")
  hold $((W / 2 + 66)) $Y $((W / 2)) $Y $((W / 2 - 66)) $Y
  drop
  expect "let go in its own place" ended
  sleep 0.4
  shows "red yellow | program."
  is_untouched || fail "the settings are written: $(pinned)"
  tell "close nobody"
  stop_dock

  begin "$1: an app that is put back is not pinned where no line is"
  tell "open blue"
  start_dock '{"pinned": ["red.desktop", "yellow.desktop"], "showRecents": false, "separatePinned": false, "magnification": false}'
  shows "red yellow blue."
  quiet_for 0.8
  stat_of_config=$(stat -c %y "$CONFIG")
  hold "$(x_of 2)" $Y $((W / 2 + 32)) $Y "$(x_of 2)" $Y
  drop
  expect "let go in its own place" ended
  is_untouched || fail "the settings are written: $(pinned)"
  # But right behind the last one it is, though nothing else is seen.
  hold "$(x_of 2)" $Y $((W / 2 + 32)) $Y
  drop
  expect "red yellow blue" pinned
  shows "red yellow blue."
  tell "close blue"
  shows "red yellow blue"
  stop_dock
}

# What comes in between, without magnification, with which every motion draws.
in_between() {
  begin "$1: a menu that opens while the icon goes back leaves no gap"
  start '"magnification": false'
  # Put back, so that no motion has the dock drawn again.
  hold "$(x_of 0)" $Y "$(x_of 0)" $((Y - 50)) "$(x_of 0)" $((Y - 20))
  sleep 0.3
  local before
  before=$(wc -l <"$POINTER_FILES.out")
  # The icon takes 140 ms.
  echo release 1<>"$POINTER_FILES.in"
  sleep 0.05
  printf '%s\n' right-press right-release 1<>"$POINTER_FILES.in"
  # shellcheck disable=SC2329 # called by eventually
  is_done() { (($(wc -l <"$POINTER_FILES.out") >= before + 3)); }
  eventually is_done || fail "the pointer does not answer"
  expect 1 grep -c 'menu shown' "$LOG"
  expect "red yellow blue" dock
  pointer move $((W / 2)) 200
  pointer press
  pointer release
  expect 1 grep -c 'menu closed' "$LOG"

  begin "$1: a frame is around the one that it would join"
  # The icon has 48 and is 5 from the frame, whose line has 2. What is dragged
  # covers its other side.
  local right=$((W / 2 + 24 + 4)) plain
  # shellcheck disable=SC2329 # called by expect
  is_framed() {
    python3 -c '
import sys
red, _, blue = bytes.fromhex(sys.argv[1])
print("yes" if blue > red + 60 else "no")' "$(color_at "$right" "$Y")"
  }
  pointer move $((W / 2)) 200
  sleep 0.3
  plain=$(color_at "$right" "$Y")
  equals no is_framed || fail "there is a frame at rest: $plain"
  hold "$(x_of 0)" $Y $((W / 2 - 10)) $Y
  expect yes is_framed
  # Farther up it finds only a place.
  pointer move $((W / 2 - 10)) $((Y - 32))
  expect no is_framed
  pointer move $((W / 2 - 10)) $Y
  expect yes is_framed
  pointer right-press
  pointer right-release
  drop
  expect "$plain" color_at "$right" "$Y"
  shows "red yellow blue"

  begin "$1: a dock that moves under the pointer starts no drag"
  local started
  started=$(drags)
  pointer move "$(x_of 0)" $Y
  sleep 0.2
  pointer press
  tell "open green"
  shows "red yellow blue | green."
  pointer move $(($(x_of 0) + 1)) $Y
  sleep 0.3
  equals "$started" drags || fail "a drag has started"
  pointer release
  tell "close green"
  stop_dock

  begin "$1: an app that is pinned twice stays"
  start_dock '{"pinned": ["red.desktop", "yellow.desktop", "red.desktop"], "showRecents": false}'
  shows "red yellow red"
  quiet_for 0.8
  stat_of_config=$(stat -c %y "$CONFIG")
  pointer move "$(x_of 2)" $Y
  sleep 0.2
  pointer press
  pointer move $(($(x_of 2) + 30)) $Y
  pointer move "$(x_of 2)" $Y
  drop
  is_untouched || fail "the settings are written"
  equals 0 drags || fail "a drag has started"
  stop_dock
}

if [[ $KIND == sway ]]; then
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
  focus() { # window
    ipc "[title=\"^$1\$\"]" focus >/dev/null
    expect "$1" front
  }
  ipc focus_follows_mouse no >/dev/null
  for BESIDE in '' 1; do
    [[ -z $WHERE || $WHERE == "$([[ -n $BESIDE ]] && echo beside || echo dock)" ]] || continue
    DOCK_ENV=(${BESIDE:+MUELLE_BESIDE=1})
    for SCALE in 1 1.25; do
      ipc output "$FIRST" mode "$(python3 -c "print('%dx%d' % ($W * $SCALE, $H * $SCALE))")" scale "$SCALE" >/dev/null
      words="scale $SCALE${BESIDE:+, on a layer of its own}"
      in_order red yellow
      # Without the dots, which are not what this is about.
      dock_with_dots=$(declare -f dock)
      eval "${dock_with_dots/dock/dotted}"
      dock() { dotted | tr -d .; }
      common "$words"
      eval "$dock_with_dots"
      tell "close red" "close yellow"
    done
    SCALE=1
    ipc output "$FIRST" mode "${W}x$H" scale 1 >/dev/null
    words="${BESIDE:+on a layer of its own}"
    words=${words:-on the dock}
    windows_change "$words"
    in_between "$words"

    for EDGE in left right; do
      begin "$words: $EDGE"
      stat_of_config=''
      start_dock "{\"pinned\": [\"red.desktop\", \"yellow.desktop\", \"blue.desktop\"], \"showRecents\": false, \"dockPosition\": \"$EDGE\"}"
      expect 1 shown
      quiet_for 0.8
      # shellcheck disable=SC2046 # numbers
      hold $(at "$EDGE" $FIRST_ICON 33) $(at "$EDGE" $SECOND_ICON 33) $(at "$EDGE" 195 33)
      # shellcheck disable=SC2046
      expect ff0000 color_at $(at "$EDGE" 195 33)
      drop
      expect "yellow blue red" pinned
      # shellcheck disable=SC2046
      expect ff0000 color_at $(at "$EDGE" $THIRD_ICON 33)
      # shellcheck disable=SC2046
      hold $(at "$EDGE" $THIRD_ICON 33) $(at "$EDGE" $SECOND_ICON 33)
      drop
      expect "yellow blue+red" pinned
      stop_dock
    done

    begin "$words: a dock that hides stays until it is let go"
    stat_of_config=''
    start_dock '{"pinned": ["red.desktop", "yellow.desktop", "blue.desktop"], "showRecents": false, "autoHide": true}'
    expect 1 shown
    # At first it is seen for a moment.
    expect none hidden
    quiet_for 0.8
    pointer move $((W / 2 - 60)) $((H - 1))
    expect "red yellow blue" dock
    quiet_for 0.8
    hold "$(x_of 0)" $Y $((W / 2 + 100)) $((H - 400))
    sleep 1.5
    equals "yellow blue" dock || fail "it is not there: $(dock)"
    drop
    expect none hidden
    stop_dock

    begin "$words: a separator keeps its side"
    start_dock '{"pinned": ["red.desktop", "muelle:separator:1", "yellow.desktop", "blue.desktop"], "showRecents": false}'
    shows "red | yellow blue"
    quiet_for 0.8
    hold $((W / 2 + 66)) $Y $((W / 2)) $Y $((W / 2 - 110)) $Y
    drop
    expect "blue red | yellow" pinned
    shows "blue red | yellow"
    stop_dock

    begin "$words: an output goes away with what is dragged on it"
    ONE=$FIRST
    ipc create_output >/dev/null
    expect 2 eval 'outputs | wc -w'
    TWO=$(outputs | tr ' ' '\n' | grep -vx "$ONE")
    ipc output "$ONE" position 0 0 >/dev/null
    ipc output "$TWO" position 1280 0 >/dev/null
    ipc output "$TWO" mode 1280x720 >/dev/null
    pointer size 2560 720
    start '"dockAllDisplays": true'
    FIRST=$TWO shows "red yellow blue"
    hold $((1280 + $(x_of 0))) $Y $((1280 + W / 2 + 100)) $Y
    # On the dock of the other output it is as far as anywhere else.
    drop
    expect "yellow blue red" pinned
    FIRST=$TWO shows "yellow blue red"
    shows "yellow blue red"
    hold $((1280 + $(x_of 0))) $Y $((1280 + W / 2 + 100)) $Y "$(x_of 1)" $Y
    drop
    expect "let go away from the dock" ended
    hold $((1280 + $(x_of 0))) $Y $((1280 + W / 2 + 100)) $Y
    ipc output "$TWO" unplug >/dev/null
    expect 1 eval 'outputs | wc -w'
    pointer size $W $H
    drop
    sleep 0.4
    alive || fail "the dock is gone"
    equals "yellow blue red" pinned || fail "the order is another one"
    hold "$(x_of 0)" $Y $((W / 2 + 100)) $Y
    drop
    expect "blue red yellow" pinned
    stop_dock
  done
else
  state() {
    print "workspace.stackingOrder.filter((w) => w.caption != '')
      .map((w) => w.caption + (w.active ? '*' : '')).join(' ')"
  }
  front() { state | tr ' ' '\n' | sed -n 's/\*$//p'; }
  focus() { # window
    script "workspace.activeWindow = workspace.windowList().find((w) => w.caption == '$1');"
    expect "$1" front
  }
  read -r W H < <(python3 -c "print(int(1280 / $KWIN_SCALE), int(720 / $KWIN_SCALE))")
  Y=$((H - 41))
  start_pointer "$WORK" "$W" "$H"
  tell "open red" "open yellow"
  expect yellow front
  common "scale $KWIN_SCALE"
fi
kill "$WINDOWS"

echo "$CASES cases passed ($KIND)"
