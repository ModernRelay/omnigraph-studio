//! Every action Studio defines, and when an app-wide one is offered ([`offered`]). Doc
//! comments on actions become palette descriptions.
//!
//! Layer 0 (`docs/architecture.md`). Plan: `specs/002-app-shell/plan.md`.
//!
//! Each action appears in the command palette wherever it is available, and each one without
//! arguments has a default binding in `assets/keymaps/`, except the few that are rare or
//! destructive, as in Zed. The keymap test (`crates/studio/tests/keymaps.rs`) lists those.

/// What a tab shows, in any of its views (spec 020): the answer to "what?", which the sidebar's
/// rows are made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Thing {
    /// The graph's schema, as a map or as source text.
    Schema,
    /// A node type or an edge type, by name.
    Type(String),
    /// One node.
    Node { type_name: String, id: String },
    /// A branch, by name.
    Branch(String),
    /// One commit, by id.
    Commit(String),
}

impl Thing {
    /// The views `go_to` can open for this kind of thing, the first being the one it opens
    /// when asked for none. A link names a view only among these ([`Link::thing`]), so what
    /// a tab says it shows is what opening its link shows.
    pub fn views(&self) -> &'static [ViewKind] {
        match self {
            Thing::Schema => &[ViewKind::Map, ViewKind::Source],
            Thing::Type(_) => &[ViewKind::Table, ViewKind::Cards],
            Thing::Node { .. } => &[
                ViewKind::Page,
                ViewKind::Tree,
                ViewKind::Canvas,
                ViewKind::History,
            ],
            Thing::Branch(_) => &[ViewKind::Review, ViewKind::History],
            Thing::Commit(_) => &[ViewKind::History],
        }
    }

    /// The one verb for going to a thing, whoever asks (a sidebar row, a palette hit, a link, a
    /// relationship): the action that activates its tab where it is open, and otherwise opens
    /// it in the pane's preview slot, or, with `keep`, in a tab of its own. `view` is the way
    /// to see it, one of [`Self::views`]; any other opens the first. `at_commit` holds a node
    /// or type at a commit, read-only. Whether the tab it comes from stays is the caller's
    /// (the view strip keeps it); a replaced preview is a place on the Trail.
    pub fn go_to(
        &self,
        view: Option<ViewKind>,
        at_commit: Option<&str>,
        keep: bool,
    ) -> Box<dyn gpui::Action> {
        let preview = !keep;
        let at_commit = at_commit.map(str::to_owned);
        let view = view
            .filter(|view| self.views().contains(view))
            .unwrap_or(self.views()[0]);
        match (self, view) {
            (Thing::Schema, ViewKind::Source) => Box::new(graph::OpenSource {
                type_name: None,
                preview,
            }),
            (Thing::Schema, _) => Box::new(graph::OpenMap { preview }),
            (Thing::Type(type_name), ViewKind::Cards) => Box::new(graph::ShowSetInCards {
                title: type_name.clone(),
                type_name: type_name.clone(),
                filters: None,
                sort: None,
                ids: None,
                cover: None,
                at_commit,
                snapshot: None,
                select: None,
                preview,
            }),
            (Thing::Type(type_name), _) => Box::new(graph::OpenType {
                type_name: type_name.clone(),
                at_commit,
                filter_id: None,
                via: None,
                preview,
                filters: None,
                separate: false,
            }),
            (Thing::Node { type_name, id }, view) => {
                let (type_name, id) = (type_name.clone(), id.clone());
                match view {
                    ViewKind::Tree => Box::new(graph::ShowNodeInTree {
                        type_name,
                        id,
                        at_commit,
                        preview,
                    }),
                    ViewKind::Canvas => Box::new(graph::ShowNodeOnCanvas {
                        type_name,
                        id,
                        at_commit,
                        preview,
                    }),
                    ViewKind::History => Box::new(graph::ShowNodeHistory {
                        type_name,
                        id,
                        preview,
                    }),
                    _ => Box::new(graph::OpenNodePage::new(type_name, id, at_commit, preview)),
                }
            }
            (Thing::Branch(branch), ViewKind::History) => Box::new(graph::OpenBranchHistory {
                branch: branch.clone(),
                preview,
            }),
            (Thing::Branch(branch), _) => Box::new(graph::OpenBranch {
                branch: branch.clone(),
                preview,
            }),
            (Thing::Commit(commit_id), _) => Box::new(graph::OpenCommit {
                commit_id: commit_id.clone(),
                preview,
            }),
        }
    }
}

/// What Copy Link carries for a tab, and what a link opens (navigation.md, R6): a thing in a
/// view, held at a commit or not; or a query by its text, since a scratch query has no name to
/// find it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Thing {
        thing: Thing,
        view: Option<ViewKind>,
        at_commit: Option<String>,
    },
    Query {
        text: String,
    },
}

impl Link {
    /// A link to a thing in a view, held at a commit or not; a view the thing cannot open
    /// ([`Thing::views`]) is left out, so the link opens what the tab it came from said.
    pub fn thing(thing: Thing, view: Option<ViewKind>, at_commit: Option<String>) -> Self {
        let view = view.filter(|view| thing.views().contains(view));
        Link::Thing {
            thing,
            view,
            at_commit,
        }
    }
}

/// One way to see a thing (spec 020): the answer to "how?". Each is a tab of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewKind {
    Table,
    Page,
    Tree,
    Canvas,
    Map,
    Source,
    Review,
    History,
    /// A type's nodes as cards (spec 048).
    Cards,
}

impl ViewKind {
    /// The name a link gives the view (`view=tree`), as lower case of its label.
    pub fn slug(self) -> String {
        self.label().to_lowercase()
    }

    /// The view a link names; `None` for a name no view has.
    /// Every kind. A test walks it with an exhaustive `match`, so a kind added without a place
    /// here fails to compile there, and its links parse ([`Self::from_slug`]).
    pub const ALL: [ViewKind; 9] = [
        ViewKind::Table,
        ViewKind::Page,
        ViewKind::Tree,
        ViewKind::Canvas,
        ViewKind::Map,
        ViewKind::Source,
        ViewKind::Review,
        ViewKind::History,
        ViewKind::Cards,
    ];

