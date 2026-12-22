#!/usr/bin/env bash
# Moves a pointer over the built Linux dock in a headless Sway and looks at
# what magnification does: which icons grow and by how much, where it starts
# and ends, that the dock at rest is afterwards the same to the pixel, and
# that a pointer that stands still costs nothing.
#
# Usage, after `cargo build -p muelle-linux` (a debug build),
# `cargo build -p muelle-wayland --example pointer` and
# `cargo build -p muelle-desktop --example fake-portal`:
#   scripts/linux/test-hover.sh [grows] [changes] [lasts]     # default: all
#
# The parts may run at the same time. Environment: IDLE (seconds of each
# check at rest, 2), TIMES (how often the pointer comes and goes quickly in
# `lasts`, 1000) and that of harness.sh, bus.sh and pointer.sh.
set -euo pipefail

# shellcheck source=scripts/linux/harness.sh
source "$(dirname "${BASH_SOURCE[0]}")/harness.sh"
# shellcheck source=scripts/linux/pointer.sh
source scripts/linux/pointer.sh

IDLE=${IDLE:-2} TIMES=${TIMES:-1000}
[[ $TIMES =~ ^[1-9][0-9]*$ ]] || {
  echo "TIMES must be a whole number above 0" >&2
  exit 2
}
# The real drawing: the boxes that stand for icons are what grows.
PLAIN=()
W=1280 H=720
# Three icons of 48 px are a bar of 186x66, 8 px from the edge. Their centers
# along it:
FIRST_ICON=33 SECOND_ICON=93

pins() { # edge, more settings
  echo "{\"dockPosition\": \"$1\", \"pinned\": [\"a.desktop\", \"b.desktop\", \"c.desktop\"]${2:+, $2}}"
}

# From a place on the resting bar, along and across it (0 is the side that
# faces the screen), to one on the output.
at() { # edge, along, across
  case $1 in
    bottom) echo $(((W - 186) / 2 + $2)) $((H - 74 + $3)) ;;
    left) echo $((74 - $3)) $(((H - 186) / 2 + $2)) ;;
    right) echo $((W - 74 + $3)) $(((H - 186) / 2 + $2)) ;;
  esac
}

over() { # edge, along, across
  local place
  place=$(at "$@")
  # shellcheck disable=SC2086 # two numbers
  pointer move $place
}

# Far from every dock.
away() { pointer move $((W / 2)) 200; }

picture() { # name
  isolated env WAYLAND_DISPLAY="$DISPLAY_SOCKET" grim -t ppm -o "$FIRST" "$WORK/$1.ppm" 2>/dev/null
}

# How long the boxes are along the bar, in logical pixels.
icons() { # edge, scale
  picture screen || {
    echo "no picture"
    return
  }
  python3 - "$WORK/screen.ppm" "$@" <<'PY'
import re, sys
data = open(sys.argv[1], "rb").read()
header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
width, height = int(header[1]), int(header[2])
edge, scale = sys.argv[2], float(sys.argv[3])
pixels = data[header.end():]
# Through the middle of the icons at rest, away from their round corners.
near = 41 * scale
if edge == "bottom":
    places = [(x, int(height - near)) for x in range(width)]
else:
    x = int(near if edge == "left" else width - near)
    places = [(x, y) for y in range(height)]
lengths, last = [], False
for x, y in places:
    start = (y * width + x) * 3
    box = max(abs(a - b) for a, b in zip(pixels[start:start + 3], (0x8E, 0x8E, 0x93))) <= 1
    if box:
        if last:
            lengths[-1] += 1
        else:
            lengths.append(1)
    last = box
print(*(f"{length / scale:.1f}" for length in lengths))
PY
}

# Whether the icons have these sizes, up to the pixels at both ends that they
# cover in part.
grown() { # edge, scale, sizes
  local found
  found=$(icons "$1" "$2")
  python3 - "$2" "$found" "${@:3}" <<'PY'
import sys
scale, wanted = float(sys.argv[1]), [float(size) for size in sys.argv[3:]]
try:
    found = [float(size) for size in sys.argv[2].split()]
except ValueError:
    sys.exit(1)
sys.exit(not (len(found) == len(wanted) and
              all(-2.1 / scale <= a - b <= 0.6 / scale for a, b in zip(found, wanted))))
PY
}

