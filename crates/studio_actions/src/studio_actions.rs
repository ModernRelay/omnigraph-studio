//! Every action Studio defines, each with its registry entry beside it ([`registry`], spec
//! 055). Doc comments on actions become palette descriptions.
//!
//! Layer 0 (`docs/architecture.md`). Plans: `specs/002-app-shell/plan.md`,
//! `specs/055-action-registry/plan.md`.
//!
//! Each action appears in the command palette wherever it is available, unless its entry is
//! `internal`, and each one has a default binding in `assets/keymaps/` on every platform, unless
//! its entry is `unbound`: rare or destructive, as in Zed, or reached with arguments from a
//! view, a link or a menu. The keymap test (`crates/studio/tests/keymaps.rs`) reads the entries.

pub mod registry;
pub mod views;

/// Declares actions without arguments, as GPUI's `actions!` does, each with its registry entry
/// after a colon: `/// Doc comment.` then `Name: person(Window).unbound(),`.
macro_rules! actions {
    ($namespace:ident, [ $( $(#[$attr:meta])* $name:ident: $entry:expr ),* $(,)? ]) => {
        gpui::actions!($namespace, [ $( $(#[$attr])* $name ),* ]);
        $( entry!($name: $entry); )*
    };
}

/// Gives an action its registry entry, beside its declaration: `entry!(Name: person(Window));`
/// after the struct.
macro_rules! entry {
    ($action:ident: $entry:expr) => {
        inventory::submit! {
            $crate::registry::Declared::new(<$action as gpui::Action>::name_for_type, $entry)
        }
    };
}

/// What a tab shows, in any of its views (spec 020): the answer to "what?", which the sidebar's
/// rows are made of. The workspace snapshot (spec 055) writes it as `"schema"`,
/// `{"type": "Person"}`, `{"node": {"type": "Person", "id": "p1"}}`, `{"branch": "dev"}` or
/// `{"commit": "…"}`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Thing {
    /// The graph's schema, as a map or as source text.
    Schema,
    /// A node type or an edge type, by name.
    Type(String),
    /// One node.
    Node {
        #[serde(rename = "type")]
        type_name: String,
        id: String,
    },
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
#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    Thing {
        thing: Thing,
        view: Option<ViewKind>,
        at_commit: Option<String>,
        /// What a tab of a type's rows shows of them, its state (spec 055, Tab state): the link
        /// opens exactly that, with [`graph::OpenView`]. None for any other thing.
        shows: Option<Box<views::SavedView>>,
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
            shows: None,
        }
    }

    /// A link to a tab of a type's rows that shows `view`, in its shape, held at a commit or
    /// not: what the tab is, as its link round-trips it.
    pub fn set(view: views::SavedView, at_commit: Option<String>) -> Self {
        Link::Thing {
            thing: Thing::Type(view.type_name.clone()),
            view: Some(view.shape.kind()),
            at_commit,
            shows: Some(Box::new(view)),
        }
    }

    /// The action that opens what the link names: its tab where it is open, else the pane's
    /// preview slot. A query's link opens a new query tab with its text.
    pub fn go_to(&self) -> Box<dyn gpui::Action> {
        match self {
            Link::Thing {
                shows: Some(view),
                at_commit,
                ..
            } => Box::new(graph::OpenView {
                view: view.as_ref().clone(),
                at_commit: at_commit.clone(),
                preview: true,
            }),
            Link::Thing {
                thing,
                view,
                at_commit,
                shows: None,
            } => thing.go_to(*view, at_commit.as_deref(), false),
            Link::Query { text } => Box::new(graph::NewQueryWithText { text: text.clone() }),
        }
    }
}

/// One way to see a thing (spec 020): the answer to "how?". Each is a tab of its own. Written as
/// its [`slug`](Self::slug), as a link names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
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

    /// The view a link names.
    pub fn from_slug(slug: &str) -> Option<Self> {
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
    Clone,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Deserialize,
    serde::Serialize,
    schemars::JsonSchema,
)]
pub struct NodeId {
    pub type_name: String,
    pub id: String,
}

/// An expansion of several nodes' neighbourhoods, as the canvas and the tree take it:
/// the nodes (none: the marked nodes, else the selected one), the relationships to open
/// (`out:WorksAt`, `in:Knows`; none: every one), how deep, and how many of each relationship's
/// neighbours a second level opens and a canvas draws.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema)]
pub struct Expansion {
    #[serde(default)]
    pub nodes: Vec<NodeId>,
    /// Relationship names with their direction from the node: `out:WorksAt`, `in:Knows`.
    #[serde(default)]
    pub relationships: Option<Vec<String>>,
    /// 1 opens the nodes' relationships; 2 also opens those of the neighbours they read, once
    /// they are read. Any other depth is refused.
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

/// One level of the marked or selected nodes' every relationship: what the action does with
/// no arguments, from the palette.
impl Default for Expansion {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            relationships: None,
            depth: one(),
            limit_per_relationship: None,
            confirm: false,
        }
    }
}

impl Expansion {
    /// Why the expansion cannot be done as asked, if it cannot: it opens one level or two, and
    /// a depth it will not do is refused rather than done otherwise (spec 055).
    pub fn depth_refusal(&self) -> Option<String> {
        (!(1..=2).contains(&self.depth)).then(|| {
            format!(
                "An expansion opens one level (depth 1) or two (depth 2), not {}.",
                self.depth
            )
        })
    }
}

pub mod workspace {
    use crate::registry::prelude::*;
    use gpui::Action;
    use schemars::JsonSchema;
    use serde::Deserialize;

    /// Show or hide the inspector, the right dock: what the active tab has selected (spec 020).
    /// Space in a table, a tree and a canvas, which each had an action of their own for it.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio)]
    pub struct ToggleInspector;
    entry!(ToggleInspector: person(Window));

    /// Open the active tab's view at this place in its view strip.
    #[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio)]
    pub struct OpenViewAt {
        pub index: usize,
        /// In a pane to the right.
        #[serde(default)]
        pub beside: bool,
    }
    entry!(OpenViewAt: agents(AgentEffect::Window));

    /// Close one tab by its id, as the workspace snapshot names it (`tab:12`), wherever it is
    /// in the window, a graph open behind included. A tab with unsaved work asks first, as
    /// closing it with ⌘W does; behind, where that cannot be asked, it is declined.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio)]
    pub struct CloseTab {
        pub tab: String,
    }
    entry!(CloseTab: agents(AgentEffect::Window).unbound());

    /// Bring one tab to the front by its id, as the workspace snapshot names it (`tab:12`): the
    /// tab in front of its pane, and its pane the one with the keyboard. A tab of a graph open
    /// behind is declined: show its graph first.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio)]
    pub struct ActivateTab {
        pub tab: String,
    }
    entry!(ActivateTab: agents(AgentEffect::Window).unbound());

    actions!(
        studio,
        [
            /// Open the command palette.
            ToggleCommandPalette: person(Window).internal(),
            /// Find a node by its id or name.
            GoTo: person(Window),
            /// Show Omnigraph Studio's version.
            About: person(Window).unbound(),
            /// Open Studio's settings.
            OpenSettings: person(Window),
            /// Switch the window's graph to another branch.
            SwitchBranch: person(Window),
            /// Open a new window.
            NewWindow: person(Window),
            /// Show the keyboard shortcuts.
            ShowKeyBindings: person(Window),
            /// Show Studio's log file in the file manager.
            RevealLog: person(Outside).unbound(),
            /// Install the `omnigraph-studio` command, so a terminal, and an agent it runs, can
            /// reach Studio: a link in /usr/local/bin on macOS (asking for your password when
            /// the folder needs it), a link in ~/.local/bin on Linux, and Studio's folder on
            /// your PATH on Windows. A file already there that is not a link is left alone.
            InstallCommand: person(Outside).unbound(),
            /// Step GPUI's frame-time overlay through its views and off again, in a build
            /// with the `perf` feature.
            ToggleFrameOverlay: person(Window),
            /// Go back to the previous location.
            GoBack: agents(AgentEffect::Window),
            /// Go forward to the next location.
            GoForward: agents(AgentEffect::Window),
            /// Quit Studio.
            Quit: person(Outside),
            /// Close the active tab.
            CloseActiveItem: person(Window),
            /// Activate the next tab.
            ActivateNextItem: person(Window),
            /// Activate the previous tab.
            ActivatePreviousItem: person(Window),
            /// Show or hide the sidebar, the left dock.
            ToggleSidebar: person(Window),
            /// Show or hide the bottom panel: nodes, history and the activity log.
            ToggleActivity: person(Window),
            /// Zoom the active pane over the document area, or end a zoom.
            ToggleZoom: person(Window),
            /// Show the active tab alone, full screen, to write without distractions; again
            /// (or Escape) to bring the window back.
            ToggleFocusMode: person(Window),
            /// Connect to a server or open a graph.
            OpenGraph: person(Window),
            /// Read the open graph's schema, branches and counts again, and the view in
            /// focus; connect again to a server that did not answer.
            Refresh: person(Window),
            /// Copy a link to the node the tab shows, or else to its graph and branch: it opens
            /// the same place in a Studio that knows the server, and carries no token.
            CopyLink: person(Outside),
            /// Make text one size larger, in the interface and the query editor, and keep it:
            /// zoom in. Rows, columns and panels keep their size.
            IncreaseFontSize: person(Outside),
            /// Make text one size smaller, in the interface and the query editor, and keep
            /// it: zoom out. Rows, columns and panels keep their size.
            DecreaseFontSize: person(Outside),
            /// Put the interface's and the query editor's text back at their default sizes.
            ResetFontSize: person(Outside),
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
    entry!(JoinCloudWaitlist: person(Outside));

    /// Open an `omnigraph-studio://` link: a graph, a node, or a query to read. A link never
    /// runs a query or writes, and adds a graph to your list only after asking.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct OpenLink {
        pub url: String,
    }
    // It opens where the link's graph is, in any window, and may add a graph to the list (once
    // the person agrees), which is not what a window shows: agents have `ShowLink` (spec 055).
    entry!(OpenLink: person(Outside).unbound());

    /// Open a graph of your list, by its address's key (spec 053): in this window, or in a
    /// window of its own with `new_window`. A graph a window has open already is shown there.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct OpenListedGraph {
        pub key: String,
        #[serde(default)]
        pub new_window: bool,
    }
    // It brings another window to the front, or opens one: agents act in the window they name,
    // with `ShowListedGraph` (spec 055).
    entry!(OpenListedGraph: person(Window).unbound());

    /// Show what an `omnigraph-studio://` link names in this window: a graph of your list, a
    /// node or a query to read. Nothing is added to your list: a link to a graph not in it is
    /// declined, and so is one to a graph another window has open, which is shown there.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct ShowLink {
        pub url: String,
    }
    entry!(ShowLink: agents(AgentEffect::Window).unbound());

    /// Show a graph of your list in this window, by its address's key, as the workspace
    /// snapshot names it. A graph another window has open is declined: it is shown there.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct ShowListedGraph {
        pub key: String,
    }
    entry!(ShowListedGraph: agents(AgentEffect::Window).unbound());

    /// Take a graph out of your list, by its address's key, and delete what Studio keeps of it
    /// on this computer: its tabs, drafts and saved queries. The graph itself is not touched.
    /// Asked first, where it is offered.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct RemoveListedGraph {
        pub key: String,
    }
    entry!(RemoveListedGraph: person(Outside).unbound());

    /// Give a graph of your list the address its source names now (spec 053, a changed
    /// source), by its address's key; what Studio keeps of it moves with it.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct UpdateListedGraph {
        pub key: String,
    }
    entry!(UpdateListedGraph: person(Outside).unbound());

    /// Show a panel in its dock and give it the keyboard: `types`, `queries`, `branches`,
    /// `commits`, `inspector`, `activity`.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct ActivatePanel {
        pub id: String,
    }
    entry!(ActivatePanel: person(Window));

    /// Activate the tab at a position, counted from zero.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio)]
    pub struct ActivateItem {
        pub index: usize,
    }
    entry!(ActivateItem: person(Window));

    actions!(
        studio,
        [
            /// Activate the last tab.
            ActivateLastItem: person(Window),
            /// Split the active pane, with a copy of the active tab on the right.
            SplitRight: person(Window),
            /// Split the active pane, with a copy of the active tab below.
            SplitDown: person(Window),
            /// Split the active pane, with a copy of the active tab on the left.
            SplitLeft: person(Window).unbound(),
            /// Split the active pane, with a copy of the active tab above.
            SplitUp: person(Window).unbound(),
            /// Move to the next pane of a split.
            ActivateNextPane: person(Window),
            /// Move to the previous pane of a split.
            ActivatePreviousPane: person(Window),
            /// Pin or unpin the active tab; pinned tabs come first and stay on "Close others".
            TogglePinTab: person(Window).unbound(),
            /// Keep the active preview tab, so the next preview opens beside it.
            KeepPreviewTab: person(Window).unbound(),
            /// Close every unpinned tab of the pane except the active one, keeping tabs with
            /// unsaved work.
            CloseOtherItems: person(Window),
            /// Close every unpinned tab of the pane, keeping tabs with unsaved work.
            CloseAllItems: person(Window),
            /// Show the next graph open in this window.
            ActivateNextGraph: person(Window),
            /// Show the previous graph open in this window.
            ActivatePreviousGraph: person(Window),
            /// Close the shown graph's tabs in this window; they come back when it is opened
            /// again.
            CloseGraph: person(Window).unbound(),
            /// Open the design system gallery: every token and component in the current window
            /// style. Debug builds only.
            OpenDesignSystem: person(Window).unbound(),
        ]
    );
}

