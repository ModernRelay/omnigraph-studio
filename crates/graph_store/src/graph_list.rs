//! Studio's list of graphs (spec 053): `graphs.json` in its data directory, one entry per graph.
//!
//! An entry's [`Address`] identifies the graph: a managed cluster's by the cluster's identity
//! (its control plane's route, organization, cluster id and incarnation) and the graph id, any
//! other by the server's URL and the graph id. Addresses are compared in one canonical form
//! ([`omnigraph_config::canonical_url`]), and the address is the key of everything Studio saves of
//! a graph ([`Address::key`]). An entry is a copy of what a source offered, with the source it
//! came from ([`Origin`]): a source that changes marks it ([`Drift`]) and never changes it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::control_plane::ClusterIdentity;

/// The list's file name in Studio's data directory.
pub const FILE: &str = "graphs.json";

/// The `version` this Studio reads and writes.
pub const VERSION: u32 = 1;

/// A control plane's route or a server's URL in the one form addresses are compared in
/// ([`omnigraph_config::canonical_url`]): `None` when it is not an absolute URL with a host.
pub fn canonical(url: &str) -> Option<String> {
    omnigraph_config::canonical_url(url.trim())
}

/// What the person typed as a server's or a control plane's address, as the canonical URLs
/// ([`canonical`]) to try in order: a URL as typed, or a host with a dot or a port with a scheme
/// given. Elsewhere HTTPS; on this computer (`localhost`, a loopback address) HTTP first, as an
/// anonymous local server answers, then HTTPS, as one behind a local TLS front does. Empty for
/// anything else, a word or a phrase, so typing a graph's name is never taken for an address.
pub fn typed_addresses(text: &str) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return Vec::new();
    }
    if text.contains("://") {
        return canonical(text).into_iter().collect();
    }
    if !text.contains('.') && !text.contains(':') {
        return Vec::new();
    }
    // The host, read as a URL would read it, decides the schemes.
    let Some(local) = url::Url::parse(&format!("http://{text}"))
        .ok()
        .and_then(|parsed| Some(address::is_loopback_host(&parsed.host()?)))
    else {
        return Vec::new();
    };
    let schemes: &[&str] = if local {
        &["http", "https"]
    } else {
        &["https"]
    };
    schemes
        .iter()
        .filter_map(|scheme| canonical(&format!("{scheme}://{text}")))
        .collect()
}

/// The order every list of graphs takes, the Open dialog's and the window's graph menu alike:
/// by place (a server's or cluster's name), then by graph (its label, else its id), ignoring
/// case.
pub fn order_key(place: &str, graph: &str) -> (String, String) {
    (place.to_lowercase(), graph.to_lowercase())
}

/// The name Studio shows for a server at `url`: its host and port.
pub fn server_name(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| {
            let host = parsed.host_str()?.to_owned();
            Some(match parsed.port() {
                Some(port) => format!("{host}:{port}"),
                None => host,
            })
        })
        .unwrap_or_else(|| url.to_owned())
}

/// Where a graph is: a server, by its URL, or a managed cluster, by what its control plane names
/// it. Serialized as the address's one key beside `graph` (`{"server": …}` or `{"cluster": …}`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum At {
    Server(String),
    Cluster(ClusterIdentity),
}

impl At {
    /// The server at `url`, in canonical form; `None` when `url` is no server's address.
    pub fn server(url: &str) -> Option<Self> {
        canonical(url).map(Self::Server)
    }

    /// The cluster `cluster` names, its route in canonical form; `None` when the route is no
    /// control plane's address.
    pub fn cluster(cluster: &ClusterIdentity) -> Option<Self> {
        Some(Self::Cluster(ClusterIdentity {
            route: canonical(&cluster.route)?,
            ..cluster.clone()
        }))
    }

    /// The first part of the key of a graph here ([`Address::key`]): `server:<url>` or
    /// `cluster:<route host>/<organization>/<cluster_id>@<incarnation>`.
    pub fn key(&self) -> String {
        match self {
            Self::Server(url) => format!("server:{url}"),
            Self::Cluster(cluster) => format!(
                "cluster:{}/{}/{}@{}",
                route_host(&cluster.route),
                cluster.organization,
                cluster.cluster_id,
                cluster.incarnation
            ),
        }
    }

