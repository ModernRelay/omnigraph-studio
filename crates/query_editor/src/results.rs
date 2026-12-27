//! What the editor shows after a run, as plain data: result tables, explain plans, server
//! diagnostics mapped back into the editor's text, and the small formats they use (spec 007).

use std::collections::{BTreeMap, HashMap, HashSet};

use gq_language::{ResultColumn, SchemaModel, TokenKind};
use graph_client::api::{
    BranchMergeOutcome, ChangeOutput, CommitKind, RankOrder, RankingOutput, SearchFunction,
};
use serde_json::{Map, Value};
use studio_actions::NodeId;
use studio_actions::graph::ResultNode;
use studio_ui::short_commit_id;
use ui::IconName;

/// A result's distinct nodes and the pairs of them that share a row.
pub type ResultGraph = (Vec<ResultNode>, Vec<(usize, usize)>);

/// Rows of a read, one value per column in the server's column order. A null cell's key is
/// omitted by the server; it reads as `Null` here.
#[derive(Debug, Clone, PartialEq)]
pub struct ResultTable {
    pub columns: Vec<String>,
    /// The compiler's type for each column, when it knew the query (`String?`, `I32`, `Node`).
    pub types: Vec<Option<String>>,
    /// The node type of each column that returns whole nodes.
    pub node_types: Vec<Option<String>>,
    /// The icon each column's header shows ([`kind_icon`], else what its first value is),
    /// worked out once with the table so a frame never scans rows for it.
    pub icons: Vec<Option<IconName>>,
    /// Whether each column's first value is a number: its cells are right-aligned.
    pub numeric: Vec<bool>,
    /// What each column holds over every cell, worked out once with the table (off the main
    /// thread) so the arrange dialog and a saved filter's check never scan rows to draw.
    pub kinds: Vec<studio_ui::projection::Kind>,
    pub rows: Vec<Vec<Value>>,
}

impl ResultTable {
    /// Builds a table from a read's `columns` and `rows`, whose cells move into it: a large
    /// answer is held once, not twice. `expected` is the compiler's view of the same query,
    /// whose columns are named as the server names them; a column it does not name has no type.
    pub fn new(columns: Vec<String>, rows: Value, expected: Option<&[ResultColumn]>) -> Self {
        // A column named twice reads the same cell twice, so it is copied rather than moved.
        let unique = columns.iter().collect::<HashSet<_>>().len() == columns.len();
        let rows = match rows {
            Value::Array(items) => items
                .into_iter()
                .map(|row| match row {
                    Value::Object(mut cells) if unique => columns
                        .iter()
                        .map(|column| cells.remove(column).unwrap_or(Value::Null))
                        .collect(),
                    row => columns
                        .iter()
                        .map(|column| row.get(column).cloned().unwrap_or(Value::Null))
                        .collect(),
                })
                .collect(),
            _ => Vec::new(),
        };
        let described = |column: &String| {
            expected
                .unwrap_or_default()
                .iter()
                .find(|expected| expected.column == *column)
        };
        let types: Vec<Option<String>> = columns
            .iter()
            .map(|column| described(column).map(type_label))
            .collect();
        let node_types: Vec<Option<String>> = columns
            .iter()
            .map(|column| described(column).and_then(|c| c.node_type.clone()))
            .collect();
        let (icons, numeric) = Self::observe(&columns, &types, &node_types, &rows);
        let mut table = Self {
            columns,
            types,
            node_types,
            icons,
            numeric,
            kinds: Vec::new(),
            rows,
        };
        table.kinds = (0..table.columns.len())
            .map(|column| studio_ui::projection::scan_kind(&table, column))
            .collect();
        table
    }

    /// Each column's header icon and whether it reads as numbers, in one pass that stops once
    /// every column has shown a value (a column of nulls reads the rows once, here, and never
    /// again). A compiler type decides the icon where there is one; otherwise it is what the
    /// column's first value is: a number, a truth value or text. A column with no value, or of
    /// whole nodes, lists or objects, has none: nothing is guessed from a column's name.
    fn observe(
        columns: &[String],
        types: &[Option<String>],
        node_types: &[Option<String>],
        rows: &[Vec<Value>],
    ) -> (Vec<Option<IconName>>, Vec<bool>) {
        let mut first: Vec<Option<&Value>> = vec![None; columns.len()];
        let mut missing = columns.len();
        for row in rows {
            if missing == 0 {
                break;
            }
            for (slot, value) in first.iter_mut().zip(row) {
                if slot.is_none() && !value.is_null() {
                    *slot = Some(value);
                    missing -= 1;
                }
            }
        }
        let icons = (0..columns.len())
            .map(|at| match types.get(at).and_then(Option::as_deref) {
                Some(label) => kind_icon(label, node_types.get(at).is_some_and(Option::is_some)),
                None => first[at].and_then(observed_icon),
            })
            .collect();
        let numeric = first
            .iter()
            .map(|v| v.is_some_and(studio_ui::is_numeric))
            .collect();
        (icons, numeric)
    }

    /// The icon column `column`'s header shows (see [`Self::observe`]).
    pub fn column_icon(&self, column: usize) -> Option<IconName> {
        self.icons.get(column).copied().flatten()
    }

    /// The node a cell holds, as (type, id, the whole node's value when the cell has it): a
    /// column that returns whole nodes holds one by its `@id`, and a column the person linked to
    /// a node type (spec 060) holds the key of one of that type. Nothing is read from a
    /// column's name or a value's look: a column is a node's only by the compiler's type or by
    /// the person's link (spec 061).
    fn node_at<'a>(
        &'a self,
        value: &'a Value,
        column: usize,
        linked: &'a BTreeMap<usize, String>,
    ) -> Option<(&'a str, &'a str, Option<&'a Value>)> {
        if let Some(type_name) = self.node_types.get(column).and_then(Option::as_deref) {
            let id = value.get("@id").and_then(Value::as_str)?;
            return Some((type_name, id, Some(value)));
        }
        let type_name = linked.get(&column)?;
        let key = value.as_str().filter(|key| !key.is_empty())?;
        Some((type_name, key, None))
    }

    /// Whether `column` holds only text (or nothing yet) and no whole node: what a key can be.
    /// Read over every cell, as the table's kinds are (spec 064): a declaration of the graph
    /// that a column holds a node's key is checked against the values that came back.
    pub fn holds_text(&self, column: usize) -> bool {
        use studio_ui::projection::{Cells, Kind};
        self.node_types.get(column).is_none_or(Option::is_none)
            && matches!(Cells::kind(self, column), Kind::Unknown | Kind::Text)
    }

    /// Each column's name, with whether it [holds text](Self::holds_text): what the session
    /// binds columns from.
    pub fn text_columns(&self) -> impl Iterator<Item = (&str, bool)> {
        self.columns
            .iter()
            .enumerate()
            .map(|(at, column)| (column.as_str(), self.holds_text(at)))
    }

    /// Whether any column holds nodes: returns whole nodes, or was linked to a node type.
    pub fn has_node_columns(&self, linked: &BTreeMap<usize, String>) -> bool {
        self.node_types.iter().any(Option::is_some) || !linked.is_empty()
    }

    /// The result's nodes, each once, and which of them share a row, for a tree or a canvas
    /// (specs 006, 007, 061). `None` when no column holds nodes. A node that comes again, in
    /// another row or another column, is the one drawn already: a duplicate key is one node.
    pub fn graph(
        &self,
        schema: &SchemaModel,
        linked: &BTreeMap<usize, String>,
        shown_by: &BTreeMap<usize, usize>,
    ) -> Option<ResultGraph> {
        self.graph_of(None, schema, linked, shown_by)
    }

    /// [`Self::graph`] of the rows `only` names, in that order (spec 063: the rows a view's
    /// filters keep seed its tree and canvas), whatever columns are hidden: a hidden key still
    /// names its node.
    pub fn graph_of(
        &self,
        only: Option<&[usize]>,
        schema: &SchemaModel,
        linked: &BTreeMap<usize, String>,
        shown_by: &BTreeMap<usize, usize>,
    ) -> Option<ResultGraph> {
        if !self.has_node_columns(linked) {
            return None;
        }
        let rows: Box<dyn Iterator<Item = &Vec<Value>>> = match only {
            Some(only) => Box::new(only.iter().filter_map(|row| self.rows.get(*row))),
            None => Box::new(self.rows.iter()),
        };
        let mut nodes: Vec<ResultNode> = Vec::new();
        let mut index: HashMap<(String, String), usize> = HashMap::new();
        let mut links: Vec<(usize, usize)> = Vec::new();
        let mut linked_pairs: HashSet<(usize, usize)> = HashSet::new();
        for row in rows {
            let mut previous: Option<usize> = None;
            for (column, value) in row.iter().enumerate() {
                let Some((type_name, id, whole)) = self.node_at(value, column, linked) else {
                    continue;
                };
                let key = (type_name.to_owned(), id.to_owned());
                let at = *index.entry(key).or_insert_with(|| {
                    // A whole node names itself by its type's label property. A key the person
                    // linked is named by the display column they chose for it, from this row,
                    // which the result already holds: nothing is read, and nothing is guessed
                    // from a column's name.
                    let by_type = whole
                        .zip(
                            schema
                                .node(type_name)
                                .and_then(|node| node.label_property()),
                        )
                        .and_then(|(value, label)| value.get(label));
                    let by_column = || shown_by.get(&column).and_then(|shown| row.get(*shown));
                    let label = by_type
                        .or_else(by_column)
                        .and_then(Value::as_str)
                        .filter(|label| !label.is_empty() && *label != id)
                        .map(str::to_owned);
                    nodes.push(ResultNode {
                        type_name: type_name.to_owned(),
                        id: id.to_owned(),
                        label,
                    });
                    nodes.len() - 1
                });
                if let Some(previous) = previous
                    && previous != at
                    && linked_pairs.insert((previous, at))
                {
                    links.push((previous, at));
                }
                previous = Some(at);
            }
        }
        Some((nodes, links))
    }

    /// The node a row stands for: the one in `column` when it holds one, else the row's first.
    pub fn node_of_row(
        &self,
        row: usize,
        column: Option<usize>,
        linked: &BTreeMap<usize, String>,
    ) -> Option<NodeId> {
        let values = self.rows.get(row)?;
        let at = |column: usize| {
            let (type_name, id, _) = self.node_at(values.get(column)?, column, linked)?;
            Some(NodeId {
                type_name: type_name.to_owned(),
                id: id.to_owned(),
            })
        };
        column
            .and_then(at)
            .or_else(|| (0..values.len()).find_map(at))
    }

    /// Where a node first stands in the rows: its row, and the column that holds it.
    #[cfg(test)]
    pub fn find_node(
        &self,
        node: &NodeId,
        linked: &BTreeMap<usize, String>,
    ) -> Option<(usize, usize)> {
        self.find_node_in(node, linked, |_| true, |_| true)
    }

    /// [`Self::find_node`] among the rows `row_shown` and the columns `column_shown` accept
    /// (spec 063): a node held only by a row filtered out, or a column hidden, is not where the
    /// person can see it.
    pub fn find_node_in(
        &self,
        node: &NodeId,
        linked: &BTreeMap<usize, String>,
        row_shown: impl Fn(usize) -> bool,
        column_shown: impl Fn(usize) -> bool,
    ) -> Option<(usize, usize)> {
        self.rows
            .iter()
            .enumerate()
            .filter(|(row, _)| row_shown(*row))
            .find_map(|(row, values)| {
                values
                    .iter()
                    .enumerate()
                    .filter(|(column, _)| column_shown(*column))
                    .find_map(|(column, value)| {
                        let (type_name, id, _) = self.node_at(value, column, linked)?;
                        (type_name == node.type_name && id == node.id).then_some((row, column))
                    })
            })
    }

    /// One row as a JSON object, for copying.
    pub fn row_json(&self, row: usize) -> Option<String> {
        let values = self.rows.get(row)?;
        let object: Map<String, Value> = self
            .columns
            .iter()
            .cloned()
            .zip(values.iter().cloned())
            .collect();
        serde_json::to_string_pretty(&Value::Object(object)).ok()
    }

    /// A column's width in pixels: wide enough for its header ([`header_width`]) and the
    /// first rows' values, within bounds, so wide values do not push every other column off
    /// screen.
    pub fn column_width(&self, column: usize) -> f32 {
        let ty = self.types.get(column).and_then(Option::as_deref);
        let header = header_text_width(
            &self.columns[column],
            ty,
            self.column_icon(column).is_some(),
        );
        let values = self
            .rows
            .iter()
            .take(200)
            .map(|row| studio_ui::format_value(&row[column]).chars().count())
            .max()
            .unwrap_or(0) as f32
            * CHAR;
        (header.max(values) + PADDING).clamp(MIN_WIDTH, MAX_WIDTH)
    }
}

