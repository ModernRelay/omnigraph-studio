//! The command palette (spec 002): every action available where the person is, with its
//! binding, fuzzy filtered and ranked by recent use, plus the graphs of the person's list and
//! those the sources offer (spec 053), the graph's types, nodes found by id or name in every type
//! (spec 031), queries (open tabs, saved files and stored queries) and branches.
//! Scope tabs narrow it (All ⌘1, Graphs ⌘2, Types ⌘3, Nodes ⌘4, Queries ⌘5, Branches ⌘6,
//! Commands ⌘7); Tab and ⇧Tab move to the next and previous scope. ⌘K opens All, ⌥⌘O Graphs, ⌘P Nodes, ⌘⇧B
//! Branches, and in an open palette ⌘P and ⌘⇧B change the scope and keep the text; `?` opens
//! the keyboard shortcuts available where the person is.
//!
//! Layer 5 (`docs/architecture.md`). Plan: `specs/002-app-shell/plan.md`.
//!
// Written after zed-industries/zed crates/command_palette/src/command_palette.rs @ v1.27.0
// (compared at v1.32.0, 53049128: only Zed's fuzzy matcher's options changed; unchanged at
// v1.33.0-pre, 87d09998, and v1.33.0, 3b41dc26): the
// palette lists `window.available_actions` captured from the previously focused element,
// restores that focus, then dispatches. Studio does not depend on Zed's `picker`, which needs
// `project` and `workspace`; the list, matching and persistence are Studio's own.

pub mod first_run;
pub mod graph_prefs;
mod graphs;
mod matching;
pub mod organizations;
mod recent;
pub mod waitlist;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use editor::{Editor, EditorEvent};
use gpui::{
    Action, App, ClickEvent, Context, DismissEvent, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, MouseButton, MouseDownEvent, Render, ScrollStrategy, SharedString, Subscription,
    Task, UniformListScrollHandle, WeakEntity, Window, uniform_list,
};
use gq_language::SchemaModel;
use graph_store::ledger::ReadView;
use graph_store::node_search::{MatchRank, NodeHit, TypeHits, hit_matches};
use graph_store::scope::ReadScope;
use graph_store::{EntityKind, GraphSession, Loadable, SessionEvent};
use serde_json::Value;
use studio_actions::graph::{OpenQueryFile, OpenSavedView, OpenStoredQuery, OpenType};
#[cfg(test)]
use studio_actions::palette::TogglePinnedGraph;
use studio_actions::palette::{NextScope, OpenGraphMenu, PreviousScope, ShowScope};
use studio_actions::registry::{self, Palette};
use studio_actions::workspace::{
    GoTo, OpenConnections, OpenGraph, ShowKeyBindings, SwitchBranch, ToggleCommandPalette,
};
use studio_ui::ds::Tipped;
use studio_ui::ds::{InsetEdge, KeyCaps, MenuRow, elevation, radii, size, space, surface};
use studio_workspace::{ToastKind, Workspace};
use ui::HighlightedLabel;
use ui::prelude::*;

use matching::humanize_action_name;
use matching::{Candidate, Group, Pattern, Ranked, normalize_query, rank};
use studio_workspace::{ModalPlacement, ModalView};

/// Registers the palette with every new workspace. Its keys (⌘K and ⌘⇧P, Ctrl elsewhere) come
/// from the keymap files (`assets/keymaps/`), as every key does.
pub fn init(cx: &mut App) {
    recent::load(cx);
    graph_prefs::load(cx);
    cx.observe_new(|workspace: &mut Workspace, _window, _cx| {
        workspace.register_action(|workspace, _: &ToggleCommandPalette, window, cx| {
            open(workspace, Mode::Picker(Scope::All), window, cx);
        });
        workspace.register_action(|workspace, _: &OpenGraph, window, cx| {
            open(workspace, Mode::Picker(Scope::Graphs), window, cx);
        });
        workspace.register_action(|workspace, _: &OpenConnections, window, cx| {
            open_graphs(workspace, GraphsAt::Connections, window, cx);
        });
        workspace.register_action(|workspace, _: &GoTo, window, cx| {
            open(workspace, Mode::Picker(Scope::Nodes), window, cx);
        });
        workspace.register_action(|workspace, _: &SwitchBranch, window, cx| {
            open(workspace, Mode::Picker(Scope::Branches), window, cx);
        });
        workspace.register_action(|workspace, _: &ShowKeyBindings, window, cx| {
            open(workspace, Mode::Keys, window, cx);
        });
    })
    .detach();
}

fn open(
    workspace: &mut Workspace,
    mode: Mode,
    window: &mut Window,
    cx: &mut gpui::Context<Workspace>,
) {
    let session = workspace.session().cloned();
    if session.is_none() && matches!(mode, Mode::Picker(Scope::Nodes | Scope::Branches)) {
        workspace.show_toast(ToastKind::Info, "Open a graph first.", cx);
        return;
    }
    // Open query tabs, for the Queries scope: the tab, its title and its first line; then the
    // graph's saved query files that no tab has open.
    let mut open_paths = Vec::new();
    let queries: Vec<(EntityId, String, String)> = workspace
        .all_items()
        .filter_map(|item| {
            let saved = item.serialize(cx).filter(|saved| saved.kind == "query")?;
            if let Some(path) = saved.data.get("path").and_then(Value::as_str) {
                open_paths.push(path.to_owned());
            }
            let first = saved
                .data
                .get("text")
                .and_then(Value::as_str)
                .and_then(|text| text.lines().map(str::trim).find(|l| !l.is_empty()))
                .unwrap_or_default()
                .to_owned();
            Some((item.item_id(), item.tab_title(cx).to_string(), first))
        })
        .collect();
    let saved = SavedQueries {
        graph: session
            .as_ref()
            .map(|session| session.read(cx).overrides_key()),
        open: open_paths,
    };
    let handle = cx.entity().downgrade();
    workspace.toggle_modal(window, cx, move |window, cx| {
        CommandPalette::new(mode, session, handle, queries, saved, window, cx)
    });
}

/// Where the Graphs scope opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphsAt {
    /// The graphs, the first highlighted.
    Graphs,
    /// Connections: an address to connect, what needs a sign-in or a retry, each control
    /// plane's clusters.
    Connections,
    /// The sign-in of the control plane whose key ([`graph_store::ControlPlane::key`]) this is:
    /// what a link to one of its clusters asks for first.
    SignIn(String),
}

/// Opens the palette on its Graphs scope (spec 053): "Open a graph", from wherever Studio
/// offers it, at `at`.
pub fn open_graphs(
    workspace: &mut Workspace,
    at: GraphsAt,
    window: &mut Window,
    cx: &mut gpui::Context<Workspace>,
) {
    workspace.hide_modal(window, cx);
    open(workspace, Mode::Picker(Scope::Graphs), window, cx);
    let Some(palette) = workspace.active_modal::<CommandPalette>() else {
        return;
    };
    palette.update(cx, |palette, cx| match at {
        GraphsAt::Graphs => {}
        GraphsAt::Connections => palette.show_view(graphs::View::Connections, window, cx),
        GraphsAt::SignIn(plane) => {
            // A control plane's sign-in is a connection, and its row is there.
            palette.show_view(graphs::View::Connections, window, cx);
            palette.select_key(Some(format!("sign-in:{plane}")), cx)
        }
    });
}

/// Whether `workspace` shows the palette on its Graphs scope.
pub fn shows_graphs(workspace: &Workspace, cx: &App) -> bool {
    workspace
        .active_modal::<CommandPalette>()
        .is_some_and(|palette| palette.read(cx).mode == Mode::Picker(Scope::Graphs))
}

/// The graph whose saved query files the picker lists, and the files a tab has open already,
/// which it leaves out.
#[derive(Default)]
pub(crate) struct SavedQueries {
    graph: Option<String>,
    open: Vec<String>,
}

impl SavedQueries {
    /// The saved files no tab has open, newest first: read off the main thread, the folder
    /// listed and each file's time read.
    fn read(self) -> Vec<String> {
        let Some(graph) = self.graph else {
            return Vec::new();
        };
        studio_settings::saved_queries(&graph)
            .into_iter()
            .map(|(path, _)| path.to_string_lossy().into_owned())
            .filter(|path| !self.open.contains(path))
            .collect()
    }
}

/// A slice of what the picker lists (spec 002, scope tabs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    All,
    Graphs,
    Types,
    Nodes,
    Queries,
    Branches,
    Commands,
}

impl Scope {
    const TABS: [Scope; 7] = [
        Scope::All,
        Scope::Graphs,
        Scope::Types,
        Scope::Nodes,
        Scope::Queries,
        Scope::Branches,
        Scope::Commands,
    ];

    fn title(self) -> &'static str {
        match self {
            Scope::All => "All",
            Scope::Graphs => "Graphs",
            Scope::Types => "Types",
            Scope::Nodes => "Nodes",
            Scope::Queries => "Queries",
            Scope::Branches => "Branches",
            Scope::Commands => "Commands",
        }
    }

    fn includes(self, group: Group) -> bool {
        match self {
            Scope::All => group != Group::Cluster,
            Scope::Graphs => matches!(
                group,
                Group::Graph | Group::Offer | Group::Way | Group::Cluster
            ),
            Scope::Types => matches!(group, Group::NodeType | Group::EdgeType | Group::View),
            Scope::Nodes => group == Group::Node,
            Scope::Queries => group == Group::Query,
            Scope::Branches => group == Group::Branch,
            Scope::Commands => matches!(group, Group::Studio | Group::Other),
        }
    }

    /// Whether typing looks for nodes on the server.
    fn searches_nodes(self) -> bool {
        matches!(self, Scope::All | Scope::Nodes)
    }
}

/// The picker, in one of its scopes, or the keyboard-shortcut sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Picker(Scope),
    /// `?`: every action with a key binding where the person is.
    Keys,
}

impl Mode {
    fn placeholder(self) -> &'static str {
        match self {
            Mode::Picker(Scope::All) => {
                "Search commands, graphs, types, nodes, queries and branches…"
            }
            Mode::Picker(Scope::Graphs) => "Search graphs by name, alias or place…",
            Mode::Picker(Scope::Types) => "Open a type…",
            Mode::Picker(Scope::Nodes) => "Find a node by id or name…",
            Mode::Picker(Scope::Queries) => "Go to a query…",
            Mode::Picker(Scope::Branches) => "Switch to a branch…",
            Mode::Picker(Scope::Commands) => "Run a command…",
            Mode::Keys => "Search keyboard shortcuts…",
        }
    }

    fn noun(self, count: usize) -> &'static str {
        let one = count == 1;
        match self {
            Mode::Picker(Scope::Graphs) => ["graphs", "graph"][one as usize],
            Mode::Picker(Scope::Types) => ["types", "type"][one as usize],
            Mode::Picker(Scope::Nodes) => ["nodes", "node"][one as usize],
            Mode::Picker(Scope::Queries) => ["queries", "query"][one as usize],
            Mode::Picker(Scope::Branches) => ["branches", "branch"][one as usize],
            Mode::Picker(Scope::Commands) => ["commands", "command"][one as usize],
            Mode::Picker(Scope::All) => ["results", "result"][one as usize],
            Mode::Keys => ["shortcuts", "shortcut"][one as usize],
        }
    }

    fn empty(self, typed: bool, searching: bool) -> &'static str {
        match self {
            Mode::Picker(Scope::Nodes | Scope::All) if searching => "Searching nodes…",
            Mode::Picker(Scope::Nodes) if !typed => "Type an id or a name to find nodes.",
            Mode::Picker(Scope::Nodes) => "No node matches.",
            // With nothing typed, nothing matched nothing: the graph has none yet.
            Mode::Picker(Scope::Types) if !typed => "This graph has no types yet.",
            Mode::Picker(Scope::Queries) if !typed => {
                "No queries yet: open tabs, saved query files and the server's stored queries \
                 show here."
            }
            Mode::Picker(Scope::Graphs) => "No graph matches.",
            Mode::Picker(Scope::Types) => "No type matches.",
            Mode::Picker(Scope::Queries) => "No query matches.",
            Mode::Picker(Scope::Branches) => "No branch matches.",
            Mode::Picker(Scope::Commands) => "No command matches.",
            Mode::Picker(Scope::All) => "Nothing matches.",
            Mode::Keys => "No shortcut matches.",
        }
    }

    fn scope(self) -> Option<Scope> {
        match self {
            Mode::Picker(scope) => Some(scope),
            Mode::Keys => None,
        }
    }
}

/// How long typing must pause before ⌘P looks for nodes.
const NODE_SEARCH_DELAY: Duration = Duration::from_millis(150);
/// How long the answers of a search's types wait for each other before they are shown, so
/// those that come in together land ranked in one draw.
const LANDING_DELAY: Duration = Duration::from_millis(30);
/// Nodes shown per type, and per type once the person asks for more of it ("More in
/// <Type>…").
const NODES_PER_TYPE: usize = 5;
const NODES_EXPANDED: usize = 25;
/// Nodes listed in all.
const NODES_SHOWN: usize = 60;
/// What the keys of the "More in <Type>…" and failed types' rows start with.
const MORE_IN: &str = "node-search:more:";
const RETRY: &str = "node-search:retry:";
/// What a found node's row key starts with: `node:<type>:<id>`.
const NODE_KEY: &str = "node:";

/// The key of the row for node `id` of `type_name`.
fn node_key(type_name: &str, id: &str) -> String {
    format!("{NODE_KEY}{type_name}:{id}")
}

/// What one type answered for the text.
enum TypeAnswer {
    Hits(TypeHits),
    /// Its search failed, and why: shown with Retry, never as "No node matches".
    Failed(SharedString),
}

/// What a row does when run.
enum Row {
    Action {
        action: Box<dyn Action>,
        description: Option<&'static str>,
    },
    Type {
        action: Opens,
        kind: &'static str,
        count: Option<i64>,
    },
    Node {
        action: Opens,
        type_name: String,
        /// The property the text matched, with its text, when not the id or the name.
        matched: Option<(String, String)>,
    },
    Branch {
        name: String,
        current: bool,
    },
    /// An open query tab: its first line.
    Tab {
        id: EntityId,
        first_line: String,
    },
    /// A saved view of this graph, and the type it shows.
    View {
        action: Opens,
        type_name: String,
        /// The stored query a query view runs (spec 024); `None` for a type view.
        query: Option<String>,
    },
    /// A saved query file of this graph.
    Saved {
        action: Opens,
    },
    /// A stored query the server serves for this graph.
    Stored {
        action: Opens,
        /// The technical name, which the row's detail line gives.
        name: String,
        mutation: bool,
        description: Option<String>,
    },
    /// A type with more matches than it shows: running it shows more of them.
    MoreIn {
        type_name: String,
    },
    /// A type whose search failed: running it searches it again.
    Retry {
        type_name: String,
        error: SharedString,
    },
    /// A row of the Graphs scope (spec 053).
    Graph(Box<graphs::GraphRow>),
}

/// How a row that goes to a thing opens it: in the pane's preview slot, or with `keep` in a tab
/// of its own (navigation.md, R1), as a click and a double click do on a sidebar row. A row that
/// goes to a thing holds one of these and no finished action, so a kind of row added later has
/// its `keep` by construction.
#[derive(Clone)]
struct Opens(Rc<dyn Fn(bool) -> Box<dyn Action>>);

impl Opens {
    fn new(open: impl Fn(bool) -> Box<dyn Action> + 'static) -> Self {
        Self(Rc::new(open))
    }

    /// The action that opens it, previewed unless `keep`.
    fn open(&self, keep: bool) -> Box<dyn Action> {
        (self.0)(keep)
    }
}

impl Row {
    /// Whether the row is a way on (more of a type, Retry) rather than a result.
    fn is_way_on(&self) -> bool {
        match self {
            Row::MoreIn { .. } | Row::Retry { .. } => true,
            Row::Graph(row) => !row.is_result(),
            _ => false,
        }
    }
}

impl Row {
    /// What running the row does; a row that goes to a thing keeps its tab when `keep`.
    fn action(&self, keep: bool) -> Option<Box<dyn Action>> {
        match self {
            Row::Action { action, .. } => Some(action.boxed_clone()),
            Row::Type { action, .. }
            | Row::Node { action, .. }
            | Row::Saved { action }
            | Row::View { action, .. }
            | Row::Stored { action, .. } => Some(action.open(keep)),
            Row::Branch { .. }
            | Row::Tab { .. }
            | Row::MoreIn { .. }
            | Row::Retry { .. }
            | Row::Graph(_) => None,
        }
    }

    /// Whether running the row puts it in the recent list, which ranks the fixed rows. An open
    /// tab is not a destination to remember across launches, and a found node is listed in the
    /// order its type answered, never by recent use: remembered, it would only push rows that
    /// are ranked out of the list's 50.
    fn remembered(&self) -> bool {
        !matches!(
            self,
            Row::Tab { .. }
                | Row::Node { .. }
                | Row::MoreIn { .. }
                | Row::Retry { .. }
                | Row::Graph(_)
        )
    }
}

const ROW_HEIGHT: f32 = studio_ui::ds::size::PALETTE_ROW;
/// Space above the first row and below the last: an inset panel's padding, which its first
/// and last rows draw there (`ds::inset_slice`). The list's height includes it, so the rows
/// fit without scrolling and a selected row is never clipped by the edge.
const LIST_PAD: f32 = studio_ui::ds::space::XS;
/// Items shown before the list scrolls: rows, and the labels of their groups.
const VISIBLE_ROWS: usize = 11;

/// One item of the results list, each a row high: a group's label above its inset panel, or
/// a match in its group's panel.
#[derive(Clone, Debug, PartialEq)]
enum Shown {
    /// A group's name, or with text typed how many rows matched (`count`).
    Label { text: SharedString, count: bool },
    /// The match at `at` in `matches`, and where it sits in its panel.
    Row { at: usize, edge: InsetEdge },
}

/// The group a row is listed under while nothing is typed: the rows run most recently, then
/// each kind in the order `rank` lists them.
fn heading(group: Group) -> &'static str {
    match group {
        Group::Studio => "Commands",
        Group::NodeType => "Node types",
        Group::EdgeType => "Edge types",
        Group::View => "Views",
        Group::Query => "Queries",
        Group::Node => "Nodes",
        Group::Branch => "Branches",
        // Graphs a source offers are not "yours" until opened (spec 059).
        Group::Graph => "Graphs",
        // Each offered graph is titled by its source; these name only what has none.
        Group::Offer => "Connect",
        Group::Way => "More",
        Group::Cluster => "Clusters",
        Group::Other => "Other commands",
    }
}

/// A row's tile: what kind of row it is, in a neutral tile. A command takes its area's icon
/// (the icon of the surface it acts on), by its action's namespace.
fn command_icon(name: &str) -> IconName {
    let namespace = name
        .rsplit_once("::")
        .map_or("", |(namespace, _)| namespace);
    match namespace {
        "studio_table" | "studio_blob" | "studio_node" => IconName::Table,
        "studio_query" | "studio_queries" => IconName::Code,
        "studio_history" => IconName::HistoryRerun,
        "studio_review" => IconName::GitBranch,
        "studio_canvas" => IconName::Crosshair,
        "studio_ontology" => IconName::GitGraph,
        "studio_tree" => IconName::ListTree,
        "studio_graph" => IconName::Blocks,
        name if name.starts_with("studio") => IconName::BoltOutlined,
        _ => IconName::CaseSensitive,
    }
}

pub(crate) struct CommandPalette {
    mode: Mode,
    session: Option<Entity<GraphSession>>,
    workspace: WeakEntity<Workspace>,
    previous_focus: Option<FocusHandle>,
    query: Entity<Editor>,
    rows: Vec<Row>,
    candidates: Vec<Candidate>,
    /// Rows before this index are fixed; after it, nodes found for the current text.
    fixed: usize,
    matches: Vec<Ranked>,
    selected: usize,
    /// The list's items as last drawn: labels, and the matches in their groups' panels.
    shown: Vec<Shown>,
    scroll: UniformListScrollHandle,
    /// The pause in typing before the node reads go out.
    node_search: Option<Task<()>>,
    /// The text the node rows are, or are being, found for: a scope that shows nodes looks
    /// them up again when the text moved on in one that does not.
    nodes_for: String,
    /// Counts the texts searched: an answer for an earlier one is dropped.
    search: u64,
    /// The nodes found for the text, in the order they landed: a type that answers later adds
    /// rows below those shown and moves none of them (constitution V).
    nodes: Vec<(String, NodeHit)>,
    /// The node types searched for the text, in [`search_order`].
    type_order: Vec<String>,
    /// What each type answered for the text.
    answered: HashMap<String, TypeAnswer>,
    /// Types the person asked to see more of ("More in <Type>…"), and the one whose first new
    /// row the highlight moves to once its answer lands.
    expanded: HashSet<String>,
    reveal: Option<String>,
    /// One search per node type for the text. Dropped, and so stopped, when it changes.
    node_reads: Vec<Task<()>>,
    /// Of those, the searches not yet answered.
    pending_reads: usize,
    /// Answers in but not shown yet, and the wait that shows them together.
    arrived: Vec<(String, Result<TypeHits, SharedString>)>,
    landing: Option<Task<()>>,
    /// The node search's read scope while the palette is open (spec 031): the change feed is
    /// asked about the types searched, so a type's name index is carried to a commit that
    /// changed none of its nodes.
    search_scope: Option<ReadScope>,
    /// How many times the palette was drawn, and answers landed, for the drawing guards
    /// (`docs/drawing.md`).
    #[cfg(test)]
    renders: usize,
    #[cfg(test)]
    landings: usize,
    /// The graph's saved query files, being read.
    _saved: Option<Task<()>>,
    /// Nodes are being looked up for the current text: from the keystroke, through the pause,
    /// until every type read has answered.
    searching: bool,
    _subscription: Subscription,
    /// The actions where the person was are listed: read when the palette opened, or, opened on
    /// Graphs, when a scope that lists them is first shown.
    actions_read: bool,
    /// The Graphs scope's panel fields and what it watches.
    graphs: Option<graphs::GraphsState>,
    /// The open graph menu (Pin, Rename, Copy address, Hide), where it is drawn, and what
    /// closes it.
    graph_menu: Option<(
        Entity<studio_ui::ds::menu::ContextMenu>,
        gpui::Point<Pixels>,
        Subscription,
    )>,
    /// Where the highlighted row was last drawn: the keyboard opens its menu beside it.
    row_bounds: Rc<Cell<Option<gpui::Bounds<Pixels>>>>,
    /// The graph's stored-query catalog, which the graph reads when a view first wants it:
    /// heard while it is being read, so its queries are listed when it lands.
    _catalog: Option<Subscription>,
}