expect_icons() { # edge, scale, sizes
  eventually grown "$@" || fail "icons: expected ${*:3}, got $(icons "$1" "$2")"
}

same_as() { # name of an earlier picture
  picture now && cmp -s "$WORK/now.ppm" "$WORK/$1.ppm"
}

# Not so if there is no picture.
differs_from() { # name of an earlier picture
  picture now && ! cmp -s "$WORK/now.ppm" "$WORK/$1.ppm"
}

expect_rest() { eventually same_as rest || fail "not the picture of the dock at rest"; }

# Buffers that were put on the screen.
drawings() { grep -cE -- '-> wl_surface@[0-9]+\.attach\(' "$WORK/dock.log" || true; }

expect_idle() {
  local before drawn
  # The last callback, after which nothing follows.
  sleep 0.5
  before=$(runs) drawn=$(drawings)
  [[ $before != "0 0" ]] || fail "the kernel does not count run times (schedstat)"
  sleep "$IDLE"
  [[ $before == "$(runs)" ]] || fail "the dock is busy: $before, then $(runs)"
  [[ $drawn == "$(drawings)" ]] || fail "the dock draws"
}

start() { # settings
  : >"$WORK/dock.log"
  away
  start_dock "$1"
  expect 1 shown
  picture rest
}

DOCK_DEBUG=(WAYLAND_DEBUG=client)

case_grows() {
  local edge scale
  for scale in 1 1.25 2; do
    ipc output "$FIRST" mode "$(python3 -c "print('%dx%d' % ($W * $scale, $H * $scale))")" scale "$scale" >/dev/null
    for edge in bottom left right; do
      begin "$edge at $scale: the icon under the pointer grows most, and all go back"
      start "$(pins "$edge")"
      expect_icons "$edge" "$scale" 48 48 48
      over "$edge" $SECOND_ICON 30
      expect_icons "$edge" "$scale" 69.5 77 69.5
      over "$edge" $FIRST_ICON 30
      expect_icons "$edge" "$scale" 77 69.5 55.5
      away
      expect_rest
      stop_dock
    done
  done
  ipc output "$FIRST" mode ${W}x$H scale 1 >/dev/null

  begin "a pointer that stands on the dock for $IDLE s costs nothing, nor does one that has left"
  start "$(pins bottom)"
  over bottom $SECOND_ICON 30
  expect_icons bottom 1 69.5 77 69.5
  expect_idle
  away
  expect_rest
  expect_idle

  begin "it starts 5 px from the bar and ends 15 px above the grown icons"
  local place
  for place in "$SECOND_ICON -8" "-8 30" "194 30"; do
    # shellcheck disable=SC2086 # two numbers
    over bottom $place
    sleep 0.3
    same_as rest || fail "it started at $place"
  done
  for place in "$SECOND_ICON -4" "$SECOND_ICON 73"; do
    away
    expect_rest
    # shellcheck disable=SC2086
    over bottom $place
    expect_icons bottom 1 69.5 77 69.5
  done
  over bottom $SECOND_ICON -42
  sleep 0.3
  grown bottom 1 69.5 77 69.5 || fail "it ended too early"
  over bottom $SECOND_ICON -46
  expect_rest
  # Back over the icons that have gone.
  over bottom $SECOND_ICON -20
  sleep 0.3
  same_as rest || fail "it started above the bar"
  over bottom -4 30
  sleep 0.3
  differs_from rest || fail "it did not start beside the bar"
  stop_dock

  begin "the pointer's device goes away: the dock is at rest"
  start "$(pins bottom)"
  over bottom $SECOND_ICON 30
  expect_icons bottom 1 69.5 77 69.5
  pointer gone
  expect_rest
  over bottom $FIRST_ICON 30
  expect_icons bottom 1 77 69.5 55.5
  stop_dock

  begin "without magnification nothing is drawn"
  start "$(pins bottom '"magnification": false')"
  local before
  before=$(drawings)
  # shellcheck disable=SC2046 # four numbers
  pointer sweep $(at bottom 0 30) $(at bottom 186 30) 1
  [[ $before == "$(drawings)" ]] || fail "the dock was drawn"
  same_as rest || fail "the dock has changed"
  stop_dock

  begin "ARGB8888"
  DOCK_ENV=("${DOCK_DEBUG[@]}" MUELLE_ARGB8888=1)
  start "$(pins bottom)"
  over bottom $SECOND_ICON 30
  expect_icons bottom 1 69.5 77 69.5
  away
  expect_rest
  stop_dock
}

