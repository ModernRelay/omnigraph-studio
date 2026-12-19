# 001: Foundation

Status: in progress · 2026-10-11

## Problem

Studio needs a repository that builds one GPUI application on Zed's crates, with fixed pins, a
crate graph that keeps features apart, license and dependency rules that hold by construction,
CI on the platforms it ships to, and a way to sign and ship a macOS app. None of it exists yet.

## Principles

- I: only `graph_client` reaches the network; the engine is never linked.
- XI: Zed crates at one tag; one GPUI; GPL-3.0-or-later; forks keep notices.
- XII: every pin and claim below is checked against source.

## What exists today (checked)

- Zed `v1.23.2` is the newest stable release (2026-10-07), commit `c0199504b9cc`. Its
  `rust-toolchain.toml` pins Rust `1.98.1`.
- At that tag, `crates/ui/Cargo.toml` declares `GPL-3.0-or-later` and depends only on `gpui`,
  `component`, `theme`, `icons`, `menu`, `ui_macros`, `gpui_util` and small third-party
  crates. `theme` depends on `gpui`, `refineable`, `syntax_theme`, `collections` and serde.
- `crates/picker` depends on `project`, `workspace`, `db`, `language` and `settings`;
  `crates/workspace` depends on `client`, `project`, `db`, `remote`, `session`, `node_runtime`
  and more. These are forked, not depended on (docs/zed-pin.md).
- `theme::init(LoadThemes::JustBase, cx)` sets up the registry and default theme without
  settings (`crates/theme/src/theme.rs:119-145`). `ui` reads fonts and density through
  `theme::ThemeSettingsProvider`, registered with `theme::set_theme_settings_provider`
  (`crates/theme/src/theme_settings_provider.rs`).
- `gpui_platform::application()` returns a `gpui::Application`; the `font-kit` feature is
  required on macOS for text, `wayland` and `x11` select Linux backends
  (`crates/gpui_platform/Cargo.toml`, `src/gpui_platform.rs`).
- `http_client` (Apache-2.0) has no GPUI dependency and provides the `HttpClient` trait and a
  fake for tests; `reqwest_client` implements it.
- Zed's root `Cargo.toml` at the tag has a `[patch.crates-io]` table (tree-sitter-language,
  async-process, async-task, windows-capture, calloop, livekit, libwebrtc, notify, notify-types,
  webrtc-sys, scratch). Patches apply only in the workspace that declares them.
- Delta (`com.zed-industries.delta`, CLI 0.17.0) links a Zed commit that is not public and
  carries git checkouts of async-task, async-process, tree-sitter, font-kit and reqwest,
  consistent with it repeating Zed's patches.
- Omnigraph `v0.13.0`: `omnigraph-compiler` is MIT, edition 2024, "Zero Lance dependency"
  (`crates/omnigraph-compiler/Cargo.toml`). crates.io has `omnigraph-compiler` only up to 0.8.0.
- This machine had 7.1 GiB free when the repository was created, too little for a first build
  of Zed's GPUI crates; the first build is still to be done.

## Design

### Repository

```
LICENSE              GPL-3.0 text
AGENTS.md            agent map (CLAUDE.md links to it)
Cargo.toml           workspace, pins, patches, profiles
rust-toolchain.toml  1.100.0
deny.toml            licenses, one GPUI, allowed git sources
.specify/            constitution and plan template (Spec Kit layout)
specs/               one folder per feature
docs/                architecture, Zed pin, deferred engine changes
crates/              see docs/architecture.md for layers
assets/              keymaps, settings defaults, themes, icons, fonts (spec 002)
grammars/            tree-sitter-gq, tree-sitter-pg (spec 007)
script/              bundle-mac, bundle-linux, bundle-windows (later in this plan)
.github/workflows/   ci.yml now; release.yml with signing later
```

### Crate graph

As in `docs/architecture.md`. Every crate exists from the start with a short `lib.rs` that
states its responsibility, so the graph is visible before the code is.

### CI

