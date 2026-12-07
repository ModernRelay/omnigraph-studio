//! Fixes made from a review (spec 008): the mutation that restores an entity's before image.
//!
//! Every statement comes from `gq_language::builder` (`update_rows`, `insert_node`,
//! `delete_node`, `insert_edge`, `delete_edge`), and a revert is one statement. Several
//! mutations join into one with [`compose`], so they publish once. Values stay parameters; only
//! parameter names are renamed.

use gq_language::builder::{
    RowEdit, delete_edge, delete_edges, delete_node, delete_nodes, insert_edge, insert_node,
    update_rows,
};
use gq_language::{BuiltQuery, Property, SchemaModel};
use serde_json::{Map, Value};

use crate::changes::{FoldedChange, NetChange, endpoints_of};

/// Why a change cannot be reverted from Studio; shown on the disabled control (constitution VI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevertUnavailable(pub String);

impl std::fmt::Display for RevertUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The mutation that restores `change`'s before image on the branch it was read from.
///
/// - Added node: delete it (its relationships go with it).
/// - Removed node: insert it again with its before values. A node without a key cannot be:
///   it would come back under a new id, and its relationships' reverts would miss it.
/// - Changed node: set every changed property back in one statement, bound to every value the
///   review saw, so a node with any of them changed since is left alone whole (zero affected
///   rows), never set back in part.
///
/// - Added relationship: delete it.
/// - Removed relationship: insert it again between its before endpoints with its before
///   values. An unkeyed relationship comes back under a new id; a `.gq` insert cannot supply one.
///
/// A changed relationship, Blob and Vector values, and types missing from the schema cannot be
/// reverted here.
pub fn revert_query(
    schema: &SchemaModel,
    change: &FoldedChange,
) -> Result<BuiltQuery, RevertUnavailable> {
    if change.is_edge() {
        return revert_edge(schema, change);
    }
    let Some(node) = schema.node(&change.type_name) else {
        return Err(RevertUnavailable(format!(
            "The current schema has no type {}.",
            change.type_name
        )));
    };
    let unavailable = |error: gq_language::BuildError| RevertUnavailable(error.to_string());
    match change.net() {
        None => Err(RevertUnavailable("Nothing to revert.".into())),
        Some(NetChange::Added) => delete_node(schema, &node.name, &change.id).map_err(unavailable),
        Some(NetChange::Removed) if node.key.is_none() => Err(RevertUnavailable(format!(
            "{} has no key, so a revert would bring it back under a new id.",
            node.name
        ))),
        Some(NetChange::Removed) => {
            let before = change
                .before
                .as_ref()
                .expect("a removed entity has a before image");
            let values = restorable(&node.properties, &before.properties)?;
            insert_node(schema, &node.name, &values).map_err(unavailable)
        }
        Some(NetChange::Changed) => {
            let order: Vec<String> = node.properties.iter().map(|p| p.name.clone()).collect();
            let mut cells = Vec::new();
            for diff in change.property_diffs(&order) {
                // A property the before image lacks was outside that commit's schema.
                let Some(before) = diff.before else { continue };
                let Some(property) = node.property(&diff.name) else {
                    continue;
                };
                if !property.editable_in_cell() {
                    return Err(RevertUnavailable(format!(
                        "{} cannot be set from the review.",
                        property.name
                    )));
                }
                let after = diff.after.unwrap_or(Value::Null);
                cells.push((property.name.clone(), after, before));
            }
            if cells.is_empty() {
                return Err(RevertUnavailable("No property can be set back.".into()));
            }
            let row = RowEdit {
                id: change.id.clone(),
                cells,
            };
            update_rows(schema, &node.name, &[row]).map_err(unavailable)
        }
    }
}

