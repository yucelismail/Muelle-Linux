#!/usr/bin/env bash
# A dock that hides by itself (`autoHide`, `smartHide`), in a compositor of its
# own without a screen: when it comes and goes, that it keeps no space free and costs
# nothing while it is away.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   scripts/linux/test-hide.sh [sway [PART]]   # on the screen
#   scripts/linux/test-hide.sh kwin [PART]     # if it is installed: it gives no
#                                              # pictures, so by what windows get
#                                              # and where it believes the icons
#                                              # to be
#
# The parts are bottom, left, right, smart, opposite, peek and panel (KWin), and
# cases and lasts (Sway);
# without one all are run. They may run at the same time.
#
# Environment: IDLE (seconds in which nothing may happen, 3), TIMES (how often
# the dock comes and goes in the check for leaks, 15) and that of harness.sh.
# shellcheck disable=SC2329 # called by `eventually`
set -euo pipefail

TIMES=${TIMES:-15} PART=${2:-all}
[[ $PART =~ ^(all|bottom|left|right|smart|opposite|peek|panel|cases|lasts)$ ]] || {
  echo "unknown part $PART" >&2
  exit 2
}
wanted() { [[ $PART == all || $PART == "$1" ]]; }
# shellcheck disable=SC2034 # for live.sh
KWIN_BUS=1
# shellcheck source=scripts/linux/live.sh
source "$(dirname "${BASH_SOURCE[0]}")/live.sh"
# For `drawings`.
DOCK_ENV=(WAYLAND_DEBUG=1)

hiding() { # edge, more settings
  echo "{\"autoHide\": true, \"dockPosition\": \"$1\", \"showRecents\": false,
    \"pinned\": [\"red.desktop\", \"yellow.desktop\", \"blue.desktop\"]${2:+, $2}}"
}
start() { # settings
  rm -f "$WORK/dock.log"
  start_dock "$1"
  expect 1 shown
}
ends() {
  alive || fail "the dock is gone"
  stop_dock
}
# Where the surface takes the pointer now: x, y, width and height. With `times`
# for how many ms the dock at the bottom was last out.
input() {
  python3 - "$WORK/dock.log" "${1:-}" <<'PY'
import re, sys
# The blur has regions too, and labels have an empty one.
regions, last, came, out = {}, "", None, 0
for line in open(sys.argv[1], errors="replace"):
    if match := re.search(r"create_region\(wl_region[@#](\d+)", line):
        regions.pop(match[1], None)
    elif match := re.search(r"wl_region[@#](\d+)\.add\(([^)]*)", line):
        regions[match[1]] = match[2].replace(",", "")
    elif match := re.search(r"set_input_region\(wl_region[@#](\d+)", line):
        if match[1] not in regions:
            continue
        last = regions[match[1]]
        now = float(re.search(r"\[ *([\d.]+)\]", line)[1])
        if not re.search(r" [26]$", last):
            came = now if came is None else came
        elif came is not None:
            # The clock counts microseconds in 32 bits.
            came, out = None, (now - came) % (2**32 / 1000)
print(round(out) if sys.argv[2] else last)
PY
}
# Another dock stands for a panel.
panel() { # its edge
  mkdir -p "$WORK/panel/muelle"
  rm -f "$WORK/panel/muelle/muelle.log"
  printf '%s\n' '{"pinned": ["0.desktop", "1.desktop", "2.desktop", "3.desktop", "4.desktop", "5.desktop"], "dockPosition": "'"${1:-bottom}"'"}' \
    >"$WORK/panel/muelle/config.json"
  isolated_bg "${OWN_HOME[@]}" MUELLE_PLAIN=1 XDG_CONFIG_HOME="$WORK/panel" XDG_STATE_HOME="$WORK/panel" \
    WAYLAND_DISPLAY="$DISPLAY_SOCKET" "$BIN" 2>/dev/null
  PANEL=$ISO_LAST
  # shellcheck disable=SC2329 # called by eventually
  is_there() { grep -q "dock shown" "$WORK/panel/muelle/muelle.log"; }
  eventually is_there || fail "there is no panel"
}
no_panel() {
  kill "$PANEL"
  wait "$PANEL" || fail "the panel failed"
}

