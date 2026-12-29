#!/usr/bin/env bash
# What the built Linux dock starts when an app is clicked, in a compositor of
# its own without a screen.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   scripts/linux/test-launch.sh        # in Sway
#   scripts/linux/test-launch.sh kwin   # in KWin, if it is installed: only
#                                       # there a window needs the token of the
#                                       # click to come to the front
#
# Needs dbus-daemon, and gdbus with KWin. There is no systemd on that bus:
# starting apps as its services is tested in crates/muelle-desktop.
#
# Environment: IDLE (seconds in which nothing may happen, 3) and that of
# harness.sh.
set -euo pipefail

if [[ ${1:-} == kwin ]] && ! command -v gdbus >/dev/null; then
  echo "gdbus is not installed" >&2
  exit 1
fi
# shellcheck disable=SC2034 # for live.sh
KWIN_BUS=1 KWIN_FOCUS=4
# shellcheck source=scripts/linux/live.sh
source "$(dirname "${BASH_SOURCE[0]}")/live.sh"
W=1280 H=720
[[ $KIND == sway ]] || start_pointer "$WORK" $W $H

# The app that is started. It writes down how, waits as long as `delay` says,
# and then opens a window whose name is its app ID and the count of starts.
STARTS=$WORK/starts.log PROGRAM="$WORK/a program"
: >"$STARTS"
echo 0 >"$WORK/delay"
cat >"$PROGRAM" <<APP
#!/bin/bash
[[ \$2 != --no-token ]] || unset XDG_ACTIVATION_TOKEN
printf '%s in %s,' "\$1" "\$PWD" >"$WORK/line.\$\$"
printf ' <%s>' "\${@:2}" >>"$WORK/line.\$\$"
echo " token:\${XDG_ACTIVATION_TOKEN:+yes} old:\${DESKTOP_STARTUP_ID:+yes}" >>"$WORK/line.\$\$"
# Before the start is counted: the test goes on as soon as it is.
single=
[[ ! -e "$WORK/single" ]] || single=yes
cat "$WORK/line.\$\$" >>"$STARTS"
count=\$(wc -l <"$STARTS")
sleep "\$(cat "$WORK/delay")"
[[ -z \$single ]] || exit 0
exec "$CLIENT" "\$1" "\$1\$count"
APP
chmod +x "$PROGRAM"
exec_of() { # app, the rest of its command line, more lines
  app "$1" "$2" "${@:4}"
  sed -i "s|^Exec=.*|Exec=\"$PROGRAM\" $1 $3|" "$DATA/applications/$1.desktop"
}
exec_of red '#f00' '"two words" --url=%u %U "%c"' "Path=$WORK/home"
exec_of yellow '#ff0' --no-token "Path=/nonexistent"

starts() { wc -l <"$STARTS"; }
last_start() { tail -n 1 "$STARTS"; }
told() { last_start | sed 's/ token:.*//'; }
# A busy compositor may take longer than the dock waits.
has_token() { [[ $(last_start) == *" token:yes old:yes" ]] || grep -q "no activation token in time" "$LOG"; }
# Two icons, red and yellow.
over() { # app
  case $1 in
    red) pointer move $((W / 2 - 30)) $((H - 41)) ;;
    yellow) pointer move $((W / 2 + 30)) $((H - 41)) ;;
  esac
}
# Not so soon after the one before that it is a double click.
click() { # app, middle-
  sleep 0.35
  over "$1"
  # A click is for what is drawn: here the frame before may have a gap.
  sleep 0.15
  pointer "${2:-}press"
  pointer "${2:-}release"
}
# Whatever was to start has started.
stays_at() { # starts
  sleep 0.5
  [[ $(starts) == "$1" ]] || fail "expected $1 starts, got: $(cat "$STARTS")"
}
if [[ $KIND == sway ]]; then
  windows() {
    ipc -t get_tree | python3 -c '
import json, sys
def walk(node):
    if node.get("pid"):
        print(node["name"] + "*" * node["focused"])
    for child in node["nodes"] + node["floating_nodes"]:
        walk(child)
walk(json.load(sys.stdin))'
  }
  front() { windows | sed -n 's/\*$//p'; }
  names() { windows | tr -d '*' | sort | xargs; }
  close_all() { ipc '[title=".*"]' kill >/dev/null; }
