//! Studio checks for, downloads, verifies and installs its own updates (spec 017), from the
//! channel the person follows (spec 057).
//!
//! Layer 3 (`docs/architecture.md`): the only crate that makes requests not to an Omnigraph
//! server, and only to Studio's own releases.

pub mod build;
mod bundle;
pub mod feed;
pub mod install;
pub mod manifest;

pub use build::{Build, Commit};
pub use bundle::BundleInstaller;
pub use feed::Feed;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use futures::channel::mpsc;
use futures::future::BoxFuture;
use futures::{AsyncReadExt as _, FutureExt as _, StreamExt as _};
use gpui::{App, AppContext as _, Context, Entity, Global, Task};
use http_client::HttpClient;
use studio_settings::UpdateChannel;

use install::Blocked;
use manifest::{PlatformUpdate, Release};

/// How long after launch a release build first checks.
pub const FIRST_CHECK: Duration = Duration::from_secs(30);
/// How often it checks while it runs.
pub const CHECK_EVERY: Duration = Duration::from_secs(60 * 60);
/// How many times one version's install may fail in a run before it is refused.
const INSTALL_TRIES: u32 = 2;
/// How long a check waits for the manifest.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the answer to a check the person asked for stays in the status bar.
pub const SAID_FOR: Duration = Duration::from_secs(10);

/// What the updater has to say, which the status bar shows (spec 017, "What the person sees").
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateState {
    /// Nothing to say: not checked yet, up to date, or checking in the background.
    Idle,
    /// Checking because the person asked.
    Checking,
    /// The person asked, and no build of the channel is newer than this one. `ahead_of` is the
    /// channel's newest when this build is newer still: an edge build on the stable channel
    /// keeps running until a stable release newer than it comes out (spec 057).
    UpToDate {
        ahead_of: Option<Build>,
    },
    /// The person asked, and the channel publishes no manifest: it has no signed build to
    /// offer (spec 057).
    NothingSigned,
    Downloading {
        build: Build,
        percent: Option<u8>,
    },
    Installing {
        build: Build,
    },
    /// Installed; the next launch runs it.
    Ready {
        build: Build,
    },
    /// Newer, and not installed here: the person downloads it. `reason` says why, when Studio
    /// would have installed it.
    Available {
        build: Build,
        reason: Option<String>,
    },
    /// A check the person asked for failed.
    Failed {
        message: String,
    },
    /// The person asked in a development build.
    Off,
}

/// Where this Studio runs, read once at launch.
#[derive(Debug, Clone)]
pub struct Options {
    pub running: Build,
    /// `macos-aarch64`, `linux-x86_64`, …; `None` on a platform Studio does not build.
    pub platform: Option<String>,
    /// An installed Studio, not a build or a test: only it checks.
    pub release_build: bool,
    /// The `.app` bundle on macOS.
    pub bundle: Option<PathBuf>,
}

/// One update to download and install.
#[derive(Debug, Clone)]
pub struct Job {
    pub build: Build,
    pub update: PlatformUpdate,
    pub bundle: PathBuf,
    pub public_key: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InstallError {
    /// The file is not a genuine update: never fetched again this run.
    Refused(String),
    /// The download or install did not finish. Said, and tried again at the next check, which
    /// the person can also ask for (Check for Updates); an install that fails
    /// [`INSTALL_TRIES`] times is not tried again this run.
    Failed(String),
}

/// Downloads, verifies and installs, off the main thread: [`BundleInstaller`] in a release, a
/// fake in tests.
pub trait Installer: Send + Sync + 'static {
    /// The update's bytes, once its signature verifies; `progress` hears whole percents.
    fn download(
        &self,
        job: &Job,
        progress: Box<dyn Fn(u8) + Send>,
    ) -> BoxFuture<'static, Result<Vec<u8>, InstallError>>;
    /// Puts the downloaded bundle in place of the running one.
    fn install(&self, job: &Job, bytes: Vec<u8>) -> BoxFuture<'static, Result<(), InstallError>>;
}

/// Checks Studio's releases and installs a newer one (spec 017).
pub struct Updater {
    options: Options,
    /// The channel followed, and where its builds are (`update.channel`).
    feed: Feed,
    http: Arc<dyn HttpClient>,
    installer: Arc<dyn Installer>,
    state: UpdateState,
    /// The newest build of the channel a check found.
    newest: Option<Build>,
    /// Builds refused or not installed this run, with what was said: never fetched again.
    refused: HashMap<Build, String>,
    /// Installs that did not finish this run, by build: one is tried again at the next check,
    /// and one that fails [`INSTALL_TRIES`] times is refused like a bad download.
    install_failures: HashMap<Build, u32>,
    /// Whether the person asked for the work under way, so its outcome is said.
    asked: bool,
    /// What the item shows once nothing is under way or being said: nothing, or a newer
    /// version offered as a download. A failed check, in the background or asked for, leaves
    /// it as it was.
    resting: UpdateState,
    work: Option<Task<()>>,
    poll: Option<Task<()>>,
    clear: Option<Task<()>>,
}

struct GlobalUpdater(Entity<Updater>);

impl Global for GlobalUpdater {}

impl Updater {
    pub fn new(
        options: Options,
        feed: Feed,
        http: Arc<dyn HttpClient>,
        installer: Arc<dyn Installer>,
    ) -> Self {
        Self {
            options,
            feed,
            http,
            installer,
            state: UpdateState::Idle,
            newest: None,
            refused: HashMap::new(),
            install_failures: HashMap::new(),
            asked: false,
            resting: UpdateState::Idle,
            work: None,
            poll: None,
            clear: None,
        }
    }

