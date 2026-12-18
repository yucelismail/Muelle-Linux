#!/usr/bin/env bash
# Phase 0 spike (e): runs `e-edge` against KWin, Sway and Hyprland and moves a
# virtual pointer to the bottom edge. For each compositor it prints whether
# and how fast the hidden dock wakes, how often the process runs while
# nothing happens and while the pointer moves elsewhere, and what a dwell, a
# fullscreen window, another panel, a held button, a fractional scale and a
# second output do to the trigger. On KWin also its own screen edge protocol.
#
# KWin runs on its virtual backend, Sway on its headless one, Hyprland nested
# in a virtual KWin (see d-windows-test.sh). Everything is isolated
# (isolate.sh: private runtime directory, no session bus) and stopped on exit.
#
# Usage (from the repository root, after
# `cargo build -p spikes-linux --bin e-edge`):
#   spikes/linux/e-edge-test.sh [kwin] [sway] [hyprland]     # default: all
#
# Environment: BIN (default target/debug/e-edge), TERMINAL (foot), ROUNDS
# (wake-ups measured, 20), IDLE (seconds of each idle measurement, 10), LOGS
# (a directory that keeps every log).
set -euo pipefail

# shellcheck source=spikes/linux/isolate.sh
source "$(dirname "${BASH_SOURCE[0]}")/isolate.sh"

