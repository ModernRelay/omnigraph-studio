//! Every query Studio generates, in one place (spec 004, 005).
//!
//! Each builder returns GQ text and its JSON parameters. Values always travel as parameters,
//! never spliced into the text. The tests type-check every builder's output with
//! `omnigraph-compiler` against the dev schema.

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::schema::{
    Direction, EdgeType, NodeType, Property, RelationshipGroup, ScalarKind, SchemaModel,
    traversal_name, traversal_token,
};

/// A generated query: GQ source and the parameters to send with it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuiltQuery {
    pub name: String,
    pub text: String,
    pub params: Map<String, Value>,
    /// What its answer depends on.
    pub depends: Depends,
    /// What its rows also answer at the same commit, read under the same schema.
    pub seeds: Option<Seeds>,
    /// When it has no rows without being read ([`EmptyWithout`]).
    pub empty_without: Option<EmptyWithout>,
}

/// A generated query whose rows all come from one node's edges through one relationship group,
/// matched as [`page_degrees`] matches them: the same node type, the node by id and the same
/// traversal, and nothing more narrowing them than a limit. A node with no neighbours through the
/// group at a commit, as `page_degrees` counts under the same schema, has no rows there; the
/// answer then is no rows under `columns`, the names its projection gives.
#[derive(Debug, Clone, PartialEq)]
pub struct EmptyWithout {
    pub type_name: String,
    pub group: RelationshipGroup,
    pub id: String,
    pub columns: Vec<String>,
}

/// What a generated query's rows also answer, at the commit and under the schema they were read
/// at. A claim the builder makes about its own projection: it holds only where the rows are
/// exactly what the other read returns, and says nothing of rows the answer lacks.
#[derive(Debug, Clone, PartialEq)]
pub enum Seeds {
    /// Each row `{"n": {…}}` is a whole node of the type, as [`node_by_id`] returns it.
    Nodes { type_name: String },
    /// Each row `{"id", "n"}` is how many neighbours a node of `ids` has through the group, as
    /// [`page_degrees`] counts; a node of `ids` without a row has none.
    Degrees {
        type_name: String,
        group: RelationshipGroup,
        ids: Vec<String>,
    },
}

/// What a generated query's answer depends on, so that an answer read at one commit stands for
/// a later commit of the branch whose changes left all of it alone (spec 015, carry-forward).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum Depends {
    /// Not described: the answer is read again at every commit.
    #[default]
    Unknown,
    /// Any entity of these node and edge types.
    Types {
        nodes: Vec<String>,
        edges: Vec<String>,
    },
    /// One node.
    Node { type_name: String, id: String },
    /// The edges of `edge` at any of `nodes`, and the nodes the answer lists: a node type and
    /// the answer column holding their ids.
    EdgesAt {
        edge: String,
        nodes: Vec<String>,
        listed: Option<(String, String)>,
    },
}

impl Depends {
    /// A relationship's neighbours read by what they hold (a search, a value, a grouping): any
    /// edge of the type and any node at its other end, and for a grouping by the neighbours'
    /// own relationship that edge type and its ends too.
    fn neighbours_by_value(
        schema: &SchemaModel,
        group: &RelationshipGroup,
        by: Option<&GroupBy>,
    ) -> Self {
        let mut nodes = vec![group.other_type.clone()];
        let mut edges = vec![group.edge.clone()];
        if let Some(by) = by.filter(|by| by.on == GroupOn::Relationship)
            && let Some((_, edge)) = parse_relationship_key(&by.property)
            && let Some(edge) = schema.edge(edge)
        {
            edges.push(edge.name.clone());
            nodes.extend([edge.from.clone(), edge.to.clone()]);
        }
        Self::Types { nodes, edges }
    }

    /// [`Depends::neighbours_by_value`] with the neighbours filtered too (spec 005, "Filtering
    /// a relationship's neighbours"): what the filters reach through the neighbours'
    /// relationships as well.
    fn neighbours_narrowed(
        schema: &SchemaModel,
        group: &RelationshipGroup,
        by: Option<&GroupBy>,
        filters: &[Filter],
    ) -> Self {
        let mut depends = Self::neighbours_by_value(schema, group, by);
        if let (
            Self::Types { nodes, edges },
            Self::Types {
                nodes: more_nodes,
                edges: more_edges,
            },
        ) = (
            &mut depends,
            Self::rows_of(schema, &group.other_type, false, filters),
        ) {
            nodes.extend(more_nodes);
            edges.extend(more_edges);
        }
        depends
    }

    /// A page or count of `type_name` rows: the type, and the types its filters reach through
    /// relationships, with both ends of each edge they name.
    fn rows_of(schema: &SchemaModel, type_name: &str, is_edge: bool, filters: &[Filter]) -> Self {
        let (mut nodes, mut edges) = (Vec::new(), Vec::new());
        if is_edge {
            edges.push(type_name.to_owned());
        } else {
            nodes.push(type_name.to_owned());
        }
        for filter in filters {
            if filter.op == FilterOp::Where {
                for name in group_edges(filter) {
                    if let Some(edge) = schema.edge(&name) {
                        edges.push(edge.name.clone());
                        nodes.extend([edge.from.clone(), edge.to.clone()]);
                    }
                }
                continue;
            }
            let edge = if filter.op.is_relationship() {
                parse_relationship_key(&filter.property).map(|(_, edge)| edge)
            } else {
                match parse_group_key(&filter.property) {
                    GroupKey::NeighbourProperty { edge, .. } => Some(edge),
                    GroupKey::EndpointProperty { .. } => Some(type_name),
                    _ => None,
                }
            };
            let Some(edge) = edge.and_then(|edge| schema.edge(edge)) else {
                continue;
            };
            edges.push(edge.name.clone());
            nodes.extend([edge.from.clone(), edge.to.clone()]);
        }
        Self::Types { nodes, edges }
    }

    /// [`Depends::rows_of`] for rows counted by `key`: a property of their own, or what a
    /// relationship key, a neighbour's property or an edge's end reaches too.
    fn rows_counted_by(
        schema: &SchemaModel,
        type_name: &str,
        is_edge: bool,
        filters: &[Filter],
        key: &str,
    ) -> Self {
        let Self::Types {
            mut nodes,
            mut edges,
        } = Self::rows_of(schema, type_name, is_edge, filters)
        else {
            return Self::Unknown;
        };
        let edge = match parse_relationship_key(key) {
            Some((_, edge)) => Some(edge),
            None => match parse_group_key(key) {
                GroupKey::NeighbourProperty { edge, .. } => Some(edge),
                GroupKey::EndpointProperty { .. } => Some(type_name),
                _ => None,
            },
        };
        if let Some(edge) = edge.and_then(|edge| schema.edge(edge)) {
            edges.push(edge.name.clone());
            nodes.extend([edge.from.clone(), edge.to.clone()]);
        }
        Self::Types { nodes, edges }
    }
}

impl BuiltQuery {
    pub fn params_value(&self) -> Option<Value> {
        if self.params.is_empty() {
            None
        } else {
            Some(Value::Object(self.params.clone()))
        }
    }
}

/// A comparison on one property, or a test on one relationship (spec 004). Studio writes it as
/// its key ([`FilterOp::key`]) everywhere it saves or passes a filter; its serde form, the
/// variant's name, is read only from tabs saved before (spec 055, [`saved_tab_ops_to_keys`]).
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Contains,
    /// `$n.p starts_with $f`.
    StartsWith,
    /// The engine's full-text filter, `search($n.p, $f)`: the words, in any order and form.
    Search,
    /// Membership in a list of values (`$n.p in $f`).
    In,
    IsEmpty,
    IsNotEmpty,
    /// Date presets: on or after the start of today, of this week (Monday), or of the day 30
    /// days ago. The table fills the value with that start each time it reads.
    Today,
    ThisWeek,
    Last30Days,
    /// Relationship tests; the filter's property is a [`relationship_key`].
    HasAny,
    HasNone,
    /// Joined to the node whose id is the value.
    RelatedTo,
    /// A GQ condition written by hand or by a model, on the row's variable (`$n` in a node
    /// table), spliced into the match block in parentheses: `or`, `not`, a count, a further
    /// hop, anything the grammar has and the pills do not. Its key is [`WHERE_FILTER`].
    Expr,
    /// A group (spec 025): the filter's property is a relationship key, its value a [`Group`],
    /// the tests one related record passes and how many related records must pass them.
    Where,
}

/// Rewrites each filter's `op` in a saved tab's `filters` from its variant's name (`"Eq"`) to
/// its key (`"eq"`). Cards and tree tabs saved before Studio wrote every filter by its key
/// (spec 055) hold the name, and restoring them, which alone calls this, reads them by key.
/// An `op` that is neither is left, to be refused as unknown.
pub fn saved_tab_ops_to_keys(filters: &mut Value) {
    let Some(filters) = filters.as_array_mut() else {
        return;
    };
    for filter in filters {
        let Some(op) = filter.get_mut("op") else {
            continue;
        };
        let named = op.as_str().and_then(|name| {
            FilterOp::ALL
                .into_iter()
                .find(|candidate| format!("{candidate:?}") == name)
        });
        if let Some(named) = named {
            *op = Value::String(named.key().to_owned());
        }
    }
}

impl FilterOp {
    /// Every operator, for [`FilterOp::from_key`].
    pub const ALL: [FilterOp; 20] = [
        FilterOp::Eq,
        FilterOp::Ne,
        FilterOp::Lt,
        FilterOp::Le,
        FilterOp::Gt,
        FilterOp::Ge,
        FilterOp::Contains,
        FilterOp::StartsWith,
        FilterOp::Search,
        FilterOp::In,
        FilterOp::IsEmpty,
        FilterOp::IsNotEmpty,
        FilterOp::Today,
        FilterOp::ThisWeek,
        FilterOp::Last30Days,
        FilterOp::HasAny,
        FilterOp::HasNone,
        FilterOp::RelatedTo,
        FilterOp::Expr,
        FilterOp::Where,
    ];

    /// A stable name, for saved views.
    pub fn key(self) -> &'static str {
        match self {
            FilterOp::Eq => "eq",
            FilterOp::Ne => "ne",
            FilterOp::Lt => "lt",
            FilterOp::Le => "le",
            FilterOp::Gt => "gt",
            FilterOp::Ge => "ge",
            FilterOp::Contains => "contains",
            FilterOp::StartsWith => "starts_with",
            FilterOp::Search => "search",
            FilterOp::In => "in",
            FilterOp::IsEmpty => "is_empty",
            FilterOp::IsNotEmpty => "is_not_empty",
            FilterOp::Today => "today",
            FilterOp::ThisWeek => "this_week",
            FilterOp::Last30Days => "last_30_days",
            FilterOp::HasAny => "has_any",
            FilterOp::HasNone => "has_none",
            FilterOp::RelatedTo => "related_to",
            FilterOp::Expr => "expr",
            FilterOp::Where => "where_related",
        }
    }

    pub fn from_key(key: &str) -> Option<FilterOp> {
        Self::ALL.into_iter().find(|op| op.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            FilterOp::Eq => "is",
            FilterOp::Ne => "is not",
            FilterOp::Lt => "less than",
            FilterOp::Le => "at most",
            FilterOp::Gt => "greater than",
            FilterOp::Ge => "at least",
            FilterOp::Contains => "contains",
            FilterOp::StartsWith => "starts with",
            FilterOp::Search => "matches words",
            FilterOp::In => "is one of",
            FilterOp::IsEmpty => "is empty",
            FilterOp::IsNotEmpty => "is not empty",
            FilterOp::Today => "is today",
            FilterOp::ThisWeek => "is this week",
            FilterOp::Last30Days => "is in the last 30 days",
            FilterOp::HasAny => "has any",
            FilterOp::HasNone => "has none",
            FilterOp::RelatedTo => "is related to",
            FilterOp::Expr => "where",
            FilterOp::Where => "where",
        }
    }

    /// Whether the person types a value: presets compute theirs, and emptiness and
    /// relationship presence need none.
    pub fn takes_value(self) -> bool {
        !matches!(
            self,
            FilterOp::IsEmpty
                | FilterOp::IsNotEmpty
                | FilterOp::Today
                | FilterOp::ThisWeek
                | FilterOp::Last30Days
                | FilterOp::HasAny
                | FilterOp::HasNone
                | FilterOp::Where
        )
    }

    pub fn is_date_preset(self) -> bool {
        matches!(
            self,
            FilterOp::Today | FilterOp::ThisWeek | FilterOp::Last30Days
        )
    }

    pub fn is_relationship(self) -> bool {
        matches!(
            self,
            FilterOp::HasAny | FilterOp::HasNone | FilterOp::RelatedTo
        )
    }

    /// The tests a relationship supports, in menu order.
    pub fn for_relationship() -> Vec<FilterOp> {
        vec![FilterOp::HasAny, FilterOp::HasNone, FilterOp::RelatedTo]
    }

    /// The comparisons a property supports, in menu order. Lists take membership only (the
    /// engine refuses list equality); `is empty` needs a nullable property.
    pub fn for_property(property: &Property) -> Vec<FilterOp> {
        let mut ops = if property.list {
            vec![FilterOp::Contains]
        } else {
            match property.kind {
                ScalarKind::Text if property.enum_values.is_none() => {
                    let mut ops = vec![
                        FilterOp::Eq,
                        FilterOp::Ne,
                        FilterOp::Contains,
                        FilterOp::StartsWith,
                    ];
                    // `search` needs the property's full-text index (the compiler's T27).
                    if property.full_text {
                        ops.push(FilterOp::Search);
                    }
                    ops.push(FilterOp::In);
                    ops
                }
                ScalarKind::Text => vec![FilterOp::Eq, FilterOp::Ne, FilterOp::In],
                ScalarKind::Bool => vec![FilterOp::Eq, FilterOp::Ne],
                ScalarKind::Integer | ScalarKind::Float => {
                    vec![
                        FilterOp::Eq,
                        FilterOp::Ne,
                        FilterOp::Lt,
                        FilterOp::Le,
                        FilterOp::Gt,
                        FilterOp::Ge,
                        FilterOp::In,
                    ]
                }
                ScalarKind::Date | ScalarKind::DateTime => {
                    vec![
                        FilterOp::Today,
                        FilterOp::ThisWeek,
                        FilterOp::Last30Days,
                        FilterOp::Eq,
                        FilterOp::Ne,
                        FilterOp::Lt,
                        FilterOp::Le,
                        FilterOp::Gt,
                        FilterOp::Ge,
                    ]
                }
                ScalarKind::Vector | ScalarKind::Blob => Vec::new(),
            }
        };
        if property.nullable && property.projectable() {
            ops.extend([FilterOp::IsEmpty, FilterOp::IsNotEmpty]);
        }
        ops
    }
}

/// The filter key that matches a node by its `@id`.
pub const ID_FILTER: &str = "@id";
/// The filter key of a GQ condition ([`FilterOp::Expr`]): no property is named so.
pub const WHERE_FILTER: &str = "@where";
/// The row's variable in a node table's queries, which a condition names: the queries of its
/// rows bind it, and the filter in words and the condition field speak of it.
pub const NODE_VAR: &str = "$n";
/// The row's variable in an edge table's queries, whose ends are `$a` and `$b`.
pub const EDGE_VAR: &str = "$e";

/// The filter key of a relationship group: `out:WorksAt`, `in:Knows`.
pub fn relationship_key(group: &RelationshipGroup) -> String {
    let direction = match group.direction {
        Direction::Outgoing => "out",
        Direction::Incoming => "in",
    };
    format!("{direction}:{}", group.edge)
}

/// The direction and edge of a [`relationship_key`]. A key with a property after the edge
/// ([`neighbour_property_key`]) is not one.
pub fn parse_relationship_key(key: &str) -> Option<(Direction, &str)> {
    let (direction, edge) = key.split_once(':')?;
    if edge.contains('.') {
        return None;
    }
    let direction = match direction {
        "out" => Direction::Outgoing,
        "in" => Direction::Incoming,
        _ => return None,
    };
    Some((direction, edge))
}

/// One end of an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeEnd {
    From,
    To,
}

/// What a grouping or a section's filter names (spec 004): the row's own property, a node's
/// neighbours through a relationship, a property of those neighbours, or a property of an
/// edge's endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupKey<'a> {
    /// `title`.
    Property(&'a str),
    /// `out:WorksAt`.
    Relationship(Direction, &'a str),
    /// `out:WorksAt.city`: "people by the city of their company".
    NeighbourProperty {
        direction: Direction,
        edge: &'a str,
        property: &'a str,
    },
    /// `from.title`, `to.city`: an edge table by a property of one of its ends.
    EndpointProperty { end: EdgeEnd, property: &'a str },
}

impl GroupKey<'_> {
    /// Whether a row's own values hold the key's value, so a row can be placed and checked
    /// against a section without reading again.
    pub fn is_own_property(&self) -> bool {
        matches!(self, GroupKey::Property(_))
    }
}

/// What `key` names. Property names hold no `.` or `:`, so the forms do not overlap.
pub fn parse_group_key(key: &str) -> GroupKey<'_> {
    if let Some(property) = key.strip_prefix("from.") {
        return GroupKey::EndpointProperty {
            end: EdgeEnd::From,
            property,
        };
    }
    if let Some(property) = key.strip_prefix("to.") {
        return GroupKey::EndpointProperty {
            end: EdgeEnd::To,
            property,
        };
    }
    if let Some((relationship, property)) = key.split_once('.')
        && let Some((direction, edge)) = parse_relationship_key(relationship)
    {
        return GroupKey::NeighbourProperty {
            direction,
            edge,
            property,
        };
    }
    match parse_relationship_key(key) {
        Some((direction, edge)) => GroupKey::Relationship(direction, edge),
        None => GroupKey::Property(key),
    }
}

/// The key of a property of a node's neighbours through `group`: `out:WorksAt.city`.
pub fn neighbour_property_key(group: &RelationshipGroup, property: &str) -> String {
    format!("{}.{property}", relationship_key(group))
}

/// The key of a property of an edge's endpoint: `from.title`, `to.city`.
pub fn endpoint_property_key(end: EdgeEnd, property: &str) -> String {
    match end {
        EdgeEnd::From => format!("from.{property}"),
        EdgeEnd::To => format!("to.{property}"),
    }
}

/// How a relationship key reads: `worksAt →`, `← knows`.
pub fn relationship_label(key: &str) -> Option<String> {
    let (direction, edge) = parse_relationship_key(key)?;
    let name = traversal_name(edge);
    Some(match direction {
        Direction::Outgoing => format!("{name} →"),
        Direction::Incoming => format!("← {name}"),
    })
}

/// A table's order: one property, then `@id` (spec 004). Rows without a value come last in
/// either direction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sort {
    pub property: String,
    pub descending: bool,
}

impl Sort {
    /// Whether a property can order a table: a single scalar a query returns.
    pub fn allowed(property: &Property) -> bool {
        property.projectable() && !property.list
    }
}

/// Where a page starts. Without a sort, pages follow `@id`. With one, the rows that have a
/// value come first in the sort's order, keyset-paged by (value, `@id`); then the rows without
/// one, by `@id`. The engine puts nulls first when ascending, so the two runs are separate
/// reads rather than one order.
#[derive(Debug, Clone, PartialEq)]
pub enum PageStart {
    First,
    /// After the row with this `@id` and, with a sort, this value.
    After {
        id: String,
        value: Value,
    },
    /// With a sort: the rows without a value, after this `@id` (`""` from their start).
    Nulls {
        after: String,
    },
}

impl PageStart {
    /// The `@id` the page's rows come after: none for the first page, nor for the rows without
    /// a value from their start.
    fn after_id(&self) -> Option<&str> {
        match self {
            PageStart::First => None,
            PageStart::Nulls { after } if after.is_empty() => None,
            PageStart::After { id, .. } | PageStart::Nulls { after: id } => Some(id.as_str()),
        }
    }
}

/// `$var.@id > $after`, past the row `after`. A page from the start sends no such clause, not
/// `> ""`: every row passes that, yet the server takes several times as long to answer the
/// page with it (4.1 s against 0.7 s for the first page of a type of 70,702 rows).
fn id_after(var: &str, after: &str, params: &mut Params) -> String {
    let after = params.add("after", "String", Value::String(after.to_owned()));
    format!("${var}.@id > {after}")
}

/// The match clauses and order of one keyset page over binding `var`.
fn keyset(
    var: &str,
    type_name: &str,
    properties: &[Property],
    sort: Option<&Sort>,
    start: &PageStart,
    params: &mut Params,
) -> Result<(Vec<String>, String), BuildError> {
    let by_id = format!("${var}.@id asc");
    let Some(sort) = sort else {
        let clauses = start.after_id().map(|id| id_after(var, id, params));
        return Ok((clauses.into_iter().collect(), by_id));
    };
    let property = properties
        .iter()
        .find(|p| p.name == sort.property && Sort::allowed(p))
        .ok_or_else(|| BuildError::UnknownProperty {
            type_name: type_name.to_owned(),
            property: sort.property.clone(),
        })?;
    let field = format!("${var}.{}", property.name);
    let ordered = format!(
        "{field} {}, {by_id}",
        if sort.descending { "desc" } else { "asc" }
    );
    Ok(match start {
        PageStart::First => (vec![format!("{field} is not null")], ordered),
        PageStart::After { id, value } if !value.is_null() => {
            let v = params.add("after_value", &property.param_type(false), value.clone());
            let after = params.add("after", "String", Value::String(id.clone()));
            let beyond = if sort.descending { "<" } else { ">" };
            (
                vec![
                    format!("{field} is not null"),
                    format!("{field} {beyond} {v} or ({field} = {v} and ${var}.@id > {after})"),
                ],
                ordered,
            )
        }
        PageStart::After { .. } | PageStart::Nulls { .. } => {
            let mut clauses = vec![format!("{field} is null")];
            clauses.extend(start.after_id().map(|id| id_after(var, id, params)));
            (clauses, by_id)
        }
    })
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Filter {
    pub property: String,
    pub op: FilterOp,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    UnknownType(String),
    UnknownProperty {
        type_name: String,
        property: String,
    },
    UnknownEdge(String),
    NotEditable(String),
    /// The property is named by a reserved word, so a write cannot be bound to its value.
    Unbindable(String),
    /// An insert with no value: GQ's insert names at least one.
    NoValues(String),
    /// An insert without a value for a member of its type's key, which the key cannot be read
    /// without.
    KeyValueMissing {
        type_name: String,
        property: String,
    },
    /// A condition filter with no text.
    EmptyCondition,
    /// A group's value is not a [`Group`], or its quantifier lacks what it needs.
    BadGroup(String),
    /// A group nested more than [`MAX_HOPS`] relationships away.
    TooDeep,
    /// A test a group cannot hold: a condition.
    NotInGroup(String),
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BuildError::UnknownType(name) => write!(f, "The schema has no type {name}"),
            BuildError::UnknownProperty {
                type_name,
                property,
            } => write!(f, "{type_name} has no property {property}"),
            BuildError::UnknownEdge(name) => write!(f, "The schema has no relationship {name}"),
            BuildError::NotEditable(name) => write!(f, "{name} cannot be edited in a cell"),
            BuildError::Unbindable(name) => write!(
                f,
                "`{name}` is a GQ reserved word, so a change to it cannot be bound to the value \
                 shown; rename the property in the schema (`@rename_from`) to edit it"
            ),
            BuildError::NoValues(type_name) => {
                write!(f, "Enter at least one value for the new {type_name}")
            }
            BuildError::KeyValueMissing {
                type_name,
                property,
            } => write!(
                f,
                "A new {type_name} needs a value for {property}, which is part of its key"
            ),
            BuildError::EmptyCondition => write!(f, "Enter a condition"),
            BuildError::BadGroup(key) => write!(f, "The filter on {key} is incomplete"),
            BuildError::TooDeep => write!(
                f,
                "A filter reaches at most {MAX_HOPS} relationships away; use a condition for more"
            ),
            BuildError::NotInGroup(key) => {
                write!(f, "A condition cannot go inside the filter on {key}")
            }
        }
    }
}

impl std::error::Error for BuildError {}

fn node<'a>(schema: &'a SchemaModel, type_name: &str) -> Result<&'a NodeType, BuildError> {
    schema
        .node(type_name)
        .ok_or_else(|| BuildError::UnknownType(type_name.to_owned()))
}

fn property<'a>(node: &'a NodeType, name: &str) -> Result<&'a Property, BuildError> {
    node.property(name)
        .ok_or_else(|| BuildError::UnknownProperty {
            type_name: node.name.clone(),
            property: name.to_owned(),
        })
}

struct Params {
    decls: Vec<String>,
    values: Map<String, Value>,
}

impl Params {
    fn new() -> Self {
        Self {
            decls: Vec::new(),
            values: Map::new(),
        }
    }

    fn add(&mut self, name: &str, ty: &str, value: Value) -> String {
        self.decls.push(format!("${name}: {ty}"));
        self.values.insert(name.to_owned(), value);
        format!("${name}")
    }

    fn signature(&self) -> String {
        self.decls.join(", ")
    }
}

fn filter_clauses(
    schema: &SchemaModel,
    type_name: &str,
    properties: &[Property],
    var: &str,
    filters: &[Filter],
    params: &mut Params,
) -> Result<Vec<String>, BuildError> {
    let mut clauses = Vec::new();
    for (i, filter) in filters.iter().enumerate() {
        if filter.op == FilterOp::Expr {
            clauses.push(expression_clause(filter)?);
            continue;
        }
        if filter.op.is_relationship() {
            clauses.push(relationship_clause(
                schema,
                &format!("${var}"),
                i,
                filter,
                params,
            )?);
            continue;
        }
        if filter.op == FilterOp::Where {
            clauses.push(group_clause(
                schema,
                &format!("${var}"),
                &i.to_string(),
                1,
                filter,
                params,
            )?);
            continue;
        }
        match parse_group_key(&filter.property) {
            GroupKey::NeighbourProperty {
                direction,
                edge,
                property,
            } => {
                clauses.push(neighbour_property_clause(
                    schema, var, i, filter, direction, edge, property, params,
                )?);
                continue;
            }
            // An edge's ends are `$a` and `$b` in every edge query.
            GroupKey::EndpointProperty { end, property } => {
                let edge = edge(schema, type_name)?;
                let (end_var, end_type) = match end {
                    EdgeEnd::From => ("$a", &edge.from),
                    EdgeEnd::To => ("$b", &edge.to),
                };
                let node = node(schema, end_type)?;
                let property = node
                    .properties
                    .iter()
                    .find(|p| p.name == property)
                    .ok_or_else(|| BuildError::UnknownProperty {
                        type_name: node.name.clone(),
                        property: property.to_owned(),
                    })?;
                clauses.push(property_clause(
                    &format!("{end_var}.{}", property.name),
                    property,
                    filter,
                    i,
                    params,
                ));
                continue;
            }
            GroupKey::Property(_) | GroupKey::Relationship(..) => {}
        }
        // The node's own id, as a filter to one row (spec 005: a table opened from the tree).
        if filter.property == ID_FILTER {
            let id = params.add(&format!("f{i}"), "String", filter.value.clone());
            clauses.push(format!("${var}.@id = {id}"));
            continue;
        }
        let property = properties
            .iter()
            .find(|p| p.name == filter.property)
            .ok_or_else(|| BuildError::UnknownProperty {
                type_name: type_name.to_owned(),
                property: filter.property.clone(),
            })?;
        clauses.push(property_clause(
            &format!("${var}.{}", property.name),
            property,
            filter,
            i,
            params,
        ));
    }
    Ok(clauses)
}

