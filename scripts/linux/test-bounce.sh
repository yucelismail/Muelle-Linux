#!/usr/bin/env bash
# How often and when the icons of the built Linux dock bounce, in a compositor
# of its own without a screen.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   scripts/linux/test-bounce.sh        # in Sway
#   scripts/linux/test-bounce.sh kwin   # in KWin, if it is installed: only it
#                                       # tells of windows that ask for attention
#
# Needs dbus-daemon, and with KWin gdbus and python3-gi.
#
# Environment: IDLE (seconds in which nothing may happen, 3) and that of
# harness.sh.
set -euo pipefail

if [[ ${1:-} == kwin ]] && ! command -v gdbus >/dev/null; then
  echo "gdbus is not installed" >&2
  exit 1
fi
# shellcheck disable=SC2034 # for live.sh
KWIN_BUS=1
# shellcheck source=scripts/linux/live.sh
source "$(dirname "${BASH_SOURCE[0]}")/live.sh"
W=1280 H=720
[[ $KIND == sway ]] || start_pointer "$WORK" $W $H

# The app that is started waits as long as `delay` says, and then opens a
# window; or it ends without one.
cat >"$WORK/program" <<APP
#!/bin/bash
sleep "\$(cat "$WORK/delay")"
[[ ! -e "$WORK/crash" ]] || exit 1
exec "$CLIENT" "\$1" "\$1"
APP
chmod +x "$WORK/program"
for id in red yellow; do
  sed -i "s|^Exec=.*|Exec=\"$WORK/program\" $id|" "$DATA/applications/$id.desktop"
done
echo 0 >"$WORK/delay"

