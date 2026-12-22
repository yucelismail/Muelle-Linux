#!/usr/bin/env bash
# Phase 2 spike (h): runs `h-label` against KWin, Sway and Hyprland. For each
# compositor and scale it prints whether a label that is a subsurface outside
# the dock's surface is on screen, whether its one-pixel lines stay sharp,
# whether the dock stays where it was, and who gets a click on the label with
# an empty input region and, for comparison, with a full one.
#
# KWin runs on its virtual backend, Sway on its headless one, Hyprland nested
# in a virtual KWin (see d-windows-test.sh). Everything is isolated
# (isolate.sh) and stopped on exit.
#
# Usage (from the repository root, after
# `cargo build -p spikes-linux --bin h-label --bin e-edge`; e-edge moves the
# pointer):
#   spikes/linux/h-label-test.sh [kwin] [sway] [hyprland]     # default: all
#
# Environment: BIN (default target/debug/h-label; e-edge is next to it),
# SCALES ("1 1.25 1.5"), SHOTS (a directory that keeps the pictures).
# Needs grim and python3, for KWin also dbus-daemon and python3-gi, for
# Hyprland beside an NVIDIA card also bubblewrap.
set -euo pipefail

# shellcheck source=spikes/linux/isolate.sh
source "$(dirname "${BASH_SOURCE[0]}")/isolate.sh"

BIN=$(realpath "${BIN:-target/debug/h-label}")
SCALES=${SCALES:-1 1.25 1.5}
WORK=$(mktemp -d)
cleanup_work() { rm -rf "$WORK"; }
ISO_CLEANUP=cleanup_work
isolate_init "$WORK/rt"
mkdir -p "$WORK/home/applications" "$WORK/bin"
OWN_HOME=(env HOME="$WORK/home" XDG_CONFIG_HOME="$WORK/home" XDG_CACHE_HOME="$WORK/home"
  XDG_DATA_HOME="$WORK/home" XDG_STATE_HOME="$WORK/home")
# Whole logical pixels at every scale below.
W=1200 H=900

# KWin grants fake input only to a program named in a desktop file.
cp "$(dirname "$BIN")/e-edge" "$WORK/bin/driver"
printf '[Desktop Entry]\nType=Application\nName=Spike driver\nExec=%s\nNoDisplay=true\nX-KDE-Wayland-Interfaces=org_kde_kwin_fake_input\n' \
  "$WORK/bin/driver" >"$WORK/home/applications/spike-driver.desktop"
# A bus that can start nothing.
cat >"$WORK/bus.conf" <<C
<busconfig>
  <type>session</type>
  <listen>unix:path=$WORK/rt/testbus</listen>
  <policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy>
</busconfig>
C
cat >"$WORK/kwin-shot.py" <<'PY'
import os, sys, threading
from gi.repository import Gio, GLib
bus = Gio.DBusConnection.new_for_address_sync(
    sys.argv[1], Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
    | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None)
read, write = os.pipe()
fds = Gio.UnixFDList.new()
index = fds.append(write)
os.close(write)
data = []
reader = threading.Thread(target=lambda: data.append(os.fdopen(read, "rb").read()))
reader.start()
reply, _ = bus.call_with_unix_fd_list_sync(
    "org.kde.KWin", "/org/kde/KWin/ScreenShot2", "org.kde.KWin.ScreenShot2",
    "CaptureActiveScreen",
    GLib.Variant("(a{sv}h)", ({"native-resolution": GLib.Variant("b", True)}, index)),
    None, Gio.DBusCallFlags.NONE, 10000, fds, None)
del fds
info = reply.unpack()[0]
reader.join(10)
w, h, stride = info["width"], info["height"], info["stride"]
# QImage's 32-bit formats: blue, green, red, alpha in memory.
assert info["format"] in (4, 5, 6), info
out = bytearray(b"P6\n%d %d\n255\n" % (w, h))
for y in range(h):
    row = data[0][y * stride:y * stride + w * 4]
    rgb = bytearray(w * 3)
    rgb[0::3], rgb[1::3], rgb[2::3] = row[2::4], row[1::4], row[0::4]
    out += rgb