impl EventEmitter<DismissEvent> for CommandPalette {}

impl ModalView for CommandPalette {
    fn placement(&self) -> ModalPlacement {
        ModalPlacement::Palette
    }
}

impl Focusable for CommandPalette {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.query.focus_handle(cx)
    }
}

impl CommandPalette {
    /// Gives the keyboard back to where the person was, when that is still drawn; else to the
    /// workspace. What the palette dispatches next starts from there, and a focus left on
    /// something no longer drawn (a page gone while the palette was open) reaches none of the
    /// window's handlers: the action would be lost.
    pub(crate) fn give_back_focus(&self, window: &mut Window, cx: &mut App) {
        let root = self
            .workspace
            .upgrade()
            .map(|workspace| workspace.read(cx).focus_handle(cx));
        let to = match (&self.previous_focus, root) {
            (Some(previous), Some(root)) if root.contains(previous, window) => {
                Some(previous.clone())
            }
            (_, Some(root)) => Some(root),
            (previous, None) => previous.clone(),
        };
        match to {
            Some(focus) => window.focus(&focus, cx),
            None => window.blur(cx),
        }
    }

    /// Builds the picker from what the focused element offers. Called before focus moves to
    /// the picker, so `available_actions` and the bindings are those of where the person was.
    fn new(
        mode: Mode,
        session: Option<Entity<GraphSession>>,
        workspace: WeakEntity<Workspace>,
        queries: Vec<(EntityId, String, String)>,
        saved: SavedQueries,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let previous_focus = window.focused(cx);
        let mut rows = Vec::new();
        let mut candidates = Vec::new();
        // "Open a graph" lists no actions, and may open in a window not drawn yet, which has
        // none to offer: they are read when a scope that lists them is shown.
        let actions_read = mode != Mode::Picker(Scope::Graphs);
        if actions_read {
            add_action_rows(
                mode,
                previous_focus.as_ref(),
                window,
                cx,
                &mut rows,
                &mut candidates,
            );
        }
        let mut catalog = None;
        if let (Some(session), Mode::Picker(_)) = (&session, mode) {
            add_type_rows(session, window, cx, &mut rows, &mut candidates);
            add_view_rows(session, window, cx, &mut rows, &mut candidates);
            add_branch_rows(session, cx, &mut rows, &mut candidates);
            add_stored_rows(session, window, cx, &mut rows, &mut candidates);
            if session.read(cx).stored_queries.loaded().is_none() {
                session.update(cx, |session, cx| session.want_stored_queries(cx));
                catalog = Some(cx.subscribe_in(
                    session,
                    window,
                    |this, session, event: &SessionEvent, window, cx| {
                        if let SessionEvent::StoredQueriesChanged = event {
                            this.add_stored(session, window, cx);
                        }
                    },
                ));
            }
            for (id, title, first_line) in queries {
                candidates.push(Candidate {
                    label: if first_line.is_empty() {
                        title.clone()
                    } else {
                        format!("{title} · {first_line}")
                    },
                    // By the tab, not its title: two files of one name are two tabs.
                    key: format!("query-tab:{}", id.as_u64()),
                    group: Group::Query,
                    also: String::new(),
                });
                rows.push(Row::Tab { id, first_line });
            }
        }
        let read_saved = matches!(mode, Mode::Picker(_)) && saved.graph.is_some();

        let query = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text(mode.placeholder(), window, cx);
            editor
        });
        let subscription = cx.subscribe(&query, |this, _, event: &EditorEvent, cx| {
            if let EditorEvent::BufferEdited = event {
                // New text starts on its first match; the node search keeps that row. The Graphs
                // scope offers the text typed as an address to add.
                if this.graphs.is_some() {
                    this.graphs_for_text(cx);
                } else {
                    this.update_matches(cx);
                }
                if this.mode.scope().is_some_and(Scope::searches_nodes) {
                    this.schedule_node_search(cx);
                }
            }
        });
        let fixed = rows.len();
        let search_scope = session
            .as_ref()
            .filter(|_| matches!(mode, Mode::Picker(_)))
            .map(|session| {
                session.update(cx, |session, _| {
                    let branch = session.branch.clone();
                    session.read_scope(&branch, ReadView::Search)
                })
            });
        let mut palette = Self {
            mode,
            session,
            workspace,
            previous_focus,
            query,
            rows,
            candidates,
            fixed,
            matches: Vec::new(),
            selected: 0,
            shown: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            node_search: None,
            nodes_for: String::new(),
            search: 0,
            nodes: Vec::new(),
            type_order: Vec::new(),
            answered: HashMap::new(),
            expanded: HashSet::new(),
            reveal: None,
            node_reads: Vec::new(),
            pending_reads: 0,
            arrived: Vec::new(),
            landing: None,
            search_scope,
            #[cfg(test)]
            renders: 0,
            #[cfg(test)]
            landings: 0,
            searching: false,
            _saved: None,
            _subscription: subscription,
            actions_read,
            graphs: None,
            graph_menu: None,
            row_bounds: Rc::default(),
            _catalog: catalog,
        };
        if matches!(mode, Mode::Picker(_)) {
            palette.graphs = Some(graphs::GraphsState::new(window, cx));
            palette.refresh_graphs(cx);
        }
        if read_saved {
            let read = cx.background_spawn(async move { saved.read() });
            palette._saved = Some(cx.spawn(async move |this, cx| {
                let saved = read.await;
                this.update(cx, |this, cx| this.add_saved(saved, cx)).ok();
            }));
        }
        palette.update_matches(cx);
        palette
    }

    /// Lists the graph's stored queries with the fixed rows, once its catalog is read: the
    /// first palette asks for it.
    fn add_stored(
        &mut self,
        session: &Entity<GraphSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session.read(cx).stored_queries.loaded().is_none() {
            return;
        }
        self._catalog = None;
        let (mut rows, mut candidates) = (Vec::new(), Vec::new());
        add_stored_rows(session, window, cx, &mut rows, &mut candidates);
        self.insert_fixed(rows, candidates, cx);
    }

    /// Puts `rows`, with their `candidates`, after the fixed rows and before any node found,
    /// the selection staying on its row.
    fn insert_fixed(&mut self, rows: Vec<Row>, candidates: Vec<Candidate>, cx: &mut Context<Self>) {
        let selected = self.selected_key();
        let at = self.fixed;
        self.fixed += rows.len();
        self.rows.splice(at..at, rows);
        self.candidates.splice(at..at, candidates);
        self.update_matches(cx);
        self.select_key(selected, cx);
    }

    /// Lists the saved query files with the fixed rows, before any node found.
    fn add_saved(&mut self, saved: Vec<String>, cx: &mut Context<Self>) {
        if saved.is_empty() {
            return;
        }
        let (rows, candidates): (Vec<Row>, Vec<Candidate>) = saved
            .into_iter()
            .map(|path| {
                let name = std::path::Path::new(&path)
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.clone());
                let candidate = Candidate {
                    label: name,
                    key: format!("query-file:{path}"),
                    group: Group::Query,
                    also: String::new(),
                };
                let opens = path.clone();
                let row = Row::Saved {
                    action: Opens::new(move |keep| {
                        Box::new(OpenQueryFile {
                            path: Some(opens.clone()),
                            preview: !keep,
                            ..Default::default()
                        })
                    }),
                };
                (row, candidate)
            })
            .unzip();
        self.insert_fixed(rows, candidates, cx);
    }

    /// After a pause in typing, looks for nodes the text names in every node type
    /// (`GraphSession::find_nodes`, spec 031), in [`search_order`]: a type held in memory
    /// answers without a read once its name index is in, a larger one asks the server. Rows
    /// found for the earlier text that still match stay; the others go at once.
    fn schedule_node_search(&mut self, cx: &mut Context<Self>) {
        let text = self.query.read(cx).text(cx).trim().to_owned();
        let Some(session) = self.session.clone() else {
            return;
        };
        self.nodes_for = text.clone();
        self.search += 1;
        // The reads for the earlier text stop.
        self.node_search = None;
        self.node_reads.clear();
        self.pending_reads = 0;
        self.arrived.clear();
        self.landing = None;
        self.answered.clear();
        self.expanded.clear();
        self.reveal = None;
        self.searching = false;
        if text.is_empty() {
            self.nodes.clear();
            self.show_nodes(cx);
            return;
        }
        self.nodes.retain(|(_, hit)| hit_matches(hit, &text));
        self.type_order = {
            let session = session.read(cx);
            session
                .schema_model()
                .map(|schema| {
                    search_order(&schema, |name| session.count_of(EntityKind::Node, name))
                })
                .unwrap_or_default()
        };
        if !self.type_order.is_empty() {
            self.searching = true;
            let search = self.search;
            self.node_search = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(NODE_SEARCH_DELAY).await;
                this.update(cx, |this, cx| {
                    for type_name in this.type_order.clone() {
                        this.find_type(search, &text, type_name, cx);
                    }
                })
                .ok();
            }));
        }
        self.show_nodes(cx);
    }

    /// Asks the session for `type_name`'s nodes for `text`: [`NODES_PER_TYPE`] of them, or
    /// [`NODES_EXPANDED`] once the person asked for more of the type.
    fn find_type(&mut self, search: u64, text: &str, type_name: String, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let limit = match self.expanded.contains(&type_name) {
            true => NODES_EXPANDED,
            false => NODES_PER_TYPE,
        };
        let scope = self.search_scope.clone();
        let find = session.update(cx, |session, cx| {
            session.find_nodes(&type_name, text, None, scope.as_ref(), limit, cx)
        });
        self.pending_reads += 1;
        self.searching = true;
        self.node_reads.push(cx.spawn(async move |this, cx| {
            let answer = find.await;
            this.update(cx, |this, cx| {
                this.type_answered(search, type_name, answer, cx)
            })
            .ok();
        }));
    }

    /// One type's answer for the text of search `search`. Answers that come in together land
    /// together, ranked, in one draw: once every type asked has answered, or
    /// [`LANDING_DELAY`] after the first of them.
    fn type_answered(
        &mut self,
        search: u64,
        type_name: String,
        answer: Result<TypeHits, SharedString>,
        cx: &mut Context<Self>,
    ) {
        if search != self.search {
            return;
        }
        self.pending_reads = self.pending_reads.saturating_sub(1);
        self.arrived.push((type_name, answer));
        if self.pending_reads == 0 {
            self.land(cx);
        } else if self.landing.is_none() {
            self.landing = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(LANDING_DELAY).await;
                this.update(cx, |this, cx| {
                    if this.search == search {
                        this.land(cx)
                    }
                })
                .ok();
            }));
        }
    }

    /// Takes the answers in: each type's rows shown that its answer no longer holds go, a name
    /// that changed changes in place, and new rows come below every row shown (constitution
    /// V), the best first (by rank, then the shorter name, whatever its type), up to
    /// [`NODES_SHOWN`].
    fn land(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.landings += 1;
        }
        self.landing = None;
        self.searching = self.pending_reads > 0;
        // (rank, the length of what names it, its type's place, its place in its type's answer)
        let mut batch: Vec<(MatchRank, usize, usize, usize, String, NodeHit)> = Vec::new();
        for (type_name, answer) in std::mem::take(&mut self.arrived) {
            let order = self
                .type_order
                .iter()
                .position(|name| *name == type_name)
                .unwrap_or(usize::MAX);
            match answer {
                Ok(hits) => {
                    let shown = match self.expanded.contains(&type_name) {
                        true => NODES_EXPANDED,
                        false => NODES_PER_TYPE,
                    };
                    self.nodes.retain(|(shown_type, found)| {
                        *shown_type != type_name || hits.hits.iter().any(|hit| hit.id == found.id)
                    });
                    for (place, hit) in hits.hits.iter().take(shown).enumerate() {
                        match self.nodes.iter_mut().find(|(shown_type, found)| {
                            *shown_type == type_name && found.id == hit.id
                        }) {
                            Some((_, found)) => *found = hit.clone(),
                            None => {
                                let named = hit.label.as_deref().unwrap_or(&hit.id).chars().count();
                                batch.push((
                                    hit.rank,
                                    named,
                                    order,
                                    place,
                                    type_name.clone(),
                                    hit.clone(),
                                ))
                            }
                        }
                    }
                    self.answered.insert(type_name, TypeAnswer::Hits(hits));
                }
                Err(error) => {
                    self.nodes
                        .retain(|(shown_type, _)| *shown_type != type_name);
                    self.answered.insert(type_name, TypeAnswer::Failed(error));
                }
            }
        }
        batch.sort_by_key(|row| (row.0, row.1, row.2, row.3));
        // A type the person asked for more of shows them whatever the list holds: its own
        // limit bounds it.
        let mut revealed = None;
        for (_, _, _, _, type_name, hit) in batch {
            let asked = self.expanded.contains(&type_name);
            if asked || self.nodes.len() < NODES_SHOWN {
                if asked && revealed.is_none() && self.reveal.as_ref() == Some(&type_name) {
                    revealed = Some(node_key(&type_name, &hit.id));
                }
                self.nodes.push((type_name, hit));
            }
        }
        self.show_nodes(cx);
        // "More in <Type>…" goes once run: the highlight moves to the first row it brought.
        if let Some(key) = revealed {
            self.reveal = None;
            self.select_key(Some(key), cx);
        }
    }

    /// "More in <Type>…": the type's best [`NODES_EXPANDED`] for the text. The palette stays
    /// open, on this row.
    fn show_more(&mut self, type_name: String, cx: &mut Context<Self>) {
        self.expanded.insert(type_name.clone());
        self.reveal = Some(type_name.clone());
        let text = self.nodes_for.clone();
        self.find_type(self.search, &text, type_name, cx);
        self.show_nodes(cx);
    }

    /// Retry on a type whose search failed: it is searched again (a read; nothing is written).
    fn retry_type(&mut self, type_name: String, cx: &mut Context<Self>) {
        self.answered.remove(&type_name);
        let text = self.nodes_for.clone();
        self.find_type(self.search, &text, type_name, cx);
        self.show_nodes(cx);
    }

    /// Lists the nodes found after the fixed rows, then "More in <Type>…" for each type with
    /// more matches than it shows, then each type whose search failed, with Retry. The row the
    /// person moved to stays theirs when nodes come in: ↵ runs it, not the first row of the
    /// new list.
    fn show_nodes(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected_key();
        self.rows.truncate(self.fixed);
        self.candidates.truncate(self.fixed);
        for (type_name, hit) in &self.nodes {
            let shown = match &hit.label {
                Some(label) if *label != hit.id => format!("{label} · {}", hit.id),
                _ => hit.id.clone(),
            };
            self.candidates.push(Candidate {
                label: shown,
                key: node_key(type_name, &hit.id),
                group: Group::Node,
                also: String::new(),
            });
            self.rows.push(Row::Node {
                action: {
                    let thing = studio_actions::Thing::Node {
                        type_name: type_name.clone(),
                        id: hit.id.clone(),
                    };
                    Opens::new(move |keep| thing.go_to(None, None, keep))
                },
                type_name: type_name.clone(),
                matched: hit.matched.clone(),
            });
        }
        for type_name in &self.type_order {
            let Some(TypeAnswer::Hits(hits)) = self.answered.get(type_name) else {
                continue;
            };
            let shown = self
                .nodes
                .iter()
                .filter(|(shown, _)| shown == type_name)
                .count();
            if self.expanded.contains(type_name) || (shown >= hits.hits.len() && !hits.more) {
                continue;
            }
            self.candidates.push(Candidate {
                label: format!("More in {type_name}…"),
                key: format!("{MORE_IN}{type_name}"),
                group: Group::Node,
                also: String::new(),
            });
            self.rows.push(Row::MoreIn {
                type_name: type_name.clone(),
            });
        }
        for type_name in &self.type_order {
            let Some(TypeAnswer::Failed(error)) = self.answered.get(type_name) else {
                continue;
            };
            self.candidates.push(Candidate {
                label: format!("{type_name} could not be searched"),
                key: format!("{RETRY}{type_name}"),
                group: Group::Node,
                also: String::new(),
            });
            self.rows.push(Row::Retry {
                type_name: type_name.clone(),
                error: error.clone(),
            });
        }
        self.update_matches(cx);
        self.select_key(selected, cx);
    }

    /// Highlights the row with candidate key `key` again, where it is ranked now.
    /// A row no longer listed (a "More in <Type>…" that was run) leaves the highlight on a row
    /// that is, never past the end.
    fn select_key(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        if let Some(index) = key.and_then(|key| {
            self.matches
                .iter()
                .position(|ranked| self.candidates[ranked.index].key == key)
        }) {
            self.select(index, cx);
        } else if self.selected >= self.matches.len() {
            self.select(self.matches.len().saturating_sub(1), cx);
        }
    }

    /// The key of the highlighted row's candidate.
    fn selected_key(&self) -> Option<String> {
        let ranked = self.matches.get(self.selected)?;
        Some(self.candidates.get(ranked.index)?.key.clone())
    }

    /// Shows another scope, keeping the text.
    fn set_scope(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == Mode::Keys || self.mode == Mode::Picker(scope) {
            return;
        }
        self.mode = Mode::Picker(scope);
        if !self.actions_read && matches!(scope, Scope::All | Scope::Commands) {
            self.actions_read = true;
            let (mut rows, mut candidates) = (Vec::new(), Vec::new());
            add_action_rows(
                self.mode,
                self.previous_focus.as_ref(),
                window,
                cx,
                &mut rows,
                &mut candidates,
            );
            self.insert_fixed(rows, candidates, cx);
        }
        let placeholder = self.mode.placeholder();
        self.query.update(cx, |query, cx| {
            query.set_placeholder_text(placeholder, window, cx)
        });
        if scope.searches_nodes() && self.nodes_for != self.query.read(cx).text(cx).trim() {
            self.schedule_node_search(cx);
        }
        // The graphs scopes look into clusters while they are shown ([`Self::discover_clusters`]
        // does nothing in the others), so one entered by Tab starts discovery now, and not on
        // whichever notification comes next.
        self.discover_clusters(cx);
        self.update_matches(cx);
    }

    fn show_scope(&mut self, action: &ShowScope, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(scope) = Scope::TABS.get(action.index) {
            self.set_scope(*scope, window, cx);
        }
    }

    /// ⌘P in an open palette: its Nodes scope, keeping the text. Handled here, so it stops
    /// before the workspace, whose toggle would close the palette and drop the text.
    fn go_to(&mut self, _: &GoTo, window: &mut Window, cx: &mut Context<Self>) {
        self.open_scope(Scope::Nodes, Box::new(GoTo), window, cx);
    }

    /// ⌘⇧B in an open palette: its Branches scope, keeping the text.
    fn switch_branch(&mut self, _: &SwitchBranch, window: &mut Window, cx: &mut Context<Self>) {
        self.open_scope(Scope::Branches, Box::new(SwitchBranch), window, cx);
    }

    /// Shows `scope` for an action that opens the picker there. The key sheet has no scopes:
    /// it closes, and `action` runs where the person was, so the picker takes its place.
    fn open_scope(
        &mut self,
        scope: Scope,
        action: Box<dyn Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mode != Mode::Keys {
            self.set_scope(scope, window, cx);
            return;
        }
        self.give_back_focus(window, cx);
        cx.emit(DismissEvent);
        window.dispatch_action(action, cx);
    }

    /// Tab: the next scope, after the last the first. A panel field keeps its Tab.
    fn next_scope(&mut self, _: &NextScope, window: &mut Window, cx: &mut Context<Self>) {
        self.step_scope(1, window, cx);
    }

    /// ⇧Tab: the previous scope, before the first the last.
    fn previous_scope(&mut self, _: &PreviousScope, window: &mut Window, cx: &mut Context<Self>) {
        self.step_scope(Scope::TABS.len() - 1, window, cx);
    }

    /// Shows the scope `by` places on from the one shown, round the tabs.
    fn step_scope(&mut self, by: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scope) = self.mode.scope() else {
            return;
        };
        if self
            .graphs
            .as_ref()
            .is_some_and(|graphs| graphs.field_focused(window, cx))
        {
            return;
        }
        let at = Scope::TABS
            .iter()
            .position(|tab| *tab == scope)
            .unwrap_or(0);
        self.set_scope(Scope::TABS[(at + by) % Scope::TABS.len()], window, cx);
    }

    fn update_matches(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).text(cx);
        let scope = self.mode.scope();
        let include =
            |candidate: &Candidate| scope.is_none_or(|scope| scope.includes(candidate.group));
        let fixed = &self.candidates[..self.fixed];
        let view = self
            .graphs
            .as_ref()
            .map_or(graphs::View::Graphs, |graphs| graphs.view);
        let in_order = self.mode == Mode::Picker(Scope::Graphs)
            && (view != graphs::View::Graphs || query.is_empty());
        self.matches = if in_order {
            // The graphs keep the order of the list (its sections, then place) until text is
            // typed, and Connections its rows in order, the clusters under their organizations
            // with their graphs after them: matched, not ranked.
            let pattern = Pattern::new(&normalize_query(&query));
            fixed
                .iter()
                .enumerate()
                .filter(|(_, candidate)| include(candidate))
                .filter_map(|(index, candidate)| {
                    let found = pattern.find(&candidate.label)?;
                    Some(Ranked {
                        index,
                        positions: found.positions,
                    })
                })
                .collect()
        } else {
            // A graph the person pinned, then one opened lately, ranks first among equals.
            // What was run and what was pinned or opened are separate lists: a graph's place
            // in one never moves a command's bonus in the other.
            let actions = recent::keys(cx);
            let graphs = graphs::boosted(cx);
            rank(
                fixed,
                &query,
                &matching::Recency {
                    actions: &actions,
                    graphs: &graphs,
                },
                include,
            )
        };
        // The nodes found follow in the order they came, not by score: a type that answers
        // later adds rows below and moves none shown. The server matched them; the pattern
        // only marks the letters.
        let pattern = Pattern::new(&normalize_query(&query));
        let found: Vec<Ranked> = self
            .candidates
            .iter()
            .enumerate()
            .skip(self.fixed)
            .filter(|(_, candidate)| include(candidate))
            .map(|(index, candidate)| Ranked {
                index,
                positions: pattern
                    .find(&candidate.label)
                    .map(|found| found.positions)
                    .unwrap_or_default(),
            })
            .collect();
        self.matches.extend(found);
        // The branch picker starts on the branch the window is on; every other scope on its
        // first row, so ↵ after ⌘K never switches to the branch already shown.
        let on_branches = self.mode == Mode::Picker(Scope::Branches) && query.is_empty();
        self.selected = self
            .matches
            .iter()
            .position(|ranked| {
                on_branches && matches!(self.rows[ranked.index], Row::Branch { current: true, .. })
            })
            .unwrap_or(0);
        self.scroll_to_selected(cx);
        cx.notify();
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.matches.is_empty() {
            return;
        }
        self.selected = index.min(self.matches.len() - 1);
        self.scroll_to_selected(cx);
        cx.notify();
    }

    /// Brings the highlighted row into view, by its place among the list's items, with its
    /// group's label when it is the group's first row.
    fn scroll_to_selected(&mut self, cx: &App) {
        let layout = self.layout(cx);
        let item = layout
            .iter()
            .position(|shown| matches!(shown, Shown::Row { at, .. } if *at == self.selected))
            .unwrap_or(self.selected);
        let labelled = item
            .checked_sub(1)
            .is_some_and(|above| matches!(layout.get(above), Some(Shown::Label { .. })));
        self.scroll
            .scroll_to_item_with_offset(item, ScrollStrategy::Nearest, labelled as usize);
    }

    /// Whether node rows are still to come for the text, in a scope that shows them.
    fn searching_shown(&self) -> bool {
        self.searching && self.mode.scope().is_some_and(Scope::searches_nodes)
    }

    /// The matches that are results; "More in <Type>…" and a failed type's Retry are ways
    /// on, not results.
    fn result_count(&self) -> usize {
        self.matches
            .iter()
            .filter(|ranked| !self.rows[ranked.index].is_way_on())
            .count()
    }

    /// The list's items. With nothing typed the rows fall in groups, as `rank` orders them: the
    /// rows run most recently, then each kind; each group is an inset panel under its name,
    /// named only when there are two groups or more (one alone is the scope the tab names).
    /// With text typed the matches are one panel, ranked, under their count; no count of none
    /// while nodes are still to come.
    fn layout(&self, cx: &App) -> Vec<Shown> {
        let typed = !self.query.read(cx).is_empty(cx);
        let mut runs: Vec<(SharedString, std::ops::Range<usize>)> = Vec::new();
        if typed {
            if !self.matches.is_empty() {
                runs.push((SharedString::default(), 0..self.matches.len()));
            }
        } else {
            let recent = recent::keys(cx);
            let view = self
                .graphs
                .as_ref()
                .map_or(graphs::View::Graphs, |graphs| graphs.view);
            let graphs_tab = self.mode == Mode::Picker(Scope::Graphs);
            for (at, ranked) in self.matches.iter().enumerate() {
                let candidate = &self.candidates[ranked.index];
                let title: SharedString = match &self.rows[ranked.index] {
                    // A cluster is listed under its organization, an offered graph under its
                    // source.
                    Row::Graph(row) if let Some(title) = row.title(view, graphs_tab, cx) => title,
                    _ if recent.contains(&candidate.key) => "Recent".into(),
                    _ => heading(candidate.group).into(),
                };
                match runs.last_mut() {
                    Some((last, range)) if *last == title => range.end = at + 1,
                    _ => runs.push((title, at..at + 1)),
                }
            }
        }
        let mut shown = Vec::new();
        let results = self.result_count();
        if typed && !(self.searching_shown() && results == 0) && !self.matches.is_empty() {
            shown.push(Shown::Label {
                text: format!("{results} {}", self.mode.noun(results)).into(),
                count: true,
            });
        }
        let named = !typed && runs.len() > 1;
        for (title, range) in runs {
            if named {
                shown.push(Shown::Label {
                    text: title,
                    count: false,
                });
            }
            let last = range.end - 1;
            shown.extend(range.clone().map(|at| Shown::Row {
                at,
                edge: InsetEdge::of(at == range.start, at == last),
            }));
        }
        shown
    }

    fn select_next(&mut self, _: &menu::SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        if !self.matches.is_empty() {
            self.select((self.selected + 1) % self.matches.len(), cx);
        }
    }

    fn select_previous(
        &mut self,
        _: &menu::SelectPrevious,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.matches.is_empty() {
            let len = self.matches.len();
            self.select((self.selected + len - 1) % len, cx);
        }
    }

    fn select_first(&mut self, _: &menu::SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        self.select(0, cx);
    }

    fn select_last(&mut self, _: &menu::SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        self.select(self.matches.len().saturating_sub(1), cx);
    }

    fn cancel(&mut self, _: &menu::Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirm_field(window, cx) {
            return;
        }
        self.run_selected(false, window, cx);
    }

    /// ⌘ Enter: as Enter, and a thing's tab is kept rather than the preview.
    fn secondary_confirm(
        &mut self,
        _: &menu::SecondaryConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_selected(true, window, cx);
    }

    /// Dismisses the palette, gives focus back to where the person was, then runs the row's
    /// action there.
    fn run_selected(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ranked) = self.matches.get(self.selected) else {
            cx.emit(DismissEvent);
            return;
        };
        let row = &self.rows[ranked.index];
        match row {
            Row::MoreIn { type_name } => {
                let type_name = type_name.clone();
                self.show_more(type_name, cx);
                return;
            }
            Row::Retry { type_name, .. } => {
                let type_name = type_name.clone();
                self.retry_type(type_name, cx);
                return;
            }
            Row::Graph(row) => {
                let row = (**row).clone();
                self.run_graph_row(row, keep, window, cx);
                return;
            }
            _ => {}
        }
        let action = row.action(keep);
        let branch = match row {
            Row::Branch { name, .. } => Some(name.clone()),
            _ => None,
        };
        let tab = match row {
            Row::Tab { id, .. } => Some(*id),
            _ => None,
        };
        if row.remembered() {
            recent::record(&self.candidates[ranked.index].key, cx);
        }
        self.give_back_focus(window, cx);
        cx.emit(DismissEvent);
        if let Some(action) = action {
            window.dispatch_action(action, cx);
        }
        if let (Some(branch), Some(session)) = (branch, &self.session) {
            session.update(cx, |session, cx| session.set_branch(branch, cx));
        }
        if let Some(id) = tab {
            self.workspace
                .update(cx, |workspace, cx| {
                    workspace.activate_item_by_id(id, window, cx)
                })
                .ok();
        }
    }

    fn render_rows(
        &mut self,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        range
            .filter_map(|item| match self.shown.get(item)?.clone() {
                Shown::Label { text, count } => Some(
                    studio_ui::ds::inset_label(text, ROW_HEIGHT)
                        .when(count, |label| {
                            label.debug_selector(|| "palette-count".into())
                        })
                        .into_any_element(),
                ),
                Shown::Row { at, edge } => self.render_row(at, edge, cx),
            })
            .collect()
    }

    /// The match at `ix` as a row of its group's inset panel: its tile, its label with the
    /// letters that matched, and at its end its keys as caps or what it is, muted.
    fn render_row(
        &mut self,
        ix: usize,
        edge: InsetEdge,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ranked = self.matches.get(ix)?;
        let candidate = &self.candidates[ranked.index];
        let row = &self.rows[ranked.index];
        // A click runs the row clicked, by its key: rows that came in since this frame was
        // drawn (nodes found, saved queries) can have moved it.
        let key = candidate.key.clone();
        // A graph's row names the graph first, and where it lives after it, muted: the label
        // matched as one text, its letters marked in the name.
        let label: AnyElement = match (row, candidate.label.split_once(" · ")) {
            (Row::Graph(_), Some((name, place))) => {
                let positions = ranked
                    .positions
                    .iter()
                    .copied()
                    .filter(|at| *at < name.len())
                    .collect();
                h_flex()
                    .min_w_0()
                    .gap(px(space::MD))
                    .child(HighlightedLabel::new(name.to_owned(), positions).truncate())
                    .child(studio_ui::ds::text::meta(place.to_owned()).truncate())
                    .into_any_element()
            }
            _ => HighlightedLabel::new(candidate.label.clone(), ranked.positions.clone())
                .truncate()
                .into_any_element(),
        };
        let muted = |text: String| studio_ui::ds::text::muted(text).into_any_element();
        let end: AnyElement = match row {
            Row::Action { action, .. } => match &self.previous_focus {
                Some(focus) => KeyCaps::for_action_in(action.as_ref(), focus).into_any_element(),
                None => KeyCaps::for_action(action.as_ref()).into_any_element(),
            },
            Row::Type { kind, count, .. } => muted(match count {
                Some(count) => format!("{kind} · {count} rows"),
                None => (*kind).to_owned(),
            }),
            Row::Node {
                type_name,
                matched: Some((property, _)),
                ..
            } => muted(format!("{type_name} · {property}")),
            Row::Node { type_name, .. } => muted(type_name.clone()),
            Row::Branch { current, .. } => muted(if *current {
                "current".into()
            } else {
                String::new()
            }),
            Row::Tab { .. } => muted("open tab".into()),
            Row::Saved { .. } => muted("saved".into()),
            Row::View {
                query: Some(query), ..
            } => muted(format!("view · {query}")),
            Row::View { type_name, .. } => muted(format!("view · {type_name}")),
            Row::Stored { mutation, .. } => muted(if *mutation {
                "action · changes data".into()
            } else {
                "question".into()
            }),
            Row::MoreIn { .. } => muted(format!("up to {NODES_EXPANDED}")),
            Row::Retry { .. } => muted("Retry".into()),
            Row::Graph(row) => match row.end() {
                (mark, true) => studio_ui::ds::tag(mark, cx).into_any_element(),
                (words, false) => muted(words),
            },
        };
        let icon_tile = |glyph| studio_ui::ds::icon_tile(glyph, cx);
        // A type's colour is data, so it stays, as its dot in the tile: the row names the type
        // already, where a lettered mark would name it again.
        let tints = self
            .session
            .as_ref()
            .map(|session| session.read(cx).type_tints().clone())
            .unwrap_or_default();
        let type_tile = |type_name: &str| {
            studio_ui::ds::tile(cx).child(studio_ui::ds::type_dot(type_name, &tints))
        };
        let start = match row {
            Row::Type { kind, .. } if *kind == "edge" => icon_tile(IconName::ArrowRight),
            Row::Type { .. } => type_tile(&candidate.label),
            Row::Node { type_name, .. } => type_tile(type_name),
            Row::Branch { current, .. } => icon_tile(if *current {
                IconName::Check
            } else {
                IconName::GitBranch
            }),
            Row::Tab { .. } | Row::Saved { .. } => icon_tile(IconName::Code),
            Row::View { query: Some(_), .. } => icon_tile(IconName::Server),
            Row::View { .. } => icon_tile(IconName::Table),
            Row::Stored { .. } => icon_tile(IconName::Server),
            Row::MoreIn { .. } => icon_tile(IconName::MagnifyingGlass),
            Row::Retry { .. } => icon_tile(IconName::Warning),
            Row::Action { .. } => icon_tile(command_icon(&candidate.key)),
            Row::Graph(row) => icon_tile(row.icon()),
        };
        // A graph's row has a menu (Pin, Rename, Copy address, Hide): from a right click, from
        // this button, shown on the highlighted row and while the pointer is over a row, or
        // from the keyboard (`OpenGraphMenu`).
        let has_menu = matches!(row, Row::Graph(graph) if graph.subject().is_some());
        let group = SharedString::from(format!("graph-row-{ix}"));
        let selected = ix == self.selected;
        let menu_key = key.clone();
        let open_menu =
            move |this: &mut Self, position, window: &mut Window, cx: &mut Context<Self>| {
                let at = this
                    .matches
                    .iter()
                    .position(|ranked| this.candidates[ranked.index].key == menu_key);
                if let Some(at) = at {
                    this.selected = at;
                    this.open_graph_menu(position, window, cx);
                }
            };
        let (on_button, on_right) = (open_menu.clone(), open_menu);
        let end = h_flex()
            .gap(px(space::XS))
            .items_center()
            .child(end)
            .when(has_menu, |end| {
                let button = studio_ui::ds::cell_action(("graph-menu", ix), IconName::Ellipsis)
                    .tip(studio_ui::ds::tooltip_for_action_in(
                        "Graph menu",
                        &OpenGraphMenu,
                        &self.query.focus_handle(cx),
                    ))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        on_button(this, event.position(), window, cx)
                    }));
                let slot = div().debug_selector(move || format!("graph-menu-{ix}"));
                end.child(if selected {
                    slot.child(button)
                } else {
                    slot.visible_on_hover(group.clone()).child(button)
                })
            });
        let bounds = self.row_bounds.clone();
        Some(
            studio_ui::ds::inset_slice(edge, ROW_HEIGHT, cx)
                .group(group)
                .debug_selector(move || format!("graph-row-{ix}"))
                .when(has_menu, |row| {
                    row.on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            on_right(this, event.position, window, cx)
                        }),
                    )
                })
                .when(has_menu && selected, |row| {
                    row.child(
                        gpui::canvas(move |at, _, _| bounds.set(Some(at)), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                })
                .child(
                    MenuRow::new(ix)
                        .height(ROW_HEIGHT)
                        .radius(radii(cx).inset_row())
                        .inset((ROW_HEIGHT - size::ICON_TILE) / 2.)
                        .toggle_state(ix == self.selected)
                        .start_slot(start)
                        .child(
                            h_flex()
                                .w_full()
                                .gap(px(space::MD))
                                .justify_between()
                                .child(label)
                                .child(div().flex_none().child(end)),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let at = this
                                .matches
                                .iter()
                                .position(|ranked| this.candidates[ranked.index].key == key);
                            if let Some(at) = at {
                                this.selected = at;
                                this.run_selected(false, window, cx);
                            }
                        })),
                )
                .into_any_element(),
        )
    }

    fn selected_description(&self) -> Option<SharedString> {
        let ranked = self.matches.get(self.selected)?;
        match &self.rows[ranked.index] {
            Row::Action { description, .. } => description.map(|d| SharedString::new(d.trim())),
            Row::Type { kind, .. } => Some(format!("Open this {kind} type's table.").into()),
            Row::Node {
                matched: Some((property, text)),
                ..
            } => Some(
                format!(
                    "Matched {property}: {text}. Show this node in the inspector and the tree."
                )
                .into(),
            ),
            Row::Node { .. } => Some("Show this node in the inspector and the tree.".into()),
            Row::Branch {
                name,
                current: true,
            } => Some(format!("This window is on {name}.").into()),
            Row::Branch { name, .. } => {
                Some(format!("Read and edit on {name} in this window.").into())
            }
            Row::Tab { first_line, .. } if !first_line.is_empty() => {
                Some(format!("Go to this tab: {first_line}").into())
            }
            Row::Tab { .. } => Some("Go to this tab.".into()),
            Row::Saved { .. } => Some("Open this saved query in a tab.".into()),
            Row::View {
                query: Some(query), ..
            } => Some(format!("Open view: the stored query {query} with its values.").into()),
            Row::View { type_name, .. } => {
                Some(format!("Open view: its filters, order and columns of {type_name}.").into())
            }
            Row::Stored {
                name,
                mutation,
                description,
                ..
            } => {
                let what = match (mutation, description) {
                    (true, Some(description)) => format!(
                        "{description} Changes data: it asks which branch before it writes."
                    ),
                    (true, None) => {
                        "Changes data: it asks which branch before it writes.".to_owned()
                    }
                    (false, Some(description)) => format!("{description} Shows its answer."),
                    (false, None) => "Shows its answer.".to_owned(),
                };
                Some(format!("{what} Stored query {name}.").into())
            }
            Row::MoreIn { type_name } => Some(
                format!(
                    "Show up to {NODES_EXPANDED} {type_name} nodes for “{}”, the best first.",
                    self.nodes_for
                )
                .into(),
            ),
            Row::Retry { type_name, error } => Some(
                format!("{type_name} could not be searched: {error} Retry searches it again.")
                    .into(),
            ),
            // A graph's panel says it.
            Row::Graph(_) => None,
        }
    }
}

