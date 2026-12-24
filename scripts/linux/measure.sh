#!/usr/bin/env bash
# Measures the Linux dock at rest and prints the table of plan-linux.md §10.1
# that applies so far: start-up, memory, CPU, wake-ups, threads, files and
# the size of the program. The dock runs in a headless Sway that draws in
# software, apart from the user's session (spikes/linux/isolate.sh), with
# default settings unless CONFIG says otherwise.
#
# Usage:
#   cargo build --release -p muelle-linux
#   cargo build -p muelle-desktop --example fake-portal   # only for --bus
#   scripts/linux/measure.sh          # about a minute: 5 starts, 1 rest
#   scripts/linux/measure.sh --full   # about 4 minutes: 5 rests, for the end
#                                     # of a phase
#   scripts/linux/measure.sh --bus ...   # with a session bus of its own and a
#                                     # settings portal on it (bus.sh says how
#                                     # to build that); without it there is no
#                                     # bus
#   scripts/linux/measure.sh --hover   # instead: the frames of magnification,
#                                     # with 12 icons, about a minute. Needs
#   cargo build --release -p muelle-linux --features frame-times
#   cargo build -p muelle-wayland --example pointer
#
# Leave the computer alone meanwhile. The values are medians. Everything but
# the start-up is taken only from the starts that also rested.
#
# How to read it:
# - Private memory is Private_Clean + Private_Dirty. The buffers shared with
#   the compositor (shm) are a row of their own: the kernel counts them as
#   private to the dock while the compositor has not touched them, and as
#   shared afterwards, so they move between the rows.
# - Private memory without the program's own file is what the dock really
#   takes. The kernel maps more or less of the file ahead and can drop it at
#   any time, so the total moves by half a MiB from one start to the next.
# - Wake-ups and CPU time come from schedstat, summed over all threads;
#   /proc/<pid>/stat counts in steps of 10 ms.
# - Start-up runs from just before the program is started to the frame
#   callback of its first frame, which the dock writes to its log.
#
# Environment: BIN (the program), CONFIG (a config.json to use), RUNS (5),
# WARM (seconds before the rest is measured, 10), REST (seconds of rest, 30),
# CHANGES (how often the desktop switches between light and dark before the
# rest, 0; needs --bus), PORTAL (see bus.sh), SWEEP (seconds of --hover for
# each output and pixel format, 10), PINS (icons for --hover without CONFIG,
# which are trial pictures then, 12), POINTER
# (see pointer.sh), WINDOWS (open windows, 0), APPS (their app IDs, by default
# 18 that belong to no installed app and share one icon), STORM (how often one
# of them changes its title in a second during the rest, 0; both need
#   cargo build -p muelle-wayland --example client
# and not --hover), MODE and SCALE (the output, but for --hover; 1280x720 and 1,
# or for example 3840x2160@144Hz and 2).
set -euo pipefail

# Relative paths are the caller's, not the repository's.
for name in BIN CONFIG PORTAL POINTER CARGO_TARGET_DIR; do
  [[ -z ${!name:-} ]] || printf -v "$name" %s "$(realpath -m -- "${!name}")"
done
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
# shellcheck source=spikes/linux/isolate.sh
source spikes/linux/isolate.sh
# shellcheck source=scripts/linux/sway.sh
source scripts/linux/sway.sh
# shellcheck source=scripts/linux/bus.sh
source scripts/linux/bus.sh
# shellcheck source=scripts/linux/pointer.sh
source scripts/linux/pointer.sh

FULL=0 WITH_BUS=0 HOVER=0
for option in "$@"; do
  case $option in
    --full) FULL=1 ;;
    --bus) WITH_BUS=1 ;;
    --hover) HOVER=1 ;;
    *)
      echo "usage: scripts/linux/measure.sh [--full] [--bus] | --hover" >&2
      exit 2
      ;;
  esac
