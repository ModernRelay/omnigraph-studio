//! `omnigraph-studio://` links (spec 053, Links): every link names a graph by its address and,
//! optionally, a place in it. A link only shows; it never runs a query, writes, or carries a
//! token.
//!
//! - `omnigraph-studio://<page>?server=<url>&graph=<id>[&branch=<name>][&<page parameters>]`
//! - `omnigraph-studio://<page>?api=<route>&organization=<org>&cluster=<id>&incarnation=<id>&graph=<id>[&branch=<name>][&<page parameters>]`
//!
//! A server's graph is named by the server's URL, a managed cluster's by its control plane's
//! route (`api`) and what the control plane names the cluster, as `omnigraph studio --target
//! NAME` sends it (`protocols.studio` 2), so a link opens the same graph on any computer whose
//! Studio can reach it. `<page>` and its parameters:
//!
//! - `graph`
//! - `node`: `type`, `id`, and `view`, `at=<commit>`
//! - `type`: `type`, and `view` (`table` or `cards`), `at=<commit>`, and the rows a tab of the
//!   type shows: `filters` (a JSON list, as a table keeps them) and `sort` (`{"property",
//!   "descending"}`)
//! - `schema`: `view`
//! - `review`: `name` (the branch reviewed), `view` (`history` for its commits)
//! - `commit`: `id`
//! - `query`: `text`
//!
//! Every thing that can be a tab has such a link ([`link_to`], from [`studio_actions::Link`]).
//! `omnigraph-studio://connect?code=<code>` was reserved for a launcher before it existed, and is
//! refused with a note. A link reaches Studio through the app's open-URL event on macOS, and as
//! its argument on Linux and Windows ([`links_in_args`]).

use graph_store::ClusterIdentity;
use graph_store::graph_list::{Address, At};
use studio_actions::{Link, Rows, Thing, ViewKind};
use url::Url;

pub const SCHEME: &str = "omnigraph-studio";

/// The `omnigraph-studio://` links among a start's arguments. macOS hands Studio a link through
/// the app's open-URL event; Linux's desktop entry (`Exec=omnigraph-studio %u`) and Windows' URL
/// protocol (`"…\omnigraph-studio.exe" "%1"`) start Studio with the link as its argument, which
/// GPUI does not pass on there, so `main` reads them here. Anything else is not a link.
pub fn links_in_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Vec<String> {
    let prefix = format!("{SCHEME}:");
    args.into_iter()
        .filter_map(|arg| arg.into_string().ok())
        .filter(|arg| {
            arg.get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(&prefix))
        })
        .collect()
}

/// The longest query text a link may fill in; a longer one is refused rather than cut. The
/// Omnigraph CLI's limit too: `omnigraph-config` holds it for both.
pub use omnigraph_config::STUDIO_LINK_QUERY_TEXT_MAX as QUERY_TEXT_MAX;

/// The longest link read at all, and the longest the CLI writes: the longest query text, each of
/// its bytes percent-encoded as three, and room for the rest. A longer one is refused before it
/// is parsed, whose cost grows with it.
use omnigraph_config::STUDIO_LINK_MAX as LINK_MAX;

/// Where a link points: a graph, by its address, and optionally a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub address: Address,
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeepLink {
    Graph(Target),
    /// A thing, in a view and held at a commit or not, and for a type the rows its tab shows:
    /// what a tab of it shows.
    Thing {
        target: Target,
        thing: studio_actions::Thing,
        view: Option<studio_actions::ViewKind>,
        at_commit: Option<String>,
        rows: Option<Rows>,
    },
    Query {
        target: Target,
        text: String,
    },
    /// The launcher's first shape, from before it existed; refused with a note.
    Connect,
}

impl DeepLink {
    pub fn target(&self) -> Option<&Target> {
        match self {
            DeepLink::Graph(target)
            | DeepLink::Thing { target, .. }
            | DeepLink::Query { target, .. } => Some(target),
            DeepLink::Connect => None,
        }
    }
}

