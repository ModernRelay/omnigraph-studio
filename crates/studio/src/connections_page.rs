//! Settings › Connections (spec 068): every source of graphs Studio holds, in one list on the
//! page: a server or a control plane's cluster, where it came from, whether it can be read and
//! what it needs, the graphs it serves, and the actions that apply to it, each beside the thing
//! it acts on.
//!
//! Nothing here is stored. The list is derived at every draw from the connection registry (the one
//! source of truth for servers, control planes and their clusters), so a source that appears,
//! signs in or fails shows at once and one that goes leaves. The actions are the underlying
//! flows, not copies of them: the registry's lookup and token store, a connection's retry and
//! sign-in ([`open_failure::run_connection_offer`]), a control plane's sign-in
//! ([`crate::cloud_settings::account`]) and the graph list's own open action.
//!
//! The graph picker links here and keeps no manager of its own.

use std::collections::HashSet;

use command_palette::{graph_prefs, organizations, place_of_connection, place_words, waitlist};
use control_client::ClusterView;
use editor::{Editor, EditorEvent};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, EntityId, Focusable as _, SharedString,
    Subscription, Task, Window,
};
use graph_store::graph_list::{self, Address, At, Origin};
use graph_store::sign_in::SignIn;
use graph_store::{
    ClusterIdentity, Connection, ConnectionRegistry, ConnectionState, ControlPlane, Found,
    GraphListing, Listing, Organizations, ServerSource,
};
use studio_actions::workspace::OpenListedGraph;
use studio_ui::ds::{self, Dotted as _, Tipped as _, space};
use studio_workspace::open_failure::{self, Offer, OpenFailure};
use ui::prelude::*;

/// `note` without the standing it opens with: the row's dot already says "Not signed in", so its
/// note goes on from there.
pub(crate) fn without_standing(note: &str, standing: &str) -> String {
    match note
        .strip_prefix(standing)
        .and_then(|rest| rest.strip_prefix(". "))
    {
        Some(rest) if !standing.is_empty() => rest.to_owned(),
        _ => note.to_owned(),
    }
}

/// A row's text and controls start where its title does: past the icon's slot and the gap after it.
const INDENT: f32 = ds::size::ROW_ICON + space::MD;

/// Sources beyond which a filter is offered: a short list needs none.
const FILTER_FROM: usize = 8;

/// Whether `haystack` holds every word of `query`, ignoring case: the filter's one rule. An
/// empty query holds everything.
pub(crate) fn matches_filter(query: &str, haystack: &str) -> bool {
    let haystack = haystack.to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| haystack.contains(word))
}

/// The most graph chips a source shows before "Show all": every list is bounded (constitution IX).
const GRAPHS_SHOWN: usize = 8;

/// How a source stands, in a few words and a tone: the dot's colour and the words beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Standing {
    pub label: String,
    pub tone: Tone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    /// Answers, and has what it needs.
    Good,
    /// Under way: connecting, signing in.
    Waiting,
    /// Needs the person: a token, a sign-in, access.
    Attention,
    /// Does not answer, or what it answers cannot be read.
    Bad,
    /// Nothing asked of it yet.
    Quiet,
}

impl Tone {
    fn color(self) -> Color {
        match self {
            Tone::Good => Color::Success,
            Tone::Waiting => Color::Info,
            Tone::Attention => Color::Warning,
            Tone::Bad => Color::Error,
            Tone::Quiet => Color::Muted,
        }
    }
}

/// How a connection stands: what it needs of the person ([`open_failure::connection_failure`],
/// the decision the graph's page and the picker's marks make), else where its health check is.
pub(crate) fn connection_standing(
    connection: &Connection,
    failure: Option<&OpenFailure>,
) -> Standing {
    let (label, tone) = match (failure, &connection.state) {
        (Some(OpenFailure::Unreachable { .. }), _) => (connection.label(), Tone::Bad),
        (Some(OpenFailure::Unreadable), _) => (connection.label(), Tone::Bad),
        (Some(_), _) => (connection.label(), Tone::Attention),
        (None, ConnectionState::Ready) => ("Connected".to_owned(), Tone::Good),
        (None, ConnectionState::Connecting) => ("Connecting…".to_owned(), Tone::Waiting),
        (None, ConnectionState::Idle) => ("Not connected".to_owned(), Tone::Quiet),
        (None, _) => (connection.label(), Tone::Attention),
    };
    Standing { label, tone }
}

/// How a control plane stands, from its sign-in alone.
pub(crate) fn plane_standing(plane: &ControlPlane) -> Standing {
    let (label, tone) = match plane.sign_in_state() {
        SignIn::SignedIn { .. } => ("Signed in".to_owned(), Tone::Good),
        SignIn::Waiting { .. } | SignIn::Finishing { .. } | SignIn::Reading => {
            ("Signing in…".to_owned(), Tone::Waiting)
        }
        SignIn::Unavailable(_) => ("Sign-in unavailable".to_owned(), Tone::Attention),
        SignIn::Offered { .. } | SignIn::NotOffered => ("Not signed in".to_owned(), Tone::Quiet),
    };
    Standing { label, tone }
}

/// Where a server came from, as the person knows it: the environment variable of Studio's own
/// development server, a target of the operator file, a cluster of a control plane, a link, or
/// an address typed; with "This computer" first where its address is one.
pub(crate) fn origin_words(
    source: ServerSource,
    origin: &Origin,
    url: &str,
    plane: Option<&str>,
) -> String {
    let from = match (source, origin) {
        (ServerSource::Environment, _) => "Environment · OMNIGRAPH_STUDIO_SERVER".to_owned(),
        (_, Origin::Config { key, .. }) => format!("Config file · target {key}"),
        (_, Origin::ControlPlane) => format!("Cluster of {}", plane.unwrap_or("a control plane")),
        (_, Origin::Link) => "Opened from a link".to_owned(),
        (_, Origin::Manual) => "Added by address".to_owned(),
    };
    if graph_client::is_loopback(url) && source != ServerSource::ControlPlane {
        format!("This computer · {from}")
    } else {
        from
    }
}

/// What a server says of its graphs, for the line under its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Served {
    /// Not read yet.
    Unknown,
    /// The graphs it serves to this credential, and the ones Studio knows of.
    Graphs(Vec<String>),
    /// It lists none to this credential: a graph is opened by its ID.
    ListsNone(Vec<String>),
    /// Reading them failed.
    Failed(String),
}

pub(crate) fn served(connection: &Connection) -> Served {
    if connection.listing_denied() {
        return Served::ListsNone(connection.graph_ids());
    }
    match &connection.graphs {
        GraphListing::Failed(why) => Served::Failed(why.clone()),
        GraphListing::Unknown if connection.graph_ids().is_empty() => Served::Unknown,
        _ => Served::Graphs(connection.graph_ids()),
    }
}

