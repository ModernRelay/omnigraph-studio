//! The graph list's actions (spec 053): open a graph of the list, take one out, and give one the
//! address its source names now. The palette's Graphs scope offers them by an address's key;
//! Studio runs them here, where its windows and what it saves of a graph are known.
//!
//! And their counterparts for agents (spec 055), `ShowLink` and `ShowListedGraph`, which act in
//! their own window alone and never add to the list: a graph another window has open, or one
//! not in the list, is declined, and the door answers with why.

use gpui::{App, Entity, Window};
use graph_store::ConnectionRegistry;
use graph_store::graph_list::Address;
use studio_actions::workspace::{
    OpenListedGraph, RemoveListedGraph, ShowLink, ShowListedGraph, UpdateListedGraph,
};
use studio_workspace::{ToastKind, Workspace};

/// Registers the actions with every new workspace. Each reads every window's workspace, this
/// one's included, which cannot be read while an action updates it: so a handler only names its
/// workspace and runs once that update has ended.
pub(crate) fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _window, _cx| {
        workspace.register_action(|_, action: &OpenListedGraph, window, cx| {
            let (this, action) = (cx.entity(), action.clone());
            window.defer(cx, move |window, cx| {
                open_listed(&this, &action, window, cx)
            });
        });
        workspace.register_action(|_, action: &ShowLink, window, cx| {
            let (this, url) = (cx.entity(), action.url.clone());
            window.defer(cx, move |window, cx| {
                show_link_here(&this, &url, window, cx)
            });
        });
        workspace.register_action(|_, action: &ShowListedGraph, window, cx| {
            let (this, key) = (cx.entity(), action.key.clone());
            window.defer(cx, move |window, cx| {
                show_listed_here(&this, &key, window, cx)
            });
        });
        workspace.register_action(|_, action: &RemoveListedGraph, window, cx| {
            let (this, key) = (cx.entity(), action.key.clone());
            window.defer(cx, move |_, cx| remove_listed(&this, &key, cx));
        });
        workspace.register_action(|_, action: &UpdateListedGraph, window, cx| {
            let (this, key) = (cx.entity(), action.key.clone());
            window.defer(cx, move |_, cx| update_listed(&this, &key, cx));
        });
    })
    .detach();
}

/// Shows `message` as an error in `workspace`'s window.
fn refuse(workspace: &Entity<Workspace>, message: String, cx: &mut App) {
    workspace.update(cx, |workspace, cx| {
        workspace.show_toast(ToastKind::Error, message, cx)
    });
}

/// Declines the action running in `workspace`'s window: tells the person there, and the door,
/// which ran it for an agent, why (spec 055).
fn decline(workspace: &Entity<Workspace>, message: String, cx: &mut App) {
    studio_actions::registry::decline(message.clone(), cx);
    refuse(workspace, message, cx);
}

/// `ShowLink`: what the link names, in this window alone ([`show_here`]).
fn show_link_here(workspace: &Entity<Workspace>, url: &str, window: &mut Window, cx: &mut App) {
    let link = match crate::deep_link::parse(url) {
        Ok(link) => link,
        Err(message) => return decline(workspace, message, cx),
    };
    let Some(target) = link.target().cloned() else {
        let message = "This link names no graph to show.".to_owned();
        return decline(workspace, message, cx);
    };
    let Some(connection) = crate::listed_connection(&target.address, cx) else {
        let message = format!(
            "{} is not in your graphs. Opening the link yourself asks to add it.",
            target.address.graph
        );
        return decline(workspace, message, cx);
    };
    let action = crate::link_action(&link);
    show_here(
        workspace,
        connection,
        target.address.graph,
        target.branch,
        action,
        window,
        cx,
    );
}

/// `ShowListedGraph`: the list's graph, in this window alone ([`show_here`]).
fn show_listed_here(workspace: &Entity<Workspace>, key: &str, window: &mut Window, cx: &mut App) {
    let Some(address) = listed(key, cx) else {
        let message = format!("No graph in your list has the key {key}.");
        return decline(workspace, message, cx);
    };
    let registry = ConnectionRegistry::global(cx);
    let Some(connection) =
        registry.update(cx, |registry, cx| registry.connection_for(&address, cx))
    else {
        let message = format!(
            "Studio cannot reach {}: sign in to its control plane first.",
            address.graph
        );
        return decline(workspace, message, cx);
    };
    show_here(workspace, connection, address.graph, None, None, window, cx);
}

