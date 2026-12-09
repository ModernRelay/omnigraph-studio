//! The palette's Graphs scope (spec 053, Finding a graph): the graphs of the person's list and
//! those the sources offer, in the palette's own rows, and under them the chosen graph's panel.
//!
//! The scope shows one of three [`View`]s. Graphs lists the list's entries, each named by its
//! label or id and where it lives ("Organization · cluster", or a server's host), and marked only
//! when it needs the person: the same decision a graph's page makes
//! ([`open_failure::connection_failure`]), or a source that changed ([`Drift`]). Add lists the
//! graphs each source offers that the list does not hold, under the source (a control plane, the
//! operator file, a server Studio reaches), and looks at what answers at an address typed.
//! Clusters lists each signed in control plane's organizations, their clusters and a cluster's
//! graphs.
//!
//! ↵ opens a graph (added first when offered) in this window and ⌘↵ in a window of its own; the
//! panel holds what fixes a graph that needs the person, or its name and removal.

use std::collections::HashSet;

use control_client::{ClusterView, ControlError, Remedy};
use editor::Editor;
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, Focusable, SharedString, Subscription, Task,
    Window,
};
use graph_store::graph_list::{self, Address, At, Drift, Entry, Origin};
use graph_store::{
    ClusterIdentity, Connection, ConnectionRegistry, ConnectionWatch, ControlPlane, Found, Listing,
    Organizations, ServerSource,
};
use studio_actions::workspace::{OpenListedGraph, RemoveListedGraph, UpdateListedGraph};
use studio_ui::ds::{self, Tipped as _, space};
use studio_workspace::open_failure::{self, Offer, OpenFailure, Place};
use ui::prelude::*;

use crate::matching::{Candidate, Group};
use crate::{CommandPalette, Row};

/// What a graph of the list needs of the person before it opens: its row's mark and its panel.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Need {
    /// What its server or cluster refuses or lacks, as the graph's page says it.
    Failure(OpenFailure),
    /// Its source changed: the operator file moved or dropped its target, or the cluster was made
    /// again.
    Changed(Drift),
}

impl Need {
    /// The row's mark: a few words, only for what the person can act on.
    pub(crate) fn mark(&self) -> &'static str {
        match self {
            Need::Failure(failure) => {
                match failure {
                    OpenFailure::PlaneSignedOut
                    | OpenFailure::ServerSignIn { waiting: false, .. } => "Sign in",
                    OpenFailure::PlaneSigningIn
                    | OpenFailure::ServerSignIn { waiting: true, .. } => "Signing in",
                    OpenFailure::NoAccess { .. } | OpenFailure::PlaneRefused { .. } => "No access",
                    OpenFailure::TokenNeeded => "Needs a token",
                    OpenFailure::TokenRefused => "Token refused",
                    OpenFailure::TokenNotReceived => "Token not received",
                    OpenFailure::NotFound { .. } => "Not found",
                    OpenFailure::Unavailable => "Unavailable",
                    OpenFailure::NeedsRecovery => "Needs recovery",
                    OpenFailure::Unreachable { .. } => "Not answering",
                    OpenFailure::Unreadable => "Can't be read",
                }
            }
            Need::Changed(Drift::Moved(_)) => "Address changed",
            Need::Changed(Drift::Gone) => "Gone from config",
            Need::Changed(Drift::Remade { .. }) => "Cluster made again",
        }
    }
}

/// What the Graphs scope lists: one at a time, each reached by a row of the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum View {
    /// The list's graphs.
    Graphs,
    /// What each source offers to add, and the address typed.
    Add,
    /// Each signed in control plane's organizations and their clusters.
    Clusters,
}

impl View {
    /// The words of the row that shows it, and its row key.
    fn row(self, typed: &str) -> (String, &'static str) {
        match self {
            View::Graphs => ("All graphs".into(), "show:graphs"),
            View::Add if looks_like_address(typed) => (format!("Add {typed}…"), "show:add"),
            View::Add => ("Add a graph…".into(), "show:add"),
            View::Clusters => ("Browse clusters by organization".into(), "show:clusters"),
        }
    }

    /// What the search field asks for while it shows.
    pub(crate) fn placeholder(self) -> Option<&'static str> {
        match self {
            View::Add => Some("Paste a server's or a control plane's address…"),
            View::Graphs | View::Clusters => None,
        }
    }
}

/// One row of the Graphs scope.
#[derive(Clone)]
pub(crate) enum GraphRow {
    /// A graph of the list.
    Listed {
        address: Address,
        name: String,
        place: Place,
        need: Option<Need>,
        connection: Option<Entity<Connection>>,
        /// Where it came from, as the panel says it.
        origin: String,
        /// This window shows it.
        here: bool,
    },
    /// A graph a source offers that the list does not hold, under its source ("From …"): ↵ adds
    /// it and opens it.
    Offered { entry: Entry, source: String },
    /// A server added by its address that cannot list its graphs yet, under its source: its
    /// panel holds what it needs, a token or a sign-in, as a listed graph's does.
    Server {
        connection: Entity<Connection>,
        place: Place,
        failure: OpenFailure,
        source: String,
    },
    /// The text typed in Add, when it reads as an address: ↵ looks at what answers there.
    AddAddress { url: String },
    /// A control plane Studio holds with no sign-in: ↵ signs in.
    SignIn { plane: Entity<ControlPlane> },
    /// Shows another view of the scope.
    Show(View),
    /// The recipe for a graph on this computer, while the list is empty (spec 029).
    Local,
    /// A cluster of an organization: ↵ shows or hides its graphs; its panel copies its links.
    Cluster {
        plane: Entity<ControlPlane>,
        organization: String,
        organization_name: String,
        cluster: ClusterView,
        /// How it is shown: its state, and the operator file's target that names it.
        shown: crate::organizations::ClusterRow,
        expanded: bool,
    },
    /// What an organization's place in By cluster says instead of clusters: none yet, a read
    /// that failed, a sign-in in no organization, clusters purged. The cases are data: its words,
    /// the CLI command that helps, and whether Omnigraph Cloud's waitlist is offered.
    Note {
        organization_name: String,
        says: String,
        command: Option<String>,
        waitlist: bool,
        /// What ends it, when the person can: ↵ runs it.
        act: Option<NoteAct>,
    },
    /// A graph of a cluster shown: ↵ adds it when it is not listed, and opens it.
    ClusterGraph {
        plane: Entity<ControlPlane>,
        organization: String,
        organization_name: String,
        cluster: ClusterView,
        graph: String,
        listed: bool,
    },
}

/// What a note's row runs: what ends a failed read, by who can end it ([`Remedy`]).
#[derive(Clone)]
pub(crate) struct NoteAct {
    pub(crate) plane: Entity<ControlPlane>,
    pub(crate) label: &'static str,
    /// Signs in (again, or as another account); else reads the organizations again.
    pub(crate) sign_in: bool,
}

impl NoteAct {
    /// What ends `error` from `plane`, when the person can: sign in, sign in as another account,
    /// or read again. One an admin or the operator ends is said in the note, with nothing to run.
    pub(crate) fn ending(plane: &Entity<ControlPlane>, error: &ControlError) -> Option<Self> {
        let (label, sign_in) = match error.remedy() {
            Remedy::SignIn => ("Sign in", true),
            Remedy::AnotherAccount => ("Sign in with another account", true),
            Remedy::TryAgain => ("Try again", false),
            Remedy::OrganizationAdmin | Remedy::PlaneOperator | Remedy::Gone => return None,
        };
        Some(Self {
            plane: plane.clone(),
            label,
            sign_in,
        })
    }

    fn run(&self, cx: &mut App) {
        self.plane.update(cx, |plane, cx| {
            if self.sign_in {
                plane.sign_in(cx);
            } else {
                plane.read_clusters(cx);
            }
        });
    }
}

