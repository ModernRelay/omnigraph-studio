//! Studio's settings document (spec 002): built-in defaults, then the user's `settings.json` in
//! Studio's data directory. Theme and font keys pass through to Zed's settings store, which Zed's
//! `ui`, `theme_settings` and `editor` read; Studio's own keys live under `studio`.
//!
//! The file is the person's text: it may hold comments, a value that does not fit costs only its
//! own setting, and Studio's writes change only the settings that changed ([`document`]). The
//! problems of `keymap.json` are kept here too, so the settings tab and the toast show both files.
//!
//! Layer 1 (`docs/architecture.md`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use gpui::{App, BorrowAppContext, Global};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use settings::{ParseStatus, SettingsStore};

mod document;
mod fields;
mod files;

pub use document::Reading;

pub use files::{
    Access, run_in_turn, set_aside, write_atomic, write_atomic_in_turn, write_new, writes_done,
};

pub use fields::{Choice, FieldKind, Scope, SettingField, SettingsValues, fields, sections};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ThemeChoice {
    /// Follow the system, or always use the light or dark theme.
    #[schemars(title = "Theme")]
    pub mode: ThemeMode,
    /// The theme used in light appearance.
    #[schemars(title = "Light theme", extend("x-control" = "theme"))]
    pub light: String,
    /// The theme used in dark appearance.
    #[schemars(title = "Dark theme", extend("x-control" = "theme"))]
    pub dark: String,
}

impl Default for ThemeChoice {
    fn default() -> Self {
        Self {
            mode: ThemeMode::System,
            light: "Studio Light".into(),
            dark: "Studio Dark".into(),
        }
    }
}

/// Spacing in Zed's `ui` components.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    Compact,
    #[default]
    Default,
    Comfortable,
}

/// How the window's surfaces are drawn (spec 002, "Visual language").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WindowStyle {
    /// Columns on solid panels, split by hairlines.
    #[default]
    Flat,
    /// The document and inspector float as translucent sheets over a faint wash.
    Glass,
}

/// Whether Studio moves things on screen (constitution VII: reduced motion keeps fades only).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReduceMotion {
    /// As the system's accessibility setting asks.
    #[default]
    System,
    /// Nothing glides or slides: the canvas's chips and view land at once, and what comes up
    /// fades in place.
    On,
    /// Motion whatever the system asks.
    Off,
}

/// Where the bottom panel spans, as Zed's `bottom_dock_layout`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BottomDockLayout {
    /// Under the document only.
    #[default]
    Contained,
    /// Across the whole window, under the sidebar and the inspector too.
    Full,
    /// Under the sidebar and the document; the inspector keeps its full height.
    LeftAligned,
    /// Under the document and the inspector; the sidebar keeps its full height.
    RightAligned,
}

/// A dock, as a panel's placement names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DockSide {
    Left,
    Right,
    Bottom,
}

/// Where a panel sits when the person moved it from its own dock (its status-bar button's
/// right-click menu), as Zed's per-panel `dock` setting.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct PanelPlacement {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dock: Option<DockSide>,
}

/// The interface font when the person has not chosen one: Inter, Tower's typeface, which
/// `studio_theme` bundles and loads (`assets/fonts/inter/`).
pub const DEFAULT_UI_FONT: &str = "Inter";

/// Studio's own settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct StudioOptions {
    /// Solid panels, or the document as a sheet over a faint wash.
    #[schemars(title = "Window style", extend("x-section" = "Appearance"))]
    pub window_style: WindowStyle,
    /// The corners of cards and menus; every other corner follows from them.
    #[schemars(
        title = "Corner radius",
        range(min = 0, max = 20),
        extend("x-section" = "Appearance", "x-step" = 1)
    )]
    pub corner_radius: u32,
    /// Which columns the bottom panel spans, from the document alone to the whole window.
    #[schemars(title = "Bottom panel", extend("x-section" = "Appearance"))]
    pub bottom_dock_layout: BottomDockLayout,
    /// Keep things still: the canvas lands at once and dialogs fade in place.
    #[schemars(title = "Reduce motion", extend("x-section" = "Appearance"))]
    pub reduce_motion: ReduceMotion,
    /// Rows read per page in type tables.
    #[schemars(
        title = "Table page size",
        range(min = 25, max = 1000),
        extend("x-section" = "Browsing", "x-step" = 25, "x-per-graph" = true)
    )]
    pub type_table_page_size: u32,
    /// Neighbours shown per page in the relationship tree.
    #[schemars(
        title = "Relationship page size",
        range(min = 10, max = 500),
        extend("x-section" = "Browsing", "x-step" = 10, "x-per-graph" = true)
    )]
    pub tree_page_size: u32,
    /// Most nodes the canvas draws before offering a table instead.
    #[schemars(
        title = "Canvas node limit",
        range(min = 500, max = 20000),
        extend("x-section" = "Browsing", "x-step" = 500, "x-per-graph" = true)
    )]
    pub canvas_max_nodes: u32,
    /// Seconds between checks that the server still answers.
    #[schemars(
        title = "Health check interval",
        range(min = 5, max = 600),
        extend("x-section" = "Connections", "x-step" = 5)
    )]
    pub health_check_seconds: u64,
    /// Show Studio's memory and CPU use at the end of the footer.
    #[schemars(title = "Show memory and CPU", extend("x-section" = "Appearance"))]
    pub show_performance: bool,
    /// Check for a newer Studio every hour and install it on macOS, ready at the next restart.
    #[schemars(title = "Update automatically", extend("x-section" = "Updates"))]
    pub auto_update: bool,
}

impl Default for StudioOptions {
    fn default() -> Self {
        Self {
            window_style: WindowStyle::default(),
            corner_radius: 10,
            bottom_dock_layout: BottomDockLayout::default(),
            reduce_motion: ReduceMotion::default(),
            type_table_page_size: 100,
            tree_page_size: 50,
            canvas_max_nodes: 2000,
            health_check_seconds: 30,
            show_performance: true,
            auto_update: true,
        }
    }
}

/// One graph's own values for the settings marked `x-per-graph`, over `studio` (spec 002),
/// its saved table views (spec 004), the property each type's nodes are named by and what each
/// type's cards show (spec 048). Each value is unset unless the person chose it for this graph.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct GraphOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub type_table_page_size: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree_page_size: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canvas_max_nodes: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<SavedView>,
    /// The property that names each type's nodes, by type, where the person chose one; other
    /// types are named by their `name`, `title` or key (spec 002, "Node names").
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// What a type's cards show, by type, where the person changed it in a Cards tab; other
    /// types show the default card (spec 048, "Format").
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub cards: BTreeMap<String, CardFormat>,
    /// For a stored read, the node type each of its result columns holds the key of, by
    /// column, where the person said so (spec 060): `{"outstanding_tasks": {"t.slug": "Task"}}`.
    /// The catalog does not say which node a column names until Omnigraph adds it (E43).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub row_nodes: BTreeMap<String, BTreeMap<String, String>>,
    /// For a stored read, the result column whose text names the nodes a linked key column holds,
    /// by key column, where the person chose one (spec 061): `{"outstanding_tasks": {"t.slug":
    /// "t.title"}}` shows "Fix the export timeout" for `t-103` in a tree and on a canvas. Never
    /// guessed from a column's name; a column the result no longer has is ignored.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub row_labels: BTreeMap<String, BTreeMap<String, String>>,
    /// For a stored query, the node type each of its `String` parameters takes the key of, by
    /// parameter, where the person said so (spec 060): `{"close_task": {"slug": "Task"}}`. The
    /// query is then offered on that type's nodes, with the node's key filled in. The catalog
    /// does not say which node a parameter names until Omnigraph adds it (E68).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub node_params: BTreeMap<String, BTreeMap<String, String>>,
}

/// What a type's cards show (spec 048, "Format"): their fields in order, their cover, the
/// cover's shape, whether cards without a file are shown, and their size. A preference kept on
/// this computer: Omnigraph has no notion of a card.
///
/// ```json
/// { "fields": ["body", "written"], "cover": { "property": "attachment" }, "shape": "picture",
///   "without_file": "hide", "size": "large" }
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CardFormat {
    /// The properties a card shows under its title, by name, in card order; at most
    /// [`CardFormat::MOST_FIELDS`]. Absent, the default rule chooses them: the type's first
    /// three properties in schema order that are not its name, its key, a file or a vector.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
    /// The file a card shows as its cover. Absent, the type's first file property.
    #[serde(skip_serializing_if = "CardCover::is_first")]
    pub cover: CardCover,
    /// The cover's shape: one box for every card, or each picture's own. Absent, the default
    /// rule chooses: a picture's own when a card shows a cover and no field, else the box.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape: Option<CoverShape>,
    /// Whether the cards of rows with no file are shown. Absent, by the same rule as the shape:
    /// hidden when a card shows a cover and no field, else shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub without_file: Option<WithoutFile>,
    #[serde(skip_serializing_if = "CardSize::is_medium")]
    pub size: CardSize,
}

/// The shape a card's cover takes (spec 048, owner's call 2026-12-09): `"fixed"`, a box 4 wide
/// by 3 high on every card, so every card of a tab is one height and the cards are a grid; or
/// `"picture"`, each cover in its own picture's shape, the cards in columns as Gallery's
/// masonry was. Either way cards are placed in row order, each into the shortest column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CoverShape {
    Fixed,
    Picture,
}

impl CoverShape {
    pub fn other(self) -> Self {
        match self {
            CoverShape::Fixed => CoverShape::Picture,
            CoverShape::Picture => CoverShape::Fixed,
        }
    }
}

/// Whether a Cards tab shows the cards of rows whose cover file is empty or missing (spec 048):
/// `"show"` or `"hide"`. A query cannot filter on a file, so this is decided as the cards are
/// read, not by the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WithoutFile {
    Show,
    Hide,
}

impl WithoutFile {
    pub fn other(self) -> Self {
        match self {
            WithoutFile::Show => WithoutFile::Hide,
            WithoutFile::Hide => WithoutFile::Show,
        }
    }
}

impl CardFormat {
    /// The most fields a card shows.
    pub const MOST_FIELDS: usize = 8;

    /// Whether this is the format a type has when none is kept for it.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The file a card shows as its cover (spec 048): written `"none"`, or
/// `{ "property": "<name>" }`; left out for the type's first file property.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CardCover {
    /// The type's first file property; no cover for a type with none.
    #[default]
    First,
    /// No cover: a card is its title and its fields.
    None,
    /// This file property.
    Property(String),
}

impl CardCover {
    fn is_first(&self) -> bool {
        *self == CardCover::First
    }
}

/// How large a Cards tab draws its cards (spec 048): the least its columns are wide.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CardSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl CardSize {
    pub const ALL: [CardSize; 3] = [CardSize::Small, CardSize::Medium, CardSize::Large];

    fn is_medium(&self) -> bool {
        *self == CardSize::Medium
    }

    /// The next size up; Large stays.
    pub fn larger(self) -> Self {
        match self {
            CardSize::Small => CardSize::Medium,
            _ => CardSize::Large,
        }
    }

    /// The next size down; Small stays.
    pub fn smaller(self) -> Self {
        match self {
            CardSize::Large => CardSize::Medium,
            _ => CardSize::Small,
        }
    }
}

/// A named filter, order, grouping and set of columns for one type's table (spec 004), listed
/// in the sidebar and opened in its own tab (spec 024).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SavedView {
    /// What names the view while its name changes: its tab and its row. Empty in a view saved
    /// before views had ids, which goes by [`SavedView::key`] until it is next changed.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub name: String,
    /// The shape it opens in: the one last shown.
    #[serde(skip_serializing_if = "ViewShape::is_table")]
    pub shape: ViewShape,
    /// The type a type view shows; empty in a query view.
    #[serde(rename = "type", skip_serializing_if = "String::is_empty")]
    pub type_name: String,
    /// The query a query view runs; `None` in a type view (spec 024).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<ViewQuery>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<SavedFilter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<SavedSort>,
    /// The property the rows are grouped by.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_by: Option<String>,
    /// Column keys the table does not show.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
    /// Column keys in the order the table shows them; empty is schema order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    /// A query view of a stored read the person put into branch review (spec 060): a branch's
    /// review shows how its answer, with these values, changes between the commits reviewed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub in_review: bool,
}

/// How a view arranges the rows and columns of an answer it already holds (spec 063): the
/// fields of a [`SavedView`] that say which rows, in what order, grouped how, and which columns.
/// One value, so the tab's working copy, the saved view and a review's watch all compare and
/// copy the same five fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Arrangement {
    pub filters: Vec<SavedFilter>,
    pub sort: Option<SavedSort>,
    pub group_by: Option<String>,
    pub hidden: Vec<String>,
    pub order: Vec<String>,
}