pub mod palette {
    use crate::registry::prelude::*;
    use gpui::Action;
    use schemars::JsonSchema;
    use serde::Deserialize;

    actions!(
        studio_palette,
        [
            /// Show the palette's next scope.
            NextScope: person(Window),
            /// Show the palette's previous scope.
            PreviousScope: person(Window),
        ]
    );

    /// Show one scope of the palette: 0 All, 1 Graphs, 2 Types, 3 Nodes, 4 Queries,
    /// 5 Branches, 6 Commands.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_palette)]
    pub struct ShowScope {
        pub index: usize,
    }
    entry!(ShowScope: person(Window));
}

pub mod graph {
    use crate::registry::prelude::*;
    use gpui::Action;
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    actions!(
        studio_graph,
        [
            /// Open a new query tab.
            NewQuery: person(Window),
            /// Open the review of the current branch against main, where it is merged.
            ReviewBranch: person(Window),
            /// Open the commit history.
            OpenHistory: person(Window).unbound(),
            /// Show what the active tab shows as a table.
            OpenAsTable: agents(AgentEffect::Window).unbound(),
            /// Show what the active tab shows as a page.
            OpenAsPage: agents(AgentEffect::Window).unbound(),
            /// Show what the active tab shows as a tree of its relationships.
            OpenAsTree: agents(AgentEffect::Window).unbound(),
            /// Show what the active tab shows on a canvas.
            OpenAsCanvas: agents(AgentEffect::Window).unbound(),
            /// Show the schema as a map.
            OpenAsMap: agents(AgentEffect::Window).unbound(),
            /// Show the schema's source.
            OpenAsSource: agents(AgentEffect::Window).unbound(),
            /// Show this branch's review against main.
            OpenAsReview: agents(AgentEffect::Window).unbound(),
            /// Show this branch's commits.
            OpenAsHistory: agents(AgentEffect::Window).unbound(),
            /// Create a branch from the current branch.
            CreateBranch: person(Graph).unbound(),
            /// Delete the current branch.
            DeleteBranch: person(Graph).unbound(),
        ]
    );

