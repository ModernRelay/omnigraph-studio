//! What Studio opens and how it reaches it (spec 053): Studio's own list of graphs
//! (`graphs.json`, [`GraphList`]), the sources that offer graphs (the operator file, read with
//! `omnigraph-config`, and the control planes Studio holds), and one connection per server
//! origin or managed cluster, which every graph on it shares. Studio never runs the Omnigraph
//! CLI and never writes its files.
//!
//! The list is read at start; the operator file off the main thread, at start and whenever it
//! changes ([`ConnectionRegistry::when_sources_read`]). A control plane is held when the
//! `default_control_plane` setting names it, a profile in the operator file names it, a graph in
//! the list is under it, or the person added it by its address: derived, not a second list.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures::channel::oneshot;
use gpui::{App, AppContext as _, Context, Entity, EntityId, Global, Subscription, Task};
use http_client::HttpClient;

use crate::connection::{Connection, ServerEntry, ServerSource};
use crate::control_plane::{
    self, ClusterIdentity, ControlPlane, Listing, Organizations, PlaneSignInChanged,
};
use crate::control_token::ControlTokenSource;
use crate::graph_list::{self, Address, At, Drift, Entry, GraphList, Origin};
use crate::operator_file::{self, OperatorFile};
use crate::server_token::{self, KeptToken};
use crate::sign_in::{self, PlatformKeychain, SignInContext};

/// How often the operator file is checked for a change, as Studio's settings file is. A check
/// reads the file's stamp, not the file.
const OPERATOR_POLL: Duration = Duration::from_secs(2);

/// What answers at an address added by hand ([`ConnectionRegistry::probe_address`]), in
/// canonical form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Server(String),
    ControlPlane(String),
}

pub struct ConnectionRegistry {
    /// One per server origin and managed cluster Studio reaches, and the environment's server.
    pub connections: Vec<Entity<Connection>>,
    /// The control planes Studio holds, the default last.
    pub control_planes: Vec<Entity<ControlPlane>>,
    /// The graph list.
    list: GraphList,
    /// Where the list is written; `None` in tests, and while the file is one this Studio does not
    /// read, which it never overwrites.
    list_path: Option<PathBuf>,
    /// The operator file as last read.
    operator: OperatorFile,
    operator_stamp: operator_file::Stamp,
    /// The default control plane's route (`default_control_plane`), empty when it is off.
    default_route: String,
    /// Control planes and servers added by their address this run, which no graph in the list
    /// is on yet.
    added_routes: Vec<String>,
    added_servers: Vec<String>,
    /// Graphs typed by their ID to be opened, not yet known to exist and so not in the list
    /// ([`Self::try_graph`]). Each leaves when its window has opened it or failed to.
    tried: Vec<(Address, Entity<Connection>)>,
    /// Why the environment's server could not be added at start, which stays one of the
    /// [`Self::notices`] for the run.
    environment_notice: Option<String>,
    notices: Vec<String>,
    http: Arc<dyn HttpClient>,
    /// What servers and control planes sign in with, and where tokens are kept: `None` in tests
    /// of other crates.
    sign_in: Option<SignInContext>,
    /// The operator file has been read once since Studio started: until then, what a source
    /// offers is not known, and a link waits ([`Self::when_sources_read`]).
    sources_read: bool,
    read_waiters: Vec<oneshot::Sender<()>>,
    /// What watches each control plane for a sign-in ([`Self::watch_plane`]).
    plane_watches: Vec<(EntityId, Subscription)>,
    /// The clusters whose names have been asked of their control planes this run
    /// ([`Self::learn_cluster_names`]).
    naming: std::collections::HashSet<String>,
    _setting: Option<Subscription>,
    _watch: Option<Task<()>>,
}

/// What a cluster of the list is called: its control plane's name for it, else, until that is
/// read, its graph's label or id; never the cluster's id, nor a target's name.
fn cluster_name(entry: &Entry) -> String {
    entry
        .cluster_name
        .clone()
        .or_else(|| entry.label.clone())
        .unwrap_or_else(|| entry.address.graph.clone())
}

struct GlobalRegistry(Entity<ConnectionRegistry>);

impl Global for GlobalRegistry {}

