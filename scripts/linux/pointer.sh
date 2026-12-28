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
  check_sway
  exit 1
}

pointer() { # words of the command
  pointer_starts "$@"
  pointer_ends
}

# Three icons of 48 px are a bar of 186x66, 8 px from the edge. Their centers
# along it:
# shellcheck disable=SC2034 # for the scripts
FIRST_ICON=33 SECOND_ICON=93 THIRD_ICON=153

# From a place on the resting bar, along and across it (0 is the side that
# faces the screen), to one on the output, which is W x H.
at() { # edge, along, across
  case $1 in
    bottom) echo $(((W - 186) / 2 + $2)) $((H - 74 + $3)) ;;
    left) echo $((74 - $3)) $(((H - 186) / 2 + $2)) ;;
    right) echo $((W - 74 + $3)) $(((H - 186) / 2 + $2)) ;;
  esac
}

over() { # edge, along, across
  local place
  place=$(at "$@")
  # shellcheck disable=SC2086 # two numbers
  pointer move $place
}

# Far from every dock.
away() { pointer move $((W / 2)) 200; }


# Where the cursor is drawn in software it is also in the pictures that grim
# reads, over the icons, as with Sway 1.9 in CI. So the only
# cursor in these tests cannot be seen, and every Sway draws it that way.
invisible_cursor() { # folder of the themes
  mkdir -p "$1/default/cursors"
  python3 - "$1/default/cursors" <<'PY'
import struct, sys
# A file of Xcursor with one picture: its header, the only entry of its table,
# the header of the picture (24x24) and its pixels, all of them transparent.
SIZE, PICTURE = 24, 0xFFFD0002
data = struct.pack("<4sIII", b"Xcur", 16, 0x10000, 1) + struct.pack("<III", PICTURE, SIZE, 28)
data += struct.pack("<9I", 36, PICTURE, SIZE, 1, SIZE, SIZE, 0, 0, 0) + bytes(SIZE * SIZE * 4)
# What the dock asks for, and what Sway starts with.
for name in ("default", "left_ptr"):
    with open(f"{sys.argv[1]}/{name}", "wb") as file:
        file.write(data)
PY
}
