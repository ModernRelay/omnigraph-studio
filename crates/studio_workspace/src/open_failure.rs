//! What a graph's window shows in its centre when the graph cannot be read (spec 029, spec 053):
//! one page per reason, saying what happened and offering what helps, on the page itself.
//!
//! One value says why ([`OpenFailure`], from the graph's address and its connection's and control
//! plane's state: [`open_failure_of`]), and one function says what the page shows for it
//! ([`page`]): its title, its line and its offers come from the same value, so they cannot
//! disagree. A credential failure (a control plane to sign in to, a server's sign-in, a token)
//! shows in place of every tab that reads the graph; any other only where the centre is empty.
//! The order is spec 053's: a cluster's graph is reached with its control plane's sign-in, never
//! with a token pasted in; a server's with the sign-in its 401 offers, else with a token kept in
//! Studio's keychain.

use editor::Editor;
use gpui::{App, Context, Entity, FocusHandle, Focusable, Render, Subscription, Window};
use graph_client::Unauthorized;
use graph_store::sign_in::SignIn;
use graph_store::{
    Connection, ConnectionRegistry, ConnectionState, ControlPlane, GraphSession, PromptAction,
    SchemaFailure, ServerSource,
};
use ui::prelude::*;

/// How many of a server's graphs the page for a missing one offers, as buttons.
const GRAPHS_OFFERED: usize = 5;

/// Where a graph lives, as its page names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// A managed cluster, named by the control plane that runs it: Omnigraph Cloud for the
    /// default one, else its host.
    Cluster { plane: String },
    /// A server, by its host and a port that is not the scheme's default.
    Server { host: String, url: String },
}

impl Place {
    fn name(&self) -> &str {
        match self {
            Self::Cluster { plane } => plane,
            Self::Server { host, .. } => host,
        }
    }
}

/// Why a graph cannot be read now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenFailure {
    /// A cluster's control plane holds no sign-in, so it gives the cluster no data token.
    PlaneSignedOut,
    /// The control plane's sign-in is under way in the browser.
    PlaneSigningIn,
    /// The control plane holds a sign-in, and the cluster refused what it gave, or the control
    /// plane gave nothing for this account: a refusal of the account, not a token question.
    PlaneRefused,
    /// The server offers a sign-in of its own (spec 016), not yet held: `says` is what the
    /// connection says of it, `waiting` while the browser is open.
    ServerSignIn { says: String, waiting: bool },
    /// The server needs a token, and Studio keeps none for it.
    TokenNeeded,
    /// The server refused the token Studio sent.
    TokenRefused,
    /// Studio sent a token the server never received.
    TokenNotReceived,
    /// The server accepts the credential and admits no one for it.
    NotAdmitted,
    /// The server's policy refuses this credential the graph.
    Forbidden,
    /// The server has no such graph; `listed`, the ones it said it has.
    NotFound { listed: Option<Vec<String>> },
    /// The server did not answer.
    Unreachable { loopback: bool },
    /// The server's answer could not be read.
    Unreadable,
}

impl OpenFailure {
    /// Whether it refuses every read of the graph, so it shows in place of the tabs too.
    fn blocks_tabs(&self) -> bool {
        matches!(
            self,
            Self::PlaneSignedOut
                | Self::PlaneSigningIn
                | Self::PlaneRefused
                | Self::ServerSignIn { .. }
                | Self::TokenNeeded
                | Self::TokenRefused
                | Self::TokenNotReceived
        )
    }
}

/// What the page offers, each an action on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    /// Starts the control plane's sign-in in the browser.
    SignInToPlane,
    /// Signs in to the control plane again, as another account.
    SignInAsAnotherAccount,
    /// Ends the control plane's sign-in waiting for the browser.
    CancelPlaneSignIn,
    /// Starts the server's own sign-in (spec 016).
    SignInToServer,
    /// Ends the server's sign-in waiting for the browser.
    CancelServerSignIn,
    /// The token field, with the keyboard in it when `focused`.
    TokenField { focused: bool },
    /// Keeps the token typed and connects with it.
    Connect,
    /// Connects again, and reads the graph again.
    TryAgain,
    /// Another graph the server has.
    OpenListed(String),
    /// "Open a graph…".
    OpenGraph,
}

/// A page: its icon, title, line and offers, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub icon: IconName,
    pub title: String,
    pub text: String,
    pub offers: Vec<Offer>,
}

