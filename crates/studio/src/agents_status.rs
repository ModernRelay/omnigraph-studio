//! The status bar's "Agents can control Studio" (spec 055, What the person sees): shown while
//! the person lets agents control Studio (`agents.control`), so it is never on unseen. A click
//! opens the setting, where it is turned off.

use gpui::{Context, Render, WeakEntity, Window};
use studio_ui::ds::Tipped as _;
use studio_workspace::Workspace;
use ui::prelude::*;

/// What the item says.
pub(crate) const LABEL: &str = "Agents can control Studio";

pub(crate) struct AgentsStatus {
    workspace: WeakEntity<Workspace>,
}

impl AgentsStatus {
    pub fn new(workspace: WeakEntity<Workspace>) -> Self {
        Self { workspace }
    }
}

impl Render for AgentsStatus {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let workspace = self.workspace.clone();
        studio_ui::ds::button("agents-control", LABEL)
            .start_icon(Icon::new(IconName::Sparkle))
            .tip(studio_ui::ds::tooltip(
                "A program you run, such as a coding agent, can open and show things here and save views. It cannot write a graph. Click to change it in Settings › Agents.",
            ))
            .on_click(move |_, window, cx| {
                workspace
                    .update(cx, |workspace, cx| {
                        if let Some(view) = crate::open_settings(workspace, window, cx) {
                            view.update(cx, |view, cx| {
                                view.show_section(crate::settings_view::AGENTS, window, cx)
                            });
                        }
                    })
                    .ok();
            })
    }
}