impl GraphRow {
    /// What titles the row's group, in place of its kind's heading: a cluster's organization,
    /// an offered graph's source, and in Add the control plane a sign-in is for.
    pub(crate) fn title(&self, view: View, cx: &App) -> Option<SharedString> {
        match self {
            GraphRow::Offered { source, .. } | GraphRow::Server { source, .. } => {
                Some(source.clone().into())
            }
            GraphRow::SignIn { plane } if view == View::Add => {
                Some(format!("From {}", plane.read(cx).name()).into())
            }
            GraphRow::Show(View::Graphs) if view == View::Add => Some("Add a graph".into()),
            GraphRow::Cluster {
                organization_name, ..
            }
            | GraphRow::ClusterGraph {
                organization_name, ..
            }
            | GraphRow::Note {
                organization_name, ..
            } => Some(organization_name.clone().into()),
            _ => None,
        }
    }

    /// Its tile's icon.
    pub(crate) fn icon(&self) -> IconName {
        match self {
            GraphRow::Server { .. } => IconName::Server,
            GraphRow::Listed { place, .. } => match place {
                Place::Cluster { .. } => IconName::Public,
                Place::Server { .. } => IconName::Server,
            },
            GraphRow::Offered { .. } | GraphRow::Show(View::Add) => IconName::Plus,
            GraphRow::AddAddress { .. } => IconName::MagnifyingGlass,
            GraphRow::SignIn { .. } => IconName::UserCheck,
            GraphRow::Show(View::Clusters) => IconName::ListTree,
            GraphRow::Local => IconName::Terminal,
            GraphRow::Show(View::Graphs) => IconName::ArrowLeft,
            GraphRow::Cluster { expanded, .. } => {
                if *expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                }
            }
            GraphRow::ClusterGraph { .. } => IconName::Blocks,
            GraphRow::Note { .. } => IconName::Info,
        }
    }

    /// Whether it is a graph or a cluster, which a count of matches counts; the others are ways
    /// on (a view, a sign-in, the address typed, a note).
    pub(crate) fn is_result(&self) -> bool {
        matches!(
            self,
            GraphRow::Listed { .. }
                | GraphRow::Offered { .. }
                | GraphRow::Server { .. }
                | GraphRow::Cluster { .. }
                | GraphRow::ClusterGraph { .. }
        )
    }

    /// What its end says: a mark, a source, or what ↵ does.
    pub(crate) fn end(&self) -> (String, bool) {
        match self {
            GraphRow::Listed { need, here, .. } => match need {
                Some(need) => (need.mark().to_owned(), true),
                None if *here => ("This window".into(), false),
                None => (String::new(), false),
            },
            GraphRow::Offered { .. } => ("Add".into(), false),
            GraphRow::Server { failure, .. } => {
                (Need::Failure(failure.clone()).mark().to_owned(), true)
            }
            GraphRow::AddAddress { .. } => ("Look up".into(), false),
            GraphRow::SignIn { .. } => ("Sign in".into(), false),
            GraphRow::Show(_) | GraphRow::Local => (String::new(), false),
            GraphRow::Cluster { shown, .. } => (shown.meta.clone(), false),
            GraphRow::Note { .. } => (String::new(), false),
            GraphRow::ClusterGraph { listed, .. } => (
                if *listed {
                    "In your graphs".into()
                } else {
                    "Add".into()
                },
                false,
            ),
        }
    }
}

/// A connection that needs the person, as a row's panel acts on it: a listed graph's, or a
/// server's added by its address that cannot list its graphs yet.
struct Failing {
    connection: Option<Entity<Connection>>,
    at: At,
    /// The graph the row is for; none on a server's own row.
    address: Option<Address>,
    place: Place,
    failure: Option<OpenFailure>,
}

impl GraphRow {
    /// What its panel's offers act on, for a row whose connection can need the person.
    fn failing(&self, cx: &App) -> Option<Failing> {
        match self {
            GraphRow::Listed {
                address,
                place,
                need,
                connection,
                ..
            } => Some(Failing {
                connection: connection.clone(),
                at: address.at.clone(),
                address: Some(address.clone()),
                place: place.clone(),
                failure: match need {
                    Some(Need::Failure(failure)) => Some(failure.clone()),
                    _ => None,
                },
            }),
            GraphRow::Server {
                connection,
                place,
                failure,
                ..
            } => Some(Failing {
                connection: Some(connection.clone()),
                at: connection.read(cx).server.at(),
                address: None,
                place: place.clone(),
                failure: Some(failure.clone()),
            }),
            _ => None,
        }
    }
}

/// Whether `failure` asks the person for something they can give from a panel: a token, a
/// sign-in, access. A server that does not answer, or answers with nothing to read, does not.
fn asks_the_person(failure: &OpenFailure) -> bool {
    !matches!(
        failure,
        OpenFailure::Unavailable
            | OpenFailure::NeedsRecovery
            | OpenFailure::Unreachable { .. }
            | OpenFailure::NotFound { .. }
            | OpenFailure::Unreadable
    )
}

/// What the Graphs scope keeps while the palette is open.
pub(crate) struct GraphsState {
    /// What the scope lists.
    pub(crate) view: View,
    /// The clusters whose graphs are shown, by row key.
    expanded: HashSet<String>,
    /// The token the chosen graph's server asks for.
    token: Entity<Editor>,
    /// The name typed for the chosen graph.
    label: Entity<Editor>,
    /// The graph whose removal the panel asks about, and its saved queries here.
    removing: Option<(Address, usize)>,
    /// The graph the panel names.
    naming: Option<Address>,
    /// What the last action in the panel said, and whether it went wrong.
    said: Option<(SharedString, bool)>,
    /// What answers at an address typed, while Studio looks.
    probing: Option<Task<()>>,
    /// The server a lookup found, highlighted once the rows are listed for the cleared text.
    answered: Option<String>,
    /// Keeps the health of each server and cluster listed checked while the palette shows it.
    watches: Vec<ConnectionWatch>,
    _subscriptions: Vec<Subscription>,
}

impl GraphsState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<CommandPalette>) -> Self {
        let token = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Token", window, cx);
            editor.set_masked(true, cx);
            editor
        });
        let label = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Name", window, cx);
            editor
        });
        let mut subscriptions = Vec::new();
        let mut watches = Vec::new();
        if let Some(registry) = ConnectionRegistry::try_global(cx) {
            subscriptions.push(cx.observe(&registry, |this, _, cx| this.refresh_graphs(cx)));
            let (connections, planes) = {
                let registry = registry.read(cx);
                (
                    registry.connections.clone(),
                    registry.control_planes.clone(),
                )
            };
            // Every server and cluster Studio holds is checked while the scope lists it, as a
            // start would leave one it reached for nothing yet.
            for connection in connections {
                watches.push(connection.update(cx, |c, cx| {
                    c.connect_if_idle(cx);
                    c.watch(cx)
                }));
                subscriptions.push(cx.observe(&connection, |this, _, cx| this.refresh_graphs(cx)));
            }
            for plane in planes {
                subscriptions.push(cx.observe(&plane, |this, _, cx| this.refresh_graphs(cx)));
            }
        }
        Self {
            view: View::Graphs,
            expanded: HashSet::new(),
            token,
            label,
            removing: None,
            naming: None,
            said: None,
            probing: None,
            answered: None,
            watches,
            _subscriptions: subscriptions,
        }
    }

    /// Whether one of the panel's fields has the keyboard.
    pub(crate) fn field_focused(&self, window: &Window, cx: &App) -> bool {
        self.token.focus_handle(cx).is_focused(window)
            || self.label.focus_handle(cx).is_focused(window)
    }
}

/// Whether a window has the graph at `address` open: it keeps its address, and its place in the
/// list, until it is closed (spec 053, Correction 16). Read from the workspaces themselves, so the
/// window handling the event counts too.
pub fn open_in_a_window(address: &Address, cx: &App) -> bool {
    studio_workspace::workspaces(cx)
        .into_iter()
        .any(|(workspace, _)| {
            workspace
                .read(cx)
                .open_graphs()
                .iter()
                .any(|(session, _)| session.read(cx).address == *address)
        })
}

/// Whether `plane` holds a sign-in, or has one: what lists its clusters, as a graph's page
/// decides it ([`open_failure::plane_failure`]).
fn signed_in(plane: &ControlPlane) -> bool {
    plane.holds_sign_in()
        || matches!(
            plane.sign_in_state(),
            graph_store::sign_in::SignIn::SignedIn { .. }
        )
}

