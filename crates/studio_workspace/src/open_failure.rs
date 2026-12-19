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

use control_client::{ControlError, Remedy};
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
    /// A managed cluster, named by the control plane that runs it (`plane`: Omnigraph Cloud for
    /// the default one, else its host) and by its organization's name. Its route and ids go only
    /// into an access request, which an admin reads: the page never shows them.
    Cluster {
        plane: String,
        route: String,
        organization: String,
        organization_id: String,
        cluster: String,
    },
    /// A server, by its host and a port that is not the scheme's default.
    Server { host: String, url: String },
}

impl Place {
    fn name(&self) -> &str {
        match self {
            Self::Cluster { plane, .. } => plane,
            Self::Server { host, .. } => host,
        }
    }

    /// Where a credential is refused, as the person knows it: a cluster's organization on its
    /// control plane ("until-labs on Omnigraph Cloud"), a server's host.
    fn whose(&self) -> String {
        match self {
            Self::Cluster {
                plane,
                organization,
                ..
            } => format!("{organization} on {plane}"),
            Self::Server { host, .. } => host.clone(),
        }
    }

    /// Who grants access there: a cluster's organization, a server's host.
    fn granter(&self) -> &str {
        match self {
            Self::Cluster { organization, .. } => organization,
            Self::Server { host, .. } => host,
        }
    }
}

/// Whose credential a server refused, as the page speaks of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Holder {
    /// A person's sign-in, a control plane's or the server's own: spoken to as "you", and named
    /// by what the sign-in calls them when it says ([`ControlPlane::account_name`]), never by an
    /// id.
    Person { name: Option<String> },
    /// A token: "this token".
    Token,
}

/// Why a graph cannot be read now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenFailure {
    /// A cluster's control plane holds no sign-in, so it gives the cluster no data token.
    PlaneSignedOut,
    /// The control plane's sign-in is under way in the browser.
    PlaneSigningIn,
    /// The control plane's sign-in could not start, or did not go through: `why`, as the sign-in
    /// said it, the control plane called by its name ([`plane_words`]).
    PlaneSignInFailed { why: String },
    /// The server or cluster knows the credential and refuses it this graph: its policy refuses
    /// the graph (a 403), it admits no one for the credential, or a control plane holding a
    /// sign-in gives this account nothing for the cluster. `principal`, whom the server resolved
    /// the credential to, when it said; `readable`, the server's other graphs the credential may
    /// read, once asked ([`Connection::read_readable_graphs`]), and none when it is refused
    /// everywhere there.
    NoAccess {
        holder: Holder,
        principal: Option<String>,
        readable: Vec<String>,
    },
    /// The cluster's control plane, holding a sign-in, refused it a data token: `refusal` as it
    /// came, which says what it is and who can end it ([`ControlError::remedy`]). `holder`, the
    /// signed-in person, for an access request.
    PlaneRefused {
        refusal: ControlError,
        holder: Holder,
    },
    /// The server offers a sign-in of its own (spec 016), not yet held: `says` is what the
    /// connection says of it, `waiting` while the browser is open.
    ServerSignIn { says: String, waiting: bool },
    /// The server needs a token, and Studio keeps none for it.
    TokenNeeded,
    /// The server refused the token Studio sent.
    TokenRefused,
    /// Studio sent a token the server never received.
    TokenNotReceived,
    /// The server has no such graph; `listed`, the ones it said it has.
    NotFound { listed: Option<Vec<String>> },
    /// The server answered that it cannot serve now, and to try again.
    Unavailable,
    /// The server answered that the graph must be recovered by its operator first.
    NeedsRecovery,
    /// The server did not answer.
    Unreachable { loopback: bool },
    /// The server's answer could not be read.
    Unreadable,
}

impl OpenFailure {
    /// Whose access an admin would grant, and whom the server resolved them to: what an access
    /// request names ([`access_request`]).
    pub fn access_holder(&self) -> Option<(&Holder, Option<&str>)> {
        match self {
            Self::NoAccess {
                holder, principal, ..
            } => Some((holder, principal.as_deref())),
            Self::PlaneRefused { holder, .. } => Some((holder, None)),
            _ => None,
        }
    }

