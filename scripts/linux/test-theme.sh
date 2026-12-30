#!/usr/bin/env bash
# Runs the built Linux dock in a headless Sway, with a bus of its own and a
# stand-in for the settings portal, and checks its color: at the start, when
# the desktop changes it, and when the portal or the bus is slow or gone.
#
# Usage:
#   cargo build -p muelle-linux
#   cargo build -p muelle-desktop --example fake-portal
#   scripts/linux/test-theme.sh
#
# Environment: IDLE (seconds of each check at rest, 3) and that of harness.sh
# and bus.sh.
set -euo pipefail

# shellcheck source=scripts/linux/harness.sh
source "$(dirname "${BASH_SOURCE[0]}")/harness.sh"

IDLE=${IDLE:-3}
DARK=1c1c22 LIGHT=e2e2e4
SCHEME="org.freedesktop.appearance color-scheme u"
# As in test-headless.sh: 1280x720, a bar of 66 and 8 px on both sides of it.
PLACE=66x66+607+646 FREE=1280x638

start_sway "$WORK" "${OWN_HOME[@]:1}" "${HEADLESS[@]}"
FIRST=$(outputs)
echo "$(sway --version), output $FIRST"

# The bar is where it belongs and has this color.
colored() { # color, output
  COLOR=$1 bar "${2:-$FIRST}"
}
redrawn() { grep -c "dock redrawn" "$LOG" || true; }
themes() { grep -c "desktop theme: " "$LOG" || true; }
threads() { cat "/proc/$DOCK"/task/*/comm | sort | paste -sd,; }

# At rest while the command runs and for IDLE seconds after it. Up to 5 s after
# each reading there is one more wake-up, for the time limit of that reading;
# `limit` is 1 where that may still come.
rests() { # limit, command that the dock must not notice
  local limit=$1 before after names
  shift
  # What was started before may take its time on a busy computer. Something
  # that never rests is found below.
  for _ in $(seq 20); do
    before=$(runs)
    sleep 0.5
    [[ $before != "$(runs)" ]] || break
  done
  names=$(threads)
  before=$(runs)
  [[ $before != "0 0" ]] || fail "the kernel does not count run times (schedstat)"
  "$@"
  sleep "$IDLE"
  after=$(runs)
  # A thread that has ended takes its numbers with it.
  [[ $names == "$(threads)" ]] || fail "threads before: $names, after: $(threads)"
  # A thread that never stops has no new runs, only time: 10 ms are far more
  # than one wake-up takes.
  if [[ $limit == 0 ]]; then
    [[ $before == "$after" ]]
  else
    ((${after% *} - ${before% *} <= limit && ${after#* } - ${before#* } < 10000000))
  fi || fail "runs and ns before: $before, after: $after"
}

begin "no bus: dark, and the thread is only there to start apps"
start_dock '{}'
expect 1 shown
expect "$PLACE" colored "$DARK"
grep -q "no session bus" "$LOG" || fail "not in the log"
[[ $(threads) == muelle-dbus,muelle-linux,muelle-log ]] || fail "threads: $(threads)"
stop_dock

start_bus "$WORK"
DOCK_ENV=(DBUS_SESSION_BUS_ADDRESS="$BUS")

begin "a bus without a portal: dark, and at rest"
start_dock '{}'
expect 1 shown
expect "$PLACE" colored "$DARK"
rests 1 true

begin "the portal comes later: light, drawn once"
start_portal "$WORK"
expect 1 themes
sleep 0.3
[[ $(redrawn) == 0 ]] || fail "drawn although nothing changed"
portal set "$SCHEME" 2 >/dev/null
expect "$PLACE" colored "$LIGHT"
expect "$FREE" free_area "$FIRST"
sleep 0.3
expect 1 redrawn
stop_dock

begin "a light desktop from the start"
start_dock '{}'
expect 1 shown
expect "$PLACE" colored "$LIGHT"
expect "$FREE" free_area "$FIRST"
expect 1 themes
sleep 0.3
(($(redrawn) <= 1)) || fail "drawn again $(redrawn) times"

begin "it changes while the dock runs: same place, one drawing each"
before=$(redrawn)
portal set "$SCHEME" 1 >/dev/null
expect "$PLACE" colored "$DARK"
portal set "$SCHEME" 2 >/dev/null
expect "$PLACE" colored "$LIGHT"
expect "$FREE" free_area "$FIRST"
sleep 0.3
expect $((before + 2)) redrawn

begin "another accent color, that of the dots: one drawing; other icons: read, none"
before=$(themes) drawn=$(redrawn)
portal set org.freedesktop.appearance accent-color ddd 1 0 0 >/dev/null
expect $((before + 1)) themes
expect $((drawn + 1)) redrawn
portal set org.kde.kdeglobals.Icons Theme s breeze >/dev/null
expect $((before + 2)) themes
grep -q "light, accent 1.00 0.00 0.00, contrast normal, icons breeze" "$LOG" || fail "not in the log"
sleep 0.3
expect $((drawn + 1)) redrawn

begin "at rest for $IDLE s with a portal: no CPU time and no wake-ups"
expect async-io,muelle-dbus,muelle-linux,muelle-log threads
sleep 5
rests 0 true

begin "another setting of the desktop does not wake the dock"
rests 0 portal set org.gnome.desktop.interface clock-format s 24h >/dev/null

begin "SIGTERM: exit code 0"
stop_dock
expect none colored "$LIGHT"

begin "a theme chosen by the user: no drawing when the desktop changes"
start_dock '{"appearance": "light"}'
expect 1 shown
expect 1 themes
portal set "$SCHEME" 1 >/dev/null
expect 2 themes
sleep 0.3
expect "$PLACE" colored "$LIGHT"
expect 0 redrawn
stop_dock

begin "every dock gets the color"
ipc create_output >/dev/null
two_outputs() { [[ $(outputs | wc -w) == 2 ]]; }
eventually two_outputs || fail "no second output"
SECOND=$(outputs | tr ' ' '\n' | grep -vx "$FIRST")
start_dock '{"dockAllDisplays": true}'
expect 2 shown
expect 1 themes
portal set "$SCHEME" 2 >/dev/null
expect "$PLACE" colored "$LIGHT" "$FIRST"
expect "$PLACE" colored "$LIGHT" "$SECOND"
sleep 0.3
expect 2 redrawn
stop_dock
remove_output "$SECOND"
expect "$FIRST" outputs

begin "a portal that does not answer: the dock shows all the same"
portal hold >/dev/null
reads=$(portal reads)
more_reads() { (($(portal reads) > reads)); }
start_dock '{}'
eventually more_reads || fail "no reading"
expect 1 shown
expect "$PLACE" colored "$DARK"
expect 0 themes
portal release >/dev/null
expect "$PLACE" colored "$LIGHT"

begin "SIGTERM while the portal does not answer: exit code 0, at once"
portal hold >/dev/null
reads=$(portal reads)
portal set "$SCHEME" 1 >/dev/null
eventually more_reads || fail "no reading"
# The answer is waited for 5 s, which must not hold up the end.
started=$SECONDS
stop_dock
((SECONDS - started <= 2)) || fail "it took $((SECONDS - started)) s"
portal release >/dev/null

begin "the portal ends and comes back"
portal set "$SCHEME" 2 >/dev/null
start_dock '{}'
expect "$PLACE" colored "$LIGHT"
kill "$PORTAL_PID"
wait "$PORTAL_PID" || true
rests 1 true
expect "$PLACE" colored "$LIGHT"
start_portal "$WORK"
expect "$PLACE" colored "$DARK"

begin "the bus ends: the dock stays, at rest, and ends with exit code 0"
kill "$BUS_PID"
gone() { grep -q "no more use of the session bus" "$LOG"; }
eventually gone || fail "not in the log"
expect async-io,muelle-dbus,muelle-linux,muelle-log threads
rests 1 true
expect "$PLACE" colored "$DARK"
stop_dock

echo "$CASES checks passed"
