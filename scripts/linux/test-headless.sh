#!/usr/bin/env bash
# Runs the built Linux dock inside a headless Sway and checks what only a
# compositor can show: where the bar is, the space it reserves, outputs that
# come and go, and every way to end. Sway draws in software (pixman), so no
# GPU is needed. Everything is apart from the user's session
# (spikes/linux/isolate.sh) and stopped on exit.
#
# Needs sway, swaymsg, grim and python3.
#
# Usage, after `cargo build -p muelle-linux`:
#   scripts/linux/test-headless.sh
#
# Environment: BIN (the program; by default the one in Cargo's target
# folder), IDLE (seconds of the check at rest, 5), LOGS (a folder that keeps
# the logs).
set -euo pipefail

# Relative paths are the caller's, not the repository's.
for name in BIN LOGS CARGO_TARGET_DIR; do
  [[ -z ${!name:-} ]] || printf -v "$name" %s "$(realpath -m -- "${!name}")"
done
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
# shellcheck source=spikes/linux/isolate.sh
source spikes/linux/isolate.sh
# shellcheck source=scripts/linux/sway.sh
source scripts/linux/sway.sh

BIN=$(realpath -m -- "${BIN:-${CARGO_TARGET_DIR:-target}/debug/muelle-linux}")
IDLE=${IDLE:-5}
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
# The size start_sway gives every output.
W=1280 H=720
# The bar without pins at the default sizes: one icon of 48 and twice 9 of
# padding. 8 px from the edge, and 8 px between it and windows.
BAR=66 GAP=8
RESERVED=$((BAR + 2 * GAP))
CASE='' CASES=0

fail() {
  echo "FAILED: $CASE: $1" >&2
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
  rm -f "$LOG"
  isolated_bg "${OWN_HOME[@]}" WAYLAND_DISPLAY="$DISPLAY_SOCKET" "$BIN" 2>>"$WORK/dock.log"
  DOCK=$ISO_LAST
}

alive() { kill -0 "$DOCK" 2>/dev/null; }

# The end of the process, with the exit code it must have.
expect_end() { # code
  local code=0
  # A zombie still answers `kill -0`, so this looks at its state.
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
# whole box must have the bar's color, and nothing outside it may.
bar() { # output
  isolated env WAYLAND_DISPLAY="$DISPLAY_SOCKET" grim -t ppm -o "$1" "$WORK/screen.ppm" 2>/dev/null || {
    echo "no picture"
    return
  }
  python3 - "$WORK/screen.ppm" <<'PY'
import re, sys
data = open(sys.argv[1], "rb").read()
header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
width, height = int(header[1]), int(header[2])
pixels, color = data[header.end():], bytes.fromhex("1c1c22")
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
print(f"{right - left}x{len(rows)}+{left}+{top}" if solid else "not one solid box")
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

start_sway "$WORK" "${OWN_HOME[@]:1}" "${HEADLESS[@]}"
FIRST=$(outputs)
echo "$(sway --version), output $FIRST"

begin "bottom edge: place, size and reserved space"
start_dock '{}'
expect 1 shown
expect "${BAR}x${BAR}+$(((W - BAR) / 2))+$((H - BAR - GAP))" bar "$FIRST"
expect "${W}x$((H - RESERVED))" free_area "$FIRST"

begin "at rest for $IDLE s: no CPU time and no wake-ups"
sleep 1
before=$(runs)
[[ $before != "0 0" ]] || fail "the kernel does not count run times (schedstat)"
sleep "$IDLE"
after=$(runs)
[[ $before == "$after" ]] || fail "runs and ns before: $before, after: $after"

begin "SIGTERM: exit code 0, bar and reserved space gone"
stop_dock
grep -q "stopping on SIGTERM" "$LOG" || fail "the log does not name the signal"
grep -q "process ended" "$LOG" || fail "the end is not in the log"
expect none bar "$FIRST"
expect "${W}x${H}" free_area "$FIRST"

for signal in INT HUP; do
  begin "SIG$signal: exit code 0"
  start_dock '{}'
  expect 1 shown
  kill -s "$signal" "$DOCK"
  expect_end 0
  grep -q "stopping on SIG$signal" "$LOG" || fail "the log does not name the signal"
done

begin "SIGTERM again and again while it ends: still exit code 0"
start_dock '{}'
expect 1 shown
for _ in $(seq 5000); do kill "$DOCK" 2>/dev/null || break; done
expect_end 0
grep -q "process ended" "$LOG" || fail "the end is not in the log"

begin "left edge"
start_dock '{"dockPosition": "left"}'
expect "${BAR}x${BAR}+$GAP+$(((H - BAR) / 2))" bar "$FIRST"
expect "$((W - RESERVED))x$H" free_area "$FIRST"
stop_dock

begin "right edge, three pins"
start_dock '{"dockPosition": "right", "pinned": ["a", "b", "c"]}'
LONG=$((3 * 48 + 2 * 12 + 18))
expect "${BAR}x${LONG}+$((W - BAR - GAP))+$(((H - LONG) / 2))" bar "$FIRST"
stop_dock

begin "a dock on every output, each on its own edge"
ipc create_output >/dev/null
two_outputs() { [[ $(outputs | wc -w) == 2 ]]; }
eventually two_outputs || fail "no second output"
SECOND=$(outputs | tr ' ' '\n' | grep -vx "$FIRST")
EVERY="{\"dockAllDisplays\": true, \"dockPositionByDisplay\": {\"$SECOND\": \"left\"}}"
start_dock "$EVERY"
expect 2 shown
expect "${BAR}x${BAR}+$(((W - BAR) / 2))+$((H - BAR - GAP))" bar "$FIRST"
expect "${BAR}x${BAR}+$GAP+$(((H - BAR) / 2))" bar "$SECOND"

begin "an output that goes away takes only its own dock"
ipc output "$SECOND" unplug >/dev/null
expect "$FIRST" outputs
sleep 0.5
alive || fail "the dock ended"
expect "${BAR}x${BAR}+$(((W - BAR) / 2))+$((H - BAR - GAP))" bar "$FIRST"
expect 2 shown

begin "the last output goes away: the dock waits and comes back on a new one"
ipc output "$FIRST" unplug >/dev/null
expect "" outputs
sleep 1
alive || fail "the dock ended"
before=$(runs)
sleep 2
[[ $before == "$(runs)" ]] || fail "the dock is busy without an output"
ipc create_output >/dev/null
expect 3 shown
FIRST=$(outputs)
expect "${BAR}x${BAR}+$(((W - BAR) / 2))+$((H - BAR - GAP))" bar "$FIRST"
stop_dock

begin "one dock: it moves when its output goes away"
ipc create_output >/dev/null
eventually two_outputs || fail "no second output"
start_dock '{}'
expect 1 shown
HOST='' OTHER=''
for name in $(outputs); do
  case $(bar "$name") in
    none) OTHER=$name ;;
    "${BAR}x${BAR}+"*) HOST=$name ;;
  esac
