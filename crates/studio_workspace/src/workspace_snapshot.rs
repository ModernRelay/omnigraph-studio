//! The workspace snapshot (spec 055): what an agent outside Studio reads of its windows. Each
//! window's graph and branch, the other graphs it has open, its panes and their tabs, and every
//! graph's saved views, by identifiers only: a tab is its thing, its view, its link and the
//! commit it holds, never its title, rows or text, which can hold the graph's values. An agent
//! reads those with the `omnigraph` CLI, under the server's policy. The shown graph's schema is
//! described by its identifiers too (type, property and edge names, and each property's type),
//! so an agent with no CLI target for the graph still names what the graph holds.
//!
//! [`SnapshotRevision`] holds the last snapshot and its revision, which rises by one on every
//! change to what the snapshot describes. It compares a new snapshot with the last after each
//! change to a window, a graph's session or the settings, once the app's effects have flushed,
//! and says so with [`RevisionChanged`]. Nothing is described until something asks for it
//! ([`SnapshotRevision::global`]), so a Studio no agent reads pays nothing.

use std::collections::{BTreeMap, HashMap, HashSet};

use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EntityId, EventEmitter, Global,
    Subscription,
};
use serde::Serialize;
use studio_actions::views::ViewShape;
use studio_actions::{Link, Thing, ViewKind};
use studio_settings::StudioSettings;

use graph_store::ConnectionRegistry;

use crate::link::{Target, link_to};
use crate::{ItemHandle, Workspace, workspaces};

/// The most windows a snapshot describes; the focused one is always among them.
pub const MAX_WINDOWS: usize = 64;
/// The most bytes a snapshot takes as JSON. Past it, saved views and then tabs are left out
/// from the end, and `truncated` says so.
pub const MAX_BYTES: usize = 256 * 1024;

/// What Studio's windows show, by identifiers only.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct WorkspaceSnapshot {
    /// Rises by one on every change to what the rest describes.
    pub revision: u64,
    /// Every window with a workspace, in the order they were opened.
    pub windows: Vec<WindowSnapshot>,
    /// Each graph's saved views, by the graph's key, in the order they were made.
    pub views: BTreeMap<String, Vec<ViewSnapshot>>,
    /// Windows, views or tabs were left out to keep within [`MAX_WINDOWS`] and [`MAX_BYTES`].
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WindowSnapshot {
    /// `window:<n>`, for as long as Studio runs.
    pub id: String,
    /// The window is in front.
    pub focused: bool,
    /// The graph the window shows, by its key (`server:<url>/<graph>` or a cluster's), and its
    /// branch; none in a window that shows no graph.
    pub graph: Option<String>,
    pub branch: Option<String>,
    /// How the `omnigraph` CLI reaches the shown graph: the operator file's target it came from,
    /// and the graph's name; `null` when no target names it (an address typed in, the
    /// environment's server) or the window shows no graph.
    pub cli: Option<CliTarget>,
    /// The shown graph's schema, by its identifiers; none in a window that shows no graph.
    pub schema: Option<SchemaSnapshot>,
    /// The other graphs open in the window, in the switcher's order.
    pub behind: Vec<GraphSnapshot>,
    /// The pane with the keyboard, by its place in `panes`.
    pub active_pane: usize,
    /// The shown graph's panes, top-left first.
    pub panes: Vec<PaneSnapshot>,
}

/// What to pass the `omnigraph` CLI for a graph: `omnigraph <command> --target <target> --graph <graph>`.
/// Derived from the graph list's entry and the operator file each time, never kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CliTarget {
    pub target: String,
    pub graph: String,
}

