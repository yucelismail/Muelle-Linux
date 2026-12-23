#!/usr/bin/env bash
# Opens and closes windows next to the built Linux dock and looks at what it
# shows for them, in a compositor of its own without a screen.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   scripts/linux/test-live.sh         # in Sway, on the screen
#   scripts/linux/test-live.sh kwin    # in KWin, if it is installed: it gives
#                                      # no pictures, so only from the log
#
# Environment: ROUNDS (how often 50 apps come and go in the check for leaks,
# 5), IDLE (seconds in which nothing may happen, 3) and that of harness.sh.
# Needs Xwayland for one of the cases.
set -euo pipefail

# shellcheck source=scripts/linux/harness.sh
source "$(dirname "${BASH_SOURCE[0]}")/harness.sh"
# shellcheck source=scripts/linux/pointer.sh
source scripts/linux/pointer.sh

KIND=${1:-sway} ROUNDS=${ROUNDS:-5} IDLE=${IDLE:-3}
[[ $KIND == sway || $KIND == kwin ]] || {
  echo "usage: scripts/linux/test-live.sh [sway|kwin]" >&2
  exit 2
}
CLIENT=$(realpath -m -- "${CARGO_TARGET_DIR:-target}/debug/examples/client")
[[ -x $CLIENT ]] || {
  echo "no program at $CLIENT; run: cargo build -p muelle-wayland --example client" >&2
  exit 1
}

# The real drawing, with an icon of one color for each app.
PLAIN=()
DATA=$WORK/home
mkdir -p "$DATA/icons/hicolor/48"
printf '%s\n' '[Icon Theme]' Name=hicolor Directories=48 '[48]' Size=48 Type=Scalable \
  MinSize=1 MaxSize=512 >"$DATA/icons/hicolor/index.theme"
app() { # name, color, more lines
  echo "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"48\" height=\"48\"><rect width=\"48\" height=\"48\" fill=\"$2\"/></svg>" \
    >"$DATA/icons/hicolor/48/$1.svg"
  printf '%s\n' '[Desktop Entry]' Type=Application "Name=$1" Exec=true "Icon=$1" "${@:3}" \
    >"$DATA/applications/$1.desktop"
}
app red '#f00'
app yellow '#ff0'
app blue '#00f'
app green '#0f0' StartupWMClass=GreenClass
# What a window without an app gets.
app application-x-executable '#f0f'
rm "$DATA/applications/application-x-executable.desktop"
for ((number = 0; number < 100 || number < 50 * ROUNDS; number++)); do app "many$number" '#0ff'; done

# What the dock shows, from left to right: colors, `.` after one with a dot,
# and `|` for a separator.
dock() {
  picture screen || {
    echo "no picture"
    return
  }
  python3 - "$WORK/screen.ppm" "${SCALE:-1}" <<'PY'
import re, sys
data = open(sys.argv[1], "rb").read()
scale = float(sys.argv[2])
header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
width, height = int(header[1]), int(header[2])
pixels = data[header.end():]
names = {b"\xff\0\0": "red", b"\xff\xff\0": "yellow", b"\0\0\xff": "blue", b"\0\xff\0": "green",
         b"\xff\0\xff": "program", b"\0\xff\xff": "many", b"\x8e\x8e\x93": "gray"}
def pixel(x, y):
    return pixels[(y * width + x) * 3:(y * width + x) * 3 + 3]
def icons(y):
    found, start = [], 0
    for x in range(1, width + 1):
        if x == width or pixel(x, y) != pixel(start, y):
            if pixel(start, y) in names and x - start >= 5:
                found.append((names[pixel(start, y)], start, x))
            start = x
    return found
# A row through the middle of the icons: the bar is 8 from the edge, the dots
# have 9 and the padding is as wide as the rest of its 66.
line = max(range(height - int(75 * scale), height - int(16 * scale)), key=lambda y: len(icons(y)))
row = icons(line)
if not row:
    sys.exit(print("none"))
middle = (row[0][1] + row[0][2]) // 2
top = bottom = line
while pixel(middle, bottom) in names:
    bottom += 1
while pixel(middle, top) in names:
    top -= 1
# A separator is shorter than an icon.
line = (top + bottom) // 2
words, end = [], None
for name, left, right in row:
    if end is not None and any(
        max(abs(a - b) for a, b in zip(pixel(x, line), pixel(end + 1, line))) > 12 for x in range(end + 2, left - 2)
    ):
        words.append("|")
    # Not as far to the side as the round corner of the bar.
    middle, beside, below = (left + right) // 2, (3 * left + right) // 4, range(bottom + 1, bottom + int(9 * scale))
    dot = any(max(abs(a - b) for a, b in zip(pixel(middle, y), pixel(beside, y))) > 60 for y in below)
    words.append(name + "." * dot)
    end = right
print(*words)
PY
}