    /// The view a link names. `gallery`, the name Cards had before spec 048, still names Cards,
    /// so a link copied from a Gallery tab opens.
    pub fn from_slug(slug: &str) -> Option<Self> {
        if slug == "gallery" {
            return Some(Self::Cards);
        }
        Self::ALL.into_iter().find(|kind| kind.slug() == slug)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Table => "Table",
            Self::Page => "Page",
            Self::Tree => "Tree",
            Self::Canvas => "Canvas",
            Self::Map => "Map",
            Self::Source => "Source",
            Self::Review => "Review",
            Self::History => "History",
            Self::Cards => "Cards",
        }
    }
}

/// One entry of a tab's view strip: a view of what the tab shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewLink {
    pub kind: ViewKind,
    /// The view this tab is.
    pub current: bool,
    /// Why this view cannot open now; it stays in the strip, which does not shift.
    pub disabled: Option<&'static str>,
    /// What it will open, in words ("Walk from Ada"), as its tooltip.
    pub says: Option<String>,
}

impl ViewLink {
    pub fn current(kind: ViewKind) -> Self {
        Self {
            kind,
            current: true,
            disabled: None,
            says: None,
        }
    }

    pub fn to(kind: ViewKind) -> Self {
        Self {
            kind,
            current: false,
            disabled: None,
            says: None,
        }
    }

    pub fn disabled_because(kind: ViewKind, reason: &'static str) -> Self {
        Self {
            kind,
            current: false,
            disabled: Some(reason),
            says: None,
        }
    }

    /// What this link will open, in words.
    pub fn saying(mut self, says: impl Into<String>) -> Self {
        self.says = Some(says.into());
        self
    }
}

/// A node by its type and id, as an action that names nodes takes it.
#[derive(
    Clone, Debug, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize, schemars::JsonSchema,
)]
pub struct NodeId {
    pub type_name: String,
    pub id: String,
}

/// An expansion of several nodes' neighbourhoods, as the canvas and the tree take it:
/// the nodes (none: the marked nodes, else the selected one), the relationships to open
/// (`out:WorksAt`, `in:Knows`; none: every one), how deep, and how many of each relationship's
/// neighbours a second level opens and a canvas draws.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema)]
pub struct Expansion {
    #[serde(default)]
    pub nodes: Vec<NodeId>,
    /// Relationship names with their direction from the node: `out:WorksAt`, `in:Knows`.
    #[serde(default)]
    pub relationships: Option<Vec<String>>,
    /// 1 opens the nodes' relationships; 2 also opens those of the neighbours they read.
    #[serde(default = "one")]
    pub depth: u8,
    /// How many of each relationship's neighbours are drawn and go on to the second level;
    /// none: the canvas's own step.
    #[serde(default)]
    pub limit_per_relationship: Option<usize>,
    /// Open it though it is past what is opened without asking, as the person's answer to
    /// the question would.
    #[serde(default)]
    pub confirm: bool,
}

fn one() -> u8 {
    1
}

pub mod workspace {
    use gpui::{Action, actions};
    use schemars::JsonSchema;
    use serde::Deserialize;

    /// Show or hide the inspector, the right dock: what the active tab has selected (spec 020).
    /// Space in a table, a tree and a canvas, which each had an action of their own for it.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(
        namespace = studio,
        deprecated_aliases = [
            "studio_table::PeekRow",
            "studio_tree::PeekSelected",
            "studio_canvas::PeekSelected"
        ]
    )]
    pub struct ToggleInspector;

    /// Open the active tab's view at this place in its view strip.
    #[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio)]
    pub struct OpenViewAt {
        pub index: usize,
        /// In a pane to the right.
        #[serde(default)]
        pub beside: bool,
    }

    actions!(
        studio,
        [
            /// Open the command palette.
            ToggleCommandPalette,
            /// Find a node by its id or name.
            GoTo,
            /// Show Omnigraph Studio's version.
            About,
            /// Open Studio's settings.
            OpenSettings,
            /// Switch the window's graph to another branch.
            SwitchBranch,
            /// Open a new window.
            NewWindow,
            /// Show the keyboard shortcuts.
            ShowKeyBindings,
            /// Show Studio's log file in the file manager.
            RevealLog,
            /// Step GPUI's frame-time overlay through its views and off again, in a build
            /// with the `perf` feature.
            ToggleFrameOverlay,
            /// Go back to the previous location.
            GoBack,
            /// Go forward to the next location.
            GoForward,
            /// Quit Studio.
            Quit,
            /// Close the active tab.
            CloseActiveItem,
            /// Activate the next tab.
            ActivateNextItem,
            /// Activate the previous tab.
            ActivatePreviousItem,
            /// Show or hide the sidebar, the left dock.
            ToggleSidebar,
            /// Show or hide the bottom panel: nodes, history and the activity log.
            ToggleActivity,
            /// Zoom the active pane over the document area, or end a zoom.
            ToggleZoom,
            /// Show the active tab alone, full screen, to write without distractions; again
            /// (or Escape) to bring the window back.
            ToggleFocusMode,
            /// Connect to a server or open a graph.
            OpenGraph,
            /// Read the open graph's schema, branches and counts again, and the view in
            /// focus; connect again to a server that did not answer.
            Refresh,
            /// Copy a link to the node the tab shows, or else to its graph and branch: it opens
            /// the same place in a Studio that knows the server, and carries no token.
            CopyLink,
            /// Make text one size larger, in the interface and the query editor, and keep it:
            /// zoom in. Rows, columns and panels keep their size.
            IncreaseFontSize,
            /// Make text one size smaller, in the interface and the query editor, and keep
            /// it: zoom out. Rows, columns and panels keep their size.
            DecreaseFontSize,
            /// Put the interface's and the query editor's text back at their default sizes.
            ResetFontSize,
        ]
    );

    /// Join the Omnigraph Cloud waitlist: opens its page on omnigraph.dev in the browser.
    /// Studio sends nothing itself. Offered while Omnigraph Cloud is on at its own address and
    /// no sign-in there is in an organization (spec 047).
    #[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio)]
    #[serde(default)]
    pub struct JoinCloudWaitlist {
        /// The place in Studio it is chosen from, which the page's address names: `help`
        /// (the menu, the palette and the key) when empty, or `copy-link`.
        pub from: Option<String>,
    }

    /// Open an `omnigraph-studio://` link: a graph, a node, or a query to read. A link never
    /// runs a query or writes, and adds a graph to your list only after asking.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct OpenLink {
        pub url: String,
    }

    /// Open a graph of your list, by its address's key (spec 053): in this window, or in a
    /// window of its own with `new_window`. A graph a window has open already is shown there.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct OpenListedGraph {
        pub key: String,
        #[serde(default)]
        pub new_window: bool,
    }

    /// Take a graph out of your list, by its address's key, and delete what Studio keeps of it
    /// on this computer: its tabs, drafts and saved queries. The graph itself is not touched.
    /// Asked first, where it is offered.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct RemoveListedGraph {
        pub key: String,
    }

    /// Give a graph of your list the address its source names now (spec 053, a changed
    /// source), by its address's key; what Studio keeps of it moves with it.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct UpdateListedGraph {
        pub key: String,
    }

    /// Show a panel in its dock and give it the keyboard: `types`, `queries`, `branches`,
    /// `commits`, `inspector`, `activity`.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct ActivatePanel {
        pub id: String,
    }

    /// Activate the tab at a position, counted from zero.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct ActivateItem {
        pub index: usize,
    }

    gpui::actions!(
        studio,
        [
            /// Activate the last tab.
            ActivateLastItem,
            /// Split the active pane, with a copy of the active tab on the right.
            SplitRight,
            /// Split the active pane, with a copy of the active tab below.
            SplitDown,
            /// Split the active pane, with a copy of the active tab on the left.
            SplitLeft,
            /// Split the active pane, with a copy of the active tab above.
            SplitUp,
            /// Move to the next pane of a split.
            ActivateNextPane,
            /// Move to the previous pane of a split.
            ActivatePreviousPane,
            /// Pin or unpin the active tab; pinned tabs come first and stay on "Close others".
            TogglePinTab,
            /// Keep the active preview tab, so the next preview opens beside it.
            KeepPreviewTab,
            /// Close every unpinned tab of the pane except the active one, keeping tabs with
            /// unsaved work.
            CloseOtherItems,
            /// Close every unpinned tab of the pane, keeping tabs with unsaved work.
            CloseAllItems,
            /// Show the next graph open in this window.
            ActivateNextGraph,
            /// Show the previous graph open in this window.
            ActivatePreviousGraph,
            /// Close the shown graph's tabs in this window; they come back when it is opened
            /// again.
            CloseGraph,
            /// Open the design system gallery: every token and component in the current window
            /// style. Debug builds only.
            OpenDesignSystem,
        ]
    );
}

