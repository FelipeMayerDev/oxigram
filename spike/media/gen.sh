#!/bin/bash
# Regenerates the spike's test clips (gitignored binaries). Needs system ffmpeg.
set -euo pipefail
cd "$(dirname "$0")"

# Telegram-sticker-sized VP9 clip, 6 s @ 30 fps.
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=426x240:rate=30:duration=6 \
  -c:v libvpx-vp9 -b:v 250k -an sticker240.webm
# 720p VP9 clip (real video playback shape), 6 s @ 30 fps.
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=1280x720:rate=30:duration=6 \
  -c:v libvpx-vp9 -b:v 1600k -an clip720.webm
# VP8 variant (minority of Telegram media still ships VP8).
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=426x240:rate=30:duration=6 \
  -c:v libvpx -b:v 250k -an sticker240_vp8.webm
echo "clips written: sticker240.webm clip720.webm sticker240_vp8.webm"