/// A graph's schema as the snapshot describes it: its node and edge types and their properties,
/// by name and type, never a row, a count or a value; or that Studio has not read it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SchemaSnapshot {
    /// Studio is reading it, or has yet to.
    Loading,
    /// Studio could not read it; the window says why.
    Failed,
    Loaded {
        nodes: Vec<TypeSnapshot>,
        edges: Vec<EdgeSnapshot>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TypeSnapshot {
    #[serde(rename = "type")]
    pub name: String,
    /// The `@key` property, whose value is a node's id, when the type declares one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub properties: Vec<PropertySnapshot>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EdgeSnapshot {
    #[serde(rename = "type")]
    pub name: String,
    pub from: String,
    pub to: String,
    pub properties: Vec<PropertySnapshot>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PropertySnapshot {
    pub name: String,
    /// As the schema states it: `String`, `I32?`, `[String]`, `enum(a, b)`.
    #[serde(rename = "type")]
    pub type_name: String,
}

impl SchemaSnapshot {
    fn of(schema: &graph_store::Loadable<std::sync::Arc<gq_language::SchemaModel>>) -> Self {
        use graph_store::Loadable;
        let properties = |properties: &[gq_language::Property]| {
            properties
                .iter()
                .map(|property| PropertySnapshot {
                    name: property.name.clone(),
                    type_name: property.display_type(),
                })
                .collect()
        };
        match schema {
            Loadable::NotLoaded | Loadable::Loading => Self::Loading,
            Loadable::Failed(_) => Self::Failed,
            Loadable::Loaded(model) => Self::Loaded {
                nodes: model
                    .nodes
                    .iter()
                    .map(|node| TypeSnapshot {
                        name: node.name.clone(),
                        key: node.key.clone(),
                        properties: properties(&node.properties),
                    })
                    .collect(),
                edges: model
                    .edges
                    .iter()
                    .map(|edge| EdgeSnapshot {
                        name: edge.name.clone(),
                        from: edge.from.clone(),
                        to: edge.to.clone(),
                        properties: properties(&edge.properties),
                    })
                    .collect(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GraphSnapshot {
    pub graph: String,
    pub branch: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PaneSnapshot {
    /// The tab in front, by its place in `tabs`; none in an empty pane.
    pub active: Option<usize>,
    pub tabs: Vec<TabSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TabSnapshot {
    /// `tab:<n>`, for as long as Studio runs.
    pub id: String,
    /// What the tab shows; none for a tab that shows no thing (a query, the settings).
    pub thing: Option<Thing>,
    pub view: Option<ViewKind>,
    /// The link that opens the tab again, or brings it to the front where it is open; none for
    /// a tab that shows no thing. A query's link would carry its text, so it is not given.
    pub link: Option<String>,
    /// The commit the tab is held at, read-only; none when it follows its branch.
    pub at_commit: Option<String>,
    /// The tab holds work that is not saved: closing it asks first.
    pub unsaved: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ViewSnapshot {
    pub id: String,
    pub name: String,
    /// The type a type's view shows; none for a query's view.
    #[serde(rename = "type")]
    pub type_name: Option<String>,
    /// The stored query, or the file's query, a query's view runs.
    pub query: Option<String>,
    pub shape: ViewShape,
}

/// The revision changed: the snapshot describes something else now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RevisionChanged {
    pub revision: u64,
}

/// The last snapshot and its revision, compared again after every change that may alter it.
pub struct SnapshotRevision {
    revision: u64,
    /// The last snapshot, without its revision.
    last: Option<WorkspaceSnapshot>,
    /// A comparison is due once the app's effects flush.
    owed: bool,
    /// The workspaces and sessions it watches, by entity: whatever they notify may change what
    /// is described.
    watched: HashMap<EntityId, Subscription>,
    _subscriptions: Vec<Subscription>,
}

struct GlobalSnapshotRevision(Entity<SnapshotRevision>);

impl Global for GlobalSnapshotRevision {}

impl EventEmitter<RevisionChanged> for SnapshotRevision {}

impl SnapshotRevision {
    /// The app's one, made the first time it is asked for: from then on it watches every window.
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(global) = cx.try_global::<GlobalSnapshotRevision>() {
            return global.0.clone();
        }
        let entity = cx.new(Self::new);
        cx.set_global(GlobalSnapshotRevision(entity.clone()));
        entity.update(cx, |this, cx| this.compare(cx));
        entity
    }

    fn new(cx: &mut Context<Self>) -> Self {
        let this = cx.entity().downgrade();
        let new_workspace = cx.observe_new(move |_: &mut Workspace, _, cx| {
            this.update(cx, |this, cx| this.owe(cx)).ok();
        });
        let this = cx.entity().downgrade();
        let window_closed = cx.on_window_closed(move |cx, _| {
            this.update(cx, |this, cx| this.owe(cx)).ok();
        });
        let settings = cx.observe_global::<StudioSettings>(|this, cx| this.owe(cx));
        let mut subscriptions = vec![new_workspace, window_closed, settings];
        // The graph list and the operator file name each graph's CLI target.
        if let Some(registry) = ConnectionRegistry::try_global(cx) {
            subscriptions.push(cx.observe(&registry, |this, _, cx| this.owe(cx)));
        }
        Self {
            revision: 0,
            last: None,
            owed: false,
            watched: HashMap::new(),
            _subscriptions: subscriptions,
        }
    }

    /// The revision of the last snapshot compared.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The snapshot as Studio is now, with its revision: compared at once, rather than when the
    /// effects flush.
    pub fn snapshot(&mut self, cx: &mut Context<Self>) -> WorkspaceSnapshot {
        self.compare(cx);
        WorkspaceSnapshot {
            revision: self.revision,
            ..self.last.clone().unwrap_or_default()
        }
    }

    /// Compares the snapshot once the app's effects flush, however many changes come first.
    fn owe(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.owed, true) {
            return;
        }
        let this = cx.entity().downgrade();
        cx.defer(move |cx| {
            this.update(cx, |this, cx| {
                if this.owed {
                    this.compare(cx);
                }
            })
            .ok();
        });
    }

    /// Describes Studio now, and raises the revision when that differs from the last.
    fn compare(&mut self, cx: &mut Context<Self>) {
        self.owed = false;
        self.watch(cx);
        let now = describe(cx);
        if self.last.as_ref() != Some(&now) {
            self.last = Some(now);
            self.revision += 1;
            cx.emit(RevisionChanged {
                revision: self.revision,
            });
        }
    }

    /// Watches every workspace and every open graph's session, and lets go of those gone.
    fn watch(&mut self, cx: &mut Context<Self>) {
        let mut seen = HashSet::new();
        for (workspace, _) in workspaces(cx) {
            let sessions: Vec<_> = workspace
                .read(cx)
                .open_graphs()
                .into_iter()
                .map(|(session, _)| session)
                .collect();
            seen.insert(workspace.entity_id());
            self.watched
                .entry(workspace.entity_id())
                .or_insert_with(|| cx.observe(&workspace, |this, _, cx| this.owe(cx)));
            for session in sessions {
                seen.insert(session.entity_id());
                self.watched
                    .entry(session.entity_id())
                    .or_insert_with(|| cx.observe(&session, |this, _, cx| this.owe(cx)));
            }
        }
        self.watched.retain(|id, _| seen.contains(id));
    }
}

/// The CLI target of the graph filed under `key`: its graph list entry's, while the operator file
/// it came from still has that target there ([`graph_store::operator_file::OperatorFile::target_of`]).
fn cli_target(key: &str, cx: &App) -> Option<CliTarget> {
    let registry = ConnectionRegistry::try_global(cx)?;
    let registry = registry.read(cx);
    let entry = registry
        .entries()
        .iter()
        .find(|entry| entry.address.key() == key)?;
    Some(CliTarget {
        target: registry.operator().target_of(entry)?.to_owned(),
        graph: entry.address.graph.clone(),
    })
}

/// Studio's windows and saved views as they are now, within the caps, with revision 0.
pub fn describe(cx: &App) -> WorkspaceSnapshot {
    let open = cx.windows();
    let front = cx.active_window();
    let windows: Vec<WindowSnapshot> = workspaces(cx)
        .into_iter()
        .filter(|(_, handle)| open.contains(handle))
        .map(|(workspace, handle)| {
            workspace
                .read(cx)
                .describe(handle, front == Some(handle), cx)
        })
        .collect();
    let mut views = BTreeMap::new();
    if let Some(settings) = cx.try_global::<StudioSettings>() {
        for (graph, overrides) in &settings.graphs {
            if overrides.views.is_empty() {
                continue;
            }
            let described = overrides
                .views
                .iter()
                .map(|view| ViewSnapshot {
                    id: view.key(),
                    name: view.name.clone(),
                    type_name: (!view.type_name.is_empty()).then(|| view.type_name.clone()),
                    query: view.query.as_ref().map(|query| query.label()),
                    shape: view.shape,
                })
                .collect();
            views.insert(graph.clone(), described);
        }
    }
    let mut snapshot = WorkspaceSnapshot {
        revision: 0,
        windows,
        views,
        truncated: false,
    };
    within_caps(&mut snapshot);
    snapshot
}

/// Keeps the snapshot within [`MAX_WINDOWS`] and [`MAX_BYTES`], and says when it left anything
/// out.
fn within_caps(snapshot: &mut WorkspaceSnapshot) {
    let windows = &mut snapshot.windows;
    if windows.len() > MAX_WINDOWS {
        // The focused window stays, with the first ones opened.
        let focused = windows.iter().position(|window| window.focused);
        if let Some(at) = focused.filter(|at| *at >= MAX_WINDOWS) {
            windows.swap(at, MAX_WINDOWS - 1);
        }
        windows.truncate(MAX_WINDOWS);
        snapshot.truncated = true;
    }
    within_bytes(snapshot, MAX_BYTES);
}

impl WorkspaceSnapshot {
    /// The window `id` of it, as `omnigraph-studio view --window` gives it, with only the saved
    /// views of the graphs that window has open (shown or behind), and within `max_bytes` as
    /// [`MAX_BYTES`] bounds the whole: what Studio's agent panel tells its agent the person is
    /// looking at (spec 056). `None` when it describes no such window.
    pub fn of_window(&self, id: &str, max_bytes: usize) -> Option<WorkspaceSnapshot> {
        let window = self.windows.iter().find(|window| window.id == id)?.clone();
        let graphs: HashSet<&str> = window
            .graph
            .iter()
            .map(String::as_str)
            .chain(window.behind.iter().map(|behind| behind.graph.as_str()))
            .collect();
        let views = self
            .views
            .iter()
            .filter(|(graph, _)| graphs.contains(graph.as_str()))
            .map(|(graph, views)| (graph.clone(), views.clone()))
            .collect();
        let mut one = WorkspaceSnapshot {
            revision: self.revision,
            windows: vec![window],
            views,
            truncated: self.truncated,
        };
        within_bytes(&mut one, max_bytes);
        Some(one)
    }
}

/// Leaves saved views, then tabs, out from the end until the snapshot takes at most
/// `max_bytes`, counting its revision at its widest.
fn within_bytes(snapshot: &mut WorkspaceSnapshot, max_bytes: usize) {
    let size = |snapshot: &WorkspaceSnapshot| {
        serde_json::to_vec(&WorkspaceSnapshot {
            revision: u64::MAX,
            truncated: true,
            ..snapshot.clone()
        })
        .map_or(0, |json| json.len())
    };
    let mut over = size(snapshot).saturating_sub(max_bytes);
    while over > 0 {
        let left_out = left_out_last(snapshot);
        let Some(bytes) = left_out else { break };
        snapshot.truncated = true;
        over = over.saturating_sub(bytes);
        // What one element takes is its JSON and a comma; an exact count settles the rest.
        if over == 0 {
            over = size(snapshot).saturating_sub(max_bytes);
        }
    }
}

/// Leaves out the last saved view, or the last tab when no view is left, and says how many bytes
/// it took; none when there is nothing left to leave out.
fn left_out_last(snapshot: &mut WorkspaceSnapshot) -> Option<usize> {
    if let Some(graph) = snapshot.views.keys().next_back().cloned() {
        let views = snapshot.views.get_mut(&graph)?;
        let view = views.pop()?;
        if views.is_empty() {
            snapshot.views.remove(&graph);
        }
        return Some(json_bytes(&view));
    }
    for window in snapshot.windows.iter_mut().rev() {
        for pane in window.panes.iter_mut().rev() {
            if let Some(tab) = pane.tabs.pop() {
                if pane.active.is_some_and(|active| active >= pane.tabs.len()) {
                    pane.active = pane.tabs.len().checked_sub(1);
                }
                return Some(json_bytes(&tab));
            }
        }
    }
    None
}

/// What one element of a list takes as JSON: itself and a comma.
fn json_bytes(value: &impl Serialize) -> usize {
    serde_json::to_vec(value).map_or(0, |json| json.len()) + 1
}

impl Workspace {
    /// This window as the snapshot describes it.
    fn describe(&self, handle: AnyWindowHandle, focused: bool, cx: &App) -> WindowSnapshot {
        let shown = self.session.as_ref().map(|session| session.read(cx));
        let target = shown.map(|session| Target {
            address: session.address.clone(),
            branch: Some(session.branch.clone()),
        });
        let order = self.center.panes();
        let panes = order
            .iter()
            .filter_map(|id| self.pane(*id))
            .map(|pane| PaneSnapshot {
                active: (!pane.items.is_empty()).then_some(pane.active),
                tabs: pane
                    .items
                    .iter()
                    .map(|item| describe_tab(item.as_ref(), target.as_ref(), cx))
                    .collect(),
            })
            .collect();
        WindowSnapshot {
            id: window_id(handle),
            focused,
            graph: shown.map(|session| session.overrides_key()),
            branch: shown.map(|session| session.branch.clone()),
            cli: shown.and_then(|session| cli_target(&session.overrides_key(), cx)),
            schema: shown.map(|session| SchemaSnapshot::of(&session.schema)),
            behind: self
                .open_graphs()
                .into_iter()
                .filter(|(_, shown)| !shown)
                .map(|(session, _)| {
                    let session = session.read(cx);
                    GraphSnapshot {
                        graph: session.overrides_key(),
                        branch: session.branch.clone(),
                    }
                })
                .collect(),
            active_pane: order
                .iter()
                .position(|id| *id == self.active_pane)
                .unwrap_or_default(),
            panes,
        }
    }
}

/// A window's id in the snapshot, `window:<n>`, for as long as Studio runs.
pub fn window_id(window: AnyWindowHandle) -> String {
    format!("window:{}", window.window_id().as_u64())
}

/// A tab's id in the snapshot, `tab:<n>`, for as long as Studio runs.
pub fn tab_id(item: EntityId) -> String {
    format!("tab:{}", item.as_u64())
}

/// A tab as the snapshot describes it: what it shows and how, never what it reads.
fn describe_tab(item: &dyn ItemHandle, target: Option<&Target>, cx: &App) -> TabSnapshot {
    let link = match (item.link(cx), target) {
        (Some(link @ Link::Thing { .. }), Some(target)) => Some(link_to(target, Some(&link))),
        _ => None,
    };
    TabSnapshot {
        id: tab_id(item.item_id()),
        thing: item.thing(cx),
        view: item.view_kind(cx),
        link,
        at_commit: item.held_at(cx),
        unsaved: item.is_dirty(cx),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{
        Context, FocusHandle, Focusable, InteractiveElement as _, IntoElement, Render,
        SharedString, TestAppContext, VisualTestContext, Window, div,
    };
    use graph_store::GraphSession;
    use studio_settings::{SavedFilter, SavedView};

    use super::*;
    use crate::{Item, ItemEvent};

    /// A tab that shows a thing, titled with what a graph's row would hold.
    struct Shown {
        thing: Thing,
        view: ViewKind,
        title: String,
        at_commit: Option<String>,
        dirty: bool,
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
            self.title.clone().into()
        }

        fn thing(&self, _: &App) -> Option<Thing> {
            Some(self.thing.clone())
        }

        fn view_kind(&self, _: &App) -> Option<ViewKind> {
            Some(self.view)
        }

        fn held_at(&self, _: &App) -> Option<String> {
            self.at_commit.clone()
        }

        fn is_dirty(&self, _: &App) -> bool {
            self.dirty
        }
    }

    /// A session for `graph` on the server at `url`, which answers every request with a 404.
    fn idle_session(url: &str, graph: &str, cx: &mut TestAppContext) -> Entity<GraphSession> {
        let http = http_client::FakeHttpClient::create(|_| async {
            Ok(http_client::http::Response::builder()
                .status(404)
                .body(http_client::AsyncBody::default())
                .unwrap())
        });
        let server = graph_store::ServerEntry {
            name: "test".into(),
            url: url.into(),
            source: graph_store::ServerSource::Environment,
            cluster: None,
            known_graphs: Vec::new(),
        };
        let connection = cx.new(|_| graph_store::Connection::new(server, None, http).unwrap());
        cx.new(|cx| GraphSession::new(connection, graph.into(), "main".into(), cx))
    }

    /// A window showing the graph `dev` on a server, with no saved tabs.
    fn window_with_graph(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Workspace>,
        Entity<GraphSession>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            studio_settings::keep_changes_in_memory(cx);
        });
        let session = idle_session("http://127.0.0.1:8787", "dev", cx);
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.start_with_no_saved_tabs();
            workspace.set_session(session.clone(), window, cx);
        });
        cx.run_until_parked();
        (workspace, session, cx)
    }

    fn open(
        workspace: &Entity<Workspace>,
        key: &str,
        thing: Thing,
        view: ViewKind,
        cx: &mut VisualTestContext,
    ) -> Entity<Shown> {
        let title = format!("Ada Lovelace, the row's own words ({key})");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace
                .open_item_with(key.to_owned(), false, window, cx, |_, cx| Shown {
                    thing,
                    view,
                    title,
                    at_commit: None,
                    dirty: false,
                    focus_handle: cx.focus_handle(),
                })
                .expect("opened")
        })
    }

    fn snapshot(cx: &mut VisualTestContext) -> WorkspaceSnapshot {
        cx.update(|_, cx| SnapshotRevision::global(cx).update(cx, |this, cx| this.snapshot(cx)))
    }

    fn revision(cx: &mut VisualTestContext) -> u64 {
        cx.run_until_parked();
        cx.update(|_, cx| SnapshotRevision::global(cx).read(cx).revision())
    }

    fn save_view(graph: &str, view: SavedView, cx: &mut VisualTestContext) {
        let graph = graph.to_owned();
        cx.update(|_, cx| studio_settings::update(cx, |settings| settings.save_view(&graph, view)));
    }

    /// The shown graph's CLI target is named while its graph list entry came from the operator
    /// file and the file still has that target there, with the graph's name: what an agent passes
    /// `omnigraph <command> --target <target> --graph <graph>`. An entry added by its address names none,
    /// and says so (`"cli": null`). It follows the file: a target that goes is no longer named.
    #[gpui::test]
    fn the_shown_graph_names_its_cli_target_when_the_operator_file_gave_it(
        cx: &mut TestAppContext,
    ) {
        use graph_store::graph_list::{Address, Entry, GraphList, Origin};
        use graph_store::operator_file::OperatorFile;

        // Absolute on every platform: the file is read relative to its folder.
        let file = std::env::temp_dir()
            .join("omnigraph-home")
            .join("config.yaml");
        let text = "version: 1\ntargets:\n  local-dev:\n    kind: server\n    endpoint: \
                    http://127.0.0.1:8787/\n    auth: {provider: anonymous}\n";
        let address = Address::server("http://127.0.0.1:8787", "dev").unwrap();
        let registry = |origin: Origin, cx: &mut TestAppContext| {
            let mut list = GraphList::new();
            list.add(Entry::new(address.clone(), origin));
            let operator = OperatorFile::parse(file.clone(), text);
            cx.update(|cx| {
                graph_store::ConnectionRegistry::init_with_for_tests(
                    http_client::FakeHttpClient::with_404_response(),
                    std::sync::Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                    list,
                    operator,
                    cx,
                )
            })
        };
        let from_file = Origin::Config {
            key: "local-dev".into(),
            file: file.clone(),
        };
        let registry = registry(from_file, cx);
        let (_, _, cx) = window_with_graph(cx);
        let window = snapshot(cx).windows.remove(0);
        assert_eq!(
            window.cli,
            Some(CliTarget {
                target: "local-dev".into(),
                graph: "dev".into(),
            })
        );
        let before = revision(cx);
        registry.update(cx, |registry, cx| {
            registry.set_operator_for_tests(
                OperatorFile::parse(file.clone(), &text.replace("local-dev:", "elsewhere:")),
                cx,
            )
        });
        assert!(
            revision(cx) > before,
            "the file's change is a change of the snapshot"
        );
        assert_eq!(snapshot(cx).windows[0].cli, None, "the target is gone");
    }

    /// A graph added by its address (here the server Studio was started with) has no CLI target,
    /// and the snapshot says so rather than leaving it out.
    #[gpui::test]
    fn a_graph_added_by_its_address_names_no_cli_target(cx: &mut TestAppContext) {
        use graph_store::graph_list::{Address, Entry, GraphList, Origin};

        let mut list = GraphList::new();
        list.add(Entry::new(
            Address::server("http://127.0.0.1:8787", "dev").unwrap(),
            Origin::Manual,
        ));
        cx.update(|cx| {
            graph_store::ConnectionRegistry::init_with_for_tests(
                http_client::FakeHttpClient::with_404_response(),
                std::sync::Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                list,
                graph_store::operator_file::OperatorFile::default(),
                cx,
            )
        });
        let (_, _, cx) = window_with_graph(cx);
        let snapshot = snapshot(cx);
        assert_eq!(snapshot.windows[0].cli, None);
        let json = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(json["windows"][0]["cli"], serde_json::Value::Null);
        assert!(
            json["windows"][0].as_object().unwrap().contains_key("cli"),
            "it says there is none"
        );
    }

    /// Finding 3 of the agents' stress test (2026-12-17): the shown graph's schema is named by
    /// its identifiers, each type with its key and its properties' names and types as the
    /// schema states them, each edge type with its ends; never a row or a count. Until Studio
    /// has read it, the snapshot says so, and its arrival, or a change of it, raises the
    /// revision.
    #[gpui::test]
    fn the_shown_graphs_schema_is_named_by_its_identifiers(cx: &mut TestAppContext) {
        const SCHEMA: &str = "node Person {\n  slug: String @key\n  name: String\n  \
                              born: Date?\n  tags: [String]?\n  level: enum(junior, senior)\n}\n\
                              node Company {\n  slug: String @key\n  founded: I32?\n}\n\
                              edge WorksAt: Person -> Company {\n  since: Date?\n}\n";
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            studio_settings::keep_changes_in_memory(cx);
        });
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        cx.run_until_parked();
        // Made with nothing run since, so its schema is still being read.
        let (session, served) = graph_store::test_server::followed_session(
            SCHEMA,
            |_| serde_json::json!([{"slug": "ada", "name": "Ada Lovelace"}]),
            cx,
        );
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.start_with_no_saved_tabs();
            workspace.set_session(session.clone(), window, cx);
        });
        let loading = snapshot(cx);
        assert_eq!(loading.windows[0].schema, Some(SchemaSnapshot::Loading));
        assert_eq!(
            serde_json::to_value(&loading).unwrap()["windows"][0]["schema"],
            serde_json::json!({"state": "loading"}),
            "said, not left out"
        );
        let before = loading.revision;

        cx.run_until_parked();
        let loaded = snapshot(cx);
        assert!(loaded.revision > before, "its arrival is a change");
        let json = serde_json::to_value(&loaded).unwrap();
        assert_eq!(
            json["windows"][0]["schema"],
            serde_json::json!({
                "state": "loaded",
                "nodes": [
                    {"type": "Company", "key": "slug", "properties": [
                        {"name": "slug", "type": "String"},
                        {"name": "founded", "type": "I32?"},
                    ]},
                    {"type": "Person", "key": "slug", "properties": [
                        {"name": "slug", "type": "String"},
                        {"name": "name", "type": "String"},
                        {"name": "born", "type": "Date?"},
                        {"name": "tags", "type": "[String]?"},
                        {"name": "level", "type": "enum(junior, senior)"},
                    ]},
                ],
                "edges": [
                    {"type": "WorksAt", "from": "Person", "to": "Company", "properties": [
                        {"name": "since", "type": "Date?"},
                    ]},
                ],
            })
        );
        let text = json.to_string();
        assert!(!text.contains("Ada"), "no row: {text}");

        let before = loaded.revision;
        served.lock().unwrap().schema = format!("{SCHEMA}node Topic {{\n  slug: String @key\n}}\n");
        session.update(cx, |session, cx| session.reload_schema(cx));
        cx.run_until_parked();
        let changed = snapshot(cx);
        assert!(changed.revision > before, "a change of it is a change");
        let Some(SchemaSnapshot::Loaded { nodes, .. }) = &changed.windows[0].schema else {
            panic!("{:?}", changed.windows[0].schema);
        };
        assert!(nodes.iter().any(|node| node.name == "Topic"), "{nodes:?}");
    }

    /// The snapshot names the window's graph and branch, its panes and tabs by what they show
    /// and how, with a link that opens each again, and the graph's saved views; never a tab's
    /// title or a view's filter values, which hold the graph's data.
    #[gpui::test]
    fn the_snapshot_names_what_is_shown_and_holds_no_values(cx: &mut TestAppContext) {
        let (workspace, session, cx) = window_with_graph(cx);
        let graph = cx.update(|_, cx| session.read(cx).overrides_key());
        let node = Thing::Node {
            type_name: "Person".into(),
            id: "p1".into(),
        };
        let page = open(&workspace, "page", node.clone(), ViewKind::Page, cx);
        let held = open(
            &workspace,
            "table",
            Thing::Type("Person".into()),
            ViewKind::Table,
            cx,
        );
        held.update(cx, |held, _| held.at_commit = Some("c42".into()));
        page.update(cx, |page, _| page.dirty = true);
        save_view(
            &graph,
            SavedView {
                name: "No owner".into(),
                type_name: "Project".into(),
                filters: vec![SavedFilter {
                    property: "owner".into(),
                    op: "eq".into(),
                    value: "Acme Holdings".into(),
                }],
                ..SavedView::default()
            },
            cx,
        );

        let snapshot = snapshot(cx);
        assert_eq!(snapshot.windows.len(), 1);
        let window = &snapshot.windows[0];
        assert!(window.id.starts_with("window:"));
        assert_eq!(window.graph.as_deref(), Some(graph.as_str()));
        assert_eq!(window.branch.as_deref(), Some("main"));
        assert!(window.behind.is_empty());
        assert_eq!(window.panes.len(), 1);
        let pane = &window.panes[0];
        assert_eq!(pane.active, Some(1), "the table opened last is in front");
        let [page_tab, table_tab] = &pane.tabs[..] else {
            panic!("two tabs: {:?}", pane.tabs);
        };
        assert_eq!(page_tab.id, format!("tab:{}", page.entity_id().as_u64()));
        assert_eq!(page_tab.thing, Some(node));
        assert_eq!(page_tab.view, Some(ViewKind::Page));
        assert!(page_tab.unsaved);
        let link = page_tab.link.as_deref().unwrap();
        assert!(link.starts_with("omnigraph-studio://node?"), "{link}");
        assert!(
            link.contains("id=p1") && link.contains("branch=main"),
            "{link}"
        );
        assert_eq!(table_tab.at_commit.as_deref(), Some("c42"));
        assert!(!table_tab.unsaved);
        let views = &snapshot.views[&graph];
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].name, "No owner");
        assert_eq!(views[0].type_name.as_deref(), Some("Project"));
        assert!(!views[0].id.is_empty());
        assert!(!snapshot.truncated);

        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(!json.contains("Ada Lovelace"), "no tab title: {json}");
        assert!(!json.contains("Acme"), "no filter value: {json}");
        assert!(!json.contains("truncated"), "said only when true");
        let value = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(
            value["windows"][0]["panes"][0]["tabs"][0]["thing"],
            serde_json::json!({"node": {"type": "Person", "id": "p1"}})
        );
        assert_eq!(value["windows"][0]["panes"][0]["tabs"][1]["view"], "table");
    }

    /// The revision rises by one on each change to what the snapshot describes, once the
    /// app's effects flush, and says so in an event; a change that leaves it the same does not.
    #[gpui::test]
    fn the_revision_rises_on_every_change_to_what_is_described(cx: &mut TestAppContext) {
        let (workspace, session, cx) = window_with_graph(cx);
        let graph = cx.update(|_, cx| session.read(cx).overrides_key());
        let said: Rc<RefCell<Vec<u64>>> = Rc::default();
        let _listening = cx.update(|_, cx| {
            let said = said.clone();
            let revisions = SnapshotRevision::global(cx);
            cx.subscribe(&revisions, move |_, event: &RevisionChanged, _| {
                said.borrow_mut().push(event.revision)
            })
        });
        let mut last = revision(cx);
        fn rises(last: &mut u64, what: &str, cx: &mut VisualTestContext) {
            let now = revision(cx);
            assert_eq!(now, *last + 1, "{what} raises the revision by one");
            *last = now;
        }

        let first = open(
            &workspace,
            "first",
            Thing::Type("Person".into()),
            ViewKind::Table,
            cx,
        );
        rises(&mut last, "a tab opened", cx);
        open(
            &workspace,
            "second",
            Thing::Type("Team".into()),
            ViewKind::Cards,
            cx,
        );
        rises(&mut last, "another tab opened", cx);

        workspace.update(cx, |_, cx| cx.notify());
        assert_eq!(revision(cx), last, "a redraw that changes nothing");

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.activate_item(0, window, cx)
        });
        rises(&mut last, "another tab in front", cx);

        first.update(cx, |first, cx| {
            first.dirty = true;
            cx.emit(ItemEvent::UpdateTab);
        });
        rises(&mut last, "work left unsaved in a tab", cx);

        session.update(cx, |session, cx| session.set_branch("dev".into(), cx));
        rises(&mut last, "the graph on another branch", cx);

        save_view(
            &graph,
            SavedView {
                name: "Founders".into(),
                type_name: "Person".into(),
                ..SavedView::default()
            },
            cx,
        );
        rises(&mut last, "a view saved", cx);

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.close_item(1, window, cx)
        });
        rises(&mut last, "a tab closed", cx);

        // GPUI opens a window on a later turn (spec 001, Upgrade drills).
        let opening = cx.update(|_, cx| {
            cx.open_window(Default::default(), |window, cx| {
                cx.new(|cx| Workspace::new(window, cx))
            })
        });
        cx.run_until_parked();
        let other = gpui::block_on(opening).unwrap();
        rises(&mut last, "a window opened", cx);
        other
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        rises(&mut last, "another window in front", cx);
        other
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        rises(&mut last, "a window closed", cx);

        let said = said.borrow().clone();
        assert_eq!(said.last(), Some(&last), "each rise is said");
        assert!(said.windows(2).all(|pair| pair[1] == pair[0] + 1));
    }

    fn window(n: u64, focused: bool, tabs: usize) -> WindowSnapshot {
        let tab = |t: usize| TabSnapshot {
            id: format!("tab:{n}{t}"),
            thing: Some(Thing::Type("Person".into())),
            view: Some(ViewKind::Table),
            link: Some(format!("omnigraph-studio://type?{}", "x".repeat(600))),
            at_commit: None,
            unsaved: false,
        };
        WindowSnapshot {
            id: format!("window:{n}"),
            focused,
            graph: Some("server:http://127.0.0.1:8787/dev".into()),
            branch: Some("main".into()),
            cli: None,
            schema: None,
            behind: Vec::new(),
            active_pane: 0,
            panes: vec![PaneSnapshot {
                active: Some(0),
                tabs: (0..tabs).map(tab).collect(),
            }],
        }
    }

    /// At most 64 windows, the focused one among them, and at most 256 KiB: saved views go
    /// first, then tabs from the end, and the snapshot says it left something out.
    #[test]
    fn the_snapshot_keeps_within_its_caps() {
        let mut windows: Vec<_> = (0..70).map(|n| window(n, n == 69, 10)).collect();
        windows[0].panes[0].tabs.truncate(1);
        let views = (0..50)
            .map(|n| {
                let view = ViewSnapshot {
                    id: format!("v{n}"),
                    name: "y".repeat(100),
                    type_name: Some("Person".into()),
                    query: None,
                    shape: ViewShape::Table,
                };
                (format!("graph{n}"), vec![view])
            })
            .collect();
        let mut snapshot = WorkspaceSnapshot {
            revision: 7,
            windows,
            views,
            truncated: false,
        };
        within_caps(&mut snapshot);
        assert_eq!(snapshot.windows.len(), MAX_WINDOWS);
        assert!(snapshot.windows.iter().any(|window| window.focused));
        assert!(snapshot.truncated);
        assert!(snapshot.views.is_empty(), "views go before tabs");
        let json = serde_json::to_vec(&snapshot).unwrap();
        assert!(json.len() <= MAX_BYTES, "{} bytes", json.len());
        assert!(
            json.len() > MAX_BYTES - 1024,
            "no more is left out than needed"
        );
        assert_eq!(
            snapshot.windows[0].panes[0].tabs.len(),
            1,
            "the first tabs stay"
        );

        let mut small = WorkspaceSnapshot {
            windows: vec![window(1, true, 3)],
            ..WorkspaceSnapshot::default()
        };
        let before = small.clone();
        within_caps(&mut small);
        assert_eq!(small, before, "nothing left out under the caps");
    }

    /// One window of the snapshot is that window as `view --window` describes it, with the saved
    /// views of the graphs it has open and no others, within the bytes asked for.
    #[test]
    fn one_window_is_that_window_and_its_graphs_views() {
        let view = |n: usize| ViewSnapshot {
            id: format!("v{n}"),
            name: format!("View {n}"),
            type_name: Some("Person".into()),
            query: None,
            shape: ViewShape::Table,
        };
        let mut first = window(1, true, 2);
        first.behind = vec![GraphSnapshot {
            graph: "server:http://127.0.0.1:8787/notes".into(),
            branch: "main".into(),
        }];
        let snapshot = WorkspaceSnapshot {
            revision: 41,
            windows: vec![first.clone(), window(2, false, 1)],
            views: BTreeMap::from([
                ("server:http://127.0.0.1:8787/dev".to_owned(), vec![view(1)]),
                (
                    "server:http://127.0.0.1:8787/notes".to_owned(),
                    vec![view(2)],
                ),
                (
                    "server:http://127.0.0.1:8787/other".to_owned(),
                    vec![view(3)],
                ),
            ]),
            truncated: false,
        };
        let one = snapshot.of_window("window:1", MAX_BYTES).unwrap();
        assert_eq!(one.revision, 41);
        assert_eq!(one.windows, vec![first]);
        assert_eq!(
            one.views.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "server:http://127.0.0.1:8787/dev",
                "server:http://127.0.0.1:8787/notes"
            ],
            "only the graphs it has open"
        );
        assert!(!one.truncated);
        assert_eq!(snapshot.of_window("window:9", MAX_BYTES), None);

        let small = snapshot.of_window("window:1", 1024).unwrap();
        assert!(serde_json::to_vec(&small).unwrap().len() <= 1024);
        assert!(small.truncated, "it says it left something out");
    }
}
