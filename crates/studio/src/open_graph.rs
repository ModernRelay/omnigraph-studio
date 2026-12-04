//! "Open a graph" (spec 003, spec 053): the servers and clusters of the graph list and those the
//! sources offer (the operator file's targets, the control planes' clusters), each server's
//! graphs with those in the list marked, a graph id field, and Add by address, which takes a
//! server's URL and a graph id, or a control plane's route. A graph opened here is added to the
//! list. A server that refuses Studio and offers no sign-in asks for a token, which Studio keeps
//! in its own keychain. ↑, ↓ and Tab (Zed's select actions) move through the servers, the chosen
//! one's graphs and the id field; ↵ runs the row.

use editor::{Editor, EditorEvent};
use gpui::{
    App, Context, DismissEvent, Entity, EntityId, EventEmitter, FocusHandle, Focusable, Render,
    ScrollHandle, SharedString, Subscription, Task, WeakEntity, Window,
};
use graph_client::Unauthorized;
use graph_store::graph_list::{Address, Drift, Entry, Origin};
use graph_store::operator_file::ManagedTarget;
use graph_store::sign_in::{Kept, SignIn, left_in_keychain};
use graph_store::{
    Connection, ConnectionEvent, ConnectionRegistry, ConnectionState, ConnectionWatch,
    ControlPlane, Found, GraphListing, HeldRefusal, ServerSource,
};
use studio_ui::ds::Tipped;
use studio_ui::ds::{self, MenuRow, size, space};
use studio_workspace::ModalView;
use studio_workspace::{Workspace, connection_color};

use crate::first_run::{self, Choice};
use crate::organizations;
use ui::prelude::*;

mod planes;

/// Where the keyboard is in the dialog: a server, one of the chosen server's graphs, or a field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Server(EntityId),
    /// A control plane's one row in the sidebar while it lists no organizations: ↵ signs in,
    /// cancels a sign-in under way, or reads its organizations again (spec 021).
    Plane(EntityId),
    /// An organization in the sidebar, under its control plane: moving to it shows its
    /// clusters, and ↵ goes to the first.
    Organization(EntityId, String),
    /// A cluster of an organization's pane that opens from its control plane, or that chooses
    /// the operator file's managed target naming it: its organization and `cluster_id`.
    Cluster(EntityId, String, String),
    Graph(String),
    /// The field for a new token, shown when the server refused the token.
    Token,
    /// The graph id field.
    GraphId,
    /// A row of the start screen (spec 029).
    Choice(Choice),
}

/// What the start screen shows: its choices, or the recipe for a graph on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Start {
    Choices,
    Local,
}

/// The recipe's server, added and waited for: checked every [`first_run::WAIT_EVERY`] while the
/// pane waits, for at most [`first_run::WAIT_AT_MOST`].
struct Waiting {
    connection: Entity<Connection>,
    /// The wait ran out without an answer.
    gave_up: bool,
    _task: Option<Task<()>>,
}

/// Get started's Omnigraph Cloud row while it offers the waitlist (spec 047): what Cloud is
/// today, its waitlist link beside it (the row's own ↵ goes to Sign in).
pub(crate) const CLOUD_PREVIEW_LINE: &str = "In private preview.";
/// Get started's Omnigraph Cloud row with the `default_control_plane` address empty.
pub(crate) const CLOUD_OFF_LINE: &str = "Turned off in Settings.";
/// What choosing that row says, beside the link to the setting.
pub(crate) const CLOUD_OFF: &str = "Omnigraph Cloud is off: its address is empty.";

/// Opens Settings at Omnigraph Cloud in the dialog's window: what the link beside [`CLOUD_OFF`]
/// does. The app hands it to the dialog, which knows nothing of Settings.
pub(crate) type OpenCloudSettings = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);

/// Where a line the dialog says is shown: beside what it is about (constitution VII).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Said {
    /// Under the pane: about the server or cluster chosen.
    Pane,
    /// Under the graph id field and Open.
    GraphId,
    /// Under the token question's field and Save token.
    Token,
    /// Under the add form's buttons: the add's refusal.
    Add,
    /// Under the add form's buttons, as progress rather than an error.
    Adding,
    /// Under the pane: Omnigraph Cloud is off, with a link to its setting (spec 047).
    CloudOff,
}

pub struct OpenGraphModal {
    workspace: WeakEntity<Workspace>,
    /// What the link to Omnigraph Cloud's setting does ([`OpenCloudSettings`]).
    open_cloud_settings: OpenCloudSettings,
    focus_handle: FocusHandle,
    /// The servers listed, as the registry last held them.
    connections: Vec<Entity<Connection>>,
    /// A subscription to each listed server's state, by the server's entity, and a watch that
    /// keeps its health checked while the dialog shows it ([`Connection::watch`]).
    followed: Vec<(EntityId, Subscription, ConnectionWatch)>,
    selected: Option<Entity<Connection>>,
    /// The control plane, and its organization, the pane shows in place of the selected
    /// server's graphs.
    plane_shown: Option<planes::Shown>,
    /// The row or field ↑, ↓ and Tab moved to, which ↵ runs.
    cursor: Option<Place>,
    graph_id: Entity<Editor>,
    adding: bool,
    /// The start screen, shown in place of the add form while no server is listed (spec 029).
    start: Option<Start>,
    /// The recipe's server, while the dialog waits for it to answer.
    waiting: Option<Waiting>,
    new_url: Entity<Editor>,
    /// The graph to open on the server added, for one that does not list its graphs (spec 029).
    new_graph: Entity<Editor>,
    /// The address being added, while Studio finds what answers there.
    _adding: Option<Task<()>>,
    /// The token the token question asks for.
    replacement_token: Entity<Editor>,
    /// The graph whose removal the pane asks about (spec 053, Removing), and the count of its
    /// saved queries on this computer.
    removing: Option<(Address, usize)>,
    /// The graph the pane names (its label in the list), with the field the name is typed in.
    naming: Option<Address>,
    label: Entity<Editor>,
    error: Option<SharedString>,
    /// Where [`Self::error`] shows: beside the field or button it is about.
    error_at: Said,
    /// The server and graph lists, which scroll within the dialog: the keyboard's row is
    /// scrolled into view ([`Self::move_to`]).
    servers_scroll: ScrollHandle,
    graphs_scroll: ScrollHandle,
    /// The control planes Studio holds, and the operator file's managed targets, as the registry
    /// last held them (spec 021, spec 053).
    planes: Vec<Entity<ControlPlane>>,
    managed: Vec<ManagedTarget>,
    /// A subscription to each control plane shown, by its entity.
    followed_planes: Vec<(EntityId, Subscription)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DismissEvent> for OpenGraphModal {}

impl ModalView for OpenGraphModal {}

impl Focusable for OpenGraphModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn input(placeholder: &str, window: &mut Window, cx: &mut App) -> Entity<Editor> {
    cx.new(|cx| {
        let mut editor = Editor::single_line(window, cx);
        editor.set_placeholder_text(placeholder, window, cx);
        editor
    })
}

impl OpenGraphModal {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        open_cloud_settings: OpenCloudSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let registry = ConnectionRegistry::global(cx);
        // The sources are read as the dialog opens (spec 053, Sources), and the servers it
        // lists are checked.
        registry.update(cx, |registry, cx| registry.read_sources_again(cx));
        let connections = shown_connections(&registry, cx);
        for connection in &connections {
            connection.update(cx, |connection, cx| connection.connect_if_idle(cx));
        }
        // A new read of the operator file, or a graph added, can add or drop servers: the dialog
        // lists and follows what the registry holds now.
        let observe = cx.observe_in(&registry, window, |this, registry, window, cx| {
            this.follow(shown_connections(&registry, cx), window, cx);
            let (planes, managed) = {
                let registry = registry.read(cx);
                (
                    registry.control_planes.clone(),
                    registry.operator().managed(),
                )
            };
            this.follow_planes(planes, managed, cx);
        });
        let (planes, managed) = {
            let registry = registry.read(cx);
            (
                registry.control_planes.clone(),
                registry.operator().managed(),
            )
        };
        let mut this = Self::build(
            workspace,
            open_cloud_settings,
            connections,
            vec![observe],
            window,
            cx,
        );
        this.follow_planes(planes, managed, cx);
        this
    }

    /// The dialog over `connections`, kept in line with the registry by `subscriptions`.
    fn build(
        workspace: WeakEntity<Workspace>,
        open_cloud_settings: OpenCloudSettings,
        connections: Vec<Entity<Connection>>,
        mut subscriptions: Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let graph_id = input("Graph id, for example knowledge", window, cx);
        let new_url = input(
            "A server's URL, or a control plane's https:// address",
            window,
            cx,
        );
        let new_graph = input("Graph id, for a server; empty lists its graphs", window, cx);
        let replacement_token = input("Token", window, cx);
        let label = input("A name, for example Knowledge (prod)", window, cx);
        replacement_token.update(cx, |editor, cx| editor.set_masked(true, cx));
        // An error is about what was typed: typing again clears it. Typing in a field puts the
        // keyboard there, so ↵ uses what was typed. A field the dialog clears while the
        // keyboard is elsewhere was not typed in.
        for (editor, place) in [
            (&graph_id, Some(Place::GraphId)),
            (&new_url, None),
            (&new_graph, None),
            (&replacement_token, Some(Place::Token)),
        ] {
            subscriptions.push(cx.subscribe_in(
                editor,
                window,
                move |this, editor, event: &EditorEvent, window, cx| {
                    if let EditorEvent::BufferEdited = event
                        && editor.focus_handle(cx).is_focused(window)
                    {
                        this.error = None;
                        if place.is_some() {
                            this.cursor = place.clone();
                        }
                        cx.notify();
                    }
                },
            ));
        }
        let selected = first_choice(&connections, cx);
        // A server the dialog shows first is connected, as one chosen in it is.
        if let Some(connection) = &selected {
            connection.update(cx, |connection, cx| connection.connect_if_idle(cx));
        }
        // With no server listed the dialog starts on its choices, the first under the keyboard.
        let start = connections.is_empty().then_some(Start::Choices);
        let mut this = Self {
            workspace,
            open_cloud_settings,
            focus_handle: cx.focus_handle(),
            connections: Vec::new(),
            followed: Vec::new(),
            cursor: match &selected {
                Some(connection) => Some(Place::Server(connection.entity_id())),
                None => Some(Place::Choice(Choice::Cloud)),
            },
            selected,
            plane_shown: None,
            graph_id,
            adding: false,
            start,
            waiting: None,
            new_url,
            new_graph,
            replacement_token,
            removing: None,
            naming: None,
            label,
            _adding: None,
            error: None,
            error_at: Said::Pane,
            servers_scroll: ScrollHandle::new(),
            graphs_scroll: ScrollHandle::new(),
            planes: Vec::new(),
            managed: Vec::new(),
            followed_planes: Vec::new(),
            _subscriptions: subscriptions,
        };
        // The clusters are held while the dialog is open, and let go when it closes (spec 021).
        this._subscriptions.push(cx.on_release(|this, cx| {
            for plane in &this.planes {
                plane.update(cx, |plane, cx| plane.forget_clusters(cx));
            }
        }));
        this.follow(connections, window, cx);
        this
    }

    /// Shows `planes`, the control planes the registry holds now, with `managed`, the operator file's
    /// managed targets. Each signed-in plane's clusters are read once as the dialog shows it, and
    /// once more when a sign-in lands while it is open; never on a timer (spec 021).
    fn follow_planes(
        &mut self,
        planes: Vec<Entity<ControlPlane>>,
        managed: Vec<ManagedTarget>,
        cx: &mut Context<Self>,
    ) {
        let listed = |id: EntityId| planes.iter().any(|p| p.entity_id() == id);
        self.followed_planes.retain(|(id, _)| listed(*id));
        for plane in &planes {
            let id = plane.entity_id();
            if self
                .followed_planes
                .iter()
                .any(|(followed, _)| *followed == id)
            {
                continue;
            }
            let subscription = cx.observe(plane, |_, plane, cx| {
                // A sign-in that landed while the dialog shows the plane lists its clusters.
                if plane.read(cx).holds_sign_in() && plane.read(cx).organizations().is_none() {
                    plane.update(cx, |plane, cx| plane.read_clusters(cx));
                }
                cx.notify();
            });
            self.followed_planes.push((id, subscription));
            plane.update(cx, |plane, cx| {
                if plane.holds_sign_in() && plane.organizations().is_none() {
                    plane.read_clusters(cx);
                }
            });
        }
        if let Some((shown, _)) = &self.plane_shown
            && !planes.iter().any(|plane| plane.entity_id() == *shown)
        {
            self.plane_shown = None;
        }
        self.planes = planes;
        self.managed = managed;
        cx.notify();
    }

    /// Lists `connections`, the registry's servers now. Each one's state is followed, its health
    /// checked while the dialog shows it; one the registry dropped or replaced (a reload of the
    /// operator's files makes a new connection for a changed address) is not any more. A
    /// selection the registry no longer holds moves to one it does.
    fn follow(
        &mut self,
        connections: Vec<Entity<Connection>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let listed = |id: EntityId| connections.iter().any(|c| c.entity_id() == id);
        self.followed.retain(|(id, ..)| listed(*id));
        for connection in &connections {
            let id = connection.entity_id();
            if !self.followed.iter().any(|(followed, ..)| *followed == id) {
                let subscription =
                    cx.subscribe(connection, |_, _, _: &ConnectionEvent, cx| cx.notify());
                let watch = connection.update(cx, |connection, cx| connection.watch(cx));
                self.followed.push((id, subscription, watch));
            }
        }
        // Opened before the operator file was read, it showed its start screen for want of
        // one: the first listed is chosen once they land, as it would have been, unless a server
        // is being added, the form was typed in, or the recipe is shown.
        let first_listed = self.selected.is_none()
            && self.connections.is_empty()
            && !connections.is_empty()
            && self._adding.is_none()
            && self.start != Some(Start::Local)
            && self.waiting.is_none()
            && [&self.new_url, &self.new_graph]
                .iter()
                .all(|editor| editor.read(cx).text(cx).is_empty());
        if first_listed {
            self.adding = false;
            self.start = None;
            if matches!(self.cursor, Some(Place::Choice(_))) {
                self.cursor = Some(Place::Server(connections[0].entity_id()));
            }
        }
        if first_listed
            || self
                .selected
                .as_ref()
                .is_some_and(|selected| !connections.contains(selected))
        {
            self.choose(first_choice(&connections, cx), window, cx);
            if let Some(connection) = &self.selected {
                connection.update(cx, |connection, cx| connection.connect_if_idle(cx));
            }
            if matches!(self.cursor, Some(Place::Server(_))) {
                self.cursor = self.selected.as_ref().map(|c| Place::Server(c.entity_id()));
            }
        }
        self.connections = connections;
        cx.notify();
    }

    /// Where the keyboard can go, in order: the sidebar's servers, then its organizations (or a
    /// control plane's sign-in), then what the pane shows: an organization's clusters, or the
    /// selected server's field for a new token when it asks for one (not one it signs in to),
    /// its graphs and the graph id field. None while a server is added.
    fn places(&self, cx: &App) -> Vec<Place> {
        if self.adding {
            return Vec::new();
        }
        let mut places: Vec<Place> = self
            .connections
            .iter()
            .map(|connection| Place::Server(connection.entity_id()))
            .collect();
        places.extend(planes::nav_places(&self.planes, cx));
        match self.start {
            Some(Start::Choices) => {
                places.extend(Choice::ALL.into_iter().map(Place::Choice));
                return places;
            }
            // The recipe is one pane with one action (Connect, ↵): the keyboard stays on it, as
            // it does on the form to add a server.
            Some(Start::Local) => return Vec::new(),
            None => {}
        }
        match self.shown_plane() {
            Some((plane, Some(organization))) => places.extend(planes::pane_places(
                &plane,
                &organization,
                &self.managed,
                cx,
            )),
            Some((_, None)) => {}
            None => {
                if let Some(selected) = &self.selected {
                    let connection = selected.read(cx);
                    if connection.asks_token() {
                        places.push(Place::Token);
                    }
                    places.extend(
                        ordered_graph_ids(connection, cx)
                            .into_iter()
                            .map(Place::Graph),
                    );
                    places.push(Place::GraphId);
                }
            }
        }
        places
    }

    /// The control plane the pane shows, and its organization, when it shows one.
    fn shown_plane(&self) -> Option<(Entity<ControlPlane>, Option<String>)> {
        let (id, organization) = self.plane_shown.as_ref()?;
        let plane = self.planes.iter().find(|p| p.entity_id() == *id)?;
        Some((plane.clone(), organization.clone()))
    }