/// The link that opens `target` again, at what `link` names when there is one: what Copy Link
/// puts on the clipboard, as [`parse`] reads it. It carries no token: the reader's Studio reaches
/// the graph with its own credential.
pub fn link_to(target: &Target, link: Option<&Link>) -> String {
    let route = match link {
        None => "graph",
        Some(Link::Query { .. }) => "query",
        Some(Link::Thing { thing, .. }) => match thing {
            Thing::Schema => "schema",
            Thing::Type(_) => "type",
            Thing::Node { .. } => "node",
            Thing::Branch(_) => "review",
            Thing::Commit(_) => "commit",
        },
    };
    let mut url = Url::parse(&format!("{SCHEME}://{route}")).expect("a link's own shape parses");
    {
        let mut query = url.query_pairs_mut();
        match &target.address.at {
            At::Server(url) => {
                query.append_pair("server", url);
            }
            At::Cluster(cluster) => {
                query
                    .append_pair("api", &cluster.route)
                    .append_pair("organization", &cluster.organization)
                    .append_pair("cluster", &cluster.cluster_id)
                    .append_pair("incarnation", &cluster.incarnation);
            }
        }
        query.append_pair("graph", &target.address.graph);
        match link {
            None => {}
            Some(Link::Query { text }) => {
                query.append_pair("text", text);
            }
            Some(Link::Thing {
                thing,
                view,
                at_commit,
                rows,
            }) => {
                match thing {
                    Thing::Schema => {}
                    Thing::Type(type_name) => {
                        query.append_pair("type", type_name);
                    }
                    Thing::Node { type_name, id } => {
                        query.append_pair("type", type_name).append_pair("id", id);
                    }
                    Thing::Branch(name) => {
                        query.append_pair("name", name);
                    }
                    Thing::Commit(commit) => {
                        query.append_pair("id", commit);
                    }
                }
                if let Some(view) = view {
                    query.append_pair("view", &view.slug());
                }
                if let Some(commit) = at_commit {
                    query.append_pair("at", commit);
                }
                // A tab of a type's rows: which rows, and their order (spec 020, Set).
                if let Some(rows) = rows {
                    if let Some(filters) = &rows.filters {
                        query.append_pair("filters", &filters.to_string());
                    }
                    if let Some(sort) = &rows.sort {
                        query.append_pair("sort", &sort.to_string());
                    }
                }
            }
        }
        if let Some(branch) = &target.branch {
            query.append_pair("branch", branch);
        }
    }
    url.to_string()
}

/// Reads a link, or says what is wrong with it.
pub fn parse(link: &str) -> Result<DeepLink, String> {
    if link.len() > LINK_MAX {
        return Err(format!(
            "The link is longer than {} KB, the longest Studio reads.",
            LINK_MAX / 1024
        ));
    }
    let url = Url::parse(link.trim()).map_err(|_| "This is not a Studio link.".to_owned())?;
    if url.scheme() != SCHEME {
        return Err(format!("Studio opens {SCHEME}:// links only."));
    }
    let route = url.host_str().unwrap_or_default().to_owned();
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let get = |key: &str| {
        pairs
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
            .filter(|value| !value.trim().is_empty())
    };
    let need = |key: &str| get(key).ok_or_else(|| format!("The link has no {key}."));
    if route == "connect" {
        return Ok(DeepLink::Connect);
    }
    let target = || -> Result<Target, String> {
        Ok(Target {
            address: address(&get)?,
            branch: get("branch"),
        })
    };
    match route.as_str() {
        "graph" => Ok(DeepLink::Graph(target()?)),
        "node" | "type" | "schema" | "review" | "commit" => {
            let thing = match route.as_str() {
                "node" => Thing::Node {
                    type_name: need("type")?,
                    id: need("id")?,
                },
                "type" => Thing::Type(need("type")?),
                "schema" => Thing::Schema,
                "review" => Thing::Branch(need("name")?),
                _ => Thing::Commit(need("id")?),
            };
            // A view this Studio does not know is the thing's first view, not a refusal: a link
            // made by a later one still opens.
            let view = get("view").and_then(|view| ViewKind::from_slug(&view));
            let rows = match &thing {
                Thing::Type(_) => rows(&get)?,
                _ => None,
            };
            Ok(DeepLink::Thing {
                target: target()?,
                thing,
                view,
                at_commit: get("at"),
                rows,
            })
        }
        "query" => {
            let text = need("text")?;
            if text.len() > QUERY_TEXT_MAX {
                return Err(format!(
                    "The link's query is longer than {} KB; open it from a file instead.",
                    QUERY_TEXT_MAX / 1024
                ));
            }
            Ok(DeepLink::Query {
                target: target()?,
                text,
            })
        }
        "" => Err("The link names nothing to open.".into()),
        // What an Omnigraph CLI before `protocols.studio` 2 sent: a target by name and digests of
        // the computer that made it, which no other Studio can resolve.
        "open" | "open-cluster" => Err(
            "This link is from an older Omnigraph CLI. Update the CLI, then run `omnigraph studio` \
             again."
                .into(),
        ),
        other => Err(format!("Studio cannot open “{other}” links.")),
    }
}

