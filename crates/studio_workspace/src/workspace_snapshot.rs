//! The workspace snapshot (spec 055): what an agent outside Studio reads of its windows. Each
//! window's graph and branch, the other graphs it has open, its panes and their tabs, and every
//! graph's saved views, by identifiers only: a tab is its thing, its view, its link and the
//! commit it holds, never its title, rows or text, which can hold the graph's values. An agent
//! reads those with the `omnigraph` CLI, under the server's policy. A tab also says what it
//! shows of its thing beyond its view ([`TabShows`]): a table's view, as a saved view is written,
//! and a canvas's walk, by node ids.
//!
//! [`SnapshotRevision`] holds the last snapshot and its revision, which rises by one on every
//! change to what the snapshot describes. It compares a new snapshot with the last after each
//! change to a window, a graph's session or the settings, once the app's effects have flushed,
//! and says so with [`RevisionChanged`]: a window, a graph's session, a tab or the settings. Nothing is described until something asks for it
//! ([`SnapshotRevision::global`]), so a Studio no agent reads pays nothing.

use std::collections::{BTreeMap, HashMap, HashSet};

use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EntityId, EventEmitter, Global,
    Subscription,
};
use serde::Serialize;
use studio_actions::views::{SavedView, ViewShape};
use studio_actions::{Link, NodeId, Thing, ViewKind};
use studio_settings::StudioSettings;

use crate::link::{Target, link_to};
use crate::{ItemHandle, Workspace, workspaces};

/// The most windows a snapshot describes; the focused one is always among them.
pub const MAX_WINDOWS: usize = 64;
/// The most bytes a snapshot takes as JSON. Past it, saved views and then tabs are left out
/// from the end, and `truncated` says so.
pub const MAX_BYTES: usize = 256 * 1024;

/// This Studio process, as an agent tells one Studio from the next: made once, the first time
/// it is asked for, from when that was and the process's id. The revision, window ids and tab ids
/// start again in a Studio that restarted, so they compare only under the same epoch.
pub fn epoch() -> &'static str {
    static EPOCH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    EPOCH.get_or_init(|| {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        epoch_of(since.as_millis(), std::process::id())
    })
}

/// The epoch of a process started at `millis` (since 1970) with the id `pid`.
fn epoch_of(millis: u128, pid: u32) -> String {
    format!("{millis:x}-{pid:x}")
}

/// What Studio's windows show, by identifiers only.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct WorkspaceSnapshot {
    /// Rises by one on every change to what the rest describes.
    pub revision: u64,
    /// This Studio process ([`epoch`]): another epoch is another Studio, whose revisions and ids
    /// start again.
    pub epoch: String,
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
    /// Whether Studio reaches the server of the graph the window shows; none in a window that
    /// shows no graph.
    pub server: Option<ServerSnapshot>,
    /// The other graphs open in the window, in the switcher's order.
    pub behind: Vec<GraphSnapshot>,
    /// The pane with the keyboard, by its place in `panes`.
    pub active_pane: usize,
    /// The shown graph's panes, top-left first.
    pub panes: Vec<PaneSnapshot>,
}

/// A graph open in a window behind the one it shows: its key and branch, and its panes and
/// tabs as the shown graph's are described, so its tabs can be named (`studio::CloseTab`) and the
/// graph shown again (`studio::ShowListedGraph` with its key). A graph reopened behind at a start
/// has no tabs until it is first shown, as its tabs are opened then.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GraphSnapshot {
    pub graph: String,
    pub branch: String,
    pub server: ServerSnapshot,
    /// The pane that had the keyboard when the graph was last shown, by its place in `panes`.
    pub active_pane: usize,
    pub panes: Vec<PaneSnapshot>,
}

/// Whether Studio reaches a graph's server, as the window's header dot says it: `ready`,
/// `connecting`, `unreachable` (with `why`, in Studio's words, never a request's address),
/// `unauthorized` (its credential refused or missing), `incompatible` or `contract_mismatch`
/// (this Studio and the server disagree), or `not_connected`. A graph whose server is not
/// `ready` cannot be read: what a call opens there says it could not read.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ServerSnapshot {
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