    /// The control plane's route of a cluster.
    pub fn route(&self) -> Option<&str> {
        match self {
            Self::Server(_) => None,
            Self::Cluster(cluster) => Some(&cluster.route),
        }
    }
}

/// One graph's address: where it is and its id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Address {
    #[serde(flatten)]
    pub at: At,
    pub graph: String,
}

impl Address {
    pub fn new(at: At, graph: impl Into<String>) -> Self {
        Self {
            at,
            graph: graph.into(),
        }
    }

    /// The graph `graph` on the server at `url`; `None` when `url` is no server's address.
    pub fn server(url: &str, graph: impl Into<String>) -> Option<Self> {
        Some(Self::new(At::server(url)?, graph))
    }

    /// Where the graph lives, in words to copy: its server's URL or its cluster's place, and its
    /// id. An address is canonical, so it holds no credential, query or fragment
    /// ([`canonical`]): safe to paste anywhere.
    pub fn copy_text(&self) -> String {
        match &self.at {
            At::Server(url) => format!("{url} (graph {})", self.graph),
            At::Cluster(cluster) => format!(
                "{} · {}/{} (graph {})",
                cluster.route, cluster.organization, cluster.cluster_id, self.graph
            ),
        }
    }

    /// The key everything Studio saves of the graph is filed under: its `graphs` settings, tabs,
    /// drafts, saved queries' folder and agent conversations.
    /// `cluster:<route host>/<organization>/<cluster_id>@<incarnation>/<graph>` or
    /// `server:<url>/<graph>`.
    pub fn key(&self) -> String {
        studio_settings::overrides_key(&self.at.key(), &self.graph)
    }
}

/// The host of a control plane's route, as a cluster's key names it.
fn route_host(route: &str) -> String {
    url::Url::parse(route)
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_else(|| route.to_owned())
}

/// Where an entry came from, used only to notice a change at that source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum Origin {
    /// A target of the operator file, by its name, in the file at `file`.
    Config { key: String, file: PathBuf },
    /// A cluster a control plane listed.
    ControlPlane,
    /// A link that named it.
    Link,
    /// Added by its address, or by the first run.
    Manual,
}

/// One graph in the list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub address: Address,
    /// A managed graph's last known data address, so a start reopens it without the network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// The person's name for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// A managed graph's cluster's name, as its control plane last gave it: what Studio calls the
    /// cluster everywhere, kept so a start names it without the network, and taken again
    /// whenever the control plane answers for the cluster.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_name: Option<String>,
    /// A managed graph's organization's name, as its control plane last gave it, kept and taken
    /// again as [`Self::cluster_name`] is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization_name: Option<String>,
    pub origin: Origin,
    /// The change at its source the person chose to keep the entry over ([`Drift::kept`]): the
    /// mark stays away until the source changes again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<String>,
}

impl Entry {
    pub fn new(address: Address, origin: Origin) -> Self {
        Self {
            address,
            endpoint: None,
            label: None,
            cluster_name: None,
            organization_name: None,
            origin,
            kept: None,
        }
    }
}

/// What a source found changed for an entry it offered (spec 053, When a source changes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Drift {
    /// The operator file's target is at another address now.
    Moved(Address),
    /// The operator file has no such target any more.
    Gone,
    /// The control plane lists the cluster with another incarnation: it was deleted and made
    /// again.
    Remade { incarnation: String },
}

impl Drift {
    /// What Keep remembers of this change, so the mark returns only when the source changes
    /// again.
    pub fn kept(&self) -> String {
        match self {
            Self::Moved(address) => format!("moved:{}", address.key()),
            Self::Gone => "gone".into(),
            Self::Remade { incarnation } => format!("remade:{incarnation}"),
        }
    }

    /// What the entry says.
    pub fn says(&self) -> String {
        match self {
            Self::Moved(address) => match &address.at {
                At::Server(url) => format!("Changed in the operator file: now {url}."),
                At::Cluster(cluster) => format!(
                    "Changed in the operator file: now cluster {} ({}).",
                    cluster.cluster_id, cluster.incarnation
                ),
            },
            Self::Gone => "No longer in the operator file.".into(),
            Self::Remade { .. } => crate::control_token::REMADE.into(),
        }
    }

