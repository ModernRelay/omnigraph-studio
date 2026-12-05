//! The one-time move of what earlier releases saved of each graph to the graph list (spec 053,
//! Moving what Studio saved before).
//!
//! An earlier Studio filed everything it saved of a graph under `<target>@<url>/<graph>`: a CLI
//! target's name, its server's URL and the graph id ([`OldKey`]). The first start without
//! `graphs.json` finds every such key, resolves each to a graph's address, makes an entry of each
//! address, moves the key's saved state to the address's key ([`Address::key`]) and writes
//! `graphs.json`, so a later start moves nothing ([`move_once`]).
//!
//! What a key files, and where:
//!
//! - its `graphs` entry in the settings file, edited in the person's text
//!   ([`studio_settings::edit_file`]);
//! - its tabs and drafts, `workspaces/<FNV-1a of the key>.json`
//!   ([`studio_workspace::workspace_file`]);
//! - its saved queries' folder, `queries/<the key made safe>` ([`studio_settings::queries_dir_in`]);
//! - its agent conversations, the records of `agent/sessions.json` whose `graph` is the key
//!   ([`agent_panel::refile_conversations`]). Each conversation keeps its working directory,
//!   where the agent's own record of it is;
//! - and the windows of `session.json` that had it open, rewritten in the new shape
//!   (`{address, branch}`).
//!
//! The move is deleted one release after it ships (spec 053, Deferred).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use graph_store::ClusterIdentity;
use graph_store::graph_list::{self, Address, At, Entry, GraphList, Origin};
use omnigraph_config::{Destination, OperatorConfig};
use serde::Deserialize;
use serde_json::Value;

/// The windows an earlier Studio reopens, in its data directory (`studio_workspace`'s
/// `session.json`).
const SESSION_FILE: &str = "session.json";

/// The graph ids an earlier Studio remembered for each CLI target, in its data directory
/// (`graph_store`'s `known_graphs.json`): `{"targets": {<target>: [<graph id>, …]}}`.
const KNOWN_GRAPHS_FILE: &str = "known_graphs.json";

/// The CLI target an earlier first run added for the server its recipe starts
/// ([`command_palette::first_run::LOCAL_ADDRESS`]).
const EARLIER_LOCAL_TARGET: &str = "local";

/// Where an earlier Studio's state and the operator file are: Studio's own
/// ([`Places::real`]), or a test's.
pub(crate) struct Places {
    /// Studio's data directory, which holds `graphs.json` and every other state file.
    pub(crate) data_dir: PathBuf,
    /// The settings file.
    pub(crate) settings_file: PathBuf,
    /// The Omnigraph operator file, when this computer has a place for one.
    pub(crate) operator_file: Option<PathBuf>,
}

impl Places {
    /// Studio's data directory and settings file, and the operator file the CLI reads by
    /// default.
    pub(crate) fn real() -> Self {
        Self {
            data_dir: studio_settings::data_dir(),
            settings_file: studio_settings::settings_path(),
            operator_file: omnigraph_config::default_path(),
        }
    }

    fn list_file(&self) -> PathBuf {
        self.data_dir.join(graph_list::FILE)
    }

    fn queries_dir(&self, key: &str) -> PathBuf {
        studio_settings::queries_dir_in(&self.data_dir, key)
    }

    fn workspace_file(&self, key: &str) -> PathBuf {
        studio_workspace::workspace_file(&self.data_dir, key)
    }

    fn conversations(&self) -> PathBuf {
        agent_panel::index_path(&self.data_dir)
    }
}

/// What the move did: each key moved, with the key its state moved to, and each key left where
/// it is, in the order the move took them.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct MoveReport {
    pub(crate) moved: Vec<(String, String)>,
    pub(crate) stayed: Vec<String>,
}

/// A key an earlier release filed a graph's state under, `<target>@<url>/<graph>`: a CLI
/// target's name (which holds no `@`), its server's URL as Studio had it, and the graph id
/// (which holds no `/`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct OldKey {
    target: String,
    url: String,
    graph: String,
}

impl OldKey {
    fn new(target: &str, url: &str, graph: &str) -> Self {
        Self {
            target: target.to_owned(),
            url: url.to_owned(),
            graph: graph.to_owned(),
        }
    }

    /// The parts of `key`, or `None` when it is no key of this form.
    fn parse(key: &str) -> Option<Self> {
        let (target, rest) = key.split_once('@')?;
        let (url, graph) = rest.rsplit_once('/')?;
        (!target.is_empty() && !url.is_empty() && !graph.is_empty())
            .then(|| Self::new(target, url, graph))
    }

    fn key(&self) -> String {
        studio_settings::overrides_key(&server_key(&self.target, &self.url), &self.graph)
    }
}

/// How an earlier release named a server in its keys: `<target>@<url>`.
fn server_key(target: &str, url: &str) -> String {
    format!("{target}@{url}")
}

/// A graph of a window an earlier Studio saved (its `SavedGraph`).
#[derive(Deserialize)]
struct EarlierGraph {
    target: String,
    url: String,
    graph: String,
    branch: String,
    #[serde(default)]
    cluster: Option<ClusterIdentity>,
}

impl EarlierGraph {
    fn old_key(&self) -> OldKey {
        OldKey::new(&self.target, &self.url, &self.graph)
    }
}