`ci.yml` runs on macOS (Apple Silicon), Ubuntu and Windows (2025): `cargo fmt --check`,
`cargo clippy -D warnings` (with `--keep-going`, so one run reports every crate), `cargo test`
(with `--no-fail-fast`), and `cargo deny check`. On Windows git checks Zed out with long paths
through its own CLI. CI caches `~/.cargo/git` and `target/` keyed on `Cargo.lock`. A
`structure` job on Ubuntu runs `script/check-layers.py`, `script/check-design-tokens.py` and
`script/check-brand.py`, which refuses the product's name written other than Omnigraph in any
tracked text file but the unmodified upstream copies (the HTTP contract, the operator-config
schema, the agent skill's `upstream/`).

### Shipping (after 002)

- macOS: `script/bundle-mac` builds `Omnigraph Studio.app` (identifier
  `com.modernrelay.omnigraph-studio`, minimum macOS 12, since Zed `v1.27.0`) and a DMG in `target/bundle`. With
  `STUDIO_SIGN_IDENTITY` it signs the app and DMG with a Developer ID, the hardened runtime and
  a secure timestamp; with `STUDIO_NOTARY_PROFILE` it notarizes with `notarytool` and staples.
  Without them the app is signed ad hoc. Entitlements (`resources/macos/studio.entitlements`)
  are only the JIT pair Zed's wasmtime needs. Signing needs a ModernRelay Apple Developer
  account. The icon is the Modern Relay mark (from ModernRelay/brand) in white on a black
  macOS-shaped tile; `script/make-icon.py` draws it into `resources/macos/AppIcon.icns` and
  `resources/linux/omnigraph-studio.png`, which the bundle scripts install. A release build
  compiles GPUI's Metal shaders at build time (`--no-default-features` drops the
  `runtime-shaders` default) when Xcode's Metal compiler is present; with only the Command Line
  Tools they compile when Studio starts, as in a debug build.
- Linux: `script/bundle-linux` builds a tarball (`bin/`, a `.desktop` entry, `LICENSE`).
  A release runs on glibc 2.35 (Ubuntu 22.04, Debian 12) and later: it is built on Ubuntu 22.04,
  and the script refuses a binary that needs a newer glibc. AppImage later.
- Windows: `script/bundle-windows`, run in Git Bash, builds a zip (`omnigraph-studio.exe`,
  `LICENSE`, `THIRD-PARTY-NOTICES.md`) for Windows 10 1809 and later, the first Windows with Unix
  sockets, which the agent's tool socket used (`uds_windows`) until 2026-10-28. A release build opens no console
  window. The executable is not signed and has no icon yet; an Inno Setup installer is built beside the zip ([spec 027](../027-windows-installer/plan.md)). Settings live
  in `%APPDATA%\Omnigraph Studio`. `.gitattributes` checks text out with LF everywhere, so the
  files Studio embeds are the same bytes on every system. The agent panel says it is not
  available on Windows: its `omnigraph` wrapper is a shell script (spec 013).
- Every bundle carries `THIRD-PARTY-NOTICES.md` beside `LICENSE`: the licences of the fonts,
  icons and themes Studio embeds from Zed's assets, the themes Studio bundles itself
  (`assets/themes/LICENSES`: Vitesse Theme Refined and Vitesse, MIT), then every crate linked into the app on the
  three shipped targets. `script/generate-licenses` writes it with cargo-about 0.9.2, accepting
  the licences `deny.toml` allows; a crate whose licence cannot be read fails the run
  (`script/licenses/about.toml` clarifies `language_core`, which declares none). A release
  bundle needs it; a debug bundle has it when cargo-about is installed. CI's `deny` job
  generates it on every change.
- CI bundles the debug build on all three systems so the scripts keep working.
- Releases: pushing a tag `v<version>` that names the workspace version runs
  `.github/workflows/release.yml`. It bundles release builds for macOS (Apple silicon), Linux
  (x86_64 and arm64) and Windows (x86_64) and publishes a GitHub Release with the files, `SHA256SUMS` and install
  notes; 0.x releases are marked pre-release. The macOS build is signed and notarized when the
  workflow's Apple secrets are set, and signed ad hoc otherwise. Run by hand
  (`workflow_dispatch`), the workflow builds the same files and publishes nothing, to check a
  release before it is tagged.
- Homebrew cask in a ModernRelay tap. Updates: [spec 017](../017-auto-update/plan.md).

### Spikes that gate the MVP

| Spike | Goal | Passes when |
|---|---|---|
| S0 First build | `cargo run -p studio` opens a window with Zed's `ui` and `theme` | Builds on macOS and Linux; record clean build time, `target/` size and binary size |
| S1 Table | Zed's `ui` table with a forked CSV-preview engine, on a type with 1M nodes, staged edits | Frame p95 < 8 ms while scrolling; a page within 150 ms of scroll stop; 20 edits publish as one commit; < 400 MB |
| S2 Canvas | Custom `canvas` at 1k, 10k and 50k nodes, layout off the main thread | Pan and zoom p95 < 16 ms at 10k nodes and 30k edges; hover pick < 1 ms; 1k layout settles < 1 s |
| S4 Editor | Zed's `editor` with no project as the `.gq` editor, compiler-backed providers; a two-entity diff in a multibuffer | Diagnostics < 100 ms after typing stops on a 500-line file; build time and binary size recorded. If either is unacceptable, write Studio's own editor, as Delta did |
| S6 DAG and diff | Commit-graph lanes re-specified from Zed's property tests; per-type property diff | Property tests pass on 10k random DAGs; a 5,000-change commit opens < 300 ms |
| S7 Upgrade drill | Move the spikes to the next Zed tag | Breaks and hours recorded below |

