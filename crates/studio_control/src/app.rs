//! The control socket's side in Studio (spec 055): the calls the transport passes to the main
//! thread, answered one at a time, each as one update between two input events, as the palette's
//! dispatch runs.

use std::sync::Arc;

use gpui::{Action, AnyWindowHandle, App, AsyncApp, Entity, Global, Subscription};
use serde::Deserialize;
use serde_json::{Value, json};
use studio_actions::registry::{self, Reach};
use studio_settings::StudioSettings;
use studio_workspace::Workspace;
use studio_workspace::workspace_snapshot::{
    MAX_BYTES, RevisionChanged, SnapshotRevision, WorkspaceSnapshot, tab_id, window_id,
};

use crate::changes::{self, Tabs, Views};
use crate::check::check;
use crate::endpoint::{self, Listener, Place};
use crate::protocol::{Answer, Call, CallError, Code};
use crate::resolve::resolve;
use crate::transport::{self, Limits, Pending, Watch};

/// The open control socket: what Studio keeps of it while it runs.
struct ControlSocket {
    listener: Arc<Listener>,
    place: Place,
    watch: Arc<Watch>,
    /// Passes each new revision to `events` once a caller has asked for them.
    feeding: Option<Subscription>,
    _settings: Subscription,
    _quit: Subscription,
}

impl Global for ControlSocket {}

/// Opens the control socket in Studio's data directory, from launch. A control socket another
/// Studio holds there is left to it, and this Studio has none.
pub fn init(cx: &mut App) {
    let place = Place::of(&studio_settings::data_dir());
    match endpoint::listen(&place) {
        Ok(listener) => open(listener, place, Limits::default(), cx),
        Err(error) => log::warn!(
            "other programs cannot reach this Studio: its control socket at {} did not open: {error}",
            place.describe()
        ),
    }
}

/// Opens the control socket on `listener`, which listens at `place`.
pub fn open(listener: Listener, place: Place, limits: Limits, cx: &mut App) {
    let watch = Arc::new(Watch::new(enabled(cx)));
    let listener = Arc::new(listener);
    let (sender, calls) = smol::channel::bounded::<Pending>(limits.connections);
    transport::serve(listener.clone(), limits, sender, watch.clone(), crate::help);
    let _settings = cx.observe_global::<StudioSettings>({
        let watch = watch.clone();
        move |cx| watch.set_enabled(enabled(cx))
    });
    let _quit = cx.on_app_quit(|cx| {
        if let Some(socket) = cx.try_global::<ControlSocket>() {
            endpoint::release(&socket.listener, &socket.place);
        }
        async {}
    });
    cx.set_global(ControlSocket {
        listener,
        place,
        watch,
        feeding: None,
        _settings,
        _quit,
    });
    cx.spawn(async move |cx| {
        while let Ok(pending) = calls.recv().await {
            // Its caller was told it timed out: never run it.
            if pending.expired() {
                continue;
            }
            let answer = answer(&pending.call, cx).await;
            pending.answer(answer);
        }
    })
    .detach();
}

/// Whether the person lets other programs control Studio: the setting `control.enabled`, which is
/// not an action, so nothing the control socket runs can turn it on.
pub fn enabled(cx: &App) -> bool {
    cx.try_global::<StudioSettings>()
        .is_some_and(|settings| settings.control.enabled)
}

fn gate(cx: &App) -> Result<(), CallError> {
    if enabled(cx) {
        Ok(())
    } else {
        Err(CallError::refused())
    }
}

/// Answers one call.
pub async fn answer(call: &Call, cx: &mut AsyncApp) -> Answer {
    match call.method.as_str() {
        "help" => Ok(crate::help(cx.update(|cx| enabled(cx)))),
        "view" => cx.update(|cx| view(&call.params, cx)),
        "do" => run(&call.params, cx).await,
        "events" => cx.update(events),
        other => Err(CallError::new(
            Code::UnknownMethod,
            format!(
                "No method is named {other}; the control socket's are {}.",
                crate::protocol::METHODS.join(", ")
            ),
        )),
    }
}