/// Turns the keys an earlier release saved under into entries of the list, by the spec's three
/// rules, the first that applies.
struct Resolver {
    /// The cluster a saved window named for a key, the first window's.
    clusters: HashMap<String, ClusterIdentity>,
    /// The operator file, and where it is, when it was read.
    operator: Option<(OperatorConfig, PathBuf)>,
}

impl Resolver {
    fn resolve(&self, old: &OldKey) -> Option<Entry> {
        self.by_window(old)
            .or_else(|| self.by_operator_file(old))
            .or_else(|| by_first_run(old))
    }

    /// Rule 1: a saved window's graph with a cluster is that cluster's graph, at the URL the
    /// window had.
    fn by_window(&self, old: &OldKey) -> Option<Entry> {
        let at = At::cluster(self.clusters.get(&old.key())?)?;
        let mut entry = Entry::new(Address::new(at, &old.graph), Origin::ControlPlane);
        entry.endpoint = Some(graph_list::canonical(&old.url).unwrap_or_else(|| old.url.clone()));
        Some(entry)
    }

    /// Rule 2: the operator file's target of the key's name, while it is still at the key's
    /// URL: a server target's server, or a managed target's cluster, whose data endpoint the
    /// URL was. A target now elsewhere is another server that took the name.
    fn by_operator_file(&self, old: &OldKey) -> Option<Entry> {
        let (config, file) = self.operator.as_ref()?;
        let url = graph_list::canonical(&old.url)?;
        let at_url = |endpoint: &str| graph_list::canonical(endpoint).as_ref() == Some(&url);
        let origin = Origin::Config {
            key: old.target.clone(),
            file: file.clone(),
        };
        match config.destination(&old.target)? {
            Destination::Server { endpoint } if at_url(&endpoint) => {
                Some(Entry::new(Address::server(&endpoint, &old.graph)?, origin))
            }
            Destination::Cluster(cluster) if cluster.endpoint.as_deref().is_some_and(at_url) => {
                let at = At::cluster(&ClusterIdentity {
                    route: cluster.api,
                    organization: cluster.organization_id,
                    cluster_id: cluster.cluster_id,
                    incarnation: cluster.cluster_incarnation,
                })?;
                let mut entry = Entry::new(Address::new(at, &old.graph), origin);
                entry.endpoint = cluster.endpoint;
                Some(entry)
            }
            _ => None,
        }
    }
}

/// Rule 3: a key at the first run's server is that server's graph, added by hand.
fn by_first_run(old: &OldKey) -> Option<Entry> {
    let local = graph_list::canonical(command_palette::first_run::LOCAL_ADDRESS);
    if graph_list::canonical(&old.url) != local {
        return None;
    }
    Some(Entry::new(
        Address::server(&old.url, &old.graph)?,
        Origin::Manual,
    ))
}

/// The keys the move takes, each once, in the order it takes them.
#[derive(Default)]
struct Keys {
    order: Vec<String>,
}

impl Keys {
    fn push(&mut self, key: String) {
        if !self.order.contains(&key) {
            self.order.push(key);
        }
    }
}

/// Moves what earlier releases saved to the graph list, once: `None`, doing nothing, when
/// `graphs.json` exists. Otherwise every key an earlier release saved under is resolved
/// ([`Resolver`]), each that resolves becomes an entry and its saved state moves to the
/// entry's key ([`move_saved_state`]), and `graphs.json` is written, even when empty, then the
/// saved windows in their new shape. A key that resolves to nothing is left where it is, and so
/// is one that resolves to an address an earlier key already took.
///
/// The keys are taken in this order, so the first of two keys at one address is always the same
/// one: the saved windows' graphs (each window's in order, the windows in the order they were
/// saved), then the settings file's `graphs` keys, then the saved queries' folders, then the
/// keys found only by their tabs and drafts, each of the last three sorted.
///
/// Keys come from the settings, the saved windows and the saved queries' folders. A folder's
/// name is its key made safe, which loses characters, so its key is the one known key that
/// makes it, else the server of a known `<target>@<url>` followed by the graph id; with no such
/// key, or more than one, it stays. A key's tabs and drafts are in a file named by the key's
/// hash, so they are found by hashing every key each known server could have had: each
/// `<target>@<url>` known from those keys, the operator file and the first run, with each graph
/// id known from them and the graph ids an earlier Studio remembered.
///
/// State is moved before the list is written, and the windows last: a start that stops part
/// way moves what is left at the next start, and a graph added again finds its moved state
/// under its address.
pub(crate) fn move_once(places: &Places) -> Option<MoveReport> {
    let list_file = places.list_file();
    if std::fs::symlink_metadata(&list_file).is_ok() {
        return None;
    }
    let operator = read_operator_file(places);
    let mut session = read_session(places);
    let window_graphs = session.as_ref().map(window_graphs).unwrap_or_default();
    let settings_keys = read_settings_keys(places);

    let mut clusters = HashMap::new();
    let mut keys = Keys::default();
    for graph in &window_graphs {
        let key = graph.old_key().key();
        if let Some(cluster) = &graph.cluster {
            clusters
                .entry(key.clone())
                .or_insert_with(|| cluster.clone());
        }
        keys.push(key);
    }
    for key in settings_keys {
        keys.push(key);
    }
    let resolver = Resolver { clusters, operator };

    let (servers, graph_ids) = known_servers_and_graphs(places, &keys.order, &resolver);
    let by_hash = keys_by_workspace_file(places, &servers, &graph_ids);
    let known: Vec<String> = keys.order.iter().chain(&by_hash).cloned().collect();
    for key in keys_of_query_folders(places, &known, &servers) {
        keys.push(key);
    }
    for key in by_hash {
        keys.push(key);
    }

    let mut list = GraphList::new();
    let mut addresses: HashMap<String, Address> = HashMap::new();
    let mut report = MoveReport::default();
    for key in keys.order {
        let Some(entry) = OldKey::parse(&key).and_then(|old| resolver.resolve(&old)) else {
            log::info!("Left {key} where it is: nothing resolves it to a graph's address.");
            report.stayed.push(key);
            continue;
        };
        let new_key = entry.address.key();
        addresses.insert(key.clone(), entry.address.clone());
        if !list.add(entry) {
            log::info!("Left {key} where it is: an earlier key moved to {new_key}.");
            report.stayed.push(key);
            continue;
        }
        if let Err(error) = move_saved_state(places, &key, &new_key) {
            log::warn!("Moving {key} to {new_key} left part of it in place: {error}");
        }
        log::info!("Moved {key} to {new_key}.");
        report.moved.push((key, new_key));
    }

    match studio_settings::write_new(
        &list_file,
        list.to_text().as_bytes(),
        studio_settings::Access::Private,
    ) {
        Ok(true) => {}
        Ok(false) => log::warn!(
            "{} was made while Studio moved what it saved before; it is kept.",
            list_file.display()
        ),
        Err(error) => log::warn!("{} could not be written: {error}", list_file.display()),
    }
    if let Some(session) = &mut session {
        rewrite_windows(session, &addresses);
        let path = places.data_dir.join(SESSION_FILE);
        let text = serde_json::to_string_pretty(session).unwrap_or_default();
        if let Err(error) =
            studio_settings::write_atomic(&path, text.as_bytes(), studio_settings::Access::Private)
        {
            log::warn!("{} could not be written: {error}", path.display());
        }
    }
    Some(report)
}

