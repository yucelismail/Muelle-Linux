#!/usr/bin/env bash
# Runs the built Linux dock inside a headless Sway and checks its sizes: each
# edge at several scales and in both pixel formats, more pins than fit, other
# panels, and scales and modes that change while it runs.
#
# A bar of one color looks right even when the buffer has the wrong size, so
# the buffer is read from the log, and the size of the surface and where it
# takes the pointer from what the dock sends (WAYLAND_DEBUG).
#
# Usage, after `cargo build -p muelle-linux` (a debug build: in a release one
# the variables that force the fallbacks do nothing):
#   scripts/linux/test-geometry.sh [sizes] [changes] [panels]     # default: all
#
# The parts may run at the same time. Environment: that of harness.sh.
set -euo pipefail

# shellcheck source=scripts/linux/harness.sh
source "$(dirname "${BASH_SOURCE[0]}")/harness.sh"

W=1280 H=720

# What must come out, computed apart from the dock's own code: sets SURFACE,
# BUFFER, BOX (the bar in the picture), INPUT (where the dock takes the
# pointer) and ZONE. The last argument is the height of a panel at the top.
expected() { # edge, pins, scale, mode width, mode height, panel
  local values
  values=$(python3 - "$@" <<'PY'
import math, sys
from fractions import Fraction as F
edge, pins = sys.argv[1], int(sys.argv[2])
scale = F(sys.argv[3])
panel = int(sys.argv[6]) if len(sys.argv) > 6 else 0
width, height = int(F(sys.argv[4]) / scale), int(F(sys.argv[5]) / scale)
half_up = lambda v: math.floor(v + F(1, 2))
side = edge != "bottom"
span = height - panel if side else width
icon, gap, padding, grown = F(48), F(12), F(9), F(77, 48)
dots = 9  # their room at the edge, which does not shrink
growth = lambda: (grown - 1) * 3 * (icon + gap)
length = pins * icon + (pins - 1) * gap + 2 * padding
need = length + (growth() if side else 0)
if need > span - 16:
    shrink = (span - 16) / need
    icon, gap, padding, length = (v * shrink for v in (icon, gap, padding, length))
step = scale.denominator
bar, thick = half_up(length), half_up(icon + padding + max(padding, dots))
along = bar + 2 * (44 + math.ceil(growth() / 2))
stepped = -(-along // step) * step
along = stepped if stepped <= span else min(along, span) // step * step
rise = math.ceil(icon * (grown - 1)) + math.ceil(icon / 2)
across = -(-(8 + thick + max(44, rise)) // step) * step
start, far = (along - bar) // 2, across - 8 - thick
if side:
    size = across, along
    place = 0 if edge == "left" else width - across, (height - along) // 2
    inside = 8 if edge == "left" else far, start, thick, bar
else:
    size = along, across
    place = (span - along) // 2, height - across
    inside = start, far, bar, thick
px = lambda v: half_up(v * scale)
x, y, w, h = inside
# The pointer is taken 5 px around the bar, and as far as the screen's edge.
if side:
    near = 0 if edge == "left" else x - 5
    end = x + w + 5 if edge == "left" else across
    pointer = near, max(y - 5, 0), end - near, min(y + h + 5, along) - max(y - 5, 0)
else:
    pointer = max(x - 5, 0), y - 5, min(x + w + 5, along) - max(x - 5, 0), across - y + 5
left, right, up, down = px(x), px(x + w), px(y), px(y + h)
print("%dx%d" % size, "%dx%d" % tuple(px(v) for v in size),
      f"{right - left}x{down - up}+{px(place[0]) + left}+{px(place[1]) + up}",
      "%d,%d,%d,%d" % pointer, 8 + thick + 8)
PY
  )
  read -r SURFACE BUFFER BOX INPUT ZONE <<<"$values"
}

with_pins() { # edge, number of pins
  python3 -c 'import json, sys
print(json.dumps({"dockPosition": sys.argv[1], "pinned": [f"{i}.desktop" for i in range(int(sys.argv[2]))]}))' "$@"
}

last_drawn() { grep -oE 'dock (shown|redrawn);.*' "$LOG" | tail -n 1 | sed 's/.*; //'; }

last_size() { last_drawn | cut -d, -f1; } # and scale
last_buffer() { last_drawn | sed 's/.*buffer //; s/ .*//'; }

drawings() { grep -cE 'dock (shown|redrawn);' "$LOG" || true; }

# The arguments of the last such request.
sent() { # pattern of the request
  grep -oE -- "-> $1\(.*\)" "$WORK/dock.log" | tail -n 1 | sed 's/.*(//; s/)//; s/, /,/g'
}

set_output() { # name, scale, mode width, mode height
  ipc output "$1" mode "$3x$4" scale "$2" >/dev/null
  # shellcheck disable=SC2329 # called by eventually
  is_set() {
    ipc -t get_outputs | python3 -c '
import json, sys
name, scale, width, height = sys.argv[1], *map(float, sys.argv[2:])
o = next(o for o in json.load(sys.stdin) if o["name"] == name)
mode = o["current_mode"]
sys.exit(not (abs(o["scale"] - scale) < 0.01 and (mode["width"], mode["height"]) == (width, height)))' "$@"
  }
  eventually is_set "$@" || fail "the output did not take $2 and $3x$4"
}

check_sent() { # pixel format, scale
  check_drawn "$@"
  expect "$INPUT" sent 'wl_region@[0-9]+\.add'
  # The region that was filled is the one the surface got.
  region() { grep -oE -- '-> wl_region@[0-9]+\.add' "$WORK/dock.log" | tail -n 1 | grep -oE 'wl_region@[0-9]+'; }
  expect "$(region)" sent 'wl_surface@[0-9]+\.set_input_region'
  expect "$ZONE" sent 'zwlr_layer_surface_v1@[0-9]+\.set_exclusive_zone'
}

check_drawn() { # pixel format, scale
  expect "$SURFACE at $2, buffer $BUFFER $1" last_drawn
  expect "$BOX" bar "$FIRST"
}

case_sizes() {
  local edge scale format width
  FRACTIONAL=
  WAYLAND_DEBUG=client start_dock "$(with_pins bottom 1)"
  expect 1 shown
  # Older compositors do not offer the protocol.
  if grep -q "fractional scales" "$LOG"; then FRACTIONAL=1; fi
  NATIVE=$(last_drawn | sed 's/.* //')
  stop_dock
  echo "  fractional scales: ${FRACTIONAL:-no}, pixel format: $NATIVE"

  for scale in 1 1.25 1.5 2; do
    if [[ $scale == *.* && -z $FRACTIONAL ]]; then
      echo "- skipped: scale $scale (not offered)"
      continue
    fi
    # Without a rest after the division, which grim would blur. 1203 puts the
    # surface on half a pixel at 1.5.
    width=$W
    if [[ $scale == 1.5 ]]; then width=1203; fi
    set_output "$FIRST" "$scale" "$width" "$H"
    for edge in bottom left right; do
      for format in $(printf '%s\n' "$NATIVE" ARGB8888 | sort -u); do
        begin "$edge at $scale, $format"
        : >"$WORK/dock.log"
        if [[ $format == "$NATIVE" ]]; then
          WAYLAND_DEBUG=client start_dock "$(with_pins "$edge" 3)"
        else
          MUELLE_ARGB8888=1 WAYLAND_DEBUG=client start_dock "$(with_pins "$edge" 3)"
        fi
        expected "$edge" 3 "$scale" "$width" "$H"
        check_sent "$format" "$scale"
        if [[ -n $FRACTIONAL ]]; then
          expect "${SURFACE/x/,}" sent 'wp_viewport@[0-9]+\.set_destination'
        fi
        [[ $(drawings) == 1 ]] || fail "drawn $(drawings) times instead of once"
        stop_dock
      done
    done
  done

  begin "whole scales only: 2, then 1 while it runs"
  set_output "$FIRST" 2 "$W" "$H"
  : >"$WORK/dock.log"
  MUELLE_WHOLE_SCALES=1 WAYLAND_DEBUG=client start_dock "$(with_pins bottom 3)"
  expected bottom 3 2 "$W" "$H"
  check_sent "$NATIVE" 2
  grep -q "whole scales" "$LOG" || fail "the fallback was not used"
  expect 2 sent 'wl_surface@[0-9]+\.set_buffer_scale'
  ! grep -q 'wp_viewport@' "$WORK/dock.log" || fail "a viewport was used"
  # So that nothing sent for the first scale passes for the second.
  : >"$WORK/dock.log"
  set_output "$FIRST" 1 "$W" "$H"
  expected bottom 3 1 "$W" "$H"
  # The size is the same, so the dock requests nothing.
  check_drawn "$NATIVE" 1
  expect 1 sent 'wl_surface@[0-9]+\.set_buffer_scale'
  stop_dock

  for edge in bottom left; do
    begin "$edge: 40 pins, more than fit"
    : >"$WORK/dock.log"
    WAYLAND_DEBUG=client start_dock "$(with_pins "$edge" 40)"
    expected "$edge" 40 1 "$W" "$H"
    check_sent "$NATIVE" 1
    stop_dock
  done
  : >"$WORK/dock.log"
}

# Where the dock is after a change, drawn once for it.
changed() { # pins, scale, width, height
  local before=$DRAWN
  set_output "$FIRST" "$2" "$3" "$4"
  expected bottom "$1" "$2" "$3" "$4"
  expect "$BOX" bar "$FIRST"
  expect "$SURFACE at $2" last_size
  expect "$BUFFER" last_buffer
  sleep 0.3
  DRAWN=$(drawings)
  [[ $((DRAWN - before)) == 1 ]] || fail "drawn $((DRAWN - before)) times instead of once"
}

case_changes() {
  local pins fraction=1.25 before second
  start_dock "$(with_pins bottom 1)"
  expect 1 shown
  grep -q "fractional scales" "$LOG" || fraction=2
  stop_dock

  for pins in 1 14 40; do
    begin "$pins pin(s): the output's scale and mode change while it runs"
    start_dock "$(with_pins bottom "$pins")"
    expect 1 shown
    DRAWN=1
    changed "$pins" "$fraction" "$W" "$H"
    changed "$pins" 1 "$W" "$H"
    if [[ $pins != 1 ]]; then
      # One icon keeps its size on every output, so nothing is drawn.
      changed "$pins" 1 900 600
      changed "$pins" 1 "$W" "$H"
    fi
    if [[ $pins == 14 ]]; then
      begin "at rest afterwards: no CPU time and no wake-ups"
      before=$(runs)
      sleep 3
      [[ $before == "$(runs)" ]] || fail "the dock is busy"
    fi
    stop_dock
  done

  begin "two outputs with different scales"
  ipc create_output >/dev/null
  two_outputs() { [[ $(outputs | wc -w) == 2 ]]; }
  eventually two_outputs || fail "no second output"
  second=$(outputs | tr ' ' '\n' | grep -vx "$FIRST")
  set_output "$second" "$fraction" "$W" "$H"
  start_dock '{"dockAllDisplays": true, "pinned": ["a.desktop", "b.desktop", "c.desktop"]}'
  expect 2 shown
  expected bottom 3 1 "$W" "$H"
  expect "$BOX" bar "$FIRST"
  grep -q "output $FIRST; $SURFACE at 1, buffer $BUFFER " "$LOG" || fail "wrong size on $FIRST"
  expected bottom 3 "$fraction" "$W" "$H"
  expect "$BOX" bar "$second"
  grep -q "output $second; $SURFACE at $fraction, buffer $BUFFER " "$LOG" ||
    fail "wrong size on $second"
  stop_dock
  ipc output "$second" unplug >/dev/null
  expect "$FIRST" outputs
}

case_panels() {
  local edge height
  if ! command -v swaybar >/dev/null; then
    echo "- skipped: beside another panel (no swaybar)"
    return
  fi
  printf '%s\n' 'xwayland disable' 'output * mode 1280x720' \
    'bar {' '  position top' '  height 40' '}' >"$WORK/sway.cfg"
  ipc reload >/dev/null
  expect "${W}x$((H - 40))" free_area "$FIRST"
  for edge in left right; do
    begin "$edge, 14 pins beside a panel of 40 px: only as long as it leaves"
    start_dock "$(with_pins "$edge" 14)"
    # In the middle of the whole edge: Sway places the dock before swaybar,
    # which is on a lower layer.
    expected "$edge" 14 1 "$W" "$H" 40
    PANEL=1 expect "$BOX" bar "$FIRST"
    expect "$SURFACE at 1" last_size
    stop_dock
  done

  begin "the panel still counts after the output has changed"
  start_dock "$(with_pins left 14)"
  expect 1 shown
  for height in 700 "$H"; do
    set_output "$FIRST" 1 "$W" "$height"
    expected left 14 1 "$W" "$height" 40
    PANEL=1 expect "$BOX" bar "$FIRST"
    expect "$SURFACE at 1" last_size
  done
  stop_dock
}

for part in "${@:-sizes changes panels}"; do
  for one in $part; do
    # A new one for each part: Sway 1.11 crashes at its end when its
    # configuration is read again after outputs have come and gone.
    isolate_stop
    rm -rf "${ISO_RUNTIME:?}"/*
    start_sway "$WORK" "${OWN_HOME[@]:1}" "${HEADLESS[@]}"
    FIRST=$(outputs)
    echo "$one: $(sway --version), output $FIRST"
    case $one in
      sizes) case_sizes ;;
      changes) case_changes ;;
      panels) case_panels ;;
      *) fail "unknown part $one" ;;
    esac
  done
done
echo "$CASES checks passed"
