//! What the person is looking at, as Studio tells the agent with a message (spec 056, "The
//! agent knows it's in Studio"): one window of the workspace snapshot (spec 055), the window the
//! message was sent from, as `omnigraph-studio view --window` describes it, by identifiers
//! only; and the chip on the person's message that says what was shared. The snapshot is the
//! one source: the chip is derived from it, never described apart.

use gpui::{AnyWindowHandle, App};
use studio_actions::Thing;
use studio_workspace::workspace_snapshot::{
    LeftOut, SnapshotRevision, WindowSnapshot, Within, WorkspaceSnapshot, window_id,
};

/// What the chip under a message says when pointed at: one short sentence. How to share
/// nothing (turn off Settings › Control) is in spec 056, and the status bar's mark leads there.
pub(crate) const SHARED_ABOUT: &str = "Sent to the agent by name, never rows.";

/// The most the description of one window takes as JSON, within what a message's context may
/// add ([`agent_provider::Budget::context_bytes`]) with the words around it.
const DESCRIBED_BYTES: usize = agent_provider::BUDGET.context_bytes - 512;

/// The longest name the chip gives a thing, in characters.
const CHIP_CHARS: usize = 80;

/// `window` as the snapshot describes it now, with its revision; none when the snapshot does
/// not describe it (closed, or no workspace).
pub(crate) fn window_now(window: AnyWindowHandle, cx: &mut App) -> Option<WorkspaceSnapshot> {
    let snapshot = SnapshotRevision::global(cx).update(cx, |revision, cx| revision.snapshot(cx));
    snapshot.of_window(&window_id(window))
}

/// `now` as the agent is given it: within what a message's context may add, its longest lists
/// cut first and what was left out said ([`WorkspaceSnapshot::within`]).
pub(crate) fn within(now: &WorkspaceSnapshot) -> Within {
    now.within(DESCRIBED_BYTES)
}

/// Whether `now` describes what `was` did: an unchanged revision is the same, and a revision
/// that rose for another window's change leaves this one's description as it was.
pub(crate) fn same(was: &WorkspaceSnapshot, now: &WorkspaceSnapshot) -> bool {
    was.revision == now.revision
        || WorkspaceSnapshot {
            revision: 0,
            ..was.clone()
        } == WorkspaceSnapshot {
            revision: 0,
            ..now.clone()
        }
}

/// What the chip on the person's message says was shared: the tab in front of the window's
/// active pane, by its thing and view (or the graph's name where no tab shows a thing), and the
/// branch, as "Looking at: Person table, main"; and how much was left out to fit, as
/// " · 1,213 items left out". Which lists gave way is the agent's to read in the description.
pub(crate) fn chip(described: &WorkspaceSnapshot, left_out: &[LeftOut]) -> String {
    let Some(window) = described.windows.first() else {
        return "Looking at: nothing Studio could describe".to_owned();
    };
    let shown = front_tab(window).or_else(|| graph_name(window));
    let parts: Vec<String> = shown.into_iter().chain(window.branch.clone()).collect();
    let looking = if parts.is_empty() {
        "Looking at: a window with no graph".to_owned()
    } else {
        format!("Looking at: {}", parts.join(", "))
    };
    match left_out.iter().map(|list| list.count).sum::<usize>() {
        0 => looking,
        1 => format!("{looking} · 1 item left out"),
        count => format!(
            "{looking} · {} items left out",
            studio_ui::group_digits(count)
        ),
    }
}

/// The tab in front of `window`'s active pane, by its thing and view: "Person table".
fn front_tab(window: &WindowSnapshot) -> Option<String> {
    let pane = window.panes.get(window.active_pane)?;
    let tab = pane.tabs.get(pane.active?)?;
    let thing = match tab.thing.as_ref()? {
        Thing::Schema => "Schema".to_owned(),
        Thing::Type(name) => name.clone(),
        Thing::Node { type_name, id } => format!("{type_name} {id}"),
        Thing::Branch(name) => format!("Branch {name}"),
        Thing::Commit(id) => format!("Commit {}", studio_ui::text::cut(id, 8)),
    };
    let thing = studio_ui::text::cut(&thing, CHIP_CHARS);
    Some(match tab.view {
        Some(view) => format!("{thing} {}", view.label().to_lowercase()),
        None => thing,
    })
}

