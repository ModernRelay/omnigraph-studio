//! The nodes a stored query's columns and parameters name: what the graph declares, and what a
//! person said, once per graph (specs 060, 064).
//!
//! The catalog may declare, for each parameter and each returned column, the node type whose key
//! it holds (E68: `param_nodes`, `row_nodes`). Where it does, that is the graph's word and the
//! only one: a person's link for the same field stays in their settings, unused. Where it does
//! not, and for a server that never declares, the link a person made in the settings
//! (`graphs."<key>".row_nodes`, `node_params`) applies as it always did. A declaration Studio
//! cannot check or cannot honour is *refused*: nothing is linked, and no other source speaks for
//! the field. Studio never reads a link into a name, a slug, an alias or a type's spelling.
//!
//! [`resolve_param`] and [`resolve_column`] are the one place a field becomes a binding; every
//! view asks them, through [`GraphSession`], so the table, the tree, the canvas, a node's menu
//! and the Link nodes menu cannot disagree.

use std::collections::BTreeMap;

use gpui::App;
use gq_language::SchemaModel;
use graph_client::api::{DeclaredNode, ParamDescriptor, ParamKind, QueryCatalogEntry};
use studio_settings::StudioSettings;

use crate::GraphSession;

/// A stored query that takes a node's key: the query, and the parameter the key fills.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeQuery {
    pub entry: QueryCatalogEntry,
    pub param: String,
    /// Whose word the link is.
    pub origin: Origin,
}

/// Whose word a binding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The graph's catalog declares it: not edited in Studio.
    Graph,
    /// The person linked it, in Studio's settings.
    Personal,
}

/// A parameter or column whose key is a `type_name` node's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bound {
    pub type_name: String,
    pub origin: Origin,
}

/// Why a declaration of the graph's cannot be honoured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// The value is not a node type's name.
    Unreadable,
    /// The schema is not read, so the type cannot be checked.
    SchemaUnknown,
    /// The schema has no node type of that name keyed by one `String` property.
    NotANodeType,
    /// The parameter is not a single text value.
    ParamNotText,
    /// The column's values are not all text, or it holds whole nodes.
    ColumnNotText,
}

/// A declaration refused: the type it named, where it named one, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub declared: Option<String>,
    pub why: Why,
}

impl Refused {
    /// What to tell a person, as the end of a sentence about the field.
    pub fn say(&self) -> String {
        let type_name = self.declared.as_deref().unwrap_or("a type");
        match self.why {
            Why::Unreadable => "the graph names no node type for it".to_owned(),
            Why::SchemaUnknown => {
                format!("the schema is not read, so {type_name} cannot be checked")
            }
            Why::NotANodeType => {
                format!("{type_name} is not a node type with one String key in this schema")
            }
            Why::ParamNotText => format!("it is not a single text value, which {type_name} needs"),
            Why::ColumnNotText => format!("its values are not all text, which {type_name} needs"),
        }
    }
}

/// What a field is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    /// Nothing declared it and nobody linked it.
    Unbound,
    Bound(Bound),
    /// The graph declared it and Studio cannot honour that: nothing is linked.
    Refused(Refused),
}

