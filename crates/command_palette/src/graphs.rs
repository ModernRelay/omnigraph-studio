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
use studio_actions::palette::{OpenGraphMenu, TogglePinnedGraph};
use studio_actions::workspace::{OpenListedGraph, UpdateListedGraph};
use studio_ui::ds::{self, Tipped as _, space};
use studio_workspace::graph_windows::GraphWindow;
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

/// What the Graphs scope lists: one at a time, each reached by a row of the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum View {
    /// Every graph known or reachable, once each.
    Graphs,
    /// What is not a graph: an address to connect, what needs a sign-in or a retry, the
    /// clusters of each control plane, a graph's id to open by hand, a graph on this computer.
    Connections,
}

impl View {
    /// The words of the row that shows it, and its row key. `attention` counts what needs the
    /// person there.
    fn row(self, typed: &str, attention: usize) -> (String, &'static str) {
        match self {
            View::Graphs => ("All graphs".into(), "show:graphs"),
            View::Connections if looks_like_address(typed) => {
                (format!("Connect {typed}…"), "show:connections")
            }
            View::Connections if attention > 0 => (
                format!("Connections… · {attention} to look at"),
                "show:connections",
            ),
            View::Connections => ("Connections…".into(), "show:connections"),
        }
    }

    /// What the search field asks for while it shows.
    pub(crate) fn placeholder(self) -> Option<&'static str> {
        match self {
            View::Connections => Some("Paste a server's or a control plane's address…"),
            View::Graphs => None,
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
        /// The person pinned it.
        pinned: bool,
    },
    /// A graph Studio's environment server (`OMNIGRAPH_STUDIO_SERVER`) serves, which is in no
    /// list (spec 053, rule 6): ↵ opens it there, and adds nothing to the list.
    Served {
        address: Address,
        place: Place,
        /// This window shows it.
        here: bool,
    },
    /// A graph a source offers that the list does not hold: ↵ adds it and opens it, so a graph
    /// is never added as a step before it is opened. `place` is where it lives, `source` the
    /// words that say what offers it, `pinned` whether the person pinned it.
    Offered {
        entry: Entry,
        place: Place,
        source: String,
        pinned: bool,
    },
    /// A server added by its address that cannot list its graphs yet, under its source: its
    /// panel holds what it needs, a token or a sign-in, as a listed graph's does.
    Server {
        connection: Entity<Connection>,
        place: Place,
        failure: OpenFailure,
        source: String,
    },
    /// A graph the person names by its id on a server that does not list its graphs: ↵ adds it
    /// and opens it, and the server answers whether it is there.
    OpenById {
        connection: Entity<Connection>,
        place: Place,
        /// The id typed; none while nothing is typed, when the row says what to do.
        graph: Option<String>,
    },
    /// The text typed in Connections, when it reads as an address: ↵ looks at what answers
    /// there.
    AddAddress { url: String },
    /// A control plane Studio holds with no sign-in: ↵ signs in.
    SignIn { plane: Entity<ControlPlane> },
    /// Shows another view of the scope.
    Show(View),
    /// The recipe for a graph on this computer (spec 029).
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
    /// A graph of a cluster shown: ↵ opens it.
    ClusterGraph {
        plane: Entity<ControlPlane>,
        organization: String,
        organization_name: String,
        cluster: ClusterView,
        graph: String,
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

/// Where a graph falls in the list while nothing is typed: the sections, each graph in the first
/// that holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Section {
    /// The graphs the person pinned, in the order they pinned them.
    Pinned,
    /// The graphs opened last that opened, most recent first.
    Recent,
    /// Every other graph, by place.
    Place,
}

/// The section of the graph at `key` for these pins and recents, with its place in it.
fn section_of(key: &str, pinned: &[String], recent: &[String]) -> (Section, usize) {
    if let Some(at) = pinned.iter().position(|held| held == key) {
        (Section::Pinned, at)
    } else if let Some(at) = recent.iter().position(|held| held == key) {
        (Section::Recent, at)
    } else {
        (Section::Place, 0)
    }
}

impl GraphRow {
    /// The address of the graph the row is, when it is one the person may keep a place for: a
    /// graph of the list, or one a source offers. The environment's server's graphs are in no
    /// list and are never pinned or remembered (spec 053, rule 6).
    pub(crate) fn pinnable(&self) -> Option<Address> {
        match self {
            GraphRow::Listed { address, .. } => Some(address.clone()),
            GraphRow::Offered { entry, .. } => Some(entry.address.clone()),
            _ => None,
        }
    }

    /// The graph the row is, with the name and place it shows: what its menu acts on. The
    /// environment's server's graphs have one too; they are never pinned or named, since they
    /// are in no list, but they can be copied and hidden like the rest.
    pub(crate) fn subject(&self) -> Option<(Address, String, Place)> {
        match self {
            GraphRow::Listed {
                address,
                name,
                place,
                ..
            } => Some((address.clone(), name.clone(), place.clone())),
            GraphRow::Offered { entry, place, .. } => Some((
                entry.address.clone(),
                entry.address.graph.clone(),
                place.clone(),
            )),
            GraphRow::Served { address, place, .. } => {
                Some((address.clone(), address.graph.clone(), place.clone()))
            }
            _ => None,
        }
    }

