//! Giving a graph a window: in one window at a time (spec 002, Links), since its tabs and drafts
//! are saved under its key. This is the one place Studio gives a graph a window, and the one
//! place it makes a graph's session for a window.
//!
//! Where a graph is, open in a window or in one being opened, is
//! [`studio_workspace::graph_windows`]'s, which every question about it asks: this module, the
//! palette, and the list's Remove and Update. A window that opens with graphs is recorded there
//! under each graph's endpoint before GPUI is asked for it, and its graphs are given to it as it
//! is built, so a window never shows empty first (spec 053, Correction 14). A request for a graph
//! whose window is opening waits for it and is answered there. Sessions are made only for a graph
//! no window has open or is opening with, in the turn that finds it so or in the build of the
//! window recorded for it: two sessions on one graph cannot be made, whatever comes between the
//! request and the window, nor under two addresses of one endpoint.

use gpui::{AnyWindowHandle, App, AppContext as _, Bounds, Entity, Pixels, Window};
use graph_store::graph_list::Address;
use graph_store::{Connection, GraphEndpoint, GraphSession, open_session, open_session_behind};
use studio_workspace::Workspace;
use studio_workspace::graph_windows::{self, GraphWindow, Waiter};

/// Which graph `graph` on `connection` is, and the address its session saves under.
fn identity_of(connection: &Entity<Connection>, graph: &str, cx: &App) -> (GraphEndpoint, Address) {
    (
        GraphEndpoint::of(connection, graph, cx),
        Address::new(connection.read(cx).server.at(), graph),
    )
}

/// Where `graph` on `connection` is: the window that has it open, a window opening with it, or
/// neither. An agent's action asks before it shows a graph in its own window (spec 055).
pub(crate) fn where_open(connection: &Entity<Connection>, graph: &str, cx: &App) -> GraphWindow {
    let (endpoint, _) = identity_of(connection, graph, cx);
    graph_windows::graph_window(&endpoint, cx)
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
        let endpoint = GraphEndpoint::of(&self.connection, &self.graph, cx);
        self.workspace.read(cx).open_session_for(&endpoint, cx)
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
/// at the same endpoint is `refused`, with why: its drafts and writes stay with that one. A
/// request that waited for a window opening with the graph asks again once it is built, so it is
/// checked against the session made there.
pub(crate) fn with_graph_window(
    connection: Entity<Connection>,
    graph: String,
    place: impl FnOnce(&App) -> Option<AnyWindowHandle> + 'static,
    refused: impl FnOnce(String, &mut App) + 'static,
    then: impl for<'a> FnOnce(GraphSlot<'a>, &mut Window, &mut App) + 'static,
    cx: &mut App,
) {
    let (endpoint, address) = identity_of(&connection, &graph, cx);
    match graph_windows::graph_window(&endpoint, cx) {
        GraphWindow::Open(window, session) => {
            if let Err(message) = check_graph_connection(&connection, &session, cx) {
                return refused(message, cx);
            }
            in_window(window, connection, graph, then, cx);
        }
        GraphWindow::Opening => {
            let waiter: Waiter =
                Box::new(move |cx| with_graph_window(connection, graph, place, refused, then, cx));
            graph_windows::wait_for(&endpoint, waiter, cx);
        }
        GraphWindow::Free => match place(cx) {
            Some(window) => in_window(window, connection, graph, then, cx),
            None => {
                open_window(
                    None,
                    vec![(endpoint, address)],
                    cx,
                    move |workspace, window, cx| {
                        let slot = GraphSlot {
                            workspace,
                            connection,
                            graph,
                        };
                        then(slot, window, cx);
                    },
                );
            }
        },
    }
}

/// Whether a graph open on `open` may be given to a request for it on `wanted`: a session at the
/// same endpoint may be on another connection (a managed cluster's, and the same server listed by
/// hand at its data endpoint) (the environment's development server, say), and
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
/// A graph a window has open or is opening with, at any address of its endpoint, is left out, and
/// with none left no window opens: `false`.
pub(crate) fn open_window_with(
    graphs: Vec<WithGraph>,
    bounds: Option<Bounds<Pixels>>,
    cx: &mut App,
) -> bool {
    let (graphs, held) = free_graphs(graphs, cx);
    if graphs.is_empty() {
        return false;
    }
    open_window(bounds, held, cx, move |workspace, window, cx| {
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

/// `graphs` without those a window has open or is opening with, or that come again at the same
/// endpoint, the shown one moved to the first left when it is left out; with what each is.
fn free_graphs(
    graphs: Vec<WithGraph>,
    cx: &App,
) -> (Vec<WithGraph>, Vec<(GraphEndpoint, Address)>) {
    let mut held: Vec<(GraphEndpoint, Address)> = Vec::new();
    let mut free: Vec<WithGraph> = graphs
        .into_iter()
        .filter(|graph| {
            let (endpoint, address) = identity_of(&graph.connection, &graph.graph, cx);
            let free = !graph_windows::graph_window(&endpoint, cx).is_held()
                && !held.iter().any(|(taken, _)| *taken == endpoint);
            if free {
                held.push((endpoint, address));
            }
            free
        })
        .collect();
    if !free.iter().any(|graph| graph.shown)
        && let Some(first) = free.first_mut()
    {
        first.shown = true;
    }
    (free, held)
}

/// Opens a window holding the graphs `held` names, each recorded as opening with it before GPUI
/// is asked for it ([`graph_windows::reserve`]), and `build`s it. Once it is open, or did not
/// open, they are released and what waited for them runs, then what waited for any window
/// ([`crate::when_windows_open`]).
fn open_window(
    bounds: Option<Bounds<Pixels>>,
    held: Vec<(GraphEndpoint, Address)>,
    cx: &mut App,
    build: impl FnOnce(&Entity<Workspace>, &mut Window, &mut App) + 'static,
) {
    let mut endpoints = Vec::with_capacity(held.len());
    for (endpoint, address) in held {
        endpoints.push(endpoint.clone());
        graph_windows::reserve(endpoint, address, cx);
    }
    let window = cx.open_window(crate::window_options(bounds, cx), move |window, cx| {
        let workspace = crate::new_workspace(window, cx);
        build(&workspace, window, cx);
        workspace
    });
    crate::after_opening(
        window,
        move |_, cx| graph_windows::release(&endpoints, cx),
        cx,
    );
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
