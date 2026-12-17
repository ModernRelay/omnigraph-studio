//! The workspace snapshot (spec 055): what an agent outside Studio reads of its windows. Each
//! window's graph and branch, the other graphs it has open, its panes and their tabs, and every
//! graph's saved views, by identifiers only: a tab is its thing, its view, its link and the
//! commit it holds, never its title, rows or text, which can hold the graph's values. An agent
//! reads those with the `omnigraph` CLI, under the server's policy. The shown graph's schema is
//! described by its identifiers too (type, property and edge names, and each property's type),
//! so an agent with no CLI target for the graph still names what the graph holds.
//!
//! What is described is bounded only as it is written ([`WorkspaceSnapshot::within`]): past the
//! bound, the longest lists give way, by where they are ([`GIVE_WAY`]), never a window or a tab
//! before every other list is cut, and `left_out` says what went and from where.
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
/// The most bytes a snapshot takes as JSON, as `view` writes it ([`WorkspaceSnapshot::within`]).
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
    /// The windows a description of one window leaves out ([`WorkspaceSnapshot::of_window`]),
    /// by their identifiers only: so its reader knows the other graphs open, and the window to
    /// pass `--window` for one. Empty, and not written, where every window is described.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<OtherWindow>,
    /// What was left out to keep within the bounds: windows past [`MAX_WINDOWS`] here, and the
    /// rest of each list cut as it is written within its bytes ([`WorkspaceSnapshot::within`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<LeftOut>,
}

/// A list cut short: where it is, as a JSON Pointer into what was written (`/windows/0/schema/nodes`),
/// and how many of its items, from its end, were left out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LeftOut {
    pub path: String,
    pub count: usize,
}

/// Another window, beside the one described: its id, its graph and branch.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OtherWindow {
    pub id: String,
    pub focused: bool,
    pub graph: Option<String>,
    pub branch: Option<String>,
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

/// Studio's windows and saved views as they are now, within [`MAX_WINDOWS`], with revision 0.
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
        ..WorkspaceSnapshot::default()
    };
    within_caps(&mut snapshot);
    snapshot
}

/// Keeps the snapshot within [`MAX_WINDOWS`], and says how many it left out.
fn within_caps(snapshot: &mut WorkspaceSnapshot) {
    let windows = &mut snapshot.windows;
    if windows.len() > MAX_WINDOWS {
        // The focused window stays, with the first ones opened.
        let focused = windows.iter().position(|window| window.focused);
        if let Some(at) = focused.filter(|at| *at >= MAX_WINDOWS) {
            windows.swap(at, MAX_WINDOWS - 1);
        }
        let count = windows.len() - MAX_WINDOWS;
        windows.truncate(MAX_WINDOWS);
        snapshot.left_out.push(LeftOut {
            path: "/windows".into(),
            count,
        });
    }
}

impl WorkspaceSnapshot {
    /// The window `id` of it, as `omnigraph-studio view --window` gives it: that window, with
    /// only the saved views of the graphs it has open (shown or behind), and the other windows
    /// by their ids, graphs and branches. Studio's agent panel tells its agent this, within its
    /// bytes, as what the person is looking at (spec 056). `None` when it describes no such
    /// window.
    pub fn of_window(&self, id: &str) -> Option<WorkspaceSnapshot> {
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
        let others = self
            .windows
            .iter()
            .filter(|other| other.id != id)
            .map(|other| OtherWindow {
                id: other.id.clone(),
                focused: other.focused,
                graph: other.graph.clone(),
                branch: other.branch.clone(),
            })
            .collect();
        // Windows past the cap are other windows here.
        let left_out = self
            .left_out
            .iter()
            .filter(|left_out| left_out.path == "/windows")
            .map(|left_out| LeftOut {
                path: "/others".into(),
                count: left_out.count,
            })
            .collect();
        Some(WorkspaceSnapshot {
            revision: self.revision,
            windows: vec![window],
            views,
            others,
            left_out,
        })
    }