impl studio_ui::projection::Cells for ResultTable {
    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn column_names(&self) -> &[String] {
        &self.columns
    }

    fn cell(&self, row: usize, column: usize) -> &Value {
        static NULL: Value = Value::Null;
        self.rows
            .get(row)
            .and_then(|row| row.get(column))
            .unwrap_or(&NULL)
    }

    fn kind(&self, column: usize) -> studio_ui::projection::Kind {
        self.kinds
            .get(column)
            .copied()
            .unwrap_or_else(|| studio_ui::projection::scan_kind(self, column))
    }
}

/// A character of a cell's text, and of a header's type, in pixels.
const CHAR: f32 = 7.5;
const TYPE_CHAR: f32 = 6.6;
/// The header's gap between name and type, and a cell's inset on both sides.
const GAP: f32 = studio_ui::ds::space::SM;
const PADDING: f32 = 2. * studio_ui::ds::space::LG;
const MIN_WIDTH: f32 = 72.;
const MAX_WIDTH: f32 = 360.;

/// A column's width for its header alone: the title, then its type beside it in smaller text,
/// within the bounds every column keeps. The columns a query will return are this wide before
/// it runs, so a run whose values fit leaves them as they were.
/// `icon` says the header leads with a kind icon, which takes its own room and the gap after it
/// ([`studio_ui::ds::HEADER_ICON_WIDTH`]) as the header cell lays it out.
pub fn header_width(title: &str, ty: Option<&str>, icon: bool) -> f32 {
    (header_text_width(title, ty, icon) + PADDING).clamp(MIN_WIDTH, MAX_WIDTH)
}

fn header_text_width(title: &str, ty: Option<&str>, icon: bool) -> f32 {
    let lead = if icon {
        studio_ui::ds::HEADER_ICON_WIDTH
    } else {
        0.
    };
    let title = lead + title.chars().count() as f32 * CHAR;
    match ty {
        Some(ty) => title + GAP + ty.chars().count() as f32 * TYPE_CHAR,
        None => title,
    }
}

/// `String?`, `I64`, `[String]?`: the compiler's kind for a result column.
pub fn type_label(column: &ResultColumn) -> String {
    if column.nullable {
        format!("{}?", column.kind)
    } else {
        column.kind.clone()
    }
}

/// The icon of a type as the compiler writes it (`Int?`, `[Date]`, `Vector(3)`): the kind's
/// [`scalar_icon`](studio_workspace::scalar_icon), the one a property of it shows in the type
/// table. `None`
/// for a whole node (`node`), whose type is a node type's name.
pub fn kind_icon(label: &str, node: bool) -> Option<IconName> {
    if node {
        return None;
    }
    let kind = label.trim_end_matches('?');
    let kind = kind
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(kind);
    use gq_language::ScalarKind;
    let scalar = match kind {
        "String" => ScalarKind::Text,
        "Bool" => ScalarKind::Bool,
        "Int" | "BigInt" => ScalarKind::Integer,
        "Float" => ScalarKind::Float,
        "Date" => ScalarKind::Date,
        "DateTime" => ScalarKind::DateTime,
        "Blob" => ScalarKind::Blob,
        _ if kind.starts_with("Vector") => ScalarKind::Vector,
        _ => return None,
    };
    Some(studio_workspace::scalar_icon(scalar))
}

/// The icon for a value the answer holds, where its JSON kind says what the column is.
fn observed_icon(value: &Value) -> Option<IconName> {
    use gq_language::ScalarKind;
    match value {
        Value::Number(_) => Some(studio_workspace::scalar_icon(ScalarKind::Integer)),
        Value::Bool(_) => Some(studio_workspace::scalar_icon(ScalarKind::Bool)),
        Value::String(_) => Some(studio_workspace::scalar_icon(ScalarKind::Text)),
        _ => None,
    }
}

/// The columns `explain` answers with.
pub fn is_plan(columns: &[String]) -> bool {
    columns == ["tree", "depth", "node", "detail"]
}

/// One row of a plan list: a section header for each tree, then its operators.
#[derive(Debug, Clone, PartialEq)]
pub enum PlanItem {
    Header(String),
    Operator {
        depth: usize,
        node: String,
        /// The details as named facts, readable, in the server's order (see [`detail_facts`]).
        facts: Vec<(String, String)>,
        /// The details as the server sent them.
        detail: String,
    },
    /// A planner fact without a place in a tree (`route engine`, `logical_hash …`).
    Note {
        name: String,
        value: String,
    },
}

/// Turns the rows of `explain` into a list: each tree (`logical`, `physical`, `datafusion`)
/// under a header, operators indented by depth.
pub fn plan_items(rows: &Value) -> Vec<PlanItem> {
    let mut items = Vec::new();
    let mut tree: Option<String> = None;
    for row in rows.as_array().map(Vec::as_slice).unwrap_or_default() {
        let name = row
            .get("tree")
            .and_then(Value::as_str)
            .unwrap_or("plan")
            .to_owned();
        if tree.as_deref() != Some(name.as_str()) {
            items.push(PlanItem::Header(tree_title(&name)));
            tree = Some(name);
        }
        let detail = match row.get("detail") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        let node = row
            .get("node")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_owned();
        items.push(match row.get("depth").and_then(Value::as_u64) {
            Some(depth) => PlanItem::Operator {
                depth: depth as usize,
                node,
                facts: detail_facts(&detail),
                detail,
            },
            None => PlanItem::Note {
                name: node,
                value: summarize_detail(&detail),
            },
        });
    }
    items
}