pub mod palette {
    use gpui::{Action, actions};
    use schemars::JsonSchema;
    use serde::Deserialize;

    actions!(
        studio_palette,
        [
            /// Show the palette's next scope.
            NextScope,
            /// Show the palette's previous scope.
            PreviousScope,
        ]
    );

    /// Show one scope of the palette: 0 All, 1 Graphs, 2 Types, 3 Nodes, 4 Queries,
    /// 5 Branches, 6 Commands.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_palette)]
    pub struct ShowScope {
        pub index: usize,
    }
}

pub mod graph {
    use gpui::{Action, actions};
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    actions!(
        studio_graph,
        [
            /// Open a new query tab.
            NewQuery,
            /// Open the review of the current branch against main, where it is merged.
            ReviewBranch,
            /// Open the commit history.
            OpenHistory,
            /// Show what the active tab shows as a table.
            OpenAsTable,
            /// Show what the active tab shows as a page.
            OpenAsPage,
            /// Show what the active tab shows as a tree of its relationships.
            OpenAsTree,
            /// Show what the active tab shows on a canvas.
            OpenAsCanvas,
            /// Show the schema as a map.
            OpenAsMap,
            /// Show the schema's source.
            OpenAsSource,
            /// Show this branch's review against main.
            OpenAsReview,
            /// Show this branch's commits.
            OpenAsHistory,
            /// Create a branch from the current branch.
            CreateBranch,
            /// Delete the current branch.
            DeleteBranch,
        ]
    );

    /// Show what the active tab shows as cards.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_graph, deprecated_aliases = ["studio_graph::OpenAsGallery"])]
    pub struct OpenAsCards;

