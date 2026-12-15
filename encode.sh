#!/usr/bin/env bash
# Encodes the before and after films (record.sh) into mp4s and copies the stills.
set -euo pipefail
OUT=/persist/media-pr232-review
for side in before after; do
  FILM=/tmp/fix232/$side/film
  python3 -I - "$FILM" <<'PY'
import json, sys
d = sys.argv[1]
fr = json.load(open(f"{d}/timeline.json"))["frames"]
with open(f"{d}/concat.txt", "w") as f:
    for x in fr: f.write(f"file '{d}/{x}'\nduration {1/15:.6f}\n")
    f.write(f"file '{d}/{fr[-1]}'\n")
PY
  ffmpeg -y -loglevel error -f concat -safe 0 -i $FILM/concat.txt \
    -vf "fps=15,scale=1440:810:flags=lanczos,format=yuv420p" -c:v libx264 -preset slow -crf 20 \
    -movflags +faststart -r 15 $OUT/$side.mp4
  for still in /tmp/fix232/$side/0*.png; do cp "$still" "$OUT/$side-$(basename "$still")"; done
done
(cd $OUT && sha256sum *.mp4 *.png > SHA256SUMS)