impl Arrangement {
    /// Whether it changes nothing: every row, in the order read, every column.
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }

    /// Whether it narrows, orders or groups rows (what needs the whole answer), not only which
    /// columns show.
    pub fn touches_rows(&self) -> bool {
        !self.filters.is_empty() || self.sort.is_some() || self.group_by.is_some()
    }

    /// The same arrangement, whatever order its hidden keys were listed in.
    pub fn same_as(&self, other: &Arrangement) -> bool {
        let sorted = |a: &Arrangement| {
            let mut hidden = a.hidden.clone();
            hidden.sort();
            hidden
        };
        self.filters == other.filters
            && self.sort == other.sort
            && self.group_by == other.group_by
            && self.order == other.order
            && sorted(self) == sorted(other)
    }
}

/// Where a view's rows come from (spec 024, 065): exactly one of a stored query, a query of a
/// `.gq` file, or a query the view holds itself. Settings are the person's text, so a record that
/// names none of them or several is read as [`ViewSource::Unusable`], kept as written and never
/// run, rather than guessed at by which field comes first.
#[derive(Debug, Clone, PartialEq)]
pub enum ViewSource {
    /// A stored query the server serves by name.
    Stored(String),
    /// A query of a `.gq` file, by the file's path, named by [`ViewQuery::name`].
    File(String),
    /// A query the view holds itself, as written in a scratch tab (spec 065): the one
    /// declaration with only what it needs ahead of it, exactly as the answer the view was made
    /// from ran, named by [`ViewQuery::name`]. It is read before it runs.
    Inline(String),
    /// What the settings hold names no source, or more than one, or a query without its name.
    Unusable(Unusable),
}

/// The fields of a view's query as the settings hold them, for a record that names no one source.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Unusable {
    stored: String,
    file: String,
    text: String,
}

impl Unusable {
    /// Why the view cannot run, in words.
    pub fn why(&self, name: &str) -> &'static str {
        let named = [&self.stored, &self.file, &self.text]
            .iter()
            .filter(|field| !field.is_empty())
            .count();
        match named {
            0 => "it names no query to run",
            1 if name.is_empty() => "it does not name the query in its file or text",
            _ => "it names more than one source for its query",
        }
    }
}

/// The query a view runs (spec 024): its [`ViewSource`], the query's name where the source holds
/// several, and the values of its parameters. The parameters are the view's filters.
///
/// Settings keep it flat, as they always have: `stored`, or `file` and `name`, or `text` and
/// `name`, and `params`; see [`ViewQueryWire`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(from = "ViewQueryWire", into = "ViewQueryWire")]
#[schemars(with = "ViewQueryWire")]
pub struct ViewQuery {
    pub source: ViewSource,
    /// The name of the query in a file or in held text; empty for a stored query.
    pub name: String,
    /// The parameters' values, as the parameter bar holds them.
    pub params: serde_json::Map<String, serde_json::Value>,
}

/// A view's query as the settings file writes it: the one shape every release read and wrote.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ViewQueryWire {
    /// The stored query's name in the graph's catalog.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stored: String,
    /// The `.gq` file whose query the view runs, by its path.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// The name of the query in `file`, or in `text`, the view runs.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// A query the view holds itself (spec 065).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub params: serde_json::Map<String, serde_json::Value>,
}

impl From<ViewQueryWire> for ViewQuery {
    fn from(wire: ViewQueryWire) -> Self {
        let ViewQueryWire {
            stored,
            file,
            name,
            text,
            params,
        } = wire;
        let named = [&stored, &file, &text]
            .iter()
            .filter(|field| !field.is_empty())
            .count();
        let source = match (named, name.is_empty()) {
            (1, _) if !stored.is_empty() => ViewSource::Stored(stored),
            (1, false) if !file.is_empty() => ViewSource::File(file),
            (1, false) => ViewSource::Inline(text),
            _ => ViewSource::Unusable(Unusable { stored, file, text }),
        };
        ViewQuery {
            source,
            name,
            params,
        }
    }
}

impl From<ViewQuery> for ViewQueryWire {
    fn from(query: ViewQuery) -> Self {
        let mut wire = ViewQueryWire {
            name: query.name,
            params: query.params,
            ..Default::default()
        };
        match query.source {
            ViewSource::Stored(stored) => wire.stored = stored,
            ViewSource::File(file) => wire.file = file,
            ViewSource::Inline(text) => wire.text = text,
            ViewSource::Unusable(Unusable { stored, file, text }) => {
                (wire.stored, wire.file, wire.text) = (stored, file, text)
            }
        }
        wire
    }
}

impl ViewQuery {
    fn of(source: ViewSource, name: String) -> Self {
        ViewQuery {
            source,
            name,
            params: serde_json::Map::new(),
        }
    }

    /// A view of the stored query `stored`.
    pub fn stored(stored: impl Into<String>) -> Self {
        Self::of(ViewSource::Stored(stored.into()), String::new())
    }

    /// A view of the query `name` of the file at `path`.
    pub fn file(path: impl Into<String>, name: impl Into<String>) -> Self {
        Self::of(ViewSource::File(path.into()), name.into())
    }

    /// A view that holds the query `name` as `text`.
    pub fn inline(text: impl Into<String>, name: impl Into<String>) -> Self {
        Self::of(ViewSource::Inline(text.into()), name.into())
    }

    /// With these parameter values.
    pub fn with_params(mut self, params: serde_json::Map<String, serde_json::Value>) -> Self {
        self.params = params;
        self
    }

    /// The stored query's name, when the source is one.
    pub fn stored_name(&self) -> Option<&str> {
        match &self.source {
            ViewSource::Stored(name) => Some(name),
            _ => None,
        }
    }

    /// The file's path, when the source is a file's query.
    pub fn file_path(&self) -> Option<&str> {
        match &self.source {
            ViewSource::File(path) => Some(path),
            _ => None,
        }
    }

    /// Moves a file's query to `path`; any other source is left as it is.
    pub fn set_file_path(&mut self, path: String) {
        if let ViewSource::File(file) = &mut self.source {
            *file = path;
        }
    }

    /// What the view runs, as a row's tooltip says it: the stored query's name, the file's
    /// query as `people in people.gq`, or the scratch query's name.
    pub fn label(&self) -> String {
        match &self.source {
            ViewSource::Stored(stored) => stored.clone(),
            ViewSource::File(path) => {
                let file = std::path::Path::new(path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.clone());
                format!("{} in {file}", self.name)
            }
            ViewSource::Inline(_) => format!("{} (scratch query)", self.name),
            ViewSource::Unusable(_) => "a query it cannot run".to_owned(),
        }
    }

    /// Why the view cannot run, when the settings name no one source for it.
    pub fn fault(&self) -> Option<&'static str> {
        match &self.source {
            ViewSource::Unusable(fault) => Some(fault.why(&self.name)),
            _ => None,
        }
    }

    /// Whether `other` runs the same query with the same values: a query's text is the same
    /// whatever whitespace trails it, which a declaration read from an editor does not have.
    pub fn same_as(&self, other: &ViewQuery) -> bool {
        let same_source = match (&self.source, &other.source) {
            (ViewSource::Inline(a), ViewSource::Inline(b)) => a.trim_end() == b.trim_end(),
            (a, b) => a == b,
        };
        same_source && self.name == other.name && self.params == other.params
    }
}

/// How a view shows its rows (spec 024).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ViewShape {
    #[default]
    Table,
    Tree,
    Canvas,
}

impl ViewShape {
    fn is_table(&self) -> bool {
        *self == ViewShape::Table
    }
}

impl SavedView {
    /// The view's id: its own, or for one saved before views had ids, one made from its type
    /// and name, which stay unique per graph until it is changed and given its own.
    pub fn key(&self) -> String {
        if self.id.is_empty() {
            format!("{}/{}", self.type_name, self.name)
        } else {
            self.id.clone()
        }
    }

    /// How the view arranges an answer's rows and columns.
    pub fn arrangement(&self) -> Arrangement {
        Arrangement {
            filters: self.filters.clone(),
            sort: self.sort.clone(),
            group_by: self.group_by.clone(),
            hidden: self.hidden.clone(),
            order: self.order.clone(),
        }
    }

    /// The view with `arrangement` in place of its own.
    pub fn arranged(self, arrangement: Arrangement) -> SavedView {
        SavedView {
            filters: arrangement.filters,
            sort: arrangement.sort,
            group_by: arrangement.group_by,
            hidden: arrangement.hidden,
            order: arrangement.order,
            ..self
        }
    }

    /// Whether `other` shows the same rows the same way: the same filters, order, grouping and
    /// columns, whatever it is named.
    pub fn shows_as(&self, other: &SavedView) -> bool {
        let hidden = |view: &SavedView| {
            let mut hidden = view.hidden.clone();
            hidden.sort();
            hidden
        };
        self.type_name == other.type_name
            && self.query == other.query
            && self.filters == other.filters
            && self.sort == other.sort
            && self.group_by == other.group_by
            && hidden(self) == hidden(other)
            && self.order == other.order
    }
}

/// A new view's id: 16 random bytes in hex.
pub fn new_view_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // A clock is unique enough for one person's views when the system has no randomness.
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        bytes = nanos.to_le_bytes();
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A filter as the table holds it: a property or relationship key, an operator's key
/// (`gq_language::FilterOp::key`) and its value.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SavedFilter {
    pub property: String,
    pub op: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SavedSort {
    pub property: String,
    pub descending: bool,
}

/// Sets or clears one entry of a two-level map, leaving no empty level.
fn set_link(
    links: &mut BTreeMap<String, BTreeMap<String, String>>,
    outer: &str,
    inner: &str,
    value: Option<String>,
) {
    let level = links.entry(outer.to_owned()).or_default();
    match value {
        Some(value) => {
            level.insert(inner.to_owned(), value);
        }
        None => {
            level.remove(inner);
        }
    }
    links.retain(|_, level| !level.is_empty());
}

impl GraphOverrides {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The browsing limits in effect for one graph: its overrides, else `studio`'s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphOptions {
    pub type_table_page_size: u32,
    pub tree_page_size: u32,
    pub canvas_max_nodes: u32,
}

/// The property that names one type's nodes in a graph, and the ones that can (spec 002, "Node
/// names"): what a chip's "Show as", a table's "Name rows by" and the settings tab offer.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeNaming {
    /// The graph's `graphs` key ([`overrides_key`]).
    pub graph: String,
    pub type_name: String,
    /// The property chosen for this graph, when one is and it can name a node.
    pub chosen: Option<String>,
    /// What names the nodes when none is chosen.
    pub default: String,
    /// Every property that can name the nodes, in schema order.
    pub candidates: Vec<String>,
}

impl TypeNaming {
    /// Names the type's nodes by `choice` in this graph, or by its default when `None`.
    pub fn choose(&self, choice: Option<String>, cx: &mut App) {
        let (graph, type_name) = (self.graph.clone(), self.type_name.clone());
        update(cx, move |settings| {
            settings.set_label(&graph, &type_name, choice)
        });
    }
}

/// A graph's one key for everything Studio saves of it: its server's key and its id,
/// `<server>/<graph id>`. The server's key is the first part of the graph's address
/// (`graph_store::graph_list::At::key`: `server:<url>` or a cluster's identity), and a graph id
/// holds no `/`.
/// Its `graphs` settings, its tabs and drafts, and its saved queries' folder ([`queries_dir`])
/// are kept under it, as the windows a start reopens name the graph.
pub fn overrides_key(target: &str, graph: &str) -> String {
    format!("{target}/{graph}")
}

/// Model calls through OpenRouter (spec 019): the model each kind of task runs on, whether a
/// key is stored, and the tasks allowed to send their input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ModelSettings {
    /// Gives short answers, such as a filled column's cells; Claude Haiku 5.5 takes 1 to 3 s.
    #[schemars(title = "Fast model", extend("x-control" = "model"))]
    pub fast: String,
    /// Turns a sentence into a table filter; in tests Gemini 3.8 Flash was right most often, in
    /// about 3 s.
    #[schemars(title = "Filter model", extend("x-control" = "model"))]
    pub filter: String,
    /// Writes branch summaries; in tests Claude Sonnet 5.5 wrote the best, in about 10 s.
    #[schemars(title = "Careful model", extend("x-control" = "model"))]
    pub careful: String,
    /// Kept in the system keychain; without it, Studio sends nothing to OpenRouter.
    #[schemars(title = "OpenRouter key", extend("x-control" = "openrouter-key"))]
    pub key_stored: bool,
}

