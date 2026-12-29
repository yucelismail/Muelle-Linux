# shellcheck shell=bash
# Sourced by the spike scripts (bash). Runs nested or headless compositors
# (Sway, KWin, Hyprland, Weston) so that they cannot change the user's
# session, and stops them on every exit path.
#
# Why: a compositor may export its own DISPLAY and WAYLAND_DISPLAY to the
# user's systemd manager and D-Bus activation environment. Hyprland does it
# itself at start (`systemctl --user import-environment DISPLAY
# WAYLAND_DISPLAY ...`, `dbus-update-activation-environment --systemd ...`)
# and runs `systemctl --user unset-environment DISPLAY WAYLAND_DISPLAY ...`
# when it exits; Sway does it through `/etc/sway/config.d/50-systemd-user.conf`
# when it reads the default config. Apps started later through D-Bus or
# systemd then get the wrong display or none.
#
# How: the compositor and its clients get a private XDG_RUNTIME_DIR and no
# DBUS_SESSION_BUS_ADDRESS. WAYLAND_SOCKET goes too: an open connection there
# would win over any WAYLAND_DISPLAY. `systemctl --user` finds the user manager only
# through $XDG_RUNTIME_DIR (systemd/private, bus), and D-Bus falls back to
# $XDG_RUNTIME_DIR/bus, so both paths fail and the session stays as it was.
# `dbus-run-session` alone is not enough: it replaces the session bus but
# leaves `systemctl --user` connected to the real manager.
#
# Manual runs: do the same by hand, for example
#   mkdir -m 700 /tmp/rt
#   env -u DBUS_SESSION_BUS_ADDRESS -u WAYLAND_DISPLAY -u DISPLAY \
#     XDG_RUNTIME_DIR=/tmp/rt HYPRLAND_NO_SD_VARS=1 sway -c my.config
#   XDG_RUNTIME_DIR=/tmp/rt WAYLAND_DISPLAY=wayland-1 some-client
# Always pass -c to Sway (the default config imports the environment), and
# stop the compositor when done; with a nested Hyprland that was not
# isolated, `kill -9` skips its exit-time unset-environment.
#
# Usage:
#   isolate_init "$WORK/rt"              # once; also installs the exit traps
#   isolated_bg sway -c cfg              # in the background, stopped on exit;
#                                        # its pid is in $ISO_LAST
#   isolated env WAYLAND_DISPLAY=... client   # in the foreground

ISO_RUNTIME=
ISO_PIDS=()

isolated() {
  env -u DBUS_SESSION_BUS_ADDRESS -u DISPLAY -u WAYLAND_DISPLAY \
    -u WAYLAND_SOCKET -u SWAYSOCK \
    -u HYPRLAND_INSTANCE_SIGNATURE \
    XDG_RUNTIME_DIR="$ISO_RUNTIME" HYPRLAND_NO_SD_VARS=1 "$@"
}

# Starts "$@" isolated in the background and tracks it. The subshell execs
# the program, so $! (and $ISO_LAST) is the program itself, not a shell
# around it that a kill would leave the program behind.
isolated_bg() {
  (
    trap - EXIT INT TERM HUP
    exec env -u DBUS_SESSION_BUS_ADDRESS -u DISPLAY -u WAYLAND_DISPLAY \
    -u WAYLAND_SOCKET -u SWAYSOCK \
      -u HYPRLAND_INSTANCE_SIGNATURE \
      XDG_RUNTIME_DIR="$ISO_RUNTIME" HYPRLAND_NO_SD_VARS=1 "$@"
  ) &
  ISO_LAST=$!
  ISO_PIDS+=("$ISO_LAST")
}

# Prints the processes, tracked or not, that run in the private runtime
# directory. The path is unique to this run, so nothing of the user matches.
isolated_pids() {
  local dir
  for dir in /proc/[0-9]*; do
    if grep -qzxF "XDG_RUNTIME_DIR=$ISO_RUNTIME" "$dir/environ" 2>/dev/null; then
      echo "${dir#/proc/}"
    fi
  done
}

# Stop every tracked process: TERM, up to 2 s, then KILL. Then KILL what they
# left behind: a Hyprland that aborts at start leaves a forked child that
# belongs to init and blocks TERM.
isolate_stop() {
  local pid running=()
  # Only children of this shell: the number of one that ended long ago may
  # belong to another program by now.
  for pid in "${ISO_PIDS[@]}"; do
    if grep -qx "PPid:[[:space:]]*$$" "/proc/$pid/status" 2>/dev/null; then running+=("$pid"); fi
  done
  ISO_PIDS=("${running[@]}")
  for pid in "${ISO_PIDS[@]}"; do kill "$pid" 2>/dev/null || true; done
  for _ in $(seq 20); do
    local alive=0
    for pid in "${ISO_PIDS[@]}"; do kill -0 "$pid" 2>/dev/null && alive=1; done
    [[ $alive == 0 ]] && break
    sleep 0.1
  done
  for pid in "${ISO_PIDS[@]}"; do kill -9 "$pid" 2>/dev/null || true; done
  ISO_PIDS=()
  for pid in $(isolated_pids); do kill -9 "$pid" 2>/dev/null || true; done
}

# $1: the private runtime directory, created with mode 0700 (its parent must
# exist). ISO_CLEANUP may name a function to run on exit after the stop.
isolate_init() {
  ISO_RUNTIME=$1
  mkdir -m 700 "$ISO_RUNTIME"
  # A second signal must not end the cleanup.
  trap 'trap "" INT TERM HUP; isolate_stop; "${ISO_CLEANUP:-:}"' EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM HUP
  # Refuse to run if the isolation does not hold.
  if isolated systemctl --user show-environment >/dev/null 2>&1; then
    echo "isolation failed: systemctl --user still reaches the user manager" >&2
    exit 1
  fi
}
