#!/usr/bin/env bash
# Runs the built Linux dock in a headless Sway and looks at what it really
# draws: the plate, its round corners and its shadow over a background of
# middle tone, on which both a missing and a doubled shadow show. Sway has no
# blur, so the plate is always solid; glass is checked by the pictures of
# `cargo test -p muelle-linux`, and by hand in KWin.
#
# Also checks the first drawing: with a portal it has the desktop's colors at
# once, and it does not wait for one that is not there.
#
# Usage, after `cargo build -p muelle-linux` (a debug build) and
# `cargo build -p muelle-desktop --example fake-portal`:
#   scripts/linux/test-glass.sh [pixels] [starts]     # default: both
#
# The parts may run at the same time. Needs swaybg. Environment: STARTS (how
# often the first drawing is checked, 40), IDLE (seconds of the check at rest,
# 3) and that of harness.sh and bus.sh.
set -euo pipefail

# shellcheck source=scripts/linux/harness.sh
source "$(dirname "${BASH_SOURCE[0]}")/harness.sh"

command -v swaybg >/dev/null || {
  echo "swaybg is not installed" >&2
  exit 1
}
STARTS=${STARTS:-40} IDLE=${IDLE:-3}
[[ $STARTS =~ ^[1-9][0-9]*$ ]] || {
  echo "STARTS must be a whole number above 0" >&2
  exit 2
}
# The real drawing.
PLAIN=()
W=1280 H=720 BACK=7090b0
SCHEME="org.freedesktop.appearance color-scheme u"

# One color for the whole output. Not as `solid_color`: that is one pixel to
# swaybg, which Sway 1.9 blurs into its own gray at a fractional scale.
background() {
  python3 - "$WORK/back.png" "$BACK" <<'PY'
import struct, sys, zlib
def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
size, color = 64, bytes.fromhex(sys.argv[2])
with open(sys.argv[1], "wb") as file:
    file.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)))
    file.write(chunk(b"IDAT", zlib.compress((b"\0" + color * size) * size)) + chunk(b"IEND", b""))
PY
  ipc output "$FIRST" bg "$WORK/back.png" tile >/dev/null
}

# Reads the picture of the output. The bar of two icons with a divider
# between them is 153x66, 8 px above the edge. Prints "fine" or what is wrong.
plate() { # scale, color of the plate, whether the divider is lighter or darker
  isolated env WAYLAND_DISPLAY="$DISPLAY_SOCKET" grim -t ppm -o "$FIRST" "$WORK/screen.ppm" 2>/dev/null || {
    echo "no picture"
    return
  }
  python3 - "$WORK/screen.ppm" "$BACK" "$@" <<'PY'
import re, sys
data = open(sys.argv[1], "rb").read()
header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
width, height = int(header[1]), int(header[2])
back, scale, color = tuple(bytes.fromhex(sys.argv[2])), float(sys.argv[3]), tuple(bytes.fromhex(sys.argv[4]))
divider = sys.argv[5]
pixels = data[header.end():]
def at(x, y):
    start = (int(y) * width + int(x)) * 3
    return tuple(pixels[start:start + 3])
def shade(pixel): # 1 is the bare background; None is no shade of it
    parts = [p / b for p, b in zip(pixel, back)]
    return sum(parts) / 3 if max(parts) - min(parts) < 0.03 else None
long, thick = 153 * scale, 66 * scale
left, top = (width - long) / 2, height - 8 * scale - thick
wrong = []
def check(name, good, got):
    if not good:
        wrong.append(f"{name}: {got}")
# Between the icons, below the light at the top, there is only the plate's own
# color; in their places the box that stands for a missing one.
box = (0x8E, 0x8E, 0x93)
for x, wanted in ((0.2, box), (0.4, color), (0.6, color), (0.8, box)):
    got = at(left + long * x, top + thick * 0.7)
    check(f"color at {x}", max(abs(a - b) for a, b in zip(got, wanted)) <= 1, got)
# The divider may lie a pixel beside its exact place.
row = top + thick * 0.5
got = [sum(at(left + 76.5 * scale + x, row)) - sum(at(left + 70 * scale, row)) for x in (-1, 0, 1)]
check("divider", max(got) > 60 if divider == "lighter" else min(got) < -60, got)
# Inside the box of the bar, outside its round corner.
for name, x in (("left", left + scale), ("right", left + long - 2 * scale)):
    for side, y in (("top", top + scale), ("bottom", top + thick - 2 * scale)):
        got = at(x, y)
        value = shade(got)
        check(f"{side} {name} corner", value is not None and 0.5 < value < 1, got)
# The shadow falls downward, fades out and never covers.
middle = left + long / 2
above, below = shade(at(middle, top - 4 * scale)), shade(at(middle, top + thick + 3 * scale))
check("shadow", None not in (above, below) and 0.5 < below < above - 0.02 < 0.99, (above, below))
for x, y in ((middle, top - 40 * scale), (left - 60 * scale, top + thick / 2), (2, 2)):
    check("background", at(x, y) == back, at(x, y))
print("; ".join(wrong) or "fine")
PY
}