/// What the page says and offers for `failure` of the graph named `graph` at `place`.
pub fn page(failure: &OpenFailure, graph: &str, place: &Place) -> Page {
    let at = place.name();
    let page = |icon, title: String, text: String, offers: Vec<Offer>| Page {
        icon,
        title,
        text,
        offers,
    };
    match failure {
        OpenFailure::PlaneSignedOut => page(
            IconName::UserCheck,
            format!("Sign in to {at} to open {graph}"),
            format!("{graph} is in a cluster {at} runs. Studio reaches it with your {at} account."),
            vec![Offer::SignInToPlane, Offer::OpenGraph],
        ),
        OpenFailure::PlaneSigningIn => page(
            IconName::UserCheck,
            format!("Signing in to {at}"),
            format!("Finish signing in in your browser. {graph} opens once you have."),
            vec![Offer::CancelPlaneSignIn, Offer::OpenGraph],
        ),
        OpenFailure::PlaneRefused => page(
            IconName::UserCheck,
            format!("Your {at} account can't open {graph}"),
            format!(
                "{at} did not let this account into the cluster {graph} is in. Sign in with an \
                 account that has access, or ask someone in the organization to add you."
            ),
            vec![Offer::SignInAsAnotherAccount, Offer::OpenGraph],
        ),
        OpenFailure::ServerSignIn { says, waiting } => page(
            IconName::UserCheck,
            if *waiting {
                format!("Signing in to {at}")
            } else {
                format!("Sign in to {at} to open {graph}")
            },
            says.clone(),
            vec![
                if *waiting {
                    Offer::CancelServerSignIn
                } else {
                    Offer::SignInToServer
                },
                Offer::OpenGraph,
            ],
        ),
        OpenFailure::TokenNeeded => page(
            IconName::UserCheck,
            format!("{graph} on {at} needs a token"),
            "Ask the server's operator for one, or run `omnigraph credentials export --target \
             NAME | pbcopy` where the CLI has it. Studio keeps it in your keychain."
                .to_owned(),
            vec![
                Offer::TokenField { focused: false },
                Offer::Connect,
                Offer::OpenGraph,
            ],
        ),
        OpenFailure::TokenRefused => page(
            IconName::UserCheck,
            format!("The token for {at} was refused"),
            graph_store::server_token::REFUSED.to_owned(),
            vec![Offer::TokenField { focused: true }, Offer::Connect],
        ),
        OpenFailure::TokenNotReceived => page(
            IconName::UserCheck,
            format!("{at} received no token"),
            "Studio sent one, and the server did not receive it: something between them, such \
             as a proxy, may drop it."
                .to_owned(),
            vec![Offer::TryAgain, Offer::OpenGraph],
        ),
        OpenFailure::NotAdmitted => page(
            IconName::UserCheck,
            format!("{at} has not admitted this account"),
            "The server accepts the account but admits no one for it, so signing in again does \
             not help. Ask the server's operator to admit you."
                .to_owned(),
            vec![Offer::OpenGraph],
        ),
        OpenFailure::Forbidden => page(
            IconName::UserCheck,
            format!("This account may not read {graph}"),
            format!("{at}'s policy does not let this account read the graph. Ask for access."),
            vec![Offer::OpenGraph],
        ),
        OpenFailure::NotFound { listed } => {
            let others = listed
                .as_deref()
                .map(|listed| others(listed, graph))
                .unwrap_or_default();
            let mut offers: Vec<Offer> = others
                .iter()
                .take(GRAPHS_OFFERED)
                .cloned()
                .map(Offer::OpenListed)
                .collect();
            offers.push(Offer::OpenGraph);
            page(
                IconName::Folder,
                format!("No graph named “{graph}” on {at}"),
                it_has(listed.as_deref(), graph),
                offers,
            )
        }
        OpenFailure::Unreachable { loopback } => page(
            IconName::Server,
            format!("Could not reach {at}"),
            match place {
                Place::Server { url, .. } if *loopback => {
                    format!("Is omnigraph-server running at {url}? Start it, then Try again.")
                }
                Place::Server { url, .. } => {
                    format!("{url} did not answer. Check your network, then Try again.")
                }
                Place::Cluster { .. } => format!(
                    "The cluster {graph} is in did not answer. Check your network, then Try \
                     again."
                ),
            },
            vec![Offer::TryAgain, Offer::OpenGraph],
        ),
        OpenFailure::Unreadable => page(
            IconName::Server,
            format!("Studio could not read the schema of {graph}"),
            "The server's answer could not be read.".to_owned(),
            vec![Offer::TryAgain, Offer::OpenGraph],
        ),
    }
}