    /// ↓ or Tab (`by` 1), ↑ or ⇧Tab (-1), wrapping around. While an address is added, through
    /// that form's fields instead.
    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.adding {
            let fields = [&self.new_url, &self.new_graph];
            let at = fields
                .iter()
                .position(|field| field.focus_handle(cx).is_focused(window));
            let next = match at {
                Some(at) => (at as isize + by).rem_euclid(fields.len() as isize) as usize,
                None => 0,
            };
            window.focus(&fields[next].focus_handle(cx), cx);
            return;
        }
        let places = self.places(cx);
        if places.is_empty() {
            return;
        }
        let at = self
            .cursor
            .as_ref()
            .and_then(|cursor| places.iter().position(|place| place == cursor));
        let next = match at {
            Some(at) => (at as isize + by).rem_euclid(places.len() as isize) as usize,
            None if by > 0 => 0,
            None => places.len() - 1,
        };
        self.move_to(places[next].clone(), window, cx);
    }

    /// Puts the keyboard at `place`. Moving to a server chooses it, which shows its graphs and
    /// connects it if it never was; one that could not be reached is tried again with ↵, not
    /// at every key that passes it.
    pub(crate) fn move_to(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        match &place {
            Place::Server(id) => {
                self.plane_shown = None;
                self.leave_recipe();
                self.start = None;
                if let Some(connection) = self
                    .connections
                    .iter()
                    .find(|connection| connection.entity_id() == *id)
                    .cloned()
                {
                    connection.update(cx, |c, cx| c.connect_if_idle(cx));
                    self.choose(Some(connection), window, cx);
                    self.error = None;
                }
                window.focus(&self.focus_handle, cx);
            }
            Place::Plane(id) => {
                self.show_plane(*id, None);
                window.focus(&self.focus_handle, cx)
            }
            Place::Organization(id, organization) => {
                self.show_plane(*id, Some(organization.clone()));
                window.focus(&self.focus_handle, cx)
            }
            Place::Graph(_) | Place::Cluster(..) => window.focus(&self.focus_handle, cx),
            Place::Token => window.focus(&self.replacement_token.focus_handle(cx), cx),
            Place::GraphId => window.focus(&self.graph_id.focus_handle(cx), cx),
            Place::Choice(_) => window.focus(&self.focus_handle, cx),
        }
        // However long its list, the row the keyboard is on shows.
        match &place {
            Place::Server(id) => {
                if let Some(at) = self
                    .connections
                    .iter()
                    .position(|connection| connection.entity_id() == *id)
                {
                    // After the sidebar's "Servers" label.
                    self.servers_scroll.scroll_to_item(at + 1);
                }
            }
            Place::Graph(graph) => {
                let at = self.selected.as_ref().and_then(|connection| {
                    connection
                        .read(cx)
                        .graph_ids()
                        .iter()
                        .position(|id| id == graph)
                });
                if let Some(at) = at {
                    self.graphs_scroll.scroll_to_item(at);
                }
            }
            Place::Token
            | Place::GraphId
            | Place::Choice(_)
            | Place::Plane(_)
            | Place::Organization(..)
            | Place::Cluster(..) => {}
        }
        self.cursor = Some(place);
        cx.notify();
    }

    /// Shows the control plane `id` in the pane, with `organization`'s clusters when it names
    /// one, in place of a server's graphs or the form to add one.
    fn show_plane(&mut self, id: EntityId, organization: Option<String>) {
        self.leave_recipe();
        self.plane_shown = Some((id, organization));
        self.adding = false;
        self.start = None;
        self.error = None;
    }

    /// ↵ on a server: connects it unless it is connected, then goes to its first graph, or to
    /// the id field when it lists none.
    fn enter_server(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self
            .connections
            .iter()
            .find(|connection| connection.entity_id() == id)
            .cloned()
        else {
            return;
        };
        self.select(connection.clone(), window, cx);
        let c = connection.read(cx);
        let next = match c.graph_ids().into_iter().next() {
            Some(graph) => Some(Place::Graph(graph)),
            None if c.state == ConnectionState::Ready => Some(Place::GraphId),
            // Its graphs are not known yet: the keyboard stays on it.
            None => None,
        };
        match next {
            Some(place) => self.move_to(place, window, cx),
            None => self.cursor = Some(Place::Server(id)),
        }
    }

    /// Enter: adds the server being added, else saves a new token being typed, else opens the
    /// graph whose id is typed; with the keyboard on a row, chooses that server or opens that
    /// graph.
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.start == Some(Start::Local) {
            self.connect_local(window, cx);
            return;
        }
        if let (Some(Start::Choices), Some(Place::Choice(choice))) = (self.start, &self.cursor) {
            self.take_choice(*choice, window, cx);
            return;
        }
        if self.adding {
            self.add_server(window, cx);
        } else if self.replacement_token.focus_handle(cx).is_focused(window) {
            self.update_token(window, cx);
        } else if let Some(address) = self
            .naming
            .clone()
            .filter(|_| self.label.focus_handle(cx).is_focused(window))
        {
            self.save_name(&address, window, cx);
        } else {
            match self.cursor.clone() {
                Some(Place::Server(id)) if !self.graph_id.focus_handle(cx).is_focused(window) => {
                    self.enter_server(id, window, cx)
                }
                Some(Place::Graph(id)) if !self.graph_id.focus_handle(cx).is_focused(window) => {
                    self.open(id, window, cx)
                }
                Some(Place::Plane(id)) if !self.graph_id.focus_handle(cx).is_focused(window) => {
                    if let Some(plane) = self.planes.iter().find(|p| p.entity_id() == id) {
                        plane.update(cx, organizations::enter);
                    }
                }
                Some(Place::Organization(id, organization))
                    if !self.graph_id.focus_handle(cx).is_focused(window) =>
                {
                    let first =
                        self.planes
                            .iter()
                            .find(|p| p.entity_id() == id)
                            .and_then(|plane| {
                                planes::pane_places(plane, &organization, &self.managed, cx)
                                    .into_iter()
                                    .next()
                            });
                    if let Some(first) = first {
                        self.move_to(first, window, cx);
                    }
                }
                Some(Place::Cluster(id, organization, cluster_id))
                    if !self.graph_id.focus_handle(cx).is_focused(window) =>
                {
                    let found =
                        self.planes
                            .iter()
                            .find(|p| p.entity_id() == id)
                            .and_then(|plane| {
                                organizations::cluster(plane, &organization, &cluster_id, cx)
                                    .map(|cluster| (plane.clone(), cluster))
                            });
                    if let Some((plane, cluster)) = found
                        && organizations::cluster_row(
                            &cluster,
                            &self.managed,
                            &plane.read(cx).route,
                            &organization,
                        )
                        .opens
                    {
                        self.open_cluster(&plane, &organization, &cluster, window, cx);
                    }
                }
                // A control plane's pane has no graph id field.
                _ if self.plane_shown.is_some() => {}
                _ => {
                    let graph_id = self.graph_id.read(cx).text(cx);
                    self.open(graph_id, window, cx);
                }
            }
        }
    }

    /// Shows `text` at `at`, in place of anything said before.
    pub(crate) fn say(&mut self, at: Said, text: impl Into<SharedString>) {
        self.error = Some(text.into());
        self.error_at = at;
    }

    /// What is said at `at`, if anything, drawn there.
    fn said_at(&self, at: Said, cx: &mut Context<Self>) -> Option<AnyElement> {
        let text = self.error.clone().filter(|_| self.error_at == at)?;
        Some(match at {
            Said::Adding => ds::text::muted(text).into_any_element(),
            // Not an error: the address was emptied on purpose, or shipped that way. The link
            // goes to the setting instead of describing where it is.
            Said::CloudOff => h_flex()
                .debug_selector(|| "cloud-off".into())
                .gap(px(space::SM))
                .child(ds::text::muted(text))
                .child(
                    div().debug_selector(|| "open-cloud-settings".into()).child(
                        ds::button("open-cloud-settings", "Open Omnigraph Cloud settings")
                            .variant(ds::Variant::Ghost)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let workspace = this.workspace.clone();
                                let open_cloud_settings = this.open_cloud_settings;
                                cx.emit(DismissEvent);
                                workspace
                                    .update(cx, |workspace, cx| {
                                        open_cloud_settings(workspace, window, cx)
                                    })
                                    .ok();
                            })),
                    ),
                )
                .into_any_element(),
            _ => ds::text::error(text).into_any_element(),
        })
    }

    fn show_add(&mut self, adding: bool, window: &mut Window, cx: &mut Context<Self>) {
        if adding {
            self.leave_recipe();
        }
        self.adding = adding;
        if adding {
            self.plane_shown = None;
            self.start = None;
        }
        self.error = None;
        if adding {
            window.focus(&self.new_url.focus_handle(cx), cx);
        } else if self.connections.is_empty() {
            // Nothing else to show: back to the start screen.
            self.show_start(Start::Choices, window, cx);
        }
        cx.notify();
    }

    /// Leaves the recipe's pane, if it shows: its wait for the server stops with it, so an
    /// answer that comes later does not take the dialog from what the person went to.
    fn leave_recipe(&mut self) {
        if self.start == Some(Start::Local) {
            self.waiting = None;
        }
    }

    /// Shows the start screen at `start`, its first choice under the keyboard.
    pub(crate) fn show_start(&mut self, start: Start, window: &mut Window, cx: &mut Context<Self>) {
        if start != Start::Local {
            self.leave_recipe();
        }
        self.start = Some(start);
        self.adding = false;
        self.plane_shown = None;
        self.error = None;
        if start == Start::Choices {
            self.cursor = Some(Place::Choice(Choice::Cloud));
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Takes a choice of the start screen: Omnigraph Cloud's sign-in, Add by address, or the
    /// recipe.
    pub(crate) fn take_choice(
        &mut self,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match choice {
            Choice::Cloud => {
                // Omnigraph Cloud's plane only, as the row's line reads it: another control plane
                // Studio holds is not Cloud, and stays in the sidebar under its own name.
                let plane = self
                    .planes
                    .iter()
                    .find(|plane| plane.read(cx).is_default())
                    .map(|plane| plane.entity_id());
                match plane {
                    Some(id) => self.move_to(Place::Plane(id), window, cx),
                    None => {
                        self.say(Said::CloudOff, CLOUD_OFF);
                        cx.notify();
                    }
                }
            }
            Choice::Server => self.show_add(true, window, cx),
            Choice::Local => self.show_start(Start::Local, window, cx),
        }
    }

    /// The recipe's Connect: adds its graph, `server:http://127.0.0.1:8787/knowledge`, to the
    /// list as one added by hand (spec 053), then waits for its server to answer.
    fn connect_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.waiting.as_ref().is_some_and(|w| !w.gave_up) {
            return;
        }
        let Some(address) = Address::server(first_run::LOCAL_ADDRESS, first_run::LOCAL_GRAPH)
        else {
            return;
        };
        let registry = ConnectionRegistry::global(cx);
        let connection = registry.update(cx, |registry, cx| {
            registry.add_entry(Entry::new(address.clone(), Origin::Manual), cx);
            registry.connection_for(&address, cx)
        });
        if let Some(connection) = connection {
            self.follow(shown_connections(&registry, cx), window, cx);
            self.wait_for(connection, window, cx);
        }
    }

    /// Waits for `connection`, the recipe's server, to answer: it is connected again every
    /// [`first_run::WAIT_EVERY`] while the pane shows the wait, for at most
    /// [`first_run::WAIT_AT_MOST`]. Once it answers, its graph opens; once it refuses (a token,
    /// another contract), the dialog shows it, as a server chosen would be.
    fn wait_for(
        &mut self,
        connection: Entity<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        connection.update(cx, |c, cx| c.connect(cx));
        let task = cx.spawn_in(window, async move |this, cx| {
            let mut waited = std::time::Duration::ZERO;
            loop {
                cx.background_executor().timer(first_run::WAIT_EVERY).await;
                waited += first_run::WAIT_EVERY;
                let done = this
                    .update_in(cx, |this, window, cx| this.check_wait(waited, window, cx))
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
        });
        self.waiting = Some(Waiting {
            connection,
            gave_up: false,
            _task: Some(task),
        });
        cx.notify();
    }

    /// One check of the wait, `waited` into it: whether it is over.
    fn check_wait(
        &mut self,
        waited: std::time::Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(waiting) = &mut self.waiting else {
            return true;
        };
        let connection = waiting.connection.clone();
        let state = connection.read(cx).state.clone();
        match state {
            ConnectionState::Ready => {
                self.waiting = None;
                self.select(connection, window, cx);
                self.open(first_run::LOCAL_GRAPH.to_owned(), window, cx);
                true
            }
            ConnectionState::Unauthorized
            | ConnectionState::ContractMismatch { .. }
            | ConnectionState::Incompatible { .. } => {
                self.waiting = None;
                self.select(connection, window, cx);
                true
            }
            ConnectionState::Connecting => false,
            ConnectionState::Idle | ConnectionState::Unreachable(_)
                if waited >= first_run::WAIT_AT_MOST =>
            {
                waiting.gave_up = true;
                cx.notify();
                true
            }
            ConnectionState::Idle | ConnectionState::Unreachable(_) => {
                connection.update(cx, |c, cx| c.connect(cx));
                false
            }
        }
    }

    /// Stops waiting for the recipe's server. The target stays, for the next try.
    fn cancel_wait(&mut self, cx: &mut Context<Self>) {
        self.waiting = None;
        cx.notify();
    }

    /// Opens `cluster` from its control plane, and chooses it (spec 021). A graph opened on it
    /// is added to the list, with the cluster's endpoint.
    pub(crate) fn open_cluster(
        &mut self,
        plane: &Entity<ControlPlane>,
        organization: &str,
        cluster: &control_client::ClusterView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opened = ConnectionRegistry::global(cx).update(cx, |registry, cx| {
            registry.open_cluster(plane, organization, cluster, cx)
        });
        match opened {
            Some(connection) => {
                let connections = shown_connections(&ConnectionRegistry::global(cx), cx);
                self.follow(connections, window, cx);
                self.select(connection, window, cx);
            }
            None => {
                self.say(
                    Said::Pane,
                    format!(
                        "Studio could not open {}: sign in to its organization's control plane \
                         first.",
                        cluster.name
                    ),
                );
                cx.notify();
            }
        }
    }

    /// Whether the dialog lists `connection`'s server.
    pub(crate) fn lists(&self, connection: &Entity<Connection>) -> bool {
        self.connections.contains(connection)
    }

    pub(crate) fn select(
        &mut self,
        connection: Entity<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.plane_shown = None;
        if retries_on_select(connection.read(cx)) {
            connection.update(cx, |c, cx| c.connect(cx));
        }
        self.cursor = Some(Place::Server(connection.entity_id()));
        self.choose(Some(connection), window, cx);
        self.adding = false;
        self.leave_recipe();
        self.start = None;
        self.error = None;
        cx.notify();
    }

    /// Makes `connection` the server chosen, by a click, the keyboard or the registry dropping
    /// the one chosen. A new token typed for another server is that server's alone: the field
    /// and its error are cleared, so Save token never sends it to this server's address.
    fn choose(
        &mut self,
        connection: Option<Entity<Connection>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected == connection {
            return;
        }
        self.selected = connection;
        self.error = None;
        let field = self.replacement_token.clone();
        if field.read(cx).text(cx).is_empty() {
            return;
        }
        // The keyboard leaves the field it was in, which shows another server's token now.
        if field.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus_handle, cx);
        }
        field.update(cx, |editor, cx| editor.set_text("", window, cx));
    }

    fn open(&mut self, graph_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self.selected.clone() else {
            return;
        };
        if graph_id.trim().is_empty() {
            self.say(Said::GraphId, "Enter a graph id.");
            cx.notify();
            return;
        }
        let graph_id = graph_id.trim().to_owned();
        // A server that says which graphs the token reaches does not have one it leaves out: the
        // dialog says so beside the field, rather than closing on a window that cannot open it.
        if let Some(missing) = missing_graph(connection.read(cx), &graph_id) {
            self.say(Said::GraphId, missing);
            cx.notify();
            return;
        }
        // The graph joins the list (spec 053): a graph the server does not list is kept with
        // its server this way, for a token that cannot list graphs.
        if let Some(registry) = ConnectionRegistry::try_global(cx) {
            registry.update(cx, |registry, cx| {
                registry.add_graph(&connection, &graph_id, cx);
            });
        }
        if let Some(workspace) = self.workspace.upgrade() {
            // A graph the window has open is shown as it is, on its own branch.
            let url = &connection.read(cx).server.url;
            let open = workspace.read(cx).open_session_for(url, &graph_id, cx);
            let elsewhere = open
                .is_none()
                .then(|| crate::window_holding(&connection, &graph_id, cx))
                .flatten();
            if let Some(session) = open
                .as_ref()
                .or_else(|| elsewhere.as_ref().map(|(_, session)| session))
                && let Err(message) = crate::check_graph_connection(&connection, session, cx)
            {
                self.say(Said::GraphId, message);
                cx.notify();
                return;
            }
            match (open, elsewhere) {
                (None, Some((handle, session))) => cx.defer(move |cx| {
                    handle
                        .update(cx, |root, window, cx| {
                            if let Ok(workspace) = root.downcast::<Workspace>() {
                                workspace.update(cx, |workspace, cx| {
                                    workspace.show_graph(session.entity_id(), window, cx)
                                });
                            }
                            window.activate_window();
                        })
                        .ok();
                }),
                // Open here already, shown on its own branch; else opened here on main.
                _ => crate::show_graph_in(&workspace, connection, graph_id, None, window, cx),
            }
        }
        cx.emit(DismissEvent);
    }

    /// Add by address: a server's URL with a graph id adds that graph to the list and opens it;
    /// a URL alone is looked at first ([`ConnectionRegistry::probe_address`]): a server is
    /// chosen, to pick one of its graphs, and a control plane is held and shown, to sign in to
    /// and list its clusters (spec 053).
    fn add_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self._adding.is_some() {
            return;
        }
        let url = self.new_url.read(cx).text(cx).trim().to_owned();
        let graph = self.new_graph.read(cx).text(cx).trim().to_owned();
        if url.is_empty() {
            self.say(Said::Add, "Enter an address.");
            cx.notify();
            return;
        }
        let registry = ConnectionRegistry::global(cx);
        if !graph.is_empty() {
            let Some(address) = Address::server(&url, &graph) else {
                self.say(Said::Add, format!("“{url}” is not a server's address."));
                cx.notify();
                return;
            };
            let connection = registry.update(cx, |registry, cx| {
                registry.add_entry(Entry::new(address.clone(), Origin::Manual), cx);
                registry.connection_for(&address, cx)
            });
            if let Some(connection) = connection {
                self.clear_added(window, cx);
                self.follow(shown_connections(&registry, cx), window, cx);
                connection.update(cx, |c, cx| c.connect_if_idle(cx));
                self.select(connection, window, cx);
                self.open(graph, window, cx);
            }
            return;
        }
        let probing = registry.read(cx).probe_address(&url, cx);
        self.say(Said::Adding, format!("Looking at {url}…"));
        cx.notify();
        self._adding = Some(cx.spawn_in(window, async move |this, cx| {
            let found = probing.await;
            this.update_in(cx, |this, window, cx| {
                this._adding = None;
                this.error = None;
                let registry = ConnectionRegistry::global(cx);
                match found {
                    Ok(Found::Server(url)) => {
                        let connection =
                            registry.update(cx, |registry, cx| registry.add_server(&url, cx));
                        if let Some(connection) = connection {
                            this.clear_added(window, cx);
                            this.follow(shown_connections(&registry, cx), window, cx);
                            connection.update(cx, |c, cx| c.connect_if_idle(cx));
                            this.select(connection, window, cx);
                            window.focus(&this.graph_id.focus_handle(cx), cx);
                        }
                    }
                    Ok(Found::ControlPlane(route)) => {
                        let plane = registry
                            .update(cx, |registry, cx| registry.add_control_plane(&route, cx));
                        if let Some(plane) = plane {
                            this.clear_added(window, cx);
                            let (planes, managed) = {
                                let registry = registry.read(cx);
                                (
                                    registry.control_planes.clone(),
                                    registry.operator().managed(),
                                )
                            };
                            this.follow_planes(planes, managed, cx);
                            this.move_to(Place::Plane(plane.entity_id()), window, cx);
                        }
                    }
                    Err(error) => this.say(Said::Add, error),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Clears Add by address's fields, so a second address is typed fresh.
    fn clear_added(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for editor in [&self.new_url, &self.new_graph] {
            editor.update(cx, |editor, cx| editor.set_text("", window, cx));
        }
        self.adding = false;
    }

    /// The token question's Save token: keeps the token in Studio's keychain for the server
    /// chosen, and connects with it (spec 053, Credentials).
    fn update_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self.selected.clone() else {
            return;
        };
        let token = self.replacement_token.read(cx).text(cx);
        if token.trim().is_empty() {
            self.say(Said::Token, "Enter the token.");
            cx.notify();
            return;
        }
        let registry = ConnectionRegistry::global(cx);
        let kept = registry.update(cx, |registry, cx| {
            registry.keep_token(&connection, token, cx)
        });
        self.error = None;
        self.replacement_token
            .update(cx, |editor, cx| editor.set_text("", window, cx));
        cx.spawn_in(window, async move |this, cx| {
            if let Err(error) = kept.await {
                this.update(cx, |this, cx| {
                    this.say(Said::Token, error);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        cx.notify();
    }

    /// The sidebar: the servers and clusters of the graph list, then the operator file's
    /// targets, then the others (one added by its address, the development server); Add by
    /// address…; then each control plane's organizations. It scrolls within the dialog.
    fn render_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let server_shown = self.plane_shown.is_none() && !self.adding && self.start.is_none();
        let registry = ConnectionRegistry::try_global(cx);
        let mut groups: Vec<(Group, Vec<AnyElement>)> = Vec::new();
        for (index, connection) in self.connections.clone().into_iter().enumerate() {
            let Some(group) = group_of(&connection, registry.as_ref(), cx) else {
                continue;
            };
            let c = connection.read(cx);
            let (label, tip) = match &group {
                Group::Listed => (
                    c.server.name.clone(),
                    format!("{} · in your graphs", c.server.url),
                ),
                Group::Operator(target) => (
                    target.clone(),
                    format!(
                        "{} · target {target} of the operator file. The CLI's `{}` adds one.",
                        c.server.url,
                        graph_store::operator_file::TARGET_ADD
                    ),
                ),
                Group::Other => (
                    c.server.name.clone(),
                    format!("{} · {}", c.server.url, source_label(&c.server.source)),
                ),
            };
            let marked = registry.as_ref().is_some_and(|registry| {
                let registry = registry.read(cx);
                registry
                    .entries_on(&connection, cx)
                    .iter()
                    .any(|entry| registry.drift(&entry.address, cx).is_some())
            });
            let row = ds::SidebarRow::new(("server", index), label)
                .start(ds::dot(connection_color(&c.state)))
                .when(marked, |row| row.end(ds::dot(Color::Warning)))
                .selected(server_shown && self.selected.as_ref() == Some(&connection))
                .tip(ds::tooltip(tip))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select(connection.clone(), window, cx)
                }))
                .into_any_element();
            match groups
                .iter_mut()
                .find(|(held, _)| held.title() == group.title())
            {
                Some((_, rows)) => rows.push(row),
                None => groups.push((group, vec![row])),
            }
        }
        let operator = registry
            .as_ref()
            .map(|registry| registry.read(cx).operator().clone())
            .unwrap_or_default();
        let operator_note = operator.read.says();
        if operator_note.is_some()
            && !groups
                .iter()
                .any(|(group, _)| group.title() == OPERATOR_FILE)
        {
            groups.push((Group::Operator(String::new()), Vec::new()));
        }
        let operator_tip = operator
            .path
            .as_ref()
            .map(|path| {
                format!(
                    "{}. The CLI's `{}` adds a server target.",
                    path.display(),
                    graph_store::operator_file::TARGET_ADD
                )
            })
            .unwrap_or_default();
        let sections = groups.into_iter().map(|(group, rows)| {
            let is_operator = group.title() == OPERATOR_FILE;
            v_flex()
                .gap(px(space::WITHIN))
                .child(
                    div()
                        .id(group.title())
                        .child(ds::section_label(group.title()).pt(px(space::LG)))
                        .when(is_operator, |label| {
                            label.tip(ds::tooltip(operator_tip.clone()))
                        }),
                )
                .children(rows)
                .when_some(
                    operator_note.clone().filter(|_| is_operator),
                    |section, note| {
                        section.child(
                            div()
                                .px(px(space::MD))
                                .debug_selector(|| "operator-file-version".into())
                                .child(ds::text::muted(note)),
                        )
                    },
                )
        });
        v_flex()
            .id("server-list")
            .w(px(size::NAV))
            .flex_none()
            .h_full()
            .pb(px(space::LG))
            .gap(px(space::WITHIN))
            .overflow_y_scroll()
            .track_scroll(&self.servers_scroll)
            .border_r_1()
            .border_color(ds::surface::floating_border(cx))
            .children(sections)
            .child(
                ds::SidebarRow::new("add-server", "Add by address…")
                    .icon(IconName::Plus)
                    .muted(!self.adding)
                    .selected(self.adding)
                    .tip(ds::tooltip(
                        "A server's URL and a graph id, or a control plane's https:// address",
                    ))
                    .on_click(cx.listener(|this, _, window, cx| this.show_add(true, window, cx))),
            )
            .child(
                ds::SidebarRow::new("get-started", "Get started")
                    .icon(IconName::Sparkle)
                    .muted(self.start.is_none())
                    .selected(self.start.is_some())
                    .tip(ds::tooltip(
                        "Omnigraph Cloud, a server by its address, or a graph on this computer",
                    ))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.show_start(Start::Choices, window, cx)
                    })),
            )
            .children(self.render_planes(cx))
    }

    /// The start screen's choices: a row each, ↑/↓ and ↵ (spec 029).
    fn render_start(&self, cx: &mut Context<Self>) -> AnyElement {
        let cloud = self
            .planes
            .iter()
            .find(|plane| plane.read(cx).is_default())
            .map(|plane| crate::waitlist::offered(plane.read(cx)));
        let rows = Choice::ALL.into_iter().enumerate().map(|(index, choice)| {
            let line = match (choice, cloud) {
                (Choice::Cloud, None) => CLOUD_OFF_LINE,
                (Choice::Cloud, Some(true)) => CLOUD_PREVIEW_LINE,
                _ => choice.line(),
            };
            // Beside the row's Sign in, which ↵ and a click on the row lead to (spec 047).
            let waitlist = (choice == Choice::Cloud && cloud == Some(true)).then(|| {
                div()
                    .debug_selector(|| "waitlist-get-started".into())
                    .child(crate::waitlist::link(
                        "start-waitlist",
                        crate::waitlist::Surface::GetStarted,
                        false,
                    ))
            });
            let icon = match choice {
                Choice::Cloud => IconName::UserCheck,
                Choice::Server => IconName::Server,
                Choice::Local => IconName::Terminal,
            };
            MenuRow::new(("start", index))
                .height(size::ROW)
                .toggle_state(self.cursor == Some(Place::Choice(choice)))
                .start_slot(studio_ui::ds::icon::lead(icon))
                .child(
                    h_flex()
                        .gap(px(space::MD))
                        .min_w_0()
                        .child(studio_ui::ds::text::body(choice.title()))
                        .child(studio_ui::ds::text::meta(line).truncate()),
                )
                .when_some(waitlist, |row, link| row.end_slot(link))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.cursor = Some(Place::Choice(choice));
                    this.take_choice(choice, window, cx)
                }))
        });
        v_flex()
            .size_full()
            .gap(px(space::LG))
            .child(pane_head(
                "Get started",
                Some(ds::text::meta("Open a graph you have, or make one.").into_any_element()),
                Vec::new(),
            ))
            .child(v_flex().gap(px(space::XXS)).children(rows))
            .into_any_element()
    }

    /// The recipe for a graph on this computer: its steps, each a command to copy, then
    /// Connect, which adds the server they start and waits for it (spec 029).
    fn render_local(&self, cx: &mut Context<Self>) -> AnyElement {
        let steps = first_run::steps(cfg!(windows));
        let waitlist_shown = self
            .planes
            .iter()
            .any(|plane| crate::waitlist::offered(plane.read(cx)));
        let footer = match &self.waiting {
            Some(waiting) if waiting.gave_up => {
                h_flex()
                    .gap(px(space::MD))
                    .child(div().flex_1().min_w_0().child(ds::text::error(
                        "The server did not start. Check the terminal where you ran step 4.",
                    )))
                    .child(ds::action_button("retry-local", "Retry").on_click(
                        cx.listener(|this, _, window, cx| this.connect_local(window, cx)),
                    ))
            }
            Some(_) => h_flex()
                .gap(px(space::MD))
                .child(div().flex_1().min_w_0().child(ds::text::muted(format!(
                    "Waiting for the server at {}…",
                    first_run::LOCAL_ADDRESS
                ))))
                .child(
                    ds::cancel_button("cancel-local")
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_wait(cx))),
                ),
            None => h_flex()
                .gap(px(space::MD))
                .justify_end()
                .child(ds::cancel_button("back-local").on_click(
                    cx.listener(|this, _, window, cx| this.show_start(Start::Choices, window, cx)),
                ))
                .child(
                    ds::action_button("connect-local", "Connect")
                        .tip(studio_ui::ds::tooltip(format!(
                            "Adds the graph {} at {} to your graphs, and opens it once it answers",
                            first_run::LOCAL_GRAPH,
                            first_run::LOCAL_ADDRESS,
                        )))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.connect_local(window, cx)),
                        ),
                ),
        };
        v_flex()
            .size_full()
            .min_h_0()
            .gap(px(space::LG))
            .child(pane_head(
                "Make a local graph",
                Some(
                    ds::text::meta(
                        "Run these in a terminal, in order. Studio connects once the server \
                         answers.",
                    )
                    .into_any_element(),
                ),
                Vec::new(),
            ))
            .child(
                v_flex()
                    .id("local-recipe")
                    .flex_1()
                    .min_h_0()
                    .px(px(space::MD))
                    .gap(px(space::LG))
                    .overflow_y_scroll()
                    .children(steps.into_iter().enumerate().map(|(index, step)| {
                        v_flex()
                            .gap(px(space::XS))
                            .child(ds::text::meta(format!("{}. {}", index + 1, step.says)))
                            .child(studio_ui::ds::command_block(
                                ("local-step", index),
                                step.command,
                                cx,
                            ))
                    })),
            )
            // Under the steps, above nothing that matters; it never moves Connect (spec 047).
            .when(waitlist_shown, |pane| {
                pane.child(div().px(px(space::MD)).child(crate::waitlist::note(
                    crate::waitlist::Surface::LocalRecipe,
                    crate::waitlist::PREVIEW_SHORT,
                )))
            })
            .child(footer)
            .children(self.said_at(Said::Add, cx))
            .children(self.said_at(Said::Adding, cx))
            .into_any_element()
    }

    fn render_graphs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(connection) = &self.selected else {
            return v_flex().child(studio_ui::ds::text::state(
                "Add a graph by its address to start.",
            ));
        };
        let registry = ConnectionRegistry::try_global(cx);
        let c = connection.read(cx);
        // A cluster's credential is its control plane's sign-in, as on the graph's page
        // (`open_failure::plane_failure`): the pane says so and offers it.
        let plane_failure = studio_workspace::open_failure::plane_failure(
            c,
            c.state == ConnectionState::Unauthorized,
            cx,
        );
        let plane = studio_workspace::open_failure::plane_of(c, cx);
        let (status, actions) = match (&plane_failure, &plane) {
            (Some(failure), Some(plane)) => (
                plane_status(failure, &plane.read(cx).name()),
                plane_actions(failure),
            ),
            _ => (server_status(c), line_actions(c)),
        };
        let state = c.state.clone();
        // A server that refused Studio and offers no sign-in asks for a token (spec 053,
        // Credentials, rule 3). One that offers a sign-in is signed in to instead.
        let question = token_question(c, cx);
        let selected = connection.clone();
        let listing_note = match &c.graphs {
            GraphListing::NotAllowed => {
                Some("This server does not list its graphs. Enter a graph id.")
            }
            GraphListing::Failed(_) => Some("The graph list could not be read. Enter a graph id."),
            _ => None,
        };
        let graphs = ordered_graph_ids(c, cx);
        // An empty list says why, rather than leaving a blank pane.
        let listing_note =
            listing_note.or_else(|| graphs.is_empty().then_some(empty_list_note(&c.state)));
        // What each id's row says: a listed graph's state, nothing more for one the server
        // named by discovery or the list holds, and "offered" for one a source names.
        let discovered =
            |id: &String| matches!(&c.graphs, GraphListing::Discovered(ids) if ids.contains(id));
        let at = c.server.at();
        let rows: Vec<GraphRow> = graphs
            .iter()
            .map(|id| {
                let address = Address::new(at.clone(), id.clone());
                let registry = registry.as_ref().map(|registry| registry.read(cx));
                let entry = registry.and_then(|registry| registry.entry(&address).cloned());
                let state = match c.graph_info(id) {
                    Some(info) => format!(
                        "{}{}",
                        format!("{:?}", info.state).to_lowercase(),
                        if info.write_available {
                            ""
                        } else {
                            " · read only"
                        }
                    ),
                    None if discovered(id) || entry.is_some() => String::new(),
                    None => "offered".into(),
                };
                let detail = match (&entry, state.is_empty()) {
                    (Some(_), true) => IN_YOUR_GRAPHS.to_owned(),
                    (Some(_), false) => format!("{IN_YOUR_GRAPHS} · {state}"),
                    (None, _) => state,
                };
                GraphRow {
                    label: entry
                        .as_ref()
                        .and_then(|entry| entry.label.clone())
                        .unwrap_or_else(|| id.clone()),
                    detail,
                    drift: registry.and_then(|registry| registry.drift(&address, cx)),
                    listed: entry.is_some(),
                    address,
                }
            })
            .collect();
        let (name, address) = {
            let c = connection.read(cx);
            (
                c.server.name.clone(),
                format!("{} · {}", c.server.url, source_label(&c.server.source)),
            )
        };
        let head = pane_head(
            name,
            Some(ds::text::meta(address).truncate().into_any_element()),
            actions
                .into_iter()
                .map(|action| match (&action, &plane) {
                    (
                        LineAction::PlaneSignIn
                        | LineAction::PlaneSignInAgain
                        | LineAction::CancelPlaneSignIn,
                        Some(plane),
                    ) => plane_button(action, plane).into_any_element(),
                    _ => line_button(action, &selected).into_any_element(),
                })
                .collect(),
        );
        let removing = self
            .removing
            .clone()
            .filter(|(address, _)| rows.iter().any(|row| row.address == *address));
        v_flex()
            .size_full()
            .min_w_0()
            .min_h_0()
            .gap(px(space::LG))
            .child(head)
            // While the token question asks, it says why, once: the status line waits.
            .when(question.is_none(), |pane| {
                pane.child(
                    // Wraps, so the whole reason shows within the pane.
                    h_flex()
                        .px(px(space::MD))
                        .gap(px(space::MD))
                        .items_start()
                        .child(
                            div()
                                .pt(px(space::XS))
                                .child(ds::dot(connection_color(&state))),
                        )
                        .child(div().flex_1().min_w_0().child(ds::text::muted(status))),
                )
            })
            .when_some(question, |pane, question| {
                pane.child(
                    v_flex()
                        .debug_selector(|| "token-question".into())
                        .px(px(space::MD))
                        .gap(px(space::SM))
                        .children(question.into_iter().map(ds::text::body))
                        .child(
                            h_flex()
                                .gap(px(space::MD))
                                .child(studio_ui::ds::field_frame(false, cx).flex_1().child(
                                    studio_ui::ds::field_input(self.replacement_token.clone()),
                                ))
                                .child(
                                    studio_ui::ds::button("update-token", "Save token")
                                        .style(ButtonStyle::Filled)
                                        .tip(studio_ui::ds::tooltip(
                                            "Studio keeps it in its own keychain item for this \
                                             server, and asks again if the server refuses it.",
                                        ))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.update_token(window, cx)
                                        })),
                                ),
                        ),
                )
                .children(self.said_at(Said::Token, cx))
            })
            .when_some(removing, |pane, (address, queries)| {
                pane.child(self.render_removal(&address, queries, &rows, cx))
            })
            .when_some(
                self.naming
                    .clone()
                    .filter(|address| rows.iter().any(|row| row.address == *address)),
                |pane, address| pane.child(self.render_naming(&address, cx)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(space::XXS))
                    .child(pane_label("Graphs"))
                    .children(
                        listing_note
                            .map(|n| div().px(px(space::MD)).child(studio_ui::ds::text::muted(n))),
                    )
                    .child(
                        // Scrolls within the dialog: the id field and Open stay under it.
                        v_flex()
                            .id("graph-list")
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.graphs_scroll)
                            .children(
                                rows.into_iter()
                                    .enumerate()
                                    .map(|(index, row)| self.render_graph_row(index, row, cx)),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(space::MD))
                    .debug_selector(|| "open-graph".into())
                    .child(
                        studio_ui::ds::field_frame(false, cx)
                            .flex_1()
                            .child(studio_ui::ds::field_input(self.graph_id.clone())),
                    )
                    .child(
                        studio_ui::ds::button("open", "Open")
                            .style(ButtonStyle::Filled)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let id = this.graph_id.read(cx).text(cx);
                                this.open(id, window, cx);
                            })),
                    ),
            )
            .children(self.said_at(Said::GraphId, cx))
    }

    /// One graph of the chosen server: its name (the list's label, else its id), whether it is
    /// in the list, and what its source changed (spec 053, When a source changes) with the
    /// choices that mark offers; a listed graph without one offers Remove.
    fn render_graph_row(&self, index: usize, row: GraphRow, cx: &mut Context<Self>) -> AnyElement {
        let id = row.address.graph.clone();
        let at_cursor = self.cursor.as_ref() == Some(&Place::Graph(id.clone()));
        let address = row.address.clone();
        // A graph a window has open keeps its address: Remove and Update wait for it to close.
        let held = open_in_window(&address, cx);
        let guarded = |button: ds::Button, tip: &'static str| match &held {
            Some(why) => button
                .disabled(true)
                .tip(studio_ui::ds::tooltip(why.clone())),
            None => button.tip(studio_ui::ds::tooltip(tip)),
        };
        let end = match &row.drift {
            Some(drift) => {
                let mut buttons = h_flex()
                    .gap(px(space::XS))
                    .debug_selector(|| "drift-mark".into());
                if matches!(drift, Drift::Moved(_)) {
                    let address = address.clone();
                    buttons = buttons.child(
                        guarded(
                            studio_ui::ds::button(("drift-update", index), "Update")
                                .style(ButtonStyle::Subtle),
                            "Moves it, with what Studio keeps of it, to the address its source \
                             gives now",
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.update_entry(&address, window, cx),
                        )),
                    );
                }
                if drift.keeps() {
                    let address = address.clone();
                    buttons = buttons.child(
                        studio_ui::ds::button(("drift-keep", index), "Keep")
                            .style(ButtonStyle::Subtle)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                ConnectionRegistry::global(cx)
                                    .update(cx, |registry, cx| registry.keep_entry(&address, cx));
                            })),
                    );
                }
                {
                    let address = address.clone();
                    buttons = buttons.child(
                        guarded(
                            studio_ui::ds::button(("drift-remove", index), "Remove…")
                                .style(ButtonStyle::Subtle),
                            "Removes it from your graphs, with what Studio keeps of it here",
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.ask_removal(&address, cx)),
                        ),
                    );
                }
                Some(buttons.into_any_element())
            }
            None if row.listed => {
                let named = address.clone();
                Some(
                    h_flex()
                        .gap(px(space::XS))
                        .child(
                            studio_ui::ds::button(("name-graph", index), "Name…")
                                .style(ButtonStyle::Subtle)
                                .tip(studio_ui::ds::tooltip(
                                    "Your name for it, shown in place of its id",
                                ))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.ask_name(&named, window, cx)
                                })),
                        )
                        .child(
                            guarded(
                                studio_ui::ds::button(("remove-graph", index), "Remove…")
                                    .style(ButtonStyle::Subtle),
                                "Removes it from your graphs, with what Studio keeps of it here",
                            )
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.ask_removal(&address, cx)),
                            ),
                        )
                        .into_any_element(),
                )
            }
            None => None,
        };
        MenuRow::new(("graph", index))
            .height(size::ROW)
            .toggle_state(at_cursor)
            .start_slot(studio_ui::ds::icon::lead(IconName::Folder))
            .child(
                h_flex()
                    .gap(px(space::MD))
                    .min_w_0()
                    // The graph's name is never cut: what is said beside it gives way first, and
                    // the choices a mark offers stay whole at the end.
                    .child(
                        div()
                            .flex_none()
                            .child(studio_ui::ds::text::body(row.label)),
                    )
                    .map(|line| match &row.drift {
                        Some(drift) => line
                            .child(div().flex_none().child(ds::dot(Color::Warning)))
                            .child(ds::text::meta(drift.says()).truncate()),
                        None => line.child(studio_ui::ds::text::meta(row.detail).truncate()),
                    }),
            )
            .when_some(end, |item, end| item.end_slot(end))
            .on_click(cx.listener(move |this, _, window, cx| this.open(id.clone(), window, cx)))
            .into_any_element()
    }

    /// The question before a graph leaves the list (spec 053, Removing; constitution IV): what
    /// goes with it on this computer, and that the graph itself is not touched.
    fn render_removal(
        &self,
        address: &Address,
        queries: usize,
        rows: &[GraphRow],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = rows
            .iter()
            .find(|row| row.address == *address)
            .map(|row| row.label.clone())
            .unwrap_or_else(|| address.graph.clone());
        let confirmed = address.clone();
        v_flex()
            .debug_selector(|| "remove-question".into())
            .px(px(space::MD))
            .gap(px(space::SM))
            .child(ds::text::body(removal_question(&name, queries)))
            .child(
                h_flex()
                    .gap(px(space::MD))
                    .justify_end()
                    .child(ds::cancel_button("cancel-remove").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.removing = None;
                            cx.notify();
                        },
                    )))
                    .child(
                        ds::action_button("confirm-remove", "Remove").on_click(cx.listener(
                            move |this, _, window, cx| this.remove_entry(&confirmed, window, cx),
                        )),
                    ),
            )
            .children(self.said_at(Said::Pane, cx))
            .into_any_element()
    }

    /// The field that names a graph of the list: Save keeps the name, an empty one goes back
    /// to the graph's id and server.
    fn render_naming(&self, address: &Address, cx: &mut Context<Self>) -> AnyElement {
        let named = address.clone();
        h_flex()
            .debug_selector(|| "name-graph".into())
            .px(px(space::MD))
            .gap(px(space::MD))
            .child(
                studio_ui::ds::field_frame(false, cx)
                    .flex_1()
                    .child(studio_ui::ds::field_input(self.label.clone())),
            )
            .child(
                ds::cancel_button("cancel-name").on_click(cx.listener(|this, _, _, cx| {
                    this.naming = None;
                    cx.notify();
                })),
            )
            .child(ds::action_button("save-name", "Save").on_click(
                cx.listener(move |this, _, window, cx| this.save_name(&named, window, cx)),
            ))
            .into_any_element()
    }

    /// Keeps the name typed for the graph at `address`; an empty one is no name.
    fn save_name(&mut self, address: &Address, window: &mut Window, cx: &mut Context<Self>) {
        let label = self.label.read(cx).text(cx).trim().to_owned();
        if let Some(registry) = ConnectionRegistry::try_global(cx) {
            registry.update(cx, |registry, cx| {
                registry.set_label(address, Some(label), cx)
            });
        }
        self.naming = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Shows the field that names the graph at `address`, holding its name now.
    fn ask_name(&mut self, address: &Address, window: &mut Window, cx: &mut Context<Self>) {
        let label = ConnectionRegistry::try_global(cx)
            .and_then(|registry| registry.read(cx).entry(address).cloned())
            .and_then(|entry| entry.label)
            .unwrap_or_default();
        self.label
            .update(cx, |editor, cx| editor.set_text(label, window, cx));
        self.naming = Some(address.clone());
        self.removing = None;
        window.focus(&self.label.focus_handle(cx), cx);
        cx.notify();
    }

    /// Asks before the graph at `address` leaves the list, counting its saved queries here.
    fn ask_removal(&mut self, address: &Address, cx: &mut Context<Self>) {
        let queries = crate::graph_move::saved_query_count(
            &crate::graph_move::Places::real(),
            &address.key(),
        );
        self.removing = Some((address.clone(), queries));
        self.error = None;
        cx.notify();
    }

    /// Removes the graph at `address` from the list and deletes what Studio kept of it here. A
    /// graph a window has open is closed first by the person: its tabs would be written again.
    fn remove_entry(&mut self, address: &Address, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(message) = self.open_elsewhere(address, cx) {
            self.say(Said::Pane, message);
            cx.notify();
            return;
        }
        let registry = ConnectionRegistry::global(cx);
        registry.update(cx, |registry, cx| registry.remove_entry(address, cx));
        if let Err(error) = crate::graph_move::delete_saved_state(
            &crate::graph_move::Places::real(),
            &address.key(),
        ) {
            log::warn!("Studio could not delete what it kept of a graph removed: {error}");
        }
        self.removing = None;
        self.follow(shown_connections(&registry, cx), window, cx);
        cx.notify();
    }

    /// Update: the graph takes the address its operator-file target has now, and what Studio
    /// keeps of it moves with it.
    fn update_entry(&mut self, address: &Address, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(message) = self.open_elsewhere(address, cx) {
            self.say(Said::Pane, message);
            cx.notify();
            return;
        }
        let registry = ConnectionRegistry::global(cx);
        let moved = registry.update(cx, |registry, cx| registry.update_entry(address, cx));
        if let Some((from, to)) = &moved
            && let Err(error) = crate::graph_move::move_saved_state(
                &crate::graph_move::Places::real(),
                &from.key(),
                &to.key(),
            )
        {
            log::warn!("Studio could not move what it kept of a graph updated: {error}");
        }
        // The selection stays with the graph, at its new address.
        if let Some((_, to)) = &moved {
            let connection = registry.update(cx, |registry, cx| registry.connection_for(to, cx));
            if let Some(connection) = connection {
                self.choose(Some(connection.clone()), window, cx);
                connection.update(cx, |connection, cx| connection.connect_if_idle(cx));
                self.cursor = Some(Place::Graph(to.graph.clone()));
            }
        }
        self.follow(shown_connections(&registry, cx), window, cx);
        cx.notify();
    }

    /// Why the graph at `address` cannot leave its address now: a window has it open (spec 053,
    /// Correction 10). Remove and Update say it, disabled, and refuse with it.
    fn open_elsewhere(&self, address: &Address, cx: &App) -> Option<String> {
        open_in_window(address, cx)
    }

    fn render_add(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let field = |label: &'static str, editor: &Entity<Editor>| {
            v_flex()
                .gap(px(space::XS))
                .child(studio_ui::ds::text::meta(label))
                .child(
                    studio_ui::ds::field_frame(false, cx)
                        .child(studio_ui::ds::field_input(editor.clone())),
                )
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .gap(px(space::LG))
            .child(studio_ui::ds::text::body("Add by address"))
            .child(field("Address", &self.new_url))
            .child(field("Graph", &self.new_graph))
            .child(studio_ui::ds::text::meta(
                "A server's graph joins your graphs. A control plane's address offers its \
                 sign-in, then its clusters.",
            ))
            .child(
                h_flex()
                    .gap(px(space::MD))
                    .justify_end()
                    .child(ds::cancel_button("cancel-add").on_click(
                        cx.listener(|this, _, window, cx| this.show_add(false, window, cx)),
                    ))
                    .child(
                        ds::action_button("add", "Add").on_click(
                            cx.listener(|this, _, window, cx| this.add_server(window, cx)),
                        ),
                    ),
            )
            .children(self.said_at(Said::Add, cx))
            .children(self.said_at(Said::Adding, cx))
    }
}

