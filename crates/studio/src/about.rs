//! The About window (spec 002, "About"): Studio's icon, name, version and licence, as a Mac
//! app's About panel shows them, with the build's commit and the update channel it follows
//! (spec 057).

use std::sync::Arc;

use gpui::{
    App, AppContext as _, Bounds, Context, FocusHandle, Image, ImageFormat, Render, Subscription,
    TitlebarOptions, Window, WindowBounds, WindowOptions, img, size,
};
use studio_actions::workspace::CloseActiveItem;
use studio_settings::{StudioSettings, UpdateChannel};
use studio_ui::ds;
use studio_update::Build;
use ui::prelude::*;

/// The icon the Linux bundle installs: the Modern Relay mark on its tile.
const ICON: &[u8] = include_bytes!("../../../resources/linux/omnigraph-studio.png");
const COPYRIGHT: &str = "Copyright © 2026 Modern Relay";
const LICENCE: &str = "Free software under the GNU GPL, version 3 or later.";

/// The build's version, and its commit beside it when it was built from a Git checkout, as
/// every release is.
pub(crate) fn version_line(build: &Build) -> String {
    match build.short_commit() {
        Some(commit) => format!("Version {} ({commit})", build.version),
        None => format!("Version {}", build.version),
    }
}

/// The channel the updater follows (`update.channel`).
pub(crate) fn channel_line(channel: UpdateChannel) -> String {
    format!("Updates from the {} channel", channel.name())
}

/// Opens the About window, or brings the open one forward: once the windows being opened are
/// open, as one of them may be About ([`crate::when_windows_open`]).
pub(crate) fn open_about(cx: &mut App) {
    crate::when_windows_open(cx, open_or_raise);
}

fn open_or_raise(cx: &mut App) {
    if let Some(open) = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<AboutWindow>())
    {
        open.update(cx, |_, window, _| window.activate_window())
            .ok();
        return;
    }
    let bounds = Bounds::centered(
        None,
        size(px(ds::size::ABOUT_WIDTH), px(ds::size::ABOUT_HEIGHT)),
        cx,
    );
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("About Omnigraph Studio".into()),
            // On macOS the window's title bar draws over its content, which leaves room for it.
            // Elsewhere GPUI then draws no title bar at all, and this window draws no drag area
            // or close control of its own, so it keeps the system's.
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: None,
        }),
        is_resizable: false,
        is_minimizable: false,
        app_id: Some("com.modernrelay.omnigraph-studio".into()),
        ..Default::default()
    };
    let opening = cx.open_window(options, |window, cx| {
        let about = cx.new(|cx| AboutWindow::new(window, cx));
        let focus = about.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        about
    });
    crate::after_opening(opening, |_, _| {}, cx);
}

pub(crate) struct AboutWindow {
    focus_handle: FocusHandle,
    icon: Arc<Image>,
    build: Build,
    /// The channel line follows the setting while the window is open.
    _settings: Subscription,
}

impl AboutWindow {
    pub(crate) fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            icon: Arc::new(Image::from_bytes(ImageFormat::Png, ICON.to_vec())),
            build: Build::this(),
            _settings: cx.observe_global::<StudioSettings>(|_, cx| cx.notify()),
        }
    }
}

