//! The updater's item at the right of the status bar (spec 017, "What the person sees"):
//! absent while there is nothing to say.

use gpui::{Action, Context, Entity, Render, Subscription, Window};
use studio_actions::update::{DownloadUpdate, RestartToUpdate, ViewReleaseNotes};
use studio_settings::UpdateChannel;
use studio_ui::ds::Tipped as _;
use studio_update::{Build, UpdateState, Updater};
use ui::prelude::*;

/// What the item shows for a state.
pub(crate) struct Shown {
    pub text: String,
    /// A button's label and the action it runs.
    pub button: Option<(String, Box<dyn Action>)>,
    /// What the button does, where its label does not say.
    pub tip: Option<String>,
    /// Release Notes beside the button, for an update Studio does not install itself.
    pub notes: bool,
    /// Work under way that the person asked for: a spinner before the text. Work in the
    /// background shows its text alone, so nothing moves on screen unasked (constitution VII).
    pub busy: bool,
    pub error: bool,
}

pub(crate) fn shown(
    state: &UpdateState,
    running: &Build,
    channel: UpdateChannel,
    asked: bool,
) -> Option<Shown> {
    let said = |text: String, busy: bool| Shown {
        text,
        button: None,
        tip: None,
        notes: false,
        busy: busy && asked,
        error: false,
    };
    // A build is named by its version, and by its commit too beside a build of the running
    // version, as an edge build is (spec 057).
    let name = |build: &Build| build.name_beside(running);
    let channel = channel.name();
    Some(match state {
        UpdateState::Idle => return None,
        UpdateState::Checking => said("Checking for updates…".into(), true),
        UpdateState::UpToDate { ahead_of: None } => said(
            format!("Omnigraph Studio {} is up to date", running.version),
            false,
        ),
        UpdateState::UpToDate {
            ahead_of: Some(newest),
        } => said(
            format!(
                "This build is newer than the latest {channel} release, {}. Studio will offer \
                 the next one newer than it.",
                name(newest)
            ),
            false,
        ),
        UpdateState::NothingSigned => said(
            format!("The {channel} channel has no signed build to offer."),
            false,
        ),
        UpdateState::Downloading {
            build,
            percent: Some(percent),
        } => said(format!("Downloading {} · {percent}%", name(build)), true),
        UpdateState::Downloading { build, .. } => {
            said(format!("Downloading {}…", name(build)), true)
        }
        UpdateState::Installing { build } => said(format!("Installing {}…", name(build)), true),
        UpdateState::Ready { build } => Shown {
            text: String::new(),
            button: Some((
                format!("Restart to update to {}", name(build)),
                RestartToUpdate.boxed_clone(),
            )),
            tip: None,
            notes: false,
            busy: false,
            error: false,
        },
        UpdateState::Available { build, reason } => Shown {
            text: reason
                .clone()
                .unwrap_or_else(|| format!("{} is available", name(build))),
            button: Some(("Download".into(), DownloadUpdate.boxed_clone())),
            tip: Some(format!("Open the {} download in your browser", name(build))),
            notes: true,
            busy: false,
            error: false,
        },
        UpdateState::Failed { message } => Shown {
            error: true,
            ..said(message.clone(), false)
        },
        UpdateState::Off => said("Updates are off in a development build.".into(), false),
    })
}

/// Whether the item has anything to say: the workspace leaves it and its rule out otherwise.
/// Asked at each frame of the workspace, so it reads the state alone: every state but
/// [`UpdateState::Idle`] says something ([`shown`]).
pub(crate) fn says_something(updater: &Updater) -> bool {
    !matches!(updater.state(), UpdateState::Idle)
}

/// Draws the updater's state; drawn again only when that state changes (the updater notifies
/// on a change, a download at most once per whole percent).
pub(crate) struct UpdateStatus {
    updater: Entity<Updater>,
    _observe: Subscription,
}

impl UpdateStatus {
    pub fn new(updater: Entity<Updater>, cx: &mut Context<Self>) -> Self {
        let _observe = cx.observe(&updater, |_, _, cx| cx.notify());
        Self { updater, _observe }
    }
}

