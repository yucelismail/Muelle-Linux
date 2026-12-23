#!/usr/bin/env bash
# Checks what the dock learns about open windows, and what it can do with
# them, in a compositor of its own without a screen.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example windows --example client
#   scripts/linux/test-windows.sh         # in Sway
#   scripts/linux/test-windows.sh kwin    # in KWin, if it is installed
#
# Environment: TIMES (how many windows come and go in the check for leaks,
# 200) and that of harness.sh.
set -euo pipefail

# shellcheck source=scripts/linux/harness.sh
source "$(dirname "${BASH_SOURCE[0]}")/harness.sh"

KIND=${1:-sway} TIMES=${TIMES:-200}
[[ $KIND == sway || $KIND == kwin ]] || {
  echo "usage: scripts/linux/test-windows.sh [sway|kwin]" >&2
  exit 2
}
EXAMPLES=$(realpath -m -- "${CARGO_TARGET_DIR:-target}/debug/examples")
for program in windows client; do
  [[ -x $EXAMPLES/$program ]] || {
    echo "no program $program; run: cargo build -p muelle-wayland --example $program" >&2
    exit 1
  }
done

start_kwin() { # environment
  isolated_bg "${OWN_HOME[@]}" "$@" kwin_wayland --virtual --no-lockscreen --socket "$KWIN_SOCKET" \
    --width 1280 --height 720 >"$WORK/sway.log" 2>&1
  KWIN=$ISO_LAST
  eventually test -S "$ISO_RUNTIME/$KWIN_SOCKET" || fail "KWin did not start"
  DISPLAY_SOCKET=$ISO_RUNTIME/$KWIN_SOCKET
}

# Starts one of the example programs with its commands from a pipe.
start_example() { # name of its files, program
  rm -f "$WORK/$1".{in,out}
  mkfifo "$WORK/$1.in"
  # shellcheck disable=SC2016 # expanded by that shell
  isolated_bg env WAYLAND_DISPLAY="$DISPLAY_SOCKET" \
    sh -c 'exec "$1" <>"$2.in" >"$2.out" 2>&1' sh "$EXAMPLES/$2" "$WORK/$1"
  LAST=$ISO_LAST
  # That file comes after the pipe is open; what is written before is lost.
  eventually test -e "$WORK/$1.out" || fail "$2 did not start"
  sent[$1]=0
}
declare -A sent

# Sends a command and waits until it was carried out. What is printed from
# here on is what `sees` looks at.
tell() { # name, command
  local name=$1
  shift
  sent[$name]=$((sent[$name] + 1))
  if [[ $name == client* ]]; then MARK=$(wc -l <"$WORK/windows.out"); fi
  echo "$*" 1<>"$WORK/$name.in"
  # shellcheck disable=SC2329 # called by eventually
  carried_out() { [[ $(grep -c '^done$' "$WORK/$name.out") -ge ${sent[$name]} ]]; }
  eventually carried_out || fail "$name did not carry out: $*"
}

mark() { MARK=$(wc -l <"$WORK/windows.out"); }

told() { tail -n +$((MARK + 1)) "$WORK/windows.out" | grep -qE "$1"; }

sees() { # pattern
  eventually told "$1" || {
    tail -n 15 "$WORK/windows.out" >&2
    fail "the dock was not told: $1"
  }
}

sees_not() { # pattern; after something that would have come later
  ! told "$1" || {
    tail -n 15 "$WORK/windows.out" >&2
    fail "the dock was told: $1"
  }
}

order() { # app IDs, from back to front
  local MARK
  mark
  tell windows list
  tail -n +$((MARK + 1)) "$WORK/windows.out" | grep '^order' | tail -n "$1" | sed 's/.*app=\([^ ]*\).*/\1/' | xargs
}

if [[ $KIND == kwin ]]; then
  KWIN_SOCKET=muelle-kwin
  PID=true

  begin "without KWin's permission: a dock, and no windows"
  start_kwin LANG=C
  start_dock '{}'
  expect 1 shown
  grep -q 'windows: none' "$LOG" || fail "the log does not say so"
  grep -q 'windows at the start: 0' "$LOG" || fail "no first list"
  stop_dock
  kill "$KWIN"
  wait "$KWIN" 2>/dev/null || true
  rm -f "$ISO_RUNTIME/$KWIN_SOCKET"*
  start_kwin KWIN_WAYLAND_NO_PERMISSION_CHECKS=1
else
  PID=false
  start_sway "$WORK" "${OWN_HOME[@]:1}" "${HEADLESS[@]}"
  ON=$(outputs)
fi

# Pages of a program that was just built count as changed by the only process
# that has it open, until they are on the disk.
sync
start_example client client
start_example windows windows
WATCHER=$LAST

begin "no windows: the first list is empty"
MARK=0
sees '^first 0$'
kill "$WATCHER"