/// Moves what Studio saved of one graph from the key `from` to the key `to`: its settings'
/// `graphs` entry, its tabs and drafts, its saved queries' folder and its agent conversations.
/// Each moves only where `to` has none of it, so nothing at `to` is overwritten; a query tab
/// that names a file in the folder moved names it in its new place. Conversations join those
/// `to` has. Every part is tried; the error says each that failed.
///
/// It edits the files themselves: a running Studio holds the settings, the open graphs' tabs
/// and the conversations in memory, and writes them back, so call it before they are loaded or
/// for a graph no window has open.
pub(crate) fn move_saved_state(places: &Places, from: &str, to: &str) -> Result<(), String> {
    let mut errors = Vec::new();
    let settings = studio_settings::edit_file(&places.settings_file, |settings| {
        if !settings.graphs.contains_key(to)
            && let Some(overrides) = settings.graphs.remove(from)
        {
            settings.graphs.insert(to.to_owned(), overrides);
        }
    });
    errors.extend(settings.err());

    let (old_queries, new_queries) = (places.queries_dir(from), places.queries_dir(to));
    let mut queries_moved = false;
    // Two keys can make one folder name; then it is already where `to` keeps it.
    if old_queries != new_queries && old_queries.is_dir() && !exists(&new_queries) {
        match std::fs::rename(&old_queries, &new_queries) {
            Ok(()) => queries_moved = true,
            Err(error) => errors.push(format!(
                "{} could not be moved: {error}",
                old_queries.display()
            )),
        }
    }

    let (old_tabs, new_tabs) = (places.workspace_file(from), places.workspace_file(to));
    if let Err(error) = move_tabs(
        &old_tabs,
        &new_tabs,
        queries_moved.then_some((&old_queries, &new_queries)),
    ) {
        errors.push(error);
    }

    if let Err(error) = agent_panel::refile_conversations(&places.conversations(), from, to) {
        errors.push(error);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Moves the tabs and drafts file `from` to `to`, unless `to` exists, with each path into the
/// queries folder `moved.0` made one into `moved.1`.
fn move_tabs(from: &Path, to: &Path, moved: Option<(&PathBuf, &PathBuf)>) -> Result<(), String> {
    let text = match std::fs::read_to_string(from) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("{} could not be read: {error}", from.display())),
    };
    // A file that does not parse moves as it is, for Studio to set aside where it reads it.
    let text = match (moved, serde_json::from_str::<Value>(&text)) {
        (Some((old, new)), Ok(mut value)) => {
            rebase_paths(&mut value, old, new);
            serde_json::to_string_pretty(&value).unwrap_or(text)
        }
        _ => text,
    };
    match studio_settings::write_new(to, text.as_bytes(), studio_settings::Access::Private) {
        Ok(true) => std::fs::remove_file(from)
            .map_err(|error| format!("{} could not be removed: {error}", from.display())),
        Ok(false) => Ok(()),
        Err(error) => Err(format!("{} could not be written: {error}", to.display())),
    }
}

/// Makes every string in `value` that is a path in the folder `from` the same path in `to`.
fn rebase_paths(value: &mut Value, from: &Path, to: &Path) {
    match value {
        Value::String(text) => {
            if let Ok(rest) = Path::new(text.as_str()).strip_prefix(from) {
                *text = to.join(rest).to_string_lossy().into_owned();
            }
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| rebase_paths(item, from, to)),
        Value::Object(map) => map
            .values_mut()
            .for_each(|item| rebase_paths(item, from, to)),
        _ => {}
    }
}