/// The key of `cluster`'s row in `organization` of `plane`.
fn cluster_key(plane: &ControlPlane, organization: &str, cluster_id: &str) -> String {
    format!("cluster:{}/{organization}/{cluster_id}", plane.key())
}

/// What the person calls `organization` on `plane`.
fn organization_name(plane: Option<&ControlPlane>, organization: &str) -> String {
    plane
        .map(|plane| plane.organization_name(organization))
        .unwrap_or_else(|| organization.to_owned())
}

/// The name of the cluster `cluster` names: its connection's, else what its control plane listed,
/// else its id.
fn cluster_name(
    cluster: &ClusterIdentity,
    connection: Option<&Connection>,
    plane: Option<&ControlPlane>,
) -> String {
    if let Some(connection) = connection {
        return connection.server.name.clone();
    }
    if let Some(Listing::Listed(listed)) =
        plane.and_then(|plane| plane.listing(&cluster.organization))
        && let Some(found) = listed
            .data
            .clusters
            .iter()
            .find(|listed| listed.cluster_id == cluster.cluster_id)
    {
        return found.name.clone();
    }
    cluster.cluster_id.clone()
}

/// Where a graph at `at` lives, as a page and a row name it.
fn place_at(
    at: &At,
    entry: Option<&Entry>,
    connection: Option<&Connection>,
    registry: &ConnectionRegistry,
    cx: &App,
) -> Place {
    match at {
        At::Server(url) => Place::Server {
            host: graph_list::server_name(url),
            url: url.clone(),
        },
        At::Cluster(cluster) => {
            let plane = registry.plane_at(&cluster.route, cx);
            let plane = plane.as_ref().map(|plane| plane.read(cx));
            Place::Cluster {
                plane: plane.map(ControlPlane::name).unwrap_or_else(|| {
                    graph_store::control_plane::plane_name(&cluster.route, false)
                }),
                route: cluster.route.clone(),
                organization: entry
                    .and_then(|entry| entry.organization_name.clone())
                    .unwrap_or_else(|| organization_name(plane, &cluster.organization)),
                organization_id: cluster.organization.clone(),
                cluster: entry
                    .and_then(|entry| entry.cluster_name.clone())
                    .unwrap_or_else(|| cluster_name(cluster, connection, plane)),
            }
        }
    }
}

/// A row's place, as words: "Organization · cluster", or a server's host.
pub(crate) fn place_words(place: &Place) -> String {
    match place {
        Place::Cluster {
            organization,
            cluster,
            ..
        } => format!("{organization} · {cluster}"),
        Place::Server { host, .. } => host.clone(),
    }
}

/// Where an entry came from, as the panel says it.
fn origin_words(origin: &Origin, plane: Option<String>) -> String {
    match origin {
        Origin::Config { key, .. } => format!("The operator file's target {key}"),
        Origin::ControlPlane => plane.unwrap_or_else(|| "A control plane".into()),
        Origin::Link => "A link".into(),
        Origin::Manual => "Added by its address".into(),
    }
}

/// Whether `text` reads as an address to add: the one rule ([`graph_list::typed_addresses`])
/// the lookup takes it by.
fn looks_like_address(text: &str) -> bool {
    !graph_list::typed_addresses(text).is_empty()
}

/// The rows of the Graphs scope for the text typed, with their candidates.
pub(crate) fn rows(
    state: &GraphsState,
    text: &str,
    here: Option<&Address>,
    cx: &App,
) -> (Vec<GraphRow>, Vec<Candidate>) {
    let mut out: Vec<(GraphRow, Candidate)> = Vec::new();
    let Some(registry) = ConnectionRegistry::try_global(cx) else {
        return (Vec::new(), Vec::new());
    };
    let registry = registry.read(cx);
    let typed = text.trim();
    match state.view {
        View::Clusters => cluster_rows(state, registry, cx, &mut out),
        View::Graphs => graph_rows(registry, typed, here, cx, &mut out),
        View::Add => add_rows(registry, typed, cx, &mut out),
    }
    out.into_iter().unzip()
}

/// The row that shows `view`, in a group of `group`.
fn show_row(view: View, typed: &str, group: Group) -> (GraphRow, Candidate) {
    let (label, key) = view.row(typed);
    (
        GraphRow::Show(view),
        Candidate {
            label,
            key: key.into(),
            group,
        },
    )
}

/// A row for each control plane Studio holds with no sign-in.
fn sign_in_rows(registry: &ConnectionRegistry, cx: &App, out: &mut Vec<(GraphRow, Candidate)>) {
    for plane in &registry.control_planes {
        let p = plane.read(cx);
        if signed_in(p) {
            continue;
        }
        out.push((
            GraphRow::SignIn {
                plane: plane.clone(),
            },
            Candidate {
                label: format!("Sign in to {}", p.name()),
                key: format!("sign-in:{}", p.key()),
                group: Group::Way,
            },
        ));
    }
}

/// The rows Graphs lists: the list's graphs, a control plane to sign in to, and the ways to the
/// other views.
fn graph_rows(
    registry: &ConnectionRegistry,
    typed: &str,
    here: Option<&Address>,
    cx: &App,
    out: &mut Vec<(GraphRow, Candidate)>,
) {
    let connection_at = |at: &At| {
        registry
            .connections
            .iter()
            .find(|connection| connection.read(cx).server.at() == *at)
            .cloned()
    };
    for entry in registry.entries() {
        let address = &entry.address;
        let connection = connection_at(&address.at);
        let place = place_at(
            &address.at,
            Some(entry),
            connection.as_ref().map(|c| c.read(cx)),
            registry,
            cx,
        );
        let need = registry
            .drift(address, cx)
            .map(Need::Changed)
            .or_else(|| {
                connection
                    .as_ref()
                    .and_then(|c| open_failure::connection_failure(c.read(cx), cx))
                    .map(Need::Failure)
            })
            .or_else(|| match (&address.at, &connection) {
                // A cluster nothing has reached yet: its control plane's sign-in decides.
                (At::Cluster(cluster), None) => registry
                    .plane_at(&cluster.route, cx)
                    .filter(|plane| !signed_in(plane.read(cx)))
                    .map(|_| Need::Failure(OpenFailure::PlaneSignedOut)),
                _ => None,
            });
        let name = entry.label.clone().unwrap_or_else(|| address.graph.clone());
        let plane_name = match &address.at {
            At::Cluster(cluster) => registry
                .plane_at(&cluster.route, cx)
                .map(|plane| plane.read(cx).name()),
            At::Server(_) => None,
        };
        let candidate = Candidate {
            label: format!("{name} · {}", place_words(&place)),
            key: format!("graph:{}", address.key()),
            group: Group::Graph,
        };
        out.push((
            GraphRow::Listed {
                address: address.clone(),
                name,
                place,
                need,
                connection,
                origin: origin_words(&entry.origin, plane_name),
                here: here == Some(address),
            },
            candidate,
        ));
    }
    // Every list of graphs takes one order: by place, then by graph (spec 053).
    out.sort_by_cached_key(|(row, _)| match row {
        GraphRow::Listed { place, name, .. } => graph_list::order_key(&place_words(place), name),
        _ => Default::default(),
    });
    sign_in_rows(registry, cx, out);
    if registry
        .control_planes
        .iter()
        .any(|plane| signed_in(plane.read(cx)))
    {
        out.push(show_row(View::Clusters, typed, Group::Way));
    }
    if registry.entries().is_empty() {
        out.push((
            GraphRow::Local,
            Candidate {
                label: "Make a graph on this computer".into(),
                key: "local-graph".into(),
                group: Group::Way,
            },
        ));
    }
    out.push(show_row(View::Add, typed, Group::Way));
}