impl Render for AboutWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let channel = cx
            .try_global::<StudioSettings>()
            .map(|settings| settings.update.channel)
            .unwrap_or_default();
        v_flex()
            .key_context("AboutWindow")
            .track_focus(&self.focus_handle)
            // Escape and Cmd-W close it, as a Mac About panel closes. Cmd-W is File → Close
            // Tab's key, whose action macOS sends before the keymap sees the key.
            .on_action(cx.listener(|_, _: &menu::Cancel, window, _| window.remove_window()))
            .on_action(cx.listener(|_, _: &CloseActiveItem, window, _| window.remove_window()))
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(ds::space::XS))
            .bg(ds::surface::window(cx))
            .child(
                div()
                    .debug_selector(|| "about-icon".into())
                    .child(img(self.icon.clone()).size(px(ds::size::ABOUT_ICON))),
            )
            .child(
                div()
                    .pt(px(ds::space::SM))
                    .debug_selector(|| "about-name".into())
                    .child(ds::text::title("Omnigraph Studio")),
            )
            .child(
                div()
                    .debug_selector(|| "about-version".into())
                    .child(ds::text::body(version_line(&self.build))),
            )
            .child(
                div()
                    .debug_selector(|| "about-channel".into())
                    .child(ds::text::meta(channel_line(channel))),
            )
            // One line under the version while Studio offers the waitlist (spec 047).
            .when(command_palette::waitlist::offered_now(cx), |about| {
                about.child(command_palette::waitlist::note(
                    command_palette::waitlist::Surface::About,
                    command_palette::waitlist::PREVIEW_SHORT,
                ))
            })
            .child(
                v_flex()
                    .items_center()
                    .pt(px(ds::space::SM))
                    .debug_selector(|| "about-licence".into())
                    .child(ds::text::meta(COPYRIGHT))
                    .child(ds::text::meta(LICENCE)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn init(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
        });
    }

    fn about_windows(cx: &mut TestAppContext) -> usize {
        cx.update(|cx| {
            cx.windows()
                .into_iter()
                .filter(|window| window.downcast::<AboutWindow>().is_some())
                .count()
        })
    }

    #[test]
    fn the_version_line_names_this_build_and_its_commit() {
        let version = semver::Version::new(0, 5, 0);
        assert_eq!(version_line(&Build::of(version.clone())), "Version 0.5.0");
        let built = Build {
            version,
            commit: Some(studio_update::Commit {
                sha: "21c82e48b9236d5e4594c9d483445ed605c2e125".into(),
                time: 1797505852,
            }),
        };
        assert_eq!(version_line(&built), "Version 0.5.0 (21c82e4)");
        assert!(
            version_line(&Build::this())
                .starts_with(&format!("Version {}", env!("CARGO_PKG_VERSION")))
        );
    }

    /// About says which channel the updater follows, and follows the setting while open.
    #[gpui::test]
    fn the_window_shows_the_channel(cx: &mut TestAppContext) {
        init(cx);
        let (about, cx): (_, &mut VisualTestContext) = cx.add_window_view(AboutWindow::new);
        cx.run_until_parked();
        assert!(cx.debug_bounds("about-channel").is_some());
        assert_eq!(
            channel_line(UpdateChannel::Stable),
            "Updates from the stable channel"
        );
        let notified = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = notified.clone();
        let _observe =
            cx.update(|_, cx| cx.observe(&about, move |_, _| counted.set(counted.get() + 1)));
        cx.update(|_, cx| {
            gpui::BorrowAppContext::update_global::<StudioSettings, _>(cx, |settings, _| {
                settings.update.channel = UpdateChannel::Edge;
            })
        });
        cx.run_until_parked();
        assert!(notified.get() > 0, "drawn again for the new channel");
        assert_eq!(
            channel_line(UpdateChannel::Edge),
            "Updates from the edge channel"
        );
    }

    #[gpui::test]
    fn about_shows_one_window_however_often_it_is_asked(cx: &mut TestAppContext) {
        init(cx);
        cx.update(open_about);
        cx.update(open_about);
        cx.run_until_parked();
        assert_eq!(about_windows(cx), 1);
    }

    #[gpui::test]
    fn the_window_shows_the_icon_name_version_and_licence(cx: &mut TestAppContext) {
        init(cx);
        let (_, cx): (_, &mut VisualTestContext) = cx.add_window_view(AboutWindow::new);
        cx.run_until_parked();
        for part in [
            "about-icon",
            "about-name",
            "about-version",
            "about-channel",
            "about-licence",
        ] {
            assert!(cx.debug_bounds(part).is_some(), "{part} was not drawn");
        }
    }

    /// One line under the version offers the waitlist while Studio offers it, and none once
    /// signed in to an organization (spec 047).
    #[gpui::test]
    fn the_window_offers_the_waitlist_by_its_rule(cx: &mut TestAppContext) {
        init(cx);
        let (registry, _) = cx.update(graph_store::ConnectionRegistry::init_for_tests);
        let cloud = cx.new(|cx| {
            let mut plane =
                graph_store::ControlPlane::new(studio_settings::OMNIGRAPH_CLOUD.into(), None, cx);
            plane.set_default_for_test(true, cx);
            plane
        });
        registry.update(cx, |registry, _| {
            registry.control_planes = vec![cloud.clone()]
        });
        let (about, cx): (_, &mut VisualTestContext) = cx.add_window_view(AboutWindow::new);
        cx.run_until_parked();
        let note = cx
            .debug_bounds("waitlist-link-about")
            .expect("the waitlist line");
        cx.simulate_click(note.center(), gpui::Modifiers::none());
        assert_eq!(
            cx.opened_url().as_deref(),
            Some(
                command_palette::waitlist::url(command_palette::waitlist::Surface::About).as_str()
            )
        );
        cloud.update(cx, |plane, cx| {
            plane.signed_in_for_test(
                vec![control_client::OrganizationSummary {
                    organization_id: "org_1".into(),
                    name: Some("Acme".into()),
                }],
                Vec::new(),
                cx,
            )
        });
        about.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(cx.debug_bounds("waitlist-link-about").is_none());
    }

    /// Cmd-W is File → Close Tab's key, and macOS sends the menu's action before the keymap
    /// sees the key: the window closes on that action too.
    #[gpui::test]
    fn close_tab_closes_it(cx: &mut TestAppContext) {
        init(cx);
        cx.update(open_about);
        cx.run_until_parked();
        let window = cx.update(|cx| {
            cx.windows()
                .into_iter()
                .find_map(|window| window.downcast::<AboutWindow>())
                .unwrap()
        });
        window
            .update(cx, |_, window, cx| {
                window.dispatch_action(Box::new(studio_actions::workspace::CloseActiveItem), cx)
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(about_windows(cx), 0);
    }

    #[gpui::test]
    fn escape_closes_it(cx: &mut TestAppContext) {
        init(cx);
        cx.update(open_about);
        cx.run_until_parked();
        let window = cx.update(|cx| {
            cx.windows()
                .into_iter()
                .find_map(|window| window.downcast::<AboutWindow>())
                .unwrap()
        });
        window
            .update(cx, |_, window, cx| {
                window.dispatch_action(Box::new(menu::Cancel), cx)
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(about_windows(cx), 0);
    }
}