else
  front() { print "workspace.activeWindow ? workspace.activeWindow.caption : ''"; }
  names() { print "workspace.windowList().map((w) => w.caption).filter((c) => /^(red|yellow)/.test(c)).sort().join(' ')"; }
  close_all() { script "workspace.windowList().filter((w) => /^(red|yellow)/.test(w.caption)).forEach((w) => w.closeWindow());"; }
fi
nothing_open() {
  close_all
  expect "" names
  shows "red yellow"
}
logged() { grep -c "$1" "$LOG" || true; }
ends() {
  alive || fail "the dock is gone"
  ! grep -qwE "red|yellow|a program" "$LOG" || fail "the log tells what was started"
  stop_dock
}

start_dock "$(pins red yellow)"
shows "red yellow"
# Until all installed apps are known a click starts nothing.
sleep 0.5

begin "a click starts an app that is not open, as its entry says"
click red
expect 1 starts
expect "red in $WORK/home, <two words> <--url=> <red>" told
has_token || fail "started without a token: $(last_start)"
expect red1 front
shows "red. yellow"

begin "a click on an open app starts nothing"
click red
stays_at 1

begin "a middle click opens another window"
click red middle-
expect 2 starts
expect red2 front
expect "red1 red2" names

begin "only a press and a release of one button on one icon are a click"
over yellow
pointer middle-press
over red
pointer middle-release
over yellow
pointer press
pointer middle-release
# Over its middle it would make a group.
pointer move $((W / 2 - 8)) $((H - 41))
pointer release
stays_at 2

begin "a folder that is not there is the user's own"
click yellow
expect 3 starts
expect "yellow in $WORK/home, <--no-token>" told
expect "red1 red2 yellow3" names
if [[ $KIND == kwin ]]; then
  begin "without the token the window stays behind"
  sleep 0.5
  expect red2 front
  nothing_open

  begin "with it the window comes before that of another app"
  # KWin lets windows of the app in front come there without one.
  click yellow
  expect yellow4 front
  click red
  expect red5 front
fi
nothing_open

begin "clicks while an app is starting are one"
echo 1.5 >"$WORK/delay"
before=$(starts)
click red
click red
click red
expect $((before + 1)) starts
expect "red$((before + 1))" names
stays_at $((before + 1))
expect "red$((before + 1))" front

begin "a middle click starts one more even then"
click yellow middle-
click yellow middle-
expect $((before + 3)) starts
expect "red$((before + 1)) yellow$((before + 2)) yellow$((before + 3))" names
echo 0 >"$WORK/delay"
nothing_open

begin "after its window is closed an app starts again"
before=$(starts)
click red
expect "red$((before + 1))" names
nothing_open
click red
expect "red$((before + 2))" names
nothing_open

if [[ $KIND == kwin ]]; then
  begin "an app that is open on another desktop starts once here, too"
  desktop() { # index
    script "workspace.currentDesktop = workspace.desktops[$1];"
    expect "$1" print "workspace.desktops.indexOf(workspace.currentDesktop)"
  }
  script "workspace.createDesktop(1, 'two');"
  expect 2 print "workspace.desktops.length"
  before=$(starts)
  click red
  expect "red$((before + 1))" names
  desktop 1
  echo 1.5 >"$WORK/delay"
  click red
  expect $((before + 2)) starts
  click red
  expect "red$((before + 1)) red$((before + 2))" names
  stays_at $((before + 2))
  echo 0 >"$WORK/delay"
  desktop 0
  nothing_open
fi

