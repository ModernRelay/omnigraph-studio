//! Writing `omnigraph-studio://` links (spec 053, Links): what Copy Link puts on the clipboard
//! and what the workspace snapshot names a tab by (spec 055). `studio::deep_link` reads them.

use graph_store::graph_list::{Address, At};
use studio_actions::{Link, Thing};
use url::Url;

/// The links' scheme.
pub const SCHEME: &str = "omnigraph-studio";

/// The parameter of a `type` link that holds what its tab shows: the view, as JSON (spec 055,
/// Tab state).
pub const SHOWS: &str = "shows";

/// Where a link points: a graph, by its address, and optionally a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub address: Address,
    pub branch: Option<String>,
}

/// The link that opens `target` again, at what `link` names when there is one: what Copy Link
/// puts on the clipboard, as `studio::deep_link::parse` reads it. It carries no token: the reader's Studio reaches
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
                shows,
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
                // A tab of a type's rows: what it shows of them, as a saved view is written.
                if let Some(shows) = shows
                    && let Ok(json) = serde_json::to_string(shows)
                {
                    query.append_pair(SHOWS, &json);
                }
            }
        }
        if let Some(branch) = &target.branch {
            query.append_pair("branch", branch);
        }
    }
    url.to_string()
}
