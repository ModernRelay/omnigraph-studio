//! The shape of a saved view (spec 024): what Studio's settings keep of one, and what an action
//! that creates or changes one takes (spec 055). `studio_settings` keeps the views and writes
//! them; their shape is here, below it, so an action's argument schema describes a view whole.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
}

/// The query a view runs (spec 024): a stored query the server serves by name, or one query of
/// a `.gq` file, with the values of its parameters. The parameters are the view's filters.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ViewQuery {
    /// The stored query's name in the graph's catalog; empty in a view of a file's query.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stored: String,
    /// The `.gq` file whose query the view runs, by its path; empty in a view of a stored query.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// The name of the query in `file` the view runs.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The parameters' values, as the parameter bar holds them.
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub params: serde_json::Map<String, serde_json::Value>,
}

impl ViewQuery {
    /// What the view runs, as a row's tooltip says it: the stored query's name, or the file's
    /// query as `people in people.gq`.
    pub fn label(&self) -> String {
        if self.file.is_empty() {
            return self.stored.clone();
        }
        let file = std::path::Path::new(&self.file)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.file.clone());
        format!("{} in {file}", self.name)
    }

    /// The view runs a query of a `.gq` file, not a stored one.
    pub fn is_file(&self) -> bool {
        !self.file.is_empty()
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

/// A filter as the table holds it: a property or relationship key, an operator's key
/// (`gq_language::FilterOp::key`) and its value (`null` for an operator that takes none). The
/// one way a filter is written, in saved views, saved tabs and actions (spec 055). Each field
/// is required, so a filter missing one is refused where it is read, never taken as another.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SavedFilter {
    pub property: String,
    /// One of [`FILTER_OPS`].
    #[schemars(schema_with = "filter_op_schema")]
    pub op: String,
    pub value: serde_json::Value,
}

/// Every filter operator's key (`gq_language::FilterOp::key`), which the schema of a filter's
/// `op` lists so that a caller that checks arguments refuses another (spec 055). This layer
/// cannot see `gq_language`; `type_table`'s test holds the two alike.
pub const FILTER_OPS: [&str; 20] = [
    "eq",
    "ne",
    "lt",
    "le",
    "gt",
    "ge",
    "contains",
    "starts_with",
    "search",
    "in",
    "is_empty",
    "is_not_empty",
    "today",
    "this_week",
    "last_30_days",
    "has_any",
    "has_none",
    "related_to",
    "expr",
    "where_related",
];

fn filter_op_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type": "string", "enum": FILTER_OPS})
}

/// An order as the table holds it: a property, ascending unless `descending`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SavedSort {
    pub property: String,
    #[serde(default)]
    pub descending: bool,
}
