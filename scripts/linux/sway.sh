# shellcheck shell=bash
# Sourced by the scripts that show the dock in a Sway of their own, after
# spikes/linux/isolate.sh and isolate_init.

# Waits up to 10 s for a command to succeed.
eventually() {
  local _
  for _ in $(seq 200); do
    "$@" && return
    sleep 0.05
  done
  return 1
}

ipc() { isolated env SWAYSOCK="$SOCK" swaymsg "$@"; }

has_sway() {
  DISPLAY_SOCKET=$(find "$ISO_RUNTIME" -name 'wayland-*' -type s -print -quit)
  SOCK=$(find "$ISO_RUNTIME" -name 'sway-ipc.*.sock' -type s -print -quit)
  [[ -n $DISPLAY_SOCKET && -n $SOCK ]] && ipc -t get_outputs >/dev/null 2>&1
}

# Starts Sway with one 1280x720 output and waits until it answers. Sets SWAY
# (its process), DISPLAY_SOCKET (for WAYLAND_DISPLAY) and SOCK (for swaymsg).
# XWAYLAND=enable is for the tests that need a window of X11.
start_sway() { # folder for its configuration and log, environment
  local folder=$1
  shift
  # `-c`: the default configuration would change the user's session. Usually
  # without Xwayland, which would be one more process to wait for.
  # Without a refresh rate: in a window Sway accepts none, and leaves the
  # output off.
  printf '%s\n' "xwayland ${XWAYLAND:-disable}" 'output * mode 1280x720' >"$folder/sway.cfg"
  # Sway refuses to start where NVIDIA's own driver is loaded, although in a
  # window or without one it does not drive the card.
  isolated_bg env WLR_LIBINPUT_NO_DEVICES=1 "$@" sway --unsupported-gpu -c "$folder/sway.cfg" \
    >"$folder/sway.log" 2>&1
  # shellcheck disable=SC2034 # used by the scripts that source this file
  SWAY=$ISO_LAST
  # shellcheck disable=SC2329 # called by eventually
  started_or_ended() { has_sway || ! kill -0 "$ISO_LAST" 2>/dev/null; }
  { eventually started_or_ended && has_sway; } || {
    echo "Sway did not start:" >&2
    tail -n 20 "$folder/sway.log" >&2
    exit 1
  }
}

# For start_sway: no window, and drawing in software, so no GPU is needed.
# shellcheck disable=SC2034 # used by the scripts that source this file
HEADLESS=(WLR_BACKENDS=headless WLR_RENDERER=pixman)