    /// What titles the row's group, in place of its kind's heading: in the Graphs tab's list its
    /// section (Pinned, Recent, else the place it lives), and in Connections what the row is
    /// for. In the All scope the graphs are one group among the types and commands, under the
    /// graphs' own heading: a heading and a panel for every place would push the rest far down.
    pub(crate) fn title(&self, view: View, graphs_tab: bool, cx: &App) -> Option<SharedString> {
        match self {
            GraphRow::Listed { place, .. }
            | GraphRow::Offered { place, .. }
            | GraphRow::Served { place, .. }
                if view == View::Graphs && graphs_tab =>
            {
                let section = match self.pinnable() {
                    Some(address) => {
                        section_of(
                            &address.key(),
                            &crate::graph_prefs::pinned(cx),
                            &crate::graph_prefs::recent(cx),
                        )
                        .0
                    }
                    None => Section::Place,
                };
                Some(match section {
                    Section::Pinned => "Pinned".into(),
                    Section::Recent => "Recent".into(),
                    Section::Place => place_words(place).into(),
                })
            }
            GraphRow::Server { source, .. } => Some(source.clone().into()),
            GraphRow::SignIn { plane } => Some(format!("From {}", plane.read(cx).name()).into()),
            GraphRow::Show(View::Graphs) => Some("Graphs".into()),
            GraphRow::AddAddress { .. } => Some("Connect".into()),
            GraphRow::OpenById { .. } => Some("Open by ID".into()),
            GraphRow::Local => Some("On this computer".into()),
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
            GraphRow::Server { .. } | GraphRow::Served { .. } => IconName::Server,
            GraphRow::Listed { place, .. } | GraphRow::Offered { place, .. } => match place {
                Place::Cluster { .. } => IconName::Public,
                Place::Server { .. } => IconName::Server,
            },
            GraphRow::OpenById { .. } => IconName::Plus,
            GraphRow::AddAddress { .. } => IconName::MagnifyingGlass,
            GraphRow::SignIn { .. } => IconName::UserCheck,
            GraphRow::Show(View::Connections) => IconName::Server,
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
                | GraphRow::Served { .. }
                | GraphRow::Offered { .. }
                | GraphRow::Server { .. }
                | GraphRow::Cluster { .. }
                | GraphRow::ClusterGraph { .. }
        )
    }

    /// What its end says: a mark, a source, or what ↵ does.
    pub(crate) fn end(&self) -> (String, bool) {
        match self {
            GraphRow::Listed {
                need, here, pinned, ..
            } => match need {
                Some(need) => (need.mark().to_owned(), true),
                None if *here => ("This window".into(), false),
                None if *pinned => ("Pinned".into(), false),
                None => (String::new(), false),
            },
            GraphRow::Served { here: true, .. } => ("This window".into(), false),
            GraphRow::Served { .. } => (String::new(), false),
            GraphRow::Offered { pinned: true, .. } => ("Pinned".into(), false),
            GraphRow::Offered { .. } => (String::new(), false),
            GraphRow::Server { failure, .. } => {
                (Need::Failure(failure.clone()).mark().to_owned(), true)
            }
            GraphRow::OpenById { graph: Some(_), .. } => ("Open".into(), false),
            GraphRow::OpenById { graph: None, .. } => (String::new(), false),
            GraphRow::AddAddress { .. } => ("Look up".into(), false),
            GraphRow::SignIn { .. } => ("Sign in".into(), false),
            GraphRow::Show(_) | GraphRow::Local => (String::new(), false),
            GraphRow::Cluster { shown, .. } => (shown.meta.clone(), false),
            GraphRow::Note { .. } => (String::new(), false),
            GraphRow::ClusterGraph { .. } => (String::new(), false),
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

/// How many clusters Studio looks into at once while the picker is open: each is a connection
/// and a graph listing. The window slides: as one answers, fails or runs out of time, the next
/// starts, so every eligible cluster is looked into eventually and no more than this are in
/// flight, however many clusters the control planes hold.
pub(crate) const DISCOVERY_WINDOW: usize = 8;

/// How long a cluster holds a place in the window without answering. A cluster that does not
/// answer in this time gives the place to the next; its own connection goes on as it would.
const DISCOVERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// What discovery does with a cluster's connection as an earlier picker left it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Looking {
    /// Never started.
    Start,
    /// Unreachable: connect again.
    Reconnect,
    /// Ready, but its list of graphs failed: read the list again.
    Relist,
    /// Has its graphs or its mark, or needs the person.
    Skip,
}

impl Looking {
    fn of(connection: &Connection) -> Self {
        use graph_store::ConnectionState::*;
        match &connection.state {
            Idle | Connecting => Self::Start,
            Unreachable(_) => Self::Reconnect,
            Ready if matches!(connection.graphs, graph_store::GraphListing::Failed(_)) => {
                Self::Relist
            }
            Ready | ContractMismatch { .. } | Unauthorized | Incompatible { .. } => Self::Skip,
        }
    }
}

/// A cluster Studio is looking into: held while it holds a place in the window.
struct Discovering {
    connection: Entity<Connection>,
    /// Keeps the cluster's health and graph list read while it holds its place. None for one
    /// that is only asked again: a failed connect or list is retried, and nothing is watched.
    _watch: Option<ConnectionWatch>,
    /// Ends its place when it has had [`DISCOVERY_TIMEOUT`].
    _timeout: Task<()>,
}

/// What the Graphs scope keeps while the palette is open.
pub(crate) struct GraphsState {
    /// What the scope lists.
    pub(crate) view: View,
    /// The clusters whose graphs are shown, by row key.
    expanded: HashSet<String>,
    /// The clusters Studio has started to look into while the picker has been open, by row key,
    /// each once, and the control planes whose clusters it has asked to be read.
    discovered: HashSet<String>,
    read_planes: HashSet<gpui::EntityId>,
    /// The clusters holding a place in the window now.
    discovering: std::collections::HashMap<String, Discovering>,
    /// How many places the window has given out in all, which a picker's work is bounded by.
    #[cfg(test)]
    places_taken: usize,
    /// The token the chosen graph's server asks for.
    token: Entity<Editor>,
    /// The name typed for the chosen graph.
    pub(crate) label: Entity<Editor>,
    /// The graph the panel names.
    pub(crate) naming: Option<Address>,
    /// What the last action in the panel said, and whether it went wrong.
    pub(crate) said: Option<(SharedString, bool)>,
    /// What answers at an address typed, while Studio looks.
    probing: Option<Task<()>>,
    /// The server a lookup found, highlighted once the rows are listed for the cleared text.
    answered: Option<String>,
    /// Keeps the health of each server and cluster listed checked while the palette shows it.
    watches: Vec<ConnectionWatch>,
    _subscriptions: Vec<Subscription>,
    /// What is observed, and what is watched, by entity: each once however many ways reach it
    /// (the registry's connections at start, a cluster discovery starts, one expanded, a server
    /// found), so a reopened picker holds one observer and one watch of a connection, and a
    /// notification refreshes the rows once.
    observed: HashSet<gpui::EntityId>,
    watched: HashSet<gpui::EntityId>,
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
        let mut state = Self {
            view: View::Graphs,
            expanded: HashSet::new(),
            discovered: HashSet::new(),
            read_planes: HashSet::new(),
            discovering: std::collections::HashMap::new(),
            #[cfg(test)]
            places_taken: 0,
            token,
            label,
            naming: None,
            said: None,
            probing: None,
            answered: None,
            watches: Vec::new(),
            _subscriptions: Vec::new(),
            observed: HashSet::new(),
            watched: HashSet::new(),
        };
        if let Some(registry) = ConnectionRegistry::try_global(cx) {
            state.observe(&registry, cx);
            let (connections, planes) = {
                let registry = registry.read(cx);
                (
                    registry.connections.clone(),
                    registry.control_planes.clone(),
                )
            };
            // Every server and cluster something names (the list, a source, a typed address) is
            // checked while the scope lists it, as a start would leave one it reached for
            // nothing yet. A cluster that only an earlier picker's discovery opened is not: it
            // stays in the registry, and watching all of them would put every one of them
            // outside the discovery window (spec 059, principle IX). Discovery reaches it again,
            // `DISCOVERY_WINDOW` at a time.
            for connection in connections {
                if registry.read(cx).backs_list(&connection, cx) {
                    state.watch(&connection, cx);
                }
                state.observe(&connection, cx);
            }
            for plane in planes {
                state.observe(&plane, cx);
            }
        }
        state
    }

    /// Refreshes the rows when `entity` changes, once however often it is asked for.
    fn observe<T: 'static>(&mut self, entity: &Entity<T>, cx: &mut Context<CommandPalette>) {
        if self.observed.insert(entity.entity_id()) {
            self._subscriptions
                .push(cx.observe(entity, |this, _, cx| this.refresh_graphs(cx)));
        }
    }