tell() { # commands, each one argument
  local command
  for command in "$@"; do
    sent=$((sent + 1))
    echo "$command"
  done 1<>"$WORK/client.in"
  # shellcheck disable=SC2329 # called by eventually
  carried_out() { [[ $(grep -c '^done$' "$WORK/client.out") -ge $sent ]]; }
  eventually carried_out || fail "the windows did not follow: $*"
}

# The width of the bar's surface, as the dock last drew it.
width() { grep -oE '[0-9]+x[0-9]+ at' "$LOG" | tail -n 1 | cut -dx -f1; }
drawn() { grep -cE 'dock (shown|redrawn)' "$LOG" || true; }

# Until the dock has logged nothing for this long: then all pictures have come.
quiet_for() { # seconds
  local before now
  before=$(wc -c <"$LOG")
  for _ in {1..40}; do
    sleep "$1"
    now=$(wc -c <"$LOG")
    [[ $now == "$before" ]] && return
    before=$now
  done
  fail "the dock does not come to rest"
}

# A second after the last picture the dock lets go of sizes it no longer uses.
rests() { quiet_for 1.8; }

# For a hundred processes one after the other.
eventually_slowly() { eventually "$@" || eventually "$@" || eventually "$@"; }

# Nothing moves any more, and what was new has its label.
still() {
  quiet_for 0.8
  # shellcheck disable=SC2329 # called by eventually
  stays() { picture still && sleep 0.3 && same_as still; }
  eventually stays || fail "the dock does not stand still"
}

in_order() { # apps, each of whose windows is on the screen before the next one
  local app
  for app in "$@"; do
    tell "open $app"
    # shellcheck disable=SC2329 # called by eventually
    is_open() { ipc -t get_tree | grep -q "\"app_id\": \"$app\""; }
    eventually is_open || fail "there is no window of $app"
  done
}

pins() { # names
  python3 -c '
import json, sys
print(json.dumps({"pinned": [name + ".desktop" for name in sys.argv[1:]]}))' "$@"
}

printf '%s\n' '#!/bin/sh' "echo \"\$DISPLAY \$XAUTHORITY\" >$WORK/display" >"$WORK/tell-display"
chmod +x "$WORK/tell-display"
if [[ $KIND == kwin ]]; then
  isolated_bg "${OWN_HOME[@]}" KWIN_WAYLAND_NO_PERMISSION_CHECKS=1 kwin_wayland --virtual --no-lockscreen \
    --socket muelle-kwin --width 1280 --height 720 --xwayland "$WORK/tell-display" >"$WORK/sway.log" 2>&1
  eventually test -S "$ISO_RUNTIME/muelle-kwin" || {
    echo "KWin did not start" >&2
    exit 1
  }
  DISPLAY_SOCKET=$ISO_RUNTIME/muelle-kwin
else
  invisible_cursor "$DATA/icons"
  XWAYLAND=enable
  start_sway "$WORK" "${OWN_HOME[@]:1}" "${HEADLESS[@]}" XCURSOR_PATH="$DATA/icons" XCURSOR_THEME=default
  FIRST=$(outputs) W=1280 H=720
  start_pointer "$WORK" $W $H
  away
fi

mkfifo "$WORK/client.in"
# shellcheck disable=SC2016 # expanded by that shell
isolated_bg env WAYLAND_DISPLAY="$DISPLAY_SOCKET" \
  sh -c 'exec "$1" <>"$2.in" >"$2.out" 2>&1' sh "$CLIENT" "$WORK/client"
WINDOWS=$ISO_LAST sent=0
eventually test -e "$WORK/client.out"