/// Rows for the actions available where the person is. The key sheet keeps only those with a
/// binding there.
fn add_action_rows(
    mode: Mode,
    focus: Option<&FocusHandle>,
    window: &mut Window,
    cx: &mut Context<CommandPalette>,
    rows: &mut Vec<Row>,
    candidates: &mut Vec<Candidate>,
) {
    let documentation = cx.action_documentation();
    for action in window.available_actions(cx) {
        let name = action.name();
        // The registry says what the palette lists (spec 055): not the palette's own toggle, a
        // menu's keys or Zed's own workspace's actions, and an app-wide action, available
        // everywhere, only while the condition its entry declares holds.
        if registry::palette(name) == Palette::Internal
            || !registry::is_available(action.as_ref(), cx)
        {
            continue;
        }
        if mode == Mode::Keys {
            let binding = match focus {
                Some(focus) => {
                    window.highest_precedence_binding_for_action_in(action.as_ref(), focus)
                }
                None => window.highest_precedence_binding_for_action(action.as_ref()),
            };
            if binding.is_none() {
                continue;
            }
        }
        candidates.push(Candidate {
            label: humanize_action_name(name),
            key: name.to_owned(),
            group: if name.starts_with("studio") {
                Group::Studio
            } else {
                Group::Other
            },
            also: String::new(),
        });
        rows.push(Row::Action {
            description: documentation.get(name).copied(),
            action,
        });
    }
}

/// Rows for the session's branches, the current one marked.
fn add_branch_rows(
    session: &Entity<GraphSession>,
    cx: &mut Context<CommandPalette>,
    rows: &mut Vec<Row>,
    candidates: &mut Vec<Candidate>,
) {
    let session = session.read(cx);
    let Loadable::Loaded(branches) = &session.branches else {
        return;
    };
    for name in branches {
        candidates.push(Candidate {
            label: name.clone(),
            key: format!("branch:{name}"),
            group: Group::Branch,
            also: String::new(),
        });
        rows.push(Row::Branch {
            current: *name == session.branch,
            name: name.clone(),
        });
    }
}

/// Rows for the graph's stored queries, when opening one is available where the person is.
fn add_stored_rows(
    session: &Entity<GraphSession>,
    window: &mut Window,
    cx: &mut Context<CommandPalette>,
    rows: &mut Vec<Row>,
    candidates: &mut Vec<Candidate>,
) {
    let open = |name: &str| OpenStoredQuery {
        name: name.to_owned(),
        view: None,
        preview: false,
        run: false,
        node: None,
        at_commit: None,
    };
    if !window.is_action_available(&open(""), cx) {
        return;
    }
    let session = session.read(cx);
    let Loadable::Loaded(queries) = &session.stored_queries else {
        return;
    };
    for query in queries.iter() {
        // Found by what it is called in words, then by its technical name and what the graph
        // says it is for (spec 060).
        let also = [
            Some(query.name.as_str()),
            query.description.as_deref(),
            query.instruction.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
        candidates.push(Candidate {
            label: query.title(),
            key: format!("stored-query:{}", query.name),
            group: Group::Query,
            also,
        });
        // A person who picks a read asked for its answer, wherever its tab opens; a write only
        // opens, and asks which branch before it changes anything.
        let run = !query.mutation;
        rows.push(Row::Stored {
            action: {
                let open = open(&query.name);
                Opens::new(move |keep| {
                    Box::new(OpenStoredQuery {
                        preview: !keep,
                        run,
                        ..open.clone()
                    })
                })
            },
            name: query.name.clone(),
            mutation: query.mutation,
            description: query.description.clone(),
        });
    }
}

/// The node types a search reads, every one but those known to hold no rows, in the order
/// their equally good matches are listed: those a property names (a name is what a person
/// types) before those found by id alone; each in schema order.
fn search_order(schema: &SchemaModel, count: impl Fn(&str) -> Option<i64>) -> Vec<String> {
    let mut types: Vec<_> = schema
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| count(&node.name) != Some(0))
        .map(|(at, node)| {
            let named = node
                .label_property()
                .is_some_and(|label| Some(label) != node.key.as_deref());
            ((!named, at), node.name.clone())
        })
        .collect();
    types.sort();
    types.into_iter().map(|(_, name)| name).collect()
}

/// Quick-open rows for the session's node and edge types, when opening a type is available
/// where the person is (constitution VIII).
/// The graph's saved views, by name (spec 024).
fn add_view_rows(
    session: &Entity<GraphSession>,
    window: &Window,
    cx: &App,
    rows: &mut Vec<Row>,
    candidates: &mut Vec<Candidate>,
) {
    // Choosing a view in the palette asks for its answer, in whichever tab it opens.
    let open = |id: String| OpenSavedView {
        id,
        preview: false,
        run: true,
    };
    if !window.is_action_available(&open(String::new()), cx) {
        return;
    }
    let graph = session.read(cx).overrides_key();
    let Some(settings) = cx.try_global::<studio_settings::StudioSettings>() else {
        return;
    };
    for view in settings.graph_views(&graph) {
        candidates.push(Candidate {
            label: view.name.clone(),
            key: format!("view:{}", view.key()),
            group: Group::View,
            also: String::new(),
        });
        rows.push(Row::View {
            action: {
                let open = open(view.key());
                Opens::new(move |keep| {
                    Box::new(OpenSavedView {
                        preview: !keep,
                        ..open.clone()
                    })
                })
            },
            type_name: view.type_name.clone(),
            query: view.query.as_ref().map(|query| query.label()),
        });
    }
}

fn add_type_rows(
    session: &Entity<GraphSession>,
    window: &mut Window,
    cx: &mut Context<CommandPalette>,
    rows: &mut Vec<Row>,
    candidates: &mut Vec<Candidate>,
) {
    let session = session.read(cx);
    let Some(schema) = session.schema_model() else {
        return;
    };
    let types = schema
        .nodes
        .iter()
        .map(|n| (n.name.clone(), "node", graph_store::EntityKind::Node))
        .chain(
            schema
                .edges
                .iter()
                .map(|e| (e.name.clone(), "edge", graph_store::EntityKind::Edge)),
        );
    let open = |type_name: String| OpenType {
        type_name,
        at_commit: None,
        filter_id: None,
        via: None,
        preview: false,
        filters: None,
        separate: false,
    };
    // Whether a type opens where the person is does not depend on which type it is.
    if !window.is_action_available(&open(String::new()), cx) {
        return;
    }
    for (name, kind, entity) in types {
        let action = open(name.clone());
        candidates.push(Candidate {
            label: name.clone(),
            key: format!("type:{name}"),
            group: match entity {
                graph_store::EntityKind::Node => Group::NodeType,
                graph_store::EntityKind::Edge => Group::EdgeType,
            },
            also: String::new(),
        });
        rows.push(Row::Type {
            count: session.count_of(entity, &name),
            action: Opens::new(move |keep| {
                Box::new(OpenType {
                    preview: !keep,
                    ..action.clone()
                })
            }),
            kind,
        });
    }
}

