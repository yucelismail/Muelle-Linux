#!/usr/bin/env bash
# Opens and closes windows next to the built Linux dock and looks at what it
# shows for them, in a compositor of its own without a screen.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   scripts/linux/test-live.sh         # in Sway, on the screen
#   scripts/linux/test-live.sh kwin    # in KWin, if it is installed: it gives
#                                      # no pictures, so only from the log
#
# Environment: ROUNDS (how often 50 apps come and go in the check for leaks,
# 5), IDLE (seconds in which nothing may happen, 3) and that of harness.sh.
# Needs Xwayland for one of the cases.
set -euo pipefail

ROUNDS=${ROUNDS:-5}
# shellcheck source=scripts/linux/live.sh
source "$(dirname "${BASH_SOURCE[0]}")/live.sh"
for ((number = 0; number < 100 || number < 50 * ROUNDS; number++)); do app "many$number" '#0ff'; done

begin "windows from before have their place and their dot"
tell "open blue" "open red"
start_dock "$(pins red yellow)"
shows "red. yellow | blue."
grep -q '^.*installed apps: ' "$LOG" || fail "the apps were not read"

begin "an app has a dot for each of its windows, up to three"
quiet_for 0.6
before=$(drawn)
of_blue() { # how many windows
  [[ $KIND == kwin || $(ipc -t get_tree | grep -c '"app_id": "blue"') == "$1" ]]
}
tell "open blue"
eventually of_blue 2 || fail "there is no second window"
shows "red. yellow | blue.."
expect $((before + 1)) drawn
tell "open blue"
eventually of_blue 3 || fail "there is no third window"
shows "red. yellow | blue..."
expect $((before + 2)) drawn
tell "open blue"
eventually of_blue 4 || fail "there is no fourth window"
sleep 0.5
shows "red. yellow | blue..."
expect $((before + 2)) drawn
# Of a program with several windows one may go.
tell "close blue"
eventually of_blue 3 || fail "the fourth window stays"
sleep 0.5
shows "red. yellow | blue..."
expect $((before + 2)) drawn
tell "close blue" "close blue"
eventually of_blue 1 || fail "the others stay"
shows "red. yellow | blue."
quiet_for 0.6
[[ $(drawn) -gt $((before + 2)) ]] || fail "the dots stay"
before=$(drawn)

begin "a pinned app gets its dot, and only that is new"
tell "open yellow"
if [[ $KIND == sway ]]; then shows "red. yellow. | blue."; else expect $((before + 1)) drawn; fi

begin "a window of no app is shown all the same, and is not remembered"
tell "open odd"
shows "red. yellow. | blue. program."
tell "close odd"
shows "red. yellow. | blue."

begin "closed apps stay as the last used ones, without a dot"
tell "close blue" "close yellow"
shows "red. yellow | blue"
tell "open green"
shows "red. yellow | green. | blue"
tell "open blue"
shows "red. yellow | green. blue."
# In two rounds: what is closed in one keeps its order.
tell "close blue"
shows "red. yellow | green. | blue"
tell "close green"

begin "an app ID that comes late"
tell "open what"
shows "red. yellow | program. | green blue"
tell "rename what green"
if [[ $KIND == sway && $(sway --version) =~ \ 1\.[0-9]($|[^0-9]) ]]; then
  echo "  left out: before 1.10 Sway tells docks only the first one"
  sleep 0.5
  shows "red. yellow | program. | green blue"
else
  shows "red. yellow | green. | blue"
fi
tell "close green"
shows "red. yellow | green blue"

begin "a window of X11 is found by its class"
if command -v Xwayland >/dev/null; then
  # Both compositors tell it to their children.
  if [[ $KIND == sway ]]; then ipc exec "$WORK/tell-display" >/dev/null; fi
  eventually test -s "$WORK/display" || fail "the compositor has no Xwayland"
  read -r X COOKIE <"$WORK/display"
  isolated_bg env DISPLAY="$X" ${COOKIE:+XAUTHORITY="$COOKIE"} python3 scripts/linux/x11-window.py GreenClass \
    >"$WORK/x11.log" 2>&1
  X11=$ISO_LAST
  eventually grep -q '^mapped$' "$WORK/x11.log" || {
    cat "$WORK/x11.log" >&2
    fail "the window of X11 did not come"
  }
  shows "red. yellow | green. | blue"
  kill "$X11"
  shows "red. yellow | green blue"
else
  echo "  left out: Xwayland is not installed"
fi