/// The control plane of `connection`'s cluster, when it is one and Studio holds it.
pub fn plane_of(connection: &Connection, cx: &App) -> Option<Entity<ControlPlane>> {
    let cluster = connection.server.cluster.clone()?;
    ConnectionRegistry::try_global(cx)?
        .read(cx)
        .plane_at(&cluster.route, cx)
}

/// Why a cluster's connection has no data token, when it is a cluster's and was refused: its
/// control plane's sign-in decides, never a token typed in (spec 053, Credentials, rule 1). The
/// graph's page and the Open dialog ask this alike.
pub fn plane_failure(connection: &Connection, refused: bool, cx: &App) -> Option<OpenFailure> {
    if connection.server.source != ServerSource::ControlPlane || !refused {
        return None;
    }
    let plane = plane_of(connection, cx);
    let plane = plane.as_ref().map(|plane| plane.read(cx));
    Some(match plane {
        Some(plane)
            if plane.holds_sign_in()
                || matches!(plane.sign_in_state(), SignIn::SignedIn { .. }) =>
        {
            OpenFailure::PlaneRefused
        }
        Some(plane)
            if matches!(
                plane.sign_in_state(),
                SignIn::Waiting { .. } | SignIn::Reading | SignIn::Finishing { .. }
            ) =>
        {
            OpenFailure::PlaneSigningIn
        }
        _ => OpenFailure::PlaneSignedOut,
    })
}

/// Where `session`'s graph lives, as its page names it.
pub fn place_of(session: &GraphSession, cx: &App) -> Place {
    let server = &session.connection.read(cx).server;
    match &server.cluster {
        Some(cluster) => Place::Cluster {
            plane: plane_of(session.connection.read(cx), cx)
                .map(|plane| plane.read(cx).name())
                .unwrap_or_else(|| graph_store::control_plane::plane_name(&cluster.route, false)),
        },
        None => Place::Server {
            host: graph_store::graph_list::server_name(&server.url),
            url: server.url.clone(),
        },
    }
}

/// What the page names `session`'s graph: its label in the graph list, else its id.
pub fn graph_name(session: &GraphSession, cx: &App) -> String {
    ConnectionRegistry::try_global(cx)
        .and_then(|registry| registry.read(cx).entry(&session.address).cloned())
        .and_then(|entry| entry.label)
        .unwrap_or_else(|| session.graph_id.clone())
}

/// Why `session`'s graph cannot be read now, when it cannot: a credential its connection lacks,
/// whatever was read, or what its schema read was answered.
pub fn open_failure_of(session: &GraphSession, cx: &App) -> Option<OpenFailure> {
    let connection = session.connection.read(cx);
    let refused = connection.state == ConnectionState::Unauthorized
        || session.schema_failure == Some(SchemaFailure::Unauthorized);
    if let Some(failure) = plane_failure(connection, refused, cx) {
        return Some(failure);
    }
    if let Some(prompt) = connection.sign_in_prompt() {
        return Some(OpenFailure::ServerSignIn {
            says: prompt.says,
            waiting: prompt.offers == Some(PromptAction::Cancel),
        });
    }
    if refused && connection.not_admitted() {
        return Some(OpenFailure::NotAdmitted);
    }
    if refused {
        return Some(match connection.refusal {
            Some(Unauthorized::TokenRefused) => OpenFailure::TokenRefused,
            Some(Unauthorized::TokenNotReceived) => OpenFailure::TokenNotReceived,
            _ => OpenFailure::TokenNeeded,
        });
    }
    if !matches!(session.schema, graph_store::Loadable::Failed(_)) {
        return None;
    }
    Some(match session.schema_failure? {
        SchemaFailure::Unauthorized => OpenFailure::TokenNeeded,
        SchemaFailure::NotAdmitted => OpenFailure::NotAdmitted,
        SchemaFailure::Forbidden => OpenFailure::Forbidden,
        SchemaFailure::NotFound => OpenFailure::NotFound {
            listed: connection.listed_graph_ids(),
        },
        SchemaFailure::Unreachable => OpenFailure::Unreachable {
            loopback: graph_client::is_loopback(&connection.server.url),
        },
        SchemaFailure::Other => OpenFailure::Unreadable,
    })
}

