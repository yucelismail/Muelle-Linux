#!/usr/bin/env bash
# Moves a pointer over the built Linux dock in a headless Sway and looks at
# the names it shows: where they are, that Arabic, Hindi and emoji are drawn
# as they should be, what happens without fonts, and that nothing is left of a
# label when the pointer has gone. Only a few fonts are used, from a
# fontconfig of its own.
#
# Usage, after `cargo build -p muelle-linux` (a debug build),
# `cargo build -p muelle-wayland --example pointer --example client` and
# `cargo build -p muelle-desktop --example fake-portal`:
#   scripts/linux/test-labels.sh [places] [beside] [texts] [changes] [screens] [lasts]
# By default all of them.
#
# Needs the fonts of fonts-noto-core, fonts-noto-color-emoji and
# fonts-dejavu-core.
#
# The parts may run at the same time. Environment: IDLE (seconds of each
# check at rest, 2), TIMES (how often the pointer comes and goes quickly in
# `lasts`, 1000), FONTS (where the fonts are, /usr/share/fonts/truetype) and
# that of harness.sh, bus.sh and pointer.sh.
set -euo pipefail

# shellcheck source=scripts/linux/harness.sh
source "$(dirname "${BASH_SOURCE[0]}")/harness.sh"
# shellcheck source=scripts/linux/pointer.sh
source scripts/linux/pointer.sh

IDLE=${IDLE:-2} TIMES=${TIMES:-1000} FONTS=${FONTS:-/usr/share/fonts/truetype}
[[ $TIMES =~ ^[1-9][0-9]*$ ]] || {
  echo "TIMES must be a whole number above 0" >&2
  exit 2
}
# The real drawing.
PLAIN=()
W=1280 H=720

# A fontconfig that knows only these files.
fonts() { # name, the family for programs, files
  local name=$1 family=$2 file
  mkdir -p "$WORK/fonts/$name"
  for file in "${@:3}"; do
    [[ -f $file ]] || {
      echo "no font at $file" >&2
      exit 1
    }
    ln -s "$file" "$WORK/fonts/$name/"
  done
  cat >"$WORK/fonts/$name.conf" <<XML
<fontconfig>
  <dir>$WORK/fonts/$name</dir>
  <cachedir>$WORK/fonts/cache</cachedir>
  <alias binding="strong"><family>sans-serif</family><prefer><family>$family</family></prefer></alias>
</fontconfig>
XML
}
NOTO=$FONTS/noto DEJAVU=$FONTS/dejavu/DejaVuSans.ttf
fonts all 'Noto Sans' "$NOTO"/{NotoSans-Regular,NotoSansArabic-Regular,NotoSansDevanagari-Regular,NotoColorEmoji}.ttf
# DejaVu Sans has some emoji, too, in black and white.
fonts dejavu 'DejaVu Sans' "$DEJAVU" "$NOTO/NotoColorEmoji.ttf"
fonts letters 'DejaVu Sans' "$DEJAVU"
fonts none 'Noto Sans'
echo garbage >"$WORK/broken.ttf"
head -c 100000 "$NOTO/NotoSans-Regular.ttf" >"$WORK/cut.ttf"
fonts broken 'Noto Sans' "$WORK/broken.ttf" "$WORK/cut.ttf"

use_fonts() { DOCK_ENV=(WAYLAND_DEBUG=client FONTCONFIG_FILE="$WORK/fonts/$1.conf" LANG=en_US.UTF-8 "${@:2}"); }

names() { # of the apps a, b and c
  local id
  for id in a b c; do
    printf '%s\n' '[Desktop Entry]' Type=Application "Name=$1" Exec=true >"$WORK/home/applications/$id.desktop"
    shift
  done
}

pins() { # edge, more settings
  echo "{\"dockPosition\": \"$1\", \"pinned\": [\"a.desktop\", \"b.desktop\", \"c.desktop\"]${2:+, $2}}"
}

ready() { grep -c "labels ready" "$LOG" 2>/dev/null || true; }