done
BIN=$(realpath -m -- "${BIN:-${CARGO_TARGET_DIR:-target}/release/muelle-linux}")
SWEEP=${SWEEP:-10} PINS=${PINS:-12} MODE=${MODE:-1280x720} SCALE=${SCALE:-1}
WINDOWS=${WINDOWS:-0} STORM=${STORM:-0}
read -ra APPS <<<"${APPS:-$(printf 'app%s ' {0..17})}"
RUNS=${RUNS:-5} WARM=${WARM:-10} REST=${REST:-30} CHANGES=${CHANGES:-0}
[[ $RUNS =~ ^[1-9][0-9]*$ && $REST =~ ^[1-9][0-9]*$ && $WARM =~ ^[0-9]+$ ]] || {
  echo "RUNS and REST must be whole numbers above 0, WARM a whole number" >&2
  exit 2
}
[[ $CHANGES =~ ^[0-9]+$ && ($CHANGES == 0 || $WITH_BUS == 1) ]] || {
  echo "CHANGES must be a whole number, and needs --bus" >&2
  exit 2
}
[[ $WINDOWS =~ ^[0-9]+$ && $STORM =~ ^[0-9]+$ && ($STORM == 0 || $WINDOWS != 0) ]] || {
  echo "WINDOWS and STORM must be whole numbers, and STORM needs WINDOWS" >&2
  exit 2
}
CLIENT=$(realpath -m -- "${CARGO_TARGET_DIR:-target}/debug/examples/client")
[[ $WINDOWS == 0 || -x $CLIENT ]] || {
  echo "no program at $CLIENT; run: cargo build -p muelle-wayland --example client" >&2
  exit 1
}
[[ -x $BIN ]] || {
  echo "no program at $BIN; run: cargo build --release -p muelle-linux" >&2
  exit 1
}

WORK=$(mktemp -d)
# `env` would take a path with a "=" in it for one more variable.
ln -s "$BIN" "$WORK/muelle-linux"
BIN=$WORK/muelle-linux
cleanup_work() { rm -rf "$WORK"; }
ISO_CLEANUP=cleanup_work
isolate_init "$WORK/rt"
mkdir -p "$WORK/home/muelle" "$WORK/home/applications"
# Apps without an icon, for --hover: each frame also has a label.
for ((id = 0; id < PINS; id++)); do
  printf '%s\n' '[Desktop Entry]' Type=Application "Name=Application $id" Exec=true >"$WORK/home/applications/$id.desktop"
done
# Without a file the first start would pin apps of this computer.
if [[ -n ${CONFIG:-} ]]; then cp "$CONFIG" "$WORK/home/muelle/config.json"; else echo '{}' >"$WORK/home/muelle/config.json"; fi
OWN_HOME=(HOME="$WORK/home" XDG_CONFIG_HOME="$WORK/home" XDG_CACHE_HOME="$WORK/home"
  XDG_DATA_HOME="$WORK/home" XDG_STATE_HOME="$WORK/home")
LOG=$WORK/home/muelle/muelle.log

# A build just before leaves writes behind that would compete with the dock.
sync
start_sway "$WORK" "${OWN_HOME[@]}" "${HEADLESS[@]}"

if [[ $HOVER != 1 ]]; then
  ipc -- output '*' mode --custom "$MODE" scale "$SCALE" >/dev/null
fi

if [[ $WINDOWS != 0 ]]; then
  mkfifo "$WORK/client.in"
  # As the portal in bus.sh.
  # shellcheck disable=SC2016 # expanded by that shell
  isolated_bg env WAYLAND_DISPLAY="$DISPLAY_SOCKET" \
    sh -c 'exec "$1" <>"$2.in" >"$2.out"' sh "$CLIENT" "$WORK/client"
  # That file comes after the pipe is open; what is written before is lost.
  eventually test -e "$WORK/client.out"
  for ((id = 0; id < WINDOWS; id++)); do echo "open ${APPS[id % ${#APPS[@]}]}"; done 1<>"$WORK/client.in"
  all_open() { [[ $(grep -c '^done$' "$WORK/client.out") == "$WINDOWS" ]]; }
  eventually all_open || {
    echo "the windows did not open" >&2
    exit 1
  }
  # Asked for; the compositor has yet to show them. Each run checks it.
  sleep 0.5
fi