    /// Starts `connection` if it has not been and keeps its health checked while the picker
    /// shows, once however often it is asked for.
    fn watch(&mut self, connection: &Entity<Connection>, cx: &mut Context<CommandPalette>) {
        if self.watched.insert(connection.entity_id()) {
            let watch = connection.update(cx, |c, cx| {
                c.connect_if_idle(cx);
                c.watch(cx)
            });
            self.watches.push(watch);
        }
    }

    #[cfg(test)]
    pub(crate) fn watch_for_tests(
        &mut self,
        connection: &Entity<Connection>,
        cx: &mut Context<CommandPalette>,
    ) {
        self.watch(connection, cx);
    }

    /// How many observers and watches the panel holds.
    #[cfg(test)]
    pub(crate) fn held(&self) -> (usize, usize) {
        (self._subscriptions.len(), self.watches.len())
    }

    /// How many places the discovery window has given out, in all.
    #[cfg(test)]
    pub(crate) fn places_taken(&self) -> usize {
        self.places_taken
    }

    /// What the panel says of the last thing done.
    #[cfg(test)]
    pub(crate) fn said_for_tests(&self) -> Option<String> {
        self.said.as_ref().map(|(said, _)| said.to_string())
    }

    /// How many clusters hold a place in the discovery window, and how many have been started.
    #[cfg(test)]
    pub(crate) fn discovery(&self) -> (usize, usize) {
        (self.discovering.len(), self.discovered.len())
    }

    /// Whether one of the panel's fields has the keyboard.
    pub(crate) fn field_focused(&self, window: &Window, cx: &App) -> bool {
        self.token.focus_handle(cx).is_focused(window)
            || self.label.focus_handle(cx).is_focused(window)
    }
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

/// The address keys of the graphs the person pinned, then those opened lately: what a search
/// ranks first among equal graph matches ([`matching::Recency`]). Commands are ranked by their own
/// list.
pub(crate) fn boosted(cx: &App) -> Vec<String> {
    crate::graph_prefs::pinned(cx)
        .into_iter()
        .chain(crate::graph_prefs::recent(cx))
        .collect()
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
        View::Graphs => graph_rows(registry, typed, here, cx, &mut out),
        View::Connections => connection_rows(state, registry, typed, cx, &mut out),
    }
    out.into_iter().unzip()
}

/// The row that shows `view`, in a group of `group`.
fn show_row(view: View, typed: &str, attention: usize, group: Group) -> (GraphRow, Candidate) {
    let (label, key) = view.row(typed, attention);
    (
        GraphRow::Show(view),
        Candidate {
            label,
            key: key.into(),
            group,
            also: String::new(),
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
                also: String::new(),
            },
        ));
    }
}

/// The connection that reaches `at`, when Studio holds one.
fn connection_at(registry: &ConnectionRegistry, at: &At, cx: &App) -> Option<Entity<Connection>> {
    registry
        .connections
        .iter()
        .find(|connection| connection.read(cx).server.at() == *at)
        .cloned()
}