/// The rows a type's link names, `filters` and `sort`, each as a table keeps them (spec 020,
/// Set), or what is wrong with them; none for all the type's rows in their stored order.
fn rows(get: &dyn Fn(&str) -> Option<String>) -> Result<Option<Rows>, String> {
    let filters = get("filters")
        .map(|text| {
            serde_json::from_str::<Vec<gq_language::Filter>>(&text)
                .ok()
                .and_then(|filters| serde_json::to_value(filters).ok())
                .ok_or_else(|| "The link's filters do not read as a table's filters.".to_owned())
        })
        .transpose()?;
    let sort = get("sort")
        .map(|text| {
            serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .filter(|sort| sort["property"].is_string() && sort["descending"].is_boolean())
                .ok_or_else(|| "The link's sort does not read as a table's order.".to_owned())
        })
        .transpose()?;
    let rows = Rows { filters, sort };
    Ok((!rows.is_all()).then_some(rows))
}

/// The address a link names: a server by `server`, or a managed cluster by `api`,
/// `organization`, `cluster` and `incarnation`; with `graph` either way. URLs are taken in
/// canonical form, and an id goes into a request's path or a header: letters, digits, `_` and
/// `-` only.
fn address(get: &dyn Fn(&str) -> Option<String>) -> Result<Address, String> {
    let need = |key: &str| get(key).ok_or_else(|| format!("The link has no {key}."));
    let url = |key: &str, what: &str| -> Result<String, String> {
        let value = need(key)?;
        let at = url::Url::parse(&value)
            .ok()
            .filter(|at| matches!(at.scheme(), "https" | "http") && at.query().is_none())
            .ok_or_else(|| format!("The link's {key} is not {what}."))?;
        // The one rule for what Studio sends to: a link cannot point it anywhere else.
        if !address::is_sendable(&at) {
            return Err(if at.scheme() == "http" && at.host().is_some() {
                format!(
                    "This link names {value}, on another computer over http://. Studio reaches \
                     another computer only over https://, so it does not open it."
                )
            } else {
                format!("The link's {key} is not {what}.")
            });
        }
        graph_store::graph_list::canonical(&value)
            .ok_or_else(|| format!("The link's {key} is not {what}."))
    };
    let at = match (get("server"), get("api")) {
        (Some(_), Some(_)) => {
            return Err("The link names both a server and a control plane.".into());
        }
        (Some(_), None) => At::Server(url("server", "a server's address")?),
        (None, Some(_)) => {
            let id = |key: &str| -> Result<String, String> {
                let value = need(key)?;
                // The control plane's rule for its ids, as the operator file holds it.
                if !omnigraph_config::is_managed_id(&value) {
                    return Err(format!("The link's {key} is not an id."));
                }
                Ok(value)
            };
            At::Cluster(ClusterIdentity {
                route: url("api", "a control plane's address")?,
                organization: id("organization")?,
                cluster_id: id("cluster")?,
                incarnation: id("incarnation")?,
            })
        }
        (None, None) => return Err("The link names no server or control plane.".into()),
    };
    Ok(Address::new(at, need("graph")?))
}

#[cfg(test)]
mod tests {
    /// A link given as an argument, as Linux's desktop entry and Windows' URL protocol start
    /// Studio with it, is read whatever the scheme's case; any other argument is not a link.
    #[test]
    fn a_link_is_read_from_the_arguments_studio_starts_with() {
        let args = [
            "omnigraph-studio://graph?server=http%3A%2F%2F127.0.0.1%3A8787&graph=dev",
            "--verbose",
            "OMNIGRAPH-STUDIO://graph?server=http://127.0.0.1:8787&graph=knowledge",
            "https://example.com",
            "omnigraph-studio",
        ]
        .map(std::ffi::OsString::from);
        assert_eq!(
            super::links_in_args(args),
            [
                "omnigraph-studio://graph?server=http%3A%2F%2F127.0.0.1%3A8787&graph=dev",
                "OMNIGRAPH-STUDIO://graph?server=http://127.0.0.1:8787&graph=knowledge",
            ]
        );
    }
    use super::*;

