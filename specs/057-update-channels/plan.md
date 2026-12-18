# 057: Update channels

Status: built 2026-12-18 (branch `feat/update-channel`); installing edge builds waits on edge's
update key (Prerequisites) · 2026-12-18

## Problem

The release workflow publishes main's tip once a day, after CI passes, as the `edge`
pre-release (spec 017, "What the releases serve"). It carries no `latest.json` and no update
signature, so no updating Studio and no `omnigraph studio` install picks it up. A person on
edge downloads every build by hand, and is never brought back to stable: their Studio is
offered a stable release only once its version passes the one edge was built at.

The person should pick a channel, stable (the default) or edge, and the updater should follow
it.

## Where this belongs

A new plan, not a section of 017. 017 is the updater: its check, download, signature check and
install, which this plan leaves as they are. This plan adds what 017 deferred ("An edge channel
in the updater"): a setting, a second signing key and environment, an order between builds of
one version, a manifest field, and a workflow job that serves two channels. 017's text that
said edge reaches no updater points here.

## Principles

- I: the engine is the authority, and one client owns every request. The edge manifest is one
  of Studio's own releases' files, read by `studio_update` through Studio's HTTP client, as
  stable's is. No new host, no constitution change.
- VI: every control explains itself. The Channel row says what edge brings; the status item
  says why nothing is offered (an edge build ahead of stable, a channel with nothing signed).
- VII: loudness matches cost. A background check on either channel is silent as before.
  Changing the channel is the person's act, so its check says what it found, for 10 seconds.
- IX: work is bounded. The same manifest cap, timeout and download limits, per channel.
- XII: evidence over assumption. Every GitHub, Git and Studio fact below is checked.

## What exists today (checked)

- The updater reads one manifest, `releases/latest/download/latest.json`, and pins the macOS
  update to `releases/download/v<version>/Omnigraph-Studio-<version>-arm64.app.tar.gz`
  (`studio_update::manifest::{FEED, update_url}` at `21c82e4`). An update is newer when its
  version is greater by semver precedence; the bundle's `CFBundleShortVersionString` must equal
  the manifest's version. Refusals and failed installs are kept per version.
- The update key's public half is `crates/studio_update/update-key.pub`. Its private half is
  in the `update-signing` environment, which requires Ragnor's review and admits only `v*` tags
  (`gh api repos/ModernRelay/omnigraph-studio/environments`, 2026-12-18). An edge run, on main
  every day, cannot use it without a review each day.
- `edge` holds the five version-free first-install files and `SHA256SUMS`, published
  2026-12-18 05:33 UTC; `releases/download/edge/latest.json` answers 404.
- `latest.json` of 0.4.17 holds `version`, `pub_date` and the macOS entry, and no commit.
  Studio's manifest type ignores fields it does not know (no `deny_unknown_fields`), so a
  field added to the manifest reaches no older Studio.
- The workspace version is `0.4.17` and moves only in a release commit (`chore(release)`), so
  every edge build between two releases has one version.
- Main is merged by GitHub: 1,027 first-parent commits, none with a committer time earlier
  than the one before it (`git log --first-parent --format=%ct origin/main`).
- `script/bundle-mac` writes `CFBundleVersion` equal to the version.
- Nothing in Studio knows the commit it was built from; About shows "Version 0.4.17".
- `omnigraph studio` installs `releases/latest/download/Omnigraph-Studio-arm64.dmg` on macOS and
  the version-free Windows installer with its `.sig` (spec 027); it reads no `latest.json`.

## Design

### The setting

`update.channel`, `"stable"` (default) or `"edge"`, in `studio_settings` (`UpdateSettings`,
`UpdateChannel`) and `assets/settings/default.json`. Its row, generated from the schema, sits in
Settings under Updates, after "Update automatically":

> **Channel** · Stable / Edge
> Which builds Studio updates to. Edge brings changes as soon as they are made, and may break
> more often; every build either channel installs is signed.

Edge's choice reads: "A build of main, made once a day after its checks pass. Choosing stable
again keeps this build until a stable release newer than it comes out."

`studio.auto_update` stays where it is: moving it would rewrite every settings file for no
change in behaviour.

### A channel is a row

`studio_update::Feed` holds one row per channel; nothing else in the updater knows a channel:

| Channel | Newest files at | A build's update is in release | Key |
|---|---|---|---|
| stable | `releases/latest/download/` | `v<version>` | `update-key.pub` |
| edge | `releases/download/edge/` | `edge` | `edge-key.pub` |

From the row come the manifest (`<newest>/latest.json`), the pinned update file
(`releases/download/<release>/Omnigraph-Studio-<version>-arm64.app.tar.gz`), the version-free
Download (`<newest>/<name>`), the release notes (`releases/tag/<release>`) and the key the
download must verify against. The check, its limits, the download, the signature check, the
bundle check and the install are the same code for both.

### Builds, and which is newer

- A build is its version and the commit it was made from: `Build { version, commit: { sha,
  time } }`, `time` the commit's committer time in Unix seconds. `crates/studio_update/build.rs`
  compiles both in from `git log -1 --format='%H %ct'` (`STUDIO_COMMIT`, `STUDIO_COMMIT_TIME`);
  a source without Git builds with its version alone.
- Every manifest names its build: `"commit": { "sha": "…", "time": 1797505852 }` beside
  `version` (`script/release-files.py`, both channels).
- **Newer** is one rule for both channels: a greater version by semver precedence, or, of one
  version, a later commit time. Of one version, a build whose commit is unknown is neither newer
  nor older than another, so an update is never a guess. Edge-to-edge is therefore by build,
  since edge's version may not move; stable-to-stable is by version, as before.
- **The bundle must be the build.** `script/bundle-mac` writes the commit time as
  `CFBundleVersion`. After the download, the bundle's `CFBundleShortVersionString` must equal
  the manifest's version, and, when the manifest names a commit, its `CFBundleVersion` must equal
  that commit's time; otherwise the download is refused ("The 0.5.0 (1a2b3c4) download is
  another build of 0.5.0 and was not installed."). An older signed edge archive is never
  installed under a newer build's manifest.
- Refusals and failed installs are kept per build, so one bad edge build does not block the
  next of the same version.

### Changing the channel

- The updater observes the setting. On a change it forgets what it found or offered for the
  old channel, stops a check or download under way for it (an install under way finishes, and a
  ready update stays ready: the bundle is already replaced), and checks the new channel at once,
  as if the person had asked, so the outcome is said. With "Update automatically" off it still
  checks this once: choosing the channel is asking.
- **Edge to stable never downgrades.** The next stable build newer than the running one is
  offered; until then the item says, for 10 seconds:
  "This build is newer than the latest stable release, 0.4.17. Studio will offer the next one
  newer than it." A stable release of the running version that names no commit (every release
  up to 0.4.17) cannot be ordered against the edge build and is not offered; the item says
  "Omnigraph Studio 0.4.17 is up to date".
