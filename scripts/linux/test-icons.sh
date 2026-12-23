#!/usr/bin/env bash
# Shows real icon files in the built Linux dock in a headless Sway and looks
# at their colors on the screen: from the .desktop file to the pixels, with
# damaged files, a change of the theme while icons are drawn, two outputs and
# the end of the dock in the middle of it. All files are made here.
#
# Usage, after `cargo build -p muelle-linux` and
# `cargo build -p muelle-desktop --example fake-portal`:
#   scripts/linux/test-icons.sh
#
# Environment: that of harness.sh and bus.sh.
set -euo pipefail

# shellcheck source=scripts/linux/harness.sh
source "$(dirname "${BASH_SOURCE[0]}")/harness.sh"
# shellcheck source=scripts/linux/bus.sh
source scripts/linux/bus.sh

# The real drawing.
PLAIN=()
DATA=$WORK/home

app() { # name, more lines
  printf '%s\n' '[Desktop Entry]' Type=Application "Name=$1" Exec=true "Icon=$1" "${@:2}" \
    >"$DATA/applications/$1.desktop"
}

svg() { # theme, name, content
  echo "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"48\" height=\"48\">$3</svg>" \
    >"$DATA/icons/$1/48/$2.svg"
}

plain() { svg "$1" "$2" "<rect width=\"48\" height=\"48\" fill=\"$3\"/>"; }

for theme in hicolor other; do
  mkdir -p "$DATA/icons/$theme/48"
  printf '%s\n' '[Icon Theme]' "Name=$theme" Directories=48 '[48]' Size=48 Type=Scalable \
    MinSize=1 MaxSize=512 >"$DATA/icons/$theme/index.theme"
done
plain hicolor red '#f00'
plain other red '#ff0'
python3 - "$DATA/icons/hicolor/48/blue.png" <<'PY'
import struct, sys, zlib
def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
side = 64
rows = (b"\0" + b"\0\0\xff\xff" * side) * side
with open(sys.argv[1], "wb") as file:
    file.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", side, side, 8, 6, 0, 0, 0))
               + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))
PY
echo '<svg' >"$DATA/icons/hicolor/48/broken.svg"
echo '/* XPM */' >"$DATA/icons/hicolor/48/xpm.xpm"
# Uses its two seconds of CPU time up, whatever the computer.
svg hicolor heavy '<filter id="f" x="-9" y="-9" width="20" height="20"><feTurbulence numOctaves="9999999" baseFrequency=".1"/></filter><rect width="16" height="16" filter="url(#f)"/>'
for name in red blue broken xpm heavy; do app $name; done
app gone TryExec=/nonexistent/program

pins() { # names; - is a separator
  python3 -c '
import json, sys
pinned = ["muelle:separator:1" if name == "-" else name + ".desktop" for name in sys.argv[1:]]
print(json.dumps({"dockAllDisplays": True, "pinned": pinned}))' "$@"
}