/// Whether `session`'s graph shows its page in place of a tab that reads it (`tab`), or in the
/// empty centre.
pub fn shows_page(session: &GraphSession, tab: bool, cx: &App) -> bool {
    open_failure_of(session, cx).is_some_and(|failure| !tab || failure.blocks_tabs())
}

/// The page of a graph that cannot be read, as a view of its own: its token field lives here, so
/// a keystroke in it draws this page alone (`docs/drawing.md`).
pub struct OpenFailureView {
    session: Entity<GraphSession>,
    token: Entity<Editor>,
    focus_handle: FocusHandle,
    /// The failure the field was last focused for: a refused token focuses it once.
    focused_for: Option<OpenFailure>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for OpenFailureView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl OpenFailureView {
    pub fn new(session: Entity<GraphSession>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let token = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Token", window, cx);
            editor.set_masked(true, cx);
            editor
        });
        let connection = session.read(cx).connection.clone();
        let mut subscriptions = vec![
            cx.observe(&session, |_, _, cx| cx.notify()),
            cx.observe(&connection, |_, _, cx| cx.notify()),
        ];
        if let Some(registry) = ConnectionRegistry::try_global(cx) {
            // A control plane signing in or out changes the page.
            for plane in registry.read(cx).control_planes.clone() {
                subscriptions.push(cx.observe(&plane, |_, _, cx| cx.notify()));
            }
        }
        Self {
            session,
            token,
            focus_handle: cx.focus_handle(),
            focused_for: None,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    /// The session this page is of.
    pub fn session(&self) -> &Entity<GraphSession> {
        &self.session
    }

    /// The page drawn now: what [`page`] says for the session's failure.
    pub fn page(&self, cx: &App) -> Option<Page> {
        let session = self.session.read(cx);
        let failure = open_failure_of(session, cx)?;
        Some(page(
            &failure,
            &graph_name(session, cx),
            &place_of(session, cx),
        ))
    }

    /// Keeps the token typed in Studio's keychain for the graph's server and connects with it
    /// (spec 053, Credentials): the one token store.
    pub fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let token = self.token.read(cx).text(cx);
        if token.trim().is_empty() {
            self.error = Some("Enter the token.".into());
            cx.notify();
            return;
        }
        let Some(registry) = ConnectionRegistry::try_global(cx) else {
            return;
        };
        let connection = self.session.read(cx).connection.clone();
        let kept = registry.update(cx, |registry, cx| {
            registry.keep_token(&connection, token, cx)
        });
        self.token
            .update(cx, |editor, cx| editor.set_text("", window, cx));
        self.error = None;
        self.focused_for = None;
        cx.spawn(async move |this, cx| {
            if let Err(error) = kept.await {
                this.update(cx, |this, cx| {
                    this.error = Some(error.into());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        cx.notify();
    }

    /// Runs `offer`.
    fn run(&mut self, offer: &Offer, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let connection = session.read(cx).connection.clone();
        match offer {
            Offer::SignInToPlane | Offer::SignInAsAnotherAccount => {
                if let Some(plane) = plane_of(connection.read(cx), cx) {
                    plane.update(cx, |plane, cx| plane.sign_in(cx));
                }
            }
            Offer::CancelPlaneSignIn => {
                if let Some(plane) = plane_of(connection.read(cx), cx) {
                    plane.update(cx, |plane, cx| plane.cancel_sign_in(cx));
                }
            }
            Offer::SignInToServer => connection.update(cx, |c, cx| c.sign_in(cx)),
            Offer::CancelServerSignIn => connection.update(cx, |c, cx| c.cancel_sign_in(cx)),
            Offer::Connect => self.connect(window, cx),
            Offer::TryAgain => session.update(cx, |session, cx| {
                session.connection.update(cx, |c, cx| c.connect(cx));
                session.reload_schema(cx)
            }),
            Offer::OpenListed(graph) => {
                let link = graph_link(&connection.read(cx).server.url, graph);
                window.dispatch_action(
                    Box::new(studio_actions::workspace::OpenLink { url: link }),
                    cx,
                )
            }
            Offer::OpenGraph => {
                window.dispatch_action(Box::new(studio_actions::workspace::OpenGraph), cx)
            }
            Offer::TokenField { .. } => {}
        }
    }

    fn render_offer(&self, index: usize, offer: &Offer, cx: &mut Context<Self>) -> AnyElement {
        let run = {
            let offer = offer.clone();
            cx.listener(move |this, _, window, cx| this.run(&offer, window, cx))
        };
        match offer {
            Offer::TokenField { .. } => studio_ui::ds::field_frame(self.error.is_some(), cx)
                .w(px(studio_ui::ds::size::NAV * 1.5))
                .debug_selector(|| "open-failure-token".into())
                .child(studio_ui::ds::field_input(self.token.clone()))
                .into_any_element(),
            Offer::OpenListed(graph) => {
                studio_ui::ds::button(("open-listed-graph", index), graph.clone())
                    .style(ButtonStyle::Subtle)
                    .start_icon(Icon::new(IconName::Folder))
                    .on_click(run)
                    .into_any_element()
            }
            other => {
                let (label, style) = label_of(other);
                let id: SharedString = match other {
                    Offer::OpenGraph => "open-another-graph".into(),
                    _ => format!("open-failure-action-{index}").into(),
                };
                studio_ui::ds::button(id, label)
                    .style(style)
                    .on_click(run)
                    .into_any_element()
            }
        }
    }
}

impl Render for OpenFailureView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(failure) = open_failure_of(self.session.read(cx), cx) else {
            return div().into_any_element();
        };
        // A refused token puts the keyboard in the field, once for each refusal.
        let focuses = matches!(failure, OpenFailure::TokenRefused);
        if focuses && self.focused_for.as_ref() != Some(&failure) {
            window.focus(&self.token.focus_handle(cx), cx);
            self.focused_for = Some(failure.clone());
        } else if !focuses {
            self.focused_for = None;
        }
        let session = self.session.read(cx);
        let page = page(&failure, &graph_name(session, cx), &place_of(session, cx));
        let listed: Vec<AnyElement> = page
            .offers
            .iter()
            .enumerate()
            .filter(|(_, offer)| matches!(offer, Offer::OpenListed(_)))
            .map(|(index, offer)| self.render_offer(index, offer, cx))
            .collect();
        let actions: Vec<AnyElement> = page
            .offers
            .iter()
            .enumerate()
            .filter(|(_, offer)| !matches!(offer, Offer::OpenListed(_)))
            .map(|(index, offer)| self.render_offer(index, offer, cx))
            .collect();
        layout(&page, listed, actions, self.error.clone())
            .key_context("OpenFailure")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                if this.token.focus_handle(cx).is_focused(window) {
                    this.connect(window, cx);
                }
            }))
            .into_any_element()
    }
}

