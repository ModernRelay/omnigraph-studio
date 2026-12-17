//! A session as it runs: one entity per conversation, shared by every view that shows it (the
//! agent panel in a dock, a session's tab in the center, in any window). It holds what the
//! conversation is (its agent's program, its events, the streamed text, what it waits on) and the
//! composer's draft; each view keeps only how it draws it (its list's scroll, its folds' motion,
//! its own composer editor over the shared draft), as Zed's split editors keep their own views of
//! one buffer.
//!
//! A session's entity lives while a view shows it, and while its agent works after the last view
//! has gone, so closing a tab or showing another session neither stops a turn nor loses it: the
//! turn runs to its end, the conversation is kept, and the entity goes, ending the program, once
//! nothing shows it and it is idle. Showing the session again while it lives shows it as it is,
//! still streaming.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_provider::{
    Access, AgentEvent, Answer, Command, Decision, DemoProvider, InteractionId, Message,
    PromptContext, Provider, ProviderId, Session, SessionConfig,
};
use editor::MultiBuffer;
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EventEmitter, Global, Task, WeakEntity,
};
use markdown::Markdown;
use studio_ui::motion as studio_motion;

use crate::clock::DrivenClock;
use crate::conversation::{Conversation, EntryKind, Fold};
use crate::conversation_lock::{ConversationLock, ConversationLocks};
use crate::history::{Appended, Landing, ReadOne};
use crate::journal::{self, Head, Record};
use crate::launch::{LaunchConfig, LocalAgents, ProviderSession};
use crate::motion::time;
use crate::sessions::{self, SavedEntry, SavedSession, SessionRow, SessionStore, now_ms};

/// What a reply shows while it is written, after its last word.
const CARET: &str = " \u{258D}";

/// The most events taken in one update: a flood from the agent is drawn an update at a time,
/// and the frames between them are drawn (review of PR #232, finding 9).
const EVENTS_PER_UPDATE: usize = 256;

/// How often a session under test looks for its agent's events. Its program's threads send
/// them, and in Studio their send wakes the task that waits for them. GPUI's test scheduler
/// takes a wake from its own thread only, and counts any other as a test that is not
/// deterministic; so under test the task looks on the executor's clock instead, and only the
/// test's thread ever wakes it.
const TEST_POLL: Duration = Duration::from_millis(10);

/// What a live session's program is in tests: a stand-in that speaks a provider's protocol.
#[cfg(test)]
pub(crate) struct TestPrograms(pub Box<dyn Fn() -> Box<dyn Provider>>);

#[cfg(test)]
impl Global for TestPrograms {}

/// What a conversation with history says when its agent starts without it.
pub(crate) const FRESH: &str =
    "Fresh context: the agent does not remember the earlier conversation.";

/// What a conversation says when its agent could not continue the earlier conversation. The
/// message waiting for it was not sent, and is not sent again into a fresh context on the
/// person's behalf: it was written to the conversation they had (third review of PR #232,
/// finding 10).
pub(crate) const NOT_RESUMED: &str = "The agent could not resume this conversation, so your \
    message was not sent. Send it again to start fresh.";

/// Why a generation started with what is no longer chosen ends.
const CHANGED: &str = "Settings changed: the agent restarts with your next message.";

/// The title of a session nothing was said in yet.
pub(crate) const NEW_TITLE: &str = "New session";

/// What changed, for the views to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveEvent {
    /// The conversation's entries changed: these, and there are now `rows` of them.
    Changed { changed: Vec<usize>, rows: usize },
    /// Its title, agent or model changed (a tab's title and icon).
    Named,
    /// Its first `rows` entries went, to keep it within its budget, and one notice stands in
    /// their place: the rows after move up.
    Released { rows: usize },
}

pub struct LiveSession {
    pub(crate) id: String,
    pub(crate) title: String,
    created_ms: u64,
    pub(crate) provider: ProviderId,
    /// The model chosen, by the id its program gave (`None`: the program's own default), kept
    /// with the session.
    pub(crate) model: Option<String>,
    /// The effort chosen for it, by the id its program gave (`None`: the model's own default).
    pub(crate) effort: Option<String>,
    /// The recorded demo in place of the provider's program.
    pub(crate) demo: bool,
    /// What its agent may do without asking, which its program is told at launch.
    pub(crate) access: Access,
    /// The provider's own conversation (Claude Code's session, Codex's thread) and where it
    /// ran, which the next generation resumes when it runs there too, so the agent remembers
    /// what was said; kept with the session.
    pub(crate) provider_session: Option<ProviderSession>,
    /// The folder picked for this session under its composer, kept with it: where its agent
    /// works in place of the setting's or Studio's own ([`LocalAgents::asked`]).
    pub(crate) folder: Option<PathBuf>,
    /// The running generation was asked to resume the provider's conversation and has not yet
    /// said whether it did.
    resuming: bool,
    /// The lock on the provider's conversation the generation runs ([`crate::conversation_lock`]),
    /// so no other Studio runs it too: taken before a resumed conversation's program starts, or
    /// when a fresh one's program names it, and let go once that generation's tree is reaped.
    lock: Option<ConversationLock>,
    /// The running generation's launch configuration: what its program was started with,
    /// fixed until it ends. `None` while no program runs.
    launched: Option<LaunchConfig>,
    /// The window the person last wrote from: the window the next generation's command acts
    /// in, and the one whose description goes with each message (spec 056).
    window: Option<AnyWindowHandle>,
    /// What the running generation was last told the person is looking at: one window of the
    /// workspace snapshot. A message carries it again only once it has changed; a new
    /// generation is told afresh.
    shared: Option<studio_workspace::workspace_snapshot::WorkspaceSnapshot>,
    /// Each message given to a program, as it was given, for tests.
    #[cfg(test)]
    pub(crate) given: Vec<Message>,
    /// The running generation as its session's assembler names it, which every interaction it
    /// asks carries (`InteractionId::generation`).
    generation: Option<agent_provider::Generation>,
    /// Why the running generation's authority was withdrawn ([`Self::end_generation`]): the
    /// settings no longer allow what it runs. Messages are refused until its tree is reaped.
    ending: Option<String>,
    store: Entity<SessionStore>,
    session: Option<Session>,
    pub(crate) conversation: Conversation,
    /// Each reply's rendered markdown, by its entry.
    pub(crate) markdown: HashMap<usize, Entity<Markdown>>,
    /// The replies drawn with the caret, which are looked at again after every change: one
    /// loses its caret when its text has all shown, which changes no entry.
    caret: BTreeSet<usize>,
    /// The replies whose markdown source was made, in order, for tests: a change makes the
    /// sources of the entries it changed, never every reply's.
    #[cfg(test)]
    pub(crate) sources: Vec<usize>,
    /// The composer's text, which every view's composer edits.
    pub(crate) draft: Entity<MultiBuffer>,
    /// How many views show it.
    views: usize,
    _events: Option<Task<()>>,
    /// Moves the demo's clock with GPUI's while a pause of the demo waits on it.
    _clock: Option<Task<()>>,
    /// The demo's clock, for the test that holds an idle demo to costing nothing.
    #[cfg(test)]
    pub(crate) clock: Option<Arc<DrivenClock>>,
    ticker: Option<Task<()>>,
    /// Messages the session accepted whose end the conversation has not applied yet: from the
    /// moment [`Session::say`] takes one until its `TurnEnded` is drawn. What keeps the session,
    /// its program and its events while work is under way (third review of PR #232, finding 7).
    accepted: usize,
    /// Messages the person sent that wait for their session's file to hold them before the
    /// agent is given them, in the order sent.
    outbox: VecDeque<Outgoing>,
    tickets: u64,
    /// While a session the list showed from its index is read in full: the messages written
    /// meanwhile, and the window each came from, sent once it is.
    opening: Option<Vec<(String, Option<AnyWindowHandle>)>>,
    /// The kept form of each of its entries from `lead` on, as last taken: what the store is
    /// given, shared, and what its journal's records are made from.
    kept: Vec<Arc<SavedEntry>>,
    /// What each kept entry weighs ([`sessions::weight`]), and what they weigh together: what
    /// the session holds, against [`agent_provider::Budget::live_session_bytes`].
    weights: Vec<usize>,
    pub(crate) held: usize,
    /// Entries shown before the kept ones that are not the session's own: the notice that
    /// stands for those its bounds let go.
    lead: usize,
    /// The ordinal of its first kept entry: how many of its entries were let go before it.
    pub(crate) origin: u64,
    /// Whether an entry's kept form changed since the store was last given the session.
    unkept: bool,
    /// The head and draft the store was last given.
    submitted: Option<(Head, String)>,
    /// Its journal's chain as this session has made it.
    journal: Chain,
    journal_flush: Option<Task<()>>,
    last_tick: Option<Instant>,
}