impl Render for CommandPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let count = self.matches.len();
        // Only a scope that shows nodes waits on them.
        let searching = self.searching_shown();
        self.shown = self.layout(cx);
        let items = self.shown.len();
        let list = if count == 0 {
            studio_ui::ds::inset_panel(cx)
                .h(px(ROW_HEIGHT * 2.))
                .items_center()
                .justify_center()
                .child(studio_ui::ds::text::muted(
                    self.mode
                        .empty(!self.query.read(cx).is_empty(cx), searching),
                ))
                .into_any_element()
        } else {
            // The first row of a panel draws its padding above itself: into the list's own
            // padding when no label leads the list.
            let top = match self.shown.first() {
                Some(Shown::Row { .. }) => LIST_PAD,
                _ => 0.,
            };
            uniform_list(
                "command-palette-rows",
                items,
                cx.processor(|this, range, _window, cx| this.render_rows(range, cx)),
            )
            .track_scroll(&self.scroll)
            .h(px(ROW_HEIGHT * items.min(VISIBLE_ROWS) as f32
                + top
                + LIST_PAD))
            .pt(px(top))
            .pb(px(LIST_PAD))
            .into_any_element()
        };
        // The selected row's panel under the list, one for every scope: a graph's (what fixes
        // it, its name and removal), or what any other row does.
        let panel = self.render_graph_panel(window, cx).or_else(|| {
            self.selected_description().map(|description| {
                studio_ui::ds::inset_panel(cx)
                    .child(
                        div()
                            .px(px(studio_ui::ds::space::CONTROL_INSET))
                            .py(px(studio_ui::ds::space::XS))
                            .child(studio_ui::ds::text::meta(description)),
                    )
                    .into_any_element()
            })
        });
        let focus = self.query.focus_handle(cx);
        // The scope tabs, as text tabs; each carries its ⌘ number in the tooltip.
        let tabs = self.mode.scope().map(|current| {
            let mut tabs = studio_ui::ds::segmented(cx);
            for (index, scope) in Scope::TABS.into_iter().enumerate() {
                let focus = focus.clone();
                tabs = tabs.child(
                    studio_ui::ds::segment(
                        ("palette-scope", index),
                        scope.title(),
                        scope == current,
                        cx,
                    )
                    .tip_fn(move |_, cx| {
                        studio_ui::ds::tooltip_for_action_in_view(
                            scope.title(),
                            &ShowScope { index },
                            &focus,
                            cx,
                        )
                    })
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.set_scope(scope, window, cx)),
                    ),
                );
            }
            h_flex().child(tabs)
        });
        // The keys that work here, as caps on the tray: the list's,
        let hint = |action: &dyn Action, label: &'static str| {
            studio_ui::ds::key_hint(action, label, &focus, cx).raised()
        };
        // ↵'s hint says what it does here: the Graphs scope's depends on the row and the
        // panel's field ([`Self::enter_says`]).
        let (enter, new_window) = if self.mode == Mode::Picker(Scope::Graphs) {
            self.enter_says(window, cx)
                .map_or((None, false), |(says, opens)| (Some(says), opens))
        } else {
            (Some("Select"), false)
        };
        // With no row there is nothing to move to or run.
        let rows = !self.matches.is_empty();
        let enter = enter.filter(|_| rows);
        let hints = studio_ui::ds::key_hints()
            .when(rows, |hints| {
                hints.child(hint(&menu::SelectPrevious, "Navigate").and(&menu::SelectNext, &focus))
            })
            .when_some(enter, |hints, says| hints.child(hint(&menu::Confirm, says)))
            .when(new_window, |hints| {
                hints.child(hint(&menu::SecondaryConfirm, "New window"))
            })
            .child(hint(&menu::Cancel, "Close"));
        v_flex()
            .key_context("CommandPalette Picker")
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::select_first))
            .on_action(cx.listener(Self::select_last))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::secondary_confirm))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::show_scope))
            .on_action(cx.listener(Self::next_scope))
            .on_action(cx.listener(Self::previous_scope))
            .on_action(cx.listener(Self::toggle_pinned_graph))
            .on_action(cx.listener(Self::open_graph_menu_action))
            .on_action(cx.listener(Self::go_to))
            .on_action(cx.listener(Self::switch_branch))
            // The reference palette, on Tower's corners: a grey tray holding white inset
            // panels, the search in one and each group of results in its own under its name,
            // the scope tabs between them, and the keys along the foot.
            .w(px(size::PALETTE_WIDTH))
            .max_w_full()
            .p(px(space::XS))
            .gap(px(space::XS))
            .rounded(px(radii(cx).modal))
            .bg(surface::tray(cx))
            .border_1()
            .border_color(surface::floating_border(cx))
            .shadow(elevation::floating(cx))
            .child(
                studio_ui::ds::inset_panel(cx).child(
                    h_flex()
                        .h(px(size::CONTROL))
                        .px(px(space::SM))
                        .gap(px(space::MD))
                        .child(studio_ui::ds::icon::lead(IconName::MagnifyingGlass))
                        .child(div().flex_1().child(self.query.clone()))
                        .when(searching, |row| {
                            row.child(
                                div()
                                    .id("palette-searching")
                                    .debug_selector(|| "palette-searching".into())
                                    .child(studio_ui::ds::spinner())
                                    .tip(studio_ui::ds::tooltip("Searching nodes on the server")),
                            )
                        }),
                ),
            )
            .children(tabs)
            .child(list)
            .children(panel)
            .child(
                h_flex()
                    .px(px(space::SM))
                    .py(px(space::SM))
                    .justify_end()
                    .child(hints),
            )
            .children(
                self.graph_menu
                    .as_ref()
                    .map(|(menu, position, _)| studio_ui::ds::menu_at(menu.clone(), *position)),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use gpui::{TestAppContext, VisualTestContext};
    use graph_store::{Connection, ConnectionRegistry, ServerEntry, ServerSource};
    use http_client::{AsyncBody, FakeHttpClient, Response};
    use serde_json::json;

    use super::*;

    struct Host {
        focus: FocusHandle,
        palette: Option<Entity<CommandPalette>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            // Where the person was: opening a stored query and a type are available there, as
            // in the workspace.
            div()
                .size_full()
                .track_focus(&self.focus)
                .on_action(|_: &OpenStoredQuery, _, _| {})
                .on_action(|_: &OpenType, _, _| {})
                .on_action(|_: &OpenSavedView, _, _| {})
                .children(self.palette.clone())
        }
    }

    const PEOPLE: &str = "node Person {\n  slug: String @key\n  name: String\n}\n";

    /// What a fake server answers the n-th node search with, given the request: its rows, and
    /// how long it takes.
    type Find = Box<dyn Fn(usize, &Value) -> (Value, Duration) + Send + Sync>;

    /// A name index's rows (`builder::node_index`): each node's id and name.
    fn index_rows(nodes: &[(&str, &str)]) -> Value {
        Value::Array(
            nodes
                .iter()
                .map(|(id, name)| json!({"id": id, "p0": name}))
                .collect(),
        )
    }

    /// The node type a node search's request reads.
    fn searched_type(asked: &Value) -> String {
        asked["query"]
            .as_str()
            .and_then(|text| text.split("$n: ").nth(1))
            .and_then(|rest| rest.split_whitespace().next())
            .unwrap_or_default()
            .to_owned()
    }

    /// The node searches a fake server was sent. Until `on`, every query answers at once with
    /// no rows: the session's own reads of its head.
    #[derive(Default)]
    struct Searches {
        on: AtomicBool,
        sent: AtomicUsize,
    }

    /// A server serving `schema`, with `catalog` as its stored queries, answering each node
    /// search as `find` says.
    fn served(
        schema: &str,
        catalog: Value,
        find: Find,
        cx: &mut TestAppContext,
    ) -> (Entity<GraphSession>, Arc<Searches>) {
        let schema: Arc<str> = schema.into();
        let searches = Arc::new(Searches::default());
        let (find, executor, counted) = (Arc::new(find), cx.executor(), searches.clone());
        let http = FakeHttpClient::create(move |request| {
            let (schema, catalog, find) = (schema.clone(), catalog.clone(), find.clone());
            let (executor, searches) = (executor.clone(), counted.clone());
            async move {
                let path = request.uri().path().to_owned();
                let body = if path.ends_with("/schema") {
                    json!({ "schema_source": &*schema })
                } else if path.ends_with("/queries") {
                    json!({ "queries": catalog })
                } else if path.ends_with("/query") {
                    let asked: Value = {
                        use futures::AsyncReadExt as _;
                        let mut bytes = Vec::new();
                        let mut body = request.into_body();
                        body.read_to_end(&mut bytes).await.ok();
                        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
                    };
                    let searching = asked["name"].as_str().is_some_and(|name| {
                        name.starts_with("studio_find") || name == "studio_search_index"
                    });
                    let rows = if searches.on.load(Ordering::SeqCst) && searching {
                        let n = searches.sent.fetch_add(1, Ordering::SeqCst);
                        let (rows, takes) = (find.as_ref())(n, &asked);
                        executor.timer(takes).await;
                        if rows.get("refused").is_some() {
                            return Ok(Response::builder()
                                .status(503)
                                .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                                .body(AsyncBody::from(
                                    r#"{"error":"upstream timeout","code":"internal","disposition":{"effects":"none","action":"retry"}}"#,
                                ))
                                .unwrap());
                        }
                        rows
                    } else {
                        json!([])
                    };
                    json!({
                        "query_name": "studio_find",
                        "target": {"branch": "main", "snapshot": null},
                        "row_count": rows.as_array().map_or(0, Vec::len),
                        "columns": ["id", "label"],
                        "rows": rows,
                        "graph_commit_id": "c1",
                    })
                } else {
                    json!({ "branches": ["feature", "main"] })
                };
                Ok(Response::builder()
                    .status(200)
                    .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                    .body(AsyncBody::from(body.to_string()))
                    .unwrap())
            }
        });
        let server = ServerEntry {
            name: "dev".into(),
            url: "http://127.0.0.1:8787".into(),
            source: ServerSource::Environment,
            cluster: None,
            known_graphs: Vec::new(),
        };
        let connection = cx.new(|_| Connection::new(server, Some("t".into()), http).unwrap());
        let session =
            cx.new(|cx| GraphSession::new(connection, "knowledge".into(), "main".into(), cx));
        (session, searches)
    }

    /// A server whose graph has people: Ada.
    fn session(cx: &mut TestAppContext) -> Entity<GraphSession> {
        let ada = index_rows(&[("ada", "Ada Lovelace")]);
        let find: Find = Box::new(move |_, _| (ada.clone(), Duration::ZERO));
        let (session, searches) = served(PEOPLE, json!([]), find, cx);
        searches.on.store(true, Ordering::SeqCst);
        session
    }

    /// A palette in `scope` over `session`, made in a window already drawn, as the workspace
    /// makes it: it reads what the focused element offers.
    fn palette(
        scope: Scope,
        session: Entity<GraphSession>,
        cx: &mut TestAppContext,
    ) -> (Entity<CommandPalette>, &mut VisualTestContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        cx.run_until_parked();
        let (host, cx): (_, &mut VisualTestContext) = cx.add_window_view(|_, cx| Host {
            focus: cx.focus_handle(),
            palette: None,
        });
        cx.run_until_parked();
        let palette = host.update_in(cx, |host, window, cx| {
            window.focus(&host.focus, cx);
            let palette = cx.new(|cx| {
                CommandPalette::new(
                    Mode::Picker(scope),
                    Some(session),
                    WeakEntity::new_invalid(),
                    Vec::new(),
                    SavedQueries::default(),
                    window,
                    cx,
                )
            });
            host.palette = Some(palette.clone());
            cx.notify();
            palette
        });
        cx.run_until_parked();
        (palette, cx)
    }

    fn type_text(palette: &Entity<CommandPalette>, text: &str, cx: &mut VisualTestContext) {
        palette.update_in(cx, |palette, window, cx| {
            palette
                .query
                .update(cx, |query, cx| query.set_text(text, window, cx))
        });
        cx.run_until_parked();
    }

    /// The keys of the rows listed, in order.
    fn listed(palette: &Entity<CommandPalette>, cx: &mut VisualTestContext) -> Vec<String> {
        palette.read_with(cx, |palette, _| {
            palette
                .matches
                .iter()
                .map(|ranked| palette.candidates[ranked.index].key.clone())
                .collect()
        })
    }

    /// From the keystroke until the server answers, the palette says it is looking for
    /// nodes: a turning circle in the field, and "Searching nodes…" rather than "No node
    /// matches" while nothing has come back.
    #[gpui::test]
    async fn the_palette_shows_it_is_searching_nodes(cx: &mut TestAppContext) {
        let session = session(cx);
        let (palette, cx) = palette(Scope::Nodes, session, cx);
        type_text(&palette, "Ad", cx);
        palette.read_with(cx, |palette, _| {
            assert!(palette.searching);
            assert!(palette.matches.is_empty());
            assert_eq!(palette.mode.empty(true, true), "Searching nodes…");
        });
        assert!(cx.debug_bounds("palette-searching").is_some(), "no spinner");
        assert!(
            cx.debug_bounds("palette-count").is_none(),
            "a count of none"
        );

        cx.executor().advance_clock(NODE_SEARCH_DELAY);
        cx.run_until_parked();
        palette.read_with(cx, |palette, _| {
            assert!(!palette.searching);
            assert_eq!(palette.matches.len(), 1, "Ada was found");
        });
        assert!(cx.debug_bounds("palette-searching").is_none());
        assert!(cx.debug_bounds("palette-count").is_some());

        // Nodes that come in after the person moved keep the row they moved to, and are added
        // below the rows shown.
        palette.update(cx, |palette, cx| {
            let found = |ids: &[&str]| -> Result<TypeHits, SharedString> {
                Ok(TypeHits {
                    hits: ids
                        .iter()
                        .map(|id| NodeHit {
                            id: (*id).to_owned(),
                            label: Some(format!("Ada {id}")),
                            matched: None,
                            rank: MatchRank::Prefix,
                        })
                        .collect(),
                    more: false,
                    held: true,
                })
            };
            palette.nodes.clear();
            palette
                .arrived
                .push(("Person".into(), found(&["p1", "p2"])));
            palette.land(cx);
            let p2 = palette
                .matches
                .iter()
                .position(|ranked| palette.candidates[ranked.index].key == "node:Person:p2")
                .unwrap();
            palette.select(p2, cx);
            palette
                .arrived
                .push(("Person".into(), found(&["p0", "p1", "p2"])));
            palette.land(cx);
            assert_eq!(palette.selected_key().as_deref(), Some("node:Person:p2"));
            // So do saved queries that are listed later.
            palette.add_saved(vec!["/queries/people.gq".to_owned()], cx);
            assert_eq!(palette.selected_key().as_deref(), Some("node:Person:p2"));
        });
        assert_eq!(
            listed(&palette, cx),
            ["node:Person:p1", "node:Person:p2", "node:Person:p0"]
        );

        // Text typed in a scope without nodes is looked up on going back to one with them.
        palette.update_in(cx, |palette, window, cx| {
            palette.set_scope(Scope::Commands, window, cx);
            palette
                .query
                .update(cx, |query, cx| query.set_text("Bo", window, cx));
        });
        cx.run_until_parked();
        palette.update_in(cx, |palette, window, cx| {
            assert!(!palette.searching);
            palette.set_scope(Scope::Nodes, window, cx);
            assert!(palette.searching, "the node rows were found for other text");
        });
    }

    const THREE_TYPES: &str = "node Person {\n  slug: String @key\n  name: String\n}\n\
        node Company {\n  slug: String @key\n  name: String\n}\n\
        node Topic {\n  slug: String @key\n  title: String\n}\n";

    /// Each type's rows show as it answers, whichever answers first, and rows shown keep their
    /// place as later types come in. The server answers the first search sent last.
    #[gpui::test]
    async fn node_types_show_as_they_answer_and_keep_their_place(cx: &mut TestAppContext) {
        let find: Find = Box::new(|n, _| {
            let rows = index_rows(&[(&format!("n{n}"), &format!("Ada {n}"))]);
            (rows, Duration::from_millis(100 * (3 - n as u64)))
        });
        let (session, searches) = served(THREE_TYPES, json!([]), find, cx);
        let (palette, cx) = palette(Scope::Nodes, session.clone(), cx);
        searches.on.store(true, Ordering::SeqCst);
        type_text(&palette, "Ad", cx);
        cx.executor().advance_clock(NODE_SEARCH_DELAY);
        cx.run_until_parked();
        assert_eq!(searches.sent.load(Ordering::SeqCst), 3);

        let node = |key: &String| key.rsplit(':').next().unwrap_or_default().to_owned();
        let mut shown = Vec::new();
        for answered in ["n2", "n1", "n0"] {
            assert!(palette.read_with(cx, |palette, _| palette.searching));
            cx.executor()
                .advance_clock(Duration::from_millis(100) + LANDING_DELAY);
            cx.run_until_parked();
            shown.push(answered.to_owned());
            let listed: Vec<String> = listed(&palette, cx).iter().map(node).collect();
            assert_eq!(listed, shown, "the rows shown stay where they were");
        }
        assert!(!palette.read_with(cx, |palette, _| palette.searching));
    }

    /// New text joins the name indexes being read for the old: no read is sent again, and only
    /// the new text's matches show once they are in.
    #[gpui::test]
    async fn new_text_joins_the_indexes_being_read(cx: &mut TestAppContext) {
        let find: Find = Box::new(|n, _| {
            let rows = index_rows(&[(&format!("n{n}"), &format!("Ada {n}")), ("g", "Grace")]);
            (rows, Duration::from_secs(1))
        });
        let (session, searches) = served(THREE_TYPES, json!([]), find, cx);
        let (palette, cx) = palette(Scope::Nodes, session.clone(), cx);
        searches.on.store(true, Ordering::SeqCst);
        type_text(&palette, "Gr", cx);
        cx.executor().advance_clock(NODE_SEARCH_DELAY);
        cx.run_until_parked();
        assert_eq!(searches.sent.load(Ordering::SeqCst), 3);

        type_text(&palette, "Ada", cx);
        cx.executor().advance_clock(NODE_SEARCH_DELAY);
        cx.run_until_parked();
        assert_eq!(
            searches.sent.load(Ordering::SeqCst),
            3,
            "joined, not sent again"
        );
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        let listed = listed(&palette, cx);
        assert_eq!(listed.len(), 3, "only the new text's answers: {listed:?}");
        assert!(listed.iter().all(|key| !key.ends_with(":g")));
    }

    const TWELVE_TYPES: usize = 12;

    /// Every type is searched, without asking: each type's name index is read once, and every
    /// text after is matched in memory without a read (spec 031, the request budget).
    #[gpui::test]
    async fn every_type_is_searched_and_its_index_read_once(cx: &mut TestAppContext) {
        let mut schema = String::new();
        for n in 0..2 {
            schema.push_str(&format!("node Code{n} {{\n  slug: String @key\n}}\n"));
        }
        for n in 0..TWELVE_TYPES - 2 {
            schema.push_str(&format!(
                "node Named{n} {{\n  slug: String @key\n  name: String\n}}\n"
            ));
        }
        let find: Find = Box::new(|_, asked| {
            assert_eq!(asked["name"], "studio_search_index", "only index reads");
            let ty = searched_type(asked);
            let rows = index_rows(&[(&format!("{ty}-1"), &format!("Ada of {ty}"))]);
            (rows, Duration::ZERO)
        });
        let (session, searches) = served(&schema, json!([]), find, cx);
        let (palette, cx) = palette(Scope::Nodes, session, cx);
        searches.on.store(true, Ordering::SeqCst);
        type_text(&palette, "ada", cx);
        cx.executor().advance_clock(NODE_SEARCH_DELAY);
        cx.run_until_parked();
        assert_eq!(searches.sent.load(Ordering::SeqCst), TWELVE_TYPES);
        // The ten named types matched by name, the two others by id.
        assert_eq!(listed(&palette, cx).len(), TWELVE_TYPES - 2);
        assert!(
            !listed(&palette, cx)
                .iter()
                .any(|key| key.starts_with(MORE_IN))
        );

        for text in ["ada of", "ADA OF NAMED1", "code0"] {
            type_text(&palette, text, cx);
            cx.executor().advance_clock(NODE_SEARCH_DELAY);
            cx.run_until_parked();
        }
        assert_eq!(
            searches.sent.load(Ordering::SeqCst),
            TWELVE_TYPES,
            "no read after"
        );
        assert_eq!(listed(&palette, cx), ["node:Code0:Code0-1"]);
    }

    /// The best matches lead, whatever type they are of: an exact name before a prefix, a
    /// shorter name before a longer whichever type each is of, and a prefix before a match
    /// inside a word; ids sort nothing.
    #[gpui::test]
    async fn the_best_matches_lead_across_types(cx: &mut TestAppContext) {
        let find: Find = Box::new(|_, asked| {
            let rows = match searched_type(asked).as_str() {
                "Person" => index_rows(&[("a-1", "Acme Analytics"), ("a-2", "Acme Bank")]),
                "Company" => index_rows(&[("z-9", "ACME")]),
                _ => index_rows(&[("t-1", "Diacmetics"), ("t-2", "Acme Co")]),
            };
            (rows, Duration::ZERO)
        });
        let (session, searches) = served(THREE_TYPES, json!([]), find, cx);
        let (palette, cx) = palette(Scope::Nodes, session, cx);
        searches.on.store(true, Ordering::SeqCst);
        type_text(&palette, "acme", cx);
        cx.executor().advance_clock(NODE_SEARCH_DELAY);
        cx.run_until_parked();
        assert_eq!(
            listed(&palette, cx),
            [
                "node:Company:z-9",
                "node:Topic:t-2",
                "node:Person:a-2",
                "node:Person:a-1",
                "node:Topic:t-1"
            ]
        );
    }

    /// A type with more matches than it shows offers "More in <Type>…", which shows up to
    /// `NODES_EXPANDED` of them without a read and leaves the palette open.
    #[gpui::test]
    async fn more_in_a_type_shows_more_of_its_matches(cx: &mut TestAppContext) {
        let find: Find = Box::new(|_, asked| {
            let rows = match searched_type(asked).as_str() {
                "Person" => Value::Array(
                    (0..40)
                        .map(|n| json!({"id": format!("p{n:02}"), "p0": format!("Ada {n}")}))
                        .collect(),
                ),
                _ => json!([]),
            };
            (rows, Duration::ZERO)
        });
        let (session, searches) = served(THREE_TYPES, json!([]), find, cx);
        let (palette, cx) = palette(Scope::Nodes, session, cx);
        searches.on.store(true, Ordering::SeqCst);
        type_text(&palette, "ada", cx);
        cx.executor().advance_clock(NODE_SEARCH_DELAY);
        cx.run_until_parked();
        let more = format!("{MORE_IN}Person");
        let shown = listed(&palette, cx);
        assert_eq!(shown.len(), NODES_PER_TYPE + 1, "{shown:?}");
        assert_eq!(shown.last(), Some(&more));
        palette.read_with(cx, |palette, _| {
            assert_eq!(palette.result_count(), NODES_PER_TYPE)
        });
        let sent = searches.sent.load(Ordering::SeqCst);

        let dismissed = Rc::new(Cell::new(false));
        let _dismissed = cx.update(|_, cx| {
            let dismissed = dismissed.clone();
            cx.subscribe(&palette, move |_, _: &DismissEvent, _| dismissed.set(true))
        });
        palette.update_in(cx, |palette, window, cx| {
            let at = palette
                .matches
                .iter()
                .position(|ranked| palette.candidates[ranked.index].key == more)
                .unwrap();
            palette.select(at, cx);
            palette.run_selected(false, window, cx);
        });
        cx.run_until_parked();
        assert!(!dismissed.get(), "the palette stays open");
        assert_eq!(
            searches.sent.load(Ordering::SeqCst),
            sent,
            "matched in memory"
        );
        let shown = listed(&palette, cx);
        assert_eq!(shown.len(), NODES_EXPANDED, "{shown:?}");
        assert!(!shown.contains(&more));
        // The rows shown first kept their place.
        assert_eq!(shown[0], "node:Person:p00");
    }

    /// With the list full (twelve types, five each), "More in <Type>…" still shows that type's
    /// 25, and the highlight moves to the first of them: ↵ then opens a node.
    #[gpui::test]
    async fn more_in_a_type_shows_more_when_the_list_is_full(cx: &mut TestAppContext) {
        let mut schema = String::new();
        for n in 0..TWELVE_TYPES {
            schema.push_str(&format!(
                "node Named{n:02} {{\n  slug: String @key\n  name: String\n}}\n"
            ));
        }
        let find: Find = Box::new(|_, asked| {
            let ty = searched_type(asked);
            let rows = Value::Array(
                (0..40)
                    .map(|n| json!({"id": format!("{ty}-{n:02}"), "p0": format!("Ada {n}")}))
                    .collect(),
            );
            (rows, Duration::ZERO)
        });
        let (session, searches) = served(&schema, json!([]), find, cx);
        let (palette, cx) = palette(Scope::Nodes, session, cx);
        searches.on.store(true, Ordering::SeqCst);
        type_text(&palette, "ada", cx);
        cx.executor().advance_clock(NODE_SEARCH_DELAY);
        cx.run_until_parked();
        let results = |cx: &mut VisualTestContext| palette.read_with(cx, |p, _| p.result_count());
        assert_eq!(results(cx), NODES_SHOWN, "the list is full");
        let more = format!("{MORE_IN}Named03");
        palette.update_in(cx, |palette, window, cx| {
            let at = palette
                .matches
                .iter()
                .position(|ranked| palette.candidates[ranked.index].key == more)
                .unwrap();
            palette.select(at, cx);
            palette.run_selected(false, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(results(cx), NODES_SHOWN + NODES_EXPANDED - NODES_PER_TYPE);
        palette.read_with(cx, |palette, _| {
            assert_eq!(
                palette.selected_key().as_deref(),
                Some("node:Named03:Named03-05"),
                "on the first row it brought"
            );
        });
    }

    /// A type whose search fails shows as failed, with Retry, and never as "No node matches";
    /// Retry searches it again, a read.
    #[gpui::test]
    async fn a_failed_type_shows_with_retry(cx: &mut TestAppContext) {
        let fail = Arc::new(AtomicBool::new(true));
        let failing = fail.clone();
        let find: Find = Box::new(move |_, asked| {
            let rows = match searched_type(asked).as_str() {
                "Company" if failing.load(Ordering::SeqCst) => json!({"refused": true}),
                "Company" => index_rows(&[("bluequill.example", "BlueQuill")]),
                _ => json!([]),
            };
            (rows, Duration::ZERO)
        });
        let (session, searches) = served(THREE_TYPES, json!([]), find, cx);
        let (palette, cx) = palette(Scope::Nodes, session, cx);
        searches.on.store(true, Ordering::SeqCst);
        type_text(&palette, "bluequill", cx);
        cx.executor().advance_clock(NODE_SEARCH_DELAY);
        cx.run_until_parked();
        let retry = format!("{RETRY}Company");
        assert_eq!(listed(&palette, cx), std::slice::from_ref(&retry));
        palette.read_with(cx, |palette, _| {
            assert_eq!(palette.result_count(), 0);
            assert_eq!(palette.selected_key().as_deref(), Some(retry.as_str()));
            let description = palette.selected_description().unwrap();
            assert!(
                description.starts_with("Company could not be searched"),
                "{description}"
            );
        });
        assert!(
            cx.debug_bounds("palette-count").is_some(),
            "rows, not an empty state"
        );

        fail.store(false, Ordering::SeqCst);
        let sent = searches.sent.load(Ordering::SeqCst);
        palette.update_in(cx, |palette, window, cx| {
            palette.run_selected(false, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(searches.sent.load(Ordering::SeqCst), sent + 1, "read again");
        assert_eq!(listed(&palette, cx), ["node:Company:bluequill.example"]);
    }

    /// The answers of every type land together, in one draw, however many types answer; and
    /// moving through the rows draws the palette once a key (`docs/drawing.md`).
    #[gpui::test]
    async fn answers_land_in_one_draw_whatever_the_types(cx: &mut TestAppContext) {
        let mut schema = String::new();
        for n in 0..TWELVE_TYPES {
            schema.push_str(&format!(
                "node Named{n} {{\n  slug: String @key\n  name: String\n}}\n"
            ));
        }
        let find: Find = Box::new(|_, asked| {
            let ty = searched_type(asked);
            let rows = index_rows(&[(&format!("{ty}-1"), "Ada"), (&format!("{ty}-2"), "Adam")]);
            (rows, Duration::ZERO)
        });
        let (session, searches) = served(&schema, json!([]), find, cx);
        let (palette, cx) = palette(Scope::Nodes, session, cx);
        searches.on.store(true, Ordering::SeqCst);
        let landings = |cx: &mut VisualTestContext| palette.read_with(cx, |p, _| p.landings);
        for text in ["ad", "ada"] {
            let before = landings(cx);
            type_text(&palette, text, cx);
            cx.executor().advance_clock(NODE_SEARCH_DELAY);
            cx.run_until_parked();
            assert_eq!(
                landings(cx) - before,
                1,
                "{text}: twelve types, one landing"
            );
        }
        assert_eq!(listed(&palette, cx).len(), 2 * TWELVE_TYPES);
        assert!(!palette.read_with(cx, |palette, _| palette.searching));

        let renders = |cx: &mut VisualTestContext| palette.read_with(cx, |p, _| p.renders);
        let before = renders(cx);
        for _ in 0..3 {
            palette.update_in(cx, |palette, window, cx| {
                palette.select_next(&menu::SelectNext, window, cx)
            });
            cx.run_until_parked();
        }
        assert_eq!(renders(cx) - before, 3, "one draw a key");
    }

    #[test]
    fn named_types_are_searched_first_and_empty_ones_not_at_all() {
        let schema = SchemaModel::parse(
            "node Code {\n  slug: String @key\n}\n\
             node Empty {\n  slug: String @key\n  name: String\n}\n\
             node Person {\n  slug: String @key\n  name: String\n}\n\
             node Note {\n  slug: String @key\n  title: String\n}\n",
        )
        .unwrap();
        let count = |name: &str| (name == "Empty").then_some(0);
        // The schema model lists types by name.
        assert_eq!(search_order(&schema, count), ["Note", "Person", "Code"]);
    }

    /// The graph's saved views are listed in the Types scope, each opening its tab (spec 024).
    #[gpui::test]
    async fn saved_views_are_listed_with_the_types(cx: &mut TestAppContext) {
        let session = session(cx);
        cx.run_until_parked();
        let graph = session.read_with(cx, |session, _| session.overrides_key());
        cx.update(|cx| {
            let mut settings = studio_settings::StudioSettings::default();
            settings.save_view(
                &graph,
                studio_settings::SavedView {
                    id: "v1".into(),
                    name: "Founders".into(),
                    type_name: "Person".into(),
                    ..Default::default()
                },
            );
            cx.set_global(settings);
        });
        let (palette, cx) = palette(Scope::Types, session, cx);
        assert_eq!(listed(&palette, cx), ["type:Person", "view:v1"]);
        palette.read_with(cx, |palette, _| {
            let Row::View {
                action, type_name, ..
            } = &palette.rows[palette.matches[1].index]
            else {
                panic!("a view's row");
            };
            assert_eq!(type_name, "Person");
            assert_eq!(
                action.open(true).as_any().downcast_ref::<OpenSavedView>(),
                Some(&OpenSavedView {
                    id: "v1".into(),
                    preview: false,
                    run: true,
                })
            );
        });
    }

    /// The Queries scope lists the graph's stored queries, each runnable from the keyboard. The
    /// graph reads its catalog when the first palette asks for it, not as it opens.
    #[gpui::test]
    async fn stored_queries_are_listed_in_the_queries_scope(cx: &mut TestAppContext) {
        let catalog = json!([
            {"name": "people_titled", "description": "People with a title"},
            {"name": "set_title", "mutation": true},
        ]);
        let find: Find = Box::new(|_, _| (json!([]), Duration::ZERO));
        let (session, _) = served(PEOPLE, catalog, find, cx);
        cx.run_until_parked();
        session.read_with(cx, |session, _| {
            assert!(matches!(session.stored_queries, Loadable::NotLoaded))
        });
        let (palette, cx) = palette(Scope::Queries, session, cx);
        assert_eq!(
            listed(&palette, cx),
            ["stored-query:people_titled", "stored-query:set_title"]
        );
        palette.read_with(cx, |palette, _| {
            let Row::Stored { action, .. } = &palette.rows[palette.matches[0].index] else {
                panic!("a stored query's row");
            };
            assert_eq!(
                action.open(true).as_any().downcast_ref::<OpenStoredQuery>(),
                Some(&OpenStoredQuery {
                    name: "people_titled".into(),
                    view: None,
                    preview: false,
                    // Choosing a read asks for its answer; a write never runs by being opened.
                    run: true,
                    node: None,
                    at_commit: None,
                })
            );
            assert_eq!(
                palette.selected_description().as_deref(),
                Some("People with a title Shows its answer. Stored query people_titled.")
            );
            let Row::Stored { action, .. } = &palette.rows[palette.matches[1].index] else {
                panic!("a stored query's row");
            };
            let open = action.open(true);
            let open = open.as_any().downcast_ref::<OpenStoredQuery>().unwrap();
            assert!(!open.run, "a write opens and asks; it does not run");
        });
    }

    /// Spec 060: a stored query is found by its name in words, its technical name and what the
    /// graph says it is for; a match in the label ranks first; a write is said to change data.
    #[gpui::test]
    async fn stored_queries_are_found_by_title_name_and_description(cx: &mut TestAppContext) {
        let catalog = json!([
            {"name": "outstanding_tasks", "description": "Tasks nobody has finished"},
            {"name": "close_task", "mutation": true, "description": "Mark one task done"},
            {"name": "people_titled"},
        ]);
        let find: Find = Box::new(|_, _| (json!([]), Duration::ZERO));
        let (session, _) = served(PEOPLE, catalog, find, cx);
        let (palette, cx) = palette(Scope::Queries, session, cx);
        let search = |text: &str, cx: &mut VisualTestContext| {
            let text = text.to_owned();
            palette.update_in(cx, |palette, window, cx| {
                palette
                    .query
                    .update(cx, |query, cx| query.set_text(text, window, cx))
            });
            cx.run_until_parked();
            listed(&palette, cx)
        };
        assert_eq!(
            search("outstanding tasks", cx),
            ["stored-query:outstanding_tasks"]
        );
        assert_eq!(search("finished", cx), ["stored-query:outstanding_tasks"]);
        assert_eq!(search("close_task", cx), ["stored-query:close_task"]);
        assert_eq!(
            search("task", cx),
            ["stored-query:close_task", "stored-query:outstanding_tasks"],
            "a word in the label ranks above one only the description holds"
        );
        palette.read_with(cx, |palette, _| {
            let titles: Vec<_> = palette
                .matches
                .iter()
                .map(|ranked| palette.candidates[ranked.index].label.clone())
                .collect();
            assert_eq!(titles, ["Close task", "Outstanding tasks"]);
            assert_eq!(
                palette.selected_description().as_deref(),
                Some(
                    "Mark one task done Changes data: it asks which branch before it writes. \
                     Stored query close_task."
                )
            );
        });
    }

    /// With nothing typed the rows fall in groups, each its own inset panel under its name: the
    /// rows run most recently, then each kind, as `rank` orders them, and a group's first and
    /// last rows close its panel. With text typed the matches are one panel under their count.
    #[gpui::test]
    async fn rows_are_grouped_by_kind_until_text_is_typed(cx: &mut TestAppContext) {
        let session = session(cx);
        let (palette, cx) = palette(Scope::All, session, cx);
        cx.update(|_, cx| recent::record("type:Person", cx));
        palette.update(cx, |palette, cx| palette.update_matches(cx));
        let layout =
            |cx: &mut VisualTestContext| palette.update(cx, |palette, cx| palette.layout(cx));
        let shown = layout(cx);
        let labels: Vec<&str> = shown
            .iter()
            .filter_map(|shown| match shown {
                Shown::Label { text, count: false } => Some(text.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(labels, ["Recent", "Branches"], "{shown:?}");
        // Each label is followed by its group's panel: a first row, then its last.
        for (at, item) in shown.iter().enumerate() {
            if let Shown::Label { .. } = item {
                assert!(matches!(
                    shown.get(at + 1),
                    Some(Shown::Row {
                        edge: InsetEdge::First | InsetEdge::Only,
                        ..
                    })
                ));
                if at > 0 {
                    assert!(matches!(
                        shown[at - 1],
                        Shown::Row {
                            edge: InsetEdge::Last | InsetEdge::Only,
                            ..
                        }
                    ));
                }
            }
        }
        let rows = shown
            .iter()
            .filter(|shown| matches!(shown, Shown::Row { .. }))
            .count();
        assert_eq!(
            rows,
            palette.read_with(cx, |palette, _| palette.matches.len())
        );

        type_text(&palette, "mai", cx);
        let shown = layout(cx);
        assert!(
            matches!(shown.first(), Some(Shown::Label { count: true, .. })),
            "{shown:?}"
        );
        assert!(
            shown[1..]
                .iter()
                .all(|shown| matches!(shown, Shown::Row { .. }))
        );
    }

    /// ⌘⇧B opens on the branch the window is on; ⌘K, and every other scope, on its first row,
    /// so ↵ straight after ⌘K never switches to the branch already shown.
    #[gpui::test]
    async fn only_the_branch_picker_starts_on_the_current_branch(cx: &mut TestAppContext) {
        let session = session(cx);
        let (palette, cx) = palette(Scope::All, session, cx);
        let selected = |cx: &mut VisualTestContext| {
            palette.read_with(cx, |palette, _| (palette.selected, palette.selected_key()))
        };
        assert!(listed(&palette, cx).contains(&"branch:main".to_owned()));
        assert_eq!(selected(cx), (0, Some("type:Person".to_owned())));

        palette.update_in(cx, |palette, window, cx| {
            palette.set_scope(Scope::Branches, window, cx)
        });
        assert_eq!(listed(&palette, cx), ["branch:feature", "branch:main"]);
        assert_eq!(selected(cx), (1, Some("branch:main".to_owned())));

        palette.update_in(cx, |palette, window, cx| {
            palette.set_scope(Scope::All, window, cx)
        });
        assert_eq!(selected(cx).0, 0);
    }

    /// Opening a found node leaves the recent list alone: nothing ranks a node by it, so a
    /// remembered node would only push out the rows that are ranked. A type opened is
    /// remembered.
    #[gpui::test]
    async fn a_found_node_opened_is_not_remembered(cx: &mut TestAppContext) {
        let session = session(cx);
        let (palette, cx) = palette(Scope::Nodes, session, cx);
        type_text(&palette, "Ad", cx);
        cx.executor().advance_clock(NODE_SEARCH_DELAY);
        cx.run_until_parked();
        assert_eq!(listed(&palette, cx), ["node:Person:ada"]);
        palette.update_in(cx, |palette, window, cx| {
            palette.run_selected(false, window, cx)
        });
        cx.run_until_parked();
        assert!(cx.update(|_, cx| recent::keys(cx)).is_empty());

        palette.update_in(cx, |palette, window, cx| {
            palette.set_scope(Scope::Types, window, cx);
            palette
                .query
                .update(cx, |query, cx| query.set_text("", window, cx));
        });
        cx.run_until_parked();
        assert_eq!(listed(&palette, cx), ["type:Person"]);
        palette.update_in(cx, |palette, window, cx| {
            palette.run_selected(false, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| recent::keys(cx)), ["type:Person"]);
    }

    /// ⌘P and ⌘⇧B in an open picker change its scope and keep the text. The palette handles
    /// them, so they never reach the workspace, whose toggle would close it.
    #[gpui::test]
    async fn go_to_and_switch_branch_in_the_picker_keep_the_text(cx: &mut TestAppContext) {
        let session = session(cx);
        let (palette, cx) = palette(Scope::All, session, cx);
        let reached = Rc::new(Cell::new(0));
        cx.update(|_, cx| {
            let go_to = reached.clone();
            cx.on_action(move |_: &GoTo, _| go_to.set(go_to.get() + 1));
            let switch = reached.clone();
            cx.on_action(move |_: &SwitchBranch, _| switch.set(switch.get() + 1));
        });
        palette.update_in(cx, |palette, window, cx| {
            window.focus(&palette.query.focus_handle(cx), cx)
        });
        type_text(&palette, "mai", cx);
        let state = |cx: &mut VisualTestContext| {
            palette.read_with(cx, |palette, cx| {
                (palette.mode, palette.query.read(cx).text(cx))
            })
        };

        cx.dispatch_action(GoTo);
        cx.run_until_parked();
        assert_eq!(state(cx), (Mode::Picker(Scope::Nodes), "mai".to_owned()));
        cx.dispatch_action(SwitchBranch);
        cx.run_until_parked();
        assert_eq!(state(cx), (Mode::Picker(Scope::Branches), "mai".to_owned()));
        assert_eq!(listed(&palette, cx), ["branch:main"]);
        assert_eq!(reached.get(), 0, "the workspace was not asked");
    }

    /// The registry's `palette` leaves out the rows that cannot work in Studio (spec 055); the
    /// whole app's actions are checked in `crates/studio/tests/registry.rs`.
    #[test]
    fn rows_that_cannot_work_in_studio_are_hidden() {
        let internal = |name| registry::palette(name) == Palette::Internal;
        assert!(internal("studio::ToggleCommandPalette"));
        assert!(internal("menu::SelectNext"));
        assert!(internal("workspace::NewFile"));
        assert!(!internal("studio_query::Run"));
        assert!(!internal("editor::SelectAll"));
    }

    /// One graph as a server lists it.
    fn graph_info(id: &str) -> Value {
        json!({
            "graph_id": id,
            "uri": format!("s3://g/{id}"),
            "state": "ready",
            "read_available": true,
            "write_available": true,
            "action": "none"
        })
    }

    /// A registry over a server at `https://server.test` that lists `knowledge` and `notes`, with
    /// `knowledge` in the list, and that server's connection: what the Graphs scope opens on.
    /// `token` is what the server asks of a request: none, or a 401 to every one without it.
    fn listed_server(token: bool, cx: &mut TestAppContext) -> Entity<Connection> {
        listed_server_with(
            token,
            graph_store::operator_file::OperatorFile::default(),
            cx,
        )
    }

    /// [`listed_server`] with the operator file's `operator`.
    fn listed_server_with(
        token: bool,
        operator: graph_store::operator_file::OperatorFile,
        cx: &mut TestAppContext,
    ) -> Entity<Connection> {
        let http = FakeHttpClient::create(move |request| {
            let path = request.uri().path().to_owned();
            let sent = request.headers().contains_key("authorization");
            async move {
                let (status, body) = if path.ends_with("/healthz") {
                    (
                        200,
                        json!({"status": "ok", "version": "0.14.0", "internal_schema_version": 16})
                            .to_string(),
                    )
                } else if token && !sent {
                    (
                        401,
                        json!({"error": "unauthorized", "code": "unauthorized"}).to_string(),
                    )
                } else if path.ends_with("/graphs") {
                    (
                        200,
                        json!({"graphs": [graph_info("knowledge"), graph_info("notes")]})
                            .to_string(),
                    )
                } else {
                    (
                        404,
                        json!({"error": "not found", "code": "not_found"}).to_string(),
                    )
                };
                Ok(Response::builder()
                    .status(status)
                    .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                    .body(AsyncBody::from(body))
                    .unwrap())
            }
        });
        let address = graph_store::graph_list::Address::server("https://server.test", "knowledge")
            .expect("a server's address");
        let mut list = graph_store::graph_list::GraphList::new();
        list.add(graph_store::graph_list::Entry::new(
            address.clone(),
            graph_store::graph_list::Origin::Manual,
        ));
        let connection = cx.update(|cx| {
            let registry = ConnectionRegistry::init_with_for_tests(
                http,
                Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                list,
                operator,
                cx,
            );
            registry.update(cx, |registry, cx| {
                let connection = registry
                    .connection_for(&address, cx)
                    .expect("the listed server's connection");
                connection.update(cx, |c, cx| c.connect(cx));
                connection
            })
        });
        cx.run_until_parked();
        connection
    }

    /// Graphs is one list: the list's graph and the server's other graph, each by where it lives,
    /// and one way to Connections. An address typed in Graphs is carried there.
    #[gpui::test]
    async fn graphs_is_one_list_of_what_is_known_and_what_is_offered(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        assert_eq!(
            listed(&palette, cx),
            vec![
                "graph:server:https://server.test/knowledge",
                "offer:server:https://server.test/notes",
                "show:connections"
            ]
        );
        let labels = palette.read_with(cx, |palette, _| {
            palette
                .matches
                .iter()
                .map(|ranked| palette.candidates[ranked.index].label.clone())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            labels,
            [
                "knowledge · server.test",
                "notes · server.test",
                "Connections…"
            ]
        );
        // A graph offered is not a step apart from one listed: both are titled by where they
        // live, and ↵ opens either.
        let titles = palette.read_with(cx, |palette, cx| {
            palette
                .rows
                .iter()
                .filter_map(|row| match row {
                    Row::Graph(row) => row.title(graphs::View::Graphs, true, cx),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(titles, ["server.test", "server.test"]);
        palette.update_in(cx, |palette, window, cx| {
            palette.show_view(graphs::View::Connections, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            listed(&palette, cx),
            vec!["show:graphs", "local-graph"],
            "a healthy server has nothing to connect"
        );
        palette.update_in(cx, |palette, window, cx| {
            palette.show_view(graphs::View::Graphs, window, cx)
        });
        type_text(&palette, "https://graphs.example.com", cx);
        assert_eq!(listed(&palette, cx), vec!["show:connections"]);
        palette.update_in(cx, |palette, window, cx| {
            palette.run_selected(false, window, cx)
        });
        let text = palette.read_with(cx, |palette, cx| palette.query.read(cx).text(cx));
        assert_eq!(
            text, "https://graphs.example.com",
            "the address goes to Connections"
        );
        assert_eq!(
            listed(&palette, cx).first().map(String::as_str),
            Some("add-address")
        );
    }

    /// Graphs lists the graphs Studio's environment server serves, which are in no list, and ↵
    /// opens one without adding it (spec 053, rule 6): a Studio started on the server's `blank`
    /// offered no way to its `schemaonly`.
    #[gpui::test]
    async fn graphs_lists_the_environment_servers_graphs_and_adds_none(cx: &mut TestAppContext) {
        let http = FakeHttpClient::create(move |request| {
            let path = request.uri().path().to_owned();
            async move {
                let (status, body) = if path.ends_with("/healthz") {
                    let health =
                        json!({"status": "ok", "version": "0.14.0", "internal_schema_version": 16});
                    (200, health.to_string())
                } else if path.ends_with("/graphs") {
                    let graphs = [graph_info("blank"), graph_info("schemaonly")];
                    (200, json!({ "graphs": graphs }).to_string())
                } else {
                    (
                        404,
                        json!({"error": "not found", "code": "not_found"}).to_string(),
                    )
                };
                Ok(Response::builder()
                    .status(status)
                    .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                    .body(AsyncBody::from(body))
                    .unwrap())
            }
        });
        cx.update(|cx| {
            let registry = ConnectionRegistry::init_with_for_tests(
                http,
                Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                graph_store::graph_list::GraphList::new(),
                graph_store::operator_file::OperatorFile::default(),
                cx,
            );
            registry.update(cx, |registry, cx| {
                let connection =
                    registry.add_server_for_tests("environment", "https://env.test", None, cx);
                connection.update(cx, |c, cx| c.connect(cx));
            });
        });
        cx.run_until_parked();
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        let rows = listed(&palette, cx);
        for graph in ["blank", "schemaonly"] {
            let key = format!("graph:server:https://env.test/{graph}");
            assert!(rows.contains(&key), "{key} in {rows:?}");
        }
        type_text(&palette, "schemaonly", cx);
        let served = palette.read_with(cx, |palette, _| {
            matches!(
                palette.selected_graph_row(),
                Some(graphs::GraphRow::Served { address, .. }) if address.graph == "schemaonly"
            )
        });
        assert!(served, "the environment's graph is selected, to open");
        // Its menu has Copy address and no Hide, Pin or Rename: it is the session's, so a
        // hiding kept for it would outlive it.
        let at = palette.read_with(cx, |palette, _| palette.selected);
        menu_pick(&palette, at, 1, cx);
        assert!(
            cx.update(|_, cx| graph_prefs::hidden(cx)).is_empty(),
            "the last entry is not Hide"
        );
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        let address = graph_store::graph_list::Address::server("https://env.test", "schemaonly");
        assert_eq!(
            copied,
            address.map(|a| a.copy_text()),
            "the menu's last entry copies"
        );
        palette.update_in(cx, |palette, window, cx| {
            palette.run_selected(false, window, cx)
        });
        cx.run_until_parked();
        let entries = cx.update(|_, cx| ConnectionRegistry::global(cx).read(cx).entries().len());
        assert_eq!(entries, 0, "nothing is added to the list");
    }

    /// A server that asks for a token before it lists its graphs is a row of Connections, under
    /// its source, marked so; its panel holds the token field and Connect, as a listed graph's
    /// does. The list of graphs says only that Connections has something to look at.
    #[gpui::test]
    async fn connections_lists_a_server_that_asks_for_a_token(cx: &mut TestAppContext) {
        listed_server(true, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        let label = palette.read_with(cx, |palette, _| {
            let last = palette.matches.last().expect("rows");
            palette.candidates[last.index].label.clone()
        });
        assert_eq!(label, "Connections… · 1 to look at");
        palette.update_in(cx, |palette, window, cx| {
            palette.show_view(graphs::View::Connections, window, cx)
        });
        cx.run_until_parked();
        let rows = listed(&palette, cx);
        let at = rows
            .iter()
            .position(|key| key == "server:https://server.test")
            .unwrap_or_else(|| panic!("the server's row: {rows:?}"));
        palette.update_in(cx, |palette, _, cx| palette.select(at, cx));
        let mark = palette.read_with(cx, |palette, _| match palette.selected_graph_row() {
            Some(graphs::GraphRow::Server { failure, .. }) => {
                Some(graphs::Need::Failure(failure.clone()).mark())
            }
            _ => None,
        });
        assert_eq!(mark, Some("Needs a token"));
        assert!(
            cx.debug_bounds("palette-graph-panel").is_some(),
            "its panel is drawn"
        );
    }

    /// ↵ on a graph offered opens it, and keeps it in the list: no step of adding comes first.
    #[gpui::test]
    async fn an_offered_graph_is_opened_and_kept(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        type_text(&palette, "notes", cx);
        assert_eq!(
            listed(&palette, cx).first().map(String::as_str),
            Some("offer:server:https://server.test/notes")
        );
        palette.update_in(cx, |palette, window, cx| {
            palette.run_selected(false, window, cx)
        });
        cx.run_until_parked();
        let listed = cx.update(|_, cx| {
            ConnectionRegistry::global(cx).read(cx).lists(
                &graph_store::graph_list::Address::server("https://server.test", "notes").unwrap(),
            )
        });
        assert!(listed, "the graph offered joins the list");
    }

    /// ↵ on a listed graph reaches the window's handlers when what had the keyboard before the
    /// palette is no longer drawn: a graph's sign-in page gone once signed in, say. Before, the
    /// palette gave the keyboard back to it and dispatched from there, and the graph did not
    /// open.
    #[gpui::test]
    async fn a_graph_opens_when_where_the_palette_came_from_is_gone(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let session = session(cx);
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        let heard = Rc::new(Cell::new(0));
        let palette = workspace.update_in(cx, |workspace, window, cx| {
            let counted = heard.clone();
            workspace.register_action(
                move |_, _: &studio_actions::workspace::OpenListedGraph, _, _| {
                    counted.set(counted.get() + 1)
                },
            );
            // Focus on a view no frame draws, as a page replaced while the palette was open.
            let gone = cx.focus_handle();
            window.focus(&gone, cx);
            let weak = cx.entity().downgrade();
            cx.new(|cx| {
                CommandPalette::new(
                    Mode::Picker(Scope::Graphs),
                    Some(session),
                    weak,
                    Vec::new(),
                    SavedQueries::default(),
                    window,
                    cx,
                )
            })
        });
        cx.run_until_parked();
        assert_eq!(
            listed(&palette, cx).first().map(String::as_str),
            Some("graph:server:https://server.test/knowledge")
        );
        palette.update_in(cx, |palette, window, cx| {
            palette.run_selected(false, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(heard.get(), 1, "the window heard the graph asked for");
    }

    /// A graph whose server asks for a token is marked so, and its panel holds the token field
    /// and Connect: never a pointer to another dialog.
    #[gpui::test]
    async fn a_graph_needing_a_token_is_marked_and_fixed_in_place(cx: &mut TestAppContext) {
        listed_server(true, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        let mark = palette.read_with(cx, |palette, _| match palette.selected_graph_row() {
            Some(graphs::GraphRow::Listed { need, .. }) => need.as_ref().map(|need| need.mark()),
            _ => None,
        });
        assert_eq!(mark, Some("Needs a token"));
        assert!(
            cx.debug_bounds("palette-graph-panel").is_some(),
            "the chosen graph's panel is drawn"
        );
    }

    /// Tab shows the next scope and ⇧Tab the previous, round the tabs.
    #[gpui::test]
    async fn tab_steps_through_the_scopes(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::All, session, cx);
        let mode = |palette: &Entity<CommandPalette>, cx: &mut VisualTestContext| {
            palette.read_with(cx, |palette, _| palette.mode)
        };
        palette.update_in(cx, |palette, window, cx| {
            palette.next_scope(&NextScope, window, cx)
        });
        assert_eq!(mode(&palette, cx), Mode::Picker(Scope::Graphs));
        palette.update_in(cx, |palette, window, cx| {
            palette.previous_scope(&PreviousScope, window, cx);
            palette.previous_scope(&PreviousScope, window, cx)
        });
        assert_eq!(mode(&palette, cx), Mode::Picker(Scope::Commands));
        palette.update_in(cx, |palette, window, cx| {
            palette.next_scope(&NextScope, window, cx)
        });
        assert_eq!(mode(&palette, cx), Mode::Picker(Scope::All));
    }

    /// Graphs is the second scope, so ⌘2 shows it and the others follow it in order.
    #[test]
    fn graphs_is_the_second_scope() {
        assert_eq!(Scope::TABS[1], Scope::Graphs);
        assert_eq!(Scope::TABS.len(), 7);
        assert!(Scope::Graphs.includes(Group::Graph));
        assert!(Scope::Graphs.includes(Group::Offer));
        assert!(Scope::Graphs.includes(Group::Way));
        assert!(Scope::All.includes(Group::Graph));
        assert!(!Scope::All.includes(Group::Cluster));
        assert!(!Scope::Types.includes(Group::Graph));
    }

    /// Connections lists each organization's clusters under its name, says why an organization
    /// shows none, and draws a cluster's panel.
    #[gpui::test]
    async fn connections_lists_clusters_and_manages_one(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let plane = cx.update(|cx| {
            ConnectionRegistry::global(cx).update(cx, |registry, cx| {
                registry.hold_cloud_for_tests("https://control.test", cx)
            })
        });
        let acme: control_client::Envelope<control_client::ClusterList> =
            serde_json::from_value(json!({
                "data": {"clusters": [{
                    "cluster_id": "01C", "name": "acme", "incarnation": "01I",
                    "canonical_root": "s3://b/c",
                    "binding": {"mode": "github", "repository": "a/g", "ref": "main"},
                    "state": "ready", "cell": {"namespace": "ns", "cluster": "cell"},
                    "created_by": "u", "created_at": "2026-11-01T00:00:00Z",
                    "data_endpoint": "https://acme.test",
                    "mcp_url": "https://acme.test/mcp",
                }]},
                "meta": {"provenance": "service_db", "assurance": "observed", "stale": false,
                         "observed_at": "2026-11-05T00:00:00Z"},
            }))
            .unwrap();
        let empty: control_client::Envelope<control_client::ClusterList> =
            serde_json::from_value(json!({
                "data": {"clusters": []},
                "meta": {"provenance": "service_db", "assurance": "observed", "stale": false,
                         "observed_at": "2026-11-05T00:00:00Z"},
            }))
            .unwrap();
        plane.update(cx, |plane, cx| {
            plane.signed_in_for_test(
                vec![
                    control_client::OrganizationSummary {
                        organization_id: "org_1".into(),
                        name: Some("Acme".into()),
                    },
                    control_client::OrganizationSummary {
                        organization_id: "org_2".into(),
                        name: Some("Quiet".into()),
                    },
                    control_client::OrganizationSummary {
                        organization_id: "org_3".into(),
                        name: Some("Refused".into()),
                    },
                ],
                vec![
                    ("org_1".into(), graph_store::Listing::Listed(acme)),
                    ("org_2".into(), graph_store::Listing::Listed(empty)),
                    (
                        "org_3".into(),
                        graph_store::Listing::Failed(control_client::ControlError::SignInRefused(
                            None,
                        )),
                    ),
                ],
                cx,
            )
        });
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        palette.update_in(cx, |palette, window, cx| {
            palette.show_view(graphs::View::Connections, window, cx)
        });
        cx.run_until_parked();
        let rows = listed(&palette, cx);
        // The picker looked into the cluster by itself, and its server does not answer here: it
        // is a connection to look at, before the clusters.
        assert_eq!(rows.len(), 6, "{rows:?}");
        assert_eq!(rows[0], "show:graphs");
        assert_eq!(rows[1], "server:https://acme.test");
        assert!(
            rows[2].starts_with("cluster:") && rows[2].ends_with("/org_1/01C"),
            "{rows:?}"
        );
        assert_eq!(rows[3], "note:Quiet:No clusters yet");
        // A read the control plane refused offers what ends it.
        assert_eq!(rows[4], "note:Refused:Refused's clusters could not be read");
        assert_eq!(
            rows[5], "local-graph",
            "a graph on this computer stays reachable"
        );
        palette.update_in(cx, |palette, _, cx| palette.select(4, cx));
        cx.run_until_parked();
        assert_eq!(
            palette.update_in(cx, |palette, window, cx| palette.enter_says(window, cx)),
            Some(("Sign in with another account", false))
        );
        palette.update_in(cx, |palette, _, cx| palette.select(3, cx));
        cx.run_until_parked();
        assert_eq!(
            palette.update_in(cx, |palette, window, cx| palette.enter_says(window, cx)),
            None,
            "a note with nothing to run runs nothing"
        );
        palette.update_in(cx, |palette, _, cx| palette.select(2, cx));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("palette-graph-panel").is_some(),
            "the cluster's panel is drawn"
        );
    }
    /// The graph rows' keys in the order listed.
    fn graph_keys(palette: &Entity<CommandPalette>, cx: &mut VisualTestContext) -> Vec<String> {
        sections(palette, cx)
            .into_iter()
            .map(|(key, _)| key)
            .collect()
    }

    /// Opens the menu of the graph row at `at` from the keyboard's action, and picks the entry
    /// `steps` below the first (0 is the first), as the keys do.
    fn menu_pick(
        palette: &Entity<CommandPalette>,
        at: usize,
        steps: usize,
        cx: &mut VisualTestContext,
    ) {
        palette.update_in(cx, |palette, _, cx| palette.select(at, cx));
        palette.update_in(cx, |palette, window, cx| {
            palette.open_graph_menu_action(&OpenGraphMenu, window, cx)
        });
        cx.run_until_parked();
        assert!(
            palette.read_with(cx, |palette, _| palette.graph_menu.is_some()),
            "the menu opened"
        );
        cx.dispatch_action(menu::SelectFirst);
        for _ in 0..steps {
            cx.dispatch_action(menu::SelectNext);
        }
        cx.dispatch_action(menu::Confirm);
        cx.run_until_parked();
    }

    /// Hide, from the menu, leaves a graph out of the list, whichever source offers it, and
    /// changes nothing else: the list, the pins and the recents hold what they held. It is shown
    /// again by its key.
    #[gpui::test]
    async fn hide_leaves_a_graph_out_and_changes_nothing_else(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        let notes =
            graph_store::graph_list::Address::server("https://server.test", "notes").unwrap();
        let knowledge =
            graph_store::graph_list::Address::server("https://server.test", "knowledge").unwrap();
        cx.update(|_, cx| {
            graph_prefs::toggle_pin(&notes.key(), cx);
            graph_prefs::record_open(&notes.key(), cx);
        });
        palette.update_in(cx, |palette, _, cx| palette.refresh_graphs(cx));
        assert_eq!(graph_keys(&palette, cx).len(), 2);
        let registry = cx.update(|_, cx| ConnectionRegistry::global(cx));
        let entries = registry.read_with(cx, |registry, _| registry.entries().to_vec());

        // The pinned, offered `notes` is first; Hide is the menu's last entry.
        menu_pick(&palette, 0, 3, cx);
        assert_eq!(
            graph_keys(&palette, cx),
            ["graph:server:https://server.test/knowledge"]
        );
        let hidden = cx.update(|_, cx| graph_prefs::hidden(cx));
        assert_eq!(hidden.len(), 1);
        assert_eq!(hidden[0].key, notes.key());
        assert_eq!(hidden[0].name, "notes");
        // Only the picker's sight changed: the list, the pin and the place in Recent stay.
        cx.update(|_, cx| {
            assert_eq!(graph_prefs::pinned(cx), [notes.key()]);
            assert_eq!(graph_prefs::recent(cx), [notes.key()]);
        });
        assert_eq!(
            registry.read_with(cx, |registry, _| registry.entries().to_vec()),
            entries
        );
        // A refresh and discovery do not bring it back, nor do a search or a changed server.
        palette.update_in(cx, |palette, _, cx| palette.refresh_graphs(cx));
        type_text(&palette, "notes", cx);
        assert!(
            !graph_keys(&palette, cx)
                .iter()
                .any(|key| key.ends_with("/notes")),
            "a search does not find it"
        );
        type_text(&palette, "", cx);
        // Shown again, it is where it was: pinned.
        cx.update(|_, cx| graph_prefs::show(&notes.key(), cx));
        palette.update_in(cx, |palette, _, cx| palette.refresh_graphs(cx));
        assert_eq!(
            sections(&palette, cx)[0],
            (
                "offer:server:https://server.test/notes".to_owned(),
                "Pinned".to_owned()
            )
        );
        assert!(graph_keys(&palette, cx).contains(&format!("graph:{}", knowledge.key())));
    }

    /// A graph the list holds is hidden the same way, and still opens by its key: hiding is the
    /// picker's, not the list's.
    #[gpui::test]
    async fn a_listed_graph_is_hidden_the_same_way(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        let registry = cx.update(|_, cx| ConnectionRegistry::global(cx));
        let knowledge =
            graph_store::graph_list::Address::server("https://server.test", "knowledge").unwrap();
        let at = graph_keys(&palette, cx)
            .iter()
            .position(|key| key.starts_with("graph:"))
            .unwrap();
        menu_pick(&palette, at, 3, cx);
        assert_eq!(
            graph_keys(&palette, cx),
            ["offer:server:https://server.test/notes"]
        );
        assert!(registry.read_with(cx, |registry, _| registry.lists(&knowledge)));
        // Hiding the other leaves no graph, and says where to find them again.
        menu_pick(&palette, 0, 3, cx);
        assert!(graph_keys(&palette, cx).is_empty());
        let said = palette.read_with(cx, |palette, _| {
            palette.graphs.as_ref().and_then(|state| state.said.clone())
        });
        assert!(
            said.is_some_and(|(words, error)| !error && words.contains("Settings › Connection")),
            "it says where to show it again"
        );
    }

    /// Pin from the menu pins, and Copy address copies the address and nothing that signs in.
    #[gpui::test]
    async fn the_menu_pins_and_copies_the_address(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        let notes =
            graph_store::graph_list::Address::server("https://server.test", "notes").unwrap();
        let at = graph_keys(&palette, cx)
            .iter()
            .position(|key| key.starts_with("offer:"))
            .unwrap();
        menu_pick(&palette, at, 0, cx);
        assert_eq!(cx.update(|_, cx| graph_prefs::pinned(cx)), [notes.key()]);
        let at = graph_keys(&palette, cx)
            .iter()
            .position(|key| key.starts_with("offer:"))
            .unwrap();
        menu_pick(&palette, at, 2, cx);
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        assert_eq!(copied, notes.copy_text());
        assert!(copied.contains("server.test") && copied.contains("notes"));
        assert!(!copied.contains("token") && !copied.contains('@'));
    }

    /// Rename, from the menu, names a graph a source only offers as well as one the list holds:
    /// the name is Studio's own, kept with the graph in the list, and the server never hears it.
    #[gpui::test]
    async fn rename_names_an_offered_graph_too(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        let notes =
            graph_store::graph_list::Address::server("https://server.test", "notes").unwrap();
        let registry = cx.update(|_, cx| ConnectionRegistry::global(cx));
        assert!(!registry.read_with(cx, |registry, _| registry.lists(&notes)));
        let at = graph_keys(&palette, cx)
            .iter()
            .position(|key| key.starts_with("offer:"))
            .unwrap();
        menu_pick(&palette, at, 1, cx);
        assert_eq!(
            palette.read_with(cx, |palette, _| palette
                .graphs
                .as_ref()
                .and_then(|state| state.naming.clone())),
            Some(notes.clone()),
            "the panel asks for the name"
        );
        palette.update_in(cx, |palette, window, cx| {
            let state = palette.graphs.as_ref().unwrap();
            state
                .label
                .update(cx, |editor, cx| editor.set_text("Field notes", window, cx));
            palette.save_name(window, cx);
        });
        cx.run_until_parked();
        let label = registry.read_with(cx, |registry, _| {
            registry.entry(&notes).and_then(|entry| entry.label.clone())
        });
        assert_eq!(label.as_deref(), Some("Field notes"));
        assert!(
            graph_keys(&palette, cx)
                .iter()
                .any(|key| key == "graph:server:https://server.test/notes"),
            "it is now a graph of the list, by its name"
        );
    }

    /// A graph's row has the menu three ways, all one menu: a right click, its ellipsis, and the
    /// keyboard's action. None of the rows of Connections has it.
    #[gpui::test]
    async fn the_menu_opens_from_a_right_click_and_the_ellipsis(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        let row = cx
            .debug_bounds("graph-row-1")
            .expect("the second graph's row is drawn");
        cx.simulate_mouse_down(
            row.center(),
            gpui::MouseButton::Right,
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        assert!(palette.read_with(cx, |palette, _| palette.graph_menu.is_some()));
        assert_eq!(
            palette.read_with(cx, |palette, _| palette.selected),
            1,
            "the right-clicked row is the one chosen"
        );
        let focused = cx.update(|window, cx| {
            palette
                .read(cx)
                .graph_menu
                .as_ref()
                .map(|(menu, _, _)| menu.focus_handle(cx).is_focused(window))
        });
        assert_eq!(focused, Some(true), "the menu has the keyboard");
        cx.dispatch_action(menu::Cancel);
        cx.run_until_parked();
        assert!(palette.read_with(cx, |palette, _| palette.graph_menu.is_none()));
        // The ellipsis of the highlighted row opens it too, and opening it does not run the row.
        let ellipsis = cx
            .debug_bounds("graph-menu-1")
            .expect("the highlighted row shows its ellipsis");
        cx.simulate_click(ellipsis.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(palette.read_with(cx, |palette, _| palette.graph_menu.is_some()));
        assert!(
            palette.read_with(cx, |palette, _| palette.graphs.is_some()),
            "the picker is still open: the click did not open the graph"
        );
        // The keyboard action opens the highlighted row's.
        cx.dispatch_action(menu::Cancel);
        cx.run_until_parked();
        assert!(
            palette.read_with(cx, |palette, _| palette.graph_menu.is_none()),
            "closed"
        );
        palette.update_in(cx, |palette, window, cx| {
            palette.open_graph_menu_action(&OpenGraphMenu, window, cx)
        });
        assert!(palette.read_with(cx, |palette, _| palette.graph_menu.is_some()));
        cx.dispatch_action(menu::Cancel);
        cx.run_until_parked();
        // Connections' rows are no graphs: no menu.
        palette.update_in(cx, |palette, window, cx| {
            palette.show_view(graphs::View::Connections, window, cx);
            palette.open_graph_menu_action(&OpenGraphMenu, window, cx)
        });
        assert!(palette.read_with(cx, |palette, _| palette.graph_menu.is_none()));
    }

    /// The picker offers no way to remove a graph, a stale one included: a graph whose source
    /// no longer has it offers Keep and the menu's Hide, and no Remove.
    #[gpui::test]
    async fn no_graph_is_removed_from_the_picker(cx: &mut TestAppContext) {
        assert!(
            registry::entries().all(|(name, _)| !name.contains("Remove")),
            "no action removes a graph"
        );
        assert!(registry::entry("studio::OpenConnections").is_some());
        assert!(registry::entry("studio_palette::OpenGraphMenu").is_some());
        let _ = cx;
    }

    /// The keys of the graph rows in the order listed, with the title each takes.
    fn sections(
        palette: &Entity<CommandPalette>,
        cx: &mut VisualTestContext,
    ) -> Vec<(String, String)> {
        palette.read_with(cx, |palette, cx| {
            palette
                .matches
                .iter()
                .filter_map(|ranked| match &palette.rows[ranked.index] {
                    Row::Graph(row) if row.pinnable().is_some() => Some((
                        palette.candidates[ranked.index].key.clone(),
                        row.title(graphs::View::Graphs, true, cx)
                            .map(|title| title.to_string())
                            .unwrap_or_default(),
                    )),
                    _ => None,
                })
                .collect()
        })
    }

    /// A pinned graph leads the list in its own section, once, whether the list holds it or a
    /// source only offers it; a graph opened lately follows in Recent; the rest keep their
    /// place order. Unpinning puts a graph back and removes nothing.
    #[gpui::test]
    async fn pinned_then_recent_then_the_rest_each_graph_once(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        let notes =
            graph_store::graph_list::Address::server("https://server.test", "notes").unwrap();
        let knowledge =
            graph_store::graph_list::Address::server("https://server.test", "knowledge").unwrap();
        // `notes` is only offered; it can be pinned all the same.
        palette.update_in(cx, |palette, _, cx| palette.select(1, cx));
        palette.update_in(cx, |palette, window, cx| {
            palette.toggle_pinned_graph(&TogglePinnedGraph, window, cx)
        });
        assert_eq!(
            sections(&palette, cx),
            [
                (
                    "offer:server:https://server.test/notes".to_owned(),
                    "Pinned".to_owned()
                ),
                (
                    "graph:server:https://server.test/knowledge".to_owned(),
                    "server.test".to_owned()
                ),
            ]
        );
        // Opened lately and pinned is one row, in Pinned.
        cx.update(|_, cx| {
            graph_prefs::record_open(&notes.key(), cx);
            graph_prefs::record_open(&knowledge.key(), cx);
        });
        palette.update_in(cx, |palette, _, cx| palette.refresh_graphs(cx));
        assert_eq!(
            sections(&palette, cx),
            [
                (
                    "offer:server:https://server.test/notes".to_owned(),
                    "Pinned".to_owned()
                ),
                (
                    "graph:server:https://server.test/knowledge".to_owned(),
                    "Recent".to_owned()
                ),
            ]
        );
        // The highlight followed the graph it was on.
        let key = palette.read_with(cx, |palette, _| palette.selected_key());
        assert_eq!(
            key.as_deref(),
            Some("offer:server:https://server.test/notes")
        );
        // Unpin: it falls back among the rest, and is still offered; nothing was added or removed.
        palette.update_in(cx, |palette, window, cx| {
            palette.toggle_pinned_graph(&TogglePinnedGraph, window, cx)
        });
        assert_eq!(
            sections(&palette, cx),
            [
                (
                    "graph:server:https://server.test/knowledge".to_owned(),
                    "Recent".to_owned()
                ),
                (
                    "offer:server:https://server.test/notes".to_owned(),
                    "Recent".to_owned()
                ),
            ]
        );
        let registry = cx.update(|_, cx| ConnectionRegistry::global(cx));
        cx.update(|_, cx| {
            let registry = registry.read(cx);
            assert!(registry.lists(&knowledge));
            assert!(
                !registry.lists(&notes),
                "pinning and unpinning added nothing"
            );
            assert_eq!(registry.entries().len(), 1);
        });
    }

    /// Recent holds the last few graphs opened and no more, each by its full address.
    #[test]
    fn recent_graphs_are_bounded() {
        assert_eq!(graph_prefs::RECENT_CAP, 8);
        let cx = gpui::TestAppContext::single();
        cx.update(|cx| {
            for n in 0..graph_prefs::RECENT_CAP + 4 {
                graph_prefs::record_open(&format!("server:https://h.test/g{n}"), cx);
            }
            let recent = graph_prefs::recent(cx);
            assert_eq!(recent.len(), graph_prefs::RECENT_CAP);
            assert_eq!(
                recent[0],
                format!("server:https://h.test/g{}", graph_prefs::RECENT_CAP + 3)
            );
        });
    }

    /// A search finds a graph by its name, by where it lives, and by the name the operator file
    /// gives it, and the alias is said in the row.
    #[gpui::test]
    async fn a_graph_is_found_by_name_place_or_alias(cx: &mut TestAppContext) {
        let operator = graph_store::operator_file::OperatorFile::parse(
            std::env::temp_dir()
                .join("omnigraph-home")
                .join("config.yaml"),
            "version: 1\ntargets:\n  staging:\n    kind: server\n    endpoint: https://server.test/\n    \
             auth: {provider: anonymous}\n    default_graph: notes\n",
        );
        listed_server_with(false, operator, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        for (text, found) in [
            ("knowledge", "graph:server:https://server.test/knowledge"),
            ("staging", "offer:server:https://server.test/notes"),
        ] {
            type_text(&palette, text, cx);
            assert_eq!(
                listed(&palette, cx).first().map(String::as_str),
                Some(found),
                "{text}"
            );
        }
        // Where a graph lives finds every graph there.
        type_text(&palette, "server.test", cx);
        let rows = listed(&palette, cx);
        assert!(rows.contains(&"graph:server:https://server.test/knowledge".to_owned()));
        assert!(rows.contains(&"offer:server:https://server.test/notes".to_owned()));
        type_text(&palette, "staging", cx);
        let label = palette.read_with(cx, |palette, _| {
            palette.candidates[palette.matches[0].index].label.clone()
        });
        assert_eq!(label, "notes · server.test · staging");
        // The environment's... a name that matches nothing leaves only the way to Connections
        // or nothing at all, never a guess.
        type_text(&palette, "zzzz", cx);
        assert!(listed(&palette, cx).is_empty());
    }

    /// The same graph offered by the operator file and listed by its server is one row, by its
    /// canonical address; the same name on two servers is two rows that say where each lives.
    #[gpui::test]
    async fn a_graph_is_listed_once_by_address_and_the_same_name_says_where(
        cx: &mut TestAppContext,
    ) {
        let operator = graph_store::operator_file::OperatorFile::parse(
            std::env::temp_dir()
                .join("omnigraph-home")
                .join("config.yaml"),
            "version: 1\ntargets:\n  a:\n    kind: server\n    endpoint: HTTPS://Server.test:443/\n    \
             auth: {provider: anonymous}\n    default_graph: notes\n  b:\n    kind: server\n    \
             endpoint: https://other.test/\n    auth: {provider: anonymous}\n    default_graph: notes\n",
        );
        listed_server_with(false, operator, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        let rows = listed(&palette, cx);
        assert_eq!(
            rows.iter()
                .filter(|key| key.ends_with("server.test/notes"))
                .count(),
            1,
            "{rows:?}"
        );
        let notes: Vec<String> = palette.read_with(cx, |palette, _| {
            palette
                .matches
                .iter()
                .map(|ranked| palette.candidates[ranked.index].label.clone())
                .filter(|label| label.starts_with("notes"))
                .collect()
        });
        assert!(
            notes
                .iter()
                .any(|label| label.starts_with("notes · server.test")),
            "{notes:?}"
        );
        assert!(
            notes
                .iter()
                .any(|label| label.starts_with("notes · other.test")),
            "{notes:?}"
        );
    }

    /// A server whose credential may neither list nor discover graphs: it answers its health and
    /// refuses the rest.
    fn locked_server(cx: &mut TestAppContext) {
        let http = FakeHttpClient::create(move |request| {
            let path = request.uri().path().to_owned();
            async move {
                let (status, body) = if path.ends_with("/healthz") {
                    (
                        200,
                        json!({"status": "ok", "version": "0.14.0", "internal_schema_version": 16})
                            .to_string(),
                    )
                } else {
                    (
                        403,
                        json!({"error": "forbidden", "code": "forbidden"}).to_string(),
                    )
                };
                Ok(Response::builder()
                    .status(status)
                    .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                    .body(AsyncBody::from(body))
                    .unwrap())
            }
        });
        cx.update(|cx| {
            let registry = ConnectionRegistry::init_with_for_tests(
                http,
                Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                graph_store::graph_list::GraphList::new(),
                graph_store::operator_file::OperatorFile::default(),
                cx,
            );
            registry.update(cx, |registry, cx| {
                let connection = registry
                    .add_server("https://locked.test", cx)
                    .expect("a usable server address");
                connection.update(cx, |c, cx| c.connect(cx));
            });
        });
        cx.run_until_parked();
    }

    /// A server that lists no graphs to the person's credential is asked for a graph by its ID,
    /// in Connections, and opening it keeps it in the list.
    #[gpui::test]
    async fn a_graph_is_opened_by_id_where_listing_is_denied(cx: &mut TestAppContext) {
        locked_server(cx);
        cx.run_until_parked();
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        palette.update_in(cx, |palette, window, cx| {
            palette.show_view(graphs::View::Connections, window, cx)
        });
        cx.run_until_parked();
        assert!(
            listed(&palette, cx).contains(&"open-by-id:https://locked.test".to_owned()),
            "{:?}",
            listed(&palette, cx)
        );
        type_text(&palette, "secrets", cx);
        assert_eq!(
            listed(&palette, cx),
            ["open-by-id:https://locked.test"],
            "what is typed names the graph"
        );
        assert_eq!(
            palette.update_in(cx, |palette, window, cx| palette.enter_says(window, cx)),
            Some(("Open", true))
        );
        palette.update_in(cx, |palette, window, cx| {
            palette.run_selected(false, window, cx)
        });
        cx.run_until_parked();
        let address =
            graph_store::graph_list::Address::server("https://locked.test", "secrets").unwrap();
        cx.update(|_, cx| {
            let registry = ConnectionRegistry::global(cx).read(cx);
            assert!(
                !registry.lists(&address),
                "an ID nothing says exists is not saved before a window opens it"
            );
            assert!(registry.tried(&address.key()).is_some(), "it is tried");
        });
    }

    /// What is typed to find a cluster also reads as an ID: the cluster takes the highlight, and
    /// the way to open it by ID follows the rows that name something.
    #[gpui::test]
    async fn a_cluster_found_by_name_outranks_opening_it_by_id(cx: &mut TestAppContext) {
        locked_server(cx);
        plane_with_cluster_names(&["prod", "staging"], cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        palette.update_in(cx, |palette, window, cx| {
            palette.show_view(graphs::View::Connections, window, cx)
        });
        type_text(&palette, "prod", cx);
        let rows = listed(&palette, cx);
        assert_eq!(
            rows.last().map(String::as_str),
            Some("open-by-id:https://locked.test"),
            "{rows:?}"
        );
        assert!(rows.len() > 1, "the cluster is listed too: {rows:?}");
        let selected = palette.read_with(cx, |palette, _| palette.selected_key());
        assert_ne!(
            selected.as_deref(),
            Some("open-by-id:https://locked.test"),
            "the cluster is highlighted, not a guess at an ID"
        );
    }

    /// The scope opens on the list of graphs, whatever was typed in Connections, and Esc on a
    /// highlighted row never opens another: a row that arrives after the highlight does not
    /// take it.
    #[gpui::test]
    async fn a_row_arriving_later_does_not_take_the_highlight(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        palette.update_in(cx, |palette, _, cx| palette.select(1, cx));
        let before = palette.read_with(cx, |palette, _| palette.selected_key());
        // A new server lists a graph that sorts before every other.
        let registry = cx.update(|_, cx| ConnectionRegistry::global(cx));
        registry.update(cx, |registry, cx| {
            let c = registry.add_server_for_tests("aaa", "https://aaa.test", None, cx);
            c.update(cx, |c, cx| c.connect(cx));
        });
        cx.run_until_parked();
        let after = palette.read_with(cx, |palette, _| palette.selected_key());
        assert_eq!(before, after, "the highlight stays on its graph");
    }
    /// Signs a control plane in to one organization of `n` ready clusters, `c0.test` and on.
    fn plane_with_clusters(n: usize, cx: &mut TestAppContext) -> Entity<graph_store::ControlPlane> {
        let names: Vec<String> = (0..n).map(|n| format!("c{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        plane_with_cluster_names(&names, cx)
    }

    /// Signs a control plane in to one organization of ready clusters called `names`, whose
    /// endpoints are `c0.test` and on.
    fn plane_with_cluster_names(
        names: &[&str],
        cx: &mut TestAppContext,
    ) -> Entity<graph_store::ControlPlane> {
        let plane = cx.update(|cx| {
            ConnectionRegistry::global(cx).update(cx, |registry, cx| {
                registry.hold_cloud_for_tests("https://control.test", cx)
            })
        });
        let clusters: Vec<Value> = names
            .iter()
            .enumerate()
            .map(|(n, name)| {
                json!({
                    "cluster_id": format!("01C{n:03}"), "name": name,
                    "incarnation": "01I", "canonical_root": "s3://b/c",
                    "binding": {"mode": "github", "repository": "a/g", "ref": "main"},
                    "state": "ready", "cell": {"namespace": "ns", "cluster": "cell"},
                    "created_by": "u", "created_at": "2026-11-01T00:00:00Z",
                    "data_endpoint": format!("https://c{n}.test"),
                    "mcp_url": format!("https://c{n}.test/mcp"),
                })
            })
            .collect();
        let listed: control_client::Envelope<control_client::ClusterList> =
            serde_json::from_value(json!({
                "data": {"clusters": clusters},
                "meta": {"provenance": "service_db", "assurance": "observed", "stale": false,
                         "observed_at": "2026-11-05T00:00:00Z"},
            }))
            .unwrap();
        plane.update(cx, |plane, cx| {
            plane.signed_in_for_test(
                vec![control_client::OrganizationSummary {
                    organization_id: "org_1".into(),
                    name: Some("Acme".into()),
                }],
                vec![("org_1".into(), graph_store::Listing::Listed(listed))],
                cx,
            )
        });
        plane
    }

    fn discovery(palette: &Entity<CommandPalette>, cx: &mut VisualTestContext) -> (usize, usize) {
        palette.read_with(cx, |palette, _| {
            palette
                .graphs
                .as_ref()
                .map_or((0, 0), |graphs| graphs.discovery())
        })
    }

    /// Clusters that fail at once (here, no sign-in to get their token with) hold no place: every
    /// cluster is looked into, without the person opening one, and each once.
    #[gpui::test]
    async fn clusters_that_fail_do_not_stall_the_rest(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let total = graphs::DISCOVERY_WINDOW * 2 + 3;
        plane_with_clusters(total, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        cx.run_until_parked();
        assert_eq!(
            discovery(&palette, cx),
            (0, total),
            "all started, none waiting"
        );
        palette.update_in(cx, |palette, _, cx| palette.refresh_graphs(cx));
        cx.run_until_parked();
        assert_eq!(discovery(&palette, cx).1, total, "each once");
    }

    /// Clusters that never answer hold places for their time and no longer, so no more than the
    /// window are in flight, and every cluster is looked into in the end.
    #[gpui::test]
    async fn silent_clusters_hold_the_window_only_for_their_time(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let total = graphs::DISCOVERY_WINDOW * 2 + 3;
        let plane = plane_with_clusters(total, cx);
        // Their connections are made and left waiting, as a cluster that does not answer is.
        cx.update(|cx| {
            let registry = ConnectionRegistry::global(cx);
            let clusters = match plane.read(cx).listing("org_1") {
                Some(graph_store::Listing::Listed(listed)) => listed.data.clusters.clone(),
                _ => panic!("the clusters"),
            };
            for cluster in clusters {
                let connection = registry
                    .update(cx, |registry, cx| {
                        registry.open_cluster(&plane, "org_1", &cluster, cx)
                    })
                    .expect("a cluster's connection");
                connection.update(cx, |c, _| {
                    c.state = graph_store::ConnectionState::Connecting
                });
            }
        });
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        cx.run_until_parked();
        assert_eq!(
            discovery(&palette, cx),
            (graphs::DISCOVERY_WINDOW, graphs::DISCOVERY_WINDOW)
        );
        let mut rounds = 0;
        while discovery(&palette, cx).1 < total && rounds < 5 {
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(21));
            cx.run_until_parked();
            let (in_window, _) = discovery(&palette, cx);
            assert!(in_window <= graphs::DISCOVERY_WINDOW, "{in_window}");
            rounds += 1;
        }
        assert_eq!(
            discovery(&palette, cx).1,
            total,
            "every cluster was looked into"
        );
        assert_eq!(rounds, 2, "a window at a time: 8, 16, then the last 3");
    }

    /// A picker closed before a cluster is started never starts it.
    #[gpui::test]
    async fn a_closed_picker_starts_no_more_clusters(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let total = graphs::DISCOVERY_WINDOW * 2;
        let plane = plane_with_clusters(total, cx);
        cx.update(|cx| {
            let registry = ConnectionRegistry::global(cx);
            let clusters = match plane.read(cx).listing("org_1") {
                Some(graph_store::Listing::Listed(listed)) => listed.data.clusters.clone(),
                _ => panic!("the clusters"),
            };
            for cluster in clusters {
                let connection = registry
                    .update(cx, |registry, cx| {
                        registry.open_cluster(&plane, "org_1", &cluster, cx)
                    })
                    .expect("a cluster's connection");
                connection.update(cx, |c, _| {
                    c.state = graph_store::ConnectionState::Connecting
                });
            }
        });
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        cx.run_until_parked();
        let watched = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                ConnectionRegistry::global(cx)
                    .read(cx)
                    .connections
                    .iter()
                    .filter(|c| c.read(cx).watched())
                    .count()
            })
        };
        assert!(watched(cx) >= graphs::DISCOVERY_WINDOW);
        // Closed: the host lets go of it, and so does the test.
        let host = cx.update(|window, _| window.root::<Host>().flatten().expect("the host"));
        host.update(cx, |host, cx| {
            host.palette = None;
            cx.notify();
        });
        drop(palette);
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(60));
        cx.run_until_parked();
        assert_eq!(
            watched(cx),
            0,
            "no place is held and nothing is watched after it closes"
        );
    }

    /// The watched connections of the registry.
    fn watched_count(cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| {
            ConnectionRegistry::global(cx)
                .read(cx)
                .connections
                .iter()
                .filter(|c| c.read(cx).watched())
                .count()
        })
    }

    /// Clusters an earlier picker discovered stay in the registry, and a later picker, of any
    /// scope, watches none of them beyond its window: the bound holds for every picker, not only
    /// the first of the run.
    #[gpui::test]
    async fn a_reopened_picker_watches_no_more_than_its_window(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let total = graphs::DISCOVERY_WINDOW * 2 + 3;
        let plane = plane_with_clusters(total, cx);
        // Ready clusters of an earlier picker, all held by the registry.
        cx.update(|cx| {
            let registry = ConnectionRegistry::global(cx);
            let clusters = match plane.read(cx).listing("org_1") {
                Some(graph_store::Listing::Listed(listed)) => listed.data.clusters.clone(),
                _ => panic!("the clusters"),
            };
            for cluster in clusters {
                registry
                    .update(cx, |registry, cx| {
                        registry.open_cluster(&plane, "org_1", &cluster, cx)
                    })
                    .expect("a cluster's connection")
                    .update(cx, |c, _| {
                        c.state = graph_store::ConnectionState::Connecting
                    });
            }
        });
        let session = session(cx);
        let (first, vcx) = palette(Scope::Graphs, session.clone(), cx);
        let host = vcx.update(|window, _| window.root::<Host>().flatten().expect("the host"));
        host.update(vcx, |host, cx| {
            host.palette = None;
            cx.notify();
        });
        drop(first);
        vcx.run_until_parked();
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(60));
        vcx.run_until_parked();
        assert_eq!(watched_count(vcx), 0, "the first picker let go of all");
        // Any picker opens, as P and B do: the listed server, and a window of clusters.
        let (_second, vcx) = palette(Scope::Nodes, session, cx);
        vcx.run_until_parked();
        let watched = watched_count(vcx);
        assert!(
            watched <= 1 + graphs::DISCOVERY_WINDOW,
            "{watched} watched of {total} held"
        );
    }

    /// A graph's pins and recents do not move a command's recency: a command run last still
    /// ranks first, with graphs pinned and opened, and the bonus is the same with none.
    #[test]
    fn graph_use_leaves_a_commands_recency_alone() {
        use crate::matching::{Candidate, Group, Recency};
        let mut candidates = vec![
            Candidate {
                label: "Studio: toggle sidebar".into(),
                key: "studio::ToggleSidebar".into(),
                group: Group::Studio,
                also: String::new(),
            },
            Candidate {
                label: "Studio: toggle theme".into(),
                key: "studio::ToggleTheme".into(),
                group: Group::Studio,
                also: String::new(),
            },
        ];
        let graph_keys: Vec<String> = (0..20)
            .map(|n| format!("server:https://h.test/s{n}"))
            .collect();
        for key in &graph_keys {
            candidates.push(Candidate {
                label: format!("{key} · h.test"),
                key: format!("graph:{key}"),
                group: Group::Graph,
                also: String::new(),
            });
        }
        let actions = vec!["studio::ToggleSidebar".to_owned()];
        let with = Recency {
            actions: &actions,
            graphs: &graph_keys,
        };
        let without = Recency {
            actions: &actions,
            graphs: &[],
        };
        let order = |recency: &Recency, query: &str| -> Vec<String> {
            rank(&candidates, query, recency, |c| c.group == Group::Studio)
                .iter()
                .map(|r| candidates[r.index].key.clone())
                .collect()
        };
        for query in ["", "toggle", "s"] {
            assert_eq!(order(&with, query), order(&without, query), "{query:?}");
            assert_eq!(order(&with, query)[0], "studio::ToggleSidebar", "{query:?}");
        }
        // Nothing typed, every kind: the command run still leads what was pinned or opened.
        let all = rank(&candidates, "", &with, |_| true);
        assert_eq!(candidates[all[0].index].key, "studio::ToggleSidebar");
        assert!(candidates[all[1].index].key.starts_with("graph:"));
    }

    /// In the palette: with eight graphs opened and two pinned, a type run last is the first row
    /// with nothing typed in All.
    #[gpui::test]
    async fn graphs_pinned_and_opened_do_not_outrank_what_was_run(cx: &mut TestAppContext) {
        listed_server(false, cx);
        cx.update(|cx| {
            for n in 0..graph_prefs::RECENT_CAP {
                graph_prefs::record_open(&format!("server:https://server.test/g{n}"), cx);
            }
            graph_prefs::toggle_pin("server:https://server.test/knowledge", cx);
            graph_prefs::toggle_pin("server:https://server.test/notes", cx);
            recent::record("type:Person", cx);
        });
        let session = session(cx);
        let (palette, cx) = palette(Scope::All, session, cx);
        assert_eq!(
            listed(&palette, cx).first().map(String::as_str),
            Some("type:Person")
        );
    }

    /// With nothing typed in All, the graphs are one group among the rest, however many places
    /// they live in: one heading, and no panel per place.
    #[gpui::test]
    async fn all_lists_graphs_under_one_heading(cx: &mut TestAppContext) {
        let operator = graph_store::operator_file::OperatorFile::parse(
            std::env::temp_dir()
                .join("omnigraph-home")
                .join("config.yaml"),
            "version: 1\ntargets:\n  b:\n    kind: server\n    endpoint: https://other.test/\n    \
             auth: {provider: anonymous}\n    default_graph: notes\n",
        );
        listed_server_with(false, operator, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::All, session, cx);
        let graph_rows = listed(&palette, cx)
            .iter()
            .filter(|key| key.starts_with("graph:") || key.starts_with("offer:"))
            .count();
        assert!(graph_rows >= 3, "graphs on two servers: {graph_rows}");
        let labels: Vec<String> = palette.read_with(cx, |palette, cx| {
            palette
                .layout(cx)
                .into_iter()
                .filter_map(|shown| match shown {
                    Shown::Label { text, .. } => Some(text.to_string()),
                    Shown::Row { .. } => None,
                })
                .collect()
        });
        assert_eq!(
            labels.iter().filter(|label| *label == "Graphs").count(),
            1,
            "{labels:?}"
        );
        assert!(
            !labels.iter().any(|label| label.contains("test")),
            "no heading per place: {labels:?}"
        );
    }

    /// Tab from another scope to Graphs starts looking into clusters at once.
    #[gpui::test]
    async fn entering_graphs_by_tab_starts_discovery(cx: &mut TestAppContext) {
        listed_server(false, cx);
        plane_with_clusters(3, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Nodes, session, cx);
        cx.run_until_parked();
        assert_eq!(
            discovery(&palette, cx).1,
            0,
            "no graphs scope, no discovery"
        );
        palette.update_in(cx, |palette, window, cx| {
            palette.set_scope(Scope::Graphs, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(discovery(&palette, cx).1, 3);
    }

    /// A refused pin says so, and a pin that was made or undone says that.
    #[gpui::test]
    async fn a_full_pin_list_says_why_a_graph_is_not_pinned(cx: &mut TestAppContext) {
        listed_server(false, cx);
        cx.update(|cx| {
            for n in 0..graph_prefs::PIN_CAP {
                graph_prefs::toggle_pin(&format!("server:https://old.test/g{n}"), cx);
            }
        });
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        palette.update_in(cx, |palette, _, cx| palette.select(0, cx));
        palette.update_in(cx, |palette, window, cx| {
            palette.toggle_pinned_graph(&TogglePinnedGraph, window, cx)
        });
        let said = palette.read_with(cx, |palette, _| {
            palette
                .graphs
                .as_ref()
                .and_then(|graphs| graphs.said_for_tests())
        });
        let said = said.expect("it says something");
        assert!(!said.contains("Unpinned"), "{said}");
        assert!(said.contains("Not pinned"), "{said}");
        assert_eq!(
            cx.update(|_, cx| graph_prefs::pinned(cx).len()),
            graph_prefs::PIN_CAP
        );
    }

    /// A registry whose servers answer `/healthz` and refuse the rest, and the count of the
    /// health checks they were asked.
    fn counting_registry(cx: &mut TestAppContext) -> Arc<std::sync::atomic::AtomicUsize> {
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = asked.clone();
        let http = FakeHttpClient::create(move |request| {
            let path = request.uri().path().to_owned();
            let healthy = path.ends_with("/healthz");
            if healthy {
                counted.fetch_add(1, Ordering::SeqCst);
            }
            async move {
                let (status, body) = if healthy {
                    (
                        200,
                        json!({"status": "ok", "version": "0.14.0", "internal_schema_version": 16})
                            .to_string(),
                    )
                } else {
                    (
                        403,
                        json!({"error": "forbidden", "code": "forbidden"}).to_string(),
                    )
                };
                Ok(Response::builder()
                    .status(status)
                    .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                    .body(AsyncBody::from(body))
                    .unwrap())
            }
        });
        cx.update(|cx| {
            ConnectionRegistry::init_with_for_tests(
                http,
                Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                graph_store::graph_list::GraphList::new(),
                graph_store::operator_file::OperatorFile::default(),
                cx,
            );
        });
        asked
    }

    fn places_taken(palette: &Entity<CommandPalette>, cx: &mut VisualTestContext) -> usize {
        palette.read_with(cx, |palette, _| {
            palette
                .graphs
                .as_ref()
                .map_or(0, |graphs| graphs.places_taken())
        })
    }

    /// Opens the connections of `plane`'s clusters, the first `ready` of which an earlier
    /// picker left answered and owing a health check, and the rest never started.
    fn hold_clusters(
        plane: &Entity<graph_store::ControlPlane>,
        ready: usize,
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            let registry = ConnectionRegistry::global(cx);
            let clusters = match plane.read(cx).listing("org_1") {
                Some(graph_store::Listing::Listed(listed)) => listed.data.clusters.clone(),
                _ => panic!("the clusters"),
            };
            for (n, cluster) in clusters.into_iter().enumerate() {
                let connection = registry
                    .update(cx, |registry, cx| {
                        registry.open_cluster(plane, "org_1", &cluster, cx)
                    })
                    .expect("a cluster's connection");
                if n < ready {
                    connection.update(cx, |c, _| c.ready_and_owing_a_check_for_tests());
                }
            }
        });
    }

    /// Reopening the Graphs or All picker over clusters an earlier one left answered sends no
    /// more health checks than the window holds: they take no place, and their answers free
    /// none, so the window is not refilled by the same answers it was waiting for.
    async fn reopened_picker_asks_no_more_than_its_window(scope: Scope, cx: &mut TestAppContext) {
        let asked = counting_registry(cx);
        let total = graphs::DISCOVERY_WINDOW * 2 + 3;
        let plane = plane_with_clusters(total, cx);
        hold_clusters(&plane, total, cx);
        let session = session(cx);
        let (palette, cx) = palette(scope, session, cx);
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(60));
        cx.run_until_parked();
        let asked = asked.load(Ordering::SeqCst);
        assert!(
            asked <= graphs::DISCOVERY_WINDOW,
            "{asked} health checks for {total} clusters held"
        );
        assert_eq!(
            places_taken(&palette, cx),
            0,
            "clusters already answered take no place and no watch"
        );
    }

    #[gpui::test]
    async fn a_reopened_graphs_picker_asks_no_more_than_its_window(cx: &mut TestAppContext) {
        reopened_picker_asks_no_more_than_its_window(Scope::Graphs, cx).await;
    }

    #[gpui::test]
    async fn a_reopened_all_picker_asks_no_more_than_its_window(cx: &mut TestAppContext) {
        reopened_picker_asks_no_more_than_its_window(Scope::All, cx).await;
    }

    /// Entering Graphs by Tab from another scope, over the same clusters, asks no more either.
    #[gpui::test]
    async fn tabbing_into_graphs_over_answered_clusters_asks_no_more_than_its_window(
        cx: &mut TestAppContext,
    ) {
        let asked = counting_registry(cx);
        let total = graphs::DISCOVERY_WINDOW * 2 + 3;
        let plane = plane_with_clusters(total, cx);
        hold_clusters(&plane, total, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Nodes, session, cx);
        palette.update_in(cx, |palette, window, cx| {
            palette.set_scope(Scope::Graphs, window, cx)
        });
        cx.run_until_parked();
        let asked = asked.load(Ordering::SeqCst);
        assert!(asked <= graphs::DISCOVERY_WINDOW, "{asked}");
        assert_eq!(places_taken(&palette, cx), 0);
    }

    /// Clusters passed over as answered do not starve the ones that were never looked into:
    /// more than a window of the first, and each of the rest is started, once.
    #[gpui::test]
    async fn answered_clusters_do_not_hold_back_those_not_yet_looked_into(cx: &mut TestAppContext) {
        counting_registry(cx);
        let answered = graphs::DISCOVERY_WINDOW + 4;
        let total = answered + 5;
        let plane = plane_with_clusters(total, cx);
        hold_clusters(&plane, answered, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        cx.run_until_parked();
        assert_eq!(
            discovery(&palette, cx).1,
            total,
            "every cluster accounted for once"
        );
        let started = cx.update(|_, cx| {
            ConnectionRegistry::global(cx)
                .read(cx)
                .connections
                .iter()
                .filter(|c| c.read(cx).server.cluster.is_some())
                .filter(|c| !matches!(c.read(cx).state, graph_store::ConnectionState::Idle))
                .count()
        });
        assert_eq!(started, total, "the five never looked into were started");
        assert_eq!(
            places_taken(&palette, cx),
            5,
            "a place for each of those, none for the answered"
        );
    }

    /// However many ways reach a connection (the registry's at start, a cluster discovery
    /// starts, one asked for again), the picker holds one observer of it, and one watch.
    #[gpui::test]
    async fn a_connection_is_observed_and_watched_once(cx: &mut TestAppContext) {
        counting_registry(cx);
        let total = graphs::DISCOVERY_WINDOW * 2 + 3;
        let plane = plane_with_clusters(total, cx);
        // Never started: discovery starts them, and each is already in the registry.
        hold_clusters(&plane, 0, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(60));
        cx.run_until_parked();
        palette.update_in(cx, |palette, _, cx| palette.refresh_graphs(cx));
        let (connections, planes) = cx.update(|_, cx| {
            let registry = ConnectionRegistry::global(cx).read(cx);
            (registry.connections.clone(), registry.control_planes.len())
        });
        let held = |cx: &mut VisualTestContext| {
            palette.read_with(cx, |palette, _| palette.graphs.as_ref().unwrap().held())
        };
        assert_eq!(
            held(cx).0,
            1 + connections.len() + planes,
            "the registry, each connection and each control plane, once"
        );
        // Asked for again, as expanding the same cluster twice does: one watch, the first time.
        let before = held(cx).1;
        for _ in 0..3 {
            palette.update(cx, |palette, cx| {
                let state = palette.graphs.as_mut().unwrap();
                state.watch_for_tests(&connections[0], cx);
            });
        }
        let after = held(cx).1;
        assert!(after <= before + 1, "{before} then {after}");
    }

    /// A registry whose servers answer `/healthz` and list one graph, `knowledge`, and every
    /// request made to them, as (host, path).
    fn recording_registry(cx: &mut TestAppContext) -> Arc<std::sync::Mutex<Vec<(String, String)>>> {
        recording_registry_holding(false, cx)
    }

    /// [`recording_registry`], whose servers never answer a list of graphs when `silent`.
    fn recording_registry_holding(
        silent: bool,
        cx: &mut TestAppContext,
    ) -> Arc<std::sync::Mutex<Vec<(String, String)>>> {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = seen.clone();
        let http = FakeHttpClient::create(move |request| {
            let path = request.uri().path().to_owned();
            let host = request.uri().host().unwrap_or_default().to_owned();
            recorded.lock().unwrap().push((host, path.clone()));
            async move {
                if silent && path.ends_with("/graphs") {
                    futures::future::pending::<()>().await;
                }
                let (status, body) = if path.ends_with("/healthz") {
                    (
                        200,
                        json!({"status": "ok", "version": "0.14.0", "internal_schema_version": 16})
                            .to_string(),
                    )
                } else if path.ends_with("/graphs") {
                    (
                        200,
                        json!({"graphs": [graph_info("knowledge")]}).to_string(),
                    )
                } else {
                    (
                        403,
                        json!({"error": "forbidden", "code": "forbidden"}).to_string(),
                    )
                };
                Ok(Response::builder()
                    .status(status)
                    .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                    .body(AsyncBody::from(body))
                    .unwrap())
            }
        });
        cx.update(|cx| {
            ConnectionRegistry::init_with_for_tests(
                http,
                Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                graph_store::graph_list::GraphList::new(),
                graph_store::operator_file::OperatorFile::default(),
                cx,
            );
        });
        seen
    }

    /// The first request of a kind to `host`, counted.
    fn asked(
        seen: &Arc<std::sync::Mutex<Vec<(String, String)>>>,
        host: &str,
        route: &str,
    ) -> usize {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(h, path)| h == host && path.ends_with(route))
            .count()
    }

    /// A reopened picker over more clusters than its window, as a network failure left them:
    /// some answered and listed (left alone), some ready with a graph list that failed (their
    /// list read again, nothing else asked), some unreachable (connected again), and some never
    /// started (looked into). Each is recovered once, no more than a window is in flight, and
    /// the ones left alone are asked nothing.
    #[gpui::test]
    async fn a_reopened_picker_recovers_what_a_network_failure_left(cx: &mut TestAppContext) {
        use graph_store::{ConnectionState, GraphListing};
        let seen = recording_registry(cx);
        let (clean, failed_lists, unreachable, idle) = (4, 4, 4, 8);
        let total = clean + failed_lists + unreachable + idle;
        assert!(total > graphs::DISCOVERY_WINDOW * 2);
        let plane = plane_with_clusters(total, cx);
        hold_clusters(&plane, 0, cx);
        cx.update(|cx| {
            let connections: Vec<_> = ConnectionRegistry::global(cx)
                .read(cx)
                .connections
                .iter()
                .filter(|c| c.read(cx).server.cluster.is_some())
                .cloned()
                .collect();
            assert_eq!(connections.len(), total);
            let host = |c: &Entity<Connection>, cx: &App| c.read(cx).server.url.clone();
            let mut by_host: Vec<_> = connections
                .iter()
                .map(|c| (host(c, cx), c.clone()))
                .collect();
            by_host.sort_by(|a, b| a.0.cmp(&b.0));
            // Hosts sort as c0, c1, c10…, so name them by the number in the host.
            for (url, connection) in by_host {
                let n: usize = url
                    .trim_start_matches("https://c")
                    .trim_end_matches(".test")
                    .parse()
                    .unwrap();
                connection.update(cx, |c, _| {
                    if n < clean {
                        c.state = ConnectionState::Ready;
                        c.graphs = GraphListing::Listed(Vec::new());
                    } else if n < clean + failed_lists {
                        c.state = ConnectionState::Ready;
                        c.graphs = GraphListing::Failed("unreachable".into());
                    } else if n < clean + failed_lists + unreachable {
                        c.state = ConnectionState::Unreachable("down".into());
                    }
                });
            }
        });
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        let mut most = 0;
        for _ in 0..6 {
            cx.run_until_parked();
            most = most.max(discovery(&palette, cx).0);
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(21));
        }
        cx.run_until_parked();
        assert!(most <= graphs::DISCOVERY_WINDOW, "{most} in flight");
        let state_of = |n: usize, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let registry = ConnectionRegistry::global(cx).read(cx);
                let url = format!("https://c{n}.test");
                let c = registry
                    .connections
                    .iter()
                    .find(|c| c.read(cx).server.url == url)
                    .unwrap()
                    .read(cx);
                (c.state.clone(), matches!(c.graphs, GraphListing::Listed(_)))
            })
        };
        let host = |n: usize| format!("c{n}.test");
        for n in 0..clean {
            assert_eq!(state_of(n, cx), (ConnectionState::Ready, true), "clean {n}");
            assert_eq!(
                seen.lock()
                    .unwrap()
                    .iter()
                    .filter(|(h, _)| *h == host(n))
                    .count(),
                0,
                "left alone {n}"
            );
        }
        for n in clean..clean + failed_lists {
            assert_eq!(
                state_of(n, cx),
                (ConnectionState::Ready, true),
                "relisted {n}"
            );
            assert_eq!(asked(&seen, &host(n), "/graphs"), 1, "its list, once: {n}");
            assert_eq!(
                asked(&seen, &host(n), "/healthz"),
                0,
                "no health check: {n}"
            );
        }
        for n in clean + failed_lists..clean + failed_lists + unreachable {
            let (state, _) = state_of(n, cx);
            assert!(
                !matches!(
                    state,
                    ConnectionState::Unreachable(_) | ConnectionState::Idle
                ),
                "connected again {n}: {state:?}"
            );
        }
        for n in clean + failed_lists + unreachable..total {
            assert_ne!(state_of(n, cx).0, ConnectionState::Idle, "looked into {n}");
        }
        // Each once: no place was taken twice, and later turns of the clock take none.
        let taken = places_taken(&palette, cx);
        assert_eq!(taken, failed_lists + unreachable + idle);
        let requests = seen.lock().unwrap().len();
        palette.update_in(cx, |palette, _, cx| palette.refresh_graphs(cx));
        for _ in 0..3 {
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(60));
            cx.run_until_parked();
        }
        assert_eq!(places_taken(&palette, cx), taken, "no repeated retries");
        // Passed over or not, each connection is observed, once.
        let (connections, planes) = cx.update(|_, cx| {
            let registry = ConnectionRegistry::global(cx).read(cx);
            (registry.connections.len(), registry.control_planes.len())
        });
        let observers =
            palette.read_with(cx, |palette, _| palette.graphs.as_ref().unwrap().held().0);
        assert_eq!(observers, 1 + connections + planes);
        assert_eq!(seen.lock().unwrap().len(), requests, "no further requests");
    }

    /// A list read that is under way holds its place until it answers or has had its time, so a
    /// window of such clusters is a window of reads and the rest wait their turn.
    #[gpui::test]
    async fn a_list_read_under_way_holds_its_place(cx: &mut TestAppContext) {
        use graph_store::{ConnectionState, GraphListing};
        let seen = recording_registry_holding(true, cx);
        let total = graphs::DISCOVERY_WINDOW + 4;
        let plane = plane_with_clusters(total, cx);
        hold_clusters(&plane, 0, cx);
        cx.update(|cx| {
            for c in ConnectionRegistry::global(cx).read(cx).connections.clone() {
                if c.read(cx).server.cluster.is_some() {
                    c.update(cx, |c, _| {
                        c.state = ConnectionState::Ready;
                        c.graphs = GraphListing::Failed("down".into());
                    });
                }
            }
        });
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        cx.run_until_parked();
        assert_eq!(discovery(&palette, cx).0, graphs::DISCOVERY_WINDOW);
        assert_eq!(places_taken(&palette, cx), graphs::DISCOVERY_WINDOW);
        let reads = |seen: &Arc<std::sync::Mutex<Vec<(String, String)>>>| {
            seen.lock()
                .unwrap()
                .iter()
                .filter(|(_, p)| p.ends_with("/graphs"))
                .count()
        };
        assert_eq!(
            reads(&seen),
            graphs::DISCOVERY_WINDOW,
            "a window of reads, no health checks"
        );
        assert!(
            !seen
                .lock()
                .unwrap()
                .iter()
                .any(|(_, p)| p.ends_with("/healthz"))
        );
        // Another answer, or any change, comes: the reads under way still hold their places.
        palette.update_in(cx, |palette, _, cx| palette.refresh_graphs(cx));
        cx.run_until_parked();
        assert_eq!(discovery(&palette, cx).0, graphs::DISCOVERY_WINDOW);
        assert_eq!(places_taken(&palette, cx), graphs::DISCOVERY_WINDOW);
        assert_eq!(
            reads(&seen),
            graphs::DISCOVERY_WINDOW,
            "no read started past the window"
        );
        // Never answered: each place ends at its time, and the rest start, once.
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(21));
        cx.run_until_parked();
        assert_eq!(places_taken(&palette, cx), total);
        assert!(discovery(&palette, cx).0 <= graphs::DISCOVERY_WINDOW);
        assert_eq!(reads(&seen), total, "each read once");
    }

    /// A connection that appears after the picker opened, and that discovery passes over because
    /// it was answered, is observed (once) all the same: a change to it refreshes the rows.
    #[gpui::test]
    async fn a_passed_over_connection_is_observed(cx: &mut TestAppContext) {
        use graph_store::{ConnectionState, GraphListing};
        recording_registry(cx);
        let plane = plane_with_clusters(3, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Nodes, session, cx);
        // The connections come after the picker started, and are answered.
        cx.update(|_, cx| {
            let registry = ConnectionRegistry::global(cx);
            let clusters = match plane.read(cx).listing("org_1") {
                Some(graph_store::Listing::Listed(listed)) => listed.data.clusters.clone(),
                _ => panic!("the clusters"),
            };
            for cluster in clusters {
                registry
                    .update(cx, |registry, cx| {
                        registry.open_cluster(&plane, "org_1", &cluster, cx)
                    })
                    .expect("a cluster's connection")
                    .update(cx, |c, _| {
                        c.state = ConnectionState::Ready;
                        c.graphs = GraphListing::Listed(Vec::new());
                    });
            }
        });
        let held = |cx: &mut VisualTestContext| {
            palette.read_with(cx, |palette, _| palette.graphs.as_ref().unwrap().held().0)
        };
        let before = held(cx);
        palette.update_in(cx, |palette, window, cx| {
            palette.set_scope(Scope::Graphs, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(places_taken(&palette, cx), 0, "answered: no place");
        assert_eq!(held(cx), before + 3, "each observed, once");
        palette.update_in(cx, |palette, _, cx| palette.refresh_graphs(cx));
        assert_eq!(held(cx), before + 3);
    }
}
