//! The graph list's actions (spec 053): open a graph of the list, take one out, and give one the
//! address its source names now. The palette's Graphs scope offers them by an address's key;
//! Studio runs them here, where its windows and what it saves of a graph are known.

use gpui::{App, Context, Window};
use graph_store::ConnectionRegistry;
use graph_store::graph_list::Address;
use studio_actions::workspace::{OpenListedGraph, RemoveListedGraph, UpdateListedGraph};
use studio_workspace::{ToastKind, Workspace};

/// Registers the actions with every new workspace.
pub(crate) fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _window, _cx| {
        workspace.register_action(|workspace, action: &OpenListedGraph, window, cx| {
            open_listed(workspace, action, window, cx)
        });
        workspace.register_action(|workspace, action: &RemoveListedGraph, _, cx| {
            remove_listed(workspace, &action.key, cx)
        });
        workspace.register_action(|workspace, action: &UpdateListedGraph, _, cx| {
            update_listed(workspace, &action.key, cx)
        });
    })
    .detach();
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

/// Opens the list's graph `action` names: shown where a window has it open, else opened in this
/// window, or with `new_window` in a window of its own.
fn open_listed(
    workspace: &mut Workspace,
    action: &OpenListedGraph,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(address) = listed(&action.key, cx) else {
        return;
    };
    let registry = ConnectionRegistry::global(cx);
    let Some(connection) =
        registry.update(cx, |registry, cx| registry.connection_for(&address, cx))
    else {
        workspace.show_toast(
            ToastKind::Error,
            format!(
                "Studio cannot reach {}: sign in to its control plane first.",
                address.graph
            ),
            cx,
        );
        return;
    };
    let graph = address.graph.clone();
    let url = connection.read(cx).server.url.clone();
    let here = workspace.open_session_for(&url, &graph, cx);
    let elsewhere = here
        .is_none()
        .then(|| crate::window_holding(&connection, &graph, cx))
        .flatten();
    if let Some(session) = here
        .as_ref()
        .or_else(|| elsewhere.as_ref().map(|(_, session)| session))
        && let Err(message) = crate::check_graph_connection(&connection, session, cx)
    {
        workspace.show_toast(ToastKind::Error, message, cx);
        return;
    }
    let this = cx.entity();
    let new_window = action.new_window;
    window.defer(cx, move |window, cx| match (here, elsewhere) {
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
        (None, None) if new_window => {
            cx.open_window(crate::window_options(None, cx), move |window, cx| {
                let workspace = crate::new_workspace(window, cx);
                crate::show_graph_in(&workspace, connection, graph, None, window, cx);
                workspace
            })
            .ok();
        }
        _ => crate::show_graph_in(&this, connection, graph, None, window, cx),
    });
}

/// Why the graph at `address` cannot leave its address now: a window has it open, whose tabs
/// would be written again.
fn open_in_a_window(address: &Address, cx: &App) -> Option<String> {
    let open = cx
        .windows()
        .into_iter()
        .filter_map(|window| window.downcast::<Workspace>())
        .any(|handle| {
            handle.read(cx).is_ok_and(|workspace| {
                workspace
                    .open_graphs()
                    .iter()
                    .any(|(session, _)| session.read(cx).address == *address)
            })
        });
    open.then(|| format!("Close {} first: a window has it open.", address.graph))
}

/// Takes the graph at `key` out of the list and deletes what Studio keeps of it here. A graph a
/// window has open is closed first by the person.
fn remove_listed(workspace: &mut Workspace, key: &str, cx: &mut Context<Workspace>) {
    let Some(address) = listed(key, cx) else {
        return;
    };
    if let Some(message) = open_in_a_window(&address, cx) {
        workspace.show_toast(ToastKind::Error, message, cx);
        return;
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
fn update_listed(workspace: &mut Workspace, key: &str, cx: &mut Context<Workspace>) {
    let Some(address) = listed(key, cx) else {
        return;
    };
    if let Some(message) = open_in_a_window(&address, cx) {
        workspace.show_toast(ToastKind::Error, message, cx);
        return;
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
