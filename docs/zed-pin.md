# The Zed pin

Studio depends on Zed's crates from git, all at one release tag (constitution XI). Zed's crates
are not published to crates.io, and Zed's main branch changes daily, so the pin moves only on
purpose.

**Current pin:** `v1.32.0` (commit `53049128656d3c46bf910399794d78b2ae83c10e`, released
2026-12-09). Rust `1.100.0`, Zed's toolchain at that tag. GPUI requires macOS 12 or later (from
Zed v1.27.0), which `script/bundle-mac` declares and `.cargo/config.toml` links for.

## What Studio takes from Zed

| Treatment | Crates | License |
|---|---|---|
| Depend | `gpui`, `gpui_platform`, `gpui_tokio`, `refineable`, `sum_tree`, `collections`, `util`, `http_client`, `reqwest_client` | Apache-2.0 |
| Depend, at the revision and features Zed's workspace pins | `reqwest` (`zed-reqwest`, Zed's fork) | MIT or Apache-2.0 |
| Depend | `ui`, `theme`, `component`, `icons`, `menu` | GPL-3.0-or-later |
| Depend (spike S4 passed) | `editor`, `multi_buffer`, `language`, `settings`, `theme_settings`, `release_channel`, `assets` | GPL-3.0-or-later |
| Fork and trim into Studio crates | `workspace`, `picker`, `command_palette`, `settings_ui`, `tabular_data_preview`, `git_ui` (commit graph), `markdown` | GPL-3.0-or-later |

`ui` depends only on `gpui`, `component`, `theme`, `icons`, `menu` and small helper crates.
`picker`, `workspace`, `command_palette` and `markdown` depend on Zed's project, client,
database or language crates, which is why they are forked rather than depended on. Delta, Zed's
own second app, makes the same cut: it links `gpui`, `ui`, `theme` and `component` and ships
its own editor, picker, panes and settings.

GPUI alone is published to crates.io: `gpui` 0.2 from Zed's repository since 2025-10, and from
0.3.0 (2026-12-09) from its own, [zed-industries/gpui](https://github.com/zed-industries/gpui).
Studio does not take it from there. Zed's `ui`, `editor`, `theme` and the rest are built on the
`gpui` Zed's own workspace names, so Studio takes GPUI from the same Zed tag: a crates.io `gpui`
beside them would be a second GPUI in the build, with its own `App` and `Window` types. Up to Zed
v1.32.0 that `gpui` is `crates/gpui` in Zed's repository. From v1.33.0 (a pre-release on
2026-12-09), Zed takes it from zed-industries/gpui at a git revision, which is then the revision
Studio's pin uses too.

## Starting Zed's settings and theme

Zed's `editor` reads Zed's settings store and `theme_settings`, so Studio runs Zed's own
bootstrap in `studio::init`, in this order:

1. `studio_theme::init_settings_store`: the release channel and the settings store with Zed's
   defaults.
2. `studio_settings::init`: Studio's `settings.json`, whose theme and font keys go into the
   store as Zed user settings.
3. `studio_theme::init_themes`: the bundled themes and fonts; `theme_settings::init` selects
   the first theme from the store.

The order matters. GPUI's launch callback (`Application::run`) and
`HeadlessAppContext::update` run without flushing effects, and `theme_settings` reacts to later
store changes through a global observer that becomes active only when effects flush. A store
change made during launch is therefore never seen, and the first theme must already be in the
store when `theme_settings::init` runs, as in Zed's `main`. Changes after launch arrive in
flushed updates (input handlers, `AsyncApp::update`) and reach the observer.
`crates/studio/tests/settings_apply.rs` guards both paths.

## Bumping the pin

1. Pick the newest stable tag (`gh api repos/zed-industries/zed/releases`, not a `-pre`).
2. Update every Zed entry to the new tag (`[workspace.dependencies]`, and the crates that name
   Zed themselves, such as `query_editor`), and the statements of the pin: AGENTS.md's table,
   "Current pin" above with the commit, and `rust-toolchain.toml`'s comment.
   `script/check-zed-pin.py` (CI's `structure` job) lists any left behind, and fails when
   `Cargo.lock` holds more than one `gpui`.
3. Copy Zed's `[patch.crates-io]` entries that Studio's graph reaches into Studio's
   `Cargo.toml`, and Zed's `rust-toolchain.toml` channel into Studio's. Patches do not carry
   over from a dependency's workspace.
4. Check `deny.toml`'s `allow-git` list against Zed's git dependencies at the new tag.
5. For every forked file, compare it with its source at the new tag and record the new commit
   in its header, or note why it stays behind.
6. Build and test on macOS and Linux. Draw `script/snapshot-set` on the old pin and on the new
   one and compare them (`script/snapshot-set --compare`, docs/development.md). Record the
   number of breaks and the hours spent in `specs/001-foundation/plan.md` under "Upgrade drills".

Bump about once a month, or sooner for a fix Studio needs.