/// The values a removed node or relationship held (`before`), to insert it again: each of
/// `properties` it held a value of, or why one of them cannot be restored.
fn restorable(
    properties: &[Property],
    before: &Map<String, Value>,
) -> Result<Vec<(String, Value)>, RevertUnavailable> {
    let mut values = Vec::new();
    for property in properties {
        match before.get(&property.name) {
            Some(Value::Null) | None => {}
            Some(value) if property.projectable() => {
                values.push((property.name.clone(), value.clone()))
            }
            Some(_) => {
                return Err(RevertUnavailable(format!(
                    "{} holds a {} value, which the review cannot restore.",
                    property.name, property.base_type
                )));
            }
        }
    }
    Ok(values)
}

/// Whether `change`'s revert deletes the entity: an addition's. The delete is bound to the
/// entity's id alone, so it takes whatever later commits changed with it; only a review that
/// shows what the branch holds now, whose fixes are bound to that head, sends one.
pub fn revert_deletes(change: &FoldedChange) -> bool {
    change.net() == Some(NetChange::Added)
}

fn revert_edge(
    schema: &SchemaModel,
    change: &FoldedChange,
) -> Result<BuiltQuery, RevertUnavailable> {
    let Some(edge) = schema.edge(&change.type_name) else {
        return Err(RevertUnavailable(format!(
            "The current schema has no relationship {}.",
            change.type_name
        )));
    };
    let unavailable = |error: gq_language::BuildError| RevertUnavailable(error.to_string());
    match change.net() {
        None => Err(RevertUnavailable("Nothing to revert.".into())),
        Some(NetChange::Added) => delete_edge(schema, &edge.name, &change.id).map_err(unavailable),
        Some(NetChange::Removed) => {
            let before = change
                .before
                .as_ref()
                .expect("a removed entity has a before image");
            let Some((from, to)) = before.endpoints.as_ref().and_then(endpoints_of) else {
                return Err(RevertUnavailable(
                    "The change feed did not say which nodes this relationship joined.".into(),
                ));
            };
            let values = restorable(&edge.properties, &before.properties)?;
            insert_edge(schema, &edge.name, &from, &to, &values).map_err(unavailable)
        }
        // Relationships cannot be updated: restoring one means a delete and an insert, which a
        // mutation cannot combine, so the revert would publish twice.
        Some(NetChange::Changed) => Err(RevertUnavailable(
            "A changed relationship is restored by deleting it and inserting it again, two \
             commits. Use the query editor."
                .into(),
        )),
    }
}

/// What of one change a review's undo puts back (spec 054): the whole entity, or some of a
/// changed node's properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoPart {
    Whole,
    Properties(Vec<String>),
}

/// One write of an undo, and what it must affect to have undone everything it names: a write
/// bound to values changed since affects fewer (spec 054).
#[derive(Debug, Clone)]
pub struct UndoWrite {
    pub query: BuiltQuery,
    pub nodes: usize,
    pub edges: usize,
    /// A delete of nodes takes their relationships with it, which it counts too.
    pub edges_at_least: bool,
}

impl UndoWrite {
    /// Whether a write that affected `nodes` and `edges` undid all it names.
    pub fn undid_all(&self, nodes: usize, edges: usize) -> bool {
        nodes == self.nodes
            && if self.edges_at_least {
                edges >= self.edges
            } else {
                edges == self.edges
            }
    }
}

/// A review's rejected changes put back to their merge-base images on the branch (spec 054):
/// at most two mutations, since one cannot mix deletes with inserts and updates (E25). The
/// deletes go first: a relationship moved back on a `@card(..1)` edge is removed before the old
/// one returns.
#[derive(Debug, Clone, Default)]
pub struct Undo {
    /// Added nodes and relationships, and the newer half of a changed relationship.
    pub deletes: Option<UndoWrite>,
    /// Removed nodes and relationships inserted again, the older half of a changed
    /// relationship, and changed properties set back.
    pub restores: Option<UndoWrite>,
}

impl Undo {
    /// The writes in the order they are sent.
    pub fn writes(&self) -> impl Iterator<Item = &UndoWrite> {
        self.deletes.iter().chain(self.restores.iter())
    }
}

