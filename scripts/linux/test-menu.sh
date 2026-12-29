#!/usr/bin/env bash
# The menu of an app in the built Linux dock, in a compositor of its own without
# a screen: where it opens, when it goes, and what its rows do.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   scripts/linux/test-menu.sh [sway|kwin] [PART] [SCALE]    # kwin
#
# The parts are place, close, hide, gone, rows, titles, groups and, only in Sway,
# screens; without one all are run. They may run at the same time.
#
# With KWin it needs dbus-daemon and gdbus.
#
# Environment: IDLE (seconds in which nothing may happen, 3) and that of
# harness.sh.
# shellcheck disable=SC2329 # called by `eventually`
set -euo pipefail

MENU_KIND=kwin
if [[ ${1:-} == sway || ${1:-} == kwin ]]; then
  MENU_KIND=$1
  shift
fi
[[ $MENU_KIND == sway ]] || command -v gdbus >/dev/null || {
  echo "gdbus is not installed" >&2
  exit 1
}
PART=${1:-all}
[[ $PART =~ ^(all|place|close|hide|gone|rows|titles|groups|screens)$ ]] || {
  echo "unknown part $PART" >&2
  exit 2
}
OF=${2:-1}
if [[ $PART == all ]]; then
  # Each in a compositor of its own: they leave windows and desktops behind.
  parts=(place close hide gone rows titles groups)
  [[ $MENU_KIND == kwin ]] || parts+=(screens)
  for part in "${parts[@]}"; do
    LOGS=${LOGS:+$LOGS/$part} bash "${BASH_SOURCE[0]}" "$MENU_KIND" "$part" "$OF"
  done
  exit
fi
wanted() { [[ $PART == "$1" ]]; }
# shellcheck disable=SC2034 # for live.sh
KWIN_BUS=1 KWIN_FOCUS=4 KWIN_SCALE=$OF
set -- "$MENU_KIND"
# shellcheck source=scripts/linux/live.sh
source "$(dirname "${BASH_SOURCE[0]}")/live.sh"

read -r W H < <(python3 -c "print(int(1280 / $OF), int(720 / $OF))")
if [[ $KIND == kwin ]]; then
  start_pointer "$WORK" "$W" "$H"
else
  ipc output "$FIRST" scale "$OF" >/dev/null
  ipc focus_follows_mouse no >/dev/null
  pointer size "$W" "$H"
fi
# For `drawings`. The names of the rows are to be known.
# shellcheck disable=SC2034 # for harness.sh
DOCK_ENV=(WAYLAND_DEBUG=1 LANGUAGE= LC_ALL=en_US.UTF-8)

# What an app opens: a window called by the app and the count of starts.
STARTS=$WORK/starts.log PROGRAM=$WORK/program
: >"$STARTS"
cat >"$PROGRAM" <<APP
#!/bin/bash
echo "\$1 token:\${XDG_ACTIVATION_TOKEN:+yes}" >>"$STARTS"
[[ \$2 != --activate || ! -e "$WORK/opened-\$1" ]] || exit 0
: >"$WORK/opened-\$1"
exec "$CLIENT" "\$1" "\$1\$(wc -l <"$STARTS")"
APP
chmod +x "$PROGRAM"
for name in red yellow blue; do
  sed -i "s|^Exec=.*|Exec=\"$PROGRAM\" $name|" "$DATA/applications/$name.desktop"
done
# This one only opens one more window if it is asked for that.
sed -i "s|^Exec=.*|Exec=\"$PROGRAM\" blue --activate\nActions=new-window;|" "$DATA/applications/blue.desktop"
printf '%s\n' '' '[Desktop Action new-window]' Name=New "Exec=\"$PROGRAM\" blue" >>"$DATA/applications/blue.desktop"

# What closes a menu at a click elsewhere.
OUTSIDE="by the compositor"
if [[ $KIND == kwin ]]; then
  window() { echo "workspace.windowList().find((w) => w.caption == '$1')"; }
  names() { print "workspace.windowList().map((w) => w.caption).filter((c) => /^(red|r2|yellow|blue|nobody)/.test(c)).sort().join(' ')"; }
  front() { print "workspace.activeWindow ? workspace.activeWindow.caption : ''"; }
  is_open() { [[ $(print "String(!!$(window "$1"))") == true ]]; }
  activate() {
    script "workspace.activeWindow = $(window "$1");"
    expect "$1" front
  }
  # To another desktop, which is not shown.
  send_away() {
    script "workspace.createDesktop(1, 'two');"
    expect 2 print "workspace.desktops.length"
    script "$(window "$1").desktops = [workspace.desktops[1]];"
  }
  first_desktop() { script "workspace.currentDesktop = workspace.desktops[0];"; }
  # x, y, width and height of the menu, or `none`.
  menu() {
    print "((w) => w ? [w.pos.x, w.pos.y, w.width, w.height].map(Math.round).join(' ') : 'none')(workspace.stackingOrder.filter((w) => w.popupWindow && !w.deleted).pop())"
  }
