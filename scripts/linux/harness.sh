# shellcheck shell=bash
# Sourced by the tests that run the built dock in a headless Sway: one
# isolated session, and helpers to start the dock and to look at the result.
# Sway draws in software (pixman), so no GPU is needed. Everything is apart
# from the user's session (spikes/linux/isolate.sh) and stopped on exit.
#
# Needs sway, swaymsg, grim and python3.
#
# Environment: BIN (the program; by default the one in Cargo's target
# folder), LOGS (a folder that keeps the logs).

# Relative paths are the caller's, not the repository's.
for name in BIN LOGS PORTAL CARGO_TARGET_DIR; do
  [[ -z ${!name:-} ]] || printf -v "$name" %s "$(realpath -m -- "${!name}")"
done
cd "$(dirname "${BASH_SOURCE[0]}")/../.." || exit
# shellcheck source=spikes/linux/isolate.sh
source spikes/linux/isolate.sh
# shellcheck source=scripts/linux/sway.sh
source scripts/linux/sway.sh
# shellcheck source=scripts/linux/bus.sh
source scripts/linux/bus.sh

BIN=$(realpath -m -- "${BIN:-${CARGO_TARGET_DIR:-target}/debug/muelle-linux}")
[[ -x $BIN ]] || {
  echo "no program at $BIN; run: cargo build -p muelle-linux" >&2
  exit 1
}
for tool in sway swaymsg grim python3; do
  command -v "$tool" >/dev/null || {
    echo "$tool is not installed" >&2
    exit 1
  }
done

WORK=$(mktemp -d)
# `env` would take a path with a "=" in it for one more variable.
ln -s "$BIN" "$WORK/muelle-linux"
BIN=$WORK/muelle-linux
LOG=$WORK/home/muelle/muelle.log
cleanup_work() {
  if [[ -n ${LOGS:-} ]]; then
    mkdir -p "$LOGS"
    cp --remove-destination "$WORK"/*.log "$LOG" "$LOGS"/ 2>/dev/null || true
  fi
  rm -rf "$WORK"
}
ISO_CLEANUP=cleanup_work
isolate_init "$WORK/rt"
mkdir -p "$WORK/home/muelle"
OWN_HOME=(env HOME="$WORK/home" XDG_CONFIG_HOME="$WORK/home" XDG_CACHE_HOME="$WORK/home"
  XDG_DATA_HOME="$WORK/home" XDG_STATE_HOME="$WORK/home")
# What the scripts pin. Without an icon, so each is a gray box.
mkdir -p "$WORK/home/applications"
for id in a b c {0..39}; do
  printf '%s\n' '[Desktop Entry]' Type=Application "Name=$id" Exec=true >"$WORK/home/applications/$id.desktop"
done
# What the dock gets on top of that, such as the address of a bus.
DOCK_ENV=()
# A bar of one color with sharp corners, whose place can be read from the
# screen. Only debug builds know it. Empty for the real drawing.
PLAIN=(MUELLE_PLAIN=1)
CASE='' CASES=0

fail() {
  echo "FAILED: $CASE: $1" >&2
  check_sway
  echo "--- dock log" >&2
  tail -n 20 "$LOG" >&2 || true
  echo "--- sway log" >&2
  tail -n 20 "$WORK/sway.log" >&2 || true
  exit 1
}

begin() {
  CASE=$1
  CASES=$((CASES + 1))
  echo "- $CASE"
}

equals() { # expected, command
  local expected=$1 got
  shift
  # A command that fails must not pass for one that prints nothing.
  got=$("$@") && [[ $got == "$expected" ]]
}

expect() { # expected, command
  eventually equals "$@" || fail "$2 ${3:-}: expected '$1', got '$("${@:2}")'"
}

settings() { printf '%s\n' "$1" >"$WORK/home/muelle/config.json"; }

shown() { grep -c "dock shown" "$LOG" 2>/dev/null || true; }

start_dock() { # settings
  settings "$1"
  run_dock
}

run_dock() { # with the settings that are there
  rm -f "$LOG"
  isolated_bg "${OWN_HOME[@]}" "${PLAIN[@]}" "${DOCK_ENV[@]}" WAYLAND_DISPLAY="$DISPLAY_SOCKET" \
    "$BIN" 2>>"$WORK/dock.log"
  DOCK=$ISO_LAST
}

alive() { kill -0 "$DOCK" 2>/dev/null; }

# The end of the process, with the exit code it must have.
expect_end() { # code
  local code=0
  # A zombie still answers `kill -0`, so this looks at its state.
  # shellcheck disable=SC2329 # called by eventually
  has_ended() { ! grep -q '^State:[[:space:]]*[^Z]' "/proc/$DOCK/status" 2>/dev/null; }
  eventually has_ended || fail "the dock is still running"
  wait "$DOCK" || code=$?
  [[ $code == "$1" ]] || fail "exit code $code instead of $1"
}

stop_dock() {
  kill "$DOCK"
  expect_end 0
}

outputs() { # names of the active outputs
  ipc -t get_outputs | python3 -c '
import json, sys
print(" ".join(sorted(o["name"] for o in json.load(sys.stdin) if o["active"])))'
}

# The bar on an output, read from its pixels: WIDTHxHEIGHT+X+Y, or none. The
# whole box must have the bar's color, and everything outside it one other:
# a third one is a blurred edge. With PANEL set there may be more of them.
# COLOR is the bar's color, by default the dark one. An output that draws no
# frame would keep grim forever.
bar() { # output
  isolated env WAYLAND_DISPLAY="$DISPLAY_SOCKET" timeout 10 grim -t ppm -o "$1" "$WORK/screen.ppm" 2>/dev/null || {
    echo "no picture"
    return
  }
  python3 - "$WORK/screen.ppm" <<'PY'
import os, re, sys
data = open(sys.argv[1], "rb").read()
header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
width, height = int(header[1]), int(header[2])
pixels, color = data[header.end():], bytes.fromhex(os.environ.get("COLOR", "1c1c22"))
rows = []
for y in range(height):
    row = pixels[y * width * 3:(y + 1) * width * 3]
    found = [x for x in range(width) if row[x * 3:x * 3 + 3] == color] if color in row else []
    if found:
        rows.append((y, found[0], found[-1] + 1, len(found)))
if not rows:
    sys.exit(print("none"))
top, left, right = rows[0][0], rows[0][1], rows[0][2]
solid = all(row == (top + i, left, right, right - left) for i, row in enumerate(rows))
def outside():
    for y in range(height):
        row = pixels[y * width * 3:(y + 1) * width * 3]
        yield row[:left * 3] + row[right * 3:] if top <= y < top + len(rows) else row
plain = all(row == pixels[:3] * (len(row) // 3) for row in outside())
if not solid:
    print("not one solid box")
elif not plain and not os.environ.get("PANEL"):
    print("a third color")
else:
    print(f"{right - left}x{len(rows)}+{left}+{top}")
PY
}

# The part of an output that windows may use, on its visible workspace.
free_area() { # output
  ipc -t get_workspaces | python3 -c '
import json, sys
outputs = {}
for space in json.load(sys.stdin):
    if space["visible"]:
        r = space["rect"]
        outputs[space["output"]] = "{width}x{height}".format(**r)
print(outputs.get(sys.argv[1], "none"))' "$1"
}

runs() { # how often the kernel has scheduled the dock's threads so far
  cat "/proc/$DOCK"/task/*/schedstat | awk '{runs += $3; time += $1} END {print runs, time}'
}