/// The names the operator file gives the graph at `address`: its targets on the same server or
/// cluster whose default graph is the graph, or that have none (the target then names the
/// server, and so each of its graphs). What a person types for a graph they call by its CLI name.
fn aliases(registry: &ConnectionRegistry, address: &Address) -> Vec<String> {
    let operator = registry.operator();
    let mut names: Vec<String> = Vec::new();
    let names_it = |graph: &Option<String>| graph.as_deref().is_none_or(|g| g == address.graph);
    for target in operator.servers() {
        if At::server(&target.endpoint).as_ref() == Some(&address.at)
            && names_it(&target.default_graph)
        {
            names.push(target.name);
        }
    }
    for target in operator.managed() {
        if At::cluster(&target.cluster).as_ref() == Some(&address.at)
            && names_it(&target.default_graph)
        {
            names.push(target.name);
        }
    }
    names.sort();
    names.dedup();
    names
}

/// A graph's row label: its name, then where it lives, then the names the operator file gives it
/// that its name and place do not say already. One text, which a search matches whole; the row
/// shows the name first and the rest muted.
fn graph_label(name: &str, place: &Place, aliases: &[String]) -> String {
    let place = place_words(place);
    let mut label = format!("{name} · {place}");
    for alias in aliases {
        if alias != name && !place.contains(alias.as_str()) {
            label.push_str(" · ");
            label.push_str(alias);
        }
    }
    label
}

/// Every graph a source offers, with the words that say what offers it: the operator file's
/// targets that name a default graph, and the graphs each connection Studio holds listed (a
/// server of the file or typed in, a managed cluster of a control plane). A graph appears once,
/// by its canonical address, in the first source that offers it; one the list holds is not
/// offered.
fn offered_graphs(registry: &ConnectionRegistry, cx: &App) -> Vec<(Entry, String)> {
    let config = || "From your config file".to_owned();
    let mut offered: Vec<(Entry, String)> = Vec::new();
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
        let Some(graphs) = c.listed_graph_ids() else {
            continue;
        };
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
        for graph in graphs {
            let mut entry = Entry::new(Address::new(c.server.at(), graph), origin.clone());
            if c.server.cluster.is_some() {
                entry.endpoint = Some(c.server.url.clone());
            }
            offered.push((entry, source.clone()));
        }
    }
    offered
}

/// The servers and clusters Studio holds that need the person (a sign-in, a token, access) or
/// that do not answer, each as the row Connections lists them by: its panel holds the field or
/// the button that fixes it, or Try again. The environment's server is left out: it is the
/// development server's, and no row of the person's.
fn server_rows(registry: &ConnectionRegistry, cx: &App) -> Vec<(GraphRow, Candidate)> {
    let mut rows = Vec::new();
    for connection in &registry.connections {
        let c = connection.read(cx);
        if c.server.source == ServerSource::Environment {
            continue;
        }
        let Some(failure) = open_failure::connection_failure(c, cx) else {
            continue;
        };
        let origin = registry.origin_for(connection, cx);
        let source = match (&origin, &c.server.cluster) {
            (Origin::ControlPlane, Some(cluster)) => format!(
                "From {}",
                registry
                    .plane_at(&cluster.route, cx)
                    .map(|plane| plane.read(cx).name())
                    .unwrap_or_else(|| "a control plane".into())
            ),
            (Origin::Config { .. }, _) => "From your config file".to_owned(),
            _ => format!("From {}", graph_list::server_name(&c.server.url)),
        };
        let place = place_at(&c.server.at(), None, Some(c), registry, cx);
        rows.push((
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
                also: String::new(),
            },
        ));
    }
    rows
}

/// How many things Connections holds that need the person: a server or cluster that asks for
/// something or does not answer, and a control plane with no sign-in.
fn attention(registry: &ConnectionRegistry, cx: &App) -> usize {
    let planes = registry
        .control_planes
        .iter()
        .filter(|plane| !signed_in(plane.read(cx)))
        .count();
    planes + server_rows(registry, cx).len()
}

/// The rows Graphs lists: every graph known or reachable, once each; and the way to Connections.
///
/// Each graph is the first of these that holds its canonical address: a graph of the person's
/// list, one the environment's server serves (never added, rule 6 of spec 053), then one a
/// source offers. Without text they take the order the sections give: pinned, recent, then by
/// place and graph (the one order of every list of graphs).
fn graph_rows(
    registry: &ConnectionRegistry,
    typed: &str,
    here: Option<&Address>,
    cx: &App,
    out: &mut Vec<(GraphRow, Candidate)>,
) {
    let pinned = crate::graph_prefs::pinned(cx);
    let recent = crate::graph_prefs::recent(cx);
    // Each row with the place it takes in the list.
    type Order = (Section, usize, (String, String));
    let mut graphs: Vec<(Order, GraphRow, Candidate)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    // A hidden graph is left out whichever source offers it, and still counts as seen, so no
    // other source lists it in its place. Nothing else about it changes.
    let hidden: HashSet<String> = crate::graph_prefs::hidden(cx)
        .into_iter()
        .map(|hidden| hidden.key)
        .collect();
    for entry in registry.entries() {
        let address = &entry.address;
        if !seen.insert(address.key()) || hidden.contains(&address.key()) {
            continue;
        }
        let connection = connection_at(registry, &address.at, cx);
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
        let key = address.key();
        let (section, at) = section_of(&key, &pinned, &recent);
        let candidate = Candidate {
            label: graph_label(&name, &place, &aliases(registry, address)),
            key: format!("graph:{key}"),
            group: Group::Graph,
            also: String::new(),
        };
        let order = (
            section,
            at,
            graph_list::order_key(&place_words(&place), &name),
        );
        graphs.push((
            order,
            GraphRow::Listed {
                address: address.clone(),
                name,
                place,
                need,
                connection,
                origin: origin_words(&entry.origin, plane_name),
                here: here == Some(address),
                pinned: section == Section::Pinned,
            },
            candidate,
        ));
    }
    // The environment's server's graphs, opened where they are named, never added (rule 6).
    for (address, connection) in registry.environment_graphs(cx) {
        if !seen.insert(address.key()) || hidden.contains(&address.key()) {
            continue;
        }
        let place = place_at(&address.at, None, Some(connection.read(cx)), registry, cx);
        let candidate = Candidate {
            label: graph_label(&address.graph, &place, &[]),
            key: format!("graph:{}", address.key()),
            group: Group::Graph,
            also: String::new(),
        };
        let order = (
            Section::Place,
            0,
            graph_list::order_key(&place_words(&place), &address.graph),
        );
        let here = here == Some(&address);
        graphs.push((
            order,
            GraphRow::Served {
                address,
                place,
                here,
            },
            candidate,
        ));
    }
    for (entry, source) in offered_graphs(registry, cx) {
        let key = entry.address.key();
        if !seen.insert(key.clone()) || hidden.contains(&key) {
            continue;
        }
        let connection = connection_at(registry, &entry.address.at, cx);
        let place = place_at(
            &entry.address.at,
            Some(&entry),
            connection.as_ref().map(|c| c.read(cx)),
            registry,
            cx,
        );
        let name = entry.address.graph.clone();
        let (section, at) = section_of(&key, &pinned, &recent);
        let candidate = Candidate {
            label: graph_label(&name, &place, &aliases(registry, &entry.address)),
            key: format!("offer:{key}"),
            group: Group::Graph,
            also: String::new(),
        };
        let order = (
            section,
            at,
            graph_list::order_key(&place_words(&place), &name),
        );
        graphs.push((
            order,
            GraphRow::Offered {
                entry,
                place,
                source,
                pinned: section == Section::Pinned,
            },
            candidate,
        ));
    }
    // Every list of graphs takes one order: by section, then by place, then by graph (spec 053).
    graphs.sort_by(|a, b| a.0.cmp(&b.0));
    out.extend(
        graphs
            .into_iter()
            .map(|(_, row, candidate)| (row, candidate)),
    );
    out.push(show_row(
        View::Connections,
        typed,
        attention(registry, cx),
        Group::Way,
    ));
}