    /// Show what the active tab shows as cards.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenAsCards;
    entry!(OpenAsCards: agents(AgentEffect::Window).unbound());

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
        /// Filters a new table opens with, as a saved view keeps them; an open table is left as
        /// it is, since it may hold other work.
        #[serde(default)]
        pub filters: Option<Vec<crate::views::SavedFilter>>,
        /// With `filter_id`: open the filtered rows in a tab of their own, which can be closed,
        /// and leave the type's open table as it is.
        #[serde(default)]
        pub separate: bool,
    }
    entry!(OpenType: agents(AgentEffect::Window).unbound());

    /// Go to a type's rows shown as `view` says, in its shape (`table` or `cards`): the tab that
    /// shows the rows its filters select is brought to the front and shows the view's order,
    /// grouping and columns; with none open, a new tab does. A view with an `id` is that saved
    /// view's tab; with an `id` and no `type`, the saved view as saved. Cards show the rows and
    /// their order, and leave out the rest of the view, which the answer lists (`left_out`). A
    /// view no tab can show (an order or filter on a property the type lacks) is declined, and
    /// nothing opens. As the workspace snapshot describes a tab (`shows.set.view`), and as a
    /// tab's link opens it.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenView {
        pub view: crate::views::SavedView,
        /// Read the rows at this commit, read-only; `None` reads the branch head.
        #[serde(default)]
        pub at_commit: Option<String>,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }
    entry!(OpenView: agents(AgentEffect::Window).unbound());

    /// Show a view on this tab of a type's rows, without saving it: its filters, order, grouping
    /// and columns, as `OpenView` and `CreateView` take one; Revert shows a view's tab as saved
    /// the same way. Its type and shape are the tab's (empty: the tab's own). What the tab
    /// cannot show (a property its type lacks, a grouping in cards) refuses the whole view, and
    /// nothing changes. An empty view shows every row in schema order.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct ShowView {
        pub view: crate::views::SavedView,
    }
    entry!(ShowView: agents(AgentEffect::Window).unbound());

    /// Open the schema's map: the graph's types and how they relate, one type at a time.
    #[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenMap {
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }
    entry!(OpenMap: person(Window));

    /// Open the schema's source, read-only; with a type, at its declaration.
    #[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenSource {
        #[serde(default)]
        pub type_name: Option<String>,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }
    entry!(OpenSource: person(Window).unbound());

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
        /// The filters it reads under, as a saved view keeps them.
        #[serde(default)]
        pub filters: Option<Vec<crate::views::SavedFilter>>,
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
    entry!(ShowSetInTree: person(Window).unbound());

    /// Show a set of a node type's rows as cards (spec 048): the type's rows under filters and
    /// an order, or the rows listed, as the tab opens.
    #[derive(Clone, Debug, PartialEq, Deserialize, Serialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct ShowSetInCards {
        /// The set in words, as its tab names it: "Note, design".
        pub title: String,
        pub type_name: String,
        /// The filters it reads under, as a saved view keeps them.
        #[serde(default)]
        pub filters: Option<Vec<crate::views::SavedFilter>>,
        /// The order it reads in, as a saved view keeps it.
        #[serde(default)]
        pub sort: Option<crate::views::SavedSort>,
        /// The rows it holds, by id, when they are listed rather than read.
        #[serde(default)]
        pub ids: Option<Vec<String>>,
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
    entry!(ShowSetInCards: agents(AgentEffect::Window).unbound());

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
    entry!(ShowResultsOnCanvas: person(Window).unbound());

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
    entry!(OpenBlob: person(Window).unbound());

    /// Open one node as a page in its own tab, read at the branch head.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenNode {
        pub type_name: String,
        pub id: String,
    }
    entry!(OpenNode: person(Window).unbound());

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
    entry!(UndoDelete: person(Graph).unbound());

    /// Open a saved view (spec 024) in its own tab, by its id, in the shape it was last shown.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenSavedView {
        pub id: String,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }
    entry!(OpenSavedView: agents(AgentEffect::Window).unbound());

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
    entry!(RestoreSavedView: person(Views).unbound());

    /// Save a new view of a graph (spec 024), named and shown as `view` says: a type's filters,
    /// order, grouping and columns, or a stored query or a file's query with its parameters.
    /// Studio gives it its id, so `view` has none. A blank name, or one another view of the
    /// graph has, is refused, and so is a view of no type and no query. A repeat with the same
    /// `idempotency_key` within 10 minutes creates nothing, so a call sent again after an answer
    /// was lost makes one view.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct CreateView {
        /// The graph's key: `server:<url>/<graph>`, or a cluster's, as the workspace snapshot
        /// names it. The graph is one of your list.
        pub graph: String,
        pub view: crate::views::SavedView,
        /// Names this call, so that a repeat of it creates nothing: at most 128 bytes.
        #[serde(default)]
        pub idempotency_key: Option<String>,
    }
    entry!(CreateView: agents(AgentEffect::Views).unbound());

    /// Change a graph's saved view (spec 024), by its id: with `name`, rename it; with `view`,
    /// change what it shows, its filters, order, grouping, columns and a query's parameters,
    /// keeping its type or its query, its id, name and shape. A blank name, or one another view
    /// of the graph has, is refused, and nothing is changed.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct UpdateView {
        /// The graph's key, as for `CreateView`.
        pub graph: String,
        pub id: String,
        #[serde(default)]
        pub name: Option<String>,
        #[serde(default)]
        pub view: Option<crate::views::SavedView>,
    }
    entry!(UpdateView: agents(AgentEffect::Views).unbound());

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
    entry!(OpenNodePage: agents(AgentEffect::Window).unbound());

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
    entry!(NewQueryWithText: agents(AgentEffect::Window).unbound());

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
    entry!(OpenQueryFile: person(Window));

    /// Open a query editor that reads one commit, read-only.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenQueryAt {
        pub commit_id: String,
    }
    entry!(OpenQueryAt: person(Window).unbound());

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
    entry!(OpenStoredQuery: agents(AgentEffect::Window).unbound());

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
    entry!(ShowNodeHistory: agents(AgentEffect::Window).unbound());

    /// Walk a node's relationships on a canvas of its own, which opens once the node is read:
    /// a node that does not exist is declined, and nothing opens.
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
    entry!(ShowNodeOnCanvas: agents(AgentEffect::Window).unbound());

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
    entry!(ShowNodeInTree: agents(AgentEffect::Window).unbound());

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
    entry!(OpenBranch: agents(AgentEffect::Window).unbound());

    /// Open one branch's commits.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenBranchHistory {
        pub branch: String,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }
    entry!(OpenBranchHistory: agents(AgentEffect::Window).unbound());

    /// Open one commit's changes.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct OpenCommit {
        pub commit_id: String,
        /// Open as the pane's preview tab, which the next preview replaces.
        #[serde(default)]
        pub preview: bool,
    }
    entry!(OpenCommit: agents(AgentEffect::Window).unbound());

    /// Create a branch that starts at a published commit, with that commit's data and history
    ///.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_graph)]
    pub struct CreateBranchAt {
        pub commit_id: String,
    }
    entry!(CreateBranchAt: person(Graph).unbound());
}