/// How a page is laid out: its icon and title, its line, the graphs it offers, then its actions
/// and what the last one said. The page and its specimens share it.
fn layout(
    page: &Page,
    listed: Vec<AnyElement>,
    actions: Vec<AnyElement>,
    error: Option<SharedString>,
) -> Div {
    studio_ui::ds::empty_state(page.icon, page.title.clone())
        .debug_selector(|| "open-failure".into())
        .child(studio_ui::ds::state_detail(page.text.clone()))
        .children((!listed.is_empty()).then(|| {
            h_flex()
                .flex_wrap()
                .justify_center()
                .gap(px(studio_ui::ds::space::SM))
                .children(listed)
        }))
        .child(
            h_flex()
                .flex_wrap()
                .justify_center()
                .gap(px(studio_ui::ds::space::SM))
                .children(actions),
        )
        .children(error.map(studio_ui::ds::text::error))
}

/// `page` as the design gallery shows it: laid out as a graph's page is, its offers drawn and
/// inert.
pub fn specimen(page: &Page, cx: &App) -> AnyElement {
    let mut listed = Vec::new();
    let mut actions = Vec::new();
    for (index, offer) in page.offers.iter().enumerate() {
        let drawn = match offer {
            Offer::TokenField { focused } => studio_ui::ds::field_frame(false, cx)
                .w(px(studio_ui::ds::size::NAV * 1.5))
                .when(*focused, |field| {
                    field.border_color(studio_ui::ds::surface::accent(cx))
                })
                .child(studio_ui::ds::text::muted("Token"))
                .into_any_element(),
            Offer::OpenListed(graph) => {
                studio_ui::ds::button(("specimen-listed", index), graph.clone())
                    .style(ButtonStyle::Subtle)
                    .start_icon(Icon::new(IconName::Folder))
                    .into_any_element()
            }
            other => {
                let (label, style) = label_of(other);
                studio_ui::ds::button(("specimen-offer", index), label)
                    .style(style)
                    .into_any_element()
            }
        };
        if matches!(offer, Offer::OpenListed(_)) {
            listed.push(drawn);
        } else {
            actions.push(drawn);
        }
    }
    layout(page, listed, actions, None).into_any_element()
}