/// The name of the graph `window` shows: the last part of its key.
fn graph_name(window: &WindowSnapshot) -> Option<String> {
    let key = window.graph.as_deref()?;
    let name = key.rsplit('/').next().unwrap_or(key);
    Some(studio_ui::text::cut(name, CHIP_CHARS))
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_actions::ViewKind;
    use studio_workspace::workspace_snapshot::{PaneSnapshot, TabSnapshot};

    fn window(tabs: Vec<TabSnapshot>, active: Option<usize>) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            revision: 3,
            windows: vec![WindowSnapshot {
                id: "window:1".into(),
                focused: true,
                graph: Some("server:http://127.0.0.1:8787/people".into()),
                branch: Some("main".into()),
                cli: None,
                schema: None,
                behind: Vec::new(),
                active_pane: 0,
                panes: vec![PaneSnapshot { active, tabs }],
            }],
            ..WorkspaceSnapshot::default()
        }
    }

    fn chip_of(described: &WorkspaceSnapshot) -> String {
        chip(described, &[])
    }

    fn tab(thing: Option<Thing>, view: Option<ViewKind>) -> TabSnapshot {
        TabSnapshot {
            id: "tab:1".into(),
            thing,
            view,
            link: None,
            at_commit: None,
            unsaved: false,
        }
    }

    /// The chip names the tab in front by its thing and view, then the branch; the graph where
    /// no tab shows a thing.
    #[test]
    fn the_chip_says_what_is_in_front() {
        let person = tab(Some(Thing::Type("Person".into())), Some(ViewKind::Table));
        assert_eq!(
            chip_of(&window(vec![person.clone()], Some(0))),
            "Looking at: Person table, main"
        );
        let node = tab(
            Some(Thing::Node {
                type_name: "Person".into(),
                id: "ada".into(),
            }),
            Some(ViewKind::Page),
        );
        assert_eq!(
            chip_of(&window(vec![person, node], Some(1))),
            "Looking at: Person ada page, main"
        );
        assert_eq!(
            chip_of(&window(vec![tab(None, None)], Some(0))),
            "Looking at: people, main"
        );
        assert_eq!(
            chip_of(&window(Vec::new(), None)),
            "Looking at: people, main"
        );
    }

    /// How much was left out to fit is said after what is in front, as one count of items: the
    /// chip stays one short line, however many kinds of list gave way.
    #[test]
    fn the_chip_says_what_was_left_out() {
        let canvas = tab(
            Some(Thing::Node {
                type_name: "Topic".into(),
                id: "topic-01084".into(),
            }),
            Some(ViewKind::Canvas),
        );
        let left_out = |path: &str, count| LeftOut {
            path: path.into(),
            count,
        };
        assert_eq!(
            chip(
                &window(vec![canvas], Some(0)),
                &[
                    left_out("/windows/0/schema/nodes/0/properties", 2),
                    left_out("/windows/0/panes/0/tabs/0/shows/canvas/relationships", 1208),
                    left_out("/windows/0/schema/nodes/1/properties", 3),
                    left_out("/windows/0/schema/nodes", 4),
                    left_out("/others", 1),
                ]
            ),
            "Looking at: Topic topic-01084 canvas, main · 1,218 items left out"
        );
        assert_eq!(
            chip(
                &window(Vec::new(), None),
                &[left_out("/windows/0/schema/nodes", 1)]
            ),
            "Looking at: people, main · 1 item left out"
        );
    }

    /// The same description is the same, whatever the revision; a change is not.
    #[test]
    fn a_risen_revision_with_the_same_window_is_the_same() {
        let was = window(Vec::new(), None);
        let mut now = was.clone();
        now.revision = 9;
        assert!(same(&was, &now));
        now.windows[0].branch = Some("review".into());
        assert!(!same(&was, &now));
    }
}