pub mod table {
    use crate::registry::prelude::*;
    use gpui::Action;

    /// Walk from the row under the cursor, on a canvas of its own.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_table)]
    pub struct ShowRowOnCanvas;
    entry!(ShowRowOnCanvas: person(Window));

    actions!(
        studio_table,
        [
            /// Move the cell cursor up.
            MoveUp: person(Window),
            /// Move the cell cursor down.
            MoveDown: person(Window),
            /// Move the cell cursor left.
            MoveLeft: person(Window),
            /// Move the cell cursor right.
            MoveRight: person(Window),
            /// Edit the selected cell.
            EditCell: person(Window),
            /// Open the selected text cell in an editor of its own beside its markdown
            /// preview, with what was typed in the cell.
            ExpandCell: person(Window),
            /// Open the link in the selected text cell's first line with the system, as a
            /// node's page opens it.
            OpenCellLink: person(Outside),
            /// Save the cell being edited, or apply the filter being typed.
            ConfirmEdit: person(Graph),
            /// Keep the cell being edited as a draft, to save with the others in one commit.
            StageEdit: person(Window),
            /// Save every draft in the table as one commit.
            SaveDrafts: person(Graph),
            /// Highlight the next value the field being typed in offers.
            SelectNextSuggestion: person(Window),
            /// Highlight the previous value the field being typed in offers.
            SelectPreviousSuggestion: person(Window),
            /// Cancel the edit, or step back one level.
            Cancel: person(Window),
            /// Open the selected row's node as a page.
            OpenRowPage: person(Window),
            /// Pick the row under the cursor for a bulk change, or take it out of the picks.
            PickRow: person(Window),
            /// Pick every row from the last one picked to the row under the cursor.
            PickRowsToHere: person(Window),
            /// Pick every row read.
            PickAllRows: person(Window),
            /// Read the table again: from the branch head, or at the commit it is held at.
            RefreshTable: person(Window),
            /// Add a row.
            InsertRow: person(Graph),
            /// Delete the marked rows, or the row under the cursor, after asking.
            DeleteRow: person(Graph),
            /// Copy the selected cell's value.
            CopyCell: person(Outside),
            /// Add a filter on the selected column.
            AddFilter: person(Window),
            /// Add a filter for the selected cell's value.
            FilterBySelection: person(Window),
            /// Remove every filter from the table.
            ClearFilters: person(Window),
            /// Filter the table from a sentence, which a model turns into filters.
            FilterInWords: person(Outside),
            /// Fill the selected column's cells from other columns, with a model's suggestions
            /// to apply.
            FillColumn: person(Graph),
            /// Save what a view's tab shows now into the view.
            SaveView: person(Views),
            /// Save what the table shows as a new view, under a name.
            SaveViewAsNew: person(Views),
            /// Copy what a node type's table shows as a stored query, for a cluster's queries
            /// folder (spec 024).
            CopyAsStoredQuery: person(Outside).unbound(),
            /// Show the view as it was saved, leaving what was changed in its tab.
            RevertView: person(Window),
        ]
    );
}