impl Binding {
    /// The node type, when bound.
    pub fn type_name(&self) -> Option<&str> {
        match self {
            Binding::Bound(bound) => Some(&bound.type_name),
            _ => None,
        }
    }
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

/// Checks a declared type against the schema: the schema must be known and have the type, keyed
/// by one `String`.
fn check_declared(
    declared: &DeclaredNode,
    schema: Option<&SchemaModel>,
) -> Result<String, Refused> {
    let DeclaredNode::Type(type_name) = declared else {
        return Err(Refused {
            declared: None,
            why: Why::Unreadable,
        });
    };
    let refuse = |why| {
        Err(Refused {
            declared: Some(type_name.clone()),
            why,
        })
    };
    let Some(schema) = schema else {
        return refuse(Why::SchemaUnknown);
    };
    if !node_type_candidates(schema, None).contains(type_name) {
        return refuse(Why::NotANodeType);
    }
    Ok(type_name.clone())
}

/// What the parameter `name` of `entry` is bound to. `personal` is the person's link for it.
/// The graph's declaration, where there is one, is the whole answer: valid, it wins; invalid,
/// it refuses, and the person's link is not consulted. Without one, the person's link applies
/// where the parameter is a text value and the schema has the type.
pub fn resolve_param(
    entry: &QueryCatalogEntry,
    name: &str,
    schema: Option<&SchemaModel>,
    personal: Option<&str>,
) -> Binding {
    let Some(param) = entry.params.iter().find(|param| param.name == name) else {
        return Binding::Unbound;
    };
    if let Some(declared) = entry.param_nodes.get(name) {
        let refused = |declared: Option<String>, why| Binding::Refused(Refused { declared, why });
        return match check_declared(declared, schema) {
            Err(refusal) => Binding::Refused(refusal),
            Ok(type_name) if !can_take_key(param) => refused(Some(type_name), Why::ParamNotText),
            Ok(type_name) => Binding::Bound(Bound {
                type_name,
                origin: Origin::Graph,
            }),
        };
    }
    match (personal, schema) {
        (Some(type_name), Some(schema))
            if can_take_key(param)
                && node_type_candidates(schema, None).contains(&type_name.to_owned()) =>
        {
            Binding::Bound(Bound {
                type_name: type_name.to_owned(),
                origin: Origin::Personal,
            })
        }
        _ => Binding::Unbound,
    }
}

/// What the result column `column` of the stored read `entry` is bound to. `holds_text` is
/// whether the answer's values in it are all text and it holds no whole node: a declaration is
/// checked against what came back, never against the column's spelling. `personal` is the
/// person's link, which must be a type keyed by the property a projection like `t.slug` names.
pub fn resolve_column(
    entry: &QueryCatalogEntry,
    column: &str,
    holds_text: bool,
    schema: Option<&SchemaModel>,
    personal: Option<&str>,
) -> Binding {
    if let Some(declared) = entry.row_nodes.get(column) {
        return match check_declared(declared, schema) {
            Err(refusal) => Binding::Refused(refusal),
            Ok(type_name) if !holds_text => Binding::Refused(Refused {
                declared: Some(type_name),
                why: Why::ColumnNotText,
            }),
            Ok(type_name) => Binding::Bound(Bound {
                type_name,
                origin: Origin::Graph,
            }),
        };
    }
    match (personal, schema) {
        (Some(type_name), Some(schema))
            if node_type_candidates(schema, column_property(column))
                .contains(&type_name.to_owned()) =>
        {
            Binding::Bound(Bound {
                type_name: type_name.to_owned(),
                origin: Origin::Personal,
            })
        }
        _ => Binding::Unbound,
    }
}

/// The queries of `catalog` with a text parameter bound to `type_name`, one for each such
/// parameter, reads first, then writes, each group in the catalog's order. `personal` is the
/// person's parameter links by query and parameter. With no schema nothing is offered.
pub fn queries_taking(
    catalog: &[QueryCatalogEntry],
    personal: Option<&BTreeMap<String, BTreeMap<String, String>>>,
    schema: Option<&SchemaModel>,
    type_name: &str,
) -> Vec<NodeQuery> {
    if schema.is_none() {
        return Vec::new();
    }
    let mut found: Vec<NodeQuery> = catalog
        .iter()
        .flat_map(|entry| {
            let linked = personal.and_then(|all| all.get(&entry.name));
            entry.params.iter().filter_map(move |param| {
                let mine = linked
                    .and_then(|linked| linked.get(&param.name))
                    .map(String::as_str);
                match resolve_param(entry, &param.name, schema, mine) {
                    Binding::Bound(bound) if bound.type_name == type_name => Some(NodeQuery {
                        entry: entry.clone(),
                        param: param.name.clone(),
                        origin: bound.origin,
                    }),
                    _ => None,
                }
            })
        })
        .collect();
    found.sort_by_key(|query| query.entry.mutation);
    found
}

/// The graph's declarations that name `type_name` and cannot be honoured, each said in a line:
/// what a node page tells instead of a link that would be unsafe.
pub fn refusals_naming(
    catalog: &[QueryCatalogEntry],
    personal: Option<&BTreeMap<String, BTreeMap<String, String>>>,
    schema: Option<&SchemaModel>,
    type_name: &str,
) -> Vec<String> {
    catalog
        .iter()
        .flat_map(|entry| {
            let linked = personal.and_then(|all| all.get(&entry.name));
            entry.params.iter().filter_map(move |param| {
                let mine = linked
                    .and_then(|linked| linked.get(&param.name))
                    .map(String::as_str);
                match resolve_param(entry, &param.name, schema, mine) {
                    Binding::Refused(refused) if refused.declared.as_deref() == Some(type_name) => {
                        Some(format!(
                            "{} · {}: {}",
                            entry.title(),
                            param.label(),
                            refused.say()
                        ))
                    }
                    _ => None,
                }
            })
        })
        .collect()
}

impl GraphSession {
    /// The catalog's entry for `name`, borrowed: what a frame reads.
    fn stored_entry(&self, name: &str) -> Option<&QueryCatalogEntry> {
        self.stored_queries
            .loaded()?
            .iter()
            .find(|query| query.name == name)
    }