done
[[ -n $HOST && -n $OTHER ]] || fail "not exactly one dock on two outputs"
ipc output "$HOST" unplug >/dev/null
expect 2 shown
expect "${BAR}x${BAR}+$(((W - BAR) / 2))+$((H - BAR - GAP))" bar "$OTHER"

begin "the compositor ends: exit code 0"
kill "$SWAY"
expect_end 0
grep -q "the compositor is gone" "$LOG" || fail "the log does not say why"

begin "a desktop without layer-shell: a clear message, exit code 1"
# Sway cannot hide the protocol, so this is a stand-in for the compositor: it
# lists two globals, answers the sync and nothing else.
cat >"$WORK/bare.py" <<'PY'
import os, socket, struct, sys
server = socket.socket(socket.AF_UNIX)
# Under its final name only once it listens.
server.bind(sys.argv[1] + ".new")
server.listen()
os.rename(sys.argv[1] + ".new", sys.argv[1])
client = server.accept()[0]
def send(target, body):
    client.sendall(struct.pack("=II", target, (len(body) + 8) << 16) + body)
data = b""
while chunk := client.recv(4096):
    data += chunk
    while len(data) >= 8:
        target, word = struct.unpack("=II", data[:8])
        if len(data) < word >> 16:
            break
        body, data = data[8:word >> 16], data[word >> 16:]
        if target == 1 and word & 0xFFFF == 1:
            for name, interface in enumerate([b"wl_compositor", b"wl_shm"], 1):
                text = interface + b"\0"
                padded = text + bytes(-len(text) % 4)
                send(struct.unpack("=I", body)[0],
                     struct.pack("=II", name, len(text)) + padded + struct.pack("=I", 1))
        elif target == 1:
            send(struct.unpack("=I", body)[0], struct.pack("=I", 0))
PY
DISPLAY_SOCKET=$ISO_RUNTIME/bare
isolated_bg python3 "$WORK/bare.py" "$DISPLAY_SOCKET"
has_bare() { [[ -S $DISPLAY_SOCKET ]]; }
eventually has_bare || fail "no stand-in compositor"
: >"$WORK/dock.log"
start_dock '{}'
expect_end 1
grep -q "does not offer wlr-layer-shell" "$WORK/dock.log" || fail "no message: $(cat "$WORK/dock.log")"

# Only where nobody is asked for a password and nothing of the user is near.
if [[ -n ${CI:-} ]] && sudo -n true 2>/dev/null; then
  begin "root is refused, without a trace in the state folder"
  code=0
  sudo -n env XDG_STATE_HOME="$WORK/root" "$BIN" 2>"$WORK/root.log" || code=$?
  [[ $code == 1 ]] || fail "exit code $code instead of 1"
  grep -q "refusing to run as root" "$WORK/root.log" || fail "no message"
  [[ ! -e $WORK/root ]] || fail "the log was written"
else
  echo "- skipped: root is refused (only in CI, with sudo)"
fi

echo "$CASES checks passed"
