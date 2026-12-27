# Developing Studio

How to build Studio, run it against a sample graph, check a change, and cut a release. What
Studio is and how to install it: the [README](../README.md). Rules every change follows: the
[constitution](../.specify/memory/constitution.md); for coding agents, [AGENTS.md](../AGENTS.md).

## Requirements

- Rust 1.100.0, installed by `rust-toolchain.toml`. With Homebrew's `rustup`, put
  `$(brew --prefix rustup)/bin` first on `PATH`: its `cargo` otherwise runs the first `rustc` on
  `PATH`, such as Homebrew's `rust`, whatever its version.
- CMake, which builds wasmtime's C API for Zed's tree-sitter (`brew install cmake` on macOS).
- macOS: the Command Line Tools (GPUI compiles its Metal shaders when Studio starts); full
  Xcode to compile them into a release build (`script/bundle-mac`). Linux: the Wayland, X11 and
  Vulkan development packages listed in `.github/workflows/ci.yml`.
- Or, with Nix on Linux or Apple silicon, `nix develop` for the same toolchain, CMake and system
  libraries, and `nix build` for `result/bin/omnigraph-studio` (`flake.nix`).
- An Omnigraph server of `v0.14.0` or later (HTTP contract 0.14, or 1 for a build of
  Omnigraph's main, spec 065). Studio refuses a server that speaks another contract, such as
  Omnigraph 0.13, and its query checks follow `v0.18.1`.
- For the sample graph, the `omnigraph` CLI of `v0.14.0` or later (`graph_store::compat`).
  Omnigraph's installer puts it in `~/.local/bin`:

  ```bash
  curl -fsSL https://raw.githubusercontent.com/ModernRelay/omnigraph/main/scripts/install.sh | bash
  ```

  Studio looks for it on `PATH`, then in `~/.local/bin`, `/opt/homebrew/bin` and
  `/usr/local/bin`, and drives the first that reports target, credential and access protocol 2.

A clean debug build takes about 2.5 minutes on an Apple M5 Pro and about 8 GB of `target/`; a
release build (`cargo run --release`) about 10 minutes.

## Run against the sample graph

The sample graph has 200 people, 25 companies and 40 projects. Serve it with that release's
`omnigraph` and `omnigraph-server` on `PATH` or named by `OMNIGRAPH_BIN` and
`OMNIGRAPH_SERVER_BIN`:

```bash
script/dev-server    # serves knowledge and notes on 127.0.0.1:8787, token dev-token
```

The first run applies `dev/cluster/` and loads the seeds through a direct target in an operator
home of the script's own, before the server starts; your `~/.omnigraph` takes no part. It stops,
saying which, when a binary is one Studio cannot use: the CLI by its `version --json`, the
started server by the contract header its `/healthz` answers with. `STUDIO_DEV_DATA` and
`STUDIO_DEV_BIND` move its data (default `dev/.data`) and address, and `--reset` starts again
from empty graphs.

```bash
OMNIGRAPH_STUDIO_SERVER=http://127.0.0.1:8787 OMNIGRAPH_STUDIO_TOKEN=dev-token \
  OMNIGRAPH_STUDIO_GRAPH=knowledge cargo run
```

Or both in one step: `script/dev` starts `script/dev-server` unless a server already answers at
its address, runs Studio on `knowledge` once the graphs are seeded, and stops the server it
started when Studio quits. Its arguments go to `cargo run` (`script/dev --release`).

To try signing in ([spec 016](../specs/016-oauth-client/plan.md)), `script/dev-sign-in` serves
the same graphs on `https://127.0.0.1:8791` behind a sign-in: an `omnigraph-server` that trusts
a stand-in sign-in service, through TLS from a certificate authority of the script's own. It
writes an operator home with one anonymous target, `oauth-bed`, which the Open dialog offers.
Studio trusts the authority through `SSL_CERT_FILE`, in place of the system's roots for that run:

```bash
SSL_CERT_FILE=dev/.sign-in/keys/ca.pem OMNIGRAPH_HOME=dev/.sign-in/studio-home OMNIGRAPH_STUDIO_OAUTH_CLIENT=https://studio.test/client.json cargo run
```

## Environment variables

Without them, Studio opens the graphs of its own list (`graphs.json` in its data directory) and
offers those of the operator file, which it reads with `omnigraph-config`, and of the control
planes it holds (spec 053). It never runs the CLI for them.

| Variable | Effect |
|---|---|
| `OMNIGRAPH_STUDIO_SERVER` | Adds a server named `environment` |
| `OMNIGRAPH_STUDIO_TOKEN` | Its bearer token |
| `OMNIGRAPH_STUDIO_GRAPH` | Opens this graph on that server at launch |
| `OMNIGRAPH_STUDIO_BRANCH` | The branch to open (default `main`) |
| `OMNIGRAPH_STUDIO_OAUTH_CLIENT` | The client ID Studio signs in with at any sign-in service, for development (spec 016) |
| `OMNIGRAPH_STUDIO_DATA` | Directory of `settings.json`, `keymap.json` and the session (default `~/Library/Application Support/Omnigraph Studio`, `%APPDATA%\Omnigraph Studio` on Windows, or `$XDG_CONFIG_HOME/omnigraph-studio`, `~/.config` when that is unset; a build run from `target/`, as `cargo run` and `script/dev` run it, uses `Omnigraph Studio Dev`, or `omnigraph-studio-dev` on Linux, so it never rewrites the installed app's) |

## Checks

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
python3 script/check-layers.py
python3 script/check-design-tokens.py
python3 script/check-brand.py
python3 script/test_release_files.py
python3 script/test_measure_expand_all.py
```

CI runs these checks on macOS, Linux and Windows for each pull request that changes more than
documentation, and not again on merge.

`crates/studio/examples/snapshot.rs` renders Studio offscreen to a PNG while dispatching
actions, clicks and keystrokes. It is how UI changes are checked against the sample graph:

```bash
OMNIGRAPH_STUDIO_SERVER=http://127.0.0.1:8787 OMNIGRAPH_STUDIO_TOKEN=dev-token \
  OMNIGRAPH_STUDIO_GRAPH=knowledge cargo run -p studio --example snapshot -- out.png \
  'studio_graph::OpenType={"type_name":"Person"}'
```

`script/snapshot-set` draws a fixed set of views that way, one PNG each (the Person table, its
filter picker, a node page, the tree, the canvas, the map, the query editor with a query run, and
the Open dialog), starting `script/dev-server` when nothing answers. Run it on two builds and
compare: `script/snapshot-set before/`, then `script/snapshot-set after/`, then
`script/snapshot-set --compare before/ after/`. Run both from one checkout, or give both one
`STUDIO_DEV_DATA`: a fresh seeding gives nodes new IDs, which the canvas and the tree show. The
compatibility workflow runs it against the pinned release and keeps the PNGs as the run's
artifacts; two runs' artifacts differ in those IDs.

The same tool records the README's demo: `script/dev-server`, then `script/demo-video`, which
records the story in `demo/story.steps` and frames it with Remotion. See
[demo-video.md](demo-video.md) for what to install, how to change the story, and how to put a
new video in the README.

## Architecture

Studio is a Cargo workspace (Rust 2024 edition): its crates are in `crates/`, and the two
tree-sitter grammars in `grammars/`. A crate depends only on crates in lower layers, and feature
crates never depend on each other. [architecture.md](architecture.md) lists every crate and its
layer, and `script/check-layers.py` enforces the same table in CI.

GPUI and its crates come from git at one release tag ([zed-pin.md](zed-pin.md)). The
tree-sitter grammars are for `.gq` and `.pg`. [architecture.md](architecture.md) also describes
the data flow and the state model.

How Studio uses the Omnigraph API, in full (the README has the short form):

- **HTTP only.** No access to graph storage and no engine crate except `omnigraph-compiler`,
  which is linked for parsing and type checking. A server speaks one contract (0.14, or 1 since
  Omnigraph's #1796) and refuses a request that names another, so a client reads it from the
  public `/healthz` before its first protected request and sends exactly that value on every
  later one (`GraphClient::contract`). A server whose answer names none Studio speaks, by an
  exact match, is sent nothing protected and is refused with which side is out of date; a
  response that names another contract, or none, is treated as having an unknown effect.
- **One commit per view.** A view records the `graph_commit_id` of its first read and passes it
  as `snapshot` on every later read. When the branch head moves, the view shows "Newer data ·
  Refresh" and keeps its data until refreshed.
- **Bound writes.** A cell edit or bulk set is `update T set { p: $new } where @id = $id and
  p = $old`, so a row changed by someone else is left alone and reported. Row deletes and a
  review's undo of what was rejected use `POST /mutate/if-graph-commit` with the commit the view
  read.
- **Three outcomes, no retries.** A write is committed, refused, or unknown (the response was
  lost). Studio never resends a write; an unknown outcome is settled by reading history, and the
  draft is kept until then.
- **Server policy.** Authorization is the server's Cedar policy; Studio enforces no rules of its
  own. A 403 is shown as a refusal and the draft stays.
- **Later releases by their features.** What a release after 0.14.0 adds (a field, a parameter,
  a rule a write must meet) is used only where the server's release serves it:
  `graph_store::ServerFeatures` works that out from `/healthz`'s version, and code asks
  `features.has(…)`. The table is in
  [deferred-engine-changes.md](deferred-engine-changes.md#server-features-by-release), beside the
  engine changes Studio would use and what it does without them
  ([spec 012](../specs/012-omnigraph-engine-changes/plan.md)).

## Repository

Each feature has a plan in [`specs/`](../specs/README.md): the design, the alternatives
rejected, what is deferred, and a dated validation log of the checks behind each claim.

| Path | Contents |
|---|---|
| `.specify/memory/constitution.md` | Principles every change follows |
| `specs/` | One plan per feature |
| `docs/` | Architecture, the GPUI pin, deferred engine changes, this guide |
| `crates/` | The workspace; `crates/studio` is the binary |
| `grammars/` | Tree-sitter grammars for `.gq` and `.pg` |
| `assets/` | Default keymaps and settings |
| `script/` | Dev server, sample data, demo video, bundling, release files, layer and spelling checks |
| `demo/` | The demo video's Remotion project and story |

## Packaging and releases

`script/bundle-mac` builds an app bundle and a DMG, ad hoc signed unless a signing identity is
configured (`--fast` bundles the optimized `release-fast` build, which rebuilds in seconds, to
run day to day); `script/bundle-linux` builds a tarball with a `.desktop` entry.

The release workflow signs and notarizes the macOS app with a Developer ID of team
`6XQX9HAB25` (EQTR INC), from 0.4.1. A release's updates are also signed with an update key
([spec 017](../specs/017-auto-update/plan.md)). Make it once with `cargo packager signer
generate` (cargo-packager 0.11.8): its public half goes in `crates/studio_update/update-key.pub`,
the private half and its password in the `STUDIO_UPDATER_KEY` and `STUDIO_UPDATER_KEY_PASSWORD`
secrets of the repository's `update-signing` environment. That environment needs a reviewer's
approval and takes only `v*` tags: the release workflow signs a tag's update there, so no
workflow change alone can sign one, and each release waits for the approval. `update-key.pub`
holds the key (2026-11-09), so a release whose macOS update is not signed with it is refused.
The key and its password are also kept in 1Password ("Omnigraph Studio Update Signing Key"),
since a secret cannot be read back. Studio has the key from 0.4.2, so 0.4.1 and earlier say a
newer version is out and link to it; 0.4.2 and later install it.

The daily edge build is signed with a key of its own ([spec 057](../specs/057-update-channels/plan.md)),
so the key that signs main's builds without a review can sign no release. Make it the same way:
its public half goes in `crates/studio_update/edge-key.pub`, the private half and its password in
the same two secret names of the `edge-signing` environment, which should admit only `main`.
While `edge-key.pub` is empty or those secrets are missing, an edge build is published without
`latest.json`, and Studio on the edge channel says it has nothing signed to offer.

The Windows installer ([spec 027](../specs/027-windows-installer/plan.md)) puts Studio in
`%LOCALAPPDATA%\Programs\Omnigraph Studio` for one person, with no administrator rights, and
adds it to the Start menu and Installed apps; uninstalling keeps the settings in
`%APPDATA%\Omnigraph Studio`. It registers as `com.modernrelay.omnigraph-studio`, and from 0.4.9
the `omnigraph-studio://` URL protocol, which `omnigraph studio` (CLI 0.15) opens a target's link
through. It ships from 0.4.4. Neither Windows file is signed yet.

## Not built yet

- Updates installed in place on Linux and Windows; there Studio says a newer version is out and
  links to it.
- Approvals and comments on reviews.
- Features that depend on deferred engine changes
  ([spec 012](../specs/012-omnigraph-engine-changes/plan.md)).
