#!/usr/bin/env bash
# Phase 0 spike (c): checks when KWin grants `org_kde_plasma_window_management`
# to `c-windows`, then lists, activates and minimizes two `foot` windows.
# KWin runs on its virtual backend with its own data, cache and config
# directories, so no desktop file is installed for the user and the real
# session is not touched.
#
# Usage (from the repository root, after
# `cargo build -p spikes-linux --bin c-windows`):
#   spikes/linux/c-windows-test.sh
#
# Environment: BIN (default target/debug/c-windows), KWIN (kwin_wayland),
# TERMINAL (foot). Each case prints its name and the program's grant line.
set -euo pipefail

BIN=$(realpath "${BIN:-target/debug/c-windows}")
KWIN=${KWIN:-kwin_wayland}
TERMINAL=${TERMINAL:-foot}
WORK=$(mktemp -d)
SOCKET=muelle-spike-c-$$
PIDS=()
cleanup() {
  for pid in "${PIDS[@]}"; do kill "$pid" 2>/dev/null || true; done
  rm -rf "$WORK"
}
trap cleanup EXIT

APPS=$WORK/data/applications
DESKTOP=$APPS/muelle-c-windows.desktop
mkdir -p "$APPS" "$WORK/cache" "$WORK/config" "$WORK/bin"
cp "$BIN" "$WORK/bin/c-windows"

# KWin's data directory is $WORK/data, and $WORK/bin is on its PATH so the
# bare-name case can find the program.
env -u KWIN_WAYLAND_NO_PERMISSION_CHECKS PATH="$WORK/bin:$PATH" \
  XDG_DATA_HOME="$WORK/data" XDG_CACHE_HOME="$WORK/cache" XDG_CONFIG_HOME="$WORK/config" \
  "$KWIN" --virtual --socket "$SOCKET" --width 1920 --height 1080 >"$WORK/kwin.log" 2>&1 &
PIDS+=($!)
for _ in $(seq 50); do [[ -S $XDG_RUNTIME_DIR/$SOCKET ]] && break; sleep 0.1; done
if [[ ! -S $XDG_RUNTIME_DIR/$SOCKET ]]; then
  echo "KWin did not start:" >&2
  cat "$WORK/kwin.log" >&2
  exit 1
fi
export WAYLAND_DISPLAY=$SOCKET

for id in one two; do
  "$TERMINAL" --app-id "spike-$id" -T "$id" >/dev/null 2>&1 &
  PIDS+=($!)
done
sleep 2

# Write a new file and rename it over the old one, as a package manager
# does. KWin's application cache notices a changed directory; a file
# rewritten in place kept the old entry in our runs.
write_desktop() {
  printf '[Desktop Entry]\nType=Application\nName=Muelle window list spike\nExec=%s\nNoDisplay=true\nX-KDE-Wayland-Interfaces=org_kde_plasma_window_management\n' "$1" >"$DESKTOP.new"
  mv "$DESKTOP.new" "$DESKTOP"
  sleep 2 # KWin rereads the application cache within about a second
}

check() { # name, program, args...
  local name=$1 program=$2
  shift 2
  "$program" "$@" >"$WORK/out" || true
  printf '%-44s %s\n' "$name" "$(grep granted= "$WORK/out")"
}

check "no desktop file" "$WORK/bin/c-windows"
write_desktop "$WORK/bin/c-windows"
check "Exec = absolute path" "$WORK/bin/c-windows"
ln -s "$WORK/bin/c-windows" "$WORK/link"
check "started through a symlink" "$WORK/link"
write_desktop "$WORK/link"
check "Exec = symlink to the program" "$WORK/bin/c-windows"
write_desktop "$WORK/bin/c-windows --seconds 0"
check "Exec = absolute path with arguments" "$WORK/bin/c-windows"
write_desktop "env A=1 $WORK/bin/c-windows"
check "Exec = env prefix" "$WORK/bin/c-windows"
write_desktop "c-windows"
check "Exec = bare name on KWin's PATH" "$WORK/bin/c-windows"

# An AppImage runs its program from a new /tmp/.mount_* directory each time,
# while its desktop file names the .AppImage file (simulated, no AppImage).
mkdir -p "$WORK/.mount_Muelle1/usr/bin"
cp "$BIN" "$WORK/.mount_Muelle1/usr/bin/c-windows"
printf '#!/bin/sh\nexec %s "$@"\n' "$WORK/.mount_Muelle1/usr/bin/c-windows" >"$WORK/Muelle.AppImage"
chmod +x "$WORK/Muelle.AppImage"
write_desktop "$WORK/Muelle.AppImage"
check "AppImage: Exec = .AppImage file" "$WORK/Muelle.AppImage"

echo "-- actions (Exec = absolute path)"
write_desktop "$WORK/bin/c-windows"
"$WORK/bin/c-windows" --activate spike-one --minimize spike-two --unminimize spike-two --seconds 1
