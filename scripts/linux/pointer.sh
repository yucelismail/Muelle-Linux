# shellcheck shell=bash
# Sourced after sway.sh by the scripts that move a pointer over the dock.
#
# Needs: cargo build -p muelle-wayland --example pointer
#
# Environment: POINTER (that program; by default the debug one).

# Starts the pointer, which is nowhere until its first motion. Coordinates
# are logical pixels of an output of this size.
start_pointer() { # folder for its files, width, height
  local program=${POINTER:-${CARGO_TARGET_DIR:-target}/debug/examples/pointer}
  [[ -x $program ]] || {
    echo "no program at $program; run: cargo build -p muelle-wayland --example pointer" >&2
    exit 1
  }
  POINTER_FILES=$1/pointer
  rm -f "$POINTER_FILES".{in,out}
  mkfifo "$POINTER_FILES.in"
  # As the portal in bus.sh.
  # shellcheck disable=SC2016 # expanded by that shell
  isolated_bg env WAYLAND_DISPLAY="$DISPLAY_SOCKET" \
    sh -c 'exec "$1" <>"$2.in" >"$2.out"' sh "$program" "$POINTER_FILES"
  eventually test -s "$POINTER_FILES.out" || {
    echo "the pointer did not start" >&2
    exit 1
  }
  pointer size "$2" "$3"
}

# Sends a command (examples/pointer.rs) without waiting for its end.
pointer_starts() { # words of the command
  POINTER_BEFORE=$(wc -l <"$POINTER_FILES.out")
  echo "$*" 1<>"$POINTER_FILES.in"
}

pointer_ends() { # the longest wait in seconds
  local _
  for _ in $(seq $((${1:-5} * 50))); do
    (($(wc -l <"$POINTER_FILES.out") > POINTER_BEFORE)) && return
    sleep 0.02
  done
  echo "the pointer does not answer" >&2
  exit 1
}

pointer() { # words of the command
  pointer_starts "$@"
  pointer_ends
}