start() { # settings, and `now` not to wait for the labels
  : >"$WORK/dock.log"
  [[ -n ${2:-} ]] || away
  start_dock "$1"
  expect 1 shown
  [[ -z ${2:-} ]] || return 0
  expect 1 ready
  # The last frame callback of the start.
  sleep 0.2
  picture rest
}

cat >"$WORK/label.py" <<'PY'
# The label on a picture: its size with the arrow, how far its middle is from
# that of the nearest icon and its arrow from the icon, all in logical pixels,
# and whether something on it is colored. Or none.
import re, sys
data = open(sys.argv[1], "rb").read()
edge, scale, theme = sys.argv[2], float(sys.argv[3]), sys.argv[4]
header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
width, height = int(header[1]), int(header[2])
pixels = data[header.end():]
def near(pixel, color):
    return all(abs(a - b) <= 1 for a, b in zip(pixel, color))
# The plate lets some of the empty screen through, which is black in Sway 1.11
# and gray in 1.9. The first pixel is always empty.
color, alpha = {"dark": ((33, 33, 36), 219), "light": ((245, 245, 247), 235)}[theme]
plate = [round((c * alpha + back * (255 - alpha)) / 255) for c, back in zip(color, pixels)]
exact = [bytes(c) for c in {(r, g, b) for r in range(plate[0] - 1, plate[0] + 2)
         for g in range(plate[1] - 1, plate[1] + 2) for b in range(plate[2] - 1, plate[2] + 2)}]
left, top, right, bottom = width, height, 0, 0
# A light dock has the same color, so not on that and its grown icons.
for y in range(height - int(95 * scale) if theme == "light" else height):
    row = pixels[y * width * 3:(y + 1) * width * 3]
    if not any(color in row for color in exact):
        continue
    found = [x for x in range(width) if row[x * 3:x * 3 + 3] in exact]
    # A line of the label or the end of its arrow, and not some pixel of the
    # dock.
    if len(found) >= 6 or found and bottom == y:
        left, right = min(left, found[0]), max(right, found[-1] + 1)
        top, bottom = min(top, y), max(bottom, y + 1)
if right <= left:
    sys.exit(print("none"))
def pixel(x, y):
    return pixels[(y * width + x) * 3:(y * width + x) * 3 + 3]
line = int(41 * scale)
if edge == "bottom":
    along, middle = [pixel(x, height - line) for x in range(width)], (left + right) / 2
    across = [pixel(int(middle), y) for y in range(bottom, height)]
else:
    x = line if edge == "left" else width - line
    along, middle = [pixel(x, y) for y in range(height)], (top + bottom) / 2
    y = int(middle)
    across = ([pixel(x, y) for x in range(left - 1, -1, -1)] if edge == "left"
              else [pixel(x, y) for x in range(right, width)])
icons, start = [], None
for at, color in enumerate(along + [b"\0\0\0"]):
    if near(color, (0x8E, 0x8E, 0x93)):
        start = at if start is None else start
    elif start is not None:
        icons.append((start, at))
        start = None
off = min((middle - (a + b) / 2 for a, b in icons), key=abs, default=999)
which = min(range(len(icons)), key=lambda i: abs(middle - sum(icons[i]) / 2), default=-1)
gap = next((i for i, color in enumerate(across) if near(color, (0x8E, 0x8E, 0x93))), 999)
colored = any(max(p) - min(p) > 60 for y in range(top, bottom) for p in (pixel(x, y) for x in range(left, right)))
with open(sys.argv[1] + ".label", "wb") as file:
    for y in range(top, bottom):
        file.write(pixels[(y * width + left) * 3:(y * width + right) * 3])
print(which, *(f"{v / scale:.1f}" for v in (right - left, bottom - top, off, gap)), "colored" if colored else "plain")
PY