/// A tree's header, from the `tree` names the engine's explain writes (`engine/explain.rs`):
/// `logical_initial` (the plan of a load before the optimizer), `logical`, `physical`,
/// `datafusion`, then `plan` for the planner's notes. A name a later build adds reads as its
/// words.
fn tree_title(tree: &str) -> String {
    match tree {
        "logical_initial" => "Initial logical plan".into(),
        "logical" => "Logical plan".into(),
        "physical" => "Physical plan".into(),
        "datafusion" => "DataFusion plan".into(),
        "plan" => "Planner".into(),
        other => {
            let words = other.replace('_', " ");
            let mut chars = words.trim().chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => "Plan".into(),
            }
        }
    }
}

/// Details that say how the engine keeps its books, not what the operator does: identities,
/// table versions, statistics, tie-breaks.
const BOOKKEEPING: &[&str] = &[
    "id",
    "properties",
    "version",
    "versions",
    "tiebreak",
    "edge_binding",
    "resume",
];

/// An operator's details as facts to read: JSON details become `(key, value)` pairs, where a
/// filter is its text, an edge selection is `Knows out`, a list is its items, and bookkeeping
/// is left out; a text detail (DataFusion's) is one fact without a name.
pub fn detail_facts(detail: &str) -> Vec<(String, String)> {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(detail) else {
        return if detail.is_empty() {
            Vec::new()
        } else {
            vec![(String::new(), detail.to_owned())]
        };
    };
    map.iter()
        .filter(|(key, _)| !BOOKKEEPING.contains(&key.as_str()))
        .filter(|(key, value)| !(key.as_str() == "bytes" && value.as_u64() == Some(0)))
        .filter_map(|(key, value)| Some((key.clone(), readable(value)?)))
        .collect()
}

/// A detail value as words: `None` for nothing to say.
fn readable(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) if text.is_empty() => None,
        Value::String(text) => Some(text.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Array(items) => {
            let filters = items.iter().all(|item| item.get("text").is_some());
            let parts: Vec<String> = items.iter().filter_map(readable).collect();
            (!parts.is_empty()).then(|| parts.join(if filters { " and " } else { ", " }))
        }
        Value::Object(map) => {
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                return Some(text.to_owned());
            }
            if let Some(Value::Array(members)) = map.get("members") {
                let edges: Vec<String> = members
                    .iter()
                    .map(|member| {
                        let edge = member.get("edge_type").and_then(Value::as_str);
                        let direction = member.get("direction").and_then(Value::as_str);
                        [edge, direction]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .collect();
                return Some(edges.join(" | "));
            }
            Some(value.to_string())
        }
    }
}

