#!/usr/bin/env bash
# Phase 0 spike (f): hides the bottom Plasma panel while a dock runs, without
# writing anything to the user's settings, and checks that it comes back on
# every way out. The parts are in f-panel/: take.js and give.js run in
# plasmashell, guard.js runs in KWin. `e-edge` stands in for the dock.
#
# A real plasmashell and KWin run nested in a headless Sway, never the user's
# (plan-linux.md §12.2): isolate.sh gives a private runtime directory, and
# here they also get a private HOME, XDG directories and session bus (with no
# activatable services) and no system bus, so nothing outside $WORK changes.
# Do not run `plasmashell` outside of this, not even `--version`: it starts
# kactivitymanagerd in the real session and leaves its files in the real home.
#
# Usage (from the repository root, after
# `cargo build -p spikes-linux --bin e-edge`):
#   systemd-run --user --scope -p MemoryMax=3G bash spikes/linux/f-panel-test.sh
# Environment: BIN (default target/debug/e-edge), RUNS (kills to time, 10),
# SHOTS (a directory for screenshots, needs grim).
# Exits with 1 if a check fails.
set -euo pipefail
export LC_ALL=C # in a Turkish locale `[a-z]` does not match "i"

HERE=$(dirname "$(realpath "${BASH_SOURCE[0]}")")
# shellcheck source=spikes/linux/isolate.sh
source "$HERE/isolate.sh"

BIN=$(realpath "${BIN:-target/debug/e-edge}")
RUNS=${RUNS:-10}
WORK=$(mktemp -d)
cleanup_work() { rm -rf "$WORK"; }
ISO_CLEANUP=cleanup_work
isolate_init "$WORK/rt"
mkdir -p "$WORK"/{home,config,data/applications,cache,state,bin}
RC=$WORK/config/plasmashellrc
KLOG=$WORK/kwin.log
FAILED=0 N=0 DOCK='' GUARD='' SHELL_PID=''

SESSION=(
  HOME="$WORK/home" XDG_CONFIG_HOME="$WORK/config" XDG_DATA_HOME="$WORK/data"
  XDG_CACHE_HOME="$WORK/cache" XDG_STATE_HOME="$WORK/state"
  DBUS_SESSION_BUS_ADDRESS="unix:path=$WORK/rt/spike-bus"
  DBUS_SYSTEM_BUS_ADDRESS="unix:path=$WORK/no-system-bus"
  XDG_CURRENT_DESKTOP=KDE KDE_FULL_SESSION=true KDE_SESSION_VERSION=6
  XDG_SESSION_TYPE=wayland QT_QPA_PLATFORM=wayland LANG=C.UTF-8
)
run() { isolated env "${SESSION[@]}" WAYLAND_DISPLAY=kwin "$@"; }
run_bg() { isolated_bg env "${SESSION[@]}" WAYLAND_DISPLAY=kwin "$@"; }