/// A filter on one property at `target` (`$n.title`, `$b.city`): its value travels as the
/// parameter `f{i}`.
fn property_clause(
    target: &str,
    property: &Property,
    filter: &Filter,
    i: impl std::fmt::Display,
    params: &mut Params,
) -> String {
    match filter.op {
        FilterOp::IsEmpty => format!("{target} is null"),
        FilterOp::IsNotEmpty => format!("{target} is not null"),
        op => {
            // A list is filtered by membership, so its value is one element.
            let ty = if property.list {
                Property {
                    list: false,
                    ..property.clone()
                }
                .param_type(false)
            } else {
                property.param_type(false)
            };
            // `in` takes a list of the property's values.
            let ty = if op == FilterOp::In {
                Property {
                    list: true,
                    nullable: false,
                    ..property.clone()
                }
                .param_type(false)
            } else {
                ty
            };
            // A date preset holds its range, `[start, end)`: today, this week, the last 30 days.
            if op.is_date_preset() {
                let (start, end) = match &filter.value {
                    Value::Array(bounds) if bounds.len() == 2 => {
                        (bounds[0].clone(), Some(bounds[1].clone()))
                    }
                    start => (start.clone(), None),
                };
                let from = params.add(&format!("f{i}"), &ty, start);
                return match end {
                    Some(end) => {
                        let to = params.add(&format!("f{i}_end"), &ty, end);
                        format!("{target} >= {from}\n    {target} < {to}")
                    }
                    None => format!("{target} >= {from}"),
                };
            }
            let param = params.add(&format!("f{i}"), &ty, filter.value.clone());
            if op == FilterOp::Search {
                return format!("search({target}, {param})");
            }
            let operator = match op {
                FilterOp::Eq => "=",
                FilterOp::Ne => "!=",
                FilterOp::Lt => "<",
                FilterOp::Le => "<=",
                FilterOp::Gt => ">",
                FilterOp::Ge => ">=",
                FilterOp::Contains => "contains",
                FilterOp::StartsWith => "starts_with",
                FilterOp::In => "in",
                FilterOp::Search
                | FilterOp::Today
                | FilterOp::ThisWeek
                | FilterOp::Last30Days
                | FilterOp::IsEmpty
                | FilterOp::IsNotEmpty
                | FilterOp::HasAny
                | FilterOp::HasNone
                | FilterOp::RelatedTo
                | FilterOp::Expr
                | FilterOp::Where => unreachable!(),
            };
            format!("{target} {operator} {param}")
        }
    }
}

/// A condition as written: an expression in parentheses, so its `or` binds inside it, or a
/// block (`exists { … }`, `not { … }`), which the grammar takes only as a clause of its own,
/// never inside an expression. The compiler checks it against the schema before any read
/// ([`crate::check`]); the builder only refuses an empty one.
fn expression_clause(filter: &Filter) -> Result<String, BuildError> {
    let text = filter.value.as_str().map(str::trim).unwrap_or_default();
    if text.is_empty() {
        return Err(BuildError::EmptyCondition);
    }
    let block = ["exists {", "exists{", "not {", "not{"]
        .iter()
        .any(|start| text.starts_with(start));
    Ok(if block {
        text.to_owned()
    } else {
        format!("({text})")
    })
}

/// A relationship filter as a correlated block: `exists { $r0: Company  $n worksAt $r0 }`, or
/// `not { … }` for "has none"; "related to" also binds the other node's id.
fn relationship_clause(
    schema: &SchemaModel,
    near: &str,
    i: impl std::fmt::Display,
    filter: &Filter,
    params: &mut Params,
) -> Result<String, BuildError> {
    let Some((direction, edge_name)) = parse_relationship_key(&filter.property) else {
        return Err(BuildError::UnknownEdge(filter.property.clone()));
    };
    let edge = edge(schema, edge_name)?;
    let other = format!("$r{i}");
    let (_, other_type, hop) = hop(edge, direction, near, &other);
    let mut body = vec![format!("{other}: {other_type}"), hop];
    if filter.op == FilterOp::RelatedTo {
        let id = params.add(&format!("f{i}"), "String", filter.value.clone());
        body.push(format!("{other}.@id = {id}"));
    }
    let block = if filter.op == FilterOp::HasNone {
        "not"
    } else {
        "exists"
    };
    Ok(format!(
        "{block} {{\n      {}\n    }}",
        body.join("\n      ")
    ))
}

/// A filter on a property of the node's neighbours through one relationship, as a correlated
/// block, so a node with several such neighbours stays one row: `exists { $r0: Company
/// $n worksAt $r0  $r0.city = $f0 }`. "Is empty" is `not { … $r0.city is not null }`: no
/// neighbour holds a value, including when there is no neighbour.
#[expect(clippy::too_many_arguments)]
fn neighbour_property_clause(
    schema: &SchemaModel,
    var: &str,
    i: usize,
    filter: &Filter,
    direction: Direction,
    edge_name: &str,
    property_name: &str,
    params: &mut Params,
) -> Result<String, BuildError> {
    let edge = edge(schema, edge_name)?;
    let other = format!("$r{i}");
    let (_, other_type, hop) = hop(edge, direction, &format!("${var}"), &other);
    let other_node = node(schema, other_type)?;
    let property = other_node
        .properties
        .iter()
        .find(|p| p.name == property_name)
        .ok_or_else(|| BuildError::UnknownProperty {
            type_name: other_node.name.clone(),
            property: property_name.to_owned(),
        })?;
    let target = format!("{other}.{}", property.name);
    let mut body = vec![format!("{other}: {other_type}"), hop];
    let block = if filter.op == FilterOp::IsEmpty {
        body.push(format!("{target} is not null"));
        "not"
    } else {
        body.push(property_clause(&target, property, filter, i, params));
        "exists"
    };
    Ok(format!(
        "{block} {{\n      {}\n    }}",
        body.join("\n      ")
    ))
}

/// How far a group reaches: a group inside a group inside a group (spec 025).
pub const MAX_HOPS: usize = 3;

/// How many of a row's related records must pass a group's tests (spec 025).
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Quantifier {
    /// At least one: `exists { … }`.
    #[default]
    Any,
    /// None: `not { … }`.
    None,
    /// Every one, of a row that has at least one.
    Every,
    /// At least [`Group::count`]: `count { … } >= n`.
    AtLeast,
    /// At most [`Group::count`], none included: `count { … } <= n`.
    AtMost,
    /// The total, average, smallest or largest of [`Group::of`] over the records that pass,
    /// compared with [`Group::than`].
    Sum,
    Avg,
    Min,
    Max,
}

impl Quantifier {
    pub const ALL: [Quantifier; 9] = [
        Quantifier::Any,
        Quantifier::None,
        Quantifier::Every,
        Quantifier::AtLeast,
        Quantifier::AtMost,
        Quantifier::Sum,
        Quantifier::Avg,
        Quantifier::Min,
        Quantifier::Max,
    ];

    /// A stable name, as views and the sentence filter's answer write it.
    pub fn key(self) -> &'static str {
        match self {
            Quantifier::Any => "any",
            Quantifier::None => "none",
            Quantifier::Every => "every",
            Quantifier::AtLeast => "at_least",
            Quantifier::AtMost => "at_most",
            Quantifier::Sum => "sum",
            Quantifier::Avg => "avg",
            Quantifier::Min => "min",
            Quantifier::Max => "max",
        }
    }

    pub fn from_key(key: &str) -> Option<Quantifier> {
        Self::ALL.into_iter().find(|q| q.key() == key)
    }

    pub fn counts(self) -> bool {
        matches!(self, Quantifier::AtLeast | Quantifier::AtMost)
    }

    pub fn aggregates(self) -> bool {
        matches!(
            self,
            Quantifier::Sum | Quantifier::Avg | Quantifier::Min | Quantifier::Max
        )
    }

    /// Whether the aggregate takes `property`: totals and averages of numbers, the smallest and
    /// largest of numbers, dates and text.
    pub fn takes(self, property: &Property) -> bool {
        if property.list || !property.projectable() {
            return false;
        }
        match self {
            Quantifier::Sum | Quantifier::Avg => {
                matches!(property.kind, ScalarKind::Integer | ScalarKind::Float)
            }
            Quantifier::Min | Quantifier::Max => matches!(
                property.kind,
                ScalarKind::Integer
                    | ScalarKind::Float
                    | ScalarKind::Date
                    | ScalarKind::DateTime
                    | ScalarKind::Text
            ),
            _ => false,
        }
    }
}

/// A filter's operator by its [`FilterOp::key`], as a group's tests are kept, so a view holds
/// the same names inside a group as outside one.
mod op_by_key {
    use super::FilterOp;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(op: &FilterOp, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(op.key())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<FilterOp, D::Error> {
        let key = String::deserialize(d)?;
        FilterOp::from_key(&key)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown operator {key}")))
    }

    pub mod option {
        use super::super::FilterOp;
        use serde::{Deserialize, Deserializer, Serializer};

        pub fn serialize<S: Serializer>(op: &Option<FilterOp>, s: S) -> Result<S::Ok, S::Error> {
            match op {
                Some(op) => s.serialize_some(op.key()),
                None => s.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<FilterOp>, D::Error> {
            let key = Option::<String>::deserialize(d)?;
            key.map(|key| {
                FilterOp::from_key(&key)
                    .ok_or_else(|| serde::de::Error::custom(format!("unknown operator {key}")))
            })
            .transpose()
        }
    }
}

/// One test of a group, relative to the related record: one of its properties (`city`), a
/// property of the edge (`@since`), the record's id ([`ID_FILTER`]), one of its relationships
/// (`has_any`, `has_none`, `related_to`), or another group one hop further.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq)]
pub struct GroupTest {
    pub property: String,
    #[serde(with = "op_by_key")]
    pub op: FilterOp,
    #[serde(default)]
    pub value: Value,
}

impl From<GroupTest> for Filter {
    fn from(test: GroupTest) -> Self {
        Filter {
            property: test.property,
            op: test.op,
            value: test.value,
        }
    }
}

impl From<&Filter> for GroupTest {
    fn from(filter: &Filter) -> Self {
        GroupTest {
            property: filter.property.clone(),
            op: filter.op,
            value: filter.value.clone(),
        }
    }
}

/// A [`FilterOp::Where`] filter's value (spec 025).
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Group {
    #[serde(default)]
    pub quantifier: Quantifier,
    /// The `n` of `at_least` and `at_most`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// The property an aggregate is of: the related record's (`hours`) or the edge's (`@hours`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
    /// How the aggregate compares: `eq` to `ge`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "op_by_key::option"
    )]
    pub compare: Option<FilterOp>,
    /// What the aggregate is compared with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub than: Option<Value>,
    #[serde(default)]
    pub tests: Vec<GroupTest>,
}

impl Group {
    pub fn read(value: &Value) -> Option<Group> {
        serde_json::from_value(value.clone()).ok()
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    pub fn filters(&self) -> Vec<Filter> {
        self.tests.iter().cloned().map(Filter::from).collect()
    }
}

/// A path key's relationships and what it ends on: `out:WorksAt.out:LocatedIn.name` is
/// `[out:WorksAt, out:LocatedIn]` and `name`; `out:WorksAt.@since` ends on the edge's `since`.
/// A key with no relationship, or with more than [`MAX_HOPS`], is no path.
pub fn split_path(key: &str) -> Option<(Vec<&str>, &str)> {
    let (relationships, end) = key.rsplit_once('.')?;
    let relationships: Vec<&str> = relationships.split('.').collect();
    if relationships.len() > MAX_HOPS
        || relationships
            .iter()
            .any(|relationship| parse_relationship_key(relationship).is_none())
        || end.is_empty()
        || end.contains(':')
    {
        return None;
    }
    Some((relationships, end))
}

/// Whether `key` reaches further than a neighbour's own property: an edge's property, or a
/// second or third hop. Such a key is only ever a draft's; it is kept as a group.
pub fn is_deep_path(key: &str) -> bool {
    split_path(key)
        .is_some_and(|(relationships, end)| relationships.len() > 1 || is_edge_property_key(end))
}

/// The type a path of relationship keys from `type_name` ends at, with the last edge.
pub fn path_end<'a>(
    schema: &'a SchemaModel,
    type_name: &str,
    relationships: &[&str],
) -> Option<(&'a NodeType, Option<&'a EdgeType>)> {
    let mut at = schema.node(type_name)?;
    let mut last = None;
    for relationship in relationships {
        let (direction, edge_name) = parse_relationship_key(relationship)?;
        let edge = schema.edge(edge_name)?;
        let (near, far) = match direction {
            Direction::Outgoing => (&edge.from, &edge.to),
            Direction::Incoming => (&edge.to, &edge.from),
        };
        if *near != at.name {
            return None;
        }
        at = schema.node(far)?;
        last = Some(edge);
    }
    Some((at, last))
}

/// The property a path key ends on, of the last record or its edge, when a filter can test it.
pub fn path_property(schema: &SchemaModel, type_name: &str, key: &str) -> Option<Property> {
    let (relationships, end) = split_path(key)?;
    let (node, edge) = path_end(schema, type_name, &relationships)?;
    let property = match end.strip_prefix('@') {
        Some(name) if is_edge_property_key(end) => {
            edge?.properties.iter().find(|p| p.name == name)?
        }
        _ => node.property(end)?,
    };
    (!FilterOp::for_property(property).is_empty()).then(|| property.clone())
}

/// A test on a path key as the filter it is kept as: a neighbour's own property as it always
/// was (`out:WorksAt.city`), anything further as groups of one test inside each other.
pub fn path_filter(key: &str, op: FilterOp, value: Value) -> Option<Filter> {
    let (relationships, end) = split_path(key)?;
    let (first, rest) = relationships.split_first()?;
    let mut test = GroupTest {
        property: end.to_owned(),
        op,
        value,
    };
    for relationship in rest.iter().rev() {
        let inner = group_filter(
            relationship,
            &Group {
                tests: vec![test],
                ..Group::default()
            },
        );
        test = GroupTest::from(&inner);
    }
    Some(group_filter(
        first,
        &Group {
            tests: vec![test],
            ..Group::default()
        },
    ))
}

/// A path key relative to a group on `group_key`: `out:WorksAt.city` inside the group on
/// `out:WorksAt` is `city`, `out:WorksAt.out:LocatedIn.name` is `out:LocatedIn.name`.
pub fn path_within<'a>(key: &'a str, group_key: &str) -> Option<&'a str> {
    key.strip_prefix(group_key)?.strip_prefix('.')
}

/// A test inside a group, as the group keeps it, from a path key relative to the group's record
/// (see [`path_within`]): its own or its edge's property as it is, a further hop as a group.
pub fn group_test(relative: &str, op: FilterOp, value: Value) -> GroupTest {
    match path_filter(relative, op, value.clone()) {
        Some(filter) if relative.contains('.') => GroupTest::from(&filter),
        _ => GroupTest {
            property: relative.to_owned(),
            op,
            value,
        },
    }
}

/// A group's test as the path key relative to the group's record that names it, with its
/// operator and value: `city`, `@since`, or `out:LocatedIn.name` for a hop of one test on any
/// of them. A test a path cannot say (a relationship's own test, a hop under another
/// quantifier or with several tests) is none.
pub fn test_path(test: &GroupTest) -> Option<(String, FilterOp, Value)> {
    if test.op.is_relationship() || test.op == FilterOp::Expr {
        return None;
    }
    let filter = Filter::from(test.clone());
    let Some((key, group)) = as_group(&filter) else {
        return Some((test.property.clone(), test.op, test.value.clone()));
    };
    match group.tests.as_slice() {
        [inner] if group.quantifier == Quantifier::Any => {
            let (rest, op, value) = test_path(inner)?;
            Some((format!("{key}.{rest}"), op, value))
        }
        // "Is empty" on a neighbour's property: none of them holds a value.
        [inner] if group.quantifier == Quantifier::None && inner.op == FilterOp::IsNotEmpty => {
            let (rest, _, value) = test_path(inner)?;
            Some((format!("{key}.{rest}"), FilterOp::IsEmpty, value))
        }
        _ => None,
    }
}

/// Every edge a group and the groups inside it traverse, and the edges their relationship
/// tests and neighbour properties name.
fn group_edges(filter: &Filter) -> Vec<String> {
    let mut out = Vec::new();
    if let Some((_, edge)) = parse_relationship_key(&filter.property) {
        out.push(edge.to_owned());
    }
    if let Some(group) = Group::read(&filter.value) {
        for test in group.filters() {
            if test.op == FilterOp::Where {
                out.extend(group_edges(&test));
            } else if test.op.is_relationship() {
                out.extend(parse_relationship_key(&test.property).map(|(_, e)| e.to_owned()));
            } else if let GroupKey::NeighbourProperty { edge, .. } = parse_group_key(&test.property)
            {
                out.push(edge.to_owned());
            }
        }
    }
    out
}

/// Whether `key` inside a group names a property of the edge (`@since`), not of the record.
pub fn is_edge_property_key(key: &str) -> bool {
    key.starts_with('@') && key != ID_FILTER && key != WHERE_FILTER
}

/// The key of an edge property inside a group: `@since`.
pub fn edge_property_key(property: &str) -> String {
    format!("@{property}")
}

/// `filter` as a group: a [`FilterOp::Where`] as it is, and a neighbour's property
/// (`out:WorksAt.city is Berlin`) as the group of one test it means. Anything else is no group.
pub fn as_group(filter: &Filter) -> Option<(String, Group)> {
    if filter.op == FilterOp::Where {
        return Some((filter.property.clone(), Group::read(&filter.value)?));
    }
    let GroupKey::NeighbourProperty {
        direction,
        edge,
        property,
    } = parse_group_key(&filter.property)
    else {
        return None;
    };
    let key = match direction {
        Direction::Outgoing => format!("out:{edge}"),
        Direction::Incoming => format!("in:{edge}"),
    };
    // "Is empty" on a neighbour's property means no neighbour holds a value.
    let (quantifier, op) = if filter.op == FilterOp::IsEmpty {
        (Quantifier::None, FilterOp::IsNotEmpty)
    } else {
        (Quantifier::Any, filter.op)
    };
    Some((
        key,
        Group {
            quantifier,
            tests: vec![GroupTest {
                property: property.to_owned(),
                op,
                value: filter.value.clone(),
            }],
            ..Group::default()
        },
    ))
}

/// The filter a group is kept as: the neighbour-property form when it says the same (one test
/// on a property of the record, any or none of them), so views written before groups and after
/// compare equal; a [`FilterOp::Where`] otherwise.
pub fn group_filter(key: &str, group: &Group) -> Filter {
    if let [test] = group.tests.as_slice()
        && !is_edge_property_key(&test.property)
        && test.property != ID_FILTER
        && !matches!(test.op, FilterOp::Where | FilterOp::Expr)
        && !test.op.is_relationship()
        && !test.property.contains(['.', ':'])
    {
        let flat = match (group.quantifier, test.op) {
            (Quantifier::Any, FilterOp::IsEmpty) => None,
            (Quantifier::Any, op) => Some(op),
            (Quantifier::None, FilterOp::IsNotEmpty) => Some(FilterOp::IsEmpty),
            _ => None,
        };
        if let Some(op) = flat {
            return Filter {
                property: format!("{key}.{}", test.property),
                op,
                value: test.value.clone(),
            };
        }
    }
    Filter {
        property: key.to_owned(),
        op: FilterOp::Where,
        value: group.to_value(),
    }
}

/// A group as a correlated block on the record `near` (`$n`, or an outer group's `$r0`): the
/// related record is `$r{tag}`, its edge `$w{tag}` when a test or the aggregate names an edge
/// property, and each test's parameter `f{tag}_{j}`. `depth` is how many relationships from the
/// row this group's records are.
fn group_clause(
    schema: &SchemaModel,
    near: &str,
    tag: &str,
    depth: usize,
    filter: &Filter,
    params: &mut Params,
) -> Result<String, BuildError> {
    if depth > MAX_HOPS {
        return Err(BuildError::TooDeep);
    }
    let group =
        Group::read(&filter.value).ok_or_else(|| BuildError::BadGroup(filter.property.clone()))?;
    let Some((direction, edge_name)) = parse_relationship_key(&filter.property) else {
        return Err(BuildError::UnknownEdge(filter.property.clone()));
    };
    let edge = edge(schema, edge_name)?;
    let far = format!("$r{tag}");
    let edge_var = format!("$w{tag}");
    let binds_edge = group
        .tests
        .iter()
        .any(|test| is_edge_property_key(&test.property))
        || group.of.as_deref().is_some_and(is_edge_property_key);
    let word = if binds_edge {
        format!("{edge_var}:{}", edge.traversal())
    } else {
        edge.traversal()
    };
    let far_type = match direction {
        Direction::Outgoing => &edge.to,
        Direction::Incoming => &edge.from,
    };
    let far_node = node(schema, far_type)?;
    let head = vec![
        format!("{far}: {far_type}"),
        oriented(direction, near, &word, &far),
    ];
    let mut tests = Vec::new();
    for (j, test) in group.tests.iter().enumerate() {
        let test = Filter::from(test.clone());
        tests.push(group_test_clause(
            schema,
            far_node,
            edge,
            &far,
            &edge_var,
            &format!("{tag}_{j}"),
            depth,
            &filter.property,
            &test,
            params,
        )?);
    }
    let block = |keyword: &str, lines: &[String]| {
        format!("{keyword} {{\n      {}\n    }}", lines.join("\n      "))
    };
    let all: Vec<String> = head.iter().chain(&tests).cloned().collect();
    Ok(match group.quantifier {
        Quantifier::Any => block("exists", &all),
        Quantifier::None => block("not", &all),
        Quantifier::Every if tests.is_empty() => block("exists", &head),
        Quantifier::Every => {
            let some = format!("$r{tag}_some");
            let has = block(
                "exists",
                &[
                    format!("{some}: {far_type}"),
                    oriented(direction, near, &edge.traversal(), &some),
                ],
            );
            let failing = format!("not {{\n        {}\n      }}", tests.join("\n        "));
            let mut lines = head.clone();
            lines.push(failing);
            format!("{has}\n    {}", block("not", &lines))
        }
        quantifier @ (Quantifier::AtLeast | Quantifier::AtMost) => {
            let count = group
                .count
                .ok_or_else(|| BuildError::BadGroup(filter.property.clone()))?;
            let operator = if quantifier == Quantifier::AtLeast {
                ">="
            } else {
                "<="
            };
            format!("{} {operator} {count}", block("count", &all))
        }
        quantifier => {
            let bad = || BuildError::BadGroup(filter.property.clone());
            let of = group.of.as_deref().ok_or_else(bad)?;
            let (target, property) = match of.strip_prefix('@') {
                Some(name) if is_edge_property_key(of) => (
                    format!("{edge_var}.{name}"),
                    edge.properties.iter().find(|p| p.name == name),
                ),
                _ => (format!("{far}.{of}"), far_node.property(of)),
            };
            let property = property.ok_or_else(|| BuildError::UnknownProperty {
                type_name: far_node.name.clone(),
                property: of.to_owned(),
            })?;
            if !quantifier.takes(property) {
                return Err(bad());
            }
            let compare = group.compare.ok_or_else(bad)?;
            let operator = match compare {
                FilterOp::Eq => "=",
                FilterOp::Ne => "!=",
                FilterOp::Lt => "<",
                FilterOp::Le => "<=",
                FilterOp::Gt => ">",
                FilterOp::Ge => ">=",
                _ => return Err(bad()),
            };
            let than = group.than.clone().ok_or_else(bad)?;
            // An average of whole numbers is a fraction.
            let ty = if quantifier == Quantifier::Avg {
                "F64".to_owned()
            } else {
                property.param_type(false)
            };
            let param = params.add(&format!("f{tag}"), &ty, than);
            format!(
                "{}({target}) {} {operator} {param}",
                quantifier.key(),
                block("", &all).trim_start()
            )
        }
    })
}

/// One of a group's tests on its related record `far` (of type `far_node`, through `edge`,
/// bound as `edge_var` where a test needs it).
#[expect(clippy::too_many_arguments)]
fn group_test_clause(
    schema: &SchemaModel,
    far_node: &NodeType,
    edge: &EdgeType,
    far: &str,
    edge_var: &str,
    tag: &str,
    depth: usize,
    key: &str,
    test: &Filter,
    params: &mut Params,
) -> Result<String, BuildError> {
    if test.op == FilterOp::Expr {
        return Err(BuildError::NotInGroup(key.to_owned()));
    }
    if test.op == FilterOp::Where {
        return group_clause(schema, far, tag, depth + 1, test, params);
    }
    if test.op.is_relationship() {
        return relationship_clause(schema, far, tag, test, params);
    }
    // A neighbour's property of the related record: the group of one test it means.
    if let Some((inner, group)) = as_group(test) {
        let nested = Filter {
            property: inner,
            op: FilterOp::Where,
            value: group.to_value(),
        };
        return group_clause(schema, far, tag, depth + 1, &nested, params);
    }
    if test.property == ID_FILTER {
        let id = params.add(&format!("f{tag}"), "String", test.value.clone());
        return Ok(format!("{far}.@id = {id}"));
    }
    if let Some(name) = test.property.strip_prefix('@')
        && is_edge_property_key(&test.property)
    {
        let property = edge
            .properties
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| BuildError::UnknownProperty {
                type_name: edge.name.clone(),
                property: name.to_owned(),
            })?;
        return Ok(property_clause(
            &format!("{edge_var}.{name}"),
            property,
            test,
            tag,
            params,
        ));
    }
    let property =
        far_node
            .property(&test.property)
            .ok_or_else(|| BuildError::UnknownProperty {
                type_name: far_node.name.clone(),
                property: test.property.clone(),
            })?;
    Ok(property_clause(
        &format!("{far}.{}", property.name),
        property,
        test,
        tag,
        params,
    ))
}

/// One page of a node type (spec 004): keyset-paged by `@id`, or by `sort` then `@id`, from
/// `start`.
pub fn node_page(
    schema: &SchemaModel,
    type_name: &str,
    filters: &[Filter],
    sort: Option<&Sort>,
    start: &PageStart,
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    node_page_reading(schema, type_name, filters, sort, start, limit, None)
}

/// The filters a read at a commit without the properties in `without` sends. No row there has
/// a value for them, so a filter for no value holds for every row and is left out, and any
/// other test of one holds for none: `None` says the read matches no row.
pub fn filters_without(filters: &[Filter], without: &[String]) -> Option<Vec<Filter>> {
    let mut kept = Vec::with_capacity(filters.len());
    for filter in filters {
        if filter.op.is_relationship() || !without.contains(&filter.property) {
            kept.push(filter.clone());
        } else if filter.op != FilterOp::IsEmpty {
            return None;
        }
    }
    Some(kept)
}