    fn target() -> Target {
        Target {
            address: Address::server("http://127.0.0.1:8787", "knowledge").unwrap(),
            branch: None,
        }
    }

    /// A copied link opens what it was copied from: the graph and branch, and the node, with
    /// what a query string must escape escaped.
    #[test]
    fn a_copied_link_opens_what_it_was_copied_from() {
        let at = Target {
            address: Address::server("https://graphs.example.com:8443/omnigraph", "knowledge")
                .unwrap(),
            branch: Some("review/q4 & more".into()),
        };
        assert_eq!(parse(&link_to(&at, None)), Ok(DeepLink::Graph(at.clone())));
        let node = Thing::Node {
            type_name: "Person".into(),
            id: "ada lovelace?&=".into(),
        };
        assert_eq!(
            parse(&link_to(
                &at,
                Some(&Link::Thing {
                    thing: node.clone(),
                    view: None,
                    at_commit: None,
                    rows: None,
                })
            )),
            Ok(DeepLink::Thing {
                target: at.clone(),
                thing: node,
                view: None,
                at_commit: None,
                rows: None,
            })
        );
        let on_main = Target { branch: None, ..at };
        assert!(!link_to(&on_main, None).contains("branch"));
    }

    /// A tab of a type's rows links to the rows it shows and their order (spec 020, Set): its
    /// filters and sort come back from the link as they went in, in its view and at its commit,
    /// and open the tab that shows them; all the rows in stored order are the type's own link;
    /// rows that do not read are refused.
    #[test]
    fn a_set_links_to_its_rows_and_their_order() {
        use studio_actions::graph::{ShowSetInCards, ShowSetInTable};
        let at = target();
        let rows = Rows {
            filters: Some(serde_json::json!([
                {"property": "status", "op": "Eq", "value": "active & due?"},
            ])),
            sort: Some(serde_json::json!({"property": "name", "descending": true})),
        };
        for view in [ViewKind::Table, ViewKind::Cards] {
            let link = Link::set("Project", view, rows.clone(), Some("c7".into()));
            let parsed = parse(&link_to(&at, Some(&link)));
            assert_eq!(
                parsed,
                Ok(DeepLink::Thing {
                    target: at.clone(),
                    thing: Thing::Type("Project".into()),
                    view: Some(view),
                    at_commit: Some("c7".into()),
                    rows: Some(rows.clone()),
                })
            );
            let opens = crate::link_action(&parsed.unwrap()).expect("an action");
            match view {
                ViewKind::Cards => assert!(opens.partial_eq(&ShowSetInCards {
                    title: "Project".into(),
                    type_name: "Project".into(),
                    filters: rows.filters.clone(),
                    sort: rows.sort.clone(),
                    ids: None,
                    at_commit: Some("c7".into()),
                    snapshot: None,
                    select: None,
                    preview: true,
                })),
                _ => assert!(opens.partial_eq(&ShowSetInTable {
                    type_name: "Project".into(),
                    filters: rows.filters.clone(),
                    sort: rows.sort.clone(),
                    at_commit: Some("c7".into()),
                    preview: true,
                })),
            }
        }
        let all = Link::set("Project", ViewKind::Table, Rows::default(), None);
        assert_eq!(
            all,
            Link::thing(Thing::Type("Project".into()), Some(ViewKind::Table), None)
        );
        let link = link_to(
            &at,
            Some(&Link::set("Project", ViewKind::Table, rows, None)),
        );
        assert!(
            parse(&link.replace("Eq", "Equals"))
                .unwrap_err()
                .contains("filters do not read")
        );
        assert!(
            parse(&link.replace("descending", "down"))
                .unwrap_err()
                .contains("sort does not read")
        );
    }