else
  OUTSIDE="a click outside"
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
  names() { windows | tr -d '*' | { grep -E '^(red|r2|yellow|blue|nobody)' || true; } | sort | xargs; }
  front() { windows | sed -n 's/\*$//p'; }
  is_open() { windows | tr -d '*' | grep -qxF -- "$1"; }
  activate() {
    ipc "[title=\"^$1\$\"]" focus >/dev/null
    expect "$1" front
  }
  send_away() { ipc "[title=\"^$1\$\"]" move container to workspace two >/dev/null; }
  first_desktop() { ipc workspace 1 >/dev/null; }
  # Sway does not tell of it, but it has told the dock where it is on that.
  menu() {
    # One may close before it is on the screen.
    if ! grep -E "menu (shown|closed)" "$LOG" | tail -n 1 | grep -q shown; then
      echo none
      return
    fi
    local x y w h width height
    read -r x y w h < <(grep -oE 'xdg_popup[@#][0-9]+\.configure[^(]*\([^)]*' "$WORK/dock.log" | tail -n 1 |
      sed 's/.*(//' | tr -d ,)
    IFS=x read -r width height < <(grep -oE '[0-9]+x[0-9]+ at' "$LOG" | tail -n 1 | tr -d ' at')
    case $EDGE in
      bottom) echo $((x + (W - width) / 2)) $((y + H - height)) "$w" "$h" ;;
      left) echo "$x" $((y + (H - height) / 2)) "$w" "$h" ;;
      right) echo $((x + W - width)) $((y + (H - height) / 2)) "$w" "$h" ;;
    esac
  }
fi
opens() { # words of `open` or `dialog`
  tell "$*"
  eventually is_open "${3:-$2}" || fail "there is no window: $*"
}
count() { grep -c "$1" "$LOG" || true; }
menus() { count "menu shown"; }
icons_shown() { grep "icons shown" "$LOG" | tail -n 1 | sed -E 's/.*of ([0-9]+),.*/\1/'; }
closed() { count "menu closed"; }
why() { grep "menu closed" "$LOG" | tail -n 1 | sed 's/.*menu closed: //'; }

# The icons of the dock: `X` is the middle of the first one along the edge.
EDGE=bottom X=$((W / 2 - 30))
over() { # how far from the first one, along the edge
  case $EDGE in
    bottom) pointer move $((X + $1)) $((H - 41)) ;;
    left) pointer move 41 $((H / 2 - 30 + $1)) ;;
    right) pointer move $((W - 41)) $((H / 2 - 30 + $1)) ;;
  esac
}
right() {
  pointer right-press
  pointer right-release
}
left() {
  pointer press
  pointer release
}
open_menu() { # as `over`
  local before
  before=$(menus) AT=$1
  over "$1"
  # A click is for what is drawn: here the frame before may have a gap.
  sleep 0.15
  right
  expect $((before + 1)) menus
  read -r MX MY MW MH < <(menu)
  [[ -n ${MH:-} ]] || fail "there is no menu"
}
# Rows are 24 high from 5 on, and those after the line 11 lower.
point_at_row() { # number, 1 if it is after the line
  local x=$((MX + 60)) y=$((MY + 17 + 24 * $1 + 11 * ${2:-0}))
  # As from a mouse: the first event in a menu says only that it is there.
  pointer move $((x - 2)) "$y"
  pointer move "$x" "$y"
}
# To be called before what closes the menu.
closing() { BEFORE=$(closed); }
closes() { # why
  expect $((BEFORE + 1)) closed
  [[ $(why) == "$1" ]] || fail "closed: $(why), instead of: $1"
  expect none menu
}
choose() { # as `point_at_row`
  closing
  point_at_row "$@"
  left
  closes "a row is chosen"
}
escape() {
  closing
  # The keys are not for the menu in Sway: a click on its icon closes it, too.
  if [[ $KIND == sway ]]; then
    over "$AT"
    left
    closes "a click on the dock"
    return
  fi
  pointer key 1
  closes "Escape"
}
start() { # settings
  rm -f "$WORK/dock.log"
  start_dock "$1"
  expect 1 shown
  # One that hides has none before it comes.
  ready() { grep -q "labels ready" "$LOG"; }
  [[ $1 == *autoHide* ]] || eventually ready || fail "there are no labels"
  # Until all installed apps are known menus have fewer rows.
  rests
}
ends() {
  alive || fail "the dock is gone"
  ! grep -qwE 'red[0-9]*|r2|yellow|blue|nobody|secret' "$LOG" || fail "a name is in the log"
  stop_dock
}
saved() { # which list
  python3 -c '
import json, sys
print(*(name.removesuffix(".desktop") for name in json.load(open(sys.argv[1]))[sys.argv[2]]))' \
    "$WORK/home/muelle/config.json" "$1"
}
away() { pointer move $((W / 2)) $((H / 4)); }
starts() { wc -l <"$STARTS"; }
PINS='"pinned": ["red.desktop", "yellow.desktop"]'

