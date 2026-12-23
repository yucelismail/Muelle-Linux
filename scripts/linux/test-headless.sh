#!/usr/bin/env bash
# Runs the built Linux dock inside a headless Sway and checks what only a
# compositor can show: where the bar is, the space it reserves, outputs that
# come and go, and every way to end. test-geometry.sh checks sizes and scales.
#
# Usage, after `cargo build -p muelle-linux`:
#   scripts/linux/test-headless.sh
#
# Environment: IDLE (seconds of the check at rest, 5) and that of harness.sh.
set -euo pipefail

# shellcheck source=scripts/linux/harness.sh
source "$(dirname "${BASH_SOURCE[0]}")/harness.sh"

IDLE=${IDLE:-5}
# The size start_sway gives every output.
W=1280 H=720
# The bar without pins at the default sizes: one icon of 48 and twice 9 of
# padding. 8 px from the edge, and 8 px between it and windows.
BAR=66 GAP=8
RESERVED=$((BAR + 2 * GAP))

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
start_dock '{"dockPosition": "right", "pinned": ["a.desktop", "b.desktop", "c.desktop"]}'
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

begin "an output comes and goes 20 times: nothing piles up"
mkdir -p "$WORK/home/applications"
for id in one two three; do
  printf '%s\n' '[Desktop Entry]' Type=Application "Name=$id" Exec=true >"$WORK/home/applications/$id.desktop"
done
# At a scale of its own, for which icons and labels are drawn anew.
come_and_go() { # times
  local count second
  for _ in $(seq "$1"); do
    count=$(shown)
    ipc create_output >/dev/null
    eventually two_outputs || fail "no second output"
    second=$(outputs | tr ' ' '\n' | grep -vx "$FIRST")
    ipc output "$second" scale 1.25 >/dev/null
    expect $((count + 1)) shown
    ipc output "$second" unplug >/dev/null
    expect "$FIRST" outputs
  done
  # Longer than what is no longer used is kept.
  sleep 1.5
}
start_dock '{"dockAllDisplays": true, "pinned": ["one.desktop", "two.desktop", "three.desktop"]}'
expect 1 shown
come_and_go 3
before=$(held)
come_and_go 20
after=$(held)
echo "  private KiB, shm KiB, files, threads: $before, then $after"
# shellcheck disable=SC2086 # four numbers each
python3 - $before $after <<'PY' || fail "$before, then $after"
import sys
before, after = [list(map(int, sys.argv[i:i + 4])) for i in (1, 5)]
sys.exit(not (after[0] <= before[0] + 256 and after[1:] == before[1:]))
PY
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
