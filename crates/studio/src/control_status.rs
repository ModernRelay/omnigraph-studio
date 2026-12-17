//! The status bar's control item (spec 055, What the person sees): shown while the person lets
//! other programs control Studio (`control.enabled`), so it is never on unseen. Idle it says
//! "Control on". While a program's actions run, and for `activity::SETTLE` after, it says who
//! asked and what, by the action's title in the registry, and how it ended; a burst of calls is
//! one count. A click lists the recent actions, with Studio's control settings below them.
//!
//! Both are views of one source, the control socket's stream of actions
//! (`studio_control::activity`). Nothing here moves: the item changes its words and nothing
//! else, so there is nothing for reduced motion to stop and nothing that flashes.

use std::time::Instant;

use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render, Subscription,
    Task, WeakEntity, Window,
};
use studio_control::activity::{self, Activity, Glance, Outcome};
use studio_ui::ds::Tipped as _;
use studio_workspace::Workspace;
use ui::{PopoverMenu, prelude::*};

/// The most characters the item's line takes; its tooltip says the rest.
const LINE_MAX_CHARS: usize = 60;

/// Whether the item is shown: while other programs may control Studio.
pub(crate) fn shown(cx: &App) -> bool {
    studio_control::enabled(cx)
}

pub(crate) struct ControlStatus {
    workspace: WeakEntity<Workspace>,
    activity: Entity<Activity>,
    /// Draws the item again when its burst settles, the one moment it changes by itself.
    settle: Option<(Instant, Task<()>)>,
    _observe: Subscription,
}

impl ControlStatus {
    pub fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let activity = Activity::global(cx);
        let _observe = cx.observe(&activity, |_, _, cx| cx.notify());
        Self {
            workspace,
            activity,
            settle: None,
            _observe,
        }
    }

    /// The item's line and tooltip now.
    pub(crate) fn words(&self, cx: &App) -> (String, Option<String>, Glance) {
        let now = studio_ui::motion::now(cx);
        let glance = activity::glance(self.activity.read(cx).records().iter(), now);
        let (line, tip) = activity::words(&glance);
        (line, tip, glance)
    }

    /// Draws the item again once the shown burst settles.
    fn settle_at(&mut self, glance: &Glance, cx: &mut Context<Self>) {
        let at = match glance {
            Glance::Burst(burst) => burst.settles_at,
            Glance::Idle => None,
        };
        let Some(at) = at else {
            self.settle = None;
            return;
        };
        if self.settle.as_ref().is_some_and(|(due, _)| *due == at) {
            return;
        }
        let wait = at.saturating_duration_since(studio_ui::motion::now(cx));
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        });
        self.settle = Some((at, task));
    }
}

/// `text` cut to `max` characters with an ellipsis.
fn cut(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{}…", head.trim_end())
    } else {
        head
    }
}

impl Render for ControlStatus {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (line, tip, glance) = self.words(cx);
        self.settle_at(&glance, cx);
        let declined = matches!(
            &glance,
            Glance::Burst(burst) if burst.declined > 0 && burst.running == 0
        );
        let tip = tip.unwrap_or_else(|| {
            "Programs you run, such as a coding agent, can open and show things here and save views through Studio's local control socket. They cannot write a graph. Click for what they did recently.".to_owned()
        });
        let here = window_id(window);
        let workspace = self.workspace.clone();
        let activity = self.activity.clone();
        h_flex().debug_selector(|| "control-status".into()).child(
            PopoverMenu::new("control-status-menu")
                .trigger(
                    studio_ui::ds::button("control-status", cut(&line, LINE_MAX_CHARS))
                        .start_icon(Icon::new(if declined {
                            IconName::Warning
                        } else {
                            IconName::Sparkle
                        }))
                        .tip(studio_ui::ds::tooltip(tip)),
                )
                .menu(move |window, cx| {
                    let (workspace, activity, here) =
                        (workspace.clone(), activity.clone(), here.clone());
                    Some(cx.new(|cx| RecentActions::new(workspace, activity, here, window, cx)))
                })
                .anchor(gpui::Anchor::BottomRight),
        )
    }
}

/// The window's id as the control socket names it.
fn window_id(window: &Window) -> String {
    studio_workspace::workspace_snapshot::window_id(window.window_handle())
}

/// The list of recent actions, newest first, with the way to Studio's control settings.
pub(crate) struct RecentActions {
    workspace: WeakEntity<Workspace>,
    activity: Entity<Activity>,
    here: String,
    focus_handle: FocusHandle,
    _observe: Subscription,
}

impl RecentActions {
    fn new(
        workspace: WeakEntity<Workspace>,
        activity: Entity<Activity>,
        here: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let _observe = cx.observe(&activity, |_, _, cx| cx.notify());
        Self {
            workspace,
            activity,
            here,
            focus_handle: cx.focus_handle(),
            _observe,
        }
    }

    /// Each row's two lines, newest first.
    pub(crate) fn rows(&self, cx: &App) -> Vec<(String, String, bool)> {
        let now = studio_ui::motion::now(cx);
        self.activity
            .read(cx)
            .records()
            .iter()
            .rev()
            .map(|record| {
                let (title, detail) = activity::row(record, now, &self.here);
                let declined = matches!(record.outcome, Some(Outcome::Declined(_)));
                (title, detail, declined)
            })
            .collect()
    }
}

