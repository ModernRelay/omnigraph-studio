//! Where each graph is open: in one window at a time (spec 002, Links), since its tabs and drafts
//! are saved under its key. This is the one place Studio gives a graph a window, and the one
//! place it makes a graph's session for a window.
//!
//! A graph's window is [`GraphWindow::Open`] when a workspace has it open, read from the
//! workspaces themselves (spec 053, Correction 16), or [`GraphWindow::Opening`] while GPUI opens a
//! window with it: GPUI builds a window on a later turn of the main thread, so it is not among
//! the workspaces until then. A window that opens with graphs is recorded here under each graph's
//! key before GPUI is asked for it, and its graphs are given to it as it is built, so a window
//! never shows empty first (spec 053, Correction 14). A request for a graph whose window is
//! opening waits for it and is answered there. Sessions are made only for a graph no window has
//! open or is opening with, in the turn that finds it so or in the build of the window recorded
//! for it: two sessions for one key cannot be made, whatever comes between the request and the
//! window.

use std::collections::HashMap;

use gpui::{AnyWindowHandle, App, AppContext as _, Bounds, Entity, Global, Pixels, Window};
use graph_store::graph_list::Address;
use graph_store::{Connection, GraphSession, open_session, open_session_behind};
use studio_workspace::Workspace;

/// Where a graph's window is.
pub(crate) enum GraphWindow {
    /// A window has it open, with this session.
    Open(AnyWindowHandle, Entity<GraphSession>),
    /// A window is opening with it.
    Opening,
    /// No window has it open or is opening with it.
    Free,
}

/// The graphs windows are opening with, by key, each with what waits for its window.
#[derive(Default)]
struct Opening(HashMap<Address, Vec<Waiter>>);

impl Global for Opening {}

/// A request for a graph's window that waits for it to open.
type Waiter = Box<dyn FnOnce(&mut App)>;

/// The key `graph` on `connection` is saved under, as its session's address names it.
fn key_of(connection: &Entity<Connection>, graph: &str, cx: &App) -> Address {
    Address::new(connection.read(cx).server.at(), graph)
}

/// Where `graph` on `connection`'s server is open. A window has it open when it has a session
/// for it at that server's address, on whichever connection.
pub(crate) fn graph_window(connection: &Entity<Connection>, graph: &str, cx: &App) -> GraphWindow {
    let url = &connection.read(cx).server.url;
    let open = studio_workspace::workspaces(cx)
        .into_iter()
        .find_map(|(workspace, window)| {
            let session = workspace.read(cx).open_session_for(url, graph, cx)?;
            Some((window, session))
        });
    if let Some((window, session)) = open {
        return GraphWindow::Open(window, session);
    }
    let opening = cx
        .try_global::<Opening>()
        .is_some_and(|opening| opening.0.contains_key(&key_of(connection, graph, cx)));
    if opening {
        GraphWindow::Opening
    } else {
        GraphWindow::Free
    }
}

/// A graph's place in one window, given while that window is updated and for that update alone:
/// the right to show the graph there ([`Self::show`]). It is given only for the window that has
/// the graph open, or, for a graph no window has open or is opening with, the window chosen for
/// it; it cannot outlive the update, so it cannot be used once another window may have taken the
/// graph.
pub(crate) struct GraphSlot<'a> {
    workspace: &'a Entity<Workspace>,
    connection: Entity<Connection>,
    graph: String,
}

impl GraphSlot<'_> {
    /// The window's workspace.
    pub(crate) fn workspace(&self) -> &Entity<Workspace> {
        self.workspace
    }

    /// The session the window has open for the graph, if it has one.
    pub(crate) fn session(&self, cx: &App) -> Option<Entity<GraphSession>> {
        let url = &self.connection.read(cx).server.url;
        self.workspace
            .read(cx)
            .open_session_for(url, &self.graph, cx)
    }

    /// Shows the graph in the window: the session the window has open, moved to `branch` when
    /// one is named, else a new one on `branch` (main when none is).
    pub(crate) fn show(self, branch: Option<String>, window: &mut Window, cx: &mut App) {
        match self.session(cx) {
            Some(session) => {
                if let Some(branch) = branch {
                    session.update(cx, |session, cx| session.set_branch(branch, cx));
                }
                self.workspace.update(cx, |workspace, cx| {
                    workspace.show_graph(session.entity_id(), window, cx)
                });
            }
            None => {
                let connection = self.connection;
                connection.update(cx, |connection, cx| connection.connect_if_idle(cx));
                let branch = branch.unwrap_or_else(|| "main".into());
                let session = open_session(connection, self.graph, branch, cx);
                self.workspace.update(cx, |workspace, cx| {
                    workspace.set_session(session, window, cx)
                });
            }
        }
    }
}