wait_for() { # tenths of a second, command...
  local n=$1
  shift
  for _ in $(seq "$n"); do "$@" >/dev/null 2>&1 && return; sleep 0.1; done
  return 1
}
need() { # what, tenths, command...
  local what=$1
  shift
  wait_for "$@" || { echo "gave up waiting for $what" >&2; tail -n 20 "$WORK"/*.log >&2; exit 1; }
}
check() { # name, expected, got
  if [[ $2 == "$3" ]]; then printf 'ok    %-58s %s\n' "$1" "$3"
  else printf 'FAIL  %-58s %s (expected %s)\n' "$1" "$3" "$2"; FAILED=1; fi
}

# -- KWin and plasmashell over D-Bus
scripting() { run busctl --user call org.kde.KWin /Scripting org.kde.kwin.Scripting "$@"; }
load() { # file, name
  scripting loadScript ss "$1" "$2" >/dev/null
  scripting start >/dev/null
}
plasma() { # PlasmaShell script text; prints its output
  run busctl --user --json=short call org.kde.plasmashell /PlasmaShell \
    org.kde.PlasmaShell evaluateScript s "$1" |
    python3 -I -c 'import json, sys; print(json.load(sys.stdin)["data"][0], end="")'
}
cat >"$WORK/state.js" <<'JS'
var area = workspace.clientArea(KWin.MaximizeArea, workspace.activeScreen, workspace.currentDesktop);
var o = workspace.activeScreen.geometry, out = [];
workspace.windowList().forEach(function (w) {
  var g = w.frameGeometry;
  if (w.dock) out.push((g.width > g.height && g.y > 0 ? "bottom" : "top") + "=" + (g.y >= o.y + o.height ? "out" : w.hidden ? "hidden" : "shown"));
  else if (w.resourceClass === "e-edge") out.push("dock-gap=" + (o.y + o.height - g.y - g.height));
});
print("STATE reserved=" + (o.height - area.height) + " " + out.sort().join(" ") + " END");
JS
state() {
  local before
  before=$(grep -c 'STATE.*END' "$KLOG" || true)
  N=$((N + 1))
  load "$WORK/state.js" "state-$N"
  wait_for 30 eval "[[ \$(grep -c 'STATE.*END' '$KLOG') -gt $before ]]" || true
  scripting unloadScript s "state-$N" >/dev/null
  grep 'STATE.*END' "$KLOG" | tail -n 1 | sed 's/.*STATE //; s/ END.*//'
}
user_mode() { # what the settings file holds
  sed -n '/^\[PlasmaViews\]\[Panel [0-9]*\]$/,/^$/s/^panelVisibility=//p' "$RC" | head -n 1 | grep . || echo unset
}
real_mode() { # PanelView's own mode; `hiding` cannot tell 0 from 3
  plasma 'panels().forEach(function (p) { if (p.location === "bottom") print(p.hiding); });'
}
shot() { [[ -z ${SHOTS:-} ]] || isolated env WAYLAND_DISPLAY=wayland-1 grim "$SHOTS/f-$1.png"; }

# -- the session
printf '%s\n' '<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">' \
  "<busconfig><type>session</type><listen>unix:path=$WORK/rt/spike-bus</listen><auth>EXTERNAL</auth>" \
  '<policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/></policy></busconfig>' \
  >"$WORK/bus.conf"
run_bg dbus-daemon --config-file="$WORK/bus.conf" --nofork --nopidfile >"$WORK/bus.log" 2>&1
printf 'output HEADLESS-1 mode 1280x800\ndefault_border none\n' >"$WORK/sway.cfg"
isolated_bg env WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 sway -c "$WORK/sway.cfg" >"$WORK/sway.log" 2>&1
need Sway 100 test -S "$ISO_RUNTIME/wayland-1"
cp "$BIN" "$WORK/bin/driver"
printf '[Desktop Entry]\nType=Application\nName=Spike driver\nExec=%s\nNoDisplay=true\nX-KDE-Wayland-Interfaces=org_kde_kwin_fake_input\n' \
  "$WORK/bin/driver" >"$WORK/data/applications/spike-driver.desktop"
isolated_bg env "${SESSION[@]}" WAYLAND_DISPLAY=wayland-1 \
  kwin_wayland --socket kwin --width 1280 --height 800 >"$KLOG" 2>&1
need KWin 100 test -S "$ISO_RUNTIME/kwin"
need "KWin's scripting" 100 scripting isScriptLoaded s none
run_bg /usr/lib/x86_64-linux-gnu/libexec/kactivitymanagerd >"$WORK/activities.log" 2>&1
need "the activity manager" 100 run busctl --user status org.kde.ActivityManager

start_shell() {
  run_bg plasmashell --no-respawn >>"$WORK/shell.log" 2>&1
  SHELL_PID=$ISO_LAST
  need plasmashell 200 run busctl --user status org.kde.plasmashell
  need "the panel" 200 eval '[[ -n $(real_mode) && $(state) == *bottom=* ]]'
  sleep 3 # the shell still writes its own settings
}
start_dock() {
  run_bg "$BIN" --layer top --seconds 600 "$@" >"$WORK/dock.log" 2>&1
  DOCK=$ISO_LAST
  need "the dock" 50 grep -q event=ready "$WORK/dock.log"
}
start_guard() {
  N=$((N + 1))
  GUARD=muelle-panel-$N
  python3 -I - "$HERE/f-panel" "$DOCK" "$GUARD" >"$WORK/guard.js" <<'PY'
import json, pathlib, sys
src, pid, name = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3]
guard = (src / "guard.js").read_text().split("\nvar PID", 1)
code = "var PID" + guard[1]
for key, value in (("TAKE", "take.js"), ("GIVE", "give.js")):
    code = code.replace(f'"@{key}@"', json.dumps((src / value).read_text()))
print(code.replace("@PID@", pid).replace("@NAME@", name))
PY
  load "$WORK/guard.js" "$GUARD"
}
takeover() { start_dock "$@"; start_guard; }
gone() { [[ $(state) == *bottom=out* && $(real_mode) == autohide ]]; }
# Kills quietly: `wait` keeps bash from reporting the killed job.
slay() {
  kill "-$2" "$1"
  wait "$1" 2>/dev/null || true
}
back() { [[ $(state) != *bottom=out* && $(scripting isScriptLoaded s "$GUARD") == "b false" ]]; }
stop_dock() { # signal
  slay "$DOCK" "$1"
  need "the panel to come back" 50 back
}
set_user_mode() { # 0-3 or unset, through Plasma, as the user's own choice
  local modes=(none autohide dodgewindows windowsgobelow)
  if [[ $1 == unset ]]; then
    plasma 'panels().forEach(function (p) { if (p.location !== "bottom") return; p.hiding = "none"; ConfigFile(ConfigFile("plasmashellrc", "PlasmaViews"), "Panel " + p.id).deleteEntry("panelVisibility"); });'
  else
    # Plasma writes only a change, so pass through another mode.
    local other=autohide
    [[ $1 == 1 ]] && other=dodgewindows
    plasma "panels().forEach(function (p) { if (p.location === 'bottom') { p.hiding = '$other'; p.hiding = '${modes[$1]}'; } });"
  fi
  need "Plasma to write mode $1" 200 eval "[[ \$(user_mode) == $1 ]]"
}

