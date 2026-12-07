#!/bin/bash
# Final measurement matrix. Run on a quiet machine (load < 4).
# Prints one line per backend x clip; safe to re-run.
set -euo pipefail
cd "$(dirname "$0")/webm-decode"

FEATURES="sidecar,gst,libav,pure"
cargo build --release --features $FEATURES --target-dir target 2>&1 | grep -E "^error" && exit 1

echo "=== decode matrix (3 measured passes after 1 warmup, 180 frames/pass) ==="
for f in sticker240 sticker240_vp8 clip720; do
  for b in pipe sidecar gst libav pure; do
    ./target/release/webm-spike $b ../media/$f.webm 3 || echo "$b     $f: N/A"
  done
done
