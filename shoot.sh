#!/usr/bin/env bash
# usage: shoot.sh <out-dir>  — Branches panel and the Data panel, glass/flat × light/dark
set -uo pipefail
out=$1; mkdir -p "$out"
SNAP=/src/omnigraph-studio/target/debug/examples/snapshot
export OMNIGRAPH_HOME=$(mktemp -d)
export OMNIGRAPH_STUDIO_SERVER=http://127.0.0.1:8787 OMNIGRAPH_STUDIO_TOKEN=dev-token OMNIGRAPH_STUDIO_GRAPH=knowledge
export SNAPSHOT_WAIT_MS=300 SNAPSHOT_SIZE=1100x640
BR_HOVER=${BR_HOVER:-hover:100,91}
TY_HOVER=${TY_HOVER:-}
settings() { local d; d=$(mktemp -d); printf '{ "studio": { "show_performance": false, "auto_update": false, "window_style": "%s" }, "theme": { "mode": "%s" } }\n' "$1" "$2" > "$d/settings.json"; echo "$d"; }
for style in glass flat; do
 for mode in light dark; do
  OMNIGRAPH_STUDIO_DATA=$(settings $style $mode) $SNAP "$out/branches-$style-$mode.png" \
    'studio_graph::OpenBranch={"branch":"agent/feed-prompt-context"}' \
    'studio::ActivatePanel={"id":"branches"}' wait:2500 $BR_HOVER >"$out/log-b-$style-$mode.txt" 2>&1 || echo "failed branches $style $mode"
  OMNIGRAPH_STUDIO_DATA=$(settings $style $mode) $SNAP "$out/types-$style-$mode.png" \
    'studio_graph::OpenType={"type_name":"Person"}' \
    'studio::ActivatePanel={"id":"types"}' wait:2500 $TY_HOVER >"$out/log-t-$style-$mode.txt" 2>&1 || echo "failed types $style $mode"
 done
done
ls "$out"