case_pixels() {
  local scale case format before look
  DOCK_ENV=()
  background
  start_dock '{}'
  expect 1 shown
  local scales=(1 1.25 2)
  grep -q "fractional scales" "$LOG" || {
    echo "- skipped: scale 1.25 (not offered)"
    scales=(1 2)
  }
  local native=ABGR8888
  grep -q "compositor: .*$native" "$LOG" || {
    echo "- skipped: $native (not offered)"
    native=ARGB8888
  }
  stop_dock
  for scale in "${scales[@]}"; do
    ipc output "$FIRST" scale "$scale" >/dev/null
    # Red and blue differ enough only in the last two to tell a wrong order.
    for look in "dark 2c2c2e lighter" "light e2e2e4 darker" "liquidGlass 222832 lighter" \
      "frosted 282c34 lighter"; do
      read -ra case <<<"$look"
      for format in native argb; do
        begin "${case[0]} at $scale, pixel format: $format"
        DOCK_ENV=()
        if [[ $format == argb ]]; then DOCK_ENV=(MUELLE_ARGB8888=1); fi
        start_dock "{\"appearance\": \"${case[0]}\", \"pinned\": [\"a.desktop\", \"muelle:separator:1\", \"b.desktop\"]}"
        expect 1 shown
        if [[ $format == argb ]]; then
          expect 1 grep -c "compositor: .*ARGB8888" "$LOG"
        else
          expect 1 grep -c "compositor: .*$native" "$LOG"
        fi
        expect fine plate "$scale" "${case[1]}" "${case[2]}"
        stop_dock
      done
    done
  done
  DOCK_ENV=()

  begin "at rest for $IDLE s: no CPU time and no wake-ups"
  start_dock '{}'
  expect 1 shown
  grep -q "blur: none" "$LOG" || fail "the log does not say that there is no blur"
  sleep 1
  before=$(runs)
  [[ $before != "0 0" ]] || fail "the kernel does not count run times (schedstat)"
  sleep "$IDLE"
  [[ $before == "$(runs)" ]] || fail "the dock is busy"
  stop_dock
}

# Buffers that were put on the screen; the log names only those after the
# first frame.
buffers() { grep -cE -- '-> wl_surface@[0-9]+\.attach\(' "$WORK/dock.log" || true; }

# Milliseconds from the start of the process to the first frame.
start_time() {
  python3 - "$LOG" <<'PY'
import datetime, sys
lines = open(sys.argv[1]).read().splitlines()
def moment(text):
    line = next(line for line in lines if text in line)
    return datetime.datetime.strptime(line[:23], "%Y-%m-%d %H:%M:%S.%f")
print(round((moment("dock shown") - moment("process started")).total_seconds() * 1000))
PY
}

# The fastest of five starts, which a busy computer disturbs least.
fastest() {
  local time least=
  for _ in $(seq 5); do
    start_dock '{}'
    expect 1 shown
    time=$(start_time)
    if [[ -z $least ]] || ((time < least)); then least=$time; fi
    stop_dock
  done
  FASTEST=$least
}

case_starts() {
  local start silent
  background
  start_bus "$WORK"
  DOCK_ENV=(DBUS_SESSION_BUS_ADDRESS="$BUS" WAYLAND_DEBUG=client)

  begin "a bus without a portal: the first drawing does not wait"
  fastest
  local absent=$FASTEST

  start_portal "$WORK"
  portal set "$SCHEME" 2 >/dev/null
  begin "a portal that does not answer: it waits, but not for long"
  portal hold >/dev/null
  fastest
  silent=$FASTEST
  # Far below the 5 s for which the theme's thread waits.
  ((silent >= 50 && silent - absent >= 20 && silent - absent < 1000)) ||
    fail "first frame after $silent ms, without a portal after $absent ms"
  portal release >/dev/null

  # A busy computer may take longer than the wait for a single answer. A wait
  # that is missing altogether already fails above.
  local late=0 allowed=$((STARTS / 20))
  begin "a light desktop, $STARTS starts: light, and drawn once in all but $allowed"
  for start in $(seq "$STARTS"); do
    : >"$WORK/dock.log"
    start_dock '{"pinned": ["a.desktop", "muelle:separator:1", "b.desktop"]}'
    expect 1 shown
    eventually grep -q "desktop theme: light" "$LOG" || fail "no theme"
    # A second drawing that brings the light is counted once it is seen; one
    # too many would follow at once.
    expect fine plate 1 e2e2e4 darker
    sleep 0.1
    case $(buffers) in
      1) ;;
      2) late=$((late + 1)) ;;
      *) fail "start $start: drawn $(buffers) times" ;;
    esac
    stop_dock
  done
  echo "  drawn twice: $late of $STARTS"
  ((late <= allowed)) || fail "the wait does not help"

  fastest
  echo "  first frame: $absent ms without a portal, $FASTEST ms with one, $silent ms with a silent one"
}

for part in "${@:-pixels starts}"; do
  for one in $part; do
    isolate_stop
    rm -rf "${ISO_RUNTIME:?}"/*
    start_sway "$WORK" "${OWN_HOME[@]:1}" "${HEADLESS[@]}"
    FIRST=$(outputs)
    echo "$one: $(sway --version), output $FIRST, ${W}x$H"
    case $one in
      pixels) case_pixels ;;
      starts) case_starts ;;
      *) fail "unknown part $one" ;;
    esac
  done
done
echo "$CASES checks passed"
