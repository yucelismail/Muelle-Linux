#!/usr/bin/env bash
# Which of KWin's effects minimizes windows while the built Linux dock is
# there, and after it: a KWin of its own without a screen.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   scripts/linux/test-effect.sh
#
# Needs KWin, dbus-daemon, gdbus and python3-gi. Environment: that of harness.sh.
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
written() { grep -rliE "squash|magiclamp" "$WORK/home" --exclude=muelle.log || true; }
expect "" written
# This is where KWin has its settings.
[[ -n $(find "$WORK/home" -maxdepth 1 -name 'kwin*') ]] || fail "KWin has no files there"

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

# How long the end of the dock takes, in ms.
stop_and_time() {
  local before
  before=$(date +%s%N)
  stop_dock
  ms=$((($(date +%s%N) - before) / 1000000))
}
begin "without a bus the dock ends at once"
start_dock '{"pinned": ["red.desktop"], "genie": false}'
expect 1 shown
sleep 0.3
stop_and_time
usual=$ms
KWIN_BUS_IS=$BUS
DOCK_ENV=(DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent)
starts "no more use of the session bus"
stop_and_time
((ms < usual + 200)) || fail "it took $ms ms, usually $usual"

begin "nor does it wait on a bus without KWin"
mkdir "$WORK/other"
start_bus "$WORK/other"
DOCK_ENV=(DBUS_SESSION_BUS_ADDRESS="$BUS")
starts "KWin does not tell how windows minimize"
stop_and_time
((ms < usual + 200)) || fail "it took $ms ms, usually $usual"

begin "a KWin that cannot load Magic Lamp keeps its own effect"
cat >"$WORK/fake.py" <<'PY'
import os
from gi.repository import Gio, GLib
flags = Gio.DBusConnectionFlags
bus = Gio.DBusConnection.new_for_address_sync(
    os.environ["DBUS_SESSION_BUS_ADDRESS"], flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION, None, None)
arg = '<arg type="s" direction="in"/>'
yes = '<arg type="b" direction="out"/>'
xml = f"""<node><interface name="org.kde.kwin.Effects"><method name="isEffectLoaded">{arg}{yes}</method>
<method name="loadEffect">{arg}{yes}</method><method name="unloadEffect">{arg}</method></interface></node>"""
def called(_bus, _sender, _path, _interface, method, body, call):
    effect = body.unpack()[0]
    print(method, effect, flush=True)
    answer = method == "isEffectLoaded" and effect == "squash"
    call.return_value(None if method == "unloadEffect" else GLib.Variant("(b)", (answer,)))
bus.register_object("/Effects", Gio.DBusNodeInfo.new_for_xml(xml).interfaces[0], called, None, None)
Gio.bus_own_name_on_connection(bus, "org.kde.KWin", 0, lambda *_: print("ready", flush=True), None)
GLib.MainLoop().run()
PY
isolated_bg env DBUS_SESSION_BUS_ADDRESS="$BUS" python3 "$WORK/fake.py" >"$WORK/fake.out"
FAKE=$ISO_LAST
eventually grep -q ready "$WORK/fake.out" || fail "the fake KWin did not start"
starts "$OWN"
stop_dock
expect "ready isEffectLoaded magiclamp isEffectLoaded squash loadEffect magiclamp" xargs -a "$WORK/fake.out"
kill "$FAKE"
BUS=$KWIN_BUS_IS
expect squash loaded

begin "a KWin that no longer answers does not hold it up"
DOCK_ENV=(DBUS_SESSION_BUS_ADDRESS="$BUS")
starts "$LAMP"
KWIN=$(pgrep -f -- "kwin_wayland --virtual .*$WORK/tell-display" | head -n 1)
kill -STOP "$KWIN"
stop_and_time
kill -CONT "$KWIN"
((ms < usual + 450)) || fail "it took $ms ms, usually $usual"
kill "$WINDOWS"

echo "$CASES cases passed ($KIND)"
