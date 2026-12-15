#!/usr/bin/env bash
# Records PR #232's review fixes offscreen with Studio's snapshot example, drawing every frame
# (record mode), as the app does. Usage: record.sh <snapshot-binary> <out-dir>
# The same steps run against the old head (4a768657) and the new one; nothing in the repo changes.
set -euo pipefail
BIN="$1"; OUT="$2"
rm -rf "$OUT"; mkdir -p "$OUT/data" "$OUT/film"
env -u OMNIGRAPH_STUDIO_SERVER -u OMNIGRAPH_STUDIO_TOKEN -u OMNIGRAPH_STUDIO_GRAPH \
  OMNIGRAPH_STUDIO_DATA="$OUT/data" SNAPSHOT_SIZE=1280x720 SNAPSHOT_WAIT_MS=800 \
  timeout 3000 "$BIN" "$OUT/end.png" \
  'studio::ActivatePanel={"id":"agent-chat"}' \
  'click:600,560' 'wait:300' 'drag:941,300,760,300' 'wait:300' \
  "record:$OUT/film,fps=15,ms=150" \
  'click:1018,618' 'wait:300' 'type:Hello' 'key:enter' 'wait:1500' \
  "shot:$OUT/01-message-without-local-agents.png" \
  'studio_agent_chat::PlayDemo' 'wait:9000' \
  "shot:$OUT/02-approval.png" \
  'studio_agent_chat::Deny' 'wait:3500' \
  'click:864,150' 'wait:1500' \
  "shot:$OUT/03-declined.png" \
  'hover:936,644' 'wait:1200' \
  "shot:$OUT/04-access.png" \
  'record:stop'