/// The rows Add lists: back to the graphs, the address typed, then what each source offers that
/// the list does not hold, under the source, and a control plane to sign in to.
fn add_rows(
    registry: &ConnectionRegistry,
    typed: &str,
    cx: &App,
    out: &mut Vec<(GraphRow, Candidate)>,
) {
    out.push(show_row(View::Graphs, typed, Group::Offer));
    if looks_like_address(typed) {
        out.push((
            GraphRow::AddAddress {
                url: typed.to_owned(),
            },
            Candidate {
                label: format!("Look up {typed}"),
                key: "add-address".into(),
                group: Group::Offer,
            },
        ));
    }
    let connection_at = |at: &At| {
        registry
            .connections
            .iter()
            .find(|connection| connection.read(cx).server.at() == *at)
            .cloned()
    };
    let config = || "From your config file".to_owned();
    let mut offered: Vec<(Entry, String)> = Vec::new();
    let mut servers: Vec<(GraphRow, Candidate)> = Vec::new();
    let operator = registry.operator();
    for target in operator.servers() {
        let (Some(graph), Some(origin)) =
            (target.default_graph.clone(), operator.origin(&target.name))
        else {
            continue;
        };
        if let Some(address) = Address::server(&target.endpoint, graph) {
            offered.push((Entry::new(address, origin), config()));
        }
    }
    for target in operator.managed() {
        let (Some(graph), Some(endpoint), Some(origin), Some(at)) = (
            target.default_graph.clone(),
            target.endpoint.clone(),
            operator.origin(&target.name),
            At::cluster(&target.cluster),
        ) else {
            continue;
        };
        let mut entry = Entry::new(Address::new(at, graph), origin);
        entry.endpoint = Some(endpoint);
        offered.push((entry, config()));
    }
    for connection in &registry.connections {
        let c = connection.read(cx);
        if c.server.source == ServerSource::Environment {
            continue;
        }
        let origin = registry.origin_for(connection, cx);
        let source = match (&origin, &c.server.cluster) {
            (Origin::ControlPlane, Some(cluster)) => format!(
                "From {}",
                registry
                    .plane_at(&cluster.route, cx)
                    .map(|plane| plane.read(cx).name())
                    .unwrap_or_else(|| "a control plane".into())
            ),
            (Origin::Config { .. }, _) => config(),
            _ => format!("From {}", graph_list::server_name(&c.server.url)),
        };
        let Some(graphs) = c.listed_graph_ids() else {
            // A server that lists its graphs only once the person gives it what it asks for (a
            // token, a sign-in, access): its own row, whose panel asks for it. One that does not
            // answer offers nothing to add.
            let at = c.server.at();
            if let Some(failure) = open_failure::connection_failure(c, cx).filter(asks_the_person) {
                let place = place_at(&at, None, Some(c), registry, cx);
                servers.push((
                    GraphRow::Server {
                        connection: connection.clone(),
                        place: place.clone(),
                        failure,
                        source,
                    },
                    Candidate {
                        label: place_words(&place),
                        key: format!("server:{}", c.server.url),
                        group: Group::Offer,
                    },
                ));
            }
            continue;
        };
        for graph in graphs {
            let mut entry = Entry::new(Address::new(c.server.at(), graph), origin.clone());
            if c.server.cluster.is_some() {
                entry.endpoint = Some(c.server.url.clone());
            }
            offered.push((entry, source.clone()));
        }
    }
    let mut seen: HashSet<String> = registry
        .entries()
        .iter()
        .map(|entry| entry.address.key())
        .collect();
    let mut rows = servers;
    for (entry, source) in offered {
        let key = entry.address.key();
        if !seen.insert(key.clone()) {
            continue;
        }
        let connection = connection_at(&entry.address.at);
        let place = place_words(&place_at(
            &entry.address.at,
            Some(&entry),
            connection.as_ref().map(|c| c.read(cx)),
            registry,
            cx,
        ));
        let name = entry.address.graph.clone();
        rows.push((
            GraphRow::Offered { entry, source },
            Candidate {
                label: format!("{name} · {place}"),
                key: format!("offer:{key}"),
                group: Group::Offer,
            },
        ));
    }
    // Under each source, its server first when it needs the person, then the one order of
    // every list of graphs: by place, then by graph.
    rows.sort_by_cached_key(|(row, candidate)| match row {
        GraphRow::Server { source, .. } => (source.clone(), Default::default()),
        GraphRow::Offered { entry, source } => (
            source.clone(),
            graph_list::order_key(
                candidate
                    .label
                    .rsplit_once(" · ")
                    .map_or("", |(_, place)| place),
                &entry.address.graph,
            ),
        ),
        _ => Default::default(),
    });
    out.extend(rows);
    sign_in_rows(registry, cx, out);
}

/// The rows "By cluster" lists: back to the graphs, then each signed in control plane's
/// organizations and their clusters, a cluster shown with its graphs.
fn cluster_rows(
    state: &GraphsState,
    registry: &ConnectionRegistry,
    cx: &App,
    out: &mut Vec<(GraphRow, Candidate)>,
) {
    out.push(show_row(View::Graphs, "", Group::Cluster));
    let managed = registry.operator().managed();
    let note = |organization_name: String,
                title: String,
                says: String,
                command,
                waitlist,
                act: Option<NoteAct>| {
        let key = format!("note:{organization_name}:{title}");
        (
            GraphRow::Note {
                organization_name,
                says,
                command,
                waitlist,
                act,
            },
            Candidate {
                label: title,
                key,
                group: Group::Cluster,
            },
        )
    };
    for plane in &registry.control_planes {
        let p = plane.read(cx);
        if !signed_in(p) {
            continue;
        }
        let organizations = match p.organizations() {
            Some(Organizations::Listed(organizations)) => organizations,
            Some(Organizations::Failed(error)) => {
                out.push(note(
                    p.name(),
                    format!("{} could not list your organizations", p.name()),
                    crate::organizations::failure(error, &p.name()),
                    None,
                    false,
                    NoteAct::ending(plane, error),
                ));
                continue;
            }
            _ => continue,
        };
        if organizations.is_empty() {
            let account = p.account_name().unwrap_or_else(|| "this account".into());
            out.push(note(
                p.name(),
                "In no organization yet".into(),
                crate::organizations::no_organizations(p, &account),
                None,
                crate::waitlist::offered(p),
                None,
            ));
            continue;
        }
        for organization in organizations {
            let id = &organization.organization_id;
            let organization_name = p.organization_name(id);
            let listed = match p.listing(id) {
                Some(Listing::Listed(listed)) => listed,
                Some(Listing::Failed(error)) => {
                    out.push(note(
                        organization_name.clone(),
                        format!("{organization_name}'s clusters could not be read"),
                        crate::organizations::failure(error, &organization_name),
                        None,
                        false,
                        NoteAct::ending(plane, error),
                    ));
                    continue;
                }
                _ => continue,
            };
            let purged = listed
                .data
                .clusters
                .iter()
                .filter(|cluster| crate::organizations::is_purged(cluster))
                .count();
            let clusters: Vec<&ClusterView> = listed
                .data
                .clusters
                .iter()
                .filter(|cluster| !crate::organizations::is_purged(cluster))
                .collect();
            if clusters.is_empty() {
                out.push(note(
                    organization_name.clone(),
                    "No clusters yet".into(),
                    crate::organizations::NO_CLUSTERS.into(),
                    Some(crate::organizations::create_command()),
                    false,
                    None,
                ));
            }
            for cluster in clusters {
                let key = cluster_key(p, id, &cluster.cluster_id);
                let expanded = state.expanded.contains(&key);
                out.push((
                    GraphRow::Cluster {
                        plane: plane.clone(),
                        organization: id.clone(),
                        organization_name: organization_name.clone(),
                        cluster: cluster.clone(),
                        shown: crate::organizations::cluster_row(cluster, &managed, &p.route, id),
                        expanded,
                    },
                    Candidate {
                        label: cluster.name.clone(),
                        key: key.clone(),
                        group: Group::Cluster,
                    },
                ));
                if !expanded {
                    continue;
                }
                let identity = ClusterIdentity {
                    route: p.route.clone(),
                    organization: id.clone(),
                    cluster_id: cluster.cluster_id.clone(),
                    incarnation: cluster.incarnation.clone(),
                };
                let Some(at) = At::cluster(&identity) else {
                    continue;
                };
                let connection = registry
                    .connections
                    .iter()
                    .find(|connection| connection.read(cx).server.at() == at);
                let graphs = connection
                    .and_then(|c| c.read(cx).listed_graph_ids())
                    .unwrap_or_default();
                for graph in graphs {
                    let listed = registry.lists(&Address::new(at.clone(), graph.clone()));
                    out.push((
                        GraphRow::ClusterGraph {
                            plane: plane.clone(),
                            organization: id.clone(),
                            organization_name: organization_name.clone(),
                            cluster: cluster.clone(),
                            graph: graph.clone(),
                            listed,
                        },
                        Candidate {
                            // Under its cluster, a graph is named alone.
                            label: graph.clone(),
                            key: format!("{key}/{graph}"),
                            group: Group::Cluster,
                        },
                    ));
                }
            }
            if purged > 0 {
                out.push(note(
                    organization_name.clone(),
                    crate::organizations::purged_note(purged),
                    "A purged cluster's data is gone; the control plane still lists it.".into(),
                    None,
                    false,
                    None,
                ));
            }
        }
    }
}

