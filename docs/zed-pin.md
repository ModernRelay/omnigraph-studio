# The Zed pin

Studio depends on Zed's crates from git, all at one release tag, and on GPUI at the revision
that tag pins (constitution XI). Zed's crates are not published to crates.io, and Zed's main
branch changes daily, so the pin moves only on purpose.

**Current pin:** `v1.33.0` (commit `3b41dc26161f439597e42a189131869c46775d8c`, the stable release
of 2026-12-16), with GPUI from zed-industries/gpui at revision
`72729192efec27c9f1072f5fba3c272dc38ee2fa` (2026-12-09, GPUI 0.2.2), the one Zed's `Cargo.toml`
names at that tag. Rust `1.100.0`, Zed's toolchain at that tag. GPUI requires macOS 12 or later
(from Zed v1.27.0), which `script/bundle-mac` declares and `.cargo/config.toml` links for.

v1.33.0 is the first Zed release that takes GPUI from GPUI's own repository. Studio moved with it
ahead of the stable release, to the pre-release `v1.33.0-pre` (`87d09998`, 2026-12-09), and from
there to `v1.33.0` once it was out. The stable tag names the same GPUI revision and toolchain as
the pre-release, and a later tree-sitter revision (`80e2aa24` for `cf5d3a63`, for a crash in
incremental parsing, Zed #68294), which Studio names in four places: the `tree-sitter-language`
patch, `query_editor` and both grammars.

## What Studio takes from Zed

| Treatment | Crates | License |
|---|---|---|
| Depend, from zed-industries/gpui at the revision Zed's tag pins | `gpui`, `gpui_platform`, `http_client` (and, through Zed's crates, `refineable`, `sum_tree`, `gpui_util`, `gpui_shared_string`, `gpui_macros` and the platform crates) | Apache-2.0 |
| Depend | `gpui_tokio`, `collections`, `util`, `reqwest_client` | Apache-2.0 |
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
Studio does not take it from crates.io. Zed's `ui`, `editor`, `theme` and the rest are built on
the `gpui` Zed's own workspace names, so Studio takes GPUI as Zed's tag does: a crates.io `gpui`
beside them would be a second GPUI in the build, with its own `App` and `Window` types. Up to Zed
v1.32.0 that `gpui` is `crates/gpui` in Zed's repository. From v1.33.0, Zed takes it from
zed-industries/gpui at a git revision, and so does Studio, at the same revision: a different one
would be a second copy of every GPUI crate. Zed's revision `72729192` is 31 commits before GPUI's
`v0.3.0` tag, the release published to crates.io.

### GPUI's patches

GPUI's repository applies no `[patch.crates-io]` to the apps that depend on it, since Cargo
ignores a dependency's patches. Its README lists the fixes an app may add itself ("Optional
Dependency Patches"). Studio keeps two, both also in Zed's `Cargo.toml` at the tag at the same
revisions:

- `calloop` (zed-industries/calloop `3759371f`): on Linux, idle callbacks get about 10 ms per
  event-loop dispatch, so a flood of them cannot starve input and drawing. Studio runs on Linux.
- `khronos-egl` (zed-industries/khronos-egl `42214b36`): an EGL call that fails while
  `eglGetError` reports `EGL_SUCCESS`, as some drivers do, returns an error instead of
  panicking.

It does not add `windows-capture` (needed only with GPUI's `screen-capture` feature, which
Studio does not turn on; the crate stays an unbuilt optional entry in `Cargo.lock`, as before)
or `wasm_thread` (the web backend's `multithreaded` feature only). Zed v1.33 also dropped its
`async-task` patch, so Studio drops it too.

### Renames to expect at the next bump

GPUI renamed crates for crates.io after the revision Zed v1.33 pins (zed-industries/gpui#284
and the 0.3.0 release). A Zed tag that takes a revision after them brings, in package names:
`http_client` → `gpui_http_client`, `refineable` → `gpui_refineable`, `sum_tree` →
`gpui_sum_tree`, `scheduler` → `gpui_scheduler`, `gpui_macos`/`gpui_linux`/`gpui_windows`/
`gpui_ios`/`gpui_web`/`gpui_apple` → `gpui_platform_*`, and `gpui_wgpu`/`gpui_d3d11` →
`gpui_renderer_*`. Studio names only `http_client` of these: it then needs
`package = "gpui_http_client"` with the key kept, so `use http_client::…` stays as it is. Take
whatever Zed's `Cargo.toml` at that tag writes.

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

1. Pick the newest stable tag (`gh api repos/zed-industries/zed/releases`, not a `-pre`, unless
   a pre-release is agreed for a reason, as v1.33.0-pre was).
2. Update every Zed entry to the new tag (`[workspace.dependencies]`, and the crates that name
   Zed themselves, such as `query_editor`), and the statements of the pin: AGENTS.md's table,
   "Current pin" above with the commit, and `rust-toolchain.toml`'s comment.
3. Read Zed's `Cargo.toml` at the tag
   (`gh api -H 'Accept: application/vnd.github.raw' 'repos/zed-industries/zed/contents/Cargo.toml?ref=<tag>'`)
   and set every entry Studio takes from zed-industries/gpui (`gpui`, `gpui_platform`,
   `http_client`) to the `rev` it names there, with its `package` name if it has one, and the
   revision in AGENTS.md's table and "Current pin" above.
4. Start `Cargo.lock` from Zed's at the tag: for every crate both locks hold, Zed's version, or
   Studio's where Studio's is newer within the same semver line (never a downgrade: older
   versions bring advisories `cargo deny` refuses). A plain `cargo update` resolves too, but
   takes crates newer than Zed's lock, which can break Zed's own (`rust-embed`, `yawc` at
   v1.33.0-pre). Then `cargo tree -d` shows one `gpui`, and any new duplicate pair should be one
   Zed's lock has too.
5. Copy Zed's `[patch.crates-io]` entries that Studio's graph reaches into Studio's
   `Cargo.toml`, recheck GPUI's optional patches (above), and copy Zed's `rust-toolchain.toml`
   channel into Studio's. Patches do not carry over from a dependency's workspace.
6. Check `deny.toml`'s `allow-git` list against Zed's git dependencies at the new tag; `cargo
   deny check` warns about an entry nothing matches any more.
7. Run `script/check-zed-pin.py` (CI's `structure` job). It fails on any Zed entry left at
   another tag, a GPUI entry at another revision or patched, a second `gpui` in `Cargo.lock`,
   any crate locked from either repository at another tag or revision, Zed's crates not taking
   GPUI from that repository, and a statement of the pin that names another. Where a build has
   checked out Zed at the tag (`~/.cargo/git/checkouts`), it also reads Zed's own `Cargo.toml`
   and `rust-toolchain.toml` there and compares.
8. For every forked file, compare it with its source at the new tag and record the new commit
   in its header, or note why it stays behind.
9. Build and test on macOS and Linux. Draw `script/snapshot-set` on the old pin and on the new
   one and compare them (`script/snapshot-set --compare`, docs/development.md). Record the
   number of breaks and the hours spent in `specs/001-foundation/plan.md` under "Upgrade drills".

Bump about once a month, or sooner for a fix Studio needs.