impl ServerSnapshot {
    pub fn of(state: &graph_store::ConnectionState) -> Self {
        use graph_store::ConnectionState as S;
        let (state, why) = match state {
            S::Ready => ("ready", None),
            S::Idle => ("not_connected", None),
            S::Connecting => ("connecting", None),
            S::Unreachable(why) => ("unreachable", Some(why.clone())),
            S::Unauthorized => ("unauthorized", None),
            S::Incompatible { .. } => ("incompatible", Some(state.label())),
            S::ContractMismatch { .. } => ("contract_mismatch", Some(state.label())),
        };
        Self { state, why }
    }

    /// Studio can read the graph's server.
    pub fn ready(&self) -> bool {
        self.state == "ready"
    }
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
    /// What the tab shows of its thing beyond its view; none for a tab with nothing more to
    /// describe.
    pub shows: Option<TabShows>,
}

/// What a tab shows of its thing beyond its view (spec 055), so an agent sees what its actions
/// changed: written as those actions take it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TabShows {
    /// A set of a type's rows (a table, cards): its state, the one source of the tab's identity,
    /// its link and this description (spec 055, Tab state).
    Set(SetShows),
    /// A canvas.
    Canvas(CanvasShows),
}

/// A tab of a type's rows as the snapshot describes it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SetShows {
    /// The view it shows now, saved or not, as `studio_graph::OpenView`, `ShowView` and
    /// `CreateView` take one: its type, filters, order, grouping, columns and shape, and the id
    /// of the saved view the tab is. Its filters hold the values the person or a program gave
    /// them, never rows read.
    pub view: SavedView,
    /// The rows it holds when they were listed by id (a pick of rows shown as cards), rather than
    /// selected by filters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ids: Option<Vec<String>>,
}

impl SetShows {
    /// What a view of `kind` opened from this set leaves out of it, by the names of its fields:
    /// cards show its rows and their order, a tree its rows ([`SavedView::in_shape`]), and a pick
    /// of rows listed by id has no table of its own, so the type's table leaves the pick out. A
    /// view of one node (a canvas, a page) is no view of the set, and leaves nothing out.
    pub fn left_out_as(&self, kind: ViewKind) -> Vec<&'static str> {
        let Some(shape) = ViewShape::of(kind).filter(|shape| *shape != ViewShape::Canvas) else {
            return Vec::new();
        };
        let mut left = self.view.left_out_in(&self.view.in_shape(shape));
        if self.ids.is_some() && shape == ViewShape::Table {
            left.push("ids");
        }
        left
    }
}

/// A canvas as the snapshot describes it: its walk by node ids, and its view.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CanvasShows {
    /// The node the walk starts from; none on a query result's canvas.
    pub root: Option<NodeId>,
    /// The nodes the walk opened, each once, ordered by type and id: their relationships show
    /// as pills.
    pub expanded: Vec<NodeId>,
    /// The relationships the walk opened, each once, ordered by node and relationship: their
    /// neighbours show.
    pub relationships: Vec<NodeRelationship>,
    /// Every open relationship whose neighbours are not all drawn, by the numbers its "+K more"
    /// shows: how many it has and how many are drawn, ordered by node and relationship. A
    /// relationship left out whole over the node cap is here too, with none drawn.
    pub limits: Vec<RelationshipLimit>,
    /// Nodes the walk reaches that the canvas leaves out over its node cap, as its banner says
    /// ("212 not shown (limit 2000)"); none when it draws the whole walk.
    pub capped: Option<NodeCap>,
    /// The node selected; none when nothing is, or a relationship is.
    pub selected: Option<NodeId>,
    /// The nodes marked together, ordered by type and id.
    pub marked: Vec<NodeId>,
    /// The nodes hidden from the canvas until Show hidden, ordered by type and id.
    pub hidden: Vec<NodeId>,
    /// The nodes kept where they were dragged or pinned, ordered by type and id.
    pub pinned: Vec<NodeId>,
    /// How many nodes are drawn.
    pub drawn: usize,
    /// The view fits the whole walk, and fits it again as it grows; false once it is moved or
    /// zoomed.
    pub fitted: bool,
    /// The point the view is centred on, in the canvas's own units, rounded.
    pub center: [i64; 2],
    /// The zoom the view is at, or gliding to: 1 draws chips at their own size.
    pub zoom: f32,
    /// What the canvas has yet to draw of what it was asked, which lands after a call's answer;
    /// none once it has drawn it all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<CanvasPending>,
}