/// Puts `graph` on `connection` in a window and runs `then` there, which shows it
/// ([`GraphSlot::show`]) and does what the request does with it. The window is the one that has
/// the graph open; else, when a window is opening with it, that one once it is open; else the
/// one `place` chooses, or, when it chooses none, a new window, recorded as opening with the
/// graph before it is asked for and given it as it is built. A graph open on another connection
/// at the same address is `refused`, with why: its drafts and writes stay with that one.
pub(crate) fn with_graph_window(
    connection: Entity<Connection>,
    graph: String,
    place: impl FnOnce(&App) -> Option<AnyWindowHandle> + 'static,
    refused: impl FnOnce(String, &mut App) + 'static,
    then: impl for<'a> FnOnce(GraphSlot<'a>, &mut Window, &mut App) + 'static,
    cx: &mut App,
) {
    match graph_window(&connection, &graph, cx) {
        GraphWindow::Open(window, session) => {
            if let Err(message) = check_graph_connection(&connection, &session, cx) {
                return refused(message, cx);
            }
            in_window(window, connection, graph, then, cx);
        }
        GraphWindow::Opening => {
            let key = key_of(&connection, &graph, cx);
            let waiter: Waiter =
                Box::new(move |cx| with_graph_window(connection, graph, place, refused, then, cx));
            cx.default_global::<Opening>()
                .0
                .entry(key)
                .or_default()
                .push(waiter);
        }
        GraphWindow::Free => match place(cx) {
            Some(window) => in_window(window, connection, graph, then, cx),
            None => {
                let key = key_of(&connection, &graph, cx);
                open_window(None, vec![key], cx, move |workspace, window, cx| {
                    let slot = GraphSlot {
                        workspace,
                        connection,
                        graph,
                    };
                    then(slot, window, cx);
                });
            }
        },
    }
}

/// Whether a graph open on `open` may be given to a request for it on `wanted`: a session at the
/// same address may be on another connection (the environment's development server, say), and
/// its drafts and any write in flight stay with it.
fn check_graph_connection(
    wanted: &Entity<Connection>,
    open: &Entity<GraphSession>,
    cx: &App,
) -> Result<(), String> {
    let open = open.read(cx);
    if open.connection != *wanted {
        return Err(format!(
            "{} is open on another connection ({}). Close that graph before opening it on {}.",
            open.graph_id,
            open.connection.read(cx).server.name,
            wanted.read(cx).server.name,
        ));
    }
    Ok(())
}

/// Runs `then` in `window`, with the graph's place there. Through the untyped handle, so the
/// workspace is not held while it is opened into.
fn in_window(
    window: AnyWindowHandle,
    connection: Entity<Connection>,
    graph: String,
    then: impl for<'a> FnOnce(GraphSlot<'a>, &mut Window, &mut App),
    cx: &mut App,
) {
    cx.update_window(window, |root, window, cx| {
        if let Ok(workspace) = root.downcast::<Workspace>() {
            let slot = GraphSlot {
                workspace: &workspace,
                connection,
                graph,
            };
            then(slot, window, cx);
        }
    })
    .ok();
}

/// A graph a window opens with: on `connection`, on `branch`, and whether it is the one the
/// window shows.
pub(crate) struct WithGraph {
    pub(crate) connection: Entity<Connection>,
    pub(crate) graph: String,
    pub(crate) branch: String,
    pub(crate) shown: bool,
}