    /// Open a node or edge type's table.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenType {
        pub type_name: String,
        /// Read the table at this commit, read-only (spec 009); `None` reads the branch head.
        #[serde(default)]
        pub at_commit: Option<String>,
        /// Filter the table to this node id: the node itself, or with `via`, the nodes related
        /// to it through that relationship key (`in:WorksAt`).
        #[serde(default)]
        pub filter_id: Option<String>,
        #[serde(default)]
        pub via: Option<String>,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
        /// Filters a new table opens with, as a table saves them; an open table is left as it
        /// is, since it may hold other work.
        #[serde(default)]
        pub filters: Option<serde_json::Value>,
        /// With `filter_id`: open the filtered rows in a tab of their own, which can be closed,
        /// and leave the type's open table as it is.
        #[serde(default)]
        pub separate: bool,
    }

    /// Open the schema's map: the graph's types and how they relate, one type at a time.
    #[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph, deprecated_aliases = ["studio_graph::OpenOntology"])]
    pub struct OpenMap {
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }

    /// Open the schema's source, read-only; with a type, at its declaration.
    #[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph, deprecated_aliases = ["studio_graph::OpenSchema"])]
    pub struct OpenSource {
        #[serde(default)]
        pub type_name: Option<String>,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }

    /// One node of a query result or a table's selection.
    #[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema)]
    pub struct ResultNode {
        pub type_name: String,
        pub id: String,
        #[serde(default)]
        pub label: Option<String>,
    }

    /// Show a set of nodes in a tree, each a row that opens to its relationships: a table's rows
    /// under its filters, read a page at a time, or the nodes listed. It stays this set, whatever
    /// the table it came from does next.
    #[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct ShowSetInTree {
        /// The set in words, as its tab names it: "Person, Berlin".
        pub title: String,
        /// The type it reads, and the table it came from; none for a query's result.
        #[serde(default)]
        pub type_name: Option<String>,
        /// The filters it reads under, as a table keeps them.
        #[serde(default)]
        pub filters: Option<serde_json::Value>,
        /// The nodes it holds, when they are listed rather than read.
        #[serde(default)]
        pub nodes: Option<Vec<ResultNode>>,
        /// How many rows it holds, when known.
        #[serde(default)]
        pub total: Option<u64>,
        /// Read at this commit, read-only; `None` reads the branch head.
        #[serde(default)]
        pub at_commit: Option<String>,
        /// The row selected at opening, by id.
        #[serde(default)]
        pub select: Option<String>,
        /// Open as the pane's preview tab, which the next preview replaces (spec 002).
        #[serde(default)]
        pub preview: bool,
    }

    /// Show a set of a node type's rows as cards (spec 048): the type's rows under filters and
    /// an order, or the rows listed, as the tab opens.
    #[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema, Action)]
    #[action(namespace = studio_graph, deprecated_aliases = ["studio_graph::ShowSetInGallery"])]
    pub struct ShowSetInCards {
        /// The set in words, as its tab names it: "Note, design".
        pub title: String,
        pub type_name: String,
        /// The filters it reads under, as a table keeps them.
        #[serde(default)]
        pub filters: Option<serde_json::Value>,
        /// The order it reads in: `{"property", "descending"}`, as a table keeps it.
        #[serde(default)]
        pub sort: Option<serde_json::Value>,
        /// The rows it holds, by id, when they are listed rather than read.
        #[serde(default)]
        pub ids: Option<Vec<String>>,
        /// The Blob property its cards show as their cover. Kept so tabs saved before a card
        /// had a format, and actions written for them or for the gallery (which named it
        /// `property`), still load: Studio leaves it `None`, and the cover is the format's
        /// (spec 048).
        #[serde(default, alias = "property")]
        pub cover: Option<String>,
        /// Read held at this commit, read-only; `None` follows the branch head.
        #[serde(default)]
        pub at_commit: Option<String>,
        /// The commit its first reads are pinned to while it follows the branch: the commit the
        /// table it came from read, so it shows the same rows.
        #[serde(default)]
        pub snapshot: Option<String>,
        /// The row whose card has the cursor at opening, by id.
        #[serde(default)]
        pub select: Option<String>,
        /// Open as the pane's preview tab, which the next preview replaces (spec 002).
        #[serde(default)]
        pub preview: bool,
    }

    /// Draw a query result's nodes on a canvas of their own, linking the nodes of each row
    ///.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct ShowResultsOnCanvas {
        pub title: String,
        pub nodes: Vec<ResultNode>,
        /// Pairs of indices into `nodes` that share a row.
        pub links: Vec<(usize, usize)>,
        /// The commit the result was read at, when its query was held at one: the canvas holds
        /// it too, read-only, and what it opens reads there. `None` for a result read at the
        /// branch head, which the canvas follows.
        #[serde(default)]
        pub at_commit: Option<String>,
    }

    /// Open a Blob value in a tab of its own, read at a commit or the branch head.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenBlob {
        pub type_name: String,
        pub id: String,
        pub property: String,
        #[serde(default)]
        pub edge: bool,
        /// The commit the value is read at; `None` reads the branch head.
        #[serde(default)]
        pub at_commit: Option<String>,
        /// The tab holds `at_commit`, read-only, as a view held at a commit does. Otherwise it
        /// reads the value there and writes on its branch, bound to the value read.
        #[serde(default)]
        pub held: bool,
    }

    /// Open one node as a page in its own tab, read at the branch head.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenNode {
        pub type_name: String,
        pub id: String,
    }

    /// Open a node's text property in an editor of its own with its preview, read at a commit
    /// (the one a field was being edited at) or the branch head, showing text already typed.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenTextEditor {
        pub type_name: String,
        pub id: String,
        pub property: String,
        #[serde(default)]
        pub read_at: Option<String>,
        #[serde(default)]
        pub text: Option<String>,
    }

    /// Put back what a delete removed, its nodes and their relationships, in one commit, while
    /// the branch is still at the delete's commit (spec 004). Offered by the toast a delete
    /// leaves; `what` names the deleted rows in the outcome.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct UndoDelete {
        pub commit: String,
        pub branch: String,
        pub what: String,
    }

    /// Open a saved view (spec 024) in its own tab, by its id, in the shape it was last shown.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenSavedView {
        pub id: String,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }

    /// Put back a view that was deleted, where it was in its graph's list (spec 024). Offered
    /// by the toast a delete leaves.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct RestoreSavedView {
        /// The graph's settings key (`<target>/<graph>`).
        pub graph: String,
        pub at: usize,
        /// The view as settings keep it.
        pub view: serde_json::Value,
    }

    /// Open one node as a page in its own tab, read at the branch head or at a commit.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenNodePage {
        pub type_name: String,
        pub id: String,
        #[serde(default)]
        pub at_commit: Option<String>,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
        /// The list the node was opened from, which the page steps through. A link, a search
        /// or a restored tab opens from no list. Not part of the action's JSON: a tool names a
        /// node, and a window's own views name the list they hold.
        #[serde(skip)]
        #[schemars(skip)]
        pub list: Option<PageList>,
    }

    impl OpenNodePage {
        /// A page of one node, from no list, keeping the tab it is opened from.
        pub fn new(
            type_name: impl Into<String>,
            id: impl Into<String>,
            at_commit: Option<String>,
            preview: bool,
        ) -> Self {
            Self {
                type_name: type_name.into(),
                id: id.into(),
                at_commit,
                preview,
                list: None,
            }
        }

        /// Opened from `list`, which the page steps through.
        pub fn from_list(mut self, list: PageList) -> Self {
            self.list = Some(list);
            self
        }
    }

    /// The nodes of a list as they were when a page was opened from it, in their order: what
    /// the page's previous and next step through. The list does not move under the page
    /// (constitution V); it is the rows the source had read, so `more` says the source had
    /// others it had not. A node is in it once, by construction, so a node's place in it is
    /// one place whichever source made it.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PageList {
        nodes: std::sync::Arc<[ResultNode]>,
        more: bool,
    }

    impl PageList {
        /// The nodes in the order given, each `(type, id)` at its first place. `more` is true
        /// only when the source holds rows it had not read.
        pub fn new(nodes: impl IntoIterator<Item = ResultNode>, more: bool) -> Self {
            let mut seen = std::collections::HashSet::new();
            let nodes: Vec<ResultNode> = nodes
                .into_iter()
                .filter(|n| seen.insert((n.type_name.clone(), n.id.clone())))
                .collect();
            Self {
                nodes: nodes.into(),
                more,
            }
        }

        pub fn nodes(&self) -> &[ResultNode] {
            &self.nodes
        }

        /// The source holds more rows than it had read, so the last one is not the end.
        pub fn more(&self) -> bool {
            self.more
        }

        /// Where the node is in the list, or none when it is not there.
        pub fn position(&self, type_name: &str, id: &str) -> Option<usize> {
            self.nodes
                .iter()
                .position(|n| n.type_name == type_name && n.id == id)
        }
    }

    /// Open a new query tab with this text. It is not run.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct NewQueryWithText {
        pub text: String,
    }

    /// Open a `.gq` file in a query tab; without a path, choose one.
    #[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenQueryFile {
        #[serde(default)]
        pub path: Option<String>,
        /// The saved view (spec 024) of one of the file's queries to show and run, by its id.
        #[serde(default)]
        pub view: Option<String>,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }

    /// Open a query editor that reads one commit, read-only.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenQueryAt {
        pub commit_id: String,
    }

    /// Open a stored query, one the server serves by name, in a tab with its parameters (spec
    /// 007).
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenStoredQuery {
        pub name: String,
        /// The saved view of it to open (spec 024), with the values it keeps.
        #[serde(default)]
        pub view: Option<String>,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }

    /// Show a node's history: who changed it, when and how, newest first (spec 046).
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct ShowNodeHistory {
        pub type_name: String,
        pub id: String,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }

    /// Walk a node's relationships on a canvas of its own.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct ShowNodeOnCanvas {
        pub type_name: String,
        pub id: String,
        /// Read at this commit, read-only; `None` reads the branch head.
        #[serde(default)]
        pub at_commit: Option<String>,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }

    /// Walk a node's relationships in a tree of its own.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct ShowNodeInTree {
        pub type_name: String,
        pub id: String,
        /// Read at this commit, read-only; `None` reads the branch head.
        #[serde(default)]
        pub at_commit: Option<String>,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }

    /// Open a branch: its review against main, or for main, which merges into nothing, its
    /// history. The window stays on the branch it reads.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenBranch {
        pub branch: String,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }

    /// Open one branch's commits.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenBranchHistory {
        pub branch: String,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }

    /// Open one commit's changes.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenCommit {
        pub commit_id: String,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }

    /// Create a branch that starts at a published commit, with that commit's data and history
    ///.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct CreateBranchAt {
        pub commit_id: String,
    }
}