impl Default for ModelSettings {
    fn default() -> Self {
        Self {
            fast: "anthropic/claude-haiku-5.5".into(),
            filter: "google/gemini-3.8-flash".into(),
            careful: "anthropic/claude-sonnet-5.5".into(),
            key_stored: false,
        }
    }
}

/// Which builds Studio's updater follows (spec 057): which signed manifest it reads, and
/// nothing else.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    /// Full releases, each with a version of its own.
    #[default]
    Stable,
    /// A build of main, made once a day after its checks pass. Choosing stable again keeps this
    /// build until a stable release newer than it comes out.
    Edge,
}

impl UpdateChannel {
    /// The channel's name, as the setting writes it: `stable`, `edge`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Edge => "edge",
        }
    }
}

/// How Studio updates itself (spec 057).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct UpdateSettings {
    /// Which builds Studio updates to. Edge brings changes as soon as they are made, and may
    /// break more often; every build either channel installs is signed.
    #[schemars(title = "Channel")]
    pub channel: UpdateChannel,
}

/// Omnigraph Cloud's control plane, which Studio offers by default (spec 021).
pub const OMNIGRAPH_CLOUD: &str = "https://platform.omnigraph.dev";

/// Omnigraph Cloud's page on omnigraph.dev, whose form joins its waitlist: Studio opens it in
/// the browser, with a constant query naming the place in Studio it was opened from, and sends
/// nothing itself (spec 047).
pub const OMNIGRAPH_CLOUD_WAITLIST: &str = "https://www.omnigraph.dev/cloud";

/// The whole settings document. Each field's doc comment is its row's description in the
/// settings tab, and its `schemars` attributes give the title, section, range and control
/// ([`fields`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct StudioSettings {
    #[schemars(extend("x-section" = "Appearance"))]
    pub theme: ThemeChoice,
    /// The font for menus, tables and panels, Inter by default.
    #[schemars(
        title = "Interface font",
        extend("x-section" = "Appearance", "x-control" = "font")
    )]
    pub ui_font_family: Option<String>,
    /// Text size for menus, tables and panels.
    // The range is `FONT_SIZES`, which a test holds this to.
    #[schemars(
        title = "Interface font size",
        range(min = 10, max = 24),
        extend("x-section" = "Appearance", "x-step" = 1)
    )]
    pub ui_font_size: f32,
    /// The font of the query editor. Default keeps Zed's.
    #[schemars(
        title = "Editor font",
        extend("x-section" = "Appearance", "x-control" = "font")
    )]
    pub buffer_font_family: Option<String>,
    /// Text size in the query editor.
    #[schemars(
        title = "Editor font size",
        range(min = 10, max = 24),
        extend("x-section" = "Appearance", "x-step" = 1)
    )]
    pub buffer_font_size: f32,
    /// Spacing in lists, buttons and panels.
    #[schemars(title = "Density", extend("x-section" = "Appearance"))]
    pub ui_density: Density,
    pub studio: StudioOptions,
    #[schemars(extend("x-section" = "Updates"))]
    pub update: UpdateSettings,
    /// Each server's own settings, by its address.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    #[schemars(extend("x-hidden" = true))]
    pub servers: BTreeMap<String, ServerOverrides>,
    /// The control plane Studio offers to sign in to; empty turns it off.
    #[schemars(title = "Address", extend("x-section" = "Omnigraph Cloud"))]
    pub default_control_plane: String,
    #[schemars(extend("x-section" = "Models"))]
    pub models: ModelSettings,
    /// Per-graph overrides, keyed by [`overrides_key`]; edited in the settings tab's graph
    /// scope.
    #[schemars(extend("x-hidden" = true))]
    pub graphs: BTreeMap<String, GraphOverrides>,
    /// Panels moved from their own dock, by panel id (`explore`, `history`, …); edited from a
    /// panel's button in the status bar.
    #[schemars(extend("x-hidden" = true))]
    pub panels: BTreeMap<String, PanelPlacement>,
}

/// One server's settings, kept by its address so renaming a target cannot reset them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ServerOverrides {
    /// A PEM file of the certificate authority the server's certificate is issued by, trusted
    /// for this server alone beside the system's roots (a private or local TLS front, issue
    /// #120). Every request to the server's origin trusts it; one that cannot be read is said on
    /// each request, never left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certificate_authority: Option<std::path::PathBuf>,
}

impl StudioSettings {
    /// The default settings in their JSON form, serialized once.
    pub(crate) fn default_values() -> &'static serde_json::Value {
        static DEFAULTS: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(|| {
            serde_json::to_value(StudioSettings::default()).unwrap_or_default()
        });
        &DEFAULTS
    }
}

impl Default for StudioSettings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            ui_font_family: None,
            // Tower's root size (93.75 %): its text-sm is 13 px and text-xs 11 px, and Zed's
            // label sizes at this rem land on them.
            ui_font_size: 15.,
            buffer_font_family: None,
            buffer_font_size: 14.,
            ui_density: Density::default(),
            studio: StudioOptions::default(),
            update: UpdateSettings::default(),
            servers: BTreeMap::new(),
            default_control_plane: OMNIGRAPH_CLOUD.to_owned(),
            models: ModelSettings::default(),
            graphs: BTreeMap::new(),
            panels: BTreeMap::new(),
        }
    }
}

impl Global for StudioSettings {}

struct SettingsFileState {
    modified: Option<SystemTime>,
    /// Why the file could not be read at all (its syntax), or why the last change was not saved.
    error: Option<String>,
    /// Each value in the file that was not applied and each key that does nothing.
    problems: Vec<String>,
    /// Each binding in `keymap.json` that was not loaded, or why the file could not be read.
    keymap: Vec<String>,
    /// False for settings held in memory by a test: every change is refused.
    writable: bool,
    /// A test's settings that take changes in memory, never written ([`keep_changes_in_memory`]).
    in_memory: bool,
    /// Changes made so far: a write that comes back for an older one does not apply its
    /// reading over a newer change.
    edits: u64,
    /// Changes still being written: the watch reads the file again only once they are in,
    /// since a reading of an earlier change would undo a newer one held in memory.
    writing: usize,
}

impl Global for SettingsFileState {}

/// Studio's data directory, for every crate: `OMNIGRAPH_STUDIO_DATA`, else
/// `~/Library/Application Support/Omnigraph Studio` on macOS, `%APPDATA%\Omnigraph Studio` on
/// Windows, `$XDG_CONFIG_HOME/omnigraph-studio` elsewhere. A binary run from a Cargo build
/// directory (`cargo run`, an example) uses a sibling directory ending in "Dev" instead, so a
/// development run never rewrites the tabs and drafts of the app the person
/// uses. A bundled app is not a development run, whichever profile built it. A test binary
/// (Cargo's `deps`) has a directory of its own, so no crate's test reads or rewrites a
/// development run's, nor the person's data, whatever `CARGO_TARGET_DIR` names the build
/// directory. Found once, at the first call: a run keeps one directory.
pub fn data_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(find_data_dir).clone()
}

fn find_data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("OMNIGRAPH_STUDIO_DATA")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    let exe = std::env::current_exe().ok();
    if exe.as_deref().is_some_and(is_test_binary) {
        return std::env::temp_dir().join(format!("omnigraph-studio-test-{}", std::process::id()));
    }
    let dev = exe.as_deref().is_some_and(is_build_output);
    let home = std::env::home_dir().unwrap_or_default();
    if cfg!(windows) {
        return std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
            .join(if dev {
                "Omnigraph Studio Dev"
            } else {
                "Omnigraph Studio"
            });
    }
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support").join(if dev {
            "Omnigraph Studio Dev"
        } else {
            "Omnigraph Studio"
        })
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join(if dev {
                "omnigraph-studio-dev"
            } else {
                "omnigraph-studio"
            })
    }
}

/// Whether `exe` is an installed Studio rather than a build or a test: only a release build
/// checks for updates (spec 017). A bundle `script/bundle-mac` wrote into `target/bundle/` is
/// not one: a release must never replace a build, though that bundle keeps the installed data
/// directory ([`is_build_output`]).
pub fn is_release_build(exe: &std::path::Path) -> bool {
    !is_build_output(exe) && !is_test_binary(exe) && !under_build_dir(exe)
}

/// Whether a folder above `exe` is a Cargo build directory: named `target`, or holding the
/// `CACHEDIR.TAG` Cargo writes into every one.
fn under_build_dir(exe: &std::path::Path) -> bool {
    exe.ancestors().skip(1).any(|dir| {
        dir.file_name().is_some_and(|name| name == "target") || dir.join("CACHEDIR.TAG").is_file()
    })
}

/// Whether an executable is Cargo's build output rather than an installed app: it sits in a
/// profile directory (or its `examples` or `deps`) of a Cargo build directory, and not in a
/// macOS bundle. A build directory is one named `target` or one holding the `CACHEDIR.TAG`
/// Cargo writes into every build directory, so `CARGO_TARGET_DIR` may name it anything.
fn is_build_output(exe: &std::path::Path) -> bool {
    let parts: Vec<&std::ffi::OsStr> = exe.iter().collect();
    if parts
        .windows(3)
        .any(|w| w[0].to_string_lossy().ends_with(".app") && w[1] == "Contents" && w[2] == "MacOS")
    {
        return false;
    }
    let mut dirs = exe.ancestors().skip(1);
    let parent = dirs.next();
    let profile = match parent.and_then(|dir| dir.file_name()) {
        Some(name) if name == "examples" || name == "deps" => dirs.next(),
        _ => parent,
    };
    profile
        .and_then(|profile| profile.parent())
        .is_some_and(|build| {
            build.file_name().is_some_and(|name| name == "target")
                || build.join("CACHEDIR.TAG").is_file()
        })
}

/// A test binary Cargo built: named for its crate and the hexadecimal hash Cargo appends
/// (`studio_settings-f7f2cad5771331a9`), in a `deps` directory, or, as Cargo lays out its build
/// directory from Rust 1.100, in `build/<crate>/<hash>/out/`. The name is enough on its own, so
/// a test whose build directory is not recognised still keeps out of the person's data.
fn is_test_binary(exe: &std::path::Path) -> bool {
    let named = |dir: Option<&std::path::Path>, name: &str| {
        dir.and_then(|dir| dir.file_name())
            .is_some_and(|n| n == name)
    };
    let in_deps = named(exe.parent(), "deps");
    let in_build_out = named(exe.parent(), "out") && named(exe.ancestors().nth(4), "build");
    let hashed = exe
        .file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.rsplit_once('-'))
        .is_some_and(|(_, hash)| !hash.is_empty() && hash.chars().all(|c| c.is_ascii_hexdigit()));
    (in_deps && (hashed || is_build_output(exe))) || (in_build_out && hashed)
}

/// Where a graph's saved queries live (spec 007): one folder per graph key ([`overrides_key`])
/// under the data directory ([`queries_dir_in`]).
pub fn queries_dir(graph: &str) -> PathBuf {
    queries_dir_in(&data_dir(), graph)
}

/// The saved queries' folder of the graph whose key is `graph` under the data directory `data`:
/// `queries/` and the key made safe ([`queries_folder_name`]).
pub fn queries_dir_in(data: &Path, graph: &str) -> PathBuf {
    data.join("queries").join(queries_folder_name(graph))
}

/// The name of the saved queries' folder of the graph whose key is `graph`: the key made safe
/// for any file system, each `/` made `~` and each other character a file system may refuse
/// made `_`. Two keys can have one name.
pub fn queries_folder_name(graph: &str) -> String {
    graph
        .chars()
        .map(|c| match c {
            '/' => '~',
            c if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') => c,
            _ => '_',
        })
        .collect()
}

/// A graph's saved `.gq` files, the most recently changed first.
pub fn saved_queries(graph: &str) -> Vec<(PathBuf, SystemTime)> {
    saved_queries_in(&queries_dir(graph))
}

/// The saved `.gq` files in the saved queries' folder `dir`, the most recently changed first.
pub fn saved_queries_in(dir: &Path) -> Vec<(PathBuf, SystemTime)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(PathBuf, SystemTime)> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "gq"))
        .map(|path| {
            let modified = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            (path, modified)
        })
        .collect();
    files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    files
}

pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

/// The person's key bindings, loaded over Studio's defaults (spec 002).
pub fn keymap_path() -> PathBuf {
    data_dir().join("keymap.json")
}

