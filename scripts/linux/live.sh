# shellcheck shell=bash
# Sourced by the tests that open windows next to the built dock: a compositor
# of its own without a screen, windows to open and close in it, and a look at
# what the dock shows for them. KIND is sway or kwin; KWin gives no pictures,
# so there it is only the length of the bar, from the log.
#
# Needs what harness.sh needs, and the examples client and pointer.
#
# A script may set KWIN_OUTPUTS (1), KWIN_SCALE (1), KWIN_FOCUS (how much KWin
# keeps new windows from the front, up to 4), and KWIN_BUS=1 for a bus of KWin's own
# through which it can be told what to do (`script`) and asked (`print`); this needs dbus-daemon
# and gdbus.

# shellcheck source=scripts/linux/harness.sh
source "$(dirname "${BASH_SOURCE[0]}")/harness.sh"
# shellcheck source=scripts/linux/pointer.sh
source scripts/linux/pointer.sh

KIND=${1:-sway} IDLE=${IDLE:-3}
[[ $KIND == sway || $KIND == kwin ]] || {
  echo "usage: $0 [sway|kwin]" >&2
  exit 2
}
CLIENT=$(realpath -m -- "${CARGO_TARGET_DIR:-target}/debug/examples/client")
[[ -x $CLIENT ]] || {
  echo "no program at $CLIENT; run: cargo build -p muelle-wayland --example client" >&2
  exit 1
}

# The real drawing, with an icon of one color for each app.
PLAIN=()
DATA=$WORK/home
mkdir -p "$DATA/icons/hicolor/48"
printf '%s\n' '[Icon Theme]' Name=hicolor Directories=48 '[48]' Size=48 Type=Scalable \
  MinSize=1 MaxSize=512 >"$DATA/icons/hicolor/index.theme"
app() { # name, color, more lines
  echo "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"48\" height=\"48\"><rect width=\"48\" height=\"48\" fill=\"$2\"/></svg>" \
    >"$DATA/icons/hicolor/48/$1.svg"
  printf '%s\n' '[Desktop Entry]' Type=Application "Name=$1" Exec=true "Icon=$1" "${@:3}" \
    >"$DATA/applications/$1.desktop"
}
app red '#f00'
app yellow '#ff0'
app blue '#00f'
app green '#0f0' StartupWMClass=GreenClass
# What a window without an app gets.
app application-x-executable '#f0f'
rm "$DATA/applications/application-x-executable.desktop"