begin "windows from before are the first list"
tell client open one
tell client open two
sleep 0.5
start_example windows windows
WATCHER=$LAST
MARK=0
sees '^first 2$'
sees "^opened app=one title=3 pid=$PID on=.+ here=true"
sees "^opened app=two title=3 pid=$PID on=.+ here=true"
[[ $KIND == kwin ]] || sees "app=one .* on=$ON "

begin "a new window"
tell client open three
sees '^(opened|changed) app=three .*active'

begin "a title is no change"
tell client title three another
sees '^retitled$'
sees_not '^(changed|opened|closed)'

begin "an app ID that comes late"
tell client rename three four
# What the compositor calls that window from now on.
LATE=four
if [[ $KIND == sway && $(sway --version) =~ \ 1\.[0-9]($|[^0-9]) ]]; then
  # Before 1.10 Sway tells docks only the first one.
  LATE=three
  tell client title four other
  sees '^retitled$'
  sees_not '^changed'
else
  sees '^changed app=four '
fi
sees_not '^(opened|closed)'

begin "very long names of characters of several bytes"
tell client long four 3000
sees '^retitled$'
tell windows list
tail -n 5 "$WORK/windows.out" | grep -q "app=$LATE title=510 " || fail "the title was not cut"

begin "activate"
mark
tell windows activate one
sees '^changed app=one .*active'
expect "$LATE one" order 2

begin "close: the program is asked"
mark
tell windows close "$LATE"
eventually grep -q '^asked four$' "$WORK/client.out" || fail "it was not asked"
sees '^closed, 2 left$'

begin "minimize"
mark
tell windows minimize one
if [[ $KIND == kwin ]]; then
  sees '^changed app=one .*minimized'
  mark
  tell windows activate one
  sees '^changed app=one .*active$'
else
  # Sway takes the request and does nothing.
  asked=$MARK
  tell client title one same
  sees '^retitled$'
  MARK=$asked
  sees_not minimized
fi

if [[ $KIND == sway ]]; then
  begin "another output: the windows are told to be there, and back"
  ipc create_output >/dev/null
  expect 2 eval 'outputs | wc -w'
  OTHER=$(outputs | tr ' ' '\n' | grep -vx "$ON")
  mark
  ipc '[app_id=one]' move container to output "$OTHER" >/dev/null
  sees "^changed app=one .* on=$OTHER "
  mark
  ipc output "$OTHER" unplug >/dev/null
  sees "^changed app=one .* on=$ON "

  begin "no output: the first list comes all the same"
  ipc output "$ON" disable >/dev/null
  expect "" outputs
  start_example blind windows
  eventually grep -q '^first 2$' "$WORK/blind.out" || fail "it did not come"
  kill "$LAST"
  LAST=$WATCHER
  mark
  ipc output "$ON" enable >/dev/null
  sees "^changed app=one .* on=$ON "
fi

begin "$TIMES windows come and go: no memory is lost"
# A first round fills what is kept for later ones.
before=$(grep -c '^cycled$' "$WORK/client.out" || true)
cycled() { [[ $(grep -c '^cycled$' "$WORK/client.out") -gt $before ]]; }
round() {
  before=$(grep -c '^cycled$' "$WORK/client.out" || true)
  echo "cycle gone $TIMES" 1<>"$WORK/client.in"
  sent[client]=$((sent[client] + 1))
  for _ in 1 2 3; do eventually cycled && break; done
  cycled || fail "the windows did not all come and go"
  sleep 0.5
}
# Private memory without shm, which is the compositor's as well.
memory() { DOCK=$LAST held | cut -d' ' -f1; }
kept=()
for _ in 1 2 3 4 5; do
  round
  kept+=("$(memory)")
done
echo "  KiB after each $TIMES: ${kept[*]}"
# A dock that keeps closed windows grows by about 70 KiB here.
grown=$((kept[4] - kept[0]))
((grown <= 24 * TIMES / 200)) || fail "$grown KiB more after $((4 * TIMES)) windows"
mark
tell windows list
sees '^order app=one '
sees_not '^order app=gone'
came=$(grep -c '^opened app=gone' "$WORK/windows.out" || true)
# One that comes and goes while the dock does not get to run is no news.
((came <= 5 * TIMES && came >= 5 * TIMES * 95 / 100)) || fail "told of $came of $((5 * TIMES)) windows"

kill "$LAST"

begin "the real dock: another title 10 times a second draws nothing"
# It writes every request to the compositor to its error output.
DOCK_ENV=(WAYLAND_DEBUG=1)
rm -f "$WORK/dock.log"
start_dock '{}'
expect 1 shown
sleep 1
grep -q 'commit' "$WORK/dock.log" || fail "this build does not write its requests"
commits() { grep -c 'wl_surface.*commit' "$WORK/dock.log"; }
titles() { grep -cE '\.title.*"title [0-9]' "$WORK/dock.log" || true; }
before=$(commits)
tell client storm one 10 3
[[ $(titles) -ge 25 ]] || fail "only $(titles) titles came"
[[ $(commits) == "$before" ]] || fail "$(($(commits) - before)) commits"
stop_dock

echo "$CASES cases passed ($KIND)"