pub mod cards {
    //! A Cards tab's keys (spec 048).

    use crate::registry::prelude::*;
    use gpui::Action;

    /// Move the cursor to the card before, in row order.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct MoveLeft;
    entry!(MoveLeft: person(Window));

    /// Move the cursor to the card after, in row order.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct MoveRight;
    entry!(MoveRight: person(Window));

    /// Move the cursor to the card a line up.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct MoveUp;
    entry!(MoveUp: person(Window));

    /// Move the cursor to the card a line down.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct MoveDown;
    entry!(MoveDown: person(Window));

    /// Move the cursor to the first card.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct MoveToFirst;
    entry!(MoveToFirst: person(Window));

    /// Move the cursor to the last card read.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct MoveToLast;
    entry!(MoveToLast: person(Window));

    /// Open the node of the card under the cursor as a page.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct OpenPage;
    entry!(OpenPage: person(Window));

    /// Open the cover's file of the card under the cursor in a tab of its own.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct OpenCover;
    entry!(OpenCover: person(Window));

    /// Walk from the node of the card under the cursor, on a canvas of its own.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct ShowOnCanvas;
    entry!(ShowOnCanvas: person(Window));

    /// Pick the card under the cursor, or take it out of the picks.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct TogglePick;
    entry!(TogglePick: person(Window));

    /// Pick every card read.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct PickAll;
    entry!(PickAll: person(Window));

    /// Take every card out of the picks.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct Cancel;
    entry!(Cancel: person(Window));

    /// Copy the picked nodes' ids, a line each, or the id of the node under the cursor.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct CopyIds;
    entry!(CopyIds: person(Outside));

    /// Show the type's next file property as the cards' cover.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct ShowNextCover;
    entry!(ShowNextCover: person(Window));

    /// Show each cover in its picture's shape, or every cover in a box of one shape.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct ToggleCoverShape;
    entry!(ToggleCoverShape: person(Window));

    /// Show or hide the cards of rows that have no file.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct ToggleCardsWithoutFile;
    entry!(ToggleCardsWithoutFile: person(Window));

    /// Make the cards larger.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct LargerCards;
    entry!(LargerCards: person(Window));

    /// Make the cards smaller.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct SmallerCards;
    entry!(SmallerCards: person(Window));

    /// Read the cards again: from the branch head, or at the commit they are held at.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct Refresh;
    entry!(Refresh: person(Window));

    /// Read again what could not be read, the first page or the next, at the commit the cards
    /// show; Refresh is what moves them to the branch head.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = studio_cards)]
    pub struct Retry;
    entry!(Retry: person(Window));
}

pub mod blob {
    use crate::registry::prelude::*;

