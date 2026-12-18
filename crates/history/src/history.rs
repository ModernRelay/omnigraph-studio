//! Commit history (spec 009): a lane graph of a branch's commits and each commit's changes.
//!
//! Layer 5 (`docs/architecture.md`). Plan: `specs/009-history/plan.md`.

mod commit_note;
mod commit_view;
mod commits_panel;
mod counts;
mod lanes;
mod merged;
mod node_view;
mod view;

use gpui::{App, AppContext as _};
use studio_actions::graph::{OpenBranchHistory, OpenCommit, OpenHistory, ShowNodeHistory};
use studio_workspace::Workspace;

use node_view::{NodeHistoryView, node_history_key};
use view::{HistoryView, history_key};

/// Registers this surface with every new workspace.
pub fn init(cx: &mut App) {
    studio_workspace::register_item_kind(cx, "history", |data, workspace, window, cx| {
        let (Some(session), Some(branch)) = (
            workspace.session().cloned(),
            data.get("branch").and_then(|branch| branch.as_str()),
        ) else {
            return;
        };
        let branch = branch.to_owned();
        workspace.open_item::<HistoryView>(history_key(&branch), window, cx, |window, cx| {
            HistoryView::new(session, branch, window, cx)
        });
    });
    studio_workspace::register_item_kind(cx, "commit", |data, workspace, window, cx| {
        let (Some(session), Some(id)) = (
            workspace.session().cloned(),
            data.get("commit_id").and_then(|id| id.as_str()),
        ) else {
            return;
        };
        // Read once shown: a tab behind another reads nothing at start.
        let id = id.to_owned();
        workspace.open_item::<commit_view::CommitView>(
            commit_view::commit_key(&id),
            window,
            cx,
            |_, cx| commit_view::CommitView::when_shown(session, id, cx),
        );
    });
    // A node's history (spec 046), restored with the workspace; it reads once shown.
    studio_workspace::register_item_kind(cx, "node_history", |data, workspace, window, cx| {
        let text = |key: &str| data.get(key).and_then(|v| v.as_str()).map(str::to_owned);
        let (Some(session), Some(type_name), Some(id)) =
            (workspace.session().cloned(), text("type_name"), text("id"))
        else {
            return;
        };
        let label = text("label");
        workspace.open_item::<NodeHistoryView>(
            node_history_key(&type_name, &id),
            window,
            cx,
            |_, cx| NodeHistoryView::new(session, type_name, id, label, cx),
        );
    });
    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        // The newest commits of every branch, in the left dock (spec 026).
        if let Some(window) = window {
            let handle = cx.entity().downgrade();
            let session = workspace.session().cloned();
            let panel = cx.new(|cx| commits_panel::CommitsPanel::new(handle, session, window, cx));
            workspace.add_panel(
                studio_workspace::PanelPosition::Left,
                commits_panel::COMMITS_PANEL,
                "Commits",
                ui::IconName::GitCommit,
                panel.clone().into(),
                cx,
            );
            workspace.set_panel_scrolls_itself(&panel.into(), cx);
        }
        workspace.register_action(|workspace, _: &OpenHistory, window, cx| {
            let Some(session) = workspace.session().cloned() else {
                return;
            };
            let branch = session.read(cx).branch.clone();
            workspace.open_item::<HistoryView>(history_key(&branch), window, cx, |window, cx| {
                HistoryView::new(session, branch, window, cx)
            });
        });
        workspace.register_action(|workspace, action: &OpenBranchHistory, window, cx| {
            // A branch the graph does not have declines, rather than opening a history that
            // cannot be read (agent stress test, 2026-12-17).
            let (branch, preview) = (action.branch.clone(), action.preview);
            workspace.open_with_branch(branch.clone(), window, cx, move |workspace, window, cx| {
                let Some(session) = workspace.session().cloned() else {
                    return;
                };
                workspace.open_item_with::<HistoryView>(
                    history_key(&branch),
                    preview,
                    window,
                    cx,
                    |window, cx| HistoryView::new(session, branch, window, cx),
                );
            });
        });
        // A node's history (spec 046), its fourth view beside its page, tree and canvas.
        workspace.register_action(|workspace, action: &ShowNodeHistory, window, cx| {
            let Some(session) = workspace.session().cloned() else {
                return;
            };
            let (type_name, id) = (action.type_name.clone(), action.id.clone());
            workspace.open_item_with::<NodeHistoryView>(
                node_history_key(&type_name, &id),
                action.preview,
                window,
                cx,
                |_, cx| NodeHistoryView::new(session, type_name, id, None, cx),
            );
        });
        // A commit named by its id alone (a toast's, a parent link's): its tab reads it beside
        // its changes. History opens the commits it lists with the commit as listed.
        workspace.register_action(|workspace, action: &OpenCommit, window, cx| {
            let Some(session) = workspace.session().cloned() else {
                return;
            };
            let id = action.commit_id.clone();
            commit_view::open_in(workspace, session, id, None, action.preview, window, cx);
        });
    })
    .detach();
}