/// The rows Connections lists: back to the graphs, the address typed, what needs the person
/// (a server or cluster that asks for a token, a sign-in or a retry; a control plane to sign in
/// to), each control plane's clusters, a graph to open by its id, and the recipe for a graph on
/// this computer.
fn connection_rows(
    state: &GraphsState,
    registry: &ConnectionRegistry,
    typed: &str,
    cx: &App,
    out: &mut Vec<(GraphRow, Candidate)>,
) {
    out.push(show_row(View::Graphs, typed, 0, Group::Offer));
    if looks_like_address(typed) {
        out.push((
            GraphRow::AddAddress {
                url: typed.to_owned(),
            },
            Candidate {
                label: format!("Look up {typed}"),
                key: "add-address".into(),
                group: Group::Offer,
                also: String::new(),
            },
        ));
    }
    let mut servers = server_rows(registry, cx);
    servers.sort_by_cached_key(|(row, candidate)| match row {
        GraphRow::Server { source, .. } => (source.clone(), candidate.label.to_lowercase()),
        _ => Default::default(),
    });
    out.extend(servers);
    sign_in_rows(registry, cx, out);
    cluster_rows(state, registry, cx, out);
    // A server that lists no graphs to the person's credential is asked for the graph by its
    // id: what was typed names it, else the row says to type it. These rows come after every
    // row that names something the person has (a cluster, a server, a sign-in): what is typed
    // to find one of those also reads as an id, and must not take the highlight from it.
    if !looks_like_address(typed) {
        let graph =
            (!typed.is_empty() && !typed.contains(char::is_whitespace)).then(|| typed.to_owned());
        for connection in &registry.connections {
            let c = connection.read(cx);
            if c.server.source == ServerSource::Environment || !c.listing_denied() {
                continue;
            }
            let place = place_at(&c.server.at(), None, Some(c), registry, cx);
            let label = match &graph {
                Some(graph) => format!("Open {graph} on {}", place_words(&place)),
                None => format!("Open a graph by its ID on {}", place_words(&place)),
            };
            out.push((
                GraphRow::OpenById {
                    connection: connection.clone(),
                    place,
                    graph: graph.clone(),
                },
                Candidate {
                    label,
                    key: format!("open-by-id:{}", c.server.url),
                    group: Group::Offer,
                    also: String::new(),
                },
            ));
        }
    }
    out.push((
        GraphRow::Local,
        Candidate {
            label: "Make a graph on this computer".into(),
            key: "local-graph".into(),
            group: Group::Way,
            also: String::new(),
        },
    ));
}