/// The page's state: its fields, what each action last said and which lists are open. The
/// sources are not here; they are read from the registry at every draw.
pub(crate) struct ConnectionsPage {
    /// The address to look up.
    address: Entity<Editor>,
    /// Narrows the sources shown by name, address, origin, organization or cluster. It only
    /// changes what is drawn: no source, connection or setting changes with it.
    filter: Entity<Editor>,
    /// A token, or a graph's ID, being typed for a source, by the source's key and what for.
    fields: Vec<(String, Entity<Editor>)>,
    /// A lookup under way.
    probing: Option<Task<()>>,
    /// What the last lookup said, and whether it went wrong.
    said: Option<(SharedString, bool)>,
    /// What the last action of a source said ("Copied.", why a token was not kept), by key.
    notes: Vec<(String, SharedString, bool)>,
    /// The sources whose whole list of graphs shows.
    all_graphs: HashSet<String>,
    /// Entities followed already, so each is followed once.
    followed: HashSet<EntityId>,
    /// The control plane whose row asks first, by its key: what a link asked for.
    asking: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl ConnectionsPage {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let address = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Server or control plane address…", window, cx);
            editor
        });
        let filter = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Filter sources by name, address or origin…", window, cx);
            editor
        });
        let subscription = cx.subscribe(&filter, |_, _, event: &EditorEvent, cx| {
            if let EditorEvent::BufferEdited = event {
                cx.notify();
            }
        });
        let mut this = Self {
            address,
            filter,
            fields: Vec::new(),
            probing: None,
            said: None,
            notes: Vec::new(),
            all_graphs: HashSet::new(),
            followed: HashSet::new(),
            asking: None,
            _subscriptions: vec![subscription],
        };
        if let Some(registry) = ConnectionRegistry::try_global(cx) {
            this._subscriptions
                .push(cx.observe(&registry, |this, _, cx| this.follow(cx)));
            this.follow(cx);
        }
        this
    }

    /// Follows every connection and control plane the registry holds, so a state change draws
    /// again, and asks what has not been asked: a server that was never tried is connected, and a
    /// signed-in control plane whose organizations were never read reads them. Each once.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(registry) = ConnectionRegistry::try_global(cx) else {
            return;
        };
        let (connections, planes) = {
            let registry = registry.read(cx);
            (
                registry.connections.clone(),
                registry.control_planes.clone(),
            )
        };
        for connection in connections {
            if self.followed.insert(connection.entity_id()) {
                self._subscriptions
                    .push(cx.observe(&connection, |_, _, cx| cx.notify()));
                if connection.read(cx).server.source != ServerSource::ControlPlane {
                    connection.update(cx, |c, cx| c.connect_if_idle(cx));
                }
            }
        }
        for plane in planes {
            if self.followed.insert(plane.entity_id()) {
                self._subscriptions
                    .push(cx.observe(&plane, |this, plane, cx| {
                        this.read_organizations(&plane, cx);
                        cx.notify()
                    }));
            }
            self.read_organizations(&plane, cx);
        }
        cx.notify();
    }

    /// A control plane signed in to, whose organizations nobody has read, reads them: once.
    fn read_organizations(&mut self, plane: &Entity<ControlPlane>, cx: &mut Context<Self>) {
        let unread = {
            let plane = plane.read(cx);
            signed_in(plane) && plane.organizations().is_none()
        };
        if unread {
            plane.update(cx, |plane, cx| plane.read_clusters(cx));
        }
    }

    /// Shows the page asking for what a link asked for, or for an address typed elsewhere: the
    /// address is put in the field, ready to look up, and the keyboard is in it.
    pub(crate) fn show(
        &mut self,
        address: Option<String>,
        plane: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.asking = plane;
        if let Some(address) = address {
            self.address
                .update(cx, |editor, cx| editor.set_text(address, window, cx));
        }
        window.focus(&self.address.focus_handle(cx), cx);
        cx.notify();
    }

    /// What is typed in the address field.
    #[cfg(test)]
    pub(crate) fn address_text(&self, cx: &App) -> String {
        self.address.read(cx).text(cx)
    }

    /// The address field's focus.
    #[cfg(test)]
    pub(crate) fn address_focus(&self, cx: &App) -> gpui::FocusHandle {
        self.address.focus_handle(cx)
    }

    /// The field for `what` of the source at `key`, made when first drawn: a token is masked.
    fn field(
        &mut self,
        key: &str,
        what: &str,
        placeholder: &str,
        masked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Editor> {
        let id = format!("{key}/{what}");
        if let Some((_, field)) = self.fields.iter().find(|(held, _)| *held == id) {
            return field.clone();
        }
        let field = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text(placeholder, window, cx);
            editor.set_masked(masked, cx);
            editor
        });
        self.fields.push((id, field.clone()));
        field
    }

    fn say(
        &mut self,
        key: &str,
        words: impl Into<SharedString>,
        error: bool,
        cx: &mut Context<Self>,
    ) {
        self.notes.retain(|(held, ..)| held != key);
        self.notes.push((key.to_owned(), words.into(), error));
        cx.notify();
    }

    fn said_of(&self, key: &str) -> Option<(SharedString, bool)> {
        self.notes
            .iter()
            .find(|(held, ..)| held == key)
            .map(|(_, words, error)| (words.clone(), *error))
    }

    /// Looks at what answers at the address typed: a server's graphs then join the list, a
    /// control plane asks for a sign-in. Nothing is saved but what answers.
    fn look_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.address.read(cx).text(cx);
        let text = text.trim().to_owned();
        if self.probing.is_some() {
            return;
        }
        if text.is_empty() {
            self.said = Some(("Enter an address.".into(), true));
            cx.notify();
            return;
        }
        let registry = ConnectionRegistry::global(cx);
        let probing = registry.read(cx).probe_address(&text, cx);
        self.said = Some((format!("Looking at {text}…").into(), false));
        self.probing = Some(cx.spawn_in(window, async move |this, cx| {
            let found = probing.await;
            this.update_in(cx, |this, window, cx| {
                let registry = ConnectionRegistry::global(cx);
                let said = match found {
                    Ok(Found::Server(url)) => {
                        let connection =
                            registry.update(cx, |registry, cx| registry.add_server(&url, cx));
                        if let Some(connection) = connection {
                            connection.update(cx, |c, cx| c.connect_if_idle(cx));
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
                        registry.update(cx, |registry, cx| registry.add_control_plane(&route, cx));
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
                this.probing = None;
                if !said.1 {
                    this.address
                        .update(cx, |editor, cx| editor.set_text("", window, cx));
                }
                this.said = Some((said.0.into(), said.1));
                this.follow(cx);
            })
            .ok();
        }));
        cx.notify();
    }

    /// Keeps the token typed for `connection`, in Studio's keychain, and connects with it
    /// (spec 053, Credentials): the one token store.
    fn keep_token(
        &mut self,
        key: &str,
        connection: &Entity<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = self.field(key, "token", "Token", true, window, cx);
        let token = field.read(cx).text(cx);
        if token.trim().is_empty() {
            self.say(key, "Enter the token.", true, cx);
            return;
        }
        field.update(cx, |editor, cx| editor.set_text("", window, cx));
        self.notes.retain(|(held, ..)| held != key);
        let kept = ConnectionRegistry::global(cx).update(cx, |registry, cx| {
            registry.keep_token(connection, token, cx)
        });
        let key = key.to_owned();
        cx.spawn(async move |this, cx| {
            if let Err(error) = kept.await {
                this.update(cx, |this, cx| this.say(&key, error, true, cx))
                    .ok();
            }
        })
        .detach();
        cx.notify();
    }

    /// Opens the graph with the ID typed for a server that lists none to this credential. The
    /// graph is only tried: it joins the list once a window has read its schema, so a mistyped
    /// ID saves nothing (spec 059).
    fn open_by_id(
        &mut self,
        key: &str,
        connection: &Entity<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = self.field(key, "id", "Graph ID", false, window, cx);
        let id = field.read(cx).text(cx);
        let id = id.trim();
        if id.is_empty() || id.contains(char::is_whitespace) {
            self.say(key, "Enter the graph's ID.", true, cx);
            return;
        }
        let address = ConnectionRegistry::global(cx)
            .update(cx, |registry, cx| registry.try_graph(connection, id, cx));
        field.update(cx, |editor, cx| editor.set_text("", window, cx));
        self.notes.retain(|(held, ..)| held != key);
        window.dispatch_action(
            Box::new(OpenListedGraph {
                key: address.key(),
                new_window: false,
            }),
            cx,
        );
    }

    /// Opens `graph` of `connection`: added to the list as opening it adds it, then opened.
    fn open_graph(
        &mut self,
        connection: &Entity<Connection>,
        graph: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let address = ConnectionRegistry::global(cx)
            .update(cx, |registry, cx| registry.add_graph(connection, graph, cx));
        window.dispatch_action(
            Box::new(OpenListedGraph {
                key: address.key(),
                new_window: false,
            }),
            cx,
        );
    }

    /// A field of text, ↵ in it runs `confirm`, and its buttons beside it.
    fn field_row(
        &self,
        selector: String,
        field: Entity<Editor>,
        buttons: impl IntoIterator<Item = ds::Button>,
        confirm: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        ds::field_row(
            ds::field_frame(false, cx)
                .key_context("SettingsField")
                .on_action(
                    cx.listener(move |this, _: &menu::Confirm, window, cx| {
                        confirm(this, window, cx)
                    }),
                )
                .child(ds::field_input(field)),
            buttons,
        )
        .debug_selector(move || selector.clone())
        .into_any_element()
    }
}

/// A button of a source's row, found by `id` where a test looks for it.
fn tagged(id: String, button: ds::Button) -> AnyElement {
    div()
        .debug_selector(move || id.clone())
        .child(button)
        .into_any_element()
}

/// Whether the plane holds a sign-in, or is signed in.
fn signed_in(plane: &ControlPlane) -> bool {
    plane.holds_sign_in() || matches!(plane.sign_in_state(), SignIn::SignedIn { .. })
}

/// What a source draws: its words, and the parts under them.
struct Block {
    id: String,
    icon: IconName,
    title: String,
    origin: String,
    standing: Option<Standing>,
    /// Lines of what to know.
    notes: Vec<AnyElement>,
    /// What the source serves.
    graphs: Option<AnyElement>,
    /// Fields that fix it: a token, a graph's ID.
    fields: Vec<AnyElement>,
    /// Buttons and the controls that act on the source.
    actions: Vec<AnyElement>,
    /// Sources inside it: a control plane's clusters, each with the words the filter reads.
    inside: Vec<(String, AnyElement)>,
    /// The words the filter reads: name, origin, address.
    haystack: String,
    /// Whether a link asked for this one.
    asked: bool,
}

impl Block {
    fn new(id: impl Into<String>, icon: IconName, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            icon,
            title: title.into(),
            origin: String::new(),
            standing: None,
            notes: Vec::new(),
            graphs: None,
            fields: Vec::new(),
            actions: Vec::new(),
            inside: Vec::new(),
            haystack: String::new(),
            asked: false,
        }
    }

    /// Drawn as a row of a card, or inside its control plane's row.
    fn draw(self, cx: &App) -> AnyElement {
        let selector = format!("source-{}", self.id);
        let standing = self.standing.map(|standing| {
            h_flex()
                .flex_none()
                .gap(px(space::SM))
                .items_center()
                .child(ds::dot(standing.tone.color()))
                .child(ds::text::meta(standing.label).single_line())
        });
        v_flex()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .w_full()
            .min_w_0()
            .gap(px(space::SM))
            .py(px(space::LG))
            .when(self.asked, |row| {
                row.rounded(px(ds::radii(cx).sm))
                    .bg(ds::surface::highlight(cx))
            })
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .items_start()
                    .gap_x(px(space::MD))
                    .gap_y(px(space::XS))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(ds::size::SETTING_LABEL))
                            .gap(px(space::XXS))
                            .child(
                                h_flex()
                                    .gap(px(space::MD))
                                    .items_center()
                                    .child(ds::icon_slot(ds::icon::lead(self.icon)))
                                    .child(
                                        div().flex_1().min_w_0().child(ds::text::body(self.title)),
                                    ),
                            )
                            .when(!self.origin.is_empty(), |col| {
                                col.child(div().pl(px(INDENT)).child(ds::text::muted(self.origin)))
                            }),
                    )
                    .children(standing),
            )
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap(px(space::SM))
                    .pl(px(INDENT))
                    .children(self.notes)
                    .children(self.graphs)
                    .children(self.fields)
                    .when(!self.actions.is_empty(), |col| {
                        col.child(
                            h_flex()
                                .flex_wrap()
                                .gap(px(space::SM))
                                .children(self.actions),
                        )
                    }),
            )
            .when(!self.inside.is_empty(), |row| {
                let last = self.inside.len();
                row.child(
                    v_flex().w_full().min_w_0().pl(px(INDENT)).children(
                        self.inside
                            .into_iter()
                            .enumerate()
                            .map(|(index, (_, inside))| {
                                let inside = v_flex().w_full().child(inside);
                                if index + 1 < last {
                                    inside.border_b_1().dotted(cx).into_any_element()
                                } else {
                                    inside.into_any_element()
                                }
                            }),
                    ),
                )
            })
            .into_any_element()
    }
}