/// What the graph pane shows of one graph id on the chosen server.
struct GraphRow {
    address: Address,
    label: String,
    detail: String,
    drift: Option<Drift>,
    listed: bool,
}

/// What a graph in the list is marked with among a server's graphs.
const IN_YOUR_GRAPHS: &str = "In your graphs";

/// The sidebar's title for the operator file's targets.
const OPERATOR_FILE: &str = "Operator file";

/// Which part of the sidebar a server is listed in.
enum Group {
    /// A graph of the list is on it.
    Listed,
    /// The operator file's target of that name offers it.
    Operator(String),
    /// Added by its address, or the development server.
    Other,
}

impl Group {
    fn title(&self) -> &'static str {
        match self {
            Self::Listed => "Your graphs",
            Self::Operator(_) => OPERATOR_FILE,
            Self::Other => "Servers",
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Listed => 0,
            Self::Operator(_) => 1,
            Self::Other => 2,
        }
    }
}

/// Where `connection` is listed in the sidebar, if it is: a cluster none of whose graphs is in
/// the list is not a row of its own, but its control plane's cluster row once signed in (an
/// operator file's managed target and that row are one candidate, spec 053).
fn group_of(
    connection: &Entity<Connection>,
    registry: Option<&Entity<ConnectionRegistry>>,
    cx: &App,
) -> Option<Group> {
    let Some(registry) = registry else {
        return Some(Group::Other);
    };
    let registry = registry.read(cx);
    if !registry.entries_on(connection, cx).is_empty() {
        return Some(Group::Listed);
    }
    let server = &connection.read(cx).server;
    if server.source == ServerSource::ControlPlane {
        return None;
    }
    Some(match registry.operator().target_at(&server.at()) {
        Some(target) => Group::Operator(target),
        None => Group::Other,
    })
}