/// The clusters Connections lists: each signed in control plane's organizations and their
/// clusters, a cluster shown with its graphs.
fn cluster_rows(
    state: &GraphsState,
    registry: &ConnectionRegistry,
    cx: &App,
    out: &mut Vec<(GraphRow, Candidate)>,
) {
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
                also: String::new(),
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
                        also: String::new(),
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
                    out.push((
                        GraphRow::ClusterGraph {
                            plane: plane.clone(),
                            organization: id.clone(),
                            organization_name: organization_name.clone(),
                            cluster: cluster.clone(),
                            graph: graph.clone(),
                        },
                        Candidate {
                            // Under its cluster, a graph is named alone.
                            label: graph.clone(),
                            key: format!("{key}/{graph}"),
                            group: Group::Cluster,
                            also: String::new(),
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
    /// Looks into the clusters of every control plane signed in to for the graphs they serve,
    /// while the picker lists graphs, so a cluster's graphs are in the list without the person
    /// opening the cluster.
    ///
    /// Bounded: at most [`DISCOVERY_WINDOW`] clusters at a time, each with one connection and one
    /// listing that run off the main thread. A cluster leaves the window when it has answered,
    /// failed or had [`DISCOVERY_TIMEOUT`], and the next starts, so every eligible cluster is
    /// looked into once, however slowly some answer and whatever fails. It asks for nothing the
    /// person did not already give: a control plane with no sign-in is not signed in to (its
    /// row in Connections offers it), a cluster's data token comes from the sign-in held, and a
    /// server that wants a token or a sign-in is marked and counted, not given one. It reads no
    /// disk and scans no network: only the clusters a control plane lists. It stops when the
    /// picker closes: no cluster not yet started is started, and the places held are let go.
    pub(crate) fn discover_clusters(&mut self, cx: &mut Context<Self>) {
        if !matches!(
            self.mode.scope(),
            Some(crate::Scope::Graphs | crate::Scope::All)
        ) {
            return;
        }
        let Some(registry) = ConnectionRegistry::try_global(cx) else {
            return;
        };
        // A cluster that has settled gives up its place.
        if let Some(state) = self.graphs.as_ref() {
            let settled: Vec<String> = state
                .discovering
                .iter()
                .filter(|(_, held)| {
                    let connection = held.connection.read(cx);
                    // Held through the connect or the list read it is waiting for.
                    !connection.listing_in_flight()
                        && !matches!(
                            connection.state,
                            graph_store::ConnectionState::Idle
                                | graph_store::ConnectionState::Connecting
                        )
                })
                .map(|(key, _)| key.clone())
                .collect();
            if let Some(state) = self.graphs.as_mut() {
                for key in settled {
                    state.discovering.remove(&key);
                }
            }
        }
        // Clusters passed over as already answered take no place, so the pass is made again
        // for the next: the window is filled with clusters that need looking into.
        loop {
            let planes = registry.read(cx).control_planes.clone();
            let mut open: Vec<(Entity<ControlPlane>, String, ClusterView, String)> = Vec::new();
            let mut unread: Vec<Entity<ControlPlane>> = Vec::new();
            {
                let Some(state) = self.graphs.as_ref() else {
                    return;
                };
                let mut room = DISCOVERY_WINDOW.saturating_sub(state.discovering.len());
                'planes: for plane in &planes {
                    let p = plane.read(cx);
                    if !signed_in(p) {
                        continue;
                    }
                    let Some(Organizations::Listed(organizations)) = p.organizations() else {
                        if p.organizations().is_none()
                            && !state.read_planes.contains(&plane.entity_id())
                        {
                            unread.push(plane.clone());
                        }
                        continue;
                    };
                    for organization in organizations {
                        let id = &organization.organization_id;
                        let Some(Listing::Listed(listed)) = p.listing(id) else {
                            continue;
                        };
                        for cluster in &listed.data.clusters {
                            if room == 0 {
                                break 'planes;
                            }
                            if crate::organizations::is_purged(cluster)
                                || cluster.data_endpoint.is_none()
                            {
                                continue;
                            }
                            let key = cluster_key(p, id, &cluster.cluster_id);
                            if state.discovered.contains(&key) {
                                continue;
                            }
                            room -= 1;
                            open.push((plane.clone(), id.clone(), cluster.clone(), key));
                        }
                    }
                }
            }
            if let Some(state) = self.graphs.as_mut() {
                for plane in &unread {
                    state.read_planes.insert(plane.entity_id());
                }
            }
            for plane in unread {
                plane.update(cx, |plane, cx| plane.read_clusters(cx));
            }
            let mut skipped = false;
            for (plane, organization, cluster, key) in open {
                let connection = registry.update(cx, |registry, cx| {
                    registry.open_cluster(&plane, &organization, &cluster, cx)
                });
                if let Some(state) = self.graphs.as_mut() {
                    state.discovered.insert(key.clone());
                }
                let Some(connection) = connection else {
                    continue;
                };
                // What an earlier picker left decides what is done, once in this picker:
                // - never started: connected and watched, as a first look;
                // - unreachable (the network failed): connected again, which reads its list;
                // - ready with a graph list that failed: the list read again, and nothing
                //   else: no health check is made for it;
                // - anything else (a list read or refused, a token or sign-in wanted, a
                //   release this Studio does not speak) has its graphs or its mark already.
                //   Looking again would send its owed renewal and lapsed health check at once,
                //   and the answers would free the whole window at once, so every cluster held
                //   would be asked together: no place, no watch; Connections' Try again is
                //   its retry. It is still observed, so a change to it refreshes the rows.
                let looking = Looking::of(connection.read(cx));
                if looking == Looking::Skip {
                    skipped = true;
                    if let Some(state) = self.graphs.as_mut() {
                        state.observe(&connection, cx);
                    }
                    continue;
                }
                let watch = connection.update(cx, |c, cx| match looking {
                    Looking::Start => {
                        c.connect_if_idle(cx);
                        Some(c.watch(cx))
                    }
                    Looking::Reconnect => {
                        c.connect(cx);
                        None
                    }
                    Looking::Relist | Looking::Skip => {
                        c.list_graphs_again(cx);
                        None
                    }
                });
                let held = key.clone();
                let timeout = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(DISCOVERY_TIMEOUT).await;
                    this.update(cx, |this, cx| {
                        if let Some(state) = this.graphs.as_mut() {
                            state.discovering.remove(&held);
                        }
                        this.refresh_graphs(cx);
                    })
                    .ok();
                });
                let Some(state) = self.graphs.as_mut() else {
                    return;
                };
                state.observe(&connection, cx);
                #[cfg(test)]
                {
                    state.places_taken += 1;
                }
                state.discovering.insert(
                    key,
                    Discovering {
                        connection,
                        _watch: watch,
                        _timeout: timeout,
                    },
                );
            }
            if !skipped {
                break;
            }
        }
    }

    /// Lists the Graphs scope's rows again: the list, a source, a connection or a sign-in
    /// changed. The highlight stays on its row.
    pub(crate) fn refresh_graphs(&mut self, cx: &mut Context<Self>) {
        self.discover_clusters(cx);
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
            GraphRow::Listed { .. }
            | GraphRow::Served { .. }
            | GraphRow::Offered { .. }
            | GraphRow::ClusterGraph { .. } => ("Open", true),
            GraphRow::OpenById { graph: Some(_), .. } => ("Open", true),
            GraphRow::OpenById { graph: None, .. } => return None,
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
            GraphRow::Listed { address, .. } | GraphRow::Served { address, .. } => {
                self.open_address(&address, keep, window, cx)
            }
            GraphRow::Offered { entry, .. } => {
                let address = entry.address.clone();
                registry.update(cx, |registry, cx| registry.add_entry(entry, cx));
                self.open_address(&address, keep, window, cx);
            }
            GraphRow::OpenById {
                connection,
                graph: Some(graph),
                ..
            } => {
                // Only tried: the list takes the graph once its window has read its schema, so a
                // mistyped id, or a server that has no such graph, saves nothing.
                let address = registry.update(cx, |registry, cx| {
                    registry.try_graph(&connection, &graph, cx)
                });
                self.open_address(&address, keep, window, cx);
            }
            // Nothing is typed: the panel says to type the graph's id.
            GraphRow::OpenById { graph: None, .. } => {}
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
                        state.watch(&connection, cx);
                        state.observe(&connection, cx);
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

    /// Shows `view` in place of the one shown. An address typed in Graphs goes to Connections
    /// with it, which looks at it at once; every other way starts with nothing typed.
    pub(crate) fn show_view(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.graphs.as_mut() else {
            return;
        };
        let typed = self.query.read(cx).text(cx).trim().to_owned();
        let carried =
            (state.view == View::Graphs && view == View::Connections && looks_like_address(&typed))
                .then_some(typed);
        state.view = view;
        state.said = None;
        if view == View::Connections {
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
        self.select((view == View::Connections) as usize, cx);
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
                                state.watch(&connection, cx);
                                state.observe(&connection, cx);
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
                            state.observe(&plane, cx);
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

    /// Names the graph the panel names with what was typed, or by its id again when empty. A
    /// name is Studio's own and local: it changes nothing on the server. A graph a source offers
    /// that the list does not hold is kept in the list by it, as opening it keeps it (spec 053).
    pub(crate) fn save_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.graphs.as_mut() else {
            return;
        };
        let Some(address) = state.naming.take() else {
            return;
        };
        let label = state.label.read(cx).text(cx).trim().to_owned();
        ConnectionRegistry::global(cx).update(cx, |registry, cx| {
            if !registry.lists(&address)
                && !label.is_empty()
                && let Some((entry, _)) = offered_graphs(registry, cx)
                    .into_iter()
                    .find(|(entry, _)| entry.address == address)
            {
                registry.add_entry(entry, cx);
            }
            registry.set_label(&address, Some(label), cx)
        });
        window.focus(&self.query.focus_handle(cx), cx);
        self.refresh_graphs(cx);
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
        state.said = None;
        window.focus(&state.label.focus_handle(cx), cx);
        cx.notify();
    }

    /// Opens the highlighted graph's menu at `position`. One menu, from a right click, the
    /// row's ellipsis or the keyboard (`OpenGraphMenu`): Pin or Unpin, Rename…, Copy address and
    /// Hide. Each changes only what Studio keeps on this computer: nothing here deletes
    /// anything, so nothing asks first.
    pub(crate) fn open_graph_menu(
        &mut self,
        position: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((address, name, place)) = self.selected_graph_row().and_then(GraphRow::subject)
        else {
            return;
        };
        // The environment's server's graphs are in no list: nothing to pin or name there.
        let keeps = self
            .selected_graph_row()
            .is_some_and(|row| row.pinnable().is_some());
        let pinned = crate::graph_prefs::pinned(cx).contains(&address.key());
        let palette = cx.entity().downgrade();
        let focus = self.query.focus_handle(cx);
        let menu = studio_ui::ds::menu::ContextMenu::build(window, cx, move |menu, _, _| {
            let on = |f: fn(
                &mut CommandPalette,
                &Address,
                &mut Window,
                &mut Context<CommandPalette>,
            )| {
                let (palette, address) = (palette.clone(), address.clone());
                move |window: &mut Window, cx: &mut App| {
                    palette
                        .update(cx, |this, cx| f(this, &address, window, cx))
                        .ok();
                }
            };
            let hide = {
                let (palette, address, name, place) = (
                    palette.clone(),
                    address.clone(),
                    name.clone(),
                    place.clone(),
                );
                move |_: &mut Window, cx: &mut App| {
                    palette
                        .update(cx, |this, cx| this.hide_graph(&address, &name, &place, cx))
                        .ok();
                }
            };
            let mut menu = menu.context(focus);
            if keeps {
                menu = menu
                    .entry(
                        if pinned { "Unpin" } else { "Pin" },
                        Some(Box::new(TogglePinnedGraph)),
                        on(|this, address, _, cx| this.toggle_pin(address, cx)),
                    )
                    .entry(
                        "Rename…",
                        None,
                        on(|this, address, window, cx| this.ask_name(address.clone(), window, cx)),
                    );
            }
            menu.entry(
                "Copy address",
                None,
                on(|this, address, _, cx| this.copy_address(address, cx)),
            )
            .separator()
            .entry("Hide", None, hide)
        });
        let subscription = cx.subscribe_in(
            &menu,
            window,
            |this, _, _: &gpui::DismissEvent, window, cx| {
                this.graph_menu = None;
                window.focus(&this.query.focus_handle(cx), cx);
                cx.notify();
            },
        );
        // A right click takes the focus to its row after this handler: ask for it once that is
        // done, so the menu has the keys.
        let focus = menu.focus_handle(cx);
        window.focus(&focus, cx);
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
        self.graph_menu = Some((menu, position, subscription));
        cx.notify();
    }

    /// The action: opens the highlighted graph's menu beside its row.
    pub(crate) fn open_graph_menu_action(
        &mut self,
        _: &OpenGraphMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self.row_bounds.get().map_or_else(
            || window.mouse_position(),
            |bounds| bounds.bottom_right() - gpui::point(px(space::XXL), px(space::XXL)),
        );
        self.open_graph_menu(at, window, cx);
    }

    /// Copies the address of `address`'s graph: its server's URL and its id, which hold no
    /// credential and no query (the address is canonical, `address::`), so it is safe to paste
    /// anywhere.
    fn copy_address(&mut self, address: &Address, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(address.copy_text()));
        if let Some(state) = self.graphs.as_mut() {
            state.said = Some((
                format!("Copied the address of {}.", address.graph).into(),
                false,
            ));
        }
        cx.notify();
    }

    /// Hides the graph from this picker, and says how to show it again. Local presentation
    /// only: the graph, its connection, its windows, its pin and everything Studio saved of it
    /// stay, and a source that offers it again does not bring it back.
    pub(crate) fn hide_graph(
        &mut self,
        address: &Address,
        name: &str,
        place: &Place,
        cx: &mut Context<Self>,
    ) {
        use crate::graph_prefs::{Hidden, Hiding};
        let said = match crate::graph_prefs::hide(
            Hidden {
                key: address.key(),
                name: name.to_owned(),
                place: place_words(place),
            },
            cx,
        ) {
            Hiding::Hidden => format!("Hid {name}. Show it again in Settings › Connections."),
            Hiding::Full => format!(
                "Not hidden: {} graphs are. Show some in Settings › Connections first.",
                crate::graph_prefs::HIDE_CAP
            ),
        };
        if let Some(state) = self.graphs.as_mut() {
            state.said = Some((said.into(), false));
        }
        self.refresh_graphs(cx);
    }

    /// Pins the graph at `address`, or unpins it. A place in the picker and nothing more: the
    /// graph stays where it is, in the list or on its source, whichever the person does here.
    pub(crate) fn toggle_pin(&mut self, address: &Address, cx: &mut Context<Self>) {
        use crate::graph_prefs::{PIN_CAP, Pinning};
        let now = crate::graph_prefs::toggle_pin(&address.key(), cx);
        if let Some(state) = self.graphs.as_mut() {
            state.said = Some((
                match now {
                    Pinning::Pinned => format!("Pinned {} at the top.", address.graph),
                    Pinning::Unpinned => format!("Unpinned {}.", address.graph),
                    Pinning::Full => format!(
                        "Not pinned: {PIN_CAP} graphs are. Unpin one to pin {}.",
                        address.graph
                    ),
                }
                .into(),
                false,
            ));
        }
        self.refresh_graphs(cx);
    }

    /// The action: pins or unpins the highlighted graph, where one is highlighted that can be.
    pub(crate) fn toggle_pinned_graph(
        &mut self,
        _: &TogglePinnedGraph,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(address) = self.selected_graph_row().and_then(GraphRow::pinnable) else {
            return;
        };
        self.toggle_pin(&address, cx);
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
                // A graph open in a window, or in one being opened, keeps its address and its
                // place in the list until it is closed (spec 053, Correction 16).
                let held = studio_workspace::graph_windows::window_saving(address, cx);
                let open = held.is_held();
                if need.is_none() {
                    status = match held {
                        GraphWindow::Open(..) if *here => Some("Open in this window".into()),
                        GraphWindow::Open(..) => Some("Open in another window".into()),
                        GraphWindow::Opening => Some("Opening in a new window".into()),
                        GraphWindow::Free => None,
                    };
                }
                // Why a button that changes its address is off, on the button.
                let held =
                    format!("Close {name} in its window first: its tabs are saved by address");
                if state.naming.as_ref() == Some(address) {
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
                        }
                        None => lines.push(text(origin.to_string())),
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
            GraphRow::Offered { source, .. } => {
                status = Some(source.clone().into());
                lines.push(text("↵ opens it; ⌘↵ in a window of its own.".into()));
            }
            GraphRow::OpenById { place, graph, .. } => lines.push(text(match graph {
                Some(graph) => format!(
                    "{} does not list its graphs to you. ↵ opens {graph} there if it is there.",
                    place_words(place)
                ),
                None => format!(
                    "{} does not list its graphs to you. Type a graph's ID to open it there.",
                    place_words(place)
                ),
            })),
            GraphRow::Served { here, .. } => {
                if *here {
                    status = Some("Open in this window".into());
                }
                lines.push(text(
                    "Served by Studio's environment server (OMNIGRAPH_STUDIO_SERVER). ↵ opens it, \
                     ⌘↵ in a window of its own."
                        .into(),
                ));
            }
            GraphRow::AddAddress { .. } => lines.push(text(
                "↵ looks at what answers there: a server's graphs are then listed with the \
                 others, a control plane asks you to sign in."
                    .into(),
            )),
            GraphRow::Show(View::Connections) => lines.push(text(
                "Connect a server or a control plane by its address, sign in, try again, or \
                 open a graph by its ID."
                    .into(),
            )),
            GraphRow::SignIn { plane } => lines.push(text(format!(
                "Signs in to {} in your browser: the graphs of its clusters are then listed.",
                plane.read(cx).name()
            ))),
            // A view's row says nothing of its own; what the last action said still shows.
            GraphRow::Show(_) if state.said.is_none() => return None,
            GraphRow::Show(_) => {}
            GraphRow::Local => {
                lines.push(text(
                    "Paste this into your coding agent. It installs Omnigraph, makes a graph on \
                     this computer and opens it here."
                        .into(),
                ));
                rows.push(
                    ds::prompt_field("local-prompt", crate::first_run::PROMPT, cx)
                        .into_any_element(),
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
            GraphRow::ClusterGraph { .. } => lines.push(text("↵ opens it.".into())),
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
