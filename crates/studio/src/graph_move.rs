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
//! - and the windows of `session.json` that had it open, rewritten in the new shape
//!   (`{address, branch}`).
//!
//! A saved query is named by its file's path in three places: a saved view of one of its queries
//! (spec 024, in the `graphs` entry), a query tab, and the palette's recent list
//! ([`RECENT_FILE`]). When a folder moves, each of them that names a file in it names the file in
//! its new place ([`move_saved_state`]); a file anywhere else on disk is the person's, and what
//! names it is left as it is.
//!
//! Release 0.4.17 moved the folders and left the views naming the old paths, and its
//! `graphs.json` keeps the move from running again, so every start also looks for a view left
//! so and makes it name its file where it is ([`repair_view_files`]).
//!
//! The move stays while a release before 0.4.17 may still be updated from: without it, what
//! that release saved would stay under keys no graph has (spec 053, Deferred).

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

/// The actions and files last run from the palette, in the data directory (`command_palette`'s
/// `command-palette.json`): `{"recent": [<key>, …]}`, where a saved query's key is
/// [`RECENT_QUERY_FILE`] followed by its file's path. The list only orders the palette's rows.
const RECENT_FILE: &str = "command-palette.json";
const RECENT_QUERY_FILE: &str = "query-file:";

/// Where an earlier first run's recipe started its server, and the graph it declared.
const EARLIER_LOCAL_ADDRESS: &str = "http://127.0.0.1:8787";
const EARLIER_LOCAL_GRAPH: &str = "knowledge";

/// The CLI target an earlier first run added for the server its recipe started
/// ([`EARLIER_LOCAL_ADDRESS`]).
const EARLIER_LOCAL_TARGET: &str = "local";