if wanted place; then
  for EDGE in bottom left right; do
    begin "$EDGE: beside the icon, and on the screen"
    start "{$PINS, \"showRecents\": false, \"dockPosition\": \"$EDGE\"}"
    grep -q "at $OF," "$LOG" || fail "the scale is not $OF"
    open_menu 0
    # Two rows, and what is around them, perhaps some more for whole pixels.
    ((MW >= 180 && MH >= 58 && MH <= 62)) || fail "it is $MW x $MH"
    ((MX >= 0 && MY >= 0 && MX + MW <= W && MY + MH <= H)) || fail "it is at $MX $MY"
    case $EDGE in
      bottom) ((MY + MH < H - 65 && MY + MH > H - 150 && MX < X && MX + MW > X)) ;;
      left) ((MX > 65 && MX < 150 && MY < H / 2 - 30 && MY + MH > H / 2 - 30)) ;;
      right) ((MX + MW < W - 65 && MX + MW > W - 150 && MY < H / 2 - 30 && MY + MH > H / 2 - 30)) ;;
    esac || fail "it is at $MX $MY, $MW x $MH"
    closing
    # Away from the menu and from the dock.
    pointer move $((W / 2)) 20
    left
    closes "$OUTSIDE"
    ends
  done
  EDGE=bottom

  begin "an icon that still grows: where the menu of the grown one is"
  start "{$PINS, \"showRecents\": false}"
  over 0
  sleep 0.8
  open_menu 0
  slow="$MX $MY"
  escape
  away
  rests
  before=$(menus)
  over 0
  right
  expect $((before + 1)) menus
  read -r MX MY MW MH < <(menu)
  [[ "$MX $MY" == "$slow" ]] || fail "at $MX $MY, and with time at $slow"
  escape
  ends

  begin "without magnification 8 from the bar, over the middle of the icon"
  start "{$PINS, \"showRecents\": false, \"magnification\": false}"
  open_menu 0
  gap=$((H - 74 - MY - MH)) side=$((2 * X - 2 * MX - MW))
  ((gap >= 7 && gap <= 9)) || fail "$gap between the menu and the bar"
  ((side >= -3 && side <= 3)) || fail "it is at $MX, $MW wide, not over $X"
  escape
  ends
fi