impl Render for ConnectionsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(registry) = ConnectionRegistry::try_global(cx) else {
            return div().into_any_element();
        };
        let mut blocks: Vec<AnyElement> = Vec::new();
        let (connections, planes) = {
            let registry = registry.read(cx);
            (
                registry.connections.clone(),
                registry.control_planes.clone(),
            )
        };
        // Cluster connections a control plane's list names are drawn inside its row; the rest are
        // servers in their own right.
        let mut inside_a_plane: HashSet<EntityId> = HashSet::new();
        let mut total = 0;
        for plane in &planes {
            let (block, held) = self.plane_block(plane, &mut inside_a_plane, window, cx);
            total += held;
            blocks.extend(block);
        }
        let mut servers: Vec<(String, Entity<Connection>)> = connections
            .iter()
            .filter(|connection| !inside_a_plane.contains(&connection.entity_id()))
            .map(|connection| {
                (
                    connection.read(cx).server.name.to_lowercase(),
                    connection.clone(),
                )
            })
            .collect();
        servers.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, connection) in servers {
            total += 1;
            blocks.extend(self.server_block(&connection, window, cx));
        }
        let count = blocks.len();
        let query = self.filter.read(cx).text(cx);
        let filtering = !query.trim().is_empty();
        let list = if blocks.is_empty() && filtering {
            ds::card(cx)
                .px(px(space::XL))
                .py(px(space::LG))
                .child(ds::text::muted(format!(
                    "No source matches “{}”.",
                    query.trim()
                )))
                .into_any_element()
        } else if blocks.is_empty() {
            ds::card(cx)
                .px(px(space::XL))
                .py(px(space::LG))
                .child(ds::text::muted(
                    "No sources yet. Add a server or a control plane by its address above, or \
                     make a graph on this computer below.",
                ))
                .into_any_element()
        } else {
            ds::card(cx)
                .px(px(space::XL))
                .children(blocks.into_iter().enumerate().map(|(index, block)| {
                    let block = v_flex().w_full().child(block);
                    if index + 1 < count {
                        block.border_b_1().dotted(cx).into_any_element()
                    } else {
                        block.into_any_element()
                    }
                }))
                .into_any_element()
        };
        let said = self.said.clone().map(|(words, error)| {
            if error {
                ds::text::error(words)
            } else {
                ds::text::meta(words)
            }
        });
        let address_row = self.field_row(
            "look-up-address".into(),
            self.address.clone(),
            [ds::button("look-up-address", "Look up")
                .style(ButtonStyle::Filled)
                .on_click(cx.listener(|this, _, window, cx| this.look_up(window, cx)))],
            |this, window, cx| this.look_up(window, cx),
            cx,
        );
        v_flex()
            .w_full()
            .gap(px(space::BETWEEN))
            .child(
                v_flex()
                    .gap(px(space::SM))
                    .child(ds::text::body("Add a source"))
                    .child(ds::text::muted(
                        "A server or a control plane, by its address. Studio looks at what \
                         answers there and keeps nothing else.",
                    ))
                    .child(
                        div()
                            .debug_selector(|| "connections-address".into())
                            .child(address_row),
                    )
                    .children(said),
            )
            .child(
                v_flex()
                    .gap(px(space::SM))
                    .child(ds::text::body("Sources"))
                    .when(total > FILTER_FROM || filtering, |col| {
                        col.child(self.filter_row(total, filtering, cx))
                    })
                    .child(list),
            )
            .child(
                v_flex()
                    .gap(px(space::SM))
                    .child(ds::text::body("On this computer"))
                    .child(ds::text::muted(
                        "Paste this into your coding agent. It installs Omnigraph, makes a graph \
                         on this computer and opens it here.",
                    ))
                    .child(
                        div()
                            .debug_selector(|| "local-prompt".into())
                            .child(ds::prompt_field(
                                "local-prompt",
                                command_palette::first_run::PROMPT,
                                cx,
                            )),
                    ),
            )
            .into_any_element()
    }
}

impl ConnectionsPage {
    /// The filter for a long list of sources: its own field, apart from the address to look up,
    /// with how many sources it leaves in view, and Clear (Esc in the field does the same).
    fn filter_row(&self, total: usize, filtering: bool, cx: &mut Context<Self>) -> AnyElement {
        let field = ds::search_field(self.filter.clone(), cx)
            .min_w(px(ds::size::SEARCH_MIN))
            .key_context("SettingsField")
            .on_action(
                cx.listener(|this, _: &menu::Cancel, window, cx| this.clear_filter(window, cx)),
            );
        // The field and its button are one row, as every field with a button beside it is.
        let clear = filtering.then(|| {
            ds::button("clear-source-filter", "Clear")
                .style(ButtonStyle::Outlined)
                .tip(ds::tooltip("Show every source again · Esc"))
                .on_click(cx.listener(|this, _, window, cx| this.clear_filter(window, cx)))
        });
        v_flex()
            .gap(px(space::XS))
            .child(div().debug_selector(|| "source-filter".into()).child(
                ds::field_row(field, clear).debug_selector(move || {
                    if filtering {
                        "source-filter-active".into()
                    } else {
                        "source-filter-idle".into()
                    }
                }),
            ))
            .child(ds::text::meta(format!("{total} sources")))
            .into_any_element()
    }

    fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |filter, cx| filter.set_text("", window, cx));
    }

    /// The row for a control plane: its sign-in, and when signed in its organizations' clusters.
    fn plane_block(
        &mut self,
        plane: &Entity<ControlPlane>,
        inside_a_plane: &mut HashSet<EntityId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, usize) {
        let (key, name, route, standing, signed) = {
            let p = plane.read(cx);
            (
                p.key(),
                p.name(),
                p.route.clone(),
                plane_standing(p),
                signed_in(p),
            )
        };
        let mut block = Block::new(format!("plane-{key}"), IconName::UserCheck, name.clone());
        block.origin = format!("Control plane · {}", organizations::oauth_host(&route));
        block.standing = Some(standing);
        block.asked = self.asking.as_deref() == Some(key.as_str());
        let (account, control) = crate::cloud_settings::account(plane, cx);
        let standing_label = block
            .standing
            .as_ref()
            .map(|standing| standing.label.clone())
            .unwrap_or_default();
        block
            .notes
            .push(ds::text::meta(without_standing(&account, &standing_label)).into_any_element());
        block.actions.push(control);
        block.haystack = format!("{} {}", block.title, block.origin);
        if signed {
            self.plane_clusters(plane, &mut block, inside_a_plane, window, cx);
        }
        let total = 1 + block.inside.len();
        // A control plane that matches shows all its clusters; one that does not shows the
        // clusters that do, under it, so a match keeps its parent and nothing is hidden by
        // accident.
        let query = self.filter.read(cx).text(cx);
        if !matches_filter(&query, &block.haystack) {
            block
                .inside
                .retain(|(held, _)| matches_filter(&query, held));
            if block.inside.is_empty() {
                return (None, total);
            }
        }
        (Some(block.draw(cx)), total)
    }

    /// A signed-in control plane's organizations and their clusters, inside its row.
    fn plane_clusters(
        &mut self,
        plane: &Entity<ControlPlane>,
        block: &mut Block,
        inside_a_plane: &mut HashSet<EntityId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let registry = ConnectionRegistry::global(cx);
        let managed = registry.read(cx).operator().managed();
        let (plane_name, route, organizations_read) = {
            let p = plane.read(cx);
            (p.name(), p.route.clone(), p.organizations().cloned())
        };
        let note = |words: String| ds::text::meta(words).into_any_element();
        let organizations_read = match organizations_read {
            Some(Organizations::Listed(organizations)) => organizations,
            Some(Organizations::Failed(error)) => {
                block.notes.push(
                    ds::text::error(organizations::failure(&error, &plane_name)).into_any_element(),
                );
                return;
            }
            _ => {
                block.notes.push(note("Reading its organizations…".into()));
                return;
            }
        };
        if organizations_read.is_empty() {
            let (account, waitlist_offered) = {
                let p = plane.read(cx);
                (
                    p.account_name().unwrap_or_else(|| "this account".into()),
                    waitlist::offered(p),
                )
            };
            block.notes.push(note(organizations::no_organizations(
                plane.read(cx),
                &account,
            )));
            if waitlist_offered {
                block.actions.push(
                    div()
                        .debug_selector(|| "waitlist-connections".into())
                        .child(waitlist::link(
                            "connections-waitlist",
                            waitlist::Surface::NoOrganizations,
                            false,
                        ))
                        .into_any_element(),
                );
            }
            return;
        }
        for organization in organizations_read {
            let id = organization.organization_id.clone();
            let organization_name = plane.read(cx).organization_name(&id);
            let listing = plane.read(cx).listing(&id).cloned();
            let listed = match listing {
                Some(Listing::Listed(listed)) => listed,
                Some(Listing::Failed(error)) => {
                    block.notes.push(
                        ds::text::error(organizations::failure(&error, &organization_name))
                            .into_any_element(),
                    );
                    continue;
                }
                _ => {
                    block
                        .notes
                        .push(note(format!("Reading {organization_name}'s clusters…")));
                    continue;
                }
            };
            let purged = listed
                .data
                .clusters
                .iter()
                .filter(|cluster| organizations::is_purged(cluster))
                .count();
            let clusters: Vec<ClusterView> = listed
                .data
                .clusters
                .iter()
                .filter(|cluster| !organizations::is_purged(cluster))
                .cloned()
                .collect();
            if clusters.is_empty() {
                let mut empty = Block::new(
                    format!("org-{route}-{id}"),
                    IconName::Server,
                    organization_name.clone(),
                );
                empty.origin = "No clusters yet".into();
                empty
                    .notes
                    .push(note(organizations::NO_CLUSTERS.to_owned()));
                empty.fields.push(
                    ds::command_field("create-cluster", organizations::create_command(), cx)
                        .into_any_element(),
                );
                let words = format!("{organization_name} no clusters");
                block.inside.push((words, empty.draw(cx)));
            }
            for cluster in clusters {
                let shown = organizations::cluster_row(&cluster, &managed, &route, &id);
                let identity = ClusterIdentity {
                    route: route.clone(),
                    organization: id.clone(),
                    cluster_id: cluster.cluster_id.clone(),
                    incarnation: cluster.incarnation.clone(),
                };
                let connection = At::cluster(&identity).and_then(|at| {
                    registry
                        .read(cx)
                        .connections
                        .iter()
                        .find(|connection| connection.read(cx).server.at() == at)
                        .cloned()
                });
                if let Some(connection) = &connection {
                    inside_a_plane.insert(connection.entity_id());
                }
                let key = format!("cluster:{route}/{id}/{}", cluster.cluster_id);
                let mut inner = Block::new(key.clone(), IconName::Server, cluster.name.clone());
                inner.origin = format!("{organization_name} · {}", shown.meta);
                match &connection {
                    Some(connection) => {
                        self.connection_parts(&key, connection, &mut inner, window, cx)
                    }
                    None if cluster.data_endpoint.is_some() => {
                        inner.standing = Some(Standing {
                            label: "Not connected".into(),
                            tone: Tone::Quiet,
                        });
                        let (plane, cluster_for) = (plane.clone(), cluster.clone());
                        let org = id.clone();
                        inner.actions.push(tagged(
                            format!("show-{key}"),
                            ds::button(SharedString::from(format!("show-{key}")), "Show graphs")
                                .style(ButtonStyle::Outlined)
                                .tip(ds::tooltip("Connect to the cluster and list its graphs"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let connection = ConnectionRegistry::global(cx).update(
                                        cx,
                                        |registry, cx| {
                                            registry.open_cluster(&plane, &org, &cluster_for, cx)
                                        },
                                    );
                                    if let Some(connection) = connection {
                                        connection.update(cx, |c, cx| c.connect_if_idle(cx));
                                    }
                                    this.follow(cx);
                                })),
                        ));
                    }
                    None => {
                        inner.standing = Some(Standing {
                            label: "No data endpoint".into(),
                            tone: Tone::Quiet,
                        });
                        inner.notes.push(note(
                            "This cluster has no data endpoint yet, so it has no graphs to \
                             open."
                                .into(),
                        ));
                    }
                }
                for (index, (label, value)) in [
                    ("Copy MCP link", cluster.mcp_url.clone()),
                    ("Copy endpoint", cluster.data_endpoint.clone()),
                    ("Copy cluster ID", Some(cluster.cluster_id.clone())),
                ]
                .into_iter()
                .enumerate()
                {
                    let Some(value) = value else { continue };
                    let note_key = key.clone();
                    inner.actions.push(tagged(
                        format!("copy-{index}-{key}"),
                        ds::button(SharedString::from(format!("copy-{index}-{key}")), label)
                            .style(ButtonStyle::Subtle)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                                this.say(&note_key, "Copied.", false, cx);
                            })),
                    ));
                }
                let words = format!(
                    "{} {} {} {} {}",
                    cluster.name,
                    inner.origin,
                    cluster.data_endpoint.as_deref().unwrap_or_default(),
                    cluster.cluster_id,
                    plane_name
                );
                block.inside.push((words, inner.draw(cx)));
            }
            if purged > 0 {
                block.notes.push(note(organizations::purged_note(purged)));
            }
        }
    }

    /// The row for a server.
    fn server_block(
        &mut self,
        connection: &Entity<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let registry = ConnectionRegistry::global(cx);
        let (name, url, source, origin, plane) = {
            let registry = registry.read(cx);
            let c = connection.read(cx);
            let origin = registry.origin_for(connection, cx);
            let plane = c.server.cluster.as_ref().map(|cluster| {
                registry
                    .plane_at(&cluster.route, cx)
                    .map(|plane| plane.read(cx).name())
                    .unwrap_or_else(|| {
                        graph_store::control_plane::plane_name(&cluster.route, false)
                    })
            });
            (
                c.server.name.clone(),
                c.server.url.clone(),
                c.server.source,
                origin,
                plane,
            )
        };
        let key = format!("server:{url}");
        let mut block = Block::new(key.clone(), IconName::Server, name.clone());
        block.origin = format!(
            "{} · {}",
            origin_words(source, &origin, &url, plane.as_deref()),
            graph_list::server_name(&url)
        );
        block.haystack = format!("{} {} {url}", block.title, block.origin);
        if !matches_filter(&self.filter.read(cx).text(cx), &block.haystack) {
            return None;
        }
        self.connection_parts(&key, connection, &mut block, window, cx);
        Some(block.draw(cx))
    }

    /// What a connection adds to its row: its standing, what it needs and the fix for it, the
    /// graphs it serves, and its actions. A server's and a cluster's alike.
    fn connection_parts(
        &mut self,
        key: &str,
        connection: &Entity<Connection>,
        block: &mut Block,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let registry = ConnectionRegistry::global(cx);
        let (failure, standing, place, graphs, url, denied, explains) = {
            let c = connection.read(cx);
            let failure = open_failure::connection_failure(c, cx);
            (
                failure.clone(),
                connection_standing(c, failure.as_ref()),
                place_of_connection(c, registry.read(cx), cx),
                served(c),
                c.server.url.clone(),
                c.listing_denied(),
                c.state.explain(),
            )
        };
        block.standing = Some(standing);
        let ready = connection.read(cx).state == ConnectionState::Ready;
        let place_name = place_words(&place);
        if let Some(failure) = &failure {
            let page = open_failure::page(failure, &place_name, &place);
            block
                .notes
                .push(ds::text::meta(page.text.clone()).into_any_element());
            for (index, offer) in page.offers.iter().enumerate() {
                match offer {
                    Offer::OpenGraph | Offer::OpenListed(_) => {}
                    Offer::Token { .. } => {
                        let field = self.field(key, "token", "Token", true, window, cx);
                        let (note_key, target) = (key.to_owned(), connection.clone());
                        let (note_key_enter, target_enter) = (note_key.clone(), target.clone());
                        block.fields.push(
                            self.field_row(
                                format!("connect-{key}"),
                                field,
                                [ds::button(
                                    SharedString::from(format!("connect-btn-{key}")),
                                    "Connect",
                                )
                                .style(ButtonStyle::Filled)
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.keep_token(&note_key, &target, window, cx)
                                    },
                                ))],
                                move |this, window, cx| {
                                    this.keep_token(&note_key_enter, &target_enter, window, cx)
                                },
                                cx,
                            ),
                        );
                    }
                    Offer::CopyAccessRequest => {
                        if let Some((holder, principal)) = failure.access_holder() {
                            let request = open_failure::access_request(
                                &place_name,
                                &place,
                                holder,
                                principal,
                            );
                            let note_key = key.to_owned();
                            block.actions.push(tagged(
                                format!("access-{key}"),
                                ds::button(
                                    SharedString::from(format!("access-{key}")),
                                    "Copy access request",
                                )
                                .style(ButtonStyle::Outlined)
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            request.clone(),
                                        ));
                                        this.say(
                                            &note_key,
                                            "Copied the access request.",
                                            false,
                                            cx,
                                        );
                                    },
                                )),
                            ));
                        }
                    }
                    Offer::TryAgain => {
                        let target = connection.clone();
                        block.actions.push(tagged(
                            format!("retry-{key}"),
                            ds::button(SharedString::from(format!("retry-{key}")), "Try again")
                                .style(ButtonStyle::Filled)
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    target.update(cx, |c, cx| c.connect(cx))
                                })),
                        ));
                    }
                    other => {
                        let (label, style) = open_failure::label_of(other);
                        let (offer, target) = (other.clone(), connection.clone());
                        block.actions.push(tagged(
                            format!("offer-{index}-{key}"),
                            ds::button(SharedString::from(format!("offer-{index}-{key}")), label)
                                .style(style)
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    open_failure::run_connection_offer(&offer, &target, cx);
                                })),
                        ));
                    }
                }
            }
        } else if let Some(explains) = explains {
            block
                .notes
                .push(ds::text::meta(explains).into_any_element());
        }
        // What the server serves.
        let ids = match &graphs {
            Served::Graphs(ids) | Served::ListsNone(ids) => ids.clone(),
            _ => Vec::new(),
        };
        block.graphs = Some(self.graphs_line(key, connection, &graphs, &ids, ready, cx));
        if denied {
            let field = self.field(key, "id", "Graph ID", false, window, cx);
            let (note_key, target) = (key.to_owned(), connection.clone());
            let (note_key_enter, target_enter) = (note_key.clone(), target.clone());
            block.fields.push(
                self.field_row(
                    format!("open-id-{key}"),
                    field,
                    [
                        ds::button(SharedString::from(format!("open-id-{key}")), "Open")
                            .style(ButtonStyle::Outlined)
                            .tip(ds::tooltip("Open the graph with this ID on this server"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_by_id(&note_key, &target, window, cx)
                            })),
                    ],
                    move |this, window, cx| {
                        this.open_by_id(&note_key_enter, &target_enter, window, cx)
                    },
                    cx,
                ),
            );
        }
        // Actions that apply to every connection that answers or not.
        if failure.is_none() {
            let target = connection.clone();
            block.actions.push(tagged(
                format!("refresh-{key}"),
                ds::button(SharedString::from(format!("refresh-{key}")), "Refresh")
                    .style(ButtonStyle::Outlined)
                    .tip(ds::tooltip("Check the server and read its graphs again"))
                    .on_click(
                        cx.listener(move |_, _, _, cx| target.update(cx, |c, cx| c.connect(cx))),
                    ),
            ));
        }
        let copied = url;
        let note_key = key.to_owned();
        block.actions.push(tagged(
            format!("copy-address-{key}"),
            ds::button(
                SharedString::from(format!("copy-address-{key}")),
                "Copy address",
            )
            .style(ButtonStyle::Subtle)
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                this.say(&note_key, "Copied.", false, cx);
            })),
        ));
        if let Some((words, error)) = self.said_of(key) {
            block.notes.push(if error {
                ds::text::error(words).into_any_element()
            } else {
                ds::text::meta(words).into_any_element()
            });
        }
    }

    /// The graphs a source serves: each a button that opens it, a graph the person hid dimmed,
    /// and when there are many, the first few and "Show all".
    fn graphs_line(
        &mut self,
        key: &str,
        connection: &Entity<Connection>,
        served: &Served,
        ids: &[String],
        ready: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let line = |words: String| ds::text::muted(words).into_any_element();
        match served {
            Served::Failed(why) => return line(format!("Its graphs could not be read: {why}")),
            Served::Unknown => {
                return line(
                    if ready {
                        "Its graphs have not been read yet."
                    } else {
                        "Its graphs are listed once it answers."
                    }
                    .into(),
                );
            }
            Served::ListsNone(_) if ids.is_empty() => {
                return line(
                    "It does not list its graphs to you. Type a graph's ID to open it.".into(),
                );
            }
            Served::Graphs(_) if ids.is_empty() => return line("It serves no graphs yet.".into()),
            _ => {}
        }
        let all = self.all_graphs.contains(key);
        let shown = if all {
            ids.len()
        } else {
            GRAPHS_SHOWN.min(ids.len())
        };
        let at = connection.read(cx).server.at();
        let chips = ids.iter().take(shown).enumerate().map(|(index, graph)| {
            let hidden = graph_prefs::is_hidden(&Address::new(at.clone(), graph.clone()).key(), cx);
            let (target, id) = (connection.clone(), graph.clone());
            let button = ds::button(
                SharedString::from(format!("graph-{index}-{key}")),
                graph.clone(),
            )
            .style(ButtonStyle::Outlined)
            .start_icon(Icon::new(IconName::Blocks))
            .tip(ds::tooltip(if hidden {
                format!("Open {graph}. It is hidden from the picker; Show it below.")
            } else {
                format!("Open {graph}")
            }))
            .on_click(
                cx.listener(move |this, _, window, cx| this.open_graph(&target, &id, window, cx)),
            );
            tagged(
                format!("graph-{index}-{key}"),
                if hidden {
                    button.color(Color::Muted)
                } else {
                    button
                },
            )
        });
        let more = ids.len().saturating_sub(shown);
        let key_more = key.to_owned();
        let heading = match served {
            Served::ListsNone(_) => "Graphs opened here",
            _ => "Graphs",
        };
        v_flex()
            .gap(px(space::XS))
            .child(ds::text::meta(format!("{heading} · {}", ids.len())))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(px(space::XS))
                    .children(chips)
                    .when(more > 0, |row| {
                        row.child(
                            ds::button(
                                SharedString::from(format!("graphs-more-{key}")),
                                format!("Show all {}", ids.len()),
                            )
                            .style(ButtonStyle::Subtle)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.all_graphs.insert(key_more.clone());
                                    cx.notify();
                                },
                            )),
                        )
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use gpui::{TestAppContext, VisualTestContext};
    use graph_store::graph_list::GraphList;
    use graph_store::operator_file::OperatorFile;
    use http_client::{AsyncBody, FakeHttpClient, Response};
    use serde_json::json;

    use super::*;

    /// What the fake servers do, by host: `ok.test` lists two graphs; `token.test` asks for a
    /// token until one is sent; `down.test` does not answer until `up` is raised; `denied.test`
    /// lists no graphs to the credential; `new.test` is a server nobody added yet.
    struct World {
        up: Arc<AtomicBool>,
    }

    fn graph_info(id: &str) -> serde_json::Value {
        json!({
            "graph_id": id,
            "uri": format!("s3://g/{id}"),
            "state": "ready",
            "read_available": true,
            "write_available": true,
            "action": "none"
        })
    }

    fn world(
        operator: OperatorFile,
        cx: &mut TestAppContext,
    ) -> (Entity<ConnectionRegistry>, World) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            editor::init(cx);
        });
        let up = Arc::new(AtomicBool::new(false));
        let raised = up.clone();
        let http = FakeHttpClient::create(move |request| {
            let host = request.uri().host().unwrap_or_default().to_owned();
            let path = request.uri().path().to_owned();
            let sent = request.headers().contains_key("authorization");
            let up = raised.load(Ordering::SeqCst);
            async move {
                let respond = |status: u16, body: serde_json::Value| {
                    Ok(Response::builder()
                        .status(status)
                        .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                        .body(AsyncBody::from(body.to_string()))
                        .unwrap())
                };
                if host == "down.test" && !up {
                    return Err(std::io::Error::other("connection refused").into());
                }
                if path.ends_with("/healthz") {
                    return respond(
                        200,
                        json!({"status": "ok", "version": "0.14.0", "internal_schema_version": 16}),
                    );
                }
                if host == "token.test" && !sent {
                    return respond(
                        401,
                        json!({"error": "unauthorized", "code": "unauthorized"}),
                    );
                }
                if host == "denied.test" {
                    return respond(403, json!({"error": "forbidden", "code": "forbidden"}));
                }
                if path.ends_with("/graphs") {
                    return respond(
                        200,
                        json!({"graphs": [graph_info("knowledge"), graph_info("notes")]}),
                    );
                }
                respond(404, json!({"error": "not found", "code": "not_found"}))
            }
        });
        let registry = cx.update(|cx| {
            ConnectionRegistry::init_with_for_tests(
                http,
                Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                GraphList::new(),
                operator,
                cx,
            )
        });
        (registry, World { up })
    }

    fn add(
        registry: &Entity<ConnectionRegistry>,
        url: &str,
        cx: &mut TestAppContext,
    ) -> Entity<Connection> {
        registry.update(cx, |registry, cx| {
            registry.add_server(url, cx).expect("a usable address")
        })
    }

    fn page(
        width: f32,
        cx: &mut TestAppContext,
    ) -> (Entity<ConnectionsPage>, &mut VisualTestContext) {
        let (page, cx) = cx.add_window_view(ConnectionsPage::new);
        cx.simulate_resize(gpui::size(px(width), px(900.)));
        cx.run_until_parked();
        cx.run_until_parked();
        (page, cx)
    }

    /// A selector as the drawn tree names it: `debug_bounds` takes one that lives for the run.
    fn selector(name: impl Into<String>) -> &'static str {
        Box::leak(name.into().into_boxed_str())
    }

    fn click(name: &str, cx: &mut VisualTestContext) {
        let bounds = cx
            .debug_bounds(selector(name))
            .unwrap_or_else(|| panic!("{name} was not drawn"));
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    fn drawn(name: &str, cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds(selector(name)).is_some()
    }

    /// Puts the keyboard in `field` and presses ↵ there: what Connect, Open and Look up do.
    fn confirm_in(field: &Entity<Editor>, cx: &mut VisualTestContext) {
        field.update_in(cx, |field, window, cx| {
            window.focus(&field.focus_handle(cx), cx)
        });
        cx.dispatch_action(menu::Confirm);
        cx.run_until_parked();
    }

    fn type_in(field: &Entity<Editor>, text: &str, cx: &mut VisualTestContext) {
        field.update_in(cx, |editor, window, cx| editor.set_text(text, window, cx));
    }

    fn field_of(
        page: &Entity<ConnectionsPage>,
        key: &str,
        what: &str,
        cx: &mut VisualTestContext,
    ) -> Entity<Editor> {
        let id = format!("{key}/{what}");
        page.read_with(cx, |page, _| {
            page.fields
                .iter()
                .find(|(held, _)| *held == id)
                .map(|(_, field)| field.clone())
                .unwrap_or_else(|| panic!("no {id} field"))
        })
    }

    /// Words a state is drawn with, from the facts alone.
    #[test]
    fn standings_say_what_a_source_needs() {
        assert_eq!(
            origin_words(
                ServerSource::Environment,
                &Origin::Manual,
                "http://127.0.0.1:8787",
                None
            ),
            "This computer · Environment · OMNIGRAPH_STUDIO_SERVER"
        );
        assert_eq!(
            origin_words(
                ServerSource::Url,
                &Origin::Config {
                    key: "staging".into(),
                    file: "config.yaml".into()
                },
                "https://staging.test",
                None
            ),
            "Config file · target staging"
        );
        assert_eq!(
            origin_words(
                ServerSource::Url,
                &Origin::Manual,
                "http://127.0.0.1:8787",
                None
            ),
            "This computer · Added by address"
        );
        assert_eq!(
            origin_words(
                ServerSource::ControlPlane,
                &Origin::ControlPlane,
                "https://c.test",
                Some("Omnigraph Cloud")
            ),
            "Cluster of Omnigraph Cloud"
        );
        assert_eq!(
            origin_words(ServerSource::Url, &Origin::Link, "https://a.test", None),
            "Opened from a link"
        );
    }

    /// Every source is listed with where it came from, how it stands, what it serves and what
    /// acts on it: a healthy server its graphs and Refresh, one that asks for a token the field
    /// and Connect, one that does not answer Try again, one that lists none to the credential
    /// the ID field, and Studio's environment server with nothing to fix.
    #[gpui::test]
    fn every_source_is_listed_with_its_standing_and_actions(cx: &mut TestAppContext) {
        let (registry, _world) = world(OperatorFile::default(), cx);
        for url in [
            "https://ok.test",
            "https://token.test",
            "https://down.test",
            "https://denied.test",
        ] {
            add(&registry, url, cx);
        }
        registry.update(cx, |registry, cx| {
            registry.add_server_for_tests("environment", "https://env.test", None, cx);
        });
        let (_page, cx) = page(900., cx);
        for key in [
            "server:https://ok.test",
            "server:https://token.test",
            "server:https://down.test",
            "server:https://denied.test",
            "server:https://env.test",
        ] {
            assert!(drawn(&format!("source-{key}"), cx), "{key} is listed");
        }
        // A healthy server: its graphs, Refresh, and no fix.
        assert!(drawn("refresh-server:https://ok.test", cx));
        assert!(!drawn("connect-server:https://ok.test", cx));
        // One that asks for a token: the field with Connect, no Refresh.
        assert!(drawn("connect-server:https://token.test", cx));
        assert!(!drawn("refresh-server:https://token.test", cx));
        // One that does not answer: Try again.
        assert!(drawn("retry-server:https://down.test", cx));
        // One that lists none: the field for a graph's ID.
        assert!(drawn("open-id-server:https://denied.test", cx));
        // Every source can have its address copied.
        assert!(drawn("copy-address-server:https://env.test", cx));
        assert!(drawn("copy-address-server:https://down.test", cx));
    }

    /// A graph a server serves is a button that opens it: the graph joins the list as opening
    /// one adds it, and the list's own action opens it.
    #[gpui::test]
    fn a_graph_of_a_source_opens_and_joins_the_list(cx: &mut TestAppContext) {
        let (registry, _world) = world(OperatorFile::default(), cx);
        add(&registry, "https://ok.test", cx);
        let (_page, cx) = page(900., cx);
        let opened = Rc::new(RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let opened = opened.clone();
            cx.on_action(move |action: &OpenListedGraph, _| {
                opened.borrow_mut().push(action.key.clone())
            });
        });
        click("graph-1-server:https://ok.test", cx);
        assert_eq!(*opened.borrow(), ["server:https://ok.test/notes"]);
        let entries = registry.read_with(cx, |registry, _| registry.entries().len());
        assert_eq!(entries, 1, "opening a graph keeps it");
    }

    /// A token typed for a server that asks for one is kept and connects it, and the field is
    /// emptied: the one token store, as the graph's page uses.
    #[gpui::test]
    fn a_token_is_kept_and_the_server_connects(cx: &mut TestAppContext) {
        let (registry, _world) = world(OperatorFile::default(), cx);
        let server = add(&registry, "https://token.test", cx);
        let (page, cx) = page(900., cx);
        let key = "server:https://token.test";
        // Nothing typed: it says so and sends nothing.
        let field = field_of(&page, key, "token", cx);
        confirm_in(&field, cx);
        assert_eq!(
            page.read_with(cx, |page, _| page.said_of(key)),
            Some(("Enter the token.".into(), true))
        );
        type_in(&field, "secret", cx);
        confirm_in(&field, cx);
        cx.run_until_parked();
        assert!(field.read_with(cx, |field, cx| field.text(cx)).is_empty());
        assert_eq!(
            server.read_with(cx, |c, _| c.state.clone()),
            ConnectionState::Ready
        );
        assert!(!drawn(&format!("connect-{key}"), cx), "no longer asks");
        assert!(drawn(&format!("refresh-{key}"), cx));
    }

    /// Try again connects a server that did not answer once it does, and lists its graphs.
    #[gpui::test]
    fn try_again_reconnects_a_server_that_was_down(cx: &mut TestAppContext) {
        let (registry, world) = world(OperatorFile::default(), cx);
        let server = add(&registry, "https://down.test", cx);
        let (_page, cx) = page(900., cx);
        let key = "server:https://down.test";
        assert!(matches!(
            server.read_with(cx, |c, _| c.state.clone()),
            ConnectionState::Unreachable(_)
        ));
        world.up.store(true, Ordering::SeqCst);
        click(&format!("retry-{key}"), cx);
        cx.run_until_parked();
        assert_eq!(
            server.read_with(cx, |c, _| c.state.clone()),
            ConnectionState::Ready
        );
        assert!(
            drawn(&format!("graph-0-{key}"), cx),
            "its graphs are listed"
        );
    }

    /// A server that lists no graphs to the credential opens a graph by its ID: tried, not
    /// listed, so a mistyped ID saves nothing; ↵ in the field does the same as Open.
    #[gpui::test]
    fn a_graph_is_opened_by_id_where_listing_is_denied(cx: &mut TestAppContext) {
        let (registry, _world) = world(OperatorFile::default(), cx);
        add(&registry, "https://denied.test", cx);
        let (page, cx) = page(900., cx);
        let opened = Rc::new(RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let opened = opened.clone();
            cx.on_action(move |action: &OpenListedGraph, _| {
                opened.borrow_mut().push(action.key.clone())
            });
        });
        let key = "server:https://denied.test";
        let field = field_of(&page, key, "id", cx);
        confirm_in(&field, cx);
        assert_eq!(
            page.read_with(cx, |page, _| page.said_of(key)),
            Some(("Enter the graph's ID.".into(), true))
        );
        type_in(&field, "secret-graph", cx);
        confirm_in(&field, cx);
        assert_eq!(
            *opened.borrow(),
            ["server:https://denied.test/secret-graph"]
        );
        let (entries, tried) = registry.read_with(cx, |registry, _| {
            (
                registry.entries().len(),
                registry
                    .tried("server:https://denied.test/secret-graph")
                    .is_some(),
            )
        });
        assert_eq!((entries, tried), (0, true), "tried, and not yet listed");
    }

    /// An address looked up adds the server that answers, and clears the field; an address
    /// that answers nothing says so and keeps the text.
    #[gpui::test]
    fn an_address_is_looked_up_and_the_server_joins_the_sources(cx: &mut TestAppContext) {
        let (registry, _world) = world(OperatorFile::default(), cx);
        let (page, cx) = page(900., cx);
        assert!(drawn("connections-address", cx));
        assert!(!drawn("source-server:https://new.test", cx));
        let address = page.read_with(cx, |page, _| page.address.clone());
        type_in(&address, "https://new.test", cx);
        confirm_in(&address, cx);
        cx.run_until_parked();
        assert!(drawn("source-server:https://new.test", cx));
        assert!(address.read_with(cx, |field, cx| field.text(cx)).is_empty());
        let said = page.read_with(cx, |page, _| page.said.clone()).unwrap();
        assert!(!said.1 && said.0.contains("new.test"), "{said:?}");
        let held = registry.read_with(cx, |registry, _| registry.connections.len());
        assert_eq!(held, 1);
        // Nothing typed.
        confirm_in(&address, cx);
        assert_eq!(
            page.read_with(cx, |page, _| page.said.clone()),
            Some(("Enter an address.".into(), true))
        );
    }

    /// With no source at all the page says so and still offers the way to make one: an address
    /// to look up, and the recipe for a graph on this computer.
    #[gpui::test]
    fn a_first_run_has_no_sources_and_two_ways_to_make_one(cx: &mut TestAppContext) {
        let (_registry, _world) = world(OperatorFile::default(), cx);
        let (_page, cx) = page(900., cx);
        assert!(drawn("connections-address", cx));
        assert!(drawn("local-prompt", cx));
        assert!(!drawn("source-server:https://ok.test", cx));
    }

    /// A graph the person hid is still a button on its source, dimmed, and says where to show it.
    #[gpui::test]
    fn a_hidden_graph_is_marked_on_its_source(cx: &mut TestAppContext) {
        let (registry, _world) = world(OperatorFile::default(), cx);
        add(&registry, "https://ok.test", cx);
        cx.update(|cx| {
            command_palette::graph_prefs::hide(
                command_palette::graph_prefs::Hidden {
                    key: "server:https://ok.test/notes".into(),
                    name: "notes".into(),
                    place: "ok.test".into(),
                },
                cx,
            )
        });
        let (_page, cx) = page(900., cx);
        assert!(drawn("graph-1-server:https://ok.test", cx), "still listed");
    }

    /// At the narrowest a settings tab is, every source and its controls stay inside the tab.
    #[gpui::test]
    fn at_a_narrow_width_every_source_stays_inside(cx: &mut TestAppContext) {
        let (registry, _world) = world(OperatorFile::default(), cx);
        for url in [
            "https://ok.test",
            "https://token.test",
            "https://down.test",
            "https://denied.test",
        ] {
            add(&registry, url, cx);
        }
        for width in [320., 360., 640.] {
            let (_page, cx) = page(width, cx);
            for key in [
                "server:https://ok.test",
                "server:https://token.test",
                "server:https://down.test",
                "server:https://denied.test",
            ] {
                for name in [
                    format!("source-{key}"),
                    format!("connect-{key}"),
                    format!("retry-{key}"),
                    format!("open-id-{key}"),
                    format!("refresh-{key}"),
                ] {
                    if let Some(bounds) = cx.debug_bounds(selector(name.clone())) {
                        assert!(
                            bounds.left() >= px(0.) && bounds.right() <= px(width),
                            "{name} at {width}: {bounds:?}"
                        );
                    }
                }
            }
        }
    }

    /// A control plane signed out offers Sign in. Signed in it lists each organization's clusters
    /// as sources of their own, says why an organization has none, and a cluster not yet
    /// connected offers Show graphs, which connects it and lists its graphs.
    #[gpui::test]
    fn a_control_plane_lists_its_organizations_and_clusters(cx: &mut TestAppContext) {
        let (registry, _world) = world(OperatorFile::default(), cx);
        let plane = registry.update(cx, |registry, cx| {
            registry.hold_cloud_for_tests("https://plane.test", cx)
        });
        let (_page, cx) = page(900., cx);
        let key = plane.read_with(cx, |plane, _| plane.key());
        let id = plane.entity_id().as_u64();
        assert!(drawn(&format!("source-plane-{key}"), cx));
        assert!(
            drawn(&format!("cloud-sign-in-{id}"), cx),
            "signed out: Sign in, beside the plane it is for"
        );
        let meta = json!({"provenance": "service_db", "assurance": "observed", "stale": false,
                          "observed_at": "2026-11-05T00:00:00Z"});
        let acme: control_client::Envelope<control_client::ClusterList> =
            serde_json::from_value(json!({
                "data": {"clusters": [{
                    "cluster_id": "01C", "name": "acme", "incarnation": "01I",
                    "canonical_root": "s3://b/c",
                    "binding": {"mode": "github", "repository": "a/g", "ref": "main"},
                    "state": "ready", "cell": {"namespace": "ns", "cluster": "cell"},
                    "created_by": "u", "created_at": "2026-11-01T00:00:00Z",
                    "data_endpoint": "https://ok.test",
                    "mcp_url": "https://ok.test/mcp",
                }]},
                "meta": meta,
            }))
            .unwrap();
        let empty: control_client::Envelope<control_client::ClusterList> =
            serde_json::from_value(json!({"data": {"clusters": []}, "meta": meta})).unwrap();
        plane.update(cx, |plane, cx| {
            plane.signed_in_for_test(
                vec![
                    control_client::OrganizationSummary {
                        organization_id: "org_1".into(),
                        name: Some("Acme".into()),
                    },
                    control_client::OrganizationSummary {
                        organization_id: "org_2".into(),
                        name: Some("Quiet".into()),
                    },
                ],
                vec![
                    ("org_1".into(), Listing::Listed(acme)),
                    ("org_2".into(), Listing::Listed(empty)),
                ],
                cx,
            )
        });
        cx.run_until_parked();
        let cluster = "cluster:https://plane.test/org_1/01C".to_owned();
        assert!(!drawn(&format!("cloud-sign-in-{id}"), cx), "signed in");
        assert!(
            drawn(&format!("source-{cluster}"), cx),
            "the cluster is a source"
        );
        assert!(
            drawn("source-org-https://plane.test-org_2", cx),
            "an empty organization says so"
        );
        assert!(
            drawn(&format!("copy-1-{cluster}"), cx),
            "its endpoint can be copied"
        );
        // Not connected until asked.
        click(&format!("show-{cluster}"), cx);
        cx.run_until_parked();
        assert!(!drawn(&format!("show-{cluster}"), cx));
        // Its connection is the control plane's to open, with a data token only a real sign-in
        // gives: here it does not, and the row says what is wrong in place of graphs.
        let held = registry.read_with(cx, |registry, _| registry.connections.len());
        assert_eq!(held, 1, "the cluster's connection is held now");
        assert!(drawn(&format!("source-{cluster}"), cx));
    }

    /// A note goes on from the standing the row already shows.
    #[test]
    fn a_note_does_not_repeat_the_standing() {
        assert_eq!(
            without_standing(
                "Not signed in. Omnigraph Cloud is in private preview.",
                "Not signed in"
            ),
            "Omnigraph Cloud is in private preview."
        );
        assert_eq!(
            without_standing("Signed in as ada.", "Not signed in"),
            "Signed in as ada."
        );
        assert_eq!(
            without_standing("Not signed in", "Not signed in"),
            "Not signed in"
        );
    }

    /// The filter's rule: every word, any case, anywhere in the name, address or origin.
    #[test]
    fn the_filter_reads_every_word_in_any_case() {
        assert!(matches_filter("", "anything"));
        assert!(matches_filter(
            "ACME prod",
            "Acme · prod-1 · https://acme.test"
        ));
        assert!(!matches_filter("acme staging", "Acme · prod-1"));
    }

    /// A short list has no filter; a long one has it, apart from the address field, and
    /// narrows by name, address or origin, says when nothing matches and clears with Esc.
    /// Filtering draws less and changes nothing: every connection and entry stays.
    #[gpui::test]
    fn a_long_list_is_filtered_and_nothing_changes(cx: &mut TestAppContext) {
        let (registry, _world) = world(OperatorFile::default(), cx);
        add(&registry, "https://ok.test", cx);
        let (page, cx) = page(900., cx);
        assert!(!drawn("source-filter", cx), "a tiny list needs none");
        for n in 0..9 {
            add(&registry, &format!("https://s{n}.test"), cx);
        }
        cx.run_until_parked();
        assert!(drawn("source-filter", cx));
        assert!(drawn("connections-address", cx), "apart from the address");
        let filter = page.read_with(cx, |page, _| page.filter.clone());
        type_in(&filter, "s3.test", cx);
        cx.run_until_parked();
        assert!(drawn("source-server:https://s3.test", cx));
        assert!(!drawn("source-server:https://s4.test", cx));
        assert!(!drawn("source-server:https://ok.test", cx));
        // By origin: every one was added by address.
        type_in(&filter, "added by address", cx);
        cx.run_until_parked();
        assert!(drawn("source-server:https://s4.test", cx));
        type_in(&filter, "nothing like this", cx);
        cx.run_until_parked();
        assert!(!drawn("source-server:https://s4.test", cx));
        assert!(drawn("source-filter-active", cx), "the way back is offered");
        // Esc in the field clears it.
        filter.update_in(cx, |field, window, cx| {
            window.focus(&field.focus_handle(cx), cx)
        });
        cx.dispatch_action(menu::Cancel);
        cx.run_until_parked();
        assert!(filter.read_with(cx, |field, cx| field.text(cx)).is_empty());
        assert!(drawn("source-server:https://s4.test", cx));
        let held = registry.read_with(cx, |registry, _| {
            (registry.connections.len(), registry.entries().len())
        });
        assert_eq!(held, (10, 0), "filtering mutates nothing");
    }

    /// A cluster is found by its name, its organization or its endpoint, and its control plane
    /// stays above it with only the clusters that match; a control plane that matches itself
    /// keeps all of them.
    #[gpui::test]
    fn a_cluster_found_by_name_keeps_its_control_plane(cx: &mut TestAppContext) {
        let (registry, _world) = world(OperatorFile::default(), cx);
        let plane = registry.update(cx, |registry, cx| {
            registry.hold_cloud_for_tests("https://plane.test", cx)
        });
        let meta = json!({"provenance": "service_db", "assurance": "observed", "stale": false,
                          "observed_at": "2026-11-05T00:00:00Z"});
        let cluster = |id: &str, name: &str| {
            json!({
                "cluster_id": id, "name": name, "incarnation": "01I",
                "canonical_root": "s3://b/c",
                "binding": {"mode": "github", "repository": "a/g", "ref": "main"},
                "state": "ready", "cell": {"namespace": "ns", "cluster": "cell"},
                "created_by": "u", "created_at": "2026-11-01T00:00:00Z",
                "data_endpoint": format!("https://{name}.test"),
                "mcp_url": format!("https://{name}.test/mcp"),
            })
        };
        let list = |clusters: Vec<serde_json::Value>| -> Listing {
            Listing::Listed(
                serde_json::from_value::<control_client::Envelope<control_client::ClusterList>>(
                    json!({"data": {"clusters": clusters}, "meta": meta}),
                )
                .unwrap(),
            )
        };
        plane.update(cx, |plane, cx| {
            plane.signed_in_for_test(
                vec![
                    control_client::OrganizationSummary {
                        organization_id: "org_1".into(),
                        name: Some("Acme".into()),
                    },
                    control_client::OrganizationSummary {
                        organization_id: "org_2".into(),
                        name: Some("Globex".into()),
                    },
                ],
                vec![
                    (
                        "org_1".into(),
                        list(vec![cluster("01A", "alpha"), cluster("01B", "beta")]),
                    ),
                    ("org_2".into(), list(vec![cluster("01C", "gamma")])),
                ],
                cx,
            )
        });
        for n in 0..6 {
            add(&registry, &format!("https://s{n}.test"), cx);
        }
        let (page, cx) = page(900., cx);
        let key = plane.read_with(cx, |plane, _| plane.key());
        let filter = page.read_with(cx, |page, _| page.filter.clone());
        assert!(drawn("source-filter", cx), "nine sources are many");
        // By cluster name: its plane stays, its sibling goes.
        type_in(&filter, "beta", cx);
        cx.run_until_parked();
        assert!(drawn(&format!("source-plane-{key}"), cx));
        assert!(drawn("source-cluster:https://plane.test/org_1/01B", cx));
        assert!(!drawn("source-cluster:https://plane.test/org_1/01A", cx));
        assert!(!drawn("source-server:https://s1.test", cx));
        // By organization.
        type_in(&filter, "globex", cx);
        cx.run_until_parked();
        assert!(drawn("source-cluster:https://plane.test/org_2/01C", cx));
        assert!(!drawn("source-cluster:https://plane.test/org_1/01B", cx));
        // By the control plane's own name: all its clusters.
        type_in(&filter, "control plane", cx);
        cx.run_until_parked();
        assert!(drawn("source-cluster:https://plane.test/org_1/01A", cx));
        assert!(drawn("source-cluster:https://plane.test/org_2/01C", cx));
        assert!(!drawn("source-server:https://s1.test", cx));
    }

    /// A long list's filter and the address field stay inside the narrowest tab, and the filter
    /// keeps at least the design system's search width while filtering.
    #[gpui::test]
    fn at_a_narrow_width_the_filter_and_the_address_fit(cx: &mut TestAppContext) {
        let (registry, _world) = world(OperatorFile::default(), cx);
        for n in 0..9 {
            add(&registry, &format!("https://s{n}.test"), cx);
        }
        for width in [320., 360., 640.] {
            let (page, cx) = page(width, cx);
            let filter = page.read_with(cx, |page, _| page.filter.clone());
            type_in(&filter, "s1", cx);
            cx.run_until_parked();
            for name in [
                "source-filter",
                "source-filter-active",
                "connections-address",
            ] {
                let bounds = cx
                    .debug_bounds(selector(name))
                    .unwrap_or_else(|| panic!("{name} at {width}"));
                assert!(
                    bounds.left() >= px(0.) && bounds.right() <= px(width),
                    "{name} at {width}: {bounds:?}"
                );
            }
            let field = cx.debug_bounds("source-filter").unwrap();
            assert!(field.size.width >= px(ds::size::SEARCH_MIN.min(width - 48.)));
        }
    }
}