    /// What each column of the stored read `query`'s answer is bound to, by column, for the
    /// columns that are bound or refused. `columns` are the answer's columns, each with whether
    /// its values are all text and it holds no whole node. Nothing until the catalog is read:
    /// whether the graph declares a column is not known before.
    pub fn row_bindings<'a>(
        &self,
        query: &str,
        columns: impl IntoIterator<Item = (&'a str, bool)>,
        cx: &App,
    ) -> BTreeMap<String, Binding> {
        let Some(entry) = self.stored_entry(query) else {
            return BTreeMap::new();
        };
        let schema = self.schema_model();
        let personal = cx
            .try_global::<StudioSettings>()
            .and_then(|settings| settings.row_node_links(&self.overrides_key(), query));
        columns
            .into_iter()
            .filter_map(|(column, holds_text)| {
                let mine = personal
                    .and_then(|links| links.get(column))
                    .map(String::as_str);
                let binding = resolve_column(entry, column, holds_text, schema.as_deref(), mine);
                (binding != Binding::Unbound).then(|| (column.to_owned(), binding))
            })
            .collect()
    }

    /// The node type each column is bound to, by column: [`Self::row_bindings`] without the
    /// refused.
    pub fn row_nodes<'a>(
        &self,
        query: &str,
        columns: impl IntoIterator<Item = (&'a str, bool)>,
        cx: &App,
    ) -> BTreeMap<String, String> {
        self.row_bindings(query, columns, cx)
            .into_iter()
            .filter_map(|(column, binding)| Some((column, binding.type_name()?.to_owned())))
            .collect()
    }

    /// The column chosen to name the nodes of each key column of the stored read `query`, by key
    /// column, as the person chose it (spec 061). It applies to a key bound by the graph as to
    /// one the person linked. Whether the result still has the column is for the result to say.
    pub fn row_label_choices(&self, query: &str, cx: &App) -> BTreeMap<String, String> {
        cx.try_global::<StudioSettings>()
            .and_then(|settings| settings.row_label_links(&self.overrides_key(), query))
            .cloned()
            .unwrap_or_default()
    }