impl ConnectionRegistry {
    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalRegistry>().0.clone()
    }

    /// The registry, once Studio has set one up (not in every test).
    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalRegistry>()
            .map(|global| global.0.clone())
    }

    pub(crate) fn init(http: Arc<dyn HttpClient>, cx: &mut App) {
        let registry = cx.new(|cx| Self::load(http, cx));
        cx.set_global(GlobalRegistry(registry));
    }

    /// Sets up a registry with no list, no operator file and no servers, whose sources count as
    /// read, for the tests of crates that look for a server in it. Its servers answer a health
    /// check and a graph list (of none), and every other request with a 404; it returns the host
    /// of each request sent, in order. Servers join it with [`Self::add_server_for_tests`].
    #[cfg(any(test, feature = "test-support"))]
    pub fn init_for_tests(cx: &mut App) -> (Entity<Self>, Arc<std::sync::Mutex<Vec<String>>>) {
        let asked: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let log = asked.clone();
        let http = http_client::FakeHttpClient::create(move |request| {
            let host = request.uri().host().unwrap_or_default().to_owned();
            let path = request.uri().path().to_owned();
            log.lock().unwrap().push(host);
            async move {
                let (status, body) = if path.ends_with("/healthz") {
                    (
                        200,
                        r#"{"status":"ok","version":"0.14.0","internal_schema_version":16}"#,
                    )
                } else if path.ends_with("/graphs") {
                    (200, r#"{"graphs":[]}"#)
                } else {
                    (404, r#"{"error":"not found","code":"not_found"}"#)
                };
                Ok(http_client::Response::builder()
                    .status(status)
                    .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                    .body(http_client::AsyncBody::from(body))
                    .unwrap())
            }
        });
        let registry = cx.new(|_| Self::empty(http));
        cx.set_global(GlobalRegistry(registry.clone()));
        (registry, asked)
    }

    /// Sets up a registry over `http`, with `keychain` for its sign-ins and tokens, the list
    /// `list` (not written anywhere) and the operator file `operator` taken as read: what the
    /// tests of the list, the sources and the credentials use.
    #[cfg(any(test, feature = "test-support"))]
    pub fn init_with_for_tests(
        http: Arc<dyn HttpClient>,
        keychain: Arc<dyn sign_in::Keychain>,
        list: GraphList,
        operator: OperatorFile,
        cx: &mut App,
    ) -> Entity<Self> {
        let registry = cx.new(|cx| {
            let mut this = Self::empty(http.clone());
            this.sign_in = Some(SignInContext {
                elsewhere: http,
                keychain,
                turns: sign_in::KeychainTurns::default(),
                identities: oauth_client::ClientIdentities {
                    metadata_document: Some("https://studio.test/client.json".into()),
                    registered: Vec::new(),
                    development: None,
                },
            });
            this.list = list;
            this.apply_operator(operator, cx);
            this
        });
        cx.set_global(GlobalRegistry(registry.clone()));
        registry
    }

    /// Holds the default control plane at `route`, able to sign in, with nothing kept in its
    /// keychain and so nothing sent to it: what a window reopening one of its clusters, or a
    /// link naming one, is tested with.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_cloud_for_tests(
        &mut self,
        route: &str,
        cx: &mut Context<Self>,
    ) -> Entity<ControlPlane> {
        if self.sign_in.is_none() {
            self.sign_in = Some(SignInContext {
                elsewhere: self.http.clone(),
                keychain: Arc::new(sign_in::MemoryKeychain::default()),
                turns: sign_in::KeychainTurns::default(),
                identities: oauth_client::ClientIdentities {
                    metadata_document: Some("https://studio.test/client.json".into()),
                    registered: Vec::new(),
                    development: None,
                },
            });
        }
        self.set_default_route(route.to_owned(), cx);
        self.plane_at(route, cx).expect("the plane just held")
    }

    /// Adds a server named `name` at `url`, given `token`, as the environment's server is.
    #[cfg(any(test, feature = "test-support"))]
    pub fn add_server_for_tests(
        &mut self,
        name: &str,
        url: &str,
        token: Option<String>,
        cx: &mut Context<Self>,
    ) -> Entity<Connection> {
        let entry = ServerEntry {
            name: name.into(),
            url: graph_list::canonical(url).unwrap_or_else(|| url.to_owned()),
            source: ServerSource::Environment,
            known_graphs: Vec::new(),
            cluster: None,
        };
        self.add_connection(entry, token, cx)
            .expect("a usable server address")
    }

    /// Holds the sources as not read yet (`false`), as at a start, or read now (`true`), so
    /// what waited for them goes on: for the tests of what a start opens.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_sources_read_for_tests(&mut self, read: bool, cx: &mut Context<Self>) {
        if read {
            self.finish_reading(cx);
        } else {
            self.sources_read = false;
        }
    }

    /// Takes `operator` as the operator file just read, for the tests of its source.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_operator_for_tests(&mut self, operator: OperatorFile, cx: &mut Context<Self>) {
        self.apply_operator(operator, cx);
        cx.notify();
    }

    fn load(http: Arc<dyn HttpClient>, cx: &mut Context<Self>) -> Self {
        let mut this = Self::empty(http);
        let path = graph_list::path();
        match GraphList::load(&path) {
            Ok(list) => {
                this.list = list.unwrap_or_default();
                this.list_path = Some(path);
            }
            Err(why) => {
                log::warn!("{why}");
                this.notices.push(format!(
                    "{why} Studio shows no graphs from it and leaves it as it is."
                ));
            }
        }
        // A debug build run with `OMNIGRAPH_STUDIO_KEYCHAIN=none` reads and keeps no sign-in or
        // token, so it can draw the default control plane at its own address offscreen without
        // reading what this computer's keychain holds there (spec 047, screenshots).
        let none = cfg!(debug_assertions)
            && std::env::var("OMNIGRAPH_STUDIO_KEYCHAIN").is_ok_and(|keychain| keychain == "none");
        let keychain: Arc<dyn sign_in::Keychain> = if none {
            Arc::new(sign_in::NoKeychain)
        } else {
            PlatformKeychain::start(cx)
        };
        this.sign_in = Some(SignInContext {
            elsewhere: this.http.clone(),
            keychain,
            turns: sign_in::KeychainTurns::default(),
            identities: sign_in::studio_identities(),
        });

        // The development server, for Studio's scripts and snapshots: not in the list, and its
        // token lasts the run.
        if let Ok(url) = std::env::var("OMNIGRAPH_STUDIO_SERVER") {
            let url = graph_list::canonical(&url).unwrap_or(url);
            let token = std::env::var("OMNIGRAPH_STUDIO_TOKEN").ok();
            let graphs = std::env::var("OMNIGRAPH_STUDIO_GRAPH")
                .ok()
                .into_iter()
                .collect();
            let entry = ServerEntry {
                name: "environment".into(),
                url,
                source: ServerSource::Environment,
                known_graphs: graphs,
                cluster: None,
            };
            if let Err(error) = this.add_connection(entry, token, cx) {
                this.environment_notice = Some(format!(
                    "The server OMNIGRAPH_STUDIO_SERVER names was not added: {error}"
                ));
                this.notices.extend(this.environment_notice.iter().cloned());
            }
        }

        this.follow_setting(cx);
        this.operator.path = operator_file::default_path();
        this.sources_read = false;
        this.watch_operator_file(cx);
        this
    }

    fn empty(http: Arc<dyn HttpClient>) -> Self {
        Self {
            connections: Vec::new(),
            control_planes: Vec::new(),
            list: GraphList::new(),
            list_path: None,
            operator: OperatorFile::default(),
            operator_stamp: None,
            default_route: String::new(),
            added_routes: Vec::new(),
            added_servers: Vec::new(),
            tried: Vec::new(),
            environment_notice: None,
            notices: Vec::new(),
            http,
            sign_in: None,
            sources_read: true,
            read_waiters: Vec::new(),
            plane_watches: Vec::new(),
            naming: Default::default(),
            _setting: None,
            _watch: None,
        }
    }

    /// Follows `default_control_plane`, now and whenever the settings change.
    fn follow_setting(&mut self, cx: &mut Context<Self>) {
        self.take_setting(cx);
        self._setting = Some(
            cx.observe_global::<studio_settings::StudioSettings>(|this, cx| this.take_setting(cx)),
        );
    }

    fn take_setting(&mut self, cx: &mut Context<Self>) {
        let route = cx
            .try_global::<studio_settings::StudioSettings>()
            .map(|settings| settings.default_control_plane.trim().to_owned())
            .unwrap_or_default();
        self.set_default_route(route, cx);
    }

    /// Makes `route` the default control plane, or none when it is empty.
    pub(crate) fn set_default_route(&mut self, route: String, cx: &mut Context<Self>) {
        let route = graph_list::canonical(&route).unwrap_or(route);
        if self.default_route == route && (route.is_empty() || self.plane_at(&route, cx).is_some())
        {
            return;
        }
        self.default_route = route;
        self.sync(cx);
        cx.notify();
    }

    /// What the person is told about the graph list and the sources, oldest first: the
    /// environment's server when it could not be added, then a list file this Studio does not
    /// read. Each says what happened, and the workspace shows each new one in a toast.
    pub fn notices(&self) -> &[String] {
        &self.notices
    }

    /// Whether the operator file has been read since Studio started, so what it offers is known.
    pub fn sources_read(&self) -> bool {
        self.sources_read
    }

    /// Resolves once the operator file has been read since Studio started, at once when it has:
    /// a link waits for it, since a source on this computer decides whether a server it names
    /// may be added (spec 053, Resolving a link, rule 3).
    pub fn when_sources_read(&mut self) -> impl Future<Output = ()> + use<> {
        let waiting = (!self.sources_read).then(|| {
            let (read, waiting) = oneshot::channel();
            self.read_waiters.push(read);
            waiting
        });
        async move {
            if let Some(waiting) = waiting {
                waiting.await.ok();
            }
        }
    }

    fn finish_reading(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.sources_read, true) {
            return;
        }
        for read in self.read_waiters.drain(..) {
            read.send(()).ok();
        }
        cx.notify();
    }

    /// Reads the operator file off the main thread at once, then again whenever its stamp
    /// changes, so a target added there reaches Studio without a restart.
    fn watch_operator_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.operator.path.clone() else {
            self.finish_reading(cx);
            return;
        };
        self._watch = Some(cx.spawn(async move |this, cx| {
            let mut first = true;
            loop {
                if !std::mem::take(&mut first) {
                    cx.background_executor().timer(OPERATOR_POLL).await;
                }
                let checked = path.clone();
                let stamp = cx
                    .background_executor()
                    .spawn(async move { operator_file::stamp(&checked) })
                    .await;
                let Ok(changed) = this.update(cx, |this, _| {
                    this.operator_stamp != stamp || !this.sources_read
                }) else {
                    break;
                };
                if !changed {
                    continue;
                }
                let read_path = path.clone();
                let read = cx
                    .background_executor()
                    .spawn(async move { operator_file::read(&read_path) })
                    .await;
                let alive = this
                    .update(cx, |this, cx| {
                        this.operator_stamp = stamp;
                        let operator = OperatorFile {
                            path: Some(path.clone()),
                            read,
                        };
                        this.apply_operator(operator, cx);
                        this.finish_reading(cx);
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    /// Reads the operator file again now, without waiting for its next poll: a link that names a
    /// server the file may have just gained (`omnigraph target add`, then `omnigraph studio`)
    /// is resolved against the file as it is. Resolves once the reading is applied.
    pub fn read_sources_again(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(path) = self.operator.path.clone() else {
            return Task::ready(());
        };
        cx.spawn(async move |this, cx| {
            let read_path = path.clone();
            let (stamp, read) = cx
                .background_executor()
                .spawn(async move {
                    (
                        operator_file::stamp(&read_path),
                        operator_file::read(&read_path),
                    )
                })
                .await;
            this.update(cx, |this, cx| {
                this.operator_stamp = stamp;
                this.apply_operator(
                    OperatorFile {
                        path: Some(path),
                        read,
                    },
                    cx,
                );
                cx.notify();
            })
            .ok();
        })
    }

    fn apply_operator(&mut self, operator: OperatorFile, cx: &mut Context<Self>) {
        if operator == self.operator {
            return;
        }
        self.operator = operator;
        self.sync(cx);
    }

    /// The operator file as last read.
    pub fn operator(&self) -> &OperatorFile {
        &self.operator
    }

    /// The graph list.
    pub fn entries(&self) -> &[Entry] {
        &self.list.graphs
    }

    pub fn entry(&self, address: &Address) -> Option<&Entry> {
        self.list.find(address)
    }

    /// The graphs the environment's server (`OMNIGRAPH_STUDIO_SERVER`) serves that the list
    /// does not hold, with its connection: opened where they are named, and never added to the
    /// list (spec 053, rule 6). The graphs it lists, and those known without listing (the one
    /// `OMNIGRAPH_STUDIO_GRAPH` names).
    pub fn environment_graphs(&self, cx: &App) -> Vec<(Address, Entity<Connection>)> {
        self.connections
            .iter()
            .filter(|connection| connection.read(cx).server.source == ServerSource::Environment)
            .flat_map(|connection| {
                let read = connection.read(cx);
                let at = read.server.at();
                read.graph_ids()
                    .into_iter()
                    .map(move |graph| (Address::new(at.clone(), graph), connection.clone()))
                    .collect::<Vec<_>>()
            })
            .filter(|(address, _)| self.list.find(address).is_none())
            .collect()
    }

    /// Whether `address` is in the list: what a source's candidate marks "In your graphs".
    pub fn lists(&self, address: &Address) -> bool {
        self.list.contains(address)
    }

    /// Whether something the person or a source named stands behind `connection`: a server
    /// (the list's, the operator file's, typed in or the environment's), or a cluster that a graph
    /// of the list or a managed target of the operator file names. A cluster connection that only
    /// a control plane's listing opened (discovery, a page that expanded it) is not backed: it is
    /// reached through a bounded window, and nothing keeps watching it when that window closes.
    pub fn backs_list(&self, connection: &Entity<Connection>, cx: &App) -> bool {
        let server = &connection.read(cx).server;
        let Some(cluster) = &server.cluster else {
            return true;
        };
        self.list
            .graphs
            .iter()
            .any(|entry| matches!(&entry.address.at, At::Cluster(held) if held.is(cluster)))
            || self
                .operator
                .managed()
                .iter()
                .any(|target| target.cluster.is(cluster))
    }

    /// Brings the control planes and the connections in line with the list and the sources:
    /// every control plane they name is held, and every server origin and cluster they offer
    /// has its connection, with the graphs known on it. A server no longer named leaves the list
    /// of connections; a window open on it keeps its connection.
    fn sync(&mut self, cx: &mut Context<Self>) {
        self.sync_planes(cx);
        let mut servers: Vec<(String, Vec<String>)> = Vec::new();
        let mut known = |url: &str, graph: Option<&str>| {
            let at = match servers.iter_mut().find(|(held, _)| held == url) {
                Some((_, graphs)) => graphs,
                None => {
                    servers.push((url.to_owned(), Vec::new()));
                    &mut servers.last_mut().expect("just pushed").1
                }
            };
            if let Some(graph) = graph
                && !at.iter().any(|held| held == graph)
            {
                at.push(graph.to_owned());
            }
        };
        for entry in &self.list.graphs {
            if let At::Server(url) = &entry.address.at {
                known(url, Some(&entry.address.graph));
            }
        }
        for target in self.operator.servers() {
            known(&target.endpoint, target.default_graph.as_deref());
        }
        for url in &self.added_servers {
            known(url, None);
        }
        self.connections.retain(|connection| {
            let server = &connection.read(cx).server;
            server.source != ServerSource::Url || servers.iter().any(|(url, _)| *url == server.url)
        });
        for (url, graphs) in servers {
            let connection = self.server_connection(&url, cx);
            if let Some(connection) = connection {
                connection.update(cx, |connection, _| {
                    for graph in &graphs {
                        connection.remember_graph(graph);
                    }
                });
            }
        }
        let mut clusters: Vec<(ClusterIdentity, String, String, Option<String>)> = Vec::new();
        for entry in &self.list.graphs {
            if let (At::Cluster(cluster), Some(endpoint)) = (&entry.address.at, &entry.endpoint) {
                let name = cluster_name(entry);
                clusters.push((
                    cluster.clone(),
                    endpoint.clone(),
                    name,
                    Some(entry.address.graph.clone()),
                ));
            }
        }
        for target in self.operator.managed() {
            if let Some(endpoint) = target.endpoint {
                clusters.push((target.cluster, endpoint, target.name, target.default_graph));
            }
        }
        for (cluster, endpoint, name, graph) in clusters {
            if let Some(connection) = self.cluster_connection(&cluster, &endpoint, &name, cx)
                && let Some(graph) = graph
            {
                connection.update(cx, |connection, _| connection.remember_graph(&graph));
            }
        }
        self.learn_cluster_names(cx);
    }

    /// Holds one control plane per route the setting, the operator file's profiles, the list
    /// and the person name; one no longer named is retired, its
    /// sign-in left in the keychain for the next launch.
    fn sync_planes(&mut self, cx: &mut Context<Self>) {
        let mut routes: Vec<String> = Vec::new();
        let mut name = |route: &str| {
            let route = graph_list::canonical(route).unwrap_or_else(|| route.to_owned());
            if !route.is_empty() && !routes.contains(&route) {
                routes.push(route);
            }
        };
        for route in self.operator.control_planes() {
            name(&route);
        }
        for entry in &self.list.graphs {
            if let Some(route) = entry.address.at.route() {
                name(route);
            }
        }
        for route in &self.added_routes {
            name(route);
        }
        // The default last, as the sidebar shows it.
        if !self.default_route.is_empty() {
            routes.retain(|route| *route != self.default_route);
            routes.push(self.default_route.clone());
        }
        let mut gone = Vec::new();
        self.control_planes.retain(|plane| {
            let stays = routes.contains(&plane.read(cx).route);
            if !stays {
                gone.push(plane.clone());
            }
            stays
        });
        for plane in gone {
            plane.update(cx, |plane, cx| plane.retire(cx));
        }
        let mut ordered = Vec::new();
        for route in routes {
            let plane = match self
                .control_planes
                .iter()
                .find(|plane| plane.read(cx).route == route)
            {
                Some(plane) => plane.clone(),
                None => {
                    let context = self.sign_in.clone();
                    let held = route.clone();
                    let plane = cx.new(|cx| ControlPlane::new(held, context, cx));
                    self.watch_plane(&plane, cx);
                    plane
                }
            };
            let default = route == self.default_route;
            plane.update(cx, |plane, cx| {
                plane.set_default(default, cx);
            });
            ordered.push(plane);
        }
        self.control_planes = ordered;
    }

    /// Watches `plane` for a sign-in, which every managed cluster of it that held back the
    /// plane's data token takes up: one sign-in serves every organization's clusters (spec 021).
    fn watch_plane(&mut self, plane: &Entity<ControlPlane>, cx: &mut Context<Self>) {
        let held: Vec<EntityId> = self
            .control_planes
            .iter()
            .map(|plane| plane.entity_id())
            .collect();
        self.plane_watches
            .retain(|(id, _)| held.contains(id) || *id == plane.entity_id());
        let watch = cx.observe(plane, |this, plane, cx| {
            this.learn_cluster_names(cx);
            if !plane.read(cx).holds_sign_in() {
                return;
            }
            for connection in this.connections.clone() {
                connection.update(cx, |connection, cx| connection.take_plane_sign_in(cx));
            }
        });
        self.plane_watches.push((plane.entity_id(), watch));
    }

    /// Names each cluster of the list as its control plane does (spec 053): from the control
    /// plane's lists of clusters once it has read them, else by reading the cluster once a sign-in
    /// is held, once a run. The name is kept in the list and is the connection's, so a cluster is
    /// called one thing everywhere, never a graph's or a target's name.
    pub fn learn_cluster_names(&mut self, cx: &mut Context<Self>) {
        let mut learned: Vec<(ClusterIdentity, String)> = Vec::new();
        let mut organizations: Vec<(ClusterIdentity, String)> = Vec::new();
        for entry in &self.list.graphs {
            let At::Cluster(cluster) = &entry.address.at else {
                continue;
            };
            let Some(plane) = self.plane_at(&cluster.route, cx) else {
                continue;
            };
            if let Some(Organizations::Listed(listed)) = plane.read(cx).organizations()
                && let Some(name) = listed
                    .iter()
                    .find(|summary| summary.organization_id == cluster.organization)
                    .and_then(|summary| summary.name.clone())
            {
                organizations.push((cluster.clone(), name));
            }
            if let Some(Listing::Listed(listed)) = plane.read(cx).listing(&cluster.organization)
                && let Some(view) = listed.data.clusters.iter().find(|view| {
                    view.cluster_id == cluster.cluster_id && view.incarnation == cluster.incarnation
                })
            {
                learned.push((cluster.clone(), view.name.clone()));
            }
        }
        for (cluster, name) in learned {
            self.name_cluster(&cluster, Some(&name), None, cx);
        }
        for (cluster, name) in organizations {
            self.name_cluster(&cluster, None, Some(&name), cx);
        }
        for entry in self.list.graphs.clone() {
            let At::Cluster(cluster) = entry.address.at else {
                continue;
            };
            if entry.cluster_name.is_some() || self.naming.contains(&cluster.cluster_id) {
                continue;
            }
            let Some(plane) = self.plane_at(&cluster.route, cx) else {
                continue;
            };
            let Some(read) =
                plane
                    .read(cx)
                    .read_cluster(&cluster.organization, &cluster.cluster_id, cx)
            else {
                continue;
            };
            let organization = plane
                .read(cx)
                .read_organization_name(&cluster.organization, cx);
            self.naming.insert(cluster.cluster_id.clone());
            cx.spawn(async move |this, cx| {
                let read = read.await;
                let organization = match organization {
                    Some(organization) => organization.await,
                    None => None,
                };
                this.update(cx, |this, cx| {
                    let answer = read.into_current(plane.read(cx));
                    let name = match answer {
                        Some(Ok(answer))
                            if answer.data.cluster.cluster_id == cluster.cluster_id
                                && answer.data.cluster.incarnation == cluster.incarnation =>
                        {
                            Some(answer.data.cluster.name)
                        }
                        _ => None,
                    };
                    this.name_cluster(&cluster, name.as_deref(), organization.as_deref(), cx);
                })
                .ok();
            })
            .detach();
        }
    }

    /// Names `cluster` `name`, and its organization `organization`, in the list and on its
    /// connection; what is `None` stays as it was.
    fn name_cluster(
        &mut self,
        cluster: &ClusterIdentity,
        name: Option<&str>,
        organization: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        for entry in &mut self.list.graphs {
            if !matches!(&entry.address.at, At::Cluster(held) if held.is(cluster)) {
                continue;
            }
            if let Some(name) = name
                && entry.cluster_name.as_deref() != Some(name)
            {
                entry.cluster_name = Some(name.to_owned());
                changed = true;
            }
            if let Some(organization) = organization
                && entry.organization_name.as_deref() != Some(organization)
            {
                entry.organization_name = Some(organization.to_owned());
                changed = true;
            }
        }
        let Some(name) = name else {
            if changed {
                self.save();
                cx.notify();
            }
            return;
        };
        for connection in &self.connections {
            let named = {
                let server = &connection.read(cx).server;
                server.cluster.as_ref().is_some_and(|held| held.is(cluster)) && server.name != name
            };
            if named {
                connection.update(cx, |connection, cx| {
                    connection.server.name = name.to_owned();
                    cx.notify();
                });
            }
        }
        if changed {
            self.save();
            cx.notify();
        }
    }

    /// What the person calls `cluster`'s organization: its name as its control plane lists it
    /// now, else as the list kept it, else its id.
    pub fn organization_name(&self, cluster: &ClusterIdentity, cx: &App) -> String {
        if let Some(plane) = self.plane_at(&cluster.route, cx)
            && let Some(Organizations::Listed(listed)) = plane.read(cx).organizations()
            && let Some(name) = listed
                .iter()
                .find(|summary| summary.organization_id == cluster.organization)
                .and_then(|summary| summary.name.clone())
        {
            return name;
        }
        self.list
            .graphs
            .iter()
            .filter(|entry| matches!(&entry.address.at, At::Cluster(held) if held.is(cluster)))
            .find_map(|entry| entry.organization_name.clone())
            .unwrap_or_else(|| cluster.organization.clone())
    }

    /// The control plane at `route`, when Studio holds one there.
    pub fn plane_at(&self, route: &str, cx: &App) -> Option<Entity<ControlPlane>> {
        let route = graph_list::canonical(route)?;
        self.control_planes
            .iter()
            .find(|plane| plane.read(cx).route == route)
            .cloned()
    }

    fn add_connection(
        &mut self,
        entry: ServerEntry,
        token: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<Entity<Connection>, String> {
        let connection =
            Connection::new(entry, token, self.http.clone()).map_err(|error| error.to_string())?;
        let connection = cx.new(|_| connection);
        self.connections.push(connection.clone());
        Ok(connection)
    }

    /// The connection to the server at `url`, made when there is none: its credential is a
    /// sign-in it offers, else the token kept for it in Studio's keychain, asked for when there
    /// is none (spec 053, Credentials). One per origin: one identity per server.
    pub fn server_connection(
        &mut self,
        url: &str,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Connection>> {
        let url = graph_list::canonical(url)?;
        if let Some(held) = self.connections.iter().find(|connection| {
            let server = &connection.read(cx).server;
            server.cluster.is_none() && server.url == url
        }) {
            return Some(held.clone());
        }
        let entry = ServerEntry {
            name: graph_list::server_name(&url),
            url: url.clone(),
            source: ServerSource::Url,
            known_graphs: Vec::new(),
            cluster: None,
        };
        let source = self.sign_in.as_ref().map(|context| {
            Arc::new(KeptToken {
                keychain: context.keychain.clone(),
                origin: url.clone(),
            }) as Arc<dyn crate::token::TokenSource>
        });
        let connection = Connection::new(entry, None, self.http.clone())
            .ok()?
            .with_sign_in(self.sign_in.clone())
            .with_token_source(source);
        let connection = cx.new(|_| connection);
        self.connections.push(connection.clone());
        cx.notify();
        Some(connection)
    }

    /// The connection to the managed cluster `cluster` at `endpoint`, named `name`: the one
    /// held, else one opened from its control plane, whose data token the control plane gives
    /// (rule 1). `None` when Studio holds no control plane at its route.
    pub fn cluster_connection(
        &mut self,
        cluster: &ClusterIdentity,
        endpoint: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Connection>> {
        let endpoint = graph_list::canonical(endpoint)?;
        if let Some(held) = self.connections.iter().find(|connection| {
            let server = &connection.read(cx).server;
            server.url == endpoint && server.cluster.as_ref().is_some_and(|held| held.is(cluster))
        }) {
            return Some(held.clone());
        }
        let plane = self.plane_at(&cluster.route, cx)?;
        self.cluster_connection_on(&plane, cluster, &endpoint, name, cx)
    }

    /// [`Self::cluster_connection`], made on `plane`.
    fn cluster_connection_on(
        &mut self,
        plane: &Entity<ControlPlane>,
        cluster: &ClusterIdentity,
        endpoint: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Connection>> {
        let endpoint = graph_list::canonical(endpoint)?;
        if let Some(held) = self.connections.iter().find(|connection| {
            let server = &connection.read(cx).server;
            server.url == endpoint && server.cluster.as_ref().is_some_and(|held| held.is(cluster))
        }) {
            return Some(held.clone());
        }
        let handle = plane.read(cx).handle()?;
        let cluster = ClusterIdentity {
            route: plane.read(cx).route.clone(),
            ..cluster.clone()
        };
        let source = Arc::new(ControlTokenSource::of_plane(
            cluster.organization.clone(),
            handle,
            cluster.cluster_id.clone(),
            cluster.incarnation.clone(),
            endpoint.clone(),
        ));
        let entry = ServerEntry {
            name: name.to_owned(),
            url: endpoint,
            source: ServerSource::ControlPlane,
            known_graphs: Vec::new(),
            cluster: Some(cluster),
        };
        let connection = Connection::new(entry, None, self.http.clone())
            .ok()?
            .with_token_source(Some(source.clone()));
        let connection = cx.new(|cx| {
            cx.subscribe(
                plane,
                move |connection: &mut Connection, _, _: &PlaneSignInChanged, cx| {
                    source.forget_refusal();
                    connection.plane_sign_in_changed(cx);
                },
            )
            .detach();
            connection
        });
        self.connections.push(connection.clone());
        cx.notify();
        Some(connection)
    }

    /// The connection of `cluster`, which its control plane listed in `organization`: `None`
    /// without a data endpoint, or a control plane Studio cannot sign in to here.
    pub fn open_cluster(
        &mut self,
        plane: &Entity<ControlPlane>,
        organization: &str,
        cluster: &control_client::ClusterView,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Connection>> {
        let endpoint = cluster.data_endpoint.clone()?;
        let identity = ClusterIdentity {
            route: plane.read(cx).route.clone(),
            organization: organization.to_owned(),
            cluster_id: cluster.cluster_id.clone(),
            incarnation: cluster.incarnation.clone(),
        };
        self.cluster_connection_on(plane, &identity, &endpoint, &cluster.name, cx)
    }

    /// The control plane, organization and `cluster_id` of `connection`'s cluster, when it is a
    /// managed cluster.
    pub fn control_cluster(
        &self,
        connection: &Entity<Connection>,
        cx: &App,
    ) -> Option<(Entity<ControlPlane>, String, String)> {
        let cluster = connection.read(cx).server.cluster.clone()?;
        let plane = self.plane_at(&cluster.route, cx)?;
        Some((plane, cluster.organization, cluster.cluster_id))
    }

    /// The connection that reaches `address`'s graph: its server's, or its cluster's at the
    /// endpoint the list keeps (`endpoint`). `None` for a cluster of a control plane Studio does
    /// not hold, or one with no endpoint known.
    pub fn connection_for(
        &mut self,
        address: &Address,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Connection>> {
        match &address.at {
            At::Server(url) => self.server_connection(url, cx),
            At::Cluster(cluster) => {
                if let Some(held) = self.connections.iter().find(|connection| {
                    connection
                        .read(cx)
                        .server
                        .cluster
                        .as_ref()
                        .is_some_and(|held| held.is(cluster))
                }) {
                    return Some(held.clone());
                }
                let entry = self.list.find(address)?;
                let endpoint = entry.endpoint.clone()?;
                let name = cluster_name(entry);
                self.cluster_connection(cluster, &endpoint, &name, cx)
            }
        }
    }

    /// Where a graph added on `connection` came from: the operator file's target offering it,
    /// else the control plane for a cluster, else added by hand.
    pub fn origin_for(&self, connection: &Entity<Connection>, cx: &App) -> Origin {
        let server = &connection.read(cx).server;
        let at = server.at();
        if let Some(origin) = self
            .operator
            .target_at(&at)
            .and_then(|name| self.operator.origin(&name))
        {
            return origin;
        }
        match server.source {
            ServerSource::ControlPlane => Origin::ControlPlane,
            ServerSource::Url | ServerSource::Environment => Origin::Manual,
        }
    }

    /// Adds `graph` on `connection` to the list, from where the connection came from
    /// ([`Self::origin_for`]), unless it is listed; its address either way. The environment's
    /// server is Studio's development server and adds nothing.
    pub fn add_graph(
        &mut self,
        connection: &Entity<Connection>,
        graph: &str,
        cx: &mut Context<Self>,
    ) -> Address {
        let server = connection.read(cx).server.clone();
        let address = Address::new(server.at(), graph);
        if server.source == ServerSource::Environment {
            return address;
        }
        let mut entry = Entry::new(address.clone(), self.origin_for(connection, cx));
        if server.cluster.is_some() {
            entry.endpoint = Some(server.url.clone());
        }
        self.add_entry(entry, cx);
        address
    }

    /// Names `graph` on `connection` to be opened without listing it: a graph typed by its ID on
    /// a server that lists none to the person's credential, which nothing says exists. Its
    /// address either way. The graph joins the list through [`Self::keep_tried`] once a window
    /// has read its schema, and is let go by [`Self::forget_tried`] when that fails, so a
    /// mistyped ID saves nothing. The environment's server adds nothing, as for
    /// [`Self::add_graph`].
    pub fn try_graph(
        &mut self,
        connection: &Entity<Connection>,
        graph: &str,
        cx: &mut Context<Self>,
    ) -> Address {
        let address = Address::new(connection.read(cx).server.at(), graph);
        if !self.list.contains(&address)
            && connection.read(cx).server.source != ServerSource::Environment
            && !self.tried.iter().any(|(held, _)| *held == address)
        {
            self.tried.push((address.clone(), connection.clone()));
        }
        address
    }

    /// The graph tried at `key` ([`Self::try_graph`]).
    pub fn tried(&self, key: &str) -> Option<Address> {
        self.tried
            .iter()
            .find(|(address, _)| address.key() == key)
            .map(|(address, _)| address.clone())
    }

    /// Lists the graph tried at `address`, which a window has opened: it exists.
    pub fn keep_tried(&mut self, address: &Address, cx: &mut Context<Self>) {
        let Some(at) = self.tried.iter().position(|(held, _)| held == address) else {
            return;
        };
        let (address, connection) = self.tried.remove(at);
        self.add_graph(&connection, &address.graph, cx);
    }

    /// Lets go of the graph tried at `address`: it did not open, or nothing waits for it.
    pub fn forget_tried(&mut self, address: &Address) {
        self.tried.retain(|(held, _)| held != address);
    }

    /// Adds `entry` to the list, unless its address is listed, and writes the list. Whether it
    /// was added.
    pub fn add_entry(&mut self, entry: Entry, cx: &mut Context<Self>) -> bool {
        if !self.list.add(entry) {
            return false;
        }
        self.save();
        self.sync(cx);
        cx.notify();
        true
    }

    /// Removes the graph at `address` from the list and writes it. Only the registry's tests
    /// use it: Studio takes no graph out of the list (hiding is the picker's, and clearing a
    /// local workspace leaves the list alone, spec 067), so what a source stopped offering is
    /// marked and kept.
    #[cfg(test)]
    pub fn remove_entry(&mut self, address: &Address, cx: &mut Context<Self>) -> Option<Entry> {
        let removed = self.list.remove(address)?;
        self.save();
        self.sync(cx);
        cx.notify();
        Some(removed)
    }

    /// Names the graph at `address` `label`, or by its id and server again with none.
    pub fn set_label(&mut self, address: &Address, label: Option<String>, cx: &mut Context<Self>) {
        if let Some(entry) = self.list.entry_mut(address) {
            entry.label = label.filter(|label| !label.trim().is_empty());
            self.save();
            cx.notify();
        }
    }

    /// What a source found changed for the graph at `address`, while the person has not kept it
    /// as it is (spec 053, When a source changes).
    pub fn drift(&self, address: &Address, cx: &App) -> Option<Drift> {
        let entry = self.list.find(address)?;
        if let Some(drift) = self.operator.drift(entry) {
            return Some(drift);
        }
        let (Origin::ControlPlane, At::Cluster(cluster)) = (&entry.origin, &entry.address.at)
        else {
            return None;
        };
        let plane = self.plane_at(&cluster.route, cx)?;
        let Some(Listing::Listed(listed)) = plane.read(cx).listing(&cluster.organization) else {
            return None;
        };
        let found = listed
            .data
            .clusters
            .iter()
            .find(|listed| listed.cluster_id == cluster.cluster_id)?;
        if found.incarnation == cluster.incarnation {
            return None;
        }
        let drift = Drift::Remade {
            incarnation: found.incarnation.clone(),
        };
        (entry.kept.as_deref() != Some(drift.kept().as_str())).then_some(drift)
    }

    /// Keeps the graph at `address` as it is over the change its source made: the mark stays
    /// away until the source changes again.
    pub fn keep_entry(&mut self, address: &Address, cx: &mut Context<Self>) {
        let Some(drift) = self.drift(address, cx) else {
            return;
        };
        if let Some(entry) = self.list.entry_mut(address) {
            entry.kept = Some(drift.kept());
            self.save();
            cx.notify();
        }
    }

    /// Takes the address the operator file now gives the graph at `address`: the entry moves
    /// there, and the old and new addresses are answered, so the caller moves what Studio saved
    /// of the graph with it. `None` when there is no such change, or a graph is listed there.
    pub fn update_entry(
        &mut self,
        address: &Address,
        cx: &mut Context<Self>,
    ) -> Option<(Address, Address)> {
        let Some(Drift::Moved(to)) = self.drift(address, cx) else {
            return None;
        };
        if self.list.contains(&to) {
            return None;
        }
        let entry = self.list.entry_mut(address)?;
        entry.address = to.clone();
        entry.kept = None;
        if matches!(to.at, At::Server(_)) {
            entry.endpoint = None;
        }
        self.save();
        self.sync(cx);
        // A token is kept per address: the new one's question says why it asks again.
        if let (At::Server(from), At::Server(_)) = (&address.at, &to.at)
            && let Some(connection) = self.connection_for(&to, cx)
        {
            let from = from.clone();
            connection.update(cx, |connection, cx| {
                connection.readdressed_from = Some(from);
                cx.notify();
            });
        }
        cx.notify();
        Some((address.clone(), to))
    }

    /// Writes the list to `graphs.json`, in turn on the write thread.
    fn save(&self) {
        let Some(path) = &self.list_path else {
            return;
        };
        studio_settings::write_atomic_in_turn(
            path.clone(),
            self.list.to_text().into_bytes(),
            studio_settings::Access::Private,
        );
    }

    /// What answers at the address typed, for Add by address, trying each URL it reads as in
    /// turn ([`graph_list::typed_addresses`]): an Omnigraph server, when its `/healthz` answers
    /// with the contract header (a refusal, or another contract, still says it is one); else, at
    /// an `https://` address read only one way, a control plane, whose sign-in Studio offers
    /// next; else why neither.
    pub fn probe_address(&self, text: &str, cx: &App) -> Task<Result<Found, String>> {
        let urls = graph_list::typed_addresses(text);
        if urls.is_empty() {
            return Task::ready(Err(format!("“{text}” is not an address.")));
        }
        let http = self.http.clone();
        cx.background_spawn(async move {
            let mut why = String::new();
            for url in &urls {
                let client = match graph_client::GraphClient::new(url, None, http.clone()) {
                    Ok(client) => client,
                    Err(error) => {
                        why = error.to_string();
                        continue;
                    }
                };
                // Only the contract header says an answer is an Omnigraph server's: a refusal
                // and another contract carry it, and a success must too.
                let answer = match client.health().await {
                    Ok(health) if health.contract.is_none() => Err(
                        "it answers, but not as an Omnigraph server: no contract header".to_owned(),
                    ),
                    Ok(_)
                    | Err(graph_client::ReadError::Refused(_))
                    | Err(graph_client::ReadError::ContractMismatch { served: Some(_) }) => Ok(()),
                    Err(error) => Err(error.to_string()),
                };
                match answer {
                    Ok(()) => return Ok(Found::Server(url.clone())),
                    Err(error) => {
                        if control_plane::is_control_plane(http.clone(), url).await {
                            return Ok(Found::ControlPlane(url.clone()));
                        }
                        why = format!(
                            "Neither an Omnigraph server nor a control plane answers at {url}: \
                             {error}"
                        );
                    }
                }
            }
            Err(why)
        })
    }

    /// Holds the control plane at `route` for this run, as the person added it by its address:
    /// it offers its sign-in, then its clusters.
    pub fn add_control_plane(
        &mut self,
        route: &str,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ControlPlane>> {
        let route = graph_list::canonical(route)?;
        if !self.added_routes.contains(&route) {
            self.added_routes.push(route.clone());
        }
        self.sync(cx);
        cx.notify();
        self.plane_at(&route, cx)
    }

    /// Holds the server at `url` for this run, as the person added it by its address: picking it
    /// lists its graphs.
    pub fn add_server(&mut self, url: &str, cx: &mut Context<Self>) -> Option<Entity<Connection>> {
        let url = graph_list::canonical(url)?;
        if !self.added_servers.contains(&url) {
            self.added_servers.push(url.clone());
        }
        let connection = self.server_connection(&url, cx);
        cx.notify();
        connection
    }

    /// Whether a source on this computer offers the server at `url`: the operator file's server
    /// targets, a graph in the list, or one added by its address (spec 053, Resolving a link,
    /// rule 3).
    pub fn offers_server(&self, url: &str) -> bool {
        let Some(url) = graph_list::canonical(url) else {
            return false;
        };
        self.operator
            .servers()
            .iter()
            .any(|target| target.endpoint == url)
            || self.added_servers.contains(&url)
            || self
                .list
                .graphs
                .iter()
                .any(|entry| entry.address.at == At::Server(url.clone()))
    }

    /// Keeps `token` for `connection`'s server in Studio's keychain, and connects with it. The
    /// token is used at once; a keychain that would not keep it is said, and the token lasts the
    /// run.
    pub fn keep_token(
        &mut self,
        connection: &Entity<Connection>,
        token: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let token = token.trim().to_owned();
        let origin = connection.read(cx).server.url.clone();
        let kept = self
            .sign_in
            .as_ref()
            .map(|context| server_token::keep(context.keychain.as_ref(), &origin, &token));
        connection.update(cx, |connection, cx| connection.set_token(Some(token), cx));
        cx.background_spawn(async move {
            match kept {
                Some(kept) => kept.await.map_err(|error| {
                    format!("The keychain did not keep the token, which lasts until Studio quits: {error}")
                }),
                None => Ok(()),
            }
        })
    }

    /// The environment's server, for development, by its name.
    pub fn find(&self, name: &str, cx: &App) -> Option<Entity<Connection>> {
        self.connections
            .iter()
            .find(|connection| {
                let server = &connection.read(cx).server;
                server.source == ServerSource::Environment && server.name == name
            })
            .cloned()
    }

    /// Each graph of the list on `connection`'s server or cluster, by address.
    pub fn entries_on(&self, connection: &Entity<Connection>, cx: &App) -> Vec<Entry> {
        let at = connection.read(cx).server.at();
        self.list
            .graphs
            .iter()
            .filter(|entry| entry.address.at == at)
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests;
