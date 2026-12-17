//! Which window a call acts in (spec 055, Which window): the one named by its full id; else
//! the one that shows the graph named by its key; else, with none named, the window in front,
//! or Studio's only window while no window of it is in front. More than one that fits is
//! `ambiguous`, with the candidates, and nothing is done.

use serde_json::{Value, json};
use studio_actions::workspace::ShowListedGraph;
use studio_workspace::workspace_snapshot::{WindowSnapshot, WorkspaceSnapshot};

use crate::protocol::{CallError, Code};

/// The id of the window a call names, or of the one it acts in when it names none.
pub fn resolve(snapshot: &WorkspaceSnapshot, named: Option<&str>) -> Result<String, CallError> {
    let windows = &snapshot.windows;
    let candidates = |fit: &[&WindowSnapshot]| fit.iter().map(|w| candidate(w)).collect();
    if named.is_some_and(|named| named.trim().is_empty()) {
        return Err(CallError::new(
            Code::WindowNotFound,
            "A blank window names none. Leave the window out for the window in front.",
        ));
    }
    match named.map(str::trim) {
        Some(id) if id.starts_with("window:") => windows
            .iter()
            .find(|window| window.id == id)
            .map(|window| window.id.clone())
            .ok_or_else(|| {
                CallError::new(
                    Code::WindowNotFound,
                    format!("Studio has no window {id}. `view` lists its windows."),
                )
            }),
        Some(graph) => {
            let shown: Vec<&WindowSnapshot> = windows
                .iter()
                .filter(|window| window.graph.as_deref() == Some(graph))
                .collect();
            match shown[..] {
                [window] => Ok(window.id.clone()),
                [] => {
                    let behind = windows
                        .iter()
                        .find(|window| window.behind.iter().any(|open| open.graph == graph));
                    let message = match behind {
                        Some(window) => format!(
                            "{graph} is open behind another graph in {window}. Show it there first: `omnigraph-studio do {show} key={graph} --window {window}`.",
                            window = window.id,
                            show = <ShowListedGraph as gpui::Action>::name_for_type(),
                        ),
                        None => format!(
                            "No window shows {graph}. `view` lists the graph each window shows."
                        ),
                    };
                    Err(CallError::new(Code::WindowNotFound, message))
                }
                _ => Err(CallError {
                    candidates: candidates(&shown),
                    ..CallError::new(
                        Code::Ambiguous,
                        format!("{} windows show {graph}; name one by its id.", shown.len()),
                    )
                }),
            }
        }
        None => {
            if let Some(front) = windows.iter().find(|window| window.focused) {
                return Ok(front.id.clone());
            }
            match &windows[..] {
                [only] => Ok(only.id.clone()),
                [] => Err(CallError::new(
                    Code::WindowNotFound,
                    "Studio has no window open.",
                )),
                _ => {
                    let all: Vec<&WindowSnapshot> = windows.iter().collect();
                    Err(CallError {
                        candidates: candidates(&all),
                        ..CallError::new(
                            Code::Ambiguous,
                            format!(
                                "No Studio window is in front and {} are open; name one by its id or its graph.",
                                windows.len()
                            ),
                        )
                    })
                }
            }
        }
    }
}

/// A window as a candidate names it: its id, graph and branch.
fn candidate(window: &WindowSnapshot) -> Value {
    json!({"id": window.id, "graph": window.graph, "branch": window.branch})
}

#[cfg(test)]
mod tests {
    use studio_workspace::workspace_snapshot::GraphSnapshot;

    use super::*;

    fn window(id: u64, graph: Option<&str>, focused: bool) -> WindowSnapshot {
        WindowSnapshot {
            id: format!("window:{id}"),
            focused,
            graph: graph.map(str::to_owned),
            branch: graph.map(|_| "main".to_owned()),
            server: None,
            behind: Vec::new(),
            active_pane: 0,
            panes: Vec::new(),
        }
    }

    fn snapshot(windows: Vec<WindowSnapshot>) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            windows,
            ..WorkspaceSnapshot::default()
        }
    }

    const DEV: &str = "server:http://127.0.0.1:8787/dev";
    const NOTES: &str = "server:http://127.0.0.1:8787/notes";

    fn code(result: Result<String, CallError>) -> Code {
        result.expect_err("refused").code
    }

    /// A full id, then a graph shown in exactly one window, then the window in front.
    #[test]
    fn a_window_is_named_by_id_then_graph_then_focus() {
        let mut behind = window(2, Some(NOTES), false);
        behind.behind.push(GraphSnapshot {
            graph: "server:http://127.0.0.1:8787/other".into(),
            branch: "main".into(),
            server: studio_workspace::workspace_snapshot::ServerSnapshot::of(
                &graph_store::ConnectionState::Ready,
            ),
            active_pane: 0,
            panes: Vec::new(),
        });
        let two = snapshot(vec![window(1, Some(DEV), true), behind]);
        assert_eq!(resolve(&two, Some("window:2")).unwrap(), "window:2");
        assert_eq!(resolve(&two, Some(NOTES)).unwrap(), "window:2");
        assert_eq!(
            resolve(&two, None).unwrap(),
            "window:1",
            "the window in front"
        );
        assert_eq!(
            code(resolve(&two, Some("  "))),
            Code::WindowNotFound,
            "a blank window is not the window in front"
        );
        assert_eq!(code(resolve(&two, Some("window:9"))), Code::WindowNotFound);
        assert_eq!(
            code(resolve(&two, Some("server:x/none"))),
            Code::WindowNotFound
        );
        let open_behind = resolve(&two, Some("server:http://127.0.0.1:8787/other")).unwrap_err();
        assert_eq!(open_behind.code, Code::WindowNotFound);
        assert!(
            open_behind
                .message
                .contains("behind another graph in window:2")
        );
        assert!(
            open_behind.message.contains(
                "`omnigraph-studio do studio::ShowListedGraph key=server:http://127.0.0.1:8787/other --window window:2`"
            ),
            "{}",
            open_behind.message
        );
        crate::tests::names_only_what_it_offers(&open_behind.message);
    }

    /// With no window in front, Studio's only window is the one; with several, the call is
    /// ambiguous and lists them; with none, there is no window.
    #[test]
    fn no_window_in_front_is_ambiguous_among_several() {
        let one = snapshot(vec![window(1, Some(DEV), false)]);
        assert_eq!(resolve(&one, None).unwrap(), "window:1");
        let two = snapshot(vec![window(1, Some(DEV), false), window(2, None, false)]);
        let ambiguous = resolve(&two, None).unwrap_err();
        assert_eq!(ambiguous.code, Code::Ambiguous);
        assert_eq!(
            ambiguous.candidates,
            vec![
                json!({"id": "window:1", "graph": DEV, "branch": "main"}),
                json!({"id": "window:2", "graph": null, "branch": null}),
            ]
        );
        assert_eq!(
            code(resolve(&snapshot(Vec::new()), None)),
            Code::WindowNotFound
        );
    }

    /// Two windows that show the same graph are ambiguous by that graph, with both listed.
    #[test]
    fn a_graph_two_windows_show_is_ambiguous() {
        let two = snapshot(vec![
            window(1, Some(DEV), false),
            window(2, Some(DEV), true),
        ]);
        let ambiguous = resolve(&two, Some(DEV)).unwrap_err();
        assert_eq!(ambiguous.code, Code::Ambiguous);
        assert_eq!(ambiguous.candidates.len(), 2);
        assert_eq!(resolve(&two, Some("window:1")).unwrap(), "window:1");
    }
}