smart() { hiding bottom | sed 's/"autoHide"/"smartHide"/'; }
# Whether the bar takes the pointer, or only a strip at the edge.
away_now() { [[ $(input) =~ \ [26]$ ]]; }
out_now() { [[ -n $(input) ]] && ! away_now; }
goes_away() { eventually away_now || fail "it stays: $(input)"; }
comes_back() { eventually out_now || fail "it stays away: $(input)"; }
stays_out() {
  sleep 0.6
  out_now || fail "it went: $(input)"
}
stays_away() {
  sleep 0.6
  away_now || fail "it came: $(input)"
}

# With a panel only on the other side the dock is at the edge of the screen, but
# cannot know: the pointer has to reach it all the same.
opposite() {
  begin "opposite: a panel on the other side changes nothing for the pointer"
  panel right
  start "$(hiding left)"
  away_side() { [[ $(input) =~ ^[0-9]+\ [0-9]+\ 6\  ]]; }
  eventually away_side || fail "it takes the pointer at $(input)"
  sleep 0.5
  pointer move 0 $((H / 2))
  out_side() { ! away_side; }
  eventually out_side || fail "it does not come"
  begin "opposite: it stays under a pointer that does not move"
  sleep 2.5
  out_side || fail "it went from under the pointer"
  pointer move 640 200
  eventually away_side || fail "it does not go"
  ends
  no_panel
}