    /// The snapshot as JSON within `max_bytes`, and what was left out to fit. Lists give way in
    /// [`GIVE_WAY`]'s order: in each step, every list it names is cut to the most items that
    /// fit, the same for all, so the longest lists go first and a short one only when every
    /// list is as short; each keeps its head. A window, a pane, the window's identity, graph,
    /// branch and `cli` are never left out, and tabs only when nothing else is left to cut.
    /// `left_out` in the JSON says what went, by where it was.
    pub fn within(&self, max_bytes: usize) -> Within {
        within(
            serde_json::to_value(self).unwrap_or_default(),
            self.left_out.clone(),
            max_bytes,
        )
    }
}

/// `json`, a snapshot written, within `max_bytes` ([`WorkspaceSnapshot::within`]): it reads the
/// JSON, not the snapshot's fields, so a list any part of the snapshot comes to hold gives way
/// with no code of its own.
fn within(mut json: serde_json::Value, mut left_out: Vec<LeftOut>, max_bytes: usize) -> Within {
    for step in &GIVE_WAY {
        if written(&mut json, &left_out) <= max_bytes {
            break;
        }
        let lists = lists_in(&json, step);
        let Some(longest) = lists.iter().map(|(_, len)| *len).max() else {
            continue;
        };
        let fits = |cap: usize| {
            let mut json = json.clone();
            let mut left_out = left_out.clone();
            left_out.extend(cut(&mut json, &lists, cap));
            written(&mut json, &left_out) <= max_bytes
        };
        // The most items each list keeps: none when even that does not fit, else the
        // highest that fits, by halves (`longest` itself did not).
        let cap = if fits(0) {
            let (mut fit, mut over) = (0, longest);
            while over - fit > 1 {
                let mid = fit + (over - fit) / 2;
                if fits(mid) { fit = mid } else { over = mid }
            }
            fit
        } else {
            0
        };
        left_out.extend(cut(&mut json, &lists, cap));
    }
    set_left_out(&mut json, &left_out);
    Within { json, left_out }
}

/// A snapshot as written within its bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct Within {
    /// The JSON, `left_out` in it.
    pub json: serde_json::Value,
    pub left_out: Vec<LeftOut>,
}

/// Where a list is, by its JSON Pointer's steps: `*` is any one step.
type Place = &'static [&'static str];

/// Which lists give way when a snapshot passes its bound, in order: each step's lists are cut
/// before the next step's are touched ([`WorkspaceSnapshot::within`]).
///
/// Saved views first: they describe graphs, not what a window shows, and `view` lists them.
/// Then every list in the windows, whatever it holds (the schema's types and properties, the
/// graphs behind, and any list a tab's description holds), the longest first: no list is worth
/// more than another before it is read, and a list of a thousand is the one in the way. Then the
/// other windows: a few short lines that tell the reader which graphs are open elsewhere (stress
/// test of 2026-12-17, finding 22), worth more than the last items of a long list. Tabs last,
/// and only when the windows' identities and tabs alone pass the bound.
const GIVE_WAY: [GivesWay; 4] = [
    GivesWay::At(&[&["views", "*"]]),
    GivesWay::Rest,
    GivesWay::At(&[&["others"]]),
    GivesWay::At(&[TABS]),
];