impl CommandPalette {
    /// Lists the Graphs scope's rows again: the list, a source, a connection or a sign-in
    /// changed. The highlight stays on its row.
    pub(crate) fn refresh_graphs(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected_key();
        self.list_graphs(cx);
        self.update_matches(cx);
        self.select_key(selected, cx);
    }

    /// Lists the Graphs scope's rows for the text typed, which starts on its first match.
    pub(crate) fn graphs_for_text(&mut self, cx: &mut Context<Self>) {
        self.list_graphs(cx);
        self.update_matches(cx);
        if let Some(server) = self.graphs.as_mut().and_then(|state| state.answered.take()) {
            self.select_server(&server, cx);
        }
    }

    /// Puts the Graphs scope's rows, for the text typed, at the head of the fixed rows.
    fn list_graphs(&mut self, cx: &mut Context<Self>) {
        let Some(state) = &self.graphs else {
            return;
        };
        let text = self.query.read(cx).text(cx);
        let here = self
            .session
            .as_ref()
            .map(|session| session.read(cx).address.clone());
        let (rows, candidates) = rows(state, &text, here.as_ref(), cx);
        // The graph rows lead the fixed rows; the others keep their order after them.
        let mut kept_rows = Vec::new();
        let mut kept_candidates = Vec::new();
        let fixed_rows: Vec<Row> = self.rows.drain(..self.fixed).collect();
        let fixed_candidates: Vec<Candidate> = self.candidates.drain(..self.fixed).collect();
        for (row, candidate) in fixed_rows.into_iter().zip(fixed_candidates) {
            if !matches!(row, Row::Graph(_)) {
                kept_rows.push(row);
                kept_candidates.push(candidate);
            }
        }
        let graph_rows: Vec<Row> = rows
            .into_iter()
            .map(|row| Row::Graph(Box::new(row)))
            .collect();
        self.fixed = graph_rows.len() + kept_rows.len();
        let mut fixed_rows = graph_rows;
        fixed_rows.extend(kept_rows);
        let mut fixed_candidates = candidates;
        fixed_candidates.extend(kept_candidates);
        self.rows.splice(0..0, fixed_rows);
        self.candidates.splice(0..0, fixed_candidates);
    }

    /// The Graphs scope's row highlighted, when one is.
    pub(crate) fn selected_graph_row(&self) -> Option<&GraphRow> {
        let ranked = self.matches.get(self.selected)?;
        match &self.rows[ranked.index] {
            Row::Graph(row) => Some(row.as_ref()),
            _ => None,
        }
    }

    /// Closes the palette, gives the keyboard back to where the person was, and opens the graph
    /// at `address` there, or in a window of its own with `new_window`.
    fn open_address(
        &mut self,
        address: &Address,
        new_window: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.give_back_focus(window, cx);
        cx.emit(gpui::DismissEvent);
        window.dispatch_action(
            Box::new(OpenListedGraph {
                key: address.key(),
                new_window,
            }),
            cx,
        );
    }

    /// What ↵ does in the Graphs scope now, for its key hint, with whether ⌘↵ opens it in a
    /// window of its own: a panel field's own button while the field has the keyboard, else
    /// what the selected row runs ([`Self::run_graph_row`]). None where ↵ does nothing.
    pub(crate) fn enter_says(&self, window: &Window, cx: &App) -> Option<(&'static str, bool)> {
        let state = self.graphs.as_ref()?;
        if state.token.focus_handle(cx).is_focused(window) {
            return Some(("Connect", false));
        }
        if state.label.focus_handle(cx).is_focused(window) {
            return Some(("Save", false));
        }
        Some(match self.selected_graph_row()? {
            GraphRow::Listed { .. } | GraphRow::ClusterGraph { listed: true, .. } => ("Open", true),
            GraphRow::Offered { .. } | GraphRow::ClusterGraph { listed: false, .. } => {
                ("Add and open", true)
            }
            GraphRow::AddAddress { .. } => ("Look up", false),
            // Its panel's field and buttons act; the row itself opens nothing.
            GraphRow::Server { .. } => return None,
            GraphRow::SignIn { .. } => ("Sign in", false),
            GraphRow::Show(_) => ("Show", false),
            GraphRow::Cluster { expanded: true, .. } => ("Hide graphs", false),
            GraphRow::Cluster {
                expanded: false, ..
            } => ("Show graphs", false),
            GraphRow::Note { act: Some(act), .. } => (act.label, false),
            GraphRow::Local | GraphRow::Note { .. } => return None,
        })
    }

    /// Runs a Graphs scope row: ↵, or ⌘↵ with `keep` for a window of its own.
    pub(crate) fn run_graph_row(
        &mut self,
        row: GraphRow,
        keep: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let registry = ConnectionRegistry::global(cx);
        match row {
            GraphRow::Listed { address, .. } => self.open_address(&address, keep, window, cx),
            GraphRow::Offered { entry, .. } => {
                let address = entry.address.clone();
                registry.update(cx, |registry, cx| registry.add_entry(entry, cx));
                self.open_address(&address, keep, window, cx);
            }
            GraphRow::AddAddress { url } => self.add_address(url, window, cx),
            GraphRow::SignIn { plane } => plane.update(cx, |plane, cx| plane.sign_in(cx)),
            GraphRow::Show(view) => self.show_view(view, window, cx),
            GraphRow::Note { act: Some(act), .. } => act.run(cx),
            // The panel shows the recipe, the note's words and command, or what the server needs.
            GraphRow::Local | GraphRow::Note { .. } | GraphRow::Server { .. } => {}
            GraphRow::Cluster {
                plane,
                organization,
                cluster,
                ..
            } => {
                let key = cluster_key(plane.read(cx), &organization, &cluster.cluster_id);
                let Some(state) = self.graphs.as_mut() else {
                    return;
                };
                if !state.expanded.remove(&key) {
                    state.expanded.insert(key);
                    let connection = registry.update(cx, |registry, cx| {
                        registry.open_cluster(&plane, &organization, &cluster, cx)
                    });
                    if let Some(connection) = connection {
                        let watch = connection.update(cx, |c, cx| {
                            c.connect_if_idle(cx);
                            c.watch(cx)
                        });
                        state.watches.push(watch);
                        state
                            ._subscriptions
                            .push(cx.observe(&connection, |this, _, cx| this.refresh_graphs(cx)));
                    }
                }
                self.refresh_graphs(cx);
            }
            GraphRow::ClusterGraph {
                plane,
                organization,
                cluster,
                graph,
                ..
            } => {
                let address = registry.update(cx, |registry, cx| {
                    let connection = registry.open_cluster(&plane, &organization, &cluster, cx)?;
                    Some(registry.add_graph(&connection, &graph, cx))
                });
                if let Some(address) = address {
                    self.open_address(&address, keep, window, cx);
                }
            }
        }
    }