start_shell
echo "-- $(run plasmashell --version 2>/dev/null), $(run kwin_wayland --version 2>/dev/null)"
check "before" "reserved=46 bottom=shown" "$(state)"
shot before

echo "-- taking and giving back, for every mode the user may have"
cp "$WORK/config/kwinrc" "$WORK/kwinrc.before" 2>/dev/null || : >"$WORK/kwinrc.before"
for mode in unset 0 1 2 3; do
  set_user_mode "$mode"
  before=$(state)
  real=$(real_mode)
  cp "$RC" "$WORK/rc.before"
  takeover
  need "the takeover" 50 gone
  check "mode $mode: taken" "reserved=0 bottom=out dock-gap=0" "$(state)"
  sleep 12 # longer than Plasma waits before it writes
  cmp -s "$RC" "$WORK/rc.before" && same=yes || same=no
  check "mode $mode: settings file unchanged while taken" yes "$same"
  shot "taken-$mode"
  stop_dock KILL
  sleep 1
  check "mode $mode: after kill -9" "$before $real" "$(state) $(real_mode)"
  sleep 12
  cmp -s "$RC" "$WORK/rc.before" && same=yes || same=no
  check "mode $mode: settings file unchanged afterwards" yes "$same"
done

set_user_mode 0
NORMAL="reserved=46 bottom=shown none"
echo "-- other ways out"
for signal in TERM INT HUP; do
  takeover
  need "the takeover" 50 gone
  stop_dock "$signal"
  sleep 0.5
  check "SIG$signal" "$NORMAL" "$(state) $(real_mode)"
done

takeover
need "the takeover" 50 gone
slay "$SHELL_PID" KILL
sleep 1
start_shell
need "the takeover of the new shell" 50 gone
check "plasmashell killed and restarted: taken again" "reserved=0 bottom=out dock-gap=0" "$(state)"
slay "$SHELL_PID" KILL
sleep 0.5
slay "$DOCK" KILL
sleep 1
start_shell
check "shell killed, then the dock, then a new shell" "$NORMAL" "$(state) $(real_mode)"

takeover
need "the takeover" 50 gone
slay "$DOCK" KILL
takeover # at once, as systemd would
sleep 2
check "dock killed and restarted at once: taken" "reserved=0 bottom=out dock-gap=0" "$(state)"
stop_dock KILL
sleep 0.5
check "then killed for good" "$NORMAL" "$(state) $(real_mode)"

echo "-- while taken"
takeover --zone 88
need "the takeover" 50 gone
check "a dock that reserves 88 px sits on the edge" "reserved=88 bottom=out dock-gap=0" "$(state)"
for size in 1400x900 1280x800; do
  isolated swaymsg -s "$(find "$ISO_RUNTIME" -name 'sway-ipc*')" output HEADLESS-1 mode "$size" >/dev/null
  sleep 3
  check "resolution changed to $size: taken" "reserved=88 bottom=out dock-gap=0 autohide" "$(state) $(real_mode)"
done
stop_dock KILL

