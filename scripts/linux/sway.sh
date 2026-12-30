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

# Takes an output away. For its clients this is as if it were unplugged, but
# `unplug` makes Sway 1.11 (wlroots 0.19.2) write to memory it has freed, with
# or without a dock. It then crashes at once, or later at anything else.
# After `disable` that waits until Sway ends, where it does no harm to a test.
remove_output() { # name
  ipc output "$1" disable >/dev/null
}

# Brings back an output that remove_output took. A headless output of Sway 1.9
# draws no frame after that, with or without a dock, until its mode changes a
# moment later. So this changes it until there is a picture.
return_output() { # name
  ipc output "$1" enable >/dev/null
  # shellcheck disable=SC2329 # called by eventually
  draws() {
    isolated env WAYLAND_DISPLAY="$DISPLAY_SOCKET" timeout 1 grim -t ppm -o "$1" /dev/null 2>/dev/null && return
    ipc output "$1" mode 1280x722 >/dev/null
    sleep 0.2
    ipc output "$1" mode 1280x720 >/dev/null
    return 1
  }
  eventually draws "$1" || fail "no picture of $1"
}

# For what is told of a failure: without its compositor any test fails.
check_sway() {
  [[ -z ${SWAY:-} ]] || kill -0 "$SWAY" 2>/dev/null || echo "Sway itself has ended" >&2
}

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
