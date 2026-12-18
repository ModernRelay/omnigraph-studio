//! The operator file as a source of graphs (spec 053, Sources): the Omnigraph CLI's
//! `~/.omnigraph/config.yaml`, or `config.yaml` under `OMNIGRAPH_HOME`, read with
//! `omnigraph-config`, the one reader the CLI uses too. Studio never writes it and never runs the
//! CLI. It offers each `server` target, and each `managed` target with an `endpoint`, under the
//! target's address; a `direct` target is not offered (constitution I: Studio reaches graphs only
//! over HTTP). A version this reader does not read is shown, not offered.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use omnigraph_config::{ConfigError, Destination, OperatorConfig, Target};

use crate::control_plane::ClusterIdentity;
use crate::graph_list::{Address, At, Drift, Entry, Origin};

/// What the CLI command that does the same as adding a server target says (constitution VI).
pub const TARGET_ADD: &str = "omnigraph target add";

/// The operator file this user's CLI reads by default.
pub fn default_path() -> Option<PathBuf> {
    omnigraph_config::default_path()
}

/// What reading the operator file found.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Read {
    /// Not read yet, or there is no operator file.
    #[default]
    Missing,
    /// Read: the configuration, and the fields this reader ignored.
    Read {
        config: Box<OperatorConfig>,
        unknown_fields: Vec<String>,
    },
    /// A `version` this reader does not read: shown, not offered (spec 053).
    Refused { found: u64 },
    /// Not an operator file this reader can read, in the reader's words.
    Invalid(String),
}

impl Read {
    /// What the source says in place of its targets, when it offers none for a reason.
    pub fn says(&self) -> Option<String> {
        match self {
            Self::Missing | Self::Read { .. } => None,
            Self::Refused { found } => Some(format!(
                "This operator file is version {found}; this Studio reads version {}. Update \
                 Studio to add its targets.",
                omnigraph_config::VERSION
            )),
            Self::Invalid(why) => Some(format!("Studio cannot read the operator file: {why}")),
        }
    }

    fn config(&self) -> Option<&OperatorConfig> {
        match self {
            Self::Read { config, .. } => Some(config),
            _ => None,
        }
    }
}

/// What `text`, an operator file in the directory `base_dir`, reads as.
pub fn read_text(text: &str, base_dir: &Path) -> Read {
    match omnigraph_config::read(text, base_dir) {
        Ok(reading) => Read::Read {
            config: Box::new(reading.config),
            unknown_fields: reading.unknown_fields,
        },
        Err(ConfigError::UnsupportedVersion { found }) => Read::Refused { found },
        Err(error) => Read::Invalid(error.to_string()),
    }
}

/// Reads the operator file at `path`, off the main thread: at most the reader's cap
/// ([`omnigraph_config::MAX_CONFIG_BYTES`]).
pub fn read(path: &Path) -> Read {
    match omnigraph_config::read_file(path) {
        Ok(None) => Read::Missing,
        Ok(Some(reading)) => Read::Read {
            config: Box::new(reading.config),
            unknown_fields: reading.unknown_fields,
        },
        Err(ConfigError::UnsupportedVersion { found }) => Read::Refused { found },
        Err(error) => Read::Invalid(error.to_string()),
    }
}

/// When the file last changed, as a change to it is noticed: its modification time and length.
pub type Stamp = Option<(SystemTime, u64)>;

pub fn stamp(path: &Path) -> Stamp {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// A `server` target the file offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerTarget {
    pub name: String,
    /// Its endpoint, in canonical form.
    pub endpoint: String,
    pub default_graph: Option<String>,
}

/// A `managed` target the file names, with its profile's control plane and organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedTarget {
    pub name: String,
    pub profile: String,
    /// The cluster, its route the profile's `api` in canonical form.
    pub cluster: ClusterIdentity,
    /// The cluster's data endpoint; none for a control-only registration, which is not offered.
    pub endpoint: Option<String>,
    pub default_graph: Option<String>,
}

/// The operator file as last read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OperatorFile {
    pub path: Option<PathBuf>,
    pub read: Read,
}

impl OperatorFile {
    /// The operator file at `path` holding `text`, as read.
    pub fn parse(path: PathBuf, text: &str) -> Self {
        let base = path.parent().map(Path::to_owned).unwrap_or_default();
        Self {
            read: read_text(text, &base),
            path: Some(path),
        }
    }

    /// The `server` targets, by name.
    pub fn servers(&self) -> Vec<ServerTarget> {
        let Some(config) = self.read.config() else {
            return Vec::new();
        };
        config
            .targets
            .keys()
            .filter_map(|name| match config.destination(name)? {
                Destination::Server { endpoint } => Some(ServerTarget {
                    name: name.clone(),
                    endpoint,
                    default_graph: config.targets[name].default_graph().map(str::to_owned),
                }),
                _ => None,
            })
            .collect()
    }

