#!/usr/bin/env bash
# Installs and removes apps while the built Linux dock runs, and looks at what
# it saves, in a compositor of its own without a screen.
#
# Usage, after
#   cargo build -p muelle-linux
#   cargo build -p muelle-wayland --example client --example pointer
#   scripts/linux/test-apps.sh         # in Sway, on the screen
#   scripts/linux/test-apps.sh kwin    # in KWin, if it is installed
#
# Environment: IDLE (seconds in which nothing may happen, 3) and that of
# harness.sh.
set -euo pipefail

# shellcheck source=scripts/linux/live.sh
source "$(dirname "${BASH_SOURCE[0]}")/live.sh"

CONFIG=$WORK/home/muelle/config.json
APPS=$DATA/applications

# A list in the settings file, or `none` without the file.
listed() { # pinned or recent
  python3 - "$CONFIG" "$1" <<'PY'
import json, sys
try:
    ids = json.load(open(sys.argv[1])).get(sys.argv[2], [])
except FileNotFoundError:
    sys.exit(print("none"))
print(*(i.removesuffix(".desktop") for i in ids))
PY
}
scans() { grep -c 'installed apps: ' "$LOG" 2>/dev/null || true; }
# A first icon is as wide as the empty dock, so that KWin does not show it.
seen() { quiet_for 0.8; }
sum() { sha256sum "$CONFIG"; }

begin "the first start pins what the lists prefer, and saves it"
rm -f "$CONFIG"
printf '%s\n' '[Default Applications]' 'x-scheme-handler/http=missing.desktop;red.desktop' \
  'inode/directory=yellow.desktop' >"$WORK/home/mimeapps.list"
echo 'green.desktop:new-window' >"$WORK/home/xdg-terminals.list"
run_dock
shows "red yellow green"
expect "red yellow green" listed pinned
stop_dock

begin "nothing pinned stays so"
start_dock '{"pinned": [], "iconSize": 48}'
expect 1 scans
tell "open blue"
seen
shows "blue."
tell "close blue"
shows "blue"
expect "blue" listed recent
expect "" listed pinned
stop_dock
run_dock
shows "blue"
expect "" listed pinned
stop_dock

begin "an app is removed and installed again, and the settings keep it"
start_dock "$(pins red yellow)"
shows "red yellow"
before=$(sum)
mv "$APPS/yellow.desktop" "$WORK/yellow.desktop"
shows "red"
# As a package does it, with other files before and after.
cp "$WORK/yellow.desktop" "$APPS/yellow.desktop.new"
mv "$APPS/yellow.desktop.new" "$APPS/yellow.desktop"
shows "red yellow"
[[ $(sum) == "$before" ]] || fail "the settings are not the same"

begin "many changes at once are read once"
quiet_for 0.8
before=$(scans)
for ((number = 0; number < 60; number++)); do app "new$number" '#0ff'; done
expect $((before + 1)) scans
quiet_for 0.8
[[ $(scans) == $((before + 1)) ]] || fail "read $(($(scans) - before)) times"
expect_idle

begin "a window of no app gets its icon once the app is there"
tell "open late"
shows "red yellow | program."
app late '#00f'
if [[ $KIND == sway ]]; then shows "red yellow | blue."; fi
expect $((before + 2)) scans
quiet_for 0.8
tell "close late"
expect "late" listed recent
rm "$APPS/late.desktop"
shows "red yellow"

begin "an app in a new folder"
mkdir -p "$APPS/vendor/deep"
sed 's/^Icon=.*/Icon=green/' "$WORK/yellow.desktop" >"$WORK/deep.desktop"
sleep 0.6
cp "$WORK/deep.desktop" "$APPS/vendor/deep/app.desktop"
tell "open vendor-deep-app"
if [[ $KIND == sway ]]; then shows "red yellow | green."; fi
seen
tell "close vendor-deep-app"
expect "vendor-deep-app late" listed recent
stop_dock

begin "the whole folder goes and comes back"
start_dock "$(pins red)"
shows "red"
mv "$APPS" "$WORK/away"
shows "gray"
mkdir "$APPS"
cp "$WORK/away"/*.desktop "$APPS"
shows "red"
expect "red" listed pinned
quiet_for 0.8
expect_idle
stop_dock

begin "a broken file is not touched"
echo '{"pinned": ["red.desktop"' >"$CONFIG"
before=$(sum)
run_dock
expect 1 scans
tell "open blue"
seen
shows "blue."
tell "close blue"
shows "blue"
sleep 0.3
stop_dock
[[ $(sum) == "$before" && ! -e $CONFIG.corrupt ]] || fail "the file has changed"

begin "what closes just before the end is saved"
start_dock "$(pins red)"
expect 1 scans
tell "open blue"
shows "red | blue."
tell "close blue"
shows "red | blue"
stop_dock
expect "blue" listed recent

if [[ $KIND == kwin ]]; then
  begin "the process of a window tells whose it is"
  # Found by the program: the app ID says nothing.
  app tool '#f00'
  sed -i "s|^Exec=.*|Exec=$CLIENT|" "$APPS/tool.desktop"
  start_dock "$(pins red)"
  expect 1 scans
  tell "open nonsense"
  shows "red | program."
  quiet_for 0.8
  tell "close nonsense"
  shows "red | red"
  expect "tool" listed recent
  ! grep -q "$CLIENT" "$LOG" || fail "the process is in the log"
  stop_dock
fi
kill "$WINDOWS"

echo "$CASES cases passed ($KIND)"