fn params<T: serde::de::DeserializeOwned>(params: &Value) -> Result<T, CallError> {
    let params = if params.is_null() {
        Value::Object(Default::default())
    } else {
        params.clone()
    };
    serde_json::from_value(params).map_err(|error| {
        CallError::new(
            Code::BadRequest,
            format!("The call's params do not fit: {error}."),
        )
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewParams {
    #[serde(default)]
    window: Option<String>,
}

/// The workspace snapshot, or one window of it with the others named
/// ([`WorkspaceSnapshot::of_window`]), within [`MAX_BYTES`].
fn view(raw: &Value, cx: &mut App) -> Answer {
    gate(cx)?;
    let ViewParams { window } = params(raw)?;
    let mut snapshot = snapshot(cx);
    if window.is_some() {
        let id = resolve(&snapshot, window.as_deref())?;
        if let Some(one) = snapshot.of_window(&id) {
            snapshot = one;
        }
    }
    Ok(snapshot.within(MAX_BYTES).json)
}

fn snapshot(cx: &mut App) -> WorkspaceSnapshot {
    SnapshotRevision::global(cx).update(cx, |revision, cx| revision.snapshot(cx))
}

/// The saved views as settings hold them, to tell a changed view from the same one.
fn views(cx: &App) -> Views {
    let mut views = Views::new();
    if let Some(settings) = cx.try_global::<StudioSettings>() {
        for (graph, overrides) in &settings.graphs {
            for view in &overrides.views {
                let value = serde_json::to_value(view).unwrap_or_default();
                views.insert((graph.clone(), view.key()), value);
            }
        }
    }
    views
}

/// The revision now, and from now on every new one passed to `events` callers.
fn events(cx: &mut App) -> Answer {
    gate(cx)?;
    let revisions = SnapshotRevision::global(cx);
    let revision = snapshot(cx).revision;
    let watch = cx
        .try_global::<ControlSocket>()
        .map(|socket| socket.watch.clone());
    if let Some(watch) = watch {
        watch.set_revision(revision);
        let feeding = cx
            .try_global::<ControlSocket>()
            .is_some_and(|socket| socket.feeding.is_some());
        if !feeding {
            let subscription = cx.subscribe(&revisions, move |_, event: &RevisionChanged, _| {
                watch.set_revision(event.revision)
            });
            cx.global_mut::<ControlSocket>().feeding = Some(subscription);
        }
    }
    Ok(json!({"revision": revision}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DoParams {
    name: String,
    #[serde(default)]
    args: Option<Value>,
    #[serde(default)]
    window: Option<String>,
}

/// What a `do` checked and ran, and Studio before it.
struct Ran {
    window: String,
    /// The window it ran in, whose keyboard is the person's.
    workspace: Entity<Workspace>,
    handle: AnyWindowHandle,
    before: (WorkspaceSnapshot, Views, Tabs),
}

/// Studio at one moment, as the answer compares it.
fn moment((snapshot, views, tabs): &(WorkspaceSnapshot, Views, Tabs)) -> changes::Moment<'_> {
    changes::Moment {
        snapshot,
        views,
        tabs,
    }
}

/// Every tab every window holds, the graphs open behind included, by id, each with whether it
/// was reopened from its graph's saved state.
fn live_tabs(cx: &App) -> Tabs {
    studio_workspace::workspaces(cx)
        .into_iter()
        .flat_map(|(workspace, _)| {
            let workspace = workspace.read(cx);
            workspace
                .tab_ids()
                .into_iter()
                .map(|id| (tab_id(id), workspace.was_restored(id)))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Runs an action for an agent: checked in the spec's order (the gate, that agents may run it,
/// its arguments, the window, that it is available there), dispatched in that window through
/// the registry, and answered with the revision and what changed once its effects flushed: in
/// the next update, with nothing awaited between, so no input and no other task runs between
/// the dispatch and the answer. What an action starts that lands later (a read's rows) is not
/// in the answer; `events` says when the revision rises again.
///
/// The person's keyboard stays where it was (spec 056, finding 2): the action is dispatched at
/// what the window shows in front, not at the keyboard, and the window holds the keyboard
/// before it runs, so a move it makes is undone once its effects flushed, before anything is
/// drawn, and one it makes later is undone as it is drawn, until the person moves the keyboard
/// themselves ([`Workspace::hold_keyboard`]).
async fn run(raw: &Value, cx: &mut AsyncApp) -> Answer {
    let ran = cx.update(|cx| check_and_dispatch(raw, cx))?;
    cx.update(|cx| {
        let _ = ran.handle.update(cx, |_, window, cx| {
            ran.workspace
                .update(cx, |workspace, cx| workspace.keep_keyboard(window, cx))
        });
        if let Some(reason) = registry::declined(cx) {
            return Err(CallError::new(Code::Declined, reason));
        }
        let after = (snapshot(cx), views(cx), live_tabs(cx));
        let changed = changes::changed(moment(&ran.before), moment(&after), &ran.window);
        mark_opened_by_program(&changed.tabs_opened, cx);
        Ok(json!({"window": ran.window, "revision": after.0.revision, "changed": changed}))
    })
}

fn check_and_dispatch(raw: &Value, cx: &mut App) -> Result<Ran, CallError> {
    gate(cx)?;
    let DoParams { name, args, window } = params(raw)?;
    let offered = registry::entry(&name).map(|entry| entry.reach());
    match offered {
        Some(Reach::Agents(_)) => {}
        Some(Reach::Person(_)) => {
            return Err(CallError::new(
                Code::NotOffered,
                format!("{name} is the person's alone; agents cannot run it."),
            ));
        }
        None => {
            return Err(CallError::new(
                Code::NotOffered,
                format!(
                    "No action offered to agents is named {name}. `omnigraph-studio actions` lists them."
                ),
            ));
        }
    }
    let args = args.unwrap_or_else(|| json!({}));
    let schema = registry::args(&name).unwrap_or_else(|| json!({}));
    let takes_none = schema == json!({});
    if takes_none && args != json!({}) {
        return Err(bad_args("", format!("{name} takes no arguments.")));
    }
    check(&args, &schema).map_err(|mismatch| bad_args(&mismatch.field, mismatch.to_string()))?;
    let before = (snapshot(cx), views(cx), live_tabs(cx));
    let window = resolve(&before.0, window.as_deref())?;
    let (workspace, handle) = studio_workspace::workspaces(cx)
        .into_iter()
        .find(|(_, handle)| window_id(*handle) == window)
        .ok_or_else(|| CallError::new(Code::WindowNotFound, format!("{window} closed.")))?;
    let action = cx
        .build_action(&name, Some(args.clone()))
        .map_err(|error| bad_args("", error.to_string()))?;
    if let Some(reason) = registry::unavailable(action.as_ref(), cx) {
        return Err(CallError::new(Code::NotAvailable, reason));
    }
    if !reaches(&workspace, handle, action.as_ref(), cx) {
        return Err(CallError::new(
            Code::NotAvailable,
            format!(
                "Nothing in {window} handles {name} at the tab in front. Bring the tab that offers it to the front first."
            ),
        ));
    }
    // A handler that declines in the window says why, and the call answers with it.
    registry::listen(cx);
    let dispatched = handle.update(cx, |_, window, cx| {
        let front = workspace.update(cx, |workspace, cx| {
            workspace.hold_keyboard(window, cx);
            workspace.front_focus(window, cx)
        });
        registry::dispatch_at(&name, Some(args), &front, window, cx)
    });
    let dispatched = dispatched.map_err(|_| {
        registry::declined(cx);
        CallError::new(Code::WindowNotFound, format!("{window} closed."))
    })?;
    if dispatched.is_err() {
        registry::declined(cx);
    }
    dispatched.map_err(|refused| match refused {
        registry::Refused::Unknown(name) => {
            CallError::new(Code::NotOffered, format!("No action is named {name}."))
        }
        registry::Refused::Arguments(message) => bad_args("", message),
        registry::Refused::Unavailable(reason) => CallError::new(Code::NotAvailable, reason),
    })?;
    Ok(Ran {
        window,
        workspace,
        handle,
        before,
    })
}

fn bad_args(field: &str, message: impl Into<String>) -> CallError {
    CallError {
        field: Some(field.to_owned()),
        ..CallError::new(Code::BadArgs, message)
    }
}

/// Whether GPUI's dispatch in `window` reaches a handler of `action`: one on the way from what
/// the window shows in front ([`Workspace::front_focus`]) to its root, wherever the person's
/// keyboard is. An action offered to agents has no handler the app registers for every window,
/// which would act wherever it liked; `studio`'s registry test holds every offered action to
/// that, so the window's own path is the whole answer.
fn reaches(
    workspace: &Entity<Workspace>,
    window: AnyWindowHandle,
    action: &dyn Action,
    cx: &mut App,
) -> bool {
    window
        .update(cx, |_, window, cx| {
            let front = workspace.read(cx).front_focus(window, cx);
            window.is_action_available_in(action, &front, cx)
        })
        .unwrap_or(false)
}

/// Marks the tabs a call opened, wherever they are, as opened by another program.
fn mark_opened_by_program(opened: &[String], cx: &mut App) {
    if opened.is_empty() {
        return;
    }
    for (workspace, _) in studio_workspace::workspaces(cx) {
        let ids: Vec<_> = workspace
            .read(cx)
            .all_items()
            .map(|item| item.item_id())
            .filter(|id| opened.contains(&tab_id(*id)))
            .collect();
        if !ids.is_empty() {
            workspace.update(cx, |workspace, cx| {
                workspace.mark_opened_by_program(ids, cx)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
        InteractiveElement as _, IntoElement, Render, SharedString, Styled as _, TestAppContext,
        VisualTestContext, Window, div,
    };
    use graph_store::GraphSession;
    use studio_actions::node::EditText;
    use studio_actions::workspace::ShowLink;
    use studio_actions::{Thing, ViewKind};
    use studio_workspace::PanelPosition;
    use studio_workspace::{Item, ItemEvent, Workspace};

    use super::*;
    use crate::protocol::GATE_CLOSED;

    /// A tab that shows a type as a table.
    struct Shown {
        thing: Thing,
        /// Its view strip offers its cards.
        cards: bool,
        focus_handle: FocusHandle,
        /// How many `EditText`s reached it: an action handled by the tab alone.
        edited: usize,
    }

    impl EventEmitter<ItemEvent> for Shown {}

    impl Focusable for Shown {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .track_focus(&self.focus_handle)
                .on_action(cx.listener(|this, _: &EditText, _, _| this.edited += 1))
        }
    }

    impl Item for Shown {
        fn tab_title(&self, _: &App) -> SharedString {
            "Shown".into()
        }

        fn thing(&self, _: &App) -> Option<Thing> {
            Some(self.thing.clone())
        }

        fn view_kind(&self, _: &App) -> Option<ViewKind> {
            Some(ViewKind::Table)
        }

        fn views(&self, _: &App) -> Vec<studio_actions::ViewLink> {
            let mut views = vec![studio_actions::ViewLink::current(ViewKind::Table)];
            if self.cards {
                views.push(studio_actions::ViewLink {
                    current: false,
                    ..studio_actions::ViewLink::current(ViewKind::Cards)
                });
            }
            views
        }
    }

    fn idle_session(cx: &mut TestAppContext) -> Entity<GraphSession> {
        let http = http_client::FakeHttpClient::create(|_| async {
            Ok(http_client::http::Response::builder()
                .status(404)
                .body(http_client::AsyncBody::default())
                .unwrap())
        });
        let server = graph_store::ServerEntry {
            name: "test".into(),
            url: "http://127.0.0.1:8787".into(),
            source: graph_store::ServerSource::Environment,
            cluster: None,
            known_graphs: Vec::new(),
        };
        let connection = cx.new(|_| graph_store::Connection::new(server, None, http).unwrap());
        cx.new(|cx| GraphSession::new(connection, "dev".into(), "main".into(), cx))
    }

    /// A Studio with one window showing a graph, its control socket open in a data directory of its
    /// own, and other programs let in or not.
    fn studio(
        enabled: bool,
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut VisualTestContext, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            studio_settings::keep_changes_in_memory(cx);
            set_enabled(enabled, cx);
            let place = Place::of(dir.path());
            let listener = endpoint::listen(&place).unwrap();
            open(listener, place, Limits::default(), cx);
        });
        let session = idle_session(cx);
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.start_with_no_saved_tabs();
            workspace.set_session(session, window, cx);
        });
        cx.run_until_parked();
        (workspace, cx, dir)
    }

    fn set_enabled(enabled: bool, cx: &mut App) {
        studio_settings::update(cx, |settings| settings.control.enabled = enabled);
    }

    fn open_tab(workspace: &Entity<Workspace>, key: &str, cx: &mut VisualTestContext) -> String {
        open_tab_offering(workspace, key, false, cx)
    }

    /// Opens a tab showing the type `key`, whose view strip offers its cards when `cards`.
    fn open_tab_offering(
        workspace: &Entity<Workspace>,
        key: &str,
        cards: bool,
        cx: &mut VisualTestContext,
    ) -> String {
        let thing = Thing::Type(key.into());
        let tab = workspace.update_in(cx, |workspace, window, cx| {
            workspace
                .open_item_with(key.to_owned(), false, window, cx, |_, cx| Shown {
                    thing,
                    cards,
                    focus_handle: cx.focus_handle(),
                    edited: 0,
                })
                .expect("opened")
        });
        cx.run_until_parked();
        tab_id(tab.entity_id())
    }

    fn call(method: &str, params: Value, cx: &mut VisualTestContext) -> Answer {
        let call = Call {
            id: json!(1),
            method: method.into(),
            params,
        };
        let task = cx.update(|_, cx| cx.spawn(async move |cx| answer(&call, cx).await));
        cx.run_until_parked();
        cx.foreground_executor().block_test(task)
    }

    fn code(answer: Answer) -> Code {
        answer.expect_err("refused").code
    }

    /// While the person has not let other programs in, everything but `help` is refused with the
    /// spec's message; `help` says how to let them in.
    #[gpui::test]
    fn the_gate_refuses_all_but_help(cx: &mut TestAppContext) {
        let (workspace, cx, _dir) = studio(false, cx);
        let tab = open_tab(&workspace, "Person", cx);
        for (method, params) in [
            ("view", json!({})),
            ("events", json!(null)),
            (
                "do",
                json!({"name": "studio::CloseTab", "args": {"tab": tab}}),
            ),
            ("do", json!({"name": "studio::NoSuchAction"})),
        ] {
            let refused = call(method, params, cx).expect_err(method);
            assert_eq!(refused.code, Code::Refused, "{method}");
            assert_eq!(refused.message, GATE_CLOSED);
        }
        let help = call("help", json!(null), cx).unwrap();
        assert_eq!(help["enabled"], false);
        assert_eq!(help["message"], GATE_CLOSED);
        assert_eq!(help["registry"], crate::registry_revision());
        assert!(
            help["actions"]
                .as_array()
                .unwrap()
                .contains(&json!("studio::CloseTab"))
        );
        let still_open = workspace.read_with(cx, |workspace, _| workspace.all_items().count());
        assert_eq!(still_open, 1, "nothing was done");

        cx.update(|_, cx| set_enabled(true, cx));
        assert!(call("view", json!({}), cx).is_ok());
        assert_eq!(call("help", json!(null), cx).unwrap()["enabled"], true);
    }

    /// The gate is open by default (spec 055): with the settings as they come, the control socket
    /// answers; turned off, it refuses everything but `help` again.
    #[gpui::test]
    fn the_gate_is_open_by_default(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            studio_settings::keep_changes_in_memory(cx);
            let place = Place::of(dir.path());
            open(
                endpoint::listen(&place).unwrap(),
                place,
                Limits::default(),
                cx,
            );
        });
        let (_, cx) = cx.add_window_view(Workspace::new);
        cx.run_until_parked();
        assert!(cx.update(|_, cx| enabled(cx)), "on as Studio comes");
        assert!(call("view", json!({}), cx).is_ok());
        cx.update(|_, cx| set_enabled(false, cx));
        assert_eq!(code(call("view", json!({}), cx)), Code::Refused);
        assert!(call("help", json!(null), cx).is_ok());
    }

    /// `do` checks in the spec's order, each refusal with its code and nothing done: the gate,
    /// that agents may run the action, its arguments against the schema (naming the field), the
    /// window, and that the action is available there.
    #[gpui::test]
    fn do_checks_in_the_specs_order(cx: &mut TestAppContext) {
        let (workspace, cx, _dir) = studio(true, cx);
        let tab = open_tab(&workspace, "Person", cx);
        let run = |params: Value, cx: &mut VisualTestContext| call("do", params, cx);

        assert_eq!(
            code(run(json!({"name": "studio::Quit"}), cx)),
            Code::NotOffered
        );
        assert_eq!(
            code(run(json!({"name": "studio::Nope"}), cx)),
            Code::NotOffered
        );
        let bad = run(
            json!({"name": "studio::CloseTab", "args": {"tab": tab, "pane": 1}, "window": "window:999"}),
            cx,
        )
        .unwrap_err();
        assert_eq!(bad.code, Code::BadArgs, "arguments before the window");
        assert_eq!(bad.field.as_deref(), Some("pane"));
        let missing = run(json!({"name": "studio::CloseTab"}), cx).unwrap_err();
        assert_eq!(
            (missing.code, missing.field.as_deref()),
            (Code::BadArgs, Some("tab"))
        );
        assert_eq!(
            code(run(
                json!({"name": "studio::GoBack", "args": {"far": true}}),
                cx
            )),
            Code::BadArgs
        );
        assert_eq!(
            code(run(
                json!({"name": "studio::CloseTab", "args": {"tab": tab}, "window": "window:999"}),
                cx
            )),
            Code::WindowNotFound
        );
        // The view strip offers no cards for this tab, so nothing in the window handles it.
        let unreached = run(json!({"name": "studio_graph::OpenAsCards"}), cx).unwrap_err();
        assert_eq!(unreached.code, Code::NotAvailable);
        assert!(
            unreached
                .message
                .contains("handles studio_graph::OpenAsCards"),
            "{}",
            unreached.message
        );
        assert_eq!(
            code(run(
                json!({"name": "studio::CloseTab", "args": {"tab": tab}, "extra": 1}),
                cx
            )),
            Code::BadRequest
        );
        let open = workspace.read_with(cx, |workspace, _| workspace.all_items().count());
        assert_eq!(open, 1, "nothing was done");
        assert_eq!(
            code(call("frobnicate", json!(null), cx)),
            Code::UnknownMethod
        );
    }

    /// A call runs through the registry in its window and answers once its effects flush, with the
    /// revision and what changed; a tab it opened says it was opened by another program until the
    /// person acts in it.
    #[gpui::test]
    fn do_runs_the_action_and_says_what_changed(cx: &mut TestAppContext) {
        let (workspace, cx, _dir) = studio(true, cx);
        let first = open_tab(&workspace, "Person", cx);
        let second = open_tab(&workspace, "Team", cx);
        let window = call("view", json!({}), cx).unwrap()["windows"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let before = call("view", json!({}), cx).unwrap()["revision"]
            .as_u64()
            .unwrap();

        let closed = call(
            "do",
            json!({"name": "studio::CloseTab", "args": {"tab": second}, "window": window}),
            cx,
        )
        .unwrap();
        assert_eq!(closed["window"], window.as_str());
        assert!(closed["revision"].as_u64().unwrap() > before);
        assert_eq!(closed["changed"]["tabs_closed"], json!([second]));
        assert_eq!(closed["changed"]["focus"]["tab"], json!(first));

        // An action that opens a tab: a stand-in for `ShowLink`'s handler, to test the control
        // socket alone. Studio's own handlers, in two windows, are `studio`'s test
        // `an_agents_call_acts_only_in_the_window_it_names`.
        workspace.update(cx, |workspace, cx| {
            // Drawn again, so its root carries the handler.
            cx.notify();
            workspace.register_action(|workspace, action: &ShowLink, window, cx| {
                let key = action.url.clone();
                workspace.open_item_with(key.clone(), false, window, cx, |_, cx| Shown {
                    thing: Thing::Type(key),
                    cards: false,
                    focus_handle: cx.focus_handle(),
                    edited: 0,
                });
            });
        });
        cx.run_until_parked();
        let opened = call(
            "do",
            json!({"name": "studio::ShowLink", "args": {"url": "Project"}}),
            cx,
        )
        .unwrap();
        let tabs = opened["changed"]["tabs_opened"].as_array().unwrap().clone();
        assert_eq!(tabs.len(), 1, "{opened}");
        let marked = |cx: &mut VisualTestContext| {
            workspace.read_with(cx, |workspace, _| {
                workspace
                    .all_items()
                    .filter(|item| workspace.opened_by_program(item.item_id()))
                    .map(|item| tab_id(item.item_id()))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(marked(cx), vec![tabs[0].as_str().unwrap().to_owned()]);

        let nothing = call(
            "do",
            json!({"name": "studio::CloseTab", "args": {"tab": "tab:0"}}),
            cx,
        )
        .expect_err("a tab not here is declined");
        assert_eq!(nothing.code, Code::Declined);
        assert!(
            nothing.message.contains("no tab tab:0"),
            "{}",
            nothing.message
        );

        cx.simulate_keystrokes("a");
        cx.run_until_parked();
        assert!(marked(cx).is_empty(), "the person typed in it");

        // A tab closed before the person acted in it takes its mark with it.
        let again = call(
            "do",
            json!({"name": "studio::ShowLink", "args": {"url": "Team"}}),
            cx,
        )
        .unwrap();
        let tab = again["changed"]["tabs_opened"][0]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(marked(cx), std::slice::from_ref(&tab));
        let id = workspace.read_with(cx, |workspace, _| {
            workspace
                .all_items()
                .map(|item| item.item_id())
                .find(|id| tab_id(*id) == tab)
                .unwrap()
        });
        call(
            "do",
            json!({"name": "studio::CloseTab", "args": {"tab": tab}}),
            cx,
        )
        .unwrap();
        cx.run_until_parked();
        let kept = workspace.read_with(cx, |workspace, _| workspace.opened_by_program(id));
        assert!(!kept, "no mark is left for a tab that is gone");
    }

    /// An action is available where the window named offers it, whatever the window in front
    /// offers: the first window's tab offers its cards, the second, empty, offers none.
    #[gpui::test]
    fn an_action_is_available_where_the_window_named_offers_it(cx: &mut TestAppContext) {
        let (workspace, cx, _dir) = studio(true, cx);
        open_tab_offering(&workspace, "Person", true, cx);
        // Opened at once: `App::open_window` opens on a later turn.
        let other = cx.add_window(Workspace::new);
        cx.run_until_parked();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let in_front = cx.update(|window, _| window_id(window.window_handle()));
        let behind = window_id(other.into());
        let cards = |window: &str, cx: &mut VisualTestContext| {
            call(
                "do",
                json!({"name": "studio_graph::OpenAsCards", "window": window}),
                cx,
            )
        };
        assert!(
            cards(&in_front, cx).is_ok(),
            "the window in front offers it"
        );
        let refused = cards(&behind, cx).expect_err("not offered there");
        assert_eq!(refused.code, Code::NotAvailable, "{}", refused.message);
        let blank = call("do", json!({"name": "studio::GoBack", "window": ""}), cx)
            .expect_err("a blank window");
        assert_eq!(blank.code, Code::WindowNotFound);
    }

    /// `events` answers with the revision now, and the control socket's watch follows every rise.
    #[gpui::test]
    fn events_follow_the_revision(cx: &mut TestAppContext) {
        let (workspace, cx, _dir) = studio(true, cx);
        let first = call("events", json!(null), cx).unwrap()["revision"]
            .as_u64()
            .unwrap();
        open_tab(&workspace, "Person", cx);
        let watch = cx.update(|_, cx| cx.global::<ControlSocket>().watch.clone());
        let now = cx.update(|_, cx| SnapshotRevision::global(cx).read(cx).revision());
        assert!(now > first);
        assert_eq!(watch.revision_for_test(), now);
        cx.update(|_, cx| set_enabled(false, cx));
        assert!(!watch.enabled());
    }

    /// A stand-in for the agent panel's composer: where the person types, in a dock.
    struct Composer {
        focus_handle: FocusHandle,
    }

    impl Render for Composer {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().track_focus(&self.focus_handle).size_full()
        }
    }

    /// A composer in the right dock, with the person's keyboard in it.
    fn composer(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> FocusHandle {
        let field = workspace.update_in(cx, |workspace, _, cx| {
            let field = cx.focus_handle();
            let view = cx.new(|_| Composer {
                focus_handle: field.clone(),
            });
            workspace.add_panel(
                PanelPosition::Right,
                "agent",
                "Agent",
                ui::IconName::Table,
                view.into(),
                cx,
            );
            workspace.activate_panel("agent", cx);
            field
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&field, cx));
        cx.run_until_parked();
        field
    }

    /// `ShowLink`, as a stand-in handler: opens a tab of the type the link names, now, or, for
    /// a link that starts `later:`, once a second has passed, as a tab opens after a read.
    fn open_on_show_link(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
        workspace.update(cx, |workspace, cx| {
            cx.notify();
            workspace.register_action(|this, action: &ShowLink, window, cx| {
                let (key, later) = match action.url.strip_prefix("later:") {
                    Some(key) => (key.to_owned(), true),
                    None => (action.url.clone(), false),
                };
                let open = move |workspace: &mut Workspace,
                                 window: &mut Window,
                                 cx: &mut Context<Workspace>| {
                    workspace.open_item_with(key.clone(), false, window, cx, |_, cx| Shown {
                        thing: Thing::Type(key),
                        cards: false,
                        focus_handle: cx.focus_handle(),
                        edited: 0,
                    });
                };
                if later {
                    cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(1))
                            .await;
                        this.update_in(cx, open).ok();
                    })
                    .detach();
                } else {
                    open(this, window, cx);
                }
            });
        });
        cx.run_until_parked();
    }

    fn front(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
        workspace.read_with(cx, |workspace, _| {
            workspace.active_item().map(|item| tab_id(item.item_id()))
        })
    }

    fn holds(field: &FocusHandle, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, _| field.is_focused(window))
    }

    /// Finding 2: another program's action leaves the person's keyboard where it was, though
    /// the tab it opens comes to the front: at once, and when the tab opens a second later; a
    /// key the person types meanwhile is theirs and changes nothing. The action is dispatched at
    /// the tab in front, so one only a tab handles reaches it with the keyboard elsewhere.
    #[gpui::test]
    fn an_agents_action_leaves_the_persons_keyboard_where_it_was(cx: &mut TestAppContext) {
        let (workspace, cx, _dir) = studio(true, cx);
        open_tab(&workspace, "Person", cx);
        open_on_show_link(&workspace, cx);
        let field = composer(&workspace, cx);

        let opened = call(
            "do",
            json!({"name": "studio::ShowLink", "args": {"url": "Project"}}),
            cx,
        )
        .unwrap();
        let project = opened["changed"]["tabs_opened"][0]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(front(&workspace, cx).as_deref(), Some(project.as_str()));
        assert!(holds(&field, cx), "the keyboard stayed in the composer");

        // An action only the tab in front handles reaches it, with the keyboard in the composer.
        call(
            "do",
            json!({"name": "studio_node::EditText", "args":
                {"type_name": "Project", "id": "p1", "property": "notes", "edits": []}}),
            cx,
        )
        .expect("the tab in front handles it");
        let edited = workspace.read_with(cx, |workspace, cx| {
            workspace
                .active_item()
                .and_then(|item| item.to_any().downcast::<Shown>().ok())
                .map(|tab| tab.read(cx).edited)
        });
        assert_eq!(edited, Some(1));
        assert!(holds(&field, cx));

        // A tab that opens after the call answered, while the person types.
        call(
            "do",
            json!({"name": "studio::ShowLink", "args": {"url": "later:Team"}}),
            cx,
        )
        .unwrap();
        cx.simulate_keystrokes("a");
        cx.run_until_parked();
        assert!(holds(&field, cx));
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
        let team = front(&workspace, cx).unwrap();
        assert_ne!(team, project, "the late tab opened and came to the front");
        assert!(holds(&field, cx), "and the keyboard stayed in the composer");
    }

    /// The person's own action still moves the keyboard as it always has, with no program
    /// acting and after one has: the tab it opens takes it, and keeps it.
    #[gpui::test]
    fn the_persons_own_action_still_takes_the_keyboard_to_its_tab(cx: &mut TestAppContext) {
        let (workspace, cx, _dir) = studio(true, cx);
        open_tab(&workspace, "Person", cx);
        open_on_show_link(&workspace, cx);
        let field = composer(&workspace, cx);
        cx.update(|_, cx| {
            cx.bind_keys([
                gpui::KeyBinding::new(
                    "ctrl-1",
                    ShowLink {
                        url: "Project".into(),
                    },
                    None,
                ),
                gpui::KeyBinding::new("ctrl-2", ShowLink { url: "Team".into() }, None),
            ])
        });
        let focused_tab = |cx: &mut VisualTestContext| {
            workspace.update_in(cx, |workspace, window, cx| {
                workspace
                    .active_item()
                    .is_some_and(|item| item.focus_handle(cx).is_focused(window))
            })
        };

        cx.simulate_keystrokes("ctrl-1");
        cx.run_until_parked();
        assert!(
            focused_tab(cx),
            "the person's key took the keyboard to the tab"
        );

        cx.update(|window, cx| window.focus(&field, cx));
        cx.run_until_parked();
        call(
            "do",
            json!({"name": "studio::ShowLink", "args": {"url": "Topic"}}),
            cx,
        )
        .unwrap();
        assert!(holds(&field, cx), "the program's did not");
        cx.simulate_keystrokes("ctrl-2");
        cx.run_until_parked();
        assert!(
            focused_tab(cx),
            "the person's key still does, and it stays there"
        );
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
        assert!(focused_tab(cx));
    }
}