EDGE=bottom SCALE=1 THEME=dark
label() { # name of the picture, by default a new one
  [[ -n ${1:-} ]] || picture screen || {
    echo "no picture"
    return
  }
  python3 "$WORK/label.py" "$WORK/${1:-screen}.ppm" "$EDGE" "$SCALE" "$THEME"
}

# A label at this icon, in the middle and 8 px from it. Its width stands in
# WIDE, and whether it is colored in COLORED.
at_icon() { # index
  local found which off gap
  found=$(label)
  read -r which WIDE _ off gap COLORED <<<"$found"
  [[ $which == "$1" ]] && python3 -c '
import sys
off, gap, scale = map(float, sys.argv[1:])
# The tip is a part of a pixel, and the place is a whole logical one.
sys.exit(not (abs(off) <= 1 and abs(gap - 8) <= 1 + 1 / scale))' "$off" "$gap" "$SCALE"
}

expect_label() { # index
  eventually at_icon "$1" || fail "no label at icon $1: $(label)"
  # Until the dock has stopped growing.
  sleep 0.4
  at_icon "$1" || fail "the label has not stayed at icon $1: $(label)"
}

expect_none() { eventually same_as rest || fail "not the picture of the dock at rest: $(label)"; }

resize() { # scale
  SCALE=$1
  ipc output "$FIRST" mode "$(python3 -c "print('%dx%d' % ($W * $1, $H * $1))")" scale "$1" >/dev/null
}

case_places() {
  local edge scale
  use_fonts all
  names Files "A Browser" Music
  for scale in 1 1.25 2; do
    resize "$scale"
    for edge in bottom left right; do
      begin "$edge at $scale: the name is beside its icon, and gone with the pointer"
      EDGE=$edge
      start "$(pins "$edge")"
      over "$edge" $SECOND_ICON 30
      expect_label 1
      over "$edge" $FIRST_ICON 30
      expect_label 0
      away
      expect_none
      stop_dock
    done
  done
  EDGE=bottom

  begin "whole scales only"
  use_fonts all MUELLE_WHOLE_SCALES=1
  start "$(pins bottom)"
  over bottom $SECOND_ICON 30
  expect_label 1
  stop_dock
  resize 1

  begin "the same in ARGB8888"
  local format
  for format in ABGR8888 ARGB8888; do
    use_fonts all
    if [[ $format == ARGB8888 ]]; then DOCK_ENV+=(MUELLE_ARGB8888=1); fi
    names "A 😀" "B 😀" "C 😀"
    start "$(pins bottom)"
    over bottom $SECOND_ICON 30
    expect_label 1
    picture $format
    stop_dock
  done
  cmp -s "$WORK/ABGR8888.ppm" "$WORK/ARGB8888.ppm" || fail "other colors"

  begin "at the end of the screen it stays on it, and still points at its icon"
  use_fonts all
  names "A name that is far longer than its icon is wide" B C
  resize 1
  W=320 H=200
  ipc output "$FIRST" mode 320x200 >/dev/null
  pointer size $W $H
  pointer move 160 20
  start_dock "$(pins bottom)"
  expect 1 ready
  over bottom $FIRST_ICON 30
  sleep 0.8
  picture screen
  python3 - "$WORK/screen.ppm" <<'PY' || fail "not on the screen: $(label screen)"
import re, sys
data = open(sys.argv[1], "rb").read()
header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
width, pixels = int(header[1]), data[header.end():]
# As in label.py.
plate = [round((c * 219 + back * 36) / 255) for c, back in zip((33, 33, 36), pixels)]
def is_plate(at):
    return all(abs(a - b) <= 1 for a, b in zip(pixels[at:at + 3], plate))
rows = [[x for x in range(width) if is_plate((y * width + x) * 3)] for y in range(120)]
rows = [row for row in rows if len(row) >= 6]
first, last = min(row[0] for row in rows), max(row[-1] for row in rows)
# The arrow: the last lines, over the grown first icon at about 87.
tip = rows[-1]
sys.exit(not (first <= 1 and last - first > 250 and last < width and 75 <= sum(tip) / len(tip) <= 95))
PY
  stop_dock
  W=1280 H=720
  ipc output "$FIRST" mode ${W}x$H >/dev/null
  pointer size $W $H
}