open(sys.argv[2], "wb").write(out)
PY
# Where the dock is, where the label is, and how it was drawn.
cat >"$WORK/look.py" <<'PY'
import re, sys
data = open(sys.argv[1], "rb").read()
head = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
w, h = int(head[1]), int(head[2])
px = data[head.end():]
dock, below = b"\x1c\x1c\x22", b"\x30\x50\x80"
black, white = b"\0\0\0", b"\xff\xff\xff"
boxes, colors = {}, {}
# Only the lower half: Hyprland shows its own notices at the top.
for y in range(h // 2, h):
    row = px[y * w * 3:(y + 1) * w * 3]
    if row == below * w:
        continue
    for x in range(w):
        p = row[x * 3:x * 3 + 3]
        if p == below:
            continue
        kind = "dock" if p == dock else "label"
        b = boxes.setdefault(kind, [x, y, x, y])
        b[0], b[1], b[2], b[3] = min(b[0], x), min(b[1], y), max(b[2], x), max(b[3], y)
        if kind == "label":
            colors[p] = colors.get(p, 0) + 1
def box(kind):
    b = boxes.get(kind)
    return f"{b[2]-b[0]+1}x{b[3]-b[1]+1}+{b[0]}+{b[1]}" if b else "none"
text = f"dock {box('dock')}, label {box('label')}"
if "label" in boxes:
    x0, y0, x1, y1 = boxes["label"]
    at = lambda x, y: px[(y * w + x) * 3:(y * w + x) * 3 + 3]
    gray = sum(n for c, n in colors.items() if c not in (black, white))
    top, low = y0 + 3, y1 - 3
    same_x = sum(at(x, top) == at(x + 1, top) for x in range(x0, x1))
    middle = (y0 + y1) // 2
    same_y = sum(at(x0 + 3, y) == at(x0 + 3, y + 1) for y in range(middle + 2, y1))
    text += f", other colors {gray} of {sum(colors.values())}, doubled columns {same_x}, rows {same_y}"
print(text)
PY

fail() {
  echo "$1" >&2
  [[ -n ${2:-} ]] && tail -n 30 "$2" >&2
  exit 1
}

wait_socket() { # name, log
  for _ in $(seq 100); do [[ -S $ISO_RUNTIME/$1 ]] && return; sleep 0.1; done
  fail "no socket $1:" "$2"
}

wait_line() { # pattern, file
  for _ in $(seq 100); do grep -q "$1" "$2" 2>/dev/null && return; sleep 0.05; done
  fail "no \"$1\" in ${2##*/}:" "$2"
}

client() { # log name, arguments of h-label; its pid is in $ISO_LAST
  local log=$WORK/$1.log
  shift
  # Appended to, because `cases` empties the log of a client that runs.
  : >"$log"
  isolated_bg env WAYLAND_DISPLAY="$DISPLAY_NAME" "$BIN" "$@" >>"$log" 2>&1
  wait_line event=ready "$log"
  sleep 0.4
  # A compositor at another scale than the one asked for proves nothing.
  tail -n 1 "$log" | grep -qxE ".* scale=$SCALE" || fail "not at scale $SCALE:" "$log"
}

stop() { # pid
  kill "$1" 2>/dev/null || true
  wait "$1" 2>/dev/null || true
}

look() { # name of the picture
  shot "$WORK/shot.ppm"
  if [[ -n ${SHOTS:-} ]]; then
    mkdir -p "$SHOTS"
    cp "$WORK/shot.ppm" "$SHOTS/$NAME-$SCALE-$1.ppm"
  fi
  python3 "$WORK/look.py" "$WORK/shot.ppm"
}

click() { # logical x, y
  local size
  size=$(python3 -c "print(round($W / $SCALE), round($H / $SCALE))")
  printf '%s\n' "abs 20 20 $size" "wait 50" "abs $1 $2 $size" "wait 50" down "wait 30" up "wait 100" |
    isolated env WAYLAND_DISPLAY="$DISPLAY_NAME" timeout 20 "$WORK/bin/driver" --drive >/dev/null
}

got() { # log name: the surfaces that saw the pointer and the click
  sort -u "$WORK/$1.log" | grep -oE '(enter|press) surface=[a-z]+' | sed 's/ surface=/ /' | tr '\n' ',' || true
}

cases() { # uses DISPLAY_NAME, NAME, SCALE, shot()
  local place x y below
  client below --below
  below=$ISO_LAST
  client dock
  echo "$NAME $SCALE: without a label: $(look none)"
  stop "$ISO_LAST"
  # At 1.25 only multiples of 4 fall on whole pixels.
  for place in 12,-44 10,-44 11,-43 13,-41; do
    client dock --label "$place"
    echo "$NAME $SCALE: label at $place: $(look "$place")"
    stop "$ISO_LAST"
  done
  # The middle of a label at 12,-44 over a dock of 400x100.
  x=$(python3 -c "print(round($W / $SCALE / 2 - 200 + 12 + 60))")
  y=$(python3 -c "print(round($H / $SCALE - 100 - 44 + 16))")
  for input in empty full; do
    : >"$WORK/below.log"
    client dock --label 12,-44 --input "$input"
    click "$x" "$y"
    echo "$NAME $SCALE: click on the label, input region $input: under it: $(got below) dock's process: $(got dock)"
    stop "$ISO_LAST"
  done
  stop "$below"
}

finish() {
  isolate_stop
  rm -rf "$ISO_RUNTIME"/wayland-* "$ISO_RUNTIME"/host* "$ISO_RUNTIME"/kwin* "$ISO_RUNTIME"/hypr \
    "$ISO_RUNTIME"/sway-ipc.* "$ISO_RUNTIME"/testbus
}

start_kwin() { # socket, more arguments
  local socket=$1
  shift
  isolated_bg "${OWN_HOME[@]}" "${KWIN_ENV[@]}" kwin_wayland --virtual --socket "$socket" \
    --width "$W" --height "$H" --no-lockscreen "$@" >"$WORK/kwin.log" 2>&1
  wait_socket "$socket" "$WORK/kwin.log"
  sleep 1
}

run_kwin() {
  NAME=KWin DISPLAY_NAME=kwin
  isolated_bg dbus-daemon --nofork --config-file="$WORK/bus.conf"
  wait_socket testbus /dev/null
  # KWin's own switch for tests; this KWin and its bus are ours alone.
  KWIN_ENV=(env DBUS_SESSION_BUS_ADDRESS="unix:path=$ISO_RUNTIME/testbus"
    KWIN_SCREENSHOT_NO_PERMISSION_CHECKS=1)
  shot() { isolated python3 "$WORK/kwin-shot.py" "unix:path=$ISO_RUNTIME/testbus" "$1"; }
  # `--scale` is lost: KWin writes down the new output with scale 1. So the
  # scale goes into that file, for a second start.
  start_kwin kwin
  local config=$WORK/home/kwinoutputconfig.json
  for _ in $(seq 50); do [[ -s $config ]] && break; sleep 0.1; done
  stop "$ISO_LAST"
  rm -f "$ISO_RUNTIME"/kwin*
  sed -i -E "s/\"scale\": [0-9.]+/\"scale\": $SCALE/" "$config"
  start_kwin kwin
  cases
  finish
}

run_sway() {
  NAME=Sway DISPLAY_NAME=wayland-1
  printf '%s\n' 'xwayland disable' "output HEADLESS-1 mode ${W}x$H scale $SCALE" >"$WORK/sway.cfg"
  isolated_bg "${OWN_HOME[@]}" WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 \
    WLR_RENDERER="${WLR_RENDERER:-pixman}" sway --unsupported-gpu -c "$WORK/sway.cfg" \
    >"$WORK/sway.log" 2>&1
  wait_socket "$DISPLAY_NAME" "$WORK/sway.log"
  shot() { isolated env WAYLAND_DISPLAY="$DISPLAY_NAME" grim -t ppm "$1"; }
  sleep 0.5
  cases
  finish
}

run_hyprland() {
  NAME=Hyprland
  # Nested, Hyprland gets no buffers from NVIDIA's driver and shows nothing.
  # Where there is such a card, both compositors see only the other one.
  local node mesa=(env) W=$W H=$H
  if grep -qsx 0x10de /sys/class/drm/renderD*/device/vendor; then
    mesa=(bwrap --die-with-parent --dev-bind / /)
    for node in /sys/class/drm/card[0-9] /sys/class/drm/renderD*; do
      if grep -qsx 0x10de "$node/device/vendor"; then
        mesa+=(--dev-bind /dev/null "/dev/dri/${node##*/}")
      fi
    done
    mesa+=(env __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json)
  fi
  KWIN_ENV=("${mesa[@]}")
  cat >"$WORK/hypr.conf" <<C
monitor = ,${W}x${H}@60,0x0,$SCALE
misc {
  disable_hyprland_logo = true
  disable_splash_rendering = true
}
animations {
  enabled = false
}
ecosystem {
  no_update_news = true
  no_donation_nag = true
}
C
  start_kwin host
  isolated_bg "${OWN_HOME[@]}" WAYLAND_DISPLAY=host LIBSEAT_BACKEND=none \
    HYPRLAND_NO_CRASHREPORTER=1 "${mesa[@]}" Hyprland -c "$WORK/hypr.conf" >"$WORK/hypr.log" 2>&1
  DISPLAY_NAME=wayland-1
  wait_socket "$DISPLAY_NAME" "$WORK/hypr.log"
  local signature monitor=
  signature=$(basename "$ISO_RUNTIME"/hypr/*)
  ipc() { isolated env HYPRLAND_INSTANCE_SIGNATURE="$signature" hyprctl "$@"; }
  # Some starts get no nested output from KWin (see d-windows-test.sh).
  for i in $(seq 60); do
    monitor=$(ipc monitors -j 2>/dev/null | grep -m 1 -oP '"name": "\K[^"]+' || true)
    [[ -n $monitor ]] && break
    [[ $i == 30 ]] && ipc output create headless >/dev/null
    sleep 0.1
  done
  [[ -n $monitor ]] || fail "Hyprland has no monitor:" "$WORK/hypr.log"
  # The size of its window in KWin; it takes no other mode.
  read -r W H < <(ipc monitors | grep -m 1 -oP '^\s+\K\d+x\d+(?=@)' | tr x ' ')
  shot() { isolated env WAYLAND_DISPLAY="$DISPLAY_NAME" grim -t ppm "$1"; }
  sleep 0.5
  cases
  finish
}

for name in "${@:-kwin sway hyprland}"; do
  for one in $name; do
    for SCALE in $SCALES; do
      case $one in
        kwin) run_kwin ;;
        sway) run_sway ;;
        hyprland) run_hyprland ;;
        *) fail "unknown compositor $one" ;;
      esac
    done
  done
done
left=$(isolated_pids)
echo "left_running=${left:-none}"