BIN=$(realpath "${BIN:-target/debug/e-edge}")
TERMINAL=${TERMINAL:-foot}
ROUNDS=${ROUNDS:-20}
IDLE=${IDLE:-10}
WORK=$(mktemp -d)
cleanup_work() {
  if [[ -n ${LOGS:-} ]]; then
    mkdir -p "$LOGS"
    cp "$WORK"/*.log "$LOGS"/ 2>/dev/null || true
  fi
  rm -rf "$WORK"
}
ISO_CLEANUP=cleanup_work
isolate_init "$WORK/rt"
mkdir -p "$WORK/home/applications" "$WORK/bin"
# The compositors must not read or write the user's configuration.
OWN_HOME=(env HOME="$WORK/home" XDG_CONFIG_HOME="$WORK/home" XDG_CACHE_HOME="$WORK/home"
  XDG_DATA_HOME="$WORK/home" XDG_STATE_HOME="$WORK/home")
W=1600 H=900
DISPLAY_NAME='' DOCK='' DOCK_LOG='' N=0

# KWin grants fake input only to a program named in a desktop file. The
# driver is a copy under its own path, so the dock itself stays unprivileged.
cp "$BIN" "$WORK/bin/driver"
printf '[Desktop Entry]\nType=Application\nName=Spike driver\nExec=%s\nNoDisplay=true\nX-KDE-Wayland-Interfaces=org_kde_kwin_fake_input\n' \
  "$WORK/bin/driver" >"$WORK/home/applications/spike-driver.desktop"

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

start_driver() { # log name
  DRIVE_LOG=$WORK/$1-driver.log
  rm -f "$WORK/drive"
  mkfifo "$WORK/drive"
  # Read and write, so that opening the pipe does not wait for the other end.
  exec 9<>"$WORK/drive"
  # bash gives a background job /dev/null as its input, so the pipe is opened
  # inside it.
  # shellcheck disable=SC2016 # expanded by the inner shell
  isolated_bg env WAYLAND_DISPLAY="$DISPLAY_NAME" \
    bash -c 'exec "$0" --drive <"$1"' "$WORK/bin/driver" "$WORK/drive" >"$DRIVE_LOG" 2>&1
  wait_line drive=ready "$DRIVE_LOG"
}

drv() { # commands, each waited for
  local cmd before
  for cmd in "$@"; do
    before=$(wc -l <"$DRIVE_LOG")
    echo "$cmd" >&9
    until [[ $(wc -l <"$DRIVE_LOG") -gt $before ]]; do sleep 0.005; done
  done
}

# The pointer first leaves the edge, where the previous case may have left it:
# a trigger that maps under the pointer gets an enter at once.
start_dock() { # arguments of e-edge
  middle
  N=$((N + 1))
  DOCK_LOG=$WORK/$NAME-dock-$N.log
  isolated_bg env WAYLAND_DISPLAY="$DISPLAY_NAME" "$BIN" "$@" >"$DOCK_LOG" 2>&1
  DOCK=$ISO_LAST
  wait_line "${READY:-event=ready}" "$DOCK_LOG"
  sleep 0.2
}

stop() { # pid
  kill "$1" 2>/dev/null || true
  wait "$1" 2>/dev/null || true
}

open_window() { # app id, arguments of the terminal
  local id=$1
  shift
  isolated_bg "${OWN_HOME[@]}" WAYLAND_DISPLAY="$DISPLAY_NAME" \
    "$TERMINAL" --app-id "$id" "$@" sleep 300 >"$WORK/window.log" 2>&1
  WINDOW=$ISO_LAST
  sleep 1
}

middle() { drv "abs $((W / 2)) $((H / 2)) $W $H" "wait 60"; }

seen() { # pattern: yes or no in the dock's log
  if grep -q "$1" "$DOCK_LOG"; then echo yes; else echo no; fi
}

shows() { grep -c event=show "$DOCK_LOG" || true; }

# The pointer goes to the edge the way a hand does: relative motion that the
# compositor stops at the end of the output.
touch_edge() {
  middle
  drv "rel 0 5000" "wait ${1:-150}"
}

runs() { # how often the kernel has scheduled the dock so far
  awk '/ctxt_switches/ {s += $2} END {print s}' "/proc/$DOCK/status"
}

# From each `rel 0 5000` to the enter, from there to the dock's first frame,
# and from the leave to the hide; medians and maxima in ms.
timings() {
  cat "$DRIVE_LOG" "$DOCK_LOG" | sed 's/^t=//' | sort -n | python3 -c '
import statistics, sys
pushed = entered = left = None
out = {"push_to_enter": [], "enter_to_first_frame": [], "leave_to_hide": []}
for line in sys.stdin:
    at, _, what = line.partition(" ")
    at = int(at) / 1000
    if what.startswith("drive=rel 0 5000"): pushed = at
    elif what.startswith("event=enter surface=trigger") and pushed:
        out["push_to_enter"].append(at - pushed); entered, pushed = at, None
    elif what.startswith("event=first_frame") and entered:
        out["enter_to_first_frame"].append(at - entered); entered = None
    elif what.startswith("event=leave"): left = at
    elif what.startswith("event=hide") and left:
        out["leave_to_hide"].append(at - left); left = None
for name, v in out.items():
    print(f"  {name}: n={len(v)}" + (f" median={statistics.median(v):.2f} max={max(v):.2f} ms" if v else ""))'
}

case_wake() {
  echo "== $NAME: wake, $ROUNDS times"
  start_dock
  for _ in $(seq "$ROUNDS"); do
    touch_edge
    drv "rel 0 -400" "wait 450"
  done
  timings
  echo "  dock got the pointer while it did not move: $(seen 'event=enter surface=dock')"
  echo "== $NAME: runs of the process in $IDLE s"
  local before
  before=$(runs)
  sleep "$IDLE"
  echo "  hidden, pointer still: $(($(runs) - before))"
  before=$(runs)
  drv "sweep 2 0 $((IDLE * 25)) 20" "sweep -2 0 $((IDLE * 25)) 20"
  echo "  hidden, pointer moving elsewhere at 50 Hz: $(($(runs) - before))"
  grep -E 'VmRSS|RssAnon' "/proc/$DOCK/status" | tr -s '\t ' ' ' | sed 's/^/  /'
  before=$(shows)
  drv "abs 20 $((H / 2)) $W $H" "rel 0 5000" "wait 200"
  echo "  shows when the pointer is on the edge beside the dock (x=20): $(($(shows) - before))"
  stop "$DOCK"
}

case_dwell() {
  echo "== $NAME: dwell of 180 ms"
  start_dock --dwell 180
  touch_edge 60
  drv "rel 0 -400" "wait 400"
  echo "  60 ms on the edge shows the dock: $(seen event=show)"
  touch_edge 400
  echo "  400 ms on the edge shows the dock: $(seen event=show)"
  stop "$DOCK"
}

case_fullscreen() {
  local layer order
  for order in dock-first window-first; do
    for layer in top overlay; do
      if [[ $order == window-first ]]; then open_window spike-full --fullscreen; fi
      start_dock --layer "$layer"
      if [[ $order == dock-first ]]; then open_window spike-full --fullscreen; fi
      touch_edge 300
      echo "== $NAME: over a fullscreen window, $order, layer $layer: trigger $(seen 'enter surface=trigger'), dock frame $(seen first_frame)$(fullscreen_windows)"
      stop "$DOCK"
      stop "$WINDOW"
    done
  done
}

case_panel() {
  local panel log args order
  for order in panel-first panel-last; do
    for args in "--zone 0" "--zone -1" "--zone -1 --layer overlay"; do
      log=$WORK/$NAME-panel.log
      if [[ $order == panel-first ]]; then
        isolated_bg env WAYLAND_DISPLAY="$DISPLAY_NAME" "$BIN" --panel 30 >"$log" 2>&1
        panel=$ISO_LAST
        wait_line event=ready "$log"
        sleep 0.2
      fi
      # shellcheck disable=SC2086 # the words of $args are separate arguments
      start_dock $args
      if [[ $order == panel-last ]]; then
        isolated_bg env WAYLAND_DISPLAY="$DISPLAY_NAME" "$BIN" --panel 30 >"$log" 2>&1
        panel=$ISO_LAST
        wait_line event=ready "$log"
        sleep 0.2
      fi
      touch_edge
      echo "== $NAME: 30 px panel on the same edge, $order, $args: trigger $(seen 'enter surface=trigger')"
      stop "$DOCK"
      stop "$panel"
    done
  done
}

case_button() {
  open_window spike-grab --maximized
  start_dock
  drv down "rel 0 5000" "wait 300"
  echo "== $NAME: button held since a window: trigger $(seen 'enter surface=trigger')"
  drv up "wait 200"
  echo "  after the release, without moving: trigger $(seen 'enter surface=trigger')"
  drv "rel 3 0" "wait 100"
  echo "  after moving 3 px along the edge: trigger $(seen 'enter surface=trigger')"
  stop "$DOCK"
  stop "$WINDOW"
}

case_scale() { # needs set_scale
  local scale
  for scale in 1.25 1.5 1.75 2; do
    set_scale "$scale"
    sleep 0.5
    start_dock
    touch_edge
    echo "== $NAME: scale $scale: trigger $(seen 'enter surface=trigger'), $(grep -o 'trigger .*x=.*' "$DOCK_LOG" | head -n 1)"
    stop "$DOCK"
  done
  set_scale 1
  sleep 0.5
}

case_outputs() { # needs second_output: adds one under the first, same size
  start_dock
  second_output
  sleep 1
  echo "== $NAME: second output below the first: triggers on $(grep -o 'ready.*output=[^ ]*' "$DOCK_LOG" | cut -d= -f3 | sort -u | tr '\n' ' ')"
  local full=$((2 * H)) fast start before
  drv "abs $((W / 2)) $((H / 2)) $W $full" "wait 60" "rel 0 5000" "wait 300"
  echo "  bottom of the lower one: $(grep 'enter surface=trigger' "$DOCK_LOG" | grep -o 'output=[^ ]*' | tr '\n' ' ')"
  drv "abs $((W / 2)) $((H / 2)) $W $full" "wait 600"
  # The shared edge does not stop the pointer, so it can jump the trigger.
  for fast in 1 5 20; do
    before=$(shows)
    for start in 0 1 2 3 4 5 6 7 8 9; do
      drv "abs $((W / 2)) $((H - 100 + start)) $W $full" "wait 20" "sweep 0 $fast $((200 / fast)) 2" "wait 400"
    done
    echo "  crossing the shared edge in steps of $fast px, 10 times: shown $(($(shows) - before)) times"
  done
  stop "$DOCK"
}

# KWin's own edge wants the pointer to keep pushing, so the pointer moves down
# in 30 steps over 300 ms after it has reached the edge.
kde_visits() {
  local before
  before=$(grep -c 'enter surface=dock' "$DOCK_LOG" || true)
  for _ in $(seq 5); do
    touch_edge 400
    drv "rel 0 -400" "wait 500"
  done
  echo "  5 visits, one push each: the dock came $(($(grep -c 'enter surface=dock' "$DOCK_LOG") - before)) times"
  before=$(grep -c 'enter surface=dock' "$DOCK_LOG" || true)
  for _ in $(seq 5); do
    touch_edge 0
    drv "sweep 0 5 30 10" "wait 100" "rel 0 -400" "wait 500"
  done
  echo "  5 visits, pushing for 300 ms: the dock came $(($(grep -c 'enter surface=dock' "$DOCK_LOG") - before)) times"
}

case_kde() {
  echo "== $NAME: kde_screen_edge_manager_v1, offered to a normal client"
  READY=event=kde_activate start_dock --mode kde
  kde_visits
  local before
  before=$(runs)
  sleep "$IDLE"
  echo "  runs in $IDLE s, hidden: $(($(runs) - before))"
  open_window spike-full --fullscreen
  echo "== $NAME: the same over a fullscreen window"
  kde_visits
  stop "$WINDOW"
  stop "$DOCK"
}

common_cases() {
  case_wake
  case_dwell
  case_fullscreen
  case_panel
  case_button
}

finish() {
  exec 9>&-
  isolate_stop
  rm -rf "$ISO_RUNTIME"/wayland-* "$ISO_RUNTIME"/host* "$ISO_RUNTIME"/hypr "$ISO_RUNTIME"/sway-ipc.*
}

fullscreen_windows() { :; } # replaced where the compositor can tell

start_kwin() { # socket, more arguments
  local socket=$1
  shift
  isolated_bg "${OWN_HOME[@]}" env -u KWIN_WAYLAND_NO_PERMISSION_CHECKS kwin_wayland --virtual \
    --socket "$socket" --width "$W" --height "$H" --no-lockscreen "$@" >"$WORK/kwin.log" 2>&1
  wait_socket "$socket" "$WORK/kwin.log"
  sleep 1
}

run_kwin() {
  NAME=KWin
  DISPLAY_NAME=kwin
  kwin_wayland --version 2>/dev/null
  start_kwin kwin
  start_driver KWin
  common_cases
  case_kde
  finish
}

run_sway() {
  NAME=Sway
  DISPLAY_NAME=wayland-1
  echo "output HEADLESS-1 mode ${W}x${H}@60Hz position 0 0" >"$WORK/sway.cfg"
  isolated_bg "${OWN_HOME[@]}" WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 \
    sway -c "$WORK/sway.cfg" >"$WORK/sway.log" 2>&1
  wait_socket "$DISPLAY_NAME" "$WORK/sway.log"
  local sock
  sock=$(echo "$ISO_RUNTIME"/sway-ipc.*.sock)
  ipc() { isolated env SWAYSOCK="$sock" swaymsg "$@" >/dev/null; }
  set_scale() { ipc output HEADLESS-1 scale "$1"; }
  second_output() {
    ipc create_output
    ipc output HEADLESS-2 mode "${W}x${H}@60Hz" position 0 "$H"
  }
  sway --version
  start_driver Sway
  common_cases
  case_scale
  case_outputs
  finish
}

run_hyprland() {
  NAME=Hyprland
  cat >"$WORK/hypr.conf" <<C
monitor = ,${W}x${H}@60,0x0,1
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
  # No seat backend: without its parent display Hyprland would otherwise try
  # to open the real GPU and input devices.
  isolated_bg "${OWN_HOME[@]}" WAYLAND_DISPLAY=host LIBSEAT_BACKEND=none \
    HYPRLAND_NO_CRASHREPORTER=1 Hyprland -c "$WORK/hypr.conf" >"$WORK/hypr.log" 2>&1
  DISPLAY_NAME=wayland-1
  wait_socket "$DISPLAY_NAME" "$WORK/hypr.log"
  local signature monitor=
  signature=$(basename "$ISO_RUNTIME"/hypr/*)
  ipc() { isolated env HYPRLAND_INSTANCE_SIGNATURE="$signature" hyprctl "$@"; }
  # Some starts get no nested output from KWin (see d-windows-test.sh).
  for i in $(seq 60); do
    monitor=$(ipc monitors -j 2>/dev/null | grep -m 1 -oP '"name": "\K[^"]+' || true)
    [[ -n $monitor ]] && break
    [[ $i == 30 ]] && echo "no nested output, adding a headless one" &&
      ipc output create headless
    sleep 0.1
  done
  [[ -n $monitor ]] || fail "Hyprland has no monitor:" "$WORK/hypr.log"
  set_scale() { ipc keyword monitor "$monitor,${W}x${H}@60,0x0,$1" >/dev/null; }
  second_output() {
    ipc keyword monitor "BELOW,${W}x${H}@60,0x$H,1" >/dev/null
    ipc output create headless BELOW >/dev/null
  }
  fullscreen_windows() { echo ", fullscreen state of the window: $(ipc clients -j | grep -oP '"fullscreen": \K\d' | tr '\n' ' ')"; }
  ipc version | head -n 1 | cut -d' ' -f1,2
  ipc monitors | grep -m 1 ' at '
  start_driver Hyprland
  common_cases
  case_scale
  case_outputs
  finish
}

for name in "${@:-kwin sway hyprland}"; do
  for one in $name; do
    case $one in
      kwin) run_kwin ;;
      sway) run_sway ;;
      hyprland) run_hyprland ;;
      *) fail "unknown compositor $one" ;;
    esac
  done
done
left=$(isolated_pids)
echo "left_running=${left:-none}"