# With pictures it is `dock` that is compared. Without, the length of the bar:
# each icon has 48 and 12 between them, a separator 1 instead of 48. Around it
# are padding, shadow and growth, which the first dock tells.
shows() { # what `dock` prints
  if [[ $KIND == sway ]]; then
    expect "$1" dock
    return
  fi
  local icons separators
  icons=$(tr ' ' '\n' <<<"$1" | grep -cv '|')
  separators=$(tr ' ' '\n' <<<"$1" | grep -c '|' || true)
  expect $((REST + 60 * icons + LINE * separators)) width
}
if [[ $KIND == kwin ]]; then
  start_dock "$(pins red)"
  expect 1 shown
  one=$(width)
  stop_dock
  start_dock "$(pins red yellow)"
  expect 1 shown
  [[ $(width) == $((one + 60)) ]] || fail "an icon more is not 60 more: $one, $(width)"
  stop_dock
  settings_with_line=$(python3 -c 'import json; print(json.dumps({"pinned": ["red.desktop", "muelle:separator:1", "yellow.desktop"]}))')
  start_dock "$settings_with_line"
  expect 1 shown
  LINE=$(($(width) - one - 60)) REST=$((one - 60))
  stop_dock
fi

begin "windows from before have their place and their dot"
tell "open blue" "open red"
start_dock "$(pins red yellow)"
shows "red. yellow | blue."
grep -q '^.*installed apps: ' "$LOG" || fail "the apps were not read"

begin "one more window of an open app changes nothing"
quiet_for 0.6
before=$(drawn)
of_blue() { # how many windows
  [[ $KIND == kwin || $(ipc -t get_tree | grep -c '"app_id": "blue"') == "$1" ]]
}
tell "open blue"
eventually of_blue 2 || fail "there is no second window"
sleep 0.5
shows "red. yellow | blue."
# Of a program with two windows one may go.
tell "close blue"
eventually of_blue 1 || fail "the second window stays"
sleep 0.5
shows "red. yellow | blue."
[[ $(drawn) == "$before" ]] || fail "$(($(drawn) - before)) drawings"

begin "a pinned app gets its dot, and only that is new"
tell "open yellow"
if [[ $KIND == sway ]]; then shows "red. yellow. | blue."; else expect $((before + 1)) drawn; fi

begin "a window of no app is shown all the same, and is not remembered"
tell "open odd"
shows "red. yellow. | blue. program."
tell "close odd"
shows "red. yellow. | blue."

begin "closed apps stay as the last used ones, without a dot"
tell "close blue" "close yellow"
shows "red. yellow | blue"
tell "open green"
shows "red. yellow | green. | blue"
tell "open blue"
shows "red. yellow | green. blue."
# In two rounds: what is closed in one keeps its order.
tell "close blue"
shows "red. yellow | green. | blue"
tell "close green"

begin "an app ID that comes late"
tell "open what"
shows "red. yellow | program. | green blue"
tell "rename what green"
if [[ $KIND == sway && $(sway --version) =~ \ 1\.[0-9]($|[^0-9]) ]]; then
  echo "  left out: before 1.10 Sway tells docks only the first one"
  sleep 0.5
  shows "red. yellow | program. | green blue"
else
  shows "red. yellow | green. | blue"
fi
tell "close green"
shows "red. yellow | green blue"

begin "a window of X11 is found by its class"
if command -v Xwayland >/dev/null; then
  # Both compositors tell it to their children.
  if [[ $KIND == sway ]]; then ipc exec "$WORK/tell-display" >/dev/null; fi
  eventually test -s "$WORK/display" || fail "the compositor has no Xwayland"
  read -r X COOKIE <"$WORK/display"
  isolated_bg env DISPLAY="$X" ${COOKIE:+XAUTHORITY="$COOKIE"} python3 scripts/linux/x11-window.py GreenClass \
    >"$WORK/x11.log" 2>&1
  X11=$ISO_LAST
  eventually grep -q '^mapped$' "$WORK/x11.log" || {
    cat "$WORK/x11.log" >&2
    fail "the window of X11 did not come"
  }
  shows "red. yellow | green. | blue"
  kill "$X11"
  shows "red. yellow | green blue"
else
  echo "  left out: Xwayland is not installed"
fi