/// The writes that put `parts` back to their merge-base images, or why one of them cannot be:
/// a removed node or relationship without a key would return under a new id, which a merge
/// matches rows by, so it would not be the same entity; a property the fork's image or the
/// current schema lacks; a value the review cannot restore (a Blob, a Vector); a type the
/// current schema lacks. Nothing named is ever skipped. Each update is bound to every value the
/// review read, as [`revert_query`]'s is, and a keyed relationship is put back by inserting its
/// key again (an upsert by its derived id), with no delete before it.
pub fn undo_queries(
    schema: &SchemaModel,
    parts: &[(&FoldedChange, UndoPart)],
) -> Result<Undo, RevertUnavailable> {
    use std::collections::BTreeMap;
    fn unavailable(
        change: &FoldedChange,
    ) -> impl Fn(gq_language::BuildError) -> RevertUnavailable + '_ {
        move |error| RevertUnavailable(format!("{} {}: {error}", change.type_name, change.id))
    }
    let named = |change: &FoldedChange, why: RevertUnavailable| {
        RevertUnavailable(format!("{} {}: {}", change.type_name, change.id, why.0))
    };
    // Deletes by type, so each type is one statement.
    let mut node_deletes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut edge_deletes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut restores = Vec::new();
    let (mut restored_nodes, mut restored_edges) = (0, 0);
    let mut updates: BTreeMap<String, Vec<RowEdit>> = BTreeMap::new();
    for (change, part) in parts {
        let Some(net) = change.net() else { continue };
        if change.is_edge() {
            let Some(edge) = schema.edge(&change.type_name) else {
                return Err(RevertUnavailable(format!(
                    "The current schema has no relationship {}.",
                    change.type_name
                )));
            };
            if matches!(net, NetChange::Removed | NetChange::Changed) && !edge.keyed {
                return Err(RevertUnavailable(format!(
                    "{} {}: {} has no key, so putting it back would give it a new id, and the \
                     merge would take it for another relationship.",
                    change.type_name, change.id, edge.name
                )));
            }
            if net == NetChange::Added {
                edge_deletes
                    .entry(edge.name.clone())
                    .or_default()
                    .push(change.id.clone());
            }
            if matches!(net, NetChange::Removed | NetChange::Changed) {
                let before = change
                    .before
                    .as_ref()
                    .expect("a removed or changed entity has a before image");
                let Some((from, to)) = before.endpoints.as_ref().and_then(endpoints_of) else {
                    return Err(named(
                        change,
                        RevertUnavailable(
                            "the change feed did not say which nodes it joined".into(),
                        ),
                    ));
                };
                let values = restorable(&edge.properties, &before.properties)
                    .map_err(|e| named(change, e))?;
                restores.push(
                    insert_edge(schema, &edge.name, &from, &to, &values)
                        .map_err(unavailable(change))?,
                );
                restored_edges += 1;
            }
            continue;
        }
        let Some(node) = schema.node(&change.type_name) else {
            return Err(RevertUnavailable(format!(
                "The current schema has no type {}.",
                change.type_name
            )));
        };
        match net {
            NetChange::Added => node_deletes
                .entry(node.name.clone())
                .or_default()
                .push(change.id.clone()),
            NetChange::Removed if node.key.is_none() => {
                return Err(RevertUnavailable(format!(
                    "{} {}: {} has no key, so it would come back under a new id.",
                    change.type_name, change.id, node.name
                )));
            }
            NetChange::Removed => {
                let before = change
                    .before
                    .as_ref()
                    .expect("a removed entity has a before image");
                let values = restorable(&node.properties, &before.properties)
                    .map_err(|e| named(change, e))?;
                restores
                    .push(insert_node(schema, &node.name, &values).map_err(unavailable(change))?);
                restored_nodes += 1;
            }
            NetChange::Changed => {
                let order: Vec<String> = node.properties.iter().map(|p| p.name.clone()).collect();
                let mut cells = Vec::new();
                let diffs = change.property_diffs(&order);
                if let UndoPart::Properties(names) = part
                    && let Some(missing) = names
                        .iter()
                        .find(|name| !diffs.iter().any(|diff| &diff.name == *name))
                {
                    return Err(RevertUnavailable(format!(
                        "{} {}: {missing} did not change",
                        change.type_name, change.id
                    )));
                }
                for diff in diffs {
                    if let UndoPart::Properties(names) = part
                        && !names.contains(&diff.name)
                    {
                        continue;
                    }
                    // A property the before image lacks was outside the fork's schema: what
                    // it held there is not known, so it is not guessed.
                    let Some(before) = diff.before else {
                        return Err(RevertUnavailable(format!(
                            "{} {}: {} was not in the schema at the fork",
                            change.type_name, change.id, diff.name
                        )));
                    };
                    let Some(property) = node.property(&diff.name) else {
                        return Err(RevertUnavailable(format!(
                            "{} {}: the current schema has no property {}",
                            change.type_name, change.id, diff.name
                        )));
                    };
                    if !property.editable_in_cell() {
                        return Err(RevertUnavailable(format!(
                            "{} {}: {} cannot be set from the review.",
                            change.type_name, change.id, property.name
                        )));
                    }
                    cells.push((
                        property.name.clone(),
                        diff.after.unwrap_or(Value::Null),
                        before,
                    ));
                }
                if !cells.is_empty() {
                    updates.entry(node.name.clone()).or_default().push(RowEdit {
                        id: change.id.clone(),
                        cells,
                    });
                }
            }
        }
    }
    for (type_name, rows) in &updates {
        restored_nodes += rows.len();
        restores.push(
            update_rows(schema, type_name, rows)
                .map_err(|error| RevertUnavailable(format!("{type_name}: {error}")))?,
        );
    }
    let mut deletes = Vec::new();
    let deleted_nodes: usize = node_deletes.values().map(Vec::len).sum();
    let deleted_edges: usize = edge_deletes.values().map(Vec::len).sum();
    for (type_name, ids) in &node_deletes {
        deletes.push(
            delete_nodes(schema, type_name, ids)
                .map_err(|error| RevertUnavailable(format!("{type_name}: {error}")))?,
        );
    }
    for (type_name, ids) in &edge_deletes {
        deletes.push(
            delete_edges(schema, type_name, ids)
                .map_err(|error| RevertUnavailable(format!("{type_name}: {error}")))?,
        );
    }
    Ok(Undo {
        deletes: (!deletes.is_empty()).then(|| UndoWrite {
            query: compose("studio_undo_deletes", deletes),
            nodes: deleted_nodes,
            edges: deleted_edges,
            // A node's delete takes its relationships too, counted with the edges.
            edges_at_least: deleted_nodes > 0,
        }),
        restores: (!restores.is_empty()).then(|| UndoWrite {
            query: compose("studio_undo_restores", restores),
            nodes: restored_nodes,
            edges: restored_edges,
            edges_at_least: false,
        }),
    })
}