pub mod table {
    use gpui::{Action, actions};

    /// Walk from the row under the cursor, on a canvas of its own.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_table, deprecated_aliases = ["studio_table::ExploreRow"])]
    pub struct ShowRowOnCanvas;

    actions!(
        studio_table,
        [
            /// Move the cell cursor up.
            MoveUp,
            /// Move the cell cursor down.
            MoveDown,
            /// Move the cell cursor left.
            MoveLeft,
            /// Move the cell cursor right.
            MoveRight,
            /// Edit the selected cell.
            EditCell,
            /// Open the selected text cell in an editor of its own beside its markdown
            /// preview, with what was typed in the cell.
            ExpandCell,
            /// Save the cell being edited, or apply the filter being typed.
            ConfirmEdit,
            /// Keep the cell being edited as a draft, to save with the others in one commit.
            StageEdit,
            /// Save every draft in the table as one commit.
            SaveDrafts,
            /// Highlight the next value the field being typed in offers.
            SelectNextSuggestion,
            /// Highlight the previous value the field being typed in offers.
            SelectPreviousSuggestion,
            /// Cancel the edit, or step back one level.
            Cancel,
            /// Open the selected row's node as a page.
            OpenRowPage,
            /// Pick the row under the cursor for a bulk change, or take it out of the picks.
            PickRow,
            /// Pick every row from the last one picked to the row under the cursor.
            PickRowsToHere,
            /// Pick every row read.
            PickAllRows,
            /// Read the table again: from the branch head, or at the commit it is held at.
            RefreshTable,
            /// Add a row.
            InsertRow,
            /// Delete the marked rows, or the row under the cursor, after asking.
            DeleteRow,
            /// Copy the selected cell's value.
            CopyCell,
            /// Add a filter on the selected column.
            AddFilter,
            /// Add a filter for the selected cell's value.
            FilterBySelection,
            /// Remove every filter from the table.
            ClearFilters,
            /// Filter the table from a sentence, which a model turns into filters.
            FilterInWords,
            /// Fill the selected column's cells from other columns, with a model's suggestions
            /// to apply.
            FillColumn,
            /// Save what a view's tab shows now into the view.
            SaveView,
            /// Save what the table shows as a new view, under a name.
            SaveViewAsNew,
            /// Copy what a node type's table shows as a stored query, for a cluster's queries
            /// folder (spec 024).
            CopyAsStoredQuery,
            /// Show the view as it was saved, leaving what was changed in its tab.
            RevertView,
        ]
    );
}

pub mod cards {
    //! A Cards tab's keys (spec 048). Each keeps the name it had in the gallery Cards replaced
    //! (`studio_gallery::…`, spec 035) as an alias, so a person's keymap that names one still
    //! loads.

    use gpui::Action;

    /// Move the cursor to the card before, in row order.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::MoveLeft"])]
    pub struct MoveLeft;