    actions!(
        studio_blob,
        [
            /// Choose a file to store in the Blob value: the tab's, or the table cell's under the
            /// cursor.
            ChooseFile: person(Graph),
            /// Clear the Blob value, so it holds none.
            ClearValue: person(Graph),
        ]
    );
}

pub mod node {
    use crate::registry::prelude::*;
    use gpui::Action;
    use schemars::JsonSchema;
    use serde::Deserialize;

    /// Open a node's text property in an editor of its own, beside its preview, or bring its
    /// tab to the front where it is open. Saving it stays yours (`SaveText`).
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_node)]
    pub struct OpenText {
        pub type_name: String,
        pub id: String,
        pub property: String,
        /// The commit to read the value at, the one a field was being edited at; none reads the
        /// branch head. Studio's own views give it, never the action's JSON.
        #[serde(skip)]
        #[schemars(skip)]
        pub read_at: Option<String>,
        /// Text typed in a field before it was opened here, shown over the value read. Studio's
        /// own views give it, never the action's JSON: an agent proposes text with `EditText`.
        #[serde(skip)]
        #[schemars(skip)]
        pub text: Option<String>,
    }
    entry!(OpenText: agents(AgentEffect::Window).unbound());

    impl OpenText {
        /// The property's editor, reading the branch head, with nothing typed.
        pub fn new(
            type_name: impl Into<String>,
            id: impl Into<String>,
            property: impl Into<String>,
        ) -> Self {
            Self {
                type_name: type_name.into(),
                id: id.into(),
                property: property.into(),
                read_at: None,
                text: None,
            }
        }
    }

    /// Propose an edit to a node's text property: open it in its editor, as `OpenText` does,
    /// and change the editor's text as typing would, all the edits or none. The text is not
    /// saved: you save it, or undo the edit with the editor's Undo.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_node)]
    pub struct EditText {
        pub type_name: String,
        pub id: String,
        pub property: String,
        /// Each over the editor's text as it is when the edit lands, none overlapping another.
        pub edits: Vec<TextEdit>,
    }
    entry!(EditText: agents(AgentEffect::Window).unbound());

    /// One change to a text: what lies between two UTF-8 byte offsets becomes `text`.
    #[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
    pub struct TextEdit {
        pub start: usize,
        pub end: usize,
        pub text: String,
        /// What lies between `start` and `end` now, as the edit was written against: empty to
        /// insert. When the text there is other, because the person typed since, no edit of
        /// the call is made.
        pub old: String,
    }

    actions!(
        studio_node,
        [
            /// Save the node field being edited.
            SaveField: person(Graph),
            /// Put the node field being edited back as it was.
            CancelField: person(Window),
            /// Open the text field being edited in an editor of its own, with its preview.
            ExpandField: person(Window),
            /// Save the text in the editor.
            SaveText: person(Graph),
            /// Save every unsaved change of the node shown as one commit.
            SaveNodeDrafts: person(Graph),
            /// Edit the name of the node whose page is shown, which its title shows.
            EditNodeName: person(Window),
            /// Open the page of the node before this one in the list it was opened from.
            PreviousInList: person(Window),
            /// Open the page of the node after this one in the list it was opened from.
            NextInList: person(Window),
        ]
    );
}

pub mod tree {
    use crate::registry::prelude::*;

