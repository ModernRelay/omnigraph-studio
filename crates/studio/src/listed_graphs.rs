//! The graph list's actions (spec 053): open a graph of the list, take one out, and give one the
//! address its source names now. The palette's Graphs scope offers them by an address's key;
//! Studio runs them here, where its windows and what it saves of a graph are known.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AnyWindowHandle, App, Entity, Subscription};
use graph_store::graph_list::Address;
use graph_store::{ConnectionRegistry, GraphSession, Loadable};
use studio_actions::workspace::{OpenListedGraph, RemoveListedGraph, UpdateListedGraph};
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
    let opened = address.clone();
    crate::graph_windows::with_graph_window(
        connection,
        address.graph,
        move |_| place,
        move |message, cx| refuse(&workspace, message, cx),
        move |slot, window, cx| {
            let session = slot.show(None, window, cx);
            window.activate_window();
            remember_when_opened(session, &opened, cx);
        },
        cx,
    );
}

/// Puts the graph at `address` among the picker's recent graphs once it has opened: its session
/// read the graph's schema. A server that answers but has no such graph, a graph that cannot be
/// read, or a token refused is not an open, and is not remembered; nor is the environment's
/// graph, which is in no list (spec 053, rule 6; spec 059).
fn remember_when_opened(session: Entity<GraphSession>, address: &Address, cx: &mut App) {
    if !ConnectionRegistry::global(cx).read(cx).lists(address) {
        return;
    }
    watch_open(session, address.key(), cx);
}

/// Records `key` as opened when `session` has its schema, and stops watching when it has failed
/// to read it, or when the session is released first: nothing watches past its answer, so no
/// observer is left behind by an open that never ends well.
fn watch_open(session: Entity<GraphSession>, key: String, cx: &mut App) {
    fn settled(session: &Entity<GraphSession>, cx: &App) -> Option<bool> {
        match session.read(cx).schema {
            Loadable::Loaded(_) => Some(true),
            Loadable::Failed(_) => Some(false),
            Loadable::NotLoaded | Loadable::Loading => None,
        }
    }
    match settled(&session, cx) {
        Some(true) => return command_palette::graph_prefs::record_open(&key, cx),
        Some(false) => return,
        None => {}
    }
    let watching: Rc<RefCell<Vec<Subscription>>> = Rc::default();
    let on_change = {
        let watching = watching.clone();
        let key = key.clone();
        cx.observe(&session, move |session, cx| {
            let Some(opened) = settled(&session, cx) else {
                return;
            };
            if opened {
                command_palette::graph_prefs::record_open(&key, cx);
            }
            // Answered, one way or the other: nothing more to wait for.
            watching.borrow_mut().clear();
        })
    };
    let on_release = {
        let watching = watching.clone();
        cx.observe_release(&session, move |_, _| watching.borrow_mut().clear())
    };
    watching.borrow_mut().extend([on_change, on_release]);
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
    // A pin or a recent place for a graph the person removed would bring it back unasked.
    command_palette::graph_prefs::forget(&address.key(), cx);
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

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    const SCHEMA: &str = "node Person {\n  slug: String @key\n}\n";

    fn recent(cx: &mut TestAppContext) -> Vec<String> {
        cx.update(|cx| command_palette::graph_prefs::recent(cx))
    }

    /// A graph is a recent one when its session has read its schema: asked before the read
    /// ends, and asked after it.
    #[gpui::test]
    async fn a_graph_that_opened_is_remembered(cx: &mut TestAppContext) {
        let (session, _) =
            graph_store::test_server::followed_session(SCHEMA, |_| serde_json::json!([]), cx);
        cx.update(|cx| watch_open(session.clone(), "server:https://a.test/g".into(), cx));
        assert!(
            recent(cx).is_empty(),
            "nothing is remembered before the graph is read"
        );
        cx.run_until_parked();
        assert_eq!(recent(cx), ["server:https://a.test/g"]);
        // Already open: remembered at once.
        cx.update(|cx| watch_open(session, "server:https://a.test/h".into(), cx));
        assert_eq!(
            recent(cx),
            ["server:https://a.test/h", "server:https://a.test/g"]
        );
    }

    /// A graph that did not open is not remembered, though its server answered.
    async fn not_remembered_when(status: Option<u16>, fails: bool, cx: &mut TestAppContext) {
        let (session, served) =
            graph_store::test_server::followed_session(SCHEMA, |_| serde_json::json!([]), cx);
        {
            let mut served = served.lock().unwrap();
            served.schema_status = status;
            served.schema_fails = fails;
        }
        cx.update(|cx| watch_open(session.clone(), "server:https://a.test/g".into(), cx));
        cx.run_until_parked();
        let failed = session.read_with(cx, |session, _| {
            matches!(session.schema, Loadable::Failed(_))
        });
        assert!(failed, "the schema read failed");
        assert!(recent(cx).is_empty(), "{:?}", recent(cx));
    }

    /// A server that answers but has no such graph (404) is not an open.
    #[gpui::test]
    async fn a_graph_the_server_does_not_have_is_not_remembered(cx: &mut TestAppContext) {
        not_remembered_when(Some(404), false, cx).await;
    }

    /// A graph whose schema cannot be read is not an open.
    #[gpui::test]
    async fn a_graph_that_cannot_be_read_is_not_remembered(cx: &mut TestAppContext) {
        not_remembered_when(None, true, cx).await;
    }

    /// A session released before its schema arrives leaves nothing watching.
    #[gpui::test]
    async fn a_session_released_first_is_forgotten(cx: &mut TestAppContext) {
        let (session, _) =
            graph_store::test_server::followed_session(SCHEMA, |_| serde_json::json!([]), cx);
        cx.update(|cx| watch_open(session.clone(), "server:https://a.test/g".into(), cx));
        drop(session);
        cx.run_until_parked();
        assert!(recent(cx).is_empty());
    }
}
