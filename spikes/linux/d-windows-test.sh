#!/usr/bin/env bash
# Phase 0 spike (d): runs `d-windows` against Sway and Hyprland with two
# `foot` windows. For each compositor it prints the window-list globals, the
# list, the result of activate, minimize, unminimize and close, whether a
# sandboxed client (security context, as Flatpak connects) still sees the
# protocol, and what the list shows for a window hidden through the
# compositor's own IPC.
#
# Sway runs on its headless backend. Hyprland has none and needs
# xdg_wm_base v6, which Sway 1.11 does not offer, so it runs nested in KWin's
# virtual backend. Everything is isolated (isolate.sh: private runtime
# directory, no session bus) and stopped on exit.
#
# Usage (from the repository root, after
# `cargo build -p spikes-linux --bin d-windows`):
#   spikes/linux/d-windows-test.sh [sway] [hyprland]     # default: both
#
# Environment: BIN (default target/debug/d-windows), TERMINAL (foot).
set -euo pipefail

# shellcheck source=spikes/linux/isolate.sh
source "$(dirname "${BASH_SOURCE[0]}")/isolate.sh"

BIN=$(realpath "${BIN:-target/debug/d-windows}")
TERMINAL=${TERMINAL:-foot}
WORK=$(mktemp -d)
cleanup_work() { rm -rf "$WORK"; }
ISO_CLEANUP=cleanup_work
isolate_init "$WORK/rt"
mkdir -p "$WORK/home"
# The compositors must not read or write the user's configuration.
OWN_HOME=(env HOME="$WORK/home" XDG_CONFIG_HOME="$WORK/home" XDG_CACHE_HOME="$WORK/home"
  XDG_DATA_HOME="$WORK/home" XDG_STATE_HOME="$WORK/home")

wait_socket() { # name, log
  for _ in $(seq 100); do [[ -S $ISO_RUNTIME/$1 ]] && return; sleep 0.1; done
  echo "no socket $1:" >&2
  tail -n 30 "$2" >&2
  exit 1
}

spike() { isolated env WAYLAND_DISPLAY="$DISPLAY_NAME" timeout 20 "$BIN" "$@" || echo "exit=$?"; }

windows() { # opens the two windows, the second once the first is listed
  for id in one two; do
    isolated_bg "${OWN_HOME[@]}" WAYLAND_DISPLAY="$DISPLAY_NAME" \
      "$TERMINAL" --app-id "spike-$id" -T "$id" sleep 300 >"$WORK/window.log" 2>&1
    for _ in $(seq 50); do pids | grep -q "spike-$id" && continue 2; sleep 0.1; done
    echo "window spike-$id did not open:" >&2
    cat "$WORK/window.log" >&2
    exit 1
  done
}

run_cases() { # name; uses DISPLAY_NAME, hide(), pids()
  echo "== $1: sandboxed client"
  spike --sandboxed
  echo "== $1: process of each window, from the compositor's IPC"
  pids
  echo "== $1: list and actions"
  spike --activate spike-one --activate spike-two --minimize spike-one --unminimize spike-one
  echo "== $1: window hidden through IPC, then activated"
  hide
  sleep 0.3
  spike --activate spike-two
  echo "== $1: close"
  spike --close spike-one
}

run_sway() {
  echo "output HEADLESS-1 mode 1600x900@60Hz" >"$WORK/sway.cfg"
  DISPLAY_NAME=wayland-1
  isolated_bg "${OWN_HOME[@]}" WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 \
    sway -c "$WORK/sway.cfg" >"$WORK/sway.log" 2>&1
  wait_socket "$DISPLAY_NAME" "$WORK/sway.log"
  local sock
  sock=$(echo "$ISO_RUNTIME"/sway-ipc.*.sock)
  ipc() { isolated env SWAYSOCK="$sock" swaymsg "$@"; }
  hide() { ipc '[app_id=spike-two] move scratchpad' >/dev/null; }
  pids() { ipc -r -t get_tree | grep -E '"(app_id|pid|foreign_toplevel_identifier)"' | grep -B1 -A1 spike || true; }
  sway --version
  windows
  run_cases Sway
  isolate_stop
  rm -f "$ISO_RUNTIME"/wayland-* "$ISO_RUNTIME"/sway-ipc.*
}

run_hyprland() {
  cat >"$WORK/hypr.conf" <<'C'
monitor = ,preferred,auto,1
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
  isolated_bg "${OWN_HOME[@]}" kwin_wayland --virtual --socket host --width 1600 --height 900 \
    --no-lockscreen >"$WORK/kwin.log" 2>&1
  wait_socket host "$WORK/kwin.log"
  DISPLAY_NAME=host
  echo "== KWin (the host), for comparison"
  spike
  # No seat backend: without its parent display Hyprland would otherwise try
  # to open the real GPU and input devices.
  isolated_bg "${OWN_HOME[@]}" WAYLAND_DISPLAY=host LIBSEAT_BACKEND=none \
    HYPRLAND_NO_CRASHREPORTER=1 Hyprland -c "$WORK/hypr.conf" >"$WORK/hypr.log" 2>&1
  DISPLAY_NAME=wayland-1
  wait_socket "$DISPLAY_NAME" "$WORK/hypr.log"
  local signature ready=
  signature=$(basename "$ISO_RUNTIME"/hypr/*)
  ipc() { isolated env HYPRLAND_INSTANCE_SIGNATURE="$signature" hyprctl "$@"; }
  # The socket exists before the nested output does, and in some
  # starts (7 of 50 here) Hyprland gets none from KWin. foot exits without an
  # output, so after 3 s add a headless one.
  for i in $(seq 60); do
    ipc monitors -j 2>/dev/null | grep -q '"name"' && ready=1 && break
    [[ $i == 30 ]] && echo "no nested output, adding a headless one" &&
      ipc output create headless
    sleep 0.1
  done
  if [[ -z $ready ]]; then
    echo "Hyprland has no monitor:" >&2
    tail -n 30 "$WORK/hypr.log" >&2
    exit 1
  fi
  hide() { ipc dispatch movetoworkspacesilent special:dock,class:spike-two >/dev/null; }
  pids() { ipc clients -j | grep -E '"(address|class|pid)"' || true; }
  # Hyprland only reports minimize requests on its event socket.
  isolated_bg python3 -u -c 'import socket, sys
s = socket.socket(socket.AF_UNIX)
s.connect(sys.argv[1])
while data := s.recv(4096):
    sys.stdout.write(data.decode(errors="replace"))' \
    "$ISO_RUNTIME/hypr/$signature/.socket2.sock" >"$WORK/events"
  ipc version | head -n 1 | cut -d' ' -f1,2
  windows
  run_cases Hyprland
  echo "== Hyprland: minimize on the event socket"
  grep minimized "$WORK/events" || echo none
  isolate_stop
  rm -rf "$ISO_RUNTIME"/wayland-* "$ISO_RUNTIME"/host* "$ISO_RUNTIME"/hypr
}

for name in "${@:-sway hyprland}"; do
  for one in $name; do
    case $one in
      sway) run_sway ;;
      hyprland) run_hyprland ;;
      *)
        echo "unknown compositor $one" >&2
        exit 2
        ;;
    esac
  done
done
left=$(isolated_pids)
echo "left_running=${left:-none}"