impl StudioSettings {
    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// The views saved for one type of a graph (key from [`overrides_key`]).
    pub fn views_for(&self, graph: &str, type_name: &str) -> Vec<SavedView> {
        self.graphs
            .get(graph)
            .map(|overrides| {
                overrides
                    .views
                    .iter()
                    .filter(|view| view.query.is_none() && view.type_name == type_name)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Saves `view` for a graph, replacing one of the same type and name, whose id it keeps;
    /// a new one is given an id.
    pub fn save_view(&mut self, graph: &str, mut view: SavedView) {
        let views = &mut self.graphs.entry(graph.to_owned()).or_default().views;
        match views
            .iter_mut()
            .find(|v| v.query.is_none() && v.type_name == view.type_name && v.name == view.name)
        {
            Some(existing) => {
                view.id = existing.key();
                view.shape = existing.shape;
                *existing = view;
            }
            None => {
                if view.id.is_empty() {
                    view.id = new_view_id();
                }
                views.push(view);
            }
        }
    }

    /// Saves a new view of a stored query for a graph, named `name`, opening as a table.
    /// Returns its id, or `None` when the name is blank or another view of the graph has it.
    pub fn save_query_view(&mut self, graph: &str, name: &str, query: ViewQuery) -> Option<String> {
        self.save_arranged_view(graph, name, query, Arrangement::default())
    }

    /// As [`Self::save_query_view`], arranging the answer as `arrangement` does (spec 063).
    pub fn save_arranged_view(
        &mut self,
        graph: &str,
        name: &str,
        query: ViewQuery,
        arrangement: Arrangement,
    ) -> Option<String> {
        let name = name.trim();
        if name.is_empty() || self.view_name_taken(graph, name, None) {
            return None;
        }
        let view = SavedView {
            id: new_view_id(),
            name: name.to_owned(),
            query: Some(query),
            ..SavedView::default()
        }
        .arranged(arrangement);
        let id = view.id.clone();
        self.graphs
            .entry(graph.to_owned())
            .or_default()
            .views
            .push(view);
        Some(id)
    }

    /// Every view of a graph, in the order they were made.
    pub fn graph_views(&self, graph: &str) -> &[SavedView] {
        self.graphs
            .get(graph)
            .map(|overrides| overrides.views.as_slice())
            .unwrap_or_default()
    }

    /// A graph's view by its id ([`SavedView::key`]).
    pub fn view(&self, graph: &str, id: &str) -> Option<&SavedView> {
        self.graph_views(graph).iter().find(|view| view.key() == id)
    }

    /// Whether a graph has a view named `name`, other than the one with id `except`.
    pub fn view_name_taken(&self, graph: &str, name: &str, except: Option<&str>) -> bool {
        self.graph_views(graph)
            .iter()
            .any(|view| view.name == name && except != Some(view.key().as_str()))
    }

    /// Changes what the view with `id` shows, keeping its id, name and shape. False when the
    /// graph has no such view.
    pub fn update_view(&mut self, graph: &str, id: &str, shown: &SavedView) -> bool {
        let Some(view) = self.view_mut(graph, id) else {
            return false;
        };
        *view = SavedView {
            id: view.key(),
            name: view.name.clone(),
            shape: view.shape,
            // Whether a review shows it is the person's choice about the view, not part of
            // what the tab changed.
            in_review: view.in_review,
            ..shown.clone()
        };
        true
    }

    /// Renames the view with `id`. A blank name, or one another view of the graph has, is
    /// refused: false.
    pub fn rename_view(&mut self, graph: &str, id: &str, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() || self.view_name_taken(graph, name, Some(id)) {
            return false;
        }
        let Some(view) = self.view_mut(graph, id) else {
            return false;
        };
        view.id = view.key();
        view.name = name.to_owned();
        true
    }

    /// A copy of the view with `id`, named "<name> copy" (then "copy 2", …), after it. Returns
    /// the copy's id.
    pub fn duplicate_view(&mut self, graph: &str, id: &str) -> Option<String> {
        let views = self.graph_views(graph);
        let at = views.iter().position(|view| view.key() == id)?;
        let original = &views[at];
        let name = (1..)
            .map(|n| match n {
                1 => format!("{} copy", original.name),
                n => format!("{} copy {n}", original.name),
            })
            .find(|name| !self.view_name_taken(graph, name, None))?;
        let copy = SavedView {
            id: new_view_id(),
            name,
            ..original.clone()
        };
        let id = copy.id.clone();
        self.graphs.get_mut(graph)?.views.insert(at + 1, copy);
        Some(id)
    }

    /// Takes the view with `id` out of a graph: where it was and what it was, for Undo.
    pub fn remove_view(&mut self, graph: &str, id: &str) -> Option<(usize, SavedView)> {
        let views = &mut self.graphs.get_mut(graph)?.views;
        let at = views.iter().position(|view| view.key() == id)?;
        let removed = views.remove(at);
        self.graphs.retain(|_, overrides| !overrides.is_empty());
        Some((at, removed))
    }

    /// Puts a removed view back where it was, unless a view with its id or name is there now.
    pub fn restore_view(&mut self, graph: &str, at: usize, view: SavedView) -> bool {
        if self.view(graph, &view.key()).is_some() || self.view_name_taken(graph, &view.name, None)
        {
            return false;
        }
        let views = &mut self.graphs.entry(graph.to_owned()).or_default().views;
        views.insert(at.min(views.len()), view);
        true
    }

    /// Records the shape the view with `id` was last shown in.
    pub fn set_view_shape(&mut self, graph: &str, id: &str, shape: ViewShape) {
        if let Some(view) = self.view_mut(graph, id)
            && view.shape != shape
        {
            view.id = view.key();
            view.shape = shape;
        }
    }

    fn view_mut(&mut self, graph: &str, id: &str) -> Option<&mut SavedView> {
        self.graphs
            .get_mut(graph)?
            .views
            .iter_mut()
            .find(|view| view.key() == id)
    }

    /// The property chosen to name each type's nodes in a graph, by type.
    pub fn labels_for(&self, graph: &str) -> BTreeMap<String, String> {
        self.graphs
            .get(graph)
            .map(|overrides| overrides.labels.clone())
            .unwrap_or_default()
    }

    /// Names a type's nodes in a graph by `property`, or by its default when `None`.
    pub fn set_label(&mut self, graph: &str, type_name: &str, property: Option<String>) {
        let labels = &mut self.graphs.entry(graph.to_owned()).or_default().labels;
        match property {
            Some(property) => {
                labels.insert(type_name.to_owned(), property);
            }
            None => {
                labels.remove(type_name);
            }
        }
        self.graphs.retain(|_, overrides| !overrides.is_empty());
    }

    /// What a type's cards show in a graph, where the person changed it (spec 048); `None`
    /// for the default card.
    pub fn card_format(&self, graph: &str, type_name: &str) -> Option<CardFormat> {
        self.graphs.get(graph)?.cards.get(type_name).cloned()
    }

    /// Keeps what a type's cards show in a graph, or forgets it when `None` or the default:
    /// the default card is no entry.
    pub fn set_card_format(&mut self, graph: &str, type_name: &str, format: Option<CardFormat>) {
        let cards = &mut self.graphs.entry(graph.to_owned()).or_default().cards;
        match format.filter(|format| !format.is_default()) {
            Some(format) => {
                cards.insert(type_name.to_owned(), format);
            }
            None => {
                cards.remove(type_name);
            }
        }
        self.graphs.retain(|_, overrides| !overrides.is_empty());
    }

    /// The links of the stored read `query`'s columns, borrowed: what a frame reads (spec 060).
    pub fn row_node_links(&self, graph: &str, query: &str) -> Option<&BTreeMap<String, String>> {
        self.graphs.get(graph)?.row_nodes.get(query)
    }

    /// The display column chosen for each linked key column of the stored read `query`, by key
    /// column (spec 061), borrowed.
    pub fn row_label_links(&self, graph: &str, query: &str) -> Option<&BTreeMap<String, String>> {
        self.graphs.get(graph)?.row_labels.get(query)
    }

    /// Says the text of `display` names the nodes `key_column` holds the key of, or nothing with
    /// `None`.
    pub fn set_row_label(
        &mut self,
        graph: &str,
        query: &str,
        key_column: &str,
        display: Option<String>,
    ) {
        let overrides = self.graphs.entry(graph.to_owned()).or_default();
        set_link(&mut overrides.row_labels, query, key_column, display);
        self.graphs.retain(|_, overrides| !overrides.is_empty());
    }

    /// Every stored query's parameter links of a graph, borrowed: what a frame reads without
    /// copying the map (spec 060).
    pub fn node_param_links(
        &self,
        graph: &str,
    ) -> Option<&BTreeMap<String, BTreeMap<String, String>>> {
        let links = &self.graphs.get(graph)?.node_params;
        (!links.is_empty()).then_some(links)
    }

    /// The node type each column of the stored read `query` holds the key of, by column
    /// (spec 060).
    pub fn row_nodes(&self, graph: &str, query: &str) -> BTreeMap<String, String> {
        self.graphs
            .get(graph)
            .and_then(|overrides| overrides.row_nodes.get(query))
            .cloned()
            .unwrap_or_default()
    }

    /// Says column `column` of the stored read `query` holds the key of `type_name`'s nodes, or
    /// nothing with `None`.
    pub fn set_row_node(
        &mut self,
        graph: &str,
        query: &str,
        column: &str,
        type_name: Option<String>,
    ) {
        let overrides = self.graphs.entry(graph.to_owned()).or_default();
        // A key column taken back names no nodes, so nothing shows them by another column.
        if type_name.is_none() {
            set_link(&mut overrides.row_labels, query, column, None);
        }
        set_link(&mut overrides.row_nodes, query, column, type_name);
        self.graphs.retain(|_, overrides| !overrides.is_empty());
    }

    /// Every stored query's parameters that take a node's key, by query, then parameter, with
    /// the node type each names (spec 060).
    pub fn node_params(&self, graph: &str) -> BTreeMap<String, BTreeMap<String, String>> {
        self.graphs
            .get(graph)
            .map(|overrides| overrides.node_params.clone())
            .unwrap_or_default()
    }

    /// Says parameter `param` of the stored query `query` takes the key of `type_name`'s
    /// nodes, or nothing with `None`.
    pub fn set_node_param(
        &mut self,
        graph: &str,
        query: &str,
        param: &str,
        type_name: Option<String>,
    ) {
        let overrides = self.graphs.entry(graph.to_owned()).or_default();
        set_link(&mut overrides.node_params, query, param, type_name);
        self.graphs.retain(|_, overrides| !overrides.is_empty());
    }

    /// Puts the view with `id` into branch review, or takes it out (spec 060). False when the
    /// graph has no such view.
    pub fn set_view_in_review(&mut self, graph: &str, id: &str, in_review: bool) -> bool {
        let Some(view) = self.view_mut(graph, id) else {
            return false;
        };
        view.in_review = in_review;
        true
    }

    /// Removes a graph's view of a type by name.
    pub fn delete_view(&mut self, graph: &str, type_name: &str, name: &str) {
        if let Some(overrides) = self.graphs.get_mut(graph) {
            overrides
                .views
                .retain(|v| !(v.type_name == type_name && v.name == name));
        }
        self.graphs.retain(|_, overrides| !overrides.is_empty());
    }

    /// The limits in effect for `graph` on the server or cluster whose key is `target`.
    pub fn for_graph(&self, target: &str, graph: &str) -> GraphOptions {
        let own = self.graphs.get(&overrides_key(target, graph));
        let pick = |get: fn(&GraphOverrides) -> Option<u32>, fallback: u32| {
            own.and_then(get).unwrap_or(fallback)
        };
        GraphOptions {
            type_table_page_size: pick(
                |o| o.type_table_page_size,
                self.studio.type_table_page_size,
            ),
            tree_page_size: pick(|o| o.tree_page_size, self.studio.tree_page_size),
            canvas_max_nodes: pick(|o| o.canvas_max_nodes, self.studio.canvas_max_nodes),
        }
    }

    /// Reads a settings file: comments and trailing commas are allowed, missing keys take
    /// defaults, and a value that does not fit takes its default and is reported with every key
    /// that does nothing. An error is a file whose syntax is broken.
    pub fn read(text: &str) -> Result<Reading, String> {
        document::read(text)
    }

    /// The keys Zed's settings store understands.
    fn zed_user_settings(&self) -> String {
        let mode = match self.theme.mode {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        };
        let density = match self.ui_density {
            Density::Compact => "compact",
            Density::Default => "default",
            Density::Comfortable => "comfortable",
        };
        let mut zed = serde_json::json!({
            "theme": { "mode": mode, "light": self.theme.light, "dark": self.theme.dark },
            "ui_font_size": self.ui_font_size,
            "buffer_font_size": self.buffer_font_size,
            "unstable.ui_density": density,
        });
        zed["ui_font_family"] = self
            .ui_font_family
            .as_deref()
            .unwrap_or(DEFAULT_UI_FONT)
            .into();
        if let Some(family) = &self.buffer_font_family {
            zed["buffer_font_family"] = family.clone().into();
        }
        zed.to_string()
    }
}

/// Loads the settings file and applies it. Call after `settings::init`.
pub fn init(cx: &mut App) {
    let (reading, modified, error) = read_file();
    let (settings, problems) = match reading {
        Some(reading) => (reading.settings, reading.problems),
        None => (StudioSettings::default(), Vec::new()),
    };
    cx.set_global(SettingsFileState {
        modified,
        error,
        problems,
        keymap: Vec::new(),
        writable: true,
        in_memory: false,
        edits: 0,
        writing: 0,
    });
    apply(settings, cx);
    watch(cx);
}

/// Default settings for a test, held in memory: every change is refused, so no test reaches
/// the settings file.
#[cfg(any(test, feature = "test-support"))]
pub fn init_test(cx: &mut App) {
    cx.set_global(SettingsFileState {
        modified: None,
        error: None,
        problems: Vec::new(),
        keymap: Vec::new(),
        writable: false,
        in_memory: false,
        edits: 0,
        writing: 0,
    });
    cx.set_global(StudioSettings::default());
}

/// Lets a test's settings ([`init_test`]) take changes, held in memory and never written.
#[cfg(any(test, feature = "test-support"))]
pub fn keep_changes_in_memory(cx: &mut App) {
    cx.global_mut::<SettingsFileState>().in_memory = true;
}

/// What is wrong with `settings.json` and `keymap.json`, in a sentence or two for a toast, as
/// plain text; the settings tab lists each problem ([`settings_problems`], [`keymap_problems`]).
pub fn file_error(cx: &App) -> Option<String> {
    let state = cx.global::<SettingsFileState>();
    let summary = |file: &str, problems: &[String]| match problems {
        [] => None,
        [problem] => Some(format!("{file}: {}", problem.replace('`', ""))),
        problems => Some(format!(
            "{file} has {} problems; the rest of it applies.",
            problems.len()
        )),
    };
    let settings = match &state.error {
        Some(error) => Some(error.clone()),
        None => summary("settings.json", &state.problems),
    };
    let keymap = summary("keymap.json", &state.keymap);
    match (settings, keymap) {
        (Some(settings), Some(keymap)) => Some(format!("{settings}\n{keymap}")),
        (settings, keymap) => settings.or(keymap),
    }
}

/// Everything wrong with `settings.json`: why it could not be read or saved, then each value
/// that was not applied and each key that does nothing.
pub fn settings_problems(cx: &App) -> Vec<String> {
    let state = cx.global::<SettingsFileState>();
    state.error.iter().chain(&state.problems).cloned().collect()
}

/// Each binding in `keymap.json` that was not loaded, or why the file could not be read.
pub fn keymap_problems(cx: &App) -> &[String] {
    &cx.global::<SettingsFileState>().keymap
}

/// Records what loading `keymap.json` found, for the toast and the settings tab.
pub fn set_keymap_problems(problems: Vec<String>, cx: &mut App) {
    if cx.global::<SettingsFileState>().keymap == problems {
        return;
    }
    cx.global_mut::<SettingsFileState>().keymap = problems;
    notify(cx);
}

/// The same settings again, so what shows the files' problems (the workspace's toast, the
/// settings tab) hears of a change in them.
fn notify(cx: &mut App) {
    let unchanged = StudioSettings::get(cx).clone();
    cx.set_global(unchanged);
    cx.refresh_windows();
}

/// What the settings file says, or `None` with the problem when its syntax is broken or it
/// cannot be read. A missing file is the defaults.
fn read_file() -> (Option<Reading>, Option<SystemTime>, Option<String>) {
    let path = settings_path();
    let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let defaults = Reading {
                settings: StudioSettings::default(),
                problems: Vec::new(),
            };
            return (Some(defaults), modified, None);
        }
        Err(error) => return (None, modified, Some(unreadable(&path, &error.to_string()))),
    };
    match StudioSettings::read(&text) {
        Ok(reading) => (Some(reading), modified, None),
        Err(error) => (None, modified, Some(unreadable(&path, &error))),
    }
}

fn unreadable(path: &std::path::Path, error: &str) -> String {
    format!(
        "{} could not be read: {error}. The settings in effect stay until it reads again.",
        path.display()
    )
}

fn apply(settings: StudioSettings, cx: &mut App) {
    let zed = settings.zed_user_settings();
    cx.set_global(settings);
    let status = cx.update_global::<SettingsStore, _>(|store, cx| {
        store.set_user_settings(&zed, cx).parse_status
    });
    if let ParseStatus::Failed { error } = status {
        cx.global_mut::<SettingsFileState>().error =
            Some(format!("Theme and font settings were not applied: {error}"));
    }
    cx.refresh_windows();
}

/// The text sizes Settings allows, in px: the interface's and the query editor's.
pub const FONT_SIZES: std::ops::RangeInclusive<f32> = 10.0..=24.0;

impl StudioSettings {
    /// The interface's and the query editor's text sizes, each moved `by` px: the two move
    /// together, so the editor stays as much smaller or larger than the interface as it was.
    /// `None` when either would leave [`FONT_SIZES`]: a step at the limit changes nothing,
    /// rather than moving one size and not the other.
    pub fn font_sizes_stepped(&self, by: f32) -> Option<(f32, f32)> {
        let (interface, editor) = (self.ui_font_size + by, self.buffer_font_size + by);
        (FONT_SIZES.contains(&interface) && FONT_SIZES.contains(&editor))
            .then_some((interface, editor))
    }
}

/// Makes text `by` px larger (or smaller, below zero) in the interface and the query editor,
/// and keeps it in the settings file ([`update`]). Nothing changes at the limit.
pub fn step_font_sizes(by: f32, cx: &mut App) {
    let Some((interface, editor)) = StudioSettings::get(cx).font_sizes_stepped(by) else {
        return;
    };
    update(cx, |settings| {
        settings.ui_font_size = interface;
        settings.buffer_font_size = editor;
    });
}

/// Puts the interface's and the query editor's text back at their default sizes, and keeps
/// that in the settings file. Nothing is written when they are there already.
pub fn reset_font_sizes(cx: &mut App) {
    let defaults = StudioSettings::default();
    let now = StudioSettings::get(cx);
    if now.ui_font_size == defaults.ui_font_size
        && now.buffer_font_size == defaults.buffer_font_size
    {
        return;
    }
    update(cx, |settings| {
        settings.ui_font_size = defaults.ui_font_size;
        settings.buffer_font_size = defaults.buffer_font_size;
    });
}

/// Applies a change, and writes it into the settings file on the write thread, in turn with
/// every other write: reading, editing and syncing the file can take tens of milliseconds, too
/// long for a click. The file is read again first, so an edit another program made since
/// Studio last read it stays, and only the settings the change touches are rewritten
/// ([`document::edit`]); comments, order and every other key are kept. A file whose syntax is
/// broken is not written: the person's text may hold what they meant, so the change holds only
/// until Studio quits, and the settings page says why.
pub fn update(cx: &mut App, f: impl FnOnce(&mut StudioSettings)) {
    let old = StudioSettings::get(cx).clone();
    let mut new = old.clone();
    f(&mut new);
    if !cx.global::<SettingsFileState>().writable {
        if cx.global::<SettingsFileState>().in_memory {
            cx.set_global(new);
            cx.refresh_windows();
        } else {
            notify(cx);
        }
        return;
    }
    let state = cx.global_mut::<SettingsFileState>();
    state.edits += 1;
    state.writing += 1;
    let edit = state.edits;
    apply(new.clone(), cx);
    let path = settings_path();
    let (done, written) = futures::channel::oneshot::channel();
    files::run_in_turn(move || {
        done.send(write_change(&path, &old, &new)).ok();
    });
    cx.spawn(async move |cx| {
        // A write that stopped without an answer still ends, or the file would never be
        // watched again.
        let written = written
            .await
            .unwrap_or_else(|_| Written::Unread("the write stopped before it finished".into()));
        cx.update(|cx| saved(edit, written, cx));
    })
    .detach();
}

/// How writing one change into the settings file went.
enum Written {
    /// The file could not be read, its syntax is broken, or the change could not be edited
    /// into it: nothing was written.
    Unread(String),
    Saved {
        /// The file as it reads now, edits from elsewhere included; `None` when the write
        /// failed.
        reading: Option<Box<Reading>>,
        modified: Option<SystemTime>,
        error: Option<String>,
    },
}

/// How many times a change is edited into the file again when the file was saved elsewhere
/// while the change was being written.
const SAVE_ATTEMPTS: usize = 3;

/// Edits the settings file at `path` as `change` changes its settings, there and then: only the
/// settings that differ are rewritten, and the person's comments, order and every other key
/// stay, as with [`update`] ([`document::edit`]). Nothing is written when nothing differs, and a
/// file that cannot be read or whose syntax is broken is left as it is, with why. For a change
/// made before the settings are loaded ([`init`]); a running Studio changes them with
/// [`update`].
pub fn edit_file(path: &Path, change: impl FnOnce(&mut StudioSettings)) -> Result<(), String> {
    let unchanged = |why: String| format!("{} was not changed: {why}", path.display());
    let text = settings_text(path).map_err(unchanged)?;
    let old = StudioSettings::read(&text).map_err(unchanged)?.settings;
    let mut new = old.clone();
    change(&mut new);
    if new == old {
        return Ok(());
    }
    let edited = document::edit(&text, &old, &new).map_err(unchanged)?;
    // Private: `agent.env` may hold a model provider's key.
    files::write_atomic(path, edited.as_bytes(), Access::Private)
        .map_err(|error| format!("{} could not be saved: {error}", path.display()))
}

/// The settings file's text, empty when there is none yet.
fn settings_text(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("it could not be read ({error})")),
    }
}