    /// Move the cursor to the card after, in row order.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::MoveRight"])]
    pub struct MoveRight;

    /// Move the cursor to the card a line up.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::MoveUp"])]
    pub struct MoveUp;

    /// Move the cursor to the card a line down.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::MoveDown"])]
    pub struct MoveDown;

    /// Move the cursor to the first card.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::MoveToFirst"])]
    pub struct MoveToFirst;

    /// Move the cursor to the last card read.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::MoveToLast"])]
    pub struct MoveToLast;

    /// Open the node of the card under the cursor as a page.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::OpenRowPage"])]
    pub struct OpenPage;

    /// Open the cover's file of the card under the cursor in a tab of its own.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::OpenFile"])]
    pub struct OpenCover;

    /// Walk from the node of the card under the cursor, on a canvas of its own.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct ShowOnCanvas;

    /// Pick the card under the cursor, or take it out of the picks.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::TogglePick"])]
    pub struct TogglePick;

    /// Pick every card read.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::PickAll"])]
    pub struct PickAll;

    /// Take every card out of the picks.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::ClearPicks"])]
    pub struct Cancel;

    /// Copy the picked nodes' ids, a line each, or the id of the node under the cursor.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::CopyIds"])]
    pub struct CopyIds;

    /// Show the type's next file property as the cards' cover.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::ShowNextFile"])]
    pub struct ShowNextCover;

    /// Show each cover in its picture's shape, or every cover in a box of one shape.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct ToggleCoverShape;

    /// Show or hide the cards of rows that have no file.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(
        namespace = studio_cards,
        deprecated_aliases = ["studio_gallery::ToggleRowsWithoutFile"]
    )]
    pub struct ToggleCardsWithoutFile;

    /// Make the cards larger.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::LargerTiles"])]
    pub struct LargerCards;

    /// Make the cards smaller.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::SmallerTiles"])]
    pub struct SmallerCards;

    /// Read the cards again: from the branch head, or at the commit they are held at.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards, deprecated_aliases = ["studio_gallery::Refresh"])]
    pub struct Refresh;

    /// Read again what could not be read, the first page or the next, at the commit the cards
    /// show; Refresh is what moves them to the branch head.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct Retry;
}

pub mod blob {
    use gpui::actions;

    actions!(
        studio_blob,
        [
            /// Choose a file to store in the Blob value: the tab's, or the table cell's under the
            /// cursor.
            ChooseFile,
            /// Clear the Blob value, so it holds none.
            ClearValue,
        ]
    );
}

pub mod node {
    use gpui::actions;

    actions!(
        studio_node,
        [
            /// Save the node field being edited.
            SaveField,
            /// Put the node field being edited back as it was.
            CancelField,
            /// Open the text field being edited in an editor of its own, with its preview.
            ExpandField,
            /// Save the text in the editor.
            SaveText,
            /// Save every unsaved change of the node shown as one commit.
            SaveNodeDrafts,
            /// Edit the name of the node whose page is shown, which its title shows.
            EditNodeName,
            /// Open the page of the node before this one in the list it was opened from.
            PreviousInList,
            /// Open the page of the node after this one in the list it was opened from.
            NextInList,
        ]
    );
}

pub mod tree {
    use gpui::actions;

    actions!(
        studio_tree,
        [
            /// Select the next row.
            SelectNext,
            /// Select the previous row.
            SelectPrevious,
            /// Expand the selected row, or step into its first child.
            Expand,
            /// Collapse the selected row, or go to its parent.
            Collapse,
            /// Expand every relationship of the selected node.
            ExpandAll,
            /// Collapse the selected row's subtree.
            CollapseAll,
            /// Open the selected node's page, or open or close the selected group.
            OpenSelected,
            /// Make the selected node the tree's root.
            RerootHere,
            /// Show the selected node on the canvas.
            ShowOnCanvas,
            /// Clear the text typed to filter the tree.
            ClearFilter,
            /// Open a table filtered to the selected node, or to its neighbours in a group.
            OpenTable,
            /// Open the selected node's page, or a relationship group's table.
            OpenPage,
            /// Show or hide relationship groups with no relationships.
            ToggleEmptyGroups,
        ]
    );

    /// Select a node's row in the tree by its type and id, as a click does; with none
    /// named, the node it starts from.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_tree)]
    #[serde(default)]
    pub struct SelectNode {
        pub type_name: String,
        pub id: String,
    }

    /// Expand nodes' neighbourhoods in the tree: the selected node, every relationship, one
    /// level deep; asked first when it opens many rows.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_tree)]
    pub struct ExpandNeighbourhood {
        #[serde(flatten)]
        pub expansion: crate::Expansion,
    }

    /// Collapse nodes' rows in the tree: the selected node, or those named.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_tree)]
    pub struct CollapseNodes {
        #[serde(default)]
        pub nodes: Vec<crate::NodeId>,
    }
}

pub mod query {
    use gpui::actions;

    actions!(
        studio_query,
        [
            /// Run the query under the cursor.
            Run,
            /// Show the plan of the query under the cursor.
            Explain,
            /// Copy the selected result cell's value.
            CopyCell,
            /// Copy the selected result row as JSON.
            CopyRow,
            /// Save the query to its file, or to this graph's saved queries.
            Save,
            /// Save the query to a file you choose.
            SaveAs,
            /// Read the next page of a paged result, such as a branch diff's.
            NextPage,
            /// Move the keyboard between the query and its results.
            ToggleResultsFocus,
            /// Select the result cell to the left.
            SelectPreviousColumn,
            /// Select the result cell to the right.
            SelectNextColumn,
            /// Go to the next problem in the query.
            NextProblem,
            /// Go to the previous problem in the query.
            PreviousProblem,
            /// Apply the compiler's suggested fix for the problem gone to or under the cursor.
            ApplyFix,
        ]
    );
}

pub mod queries {
    use gpui::actions;

    actions!(
        studio_queries,
        [
            /// Select the next query in the Queries panel.
            SelectNext,
            /// Select the previous query in the Queries panel.
            SelectPrevious,
            /// Open the query selected in the Queries panel.
            OpenSelected,
        ]
    );
}