    actions!(
        studio_tree,
        [
            /// Select the next row.
            SelectNext: person(Window),
            /// Select the previous row.
            SelectPrevious: person(Window),
            /// Expand the selected row, or step into its first child.
            Expand: person(Window),
            /// Collapse the selected row, or go to its parent.
            Collapse: person(Window),
            /// Expand every relationship of the selected node.
            ExpandAll: person(Window),
            /// Collapse the selected row's subtree.
            CollapseAll: person(Window),
            /// Open the selected node's page, or open or close the selected group.
            OpenSelected: person(Window),
            /// Make the selected node the tree's root.
            RerootHere: person(Window),
            /// Show the selected node on the canvas.
            ShowOnCanvas: person(Window),
            /// Clear the text typed to filter the tree.
            ClearFilter: person(Window),
            /// Open a table filtered to the selected node, or to its neighbours in a group.
            OpenTable: person(Window),
            /// Open the selected node's page, or a relationship group's table.
            OpenPage: person(Window),
            /// Show or hide relationship groups with no relationships.
            ToggleEmptyGroups: person(Window),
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
    entry!(SelectNode: person(Window).unbound());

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
    entry!(ExpandNeighbourhood: person(Window).unbound());

    /// Collapse nodes' rows in the tree: the selected node, or those named.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_tree)]
    pub struct CollapseNodes {
        #[serde(default)]
        pub nodes: Vec<crate::NodeId>,
    }
    entry!(CollapseNodes: person(Window).unbound());
}

pub mod query {
    use crate::registry::prelude::*;

    actions!(
        studio_query,
        [
            /// Run the query under the cursor.
            Run: person(Graph),
            /// Show the plan of the query under the cursor.
            Explain: person(Window),
            /// Copy the selected result cell's value.
            CopyCell: person(Outside),
            /// Copy the selected result row as JSON.
            CopyRow: person(Outside),
            /// Save the query to its file, or to this graph's saved queries.
            Save: person(Outside),
            /// Save the query to a file you choose.
            SaveAs: person(Outside),
            /// Read the next page of a paged result, such as a branch diff's.
            NextPage: person(Window),
            /// Move the keyboard between the query and its results.
            ToggleResultsFocus: person(Window),
            /// Select the result cell to the left.
            SelectPreviousColumn: person(Window),
            /// Select the result cell to the right.
            SelectNextColumn: person(Window),
            /// Go to the next problem in the query.
            NextProblem: person(Window),
            /// Go to the previous problem in the query.
            PreviousProblem: person(Window),
            /// Apply the compiler's suggested fix for the problem gone to or under the cursor.
            ApplyFix: person(Window),
        ]
    );
}

pub mod queries {
    use crate::registry::prelude::*;

    actions!(
        studio_queries,
        [
            /// Select the next query in the Queries panel.
            SelectNext: person(Window),
            /// Select the previous query in the Queries panel.
            SelectPrevious: person(Window),
            /// Open the query selected in the Queries panel.
            OpenSelected: person(Window),
        ]
    );
}

pub mod history {
    use crate::registry::prelude::*;

    actions!(
        studio_history,
        [
            /// Go to the next commit matching the search.
            NextMatch: person(Window),
            /// Go to the previous commit matching the search.
            PreviousMatch: person(Window),
            /// Start a new branch at the selected commit.
            NewBranchHere: person(Graph),
            /// Read the commit's next changes, or try again a read of them that failed.
            LoadMoreChanges: person(Window),
            /// Read a node's history further back: the 200 commits before those read, or try
            /// again a read of them that failed (spec 046).
            ReadOlderCommits: person(Window),
            /// Search the commits before a node's history read for the one that created the
            /// node (spec 046).
            FindWhenCreated: person(Window),
        ]
    );
}

pub mod changes {
    use crate::registry::prelude::*;

    actions!(
        studio_changes,
        [
            /// Open the page of the selected change's node or relationship, as the change left
            /// it, or as it was before a removal.
            OpenChanged: person(Window),
            /// Unfold the selected change to what it holds, or fold it back to its line.
            ToggleChange: person(Window),
        ]
    );
}

pub mod review {
    use crate::registry::prelude::*;

    actions!(
        studio_review,
        [
            /// Go to the next entity the branch changed.
            NextChange: person(Window),
            /// Go to the previous entity.
            PreviousChange: person(Window),
            /// Go to the next conflict, else the next change nobody looked at.
            NextOpen: person(Window),
            /// Select the record's next change, a property or a relationship, for the keys to
            /// decide on alone.
            NextLeaf: person(Window),
            /// Select the record's previous change.
            PreviousLeaf: person(Window),
            /// Reject the selected change, or the entity's changes: they are undone on the
            /// branch before the merge. Again, it takes the rejection back.
            Reject: person(Window),
            /// Mark the selected change, or the entity's changes, as not looked at, as before it
            /// was opened.
            MarkNotLookedAt: person(Window),
            /// Reject every change of the selected entity's type; again, take it back.
            RejectType: person(Window),
            /// Mark every change of the selected entity's type looked at.
            MarkTypeLookedAt: person(Window),
            /// Reject every change on the branch; again, take every rejection back.
            RejectBranch: person(Window),
            /// Mark every change on the branch looked at.
            MarkBranchLookedAt: person(Window),
            /// See what merging comes to, the undo of what was rejected, the merge or the
            /// deletion, before it runs.
            Finish: person(Window),
            /// Run what the summary says.
            ConfirmFinish: person(Graph),
            /// Close the summary without running it.
            CancelFinish: person(Window),
            /// Edit the current change's node on the reviewed branch.
            EditChange: person(Window),
            /// Summarize the branch's changes with a model, for the reviewer.
            Summarize: person(Outside),
        ]
    );
}

pub mod canvas {
    use crate::registry::prelude::*;

    actions!(
        studio_canvas,
        [
            /// Fit the graph, or an image, to its view.
            FitToWindow: agents(AgentEffect::Window),
            /// Zoom in.
            ZoomIn: agents(AgentEffect::Window),
            /// Zoom out.
            ZoomOut: agents(AgentEffect::Window),
            /// Show an image at its own size, one image pixel to one screen point.
            ActualSize: person(Window),
            /// Expand the selected node.
            ExpandNode: person(Window),
            /// Collapse the selected node.
            CollapseNode: person(Window),
            /// Select the nearest node to the left.
            MoveLeft: person(Window),
            /// Select the nearest node to the right.
            MoveRight: person(Window),
            /// Select the nearest node above.
            MoveUp: person(Window),
            /// Select the nearest node below.
            MoveDown: person(Window),
            /// Open the selected node's page.
            OpenSelectedPage: person(Window),
            /// Center and zoom on the selected node.
            FocusSelected: person(Window),
            /// Follow the selected single-target relationship (a manager, a parent folder) hop
            /// after hop, to the end of its chain.
            FollowRelationship: person(Window),
            /// Select the node the selected one was reached from.
            WalkBack: person(Window),
            /// Go back down the path walked with WalkBack.
            WalkForward: person(Window),
            /// Mark every chip on the canvas.
            SelectAll: person(Window),
            /// Unmark the marked chips.
            ClearSelection: person(Window),
            /// Let the layout place every node again, forgetting where nodes were dragged.
            ResetLayout: agents(AgentEffect::Window),
            /// Start a new canvas walk from the selected node, in a tab of its own.
            RerootHere: person(Window).unbound(),
            /// Draw again the nodes hidden from the canvas.
            ShowHidden: agents(AgentEffect::Window).unbound(),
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
    entry!(SelectNode: agents(AgentEffect::Window).unbound());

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
    entry!(ExpandNeighbourhood: agents(AgentEffect::Window).unbound());

    /// Collapse nodes: the marked nodes, or the selected one.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_canvas)]
    pub struct CollapseNodes {
        #[serde(default)]
        pub nodes: Vec<crate::NodeId>,
    }
    entry!(CollapseNodes: agents(AgentEffect::Window).unbound());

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
    entry!(ShowMore: agents(AgentEffect::Window).unbound());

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
    entry!(HideNodes: agents(AgentEffect::Window).unbound());

    /// Keep nodes where they are drawn: the marked nodes, or the selected one.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_canvas)]
    pub struct PinNodes {
        #[serde(default)]
        pub nodes: Vec<crate::NodeId>,
    }
    entry!(PinNodes: agents(AgentEffect::Window).unbound());

    /// Let the layout place nodes again: the marked nodes, or the selected one.
    #[derive(
        Clone, Debug, Default, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action,
    )]
    #[action(namespace = studio_canvas)]
    pub struct UnpinNodes {
        #[serde(default)]
        pub nodes: Vec<crate::NodeId>,
    }
    entry!(UnpinNodes: agents(AgentEffect::Window).unbound());

    /// Center and zoom on a node, close enough to read, as F does on the selected one.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio_canvas)]
    pub struct FocusNode {
        pub type_name: String,
        pub id: String,
    }
    entry!(FocusNode: agents(AgentEffect::Window).unbound());

    /// Follow a node's single-target relationship (a manager, a parent folder) hop after hop, to
    /// the end of its chain, as ⌥↵ does on the selected one: `relationship` with its direction
    /// from the node (`out:ReportsTo`), whose pill the node shows; none, the relationship the
    /// node was reached through.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio_canvas)]
    pub struct FollowFrom {
        pub type_name: String,
        pub id: String,
        #[serde(default)]
        pub relationship: Option<String>,
    }
    entry!(FollowFrom: agents(AgentEffect::Window).unbound());

    /// Zoom the canvas to `zoom` around the middle of its view, as the zoom keys step it: 1 draws
    /// the chips at their own size and 2 is the closest; the farthest is a little past the zoom
    /// that fits the whole walk.
    #[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
    #[action(namespace = studio_canvas)]
    pub struct ZoomTo {
        pub zoom: f32,
    }
    entry!(ZoomTo: agents(AgentEffect::Window).unbound());
}

pub mod ontology {
    use crate::registry::prelude::*;

    actions!(
        studio_ontology,
        [
            /// Go back to the type in focus before, or to the domains.
            Back: person(Window),
            /// Show the domains.
            ShowDomains: person(Window).unbound(),
            /// Point at the next type, or the next relationship of the type in focus.
            SelectNext: person(Window),
            /// Point at the previous type, or the previous relationship of the type in focus.
            SelectPrevious: person(Window),
            /// Bring the type pointed at into focus.
            Open: person(Window),
        ]
    );
}

pub mod update {
    use crate::registry::prelude::*;

    actions!(
        studio_update,
        [
            /// Check for a newer version of Omnigraph Studio.
            CheckForUpdates: person(Outside)
                .unbound()
                .when("Studio is checking for an update already, or has found one."),
            /// Restart to finish installing the update that is ready.
            RestartToUpdate: person(Outside)
                .unbound()
                .when("No update is ready to install."),
            /// Open the newer version's download in the browser.
            DownloadUpdate: person(Outside)
                .unbound()
                .when("No newer version is ready to download."),
            /// Open the release notes of the update, or of this version.
            ViewReleaseNotes: person(Outside).unbound(),
        ]
    );
}

/// The agent chat panel (prototype): a conversation with Claude Code or Codex on this computer,
/// or a scripted demo of one.
///
/// Each entry is the person's alone. Only showing the panel and opening a session in a tab change
/// no more than the window; the rest talk to the agent's program on this computer (a message, a
/// stop, a decision, an answer), which runs commands and edits files as it is allowed, or keep a
/// session in Studio's sessions file, so they reach outside it.
pub mod agent_chat {
    use crate::registry::prelude::*;
    use gpui::Action;
    use schemars::JsonSchema;
    use serde::Deserialize;

    actions!(
        studio_agent_chat,
        [
            /// Show the agent chat panel and put the keyboard in its composer.
            OpenAgentChat: person(Window),
            /// Send the message in the agent composer.
            Send: person(Outside),
            /// Stop the agent's current turn.
            Stop: person(Outside),
            /// Start a new conversation with the same agent.
            NewConversation: person(Outside),
            /// Play the demo conversation: a scripted agent that needs nothing installed.
            PlayDemo: person(Outside),
            /// Allow what the agent is waiting on, once.
            Allow: person(Outside),
            /// Deny what the agent is waiting on.
            Deny: person(Outside),
            /// Show or hide the details of what the agent is waiting on: where it acts and
            /// what it runs or changes.
            ToggleApprovalDetails: person(Window),
            /// Skip the agent's question.
            SkipQuestion: person(Outside),
            /// Answer the agent's question with every option picked, where it takes several.
            AnswerQuestion: person(Outside),
            /// Talk to Claude Code on this computer.
            UseClaudeCode: person(Outside),
            /// Talk to Codex on this computer.
            UseCodex: person(Outside),
            /// Open the agent panel's session in a tab of its own, or bring its tab to the
            /// front.
            OpenSessionInTab: person(Window),
            /// Pick the folder the session's agent works in, with the system's folder picker,
            /// from its next start on.
            PickWorkingFolder: person(Outside),
        ]
    );

    /// Answer the agent's question with one of its options, counted from zero; where it takes
    /// several, pick or unpick that option.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_agent_chat)]
    pub struct ChooseOption {
        pub index: usize,
    }
    entry!(ChooseOption: person(Outside));

    /// Delete a kept agent session, by its id: its conversation and its unsent text leave
    /// Studio's sessions file; the agent's own files and anything it changed are not touched.
    /// Asked first. A session open in Studio (shown, or its agent working) is not deleted.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = studio_agent_chat)]
    pub struct DeleteSession {
        pub id: String,
    }
    entry!(DeleteSession: person(Outside).unbound());
}

#[cfg(test)]
mod tests {
    use super::graph::{PageList, ResultNode};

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
            assert_eq!(serde_json::to_value(view).unwrap(), view.slug().as_str());
        }
    }
}