    /// The `managed` targets whose profile the file names, by name: with an `endpoint` they are
    /// offered, and either way their cluster marks the control plane's row for it.
    pub fn managed(&self) -> Vec<ManagedTarget> {
        let Some(config) = self.read.config() else {
            return Vec::new();
        };
        config
            .targets
            .iter()
            .filter_map(|(name, target)| {
                let Target::Managed { profile, .. } = target else {
                    return None;
                };
                let Destination::Cluster(cluster) = config.destination(name)? else {
                    return None;
                };
                Some(ManagedTarget {
                    name: name.clone(),
                    profile: profile.clone(),
                    cluster: ClusterIdentity {
                        route: cluster.api,
                        organization: cluster.organization_id,
                        cluster_id: cluster.cluster_id,
                        incarnation: cluster.cluster_incarnation,
                    },
                    endpoint: cluster.endpoint,
                    default_graph: target.default_graph().map(str::to_owned),
                })
            })
            .collect()
    }

    /// The control planes its profiles name, each once, in canonical form: what makes Studio
    /// hold a control plane (spec 053). Studio uses nothing else of a profile: it signs in itself.
    pub fn control_planes(&self) -> Vec<String> {
        let Some(config) = self.read.config() else {
            return Vec::new();
        };
        let mut routes: Vec<String> = Vec::new();
        for profile in config.profiles.values() {
            let route = omnigraph_config::canonical_url(&profile.api)
                .unwrap_or_else(|| profile.api.clone());
            if !routes.contains(&route) {
                routes.push(route);
            }
        }
        routes
    }

    /// Where the target `name` is now, for a graph on it: `None` when the file has no such
    /// target, or one Studio does not offer.
    pub fn at(&self, name: &str) -> Option<At> {
        match self.read.config()?.destination(name)? {
            Destination::Server { endpoint } => At::server(&endpoint),
            Destination::Cluster(cluster) => At::cluster(&ClusterIdentity {
                route: cluster.api,
                organization: cluster.organization_id,
                cluster_id: cluster.cluster_id,
                incarnation: cluster.cluster_incarnation,
            }),
            Destination::Direct { .. } => None,
        }
    }

    /// The origin of a graph added from the target `name`.
    pub fn origin(&self, name: &str) -> Option<Origin> {
        Some(Origin::Config {
            key: name.to_owned(),
            file: self.path.clone()?,
        })
    }

    /// The target offering `at`, by name: the first by name at a server address, or the managed
    /// target naming the cluster.
    pub fn target_at(&self, at: &At) -> Option<String> {
        let config = self.read.config()?;
        config
            .targets
            .keys()
            .find(|name| self.at(name).as_ref() == Some(at))
            .cloned()
    }