pub mod history {
    use gpui::actions;

    actions!(
        studio_history,
        [
            /// Go to the next commit matching the search.
            NextMatch,
            /// Go to the previous commit matching the search.
            PreviousMatch,
            /// Start a new branch at the selected commit.
            NewBranchHere,
            /// Read the commit's next changes, or try again a read of them that failed.
            LoadMoreChanges,
            /// Read a node's history further back: the 200 commits before those read, or try
            /// again a read of them that failed (spec 046).
            ReadOlderCommits,
            /// Search the commits before a node's history read for the one that created the
            /// node (spec 046).
            FindWhenCreated,
        ]
    );
}

pub mod changes {
    use gpui::actions;

    actions!(
        studio_changes,
        [
            /// Open the page of the selected change's node or relationship, as the change left
            /// it, or as it was before a removal.
            OpenChanged,
            /// Unfold the selected change to what it holds, or fold it back to its line.
            ToggleChange,
        ]
    );
}

pub mod review {
    use gpui::actions;

    actions!(
        studio_review,
        [
            /// Go to the next entity the branch changed.
            NextChange,
            /// Go to the previous entity.
            PreviousChange,
            /// Go to the next conflict, else the next change nobody looked at.
            NextOpen,
            /// Select the record's next change, a property or a relationship, for the keys to
            /// decide on alone.
            NextLeaf,
            /// Select the record's previous change.
            PreviousLeaf,
            /// Reject the selected change, or the entity's changes: they are undone on the
            /// branch before the merge. Again, it takes the rejection back.
            Reject,
            /// Mark the selected change, or the entity's changes, as not looked at, as before it
            /// was opened.
            MarkNotLookedAt,
            /// Reject every change of the selected entity's type; again, take it back.
            RejectType,
            /// Mark every change of the selected entity's type looked at.
            MarkTypeLookedAt,
            /// Reject every change on the branch; again, take every rejection back.
            RejectBranch,
            /// Mark every change on the branch looked at.
            MarkBranchLookedAt,
            /// See what merging comes to, the undo of what was rejected, the merge or the
            /// deletion, before it runs.
            Finish,
            /// Run what the summary says.
            ConfirmFinish,
            /// Close the summary without running it.
            CancelFinish,
            /// Edit the current change's node on the reviewed branch.
            EditChange,
            /// Summarize the branch's changes with a model, for the reviewer.
            Summarize,
        ]
    );
}

pub mod canvas {
    use gpui::actions;

    actions!(
        studio_canvas,
        [
            /// Fit the graph, or an image, to its view.
            FitToWindow,
            /// Zoom in.
            ZoomIn,
            /// Zoom out.
            ZoomOut,
            /// Show an image at its own size, one image pixel to one screen point.
            ActualSize,
            /// Expand the selected node.
            ExpandNode,
            /// Collapse the selected node.
            CollapseNode,
            /// Select the nearest node to the left.
            MoveLeft,
            /// Select the nearest node to the right.
            MoveRight,
            /// Select the nearest node above.
            MoveUp,
            /// Select the nearest node below.
            MoveDown,
            /// Open the selected node's page.
            OpenSelectedPage,
            /// Center and zoom on the selected node.
            FocusSelected,
            /// Follow the selected single-target relationship (a manager, a parent folder) hop
            /// after hop, to the end of its chain.
            FollowRelationship,
            /// Select the node the selected one was reached from.
            WalkBack,
            /// Go back down the path walked with WalkBack.
            WalkForward,
            /// Mark every chip on the canvas.
            SelectAll,
            /// Unmark the marked chips.
            ClearSelection,
            /// Let the layout place every node again, forgetting where nodes were dragged.
            ResetLayout,
            /// Start a new canvas walk from the selected node, in a tab of its own.
            RerootHere,
            /// Draw again the nodes hidden from the canvas.
            ShowHidden,
        ]
    );

    /// Select a node on the canvas by its type and id, as a click does; with none
    /// named, the node it starts from.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_canvas)]
    #[serde(default)]
    pub struct SelectNode {
        pub type_name: String,
        pub id: String,
    }

    /// Expand nodes' neighbourhoods: the marked nodes, or the selected one, every relationship,
    /// one level deep; asked first when it opens more than a canvas can show well.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_canvas)]
    pub struct ExpandNeighbourhood {
        #[serde(flatten)]
        pub expansion: crate::Expansion,
    }

    /// Collapse nodes: the marked nodes, or the selected one.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_canvas)]
    pub struct CollapseNodes {
        #[serde(default)]
        pub nodes: Vec<crate::NodeId>,
    }

    /// Show more of a relationship's neighbours: the selected relationship or "+K more", or the
    /// one named, of the node named.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_canvas)]
    pub struct ShowMore {
        #[serde(default)]
        pub node: Option<crate::NodeId>,
        /// The relationship with its direction from the node: `out:WorksAt`, `in:Knows`.
        #[serde(default)]
        pub relationship: Option<String>,
    }

    /// Hide nodes from the canvas, with what hangs off them: the marked nodes, or the selected
    /// one. Show hidden draws them again.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_canvas)]
    pub struct HideNodes {
        #[serde(default)]
        pub nodes: Vec<crate::NodeId>,
    }

    /// Keep nodes where they are drawn: the marked nodes, or the selected one.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_canvas)]
    pub struct PinNodes {
        #[serde(default)]
        pub nodes: Vec<crate::NodeId>,
    }

    /// Let the layout place nodes again: the marked nodes, or the selected one.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_canvas)]
    pub struct UnpinNodes {
        #[serde(default)]
        pub nodes: Vec<crate::NodeId>,
    }
}

pub mod ontology {
    use gpui::actions;

    actions!(
        studio_ontology,
        [
            /// Go back to the type in focus before, or to the domains.
            Back,
            /// Show the domains.
            ShowDomains,
            /// Point at the next type, or the next relationship of the type in focus.
            SelectNext,
            /// Point at the previous type, or the previous relationship of the type in focus.
            SelectPrevious,
            /// Bring the type pointed at into focus.
            Open,
        ]
    );
}

