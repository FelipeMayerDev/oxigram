#!/bin/bash
# Clean compile-time + dep-tree evidence per backend. Run on a quiet machine.
# Each feature gets a fresh target dir; the binary itself is discarded after.
set -euo pipefail
cd "$(dirname "$0")/webm-decode"

for feat in "" sidecar gst libav pure; do
  name=${feat:-baseline}
  rm -rf "target-mb-$name"
  start=$(date +%s%N)
  if [ -z "$feat" ]; then
    cargo build --release --target-dir "target-mb-$name" 2>&1 | grep -E "^error" && exit 1
  else
    cargo build --release --features "$feat" --target-dir "target-mb-$name" 2>&1 | grep -E "^error" && exit 1
  fi
  end=$(date +%s%N)
  TREE_ARGS=""; [ -n "$feat" ] && TREE_ARGS="--features $feat"
  deps=$( (cargo tree $TREE_ARGS -e normal --prefix none 2>/dev/null | grep -v "^webm-spike" || true) | sed 's/ v.*//' | sort -u | wc -l | tr -d ' ')
  echo "BUILD $name: $(( (end - start) / 1000000 )) ms, $deps crates"
  rm -rf "target-mb-$name"
done