    /// What each parameter of the stored query `query` is bound to, by parameter, for those
    /// bound or refused. Nothing while the catalog is not known: a binding that cannot be
    /// checked is not honoured.
    pub fn param_bindings(&self, query: &str, cx: &App) -> BTreeMap<String, Binding> {
        let Some(entry) = self.stored_entry(query) else {
            return BTreeMap::new();
        };
        let schema = self.schema_model();
        let personal = cx
            .try_global::<StudioSettings>()
            .and_then(|settings| settings.node_param_links(&self.overrides_key()))
            .and_then(|all| all.get(query));
        entry
            .params
            .iter()
            .filter_map(|param| {
                let mine = personal
                    .and_then(|links| links.get(&param.name))
                    .map(String::as_str);
                let binding = resolve_param(entry, &param.name, schema.as_deref(), mine);
                (binding != Binding::Unbound).then(|| (param.name.clone(), binding))
            })
            .collect()
    }

    /// The node type each parameter of `query` takes the key of: [`Self::param_bindings`]
    /// without the refused.
    pub fn node_params(&self, query: &str, cx: &App) -> BTreeMap<String, String> {
        self.param_bindings(query, cx)
            .into_iter()
            .filter_map(|(param, binding)| Some((param, binding.type_name()?.to_owned())))
            .collect()
    }

    /// Whether the parameter `param` of the stored query `query` takes the key of a
    /// `type_name` node, as the catalog and the settings say now: what a menu opened before the
    /// catalog was read again checks again before it fills a parameter.
    pub fn takes_key_of(&self, query: &str, param: &str, type_name: &str, cx: &App) -> bool {
        self.node_params(query, cx)
            .get(param)
            .is_some_and(|bound| bound == type_name)
    }

    /// The stored queries that take the key of a `type_name` node, one for each parameter bound
    /// to it, the reads first, then those that change data, each group in the catalog's order.
    /// A query the catalog no longer lists is left out; a link of the person's stays in the
    /// settings. Empty until the catalog and the schema are read. Reads the settings borrowed
    /// and the schema once, since a frame asks.
    pub fn node_queries(&self, type_name: &str, cx: &App) -> Vec<NodeQuery> {
        let Some(catalog) = self.stored_queries.loaded() else {
            return Vec::new();
        };
        let schema = self.schema_model();
        let personal = cx
            .try_global::<StudioSettings>()
            .and_then(|settings| settings.node_param_links(&self.overrides_key()));
        queries_taking(catalog, personal, schema.as_deref(), type_name)
    }

    /// The graph's declarations naming a `type_name` that Studio cannot honour, in words.
    pub fn node_query_refusals(&self, type_name: &str, cx: &App) -> Vec<String> {
        let Some(catalog) = self.stored_queries.loaded() else {
            return Vec::new();
        };
        let schema = self.schema_model();
        let personal = cx
            .try_global::<StudioSettings>()
            .and_then(|settings| settings.node_param_links(&self.overrides_key()));
        refusals_naming(catalog, personal, schema.as_deref(), type_name)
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
            param_nodes: BTreeMap::new(),
            row_nodes: BTreeMap::new(),
        }
    }

    fn declare(map: &mut BTreeMap<String, DeclaredNode>, name: &str, type_name: &str) {
        map.insert(name.into(), DeclaredNode::Type(type_name.into()));
    }

    fn schema() -> SchemaModel {
        SchemaModel::parse(
            "node Task {\n  slug: String @key\n}\n\
             node Person {\n  email: String @key\n}\n\
             node Count {\n  n: I32 @key\n}\n\
             node Pair {\n  a: String\n  b: String\n  @key(a, b)\n}\n\
             node Loose {\n  name: String\n}\n\
             node Project {\n  slug: String @key\n}\n",
        )
        .unwrap()
    }