begin "and at once if it was asked for one more window, and opened none"
before=$(starts)
click red
expect "red$((before + 1))" names
touch "$WORK/single"
click red middle-
expect $((before + 2)) starts
rm "$WORK/single"
nothing_open
click red
expect "red$((before + 3))" names
nothing_open

# KWin would minimize the window. Sway cannot, so there this only sees that
# nothing starts twice; src/launch.rs has a test for the time.
for pause in 0 0.2 0.35 "the window is there"; do
  begin "a double click starts one, and leaves its window alone: $pause"
  before=$(starts)
  if [[ $pause == the* ]]; then
    # So late that it is no double click any more.
    echo 0.7 >"$WORK/delay"
    click red
    expect "red$((before + 1))" front
    echo 0 >"$WORK/delay"
  else
    click red
    sleep "$pause"
  fi
  pointer press
  pointer release
  stays_at $((before + 1))
  expect "red$((before + 1))" front
  nothing_open
done

begin "a click on an app that has been open for a while is for its window"
before=$(starts)
click red
expect "red$((before + 1))" front
sleep 0.6
click red
if [[ $KIND == kwin ]]; then expect "" front; else expect "red$((before + 1))" front; fi
stays_at $((before + 1))
nothing_open

begin "a program that is gone is a line in the log, and the next click tries again"
mv "$PROGRAM" "$PROGRAM.gone"
before=$(starts)
click red
expect 1 logged "cannot start an application: its program is not there"
click red
expect 2 logged "cannot start an application: its program is not there"
mv "$PROGRAM.gone" "$PROGRAM"
click red
expect $((before + 1)) starts
expect "red$((before + 1))" names
nothing_open

begin "a compositor that does not answer: once without a token, and never again"
if [[ $KIND == sway ]]; then COMPOSITOR=$SWAY; else COMPOSITOR=$(pgrep -f -- "kwin_wayland --virtual .*$WORK/tell-display" | head -n 1); fi
before=$(starts) late=$(logged "no activation token in time")
sleep 0.35
over red
sleep 0.15
# The click waits in the dock's socket.
kill -STOP "$DOCK"
pointer press
pointer release
kill -STOP "$COMPOSITOR"
kill -CONT "$DOCK"
expect $((before + 1)) starts
got=$(last_start)
kill -CONT "$COMPOSITOR"
[[ $got == *" token: old:" ]] || fail "started with a token: $got"
expect $((late + 1)) logged "no activation token in time"
expect "red$((before + 1))" names
stays_at $((before + 1))
nothing_open

begin "an app outlives the dock"
click red
expect "red$((before + 2))" names
# The thread for the bus wakes once more when the time is over that it would
# have waited for this launch (PATIENCE in portal.rs, 5 s).
sleep 5
expect_idle
ends
sleep 0.3
expect "red$((before + 2))" names
close_all
expect "" names

begin "with a bus on which there is no systemd"
[[ $KIND == kwin ]] || start_bus "$WORK"
DOCK_ENV=(DBUS_SESSION_BUS_ADDRESS="$BUS")
start_dock "$(pins red yellow)"
shows "red yellow"
sleep 0.5
before=$(starts)
click red
expect "red$((before + 1))" front
expect 1 logged "an application starts without systemd"
ends
close_all
expect "" names

begin "started by something that ignores how its programs end"
# The dock inherits that, and could not tell that an app has started.
cat >"$WORK/ignoring" <<RUN
#!/bin/bash
exec env --ignore-signal=CHLD "$BIN"
RUN
chmod +x "$WORK/ignoring"
BIN=$WORK/ignoring
start_dock "$(pins red yellow)"
shows "red yellow"
sleep 0.5
before=$(starts)
click red
expect "red$((before + 1))" front
expect 1 logged "an application starts without systemd"
expect 0 logged "cannot start an application"
ends
close_all
kill "$WINDOWS"

echo "$CASES cases passed ($KIND)"