/// Reads the settings file, edits the change from `old` to `new` into it, and writes it. A
/// save made elsewhere while it is written is not replaced: the change is edited into that
/// text instead.
fn write_change(path: &Path, old: &StudioSettings, new: &StudioSettings) -> Written {
    let reading = |text: &str| StudioSettings::read(text).ok().map(Box::new);
    for _ in 0..SAVE_ATTEMPTS {
        let text = match settings_text(path) {
            Ok(text) => text,
            Err(error) => return Written::Unread(error),
        };
        let edited = match document::edit(&text, old, new) {
            Ok(edited) => edited,
            Err(error) => return Written::Unread(error),
        };
        if edited == text {
            return Written::Saved {
                reading: reading(&edited),
                modified: std::fs::metadata(path).and_then(|m| m.modified()).ok(),
                error: None,
            };
        }
        let unchanged = || settings_text(path).is_ok_and(|now| now == text);
        // Private: a person may keep a key in their settings file.
        match files::write_atomic_unless_changed(
            path,
            edited.as_bytes(),
            Access::Private,
            unchanged,
        ) {
            Ok(files::Replaced::Written(modified)) => {
                return Written::Saved {
                    reading: reading(&edited),
                    modified,
                    error: None,
                };
            }
            Ok(files::Replaced::Changed) => continue,
            Err(error) => {
                return Written::Saved {
                    reading: None,
                    modified: std::fs::metadata(path).and_then(|m| m.modified()).ok(),
                    error: Some(format!("{} could not be saved: {error}", path.display())),
                };
            }
        }
    }
    Written::Unread("it was saved elsewhere each time Studio wrote it".into())
}

/// Takes in how change `edit` was written. The file's time is taken as read, so the watch does
/// not read it again. Only the newest change's reading applies, and only when it differs from
/// what applies already (an edit made elsewhere): an older one would undo a newer change. A
/// change that could not be written applies until Studio quits, and the error says so.
fn saved(edit: u64, written: Written, cx: &mut App) {
    let path = settings_path();
    let latest = cx.global::<SettingsFileState>().edits == edit;
    let state = cx.global_mut::<SettingsFileState>();
    state.writing = state.writing.saturating_sub(1);
    match written {
        Written::Unread(error) => {
            state.error = Some(format!(
                "{} was not changed: {error}. The change holds only until Studio quits; fix the \
                 file and try again.",
                path.display()
            ));
            // They were found in an earlier version of the file.
            state.problems.clear();
            notify(cx);
        }
        Written::Saved {
            reading,
            modified,
            error,
        } => {
            state.modified = modified;
            let failed = error.is_some();
            state.error = error;
            match reading {
                Some(reading) if latest => {
                    let reading = *reading;
                    state.problems = reading.problems;
                    if reading.settings != *StudioSettings::get(cx) {
                        apply(reading.settings, cx);
                    } else {
                        notify(cx);
                    }
                }
                _ if failed => notify(cx),
                _ => {}
            }
        }
    }
}