    /// The updater `init` made, if it ran.
    pub fn global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalUpdater>()
            .map(|global| global.0.clone())
    }

    pub fn state(&self) -> &UpdateState {
        &self.state
    }

    /// The build running.
    pub fn running(&self) -> &Build {
        &self.options.running
    }

    /// The channel followed.
    pub fn channel(&self) -> UpdateChannel {
        self.feed.channel
    }

    /// Follows another channel's builds (`update.channel`). What was found or offered for the
    /// one before is forgotten, work for it stops, and the new channel is checked at once, its
    /// outcome said, since the person chose it: an edge build that chose stable hears that it
    /// is kept until a newer stable release. An install under way finishes, since its thread
    /// cannot be stopped halfway, and a ready update stays ready.
    pub fn set_feed(&mut self, feed: Feed, cx: &mut Context<Self>) {
        if self.feed == feed {
            return;
        }
        self.feed = feed;
        self.newest = None;
        self.resting = UpdateState::Idle;
        if matches!(
            self.state,
            UpdateState::Installing { .. } | UpdateState::Ready { .. }
        ) {
            return;
        }
        self.work = None;
        self.asked = false;
        if self.options.release_build {
            self.start(true, cx);
        } else {
            self.rest(cx);
        }
    }

    /// Whether the person asked for the work under way, which the item then shows as busy;
    /// work in the background shows its progress without.
    pub fn asked(&self) -> bool {
        self.asked
    }

    /// Checks on a schedule while `on` (`studio.auto_update`): half a minute after launch, then
    /// hourly. A development build never does. Turned off, a check or download the person did
    /// not ask for stops there; an install under way finishes, since its thread cannot be
    /// stopped halfway, and a ready update stays ready.
    pub fn set_automatic(&mut self, on: bool, cx: &mut Context<Self>) {
        if !on {
            self.poll = None;
            if self.work.is_some()
                && !self.asked
                && !matches!(self.state, UpdateState::Installing { .. })
            {
                self.work = None;
                self.rest(cx);
            }
            return;
        }
        if self.poll.is_some() || !self.options.release_build {
            return;
        }
        self.poll = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FIRST_CHECK).await;
            loop {
                if this.update(cx, |this, cx| this.start(false, cx)).is_err() {
                    return;
                }
                cx.background_executor().timer(CHECK_EVERY).await;
            }
        }));
    }

    /// The person's Check for Updates: its outcome is said, and joins any check under way.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        if !self.options.release_build {
            self.say(UpdateState::Off, cx);
            return;
        }
        self.start(true, cx);
    }

    /// The release notes of the newer build found, or of this one, in the channel followed.
    pub fn release_notes_url(&self) -> String {
        let build = self
            .newest
            .as_ref()
            .filter(|newest| newest.is_newer_than(&self.options.running))
            .unwrap_or(&self.options.running);
        self.feed.release_page(&build.version)
    }

    /// The channel's newest download for this platform, under its version-free name.
    pub fn download_url(&self) -> String {
        self.feed
            .download_url(self.options.platform.as_deref().unwrap_or_default())
    }

    /// A build's name in what Studio says: its version, with its commit when that version is
    /// the running one's.
    fn name(&self, build: &Build) -> String {
        build.name_beside(&self.options.running)
    }

    fn start(&mut self, asked: bool, cx: &mut Context<Self>) {
        self.asked |= asked;
        if self.work.is_some() {
            if asked && self.state == UpdateState::Idle {
                self.set(UpdateState::Checking, cx);
            }
            return;
        }
        if matches!(self.state, UpdateState::Ready { .. }) {
            return;
        }
        if asked {
            self.set(UpdateState::Checking, cx);
        }
        let http = self.http.clone();
        let platform = self.options.platform.clone().unwrap_or_default();
        let feed = self.feed.clone();
        let timeout = cx.background_executor().timer(CHECK_TIMEOUT);
        self.work = Some(cx.spawn(async move |this, cx| {
            let fetched = futures::select_biased! {
                fetched = fetch(http, feed, platform).fuse() => fetched,
                _ = timeout.fuse() => Err(anyhow!("no answer in 15 seconds")),
            };
            this.update(cx, |this, cx| this.checked(fetched, cx)).ok();
        }));
    }

    fn checked(&mut self, fetched: Result<Option<Release>>, cx: &mut Context<Self>) {
        let release = match fetched {
            Ok(Some(release)) => release,
            Ok(None) => {
                self.newest = None;
                return self.finish(UpdateState::NothingSigned, cx);
            }
            Err(error) => {
                log::warn!("update check failed: {error:#}");
                return self.finish(
                    UpdateState::Failed {
                        message: format!("Couldn't check for updates: {error}."),
                    },
                    cx,
                );
            }
        };
        let build = release.build;
        self.newest = Some(build.clone());
        if !build.is_newer_than(&self.options.running) {
            let ahead_of = self.options.running.is_newer_than(&build).then_some(build);
            return self.finish(UpdateState::UpToDate { ahead_of }, cx);
        }
        if let Some(reason) = self.refused.get(&build) {
            let reason = Some(reason.clone());
            return self.end(UpdateState::Available { build, reason }, cx);
        }
        let job = match (&release.update, &self.options.bundle, &self.feed.public_key) {
            (Some(update), Some(bundle), Some(key)) => Job {
                build: build.clone(),
                update: update.clone(),
                bundle: bundle.clone(),
                public_key: key.clone(),
            },
            _ => {
                return self.end(
                    UpdateState::Available {
                        build,
                        reason: None,
                    },
                    cx,
                );
            }
        };
        if let Some(blocked) = install::blocked(&job.bundle) {
            let reason = Some(match blocked {
                Blocked::DiskImage | Blocked::Translocated => {
                    "Move Omnigraph Studio to Applications to update it.".to_owned()
                }
                Blocked::NotWritable(folder) => {
                    format!("Studio can't replace itself in {}.", folder.display())
                }
            });
            return self.end(UpdateState::Available { build, reason }, cx);
        }
        self.download(job, cx);
    }

    fn download(&mut self, job: Job, cx: &mut Context<Self>) {
        let build = job.build.clone();
        let name = self.name(&build);
        self.set(
            UpdateState::Downloading {
                build: build.clone(),
                percent: None,
            },
            cx,
        );
        let (sender, mut percents) = mpsc::unbounded();
        // On the background executor: reading and verifying tens of MB never holds a frame.
        let download = cx.background_spawn(self.installer.download(
            &job,
            Box::new(move |percent| {
                sender.unbounded_send(percent).ok();
            }),
        ));
        let installer = self.installer.clone();
        self.work = Some(cx.spawn(async move |this, cx| {
            let mut download = download.fuse();
            let downloaded = loop {
                futures::select_biased! {
                    downloaded = download => break downloaded,
                    percent = percents.select_next_some() => {
                        this.update(cx, |this, cx| this.progress(percent, cx)).ok();
                    }
                }
            };
            let bytes = match downloaded {
                Ok(bytes) => bytes,
                Err(InstallError::Refused(error)) => {
                    log::warn!("update {name} refused: {error}");
                    let reason = format!(
                        "The {name} download isn't signed for Omnigraph Studio and was not installed."
                    );
                    this.update(cx, |this, cx| this.refuse(build, reason, cx)).ok();
                    return;
                }
                Err(InstallError::Failed(error)) => {
                    log::warn!("update {name} download failed: {error}");
                    let message = format!(
                        "The download of {name} didn't finish. Studio will try again at the next check."
                    );
                    this.update(cx, |this, cx| this.finish(UpdateState::Failed { message }, cx))
                        .ok();
                    return;
                }
            };
            // The bundle's own version, read off the main thread: the archive is tens of MB.
            let (found, bytes) = cx
                .background_executor()
                .spawn(async move { (install::bundle_version(&bytes), bytes) })
                .await;
            let reason = refusal(&build, &name, found);
            if let Some(reason) = reason {
                this.update(cx, |this, cx| this.refuse(build, reason, cx)).ok();
                return;
            }
            let installing = UpdateState::Installing {
                build: build.clone(),
            };
            if this.update(cx, |this, cx| this.set(installing, cx)).is_err() {
                return;
            }
            let installed = installer.install(&job, bytes).await;
            this.update(cx, |this, cx| match installed {
                Ok(()) => this.end(UpdateState::Ready { build }, cx),
                Err(InstallError::Refused(error)) => {
                    log::warn!("update {name} install refused: {error}");
                    let reason = format!("Couldn't install {name}: {error}.");
                    this.refuse(build, reason, cx);
                }
                // One that may pass (a full disk) is tried again at the next check, as a
                // download that did not finish is; one that fails again is refused, rather than
                // fetched and installed again at every check.
                Err(InstallError::Failed(error)) => {
                    log::warn!("update {name} install failed: {error}");
                    let failures = this.install_failures.entry(build.clone()).or_default();
                    *failures += 1;
                    if *failures >= INSTALL_TRIES {
                        let reason = format!("Couldn't install {name}: {error}.");
                        this.refuse(build, reason, cx);
                    } else {
                        let message = format!(
                            "Couldn't install {name}: {error}. Studio will try again at the next check."
                        );
                        this.finish(UpdateState::Failed { message }, cx);
                    }
                }
            })
            .ok();
        }));
    }

    fn progress(&mut self, percent: u8, cx: &mut Context<Self>) {
        if let UpdateState::Downloading { build, .. } = &self.state {
            let build = build.clone();
            self.set(
                UpdateState::Downloading {
                    build,
                    percent: Some(percent),
                },
                cx,
            );
        }
    }

    /// Remembers that `build` is not to be installed this run, and offers its download.
    fn refuse(&mut self, build: Build, reason: String, cx: &mut Context<Self>) {
        self.refused.insert(build.clone(), reason.clone());
        self.end(
            UpdateState::Available {
                build,
                reason: Some(reason),
            },
            cx,
        );
    }

    /// Ends the work under way with an outcome said only to a person who asked. Up to date, or
    /// with nothing signed to offer, nothing is offered any more; a failure leaves what was
    /// offered.
    fn finish(&mut self, said: UpdateState, cx: &mut Context<Self>) {
        let asked = self.asked;
        self.work = None;
        self.asked = false;
        if matches!(
            said,
            UpdateState::UpToDate { .. } | UpdateState::NothingSigned
        ) {
            self.resting = UpdateState::Idle;
        }
        if asked {
            self.say(said, cx);
        } else {
            self.rest(cx);
        }
    }

    /// Ends the work under way with a state that stays.
    fn end(&mut self, state: UpdateState, cx: &mut Context<Self>) {
        self.work = None;
        self.asked = false;
        self.resting = state.clone();
        self.set(state, cx);
    }

    /// Shows what stays once nothing is under way or said.
    fn rest(&mut self, cx: &mut Context<Self>) {
        let resting = self.resting.clone();
        self.set(resting, cx);
    }

    /// Shows `state` for [`SAID_FOR`], then what stays.
    fn say(&mut self, state: UpdateState, cx: &mut Context<Self>) {
        self.set(state.clone(), cx);
        self.clear = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAID_FOR).await;
            this.update(cx, |this, cx| {
                if this.state == state {
                    this.rest(cx);
                }
            })
            .ok();
        }));
    }

    fn set(&mut self, state: UpdateState, cx: &mut Context<Self>) {
        if self.state != state {
            self.clear = None;
            self.state = state;
            cx.notify();
        }
    }
}