/// The lists of one step of [`GIVE_WAY`].
enum GivesWay {
    At(&'static [Place]),
    /// Every list no other step names, but the ones [`KEPT`].
    Rest,
}

const TABS: Place = &["windows", "*", "panes", "*", "tabs"];

/// The lists never cut: the windows (bounded by [`MAX_WINDOWS`]), their panes, and what was
/// left out.
const KEPT: [Place; 3] = [&["windows"], &["windows", "*", "panes"], &["left_out"]];

/// What a list left out is called, in words, where its own name does not say it.
const WORDS: [(Place, &str); 5] = [
    (&["views", "*"], "saved views"),
    (&["others"], "other windows"),
    (&["windows"], "windows"),
    (&["windows", "*", "schema", "nodes"], "node types"),
    (&["windows", "*", "schema", "edges"], "edge types"),
];

impl LeftOut {
    /// What the list is, in words: "saved views", "node types", or its own name ("relationships").
    pub fn words(&self) -> String {
        let steps = steps(&self.path);
        if let Some((_, words)) = WORDS.iter().find(|(place, _)| matches(place, &steps)) {
            return (*words).to_owned();
        }
        steps
            .iter()
            .rev()
            .find(|step| step.parse::<usize>().is_err())
            .map_or_else(|| "items".to_owned(), |step| step.replace('_', " "))
    }
}

/// A JSON Pointer's steps, unescaped.
fn steps(pointer: &str) -> Vec<String> {
    pointer
        .split('/')
        .skip(1)
        .map(|step| step.replace("~1", "/").replace("~0", "~"))
        .collect()
}

/// A JSON Pointer's step, escaped.
fn escaped(step: &str) -> String {
    step.replace('~', "~0").replace('/', "~1")
}

fn matches(place: Place, steps: &[String]) -> bool {
    place.len() == steps.len()
        && place
            .iter()
            .zip(steps)
            .all(|(place, step)| *place == "*" || place == step)
}

/// The lists of `step` in `json`, outermost first, by pointer, each with its length.
fn lists_in(json: &serde_json::Value, step: &GivesWay) -> Vec<(String, usize)> {
    struct Walk<'a> {
        step: &'a GivesWay,
        pointer: String,
        steps: Vec<String>,
        found: Vec<(String, usize)>,
    }
    impl Walk<'_> {
        fn value(&mut self, value: &serde_json::Value) {
            match value {
                serde_json::Value::Array(items) => {
                    if !items.is_empty() && self.cuts_here() {
                        self.found.push((self.pointer.clone(), items.len()));
                    }
                    for (at, item) in items.iter().enumerate() {
                        self.child(at.to_string(), item);
                    }
                }
                serde_json::Value::Object(fields) => {
                    for (key, item) in fields {
                        self.child(key.clone(), item);
                    }
                }
                _ => {}
            }
        }

        fn child(&mut self, key: String, value: &serde_json::Value) {
            let at = self.pointer.len();
            self.pointer.push('/');
            self.pointer.push_str(&escaped(&key));
            self.steps.push(key);
            self.value(value);
            self.steps.pop();
            self.pointer.truncate(at);
        }

        /// Whether the list here is one of the step's.
        fn cuts_here(&self) -> bool {
            let named = |places: &[Place]| places.iter().any(|place| matches(place, &self.steps));
            if KEPT.iter().any(|place| matches(place, &self.steps)) {
                return false;
            }
            match self.step {
                GivesWay::At(places) => named(places),
                GivesWay::Rest => GIVE_WAY.iter().all(|other| match other {
                    GivesWay::At(places) => !named(places),
                    GivesWay::Rest => true,
                }),
            }
        }
    }
    let mut walk = Walk {
        step,
        pointer: String::new(),
        steps: Vec::new(),
        found: Vec::new(),
    };
    walk.value(json);
    walk.found
}

/// Cuts each of `lists` in `json` to its first `cap` items, outermost first, and says what each
/// left out; a list inside an item already left out is gone with it.
fn cut(json: &mut serde_json::Value, lists: &[(String, usize)], cap: usize) -> Vec<LeftOut> {
    let mut left_out = Vec::new();
    for (pointer, _) in lists {
        if let Some(serde_json::Value::Array(items)) = json.pointer_mut(pointer)
            && items.len() > cap
        {
            left_out.push(LeftOut {
                path: pointer.clone(),
                count: items.len() - cap,
            });
            items.truncate(cap);
        }
    }
    left_out
}

