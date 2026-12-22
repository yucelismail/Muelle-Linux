# shellcheck shell=bash
# Sourced after sway.sh by the scripts that need a session bus of their own,
# with or without a stand-in for the settings portal on it.
#
# Needs dbus-daemon, and for the portal:
#   cargo build -p muelle-desktop --example fake-portal
#
# Environment: PORTAL (that program; by default the debug one).

# Starts a bus without any services. Sets BUS (its address) and BUS_PID.
start_bus() { # folder for its files
  local folder=$1
  rm -f "$folder/bus" "$folder/bus.out"
  BUS=unix:path=$folder/bus
  isolated_bg dbus-daemon --config-file="$PWD/scripts/linux/bus.conf" --address="$BUS" \
    --nofork --nopidfile --print-address >"$folder/bus.out" 2>"$folder/bus.log"
  # shellcheck disable=SC2034 # used by the scripts that source this file
  BUS_PID=$ISO_LAST
  # Printed once it listens.
  eventually test -s "$folder/bus.out" || {
    echo "the bus did not start:" >&2
    cat "$folder/bus.log" >&2
    exit 1
  }
}

# Starts the portal on that bus. Sets PORTAL_PID.
start_portal() { # folder for its files
  local program=${PORTAL:-${CARGO_TARGET_DIR:-target}/debug/examples/fake-portal}
  [[ -x $program ]] || {
    echo "no program at $program; run: cargo build -p muelle-desktop --example fake-portal" >&2
    exit 1
  }
  PORTAL_FILES=$1/portal
  rm -f "$PORTAL_FILES".{in,out}
  mkfifo "$PORTAL_FILES.in"
  # The redirections are the portal's own: in the background bash replaces
  # stdin. Open for writing too, so that its input does not end after one
  # command and nobody else has to keep it open.
  # shellcheck disable=SC2016 # expanded by that shell
  isolated_bg env DBUS_SESSION_BUS_ADDRESS="$BUS" \
    sh -c 'exec "$1" <>"$2.in" >"$2.out"' sh "$program" "$PORTAL_FILES"
  # shellcheck disable=SC2034 # used by the scripts that source this file
  PORTAL_PID=$ISO_LAST
  eventually test -s "$PORTAL_FILES.out" || {
    echo "the portal did not start" >&2
    exit 1
  }
}

# Sends a command (examples/fake-portal.rs) and prints the answer.
portal() { # words of the command
  local before
  before=$(wc -l <"$PORTAL_FILES.out")
  # Also for reading, or this would wait for a portal that has ended.
  echo "$*" 1<>"$PORTAL_FILES.in"
  # shellcheck disable=SC2329 # called by eventually
  answered() { (($(wc -l <"$PORTAL_FILES.out") > before)); }
  eventually answered || {
    echo "the portal does not answer: $*" >&2
    exit 1
  }
  tail -n 1 "$PORTAL_FILES.out"
}