DOCK_ENV=()
if [[ $WITH_BUS == 1 ]]; then
  start_bus "$WORK"
  start_portal "$WORK"
  DOCK_ENV=(DBUS_SESSION_BUS_ADDRESS="$BUS")
fi

shown() { grep -q "dock shown" "$LOG" 2>/dev/null; }

# Runs and nanoseconds of all threads so far. One may end meanwhile, right after
# a start, but not all of them.
schedule() { { cat "/proc/$DOCK"/task/*/schedstat 2>/dev/null || true; } | awk '{runs += $3; ns += $1} END {if (!NR) exit 1; print runs, ns}'; }

shown_labels() { grep -q "labels ready" "$LOG" 2>/dev/null; }

shown_icons() { grep -q "icons shown" "$LOG" 2>/dev/null; }

held() {
  LC_ALL=C awk -v file="$(readlink "/proc/$DOCK/exe")" '
    /^[0-9a-f]+-/ {shm = /\/memfd:|\/dev\/shm\//; own = $6 == file}
    /^Private_(Clean|Dirty):/ && !shm {private += $2; if (!own) data += $2} /^Rss:/ && shm {rss += $2}
    END {printf "private %.2f MiB (%.2f without the program file), shm %.2f MiB", private / 1024, data / 1024, rss / 1024}' "/proc/$DOCK/smaps"
}

# Moves a pointer over the dock and prints how long its frames took, by its
# own account: from the event that lets a frame come to its commit.
hover() { # mode, scale, pixel format
  local width height before after output rest memory format=()
  read -r width height <<<"$(python3 -c '
import sys
width, height = sys.argv[1].split("@")[0].split("x")
print(*(round(int(side) / float(sys.argv[2])) for side in (width, height)))' "$1" "$2")"
  output=$(ipc -t get_outputs | python3 -c 'import json, sys; print(json.load(sys.stdin)[0]["name"])')
  ipc -- output "$output" mode --custom "$1" scale "$2" >/dev/null
  pointer size "$width" "$height"
  pointer move 1 1
  if [[ -z ${CONFIG:-} ]]; then
    python3 -c 'import json, sys; print(json.dumps({"pinned": [f"{i}.desktop" for i in range(int(sys.argv[1]))]}))' "$PINS" \
      >"$WORK/home/muelle/config.json"
  fi
  rm -f "$LOG"
  if [[ $3 == ARGB8888 ]]; then format=(MUELLE_ARGB8888=1); fi
  isolated_bg env "${OWN_HOME[@]}" "${format[@]}" WAYLAND_DISPLAY="$DISPLAY_SOCKET" "$BIN" \
    2>>"$WORK/errors"
  DOCK=$ISO_LAST
  eventually shown || {
    echo "the dock did not appear" >&2
    exit 1
  }
  if [[ -n ${CONFIG:-} ]]; then
    eventually shown_icons || {
      echo "the icons did not appear" >&2
      exit 1
    }
  fi
  eventually shown_labels || {
    echo "the labels did not appear" >&2
    exit 1
  }
  sleep 2
  rest=$(held)
  before=$(schedule)
  # Along the whole bar of 12 icons, up and down too.
  pointer_starts sweep $((width / 2 - 360)) $((height - 20)) $((width / 2 + 360)) $((height - 60)) "$SWEEP"
  pointer_ends $((SWEEP + 5))
  after=$(schedule)
  memory=$(held)
  kill "$DOCK"
  wait "$DOCK"
  grep -q "buffer .* $3" "$LOG" || echo "not drawn as $3"
  echo "$1 at $2, $3: $(grep -o 'frame times: .*' "$LOG" || echo 'nothing measured: build with --features frame-times')"
  grep -o 'motion to commit: .*' "$LOG" | sed 's/^/  /' || true
  # shellcheck disable=SC2086 # two numbers each
  python3 - "$SWEEP" $before $after <<'PY'
import sys
seconds, *numbers = map(int, sys.argv[1:])
print(f"  CPU {(numbers[3] - numbers[1]) / 1e7 / seconds:.1f} % of one core", end="; ")
PY
  echo "at rest $rest; after growing $memory"
}

if [[ $HOVER == 1 ]]; then
  echo "$(sway --version), headless, pixman; power profile $(powerprofilesctl get 2>/dev/null || echo unknown)," \
    "governor $(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor 2>/dev/null || echo unknown)"
  # Each output has its own size; `hover` says which.
  start_pointer "$WORK" 1920 1080
  for format in ABGR8888 ARGB8888; do
    hover 1920x1080@60Hz 1 $format
    hover 3840x2160@144Hz 2 $format
  done
  exit
fi

storms=0
for run in $(seq "$RUNS"); do
  rm -f "$LOG"
  started=$(date '+%F %T.%3N')
  isolated_bg env "${OWN_HOME[@]}" "${DOCK_ENV[@]}" \
    WAYLAND_DISPLAY="$DISPLAY_SOCKET" "$BIN" 2>>"$WORK/errors"
  DOCK=$ISO_LAST
  eventually shown || {
    echo "the dock did not appear:" >&2
    cat "$LOG" "$WORK/errors" >&2 || true
    exit 1
  }
  # Docks from before this line existed do not have it.
  if known=$(grep -m 1 -o 'windows at the start: .*' "$LOG") && [[ $known != *": $WINDOWS" ]]; then
    echo "$known, instead of $WINDOWS" >&2
    exit 1
  fi
  rest=0
  if [[ $FULL == 1 || $run == "$RUNS" ]]; then rest=$REST; fi
  if [[ $rest != 0 ]]; then
    for change in $(seq "$CHANGES"); do
      portal set org.freedesktop.appearance color-scheme u $((change % 2 + 1)) >/dev/null
    done
    sleep "$WARM"
  fi
  # A dock without icons never says so.
  if [[ -n ${CONFIG:-} ]]; then eventually shown_icons || true; fi
  grep -m 1 'icons shown' "$LOG" >"$WORK/icons-$run" || true
  if [[ -n ${CONFIG:-} ]]; then eventually shown_labels || true; fi
  grep -m 1 'labels ready' "$LOG" >"$WORK/labels-$run" || true
  before=$(schedule)
  [[ $before != "0 0" ]] || {
    echo "this kernel does not count run times (/proc/<pid>/schedstat)" >&2
    exit 1
  }
  if [[ $STORM != 0 && $rest != 0 ]]; then echo "storm ${APPS[0]} $STORM $rest" 1<>"$WORK/client.in"; fi
  sleep "$rest"
  after=$(schedule)
  echo "$started|$(grep -m 1 'dock shown' "$LOG")|$rest|$before|$after" >"$WORK/run-$run"
  cat "/proc/$DOCK/smaps" >"$WORK/smaps-$run"
  if [[ $STORM != 0 && $rest != 0 ]]; then
    # The next run starts without it.
    storms=$((storms + 1))
    storm_over() { [[ $(grep -c '^done$' "$WORK/client.out") -ge $((WINDOWS + storms)) ]]; }
    eventually storm_over || {
      echo "the titles do not end" >&2
      exit 1
    }
  fi
  readlink "/proc/$DOCK/exe" >"$WORK/exe-$run"
  # What a program with a context on the graphics card has open or mapped.
  {
    find "/proc/$DOCK/fd" -mindepth 1 -maxdepth 1 -printf '%l\n'
    cat "/proc/$DOCK/maps"
  } | grep -cE '/dev/(dri|nvidia)|libEGL|libGL|libvulkan' >"$WORK/gpu-$run" || true
  { cat "/proc/$DOCK"/task/*/comm 2>/dev/null || true; } | sort | paste -sd, >"$WORK/threads-$run"
  find "/proc/$DOCK/fd" -mindepth 1 -maxdepth 1 | wc -l >"$WORK/files-$run"
  kill "$DOCK"
  wait "$DOCK" || {
    echo "the dock ended with an error" >&2
    exit 1
  }
done

power=$(powerprofilesctl get 2>/dev/null || echo unknown)
governor=$(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor 2>/dev/null || echo unknown)
bus="no bus"
if [[ $WITH_BUS == 1 ]]; then bus="bus and portal, $CHANGES changes of the theme"; fi
echo "$(sway --version), headless, pixman; $bus; $WINDOWS windows, $STORM titles/s; power profile $power, governor $governor"
python3 - "$WORK" "$RUNS" "$(stat -Lc %s "$BIN")" <<'PY'
import datetime, re, statistics, sys

folder, count, size = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
starts, icons, labels, rests, memory, threads, files, gpu, shown = [], [], [], [], [], [], [], [], ""


def read(name):
    with open(f"{folder}/{name}") as file:
        return file.read().strip()


def moment(text):
    return datetime.datetime.strptime(text, "%Y-%m-%d %H:%M:%S.%f")


for run in range(1, count + 1):
    started, line, rest, before, after = read(f"run-{run}").split("|")
    starts.append((moment(line[:23]) - moment(started)).total_seconds() * 1000)
    shown = line[24:]
    if line := read(f"icons-{run}"):
        icons.append((moment(line[:23]) - moment(started)).total_seconds() * 1000)
        if label := read(f"labels-{run}"):
            labels.append((moment(label[:23]) - moment(line[:23])).total_seconds() * 1000)
    if not int(rest):
        continue
    runs, ns = (int(b) - int(a) for a, b in zip(before.split(), after.split()))
    rests.append((int(rest), runs, ns / 1e6))
    sums = dict.fromkeys(["private", "data", "pss", "shm", "shm_pss"], 0)
    program = read(f"exe-{run}")
    shared = own = False
    for line in read(f"smaps-{run}").splitlines():
        if re.match(r"[0-9a-f]+-[0-9a-f]+ ", line):
            # Anonymous shared memory of the program: a memfd or /dev/shm.
            shared = bool(re.search(r"/memfd:|/dev/shm/", line))
            own = line.endswith(f" {program}")
        elif match := re.match(r"(Private_Clean|Private_Dirty|Pss|Rss): +(\d+) kB", line):
            name, value = match[1], int(match[2]) / 1024
            if name == "Rss":
                sums["shm"] += value if shared else 0
            elif name == "Pss":
                sums["shm_pss" if shared else "pss"] += value
            elif not shared:
                sums["private"] += value
                sums["data"] += 0 if own else value
    memory.append(sums)
    threads.append(read(f"threads-{run}"))
    files.append(int(read(f"files-{run}")))
    gpu.append(int(read(f"gpu-{run}")))


def median(name):
    return statistics.median(sums[name] for sums in memory)


def row(name, value, limit):
    print(f"{name:<34}{value:<34}{limit}")


print(f"{shown}; {count} starts, {len(rests)} x {rests[0][0]} s of rest\n")
row("", "median", "limit (§10.1)")
row("Start-up to the first frame", f"{statistics.median(starts):.0f} ms (max {max(starts):.0f})", "< 250 ms warm")
if icons:
    row("All icons drawn", f"{statistics.median(icons):.0f} ms (max {max(icons):.0f})", "< 500 ms (12 icons)")
if labels:
    row("All labels drawn, after that", f"{statistics.median(labels):.0f} ms (max {max(labels):.0f})", "")
row("Private memory, without shm", f"{median('private'):.2f} MiB", "<= 16 MB (15.26 MiB)")
row("  without the program's own file", f"{median('data'):.2f} MiB", "")
row("PSS, without shm", f"{median('pss'):.2f} MiB", "< 25 MB (23.84 MiB)")
row("shm resident / its PSS", f"{median('shm'):.2f} / {median('shm_pss'):.2f} MiB", "")
row("CPU at rest", f"{statistics.median(r[2] for r in rests):.2f} ms (max {max(r[2] for r in rests):.2f})", "0 ms over 30 s")
row("Wake-ups at rest", f"{statistics.median(r[1] for r in rests):.0f} (max {max(r[1] for r in rests)})", "0")
names = max((line.split(",") for line in threads), key=len)
row("Threads (most seen)", f"{len(names)} ({', '.join(names)})", "<= 6")
row("Open files", f"{statistics.median(files):.0f}", "<= 64")
row("Graphics card", "not used" if not max(gpu) else f"{max(gpu)} open or mapped", "no memory on it")
row("Program", f"{size / 2**20:.2f} MiB", "< 8 MB (7.63 MiB)")
PY
