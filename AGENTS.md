# Omnigraph Studio agent guide

This file is the map for coding agents. Keep it short: rules live in the constitution, design
in `docs/`, decisions in `specs/`, exact behavior in code and tests.

## Required reading

Before every task:

1. The [constitution](.specify/memory/constitution.md). It binds every change.
2. The [architecture](docs/architecture.md): crate layers, data flow, state model.
3. The plan in `specs/` for the area you touch, including its validation log.
4. [Spec 012](specs/012-omnigraph-engine-changes/plan.md) and its index
   [docs/deferred-engine-changes.md](docs/deferred-engine-changes.md) before designing around a
   gap in the Omnigraph API. Cite the change ID (E1–E19, R1–R2) in the plan that waits on it.

`CLAUDE.md` is a symlink to this file. Edit `AGENTS.md` only.

## What Studio is

A native GPUI desktop app for Omnigraph, built on Zed's crates (GPL-3.0-or-later). It talks to
Omnigraph servers over HTTP only and links `omnigraph-compiler` for offline schema and query
intelligence. See `README.md`.

## Pins

| What | Pin | Where |
|---|---|---|
| Zed crates | tag `v1.33.0` (`3b41dc26161f`) | `Cargo.toml` `[workspace.dependencies]` |
| GPUI | zed-industries/gpui at rev `72729192efec`, the revision Zed's tag pins (`script/check-zed-pin.py`) | `Cargo.toml` `[workspace.dependencies]` |
| Rust | `1.100.0`, Zed's toolchain at that tag | `rust-toolchain.toml` |
| Omnigraph HTTP contract | `0.14`, as the `v0.18.1` release documents it (`v0.14.0` is the oldest server, `graph_store::compat::FLOOR`); `1`, which no release speaks yet (`graph_store::compat::UNRELEASED`, spec 065) | `crates/graph_client/openapi/omnigraph-0.18.1.json` |
| `omnigraph-compiler` | tag `v0.18.1`, the one source of the release Studio reads (`script/check-pins.py`) | `Cargo.toml` |
| `omnigraph-config` | the same tag, `v0.18.1`, the first release that carries it (spec 053) | `Cargo.toml` |

Bump Zed only with [the procedure](docs/zed-pin.md). Copy Zed's `[patch.crates-io]` entries
when you bump: patches do not carry over from a dependency's workspace.

## Build and test

```bash
cargo check --workspace
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check
python3 script/check-layers.py   # crate layer rule; keep its table in step with docs/architecture.md
cargo check --target wasm32-unknown-unknown $(python3 script/check-layers.py --wasm-packages)   # the crates that build for a browser
python3 script/check-design-tokens.py   # colours and sizes as tokens only
python3 script/check-brand.py    # the name is written Omnigraph
python3 script/check-pins.py     # the pinned Omnigraph release is stated alike everywhere
python3 script/check-zed-pin.py  # Zed's crates at one tag, stated alike everywhere, and one gpui
python3 script/check-compat-docs.py   # the supported range, as compat.rs holds it, is stated alike everywhere
python3 script/check-direct-writes.py   # every Omnigraph write in script/ names its actor (`--as`)
python3 script/test_release_files.py   # a release's version-free copies and latest.json
python3 script/test_measure_expand_all.py   # script/measure-expand-all runs with BSD tools, as on macOS
python3 script/test_measure_cards.py   # script/measure-cards's parsers and the stress graph's load files
python3 script/test_dev_servers.py   # the dev and stress servers check their Python modules before they write
python3 script/test_catalog_declarations_proxy.py   # the fixture that declares node bindings in a stored-query catalog (spec 064)
script/check-bench-features      # studio_bench builds without any crate's test-support
```

- macOS needs the Command Line Tools: the default `runtime-shaders` feature compiles GPUI's Metal
  shaders when Studio starts. `script/bundle-mac` compiles them at build time when full Xcode's
  Metal compiler is present (`xcrun -sdk macosx metal`); on macOS 26, also run
  `xcodebuild -downloadComponent MetalToolchain` once.
- Every platform needs CMake: Zed's `language` crate turns on tree-sitter's `wasm` feature, whose
  `wasmtime-c-api-impl` build runs `cmake`. CI runners have it; a fresh Mac does not.