if [[ $KIND == kwin ]]; then
  W=1280 H=720
  start_pointer "$WORK" $W $H
  pointer move 640 200
  icon() {
    print "((r) => r.width ? [r.x, r.y, r.width, r.height].map(Math.round).join(' ') : 'none')(find('red').iconGeometry)"
  }
  has_icon() { [[ $(icon) != none ]]; }
  tell "open red"
  expect true print "String(!!find('red'))"
  script "find('red').frameGeometry = { x: 10, y: 10, width: 64, height: 64 };"
  area="((r) => [r.x, r.y, r.width, r.height].join(' '))(workspace.clientArea(KWin.MaximizeArea, workspace.screens[0], workspace.currentDesktop))"

  for edge in bottom left right; do
    wanted $edge || continue
    begin "$edge: windows have the whole screen, and minimize to where the icon will be"
    start "$(hiding "$edge" | sed 's/"autoHide": true/"autoHide": false/')"
    eventually has_icon || fail "no icon"
    sleep 0.4
    shown_at=$(icon)
    [[ $(print "$area") != "0 0 $W $H" ]] || fail "the dock that stays keeps nothing free"
    ends
    start "$(hiding "$edge")"
    expect "0 0 $W $H" print "$area"
    expect "$shown_at" icon
    # At the very edge, not above a panel that is not there.
    case $edge in
      bottom) strip="[0-9]+ [0-9]+ [0-9]+ 2" ;;
      *) strip="[0-9]+ [0-9]+ 2 [0-9]+" ;;
    esac
    [[ $(input) =~ ^$strip$ ]] || fail "it takes the pointer at $(input)"
    begin "$edge: at rest while hidden"
    rests
    expect_idle
    begin "$edge: it comes and goes, and the icon stays where it was"
    drawn=$(drawings)
    # shellcheck disable=SC2046 # two numbers
    case $edge in
      bottom) pointer move 640 $((H - 1)) ;;
      left) pointer move 0 360 ;;
      right) pointer move $((W - 1)) 360 ;;
    esac
    comes() { (($(drawings) > drawn + 3)) && [[ ! $(input) =~ ^$strip$ ]]; }
    eventually comes || fail "it does not come"
    pointer move 640 200
    gone() { [[ $(input) =~ ^$strip$ ]]; }
    eventually gone || fail "it does not go"
    expect "$shown_at" icon
    ends
  done

  if wanted smart; then
    # The bar with three icons is at 547 646, and has 186x66.
    put() { # x, y
      script "find('red').frameGeometry = { x: $1, y: $2, width: 64, height: 64 };"
      expect "$1 $2" print "find('red').x + ' ' + find('red').y"
    }
    begin "smart: a window that does not reach the bar changes nothing"
    put 600 582
    start "$(smart)"
    expect "0 0 $W $H" print "$area"
    comes_back
    stays_out
    rests
    expect_idle
    begin "smart: it goes when the window in front reaches the bar, and comes back"
    put 600 583
    goes_away
    rests
    expect_idle
    put 483 650
    comes_back
    put 484 650
    goes_away
    begin "smart: the pointer at the edge brings it over the window"
    pointer move 640 $((H - 1))
    comes_back
    pointer move 640 200
    goes_away
    begin "smart: a minimized window is not there"
    script "find('red').minimized = true;"
    comes_back
    script "find('red').minimized = false;"
    goes_away
    begin "smart: behind another app it does not count, on the desktop it does"
    tell "open blue"
    script "find('blue').frameGeometry = { x: 10, y: 10, width: 64, height: 64 }; workspace.activeWindow = find('blue');"
    comes_back
    script "workspace.activeWindow = null;"
    goes_away
    begin "smart: something that is no app leaves it as it is"
    script "find('blue').skipTaskbar = true; workspace.activeWindow = find('blue');"
    stays_away
    script "find('blue').skipTaskbar = false;"
    comes_back
    begin "smart: the desktop is shown"
    script "workspace.activeWindow = find('red');"
    goes_away
    # Not over D-Bus: that lasts only as long as who asked.
    script "workspace.slotToggleShowDesktop();"
    comes_back
    script "workspace.slotToggleShowDesktop();"
    script "workspace.activeWindow = find('red');"
    goes_away
    ends
    begin "smart: it starts away under a window"
    start "$(smart)"
    stays_away
    [[ $(input times) == 0 ]] || fail "it was there for $(input times) ms"
    ends
    begin "smart: another program's panel is counted in"
    panel
    put 600 500
    start "$(smart)"
    comes_back
    put 600 501
    goes_away
    ends
    no_panel
    tell "close blue"
    pointer move 640 200
  fi
  if wanted opposite; then opposite; fi
  if wanted peek; then
    asks() { script "find('$1').demandsAttention = ${2:-true};"; }
    # It takes the pointer for about so many ms, by the times in its log: a
    # busy machine sees it late. The slide away comes on top.
    out_for() {
      local ms
      comes_back
      goes_away
      ms=$(input times)
      ((ms > $1 - 100 && ms < $1 + 900)) || fail "it was out for $ms ms, not $1"
    }
    begin "peek: it comes while an app asks for attention, and goes"
    tell "open blue"
    expect true print "String(!!find('blue'))"
    script "workspace.activeWindow = find('blue');"
    start "$(hiding bottom)"
    stays_away
    asks red
    out_for 2400
    rests
    expect_idle
    begin "peek: not again while it asks"
    asks red
    stays_away
    begin "peek: a pointer that comes meanwhile keeps it"
    asks red false
    asks red
    comes_back
    pointer move 640 $((H - 30))
    sleep 3
    out_now || fail "it went from under the pointer"
    pointer move 640 200
    goes_away
    begin "peek: it takes in a window that is minimized, and goes"
    script "find('blue').minimized = true;"
    out_for 1450
    script "find('blue').minimized = false;"
    stays_away
    begin "peek: not over a window that fills the screen"
    script "find('blue').fullScreen = true; workspace.activeWindow = find('blue');"
    asks red false
    asks red
    stays_away
    script "find('blue').fullScreen = false;"
    stays_away
    begin "peek: after magnification it tells where its icons rest"
    at_rest=$(icon)
    [[ $at_rest == *" 48 48" ]] || fail "the icon is at $at_rest"
    read -r x y _ <<<"$at_rest"
    pointer move $((x + 24)) $((H - 1))
    comes_back
    pointer move $((x + 24)) $((y + 24))
    is_magnified() { [[ $(icon) != *" 48 48" && $(icon) != none ]]; }
    eventually is_magnified || fail "the icon is not magnified: $(icon)"
    pointer move 640 200
    goes_away
    expect "$at_rest" icon
    begin "peek: a window that leaves the full screen for the dock"
    script "find('blue').fullScreen = true; workspace.activeWindow = find('blue');"
    stays_away
    script "find('blue').minimized = true;"
    out_for 1450
    rests
    expect_idle
    ends
    begin "peek: over the window for which it hides"
    script "find('blue').fullScreen = false; find('blue').minimized = false; workspace.activeWindow = find('blue');"
    script "find('blue').frameGeometry = { x: 600, y: 650, width: 64, height: 64 };"
    asks red false
    start "$(smart)"
    stays_away
    asks red
    out_for 2400
    ends
    asks red false
    tell "close blue"
  fi
  if ! wanted panel; then
    echo "$CASES cases passed ($KIND)"
    exit
  fi
  begin "a panel on the same edge: the pointer has more room above it"
  panel
  start "$(hiding bottom)"
  [[ $(input) =~ \ 6$ ]] || fail "it takes the pointer at $(input)"
  pointer move 640 $((H - 82 - 3))
  comes() { [[ ! $(input) =~ \ 6$ ]]; }
  eventually comes || fail "it does not come above the panel"
  pointer move 640 200
  gone() { [[ $(input) =~ \ 6$ ]]; }
  eventually gone || fail "it does not go"
  begin "the pointer at the edge of the screen, behind the panel, brings it too"
  pointer move 640 $((H - 1))
  eventually comes || fail "it does not come from behind the panel"
  begin "it waits for the pointer to cross the panel, and stays under it"
  sleep 0.7
  comes || fail "it did not wait"
  pointer move 640 $((H - 82 - 30))
  sleep 2
  comes || fail "it went from under the pointer"
  pointer move 640 200
  eventually gone || fail "it does not go"
  begin "it goes again if the pointer stays behind the panel"
  pointer move 640 $((H - 1))
  eventually comes || fail "it does not come a second time"
  sleep 2.5
  gone || fail "it stays: $(input)"
  sleep 1
  gone || fail "it comes again and again"
  pointer move 640 200
  begin "the panel goes: noticed the next time the dock hides"
  no_panel
  pointer move 640 $((H - 1))
  eventually comes || fail "it does not come"
  pointer move 640 200
  gone() { [[ $(input) =~ \ 2$ ]]; }
  eventually gone || fail "it takes the pointer at $(input)"
  ends
  echo "$CASES cases passed ($KIND)"
  exit
