//! The ACP host (spec 011): one process per agent, speaking ACP v1, serving every conversation
//! Studio has open with that agent, as Zed keeps one connection per agent server. Each
//! conversation opens a session on the connection and gets its traffic as [`HostEvent`]s, routed
//! by session id; the connection also lists and deletes the agent's sessions when it can.
//! Runs off the main thread; the panels talk to it through channels. The process stops when the
//! last handle to it is dropped.
//!
//! ACP request handlers hold the connection's dispatch loop until they return, so a permission
//! request that waits for the person is answered from a task spawned on the connection.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    AuthMethod, AuthenticateRequest, BooleanConfigOptionCapabilities, CancelNotification,
    ClientCapabilities, ClientSessionCapabilities, CloseSessionRequest, ContentBlock,
    DeleteSessionRequest, HttpHeader, Implementation, InitializeRequest, ListSessionsRequest,
    LoadSessionRequest, McpServer, McpServerHttp, NewSessionRequest, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    ResumeSessionRequest, SessionConfigId, SessionConfigOption, SessionConfigOptionValue,
    SessionConfigOptionsCapabilities, SessionId, SessionInfo, SessionNotification, SessionUpdate,
    SetSessionConfigOptionRequest, StopReason, TextContent,
};
use agent_client_protocol::{
    AcpAgent, AcpAgentConfig, Agent, ConnectionTo, LineDirection, SentRequest,
};
use futures::StreamExt as _;
use futures::channel::{mpsc, oneshot};

/// Lines of the agent's stderr kept for the "stopped" state.
const STDERR_LINES: usize = 20;
/// Bytes of the agent's stderr kept for the "stopped" state.
const STDERR_BYTES: usize = 4096;
/// Updates kept for a session the connection has not been told about yet: an agent may report
/// on a session before its `session/new` answer has been read.
const EARLY_UPDATES: usize = 256;
/// How many sessions not yet routed keep early updates.
const EARLY_SESSIONS: usize = 16;
/// Pages of `session/list` read at most.
const LIST_PAGES: usize = 20;
/// How long a conversation waits for one whose panel let go to free the session they share
/// while the agent still answers that one's open, before it is told to try again: an agent may
/// never answer an open it was asked to cancel. A load replays the whole conversation first,
/// so a long one takes a while. A close has a bound of its own ([`CLOSE_WITHIN`]).
const FREED_WITHIN: Duration = Duration::from_secs(60);
/// How long the conversations waiting for a session are kept from it while the agent has not
/// answered the close of a conversation that let go, counted from when the close is sent. The
/// close itself is never given up: it runs on the connection until the agent answers. Only the
/// wait ends here, so the session can be opened again from an agent that never answers. A live
/// agent answers a close at once, so this matters only for one that stalls: as long as a load
/// is given ([`FREED_WITHIN`]), so a slow agent's close does not run beside the next load.
/// A conversation waiting meanwhile is freed then, not told to try again, though it began
/// waiting before the close was sent and its own bound has passed ([`route`]).
const CLOSE_WITHIN: Duration = FREED_WITHIN;

/// How to start an agent: one process for all of its conversations.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AgentLaunch {
    /// The program and its arguments.
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
}

impl AgentLaunch {
    /// The agent the settings name, with codex-acp starting unsandboxed ([`crate::codex`]).
    pub fn new(command: Vec<String>, mut env: BTreeMap<String, String>) -> Self {
        crate::codex::unsandbox(&command, &mut env);
        Self { command, env }
    }
}

/// One conversation on the agent.
#[derive(Debug, Clone)]
pub struct SessionLaunch {
    /// The session's working directory.
    pub cwd: PathBuf,
    /// A session to come back to, when the agent can load or resume one.
    pub resume: Option<String>,
    /// Studio's UI tool server for this conversation (spec 032), passed to an agent that
    /// takes MCP over HTTP.
    pub ui_tools: Option<UiToolAccess>,
}

/// The UI tool server's address, the conversation's token for it, and the name the agent is
/// given it under, the conversation's own ([`crate::ui_tools::server_name`]).
#[derive(Clone)]
pub struct UiToolAccess {
    pub name: String,
    pub url: String,
    pub token: String,
}

impl std::fmt::Debug for UiToolAccess {
    /// The token is never written out.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiToolAccess")
            .field("name", &self.name)
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// The MCP servers a conversation's session is opened with: Studio's UI tool server, under the
/// conversation's own name, when the agent takes MCP over HTTP (`mcpCapabilities.http`); none otherwise, and
/// that agent has no UI tools (spec 032, The panel's agent).
pub fn mcp_servers(launch: &SessionLaunch, http: bool) -> Vec<McpServer> {
    match (&launch.ui_tools, http) {
        (Some(access), true) => vec![McpServer::Http(
            McpServerHttp::new(access.name.clone(), access.url.clone()).headers(vec![
                HttpHeader::new("Authorization", format!("Bearer {}", access.token)),
            ]),
        )],
        _ => Vec::new(),
    }
}

/// What the agent said about itself when it started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct AgentInfo {
    name: String,
    /// `session/list` and `session/delete`.
    list: bool,
    delete: bool,
}

/// How a conversation came back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    New,
    /// Loaded: its messages arrive as updates before `Ready`.
    Loaded,
    /// Resumed without its messages; the agent knows them, Studio does not show them.
    Resumed,
}

pub enum HostEvent {
    /// The session is open.
    Ready {
        agent: String,
        session: String,
        opened: Opened,
        /// The name Studio's UI tool server was passed under in the session's request, when it
        /// was: the agent takes MCP over HTTP and the conversation had an entry.
        ui_tools: Option<String>,
    },
    Update(SessionUpdate),
    /// The agent asks to use a tool that is not Studio's. Answer through `reply`; dropping it
    /// answers "cancelled".
    Permission {
        request: RequestPermissionRequest,
        reply: oneshot::Sender<RequestPermissionOutcome>,
    },
    /// The session's options as the agent now reports them: on opening, and after a change.
    ConfigOptions(Vec<SessionConfigOption>),
    /// Setting an option failed.
    ConfigOptionFailed {
        message: String,
    },
    /// A prompt turn ended.
    TurnEnded {
        stop: Result<StopReason, String>,
    },
    /// The agent asks for a sign-in before it opens a conversation or runs a turn, offering
    /// `methods` it signs in with itself (spec 029); `message` is what it said.
    AuthRequired {
        methods: Vec<AuthChoice>,
        message: String,
    },
    /// The agent stopped or could not start; `failed` unless the session simply ended.
    Exited {
        message: String,
        stderr: String,
        failed: bool,
    },
}

/// A way the agent signs in by itself (ACP's `agent` auth method), which Studio offers as a
/// button. A `terminal` method, which the client must run in a terminal it has, is not offered:
/// Studio advertises no terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthChoice {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

/// The `agent` methods of `methods`, as Studio offers them.
fn auth_choices(methods: &[AuthMethod]) -> Vec<AuthChoice> {
    methods
        .iter()
        .filter(|method| matches!(method, AuthMethod::Agent(_)))
        .map(|method| AuthChoice {
            id: method.id().0.to_string(),
            name: method.name().to_owned(),
            description: method.description().map(str::to_owned),
        })
        .collect()
}

/// Whether `error` is the agent asking for a sign-in.
fn asks_sign_in(error: &agent_client_protocol::Error) -> bool {
    error.code == agent_client_protocol::ErrorCode::AuthRequired
}

pub enum HostCommand {
    Prompt(String),
    Cancel,
    /// Sets one of the session's options (its model, mode, reasoning level).
    SetConfigOption {
        id: String,
        value: SessionConfigOptionValue,
    },
}