- Linux needs the Wayland, X11, xkbcommon, fontconfig and Vulkan development packages.
- A first build of Zed's GPUI crates needs several GB of disk. Check free space first.
- Test keyboard behavior headlessly, as Zed does: `#[gpui::test]`, `studio_theme::init_test`
  (feature `test-support`), `add_window_view`, `simulate_input`, `simulate_keystrokes` and
  `advance_clock`, with `http_client::FakeHttpClient` behind the session
  (`type_table/src/dialogs.rs` tests). Offscreen snapshots (`crates/studio/examples/snapshot.rs`)
  check what a view looks like.
- A debug build run from `target/` is signed ad hoc, so each rebuild is a new app to the
  Keychain and it asks for the login password again. `cargo run` and `script/dev` sign it
  before starting it (`script/run-signed`, Cargo's runner on macOS); a build started another
  way needs `script/sign-dev` after it. Make the identity once with
  `script/sign-dev --make-identity`; `script/bundle-mac` uses the same
  identity when no Developer ID is set. The `omnigraph` CLI keeps its sign-in session in the
  Keychain too: its 0.15 and later release and edge builds carry a Developer ID and need
  nothing; one signed ad hoc (built from source, or older) needs `script/sign-dev --cli` after
  each update, which leaves a Developer ID build alone.
- Write files with `studio_settings::write_atomic`, never by truncating in place.
- A function used on one platform carries the same `cfg` as its caller, so the other platforms
  still build.

## Rules

- Follow the layers in `docs/architecture.md`. Feature crates never depend on each other.
- Only `graph_client` makes requests to Omnigraph servers, and only `studio_update` fetches
  Studio's own releases. Only `graph_store` turns responses into entities.
- Every new action goes in `studio_actions` with its registry entry beside it (spec 055): what
  it changes. It gets a default binding in `assets/keymaps/` unless its entry is `unbound`, and
  appears in the palette unless its entry is `internal`.
- For a view's design, load the matching skill in `.agents/skills/` (read through
  `.claude/skills`): `better-ui` for polish (radius, alignment, elevation, motion, icons),
  `better-layout`, `better-typography`, `better-colors`, `better-accessibility`,
  `better-writing`, or `better-interface` for all of them. Their examples are CSS; apply them in
  GPUI and tokens, and Studio's own rules win (`.agents/skills/README.md`).
- For GPUI tests and benchmarks, load `gpui-test` (`#[gpui::test]`, seeds, parking) or
  `gpui-bench` (`#[gpui::bench]`), GPUI's own skills; the code at the Zed pin wins where they
  differ (`.agents/skills/README.md`).
- Copying from Zed is allowed (GPL). Keep the file's copyright notice and add a
  `// Forked from zed-industries/zed <path> @ <commit>` line. Keep forks small.
- Write the product's name Omnigraph: one word, a lower-case g (`omnigraph` in identifiers and
  paths). Copies of upstream files stay as upstream wrote them.
- No Omnigraph engine changes from this repo. Add the need to spec 012 with an ID, list it in
  `docs/deferred-engine-changes.md`, and design against today's API.
- What Studio supports of a server and its CLI lives in `graph_store::compat` and nowhere else:
  the floor, the tested releases, the CLI's first releases and `FEATURES`, each feature with
  the spans of releases that serve it (a rule a release took back ends its span). A feature a
  later release adds goes there and in the table in `docs/deferred-engine-changes.md` (a test
  keeps them together); code asks `features.has(ServerFeature::…)` and keeps working without
  it. Never an ad hoc version check, never a release number typed as a claim in prose without
  `script/check-compat-docs.py` checking it, and never a guess from a missing field: decoding
  stays tolerant.
- Never add a second copy of GPUI (GPUI Kit, `gpui-pre`, `gpui-ce`, crates.io `gpui`).
- Never retry a write automatically. Never log tokens, query text or row data.
- Size nested rounded surfaces with `ds::radius::around`/`within`, never by hand: concentric
  corners, and Zed's buttons are always `radius::BUTTON` (spec 002, Visual language).
- Keep a keystroke from drawing more than it changed (`docs/drawing.md`): no field inside a
  large view, large parts as cached views made with their tab, `notify` only for state the
  view draws, and a draw-count test for every costly view.

## Specs

Specs follow a lean Spec Kit shape; see `specs/README.md`. One numbered folder per
feature with a `plan.md`; add `validation.md` when the log grows long. Keep folders after they
land.

## Commits and pull requests

Conventional Commits: `type(scope): description`, for example `feat(type_table): keyset
paging`. One logical change per commit.