fi

# The edge of the screen in the middle of the dock.
edge_at() { # edge
  case $1 in
    bottom) echo $((W / 2)) $((H - 1)) ;;
    left) echo 0 $((H / 2)) ;;
    right) echo $((W - 1)) $((H / 2)) ;;
  esac
}
to_edge() {
  # shellcheck disable=SC2046 # two numbers
  pointer move $(edge_at "$1")
}
hidden() { eventually same_as empty || fail "the dock is still there"; }
is_out() { eventually differs_from empty || fail "the dock does not come"; }
stays_hidden() { # seconds
  sleep "$1"
  same_as empty || fail "the dock is there"
}

away
picture empty
for edge in bottom left right; do
  wanted $edge || continue
  begin "$edge: it starts hidden, keeps nothing free and costs nothing"
  start "$(hiding "$edge")"
  stays_hidden 0.5
  expect "${W}x$H" free_area "$FIRST"
  expect_idle

  begin "$edge: only a pointer that rests at the edge brings it"
  to_edge "$edge"
  sleep 0.06
  away
  stays_hidden 0.6
  over "$edge" $SECOND_ICON 30
  stays_hidden 0.5
  to_edge "$edge"
  is_out
  sleep 0.5
  picture out
  same_as out || fail "it does not stand still"
  expect_idle

  begin "$edge: it stays under the pointer, and goes when that has left"
  over "$edge" $SECOND_ICON 30
  sleep 0.8
  differs_from empty || fail "it went under the pointer"
  away
  sleep 0.15
  differs_from empty || fail "it went at once"
  hidden
  expect_idle
  ends
done

if wanted smart; then
  begin "smart: it is there without windows, and keeps nothing free"
  start "$(smart)"
  is_out
  stays_out
  expect "${W}x$H" free_area "$FIRST"
  expect_idle
  begin "smart: it goes for a window, which it would lie on"
  in_order red
  goes_away
  rests
  expect_idle
  to_edge bottom
  comes_back
  away
  goes_away
  tell "close red"
  comes_back
  hidden_not() { differs_from empty; }
  eventually hidden_not || fail "it cannot be seen"
  ends
  begin "smart: with autoHide too it is always away"
  start "$(hiding bottom '"smartHide": true')"
  stays_hidden 0.6
  ends