## Decisions

| Decision | Rejected alternatives | Why |
|---|---|---|
| Zed crates from git at one release tag | GPUI Kit on `gpui-pre`; `gpui-ce`; crates.io `gpui` 0.2.2 | GPL accepted (2026-10-11), so Zed's `ui` and `theme` are usable; GPUI Kit is built on a different GPUI copy and cannot share a window with them; crates.io `gpui` is a year old |
| Release tag, not main | Tracking main | Main changes daily; tags are what Zed ships |
| Separate repository | A workspace inside Omnigraph's repo | Omnigraph's `deny.toml` forbids git dependencies, pins Rust 1.97.1, and its CLI binary is already 227 MB; Studio needs its own release line and signing |
| `omnigraph-compiler` by git tag | crates.io | crates.io stops at 0.8.0 |
| Every planned crate created now as a stub | Create crates when needed | The layer rules are visible and enforced from the first commit |

## Deferred

- A signed Windows executable and its icon (the installer: [spec 027](../027-windows-installer/plan.md)).
- Auto-update, until there is a first signed release ([spec 017](../017-auto-update/plan.md)).
- Engine change E19 (publish `omnigraph-compiler` to crates.io again), [spec 012](../012-omnigraph-engine-changes/plan.md). Until then the
  compiler is a git dependency on the tag of Studio's oldest supported server,
  `edge-20261020-7fd9cc9` since 2026-10-20 (`edge-20261018-0a62bb7` and `edge-20261017-d883c49`
  before). It moves with that server, so the query editor checks text by the rules the server it
  targets applies: `T27`, `T59` and exact `@range` bounds came with the bump to `0a62bb7`, and
  `from commit "<id>"` in `branch create` (GQ 2.3) with this one. Schemas the server
  holds are read with its compatibility parser for accepted contracts, so a graph admitted
  before a rule tightened still opens.

## Validation log

