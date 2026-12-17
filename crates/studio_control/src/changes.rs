//! What a call changed (spec 055, A call): the tabs opened and closed, the tab in front, and
//! the saved views created or changed, taken by comparing Studio before the call and after its
//! effects flush. An action needs no code of its own to say what it did.
//!
//! Tabs are compared by the items each window holds, of the graph it shows and the graphs open
//! behind it, never by the snapshot, which describes only the graph shown and is capped: a tab
//! that comes into view when its graph is shown again existed all along. A tab reopened from a
//! graph's saved state is the person's, and not one the call opened.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;
use studio_workspace::workspace_snapshot::{
    TabShows, TabSnapshot, WindowSnapshot, WorkspaceSnapshot,
};

/// The most ids each list of [`Changed`] holds; past it, `truncated` says so.
pub const MAX_LISTED: usize = 256;

/// Saved views, each by its graph's key and its id, as settings hold them.
pub type Views = BTreeMap<(String, String), Value>;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Changed {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tabs_opened: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tabs_closed: Vec<String>,
    /// Tabs open before and after whose description changed: what they show (`shows`), their
    /// thing, view, commit or unsaved work.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tabs_changed: Vec<String>,
    /// The window in front, or else the one the call acted in, and its tab in front, when
    /// either is not what it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<Focus>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub views_created: Vec<ViewRef>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub views_changed: Vec<ViewRef>,
    /// What the call did without, of what it was given, by the names of the view's fields: a
    /// view opened in a shape that cannot show all of it (cards show no grouping) leaves it out
    /// and says so here (spec 055).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<String>,
    /// What each tab opened or changed now shows, by its id: its `shows` as `view` gives it,
    /// taken from the same snapshot, so the answer and `view` cannot differ (spec 055). Work it
    /// has yet to do is in its `pending`, and the answer's.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub shows: BTreeMap<String, TabShows>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Focus {
    pub window: String,
    pub tab: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ViewRef {
    pub graph: String,
    pub id: String,
}

impl Changed {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The tabs Studio holds at one moment, by id, each with whether it was reopened from its
/// graph's saved state.
pub type Tabs = Vec<(String, bool)>;

/// Studio at one moment, as a call's answer compares it.
pub struct Moment<'a> {
    pub snapshot: &'a WorkspaceSnapshot,
    pub views: &'a Views,
    pub tabs: &'a Tabs,
}

/// The work still to land in the tabs a call opened or changed, in words, each naming its tab:
/// what each describes as pending
/// (`studio_workspace::workspace_snapshot::TabShows::pending`), as `after` holds it.
pub fn pending(after: &WorkspaceSnapshot, changed: &Changed) -> Vec<String> {
    after
        .windows
        .iter()
        .flat_map(|window| &window.panes)
        .flat_map(|pane| &pane.tabs)
        .filter(|tab| {
            changed.tabs_opened.contains(&tab.id) || changed.tabs_changed.contains(&tab.id)
        })
        .filter_map(|tab| {
            let work = tab.shows.as_ref()?.pending()?;
            Some(format!("{}: {work}", tab.id))
        })
        .collect()
}

/// What changed between `before` and `after`, for a call that acted in the window `acted`.
pub fn changed(before: Moment<'_>, after: Moment<'_>, acted: &str) -> Changed {
    let was: BTreeSet<&String> = before.tabs.iter().map(|(id, _)| id).collect();
    let now: BTreeSet<&String> = after.tabs.iter().map(|(id, _)| id).collect();
    let mut changed = Changed {
        tabs_opened: after
            .tabs
            .iter()
            .filter(|(id, restored)| !was.contains(id) && !restored)
            .map(|(id, _)| id.clone())
            .collect(),
        tabs_closed: before
            .tabs
            .iter()
            .filter(|(id, _)| !now.contains(id))
            .map(|(id, _)| id.clone())
            .collect(),
        tabs_changed: described_otherwise(before.snapshot, after.snapshot),
        focus: None,
        views_created: Vec::new(),
        views_changed: Vec::new(),
        left_out: Vec::new(),
        shows: BTreeMap::new(),
        truncated: false,
    };
    changed.shows = after
        .snapshot
        .windows
        .iter()
        .flat_map(|window| &window.panes)
        .flat_map(|pane| &pane.tabs)
        .filter(|tab| {
            changed.tabs_opened.contains(&tab.id) || changed.tabs_changed.contains(&tab.id)
        })
        .filter_map(|tab| Some((tab.id.clone(), tab.shows.clone()?)))
        .collect();
    let front_after = front(after.snapshot, acted);
    if front(before.snapshot, acted) != front_after {
        changed.focus = front_after;
    }
    for ((graph, id), view) in after.views {
        let key = (graph.clone(), id.clone());
        let named = ViewRef {
            graph: graph.clone(),
            id: id.clone(),
        };
        match before.views.get(&key) {
            None => changed.views_created.push(named),
            Some(was) if was != view => changed.views_changed.push(named),
            Some(_) => {}
        }
    }
    for list in [
        &mut changed.tabs_opened,
        &mut changed.tabs_closed,
        &mut changed.tabs_changed,
    ] {
        if list.len() > MAX_LISTED {
            list.truncate(MAX_LISTED);
            changed.truncated = true;
        }
    }
    for list in [&mut changed.views_created, &mut changed.views_changed] {
        if list.len() > MAX_LISTED {
            list.truncate(MAX_LISTED);
            changed.truncated = true;
        }
    }
    changed
}

/// The tabs both snapshots describe, each otherwise in `after` than in `before`.
fn described_otherwise(before: &WorkspaceSnapshot, after: &WorkspaceSnapshot) -> Vec<String> {
    let tabs = |snapshot: &WorkspaceSnapshot| -> BTreeMap<String, TabSnapshot> {
        snapshot
            .windows
            .iter()
            .flat_map(|window| &window.panes)
            .flat_map(|pane| &pane.tabs)
            .map(|tab| (tab.id.clone(), tab.clone()))
            .collect()
    };
    let was = tabs(before);
    tabs(after)
        .into_iter()
        .filter(|(id, tab)| was.get(id).is_some_and(|was| was != tab))
        .map(|(id, _)| id)
        .collect()
}

/// The window in front, or else the window `acted`, with its tab in front.
fn front(snapshot: &WorkspaceSnapshot, acted: &str) -> Option<Focus> {
    let window = snapshot
        .windows
        .iter()
        .find(|window| window.focused)
        .or_else(|| snapshot.windows.iter().find(|window| window.id == acted))?;
    Some(Focus {
        window: window.id.clone(),
        tab: tab_in_front(window),
    })
}

fn tab_in_front(window: &WindowSnapshot) -> Option<String> {
    let pane = window.panes.get(window.active_pane)?;
    Some(pane.tabs.get(pane.active?)?.id.clone())
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use studio_workspace::workspace_snapshot::{PaneSnapshot, TabSnapshot};

    use super::*;

    fn tab(id: u64) -> TabSnapshot {
        TabSnapshot {
            id: format!("tab:{id}"),
            thing: None,
            view: None,
            link: None,
            at_commit: None,
            unsaved: false,
            shows: None,
        }
    }

    fn window(tabs: &[u64], active: usize, focused: bool) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            windows: vec![WindowSnapshot {
                id: "window:1".into(),
                focused,
                graph: None,
                branch: None,
                server: None,
                behind: Vec::new(),
                active_pane: 0,
                panes: vec![PaneSnapshot {
                    active: Some(active),
                    tabs: tabs.iter().copied().map(tab).collect(),
                }],
            }],
            ..WorkspaceSnapshot::default()
        }
    }

    /// Tabs opened and closed, the tab in front, and views created and changed; nothing when
    /// nothing changed.
    #[test]
    fn a_call_says_what_it_changed() {
        let none = Views::new();
        let tabs = |ids: &[(u64, bool)]| -> Tabs {
            ids.iter()
                .map(|(id, restored)| (format!("tab:{id}"), *restored))
                .collect()
        };
        let moment = |snapshot, views, tabs| Moment {
            snapshot,
            views,
            tabs,
        };
        let before = window(&[1, 2], 0, false);
        let was = tabs(&[(1, false), (2, false)]);
        assert!(
            changed(
                moment(&before, &none, &was),
                moment(&before, &none, &was),
                "window:1"
            )
            .is_empty()
        );

        let after = window(&[1, 3], 1, false);
        let now = tabs(&[(1, false), (3, false), (4, true)]);
        let mut views = Views::new();
        views.insert(("g".into(), "v1".into()), json!({"name": "A"}));
        let mut renamed = views.clone();
        renamed.insert(("g".into(), "v1".into()), json!({"name": "B"}));
        renamed.insert(("g".into(), "v2".into()), json!({"name": "C"}));
        let changed = changed(
            moment(&before, &views, &was),
            moment(&after, &renamed, &now),
            "window:1",
        );
        assert_eq!(
            changed.tabs_opened,
            ["tab:3"],
            "not tab:4, reopened from saved state"
        );
        assert_eq!(changed.tabs_closed, ["tab:2"]);
        assert_eq!(
            changed.focus,
            Some(Focus {
                window: "window:1".into(),
                tab: Some("tab:3".into())
            })
        );
        assert_eq!(
            changed.views_created,
            [ViewRef {
                graph: "g".into(),
                id: "v2".into()
            }]
        );
        assert_eq!(
            changed.views_changed,
            [ViewRef {
                graph: "g".into(),
                id: "v1".into()
            }]
        );
        let json = serde_json::to_value(&changed).unwrap();
        assert!(json.get("truncated").is_none());
    }

    /// A tab that comes into view when its graph is shown again existed all along: neither
    /// opened nor closed, though the snapshot shows other tabs now.
    #[test]
    fn showing_a_parked_graph_opens_and_closes_nothing() {
        let none = Views::new();
        let held: Tabs = vec![("tab:1".into(), false), ("tab:2".into(), false)];
        let changed = changed(
            Moment {
                snapshot: &window(&[1], 0, false),
                views: &none,
                tabs: &held,
            },
            Moment {
                snapshot: &window(&[2], 0, false),
                views: &none,
                tabs: &held,
            },
            "window:1",
        );
        assert!(changed.tabs_opened.is_empty() && changed.tabs_closed.is_empty());
    }
}