    /// Whether the person may keep the entry as it is: a cluster made again is another cluster,
    /// which the entry cannot reach.
    pub fn keeps(&self) -> bool {
        !matches!(self, Self::Remade { .. })
    }
}

/// `graphs.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphList {
    pub version: u32,
    #[serde(default)]
    pub graphs: Vec<Entry>,
}

impl GraphList {
    pub fn new() -> Self {
        Self {
            version: VERSION,
            graphs: Vec::new(),
        }
    }

    /// The list at `path`: `Ok(None)` when there is no file, and why it cannot be read when it
    /// is not one this Studio reads.
    pub fn load(path: &Path) -> Result<Option<Self>, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("{} could not be read: {error}", path.display())),
        };
        Self::parse(&text).map(Some)
    }

    /// The list `text` holds, or why it is not one this Studio reads.
    pub fn parse(text: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Versioned {
            version: u32,
        }
        let version = serde_json::from_str::<Versioned>(text)
            .map_err(|error| format!("{FILE} is not a list of graphs: {error}"))?
            .version;
        if version != VERSION {
            return Err(format!(
                "{FILE} is version {version}; this Studio reads version {VERSION}."
            ));
        }
        let mut list: Self = serde_json::from_str(text)
            .map_err(|error| format!("{FILE} is not a list of graphs: {error}"))?;
        // Two entries never share an address: the first stands.
        let mut seen = std::collections::HashSet::new();
        list.graphs
            .retain(|entry| seen.insert(entry.address.clone()));
        Ok(list)
    }

    /// The list as written to its file.
    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).expect("a list of graphs serializes")
    }

    pub fn find(&self, address: &Address) -> Option<&Entry> {
        self.graphs.iter().find(|entry| entry.address == *address)
    }

    pub fn contains(&self, address: &Address) -> bool {
        self.find(address).is_some()
    }

    /// Adds `entry`, unless its address is listed: then the entry listed stands. Whether it was
    /// added.
    pub fn add(&mut self, entry: Entry) -> bool {
        if self.contains(&entry.address) {
            return false;
        }
        self.graphs.push(entry);
        true
    }

    /// Removes the entry at `address`, and gives it back.
    pub fn remove(&mut self, address: &Address) -> Option<Entry> {
        let at = self
            .graphs
            .iter()
            .position(|entry| entry.address == *address)?;
        Some(self.graphs.remove(at))
    }

    pub fn entry_mut(&mut self, address: &Address) -> Option<&mut Entry> {
        self.graphs
            .iter_mut()
            .find(|entry| entry.address == *address)
    }
}

/// Where the list is kept: `graphs.json` in Studio's data directory.
pub fn path() -> PathBuf {
    studio_settings::data_dir().join(FILE)
}

#[cfg(test)]
mod tests {
    /// The address a person copies holds the server and the graph and nothing that signs in.
    #[test]
    fn a_copied_address_holds_no_credential() {
        use super::{Address, At, ClusterIdentity};
        let server = Address::server("https://user:secret@h.test:8443/?token=abc#frag", "notes");
        let text = server.map(|a| a.copy_text()).unwrap_or_default();
        for secret in ["secret", "user", "abc", "frag"] {
            assert!(!text.contains(secret), "{text}");
        }
        assert!(text.contains("h.test") && text.contains("notes"), "{text}");
        let cluster = At::cluster(&ClusterIdentity {
            route: "https://user:secret@platform.test/v1/?k=abc".into(),
            organization: "acme".into(),
            cluster_id: "c1".into(),
            incarnation: "i1".into(),
        })
        .map(|at| Address::new(at, "notes").copy_text())
        .unwrap_or_default();
        for secret in ["secret", "abc"] {
            assert!(!cluster.contains(secret), "{cluster}");
        }
        assert!(cluster.contains("acme/c1"), "{cluster}");
    }

