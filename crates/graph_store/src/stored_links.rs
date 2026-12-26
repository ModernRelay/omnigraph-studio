//! What a person said, once per graph, about the nodes a stored query's columns and
//! parameters name (spec 060).
//!
//! Omnigraph's catalog says neither which node a stored read's result column holds the key of
//! nor which node a stored query's `String` parameter takes (E43, E64), so each is a link the
//! person makes in the settings (`graphs."<key>".row_nodes`, `node_params`). Studio never reads
//! a link into a name, a slug or a type's spelling: a type is offered when its key can hold the
//! value, and it is linked only when picked.

use std::collections::BTreeMap;

use gpui::App;
use gq_language::SchemaModel;
use graph_client::api::{ParamDescriptor, ParamKind, QueryCatalogEntry};
use studio_settings::StudioSettings;

use crate::GraphSession;

/// A stored query that takes a node's key: the query, and the parameter the key fills.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeQuery {
    pub entry: QueryCatalogEntry,
    pub param: String,
}

/// Whether a stored query's parameter can take a node's key: one `String`, not a list.
pub fn can_take_key(param: &ParamDescriptor) -> bool {
    param.kind == ParamKind::String
}

/// The node types whose key one value can hold: those keyed by one `String` property, in the
/// schema model's order (by name). With `property` (a column `t.slug` holds a `slug`), only the types keyed by that
/// property; `@id` holds any of them.
pub fn node_type_candidates(schema: &SchemaModel, property: Option<&str>) -> Vec<String> {
    schema
        .nodes
        .iter()
        .filter(|node| {
            let Some(key) = node.id_key() else {
                return false;
            };
            property.is_none_or(|property| property == "@id" || property == key)
        })
        .map(|node| node.name.clone())
        .collect()
}

/// The property a stored read's column is named by when the server names it from a projection:
/// `slug` for `t.slug`. An aliased column has no property to read from its name.
pub fn column_property(column: &str) -> Option<&str> {
    let (variable, property) = column.split_once('.')?;
    (!variable.is_empty() && !property.is_empty() && !property.contains('.')).then_some(property)
}

impl GraphSession {
    fn links_settings<'a>(&self, cx: &'a App) -> Option<&'a StudioSettings> {
        cx.try_global::<StudioSettings>()
    }

    /// The node type each column of the stored read `query` holds the key of, by column, where
    /// the person linked it and the schema still has the type with a key that can hold it.
    pub fn row_nodes(&self, query: &str, cx: &App) -> BTreeMap<String, String> {
        let mut links = self
            .links_settings(cx)
            .map(|settings| settings.row_nodes(&self.overrides_key(), query))
            .unwrap_or_default();
        if let Some(schema) = self.schema_model() {
            links.retain(|column, type_name| {
                node_type_candidates(&schema, column_property(column)).contains(type_name)
            });
        }
        links
    }

    /// The node type each parameter of the stored query `query` takes the key of, by parameter,
    /// where the person linked it, the catalog still has a `String` parameter of that name and
    /// the schema still has the type.
    pub fn node_params(&self, query: &str, cx: &App) -> BTreeMap<String, String> {
        let mut links = self
            .links_settings(cx)
            .map(|settings| settings.node_params(&self.overrides_key()))
            .and_then(|mut all| all.remove(query))
            .unwrap_or_default();
        if let Some(entry) = self.stored_query(query) {
            links.retain(|name, _| {
                entry
                    .params
                    .iter()
                    .any(|param| param.name == *name && can_take_key(param))
            });
        }
        if let Some(schema) = self.schema_model() {
            links.retain(|_, type_name| node_type_candidates(&schema, None).contains(type_name));
        }
        links
    }

    /// The stored queries that take the key of a `type_name` node, the reads first, then those
    /// that change data, each group in the catalog's order. A query the catalog no longer lists
    /// is left out; the link stays in the settings. Empty until the catalog is read.
    pub fn node_queries(&self, type_name: &str, cx: &App) -> Vec<NodeQuery> {
        let Some(catalog) = self.stored_queries.loaded() else {
            return Vec::new();
        };
        let mut found: Vec<NodeQuery> = catalog
            .iter()
            .filter_map(|entry| {
                let links = self.node_params(&entry.name, cx);
                let param = entry
                    .params
                    .iter()
                    .find(|param| links.get(&param.name).map(String::as_str) == Some(type_name))?;
                Some(NodeQuery {
                    entry: entry.clone(),
                    param: param.name.clone(),
                })
            })
            .collect();
        found.sort_by_key(|query| query.entry.mutation);
        found
    }

    /// The node types a column holding `property` or a parameter can be linked to now.
    pub fn link_candidates(&self, property: Option<&str>) -> Vec<String> {
        self.schema_model()
            .map(|schema| node_type_candidates(&schema, property))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a type keyed by one `String` can hold a key; a column of `t.slug` holds only a
    /// type keyed by `slug`; the order is the model's, never a guess from names.
    #[test]
    fn candidates_are_the_types_whose_key_can_hold_the_value() {
        let schema = SchemaModel::parse(
            "node Task {\n  slug: String @key\n}\n\
             node Person {\n  email: String @key\n}\n\
             node Count {\n  n: I32 @key\n}\n\
             node Pair {\n  a: String\n  b: String\n  @key(a, b)\n}\n\
             node Loose {\n  name: String\n}\n\
             node Project {\n  slug: String @key\n}\n",
        )
        .unwrap();
        assert_eq!(
            node_type_candidates(&schema, None),
            ["Person", "Project", "Task"]
        );
        assert_eq!(
            node_type_candidates(&schema, Some("slug")),
            ["Project", "Task"]
        );
        assert_eq!(node_type_candidates(&schema, Some("email")), ["Person"]);
        assert_eq!(node_type_candidates(&schema, Some("@id")).len(), 3);
        assert_eq!(column_property("t.slug"), Some("slug"));
        assert_eq!(column_property("t.@id"), Some("@id"));
        assert_eq!(column_property("open_count"), None);
        assert_eq!(column_property("a.b.c"), None);
    }
}