    /// Shows `view` in place of the one shown. An address typed in Graphs goes to Add with it,
    /// which looks at it at once; every other way starts with nothing typed.
    pub(crate) fn show_view(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.graphs.as_mut() else {
            return;
        };
        let typed = self.query.read(cx).text(cx).trim().to_owned();
        let carried =
            (state.view == View::Graphs && view == View::Add && looks_like_address(&typed))
                .then_some(typed);
        state.view = view;
        state.said = None;
        if view == View::Clusters {
            // Each organization's clusters are read once a sign-in is held; read them now when
            // nothing is.
            for plane in ConnectionRegistry::global(cx)
                .read(cx)
                .control_planes
                .clone()
            {
                let unread = {
                    let plane = plane.read(cx);
                    signed_in(plane) && plane.organizations().is_none()
                };
                if unread {
                    plane.update(cx, |plane, cx| plane.read_clusters(cx));
                }
            }
        }
        let placeholder = view.placeholder().unwrap_or(self.mode.placeholder());
        self.query.update(cx, |query, cx| {
            query.set_placeholder_text(placeholder, window, cx);
            query.set_text(carried.clone().unwrap_or_default(), window, cx)
        });
        self.refresh_graphs(cx);
        // The first row past the way back, or the address carried.
        self.select((view == View::Add) as usize, cx);
        if let Some(url) = carried {
            self.add_address(url, window, cx);
        }
    }

    /// Add by address: what answers at `url` is added, a server to choose a graph of, a control
    /// plane to sign in to (spec 053, Add by address).
    fn add_address(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.graphs.as_mut() else {
            return;
        };
        if state.probing.is_some() {
            return;
        }
        let registry = ConnectionRegistry::global(cx);
        let probing = registry.read(cx).probe_address(&url, cx);
        state.said = Some((format!("Looking at {url}…").into(), false));
        state.probing = Some(cx.spawn_in(window, async move |this, cx| {
            let found = probing.await;
            this.update_in(cx, |this, window, cx| {
                let registry = ConnectionRegistry::global(cx);
                let server = match &found {
                    Ok(Found::Server(url)) => Some(url.clone()),
                    _ => None,
                };
                let said = match found {
                    Ok(Found::Server(url)) => {
                        let connection =
                            registry.update(cx, |registry, cx| registry.add_server(&url, cx));
                        if let Some(connection) = connection {
                            connection.update(cx, |c, cx| c.connect_if_idle(cx));
                            if let Some(state) = this.graphs.as_mut() {
                                state
                                    .watches
                                    .push(connection.update(cx, |c, cx| c.watch(cx)));
                                state._subscriptions.push(
                                    cx.observe(&connection, |this, _, cx| this.refresh_graphs(cx)),
                                );
                            }
                        }
                        (
                            format!(
                                "An Omnigraph server answers at {}.",
                                graph_list::server_name(&url)
                            ),
                            false,
                        )
                    }
                    Ok(Found::ControlPlane(route)) => {
                        let plane = registry
                            .update(cx, |registry, cx| registry.add_control_plane(&route, cx));
                        if let Some((plane, state)) = plane.zip(this.graphs.as_mut()) {
                            state
                                ._subscriptions
                                .push(cx.observe(&plane, |this, _, cx| this.refresh_graphs(cx)));
                        }
                        (
                            format!(
                                "Added the control plane {}: sign in to list its clusters.",
                                graph_list::server_name(&route)
                            ),
                            false,
                        )
                    }
                    Err(error) => (error, true),
                };
                if let Some(state) = this.graphs.as_mut() {
                    state.probing = None;
                    state.said = Some((said.0.into(), said.1));
                }
                // The highlight goes to what answered: the server's own row, or its first graph,
                // so its panel says what comes next, once the cleared text lists the rows again.
                if let Some(state) = this.graphs.as_mut() {
                    state.answered = server;
                }
                if !said.1 {
                    this.query
                        .update(cx, |query, cx| query.set_text("", window, cx));
                }
                this.refresh_graphs(cx);
            })
            .ok();
        }));
        cx.notify();
    }

    /// Highlights the row of the server at `url`, or its first graph offered.
    fn select_server(&mut self, url: &str, cx: &mut Context<Self>) {
        let own = format!("server:{url}");
        let graph = format!("offer:server:{url}/");
        let at = self.matches.iter().position(|ranked| {
            let key = &self.candidates[ranked.index].key;
            *key == own || key.starts_with(&graph)
        });
        if let Some(at) = at {
            self.select(at, cx);
        }
    }