impl Render for UpdateStatus {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let updater = self.updater.read(cx);
        let Some(shown) = shown(
            updater.state(),
            updater.running(),
            updater.channel(),
            updater.asked(),
        ) else {
            return div().into_any_element();
        };
        let text = shown.text;
        h_flex()
            .debug_selector(|| "update-status".into())
            .flex_none()
            .gap(px(studio_ui::ds::space::XS))
            .items_center()
            .when(shown.busy, |item| item.child(studio_ui::ds::spinner()))
            .when(!text.is_empty(), |item| {
                item.child(if shown.error {
                    studio_ui::ds::text::error(text).single_line()
                } else {
                    studio_ui::ds::text::meta(text).single_line()
                })
            })
            .children(shown.button.map(|(label, action)| {
                studio_ui::ds::button("update-action", label)
                    .when_some(shown.tip, |button, tip| {
                        button.tip(studio_ui::ds::tooltip(tip))
                    })
                    .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
            }))
            .when(shown.notes, |item| {
                item.child(
                    studio_ui::ds::button("update-notes", "Release Notes").on_click(
                        |_, window, cx| window.dispatch_action(ViewReleaseNotes.boxed_clone(), cx),
                    ),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use semver::Version;
    use studio_update::Commit;

    fn running() -> Build {
        Build::of(Version::new(0, 2, 1))
    }

    fn v(version: &str) -> Build {
        Build::of(Version::parse(version).unwrap())
    }

    fn text(state: UpdateState) -> Option<(String, Option<String>, bool)> {
        shown(&state, &running(), UpdateChannel::Stable, true)
            .map(|shown| (shown.text, shown.button.map(|(label, _)| label), shown.busy))
    }

    #[test]
    fn work_in_the_background_shows_its_progress_without_a_spinner() {
        let downloading = UpdateState::Downloading {
            build: v("0.3.0"),
            percent: Some(42),
        };
        let shown = shown(&downloading, &running(), UpdateChannel::Stable, false).unwrap();
        assert_eq!(shown.text, "Downloading 0.3.0 · 42%");
        assert!(!shown.busy);
    }

    /// An update Studio does not install itself offers its download, saying it opens in the
    /// browser, and its release notes beside it (spec 017, Linux and Windows).
    #[test]
    fn an_update_to_download_offers_its_release_notes() {
        let available = UpdateState::Available {
            build: v("0.3.0"),
            reason: None,
        };
        let shown = shown(&available, &running(), UpdateChannel::Stable, false).unwrap();
        assert!(shown.notes);
        assert_eq!(
            shown.tip.as_deref(),
            Some("Open the 0.3.0 download in your browser")
        );
        let ready = UpdateState::Ready { build: v("0.3.0") };
        assert!(
            !super::shown(&ready, &running(), UpdateChannel::Stable, false)
                .unwrap()
                .notes
        );
    }

    #[test]
    fn each_state_says_what_the_spec_says() {
        let v = || v("0.3.0");
        assert_eq!(text(UpdateState::Idle), None);
        assert_eq!(
            text(UpdateState::Checking),
            Some(("Checking for updates…".into(), None, true))
        );
        assert_eq!(
            text(UpdateState::UpToDate { ahead_of: None }),
            Some(("Omnigraph Studio 0.2.1 is up to date".into(), None, false))
        );
        assert_eq!(
            text(UpdateState::Downloading {
                build: v(),
                percent: Some(42)
            }),
            Some(("Downloading 0.3.0 · 42%".into(), None, true))
        );
        assert_eq!(
            text(UpdateState::Downloading {
                build: v(),
                percent: None
            }),
            Some(("Downloading 0.3.0…".into(), None, true))
        );
        assert_eq!(
            text(UpdateState::Installing { build: v() }),
            Some(("Installing 0.3.0…".into(), None, true))
        );
        assert_eq!(
            text(UpdateState::Ready { build: v() }),
            Some((
                String::new(),
                Some("Restart to update to 0.3.0".into()),
                false
            ))
        );
        assert_eq!(
            text(UpdateState::Available {
                build: v(),
                reason: None
            }),
            Some(("0.3.0 is available".into(), Some("Download".into()), false))
        );
        assert_eq!(
            text(UpdateState::Available {
                build: v(),
                reason: Some("Move Omnigraph Studio to Applications to update it.".into())
            }),
            Some((
                "Move Omnigraph Studio to Applications to update it.".into(),
                Some("Download".into()),
                false
            ))
        );
        assert_eq!(
            text(UpdateState::Failed {
                message: "Couldn't check for updates: offline.".into()
            }),
            Some(("Couldn't check for updates: offline.".into(), None, false))
        );
        assert_eq!(
            text(UpdateState::Off),
            Some((
                "Updates are off in a development build.".into(),
                None,
                false
            ))
        );
    }

    /// On edge the version may be the running one's: the build is named by its commit too, and
    /// an edge build that chose stable hears that it stays until a newer stable release; a
    /// channel with no manifest says it has nothing signed (spec 057).
    #[test]
    fn channels_say_which_build_and_why_none_is_offered() {
        let at = |time: u64| Build {
            version: Version::new(0, 5, 0),
            commit: Some(Commit {
                sha: format!("{time:x}{}", "0".repeat(32)),
                time,
            }),
        };
        let running = at(0x1a2b3c4d);
        let said = |state: UpdateState, channel| {
            shown(&state, &running, channel, true).map(|shown| {
                let label = shown.button.map(|(label, _)| label);
                (shown.text, label)
            })
        };
        assert_eq!(
            said(
                UpdateState::Ready {
                    build: at(0x2b3c4d5e)
                },
                UpdateChannel::Edge
            ),
            Some((
                String::new(),
                Some("Restart to update to 0.5.0 (2b3c4d5)".into())
            ))
        );
        assert_eq!(
            said(
                UpdateState::Downloading {
                    build: v("0.6.0"),
                    percent: Some(7)
                },
                UpdateChannel::Edge
            ),
            Some(("Downloading 0.6.0 · 7%".into(), None)),
            "a new version is named by its version alone"
        );
        assert_eq!(
            said(
                UpdateState::UpToDate {
                    ahead_of: Some(v("0.4.17"))
                },
                UpdateChannel::Stable
            ),
            Some((
                "This build is newer than the latest stable release, 0.4.17. Studio will \
                 offer the next one newer than it."
                    .into(),
                None
            ))
        );
        assert_eq!(
            said(
                UpdateState::UpToDate {
                    ahead_of: Some(at(0x0a0b0c0d))
                },
                UpdateChannel::Edge
            ),
            Some((
                "This build is newer than the latest edge release, 0.5.0 (a0b0c0d). Studio \
                 will offer the next one newer than it."
                    .into(),
                None
            ))
        );
        assert_eq!(
            said(UpdateState::NothingSigned, UpdateChannel::Edge),
            Some((
                "The edge channel has no signed build to offer.".into(),
                None
            ))
        );
    }
}