/// Why a downloaded update is not the build its manifest named, if it is not: its bundle must
/// say the manifest's version and, when the manifest names the build's commit, that commit's
/// time as its build, so an older signed build is never installed under a newer name (spec 017,
/// "Check the version"; spec 057).
fn refusal(build: &Build, name: &str, found: Result<install::BundleVersion>) -> Option<String> {
    let found = match found {
        Ok(found) => found,
        Err(error) => {
            return Some(format!(
                "The {name} download is not a Studio update ({error}) and was not installed."
            ));
        }
    };
    if found.version != build.version.to_string() {
        return Some(format!(
            "The {name} download contains {} and was not installed.",
            found.version
        ));
    }
    let expected = build.commit.as_ref().map(|commit| commit.time.to_string());
    match expected {
        Some(expected) if found.build.as_deref() != Some(expected.as_str()) => Some(format!(
            "The {name} download is another build of {} and was not installed.",
            found.version
        )),
        _ => None,
    }
}

/// Starts the updater for this Studio: after `graph_store::init`, whose HTTP client it sends
/// through, and `studio_settings::init`, whose `studio.auto_update` and `update.channel` it
/// follows.
pub fn init(cx: &mut App) {
    let installed = std::env::current_exe()
        .ok()
        .is_some_and(|exe| studio_settings::is_release_build(&exe));
    // A bundle's path, asked only of an installed Studio on macOS: GPUI gives the executable's
    // folder for a bare binary, and a test platform has no answer.
    let bundle = (installed && cfg!(target_os = "macos"))
        .then(|| cx.app_path().ok())
        .flatten()
        .filter(|path| path.extension().is_some_and(|extension| extension == "app"));
    let release_build = installed && (cfg!(not(target_os = "macos")) || bundle.is_some());
    let options = Options {
        running: Build::this(),
        platform: platform(),
        release_build,
        bundle,
    };
    if let Some(folder) = options.bundle.as_ref().and_then(|bundle| bundle.parent()) {
        let folder = folder.to_path_buf();
        cx.background_spawn(async move {
            install::clean_leftovers(&folder, std::time::SystemTime::now());
        })
        .detach();
    }
    let http = cx.http_client();
    let installer = Arc::new(BundleInstaller::new(http.clone()));
    init_with(options, http, installer, cx);
}

/// This platform's key in the update manifest, `<os>-<arch>` as Tauri names them
/// (`macos-aarch64`, `linux-x86_64`, `windows-x86_64`); `None` where Studio is not built.
fn platform() -> Option<String> {
    let os = match std::env::consts::OS {
        os @ ("macos" | "linux" | "windows") => os,
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        arch @ ("aarch64" | "x86_64") => arch,
        _ => return None,
    };
    Some(format!("{os}-{arch}"))
}

fn init_with(
    options: Options,
    http: Arc<dyn HttpClient>,
    installer: Arc<dyn Installer>,
    cx: &mut App,
) {
    let automatic = |cx: &App| {
        cx.try_global::<studio_settings::StudioSettings>()
            .is_none_or(|settings| settings.studio.auto_update)
    };
    let channel = |cx: &App| {
        cx.try_global::<studio_settings::StudioSettings>()
            .map(|settings| settings.update.channel)
            .unwrap_or_default()
    };
    let feed = Feed::of(channel(cx));
    let updater = cx.new(|_| Updater::new(options, feed, http, installer));
    cx.set_global(GlobalUpdater(updater.clone()));
    let on = automatic(cx);
    updater.update(cx, |updater, cx| updater.set_automatic(on, cx));
    cx.observe_global::<studio_settings::StudioSettings>(move |cx| {
        let on = automatic(cx);
        let feed = Feed::of(channel(cx));
        updater.update(cx, |updater, cx| {
            updater.set_feed(feed, cx);
            updater.set_automatic(on, cx);
        });
    })
    .detach();
}

