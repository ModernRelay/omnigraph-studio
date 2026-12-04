//! The agent panel (spec 011): an external agent over the Agent Client Protocol, which reaches
//! the graph with the omnigraph CLI through a gateway Studio runs for each conversation
//! (spec 013). The agent is never given the person's token, and its changes land only on a
//! branch of its own, each shown as a card; with "Ask before writes" on, each waits until the
//! person allows it.
//!
//! Layer 5 (`docs/architecture.md`). Plan: `specs/011-agent-panel/plan.md`.

pub mod cli;
mod cli_home;
mod codex;
mod confined;
mod connection;
mod gateway;
mod gateway_rules;
mod gateway_tls;
mod host;
#[cfg(test)]
mod json_schema;
mod launch;
mod panel;
mod program;
mod requester;
mod sessions;
mod sessions_panel;
mod skill;
mod ui_tools;

pub use launch::launch_agent;
pub use panel::PRESETS;
pub use sessions::{forget_conversations, index_path, refile_conversations};
pub use ui_tools::{UiToolEndpoint, UiToolEntry};

use gpui::{App, AppContext as _};
use studio_actions::agent::{Ask, NewConversation, OpenAgent, OpenConversation, ShowConversations};
use studio_workspace::{PanelPosition, Workspace};
use ui::IconName;

/// The argument that starts Studio's executable as the agent's launcher, which runs the agent
/// without Omnigraph's credentials in its environment where there is no `env -u` (spec 013).
pub const LAUNCH_COMMAND: &str = "launch-agent";

pub fn init(cx: &mut App) {
    // Agents run with the login shell's PATH (spec 011); read it before the first one starts.
    program::warm();
    // The agent's CLI is looked for first where `omnigraph_cli` says, now and after each change.
    follow_cli_setting(cx);
    cx.observe_global::<studio_settings::StudioSettings>(follow_cli_setting)
        .detach();
    // A restored tab comes back with its conversation.
    studio_workspace::register_item_kind(cx, "agent", |data, workspace, window, cx| {
        match data.get("session").and_then(|id| id.as_str()) {
            Some(id) => panel::open_session(workspace, id.to_owned(), false, window, cx),
            None => panel::new_conversation(workspace, window, cx),
        };
    });
    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        if let Some(window) = window {
            let handle = cx.entity().downgrade();
            let list = cx.new(|cx| sessions_panel::SessionsPanel::new(handle, window, cx));
            let actions = cx.new(|cx| sessions_panel::SessionsActions::new(&list, cx));
            workspace.add_panel(
                PanelPosition::Left,
                sessions_panel::PANEL_ID,
                "Conversations",
                IconName::ZedAssistant,
                list.into(),
                cx,
            );
            workspace.set_panel_actions(sessions_panel::PANEL_ID, actions.into(), cx);
        }
        workspace.register_action(|workspace, _: &OpenAgent, window, cx| {
            if workspace.session().is_none() {
                no_graph(workspace, cx);
                return;
            }
            panel::open(workspace, window, cx);
        });
        workspace.register_action(|workspace, _: &NewConversation, window, cx| {
            if workspace.session().is_none() {
                no_graph(workspace, cx);
                return;
            }
            panel::new_conversation(workspace, window, cx);
        });
        workspace.register_action(|workspace, action: &OpenConversation, window, cx| {
            panel::open_session(
                workspace,
                action.session.clone(),
                action.preview,
                window,
                cx,
            );
        });
        workspace.register_action(|workspace, _: &ShowConversations, _window, cx| {
            workspace.activate_panel(sessions_panel::PANEL_ID, cx);
        });
        workspace.register_action(|workspace, action: &Ask, window, cx| {
            if let Some(panel) = panel::open(workspace, window, cx) {
                // What is asked is work in that tab: a preview tab holding it stays.
                workspace.keep_tab(panel.entity_id());
                let text = action.text.clone();
                panel.update(cx, |panel, cx| panel.send_text(text, window, cx));
            }
        });
    })
    .detach();
}

/// Takes the `omnigraph_cli` setting as the first place the agent's CLI is looked for
/// ([`cli::configured`]).
fn follow_cli_setting(cx: &mut App) {
    let named = cx
        .try_global::<studio_settings::StudioSettings>()
        .and_then(|settings| settings.omnigraph_cli.as_deref());
    cli::set_configured(named);
}

/// The agent works on the graph in front: with none open, the Agent action says so and offers
/// to open one, rather than doing nothing (spec 029).
fn no_graph(workspace: &mut Workspace, cx: &mut gpui::Context<Workspace>) {
    workspace.show_toast_with_action(
        studio_workspace::ToastKind::Info,
        "Open a graph first: the agent works on the graph in front.",
        "Open a graph…",
        Box::new(studio_actions::workspace::OpenGraph),
        cx,
    );
}