    /// Whether it refuses every read of the graph, so it shows in place of the tabs too.
    fn blocks_tabs(&self) -> bool {
        matches!(
            self,
            Self::PlaneSignedOut
                | Self::PlaneSigningIn
                | Self::PlaneSignInFailed { .. }
                | Self::NoAccess { .. }
                | Self::PlaneRefused { .. }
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
    /// Starts it again, after one that could not start or did not go through: "Try again".
    TrySignInAgain,
    /// Signs in again as another account: to the control plane, or to the server's own sign-in.
    SignInAsAnotherAccount,
    /// Copies a request for access an admin can act on ([`access_request`]).
    CopyAccessRequest,
    /// Ends the control plane's sign-in waiting for the browser.
    CancelPlaneSignIn,
    /// Starts the server's own sign-in (spec 016).
    SignInToServer,
    /// Ends the server's sign-in waiting for the browser.
    CancelServerSignIn,
    /// The token field and Connect beside it, which keeps the token typed and connects with it:
    /// one offer, so the two are one row ([`studio_ui::ds::field_row`]). The keyboard is in the
    /// field when `focused`.
    Token { focused: bool },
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

impl Page {
    /// Whether it holds a field row (the token with Connect): then its
    /// buttons are a control's height and corner too, so the page has one of each.
    pub fn holds_fields(&self) -> bool {
        self.offers
            .iter()
            .any(|offer| matches!(offer, Offer::Token { .. }))
    }
}

/// An offer's button on a page: a control button where the page holds a field row
/// ([`Page::holds_fields`]), else the pill a labelled button is.
fn offer_button(button: studio_ui::ds::Button, fields: bool) -> studio_ui::ds::Button {
    if fields {
        studio_ui::ds::control_button(button)
    } else {
        button
    }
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
        OpenFailure::PlaneSignedOut
        | OpenFailure::PlaneSigningIn
        | OpenFailure::PlaneSignInFailed { .. } => {
            let mut page = sign_in_page(failure, at, Some(graph))
                .expect("a page for each state of a control plane's sign-in");
            page.offers.push(Offer::OpenGraph);
            page
        }
        OpenFailure::NoAccess {
            holder, readable, ..
        } => {
            let whose = place.whose();
            let granter = place.granter();
            let (title, text) = match holder {
                Holder::Person { name } => (
                    format!("You don't have access to {graph}"),
                    format!(
                        "You're signed in to {whose}{}. Ask an admin of {granter} to grant you \
                         access.",
                        name.as_deref()
                            .map(|name| format!(" as {name}"))
                            .unwrap_or_default()
                    ),
                ),
                Holder::Token => (
                    format!("This token doesn't have access to {graph}"),
                    format!(
                        "{whose} accepts the token and does not let it read {graph}. Ask an \
                         admin of {granter} to grant it access."
                    ),
                ),
            };
            let mut offers: Vec<Offer> = readable
                .iter()
                .take(GRAPHS_OFFERED)
                .cloned()
                .map(Offer::OpenListed)
                .collect();
            offers.push(Offer::CopyAccessRequest);
            if matches!(holder, Holder::Person { .. }) {
                offers.push(Offer::SignInAsAnotherAccount);
            }
            offers.push(Offer::OpenGraph);
            page(IconName::UserCheck, title, text, offers)
        }
        OpenFailure::PlaneRefused { refusal, .. } => {
            let organization = place.granter();
            let says = refusal.says(organization);
            let (who, offers) = match refusal.remedy() {
                Remedy::SignIn => (String::new(), vec![Offer::SignInToPlane]),
                Remedy::AnotherAccount => (String::new(), vec![Offer::SignInAsAnotherAccount]),
                Remedy::OrganizationAdmin => (
                    format!(" An admin of {organization} can grant it."),
                    vec![Offer::CopyAccessRequest],
                ),
                Remedy::PlaneOperator => (
                    format!(" Only {at}'s operator can change this."),
                    vec![Offer::TryAgain],
                ),
                Remedy::TryAgain => (String::new(), vec![Offer::TryAgain]),
                Remedy::Gone => (String::new(), Vec::new()),
            };
            let mut offers = offers;
            offers.push(Offer::OpenGraph);
            let title = if refusal.is_passing() {
                format!("{at} can't give Studio access to {graph} right now")
            } else {
                format!("{at} did not give Studio access to {graph}")
            };
            page(IconName::UserCheck, title, format!("{says}.{who}"), offers)
        }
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
            "Its operator gives you one. Studio keeps it in your keychain, for this address only."
                .to_owned(),
            vec![Offer::Token { focused: false }, Offer::OpenGraph],
        ),
        OpenFailure::TokenRefused => page(
            IconName::UserCheck,
            format!("The token for {at} was refused"),
            "Paste a new one, or ask its operator for one.".to_owned(),
            vec![Offer::Token { focused: true }],
        ),
        OpenFailure::TokenNotReceived => page(
            IconName::UserCheck,
            format!("{at} received no token"),
            "Studio sent one, and the server did not receive it: something between them, such \
             as a proxy, may drop it."
                .to_owned(),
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
        OpenFailure::Unavailable => page(
            IconName::Server,
            format!("{at} can't serve {graph} right now"),
            "It said to try again shortly.".to_owned(),
            vec![Offer::TryAgain, Offer::OpenGraph],
        ),
        OpenFailure::NeedsRecovery => page(
            IconName::Server,
            format!("{graph} needs recovery"),
            format!(
                "{at} said {graph} must be recovered before it can be read. Its operator recovers \
                 it; trying again before that does not help."
            ),
            vec![Offer::OpenGraph],
        ),
        OpenFailure::Unreadable => page(
            IconName::Server,
            format!("Studio could not read the schema of {graph}"),
            "The server's answer could not be read.".to_owned(),
            vec![Offer::TryAgain, Offer::OpenGraph],
        ),
    }
}

/// What a control plane's sign-in says and offers while Studio holds none for it, wherever it is
/// asked for: on the page of a graph in one of its clusters (`graph`), and on the palette's own
/// row for the control plane (no graph: its clusters are what the sign-in lists). One place, so
/// the two cannot word a state differently. `None` for a failure that is not a sign-in's
/// ([`plane_sign_in`] gives only these).
pub fn sign_in_page(failure: &OpenFailure, plane: &str, graph: Option<&str>) -> Option<Page> {
    let page = |title: String, text: String, offer: Offer| Page {
        icon: IconName::UserCheck,
        title,
        text,
        offers: vec![offer],
    };
    Some(match failure {
        OpenFailure::PlaneSignedOut => page(
            match graph {
                Some(graph) => format!("Sign in to {plane} to open {graph}"),
                None => format!("Sign in to {plane}"),
            },
            match graph {
                Some(graph) => format!(
                    "{graph} is in a cluster {plane} runs. Studio reaches it with your {plane} \
                     account."
                ),
                None => format!(
                    "Signs in to {plane} in your browser: its organizations' clusters are then \
                     listed."
                ),
            },
            Offer::SignInToPlane,
        ),
        OpenFailure::PlaneSigningIn => page(
            format!("Signing in to {plane}"),
            match graph {
                Some(graph) => {
                    format!("Finish signing in in your browser. {graph} opens once you have.")
                }
                None => "Finish signing in in your browser. Its organizations' clusters are \
                         listed once you have."
                    .to_owned(),
            },
            Offer::CancelPlaneSignIn,
        ),
        OpenFailure::PlaneSignInFailed { why } => page(
            format!("Could not sign in to {plane}"),
            why.clone(),
            Offer::TrySignInAgain,
        ),
        _ => return None,
    })
}

/// How `plane`'s sign-in stands while Studio holds none for it: signed out, under way in the
/// browser, or one that could not start or did not go through, with its reason. `None` once a
/// sign-in is held. The one decision a graph's page ([`plane_failure`]) and the palette's Graphs
/// scope (a cluster graph's row, the control plane's own sign-in row) both ask.
pub fn plane_sign_in(plane: &ControlPlane) -> Option<OpenFailure> {
    let failed = |why: &str| OpenFailure::PlaneSignInFailed {
        why: plane_words(why, plane.is_default()),
    };
    match plane.sign_in_state() {
        // Under way, whatever was held before: signing in as another account too.
        SignIn::Reading | SignIn::Waiting { .. } | SignIn::Finishing { .. } => {
            Some(OpenFailure::PlaneSigningIn)
        }
        _ if plane.holds_sign_in() => None,
        SignIn::SignedIn { .. } => None,
        SignIn::Unavailable(refusal) => Some(failed(&refusal.why)),
        SignIn::Offered { why: Some(why), .. } => Some(failed(why)),
        SignIn::Offered { why: None, .. } | SignIn::NotOffered => Some(OpenFailure::PlaneSignedOut),
    }
}

/// What a sign-in that could not start says, with the control plane called by its name: the
/// reason is worded for any server (`oauth_client`), and here the server is Omnigraph Cloud, or
/// another control plane.
pub fn plane_words(why: &str, cloud: bool) -> String {
    let (capital, lower) = if cloud {
        ("Omnigraph Cloud", "Omnigraph Cloud")
    } else {
        ("The control plane", "the control plane")
    };
    why.replace("The server", capital)
        .replace("the server", lower)
}

/// The request "Copy access request" copies: plain text an admin can act on, naming the graph
/// by its id, where it is (the cluster, its organization and control plane, or the server), and
/// whom to grant (the account, when the sign-in names it, and the principal the server resolved
/// the credential to). It holds no credential.
pub fn access_request(
    graph_id: &str,
    place: &Place,
    holder: &Holder,
    principal: Option<&str>,
) -> String {
    let mut lines = vec![
        match holder {
            Holder::Person { .. } => format!("Please grant me access to the graph {graph_id}."),
            Holder::Token => format!("Please grant this token access to the graph {graph_id}."),
        },
        String::new(),
        format!("Graph: {graph_id}"),
    ];
    match place {
        Place::Cluster {
            route,
            organization,
            organization_id,
            cluster,
            ..
        } => {
            lines.push(format!("Cluster: {cluster}"));
            lines.push(if organization == organization_id {
                format!("Organization: {organization_id}")
            } else {
                format!("Organization: {organization} ({organization_id})")
            });
            lines.push(format!("Control plane: {route}"));
        }
        Place::Server { url, .. } => lines.push(format!("Server: {url}")),
    }
    if let Holder::Person { name: Some(name) } = holder {
        lines.push(format!("Account: {name}"));
    }
    if let Some(principal) = principal {
        lines.push(format!("Principal: {principal}"));
    }
    lines.join("\n")
}

/// Whose credential `connection` sends: a cluster's is the person's control-plane sign-in, a
/// server's the person's when they signed in to it, else a token.
pub fn holder_of(connection: &Connection, cx: &App) -> Holder {
    if connection.server.source == ServerSource::ControlPlane {
        Holder::Person {
            name: plane_of(connection, cx).and_then(|plane| plane.read(cx).account_name()),
        }
    } else if connection.holds_sign_in() {
        Holder::Person {
            name: connection.account_name(),
        }
    } else {
        Holder::Token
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
    let refusal = connection
        .token_unread
        .as_ref()
        .and_then(|no| no.refusal.clone());
    Some(match plane {
        // Signing in, signed out, or a sign-in that failed: the sign-in decides, whatever the
        // last token's cause.
        Some(plane) if let Some(sign_in) = plane_sign_in(plane) => sign_in,
        // Signed in: why the control plane gave no data token, as it said it, not a guess.
        Some(plane) if let Some(refusal) = refusal => OpenFailure::PlaneRefused {
            refusal,
            holder: Holder::Person {
                name: plane.account_name(),
            },
        },
        // Signed in, given a token, and the cluster refused it: the account is refused the
        // whole cluster, so no graph there opens with it.
        Some(plane) => OpenFailure::NoAccess {
            holder: Holder::Person {
                name: plane.account_name(),
            },
            principal: None,
            readable: Vec::new(),
        },
        None => OpenFailure::PlaneSignedOut,
    })
}

/// Where `session`'s graph lives, as its page names it.
pub fn place_of(session: &GraphSession, cx: &App) -> Place {
    let server = &session.connection.read(cx).server;
    match &server.cluster {
        Some(cluster) => {
            let plane = plane_of(session.connection.read(cx), cx);
            let plane = plane.as_ref().map(|plane| plane.read(cx));
            Place::Cluster {
                plane: plane.map(ControlPlane::name).unwrap_or_else(|| {
                    graph_store::control_plane::plane_name(&cluster.route, false)
                }),
                route: cluster.route.clone(),
                organization: plane
                    .map(|plane| plane.organization_name(&cluster.organization))
                    .unwrap_or_else(|| cluster.organization.clone()),
                organization_id: cluster.organization.clone(),
                cluster: cluster.cluster_id.clone(),
            }
        }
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
    // The server refused the credential it knows: a 403 offers the other graphs it may read.
    let no_access = |readable: Vec<String>| OpenFailure::NoAccess {
        holder: holder_of(connection, cx),
        principal: session.actor().map(str::to_owned),
        readable: readable
            .into_iter()
            .filter(|graph| *graph != session.graph_id)
            .collect(),
    };
    if let Some(failure) = credential_failure(connection, refused, session.actor(), cx) {
        return Some(failure);
    }
    if !matches!(session.schema, graph_store::Loadable::Failed(_)) {
        return None;
    }
    Some(match session.schema_failure? {
        SchemaFailure::Unauthorized => OpenFailure::TokenNeeded,
        SchemaFailure::NotAdmitted => no_access(Vec::new()),
        SchemaFailure::Forbidden => no_access(
            connection
                .readable_graph_ids()
                .map(<[String]>::to_vec)
                .unwrap_or_default(),
        ),
        SchemaFailure::NotFound => OpenFailure::NotFound {
            listed: connection.listed_graph_ids(),
        },
        SchemaFailure::Unreachable => OpenFailure::Unreachable {
            loopback: graph_client::is_loopback(&connection.server.url),
        },
        SchemaFailure::Unavailable => OpenFailure::Unavailable,
        SchemaFailure::NeedsRecovery => OpenFailure::NeedsRecovery,
        SchemaFailure::Other => OpenFailure::Unreadable,
    })
}

/// The credential `connection` lacks, in spec 053's order: its control plane's sign-in for a
/// cluster, the sign-in the server offers, an account the server admits no one for, then a token.
/// `refused`: the server answered 401 to the credential sent; `principal`, whom it resolved it to.
fn credential_failure(
    connection: &Connection,
    refused: bool,
    principal: Option<&str>,
    cx: &App,
) -> Option<OpenFailure> {
    if let Some(failure) = plane_failure(connection, refused, cx) {
        return Some(failure);
    }
    if let Some(prompt) = connection.sign_in_prompt() {
        return Some(OpenFailure::ServerSignIn {
            says: prompt.says,
            waiting: prompt.offers == Some(PromptAction::Cancel),
        });
    }
    if !refused {
        return None;
    }
    if connection.not_admitted() {
        return Some(OpenFailure::NoAccess {
            holder: holder_of(connection, cx),
            principal: principal.map(str::to_owned),
            readable: Vec::new(),
        });
    }
    Some(match connection.refusal {
        Some(Unauthorized::TokenRefused) => OpenFailure::TokenRefused,
        Some(Unauthorized::TokenNotReceived) => OpenFailure::TokenNotReceived,
        _ => OpenFailure::TokenNeeded,
    })
}

/// Why no graph on `connection` can be read now, from the connection alone, before a graph on it
/// is opened: what the palette's Graphs scope marks a graph of the list with.
pub fn connection_failure(connection: &Connection, cx: &App) -> Option<OpenFailure> {
    let refused = connection.state == ConnectionState::Unauthorized;
    if let Some(failure) = credential_failure(connection, refused, None, cx) {
        return Some(failure);
    }
    match &connection.state {
        ConnectionState::Unreachable(_) => Some(OpenFailure::Unreachable {
            loopback: graph_client::is_loopback(&connection.server.url),
        }),
        ConnectionState::ContractMismatch { .. } | ConnectionState::Incompatible { .. } => {
            Some(OpenFailure::Unreadable)
        }
        _ => None,
    }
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
    /// The failure whose access request was copied: its button says so until the page changes.
    copied_for: Option<OpenFailure>,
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
            cx.observe(&session, |this, _, cx| {
                this.ask_readable(cx);
                cx.notify()
            }),
            cx.observe(&connection, |this, _, cx| {
                this.ask_readable(cx);
                cx.notify()
            }),
        ];
        if let Some(registry) = ConnectionRegistry::try_global(cx) {
            // A control plane signing in or out changes the page.
            for plane in registry.read(cx).control_planes.clone() {
                subscriptions.push(cx.observe(&plane, |_, _, cx| cx.notify()));
            }
        }
        let this = Self {
            session,
            token,
            focus_handle: cx.focus_handle(),
            focused_for: None,
            copied_for: None,
            error: None,
            _subscriptions: subscriptions,
        };
        this.ask_readable(cx);
        this
    }

    /// Asks which of the server's other graphs the credential may read, while its policy
    /// refuses it this one: the page offers those.
    fn ask_readable(&self, cx: &mut App) {
        let session = self.session.read(cx);
        if session.schema_failure == Some(SchemaFailure::Forbidden) {
            let connection = session.connection.clone();
            connection.update(cx, |connection, cx| connection.read_readable_graphs(cx));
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
            Offer::SignInToPlane | Offer::TrySignInAgain => {
                if let Some(plane) = plane_of(connection.read(cx), cx) {
                    plane.update(cx, |plane, cx| plane.sign_in(cx));
                }
            }
            // A cluster's account is its control plane's; a server's, its own sign-in's.
            Offer::SignInAsAnotherAccount => match plane_of(connection.read(cx), cx) {
                Some(plane) => plane.update(cx, |plane, cx| plane.sign_in(cx)),
                None => connection.update(cx, |c, cx| c.sign_in(cx)),
            },
            Offer::CopyAccessRequest => {
                let s = session.read(cx);
                if let Some(failure) = open_failure_of(s, cx)
                    && let Some((holder, principal)) = failure.access_holder()
                {
                    let request = access_request(&s.graph_id, &place_of(s, cx), holder, principal);
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(request));
                    self.copied_for = Some(failure);
                    cx.notify();
                }
            }
            Offer::CancelPlaneSignIn => {
                if let Some(plane) = plane_of(connection.read(cx), cx) {
                    plane.update(cx, |plane, cx| plane.cancel_sign_in(cx));
                }
            }
            Offer::SignInToServer => connection.update(cx, |c, cx| c.sign_in(cx)),
            Offer::CancelServerSignIn => connection.update(cx, |c, cx| c.cancel_sign_in(cx)),
            Offer::Token { .. } => self.connect(window, cx),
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
        }
    }

    fn render_offer(
        &self,
        index: usize,
        offer: &Offer,
        fields: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let run = {
            let offer = offer.clone();
            cx.listener(move |this, _, window, cx| this.run(&offer, window, cx))
        };
        match offer {
            Offer::Token { .. } => studio_ui::ds::field_row(
                studio_ui::ds::field_frame(self.error.is_some(), cx)
                    .debug_selector(|| "open-failure-token".into())
                    .child(studio_ui::ds::field_input(self.token.clone())),
                [studio_ui::ds::button("open-failure-connect", "Connect")
                    .style(ButtonStyle::Filled)
                    .on_click(run)],
            )
            .into_any_element(),
            Offer::OpenListed(graph) => offer_button(
                studio_ui::ds::button(("open-listed-graph", index), graph.clone())
                    .style(ButtonStyle::Subtle)
                    .start_icon(Icon::new(IconName::Folder))
                    .on_click(run),
                fields,
            )
            .into_any_element(),
            other => {
                let (mut label, style) = label_of(other);
                let id: SharedString = match other {
                    Offer::OpenGraph => "open-another-graph".into(),
                    Offer::CopyAccessRequest => "copy-access-request".into(),
                    _ => format!("open-failure-action-{index}").into(),
                };
                let copied = matches!(other, Offer::CopyAccessRequest)
                    && self.copied_for.is_some()
                    && self.copied_for == open_failure_of(self.session.read(cx), cx);
                if copied {
                    label = "Copied";
                }
                offer_button(
                    studio_ui::ds::button(id, label)
                        .style(style)
                        .when(copied, |button| {
                            button.start_icon(Icon::new(IconName::Check))
                        })
                        .on_click(run),
                    fields,
                )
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
        let fields = page.holds_fields();
        let drawn = Drawn::of(&page, |index, offer| {
            self.render_offer(index, offer, fields, cx)
        });
        layout(&page, drawn, self.error.clone())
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

/// A page's offers drawn, by where they sit: the graphs it offers, its field rows (the token
/// with Connect), each on a line of its own at a control's height, and its
/// buttons, together on one line.
struct Drawn {
    listed: Vec<AnyElement>,
    rows: Vec<AnyElement>,
    actions: Vec<AnyElement>,
}

impl Drawn {
    fn of(page: &Page, mut draw: impl FnMut(usize, &Offer) -> AnyElement) -> Self {
        let mut drawn = Self {
            listed: Vec::new(),
            rows: Vec::new(),
            actions: Vec::new(),
        };
        for (index, offer) in page.offers.iter().enumerate() {
            let element = draw(index, offer);
            match offer {
                Offer::OpenListed(_) => drawn.listed.push(element),
                Offer::Token { .. } => drawn.rows.push(element),
                _ => drawn.actions.push(element),
            }
        }
        drawn
    }
}

/// How a page is laid out: its icon and title, its line, the graphs it offers, its field rows,
/// then its buttons and what the last one said. The page and its specimens share it.
fn layout(page: &Page, drawn: Drawn, error: Option<SharedString>) -> Div {
    let Drawn {
        listed,
        rows,
        actions,
    } = drawn;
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
        .children((!rows.is_empty()).then(|| {
            v_flex()
                .w(px(studio_ui::ds::size::NAV * 2.))
                .gap(px(studio_ui::ds::space::SM))
                .children(rows)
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
    let fields = page.holds_fields();
    let drawn = Drawn::of(page, |index, offer| match offer {
        Offer::Token { focused } => studio_ui::ds::field_row(
            studio_ui::ds::field_frame(false, cx)
                .when(*focused, |field| {
                    field.border_color(studio_ui::ds::surface::accent(cx))
                })
                .child(studio_ui::ds::text::muted("Token")),
            [
                studio_ui::ds::button(("specimen-connect", index), "Connect")
                    .style(ButtonStyle::Filled),
            ],
        )
        .into_any_element(),
        Offer::OpenListed(graph) => offer_button(
            studio_ui::ds::button(("specimen-listed", index), graph.clone())
                .style(ButtonStyle::Subtle)
                .start_icon(Icon::new(IconName::Folder)),
            fields,
        )
        .into_any_element(),
        other => {
            let (label, style) = label_of(other);
            offer_button(
                studio_ui::ds::button(("specimen-offer", index), label).style(style),
                fields,
            )
            .into_any_element()
        }
    });
    layout(page, drawn, None).into_any_element()
}

/// A button offer's label and style.
pub fn label_of(offer: &Offer) -> (&'static str, ButtonStyle) {
    match offer {
        Offer::SignInToPlane | Offer::SignInToServer => ("Sign in", ButtonStyle::Filled),
        Offer::SignInAsAnotherAccount => ("Sign in with another account", ButtonStyle::Outlined),
        Offer::CopyAccessRequest => ("Copy access request", ButtonStyle::Filled),
        Offer::CancelPlaneSignIn | Offer::CancelServerSignIn => ("Cancel", ButtonStyle::Outlined),
        Offer::Token { .. } => ("Connect", ButtonStyle::Filled),
        Offer::TryAgain | Offer::TrySignInAgain => ("Try again", ButtonStyle::Filled),
        Offer::OpenGraph => ("Open a graph…", ButtonStyle::Outlined),
        Offer::OpenListed(_) => ("", ButtonStyle::Subtle),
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

    fn cloud() -> Place {
        Place::Cluster {
            plane: "Omnigraph Cloud".into(),
            route: "https://platform.omnigraph.dev".into(),
            organization: "until-labs".into(),
            organization_id: "org_01".into(),
            cluster: "01M5MD5TK0BBQHX7FPTXD8RQX7".into(),
        }
    }

    fn server() -> Place {
        Place::Server {
            host: "127.0.0.1:8443".into(),
            url: "http://127.0.0.1:8443".into(),
        }
    }

    /// A person refused a graph is spoken to, named as the sign-in names them, told where they
    /// are signed in and whom to ask; the page never shows an id. A token is "this token".
    #[test]
    fn a_refused_person_is_spoken_to_and_a_refused_token_spoken_of() {
        let person = |name: Option<&str>| OpenFailure::NoAccess {
            holder: Holder::Person {
                name: name.map(str::to_owned),
            },
            principal: Some("principal:01M7".into()),
            readable: vec!["notes".into()],
        };
        let named = page(&person(Some("ada@example.com")), "strategy", &cloud());
        assert_eq!(named.title, "You don't have access to strategy");
        assert_eq!(
            named.text,
            "You're signed in to until-labs on Omnigraph Cloud as ada@example.com. Ask an admin \
             of until-labs to grant you access."
        );
        assert_eq!(
            named.offers,
            [
                Offer::OpenListed("notes".into()),
                Offer::CopyAccessRequest,
                Offer::SignInAsAnotherAccount,
                Offer::OpenGraph
            ]
        );
        for id in ["01M5MD5TK0BBQHX7FPTXD8RQX7", "org_01", "principal:01M7"] {
            assert!(
                !named.title.contains(id) && !named.text.contains(id),
                "{id}"
            );
        }
        let unnamed = page(&person(None), "strategy", &cloud());
        assert_eq!(
            unnamed.text,
            "You're signed in to until-labs on Omnigraph Cloud. Ask an admin of until-labs to \
             grant you access."
        );
        let on_server = page(&person(Some("ada")), "strategy", &server());
        assert_eq!(
            on_server.text,
            "You're signed in to 127.0.0.1:8443 as ada. Ask an admin of 127.0.0.1:8443 to grant \
             you access."
        );

        let token = page(
            &OpenFailure::NoAccess {
                holder: Holder::Token,
                principal: None,
                readable: Vec::new(),
            },
            "strategy",
            &server(),
        );
        assert_eq!(token.title, "This token doesn't have access to strategy");
        assert_eq!(
            token.text,
            "127.0.0.1:8443 accepts the token and does not let it read strategy. Ask an admin of \
             127.0.0.1:8443 to grant it access."
        );
        assert_eq!(token.offers, [Offer::CopyAccessRequest, Offer::OpenGraph]);
    }

    /// A data token the control plane refused shows its reason, and offers what its remedy
    /// needs: the operator's setting is never sent to the organization's admin, and a refused
    /// sign-in is never offered again as itself.
    #[test]
    fn a_control_planes_refusal_offers_what_ends_it() {
        let refused = |refusal| OpenFailure::PlaneRefused {
            refusal,
            holder: Holder::Person { name: None },
        };
        let forbidden = |kind: &str| {
            ControlError::Forbidden(Some(control_client::Problem {
                r#type: kind.into(),
                title: kind.into(),
                status: 403,
                detail: None,
                details_withheld: None,
            }))
        };
        let operator = page(
            &refused(forbidden("cluster_admission_missing")),
            "strategy",
            &cloud(),
        );
        assert_eq!(
            operator.text,
            "The control plane's operator has not let Omnigraph Studio open its clusters. Only \
             Omnigraph Cloud's operator can change this."
        );
        assert_eq!(operator.offers, [Offer::TryAgain, Offer::OpenGraph]);

        let member = page(
            &refused(forbidden("membership_required")),
            "strategy",
            &cloud(),
        );
        assert_eq!(
            member.text,
            "You are not a member of until-labs. An admin of until-labs can grant it."
        );
        assert_eq!(member.offers, [Offer::CopyAccessRequest, Offer::OpenGraph]);

        let unanswered = page(
            &refused(ControlError::Unavailable {
                status: None,
                why: "timed out".into(),
            }),
            "strategy",
            &cloud(),
        );
        assert!(
            unanswered.title.contains("right now"),
            "{}",
            unanswered.title
        );
        assert_eq!(unanswered.offers, [Offer::TryAgain, Offer::OpenGraph]);

        let sign_in = page(
            &refused(ControlError::SignInRefused(None)),
            "strategy",
            &cloud(),
        );
        assert_eq!(sign_in.text, "This control plane refused the sign-in.");
        assert_eq!(
            sign_in.offers,
            [Offer::SignInAsAnotherAccount, Offer::OpenGraph]
        );
        assert!(
            refused(ControlError::SignInRefused(None))
                .access_holder()
                .is_some()
        );
    }

    /// The access request names the graph by id, where it is, and whom to grant, in plain text.
    #[test]
    fn an_access_request_names_the_graph_the_place_and_the_principal() {
        assert_eq!(
            access_request(
                "strategy",
                &cloud(),
                &Holder::Person {
                    name: Some("ada@example.com".into())
                },
                Some("principal:01M7"),
            ),
            "Please grant me access to the graph strategy.\n\nGraph: strategy\nCluster: \
             01M5MD5TK0BBQHX7FPTXD8RQX7\nOrganization: until-labs (org_01)\nControl plane: \
             https://platform.omnigraph.dev\nAccount: ada@example.com\nPrincipal: principal:01M7"
        );
        assert_eq!(
            access_request("gtm", &server(), &Holder::Token, None),
            "Please grant this token access to the graph gtm.\n\nGraph: gtm\nServer: \
             http://127.0.0.1:8443"
        );
    }

    /// Try again is offered for what can pass by itself (a server that did not answer, an
    /// answer that could not be read), and never for a refusal, which a retry would meet again.
    #[test]
    fn only_what_can_pass_by_itself_offers_try_again() {
        let failures = [
            (OpenFailure::PlaneSignedOut, false),
            (OpenFailure::PlaneSigningIn, false),
            (
                OpenFailure::NoAccess {
                    holder: Holder::Token,
                    principal: None,
                    readable: Vec::new(),
                },
                false,
            ),
            (
                OpenFailure::ServerSignIn {
                    says: "Sign in.".into(),
                    waiting: false,
                },
                false,
            ),
            (OpenFailure::TokenNeeded, false),
            (OpenFailure::TokenRefused, false),
            (OpenFailure::TokenNotReceived, false),
            (OpenFailure::NotFound { listed: None }, false),
            (OpenFailure::Unavailable, true),
            (OpenFailure::NeedsRecovery, false),
            (OpenFailure::Unreachable { loopback: true }, true),
            (OpenFailure::Unreadable, true),
        ];
        for (failure, passes) in failures {
            for place in [cloud(), server()] {
                let offers = page(&failure, "gtm", &place).offers;
                assert_eq!(offers.contains(&Offer::TryAgain), passes, "{failure:?}");
            }
        }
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
        studio_with(http_client::FakeHttpClient::with_404_response(), cx)
    }

    /// [`studio`], its servers answered by `http`.
    fn studio_with(
        http: Arc<http_client::HttpClientWithUrl>,
        cx: &mut TestAppContext,
    ) -> Entity<ConnectionRegistry> {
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

    /// A control plane's sign-in that could not start is said on the page of a graph in one of
    /// its clusters, with its reason in the control plane's name and Try again; before, the
    /// page asked for the sign-in as if none had been tried. The palette's row for the control
    /// plane says the same words, from the same decision (spec 053, Corrections 37).
    #[gpui::test]
    fn a_sign_in_that_failed_is_said_with_its_reason(cx: &mut TestAppContext) {
        let registry = studio(cx);
        let session = refused(
            &registry,
            &Address::new(At::Cluster(cluster()), "gtm"),
            Some(Unauthorized::TokenNeeded),
            cx,
        );
        let plane = registry.read_with(cx, |registry, cx| registry.plane_at(CLOUD, cx).unwrap());
        plane.update(cx, |plane, cx| {
            plane.unavailable_for_test(
                "The server's sign-in details could not be read: the connection was refused.",
                cx,
            )
        });
        let (page, _) = drawn(&session, cx);
        assert_eq!(page.title, "Could not sign in to Omnigraph Cloud");
        assert_eq!(
            page.text,
            "Omnigraph Cloud's sign-in details could not be read: the connection was refused."
        );
        assert_eq!(page.offers, [Offer::TrySignInAgain, Offer::OpenGraph]);
        assert_eq!(label_of(&Offer::TrySignInAgain).0, "Try again");
        let state = plane
            .read_with(cx, |plane, _| plane_sign_in(plane))
            .expect("no sign-in is held");
        let row = sign_in_page(&state, "Omnigraph Cloud", None).expect("a sign-in's page");
        assert_eq!(row.text, page.text);
        assert_eq!(row.offers, [Offer::TrySignInAgain]);
        // Only a sign-in's states have such a page; signed in, there is no state to say.
        assert_eq!(sign_in_page(&OpenFailure::TokenNeeded, "x", None), None);
        sign_in(&registry, cx);
        assert_eq!(plane.read_with(cx, |plane, _| plane_sign_in(plane)), None);
    }

    /// Signs Omnigraph Cloud in, its organization `org_1` listed as until-labs.
    fn sign_in(registry: &Entity<ConnectionRegistry>, cx: &mut TestAppContext) {
        let plane = registry.read_with(cx, |registry, cx| registry.plane_at(CLOUD, cx).unwrap());
        plane.update(cx, |plane, cx| {
            plane.signed_in_for_test(
                vec![graph_store::OrganizationSummary {
                    organization_id: "org_1".into(),
                    name: Some("until-labs".into()),
                }],
                Vec::new(),
                cx,
            )
        });
    }

    /// A cluster's graph refused while its control plane holds a sign-in: the person is told
    /// they have no access, where they are signed in and whom to ask, and offered the request,
    /// another account and another graph; never a token, never Try again.
    #[gpui::test]
    fn a_signed_in_account_the_cluster_refuses_is_said_so(cx: &mut TestAppContext) {
        let registry = studio(cx);
        sign_in(&registry, cx);
        let session = refused(
            &registry,
            &Address::new(At::Cluster(cluster()), "gtm"),
            Some(Unauthorized::TokenRefused),
            cx,
        );
        let (page, _) = drawn(&session, cx);
        assert_eq!(page.title, "You don't have access to gtm");
        assert_eq!(
            page.text,
            "You're signed in to until-labs on Omnigraph Cloud. Ask an admin of until-labs to \
             grant you access."
        );
        assert_eq!(
            page.offers,
            [
                Offer::CopyAccessRequest,
                Offer::SignInAsAnotherAccount,
                Offer::OpenGraph
            ]
        );
    }

    /// A cluster's graph its policy refuses (a 403) while the sign-in stands: the same page as a
    /// cluster that refuses the account, which blocks every tab that reads the graph.
    #[gpui::test]
    fn a_graph_the_policy_refuses_a_signed_in_person_is_the_same_page(cx: &mut TestAppContext) {
        let registry = studio(cx);
        sign_in(&registry, cx);
        let address = Address::new(At::Cluster(cluster()), "gtm");
        let session = refused(&registry, &address, None, cx);
        forbidden(&session, cx);
        let (page, _) = drawn(&session, cx);
        assert_eq!(page.title, "You don't have access to gtm");
        assert!(
            page.text
                .starts_with("You're signed in to until-labs on Omnigraph Cloud.")
        );
        assert!(!page.offers.contains(&Offer::TryAgain));
        assert!(session.read_with(cx, |session, cx| shows_page(session, true, cx)));
    }

    /// The session's schema read refused by policy (a 403), its server ready.
    fn forbidden(session: &Entity<GraphSession>, cx: &mut TestAppContext) {
        let connection = session.read_with(cx, |session, _| session.connection.clone());
        connection.update(cx, |connection, cx| {
            connection.state = ConnectionState::Ready;
            connection.refusal = None;
            cx.notify();
        });
        session.update(cx, |session, cx| {
            session.schema = graph_store::Loadable::Failed("forbidden".into());
            session.schema_failure = Some(SchemaFailure::Forbidden);
            cx.notify();
        });
    }

    /// A server's graph its policy refuses the token kept: "this token", the server's other
    /// graphs the token may read (asked of the access route) as buttons, never the refused one
    /// nor one it may not read, and the access request copied as plain text.
    #[gpui::test]
    fn a_refused_token_is_offered_the_graphs_it_may_read_and_a_request(cx: &mut TestAppContext) {
        let http = http_client::FakeHttpClient::create(|request| async move {
            let path = request.uri().path().to_owned();
            let read = path == "/graphs/notes/access";
            let body = format!(
                r#"{{"graph_id":"g","actor_id":"principal:01M7","graph_wide":{0},"actions":{0}}}"#,
                if read { r#"["read"]"# } else { "[]" }
            );
            Ok(http_client::http::Response::builder()
                .status(200)
                .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                .body(http_client::AsyncBody::from(body))
                .unwrap())
        });
        let registry = studio_with(http, cx);
        let address = Address::server("http://127.0.0.1:8443", "gtm").unwrap();
        let session = refused(&registry, &address, None, cx);
        let connection = session.read_with(cx, |session, _| session.connection.clone());
        connection.update(cx, |connection, _| {
            connection.graphs = graph_store::GraphListing::Discovered(vec![
                "gtm".into(),
                "notes".into(),
                "strategy".into(),
            ]);
        });
        forbidden(&session, cx);

        let view_session = session.clone();
        let (view, cx): (Entity<OpenFailureView>, &mut VisualTestContext) =
            cx.add_window_view(|window, cx| OpenFailureView::new(view_session, window, cx));
        cx.run_until_parked();
        let page = cx.update(|_, cx| view.read(cx).page(cx).expect("a page"));
        assert_eq!(page.title, "This token doesn't have access to gtm");
        assert_eq!(
            page.offers,
            [
                Offer::OpenListed("notes".into()),
                Offer::CopyAccessRequest,
                Offer::OpenGraph
            ]
        );

        view.update_in(cx, |view, window, cx| {
            view.run(&Offer::CopyAccessRequest, window, cx)
        });
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(
            copied.as_deref(),
            Some(
                "Please grant this token access to the graph gtm.\n\nGraph: gtm\nServer: \
                 http://127.0.0.1:8443"
            )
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
            [Offer::Token { focused: false }, Offer::OpenGraph]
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
        // The title says it was refused; the line says only what to do.
        assert_eq!(page.text, "Paste a new one, or ask its operator for one.");
        assert_eq!(page.offers, [Offer::Token { focused: true }]);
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
        assert_eq!(page.offers, [Offer::OpenGraph]);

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
        // A server that admits no one for the token, and one whose policy refuses it the
        // graph: one page, of the token.
        for failure in [SchemaFailure::NotAdmitted, SchemaFailure::Forbidden] {
            session.update(cx, |session, _| {
                session.schema = graph_store::Loadable::Failed("refused".into());
                session.schema_failure = Some(failure);
            });
            let (page, _) = drawn(&session, cx);
            assert_eq!(page.title, "This token doesn't have access to gtm");
            assert_eq!(page.offers, [Offer::CopyAccessRequest, Offer::OpenGraph]);
        }
    }
}