/// `{"binding":"p","table":"node:Person","filter":null,"id":0,"properties":{…}}` →
/// `binding=p, table=node:Person`. Nulls, ids and the planner's property bag are left out;
/// text that is not a JSON object is kept as it is.
pub fn summarize_detail(detail: &str) -> String {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(detail) else {
        return detail.to_owned();
    };
    map.iter()
        .filter(|(key, value)| !value.is_null() && !matches!(key.as_str(), "id" | "properties"))
        .map(|(key, value)| {
            let text = match value {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let text = if text.chars().count() > 60 {
                format!("{}…", text.chars().take(59).collect::<String>())
            } else {
                text
            };
            format!("{key}={text}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a ranked read says of how it ordered its rows (`ReadOutput.ranking`, Omnigraph 0.15):
/// the search, which way its score ranks, and the columns holding the score; and, when the
/// search was not exhaustive, a warning that a better row than those returned may exist. A
/// server before 0.15 sends no ranking, and the results say nothing of it, as before.
pub fn ranking_fact(ranking: &RankingOutput) -> (String, Option<String>) {
    let search = match ranking.by {
        SearchFunction::Nearest => "nearest",
        SearchFunction::Bm25 => "bm25",
        SearchFunction::Rrf => "rrf",
        SearchFunction::Other => "a search",
    };
    let order = match ranking.order {
        RankOrder::Ascending => " · lowest score first",
        RankOrder::Descending => " · highest score first",
        RankOrder::Other => "",
    };
    let columns = match ranking.score_columns.as_slice() {
        [] => String::new(),
        [one] => format!(" · score in {one}"),
        many => format!(" · scores in {}", many.join(", ")),
    };
    let fact = format!("Ranked by {search}{order}{columns}");
    let warning = (!ranking.exhaustive).then(|| {
        let better = match ranking.by {
            SearchFunction::Nearest => "a nearer row",
            _ => "a better-ranked row",
        };
        format!(
            "Not exhaustive: the search did not compare every row, so {better} than these may exist"
        )
    });
    (fact, warning)
}

/// `1 row`, `12,480 rows`: a result's row count, as Studio writes every count.
pub fn rows_label(count: i64) -> String {
    studio_ui::plural(usize::try_from(count).unwrap_or(0), "row", "rows")
}

/// What a write the server committed did, read from its answer (constitution III): a
/// mutation's by its commit's `kind`, a statement's by its `outcome` (`ChangeOutput.outcome`,
/// `BranchOutcomeOutput` in the contract). A commit moved its branch only when it is
/// `published`, the rule the session's write log follows too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteEffect {
    /// `branch`'s head moved to `commit`.
    Committed {
        branch: String,
        commit: String,
    },
    /// The write made no commit.
    Unchanged {
        branch: String,
    },
    /// A proposal (`as commit`): held as `commit`, on no branch until `commit publish` puts it
    /// on `target`.
    Proposal {
        target: String,
        commit: String,
    },
    /// An unattached snapshot (`as unattached branch`): read by its id, never published.
    Snapshot {
        commit: String,
    },
    /// A commit of a kind this build does not know: whether `branch` moved is not known.
    UnknownKind {
        branch: String,
        commit: String,
    },
    /// `branch create`: `name` starts at `from`'s commit `at`.
    BranchCreated {
        name: String,
        from: String,
        at: String,
    },
    BranchDeleted {
        name: String,
    },
    /// `branch merge`: `commit` is `target`'s new head, none when it already had `source`.
    Merged {
        source: String,
        target: String,
        outcome: BranchMergeOutcome,
        commit: Option<String>,
    },
    /// `commit publish`: the proposal is `commit` on `branch` now.
    Published {
        branch: String,
        commit: Option<String>,
    },
    /// `commit drop`: the proposal `commit` is gone.
    Dropped {
        commit: String,
    },
    /// A statement's outcome of a `kind` this build does not know.
    Statement {
        kind: String,
        branch: String,
    },
}

impl WriteEffect {
    pub fn of(output: &ChangeOutput) -> Self {
        let field = |key: &str| {
            output
                .outcome
                .as_ref()
                .and_then(|outcome| outcome.get(key))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let branch = output.branch.clone();
        let kind = field("kind");
        // Neither publishes a commit.
        match kind.as_deref() {
            Some("created") => {
                return WriteEffect::BranchCreated {
                    name: field("name").unwrap_or(branch),
                    from: field("from").unwrap_or_default(),
                    at: field("from_commit_id").unwrap_or_default(),
                };
            }
            Some("deleted") => {
                return WriteEffect::BranchDeleted {
                    name: field("name").unwrap_or(branch),
                };
            }
            Some("dropped") => {
                return WriteEffect::Dropped {
                    commit: field("graph_commit_id").unwrap_or_default(),
                };
            }
            _ => {}
        }
        // A merge or a mutation `as commit` holds its result as a proposal, and a mutation
        // `as unattached branch` as a snapshot: no branch moved.
        if let Some(commit) = &output.commit {
            let id = commit.graph_commit_id.clone();
            match commit.kind {
                CommitKind::Published => {}
                CommitKind::Unpublished => {
                    return WriteEffect::Proposal {
                        target: branch,
                        commit: id,
                    };
                }
                CommitKind::Unattached => return WriteEffect::Snapshot { commit: id },
                CommitKind::Other => {
                    return WriteEffect::UnknownKind { branch, commit: id };
                }
            }
        }
        let published = output.commit.as_ref().map(|c| c.graph_commit_id.clone());
        match kind {
            Some(kind) if kind == "merged" => WriteEffect::Merged {
                source: field("source").unwrap_or_default(),
                target: field("target").unwrap_or(branch),
                outcome: output
                    .outcome
                    .as_ref()
                    .and_then(|outcome| outcome.get("merge"))
                    .and_then(|merge| serde_json::from_value(merge.clone()).ok())
                    .unwrap_or(BranchMergeOutcome::Other),
                commit: published,
            },
            Some(kind) if kind == "published" => WriteEffect::Published {
                branch,
                commit: published,
            },
            Some(kind) => WriteEffect::Statement { kind, branch },
            None => match published {
                Some(commit) => WriteEffect::Committed { branch, commit },
                None => WriteEffect::Unchanged { branch },
            },
        }
    }

    /// The outcome's title.
    pub fn title(&self) -> String {
        match self {
            WriteEffect::Committed { branch, .. } => format!("Committed to {branch}"),
            WriteEffect::Unchanged { branch } => format!("Nothing changed on {branch}"),
            WriteEffect::Proposal { commit, .. } => format!(
                "Held as commit {}, not on any branch yet",
                short_commit_id(commit)
            ),
            WriteEffect::Snapshot { commit } => format!(
                "Saved as snapshot {}, on no branch",
                short_commit_id(commit)
            ),
            WriteEffect::UnknownKind { commit, .. } => format!(
                "Wrote commit {}, of a kind Studio does not know",
                short_commit_id(commit)
            ),
            WriteEffect::BranchCreated { name, at, .. } => {
                format!("Created branch {name} at commit {}", short_commit_id(at))
            }
            WriteEffect::BranchDeleted { name } => format!("Deleted branch {name}"),
            WriteEffect::Merged {
                source,
                target,
                outcome: BranchMergeOutcome::AlreadyUpToDate,
                ..
            } => format!("{target} already has {source}; nothing changed"),
            WriteEffect::Merged {
                source,
                target,
                outcome: BranchMergeOutcome::FastForward,
                ..
            } => format!("Merged {source} into {target} by fast-forward"),
            WriteEffect::Merged { source, target, .. } => {
                format!("Merged {source} into {target}")
            }
            WriteEffect::Published {
                branch,
                commit: Some(commit),
            } => format!("Published commit {} to {branch}", short_commit_id(commit)),
            WriteEffect::Published { branch, .. } => format!("Published to {branch}"),
            WriteEffect::Dropped { commit } => {
                format!("Dropped commit {}", short_commit_id(commit))
            }
            WriteEffect::Statement { kind, branch } => {
                format!("Ran on {branch}, with an outcome Studio does not know ({kind})")
            }
        }
    }

    /// What to do next, when there is something to say.
    pub fn detail(&self) -> Option<String> {
        match self {
            WriteEffect::Proposal { target, commit } => Some(format!(
                "Nothing moved on {target}. `commit publish \"{commit}\"` puts it there; \
                 `commit drop \"{commit}\"` drops it."
            )),
            WriteEffect::Snapshot { .. } => {
                Some("Nothing moved on any branch. Read it by its id; it never publishes.".into())
            }
            WriteEffect::UnknownKind { branch, .. } | WriteEffect::Statement { branch, .. } => {
                Some(format!("Check {branch}'s history to see what changed."))
            }
            _ => None,
        }
    }

    /// A run line's few words: `nodes` and `edges` are a mutation's counts.
    pub fn note(&self, nodes: i64, edges: i64) -> String {
        match self {
            WriteEffect::Committed { .. } => format!(
                "Committed · {}, {}",
                studio_ui::plural(nodes.max(0) as usize, "node", "nodes"),
                studio_ui::plural(edges.max(0) as usize, "edge", "edges")
            ),
            WriteEffect::Unchanged { .. } => "Nothing changed".into(),
            WriteEffect::Proposal { commit, .. } => {
                format!("Held as commit {}", short_commit_id(commit))
            }
            WriteEffect::Snapshot { commit } => format!("Snapshot {}", short_commit_id(commit)),
            WriteEffect::UnknownKind { commit, .. } => {
                format!("Wrote commit {}", short_commit_id(commit))
            }
            other => other.title(),
        }
    }

    /// The commit the outcome names, and what it is, for its fact's tooltip.
    pub fn commit(&self) -> Option<(&str, &'static str)> {
        match self {
            WriteEffect::Committed { commit, .. }
            | WriteEffect::Merged {
                commit: Some(commit),
                ..
            }
            | WriteEffect::Published {
                commit: Some(commit),
                ..
            } => Some((commit, "Graph commit")),
            WriteEffect::Proposal { commit, .. } => Some((commit, "Unpublished commit")),
            WriteEffect::Snapshot { commit } => Some((commit, "Unattached snapshot")),
            WriteEffect::UnknownKind { commit, .. } => Some((commit, "Commit")),
            WriteEffect::BranchCreated { at, .. } if !at.is_empty() => {
                Some((at, "The branch starts at graph commit"))
            }
            WriteEffect::Dropped { commit } if !commit.is_empty() => {
                Some((commit, "Dropped commit"))
            }
            _ => None,
        }
    }
}

/// The `branch diff` statement of `source` (after its settings prefix) continued at the page
/// `token` names, as the server's `page.next_page_token` asks: its `after page` clause given
/// `token`, or one put before its `limit`, else at its end. `None` for any other statement.
pub fn diff_page_text(source: &str, token: &str) -> Option<String> {
    let tokens = diff_tokens(source)?;
    let word = |i: usize| tokens.get(i).map(|t| &source[t.range.clone()]);
    let quoted = format!("\"{}\"", token.replace('\\', "\\\\").replace('"', "\\\""));
    let mut text = source.to_owned();
    if let Some(after) =
        (0..tokens.len()).find(|&i| word(i) == Some("after") && word(i + 1) == Some("page"))
    {
        let string = tokens
            .get(after + 2)
            .filter(|t| t.kind == TokenKind::String)?;
        text.replace_range(string.range.clone(), &quoted);
    } else if let Some(limit) = tokens.iter().find(|t| &source[t.range.clone()] == "limit") {
        text.insert_str(limit.range.start, &format!("after page {quoted} "));
    } else {
        let end = tokens.last()?.range.end;
        text.insert_str(end, &format!(" after page {quoted}"));
    }
    Some(text)
}

/// Whether `source` is a `branch diff` statement, which the server answers a page at a time.
pub fn is_branch_diff(source: &str) -> bool {
    diff_tokens(source).is_some()
}

/// The words of the `branch diff` statement `source` holds after its settings prefix, or
/// `None` when it holds another.
fn diff_tokens(source: &str) -> Option<Vec<gq_language::Token>> {
    let tokens = gq_language::tokenize(source);
    let prefix = gq_language::outline_of(source, &tokens).prefix.end;
    let tokens: Vec<gq_language::Token> = tokens
        .into_iter()
        .filter(|t| t.range.start >= prefix && t.kind != TokenKind::Comment)
        .collect();
    let word = |i: usize| tokens.get(i).map(|t| &source[t.range.clone()]);
    (word(0) == Some("branch") && word(1) == Some("diff")).then_some(tokens)
}

/// Where the text sent to the server came from, so a position the server reports can be
/// mapped back into the editor's text as it was sent: the settings prefix is copied as is,
/// then `inserted` bytes the editor added (`explain `), then the declaration that starts at
/// `start` in the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SourceMap {
    pub prefix_len: usize,
    pub inserted: usize,
    pub start: usize,
}

impl SourceMap {
    pub fn editor_offset(self, sent: usize) -> usize {
        if sent < self.prefix_len {
            sent
        } else {
            self.start + sent.saturating_sub(self.prefix_len + self.inserted)
        }
    }

    /// A byte range of the text sent, as a range of the editor's text: both ends in the
    /// settings prefix, where it is the same range, or both in the declaration. One that
    /// reaches into what the editor added (`explain `), or across it, has no place in the
    /// editor's text. A prefix range that ends at the prefix's end ends there in the editor
    /// too, not at the declaration, which other text in the editor may come between.
    pub fn editor_range(self, sent: std::ops::Range<usize>) -> Option<std::ops::Range<usize>> {
        let declaration = self.prefix_len + self.inserted;
        if sent.end <= self.prefix_len {
            Some(sent)
        } else if sent.start >= declaration {
            Some(self.editor_offset(sent.start)..self.editor_offset(sent.end))
        } else {
            None
        }
    }
}

/// The diagnostics contract of a refused query, `DiagnosticOutput` in the server's contract
/// 0.14: a stable code (`Q…` parse, `T…` typecheck); where the failure is, as a source position
/// or, after parsing, the stage and the expression; what was expected or violated; one concrete
/// fix, absent when `expected` names the decision; and the edits that make it. `graph_client`
/// keeps it untyped (`ErrorOutput.diagnostic`), so it is read here, field by field.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DiagnosticOutput {
    code: String,
    expected: String,
    /// `position.byte`: where in the text sent.
    byte: Option<usize>,
    stage: Option<String>,
    expression: Option<String>,
    fix: Option<String>,
    suggestion: Option<SuggestionOutput>,
}

/// Non-overlapping edits against the text sent, and whether they apply as they are
/// (`applicability` `machine_applicable`) or want a look first (`needs_review`, or a kind a
/// later server adds).
#[derive(Debug, Clone, PartialEq, Eq)]
struct SuggestionOutput {
    machine_applicable: bool,
    edits: Vec<TextEditOutput>,
}

/// A UTF-8 byte range of the text sent, its end excluded, and what replaces it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TextEditOutput {
    start: usize,
    end: usize,
    replacement: String,
}

impl DiagnosticOutput {
    /// `None` when a required field (`code`, `expected`, a suggestion's `applicability` and
    /// `edits`, an edit's `start`, `end` and `replacement`) is missing or of another type.
    fn read(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        let suggestion = match value.get("suggestion") {
            None | Some(Value::Null) => None,
            Some(suggestion) => Some(SuggestionOutput {
                machine_applicable: suggestion.get("applicability")?.as_str()?
                    == "machine_applicable",
                edits: suggestion
                    .get("edits")?
                    .as_array()?
                    .iter()
                    .map(|edit| {
                        Some(TextEditOutput {
                            start: usize::try_from(edit.get("start")?.as_u64()?).ok()?,
                            end: usize::try_from(edit.get("end")?.as_u64()?).ok()?,
                            replacement: edit.get("replacement")?.as_str()?.to_owned(),
                        })
                    })
                    .collect::<Option<Vec<_>>>()?,
            }),
        };
        Some(Self {
            code: text("code")?,
            expected: text("expected")?,
            byte: value
                .get("position")
                .and_then(|position| position.get("byte"))
                .and_then(Value::as_u64)
                .and_then(|byte| usize::try_from(byte).ok()),
            stage: text("stage"),
            expression: text("expression"),
            fix: text("fix"),
            suggestion,
        })
    }
}

/// A problem the server reported, its position and edits already mapped into the editor's
/// text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerDiagnostic {
    pub code: String,
    pub message: String,
    pub byte: Option<usize>,
    /// The one concrete fix the server names, absent when the message names the decision.
    pub fix: Option<String>,
    /// The stage that found a problem after parsing (`typecheck`), when the server names one.
    pub stage: Option<String>,
    /// The server's suggested edits, in the editor's text as it was sent; empty when it
    /// suggests none, or when one has no place there.
    pub edits: Vec<(std::ops::Range<usize>, String)>,
    /// What the edits do, in words: ``insert `()` ``.
    pub suggestion: Option<String>,
    /// The server says to review the edits before running again.
    pub review: bool,
}

/// Reads an `ErrorOutput.diagnostic` in the contract's shape ([`DiagnosticOutput`]), `sent`
/// being the text the request carried, which its position and edits count in: a failure with
/// no position names the expression it was found in. `None` for a diagnostic in another shape;
/// the refusal's own message still says what went wrong.
pub fn server_diagnostic(value: &Value, sent: &str, map: SourceMap) -> Option<ServerDiagnostic> {
    let diagnostic = DiagnosticOutput::read(value)?;
    let byte = diagnostic.byte.map(|byte| map.editor_offset(byte));
    let message = match diagnostic.expression.filter(|_| byte.is_none()) {
        Some(expression) => format!("{}, in `{expression}`", diagnostic.expected),
        None => diagnostic.expected,
    };
    let (edits, suggestion, review) = match diagnostic.suggestion {
        Some(suggestion) => {
            let in_sent = suggestion.edits.iter().all(|edit| {
                edit.start <= edit.end
                    && sent.get(edit.start..edit.end).is_some()
                    && map.editor_range(edit.start..edit.end).is_some()
            });
            let edits: Vec<(std::ops::Range<usize>, String)> = if in_sent {
                suggestion
                    .edits
                    .iter()
                    .filter_map(|edit| {
                        Some((
                            map.editor_range(edit.start..edit.end)?,
                            edit.replacement.clone(),
                        ))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let said = in_sent.then(|| edits_in_words(sent, &suggestion.edits));
            (
                edits,
                said.filter(|said| !said.is_empty()),
                !suggestion.machine_applicable,
            )
        }
        None => (Vec::new(), None, false),
    };
    Some(ServerDiagnostic {
        code: diagnostic.code,
        message,
        byte,
        fix: diagnostic.fix,
        stage: diagnostic.stage,
        edits,
        suggestion,
        review,
    })
}

/// Suggested edits as a reader takes them: ``insert `()` ``, ``replace `nmae` with `name` ``,
/// ``delete `,` ``, the first two said and a count of the rest.
fn edits_in_words(sent: &str, edits: &[TextEditOutput]) -> String {
    /// The most characters of one side shown.
    const SHOWN: usize = 40;
    let shown = |text: &str| -> String {
        if text.chars().count() > SHOWN {
            format!("{}…", text.chars().take(SHOWN - 1).collect::<String>())
        } else {
            text.to_owned()
        }
    };
    let mut words: Vec<String> = edits
        .iter()
        .take(2)
        .filter_map(|edit| {
            let old = sent.get(edit.start..edit.end)?;
            Some(match (old.is_empty(), edit.replacement.is_empty()) {
                (true, true) => return None,
                (true, false) => format!("insert `{}`", shown(&edit.replacement)),
                (false, true) => format!("delete `{}`", shown(old)),
                (false, false) => {
                    format!(
                        "replace `{}` with `{}`",
                        shown(old),
                        shown(&edit.replacement)
                    )
                }
            })
        })
        .collect();
    if edits.len() > 2 {
        words.push(format!("{} more", edits.len() - 2));
    }
    words.join("; ")
}

#[cfg(test)]
mod tests {
    /// A ranked read names its search, which way it ranks and its score columns, and warns when
    /// the search left rows uncompared.
    #[test]
    fn a_ranked_read_says_how_it_ranked() {
        use graph_client::api::{RankOrder, RankingOutput, SearchFunction};
        let nearest = RankingOutput {
            by: SearchFunction::Nearest,
            order: RankOrder::Ascending,
            exhaustive: false,
            score_columns: vec!["d".into()],
        };
        let (fact, warning) = super::ranking_fact(&nearest);
        assert_eq!(fact, "Ranked by nearest · lowest score first · score in d");
        assert_eq!(
            warning.as_deref(),
            Some(
                "Not exhaustive: the search did not compare every row, so a nearer row than \
                 these may exist"
            )
        );
        let fused = RankingOutput {
            by: SearchFunction::Rrf,
            order: RankOrder::Descending,
            exhaustive: true,
            score_columns: vec![],
        };
        assert_eq!(
            super::ranking_fact(&fused),
            ("Ranked by rrf · highest score first".to_owned(), None)
        );
    }

    use serde_json::json;
    use studio_ui::value_text;

    use super::*;

    /// A header that leads with a kind icon is as wider as the icon and its gap
    /// (`ds::HEADER_ICON_WIDTH`), whether the table is empty and typed (`header_width`) or holds
    /// rows (`column_width`), so the title is not cut by what the icon takes. The bounds every
    /// column keeps still hold, and a long name still gives way at the maximum.
    #[test]
    fn a_header_reserves_the_room_of_its_icon() {
        let icon = studio_ui::ds::HEADER_ICON_WIDTH;
        let with = header_width("priority", Some("Int?"), true);
        let without = header_width("priority", Some("Int?"), false);
        assert!((with - without - icon).abs() < 0.001);
        // Typed and empty, then populated with the same header: one width.
        let column = ResultColumn {
            name: "priority".into(),
            column: "priority".into(),
            kind: "Int".into(),
            nullable: true,
            node_type: None,
        };
        let typed = ResultTable::new(
            vec!["priority".into()],
            json!([{"priority": 3}]),
            Some(&[column]),
        );
        assert_eq!(typed.column_icon(0), Some(IconName::Hash));
        assert_eq!(typed.column_width(0), with);
        // A short name stays at the minimum, a long one at the maximum, icon or not.
        assert_eq!(header_width("a", None, true), MIN_WIDTH);
        let long = "x".repeat(80);
        assert_eq!(header_width(&long, Some("String"), true), MAX_WIDTH);
        let table = ResultTable::new(vec![long.clone()], json!([{ long.clone(): "v" }]), None);
        assert_eq!(table.column_width(0), MAX_WIDTH);
        // The column's own title fits whenever the width is not capped: the name, the icon, the
        // gap and both insets.
        let natural = header_width("owner_name", None, true);
        assert!(natural >= 10. * CHAR + icon + PADDING);
    }

    /// Icons and right alignment come from one pass at the table's making, which reads no more
    /// rows than it takes for every column to show a value, so drawing a frame scans nothing.
    #[test]
    fn icons_and_alignment_are_observed_once_with_the_table() {
        let table = ResultTable::new(
            vec!["n".into(), "gap".into(), "late".into()],
            json!([
                {"n": 1, "gap": null, "late": null},
                {"n": 2, "gap": null, "late": "x"},
                {"n": 3, "gap": null, "late": "y"},
            ]),
            None,
        );
        assert_eq!(table.numeric, [true, false, false]);
        assert_eq!(
            table.icons,
            [Some(IconName::Hash), None, Some(IconName::CaseSensitive)]
        );
        // Reading the icon later is a lookup.
        assert_eq!(table.column_icon(2), table.icons[2]);
    }

    /// A result column's header shows the icon the type table shows for a property of the
    /// same kind (spec 062): the two tables are one design, so the mapping may not drift.
    #[test]
    fn a_result_columns_icon_is_its_propertys_icon() {
        use gq_language::{Property, ScalarKind};
        for (label, kind) in [
            ("String", ScalarKind::Text),
            ("Bool?", ScalarKind::Bool),
            ("Int", ScalarKind::Integer),
            ("BigInt?", ScalarKind::Integer),
            ("Float", ScalarKind::Float),
            ("Date", ScalarKind::Date),
            ("DateTime?", ScalarKind::DateTime),
            ("Blob", ScalarKind::Blob),
            ("Vector(3)", ScalarKind::Vector),
        ] {
            let property = Property {
                name: "p".into(),
                kind,
                base_type: label.into(),
                nullable: label.ends_with('?'),
                list: false,
                enum_values: None,
                is_key: false,
                full_text: false,
            };
            assert_eq!(
                kind_icon(label, false),
                Some(studio_workspace::property_icon(&property)),
                "{label}"
            );
        }
        // A list is shown by its items' kind, as a list property is; a whole node has none.
        assert_eq!(kind_icon("[Date]", false), Some(IconName::Clock));
        assert_eq!(kind_icon("Person", true), None);
        assert_eq!(kind_icon("Object", false), None);
    }

    /// Without the compiler's type, the icon comes from the first value the answer holds:
    /// a number, a truth value or text. A column of nulls, lists or objects shows none, and
    /// nothing is read from a column's name.
    #[test]
    fn a_column_without_a_type_is_iconed_by_its_first_value() {
        let table = ResultTable::new(
            vec![
                "priority".into(),
                "done".into(),
                "title".into(),
                "empty".into(),
                "tags".into(),
            ],
            json!([
                {"priority": null, "done": true, "title": "a", "tags": ["x"]},
                {"priority": 3, "done": false, "title": "b", "tags": ["y"]},
            ]),
            None,
        );
        let icons: Vec<_> = (0..5).map(|i| table.column_icon(i)).collect();
        assert_eq!(
            icons,
            [
                Some(IconName::Hash),
                Some(IconName::Check),
                Some(IconName::CaseSensitive),
                None,
                None
            ]
        );
    }

    /// The compiler's type wins over what the first value looks like.
    #[test]
    fn a_known_type_gives_the_icon_before_the_values_do() {
        let int = ResultColumn {
            name: "d".into(),
            column: "d".into(),
            kind: "Date".into(),
            nullable: true,
            node_type: None,
        };
        let table = ResultTable::new(vec!["d".into()], json!([{"d": "2026-01-02"}]), Some(&[int]));
        assert_eq!(table.column_icon(0), Some(IconName::Clock));
    }

    /// A column the compiler described, named `column` in the server's answer.
    fn column(column: &str, kind: &str, nullable: bool) -> ResultColumn {
        ResultColumn {
            name: column.rsplit('.').next().unwrap_or(column).into(),
            column: column.into(),
            kind: kind.into(),
            nullable,
            node_type: None,
        }
    }

    #[test]
    fn node_columns_become_a_graph_of_distinct_nodes_linked_by_row() {
        let schema = SchemaModel::parse(include_str!("../../../dev/cluster/knowledge.pg")).unwrap();
        let mut person = column("p", "Object", false);
        person.node_type = Some("Person".into());
        let mut company = column("c", "Object", false);
        company.node_type = Some("Company".into());
        let rows = serde_json::json!([
            {"p": {"@id": "p1", "name": "Ada"}, "c": {"@id": "c1", "name": "Acme"}},
            {"p": {"@id": "p2", "name": "Bob"}, "c": {"@id": "c1", "name": "Acme"}},
            {"p": {"@id": "p1", "name": "Ada"}, "c": {"@id": "c1", "name": "Acme"}}
        ]);
        let table = ResultTable::new(vec!["p".into(), "c".into()], rows, Some(&[person, company]));
        let (nodes, links) = table
            .graph(&schema, &BTreeMap::new(), &BTreeMap::new())
            .unwrap();
        let ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["p1", "c1", "p2"]);
        assert_eq!(nodes[0].label.as_deref(), Some("Ada"));
        assert_eq!(links, [(0, 1), (2, 1)]);
        let plain = ResultTable::new(vec!["n".into()], serde_json::json!([{"n": 1}]), None);
        assert!(
            plain
                .graph(&schema, &BTreeMap::new(), &BTreeMap::new())
                .is_none()
        );
    }

    /// The nodes of a stored read are named by the columns the person linked, never by what a
    /// column or a value looks like (spec 061): a key column, aliased or not, holds nodes of the
    /// type it was linked to; a key that comes again is the node already there; an empty or
    /// missing key is no node; the same columns unlinked name none.
    #[test]
    fn linked_key_columns_name_the_nodes_of_a_result() {
        let schema = SchemaModel::parse(include_str!("../../../dev/cluster/knowledge.pg")).unwrap();
        let rows = serde_json::json!([
            {"person": "ada", "firm": "acme", "n": 1},
            {"person": "bob", "firm": "acme", "n": 2},
            {"person": "ada", "firm": "acme", "n": 3},
            {"person": "", "firm": null, "n": 4},
            {"person": "cy", "n": 5}
        ]);
        let table = ResultTable::new(
            vec!["person".into(), "firm".into(), "n".into()],
            rows,
            Some(&[
                column("person", "String", false),
                column("firm", "String", true),
                column("n", "I32", false),
            ]),
        );
        // Nothing linked: no column holds a node, whatever it is called.
        assert!(
            table
                .graph(&schema, &BTreeMap::new(), &BTreeMap::new())
                .is_none()
        );
        assert!(!table.has_node_columns(&BTreeMap::new()));
        let linked = BTreeMap::from([(0, "Person".to_owned()), (1, "Company".to_owned())]);
        let (nodes, links) = table.graph(&schema, &linked, &BTreeMap::new()).unwrap();
        let named: Vec<(&str, &str)> = nodes
            .iter()
            .map(|n| (n.type_name.as_str(), n.id.as_str()))
            .collect();
        assert_eq!(
            named,
            [
                ("Person", "ada"),
                ("Company", "acme"),
                ("Person", "bob"),
                ("Person", "cy")
            ],
            "each once, in the order the rows first name them; empty and missing keys are none"
        );
        // Those that share a row are joined, once however many rows say so.
        assert_eq!(links, [(0, 1), (2, 1)]);
        // The row's node: the cell's own, else the row's first.
        assert_eq!(
            table.node_of_row(1, Some(1), &linked).map(|n| n.id),
            Some("acme".into())
        );
        assert_eq!(
            table.node_of_row(1, Some(2), &linked).map(|n| n.id),
            Some("bob".into())
        );
        assert_eq!(
            table.node_of_row(3, None, &linked),
            None,
            "a row with no key"
        );
        // Going back to the table finds where a node stands.
        let cy = NodeId {
            type_name: "Person".into(),
            id: "cy".into(),
        };
        assert_eq!(table.find_node(&cy, &linked), Some((4, 0)));
        let missing = NodeId {
            type_name: "Person".into(),
            id: "zed".into(),
        };
        assert_eq!(table.find_node(&missing, &linked), None);
    }

    /// A linked key is named by the display column the person chose for it, from the rows the
    /// result already holds (spec 061): the first non-empty text of the node's first row; the
    /// key itself when there is none, or the text is the key. A whole node keeps its own name,
    /// which a display column does not replace. Nothing is read, and no column is chosen by its
    /// name.
    #[test]
    fn a_chosen_column_names_a_linked_key_and_the_key_is_the_fallback() {
        let schema = SchemaModel::parse(include_str!("../../../dev/cluster/knowledge.pg")).unwrap();
        let mut whole = column("w", "Object", false);
        whole.node_type = Some("Person".into());
        let rows = serde_json::json!([
            {"k": "t-1", "title": "Fix the timeout", "w": {"@id": "ada", "name": "Ada"}},
            {"k": "t-2", "title": "", "w": {"@id": "ada", "name": "Ada"}},
            {"k": "t-3", "title": "t-3", "w": {"@id": "bob", "name": "Bob"}},
            {"k": "t-1", "title": "A later name", "w": {"@id": "ada", "name": "Ada"}},
            {"k": "t-4", "w": {"@id": "cy", "name": "Cy"}}
        ]);
        let table = ResultTable::new(
            vec!["k".into(), "title".into(), "w".into()],
            rows,
            Some(&[
                column("k", "String", false),
                column("title", "String", true),
                whole,
            ]),
        );
        let linked = BTreeMap::from([(0, "Company".to_owned())]);
        // Chosen: column 1 names the nodes of column 0 (a Company here is only a type name).
        let (nodes, _) = table
            .graph(&schema, &linked, &BTreeMap::from([(0, 1)]))
            .unwrap();
        let label = |id: &str| nodes.iter().find(|n| n.id == id).unwrap().label.clone();
        assert_eq!(
            label("t-1").as_deref(),
            Some("Fix the timeout"),
            "the first row names it"
        );
        assert_eq!(
            label("t-2"),
            None,
            "an empty text is no name: the key shows"
        );
        assert_eq!(label("t-3"), None, "a text that is the key adds nothing");
        assert_eq!(label("t-4"), None, "a missing cell is none");
        assert_eq!(
            label("ada").as_deref(),
            Some("Ada"),
            "a whole node's own name stays"
        );
        // Not chosen: every linked key shows as itself.
        let (plain, _) = table.graph(&schema, &linked, &BTreeMap::new()).unwrap();
        assert!(
            plain
                .iter()
                .filter(|n| n.type_name == "Company")
                .all(|n| n.label.is_none())
        );
    }

    /// A column that returns whole nodes holds them by the compiler's type, and a link does not
    /// override it: the same node reached by a linked key and by a whole-node column is one.
    #[test]
    fn a_whole_node_column_and_a_linked_key_are_one_node() {
        let schema = SchemaModel::parse(include_str!("../../../dev/cluster/knowledge.pg")).unwrap();
        let mut whole = column("p", "Object", false);
        whole.node_type = Some("Person".into());
        let rows = serde_json::json!([{"p": {"@id": "ada", "name": "Ada"}, "key": "ada"}]);
        let table = ResultTable::new(
            vec!["p".into(), "key".into()],
            rows,
            Some(&[whole, column("key", "String", false)]),
        );
        let linked = BTreeMap::from([(1, "Person".to_owned())]);
        let (nodes, links) = table.graph(&schema, &linked, &BTreeMap::new()).unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(
            nodes[0].label.as_deref(),
            Some("Ada"),
            "the whole node names it"
        );
        assert!(links.is_empty());
    }

    /// The compiler names a column as the server does (`gq_language::check`), so types are
    /// matched by name: a column it did not describe has none, wherever it stands.
    #[test]
    fn tables_fill_missing_cells_and_take_types_by_name() {
        let rows = json!([{"p.name": "Ada", "p.born": "1984-04-14"}, {"p.name": "Alan"}]);
        let expected = [
            column("p.born", "Date", true),
            column("p.name", "String", false),
        ];
        let table = ResultTable::new(
            vec!["p.name".into(), "p.born".into()],
            rows.clone(),
            Some(&expected),
        );
        assert_eq!(table.rows[1], vec![json!("Alan"), Value::Null]);
        assert_eq!(table.types, [Some("String".into()), Some("Date?".into())]);
        let table = ResultTable::new(
            vec!["p.name".into(), "p.title".into()],
            rows,
            Some(&expected),
        );
        assert_eq!(table.types, [Some("String".into()), None]);
        assert!(table.row_json(0).unwrap().contains("\"p.name\": \"Ada\""));
        assert!(table.row_json(5).is_none());
        // A column named twice shows its cell twice.
        let twice = ResultTable::new(vec!["a".into(), "a".into()], json!([{"a": 1}]), None);
        assert_eq!(twice.rows, [vec![json!(1), json!(1)]]);
    }

    #[test]
    fn column_widths_follow_content_within_bounds() {
        let rows = json!([{"a": "x", "b": "a very long value that goes on and on and on and on and on and on"}]);
        let table = ResultTable::new(vec!["a".into(), "b".into()], rows, None);
        assert_eq!(table.column_width(0), 72.);
        assert_eq!(table.column_width(1), 360.);
        // A narrow value under a title and its type: the header sets the width, so the title is
        // never cut.
        let mut counted = ResultTable::new(vec!["friends".into()], json!([{"friends": 1}]), None);
        counted.types = vec![Some("BigInt?".into())];
        assert!(
            counted.column_width(0)
                >= 7. * 7.5 + studio_ui::ds::HEADER_ICON_WIDTH + 6. + 7. * 6.6 + 24.
        );
    }

    #[test]
    fn copied_cells_are_plain_text() {
        assert_eq!(value_text(&json!("Ada")), "Ada");
        assert_eq!(value_text(&json!(["a", "b"])), "[\"a\",\"b\"]");
        assert_eq!(value_text(&Value::Null), "");
        assert_eq!(value_text(&json!(4)), "4");
    }

    #[test]
    fn plans_become_an_indented_list_under_tree_headers() {
        let rows = json!([
            {"tree": "logical", "depth": 0, "node": "Limit", "detail": "{\"rows\":3,\"resume\":null}"},
            {"tree": "logical", "depth": 1, "node": "TableScan", "detail": "{\"binding\":\"p\",\"table\":\"node:Person\",\"id\":4,\"properties\":{\"rows\":1}}"},
            {"tree": "datafusion", "depth": 0, "node": "LimitExec", "detail": "rows=3"},
            {"tree": "plan", "depth": null, "node": "route", "detail": "engine"}
        ]);
        assert!(is_plan(&[
            "tree".into(),
            "depth".into(),
            "node".into(),
            "detail".into()
        ]));
        let items = plan_items(&rows);
        assert_eq!(items[0], PlanItem::Header("Logical plan".into()));
        let facts = |ix: usize| match &items[ix] {
            PlanItem::Operator { facts, .. } => facts.clone(),
            other => panic!("not an operator: {other:?}"),
        };
        let pair = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        // Bookkeeping (`id`, `properties`) is left out.
        assert_eq!(
            facts(2),
            [pair("binding", "p"), pair("table", "node:Person")]
        );
        assert_eq!(items[3], PlanItem::Header("DataFusion plan".into()));
        assert_eq!(facts(4), [pair("", "rows=3")]);
        assert_eq!(items[5], PlanItem::Header("Planner".into()));
        assert_eq!(
            items[6],
            PlanItem::Note {
                name: "route".into(),
                value: "engine".into()
            }
        );
        // A load's plan begins with its logical plan before the optimizer; a tree a later
        // build adds reads as its words.
        let load = json!([
            {"tree": "logical_initial", "depth": 0, "node": "FragmentWrite", "detail": "{}"},
            {"tree": "later_tree", "depth": 0, "node": "Validate", "detail": "{}"}
        ]);
        let headers: Vec<PlanItem> = plan_items(&load)
            .into_iter()
            .filter(|item| matches!(item, PlanItem::Header(_)))
            .collect();
        assert_eq!(
            headers,
            [
                PlanItem::Header("Initial logical plan".into()),
                PlanItem::Header("Later tree".into())
            ]
        );
    }

    fn change(json: Value) -> ChangeOutput {
        serde_json::from_value(json).unwrap()
    }

    fn commit(kind: &str) -> Value {
        json!({"graph_commit_id": "01JCOMMITAAAA", "graph_manifest_version": 3, "created_at": 0, "kind": kind})
    }

    /// Each outcome says what moved, from the commit's kind and the statement's outcome, as
    /// the server answers them (`run_branch_statement`, `run_commit_statement`): only a
    /// published commit moved a branch.
    #[test]
    fn write_effects_say_what_moved() {
        let mutation = |commit: Value| {
            change(
                json!({"branch": "main", "query_name": "add", "affected_nodes": 1, "affected_edges": 0, "commit": commit}),
            )
        };
        let committed = WriteEffect::of(&mutation(commit("published")));
        assert_eq!(committed.title(), "Committed to main");
        assert_eq!(committed.note(1, 0), "Committed · 1 node, 0 edges");
        assert_eq!(committed.note(2, 1), "Committed · 2 nodes, 1 edge");
        assert_eq!(committed.commit(), Some(("01JCOMMITAAAA", "Graph commit")));
        let unchanged = WriteEffect::of(&mutation(Value::Null));
        assert_eq!(unchanged.title(), "Nothing changed on main");
        assert_eq!(unchanged.commit(), None);

        let proposal = WriteEffect::of(&mutation(commit("unpublished")));
        assert_eq!(
            proposal,
            WriteEffect::Proposal {
                target: "main".into(),
                commit: "01JCOMMITAAAA".into()
            }
        );
        let title = proposal.title();
        assert!(title.starts_with("Held as commit ") && title.ends_with(", not on any branch yet"));
        assert!(!title.contains("Committed"), "{title}");
        assert!(
            proposal
                .detail()
                .unwrap()
                .contains("`commit publish \"01JCOMMITAAAA\"`")
        );
        let snapshot = WriteEffect::of(&mutation(commit("unattached")));
        assert!(snapshot.title().starts_with("Saved as snapshot "));
        assert_eq!(
            snapshot.commit(),
            Some(("01JCOMMITAAAA", "Unattached snapshot"))
        );

        let statement = |outcome: Value, commit: Value| {
            change(
                json!({"branch": "feature", "query_name": "branch", "affected_nodes": 0, "affected_edges": 0, "commit": commit, "outcome": outcome}),
            )
        };
        let created = WriteEffect::of(&statement(
            json!({"kind": "created", "from": "main", "name": "feature", "from_commit_id": "01JSTARTAAAA"}),
            Value::Null,
        ));
        assert_eq!(
            created,
            WriteEffect::BranchCreated {
                name: "feature".into(),
                from: "main".into(),
                at: "01JSTARTAAAA".into()
            }
        );
        assert!(
            created
                .title()
                .starts_with("Created branch feature at commit ")
        );
        let deleted = WriteEffect::of(&statement(
            json!({"kind": "deleted", "name": "feature"}),
            Value::Null,
        ));
        assert_eq!(deleted.title(), "Deleted branch feature");
        let dropped = WriteEffect::of(&statement(
            json!({"kind": "dropped", "graph_commit_id": "01JCOMMITAAAA"}),
            Value::Null,
        ));
        assert!(dropped.title().starts_with("Dropped commit "));
        let published = WriteEffect::of(&statement(
            json!({"kind": "published"}),
            commit("published"),
        ));
        assert!(published.title().starts_with("Published commit "));
        assert!(published.title().ends_with(" to feature"));
        let up_to_date = WriteEffect::of(&statement(
            json!({"kind": "merged", "source": "feature", "target": "main", "merge": "already_up_to_date"}),
            Value::Null,
        ));
        assert_eq!(
            up_to_date.title(),
            "main already has feature; nothing changed"
        );
        let merged = WriteEffect::of(&statement(
            json!({"kind": "merged", "source": "feature", "target": "main", "merge": "merged"}),
            commit("published"),
        ));
        assert_eq!(merged.title(), "Merged feature into main");
        // A merge `as commit` is a proposal: main did not move.
        let proposed = WriteEffect::of(&statement(
            json!({"kind": "merged", "source": "feature", "target": "main", "merge": "merged"}),
            commit("unpublished"),
        ));
        assert!(matches!(proposed, WriteEffect::Proposal { .. }));
        let later = WriteEffect::of(&statement(json!({"kind": "renamed"}), Value::Null));
        assert_eq!(
            later,
            WriteEffect::Statement {
                kind: "renamed".into(),
                branch: "feature".into()
            }
        );
    }

    /// A diff's next page is the same statement with the token: its clause's token replaced,
    /// or a clause put before its `limit`, else at its end.
    #[test]
    fn a_diff_continues_at_its_next_page() {
        assert_eq!(
            diff_page_text("branch diff feature into main", "t2").as_deref(),
            Some("branch diff feature into main after page \"t2\"")
        );
        assert_eq!(
            diff_page_text(
                "set x = 1;\n// changes\nbranch diff a to b limit 10\n",
                "t\"2"
            )
            .as_deref(),
            Some("set x = 1;\n// changes\nbranch diff a to b after page \"t\\\"2\" limit 10\n")
        );
        assert_eq!(
            diff_page_text("branch diff a after page \"t1\" limit 10", "t2").as_deref(),
            Some("branch diff a after page \"t2\" limit 10")
        );
        assert_eq!(diff_page_text("branch list", "t2"), None);
        // Each continued text parses as a diff with that token.
        let schema = SchemaModel::parse(include_str!("../../../dev/cluster/knowledge.pg")).unwrap();
        let check = |text: &str| gq_language::check(&schema, text).diagnostics;
        for text in [
            diff_page_text("branch diff feature into main", "t2").unwrap(),
            diff_page_text("branch diff a to b limit 10", "t\"2").unwrap(),
        ] {
            assert_eq!(check(&text), [], "{text}");
        }
    }

    #[test]
    fn details_read_as_facts() {
        let pair = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        assert_eq!(
            detail_facts(
                r#"{"src":"p","dst":"f","edges":{"kind":"named","members":[{"edge_type":"Knows","direction":"out"},{"edge_type":"WorksAt","direction":"in"}]},"min_hops":1,"edge_binding":null,"versions":{"Knows":1}}"#
            ),
            [
                pair("src", "p"),
                pair("dst", "f"),
                pair("edges", "Knows out | WorksAt in"),
                pair("min_hops", "1"),
            ]
        );
        assert_eq!(
            detail_facts(
                r#"{"conjuncts":[{"kind":"gq","text":"$p.age > 3"},{"kind":"gq","text":"$p.name != $f.name"}]}"#
            ),
            [pair("conjuncts", "$p.age > 3 and $p.name != $f.name")]
        );
        assert_eq!(
            detail_facts(
                r#"{"binding":"p","table":"node:Person","version":139,"projection":["__id","name"],"filter":{"kind":"gq","reads":[],"text":"$p.x = 1"}}"#
            ),
            [
                pair("binding", "p"),
                pair("table", "node:Person"),
                pair("projection", "__id, name"),
                pair("filter", "$p.x = 1"),
            ]
        );
        assert_eq!(
            detail_facts(r#"{"rows":5,"bytes":0,"resume":null}"#),
            [pair("rows", "5")]
        );
        assert!(detail_facts("").is_empty());
    }

    #[test]
    fn small_formats() {
        assert_eq!(rows_label(1), "1 row");
        assert_eq!(rows_label(0), "0 rows");
        assert_eq!(rows_label(12_480), "12,480 rows");
    }

    #[test]
    fn server_positions_map_back_into_the_editor() {
        // The editor holds `set x = 1;\n` (11 bytes), a first query at 11..40, and the
        // explained query at 41; the server saw `set x = 1;\nexplain query b…`.
        let map = SourceMap {
            prefix_len: 11,
            inserted: 8,
            start: 41,
        };
        assert_eq!(map.editor_offset(3), 3);
        assert_eq!(map.editor_offset(19), 41);
        assert_eq!(map.editor_offset(25), 47);
        // A range in the prefix that ends at its end, `1;\n`, ends there in the editor too: the
        // first query between the prefix and the explained one is left alone. Before, its end
        // was taken as the declaration's start, so an edit of it replaced the first query.
        assert_eq!(map.editor_range(8..11), Some(8..11));
        assert_eq!(map.editor_range(11..11), Some(11..11));
        assert_eq!(map.editor_range(19..25), Some(41..47));
        assert_eq!(map.editor_range(9..20), None, "across the `explain ` added");
        let sent = "set x = 1;\nexplain query b { match { $p: Person } }";
        let diagnostic = server_diagnostic(
            &json!({"code": "Q001", "position": {"line": 2, "column": 15, "byte": 25}, "expected": "expected return_clause"}),
            sent,
            map,
        )
        .expect("the contract's shape");
        assert_eq!(diagnostic.code, "Q001");
        assert_eq!(diagnostic.message, "expected return_clause");
        assert_eq!(diagnostic.byte, Some(47));
        assert_eq!(diagnostic.fix, None);
        assert!(diagnostic.edits.is_empty() && diagnostic.suggestion.is_none());

        // A failure found after parsing has no position: it names its expression, its stage
        // and the fix.
        let diagnostic = server_diagnostic(
            &json!({"code": "T27", "stage": "typecheck", "expression": "search($p.name, $q)", "expected": "a full-text index on Person.name", "fix": "declare @index(name) on Person"}),
            sent,
            map,
        )
        .expect("the contract's shape");
        assert_eq!(diagnostic.byte, None);
        assert_eq!(
            diagnostic.message,
            "a full-text index on Person.name, in `search($p.name, $q)`"
        );
        assert_eq!(
            diagnostic.fix.as_deref(),
            Some("declare @index(name) on Person")
        );
        assert_eq!(diagnostic.stage.as_deref(), Some("typecheck"));
    }

    /// The contract 0.14 shape is read, its suggested edits moved into the editor's text; the
    /// shape before it (`message`, `detail`, no `expected`) is not a diagnostic of this
    /// contract, and the refusal's own message stands for it.
    #[test]
    fn a_suggested_edit_lands_in_the_editors_text() {
        // The editor holds `// people\n` (10 bytes) and, at 30, `query people { … }`, sent
        // after that prefix alone.
        let map = SourceMap {
            prefix_len: 10,
            inserted: 0,
            start: 30,
        };
        let sent = "// people\nquery people { match { $p: Person } return { $p.name } }";
        let at = sent.find(" {").unwrap();
        let diagnostic = server_diagnostic(
            &json!({
                "code": "Q002",
                "position": {"line": 2, "column": 13, "byte": at},
                "expected": "a parameter list",
                "fix": "add `()` after the query's name",
                "suggestion": {"applicability": "machine_applicable",
                               "edits": [{"start": at, "end": at, "replacement": "()"}]},
            }),
            sent,
            map,
        )
        .unwrap();
        let editor_at = 30 + at - 10;
        assert_eq!(diagnostic.edits, [(editor_at..editor_at, "()".to_owned())]);
        assert_eq!(diagnostic.suggestion.as_deref(), Some("insert `()`"));
        assert!(!diagnostic.review);

        // A replacement to review, said as one; an edit of the `explain ` Studio added has no
        // place in the editor, so none of the suggestion is offered.
        let review = |edits: Value, map: SourceMap| {
            server_diagnostic(
                &json!({"code": "T6", "expected": "a property",
                        "suggestion": {"applicability": "needs_review", "edits": edits}}),
                "set x = 1;\nexplain query q() { return { $p.nmae } }",
                map,
            )
            .unwrap()
        };
        let explained = SourceMap {
            prefix_len: 11,
            inserted: 8,
            start: 40,
        };
        let name = "set x = 1;\nexplain query q() { return { $p.nmae } }"
            .find("nmae")
            .unwrap();
        let replaced = review(
            json!([{"start": name, "end": name + 4, "replacement": "name"}]),
            explained,
        );
        assert!(replaced.review);
        assert_eq!(
            replaced.suggestion.as_deref(),
            Some("replace `nmae` with `name`")
        );
        assert_eq!(replaced.edits[0].0.start, 40 + name - 19);
        let into_explain = review(
            json!([{"start": 11, "end": 19, "replacement": ""}]),
            explained,
        );
        assert!(into_explain.edits.is_empty() && into_explain.suggestion.is_none());
        let past_the_end = review(
            json!([{"start": 500, "end": 501, "replacement": "x"}]),
            explained,
        );
        assert!(past_the_end.edits.is_empty());

        for legacy in [
            json!({"code": "Q001", "message": "expected return_clause"}),
            json!({"message": "x", "detail": "y"}),
            json!({"code": "Q001", "expected": "x", "suggestion": {"edits": []}}),
        ] {
            assert_eq!(server_diagnostic(&legacy, sent, map), None, "{legacy}");
        }
    }
}