# The dock is at rest and looks as if it had been started now.
expect_fresh() { # settings
  away
  sleep 0.5
  picture before
  stop_dock
  start "$1"
  cmp -s "$WORK/before.ppm" "$WORK/rest.ppm" || fail "not as after a new start"
}

case_changes() {
  local settings
  settings=$(pins bottom)
  start_bus "$WORK"
  start_portal "$WORK"
  DOCK_ENV=("${DOCK_DEBUG[@]}" DBUS_SESSION_BUS_ADDRESS="$BUS")
  begin "the theme changes under the pointer"
  start "$settings"
  over bottom $SECOND_ICON 30
  expect_icons bottom 1 69.5 77 69.5
  sleep 0.5
  picture dark
  same_as dark || fail "the dock still moves"
  portal set org.freedesktop.appearance color-scheme u 2 >/dev/null
  eventually grep -q "desktop theme: light" "$LOG" || fail "no theme"
  sleep 0.2
  grown bottom 1 69.5 77 69.5 || fail "the icons shrank"
  differs_from dark || fail "still dark"
  expect_idle
  expect_fresh "$settings"
  stop_dock

  DOCK_ENV=("${DOCK_DEBUG[@]}")
  begin "the scale changes under the pointer, and back"
  start "$settings"
  over bottom $SECOND_ICON 30
  expect_icons bottom 1 69.5 77 69.5
  ipc output "$FIRST" mode $((W * 2))x$((H * 2)) scale 2 >/dev/null
  # Without a motion of the pointer.
  expect_icons bottom 2 69.5 77 69.5
  expect_fresh "$settings"
  over bottom $SECOND_ICON 30
  expect_icons bottom 2 69.5 77 69.5
  ipc output "$FIRST" mode ${W}x$H scale 1 >/dev/null
  expect_icons bottom 1 69.5 77 69.5
  expect_fresh "$settings"
  stop_dock

  begin "the output changes its size under the moving pointer"
  start "$settings"
  # shellcheck disable=SC2046 # four numbers
  pointer_starts sweep $(at bottom 0 30) $(at bottom 186 30) 2
  sleep 0.5
  ipc output "$FIRST" mode 1600x900 >/dev/null
  sleep 0.5
  ipc output "$FIRST" mode ${W}x$H >/dev/null
  pointer_ends
  alive || fail "the dock has ended"
  expect_fresh "$settings"
  stop_dock

  begin "a dock that is nearly as long as the screen is cut, not broken"
  local many
  many=$(python3 -c 'import json; print(json.dumps({"pinned": [f"{i}.desktop" for i in range(40)]}))')
  start "$many"
  # shellcheck disable=SC2046 # four numbers
  pointer sweep 2 680 $((W - 2)) 680 1
  pointer move $((W / 2)) 680
  eventually differs_from rest || fail "nothing has grown"
  away
  expect_rest
  stop_dock

  begin "stopped under the pointer: exit code 0"
  start "$settings"
  over bottom $SECOND_ICON 30
  expect_icons bottom 1 69.5 77 69.5
  stop_dock
}

