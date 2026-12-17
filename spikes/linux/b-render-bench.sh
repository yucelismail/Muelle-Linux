#!/usr/bin/env bash
# Phase 0 spike (b): runs `b-render` under a headless Sway for every
# combination of mode (1080p/1x, 4K/2x), refresh rate (60, 144 Hz) and design
# (a, b), and prints one JSON line per run. The headless backend paces frames
# at the configured refresh rate and composites on the GPU (GLES2 on a DRM
# render node), so no display or input device is needed.
#
# Usage (from the repository root, after
# `cargo build --release -p spikes-linux --bin b-render`):
#   spikes/linux/b-render-bench.sh            # all 8 runs, 10 s each
#   RUN_SECONDS=5 MODES="1920x1080:1" RATES=60 DESIGNS=a spikes/linux/b-render-bench.sh
#
# Environment: BIN, RUN_SECONDS, MODES ("WxH:scale ..."), RATES, DESIGNS,
# RENDER_NODE (default /dev/dri/renderD128), EXTRA (more b-render flags).
set -euo pipefail

BIN=${BIN:-target/release/b-render}
RUN_SECONDS=${RUN_SECONDS:-10}
MODES=${MODES:-"1920x1080:1 3840x2160:2"}
RATES=${RATES:-"60 144"}
DESIGNS=${DESIGNS:-"a b"}
RENDER_NODE=${RENDER_NODE:-/dev/dri/renderD128}
EXTRA=${EXTRA:-}
RUNTIME=${XDG_RUNTIME_DIR:?XDG_RUNTIME_DIR is not set}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

# Wayland sockets in the runtime directory, one name per line.
sockets() {
  for path in "$RUNTIME"/wayland-*; do
    [ -S "$path" ] && basename "$path"
  done
  return 0
}

for mode in $MODES; do
  res=${mode%:*}
  scale=${mode#*:}
  for hz in $RATES; do
    for design in $DESIGNS; do
      printf 'output HEADLESS-1 mode --custom %s@%sHz scale %s\nxwayland disable\n' \
        "$res" "$hz" "$scale" >"$WORK/config"
      before=$(sockets)
      env -u WAYLAND_DISPLAY -u DISPLAY -u SWAYSOCK \
        WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=gles2 \
        WLR_RENDER_DRM_DEVICE="$RENDER_NODE" \
        sway -c "$WORK/config" >"$WORK/sway.log" 2>&1 &
      sway_pid=$!
      socket=""
      for _ in $(seq 50); do
        sleep 0.1
        socket=$(comm -13 <(echo "$before") <(sockets) | head -1)
        [ -n "$socket" ] && break
      done
      if [ -z "$socket" ]; then
        echo "sway did not start; log:" >&2
        tail -20 "$WORK/sway.log" >&2
        kill "$sway_pid" 2>/dev/null || true
        exit 1
      fi
      sleep 0.5
      # shellcheck disable=SC2086
      WAYLAND_DISPLAY=$socket "$BIN" --design "$design" --seconds "$RUN_SECONDS" \
        --peer-pid "$sway_pid" $EXTRA | grep '^{' || echo "{\"design\":\"$design\",\"error\":true}"
      kill "$sway_pid" 2>/dev/null || true
      wait "$sway_pid" 2>/dev/null || true
    done
  done
done
