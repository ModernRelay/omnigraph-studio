//! The control socket's side in Studio (spec 055): the calls the transport passes to the main
//! thread, answered one at a time, each as one update between two input events, as the palette's
//! dispatch runs.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Action, AnyWindowHandle, App, AsyncApp, Global, Subscription};
use serde::Deserialize;
use serde_json::{Value, json};
use studio_actions::registry::{self, Reach};
use studio_settings::StudioSettings;
use studio_workspace::workspace_snapshot::{
    self, RevisionChanged, SnapshotRevision, WorkspaceSnapshot, tab_id, window_id,
};

use crate::activity::{self, Activity, Outcome};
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
            let answer = answer_by(&pending.call, pending.deadline, cx).await;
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

/// Answers one call, made just now.
pub async fn answer(call: &Call, cx: &mut AsyncApp) -> Answer {
    answer_by(call, Instant::now() + crate::protocol::CALL_TIMEOUT, cx).await
}

/// Answers one call whose caller waits until `deadline`.
pub async fn answer_by(call: &Call, deadline: Instant, cx: &mut AsyncApp) -> Answer {
    match call.method.as_str() {
        "help" => Ok(crate::help(cx.update(|cx| enabled(cx)))),
        "view" => cx.update(|cx| view(&call.params, cx)),
        "do" => run(&call.params, deadline, cx).await,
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

/// The workspace snapshot, or one window of it.
fn view(raw: &Value, cx: &mut App) -> Answer {
    gate(cx)?;
    let ViewParams { window } = params(raw)?;
    let mut snapshot = snapshot(cx);
    if window.is_some() {
        let id = resolve(&snapshot, window.as_deref())?;
        snapshot.windows.retain(|window| window.id == id);
    }
    Ok(serde_json::to_value(snapshot).unwrap_or_default())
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
    Ok(json!({"revision": revision, "epoch": workspace_snapshot::epoch()}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DoParams {
    name: String,
    #[serde(default)]
    args: Option<Value>,
    #[serde(default)]
    window: Option<String>,
    /// The tab to run the action in, as its keyboard would, wherever the window's keyboard is.
    #[serde(default)]
    tab: Option<String>,
    /// Who asks, by its own name: an untrusted label the status bar shows, and nothing else reads
    /// (`activity::caller_label`).
    #[serde(default)]
    caller: Option<String>,
}

/// What a `do` checked and ran, and Studio before it.
struct Ran {
    name: String,
    window: String,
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

/// How often a call whose action holds its answer looks again ([`registry::hold`]).
const HOLD_POLL: Duration = Duration::from_millis(10);

/// What a call leaves of its time for its answer to reach the caller, past the wait for what
/// its action holds.
const ANSWER_MARGIN: Duration = Duration::from_secs(1);

/// The longest a call waits for what its action holds: a read that decides it (whether a node
/// exists) lands well within it, and one slower is answered as pending rather than risk the
/// caller's deadline.
const HOLD_AT_MOST: Duration = Duration::from_secs(3);

/// Runs an action for an agent: checked in the spec's order (the gate, that agents may run it,
/// its arguments, the window, that it is available there), dispatched in that window through
/// the registry, and answered with the revision and what changed once its effects flushed: in
/// the next update, with nothing awaited between, so no input and no other task runs between
/// the dispatch and the answer. An action whose outcome a read decides (whether a node exists)
/// holds the answer until the read lands ([`registry::hold`]), within the caller's time; other
/// work an action starts that lands later (a read's rows, an expansion's second level) is
/// `pending` in the answer, and `events` says when the revision rises again. The call's activity
/// record begins before it is checked and ends with its answer ([`record_outcome`]).
async fn run(raw: &Value, deadline: Instant, cx: &mut AsyncApp) -> Answer {
    let record = cx.update(|cx| begin(raw, cx));
    let (answer, held) = match cx.update(|cx| check_and_dispatch(raw, record, cx)) {
        Ok(ran) => answered(ran, deadline, cx).await,
        Err(refused) => (Err(refused), registry::HeldWork::default()),
    };
    if let Some(id) = record {
        record_outcome(id, &answer, held, cx);
    }
    answer
}

/// Begins the activity record of a `do` the gate lets through, for an action the registry has:
/// a name it does not have is the caller's text, which the status bar never shows.
fn begin(raw: &Value, cx: &mut App) -> Option<u64> {
    if !enabled(cx) {
        return None;
    }
    let call: DoParams = serde_json::from_value(raw.clone()).ok()?;
    let (action, _) = registry::entries().find(|(name, _)| *name == call.name)?;
    let caller = activity::caller_label(call.caller.as_deref());
    let now = cx.background_executor().now();
    Some(Activity::global(cx).update(cx, |activity, cx| activity.begin(caller, action, now, cx)))
}

/// How long a call's activity record waits for the work it held past its answer to land before
/// it stays pending: as long as a caller's whole call may take.
const LAND_AT_MOST: Duration = crate::protocol::CALL_TIMEOUT;

/// Records how a call ended in its activity record: the one place an answer becomes the record's
/// outcome (spec 055, The activity record). A `pending` answer leaves the outcome open: it closes
/// as done when the work the action held lands, within [`LAND_AT_MOST`], and is shown as pending
/// when what is pending is not held work (the person is asked first) or it does not land.
fn record_outcome(id: u64, answer: &Answer, held: registry::HeldWork, cx: &mut AsyncApp) {
    let outcome = Outcome::of(answer);
    // It closes by itself only when all that is pending is work the action held.
    let pending: Vec<&str> = answer
        .as_ref()
        .ok()
        .and_then(|answer| answer.get("pending"))
        .and_then(Value::as_array)
        .map(|why| why.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let out = held.out();
    let closes = outcome == Outcome::Pending
        && !out.is_empty()
        && pending.iter().all(|why| out.iter().any(|held| held == why));
    let activity = cx.update(|cx| {
        let now = cx.background_executor().now();
        let activity = Activity::global(cx);
        activity.update(cx, |activity, cx| activity.end(id, outcome, now, cx));
        activity
    });
    if !closes {
        return;
    }
    cx.spawn(async move |cx| {
        let mut polls = LAND_AT_MOST.as_millis() / HOLD_POLL.as_millis();
        while polls > 0 && !held.out().is_empty() {
            cx.background_executor().timer(HOLD_POLL).await;
            polls -= 1;
        }
        if held.out().is_empty() {
            cx.update(|cx| {
                let now = cx.background_executor().now();
                activity.update(cx, |activity, cx| activity.land(id, now, cx));
            });
        }
    })
    .detach();
}

/// Holds the answer while the action holds it, within the caller's time, then answers: with the
/// work still held, which [`record_outcome`] watches land.
async fn answered(ran: Ran, deadline: Instant, cx: &mut AsyncApp) -> (Answer, registry::HeldWork) {
    let time = deadline
        .saturating_duration_since(Instant::now())
        .saturating_sub(ANSWER_MARGIN)
        .min(HOLD_AT_MOST);
    let mut polls = time.as_millis() / HOLD_POLL.as_millis();
    while polls > 0 && cx.update(|cx| !registry::held(cx).is_empty()) {
        cx.background_executor().timer(HOLD_POLL).await;
        polls -= 1;
    }
    cx.update(|cx| {
        let held = registry::held_work(cx);
        (answer_of(&ran, cx), held)
    })
}

/// The answer to a call that ran, once its effects flushed.
fn answer_of(ran: &Ran, cx: &mut App) -> Answer {
    // Work still held past the caller's time lands later, as a question to the person does.
    let mut pending = registry::held(cx);
    pending.extend(registry::take_pending(cx));
    let left_out = registry::left_out(cx);
    if let Some(reason) = registry::declined(cx)
        && pending.is_empty()
    {
        return Err(CallError::new(Code::Declined, reason));
    }
    let after = (snapshot(cx), views(cx), live_tabs(cx));
    // An action that changed nothing an agent can read, and has nothing still to land, says
    // so, whatever the action: one rule here, for every action, rather than a decline in
    // each handler that might be forgotten (spec 055, Tab state).
    let (before, now) = (&ran.before, &after);
    if before.0.revision == now.0.revision
        && before.1 == now.1
        && before.2 == now.2
        && pending.is_empty()
    {
        return Err(CallError::new(
            Code::Declined,
            format!(
                "{} changed nothing in {} that `view` describes: what it asks for is so already, or it does nothing where it ran.",
                ran.name, ran.window
            ),
        ));
    }
    let mut changed = changes::changed(moment(&ran.before), moment(&after), &ran.window);
    changed.left_out = left_out;
    mark_opened_by_program(&changed.tabs_opened, cx);
    pending.extend(changes::pending(&after.0, &changed));
    let mut answer = json!({"window": ran.window, "revision": after.0.revision,
                            "epoch": after.0.epoch, "changed": changed});
    // A window whose graph's server Studio cannot reach now: what the call opened or changed
    // there cannot read, which the answer says rather than leave it to look done.
    let server = after
        .0
        .windows
        .iter()
        .find(|window| window.id == ran.window)
        .and_then(|window| window.server.clone())
        .filter(|server| !server.ready());
    if let Some(server) = server {
        answer["server"] = serde_json::to_value(server).unwrap_or_default();
    }
    if !pending.is_empty() {
        answer["pending"] = json!(pending);
    }
    Ok(answer)
}

fn check_and_dispatch(raw: &Value, record: Option<u64>, cx: &mut App) -> Result<Ran, CallError> {
    gate(cx)?;
    let DoParams {
        name,
        args,
        window,
        tab,
        ..
    } = params(raw)?;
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
    if let Some(id) = record {
        let graph = before
            .0
            .windows
            .iter()
            .find(|shown| shown.id == window)
            .and_then(|shown| shown.graph.clone());
        let place = window.clone();
        Activity::global(cx).update(cx, |activity, cx| activity.place(id, place, graph, cx));
    }
    let handle = studio_workspace::workspaces(cx)
        .into_iter()
        .map(|(_, handle)| handle)
        .find(|handle| window_id(*handle) == window)
        .ok_or_else(|| CallError::new(Code::WindowNotFound, format!("{window} closed.")))?;
    let action = cx
        .build_action(&name, Some(args.clone()))
        .map_err(|error| bad_args("", error.to_string()))?;
    if let Some(reason) = registry::unavailable(action.as_ref(), cx) {
        return Err(CallError::new(Code::NotAvailable, reason));
    }
    // A call named to a tab runs on that tab wherever it is (spec 055): an action the tab
    // handles itself runs on it directly, drawn or not; any other runs where the tab's keyboard
    // is, which needs the tab drawn, in front of its pane.
    let named = match &tab {
        Some(tab) => Some(named_tab(handle, &window, tab, cx)?),
        None => None,
    };
    if let Some((item, front)) = &named {
        registry::listen(cx);
        let ran = handle
            .update(cx, |_, window, cx| {
                item.run_named(action.as_ref(), window, cx)
            })
            .unwrap_or(false);
        if ran {
            return Ok(Ran {
                name,
                window,
                before,
            });
        }
        registry::declined(cx);
        let tab = tab.as_deref().unwrap_or_default();
        if !front {
            return Err(CallError::new(
                Code::Declined,
                format!(
                    "{name} acts on the tab in front of its pane, and {tab} is behind another: bring it there with studio::ActivateTab first. What {tab} does itself runs on it wherever it is."
                ),
            ));
        }
    }
    let focus = named.as_ref().map(|(item, _)| item.focus_handle(cx));
    if !reaches(handle, action.as_ref(), focus.as_ref(), cx) {
        let reason = match &tab {
            Some(tab) => format!("{tab} does not handle {name}."),
            None => format!(
                "Nothing in {window} handles {name} where its keyboard is now. Name the tab that offers it (`tab`), or bring it to the front first."
            ),
        };
        return Err(CallError::new(Code::NotAvailable, reason));
    }
    // A handler that declines in the window says why, and the call answers with it.
    registry::listen(cx);
    let dispatched = handle.update(cx, |_, window, cx| match &focus {
        Some(focus) => registry::dispatch_from(&name, Some(args), focus, window, cx),
        None => registry::dispatch(&name, Some(args), window, cx),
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
        name,
        window,
        before,
    })
}

/// The tab `tab` of the window `window`, wherever the window holds it (the shown graph's panes,
/// or a graph's open behind), and whether it is drawn, in front of its pane.
fn named_tab(
    handle: AnyWindowHandle,
    window: &str,
    tab: &str,
    cx: &App,
) -> Result<(Box<dyn studio_workspace::ItemHandle>, bool), CallError> {
    studio_workspace::workspaces(cx)
        .into_iter()
        .find(|(_, shown)| *shown == handle)
        .and_then(|(workspace, _)| workspace.read(cx).named_tab(tab))
        .ok_or_else(|| {
            CallError::new(
                Code::NotAvailable,
                format!("{window} has no tab {tab}. `view` lists the tabs it shows."),
            )
        })
}

fn bad_args(field: &str, message: impl Into<String>) -> CallError {
    CallError {
        field: Some(field.to_owned()),
        ..CallError::new(Code::BadArgs, message)
    }
}

/// Whether GPUI's dispatch in `window` reaches a handler of `action`: one on the way from the
/// window's focused element to its root. An action offered to agents has no handler the app
/// registers for every window, which would act wherever it liked; `studio`'s registry test
/// holds every offered action to that, so the window's own path is the whole answer.
fn reaches(
    window: AnyWindowHandle,
    action: &dyn Action,
    focus: Option<&gpui::FocusHandle>,
    cx: &mut App,
) -> bool {
    window
        .update(cx, |_, window, cx| match focus {
            Some(focus) => window.is_action_available_in(action, focus, cx),
            None => window.is_action_available(action, cx),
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
        InteractiveElement as _, IntoElement, Render, SharedString, TestAppContext,
        VisualTestContext, Window, div,
    };
    use graph_store::GraphSession;
    use studio_actions::workspace::ShowLink;
    use studio_actions::{Thing, ViewKind};
    use studio_workspace::{Item, ItemEvent, ToastKind, Workspace};

    use super::*;
    use crate::protocol::GATE_CLOSED;

    /// A tab that shows a type as a table.
    struct Shown {
        thing: Thing,
        /// Its view strip offers its cards.
        cards: bool,
        focus_handle: FocusHandle,
    }

    impl EventEmitter<ItemEvent> for Shown {}

    impl Focusable for Shown {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().track_focus(&self.focus_handle)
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
                })
                .expect("opened")
        });
        cx.run_until_parked();
        tab_id(tab.entity_id())
    }

    /// Puts the window's server in `state`, as the window's connection says it.
    fn set_server(
        workspace: &Entity<Workspace>,
        state: graph_store::ConnectionState,
        cx: &mut VisualTestContext,
    ) {
        let connection = workspace.read_with(cx, |workspace, cx| {
            workspace.session().unwrap().read(cx).connection.clone()
        });
        connection.update(cx, |connection, cx| {
            connection.state = state;
            cx.notify();
        });
        cx.run_until_parked();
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
        // Offered there, it runs; this test's tab opens nothing for it, which the answer says.
        let ran = cards(&in_front, cx).expect_err("the test's tab opens no cards");
        assert_eq!(ran.code, Code::Declined, "the window in front offers it");
        assert!(ran.message.contains("changed nothing"), "{}", ran.message);
        let refused = cards(&behind, cx).expect_err("not offered there");
        assert_eq!(refused.code, Code::NotAvailable, "{}", refused.message);
        let blank = call("do", json!({"name": "studio::GoBack", "window": ""}), cx)
            .expect_err("a blank window");
        assert_eq!(blank.code, Code::WindowNotFound);
    }

    /// The records of `do` calls so far, oldest first.
    fn records(cx: &mut VisualTestContext) -> Vec<activity::Record> {
        cx.update(|_, cx| {
            let activity = Activity::global(cx);
            activity.read(cx).records().iter().cloned().collect()
        })
    }

    /// Every `do` the gate lets through, for an action the registry has, is one record: who
    /// asked, by its own name, the action, the window and how it ended. A decline keeps the words
    /// the window gave the person; a refusal before the action ran, fixed words. A name the
    /// registry lacks is the caller's own text, and makes no record; nor does a call the gate
    /// refuses.
    #[gpui::test]
    fn each_call_is_a_record_of_who_did_what_and_how_it_ended(cx: &mut TestAppContext) {
        let (workspace, cx, _dir) = studio(true, cx);
        // A call in a window that reads its server is done; one that cannot read is pending.
        set_server(&workspace, graph_store::ConnectionState::Ready, cx);
        let tab = open_tab(&workspace, "Person", cx);
        let run = |params: Value, cx: &mut VisualTestContext| call("do", params, cx);
        run(
            json!({"name": "studio::CloseTab", "args": {"tab": tab}, "caller": "Agent panel"}),
            cx,
        )
        .unwrap();
        run(
            json!({"name": "studio::CloseTab", "args": {"tab": "tab:404"}, "caller": "claude"}),
            cx,
        )
        .unwrap_err();
        run(json!({"name": "studio::Quit", "caller": "claude"}), cx).unwrap_err();
        run(
            json!({"name": "studio::NoSuchAction", "caller": "claude"}),
            cx,
        )
        .unwrap_err();
        cx.update(|_, cx| set_enabled(false, cx));
        run(
            json!({"name": "studio::CloseTab", "args": {"tab": tab}}),
            cx,
        )
        .unwrap_err();

        let window = cx.update(|window, _| window_id(window.window_handle()));
        let shown: Vec<_> = records(cx)
            .into_iter()
            .map(|record| (record.caller, record.action, record.window, record.outcome))
            .collect();
        assert_eq!(
            shown,
            [
                (
                    "Agent panel".to_owned(),
                    "studio::CloseTab",
                    Some(window.clone()),
                    Some(activity::Outcome::Done)
                ),
                (
                    "claude".to_owned(),
                    "studio::CloseTab",
                    Some(window),
                    Some(activity::Outcome::Declined(
                        "This window has no tab tab:404. `view` lists the tabs it shows.".into()
                    ))
                ),
                (
                    "claude".to_owned(),
                    "studio::Quit",
                    None,
                    Some(activity::Outcome::Declined(
                        "it is the person's alone".into()
                    ))
                ),
            ]
        );
    }

    /// A call answered `pending` leaves its record open: it closes as done when the work the
    /// action held lands, and stays pending when what is pending is not held work (the person is
    /// asked first). `record_outcome` is the one place an answer becomes an outcome.
    #[gpui::test]
    fn a_pending_call_closes_when_its_held_work_lands(cx: &mut TestAppContext) {
        let (_, cx, _dir) = studio(true, cx);
        let reading = "reading whether Person p9 exists";
        let begin = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let now = cx.background_executor().now();
                Activity::global(cx).update(cx, |activity, cx| {
                    activity.begin("claude".into(), "studio_graph::ShowNodeOnCanvas", now, cx)
                })
            })
        };
        let outcome = |id: u64, cx: &mut VisualTestContext| {
            records(cx)
                .into_iter()
                .find(|record| record.id == id)
                .and_then(|record| record.outcome)
        };
        let record =
            |id: u64, answer: Answer, held: registry::HeldWork, cx: &mut VisualTestContext| {
                cx.update(|_, cx| {
                    cx.spawn(async move |cx| record_outcome(id, &answer, held, cx))
                        .detach()
                });
                cx.run_until_parked();
            };

        // Held work, still out when the call was answered.
        let held_read = begin(cx);
        let (hold, held) = cx.update(|_, cx| {
            registry::listen(cx);
            let hold = registry::hold(reading, cx);
            let held = registry::held_work(cx);
            registry::declined(cx);
            (hold, held)
        });
        record(held_read, Ok(json!({"pending": [reading]})), held, cx);
        assert_eq!(outcome(held_read, cx), Some(activity::Outcome::Pending));
        drop(hold);
        cx.executor().advance_clock(HOLD_POLL * 2);
        cx.run_until_parked();
        assert_eq!(
            outcome(held_read, cx),
            Some(activity::Outcome::Done),
            "it landed"
        );

        // A question to the person is pending, and is not work the action holds.
        let asked = begin(cx);
        record(
            asked,
            Ok(json!({"pending": ["Studio asks the person first"]})),
            registry::HeldWork::default(),
            cx,
        );
        cx.executor().advance_clock(LAND_AT_MOST * 2);
        cx.run_until_parked();
        assert_eq!(outcome(asked, cx), Some(activity::Outcome::Pending));
    }

    /// No row value and no query text a call carries reaches what the status bar and its list
    /// show: the record holds the caller's label, the action's registry name, the window and the
    /// outcome, and a refusal before the action ran is said in fixed words.
    #[gpui::test]
    fn no_row_or_query_text_reaches_the_activity(cx: &mut TestAppContext) {
        let (_, cx, _dir) = studio(true, cx);
        let secrets = ["Acme Holdings", "secret_rows", "Ada Lovelace"];
        for params in [
            json!({"name": "studio_graph::NewQueryWithText",
                   "args": {"text": "query secret_rows() { match { $p: Person } return { $p } }"}}),
            json!({"name": "studio_graph::CreateView", "args": {
                "graph": "server:http://127.0.0.1:8787/dev",
                "view": {"name": "Ada Lovelace", "type": "Person",
                         "filters": [{"property": "owner", "op": "eq", "value": "Acme Holdings"}]}}}),
            json!({"name": "studio_graph::OpenType",
                   "args": {"type_name": "Person", "filter_id": 7, "via": "Acme Holdings"}}),
        ] {
            call("do", params, cx).unwrap_err();
        }
        let now = cx.update(|_, cx| cx.background_executor().now());
        let records = records(cx);
        assert_eq!(records.len(), 3, "each call is recorded");
        let mut said = format!("{records:?}");
        let glance = activity::glance(records.iter(), now);
        said.push_str(&format!("{:?}", activity::words(&glance)));
        for record in &records {
            said.push_str(&format!("{:?}", activity::row(record, now, "window:1")));
        }
        for secret in secrets {
            assert!(
                !said.contains(secret),
                "{secret} reached the activity: {said}"
            );
        }
    }

    /// A window whose graph's server Studio cannot reach says so in `view`, why included, and a
    /// call there says the window cannot read; `events` hears the server go (agent stress test,
    /// 2026-12-17: with the server stopped, calls answered as done and `view` said nothing).
    #[gpui::test]
    fn a_server_studio_cannot_reach_is_said_in_view_and_answers(cx: &mut TestAppContext) {
        let (workspace, cx, _dir) = studio(true, cx);
        let tab = open_tab(&workspace, "Person", cx);
        set_server(&workspace, graph_store::ConnectionState::Ready, cx);
        let view = call("view", json!({}), cx).unwrap();
        assert_eq!(view["windows"][0]["server"]["state"], "ready");
        let before = view["revision"].as_u64().unwrap();
        set_server(
            &workspace,
            graph_store::ConnectionState::Unreachable("the connection was refused".into()),
            cx,
        );
        let view = call("view", json!({}), cx).unwrap();
        assert!(
            view["revision"].as_u64().unwrap() > before,
            "the revision rises"
        );
        assert_eq!(
            view["windows"][0]["server"],
            json!({"state": "unreachable", "why": "the connection was refused"})
        );
        let done = call(
            "do",
            json!({"name": "studio::CloseTab", "args": {"tab": tab}}),
            cx,
        )
        .unwrap();
        assert_eq!(done["server"]["state"], "unreachable", "{done}");
        // Nor does the status bar's record say it is done: it waits on the server, as a call
        // whose work is still out does (#239's outcome).
        let last = records(cx).last().cloned().expect("a record");
        assert_eq!(last.outcome, Some(activity::Outcome::Pending));
    }

    /// An action that can decide only after a read (whether the branch it names exists) holds the
    /// call ([`registry::hold`]) and declines with an error toast once the read lands: the call is
    /// answered with that decline, or with what the action then opened (agent stress test,
    /// 2026-12-17: `OpenBranch` to a missing branch answered as done and opened a tab to say 404).
    #[gpui::test]
    fn a_call_is_answered_once_its_actions_late_decision_lands(cx: &mut TestAppContext) {
        let (workspace, cx, _dir) = studio(true, cx);
        // A stand-in for the branch actions' handler (`Workspace::open_with_branch`), to test the
        // control socket alone; theirs is `review`'s `a_branch_the_graph_does_not_have_declines`.
        workspace.update(cx, |workspace, cx| {
            // Drawn again, so its root carries the handler.
            cx.notify();
            workspace.register_action(
                |_, action: &studio_actions::graph::OpenBranch, window, cx| {
                    let branch = action.branch.clone();
                    let hold = registry::hold(format!("reading whether dev has {branch}"), cx);
                    cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(50))
                            .await;
                        this.update_in(cx, |workspace, window, cx| {
                            if branch == "nope" {
                                workspace.show_toast(
                                    ToastKind::Error,
                                    "dev has no branch nope.",
                                    cx,
                                );
                            } else {
                                workspace.open_item_with(
                                    branch.clone(),
                                    false,
                                    window,
                                    cx,
                                    |_, cx| Shown {
                                        thing: Thing::Branch(branch),
                                        cards: false,
                                        focus_handle: cx.focus_handle(),
                                    },
                                );
                            }
                        })
                        .ok();
                        drop(hold);
                    })
                    .detach();
                },
            );
        });
        cx.run_until_parked();
        let declined = call(
            "do",
            json!({"name": "studio_graph::OpenBranch", "args": {"branch": "nope"}}),
            cx,
        )
        .expect_err("declined");
        assert_eq!(declined.code, Code::Declined);
        assert_eq!(declined.message, "dev has no branch nope.");
        // The activity record (#239) ends with the late decision, as the status bar says it.
        let last = records(cx).last().cloned().expect("a record");
        assert_eq!(
            last.outcome,
            Some(activity::Outcome::Declined(
                "dev has no branch nope.".into()
            ))
        );
        let went = call(
            "do",
            json!({"name": "studio_graph::OpenBranch", "args": {"branch": "feature"}}),
            cx,
        )
        .expect("went ahead");
        assert_eq!(
            went["changed"]["tabs_opened"].as_array().map(Vec::len),
            Some(1),
            "{went}"
        );
        assert!(went.get("pending").is_none(), "{went}");
    }

    /// `view`, every `do` answer and `events` name this Studio by its epoch, one for the process:
    /// the revision and the window and tab ids start again in a Studio that restarted, so an agent
    /// compares a revision only under the epoch it read it with (agent stress test, 2026-12-17).
    #[gpui::test]
    fn every_answer_names_its_studio_by_an_epoch(cx: &mut TestAppContext) {
        let (workspace, cx, _dir) = studio(true, cx);
        let epoch = workspace_snapshot::epoch();
        assert!(!epoch.is_empty());
        let view = call("view", json!({}), cx).unwrap();
        assert_eq!(view["epoch"], epoch);
        let tab = open_tab(&workspace, "Person", cx);
        let done = call(
            "do",
            json!({"name": "studio::CloseTab", "args": {"tab": tab}}),
            cx,
        )
        .unwrap();
        assert_eq!(done["epoch"], epoch);
        assert_eq!(call("events", json!(null), cx).unwrap()["epoch"], epoch);
        assert_eq!(
            call("view", json!({}), cx).unwrap()["epoch"],
            epoch,
            "the same while the process runs"
        );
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
}
