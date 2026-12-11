# Screenshots for gpui/zed-1.33-pre

`script/snapshot-set` on Linux (lavapipe), Omnigraph v0.18.1 (`script/dev-server`), one data directory for both runs.

- `before/`: main at e68d615's parent 8385d45 (Zed v1.32.0, GPUI from Zed's tree)
- `after/`: the branch (Zed v1.33.0-pre, GPUI from zed-industries/gpui at 72729192)

`script/snapshot-set --compare before after`: 9 of 10 views identical; `query-editor` differs only in the query's time (47 ms, 46 ms; `*-time-detail.png`).
This branch exists only for the pull request and can be deleted after review.
