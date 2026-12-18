#!/usr/bin/env bash
# Phase 0 spike (g): checks `g-text` against HarfBuzz with every string of the
# dock's own translations, then prints the memory and time of the three ways
# to find fonts. Needs no compositor: it only makes bitmaps in memory.
#
# Usage (from the repository root, after
# `cargo build --release -p spikes-linux --bin g-text`):
#   spikes/linux/g-text-test.sh
#
# Environment: BIN, LANGS, WEIGHTS, FAMILIES (separated by "|"), RUNS.
# Needs python3, libharfbuzz and fontconfig, and fonts for the languages.
set -euo pipefail
export LC_ALL=C.UTF-8

HERE=$(dirname "${BASH_SOURCE[0]}")
BIN=${BIN:-target/release/g-text}
LANGS=${LANGS:-"en es fr pt ru ar fa hi bn zh ko"}
WEIGHTS=${WEIGHTS:-"400 500 600"}
FAMILIES=${FAMILIES:-"sans-serif|Ubuntu Sans"}
RUNS=${RUNS:-7}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

# Pages of a file that was just written count as Private_Dirty until they
# reach the disk: a fresh binary looks 2 MB heavier than it is.
sync -f "$BIN"

# The string literals of a Rust translation file, one per line.
strings_of() {
  python3 - "apps/dock/src/strings/$1.rs" <<'PY'
import re, sys
source = open(sys.argv[1], encoding="utf-8").read()
seen = dict.fromkeys(
    re.sub(r"\\u\{([0-9a-fA-F]+)\}", lambda m: chr(int(m[1], 16)), text)
    .replace('\\"', '"').replace("\\n", " ").replace("\\\\", "\\")
    for text in re.findall(r'(?<!b)"((?:[^"\\]|\\.)+)"', source))
print("\n".join(seen))
PY
}

failed=0
IFS='|' read -ra families <<<"$FAMILIES"
echo "== glyphs against HarfBuzz"
for lang in $LANGS; do
  strings_of "$lang" >"$WORK/$lang"
  for family in "${families[@]}"; do
    for weight in $WEIGHTS; do
      "$BIN" --dump --locale "$lang" --family "$family" --weight "$weight" \
        --labels "$WORK/$lang" >"$WORK/dump"
      python3 "$HERE/g-text/hb-check.py" <"$WORK/dump" >"$WORK/out" || failed=1
      echo "$lang, $family, $weight: $(tail -1 "$WORK/out")"
      { grep -A2 '^differs' "$WORK/out" || true; } | cut -c1-300 | head -9
    done
  done
done
"$BIN" --dump | sed '2s/"id":[0-9]*/"id":1/' >"$WORK/dump"
if python3 "$HERE/g-text/hb-check.py" <"$WORK/dump" >/dev/null; then
  echo "the check does not notice a wrong glyph"
  failed=1
fi

# Medians of $RUNS runs, at each stage: ms, PSS, Private_Dirty, and the PSS of
# mapped font files (kB).
measure() {
  local name=$1
  shift
  for _ in $(seq "$RUNS"); do "$BIN" --drop "$@"; done >"$WORK/runs"
  python3 - "$name" "$WORK/runs" <<'PY'
import collections, re, statistics, sys
stages = collections.defaultdict(list)
facts = collections.defaultdict(list)
for line in open(sys.argv[2], encoding="utf-8"):
    pairs = dict(re.findall(r"(\w+)=(\S+)", line))
    if "stage" in pairs:
        stages[pairs["stage"]].append(
            [float(pairs[k]) for k in ("t_ms", "pss", "dirty", "font_files")])
    elif "faces" in pairs:
        for k in ("faces", "warm_label_us", "slowest_label_ms"):
            facts[k].append(float(pairs[k]))
print(sys.argv[1], " ".join(f"{k}={statistics.median(v):g}" for k, v in facts.items()))
for stage, rows in stages.items():
    ms, pss, dirty, fonts = (statistics.median(c) for c in zip(*rows))
    print(f"  {stage:14} {ms:7.1f} ms  pss {pss:6.0f}  dirty {dirty:5.0f}  font files {fonts:5.0f}")
PY
}

echo "== memory and time, medians of $RUNS runs (kB)"
echo "Files" >"$WORK/one"
grep -h . "$WORK"/?? >"$WORK/every" || true
measure "English label, matched" --labels "$WORK/one"
for mode in matched fc-match system; do
  measure "8 labels (en ar hi), $mode" --fonts "$mode"
done
for lang in ar hi zh; do
  [ -f "$WORK/$lang" ] && measure "whole $lang catalog, matched" --locale "$lang" --labels "$WORK/$lang"
done
measure "all catalogs in one process, matched" --labels "$WORK/every"
measure "all catalogs in one process, system" --fonts system --labels "$WORK/every"
exit "$failed"