/// A button offer's label and style.
fn label_of(offer: &Offer) -> (&'static str, ButtonStyle) {
    match offer {
        Offer::SignInToPlane | Offer::SignInToServer => ("Sign in", ButtonStyle::Filled),
        Offer::SignInAsAnotherAccount => ("Sign in with another account", ButtonStyle::Filled),
        Offer::CancelPlaneSignIn | Offer::CancelServerSignIn => ("Cancel", ButtonStyle::Outlined),
        Offer::Connect => ("Connect", ButtonStyle::Filled),
        Offer::TryAgain => ("Try again", ButtonStyle::Filled),
        Offer::OpenGraph => ("Open a graph…", ButtonStyle::Outlined),
        Offer::TokenField { .. } | Offer::OpenListed(_) => ("", ButtonStyle::Subtle),
    }
}

/// The graphs a server listed, without the one that would not open: the page says what the
/// server has and offers it, and the graph it just refused is neither.
fn others(listed: &[String], graph: &str) -> Vec<String> {
    listed
        .iter()
        .filter(|id| id.as_str() != graph)
        .cloned()
        .collect()
}

/// The line under "No graph named …": what the server says it has. `listed` is the server's
/// own answer ([`Connection::listed_graph_ids`]), `None` when it lists nothing to this
/// credential. An id Studio only remembers is not in it: before, the graph that was missing,
/// remembered when it was asked for, was named as one the server has and offered again.
fn it_has(listed: Option<&[String]>, missing: &str) -> String {
    let Some(listed) = listed else {
        return "This server does not list its graphs. Check the id.".to_owned();
    };
    let others = others(listed, missing);
    if listed.is_empty() {
        "This server lists no graphs.".to_owned()
    } else if others.is_empty() {
        "This server lists no other graph.".to_owned()
    } else {
        format!("It has: {}.", others.join(", "))
    }
}