if [[ $KIND == sway ]]; then
  begin "the pointer rests on the dock while apps come and go"
  # In the middle, where the bar stays below it.
  still
  picture before
  pointer move 640 680
  still
  differs_from before || fail "nothing is larger under the pointer"
  same_when_it_comes_again() { # what the dock shows
    still
    picture rests
    away
    shows "$1"
    pointer move 640 680
    still
    same_as rests || { cp "$WORK/rests.ppm" "$WORK/now.ppm" ${LOGS:+"$LOGS"} && false; } || fail "it looks different once the pointer comes again"
  }
  tell "open odd"
  same_when_it_comes_again "red. yellow | program. | green blue"
  tell "open blue" "close odd"
  same_when_it_comes_again "red. yellow | blue. | green"
  away
  # The end of the bar goes from under it.
  tell "open odd" "open odder" "open oddest"
  shows "red. yellow | blue. program. program. program. | green"
  still
  picture before
  pointer move 880 680
  still
  differs_from before || fail "nothing is larger under the pointer"
  tell "close odd" "close odder" "close oddest" "close blue"
  # No longer larger there either.
  still
  picture left
  away
  still
  same_as left || fail "it stays large although the pointer is no longer on it"
  shows "red. yellow | blue green"

  begin "dots at other scales"
  for SCALE in 1.25 2; do
    ipc output "$FIRST" mode "$(python3 -c "print('%dx%d' % ($W * $SCALE, $H * $SCALE))")" scale "$SCALE" >/dev/null
    shows "red. yellow | blue green"
    tell "open yellow"
    shows "red. yellow. | blue green"
    tell "close yellow"
    shows "red. yellow | blue green"
  done
  SCALE=1
  ipc output "$FIRST" mode "${W}x$H" scale 1 >/dev/null
fi
stop_dock

if [[ $KIND == sway ]]; then
  begin "the settings leave out dots, last used apps and the separator"
  # Sway tells first what came last.
  in_order yellow blue
  start_dock '{"pinned": ["red.desktop"], "recent": ["green.desktop"]}'
  shows "red. | blue. yellow. | green"
  stop_dock
  start_dock '{"pinned": ["red.desktop"], "recent": ["green.desktop"], "showIndicators": false, "showRecents": false, "separatePinned": false}'
  shows "red blue yellow"
  stop_dock
  tell "close yellow" "close blue"
fi

begin "with 100 apps open the bar fits, and then rests"
opens=() closes=()
for number in {0..99}; do opens+=("open many$number") closes+=("close many$number"); done
DOCK_ENV=(WAYLAND_DEBUG=1)
rm -f "$WORK/dock.log"
start_dock "$(pins red)"
expect 1 shown
tell "${opens[@]}"
eventually_slowly grep -q 'icons shown: 101 of 101' "$LOG" || fail "not all icons are there"
eventually grep -q 'labels ready: 101 of 101' "$LOG" || fail "not all names are there"
(($(width) <= 1280)) || fail "$(width) pixels of 1280"
if [[ $KIND == sway ]]; then expect 101 eval 'dock | tr " " "\n" | grep -c "\\."'; fi
rests
expect_idle
tell "${closes[@]}"
shows "red. | many many many"
rests
expect_idle
stop_dock
DOCK_ENV=()

begin "50 apps come and go $ROUNDS times: no memory is lost"
# Pages of a program that was just built count as changed by the only process
# that has it open, until they are on the disk.
sync
start_dock "$(pins red)"
expect 1 shown
kept=()
for ((round = 0; round < ROUNDS; round++)); do
  # Others each time: the same ones would hide that they are kept. Three of
  # the round before are still there as the last used ones.
  opens=() closes=() all=$((round == 0 ? 51 : 54))
  for ((number = 50 * round; number < 50 * round + 50; number++)); do
    opens+=("open many$number") closes+=("close many$number")
  done
  tell "${opens[@]}"
  eventually_slowly grep -q "icons shown: $all of $all" "$LOG" || fail "not all icons are there"
  eventually grep -q "labels ready: $all of $all" "$LOG" || fail "not all names are there"
  tell "${closes[@]}"
  shows "red. | many many many"
  rests
  read -r private _ files threads <<<"$(held)"
  kept+=("$private")
  [[ $threads == "${first_threads:=$threads}" && $files == "${first_files:=$files}" ]] ||
    fail "$threads threads and $files files, at first $first_threads and $first_files"
  rm -f "$LOG.seen"
  : >"$LOG"
done
echo "  KiB after each round: ${kept[*]}; $first_threads threads, $first_files files"
# The first round fills what is kept for later ones. After that it grows by
# some 100 KiB. A dock that kept the pictures and labels of closed apps grows
# by some 160 with each.
grown=$((kept[ROUNDS - 1] - kept[1]))
((grown <= 300)) || fail "$grown KiB more"
stop_dock
kill "$WINDOWS"

echo "$CASES cases passed ($KIND)"