/// Deletes what Studio saved of the graph whose key is `key`: its settings' `graphs` entry, its
/// tabs and drafts, its saved queries' folder and its agent conversations' records (the agent
/// keeps its own record of each, and their working directories stay). Every part is tried; the
/// error says each that failed. As [`move_saved_state`], for a graph no window has open.
pub(crate) fn delete_saved_state(places: &Places, key: &str) -> Result<(), String> {
    let mut errors = Vec::new();
    let settings = studio_settings::edit_file(&places.settings_file, |settings| {
        settings.graphs.remove(key);
    });
    errors.extend(settings.err());
    let tabs = places.workspace_file(key);
    if let Err(error) = std::fs::remove_file(&tabs)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        errors.push(format!("{} could not be removed: {error}", tabs.display()));
    }
    let queries = places.queries_dir(key);
    if let Err(error) = std::fs::remove_dir_all(&queries)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        errors.push(format!(
            "{} could not be removed: {error}",
            queries.display()
        ));
    }
    if let Err(error) = agent_panel::forget_conversations(&places.conversations(), key) {
        errors.push(error);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// How many saved queries the graph whose key is `key` has: the `.gq` files in its folder, as
/// the Queries panel lists them ([`studio_settings::saved_queries_in`]).
pub(crate) fn saved_query_count(places: &Places, key: &str) -> usize {
    studio_settings::saved_queries_in(&places.queries_dir(key)).len()
}

fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// The operator file and where it is, when it is there and of a version this Studio reads;
/// otherwise rule 2 resolves nothing, and the log says why.
fn read_operator_file(places: &Places) -> Option<(OperatorConfig, PathBuf)> {
    let path = places.operator_file.as_ref()?;
    match omnigraph_config::read_file(path) {
        Ok(Some(reading)) => Some((reading.config, path.clone())),
        Ok(None) => None,
        Err(error) => {
            log::info!(
                "The operator file {} was not read ({error}), so none of its targets places \
                 what Studio saved before.",
                path.display()
            );
            None
        }
    }
}

/// `session.json` as it is, when it parses: its windows are rewritten in place, and every
/// other field of it and of each window is kept.
fn read_session(places: &Places) -> Option<Value> {
    let text = std::fs::read_to_string(places.data_dir.join(SESSION_FILE)).ok()?;
    serde_json::from_str::<Value>(&text)
        .ok()
        .filter(Value::is_object)
}

fn windows_mut(session: &mut Value) -> impl Iterator<Item = &mut serde_json::Map<String, Value>> {
    session
        .get_mut("windows")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
}

/// Every graph of every saved window in an earlier Studio's shape, in order.
fn window_graphs(session: &Value) -> Vec<EarlierGraph> {
    let windows = session.get("windows").and_then(Value::as_array);
    windows
        .into_iter()
        .flatten()
        .filter_map(|window| window.get("graphs").and_then(Value::as_array))
        .flatten()
        .filter_map(|graph| serde_json::from_value(graph.clone()).ok())
        .collect()
}

/// Rewrites each window's graphs as `{address, branch}`: a graph whose key resolved takes its
/// address, one already in that shape stays, and any other is dropped from its window (its
/// saved state stays under its key), as is a second graph at one address. The window keeps
/// showing the graph it showed, else its first.
fn rewrite_windows(session: &mut Value, addresses: &HashMap<String, Address>) {
    for window in windows_mut(session) {
        let graphs = window
            .get("graphs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let shown = window.get("shown").and_then(Value::as_u64);
        let mut kept: Vec<(Address, Value)> = Vec::new();
        let mut shows = 0;
        for (at, graph) in graphs.into_iter().enumerate() {
            let Some((address, graph)) = new_window_graph(graph, addresses) else {
                continue;
            };
            let position = match kept.iter().position(|(kept, _)| *kept == address) {
                Some(position) => position,
                None => {
                    kept.push((address, graph));
                    kept.len() - 1
                }
            };
            if shown == Some(at as u64) {
                shows = position;
            }
        }
        let graphs = kept.into_iter().map(|(_, graph)| graph).collect();
        window.insert("graphs".into(), Value::Array(graphs));
        window.insert("shown".into(), shows.into());
    }
}

/// A saved window's graph in the new shape, with its address; `None` for one that resolves to
/// nothing.
fn new_window_graph(
    graph: Value,
    addresses: &HashMap<String, Address>,
) -> Option<(Address, Value)> {
    if let Some(address) = graph.get("address") {
        let address = serde_json::from_value::<Address>(address.clone()).ok()?;
        return Some((address, graph));
    }
    let earlier = serde_json::from_value::<EarlierGraph>(graph).ok()?;
    let address = addresses.get(&earlier.old_key().key())?.clone();
    let graph = serde_json::json!({ "address": address, "branch": earlier.branch });
    Some((address, graph))
}

/// The `graphs` keys of the settings file; none when it is not there or cannot be read, which
/// the log says.
fn read_settings_keys(places: &Places) -> Vec<String> {
    let text = match std::fs::read_to_string(&places.settings_file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            log::warn!(
                "{} could not be read: {error}",
                places.settings_file.display()
            );
            return Vec::new();
        }
    };
    match studio_settings::StudioSettings::read(&text) {
        Ok(reading) => reading.settings.graphs.into_keys().collect(),
        Err(error) => {
            log::warn!(
                "{} could not be read: {error}",
                places.settings_file.display()
            );
            Vec::new()
        }
    }
}

/// The servers an earlier key could name, `(target, url)`, and the graph ids it could hold:
/// those of `keys`, the operator file's server and managed targets (each URL as the file has it
/// and in canonical form) and their default graphs, the first run's server and graph, and the
/// graph ids an earlier Studio remembered.
fn known_servers_and_graphs(
    places: &Places,
    keys: &[String],
    resolver: &Resolver,
) -> (BTreeSet<(String, String)>, BTreeSet<String>) {
    let mut servers = BTreeSet::new();
    let mut graphs = BTreeSet::new();
    for old in keys.iter().filter_map(|key| OldKey::parse(key)) {
        servers.insert((old.target, old.url));
        graphs.insert(old.graph);
    }
    servers.insert((
        EARLIER_LOCAL_TARGET.to_owned(),
        command_palette::first_run::LOCAL_ADDRESS.to_owned(),
    ));
    graphs.insert(command_palette::first_run::LOCAL_GRAPH.to_owned());
    if let Some((config, _)) = &resolver.operator {
        for (name, target) in &config.targets {
            let endpoint = match target {
                omnigraph_config::Target::Server { endpoint, .. } => Some(endpoint),
                omnigraph_config::Target::Managed { endpoint, .. } => endpoint.as_ref(),
                omnigraph_config::Target::Direct { .. } => None,
            };
            if let Some(endpoint) = endpoint {
                servers.insert((name.clone(), endpoint.clone()));
                if let Some(canonical) = graph_list::canonical(endpoint) {
                    servers.insert((name.clone(), canonical));
                }
            }
            graphs.extend(target.default_graph().map(str::to_owned));
        }
    }
    #[derive(Default, Deserialize)]
    struct KnownGraphs {
        #[serde(default)]
        targets: BTreeMap<String, Vec<String>>,
    }
    let remembered = std::fs::read_to_string(places.data_dir.join(KNOWN_GRAPHS_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<KnownGraphs>(&text).ok())
        .unwrap_or_default();
    graphs.extend(remembered.targets.into_values().flatten());
    (servers, graphs)
}

/// The keys of every known server and graph id whose tabs and drafts file exists, sorted.
fn keys_by_workspace_file(
    places: &Places,
    servers: &BTreeSet<(String, String)>,
    graphs: &BTreeSet<String>,
) -> Vec<String> {
    let mut found = BTreeSet::new();
    for (target, url) in servers {
        for graph in graphs {
            let key = OldKey::new(target, url, graph).key();
            if exists(&places.workspace_file(&key)) {
                found.insert(key);
            }
        }
    }
    found.into_iter().collect()
}

/// The key of each saved queries' folder whose key is clear, by folder name, sorted: the one
/// of `known` that makes its name, else the one known server whose key, with a `/`, makes the
/// start of its name, the rest being a graph id. A folder with no such key, or more than one,
/// stays where it is, and the log says so.
fn keys_of_query_folders(
    places: &Places,
    known: &[String],
    servers: &BTreeSet<(String, String)>,
) -> Vec<String> {
    let Ok(folders) = std::fs::read_dir(places.data_dir.join("queries")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = folders
        .filter_map(Result::ok)
        .filter(|folder| folder.path().is_dir())
        .filter_map(|folder| folder.file_name().into_string().ok())
        .collect();
    names.sort();
    let mut keys = Vec::new();
    for name in names {
        let mut candidates: BTreeSet<String> = known
            .iter()
            .filter(|key| studio_settings::queries_folder_name(key) == name)
            .cloned()
            .collect();
        if candidates.is_empty() {
            for (target, url) in servers {
                let prefix =
                    studio_settings::queries_folder_name(&format!("{}/", server_key(target, url)));
                // The rest is a graph id, which holds no `/` (made `~`).
                if let Some(graph) = name.strip_prefix(&prefix)
                    && !graph.is_empty()
                    && !graph.contains('~')
                {
                    candidates.insert(OldKey::new(target, url, graph).key());
                }
            }
        }
        match candidates.len() {
            1 => keys.extend(candidates),
            0 => log::info!("Left the saved queries' folder {name} where it is: no key makes it."),
            _ => log::info!(
                "Left the saved queries' folder {name} where it is: more than one key makes it."
            ),
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An earlier Studio's data directory, an operator file beside it, and Studio's places for
    /// both.
    struct Earlier {
        _dir: tempfile::TempDir,
        places: Places,
    }

    impl Earlier {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().join("data");
            std::fs::create_dir_all(&data).unwrap();
            let places = Places {
                settings_file: data.join("settings.json"),
                data_dir: data,
                operator_file: Some(dir.path().join("omnigraph").join("config.yaml")),
            };
            Self { _dir: dir, places }
        }

        fn data(&self) -> &Path {
            &self.places.data_dir
        }

        fn write(&self, path: &Path, text: &str) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn read(&self, path: &Path) -> String {
            std::fs::read_to_string(path).unwrap()
        }

        fn query(&self, key: &str, name: &str) -> PathBuf {
            let path = self.places.queries_dir(key).join(name);
            self.write(
                &path,
                "query q() { match { $p: Person } return { $p.name } }\n",
            );
            path
        }

        fn tabs(&self, key: &str, text: &str) {
            self.write(&self.places.workspace_file(key), text);
        }

        fn settings_graphs(&self) -> BTreeMap<String, studio_settings::GraphOverrides> {
            let text = self.read(&self.places.settings_file);
            studio_settings::StudioSettings::read(&text)
                .unwrap()
                .settings
                .graphs
        }

        fn conversations(&self) -> Vec<String> {
            let text = self.read(&self.places.conversations());
            let value: Value = serde_json::from_str(&text).unwrap();
            value["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|record| record["graph"].as_str().unwrap().to_owned())
                .collect()
        }
    }

    const LOCAL: &str = "local@http://127.0.0.1:8787/knowledge";
    const CRM: &str = "prod@https://graphs.example.com/crm";
    /// The same server as [`CRM`]'s, spelled another way.
    const CRM_AGAIN: &str = "prod@https://GRAPHS.example.com:443/crm";
    const GONE: &str = "gone@https://old.example.com/x";
    const CLUSTER_WINDOW: &str = "Knowledge@https://cl-1.graph.omnigraph.dev/knowledge";
    const SALES: &str = "analytics@https://cl-2.graph.omnigraph.dev/sales";
    const INVENTORY: &str = "prod@https://graphs.example.com/inventory";

    const NEW_LOCAL: &str = "server:http://127.0.0.1:8787/knowledge";
    const NEW_CRM: &str = "server:https://graphs.example.com/crm";
    const NEW_CLUSTER: &str = "cluster:platform.omnigraph.dev/org_1/cl-1@inc-1/knowledge";
    const NEW_SALES: &str = "cluster:platform.omnigraph.dev/org_2/cl-2@inc-2/sales";
    const NEW_INVENTORY: &str = "server:https://graphs.example.com/inventory";

    const SETTINGS: &str = r#"{
  // The person's own note.
  "ui_font_size": 15,
  "graphs": {
    // The first run's graph.
    "local@http://127.0.0.1:8787/knowledge": { "type_table_page_size": 200 },
    "prod@https://GRAPHS.example.com:443/crm": { "tree_page_size": 20 },
    "prod@https://graphs.example.com/crm": { "labels": { "Person": "email" } },
    "gone@https://old.example.com/x": { "tree_page_size": 30 }
  }
}
"#;

    const SESSION: &str = r#"{
  "windows": [
    {
      "graphs": [
        { "target": "prod", "url": "https://graphs.example.com", "graph": "crm", "branch": "main" },
        { "target": "gone", "url": "https://old.example.com", "graph": "x", "branch": "dev" }
      ],
      "shown": 1,
      "bounds": { "x": 10.0, "y": 20.0, "width": 800.0, "height": 600.0 }
    },
    {
      "graphs": [
        { "target": "gone", "url": "https://old.example.com", "graph": "x", "branch": "main" },
        {
          "target": "Knowledge", "url": "https://cl-1.graph.omnigraph.dev", "graph": "knowledge",
          "branch": "feature/a",
          "cluster": { "route": "https://Platform.omnigraph.dev/", "organization": "org_1",
                       "cluster_id": "cl-1", "incarnation": "inc-1" },
          "plane_owned": true
        }
      ],
      "shown": 1
    }
  ]
}
"#;

    const OPERATOR: &str = "version: 1
profiles:
  cloud:
    api: https://platform.omnigraph.dev/
    organization_id: org_2
    auth: {provider: omnigraph}
targets:
  prod:
    kind: server
    endpoint: https://graphs.example.com/
    auth: {provider: anonymous}
  analytics:
    kind: managed
    profile: cloud
    cluster_id: cl-2
    cluster_incarnation: inc-2
    endpoint: https://cl-2.graph.omnigraph.dev
";

    fn conversation(graph: &str, session: &str) -> Value {
        serde_json::json!({
            "session": session, "graph": graph, "agent": "claude", "title": null,
            "title_override": null, "created_at": "2026-11-01T10:00:00Z",
            "updated_at": "2026-11-01T10:00:00Z", "branch": "agent/a", "branch_created": false,
            "pinned": false, "archived": false, "cwd": "/tmp/agent/graphs/x"
        })
    }

    /// An earlier Studio's state: two graphs' settings beside one at another spelling of a
    /// server and one nothing resolves, windows with a server graph, a cluster graph and a graph
    /// nothing resolves, tabs, saved queries, a conversation and the remembered graph ids.
    fn earlier() -> Earlier {
        let earlier = Earlier::new();
        earlier.write(&earlier.places.settings_file, SETTINGS);
        earlier.write(&earlier.data().join(SESSION_FILE), SESSION);
        earlier.write(earlier.places.operator_file.as_ref().unwrap(), OPERATOR);
        earlier.write(
            &earlier.data().join(KNOWN_GRAPHS_FILE),
            r#"{"targets": {"prod": ["crm", "inventory"]}}"#,
        );
        let saved = earlier.query(LOCAL, "people.gq");
        earlier.query(LOCAL, "places.gq");
        earlier.query(SALES, "pipeline.gq");
        earlier.query(GONE, "old.gq");
        std::fs::create_dir_all(earlier.data().join("queries").join("not_a_key")).unwrap();
        earlier.tabs(
            LOCAL,
            &serde_json::json!({
                "panes": [{"items": [{"kind": "query", "data": {
                    "path": saved.to_string_lossy(), "at_commit": null
                }}]}]
            })
            .to_string(),
        );
        earlier.tabs(CRM, r#"{"panes": [], "sidebar_open": true}"#);
        earlier.tabs(INVENTORY, r#"{"panes": [], "inspector_open": true}"#);
        earlier.tabs(GONE, r#"{"panes": []}"#);
        let index = serde_json::json!({
            "version": 2,
            "sessions": [conversation(LOCAL, "s-1"), conversation(GONE, "s-2")]
        });
        earlier.write(&earlier.places.conversations(), &index.to_string());
        earlier
    }

    #[test]
    fn earlier_state_moves_to_the_list_once() {
        let earlier = earlier();
        let report = move_once(&earlier.places).expect("no graphs.json yet");

        // Windows first, then settings keys, then query folders, then tabs found by hashing.
        assert_eq!(
            report.moved,
            vec![
                (CRM.to_owned(), NEW_CRM.to_owned()),
                (CLUSTER_WINDOW.to_owned(), NEW_CLUSTER.to_owned()),
                (LOCAL.to_owned(), NEW_LOCAL.to_owned()),
                (SALES.to_owned(), NEW_SALES.to_owned()),
                (INVENTORY.to_owned(), NEW_INVENTORY.to_owned()),
            ]
        );
        assert_eq!(report.stayed, vec![GONE.to_owned(), CRM_AGAIN.to_owned()]);

        let list = GraphList::load(&earlier.places.list_file())
            .unwrap()
            .unwrap();
        let keys: Vec<String> = list.graphs.iter().map(|e| e.address.key()).collect();
        assert_eq!(
            keys,
            [NEW_CRM, NEW_CLUSTER, NEW_LOCAL, NEW_SALES, NEW_INVENTORY]
        );
        let operator = earlier.places.operator_file.clone().unwrap();
        let config = |key: &str| Origin::Config {
            key: key.into(),
            file: operator.clone(),
        };
        let origins: Vec<(&Origin, Option<&str>)> = list
            .graphs
            .iter()
            .map(|e| (&e.origin, e.endpoint.as_deref()))
            .collect();
        assert_eq!(
            origins,
            [
                (&config("prod"), None),
                (
                    &Origin::ControlPlane,
                    Some("https://cl-1.graph.omnigraph.dev")
                ),
                (&Origin::Manual, None),
                (
                    &config("analytics"),
                    Some("https://cl-2.graph.omnigraph.dev")
                ),
                (&config("prod"), None),
            ]
        );

        // Settings: moved in the person's text, the comments kept; the second spelling and the
        // key nothing resolves stay.
        let text = earlier.read(&earlier.places.settings_file);
        assert!(text.contains("// The person's own note."), "{text}");
        let graphs = earlier.settings_graphs();
        assert_eq!(graphs[NEW_LOCAL].type_table_page_size, Some(200));
        assert_eq!(graphs[NEW_CRM].labels["Person"], "email");
        assert_eq!(graphs[CRM_AGAIN].tree_page_size, Some(20));
        assert_eq!(graphs[GONE].tree_page_size, Some(30));
        assert!(!graphs.contains_key(LOCAL) && !graphs.contains_key(CRM));

        // Saved queries, tabs (with the path into the moved folder) and conversations.
        assert_eq!(saved_query_count(&earlier.places, NEW_LOCAL), 2);
        assert_eq!(saved_query_count(&earlier.places, NEW_SALES), 1);
        assert_eq!(saved_query_count(&earlier.places, LOCAL), 0);
        assert!(!earlier.places.queries_dir(SALES).exists());
        assert_eq!(saved_query_count(&earlier.places, GONE), 1);
        assert!(earlier.data().join("queries").join("not_a_key").is_dir());
        let tabs: Value =
            serde_json::from_str(&earlier.read(&earlier.places.workspace_file(NEW_LOCAL))).unwrap();
        let moved_query = earlier.places.queries_dir(NEW_LOCAL).join("people.gq");
        assert_eq!(
            tabs["panes"][0]["items"][0]["data"]["path"],
            moved_query.to_string_lossy().as_ref()
        );
        assert!(!earlier.places.workspace_file(LOCAL).exists());
        assert!(earlier.places.workspace_file(NEW_CRM).exists());
        assert!(earlier.places.workspace_file(NEW_INVENTORY).exists());
        assert!(earlier.places.workspace_file(GONE).exists());
        assert_eq!(earlier.conversations(), [NEW_LOCAL, GONE]);

        // Windows: the new shape, the graph nothing resolves dropped, the rest of each kept.
        let session: Value =
            serde_json::from_str(&earlier.read(&earlier.data().join(SESSION_FILE))).unwrap();
        assert_eq!(
            session["windows"][0],
            serde_json::json!({
                "graphs": [{"address": {"server": "https://graphs.example.com", "graph": "crm"},
                            "branch": "main"}],
                "shown": 0,
                "bounds": { "x": 10.0, "y": 20.0, "width": 800.0, "height": 600.0 }
            })
        );
        assert_eq!(
            session["windows"][1],
            serde_json::json!({
                "graphs": [{"address": {"cluster": {"route": "https://platform.omnigraph.dev",
                                                    "organization": "org_1", "cluster_id": "cl-1",
                                                    "incarnation": "inc-1"},
                                        "graph": "knowledge"},
                            "branch": "feature/a"}],
                "shown": 0
            })
        );

        // A later start moves nothing.
        let list_text = earlier.read(&earlier.places.list_file());
        earlier.query(GONE, "again.gq");
        assert_eq!(move_once(&earlier.places), None);
        assert_eq!(earlier.read(&earlier.places.list_file()), list_text);
        assert_eq!(saved_query_count(&earlier.places, GONE), 2);
    }

    /// With no operator file and nothing saved, the list is written empty; a key at the first
    /// run's server still resolves.
    #[test]
    fn an_empty_start_writes_an_empty_list() {
        let earlier = Earlier::new();
        assert_eq!(move_once(&earlier.places), Some(MoveReport::default()));
        assert_eq!(
            GraphList::load(&earlier.places.list_file()).unwrap(),
            Some(GraphList::new())
        );

        let earlier = Earlier::new();
        earlier.query(LOCAL, "people.gq");
        let report = move_once(&earlier.places).unwrap();
        assert_eq!(report.moved, vec![(LOCAL.to_owned(), NEW_LOCAL.to_owned())]);
    }

    /// An operator file of a version this Studio does not read resolves nothing; a target now
    /// at another address does not take the key either.
    #[test]
    fn an_unread_or_moved_target_resolves_nothing() {
        let earlier = Earlier::new();
        let operator = earlier.places.operator_file.clone().unwrap();
        earlier.write(&operator, &OPERATOR.replace("version: 1", "version: 2"));
        earlier.write(
            &earlier.places.settings_file,
            r#"{"graphs": {"prod@https://graphs.example.com/crm": {"tree_page_size": 20}}}"#,
        );
        let report = move_once(&earlier.places).unwrap();
        assert_eq!(report.stayed, vec![CRM.to_owned()]);

        let earlier = Earlier::new();
        earlier.write(
            earlier.places.operator_file.as_ref().unwrap(),
            &OPERATOR.replace(
                "https://graphs.example.com/",
                "https://elsewhere.example.com",
            ),
        );
        earlier.write(
            &earlier.places.settings_file,
            r#"{"graphs": {"prod@https://graphs.example.com/crm": {"tree_page_size": 20}}}"#,
        );
        let report = move_once(&earlier.places).unwrap();
        assert_eq!(report.stayed, vec![CRM.to_owned()]);
        assert_eq!(earlier.settings_graphs()[CRM].tree_page_size, Some(20));
    }

    /// Moving one graph's state never overwrites what the new key has, and moves what it lacks.
    #[test]
    fn moving_never_overwrites_the_new_key() {
        let earlier = Earlier::new();
        earlier.write(
            &earlier.places.settings_file,
            &format!(
                r#"{{"graphs": {{"{CRM}": {{"tree_page_size": 20}},
                                 "{NEW_CRM}": {{"tree_page_size": 40}}}}}}"#
            ),
        );
        earlier.query(CRM, "old.gq");
        earlier.query(NEW_CRM, "new.gq");
        earlier.tabs(CRM, r#"{"panes": [], "sidebar_open": true}"#);
        let index = serde_json::json!({"version": 2, "sessions": [conversation(CRM, "s-1")]});
        earlier.write(&earlier.places.conversations(), &index.to_string());

        move_saved_state(&earlier.places, CRM, NEW_CRM).unwrap();
        let graphs = earlier.settings_graphs();
        assert_eq!(graphs[CRM].tree_page_size, Some(20));
        assert_eq!(graphs[NEW_CRM].tree_page_size, Some(40));
        assert!(earlier.places.queries_dir(CRM).join("old.gq").exists());
        assert!(earlier.places.queries_dir(NEW_CRM).join("new.gq").exists());
        assert!(!earlier.places.workspace_file(CRM).exists());
        assert!(
            earlier
                .read(&earlier.places.workspace_file(NEW_CRM))
                .contains("sidebar_open")
        );
        assert_eq!(earlier.conversations(), [NEW_CRM]);
    }

    /// Deleting a graph's state removes its settings, tabs, saved queries and conversations,
    /// and nothing of another graph's.
    #[test]
    fn deleting_removes_one_graphs_state() {
        let earlier = Earlier::new();
        earlier.write(
            &earlier.places.settings_file,
            &format!(
                "{{\n  // Kept.\n  \"graphs\": {{\"{NEW_CRM}\": {{\"tree_page_size\": 20}}, \
                 \"{NEW_LOCAL}\": {{\"tree_page_size\": 30}}}}\n}}\n"
            ),
        );
        for name in ["a.gq", "b.gq", "c.gq"] {
            earlier.query(NEW_CRM, name);
        }
        earlier.write(&earlier.places.queries_dir(NEW_CRM).join("notes.txt"), "");
        earlier.query(NEW_LOCAL, "a.gq");
        earlier.tabs(NEW_CRM, "{}");
        earlier.tabs(NEW_LOCAL, "{}");
        let index = serde_json::json!({"version": 2, "sessions": [
            conversation(NEW_CRM, "s-1"), conversation(NEW_LOCAL, "s-2")
        ]});
        earlier.write(&earlier.places.conversations(), &index.to_string());
        assert_eq!(saved_query_count(&earlier.places, NEW_CRM), 3);

        delete_saved_state(&earlier.places, NEW_CRM).unwrap();
        assert_eq!(saved_query_count(&earlier.places, NEW_CRM), 0);
        assert!(!earlier.places.queries_dir(NEW_CRM).exists());
        assert!(!earlier.places.workspace_file(NEW_CRM).exists());
        let graphs = earlier.settings_graphs();
        assert!(!graphs.contains_key(NEW_CRM));
        assert_eq!(graphs[NEW_LOCAL].tree_page_size, Some(30));
        assert!(
            earlier
                .read(&earlier.places.settings_file)
                .contains("// Kept.")
        );
        assert_eq!(saved_query_count(&earlier.places, NEW_LOCAL), 1);
        assert!(earlier.places.workspace_file(NEW_LOCAL).exists());
        assert_eq!(earlier.conversations(), [NEW_LOCAL]);
        // A graph with nothing saved deletes nothing, without an error.
        delete_saved_state(&earlier.places, NEW_INVENTORY).unwrap();
    }
}