# The dock writes down each buffer that it draws, and when.
# shellcheck disable=SC2034 # for harness.sh
DOCK_ENV=(WAYLAND_DEBUG=1)
touch "$WORK/dock.log"
mark() { MARK=$(($(wc -c <"$WORK/dock.log") + 1)); }
# Seconds from the first buffer for the dock since `mark` to the last, and
# their number. Labels are not the dock.
motion() {
  python3 - "$WORK/dock.log" "$MARK" <<'PY'
import re, sys
data = open(sys.argv[1], "rb").read()
start = int(sys.argv[2]) - 1
text = data.decode(errors="replace")
labels = set(re.findall(r"get_subsurface\(.*?, wl_surface[@#](\d+)", text))
line = re.compile(r"\[\s*(\d+)[.,](\d+)\].*-> wl_surface[@#](\d+)\.attach\(")
times = [int(m[1]) + int(m[2]) / 1000 for m in line.finditer(data[start:].decode(errors="replace")) if m[3] not in labels]
# These clocks count microseconds in 32 bits, and begin anew every 71 minutes.
for i in range(1, len(times)):
    while times[i] < times[i - 1] - 2**31 / 1000:
        times[i] += 2**32 / 1000
print(f"{(times[-1] - times[0]) / 1000:.2f} {len(times)}" if times else "0 0")
PY
}
# Once the dock draws no more. One picture is not a bounce.
hops() {
  local before now seconds frames
  now=$(drawings)
  for _ in {1..60}; do
    before=$now
    sleep 0.35
    now=$(drawings)
    [[ $now != "$before" ]] || break
  done
  read -r seconds frames < <(motion)
  python3 -c "print(round($seconds / 0.7, 1) if $frames > 8 else 0)"
}
# The end may be a frame or two late.
bounces() { # times, what happens
  mark
  "${@:2}"
  sleep 0.2
  local got
  got=$(hops)
  python3 -c "import sys; sys.exit(not $1 - 0.1 <= $got <= $1 + 0.2)" || fail "expected $1 hops, got $got ($(motion))"
}
# Without the apps used last, the two icons stay where they are.
with() { # more settings
  python3 -c '
import json, sys
print(json.dumps(json.loads(sys.argv[1]) | {"showRecents": False} | json.loads(sys.argv[2])))' "$(pins red yellow)" "$1"
}
over() { # app
  case $1 in
    red) pointer move $((W / 2 - 30)) $((H - 41)) ;;
    yellow) pointer move $((W / 2 + 30)) $((H - 41)) ;;
  esac
  # Magnification is over.
  sleep 0.6
}
press() { # middle-
  pointer "${1:-}press"
  pointer "${1:-}release"
}
away_from_the_dock() {
  pointer move 5 5
  sleep 0.6
}
if [[ $KIND == sway ]]; then
  names() { ipc -t get_tree | python3 -c '
import json, sys
def walk(node):
    if node.get("pid"):
        print(node["name"])
    for child in node["nodes"] + node["floating_nodes"]:
        walk(child)
walk(json.load(sys.stdin))' | sort | xargs; }
  close_all() { ipc '[title=".*"]' kill >/dev/null; }
else
  names() { print "workspace.windowList().map((w) => w.caption).filter((c) => /^(red|yellow|blue)/.test(c)).sort().join(' ')"; }
  close_all() { script "workspace.windowList().filter((w) => /^(red|yellow|blue)/.test(w.caption)).forEach((w) => w.closeWindow());"; }
fi
nothing_open() {
  close_all
  expect "" names
  sleep 0.5
}
open_one() { tell "open $1 ${2:-$1}"; }

begin "the windows of the start do not bounce, nor do those that come soon after"
open_one blue
expect blue names
mark
start_dock "$(with '{}')"
expect 1 shown
sleep 1
open_one yellow
sleep 0.5
[[ $(hops) == 0 ]] || fail "bounced: $(motion)"
nothing_open
# CALM in src/bounce.rs.
sleep 9

begin "an app that something else opens hops once"
bounces 1 open_one yellow

begin "its second window does not"
bounces 0 open_one yellow yellow2

begin "nor does closing"
bounces 0 nothing_open

begin "an app that is not pinned hops where it appears"
bounces 1 open_one blue
nothing_open

begin "an icon bounces until its app is there, and comes down first"
over red
echo 1.7 >"$WORK/delay"
bounces 3 press
expect red names

begin "one more window of an open app is worth two hops"
echo 4 >"$WORK/delay"
bounces 2 press middle-
expect "red red" names
nothing_open

begin "a program that is not there ends it with the first hop"
mv "$WORK/program" "$WORK/gone"
bounces 1 press
mv "$WORK/gone" "$WORK/program"

begin "an app that never shows a window bounces for ten seconds"
echo 0 >"$WORK/delay"
: >"$WORK/crash"
bounces 15 press
rm "$WORK/crash"

begin "another click then starts it again"
echo 0.2 >"$WORK/delay"
bounces 1 press
expect red names
nothing_open
away_from_the_dock

if [[ $KIND == sway ]]; then
  # The highest row with the color of an icon, of all pictures that can be
  # taken in this time, and the lowest.
  heights() { # seconds, hex color
    local end
    end=$(python3 -c "import time; print(time.time() + $1)")
    while python3 -c "import sys, time; sys.exit(time.time() > $end)"; do
      picture screen
      python3 - "$WORK/screen.ppm" "$2" <<'PY'
import re, sys
data = open(sys.argv[1], "rb").read()
width, height = map(int, re.match(rb"P6\s+(\d+)\s+(\d+)", data).groups())
pixels, color = data[-width * height * 3:], bytes.fromhex(sys.argv[2])
print(next((y for y in range(height - 130, height) if color * 8 in pixels[y * width * 3:(y + 1) * width * 3]), "none"))
PY
    done | sort -n | sed -n '1p;$p' | xargs
  }
  begin "also the one that is magnified, while the pointer moves"
  echo 1 >"$WORK/delay"
  over red
  press
  (for x in 24 36 27 33 30; do
    sleep 0.1
    pointer move $((W / 2 - x)) $((H - 41))
  done) &
  # Until it is down again, however slow the pictures are.
  read -r top bottom < <(heights 1.8 ff0000)
  wait $!
  # 77 at its largest, and 24 more: 720 - 8 - 9 - 77 - 24.
  ((bottom >= 624 && bottom <= 630 && top >= 601 && top <= 606)) || fail "between $top and $bottom"
  expect red names
  nothing_open
  away_from_the_dock
  echo 0.2 >"$WORK/delay"

  begin "its label goes up with it, and comes down again"
  over red
  # The places that the label is given across the edge: the highest, the last.
  label_rows() {
    tail -c "+$MARK" "$WORK/dock.log" | sed -nE 's/.*wl_subsurface[@#][0-9]+\.set_position\([^,]+, (-?[0-9]+)\).*/\1/p' |
      awk 'NR == 1 || $1 < top {top = $1} {last = $1} END {print top + 0, last + 0}'
  }
  mark
  echo 1 >"$WORK/delay"
  press
  expect red names
  sleep 1
  read -r top bottom < <(label_rows)
  # Half an icon, and never so exactly at the top of the hop that a frame falls.
  ((bottom - top >= 21 && bottom - top <= 25)) || fail "between $top and $bottom"
  nothing_open
  away_from_the_dock
  echo 0.2 >"$WORK/delay"

  begin "it rises by half an icon, only the one, and is back where it was"
  still
  picture rest
  open_one yellow
  read -r top bottom < <(heights 0.6 ffff00)
  # 48 above the row at rest: 720 - 8 - 9 - 48.
  ((bottom <= 656 && top >= 630 && top <= 634)) || fail "between $top and $bottom"
  nothing_open
  still
  same_as rest || fail "the dock is not as it was"
  open_one yellow
  read -r top bottom < <(heights 0.6 ff0000)
  [[ "$top $bottom" == "655 655" ]] || fail "the other icon is between $top and $bottom"
  nothing_open
fi

if [[ $KIND == kwin ]]; then
  # How many pixels of the screen have the color of the red dot.
  dot() {
    isolated env DBUS_SESSION_BUS_ADDRESS="$BUS" python3 - "$WORK/shot" <<'PY'
import os, sys, time
from gi.repository import Gio, GLib
flags = Gio.DBusConnectionFlags
bus = Gio.DBusConnection.new_for_address_sync(
    os.environ["DBUS_SESSION_BUS_ADDRESS"], flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION, None, None)
with open(sys.argv[1], "wb+") as file:
    files = Gio.UnixFDList.new()
    body = GLib.Variant("(a{sv}h)", ({}, files.append(file.fileno())))
    name = "org.kde.KWin.ScreenShot2"
    answer, _ = bus.call_with_unix_fd_list_sync(
        "org.kde.KWin", "/org/kde/KWin/ScreenShot2", name, "CaptureWorkspace", body, None, 0, 5000, files, None)
    shot = answer.unpack()[0]
    size = shot["stride"] * shot["height"]
    # KWin writes it after the answer.
    for _ in range(200):
        if os.fstat(file.fileno()).st_size >= size:
            break
        time.sleep(0.01)
    file.seek(0)
    data = file.read(size)
if len(data) < size:
    sys.exit("no picture")
print("dot" if sum(data[i:i + 3] == b"\x3a\x45\xff" for i in range(0, size, 4)) > 40 else "none")
PY
  }
  asks() { script "find('$1').demandsAttention = ${2:-true};"; }
  open_one yellow
  open_one blue
  expect "blue yellow" names
  sleep 1.5
  begin "a window that asks for attention has three hops"
  expect none dot
  bounces 3 asks yellow
  expect dot dot

  begin "and no more as long as it asks"
  bounces 0 asks yellow

  begin "coming to the front ends it, and it can ask again"
  bounces 0 script "workspace.activeWindow = find('yellow');"
  expect false print "find('yellow').demandsAttention"
  expect none dot
  script "workspace.activeWindow = find('blue');"
  sleep 0.5
  bounces 3 asks yellow

  begin "going to another desktop and back is no news"
  script "workspace.createDesktop(1, 'two');"
  bounces 0 script "workspace.currentDesktop = workspace.desktops[1];"
  expect none dot
  bounces 0 script "workspace.currentDesktop = workspace.desktops[0];"
  expect dot dot
  nothing_open
fi

begin "afterwards nothing moves"
alive || fail "the dock is gone"
sleep 5
expect_idle
stop_dock

begin "the setting is for apps that open"
rm -f "$WORK/dock.log"
start_dock "$(with '{"bounceOnOpen": false}')"
expect 1 shown
sleep 10.5
bounces 0 open_one yellow
over red
bounces 0 press
expect "red yellow" names
if [[ $KIND == kwin ]]; then
  away_from_the_dock
  script "workspace.activeWindow = find('red');"
  sleep 0.5
  bounces 3 asks yellow
fi
stop_dock
close_all
expect "" names

begin "after a start without windows the first one is new"
rm -f "$WORK/dock.log"
away_from_the_dock
start_dock "$(with '{}')"
expect 1 shown
sleep 10.5
bounces 1 open_one yellow
stop_dock
close_all
kill "$WINDOWS"

echo "$CASES cases passed ($KIND)"