/// A page's filters and sort at a commit without the properties in `without`, and whether the
/// page holds no rows. A sort on one of them finds no row with a value, so the run of rows
/// with one is empty and the run without one is every row, by `@id`: the table pages the
/// two runs as it does at the head, and neither read names the property.
fn page_without<'a>(
    filters: &[Filter],
    sort: Option<&'a Sort>,
    start: &PageStart,
    without: &[String],
) -> (Vec<Filter>, Option<&'a Sort>, bool) {
    let Some(filters) = filters_without(filters, without) else {
        return (Vec::new(), None, true);
    };
    match sort {
        Some(sort) if without.contains(&sort.property) => {
            let valued = match start {
                PageStart::First => true,
                PageStart::After { value, .. } => !value.is_null(),
                PageStart::Nulls { .. } => false,
            };
            (filters, None, valued)
        }
        sort => (filters, sort, false),
    }
}

/// Whether a page at a commit without the properties in `without` holds no row: a filter asks
/// for a value of one of them, or the page is in the run of rows with a value of a sort on one.
/// [`node_page_fields`] and [`edge_page_without`] ask for such a page with `limit 0`; a reader
/// that knows the commit answers it without asking.
pub fn page_is_empty(
    filters: &[Filter],
    sort: Option<&Sort>,
    start: &PageStart,
    without: &[String],
) -> bool {
    page_without(filters, sort, start, without).2
}

/// [`node_page`] with each row as columns, as [`node_fields_by_id`] reads one node: for a
/// commit made before the properties in `without` were added or renamed.
pub fn node_page_fields(
    schema: &SchemaModel,
    type_name: &str,
    filters: &[Filter],
    sort: Option<&Sort>,
    start: &PageStart,
    limit: u32,
    without: &[String],
) -> Result<BuiltQuery, BuildError> {
    node_page_reading(
        schema,
        type_name,
        filters,
        sort,
        start,
        limit,
        Some(without),
    )
}

fn node_page_reading(
    schema: &SchemaModel,
    type_name: &str,
    filters: &[Filter],
    sort: Option<&Sort>,
    start: &PageStart,
    limit: u32,
    fields_without: Option<&[String]>,
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    // The row variable, bare, as the clause builders take it.
    let row = &NODE_VAR[1..];
    let (sent, sort, empty) =
        page_without(filters, sort, start, fields_without.unwrap_or_default());
    let limit = if empty { 0 } else { limit };
    let mut params = Params::new();
    let (keyset, order) = keyset(row, &node.name, &node.properties, sort, start, &mut params)?;
    let mut clauses = vec![format!("{NODE_VAR}: {}", node.name)];
    clauses.extend(keyset);
    clauses.extend(filter_clauses(
        schema,
        &node.name,
        &node.properties,
        row,
        &sent,
        &mut params,
    )?);
    let (name, returned, seeds) = match fields_without {
        None => (
            "studio_page",
            NODE_VAR.to_owned(),
            Some(Seeds::Nodes {
                type_name: node.name.clone(),
            }),
        ),
        Some(without) => ("studio_page_fields", field_columns(node, without), None),
    };
    let text = format!(
        "query {name}({sig}) {{\n  match {{\n    {clauses}\n  }}\n  return {{ {returned} }}\n  order {{ {order} }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        clauses = clauses.join("\n    "),
    );
    Ok(BuiltQuery {
        name: name.into(),
        text,
        params: params.values,
        depends: Depends::rows_of(schema, &node.name, false, filters),
        seeds,
        empty_without: None,
    })
}

/// A node type's view as a stored query for a cluster's `queries/` folder (spec 024): every
/// row its filters keep, in its order, with no page or limit. The filters' values become the
/// query's parameters, each named after its property (`$city`), so whoever runs it passes their
/// own; `params` holds the view's, under those names. `name` is the view's name, which names
/// the query (`Active customers` is `active_customers`).
pub fn stored_view_query(
    schema: &SchemaModel,
    type_name: &str,
    filters: &[Filter],
    sort: Option<&Sort>,
    name: &str,
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    let row = &NODE_VAR[1..];
    let mut params = Params::new();
    let mut clauses = vec![format!("{NODE_VAR}: {}", node.name)];
    clauses.extend(filter_clauses(
        schema,
        &node.name,
        &node.properties,
        row,
        filters,
        &mut params,
    )?);
    let by_id = format!("{NODE_VAR}.@id asc");
    let order = match sort {
        Some(sort) => {
            let property = node
                .properties
                .iter()
                .find(|p| p.name == sort.property && Sort::allowed(p))
                .ok_or_else(|| BuildError::UnknownProperty {
                    type_name: node.name.clone(),
                    property: sort.property.clone(),
                })?;
            format!(
                "{NODE_VAR}.{} {}, {by_id}",
                property.name,
                if sort.descending { "desc" } else { "asc" }
            )
        }
        None => by_id,
    };
    let query_name = identifier(name, "view");
    let mut text = format!(
        "query {query_name}({sig}) {{\n  match {{\n    {clauses}\n  }}\n  return {{ {NODE_VAR} }}\n  order {{ {order} }}\n}}\n",
        sig = params.signature(),
        clauses = clauses.join("\n    "),
    );
    // The builders name a filter's parameter by its place (`$f0`, `$f0_end`); a stored query's
    // are named for people, by the property each tests. The longest are renamed first, so
    // `$f1` is not taken for the start of `$f10` or `$f1_end`.
    let mut generated: Vec<String> = params.values.keys().cloned().collect();
    generated.sort_by_key(|name| std::cmp::Reverse(name.len()));
    let mut taken: Vec<String> = Vec::new();
    let mut values = Map::new();
    for old in generated {
        let tag = old.strip_prefix('f').unwrap_or(&old);
        let tag = tag.strip_suffix("_end").unwrap_or(tag);
        let base = identifier(&param_words(filters, tag), "value");
        let base = if old.ends_with("_end") {
            format!("{base}_end")
        } else {
            base
        };
        let new = (1..)
            .map(|n| match n {
                1 => base.clone(),
                n => format!("{base}_{n}"),
            })
            .find(|candidate| !taken.contains(candidate))
            .unwrap_or_default();
        text = rename_param(&text, &old, &new);
        values.insert(new.clone(), params.values[&old].clone());
        taken.push(new);
    }
    Ok(BuiltQuery {
        name: query_name,
        text,
        params: values,
        depends: Depends::rows_of(schema, &node.name, false, filters),
        seeds: None,
        empty_without: None,
    })
}

/// What the parameter at `tag` (`0`, `0_1`, `0_1_0`) tests, in words for its name: the
/// property (`city`), after the relationships a group reaches it through (`works at city`).
fn param_words(filters: &[Filter], tag: &str) -> String {
    let mut words = Vec::new();
    let mut indices = tag.split('_').map(|i| i.parse::<usize>().ok());
    let mut filter = indices
        .next()
        .flatten()
        .and_then(|i| filters.get(i))
        .cloned();
    while let Some(current) = filter.take() {
        let last = |key: &str| {
            key.rsplit(['.', ':', '@'])
                .next()
                .unwrap_or("value")
                .to_owned()
        };
        if current.op == FilterOp::Where {
            let group = Group::read(&current.value).unwrap_or_default();
            words.push(split_camel(&last(&current.property)));
            match indices.next() {
                Some(Some(j)) => filter = group.tests.get(j).cloned().map(Filter::from),
                // The aggregate's own value.
                _ => words.push(group.of.as_deref().map(last).unwrap_or_default()),
            }
        } else {
            words.push(last(&current.property));
        }
    }
    let words = words.join(" ");
    if words.trim().is_empty() {
        "value".to_owned()
    } else {
        words
    }
}

/// `WorksAt` as `Works At`, so an identifier made of it reads `works_at`.
fn split_camel(word: &str) -> String {
    let mut out = String::new();
    for (i, c) in word.chars().enumerate() {
        if i > 0 && c.is_ascii_uppercase() {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// `words` as a GQ identifier: lower case, `_` between words, never starting with a digit;
/// `fallback` when nothing of it is left.
fn identifier(words: &str, fallback: &str) -> String {
    let mut out = String::new();
    for c in words.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    let out = out.trim_end_matches('_').to_owned();
    match out.chars().next() {
        None => fallback.to_owned(),
        Some(c) if c.is_ascii_digit() => format!("{fallback}_{out}"),
        Some(_) => out,
    }
}

/// `text` with every `$old` that is the whole name (not the start of a longer one) as `$new`.
fn rename_param(text: &str, old: &str, new: &str) -> String {
    let needle = format!("${old}");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(&needle) {
        let after = &rest[at + needle.len()..];
        let whole = !after
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        out.push_str(&rest[..at]);
        out.push_str(if whole { "$" } else { "" });
        out.push_str(if whole { new } else { &needle });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The count a query returning `count(…) as n` answers ([`node_count`], [`edge_count`]). The
/// engine answers one row even when nothing matches (`{"n": 0}`), so an answer of no row, or a
/// row without `n`, is no count, for the caller to say so rather than take it for none.
pub fn count_of(rows: &Value) -> Option<i64> {
    rows.as_array()?.first()?.get("n")?.as_i64()
}

/// How many rows of a node type match the filters.
pub fn node_count(
    schema: &SchemaModel,
    type_name: &str,
    filters: &[Filter],
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    // The row variable, bare, as the clause builders take it.
    let row = &NODE_VAR[1..];
    let mut params = Params::new();
    let mut clauses = vec![format!("{NODE_VAR}: {}", node.name)];
    clauses.extend(filter_clauses(
        schema,
        &node.name,
        &node.properties,
        row,
        filters,
        &mut params,
    )?);
    let text = format!(
        "query studio_count({sig}) {{\n  match {{\n    {clauses}\n  }}\n  return {{ count({NODE_VAR}) as n }}\n}}\n",
        sig = params.signature(),
        clauses = clauses.join("\n    "),
    );
    Ok(BuiltQuery {
        name: "studio_count".into(),
        text,
        params: params.values,
        depends: Depends::rows_of(schema, &node.name, false, filters),
        seeds: None,
        empty_without: None,
    })
}

/// One node by `@id`, at most one row (spec 004: re-reading a row after a conflicting edit, and
/// the peek of a node opened by id).
pub fn node_by_id(
    schema: &SchemaModel,
    type_name: &str,
    id: &str,
) -> Result<BuiltQuery, BuildError> {
    Ok(one_by_id(node(schema, type_name)?, id, "studio_node", "$n"))
}

/// One node by `@id` as its history reads it at each commit (spec 046): at most one row, the
/// node's object (`n`) with its non-Blob properties. Named apart from the page's read, so the
/// ledger tells the two apart.
pub fn history_node(
    schema: &SchemaModel,
    type_name: &str,
    id: &str,
) -> Result<BuiltQuery, BuildError> {
    Ok(one_by_id(
        node(schema, type_name)?,
        id,
        "node_history_node",
        "$n",
    ))
}

/// The edges of node `id` through one relationship group as its history reads them at each
/// commit (spec 046): each edge's id (`edge`) and its other end's (`id`), by edge id, at most
/// `limit` rows. An edge without a key is never updated (T16), so its id says all a commit did
/// to it; a keyed edge is changed in place by an upsert under the same id, so its properties
/// outside the key ([`EdgeType::changed_in_place`]) are read too, each as `v_<name>`.
pub fn history_edges(
    schema: &SchemaModel,
    type_name: &str,
    group: &RelationshipGroup,
    id: &str,
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    let Some(edge) = schema.edge(&group.edge) else {
        return Err(BuildError::UnknownEdge(group.edge.clone()));
    };
    let mut params = Params::new();
    let id_param = params.add("id", "String", Value::String(id.to_owned()));
    let values: String = edge
        .changed_in_place()
        .iter()
        .map(|p| format!(", $e.{} as v_{}", p.name, p.name))
        .collect();
    let text = format!(
        "query node_history_edges({sig}) {{\n  match {{\n    $n: {ty}\n    $n.@id = {id_param}\n    {traversal}\n  }}\n  return {{ $e.@id as edge, $m.@id as id{values} }}\n  order {{ $e.@id asc }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        ty = node.name,
        traversal = traversal_clause(group, Some("e")),
    );
    Ok(BuiltQuery {
        name: "node_history_edges".into(),
        text,
        params: params.values,
        depends: Depends::Unknown,
        seeds: None,
        empty_without: None,
    })
}

/// Query `name`: the node of `node`'s type whose `@id` is `id`, at most one row, returning
/// `returns`.
fn one_by_id(node: &NodeType, id: &str, name: &str, returns: &str) -> BuiltQuery {
    let mut params = Params::new();
    let id_param = params.add("id", "String", Value::String(id.to_owned()));
    let text = format!(
        "query {name}({sig}) {{\n  match {{\n    $n: {ty}\n    $n.@id = {id_param}\n  }}\n  return {{ {returns} }}\n  limit 1\n}}\n",
        sig = params.signature(),
        ty = node.name,
    );
    BuiltQuery {
        name: name.into(),
        text,
        params: params.values,
        depends: Depends::Node {
            type_name: node.name.clone(),
            id: id.to_owned(),
        },
        seeds: None,
        empty_without: None,
    }
}

/// Nodes of one type by `@id`, in one read, with only `properties`: a row for each that exists,
/// its `id` and each property in its [`field_column`]. A bulk edit compares the values it was
/// read at without the nodes' other properties.
pub fn nodes_fields_by_id(
    schema: &SchemaModel,
    type_name: &str,
    ids: &[String],
    properties: &[String],
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    let mut columns = vec!["$n.@id as id".to_owned()];
    for name in properties {
        let property = property(node, name)?;
        // Blob and Vector values are read on their own, never in a projection.
        if !property.projectable() {
            return Err(BuildError::NotEditable(property.name.clone()));
        }
        columns.push(format!(
            "$n.{} as {}",
            property.name,
            field_column(&property.name)
        ));
    }
    let depends = Depends::Types {
        nodes: vec![node.name.clone()],
        edges: Vec::new(),
    };
    let mut params = Params::new();
    let wanted = params.add("ids", "[String]", Value::from(ids.to_vec()));
    let text = format!(
        "query studio_nodes_fields({sig}) {{\n  match {{\n    $n: {ty}\n    $n.@id in {wanted}\n  }}\n  return {{ {columns} }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        ty = node.name,
        columns = columns.join(", "),
        limit = ids.len().max(1),
    );
    Ok(BuiltQuery {
        name: "studio_nodes_fields".into(),
        text,
        params: params.values,
        depends,
        seeds: None,
        empty_without: None,
    })
}

/// Nodes of one type by `@id`, whole, in one read ordered by `@id`: a set of listed rows read a
/// page at a time (spec 035, a gallery of the rows picked in a table). A row each that exists.
pub fn nodes_by_ids(
    schema: &SchemaModel,
    type_name: &str,
    ids: &[String],
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    let mut params = Params::new();
    let wanted = params.add("ids", "[String]", Value::from(ids.to_vec()));
    let text = format!(
        "query studio_nodes_by_id({sig}) {{\n  match {{\n    $n: {ty}\n    $n.@id in {wanted}\n  }}\n  return {{ $n }}\n  order {{ $n.@id asc }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        ty = node.name,
        limit = ids.len().max(1),
    );
    Ok(BuiltQuery {
        name: "studio_nodes_by_id".into(),
        text,
        params: params.values,
        depends: Depends::Types {
            nodes: vec![node.name.clone()],
            edges: Vec::new(),
        },
        seeds: None,
        empty_without: None,
    })
}

/// The column a property is read into by [`node_fields_by_id`], [`nodes_fields_by_id`] and
/// [`node_page_fields`].
pub fn field_column(property: &str) -> String {
    format!("v_{property}")
}

/// `$n.@id as id`, then each property but those in `without` and those a projection cannot
/// read (Blob, vector) into its [`field_column`].
fn field_columns(node: &NodeType, without: &[String]) -> String {
    let mut columns = vec!["$n.@id as id".to_owned()];
    columns.extend(
        node.properties
            .iter()
            .filter(|p| p.projectable() && !without.contains(&p.name))
            .map(|p| format!("$n.{} as {}", p.name, field_column(&p.name))),
    );
    columns.join(", ")
}

/// One node by `@id` as columns: `id`, then [`field_column`] for every property but those in
/// `without` and those a projection cannot read (Blob, vector). A read at a commit made before
/// a property was added, or renamed, is refused for `return { $n }`; this reads the rest.
pub fn node_fields_by_id(
    schema: &SchemaModel,
    type_name: &str,
    id: &str,
    without: &[String],
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    let columns = field_columns(node, without);
    Ok(one_by_id(node, id, "studio_node_fields", &columns))
}

/// A read that returns no rows, sent only for the commit its answer names: a branch's head
/// when it is read at the branch. `None` when the schema has no node type to match.
pub fn head_probe(schema: &SchemaModel) -> Option<BuiltQuery> {
    let node = schema.nodes.first()?;
    let text = format!(
        "query studio_head() {{\n  match {{\n    $n: {ty}\n  }}\n  return {{ $n.@id }}\n  limit 0\n}}\n",
        ty = node.name,
    );
    Some(BuiltQuery {
        name: "studio_head".into(),
        text,
        params: Map::new(),
        depends: Depends::Unknown,
        seeds: None,
        empty_without: None,
    })
}

fn edge<'a>(schema: &'a SchemaModel, name: &str) -> Result<&'a EdgeType, BuildError> {
    schema
        .edge(name)
        .ok_or_else(|| BuildError::UnknownEdge(name.to_owned()))
}

/// Along `edge` in `direction` from the node bound to `near` to the one bound to `far`: the
/// near end's type, the far end's, and the hop between them.
fn hop<'a>(
    edge: &'a EdgeType,
    direction: Direction,
    near: &str,
    far: &str,
) -> (&'a str, &'a str, String) {
    let (near_type, far_type) = match direction {
        Direction::Outgoing => (&edge.from, &edge.to),
        Direction::Incoming => (&edge.to, &edge.from),
    };
    (
        near_type,
        far_type,
        oriented(direction, near, &edge.traversal(), far),
    )
}

/// The traversal a relationship key names, from `near` (the row) to `far` (the related record),
/// written as a query writes it: `$n attended $r`, or `$r knows $n` for an incoming key, the
/// edge quoted where its name is a reserved word.
pub fn relationship_traversal(key: &str, near: &str, far: &str) -> Option<String> {
    let (direction, edge) = parse_relationship_key(key)?;
    Some(oriented(
        direction,
        near,
        &crate::schema::traversal_token(edge),
        far,
    ))
}

/// A traversal from `near` to `far` along `edge` (its token, with any `$e:` binding), written
/// in the edge's own direction.
fn oriented(direction: Direction, near: &str, edge: &str, far: &str) -> String {
    match direction {
        Direction::Outgoing => format!("{near} {edge} {far}"),
        Direction::Incoming => format!("{far} {edge} {near}"),
    }
}

/// The column an edge property is returned under by [`edge_page_without`] and [`neighbours`].
pub fn edge_property_column(property: &str) -> String {
    format!("e_{property}")
}

/// [`edge_page_without`] leaving nothing out.
#[cfg(test)]
pub fn edge_page(
    schema: &SchemaModel,
    edge_name: &str,
    filters: &[Filter],
    sort: Option<&Sort>,
    start: &PageStart,
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    edge_page_without(schema, edge_name, filters, sort, start, limit, &[])
}

/// A page of an edge type's rows, without the properties in `without`: for a commit made before
/// they were added or renamed.
pub fn edge_page_without(
    schema: &SchemaModel,
    edge_name: &str,
    filters: &[Filter],
    sort: Option<&Sort>,
    start: &PageStart,
    limit: u32,
    without: &[String],
) -> Result<BuiltQuery, BuildError> {
    let edge = edge(schema, edge_name)?;
    let (sent, sort, empty) = page_without(filters, sort, start, without);
    let limit = if empty { 0 } else { limit };
    let mut params = Params::new();
    let row = &EDGE_VAR[1..];
    let (keyset, order) = keyset(row, &edge.name, &edge.properties, sort, start, &mut params)?;
    let mut clauses = vec![
        format!("$a: {}", edge.from),
        format!("$a {EDGE_VAR}:{} $b", edge.traversal()),
    ];
    clauses.extend(keyset);
    clauses.extend(filter_clauses(
        schema,
        &edge.name,
        &edge.properties,
        row,
        &sent,
        &mut params,
    )?);
    let mut columns = vec![
        format!("{EDGE_VAR}.@id as edge_id"),
        "$a.@id as from_id".to_owned(),
        "$b.@id as to_id".to_owned(),
    ];
    for property in edge
        .properties
        .iter()
        .filter(|p| p.projectable() && !without.contains(&p.name))
    {
        columns.push(format!(
            "{EDGE_VAR}.{} as {}",
            property.name,
            edge_property_column(&property.name)
        ));
    }
    let text = format!(
        "query studio_edge_page({sig}) {{\n  match {{\n    {clauses}\n  }}\n  return {{ {columns} }}\n  order {{ {order} }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        clauses = clauses.join("\n    "),
        columns = columns.join(", "),
    );
    Ok(BuiltQuery {
        name: "studio_edge_page".into(),
        text,
        params: params.values,
        depends: Depends::rows_of(schema, &edge.name, true, filters),
        seeds: None,
        empty_without: None,
    })
}

/// How many edges of a type match the filters. An edge binding cannot be counted bare, so this
/// counts its `@id`.
pub fn edge_count(
    schema: &SchemaModel,
    edge_name: &str,
    filters: &[Filter],
) -> Result<BuiltQuery, BuildError> {
    let edge = edge(schema, edge_name)?;
    let mut params = Params::new();
    let mut clauses = vec![
        format!("$a: {}", edge.from),
        format!("$a {EDGE_VAR}:{} $b", edge.traversal()),
    ];
    clauses.extend(filter_clauses(
        schema,
        &edge.name,
        &edge.properties,
        &EDGE_VAR[1..],
        filters,
        &mut params,
    )?);
    let text = format!(
        "query studio_edge_count({sig}) {{\n  match {{\n    {clauses}\n  }}\n  return {{ count({EDGE_VAR}.@id) as n }}\n}}\n",
        sig = params.signature(),
        clauses = clauses.join("\n    "),
    );
    Ok(BuiltQuery {
        name: "studio_edge_count".into(),
        text,
        params: params.values,
        depends: Depends::rows_of(schema, &edge.name, true, filters),
        seeds: None,
        empty_without: None,
    })
}

/// How many rows of a node or edge type matching the filters hold each value of a property, by
/// value (spec 004, group-by). Columns: `value`, absent for rows without one, and `n`. At most
/// `limit` values.
pub fn value_counts(
    schema: &SchemaModel,
    type_name: &str,
    edge_table: bool,
    filters: &[Filter],
    property_name: &str,
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    let mut params = Params::new();
    let (var, counted, mut clauses, properties, owner) = if edge_table {
        let edge = edge(schema, type_name)?;
        (
            &EDGE_VAR[1..],
            format!("{EDGE_VAR}.@id"),
            vec![
                format!("$a: {}", edge.from),
                format!("$a {EDGE_VAR}:{} $b", edge.traversal()),
            ],
            edge.properties.as_slice(),
            edge.name.clone(),
        )
    } else {
        let node = node(schema, type_name)?;
        (
            &NODE_VAR[1..],
            NODE_VAR.to_owned(),
            vec![format!("{NODE_VAR}: {}", node.name)],
            node.properties.as_slice(),
            node.name.clone(),
        )
    };
    let property = properties
        .iter()
        .find(|p| p.name == property_name && GroupBy::allowed(p))
        .ok_or_else(|| BuildError::UnknownProperty {
            type_name: owner.clone(),
            property: property_name.to_owned(),
        })?;
    clauses.extend(filter_clauses(
        schema,
        &owner,
        properties,
        var,
        filters,
        &mut params,
    )?);
    let text = format!(
        "query studio_value_counts({sig}) {{\n  match {{\n    {clauses}\n  }}\n  return {{ ${var}.{prop} as value, count({counted}) as n }}\n  order {{ value asc }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        clauses = clauses.join("\n    "),
        prop = property.name,
    );
    Ok(BuiltQuery {
        name: "studio_value_counts".into(),
        text,
        params: params.values,
        depends: Depends::rows_counted_by(schema, type_name, edge_table, filters, property_name),
        seeds: None,
        empty_without: None,
    })
}

/// How many filtered rows of a node type each neighbour through one relationship has (spec 004,
/// grouping by a relationship: "people by company"). Columns: `value` (the neighbour's
/// `@id`), `label` when the neighbour's type has a label other than its key, and `n`. A row
/// with no neighbour has no group here; [`node_count`] with a "has none" filter counts those. A
/// row related to two neighbours counts in both.
pub fn neighbour_counts(
    schema: &SchemaModel,
    type_name: &str,
    filters: &[Filter],
    key: &str,
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    // The row variable, bare, as the clause builders take it.
    let row = &NODE_VAR[1..];
    let (direction, edge_name) =
        parse_relationship_key(key).ok_or_else(|| BuildError::UnknownEdge(key.to_owned()))?;
    let edge = edge(schema, edge_name)?;
    let (_, other_type, hop) = hop(edge, direction, NODE_VAR, "$g");
    let other = self::node(schema, other_type)?;
    let mut params = Params::new();
    let mut clauses = vec![format!("{NODE_VAR}: {}", node.name)];
    clauses.extend(filter_clauses(
        schema,
        &node.name,
        &node.properties,
        row,
        filters,
        &mut params,
    )?);
    clauses.push(format!("$g: {}", other.name));
    clauses.push(hop);
    let label = other
        .label_property()
        .filter(|label| Some(*label) != other.key.as_deref());
    let (label_column, order) = match label {
        Some(label) => (
            format!(", $g.{label} as label"),
            "label asc, value asc".to_owned(),
        ),
        None => (String::new(), "value asc".to_owned()),
    };
    let text = format!(
        "query studio_value_counts({sig}) {{\n  match {{\n    {clauses}\n  }}\n  return {{ $g.@id as value{label_column}, count({NODE_VAR}) as n }}\n  order {{ {order} }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        clauses = clauses.join("\n    "),
    );
    Ok(BuiltQuery {
        name: "studio_value_counts".into(),
        text,
        params: params.values,
        depends: Depends::rows_counted_by(schema, type_name, false, filters, key),
        seeds: None,
        empty_without: None,
    })
}

/// How many filtered rows of a node type have a neighbour with each value of one of its
/// properties (spec 004, grouping by a neighbour's property: "people by the city of their
/// company"). A row counts once per value, however many of its neighbours hold it (`count`
/// of distinct rows). Neighbours without a value are left out; the rows with no value at all
/// are an "is empty" count. Columns: `value`, `n`.
pub fn neighbour_value_counts(
    schema: &SchemaModel,
    type_name: &str,
    filters: &[Filter],
    key: &str,
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    let GroupKey::NeighbourProperty {
        direction,
        edge: edge_name,
        property: property_name,
    } = parse_group_key(key)
    else {
        return Err(BuildError::UnknownEdge(key.to_owned()));
    };
    let node = node(schema, type_name)?;
    // The row variable, bare, as the clause builders take it.
    let row = &NODE_VAR[1..];
    let edge = edge(schema, edge_name)?;
    let (_, other_type, hop) = hop(edge, direction, NODE_VAR, "$g");
    let other = self::node(schema, other_type)?;
    let property = other
        .properties
        .iter()
        .find(|p| p.name == property_name && GroupBy::allowed(p))
        .ok_or_else(|| BuildError::UnknownProperty {
            type_name: other.name.clone(),
            property: property_name.to_owned(),
        })?;
    let mut params = Params::new();
    let mut clauses = vec![format!("{NODE_VAR}: {}", node.name)];
    clauses.extend(filter_clauses(
        schema,
        &node.name,
        &node.properties,
        row,
        filters,
        &mut params,
    )?);
    let prop = &property.name;
    clauses.push(format!("$g: {}", other.name));
    clauses.push(hop);
    clauses.push(format!("$g.{prop} is not null"));
    let text = format!(
        "query studio_value_counts({sig}) {{\n  match {{\n    {clauses}\n  }}\n  return {{ $g.{prop} as value, count(distinct {NODE_VAR}) as n }}\n  order {{ value asc }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        clauses = clauses.join("\n    "),
    );
    Ok(BuiltQuery {
        name: "studio_value_counts".into(),
        text,
        params: params.values,
        depends: Depends::rows_counted_by(schema, type_name, false, filters, key),
        seeds: None,
        empty_without: None,
    })
}

/// How many filtered rows of an edge type have each value of a property of one of their ends
/// (spec 004: "jobs by the city of the company"). An edge has one of each end, so it counts
/// once; ends without a value are counted as the null value. Columns: `value`, `n`.
pub fn endpoint_value_counts(
    schema: &SchemaModel,
    edge_name: &str,
    filters: &[Filter],
    key: &str,
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    let GroupKey::EndpointProperty {
        end,
        property: property_name,
    } = parse_group_key(key)
    else {
        return Err(BuildError::UnknownProperty {
            type_name: edge_name.to_owned(),
            property: key.to_owned(),
        });
    };
    let edge = edge(schema, edge_name)?;
    let (end_var, end_type) = match end {
        EdgeEnd::From => ("a", &edge.from),
        EdgeEnd::To => ("b", &edge.to),
    };
    let end_node = node(schema, end_type)?;
    let property = end_node
        .properties
        .iter()
        .find(|p| p.name == property_name && GroupBy::allowed(p))
        .ok_or_else(|| BuildError::UnknownProperty {
            type_name: end_node.name.clone(),
            property: property_name.to_owned(),
        })?;
    let mut params = Params::new();
    let mut clauses = vec![
        format!("$a: {}", edge.from),
        format!("$a {EDGE_VAR}:{} $b", edge.traversal()),
    ];
    clauses.extend(filter_clauses(
        schema,
        &edge.name,
        &edge.properties,
        &EDGE_VAR[1..],
        filters,
        &mut params,
    )?);
    let text = format!(
        "query studio_value_counts({sig}) {{\n  match {{\n    {clauses}\n  }}\n  return {{ ${end_var}.{prop} as value, count({EDGE_VAR}.@id) as n }}\n  order {{ value asc }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        clauses = clauses.join("\n    "),
        prop = property.name,
    );
    Ok(BuiltQuery {
        name: "studio_value_counts".into(),
        text,
        params: params.values,
        depends: Depends::rows_counted_by(schema, edge_name, true, filters, key),
        seeds: None,
        empty_without: None,
    })
}

fn traversal_clause(group: &RelationshipGroup, edge_var: Option<&str>) -> String {
    let edge = match edge_var {
        Some(var) => format!("${var}:{}", traversal_token(&group.edge)),
        None => traversal_token(&group.edge),
    };
    oriented(group.direction, "$n", &edge, "$m")
}

/// How many edges a node has through one relationship group: more than its neighbours when
/// two edges reach one of them (a person rehired by one company). The peek lists every edge,
/// so each can be removed, and counts them so. Column: `n`.
pub fn edge_degree(
    schema: &SchemaModel,
    node_type: &str,
    group: &RelationshipGroup,
    id: &str,
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, node_type)?;
    schema
        .edge(&group.edge)
        .ok_or_else(|| BuildError::UnknownEdge(group.edge.clone()))?;
    let depends = Depends::EdgesAt {
        edge: group.edge.clone(),
        nodes: vec![id.to_owned()],
        listed: None,
    };
    let mut params = Params::new();
    let id = params.add("id", "String", Value::String(id.to_owned()));
    let text = format!(
        "query studio_edge_degree({sig}) {{\n  match {{\n    $n: {ty}\n    $n.@id = {id}\n    {traversal}\n  }}\n  return {{ count($e.@id) as n }}\n}}\n",
        sig = params.signature(),
        ty = node.name,
        traversal = traversal_clause(group, Some("e")),
    );
    Ok(BuiltQuery {
        name: "studio_edge_degree".into(),
        text,
        params: params.values,
        depends,
        seeds: None,
        empty_without: None,
    })
}

/// How many neighbours each node of a page has through a relationship group (spec 004,
/// relationship columns). Columns: `id`, `n`; a node with none has no row.
pub fn page_degrees(
    schema: &SchemaModel,
    node_type: &str,
    group: &RelationshipGroup,
    ids: &[String],
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, node_type)?;
    schema
        .edge(&group.edge)
        .ok_or_else(|| BuildError::UnknownEdge(group.edge.clone()))?;
    let node_ids = ids.to_vec();
    let depends = Depends::EdgesAt {
        edge: group.edge.clone(),
        nodes: node_ids.clone(),
        listed: None,
    };
    let mut params = Params::new();
    let ids = params.add("ids", "[String]", Value::from(ids.to_vec()));
    let text = format!(
        "query studio_page_degrees({sig}) {{\n  match {{\n    $n: {ty}\n    $n.@id in {ids}\n    {traversal}\n  }}\n  return {{ $n.@id as id, count($m) as n }}\n}}\n",
        sig = params.signature(),
        ty = node.name,
        traversal = traversal_clause(group, None),
    );
    Ok(BuiltQuery {
        name: "studio_page_degrees".into(),
        text,
        params: params.values,
        depends,
        seeds: Some(Seeds::Degrees {
            type_name: node.name.clone(),
            group: group.clone(),
            ids: node_ids,
        }),
        empty_without: None,
    })
}

