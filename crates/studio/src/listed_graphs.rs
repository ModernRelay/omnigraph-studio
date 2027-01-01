//! The graph list's actions (spec 053): open a graph of the list, and give one the
//! address its source names now. The palette's Graphs scope offers them by an address's key;
//! Studio runs them here, where its windows and what it saves of a graph are known.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AnyWindowHandle, App, Entity, Subscription};
use graph_store::graph_list::Address;
use graph_store::{ConnectionRegistry, GraphSession, Loadable};
use studio_actions::workspace::{OpenListedGraph, UpdateListedGraph};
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

/// The address of the graph typed by its ID whose key is `key`, not yet in the list
/// ([`ConnectionRegistry::try_graph`]).
fn tried(key: &str, cx: &App) -> Option<Address> {
    ConnectionRegistry::global(cx).read(cx).tried(key)
}

/// Opens the list's graph `action` names, a graph tried by its ID, or one the environment's server serves: shown where a
/// window has it open or is opening with it, else opened in `workspace`'s window, `here`, or with
/// `new_window` in a window of its own ([`crate::graph_windows::with_graph_window`]).
fn open_listed(
    workspace: Entity<Workspace>,
    here: AnyWindowHandle,
    action: &OpenListedGraph,
    cx: &mut App,
) {
    let Some(address) = listed(&action.key, cx)
        .or_else(|| served(&action.key, cx))
        .or_else(|| tried(&action.key, cx))
    else {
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
        forget_tried(&address, cx);
        return refuse(&workspace, message, cx);
    };
    let place = (!action.new_window).then_some(here);
    let (opened, failed) = (address.clone(), address.clone());
    crate::graph_windows::with_graph_window(
        connection,
        address.graph,
        move |_| place,
        move |message, cx| {
            forget_tried(&failed, cx);
            refuse(&workspace, message, cx)
        },
        move |slot, window, cx| {
            let session = slot.show(None, window, cx);
            window.activate_window();
            remember_when_opened(session, &opened, cx);
        },
        cx,
    );
}

/// Lets go of a graph tried by its ID that did not open.
fn forget_tried(address: &Address, cx: &mut App) {
    if let Some(registry) = ConnectionRegistry::try_global(cx) {
        registry.update(cx, |registry, _| registry.forget_tried(address));
    }
}

/// Puts the graph at `address` among the picker's recent graphs once it has opened: its session
/// read the graph's schema. A server that answers but has no such graph, a graph that cannot be
/// read, or a token refused is not an open, and is not remembered; nor is the environment's
/// graph, which is in no list (spec 053, rule 6; spec 059). A graph tried by its ID joins the
/// list when it opens, and not before: what was typed is not known to exist until then.
fn remember_when_opened(session: Entity<GraphSession>, address: &Address, cx: &mut App) {
    let registry = ConnectionRegistry::global(cx);
    let (listed, tried) = {
        let registry = registry.read(cx);
        (
            registry.lists(address),
            registry.tried(&address.key()).is_some(),
        )
    };
    if listed || tried {
        watch_open(session, address.clone(), cx);
    }
}

