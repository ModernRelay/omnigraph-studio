//! `omnigraph-studio://` links (spec 002): a link opens a graph, a node, or a query tab with its
//! text filled in. A link only shows; it never runs a query, writes, adds a server, or carries a
//! token. The server it names must already be one Studio knows.
//!
//! - `omnigraph-studio://graph?server=<url>&graph=<id>[&branch=<name>]`
//! - `omnigraph-studio://node?server=<url>&graph=<id>&type=<Type>&id=<key>[&view=<view>][&at=<commit>][&branch=<name>]`
//! - `omnigraph-studio://type?server=<url>&graph=<id>&type=<Type>[&at=<commit>][&branch=<name>]`
//! - `omnigraph-studio://schema?server=<url>&graph=<id>[&view=<view>][&branch=<name>]`
//! - `omnigraph-studio://review?server=<url>&graph=<id>&name=<branch>[&view=<view>][&branch=<name>]`
//!   opens a branch's review, or with `view=history` its commits; `branch` stays the one the
//!   window reads.
//! - `omnigraph-studio://commit?server=<url>&graph=<id>&id=<commit>[&branch=<name>]`
//!
//!   Every thing that can be a tab has such a link ([`link_to`], from [`studio_actions::Link`]).
//! - `omnigraph-studio://query?server=<url>&graph=<id>&text=<gq>[&branch=<name>]`
//! - `omnigraph-studio://open?target=<name>&binding=sha256:<hex>&home=sha256:<hex>[&graph=<id>]`
//!   is what `omnigraph studio --target NAME` sends (Omnigraph 0.15.0, `protocols.studio` 1;
//!   ModernRelay/omnigraph#1137): a CLI server target by name, with digests of what it resolves
//!   to and of the operator file it was read from, which Studio checks against its own `target
//!   inspect` before it opens the target's server. The CLI asks the platform to open it: `open
//!   -b com.modernrelay.omnigraph-studio` on macOS, the `x-scheme-handler/omnigraph-studio`
//!   desktop entry's `Exec` on Linux, and the `omnigraph-studio` URL protocol on Windows; on
//!   Linux and Windows the link reaches Studio as its argument ([`links_in_args`]).
//! - `omnigraph-studio://open-cluster?api=<control plane>&organization=<org>&cluster=<id>&incarnation=<id>[&graph=<id>]`
//!   opens a managed cluster as its control plane names it, with no target name, so no CLI
//!   target need name the cluster here (spec 021, Reopening a cluster). The control plane must
//!   be one Studio holds and is signed in to. Earlier Studio releases refuse this route.
//!   The earlier managed `open?api=…&cluster=…` form uses the same receiver in this release.
//! - `omnigraph-studio://connect?code=<code>` was reserved for that launcher before it existed,
//!   and is still refused with a note.

use studio_actions::{Link, Thing, ViewKind};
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

/// The longest query text a link may fill in; a longer one is refused rather than cut.
pub const QUERY_TEXT_MAX: usize = 64 * 1024;

/// The longest link read at all: the longest query text, each of its bytes percent-encoded as
/// three, and room for the rest. A longer one is refused before it is parsed, whose cost grows
/// with it.
const LINK_MAX: usize = QUERY_TEXT_MAX * 3 + 4 * 1024;

/// Where a link points: a server Studio knows, a graph on it, and optionally a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub server: String,
    pub graph: String,
    pub branch: Option<String>,
}

/// What `omnigraph studio` sends: a CLI target by name, the digests the CLI reports for it
/// (`target inspect NAME --json`: `binding`, of what the target resolves to; `home`, of the
/// operator file), and the graph asked for, when one was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliLink {
    pub target: String,
    pub binding: String,
    pub home: String,
    pub graph: Option<String>,
}

/// What `omnigraph studio` sends for a managed target: the cluster as its control plane names
/// it, and the graph asked for, else the target's default graph, when there is either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterLink {
    pub cluster: graph_store::ClusterIdentity,
    pub graph: Option<String>,
}