/// The first neighbours of a page's nodes through a relationship group, for the column's
/// chips: `id`, `other`, then `label` when the other type has one. At most `limit` rows in all,
/// by node then neighbour; a node past the limit shows its count alone.
pub fn page_neighbours(
    schema: &SchemaModel,
    node_type: &str,
    group: &RelationshipGroup,
    ids: &[String],
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, node_type)?;
    schema
        .edge(&group.edge)
        .ok_or_else(|| BuildError::UnknownEdge(group.edge.clone()))?;
    let other = self::node(schema, &group.other_type)?;
    let depends = Depends::EdgesAt {
        edge: group.edge.clone(),
        nodes: ids.to_vec(),
        listed: Some((other.name.clone(), "other".to_owned())),
    };
    let mut params = Params::new();
    let ids = params.add("ids", "[String]", Value::from(ids.to_vec()));
    let mut columns = vec!["$n.@id as id".to_owned(), "$m.@id as other".to_owned()];
    if let Some(label) = other.label_property()
        && Some(label) != other.key.as_deref()
    {
        columns.push(format!("$m.{label} as label"));
    }
    let text = format!(
        "query studio_page_neighbours({sig}) {{\n  match {{\n    $n: {ty}\n    $n.@id in {ids}\n    {traversal}\n  }}\n  return {{ {columns} }}\n  order {{ $n.@id asc, $m.@id asc }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        ty = node.name,
        traversal = traversal_clause(group, None),
        columns = columns.join(", "),
    );
    Ok(BuiltQuery {
        name: "studio_page_neighbours".into(),
        text,
        params: params.values,
        depends,
        seeds: None,
        empty_without: None,
    })
}

/// The same relationship seen from the other end: from a `node_type` row to its neighbours,
/// back from a neighbour to `node_type` rows.
pub fn reversed(group: &RelationshipGroup, node_type: &str) -> RelationshipGroup {
    RelationshipGroup {
        edge: group.edge.clone(),
        direction: group.direction.reversed(),
        other_type: node_type.to_owned(),
    }
}

/// Where a grouping property lives: on the neighbour, or on the edge that reaches it; or the
/// neighbours are grouped by a relationship of their own ("people Ada knows, by company"),
/// whose key the property holds (`out:WorksAt`) and whose other end is each value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupOn {
    Node,
    Edge,
    Relationship,
}

/// A property a relationship group's neighbours are grouped by in the tree (spec 005).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GroupBy {
    pub on: GroupOn,
    pub property: String,
}

impl GroupBy {
    /// Whether neighbours can be grouped by a property: one value per row that can repeat
    /// (text, enum, Bool, integer or date), and not the key, which never repeats.
    pub fn allowed(property: &Property) -> bool {
        !property.list
            && !property.is_key
            && matches!(
                property.kind,
                ScalarKind::Text | ScalarKind::Bool | ScalarKind::Integer | ScalarKind::Date
            )
    }

    /// How a choice reads: the property's name, or the relationship as `worksAt →`.
    pub fn label(&self) -> String {
        match self.on {
            GroupOn::Relationship => {
                relationship_label(&self.property).unwrap_or_else(|| self.property.clone())
            }
            GroupOn::Node | GroupOn::Edge => self.property.clone(),
        }
    }

    /// Whether [`GroupBy::choices`] offers anything, without building them.
    pub fn has_choices(schema: &SchemaModel, group: &RelationshipGroup) -> bool {
        let node = schema
            .node(&group.other_type)
            .map(|node| node.properties.as_slice())
            .unwrap_or_default();
        let edge = schema
            .edge(&group.edge)
            .map(|edge| edge.properties.as_slice())
            .unwrap_or_default();
        node.iter().chain(edge).any(Self::allowed)
            || !schema.relationships_of(&group.other_type).is_empty()
    }

    /// What a group's neighbours can be grouped by: the other type's properties, then the
    /// edge's, in schema order, then the other type's relationships.
    pub fn choices(schema: &SchemaModel, group: &RelationshipGroup) -> Vec<GroupBy> {
        let node = schema
            .node(&group.other_type)
            .map(|node| node.properties.as_slice())
            .unwrap_or_default();
        let edge = schema
            .edge(&group.edge)
            .map(|edge| edge.properties.as_slice())
            .unwrap_or_default();
        let pick = |on: GroupOn, properties: &[Property]| -> Vec<GroupBy> {
            properties
                .iter()
                .filter(|property| Self::allowed(property))
                .map(|property| GroupBy {
                    on,
                    property: property.name.clone(),
                })
                .collect()
        };
        let mut choices = pick(GroupOn::Node, node);
        choices.extend(pick(GroupOn::Edge, edge));
        choices.extend(
            schema
                .relationships_of(&group.other_type)
                .iter()
                .map(|relationship| GroupBy {
                    on: GroupOn::Relationship,
                    property: relationship_key(relationship),
                }),
        );
        choices
    }

    /// [`Self::choices`] in the sections a menu shows them in, each under its heading: the
    /// other type's properties (its name), the edge's (the edge's name), then the other type's
    /// relationships. A section with no choice is left out.
    pub fn sections(
        schema: &SchemaModel,
        group: &RelationshipGroup,
    ) -> Vec<(String, Vec<GroupBy>)> {
        let choices = Self::choices(schema, group);
        [
            (GroupOn::Node, group.other_type.clone()),
            (GroupOn::Edge, group.edge.clone()),
            (
                GroupOn::Relationship,
                format!("{}'s relationships", group.other_type),
            ),
        ]
        .into_iter()
        .map(|(on, heading)| {
            let section = choices.iter().filter(|by| by.on == on).cloned().collect();
            (heading, section)
        })
        .filter(|(_, section): &(String, Vec<GroupBy>)| !section.is_empty())
        .collect()
    }

    /// For a grouping by the neighbours' relationship, the node type its values are, whose
    /// label names them ([`neighbour_values`]); none for a grouping by a property.
    pub fn value_type<'a>(
        &self,
        schema: &'a SchemaModel,
        group: &RelationshipGroup,
    ) -> Option<&'a NodeType> {
        (self.on == GroupOn::Relationship)
            .then(|| self.hop(schema, group).ok())
            .flatten()
            .map(|(other, _)| other)
    }

    /// For a grouping by the neighbours' relationship: the type at its other end, and the hop
    /// from a neighbour `$m` to a value `$v`.
    fn hop<'a>(
        &self,
        schema: &'a SchemaModel,
        group: &RelationshipGroup,
    ) -> Result<(&'a NodeType, String), BuildError> {
        let unknown = || BuildError::UnknownEdge(self.property.clone());
        let (direction, edge_name) = parse_relationship_key(&self.property).ok_or_else(unknown)?;
        let edge = edge(schema, edge_name)?;
        let (from, other, hop) = self::hop(edge, direction, "$m", "$v");
        if from != group.other_type {
            return Err(unknown());
        }
        Ok((self::node(schema, other)?, hop))
    }

    fn resolve<'a>(
        &self,
        schema: &'a SchemaModel,
        group: &RelationshipGroup,
    ) -> Result<&'a Property, BuildError> {
        let (owner, properties) = match self.on {
            GroupOn::Relationship => {
                return Err(BuildError::UnknownProperty {
                    type_name: group.other_type.clone(),
                    property: self.property.clone(),
                });
            }
            GroupOn::Node => {
                let node = self::node(schema, &group.other_type)?;
                (&node.name, node.properties.as_slice())
            }
            GroupOn::Edge => {
                let edge = schema
                    .edge(&group.edge)
                    .ok_or_else(|| BuildError::UnknownEdge(group.edge.clone()))?;
                (&edge.name, edge.properties.as_slice())
            }
        };
        properties
            .iter()
            .find(|property| property.name == self.property && Self::allowed(property))
            .ok_or_else(|| BuildError::UnknownProperty {
                type_name: owner.clone(),
                property: self.property.clone(),
            })
    }

    /// The property as the neighbour queries spell it: `$m.title` or `$e.role`; for a
    /// relationship, the node at its other end, `$v.@id`.
    fn target(&self) -> String {
        match self.on {
            GroupOn::Node => format!("$m.{}", self.property),
            GroupOn::Edge => format!("$e.{}", self.property),
            GroupOn::Relationship => "$v.@id".to_owned(),
        }
    }
}

/// What narrows a page of neighbours: ids or labels matching a text, and one value of the
/// property the group is grouped by (`Value::Null` for neighbours without one).
#[derive(Debug, Clone, Copy, Default)]
pub struct Narrow<'a> {
    pub search: Option<&'a str>,
    pub value: Option<(&'a GroupBy, &'a Value)>,
    /// Filters on the neighbours themselves (spec 005, "Filtering a relationship's
    /// neighbours"): a property of the other type, or one of its relationships.
    pub filters: &'a [Filter],
    /// An order of the neighbours by a property of the other type, and where its page starts
    /// (spec 005, "Sorting a relationship's neighbours"): the neighbours with a value in that
    /// order, then those without one by id, as the table pages a sort ([`PageStart`]). The
    /// `after` a page is asked with is then not read.
    pub sort: Option<(&'a Sort, &'a PageStart)>,
}

/// Where a page of neighbours starts: after a neighbour and every edge to it, as the tree reads
/// a neighbour once however many edges reach it; or after one edge, as the peek reads every
/// edge, so a second edge to the same neighbour is not skipped.
#[derive(Debug, Clone, Copy)]
pub enum After<'a> {
    Neighbour(&'a str),
    Edge { neighbour: &'a str, edge: &'a str },
}

/// One page of a node's neighbours through a relationship group, with the neighbour's label
/// and the edge's properties (spec 005), one row an edge, by neighbour and then edge. Columns:
/// `id`, `edge_id` (the edge's own id), `label` (when the other type has one), then
/// `e_<property>` for each projectable edge property.
pub fn neighbours(
    schema: &SchemaModel,
    node_type: &str,
    group: &RelationshipGroup,
    id: &str,
    after: Option<After<'_>>,
    narrow: Narrow<'_>,
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    neighbours_without_properties(schema, node_type, group, id, after, narrow, limit, &[])
}

/// [`neighbours`] without the properties in `without`, each named with its owner, the other
/// node type (its label) or the edge type: for a commit made before they were added or
/// renamed.
#[allow(clippy::too_many_arguments)]
pub fn neighbours_without_properties(
    schema: &SchemaModel,
    node_type: &str,
    group: &RelationshipGroup,
    id: &str,
    after: Option<After<'_>>,
    narrow: Narrow<'_>,
    limit: u32,
    without: &[(String, String)],
) -> Result<BuiltQuery, BuildError> {
    let left_out =
        |owner: &str, property: &str| without.iter().any(|(o, p)| o == owner && p == property);
    let node = node(schema, node_type)?;
    let edge = schema
        .edge(&group.edge)
        .ok_or_else(|| BuildError::UnknownEdge(group.edge.clone()))?;
    let other = self::node(schema, &group.other_type)?;
    // A narrowed or ordered list depends on what the neighbours hold too.
    let depends = if narrow.search.is_none_or(str::is_empty)
        && narrow.value.is_none()
        && narrow.filters.is_empty()
        && narrow.sort.is_none()
    {
        Depends::EdgesAt {
            edge: group.edge.clone(),
            nodes: vec![id.to_owned()],
            listed: Some((other.name.clone(), "id".to_owned())),
        }
    } else {
        Depends::neighbours_narrowed(
            schema,
            group,
            narrow.value.map(|(by, _)| by),
            narrow.filters,
        )
    };
    // The first page, narrowed by nothing but its limit, matches what `page_degrees` counts.
    let unnarrowed = after.is_none()
        && narrow.search.is_none_or(str::is_empty)
        && narrow.value.is_none()
        && narrow.filters.is_empty()
        && narrow.sort.is_none();
    let node_id = id.to_owned();
    let mut params = Params::new();
    let id = params.add("id", "String", Value::String(id.to_owned()));
    // A sorted page starts where its keyset says, and orders by the property, then the
    // neighbour and the edge.
    let sorted = match narrow.sort {
        Some((sort, start)) => {
            let (clauses, order) = keyset(
                "m",
                &other.name,
                &other.properties,
                Some(sort),
                start,
                &mut params,
            )?;
            Some((clauses, order, sort.property.clone()))
        }
        None => None,
    };
    // The first page names no neighbour to come after ([`id_after`]).
    let after = after.filter(|_| sorted.is_none()).map(|after| match after {
        After::Neighbour(neighbour) => id_after("m", neighbour, &mut params),
        After::Edge { neighbour, edge } => {
            let after = params.add("after", "String", Value::String(neighbour.to_owned()));
            let edge = params.add("after_edge", "String", Value::String(edge.to_owned()));
            format!("($m.@id > {after} or ($m.@id = {after} and $e.@id > {edge}))")
        }
    });
    // The edge's own id too, which removing one relationship names.
    let mut columns = vec!["$m.@id as id".to_owned(), "$e.@id as edge_id".to_owned()];
    if let Some(label) = other.label_property()
        && Some(label) != other.key.as_deref()
        && !left_out(&other.name, label)
    {
        columns.push(format!("$m.{label} as label"));
    }
    for property in edge
        .properties
        .iter()
        .filter(|p| p.projectable() && !left_out(&edge.name, &p.name))
    {
        columns.push(format!(
            "$e.{} as {}",
            property.name,
            edge_property_column(&property.name)
        ));
    }
    // A sorted page names the value it is ordered by, so the next page starts after it.
    if let Some((_, _, property)) = &sorted {
        columns.push(format!("$m.{property} as sort_value"));
    }
    let mut extra = after
        .map(|after| format!("\n    {after}"))
        .unwrap_or_default();
    for clause in sorted.iter().flat_map(|(clauses, _, _)| clauses) {
        extra.push_str(&format!("\n    {clause}"));
    }
    // A search narrows the neighbours to those whose id or searched properties hold every
    // word of the text (spec 031), as a type's server search does.
    if let Some(text) = narrow.search.filter(|text| !text.trim().is_empty()) {
        let properties = searched_properties(other);
        extra.push_str(&format!(
            "\n    {}",
            text_match("m", &properties, text, &mut params)
        ));
    }
    if let Some((by, value)) = narrow.value {
        let clause = if by.on == GroupOn::Relationship {
            // The neighbours related to the value, or to nothing through that relationship.
            let (other, hop) = by.hop(schema, group)?;
            let mut body = vec![format!("$v: {}", other.name), hop];
            if !value.is_null() {
                let value = params.add("value", "String", value.clone());
                body.push(format!("$v.@id = {value}"));
            }
            format!(
                "{} {{\n      {}\n    }}",
                if value.is_null() { "not" } else { "exists" },
                body.join("\n      ")
            )
        } else {
            let property = by.resolve(schema, group)?;
            if value.is_null() {
                format!("{} is null", by.target())
            } else {
                let value = params.add("value", &property.param_type(false), value.clone());
                format!("{} = {value}", by.target())
            }
        };
        extra.push_str(&format!("\n    {clause}"));
    }
    for clause in neighbour_filter_clauses(schema, other, narrow.filters, &mut params)? {
        extra.push_str(&format!("\n    {clause}"));
    }
    let order = match &sorted {
        Some((_, order, _)) => format!("{order}, $e.@id asc"),
        None => "$m.@id asc, $e.@id asc".to_owned(),
    };
    let text = format!(
        "query studio_neighbours({sig}) {{\n  match {{\n    $n: {ty}\n    $n.@id = {id}\n    {traversal}{extra}\n  }}\n  return {{ {columns} }}\n  order {{ {order} }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        ty = node.name,
        traversal = traversal_clause(group, Some("e")),
        columns = columns.join(", "),
    );
    let empty_without = unnarrowed.then(|| EmptyWithout {
        type_name: node.name.clone(),
        group: group.clone(),
        id: node_id,
        columns: columns
            .iter()
            .filter_map(|column| column.rsplit(" as ").next())
            .map(str::to_owned)
            .collect(),
    });
    Ok(BuiltQuery {
        name: "studio_neighbours".into(),
        text,
        params: params.values,
        depends,
        seeds: None,
        empty_without,
    })
}

/// How many of a node's neighbours through a relationship group have each value of a property,
/// most first, then by value (spec 005, grouping). Columns: `value`, absent where the
/// neighbours have none, and `n`. At most `limit` values.
pub fn neighbour_values(
    schema: &SchemaModel,
    node_type: &str,
    group: &RelationshipGroup,
    id: &str,
    by: &GroupBy,
    filters: &[Filter],
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, node_type)?;
    let other = self::node(schema, &group.other_type)?;
    // By a relationship of the neighbours: each value is the node at its other end, with its
    // label when its type has one; neighbours with none are counted by `neighbours_without`.
    let (hop, label) = if by.on == GroupOn::Relationship {
        let (other, hop) = by.hop(schema, group)?;
        let label = other
            .label_property()
            .filter(|label| Some(*label) != other.key.as_deref())
            .map(|label| format!(", $v.{label} as label"))
            .unwrap_or_default();
        (format!("\n    $v: {}\n    {hop}", other.name), label)
    } else {
        by.resolve(schema, group)?;
        (String::new(), String::new())
    };
    let mut params = Params::new();
    let id = params.add("id", "String", Value::String(id.to_owned()));
    let narrowed = neighbour_filter_clauses(schema, other, filters, &mut params)?
        .into_iter()
        .map(|clause| format!("\n    {clause}"))
        .collect::<String>();
    // Neighbours, each once however many edges reach it (as the tree lists them); the edge is
    // bound only when its property is what is counted by.
    let edge = (by.on == GroupOn::Edge).then_some("e");
    let text = format!(
        "query studio_neighbour_values({sig}) {{\n  match {{\n    $n: {ty}\n    $n.@id = {id}\n    {traversal}{hop}{narrowed}\n  }}\n  return {{ {target} as value{label}, count(distinct $m) as n }}\n  order {{ n desc, value asc }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        ty = node.name,
        traversal = traversal_clause(group, edge),
        target = by.target(),
    );
    Ok(BuiltQuery {
        name: "studio_neighbour_values".into(),
        text,
        params: params.values,
        depends: Depends::neighbours_narrowed(schema, group, Some(by), filters),
        seeds: None,
        empty_without: None,
    })
}

/// How many of a node's neighbours through a relationship group have none of the relationship
/// the group is grouped by (spec 005): the "no value" bucket of [`neighbour_values`], which a
/// grouped read cannot return. Column: `n`.
pub fn neighbours_without(
    schema: &SchemaModel,
    node_type: &str,
    group: &RelationshipGroup,
    id: &str,
    by: &GroupBy,
    filters: &[Filter],
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, node_type)?;
    let neighbour = self::node(schema, &group.other_type)?;
    let (other, hop) = by.hop(schema, group)?;
    let mut params = Params::new();
    let id = params.add("id", "String", Value::String(id.to_owned()));
    let narrowed = neighbour_filter_clauses(schema, neighbour, filters, &mut params)?
        .into_iter()
        .map(|clause| format!("\n    {clause}"))
        .collect::<String>();
    let text = format!(
        "query studio_neighbours_without({sig}) {{\n  match {{\n    $n: {ty}\n    $n.@id = {id}\n    {traversal}{narrowed}\n    not {{\n      $v: {other}\n      {hop}\n    }}\n  }}\n  return {{ count($m) as n }}\n}}\n",
        sig = params.signature(),
        ty = node.name,
        // Unbound, the hop finds each neighbour once, however many edges reach it.
        traversal = traversal_clause(group, None),
        other = other.name,
    );
    Ok(BuiltQuery {
        name: "studio_neighbours_without".into(),
        text,
        params: params.values,
        depends: Depends::neighbours_narrowed(schema, group, Some(by), filters),
        seeds: None,
        empty_without: None,
    })
}

/// How many neighbours one node has through a relationship group, the neighbours filtered
/// (spec 005, "Filtering a relationship's neighbours"); unfiltered, [`page_degrees`] counts
/// them for a page of nodes at once. Column: `n`.
pub fn neighbour_count(
    schema: &SchemaModel,
    node_type: &str,
    group: &RelationshipGroup,
    id: &str,
    filters: &[Filter],
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, node_type)?;
    let other = self::node(schema, &group.other_type)?;
    let mut params = Params::new();
    let id = params.add("id", "String", Value::String(id.to_owned()));
    let narrowed = neighbour_filter_clauses(schema, other, filters, &mut params)?
        .into_iter()
        .map(|clause| format!("\n    {clause}"))
        .collect::<String>();
    let text = format!(
        "query studio_neighbour_count({sig}) {{\n  match {{\n    $n: {ty}\n    $n.@id = {id}\n    {traversal}{narrowed}\n  }}\n  return {{ count($m) as n }}\n}}\n",
        sig = params.signature(),
        ty = node.name,
        traversal = traversal_clause(group, None),
    );
    Ok(BuiltQuery {
        name: "studio_neighbour_count".into(),
        text,
        params: params.values,
        depends: Depends::neighbours_narrowed(schema, group, None, filters),
        seeds: None,
        empty_without: None,
    })
}