# What the dock shows, from left to right: colors, a `.` for each dot, and `|`
# for a separator.
dock() {
  picture screen || {
    echo "no picture"
    return
  }
  python3 - "$WORK/screen.ppm" "${SCALE:-1}" <<'PY'
import re, sys
data = open(sys.argv[1], "rb").read()
scale = float(sys.argv[2])
header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
width, height = int(header[1]), int(header[2])
pixels = data[header.end():]
names = {b"\xff\0\0": "red", b"\xff\xff\0": "yellow", b"\0\0\xff": "blue", b"\0\xff\0": "green",
         b"\xff\0\xff": "program", b"\0\xff\xff": "many", b"\x8e\x8e\x93": "gray"}
def pixel(x, y):
    return pixels[(y * width + x) * 3:(y * width + x) * 3 + 3]
def icons(y):
    found, start = [], 0
    for x in range(1, width + 1):
        if x == width or pixel(x, y) != pixel(start, y):
            if pixel(start, y) in names and x - start >= 5:
                found.append((names[pixel(start, y)], start, x))
            start = x
    return found
# A row through the middle of the icons: the bar is 8 from the edge, the dots
# have 9 and the padding is as wide as the rest of its 66.
line = max(range(height - int(75 * scale), height - int(16 * scale)), key=lambda y: len(icons(y)))
row = icons(line)
if not row:
    sys.exit(print("none"))
middle = (row[0][1] + row[0][2]) // 2
top = bottom = line
while pixel(middle, bottom) in names:
    bottom += 1
while pixel(middle, top) in names:
    top -= 1
# A separator is shorter than an icon.
line = (top + bottom) // 2
words, end = [], None
for name, left, right in row:
    if end is not None and any(
        max(abs(a - b) for a, b in zip(pixel(x, line), pixel(end + 1, line))) > 12 for x in range(end + 2, left - 2)
    ):
        words.append("|")
    # Not as far to the side as the round corner of the bar.
    beside, below = (3 * left + right) // 4, range(bottom + 1, bottom + int(9 * scale))
    def lit(x):
        return any(max(abs(a - b) for a, b in zip(pixel(x, y), pixel(beside, y))) > 60 for y in below)
    # From left to right, one after the other.
    dots = [lit(x) for x in range(beside, right - (right - left) // 4 + 1)]
    words.append(name + "." * sum(now and not before for before, now in zip(dots, dots[1:])))
    end = right
print(*words)
PY
}

tell() { # commands, each one argument
  local command
  for command in "$@"; do
    sent=$((sent + 1))
    echo "$command"
  done 1<>"$WORK/client.in"
  # shellcheck disable=SC2329 # called by eventually
  carried_out() { [[ $(grep -c '^done$' "$WORK/client.out") -ge $sent ]]; }
  eventually carried_out || fail "the windows did not follow: $*"
}

# The width of the bar's surface, as the dock last drew it.
width() { grep -oE '[0-9]+x[0-9]+ at' "$LOG" | tail -n 1 | cut -dx -f1; }
drawn() { grep -cE 'dock (shown|redrawn)' "$LOG" || true; }

# Until the dock has logged nothing for this long: then all pictures have come.
quiet_for() { # seconds
  local before now
  before=$(wc -c <"$LOG")
  for _ in {1..40}; do
    sleep "$1"
    now=$(wc -c <"$LOG")
    [[ $now == "$before" ]] && return
    before=$now
  done
  fail "the dock does not come to rest"
}

# A second after the last picture the dock lets go of sizes it no longer uses.
rests() { quiet_for 1.8; }

# For a hundred processes one after the other.
eventually_slowly() { eventually "$@" || eventually "$@" || eventually "$@"; }

# Nothing moves any more, and what was new has its label.
still() {
  quiet_for 0.8
  # shellcheck disable=SC2329 # called by eventually
  stays() { picture still && sleep 0.3 && same_as still; }
  eventually stays || fail "the dock does not stand still"
}

in_order() { # apps, each of whose windows is on the screen before the next one
  local app
  for app in "$@"; do
    tell "open $app"
    # shellcheck disable=SC2329 # called by eventually
    is_open() { ipc -t get_tree | grep -q "\"app_id\": \"$app\""; }
    eventually is_open || fail "there is no window of $app"
  done
}

pins() { # names
  python3 -c '
import json, sys
print(json.dumps({"pinned": [name + ".desktop" for name in sys.argv[1:]]}))' "$@"
}

printf '%s\n' '#!/bin/sh' "echo \"\$DISPLAY \$XAUTHORITY\" >$WORK/display" >"$WORK/tell-display"
chmod +x "$WORK/tell-display"
if [[ $KIND == kwin ]]; then
  KWIN_ENV=(KWIN_WAYLAND_NO_PERMISSION_CHECKS=1 KWIN_SCREENSHOT_NO_PERMISSION_CHECKS=1)
  if [[ -n ${KWIN_FOCUS:-} ]]; then
    printf '%s\n' '[Windows]' "FocusStealingPreventionLevel=$KWIN_FOCUS" >"$WORK/home/kwinrc"
  fi
  if [[ -n ${KWIN_BUS:-} ]]; then
    start_bus "$WORK"
    # What a script prints is to be in the log of KWin.
    KWIN_ENV+=(DBUS_SESSION_BUS_ADDRESS="$BUS" QT_FORCE_STDERR_LOGGING=1
      QT_LOGGING_RULES="js*=true;kwin_scripting*=true")
  fi
  start_kwin() {
    isolated_bg "${OWN_HOME[@]}" "${KWIN_ENV[@]}" kwin_wayland --virtual --no-lockscreen \
      --output-count "${KWIN_OUTPUTS:-1}" --socket muelle-kwin --width 1280 --height 720 --xwayland "$WORK/tell-display" >"$WORK/sway.log" 2>&1
    eventually test -S "$ISO_RUNTIME/muelle-kwin" || {
      echo "KWin did not start" >&2
      exit 1
    }
  }
  start_kwin
  if [[ ${KWIN_SCALE:-1} != 1 ]]; then
    # It writes down a new output with a scale of 1, whatever `--scale` says.
    # The next one reads that.
    eventually test -s "$WORK/home/kwinoutputconfig.json"
    kill "$ISO_LAST"
    wait "$ISO_LAST" || true
    rm -f "$ISO_RUNTIME"/muelle-kwin*
    sed -i -E "s/\"scale\": [0-9.]+/\"scale\": $KWIN_SCALE/
      # Next to the first output, which is now smaller.
      s/\"x\": 1280/\"x\": $(python3 -c "print(int(1280 / $KWIN_SCALE))")/" "$WORK/home/kwinoutputconfig.json"
    start_kwin
  fi
  DISPLAY_SOCKET=$ISO_RUNTIME/muelle-kwin
  if [[ -n ${KWIN_BUS:-} ]]; then
    call() { # path, method, arguments
      isolated env DBUS_SESSION_BUS_ADDRESS="$BUS" gdbus call --session --dest org.kde.KWin \
        --object-path "$1" --method "$2" "${@:3}"
    }
    # Runs JavaScript in KWin. `find` there is the window with an app ID.
    script() {
      local number file
      # KWin takes each name once.
      file=$(mktemp "$WORK/script.XXXXXX")
      printf '%s\n' 'const find = (id) => workspace.windowList().find((w) => w.resourceClass == id);' "$1" \
        >"$file"
      number=$(call /Scripting org.kde.kwin.Scripting.loadScript "$file" "$file" | tr -dc 0-9-)
      [[ $number =~ ^[0-9]+$ ]] || fail "KWin does not take the script: $1"
      call "/Scripting/Script$number" org.kde.kwin.Script.run >/dev/null
    }
    # What an expression in KWin's scripts is.
    print() { # JavaScript
      local mark
      mark=$(mktemp -u MARKXXXXXXXX)
      # The brackets end it, also if it is empty.
      script "print('$mark<' + ($1) + '>');"
      eventually grep -q "$mark<" "$WORK/sway.log" || return
      sed -n "s/.*$mark<\(.*\)>.*/\1/p" "$WORK/sway.log"
    }
    bus_works() { call /Scripting org.freedesktop.DBus.Peer.Ping >/dev/null 2>&1; }
    eventually bus_works || fail "KWin is not on the bus"
  fi
else
  invisible_cursor "$DATA/icons"
  XWAYLAND=enable
  start_sway "$WORK" "${OWN_HOME[@]:1}" "${HEADLESS[@]}" XCURSOR_PATH="$DATA/icons" XCURSOR_THEME=default
  FIRST=$(outputs) W=1280 H=720
  start_pointer "$WORK" $W $H
  away
fi

mkfifo "$WORK/client.in"
# shellcheck disable=SC2016 # expanded by that shell
isolated_bg env WAYLAND_DISPLAY="$DISPLAY_SOCKET" \
  sh -c 'exec "$1" <>"$2.in" >"$2.out" 2>&1' sh "$CLIENT" "$WORK/client"
# shellcheck disable=SC2034 # the tests end it
WINDOWS=$ISO_LAST
sent=0
eventually test -e "$WORK/client.out"

# With pictures it is `dock` that is compared. Without, the length of the bar:
# each icon has 48 and 12 between them, a separator 1 instead of 48. Around it
# are padding, shadow and growth, which the first dock tells.
shows() { # what `dock` prints
  if [[ $KIND == sway ]]; then
    expect "$1" dock
    return
  fi
  local icons separators
  icons=$(tr ' ' '\n' <<<"$1" | grep -cv '|')
  separators=$(tr ' ' '\n' <<<"$1" | grep -c '|' || true)
  expect $((REST + 60 * icons + LINE * separators)) width
}
if [[ $KIND == kwin ]]; then
  start_dock "$(pins red)"
  expect 1 shown
  one=$(width)
  stop_dock
  start_dock "$(pins red yellow)"
  expect 1 shown
  [[ $(width) == $((one + 60)) ]] || fail "an icon more is not 60 more: $one, $(width)"
  stop_dock
  settings_with_line=$(python3 -c 'import json; print(json.dumps({"pinned": ["red.desktop", "muelle:separator:1", "yellow.desktop"]}))')
  start_dock "$settings_with_line"
  expect 1 shown
  LINE=$(($(width) - one - 60)) REST=$((one - 60))
  stop_dock
fi
