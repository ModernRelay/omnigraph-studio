//! The About window (spec 002, "About"): Studio's icon, name, version and licence, as a Mac
//! app's About panel shows them.

use std::sync::Arc;

use gpui::{
    App, AppContext as _, Bounds, Context, FocusHandle, Image, ImageFormat, Render,
    TitlebarOptions, Window, WindowBounds, WindowOptions, img, size,
};
use studio_actions::workspace::CloseActiveItem;
use studio_ui::ds;
use ui::prelude::*;

/// The icon the Linux bundle installs: the Modern Relay mark on its tile.
const ICON: &[u8] = include_bytes!("../../../resources/linux/omnigraph-studio.png");
const COPYRIGHT: &str = "Copyright © 2026 Modern Relay";
const LICENCE: &str = "Free software under the GNU GPL, version 3 or later.";

pub(crate) fn version_line() -> String {
    format!("Version {}", env!("CARGO_PKG_VERSION"))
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
    crate::after_opening(vec![(opening, ())], |_, _| {}, cx);
}

pub(crate) struct AboutWindow {
    focus_handle: FocusHandle,
    icon: Arc<Image>,
}

impl AboutWindow {
    pub(crate) fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            icon: Arc::new(Image::from_bytes(ImageFormat::Png, ICON.to_vec())),
        }
    }
}

impl Render for AboutWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                    .child(ds::text::body(version_line())),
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
    fn the_version_line_names_this_build() {
        assert_eq!(
            version_line(),
            format!("Version {}", env!("CARGO_PKG_VERSION"))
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
        for part in ["about-icon", "about-name", "about-version", "about-licence"] {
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