picture() { # name
  isolated env WAYLAND_DISPLAY="$DISPLAY_SOCKET" grim -t ppm -o "$FIRST" "$WORK/$1.ppm" 2>/dev/null
}

same_as() { # name of an earlier picture
  picture now && cmp -s "$WORK/now.ppm" "$WORK/$1.ppm"
}

# Not so if there is no picture.
differs_from() { # name of an earlier picture
  picture now && ! cmp -s "$WORK/now.ppm" "$WORK/$1.ppm"
}

# Private memory and shm in KiB, open files and threads. Only what the dock has
# written: pages of the program count as private as soon as no other dock runs.
held() {
  python3 - "$DOCK" <<'PY'
import os, re, sys
process, private, shm, shared = f"/proc/{sys.argv[1]}", 0, 0, False
for line in open(f"{process}/smaps"):
    if re.match(r"[0-9a-f]+-[0-9a-f]+ ", line):
        shared = bool(re.search(r"/memfd:|/dev/shm/", line))
    elif match := re.match(r"(Private_Dirty|Rss): +(\d+) kB", line):
        if shared:
            shm += int(match[2]) if match[1] == "Rss" else 0
        elif match[1] != "Rss":
            private += int(match[2])
print(private, shm, len(os.listdir(f"{process}/fd")), len(os.listdir(f"{process}/task")))
PY
}

# Buffers that were put on the dock, not on its label. Needs WAYLAND_DEBUG.
drawings() {
  awk '/get_subsurface\(/ {match($0, /, wl_surface[@#][0-9]+/); label[substr($0, RSTART + 13, RLENGTH - 13)] = 1}
    /-> wl_surface[@#][0-9]+\.attach\(/ {match($0, /wl_surface[@#][0-9]+/); if (!(substr($0, RSTART + 11, RLENGTH - 11) in label)) count++}
    END {print count + 0}' "$WORK/dock.log"
}

# Needs IDLE (seconds).
expect_idle() {
  local before drawn
  # The last callback, after which nothing follows.
  sleep 0.5
  before=$(runs) drawn=$(drawings)
  [[ $before != "0 0" ]] || fail "the kernel does not count run times (schedstat)"
  sleep "$IDLE"
  [[ $before == "$(runs)" ]] || fail "the dock is busy: $before, then $(runs)"
  [[ $drawn == "$(drawings)" ]] || fail "the dock draws"
}