| Date | Claim | Check | Result |
|---|---|---|---|
| 2026-10-17 | A Mac builds and runs Studio with CMake and the Command Line Tools, without Xcode | `cargo build` on macOS 27.0.1 (Apple silicon) with the Command Line Tools only (`xcrun -sdk macosx --find metal` finds nothing), first without CMake, then with CMake 4.4.4 on `PATH`; the `snapshot` example opening Person on `script/dev-server` (Omnigraph 0.14.0) | Without CMake the build stopped in `wasmtime-c-api-impl`'s build script, "failed to spawn `cmake`": Zed v1.23.2 `crates/language/Cargo.toml` turns on tree-sitter's `wasm` feature, and Zed's `docs/src/development/macos.md` lists CMake for it. CI runners have CMake, so CI never showed it. With CMake: built, `target/` 8.5 GB; the snapshot drew the Person table (200 rows, footer "contract 0.13") with its shaders compiled at launch |
| 2026-10-16 | Studio builds, tests and bundles on Windows | CI on `windows-2025` for PR #1: `cargo clippy --workspace --all-targets --keep-going -D warnings`, `cargo test --workspace --no-fail-fast`, `script/bundle-windows --debug` | All pass, the GPUI headless tests (`keymaps`, `settings_apply`) and the tool socket's tests among them; the zip `omnigraph-studio-0.2.0-windows-x86_64.zip` was written. Three fixes on the way: a test module's import unused on Windows, `Async` refusing `uds_windows` streams (the halves are `Unblock` now), and CRLF checkouts plus `\` separators in the skill test |
| 2026-10-11 | Newest stable Zed is v1.23.2 | `gh api repos/zed-industries/zed/releases` | v1.23.2, 2026-10-07; v1.24.1-pre is a prerelease |
| 2026-10-11 | Zed toolchain at the tag | `git show v1.23.2:rust-toolchain.toml` | `1.98.1` |
| 2026-10-11 | `ui` license and dependencies | `git show v1.23.2:crates/ui/Cargo.toml` | GPL-3.0-or-later; gpui, component, theme, icons, menu, ui_macros, gpui_util + third party |
| 2026-10-11 | `picker` and `workspace` are heavy | `git show v1.23.2:crates/{picker,workspace}/Cargo.toml` | picker → project, workspace, db, language; workspace → client, project, db, remote, session, … |
| 2026-10-11 | Theme starts without settings | `crates/theme/src/theme.rs`, `theme_settings_provider.rs` at the tag | `init(LoadThemes::JustBase, cx)`; provider trait + setter exported at crate root |
| 2026-10-11 | `ui::prelude` exports what the first window uses | `crates/ui/src/prelude.rs` at the tag | `v_flex`, `Label`, `LabelCommon`, `LabelSize`, `Color`, `Headline`, `ActiveTheme`, GPUI prelude |
| 2026-10-11 | `http_client` is GPUI-free | `crates/http_client/Cargo.toml` at the tag | anyhow, futures, http, serde, url, …; no gpui; Apache-2.0 |
| 2026-10-11 | Zed's git sources | grep `git =` in Zed's root and platform manifests at the tag | Recorded in `deny.toml` `allow-git` |
| 2026-10-11 | `omnigraph-compiler` at v0.13.0 | `git show v0.13.0:crates/omnigraph-compiler/Cargo.toml` (Omnigraph repo) | MIT, edition 2024, no Lance |
| 2026-10-11 | Workspace manifests are valid | `cargo metadata --no-deps --offline` | 17 members read |
| 2026-10-11 | Crate layers hold | `python3 script/check-layers.py` | `layers ok: 17 crates` |
| 2026-10-11 | Assets parse | JSON parse of `assets/**/*.json` | Keymaps and default settings valid |
| 2026-10-12 | `script/bundle-mac` produces a valid app and DMG | `script/bundle-mac --debug`; `codesign -dv`, `codesign -d --entitlements -`, `hdiutil verify` | App bundle (arm64), ad hoc signature valid and satisfying its designated requirement, two entitlements, DMG checksum valid (113 MB from the debug build). Developer ID signing and notarization not exercised: no identity on this machine |
| 2026-10-11 | First build | not run | Pending: 5.8 GiB free on the machine; run S0 with ≥ 25 GiB free |
| 2026-10-12 | S0 first build: clean build time, `target/` size, binary size | `cargo clean`, then `RUSTC_WRAPPER= cargo build --locked -p studio --bin omnigraph-studio` and the same with `--release` (no sccache); Apple M5 Pro, 18 cores, 48 GB, rustc 1.98.1 | Debug: 152 s, `target/` 7.6 GB, binary 472 MB. Release (thin LTO, one codegen unit, limited debug info, unstripped): 615 s, `target/release` 6.9 GB, binary 114 MB. With the sccache wrapper in `~/.cargo/config.toml` a warm-cache clean debug build took 53 s. Builds on macOS; Linux is left to CI |
| 2026-10-20 | `script/dev-server` refuses a server of another contract, not only a CLI | the script on a scratch data directory and port (`STUDIO_DEV_DATA`, `STUDIO_DEV_BIND=127.0.0.1:18787`): once with `OMNIGRAPH_SERVER_BIN` naming a stand-in that answers `/readyz` and `/healthz` with `omnigraph-http-api: 0.13`, once with `omnigraph-server` `0.14.0-edge+7fd9cc9` | The stand-in: "dev-server needs an omnigraph-server that speaks HTTP contract 0.14 (edge-20261020-7fd9cc9 or later); … answers contract 0.13 at http://127.0.0.1:18787/healthz (set OMNIGRAPH_SERVER_BIN)", exit 1, the server stopped by the script's trap. The edge server: "Serving http://127.0.0.1:18787 …", `/healthz` answering `0.14`; stopped after |
| 2026-10-21 | `script/dev-server` says a server exited, or the address is taken, rather than that it answers no contract | the script on scratch data directories and ports: `OMNIGRAPH_SERVER_BIN=/usr/bin/false` at `127.0.0.1:18791`; `127.0.0.1:18792` with `python3 -m http.server` already answering there; `omnigraph-server` `0.14.0-edge+7fd9cc9` at `127.0.0.1:18793` | The first: "dev-server: /usr/bin/false exited (status 1) before it served http://127.0.0.1:18791; its output is above (is the address in use?)", exit 1, at once rather than after 30 s; the second: "dev-server: something already answers at http://127.0.0.1:18792; stop it, or set STUDIO_DEV_BIND to another address", exit 1, before a server started; the edge server: "Serving http://127.0.0.1:18793 …", stopped after by the script's trap. Before, a server that exited was asked for its contract until the readiness wait ran out, then reported as one that "answers no contract", and one on a taken address as whatever answered there |
| 2026-10-22 | `script/dev` runs Studio on a dev server it starts and stops; `script/dev-server` seeds whatever `~/.omnigraph/config.yaml` holds | `script/dev-server --reset` with Omnigraph `0.14.0-edge+7fd9cc9` while `~/.omnigraph/config.yaml` held the `version: 1` operator format of later edge builds (`7fff9df`), before and after the CLI got a home of its own; `script/dev` with that build on scratch data and ports, once with the real `cargo`, then with a stand-in `cargo` that sleeps: on fresh data, interrupted by SIGINT to its process group, with a server already answering, and with `OMNIGRAPH_SERVER_BIN=/usr/bin/false` | Before: the first `cluster apply` stopped, "legacy operator routing is removed; run `omnigraph target import`". After: seeded and "Serving …". `script/dev` built and opened Studio once "Serving" appeared (Company's table, 25 rows, footer "contract 0.14"); the stand-in's exit stopped the server (exit 0, address free); SIGINT exited 130 with the server stopped; a running server was used and left running; the failed start printed dev-server's "/usr/bin/false exited (status 1) …" and exited 1 without starting Studio. Separately, the newer `7fff9df` CLI refuses the `target_config_version: 1` file the seed loads write, so dev-server needs `7fd9cc9` |
| 2026-10-22 | A signal stops `script/dev-server` with its own status, not a report of a server that exited | the script on a scratch data directory and port with Omnigraph `0.14.0-edge+7fd9cc9`: SIGTERM, and SIGINT to its process group, while it waited for a stand-in server that never answers `/readyz`; SIGTERM after "Serving …" with the real server; `script/dev` again on fresh data, interrupted, with a server already answering, and with a failed start | Before (trap on `EXIT INT TERM`, so the script carried on after the trap): SIGTERM printed "… stuck-server exited (status 143) before it served … (is the address in use?)" and every case exited 1. After (cleanup on `EXIT` only, which bash runs on a fatal signal): exit 143, 130 and 143 at once, no message, the server stopped and the CLI's home removed. `script/dev`: unchanged, exit 0, 130, the running server left up, 1 |
| 2026-10-22 | The product's name is written Omnigraph in every tracked file but the upstream copies, and CI refuses another form | `script/check-brand.py` before and after replacing the capital-G form in 81 files (redone on 2026-10-26 main, after the PR's base had moved); the script in a scratch repository holding each wrong form (capital G, a space, a hyphen before either case), the right ones (`Omnigraph`, `omnigraph`, `OMNIGRAPH_HOME`), a file under each upstream path, a symlink and a binary file; `cargo fmt --all --check` and `cargo test --workspace --no-fail-fast` after | Before: 413 misspellings. After: "brand ok: 337 files", the upstream copies unchanged. The scratch repository: exactly the four wrong lines, exit 1. fmt clean (both spellings are nine letters, so nothing reflowed); tests and clippy clean on the rename's tree |