/// The clauses of `filters` on a relationship group's neighbours, `$m`: the other type's own
/// properties and relationships ([`filter_clauses`]); a condition (`@where`) names the table's
/// row, so it is not a neighbour filter and is refused.
fn neighbour_filter_clauses(
    schema: &SchemaModel,
    other: &NodeType,
    filters: &[Filter],
    params: &mut Params,
) -> Result<Vec<String>, BuildError> {
    if filters.iter().any(|filter| filter.op == FilterOp::Expr) {
        return Err(BuildError::EmptyCondition);
    }
    filter_clauses(schema, &other.name, &other.properties, "m", filters, params)
}

/// One node's key and label, to root the relationship tree and the canvas at it (spec 005,
/// 006). Columns: `id`, then `label` when the type's label property is not its key. No row
/// means the node does not exist at the commit read.
pub fn node_label(
    schema: &SchemaModel,
    type_name: &str,
    id: &str,
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    let depends = Depends::Node {
        type_name: node.name.clone(),
        id: id.to_owned(),
    };
    let mut params = Params::new();
    let id = params.add("id", "String", Value::String(id.to_owned()));
    let mut columns = vec!["$n.@id as id".to_owned()];
    if let Some(label) = node.label_property()
        && Some(label) != node.key.as_deref()
    {
        columns.push(format!("$n.{label} as label"));
    }
    let text = format!(
        "query studio_node({sig}) {{\n  match {{\n    $n: {ty}\n    $n.@id = {id}\n  }}\n  return {{ {columns} }}\n  limit 1\n}}\n",
        sig = params.signature(),
        ty = node.name,
        columns = columns.join(", "),
    );
    Ok(BuiltQuery {
        name: "studio_node".into(),
        text,
        params: params.values,
        depends,
        seeds: None,
        empty_without: None,
    })
}

/// The labels of nodes of one type, by id, to name nodes known only by their ids (the review's
/// unchanged ends, spec 008). Columns: `id`, `label`; an id with no row does not exist at the
/// commit read. `None` when the type's label is its key, which names it already.
pub fn node_labels(
    schema: &SchemaModel,
    type_name: &str,
    ids: &[String],
) -> Result<Option<BuiltQuery>, BuildError> {
    let node = node(schema, type_name)?;
    let Some(label) = node
        .label_property()
        .filter(|label| Some(*label) != node.key.as_deref())
    else {
        return Ok(None);
    };
    let mut params = Params::new();
    let ids = params.add("ids", "[String]", Value::from(ids.to_vec()));
    let text = format!(
        "query studio_node_labels({sig}) {{\n  match {{\n    $n: {ty}\n    $n.@id in {ids}\n  }}\n  return {{ $n.@id as id, $n.{label} as label }}\n}}\n",
        sig = params.signature(),
        ty = node.name,
    );
    Ok(Some(BuiltQuery {
        name: "studio_node_labels".into(),
        text,
        params: params.values,
        depends: Depends::Types {
            nodes: vec![node.name.clone()],
            edges: Vec::new(),
        },
        seeds: None,
        empty_without: None,
    }))
}

/// The most text properties a node search reads and matches of one type
/// ([`searched_properties`]).
pub const SEARCHED_PROPERTIES: usize = 4;

/// Parts of a property's name that mark it as a way people find a node by: an address, a site,
/// a handle (spec 031, "What a search matches").
const CONTACT_WORDS: [&str; 7] = [
    "email", "mail", "website", "domain", "url", "handle", "username",
];

/// The text properties a node search matches, besides the id (spec 031): the property chosen
/// to name the type's nodes, the schema's name for them, then the type's contact-like ones
/// (an email, a website), at most [`SEARCHED_PROPERTIES`], each once. Never the key, which is
/// the id; never a property only a reserved word names.
pub fn searched_properties(node: &NodeType) -> Vec<&str> {
    let mut found: Vec<&str> = Vec::new();
    let mut add = |name: &str| {
        if Some(name) != node.key.as_deref()
            && !found.contains(&name)
            && found.len() < SEARCHED_PROPERTIES
            && crate::schema::nameable_in_where(name)
            && let Some(property) = node.property(name)
            && property.can_name()
        {
            found.push(&property.name);
        }
    };
    if let Some(label) = node.label_property() {
        add(label);
    }
    if let Some(label) = node.default_label_property() {
        add(label);
    }
    for property in node.label_candidates() {
        let name = property.name.to_lowercase();
        if CONTACT_WORDS.iter().any(|word| name.contains(word)) {
            add(&property.name);
        }
    }
    found
}

/// The column a node search names searched property `at` by: `p0`, `p1`, …, so a property
/// named `id` cannot collide with the id's column.
pub fn searched_column(at: usize) -> String {
    format!("p{at}")
}

/// The columns every node search returns: `id`, then each of [`searched_properties`] as
/// [`searched_column`].
fn searched_columns(var: &str, properties: &[&str]) -> Vec<String> {
    let mut columns = vec![format!("${var}.@id as id")];
    for (at, property) in properties.iter().enumerate() {
        columns.push(format!("${var}.{property} as {}", searched_column(at)));
    }
    columns
}

/// Every node of a type, by id, with the text of its [`searched_properties`] (spec 031, the
/// name index): at most `limit` rows, so a caller asking one more than it keeps learns the type
/// has more. Columns: `id`, `p0`, `p1`, …. It reads the type's rows alone, so it is carried to
/// a later commit that changed no node of the type.
pub fn node_index(
    schema: &SchemaModel,
    type_name: &str,
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    let properties = searched_properties(node);
    let text = format!(
        "query studio_search_index() {{\n  match {{\n    $n: {ty}\n  }}\n  return {{ {columns} }}\n  order {{ $n.@id asc }}\n  limit {limit}\n}}\n",
        ty = node.name,
        columns = searched_columns("n", &properties).join(", "),
    );
    Ok(BuiltQuery {
        name: "studio_search_index".into(),
        text,
        depends: Depends::Types {
            nodes: vec![node.name.clone()],
            edges: Vec::new(),
        },
        ..Default::default()
    })
}

/// Nodes of one type whose id or [`searched_properties`] hold every word of `text` in one of its
/// [`spellings`] (spec 031, the server's search for a type too large to hold); with no text, the
/// type's first nodes. Columns: `id`, `p0`, `p1`, …. It reads the type's rows alone.
pub fn node_search(
    schema: &SchemaModel,
    type_name: &str,
    text: &str,
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    find(schema, type_name, text, false, limit)
}

/// As [`node_search`], but the whole text is one phrase, in one of its [`spellings`]: what a
/// name typed in full, its words in order, matches, which every word on its own also matches
/// among many more nodes (`studio_find_phrase`).
pub fn node_phrase_search(
    schema: &SchemaModel,
    type_name: &str,
    text: &str,
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    find(schema, type_name, text, true, limit)
}

fn find(
    schema: &SchemaModel,
    type_name: &str,
    text: &str,
    phrase: bool,
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    let properties = searched_properties(node);
    let mut params = Params::new();
    // No text has no spelling to try, and `()` is not a filter.
    let predicate = if text.trim().is_empty() {
        String::new()
    } else {
        let words: Vec<&str> = match phrase {
            true => vec![text.trim()],
            false => text.split_whitespace().collect(),
        };
        format!(
            "\n    {}",
            words_match("n", &properties, &words, &mut params)
        )
    };
    let name = if phrase {
        "studio_find_phrase"
    } else {
        "studio_find"
    };
    let text = format!(
        "query {name}({sig}) {{\n  match {{\n    $n: {ty}{predicate}\n  }}\n  return {{ {columns} }}\n  order {{ $n.@id asc }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        ty = node.name,
        columns = searched_columns("n", &properties).join(", "),
    );
    Ok(BuiltQuery {
        name: name.into(),
        text,
        params: params.values,
        depends: Depends::Types {
            nodes: vec![node.name.clone()],
            edges: Vec::new(),
        },
        seeds: None,
        empty_without: None,
    })
}

/// Nodes of one type that Omnigraph's full-text search finds for `text` in `property`, most
/// relevant first (`search` filtered, `bm25` ordered; spec 031). The engine folds case and
/// stems words; it needs a full-text index on the property (`Property::full_text`, else `T27`).
/// Columns: `id`, `p0`, `p1`, … as [`node_search`], then `matched`, the property's text.
pub fn node_text_search(
    schema: &SchemaModel,
    type_name: &str,
    property: &str,
    text: &str,
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    let found = self::property(node, property)?;
    if !found.full_text {
        return Err(BuildError::UnknownProperty {
            type_name: node.name.clone(),
            property: property.to_owned(),
        });
    }
    let properties = searched_properties(node);
    let mut params = Params::new();
    let q = params.add("q", "String", Value::String(text.trim().to_owned()));
    let mut columns = searched_columns("n", &properties);
    columns.push(format!("$n.{property} as matched"));
    let text = format!(
        "query studio_find_text({sig}) {{\n  match {{\n    $n: {ty}\n    search($n.{property}, {q})\n  }}\n  return {{ {columns} }}\n  order {{ bm25($n.{property}, {q}) }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        ty = node.name,
        columns = columns.join(", "),
    );
    Ok(BuiltQuery {
        name: "studio_find_text".into(),
        text,
        params: params.values,
        depends: Depends::Types {
            nodes: vec![node.name.clone()],
            edges: Vec::new(),
        },
        seeds: None,
        empty_without: None,
    })
}

/// The spellings a server search tries for one word or phrase, since `contains` compares
/// exactly: as typed, lowercase, capitalized, each word capitalized, and in capitals ("mck"
/// also finds "Mck…", "MCK…").
fn spellings(word: &str) -> Vec<String> {
    let capitalize = |word: &str| {
        let mut chars = word.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
            None => String::new(),
        }
    };
    let lower = word.to_lowercase();
    // A phrase's words each capitalized ("ada lovelace" finds "Ada Lovelace").
    let words: Vec<String> = lower.split(' ').map(capitalize).collect();
    let mut found: Vec<String> = Vec::new();
    for spelling in [
        word.to_owned(),
        lower.clone(),
        capitalize(&lower),
        words.join(" "),
        word.to_uppercase(),
    ] {
        if !spelling.is_empty() && !found.contains(&spelling) {
            found.push(spelling);
        }
    }
    found
}

/// Every word of `text`, in any of its [`spellings`], in `$var`'s id or one of `properties`:
/// the words in any order, each anywhere ("bank nordhafen" finds "Nordhafen Bank AG").
fn text_match(var: &str, properties: &[&str], text: &str, params: &mut Params) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    words_match(var, properties, &words, params)
}

/// Each of `words`, in any of its [`spellings`], in `$var`'s id or one of `properties`.
fn words_match(var: &str, properties: &[&str], words: &[&str], params: &mut Params) -> String {
    let mut clauses = Vec::new();
    for (w, word) in words.iter().enumerate() {
        let mut tests = Vec::new();
        for (s, spelling) in spellings(word).into_iter().enumerate() {
            let q = params.add(&format!("q{w}_{s}"), "String", Value::String(spelling));
            tests.push(format!("${var}.@id contains {q}"));
            for property in properties {
                tests.push(format!("${var}.{property} contains {q}"));
            }
        }
        clauses.push(format!("({})", tests.join(" or ")));
    }
    clauses.join(" and ")
}

/// The condition that binds a statement to the value its row showed for `property` (`old`, as
/// parameter `param`), so a row changed elsewhere matches nothing; a list is not bound. A
/// property named by a reserved word cannot be named in a mutation's `where`, so no write to it
/// can be bound, and none is built.
fn bound_to(
    property: &Property,
    old: &Value,
    param: &str,
    params: &mut Params,
) -> Result<String, BuildError> {
    if property.list {
        return Ok(String::new());
    }
    if !crate::schema::nameable_in_where(&property.name) {
        return Err(BuildError::Unbindable(property.name.clone()));
    }
    if old.is_null() {
        return Ok(format!(" and {} is null", property.name));
    }
    let old = params.add(param, &property.param_type(false), old.clone());
    Ok(format!(" and {} = {old}", property.name))
}

/// One row's edits in a batch: its id, and per property the value the row showed and the new
/// value.
#[derive(Debug, Clone, PartialEq)]
pub struct RowEdit {
    pub id: String,
    pub cells: Vec<(String, Value, Value)>,
}

/// Saves edits of different values on several rows in one mutation, so they publish as one
/// commit (spec 004, drafts); a cell's edit is one row's of one property. Each row is one
/// statement setting all its edited properties, bound to every value the row showed: a row
/// changed elsewhere is left alone whole, and `affected_nodes` comes back short by it, zero for
/// a single row. List properties cannot be compared, so they are bound to the row only.
pub fn update_rows(
    schema: &SchemaModel,
    type_name: &str,
    rows: &[RowEdit],
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    let mut params = Params::new();
    let mut statements = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        let id = params.add(&format!("id{r}"), "String", Value::String(row.id.clone()));
        let mut sets = Vec::new();
        let mut predicate = format!("@id = {id}");
        for (c, (name, old, new)) in row.cells.iter().enumerate() {
            let property = property(node, name)?;
            if !property.editable_in_cell() {
                return Err(BuildError::NotEditable(property.name.clone()));
            }
            let new = params.add(
                &format!("new{r}_{c}"),
                &property.param_type(true),
                new.clone(),
            );
            sets.push(format!("{}: {new}", property.name));
            predicate.push_str(&bound_to(
                property,
                old,
                &format!("old{r}_{c}"),
                &mut params,
            )?);
        }
        statements.push(format!(
            "update {ty} set {{ {sets} }} where {predicate}",
            ty = node.name,
            sets = sets.join(", "),
        ));
    }
    let text = format!(
        "query studio_save_rows({sig}) {{\n  {statements}\n}}\n",
        sig = params.signature(),
        statements = statements.join("\n  "),
    );
    Ok(BuiltQuery {
        name: "studio_save_rows".into(),
        text,
        params: params.values,
        depends: Depends::Unknown,
        seeds: None,
        empty_without: None,
    })
}

/// Sets one property on several rows in one mutation, so they publish as one commit (spec 004,
/// bulk set). Rows that showed the same value share one statement, `@id in` their ids, bound to
/// that value as a cell edit is: a row changed elsewhere is left alone, and `affected_nodes`
/// comes back short by it. The engine scans the type once per statement, so a set over many
/// rows costs a scan per value they showed rather than one per row. A list is not bound, so a
/// list property's rows are one statement.
pub fn update_cells(
    schema: &SchemaModel,
    type_name: &str,
    property_name: &str,
    rows: &[(String, Value)],
    new: &Value,
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    let property = property(node, property_name)?;
    if !property.editable_in_cell() {
        return Err(BuildError::NotEditable(property.name.clone()));
    }
    let mut params = Params::new();
    let new = params.add("new", &property.param_type(true), new.clone());
    // The rows by the value they showed, in the order each value first appears.
    let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
    let mut group_of: HashMap<String, usize> = HashMap::new();
    for (id, old) in rows {
        let old = if property.list { &Value::Null } else { old };
        let group = *group_of.entry(old.to_string()).or_insert_with(|| {
            groups.push((old.clone(), Vec::new()));
            groups.len() - 1
        });
        groups[group].1.push(Value::String(id.clone()));
    }
    let statements = groups
        .into_iter()
        .enumerate()
        .map(|(index, (old, ids))| {
            let ids = params.add(&format!("ids{index}"), "[String]", Value::Array(ids));
            let bound = bound_to(property, &old, &format!("old{index}"), &mut params)?;
            Ok(format!(
                "update {ty} set {{ {prop}: {new} }} where @id in {ids}{bound}",
                ty = node.name,
                prop = property.name,
            ))
        })
        .collect::<Result<Vec<String>, BuildError>>()?;
    let text = format!(
        "query studio_set_rows({sig}) {{\n  {statements}\n}}\n",
        sig = params.signature(),
        statements = statements.join("\n  "),
    );
    Ok(BuiltQuery {
        name: "studio_set_rows".into(),
        text,
        params: params.values,
        depends: Depends::Unknown,
        seeds: None,
        empty_without: None,
    })
}

/// Inserts one node with the given property values.
pub fn insert_node(
    schema: &SchemaModel,
    type_name: &str,
    values: &[(String, Value)],
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    if values.is_empty() {
        return Err(BuildError::NoValues(node.name.clone()));
    }
    let mut params = Params::new();
    let mut assignments = Vec::new();
    for (i, (name, value)) in values.iter().enumerate() {
        let property = property(node, name)?;
        let param = params.add(
            &format!("p{i}"),
            &property.param_type(property.nullable),
            value.clone(),
        );
        assignments.push(format!("{}: {param}", property.name));
    }
    let text = format!(
        "query studio_insert({sig}) {{\n  insert {ty} {{ {assignments} }}\n}}\n",
        sig = params.signature(),
        ty = node.name,
        assignments = assignments.join(", "),
    );
    Ok(BuiltQuery {
        name: "studio_insert".into(),
        text,
        params: params.values,
        depends: Depends::Unknown,
        seeds: None,
        empty_without: None,
    })
}

/// The read an insert of a node with `values` is sent after (spec 004): the node of the type
/// that holds the same key, at most one row, its `id`. Omnigraph takes an insert of a key that
/// exists as that node's replacement, so the key is read first, by every member of it, each
/// compared as its own type: a composite key (`@key(alpha, zeta)`) is taken only where all its
/// members match. `None` for a type without a key, whose every insert is a new node. A key
/// member without a value among `values` is refused, since the server takes no such insert.
pub fn node_key_taken(
    schema: &SchemaModel,
    type_name: &str,
    values: &[(String, Value)],
) -> Result<Option<BuiltQuery>, BuildError> {
    let node = node(schema, type_name)?;
    let mut params = Params::new();
    let mut clauses = vec![format!("$n: {}", node.name)];
    for (i, member) in node.key_properties().enumerate() {
        clauses.push(key_clause(
            "$n",
            &node.name,
            member,
            i,
            values,
            &mut params,
        )?);
    }
    if params.values.is_empty() {
        return Ok(None);
    }
    let text = format!(
        "query studio_key_taken({sig}) {{\n  match {{\n    {clauses}\n  }}\n  return {{ $n.@id as id }}\n  limit 1\n}}\n",
        sig = params.signature(),
        clauses = clauses.join("\n    "),
    );
    Ok(Some(BuiltQuery {
        name: "studio_key_taken".into(),
        text,
        params: params.values,
        // Read at the branch's head each time, and kept for no later read.
        depends: Depends::Unknown,
        seeds: None,
        empty_without: None,
    }))
}

/// The clause that holds a row to key member `member`'s value among `values`, which travels as
/// the parameter `k{i}` of the member's own type: `$n.slug = $k0`.
fn key_clause(
    var: &str,
    type_name: &str,
    member: &Property,
    i: usize,
    values: &[(String, Value)],
    params: &mut Params,
) -> Result<String, BuildError> {
    let value = values
        .iter()
        .find(|(name, value)| *name == member.name && !value.is_null())
        .map(|(_, value)| value.clone())
        .ok_or_else(|| BuildError::KeyValueMissing {
            type_name: type_name.to_owned(),
            property: member.name.clone(),
        })?;
    let param = params.add(&format!("k{i}"), &member.param_type(false), value);
    Ok(format!("{var}.{} = {param}", member.name))
}

/// Deletes one node by key.
pub fn delete_node(
    schema: &SchemaModel,
    type_name: &str,
    id: &str,
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    let mut params = Params::new();
    let id = params.add("id", "String", Value::String(id.to_owned()));
    let text = format!(
        "query studio_delete({sig}) {{\n  delete {ty} where @id = {id}\n}}\n",
        sig = params.signature(),
        ty = node.name,
    );
    Ok(BuiltQuery {
        name: "studio_delete".into(),
        text,
        params: params.values,
        depends: Depends::Unknown,
        seeds: None,
        empty_without: None,
    })
}

/// Deletes nodes of one type by key, in one statement; their relationships go with them.
pub fn delete_nodes(
    schema: &SchemaModel,
    type_name: &str,
    ids: &[String],
) -> Result<BuiltQuery, BuildError> {
    let node = node(schema, type_name)?;
    let mut params = Params::new();
    let ids = params.add("ids", "[String]", Value::from(ids.to_vec()));
    let text = format!(
        "query studio_delete({sig}) {{\n  delete {ty} where @id in {ids}\n}}\n",
        sig = params.signature(),
        ty = node.name,
    );
    Ok(BuiltQuery {
        name: "studio_delete".into(),
        text,
        params: params.values,
        depends: Depends::Unknown,
        seeds: None,
        empty_without: None,
    })
}

/// Deletes edges of one type by id, in one statement; their nodes stay.
pub fn delete_edges(
    schema: &SchemaModel,
    edge_name: &str,
    ids: &[String],
) -> Result<BuiltQuery, BuildError> {
    let edge = edge(schema, edge_name)?;
    let mut params = Params::new();
    let ids = params.add("ids", "[String]", Value::from(ids.to_vec()));
    let text = format!(
        "query studio_delete_edges({sig}) {{\n  delete {ty} where @id in {ids}\n}}\n",
        sig = params.signature(),
        ty = edge.name,
    );
    Ok(BuiltQuery {
        name: "studio_delete_edges".into(),
        text,
        params: params.values,
        depends: Depends::Unknown,
        seeds: None,
        empty_without: None,
    })
}

/// The sources that need `edge` and would be left with fewer than its minimum (`@card(n..)`)
/// once the targets `gone` are deleted: a source with at least one such edge into `gone`
/// whose edges to anything else number below the minimum. Sources in `done` (already to be
/// deleted) are left out. Columns: `id`, then `label` when the source type has one; at most
/// `limit` rows. An edge without a minimum has none.
pub fn required_dependents(
    schema: &SchemaModel,
    edge_name: &str,
    gone: &[String],
    done: &[String],
    limit: u32,
) -> Result<BuiltQuery, BuildError> {
    let edge = edge(schema, edge_name)?;
    let source = node(schema, &edge.from)?;
    let target = node(schema, &edge.to)?;
    let mut params = Params::new();
    let gone = params.add("gone", "[String]", Value::from(gone.to_vec()));
    let done = params.add("done", "[String]", Value::from(done.to_vec()));
    let least = params.add("least", "I64", Value::from(edge.min));
    let mut columns = vec!["$m.@id as id".to_owned()];
    if let Some(label) = source.label_property()
        && Some(label) != source.key.as_deref()
    {
        columns.push(format!("$m.{label} as label"));
    }
    let hop = edge.traversal();
    let text = format!(
        // The edges a source keeps are counted, each once, as the engine's `@card` check does:
        // two edges to one kept node are two.
        "query studio_required_dependents({sig}) {{\n  match {{\n    $m: {from}\n    not ($m.@id in {done})\n    exists {{ $t: {to}  $m {hop} $t  $t.@id in {gone} }}\n    count {{ $o: {to}  $m $x:{hop} $o  not ($o.@id in {gone}) }} < {least}\n  }}\n  return {{ {columns} }}\n  order {{ $m.@id asc }}\n  limit {limit}\n}}\n",
        sig = params.signature(),
        from = source.name,
        to = target.name,
        columns = columns.join(", "),
    );
    Ok(BuiltQuery {
        name: "studio_required_dependents".into(),
        text,
        params: params.values,
        depends: Depends::Unknown,
        seeds: None,
        empty_without: None,
    })
}

/// Inserts one edge between two existing nodes with the given property values. An unkeyed edge
/// gets a new id: a `.gq` insert cannot supply one.
pub fn insert_edge(
    schema: &SchemaModel,
    edge_name: &str,
    from: &str,
    to: &str,
    values: &[(String, Value)],
) -> Result<BuiltQuery, BuildError> {
    let edge = edge(schema, edge_name)?;
    let mut params = Params::new();
    let from = params.add("from", "String", Value::String(from.to_owned()));
    let to = params.add("to", "String", Value::String(to.to_owned()));
    let mut assignments = vec![format!("from: {from}"), format!("to: {to}")];
    for (i, (name, value)) in values.iter().enumerate() {
        let property = edge
            .properties
            .iter()
            .find(|p| &p.name == name)
            .ok_or_else(|| BuildError::UnknownProperty {
                type_name: edge.name.clone(),
                property: name.clone(),
            })?;
        let param = params.add(
            &format!("p{i}"),
            &property.param_type(property.nullable),
            value.clone(),
        );
        assignments.push(format!("{}: {param}", property.name));
    }
    let text = format!(
        "query studio_insert_edge({sig}) {{\n  insert {ty} {{ {assignments} }}\n}}\n",
        sig = params.signature(),
        ty = edge.name,
        assignments = assignments.join(", "),
    );
    Ok(BuiltQuery {
        name: "studio_insert_edge".into(),
        text,
        params: params.values,
        depends: Depends::Unknown,
        seeds: None,
        empty_without: None,
    })
}

/// The read an insert of a keyed edge is sent after (spec 004), as [`node_key_taken`] is for a
/// node: the edge of the type from `from` to `to` that holds the same key, at most one row,
/// its `id`. An edge's key is its two ends and any properties it names
/// ([`EdgeType::key_properties`]), so `@key(@src, @dst, kind)` is taken only where the ends and
/// `kind` all match. `None` for an edge without a key: its every insert is a new edge, the same
/// pair twice two edges.
pub fn edge_key_taken(
    schema: &SchemaModel,
    edge_name: &str,
    from: &str,
    to: &str,
    values: &[(String, Value)],
) -> Result<Option<BuiltQuery>, BuildError> {
    let edge = edge(schema, edge_name)?;
    if !edge.keyed {
        return Ok(None);
    }
    let mut params = Params::new();
    let from = params.add("from", "String", Value::String(from.to_owned()));
    let to = params.add("to", "String", Value::String(to.to_owned()));
    let mut clauses = vec![
        format!("$a: {}", edge.from),
        format!("$a.@id = {from}"),
        format!("$a {EDGE_VAR}:{} $b", edge.traversal()),
        format!("$b.@id = {to}"),
    ];
    for (i, member) in edge.key_properties().enumerate() {
        clauses.push(key_clause(
            EDGE_VAR,
            &edge.name,
            member,
            i,
            values,
            &mut params,
        )?);
    }
    let text = format!(
        "query studio_edge_key_taken({sig}) {{\n  match {{\n    {clauses}\n  }}\n  return {{ {EDGE_VAR}.@id as id }}\n  limit 1\n}}\n",
        sig = params.signature(),
        clauses = clauses.join("\n    "),
    );
    Ok(Some(BuiltQuery {
        name: "studio_edge_key_taken".into(),
        text,
        params: params.values,
        depends: Depends::Unknown,
        seeds: None,
        empty_without: None,
    }))
}