/// Reloads the file when another program changes it (checked every two seconds).
fn watch(cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let path = settings_path();
            // Off the main thread, as the read below: a slow disk would hold up frames.
            let modified = cx
                .background_executor()
                .spawn(async move { std::fs::metadata(&path).and_then(|m| m.modified()).ok() })
                .await;
            let changed = cx.update(|cx| {
                let state = cx.global::<SettingsFileState>();
                state.writing == 0 && state.modified != modified
            });
            if changed {
                let (reading, modified, error) =
                    cx.background_executor().spawn(async { read_file() }).await;
                cx.update(|cx| {
                    let state = cx.global_mut::<SettingsFileState>();
                    // A change Studio began writing meanwhile takes in the file when it is
                    // saved; this reading may be older than that change.
                    if state.writing > 0 {
                        return;
                    }
                    state.modified = modified;
                    state.error = error;
                    match reading {
                        Some(reading) => {
                            state.problems = reading.problems;
                            apply(reading.settings, cx);
                        }
                        // Broken syntax keeps the settings in effect; the problem is shown
                        // until the file reads again, without those of an earlier version.
                        None => {
                            state.problems.clear();
                            notify(cx);
                        }
                    }
                });
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The settings of `text`, read as Studio reads its file, which must have no problem.
    fn read_clean(text: &str) -> StudioSettings {
        let reading = StudioSettings::read(text).unwrap();
        assert!(reading.problems.is_empty(), "{:?}", reading.problems);
        reading.settings
    }

    /// A change is edited into the file as it is now, an edit made elsewhere kept.
    #[test]
    fn a_change_is_written_into_the_file_as_it_is_now() {
        let dir =
            std::env::temp_dir().join(format!("studio-settings-write-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // Someone else set the buffer font size meanwhile.
        std::fs::write(&path, "{\n  // mine\n  \"buffer_font_size\": 15\n}\n").unwrap();
        let old = StudioSettings::default();
        let new = StudioSettings {
            ui_font_size: old.ui_font_size + 2.,
            ..old.clone()
        };
        let Written::Saved { reading, error, .. } = write_change(&path, &old, &new) else {
            panic!("unread");
        };
        assert_eq!(error, None);
        let reading = reading.unwrap();
        assert_eq!(reading.settings.ui_font_size, new.ui_font_size);
        assert_eq!(reading.settings.buffer_font_size, 15.);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("// mine"), "{text}");
        // A file whose syntax is broken is not written.
        std::fs::write(&path, "{ \"ui_font_size\": ").unwrap();
        assert!(matches!(
            write_change(&path, &old, &new),
            Written::Unread(_)
        ));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{ \"ui_font_size\": "
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A write that comes back for an older change does not apply its reading over a newer
    /// change, while the file's time is still taken as read.
    #[gpui::test]
    fn an_older_changes_reading_does_not_apply(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            init_test(cx);
            cx.global_mut::<SettingsFileState>().edits = 2;
            let older = StudioSettings {
                ui_font_size: 20.,
                ..StudioSettings::default()
            };
            let modified = Some(SystemTime::UNIX_EPOCH);
            let written = Written::Saved {
                reading: Some(Box::new(Reading {
                    settings: older,
                    problems: vec!["from the older write".into()],
                })),
                modified,
                error: None,
            };
            saved(1, written, cx);
            assert_eq!(*StudioSettings::get(cx), StudioSettings::default());
            let state = cx.global::<SettingsFileState>();
            assert!(state.problems.is_empty());
            assert_eq!(state.modified, modified);
        });
    }

    /// The text-size keys move the interface's and the editor's sizes together, and stop at
    /// the range the settings page offers rather than moving one size and not the other.
    #[test]
    fn text_sizes_step_together_and_stop_at_the_limits() {
        let mut settings = StudioSettings::default();
        let (interface, editor) = (settings.ui_font_size, settings.buffer_font_size);
        assert_eq!(
            settings.font_sizes_stepped(1.),
            Some((interface + 1., editor + 1.))
        );
        assert_eq!(
            settings.font_sizes_stepped(-1.),
            Some((interface - 1., editor - 1.))
        );
        // At the top the interface's size cannot grow, so the editor's does not either.
        settings.ui_font_size = *FONT_SIZES.end();
        assert_eq!(settings.font_sizes_stepped(1.), None);
        assert_eq!(
            settings.font_sizes_stepped(-1.),
            Some((FONT_SIZES.end() - 1., editor - 1.))
        );
        // At the bottom the editor's size stops both.
        settings.ui_font_size = 12.;
        settings.buffer_font_size = *FONT_SIZES.start();
        assert_eq!(settings.font_sizes_stepped(-1.), None);
        for path in ["ui_font_size", "buffer_font_size"] {
            let field = fields()
                .iter()
                .find(|field| field.path.join(".") == path)
                .unwrap();
            let FieldKind::Number { min, max, .. } = field.kind else {
                panic!("{path} is a number");
            };
            assert_eq!(
                (min as f32, max as f32),
                (*FONT_SIZES.start(), *FONT_SIZES.end()),
                "{path}'s range on the settings page"
            );
        }
    }

    /// A step changes the settings in effect and a reset puts the defaults back; a step at the
    /// limit changes nothing, and the two sizes stay as far apart as they were.
    #[gpui::test]
    fn the_text_size_steps_change_the_settings_in_effect(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            init_test(cx);
            keep_changes_in_memory(cx);
            let sizes = |cx: &App| {
                let settings = StudioSettings::get(cx);
                (settings.ui_font_size, settings.buffer_font_size)
            };
            let defaults = sizes(cx);
            reset_font_sizes(cx);
            assert_eq!(sizes(cx), defaults, "nothing to put back");
            step_font_sizes(1., cx);
            step_font_sizes(1., cx);
            assert_eq!(sizes(cx), (defaults.0 + 2., defaults.1 + 2.));
            step_font_sizes(-1., cx);
            assert_eq!(sizes(cx), (defaults.0 + 1., defaults.1 + 1.));
            reset_font_sizes(cx);
            assert_eq!(sizes(cx), defaults);
            for _ in 0..40 {
                step_font_sizes(1., cx);
            }
            assert_eq!(sizes(cx).0, *FONT_SIZES.end(), "it stops at the largest");
            assert_eq!(
                sizes(cx).0 - sizes(cx).1,
                defaults.0 - defaults.1,
                "and the editor's text is as much smaller as it was"
            );
        });
    }

    #[test]
    fn only_an_installed_build_is_a_release_build() {
        let release = |path: &str| is_release_build(std::path::Path::new(path));
        assert!(release(
            "/Applications/Omnigraph Studio.app/Contents/MacOS/omnigraph-studio"
        ));
        assert!(release(
            "/home/ada/omnigraph-studio-0.3.0-linux-x86_64/bin/omnigraph-studio"
        ));
        assert!(!release(
            "/w/omnigraph-studio/target/debug/omnigraph-studio"
        ));
        assert!(!release(
            "/w/omnigraph-studio/target/debug/deps/studio_update-f7f2cad5771331a9"
        ));
        assert!(
            !release(
                "/w/omnigraph-studio/target/bundle/Omnigraph Studio.app/Contents/MacOS/omnigraph-studio"
            ),
            "a bundle built here is never replaced by a release"
        );
        // A folder of its own: another test makes and deletes `studio-build-dir-<pid>` meanwhile.
        let elsewhere =
            std::env::temp_dir().join(format!("studio-release-dir-{}", std::process::id()));
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("CACHEDIR.TAG"), "Signature").unwrap();
        let bundle = elsewhere.join("bundle/Omnigraph Studio.app/Contents/MacOS/omnigraph-studio");
        let release_there = is_release_build(&bundle);
        std::fs::remove_dir_all(&elsewhere).ok();
        assert!(!release_there, "a build directory of any name");
    }

    #[test]
    fn a_build_directory_binary_is_a_development_run_and_a_bundle_is_not() {
        let dev = |path: &str| is_build_output(std::path::Path::new(path));
        assert!(dev("/w/omnigraph-studio/target/debug/omnigraph-studio"));
        assert!(dev(
            "/w/omnigraph-studio/target/release-fast/omnigraph-studio"
        ));
        assert!(dev("/w/omnigraph-studio/target/debug/examples/snapshot"));
        assert!(dev("/w/omnigraph-studio/target/debug/deps/studio-0123abcd"));
        assert!(!dev(
            "/w/omnigraph-studio/target/bundle/Omnigraph Studio.app/Contents/MacOS/omnigraph-studio"
        ));
        assert!(!dev(
            "/Applications/Omnigraph Studio.app/Contents/MacOS/omnigraph-studio"
        ));
        assert!(!dev("/opt/omnigraph-studio/bin/omnigraph-studio"));
        assert!(!dev("/usr/local/bin/omnigraph-studio"));
        // A test binary keeps a directory of its own.
        let test = |path: &str| is_test_binary(std::path::Path::new(path));
        assert!(test(
            "/w/omnigraph-studio/target/debug/deps/studio-0123abcd"
        ));
        assert!(!test("/w/omnigraph-studio/target/debug/omnigraph-studio"));
        assert!(!test("/w/omnigraph-studio/target/debug/examples/snapshot"));
        // `CARGO_TARGET_DIR` may name the build directory anything: a test binary is known by
        // its hashed name, and a build directory by the tag Cargo writes into it.
        assert!(test(
            "/w/elsewhere/debug/deps/studio_settings-f7f2cad5771331a9"
        ));
        assert!(test(
            "C:/w/elsewhere/debug/deps/studio_settings-f7f2cad5771331a9.exe"
        ));
        assert!(!test("/opt/deps/omnigraph-studio"));
        // Rust 1.100's build directory: `build/<crate>/<hash>/out/<crate>-<hash>`.
        assert!(test(
            "/w/omnigraph-studio/target/debug/build/studio_settings/f2e0a62da67ff2dd/out/studio_settings-f2e0a62da67ff2dd"
        ));
        assert!(test(
            "C:/w/elsewhere/debug/build/studio_settings/f2e0a62da67ff2dd/out/studio_settings-f2e0a62da67ff2dd.exe"
        ));
        assert!(!test(
            "/w/omnigraph-studio/target/debug/build/studio/f2e0a62da67ff2dd/out/omnigraph-studio"
        ));
        assert!(!test("/opt/out/studio_settings-f2e0a62da67ff2dd"));
        let here = std::env::current_exe().unwrap();
        assert!(is_test_binary(&here), "this test binary: {here:?}");
        let build = std::env::temp_dir().join(format!("studio-build-dir-{}", std::process::id()));
        let run = build.join("debug").join("omnigraph-studio");
        let example = build.join("debug").join("examples").join("snapshot");
        std::fs::create_dir_all(&build).unwrap();
        assert!(!is_build_output(&run));
        std::fs::write(
            build.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();
        assert!(is_build_output(&run));
        assert!(is_build_output(&example));
        assert!(!is_test_binary(&run));
        std::fs::remove_dir_all(&build).unwrap();
        if std::env::var_os("OMNIGRAPH_STUDIO_DATA").is_none() {
            assert!(
                data_dir().starts_with(std::env::temp_dir()),
                "{:?}",
                data_dir()
            );
        }
    }

    /// `assets/settings/default.json` documents the defaults (spec 002); it must say what the
    /// code does.
    #[test]
    fn the_documented_defaults_are_the_defaults() {
        let text = include_str!("../../../assets/settings/default.json");
        assert_eq!(read_clean(text), StudioSettings::default());
        let documented: serde_json::Value = serde_json::from_str(text).unwrap();
        let actual = serde_json::to_value(StudioSettings::default()).unwrap();
        assert_eq!(documented, actual, "default.json names every setting");
    }

    #[test]
    fn fonts_and_density_reach_zed() {
        let mut settings = StudioSettings::default();
        let zed: serde_json::Value = serde_json::from_str(&settings.zed_user_settings()).unwrap();
        assert_eq!(
            zed["ui_font_family"], DEFAULT_UI_FONT,
            "unset is Studio's bundled Inter"
        );
        assert_eq!(zed["unstable.ui_density"], "default");
        settings.ui_font_family = Some("IBM Plex Sans".into());
        settings.ui_density = Density::Compact;
        let zed: serde_json::Value = serde_json::from_str(&settings.zed_user_settings()).unwrap();
        assert_eq!(zed["ui_font_family"], "IBM Plex Sans");
        assert_eq!(zed["unstable.ui_density"], "compact");
    }

    /// A file that still says what a server was, as the top bar's environment chip wrote it
    /// (spec 020), loads without a word about it, and the server keeps its other settings. A
    /// change Studio writes into the file keeps the line's text.
    #[test]
    fn a_server_that_still_names_its_environment_loads_and_keeps_its_settings() {
        let text = r#"{
  "ui_font_size": 13,
  "servers": {
    "https://prod.example": {
      "environment": "production",
      "certificate_authority": "/etc/ssl/prod-ca.pem"
    },
    "http://127.0.0.1:8787": {"environment": "unset"},
    "https://qa.example": {"environment": "a kind the chip never offered"}
  }
}
"#;
        let reading = StudioSettings::read(text).unwrap();
        assert!(reading.problems.is_empty(), "{:?}", reading.problems);
        let old = reading.settings;
        assert_eq!(old.ui_font_size, 13.);
        assert_eq!(
            old.servers["https://prod.example"].certificate_authority,
            Some(std::path::PathBuf::from("/etc/ssl/prod-ca.pem"))
        );
        assert_eq!(
            old.servers["http://127.0.0.1:8787"],
            ServerOverrides::default()
        );

        let dir = std::env::temp_dir().join(format!(
            "studio-settings-environment-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, text).unwrap();
        let new = StudioSettings {
            buffer_font_size: 16.,
            ..old.clone()
        };
        let Written::Saved { reading, error, .. } = write_change(&path, &old, &new) else {
            panic!("unread");
        };
        assert_eq!(error, None);
        let reading = reading.unwrap();
        assert!(reading.problems.is_empty(), "{:?}", reading.problems);
        assert_eq!(reading.settings, new);
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains(r#""environment": "production""#),
            "{written}"
        );
        assert!(written.contains("prod-ca.pem"), "{written}");
        std::fs::remove_dir_all(&dir).ok();

        // Another key of a server's that is no setting is still said.
        let reading =
            StudioSettings::read(r#"{"servers": {"https://prod.example": {"colour": "red"}}}"#)
                .unwrap();
        assert_eq!(reading.problems.len(), 1, "{:?}", reading.problems);
        assert!(
            reading.problems[0].contains("is not a setting"),
            "{:?}",
            reading.problems
        );
    }

    #[test]
    fn missing_keys_take_defaults_and_unknown_keys_are_reported() {
        let reading = StudioSettings::read(
            r#"{"ui_font_size": 13, "extra": 1, "studio": {"tree_page_size": 20}}"#,
        )
        .unwrap();
        assert_eq!(
            reading.problems,
            ["`extra` (line 1) is not a setting, so it does nothing."]
        );
        let settings = reading.settings;
        assert_eq!(settings.ui_font_size, 13.);
        assert_eq!(settings.studio.tree_page_size, 20);
        assert_eq!(settings.studio.type_table_page_size, 100);
        assert_eq!(settings.theme, ThemeChoice::default());
    }

    #[test]
    fn a_graph_takes_its_own_limits_then_the_shared_ones() {
        let settings = read_clean(
            r#"{
                "studio": {"canvas_max_nodes": 3000},
                "graphs": {"dev/knowledge": {"tree_page_size": 10}}
            }"#,
        );
        let dev = settings.for_graph("dev", "knowledge");
        assert_eq!(dev.tree_page_size, 10, "the graph's own value");
        assert_eq!(dev.canvas_max_nodes, 3000, "else the shared value");
        let other = settings.for_graph("prod", "knowledge");
        assert_eq!(other.tree_page_size, 50, "a key names one target's graph");
    }

    /// A view made before views had ids goes by its type and name until it changes, and keeps
    /// that id when renamed; names are unique per graph; a removed view comes back where it was.
    #[test]
    fn a_query_view_keeps_its_stored_query_and_values() {
        let mut settings = read_clean(
            r#"{"graphs":{"dev/k":{"views":[
            {"name":"Founders","type":"Person","filters":[]}]}}}"#,
        );
        let mut params = serde_json::Map::new();
        params.insert("city".into(), serde_json::json!("Berlin"));
        let query = ViewQuery::stored("people_in").with_params(params);
        assert_eq!(
            settings.save_query_view("dev/k", "Founders", query.clone()),
            None,
            "a name a type view has"
        );
        let id = settings
            .save_query_view("dev/k", "In Berlin", query.clone())
            .unwrap();
        let view = settings.view("dev/k", &id).unwrap();
        assert_eq!(view.query.as_ref(), Some(&query));
        assert!(settings.views_for("dev/k", "").is_empty(), "not a type's");
        let text = serde_json::to_string(&settings.graphs["dev/k"].views[1]).unwrap();
        assert_eq!(
            text,
            format!(
                r#"{{"id":"{id}","name":"In Berlin","query":{{"stored":"people_in","params":{{"city":"Berlin"}}}}}}"#
            )
        );
        // Other values are a change; saving them keeps the query view's id, name and query.
        let mut shown = view.clone();
        shown.query.as_mut().unwrap().params["city"] = serde_json::json!("Paris");
        assert!(!view.shows_as(&shown));
        assert!(settings.update_view("dev/k", &id, &shown));
        assert!(settings.view("dev/k", &id).unwrap().shows_as(&shown));
        let copy = settings.duplicate_view("dev/k", &id).unwrap();
        assert_eq!(
            settings.view("dev/k", &copy).unwrap().query,
            shown.query,
            "a copy runs the same query"
        );
    }

    #[test]
    fn a_view_keeps_its_id_through_rename_duplicate_and_undo() {
        let old = r#"{"graphs":{"dev/k":{"views":[
            {"name":"Founders","type":"Person","filters":[]},
            {"name":"Big","type":"Company","filters":[]}]}}}"#;
        let mut settings = read_clean(old);
        let founders = "Person/Founders".to_owned();
        assert_eq!(settings.view("dev/k", &founders).unwrap().name, "Founders");
        assert!(
            !settings.rename_view("dev/k", &founders, "Big"),
            "a name another has"
        );
        assert!(
            !settings.rename_view("dev/k", &founders, "  "),
            "a blank name"
        );
        assert!(settings.rename_view("dev/k", &founders, "Founders 2026"));
        assert_eq!(
            settings.view("dev/k", &founders).unwrap().name,
            "Founders 2026"
        );
        let text = serde_json::to_string(&settings).unwrap();
        assert!(
            text.contains(r#""id":"Person/Founders""#),
            "the id is kept: {text}"
        );
        assert!(!text.contains("shape"), "a table is the default: {text}");
        let copy = settings.duplicate_view("dev/k", &founders).unwrap();
        assert_ne!(copy, founders);
        let names: Vec<_> = settings
            .graph_views("dev/k")
            .iter()
            .map(|v| v.name.clone())
            .collect();
        assert_eq!(names, ["Founders 2026", "Founders 2026 copy", "Big"]);
        let again = settings.duplicate_view("dev/k", &founders).unwrap();
        assert_eq!(
            settings.view("dev/k", &again).unwrap().name,
            "Founders 2026 copy 2"
        );
        settings.set_view_shape("dev/k", &copy, ViewShape::Canvas);
        let (at, removed) = settings.remove_view("dev/k", &copy).unwrap();
        assert_eq!((at, removed.shape), (2, ViewShape::Canvas));
        assert!(settings.view("dev/k", &copy).is_none());
        assert!(settings.restore_view("dev/k", at, removed.clone()));
        assert!(
            !settings.restore_view("dev/k", at, removed),
            "it is there already"
        );
        assert_eq!(settings.graph_views("dev/k")[2].key(), copy);
        // Saving over a view by type and name keeps its id and shape.
        let shown = SavedView {
            name: "Founders 2026 copy".into(),
            type_name: "Person".into(),
            group_by: Some("title".into()),
            ..SavedView::default()
        };
        settings.save_view("dev/k", shown);
        let saved = settings.view("dev/k", &copy).unwrap();
        assert_eq!(
            (saved.shape, saved.group_by.as_deref()),
            (ViewShape::Canvas, Some("title"))
        );
        assert!(settings.update_view("dev/k", &founders, &SavedView::default()));
        assert_eq!(
            settings.view("dev/k", &founders).unwrap().name,
            "Founders 2026"
        );
    }

    #[test]
    fn views_and_node_names_are_saved_per_graph_and_type() {
        let mut settings = StudioSettings::default();
        let view = |name: &str, op: &str| SavedView {
            name: name.into(),
            type_name: "Person".into(),
            filters: vec![SavedFilter {
                property: "title".into(),
                op: op.into(),
                value: "Founder".into(),
            }],
            sort: Some(SavedSort {
                property: "name".into(),
                descending: false,
            }),
            group_by: Some("title".into()),
            hidden: vec!["email".into()],
            order: Vec::new(),
            ..SavedView::default()
        };
        settings.save_view("dev/knowledge", view("Founders", "eq"));
        settings.save_view("dev/knowledge", view("Founders", "ne"));
        let saved = settings.views_for("dev/knowledge", "Person");
        assert_eq!(saved.len(), 1, "same name replaces");
        assert_eq!(saved[0].filters[0].op, "ne");
        assert!(settings.views_for("dev/knowledge", "Company").is_empty());
        assert!(settings.views_for("prod/knowledge", "Person").is_empty());
        let text = serde_json::to_string(&settings).unwrap();
        assert!(text.contains(r#""hidden":["email"]"#), "{text}");
        assert!(!text.contains("order"), "schema order is left out: {text}");
        assert_eq!(read_clean(&text), settings);
        settings.delete_view("dev/knowledge", "Person", "Founders");
        assert!(settings.graphs.is_empty(), "an empty entry is dropped");
        // A type's node name is kept per graph, and choosing the default drops it.
        settings.set_label("dev/knowledge", "Person", Some("title".into()));
        assert_eq!(settings.labels_for("dev/knowledge")["Person"], "title");
        assert!(settings.labels_for("prod/knowledge").is_empty());
        let text = serde_json::to_string(&settings).unwrap();
        assert!(text.contains(r#""labels":{"Person":"title"}"#), "{text}");
        assert_eq!(read_clean(&text), settings);
        settings.set_label("dev/knowledge", "Person", None);
        assert!(settings.graphs.is_empty(), "the default is no entry");
    }

    /// A card's field can be a relationship, which a format names by its key (spec 048, slice
    /// 6): `out:FiledUnder`, `in:Wrote`. It is kept among the fields, in their order, as any
    /// name is, in the settings and in their text.
    #[test]
    fn a_card_format_keeps_a_relationship_by_its_key() {
        let mut settings = StudioSettings::default();
        let chosen = CardFormat {
            fields: Some(vec![
                "body".into(),
                "out:FiledUnder".into(),
                "in:Wrote".into(),
            ]),
            ..CardFormat::default()
        };
        settings.set_card_format("dev/notes", "Note", Some(chosen.clone()));
        let text = serde_json::to_string_pretty(&settings).unwrap();
        assert!(text.contains("\"out:FiledUnder\""), "{text}");
        let read: StudioSettings = serde_json::from_str(&text).unwrap();
        assert_eq!(read.card_format("dev/notes", "Note"), Some(chosen));
        assert_eq!(
            serde_json::to_value(&read).unwrap()["graphs"]["dev/notes"]["cards"]["Note"],
            serde_json::json!({ "fields": ["body", "out:FiledUnder", "in:Wrote"] })
        );
    }

    /// A type's card format is kept per graph and type, written as spec 048 writes it: each
    /// cover form, the fields in order, the size. What is the default is left out, a format
    /// that is the default is no entry, and a graph with nothing left is removed.
    #[test]
    fn card_formats_round_trip_and_the_default_is_no_entry() {
        let mut settings = StudioSettings::default();
        let chosen = CardFormat {
            fields: Some(vec!["body".into(), "written".into()]),
            cover: CardCover::Property("attachment".into()),
            shape: Some(CoverShape::Picture),
            without_file: Some(WithoutFile::Hide),
            size: CardSize::Large,
        };
        settings.set_card_format("dev/notes", "Note", Some(chosen.clone()));
        settings.set_card_format(
            "dev/notes",
            "Topic",
            Some(CardFormat {
                cover: CardCover::None,
                ..CardFormat::default()
            }),
        );
        settings.set_card_format(
            "dev/notes",
            "Draft",
            Some(CardFormat {
                fields: Some(Vec::new()),
                size: CardSize::Small,
                ..CardFormat::default()
            }),
        );
        assert_eq!(settings.card_format("dev/notes", "Note"), Some(chosen));
        assert_eq!(settings.card_format("dev/notes", "Person"), None);
        assert_eq!(settings.card_format("prod/notes", "Note"), None);
        let value = serde_json::to_value(&settings).unwrap();
        assert_eq!(
            value["graphs"]["dev/notes"]["cards"],
            serde_json::json!({
                "Note": {
                    "fields": ["body", "written"],
                    "cover": { "property": "attachment" },
                    "shape": "picture",
                    "without_file": "hide",
                    "size": "large",
                },
                "Topic": { "cover": "none" },
                // No field shown is a choice, kept; the type's first file and Medium are not.
                "Draft": { "fields": [], "size": "small" },
            })
        );
        let text = serde_json::to_string(&settings).unwrap();
        let reading = StudioSettings::read(&text).unwrap();
        assert_eq!(
            reading.problems,
            Vec::<String>::new(),
            "`cards` is a setting"
        );
        assert_eq!(reading.settings, settings);
        // Written by hand: a cover left out is the type's first file, a size left out Medium.
        let by_hand = StudioSettings::read(
            r#"{"graphs":{"dev/notes":{"cards":{"Note":{"fields":["body"]}}}}}"#,
        )
        .unwrap();
        assert_eq!(by_hand.problems, Vec::<String>::new());
        assert_eq!(
            by_hand.settings.card_format("dev/notes", "Note"),
            Some(CardFormat {
                fields: Some(vec!["body".into()]),
                cover: CardCover::First,
                shape: None,
                without_file: None,
                size: CardSize::Medium,
            })
        );
        // A size that is none of the three is set aside, and the rest of the format applies.
        let wrong = StudioSettings::read(
            r#"{"graphs":{"dev/notes":{"cards":{"Note":{"cover":"none","size":"huge"}}}}}"#,
        )
        .unwrap();
        assert_eq!(wrong.problems.len(), 1, "{:?}", wrong.problems);
        assert!(wrong.problems[0].contains("size"), "{:?}", wrong.problems);
        assert_eq!(
            wrong.settings.card_format("dev/notes", "Note"),
            Some(CardFormat {
                cover: CardCover::None,
                ..CardFormat::default()
            })
        );

        // The default card is no entry, whether it is set or the entry is cleared.
        settings.set_card_format("dev/notes", "Note", Some(CardFormat::default()));
        assert_eq!(settings.card_format("dev/notes", "Note"), None);
        settings.set_card_format("dev/notes", "Topic", None);
        assert!(settings.graphs.contains_key("dev/notes"), "Draft's is left");
        settings.set_card_format("dev/notes", "Draft", None);
        assert!(
            settings.graphs.is_empty(),
            "a graph with nothing left is removed"
        );
        // Beside a node name, the graph's entry stays for the name.
        settings.set_label("dev/notes", "Note", Some("slug".into()));
        settings.set_card_format(
            "dev/notes",
            "Note",
            Some(CardFormat {
                size: CardSize::Large,
                ..CardFormat::default()
            }),
        );
        settings.set_card_format("dev/notes", "Note", None);
        assert_eq!(settings.labels_for("dev/notes")["Note"], "slug");

        // Edited into the person's file as any setting is: beside what is there, comments
        // kept; changed in place; and taken out again when the card is the default one.
        let text = "{\n  // mine\n  \"graphs\": {\n    \"dev/notes\": {\n      \"labels\": { \"Note\": \"slug\" }\n    }\n  }\n}\n";
        let before = read_clean(text);
        let mut after = before.clone();
        after.set_card_format(
            "dev/notes",
            "Note",
            Some(CardFormat {
                fields: Some(vec!["written".into()]),
                cover: CardCover::None,
                shape: Some(CoverShape::Fixed),
                without_file: Some(WithoutFile::Show),
                size: CardSize::Small,
            }),
        );
        let written = document::edit(text, &before, &after).unwrap();
        assert!(written.contains("// mine"), "{written}");
        assert_eq!(read_clean(&written), after);
        let mut moved = after.clone();
        moved.set_card_format(
            "dev/notes",
            "Note",
            Some(CardFormat {
                fields: Some(vec!["written".into(), "body".into()]),
                cover: CardCover::None,
                shape: Some(CoverShape::Fixed),
                without_file: Some(WithoutFile::Show),
                size: CardSize::Small,
            }),
        );
        let rewritten = document::edit(&written, &after, &moved).unwrap();
        assert_eq!(read_clean(&rewritten), moved);
        let mut reset = moved.clone();
        reset.set_card_format("dev/notes", "Note", None);
        let cleared = document::edit(&rewritten, &moved, &reset).unwrap();
        assert_eq!(read_clean(&cleared), before, "{cleared}");
        assert!(!cleared.contains("written"), "{cleared}");
    }

    /// Spec 060: what the person said of a graph's stored queries is kept per graph, and taking
    /// it back leaves no entry; a view's place in review survives a change of its values.
    #[test]
    fn node_links_and_review_are_kept_per_graph() {
        let mut settings = StudioSettings::default();
        settings.set_row_node("local/tasks", "outstanding", "t.slug", Some("Task".into()));
        settings.set_node_param("local/tasks", "close_task", "slug", Some("Task".into()));
        assert_eq!(
            settings.row_nodes("local/tasks", "outstanding")["t.slug"],
            "Task"
        );
        assert!(settings.row_nodes("local/other", "outstanding").is_empty());
        assert_eq!(
            settings.node_params("local/tasks")["close_task"]["slug"],
            "Task"
        );
        // A display column for a linked key (spec 061): kept per graph and query, and taking
        // the key's link back takes it too.
        settings.set_row_label(
            "local/tasks",
            "outstanding",
            "t.slug",
            Some("t.title".into()),
        );
        assert_eq!(
            settings
                .row_label_links("local/tasks", "outstanding")
                .unwrap()["t.slug"],
            "t.title"
        );
        assert!(
            settings
                .row_label_links("local/other", "outstanding")
                .is_none()
        );
        settings.set_row_node("local/tasks", "outstanding", "t.slug", None);
        assert!(
            settings
                .row_label_links("local/tasks", "outstanding")
                .is_none()
        );
        settings.set_row_node("local/tasks", "outstanding", "t.slug", Some("Task".into()));
        let text = serde_json::to_string(&settings).unwrap();
        assert_eq!(read_clean(&text), settings);
        settings.set_row_node("local/tasks", "outstanding", "t.slug", None);
        settings.set_node_param("local/tasks", "close_task", "slug", None);
        assert!(settings.graphs.is_empty(), "nothing said leaves no entry");

        let id = settings
            .save_query_view(
                "local/tasks",
                "Outstanding",
                ViewQuery::stored("outstanding"),
            )
            .expect("a view");
        assert!(!settings.view("local/tasks", &id).unwrap().in_review);
        assert!(settings.set_view_in_review("local/tasks", &id, true));
        let shown = SavedView {
            query: Some(ViewQuery::stored("outstanding")),
            ..SavedView::default()
        };
        assert!(settings.update_view("local/tasks", &id, &shown));
        assert!(settings.view("local/tasks", &id).unwrap().in_review);
        assert!(!settings.set_view_in_review("local/tasks", "nope", true));
    }

    /// A view's query is exactly one source (spec 065), written flat as it always was: existing
    /// settings read as they did, a scratch view holds its text, and a record that names none or
    /// several is kept as written, said unusable, and never guessed at by which field comes first.
    #[test]
    fn a_views_query_is_exactly_one_source_in_the_flat_shape() {
        let text = "query all() { match { $p: Person } return { $p.slug, $p.name } }\n";
        let read = |json: serde_json::Value| -> ViewQuery { serde_json::from_value(json).unwrap() };
        // The shapes every release wrote.
        let stored = read(serde_json::json!({"stored": "outstanding", "params": {"n": 1}}));
        assert_eq!(stored.stored_name(), Some("outstanding"));
        assert_eq!(stored.params["n"], 1);
        let file = read(serde_json::json!({"file": "/q/people.gq", "name": "all"}));
        assert_eq!(file.file_path(), Some("/q/people.gq"));
        assert_eq!(file.label(), "all in people.gq");
        let held = read(serde_json::json!({"text": text, "name": "all"}));
        assert_eq!(held.source, ViewSource::Inline(text.into()));
        assert_eq!(held.label(), "all (scratch query)");
        for query in [&stored, &file, &held] {
            assert!(query.fault().is_none());
            // Written as it was read, with no field of another source.
            let json = serde_json::to_value(query).unwrap();
            assert_eq!(read(json.clone()), *query);
            assert_eq!(json.as_object().unwrap().len(), 2);
        }
        assert_eq!(
            serde_json::to_value(&held).unwrap(),
            serde_json::json!({"text": text, "name": "all"})
        );
        // Mixed, empty and half-named records fail closed, and are kept as written.
        let faults = [
            (serde_json::json!({}), "names no query"),
            (serde_json::json!({"name": "all"}), "names no query"),
            (
                serde_json::json!({"stored": "a", "file": "/q.gq", "name": "all"}),
                "more than one",
            ),
            (
                serde_json::json!({"file": "/q.gq", "text": text, "name": "all"}),
                "more than one",
            ),
            (
                serde_json::json!({"stored": "a", "text": text}),
                "more than one",
            ),
            (serde_json::json!({"file": "/q.gq"}), "does not name"),
            (serde_json::json!({"text": text}), "does not name"),
        ];
        for (json, why) in faults {
            let query = read(json.clone());
            assert!(matches!(query.source, ViewSource::Unusable(_)), "{json}");
            assert!(
                query.fault().unwrap().contains(why),
                "{json}: {:?}",
                query.fault()
            );
            assert_eq!(
                serde_json::to_value(&query).unwrap(),
                json,
                "kept as written"
            );
            assert!(query.stored_name().is_none() && query.file_path().is_none());
        }
        // A view with an unusable query does not cost the rest of the settings.
        let settings = StudioSettings::read(
            r#"{"theme": "x", "graphs": {"g": {"views": [
                {"name": "Both", "query": {"stored": "a", "file": "/q.gq", "name": "n"}},
                {"name": "Fine", "query": {"stored": "b"}}]}}}"#,
        )
        .unwrap();
        let views = settings.settings.graph_views("g");
        assert_eq!(views.len(), 2);
        assert!(views[0].query.as_ref().unwrap().fault().is_some());
        assert_eq!(views[1].query.as_ref().unwrap().stored_name(), Some("b"));
        let again = serde_json::to_value(&settings.settings).unwrap();
        assert_eq!(again["graphs"]["g"]["views"][0]["query"]["file"], "/q.gq");
    }

    /// A view of a scratch read keeps the arrangement of its answer and the mode it was shown in,
    /// and a copy is its own view with the same source.
    #[test]
    fn a_view_can_hold_the_query_it_runs() {
        let text = "query all() { match { $p: Person } return { $p.slug, $p.name } }\n";
        let query = ViewQuery::inline(text, "all");
        let mut settings = StudioSettings::default();
        let arrangement = Arrangement {
            hidden: vec!["p.slug".into()],
            order: vec!["p.name".into(), "p.slug".into()],
            sort: Some(SavedSort {
                property: "p.name".into(),
                descending: true,
            }),
            ..Arrangement::default()
        };
        let id = settings
            .save_arranged_view("local/people", "Names", query.clone(), arrangement.clone())
            .expect("a view");
        settings.set_view_shape("local/people", &id, ViewShape::Tree);
        let saved = settings.view("local/people", &id).unwrap();
        assert_eq!(saved.query.as_ref(), Some(&query));
        assert_eq!(saved.arrangement(), arrangement);
        let json = serde_json::to_value(saved).unwrap();
        assert_eq!(json["query"]["text"], serde_json::json!(text));
        assert_eq!(json["shape"], "tree");
        let text = serde_json::to_string(&settings).unwrap();
        assert_eq!(read_clean(&text), settings);
        let copy = settings
            .duplicate_view("local/people", &id)
            .expect("a copy");
        let copied = settings.view("local/people", &copy).unwrap();
        assert_eq!(copied.query, Some(query));
        assert_eq!(copied.arrangement(), arrangement);
        assert_eq!(copied.shape, ViewShape::Tree);
    }

    #[test]
    fn query_folders_are_safe_names_per_graph() {
        let dir = queries_dir(&overrides_key("dev.example.com", "knowledge"));
        assert!(
            dir.ends_with("queries/dev.example.com~knowledge"),
            "{dir:?}"
        );
        assert!(queries_dir("http://a b/g").ends_with("queries/http_~~a_b~g"));
    }

    #[test]
    fn zed_keys_are_the_only_ones_passed_through() {
        let json: serde_json::Value =
            serde_json::from_str(&StudioSettings::default().zed_user_settings()).unwrap();
        let mut keys: Vec<_> = json.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            vec![
                "buffer_font_size",
                "theme",
                "ui_font_family",
                "ui_font_size",
                "unstable.ui_density"
            ]
        );
    }
}
