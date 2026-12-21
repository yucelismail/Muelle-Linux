#!/usr/bin/env bash
# Builds the Linux dock from the tree and runs it apart from the user's
# session: a private runtime directory, no session bus and no display
# (spikes/linux/isolate.sh), and its own settings, caches, log and data under
# <target>/linux-dev, which stay between runs. Installed applications are
# still found. The dock and whatever it started are stopped on exit.
#
# The dock opens no window yet; the nested compositor to show it in comes
# with the dock surface (plan-linux.md, Phase 2).
#
# Usage: scripts/linux/dev.sh [arguments for muelle-linux]
#
# Environment: PROFILE (Cargo profile, dev), DEV_HOME (the folder that
# replaces <target>/linux-dev).
set -euo pipefail

CALLER=$PWD
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
# shellcheck source=spikes/linux/isolate.sh
source spikes/linux/isolate.sh

# Cargo names the program it built, whatever the target folder and profile.
BIN=$(cargo build -p muelle-linux --bin muelle-linux --profile "${PROFILE:-dev}" \
  --message-format=json-render-diagnostics |
  sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -n 1)
[[ -x $BIN ]] || {
  echo "cargo did not report the muelle-linux program" >&2
  exit 1
}

if [[ -n ${DEV_HOME:-} ]]; then
  DEV_HOME=$(cd "$CALLER" && realpath -m -- "$DEV_HOME")
else
  DEV_HOME=$(dirname "$(dirname "$BIN")")/linux-dev
fi
# 0700, as the base directory specification asks; the chmod is for folders
# left by an earlier run.
(umask 077 && mkdir -p "$DEV_HOME"/{config,cache,state,data})
chmod 700 "$DEV_HOME"/{config,cache,state,data}

WORK=$(mktemp -d)
cleanup_work() { rm -rf "$WORK"; }
ISO_CLEANUP=cleanup_work
isolate_init "$WORK/rt"

echo "log: $DEV_HOME/state/muelle/muelle.log" >&2
# In the background: bash runs its traps only once a foreground program has
# ended, so a TERM to this script would leave the dock running. Through bash:
# env would take a program path with a "=" in it for one more variable.
# Without BASH_ENV, which that bash would run first.
# shellcheck disable=SC2016 # expanded by the inner bash
isolated_bg env -u BASH_ENV \
  XDG_CONFIG_HOME="$DEV_HOME/config" XDG_CACHE_HOME="$DEV_HOME/cache" \
  XDG_STATE_HOME="$DEV_HOME/state" XDG_DATA_HOME="$DEV_HOME/data" \
  XDG_DATA_DIRS="${XDG_DATA_HOME:-$HOME/.local/share}:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}" \
  bash -c 'exec "$0" "$@"' "$BIN" "$@"
wait "$ISO_LAST"