/// Records `address` as opened when `session` has its schema (and lists a graph tried by its ID),
/// and stops watching when it has failed to read it, or when the session is released first:
/// nothing watches past its answer, so no observer is left behind by an open that never ends
/// well.
///
/// A graph tried by its ID is different on failure: its window keeps the session, and Refresh
/// can read it later (a server that blipped, access granted since). It is watched until it
/// has loaded or the session is released, and only then is it listed; a 404 never loads and
/// saves nothing. The watch is one observer pair per open, ended by the session, as for any
/// other.
fn watch_open(session: Entity<GraphSession>, address: Address, cx: &mut App) {
    let tried = ConnectionRegistry::try_global(cx)
        .is_some_and(|registry| registry.read(cx).tried(&address.key()).is_some());
    let settled = move |session: &Entity<GraphSession>, cx: &App| match session.read(cx).schema {
        Loadable::Loaded(_) => Some(true),
        Loadable::Failed(_) if !tried => Some(false),
        Loadable::Failed(_) | Loadable::NotLoaded | Loadable::Loading => None,
    };
    fn answered(address: &Address, opened: bool, cx: &mut App) {
        if !opened {
            return forget_tried(address, cx);
        }
        if let Some(registry) = ConnectionRegistry::try_global(cx) {
            registry.update(cx, |registry, cx| registry.keep_tried(address, cx));
        }
        command_palette::graph_prefs::record_open(&address.key(), cx);
    }
    if let Some(opened) = settled(&session, cx) {
        return answered(&address, opened, cx);
    }
    let watching: Rc<RefCell<Vec<Subscription>>> = Rc::default();
    let on_change = {
        let watching = watching.clone();
        let address = address.clone();
        cx.observe(&session, move |session, cx| {
            let Some(opened) = settled(&session, cx) else {
                return;
            };
            answered(&address, opened, cx);
            // Answered, one way or the other: nothing more to wait for.
            watching.borrow_mut().clear();
        })
    };
    let on_release = {
        let watching = watching.clone();
        cx.observe_release(&session, move |_, cx| {
            // Released unanswered: a graph only tried is let go.
            forget_tried(&address, cx);
            watching.borrow_mut().clear()
        })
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

/// Why the graph at `key` cannot have its local workspace cleared now: a window has it open or
/// is opening with it, whose session saves its tabs under the graph's address. Asked when the
/// person is offered the choice, and again when they confirm it.
pub(crate) fn clear_refusal(key: &str, cx: &App) -> Option<String> {
    let address = listed(key, cx)?;
    open_in_a_window(&address, cx)
}

/// Clears the local workspace of the graph at `key`, the tabs and drafts Studio keeps for it
/// on this computer ([`crate::graph_move::clear_workspace`]), and nothing else: the graph is
/// not touched, nor its queries, saved views, settings, name, pin or hiding. Refused when a
/// window has the graph open or is opening with it, which is checked here, at the time it
/// runs, whatever was shown when the person was asked. `Ok` says whether anything was there.
pub(crate) fn clear_local_workspace(
    key: &str,
    places: &crate::graph_move::Places,
    cx: &App,
) -> Result<bool, String> {
    let Some(address) = listed(key, cx) else {
        return Err("That graph is no longer in your list.".to_owned());
    };
    if let Some(message) = open_in_a_window(&address, cx) {
        return Err(message);
    }
    crate::graph_move::clear_workspace(places, &address.key())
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
    if let Some((from, to)) = moved {
        // The pin and the place in Recent are the graph's, and the graph is the same one.
        command_palette::graph_prefs::rekey(&from.key(), &to.key(), cx);
        if let Err(error) = crate::graph_move::move_saved_state(
            &crate::graph_move::Places::real(),
            &from.key(),
            &to.key(),
        ) {
            log::warn!("Studio could not move what it kept of a graph updated: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::any::Any;

    use gpui::TestAppContext;

    use super::*;

    const SCHEMA: &str = "node Person {\n  slug: String @key\n}\n";

    fn address(graph: &str) -> Address {
        Address::server("https://a.test", graph).expect("a server address")
    }

    fn recent(cx: &mut TestAppContext) -> Vec<String> {
        cx.update(|cx| command_palette::graph_prefs::recent(cx))
    }

    /// A graph is a recent one when its session has read its schema: asked before the read
    /// ends, and asked after it.
    #[gpui::test]
    async fn a_graph_that_opened_is_remembered(cx: &mut TestAppContext) {
        let (session, _) =
            graph_store::test_server::followed_session(SCHEMA, |_| serde_json::json!([]), cx);
        cx.update(|cx| watch_open(session.clone(), address("g"), cx));
        assert!(
            recent(cx).is_empty(),
            "nothing is remembered before the graph is read"
        );
        cx.run_until_parked();
        assert_eq!(recent(cx), [address("g").key()]);
        // Already open: remembered at once.
        cx.update(|cx| watch_open(session, address("h"), cx));
        assert_eq!(recent(cx), [address("h").key(), address("g").key()]);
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
        cx.update(|cx| watch_open(session.clone(), address("g"), cx));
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
        cx.update(|cx| watch_open(session.clone(), address("g"), cx));
        drop(session);
        cx.run_until_parked();
        assert!(recent(cx).is_empty());
    }

    /// A graph typed by its ID, tried on a server, with the session its window would show it by.
    /// Each case runs in a test of its own: the registry is a global.
    fn tried_graph(
        status: Option<u16>,
        cx: &mut TestAppContext,
    ) -> (
        Entity<GraphSession>,
        Entity<ConnectionRegistry>,
        Address,
        Box<dyn Any>,
    ) {
        let (session, served) =
            graph_store::test_server::followed_session(SCHEMA, |_| serde_json::json!([]), cx);
        served.lock().unwrap().schema_status = status;
        let address = address("typed");
        let registry = cx.update(|cx| {
            let (registry, _) = ConnectionRegistry::init_for_tests(cx);
            registry.update(cx, |registry, cx| {
                let connection = registry
                    .server_connection("https://a.test", cx)
                    .expect("a server");
                registry.try_graph(&connection, "typed", cx);
            });
            registry
        });
        cx.update(|cx| {
            let registry = registry.read(cx);
            assert!(registry.tried(&address.key()).is_some());
            assert!(!registry.lists(&address), "tried, not listed");
            remember_when_opened(session.clone(), &address, cx);
        });
        cx.run_until_parked();
        (session, registry, address, Box::new(served) as Box<dyn Any>)
    }

    /// A graph typed by its ID that opens joins the list, and is remembered.
    #[gpui::test]
    async fn a_graph_typed_by_id_joins_the_list_when_it_opens(cx: &mut TestAppContext) {
        let (_session, registry, address, _served) = tried_graph(None, cx);
        cx.update(|cx| {
            let registry = registry.read(cx);
            assert!(registry.lists(&address));
            assert!(registry.tried(&address.key()).is_none(), "no longer tried");
        });
        assert_eq!(recent(cx), [address.key()]);
    }

    /// One the server does not have (404) saves nothing, stays only tried while its window is
    /// open (a read that failed may be read again), and is let go with the window.
    #[gpui::test]
    async fn a_graph_typed_by_id_the_server_does_not_have_saves_nothing(cx: &mut TestAppContext) {
        let (session, registry, address, served) = tried_graph(Some(404), cx);
        cx.update(|cx| {
            let registry = registry.read(cx);
            assert!(!registry.lists(&address));
            assert!(registry.tried(&address.key()).is_some());
        });
        assert!(recent(cx).is_empty());
        drop((session, served));
        // Dropped entities are released at the next turn of the app.
        cx.update(|_| {});
        cx.run_until_parked();
        cx.update(|cx| {
            let registry = registry.read(cx);
            assert!(registry.tried(&address.key()).is_none(), "its window gone");
            assert!(!registry.lists(&address));
        });
        assert!(recent(cx).is_empty());
    }

    /// A graph typed by its ID whose first read fails (a server that blipped, access not yet
    /// granted) is listed, and remembered, once its window reads it after Refresh.
    #[gpui::test]
    async fn a_graph_typed_by_id_that_first_failed_is_listed_once_it_loads(
        cx: &mut TestAppContext,
    ) {
        let (session, served) =
            graph_store::test_server::followed_session(SCHEMA, |_| serde_json::json!([]), cx);
        served.lock().unwrap().schema_status = Some(503);
        let address = address("typed");
        let registry = cx.update(|cx| {
            let (registry, _) = ConnectionRegistry::init_for_tests(cx);
            registry.update(cx, |registry, cx| {
                let connection = registry
                    .server_connection("https://a.test", cx)
                    .expect("a server");
                registry.try_graph(&connection, "typed", cx);
            });
            registry
        });
        cx.update(|cx| remember_when_opened(session.clone(), &address, cx));
        cx.run_until_parked();
        let failed = session.read_with(cx, |session, _| {
            matches!(session.schema, Loadable::Failed(_))
        });
        assert!(failed, "the first read failed");
        cx.update(|cx| {
            let registry = registry.read(cx);
            assert!(!registry.lists(&address));
            assert!(registry.tried(&address.key()).is_some(), "still tried");
        });
        assert!(recent(cx).is_empty());
        // The server answers now: Refresh reads the schema.
        served.lock().unwrap().schema_status = None;
        session.update(cx, |session, cx| session.refresh(cx));
        cx.run_until_parked();
        cx.update(|cx| {
            let registry = registry.read(cx);
            assert!(registry.lists(&address), "listed once it loaded");
            assert!(registry.tried(&address.key()).is_none());
        });
        assert_eq!(recent(cx), [address.key()]);
    }

    /// A pin and a place in Recent follow a graph that moved to another address.
    #[gpui::test]
    async fn pins_follow_a_moved_graph(cx: &mut TestAppContext) {
        let (from, to) = (address("old"), address("new"));
        cx.update(|cx| {
            command_palette::graph_prefs::toggle_pin(&from.key(), cx);
            command_palette::graph_prefs::record_open(&from.key(), cx);
            command_palette::graph_prefs::rekey(&from.key(), &to.key(), cx);
            assert_eq!(command_palette::graph_prefs::pinned(cx), [to.key()]);
            assert_eq!(command_palette::graph_prefs::recent(cx), [to.key()]);
        });
    }
}
