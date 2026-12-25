#!/usr/bin/env bash
# Which of KWin's effects minimizes windows while the built Linux dock is
# there, and after it: a KWin of its own without a screen.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   scripts/linux/test-effect.sh
#
# Needs KWin, dbus-daemon and gdbus. Environment: that of harness.sh.
set -euo pipefail

command -v gdbus >/dev/null || {
  echo "gdbus is not installed" >&2
  exit 1
}
# shellcheck disable=SC2034 # for live.sh
KWIN_BUS=1
set -- kwin
# shellcheck source=scripts/linux/live.sh
source "$(dirname "${BASH_SOURCE[0]}")/live.sh"

effect() { call /Effects "org.kde.kwin.Effects.$1Effect" "$2" >/dev/null; }
is_loaded() { call /Effects org.kde.kwin.Effects.isEffectLoaded "$1" | grep -q true; }
loaded() {
  local effect all=
  for effect in squash magiclamp; do
    if is_loaded "$effect"; then all+="$effect "; fi
  done
  echo "${all% }"
}
starts() { # what the log says, settings
  start_dock "${2:-$(pins red)}"
  expect 1 shown
  expect 1 grep -c "$1" "$LOG"
}
LAMP="windows minimize with Magic Lamp" OWN="windows minimize as the user has set it"
# shellcheck disable=SC2034 # for harness.sh
DOCK_ENV=(DBUS_SESSION_BUS_ADDRESS="$BUS")

begin "windows flow into the dock as long as it is there"
expect squash loaded
starts "$LAMP"
expect magiclamp loaded
# KWin reads its settings again.
call /KWin org.kde.KWin.reconfigure >/dev/null
sleep 0.5
expect magiclamp loaded
stop_dock
expect squash loaded

begin "nothing is written into KWin's settings"
! grep -rqiE "squash|magiclamp" "$WORK/home/kwinrc" 2>/dev/null || fail "$(cat "$WORK/home/kwinrc")"

begin "whoever has turned the animation off keeps that"
effect unload squash
starts "$OWN"
expect "" loaded
stop_dock
expect "" loaded

begin "or has chosen Magic Lamp"
effect load magiclamp
starts "$OWN"
stop_dock
expect magiclamp loaded
effect load squash
effect unload magiclamp

begin "or changes it while the dock is there"
starts "$LAMP"
effect unload magiclamp
stop_dock
expect "" loaded
effect load squash

begin "a dock that is killed leaves it to the next session"
starts "$LAMP"
kill -9 "$DOCK"
expect_end 137
expect magiclamp loaded
starts "$OWN"
stop_dock
effect load squash
effect unload magiclamp

begin "the setting turns it off"
start_dock '{"pinned": ["red.desktop"], "genie": false}'
expect 1 shown
sleep 0.5
expect squash loaded
stop_dock
expect squash loaded

begin "without KWin on the bus the dock ends at once"
DOCK_ENV=(DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent)
starts "no more use of the session bus"
before=$(date +%s%N)
stop_dock
(($(date +%s%N) - before < 1000000000)) || fail "it took too long"
expect squash loaded

begin "a KWin that no longer answers does not hold it up"
DOCK_ENV=(DBUS_SESSION_BUS_ADDRESS="$BUS")
starts "$LAMP"
KWIN=$(pgrep -f -- "kwin_wayland --virtual .*$WORK/tell-display" | head -n 1)
kill -STOP "$KWIN"
before=$(date +%s%N)
stop_dock
took=$((($(date +%s%N) - before) / 1000000))
kill -CONT "$KWIN"
((took < 1500)) || fail "it took $took ms"
kill "$WINDOWS"

echo "$CASES cases passed ($KIND)"