pub mod update {
    use gpui::actions;

    actions!(
        studio_update,
        [
            /// Check for a newer version of Omnigraph Studio.
            CheckForUpdates,
            /// Restart to finish installing the update that is ready.
            RestartToUpdate,
            /// Open the newer version's download in the browser.
            DownloadUpdate,
            /// Open the release notes of the update, or of this version.
            ViewReleaseNotes,
        ]
    );
}
/// When an app-wide action is offered (constitution VIII). An action registered with
/// `App::on_action` is available in every window and from the app menu with none in front,
/// which GPUI cannot make conditional; one that runs only in some states says so here, and the
/// command palette lists it only while [`is_offered`] holds.
pub mod offered {
    use std::any::TypeId;
    use std::collections::HashMap;

    use gpui::{Action, App, Global};

    #[derive(Default)]
    struct Offered(HashMap<TypeId, fn(&App) -> bool>);

    impl Global for Offered {}

    /// Offers `A` only while `when` holds.
    pub fn when<A: Action>(when: fn(&App) -> bool, cx: &mut App) {
        cx.default_global::<Offered>()
            .0
            .insert(TypeId::of::<A>(), when);
    }

    /// Whether `action` is offered now: always, unless [`when`] made it conditional.
    pub fn is_offered(action: &dyn Action, cx: &App) -> bool {
        cx.try_global::<Offered>()
            .and_then(|offered| offered.0.get(&action.as_any().type_id()))
            .is_none_or(|when| when(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::graph::{PageList, ResultNode};
    use super::offered;
    use super::update::{CheckForUpdates, RestartToUpdate};

    /// A page list names a node once, at its first place, whatever the source held, so a node's
    /// place in it is one place.
    #[test]
    fn a_page_list_holds_each_node_once_in_the_order_given() {
        let node = |type_name: &str, id: &str| ResultNode {
            type_name: type_name.into(),
            id: id.into(),
            label: None,
        };
        let list = PageList::new(
            [
                node("Person", "p1"),
                node("Person", "p2"),
                node("Person", "p1"),
                node("Team", "p1"),
                node("Person", "p3"),
            ],
            true,
        );
        let ids: Vec<_> = list
            .nodes()
            .iter()
            .map(|n| (&*n.type_name, &*n.id))
            .collect();
        assert_eq!(
            ids,
            [
                ("Person", "p1"),
                ("Person", "p2"),
                ("Team", "p1"),
                ("Person", "p3")
            ]
        );
        assert_eq!(list.position("Person", "p3"), Some(3));
        assert!(list.more());
    }

    #[gpui::test]
    fn an_action_is_offered_unless_it_says_when(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            assert!(offered::is_offered(&RestartToUpdate, cx));
            offered::when::<RestartToUpdate>(|_| false, cx);
            assert!(!offered::is_offered(&RestartToUpdate, cx));
            assert!(
                offered::is_offered(&CheckForUpdates, cx),
                "another action is untouched"
            );
        });
    }

    /// Going to a thing is one verb: a plain pick previews, a kept pick does not, and the view
    /// and the commit a link names carry to the action.
    #[test]
    fn going_to_a_thing_previews_unless_kept() {
        use super::graph::{OpenCommit, OpenNodePage, ShowNodeOnCanvas, ShowSetInCards};
        use super::{Link, Thing, ViewKind};
        let node = Thing::Node {
            type_name: "Person".into(),
            id: "p1".into(),
        };
        let page = node.go_to(None, Some("c1"), false);
        assert_eq!(
            page.as_any().downcast_ref::<OpenNodePage>(),
            Some(&OpenNodePage::new("Person", "p1", Some("c1".into()), true))
        );
        let canvas = node.go_to(Some(ViewKind::Canvas), None, true);
        assert!(
            canvas
                .as_any()
                .downcast_ref::<ShowNodeOnCanvas>()
                .is_some_and(|open| !open.preview)
        );
        let commit = Thing::Commit("c9".into()).go_to(None, None, false);
        assert!(
            commit
                .as_any()
                .downcast_ref::<OpenCommit>()
                .is_some_and(|open| open.preview && open.commit_id == "c9")
        );
        // The view a link names is the one it opens, for every view a thing can open.
        let things = [
            Thing::Schema,
            Thing::Type("Person".into()),
            node.clone(),
            Thing::Branch("dev".into()),
            Thing::Commit("c9".into()),
        ];
        for thing in &things {
            let opened: Vec<_> = thing
                .views()
                .iter()
                .map(|view| thing.go_to(Some(*view), None, false).as_any().type_id())
                .collect();
            for (at, id) in opened.iter().enumerate() {
                assert!(!opened[..at].contains(id), "{thing:?}: one action per view");
            }
        }
        let cards = Thing::Type("Note".into()).go_to(Some(ViewKind::Cards), None, false);
        assert!(cards.as_any().downcast_ref::<ShowSetInCards>().is_some());
        // A view the thing cannot open is not in its link, and opens its first view.
        let Link::Thing { view, .. } =
            Link::thing(Thing::Type("Note".into()), Some(ViewKind::Canvas), None)
        else {
            unreachable!()
        };
        assert_eq!(view, None);
    }

    /// Every kind of view is in [`ViewKind::ALL`], so its links parse: the `match` has no
    /// wildcard, so a kind added without a place there does not compile.
    #[test]
    fn every_view_kind_is_listed_and_parses() {
        use super::ViewKind;
        for view in ViewKind::ALL {
            let position = match view {
                ViewKind::Table => 0,
                ViewKind::Page => 1,
                ViewKind::Tree => 2,
                ViewKind::Canvas => 3,
                ViewKind::Map => 4,
                ViewKind::Source => 5,
                ViewKind::Review => 6,
                ViewKind::History => 7,
                ViewKind::Cards => 8,
            };
            assert_eq!(ViewKind::ALL[position], view);
            assert_eq!(ViewKind::from_slug(&view.slug()), Some(view));
        }
        // A link copied from a Gallery tab, before spec 048, opens Cards.
        assert_eq!(ViewKind::from_slug("gallery"), Some(ViewKind::Cards));
    }
}
