# 052: Server compatibility

Status: stage 1 implemented · 2026-12-02 (stage 2 waits on omnigraph#1629)

Stage 1 of the design in the compatibility report of 2026-12-02 (Studio only; the server's own
declaration and GQ 3 are stage 2).

## Problem

Studio decides what a server can do from one exact header (`omnigraph-http-api: 0.14`, unchanged
since v0.14.0) and a table of release numbers. Four releases (0.15.0, 0.16.0, 0.17.0, 0.17.1)
shipped 19 `!` commits under that header. Nothing in CI ran Studio against a real server: the 0.16
`--as` break and the 0.17.0 discovery rule (reverted in 0.17.1) were found by people.

## Principles

Constitution III (a write's outcome is never guessed) and X (the engine moves at its own pace).
One source of truth per fact; cheap derived views.

## Stage 1 pieces

| # | Piece | Status |
|---|---|---|
| 1 | Live compatibility CI: this plan's "Live CI" | landed 2026-12-02 (#189) |
| 2 | Refresh the pinned OpenAPI document and offline compiler; one source for the pins | landed 2026-12-02 (#190) |
| 3 | Tolerant decoding with explicit unknown handling | landed 2026-12-02 (#191) |
| 4 | One `compat` module: the supported range and the feature table as data, with a capability name per feature (the frozen fallback for omnigraph#1629's declaration) | landed 2026-12-02 (#192) |
| 5 | A mismatch message that says which side is out of date | landed 2026-12-02 (#193) |

## Live CI

`.github/workflows/compat.yml` runs `crates/graph_store/tests/live_compat.rs` once per release,
in one job (`releases`) that installs the Linux packages, restores the cache and builds the test
once, then runs each release in turn and writes a table of the results to the job's summary. The
range is read from GitHub on each run: every published release of `ModernRelay/omnigraph` (no
drafts, no prereleases) from `MIN_OMNIGRAPH_VERSION`, the floor, up, in version order. A red
release does not stop the ones after it. The test starts `script/dev-server` (so the dev loop's
CLI use is covered) with that release's `omnigraph` and `omnigraph-server`, downloaded and
checked by `script/fetch-omnigraph` into a directory of its own, and drives:

- **Profile.** `/healthz` and the contract header equal the release's row in `ROWS`;
  `ServerFeatures::of` gives the row's features. A release with no row fails and says to add one.
- **Reads.** graphs, discovery (decodes when answered), schema, snapshot, a query, access,
  branches (detailed where served), stored queries, history, decoded by the real `graph_client`
  types.
- **Writes.** create a branch, mutate on it, delete it; each is judged by `WriteOutcome`.

The agent panel's gateway test (`a_live_cli_reaches_the_gateway_with_what_its_home_holds`) runs
with each release's CLI.

Rows (`ROWS`, which are `graph_store::TESTED`): v0.14.0 (the floor), v0.15.0, v0.16.0, v0.17.0,
v0.17.1, v0.18.0, v0.18.1. A release published after the newest row runs the night it ships and
fails until its row lands, which is how a new release is found. The workflow's `MANAGED_PIN` records
the `release` in the private control plane's `conformance/upstream.yaml`. It identifies the
conformance target. Individual deployed clusters may run another release.
The job fails when the pin is not in the range it read, and warns when
`TESTED` names a release GitHub no longer lists as published. `script/check-compat-docs.py` checks
that `MIN_OMNIGRAPH_VERSION` is `FLOOR` and that `MANAGED_PIN` is one of `TESTED`.

Triggers: pull requests touching the server-facing crates and the scripts, a nightly run, and
manual dispatch.

### Gating

The job reports. To gate:

1. Two weeks of nightly runs where every row is green or red only for a reason recorded here.
2. Then drop `continue-on-error` from the `releases` job and make it a required check. A newly
   published release then turns it red until its row lands; to keep that from blocking, stop the
   range at the newest of `TESTED` and report the releases after it as a warning.
3. An edge row (`omnigraph` edge channel), non-blocking with an issue on first red, is stage 2.

### Not covered

- The edge channel, and a `candidate` pin: the control plane does not publish one yet.
- The managed gateway (needs a credential and approval).
- Authorisation and listing differences between 0.17.0 and 0.17.1 beyond decoding: the dev
  policy gives the dev actor everything, so those need their own policy.

## Validation log

- 2026-12-02: `live_compat` passes locally against v0.14.0, v0.15.0, v0.16.0, v0.17.0, v0.17.1
  (about 1 s each after the build). The agent panel's live CLI test passes with 0.15.0 to 0.17.1
  and **fails with v0.14.0**: the 0.14.0 CLI is not one Studio finds for the agent ("No omnigraph
  CLI here speaks this graph's HTTP API (0.14) and reads Omnigraph's version-1 operator
  configuration"), though `docs/development.md` and the dev-server script say "0.14.0 or later".
  The agent panel's CLI floor is 0.15.0; recorded here, and stated in the docs by piece 4.
- 2026-12-05: v0.18.0 row added (storage format 20). `live_compat` passes locally against all six
  rows, v0.14.0 to v0.18.0. The OpenAPI diff 0.17.1 → 0.18.0 touched three things Studio reads:
  `BranchDetailOutput` requires `writer_epoch` and `held` (declared, optional, not read);
  `ErrorCode` adds `snapshot_released` (410) and `staged_object_expired` (409); and a branch
  started at a commit cleanup released is answered `snapshot_released` with no
  `branch_start_refusal`, where 0.17.1 and earlier answered `not_retained` with one. The
  create-branch dialog says the same for both. `not_retained` and its `type_name` stay declared
  for the servers that send them, and the contract test now admits a field or value the floor's
  document names as well as the pinned one's.
- 2026-12-10: v0.18.1 row added (storage format 20). Its OpenAPI document differs from 0.18.0's
  only in `info.version`, so nothing Studio reads changed; `omnigraph-compiler` and `omnigraph-config`
  are linked at the tag.
- 2026-12-11: The `build` job, the seven `release` matrix rows and the `newest` job became one
  `releases` job, which reads its range from GitHub (floor to newest published release) and
  runs the releases one after another. The packages and the cache are set up once, not on eight
  runners, and the test is built once. The resolution was run against `ModernRelay/omnigraph`:
  it gave v0.14.0 to v0.18.1, the seven rows, and failed with a managed pin below the floor.
