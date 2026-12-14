//! What a call changed (spec 055, A call): the tabs opened and closed, the tab in front, and
//! the saved views created or changed, taken by comparing what Studio describes before the
//! call and after its effects flush. An action needs no code of its own to say what it did.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;
use studio_workspace::workspace_snapshot::{WindowSnapshot, WorkspaceSnapshot};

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
    /// The window in front, or else the one the call acted in, and its tab in front, when
    /// either is not what it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<Focus>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub views_created: Vec<ViewRef>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub views_changed: Vec<ViewRef>,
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

/// What changed between `before` and `after`, for a call that acted in the window `acted`.
pub fn changed(
    before: (&WorkspaceSnapshot, &Views),
    after: (&WorkspaceSnapshot, &Views),
    acted: &str,
) -> Changed {
    let tabs = |snapshot: &WorkspaceSnapshot| -> Vec<String> {
        snapshot
            .windows
            .iter()
            .flat_map(|window| window.panes.iter())
            .flat_map(|pane| pane.tabs.iter().map(|tab| tab.id.clone()))
            .collect()
    };
    let (was, now) = (tabs(before.0), tabs(after.0));
    let was_set: BTreeSet<&String> = was.iter().collect();
    let now_set: BTreeSet<&String> = now.iter().collect();
    let mut changed = Changed {
        tabs_opened: now
            .iter()
            .filter(|id| !was_set.contains(id))
            .cloned()
            .collect(),
        tabs_closed: was
            .iter()
            .filter(|id| !now_set.contains(id))
            .cloned()
            .collect(),
        focus: None,
        views_created: Vec::new(),
        views_changed: Vec::new(),
        truncated: false,
    };
    let front_after = front(after.0, acted);
    if front(before.0, acted) != front_after {
        changed.focus = front_after;
    }
    for ((graph, id), view) in after.1 {
        let key = (graph.clone(), id.clone());
        let named = ViewRef {
            graph: graph.clone(),
            id: id.clone(),
        };
        match before.1.get(&key) {
            None => changed.views_created.push(named),
            Some(was) if was != view => changed.views_changed.push(named),
            Some(_) => {}
        }
    }
    for list in [&mut changed.tabs_opened, &mut changed.tabs_closed] {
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
        }
    }

    fn window(tabs: &[u64], active: usize, focused: bool) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            windows: vec![WindowSnapshot {
                id: "window:1".into(),
                focused,
                graph: None,
                branch: None,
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
        let before = window(&[1, 2], 0, false);
        assert!(changed((&before, &none), (&before, &none), "window:1").is_empty());

        let after = window(&[1, 3], 1, false);
        let mut views = Views::new();
        views.insert(("g".into(), "v1".into()), json!({"name": "A"}));
        let mut renamed = views.clone();
        renamed.insert(("g".into(), "v1".into()), json!({"name": "B"}));
        renamed.insert(("g".into(), "v2".into()), json!({"name": "C"}));
        let changed = changed((&before, &views), (&after, &renamed), "window:1");
        assert_eq!(changed.tabs_opened, ["tab:3"]);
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
}