/// The question before `name` leaves the list: what goes with it on this computer, without what
/// it has none of, and that the graph itself is not touched.
fn removal_question(name: &str, queries: usize) -> String {
    let goes = match queries {
        0 => "Its tabs and drafts".to_owned(),
        1 => "Its tabs, drafts and 1 saved query".to_owned(),
        n => format!("Its tabs, drafts and {n} saved queries"),
    };
    format!(
        "Remove {name} from your graphs? {goes} on this computer are deleted with it. The graph \
         itself is not touched."
    )
}

/// The graphs `c` offers, in the order of every list of graphs (`graph_list::order_key`): by
/// name, the list's label else the id. The rows and the keyboard follow it alike.
fn ordered_graph_ids(c: &Connection, cx: &App) -> Vec<String> {
    let registry = ConnectionRegistry::try_global(cx);
    let at = c.server.at();
    let mut ids: Vec<(String, String)> = c
        .graph_ids()
        .into_iter()
        .map(|id| {
            let label = registry
                .as_ref()
                .and_then(|registry| {
                    registry
                        .read(cx)
                        .entry(&Address::new(at.clone(), id.clone()))
                        .and_then(|entry| entry.label.clone())
                })
                .unwrap_or_else(|| id.clone());
            (graph_store::graph_list::order_key("", &label).1, id)
        })
        .collect();
    ids.sort();
    ids.into_iter().map(|(_, id)| id).collect()
}

/// Why the graph at `address` cannot leave the list or its address now: a window has it open,
/// and its tabs would be written again under the address it left (spec 053, Correction 10).
pub(crate) fn open_in_window(address: &Address, cx: &App) -> Option<String> {
    studio_workspace::window_with_graph(address, cx).map(|(_, session)| {
        format!(
            "Close {} in its window first: a graph open in a window stays at its address.",
            session.read(cx).graph_id
        )
    })
}

/// The servers and clusters the dialog lists, in the sidebar's order: those of the graph list,
/// then the operator file's servers, then the others.
pub(crate) fn shown_connections(
    registry: &Entity<ConnectionRegistry>,
    cx: &App,
) -> Vec<Entity<Connection>> {
    let mut connections: Vec<(u8, Entity<Connection>)> = registry
        .read(cx)
        .connections
        .iter()
        .filter_map(|connection| {
            group_of(connection, Some(registry), cx).map(|group| (group.rank(), connection.clone()))
        })
        .collect();
    // By group, then by name: the order of every list of graphs (`graph_list::order_key`).
    connections.sort_by_cached_key(|(rank, connection)| {
        (
            *rank,
            graph_store::graph_list::order_key(&connection.read(cx).server.name, ""),
        )
    });
    connections
        .into_iter()
        .map(|(_, connection)| connection)
        .collect()
}

/// The token question for `c` (spec 053, Credentials, rule 3), when it asks: why, once (the
/// server refused the token kept, the graph moved to an address Studio keeps no token for, or
/// none is kept), then where a token comes from. The status line says nothing more meanwhile.
fn token_question(c: &Connection, cx: &App) -> Option<Vec<String>> {
    if !c.asks_token() {
        return None;
    }
    let why = match (c.refusal, &c.readdressed_from) {
        (Some(Unauthorized::TokenRefused), _) => graph_store::server_token::REFUSED.to_owned(),
        (_, Some(_)) => graph_store::server_token::readdressed(&c.server.url),
        _ => graph_store::server_token::asks(&c.server.url),
    };
    let hint = match ConnectionRegistry::try_global(cx) {
        Some(registry) => registry.read(cx).token_hint(&c.server.url),
        None => graph_store::server_token::hint(&c.server.url, None),
    };
    Some(vec![why, hint])
}

fn missing_graph(c: &Connection, graph_id: &str) -> Option<String> {
    let listed = match &c.graphs {
        GraphListing::Listed(infos) => infos.iter().map(|info| info.graph_id.clone()).collect(),
        GraphListing::Discovered(ids) => ids.clone(),
        _ => return None,
    };
    if listed.iter().any(|id: &String| id == graph_id) {
        return None;
    }
    let name = &c.server.name;
    Some(match listed.as_slice() {
        [] => format!("{name} has no graph “{graph_id}”, and lists none."),
        listed => format!(
            "{name} has no graph “{graph_id}”. It has: {}.",
            listed.join(", ")
        ),
    })
}

/// Why a server's graph list is empty, by its state: what would show them, never a connect
/// that will not.
fn empty_list_note(state: &ConnectionState) -> &'static str {
    match state {
        ConnectionState::Ready => "This server lists no graphs. Enter a graph id.",
        ConnectionState::Unauthorized => "Its graphs show once the server accepts a token.",
        ConnectionState::Unreachable(_) => "Its graphs show once Studio reaches it.",
        ConnectionState::ContractMismatch { .. } | ConnectionState::Incompatible { .. } => {
            "Its graphs show once Studio and the server agree; the line above says what to do."
        }
        ConnectionState::Idle | ConnectionState::Connecting => {
            "Its graphs show once Studio connects."
        }
    }
}

/// What the chosen server's line offers, beside what it says of its state.
#[derive(Debug, Clone, PartialEq, Eq)]
enum LineAction {
    /// Stops waiting for the browser.
    CancelSignIn,
    /// Opens the sign-in service, named, in the browser.
    SignIn {
        service: String,
    },
    /// A sign-in held that the server does not admit, replaced by another.
    SignInAsSomeoneElse,
    SignOut,
    /// Stops the connect under way.
    Cancel,
    /// Connects again ([`retries_on_select`]).
    Retry,
    /// Starts the cluster's control plane's sign-in.
    PlaneSignIn,
    /// Signs in to the cluster's control plane again, as another account.
    PlaneSignInAgain,
    /// Ends the control plane's sign-in waiting for the browser.
    CancelPlaneSignIn,
}

/// What a cluster's pane says when its control plane, `plane`, gives it no token.
fn plane_status(failure: &studio_workspace::open_failure::OpenFailure, plane: &str) -> String {
    use studio_workspace::open_failure::OpenFailure;
    match failure {
        OpenFailure::PlaneSigningIn => format!("Finish signing in to {plane} in your browser."),
        OpenFailure::NoAccess { .. } => format!(
            "You don't have access to this cluster on {plane}. Sign in with another account, or \
             ask an admin of its organization to grant you access."
        ),
        _ => format!("Studio reaches this cluster with your {plane} account. Sign in to open it."),
    }
}

/// What a cluster's pane offers when its control plane gives it no token.
fn plane_actions(failure: &studio_workspace::open_failure::OpenFailure) -> Vec<LineAction> {
    use studio_workspace::open_failure::OpenFailure;
    match failure {
        OpenFailure::PlaneSigningIn => vec![LineAction::CancelPlaneSignIn],
        OpenFailure::NoAccess { .. } => vec![LineAction::PlaneSignInAgain],
        _ => vec![LineAction::PlaneSignIn],
    }
}

/// The button for a control plane's sign-in on a cluster's pane.
fn plane_button(action: LineAction, plane: &Entity<ControlPlane>) -> ds::Button {
    let plane = plane.clone();
    match action {
        LineAction::CancelPlaneSignIn => studio_ui::ds::button("cancel-plane-sign-in", "Cancel")
            .style(ButtonStyle::Subtle)
            .on_click(move |_, _, cx| plane.update(cx, |plane, cx| plane.cancel_sign_in(cx))),
        LineAction::PlaneSignInAgain => {
            studio_ui::ds::button("plane-sign-in-again", "Sign in with another account")
                .style(ButtonStyle::Subtle)
                .on_click(move |_, _, cx| plane.update(cx, |plane, cx| plane.sign_in(cx)))
        }
        _ => studio_ui::ds::button("plane-sign-in", "Sign in")
            .style(ButtonStyle::Filled)
            .on_click(move |_, _, cx| plane.update(cx, |plane, cx| plane.sign_in(cx))),
    }
}

/// The actions the chosen server's line offers, in order (spec 016). A sign-in being kept offers
/// none, as it is not to be cancelled; a sign-in held offers Sign out wherever it stands, and
/// Retry beside it where connecting again is what helps (the server unreachable, the sign-in's
/// service not answering, the token sent never arrived).
fn line_actions(c: &Connection) -> Vec<LineAction> {
    actions_for(
        &c.state,
        &c.sign_in,
        c.holds_sign_in(),
        retries_on_select(c),
    )
}

/// [`line_actions`] for a server in `state` whose sign-in reads `sign_in`, one held (`holds`)
/// or not, and connecting again helping (`retries`) or not.
fn actions_for(
    state: &ConnectionState,
    sign_in: &SignIn,
    holds: bool,
    retries: bool,
) -> Vec<LineAction> {
    let retry = retries.then_some(LineAction::Retry);
    match (state, sign_in) {
        (_, SignIn::Waiting { .. }) => vec![LineAction::CancelSignIn],
        // Details read again for a sign-in as someone else, the one held standing.
        (_, SignIn::Reading) if holds => vec![LineAction::SignOut],
        (_, SignIn::Finishing { .. }) => Vec::new(),
        (ConnectionState::Connecting, _) if holds => vec![LineAction::Cancel, LineAction::SignOut],
        // A sign-in as someone else that failed leaves the one held, and Retry where its token
        // never arrived.
        (ConnectionState::Unauthorized, SignIn::Offered { service, .. }) => {
            let mut actions = vec![LineAction::SignIn {
                service: service.clone(),
            }];
            actions.extend(holds.then_some(LineAction::SignOut));
            actions.extend(retry);
            actions
        }
        // The one held admitted meanwhile, or the server unreachable.
        (_, SignIn::Offered { .. }) if holds => {
            std::iter::once(LineAction::SignOut).chain(retry).collect()
        }
        // Not admitted: another account may be. A token that never arrived offers Retry.
        (ConnectionState::Unauthorized, SignIn::SignedIn { .. }) if retry.is_none() => {
            vec![LineAction::SignInAsSomeoneElse, LineAction::SignOut]
        }
        (_, SignIn::SignedIn { .. }) => std::iter::once(LineAction::SignOut).chain(retry).collect(),
        (ConnectionState::Connecting, _) => vec![LineAction::Cancel],
        _ => retry.into_iter().collect(),
    }
}