/// The nodes a canvas leaves out over its node cap ([`CanvasShows::capped`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NodeCap {
    /// How many nodes are not shown.
    pub not_shown: usize,
    /// The most nodes the canvas draws (`canvas_max_nodes`).
    pub limit: usize,
}

/// What a canvas has yet to draw ([`CanvasShows::pending`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CanvasPending {
    /// Reads are out (the root, or the neighbours of relationships open): `drawn` grows, and the
    /// limits change, as they land.
    pub reading: bool,
    /// What the walk changed is still to be laid out, when the canvas is next drawn (a canvas
    /// behind another tab waits to be shown): `drawn`, the limits and the camera change then.
    pub laying_out: bool,
    /// An expansion's second level (`depth` 2): once these relationships' neighbours are read,
    /// each neighbour's relationships open in turn. Ordered by node and relationship.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub second_level: Vec<NodeRelationship>,
}

impl TabShows {
    /// The work the tab has yet to do of what it was asked, in words; none when it has done it
    /// all. A call's answer lists it as `pending` (spec 055).
    pub fn pending(&self) -> Option<String> {
        match self {
            TabShows::Set(_) => None,
            TabShows::Canvas(canvas) => {
                let pending = canvas.pending.as_ref()?;
                Some(match (pending.reading, pending.second_level.len()) {
                    (false, 0) => {
                        "the canvas lays out what changed when it is next drawn; `drawn` follows"
                            .to_owned()
                    }
                    (true, 0) => {
                        "the canvas is reading; it draws more as the reads land".to_owned()
                    }
                    (_, n) => format!(
                        "the canvas opens an expansion's second level from {n} relationship{} once their neighbours are read",
                        if n == 1 { "" } else { "s" }
                    ),
                })
            }
        }
    }
}

/// One node's relationship on a canvas ([`CanvasShows::relationships`]).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct NodeRelationship {
    pub node: NodeId,
    /// The relationship with its direction from the node: `out:WorksAt`.
    pub relationship: String,
}

/// One relationship on a canvas whose neighbours are not all drawn ([`CanvasShows::limits`]).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RelationshipLimit {
    pub node: NodeId,
    /// The relationship with its direction from the node: `out:WorksAt`.
    pub relationship: String,
    /// How many neighbours it has, as its pill counts them.
    pub count: u64,
    /// How many of them are drawn.
    pub drawn: u64,
    /// How many are not shown: its "+K more", or all of them when it is left out over the node
    /// cap.
    pub not_shown: u64,
}

impl CanvasShows {
    /// Puts `nodes` in the order the snapshot gives them, each once.
    pub fn ordered(mut nodes: Vec<NodeId>) -> Vec<NodeId> {
        nodes.sort_by(|a, b| (&a.type_name, &a.id).cmp(&(&b.type_name, &b.id)));
        nodes.dedup();
        nodes
    }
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
        Self {
            revision: 0,
            last: None,
            owed: false,
            watched: HashMap::new(),
            _subscriptions: vec![new_workspace, window_closed, settings],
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

    /// Watches every workspace, every open graph's session and every tab shown, and lets go of
    /// those gone: a tab describes what it shows ([`TabShows`]), which changes without its
    /// workspace's knowing (a canvas's walk, a table's filters).
    fn watch(&mut self, cx: &mut Context<Self>) {
        let mut seen = HashSet::new();
        for (workspace, _) in workspaces(cx) {
            let sessions: Vec<_> = workspace
                .read(cx)
                .open_graphs()
                .into_iter()
                .map(|(session, _)| session)
                .collect();
            let tabs: Vec<Box<dyn ItemHandle>> = workspace
                .read(cx)
                .all_items()
                .map(|item| item.boxed_clone())
                .collect();
            for tab in tabs {
                seen.insert(tab.item_id());
                self.watched.entry(tab.item_id()).or_insert_with(|| {
                    let this = cx.entity().downgrade();
                    let owe = Box::new(move |cx: &mut App| {
                        this.update(cx, |this, cx| this.owe(cx)).ok();
                    });
                    tab.observe(owe, cx)
                });
            }
            seen.insert(workspace.entity_id());
            self.watched
                .entry(workspace.entity_id())
                .or_insert_with(|| cx.observe(&workspace, |this, _, cx| this.owe(cx)));
            for session in sessions {
                seen.insert(session.entity_id());
                self.watched
                    .entry(session.entity_id())
                    .or_insert_with(|| cx.observe(&session, |this, _, cx| this.owe(cx)));
                // Its server: what the snapshot says of reaching it.
                let connection = session.read(cx).connection.clone();
                seen.insert(connection.entity_id());
                self.watched
                    .entry(connection.entity_id())
                    .or_insert_with(|| cx.observe(&connection, |this, _, cx| this.owe(cx)));
            }
        }
        self.watched.retain(|id, _| seen.contains(id));
    }
}

/// Studio's windows and saved views as they are now, within the caps, with revision 0 and this
/// process's [`epoch`].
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
                    name: view.name().to_owned(),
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
        epoch: epoch().to_owned(),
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
    within_bytes(snapshot);
}