/// Opens a window at `bounds` with `graphs` (a start's: a saved window's, or the environment's),
/// showing the one marked shown and the others parked behind it, which send nothing until shown.
/// A graph a window has open or is opening with is left out, and with none left no window opens:
/// `false`.
pub(crate) fn open_window_with(
    graphs: Vec<WithGraph>,
    bounds: Option<Bounds<Pixels>>,
    cx: &mut App,
) -> bool {
    let (graphs, keys) = free_graphs(graphs, cx);
    if graphs.is_empty() {
        return false;
    }
    open_window(bounds, keys, cx, move |workspace, window, cx| {
        fill(workspace, graphs, window, cx)
    });
    true
}

/// Gives `workspace`, whose window is being built, `graphs` as [`open_window_with`] does, for a
/// window opened some other way (the offscreen snapshot's). Built in the same turn as it looks,
/// it needs no record.
pub(crate) fn open_in_new_window(
    workspace: &Entity<Workspace>,
    graphs: Vec<WithGraph>,
    window: &mut Window,
    cx: &mut App,
) {
    let (graphs, _) = free_graphs(graphs, cx);
    fill(workspace, graphs, window, cx);
}

/// `graphs` without those a window has open or is opening with, or that come again, the shown
/// one moved to the first left when it is left out; with their keys.
fn free_graphs(graphs: Vec<WithGraph>, cx: &App) -> (Vec<WithGraph>, Vec<Address>) {
    let mut keys = Vec::new();
    let mut free: Vec<WithGraph> = graphs
        .into_iter()
        .filter(|graph| {
            let key = key_of(&graph.connection, &graph.graph, cx);
            let free = matches!(
                graph_window(&graph.connection, &graph.graph, cx),
                GraphWindow::Free
            ) && !keys.contains(&key);
            if free {
                keys.push(key);
            }
            free
        })
        .collect();
    if !free.iter().any(|graph| graph.shown)
        && let Some(first) = free.first_mut()
    {
        first.shown = true;
    }
    (free, keys)
}

/// Opens a window holding the graphs at `keys`, recorded as opening before GPUI is asked for it,
/// and `build`s it. Once it is open, or did not open, what waited for those graphs runs, then
/// what waited for any window ([`crate::when_windows_open`]).
fn open_window(
    bounds: Option<Bounds<Pixels>>,
    keys: Vec<Address>,
    cx: &mut App,
    build: impl FnOnce(&Entity<Workspace>, &mut Window, &mut App) + 'static,
) {
    let opening = cx.default_global::<Opening>();
    for key in &keys {
        opening.0.entry(key.clone()).or_default();
    }
    let window = cx.open_window(crate::window_options(bounds, cx), move |window, cx| {
        let workspace = crate::new_workspace(window, cx);
        build(&workspace, window, cx);
        workspace
    });
    crate::after_opening(window, move |_, cx| opened(keys, cx), cx);
}

/// The window opening with the graphs at `keys` is open, or did not open: each request that
/// waited for one of them asks again, in order, and finds it where it is now.
fn opened(keys: Vec<Address>, cx: &mut App) {
    let opening = cx.default_global::<Opening>();
    let waiting: Vec<Waiter> = keys
        .iter()
        .filter_map(|key| opening.0.remove(key))
        .flatten()
        .collect();
    for waiter in waiting {
        waiter(cx);
    }
}

/// Gives a window being built its graphs: the shown one opened, its server connected first and
/// its token asked for first; the others parked, each server connected but asked nothing by its
/// graph until the graph is shown.
fn fill(workspace: &Entity<Workspace>, graphs: Vec<WithGraph>, window: &mut Window, cx: &mut App) {
    if let Some(shown) = graphs.iter().find(|graph| graph.shown) {
        shown
            .connection
            .update(cx, |connection, cx| connection.connect_if_idle(cx));
    }
    for graph in graphs {
        let WithGraph {
            connection,
            graph,
            branch,
            shown,
        } = graph;
        connection.update(cx, |connection, cx| connection.connect_if_idle(cx));
        if shown {
            let session = open_session(connection, graph, branch, cx);
            workspace.update(cx, |workspace, cx| {
                workspace.set_session(session, window, cx)
            });
        } else {
            let session = open_session_behind(connection, graph, branch, cx);
            workspace.update(cx, |workspace, cx| {
                workspace.add_session_behind(session, cx)
            });
        }
    }
}