/// The button for `action` on the chosen server's line.
fn line_button(action: LineAction, selected: &Entity<Connection>) -> ds::Button {
    let selected = selected.clone();
    match action {
        LineAction::CancelSignIn => studio_ui::ds::button("cancel-sign-in", "Cancel")
            .style(ButtonStyle::Subtle)
            .on_click(move |_, _, cx| {
                selected.update(cx, |c, cx| c.cancel_sign_in(cx));
            }),
        LineAction::SignIn { service } => studio_ui::ds::button("sign-in", "Sign in")
            .style(ButtonStyle::Filled)
            .tip(studio_ui::ds::tooltip(format!(
                "Opens {service} in your browser to sign in to this server."
            )))
            .on_click(move |_, _, cx| selected.update(cx, |c, cx| c.sign_in(cx))),
        LineAction::SignInAsSomeoneElse => {
            studio_ui::ds::button("sign-in-again", "Sign in as someone else")
                .style(ButtonStyle::Subtle)
                .on_click(move |_, _, cx| selected.update(cx, |c, cx| c.sign_in(cx)))
        }
        LineAction::SignOut => sign_out_button(&selected),
        LineAction::Cancel => cancel_button(&selected),
        LineAction::Retry => retry_button(&selected),
        // A control plane's buttons are drawn by `plane_button`; without the plane, Retry.
        LineAction::PlaneSignIn | LineAction::PlaneSignInAgain | LineAction::CancelPlaneSignIn => {
            retry_button(&selected)
        }
    }
}

/// Signs out of the chosen server (spec 016).
fn sign_out_button(selected: &Entity<Connection>) -> ds::Button {
    let selected = selected.clone();
    studio_ui::ds::button("sign-out", "Sign out")
        .style(ButtonStyle::Subtle)
        .tip(studio_ui::ds::tooltip(
            "Forgets this sign-in, and asks the sign-in service to end it where it can.",
        ))
        .on_click(move |_, _, cx| selected.update(cx, |c, cx| c.sign_out(cx)))
}

fn cancel_button(selected: &Entity<Connection>) -> ds::Button {
    let selected = selected.clone();
    studio_ui::ds::button("cancel-connect", "Cancel")
        .style(ButtonStyle::Subtle)
        .on_click(move |_, _, cx| selected.update(cx, |c, cx| c.cancel(cx)))
}

fn retry_button(selected: &Entity<Connection>) -> ds::Button {
    let selected = selected.clone();
    studio_ui::ds::button("retry-connect", "Retry")
        .style(ButtonStyle::Subtle)
        .start_icon(Icon::new(IconName::RotateCw))
        .on_click(move |_, _, cx| selected.update(cx, |c, cx| c.connect(cx)))
}

/// What the chosen server's line says of its state. A 401 says what it was an answer to: no
/// token at all, a token sent that never arrived, or the token sent. A server that offers a
/// sign-in says where, and who is signed in (spec 016).
fn server_status(c: &Connection) -> String {
    let status = state_status(c);
    // An item the keychain would not delete, which Studio may read again later, is said
    // whatever the state.
    match c.keychain_left() {
        Some(refused) => format!("{status} {}", left_in_keychain(&refused)),
        None => status,
    }
}

/// The line of a server signed in as `account` at `service`, by what the keychain holds for it.
fn signed_in_status(account: &str, service: &str, kept: &Kept) -> String {
    let lasts = match kept {
        Kept::This => "",
        Kept::Nothing => " The keychain did not keep the sign-in, so it lasts until Studio quits.",
        Kept::Left(_) => " The keychain did not keep the sign-in.",
    };
    format!("Signed in as {account} at {service}.{lasts}")
}

/// [`server_status`] but for what the keychain kept.
fn state_status(c: &Connection) -> String {
    match (&c.sign_in, &c.state) {
        (SignIn::Waiting { service }, _) => {
            return format!("Finish signing in at {service} in your browser.");
        }
        (SignIn::Finishing { service }, _) => {
            return format!("Finishing the sign-in at {service}.");
        }
        // One finishing that a drop or a rename ended is kept before a sign-in is offered.
        (SignIn::NotOffered, ConnectionState::Unauthorized) if c.sign_in_under_way() => {
            return "Studio is finishing a sign-in.".into();
        }
        (SignIn::Reading, ConnectionState::Unauthorized) => {
            return "This server asks you to sign in. Studio is reading how.".into();
        }
        // A sign-in as someone else that failed, the one held standing: the server does not admit
        // it, its service did not answer, or the token sent never arrived.
        (
            SignIn::Offered {
                service,
                why: Some(why),
            },
            ConnectionState::Unauthorized,
        ) if c.holds_sign_in() => {
            return match c.held_refusal() {
                HeldRefusal::NotAnswering => {
                    format!("{why} You stay signed in at {service}; Studio asks again.")
                }
                HeldRefusal::NotReceived => format!(
                    "{why} You stay signed in at {service}; the server received no token: \
                     something between them may drop it."
                ),
                HeldRefusal::NotAdmitted => format!(
                    "{why} You stay signed in at {service}, as an account this server may not \
                     admit."
                ),
                HeldRefusal::Refused => {
                    format!("{why} You stay signed in at {service}; the server refused its token.")
                }
            };
        }
        (SignIn::Offered { service, why }, ConnectionState::Unauthorized) => {
            return match why {
                Some(why) => format!("{why} The sign-in is at {service}."),
                None => format!("This server asks you to sign in at {service}."),
            };
        }
        // A sign-in as someone else that failed, the one held admitted meanwhile.
        (
            SignIn::Offered {
                service,
                why: Some(why),
            },
            ConnectionState::Ready,
        ) if c.holds_sign_in() => {
            return format!("{why} You stay signed in at {service}.");
        }
        (SignIn::Unavailable(why), ConnectionState::Unauthorized) => {
            return format!("This server asks for a sign-in Studio cannot make. {why}");
        }
        (
            SignIn::SignedIn {
                service, account, ..
            },
            ConnectionState::Unauthorized,
        ) => {
            return match c.held_refusal() {
                // The sign-in stands, and is asked again.
                HeldRefusal::NotAnswering => {
                    let why = c.token_unread.as_deref().unwrap_or_default();
                    format!("{why} You stay signed in at {service}; Studio asks again.")
                }
                HeldRefusal::NotReceived => format!(
                    "The server received no token, though Studio sent the one signed in at \
                     {service}: something between them may drop it."
                ),
                // Said by the server itself (Omnigraph 0.15), or read from an older one's 401.
                HeldRefusal::NotAdmitted if c.not_admitted() => format!(
                    "The server does not admit {account}, signed in at {service}: signing in \
                     again as this account cannot help. Ask the server's operator to admit it, \
                     or sign in as someone else."
                ),
                HeldRefusal::NotAdmitted => format!(
                    "The server refused {account}, signed in at {service}: it may not admit \
                     this account."
                ),
                HeldRefusal::Refused => format!(
                    "The server refused the token signed in at {service} for {account}. Sign in \
                     again."
                ),
            };
        }
        (SignIn::SignedIn { service, account }, ConnectionState::Ready) => {
            return signed_in_status(account, service, &c.keychain());
        }
        _ => {}
    }
    match (&c.state, &c.token_unread) {
        // The server admits no one for this token's identity (Omnigraph 0.15).
        (ConnectionState::Unauthorized, _) if c.not_admitted() => {
            "The server accepts this token but admits no one for it, so a new token for the same \
             account cannot help. Ask the server's operator to admit you."
                .into()
        }
        // What to do next, as the page of a graph that did not open says it.
        (ConnectionState::Unreachable(error), _) => {
            let next = if graph_client::is_loopback(&c.server.url) {
                format!(
                    "Is omnigraph-server running at {}? Start it, then Retry.",
                    c.server.url
                )
            } else {
                "Check the address and your network, then Retry.".to_owned()
            };
            format!(
                "Could not reach the server: {}. {next}",
                studio_ui::clause(error)
            )
        }
        (ConnectionState::Unauthorized, Some(reason))
            if c.server.source == ServerSource::ControlPlane =>
        {
            format!("The control plane gave no token for this cluster: {reason}")
        }
        // The token question below says what to do.
        (ConnectionState::Unauthorized, Some(_)) if c.asks_token() => {
            "This server needs a token, and Studio keeps none for it.".into()
        }
        (ConnectionState::Unauthorized, Some(reason)) => reason.clone(),
        // As a read or a write says it.
        (ConnectionState::Unauthorized, None) => c
            .refusal
            .unwrap_or(Unauthorized::TokenNeeded)
            .reason()
            .into(),
        (state, _) => state.explain().unwrap_or_else(|| state.label()),
    }
}

/// Whether this server's token source gave no token: asked again, it may give one, once the
/// person signed in to its control plane or the keychain answers.
fn gave_no_token(c: &Connection) -> bool {
    c.state == ConnectionState::Unauthorized && c.token_unread.is_some()
}

/// Whether choosing this server, or its Retry, connects it again: one never connected or
/// unreachable, one its source gave no token, one whose token never arrived (a proxy that drops it,
/// which may be put right), and one whose sign-in Studio could not use, whose details the
/// connect reads again.
fn retries_on_select(c: &Connection) -> bool {
    matches!(
        c.state,
        ConnectionState::Idle | ConnectionState::Unreachable(_)
    ) || gave_no_token(c)
        || c.token_not_received()
        || matches!(c.sign_in, SignIn::Unavailable(_))
}

/// Where a server in the list comes from, after its address.
fn source_label(source: &ServerSource) -> &'static str {
    match source {
        ServerSource::Url => "reached at its address",
        ServerSource::Environment => "environment",
        ServerSource::ControlPlane => "from the control plane",
    }
}

/// A pane's head: what it shows, named, a line under the name, and its actions on the right;
/// on its rows' text's edge.
fn pane_head(
    title: impl Into<SharedString>,
    detail: Option<AnyElement>,
    actions: Vec<AnyElement>,
) -> Div {
    h_flex()
        .px(px(space::MD))
        .gap(px(space::MD))
        .items_center()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(space::XXS))
                .child(ds::text::title(title).single_line().truncate())
                .children(detail),
        )
        .children(actions)
}

/// A pane's name, over its rows and on their text's edge.
fn pane_label(title: &'static str) -> Div {
    div()
        .px(px(space::MD))
        .pb(px(space::XS))
        .child(ds::text::meta(title))
}

/// The server a dialog starts on: the first ready one, else the first.
fn first_choice(connections: &[Entity<Connection>], cx: &App) -> Option<Entity<Connection>> {
    connections
        .iter()
        .find(|c| c.read(cx).state == ConnectionState::Ready)
        .or_else(|| connections.first())
        .cloned()
}