    /// Whether ↵ belongs to a field of the panel: it keeps the token or the name typed.
    pub(crate) fn confirm_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(state) = &self.graphs else {
            return false;
        };
        if state.token.focus_handle(cx).is_focused(window) {
            self.keep_token(window, cx);
            return true;
        }
        if state.label.focus_handle(cx).is_focused(window) {
            self.save_name(window, cx);
            return true;
        }
        false
    }

    /// Keeps the token typed for the chosen graph's server, in Studio's keychain, and connects
    /// with it (spec 053, Credentials): the one token store.
    fn keep_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self
            .selected_graph_row()
            .and_then(|row| row.failing(cx))
            .and_then(|failing| failing.connection)
        else {
            return;
        };
        let Some(state) = self.graphs.as_mut() else {
            return;
        };
        let token = state.token.read(cx).text(cx);
        if token.trim().is_empty() {
            state.said = Some(("Enter the token.".into(), true));
            cx.notify();
            return;
        }
        state
            .token
            .update(cx, |editor, cx| editor.set_text("", window, cx));
        state.said = None;
        let kept = ConnectionRegistry::global(cx).update(cx, |registry, cx| {
            registry.keep_token(&connection, token, cx)
        });
        window.focus(&self.query.focus_handle(cx), cx);
        cx.spawn(async move |this, cx| {
            if let Err(error) = kept.await {
                this.update(cx, |this, cx| {
                    if let Some(state) = this.graphs.as_mut() {
                        state.said = Some((error.into(), true));
                    }
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        cx.notify();
    }

    /// Names the graph the panel names with what was typed, or by its id again when empty.
    fn save_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.graphs.as_mut() else {
            return;
        };
        let Some(address) = state.naming.take() else {
            return;
        };
        let label = state.label.read(cx).text(cx).trim().to_owned();
        ConnectionRegistry::global(cx).update(cx, |registry, cx| {
            registry.set_label(&address, Some(label), cx)
        });
        window.focus(&self.query.focus_handle(cx), cx);
        cx.notify();
    }

    /// Shows the field that names the chosen graph, holding its name now.
    fn ask_name(&mut self, address: Address, window: &mut Window, cx: &mut Context<Self>) {
        let label = ConnectionRegistry::global(cx)
            .read(cx)
            .entry(&address)
            .and_then(|entry| entry.label.clone())
            .unwrap_or_default();
        let Some(state) = self.graphs.as_mut() else {
            return;
        };
        state
            .label
            .update(cx, |editor, cx| editor.set_text(label, window, cx));
        state.naming = Some(address);
        state.removing = None;
        window.focus(&state.label.focus_handle(cx), cx);
        cx.notify();
    }

    /// Asks before the chosen graph leaves the list, counting its saved queries here.
    fn ask_removal(&mut self, address: Address, cx: &mut Context<Self>) {
        let queries = studio_settings::saved_queries(&address.key()).len();
        if let Some(state) = self.graphs.as_mut() {
            state.removing = Some((address, queries));
            state.naming = None;
            state.said = None;
        }
        cx.notify();
    }

    /// Runs an offer of the chosen graph's page, in the panel.
    fn run_offer(
        &mut self,
        offer: Offer,
        row: GraphRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Failing {
            connection,
            at,
            address,
            place,
            failure,
        }) = row.failing(cx)
        else {
            return;
        };
        let plane = connection
            .as_ref()
            .and_then(|c| open_failure::plane_of(c.read(cx), cx))
            .or_else(|| match &at {
                At::Cluster(cluster) => ConnectionRegistry::global(cx)
                    .read(cx)
                    .plane_at(&cluster.route, cx),
                At::Server(_) => None,
            });
        match offer {
            Offer::SignInToPlane | Offer::SignInAsAnotherAccount if plane.is_some() => {
                if let Some(plane) = plane {
                    plane.update(cx, |plane, cx| plane.sign_in(cx));
                }
            }
            Offer::CancelPlaneSignIn => {
                if let Some(plane) = plane {
                    plane.update(cx, |plane, cx| plane.cancel_sign_in(cx));
                }
            }
            Offer::SignInToServer | Offer::SignInAsAnotherAccount => {
                if let Some(connection) = connection {
                    connection.update(cx, |c, cx| c.sign_in(cx));
                }
            }
            Offer::CancelServerSignIn => {
                if let Some(connection) = connection {
                    connection.update(cx, |c, cx| c.cancel_sign_in(cx));
                }
            }
            Offer::Token { .. } => self.keep_token(window, cx),
            Offer::TryAgain => {
                if let Some(connection) = connection {
                    connection.update(cx, |c, cx| c.connect(cx));
                }
            }
            Offer::CopyAccessRequest => {
                if let Some((holder, principal)) =
                    failure.as_ref().and_then(OpenFailure::access_holder)
                {
                    let graph = address
                        .as_ref()
                        .map_or_else(|| place_words(&place), |address| address.graph.clone());
                    let request = open_failure::access_request(&graph, &place, holder, principal);
                    cx.write_to_clipboard(ClipboardItem::new_string(request));
                    if let Some(state) = self.graphs.as_mut() {
                        state.said = Some(("Copied the access request.".into(), false));
                    }
                    cx.notify();
                }
            }
            Offer::OpenListed(graph) => {
                let other = Address::new(at, graph);
                ConnectionRegistry::global(cx).update(cx, |registry, cx| {
                    // Another graph of a listed one's server comes from where that one came; one
                    // of a server added by its address, from its address.
                    let listed = address.as_ref().and_then(|address| registry.entry(address));
                    let mut entry = Entry::new(
                        other.clone(),
                        listed.map_or(Origin::Manual, |entry| entry.origin.clone()),
                    );
                    entry.endpoint = listed.and_then(|entry| entry.endpoint.clone());
                    registry.add_entry(entry, cx);
                });
                self.open_address(&other, false, window, cx);
            }
            Offer::OpenGraph | Offer::SignInToPlane => {}
        }
    }

    /// A failure's part of the panel, as the graph's page offers it: its line, the token field
    /// with Connect, and the other offers as buttons.
    #[allow(clippy::too_many_arguments)]
    fn failure_parts(
        &self,
        failure: &OpenFailure,
        name: &str,
        place: &Place,
        row: &GraphRow,
        window: &mut Window,
        cx: &mut Context<Self>,
        lines: &mut Vec<AnyElement>,
        rows: &mut Vec<AnyElement>,
        buttons: &mut Vec<ds::Button>,
    ) {
        let Some(state) = self.graphs.as_ref() else {
            return;
        };
        let text = |words: String| ds::text::meta(words).into_any_element();
        let button = |id: &str, label: &str, style: ButtonStyle| {
            ds::button(SharedString::from(id.to_owned()), label.to_owned()).style(style)
        };
        // The row above names the graph and its place, so the page's title
        // is not repeated: the row's mark says what is wrong, the page's
        // line what to know.
        let page = open_failure::page(failure, name, place);
        lines.push(text(page.text.clone()));
        for (index, offer) in page.offers.into_iter().enumerate() {
            match &offer {
                Offer::OpenGraph => continue,
                Offer::Token { .. } => {
                    let focus = matches!(failure, OpenFailure::TokenRefused)
                        && !state.field_focused(window, cx);
                    if focus {
                        window.focus(&state.token.focus_handle(cx), cx);
                    }
                    let run = row.clone();
                    let connect = offer.clone();
                    rows.push(
                        ds::field_row(
                            ds::field_frame(false, cx).child(ds::field_input(state.token.clone())),
                            [
                                button("graph-connect", "Connect", ButtonStyle::Filled).on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.run_offer(connect.clone(), run.clone(), window, cx)
                                    }),
                                ),
                            ],
                        )
                        .into_any_element(),
                    );
                    continue;
                }
                _ => {}
            }
            let (label, style) = match &offer {
                Offer::OpenListed(graph) => (graph.as_str(), ButtonStyle::Subtle),
                other => open_failure::label_of(other),
            };
            let label = label.to_owned();
            let run = row.clone();
            buttons.push(
                button(&format!("graph-offer-{index}"), &label, style).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.run_offer(offer.clone(), run.clone(), window, cx)
                    },
                )),
            );
        }
    }

    /// The chosen row's panel, under the list: what fixes a graph that needs the person, or its
    /// name and removal; what an offer, a cluster or an address does.
    pub(crate) fn render_graph_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let row = self.selected_graph_row()?.clone();
        let state = self.graphs.as_ref()?;
        let text = |words: String| ds::text::meta(words).into_any_element();
        let button = |id: &str, label: &str, style: ButtonStyle| {
            ds::button(SharedString::from(id.to_owned()), label.to_owned()).style(style)
        };
        // The panel, in this order (spec 053, "The selected row's panel"): the row's state in a
        // few words, when it has one to say; what to know; the field rows that fix it; the
        // buttons. Nothing repeats the row above it.
        let mut status: Option<SharedString> = None;
        let mut lines: Vec<AnyElement> = Vec::new();
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut buttons: Vec<ds::Button> = Vec::new();
        match &row {
            GraphRow::Listed {
                address,
                name,
                place,
                need,
                origin,
                here,
                ..
            } => {
                // A graph open in a window keeps its address and its place in the list until it
                // is closed (spec 053, Correction 16).
                let open = open_in_a_window(address, cx);
                if open && need.is_none() {
                    status = Some(if *here {
                        "Open in this window".into()
                    } else {
                        "Open in another window".into()
                    });
                }
                // Why a button that changes its address or list is off, on the button.
                let held =
                    format!("Close {name} in its window first: its tabs are saved by address");
                if let Some((removing, queries)) = &state.removing
                    && removing == address
                {
                    let queries = match queries {
                        0 => String::new(),
                        1 => " and its saved query".into(),
                        n => format!(" and its {n} saved queries"),
                    };
                    lines.push(text(format!(
                        "Remove {name} from your graphs? Its tabs and drafts{queries} on this \
                         computer are deleted with it. The graph itself is not touched."
                    )));
                    let key = address.key();
                    buttons.push(
                        button("graph-remove-yes", "Remove", ButtonStyle::Filled).on_click(
                            cx.listener(move |this, _, window, cx| {
                                if let Some(state) = this.graphs.as_mut() {
                                    state.removing = None;
                                }
                                window.dispatch_action(
                                    Box::new(RemoveListedGraph { key: key.clone() }),
                                    cx,
                                );
                                this.refresh_graphs(cx);
                            }),
                        ),
                    );
                    buttons.push(
                        button("graph-remove-no", "Cancel", ButtonStyle::Outlined).on_click(
                            cx.listener(|this, _, _, cx| {
                                if let Some(state) = this.graphs.as_mut() {
                                    state.removing = None;
                                }
                                cx.notify();
                            }),
                        ),
                    );
                } else if state.naming.as_ref() == Some(address) {
                    lines.push(text(format!("A name for {} here.", address.graph)));
                    rows.push(
                        ds::field_row(
                            ds::field_frame(false, cx).child(ds::field_input(state.label.clone())),
                            [
                                button("graph-name-save", "Save", ButtonStyle::Filled).on_click(
                                    cx.listener(|this, _, window, cx| this.save_name(window, cx)),
                                ),
                            ],
                        )
                        .into_any_element(),
                    );
                } else {
                    match need {
                        Some(Need::Failure(failure)) => {
                            status = Some(need.as_ref().map_or("", Need::mark).into());
                            self.failure_parts(
                                failure,
                                name,
                                place,
                                &row,
                                window,
                                cx,
                                &mut lines,
                                &mut rows,
                                &mut buttons,
                            );
                        }
                        Some(Need::Changed(drift)) => {
                            status = Some(need.as_ref().map_or("", Need::mark).into());
                            lines.push(text(drift.says()));
                            if let Drift::Moved(_) = drift {
                                let key = address.key();
                                buttons.push(
                                    button(
                                        "graph-update",
                                        "Use the new address",
                                        ButtonStyle::Filled,
                                    )
                                    .disabled(open)
                                    .when(open, |button| button.tip(ds::tooltip(held.clone())))
                                    .on_click(cx.listener(
                                        move |_, _, window, cx| {
                                            window.dispatch_action(
                                                Box::new(UpdateListedGraph { key: key.clone() }),
                                                cx,
                                            )
                                        },
                                    )),
                                );
                            }
                            let kept = address.clone();
                            buttons.push(
                                button("graph-keep", "Keep", ButtonStyle::Outlined).on_click(
                                    cx.listener(move |_, _, _, cx| {
                                        ConnectionRegistry::global(cx).update(cx, |registry, cx| {
                                            registry.keep_entry(&kept, cx)
                                        })
                                    }),
                                ),
                            );
                            let removed = address.clone();
                            buttons.push(
                                button("graph-remove", "Remove…", ButtonStyle::Outlined)
                                    .disabled(open)
                                    .when(open, |button| button.tip(ds::tooltip(held.clone())))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.ask_removal(removed.clone(), cx)
                                    })),
                            );
                        }
                        None => {
                            lines.push(text(origin.to_string()));
                            let named = address.clone();
                            buttons.push(
                                button("graph-name", "Rename…", ButtonStyle::Subtle).on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.ask_name(named.clone(), window, cx)
                                    }),
                                ),
                            );
                            let removed = address.clone();
                            buttons.push(
                                button("graph-remove", "Remove…", ButtonStyle::Subtle)
                                    .disabled(open)
                                    .when(open, |button| button.tip(ds::tooltip(held.clone())))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.ask_removal(removed.clone(), cx)
                                    })),
                            );
                        }
                    }
                }
            }
            GraphRow::Server { place, failure, .. } => {
                status = Some(Need::Failure(failure.clone()).mark().into());
                self.failure_parts(
                    failure,
                    &place_words(place),
                    place,
                    &row,
                    window,
                    cx,
                    &mut lines,
                    &mut rows,
                    &mut buttons,
                );
            }
            GraphRow::Offered { .. } => lines.push(text(
                "↵ adds it to your graphs and opens it; ⌘↵ in a window of its own.".into(),
            )),
            GraphRow::AddAddress { .. } => lines.push(text(
                "↵ looks at what answers there: a server's graphs are then listed here, a \
                 control plane asks you to sign in."
                    .into(),
            )),
            GraphRow::Show(View::Add) => lines.push(text(
                "What your control planes, your config file and the servers Studio reaches \
                 offer, or a server's or a control plane's address."
                    .into(),
            )),
            GraphRow::SignIn { plane } => lines.push(text(format!(
                "Signs in to {} in your browser: its organizations' clusters are then listed.",
                plane.read(cx).name()
            ))),
            // A view's row says nothing of its own; what the last action said still shows.
            GraphRow::Show(_) if state.said.is_none() => return None,
            GraphRow::Show(_) => {}
            GraphRow::Local => {
                lines.push(text(
                    "Run these with the Omnigraph CLI: Studio runs none of them. Then Open it \
                     adds the graph to your graphs and opens it."
                        .into(),
                ));
                for (index, step) in crate::first_run::steps(cfg!(windows))
                    .into_iter()
                    .enumerate()
                {
                    let command = step.command.clone();
                    lines.push(
                        h_flex()
                            .w_full()
                            .gap(px(space::SM))
                            .justify_between()
                            .child(ds::text::meta(format!("{}. {}", index + 1, step.says)))
                            .child(
                                button(&format!("local-step-{index}"), "Copy", ButtonStyle::Subtle)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            command.clone(),
                                        ));
                                        if let Some(state) = this.graphs.as_mut() {
                                            state.said = Some(("Copied.".into(), false));
                                        }
                                        cx.notify();
                                    })),
                            )
                            .into_any_element(),
                    );
                }
                buttons.push(
                    button("local-open", "Open it", ButtonStyle::Filled).on_click(cx.listener(
                        |this, _, window, cx| {
                            let Some(address) = Address::server(
                                crate::first_run::LOCAL_ADDRESS,
                                crate::first_run::LOCAL_GRAPH,
                            ) else {
                                return;
                            };
                            ConnectionRegistry::global(cx).update(cx, |registry, cx| {
                                registry.add_entry(Entry::new(address.clone(), Origin::Manual), cx)
                            });
                            this.open_address(&address, false, window, cx);
                        },
                    )),
                );
            }
            GraphRow::Cluster { cluster, .. } => {
                if cluster.data_endpoint.is_none() {
                    lines.push(text(
                        "This cluster has no data endpoint yet, so it has no graphs to open."
                            .into(),
                    ));
                }
                let copies = [
                    ("Copy MCP link", cluster.mcp_url.clone()),
                    ("Copy endpoint", cluster.data_endpoint.clone()),
                    ("Copy cluster ID", Some(cluster.cluster_id.clone())),
                ];
                for (index, (label, value)) in copies.into_iter().enumerate() {
                    let Some(value) = value else {
                        continue;
                    };
                    buttons.push(
                        button(&format!("cluster-copy-{index}"), label, ButtonStyle::Subtle)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                                if let Some(state) = this.graphs.as_mut() {
                                    state.said = Some(("Copied.".into(), false));
                                }
                                cx.notify();
                            })),
                    );
                }
            }
            GraphRow::Note {
                says,
                command,
                waitlist,
                act,
                ..
            } => {
                lines.push(text(says.clone()));
                if let Some(act) = act {
                    let act = act.clone();
                    buttons.push(
                        button("note-act", act.label, ButtonStyle::Filled)
                            .on_click(move |_, _, cx| act.run(cx)),
                    );
                }
                if let Some(command) = command {
                    rows.push(
                        ds::command_field("command-note", command.clone(), cx).into_any_element(),
                    );
                }
                if *waitlist {
                    buttons.push(
                        button(
                            "note-waitlist",
                            crate::waitlist::JOIN,
                            ButtonStyle::Outlined,
                        )
                        .on_click(|_, window, cx| {
                            window.dispatch_action(
                                Box::new(studio_actions::workspace::JoinCloudWaitlist {
                                    from: Some(
                                        crate::waitlist::Surface::NoOrganizations
                                            .content()
                                            .to_owned(),
                                    ),
                                }),
                                cx,
                            )
                        }),
                    );
                }
            }
            GraphRow::ClusterGraph { listed, .. } => lines.push(text(if *listed {
                "↵ opens it.".into()
            } else {
                "↵ adds it to your graphs and opens it.".into()
            })),
        }
        let said = state.said.clone().map(|(words, error)| {
            if error {
                ds::text::error(words).into_any_element()
            } else {
                ds::text::meta(words).into_any_element()
            }
        });
        // One height and one corner where a field is: a panel that holds a field row draws its
        // buttons as the field's (`ds::control_button`), as a graph's page does; any other
        // panel's are the design system's own pills. The panel keeps its own inset, so its
        // corner stays concentric around them. Text sits on the fields' text edge.
        let buttons: Vec<ds::Button> = if rows.is_empty() {
            buttons
        } else {
            buttons.into_iter().map(ds::control_button).collect()
        };
        let text_edge = px(space::CONTROL_INSET);
        let words = (status.is_some() || !lines.is_empty()).then(|| {
            v_flex()
                .flex_1()
                .min_w_0()
                .py(px(space::XS))
                .px(text_edge)
                .gap(px(space::XXS))
                .children(status.map(ds::text::body))
                .children(lines)
        });
        // Buttons share the words' line when no field row comes between.
        let (inline, below) = if rows.is_empty() {
            (buttons, Vec::new())
        } else {
            (Vec::new(), buttons)
        };
        Some(
            ds::inset_panel(cx)
                .debug_selector(|| "palette-graph-panel".into())
                .gap(px(space::XS))
                // Buttons on the words' line sit on the words' middle, as far in from the end
                // as the words are from the start.
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(space::SM))
                        .children(words)
                        .when(!inline.is_empty(), |line| {
                            line.child(
                                h_flex()
                                    .flex_none()
                                    .ml_auto()
                                    .mr(text_edge)
                                    .gap(px(space::SM))
                                    .children(inline),
                            )
                        }),
                )
                .children(rows)
                .when(!below.is_empty(), |panel| {
                    panel.child(h_flex().justify_end().gap(px(space::SM)).children(below))
                })
                .children(said.map(|said| div().px(text_edge).py(px(space::XS)).child(said)))
                .into_any_element(),
        )
    }
}