/// The longest id a cluster link names (an organization's, a cluster's, an incarnation's), as
/// the CLI bounds an organization's.
const ID_MAX: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeepLink {
    Graph(Target),
    /// A thing, in a view and held at a commit or not: what a tab of it shows.
    Thing {
        target: Target,
        thing: studio_actions::Thing,
        view: Option<studio_actions::ViewKind>,
        at_commit: Option<String>,
    },
    Query {
        target: Target,
        text: String,
    },
    /// A link from `omnigraph studio`, opened once its digests match this computer's.
    Open(CliLink),
    /// A link from `omnigraph studio` for a managed target: a cluster by what its control plane
    /// names it, opened once that control plane answers for it.
    OpenCluster(ClusterLink),
    /// The launcher's first shape, from before it existed; refused with a note.
    Connect,
}

impl DeepLink {
    pub fn target(&self) -> Option<&Target> {
        match self {
            DeepLink::Graph(target)
            | DeepLink::Thing { target, .. }
            | DeepLink::Query { target, .. } => Some(target),
            DeepLink::Open(_) | DeepLink::OpenCluster(_) | DeepLink::Connect => None,
        }
    }
}

/// Whether an `open` link's digests are what the CLI here reports for its target (`binding`
/// and `home`, from `target inspect`); when not, which differs, and what that means.
pub fn verify(link: &CliLink, binding: &str, home: &str) -> Result<(), String> {
    if link.binding != binding {
        return Err(format!(
            "The link's target {} is not this computer's: its binding digest differs, so the \
             name resolves to another server or credential here. Make the link again with \
             `omnigraph studio --target {0}` on this computer.",
            link.target
        ));
    }
    if link.home != home {
        return Err(format!(
            "The link was made from another operator file than this computer's CLI reads: its home \
             digest differs. Make the link again with `omnigraph studio --target {}` here.",
            link.target
        ));
    }
    Ok(())
}