/// Joins mutations into one, renaming each part's parameters `$name` to `$name_<i>` so they
/// cannot collide. A single part is returned unchanged.
///
/// Relies on the builder's layout: `query <name>(<params>) {\n<body>\n}\n`.
pub fn compose(name: &str, parts: Vec<BuiltQuery>) -> BuiltQuery {
    if parts.len() == 1 {
        return parts.into_iter().next().expect("one part");
    }
    let mut signature = Vec::new();
    let mut bodies = Vec::new();
    let mut params = Map::new();
    for (i, part) in parts.into_iter().enumerate() {
        let (sig, body) = split_query(&part.text);
        let sig = rename_params(sig, &part.params, i);
        let body = rename_params(body, &part.params, i);
        if !sig.trim().is_empty() {
            signature.push(sig);
        }
        bodies.push(body);
        for (key, value) in part.params {
            params.insert(format!("{key}_{i}"), value);
        }
    }
    BuiltQuery {
        name: name.to_owned(),
        text: format!(
            "query {name}({}) {{\n{}\n}}\n",
            signature.join(", "),
            bodies.join("\n")
        ),
        params,
        depends: Default::default(),
        seeds: None,
        empty_without: None,
    }
}

/// `(signature, body)` of a builder query.
fn split_query(text: &str) -> (&str, &str) {
    let open = text.find('(').map(|i| i + 1).unwrap_or(0);
    let close = text[open..].find(") {").map(|i| open + i).unwrap_or(open);
    let body_start = text[close..]
        .find('{')
        .map(|i| close + i + 1)
        .unwrap_or(close);
    let body_end = text.rfind('}').unwrap_or(text.len());
    (
        &text[open..close],
        text[body_start..body_end].trim_matches('\n'),
    )
}