/// Leaves saved views, then tabs, out from the end until the snapshot takes at most
/// [`MAX_BYTES`], counting its revision at its widest.
fn within_bytes(snapshot: &mut WorkspaceSnapshot) {
    let size = |snapshot: &WorkspaceSnapshot| {
        serde_json::to_vec(&WorkspaceSnapshot {
            revision: u64::MAX,
            truncated: true,
            ..snapshot.clone()
        })
        .map_or(0, |json| json.len())
    };
    let mut over = size(snapshot).saturating_sub(MAX_BYTES);
    while over > 0 {
        let left_out = left_out_last(snapshot);
        let Some(bytes) = left_out else { break };
        snapshot.truncated = true;
        over = over.saturating_sub(bytes);
        // What one element takes is its JSON and a comma, an estimate: a graph's last view takes
        // its key with it, and an emptied pane's `active` grows. Within one element of the cap
        // an exact count settles the rest, so no more is left out than needed.
        if over <= bytes {
            over = size(snapshot).saturating_sub(MAX_BYTES);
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
    // A window's graphs behind go before the graph it shows.
    for window in snapshot.windows.iter_mut().rev() {
        let behind = window
            .behind
            .iter_mut()
            .rev()
            .flat_map(|graph| graph.panes.iter_mut().rev());
        for pane in behind.chain(window.panes.iter_mut().rev()) {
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
            .map(|pane| describe_pane(pane, target.as_ref(), cx))
            .collect();
        WindowSnapshot {
            id: window_id(handle),
            focused,
            graph: shown.map(|session| session.overrides_key()),
            branch: shown.map(|session| session.branch.clone()),
            server: shown.map(|session| ServerSnapshot::of(&session.connection.read(cx).state)),
            behind: self
                .graph_order
                .iter()
                .filter_map(|id| {
                    self.parked
                        .iter()
                        .find(|parked| parked.session.entity_id() == *id)
                })
                .map(|parked| {
                    let session = parked.session.read(cx);
                    let target = Target {
                        address: session.address.clone(),
                        branch: Some(session.branch.clone()),
                    };
                    let order = parked.center.panes();
                    GraphSnapshot {
                        graph: session.overrides_key(),
                        branch: session.branch.clone(),
                        server: ServerSnapshot::of(&session.connection.read(cx).state),
                        active_pane: order
                            .iter()
                            .position(|id| *id == parked.active_pane)
                            .unwrap_or_default(),
                        panes: order
                            .iter()
                            .filter_map(|id| parked.panes.iter().find(|pane| pane.id == *id))
                            .map(|pane| describe_pane(pane, Some(&target), cx))
                            .collect(),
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

/// A pane as the snapshot describes it: its tabs, and the one in front.
fn describe_pane(
    pane: &crate::pane::Pane<Box<dyn ItemHandle>>,
    target: Option<&Target>,
    cx: &App,
) -> PaneSnapshot {
    PaneSnapshot {
        active: (!pane.items.is_empty()).then_some(pane.active),
        tabs: pane
            .items
            .iter()
            .map(|item| describe_tab(item.as_ref(), target, cx))
            .collect(),
    }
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
        shows: item.shows(cx),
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
        shows: Option<TabShows>,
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

        fn shows(&self, _: &App) -> Option<TabShows> {
            self.shows.clone()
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
                    shows: None,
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

    /// The snapshot names the Studio it describes by an epoch: the same for every snapshot of
    /// this process, and another for a process started at another time or with another id, under
    /// which the revision and the ids start again.
    #[gpui::test]
    fn the_snapshot_names_its_studio_by_an_epoch(cx: &mut TestAppContext) {
        let (workspace, _session, cx) = window_with_graph(cx);
        let first = snapshot(cx);
        assert_eq!(first.epoch, epoch());
        open(
            &workspace,
            "table",
            Thing::Type("Person".into()),
            ViewKind::Table,
            cx,
        );
        let second = snapshot(cx);
        assert!(second.revision > first.revision);
        assert_eq!(second.epoch, first.epoch, "one epoch for the process");
        let json = serde_json::to_value(&second).unwrap();
        assert_eq!(json["epoch"], epoch());
        assert_ne!(epoch_of(1_000, 7), epoch_of(1_001, 7), "a later start");
        assert_ne!(epoch_of(1_000, 7), epoch_of(1_000, 8), "another process");
    }

    /// The snapshot names the window's graph and branch, its panes and tabs by what they show
    /// and how, with a link that opens each again, and the graph's saved views; never a tab's
    /// title, which holds the graph's data, or a saved view's filters, which its tab says when it
    /// is open. A table's tab says the view it shows, its filters' values with it, as the person
    /// or an agent gave them.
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
        let filtered = SavedView {
            type_name: "Person".into(),
            filters: vec![SavedFilter {
                property: "name".into(),
                op: "eq".into(),
                value: "Grace".into(),
            }],
            ..SavedView::default()
        };
        held.update(cx, |held, _| {
            held.at_commit = Some("c42".into());
            held.shows = Some(TabShows::Set(SetShows {
                view: filtered.clone(),
                ids: None,
            }));
        });
        page.update(cx, |page, _| page.dirty = true);
        save_view(
            &graph,
            SavedView {
                name: Some("No owner".into()),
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
        assert_eq!(
            value["windows"][0]["panes"][0]["tabs"][1]["shows"],
            serde_json::json!({"set": {
                "view": {"type": "Person", "filters": [{"property": "name", "op": "eq", "value": "Grace"}]},
            }}),
            "the view the table shows, as CreateView takes one, with no name, which only a saved view has"
        );
        assert_eq!(
            value["windows"][0]["panes"][0]["tabs"][0]["shows"],
            serde_json::Value::Null
        );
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

        // A tab's own state changes without its workspace's knowing: the tab notifies.
        first.update(cx, |first, cx| {
            first.shows = Some(TabShows::Canvas(CanvasShows {
                root: None,
                expanded: Vec::new(),
                relationships: Vec::new(),
                limits: Vec::new(),
                capped: None,
                selected: None,
                marked: Vec::new(),
                hidden: Vec::new(),
                pinned: Vec::new(),
                drawn: 3,
                fitted: true,
                center: [0, 0],
                zoom: 1.,
                pending: None,
            }));
            cx.notify();
        });
        rises(&mut last, "what a tab shows", cx);
        first.update(cx, |_, cx| cx.notify());
        assert_eq!(revision(cx), last, "a tab drawn again, showing the same");

        session.update(cx, |session, cx| session.set_branch("dev".into(), cx));
        rises(&mut last, "the graph on another branch", cx);

        save_view(
            &graph,
            SavedView {
                name: Some("Founders".into()),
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
            shows: None,
        };
        WindowSnapshot {
            id: format!("window:{n}"),
            focused,
            graph: Some("server:http://127.0.0.1:8787/dev".into()),
            branch: Some("main".into()),
            server: None,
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
            epoch: epoch().to_owned(),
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
}
