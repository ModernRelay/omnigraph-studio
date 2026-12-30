//! Branches, review and merge (spec 008): the branch list, a branch's changes as an outline of
//! types and entities beside each entity's whole record, decisions on them that undo what was
//! rejected and merge the rest (spec 054), merge outcomes and conflicts.
//!
//! Layer 5 (`docs/architecture.md`). Plans: `specs/008-branches-review-merge/plan.md`,
//! `specs/054-review-decisions/plan.md`.

mod answers;
mod branches;
mod conflicts;
mod decisions;
mod edit;
mod scope_menu;
mod summary;
mod view;

use gpui::{App, AppContext as _};
use studio_workspace::{PanelPosition, Workspace};
use ui::IconName;

use branches::BranchList;
use view::open_review;

/// Registers this surface with every new workspace.
pub fn init(cx: &mut App) {
    studio_workspace::register_item_kind(cx, "review", |data, workspace, window, cx| {
        let field = |name: &str| data.get(name).and_then(|value| value.as_str());
        if let (Some(branch), Some(target)) = (field("branch"), field("target")) {
            open_review(workspace, branch.to_owned(), target.to_owned(), window, cx);
        }
    });
    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        let Some(window) = window else { return };
        let handle = cx.entity().downgrade();
        let session = workspace.session().cloned();
        let list = cx.new(|cx| BranchList::new(handle, session, window, cx));
        let view: gpui::AnyView = list.clone().into();
        workspace.add_panel(
            PanelPosition::Left,
            "branches",
            "Branches",
            IconName::GitBranch,
            view.clone(),
            cx,
        );
        // The list draws only the rows in view, sized from whichever dock it is in.
        workspace.set_panel_scrolls_itself(&view, cx);
        // Its button carries a dot while the graph has a branch besides main.
        workspace.set_panel_attention("branches", &list, BranchList::attention, cx);
        branches::register(workspace);
    })
    .detach();
}