if [[ $KIND == sway ]]; then
  begin "the pointer rests on the dock while apps come and go"
  # In the middle, where the bar stays below it.
  still
  picture before
  pointer move 640 680
  still
  differs_from before || fail "nothing is larger under the pointer"
  same_when_it_comes_again() { # what the dock shows
    still
    picture rests
    away
    shows "$1"
    pointer move 640 680
    still
    same_as rests || { cp "$WORK/rests.ppm" "$WORK/now.ppm" ${LOGS:+"$LOGS"} && false; } || fail "it looks different once the pointer comes again"
  }
  tell "open odd"
  same_when_it_comes_again "red. yellow | program. | green blue"
  tell "open blue" "close odd"
  same_when_it_comes_again "red. yellow | blue. | green"
  away
  # The end of the bar goes from under it.
  tell "open odd" "open odder" "open oddest"
  shows "red. yellow | blue. program. program. program. | green"
  still
  picture before
  pointer move 880 680
  still
  differs_from before || fail "nothing is larger under the pointer"
  tell "close odd" "close odder" "close oddest" "close blue"
  # No longer larger there either.
  still
  picture left
  away
  still
  same_as left || fail "it stays large although the pointer is no longer on it"
  shows "red. yellow | blue green"

  begin "dots at other scales"
  for SCALE in 1.25 2; do
    ipc output "$FIRST" mode "$(python3 -c "print('%dx%d' % ($W * $SCALE, $H * $SCALE))")" scale "$SCALE" >/dev/null
    shows "red. yellow | blue green"
    tell "open yellow"
    shows "red. yellow. | blue green"
    tell "close yellow"
    shows "red. yellow | blue green"
  done
  SCALE=1
  ipc output "$FIRST" mode "${W}x$H" scale 1 >/dev/null
fi
stop_dock

if [[ $KIND == sway ]]; then
  begin "the settings leave out dots, last used apps and the separator"
  # Sway tells first what came last.
  in_order yellow blue
  start_dock '{"pinned": ["red.desktop"], "recent": ["green.desktop"]}'
  shows "red. | blue. yellow. | green"
  stop_dock
  start_dock '{"pinned": ["red.desktop"], "recent": ["green.desktop"], "showIndicators": false, "showRecents": false, "separatePinned": false}'
  shows "red blue yellow"
  stop_dock
  tell "close yellow" "close blue"
fi

begin "with 100 apps open the bar fits, and then rests"
opens=() closes=()
for number in {0..99}; do opens+=("open many$number") closes+=("close many$number"); done
DOCK_ENV=(WAYLAND_DEBUG=1)
rm -f "$WORK/dock.log"
start_dock "$(pins red)"
expect 1 shown
tell "${opens[@]}"
eventually_slowly grep -q 'icons shown: 101 of 101' "$LOG" || fail "not all icons are there"
eventually grep -q 'labels ready: 101 of 101' "$LOG" || fail "not all names are there"
(($(width) <= 1280)) || fail "$(width) pixels of 1280"
if [[ $KIND == sway ]]; then expect 101 eval 'dock | tr " " "\n" | grep -c "\\."'; fi
rests
expect_idle
tell "${closes[@]}"
shows "red. | many many many"
rests
expect_idle
stop_dock
DOCK_ENV=()

begin "50 apps come and go $ROUNDS times: no memory is lost"
# Pages of a program that was just built count as changed by the only process
# that has it open, until they are on the disk.
sync
start_dock "$(pins red)"
expect 1 shown
kept=()
for ((round = 0; round < ROUNDS; round++)); do
  # Others each time: the same ones would hide that they are kept. Three of
  # the round before are still there as the last used ones.
  opens=() closes=() all=$((round == 0 ? 51 : 54))
  for ((number = 50 * round; number < 50 * round + 50; number++)); do
    opens+=("open many$number") closes+=("close many$number")
  done
  tell "${opens[@]}"
  eventually_slowly grep -q "icons shown: $all of $all" "$LOG" || fail "not all icons are there"
  eventually grep -q "labels ready: $all of $all" "$LOG" || fail "not all names are there"
  tell "${closes[@]}"
  shows "red. | many many many"
  rests
  read -r private _ files threads <<<"$(held)"
  kept+=("$private")
  [[ $threads == "${first_threads:=$threads}" && $files == "${first_files:=$files}" ]] ||
    fail "$threads threads and $files files, at first $first_threads and $first_files"
  rm -f "$LOG.seen"
  : >"$LOG"
done
echo "  KiB after each round: ${kept[*]}; $first_threads threads, $first_files files"
# The first round fills what is kept for later ones. After that it grows by
# some 100 KiB. A dock that kept the pictures and labels of closed apps grows
# by some 160 with each.
grown=$((kept[ROUNDS - 1] - kept[1]))
((grown <= 300)) || fail "$grown KiB more"
stop_dock
kill "$WINDOWS"

echo "$CASES cases passed ($KIND)"