## Upgrade drills

| Date | From → to | Breaks | Time | What it took |
|---|---|---|---|---|
| 2026-10-29 | `v1.23.2` → `v1.26.2` (`c4273271`), Rust 1.98.1 at both | 4 compile errors, all the scroll event's rename; 1 stale profile entry | About 2 hours, most of it the first build | Zed's 20 entries and its patches (`async-task` from Zed's fork, `calloop` at a rev, `khronos-egl` added); `deny.toml` allows `zed-industries/async-task`, `khronos-egl`, `oo7` and `gfx-rs/wgpu`, and no longer `smol-rs/async-task` or `proptest-rs/proptest`. `wgpu` 30 needed the lock's wasm-bindgen family and `cfg_aliases` moved together, one `cargo update` over all of them; `zstd` 0.11 left the graph. `ScrollWheelEvent` is `ScrollEvent`, `PlatformInput::ScrollWheel` is `Scroll` and `on_scroll_wheel` is `on_scroll` (10 sites, 4 files; the two simulated wheels give their `source`); `util_macros` left Zed, so its `[profile.dev.package]` entry matched nothing. Copied files compared: `context_menu` adds only a `spacing` option for `ListItem` rows, which `menu.rs` draws as `MenuRow`; `pane` only the rename; `data_table`, `pane_group`, `command_palette` and `action_completion_provider` unchanged; `git_graph`'s lane assignment unchanged. Checked: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (1,071 passed), the layer, design-token, brand and release-file scripts, `cargo deny check` (all ok). `type_table`'s frame instrument (200 rows, 20 columns, the grid cached) went from 9.72, 9.64 and 9.61 ms a frame to 9.53, 9.60 and 9.50 |
| 2026-11-10 | `v1.26.2` → `v1.27.0` (`c84af5b9`), Rust 1.98.1 at both | 10 compile errors at 10 sites in 8 files, from four API changes; 1 `links` conflict | About an hour, on a Linux box with no GPU and no Mac | Zed's 20 entries (17 in the workspace, 3 in `query_editor`) and the `tree-sitter-language` patch at Zed's new tree-sitter revision (`803c6eba`), which `query_editor` and both grammars' dev-dependencies must share (one `links = "tree-sitter"` in the graph); Zed's other patch changes (`crash-context`, `scratch`) are not reached. The lock drops `cocoa`, `objc`, `metal` and 14 other crates as GPUI moves to `objc2`, moves `taffy` from 0.13 to 0.15 and adds `objc2-uniform-type-identifiers`; `deny.toml`'s `allow-git` needs no change. `KeyContext::new_with_defaults` takes the host OS (`cx.platform_info().os`; 3 sites and `ds::search_key_context`, which now takes `cx`), `Modifiers::secondary` takes `cx` (2 sites), `Keystroke::parse` takes a `'static` string (`parse_with_os` in the snapshot example), and tree-sitter's `QueryMatch::captures` is a method (3 grammar tests). GPUI now requires macOS 12 (Metal shaders built for 12.0, `iconForContentType`): `LSMinimumSystemVersion` 12.0 and `MACOSX_DEPLOYMENT_TARGET` 12.0, as Zed. Copied files compared: `context_menu` rewrote submenu placement (each submenu drawn from its trigger row, deferred by depth, a padded hover zone), carried into `menu.rs` with Zed's new test; `pane` adds navigation-history pruning and item moves, which Studio's own panes do not need; `git_graph`'s lane assignment unchanged; `data_table`, `command_palette` and `action_completion_provider` unchanged. Checked on Linux: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (1,310 passed; 5 failed for the box, not the bump: two symlink tests, as gVisor follows a link opened `O_NOFOLLOW`, two read-only-folder tests, run as root, and one `/proc` memory read), the layer, design-token, brand and release-file scripts, `cargo deny check`, and offscreen snapshots through lavapipe of the table, its filter picker with a submenu and a nested submenu, and the query editor. Not done: anything on macOS, and `type_table`'s frame instrument, which needs a GPU |
| 2026-12-10 | `v1.27.0` → `v1.32.0` (`53049128`), Rust 1.98.1 → 1.100.0 | 4 compile errors at 4 sites in 4 files, from two API changes, and 1 deprecation; 2 test failures, one of them a real bug the new toolchain exposed | About 2 hours, on a Linux box with no GPU and no Mac | Zed's 20 entries, its patches (`tree-sitter-language` at `cf5d3a63`, which `query_editor` and both grammars share; `async-task` now from `smol-rs/async-task` at `41fd3359`), and `deny.toml`'s `allow-git` (`smol-rs/async-task` in, `zed-industries/async-task.git` and `zed-industries/async-tar` out). `Cargo.lock` started from Zed's own at the tag, with every package Studio's lock held at a newer version taken back up to it (55; the wasmtime 48.0.11 family, url, serde_json, zstd and others, which `cargo deny` otherwise refuses for RUSTSEC-2026-0194 and twenty more). A plain `cargo update` resolves too but takes crates newer than Zed's lock, which breaks Zed's own (`rust-embed` 8.14, `yawc` 0.4.4 seen on Zed v1.33.0-pre). GPUI implements `IntoElement` for every `Element` (Zed #64864), so Studio's three hand-written impls go (`CellText`, `OverlaySlotElement`, `Tags`); `Window::paint_layer` takes no bounds (the bounds only chose whether to push a layer, never clipped; `graph_canvas/src/paint.rs`); Rust 1.100 deprecates `AtomicUsize::fetch_update` for `try_update` (one test). Zed dropped its `database_zap` icon, so its Nucleo row and drawing go. Rust 1.100's Cargo puts test binaries in `build/<crate>/<hash>/out/` rather than `deps/`, which `studio_settings::is_test_binary` did not know: a test run took the person's data directory (`~/.config/omnigraph-studio`, found by `a_build_directory_binary_is_a_development_run_and_a_bundle_is_not`, and removed); it now knows both layouts. Copied files compared: `context_menu` stays at v1.27.0 (Zed's later changes add submenus that hold a view, custom triggers and persistent refresh, and fix a bug those brought); `pane` and `pane_group` change only for project files and multibuffers; `command_palette` only Zed's fuzzy options; `git_graph`'s lane assignment, `data_table`, `action_completion_provider`, the title bar's drawings and `bench_metrics` unchanged. Checked on Linux: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (1,664 passed; 2 failed for the box, the read-only-folder tests run as root, which pass as `nobody`), the layer, design-token, brand, pins, compat-docs and release-file scripts, `cargo deny check`, and offscreen snapshots through lavapipe before and after of the table, the map, a node's canvas, the query editor and the palette: the same pixels but the memory figure, and the table's scrollbar thumb, which now hides after its delay within the snapshot's 1.5 s wait as it does in a window (shown at both with a wait of 1 s or less). Rechecked with `script/snapshot-set` (#214, lavapipe, Omnigraph v0.18.1): every view's shadow and border edges also differ, by at most 3 of 255 in a channel (person table 4,744 pixels, filter picker 10,650, Open dialog 14,312), too little to see. Allocations per frame fell by 35 to 45% (table 4,050 → 2,609, canvas 2,502 → 1,402). Not done: anything on macOS or Windows |
| 2026-12-11 | `v1.32.0` → `v1.33.0-pre` (`87d09998`), GPUI from zed-industries/gpui at `72729192`, Rust 1.100.0 at both | 13 compile errors at 13 sites in 5 files, from two API changes; 1 test failure from the first, and the race behind it in 4 more places | About 3 hours, on a Linux box with no GPU and no Mac | A pre-release, agreed because v1.33.0 is the first Zed that takes GPUI from GPUI's own repository; re-pin at v1.33.0 stable. Zed's 20 entries at the tag, except `gpui`, `gpui_platform` and `http_client`, which now come from zed-industries/gpui at the revision Zed's `Cargo.toml` names (`72729192`, 31 commits before GPUI's crates.io `v0.3.0`, still 0.2.2): one `gpui` in `Cargo.lock`, none in `cargo tree -d`. Patches: Zed dropped `async-task`, so Studio does; `calloop` and `khronos-egl` stay, at Zed's revisions, which are also the fixes GPUI's README offers apps; `windows-capture` and `wasm_thread` are not reached. `deny.toml`'s `allow-git` gains zed-industries/gpui and loses `smol-rs/async-task`, `zed-industries/oo7` and `gfx-rs/wgpu` (both now from crates.io); `flake.nix` restores the repository layout for GPUI's checkout too (`gpui_apple`'s build script reads `../gpui` on macOS; not built here: no Nix). `Cargo.lock` started from Zed's at the tag, taking Studio's version wherever it was newer in the same semver line: a first pass that took Zed's everywhere downgraded 52 crates (wasmtime 48.0.11 → 48.0.9, serde_json, zstd, quinn and others) and `cargo deny` refused 25 advisories. After: no crate older than on main, `rust-embed` 8.11.0 and `yawc` 0.4.2 as Zed locks them, and 9 new duplicate pairs, each one Zed's own lock has (`sha2` 0.11 through Zed's mermaid renderer, `zbus` 6, `socket2` 0.5, …). `App::open_window` now returns a task and opens the window on a later turn (12 sites: 10 in `studio`, 2 tests in `menu.rs`). Where a site found a window or opened one (a link, a message, About), a second request in the same turn opened a second window: `about_shows_one_window_however_often_it_is_asked` failed, and two links in one open-URL event would each have opened a window. `Restoring` became `WindowsOpening`: every place that chooses a window waits while one is opening and chooses once it is open (`when_windows_open`), and start, link and About windows are opened through `after_opening`, which logs a window that does not open; a new test sends three links at once. Codex's review found two holes in it (2026-12-14): the list's Open in a new window did not wait or say it was opening, so a second Open or the graph's link before it opened gave the graph a second window and a second session under its key; and the start opened its windows empty and gave them their graphs once all had opened, so a window showed "No graph open" for a turn. `studio::graph_windows` is now the one place a graph gets a window and a session, finding a window being opened with it by the graph's key, and the start builds each window with its graphs (spec 002, Corrections; spec 053, Correction 35); `WindowsOpening` counts the windows opening rather than holding one flag. `Language::with_highlights_query` and its siblings are test-only, so `query_editor` builds its languages with `with_queries`. Copied files compared: `context_menu` stays at v1.27.0 (v1.33.0-pre adds a parent key context, and ports the two tests Studio also carries, as here); `pane` only multibuffer close options; the Windows title bar's button height only; `command_palette`, `data_table`, `pane_group`, `action_completion_provider` and `git_graph`'s lane assignment unchanged; `bench_metrics` moved to GPUI's repository unchanged. `script/check-zed-pin.py` now also checks the GPUI revision: one full `rev` across manifests and no patch of that repository, every crate `Cargo.lock` takes from it at that revision, Zed's crates depending on them, and, where Cargo has checked Zed out, Zed's own `Cargo.toml` and `rust-toolchain.toml`; it failed on GPUI's `v0.3.0` commit in one entry, in all three with the lock stale, and with the lock resolved (two `gpui`), with and without Zed's checkout, and passed on the branch. Checked on Linux: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` on #215 (1,665 passed, 4 ignored; 2 failed for the box, the read-only-folder tests run as root, which pass as `nobody`), `studio_bench`'s benchmarks once each (`cargo test -p studio_bench --benches`), `script/check-bench-features`, `cargo check --target wasm32-unknown-unknown` of the WASM crates, every script under `script/` that CI runs, `cargo deny check`, `script/generate-licenses`, and `script/snapshot-set` before and after (lavapipe, Omnigraph v0.18.1, one data directory): 9 of 10 views the same pixels, `query-editor` differing only in the query's time (47 ms, 46 ms); frame times and allocations within run-to-run noise. Not done: anything on macOS or Windows (CI), the Nix build |
| 2026-12-19 | `v1.33.0-pre` → `v1.33.0` (`3b41dc26`), GPUI at `72729192` and Rust 1.100.0 at both | None: no compile error, no test failure, no view drawn differently | About half an hour, on a Mac (M5 Max, macOS 27.0.1) with a warm build of the old pin | The stable release of the pre-release pin, out on 2026-12-16 and the newest stable (v1.34.0-pre is the next pre-release, not taken). Zed changed 13 files between the tags, in 5 commits. Three reach Studio's build: its `Cargo.toml` moves tree-sitter from `cf5d3a63` to `80e2aa24`, in `[workspace.dependencies]` and in the `tree-sitter-language` patch (Zed #68294: an incremental reparse could abort after tree-sitter reused a node in another node's parse state; 50 tree-sitter commits, the parser ABI still 15), its `Cargo.lock` follows, and `crates/zed/RELEASE_CHANNEL` says `stable` for `preview`. `release_channel` compiles that file in, where `settings` reads it for the overrides a channel has (Zed's defaults hold none for either) and `db` for the folder of a database Studio never opens; Studio sets its own channel (`studio_theme::init_settings_store`), so nothing changes. The rest is a test in `language`, crates Studio does not build (`agent_ui`, `language_models`, `open_ai`) and Zed's docs. Zed's `Cargo.toml` names the same GPUI revision for `gpui`, `gpui_platform` and `http_client`, with no `package` names yet, and its `rust-toolchain.toml` the same channel. Moved: Zed's 17 entries (14 in the workspace, 3 in `query_editor`) and tree-sitter's revision in the four places that name it (the patch, `query_editor`, both grammars' tests). Patches: Studio's six equal Zed's; of Zed's other five, `livekit`, `libwebrtc`, `webrtc-sys` and `crash-context` are not in Studio's graph and `windows-capture` stays the unbuilt crates.io entry (docs/zed-pin.md). `Cargo.lock`: of the 1,053 crates it shares with Zed's lock at the tag in one semver line, 964 are at Zed's version, 52 at Studio's newer one (the wasmtime 48.0.12 family of #243 among them) and 36 at the same git revision. Against `main` it moves Zed's 91 crates to the tag, `tree-sitter` and `tree-sitter-language` to the revision, and `wasmtime-c-api-impl` and `wasmtime-internal-c-api-macros` from 48.0.9 to 48.0.10, Zed's version, which the new tree-sitter requires (Cargo alone took 48.0.12, newer than Zed's lock); no other version and no dependency edge moves, no crate is older than on `main`, and `cargo tree -d` lists no `gpui` and the duplicates `main` has. A lock started from Zed's own file and raised to Studio's 52 newer versions (and `tar`, which only Studio locks, as on `main`) holds the same versions less `socket2` 0.5.10, and for 9 crates chooses another `windows-sys` or `socket2` among those locked; `cargo update --precise` on `main`'s lock moved six such `windows-sys` choices too, which only a Windows build links. So the two crates' version and checksum were set in the lock by hand, and Cargo leaves the file as it is (`cargo metadata`, with and without `--locked`). `deny.toml` is unchanged: every `allow-git` entry is still matched, and `cargo deny check` passes with the warnings `main` has, four of them ignored advisories nothing matches any more (RUSTSEC-2023-0071, -2025-0052, -2026-0206, -2026-0441), left for a change of their own. `script/check-zed-pin.py` passes against Zed's own `Cargo.toml` at the tag. Copied files: every source is byte for byte the same at both tags (`context_menu`, the two title-bar platforms, `git_graph`, `pane`, `pane_group`, `action_completion_provider`, `data_table`, `command_palette`; `bench_metrics` is GPUI's, at the same revision), so the headers record v1.33.0 and nothing is ported. Checked on macOS: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (1,820 passed, 4 ignored), `type_table` single-threaded (423 passed), `cargo deny check`, `script/generate-licenses`, `cargo check --target wasm32-unknown-unknown` of the WASM crates, every script under `script/` that CI's `structure` job runs, `script/check-bench-features`, and `script/snapshot-set` before and after (Metal, Omnigraph v0.18.1, one server and data directory), each pin drawn twice: 8 of 10 views the same bytes in every set. `query-editor` differs in the query's time alone, where the toolbar and the status bar show it (47 ms before; 53 and 49 ms after). `filter-picker` was the same in three sets and differed in the fourth by the value field's caret, 4 by 36 pixels, shown or hidden as its blink falls: six more draws of the view on each pin gave both pictures on both, each the same bytes on either pin, so the set's two runs of one build can differ there too. Allocations per frame are equal in every view. Not done: Linux and Windows (CI), the bundle (it signs with this Mac's identity), the Nix build |

## Corrections

- 2026-10-13 · The first v0.1.0 release (built from `f7f4ba6`) published three defects, and
  was deleted with no downloads. Its Linux builds needed glibc 2.39 (built on Ubuntu 24.04;
  `pidfd_spawnp` and `pidfd_getpid` are versioned `GLIBC_2.39` and not weak), so they would not
  start on Ubuntu 22.04 or Debian 12. Its macOS build kept the `runtime-shaders` default, though
  the comment on the feature said releases drop it. No download carried notices for the
  third-party licences. Each is now handled in the bundle scripts and the workflow, as above.