/// Where an earlier Studio's state and the operator file are: Studio's own
/// ([`Places::real`]), or a test's.
#[derive(Clone)]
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

    /// The folder every graph's saved queries' folder is in. Only Studio makes folders there.
    fn queries_root(&self) -> PathBuf {
        self.data_dir.join("queries")
    }

    fn workspace_file(&self, key: &str) -> PathBuf {
        studio_workspace::workspace_file(&self.data_dir, key)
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
    let local = graph_list::canonical(EARLIER_LOCAL_ADDRESS);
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
/// `graphs` entry, its tabs and drafts and its saved queries' folder. Each moves only where `to`
/// has none of it, so nothing at `to` is overwritten. Every part is tried; the error says each
/// that failed.
///
/// When the folder moves, what names a file in it names the file in its new place: every graph's
/// saved views, the tabs that move and the palette's recent list. The folder moves first, and
/// nothing is renamed for a folder that stayed, so a view never names a place its file is not
/// in. A start that stops between the two leaves views naming the old place, which
/// [`repair_view_files`] puts right at the next start.
///
/// It edits the files themselves: a running Studio holds the settings, the open graphs' tabs
/// and the palette's recent list in memory, and writes them back, so call it before they are
/// loaded or for a graph no window has open. The recent list is then written over by the next
/// thing run from the palette, which costs a saved query its place among the recent ones and
/// nothing else.
pub(crate) fn move_saved_state(places: &Places, from: &str, to: &str) -> Result<(), String> {
    let mut errors = Vec::new();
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
    let moved = queries_moved.then_some((&old_queries, &new_queries));

    let settings = studio_settings::edit_file(&places.settings_file, |settings| {
        if !settings.graphs.contains_key(to)
            && let Some(overrides) = settings.graphs.remove(from)
        {
            settings.graphs.insert(to.to_owned(), overrides);
        }
        if let Some((old, new)) = moved {
            rebase_views(settings, old, new);
        }
    });
    errors.extend(settings.err());

    let (old_tabs, new_tabs) = (places.workspace_file(from), places.workspace_file(to));
    if let Err(error) = move_tabs(&old_tabs, &new_tabs, moved) {
        errors.push(error);
    }
    if let Some((old, new)) = moved
        && let Err(error) = rebase_recent(places, old, new)
    {
        errors.push(error);
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Makes every saved view of a query in a file of the folder `from` a view of the same file in
/// `to`, in every graph's entry: a view names its file by its path (spec 024), and a person can
/// save a view of another graph's saved query. A view of a file anywhere else is left as it is.
fn rebase_views(settings: &mut studio_settings::StudioSettings, from: &Path, to: &Path) {
    let queries = settings
        .graphs
        .values_mut()
        .flat_map(|graph| &mut graph.views)
        .filter_map(|view| view.query.as_mut());
    for query in queries {
        if let Some(moved) = query.file_path().and_then(|file| rebased(file, from, to)) {
            query.set_file_path(moved);
        }
    }
}

/// Makes each saved query of the folder `from` that the palette's recent list names
/// ([`RECENT_FILE`]) the same file in `to`, so it keeps its place among the recent ones. No
/// list, or one that does not parse, is left as it is.
fn rebase_recent(places: &Places, from: &Path, to: &Path) -> Result<(), String> {
    let path = places.data_dir.join(RECENT_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("{} could not be read: {error}", path.display())),
    };
    let Ok(mut list) = serde_json::from_str::<Value>(&text) else {
        return Ok(());
    };
    let mut changed = false;
    let keys = list.get_mut("recent").and_then(Value::as_array_mut);
    for key in keys.into_iter().flatten() {
        if let Value::String(key) = key
            && let Some(file) = key.strip_prefix(RECENT_QUERY_FILE)
            && let Some(moved) = rebased(file, from, to)
        {
            *key = format!("{RECENT_QUERY_FILE}{moved}");
            changed = true;
        }
    }
    if !changed {
        return Ok(());
    }
    let text = serde_json::to_string_pretty(&list).unwrap_or(text);
    studio_settings::write_atomic(&path, text.as_bytes(), studio_settings::Access::Private)
        .map_err(|error| format!("{} could not be written: {error}", path.display()))
}

/// Makes each saved view that names a query file where an earlier move left it name the file
/// where it is now, and returns how many it changed (spec 053, Correction 37). Release 0.4.17
/// moved each graph's saved queries' folder to its address's key and moved the graph's views as
/// they were, naming the folder's old place; it wrote `graphs.json`, so its move does not run
/// again and this is what puts those views right.
///
/// A view's file is changed only when all of this holds ([`left_behind`]):
///
/// - nothing is at the path the view names;
/// - that path is a file directly in a folder of the saved queries' root
///   ([`Places::queries_root`]), where only Studio keeps files;
/// - a file of that name is in the saved queries' folder of the view's graph now.
///
/// Any other view is left as it is, a view of a file elsewhere on disk above all: that file is
/// the person's, there or not.
///
/// It runs at every start, before the settings are loaded, and keeps no mark of having run: a
/// view it changed names a file that is there, so the next start finds nothing to change and
/// writes nothing. A start that stopped part way through a move is put right by it too. A
/// settings file that cannot be read is left to the settings' own reading to report.
pub(crate) fn repair_view_files(places: &Places) -> usize {
    let Ok(text) = std::fs::read_to_string(&places.settings_file) else {
        return 0;
    };
    let Ok(reading) = studio_settings::StudioSettings::read(&text) else {
        return 0;
    };
    let root = places.queries_root();
    // Each view's graph, the path it names and where that file is now.
    let mut found: Vec<(&String, &str, String)> = Vec::new();
    for (key, graph) in &reading.settings.graphs {
        let folder = places.queries_dir(key);
        for query in graph.views.iter().filter_map(|view| view.query.as_ref()) {
            if let Some(file) = query.file_path()
                && let Some(now) = left_behind(file, &root, &folder)
            {
                found.push((key, file, now));
            }
        }
    }
    if found.is_empty() {
        return 0;
    }
    let edited = studio_settings::edit_file(&places.settings_file, |settings| {
        for (key, named, now) in &found {
            let views = settings.graphs.get_mut(*key).map(|graph| &mut graph.views);
            let queries = views
                .into_iter()
                .flatten()
                .filter_map(|view| view.query.as_mut());
            for query in queries.filter(|query| query.file_path() == Some(*named)) {
                query.set_file_path(now.clone());
            }
        }
    });
    if let Err(error) = edited {
        log::warn!("Saved views still name query files where an earlier move left them: {error}");
        return 0;
    }
    for (key, named, now) in &found {
        log::info!(
            "A saved view of {key} named {named}, which a move left behind; it names {now}."
        );
    }
    found.len()
}

/// Where the query file a view names as `named` is now, when a move left the view behind: the
/// file of that name in `folder`, its graph's saved queries' folder, when nothing is at `named`
/// and `named` is a file directly in a folder of `root`, the saved queries' root. Nothing is
/// asked of the disk for a path elsewhere.
fn left_behind(named: &str, root: &Path, folder: &Path) -> Option<String> {
    let named = Path::new(named);
    let name = named.file_name()?;
    if named.parent()?.parent()? != root {
        return None;
    }
    // Only a file known to be gone: one that could not be looked at may still be there.
    let gone = matches!(
        std::fs::symlink_metadata(named),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    );
    let now = folder.join(name);
    (gone && now.is_file()).then(|| now.to_string_lossy().into_owned())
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
            if let Some(moved) = rebased(text, from, to) {
                *text = moved;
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

/// `text` as a path in the folder `to`, when it is a path in the folder `from`: compared part by
/// part, as the system reads a path, so a folder whose name only starts alike is another folder.
fn rebased(text: &str, from: &Path, to: &Path) -> Option<String> {
    let rest = Path::new(text).strip_prefix(from).ok()?;
    Some(to.join(rest).to_string_lossy().into_owned())
}

/// What Settings › Storage › Clear local workspace deletes of the graph whose key is `key`: its
/// open tabs, their layout and its unsaved drafts, the one file `workspaces/<hash>.json`
/// ([`studio_workspace::workspace_file`]). Nothing else is touched: its saved queries' folder
/// and any `.gq` file anywhere, its saved views and per-graph settings (the settings file's
/// `graphs` entry), its pin, name and hiding, and the graph itself are the person's and stay.
/// Whether a file was there says whether anything was cleared. As [`move_saved_state`], for a
/// graph no window has open: the caller checks that, and again before it calls.
pub(crate) fn clear_workspace(places: &Places, key: &str) -> Result<bool, String> {
    let tabs = places.workspace_file(key);
    match std::fs::remove_file(&tabs) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("{} could not be removed: {error}", tabs.display())),
    }
}

/// Whether the graph whose key is `key` has tabs or drafts saved, which
/// [`clear_workspace`] would delete.
pub(crate) fn has_workspace(places: &Places, key: &str) -> bool {
    exists(&places.workspace_file(key))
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
        EARLIER_LOCAL_ADDRESS.to_owned(),
    ));
    graphs.insert(EARLIER_LOCAL_GRAPH.to_owned());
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
    let Ok(folders) = std::fs::read_dir(places.queries_root()) else {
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

        /// The saved views under the settings' `graphs` key `key`.
        fn views(&self, key: &str) -> Vec<studio_settings::SavedView> {
            self.settings_graphs()
                .remove(key)
                .map(|graph| graph.views)
                .unwrap_or_default()
        }

        /// The path the saved view `id` under `key` names its query's file by.
        fn view_file(&self, key: &str, id: &str) -> String {
            let views = self.views(key);
            let view = views.iter().find(|view| view.id == id);
            let query = view.and_then(|view| view.query.as_ref());
            query
                .expect("a view of a query")
                .file_path()
                .expect("a file")
                .to_owned()
        }

        /// Writes the settings: `graphs` as given, under a comment and a setting of the
        /// person's.
        fn settings(&self, graphs: Value) {
            let text = serde_json::to_string_pretty(&serde_json::json!({
                "ui_font_size": 15,
                "graphs": graphs,
            }))
            .unwrap();
            let text = text.replacen("{\n", "{\n  // The person's own note.\n", 1);
            self.write(&self.places.settings_file, &text);
        }

        /// The palette's recent keys.
        fn recent(&self) -> Vec<String> {
            let text = self.read(&self.data().join(RECENT_FILE));
            let list: Value = serde_json::from_str(&text).unwrap();
            serde_json::from_value(list["recent"].clone()).unwrap()
        }
    }

    /// `path` as text, the way a view, a tab and a recent key hold a path.
    fn text_of(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    /// The saved view `name` of the query `query` in `file`, as a release writes it in a
    /// `graphs` entry.
    fn file_view(id: &str, name: &str, file: &Path, query: &str) -> Value {
        serde_json::json!({
            "id": id, "name": name, "query": {"file": text_of(file), "name": query}
        })
    }

    /// The file's time of change set to one long past, and that time: a later write of the
    /// file, even of the same bytes, gives it another.
    fn made_old(path: &Path) -> std::time::SystemTime {
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(old).unwrap();
        drop(file);
        assert_eq!(changed(path), old);
        old
    }

    fn changed(path: &Path) -> std::time::SystemTime {
        std::fs::metadata(path).unwrap().modified().unwrap()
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

    /// An earlier Studio's state: two graphs' settings beside one at another spelling of a
    /// server and one nothing resolves, windows with a server graph, a cluster graph and a graph
    /// nothing resolves, tabs, saved queries and the remembered graph ids.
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

        // Saved queries and tabs (with the path into the moved folder).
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
    }

    /// Clearing a graph's local workspace deletes its tabs and drafts and nothing else: its saved
    /// queries, other `.gq` files, saved views and settings, and every other graph's state stay.
    #[test]
    fn clearing_removes_only_one_graphs_tabs_and_drafts() {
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
        assert!(has_workspace(&earlier.places, NEW_CRM));
        let before = earlier.read(&earlier.places.settings_file);

        assert_eq!(clear_workspace(&earlier.places, NEW_CRM), Ok(true));
        assert!(!has_workspace(&earlier.places, NEW_CRM));
        assert!(!earlier.places.workspace_file(NEW_CRM).exists());
        // What the person wrote stays: queries (and the file beside them), views, settings.
        assert_eq!(saved_query_count(&earlier.places, NEW_CRM), 3);
        assert!(
            earlier
                .places
                .queries_dir(NEW_CRM)
                .join("notes.txt")
                .exists()
        );
        assert_eq!(earlier.read(&earlier.places.settings_file), before);
        assert_eq!(earlier.settings_graphs()[NEW_CRM].tree_page_size, Some(20));
        // Another graph's state is untouched.
        assert_eq!(saved_query_count(&earlier.places, NEW_LOCAL), 1);
        assert!(earlier.places.workspace_file(NEW_LOCAL).exists());
        // Clearing again, or a graph with nothing saved, clears nothing, without an error.
        assert_eq!(clear_workspace(&earlier.places, NEW_CRM), Ok(false));
        assert_eq!(clear_workspace(&earlier.places, NEW_INVENTORY), Ok(false));
    }

    /// A workspace that cannot be removed is an error that says which file, not a silent keep.
    #[cfg(unix)]
    #[test]
    fn a_workspace_that_cannot_be_cleared_says_so() {
        let earlier = Earlier::new();
        // A directory where the file should be: removing a file there fails, but not as absent.
        let file = earlier.places.workspace_file(NEW_CRM);
        std::fs::create_dir_all(&file).unwrap();
        let error = clear_workspace(&earlier.places, NEW_CRM).unwrap_err();
        assert!(error.contains("could not be removed"), "{error}");
    }

    const PEOPLE_GQ: &str = "query everyone() { match { $p: Person } return { $p.name } }\n\n\
        query named($name: String) { match { $p: Person { name: $name } } return { $p.slug } }\n";

    const EVERYONE: &str = "2f6c1c0e-6d0b-4a53-9f0e-0c8f6a1d2b11";
    const ADAS: &str = "7a1e4b0c-90f1-4c1d-8a6e-5b2d3c4e5f60";
    const TEAM: &str = "c3d2e1f0-1a2b-4c3d-9e8f-7a6b5c4d3e2f";
    const LOST: &str = "0d9c8b7a-6f5e-4d3c-8b2a-1f0e9d8c7b6a";
    const SERVED: &str = "4b3a2918-0f1e-4d2c-b3a4-95867a6b5c4d";
    const FOUNDERS: &str = "9e8d7c6b-5a49-4382-a716-05f4e3d2c1b0";

    /// What a query tab of release 0.4.16 keeps of the file's text it shows
    /// (`query_editor`'s `content_hash`).
    fn based_on(text: &str) -> String {
        let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
        format!("fnv1a64:{hash:016x}:{}", text.len())
    }

    /// One graph as release 0.4.16 left it, and the files its views name.
    struct Released {
        earlier: Earlier,
        /// The saved query `people.gq`, where 0.4.16 kept it.
        people: PathBuf,
        /// A query file in the person's own repository, outside Studio's data.
        team: PathBuf,
        /// A query file in that repository that is no longer there.
        lost: PathBuf,
    }

    /// The first run's graph as release 0.4.16 left it, written by that release's formats (read
    /// at tag `v0.4.16`), not by running it. Under its key `local@http://127.0.0.1:8787/knowledge`:
    ///
    /// - its saved queries' folder with two files (`studio_settings::queries_dir`);
    /// - its `graphs` entry with six saved views (`SavedView` and `ViewQuery`): two of queries
    ///   of `people.gq`, each naming the file by the absolute path its tab had
    ///   (`QueryEditor::file_query`), one of a file in the person's repository, one of a file
    ///   there that is gone, one of a stored query and one of a type;
    /// - its tabs (`SavedWorkspace`): a query tab on `people.gq` showing a view, with the
    ///   file's text and its hash (`QueryEditor::serialize`);
    /// - the window that had it open (`SavedGraph`), the graph ids remembered, and the
    ///   palette's recent keys, a saved query's being `query-file:` and its path.
    fn released_0_4_16() -> Released {
        let earlier = Earlier::new();
        let people = earlier.places.queries_dir(LOCAL).join("people.gq");
        earlier.write(&people, PEOPLE_GQ);
        earlier.query(LOCAL, "places.gq");
        let repository = earlier.data().parent().unwrap().join("repository");
        let team = repository.join("queries").join("team.gq");
        earlier.write(
            &team,
            "query team() { match { $p: Person } return { $p.slug } }\n",
        );
        let lost = repository.join("queries").join("people.gq");
        let mut adas = file_view(ADAS, "Adas", &people, "named");
        adas["query"]["params"] = serde_json::json!({"name": "Ada"});
        earlier.settings(serde_json::json!({
            LOCAL: {
                "tree_page_size": 20,
                "views": [
                    file_view(EVERYONE, "Everyone", &people, "everyone"),
                    adas,
                    file_view(TEAM, "Team", &team, "team"),
                    file_view(LOST, "Lost", &lost, "everyone"),
                    {"id": SERVED, "name": "Served",
                     "query": {"stored": "people_by_team", "params": {"team": "core"}}},
                    {"id": FOUNDERS, "name": "Founders", "type": "Person",
                     "filters": [{"property": "role", "op": "eq", "value": "founder"}]},
                ],
            },
        }));
        earlier.tabs(
            LOCAL,
            &serde_json::to_string_pretty(&serde_json::json!({
                "panes": [{
                    "items": [{"kind": "query", "data": {
                        "at_commit": null,
                        "path": text_of(&people),
                        "widths": {},
                        "view": EVERYONE,
                        "text": PEOPLE_GQ,
                        "based_on": based_on(PEOPLE_GQ),
                        "saved": true,
                    }}],
                    "active": 0,
                    "pinned": 0,
                }],
                "layout": {"pane": 0},
                "active_pane": 0,
                "sidebar_open": true,
                "inspector_open": false,
                "activity_open": false,
                "left_panel": "queries",
                "right_panel": null,
                "bottom_panel": null,
                "left_size": 260.0,
                "right_size": 320.0,
                "bottom_size": 240.0,
            }))
            .unwrap(),
        );
        earlier.write(
            &earlier.data().join(SESSION_FILE),
            r#"{"windows": [{"graphs": [{"target": "local", "url": "http://127.0.0.1:8787",
                "graph": "knowledge", "branch": "main"}], "shown": 0}]}"#,
        );
        earlier.write(
            &earlier.data().join(KNOWN_GRAPHS_FILE),
            r#"{"targets": {"local": ["knowledge"]}}"#,
        );
        earlier.write(
            &earlier.data().join(RECENT_FILE),
            &serde_json::to_string_pretty(&serde_json::json!({"recent": [
                format!("view:{EVERYONE}"),
                format!("{RECENT_QUERY_FILE}{}", text_of(&people)),
                "type:Person",
                format!("{RECENT_QUERY_FILE}{}", text_of(&team)),
            ]}))
            .unwrap(),
        );
        Released {
            earlier,
            people,
            team,
            lost,
        }
    }

    /// The same graph as release 0.4.17's move left it: the saved queries' folder at the
    /// address's key, the `graphs` entry under that key as it was, so its views name the
    /// folder's old place, the tabs under that key naming the new place, `graphs.json` and the
    /// window in its new shape. The palette's recent keys are as 0.4.16 left them.
    fn moved_by_0_4_17() -> Released {
        let released = released_0_4_16();
        let earlier = &released.earlier;
        let places = &earlier.places;
        let (old, new) = (places.queries_dir(LOCAL), places.queries_dir(NEW_LOCAL));
        std::fs::rename(&old, &new).unwrap();
        // The entry moved as it was: only its key differs.
        let settings = earlier.read(&places.settings_file);
        earlier.write(&places.settings_file, &settings.replace(LOCAL, NEW_LOCAL));
        let old_tabs = places.workspace_file(LOCAL);
        let mut tabs: Value = serde_json::from_str(&earlier.read(&old_tabs)).unwrap();
        tabs["panes"][0]["items"][0]["data"]["path"] = text_of(&new.join("people.gq")).into();
        earlier.tabs(NEW_LOCAL, &serde_json::to_string_pretty(&tabs).unwrap());
        std::fs::remove_file(&old_tabs).unwrap();
        let mut list = GraphList::new();
        let address = Address::server("http://127.0.0.1:8787", "knowledge").unwrap();
        list.add(Entry::new(address.clone(), Origin::Manual));
        earlier.write(&places.list_file(), &list.to_text());
        earlier.write(
            &earlier.data().join(SESSION_FILE),
            &serde_json::json!({"windows": [{
                "graphs": [{"address": address, "branch": "main"}], "shown": 0,
            }]})
            .to_string(),
        );
        released
    }

    /// Release 0.4.16's saved views of a saved query open it after the move: each names the
    /// file in the folder's new place, with the query and the values it had. The tab and the
    /// palette's recent key follow too, and nothing else in the settings changes.
    #[test]
    fn a_view_of_a_saved_query_names_its_file_where_the_move_put_it() {
        let released = released_0_4_16();
        let earlier = &released.earlier;
        let before = earlier.views(LOCAL);
        assert_eq!(before.len(), 6, "every view of the fixture reads");

        let report = move_once(&earlier.places).unwrap();
        assert_eq!(report.moved, vec![(LOCAL.to_owned(), NEW_LOCAL.to_owned())]);

        let moved = earlier.places.queries_dir(NEW_LOCAL).join("people.gq");
        assert!(!released.people.exists(), "the folder moved");
        assert_eq!(earlier.read(&moved), PEOPLE_GQ);
        for id in [EVERYONE, ADAS] {
            let file = earlier.view_file(NEW_LOCAL, id);
            assert_eq!(file, text_of(&moved), "{id}");
            assert!(Path::new(&file).is_file(), "{file} is there to open");
        }
        // Each view is what it was but for that path.
        let mut expected = before;
        for view in &mut expected[..2] {
            view.query.as_mut().unwrap().set_file_path(text_of(&moved));
        }
        assert_eq!(earlier.views(NEW_LOCAL), expected);
        assert!(earlier.views(LOCAL).is_empty());
        let settings = earlier.read(&earlier.places.settings_file);
        assert!(settings.contains("// The person's own note."), "{settings}");
        assert!(settings.contains("\"ui_font_size\": 15"), "{settings}");
        assert_eq!(
            earlier.settings_graphs()[NEW_LOCAL].tree_page_size,
            Some(20)
        );

        let tabs: Value =
            serde_json::from_str(&earlier.read(&earlier.places.workspace_file(NEW_LOCAL))).unwrap();
        let tab = &tabs["panes"][0]["items"][0]["data"];
        assert_eq!(tab["path"], text_of(&moved).as_str());
        assert_eq!(tab["view"], EVERYONE);
        assert_eq!(tab["text"], PEOPLE_GQ);
        assert_eq!(
            earlier.recent(),
            [
                format!("view:{EVERYONE}"),
                format!("{RECENT_QUERY_FILE}{}", text_of(&moved)),
                "type:Person".to_owned(),
                format!("{RECENT_QUERY_FILE}{}", text_of(&released.team)),
            ]
        );

        // Nothing is left for the repair, at this start or a later one.
        let settings = earlier.read(&earlier.places.settings_file);
        assert_eq!(repair_view_files(&earlier.places), 0);
        assert_eq!(move_once(&earlier.places), None);
        assert_eq!(earlier.read(&earlier.places.settings_file), settings);
    }

    /// A view may name any `.gq` file on disk. One outside the folder that moved is left exactly
    /// as it is by the move and by the repair, whether its file is there or not, even when the
    /// graph's folder holds a file of its name; so is one in a folder whose name only starts as
    /// the moved folder's does.
    #[test]
    fn a_view_of_a_file_elsewhere_is_left_as_it_is() {
        let released = released_0_4_16();
        let earlier = &released.earlier;
        // A folder beside the graph's whose name starts as its name does, with a file of the
        // same name.
        let beside = earlier.places.queries_dir(&format!("{LOCAL}2"));
        earlier.write(&beside.join("people.gq"), PEOPLE_GQ);
        let near = "1b2a3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
        let mut graphs: Value = serde_json::to_value(earlier.settings_graphs()).unwrap();
        let views = graphs[LOCAL]["views"].as_array_mut().unwrap();
        views.push(file_view(
            near,
            "Beside",
            &beside.join("people.gq"),
            "everyone",
        ));
        earlier.settings(graphs);

        move_saved_state(&earlier.places, LOCAL, NEW_LOCAL).unwrap();
        repair_view_files(&earlier.places);
        // `people.gq` is in the graph's folder now, and still none of these is it.
        let moved = earlier.places.queries_dir(NEW_LOCAL).join("people.gq");
        assert_eq!(earlier.view_file(NEW_LOCAL, EVERYONE), text_of(&moved));
        assert!(moved.is_file());
        assert_eq!(
            earlier.view_file(NEW_LOCAL, TEAM),
            text_of(&released.team),
            "a file in the person's repository"
        );
        assert_eq!(
            earlier.view_file(NEW_LOCAL, LOST),
            text_of(&released.lost),
            "a file there that is gone stays the person's to find"
        );
        assert_eq!(
            earlier.view_file(NEW_LOCAL, near),
            text_of(&beside.join("people.gq")),
            "another folder, though its name starts alike"
        );
        assert!(released.team.is_file() && beside.join("people.gq").is_file());
        // The recent key of the person's own file stays as well.
        let own = format!("{RECENT_QUERY_FILE}{}", text_of(&released.team));
        assert!(earlier.recent().contains(&own));
    }

    /// Two old keys at one address: the first moves and the other is left (the spec's rule).
    /// Every view of either then names a file that is there. The first key's name the folder's
    /// new place; the other key's own are untouched, with its entry, folder and tabs; and a
    /// view of the other key that named a file of the first's folder follows that folder.
    #[test]
    fn two_keys_at_one_address_leave_no_view_naming_a_file_that_moved_away() {
        let earlier = Earlier::new();
        earlier.write(earlier.places.operator_file.as_ref().unwrap(), OPERATOR);
        // The window names `CRM`, so it is the first of the two.
        earlier.write(&earlier.data().join(SESSION_FILE), SESSION);
        let first = earlier.query(CRM, "pipeline.gq");
        let other = earlier.query(CRM_AGAIN, "pipeline.gq");
        earlier.settings(serde_json::json!({
            CRM: {"views": [file_view(EVERYONE, "Pipeline", &first, "q")]},
            CRM_AGAIN: {"views": [
                file_view(ADAS, "Its own", &other, "q"),
                file_view(TEAM, "The first key's", &first, "q"),
            ]},
        }));
        let other_tabs = serde_json::json!({"panes": [{"items": [{"kind": "query", "data": {
            "path": text_of(&other), "at_commit": null,
        }}]}]})
        .to_string();
        earlier.tabs(CRM_AGAIN, &other_tabs);

        let report = move_once(&earlier.places).unwrap();
        assert!(report.moved.contains(&(CRM.to_owned(), NEW_CRM.to_owned())));
        assert!(report.stayed.contains(&CRM_AGAIN.to_owned()));

        let moved = earlier.places.queries_dir(NEW_CRM).join("pipeline.gq");
        assert_eq!(earlier.view_file(NEW_CRM, EVERYONE), text_of(&moved));
        assert_eq!(earlier.view_file(CRM_AGAIN, ADAS), text_of(&other));
        assert_eq!(earlier.view_file(CRM_AGAIN, TEAM), text_of(&moved));
        assert!(other.is_file(), "the other key's folder stays");
        assert_eq!(
            earlier.read(&earlier.places.workspace_file(CRM_AGAIN)),
            other_tabs
        );
        for (key, graph) in earlier.settings_graphs() {
            for query in graph.views.iter().filter_map(|view| view.query.as_ref()) {
                assert!(
                    Path::new(query.file_path().unwrap()).is_file(),
                    "{key} names {}",
                    query.file_path().unwrap()
                );
            }
        }
        assert_eq!(repair_view_files(&earlier.places), 0, "nothing was left");
    }

    /// A folder that did not move, because the new key has one already, keeps its views: they
    /// name the files where they still are, though the entry itself moved.
    #[test]
    fn a_folder_that_stayed_keeps_its_views() {
        let earlier = Earlier::new();
        let old = earlier.query(CRM, "pipeline.gq");
        let taken = earlier.query(NEW_CRM, "pipeline.gq");
        earlier.settings(serde_json::json!({
            CRM: {"views": [file_view(EVERYONE, "Pipeline", &old, "q")]},
        }));
        std::fs::write(
            earlier.data().join(RECENT_FILE),
            serde_json::json!({"recent": [format!("{RECENT_QUERY_FILE}{}", text_of(&old))]})
                .to_string(),
        )
        .unwrap();
        earlier.tabs(
            CRM,
            &serde_json::json!({"panes": [{"items": [{"kind": "query", "data": {
                "path": text_of(&old), "at_commit": null,
            }}]}]})
            .to_string(),
        );

        move_saved_state(&earlier.places, CRM, NEW_CRM).unwrap();
        assert!(old.is_file() && taken.is_file(), "neither folder changed");
        assert!(earlier.views(CRM).is_empty(), "the entry moved");
        assert_eq!(earlier.view_file(NEW_CRM, EVERYONE), text_of(&old));
        let tabs: Value =
            serde_json::from_str(&earlier.read(&earlier.places.workspace_file(NEW_CRM))).unwrap();
        assert_eq!(
            tabs["panes"][0]["items"][0]["data"]["path"],
            text_of(&old).as_str()
        );
        assert_eq!(
            earlier.recent(),
            [format!("{RECENT_QUERY_FILE}{}", text_of(&old))]
        );
        // The file the view names is there, so the repair leaves it too, though the graph's
        // folder has a file of that name.
        assert_eq!(repair_view_files(&earlier.places), 0);
        assert_eq!(earlier.view_file(NEW_CRM, EVERYONE), text_of(&old));
    }

    /// A profile release 0.4.17 moved: its move does not run again, and the repair makes the
    /// views of the moved file name it where it is, once. A second start changes nothing and
    /// does not write the settings.
    #[test]
    fn views_release_0_4_17_left_behind_are_repaired_once() {
        let released = moved_by_0_4_17();
        let earlier = &released.earlier;
        let before = earlier.views(NEW_LOCAL);
        let now = earlier.places.queries_dir(NEW_LOCAL).join("people.gq");
        for id in [EVERYONE, ADAS] {
            let file = earlier.view_file(NEW_LOCAL, id);
            assert_eq!(file, text_of(&released.people), "as 0.4.17 left it");
            assert!(!Path::new(&file).exists(), "which opens nothing");
        }
        let recent = earlier.recent();

        assert_eq!(move_once(&earlier.places), None, "graphs.json is there");
        assert_eq!(repair_view_files(&earlier.places), 2);
        let mut expected = before;
        for view in &mut expected[..2] {
            view.query.as_mut().unwrap().set_file_path(text_of(&now));
        }
        assert_eq!(earlier.views(NEW_LOCAL), expected);
        assert!(now.is_file());
        let settings = earlier.read(&earlier.places.settings_file);
        assert!(settings.contains("// The person's own note."), "{settings}");
        // The recent list names no graph, so nothing says which folder its file is in now.
        assert_eq!(earlier.recent(), recent);

        let old = made_old(&earlier.places.settings_file);
        assert_eq!(move_once(&earlier.places), None);
        assert_eq!(repair_view_files(&earlier.places), 0);
        assert_eq!(earlier.read(&earlier.places.settings_file), settings);
        assert_eq!(changed(&earlier.places.settings_file), old, "not written");
    }

    /// The repair changes a view only when nothing is at the path it names, that path is a
    /// file directly in a folder of the saved queries' root, and the graph's folder has a file
    /// of that name. One view fails each condition here, and each stays as it is.
    #[test]
    fn the_repair_leaves_what_it_cannot_be_sure_of() {
        let earlier = Earlier::new();
        let places = &earlier.places;
        let root = places.queries_root();
        let here = earlier.query(NEW_CRM, "pipeline.gq");
        earlier.query(NEW_CRM, "people.gq");
        earlier.query(NEW_CRM, "deep.gq");
        earlier.query(NEW_CRM, "loose.gq");
        // In another graph's folder, and there.
        let there = earlier.query(NEW_LOCAL, "people.gq");
        // In a folder of the root that is gone, with no file of its name in the graph's folder.
        let unknown = places.queries_dir(CRM).join("forecast.gq");
        // Below a folder of the root, and directly in the root: neither is where Studio saves.
        let deep = places.queries_dir(CRM).join("drafts").join("deep.gq");
        let loose = root.join("loose.gq");
        // Outside Studio's data, gone, with a file of its name in the graph's folder.
        let own = earlier.data().parent().unwrap().join("pipeline.gq");
        // Left behind: gone, in a folder of the root, and in the graph's folder now.
        let left = places.queries_dir(CRM).join("pipeline.gq");
        earlier.settings(serde_json::json!({
            NEW_CRM: {"views": [
                file_view("there", "There", &there, "q"),
                file_view("unknown", "Unknown", &unknown, "q"),
                file_view("deep", "Deep", &deep, "q"),
                file_view("loose", "Loose", &loose, "q"),
                file_view("own", "Own", &own, "q"),
                file_view("left", "Left", &left, "q"),
                {"id": "stored", "name": "stored", "query": {"stored": "pipeline"}},
                {"id": "type", "name": "type", "type": "Deal"},
            ]},
        }));
        let before = earlier.views(NEW_CRM);

        assert_eq!(repair_view_files(places), 1);
        let mut expected = before;
        expected[5]
            .query
            .as_mut()
            .unwrap()
            .set_file_path(text_of(&here));
        assert_eq!(earlier.views(NEW_CRM), expected);
    }

    /// A profile with nothing left behind is not written at all: the settings file keeps its
    /// bytes and its time of change through the start's move and repair.
    #[test]
    fn settings_with_nothing_left_behind_are_not_written() {
        let earlier = Earlier::new();
        let here = earlier.query(NEW_CRM, "pipeline.gq");
        let own = earlier.data().parent().unwrap().join("own.gq");
        let mut list = GraphList::new();
        let address = Address::server("https://graphs.example.com", "crm").unwrap();
        list.add(Entry::new(address, Origin::Manual));
        earlier.write(&earlier.places.list_file(), &list.to_text());
        // The person's own layout, which an edit would keep but a rewrite might not.
        let text = format!(
            "// Mine.\n{{\n\t\"graphs\": {{ \"{NEW_CRM}\": {{ \"views\": [\n\t\t{},\n\t\t{}, // gone\n\t] }} }},\n}}\n",
            file_view(EVERYONE, "Pipeline", &here, "q"),
            file_view(TEAM, "Own", &own, "q"),
        );
        earlier.write(&earlier.places.settings_file, &text);
        assert_eq!(earlier.views(NEW_CRM).len(), 2, "it reads");
        let old = made_old(&earlier.places.settings_file);

        assert_eq!(move_once(&earlier.places), None);
        assert_eq!(repair_view_files(&earlier.places), 0);
        assert_eq!(earlier.read(&earlier.places.settings_file), text);
        assert_eq!(changed(&earlier.places.settings_file), old);

        // Settings that do not read are left for the settings' own reading to report.
        earlier.write(&earlier.places.settings_file, "{ not settings");
        assert_eq!(repair_view_files(&earlier.places), 0);
        assert_eq!(
            earlier.read(&earlier.places.settings_file),
            "{ not settings"
        );
        std::fs::remove_file(&earlier.places.settings_file).unwrap();
        assert_eq!(repair_view_files(&earlier.places), 0);
        assert!(!earlier.places.settings_file.exists());
    }

    /// The tabs of the window's pane, each as a restart would keep it, and the toasts shown.
    fn tabs_and_toasts(
        window: gpui::WindowHandle<studio_workspace::Workspace>,
        cx: &mut gpui::TestAppContext,
    ) -> (Vec<Value>, Vec<String>) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(500));
        }
        cx.run_until_parked();
        window
            .update(cx, |workspace, _, cx| {
                let tabs = workspace.items().iter();
                let tabs = tabs.filter_map(|tab| tab.serialize(cx)).map(|tab| tab.data);
                let toasts = workspace.toast_messages().into_iter();
                (
                    tabs.collect(),
                    toasts.map(|toast| toast.to_string()).collect(),
                )
            })
            .unwrap()
    }

    /// The whole way, in a window. Release 0.4.16's profile is moved and the graph opens with
    /// the settings and the tabs the move left. The query tab comes back on the moved file;
    /// with it closed, the saved view opened as the sidebar opens it shows the file's tab, read
    /// from the folder's new place, and runs the view's query.
    #[gpui::test]
    async fn a_moved_view_opens_its_file_in_a_window(cx: &mut gpui::TestAppContext) {
        let released = released_0_4_16();
        let earlier = &released.earlier;
        move_once(&earlier.places).unwrap();
        let moved = earlier.places.queries_dir(NEW_LOCAL).join("people.gq");
        let settings = earlier.read(&earlier.places.settings_file);
        let settings = studio_settings::StudioSettings::read(&settings).unwrap();
        let tabs: Value =
            serde_json::from_str(&earlier.read(&earlier.places.workspace_file(NEW_LOCAL))).unwrap();
        let tab: studio_workspace::SavedItem =
            serde_json::from_value(tabs["panes"][0]["items"][0].clone()).unwrap();

        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            studio_settings::keep_changes_in_memory(cx);
            studio_settings::update(cx, |held| *held = settings.settings);
            editor::init(cx);
            type_table::init(cx);
            query_editor::init(cx);
        });
        let ran = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (session, _served) = graph_store::test_server::followed_session(
            "node Person {\n  slug: String @key\n  name: String\n}\n",
            {
                let ran = ran.clone();
                move |asked| {
                    let name = asked["name"].as_str().unwrap_or_default();
                    ran.lock().unwrap().push(name.to_owned());
                    serde_json::json!([{"p.name": "Ada"}])
                }
            },
            cx,
        );
        cx.run_until_parked();
        // The graph the move filed the profile under is the one this window opens.
        let key = session.read_with(cx, |session, _| session.overrides_key());
        assert_eq!(key, NEW_LOCAL);
        let window = cx.add_window(|window, cx| {
            let mut workspace = studio_workspace::Workspace::new(window, cx);
            workspace.start_with_no_saved_tabs();
            workspace.set_session(session, window, cx);
            workspace
        });

        // The tab the person left open comes back, on the file where it is now.
        window
            .update(cx, |workspace, window, cx| {
                assert!(workspace.reopen_saved(&tab, window, cx));
            })
            .unwrap();
        let (tabs, toasts) = tabs_and_toasts(window, cx);
        assert_eq!(toasts, Vec::<String>::new());
        assert_eq!(tabs.len(), 1, "{tabs:?}");
        assert_eq!(tabs[0]["path"], text_of(&moved).as_str());
        // Its file is the view's, so it shows the view unchanged and closes without a question.
        window
            .update(cx, |workspace, window, cx| {
                workspace.close_item(0, window, cx);
            })
            .unwrap();
        let (tabs, _) = tabs_and_toasts(window, cx);
        assert!(tabs.is_empty(), "the tab closed: {tabs:?}");
        ran.lock().unwrap().clear();

        // The sidebar's row of the view opens it; a double click, which asks for the answer, runs
        // it (a single click only looks, spec 065).
        window
            .update(cx, |_, window, cx| {
                let open = studio_actions::graph::OpenSavedView {
                    id: EVERYONE.to_owned(),
                    preview: false,
                    run: true,
                };
                window.dispatch_action(Box::new(open), cx);
            })
            .unwrap();
        let (tabs, toasts) = tabs_and_toasts(window, cx);
        assert_eq!(toasts, Vec::<String>::new(), "the file is read");
        assert_eq!(tabs.len(), 1, "{tabs:?}");
        assert_eq!(tabs[0]["path"], text_of(&moved).as_str());
        assert_eq!(tabs[0]["view"], EVERYONE);
        assert_eq!(tabs[0]["text"], PEOPLE_GQ, "the moved file's text");
        assert_eq!(tabs[0]["saved"], true, "as it is on disk");
        let ran = ran.lock().unwrap().clone();
        assert!(
            ran.iter().any(|name| name == "everyone"),
            "the view ran its query: {ran:?}"
        );
    }

    /// A view that holds its own query (spec 065), opened as the sidebar opens it: a click only
    /// looks, a double click runs it; a restart brings the tab back as the view without a run; a
    /// view whose query is not one read opens nothing and says so.
    #[gpui::test]
    async fn a_scratch_view_opens_checked_and_comes_back_in_a_window(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            studio_settings::keep_changes_in_memory(cx);
            editor::init(cx);
            type_table::init(cx);
            query_editor::init(cx);
        });
        let ran = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (session, _served) = graph_store::test_server::followed_session(
            "node Person {\n  slug: String @key\n  name: String\n}\n",
            {
                let ran = ran.clone();
                move |asked| {
                    ran.lock().unwrap().push(asked.clone());
                    serde_json::json!([{"p.slug": "a", "p.name": "Ada"}])
                }
            },
            cx,
        );
        cx.run_until_parked();
        let graph = session.read_with(cx, |session, _| session.overrides_key());
        let read = "query all() { match { $p: Person } return { $p.slug, $p.name } }\n";
        let save = |name: &str, text: &str, cx: &mut gpui::TestAppContext| -> String {
            let query = studio_settings::ViewQuery::inline(text, "all");
            let arrangement = studio_settings::Arrangement {
                hidden: vec!["p.slug".into()],
                ..Default::default()
            };
            let graph = graph.clone();
            cx.update(|cx| {
                let mut id = None;
                studio_settings::update(cx, |settings| {
                    id = settings.save_arranged_view(&graph, name, query, arrangement)
                });
                id.expect("saved")
            })
        };
        let good = save("Names", read, cx);
        let bad = save(
            "Write",
            "query all() { insert Person { slug: \"z\", name: \"Z\" } }\n",
            cx,
        );
        let window = cx.add_window(|window, cx| {
            let mut workspace = studio_workspace::Workspace::new(window, cx);
            workspace.start_with_no_saved_tabs();
            workspace.set_session(session, window, cx);
            workspace
        });
        let open = |id: &str, preview: bool, run: bool, cx: &mut gpui::TestAppContext| {
            let open = studio_actions::graph::OpenSavedView {
                id: id.to_owned(),
                preview,
                run,
            };
            window
                .update(cx, |_, window, cx| {
                    window.dispatch_action(Box::new(open), cx)
                })
                .unwrap();
        };

        // A click opens it to look at: the query is there, nothing ran.
        open(&good, true, false, cx);
        let (tabs, toasts) = tabs_and_toasts(window, cx);
        assert_eq!(toasts, Vec::<String>::new());
        assert_eq!(tabs.len(), 1, "{tabs:?}");
        assert_eq!(tabs[0]["view"], good.as_str());
        assert_eq!(tabs[0]["text"], read);
        assert!(tabs[0]["path"].is_null(), "no file");
        assert!(ran.lock().unwrap().is_empty(), "a click reads nothing");

        // A double click asks for the answer, and the view is arranged as saved.
        open(&good, false, true, cx);
        let (tabs, _) = tabs_and_toasts(window, cx);
        assert_eq!(tabs.len(), 1, "the same tab: {tabs:?}");
        let reads = ran.lock().unwrap().clone();
        // Exactly one read, of the saved query as saved, on the branch shown: the click before
        // it read nothing, and the double click did not read twice.
        assert_eq!(
            reads,
            vec![serde_json::json!({
                "query": read.trim_end(),
                "name": "all",
                "branch": "main",
            })]
        );
        let saved: studio_workspace::SavedItem = window
            .update(cx, |workspace, _, cx| {
                workspace.items()[0].serialize(cx).expect("kept")
            })
            .unwrap();
        // A restart brings it back as the view, not run until asked.
        window
            .update(cx, |workspace, window, cx| {
                workspace.close_item(0, window, cx);
            })
            .unwrap();
        ran.lock().unwrap().clear();
        window
            .update(cx, |workspace, window, cx| {
                assert!(workspace.reopen_saved(&saved, window, cx));
            })
            .unwrap();
        let (tabs, toasts) = tabs_and_toasts(window, cx);
        assert_eq!(toasts, Vec::<String>::new());
        assert_eq!(tabs[0]["view"], good.as_str(), "{tabs:?}");
        assert!(ran.lock().unwrap().is_empty(), "a restored tab never runs");
        window
            .update(cx, |workspace, window, cx| {
                workspace.close_item(0, window, cx);
            })
            .unwrap();

        // A view edited into a write opens nothing, runs nothing, and says so.
        open(&bad, false, true, cx);
        let (tabs, toasts) = tabs_and_toasts(window, cx);
        assert!(tabs.is_empty(), "{tabs:?}");
        assert!(
            toasts.iter().any(|toast| toast.contains("not one read")),
            "{toasts:?}"
        );
        assert!(ran.lock().unwrap().is_empty());

        // Settings that name two sources for one view open nothing and read nothing: no source
        // is chosen by which field comes first.
        let both: studio_settings::ViewQuery = serde_json::from_value(serde_json::json!({
            "text": read, "file": "/somewhere/all.gq", "name": "all",
        }))
        .unwrap();
        let ambiguous = cx.update(|cx| {
            let mut id = None;
            studio_settings::update(cx, |settings| {
                id = settings.save_query_view(&graph, "Both", both.clone())
            });
            id.expect("saved")
        });
        open(&ambiguous, false, true, cx);
        let (tabs, toasts) = tabs_and_toasts(window, cx);
        assert!(tabs.is_empty(), "{tabs:?}");
        assert!(
            toasts
                .iter()
                .any(|toast| toast.contains("more than one source")),
            "{toasts:?}"
        );
        assert!(ran.lock().unwrap().is_empty());
    }
}