/// The link that opens `target` again, at what `link` names when there is one: what Copy Link
/// puts on the clipboard, as [`parse`] reads it. It carries no token, so it opens only in a
/// Studio that knows the server.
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
        query
            .append_pair("server", &target.server)
            .append_pair("graph", &target.graph);
        match link {
            None => {}
            Some(Link::Query { text }) => {
                query.append_pair("text", text);
            }
            Some(Link::Thing {
                thing,
                view,
                at_commit,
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
            "The link is longer than {} KB; open its query from a file instead.",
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
    if route == "open-cluster" && get("target").is_some() {
        return Err("A managed cluster link cannot name a CLI target.".into());
    }
    if route == "open-cluster"
        || (route == "open" && get("target").is_none() && get("cluster").is_some())
    {
        // An id goes into a request's path or a header: letters, digits, `_` and `-` only.
        let id = |key: &str| -> Result<String, String> {
            let value = need(key)?;
            let plain = value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            if !plain || value.len() > ID_MAX {
                return Err(format!("The link's {key} is not an id."));
            }
            Ok(value)
        };
        let api = need("api")?;
        let at = Url::parse(&api).ok().filter(|at| {
            matches!(at.scheme(), "https" | "http")
                && at.host_str().is_some()
                && at.username().is_empty()
                && at.password().is_none()
                && at.query().is_none()
                && at.fragment().is_none()
        });
        if at.is_none() {
            return Err("The link's api is not a control plane's address.".into());
        }
        return Ok(DeepLink::OpenCluster(ClusterLink {
            cluster: graph_store::ClusterIdentity {
                route: api,
                organization: id("organization")?,
                cluster_id: id("cluster")?,
                incarnation: id("incarnation")?,
            },
            graph: get("graph"),
        }));
    }
    if route == "open" {
        let digest = |key: &str| -> Result<String, String> {
            let value = need(key)?;
            let hex = value.strip_prefix("sha256:").unwrap_or_default();
            if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("The link's {key} is not a sha256 digest."));
            }
            Ok(value)
        };
        return Ok(DeepLink::Open(CliLink {
            target: need("target")?,
            binding: digest("binding")?,
            home: digest("home")?,
            graph: get("graph"),
        }));
    }
    let target = || -> Result<Target, String> {
        Ok(Target {
            server: need("server")?,
            graph: need("graph")?,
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
            Ok(DeepLink::Thing {
                target: target()?,
                thing,
                view,
                at_commit: get("at"),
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
        other => Err(format!("Studio cannot open “{other}” links.")),
    }
}

#[cfg(test)]
mod tests {
    /// A link given as an argument, as Linux's desktop entry and Windows' URL protocol start
    /// Studio with it, is read whatever the scheme's case; any other argument is not a link.
    #[test]
    fn a_link_is_read_from_the_arguments_studio_starts_with() {
        let args = [
            "omnigraph-studio://open?target=dev&binding=sha256:00&home=sha256:11",
            "--verbose",
            "OMNIGRAPH-STUDIO://graph?server=http://127.0.0.1:8787&graph=knowledge",
            "https://example.com",
            "omnigraph-studio",
        ]
        .map(std::ffi::OsString::from);
        assert_eq!(
            super::links_in_args(args),
            [
                "omnigraph-studio://open?target=dev&binding=sha256:00&home=sha256:11",
                "OMNIGRAPH-STUDIO://graph?server=http://127.0.0.1:8787&graph=knowledge",
            ]
        );
    }
    use super::*;

    fn target() -> Target {
        Target {
            server: "http://127.0.0.1:8787".into(),
            graph: "knowledge".into(),
            branch: None,
        }
    }

    /// A copied link opens what it was copied from: the graph and branch, and the node, with
    /// what a query string must escape escaped.
    #[test]
    fn a_copied_link_opens_what_it_was_copied_from() {
        let at = Target {
            server: "https://graphs.example.com:8443/omnigraph".into(),
            graph: "knowledge".into(),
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
                    at_commit: None
                })
            )),
            Ok(DeepLink::Thing {
                target: at.clone(),
                thing: node,
                view: None,
                at_commit: None,
            })
        );
        let on_main = Target { branch: None, ..at };
        assert!(!link_to(&on_main, None).contains("branch"));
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

    /// `omnigraph studio`'s link names a target and its two digests, and a graph when asked;
    /// a digest that is not one, or a part missing, is refused with the reason.
    #[test]
    fn an_open_link_names_a_target_and_its_digests() {
        let hex = "a".repeat(64);
        assert_eq!(
            parse(&format!(
                "omnigraph-studio://open?target=law&binding=sha256:{hex}&home=sha256:{hex}&graph=law"
            )),
            Ok(DeepLink::Open(CliLink {
                target: "law".into(),
                binding: format!("sha256:{hex}"),
                home: format!("sha256:{hex}"),
                graph: Some("law".into()),
            }))
        );
        assert!(matches!(
            parse(&format!(
                "omnigraph-studio://open?target=law&binding=sha256:{hex}&home=sha256:{hex}"
            )),
            Ok(DeepLink::Open(CliLink { graph: None, .. }))
        ));
        assert_eq!(
            parse(&format!(
                "omnigraph-studio://open?target=law&binding=sha256:{hex}"
            )),
            Err("The link has no home.".into())
        );
        assert_eq!(
            parse(&format!(
                "omnigraph-studio://open?binding=sha256:{hex}&home=sha256:{hex}"
            )),
            Err("The link has no target.".into())
        );
        assert_eq!(
            parse(&format!(
                "omnigraph-studio://open?target=law&binding=md5:abc&home=sha256:{hex}"
            )),
            Err("The link's binding is not a sha256 digest.".into())
        );
    }

    /// `omnigraph studio`'s link for a managed target names the cluster as its control plane
    /// does, and no target; a part missing, or one that is no id or no address, is refused with
    /// the reason. A link that names a target is the CLI target's, whatever else it names.
    #[test]
    fn an_open_link_names_a_managed_cluster() {
        let link = "omnigraph-studio://open-cluster?api=https://platform.omnigraph.dev\
                    &organization=org_01M1&cluster=01M5C&incarnation=01M5I";
        let cluster = graph_store::ClusterIdentity {
            route: "https://platform.omnigraph.dev".into(),
            organization: "org_01M1".into(),
            cluster_id: "01M5C".into(),
            incarnation: "01M5I".into(),
        };
        assert_eq!(
            parse(link),
            Ok(DeepLink::OpenCluster(ClusterLink {
                cluster: cluster.clone(),
                graph: None,
            }))
        );
        assert_eq!(
            parse(&format!("{link}&graph=knowledge")),
            Ok(DeepLink::OpenCluster(ClusterLink {
                cluster,
                graph: Some("knowledge".into()),
            }))
        );
        // As the CLI writes it, the address percent-encoded, with the control plane's path.
        assert_eq!(
            parse(
                "omnigraph-studio://open-cluster?api=https:%2F%2Fcontrol.example.com%2Fprefix\
                 &organization=org_work&cluster=01CLUSTER&incarnation=01INCARNATION&graph=knowledge"
            ),
            Ok(DeepLink::OpenCluster(ClusterLink {
                cluster: graph_store::ClusterIdentity {
                    route: "https://control.example.com/prefix".into(),
                    organization: "org_work".into(),
                    cluster_id: "01CLUSTER".into(),
                    incarnation: "01INCARNATION".into(),
                },
                graph: Some("knowledge".into()),
            }))
        );
        assert_eq!(
            parse(
                "omnigraph-studio://open-cluster?api=https://c.test&organization=org_1&cluster=01C"
            ),
            Err("The link has no incarnation.".into())
        );
        assert_eq!(
            parse("omnigraph-studio://open-cluster?organization=org_1&cluster=01C&incarnation=01I"),
            Err("The link has no api.".into())
        );
        // An id that could add to a path or a header is no id.
        for (organization, cluster) in [("org_1%0D%0Ax:1", "01C"), ("org_1", "01C%2F..%2Fx")] {
            let refused = parse(&format!(
                "omnigraph-studio://open-cluster?api=https://c.test&organization={organization}\
                 &cluster={cluster}&incarnation=01I"
            ))
            .unwrap_err();
            assert!(refused.ends_with("is not an id."), "{refused}");
        }
        for api in [
            "ftp://c.test",
            "https://user:pw@c.test",
            "https://c.test/?x=1",
            "c.test",
        ] {
            assert_eq!(
                parse(&format!(
                    "omnigraph-studio://open-cluster?api={api}&organization=org_1&cluster=01C&incarnation=01I"
                )),
                Err("The link's api is not a control plane's address.".into()),
                "{api}"
            );
        }
        // A managed route always requires its full identity and cannot dispatch to a CLI target.
        assert_eq!(
            parse(
                "omnigraph-studio://open-cluster?api=https://c.test&organization=org_1&incarnation=01I"
            ),
            Err("The link has no cluster.".into())
        );
        assert_eq!(
            parse(&format!("{link}&target=law")),
            Err("A managed cluster link cannot name a CLI target.".into())
        );

        // Saved links in the earlier form dispatch to the same corrected receiver.
        let legacy = link.replace("://open-cluster?", "://open?");
        assert_eq!(parse(&legacy), parse(link));
        // The original server route still validates the named target's digests.
        assert_eq!(
            parse(&format!("{legacy}&target=law")),
            Err("The link has no binding.".into())
        );
    }

    /// A link's digests must both be the CLI's; the refusal names the one that differs.
    #[test]
    fn an_open_link_is_verified_against_the_cli_digests() {
        let link = CliLink {
            target: "law".into(),
            binding: "sha256:b".into(),
            home: "sha256:h".into(),
            graph: None,
        };
        assert_eq!(verify(&link, "sha256:b", "sha256:h"), Ok(()));
        assert!(
            verify(&link, "sha256:x", "sha256:h")
                .unwrap_err()
                .contains("binding digest differs")
        );
        assert!(
            verify(&link, "sha256:b", "sha256:x")
                .unwrap_err()
                .contains("home digest differs")
        );
    }

    #[test]
    fn a_link_missing_a_part_or_of_another_kind_is_refused_with_the_reason() {
        assert_eq!(
            parse("omnigraph-studio://graph?server=http://x"),
            Err("The link has no graph.".into())
        );
        assert_eq!(
            parse("omnigraph-studio://node?server=http://x&graph=g&type=Person"),
            Err("The link has no id.".into())
        );
        assert_eq!(
            parse("https://example.com/graph"),
            Err("Studio opens omnigraph-studio:// links only.".into())
        );
        assert_eq!(
            parse("omnigraph-studio://run?server=http://x&graph=g"),
            Err("Studio cannot open “run” links.".into())
        );
        let long = format!(
            "omnigraph-studio://query?server=http://x&graph=g&text={}",
            "a".repeat(QUERY_TEXT_MAX + 1)
        );
        assert!(parse(&long).unwrap_err().contains("longer than"));
        // The longest text, every byte encoded, still reads; a link past that is refused unread.
        let encoded = format!(
            "omnigraph-studio://query?server=http://x&graph=g&text={}",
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