fn set_left_out(json: &mut serde_json::Value, left_out: &[LeftOut]) {
    if let serde_json::Value::Object(fields) = json {
        if left_out.is_empty() {
            fields.remove("left_out");
        } else {
            fields.insert(
                "left_out".into(),
                serde_json::to_value(left_out).unwrap_or_default(),
            );
        }
    }
}

/// How many bytes `json` takes written, with `left_out` set in it.
fn written(json: &mut serde_json::Value, left_out: &[LeftOut]) -> usize {
    set_left_out(json, left_out);
    serde_json::to_vec(json).map_or(0, |json| json.len())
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
        assert!(snapshot.left_out.is_empty());

        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(!json.contains("Ada Lovelace"), "no tab title: {json}");
        assert!(!json.contains("Acme"), "no filter value: {json}");
        assert!(!json.contains("left_out"), "said only when so");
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

    /// A schema of `types` node types, each with `properties` properties, and one edge type.
    fn schema(types: usize, properties: usize) -> SchemaSnapshot {
        let property = |p: usize| PropertySnapshot {
            name: format!("property_{p}"),
            type_name: "String?".into(),
        };
        SchemaSnapshot::Loaded {
            nodes: (0..types)
                .map(|t| TypeSnapshot {
                    name: format!("Type{t}"),
                    key: Some("property_0".into()),
                    properties: (0..properties).map(property).collect(),
                })
                .collect(),
            edges: vec![EdgeSnapshot {
                name: "Knows".into(),
                from: "Type0".into(),
                to: "Type1".into(),
                properties: Vec::new(),
            }],
        }
    }

    fn written_bytes(within: &Within) -> usize {
        serde_json::to_vec(&within.json).unwrap().len()
    }

    /// `view`'s bound: at most 64 windows, the focused one among them, said in `left_out`; at
    /// most 256 KiB, saved views first, then the windows' longest lists, here their schemas;
    /// every tab stays, and no more is left out than needed.
    #[test]
    fn the_snapshot_keeps_within_its_caps() {
        let mut windows: Vec<_> = (0..70)
            .map(|n| WindowSnapshot {
                schema: Some(schema(40, 12)),
                ..window(n, n == 69, 3)
            })
            .collect();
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
            ..WorkspaceSnapshot::default()
        };
        within_caps(&mut snapshot);
        assert_eq!(snapshot.windows.len(), MAX_WINDOWS);
        assert!(snapshot.windows.iter().any(|window| window.focused));
        assert_eq!(
            snapshot.left_out,
            [LeftOut {
                path: "/windows".into(),
                count: 6
            }]
        );
        let within = snapshot.within(MAX_BYTES);
        let json = &within.json;
        assert!(
            written_bytes(&within) <= MAX_BYTES,
            "{}",
            written_bytes(&within)
        );
        assert!(
            written_bytes(&within) > MAX_BYTES - 16 * 1024,
            "no more is left out than needed: {}",
            written_bytes(&within)
        );
        let windows = json["windows"].as_array().unwrap();
        assert_eq!(windows.len(), MAX_WINDOWS);
        assert_eq!(windows[0]["panes"][0]["tabs"].as_array().unwrap().len(), 1);
        for window in &windows[1..] {
            assert_eq!(
                window["panes"][0]["tabs"].as_array().unwrap().len(),
                3,
                "every tab stays"
            );
            assert_eq!(window["branch"], "main");
        }
        assert!(
            json["views"]
                .as_object()
                .unwrap()
                .values()
                .all(|views| views.as_array().unwrap().is_empty()),
            "saved views go first"
        );
        assert!(
            within
                .left_out
                .iter()
                .any(|left_out| left_out.path == "/views/graph7" && left_out.count == 1)
        );
        assert!(
            within
                .left_out
                .iter()
                .any(|left_out| left_out.path.ends_with("/schema/nodes/0/properties")),
            "the schemas' longest lists: {:?}",
            within.left_out
        );
        assert_eq!(json["left_out"][0]["path"], "/windows");
        assert_eq!(json["left_out"][0]["count"], 6);

        let small = WorkspaceSnapshot {
            windows: vec![window(1, true, 3)],
            ..WorkspaceSnapshot::default()
        };
        let within = small.within(MAX_BYTES);
        assert_eq!(within.json, serde_json::to_value(&small).unwrap());
        assert!(
            within.left_out.is_empty(),
            "nothing left out under the caps"
        );
        assert!(within.json.get("left_out").is_none(), "said only when so");
    }

    /// Finding 13 of the agents' stress test (2026-12-17): a window whose description passes its
    /// bound keeps every tab, its graph, branch and `cli`; a long list inside a tab gives way,
    /// any list, by where it is and not by its name (`shows` is what a later change adds to a
    /// tab), its head kept and what went said by its path and count; a short list in the same
    /// window, here a type's properties, stays whole.
    #[test]
    fn a_long_list_in_a_tab_gives_way_and_no_tab_does() {
        let mut one = window(1, true, 3);
        one.cli = Some(CliTarget {
            target: "dense".into(),
            graph: "dense".into(),
        });
        one.schema = Some(schema(5, 6));
        let mut json = serde_json::to_value(WorkspaceSnapshot {
            windows: vec![one],
            ..WorkspaceSnapshot::default()
        })
        .unwrap();
        let relationships: Vec<_> = (0..1208)
            .map(|n| serde_json::json!({"edge": "Mentions", "from": format!("topic-{n:05}"), "to": format!("artifact-{n:05}")}))
            .collect();
        let expanded: Vec<_> = (0..89)
            .map(|n| serde_json::json!({"type_name": "Topic", "id": format!("topic-{n:05}")}))
            .collect();
        json["windows"][0]["panes"][0]["tabs"][1]["shows"] = serde_json::json!({
            "canvas": {"root": {"type_name": "Topic", "id": "topic-01084"}, "expanded": expanded,
                       "relationships": relationships}
        });
        let max = 32 * 1024 - 512;
        let within = within(json, Vec::new(), max);
        let written = written_bytes(&within);
        assert!(written <= max, "{written}");
        assert!(
            written > max - 2048,
            "no more is left out than needed: {written}"
        );
        let window = &within.json["windows"][0];
        assert_eq!(window["panes"][0]["tabs"].as_array().unwrap().len(), 3);
        assert_eq!(window["panes"][0]["active"], 0);
        assert_eq!(window["graph"], "server:http://127.0.0.1:8787/dev");
        assert_eq!(window["branch"], "main");
        assert_eq!(window["cli"]["target"], "dense");
        let canvas = &window["panes"][0]["tabs"][1]["shows"]["canvas"];
        let kept = canvas["relationships"].as_array().unwrap();
        assert!(!kept.is_empty() && kept.len() < 1208, "{}", kept.len());
        assert_eq!(kept[0]["from"], "topic-00000", "its head stays");
        assert_eq!(canvas["root"]["id"], "topic-01084");
        let path = "/windows/0/panes/0/tabs/1/shows/canvas/relationships";
        let said = within
            .left_out
            .iter()
            .find(|left_out| left_out.path == path)
            .expect("said where");
        assert_eq!(said.count, 1208 - kept.len());
        assert_eq!(said.words(), "relationships");
        assert_eq!(
            within.json["left_out"],
            serde_json::to_value(&within.left_out).unwrap()
        );
        assert_eq!(
            window["schema"]["nodes"][4]["properties"]
                .as_array()
                .unwrap()
                .len(),
            6,
            "a short list stays whole"
        );
    }

    /// The saved views give way first; then the window's long lists (here its schema), while the
    /// other windows stay named (stress test of 2026-12-17, finding 22: they are a few short lines
    /// that say which graphs are open elsewhere); tabs, last, only when the window's tabs alone
    /// pass the bound, and still within it.
    #[test]
    fn the_window_s_long_lists_give_way_before_the_other_windows() {
        let mut first = window(1, true, 2);
        first.schema = Some(schema(20, 8));
        let snapshot = WorkspaceSnapshot {
            revision: 3,
            windows: (2..40)
                .map(|n| window(n, false, 1))
                .chain([first])
                .collect(),
            views: BTreeMap::from([(
                "server:http://127.0.0.1:8787/dev".to_owned(),
                (0..30)
                    .map(|n| ViewSnapshot {
                        id: format!("v{n}"),
                        name: "y".repeat(200),
                        type_name: Some("Person".into()),
                        query: None,
                        shape: ViewShape::Table,
                    })
                    .collect(),
            )]),
            ..WorkspaceSnapshot::default()
        };
        let one = snapshot.of_window("window:1").unwrap();
        assert_eq!(one.others.len(), 38);
        let whole = written_bytes(&one.within(usize::MAX));
        let window_alone = serde_json::to_vec(&WorkspaceSnapshot {
            windows: one.windows.clone(),
            ..WorkspaceSnapshot::default()
        })
        .unwrap()
        .len();
        let others = serde_json::to_vec(&one.others).unwrap().len();
        let bound = window_alone + others - 1000;
        let within = one.within(bound);
        assert!(whole > bound);
        assert!(written_bytes(&within) <= bound);
        assert_eq!(
            within.json["others"].as_array().map(Vec::len),
            Some(38),
            "every other window stays named"
        );
        assert_eq!(
            within.json["windows"][0]["panes"],
            serde_json::to_value(&one.windows[0].panes).unwrap(),
            "the window's tabs stay whole"
        );
        assert!(
            within
                .left_out
                .iter()
                .any(|left_out| left_out.path.starts_with("/views/")),
            "the saved views gave way: {:?}",
            within.left_out
        );
        assert!(
            within
                .left_out
                .iter()
                .any(|left_out| left_out.path.starts_with("/windows/0/schema/")),
            "then the window's long lists: {:?}",
            within.left_out
        );
        assert!(
            within
                .left_out
                .iter()
                .all(|left_out| left_out.path != "/others"),
            "{:?}",
            within.left_out
        );

        // Tabs alone past the bound: they give way last, and the bound holds.
        let crowded = WorkspaceSnapshot {
            windows: vec![window(1, true, 60)],
            ..WorkspaceSnapshot::default()
        };
        let within = crowded.within(8 * 1024);
        assert!(written_bytes(&within) <= 8 * 1024);
        assert_eq!(within.left_out[0].path, "/windows/0/panes/0/tabs");
        assert_eq!(within.left_out[0].words(), "tabs");
    }

    /// Finding 22 of the agents' stress test: one window of the snapshot is that window as
    /// `view --window` describes it, with the saved views of the graphs it has open and no
    /// others, and the other windows named by their ids, graphs and branches, never their tabs.
    #[test]
    fn one_window_is_that_window_its_graphs_views_and_the_others_named() {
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
        let mut second = window(2, false, 1);
        second.graph = Some("server:http://127.0.0.1:8787/topics".into());
        second.branch = Some("review".into());
        let snapshot = WorkspaceSnapshot {
            revision: 41,
            windows: vec![first.clone(), second],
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
            ..WorkspaceSnapshot::default()
        };
        let one = snapshot.of_window("window:1").unwrap();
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
        assert_eq!(
            serde_json::to_value(&one).unwrap()["others"],
            serde_json::json!([{
                "id": "window:2",
                "focused": false,
                "graph": "server:http://127.0.0.1:8787/topics",
                "branch": "review",
            }])
        );
        assert!(one.left_out.is_empty());
        assert_eq!(snapshot.of_window("window:9"), None);
        let whole = serde_json::to_value(&snapshot).unwrap();
        assert!(whole.get("others").is_none(), "every window is described");

        let small = one.within(1024);
        assert!(written_bytes(&small) <= 1024);
        assert!(!small.left_out.is_empty(), "it says it left something out");
    }
}