# The colors of the icons on an output, from left to right.
colors() { # output
  isolated env WAYLAND_DISPLAY="$DISPLAY_SOCKET" grim -t ppm -o "$1" "$WORK/screen.ppm" 2>/dev/null || {
    echo "no picture"
    return
  }
  python3 - "$WORK/screen.ppm" <<'PY'
import re, sys
data = open(sys.argv[1], "rb").read()
header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
width, height = int(header[1]), int(header[2])
pixels = data[header.end():]
names = {b"\xff\0\0": "red", b"\xff\xff\0": "yellow", b"\0\0\xff": "blue", b"\x8e\x8e\x93": "gray"}
# The row with the most of them goes through the middle of the icons.
best = []
for y in range(height // 2, height):
    row, seen, last, run = pixels[y * width * 3:(y + 1) * width * 3], [], None, 0
    for x in range(width):
        name = names.get(row[x * 3:x * 3 + 3])
        run = run + 1 if name == last else 1
        last = name
        if name and run == 24:
            seen.append(name)
    best = max(best, seen, key=len)
print(" ".join(best) or "none")
PY
}

ready() { grep -c "icons shown" "$LOG" 2>/dev/null || true; }

children() { pgrep -c -P "$DOCK" || true; }

no_thread() { ! grep -qsxE 'muelle-(icons|labels)' "/proc/$DOCK"/task/*/comm; }

# Nothing is left of the work: no thread and no process.
expect_clean() {
  eventually no_thread || fail "the thread for the icons or the names is still there"
  expect 0 children
}

start_sway "$WORK" "${OWN_HOME[@]:1}" "${HEADLESS[@]}"
FIRST=$(outputs)
echo "$(sway --version), output $FIRST"

begin "from the files to the screen, in the order of the pins"
start_dock "$(pins red blue)"
expect "red blue" colors "$FIRST"
expect 1 ready
grep -q "icons shown: 2 of 2, 48 and 77 pixels" "$LOG" || fail "not in the log"
expect_clean
stop_dock

begin "damaged, XPM and missing ones are gray boxes, and each is logged once"
start_dock "$(pins red broken xpm blue red)"
expect "red gray gray blue red" colors "$FIRST"
expect 1 ready
expect 1 grep -c "no icon from .*broken.svg" "$LOG"
expect 1 grep -c "no icon xpm" "$LOG"
stop_dock

begin "what is not installed has no place, nor has its separator"
start_dock "$(pins red - gone - blue gone)"
expect "red blue" colors "$FIRST"
expect 1 ready
grep -q "pinned but not installed: gone.desktop$" "$LOG" || fail "not in the log"
stop_dock

for format in ABGR8888 ARGB8888; do
  begin "the same colors in $format"
  DOCK_ENV=()
  if [[ $format == ARGB8888 ]]; then DOCK_ENV=(MUELLE_ARGB8888=1); fi
  start_dock "$(pins red blue)"
  expect "red blue" colors "$FIRST"
  grep -q "buffer .* $format" "$LOG" || fail "not drawn as $format"
  stop_dock
done
DOCK_ENV=()

begin "a file that takes too long costs its icon only"
start_dock "$(pins heavy red)"
expect "gray red" colors "$FIRST"
expect 1 ready
grep -q "no icon from .*heavy.svg" "$LOG" || fail "not in the log"
expect_clean
stop_dock

begin "stopped while an icon is drawn: exit code 0, and nothing stays"
start_dock "$(pins heavy)"
expect 1 children
child=$(pgrep -P "$DOCK")
stop_dock
[[ ! -e /proc/$child ]] || fail "its process $child is still there"

begin "killed while an icon is drawn: its process ends too"
start_dock "$(pins heavy)"
expect 1 children
child=$(pgrep -P "$DOCK")
# shellcheck disable=SC2329 # called by eventually
confined() { grep -q '^Max cpu time  *2 ' "/proc/$child/limits" 2>/dev/null; }
eventually confined || fail "its process has no limits"
kill -9 "$DOCK"
wait "$DOCK" 2>/dev/null || true
child_has_ended() { ! grep -q '^State:[[:space:]]*[^Z]' "/proc/$child/status" 2>/dev/null; }
# Long before its two seconds of CPU time are over, which also end it.
sleep 0.5
child_has_ended || fail "its process is still there"

begin "two outputs with 1x and 2x at once"
ipc create_output >/dev/null
two_outputs() { [[ $(outputs | wc -w) == 2 ]]; }
eventually two_outputs || fail "no second output"
second=$(outputs | tr ' ' '\n' | grep -vx "$FIRST")
ipc output "$second" mode 2560x1440 scale 2 >/dev/null
start_dock "$(pins red blue)"
expect "red blue" colors "$FIRST"
expect "red blue" colors "$second"
expect 2 ready
for sides in "48 and 77" "96 and 154"; do
  grep -q "icons shown: 2 of 2, $sides pixels" "$LOG" || fail "not in the log: $sides"
done
expect_clean

begin "an output that changes to 1.25x gets pictures of that size"
ipc output "$second" scale 1.25 >/dev/null
expect 3 ready
grep -q "icons shown: 2 of 2, 60 and 97 pixels" "$LOG" || fail "not in the log"
expect "red blue" colors "$second"
stop_dock
ipc output "$second" unplug >/dev/null
expect "$FIRST" outputs

begin "an output comes and goes 20 times: nothing piles up"
# At another scale each time, for which icons and names are drawn anew.
at_scale() { grep -c "dock .* at $1, buffer" "$LOG" || true; }
come_and_go() { # times
  local count drawn scale
  for count in $(seq "$1"); do
    printf -v scale '%d.%02d' $((1 + count / 20)) $((count % 20 * 5))
    scale=${scale%0} scale=${scale%.0}
    drawn=$(at_scale "$scale")
    ipc create_output >/dev/null
    eventually two_outputs || fail "no second output"
    second=$(outputs | tr ' ' '\n' | grep -vx "$FIRST")
    ipc output "$second" scale "$scale" >/dev/null
    more() { (($(at_scale "$scale") > drawn)); }
    eventually more || fail "not drawn at $scale"
    expect "red blue" colors "$second"
    ipc output "$second" unplug >/dev/null
    expect "$FIRST" outputs
  done
  expect_clean
  # Longer than what is no longer used is kept.
  sleep 1.5
  expect_clean
}
start_dock "$(pins red blue)"
expect 1 ready
# The memory for the largest scale stays, so each comes once before.
come_and_go 20
before=$(held) sets=$(ready)
come_and_go 20
after=$(held) sets=$(($(ready) - sets))
echo "  private KiB, shm KiB, files, threads: $before, then $after; icons drawn $sets times"
((sets >= 20)) || fail "icons drawn only $sets times"
# shellcheck disable=SC2086 # four numbers each
python3 - $before $after <<'PY' || fail "$before, then $after"
import sys
before, after = [list(map(int, sys.argv[i:i + 4])) for i in (1, 5)]
# What the allocator keeps differs by up to 0.8 MiB. The pictures of 20 sizes
# are more than this limit.
sys.exit(not (after[0] <= before[0] + 1024 and after[1:] == before[1:]))
PY
stop_dock

for files in 40 1; do
  begin "40 icons, $files of them different: each file is drawn once"
  for number in {0..39}; do
    icon=red$((number % files))
    plain hicolor "$icon" '#f00'
    app "$number" && sed -i "s/^Icon=.*/Icon=$icon/" "$DATA/applications/$number.desktop"
  done
  # shellcheck disable=SC2046 # numbers
  start_dock "$(pins $(seq 0 39))"
  expect 1 ready
  grep -q "icons shown: $files of $files," "$LOG" || fail "not in the log"
  expect "$(printf 'red %.0s' {1..40} | xargs)" colors "$FIRST"
  expect_clean
  stop_dock
done

start_bus "$WORK"
start_portal "$WORK"
DOCK_ENV=(DBUS_SESSION_BUS_ADDRESS="$BUS")
begin "another theme while the dock runs"
start_dock "$(pins red blue)"
expect "red blue" colors "$FIRST"
expect 1 ready
portal set org.kde.kdeglobals.Icons Theme s other >/dev/null
expect "yellow blue" colors "$FIRST"
expect 2 ready

begin "back and forth while an icon is still drawn"
stop_dock
start_dock "$(pins red heavy blue)"
expect 1 children
portal set org.kde.kdeglobals.Icons Theme s hicolor >/dev/null
eventually grep -q "icons hicolor" "$LOG" || fail "the first change was not seen"
portal set org.kde.kdeglobals.Icons Theme s other >/dev/null
expect "yellow gray blue" colors "$FIRST"
expect 1 ready
expect_clean
stop_dock

echo "$CASES checks passed"