    fn personal(
        query: &str,
        param: &str,
        type_name: &str,
    ) -> BTreeMap<String, BTreeMap<String, String>> {
        BTreeMap::from([(
            query.to_owned(),
            BTreeMap::from([(param.to_owned(), type_name.to_owned())]),
        )])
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
        let mut links = personal("close", "slug", "Task");
        links.extend(personal("many", "slugs", "Task"));
        links.extend(personal("typed", "n", "Task"));
        links.insert(
            "between".into(),
            BTreeMap::from([
                ("from".to_owned(), "Task".to_owned()),
                ("to".to_owned(), "Task".to_owned()),
                ("n".to_owned(), "Task".to_owned()),
            ]),
        );
        let schema = schema();
        let found = queries_taking(&catalog, Some(&links), Some(&schema), "Task");
        let shown: Vec<_> = found
            .iter()
            .map(|q| (q.entry.name.as_str(), q.param.as_str(), q.origin))
            .collect();
        assert_eq!(
            shown,
            [
                ("between", "from", Origin::Personal),
                ("between", "to", Origin::Personal),
                ("close", "slug", Origin::Personal)
            ],
            "a list and a number cannot hold a key; both text parameters are offered"
        );
        assert!(
            queries_taking(&catalog, Some(&links), None, "Task").is_empty(),
            "no schema"
        );
        assert!(queries_taking(&catalog, Some(&links), Some(&schema), "Note").is_empty());
        assert!(
            queries_taking(&catalog, Some(&links), Some(&schema), "Count").is_empty(),
            "a type keyed by a number holds no text key"
        );
    }

    /// A catalog of an old server (no declarations) leaves the person's links exactly as they
    /// were: a column links to a type keyed by the property it projects, and a parameter to any
    /// type a text key can be.
    #[test]
    fn an_old_catalog_leaves_personal_links_as_they_were() {
        let schema = schema();
        let q = entry("open", false, &[("slug", ParamKind::String)]);
        let col = |column: &str, type_name: &str| {
            resolve_column(&q, column, true, Some(&schema), Some(type_name))
        };
        assert_eq!(
            col("t.slug", "Task"),
            Binding::Bound(Bound {
                type_name: "Task".into(),
                origin: Origin::Personal
            })
        );
        assert_eq!(col("t.slug", "Person"), Binding::Unbound, "keyed by email");
        assert_eq!(
            col("owner", "Task"),
            Binding::Bound(Bound {
                type_name: "Task".into(),
                origin: Origin::Personal
            }),
            "an alias names no property, so the person's pick of any text-keyed type stands"
        );
        assert_eq!(
            resolve_column(&q, "t.slug", true, None, Some("Task")),
            Binding::Unbound,
            "no schema"
        );
        assert_eq!(
            resolve_param(&q, "slug", Some(&schema), Some("Task")),
            Binding::Bound(Bound {
                type_name: "Task".into(),
                origin: Origin::Personal
            })
        );
        assert_eq!(
            resolve_param(&q, "slug", Some(&schema), None),
            Binding::Unbound
        );
    }

    /// A valid declaration wins for its field whatever the person linked; a column's alias or
    /// spelling decides nothing; a declared field and an undeclared one resolve apart.
    #[test]
    fn a_declaration_wins_per_field() {
        let schema = schema();
        let mut q = entry(
            "pair",
            false,
            &[("from", ParamKind::String), ("to", ParamKind::String)],
        );
        declare(&mut q.param_nodes, "from", "Task");
        declare(&mut q.row_nodes, "owner_ref", "Person");
        let graph = |type_name: &str| {
            Binding::Bound(Bound {
                type_name: type_name.into(),
                origin: Origin::Graph,
            })
        };
        assert_eq!(
            resolve_param(&q, "from", Some(&schema), Some("Project")),
            graph("Task"),
            "the graph's word, not the person's"
        );
        assert_eq!(
            resolve_param(&q, "to", Some(&schema), Some("Project")),
            Binding::Bound(Bound {
                type_name: "Project".into(),
                origin: Origin::Personal
            }),
            "an undeclared field keeps the person's link"
        );
        assert_eq!(
            resolve_column(&q, "owner_ref", true, Some(&schema), Some("Task")),
            graph("Person"),
            "an alias is bound by its exact name"
        );
        assert_eq!(
            resolve_column(&q, "p.email", true, Some(&schema), None),
            Binding::Unbound,
            "a column nobody declared is not read from its spelling"
        );
    }