    /// The CLI target that reaches `entry`'s graph now: the target of this file it came from
    /// ([`Origin::Config`]), while this file, as read, still has that target at the entry's
    /// address. Nothing for an entry from anywhere else (an address typed in, the environment's
    /// server, a control plane), nor while the file cannot be read or has moved the target: the
    /// CLI would then reach another graph, or none. What an agent is told to pass the `omnigraph`
    /// CLI as `--target` (spec 056, "The agent knows it's in Studio").
    pub fn target_of<'a>(&self, entry: &'a Entry) -> Option<&'a str> {
        let Origin::Config { key, file } = &entry.origin else {
            return None;
        };
        (self.path.as_deref() == Some(file.as_path())
            && self.read.config().is_some()
            && self.at(key).as_ref() == Some(&entry.address.at))
        .then_some(key.as_str())
    }

    /// What changed at this source for `entry`, when it came from this file (spec 053, When a
    /// source changes): its target at another address, or gone. Nothing while the file cannot
    /// be read, which says nothing of its targets.
    pub fn drift(&self, entry: &Entry) -> Option<Drift> {
        let Origin::Config { key, file } = &entry.origin else {
            return None;
        };
        if self.path.as_deref() != Some(file.as_path()) || self.read.config().is_none() {
            return None;
        }
        let found = match self.at(key) {
            None => Drift::Gone,
            Some(at) if at == entry.address.at => return None,
            Some(at) => Drift::Moved(Address::new(at, entry.address.graph.clone())),
        };
        (entry.kept.as_deref() != Some(found.kept().as_str())).then_some(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "version: 1
profiles:
  work:
    api: HTTPS://Control.Acme.Example:443/v1/
    organization_id: org_1
    auth: {provider: omnigraph}
targets:
  local:
    kind: server
    endpoint: http://127.0.0.1:8787/
    auth: {provider: anonymous}
    default_graph: knowledge
  prod:
    kind: managed
    profile: work
    cluster_id: cl-1
    cluster_incarnation: inc-1
    endpoint: https://cl-1.data.example
  control:
    kind: managed
    profile: work
    cluster_id: cl-2
    cluster_incarnation: inc-2
  files:
    kind: direct
    scope: root
    uri: DIRECT
";

    /// The operator file holding `text` in a directory of its own; `DIRECT` in it is an
    /// absolute `file://` URI on this system, as a direct target names.
    fn file(text: &str) -> (tempfile::TempDir, OperatorFile) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        let direct = url::Url::from_directory_path(dir.path().join("graphs")).unwrap();
        let text = &text.replace("DIRECT", direct.as_str());
        std::fs::write(&path, text).unwrap();
        let read = read(&path);
        (
            dir,
            OperatorFile {
                path: Some(path),
                read,
            },
        )
    }

    /// Server targets and managed ones are offered at their addresses in canonical form; a
    /// direct target is not; a field the reader does not know still reads.
    #[test]
    fn targets_are_offered_at_their_addresses() {
        let (_dir, operator) = file(&FILE.replace(
            "    default_graph: knowledge\n",
            "    default_graph: knowledge\n    region: eu\n",
        ));
        let Read::Read { unknown_fields, .. } = &operator.read else {
            panic!("read: {:?}", operator.read);
        };
        assert_eq!(unknown_fields, &["targets.local.region"]);
        assert_eq!(
            operator.servers(),
            [ServerTarget {
                name: "local".into(),
                endpoint: "http://127.0.0.1:8787".into(),
                default_graph: Some("knowledge".into()),
            }]
        );
        let managed = operator.managed();
        assert_eq!(managed.len(), 2);
        assert_eq!(managed[1].name, "prod");
        assert_eq!(managed[1].cluster.route, "https://control.acme.example/v1");
        assert_eq!(managed[1].cluster.organization, "org_1");
        assert_eq!(managed[0].endpoint, None);
        assert_eq!(operator.at("files"), None);
        assert_eq!(
            operator.target_at(&At::server("http://127.0.0.1:8787").unwrap()),
            Some("local".into())
        );
        assert_eq!(
            operator.control_planes(),
            ["https://control.acme.example/v1"]
        );
    }

    /// A version the reader does not read is said, and offers nothing.
    #[test]
    fn another_version_is_shown_not_offered() {
        let (_dir, operator) = file(&FILE.replace("version: 1", "version: 2"));
        assert_eq!(operator.read, Read::Refused { found: 2 });
        assert_eq!(
            operator.read.says().unwrap(),
            "This operator file is version 2; this Studio reads version 1. Update Studio to add \
             its targets."
        );
        assert!(operator.servers().is_empty() && operator.managed().is_empty());
    }

    /// An entry from the file is marked when its target moves or goes, and Keep holds the mark
    /// back until the file changes again.
    #[test]
    fn an_entry_from_the_file_is_marked_when_its_target_changes() {
        let (_dir, operator) = file(FILE);
        let path = operator.path.clone().unwrap();
        let mut entry = Entry::new(
            Address::server("http://127.0.0.1:8787", "knowledge").unwrap(),
            Origin::Config {
                key: "local".into(),
                file: path.clone(),
            },
        );
        assert_eq!(operator.drift(&entry), None);
        let (_moved_dir, moved) = file(&FILE.replace("127.0.0.1:8787", "127.0.0.1:9797"));
        let moved = OperatorFile {
            path: Some(path.clone()),
            ..moved
        };
        let drift = moved.drift(&entry).unwrap();
        assert_eq!(
            drift.says(),
            "Changed in the operator file: now http://127.0.0.1:9797."
        );
        entry.kept = Some(drift.kept());
        assert_eq!(moved.drift(&entry), None);
        let (_gone_dir, gone) = file(&FILE.replace("  local:", "  elsewhere:"));
        let gone = OperatorFile {
            path: Some(path),
            ..gone
        };
        assert_eq!(gone.drift(&entry), Some(Drift::Gone));
        assert_eq!(
            gone.drift(&entry).unwrap().says(),
            "No longer in the operator file."
        );
    }

    /// The CLI target of an entry is the file's target it came from, only while the file still
    /// has it at the entry's address (kept or not); an entry added by its address has none.
    #[test]
    fn an_entry_from_the_file_names_its_cli_target_while_the_file_has_it_there() {
        let (_dir, operator) = file(FILE);
        let path = operator.path.clone().unwrap();
        let address = Address::server("http://127.0.0.1:8787", "knowledge").unwrap();
        let mut entry = Entry::new(
            address.clone(),
            Origin::Config {
                key: "local".into(),
                file: path.clone(),
            },
        );
        assert_eq!(operator.target_of(&entry), Some("local"));
        assert_eq!(
            operator.target_of(&Entry::new(address, Origin::Manual)),
            None,
            "an address typed in names no target"
        );
        let (_moved_dir, moved) = file(&FILE.replace("127.0.0.1:8787", "127.0.0.1:9797"));
        let moved = OperatorFile {
            path: Some(path.clone()),
            ..moved
        };
        entry.kept = moved.drift(&entry).map(|drift| drift.kept());
        assert_eq!(
            moved.target_of(&entry),
            None,
            "kept, it still reaches another"
        );
        let (_gone_dir, gone) = file(&FILE.replace("  local:", "  elsewhere:"));
        let gone = OperatorFile {
            path: Some(path),
            ..gone
        };
        assert_eq!(gone.target_of(&entry), None);
        let (_other_dir, other) = file(FILE);
        assert_eq!(
            other.target_of(&entry),
            None,
            "another file is not the CLI's"
        );
    }
}