if wanted close; then
  opens open red
  start "{$PINS, \"showRecents\": false}"

  begin "a press and a release on the same icon"
  over 0
  sleep 0.15
  pointer right-press
  over 60
  pointer right-release
  sleep 0.4
  [[ $(menus) == 0 ]] || fail "it opened"
  pointer right-press
  sleep 0.2
  [[ $(menus) == 0 ]] || fail "it opened before the release"
  pointer right-release
  expect 1 menus
  AT=60
  escape

  begin "another key is not for the menu"
  open_menu 0
  if [[ $KIND == kwin ]]; then
    pointer key 30
    sleep 0.3
    [[ $(menu) != none ]] || fail "it closed: $(why)"
  fi
  escape
  # The keys are for the window again.
  expect red front

  begin "a click on its own icon closes it, and does nothing else"
  open_menu 0
  closing
  over 0
  left
  closes "a click on the dock"
  sleep 0.5
  [[ $(front) == red && $(names) == red ]] || fail "in front: $(front); open: $(names)"

  begin "a right click on its own icon too"
  open_menu 0
  closing
  before=$(menus)
  over 0
  right
  closes "a click on the dock"
  sleep 0.4
  [[ $(menus) == "$before" ]] || fail "another one opened"

  begin "a right click on another icon opens the menu of that"
  open_menu 0
  first=$MX
  open_menu 60
  ((MX > first + 30)) || fail "it is at $MX, the first one was at $first"

  # The icons slide away under the pointer once the dock no longer stands still.
  begin "also of one that is far away, with a hand that takes its time"
  ends
  X=$((W / 2 - 90))
  start '{"pinned": ["red.desktop", "yellow.desktop", "blue.desktop", "green.desktop"], "showRecents": false}'
  for pair in "0 180" "180 0" "60 180" "120 0"; do
    from=${pair% *} to=${pair#* }
    open_menu "$from"
    before=$(menus)
    pointer move $((X + (from + to) / 2)) $((H - 41))
    pointer move $((X + to)) $((H - 41))
    sleep 0.15
    pointer right-press
    sleep 0.1
    pointer move $((X + to + 1)) $((H - 41))
    pointer right-release
    expect $((before + 1)) menus
    AT=$to
    escape
    away
    rests
  done
  ends
  X=$((W / 2 - 30))
  start "{$PINS, \"showRecents\": false}"
  open_menu 60

  begin "a click on another icon only closes it"
  closing
  over 0
  left
  closes "a click on the dock"
  sleep 0.5
  [[ $(names) == red && $(starts) == 0 ]] || fail "something started: $(names)"
  # It would be minimized otherwise.
  [[ $(front) == red ]] || fail "in front: $(front)"

  begin "a click that is not on one row does nothing"
  open_menu 0
  # On the line, down on one row and up on another, and with another button.
  point_at_row 0
  pointer move $((MX + 60)) $((MY + 5 + 24 + 5))
  left
  point_at_row 0
  pointer press
  point_at_row 1
  pointer release
  point_at_row 0
  right
  sleep 0.4
  [[ $(menu) != none && $(starts) == 0 ]] || fail "it closed: $(why)"
  [[ $(saved pinned) == "red yellow" ]] || fail "pinned: $(saved pinned)"

  begin "at rest with an open menu"
  rests
  expect_idle

  begin "the row under the pointer is another picture, and only once"
  attached() { grep -cE -- '-> wl_surface[@#][0-9]+\.attach\(' "$WORK/dock.log"; }
  before=$(attached)
  point_at_row 1
  sleep 0.3
  [[ $(attached) == $((before + 1)) ]] || fail "$(($(attached) - before)) pictures for one row"
  pointer move $((MX + 80)) $((MY + 17 + 24 + 3))
  sleep 0.3
  [[ $(attached) == $((before + 1)) ]] || fail "$(($(attached) - before)) pictures for the same row"
  escape

  begin "the dock comes to rest after it"
  away
  rests
  expect_idle

  begin "many menus leave nothing behind"
  round() {
    local _
    for _ in {1..12}; do
      open_menu 0
      escape
    done
    away
    rests
  }
  round
  read -r old_private old_shm old_files old_threads < <(held)
  round
  read -r private shm files threads < <(held)
  ((private <= old_private + 400 && shm <= old_shm && files <= old_files && threads <= old_threads)) ||
    fail "$private $shm KiB, $files files, $threads threads; before $old_private $old_shm $old_files $old_threads"
  ends
  tell "close red"
fi

if wanted hide; then
  # Where the dock takes the pointer: a hidden one only has a line at the edge.
  is_away() {
    python3 - "$WORK/dock.log" <<'PY'
import re, sys
# The blur has regions too, and labels have an empty one.
regions, last = {}, ""
for line in open(sys.argv[1], errors="replace"):
    if match := re.search(r"create_region\(wl_region[@#](\d+)", line):
        regions.pop(match[1], None)
    elif match := re.search(r"wl_region[@#](\d+)\.add\(([^)]*)", line):
        regions[match[1]] = match[2].replace(",", "")
    elif match := re.search(r"set_input_region\(wl_region[@#](\d+)", line):
        last = regions.get(match[1], last)
sys.exit(not re.search(r" [26]$", last))
PY
  }
  is_out() { ! is_away; }
  come() {
    pointer move "$X" $((H - 1))
    eventually is_out || fail "it does not come"
    sleep 0.5
  }

  begin "a dock that hides stays while its menu is open"
  start "{$PINS, \"showRecents\": false, \"autoHide\": true}"
  away
  eventually is_away || fail "it does not hide"
  come
  open_menu 0
  point_at_row 0
  sleep 1.5
  is_out || fail "it went with an open menu"
  away
  sleep 1.5
  is_out || fail "it went with an open menu"

  begin "and goes when the menu has closed"
  closing
  left
  closes "$OUTSIDE"
  eventually is_away || fail "it stays"

  begin "but not while the pointer is on it"
  come
  open_menu 0
  escape
  sleep 1.5
  is_out || fail "it went under the pointer"
  away
  eventually is_away || fail "it stays"

  begin "hidden it costs nothing"
  rests
  expect_idle
  ends
fi

if wanted gone; then
  # With a line and blue after the two pins, which are 36 further to the left.
  opens open blue
  X=$((W / 2 - 66))
  start "{$PINS, \"showRecents\": false}"

  begin "the app of the menu goes away"
  open_menu 132
  closing
  tell "close blue"
  # KWin also closes it, as another window gets the keyboard.
  expect $((BEFORE + 1)) closed
  expect none menu

  begin "another app comes, and the icon moves"
  X=$((W / 2 - 30))
  away
  rests
  open_menu 0
  closing
  opens open blue
  expect $((BEFORE + 1)) closed
  expect none menu

  begin "one more window of an app is nothing to the menu"
  X=$((W / 2 - 66))
  away
  rests
  open_menu 0
  opens open blue r2
  sleep 0.4
  [[ $(menu) != none ]] || fail "it closed: $(why)"

  if [[ $OF == 1 ]]; then
    begin "the icons move on a surface that is as long as the screen already"
    ends
    # In front, so that KWin leaves the menu alone when blue goes.
    opens open red
    activate red
    many=$(printf ', "%s.desktop"' {0..16})
    start "{\"pinned\": [\"red.desktop\", \"yellow.desktop\"$many], \"showRecents\": false}"
    # 19 icons are 1146 long, and blue with its line makes that 1243.
    X=$((W / 2 - 621 + 33))
    open_menu 0
    before=$(width)
    closing
    tell "close blue" "close r2"
    closes "its icon has moved"
    [[ $(width) == "$before" ]] || fail "the surface has changed: $before, $(width)"
    ends
    tell "close red"
    opens open blue
    X=$((W / 2 - 66))
    start "{$PINS, \"showRecents\": false}"
    open_menu 0
  fi

  begin "the dock ends with an open menu"
  ends
  expect none menu

  begin "menus while windows come and go"
  start "{$PINS, \"showRecents\": false}"
  tell "cycle green 20"
  for _ in {1..8}; do
    over 0
    right
    sleep 0.05
  done
  sleep 1
  alive || fail "the dock is gone"
  pointer move $((W / 2)) 20
  left
  expect none menu

  if [[ $KIND == sway ]] || command -v kscreen-doctor >/dev/null; then
    begin "the output gets another scale"
    away
    rests
    open_menu 0
    closing
    scale=1.25
    [[ $OF == 1 ]] || scale=1
    if [[ $KIND == sway ]]; then
      ipc output "$FIRST" scale "$scale" >/dev/null
    else
      isolated "${OWN_HOME[@]}" DBUS_SESSION_BUS_ADDRESS="$BUS" WAYLAND_DISPLAY="$DISPLAY_SOCKET" \
        kscreen-doctor "output.Virtual-0.scale.$scale" >"$WORK/kscreen.log" 2>&1 || true
    fi
    expect $((BEFORE + 1)) closed
    expect none menu
  else
    echo "not tested: another scale, there is no kscreen-doctor" >&2
  fi
  ends
fi

if wanted rows; then
  X=$((W / 2 - 30))
  start "{$PINS}"

  begin "Open starts an app, whose window comes to the front"
  open_menu 0
  choose 0
  expect red1 front
  [[ $(cat "$STARTS") == "red token:yes" ]] || grep -q "no activation token in time" "$LOG" ||
    fail "started as: $(cat "$STARTS")"

  begin "New Window opens one more, in front of another app"
  opens open yellow
  activate yellow
  rests
  open_menu 0
  ((MH > 90)) || fail "an open app has $MH"
  # After the title of its window. The hand may slip along the row.
  closing
  point_at_row 1 1
  pointer press
  pointer move $((MX + 80)) $((MY + 52))
  pointer release
  closes "a row is chosen"
  expect red2 front

  begin "Quit closes all windows of the app, also those on another desktop"
  opens open red r2
  send_away r2
  expect "r2 red1 red2 yellow" names
  rests
  open_menu 0
  # After three titles, New Window and Keep in Dock.
  choose 5 2
  expect yellow names

  begin "Keep in Dock takes a pinned app out, and is saved"
  rests
  open_menu 0
  ((MH < 70)) || fail "a closed app has $MH"
  choose 1
  expect yellow saved pinned

  begin "an open app stays when it is taken out, and is put back"
  # It is alone.
  X=$((W / 2))
  away
  rests
  open_menu 0
  choose 2 1
  expect "" saved pinned
  away
  rests
  open_menu 0
  ((MH > 90)) || fail "an open app has $MH"
  choose 2 1
  expect yellow saved pinned
  expect yellow names

  begin "Remove from Dock takes away an app that was open last"
  opens open blue
  # The dock has seen it.
  expect 2 icons_shown
  tell "close blue"
  expect yellow names
  # It is saved with the next change at the latest.
  away
  rests
  # Yellow, a line, and blue: each half of 36 + 60 + 1.
  X=$((W / 2 + 36))
  open_menu 0
  ((MH > 80 && MH < 87)) || fail "a last used app has $MH"
  choose 2
  expect "" saved recent

  begin "a window of no app has only its title and Quit"
  opens open nobody
  away
  rests
  open_menu 0
  ((MH >= 69 && MH <= 72)) || fail "it has $MH"
  choose 1 1
  expect yellow names
  ends

  begin "New Window asks for one, if the app would only come to the front"
  rm -f "$WORK/opened-blue"
  tell "close yellow1"
  tell "close yellow"
  expect "" names
  start '{"pinned": ["blue.desktop"], "showRecents": false}'
  X=$((W / 2))
  over 0
  left
  blues() { names | tr ' ' '\n' | grep -c blue || true; }
  expect 1 blues
  rests
  open_menu 0
  choose 1 1
  expect 2 blues
  # And so does the middle button.
  rests
  over 0
  pointer middle-press
  pointer middle-release
  expect 3 blues
  ends
fi

titled() { count "titles ready: $1 of $1,"; }
# What the compositor has left of a menu with this many titles and three rows
# more: how many titles have room, and how far the first one is moved down.
room() {
  LEFT=$1
  while ((LEFT && 10 + 24 * LEFT + 11 + 48 + 11 + 24 > MH)); do LEFT=$((LEFT - 1)); done
  DOWN=$(((MH - (LEFT ? 11 : 0) - 93 - 24 * LEFT) / 2))
}
if wanted titles; then
  opens open yellow
  opens open red
  opens open red r2
  # The rows of red and r2. Sway tells a new dock of the last window first, and
  # not that one is a dialog.
  RED=0 R2=1
  if [[ $KIND == sway ]]; then
    RED=1 R2=0
  else
    opens dialog red r3 r2
  fi
  start "{$PINS, \"showRecents\": false}"

  begin "a row for each window, but none for a dialog"
  open_menu 0
  # Two windows, New Window, Keep in Dock and Quit.
  ((MH >= 152 && MH <= 156)) || fail "it is $MH high"
  expect 1 titled 2
  choose $RED
  expect red front

  begin "one that is minimized or on another desktop comes too"
  if [[ $KIND == kwin ]]; then
    script "$(window r3).minimized = true; $(window r2).minimized = true;"
    expect true print "$(window r2).minimized"
    open_menu 0
    choose $R2
    expect false print "$(window r2).minimized"
  fi
  send_away red
  rests
  open_menu 0
  choose $RED
  expect red front
  first_desktop
  rests

  begin "titles in any script, long, and without anything to see"
  [[ $KIND == sway ]] || tell "close r3"
  tell "title red مرحبا بالعالم secret" "title r2 😀 secret 文書 $(printf 'long %.0s' {1..60})"
  opens open red r4
  tell "title r4 "
  rests
  before=$(titled 2)
  open_menu 0
  ((MH >= 152 && MH <= 156)) || fail "it is $MH high"
  expect $((before + 1)) titled 2
  ((MW >= 344 && MW <= 348)) || fail "it is $MW wide"

  begin "a window that closes while the menu is open"
  tell "close red"
  sleep 0.3
  [[ $(menu) != none ]] || fail "it closed: $(why)"
  before=$(front)
  choose $RED
  sleep 0.3
  alive || fail "the dock is gone"
  [[ $(front) == "$before" ]] || fail "in front: $(front)"
  tell "close r2" "close r4"

  begin "thirty windows: twelve titles, and all commands on the screen"
  for n in {10..39}; do tell "open red red$n"; done
  thirty() { [[ $(names | tr ' ' '\n' | grep -cE '^red[0-9]+$') == 30 ]]; }
  eventually thirty || fail "there are $(names)"
  away
  rests
  open_menu 0
  ((MY >= 0 && MY + MH <= H)) || fail "it is at $MY, $MH high"
  room 12
  echo "  $LEFT titles have room"
  [[ $OF != 1 && $LEFT != 0 || $LEFT == 12 ]] || fail "$LEFT titles in $MH"
  MY=$((MY + DOWN))
  choose $((LEFT - 1))
  expect "red$((9 + LEFT))" front
  open_menu 0
  MY=$((MY + DOWN))
  choose $((LEFT + 2)) 2
  expect yellow names

  begin "titles leave nothing behind"
  opens open red
  opens open red r2
  round() {
    local n
    for n in {1..10}; do
      tell "title r2 another secret $n $1"
      open_menu 0
      expect "$n" titled_since "$2"
      escape
    done
    away
    rests
  }
  titled_since() { echo $(($(titled 2) - $1)); }
  round a "$(titled 2)"
  read -r old_private old_shm old_files old_threads < <(held)
  round b "$(titled 2)"
  read -r private shm files threads < <(held)
  ((private <= old_private + 400 && shm <= old_shm && files <= old_files && threads <= old_threads)) ||
    fail "$private $shm KiB, $files files, $threads threads; before $old_private $old_shm $old_files $old_threads"
  expect_idle
  ends
fi

if wanted groups; then
  X=$((W / 2 - 30))
  GROUP='{"id": "muelle:group:1", "apps": ["red.desktop", "gone.desktop", "blue.desktop"]}'
  begin "a group with more apps than have room is above the dock, and stays"
  for ((number = 0; number < 40; number++)); do
    printf '%s\n' '[Desktop Entry]' Type=Application "Name=Many $number" Exec=true \
      >"$DATA/applications/many$number.desktop"
  done
  many=$(python3 -c 'print(", ".join(f"\"many{n}.desktop\"" for n in range(40)))')
  start "{\"pinned\": [\"yellow.desktop\", \"muelle:group:2\"], \"groups\": [{\"id\": \"muelle:group:2\", \"apps\": [$many]}], \"showRecents\": false}"
  open_menu 60
  # An icon that has grown is no higher than this.
  ((MY >= 0 && MY + MH <= H - 60 && MH > H / 2)) || fail "it is at $MY, and $MH high"
  sleep 0.5
  [[ $(menu) != none ]] || fail "it has closed: $(why)"
  escape
  rm "$DATA"/applications/many*.desktop
  ends

  start "{\"pinned\": [\"yellow.desktop\", \"muelle:group:1\"], \"groups\": [$GROUP], \"showRecents\": false}"

  begin "a row of a group starts its app"
  open_menu 60
  # Two apps, a line, and Ungroup.
  ((MH >= 93 && MH <= 96)) || fail "it is $MH high"
  choose 1
  expect blue1 front
  [[ $(cat "$STARTS") == "blue token:yes" ]] || grep -q "no activation token in time" "$LOG" ||
    fail "started as: $(cat "$STARTS")"

  # The middle of an icon of the fan: the second one is the last, and bends.
  fan() { # number
    local x=$((MX + 266 + 29 * $1)) y=$((MY + MH - 30 - 62 * $1))
    pointer move $((x - 2)) "$y"
    pointer move "$x" "$y"
  }
  unfold() {
    local before
    before=$(menus) AT=60
    over 60
    left
    expect $((before + 1)) menus
    read -r MX MY MW MH < <(menu)
    # Two apps, and what is around them.
    ((MW >= 341 && MW <= 345 && MH >= 128 && MH <= 132)) || fail "it is $MW x $MH"
  }

  begin "the left button unfolds it, and closes it again"
  away
  rests
  unfold
  # The icon has grown, and moved with that.
  ((MX + 266 >= X + 57 && MX + 266 <= X + 75)) || fail "it is at $MX, not above $((X + 60))"
  closing
  over 60
  left
  closes "a click on the dock"
  sleep 0.5
  before=$(menus)
  unfold
  [[ $(menus) == $((before + 1)) ]] || fail "it opened again"
  escape

  begin "a click between the apps is one beside it"
  away
  rests
  unfold
  closing
  pointer move $((MX + 20)) $((MY + 10))
  left
  closes "$OUTSIDE"

  begin "it comes to rest once it is unfolded"
  away
  rests
  unfold
  sleep 0.5
  expect_idle

  begin "an app of it opens and closes meanwhile, and one is installed and removed"
  # How often the popup was drawn.
  popup_drawn() {
    local surface
    surface=$(grep -oE 'get_xdg_surface\([^,]*, wl_surface[@#][0-9]+' "$WORK/dock.log" |
      tail -n 1 | grep -oE '[0-9]+$')
    grep -cE -- "-> wl_surface[@#]$surface\.attach\(wl_buffer" "$WORK/dock.log" || true
  }
  more_drawn() { (($(popup_drawn) > before)); }
  before=$(popup_drawn)
  opens open red
  eventually more_drawn || fail "its dot does not come"
  sleep 0.3
  before=$(popup_drawn)
  tell "close red"
  eventually more_drawn || fail "its dot does not go"
  closing
  [[ $(menu) != none ]] || fail "it has closed: $(why)"
  app gone '#0ff'
  closes "its rows have changed"
  away
  rests
  before=$(menus) AT=60
  over 60
  left
  expect $((before + 1)) menus
  closing
  rm "$DATA/applications/gone.desktop"
  closes "its rows have changed"

  begin "a pointer that comes to a row and stays there is on it"
  : >"$STARTS"
  away
  rests
  open_menu 60
  closing
  pointer move $((MX + 60)) $((MY + 17))
  left
  closes "a row is chosen"
  expect red1 front
  away
  rests
  unfold

  begin "a click on one of its apps"
  escape
  opens open yellow
  activate yellow
  rests
  unfold
  fan 1
  left
  expect blue1 front
  [[ $(starts) == 1 ]] || fail "it was started again"

  begin "or brings its window to the front"
  activate yellow
  rests
  open_menu 60
  choose 1
  expect blue1 front
  [[ $(starts) == 1 ]] || fail "it was started again"

  begin "Ungroup has its apps in its place, and is saved"
  away
  rests
  open_menu 60
  choose 2 1
  expect "yellow red gone blue" saved pinned
  [[ $(python3 -c 'import json, sys; print(len(json.load(open(sys.argv[1]))["groups"]))' "$WORK/home/muelle/config.json") == 0 ]] ||
    fail "the group is still in the settings"
  away
  # As wide as with three. What was loaded last says less: one is gone since.
  dock_width() { grep "dock redrawn" "$LOG" | tail -n 1 | sed -E 's/.*; ([0-9]+)x.*/\1/'; }
  expect 384 dock_width
  [[ $KIND == kwin ]] || expect "yellow. red. blue." dock
  ends

  begin "beside a dock on a side it is a grid"
  EDGE=left
  start "{\"pinned\": [\"yellow.desktop\", \"muelle:group:1\"], \"groups\": [$GROUP], \"showRecents\": false, \"dockPosition\": \"left\"}"
  activate yellow
  before=$(menus) AT=60
  over 60
  left
  expect $((before + 1)) menus
  read -r MX MY MW MH < <(menu)
  # Two cells in a row.
  ((MW >= 216 && MW <= 220 && MH >= 116 && MH <= 120)) || fail "it is $MW x $MH"
  ((MX > 65 && MX < 150 && MY >= 0 && MY + MH <= H)) || fail "it is at $MX $MY"
  # On its plate, but on none of its apps: nothing happens.
  before=$(closed)
  pointer move $((MX + 6)) $((MY + 40))
  pointer move $((MX + 8)) $((MY + 44))
  left
  sleep 0.5
  [[ $(closed) == "$before" ]] || fail "a click on its edge closed it: $(why)"
  pointer move $((MX + 150)) $((MY + 40))
  pointer move $((MX + 154)) $((MY + 44))
  left
  expect blue1 front
  EDGE=bottom
  ends
fi

if [[ $KIND == sway ]] && wanted screens; then
  X=$((W / 2 - 30))
  ONE=$FIRST
  ipc create_output >/dev/null
  expect 2 eval 'outputs | wc -w'
  TWO=$(outputs | tr ' ' '\n' | grep -vx "$ONE")
  ipc output "$TWO" mode 1280x720 scale "$OF" >/dev/null
  ipc output "$ONE" position 0 0 >/dev/null
  ipc output "$TWO" position "$W" 0 >/dev/null
  pointer size $((2 * W)) "$H"
  ipc focus output "$ONE" >/dev/null

  begin "a click on a screen without a dock closes the menu"
  start "{$PINS, \"showRecents\": false}"
  open_menu 0
  closing
  pointer move $((W + W / 2)) $((H / 2))
  left
  closes "a click outside"

  begin "and at every edge of its own"
  for place in "0 0" "$((W - 1)) 0" "0 $((H - 1))" "$((W - 1)) $((H - 1))"; do
    open_menu 0
    closing
    # shellcheck disable=SC2086 # two numbers
    pointer move $place
    left
    closes "a click outside"
  done
  ends

  begin "a right click on the dock of another screen opens the menu there"
  rm -f "$WORK/dock.log"
  start_dock "{$PINS, \"showRecents\": false, \"dockAllDisplays\": true}"
  expect 2 shown
  rests
  for to in "$W" 0; do
    open_menu $((W - to))
    open_menu "$to"
    # On the other icon there, too.
    open_menu $((to + 60))
  done

  begin "the dock of another screen gets shorter, or that screen larger"
  ends
  rm -f "$WORK/dock.log"
  ipc focus output "$TWO" >/dev/null
  opens open blue
  start_dock "{$PINS, \"showRecents\": false, \"dockAllDisplays\": true, \"dockApps\": \"display\"}"
  expect 2 shown
  rests
  open_menu 0
  closing
  tell "close blue"
  closes "another dock has changed"
  rests
  open_menu 0
  closing
  ipc output "$TWO" mode 1600x900 >/dev/null
  closes "the screens have changed"
  ipc output "$TWO" mode 1280x720 >/dev/null
  rests

  # The dock there may go before the screen.
  gone_with_it() {
    expect $((BEFORE + 1)) closed
    [[ $(why) == "a screen is gone" || $(why) == "the screens have changed" ]] || fail "closed: $(why)"
    expect none menu
  }

  begin "a screen comes or goes, and the menu goes"
  open_menu 0
  closing
  ipc create_output >/dev/null
  closes "the screens have changed"
  THREE=$(outputs | tr ' ' '\n' | grep -vxE "$ONE|$TWO")
  expect 3 shown
  ipc output "$THREE" position $((2 * W)) 0 >/dev/null
  pointer size $((3 * W)) "$H"
  rests
  open_menu 0
  closing
  remove_output "$THREE"
  gone_with_it
  pointer size $((2 * W)) "$H"
  rests
  open_menu 0
  closing
  remove_output "$TWO"
  gone_with_it
  pointer size "$W" "$H"
  rests
  open_menu 0
  escape
  ends
fi

echo "$CASES cases passed"