impl Render for OpenGraphModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let nav = self.render_nav(cx).into_any_element();
        let body = match (self.adding, self.shown_plane()) {
            (true, _) => self.render_add(cx).into_any_element(),
            (false, _) if self.start == Some(Start::Choices) => self.render_start(cx),
            (false, _) if self.start == Some(Start::Local) => self.render_local(cx),
            (false, Some((plane, organization))) => {
                self.render_plane(&plane, organization.as_deref(), cx)
            }
            (false, None) => self.render_graphs(cx).into_any_element(),
        };
        ds::modal(cx)
            .key_context("OpenGraphModal")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| this.confirm(window, cx)))
            // Zed's keymap sends these from ↑, ↓, Tab and ⇧Tab, and from a single-line field,
            // which passes them on.
            .on_action(
                cx.listener(|this, _: &menu::SelectNext, window, cx| this.step(1, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &menu::SelectPrevious, window, cx| this.step(-1, window, cx)),
            )
            .on_action(cx.listener(|this, _: &menu::SelectFirst, window, cx| {
                if let Some(first) = this.places(cx).first().cloned() {
                    this.move_to(first, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &menu::SelectLast, window, cx| {
                if let Some(last) = this.places(cx).last().cloned() {
                    this.move_to(last, window, cx);
                }
            }))
            .w(px(size::MODAL_WIDE))
            // One height whatever the pane shows, so choosing in the sidebar moves nothing.
            .h(px(size::MODAL_MAX_HEIGHT))
            .debug_selector(|| "open-graph-dialog".into())
            .child(
                ds::ModalHeader::new("Open a graph")
                    .on_close(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            )
            .child(
                // The sidebar and the pane stretch to the height the dialog leaves them, which
                // their lists scroll within (a row centers its children, at their own height,
                // unless told otherwise).
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .border_t_1()
                    .border_color(ds::surface::floating_border(cx))
                    .child(nav)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .px(px(space::XL))
                            .pt(px(space::XL))
                            .pb(px(space::LG))
                            .gap(px(space::MD))
                            .child(div().flex_1().min_h_0().child(body))
                            .children(self.said_at(Said::Pane, cx))
                            .children(self.said_at(Said::CloudOff, cx)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    /// A server with `graphs` remembered. It waits for a token, so connecting it sends nothing.
    fn server(graphs: &[&str], cx: &mut TestAppContext) -> Entity<Connection> {
        let (session, _) = graph_store::test_server::followed_session(
            "node Person {\n  slug: String @key\n}\n",
            |_| serde_json::json!([]),
            cx,
        );
        let connection = session.read_with(cx, |session, _| session.connection.clone());
        connection.update(cx, |connection, _| {
            connection.wait_for_a_token();
            for graph in graphs {
                connection.remember_graph(graph);
            }
        });
        connection
    }

    /// A server whose contract or answers Studio cannot use says which side is out of date, with
    /// the versions, and what to do; the Open dialog's line and the status bar's label agree.
    #[gpui::test]
    fn a_mismatched_server_says_which_side_to_update(cx: &mut TestAppContext) {
        let connection = server(&[], cx);
        let said = |state: ConnectionState, cx: &mut TestAppContext| {
            connection.update(cx, |c, _| {
                c.state = state;
                (state_status(c), c.label())
            })
        };
        let (line, label) = said(
            ConnectionState::ContractMismatch {
                served: Some("0.13".into()),
            },
            cx,
        );
        assert_eq!(label, "Server too old (contract 0.13)");
        assert!(
            line.contains("older than Studio supports")
                && line.contains("upgrade it to Omnigraph 0.14.0"),
            "{line}"
        );
        let (line, label) = said(
            ConnectionState::ContractMismatch {
                served: Some("0.15".into()),
            },
            cx,
        );
        assert_eq!(label, "Server newer than Studio (contract 0.15)");
        assert!(
            line.contains("newer than this Studio") && line.contains("Update Studio"),
            "{line}"
        );
        let (line, _) = said(
            ConnectionState::Incompatible {
                route: "GET /healthz".into(),
                detail: "missing field `version`".into(),
            },
            cx,
        );
        assert!(
            line.contains("GET /healthz") && line.contains("missing field `version`"),
            "{line}"
        );
    }

    /// A server that did not answer says what to do next, as the page of a graph that did not
    /// open does: start a local one, or check a remote one's address and the network.
    #[gpui::test]
    fn an_unreachable_server_says_what_to_do_next(cx: &mut TestAppContext) {
        let local = server(&[], cx);
        let said = local.update(cx, |c, _| {
            c.state = ConnectionState::Unreachable("the connection was refused".into());
            state_status(c)
        });
        let url = local.read_with(cx, |c, _| c.server.url.clone());
        assert_eq!(
            said,
            format!(
                "Could not reach the server: the connection was refused. Is omnigraph-server \
                 running at {url}? Start it, then Retry."
            )
        );
    }

    fn dialog(
        connections: Vec<Entity<Connection>>,
        cx: &mut TestAppContext,
    ) -> (Entity<OpenGraphModal>, &mut VisualTestContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        // The registry is Studio's, which a test has none of: the dialog is told its servers.
        let (modal, cx) = cx.add_window_view(|window, cx| {
            OpenGraphModal::build(
                WeakEntity::new_invalid(),
                |_, _, _| {},
                connections,
                Vec::new(),
                window,
                cx,
            )
        });
        cx.update(|window, cx| window.focus(&modal.focus_handle(cx), cx));
        (modal, cx)
    }

    /// ↓ and Tab move through the servers, choosing each, then the chosen one's graphs and the
    /// id field, wrapping around; ↵ on a server goes to its graphs, and on a graph opens it.
    /// An empty graph list says what would show its graphs: a connect while connecting, a token
    /// while refused, reaching it while unreachable; never a connect that will not.
    #[test]
    fn an_empty_list_says_what_would_show_it() {
        assert_eq!(
            empty_list_note(&ConnectionState::Unauthorized),
            "Its graphs show once the server accepts a token."
        );
        assert_eq!(
            empty_list_note(&ConnectionState::Unreachable("refused".into())),
            "Its graphs show once Studio reaches it."
        );
        assert_eq!(
            empty_list_note(&ConnectionState::Connecting),
            "Its graphs show once Studio connects."
        );
    }

    /// An id the server does not list is said beside the field, naming the graphs it has, and
    /// the dialog stays open; one it lists opens (spec 029).
    #[gpui::test]
    fn an_id_the_server_does_not_list_is_said_before_the_dialog_closes(cx: &mut TestAppContext) {
        let connection = server(&[], cx);
        connection.update(cx, |connection, _| {
            connection.graphs = GraphListing::Discovered(vec!["knowledge".into(), "notes".into()])
        });
        let name = connection.read_with(cx, |c, _| c.server.name.clone());
        let (modal, cx) = dialog(vec![connection], cx);
        let dismissed = Rc::new(Cell::new(false));
        let _dismissed = cx.update(|_, cx| {
            let dismissed = dismissed.clone();
            cx.subscribe(&modal, move |_, _: &DismissEvent, _| dismissed.set(true))
        });
        modal.update_in(cx, |modal, window, cx| {
            modal.open("knowlege".into(), window, cx)
        });
        assert_eq!(
            modal.read_with(cx, |modal, _| (modal.error_at, modal.error.clone())),
            (
                Said::GraphId,
                Some(format!("{name} has no graph “knowlege”. It has: knowledge, notes.").into())
            )
        );
        cx.run_until_parked();
        assert!(!dismissed.get());
        modal.update_in(cx, |modal, window, cx| {
            modal.open("notes".into(), window, cx)
        });
        cx.run_until_parked();
        assert!(dismissed.get());
    }

    /// An empty dialog starts on its choices: ↓ moves through them, ↵ on Connect to a server
    /// shows the form, whose Cancel comes back; ↵ on Make a local graph shows the recipe
    /// (spec 029).
    #[gpui::test]
    fn an_empty_dialog_starts_on_its_choices(cx: &mut TestAppContext) {
        let (modal, cx) = dialog(Vec::new(), cx);
        let at = |cx: &mut VisualTestContext| {
            modal.read_with(cx, |modal, _| {
                (modal.start, modal.adding, modal.cursor.clone())
            })
        };
        assert_eq!(
            at(cx),
            (
                Some(Start::Choices),
                false,
                Some(Place::Choice(Choice::Cloud))
            )
        );
        cx.dispatch_action(menu::SelectNext);
        assert_eq!(at(cx).2, Some(Place::Choice(Choice::Server)));
        cx.dispatch_action(menu::Confirm);
        assert_eq!(at(cx).0, None);
        assert!(at(cx).1, "the form to add a server");
        modal.update_in(cx, |modal, window, cx| modal.show_add(false, window, cx));
        assert_eq!(at(cx).0, Some(Start::Choices), "back to the choices");
        cx.dispatch_action(menu::SelectLast);
        assert_eq!(at(cx).2, Some(Place::Choice(Choice::Local)));
        cx.dispatch_action(menu::Confirm);
        assert_eq!(at(cx).0, Some(Start::Local));
    }

    /// The keyboard stays on the recipe, and leaving it for anything else stops its wait, so the
    /// server answering later takes nothing from where the person went.
    #[gpui::test]
    fn leaving_the_recipe_stops_its_wait(cx: &mut TestAppContext) {
        let local = server(&[], cx);
        let (modal, cx) = dialog(vec![local.clone()], cx);
        modal.update_in(cx, |modal, window, cx| {
            modal.show_start(Start::Local, window, cx);
            modal.waiting = Some(Waiting {
                connection: local.clone(),
                gave_up: false,
                _task: None,
            });
        });
        cx.dispatch_action(menu::SelectNext);
        assert_eq!(
            modal.read_with(cx, |modal, _| modal.start),
            Some(Start::Local),
            "↓ stays on the recipe"
        );
        modal.update_in(cx, |modal, window, cx| modal.show_add(true, window, cx));
        assert!(modal.read_with(cx, |modal, _| modal.waiting.is_none()));
    }

    /// The recipe's wait opens its graph once the server answers, shows the server once it
    /// refuses, and gives up after its time, keeping nothing running.
    #[gpui::test]
    fn the_recipes_wait_opens_its_graph_once_the_server_answers(cx: &mut TestAppContext) {
        let local = server(&[], cx);
        let (modal, cx) = dialog(Vec::new(), cx);
        let dismissed = Rc::new(Cell::new(false));
        let _dismissed = cx.update(|_, cx| {
            let dismissed = dismissed.clone();
            cx.subscribe(&modal, move |_, _: &DismissEvent, _| dismissed.set(true))
        });
        let wait = |modal: &Entity<OpenGraphModal>, cx: &mut VisualTestContext| {
            modal.update_in(cx, |modal, _, _| {
                modal.waiting = Some(Waiting {
                    connection: local.clone(),
                    gave_up: false,
                    _task: None,
                });
            });
        };
        let check = |waited: u64, cx: &mut VisualTestContext| {
            modal.update_in(cx, |modal, window, cx| {
                modal.check_wait(std::time::Duration::from_secs(waited), window, cx)
            })
        };

        wait(&modal, cx);
        local.update(cx, |c, _| {
            c.state = ConnectionState::Unreachable("refused".into())
        });
        assert!(!check(2, cx), "still waiting");
        local.update(cx, |c, _| {
            c.state = ConnectionState::Unreachable("refused".into())
        });
        assert!(check(first_run::WAIT_AT_MOST.as_secs(), cx), "gave up");
        assert!(modal.read_with(cx, |modal, _| modal.waiting.as_ref().unwrap().gave_up));

        wait(&modal, cx);
        local.update(cx, |c, _| c.state = ConnectionState::Unauthorized);
        assert!(check(2, cx));
        assert_eq!(
            modal.read_with(cx, |modal, _| modal.selected.clone()),
            Some(local.clone()),
            "a refusal shows the server"
        );
        assert!(!dismissed.get());

        wait(&modal, cx);
        local.update(cx, |c, _| c.state = ConnectionState::Ready);
        assert!(check(4, cx));
        cx.run_until_parked();
        assert!(dismissed.get(), "its graph opens");
    }

    /// What the dialog says shows beside what it is about: an id not entered under the id field,
    /// a token not entered under Save token.
    #[gpui::test]
    fn an_error_shows_beside_its_field(cx: &mut TestAppContext) {
        let alpha = server(&["one"], cx);
        alpha.update(cx, |connection, _| {
            connection.state = ConnectionState::Unauthorized;
            connection.refusal = Some(Unauthorized::TokenRefused);
        });
        let (modal, cx) = dialog(vec![alpha], cx);
        let said = |cx: &mut VisualTestContext| {
            modal.read_with(cx, |modal, _| (modal.error_at, modal.error.clone()))
        };
        modal.update_in(cx, |modal, window, cx| {
            modal.open(String::new(), window, cx)
        });
        assert_eq!(said(cx), (Said::GraphId, Some("Enter a graph id.".into())));
        modal.update_in(cx, |modal, window, cx| modal.update_token(window, cx));
        assert_eq!(said(cx), (Said::Token, Some("Enter the token.".into())));
    }

    #[gpui::test]
    fn the_keyboard_chooses_a_server_and_opens_its_graph(cx: &mut TestAppContext) {
        let alpha = server(&["one"], cx);
        let beta = server(&["two", "three"], cx);
        let (modal, cx) = dialog(vec![alpha.clone(), beta.clone()], cx);
        let at = |cx: &mut VisualTestContext| {
            modal.read_with(cx, |modal, _| {
                (modal.cursor.clone(), modal.selected.clone())
            })
        };
        let on = |connection: &Entity<Connection>| Some(Place::Server(connection.entity_id()));
        assert_eq!(at(cx), (on(&alpha), Some(alpha.clone())));

        cx.dispatch_action(menu::SelectNext);
        assert_eq!(
            at(cx),
            (on(&beta), Some(beta.clone())),
            "↓ chooses the next server"
        );
        cx.dispatch_action(menu::SelectNext);
        // Its graphs in the order of every list of graphs: by name.
        assert_eq!(at(cx).0, Some(Place::Graph("three".into())));
        cx.dispatch_action(menu::SelectPrevious);
        cx.dispatch_action(menu::SelectPrevious);
        assert_eq!(at(cx), (on(&alpha), Some(alpha.clone())));
        cx.dispatch_action(menu::Confirm);
        assert_eq!(
            at(cx).0,
            Some(Place::Graph("one".into())),
            "↵ goes to its graphs"
        );
        cx.dispatch_action(menu::SelectNext);
        assert_eq!(at(cx).0, Some(Place::GraphId));
        let field = modal.read_with(cx, |modal, _| modal.graph_id.clone());
        assert!(cx.update(|window, cx| field.focus_handle(cx).is_focused(window)));
        cx.dispatch_action(menu::SelectNext);
        assert_eq!(at(cx).0, on(&alpha), "the last place wraps to the first");

        let dismissed = Rc::new(Cell::new(false));
        let _dismissed = cx.update(|_, cx| {
            let dismissed = dismissed.clone();
            cx.subscribe(&modal, move |_, _: &DismissEvent, _| dismissed.set(true))
        });
        cx.dispatch_action(menu::SelectLast);
        cx.dispatch_action(menu::SelectPrevious);
        assert_eq!(at(cx).0, Some(Place::Graph("one".into())));
        cx.dispatch_action(menu::Confirm);
        cx.run_until_parked();
        assert!(dismissed.get(), "↵ on a graph opens it");
    }

    /// A new token typed for one refused server is gone once another is chosen, by a click, by
    /// the keyboard or by the registry dropping the first: Save token then asks for one
    /// rather than sending the first server's to the second's address.
    #[gpui::test]
    fn a_token_typed_for_one_server_is_cleared_when_another_is_chosen(cx: &mut TestAppContext) {
        let alpha = server(&["one"], cx);
        let beta = server(&["two"], cx);
        // Each refused the token sent.
        for connection in [&alpha, &beta] {
            connection.update(cx, |connection, _| {
                connection.state = ConnectionState::Unauthorized;
                connection.refusal = Some(Unauthorized::TokenRefused);
            });
        }
        let (modal, cx) = dialog(vec![alpha.clone(), beta.clone()], cx);
        let field = modal.read_with(cx, |modal, _| modal.replacement_token.clone());
        let typed = |cx: &mut VisualTestContext| field.read_with(cx, |field, cx| field.text(cx));
        let type_token = |token: &str, cx: &mut VisualTestContext| {
            modal.update_in(cx, |modal, window, cx| {
                modal.move_to(Place::Token, window, cx)
            });
            cx.simulate_input(token);
            assert_eq!(typed(cx), token);
        };
        let selected =
            |cx: &mut VisualTestContext| modal.read_with(cx, |modal, _| modal.selected.clone());

        // Typed for alpha, then beta clicked.
        type_token("alpha-secret", cx);
        modal.update_in(cx, |modal, window, cx| {
            modal.select(beta.clone(), window, cx)
        });
        cx.run_until_parked();
        assert_eq!(selected(cx), Some(beta.clone()));
        assert_eq!(typed(cx), "", "the click clears it");
        modal.update_in(cx, |modal, window, cx| modal.update_token(window, cx));
        assert_eq!(
            modal.read_with(cx, |modal, _| modal.error.clone()),
            Some("Enter the token.".into()),
            "nothing is sent"
        );
        assert!(!cx.update(|window, cx| field.focus_handle(cx).is_focused(window)));

        // Typed for beta, then ↑ to alpha.
        type_token("beta-secret", cx);
        cx.dispatch_action(menu::SelectPrevious);
        cx.dispatch_action(menu::SelectPrevious);
        cx.run_until_parked();
        assert_eq!(selected(cx), Some(alpha.clone()));
        assert_eq!(typed(cx), "", "the keyboard clears it");
        assert_eq!(
            modal.read_with(cx, |modal, _| modal.cursor.clone()),
            Some(Place::Server(alpha.entity_id())),
            "and stays on the server"
        );

        // Typed for alpha, which the registry then drops.
        type_token("alpha-again", cx);
        modal.update_in(cx, |modal, window, cx| {
            modal.follow(vec![beta.clone()], window, cx)
        });
        cx.run_until_parked();
        assert_eq!(selected(cx), Some(beta.clone()));
        assert_eq!(typed(cx), "", "a server dropped takes its token along");

        // The same server chosen again keeps what was typed for it.
        type_token("beta-kept", cx);
        modal.update_in(cx, |modal, window, cx| {
            modal.select(beta.clone(), window, cx)
        });
        assert_eq!(typed(cx), "beta-kept");
    }

    /// The keyboard reaches the token field only where it is drawn: for a server that refused its
    /// token and offers no sign-in, with none under way. Before, a sign-in finishing after a drop
    /// hid the field while the keyboard could still move to it, and what was typed went to a
    /// field nobody saw.
    #[gpui::test]
    fn the_keyboard_reaches_the_token_field_only_where_it_is_drawn(cx: &mut TestAppContext) {
        let refused = server(&["one"], cx);
        refused.update(cx, |connection, _| {
            connection.state = ConnectionState::Unauthorized;
            connection.refusal = Some(Unauthorized::TokenRefused);
        });
        let (modal, cx) = dialog(vec![refused.clone()], cx);
        let reaches_token = |cx: &mut VisualTestContext| {
            modal.read_with(cx, |modal, cx| modal.places(cx).contains(&Place::Token))
        };
        assert!(reaches_token(cx));
        // A token that never arrived: one typed would be dropped the same way.
        refused.update(cx, |connection, _| {
            connection.refusal = Some(Unauthorized::TokenNotReceived)
        });
        assert!(
            !reaches_token(cx),
            "a token that never arrived hides the field"
        );
        refused.update(cx, |connection, _| {
            connection.refusal = Some(Unauthorized::TokenRefused)
        });
        refused.update(cx, |connection, _| connection.hold_sign_in_for_tests());
        assert!(!reaches_token(cx), "a sign-in under way hides the field");
    }

    /// The chosen server's line offers Retry beside a sign-in held wherever connecting again is
    /// what helps: the server unreachable, the sign-in's service not answering, or sign-in
    /// details that could not be read, or a token that never arrived. One the server does not
    /// admit offers another account instead. Before, a sign-in held hid Retry, so an unreachable server waited for its next
    /// check, up to two minutes.
    #[gpui::test]
    fn retry_stands_beside_a_sign_in_where_connecting_again_helps(cx: &mut TestAppContext) {
        let connection = server(&[], cx);
        let offers = |state: ConnectionState,
                      sign_in: SignIn,
                      unread: Option<&str>,
                      cx: &mut TestAppContext| {
            connection.update(cx, |connection, _| {
                connection.state = state;
                connection.sign_in = sign_in;
                connection.token_unread = unread.map(str::to_owned);
                connection.refusal = Some(Unauthorized::TokenRefused);
                line_actions(connection)
            })
        };
        let signed_in = || SignIn::SignedIn {
            service: "id.example".into(),
            account: "user_1".into(),
        };
        assert_eq!(
            offers(
                ConnectionState::Unreachable("down".into()),
                signed_in(),
                None,
                cx
            ),
            [LineAction::SignOut, LineAction::Retry]
        );
        assert_eq!(
            offers(
                ConnectionState::Unauthorized,
                signed_in(),
                Some("the sign-in service did not answer"),
                cx
            ),
            [LineAction::SignOut, LineAction::Retry]
        );
        assert_eq!(
            offers(ConnectionState::Unauthorized, signed_in(), None, cx),
            [LineAction::SignInAsSomeoneElse, LineAction::SignOut]
        );
        // A token that never arrived: Retry, once whatever drops it is put right.
        let not_received = connection.update(cx, |connection, _| {
            connection.state = ConnectionState::Unauthorized;
            connection.sign_in = signed_in();
            connection.token_unread = None;
            connection.refusal = Some(Unauthorized::TokenNotReceived);
            line_actions(connection)
        });
        assert_eq!(not_received, [LineAction::SignOut, LineAction::Retry]);
        // So does a sign-in as someone else that failed, the one held standing.
        let offered = SignIn::Offered {
            service: "id.example".into(),
            why: Some("refused".into()),
        };
        assert_eq!(
            actions_for(&ConnectionState::Unauthorized, &offered, true, true),
            [
                LineAction::SignIn {
                    service: "id.example".into()
                },
                LineAction::SignOut,
                LineAction::Retry
            ]
        );
        assert_eq!(
            offers(
                ConnectionState::Unauthorized,
                SignIn::Unavailable(graph_store::sign_in::Refusal::passing(
                    "the details did not answer"
                )),
                None,
                cx
            ),
            [LineAction::Retry]
        );
        assert_eq!(
            offers(ConnectionState::Ready, signed_in(), None, cx),
            [LineAction::SignOut]
        );
    }

    /// A sign-in held offers Sign out wherever it stands: while the details are read again for
    /// a sign-in as someone else, and while connecting. Before, reading them again offered
    /// nothing, the one held standing.
    #[gpui::test]
    fn a_sign_in_held_offers_sign_out_while_another_is_read(_: &mut TestAppContext) {
        assert_eq!(
            actions_for(
                &ConnectionState::Unauthorized,
                &SignIn::Reading,
                true,
                false
            ),
            [LineAction::SignOut]
        );
        assert_eq!(
            actions_for(
                &ConnectionState::Unauthorized,
                &SignIn::Reading,
                false,
                false
            ),
            []
        );
        assert_eq!(
            actions_for(
                &ConnectionState::Connecting,
                &SignIn::NotOffered,
                true,
                false
            ),
            [LineAction::Cancel, LineAction::SignOut]
        );
    }

    /// A server that offers a sign-in says where, while waiting says to finish in the browser,
    /// and signed in says as whom; one that refuses the account signed in says so (spec 016).
    #[gpui::test]
    fn a_server_that_offers_a_sign_in_says_where_and_as_whom(cx: &mut TestAppContext) {
        let connection = server(&[], cx);
        // A 401 here refused the token sent.
        let said = |state: ConnectionState, sign_in: SignIn, cx: &mut TestAppContext| {
            connection.update(cx, |connection, _| {
                connection.state = state;
                connection.refusal = Some(Unauthorized::TokenRefused);
                connection.sign_in = sign_in;
                (server_status(connection), connection.label())
            })
        };
        let offered = SignIn::Offered {
            service: "id.example".into(),
            why: None,
        };
        assert_eq!(
            said(ConnectionState::Unauthorized, offered, cx),
            (
                "This server asks you to sign in at id.example.".to_owned(),
                "Sign in needed".to_owned()
            )
        );
        let ended = SignIn::Offered {
            service: "id.example".into(),
            why: Some("Signed out: The sign-in is no longer valid. Sign in again.".into()),
        };
        assert_eq!(
            said(ConnectionState::Unauthorized, ended, cx).0,
            "Signed out: The sign-in is no longer valid. Sign in again. The sign-in is at \
             id.example."
        );
        let waiting = SignIn::Waiting {
            service: "id.example".into(),
        };
        assert_eq!(
            said(ConnectionState::Unauthorized, waiting, cx),
            (
                "Finish signing in at id.example in your browser.".to_owned(),
                "Signing in…".to_owned()
            )
        );
        let finishing = SignIn::Finishing {
            service: "id.example".into(),
        };
        assert_eq!(
            said(ConnectionState::Unauthorized, finishing, cx),
            (
                "Finishing the sign-in at id.example.".to_owned(),
                "Signing in…".to_owned()
            )
        );
        let signed_in = || SignIn::SignedIn {
            service: "id.example".into(),
            account: "user_1".into(),
        };
        // The signed-in line, by what the keychain holds for the target.
        let line = |kept: Kept| signed_in_status("user_1", "id.example", &kept);
        assert_eq!(line(Kept::This), "Signed in as user_1 at id.example.");
        assert!(line(Kept::Nothing).ends_with("lasts until Studio quits."));
        assert_eq!(
            line(Kept::Left("locked".into())),
            "Signed in as user_1 at id.example. The keychain did not keep the sign-in."
        );
        // The line reads the connection's custody: this one holds no sign-in, so nothing kept.
        assert!(
            said(ConnectionState::Ready, signed_in(), cx)
                .0
                .ends_with("lasts until Studio quits.")
        );
        // An item the keychain kept that nobody signs in with is said whatever the state (this
        // connection holds no sign-in, so it reads what was left).
        connection.update(cx, |connection, _| {
            connection.set_left_for_tests(Kept::Left("locked".into()))
        });
        let left = "The keychain kept a sign-in it would not delete (locked), which Studio may \
                    read again later.";
        assert_eq!(
            said(ConnectionState::Ready, signed_in(), cx).0,
            format!(
                "Signed in as user_1 at id.example. The keychain did not keep the sign-in. {left}"
            )
        );
        assert!(
            said(ConnectionState::Unauthorized, signed_in(), cx)
                .0
                .ends_with(&format!("may not admit this account. {left}"))
        );
        // A token that never arrived reads so, not as an account the server does not admit.
        let not_received = connection.update(cx, |connection, _| {
            connection.state = ConnectionState::Unauthorized;
            connection.refusal = Some(Unauthorized::TokenNotReceived);
            connection.sign_in = signed_in();
            (server_status(connection), connection.label())
        });
        assert!(
            not_received.0.starts_with(
                "The server received no token, though Studio sent the one signed in at id.example"
            ),
            "{not_received:?}"
        );
        assert_eq!(not_received.1, "Token not received");
        let offered = || SignIn::Offered {
            service: "id.example".into(),
            why: None,
        };
        assert_eq!(
            said(ConnectionState::Unauthorized, offered(), cx).0,
            format!("This server asks you to sign in at id.example. {left}")
        );
        let unreachable = said(
            ConnectionState::Unreachable("offline".into()),
            offered(),
            cx,
        )
        .0;
        assert!(unreachable.ends_with(left), "{unreachable}");
        connection.update(cx, |connection, _| {
            connection.set_left_for_tests(Kept::Nothing)
        });
        assert_eq!(
            said(ConnectionState::Unauthorized, signed_in(), cx),
            (
                "The server refused user_1, signed in at id.example: it may not admit this \
                 account."
                    .to_owned(),
                "Not admitted".to_owned()
            )
        );
        // A sign-in whose service did not answer stands; it was not refused.
        connection.update(cx, |connection, _| {
            connection.token_unanswered = true;
            connection.token_unread =
                Some("The sign-in service could not be reached: offline.".into());
        });
        assert_eq!(
            said(ConnectionState::Unauthorized, signed_in(), cx),
            (
                "The sign-in service could not be reached: offline. You stay signed in at \
                 id.example; Studio asks again."
                    .to_owned(),
                "Sign-in not answering".to_owned()
            )
        );
    }

    /// A 401 to a request that carried no token says the server asks for one, not that it
    /// refused one; a server Studio keeps no token for says so, and the token question names
    /// where a token comes from.
    #[gpui::test]
    fn a_server_sent_no_token_is_said_to_ask_for_one(cx: &mut TestAppContext) {
        let connection = server(&[], cx);
        connection.update(cx, |connection, cx| connection.set_token(None, cx));
        let said = |refusal: Unauthorized, cx: &mut TestAppContext| {
            connection.update(cx, |connection, _| {
                connection.state = ConnectionState::Unauthorized;
                connection.refusal = Some(refusal);
                (server_status(connection), connection.label())
            })
        };
        assert_eq!(
            said(Unauthorized::TokenNeeded, cx),
            (
                "This server asks for a token; none is configured for it.".to_owned(),
                "Asks for a token".to_owned()
            )
        );
        // One sent that never arrived, as a proxy drops it.
        assert_eq!(
            said(Unauthorized::TokenNotReceived, cx),
            (
                "The server received no token, though Studio sent one: something between them \
                 may drop it."
                    .to_owned(),
                "Token not received".to_owned()
            )
        );
        assert_eq!(
            said(Unauthorized::TokenRefused, cx),
            (
                "The server refused the token.".to_owned(),
                "Token refused".to_owned()
            )
        );
        // With no token kept, the token question says what to do (spec 053, Credentials).
        connection.update(cx, |connection, _| {
            connection.token_unread = Some(graph_store::server_token::asks(&connection.server.url));
        });
        assert_eq!(
            said(Unauthorized::TokenNeeded, cx),
            (
                "This server needs a token, and Studio keeps none for it.".to_owned(),
                "Asks for a token".to_owned()
            )
        );
        let question = connection.read_with(cx, token_question);
        let host = connection.read_with(cx, |connection, _| {
            graph_store::graph_list::server_name(&connection.server.url)
        });
        assert_eq!(
            question,
            Some(vec![
                format!("{host} needs a token."),
                "Ask its operator for a token.".to_owned()
            ]),
            "said once, and no CLI command without a target naming the server"
        );
        // Moved here by Update: a token is kept per address, so it asks again, and says so.
        connection.update(cx, |connection, _| {
            connection.readdressed_from = Some("http://127.0.0.1:9797".into());
        });
        let question = connection.read_with(cx, token_question);
        assert!(question.unwrap()[0].starts_with(&format!(
            "This graph moved to {host}, and Studio \
                 keeps a token for each address"
        )),);
        assert_eq!(source_label(&ServerSource::Url), "reached at its address");

        // A server its source gave no token is asked again when chosen, as its Retry does: the
        // person may have signed in since. A token the server refused is not asked again by a
        // click.
        let gave_none = |reason: Option<&str>, cx: &mut TestAppContext| {
            connection.update(cx, |connection, _| {
                connection.state = ConnectionState::Unauthorized;
                connection.token_unread = reason.map(str::to_owned);
                retries_on_select(connection)
            })
        };
        connection.update(cx, |connection, cx| {
            connection.set_token(Some("typed".into()), cx);
            connection.refusal = Some(Unauthorized::TokenRefused);
        });
        assert!(!gave_none(None, cx), "a refused token");
        connection.update(cx, |connection, cx| connection.set_token(None, cx));
        assert!(gave_none(Some("login required"), cx));
        let (modal, cx) = dialog(vec![connection.clone()], cx);
        modal.update_in(cx, |modal, window, cx| {
            modal.select(connection.clone(), window, cx)
        });
        // Choosing it asked again; the fake server answers at once, so it is already connected.
        cx.run_until_parked();
        assert_eq!(
            connection.read_with(cx, |connection, _| connection.state.clone()),
            ConnectionState::Ready
        );
    }

    /// A reload that replaces a server (a new address in the CLI config) is followed: the new
    /// connection's state changes reach the dialog, the old one's no longer do, and the choice
    /// moves off the server that left.
    #[gpui::test]
    fn a_server_the_registry_replaces_is_followed(cx: &mut TestAppContext) {
        let alpha = server(&["one"], cx);
        let beta = server(&["two"], cx);
        let replacement = server(&["two"], cx);
        let (modal, cx) = dialog(vec![alpha.clone(), beta.clone()], cx);
        cx.dispatch_action(menu::SelectNext);
        assert_eq!(
            modal.read_with(cx, |modal, _| modal.selected.clone()),
            Some(beta.clone())
        );
        let drawn = Rc::new(Cell::new(0));
        let _drawn = cx.update(|_, cx| {
            let drawn = drawn.clone();
            cx.observe(&modal, move |_, _| drawn.set(drawn.get() + 1))
        });
        modal.update_in(cx, |modal, window, cx| {
            modal.follow(vec![alpha.clone(), replacement.clone()], window, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            modal.read_with(cx, |modal, _| modal.selected.clone()),
            Some(alpha.clone())
        );
        let before = drawn.get();
        beta.update(cx, |connection, cx| connection.connect(cx));
        cx.run_until_parked();
        assert_eq!(drawn.get(), before, "the server replaced is not followed");
        replacement.update(cx, |connection, cx| connection.connect(cx));
        cx.run_until_parked();
        assert_eq!(drawn.get(), before + 1, "its replacement is");
    }

    /// Opened before the CLI's targets were listed, the dialog shows its start screen; when they
    /// land, the first is chosen, as it would have been, unless the form was typed in or the
    /// recipe is shown.
    #[gpui::test]
    fn the_first_server_listed_after_the_dialog_opened_is_chosen(cx: &mut TestAppContext) {
        let alpha = server(&["one"], cx);
        let (modal, cx) = dialog(Vec::new(), cx);
        modal.read_with(cx, |modal, _| assert_eq!(modal.start, Some(Start::Choices)));
        modal.update_in(cx, |modal, window, cx| {
            modal.follow(vec![alpha.clone()], window, cx)
        });
        modal.read_with(cx, |modal, _| {
            assert_eq!(modal.selected, Some(alpha.clone()));
            assert!(!modal.adding);
            assert_eq!(modal.start, None);
            assert_eq!(modal.cursor, Some(Place::Server(alpha.entity_id())));
        });

        let gamma = server(&["three"], cx);
        let (modal, cx) = dialog(Vec::new(), cx);
        modal.update_in(cx, |modal, window, cx| {
            modal.show_start(Start::Local, window, cx);
            modal.follow(vec![gamma.clone()], window, cx)
        });
        modal.read_with(cx, |modal, _| {
            assert_eq!(modal.start, Some(Start::Local), "the recipe stays");
        });

        let beta = server(&["two"], cx);
        let (modal, cx) = dialog(Vec::new(), cx);
        modal.update_in(cx, |modal, window, cx| {
            modal.show_add(true, window, cx);
            modal.new_url.update(cx, |editor, cx| {
                editor.set_text("https://typed.test", window, cx)
            });
            modal.follow(vec![beta.clone()], window, cx)
        });
        modal.read_with(cx, |modal, _| {
            assert_eq!(modal.selected, None, "what was typed stays");
            assert!(modal.adding);
        });
    }

    /// A graph opened here joins the graph list, added by hand (spec 053); an id the server
    /// says it does not have is said beside the field and added to nothing.
    #[gpui::test]
    fn a_graph_opened_here_joins_the_list(cx: &mut TestAppContext) {
        cx.update(studio_settings::init_test);
        let (registry, _) = cx.update(ConnectionRegistry::init_for_tests);
        let connection = registry
            .update(cx, |registry, cx| {
                registry.server_connection("https://Graphs.test/", cx)
            })
            .unwrap();
        for (graphs, listed) in [
            (GraphListing::Discovered(vec!["knowledge".into()]), false),
            (GraphListing::NotAllowed, true),
        ] {
            connection.update(cx, |connection, _| connection.graphs = graphs.clone());
            let (modal, cx) = dialog(vec![connection.clone()], cx);
            modal.update_in(cx, |modal, window, cx| {
                modal.open("knowlege".into(), window, cx)
            });
            let address = Address::server("https://graphs.test", "knowlege").unwrap();
            registry.read_with(cx, |registry, _| {
                assert_eq!(registry.lists(&address), listed, "{graphs:?}");
                if listed {
                    assert_eq!(registry.entry(&address).unwrap().origin, Origin::Manual);
                }
            });
        }
    }

    /// A graph of the list on the chosen server is named in place of its id, marked when its
    /// operator-file target moved, with Update moving it to the new address, and removed only
    /// after the question that says what goes with it (spec 053; constitution IV, V).
    #[gpui::test]
    fn a_listed_graph_is_named_marked_and_removed_after_its_question(cx: &mut TestAppContext) {
        cx.update(studio_settings::init_test);
        // Absolute on every system, as the reader requires.
        let file = std::env::temp_dir()
            .join("omnigraph-home")
            .join("config.yaml");
        let operator = |port: u16| {
            graph_store::operator_file::OperatorFile::parse(
                file.clone(),
                &format!(
                    "version: 1\ntargets:\n  local:\n    kind: server\n    endpoint: \
                     http://127.0.0.1:{port}\n    auth: {{provider: anonymous}}\n"
                ),
            )
        };
        let address = Address::server("http://127.0.0.1:8787", "knowledge").unwrap();
        let mut list = graph_store::graph_list::GraphList::new();
        list.add(Entry::new(
            address.clone(),
            Origin::Config {
                key: "local".into(),
                file: file.clone(),
            },
        ));
        let http = http_client::FakeHttpClient::with_404_response();
        let registry = cx.update(|cx| {
            ConnectionRegistry::init_with_for_tests(
                http,
                std::sync::Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                list,
                operator(8787),
                cx,
            )
        });
        let connection = registry
            .update(cx, |registry, cx| registry.connection_for(&address, cx))
            .unwrap();
        let (modal, cx) = dialog(vec![connection.clone()], cx);
        let rows = |cx: &mut VisualTestContext| {
            modal.update_in(cx, |modal, window, cx| {
                modal.render(window, cx);
                let registry = ConnectionRegistry::global(cx);
                let registry = registry.read(cx);
                (
                    registry
                        .entry(&address)
                        .and_then(|entry| entry.label.clone()),
                    registry.drift(&address, cx),
                    registry.lists(&address),
                )
            })
        };
        modal.update_in(cx, |modal, window, cx| modal.ask_name(&address, window, cx));
        cx.simulate_input("Knowledge (local)");
        cx.dispatch_action(menu::Confirm);
        assert_eq!(rows(cx), (Some("Knowledge (local)".into()), None, true));

        registry.update(cx, |registry, cx| {
            registry.set_operator_for_tests(operator(9797), cx)
        });
        let moved = Address::server("http://127.0.0.1:9797", "knowledge").unwrap();
        assert_eq!(rows(cx).1, Some(Drift::Moved(moved.clone())), "marked");
        assert!(
            registry.read_with(cx, |registry, _| registry.lists(&address)),
            "unchanged"
        );
        modal.update_in(cx, |modal, window, cx| {
            modal.update_entry(&address, window, cx)
        });
        registry.read_with(cx, |registry, _| {
            assert!(registry.lists(&moved) && !registry.lists(&address));
            assert_eq!(
                registry.entry(&moved).unwrap().label.as_deref(),
                Some("Knowledge (local)"),
                "the entry moved, its name with it"
            );
        });
        modal.read_with(cx, |modal, cx| {
            let selected = modal.selected.as_ref().expect("still selected");
            assert_eq!(selected.read(cx).server.url, "http://127.0.0.1:9797");
            assert_eq!(modal.cursor, Some(Place::Graph("knowledge".into())));
        });

        // Open in a window, it keeps its address: Remove says why and does nothing.
        let held = registry
            .update(cx, |registry, cx| registry.connection_for(&moved, cx))
            .unwrap();
        let session = cx.new(|cx| {
            graph_store::GraphSession::parked(held, "knowledge".into(), "main".into(), cx)
        });
        let window = cx.update(|_, cx| {
            cx.open_window(Default::default(), |window, cx| {
                cx.new(|cx| Workspace::new(window, cx))
            })
            .unwrap()
        });
        window
            .update(cx, |workspace, window, cx| {
                workspace.set_session(session.clone(), window, cx)
            })
            .unwrap();
        let why = cx.update(|_, cx| open_in_window(&moved, cx));
        assert_eq!(
            why.as_deref(),
            Some(
                "Close knowledge in its window first: a graph open in a window stays at its address."
            )
        );
        modal.update_in(cx, |modal, window, cx| {
            modal.remove_entry(&moved, window, cx)
        });
        assert!(
            registry.read_with(cx, |registry, _| registry.lists(&moved)),
            "refused while open"
        );
        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        drop(session);
        cx.run_until_parked();

        modal.update(cx, |modal, cx| modal.ask_removal(&moved, cx));
        modal.read_with(cx, |modal, _| {
            assert_eq!(modal.removing, Some((moved.clone(), 0)));
        });
        assert_eq!(
            removal_question("Knowledge (local)", 0),
            "Remove Knowledge (local) from your graphs? Its tabs and drafts on this computer are \
             deleted with it. The graph itself is not touched."
        );
        assert!(removal_question("k", 2).contains("Its tabs, drafts and 2 saved queries"));
        assert!(
            registry.read_with(cx, |registry, _| registry.lists(&moved)),
            "only asked"
        );
        modal.update_in(cx, |modal, window, cx| {
            modal.remove_entry(&moved, window, cx)
        });
        assert!(!registry.read_with(cx, |registry, _| registry.lists(&moved)));
    }

    /// The sidebar holds what spec 053 says: the graph list, the operator file's servers, the
    /// control planes. An operator file's managed target is not a row of its own, named by its
    /// target or its profile: it is its control plane's cluster row once signed in, and a row of
    /// "Your graphs" once one of its graphs is in the list.
    #[gpui::test]
    fn a_managed_target_is_its_control_planes_cluster_not_a_row(cx: &mut TestAppContext) {
        cx.update(studio_settings::init_test);
        let file = std::env::temp_dir()
            .join("omnigraph-home")
            .join("config.yaml");
        let operator = graph_store::operator_file::OperatorFile::parse(
            file,
            "version: 1\nprofiles:\n  work:\n    api: https://control.test\n    \
             organization_id: org_1\n    auth: {provider: omnigraph}\ntargets:\n  prod:\n    \
             kind: managed\n    profile: work\n    cluster_id: cl-1\n    cluster_incarnation: \
             inc-1\n    endpoint: https://cl-1.data.test\n  local:\n    kind: server\n    \
             endpoint: http://127.0.0.1:8787\n    auth: {provider: anonymous}\n",
        );
        let registry = cx.update(|cx| {
            ConnectionRegistry::init_with_for_tests(
                http_client::FakeHttpClient::with_404_response(),
                std::sync::Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                graph_store::graph_list::GraphList::new(),
                operator,
                cx,
            )
        });
        let names = |cx: &mut TestAppContext| {
            cx.read(|cx| {
                shown_connections(&registry, cx)
                    .iter()
                    .map(|connection| connection.read(cx).server.url.clone())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            names(cx),
            ["http://127.0.0.1:8787"],
            "the server target only"
        );
        let cluster = graph_store::ClusterIdentity {
            route: "https://control.test".into(),
            organization: "org_1".into(),
            cluster_id: "cl-1".into(),
            incarnation: "inc-1".into(),
        };
        let mut entry = Entry::new(
            Address::new(graph_store::graph_list::At::Cluster(cluster), "notes"),
            Origin::ControlPlane,
        );
        entry.endpoint = Some("https://cl-1.data.test".into());
        registry.update(cx, |registry, cx| registry.add_entry(entry, cx));
        assert_eq!(
            names(cx),
            ["https://cl-1.data.test", "http://127.0.0.1:8787"],
            "listed, under Your graphs"
        );
    }

    /// Which of Add by address's fields has the keyboard.
    fn add_field_focused(
        modal: &Entity<OpenGraphModal>,
        cx: &mut VisualTestContext,
    ) -> &'static str {
        cx.update(|window, cx| {
            let modal = modal.read(cx);
            let fields = [("address", &modal.new_url), ("graph", &modal.new_graph)];
            fields
                .into_iter()
                .find(|(_, editor)| editor.focus_handle(cx).is_focused(window))
                .map_or("none", |(name, _)| name)
        })
    }

    /// The fields Tab visits in Add server, from the address, three steps on.
    fn add_tab_order(
        modal: &Entity<OpenGraphModal>,
        cx: &mut VisualTestContext,
    ) -> Vec<&'static str> {
        modal.update_in(cx, |modal, window, cx| modal.show_add(true, window, cx));
        let mut visited = vec![add_field_focused(modal, cx)];
        for _ in 0..2 {
            cx.dispatch_action(menu::SelectNext);
            visited.push(add_field_focused(modal, cx));
        }
        visited
    }

    /// Add by address takes an address and a graph id, and Tab goes round the two.
    #[gpui::test]
    fn add_by_address_tabs_through_its_fields(cx: &mut TestAppContext) {
        let (modal, cx) = dialog(vec![server(&["knowledge"], cx)], cx);
        assert_eq!(add_tab_order(&modal, cx), ["address", "graph", "address"]);
    }

    /// A control plane Studio holds is shown under the servers with its sign-in, and lists no
    /// clusters, nor sends anything, before a sign-in is held (spec 021).
    #[gpui::test]
    fn a_control_plane_without_a_sign_in_offers_one(cx: &mut TestAppContext) {
        let (modal, cx) = dialog(vec![server(&["knowledge"], cx)], cx);
        let plane = cx.new(|cx| ControlPlane::new("https://control.test".into(), None, cx));
        modal.update(cx, |modal, cx| {
            modal.follow_planes(vec![plane.clone()], Vec::new(), cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("control-plane-sign-in").is_some());
        assert!(cx.debug_bounds("control-plane-clusters").is_none());
        assert!(plane.read_with(cx, |plane, _| plane.organizations().is_none()));
    }

    /// ↓ from the last server reaches a control plane's line, before the chosen server's
    /// graphs; ↵ there asks the plane to sign in (constitution VIII).
    #[gpui::test]
    fn the_keyboard_reaches_a_control_plane(cx: &mut TestAppContext) {
        let alpha = server(&["one"], cx);
        let (modal, cx) = dialog(vec![alpha.clone()], cx);
        let plane = cx.new(|cx| ControlPlane::new("https://control.test".into(), None, cx));
        modal.update(cx, |modal, cx| {
            modal.follow_planes(vec![plane.clone()], Vec::new(), cx)
        });
        let places = modal.read_with(cx, |modal, cx| modal.places(cx));
        assert_eq!(
            places[..2],
            [
                Place::Server(alpha.entity_id()),
                Place::Plane(plane.entity_id())
            ]
        );
        cx.dispatch_action(menu::SelectNext);
        assert_eq!(
            modal.read_with(cx, |modal, _| modal.cursor.clone()),
            Some(Place::Plane(plane.entity_id()))
        );
        // Without a sign-in context there is nothing to sign in with: ↵ leaves it offered.
        cx.dispatch_action(menu::Confirm);
        assert!(plane.read_with(cx, |plane, _| matches!(
            plane.sign_in_state(),
            SignIn::Offered { .. }
        )));
    }

    /// A sign-in that no organization has as a member keeps the plane's row, which the
    /// keyboard reaches and which says so, rather than an empty section (spec 029).
    #[gpui::test]
    fn a_sign_in_in_no_organization_keeps_its_row(cx: &mut TestAppContext) {
        let alpha = server(&["one"], cx);
        let (modal, cx) = dialog(vec![alpha.clone()], cx);
        let plane = cx.new(|cx| {
            let mut plane = ControlPlane::new("https://control.test".into(), None, cx);
            plane.signed_in_for_test(Vec::new(), Vec::new(), cx);
            plane
        });
        modal.update(cx, |modal, cx| {
            modal.follow_planes(vec![plane.clone()], Vec::new(), cx)
        });
        let places = modal.read_with(cx, |modal, cx| modal.places(cx));
        assert_eq!(
            places[..2],
            [
                Place::Server(alpha.entity_id()),
                Place::Plane(plane.entity_id())
            ]
        );
    }

    /// A control plane signed in to, listing `org_1` (Acme) with two clusters: `acme` (`01C`),
    /// which [`managed`]'s target names, and `beta`, which opens from the control plane.
    fn signed_in_plane(cx: &mut VisualTestContext) -> Entity<ControlPlane> {
        let cluster = |id: &str, name: &str| {
            serde_json::json!({
                "cluster_id": id, "name": name, "incarnation": "01I",
                "canonical_root": "s3://b/c", "binding": {"mode": "github", "repository": "a/g"},
                "state": "ready", "cell": {"namespace": "ns", "cluster": "cell"},
                "created_by": "u", "created_at": "2026-11-01T00:00:00Z",
                "data_endpoint": format!("https://{name}.test"),
            })
        };
        let listed: control_client::Envelope<control_client::ClusterList> =
            serde_json::from_value(serde_json::json!({
                "data": {"clusters": [cluster("01C", "acme"), cluster("02C", "beta")]},
                "meta": {"provenance": "service_db", "assurance": "observed", "stale": false,
                         "observed_at": "2026-11-05T00:00:00Z"},
            }))
            .unwrap();
        cx.new(|cx| {
            let mut plane = ControlPlane::new("https://control.test".into(), None, cx);
            plane.signed_in_for_test(
                vec![control_client::OrganizationSummary {
                    organization_id: "org_1".into(),
                    name: Some("Acme".into()),
                }],
                vec![("org_1".into(), graph_store::Listing::Listed(listed))],
                cx,
            );
            plane
        })
    }

    fn managed(target: &str) -> Vec<ManagedTarget> {
        vec![ManagedTarget {
            name: target.into(),
            profile: "work".into(),
            cluster: graph_store::ClusterIdentity {
                route: "https://control.test".into(),
                organization: "org_1".into(),
                cluster_id: "01C".into(),
                incarnation: "01I".into(),
            },
            endpoint: None,
            default_graph: None,
        }]
    }

    /// Signed in, a control plane's organizations are in the sidebar by name; choosing one shows
    /// its clusters in the pane, in place of the server's graphs, and ↵ goes to its first
    /// cluster (spec 021).
    #[gpui::test]
    fn an_organization_chosen_in_the_sidebar_shows_its_clusters(cx: &mut TestAppContext) {
        let alpha = server(&["one"], cx);
        let (modal, cx) = dialog(vec![alpha.clone()], cx);
        let target = alpha.read_with(cx, |c, _| c.server.name.clone());
        let plane = signed_in_plane(cx);
        modal.update(cx, |modal, cx| {
            modal.follow_planes(vec![plane.clone()], managed(&target), cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("control-plane-clusters").is_none());
        let organization = Place::Organization(plane.entity_id(), "org_1".into());
        let places = modal.read_with(cx, |modal, cx| modal.places(cx));
        assert_eq!(places[1], organization);
        cx.dispatch_action(menu::SelectNext);
        cx.run_until_parked();
        assert_eq!(
            modal.read_with(cx, |modal, _| modal.cursor.clone()),
            Some(organization)
        );
        assert!(cx.debug_bounds("control-plane-clusters").is_some());
        assert!(cx.debug_bounds("open-graph").is_none());
        // Both clusters are reached: one a target names, one that opens from the control plane.
        let places = modal.read_with(cx, |modal, cx| modal.places(cx));
        let acme = Place::Cluster(plane.entity_id(), "org_1".into(), "01C".into());
        let beta = Place::Cluster(plane.entity_id(), "org_1".into(), "02C".into());
        assert_eq!(places[2..], [acme.clone(), beta]);
        cx.dispatch_action(menu::Confirm);
        assert_eq!(
            modal.read_with(cx, |modal, _| modal.cursor.clone()),
            Some(acme)
        );
    }

    /// A server with more graphs than the dialog holds scrolls them within it: the id field and
    /// Open stay in the dialog, and the row the keyboard moves to is scrolled into view.
    #[gpui::test]
    fn a_long_graph_list_scrolls_within_the_dialog(cx: &mut TestAppContext) {
        let names: Vec<String> = (0..40).map(|i| format!("graph-{i:02}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let many = server(&names, cx);
        let (modal, cx) = dialog(vec![many], cx);
        cx.run_until_parked();
        let dialog = cx.debug_bounds("open-graph-dialog").unwrap();
        let open = cx.debug_bounds("open-graph").unwrap();
        assert!(open.bottom() <= dialog.bottom(), "{open:?} in {dialog:?}");
        modal.update_in(cx, |modal, window, cx| {
            modal.move_to(Place::Graph("graph-39".into()), window, cx)
        });
        cx.run_until_parked();
        let scrolled = modal.read_with(cx, |modal, _| modal.graphs_scroll.offset().y);
        assert!(scrolled < px(0.), "{scrolled:?}");
    }

    /// Omnigraph Cloud's plane, as the `default_control_plane` setting makes it, signed out.
    fn cloud_plane(cx: &mut VisualTestContext) -> Entity<ControlPlane> {
        cx.new(|cx| {
            let mut plane = ControlPlane::new(studio_settings::OMNIGRAPH_CLOUD.into(), None, cx);
            plane.set_default_for_test(true, cx);
            plane
        })
    }

    /// Get started says Cloud is in private preview and offers the waitlist beside its Sign in,
    /// which stays the row's ↵; the pane does the same beside Sign in, still the primary button.
    /// Each link opens the Cloud page with its own place in Studio (spec 047).
    #[gpui::test]
    fn cloud_says_it_is_in_private_preview_and_offers_the_waitlist(cx: &mut TestAppContext) {
        let (modal, cx) = dialog(Vec::new(), cx);
        let plane = cloud_plane(cx);
        modal.update(cx, |modal, cx| {
            modal.follow_planes(vec![plane.clone()], Vec::new(), cx)
        });
        cx.run_until_parked();
        let link = cx
            .debug_bounds("waitlist-get-started")
            .expect("the Cloud row's waitlist link");
        cx.simulate_click(link.center(), gpui::Modifiers::none());
        assert_eq!(
            cx.opened_url().as_deref(),
            Some(crate::waitlist::url(crate::waitlist::Surface::GetStarted).as_str())
        );
        assert_eq!(
            modal.read_with(cx, |modal, _| modal.start),
            Some(Start::Choices),
            "the link does not take the row"
        );
        assert!(CLOUD_PREVIEW_LINE.contains("private preview"));

        // ↵ still goes to the sign-in pane, which says Cloud is in private preview.
        cx.dispatch_action(menu::Confirm);
        cx.run_until_parked();
        assert!(cx.debug_bounds("waitlist-get-started").is_none());
        let link = cx
            .debug_bounds("waitlist-sign-in")
            .expect("the pane's waitlist link");
        cx.simulate_click(link.center(), gpui::Modifiers::none());
        assert_eq!(
            cx.opened_url().as_deref(),
            Some(crate::waitlist::url(crate::waitlist::Surface::SignIn).as_str())
        );
        assert!(organizations::CLOUD_SIGN_IN.contains("private preview"));
        assert!(organizations::CLOUD_SIGN_IN.starts_with(crate::waitlist::PREVIEW));
        assert!(matches!(
            plane.read_with(cx, |plane, _| plane.sign_in_state().clone()),
            SignIn::Offered { .. }
        ));
    }

    /// A sign-in in no organization of Omnigraph Cloud says why, and offers the waitlist first,
    /// beside Refresh and Sign out (spec 047).
    #[gpui::test]
    fn no_organizations_offers_the_waitlist_first(cx: &mut TestAppContext) {
        let (modal, cx) = dialog(Vec::new(), cx);
        let plane = cloud_plane(cx);
        plane.update(cx, |plane, cx| {
            plane.signed_in_for_test(Vec::new(), Vec::new(), cx)
        });
        modal.update(cx, |modal, cx| {
            modal.follow_planes(vec![plane.clone()], Vec::new(), cx)
        });
        let id = plane.entity_id();
        modal.update_in(cx, |modal, window, cx| {
            modal.move_to(Place::Plane(id), window, cx)
        });
        cx.run_until_parked();
        let link = cx
            .debug_bounds("waitlist-no-organizations")
            .expect("No organizations' waitlist button");
        cx.simulate_click(link.center(), gpui::Modifiers::none());
        assert_eq!(
            cx.opened_url().as_deref(),
            Some(crate::waitlist::url(crate::waitlist::Surface::NoOrganizations).as_str())
        );
        assert!(
            plane
                .read_with(cx, |plane, _| organizations::no_organizations(
                    plane,
                    "user_test"
                ))
                .contains("private preview"),
            "it says why"
        );
    }

    /// The words follow the waitlist's rule as its links do: a plane at another address than
    /// Omnigraph Cloud's own, though the setting names it, says nothing of the waitlist, signed
    /// out or in no organization; Omnigraph Cloud's own does.
    #[gpui::test]
    fn the_words_follow_the_waitlists_rule(cx: &mut TestAppContext) {
        let (_modal, cx) = dialog(Vec::new(), cx);
        let elsewhere = cx.new(|cx| {
            let mut plane = ControlPlane::new("http://127.0.0.1:8874".into(), None, cx);
            plane.set_default_for_test(true, cx);
            plane
        });
        let cloud = cloud_plane(cx);
        let words = |plane: &Entity<ControlPlane>, cx: &mut VisualTestContext| {
            plane.read_with(cx, |plane, _| {
                (
                    organizations::signed_out_words(plane).to_owned(),
                    organizations::no_organizations(plane, "user_test"),
                )
            })
        };
        let (signed_out, none) = words(&elsewhere, cx);
        assert!(!signed_out.contains("waitlist"), "{signed_out}");
        assert!(!none.contains("waitlist"), "{none}");
        let (signed_out, none) = words(&cloud, cx);
        assert_eq!(signed_out, organizations::CLOUD_SIGN_IN);
        assert!(
            none.contains("invitations go out from the waitlist"),
            "{none}"
        );
        // In no organization: still offered, so still said.
        cloud.update(cx, |plane, cx| {
            plane.signed_in_for_test(Vec::new(), Vec::new(), cx)
        });
        assert!(words(&cloud, cx).1.contains("waitlist"));
        elsewhere.update(cx, |plane, cx| {
            plane.signed_in_for_test(Vec::new(), Vec::new(), cx)
        });
        assert!(!words(&elsewhere, cx).1.contains("waitlist"));
    }

    /// An organization with no clusters says how one is made, with the CLI command that makes it;
    /// a member of an organization sees no waitlist.
    #[gpui::test]
    fn no_clusters_gives_the_command_that_makes_one(cx: &mut TestAppContext) {
        let (modal, cx) = dialog(Vec::new(), cx);
        let listed: control_client::Envelope<control_client::ClusterList> =
            serde_json::from_value(serde_json::json!({
                "data": {"clusters": []},
                "meta": {"provenance": "service_db", "assurance": "observed", "stale": false,
                         "observed_at": "2026-11-05T00:00:00Z"},
            }))
            .unwrap();
        let plane = cx.new(|cx| {
            let mut plane = ControlPlane::new(studio_settings::OMNIGRAPH_CLOUD.into(), None, cx);
            plane.set_default_for_test(true, cx);
            plane.signed_in_for_test(
                vec![control_client::OrganizationSummary {
                    organization_id: "org_1".into(),
                    name: Some("Acme".into()),
                }],
                vec![("org_1".into(), graph_store::Listing::Listed(listed))],
                cx,
            );
            plane
        });
        modal.update(cx, |modal, cx| {
            modal.follow_planes(vec![plane.clone()], Vec::new(), cx)
        });
        let id = plane.entity_id();
        modal.update_in(cx, |modal, window, cx| {
            modal.move_to(Place::Organization(id, "org_1".into()), window, cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("no-clusters").is_some());
        // Its Copy is the block's last control, at its right end.
        let block = cx
            .debug_bounds("create-cluster")
            .expect("the command to create one");
        cx.simulate_click(
            gpui::point(block.right() - gpui::px(8.), block.top() + gpui::px(8.)),
            gpui::Modifiers::none(),
        );
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("omnigraph cluster create <NAME> --profile <PROFILE>".to_owned())
        );
        assert!(cx.debug_bounds("waitlist-sign-in").is_none());
        assert!(cx.debug_bounds("waitlist-no-organizations").is_none());

        // Get started, with that sign-in held, offers no waitlist either.
        modal.update_in(cx, |modal, window, cx| {
            modal.show_start(Start::Choices, window, cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("waitlist-get-started").is_none());
    }

    /// A failed read of the sign-in details calls the control plane by its name, not "the
    /// server".
    #[test]
    fn a_failed_sign_in_names_the_control_plane() {
        let why = "The server's sign-in details could not be read: the connection was refused.";
        assert_eq!(
            organizations::plane_words(why, true),
            "Omnigraph Cloud's sign-in details could not be read: the connection was refused."
        );
        assert_eq!(
            organizations::plane_words(
                "The server asks for tokens issued for x, which is not the server's own address.",
                false
            ),
            "The control plane asks for tokens issued for x, which is not the control plane's \
             own address."
        );
    }

    /// With Omnigraph Cloud off, choosing its row links to the setting instead of naming where it
    /// is, and no waitlist shows.
    #[gpui::test]
    fn cloud_off_links_to_its_setting_and_offers_no_waitlist(cx: &mut TestAppContext) {
        let (modal, cx) = dialog(Vec::new(), cx);
        // Another control plane Studio holds stays, and is not taken for Omnigraph Cloud.
        let elsewhere = cx.new(|cx| ControlPlane::new("https://control.test".into(), None, cx));
        modal.update(cx, |modal, cx| {
            modal.follow_planes(vec![elsewhere.clone()], Vec::new(), cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("waitlist-get-started").is_none());
        let dismissed = Rc::new(Cell::new(false));
        let heard = dismissed.clone();
        cx.update(|_, cx| {
            cx.subscribe(&modal, move |_, _: &DismissEvent, _| heard.set(true))
                .detach()
        });
        cx.dispatch_action(menu::Confirm);
        cx.run_until_parked();
        assert_eq!(
            modal.read_with(cx, |modal, _| (modal.error.clone(), modal.error_at)),
            (Some(CLOUD_OFF.into()), Said::CloudOff)
        );
        assert!(
            modal.read_with(cx, |modal, _| modal.plane_shown.is_none()),
            "the other plane is not opened in Cloud's place"
        );
        assert!(cx.debug_bounds("cloud-off").is_some());
        let open = cx
            .debug_bounds("open-cloud-settings")
            .expect("the link to the setting");
        cx.simulate_click(open.center(), gpui::Modifiers::none());
        assert!(dismissed.get(), "the dialog makes way for Settings");
        assert!(cx.opened_url().is_none(), "nothing opened in the browser");
    }

    /// Another control plane Studio holds is not Omnigraph Cloud: its pane offers no
    /// waitlist, signed out or in no organization.
    #[gpui::test]
    fn another_control_plane_offers_no_waitlist(cx: &mut TestAppContext) {
        let (modal, cx) = dialog(vec![server(&["knowledge"], cx)], cx);
        let plane = cx.new(|cx| ControlPlane::new("https://control.test".into(), None, cx));
        modal.update(cx, |modal, cx| {
            modal.follow_planes(vec![plane.clone()], Vec::new(), cx)
        });
        let id = plane.entity_id();
        modal.update_in(cx, |modal, window, cx| {
            modal.move_to(Place::Plane(id), window, cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("waitlist-sign-in").is_none());
        plane.update(cx, |plane, cx| {
            plane.signed_in_for_test(Vec::new(), Vec::new(), cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("waitlist-no-organizations").is_none());
    }

    /// Signed out of Omnigraph Cloud, its sidebar row has a second line with the waitlist, and
    /// the local recipe one under its steps; each opens its own page address.
    #[gpui::test]
    fn the_sidebar_and_the_recipe_offer_the_waitlist(cx: &mut TestAppContext) {
        let (modal, cx) = dialog(Vec::new(), cx);
        let plane = cloud_plane(cx);
        modal.update(cx, |modal, cx| {
            modal.follow_planes(vec![plane.clone()], Vec::new(), cx)
        });
        cx.run_until_parked();
        let note = cx
            .debug_bounds("waitlist-link-sidebar")
            .expect("the sidebar row's second line");
        cx.simulate_click(note.center(), gpui::Modifiers::none());
        assert_eq!(
            cx.opened_url().as_deref(),
            Some(crate::waitlist::url(crate::waitlist::Surface::Sidebar).as_str())
        );

        modal.update_in(cx, |modal, window, cx| {
            modal.show_start(Start::Local, window, cx)
        });
        cx.run_until_parked();
        let note = cx
            .debug_bounds("waitlist-link-local-recipe")
            .expect("the line under the recipe");
        cx.simulate_click(note.center(), gpui::Modifiers::none());
        assert_eq!(
            cx.opened_url().as_deref(),
            Some(crate::waitlist::url(crate::waitlist::Surface::LocalRecipe).as_str())
        );

        // Signed in to an organization: neither.
        plane.update(cx, |plane, cx| {
            plane.signed_in_for_test(
                vec![control_client::OrganizationSummary {
                    organization_id: "org_1".into(),
                    name: Some("Acme".into()),
                }],
                Vec::new(),
                cx,
            )
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("waitlist-local-recipe").is_none());
        assert!(cx.debug_bounds("waitlist-sidebar").is_none());
    }

    /// Omnigraph Cloud's setting at another address than Omnigraph Cloud's own: no place in the
    /// dialog offers the waitlist, and the words are the plane's own.
    #[gpui::test]
    fn another_cloud_address_offers_no_waitlist(cx: &mut TestAppContext) {
        let (modal, cx) = dialog(Vec::new(), cx);
        let plane = cx.new(|cx| {
            let mut plane = ControlPlane::new("http://127.0.0.1:8874".into(), None, cx);
            plane.set_default_for_test(true, cx);
            plane
        });
        modal.update(cx, |modal, cx| {
            modal.follow_planes(vec![plane.clone()], Vec::new(), cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("waitlist-get-started").is_none());
        assert!(cx.debug_bounds("waitlist-sidebar").is_none());
        cx.dispatch_action(menu::Confirm);
        cx.run_until_parked();
        assert!(cx.debug_bounds("waitlist-sign-in").is_none());
        modal.update_in(cx, |modal, window, cx| {
            modal.show_start(Start::Local, window, cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("waitlist-local-recipe").is_none());
    }
}