/// `text` with each whole parameter name of `params`, `$name`, written `$name_<i>`, in one pass:
/// an undo of thousands of rows is a statement and parameters per row, and renaming one name at
/// a time read the whole text once per parameter.
fn rename_params(text: &str, params: &Map<String, Value>, i: usize) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let len = after
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        let name = &after[..len];
        out.push('$');
        out.push_str(name);
        if params.contains_key(name) {
            out.push('_');
            out.push_str(&i.to_string());
        }
        rest = &after[len..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use gq_language::check;
    use graph_client::api::{ChangeImageOutput, EntityKind};
    use serde_json::json;

    use super::*;

    const DEV_SCHEMA: &str = include_str!("../../../dev/cluster/knowledge.pg");

    fn schema() -> SchemaModel {
        SchemaModel::parse(DEV_SCHEMA).expect("dev schema compiles")
    }

    fn assert_compiles(query: &BuiltQuery) {
        let result = check(&schema(), &query.text);
        assert!(
            result.diagnostics.is_empty(),
            "generated query does not type-check:\n{}\n{:?}",
            query.text,
            result.diagnostics
        );
        let declared = &result.queries[0].params;
        assert_eq!(declared.len(), query.params.len(), "{}", query.text);
        for (name, _, _) in declared {
            assert!(query.params.contains_key(name), "missing value for ${name}");
        }
    }

    fn change(
        kind: EntityKind,
        type_name: &str,
        before: Option<Value>,
        after: Option<Value>,
    ) -> FoldedChange {
        let image = |v: Value| ChangeImageOutput {
            properties: v.as_object().unwrap().clone(),
            endpoints: Some(json!({"from": "person-000001", "to": "company-00002"})),
        };
        FoldedChange {
            kind,
            type_id: format!("t-{type_name}"),
            type_name: type_name.into(),
            id: "person-000001".into(),
            before: before.map(image),
            after: after.map(image),
            commits: vec!["c1".into()],
        }
    }

    /// A changed node is set back by one statement bound to every value the review saw: with
    /// any of them changed since, the statement matches nothing and nothing is set back, rather
    /// than the properties still as seen being set back alone.
    #[test]
    fn a_changed_node_sets_every_property_back_in_one_statement_bound_to_every_value() {
        let c = change(
            EntityKind::Node,
            "Person",
            Some(
                json!({"slug": "person-000001", "title": "Researcher", "email": null, "tags": ["a"]}),
            ),
            Some(
                json!({"slug": "person-000001", "title": "Principal", "email": "x@y", "tags": ["b"]}),
            ),
        );
        let query = revert_query(&schema(), &c).unwrap();
        assert_compiles(&query);
        assert_eq!(
            query.text.matches("update Person").count(),
            1,
            "{}",
            query.text
        );
        assert!(
            query
                .text
                .contains("where @id = $id0 and title = $old0_0 and email = $old0_1\n"),
            "{}",
            query.text
        );
        // The bound value is the after image; the new value the before image.
        assert_eq!(query.params["new0_0"], json!("Researcher"));
        assert_eq!(query.params["old0_0"], json!("Principal"));
        assert_eq!(query.params["new0_1"], Value::Null);
        assert_eq!(query.params["old0_1"], json!("x@y"));
        assert_eq!(query.params["new0_2"], json!(["a"]));
        assert!(
            !query.params.contains_key("old0_2"),
            "lists bind to the row only"
        );

        let one = change(
            EntityKind::Node,
            "Person",
            Some(json!({"title": "A"})),
            Some(json!({"title": "B"})),
        );
        let query = revert_query(&schema(), &one).unwrap();
        assert_compiles(&query);
        assert!(
            query
                .text
                .contains("where @id = $id0 and title = $old0_0\n"),
            "{}",
            query.text
        );
        assert!(!revert_deletes(&c));
        assert!(!revert_deletes(&one));
    }

    #[test]
    fn added_and_removed_nodes_revert_with_delete_and_insert() {
        let added = change(
            EntityKind::Node,
            "Person",
            None,
            Some(json!({"slug": "p", "name": "N"})),
        );
        let query = revert_query(&schema(), &added).unwrap();
        assert_compiles(&query);
        assert!(query.text.contains("delete Person"));
        assert!(revert_deletes(&added), "a delete is bound to the id alone");

        let removed = change(
            EntityKind::Node,
            "Person",
            Some(json!({"slug": "person-000001", "name": "N", "email": null, "tags": ["x"]})),
            None,
        );
        let query = revert_query(&schema(), &removed).unwrap();
        assert_compiles(&query);
        assert!(query.text.contains("insert Person"));
        assert_eq!(query.params.len(), 3, "nulls are left out");
        assert!(!revert_deletes(&removed));
    }

    #[test]
    fn added_and_removed_relationships_revert_with_delete_and_insert() {
        let added = change(
            EntityKind::Edge,
            "WorksAt",
            None,
            Some(json!({"role": "Engineer"})),
        );
        let query = revert_query(&schema(), &added).unwrap();
        assert_compiles(&query);
        assert!(query.text.contains("delete WorksAt where @id"));
        assert_eq!(query.params["id"], json!("person-000001"));
        assert!(revert_deletes(&added));

        let removed = change(
            EntityKind::Edge,
            "WorksAt",
            Some(json!({"role": "Engineer", "since": null})),
            None,
        );
        let query = revert_query(&schema(), &removed).unwrap();
        assert_compiles(&query);
        assert!(query.text.contains("insert WorksAt"));
        assert_eq!(query.params["from"], json!("person-000001"));
        assert_eq!(query.params["to"], json!("company-00002"));
        assert_eq!(query.params.len(), 3, "nulls are left out");
    }

    #[test]
    fn relationships_and_unknown_types_say_why_not() {
        let changed = change(
            EntityKind::Edge,
            "WorksAt",
            Some(json!({"role": "Engineer"})),
            Some(json!({"role": "Manager"})),
        );
        assert!(
            revert_query(&schema(), &changed)
                .unwrap_err()
                .0
                .contains("two")
        );
        let mut removed = change(EntityKind::Edge, "Knows", Some(json!({})), None);
        removed.before.as_mut().unwrap().endpoints = None;
        assert!(
            revert_query(&schema(), &removed)
                .unwrap_err()
                .0
                .contains("nodes")
        );
        let unknown = change(EntityKind::Edge, "Likes", None, Some(json!({})));
        assert!(
            revert_query(&schema(), &unknown)
                .unwrap_err()
                .0
                .contains("Likes")
        );
        // A node without a key would come back under a new id.
        let keyless = SchemaModel::parse("node Note {\n  text: String\n}\n").unwrap();
        let removed = change(EntityKind::Node, "Note", Some(json!({"text": "x"})), None);
        assert!(
            revert_query(&keyless, &removed)
                .unwrap_err()
                .0
                .contains("no key")
        );
        let gone = change(EntityKind::Node, "Robot", None, Some(json!({})));
        assert!(
            revert_query(&schema(), &gone)
                .unwrap_err()
                .0
                .contains("Robot")
        );
    }

    #[test]
    fn renaming_respects_whole_names() {
        let params: Map<String, Value> = [("id".to_owned(), Value::Null)].into_iter().collect();
        assert_eq!(
            rename_params("$id = $id2 and $id", &params, 0),
            "$id_0 = $id2 and $id_0"
        );
        let both: Map<String, Value> = [
            ("id".to_owned(), Value::Null),
            ("id2".to_owned(), Value::Null),
        ]
        .into_iter()
        .collect();
        assert_eq!(rename_params("$id2, $id", &both, 3), "$id2_3, $id_3");
        let (sig, body) = split_query("query q($a: String) {\n  delete T where @id = $a\n}\n");
        assert_eq!(sig, "$a: String");
        assert_eq!(body, "  delete T where @id = $a");
    }

    /// The dev schema with a keyed relationship, which a merge matches by its derived id.
    fn keyed_schema() -> SchemaModel {
        SchemaModel::parse(&format!(
            "{DEV_SCHEMA}\nedge Mentors: Person -> Person {{\n  @key(@src, @dst)\n  since: Date?\n}}\n"
        ))
        .expect("the keyed schema compiles")
    }

    /// A review's rejections undo in at most two commits (spec 054): the deletes, then the
    /// restores and the properties set back, each type one statement, each update bound to
    /// every value the review read; the counts say what each must affect.
    #[test]
    fn an_undo_is_the_deletes_then_the_restores() {
        let schema = keyed_schema();
        let mut added = change(
            EntityKind::Node,
            "Person",
            None,
            Some(json!({"slug": "person-900000", "name": "Theo"})),
        );
        added.id = "person-900000".into();
        let mut added_too = added.clone();
        added_too.id = "person-900001".into();
        let changed = change(
            EntityKind::Node,
            "Person",
            Some(
                json!({"slug": "person-000001", "name": "Ada", "title": "Researcher", "email": null}),
            ),
            Some(
                json!({"slug": "person-000001", "name": "Ada", "title": "Principal", "email": "a@b"}),
            ),
        );
        let mut removed = change(
            EntityKind::Node,
            "Company",
            Some(json!({"slug": "company-00009", "name": "Gone", "city": "Oslo"})),
            None,
        );
        removed.id = "company-00009".into();
        let mut new_edge = change(
            EntityKind::Edge,
            "WorksAt",
            None,
            Some(json!({"role": "cto"})),
        );
        new_edge.id = "e-new".into();
        let mut old_edge = change(
            EntityKind::Edge,
            "Mentors",
            Some(json!({"since": null})),
            None,
        );
        old_edge.id = "m-old".into();
        let parts = [
            (&added, UndoPart::Whole),
            (&added_too, UndoPart::Whole),
            // Only the title is rejected: the email stays as the branch set it.
            (&changed, UndoPart::Properties(vec!["title".into()])),
            (&removed, UndoPart::Whole),
            (&new_edge, UndoPart::Whole),
            (&old_edge, UndoPart::Whole),
        ];
        let undo = undo_queries(&schema, &parts).unwrap();
        let deletes = undo.deletes.as_ref().unwrap();
        assert_eq!(check(&schema, &deletes.query.text).diagnostics, []);
        assert_eq!(
            deletes.query.text.matches("delete Person").count(),
            1,
            "{}",
            deletes.query.text
        );
        assert!(deletes.query.text.contains("delete WorksAt"));
        assert_eq!((deletes.nodes, deletes.edges), (2, 1));
        // Two people deleted take their relationships with them.
        assert!(deletes.undid_all(2, 3));
        assert!(!deletes.undid_all(1, 3));
        let restores = undo.restores.as_ref().unwrap();
        assert_eq!(check(&schema, &restores.query.text).diagnostics, []);
        assert!(restores.query.text.contains("insert Company"));
        assert!(restores.query.text.contains("insert Mentors"));
        assert!(restores.query.text.contains("update Person set { title:"));
        assert!(
            !restores.query.text.contains("email"),
            "{}",
            restores.query.text
        );
        assert!(!restores.query.text.contains("delete"));
        assert_eq!((restores.nodes, restores.edges), (2, 1));
        assert!(restores.undid_all(2, 1));
        // An update bound to a value changed since affects one node fewer.
        assert!(!restores.undid_all(1, 1));
        assert_eq!(undo.writes().count(), 2);
    }

    /// Review of #205, P2: a keyed relationship whose values the branch changed goes back by
    /// inserting its key again, an upsert by its derived id, with no delete first: a delete
    /// would leave a source its `@card(1..1)` needs one of without it, and be refused.
    #[test]
    fn a_changed_keyed_relationship_is_put_back_in_place() {
        let mut changed = change(
            EntityKind::Edge,
            "Mentors",
            Some(json!({"since": "2020-01-01"})),
            Some(json!({"since": "2024-01-01"})),
        );
        changed.id = "m-1".into();
        let undo = undo_queries(&keyed_schema(), &[(&changed, UndoPart::Whole)]).unwrap();
        assert!(undo.deletes.is_none());
        let restores = undo.restores.unwrap();
        assert!(restores.query.text.contains("insert Mentors"));
        assert_eq!((restores.nodes, restores.edges), (0, 1));
        let mut added = change(EntityKind::Edge, "Knows", None, Some(json!({})));
        added.id = "k-1".into();
        let undo = undo_queries(&schema(), &[(&added, UndoPart::Whole)]).unwrap();
        assert!(undo.restores.is_none());
        assert_eq!(undo.writes().count(), 1);
        assert_eq!(undo_queries(&schema(), &[]).unwrap().writes().count(), 0);
    }

    /// Review of #205, P1: an unkeyed relationship removed or changed cannot be put back under
    /// its id (a `.gq` insert gives it a new one), and a merge matches rows by id, so it would
    /// take the new one for another relationship and the old one as still removed. The undo is
    /// refused before anything is written, as a keyless node's is.
    #[test]
    fn an_unkeyed_relationship_is_not_put_back_under_a_new_id() {
        for (before, after) in [
            (Some(json!({"role": "lead", "since": null})), None),
            (
                Some(json!({"role": "lead", "since": null})),
                Some(json!({"role": "cto", "since": null})),
            ),
        ] {
            let mut gone = change(EntityKind::Edge, "WorksAt", before, after);
            gone.id = "w-1".into();
            let error = undo_queries(&schema(), &[(&gone, UndoPart::Whole)]).unwrap_err();
            assert!(
                error.0.contains("WorksAt w-1") && error.0.contains("no key"),
                "{}",
                error.0
            );
        }
        let keyless = SchemaModel::parse("node Note {\n  text: String\n}\n").unwrap();
        let removed = change(EntityKind::Node, "Note", Some(json!({"text": "x"})), None);
        let error = undo_queries(&keyless, &[(&removed, UndoPart::Whole)]).unwrap_err();
        assert!(error.0.contains("no key"), "{}", error.0);
    }

    /// Review of #205, P1: a rejected property the undo cannot set back refuses the undo,
    /// rather than being skipped while the rest is undone and merged: one the fork's image
    /// lacks (outside its schema), one the current schema lacks, one that did not change.
    #[test]
    fn a_rejected_property_is_never_skipped() {
        let added_later = change(
            EntityKind::Node,
            "Person",
            Some(json!({"slug": "person-000001", "name": "Ada"})),
            Some(json!({"slug": "person-000001", "name": "Ada", "title": "Principal"})),
        );
        let error = undo_queries(
            &schema(),
            &[(&added_later, UndoPart::Properties(vec!["title".into()]))],
        )
        .unwrap_err();
        assert!(
            error.0.contains("title was not in the schema at the fork"),
            "{}",
            error.0
        );
        let dropped = change(
            EntityKind::Node,
            "Person",
            Some(json!({"slug": "person-000001", "nickname": "A"})),
            Some(json!({"slug": "person-000001", "nickname": "Ada"})),
        );
        let error = undo_queries(
            &schema(),
            &[(&dropped, UndoPart::Properties(vec!["nickname".into()]))],
        )
        .unwrap_err();
        assert!(error.0.contains("no property nickname"), "{}", error.0);
        let error = undo_queries(
            &schema(),
            &[(&dropped, UndoPart::Properties(vec!["name".into()]))],
        )
        .unwrap_err();
        assert!(error.0.contains("name did not change"), "{}", error.0);
    }
}