push() {
  printf '%s\n' 'abs 640 400 1280 800' 'wait 300' 'rel 0 600' 'wait 500' 'sweep 2 3 100 10' 'wait 300' |
    run "$WORK/bin/driver" --drive >/dev/null
}
leave() { printf '%s\n' 'abs 640 200 1280 800' 'wait 2500' | run "$WORK/bin/driver" --drive >/dev/null; }
takeover
need "the takeover" 50 gone
push
check "pointer pushed on the edge: panel stays out" "bottom=out" "$(state | grep -o 'bottom=[a-z]*')"
shot push-guard
leave
stop_dock KILL
start_dock
plasma "$(cat "$HERE/f-panel/take.js")"
sleep 1
leave
check "auto-hide without the guard: hidden" "bottom=hidden" "$(state | grep -o 'bottom=[a-z]*')"
push
check "auto-hide without the guard: the push opens it" "bottom=shown" "$(state | grep -o 'bottom=[a-z]*')"
shot push-autohide
leave
check "and it stays open after the pointer left" "bottom=shown" "$(state | grep -o 'bottom=[a-z]*')"
slay "$DOCK" KILL
sleep 0.5
check "the dock killed without the guard: not given back" autohide "$(real_mode)"
plasma "$(cat "$HERE/f-panel/give.js")"
sleep 0.5
check "give.js alone repairs it" "$NORMAL" "$(state) $(real_mode)"

takeover
need "the takeover" 50 gone
set_user_mode 2
stop_dock KILL
sleep 0.5
check "a mode the user chose meanwhile wins" "2 dodgewindows" "$(user_mode) $(real_mode)"
set_user_mode 0

plasma 'var p = new Panel; p.location = "top"; p.height = 30;'
sleep 2
takeover
need "the takeover" 50 gone
check "a second panel at the top is left alone" "reserved=30 bottom=out dock-gap=0 top=shown" "$(state)"
stop_dock KILL
plasma 'panels().forEach(function (p) { if (p.location === "top") p.remove(); });'
sleep 1

echo "-- time from kill -9 until the panel is shown at its place for good ($RUNS runs)"
# Every rearrangement puts the panel back at the edge for a moment, until the
# guard moves it out again, so only the last "shown" counts.
cat >"$WORK/watch.js" <<'JS'
workspace.windowList().forEach(function (w) {
  if (!w.dock) return;
  function report() {
    var g = w.frameGeometry, o = w.output.geometry;
    print("PLACE " + Date.now() + " " + (g.y + g.height === o.y + o.height && !w.hidden ? "shown" : "away") + " END");
  }
  w.frameGeometryChanged.connect(report);
  w.hiddenChanged.connect(report);
});
JS
load "$WORK/watch.js" watch
times=()
for _ in $(seq "$RUNS"); do
  takeover
  need "the takeover" 50 gone
  sleep 1
  at=$((${EPOCHREALTIME/./} / 1000)) # not `date +%3N`: uutils drops its leading zero
  slay "$DOCK" KILL
  need "the panel to come back" 50 back
  sleep 1
  times+=("$(grep -o 'PLACE .* END' "$KLOG" | awk -v at="$at" '$2 >= at {if ($3 == "shown" && !t) t = $2; if ($3 == "away") t = 0} END {print t ? t - at : "never"}')")
  [[ "$(state) $(real_mode)" == "$NORMAL" ]] || check "after the kill" "$NORMAL" "$(state) $(real_mode)"
done
printf '%s\n' "${times[@]}" | sort -n | paste -sd' ' | sed 's/^/ms: /'
echo "longest time the panel was at the edge between two moves while taken:"
grep -o 'PLACE .* END' "$KLOG" | awk '$3 == "shown" && !t {t = $2} $3 == "away" {if (t && $2 - t < 200 && $2 - t > m) m = $2 - t; t = 0} END {print "ms: " m + 0}'

cmp -s "$WORK/kwinrc.before" "$WORK/config/kwinrc" 2>/dev/null && same=yes || same=no
[[ -e $WORK/config/kwinrc || -s $WORK/kwinrc.before ]] || same=yes
check "KWin's settings file unchanged" yes "$same"
echo "-- control: \`hiding\` set the plain way"
cp "$RC" "$WORK/rc.before"
start=$SECONDS
plasma 'panels()[0].hiding = "autohide";'
need "Plasma to write it" 200 eval '[[ $(user_mode) == 1 ]]'
check "reaches the settings file" 1 "$(user_mode)"
echo "      after about $((SECONDS - start)) s"
exit "$FAILED"