/// A message the person sent, waiting for the save that holds it to land.
struct Outgoing {
    message: Message,
    ticket: u64,
    landed: Option<Result<(), String>>,
}

/// The state of a session's journal ([`crate::journal`]): the one its last record made (or its
/// file holds), and each kept entry as that state has it.
#[derive(Default)]
struct Chain {
    seq: u64,
    entries: Vec<Arc<SavedEntry>>,
    head: Option<Head>,
    /// Kept entries changed since the last record, by their place among the kept.
    unjournaled: BTreeSet<usize>,
}

impl EventEmitter<LiveEvent> for LiveSession {}

/// Every session that runs in this Studio, by id: weakly while views hold it, strongly while
/// its agent works with no view.
#[derive(Default)]
pub(crate) struct LiveSessions {
    live: HashMap<String, WeakEntity<LiveSession>>,
    kept: HashMap<String, Entity<LiveSession>>,
}

impl Global for LiveSessions {}

pub(crate) fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("s{}-{}", now_ms(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// The running session `id`, if one is.
pub(crate) fn running(id: &str, cx: &App) -> Option<Entity<LiveSession>> {
    cx.try_global::<LiveSessions>()?.live.get(id)?.upgrade()
}

/// Every session that runs in this Studio, whichever view shows it or none does.
pub(crate) fn all(cx: &App) -> Vec<Entity<LiveSession>> {
    cx.try_global::<LiveSessions>()
        .map(|sessions| {
            sessions
                .live
                .values()
                .filter_map(WeakEntity::upgrade)
                .collect()
        })
        .unwrap_or_default()
}

/// The session `id` as it runs: the one already running, or the kept one made live (its agent
/// starts when the person next writes). One the list showed from its index is read in full,
/// off the main thread, and shown once it is. `None` for an id neither runs nor is kept.
pub(crate) fn live(
    id: &str,
    store: &Entity<SessionStore>,
    cx: &mut App,
) -> Option<Entity<LiveSession>> {
    if let Some(running) = running(id, cx) {
        return Some(running);
    }
    let held = store.read(cx).get(id).cloned();
    let row = store.read(cx).row(id).cloned();
    let store = store.clone();
    let live = match (held, row) {
        (Some(saved), _) => cx.new(|cx| LiveSession::restored(store, &saved, cx)),
        (None, Some(row)) => cx.new(|cx| LiveSession::opening(store, &row, cx)),
        (None, None) => return None,
    };
    register(&live, cx);
    Some(live)
}

/// A new session nothing was said in, with `provider` and its `model` and `effort`.
pub(crate) fn fresh(
    store: &Entity<SessionStore>,
    provider: ProviderId,
    model: Option<String>,
    effort: Option<String>,
    demo: bool,
    cx: &mut App,
) -> Entity<LiveSession> {
    let store = store.clone();
    let live = cx.new(|cx| {
        let mut live = LiveSession::new(store, new_id(), cx);
        live.provider = provider;
        live.model = model;
        live.effort = effort;
        live.demo = demo;
        live
    });
    register(&live, cx);
    live
}

/// How long an agent's program is given to end after TERM when Studio quits, before its tree
/// is killed: within the time GPUI gives quit handlers.
const QUIT_GRACE: std::time::Duration = std::time::Duration::from_millis(150);

/// Every session Studio holds, each once: those a view shows and those kept with none. A kept
/// session is also among the live ones, so the two are joined by entity, never chained (third
/// review of PR #232, finding 7: a kept running session was told twice it was cut off).
pub(crate) fn every_session(cx: &App) -> Vec<Entity<LiveSession>> {
    let Some(sessions) = cx.try_global::<LiveSessions>() else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    sessions
        .live
        .values()
        .filter_map(WeakEntity::upgrade)
        .chain(sessions.kept.values().cloned())
        .filter(|live| seen.insert(live.entity_id()))
        .collect()
}

/// Ends every agent's program, and what it started, when Studio quits (finding 5 of PR #232's
/// review, and round 2): `sessions`, taken once before anything is kept, and generations
/// retired a moment ago alike, through the registry every supervisor stays in until its tree is
/// reaped. Each is given [`QUIT_GRACE`] after TERM, within GPUI's time for quitting. Called
/// after the sessions were kept, so what each was doing is kept as it was.
pub(crate) fn end_all(
    sessions: &[Entity<LiveSession>],
    cx: &mut App,
) -> impl std::future::Future<Output = ()> + use<> {
    // The sessions' own ends close their workers too. Their conversations' locks are let go
    // once every tree is reaped.
    let locks: Vec<ConversationLock> = sessions
        .iter()
        .filter_map(|live| {
            live.update(cx, |live, _| {
                drop(live.session.take());
                live.lock.take()
            })
        })
        .collect();
    let reaped = agent_provider::shutdown_all(QUIT_GRACE);
    async move {
        reaped.await;
        drop(locks);
    }
}

/// What Studio's write thread says back, waited for without holding a thread. Under test it is
/// looked at on the executor's clock, as the agent's events are ([`TEST_POLL`]): the write
/// thread's send would wake the task from a thread GPUI's test scheduler does not own. `None`
/// when the write thread said nothing (it stopped).
pub(crate) async fn landed<T>(landing: Landing<T>, cx: &mut gpui::AsyncApp) -> Option<T> {
    let landed = match landing {
        Landing::Now(value) => return Some(value),
        Landing::Later(landed) => landed,
    };
    if !cx.background_executor().is_test() {
        return landed.recv().await.ok();
    }
    loop {
        match landed.try_recv() {
            Ok(value) => return Some(value),
            Err(smol::channel::TryRecvError::Closed) => return None,
            Err(smol::channel::TryRecvError::Empty) => {
                cx.background_executor().timer(TEST_POLL).await;
            }
        }
    }
}

fn register(live: &Entity<LiveSession>, cx: &mut App) {
    let id = live.read(cx).id.clone();
    let sessions = cx.default_global::<LiveSessions>();
    sessions.live.retain(|_, held| held.upgrade().is_some());
    sessions.live.insert(id, live.downgrade());
}

impl LiveSession {
    fn new(store: Entity<SessionStore>, id: String, cx: &mut Context<Self>) -> Self {
        // While it is open the history never lets it go, so the way back to it, its approval or
        // its Stop, is never lost (round 2 of PR #232's review, finding 9).
        store.update(cx, |store, _| store.pin(&id));
        {
            let (store, id) = (store.downgrade(), id.clone());
            cx.on_release(move |_, cx| {
                store.update(cx, |store, _| store.unpin(&id)).ok();
            })
            .detach();
        }
        // Its program's tree ends as its session drops; its conversation's lock is let go once
        // the tree is reaped, not before.
        cx.on_release(|this: &mut Self, cx| {
            let lock = this.lock.take();
            if let Some(session) = this.session.take() {
                let reaped = session.end();
                cx.background_spawn(async move {
                    reaped.await;
                    drop(lock);
                })
                .detach();
            }
        })
        .detach();
        let draft = cx.new(|cx| {
            let buffer = cx.new(|cx| language::Buffer::local("", cx));
            MultiBuffer::singleton(buffer, cx)
        });
        Self {
            id,
            title: NEW_TITLE.to_owned(),
            created_ms: now_ms(),
            provider: ProviderId::ClaudeCode,
            model: None,
            effort: None,
            demo: false,
            access: Access::Ask,
            provider_session: None,
            folder: None,
            resuming: false,
            lock: None,
            launched: None,
            window: None,
            shared: None,
            #[cfg(test)]
            given: Vec::new(),
            generation: None,
            ending: None,
            store,
            session: None,
            conversation: Conversation::default(),
            markdown: HashMap::new(),
            caret: BTreeSet::new(),
            #[cfg(test)]
            sources: Vec::new(),
            draft,
            views: 0,
            _events: None,
            _clock: None,
            #[cfg(test)]
            clock: None,
            ticker: None,
            accepted: 0,
            outbox: VecDeque::new(),
            tickets: 0,
            opening: None,
            kept: Vec::new(),
            weights: Vec::new(),
            held: 0,
            lead: 0,
            origin: 0,
            unkept: false,
            submitted: None,
            journal: Chain::default(),
            journal_flush: None,
            last_tick: None,
        }
    }

    /// A kept session, shown as it was; its agent starts when the person next writes.
    fn restored(store: Entity<SessionStore>, saved: &SavedSession, cx: &mut Context<Self>) -> Self {
        let mut live = Self::new(store, saved.id.clone(), cx);
        live.take_saved(saved, cx);
        live
    }

    /// A session the list shows from its index, read in full off the main thread: shown empty
    /// under its title until it is, and nothing of it kept meanwhile, so what it holds is
    /// never written over.
    fn opening(store: Entity<SessionStore>, row: &SessionRow, cx: &mut Context<Self>) -> Self {
        let mut live = Self::new(store.clone(), row.id.clone(), cx);
        live.title = row.title.clone();
        live.created_ms = row.created_ms;
        live.opening = Some(Vec::new());
        let id = row.id.clone();
        let read = store.read(cx).open(&id);
        cx.spawn(async move |this, cx| {
            let read = landed(read, cx).await.unwrap_or(ReadOne::Missing);
            let opened = store.update(cx, |store, cx| {
                let opened = store.opened(&id, read);
                cx.notify();
                opened
            });
            this.update(cx, |this, cx| this.open(opened, cx)).ok();
        })
        .detach();
        live
    }

    /// The session read in full: shown as it was, and what was written while it was read is
    /// sent now.
    fn open(&mut self, opened: Result<SavedSession, String>, cx: &mut Context<Self>) {
        // Opened once: a second read's answer would replace what was shown and said since.
        let Some(waiting) = self.opening.take() else {
            return;
        };
        match opened {
            Ok(saved) => {
                self.take_saved(&saved, cx);
                cx.emit(LiveEvent::Named);
            }
            Err(why) => {
                let now = studio_motion::now(cx);
                self.conversation.push(
                    EntryKind::Notice {
                        text: format!("Studio could not open this session. {why}"),
                        error: true,
                    },
                    now,
                );
            }
        }
        let rows = self.conversation.entries.len();
        cx.emit(LiveEvent::Changed {
            changed: (0..rows).collect(),
            rows,
        });
        self.after_change(cx);
        for (text, from) in waiting {
            self.say(text, from, cx);
        }
        self.release_if_idle(cx);
    }

    /// Takes in a kept session: its conversation restored, its kept form and its journal's
    /// state as the store has them, so nothing is taken again until it changes.
    fn take_saved(&mut self, saved: &SavedSession, cx: &mut Context<Self>) {
        let now = studio_motion::now(cx);
        self.title = saved.title.clone();
        self.created_ms = saved.created_ms;
        self.provider = saved.provider_id();
        self.model = saved.model();
        self.effort = saved.effort.clone();
        self.demo = saved.demo;
        // Kept with the agent that named it, never taken for the session's agent now.
        self.provider_session = saved
            .provider_conversation
            .as_ref()
            .and_then(ProviderSession::of_kept);
        self.folder = saved.folder.clone();
        if let Some(folder) = self.folder.clone() {
            crate::launch::check_folder(folder, false, cx);
        }
        self.conversation = sessions::restore(saved, now);
        self.lead = self.conversation.entries.len() - saved.entries.len();
        self.origin = saved.earlier;
        self.kept = saved.entries.clone();
        self.weights = self
            .kept
            .iter()
            .map(|entry| sessions::weight(entry))
            .collect();
        self.held = self.weights.iter().sum();
        self.unkept = false;
        self.submitted = Some((saved.head(), saved.draft.clone()));
        self.journal = Chain {
            seq: saved.journal,
            entries: saved.entries.clone(),
            head: Some(saved.head()),
            unjournaled: BTreeSet::new(),
        };
        if !saved.draft.is_empty()
            && let Some(buffer) = self.draft.read(cx).as_singleton()
            && buffer.read(cx).is_empty()
        {
            buffer.update(cx, |buffer, cx| buffer.set_text(saved.draft.as_str(), cx));
        }
        let every: Vec<usize> = (0..self.conversation.entries.len()).collect();
        self.refresh_markdown(&every, cx);
        self.conversation.take_changed();
        self.conversation.take_touched();
    }

    /// A view shows it.
    pub(crate) fn attach(&mut self) {
        self.views += 1;
    }

    /// A view no longer shows it. With none left it is kept as it is, and goes once its agent is
    /// idle ([`Self::release_if_idle`]).
    pub(crate) fn detach(&mut self, cx: &mut Context<Self>) {
        self.views = self.views.saturating_sub(1);
        if self.views == 0 {
            self.persist(cx);
            let entity = cx.entity();
            cx.default_global::<LiveSessions>()
                .kept
                .insert(self.id.clone(), entity);
            self.release_if_idle(cx);
        }
    }

    /// Lets the entity go (ending its agent's program) when no view shows it and its agent is
    /// idle.
    fn release_if_idle(&mut self, cx: &mut Context<Self>) {
        if self.views == 0 && !self.busy() {
            self.persist(cx);
            if cx.has_global::<LiveSessions>() {
                cx.global_mut::<LiveSessions>().kept.remove(&self.id);
            }
        }
    }

    /// How many views show it, for tests.
    #[cfg(test)]
    pub(crate) fn views(&self) -> usize {
        self.views
    }

    fn provider_for(&mut self, cx: &mut Context<Self>) -> Box<dyn Provider> {
        #[cfg(test)]
        if !self.demo
            && let Some(programs) = cx.try_global::<TestPrograms>()
        {
            return (programs.0)();
        }
        if self.demo {
            let clock = DrivenClock::new(studio_motion::now(cx));
            let driven = clock.clone();
            // Moved only while a pause of the demo waits on it: a demo that waits on the person,
            // or has played out, wakes the main thread no more (fourth review of #235, finding
            // 8). Dropped with the session, which ends the loop.
            self._clock = Some(cx.spawn(async move |_, cx| {
                loop {
                    if !driven.waited_on() {
                        if landed(Landing::Later(driven.pause_begun()), cx)
                            .await
                            .is_none()
                        {
                            break;
                        }
                        continue;
                    }
                    cx.background_executor().timer(time::STREAM_TICK / 2).await;
                    // The pause it was started for may have ended meanwhile (the last move passed
                    // it): with nothing waiting, it is not moved again.
                    if driven.waited_on() {
                        driven.set(cx.update(|cx| studio_motion::now(cx)));
                    }
                }
            }));
            #[cfg(test)]
            {
                self.clock = Some(clock.clone());
            }
            let clock: Arc<dyn agent_provider::Clock> = clock;
            Box::new(DemoProvider { clock })
        } else {
            agent_provider::local(self.provider)
        }
    }

    /// The launch configuration the next generation would start from, validated: the agent,
    /// model and access chosen, and, for a live agent, local agents turned on and a working
    /// folder Studio has found. `Err` says why none may start.
    pub(crate) fn next_launch(&self, cx: &App) -> Result<LaunchConfig, String> {
        let (folder, make_folder) = if self.demo {
            (std::env::temp_dir(), false)
        } else {
            let agents = cx.try_global::<LocalAgents>().cloned().unwrap_or_default();
            let folder = agents.folder(self.folder.as_deref())?;
            // An agent the last look found unusable is not started: why is said here, not as
            // the program's failure.
            if let Some(why) = crate::found::why_not(self.provider, cx) {
                return Err(why);
            }
            folder
        };
        // The provider's own conversation, continued, so the agent remembers it: only by the
        // live agent that had it, in the folder it ran in.
        let resume = self
            .provider_session
            .as_ref()
            .filter(|kept| kept.resumable(self.provider, self.demo, &folder))
            .map(|kept| kept.id.clone());
        // The demo is told nothing; a live agent what the person lets it reach of Studio.
        let context = if self.demo {
            PromptContext::default()
        } else {
            cx.try_global::<LocalAgents>()
                .cloned()
                .unwrap_or_default()
                .context(self.window)
        };
        Ok(LaunchConfig {
            provider: self.provider,
            model: self.model.clone(),
            effort: self.effort.clone(),
            demo: self.demo,
            folder,
            make_folder,
            access: self.access,
            // The demo is a replay, which records nothing.
            recording: !self.demo && agent_provider::recording_dir().is_some(),
            resume,
            context,
        })
    }

    /// The running generation's launch configuration, if a program runs.
    pub(crate) fn launched(&self) -> Option<&LaunchConfig> {
        self.launched.as_ref()
    }

    /// The access the panel shows: the running generation's, else the next one's.
    pub(crate) fn shown_access(&self) -> Access {
        self.launched
            .as_ref()
            .map_or(self.access, |launched| launched.access)
    }

    /// Whether the agent the panel shows may control Studio: the running generation's
    /// launch says, else the setting, as the next one would start.
    pub(crate) fn shown_control(&self, cx: &App) -> bool {
        match &self.launched {
            Some(launched) => launched.context.control.is_some(),
            None => cx
                .try_global::<LocalAgents>()
                .is_some_and(|agents| agents.control),
        }
    }

    /// The model the panel shows: the running generation's, else the next one's.
    pub(crate) fn shown_model(&self) -> Option<&str> {
        self.launched
            .as_ref()
            .map_or(&self.model, |launched| &launched.model)
            .as_deref()
    }

    /// The effort the panel shows: the running generation's, else the next one's.
    pub(crate) fn shown_effort(&self) -> Option<&str> {
        self.launched
            .as_ref()
            .map_or(&self.effort, |launched| &launched.effort)
            .as_deref()
    }

    /// Reconciles the running generation with what would start now (second review of PR #232,
    /// finding 1). One the settings or choices no longer allow has its authority withdrawn
    /// ([`Self::end_generation`]): its turn is stopped, within the session's deadline, and its
    /// program ended.
    pub(crate) fn reconcile(&mut self, cx: &mut Context<Self>) {
        let Some(launched) = &self.launched else {
            cx.emit(LiveEvent::Named);
            cx.notify();
            return;
        };
        let why = match self.next_launch(cx) {
            Err(why) => Some(why),
            Ok(next) if !launched.same_scope(&next) => Some(CHANGED.to_owned()),
            Ok(_) => None,
        };
        if let Some(why) = why {
            self.end_generation(why, cx);
        }
        cx.emit(LiveEvent::Named);
        cx.notify();
    }

    /// Withdraws the running generation's authority for `why`, for good (third review of PR
    /// #232, finding 3): its session refuses every decision, answer and message from now on,
    /// settles what waits, stops its turn and ends its program, each through the events any end
    /// sends. Messages are refused here too until its program's tree is reaped ([`Self::reap`]).
    /// False when there was no program to end.
    fn end_generation(&mut self, why: String, cx: &mut Context<Self>) -> bool {
        if self.ending.is_some() {
            return true;
        }
        let Some(session) = &self.session else {
            return false;
        };
        session.revoke(why.clone());
        self.ending = Some(why);
        cx.notify();
        true
    }

    /// Its program has exited: the generation is over once the program's tree is reaped, which
    /// is awaited, and the next message starts another (or, while it was ending, is refused
    /// until then). Every turn's end came before the exit and is applied.
    fn reap(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.take() else {
            self.restart();
            return;
        };
        let generation = self.generation;
        let reaped = session.end();
        cx.spawn(async move |this, cx| {
            reaped.await;
            this.update(cx, |this, cx| {
                // One started since is its own.
                if this.session.is_none() && this.generation == generation {
                    this.restart();
                    this.persist(cx);
                    this.release_if_idle(cx);
                    cx.emit(LiveEvent::Named);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Starts the conversation's agent if it is not running; false when it cannot start.
    fn ensure_session(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(why) = &self.ending {
            let why = format!("Not sent: {why}");
            let now = studio_motion::now(cx);
            self.conversation.apply(AgentEvent::Notice(why), now);
            self.after_change(cx);
            return false;
        }
        if !self.demo {
            // The folder it would start in is checked, and one found missing is looked at again:
            // the person may have made it since.
            let agents = cx.try_global::<LocalAgents>().cloned().unwrap_or_default();
            if let Some(asked) = agents.asked(self.folder.as_deref()) {
                let again =
                    agents.found(self.folder.as_deref()) == Some(&crate::launch::Folder::Missing);
                crate::launch::check_folder(asked, again, cx);
            }
        }
        let next = match self.next_launch(cx) {
            Ok(next) => next,
            Err(why) => {
                // What runs no longer may: it ends, saying why, and the message is not sent.
                if !self.end_generation(why.clone(), cx) {
                    let now = studio_motion::now(cx);
                    self.conversation.apply(AgentEvent::Notice(why), now);
                    self.after_change(cx);
                }
                return false;
            }
        };
        if self.session.is_some() && !self.conversation.gone {
            if self
                .launched
                .as_ref()
                .is_some_and(|launched| launched.same_scope(&next))
            {
                return true;
            }
            // Started with what is no longer chosen: it ends, and the message waits for the
            // person to send it again once it has.
            self.end_generation(CHANGED.to_owned(), cx);
            return self.ensure_session(cx);
        }
        // A conversation another Studio runs is not resumed here: the message is not sent, and
        // the conversation is kept to resume once it is free.
        if let Some(id) = &next.resume
            && let Err(why) = self.hold(next.provider, id, cx)
        {
            let now = studio_motion::now(cx);
            self.conversation
                .apply(AgentEvent::Notice(format!("Not sent: {why}")), now);
            self.after_change(cx);
            return false;
        }
        let config = SessionConfig {
            model: next.model.clone(),
            effort: next.effort.clone(),
            cwd: next.folder.clone(),
            make_cwd: next.make_folder,
            access: next.access,
            resume: next.resume.clone(),
            context: next.context.clone(),
        };
        match self.provider_for(cx).start(config) {
            Ok(session) => {
                let events = session.events.clone();
                self.generation = Some(session.generation());
                self.session = Some(session);
                self.resuming = next.resume.is_some();
                self.launched = Some(next);
                self.conversation.gone = false;
                self._events = Some(cx.spawn(async move |this, cx| {
                    let polled = cx.background_executor().is_test();
                    loop {
                        let first = if polled {
                            match events.try_recv() {
                                Ok(event) => event,
                                Err(_) if events.is_closed() => break,
                                Err(_) => {
                                    cx.background_executor().timer(TEST_POLL).await;
                                    continue;
                                }
                            }
                        } else {
                            match events.recv().await {
                                Ok(event) => event,
                                Err(_) => break,
                            }
                        };
                        let mut batch = vec![first];
                        while batch.len() < EVENTS_PER_UPDATE
                            && let Ok(more) = events.try_recv()
                        {
                            batch.push(more);
                        }
                        if this
                            .update(cx, |this, cx| this.on_events(batch, cx))
                            .is_err()
                        {
                            break;
                        }
                        // The rest wait for the next turn of the main thread's loop.
                        cx.background_executor().timer(Duration::ZERO).await;
                    }
                }));
                true
            }
            Err(error) => {
                // Nothing runs the conversation.
                self.lock = None;
                let now = studio_motion::now(cx);
                self.conversation.apply(AgentEvent::Notice(error.0), now);
                self.after_change(cx);
                false
            }
        }
    }

    /// Holds the lock on `provider`'s conversation `id` for the running generation, unless it
    /// already does: `Err` says why this Studio may not run it ([`ConversationLocks::hold`]).
    fn hold(&mut self, provider: ProviderId, id: &str, cx: &App) -> Result<(), String> {
        if self
            .lock
            .as_ref()
            .is_some_and(|lock| lock.holds(provider, id))
        {
            return Ok(());
        }
        let locks = cx.try_global::<ConversationLocks>().ok_or_else(|| {
            "Studio could not check that no other Studio has this conversation open.".to_owned()
        })?;
        self.lock = Some(locks.hold(provider, id)?);
        Ok(())
    }

    fn on_events(&mut self, events: Vec<AgentEvent>, cx: &mut Context<Self>) {
        let now = studio_motion::now(cx);
        let mut turn_over = false;
        let mut exited = false;
        for event in events {
            if let AgentEvent::Conversation { id, resumed } = &event {
                // Kept, so the next generation resumes it; one that could not resume says so.
                // The demo's is a recording's: what it said is not what a live agent remembers.
                self.provider_session = self
                    .launched
                    .as_ref()
                    .and_then(|launched| ProviderSession::of(id.clone(), launched));
                // The conversation it runs is held from the moment it is named; one another
                // Studio runs ends this generation, said.
                if let Some(kept) = self.provider_session.clone()
                    && let Err(why) = self.hold(kept.provider, &kept.id, cx)
                {
                    self.end_generation(why, cx);
                }
                if std::mem::take(&mut self.resuming) && !resumed {
                    self.conversation
                        .apply(AgentEvent::Notice(FRESH.to_owned()), now);
                }
                continue;
            }
            // It ended before it said: the conversation could not be resumed. The message
            // waiting for it was not sent, and the next starts a fresh context, as it says then.
            let refused = self.resuming && matches!(event, AgentEvent::Exited { .. });
            if refused {
                self.resuming = false;
                self.provider_session = None;
            }
            turn_over |= matches!(
                event,
                AgentEvent::TurnEnded { .. } | AgentEvent::Exited { .. }
            );
            if matches!(event, AgentEvent::TurnEnded { .. }) {
                // Its end is applied here, below: the obligation it held is met.
                self.accepted = self.accepted.saturating_sub(1);
            }
            exited |= matches!(event, AgentEvent::Exited { .. });
            self.conversation.apply(event, now);
            if refused {
                self.conversation
                    .apply(AgentEvent::Notice(NOT_RESUMED.to_owned()), now);
            }
        }
        if exited {
            // Its program takes nothing more: its run is over once its tree is reaped.
            self.reap(cx);
            // What its folder is now is looked at again for the next run: a folder that led
            // elsewhere when this one started (and so refused it) is found as it is, never
            // taken from the check that came before (fourth review of PR #232, finding 2).
            if !self.demo {
                let agents = cx.try_global::<LocalAgents>().cloned().unwrap_or_default();
                if let Some(asked) = agents.asked(self.folder.as_deref()) {
                    crate::launch::check_folder(asked, true, cx);
                }
            }
        }
        if self.conversation.is_streaming() {
            self.start_ticker(cx);
        }
        self.after_change(cx);
        if turn_over {
            self.persist(cx);
            self.release_if_idle(cx);
        }
    }

    /// Takes streamed text about 30 times a second while any waits.
    fn start_ticker(&mut self, cx: &mut Context<Self>) {
        if self.ticker.is_some() {
            return;
        }
        self.last_tick = Some(studio_motion::now(cx));
        self.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(time::STREAM_TICK).await;
                let more = this.update(cx, |this, cx| this.tick(cx)).unwrap_or(false);
                if !more {
                    break;
                }
            }
            this.update(cx, |this, _| this.ticker = None).ok();
        }));
    }

    fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        let now = studio_motion::now(cx);
        let elapsed = self
            .last_tick
            .map(|last| now.saturating_duration_since(last))
            .unwrap_or(time::STREAM_TICK);
        self.last_tick = Some(now);
        let all = !studio_motion::enabled(cx);
        let before = self.conversation.is_streaming();
        self.conversation.advance(elapsed, now, all);
        // A reply that has just finished loses its caret.
        self.after_change(cx);
        before && self.conversation.is_streaming()
    }

    /// Brings the markdown of the replies among `entries`, and of those drawn with the caret, up
    /// to the conversation; the entries whose markdown changed. The work is that of what
    /// changed, not of the whole conversation: a long one streaming into its last reply makes
    /// that reply's source alone.
    fn refresh_markdown(&mut self, entries: &[usize], cx: &mut Context<Self>) -> Vec<usize> {
        let mut changed = Vec::new();
        let mut looked: Vec<usize> = entries.iter().chain(&self.caret).copied().collect();
        looked.sort_unstable();
        looked.dedup();
        for index in looked {
            let Some(EntryKind::Reply(reply)) = self
                .conversation
                .entries
                .get(index)
                .map(|entry| &entry.kind)
            else {
                // A reply that moved into its trace as a note, or an entry that is not one.
                self.caret.remove(&index);
                continue;
            };
            #[cfg(test)]
            self.sources.push(index);
            let writing = self.conversation.is_writing(index);
            if writing {
                self.caret.insert(index);
            } else {
                self.caret.remove(&index);
            }
            let source = if writing && !reply.shown.is_empty() {
                format!("{}{CARET}", reply.shown.trim_end())
            } else {
                reply.shown.clone()
            };
            match self.markdown.get(&index) {
                Some(markdown) => {
                    if markdown.read(cx).source().as_ref() != source {
                        markdown.update(cx, |markdown, cx| markdown.replace(source, cx));
                        changed.push(index);
                    }
                }
                None if !source.is_empty() => {
                    let markdown = cx.new(|cx| Markdown::new(source.into(), None, None, cx));
                    self.markdown.insert(index, markdown);
                    changed.push(index);
                }
                None => {}
            }
        }
        changed
    }

    /// Tells the views what changed: the entries to measure again, and how many there are.
    pub(crate) fn after_change(&mut self, cx: &mut Context<Self>) {
        let mut changed = self.conversation.take_changed();
        let refreshed = self.refresh_markdown(&changed, cx);
        changed.extend(refreshed);
        changed.sort_unstable();
        changed.dedup();
        cx.emit(LiveEvent::Changed {
            changed,
            rows: self.conversation.entries.len(),
        });
        // While its agent works, what it does is appended to the journal at most every
        // `journal_every`, in one step of what changed meanwhile.
        if self.busy() && self.journal_flush.is_none() && self.opening.is_none() {
            self.journal_flush = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(agent_provider::BUDGET.journal_every)
                    .await;
                this.update(cx, |this, cx| this.flush_journal(cx)).ok();
            }));
        }
        cx.notify();
    }

    /// Takes the kept form of the entries that changed since it was last taken: the work of
    /// what changed, never of the whole conversation. Then keeps the open session within its
    /// budget ([`Self::keep_within_budget`]); true when that let entries go.
    fn take_kept(&mut self, cx: &mut Context<Self>) -> bool {
        let now = studio_motion::now(cx);
        for index in self.conversation.take_touched() {
            let Some(at) = index.checked_sub(self.lead) else {
                continue;
            };
            // Entries only ever come at the end, so one is never missed; were one, it is taken.
            while self.kept.len() < at {
                let missed = self.kept.len() + self.lead;
                let Some(entry) = self.conversation.entries.get(missed) else {
                    break;
                };
                let saved = sessions::snapshot_entry(entry, now);
                self.weights.push(sessions::weight(&saved));
                self.held += sessions::weight(&saved);
                self.kept.push(Arc::new(saved));
                self.journal.unjournaled.insert(missed - self.lead);
            }
            let Some(entry) = self.conversation.entries.get(index) else {
                continue;
            };
            let saved = sessions::snapshot_entry(entry, now);
            let weight = sessions::weight(&saved);
            match self.kept.get_mut(at) {
                Some(kept) if **kept == saved => continue,
                Some(kept) => {
                    *kept = Arc::new(saved);
                    self.held = self.held - self.weights[at] + weight;
                    self.weights[at] = weight;
                }
                None => {
                    self.kept.push(Arc::new(saved));
                    self.weights.push(weight);
                    self.held += weight;
                }
            }
            self.unkept = true;
            self.journal.unjournaled.insert(at);
        }
        self.keep_within_budget(now, cx)
    }

    /// Keeps the open session within [`agent_provider::Budget::live_session_bytes`]: past it,
    /// its earliest entries go, whole, down to three quarters of it, with what was made from
    /// them (their markdown, their items' places), and a notice in their place says how many
    /// went, as a kept session's does. The turn the agent is on, and the last entry, stay.
    /// True when entries went (fourth review of #235, finding 4).
    fn keep_within_budget(&mut self, now: Instant, cx: &mut Context<Self>) -> bool {
        let budget = agent_provider::BUDGET.live_session_bytes;
        if self.held <= budget {
            return false;
        }
        let floor = budget / 4 * 3;
        let movable = (self.conversation.first_held().saturating_sub(self.lead))
            .min(self.kept.len().saturating_sub(1));
        let mut gone = 0;
        while gone < movable && self.held > floor {
            self.held -= self.weights[gone];
            gone += 1;
        }
        if gone == 0 {
            return false;
        }
        // The rows that go: the notice that stood for what went before, and the entries.
        let rows = self.lead + gone;
        self.origin += gone as u64;
        self.conversation.release_front(
            rows,
            EntryKind::Notice {
                text: sessions::earlier_entries(self.origin),
                error: false,
            },
            now,
        );
        self.lead = 1;
        self.kept.drain(..gone);
        self.weights.drain(..gone);
        let journaled = gone.min(self.journal.entries.len());
        self.journal.entries.drain(..journaled);
        self.journal.unjournaled = std::mem::take(&mut self.journal.unjournaled)
            .into_iter()
            .filter_map(|at| at.checked_sub(gone))
            .collect();
        let moved = |index: usize| index.checked_sub(rows).map(|index| index + 1);
        self.markdown = std::mem::take(&mut self.markdown)
            .into_iter()
            .filter_map(|(index, markdown)| moved(index).map(|index| (index, markdown)))
            .collect();
        self.caret = std::mem::take(&mut self.caret)
            .into_iter()
            .filter_map(moved)
            .collect();
        self.unkept = true;
        cx.emit(LiveEvent::Released { rows });
        true
    }

    /// The session's head as it stands now.
    fn head(&self, working: bool) -> Head {
        Head {
            title: self.title.clone(),
            provider: self.provider.info().program.to_owned(),
            model_id: self.model.clone(),
            effort: self.effort.clone(),
            demo: self.demo,
            created_ms: self.created_ms,
            updated_ms: now_ms(),
            model_name: self.conversation.model.clone(),
            usage: self
                .conversation
                .usage
                .map(|usage| (usage.used, usage.window)),
            working,
            provider_conversation: self.provider_session.as_ref().map(ProviderSession::kept),
            folder: self.folder.clone(),
        }
    }

    /// Appends what changed since the journal's last step, as one record: the changed entries'
    /// differences only. A step too large, or a journal full, has the session written whole
    /// instead.
    fn flush_journal(&mut self, cx: &mut Context<Self>) {
        self.journal_flush = None;
        if self.opening.is_some() {
            return;
        }
        // Nothing of this session is on disk yet for a record to follow: it is written whole.
        if self.submitted.is_none() {
            self.persist(cx);
            return;
        }
        if self.take_kept(cx) {
            // Entries went: the session is written whole, which no record has to follow.
            self.persist(cx);
            return;
        }
        let head = self.head(self.busy());
        let mut ops = Vec::new();
        for at in std::mem::take(&mut self.journal.unjournaled) {
            let Some(new) = self.kept.get(at) else {
                continue;
            };
            let old = self.journal.entries.get(at);
            if old.is_some_and(|old| Arc::ptr_eq(old, new)) {
                continue;
            }
            journal::diff(
                self.origin + at as u64,
                old.map(|old| &**old),
                new,
                &mut ops,
            );
            match self.journal.entries.get_mut(at) {
                Some(old) => *old = new.clone(),
                None => self.journal.entries.push(new.clone()),
            }
        }
        if ops.is_empty()
            && self
                .journal
                .head
                .as_ref()
                .is_some_and(|kept| kept.same_as(&head))
        {
            return;
        }
        let record = Record {
            seq: self.journal.seq + 1,
            after: self.journal.seq,
            head: head.clone(),
            ops,
        };
        self.journal.seq += 1;
        self.journal.head = Some(head);
        let appended = self.store.read(cx).append(&self.id, record);
        cx.spawn(async move |this, cx| {
            if landed(appended, cx).await != Some(Ok(Appended::Kept)) {
                // Not appended: the session is written whole, which holds this step and folds
                // the journal in. A record after it follows a state the journal does not
                // hold, so nothing after it is read over an older file.
                this.update(cx, |this, cx| this.persist(cx)).ok();
            }
        })
        .detach();
    }

    fn send_command(&self, command: Command) {
        if let Some(session) = &self.session {
            session.send(command);
        }
    }

    /// The person writes `text` to the agent from the window `from`, starting it if it is not
    /// running. The message is written ahead: the agent is given it once the session's file
    /// holds it, with what the person is looking at when that changed ([`Self::message`]).
    pub(crate) fn say(
        &mut self,
        text: String,
        from: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        if let Some(waiting) = &mut self.opening {
            waiting.push((text, from));
            cx.notify();
            return;
        }
        if from.is_some() {
            self.window = from;
        }
        let now = studio_motion::now(cx);
        // A message over the budget is refused here, where the person is, and not sent; the
        // composer keeps it (round 2 of PR #232's review, finding 9).
        if let Some(why) = agent_provider::BUDGET.refuse_message(&text) {
            self.conversation.apply(AgentEvent::Notice(why), now);
            self.after_change(cx);
            return;
        }
        if self.conversation.entries.is_empty() && self.title == NEW_TITLE {
            self.rename(sessions::title_from(&text), cx);
        }
        // A conversation with history whose agent starts without it says so first, plainly
        // (spec 056, "Restored history").
        // One kept in another context (another folder, or the demo's) is not resumed either
        // (third review of PR #232, finding 10).
        if self.launched.is_none()
            && !self.demo
            && self
                .conversation
                .entries
                .iter()
                .any(|entry| matches!(entry.kind, EntryKind::User { .. }))
            && self.next_launch(cx).is_ok_and(|next| next.resume.is_none())
        {
            self.conversation
                .apply(AgentEvent::Notice(FRESH.to_owned()), now);
        }
        let (message, shared) = self.message(text.clone(), cx);
        self.conversation.push_user_sharing(text, shared, now);
        self.tickets += 1;
        let ticket = self.tickets;
        self.outbox.push_back(Outgoing {
            message,
            ticket,
            landed: None,
        });
        self.after_change(cx);
        let landing = match self.persist(cx) {
            Some(revision) => self.store.read(cx).landing(&self.id, revision),
            None => Landing::Now(Err("This session is not kept.".to_owned())),
        };
        match landing {
            Landing::Now(result) => self.landed(ticket, result, cx),
            later => {
                // Detached: the message holds the session ([`Self::busy`]) until it is sent.
                cx.spawn(async move |this, cx| {
                    let result = landed(later, cx)
                        .await
                        .unwrap_or_else(|| Err("Studio's writes stopped.".to_owned()));
                    this.update(cx, |this, cx| this.landed(ticket, result, cx))
                        .ok();
                })
                .detach();
            }
        }
    }

    /// `text` as the agent is given it, and what its chip says was shared: while the person lets
    /// programs control Studio, a live agent is told what the window it was written from shows,
    /// as the snapshot describes it, whenever that changed since the running generation was
    /// last told (spec 056). Nothing while they do not, for the demo, or with no window.
    fn message(&mut self, text: String, cx: &mut Context<Self>) -> (Message, Option<String>) {
        let control = cx
            .try_global::<LocalAgents>()
            .is_some_and(|agents| agents.control);
        let Some(window) = self.window.filter(|_| control && !self.demo) else {
            return (text.into(), None);
        };
        let Some(now) = crate::looking::window_now(window, cx) else {
            return (text.into(), None);
        };
        if self
            .shared
            .as_ref()
            .is_some_and(|was| crate::looking::same(was, &now))
        {
            return (text.into(), None);
        }
        let within = crate::looking::within(&now);
        let Ok(described) = serde_json::to_string(&within.json) else {
            return (text.into(), None);
        };
        let chip = crate::looking::chip(&now, &within.left_out);
        self.shared = Some(now);
        (Message::looking_at(text, &described), Some(chip))
    }

    /// Message `ticket`'s save landed, or failed: the messages at the front of the outbox
    /// whose saves landed are given to the agent, in the order sent; one that could not be
    /// kept is not sent, and the conversation says so.
    fn landed(&mut self, ticket: u64, result: Result<(), String>, cx: &mut Context<Self>) {
        let Some(waiting) = self.outbox.iter_mut().find(|out| out.ticket == ticket) else {
            // Withdrawn by Stop.
            return;
        };
        waiting.landed = Some(result);
        while let Some(out) = self.outbox.front()
            && out.landed.is_some()
        {
            let Some(out) = self.outbox.pop_front() else {
                break;
            };
            match out.landed {
                Some(Ok(())) => {
                    if self.ensure_session(cx)
                        && let Some(session) = &self.session
                        && session.say(out.message.clone())
                    {
                        self.accepted += 1;
                        #[cfg(test)]
                        self.given.push(out.message);
                    }
                }
                Some(Err(why)) => {
                    let now = studio_motion::now(cx);
                    self.conversation.push(
                        EntryKind::Notice {
                            text: format!("Not sent: Studio could not save it first. {why}"),
                            error: true,
                        },
                        now,
                    );
                }
                None => {}
            }
        }
        self.after_change(cx);
        if !self.busy() {
            self.persist(cx);
            self.release_if_idle(cx);
        }
    }

    pub(crate) fn rename(&mut self, title: impl Into<String>, cx: &mut Context<Self>) {
        let title = title.into();
        if title != self.title {
            self.title = title;
            cx.emit(LiveEvent::Named);
            cx.notify();
        }
    }

    /// Whether its agent's program is being recorded, as it stands: the session's own recorder,
    /// never Studio's environment, so a demo or a recording that failed never says it is.
    pub(crate) fn recording(&self) -> Option<agent_provider::RecordingState> {
        self.session.as_ref()?.recording()
    }

    /// Keeps the session in the store, as it is now; the change's revision, if one was taken.
    /// A session with nothing said in it and nothing written in its composer is not kept; one
    /// with only a draft is (round 2 of PR #232's review, finding 10). Taking the change takes
    /// the kept form of the entries that changed alone, and shares the rest with the store; the
    /// session is bounded and measured on the background executor, and only put on the main
    /// thread; a newer keep replaces one still being made ready, so a burst of changes is kept
    /// once, as it ends (finding 16).
    pub(crate) fn persist(&mut self, cx: &mut Context<Self>) -> Option<sessions::Revision> {
        // The change is taken by the store now, on this thread, before anything is made ready:
        // reopening the session, quitting or deleting it sees it from here on, and an older
        // change still being made ready never lands over it (third review of PR #232, finding
        // 9). Making it ready (bounded and measured) is done off the main thread.
        let working = self.busy();
        let (id, revision, session) = self.submit(working, cx)?;
        let store = self.store.clone();
        let prepared = cx
            .background_executor()
            .spawn(async move { sessions::prepare(session) });
        // Detached: a session let go as it is kept is still kept.
        cx.spawn(async move |_, cx| {
            let prepared = prepared.await;
            store.update(cx, |store, cx| {
                if store.apply(&id, revision, prepared) {
                    cx.notify();
                }
            });
        })
        .detach();
        Some(revision)
    }

    /// [`Self::persist`] at once, on this thread: at quit, when nothing may wait. The turn quit
    /// cut off has been said in the conversation, so the session is kept as no longer working.
    pub(crate) fn persist_now(&mut self, cx: &mut Context<Self>) {
        let Some((id, revision, session)) = self.submit(false, cx) else {
            return;
        };
        self.store.update(cx, |store, cx| {
            store.apply(&id, revision, sessions::prepare(session));
            cx.notify();
        });
    }

    /// Gives the store the session's change, if it has one: the session as it is now, taken as
    /// its newest; or, when it holds nothing any more, its removal. The change's id, revision
    /// and the session to make ready. The session's file will hold a new state of its journal's
    /// chain, which its next record follows.
    fn submit(
        &mut self,
        working: bool,
        cx: &mut Context<Self>,
    ) -> Option<(String, sessions::Revision, Arc<SavedSession>)> {
        match self.change(working, cx) {
            Keep::Session(kept) => {
                let (head, draft) = *kept;
                let seq = self.journal.seq + 1;
                // Shared with the store, not copied: the copy that bounds it is made off the
                // main thread ([`sessions::prepare`]), of what a bound changes alone.
                let mut session = SavedSession {
                    earlier: self.origin,
                    entries: self.kept.clone(),
                    draft: draft.clone(),
                    journal: seq,
                    ..SavedSession::empty(&self.id)
                };
                session.set_head(head.clone());
                let session = Arc::new(session);
                let revision = self
                    .store
                    .update(cx, |store, _| store.submit(session.clone()))?;
                self.unkept = false;
                self.submitted = Some((head.clone(), draft));
                self.journal = Chain {
                    seq,
                    entries: self.kept.clone(),
                    head: Some(head),
                    unjournaled: BTreeSet::new(),
                };
                Some((self.id.clone(), revision, session))
            }
            Keep::Clear => {
                let id = self.id.clone();
                self.submitted = None;
                self.store.update(cx, |store, cx| {
                    store.clear(&id);
                    cx.notify();
                });
                None
            }
            Keep::Nothing => None,
        }
    }

    /// The session's head and draft, to keep, if they or an entry changed since the store was
    /// last given it; or that it no longer holds anything the history had. Nothing is kept
    /// while it is being read.
    fn change(&mut self, working: bool, cx: &mut Context<Self>) -> Keep {
        if self.opening.is_some() {
            return Keep::Nothing;
        }
        let draft = self.draft.read(cx).snapshot(cx).text();
        self.take_kept(cx);
        if self.kept.is_empty() && draft.trim().is_empty() {
            // A draft-only session whose draft was cleared leaves the history; one never kept
            // has nothing to clear.
            return if self.store.read(cx).has(&self.id) {
                Keep::Clear
            } else {
                Keep::Nothing
            };
        }
        let head = self.head(working);
        // A session is as recent as its last change: one only looked at keeps its time and
        // its place in the list.
        if !self.unkept
            && self
                .submitted
                .as_ref()
                .is_some_and(|(kept, kept_draft)| kept.same_as(&head) && *kept_draft == draft)
        {
            return Keep::Nothing;
        }
        Keep::Session(Box::new((head, draft)))
    }

    pub(crate) fn stop(&mut self, cx: &mut Context<Self>) {
        // A message still being written ahead is not given to the agent now.
        if !self.outbox.is_empty() {
            self.outbox.clear();
            let now = studio_motion::now(cx);
            self.conversation.push(
                EntryKind::Notice {
                    text: "Stopped".to_owned(),
                    error: false,
                },
                now,
            );
            self.after_change(cx);
            self.persist(cx);
        }
        self.send_command(Command::Interrupt);
        cx.notify();
    }

    /// The agent's program restarts with the next message (its agent or model changed).
    fn restart(&mut self) {
        // Only an agent with no accepted work is replaced: every caller checks `busy`, and an
        // exit has ended (and the conversation applied) every turn before it.
        debug_assert_eq!(self.accepted, 0, "a program replaced under accepted work");
        self.accepted = 0;
        self.session = None;
        self.lock = None;
        self.launched = None;
        // The next generation is told afresh what the person is looking at.
        self.shared = None;
        self.generation = None;
        self.ending = None;
        self._events = None;
        self._clock = None;
    }

    /// Whether its agent or model may change now: not while a turn runs or waits, whose
    /// program would go with what it was doing (finding 8 of PR #232's review). The panel's
    /// menus are closed then too.
    pub(crate) fn may_switch(&self) -> bool {
        !self.busy()
    }

    /// Whether its agent has work: a message sent and not given to it yet (being written
    /// ahead, or waiting for the session to be read), one the session accepted whose end the
    /// conversation has not applied, or a turn the conversation shows running. One lifetime
    /// from sending to the end drawn, which retention, switching, reconciliation, the journal and quit all read (third
    /// review of PR #232, finding 7): a turn that fails before its first event is taken keeps
    /// the session until its failure is shown.
    pub(crate) fn busy(&self) -> bool {
        self.accepted > 0
            || !self.outbox.is_empty()
            || self
                .opening
                .as_ref()
                .is_some_and(|waiting| !waiting.is_empty())
            || self.conversation.is_running()
    }

    /// Talks to `provider`'s `model` (`None`: its program's default) from the next message on:
    /// for a conversation nothing was said in, or another model of its own agent. The effort
    /// chosen stays when the new model offers it too, as its program said; else it is the
    /// model's default again.
    pub(crate) fn choose(
        &mut self,
        provider: ProviderId,
        model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if (provider, &model) == (self.provider, &self.model) || !self.may_switch() {
            return;
        }
        // An agent that is not usable here is not chosen: the conversation says why, now,
        // rather than its launch failing later.
        if let Some(why) = crate::found::why_not(provider, cx).filter(|_| !self.demo) {
            self.tell(why, cx);
            return;
        }
        // Another agent asks first, whatever this one was allowed (second review of PR #232,
        // finding 1).
        if provider != self.provider {
            self.access = Access::Ask;
            // Its conversation is the other agent's.
            self.provider_session = None;
        }
        let offered = crate::models::shown(self, provider, cx).offered;
        let kept = self.effort.take().filter(|effort| {
            provider == self.provider
                && offered
                    .model(model.as_deref())
                    .is_some_and(|model| model.efforts.iter().any(|e| &e.id == effort))
        });
        self.provider = provider;
        self.model = model;
        self.effort = kept;
        self.restart();
        cx.emit(LiveEvent::Named);
        cx.notify();
    }

    /// Runs its model with `effort` (`None`: the model's default) from the next message on: its
    /// program starts again, told so. Not while a turn runs, as with the model.
    pub(crate) fn set_effort(&mut self, effort: Option<String>, cx: &mut Context<Self>) {
        if effort == self.effort || !self.may_switch() {
            return;
        }
        self.effort = effort;
        self.restart();
        cx.emit(LiveEvent::Named);
        cx.notify();
    }

    /// Says `what` in the conversation, as a notice of Studio's.
    pub(crate) fn tell(&mut self, what: String, cx: &mut Context<Self>) {
        let now = studio_motion::now(cx);
        self.conversation.apply(AgentEvent::Notice(what), now);
        self.after_change(cx);
    }

    /// Works in `folder` from the next start on, for this session alone, kept with it. Another
    /// folder is another scope: an elevated access returns to Ask first, a generation running in
    /// the old one ends when idle, and the provider's conversation, which ran elsewhere, is not
    /// resumed there ([`ProviderSession::resumable`]).
    pub(crate) fn set_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if self.folder.as_ref() == Some(&folder) || !self.may_switch() {
            return;
        }
        // A folder the session could not keep is never taken: its file would be refused.
        if folder.to_str().is_none() {
            let now = studio_motion::now(cx);
            self.conversation
                .apply(AgentEvent::Notice(crate::launch::NOT_TEXT.to_owned()), now);
            self.after_change(cx);
            return;
        }
        crate::launch::check_folder(folder.clone(), true, cx);
        self.folder = Some(folder);
        if self.access == Access::Full {
            self.access = Access::Ask;
        }
        self.reconcile(cx);
        self.persist(cx);
    }

    /// What its agent may do without asking, from the next message on: its program starts
    /// again, told so at launch. Not while a turn runs, as with the model. Studio answers no
    /// request for the person: what is not asked is what the program was told it may do.
    pub(crate) fn set_access(&mut self, access: Access, cx: &mut Context<Self>) {
        if access == self.access || !self.may_switch() {
            return;
        }
        self.access = access;
        self.restart();
        // The empty conversation says what the agent can reach with it.
        cx.emit(LiveEvent::Named);
        cx.notify();
    }

    /// Decides approval `id`, the card the person decided on, and no other: one that is no
    /// longer in front (settled elsewhere, by another view or by the agent) is refused here, and
    /// again by the session and the agent's protocol (round 2, finding 2). One its program may
    /// no longer be told, its authority withdrawn, is refused too (third review, finding 3).
    /// False when refused.
    pub(crate) fn decide(
        &mut self,
        id: &InteractionId,
        decision: Decision,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.ending.is_some() {
            return false;
        }
        let Some(approval) = self.conversation.take_approval(id) else {
            return false;
        };
        self.send_command(Command::Decide {
            approval: approval.id,
            decision,
        });
        self.after_change(cx);
        true
    }

    /// Answers question `id`, the card the person answered, if it is the one in front and the
    /// answer is one it takes and its program may still be told; false when refused.
    pub(crate) fn answer(
        &mut self,
        id: &InteractionId,
        answer: Answer,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.ending.is_some() {
            return false;
        }
        let now = studio_motion::now(cx);
        let Some(question) = self.conversation.answer(id, &answer, now) else {
            return false;
        };
        self.send_command(Command::Answer {
            question: question.id,
            answer,
        });
        self.after_change(cx);
        self.persist(cx);
        true
    }

    pub(crate) fn toggle(&mut self, fold: Fold, cx: &mut Context<Self>) {
        let now = studio_motion::now(cx);
        self.conversation
            .toggle(fold, now, studio_motion::enabled(cx));
        self.after_change(cx);
    }
}

/// What a session gives the store when it is kept.
enum Keep {
    /// Its head and draft as they stand; its entries are those it keeps.
    Session(Box<(Head, String)>),
    /// It holds nothing the history should keep any more.
    Clear,
    Nothing,
}

/// Keeps each of `sessions` as it stands, its reply so far and its draft: at quit, before its
/// program is ended and before the last writes are waited for.
pub(crate) fn persist_all(sessions: &[Entity<LiveSession>], cx: &mut App) {
    for live in sessions {
        live.update(cx, |live, cx| {
            // A turn Studio's quit cuts off is kept as one: restored, it says so plainly, and
            // nothing of it is sent again (found by the signed-in acceptance run, where the
            // restored conversation only said the agent had worked).
            if live.busy() {
                let now = studio_motion::now(cx);
                live.conversation.push(
                    crate::conversation::EntryKind::Notice {
                        text: QUIT_NOTICE.to_owned(),
                        error: false,
                    },
                    now,
                );
            }
            live.persist_now(cx)
        });
    }
}

/// What a conversation says of the turn Studio's quit cut off.
pub(crate) const QUIT_NOTICE: &str =
    "Studio quit before this turn finished. Nothing was sent again.";