    /// Every thing that can be a tab has a link that opens it again, in its view and held at its
    /// commit; a view this Studio does not know opens the thing's first.
    #[test]
    fn every_thing_that_can_be_a_tab_has_a_link() {
        let at = Target {
            branch: Some("main".into()),
            ..target()
        };
        let thing = |thing, view, at_commit: Option<&str>| Link::Thing {
            thing,
            view,
            at_commit: at_commit.map(str::to_owned),
            rows: None,
        };
        for link in [
            thing(Thing::Schema, Some(ViewKind::Source), None),
            thing(Thing::Type("Person".into()), None, Some("c0ffee")),
            thing(
                Thing::Node {
                    type_name: "Person".into(),
                    id: "a b".into(),
                },
                Some(ViewKind::Canvas),
                None,
            ),
            thing(
                Thing::Branch("q4 hires".into()),
                Some(ViewKind::History),
                None,
            ),
            thing(Thing::Commit("01HABC".into()), None, None),
        ] {
            let Link::Thing {
                thing,
                view,
                at_commit,
                rows,
            } = link.clone()
            else {
                unreachable!()
            };
            assert_eq!(
                parse(&link_to(&at, Some(&link))),
                Ok(DeepLink::Thing {
                    target: at.clone(),
                    thing,
                    view,
                    at_commit,
                    rows,
                })
            );
        }
        let query = Link::Query {
            text: "query q() {}".into(),
        };
        assert_eq!(
            parse(&link_to(&at, Some(&query))),
            Ok(DeepLink::Query {
                target: at.clone(),
                text: "query q() {}".into()
            })
        );
        assert!(matches!(
            parse(
                "omnigraph-studio://type?server=http://127.0.0.1:8787&graph=knowledge\
                 &type=Person&view=hologram"
            ),
            Ok(DeepLink::Thing { view: None, .. })
        ));
    }

    #[test]
    fn links_open_a_graph_a_node_or_a_query() {
        assert_eq!(
            parse("omnigraph-studio://graph?server=http%3A%2F%2F127.0.0.1%3A8787&graph=knowledge"),
            Ok(DeepLink::Graph(target()))
        );
        assert_eq!(
            parse(
                "omnigraph-studio://node?server=http://127.0.0.1:8787&graph=knowledge\
                 &type=Person&id=person-000001&branch=review"
            ),
            Ok(DeepLink::Thing {
                target: Target {
                    branch: Some("review".into()),
                    ..target()
                },
                thing: Thing::Node {
                    type_name: "Person".into(),
                    id: "person-000001".into(),
                },
                view: None,
                at_commit: None,
                rows: None,
            })
        );
        assert_eq!(
            parse(
                "omnigraph-studio://query?server=http://127.0.0.1:8787&graph=knowledge\
                 &text=query%20q()%20%7B%7D"
            ),
            Ok(DeepLink::Query {
                target: target(),
                text: "query q() {}".into(),
            })
        );
        assert_eq!(
            parse("omnigraph-studio://connect?code=abc"),
            Ok(DeepLink::Connect)
        );
    }

    /// The links `omnigraph studio --target NAME` sends (`protocols.studio` 2), byte for byte as
    /// the CLI's own tests write them, name a server or a managed cluster by its control plane;
    /// Copy Link writes the same form, so a copied link opens what the CLI's does.
    #[test]
    fn the_clis_links_name_a_server_or_a_cluster_by_its_control_plane() {
        let server = parse(
            "omnigraph-studio://graph?server=https%3A%2F%2Fgraph.example.com%2Fprefix&graph=knowledge",
        )
        .unwrap();
        assert_eq!(
            server,
            DeepLink::Graph(Target {
                address: Address::server("https://graph.example.com/prefix", "knowledge").unwrap(),
                branch: None,
            })
        );
        let cluster = parse(
            "omnigraph-studio://graph?api=https%3A%2F%2Fcontrol.acme.example%3A8443%2Fv1\
             &organization=org_A1&cluster=cl-1&incarnation=inc_2&graph=notes",
        )
        .unwrap();
        let managed = Target {
            address: Address::new(
                At::Cluster(ClusterIdentity {
                    route: "https://control.acme.example:8443/v1".into(),
                    organization: "org_A1".into(),
                    cluster_id: "cl-1".into(),
                    incarnation: "inc_2".into(),
                }),
                "notes",
            ),
            branch: None,
        };
        assert_eq!(cluster, DeepLink::Graph(managed.clone()));
        // A route in another spelling is the same control plane.
        assert_eq!(
            parse(
                "omnigraph-studio://graph?api=HTTPS://Control.Acme.Example:8443/v1/\
                 &organization=org_A1&cluster=cl-1&incarnation=inc_2&graph=notes"
            ),
            Ok(DeepLink::Graph(managed.clone()))
        );
        let node = Link::Thing {
            thing: Thing::Node {
                type_name: "Person".into(),
                id: "p-17".into(),
            },
            view: None,
            at_commit: None,
            rows: None,
        };
        let copied = link_to(&managed, Some(&node));
        assert!(
            copied.starts_with(
                "omnigraph-studio://node?api=https%3A%2F%2Fcontrol.acme.example%3A8443%2Fv1\
                 &organization=org_A1&cluster=cl-1&incarnation=inc_2&graph=notes"
            ),
            "{copied}"
        );
        assert!(matches!(parse(&copied), Ok(DeepLink::Thing { target, .. }) if target == managed));
    }

