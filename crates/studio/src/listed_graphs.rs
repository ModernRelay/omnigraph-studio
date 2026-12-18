//! The graph list's actions (spec 053): open a graph of the list, take one out, and give one the
//! address its source names now. The palette's Graphs scope offers them by an address's key;
//! Studio runs them here, where its windows and what it saves of a graph are known.
//!
//! And their counterparts for agents (spec 055), `ShowLink` and `ShowListedGraph`, which act in
//! their own window alone and never add to the list: a graph another window has open, or one
//! not in the list, is declined, and the control socket answers with why.

use gpui::{AnyWindowHandle, App, Entity};
use graph_store::ConnectionRegistry;
use graph_store::graph_list::Address;
use studio_actions::workspace::{
    OpenListedGraph, RemoveListedGraph, ShowLink, ShowListedGraph, UpdateListedGraph,
};
use studio_workspace::graph_windows::GraphWindow;
use studio_workspace::{ToastKind, Workspace};

/// Registers the actions with every new workspace. Each reads every window's workspace, this
/// one's included, which cannot be read while an action updates it: so a handler only names its
/// workspace and runs once that update has ended. Open runs once the window's update has ended
/// too, as it may open the graph in that window through its handle.
pub(crate) fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _window, _cx| {
        workspace.register_action(|_, action: &OpenListedGraph, window, cx| {
            let (this, here, action) = (cx.entity(), window.window_handle(), action.clone());
            cx.defer(move |cx| open_listed(this, here, &action, cx));
        });
        workspace.register_action(|_, action: &ShowLink, window, cx| {
            let (this, here, url) = (cx.entity(), window.window_handle(), action.url.clone());
            cx.defer(move |cx| show_link_here(this, here, &url, cx));
        });
        workspace.register_action(|_, action: &ShowListedGraph, window, cx| {
            let (this, here, key) = (cx.entity(), window.window_handle(), action.key.clone());
            cx.defer(move |cx| show_listed_here(this, here, &key, cx));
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

/// Shows `message` as an error in `workspace`'s window, which also declines the action running
/// there, so a program that ran it hears why (spec 055).
fn refuse(workspace: &Entity<Workspace>, message: String, cx: &mut App) {
    workspace.update(cx, |workspace, cx| {
        workspace.show_toast(ToastKind::Error, message, cx)
    });
}

/// `ShowLink`: what the link names, in `workspace`'s window, `here`, alone ([`show_here`]).
fn show_link_here(workspace: Entity<Workspace>, here: AnyWindowHandle, url: &str, cx: &mut App) {
    let link = match crate::deep_link::parse(url) {
        Ok(link) => link,
        Err(message) => return refuse(&workspace, message, cx),
    };
    let Some(target) = link.target().cloned() else {
        let message = "This link names no graph to show.".to_owned();
        return refuse(&workspace, message, cx);
    };
    let Some(connection) = crate::listed_connection(&target.address, cx) else {
        let message = format!(
            "{} is not in your graphs. Opening the link yourself asks to add it.",
            target.address.graph
        );
        return refuse(&workspace, message, cx);
    };
    let action = crate::link_action(&link);
    let shown = Shown {
        graph: target.address.graph,
        branch: target.branch,
        action,
    };
    show_here(workspace, here, connection, shown, cx);
}

/// `ShowListedGraph`: the graph whose key is `key`, in `workspace`'s window, `here`, alone. A
/// graph open in this window behind the one it shows is brought to the front, the environment's
/// server's included, which is in no list: what the workspace snapshot lists `behind` a window
/// can be shown there. Else the list's graph, as [`show_here`] shows one.
fn show_listed_here(workspace: Entity<Workspace>, here: AnyWindowHandle, key: &str, cx: &mut App) {
    let open_here = workspace
        .read(cx)
        .open_graphs()
        .into_iter()
        .find(|(session, _)| session.read(cx).overrides_key() == key);
    if let Some((session, shown)) = open_here {
        if !shown {
            let id = session.entity_id();
            here.update(cx, |_, window, cx| {
                workspace.update(cx, |workspace, cx| workspace.show_graph(id, window, cx))
            })
            .ok();
        }
        return;
    }
    let Some(address) = listed(key, cx).or_else(|| served(key, cx)) else {
        let message = match open_in_another_window(key, here, cx) {
            Some(elsewhere) => format!("{key} is open in {elsewhere}. Act in that window."),
            None => format!(
                "No graph in your list, open in this window or served by Studio's environment \
                 server has the key {key}."
            ),
        };
        return refuse(&workspace, message, cx);
    };
    let registry = ConnectionRegistry::global(cx);
    let Some(connection) =
        registry.update(cx, |registry, cx| registry.connection_for(&address, cx))
    else {
        let message = format!(
            "Studio cannot reach {}: sign in to its control plane first.",
            address.graph
        );
        return refuse(&workspace, message, cx);
    };
    let shown = Shown {
        graph: address.graph,
        branch: None,
        action: None,
    };
    show_here(workspace, here, connection, shown, cx);
}

/// What an agent shows in a window: a graph, moved to `branch` when one is named, then what
/// `action` opens there.
struct Shown {
    graph: String,
    branch: Option<String>,
    action: Option<Box<dyn gpui::Action>>,
}

/// Shows a graph in the window `here` alone, through the one place a graph gets a window
/// ([`crate::graph_windows::with_graph_window`]), given `here` as its place: declined when
/// another window has the graph open or is opening with it, since its tabs and drafts are that
/// window's.
fn show_here(
    workspace: Entity<Workspace>,
    here: AnyWindowHandle,
    connection: Entity<graph_store::Connection>,
    shown: Shown,
    cx: &mut App,
) {
    let Shown {
        graph,
        branch,
        action,
    } = shown;
    match crate::graph_windows::where_open(&connection, &graph, cx) {
        GraphWindow::Open(window, _) if window != here => {
            let message = format!(
                "{graph} is open in {}. Act in that window.",
                studio_workspace::workspace_snapshot::window_id(window)
            );
            return refuse(&workspace, message, cx);
        }
        GraphWindow::Opening => {
            let message = format!("{graph} is opening in another window. Act in that window.");
            return refuse(&workspace, message, cx);
        }
        _ => {}
    }
    let refused = workspace.clone();
    crate::graph_windows::with_graph_window(
        connection,
        graph,
        move |_| Some(here),
        move |message, cx| refuse(&refused, message, cx),
        move |slot, window, cx| {
            slot.show(branch, window, cx);
            if let Some(action) = action {
                window.dispatch_action(action, cx);
            }
        },
        cx,
    );
}

/// The window, as the snapshot names it, other than `here` that has the graph whose key is `key`
/// open, shown or behind: one the list does not have, such as the environment's server's.
fn open_in_another_window(key: &str, here: AnyWindowHandle, cx: &App) -> Option<String> {
    studio_workspace::workspaces(cx)
        .into_iter()
        .filter(|(_, handle)| *handle != here)
        .find(|(workspace, _)| {
            workspace
                .read(cx)
                .open_graphs()
                .iter()
                .any(|(session, _)| session.read(cx).overrides_key() == key)
        })
        .map(|(_, handle)| studio_workspace::workspace_snapshot::window_id(handle))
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

/// The address of the graph whose key is `key` that the environment's server serves, which is
/// in no list (spec 053, rule 6): opened by its key as the list's graphs are, and never added.
fn served(key: &str, cx: &App) -> Option<Address> {
    ConnectionRegistry::global(cx)
        .read(cx)
        .environment_graphs(cx)
        .into_iter()
        .map(|(address, _)| address)
        .find(|address| address.key() == key)
}

/// Opens the list's graph `action` names, or one the environment's server serves: shown where a
/// window has it open or is opening with it, else opened in `workspace`'s window, `here`, or with
/// `new_window` in a window of its own ([`crate::graph_windows::with_graph_window`]).
fn open_listed(
    workspace: Entity<Workspace>,
    here: AnyWindowHandle,
    action: &OpenListedGraph,
    cx: &mut App,
) {
    let Some(address) = listed(&action.key, cx).or_else(|| served(&action.key, cx)) else {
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
        return refuse(&workspace, message, cx);
    };
    let place = (!action.new_window).then_some(here);
    crate::graph_windows::with_graph_window(
        connection,
        address.graph,
        move |_| place,
        move |message, cx| refuse(&workspace, message, cx),
        |slot, window, cx| {
            slot.show(None, window, cx);
            window.activate_window();
        },
        cx,
    );
}

/// Why the graph at `address` cannot leave its address now: a window has it open, or is
/// opening with it, whose tabs would be written again under it (spec 053, Correction 16).
fn open_in_a_window(address: &Address, cx: &App) -> Option<String> {
    studio_workspace::graph_windows::window_saving(address, cx)
        .is_held()
        .then(|| format!("Close {} in its window first.", address.graph))
}

/// Takes the graph at `key` out of the list and deletes what Studio keeps of it here. A graph a
/// window has open, or is opening with, is closed first by the person.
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
/// it moves with it. A graph a window has open, or is opening with, is closed first by the
/// person.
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