/// An `omnigraph-studio://graph` link to `graph` on the server at `url`, which opens it as a
/// link does.
fn graph_link(url: &str, graph: &str) -> String {
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("server", url)
        .append_pair("graph", graph)
        .finish();
    format!("omnigraph-studio://graph?{query}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page for a missing graph says what the server listed, and never the graph that is
    /// missing: Studio remembers it once it is asked for, but the server does not have it.
    #[test]
    fn a_missing_graph_is_not_said_to_be_on_the_server() {
        let listed = ["knowledge".to_owned(), "notes".to_owned()];
        assert_eq!(
            it_has(Some(&listed), "knowlege"),
            "It has: knowledge, notes."
        );
        assert_eq!(others(&listed, "knowlege"), ["knowledge", "notes"]);

        // A server that lists a graph it then cannot find names the others alone.
        assert_eq!(it_has(Some(&listed), "notes"), "It has: knowledge.");
        assert_eq!(others(&listed, "notes"), ["knowledge"]);
        let only = ["notes".to_owned()];
        assert_eq!(
            it_has(Some(&only), "notes"),
            "This server lists no other graph."
        );
        assert!(others(&only, "notes").is_empty());

        assert_eq!(
            it_has(Some(&[]), "knowlege"),
            "This server lists no graphs."
        );
        assert_eq!(
            it_has(None, "knowlege"),
            "This server does not list its graphs. Check the id."
        );
    }

    #[test]
    fn a_graph_link_carries_its_server_encoded() {
        assert_eq!(
            graph_link("http://127.0.0.1:8787", "knowledge"),
            "omnigraph-studio://graph?server=http%3A%2F%2F127.0.0.1%3A8787&graph=knowledge"
        );
    }
}

#[cfg(test)]
mod page_tests {
    use std::sync::Arc;

    use gpui::{TestAppContext, VisualTestContext};
    use graph_store::graph_list::{Address, At, Entry, GraphList, Origin};
    use graph_store::operator_file::OperatorFile;
    use graph_store::{ClusterIdentity, Connection};

    use super::*;

    const CLOUD: &str = "https://platform.omnigraph.dev";

    fn cluster() -> ClusterIdentity {
        ClusterIdentity {
            route: CLOUD.into(),
            organization: "org_1".into(),
            cluster_id: "01M5MD5TK0BBQHX7FPTXD8RQX7".into(),
            incarnation: "01I".into(),
        }
    }

    /// A registry holding the default control plane, Omnigraph Cloud, signed out, and a graph
    /// list with the cluster graph `gtm` and the server graph `gtm` on 127.0.0.1:8443.
    fn studio(cx: &mut TestAppContext) -> Entity<ConnectionRegistry> {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            editor::init(cx);
        });
        let mut list = GraphList::new();
        let mut on_cluster = Entry::new(
            Address::new(At::Cluster(cluster()), "gtm"),
            Origin::ControlPlane,
        );
        on_cluster.endpoint = Some("https://gtm.graphs.example".into());
        list.add(on_cluster);
        list.add(Entry::new(
            Address::server("http://127.0.0.1:8443", "gtm").unwrap(),
            Origin::Manual,
        ));
        let http = http_client::FakeHttpClient::with_404_response();
        let registry = cx.update(|cx| {
            ConnectionRegistry::init_with_for_tests(
                http,
                Arc::new(graph_store::sign_in::MemoryKeychain::default()),
                list,
                OperatorFile::default(),
                cx,
            )
        });
        registry.update(cx, |registry, cx| {
            registry.hold_cloud_for_tests(CLOUD, cx);
        });
        registry
    }

    /// The session of `address`'s graph, its connection refused (`refusal`).
    fn refused(
        registry: &Entity<ConnectionRegistry>,
        address: &Address,
        refusal: Option<Unauthorized>,
        cx: &mut TestAppContext,
    ) -> Entity<GraphSession> {
        let connection = registry
            .update(cx, |registry, cx| registry.connection_for(address, cx))
            .unwrap();
        let session = cx.new(|cx| {
            GraphSession::parked(connection.clone(), address.graph.clone(), "main".into(), cx)
        });
        set_refused(&connection, refusal, cx);
        session
    }

    fn set_refused(
        connection: &Entity<Connection>,
        refusal: Option<Unauthorized>,
        cx: &mut TestAppContext,
    ) {
        connection.update(cx, |connection, cx| {
            connection.state = ConnectionState::Unauthorized;
            connection.refusal = refusal;
            cx.notify();
        });
    }

    /// The page drawn for `session`, read from its view in a window, and whether the token field
    /// has the keyboard.
    fn drawn(session: &Entity<GraphSession>, cx: &mut TestAppContext) -> (Page, bool) {
        let session = session.clone();
        let (view, cx): (Entity<OpenFailureView>, &mut VisualTestContext) =
            cx.add_window_view(|window, cx| OpenFailureView::new(session, window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let view = view.read(cx);
            (
                view.page(cx).expect("a page"),
                view.token.focus_handle(cx).is_focused(window),
            )
        })
    }

    /// A cluster's graph, its control plane signed out: the page asks for that sign-in, names
    /// the graph and Omnigraph Cloud, never the cluster's id, and offers no token.
    #[gpui::test]
    fn a_cluster_graph_asks_for_its_control_planes_sign_in(cx: &mut TestAppContext) {
        let registry = studio(cx);
        let session = refused(
            &registry,
            &Address::new(At::Cluster(cluster()), "gtm"),
            Some(Unauthorized::TokenNeeded),
            cx,
        );
        let (page, _) = drawn(&session, cx);
        assert_eq!(page.title, "Sign in to Omnigraph Cloud to open gtm");
        assert_eq!(
            page.text,
            "gtm is in a cluster Omnigraph Cloud runs. Studio reaches it with your Omnigraph \
             Cloud account."
        );
        assert_eq!(page.offers, [Offer::SignInToPlane, Offer::OpenGraph]);
        assert!(!page.title.contains("01M5MD5TK0BBQHX7FPTXD8RQX7"));
    }

    /// A cluster's graph refused while its control plane holds a sign-in: the account is
    /// refused, and another account is offered, not a token.
    #[gpui::test]
    fn a_signed_in_account_the_cluster_refuses_is_said_so(cx: &mut TestAppContext) {
        let registry = studio(cx);
        let plane = registry.read_with(cx, |registry, cx| registry.plane_at(CLOUD, cx).unwrap());
        plane.update(cx, |plane, cx| {
            plane.signed_in_for_test(Vec::new(), Vec::new(), cx)
        });
        let session = refused(
            &registry,
            &Address::new(At::Cluster(cluster()), "gtm"),
            Some(Unauthorized::TokenRefused),
            cx,
        );
        let (page, _) = drawn(&session, cx);
        assert_eq!(page.title, "Your Omnigraph Cloud account can't open gtm");
        assert_eq!(
            page.offers,
            [Offer::SignInAsAnotherAccount, Offer::OpenGraph]
        );
    }

    /// A server's graph with no token kept: the page names the graph and the server's host and
    /// port, and the token field and Connect are on it.
    #[gpui::test]
    fn a_server_with_no_token_kept_asks_for_one_on_the_page(cx: &mut TestAppContext) {
        let registry = studio(cx);
        let session = refused(
            &registry,
            &Address::server("http://127.0.0.1:8443", "gtm").unwrap(),
            Some(Unauthorized::TokenNeeded),
            cx,
        );
        let (page, focused) = drawn(&session, cx);
        assert_eq!(page.title, "gtm on 127.0.0.1:8443 needs a token");
        assert_eq!(
            page.offers,
            [
                Offer::TokenField { focused: false },
                Offer::Connect,
                Offer::OpenGraph
            ]
        );
        assert!(!page.text.contains("Update token"));
        assert!(!focused);
    }

    /// A server that refused the token kept: the field is on the page with the keyboard in it,
    /// with Connect; what is typed there is kept in Studio's one keychain item for the server.
    #[gpui::test]
    fn a_refused_token_is_asked_for_again_with_the_keyboard_in_the_field(cx: &mut TestAppContext) {
        let registry = studio(cx);
        let session = refused(
            &registry,
            &Address::server("http://127.0.0.1:8443", "gtm").unwrap(),
            Some(Unauthorized::TokenRefused),
            cx,
        );
        let (page, focused) = drawn(&session, cx);
        assert_eq!(page.title, "The token for 127.0.0.1:8443 was refused");
        assert_eq!(page.text, "The server refused the saved token.");
        assert_eq!(
            page.offers,
            [Offer::TokenField { focused: true }, Offer::Connect]
        );
        assert!(focused, "the keyboard is in the field");
    }

    /// The other cases fit the same value: a token sent and never received, a server's own
    /// sign-in, an account not admitted, a policy's refusal; each title, line and offer comes from
    /// it.
    #[gpui::test]
    fn the_other_cases_come_from_the_same_value(cx: &mut TestAppContext) {
        let registry = studio(cx);
        let address = Address::server("http://127.0.0.1:8443", "gtm").unwrap();
        let session = refused(
            &registry,
            &address,
            Some(Unauthorized::TokenNotReceived),
            cx,
        );
        let (page, _) = drawn(&session, cx);
        assert_eq!(page.title, "127.0.0.1:8443 received no token");
        assert_eq!(page.offers, [Offer::TryAgain, Offer::OpenGraph]);

        let connection = session.read_with(cx, |session, _| session.connection.clone());
        connection.update(cx, |connection, _| {
            connection.refusal = Some(Unauthorized::TokenNeeded);
            connection.sign_in = SignIn::Offered {
                service: "id.example".into(),
                why: None,
            };
        });
        let (page, _) = drawn(&session, cx);
        assert_eq!(page.title, "Sign in to 127.0.0.1:8443 to open gtm");
        assert_eq!(page.offers, [Offer::SignInToServer, Offer::OpenGraph]);

        connection.update(cx, |connection, _| {
            connection.sign_in = SignIn::NotOffered;
            connection.state = ConnectionState::Ready;
        });
        for (failure, title) in [
            (
                SchemaFailure::NotAdmitted,
                "127.0.0.1:8443 has not admitted this account",
            ),
            (SchemaFailure::Forbidden, "This account may not read gtm"),
        ] {
            session.update(cx, |session, _| {
                session.schema = graph_store::Loadable::Failed("refused".into());
                session.schema_failure = Some(failure);
            });
            let (page, _) = drawn(&session, cx);
            assert_eq!(page.title, title);
            assert_eq!(page.offers, [Offer::OpenGraph]);
        }
    }
}