# Of the dock's surface, and at which scale.
last_size() { grep -E 'dock (shown|redrawn);' "$LOG" | tail -n 1 | sed 's/.*; \([0-9]*x[0-9]* at [0-9.]*\),.*/\1/'; }

# How many layers for what is beside a dock there are, and popups.
besides() {
  python3 - "$WORK/dock.log" <<'PY'
import re, sys
log = open(sys.argv[1]).read()
def there(new, kind):
    found = set()
    for made, gone in re.findall(new + rf"|{kind}[@#](\d+)\.destroy\(", log):
        found.add(made) if made else found.discard(gone)
    return len(found)
print(there(r"get_layer_surface\(.*?zwlr_layer_surface_v1[@#](\d+).*muelle-dock-beside", "zwlr_layer_surface_v1"),
      there(r"xdg_surface[@#]\d+\.get_popup\(.*?xdg_popup[@#](\d+)", "xdg_popup"))
PY
}

# One at the bottom that comes after the dock, for docks on the sides: what
# leaves the dock in the middle of the whole edge is not in the middle of what
# is free. (The first pixel of the screen has to stay empty.)
panel() {
  if command -v swaybar >/dev/null; then
    ipc bar beside mode dock >/dev/null
    expect "${W}x$((H - 40))" free_area "$FIRST"
  elif [[ -z ${SAID:-} ]]; then
    echo "- skipped: beside another panel (no swaybar)"
    SAID=1
  fi
}

# As in Hyprland, where a label beside a dock on the left is on a layer of its
# own.
case_beside() {
  local edge scale
  names Files "A Browser" Music
  use_fonts all MUELLE_BESIDE=1
  if command -v swaybar >/dev/null; then
    printf '%s\n' 'xwayland disable' 'output * mode 1280x720' 'bar beside {' \
      '  position bottom' '  height 40' '  mode invisible' '}' >"$WORK/sway.cfg"
    ipc reload >/dev/null
  fi
  for scale in 1 1.25; do
    resize "$scale"
    for edge in bottom left right; do
      [[ $edge == bottom ]] || panel
      begin "$edge at $scale, on a layer of its own: beside its icon, and gone with the pointer"
      EDGE=$edge
      start "$(pins "$edge")"
      expect '0 0' besides
      over "$edge" $SECOND_ICON 30
      expect_label 1
      expect '1 0' besides
      over "$edge" $FIRST_ICON 30
      expect_label 0
      expect_not_entered
      expect_idle
      away
      expect_none
      expect '0 0' besides
      stop_dock
      ipc bar beside mode invisible >/dev/null || true
    done
  done
  resize 1

  EDGE=left
  begin "the dock grows and shrinks under the pointer"
  start "$(pins left)"
  over left $SECOND_ICON 30
  expect_label 1
  local before app
  before=$(last_size)
  isolated_bg env WAYLAND_DISPLAY="$DISPLAY_SOCKET" "${CARGO_TARGET_DIR:-target}/debug/examples/client" other other
  app=$ISO_LAST
  size_is_other() { [[ $(last_size) != "$before" ]]; }
  eventually size_is_other || fail "still $before"
  kill "$app"
  expect "$before" last_size
  expect_label 1
  expect '1 0' besides
  stop_dock

  begin "it is not there while there is a menu"
  start "$(pins left)"
  over left $SECOND_ICON 30
  expect_label 1
  pointer right-press
  pointer right-release
  # Sway has no grab: one more surface that is no layer of this kind.
  expect '0 1' besides
  away
  pointer press
  pointer release
  expect '0 0' besides
  over left $SECOND_ICON 30
  expect_label 1
  stop_dock

  begin "a dock that hides has labels while it is there"
  : >"$WORK/dock.log"
  away
  start_dock "$(pins left '"autoHide": true')"
  expect 1 ready
  pointer move 0 $((H / 2))
  sleep 0.6
  over left $SECOND_ICON 30
  expect_label 1
  expect '1 0' besides
  away
  expect '0 0' besides
  stop_dock

  begin "whole scales only"
  use_fonts all MUELLE_BESIDE=1 MUELLE_WHOLE_SCALES=1
  start "$(pins left)"
  over left $SECOND_ICON 30
  expect_label 1
  stop_dock
  EDGE=bottom
}