# Private memory and shm in KiB, open files and threads. Only what the dock has
# written: pages of the program count as private as soon as no other dock runs.
held() {
  python3 - "$DOCK" <<'PY'
import os, re, sys
process, private, shm, shared = f"/proc/{sys.argv[1]}", 0, 0, False
for line in open(f"{process}/smaps"):
    if re.match(r"[0-9a-f]+-[0-9a-f]+ ", line):
        shared = bool(re.search(r"/memfd:|/dev/shm/", line))
    elif match := re.match(r"(Private_Dirty|Rss): +(\d+) kB", line):
        if shared:
            shm += int(match[2]) if match[1] == "Rss" else 0
        elif match[1] != "Rss":
            private += int(match[2])
print(private, shm, len(os.listdir(f"{process}/fd")), len(os.listdir(f"{process}/task")))
PY
}

case_lasts() {
  local on off before after
  # The log of the protocol would be long, and slow the dock down.
  DOCK_ENV=()
  begin "the pointer comes and goes $TIMES times quickly and 40 times slowly: nothing piles up"
  start "$(pins bottom)"
  on=$(at bottom $SECOND_ICON 30) off="$((W / 2)) 200"
  # shellcheck disable=SC2086 # two numbers each
  {
    pointer bounce $on $off 5 300
    expect_rest
    sleep 0.3
    before=$(held)
    pointer_starts bounce $on $off "$TIMES" 20
    pointer_ends $((TIMES / 20 + 10))
    pointer_starts bounce $on $off 40 250
    pointer_ends 40
  }
  expect_rest
  sleep 0.3
  after=$(held)
  echo "  private KiB, shm KiB, files, threads: $before, then $after"
  # shellcheck disable=SC2086 # four numbers each
  python3 - $before $after <<'PY' || fail "$before, then $after"
import sys
before, after = [list(map(int, sys.argv[i:i + 4])) for i in (1, 5)]
sys.exit(not (after[0] <= before[0] + 256 and after[1:] == before[1:]))
PY
  stop_dock
}

# Where the cursor is drawn in software it is also in the pictures that grim
# reads, over the icons, as with Sway 1.9 in CI. So the only
# cursor in these tests cannot be seen, and every Sway draws it that way.
invisible_cursor() { # folder of the themes
  mkdir -p "$1/default/cursors"
  python3 - "$1/default/cursors" <<'PY'
import struct, sys
# A file of Xcursor with one picture: its header, the only entry of its table,
# the header of the picture (24x24) and its pixels, all of them transparent.
SIZE, PICTURE = 24, 0xFFFD0002
data = struct.pack("<4sIII", b"Xcur", 16, 0x10000, 1) + struct.pack("<III", PICTURE, SIZE, 28)
data += struct.pack("<9I", 36, PICTURE, SIZE, 1, SIZE, SIZE, 0, 0, 0) + bytes(SIZE * SIZE * 4)
# What the dock asks for, and what Sway starts with.
for name in ("default", "left_ptr"):
    with open(f"{sys.argv[1]}/{name}", "wb") as file:
        file.write(data)
PY
}
invisible_cursor "$WORK/cursors"
# The dock gets it too: without `cursor-shape-v1` it would draw its own.
OWN_HOME+=(XCURSOR_PATH="$WORK/cursors" XCURSOR_THEME=default XCURSOR_SIZE=24)
HEADLESS+=(WLR_NO_HARDWARE_CURSORS=1)

for part in "${@:-grows changes lasts}"; do
  for one in $part; do
    isolate_stop
    rm -rf "${ISO_RUNTIME:?}"/*
    start_sway "$WORK" "${OWN_HOME[@]:1}" "${HEADLESS[@]}"
    FIRST=$(outputs)
    start_pointer "$WORK" $W $H
    DOCK_ENV=("${DOCK_DEBUG[@]}")
    echo "$one: $(sway --version), output $FIRST, ${W}x$H"
    case $one in
      grows) case_grows ;;
      changes) case_changes ;;
      lasts) case_lasts ;;
      *) fail "unknown part $one" ;;
    esac
  done
done
echo "$CASES checks passed"