/// Shows `graph` in `workspace`'s window, moved to `branch` when one is named, then runs
/// `action` there; declined when another window has the graph open, since its tabs and drafts
/// are that window's.
fn show_here(
    workspace: &Entity<Workspace>,
    connection: Entity<graph_store::Connection>,
    graph: String,
    branch: Option<String>,
    action: Option<Box<dyn gpui::Action>>,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some((handle, session)) = crate::window_holding(&connection, &graph, cx) {
        if handle != window.window_handle() {
            let message = format!(
                "{graph} is open in {}. Act in that window.",
                studio_workspace::workspace_snapshot::window_id(handle)
            );
            return decline(workspace, message, cx);
        }
        if let Err(message) = crate::check_graph_connection(&connection, &session, cx) {
            return decline(workspace, message, cx);
        }
    }
    crate::show_graph_in(workspace, connection, graph, branch, window, cx);
    if let Some(action) = action {
        window.dispatch_action(action, cx);
    }
}

/// The address of the list's graph whose key is `key`.
fn listed(key: &str, cx: &App) -> Option<Address> {
    ConnectionRegistry::global(cx)
        .read(cx)
        .entries()
        .iter()
        .find(|entry| entry.address.key() == key)
        .map(|entry| entry.address.clone())
}

/// Opens the list's graph `action` names: shown where a window has it open, else opened in
/// `workspace`'s window, or with `new_window` in a window of its own.
fn open_listed(
    workspace: &Entity<Workspace>,
    action: &OpenListedGraph,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(address) = listed(&action.key, cx) else {
        return;
    };
    let registry = ConnectionRegistry::global(cx);
    let Some(connection) =
        registry.update(cx, |registry, cx| registry.connection_for(&address, cx))
    else {
        let message = format!(
            "Studio cannot reach {}: sign in to its control plane first.",
            address.graph
        );
        return refuse(workspace, message, cx);
    };
    let graph = address.graph.clone();
    let url = connection.read(cx).server.url.clone();
    let here = workspace.read(cx).open_session_for(&url, &graph, cx);
    let elsewhere = here
        .is_none()
        .then(|| crate::window_holding(&connection, &graph, cx))
        .flatten();
    if let Some(session) = here
        .as_ref()
        .or_else(|| elsewhere.as_ref().map(|(_, session)| session))
        && let Err(message) = crate::check_graph_connection(&connection, session, cx)
    {
        return refuse(workspace, message, cx);
    }
    match (here, elsewhere) {
        (None, Some((handle, session))) => {
            handle
                .update(cx, |root, window, cx| {
                    if let Ok(workspace) = root.downcast::<Workspace>() {
                        workspace.update(cx, |workspace, cx| {
                            workspace.show_graph(session.entity_id(), window, cx)
                        });
                    }
                    window.activate_window();
                })
                .ok();
        }
        (None, None) if action.new_window => {
            cx.open_window(crate::window_options(None, cx), move |window, cx| {
                let workspace = crate::new_workspace(window, cx);
                crate::show_graph_in(&workspace, connection, graph, None, window, cx);
                workspace
            })
            .ok();
        }
        _ => crate::show_graph_in(workspace, connection, graph, None, window, cx),
    }
}

/// Why the graph at `address` cannot leave its address now: a window has it open, whose tabs
/// would be written again (spec 053, Correction 16).
fn open_in_a_window(address: &Address, cx: &App) -> Option<String> {
    command_palette::open_in_a_window(address, cx)
        .then(|| format!("Close {} in its window first.", address.graph))
}

/// Takes the graph at `key` out of the list and deletes what Studio keeps of it here. A graph a
/// window has open is closed first by the person.
fn remove_listed(workspace: &Entity<Workspace>, key: &str, cx: &mut App) {
    let Some(address) = listed(key, cx) else {
        return;
    };
    if let Some(message) = open_in_a_window(&address, cx) {
        return refuse(workspace, message, cx);
    }
    ConnectionRegistry::global(cx).update(cx, |registry, cx| registry.remove_entry(&address, cx));
    if let Err(error) =
        crate::graph_move::delete_saved_state(&crate::graph_move::Places::real(), &address.key())
    {
        log::warn!("Studio could not delete what it kept of a graph removed: {error}");
    }
}

/// Gives the graph at `key` the address its operator-file target has now; what Studio keeps of
/// it moves with it. A graph a window has open is closed first by the person.
fn update_listed(workspace: &Entity<Workspace>, key: &str, cx: &mut App) {
    let Some(address) = listed(key, cx) else {
        return;
    };
    if let Some(message) = open_in_a_window(&address, cx) {
        return refuse(workspace, message, cx);
    }
    let moved = ConnectionRegistry::global(cx)
        .update(cx, |registry, cx| registry.update_entry(&address, cx));
    if let Some((from, to)) = moved
        && let Err(error) = crate::graph_move::move_saved_state(
            &crate::graph_move::Places::real(),
            &from.key(),
            &to.key(),
        )
    {
        log::warn!("Studio could not move what it kept of a graph updated: {error}");
    }
}