impl EventEmitter<DismissEvent> for RecentActions {}

impl Focusable for RecentActions {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RecentActions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows(cx);
        let empty = rows.is_empty();
        let workspace = self.workspace.clone();
        studio_ui::ds::menu::menu_surface(v_flex(), cx)
            .debug_selector(|| "control-recent".into())
            .track_focus(&self.focus_handle)
            .key_context("menu")
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .w(px(studio_ui::ds::size::POPOVER_MAX))
            .py(px(studio_ui::ds::space::XS))
            .child(studio_ui::ds::menu::menu_header("What programs did".into()))
            .when(empty, |list| {
                list.child(
                    div()
                        .px(px(studio_ui::ds::space::SM))
                        .py(px(studio_ui::ds::space::XS))
                        .child(studio_ui::ds::text::meta(
                            "No program has run an action since Studio started.",
                        )),
                )
            })
            .child(
                v_flex()
                    .id("control-recent-rows")
                    .max_h(px(studio_ui::ds::size::LIST_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .children(rows.into_iter().map(|(title, detail, declined)| {
                        v_flex()
                            .px(px(studio_ui::ds::space::SM))
                            .py(px(studio_ui::ds::space::XS))
                            .child(studio_ui::ds::text::body(title).single_line())
                            .child(if declined {
                                studio_ui::ds::text::error_note(detail)
                            } else {
                                studio_ui::ds::text::meta(detail)
                            })
                    })),
            )
            .child(studio_ui::ds::menu::menu_separator(cx))
            .child(
                div().px(px(studio_ui::ds::space::XS)).child(
                    studio_ui::ds::button("control-settings", "Control settings…")
                        .full_width()
                        .on_click(cx.listener(move |_, _, window, cx| {
                            cx.emit(DismissEvent);
                            workspace
                                .update(cx, |workspace, cx| {
                                    if let Some(view) = crate::open_settings(workspace, window, cx)
                                    {
                                        view.update(cx, |view, cx| {
                                            view.show_section(
                                                crate::settings_view::CONTROL,
                                                window,
                                                cx,
                                            )
                                        });
                                    }
                                })
                                .ok();
                        })),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};
    use studio_workspace::Workspace;

    use super::*;

    /// A window whose status bar holds the control item, as Studio adds it, with other programs
    /// let in; and the item.
    fn window(cx: &mut TestAppContext) -> (Entity<ControlStatus>, &mut VisualTestContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            studio_settings::keep_changes_in_memory(cx);
            studio_settings::update(cx, |settings| settings.control.enabled = true);
        });
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        let item = workspace.update(cx, |workspace, cx| {
            let this = cx.entity().downgrade();
            let item = cx.new(|cx| ControlStatus::new(this, cx));
            workspace.add_status_item(item.clone().into(), shown, cx);
            item
        });
        cx.run_until_parked();
        (item, cx)
    }

    fn drawn(cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.debug_bounds("control-status").is_some()
    }

    /// The item is in the status bar while other programs may control Studio, and gone once the
    /// person turns that off.
    #[gpui::test]
    fn turning_control_off_hides_the_item(cx: &mut TestAppContext) {
        let (item, cx) = window(cx);
        assert!(drawn(cx), "shown while control is on");
        assert_eq!(
            item.read_with(cx, |item, cx| item.words(cx).0),
            "Control on"
        );
        cx.update(|_, cx| studio_settings::update(cx, |settings| settings.control.enabled = false));
        cx.run_until_parked();
        assert!(!drawn(cx), "hidden once it is off");
    }

    /// A burst of calls is one count in the item, which says "Control on" again once it has
    /// settled, drawn again at that moment by itself.
    #[gpui::test]
    fn a_burst_shows_as_a_count_then_settles(cx: &mut TestAppContext) {
        let (item, cx) = window(cx);
        let activity = cx.update(|_, cx| Activity::global(cx));
        for action in [
            "studio_graph::OpenType",
            "studio_graph::ShowSetInCards",
            "studio_graph::OpenAsTable",
        ] {
            cx.update(|_, cx| {
                let now = studio_ui::motion::now(cx);
                activity.update(cx, |activity, cx| {
                    let id = activity.begin("claude".into(), action, now, cx);
                    activity.end(id, Outcome::Done, now, cx);
                });
            });
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(300));
            cx.run_until_parked();
        }
        assert_eq!(
            item.read_with(cx, |item, cx| item.words(cx).0),
            "claude: 3 actions · done"
        );
        cx.executor().advance_clock(activity::SETTLE);
        cx.run_until_parked();
        assert_eq!(
            item.read_with(cx, |item, cx| item.words(cx).0),
            "Control on"
        );
    }

    #[test]
    fn a_long_line_is_cut_with_an_ellipsis() {
        assert_eq!(cut("Control on", LINE_MAX_CHARS), "Control on");
        let long = "a".repeat(80);
        assert_eq!(cut(&long, 10), format!("{}…", "a".repeat(10)));
    }
}