# The label for a name, as the picture $2.
shot() { # name, picture
  names "$1" "$1" "$1"
  start "$(pins bottom)"
  over bottom $SECOND_ICON 30
  expect_label 1
  picture "$2"
  label "$2" >/dev/null
  stop_dock
}

# How many parts of a name have nothing between them from top to bottom.
strokes() { # picture, width
  python3 - "$WORK/$1.ppm.label" "$2" <<'PY'
import sys
data, width = open(sys.argv[1], "rb").read(), int(float(sys.argv[2]))
ink = [any(data[i] > 90 for i in range(x * 3, len(data), width * 3)) for x in range(width)]
print(sum(now and not before for before, now in zip([False] + ink, ink)))
PY
}

# Which end of a label its color is at.
colored_end() { # picture, width
  python3 - "$WORK/$1.ppm.label" "$2" <<'PY'
import sys
data, width = open(sys.argv[1], "rb").read(), int(float(sys.argv[2]))
places = [i // 3 % width for i in range(0, len(data), 3) if max(data[i:i + 3]) - min(data[i:i + 3]) > 60]
print("none" if not places else "left" if sum(places) / len(places) < width / 2 else "right")
PY
}

# Full, but for a letter that did not fit.
long_enough() { python3 -c 'import sys; sys.exit(not 300 <= float(sys.argv[1]) <= 320)' "$WIDE"; }

case_texts() {
  local joined
  use_fonts all
  begin "Arabic letters are joined, and Hindi ones combined"
  shot "بببب" joined
  expect 1 strokes joined "$WIDE"
  # The same letters, kept apart by joiners of no width.
  shot $'ب\u200cب\u200cب\u200cب' apart
  ! cmp -s "$WORK/joined.ppm.label" "$WORK/apart.ppm.label" || fail "Arabic: joined or not is the same"
  expect 4 strokes apart "$WIDE"
  shot "क्षक्ष" joined
  joined=$WIDE
  shot $'क्\u200cषक्\u200cष' apart
  python3 -c 'import sys; sys.exit(not float(sys.argv[1]) + 4 < float(sys.argv[2]))' "$joined" "$WIDE" ||
    fail "Hindi: $joined combined, $WIDE apart"

  begin "each letter has its own picture, and not the box for a missing one"
  shot "غغغغ" other
  shot "عععع" one
  ! cmp -s "$WORK/one.ppm.label" "$WORK/other.ppm.label" || fail "the same picture for other letters"

  begin "emoji have colors, and the text its direction"
  shot "😀 abc" ltr
  [[ $COLORED == colored ]] || fail "no colors"
  expect left colored_end ltr "$WIDE"
  shot "😀 ععع" rtl
  expect right colored_end rtl "$WIDE"
  # A heart that is only an emoji because the name says so, and a family.
  shot $'❤\ufe0f' heart
  [[ $COLORED == colored ]] || fail "the heart has no colors"

  begin "a long name ends at 320 px"
  shot "An application with a name that goes on and on and does not seem to end" long
  long_enough || fail "$WIDE wide"
  shot "تطبيق باسم طويل جدا يستمر ويستمر ويستمر ولا ينتهي أبدا على الإطلاق" long
  long_enough || fail "$WIDE wide"

  begin "a font for programs that has emoji without colors does not take them"
  use_fonts dejavu
  shot "😀 abc" dejavu
  [[ $COLORED == colored ]] || fail "no colors"

  begin "without a font for emoji the names are there all the same"
  use_fonts letters
  shot "😀 abc" letters
  [[ $COLORED == plain ]] || fail "colors from nowhere"

  local set
  for set in none broken; do
    begin "fonts: $set. The dock is there without labels, and says so once"
    use_fonts $set
    names A B C
    away
    start_dock "$(pins bottom)"
    expect 1 shown
    expect 1 grep -c "no labels: no font can be used" "$LOG"
    over bottom $SECOND_ICON 30
    sleep 0.6
    [[ $(label) == none ]] || fail "a label: $(label)"
    alive || fail "the dock has ended"
    [[ $(grep -c "no labels" "$LOG") == 1 ]] || fail "more than one line"
    stop_dock
  done

  begin "names that take more memory than one call has are drawn in the next ones"
  use_fonts all
  resize 2
  local id pinned=()
  for id in {0..15}; do
    printf '%s\n' '[Desktop Entry]' Type=Application "Name=$id$(printf '😀%.0s' {1..60})" Exec=true \
      >"$WORK/home/applications/$id.desktop"
    pinned+=("\"$id.desktop\"")
  done
  names Files Files Files
  away
  start "{\"pinned\": [$(IFS=,; echo "${pinned[*]}"), \"c.desktop\"]}" now
  eventually grep -q "labels ready: 17 of 17" "$LOG" || fail "$(grep 'labels ready' "$LOG")"
  (($(ready) > 1)) || fail "one call was enough: $(grep 'labels ready' "$LOG")"
  sleep 0.2
  picture rest
  # The last icon: 17 of them are a bar of 1026.
  pointer move $(((W + 1026) / 2 - 33)) $((H - 44))
  expect_label 16
  stop_dock
  resize 1
}

# No pointer has ever been on the label.
expect_not_entered() {
  python3 - "$WORK/dock.log" <<'PY' || fail "the label takes the pointer"
import re, sys
log = open(sys.argv[1]).read()
labels = set(re.findall(r"get_subsurface\W.*?, wl_surface[@#](\d+)", log))
entered = set(re.findall(r"wl_pointer[@#]\d+\.enter\W+\d+, wl_surface[@#](\d+)", log))
sys.exit(not labels or not entered or bool(labels & entered))
PY
}

case_changes() {
  local before
  use_fonts all
  names Files "A Browser" Music
  begin "a label costs no more than its drawing, and does not take the pointer"
  start "$(pins bottom)"
  over bottom $SECOND_ICON 30
  expect_label 1
  expect_idle
  # Onto the label.
  over bottom $SECOND_ICON -45
  expect_none
  expect_not_entered
  expect_idle
  stop_dock

  begin "without magnification the label comes and goes, and the dock is not drawn"
  start "$(pins bottom '"magnification": false')"
  before=$(drawings)
  over bottom $SECOND_ICON 30
  expect_label 1
  over bottom $THIRD_ICON 30
  expect_label 2
  expect_idle
  # shellcheck disable=SC2046 # four numbers
  pointer sweep $(at bottom 0 30) $(at bottom 186 30) 1
  over bottom $FIRST_ICON 30
  expect_label 0
  away
  expect_none
  [[ $before == "$(drawings)" ]] || fail "the dock was drawn"
  stop_dock

  begin "a pointer that stops after a quick motion has its label"
  start "$(pins bottom)"
  local round
  for round in 1 2 3; do
    # shellcheck disable=SC2046 # four numbers
    pointer sweep $(at bottom 0 30) $(at bottom 186 30) 1
    over bottom $((round % 2 ? THIRD_ICON : FIRST_ICON)) 30
    expect_label $((round % 2 ? 2 : 0))
  done
  stop_dock

  begin "labels that come while the pointer waits on an icon"
  over bottom $SECOND_ICON 30
  start "$(pins bottom)" now
  expect_label 1
  stop_dock

  begin "stopped while there is a label: exit code 0"
  start "$(pins bottom '"magnification": false')"
  over bottom $SECOND_ICON 30
  expect_label 1
  stop_dock
}

case_screens() {
  use_fonts all
  names Files "A Browser" Music
  begin "the scale changes under the pointer, and back"
  start "$(pins bottom)"
  over bottom $SECOND_ICON 30
  expect_label 1
  resize 2
  expect_label 1
  expect 2 ready
  resize 1
  expect_label 1
  away
  expect_none
  # The names were not drawn once more.
  expect 2 ready
  stop_dock

  begin "two outputs, each with labels of its own scale"
  start "$(pins bottom '"dockAllDisplays": true')"
  ipc create_output >/dev/null
  two_outputs() { [[ $(outputs | wc -w) == 2 ]]; }
  eventually two_outputs || fail "no second output"
  local second
  second=$(outputs | tr ' ' '\n' | grep -vx "$FIRST")
  ipc output "$FIRST" position 0 0 >/dev/null
  ipc output "$second" mode $((W * 2))x$((H * 2)) scale 2 position $W 0 >/dev/null
  eventually grep -q "labels ready: 3 of 3, at 2" "$LOG" || fail "no labels at 2"
  # Places are now parts of both.
  pointer size $((W * 2)) $H
  pointer move $((W + (W - 186) / 2 + SECOND_ICON)) $((H - 44))
  FIRST=$second SCALE=2 expect_label 1
  pointer move $(((W - 186) / 2 + FIRST_ICON)) $((H - 44))
  expect_label 0
  ipc output "$second" unplug >/dev/null
  expect "$FIRST" outputs
  pointer size $W $H
  over bottom $SECOND_ICON 30
  expect_label 1
  stop_dock

  begin "the theme changes under the pointer"
  start_bus "$WORK"
  start_portal "$WORK"
  DOCK_ENV+=(DBUS_SESSION_BUS_ADDRESS="$BUS")
  start "$(pins bottom)"
  over bottom $SECOND_ICON 30
  expect_label 1
  portal set org.freedesktop.appearance color-scheme u 2 >/dev/null
  THEME=light
  expect_label 1
  THEME=dark
  stop_dock
}

case_lasts() {
  local on off before after
  use_fonts all
  # The log of the protocol would be long, and slow the dock down.
  DOCK_ENV=("${DOCK_ENV[@]:1}")
  names "Files 😀" "A Browser with a long name" Music
  begin "labels come and go $TIMES times quickly and 40 times slowly: nothing piles up"
  start "$(pins bottom)"
  on=$(at bottom $SECOND_ICON 30) off="$((W / 2)) 200"
  # shellcheck disable=SC2046,SC2086 # two numbers each
  {
    pointer sweep $(at bottom 0 30) $(at bottom 186 30) 3
    pointer bounce $on $off 5 300
    expect_none
    sleep 0.3
    before=$(held)
    pointer_starts bounce $on $off "$TIMES" 20
    pointer_ends $((TIMES / 20 + 10))
    pointer_starts bounce $on $off 40 250
    pointer_ends 40
  }
  expect_none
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

invisible_cursor "$WORK/cursors"
OWN_HOME+=(XCURSOR_PATH="$WORK/cursors" XCURSOR_THEME=default XCURSOR_SIZE=24)
HEADLESS+=(WLR_NO_HARDWARE_CURSORS=1)

for part in "${@:-places beside texts changes screens lasts}"; do
  for one in $part; do
    isolate_stop
    rm -rf "${ISO_RUNTIME:?}"/*
    start_sway "$WORK" "${OWN_HOME[@]:1}" "${HEADLESS[@]}"
    FIRST=$(outputs)
    start_pointer "$WORK" $W $H
    echo "$one: $(sway --version), output $FIRST, ${W}x$H"
    case $one in
      places) case_places ;;
      beside) case_beside ;;
      texts) case_texts ;;
      changes) case_changes ;;
      screens) case_screens ;;
      lasts) case_lasts ;;
      *) fail "unknown part $one" ;;
    esac
  done
done
echo "$CASES checks passed"