    /// A link names one server or one control plane, each a URL with no credentials in it, and
    /// ids that are ids; `open` and `open-cluster` are not Studio's links.
    #[test]
    fn a_link_names_one_server_or_one_cluster() {
        let both = "omnigraph-studio://graph?server=https://a.test&api=https://c.test\
                    &organization=o&cluster=c&incarnation=i&graph=g";
        assert_eq!(
            parse(both),
            Err("The link names both a server and a control plane.".into())
        );
        assert_eq!(
            parse("omnigraph-studio://graph?graph=g"),
            Err("The link names no server or control plane.".into())
        );
        assert_eq!(
            parse("omnigraph-studio://graph?server=https://me:secret@a.test&graph=g"),
            Err("The link's server is not a server's address.".into())
        );
        assert_eq!(
            parse(
                "omnigraph-studio://graph?api=https://c.test&organization=o%2F..&cluster=c\
                 &incarnation=i&graph=g"
            ),
            Err("The link's organization is not an id.".into())
        );
        assert_eq!(
            parse("omnigraph-studio://graph?api=https://c.test&organization=o&graph=g"),
            Err("The link has no cluster.".into())
        );
        for route in ["open", "open-cluster"] {
            assert_eq!(
                parse(&format!(
                    "omnigraph-studio://{route}?api=https://c.test&organization=o&cluster=c\
                     &incarnation=i&graph=g"
                )),
                Err(
                    "This link is from an older Omnigraph CLI. Update the CLI, then run \
                     `omnigraph studio` again."
                        .into()
                )
            );
        }
    }

    #[test]
    fn a_link_missing_a_part_or_of_another_kind_is_refused_with_the_reason() {
        assert_eq!(
            parse("omnigraph-studio://graph?server=https://x"),
            Err("The link has no graph.".into())
        );
        assert_eq!(
            parse("omnigraph-studio://node?server=https://x&graph=g&type=Person"),
            Err("The link has no id.".into())
        );
        // A link cannot point Studio at another computer over http://.
        assert!(
            parse("omnigraph-studio://graph?server=http%3A%2F%2Fgraphs.example.com&graph=g")
                .unwrap_err()
                .contains("only over https://")
        );
        assert!(matches!(
            parse("omnigraph-studio://graph?server=http%3A%2F%2F127.0.0.1%3A8787&graph=g"),
            Ok(DeepLink::Graph(_))
        ));
        assert_eq!(
            parse("https://example.com/graph"),
            Err("Studio opens omnigraph-studio:// links only.".into())
        );
        assert_eq!(
            parse("omnigraph-studio://run?server=https://x&graph=g"),
            Err("Studio cannot open “run” links.".into())
        );
        let long = format!(
            "omnigraph-studio://query?server=https://x&graph=g&text={}",
            "a".repeat(QUERY_TEXT_MAX + 1)
        );
        assert!(parse(&long).unwrap_err().contains("longer than"));
        // The longest text, every byte encoded, still reads; a link past that is refused unread.
        let encoded = format!(
            "omnigraph-studio://query?server=https://x&graph=g&text={}",
            "%41".repeat(QUERY_TEXT_MAX)
        );
        assert!(matches!(parse(&encoded), Ok(DeepLink::Query { .. })));
        let huge = format!("{encoded}{}", "a".repeat(LINK_MAX));
        assert!(
            parse(&huge)
                .unwrap_err()
                .starts_with("The link is longer than")
        );
    }
}