- **Stable to edge** offers the newest edge build when it is newer than the running build: of
  the running version, when its commit is later than the stable release's.

### Nothing signed to offer

- The edge job publishes `latest.json` only when the macOS update is signed with edge's key.
- A 404 for a channel's manifest means the channel has nothing signed to offer: the updater
  offers nothing, takes back what an earlier check offered, and, when the person asked, says
  "The edge channel has no signed build to offer." A background check says nothing.
- So no unsigned app reaches anyone through the updater (017's guarantee): edge's Studio
  installs only what verifies against `edge-key.pub`, and while that file is empty, Studio offers
  edge's download and installs nothing, as stable did before its key.

### What the person sees

The status item's copy names a build by its version, and adds its short commit only beside a
build of the running version: stable copy is unchanged ("Restart to update to 0.5.1"); an edge
update of one version reads "Restart to update to 0.5.0 (1a2b3c4)".

| State | Status bar item |
|---|---|
| Up to date, asked | Omnigraph Studio 0.5.0 is up to date |
| Ahead of the channel, asked | This build is newer than the latest stable release, 0.4.17. Studio will offer the next one newer than it. |
| No manifest, asked | The edge channel has no signed build to offer. |
| Downloading, installing, ready, available | as spec 017, the build named as above |

About adds the commit to the version line and the channel under it:

> Version 0.4.17 (21c82e4)
> Updates from the stable channel

### The release workflow

- `sign-update` serves both channels from one job. Its row is chosen by the event: a tag signs
  in `update-signing` with `update-key.pub`, and a missing secret stops the release, as before;
  an edge run signs in `edge-signing` with `edge-key.pub`, and a missing secret publishes the
  edge build without `latest.json` (a warning in the run). An empty key file signs nothing for
  its channel. The signature is checked against the committed key with `minisign -V`, as
  before. The Windows installer is signed alongside, as for a tag.
- `publish-edge` waits for `sign-update` and runs `script/release-files.py --edge built
  <version> dist crates/studio_update/edge-key.pub`, which copies the version-free files and,
  when signed, the update, its `.sig` and a `latest.json` whose update is
  `releases/download/edge/Omnigraph-Studio-<version>-arm64.app.tar.gz`. The edge notes say which
  of the two it is.
- Stable's `latest.json` gains `commit`; nothing else about a tag's release changes.

### Prerequisites outside Studio

1. Make edge's key pair: `cargo packager signer generate` (cargo-packager 0.11.8). Commit its
   public half as `crates/studio_update/edge-key.pub`; keep the private half and its password in
   1Password ("Omnigraph Studio Edge Update Signing Key").
2. Create the `edge-signing` environment (the first edge run after this lands creates it
   empty), admit only the `main` branch, and add `STUDIO_UPDATER_KEY` and
   `STUDIO_UPDATER_KEY_PASSWORD` with edge's private key.

Until both are done, every edge build is published without `latest.json`, and Studio on edge
says it has nothing signed to offer. Studios built before the key is committed carry an empty
edge key, so even then they offer edge's download rather than install it; the first edge build
after the key is committed is downloaded by hand once.

### `omnigraph studio`

The CLI's installer is left alone: it installs `latest`. It should not learn channels now. A
first install is the stable build, and the person moves to edge from Studio's Settings, which
from then on decides. If the CLI gains `--channel edge`, it must install the edge disk image
*and* set `update.channel` to `edge` in Studio's settings, or the installed edge build sits on
stable, ahead of it, and is never updated until the next stable release passes it. Not worth
building until someone asks.

## Decisions

| Decision | Rejected alternatives | Why |
|---|---|---|
| A channel is a row of data (`Feed`): manifest location, update release, key | A code path per channel | The check, download, signature and install are the same; only where they read differs (owner's brief) |
| Edge signs with its own key, in `edge-signing`, main only, no reviewers | The release key in `update-signing` | `update-signing` requires a review and admits `v*` tags only; admitting main without a review would let anyone who can merge to main sign what every stable Studio installs, which spec 017 forbids. An edge key signs only what Studios on edge accept |
| Order builds by (version, commit time) | Commit count on main; version alone; an edge pre-release version (`0.5.0-edge.N`) | Commit time is in a shallow checkout, needs no full history, and is monotone on main (checked); count needs every build job to fetch all history. Version alone cannot order edge, whose version stays put. A pre-release version sorts below the release of its number, so an edge build made after the 0.5.0 tag would be offered stable 0.5.0, built before it: a downgrade |
| Of one version, an unknown commit orders nothing | Treat it as older | An edge build on stable would otherwise be "updated" to a stable 0.4.17 built before it |
| The bundle's `CFBundleVersion` must be the manifest's commit time | Check the version only | Edge's version does not move, so the version check alone would let an older signed edge archive be installed under a newer build's manifest |
| A missing edge signature publishes the build without `latest.json` | Fail the edge run | Hand downloads still get the day's build; updaters get nothing unsigned |
| Changing the channel checks once and says the outcome | Wait for the next hourly check; say nothing | The person just chose; the brief asks that a switch to stable say that it does not downgrade |
| Keep stable's copy; name an edge build by its commit beside a build of the same version | Always show the commit; a per-channel label | One rule names every build, and it adds the commit only where the version cannot tell two builds apart |
| Keep `latest.json` as the name in both releases | `edge.json` | One file name, one parse; the release it is in is the channel |

**What it trades away.** Edge builds are trusted as much as main: anyone who can merge to main
reaches every Studio on edge the next day, with no review of the build itself (CI must pass).
A second key to make, store and someday rotate. The order assumes main's commit times rise;
a commit pushed with a clock far ahead would hold back the edge builds after it until main's
times pass it. Studios on edge built before edge's key is committed never install edge, only
offer its download.

## Deferred

- A beta channel of pre-releases (`v0.5.0-rc.1`), which would be a third row whose newest is
  found by the API (`latest` skips pre-releases); spec 017, open question 3.
- `omnigraph studio --channel` (above).
- Installing in place on Linux and Windows: spec 017's Deferred, unchanged; edge offers their
  download as stable does.
- Rotating either key: spec 017's Deferred.
- No Omnigraph engine change is needed; `docs/deferred-engine-changes.md` is unchanged.

## Validation log

| Date | Claim | Check | Result |
|---|---|---|---|
| 2026-12-18 | The channel picks the manifest, and nothing else differs | `studio_update` `feed::tests::the_channel_picks_the_manifest`, `each_channels_update_is_its_own_releases_file`, `each_platform_downloads_its_channels_version_free_file`; `tests::the_channel_picks_the_manifest` (the addresses a check asks), `the_setting_picks_the_channel` (only a change of `update.channel` checks, once) | Pass |
| 2026-12-18 | Edge to edge is by build, and the bundle must be the build | `build::tests` (a greater version whatever the commit; of one version the later commit; an unknown commit orders nothing); `tests::on_edge_a_later_build_of_one_version_is_an_update`, `on_edge_the_same_or_an_earlier_build_is_up_to_date`, `an_edge_download_of_another_build_is_refused`; `install::tests::the_version_comes_from_the_bundles_info_plist` | Pass |
| 2026-12-18 | Edge to stable never downgrades, and says so | `tests::switching_from_edge_to_stable_never_downgrades_and_says_so`: 0.4.17, then 0.5.0 of an earlier commit, then 0.5.0 naming no commit, none downloaded; 0.5.1 installed; `studio` `update_status::tests::channels_say_which_build_and_why_none_is_offered` | Pass |
| 2026-12-18 | No manifest means nothing is offered | `tests::no_manifest_means_nothing_is_offered` (a 404 takes back an offered download, silent in the background, "The edge channel has no signed build to offer." when asked); `script/test_release_files.py` (an unsigned edge build, and one without edge's key, get no latest.json) | Pass; 10 release-file tests |
| 2026-12-18 | The manifests the workflow writes are the ones Studio reads | `manifest::tests::the_manifest_a_release_publishes_is_read`, `the_manifest_the_edge_build_publishes_is_read_on_edge` (and each channel refuses the other's file) on the fixtures `script/test_release_files.py` compares with; `script/release-files.py` run by hand as each publish job runs it, in a checkout at `21c82e4` | Pass; the edge run wrote the update, its `.sig` and `latest.json` naming `releases/download/edge/…` and commit `21c82e4` at 1797505852; with `edge-key.pub` empty it wrote the five version-free files alone |
| 2026-12-18 | The setting is a row, and About shows the channel and the commit | `studio_settings` `fields::tests::the_update_channel_is_a_choice_under_updates`, `every_setting_is_a_row_in_declaration_order`; `studio` `about::tests::the_version_line_names_this_build_and_its_commit`, `the_window_shows_the_channel`; offscreen snapshots of Settings → Updates and About, stable and edge | Pass; the PR shows the snapshots |
| 2026-12-18 | The workflow parses and the workspace stays green | `actionlint` 1.7.7 on `release.yml`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo test --workspace --no-fail-fast`; `cargo fmt --all --check`; the layer, design-token, brand, pin, Zed pin and compat-doc checks | Clean. 1,791 tests pass; 2 fail as root only (`install::tests::a_bundle_in_a_folder_the_person_cannot_write_is_not_replaced`, `studio_workspace` `a_state_write_that_failed_is_remembered_until_one_lands`), as on `main` in the same box; CI runs them as a user |

## Corrections

| Date | Was | Now | Why |
|---|---|---|---|