/// Deletes one edge by its id.
pub fn delete_edge(
    schema: &SchemaModel,
    edge_name: &str,
    id: &str,
) -> Result<BuiltQuery, BuildError> {
    let edge = edge(schema, edge_name)?;
    let mut params = Params::new();
    let id = params.add("id", "String", Value::String(id.to_owned()));
    let text = format!(
        "query studio_delete_edge({sig}) {{\n  delete {ty} where @id = {id}\n}}\n",
        sig = params.signature(),
        ty = edge.name,
    );
    Ok(BuiltQuery {
        name: "studio_delete_edge".into(),
        text,
        params: params.values,
        depends: Depends::Unknown,
        seeds: None,
        empty_without: None,
    })
}

/// The text a new query editor starts with (spec 007): a read over the first node type, with
/// its key and a few properties, ordered by its label. `None` when the schema has no node type.
pub fn example_read(schema: &SchemaModel) -> Option<String> {
    let node = schema.nodes.first()?;
    let var = node
        .name
        .chars()
        .next()
        .map(|c| c.to_ascii_lowercase())
        .filter(char::is_ascii_lowercase)
        .unwrap_or('n');
    let mut columns: Vec<&str> = Vec::new();
    for name in node
        .key
        .iter()
        .map(String::as_str)
        .chain(node.label_property())
    {
        if !columns.contains(&name) {
            columns.push(name);
        }
    }
    for property in &node.properties {
        if columns.len() >= 4 {
            break;
        }
        if property.projectable() && !columns.contains(&property.name.as_str()) {
            columns.push(&property.name);
        }
    }
    let returns = if columns.is_empty() {
        format!("${var}")
    } else {
        columns
            .iter()
            .map(|c| format!("${var}.{c}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let order = node
        .label_property()
        .map(|label| format!("  order {{ ${var}.{label} asc }}\n"))
        .unwrap_or_default();
    let name = snake_case(&node.name);
    Some(format!(
        "query list_{name}() {{\n  match {{ ${var}: {ty} }}\n  return {{ {returns} }}\n{order}  limit 50\n}}\n",
        ty = node.name,
    ))
}

/// `WorksAt` → `works_at`.
fn snake_case(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A saved tab's filters written by an operator's variant name read by its key after
    /// [`saved_tab_ops_to_keys`]; a key, or an unknown name, is left as it is.
    #[test]
    fn a_saved_tabs_operator_names_become_keys() {
        let mut filters = json!([
            {"property": "status", "op": "Eq", "value": "active"},
            {"property": "owner", "op": "IsEmpty", "value": null},
            {"property": "name", "op": "contains", "value": "a"},
            {"property": "x", "op": "Frobnicate", "value": 1}
        ]);
        saved_tab_ops_to_keys(&mut filters);
        let ops: Vec<&str> = filters
            .as_array()
            .unwrap()
            .iter()
            .map(|filter| filter["op"].as_str().unwrap())
            .collect();
        assert_eq!(ops, ["eq", "is_empty", "contains", "Frobnicate"]);
        for op in FilterOp::ALL {
            let mut one = json!([{"property": "p", "op": format!("{op:?}"), "value": null}]);
            saved_tab_ops_to_keys(&mut one);
            assert_eq!(FilterOp::from_key(one[0]["op"].as_str().unwrap()), Some(op));
        }
    }

    use crate::check::check;
    use crate::schema::tests::dev;

    /// A view as a stored query (spec 024): its filters' values become parameters named after
    /// their properties, it keeps its order, has no page or limit, and type-checks.
    #[test]
    fn a_view_as_a_stored_query_names_its_parameters_for_people() {
        let filters = [
            Filter {
                property: "city".into(),
                op: FilterOp::Eq,
                value: json!("Berlin"),
            },
            Filter {
                property: "city".into(),
                op: FilterOp::Ne,
                value: json!("Paris"),
            },
        ];
        let sort = Sort {
            property: "city".into(),
            descending: false,
        };
        let query = stored_view_query(
            &dev(),
            "Company",
            &filters,
            Some(&sort),
            "Big companies, 2026",
        )
        .unwrap();
        assert_eq!(query.name, "big_companies_2026");
        assert!(
            query
                .text
                .starts_with("query big_companies_2026($city: String, $city_2: String)")
                || query
                    .text
                    .starts_with("query big_companies_2026($city_2: String, $city: String)"),
            "{}",
            query.text
        );
        assert!(!query.text.contains("$f"), "{}", query.text);
        assert!(!query.text.contains("limit"), "{}", query.text);
        assert!(
            query.text.contains("order { $n.city asc, $n.@id asc }"),
            "{}",
            query.text
        );
        let mut values: Vec<_> = query.params.values().cloned().collect();
        values.sort_by_key(|v| v.to_string());
        assert_eq!(values, [json!("Berlin"), json!("Paris")]);
        assert_compiles(&query);
        assert_eq!(
            rename_param("$f1 $f10 $f1_end", "f1", "x"),
            "$x $f10 $f1_end"
        );
        assert_eq!(identifier("2026 plan", "view"), "view_2026_plan");
    }

    /// A relationship's neighbours ordered by a property of theirs (spec 005): the first page
    /// those with a value, by it then by id; a later page after the last value and id; then
    /// those without one, by id. Each compiles, and names the value it is ordered by.
    #[test]
    fn neighbour_pages_order_by_a_property() {
        let schema = dev();
        let works_at = schema
            .relationships_of("Person")
            .iter()
            .find(|g| g.edge == "WorksAt" && g.direction == Direction::Outgoing)
            .cloned()
            .expect("Person works at a Company");
        let sort = Sort {
            property: "city".into(),
            descending: true,
        };
        let page = |start: &PageStart| {
            let narrow = Narrow {
                sort: Some((&sort, start)),
                ..Narrow::default()
            };
            neighbours(&schema, "Person", &works_at, "x", None, narrow, 50).unwrap()
        };
        let first = page(&PageStart::First);
        assert!(first.text.contains("$m.city is not null"), "{}", first.text);
        assert!(
            first
                .text
                .contains("order { $m.city desc, $m.@id asc, $e.@id asc }"),
            "{}",
            first.text
        );
        assert!(first.text.contains("$m.city as sort_value"));
        assert_compiles(&first);
        let next = page(&PageStart::After {
            id: "c1".into(),
            value: json!("Paris"),
        });
        assert!(
            next.text.contains("$m.city < $after_value"),
            "{}",
            next.text
        );
        assert_compiles(&next);
        let nulls = page(&PageStart::Nulls {
            after: String::new(),
        });
        assert!(nulls.text.contains("$m.city is null"), "{}", nulls.text);
        assert!(nulls.text.contains("order { $m.@id asc, $e.@id asc }"));
        assert_compiles(&nulls);
    }

    /// A relationship's neighbours read under filters on the neighbours' own properties: the
    /// page, the count, the grouped values and the "no value" bucket all narrow on `$m`, and a
    /// condition, which names the table's row, is refused (spec 005).
    #[test]
    fn neighbour_reads_take_filters_on_the_neighbours() {
        let schema = dev();
        let works_at = schema
            .relationships_of("Person")
            .iter()
            .find(|g| g.edge == "WorksAt" && g.direction == Direction::Outgoing)
            .cloned()
            .expect("Person works at a Company");
        let filters = vec![Filter {
            property: "city".into(),
            op: FilterOp::Eq,
            value: json!("London"),
        }];
        let narrow = Narrow {
            search: None,
            value: None,
            filters: &filters,
            sort: None,
        };
        let page = neighbours(&schema, "Person", &works_at, "x", None, narrow, 50).unwrap();
        assert!(page.text.contains("$m.city = $f0"), "{}", page.text);
        assert_eq!(page.params["f0"], json!("London"));
        assert_compiles(&page);
        assert!(
            matches!(&page.depends, Depends::Types { nodes, .. } if nodes.contains(&"Company".to_owned())),
            "{:?}",
            page.depends
        );
        let count = neighbour_count(&schema, "Person", &works_at, "x", &filters).unwrap();
        assert!(count.text.contains("$m.city = $f0"), "{}", count.text);
        assert!(count.text.contains("count($m) as n"));
        assert_compiles(&count);
        let (_, section) = &GroupBy::sections(&schema, &works_at)[0];
        let by = &section[0];
        let values = neighbour_values(&schema, "Person", &works_at, "x", by, &filters, 10).unwrap();
        assert!(values.text.contains("$m.city = $f0"), "{}", values.text);
        assert_compiles(&values);
        let condition = vec![Filter {
            property: WHERE_FILTER.into(),
            op: FilterOp::Expr,
            value: json!("1 = 1"),
        }];
        assert!(neighbour_count(&schema, "Person", &works_at, "x", &condition).is_err());
    }

    fn assert_compiles(query: &BuiltQuery) {
        let schema = dev();
        let result = check(&schema, &query.text);
        assert!(
            result.diagnostics.is_empty(),
            "generated query does not type-check:\n{}\n{:?}",
            query.text,
            result.diagnostics
        );
    }

    /// A graph whose relationships need their targets: every person works somewhere, and a
    /// badge belongs to exactly one person.
    const REQUIRED: &str = "node Company {\n  slug: String @key\n  name: String\n}\n\
        node Person {\n  slug: String @key\n  name: String\n}\n\
        node Badge {\n  slug: String @key\n}\n\
        edge WorksAt: Person -> Company @card(1..)\n\
        edge Holds: Badge -> Person @card(1..1)\n\
        edge Knows: Person -> Person @card(0..)\n";

    fn assert_compiles_in(schema: &SchemaModel, query: &BuiltQuery) {
        let result = check(schema, &query.text);
        assert!(
            result.diagnostics.is_empty(),
            "generated query does not type-check:\n{}\n{:?}",
            query.text,
            result.diagnostics
        );
    }

    /// A property named by a reserved word cannot be named in a mutation's `where`, so no edit
    /// of it is built, by any of the update builders; another property beside it is.
    #[test]
    fn an_edit_of_a_reserved_word_property_is_refused_with_its_reason() {
        let schema = SchemaModel::parse(
            "node Box {\n  slug: String @key\n  in: String?\n  label: String?\n}\n",
        )
        .unwrap();
        let refused = one_cell(&schema, "Box", "in", "b1", json!("x"), json!("y"));
        assert!(matches!(refused, Err(BuildError::Unbindable(ref name)) if name == "in"));
        let rows = [("b1".to_owned(), json!("x"))];
        assert!(update_cells(&schema, "Box", "in", &rows, &json!("y")).is_err());
        let label = one_cell(&schema, "Box", "label", "b1", json!("x"), json!("y")).unwrap();
        assert_compiles_in(&schema, &label);
    }

    /// An edge whose traversal is a reserved word is named in quotes in every query that
    /// follows it, and each type-checks.
    #[test]
    fn an_edge_named_by_a_reserved_word_is_quoted() {
        let schema = SchemaModel::parse(
            "node Team {\n  slug: String @key\n  name: String\n}\n\
             node Person {\n  slug: String @key\n  name: String\n}\n\
             edge In: Person -> Team\n\
             edge Is: Person -> Person\n",
        )
        .unwrap();
        let has_any = |key: &str| Filter {
            property: key.to_owned(),
            op: FilterOp::HasAny,
            value: Value::Null,
        };
        let start = PageStart::First;
        for edge in ["In", "Is"] {
            let out = RelationshipGroup {
                edge: edge.into(),
                direction: Direction::Outgoing,
                other_type: if edge == "In" { "Team" } else { "Person" }.into(),
            };
            let key = relationship_key(&out);
            let queries = [
                node_page(&schema, "Person", &[has_any(&key)], None, &start, 10).unwrap(),
                neighbour_counts(&schema, "Person", &[], &key, 10).unwrap(),
                edge_degree(&schema, "Person", &out, "p1").unwrap(),
                edge_page(&schema, edge, &[], None, &start, 10).unwrap(),
            ];
            for query in &queries {
                assert_compiles_in(&schema, query);
                let quoted = format!("\"{}\"", traversal_name(edge));
                assert!(query.text.contains(&quoted), "{}", query.text);
            }
        }
    }

    /// Deletes by many ids, and the read of the sources a delete would leave below an edge's
    /// minimum, type-check; the minimum comes from the schema.
    #[test]
    fn deletes_take_many_ids_and_find_the_sources_that_need_them() {
        let schema = SchemaModel::parse(REQUIRED).unwrap();
        assert_eq!(schema.edge("WorksAt").unwrap().min, 1);
        assert_eq!(schema.edge("Knows").unwrap().min, 0);
        let ids = ["acme".to_owned(), "beta".to_owned()];
        let nodes = delete_nodes(&schema, "Company", &ids).unwrap();
        assert_compiles_in(&schema, &nodes);
        assert!(
            nodes.text.contains("delete Company where @id in $ids"),
            "{}",
            nodes.text
        );
        assert_eq!(nodes.params["ids"], json!(["acme", "beta"]));
        assert_compiles_in(&schema, &delete_edges(&schema, "Knows", &ids).unwrap());

        let dependents =
            required_dependents(&schema, "WorksAt", &ids, &["bob".to_owned()], 1001).unwrap();
        assert_compiles_in(&schema, &dependents);
        assert_eq!(dependents.params["least"], json!(1));
        assert!(
            dependents.text.contains("$m.name as label"),
            "{}",
            dependents.text
        );
        // A badge has no label but its key.
        let badges = required_dependents(&schema, "Holds", &ids, &[], 1001).unwrap();
        assert_compiles_in(&schema, &badges);
        assert!(!badges.text.contains("as label"), "{}", badges.text);
        assert_compiles_in(
            &schema,
            &required_dependents(&schema, "Knows", &ids, &[], 10).unwrap(),
        );
        assert!(delete_nodes(&schema, "Nope", &ids).is_err());
    }

    #[test]
    fn searches_try_the_usual_spellings() {
        assert_eq!(spellings("ada"), ["ada", "Ada", "ADA"]);
        assert_eq!(spellings("Ada"), ["Ada", "ada", "ADA"]);
        assert_eq!(spellings("mcK"), ["mcK", "mck", "Mck", "MCK"]);
        // Typed in capitals: capitalized from the lowercase spelling.
        assert_eq!(spellings("LOVELACE"), ["LOVELACE", "lovelace", "Lovelace"]);
        let schema = dev();
        let query = node_search(&schema, "Person", "ada", 5).unwrap();
        assert!(
            query.text.contains("$n.name contains $q0_1"),
            "{}",
            query.text
        );
        assert_compiles(&query);
        // Only Person's rows answer it: a commit to other types leaves it as it was.
        assert_eq!(
            query.depends,
            Depends::Types {
                nodes: vec!["Person".into()],
                edges: Vec::new()
            }
        );
    }

    /// Each word is matched on its own, in any order, in the id or any searched property: one
    /// clause per word, joined by `and` (spec 031, the server's search).
    #[test]
    fn a_search_matches_each_word_on_its_own() {
        let schema = dev();
        let query = node_search(&schema, "Person", "lovelace ada", 5).unwrap();
        assert_compiles(&query);
        assert_eq!(query.text.matches(") and (").count(), 1, "{}", query.text);
        assert_eq!(query.params["q0_0"], json!("lovelace"));
        assert_eq!(query.params["q1_1"], json!("Ada"));
        assert!(
            query.text.contains("$n.email contains $q1_2"),
            "{}",
            query.text
        );
        assert!(
            query.text.contains("$n.@id contains $q0_0"),
            "{}",
            query.text
        );
    }

    /// A phrase is matched whole, in its spellings: a name typed in full among the many nodes
    /// that hold each of its words.
    #[test]
    fn a_phrase_search_matches_the_whole_text() {
        let schema = dev();
        let query = node_phrase_search(&schema, "Person", "ada lovelace", 25).unwrap();
        assert_compiles(&query);
        assert_eq!(query.name, "studio_find_phrase");
        assert_eq!(query.params["q0_0"], json!("ada lovelace"));
        assert_eq!(query.params["q0_1"], json!("Ada lovelace"));
        assert_eq!(query.params["q0_2"], json!("Ada Lovelace"));
        assert!(!query.text.contains(") and ("), "{}", query.text);
    }

    /// What a search reads: the name chosen in Settings, the schema's name and contact-like
    /// properties, never the key (spec 031).
    #[test]
    fn a_search_reads_the_chosen_name_the_schemas_name_and_contacts() {
        let schema = SchemaModel::parse(
            "node Person {\n  slug: String @key\n  name: String\n  title: String?\n  \
             work_email: String?\n  linkedin_url: String?\n  tags: [String]?\n  in: String?\n}\n\
             node Tag {\n  slug: String @key\n}\n",
        )
        .unwrap();
        let person = schema.node("Person").unwrap();
        assert_eq!(
            searched_properties(person),
            ["name", "work_email", "linkedin_url"]
        );
        let chosen = schema.with_labels(&[("Person".to_owned(), "title".to_owned())].into());
        assert_eq!(
            searched_properties(chosen.node("Person").unwrap()),
            ["title", "name", "work_email", "linkedin_url"]
        );
        assert!(searched_properties(schema.node("Tag").unwrap()).is_empty());
        let index = node_index(&schema, "Person", 5001).unwrap();
        assert_compiles_in(&schema, &index);
        assert!(index.text.contains("$n.work_email as p1"), "{}", index.text);
        assert!(index.text.contains("limit 5001"), "{}", index.text);
        let tag = node_search(&schema, "Tag", "yc", 8).unwrap();
        assert_compiles_in(&schema, &tag);
    }

    /// The engine's full-text search, ranked by relevance, on a property with a full-text
    /// index; refused on one without (`T27`).
    #[test]
    fn a_full_text_search_ranks_by_relevance_on_an_indexed_property() {
        let schema = SchemaModel::parse(
            "node Decision {\n  slug: String @key\n  statement: String @index\n  note: String?\n}\n",
        )
        .unwrap();
        let query = node_text_search(&schema, "Decision", "statement", "launch week", 25).unwrap();
        assert_compiles_in(&schema, &query);
        assert!(
            query.text.contains("search($n.statement, $q)"),
            "{}",
            query.text
        );
        assert!(
            query.text.contains("order { bm25($n.statement, $q) }"),
            "{}",
            query.text
        );
        let key = node_text_search(&schema, "Decision", "slug", "hunt", 25).unwrap();
        assert_compiles_in(&schema, &key);
        assert!(node_text_search(&schema, "Decision", "note", "x", 25).is_err());
    }

    /// A bulk set is one mutation with a statement per value the rows showed, each bound to it:
    /// rows that showed the same value share a statement.
    #[test]
    fn a_bulk_set_is_one_mutation_bound_value_by_value() {
        let schema = dev();
        let rows = vec![
            ("person-000001".to_owned(), Value::String("Engineer".into())),
            ("person-000006".to_owned(), Value::Null),
            ("person-000007".to_owned(), Value::String("Engineer".into())),
        ];
        let query = update_cells(
            &schema,
            "Person",
            "title",
            &rows,
            &Value::String("Founder".into()),
        )
        .unwrap();
        assert!(
            query
                .text
                .contains("update Person set { title: $new } where @id in $ids0 and title = $old0"),
            "{}",
            query.text
        );
        assert!(query.text.contains("where @id in $ids1 and title is null"));
        assert_eq!(query.text.matches("update Person").count(), 2);
        assert_eq!(
            query.params["ids0"],
            json!(["person-000001", "person-000007"])
        );
        assert_eq!(query.params["ids1"], json!(["person-000006"]));
        assert_eq!(query.params["old0"], "Engineer");
        assert_compiles(&query);
        assert!(matches!(
            update_cells(&schema, "Person", "slug", &rows, &Value::Null),
            Err(BuildError::NotEditable(_))
        ));
    }

    #[test]
    fn edits_of_different_values_are_one_mutation_bound_row_by_row() {
        let schema = dev();
        let rows = vec![
            RowEdit {
                id: "person-000001".into(),
                cells: vec![
                    ("title".into(), json!("Engineer"), json!("Founder")),
                    ("born".into(), Value::Null, json!("1990-02-03")),
                ],
            },
            RowEdit {
                id: "person-000006".into(),
                cells: vec![("tags".into(), json!(["a"]), json!(["a", "b"]))],
            },
        ];
        let query = update_rows(&schema, "Person", &rows).unwrap();
        assert!(
            query.text.contains(
                "update Person set { title: $new0_0, born: $new0_1 } where @id = $id0 \
                 and title = $old0_0 and born is null"
            ),
            "{}",
            query.text
        );
        assert!(
            query
                .text
                .contains("update Person set { tags: $new1_0 } where @id = $id1\n"),
            "a list is not bound to its old value: {}",
            query.text
        );
        assert_eq!(query.params["new0_1"], "1990-02-03");
        assert_compiles(&query);
        let key = vec![RowEdit {
            id: "x".into(),
            cells: vec![("slug".into(), json!("x"), json!("y"))],
        }];
        assert!(matches!(
            update_rows(&schema, "Person", &key),
            Err(BuildError::NotEditable(_))
        ));
    }

    /// A text property filters by its start and, where it is indexed, by the engine's full-text
    /// search; either reaches a neighbour's property through a relationship key.
    #[test]
    fn text_filters_start_with_search_and_reach_neighbours() {
        let schema = SchemaModel::parse(
            "node Person {\n  slug: String @key\n  name: String @index\n  bio: String?\n}\n\
             edge Knows: Person -> Person @card(0..)\n",
        )
        .unwrap();
        let person = schema.node("Person").unwrap();
        let name = person.properties.iter().find(|p| p.name == "name").unwrap();
        let bio = person.properties.iter().find(|p| p.name == "bio").unwrap();
        assert!(FilterOp::for_property(name).contains(&FilterOp::Search));
        assert!(
            !FilterOp::for_property(bio).contains(&FilterOp::Search),
            "no index"
        );
        let starts = Filter {
            property: "name".into(),
            op: FilterOp::StartsWith,
            value: json!("Al"),
        };
        let words = Filter {
            property: "name".into(),
            op: FilterOp::Search,
            value: json!("ada lovelace"),
        };
        let query = node_page(
            &schema,
            "Person",
            &[starts, words],
            None,
            &PageStart::First,
            10,
        )
        .unwrap();
        assert_compiles_in(&schema, &query);
        assert!(
            query.text.contains("$n.name starts_with $f0"),
            "{}",
            query.text
        );
        assert!(
            query.text.contains("search($n.name, $f1)"),
            "{}",
            query.text
        );
        let neighbour = Filter {
            property: "out:Knows.name".into(),
            op: FilterOp::Search,
            value: json!("ada"),
        };
        let query =
            node_page(&schema, "Person", &[neighbour], None, &PageStart::First, 10).unwrap();
        assert_compiles_in(&schema, &query);
        assert!(
            query.text.contains("search($r0.name, $f0)"),
            "{}",
            query.text
        );

        // Words are offered where the compiler takes `search`: a one-column index, declared on
        // the property or the type, and a lone key ([`every_offered_filter_op_compiles`] holds
        // the other half, on a composite key's members and an edge's properties).
        let schema = indexes();
        let searchable = |name: &str| {
            let property = schema.node("Doc").unwrap().property(name).unwrap();
            FilterOp::for_property(property).contains(&FilterOp::Search)
        };
        assert!(searchable("title") && searchable("summary"));
        assert!(!searchable("code") && !searchable("body"));
        let tag = schema.node("Tag").unwrap().property("slug").unwrap();
        assert!(FilterOp::for_property(tag).contains(&FilterOp::Search));
    }

    /// Every kind of full-text declaration the compiler reads: a composite key, an index on the
    /// type and on a property, a lone key, and an index on an edge's property.
    fn indexes() -> SchemaModel {
        SchemaModel::parse(
            "node Doc {\n  code: String\n  lang: String\n  title: String\n  \
             summary: String @index\n  body: String?\n  @key(code, lang)\n  @index(title)\n}\n\
             node Tag {\n  slug: String @key\n}\n\
             edge Cites: Doc -> Doc @card(0..) {\n  note: String @index\n}\n",
        )
        .unwrap()
    }

    /// A condition is spliced in as written, in parentheses, beside the pills' clauses, and the
    /// compiler judges it: a sound one type-checks, a wrong one is a diagnostic, not a read.
    #[test]
    fn a_condition_is_spliced_in_and_judged_by_the_compiler() {
        let schema = dev();
        let named = Filter {
            property: "name".into(),
            op: FilterOp::Contains,
            value: json!("a"),
        };
        let condition = Filter {
            property: WHERE_FILTER.into(),
            op: FilterOp::Expr,
            value: json!("$n.name starts_with \"A\" or $n.name contains \"z\""),
        };
        let query = node_page(
            &schema,
            "Person",
            &[named.clone(), condition],
            None,
            &PageStart::First,
            10,
        )
        .unwrap();
        assert_compiles(&query);
        assert!(
            query
                .text
                .contains("($n.name starts_with \"A\" or $n.name contains \"z\")"),
            "{}",
            query.text
        );
        // The row a condition names is the one the query binds, spelled in one place.
        assert!(
            query.text.contains(&format!("{NODE_VAR}: Person")),
            "{}",
            query.text
        );
        let edges = edge_page(&schema, "WorksAt", &[], None, &PageStart::First, 10).unwrap();
        assert!(
            edges.text.contains(&format!("{EDGE_VAR}:worksAt")),
            "{}",
            edges.text
        );
        // A block stands as a clause of its own: the grammar takes none inside an expression.
        let block = Filter {
            property: WHERE_FILTER.into(),
            op: FilterOp::Expr,
            value: json!("not { $r: Company  $n worksAt $r  $r.name = \"Acme\" }"),
        };
        let query = node_page(&schema, "Person", &[block], None, &PageStart::First, 10).unwrap();
        assert_compiles(&query);
        assert!(
            query.text.contains("\n    not { $r: Company"),
            "{}",
            query.text
        );
        let wrong = Filter {
            property: WHERE_FILTER.into(),
            op: FilterOp::Expr,
            value: json!("$n.nope = 1"),
        };
        let query = node_page(
            &schema,
            "Person",
            &[named, wrong],
            None,
            &PageStart::First,
            10,
        )
        .unwrap();
        assert!(!check(&schema, &query.text).diagnostics.is_empty());
        let empty = Filter {
            property: WHERE_FILTER.into(),
            op: FilterOp::Expr,
            value: json!("  "),
        };
        assert!(matches!(
            node_page(&schema, "Person", &[empty], None, &PageStart::First, 10),
            Err(BuildError::EmptyCondition)
        ));

        // A block names a relationship in the edge's own direction, as the sentence filter's
        // input gives it ([`relationship_traversal`]): the compiler orients a traversal by its
        // ends' types, so on an edge between two types either order reads the same, but on one
        // from a type to itself `$n knows $r` is always outgoing, and an incoming key must say
        // `$r knows $n`. Before, the input gave the row first for both, so a condition on an
        // incoming same-type relationship matched the other way round.
        assert_eq!(
            relationship_traversal("out:Knows", "$n", "$r").as_deref(),
            Some("$n knows $r")
        );
        assert_eq!(
            relationship_traversal("in:Knows", "$n", "$r").as_deref(),
            Some("$r knows $n")
        );
        let incoming = relationship_traversal("in:WorksAt", "$n", "$r").unwrap();
        assert_eq!(incoming, "$r worksAt $n");
        let block = Filter {
            property: WHERE_FILTER.into(),
            op: FilterOp::Expr,
            value: json!(format!(
                "exists {{ $r: Person  {incoming}  $r.name = \"Ada\" }}"
            )),
        };
        assert_compiles(
            &node_page(&schema, "Company", &[block], None, &PageStart::First, 10).unwrap(),
        );
        // An edge named by a reserved word is quoted, as a query spells it.
        assert_eq!(
            relationship_traversal("out:In", "$n", "$r").as_deref(),
            Some("$n \"in\" $r")
        );
        assert_eq!(relationship_traversal("name", "$n", "$r"), None);
    }

    #[test]
    fn value_counts_group_filtered_rows_of_nodes_and_edges() {
        let schema = dev();
        let filters = [Filter {
            property: "name".into(),
            op: FilterOp::Contains,
            value: json!("a"),
        }];
        for node in ["Person", "Company", "Project"] {
            let node_type = schema.node(node).unwrap();
            for property in node_type.properties.iter().filter(|p| GroupBy::allowed(p)) {
                let query =
                    value_counts(&schema, node, false, &filters, &property.name, 200).unwrap();
                assert_compiles(&query);
                assert!(
                    query
                        .text
                        .contains(&format!("$n.{} as value", property.name))
                );
            }
        }
        let query = value_counts(&schema, "WorksAt", true, &[], "role", 200).unwrap();
        assert_compiles(&query);
        assert!(query.text.contains("count($e.@id) as n"), "{}", query.text);
        assert!(value_counts(&schema, "Person", false, &[], "slug", 10).is_err());
        assert!(value_counts(&schema, "Person", false, &[], "tags", 10).is_err());
    }

    #[test]
    fn neighbour_counts_group_filtered_nodes_by_each_relationship() {
        let schema = dev();
        let named = Filter {
            property: "name".into(),
            op: FilterOp::Contains,
            value: json!("a"),
        };
        let knows = Filter {
            property: "out:Knows".into(),
            op: FilterOp::HasAny,
            value: Value::Null,
        };
        for node in ["Person", "Company", "Project"] {
            let mut filters = vec![named.clone()];
            if node == "Person" {
                filters.push(knows.clone());
            }
            for group in schema.relationships_of(node) {
                let key = relationship_key(group);
                let query = neighbour_counts(&schema, node, &filters, &key, 200).unwrap();
                assert_compiles(&query);
                assert!(query.text.contains("$g.@id as value"), "{}", query.text);
            }
        }
        let query = neighbour_counts(&schema, "Person", &[], "out:WorksAt", 200).unwrap();
        assert!(query.text.contains("$n worksAt $g"), "{}", query.text);
        assert!(query.text.contains("$g.name as label"), "{}", query.text);
        let query = neighbour_counts(&schema, "Company", &[], "in:WorksAt", 200).unwrap();
        assert!(query.text.contains("$g worksAt $n"), "{}", query.text);
        assert!(neighbour_counts(&schema, "Person", &[], "name", 10).is_err());
    }

    /// A node table by each property of each neighbour, and an edge table by each property of
    /// each end: the counts and both section filters (a value, and "no value") type-check in
    /// the table's page and count reads.
    #[test]
    fn rows_group_by_a_neighbours_or_an_ends_property() {
        let schema = dev();
        let named = Filter {
            property: "name".into(),
            op: FilterOp::Contains,
            value: json!("a"),
        };
        for node_type in ["Person", "Company", "Project"] {
            for group in schema.relationships_of(node_type) {
                let other = schema.node(&group.other_type).unwrap();
                for property in other.properties.iter().filter(|p| GroupBy::allowed(p)) {
                    let key = neighbour_property_key(group, &property.name);
                    let counts = neighbour_value_counts(
                        &schema,
                        node_type,
                        std::slice::from_ref(&named),
                        &key,
                        200,
                    )
                    .unwrap();
                    assert_compiles(&counts);
                    // A row once per value, however many of its neighbours hold it.
                    assert!(
                        counts.text.contains("count(distinct $n) as n"),
                        "{}",
                        counts.text
                    );
                    for (op, value) in [
                        (FilterOp::Eq, sample_property_value(property)),
                        (FilterOp::IsEmpty, Value::Null),
                    ] {
                        let section = Filter {
                            property: key.clone(),
                            op,
                            value,
                        };
                        let filters = [named.clone(), section];
                        let page =
                            node_page(&schema, node_type, &filters, None, &PageStart::First, 50)
                                .unwrap();
                        assert_compiles(&page);
                        let block = if op == FilterOp::IsEmpty {
                            "not {"
                        } else {
                            "exists {"
                        };
                        assert!(page.text.contains(block), "{}", page.text);
                        assert_compiles(&node_count(&schema, node_type, &filters).unwrap());
                    }
                }
            }
        }
        for edge_name in ["WorksAt", "Knows", "Contributes", "Owns"] {
            let edge = schema.edge(edge_name).unwrap();
            for (end, end_type) in [(EdgeEnd::From, &edge.from), (EdgeEnd::To, &edge.to)] {
                let node = schema.node(end_type).unwrap();
                for property in node.properties.iter().filter(|p| GroupBy::allowed(p)) {
                    let key = endpoint_property_key(end, &property.name);
                    let counts = endpoint_value_counts(&schema, edge_name, &[], &key, 200).unwrap();
                    assert_compiles(&counts);
                    for (op, value) in [
                        (FilterOp::Eq, sample_property_value(property)),
                        (FilterOp::IsEmpty, Value::Null),
                    ] {
                        let filters = [Filter {
                            property: key.clone(),
                            op,
                            value,
                        }];
                        let page =
                            edge_page(&schema, edge_name, &filters, None, &PageStart::First, 50)
                                .unwrap();
                        assert_compiles(&page);
                        assert_compiles(&edge_count(&schema, edge_name, &filters).unwrap());
                    }
                }
            }
        }
        // A neighbour's or an end's key is not a property of the row, nor a relationship.
        assert!(neighbour_value_counts(&schema, "Person", &[], "out:WorksAt", 10).is_err());
        assert!(endpoint_value_counts(&schema, "WorksAt", &[], "role", 10).is_err());
        assert!(neighbour_value_counts(&schema, "Person", &[], "out:WorksAt.slug", 10).is_err());
    }

    #[test]
    fn group_keys_name_one_kind_each() {
        assert_eq!(parse_group_key("title"), GroupKey::Property("title"));
        assert_eq!(
            parse_group_key("out:WorksAt"),
            GroupKey::Relationship(Direction::Outgoing, "WorksAt")
        );
        assert_eq!(
            parse_group_key("in:WorksAt.city"),
            GroupKey::NeighbourProperty {
                direction: Direction::Incoming,
                edge: "WorksAt",
                property: "city",
            }
        );
        assert_eq!(
            parse_group_key("to.city"),
            GroupKey::EndpointProperty {
                end: EdgeEnd::To,
                property: "city",
            }
        );
        // A neighbour's property is not a relationship.
        assert_eq!(parse_relationship_key("out:WorksAt.city"), None);
        assert!(parse_group_key("title").is_own_property());
        assert!(!parse_group_key("out:WorksAt.city").is_own_property());
    }

    /// A value of `property`'s type, for a filter on it.
    fn sample_property_value(property: &Property) -> Value {
        match property.kind {
            ScalarKind::Bool => json!(true),
            ScalarKind::Integer => json!(1),
            ScalarKind::Date => json!("2020-01-01"),
            _ => match &property.enum_values {
                Some(values) => json!(values[0]),
                None => json!("x"),
            },
        }
    }

    #[test]
    fn filter_operators_round_trip_through_their_keys() {
        for op in FilterOp::ALL {
            assert_eq!(FilterOp::from_key(op.key()), Some(op));
        }
        assert_eq!(FilterOp::from_key("nope"), None);
    }

    #[test]
    fn page_relationship_reads_compile_for_every_group() {
        let schema = dev();
        let ids = vec!["person-000000".to_owned(), "person-000001".to_owned()];
        for node in &schema.nodes {
            for group in schema.relationships_of(&node.name) {
                let degrees = page_degrees(&schema, &node.name, group, &ids).unwrap();
                assert!(degrees.text.contains("$n.@id in $ids"), "{}", degrees.text);
                assert_compiles(&degrees);
                let sample = page_neighbours(&schema, &node.name, group, &ids, 300).unwrap();
                assert!(sample.text.contains("limit 300"));
                assert_compiles(&sample);
            }
        }
        let group = &schema.relationships_of("Person")[0];
        let back = reversed(group, "Person");
        assert_eq!(back.other_type, "Person");
        assert_ne!(back.direction, group.direction);
    }

    #[test]
    fn sorted_pages_read_values_then_nulls_and_compile() {
        let schema = dev();
        let sort = Sort {
            property: "title".into(),
            descending: false,
        };
        let first = node_page(&schema, "Person", &[], Some(&sort), &PageStart::First, 50).unwrap();
        assert!(
            first.text.contains("$n.title is not null"),
            "{}",
            first.text
        );
        assert!(first.text.contains("order { $n.title asc, $n.@id asc }"));
        assert_compiles(&first);
        assert_no_cursor(&first);
        let next = node_page(
            &schema,
            "Person",
            &[],
            Some(&Sort {
                descending: true,
                ..sort.clone()
            }),
            &PageStart::After {
                id: "person-000010".into(),
                value: Value::String("Engineer".into()),
            },
            50,
        )
        .unwrap();
        assert!(
            next.text.contains(
                "$n.title < $after_value or ($n.title = $after_value and $n.@id > $after)"
            ),
            "{}",
            next.text
        );
        assert_eq!(next.params["after_value"], "Engineer");
        assert_compiles(&next);
        let nulls = node_page(
            &schema,
            "Person",
            &[],
            Some(&sort),
            &PageStart::Nulls {
                after: String::new(),
            },
            50,
        )
        .unwrap();
        assert!(nulls.text.contains("$n.title is null"));
        assert!(nulls.text.contains("order { $n.@id asc }"));
        assert_compiles(&nulls);
        // The rows without a value, from their start: no cursor; after one of them, its `@id`.
        assert_no_cursor(&nulls);
        let more_nulls = node_page(
            &schema,
            "Person",
            &[],
            Some(&sort),
            &PageStart::Nulls {
                after: "person-000003".into(),
            },
            50,
        )
        .unwrap();
        assert_compiles(&more_nulls);
        assert!(
            more_nulls
                .text
                .contains("$n.title is null\n    $n.@id > $after"),
            "{}",
            more_nulls.text
        );
        assert_eq!(more_nulls.params["after"], json!("person-000003"));
        // Typed values: a date and an integer bind with their own types.
        for (type_name, property, value) in [
            ("Person", "born", Value::String("1980-01-01".into())),
            ("Company", "founded", Value::from(1990)),
        ] {
            let page = node_page(
                &schema,
                type_name,
                &[],
                Some(&Sort {
                    property: property.into(),
                    descending: false,
                }),
                &PageStart::After {
                    id: "x".into(),
                    value,
                },
                10,
            )
            .unwrap();
            assert_compiles(&page);
        }
        let edges = edge_page(
            &schema,
            "WorksAt",
            &[],
            Some(&Sort {
                property: "since".into(),
                descending: true,
            }),
            &PageStart::First,
            10,
        )
        .unwrap();
        assert_compiles(&edges);
        assert!(matches!(
            node_page(
                &schema,
                "Person",
                &[],
                Some(&Sort {
                    property: "tags".into(),
                    descending: false
                }),
                &PageStart::First,
                10
            ),
            Err(BuildError::UnknownProperty { .. })
        ));
    }

    #[test]
    fn the_example_read_compiles_and_names_its_columns() {
        let schema = dev();
        let text = example_read(&schema).unwrap();
        let result = check(&schema, &text);
        assert!(
            result.diagnostics.is_empty(),
            "{text}\n{:?}",
            result.diagnostics
        );
        let query = &result.queries[0];
        // The first node type in the compiled schema; the dev schema's is `Company`.
        assert_eq!(schema.nodes[0].name, "Company");
        assert_eq!(query.name, "list_company");
        assert!(!query.is_mutation);
        // The compiler names a projected property by the property alone (`slug`, not
        // `c.slug` as the server does), in projection order.
        let names: Vec<&str> = query.columns.iter().map(|c| c.name.as_str()).collect();
        let returned = text.split("return { ").nth(1).unwrap();
        let returned: Vec<&str> = returned[..returned.find(" }").unwrap()]
            .split(", ")
            .map(|c| c.trim_start_matches("$c."))
            .collect();
        assert_eq!(names, returned);
        assert_eq!(names[..2], ["slug", "name"]);
        assert_eq!(snake_case("WorksAt"), "works_at");
    }

    /// A page from the start names no row to come after, in its text or its parameters: an
    /// `@id > ""` every row passes still costs the server several times the page.
    fn assert_no_cursor(query: &BuiltQuery) {
        assert!(!query.text.contains(".@id >"), "{}", query.text);
        assert!(!query.params.contains_key("after"), "{:?}", query.params);
    }

    #[test]
    fn node_pages_compile_with_and_without_filters() {
        let schema = dev();
        // The first page: no cursor, the same order and limit.
        let first = node_page(&schema, "Person", &[], None, &PageStart::First, 100).unwrap();
        assert_compiles(&first);
        assert_no_cursor(&first);
        assert!(first.params.is_empty(), "{:?}", first.params);
        assert!(
            first.text.contains("order { $n.@id asc }\n  limit 100"),
            "{}",
            first.text
        );
        let fields = node_page_fields(&schema, "Person", &[], None, &PageStart::First, 100, &[]);
        assert_no_cursor(&fields.unwrap());
        let filters = [
            Filter {
                property: "title".into(),
                op: FilterOp::Eq,
                value: json!("Engineer"),
            },
            Filter {
                property: "email".into(),
                op: FilterOp::IsNotEmpty,
                value: Value::Null,
            },
            Filter {
                property: "born".into(),
                op: FilterOp::Gt,
                value: json!("1980-01-01"),
            },
        ];
        let page = node_page(
            &schema,
            "Person",
            &filters,
            None,
            &PageStart::After {
                id: "person-000010".into(),
                value: Value::Null,
            },
            50,
        )
        .unwrap();
        assert_compiles(&page);
        assert_eq!(page.params["after"], json!("person-000010"));
        assert!(page.text.contains("$n.@id > $after"), "{}", page.text);
        assert!(
            page.text.contains("order { $n.@id asc }\n  limit 50"),
            "{}",
            page.text
        );
        let first = node_page(&schema, "Person", &filters, None, &PageStart::First, 50).unwrap();
        assert_compiles(&first);
        assert_no_cursor(&first);
        assert_compiles(&node_count(&schema, "Person", &filters).unwrap());
        // A date preset reads its range: on or after its start and before its end.
        let today = [Filter {
            property: "born".into(),
            op: FilterOp::Today,
            value: json!(["2026-10-14", "2026-10-15"]),
        }];
        let page = node_page(&schema, "Person", &today, None, &PageStart::First, 50).unwrap();
        assert_compiles(&page);
        assert!(
            page.text.contains(">= $f0") && page.text.contains("< $f0_end"),
            "{}",
            page.text
        );
        assert_eq!(page.params["f0_end"], json!("2026-10-15"));
    }

    #[test]
    fn list_filters_take_one_element() {
        let schema = dev();
        let tags = schema.node("Person").unwrap().property("tags").unwrap();
        assert_eq!(
            FilterOp::for_property(tags),
            vec![FilterOp::Contains, FilterOp::IsEmpty, FilterOp::IsNotEmpty]
        );
        let filters = [Filter {
            property: "tags".into(),
            op: FilterOp::Contains,
            value: json!("graphs"),
        }];
        let page = node_page(&schema, "Person", &filters, None, &PageStart::First, 100).unwrap();
        assert!(page.text.contains("$f0: String"), "{}", page.text);
        assert_compiles(&page);
        assert_compiles(&node_count(&schema, "Person", &filters).unwrap());
    }

    /// Every operator a node's or an edge's property offers compiles, on the dev schema and on
    /// one with every kind of full-text declaration. Before, "matches words" was offered on a
    /// composite key's members and on an edge's indexed property, and failed the compiler's
    /// T27 and its edge-property refusal.
    #[test]
    fn every_offered_filter_op_compiles() {
        let filter = |property: &crate::schema::Property, op| {
            let value = match property.kind {
                crate::ScalarKind::Integer => json!(1),
                crate::ScalarKind::Float => json!(1.5),
                crate::ScalarKind::Bool => json!(true),
                crate::ScalarKind::Date => json!("2020-01-01"),
                _ => json!("x"),
            };
            [Filter {
                property: property.name.clone(),
                op,
                value,
            }]
        };
        for schema in [dev(), indexes()] {
            for node in &schema.nodes {
                for property in node.properties.iter().filter(|p| p.projectable()) {
                    for op in FilterOp::for_property(property) {
                        let filters = filter(property, op);
                        let page =
                            node_page(&schema, &node.name, &filters, None, &PageStart::First, 10)
                                .unwrap();
                        assert_compiles_in(&schema, &page);
                    }
                }
            }
            for edge in &schema.edges {
                for property in edge.properties.iter().filter(|p| p.projectable()) {
                    for op in FilterOp::for_property(property) {
                        let filters = filter(property, op);
                        let page =
                            edge_page(&schema, &edge.name, &filters, None, &PageStart::First, 10)
                                .unwrap();
                        assert_compiles_in(&schema, &page);
                    }
                }
            }
        }
        let schema = dev();
        let name = schema.node("Person").unwrap().property("name").unwrap();
        assert!(!FilterOp::for_property(name).contains(&FilterOp::IsEmpty));
    }

    #[test]
    fn node_by_id_compiles() {
        let schema = dev();
        let query = node_by_id(&schema, "Person", "person-000000").unwrap();
        assert_compiles(&query);
        assert_eq!(query.params["id"], json!("person-000000"));
        let ids = ["person-000000".to_owned(), "person-000001".to_owned()];
        let query = nodes_fields_by_id(&schema, "Person", &ids, &["name".to_owned()]).unwrap();
        assert_compiles(&query);
        assert_eq!(query.params["ids"], json!(ids));
        assert!(query.text.contains("$n.name as v_name"), "{}", query.text);
        assert!(query.text.contains("limit 2"), "{}", query.text);
        assert!(nodes_fields_by_id(&schema, "Person", &ids, &["nope".to_owned()]).is_err());
    }

    /// A node's history reads the node, and each relationship group's edges with their ids,
    /// at either end (spec 046).
    #[test]
    fn a_nodes_history_reads_compile() {
        let schema = dev();
        let query = history_node(&schema, "Person", "person-000000").unwrap();
        assert_compiles(&query);
        assert_eq!(query.name, "node_history_node");
        for group in schema.relationships_of("Person") {
            let query = history_edges(&schema, "Person", group, "person-000000", 1000).unwrap();
            assert_compiles(&query);
            assert!(query.text.contains("$e.@id as edge"), "{}", query.text);
        }
    }

    /// A keyed edge is changed in place by an upsert under the same id, so its history reads
    /// its properties outside the key; an edge without a key is read by its id alone (review of
    /// #162).
    #[test]
    fn a_keyed_edges_history_reads_what_an_upsert_changes() {
        let schema = SchemaModel::parse(
            "node Person {\n  name: String @key\n}\n\
             edge Knows: Person -> Person {\n  since: String?\n  @key(@src, @dst)\n}\n\
             edge Met: Person -> Person {\n  place: String?\n}\n",
        )
        .unwrap();
        let knows = schema.edge("Knows").unwrap();
        assert!(knows.keyed);
        let names: Vec<&str> = knows
            .changed_in_place()
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, ["since"]);
        assert!(!schema.edge("Met").unwrap().keyed);
        for group in schema.relationships_of("Person") {
            let query = history_edges(&schema, "Person", group, "ada", 1000).unwrap();
            assert_compiles_in(&schema, &query);
            let reads_since = query.text.contains("$e.since as v_since");
            assert_eq!(reads_since, group.edge == "Knows", "{}", query.text);
            assert!(!query.text.contains("place"), "{}", query.text);
        }
    }

    /// A gallery of listed rows reads them whole, by id, in id order (spec 035).
    #[test]
    fn listed_nodes_are_read_whole_by_id() {
        let schema = dev();
        let ids = ["person-000001".to_owned(), "person-000000".to_owned()];
        let query = nodes_by_ids(&schema, "Person", &ids).unwrap();
        assert_compiles(&query);
        assert_eq!(query.params["ids"], json!(ids));
        assert!(query.text.contains("return { $n }"), "{}", query.text);
        assert!(
            query.text.contains("order { $n.@id asc }"),
            "{}",
            query.text
        );
        assert!(query.text.contains("limit 2"), "{}", query.text);
        assert!(nodes_by_ids(&schema, "Nope", &ids).is_err());
    }

    #[test]
    fn a_node_read_as_fields_leaves_out_the_properties_named() {
        let schema = dev();
        let query =
            node_fields_by_id(&schema, "Person", "person-000000", &["born".to_owned()]).unwrap();
        assert_compiles(&query);
        assert!(query.text.contains("$n.name as v_name"), "{}", query.text);
        assert!(!query.text.contains("born"), "{}", query.text);
    }

    #[test]
    fn a_page_read_as_fields_leaves_out_the_properties_named() {
        let schema = dev();
        let without = ["born".to_owned()];
        let query = node_page_fields(
            &schema,
            "Person",
            &[],
            None,
            &PageStart::First,
            50,
            &without,
        )
        .unwrap();
        assert_compiles(&query);
        assert!(query.text.contains("$n.name as v_name"), "{}", query.text);
        assert!(!query.text.contains("born"), "{}", query.text);
        let edges = edge_page_without(
            &schema,
            "WorksAt",
            &[],
            None,
            &PageStart::First,
            50,
            &["role".to_owned()],
        )
        .unwrap();
        assert_compiles(&edges);
        assert!(!edges.text.contains("role"), "{}", edges.text);
    }

    /// At a commit without a property no row has a value for it: a sort on it pages an empty
    /// run of values, then every row by `@id`; a filter for no value is left out, and any
    /// other filter on it reads no rows. No read names the property.
    #[test]
    fn a_page_without_a_property_sorts_and_filters_as_if_no_row_held_it() {
        let schema = dev();
        let without = ["born".to_owned()];
        let born = Sort {
            property: "born".into(),
            descending: false,
        };
        let page = |filters: &[Filter], sort: Option<&Sort>, start: &PageStart| {
            let query =
                node_page_fields(&schema, "Person", filters, sort, start, 50, &without).unwrap();
            assert_compiles(&query);
            assert!(!query.text.contains("born"), "{}", query.text);
            query.text
        };
        assert!(page(&[], Some(&born), &PageStart::First).contains("limit 0"));
        let nulls = page(
            &[],
            Some(&born),
            &PageStart::Nulls {
                after: "person-000003".into(),
            },
        );
        assert!(
            nulls.contains("limit 50") && nulls.contains("$n.@id > $after"),
            "{nulls}"
        );
        // Every row, by `@id` from the start: no cursor.
        let from_start = page(
            &[],
            Some(&born),
            &PageStart::Nulls {
                after: String::new(),
            },
        );
        assert!(
            from_start.contains("limit 50") && !from_start.contains("@id >"),
            "{from_start}"
        );
        let filter = |op| Filter {
            property: "born".into(),
            op,
            value: json!("1815-12-10"),
        };
        assert!(page(&[filter(FilterOp::IsEmpty)], None, &PageStart::First).contains("limit 50"));
        for op in [
            FilterOp::Eq,
            FilterOp::Ne,
            FilterOp::Gt,
            FilterOp::IsNotEmpty,
        ] {
            assert!(page(&[filter(op)], None, &PageStart::First).contains("limit 0"));
            assert_eq!(filters_without(&[filter(op)], &without), None);
        }
        assert_eq!(
            filters_without(&[filter(FilterOp::IsEmpty)], &without),
            Some(Vec::new())
        );

        let role = Sort {
            property: "role".into(),
            descending: true,
        };
        let edges = edge_page_without(
            &schema,
            "WorksAt",
            &[],
            Some(&role),
            &PageStart::First,
            50,
            &["role".to_owned()],
        )
        .unwrap();
        assert_compiles(&edges);
        assert!(
            !edges.text.contains("role") && edges.text.contains("limit 0"),
            "{}",
            edges.text
        );
    }

    #[test]
    fn a_group_has_choices_exactly_when_it_offers_some() {
        let schema = dev();
        for node in &schema.nodes {
            for group in schema.relationships_of(&node.name) {
                assert_eq!(
                    GroupBy::has_choices(&schema, group),
                    !GroupBy::choices(&schema, group).is_empty(),
                    "{group:?}"
                );
            }
        }
    }

    #[test]
    fn the_head_probe_compiles_and_reads_no_rows() {
        let query = head_probe(&dev()).unwrap();
        assert_compiles(&query);
        assert!(query.text.contains("limit 0"), "{}", query.text);
        assert!(query.params.is_empty());
    }

    #[test]
    fn edge_pages_and_counts_compile() {
        let schema = dev();
        for edge in &schema.edges {
            let first = edge_page(&schema, &edge.name, &[], None, &PageStart::First, 100).unwrap();
            assert_compiles(&first);
            assert_no_cursor(&first);
            assert!(
                first.text.contains("order { $e.@id asc }\n  limit 100"),
                "{}",
                first.text
            );
            assert_compiles(&edge_count(&schema, &edge.name, &[]).unwrap());
        }
        let filters = [
            Filter {
                property: "role".into(),
                op: FilterOp::Eq,
                value: json!("lead"),
            },
            Filter {
                property: "since".into(),
                op: FilterOp::IsNotEmpty,
                value: Value::Null,
            },
        ];
        let page = edge_page(
            &schema,
            "WorksAt",
            &filters,
            None,
            &PageStart::After {
                id: "01J".into(),
                value: Value::Null,
            },
            50,
        )
        .unwrap();
        assert_compiles(&page);
        assert!(page.text.contains("$e.role as e_role"), "{}", page.text);
        assert!(page.text.contains("$e.@id > $after"), "{}", page.text);
        assert_eq!(page.params["after"], json!("01J"));
        assert_compiles(&edge_count(&schema, "WorksAt", &filters).unwrap());
        assert!(matches!(
            edge_page(&schema, "Nope", &[], None, &PageStart::First, 1),
            Err(BuildError::UnknownEdge(_))
        ));
    }

    #[test]
    fn relationship_queries_compile_in_both_directions() {
        let schema = dev();
        for group in schema.relationships_of("Person") {
            let page = neighbours(
                &schema,
                "Person",
                group,
                "person-000000",
                None,
                Narrow::default(),
                50,
            )
            .unwrap();
            assert_compiles(&page);
            // Each neighbour comes with the edge that relates it, which removing it names.
            assert!(page.text.contains("$e.@id as edge_id"), "{}", page.text);
            // The first page names no neighbour to come after; order and limit as any page's.
            assert_no_cursor(&page);
            assert!(
                page.text
                    .contains("order { $m.@id asc, $e.@id asc }\n  limit 50"),
                "{}",
                page.text
            );
            // The pages after a neighbour, or after one edge of it, and the edges counted.
            for (after, cursor) in [
                (After::Neighbour("person-000001"), "$m.@id > $after\n"),
                (
                    After::Edge {
                        neighbour: "person-000001",
                        edge: "e-1",
                    },
                    "($m.@id > $after or ($m.@id = $after and $e.@id > $after_edge))\n",
                ),
            ] {
                let next = neighbours(
                    &schema,
                    "Person",
                    group,
                    "person-000000",
                    Some(after),
                    Narrow::default(),
                    50,
                )
                .unwrap();
                assert_compiles(&next);
                assert!(next.text.contains(cursor), "{}", next.text);
                assert_eq!(next.params["after"], json!("person-000001"));
            }
            assert_compiles(&edge_degree(&schema, "Person", group, "person-000000").unwrap());
        }
        for group in schema.relationships_of("Company") {
            let search = Narrow {
                search: Some("ada"),
                value: None,
                filters: &[],
                sort: None,
            };
            assert_compiles(
                &neighbours(&schema, "Company", group, "company-00000", None, search, 50).unwrap(),
            );
        }
    }

    #[test]
    fn neighbours_group_by_a_property_of_either_end_and_narrow_to_one_value() {
        let schema = dev();
        for node_type in ["Person", "Company", "Project"] {
            for group in schema.relationships_of(node_type) {
                for by in GroupBy::choices(&schema, group) {
                    let values =
                        neighbour_values(&schema, node_type, group, "x", &by, &[], 100).unwrap();
                    assert_compiles(&values);
                    assert!(values.text.contains("order { n desc, value asc }"));
                    let related = by.on == GroupOn::Relationship;
                    if related {
                        let without =
                            neighbours_without(&schema, node_type, group, "x", &by, &[]).unwrap();
                        assert_compiles(&without);
                    }
                    for value in [json!(null), sample_value(&schema, group, &by)] {
                        let narrow = Narrow {
                            search: Some("a"),
                            value: Some((&by, &value)),
                            filters: &[],
                            sort: None,
                        };
                        let page =
                            neighbours(&schema, node_type, group, "x", None, narrow, 50).unwrap();
                        assert_compiles(&page);
                        let none = if related { "not {" } else { "is null" };
                        assert_eq!(page.text.contains(none), value.is_null(), "{}", page.text);
                    }
                }
            }
        }
        let works_at = schema
            .relationships_of("Company")
            .iter()
            .find(|group| group.edge == "WorksAt")
            .unwrap();
        let choices: Vec<String> = GroupBy::choices(&schema, works_at)
            .iter()
            .map(|by| format!("{:?} {}", by.on, by.property))
            .collect();
        assert_eq!(
            choices,
            [
                "Node name",
                "Node title",
                "Node email",
                "Node born",
                "Edge role",
                "Edge since",
                "Relationship out:Contributes",
                "Relationship out:Knows",
                "Relationship out:WorksAt",
                "Relationship in:Knows"
            ],
            "the key, lists, and vectors are left out"
        );
        let sections: Vec<(String, usize)> = GroupBy::sections(&schema, works_at)
            .into_iter()
            .map(|(heading, section)| (heading, section.len()))
            .collect();
        assert_eq!(
            sections,
            [
                ("Person".to_owned(), 4),
                ("WorksAt".to_owned(), 2),
                ("Person's relationships".to_owned(), 4),
            ],
            "the choices in their sections, in order"
        );
        let knows_group = schema
            .relationships_of("Person")
            .iter()
            .find(|group| group.edge == "Knows")
            .unwrap();
        assert!(
            GroupBy::sections(&schema, knows_group)
                .iter()
                .all(|(heading, _)| heading != "Knows"),
            "an edge with no property has no section"
        );
        let by_company = GroupBy {
            on: GroupOn::Relationship,
            property: "out:WorksAt".into(),
        };
        let knows = schema
            .relationships_of("Person")
            .iter()
            .find(|group| group.edge == "Knows")
            .unwrap();
        let values = neighbour_values(&schema, "Person", knows, "x", &by_company, &[], 10).unwrap();
        assert!(values.text.contains("$m worksAt $v"), "{}", values.text);
        assert!(values.text.contains("$v.name as label"), "{}", values.text);
        assert_eq!(by_company.label(), "worksAt →");
        let elsewhere = GroupBy {
            on: GroupOn::Relationship,
            property: "out:Owns".into(),
        };
        assert!(
            neighbour_values(&schema, "Person", knows, "x", &elsewhere, &[], 10).is_err(),
            "a relationship of another type"
        );
        let key = GroupBy {
            on: GroupOn::Node,
            property: "slug".into(),
        };
        assert!(neighbour_values(&schema, "Company", works_at, "x", &key, &[], 10).is_err());
    }

    /// A value of the grouping property's type, as a bucket would hold it.
    fn sample_value(schema: &SchemaModel, group: &RelationshipGroup, by: &GroupBy) -> Value {
        if by.on == GroupOn::Relationship {
            return json!("company-00001");
        }
        let property = by.resolve(schema, group).unwrap();
        match property.kind {
            ScalarKind::Bool => json!(true),
            ScalarKind::Integer => json!(3),
            ScalarKind::Date => json!("2024-01-02"),
            _ => match &property.enum_values {
                Some(values) => json!(values[0]),
                None => json!("Engineer"),
            },
        }
    }

    /// People, the companies they work at with the edge's own properties, and the cities and
    /// countries the companies are in: three hops (spec 025).
    const HOPS: &str = "node Person {\n  slug: String @key\n  name: String\n}\n\
        node Company {\n  slug: String @key\n  city: String?\n  employees: I32?\n  revenue: F64?\n  founded: Date?\n}\n\
        node City {\n  slug: String @key\n  name: String\n}\n\
        node Country {\n  slug: String @key\n  name: String\n}\n\
        edge WorksAt: Person -> Company {\n  since: Date?\n  role: String?\n  hours: I32?\n}\n\
        edge LocatedIn: Company -> City\n\
        edge InCountry: City -> Country\n";

    fn test(property: &str, op: FilterOp, value: Value) -> GroupTest {
        GroupTest {
            property: property.into(),
            op,
            value,
        }
    }

    fn group(key: &str, group: Group) -> Filter {
        Filter {
            property: key.into(),
            op: FilterOp::Where,
            value: group.to_value(),
        }
    }

    #[test]
    fn every_kind_of_group_compiles() {
        let schema = SchemaModel::parse(HOPS).unwrap();
        let berlin_and_big = Group {
            tests: vec![
                test("city", FilterOp::Eq, json!("Berlin")),
                test("employees", FilterOp::Gt, json!(100)),
            ],
            ..Group::default()
        };
        let three_hops = Group {
            tests: vec![test(
                "out:LocatedIn",
                FilterOp::Where,
                Group {
                    tests: vec![test(
                        "out:InCountry",
                        FilterOp::Where,
                        Group {
                            tests: vec![test("name", FilterOp::Eq, json!("Germany"))],
                            ..Group::default()
                        }
                        .to_value(),
                    )],
                    ..Group::default()
                }
                .to_value(),
            )],
            ..Group::default()
        };
        let cases = [
            ("two tests on one company", berlin_and_big.clone()),
            (
                "the edge's own properties",
                Group {
                    tests: vec![
                        test("@since", FilterOp::Gt, json!("2020-01-01")),
                        test("@role", FilterOp::Eq, json!("CTO")),
                        test(
                            "@since",
                            FilterOp::Last30Days,
                            json!(["2026-10-09", "2026-11-08"]),
                        ),
                    ],
                    ..Group::default()
                },
            ),
            ("three hops", three_hops),
            (
                "a hop as a neighbour's property, and a relationship test",
                Group {
                    tests: vec![
                        test("out:LocatedIn.name", FilterOp::Eq, json!("Berlin")),
                        test("out:LocatedIn", FilterOp::HasAny, Value::Null),
                        test(ID_FILTER, FilterOp::Eq, json!("acme")),
                    ],
                    ..Group::default()
                },
            ),
            (
                "none of them",
                Group {
                    quantifier: Quantifier::None,
                    ..berlin_and_big.clone()
                },
            ),
            (
                "every one",
                Group {
                    quantifier: Quantifier::Every,
                    ..berlin_and_big.clone()
                },
            ),
            (
                "every one, no test",
                Group {
                    quantifier: Quantifier::Every,
                    ..Group::default()
                },
            ),
            (
                "at least two",
                Group {
                    quantifier: Quantifier::AtLeast,
                    count: Some(2),
                    ..berlin_and_big.clone()
                },
            ),
            (
                "at most one",
                Group {
                    quantifier: Quantifier::AtMost,
                    count: Some(1),
                    ..berlin_and_big.clone()
                },
            ),
            (
                "the total of an edge property",
                Group {
                    quantifier: Quantifier::Sum,
                    of: Some("@hours".into()),
                    compare: Some(FilterOp::Gt),
                    than: Some(json!(100)),
                    ..Group::default()
                },
            ),
            (
                "the average of whole numbers",
                Group {
                    quantifier: Quantifier::Avg,
                    of: Some("employees".into()),
                    compare: Some(FilterOp::Ge),
                    than: Some(json!(50.5)),
                    ..berlin_and_big.clone()
                },
            ),
            (
                "the latest date",
                Group {
                    quantifier: Quantifier::Max,
                    of: Some("founded".into()),
                    compare: Some(FilterOp::Lt),
                    than: Some(json!("2000-01-01")),
                    ..Group::default()
                },
            ),
            (
                "the smallest fraction",
                Group {
                    quantifier: Quantifier::Min,
                    of: Some("revenue".into()),
                    compare: Some(FilterOp::Le),
                    than: Some(json!(1.5)),
                    ..Group::default()
                },
            ),
        ];
        for (what, case) in cases {
            let filters = [
                Filter {
                    property: "name".into(),
                    op: FilterOp::Contains,
                    value: json!("a"),
                },
                group("out:WorksAt", case),
            ];
            let page = node_page(&schema, "Person", &filters, None, &PageStart::First, 50)
                .unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_compiles_in(&schema, &page);
            assert_compiles_in(&schema, &node_count(&schema, "Person", &filters).unwrap());
            let stored = stored_view_query(&schema, "Person", &filters, None, what).unwrap();
            assert_compiles_in(&schema, &stored);
        }
        // Two tests on one company are one block with one record.
        let page = node_page(
            &schema,
            "Person",
            &[group("out:WorksAt", berlin_and_big.clone())],
            None,
            &PageStart::First,
            50,
        )
        .unwrap();
        assert_eq!(page.text.matches("exists {").count(), 1, "{}", page.text);
        assert!(page.text.contains("$r0.city = $f0_0"), "{}", page.text);
        assert!(page.text.contains("$r0.employees > $f0_1"), "{}", page.text);
        assert!(
            matches!(&page.depends, Depends::Types { edges, .. } if edges.contains(&"WorksAt".to_owned())),
            "{:?}",
            page.depends
        );
        // A stored query names the parameters by the path to them.
        let stored = stored_view_query(
            &schema,
            "Person",
            &[group("out:WorksAt", berlin_and_big)],
            None,
            "Berlin",
        )
        .unwrap();
        assert!(
            stored.params.contains_key("works_at_city"),
            "{:?}",
            stored.params
        );
        assert!(
            stored.params.contains_key("works_at_employees"),
            "{:?}",
            stored.params
        );
    }

    #[test]
    fn a_group_refuses_what_it_cannot_say() {
        let schema = SchemaModel::parse(HOPS).unwrap();
        let build = |g: Group| {
            node_page(
                &schema,
                "Person",
                &[group("out:WorksAt", g)],
                None,
                &PageStart::First,
                10,
            )
        };
        // Four hops: WorksAt, LocatedIn, InCountry, then a group inside that.
        let four = Group {
            tests: vec![test(
                "out:LocatedIn",
                FilterOp::Where,
                Group {
                    tests: vec![test(
                        "out:InCountry",
                        FilterOp::Where,
                        Group {
                            tests: vec![test(
                                "in:InCountry",
                                FilterOp::Where,
                                Group::default().to_value(),
                            )],
                            ..Group::default()
                        }
                        .to_value(),
                    )],
                    ..Group::default()
                }
                .to_value(),
            )],
            ..Group::default()
        };
        assert!(matches!(build(four), Err(BuildError::TooDeep)));
        assert!(matches!(
            build(Group {
                quantifier: Quantifier::AtLeast,
                ..Group::default()
            }),
            Err(BuildError::BadGroup(_))
        ));
        // A total of text is no total.
        assert!(matches!(
            build(Group {
                quantifier: Quantifier::Sum,
                of: Some("city".into()),
                compare: Some(FilterOp::Gt),
                than: Some(json!(1)),
                ..Group::default()
            }),
            Err(BuildError::BadGroup(_))
        ));
        assert!(matches!(
            build(Group {
                tests: vec![test("@nope", FilterOp::Eq, json!(1))],
                ..Group::default()
            }),
            Err(BuildError::UnknownProperty { .. })
        ));
        assert!(matches!(
            build(Group {
                tests: vec![test(WHERE_FILTER, FilterOp::Expr, json!("1 = 1"))],
                ..Group::default()
            }),
            Err(BuildError::NotInGroup(_))
        ));
    }

    #[test]
    fn a_group_of_one_test_is_kept_as_the_neighbour_property_it_means() {
        let one = Group {
            tests: vec![test("city", FilterOp::Eq, json!("Berlin"))],
            ..Group::default()
        };
        let flat = group_filter("out:WorksAt", &one);
        assert_eq!(flat.property, "out:WorksAt.city");
        assert_eq!(flat.op, FilterOp::Eq);
        assert_eq!(
            as_group(&flat),
            Some(("out:WorksAt".to_owned(), one.clone()))
        );
        let none_hold = Filter {
            property: "out:WorksAt.city".into(),
            op: FilterOp::IsEmpty,
            value: Value::Null,
        };
        let (key, as_one) = as_group(&none_hold).unwrap();
        assert_eq!(as_one.quantifier, Quantifier::None);
        assert_eq!(group_filter(&key, &as_one), none_hold);
        // An edge property, two tests or another quantifier stay a group.
        for kept in [
            Group {
                tests: vec![test("@role", FilterOp::Eq, json!("CTO"))],
                ..Group::default()
            },
            Group {
                quantifier: Quantifier::Every,
                ..one.clone()
            },
            Group {
                tests: vec![
                    test("city", FilterOp::Eq, json!("Berlin")),
                    test("employees", FilterOp::Gt, json!(1)),
                ],
                ..Group::default()
            },
        ] {
            let filter = group_filter("out:WorksAt", &kept);
            assert_eq!(filter.op, FilterOp::Where);
            assert_eq!(Group::read(&filter.value), Some(kept));
        }
        // A view keeps a group's operators by their keys.
        let value = one.to_value();
        assert_eq!(value["tests"][0]["op"], json!("eq"));
        assert_eq!(value["quantifier"], json!("any"));
    }

    #[test]
    fn membership_presets_and_relationship_filters_compile() {
        let schema = dev();
        let filters = [
            Filter {
                property: "title".into(),
                op: FilterOp::In,
                value: json!(["Founder", "Engineer"]),
            },
            Filter {
                property: "born".into(),
                op: FilterOp::Last30Days,
                value: json!("2026-09-12"),
            },
            Filter {
                property: "out:WorksAt".into(),
                op: FilterOp::HasAny,
                value: Value::Null,
            },
            Filter {
                property: "in:Knows".into(),
                op: FilterOp::HasNone,
                value: Value::Null,
            },
            Filter {
                property: "out:Contributes".into(),
                op: FilterOp::RelatedTo,
                value: json!("project-00036"),
            },
        ];
        let page = node_page(&schema, "Person", &filters, None, &PageStart::First, 100).unwrap();
        assert_compiles(&page);
        assert!(page.text.contains("$n.title in $f0"), "{}", page.text);
        assert!(page.text.contains("$n.born >= $f1"), "{}", page.text);
        assert!(page.text.contains("exists {"), "{}", page.text);
        assert!(
            page.text
                .contains("not {\n      $r3: Person\n      $r3 knows $n"),
            "{}",
            page.text
        );
        assert!(page.text.contains("$r4.@id = $f4"), "{}", page.text);
        assert_compiles(&node_count(&schema, "Person", &filters).unwrap());
        assert_eq!(relationship_label("in:Knows").as_deref(), Some("← knows"));
        assert!(matches!(
            node_page(
                &schema,
                "Person",
                &[Filter {
                    property: "out:Likes".into(),
                    op: FilterOp::HasAny,
                    value: Value::Null,
                }],
                None,
                &PageStart::First,
                10
            ),
            Err(BuildError::UnknownEdge(_))
        ));
    }

    #[test]
    fn node_search_compiles_for_every_type() {
        let schema = dev();
        for node in &schema.nodes {
            let query = node_search(&schema, &node.name, "ada", 5).unwrap();
            assert_compiles(&query);
            assert_eq!(query.params["q0_0"], json!("ada"));
            assert_eq!(query.params["q0_1"], json!("Ada"));
            assert_compiles(&node_index(&schema, &node.name, 10).unwrap());
        }
        let person = node_search(&schema, "Person", "ada", 5).unwrap();
        assert!(
            person.text.contains("$n.name contains $q0_0"),
            "{}",
            person.text
        );
        // No text lists the type's first nodes: a field that names a node, just opened.
        let first = node_search(&schema, "Person", "", 5).unwrap();
        assert_compiles(&first);
        assert!(first.params.is_empty());
    }

    #[test]
    fn node_label_compiles_for_every_type() {
        let schema = dev();
        for node in &schema.nodes {
            let query = node_label(&schema, &node.name, "x").unwrap();
            assert_compiles(&query);
            assert!(query.text.contains("$n.name as label"), "{}", query.text);
        }
        assert!(matches!(
            node_label(&schema, "Nope", "x"),
            Err(BuildError::UnknownType(_))
        ));
    }

    #[test]
    fn node_label_without_a_label_property_returns_only_the_key() {
        let schema = SchemaModel::parse("node Tag {\n  slug: String @key\n}\n").unwrap();
        let query = node_label(&schema, "Tag", "t").unwrap();
        assert!(!query.text.contains("as label"), "{}", query.text);
        let result = check(&schema, &query.text);
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        // Nothing to read in a batch either: the key names it.
        assert!(
            node_labels(&schema, "Tag", &["t".into()])
                .unwrap()
                .is_none()
        );
    }

    /// Labels by id, for many nodes of one type in one read.
    #[test]
    fn node_labels_compile_for_every_type() {
        let schema = dev();
        let ids = vec!["a".to_owned(), "b".to_owned()];
        for node in &schema.nodes {
            let query = node_labels(&schema, &node.name, &ids).unwrap().unwrap();
            assert_compiles(&query);
            assert!(query.text.contains("$n.@id in $ids"), "{}", query.text);
            assert!(query.text.contains("$n.name as label"), "{}", query.text);
        }
        assert!(matches!(
            node_labels(&schema, "Nope", &ids),
            Err(BuildError::UnknownType(_))
        ));
    }

    /// One property of one node set, as a cell's edit is: one row of one cell.
    fn one_cell(
        schema: &SchemaModel,
        type_name: &str,
        property: &str,
        id: &str,
        old: Value,
        new: Value,
    ) -> Result<BuiltQuery, BuildError> {
        let edit = RowEdit {
            id: id.into(),
            cells: vec![(property.into(), old, new)],
        };
        update_rows(schema, type_name, &[edit])
    }

    #[test]
    fn writes_compile() {
        let schema = dev();
        let person = "person-000000";
        for (old, new) in [
            (json!("Founder"), json!("CEO")),
            (Value::Null, json!("CEO")),
        ] {
            assert_compiles(&one_cell(&schema, "Person", "title", person, old, new).unwrap());
        }
        let tags = one_cell(
            &schema,
            "Person",
            "tags",
            person,
            json!(["a"]),
            json!(["b"]),
        );
        assert_compiles(&tags.unwrap());
        let status = one_cell(
            &schema,
            "Project",
            "status",
            "project-00000",
            json!("active"),
            json!("done"),
        );
        assert_compiles(&status.unwrap());
        assert_compiles(
            &insert_node(
                &schema,
                "Person",
                &[
                    ("slug".into(), json!("person-new")),
                    ("name".into(), json!("New Person")),
                ],
            )
            .unwrap(),
        );
        assert_compiles(&delete_node(&schema, "Person", "person-new").unwrap());
        assert_compiles(
            &insert_edge(
                &schema,
                "WorksAt",
                "person-000000",
                "company-00002",
                &[
                    ("role".into(), json!("Engineer")),
                    ("since".into(), json!("2020-01-01")),
                ],
            )
            .unwrap(),
        );
        assert_compiles(
            &insert_edge(&schema, "Knows", "person-000000", "person-000001", &[]).unwrap(),
        );
        assert_compiles(&delete_edge(&schema, "Knows", "edge-1").unwrap());
        assert!(matches!(
            insert_edge(&schema, "Knows", "a", "b", &[("role".into(), json!("x"))]),
            Err(BuildError::UnknownProperty { .. })
        ));
        assert!(matches!(
            one_cell(&schema, "Person", "slug", "x", json!("a"), json!("b")),
            Err(BuildError::NotEditable(_))
        ));
    }

    /// Every shape a key takes (Omnigraph `docs/user/schema/index.md`, Constraints and IDs, at
    /// `v0.18.1`): one property, of any scalar type; several (a composite); none; and for an
    /// edge its two ends, alone or with properties.
    const KEYS: &str = "node Person {\n  slug: String @key\n  name: String\n}\n\
        node Pair {\n  alpha: String\n  zeta: String\n  note: String?\n  @key(alpha, zeta)\n}\n\
        node Num {\n  n: I32 @key\n  label: String?\n}\n\
        node Day {\n  on: Date @key\n}\n\
        node Loose {\n  text: String\n}\n\
        edge Rated: Person -> Person {\n  stars: I32?\n  @key(@src, @dst)\n}\n\
        edge Role: Person -> Person {\n  kind: String\n  note: String?\n  @key(@src, @dst, kind)\n}\n\
        edge Knows: Person -> Person\n";

    /// The read an insert is sent after holds a row to the whole key: every member of a
    /// composite key, each as a parameter of its own type, and an edge's two ends with any
    /// property its key names. A type without a key has nothing to read, and a key member
    /// without a value is refused, never read as free.
    #[test]
    fn an_inserts_key_is_read_by_every_member_of_it() {
        let schema = SchemaModel::parse(KEYS).unwrap();
        let values = |pairs: &[(&str, Value)]| -> Vec<(String, Value)> {
            pairs
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect()
        };

        let person = values(&[("name", json!("Ada")), ("slug", json!("ada"))]);
        let read = node_key_taken(&schema, "Person", &person)
            .unwrap()
            .expect("Person has a key");
        assert_eq!(read.name, "studio_key_taken");
        assert!(read.text.contains("$n.slug = $k0"), "{}", read.text);
        assert!(
            read.text.contains("return { $n.@id as id }"),
            "{}",
            read.text
        );
        assert!(read.text.contains("limit 1"), "{}", read.text);
        assert!(!read.text.contains("name"), "only the key: {}", read.text);
        assert_eq!(Value::Object(read.params.clone()), json!({ "k0": "ada" }));
        assert_eq!(read.depends, Depends::Unknown, "read again at every head");
        assert_compiles_in(&schema, &read);

        let pair = values(&[
            ("alpha", json!("a")),
            ("zeta", json!("z")),
            ("note", json!("n")),
        ]);
        let read = node_key_taken(&schema, "Pair", &pair).unwrap().unwrap();
        assert!(read.text.contains("$n.alpha = $k0"), "{}", read.text);
        assert!(read.text.contains("$n.zeta = $k1"), "{}", read.text);
        assert!(!read.text.contains("note"), "{}", read.text);
        assert_eq!(
            Value::Object(read.params.clone()),
            json!({ "k0": "a", "k1": "z" })
        );
        assert_compiles_in(&schema, &read);
        // Half a composite key is no key: it would find the first node sharing that half.
        for missing in [
            values(&[("alpha", json!("a"))]),
            values(&[("alpha", json!("a")), ("zeta", Value::Null)]),
        ] {
            assert_eq!(
                node_key_taken(&schema, "Pair", &missing),
                Err(BuildError::KeyValueMissing {
                    type_name: "Pair".into(),
                    property: "zeta".into(),
                })
            );
        }

        let read = node_key_taken(&schema, "Num", &values(&[("n", json!(7))]))
            .unwrap()
            .unwrap();
        assert!(read.text.contains("$k0: I32"), "{}", read.text);
        assert_compiles_in(&schema, &read);
        let read = node_key_taken(&schema, "Day", &values(&[("on", json!("2026-12-19"))]))
            .unwrap()
            .unwrap();
        assert!(read.text.contains("$k0: Date"), "{}", read.text);
        assert_compiles_in(&schema, &read);

        let loose = values(&[("text", json!("same"))]);
        assert_eq!(node_key_taken(&schema, "Loose", &loose), Ok(None));

        let read = edge_key_taken(
            &schema,
            "Rated",
            "ada",
            "bob",
            &values(&[("stars", json!(5))]),
        )
        .unwrap()
        .expect("Rated has a key");
        assert_eq!(read.name, "studio_edge_key_taken");
        for clause in ["$a.@id = $from", "$a $e:rated $b", "$b.@id = $to"] {
            assert!(read.text.contains(clause), "{clause}: {}", read.text);
        }
        assert!(!read.text.contains("stars"), "only the key: {}", read.text);
        assert_eq!(
            Value::Object(read.params.clone()),
            json!({ "from": "ada", "to": "bob" })
        );
        assert_compiles_in(&schema, &read);

        let role = values(&[("kind", json!("mentor")), ("note", json!("n"))]);
        let read = edge_key_taken(&schema, "Role", "ada", "bob", &role)
            .unwrap()
            .unwrap();
        assert!(read.text.contains("$e.kind = $k0"), "{}", read.text);
        assert!(!read.text.contains("note"), "{}", read.text);
        assert_compiles_in(&schema, &read);
        assert_eq!(
            edge_key_taken(&schema, "Role", "ada", "bob", &[]),
            Err(BuildError::KeyValueMissing {
                type_name: "Role".into(),
                property: "kind".into(),
            })
        );

        assert_eq!(
            edge_key_taken(&schema, "Knows", "ada", "bob", &[]),
            Ok(None)
        );
    }
}