fi

if wanted opposite; then opposite; fi

if wanted cases; then
  begin "it is caught on its way"
  start "$(hiding bottom '"dockAutoHideSpeed": "smooth"')"
  to_edge bottom
  is_out
  sleep 0.6
  away
  sleep 0.36
  to_edge bottom
  sleep 0.6
  differs_from empty || fail "it went"
  away
  hidden
  ends

  begin "a dock that comes looks like one that stays"
  start "$(hiding bottom '"magnification": false, "showLabels": false')"
  to_edge bottom
  is_out
  sleep 0.8
  expect "red yellow blue" dock
  away
  hidden
  begin "what it shows is kept while it is away, also when a window opens"
  drawn() { grep -c "icons shown\|labels ready" "$LOG" || true; }
  # The last steps of the slide are too small to be seen.
  rests
  before=$(drawn)
  ((before > 0)) || fail "nothing was drawn"
  in_order yellow
  heard() { grep -qF '.app_id, (Some("yellow"))' "$WORK/dock.log"; }
  eventually heard || fail "the dock does not know of the window"
  # A second after that it lets go of what no dock shows.
  rests
  to_edge bottom
  # By its input: the window is in the picture, too.
  comes_back
  quiet_for 0.8
  [[ $(drawn) == "$before" ]] || fail "it was all drawn anew: $(grep "icons shown\|labels ready" "$LOG")"
  tell "close yellow"
  away
  hidden
  ends

  begin "at scale 1.25"
  ipc output "$FIRST" scale 1.25 >/dev/null
  sleep 0.3
  picture empty
  start "$(hiding bottom)"
  stays_hidden 0.5
  pointer size 1024 576
  pointer move 512 575
  is_out
  pointer move 512 100
  hidden
  ends
  ipc output "$FIRST" scale 1 >/dev/null
  pointer size "$W" "$H"
  away
  sleep 0.3
  picture empty

  begin "not over a window that fills the screen"
  # Under it the dock would not be shown at all.
  start "$(hiding bottom)"
  in_order red
  ipc '[app_id="red"]' fullscreen enable >/dev/null
  sleep 0.4
  picture full
  to_edge bottom
  sleep 0.6
  same_as full || fail "it came"
  away
  ends
  tell "close red"
  sleep 0.3
  picture empty

  begin "not under a button that is held at the edge"
  start "$(hiding bottom)"
  pointer move $((W / 2)) $((H - 1))
  pointer press
  sleep 0.6
  same_as empty || fail "it came"
  pointer release
  away
  to_edge bottom
  is_out
  over bottom $SECOND_ICON 30
  pointer press
  away
  sleep 0.8
  differs_from empty || fail "it went from under a button"
  pointer release
  hidden
  ends
fi

if wanted lasts; then
  begin "out and at rest it holds one buffer, not those of the slide"
  start "$(hiding bottom '"magnification": false, "showLabels": false')"
  to_edge bottom
  is_out
  sleep 1.5
  out=$(held)
  # shellcheck disable=SC2086 # four numbers
  python3 - $out <<'PY' || fail "out and at rest it holds $out"
import sys
sys.exit(int(sys.argv[2]) > 384)
PY
  away
  hidden
  ends

  begin "it comes and goes $TIMES times: nothing piles up"
  DOCK_ENV=()
  start "$(hiding bottom)"
  comes_and_goes() { # times
    local _
    for _ in $(seq "$1"); do
      to_edge bottom
      sleep 0.35
      away
      sleep 0.55
    done
  }
  comes_and_goes 4
  hidden
  # Until it has let go of the buffers of the slide.
  sleep 1.5
  before=$(held)
  comes_and_goes "$TIMES"
  hidden
  sleep 1.5
  after=$(held)
  echo "  private KiB, shm KiB, files, threads: $before, then $after"
  # shellcheck disable=SC2086 # four numbers each
  python3 - $before $after <<'PY' || fail "$before, then $after"
import sys
before, after = [list(map(int, sys.argv[i:i + 4])) for i in (1, 5)]
sys.exit(not (after[0] <= before[0] + 256 and after[1:] == before[1:]))
PY
  ends
fi
echo "$CASES cases passed ($KIND)"