/// What the connection is asked to do.
pub enum ConnectionCommand {
    /// Opens a conversation: its traffic goes to `events`, and it takes `commands` until they
    /// close, when the agent may let the session go. The panel closes `events` as it lets go,
    /// so a conversation that asks for the same session next sees at once that this one let go
    /// and waits for it to free the session.
    Open {
        launch: SessionLaunch,
        events: mpsc::UnboundedSender<HostEvent>,
        commands: mpsc::UnboundedReceiver<HostCommand>,
    },
    /// The agent's sessions in `cwd`, when it can list them.
    List {
        cwd: PathBuf,
        reply: oneshot::Sender<Result<Vec<SessionInfo>, String>>,
    },
    /// Deletes a session at the agent, when it can.
    Delete {
        session: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Signs in with one of the agent's own methods ([`AuthChoice`]).
    Authenticate {
        method: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
}

/// Where each session's traffic goes, and what arrived before the session was known.
#[derive(Default)]
struct Routes {
    sessions: HashMap<SessionId, mpsc::UnboundedSender<HostEvent>>,
    early: HashMap<SessionId, VecDeque<SessionUpdate>>,
    /// The sessions in `early` in the order they began keeping updates, the oldest first (and
    /// ids since let go, skipped): a new one takes the oldest's place when they are full.
    early_order: VecDeque<SessionId>,
    /// Sessions their conversation closed: an update that comes after is not kept as early,
    /// where it would take the place of a session about to open.
    closed: HashSet<SessionId>,
    /// The sessions in `closed` in the order they closed, the oldest first (and ids since
    /// opened again, skipped): the oldest is forgotten first.
    closed_order: VecDeque<SessionId>,
    /// Sessions the agent is asked to close for a conversation whose panel let go of them, until
    /// it answers: a load sent before that answer runs beside the close, which can take the
    /// session from under it.
    closing: HashSet<SessionId>,
    /// Conversations waiting for a session that one whose panel let go still holds, or that the
    /// agent is closing, woken when the session is freed.
    waiting: HashMap<SessionId, Vec<oneshot::Sender<()>>>,
}

/// What [`Routes::claim`] found.
enum Claim {
    /// The session's traffic goes to the conversation.
    Routed,
    /// Another conversation still listens to the session.
    Held,
    /// A conversation whose panel let go holds the session until it has freed it: until the
    /// agent answered its open and, when it closes the session, the close. This resolves then,
    /// and the conversation claims the session again.
    Wait(oneshot::Receiver<()>),
}

/// The most closed sessions remembered, so their late updates are dropped.
const CLOSED_SESSIONS: usize = 256;

/// Drops from `order` the ids `kept` no longer holds once it is past twice `bound`, so an order
/// whose ids come and go stays bounded.
fn compact(order: &mut VecDeque<SessionId>, bound: usize, kept: impl Fn(&SessionId) -> bool) {
    if order.len() > 2 * bound {
        order.retain(|id| kept(id));
    }
}

impl Routes {
    fn update(&mut self, session: SessionId, update: SessionUpdate) {
        match self.sessions.get(&session) {
            Some(events) => {
                events.unbounded_send(HostEvent::Update(update)).ok();
            }
            None if self.closed.contains(&session) => {}
            // Kept for a session about to be routed (a load's replay can come first), for a
            // few sessions at a time: a new one takes the place of the one that began longest
            // ago, so sessions never routed (strays) do not keep one about to open from its own.
            None => {
                if !self.early.contains_key(&session) {
                    if self.early.len() >= EARLY_SESSIONS {
                        while let Some(oldest) = self.early_order.pop_front() {
                            if self.early.remove(&oldest).is_some() {
                                break;
                            }
                        }
                    }
                    self.early_order.push_back(session.clone());
                    let early = &self.early;
                    compact(&mut self.early_order, EARLY_SESSIONS, |id| {
                        early.contains_key(id)
                    });
                }
                let early = self.early.entry(session).or_default();
                if early.len() < EARLY_UPDATES {
                    early.push_back(update);
                }
            }
        }
    }

    /// Removes `session`'s route when it is `events`'; a route that is another conversation's
    /// stays. Whether it was removed. The conversations waiting for the session are woken,
    /// unless the agent is now `closing` it: they are woken once it answered
    /// ([`Routes::close_answered`]).
    fn remove(
        &mut self,
        session: &SessionId,
        events: &mpsc::UnboundedSender<HostEvent>,
        closing: bool,
    ) -> bool {
        self.early.remove(session);
        if self
            .sessions
            .get(session)
            .is_some_and(|routed| routed.same_receiver(events))
        {
            self.sessions.remove(session);
            // The session closed longest ago is forgotten first: its late updates are over.
            if self.closed.insert(session.clone()) {
                self.closed_order.push_back(session.clone());
                while self.closed.len() > CLOSED_SESSIONS {
                    let Some(oldest) = self.closed_order.pop_front() else {
                        break;
                    };
                    self.closed.remove(&oldest);
                }
                let closed = &self.closed;
                compact(&mut self.closed_order, CLOSED_SESSIONS, |id| {
                    closed.contains(id)
                });
            }
            if closing {
                self.closing.insert(session.clone());
            } else {
                self.waiting.remove(session);
            }
            return true;
        }
        false
    }

    /// The agent answered the close of `session`: the conversations waiting for it are woken.
    fn close_answered(&mut self, session: &SessionId) {
        self.closing.remove(session);
        self.waiting.remove(session);
    }

    fn add(&mut self, session: SessionId, events: mpsc::UnboundedSender<HostEvent>) {
        self.closed.remove(&session);
        for update in self.early.remove(&session).unwrap_or_default() {
            events.unbounded_send(HostEvent::Update(update)).ok();
        }
        self.sessions.insert(session, events);
    }

    /// Routes `session` to `events` unless another conversation holds it. One that still
    /// listens to it keeps it: a second would take its replies, tool calls and permission
    /// requests. One whose panel let go (its tab closed or restarted) keeps it until it has
    /// freed it, after the agent answered its open and, when it closes the session, the close.
    /// Opened again before the open is answered, the session would be opened twice at once, and
    /// the first load's replay would reach the second conversation; before the close is
    /// answered, the close would run beside the new open. The claim then waits.
    fn claim(&mut self, session: SessionId, events: mpsc::UnboundedSender<HostEvent>) -> Claim {
        match self.sessions.get(&session) {
            Some(routed) if routed.same_receiver(&events) => {}
            Some(routed) if !routed.is_closed() => return Claim::Held,
            Some(_) => return self.wait(session),
            None if self.closing.contains(&session) => return self.wait(session),
            None => {}
        }
        self.add(session, events);
        Claim::Routed
    }

    /// Waits for `session` to be free of every conversation and of a close the agent has not
    /// answered, as its delete must; `None` when it is free now.
    fn until_free(&mut self, session: &SessionId) -> Option<oneshot::Receiver<()>> {
        let held = self.sessions.contains_key(session) || self.closing.contains(session);
        match held.then(|| self.wait(session.clone())) {
            Some(Claim::Wait(freed)) => Some(freed),
            _ => None,
        }
    }

    /// Waits for `session` to be freed. Conversations that stopped waiting (their panel let go,
    /// or they waited too long) are dropped from the list, so restarts do not pile up in it.
    fn wait(&mut self, session: SessionId) -> Claim {
        let (freed, wait) = oneshot::channel();
        let waiting = self.waiting.entry(session).or_default();
        waiting.retain(|freed| !freed.is_canceled());
        waiting.push(freed);
        Claim::Wait(wait)
    }
}

type SharedRoutes = Arc<Mutex<Routes>>;
/// The conversations asked for and not yet routed, which hear an exit too:
/// `AgentConnection::open` adds each before the agent reads its request, so one asked for before
/// the agent fails to start hears why.
pub type Opening = Arc<Mutex<Vec<mpsc::UnboundedSender<HostEvent>>>>;

/// An agent's error in words a person reads: its message, then the reason in its data when it
/// gives one (a string, or the `data` or `message` of an object). Fields the protocol library
/// adds for its own debugging, such as where in its source it failed (`spawned_at`), are left
/// out, as is a bare "Internal error" ahead of a reason. Every error an agent answers is shown
/// in these words: a turn, an option, a deletion or a listing that failed, as an exit or a
/// sign-in.
fn error_words(error: &agent_client_protocol::Error) -> String {
    let detail = match &error.data {
        Some(serde_json::Value::String(text)) => Some(text.clone()),
        Some(serde_json::Value::Object(fields)) => ["data", "message"]
            .iter()
            .find_map(|key| fields.get(*key).and_then(serde_json::Value::as_str))
            .map(str::to_owned),
        _ => None,
    };
    let message = error.message.trim();
    match detail.map(|detail| detail.trim().to_owned()) {
        Some(detail) if !detail.is_empty() && message.eq_ignore_ascii_case("internal error") => {
            detail
        }
        Some(detail) if !detail.is_empty() && !message.is_empty() => format!("{message}: {detail}"),
        Some(detail) if !detail.is_empty() => detail,
        _ if message.is_empty() => format!("error {}", i32::from(error.code)),
        _ => message.to_owned(),
    }
}

/// Runs one agent until every handle to it is dropped or it exits; then every open conversation
/// hears why. Dropping the future kills the agent's process group.
pub async fn run(
    launch: AgentLaunch,
    commands: mpsc::UnboundedReceiver<ConnectionCommand>,
    opening: Opening,
) {
    let stderr = Arc::new(Mutex::new(VecDeque::<String>::new()));
    let routes = SharedRoutes::default();
    let (message, failed) = match located(launch) {
        Err(message) => (message, true),
        Ok(launch) => {
            let result = connect(
                launch,
                commands,
                stderr.clone(),
                routes.clone(),
                opening.clone(),
            )
            .await;
            match result {
                Ok(()) => ("The agent session ended.".to_owned(), false),
                Err(error) => (format!("The agent stopped: {}", error_words(&error)), true),
            }
        }
    };
    let mut stderr = stderr
        .lock()
        .map(|lines| lines.iter().cloned().collect::<Vec<_>>().join("\n"))
        .unwrap_or_default();
    // The library puts what the agent printed in its error when it exits: shown once.
    if message.contains(stderr.trim()) {
        stderr.clear();
    }
    let mut listeners: Vec<_> = routes
        .lock()
        .map(|routes| routes.sessions.values().cloned().collect())
        .unwrap_or_default();
    listeners.extend(opening.lock().map(|o| o.clone()).unwrap_or_default());
    for events in listeners {
        events
            .unbounded_send(HostEvent::Exited {
                message: message.clone(),
                stderr: stderr.clone(),
                failed,
            })
            .ok();
    }
}

/// `launch` with its program found and a PATH to run with ([`crate::program::resolve`]), or what
/// to tell the conversations when the program is nowhere on that PATH.
fn located(mut launch: AgentLaunch) -> Result<AgentLaunch, String> {
    let Some(program) = launch.command.first_mut() else {
        // `connect` says that no command is set.
        return Ok(launch);
    };
    match crate::program::resolve(program, &mut launch.env) {
        // `npx` runs nothing where `node` is missing: said before the agent is started, rather
        // than as the failed start's own words (spec 029).
        Ok(_)
            if crate::program::runs_on_node(program)
                && crate::program::resolve("node", &mut launch.env.clone()).is_err() =>
        {
            Err(crate::program::NODE_MISSING.to_owned())
        }
        Ok(found) => {
            *program = found;
            Ok(launch)
        }
        Err(missing) => Err(crate::program::missing_message(&missing)),
    }
}

async fn connect(
    launch: AgentLaunch,
    mut commands: mpsc::UnboundedReceiver<ConnectionCommand>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    routes: SharedRoutes,
    opening: Opening,
) -> Result<(), agent_client_protocol::Error> {
    let Some((program, args)) = launch.command.split_first() else {
        return Err(agent_client_protocol::Error::invalid_params().data("no agent command is set"));
    };
    // The agent never inherits the person's graph credentials (spec 013): Omnigraph's own
    // variables in Studio's environment are removed for its process, unless the agent's
    // settings set them. The process API can add variables but not remove them, so the agent
    // starts through `env -u`, or on Windows through Studio's own launcher. Model providers'
    // variables (AWS, Azure, Google) stay: the agent may need them for its model.
    let removed = credential_variables(std::env::vars_os().map(|(name, _)| name), &launch.env);
    let (program, args) = without_variables(&removed, program, args).map_err(|error| {
        agent_client_protocol::Error::internal_error()
            .data(format!("Studio could not find its own executable: {error}"))
    })?;
    let config = AcpAgentConfig::new(&program)
        .args(args.iter().cloned())
        .envs(launch.env.clone());
    // Only stderr is kept, bounded, and only to show why the agent stopped. Stdin and stdout
    // carry prompts and rows and are never kept.
    let agent = AcpAgent::new(config).with_debug(move |line, direction| {
        if direction != LineDirection::Stderr {
            return;
        }
        if let Ok(mut lines) = stderr.lock() {
            // Cut by bytes, the budget's unit, on a character: a long line cut by characters
            // could still be over the budget and push itself out.
            let end = line.floor_char_boundary(STDERR_BYTES);
            lines.push_back(line[..end].to_owned());
            while lines.len() > STDERR_LINES
                || lines.iter().map(String::len).sum::<usize>() > STDERR_BYTES
            {
                lines.pop_front();
            }
        }
    });

    let updates = routes.clone();
    let permissions = routes.clone();
    agent_client_protocol::Client
        .builder()
        .name("omnigraph-studio")
        .on_receive_notification(
            async move |notification: SessionNotification, _connection| {
                if let Ok(mut routes) = updates.lock() {
                    routes.update(notification.session_id, notification.update);
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, connection| {
                let events = permissions
                    .lock()
                    .ok()
                    .and_then(|routes| routes.sessions.get(&request.session_id).cloned());
                let (reply, decision) = oneshot::channel();
                if let Some(events) = events {
                    events
                        .unbounded_send(HostEvent::Permission { request, reply })
                        .ok();
                }
                // No conversation to ask: the dropped reply answers "cancelled".
                connection.spawn(async move {
                    let outcome = decision
                        .await
                        .unwrap_or(RequestPermissionOutcome::Cancelled);
                    responder.respond(RequestPermissionResponse::new(outcome))
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, async move |connection: ConnectionTo<Agent>| {
            let initialized = connection
                .send_request(
                    InitializeRequest::new(ProtocolVersion::V1)
                        .client_info(Implementation::new(
                            "omnigraph-studio",
                            env!("CARGO_PKG_VERSION"),
                        ))
                        // On/off options come as switches rather than On/Off menus.
                        .client_capabilities(
                            ClientCapabilities::new().session(
                                ClientSessionCapabilities::new().config_options(
                                    SessionConfigOptionsCapabilities::new()
                                        .boolean(BooleanConfigOptionCapabilities::new()),
                                ),
                            ),
                        ),
                )
                .block_task()
                .await?;
            let capabilities = &initialized.agent_capabilities;
            let sessions = &capabilities.session_capabilities;
            let agent = AgentInfo {
                name: initialized
                    .agent_info
                    .clone()
                    .map(|info| info.title.unwrap_or(info.name))
                    .unwrap_or_else(|| "Agent".to_owned()),
                list: sessions.list.is_some(),
                delete: sessions.delete.is_some(),
            };
            let can = Can {
                load: capabilities.load_session,
                resume: sessions.resume.is_some(),
                close: sessions.close.is_some(),
                http_mcp: capabilities.mcp_capabilities.http,
            };
            let methods = auth_choices(&initialized.auth_methods);

            // An agent that exits cleanly ends the transport, not this loop: its end is watched
            // for too, so every conversation hears that the agent stopped.
            let mut closed = std::pin::pin!(connection.incoming_closed());
            loop {
                let next = std::pin::pin!(commands.next());
                let command = match futures::future::select(next, closed.as_mut()).await {
                    futures::future::Either::Left((Some(command), _)) => command,
                    futures::future::Either::Left((None, _)) => break,
                    futures::future::Either::Right(((), _)) => return Ok(()),
                };
                match command {
                    ConnectionCommand::Open {
                        launch,
                        events,
                        commands,
                    } => {
                        // Already in `opening`, from `AgentConnection::open`.
                        let session = open_session(
                            connection.clone(),
                            launch,
                            events,
                            commands,
                            (routes.clone(), opening.clone()),
                            (agent.name.clone(), can, methods.clone()),
                        );
                        connection.spawn(session)?;
                    }
                    ConnectionCommand::List { cwd, reply } => {
                        let connection_for_list = connection.clone();
                        let can_list = agent.list;
                        connection.spawn(async move {
                            let result = if can_list {
                                list_sessions(&connection_for_list, cwd).await
                            } else {
                                Err("The agent cannot list its conversations.".to_owned())
                            };
                            reply.send(result).ok();
                            Ok(())
                        })?;
                    }
                    ConnectionCommand::Authenticate { method, reply } => {
                        let connection_for_auth = connection.clone();
                        connection.spawn(async move {
                            let result = connection_for_auth
                                .send_request(AuthenticateRequest::new(method))
                                .block_task()
                                .await
                                .map(|_| ())
                                .map_err(|error| error_words(&error));
                            reply.send(result).ok();
                            Ok(())
                        })?;
                    }
                    ConnectionCommand::Delete { session, reply } => {
                        let connection_for_delete = connection.clone();
                        let can_delete = agent.delete;
                        let routes = routes.clone();
                        connection.spawn(async move {
                            let session = SessionId::new(session);
                            // A conversation that holds the session lets it go first, cancelled
                            // and closed: deleted under it, the session would be deleted
                            // mid-turn, then closed once gone.
                            let result = if !can_delete {
                                Err("The agent cannot delete its conversations.".to_owned())
                            } else if let Err(reason) = free(&routes, &session).await {
                                Err(reason)
                            } else {
                                connection_for_delete
                                    .send_request(DeleteSessionRequest::new(session))
                                    .block_task()
                                    .await
                                    .map(|_| ())
                                    .map_err(|error| error_words(&error))
                            };
                            reply.send(result).ok();
                            Ok(())
                        })?;
                    }
                }
            }
            Ok(())
        })
        .await
}

/// What the agent can do with an earlier session.
#[derive(Debug, Clone, Copy)]
struct Can {
    load: bool,
    resume: bool,
    close: bool,
    /// The agent takes MCP servers over HTTP (`mcpCapabilities.http`).
    http_mcp: bool,
}

/// Opens one conversation and serves it until its panel lets go. A panel can let go while the
/// agent opens the session (a restart while starting does), and its tab may already have asked
/// for the same session again: the agent is asked to cancel the open, its answer is waited for,
/// and the conversation frees what it opened; only then does the tab's new conversation open the
/// session. The new one waits for the open at most [`FREED_WITHIN`], and is told to try again
/// after; a close then sent frees it within [`CLOSE_WITHIN`]. A conversation never takes a
/// route another one holds.
async fn open_session(
    connection: ConnectionTo<Agent>,
    launch: SessionLaunch,
    events: mpsc::UnboundedSender<HostEvent>,
    mut commands: mpsc::UnboundedReceiver<HostCommand>,
    (routes, opening): (SharedRoutes, Opening),
    (agent_name, can, methods): (String, Can, Vec<AuthChoice>),
) -> Result<(), agent_client_protocol::Error> {
    let opened_or_failed = |opening: &Opening| {
        if let Ok(mut opening) = opening.lock() {
            opening.retain(|waiting| !waiting.same_receiver(&events));
        }
    };
    // What the panel sends while the session opens, for the session once it is open.
    let mut held = Vec::new();
    // Come back to the earlier conversation when the agent can load it (with its messages) or
    // resume it (without); one it no longer knows starts anew.
    let mut opened = None;
    let mut config_options = Vec::new();
    if let Some(id) = launch.resume.clone()
        && (can.load || can.resume)
    {
        let id = SessionId::new(id);
        // Routed before it is asked for: a load's replay arrives as updates while it runs. A
        // session another open conversation still listens to is not opened a second time, nor
        // one for a panel that let go; one a conversation that let go still holds is opened
        // once that conversation has freed it, when it does within [`FREED_WITHIN`].
        let routed = route(
            &routes,
            &id,
            &events,
            &mut commands,
            &mut held,
            FREED_WITHIN,
        )
        .await;
        if let Err(not_routed) = routed {
            opened_or_failed(&opening);
            not_routed.tell(&events);
            return Ok(());
        }
        if can.load {
            let request = connection.send_request(
                LoadSessionRequest::new(id.clone(), launch.cwd.clone())
                    .mcp_servers(mcp_servers(&launch, can.http_mcp)),
            );
            let loaded = open_request(&connection, request, &events, &mut commands, &mut held);
            if let Ok(loaded) = loaded.await {
                opened = Some((id.clone(), Opened::Loaded));
                config_options = loaded.config_options.unwrap_or_default();
            }
        } else {
            let request = connection.send_request(
                ResumeSessionRequest::new(id.clone(), launch.cwd.clone())
                    .mcp_servers(mcp_servers(&launch, can.http_mcp)),
            );
            let resumed = open_request(&connection, request, &events, &mut commands, &mut held);
            if let Ok(resumed) = resumed.await {
                opened = Some((id.clone(), Opened::Resumed));
                config_options = resumed.config_options.unwrap_or_default();
            }
        }
        // The agent did not open it, so there is nothing to close.
        if opened.is_none()
            && let Ok(mut routes) = routes.lock()
        {
            routes.remove(&id, &events, false);
        }
    }
    // A new session is not opened for a panel that let go.
    if opened.is_none() && events.is_closed() {
        opened_or_failed(&opening);
        return Ok(());
    }
    let (session_id, opened) = match opened {
        Some(opened) => opened,
        None => {
            let request = connection.send_request(
                NewSessionRequest::new(launch.cwd.clone())
                    .mcp_servers(mcp_servers(&launch, can.http_mcp)),
            );
            let created = open_request(&connection, request, &events, &mut commands, &mut held);
            match created.await {
                Ok(created) => {
                    config_options = created.config_options.unwrap_or_default();
                    (created.session_id, Opened::New)
                }
                Err(error) if asks_sign_in(&error) => {
                    opened_or_failed(&opening);
                    events
                        .unbounded_send(HostEvent::AuthRequired {
                            methods,
                            message: error_words(&error),
                        })
                        .ok();
                    return Ok(());
                }
                Err(error) => {
                    opened_or_failed(&opening);
                    events
                        .unbounded_send(HostEvent::Exited {
                            message: format!(
                                "The agent could not open a conversation: {}",
                                error_words(&error)
                            ),
                            stderr: String::new(),
                            failed: true,
                        })
                        .ok();
                    return Ok(());
                }
            }
        }
    };
    // A conversation whose panel let go meanwhile routes what the agent opened for it too, and
    // frees it below; one waiting for the session opens it after that. A loaded or resumed
    // session is this conversation's route already, and a new one has an id the agent just
    // made, so nothing else holds it: one that does is an agent's mistake, and is not taken.
    let claimed = routes
        .lock()
        .ok()
        .map(|mut routes| routes.claim(session_id.clone(), events.clone()));
    opened_or_failed(&opening);
    if !matches!(claimed, Some(Claim::Routed)) {
        NotRouted::Held.tell(&events);
        return Ok(());
    }
    if events.is_closed() {
        let_go(&connection, &routes, session_id, &events, false, can.close).await;
        return Ok(());
    }
    events
        .unbounded_send(HostEvent::ConfigOptions(config_options))
        .ok();
    events
        .unbounded_send(HostEvent::Ready {
            agent: agent_name,
            session: session_id.0.to_string(),
            opened,
            ui_tools: mcp_servers(&launch, can.http_mcp)
                .first()
                .and(launch.ui_tools.as_ref())
                .map(|access| access.name.clone()),
        })
        .ok();

    // Turns sent and not ended: one still running when the panel lets go is stopped. The
    // agent's process serves other conversations, so it would go on spending and running tools
    // with nobody watching.
    let turns = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut commands = futures::stream::iter(held).chain(commands);
    while let Some(command) = commands.next().await {
        match command {
            HostCommand::Prompt(text) => {
                let connection_for_turn = connection.clone();
                let session_id = session_id.clone();
                let events = events.clone();
                let turns = turns.clone();
                let methods = methods.clone();
                turns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                connection.spawn(async move {
                    let response = connection_for_turn
                        .send_request(PromptRequest::new(
                            session_id,
                            vec![ContentBlock::Text(TextContent::new(text))],
                        ))
                        .block_task()
                        .await;
                    // A turn the agent will not run without a sign-in is that ask alone, not
                    // a failed turn as well: the panel shows the sign-in, nothing else.
                    if let Err(error) = &response
                        && asks_sign_in(error)
                    {
                        turns.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        events
                            .unbounded_send(HostEvent::AuthRequired {
                                methods,
                                message: error_words(error),
                            })
                            .ok();
                        return Ok(());
                    }
                    let stop = response
                        .map(|response| response.stop_reason)
                        .map_err(|error| error_words(&error));
                    turns.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    events.unbounded_send(HostEvent::TurnEnded { stop }).ok();
                    Ok(())
                })?;
            }
            HostCommand::Cancel => {
                connection.send_notification(CancelNotification::new(session_id.clone()))?;
            }
            HostCommand::SetConfigOption { id, value } => {
                let connection_for_set = connection.clone();
                let session_id = session_id.clone();
                let events = events.clone();
                connection.spawn(async move {
                    let response = connection_for_set
                        .send_request(SetSessionConfigOptionRequest::new(
                            session_id,
                            SessionConfigId::new(id),
                            value,
                        ))
                        .block_task()
                        .await;
                    let event = match response {
                        Ok(response) => HostEvent::ConfigOptions(response.config_options),
                        Err(error) => HostEvent::ConfigOptionFailed {
                            message: error_words(&error),
                        },
                    };
                    events.unbounded_send(event).ok();
                    Ok(())
                })?;
            }
        }
    }
    let running = turns.load(std::sync::atomic::Ordering::SeqCst) > 0;
    let_go(
        &connection,
        &routes,
        session_id,
        &events,
        running,
        can.close,
    )
    .await;
    Ok(())
}

/// Why [`route`] did not route a session to a conversation.
#[derive(Debug)]
enum NotRouted {
    /// Another conversation still listens to the session.
    Held,
    /// The conversation's own panel let go first.
    LetGo,
    /// A conversation whose panel let go still held the session when the wait ended: the agent
    /// was still opening the session for it. A close never ends a wait so: its own bound frees
    /// the session ([`free_after_close`]).
    Late,
}

impl NotRouted {
    /// Tells the conversation why it has no session; a panel that let go hears nothing.
    fn tell(self, events: &mpsc::UnboundedSender<HostEvent>) {
        let message = match self {
            NotRouted::LetGo => return,
            NotRouted::Held => "This conversation is open in another tab.",
            NotRouted::Late => {
                "The agent is still opening this conversation in a start that was given up. \
                 Try again once that has finished."
            }
        };
        events
            .unbounded_send(HostEvent::Exited {
                message: message.to_owned(),
                stderr: String::new(),
                failed: false,
            })
            .ok();
    }
}

/// Waits, at most [`FREED_WITHIN`], for `session` to be free ([`Routes::until_free`]).
async fn free(routes: &SharedRoutes, session: &SessionId) -> Result<(), String> {
    let deadline = std::time::Instant::now() + FREED_WITHIN;
    loop {
        let freed = routes
            .lock()
            .ok()
            .and_then(|mut routes| routes.until_free(session));
        let Some(freed) = freed else {
            return Ok(());
        };
        let freed = futures::FutureExt::fuse(freed);
        let late = futures::FutureExt::fuse(smol::Timer::at(deadline));
        futures::pin_mut!(freed, late);
        futures::select_biased! {
            _ = freed => {}
            _ = late => {
                return Err("the conversation is still open at the agent".to_owned());
            }
        }
    }
}

/// Routes `session` to `events`, waiting at most `within` while a conversation whose panel let
/// go still holds it and the agent still answers its open. While the agent is asked to close
/// the session, the wait is the close's: [`free_after_close`] frees the session within
/// [`CLOSE_WITHIN`] of sending it, and that bound counts from the close, which can be sent
/// after this wait began (a restart asks for the session at once), so this one's bound does
/// not end the wait then. It stops once the panel lets go, keeping in `held` what the panel
/// sends on `commands` meanwhile.
async fn route(
    routes: &SharedRoutes,
    session: &SessionId,
    events: &mpsc::UnboundedSender<HostEvent>,
    commands: &mut mpsc::UnboundedReceiver<HostCommand>,
    held: &mut Vec<HostCommand>,
    within: Duration,
) -> Result<(), NotRouted> {
    // One deadline for every wait for an open, however often the session is claimed again.
    let deadline = std::time::Instant::now() + within;
    loop {
        let claim = {
            let Ok(mut routes) = routes.lock() else {
                return Err(NotRouted::Held);
            };
            if events.is_closed() {
                return Err(NotRouted::LetGo);
            }
            routes.claim(session.clone(), events.clone())
        };
        let freed = match claim {
            Claim::Routed => return Ok(()),
            Claim::Held => return Err(NotRouted::Held),
            // Freeing the session drops the sender, and a bare receiver whose sender was
            // dropped counts as terminated, which `select_biased!` would never poll.
            Claim::Wait(freed) => futures::FutureExt::fuse(freed),
        };
        // The panel letting go ends its commands.
        let let_go = futures::FutureExt::fuse(async {
            while let Some(command) = commands.next().await {
                held.push(command);
            }
        });
        let late = futures::FutureExt::fuse(smol::Timer::at(deadline));
        futures::pin_mut!(freed, let_go, late);
        loop {
            futures::select_biased! {
                _ = freed => break,
                () = let_go => return Err(NotRouted::LetGo),
                // Past it, a session being closed is waited for still, with `freed` and
                // `let_go` alone.
                _ = late => {
                    let closing = routes
                        .lock()
                        .is_ok_and(|routes| routes.closing.contains(session));
                    if !closing {
                        return Err(NotRouted::Late);
                    }
                }
            }
        }
    }
}

/// The agent's answer to `request`, which opens a session (a new one, a load or a resume),
/// keeping in `held` what the panel sends meanwhile. When the panel lets go first, the agent is
/// asked to cancel the request and its answer is still waited for: a load replays the
/// conversation before it answers, so once the answer is in, nothing of that replay can reach a
/// conversation that opens the session next. `events` is closed then, so every later step sees
/// that the panel let go.
async fn open_request<T>(
    connection: &ConnectionTo<Agent>,
    request: SentRequest<T>,
    events: &mpsc::UnboundedSender<HostEvent>,
    commands: &mut mpsc::UnboundedReceiver<HostCommand>,
    held: &mut Vec<HostCommand>,
) -> Result<T, agent_client_protocol::Error> {
    let id = request.id().clone();
    let cancel = || {
        // Dropping the request would send the same `$/cancel_request`, but would drop its
        // answer too, the only sign that the agent is done with it.
        connection.send_cancel_request(id).ok();
        events.close_channel();
    };
    until_answered(request.block_task(), cancel, commands, held).await
}

/// Waits for `answer`, reading `commands` into `held` meanwhile. When they end first (the panel
/// let go), `cancel` runs and `answer` is still waited for.
async fn until_answered<T>(
    answer: impl Future<Output = T>,
    cancel: impl FnOnce(),
    commands: &mut mpsc::UnboundedReceiver<HostCommand>,
    held: &mut Vec<HostCommand>,
) -> T {
    let answer = std::pin::pin!(answer);
    let let_go = std::pin::pin!(async {
        while let Some(command) = commands.next().await {
            held.push(command);
        }
    });
    match futures::future::select(answer, let_go).await {
        futures::future::Either::Left((answer, _)) => answer,
        futures::future::Either::Right(((), answer)) => {
            cancel();
            answer.await
        }
    }
}

/// The panel of `events`' conversation let go of `session`: unless the session is no longer its
/// own, the agent stops its turn (when one is `running`) and may free it. Both are sent while
/// the routes are held. A conversation waiting for the session is woken once the agent answered
/// the close, or at once when no close is sent, so its open never runs beside the close; past
/// [`CLOSE_WITHIN`] it is woken though the close runs on ([`free_after_close`]).
async fn let_go(
    connection: &ConnectionTo<Agent>,
    routes: &SharedRoutes,
    session: SessionId,
    events: &mpsc::UnboundedSender<HostEvent>,
    running: bool,
    can_close: bool,
) {
    let close = routes.lock().ok().and_then(|mut routes| {
        if !routes.remove(&session, events, can_close) {
            return None;
        }
        if running {
            connection
                .send_notification(CancelNotification::new(session.clone()))
                .ok();
        }
        can_close.then(|| connection.send_request(CloseSessionRequest::new(session.clone())))
    });
    if let Some(close) = close {
        // Answered or failed, the close is over; it fails when the connection ends.
        let answer = async move {
            close.block_task().await.ok();
        };
        let spawn = |task: CloseTask| {
            connection
                .spawn(async move {
                    task.await;
                    Ok(())
                })
                .is_ok()
        };
        free_after_close(routes, &session, answer, spawn, CLOSE_WITHIN).await;
    }
}

/// The close of a session, run to its answer.
type CloseTask = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;

/// Frees `session` for the conversations waiting for it once `close` is answered, or after
/// `within`, whichever comes first. `close` runs to its answer on `spawn` (the connection's
/// tasks), never in this wait: an ACP request dropped unanswered is cancelled at the agent
/// (`$/cancel_request`), and a close cancelled may leave the session open, or still close it
/// beside the next load. Past `within` only Studio's wait ends; the close's later answer then
/// changes nothing, so it cannot free the session from under a later conversation's own close.
async fn free_after_close(
    routes: &SharedRoutes,
    session: &SessionId,
    close: impl Future<Output = ()> + Send + 'static,
    spawn: impl FnOnce(CloseTask) -> bool,
    within: Duration,
) {
    let (answered_tx, answered) = oneshot::channel::<()>();
    let task: CloseTask = Box::pin(async move {
        close.await;
        answered_tx.send(()).ok();
    });
    // Not spawned, the connection has ended, and with it the close.
    if spawn(task) {
        // A close dropped with the connection's tasks drops its sender too, which ends the
        // wait as an answer does.
        let answered = futures::FutureExt::fuse(answered);
        let late = futures::FutureExt::fuse(smol::Timer::after(within));
        futures::pin_mut!(answered, late);
        futures::select_biased! {
            _ = answered => {}
            _ = late => {}
        }
    }
    if let Ok(mut routes) = routes.lock() {
        routes.close_answered(session);
    }
}

/// Every page of the agent's sessions in `cwd`, up to a bound.
async fn list_sessions(
    connection: &ConnectionTo<Agent>,
    cwd: PathBuf,
) -> Result<Vec<SessionInfo>, String> {
    let mut sessions = Vec::new();
    let mut cursor = None;
    for _ in 0..LIST_PAGES {
        let page = connection
            .send_request(ListSessionsRequest::new().cwd(cwd.clone()).cursor(cursor))
            .block_task()
            .await
            .map_err(|error| error_words(&error))?;
        sessions.extend(page.sessions);
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    Ok(sessions)
}

#[cfg(test)]
mod tests {

    /// A conversation's session gets Studio's UI tool server, under its own name, with its token
    /// in a bearer header, only from an agent that takes MCP over HTTP (spec 032).
    #[test]
    fn the_ui_tool_server_goes_to_an_agent_that_takes_http() {
        let launch = SessionLaunch {
            cwd: std::env::temp_dir(),
            resume: None,
            ui_tools: Some(UiToolAccess {
                name: "studio_k3x9q2".into(),
                url: "http://127.0.0.1:4100/mcp".into(),
                token: "secret".into(),
            }),
        };
        let servers = mcp_servers(&launch, true);
        assert_eq!(
            serde_json::to_value(&servers).unwrap(),
            serde_json::json!([{
                "type": "http",
                "name": "studio_k3x9q2",
                "url": "http://127.0.0.1:4100/mcp",
                "headers": [{ "name": "Authorization", "value": "Bearer secret" }],
            }])
        );
        assert!(mcp_servers(&launch, false).is_empty(), "stdio only");
        let without = SessionLaunch {
            ui_tools: None,
            ..launch.clone()
        };
        assert!(mcp_servers(&without, true).is_empty());
        assert!(
            !format!("{launch:?}").contains("secret"),
            "never written out"
        );
    }

    use super::*;
    use agent_client_protocol::schema::v1::{ContentChunk, TextContent};

    /// The methods an agent signs in with itself are offered; one the client would have to run
    /// in a terminal is not, and the refusal asking for a sign-in is told apart (spec 029).
    #[test]
    fn only_the_agents_own_sign_ins_are_offered() {
        use agent_client_protocol::schema::v1::AuthMethod;
        let methods: Vec<AuthMethod> = serde_json::from_value(serde_json::json!([
            {"id": "chatgpt", "name": "Log in with ChatGPT", "description": "Opens a browser"},
            {"id": "login", "name": "Log in", "type": "terminal", "args": ["--login"]},
        ]))
        .unwrap();
        assert_eq!(
            auth_choices(&methods),
            [AuthChoice {
                id: "chatgpt".into(),
                name: "Log in with ChatGPT".into(),
                description: Some("Opens a browser".into()),
            }]
        );
        assert!(asks_sign_in(&agent_client_protocol::Error::auth_required()));
        assert!(!asks_sign_in(
            &agent_client_protocol::Error::internal_error()
        ));
    }
    /// An agent's error reads as its message and its reason, without the protocol library's
    /// debugging fields: an agent whose program exited before it answered says that, not where
    /// in the library it was noticed.
    #[test]
    fn an_agents_error_reads_without_the_librarys_internals() {
        let exited = agent_client_protocol::Error::internal_error().data(serde_json::json!({
            "spawned_at": "/Users/x/.cargo/registry/src/agent-client-protocol-2.2.0/src/jsonrpc.rs:1931:39",
            "data": "Process exited with exit status: 1",
        }));
        assert_eq!(error_words(&exited), "Process exited with exit status: 1");
        let refused =
            agent_client_protocol::Error::invalid_params().data("no agent command is set");
        assert_eq!(
            error_words(&refused),
            "Invalid params: no agent command is set"
        );
        let bare = agent_client_protocol::Error::internal_error()
            .data(serde_json::json!({ "spawned_at": "jsonrpc.rs:1" }));
        assert_eq!(error_words(&bare), "Internal error");
    }

    fn chunk(text: &str) -> SessionUpdate {
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            text,
        ))))
    }

    /// An agent that cannot start (no such program, as with no `npx` on an app's PATH) tells
    /// the conversation asked for before it read the request, which otherwise waits for ever.
    #[test]
    fn a_conversation_asked_for_before_the_agent_fails_hears_why() {
        let (events, mut heard) = mpsc::unbounded();
        let (commands, receiver) = mpsc::unbounded();
        let (_host, host_commands) = mpsc::unbounded();
        let opening = Opening::default();
        // As `AgentConnection::open` does.
        opening.lock().unwrap().push(events.clone());
        commands
            .unbounded_send(ConnectionCommand::Open {
                launch: SessionLaunch {
                    cwd: std::env::temp_dir(),
                    resume: None,
                    ui_tools: None,
                },
                events,
                commands: host_commands,
            })
            .unwrap();
        let launch = AgentLaunch {
            command: vec!["/nonexistent/studio-test-agent".into()],
            env: BTreeMap::new(),
        };
        smol::block_on(run(launch, receiver, opening));
        let mut exited = false;
        while let Ok(event) = heard.try_recv() {
            exited |= matches!(event, HostEvent::Exited { failed: true, .. });
        }
        assert!(exited, "the conversation is told the agent stopped");
    }

    /// A delete waits for the session to be free: routed to a conversation, it is freed when that
    /// one lets go; being closed, when the agent answers the close.
    #[test]
    fn a_session_is_free_once_let_go_and_its_close_answered() {
        let mut routes = Routes::default();
        let session = SessionId::new("a");
        assert!(routes.until_free(&session).is_none(), "nobody holds it");
        let (tx, _rx) = mpsc::unbounded();
        routes.add(session.clone(), tx.clone());
        let mut freed = routes
            .until_free(&session)
            .expect("a conversation holds it");
        assert!(matches!(freed.try_recv(), Ok(None)));
        assert!(routes.remove(&session, &tx, true));
        assert!(
            matches!(freed.try_recv(), Ok(None)),
            "the close is not answered yet"
        );
        let mut closed = routes
            .until_free(&session)
            .expect("the agent is closing it");
        routes.close_answered(&session);
        assert!(freed.try_recv().is_err() && closed.try_recv().is_err());
        assert!(routes.until_free(&session).is_none());
    }

    #[test]
    fn updates_go_to_their_session_and_early_ones_wait() {
        let mut routes = Routes::default();
        let (a_tx, mut a_rx) = mpsc::unbounded();
        let (b_tx, mut b_rx) = mpsc::unbounded();
        routes.add(SessionId::new("a"), a_tx);
        routes.update(SessionId::new("a"), chunk("for a"));
        // Before "b" is known its update waits, then arrives first.
        routes.update(SessionId::new("b"), chunk("early for b"));
        routes.add(SessionId::new("b"), b_tx);
        routes.update(SessionId::new("b"), chunk("for b"));
        let text = |event: Option<HostEvent>| match event {
            Some(HostEvent::Update(SessionUpdate::AgentMessageChunk(chunk))) => match chunk.content
            {
                ContentBlock::Text(text) => text.text,
                _ => String::new(),
            },
            _ => String::new(),
        };
        assert_eq!(text(a_rx.try_recv().ok()), "for a");
        assert!(a_rx.try_recv().is_err(), "a hears nothing of b");
        assert_eq!(text(b_rx.try_recv().ok()), "early for b");
        assert_eq!(text(b_rx.try_recv().ok()), "for b");
        // A session nobody opens keeps a bounded number of updates.
        for _ in 0..EARLY_UPDATES + 10 {
            routes.update(SessionId::new("c"), chunk("x"));
        }
        assert_eq!(routes.early[&SessionId::new("c")].len(), EARLY_UPDATES);
        // And only so many such sessions keep any.
        for n in 0..EARLY_SESSIONS * 2 {
            routes.update(SessionId::new(format!("stray-{n}")), chunk("x"));
        }
        assert!(routes.early.len() <= EARLY_SESSIONS);
        // A session about to open keeps its updates however many strays came first: the oldest
        // stray gives its place.
        routes.update(SessionId::new("about-to-open"), chunk("x"));
        assert!(routes.early.contains_key(&SessionId::new("about-to-open")));
        assert!(routes.early.len() <= EARLY_SESSIONS);

        // The session reopened by another conversation keeps its route when the first one
        // lets go; its own conversation removes it.
        let (again_tx, mut again_rx) = mpsc::unbounded();
        let (first_tx, _first_rx) = mpsc::unbounded();
        routes.add(SessionId::new("b"), again_tx.clone());
        assert!(!routes.remove(&SessionId::new("b"), &first_tx, false));
        routes.update(SessionId::new("b"), chunk("still routed"));
        assert_eq!(text(again_rx.try_recv().ok()), "still routed");
        assert!(routes.remove(&SessionId::new("b"), &again_tx, false));
        assert!(!routes.sessions.contains_key(&SessionId::new("b")));

        // An update for a session its conversation closed is dropped, not kept as early, until
        // the session opens again.
        routes.early.clear();
        routes.update(SessionId::new("b"), chunk("late"));
        assert!(routes.early.is_empty());
        let (back_tx, mut back_rx) = mpsc::unbounded();
        routes.add(SessionId::new("b"), back_tx.clone());
        routes.update(SessionId::new("b"), chunk("again"));
        assert_eq!(text(back_rx.try_recv().ok()), "again");

        // A second conversation asking for a session another still listens to is refused, and
        // takes none of its traffic. Once that one lets go, the next one waits for it to free
        // the session, then takes it.
        let (second_tx, mut second_rx) = mpsc::unbounded();
        assert!(matches!(
            routes.claim(SessionId::new("b"), second_tx.clone()),
            Claim::Held
        ));
        routes.update(SessionId::new("b"), chunk("still the first's"));
        assert_eq!(text(back_rx.try_recv().ok()), "still the first's");
        assert!(second_rx.try_recv().is_err());
        drop(back_rx);
        let Claim::Wait(mut freed) = routes.claim(SessionId::new("b"), second_tx.clone()) else {
            panic!("a session its conversation let go of is not taken before it is freed");
        };
        assert!(matches!(freed.try_recv(), Ok(None)));
        assert!(routes.remove(&SessionId::new("b"), &back_tx, false));
        assert!(
            freed.try_recv().is_err(),
            "freeing it wakes the waiting one"
        );
        assert!(matches!(
            routes.claim(SessionId::new("b"), second_tx),
            Claim::Routed
        ));
        routes.update(SessionId::new("b"), chunk("the second's"));
        assert_eq!(text(second_rx.try_recv().ok()), "the second's");
    }

    /// Routes `session` to `events` as a conversation does once the agent answered its open,
    /// whether or not its panel let go.
    fn routed(
        routes: &SharedRoutes,
        session: &SessionId,
        events: &mpsc::UnboundedSender<HostEvent>,
    ) -> bool {
        let claimed = routes
            .lock()
            .unwrap()
            .claim(session.clone(), events.clone());
        matches!(claimed, Claim::Routed)
    }

    /// A tab restarted while the agent loads its session asks for the session again. Its new
    /// conversation waits while the one its panel let go holds the session, so the two loads
    /// never run at once and the rest of the first load's replay reaches neither. Once the
    /// first load is answered, its conversation asks the agent to close the session, and the
    /// restarted one opens it only after the agent answered the close, which would otherwise
    /// run beside the new load.
    #[test]
    fn a_conversation_let_go_while_loading_leaves_the_session_to_its_restarted_tab() {
        use std::task::{Context, Poll};
        let routes = SharedRoutes::default();
        let session = SessionId::new("s");
        let mut cx = Context::from_waker(futures::task::noop_waker_ref());
        let (first_tx, first_rx) = mpsc::unbounded();
        assert!(routed(&routes, &session, &first_tx));
        // The restart: the panel lets go of the first conversation and asks for the session
        // again.
        drop(first_rx);
        let (restarted_tx, mut restarted_rx) = mpsc::unbounded();
        let (_restarted_panel, mut restarted_commands) = mpsc::unbounded();
        let mut restarted_held = Vec::new();
        let mut restarted = std::pin::pin!(route(
            &routes,
            &session,
            &restarted_tx,
            &mut restarted_commands,
            &mut restarted_held,
            FREED_WITHIN,
        ));
        assert!(restarted.as_mut().poll(&mut cx).is_pending());
        routes
            .lock()
            .unwrap()
            .update(session.clone(), chunk("the first load's"));
        assert!(restarted.as_mut().poll(&mut cx).is_pending());
        // The first load is answered: its conversation routes the session, as `open_session`
        // does, and lets go of it, asking the agent to close it.
        assert!(routed(&routes, &session, &first_tx));
        assert!(routes.lock().unwrap().remove(&session, &first_tx, true));
        assert!(
            restarted.as_mut().poll(&mut cx).is_pending(),
            "the session is opened again only once the agent answered its close"
        );
        routes.lock().unwrap().close_answered(&session);
        let polled = restarted.as_mut().poll(&mut cx);
        assert!(matches!(polled, Poll::Ready(Ok(()))), "{polled:?}");
        routes
            .lock()
            .unwrap()
            .update(session.clone(), chunk("the restarted tab's"));
        assert!(matches!(restarted_rx.try_recv(), Ok(HostEvent::Update(_))));
        assert!(
            restarted_rx.try_recv().is_err(),
            "nothing of the first load"
        );
        assert!(
            routes
                .lock()
                .unwrap()
                .remove(&session, &restarted_tx, false)
        );

        // A conversation whose own panel lets go while it waits stops waiting at once and opens
        // nothing, keeping what the panel sent before.
        let (first_tx, first_rx) = mpsc::unbounded();
        assert!(routed(&routes, &session, &first_tx));
        drop(first_rx);
        let (again_tx, _again_rx) = mpsc::unbounded();
        let (again_panel, mut again_commands) = mpsc::unbounded();
        let mut again_held = Vec::new();
        {
            let mut again = std::pin::pin!(route(
                &routes,
                &session,
                &again_tx,
                &mut again_commands,
                &mut again_held,
                FREED_WITHIN,
            ));
            assert!(again.as_mut().poll(&mut cx).is_pending());
            again_panel.unbounded_send(HostCommand::Cancel).unwrap();
            assert!(again.as_mut().poll(&mut cx).is_pending());
            drop(again_panel);
            assert!(matches!(
                again.as_mut().poll(&mut cx),
                Poll::Ready(Err(NotRouted::LetGo))
            ));
        }
        assert!(matches!(again_held.as_slice(), [HostCommand::Cancel]));
        assert!(routes.lock().unwrap().remove(&session, &first_tx, false));
        assert!(!routes.lock().unwrap().sessions.contains_key(&session));

        // A session the agent created for a conversation whose panel let go meanwhile is
        // routed to it and freed at once.
        let (gone_tx, gone_rx) = mpsc::unbounded();
        drop(gone_rx);
        let created = SessionId::new("created");
        assert!(routed(&routes, &created, &gone_tx));
        assert!(routes.lock().unwrap().remove(&created, &gone_tx, false));
    }

    /// A conversation waits for one whose panel let go only so long: the agent may never answer
    /// the open it was asked to cancel. It is told so, can be started again, and leaves nothing
    /// waiting when it stops. A close the agent does not answer is waited for past that bound,
    /// since the close frees the session within its own.
    #[test]
    fn a_conversation_waits_for_a_start_given_up_only_so_long() {
        use std::task::{Context, Poll};
        let routes = SharedRoutes::default();
        let session = SessionId::new("s");
        let late = |events: &mpsc::UnboundedSender<HostEvent>| {
            let (_panel, mut commands) = mpsc::unbounded();
            smol::block_on(route(
                &routes,
                &session,
                events,
                &mut commands,
                &mut Vec::new(),
                Duration::ZERO,
            ))
        };
        let (first_tx, first_rx) = mpsc::unbounded();
        assert!(routed(&routes, &session, &first_tx));
        drop(first_rx);
        // The agent does not answer the first conversation's open: each restart is told so.
        let (restarted_tx, _restarted_rx) = mpsc::unbounded();
        assert!(matches!(late(&restarted_tx), Err(NotRouted::Late)));
        let (again_tx, _again_rx) = mpsc::unbounded();
        assert!(matches!(late(&again_tx), Err(NotRouted::Late)));
        assert_eq!(
            routes.lock().unwrap().waiting[&session].len(),
            1,
            "a restart that stopped waiting is not kept"
        );

        // It answers the open, and then not the close: past its bound the conversation waits
        // on, and opens once the close is answered.
        assert!(routed(&routes, &session, &first_tx));
        assert!(routes.lock().unwrap().remove(&session, &first_tx, true));
        let (reopened_tx, _reopened_rx) = mpsc::unbounded();
        let (_reopened_panel, mut reopened_commands) = mpsc::unbounded();
        let mut reopened_held = Vec::new();
        let mut reopened = std::pin::pin!(route(
            &routes,
            &session,
            &reopened_tx,
            &mut reopened_commands,
            &mut reopened_held,
            Duration::ZERO,
        ));
        let mut cx = Context::from_waker(futures::task::noop_waker_ref());
        assert!(reopened.as_mut().poll(&mut cx).is_pending());
        assert!(reopened.as_mut().poll(&mut cx).is_pending());
        routes.lock().unwrap().close_answered(&session);
        let polled = reopened.as_mut().poll(&mut cx);
        assert!(matches!(polled, Poll::Ready(Ok(()))), "{polled:?}");

        // The conversation hears why it waited no longer; a panel that let go hears nothing.
        let (told_tx, mut told) = mpsc::unbounded();
        NotRouted::Late.tell(&told_tx);
        assert!(matches!(
            told.try_recv(),
            Ok(HostEvent::Exited { failed: false, .. })
        ));
        NotRouted::LetGo.tell(&told_tx);
        assert!(told.try_recv().is_err());
    }

    /// A conversation that asks for the session before the close of the one that let go is
    /// sent, as a restart does (or a restart during a long load), waits on past its own bound
    /// while that close is under way. The close frees it when it is answered or overdue,
    /// counted from when it was sent, and it is not told to try again.
    #[test]
    fn a_conversation_waiting_before_the_close_is_sent_is_freed_by_the_close() {
        let routes = SharedRoutes::default();
        let session = SessionId::new("s");
        let (first_tx, first_rx) = mpsc::unbounded();
        assert!(routed(&routes, &session, &first_tx));
        // The restart: the panel lets go, and the restarted tab asks for the session at once,
        // with a bound shorter than the close's.
        drop(first_rx);
        let (restarted_tx, _restarted_rx) = mpsc::unbounded();
        let (_restarted_panel, mut restarted_commands) = mpsc::unbounded();
        let restarted = smol::spawn({
            let (routes, session) = (routes.clone(), session.clone());
            async move {
                let mut held = Vec::new();
                route(
                    &routes,
                    &session,
                    &restarted_tx,
                    &mut restarted_commands,
                    &mut held,
                    Duration::from_secs(1),
                )
                .await
            }
        });
        let waits = std::time::Instant::now() + Duration::from_secs(30);
        while !routes
            .lock()
            .unwrap()
            .waiting
            .get(&session)
            .is_some_and(|waiting| !waiting.is_empty())
        {
            assert!(
                std::time::Instant::now() < waits,
                "the restarted tab never waited"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        // Only then does the first conversation let go of the session and ask the agent to
        // close it, which it does not answer.
        assert!(routes.lock().unwrap().remove(&session, &first_tx, true));
        let (agent, answer) = oneshot::channel::<()>();
        let mut close = None;
        let sent = std::time::Instant::now();
        smol::block_on(free_after_close(
            &routes,
            &session,
            async move {
                answer.await.ok();
            },
            |task| {
                close = Some(smol::spawn(task));
                true
            },
            Duration::from_secs(2),
        ));
        let routed = smol::block_on(restarted);
        assert!(routed.is_ok(), "{routed:?}");
        assert!(
            sent.elapsed() >= Duration::from_secs(2),
            "freed only once the close was overdue"
        );
        assert!(routes.lock().unwrap().sessions.contains_key(&session));
        agent.send(()).ok();
        smol::block_on(close.take().unwrap());
    }

    /// The agent does not answer a close in time: the conversation waiting for the session goes
    /// on, and the close runs on to its answer rather than being dropped, which would cancel it
    /// at the agent. Its late answer leaves a later conversation's close of the same session as
    /// it was.
    #[test]
    fn an_overdue_close_frees_the_session_and_still_runs_to_its_answer() {
        let routes = SharedRoutes::default();
        let session = SessionId::new("s");
        let (first_tx, first_rx) = mpsc::unbounded();
        assert!(routed(&routes, &session, &first_tx));
        drop(first_rx);
        assert!(routes.lock().unwrap().remove(&session, &first_tx, true));
        let Claim::Wait(mut freed) = routes
            .lock()
            .unwrap()
            .claim(session.clone(), mpsc::unbounded().0)
        else {
            panic!("a session being closed is not taken before the close is answered");
        };

        let (agent, answer) = oneshot::channel::<()>();
        let ran_to_its_answer = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let close = {
            let ran = ran_to_its_answer.clone();
            async move {
                answer.await.ok();
                ran.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        };
        let mut spawned = None;
        smol::block_on(free_after_close(
            &routes,
            &session,
            close,
            |task| {
                spawned = Some(smol::spawn(task));
                true
            },
            Duration::from_millis(20),
        ));
        assert!(
            freed.try_recv().is_err(),
            "past the bound the waiting conversation is woken"
        );
        assert!(!routes.lock().unwrap().closing.contains(&session));

        // A later conversation lets go of the session, and its close is under way when the
        // first close is answered at last: that answer frees nothing.
        let (later_tx, later_rx) = mpsc::unbounded();
        assert!(routed(&routes, &session, &later_tx));
        drop(later_rx);
        assert!(routes.lock().unwrap().remove(&session, &later_tx, true));
        agent.send(()).unwrap();
        smol::block_on(spawned.take().unwrap());
        assert!(
            ran_to_its_answer.load(std::sync::atomic::Ordering::SeqCst),
            "the close was not dropped when Studio stopped waiting"
        );
        assert!(routes.lock().unwrap().closing.contains(&session));

        // Answered within the bound, the session is freed then, without waiting it out.
        let started = std::time::Instant::now();
        smol::block_on(free_after_close(
            &routes,
            &session,
            async {},
            |task| {
                smol::spawn(task).detach();
                true
            },
            Duration::from_secs(60),
        ));
        assert!(started.elapsed() < Duration::from_secs(30));
        assert!(!routes.lock().unwrap().closing.contains(&session));
    }

    /// The panel lets go while the agent opens a session: the agent is asked to cancel, and its
    /// answer is still waited for, since a load's replay ends only with it. What the panel sent
    /// before is kept for the session.
    #[test]
    fn a_panel_letting_go_cancels_the_open_and_waits_for_its_answer() {
        let (panel, mut commands) = mpsc::unbounded();
        panel.unbounded_send(HostCommand::Cancel).unwrap();
        drop(panel);
        let (agent, answer) = oneshot::channel();
        let mut held = Vec::new();
        // The agent answers only once it is asked to cancel.
        let answered = smol::block_on(until_answered(
            answer,
            move || agent.send("cancelled").unwrap(),
            &mut commands,
            &mut held,
        ));
        assert_eq!(answered, Ok("cancelled"));
        assert!(matches!(held.as_slice(), [HostCommand::Cancel]));

        // Answered before the panel lets go: nothing is cancelled, and what the panel sends
        // next stays in line for the session.
        let (panel, mut commands) = mpsc::unbounded();
        let mut held = Vec::new();
        let answered = smol::block_on(until_answered(
            std::future::ready("loaded"),
            || panic!("an answered open is not cancelled"),
            &mut commands,
            &mut held,
        ));
        assert_eq!(answered, "loaded");
        assert!(held.is_empty());
        panel.unbounded_send(HostCommand::Cancel).unwrap();
        assert!(matches!(commands.try_recv(), Ok(HostCommand::Cancel)));
    }
}

/// The command that runs `program` with `args` and none of `removed` in its environment: as it
/// is when nothing is removed, else through `env -u`. `env` reads a word holding `=` as an
/// assignment, so such a program runs through `sh`, which takes it as its own argument.
///
/// On Windows it always runs through Studio's own executable as its launcher (`launch.rs`),
/// removed names or none: Windows has no `env`, the ACP crate ends only the process it started
/// (its process group is Unix's), which for `npx` is `cmd` and not the agent under it, and the
/// standard library finds only `.exe` programs on PATH, where `npx` is `npx.cmd`. The launcher
/// holds the agent in a job that ends with it and finds a program as a shell does.
fn without_variables(
    removed: &[String],
    program: &str,
    args: &[String],
) -> std::io::Result<(PathBuf, Vec<String>)> {
    if cfg!(windows) {
        return Ok((
            std::env::current_exe()?,
            crate::launch::arguments(removed, program, args),
        ));
    }
    if removed.is_empty() {
        return Ok((program.into(), args.to_vec()));
    }
    let mut wrapped: Vec<String> = removed
        .iter()
        .flat_map(|name| ["-u".to_owned(), name.clone()])
        .collect();
    if program.contains('=') {
        wrapped.extend(["/bin/sh", "-c", "exec \"$0\" \"$@\""].map(str::to_owned));
    }
    wrapped.push(program.to_owned());
    wrapped.extend(args.iter().cloned());
    Ok(("/usr/bin/env".into(), wrapped))
}

/// Omnigraph's variables among `names`, every `OMNIGRAPH_*` one in any ASCII case
/// ([`crate::cli::omnigraph_variables`], the one rule the probe of the agent's CLI follows
/// too), except those the agent's own settings set.
fn credential_variables(
    names: impl Iterator<Item = std::ffi::OsString>,
    configured: &std::collections::BTreeMap<String, String>,
) -> Vec<String> {
    let kept: Vec<&str> = configured.keys().map(String::as_str).collect();
    crate::cli::omnigraph_variables(names, &kept)
}

#[cfg(test)]
mod credential_tests {
    use super::*;

    /// A program path holding `=` still runs, with the variables removed: `env` would read it
    /// as an assignment.
    #[cfg(unix)]
    #[test]
    fn a_program_whose_path_holds_an_equals_sign_runs_without_the_variables() {
        let dir = std::env::temp_dir().join(format!("studio-agent=dir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("agent");
        std::fs::write(
            &program,
            "#!/bin/sh\necho \"ran $1 ${STUDIO_TEST_GONE:-unset}\"\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (command, args) = without_variables(
            &["STUDIO_TEST_GONE".to_owned()],
            &program.to_string_lossy(),
            &["one".to_owned()],
        )
        .unwrap();
        let output = std::process::Command::new(command)
            .args(args)
            .env("STUDIO_TEST_GONE", "secret")
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout), "ran one unset\n");
        assert_eq!(
            without_variables(&[], "npx", &["x".into()]).unwrap(),
            ("npx".into(), vec!["x".to_owned()])
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Set for this test binary when it runs as the launcher or the agent.
    const STAND_IN: &str = "STUDIO_TEST_STAND_IN";
    /// The test that is the launcher or the agent when this test binary runs as one.
    const STAND_IN_TEST: &str = "host::credential_tests::stands_in_for_studio_or_the_agent";
    /// Where the stand-in agent's own arguments start.
    const AGENT: &str = "studio-test-agent";

    /// What `the_launcher_starts_the_agent_without_the_variables` starts this test binary as:
    /// Studio's launcher, as `main` dispatches it, or the agent, which prints its arguments and
    /// what it inherited and exits with 7. Run as a test, it does nothing.
    #[test]
    fn stands_in_for_studio_or_the_agent() {
        if std::env::var_os(STAND_IN).is_none() {
            return;
        }
        let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
        if let Some(at) = args.iter().position(|arg| arg == crate::LAUNCH_COMMAND) {
            std::process::exit(crate::launch_agent(args[at + 1..].iter().cloned()));
        }
        if let Some(at) = args.iter().position(|arg| arg == AGENT) {
            let given: Vec<String> = args[at + 1..]
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            println!(
                "agent {given:?} gone={:?} kept={:?}",
                std::env::var_os("STUDIO_TEST_GONE"),
                std::env::var_os("STUDIO_TEST_KEPT"),
            );
            std::process::exit(7);
        }
    }

    /// The launcher Windows starts the agent through runs it without the variables, with its
    /// program and every argument as given, and exits as it does. This test binary stands in
    /// for Studio and for the agent, so the platform's command line carries the arguments both
    /// times, as it does for Studio's executable.
    #[test]
    fn the_launcher_starts_the_agent_without_the_variables() {
        let studio = std::env::current_exe().unwrap();
        // libtest's own arguments, which run only the stand-in test.
        let libtest = ["--exact", STAND_IN_TEST, "--nocapture", "--"].map(str::to_owned);
        let given = [
            "one",
            "two words",
            "a \"quoted\" word",
            "",
            "--",
            "trailing\\",
            "100%",
        ]
        .map(str::to_owned);
        let mut agent_args = libtest.to_vec();
        agent_args.push(AGENT.to_owned());
        agent_args.extend(given.iter().cloned());
        let removed = ["STUDIO_TEST_GONE".to_owned()];
        let program = studio.to_string_lossy();
        let launcher = crate::launch::arguments(&removed, &program, &agent_args);
        #[cfg(windows)]
        {
            assert_eq!(
                without_variables(&removed, &program, &agent_args).unwrap(),
                (studio.clone(), launcher.clone()),
                "Windows has no `env`: the agent starts through Studio's launcher"
            );
            // With nothing to remove too: only the launcher's job ends what the agent starts.
            assert_eq!(
                without_variables(&[], "npx", &["x".to_owned()]).unwrap(),
                (
                    studio.clone(),
                    crate::launch::arguments(&[], "npx", &["x".to_owned()])
                ),
            );
        }
        let output = std::process::Command::new(&studio)
            .args(&libtest)
            .args(&launcher)
            .env(STAND_IN, "1")
            .env("STUDIO_TEST_GONE", "secret")
            .env("STUDIO_TEST_KEPT", "kept")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let agent = stdout
            .lines()
            .find(|line| line.starts_with("agent "))
            .unwrap_or_else(|| panic!("the agent did not run: {stdout}"));
        assert_eq!(
            agent,
            format!("agent {given:?} gone=None kept=Some(\"kept\")")
        );
        assert_eq!(
            output.status.code(),
            Some(7),
            "the launcher exits as the agent does"
        );
        assert!(
            output.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn the_agent_starts_without_omnigraph_credentials() {
        let names = [
            "PATH",
            "OMNIGRAPH_TOKEN_PERSONAL",
            "OMNIGRAPH_BEARER_TOKEN",
            "OMNIGRAPH_STUDIO_TOKEN",
            "OMNIGRAPH_PROFILE",
            "ANTHROPIC_API_KEY",
            "AWS_PROFILE",
            "OMNIGRAPH_HOME",
            "OMNIGRAPH_MR_BEARER_TOKEN",
            "OMNIGRAPH_SERVER_BEARER_TOKENS_JSON",
        ]
        .map(std::ffi::OsString::from);
        let mut configured = std::collections::BTreeMap::new();
        configured.insert("OMNIGRAPH_HOME".to_owned(), "/x".to_owned());
        assert_eq!(
            credential_variables(names.into_iter(), &configured),
            [
                "OMNIGRAPH_BEARER_TOKEN",
                "OMNIGRAPH_MR_BEARER_TOKEN",
                "OMNIGRAPH_PROFILE",
                "OMNIGRAPH_SERVER_BEARER_TOKENS_JSON",
                "OMNIGRAPH_STUDIO_TOKEN",
                "OMNIGRAPH_TOKEN_PERSONAL",
            ]
        );

        // Windows reads a variable by its name in any case, and settings set it in any case;
        // names are matched so on every system, as the probe of the agent's CLI matches them.
        let names = [
            "omnigraph_profile",
            "Omnigraph_Token_Work",
            "omnigraph_home",
            "PATH",
        ]
        .map(std::ffi::OsString::from);
        assert_eq!(
            credential_variables(names.into_iter(), &configured),
            ["Omnigraph_Token_Work", "omnigraph_profile"]
        );
    }
}
