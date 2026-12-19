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
// v1.33.0-pre, 87d09998): the
// palette lists `window.available_actions` captured from the previously focused element,
// restores that focus, then dispatches. Studio does not depend on Zed's `picker`, which needs
// `project` and `workspace`; the list, matching and persistence are Studio's own.

pub mod first_run;
mod graphs;
mod matching;
pub mod organizations;
mod recent;
pub mod waitlist;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use editor::{Editor, EditorEvent};
use gpui::{
    Action, App, Context, DismissEvent, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    Render, ScrollStrategy, SharedString, Subscription, Task, UniformListScrollHandle, WeakEntity,
    Window, uniform_list,
};
use gq_language::SchemaModel;
use graph_store::ledger::ReadView;
use graph_store::node_search::{MatchRank, NodeHit, TypeHits, hit_matches};
use graph_store::scope::ReadScope;
use graph_store::{EntityKind, GraphSession, Loadable, SessionEvent};
use serde_json::Value;
use studio_actions::graph::{OpenQueryFile, OpenSavedView, OpenStoredQuery, OpenType};
use studio_actions::palette::{NextScope, PreviousScope, ShowScope};
use studio_actions::registry::{self, Palette};
use studio_actions::workspace::{
    GoTo, OpenGraph, ShowKeyBindings, SwitchBranch, ToggleCommandPalette,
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
    cx.observe_new(|workspace: &mut Workspace, _window, _cx| {
        workspace.register_action(|workspace, _: &ToggleCommandPalette, window, cx| {
            open(workspace, Mode::Picker(Scope::All), window, cx);
        });
        workspace.register_action(|workspace, _: &OpenGraph, window, cx| {
            open(workspace, Mode::Picker(Scope::Graphs), window, cx);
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
    /// Each control plane's clusters.
    Clusters,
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
        GraphsAt::Clusters => palette.show_view(graphs::View::Clusters, window, cx),
        GraphsAt::SignIn(plane) => palette.select_key(Some(format!("sign-in:{plane}")), cx),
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
            Mode::Picker(Scope::Graphs) => "Open a graph…",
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
        Group::Graph => "Your graphs",
        // Each offered graph is titled by its source; these name only what has none.
        Group::Offer => "Add a graph",
        Group::Way => "More graphs",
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
        let by_cluster = view == graphs::View::Clusters;
        let in_order = self.mode == Mode::Picker(Scope::Graphs)
            && (view != graphs::View::Graphs || query.is_empty());
        self.matches = if in_order {
            // The graphs keep the one order of every list of graphs until text is typed, and the
            // clusters their control planes' order, each under its organization with its graphs
            // after it: matched, not ranked.
            let pattern = Pattern::new(&normalize_query(&query));
            fixed
                .iter()
                .enumerate()
                .filter(|(_, candidate)| {
                    include(candidate) && (candidate.group == Group::Cluster) == by_cluster
                })
                .filter_map(|(index, candidate)| {
                    let found = pattern.find(&candidate.label)?;
                    Some(Ranked {
                        index,
                        positions: found.positions,
                    })
                })
                .collect()
        } else {
            rank(fixed, &query, &recent::keys(cx), include)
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
            for (at, ranked) in self.matches.iter().enumerate() {
                let candidate = &self.candidates[ranked.index];
                let title: SharedString = match &self.rows[ranked.index] {
                    // A cluster is listed under its organization, an offered graph under its
                    // source.
                    Row::Graph(row) if let Some(title) = row.title(view, cx) => title,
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

    // The keys that move the highlight take the Graphs scope's panel with it: a field of the
    // row left gives the keyboard back, and its question ends ([`Self::follow_highlight`]).
    fn select_next(&mut self, _: &menu::SelectNext, window: &mut Window, cx: &mut Context<Self>) {
        if !self.matches.is_empty() {
            self.select((self.selected + 1) % self.matches.len(), cx);
            self.follow_highlight(window, cx);
        }
    }

    fn select_previous(
        &mut self,
        _: &menu::SelectPrevious,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.matches.is_empty() {
            let len = self.matches.len();
            self.select((self.selected + len - 1) % len, cx);
            self.follow_highlight(window, cx);
        }
    }

    fn select_first(&mut self, _: &menu::SelectFirst, window: &mut Window, cx: &mut Context<Self>) {
        self.select(0, cx);
        self.follow_highlight(window, cx);
    }

    fn select_last(&mut self, _: &menu::SelectLast, window: &mut Window, cx: &mut Context<Self>) {
        self.select(self.matches.len().saturating_sub(1), cx);
        self.follow_highlight(window, cx);
    }

    /// Esc: ends the question the Graphs scope's panel asks, when it asks one, and the palette
    /// stays; else closes the palette.
    fn cancel(&mut self, _: &menu::Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.cancel_question(window, cx) {
            return;
        }
        cx.emit(DismissEvent);
    }

    /// ↵: the Graphs scope's panel first, when it asks a question or one of its fields has the
    /// keyboard; else the highlighted row.
    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirm_panel(window, cx) {
            return;
        }
        self.run_selected(false, window, cx);
    }

    /// ⌘ Enter: as Enter, and a thing's tab is kept rather than the preview. While the Graphs
    /// scope's panel asks a question it opens nothing: the question is answered first.
    fn secondary_confirm(
        &mut self,
        _: &menu::SecondaryConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.follow_highlight(window, cx);
        if self.removal_asked().is_some() {
            return;
        }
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
                "stored · writes".into()
            } else {
                "stored".into()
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
        Some(
            studio_ui::ds::inset_slice(edge, ROW_HEIGHT, cx)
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
                description: Some(description),
                ..
            } => Some(description.clone().into()),
            Row::Stored { .. } => {
                Some("Open this stored query in a tab, to run on the server.".into())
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
    };
    if !window.is_action_available(&open(""), cx) {
        return;
    }
    let session = session.read(cx);
    let Loadable::Loaded(queries) = &session.stored_queries else {
        return;
    };
    for query in queries.iter() {
        candidates.push(Candidate {
            label: query.name.clone(),
            key: format!("stored-query:{}", query.name),
            group: Group::Query,
        });
        rows.push(Row::Stored {
            action: {
                let open = open(&query.name);
                Opens::new(move |keep| {
                    Box::new(OpenStoredQuery {
                        preview: !keep,
                        ..open.clone()
                    })
                })
            },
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
    let open = |id: String| OpenSavedView { id, preview: false };
    if !window.is_action_available(&open(String::new()), cx) {
        return;
    }
    let graph = session.read(cx).overrides_key();
    let Some(settings) = cx.try_global::<studio_settings::StudioSettings>() else {
        return;
    };
    for view in settings.graph_views(&graph) {
        candidates.push(Candidate {
            label: view.name().to_owned(),
            key: format!("view:{}", view.key()),
            group: Group::View,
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
        // The Graphs scope's fields and question stay with the row they are for, however the
        // highlight came to move (a key, text typed, a row gone from the list).
        self.follow_highlight(window, cx);
        // The selected row's panel under the list, one for every scope: a graph's (what fixes
        // it, its name and removal), or what any other row does.
        let graph_panel = self.render_graph_panel(window, cx);
        self.release_hidden_field(window, cx);
        let panel = graph_panel.or_else(|| {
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
        // ↵'s hint says what it does here: the Graphs scope's depends on the row, and in any
        // scope on the panel's question and field ([`Self::enter_says`]).
        let (enter, new_window) =
            if self.mode == Mode::Picker(Scope::Graphs) || self.panel_takes_enter(window, cx) {
                self.enter_says(window, cx)
                    .map_or((None, false), |(says, opens)| (Some(says), opens))
            } else {
                (Some("Select"), false)
            };
        // Esc ends the panel's question while it asks one, and closes the palette otherwise.
        let escape = if self.removal_asked().is_some() {
            "Cancel"
        } else {
            "Close"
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
            .child(hint(&menu::Cancel, escape));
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
    use studio_actions::workspace::{OpenListedGraph, RemoveListedGraph};
    use studio_workspace::open_failure::{self, OpenFailure};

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
                .on_action(|_: &OpenListedGraph, _, cx| cx.default_global::<Heard>().opened += 1)
                .on_action(|_: &RemoveListedGraph, _, cx| cx.default_global::<Heard>().removed += 1)
                .children(self.palette.clone())
        }
    }

    /// What the window heard of the graph list's actions: a graph asked to open, and one asked
    /// to leave the list.
    #[derive(Default)]
    struct Heard {
        opened: usize,
        removed: usize,
    }

    impl gpui::Global for Heard {}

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
                    name: Some("Founders".into()),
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
                })
            );
            assert_eq!(
                palette.selected_description().as_deref(),
                Some("People with a title")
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
                graph_store::operator_file::OperatorFile::default(),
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

    /// Graphs lists the list's graph by where it lives and one way to add more; Add lists the
    /// server's other graph under its source, and an address typed in Graphs is carried there.
    #[gpui::test]
    async fn graphs_lists_your_graphs_and_add_what_the_sources_offer(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        assert_eq!(
            listed(&palette, cx),
            vec!["graph:server:https://server.test/knowledge", "show:add"]
        );
        let label = palette.read_with(cx, |palette, _| {
            palette.candidates[palette.matches[0].index].label.clone()
        });
        assert_eq!(label, "knowledge · server.test");
        palette.update_in(cx, |palette, window, cx| {
            palette.show_view(graphs::View::Add, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            listed(&palette, cx),
            vec!["show:graphs", "offer:server:https://server.test/notes"]
        );
        let title = palette.read_with(cx, |palette, cx| {
            palette.layout(cx).iter().find_map(|shown| match shown {
                Shown::Label { text, .. } if text.starts_with("From") => Some(text.clone()),
                _ => None,
            })
        });
        assert_eq!(title.as_deref(), Some("From server.test"));
        palette.update_in(cx, |palette, window, cx| {
            palette.show_view(graphs::View::Graphs, window, cx)
        });
        type_text(&palette, "https://graphs.example.com", cx);
        assert_eq!(listed(&palette, cx), vec!["show:add"]);
        palette.update_in(cx, |palette, window, cx| {
            palette.run_selected(false, window, cx)
        });
        let text = palette.read_with(cx, |palette, cx| palette.query.read(cx).text(cx));
        assert_eq!(
            text, "https://graphs.example.com",
            "the address goes to Add"
        );
        assert_eq!(
            listed(&palette, cx).first().map(String::as_str),
            Some("add-address")
        );
    }

    /// Graphs lists the graphs Studio's environment server serves, which are in no list, and ↵
    /// opens one without adding it (spec 053, rule 6; agent stress test, 2026-12-17: a server
    /// started on `blank` offered no way to its `schemaonly`).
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
        palette.update_in(cx, |palette, window, cx| {
            palette.run_selected(false, window, cx)
        });
        cx.run_until_parked();
        let entries = cx.update(|_, cx| ConnectionRegistry::global(cx).read(cx).entries().len());
        assert_eq!(entries, 0, "nothing is added to the list");
    }

    /// A server that asks for a token before it lists its graphs is a row of Add, under its
    /// source, marked so; its panel holds the token field and Connect, as a listed graph's does.
    #[gpui::test]
    async fn add_lists_a_server_that_asks_for_a_token(cx: &mut TestAppContext) {
        listed_server(true, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        palette.update_in(cx, |palette, window, cx| {
            palette.show_view(graphs::View::Add, window, cx)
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

    /// ↵ on a graph offered adds it to the list and opens it.
    #[gpui::test]
    async fn an_offered_graph_is_added_and_opened(cx: &mut TestAppContext) {
        listed_server(false, cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        palette.update_in(cx, |palette, window, cx| {
            palette.show_view(graphs::View::Add, window, cx)
        });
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

    /// By cluster lists each organization's clusters under its name, says why an organization
    /// shows none, and draws a cluster's panel.
    #[gpui::test]
    async fn by_cluster_lists_clusters_and_manages_one(cx: &mut TestAppContext) {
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
            palette.show_view(graphs::View::Clusters, window, cx)
        });
        cx.run_until_parked();
        let rows = listed(&palette, cx);
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert_eq!(rows[0], "show:graphs");
        assert!(
            rows[1].starts_with("cluster:") && rows[1].ends_with("/org_1/01C"),
            "{rows:?}"
        );
        assert_eq!(rows[2], "note:Quiet:No clusters yet");
        // A read the control plane refused offers what ends it.
        assert_eq!(rows[3], "note:Refused:Refused's clusters could not be read");
        palette.update_in(cx, |palette, _, cx| palette.select(3, cx));
        cx.run_until_parked();
        assert_eq!(
            palette.update_in(cx, |palette, window, cx| palette.enter_says(window, cx)),
            Some(("Sign in with another account", false))
        );
        palette.update_in(cx, |palette, _, cx| palette.select(2, cx));
        cx.run_until_parked();
        assert_eq!(
            palette.update_in(cx, |palette, window, cx| palette.enter_says(window, cx)),
            None,
            "a note with nothing to run runs nothing"
        );
        palette.update_in(cx, |palette, _, cx| palette.select(1, cx));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("palette-graph-panel").is_some(),
            "the cluster's panel is drawn"
        );
    }
    /// The keys of the menu as Studio's keymap binds them in the palette.
    fn bind_menu_keys(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.bind_keys([
                gpui::KeyBinding::new("down", menu::SelectNext, Some("CommandPalette")),
                gpui::KeyBinding::new("up", menu::SelectPrevious, Some("CommandPalette")),
                gpui::KeyBinding::new("enter", menu::Confirm, Some("CommandPalette")),
                gpui::KeyBinding::new("escape", menu::Cancel, Some("CommandPalette")),
                gpui::KeyBinding::new("cmd-enter", menu::SecondaryConfirm, Some("CommandPalette")),
            ])
        });
    }

    /// A registry whose list holds `graphs`, each a host and a graph id, on servers told apart
    /// by host: `locked.test` and `second.test` refuse every request but one carrying the token
    /// `good`, `silent.test` does not answer, and any other asks for nothing. Every server that
    /// answers lists `knowledge` and `notes`.
    fn listed_graphs(graphs: &[(&str, &str)], cx: &mut TestAppContext) {
        let http = FakeHttpClient::create(move |request| {
            let host = request.uri().host().unwrap_or_default().to_owned();
            let path = request.uri().path().to_owned();
            let token = request
                .headers()
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            async move {
                if host == "silent.test" {
                    return Err(std::io::Error::other("connection refused").into());
                }
                let locked = host == "locked.test" || host == "second.test";
                let (status, body) = if path.ends_with("/healthz") {
                    (
                        200,
                        json!({"status": "ok", "version": "0.14.0", "internal_schema_version": 16})
                            .to_string(),
                    )
                } else if locked && token.as_deref() != Some("Bearer good") {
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
        let addresses: Vec<_> = graphs
            .iter()
            .map(|(host, graph)| {
                graph_store::graph_list::Address::server(&format!("https://{host}"), *graph)
                    .expect("a server's address")
            })
            .collect();
        let mut list = graph_store::graph_list::GraphList::new();
        for address in &addresses {
            list.add(graph_store::graph_list::Entry::new(
                address.clone(),
                graph_store::graph_list::Origin::Manual,
            ));
        }
        cx.update(|cx| {
            let registry = ConnectionRegistry::init_with_for_tests(
                http,
                Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                list,
                graph_store::operator_file::OperatorFile::default(),
                cx,
            );
            registry.update(cx, |registry, cx| {
                for address in &addresses {
                    let connection = registry
                        .connection_for(address, cx)
                        .expect("a listed server's connection");
                    connection.update(cx, |c, cx| c.connect_if_idle(cx));
                }
            })
        });
        cx.run_until_parked();
    }

    /// A palette on the Graphs scope with the keyboard in its search field, as the workspace's
    /// modal layer leaves it, and the menu's keys bound.
    fn open_a_graph(cx: &mut TestAppContext) -> (Entity<CommandPalette>, &mut VisualTestContext) {
        bind_menu_keys(cx);
        let session = session(cx);
        let (palette, cx) = palette(Scope::Graphs, session, cx);
        palette.update_in(cx, |palette, window, cx| {
            window.focus(&palette.query.focus_handle(cx), cx)
        });
        cx.run_until_parked();
        (palette, cx)
    }

    /// What the Graphs scope shows and holds now: the highlighted row's key, what ↵ says, what
    /// the panel drew, the text in the search and in the token field, and which has the
    /// keyboard.
    struct Seen {
        row: Option<String>,
        enter: Option<&'static str>,
        drawn: graphs::Drawn,
        search: String,
        token: String,
        in_field: bool,
        in_search: bool,
    }

    impl Seen {
        /// The panel's button with `id`: its words, and whether it is off.
        fn button(&self, id: &str) -> Option<(&str, bool)> {
            self.drawn
                .buttons
                .iter()
                .find(|(button, _, _)| button == id)
                .map(|(_, label, off)| (label.as_str(), *off))
        }

        /// Whether the panel asks before removing a graph.
        fn asks(&self) -> bool {
            self.button("graph-remove-yes").is_some()
        }
    }

    fn seen(palette: &Entity<CommandPalette>, cx: &mut VisualTestContext) -> Seen {
        cx.run_until_parked();
        palette.update_in(cx, |palette, window, cx| {
            let state = palette.graphs.as_ref().expect("the Graphs scope's state");
            Seen {
                row: palette.selected_key(),
                enter: palette.enter_says(window, cx).map(|(says, _)| says),
                drawn: state.drawn.clone(),
                search: palette.query.read(cx).text(cx),
                token: state.token_text(cx),
                in_field: state.field_focused(window, cx),
                in_search: palette.query.focus_handle(cx).is_focused(window),
            }
        })
    }

    /// Clicks the panel's part a test finds by `selector`: a button by its id, a field.
    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is drawn"));
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// Counts the times `palette` closes.
    fn closes(palette: &Entity<CommandPalette>, cx: &mut VisualTestContext) -> Rc<Cell<usize>> {
        let closed = Rc::new(Cell::new(0));
        let count = closed.clone();
        cx.update(|_, cx| {
            cx.subscribe(palette, move |_, _: &DismissEvent, _| {
                count.set(count.get() + 1)
            })
            .detach()
        });
        closed
    }

    /// The report's keys after a refused token (spec 053, Corrections 37): the token typed in
    /// the panel's field is refused, then ↓, ↓, text and Esc. The next row has no token field.
    /// Before, the field took the keyboard at every draw of a refused row and kept it when the
    /// highlight left: on a row with no field the keys reached nothing, ↵ still said Connect,
    /// and Esc did not close.
    #[gpui::test]
    async fn after_a_refused_token_the_keys_still_move_filter_and_close(cx: &mut TestAppContext) {
        listed_graphs(
            &[("locked.test", "knowledge"), ("silent.test", "journal")],
            cx,
        );
        let (palette, cx) = open_a_graph(cx);
        let closed = closes(&palette, cx);
        let first = seen(&palette, cx);
        assert_eq!(first.drawn.status.as_deref(), Some("Needs a token"));
        assert!(first.in_search, "a row merely highlighted takes no key");
        // The person puts the keyboard in the field, types a token and sends it.
        click("graph-token", cx);
        cx.simulate_input("wrong");
        assert_eq!(seen(&palette, cx).enter, Some("Connect"));
        cx.simulate_keystrokes("enter");
        let refused = seen(&palette, cx);
        assert_eq!(refused.drawn.status.as_deref(), Some("Token refused"));
        assert!(
            refused.in_field,
            "the field has the keyboard again, for another token"
        );
        assert_eq!(refused.enter, Some("Connect"));
        // ↓: the highlight moves, and the field gives the keyboard back.
        cx.simulate_keystrokes("down");
        let next = seen(&palette, cx);
        assert_eq!(
            next.row.as_deref(),
            Some("graph:server:https://silent.test/journal")
        );
        assert_eq!(next.drawn.status.as_deref(), Some("Not answering"));
        assert!(!next.drawn.token, "this row has no token field");
        assert!(next.in_search && !next.in_field);
        assert_eq!(next.enter, Some("Open"), "↵ says what it does for this row");
        // ↓ again, then text: it filters.
        cx.simulate_keystrokes("down");
        assert_eq!(seen(&palette, cx).row.as_deref(), Some("show:add"));
        cx.simulate_input("kn");
        let typed = seen(&palette, cx);
        assert_eq!(typed.search, "kn");
        assert_eq!(
            listed(&palette, cx),
            vec!["graph:server:https://locked.test/knowledge"]
        );
        assert!(
            typed.in_search,
            "a refused row the filter lands on takes no key"
        );
        // Esc closes.
        cx.simulate_keystrokes("escape");
        assert_eq!(closed.get(), 1);
        assert_eq!(cx.update(|_, cx| cx.default_global::<Heard>().opened), 0);
    }

    /// The same keys where the next row asks for a token too: text typed after ↓ is the
    /// search's, never that row's token, and a token typed for one server and not sent does
    /// not follow the highlight to another's field. Before, the next row's field kept the
    /// keyboard and what was typed.
    #[gpui::test]
    async fn a_token_field_keeps_no_keys_and_no_text_for_the_next_row(cx: &mut TestAppContext) {
        listed_graphs(
            &[("locked.test", "knowledge"), ("second.test", "notes")],
            cx,
        );
        let (palette, cx) = open_a_graph(cx);
        let closed = closes(&palette, cx);
        click("graph-token", cx);
        cx.simulate_input("wrong");
        cx.simulate_keystrokes("enter");
        assert!(seen(&palette, cx).in_field);
        cx.simulate_keystrokes("down");
        let next = seen(&palette, cx);
        assert_eq!(
            next.row.as_deref(),
            Some("graph:server:https://second.test/notes")
        );
        assert!(next.drawn.token, "this row has a token field too");
        assert!(next.in_search && !next.in_field);
        assert_eq!(next.enter, Some("Open"));
        cx.simulate_keystrokes("down");
        cx.simulate_input("kn");
        let typed = seen(&palette, cx);
        assert_eq!((typed.search.as_str(), typed.token.as_str()), ("kn", ""));
        cx.simulate_keystrokes("escape");
        assert_eq!(closed.get(), 1);

        // A token typed for the first server and not sent is not the second's.
        type_text(&palette, "", cx);
        palette.update_in(cx, |palette, window, cx| {
            window.focus(&palette.query.focus_handle(cx), cx)
        });
        click("graph-token", cx);
        cx.simulate_input("for-the-first");
        assert_eq!(seen(&palette, cx).token, "for-the-first");
        cx.simulate_keystrokes("down");
        let moved = seen(&palette, cx);
        assert!(moved.drawn.token && moved.in_search);
        assert_eq!(moved.token, "", "the second server's field is empty");
    }

    /// While the panel asks before removing a graph, ↵ removes it and Esc ends the question,
    /// and neither opens the graph or closes the palette; the hint says so (spec 053,
    /// Corrections 37; constitution IV). Before, ↵ opened the graph and Esc closed the palette.
    #[gpui::test]
    async fn enter_answers_the_remove_question_and_escape_ends_it(cx: &mut TestAppContext) {
        listed_graphs(&[("open.test", "knowledge"), ("open.test", "notes")], cx);
        let (palette, cx) = open_a_graph(cx);
        let closed = closes(&palette, cx);
        let heard = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let heard = cx.default_global::<Heard>();
                (heard.opened, heard.removed)
            })
        };
        let resting = seen(&palette, cx);
        assert_eq!(resting.button("graph-remove"), Some(("Remove…", false)));
        assert_eq!(resting.enter, Some("Open"));

        // Esc ends the question: nothing is removed, opened or closed.
        click("graph-remove", cx);
        let asked = seen(&palette, cx);
        assert!(asked.asks());
        assert_eq!(
            asked.drawn.lines,
            [
                "Remove knowledge from your graphs? Its tabs and drafts on this computer are \
              deleted with it. This cannot be undone. The graph itself is not touched."
            ]
        );
        assert_eq!(asked.enter, Some("Remove"));
        cx.simulate_keystrokes("escape");
        assert!(!seen(&palette, cx).asks());
        assert_eq!((heard(cx), closed.get()), ((0, 0), 0));

        // ⌘↵ opens nothing while the question shows; moving the highlight ends it.
        click("graph-remove", cx);
        cx.simulate_keystrokes("cmd-enter");
        assert!(seen(&palette, cx).asks());
        assert_eq!((heard(cx), closed.get()), ((0, 0), 0));
        cx.simulate_keystrokes("down up");
        let back = seen(&palette, cx);
        assert!(
            !back.asks(),
            "the question does not wait on a row the highlight left"
        );
        assert_eq!(back.enter, Some("Open"));

        // ↵ removes, and only then; the button does the same.
        click("graph-remove", cx);
        cx.simulate_keystrokes("enter");
        assert_eq!((heard(cx), closed.get()), ((0, 1), 0));
        assert!(!seen(&palette, cx).asks());
        click("graph-remove", cx);
        click("graph-remove-yes", cx);
        assert_eq!((heard(cx), closed.get()), ((0, 2), 0));
        // With no question, ↵ opens the graph as before.
        cx.simulate_keystrokes("enter");
        assert_eq!((heard(cx), closed.get()), ((1, 2), 1));
    }

    /// When a row leaves the list, the highlight stays where it was, on the row that took its
    /// place: a second ↵ after a removal never lands on the first graph of the list.
    #[gpui::test]
    async fn the_highlight_stays_in_place_when_its_row_is_removed(cx: &mut TestAppContext) {
        listed_graphs(
            &[
                ("open.test", "ledger"),
                ("open.test", "knowledge"),
                ("open.test", "notes"),
            ],
            cx,
        );
        let (palette, cx) = open_a_graph(cx);
        cx.simulate_keystrokes("down");
        assert_eq!(
            seen(&palette, cx).row.as_deref(),
            Some("graph:server:https://open.test/ledger")
        );
        cx.update(|_, cx| {
            let address =
                graph_store::graph_list::Address::server("https://open.test", "ledger").unwrap();
            ConnectionRegistry::global(cx)
                .update(cx, |registry, cx| registry.remove_entry(&address, cx))
        });
        assert_eq!(
            seen(&palette, cx).row.as_deref(),
            Some("graph:server:https://open.test/notes"),
            "the row that took its place, not the first"
        );
    }

    /// Every graph of the list can be renamed and removed, whatever it needs: one that asks
    /// for a token, one whose token was refused and one that does not answer offer Rename… and
    /// Remove… beside the fix (spec 053, Corrections 37). Before, they offered the fix alone,
    /// so a graph that would never connect again could not leave the list.
    #[gpui::test]
    async fn a_graph_that_cannot_connect_can_be_renamed_and_removed(cx: &mut TestAppContext) {
        listed_graphs(
            &[("locked.test", "knowledge"), ("silent.test", "journal")],
            cx,
        );
        let (palette, cx) = open_a_graph(cx);
        let offers = |seen: &Seen| {
            (
                seen.drawn.status.clone().unwrap_or_default(),
                seen.button("graph-name")
                    .map(|(label, off)| (label.to_owned(), off)),
                seen.button("graph-remove")
                    .map(|(label, off)| (label.to_owned(), off)),
            )
        };
        let both = (
            Some(("Rename…".to_owned(), false)),
            Some(("Remove…".to_owned(), false)),
        );
        let needs = seen(&palette, cx);
        assert_eq!(
            offers(&needs),
            ("Needs a token".into(), both.0.clone(), both.1.clone())
        );
        assert!(needs.drawn.token, "beside its fix, the token field");
        click("graph-token", cx);
        cx.simulate_input("wrong");
        cx.simulate_keystrokes("enter");
        let refused = seen(&palette, cx);
        assert_eq!(
            offers(&refused),
            ("Token refused".into(), both.0.clone(), both.1.clone())
        );
        cx.simulate_keystrokes("down");
        let silent = seen(&palette, cx);
        assert_eq!(
            offers(&silent),
            ("Not answering".into(), both.0.clone(), both.1.clone())
        );
        assert_eq!(silent.button("graph-offer-0"), Some(("Try again", false)));
        // And it does leave the list: Remove… asks, ↵ answers.
        click("graph-remove", cx);
        assert_eq!(
            seen(&palette, cx).drawn.lines,
            [
                "Remove journal from your graphs? Its tabs and drafts on this computer are deleted \
              with it. This cannot be undone. The graph itself is not touched."
            ]
        );
        cx.simulate_keystrokes("enter");
        assert_eq!(cx.update(|_, cx| cx.default_global::<Heard>().removed), 1);
        // Rename… shows the name field, which the highlight leaving takes the keyboard from.
        click("graph-name", cx);
        let naming = seen(&palette, cx);
        assert!(naming.in_field);
        assert_eq!(naming.enter, Some("Save"));
        cx.simulate_keystrokes("up");
        let left = seen(&palette, cx);
        assert!(left.in_search && !left.in_field);
        assert_eq!(left.enter, Some("Open"));
    }

    /// Remove is off while a window has the graph open, or is opening with it, and says why on
    /// itself, not only in a tooltip (spec 053, the panel's rule 4); Rename stays. A click on
    /// it asks nothing.
    #[gpui::test]
    async fn remove_is_off_and_says_why_while_a_window_has_the_graph(cx: &mut TestAppContext) {
        listed_graphs(&[("open.test", "knowledge"), ("open.test", "notes")], cx);
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        // Another window has knowledge open, and one is opening with notes.
        let connection = cx.update(|cx| {
            ConnectionRegistry::global(cx)
                .read(cx)
                .connections
                .first()
                .cloned()
                .expect("the listed server's connection")
        });
        let open = cx
            .new(|cx| GraphSession::new(connection.clone(), "knowledge".into(), "main".into(), cx));
        let (workspace, window) = cx.add_window_view(Workspace::new);
        workspace.update_in(window, |workspace, window, cx| {
            workspace.set_session(open, window, cx)
        });
        cx.update(|cx| {
            studio_workspace::graph_windows::reserve(
                graph_store::GraphEndpoint::of(&connection, "notes", cx),
                graph_store::graph_list::Address::server("https://open.test", "notes").unwrap(),
                cx,
            )
        });
        let (palette, cx) = open_a_graph(cx);
        let held = seen(&palette, cx);
        assert_eq!(held.drawn.status.as_deref(), Some("Open in another window"));
        assert_eq!(
            held.button("graph-remove"),
            Some(("Remove (close knowledge in its window first)", true))
        );
        assert_eq!(held.button("graph-name"), Some(("Rename…", false)));
        cx.simulate_keystrokes("down");
        let opening = seen(&palette, cx);
        assert_eq!(
            opening.drawn.status.as_deref(),
            Some("Opening in a new window")
        );
        assert_eq!(
            opening.button("graph-remove"),
            Some(("Remove (close notes in its window first)", true))
        );
        click("graph-remove", cx);
        assert!(!seen(&palette, cx).asks(), "an off button asks nothing");
    }

    /// A control plane and its sign-in service as `FakeHttpClient` serves them: the sign-in
    /// details answer while `answers` is set, and fail otherwise.
    fn control_plane(answers: Arc<AtomicBool>) -> Arc<dyn http_client::HttpClient> {
        FakeHttpClient::create(move |request| {
            let url = request.uri().to_string();
            let answers = answers.load(Ordering::SeqCst);
            async move {
                let body = if !answers {
                    None
                } else if url == "https://control.test/.well-known/oauth-protected-resource" {
                    Some(json!({
                        "resource": "https://control.test",
                        "authorization_servers": ["https://id.test"],
                        "bearer_methods_supported": ["header"],
                    }))
                } else if url == "https://id.test/.well-known/oauth-authorization-server" {
                    Some(json!({
                        "issuer": "https://id.test",
                        "authorization_endpoint": "https://id.test/authorize",
                        "token_endpoint": "https://id.test/token",
                        "code_challenge_methods_supported": ["S256"],
                        "client_id_metadata_document_supported": true,
                    }))
                } else {
                    None
                };
                let (status, body) = match body {
                    Some(body) => (200, body.to_string()),
                    None if answers => (404, "{}".to_owned()),
                    None => (503, "{}".to_owned()),
                };
                Ok(Response::builder()
                    .status(status)
                    .body(AsyncBody::from(body))
                    .unwrap())
            }
        })
    }

    /// The sign-in row says how its control plane's sign-in goes (spec 053, Corrections 37):
    /// signed out, under way in the browser with Cancel, and one that could not start or did
    /// not go through with its reason and Try again, in the words a graph's page uses
    /// (`open_failure::sign_in_page`). The sign-in is the registry's own, against a fake
    /// control plane and sign-in service; no browser opens. Before, the row said "Sign in"
    /// whatever happened.
    #[gpui::test]
    async fn the_sign_in_row_says_how_the_sign_in_goes(cx: &mut TestAppContext) {
        // The sign-in listens on a loopback port for the browser's return.
        cx.executor().allow_parking();
        let answers = Arc::new(AtomicBool::new(false));
        let plane = cx.update(|cx| {
            let registry = ConnectionRegistry::init_with_for_tests(
                control_plane(answers.clone()),
                Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                graph_store::graph_list::GraphList::new(),
                graph_store::operator_file::OperatorFile::default(),
                cx,
            );
            registry.update(cx, |registry, cx| {
                registry.hold_cloud_for_tests("https://control.test", cx)
            })
        });
        cx.run_until_parked();
        let (palette, cx) = open_a_graph(cx);
        let rows = listed(&palette, cx);
        assert!(rows[0].starts_with("sign-in:"), "{rows:?}");
        let row = |palette: &Entity<CommandPalette>, cx: &mut VisualTestContext| {
            let seen = seen(palette, cx);
            let (state, end) =
                palette.read_with(cx, |palette, _| match palette.selected_graph_row() {
                    Some(row @ graphs::GraphRow::SignIn { state, .. }) => {
                        (state.clone(), row.end())
                    }
                    _ => panic!("the sign-in row is highlighted"),
                });
            (state, end, seen)
        };
        // What a graph's page says of the same state, for a graph of one of its clusters.
        let page = |state: &OpenFailure| {
            open_failure::sign_in_page(state, "Omnigraph Cloud", Some("gtm")).expect("a sign-in's")
        };

        // Signed out.
        let (state, end, out) = row(&palette, cx);
        assert_eq!(state, OpenFailure::PlaneSignedOut);
        assert_eq!(end, ("Sign in".to_owned(), false));
        assert_eq!(out.drawn.status, None);
        assert_eq!(
            out.drawn.lines,
            [
                "Signs in to Omnigraph Cloud in your browser: its organizations' clusters are then \
              listed."
            ]
        );
        assert_eq!(out.button("sign-in-offer-0"), Some(("Sign in", false)));
        assert_eq!(out.enter, Some("Sign in"));

        // ↵ while its sign-in details cannot be read: it failed, and the row says why.
        cx.simulate_keystrokes("enter");
        let (state, end, failed) = row(&palette, cx);
        let OpenFailure::PlaneSignInFailed { why } = &state else {
            panic!("the sign-in failed: {state:?}");
        };
        assert!(
            why.starts_with("Omnigraph Cloud's sign-in details could not be read"),
            "{why}"
        );
        assert_eq!(end, ("Sign-in failed".to_owned(), true));
        assert_eq!(failed.drawn.status.as_deref(), Some("Sign-in failed"));
        assert_eq!(failed.drawn.lines, std::slice::from_ref(why));
        assert_eq!(failed.button("sign-in-offer-0"), Some(("Try again", false)));
        assert_eq!(failed.enter, Some("Try again"));
        assert_eq!(page(&state).text, *why, "the page's words");
        assert_eq!(cx.opened_url(), None, "no browser was opened");

        // Try again, with the service answering: under way, in the browser.
        answers.store(true, Ordering::SeqCst);
        cx.simulate_keystrokes("enter");
        let (state, end, waiting) = row(&palette, cx);
        assert_eq!(state, OpenFailure::PlaneSigningIn);
        assert_eq!(end, ("Signing in".to_owned(), true));
        assert_eq!(waiting.drawn.status.as_deref(), Some("Signing in"));
        assert_eq!(
            waiting.drawn.lines,
            [
                "Finish signing in in your browser. Its organizations' clusters are listed once you \
              have."
            ]
        );
        assert_eq!(waiting.button("sign-in-offer-0"), Some(("Cancel", false)));
        assert_eq!(
            waiting.enter, None,
            "↵ starts no sign-in over the one under way"
        );
        assert!(
            page(&state)
                .text
                .starts_with("Finish signing in in your browser. "),
            "the page's words"
        );
        assert!(
            cx.opened_url()
                .is_some_and(|url| url.starts_with("https://id.test/authorize?")),
            "the sign-in page was handed to the browser"
        );

        // Cancel: signed out again.
        click("sign-in-offer-0", cx);
        let (state, _, cancelled) = row(&palette, cx);
        assert_eq!(state, OpenFailure::PlaneSignedOut);
        assert_eq!(cancelled.enter, Some("Sign in"));

        // A sign-in nobody finishes in the browser ends, and says so.
        cx.simulate_keystrokes("enter");
        assert_eq!(row(&palette, cx).0, OpenFailure::PlaneSigningIn);
        cx.executor().advance_clock(Duration::from_secs(6 * 60));
        let (state, end, lapsed) = row(&palette, cx);
        assert_eq!(
            state,
            OpenFailure::PlaneSignInFailed {
                why: "The sign-in was not finished within five minutes.".into()
            }
        );
        assert_eq!(end, ("Sign-in failed".to_owned(), true));
        assert_eq!(lapsed.button("sign-in-offer-0"), Some(("Try again", false)));

        // Signed in, the row goes: there is nothing to sign in to.
        plane.update(cx, |plane, cx| {
            plane.signed_in_for_test(Vec::new(), Vec::new(), cx)
        });
        cx.run_until_parked();
        let rows = listed(&palette, cx);
        assert!(
            !rows.iter().any(|key| key.starts_with("sign-in:")),
            "{rows:?}"
        );
    }
}