    /// An address is typed with or without its scheme; this computer's are reached over HTTP,
    /// every other over HTTPS, and a word is never one.
    #[test]
    fn a_typed_address_gets_its_schemes() {
        use super::typed_addresses;
        assert_eq!(
            typed_addresses("127.0.0.1:8787"),
            ["http://127.0.0.1:8787", "https://127.0.0.1:8787"]
        );
        assert_eq!(
            typed_addresses(" localhost:8443 "),
            ["http://localhost:8443", "https://localhost:8443"]
        );
        assert_eq!(
            typed_addresses("graphs.example.com"),
            ["https://graphs.example.com"]
        );
        assert_eq!(
            typed_addresses("http://graphs.example.com:9000"),
            ["http://graphs.example.com:9000"]
        );
        assert!(typed_addresses("notes").is_empty());
        assert!(typed_addresses("knowledge graph").is_empty());
        assert!(typed_addresses("").is_empty());
    }

    use super::*;

    fn cluster() -> ClusterIdentity {
        ClusterIdentity {
            route: "https://Platform.omnigraph.dev/".into(),
            organization: "org_1".into(),
            cluster_id: "cl-1".into(),
            incarnation: "inc-1".into(),
        }
    }

    /// Two spellings of one control plane or server are one address, and the key is the
    /// spec's.
    #[test]
    fn addresses_are_compared_in_one_canonical_form() {
        let a = Address::server("HTTP://127.0.0.1:8787/", "dev").unwrap();
        let b = Address::server("http://127.0.0.1:8787", "dev").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.key(), "server:http://127.0.0.1:8787/dev");
        assert_eq!(
            Address::server("https://graphs.example.com:443/og/", "g")
                .unwrap()
                .key(),
            "server:https://graphs.example.com/og/g"
        );
        let managed = Address::new(At::cluster(&cluster()).unwrap(), "knowledge");
        let same = Address::new(
            At::cluster(&ClusterIdentity {
                route: "https://platform.omnigraph.dev".into(),
                ..cluster()
            })
            .unwrap(),
            "knowledge",
        );
        assert_eq!(managed, same);
        assert_eq!(
            managed.key(),
            "cluster:platform.omnigraph.dev/org_1/cl-1@inc-1/knowledge"
        );
        assert!(Address::server("not a url", "g").is_none());
    }

    /// The file is the spec's shape, reads back, keeps the first of two entries at one address,
    /// and a version this Studio does not read is refused, not taken as empty.
    #[test]
    fn the_list_reads_back_and_refuses_another_version() {
        let mut list = GraphList::new();
        let managed = Address::new(At::cluster(&cluster()).unwrap(), "knowledge");
        let mut entry = Entry::new(managed.clone(), Origin::ControlPlane);
        entry.endpoint = Some("https://cl-1.graph.omnigraph.dev".into());
        entry.label = Some("Knowledge (prod)".into());
        assert!(list.add(entry));
        let local = Address::server("http://127.0.0.1:8787", "dev").unwrap();
        assert!(list.add(Entry::new(
            local.clone(),
            Origin::Config {
                key: "local".into(),
                file: "/home/a/.omnigraph/config.yaml".into(),
            },
        )));
        assert!(!list.add(Entry::new(local.clone(), Origin::Manual)));
        let text = list.to_text();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            value["graphs"][0]["address"],
            serde_json::json!({
                "cluster": {"route": "https://platform.omnigraph.dev", "organization": "org_1",
                            "cluster_id": "cl-1", "incarnation": "inc-1"},
                "graph": "knowledge"
            })
        );
        assert_eq!(
            value["graphs"][1]["address"],
            serde_json::json!({"server": "http://127.0.0.1:8787", "graph": "dev"})
        );
        assert_eq!(
            value["graphs"][1]["origin"],
            serde_json::json!({"source": "config", "key": "local",
                               "file": "/home/a/.omnigraph/config.yaml"})
        );
        assert_eq!(GraphList::parse(&text).unwrap(), list);
        let doubled = text.replace(
            "\"graphs\": [",
            "\"graphs\": [{\"address\": {\"server\": \"http://127.0.0.1:8787\", \"graph\": \
             \"dev\"}, \"origin\": {\"source\": \"manual\"}},",
        );
        let read = GraphList::parse(&doubled).unwrap();
        assert_eq!(read.graphs.len(), 2);
        assert_eq!(read.find(&local).unwrap().origin, Origin::Manual);
        assert!(
            GraphList::parse(r#"{"version": 2, "graphs": []}"#)
                .unwrap_err()
                .contains("version 2")
        );
        assert_eq!(list.remove(&local).unwrap().address, local);
        assert!(!list.contains(&local));
    }
}