/// Reads the channel's newest manifest through Studio's HTTP client, at most
/// [`manifest::MAX_MANIFEST_BYTES`]; `None` when the channel publishes none (spec 057): the
/// release host has no such file, as when the edge build could not be signed.
async fn fetch(http: Arc<dyn HttpClient>, feed: Feed, platform: String) -> Result<Option<Release>> {
    let mut response = bundle::get_over_https(&http, &feed.manifest_url(), None).await?;
    if response.status() == http_client::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        bail!("the release host answered {}", response.status());
    }
    let mut bytes = Vec::new();
    response
        .body_mut()
        .take(manifest::MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > manifest::MAX_MANIFEST_BYTES {
        bail!("the manifest is larger than 64 KiB");
    }
    manifest::parse(&bytes, &platform, &feed).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::channel::oneshot;
    use futures::future::BoxFuture;
    use gpui::{BorrowAppContext as _, TestAppContext};
    use http_client::{AsyncBody, FakeHttpClient, Response};
    use semver::Version;
    use std::io::Write as _;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    const MAC: &str = "macos-aarch64";

    fn manifest(version: &str) -> String {
        format!(
            r#"{{"version": "{version}", "platforms": {{"{MAC}": {{
                "url": "https://github.com/ModernRelay/omnigraph-studio/releases/download/v{version}/Omnigraph-Studio-{version}-arm64.app.tar.gz",
                "signature": "c2ln", "format": "app"}}}}}}"#
        )
    }

    /// The edge job's manifest for a build of `version` at commit time `time`.
    fn edge_manifest(version: &str, time: u64) -> String {
        format!(
            r#"{{"version": "{version}", "commit": {{"sha": "{time:0>40}", "time": {time}}},
                "platforms": {{"{MAC}": {{
                "url": "https://github.com/ModernRelay/omnigraph-studio/releases/download/edge/Omnigraph-Studio-{version}-arm64.app.tar.gz",
                "signature": "c2ln", "format": "app"}}}}}}"#
        )
    }

    /// A build of `version` at commit time `time`.
    fn built(version: &str, time: u64) -> Build {
        Build {
            version: Version::parse(version).unwrap(),
            commit: Some(Commit {
                sha: format!("{time:0>40}"),
                time,
            }),
        }
    }

    fn version(version: &str) -> Build {
        Build::of(Version::parse(version).unwrap())
    }

    /// An update archive whose bundle says `version`.
    fn archive(version: &str) -> Vec<u8> {
        archive_of(version, version)
    }

    /// An update archive whose bundle says `version` and `build`, as `script/bundle-mac` writes
    /// them.
    fn archive_of(version: &str, build: &str) -> Vec<u8> {
        let plist = format!(
            "<plist><dict><key>CFBundleShortVersionString</key><string>{version}</string>\
             <key>CFBundleVersion</key><string>{build}</string></dict></plist>"
        );
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_size(plist.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(
            &mut header,
            "Omnigraph Studio.app/Contents/Info.plist",
            plist.as_bytes(),
        )
        .unwrap();
        let mut gz = tar.into_inner().unwrap();
        gz.flush().unwrap();
        gz.finish().unwrap()
    }

    /// A release host answering every request with `body`, counting the requests.
    fn host(
        body: impl Fn() -> String + Send + Sync + 'static,
    ) -> (Arc<dyn HttpClient>, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        let body = Arc::new(body);
        let http = FakeHttpClient::create(move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
            let body = body();
            async move {
                Ok(Response::builder()
                    .status(200)
                    .body(AsyncBody::from(body))
                    .unwrap())
            }
        });
        (http, count)
    }

    /// An installer that serves `archive`, or refuses, and records what it installed, or
    /// fails the install with `install_fails`. A download given a `gate` waits for it after
    /// reporting 50 %.
    #[derive(Default)]
    struct FakeInstaller {
        archive: Mutex<Option<Vec<u8>>>,
        refuse: Mutex<Option<InstallError>>,
        install_fails: Mutex<Option<InstallError>>,
        gate: Mutex<Option<oneshot::Receiver<()>>>,
        downloads: AtomicUsize,
        installed: Mutex<Vec<PathBuf>>,
    }

    impl Installer for FakeInstaller {
        fn download(
            &self,
            _job: &Job,
            progress: Box<dyn Fn(u8) + Send>,
        ) -> BoxFuture<'static, Result<Vec<u8>, InstallError>> {
            self.downloads.fetch_add(1, Ordering::SeqCst);
            let result = match self.refuse.lock().unwrap().clone() {
                Some(error) => Err(error),
                None => Ok(self.archive.lock().unwrap().clone().unwrap_or_default()),
            };
            let gate = self.gate.lock().unwrap().take();
            progress(50);
            Box::pin(async move {
                if let Some(gate) = gate {
                    gate.await.ok();
                }
                result
            })
        }

        fn install(
            &self,
            job: &Job,
            _bytes: Vec<u8>,
        ) -> BoxFuture<'static, Result<(), InstallError>> {
            self.installed.lock().unwrap().push(job.bundle.clone());
            let result = match self.install_fails.lock().unwrap().clone() {
                Some(error) => Err(error),
                None => Ok(()),
            };
            Box::pin(async move { result })
        }
    }

    fn options(platform: &str, bundle: &Path) -> Options {
        Options {
            running: version("0.2.1"),
            platform: Some(platform.into()),
            release_build: true,
            bundle: Some(bundle.to_path_buf()),
        }
    }

    /// A channel's row with a key, as a release carries one.
    fn feed(channel: UpdateChannel) -> Feed {
        let mut feed = Feed::of(channel);
        feed.public_key = Some("a-key".into());
        feed
    }

    fn updater(
        options: Options,
        http: Arc<dyn HttpClient>,
        installer: Arc<FakeInstaller>,
        cx: &mut TestAppContext,
    ) -> Entity<Updater> {
        updater_on(UpdateChannel::Stable, options, http, installer, cx)
    }

    fn updater_on(
        channel: UpdateChannel,
        options: Options,
        http: Arc<dyn HttpClient>,
        installer: Arc<FakeInstaller>,
        cx: &mut TestAppContext,
    ) -> Entity<Updater> {
        cx.new(|_| Updater::new(options, feed(channel), http, installer))
    }

    fn state(updater: &Entity<Updater>, cx: &mut TestAppContext) -> UpdateState {
        updater.read_with(cx, |updater, _| updater.state().clone())
    }

    fn bundle() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("Omnigraph Studio.app")).unwrap();
        folder
    }

    #[gpui::test]
    async fn a_release_build_checks_half_a_minute_after_launch_then_hourly(
        cx: &mut TestAppContext,
    ) {
        let folder = bundle();
        let (http, requests) = host(|| manifest("0.2.1"));
        let updater = updater(
            options(MAC, &folder.path().join("Omnigraph Studio.app")),
            http,
            Arc::default(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.set_automatic(true, cx));
        cx.executor().advance_clock(Duration::from_secs(29));
        cx.run_until_parked();
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert_eq!(
            state(&updater, cx),
            UpdateState::Idle,
            "a background check is silent"
        );
        cx.executor().advance_clock(Duration::from_secs(60 * 60));
        cx.run_until_parked();
        assert_eq!(requests.load(Ordering::SeqCst), 2);
    }

    #[gpui::test]
    async fn with_automatic_updates_off_studio_checks_only_when_asked(cx: &mut TestAppContext) {
        let folder = bundle();
        let (http, requests) = host(|| manifest("0.2.1"));
        let updater = updater(
            options(MAC, &folder.path().join("Omnigraph Studio.app")),
            http,
            Arc::default(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.set_automatic(false, cx));
        cx.executor()
            .advance_clock(Duration::from_secs(2 * 60 * 60));
        cx.run_until_parked();
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert_eq!(
            state(&updater, cx),
            UpdateState::UpToDate { ahead_of: None }
        );
        cx.executor().advance_clock(SAID_FOR);
        cx.run_until_parked();
        assert_eq!(state(&updater, cx), UpdateState::Idle);
    }

    #[gpui::test]
    async fn a_development_build_never_checks(cx: &mut TestAppContext) {
        let folder = bundle();
        let (http, requests) = host(|| manifest("0.3.0"));
        let mut options = options(MAC, &folder.path().join("Omnigraph Studio.app"));
        options.release_build = false;
        let updater = updater(options, http, Arc::default(), cx);
        updater.update(cx, |updater, cx| updater.set_automatic(true, cx));
        cx.executor()
            .advance_clock(Duration::from_secs(2 * 60 * 60));
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        assert_eq!(state(&updater, cx), UpdateState::Off);
    }

    #[gpui::test]
    async fn a_newer_version_is_downloaded_checked_and_installed(cx: &mut TestAppContext) {
        let folder = bundle();
        let app = folder.path().join("Omnigraph Studio.app");
        let (http, _) = host(|| manifest("0.3.0"));
        let installer = Arc::new(FakeInstaller::default());
        *installer.archive.lock().unwrap() = Some(archive("0.3.0"));
        let (open, gate) = oneshot::channel();
        *installer.gate.lock().unwrap() = Some(gate);
        let updater = updater(options(MAC, &app), http, installer.clone(), cx);
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        assert_eq!(
            state(&updater, cx),
            UpdateState::Downloading {
                build: version("0.3.0"),
                percent: Some(50)
            }
        );
        open.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(
            state(&updater, cx),
            UpdateState::Ready {
                build: version("0.3.0")
            }
        );
        assert_eq!(*installer.installed.lock().unwrap(), [app]);
    }

    #[gpui::test]
    async fn an_update_whose_bundle_says_another_version_is_not_installed(cx: &mut TestAppContext) {
        let folder = bundle();
        let (http, _) = host(|| manifest("0.3.0"));
        let installer = Arc::new(FakeInstaller::default());
        *installer.archive.lock().unwrap() = Some(archive("0.2.9"));
        let updater = updater(
            options(MAC, &folder.path().join("Omnigraph Studio.app")),
            http,
            installer.clone(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        let UpdateState::Available { build, reason } = state(&updater, cx) else {
            panic!("{:?}", state(&updater, cx));
        };
        assert_eq!(build, version("0.3.0"));
        assert_eq!(
            reason.as_deref(),
            Some("The 0.3.0 download contains 0.2.9 and was not installed.")
        );
        assert!(installer.installed.lock().unwrap().is_empty());
    }

    #[gpui::test]
    async fn a_refused_download_is_not_fetched_again_for_that_version(cx: &mut TestAppContext) {
        let folder = bundle();
        let (http, _) = host(|| manifest("0.3.0"));
        let installer = Arc::new(FakeInstaller::default());
        *installer.refuse.lock().unwrap() =
            Some(InstallError::Refused("signature mismatch".into()));
        let updater = updater(
            options(MAC, &folder.path().join("Omnigraph Studio.app")),
            http,
            installer.clone(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.set_automatic(true, cx));
        cx.executor().advance_clock(FIRST_CHECK);
        cx.run_until_parked();
        let UpdateState::Available { reason, .. } = state(&updater, cx) else {
            panic!("{:?}", state(&updater, cx));
        };
        assert_eq!(
            reason.as_deref(),
            Some("The 0.3.0 download isn't signed for Omnigraph Studio and was not installed.")
        );
        cx.executor().advance_clock(CHECK_EVERY);
        cx.run_until_parked();
        assert_eq!(installer.downloads.load(Ordering::SeqCst), 1);
    }

    #[gpui::test]
    async fn a_failed_download_waits_for_the_next_check(cx: &mut TestAppContext) {
        let folder = bundle();
        let (http, _) = host(|| manifest("0.3.0"));
        let installer = Arc::new(FakeInstaller::default());
        *installer.refuse.lock().unwrap() = Some(InstallError::Failed("connection reset".into()));
        let updater = updater(
            options(MAC, &folder.path().join("Omnigraph Studio.app")),
            http,
            installer.clone(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.set_automatic(true, cx));
        cx.executor().advance_clock(FIRST_CHECK);
        cx.run_until_parked();
        assert_eq!(
            state(&updater, cx),
            UpdateState::Idle,
            "said only when asked"
        );
        cx.executor().advance_clock(CHECK_EVERY);
        cx.run_until_parked();
        assert_eq!(installer.downloads.load(Ordering::SeqCst), 2);
    }

    /// An install that did not finish (a full disk) is tried again at the next check, as a
    /// download that did not finish is; one that fails again is refused for the run, rather
    /// than fetched and installed again at every check.
    #[gpui::test]
    async fn a_failed_install_waits_for_the_next_check(cx: &mut TestAppContext) {
        let folder = bundle();
        let (http, _) = host(|| manifest("0.3.0"));
        let installer = Arc::new(FakeInstaller::default());
        *installer.archive.lock().unwrap() = Some(archive("0.3.0"));
        *installer.install_fails.lock().unwrap() = Some(InstallError::Failed("disk full".into()));
        let updater = updater(
            options(MAC, &folder.path().join("Omnigraph Studio.app")),
            http,
            installer.clone(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.set_automatic(true, cx));
        cx.executor().advance_clock(FIRST_CHECK);
        cx.run_until_parked();
        assert_eq!(installer.installed.lock().unwrap().len(), 1);
        cx.executor().advance_clock(CHECK_EVERY);
        cx.run_until_parked();
        assert_eq!(installer.downloads.load(Ordering::SeqCst), 2, "tried again");
        assert_eq!(installer.installed.lock().unwrap().len(), 2);
        // Failed twice, it is refused: not fetched again at every check, and the reason shows.
        let UpdateState::Available { reason, .. } = state(&updater, cx) else {
            panic!("{:?}", state(&updater, cx));
        };
        assert_eq!(
            reason.as_deref(),
            Some("Couldn't install 0.3.0: disk full.")
        );
        cx.executor().advance_clock(CHECK_EVERY);
        cx.run_until_parked();
        assert_eq!(installer.downloads.load(Ordering::SeqCst), 2);
    }

    #[gpui::test]
    async fn turning_updates_off_stops_a_download_in_the_background(cx: &mut TestAppContext) {
        let folder = bundle();
        let (http, _) = host(|| manifest("0.3.0"));
        let installer = Arc::new(FakeInstaller::default());
        *installer.archive.lock().unwrap() = Some(archive("0.3.0"));
        let (open, gate) = oneshot::channel();
        *installer.gate.lock().unwrap() = Some(gate);
        let updater = updater(
            options(MAC, &folder.path().join("Omnigraph Studio.app")),
            http,
            installer.clone(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.set_automatic(true, cx));
        cx.executor().advance_clock(FIRST_CHECK);
        cx.run_until_parked();
        assert!(matches!(
            state(&updater, cx),
            UpdateState::Downloading { .. }
        ));
        updater.update(cx, |updater, cx| updater.set_automatic(false, cx));
        cx.run_until_parked();
        assert_eq!(state(&updater, cx), UpdateState::Idle);
        assert!(open.send(()).is_err(), "the download was dropped");
        cx.run_until_parked();
        assert!(installer.installed.lock().unwrap().is_empty());
    }

    #[gpui::test]
    async fn a_download_the_person_asked_for_goes_on_with_updates_off(cx: &mut TestAppContext) {
        let folder = bundle();
        let (http, _) = host(|| manifest("0.3.0"));
        let installer = Arc::new(FakeInstaller::default());
        *installer.archive.lock().unwrap() = Some(archive("0.3.0"));
        let (open, gate) = oneshot::channel();
        *installer.gate.lock().unwrap() = Some(gate);
        let updater = updater(
            options(MAC, &folder.path().join("Omnigraph Studio.app")),
            http,
            installer.clone(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        updater.update(cx, |updater, cx| updater.set_automatic(false, cx));
        open.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(
            state(&updater, cx),
            UpdateState::Ready {
                build: version("0.3.0")
            }
        );
    }

    /// A newer version offered as a download stays offered when a later check fails, in the
    /// background or asked for: being offline says nothing about the release.
    #[gpui::test]
    async fn a_failed_check_leaves_the_newer_version_offered(cx: &mut TestAppContext) {
        let folder = bundle();
        let answer = Arc::new(Mutex::new(manifest("0.3.0")));
        let served = answer.clone();
        let (http, _) = host(move || served.lock().unwrap().clone());
        let updater = updater(
            options("linux-x86_64", &folder.path().join("Omnigraph Studio.app")),
            http,
            Arc::default(),
            cx,
        );
        let offered = UpdateState::Available {
            build: version("0.3.0"),
            reason: None,
        };
        updater.update(cx, |updater, cx| updater.set_automatic(true, cx));
        cx.executor().advance_clock(FIRST_CHECK);
        cx.run_until_parked();
        assert_eq!(state(&updater, cx), offered);
        *answer.lock().unwrap() = "<html>Not Found</html>".into();
        cx.executor().advance_clock(CHECK_EVERY);
        cx.run_until_parked();
        assert_eq!(
            state(&updater, cx),
            offered,
            "a background failure says nothing"
        );
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        assert!(matches!(state(&updater, cx), UpdateState::Failed { .. }));
        cx.executor().advance_clock(SAID_FOR);
        cx.run_until_parked();
        assert_eq!(
            state(&updater, cx),
            offered,
            "and once said, the offer is back"
        );
    }

    #[gpui::test]
    async fn a_bundle_studio_cannot_replace_offers_the_download(cx: &mut TestAppContext) {
        let (http, _) = host(|| manifest("0.3.0"));
        let installer = Arc::new(FakeInstaller::default());
        let updater = updater(
            options(
                MAC,
                Path::new("/Volumes/Omnigraph Studio/Omnigraph Studio.app"),
            ),
            http,
            installer.clone(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        let UpdateState::Available { reason, .. } = state(&updater, cx) else {
            panic!("{:?}", state(&updater, cx));
        };
        assert_eq!(
            reason.as_deref(),
            Some("Move Omnigraph Studio to Applications to update it.")
        );
        assert_eq!(installer.downloads.load(Ordering::SeqCst), 0);
    }

    #[gpui::test]
    async fn linux_and_a_build_without_the_update_key_only_tell(cx: &mut TestAppContext) {
        let folder = bundle();
        let app = folder.path().join("Omnigraph Studio.app");
        let mut no_key = feed(UpdateChannel::Stable);
        no_key.public_key = None;
        for (options, feed) in [
            (options("linux-x86_64", &app), feed(UpdateChannel::Stable)),
            (options(MAC, &app), no_key),
        ] {
            let (http, _) = host(|| manifest("0.3.0"));
            let installer = Arc::new(FakeInstaller::default());
            let updater = cx.new(|_| Updater::new(options, feed, http, installer.clone()));
            updater.update(cx, |updater, cx| updater.check(cx));
            cx.run_until_parked();
            assert_eq!(
                state(&updater, cx),
                UpdateState::Available {
                    build: version("0.3.0"),
                    reason: None
                }
            );
            assert_eq!(installer.downloads.load(Ordering::SeqCst), 0);
        }
    }

    #[gpui::test]
    async fn a_check_that_fails_is_said_only_when_asked(cx: &mut TestAppContext) {
        let folder = bundle();
        let (http, _) = host(|| "<html>Not Found</html>".into());
        let updater = updater(
            options(MAC, &folder.path().join("Omnigraph Studio.app")),
            http,
            Arc::default(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.set_automatic(true, cx));
        cx.executor().advance_clock(FIRST_CHECK);
        cx.run_until_parked();
        assert_eq!(state(&updater, cx), UpdateState::Idle);
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        let UpdateState::Failed { message } = state(&updater, cx) else {
            panic!("{:?}", state(&updater, cx));
        };
        assert!(
            message.starts_with("Couldn't check for updates: "),
            "{message}"
        );
    }

    #[gpui::test]
    async fn a_manifest_over_its_cap_is_refused(cx: &mut TestAppContext) {
        let folder = bundle();
        let (http, _) = host(|| format!("{} {}", manifest("0.3.0"), " ".repeat(64 * 1024)));
        let updater = updater(
            options(MAC, &folder.path().join("Omnigraph Studio.app")),
            http,
            Arc::default(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        assert!(matches!(state(&updater, cx), UpdateState::Failed { .. }));
    }

    #[gpui::test]
    async fn a_host_that_does_not_answer_is_given_up_on(cx: &mut TestAppContext) {
        let folder = bundle();
        let http = FakeHttpClient::create(|_| futures::future::pending());
        let updater = updater(
            options(MAC, &folder.path().join("Omnigraph Studio.app")),
            http,
            Arc::default(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        assert_eq!(state(&updater, cx), UpdateState::Checking);
        cx.executor().advance_clock(CHECK_TIMEOUT);
        cx.run_until_parked();
        assert!(matches!(state(&updater, cx), UpdateState::Failed { .. }));
    }

    #[gpui::test]
    async fn asking_during_a_download_joins_it(cx: &mut TestAppContext) {
        let folder = bundle();
        let (http, requests) = host(|| manifest("0.3.0"));
        let installer = Arc::new(FakeInstaller::default());
        *installer.archive.lock().unwrap() = Some(archive("0.3.0"));
        let (open, gate) = oneshot::channel();
        *installer.gate.lock().unwrap() = Some(gate);
        let updater = updater(
            options(MAC, &folder.path().join("Omnigraph Studio.app")),
            http,
            installer.clone(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        open.send(()).unwrap();
        cx.run_until_parked();
        assert!(matches!(state(&updater, cx), UpdateState::Ready { .. }));
        assert_eq!(installer.downloads.load(Ordering::SeqCst), 1);
    }

    #[gpui::test]
    async fn the_setting_starts_and_stops_the_schedule(cx: &mut TestAppContext) {
        cx.update(studio_settings::init_test);
        let folder = bundle();
        let (http, requests) = host(|| manifest("0.2.1"));
        cx.update(|cx| {
            init_with(
                options(MAC, &folder.path().join("Omnigraph Studio.app")),
                http,
                Arc::new(FakeInstaller::default()),
                cx,
            )
        });
        assert!(cx.update(|cx| Updater::global(cx).is_some()));
        cx.executor().advance_clock(FIRST_CHECK);
        cx.run_until_parked();
        assert_eq!(requests.load(Ordering::SeqCst), 1, "on by default");
        cx.update(|cx| {
            cx.update_global::<studio_settings::StudioSettings, _>(|settings, _| {
                settings.studio.auto_update = false;
            })
        });
        cx.executor().advance_clock(2 * CHECK_EVERY);
        cx.run_until_parked();
        assert_eq!(requests.load(Ordering::SeqCst), 1, "off stops the schedule");
    }

    #[gpui::test]
    async fn the_release_notes_and_download_follow_the_newer_version(cx: &mut TestAppContext) {
        let (http, _) = host(|| manifest("0.3.0"));
        let updater = updater(
            options("linux-x86_64", Path::new("/opt/studio")),
            http,
            Arc::default(),
            cx,
        );
        updater.read_with(cx, |updater, _| {
            assert!(
                updater
                    .release_notes_url()
                    .ends_with("/releases/tag/v0.2.1")
            );
        });
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        updater.read_with(cx, |updater, _| {
            assert!(
                updater
                    .release_notes_url()
                    .ends_with("/releases/tag/v0.3.0")
            );
            assert!(
                updater
                    .download_url()
                    .ends_with("/omnigraph-studio-linux-x86_64.tar.gz")
            );
        });
    }

    /// A release host answering each address as `answer` says, a status and a body, and
    /// recording the addresses asked.
    fn host_by_address(
        answer: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
    ) -> (Arc<dyn HttpClient>, Arc<Mutex<Vec<String>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let answer = Arc::new(answer);
        let http = FakeHttpClient::create(move |request| {
            let url = request.uri().to_string();
            seen.lock().unwrap().push(url.clone());
            let (status, body) = answer(&url);
            async move {
                Ok(Response::builder()
                    .status(status)
                    .body(AsyncBody::from(body))
                    .unwrap())
            }
        });
        (http, asked)
    }

    const STABLE_MANIFEST: &str =
        "https://github.com/ModernRelay/omnigraph-studio/releases/latest/download/latest.json";
    const EDGE_MANIFEST: &str =
        "https://github.com/ModernRelay/omnigraph-studio/releases/download/edge/latest.json";

    /// The channel is only which manifest is read: the same check reads stable's or edge's.
    #[gpui::test]
    async fn the_channel_picks_the_manifest(cx: &mut TestAppContext) {
        let folder = bundle();
        let (http, asked) = host_by_address(|_| (200, manifest("0.2.1")));
        let updater = updater_on(
            UpdateChannel::Edge,
            options(MAC, &folder.path().join("Omnigraph Studio.app")),
            http,
            Arc::default(),
            cx,
        );
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        updater.update(cx, |updater, cx| {
            updater.set_feed(feed(UpdateChannel::Stable), cx)
        });
        cx.run_until_parked();
        assert_eq!(*asked.lock().unwrap(), [EDGE_MANIFEST, STABLE_MANIFEST]);
        assert_eq!(
            updater.read_with(cx, |updater, _| updater.channel()),
            UpdateChannel::Stable
        );
    }

    /// Edge's version may stay put: a later build of the running version is an update, and
    /// the bundle must be that build.
    #[gpui::test]
    async fn on_edge_a_later_build_of_one_version_is_an_update(cx: &mut TestAppContext) {
        let folder = bundle();
        let app = folder.path().join("Omnigraph Studio.app");
        let mut on_edge = options(MAC, &app);
        on_edge.running = built("0.5.0", 100);
        let (http, _) = host(|| edge_manifest("0.5.0", 200));
        let installer = Arc::new(FakeInstaller::default());
        *installer.archive.lock().unwrap() = Some(archive_of("0.5.0", "200"));
        let updater = updater_on(UpdateChannel::Edge, on_edge, http, installer.clone(), cx);
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        assert_eq!(
            state(&updater, cx),
            UpdateState::Ready {
                build: built("0.5.0", 200)
            }
        );
        assert_eq!(*installer.installed.lock().unwrap(), [app]);
    }

    #[gpui::test]
    async fn on_edge_the_same_or_an_earlier_build_is_up_to_date(cx: &mut TestAppContext) {
        let folder = bundle();
        for (published, ahead_of) in [(200, None), (150, Some(built("0.5.0", 150)))] {
            let mut on_edge = options(MAC, &folder.path().join("Omnigraph Studio.app"));
            on_edge.running = built("0.5.0", 200);
            let (http, _) = host(move || edge_manifest("0.5.0", published));
            let installer = Arc::new(FakeInstaller::default());
            let updater = updater_on(UpdateChannel::Edge, on_edge, http, installer.clone(), cx);
            updater.update(cx, |updater, cx| updater.check(cx));
            cx.run_until_parked();
            assert_eq!(state(&updater, cx), UpdateState::UpToDate { ahead_of });
            assert_eq!(installer.downloads.load(Ordering::SeqCst), 0);
        }
    }

    /// A signed bundle of an earlier build, served under a later build's manifest, is not
    /// installed: the bundle's build must be the manifest's.
    #[gpui::test]
    async fn an_edge_download_of_another_build_is_refused(cx: &mut TestAppContext) {
        let folder = bundle();
        let mut on_edge = options(MAC, &folder.path().join("Omnigraph Studio.app"));
        on_edge.running = built("0.5.0", 100);
        let (http, _) = host(|| edge_manifest("0.5.0", 200));
        let installer = Arc::new(FakeInstaller::default());
        *installer.archive.lock().unwrap() = Some(archive_of("0.5.0", "150"));
        let updater = updater_on(UpdateChannel::Edge, on_edge, http, installer.clone(), cx);
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        let UpdateState::Available { build, reason } = state(&updater, cx) else {
            panic!("{:?}", state(&updater, cx));
        };
        assert_eq!(build, built("0.5.0", 200));
        assert_eq!(
            reason.as_deref(),
            Some("The 0.5.0 (0000000) download is another build of 0.5.0 and was not installed.")
        );
        assert!(installer.installed.lock().unwrap().is_empty());
    }

    /// Choosing stable on an edge build checks stable at once and says what it found: a stable
    /// release older than this build is not offered, and the next one newer than it is.
    #[gpui::test]
    async fn switching_from_edge_to_stable_never_downgrades_and_says_so(cx: &mut TestAppContext) {
        let folder = bundle();
        let stable = Arc::new(Mutex::new(manifest("0.4.17")));
        let served = stable.clone();
        let (http, _) = host_by_address(move |url| {
            if url == STABLE_MANIFEST {
                (200, served.lock().unwrap().clone())
            } else {
                (200, edge_manifest("0.5.0", 200))
            }
        });
        let installer = Arc::new(FakeInstaller::default());
        *installer.archive.lock().unwrap() = Some(archive("0.5.1"));
        let mut on_edge = options(MAC, &folder.path().join("Omnigraph Studio.app"));
        on_edge.running = built("0.5.0", 200);
        let updater = updater_on(UpdateChannel::Edge, on_edge, http, installer.clone(), cx);
        updater.update(cx, |updater, cx| updater.set_automatic(true, cx));
        updater.update(cx, |updater, cx| {
            updater.set_feed(feed(UpdateChannel::Stable), cx)
        });
        cx.run_until_parked();
        assert_eq!(
            state(&updater, cx),
            UpdateState::UpToDate {
                ahead_of: Some(version("0.4.17"))
            },
            "said at once, though the person did not press Check for Updates"
        );
        // A stable release of this build's version from an earlier commit is no update either.
        *stable.lock().unwrap() = manifest("0.5.0").replacen(
            "{",
            r#"{"commit": {"sha": "0000000000000000000000000000000000000100", "time": 100},"#,
            1,
        );
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        assert_eq!(
            state(&updater, cx),
            UpdateState::UpToDate {
                ahead_of: Some(built("0.5.0", 100))
            }
        );
        // Nor is one of this version whose manifest, from before channels, names no commit: it
        // cannot be told newer, so it is not offered.
        *stable.lock().unwrap() = manifest("0.5.0");
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        assert_eq!(
            state(&updater, cx),
            UpdateState::UpToDate { ahead_of: None }
        );
        assert_eq!(
            installer.downloads.load(Ordering::SeqCst),
            0,
            "no downgrade"
        );
        cx.executor().advance_clock(SAID_FOR);
        cx.run_until_parked();
        assert_eq!(state(&updater, cx), UpdateState::Idle);
        *stable.lock().unwrap() = manifest("0.5.1");
        cx.executor().advance_clock(FIRST_CHECK + CHECK_EVERY);
        cx.run_until_parked();
        assert_eq!(
            state(&updater, cx),
            UpdateState::Ready {
                build: version("0.5.1")
            },
            "the next stable release newer than this build"
        );
    }

    /// A channel with no manifest, as edge is when its build could not be signed, offers
    /// nothing, says so when asked, and takes back what an earlier check offered.
    #[gpui::test]
    async fn no_manifest_means_nothing_is_offered(cx: &mut TestAppContext) {
        let folder = bundle();
        let published = Arc::new(Mutex::new(Some(edge_manifest("0.5.0", 200))));
        let served = published.clone();
        let (http, _) = host_by_address(move |_| match served.lock().unwrap().clone() {
            Some(manifest) => (200, manifest),
            None => (404, "Not Found".into()),
        });
        let mut on_edge = options("linux-x86_64", &folder.path().join("Omnigraph Studio.app"));
        on_edge.running = built("0.5.0", 100);
        let installer = Arc::new(FakeInstaller::default());
        let updater = updater_on(UpdateChannel::Edge, on_edge, http, installer.clone(), cx);
        updater.update(cx, |updater, cx| updater.set_automatic(true, cx));
        cx.executor().advance_clock(FIRST_CHECK);
        cx.run_until_parked();
        assert!(matches!(state(&updater, cx), UpdateState::Available { .. }));
        *published.lock().unwrap() = None;
        cx.executor().advance_clock(CHECK_EVERY);
        cx.run_until_parked();
        assert_eq!(
            state(&updater, cx),
            UpdateState::Idle,
            "nothing offered, and nothing said unasked"
        );
        updater.update(cx, |updater, cx| updater.check(cx));
        cx.run_until_parked();
        assert_eq!(state(&updater, cx), UpdateState::NothingSigned);
        cx.executor().advance_clock(SAID_FOR);
        cx.run_until_parked();
        assert_eq!(state(&updater, cx), UpdateState::Idle);
        assert_eq!(installer.downloads.load(Ordering::SeqCst), 0);
    }

    /// `update.channel` picks the feed: changing it checks the new channel once, and other
    /// settings' changes check nothing.
    #[gpui::test]
    async fn the_setting_picks_the_channel(cx: &mut TestAppContext) {
        cx.update(studio_settings::init_test);
        let folder = bundle();
        let (http, asked) = host_by_address(|_| (200, manifest("0.2.1")));
        cx.update(|cx| {
            cx.update_global::<studio_settings::StudioSettings, _>(|settings, _| {
                settings.studio.auto_update = false;
            });
            init_with(
                options(MAC, &folder.path().join("Omnigraph Studio.app")),
                http,
                Arc::new(FakeInstaller::default()),
                cx,
            )
        });
        let updater = cx.update(|cx| Updater::global(cx).unwrap());
        assert_eq!(
            updater.read_with(cx, |updater, _| updater.channel()),
            UpdateChannel::Stable,
            "stable by default"
        );
        cx.update(|cx| {
            cx.update_global::<studio_settings::StudioSettings, _>(|settings, _| {
                settings.update.channel = UpdateChannel::Edge;
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            cx.update_global::<studio_settings::StudioSettings, _>(|settings, _| {
                settings.studio.show_performance = false;
            })
        });
        cx.run_until_parked();
        assert_eq!(*asked.lock().unwrap(), [EDGE_MANIFEST]);
        assert_eq!(
            updater.read_with(cx, |updater, _| updater.channel()),
            UpdateChannel::Edge
        );
    }
}