    /// A declaration Studio cannot honour refuses the field: no link, and no fallback to the
    /// person's.
    #[test]
    fn a_declaration_that_cannot_hold_is_refused_not_replaced() {
        let schema = schema();
        let refused = |binding: Binding| match binding {
            Binding::Refused(refused) => refused.why,
            other => panic!("refused expected, got {other:?}"),
        };
        let mut q = entry(
            "q",
            false,
            &[
                ("a", ParamKind::String),
                ("n", ParamKind::Int),
                ("l", ParamKind::List),
            ],
        );
        for (name, type_name) in [
            ("a", "Gone"),
            ("n", "Task"),
            ("l", "Task"),
            ("missing", "Task"),
        ] {
            declare(&mut q.param_nodes, name, type_name);
        }
        // Unknown type, a number, a list: refused; the person's link is not used.
        assert_eq!(
            refused(resolve_param(&q, "a", Some(&schema), Some("Task"))),
            Why::NotANodeType
        );
        assert_eq!(
            refused(resolve_param(&q, "n", Some(&schema), Some("Task"))),
            Why::ParamNotText
        );
        assert_eq!(
            refused(resolve_param(&q, "l", Some(&schema), Some("Task"))),
            Why::ParamNotText
        );
        // A name the query has no parameter of binds nothing.
        assert_eq!(
            resolve_param(&q, "missing", Some(&schema), Some("Task")),
            Binding::Unbound
        );
        // Types of the schema that cannot hold a text key: a number key, several keys, none.
        for bad in ["Count", "Pair", "Loose"] {
            q.param_nodes
                .insert("a".into(), DeclaredNode::Type(bad.into()));
            assert_eq!(
                refused(resolve_param(&q, "a", Some(&schema), None)),
                Why::NotANodeType,
                "{bad}"
            );
        }
        // Unreadable value, and no schema to check against.
        q.param_nodes.insert("a".into(), DeclaredNode::Unreadable);
        assert_eq!(
            refused(resolve_param(&q, "a", Some(&schema), Some("Task"))),
            Why::Unreadable
        );
        declare(&mut q.param_nodes, "a", "Task");
        assert_eq!(
            refused(resolve_param(&q, "a", None, Some("Task"))),
            Why::SchemaUnknown
        );
        // A column whose values are not text, or hold whole nodes, is refused whatever it is
        // called.
        declare(&mut q.row_nodes, "n", "Task");
        assert_eq!(
            refused(resolve_column(&q, "n", false, Some(&schema), Some("Task"))),
            Why::ColumnNotText
        );
        assert!(
            Refused {
                declared: Some("Task".into()),
                why: Why::ColumnNotText
            }
            .say()
            .contains("Task")
        );
    }

    /// A node page is told of the graph's declarations that name its type and cannot be used,
    /// and of no others.
    #[test]
    fn refusals_are_told_where_the_type_is_named() {
        let schema = schema();
        let mut q = entry("by_count", false, &[("n", ParamKind::Int)]);
        declare(&mut q.param_nodes, "n", "Task");
        let told = refusals_naming(&[q.clone()], None, Some(&schema), "Task");
        assert_eq!(told.len(), 1);
        assert!(told[0].starts_with("By count · N:"), "{told:?}");
        assert!(refusals_naming(&[q], None, Some(&schema), "Person").is_empty());
    }

    /// Only a type keyed by one `String` can hold a key; a column of `t.slug` holds only a
    /// type keyed by `slug`; the order is the model's, never a guess from names.
    #[test]
    fn candidates_are_the_types_whose_key_can_hold_the_value() {
        let schema = schema();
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
