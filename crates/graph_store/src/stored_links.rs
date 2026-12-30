//! What a person said, once per graph, about the nodes a stored query's columns and
//! parameters name (spec 060).
//!
//! Omnigraph's catalog says neither which node a stored read's result column holds the key of
//! nor which node a stored query's `String` parameter takes (E43, E68), so each is a link the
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

/// The queries of `catalog` with a `String` parameter linked to `type_name` in `links`, one for
/// each such parameter, reads first, then writes, each group in the catalog's order. `types` are
/// the node types a link can name now; with none known (the schema is not), nothing is offered,
/// and nor is a type they do not list.
pub fn queries_taking(
    catalog: &[QueryCatalogEntry],
    links: &BTreeMap<String, BTreeMap<String, String>>,
    types: Option<&[String]>,
    type_name: &str,
) -> Vec<NodeQuery> {
    if !types.is_some_and(|types| types.iter().any(|known| known == type_name)) {
        return Vec::new();
    }
    let mut found: Vec<NodeQuery> = catalog
        .iter()
        .filter_map(|entry| Some((entry, links.get(&entry.name)?)))
        .flat_map(|(entry, linked)| {
            entry
                .params
                .iter()
                .filter(|param| {
                    can_take_key(param)
                        && linked.get(&param.name).map(String::as_str) == Some(type_name)
                })
                .map(|param| NodeQuery {
                    entry: entry.clone(),
                    param: param.name.clone(),
                })
        })
        .collect();
    found.sort_by_key(|query| query.entry.mutation);
    found
}

impl GraphSession {
    /// The node types a link can name now: those whose key one `String` value can hold. `None`
    /// while the schema is not known, when no link can be checked and none is honoured.
    fn linkable_types(&self) -> Option<Vec<String>> {
        Some(node_type_candidates(&*self.schema_model()?, None))
    }

    /// The node type each column of the stored read `query` holds the key of, by column, where
    /// the person linked it and the schema has the type with a key that can hold it. Nothing
    /// while the schema is not known.
    pub fn row_nodes(&self, query: &str, cx: &App) -> BTreeMap<String, String> {
        let Some(schema) = self.schema_model() else {
            return BTreeMap::new();
        };
        let mut links = cx
            .try_global::<StudioSettings>()
            .and_then(|settings| settings.row_node_links(&self.overrides_key(), query))
            .cloned()
            .unwrap_or_default();
        links.retain(|column, type_name| {
            node_type_candidates(&schema, column_property(column)).contains(type_name)
        });
        links
    }

    /// The column chosen to name the nodes of each key column of the stored read `query`, by key
    /// column, as the person chose it (spec 061). Whether the result still has the column is for
    /// the result to say.
    pub fn row_label_choices(&self, query: &str, cx: &App) -> BTreeMap<String, String> {
        cx.try_global::<StudioSettings>()
            .and_then(|settings| settings.row_label_links(&self.overrides_key(), query))
            .cloned()
            .unwrap_or_default()
    }

    /// The node type each parameter of the stored query `query` takes the key of, by parameter,
    /// where the person linked it, the catalog lists a `String` parameter of that name and the
    /// schema has the type. Nothing while the catalog or the schema is not known: a link that
    /// cannot be checked is not honoured.
    pub fn node_params(&self, query: &str, cx: &App) -> BTreeMap<String, String> {
        let (Some(entry), Some(types)) = (self.stored_query(query), self.linkable_types()) else {
            return BTreeMap::new();
        };
        let mut links = cx
            .try_global::<StudioSettings>()
            .and_then(|settings| settings.node_param_links(&self.overrides_key()))
            .and_then(|all| all.get(query))
            .cloned()
            .unwrap_or_default();
        links.retain(|name, type_name| {
            types.contains(type_name)
                && entry
                    .params
                    .iter()
                    .any(|param| param.name == *name && can_take_key(param))
        });
        links
    }

    /// The stored queries that take the key of a `type_name` node, one for each parameter linked
    /// to it, the reads first, then those that change data, each group in the catalog's order.
    /// A query the catalog no longer lists is left out; the link stays in the settings. Empty
    /// until the catalog and the schema are read. Reads the settings borrowed and the schema
    /// once, since a frame asks.
    pub fn node_queries(&self, type_name: &str, cx: &App) -> Vec<NodeQuery> {
        let (Some(catalog), Some(links)) = (
            self.stored_queries.loaded(),
            cx.try_global::<StudioSettings>()
                .and_then(|settings| settings.node_param_links(&self.overrides_key())),
        ) else {
            return Vec::new();
        };
        queries_taking(catalog, links, self.linkable_types().as_deref(), type_name)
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

    fn entry(name: &str, mutation: bool, params: &[(&str, ParamKind)]) -> QueryCatalogEntry {
        QueryCatalogEntry {
            name: name.into(),
            tool_name: None,
            description: None,
            instruction: None,
            mutation,
            params: params
                .iter()
                .map(|(name, kind)| ParamDescriptor {
                    name: (*name).into(),
                    kind: *kind,
                    item_kind: None,
                    vector_dim: None,
                    nullable: false,
                })
                .collect(),
        }
    }

    /// Spec 060: nothing is offered for a link that cannot be checked (the schema is not known,
    /// or no longer has the type), or for a parameter that cannot hold a key; two parameters
    /// linked to one type are two choices, each by its parameter; reads come before writes.
    #[test]
    fn queries_are_offered_only_for_links_that_hold() {
        use ParamKind::{Int, List, String as Text};
        let catalog = vec![
            entry("close", true, &[("slug", Text)]),
            entry(
                "between",
                false,
                &[("from", Text), ("to", Text), ("n", Int)],
            ),
            entry("many", false, &[("slugs", List)]),
            entry("typed", false, &[("n", Int)]),
        ];
        let link = |query: &str, param: &str, type_name: &str| {
            (
                query.to_owned(),
                BTreeMap::from([(param.to_owned(), type_name.to_owned())]),
            )
        };
        let mut links = BTreeMap::from([
            link("close", "slug", "Task"),
            link("many", "slugs", "Task"),
            link("typed", "n", "Task"),
        ]);
        links.insert(
            "between".into(),
            BTreeMap::from([
                ("from".to_owned(), "Task".to_owned()),
                ("to".to_owned(), "Task".to_owned()),
                ("n".to_owned(), "Task".to_owned()),
            ]),
        );
        let types = ["Task".to_owned(), "Person".to_owned()];
        let found = queries_taking(&catalog, &links, Some(&types), "Task");
        let shown: Vec<_> = found
            .iter()
            .map(|q| (q.entry.name.as_str(), q.param.as_str()))
            .collect();
        assert_eq!(
            shown,
            [("between", "from"), ("between", "to"), ("close", "slug")],
            "a list and a number cannot hold a key; both text parameters are offered"
        );
        assert!(
            queries_taking(&catalog, &links, None, "Task").is_empty(),
            "no schema"
        );
        assert!(queries_taking(&catalog, &links, Some(&types), "Note").is_empty());
        assert!(queries_taking(&catalog, &links, Some(&["Person".to_owned()]), "Task").is_empty());
    }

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
