//! A session as it runs: one entity per conversation, shared by every view that shows it (the
//! agent panel in a dock, a session's tab in the center, in any window). It holds what the
//! conversation is (its agent, its events, the streamed text, what it waits on) and the
//! composer's draft; each view keeps only how it draws it (its list's scroll, its folds' motion,
//! its own composer editor over the shared draft), as Zed's split editors keep their own views of
//! one buffer.
//!
//! A session's entity lives while a view shows it, and while its agent works after the last view
//! has gone, so closing a tab or showing another session neither stops a turn nor loses it: the
//! turn runs to its end, the conversation is kept, and the entity goes, ending its agent, once
//! nothing shows it and it is idle. Showing the session again while it lives shows it as it is,
//! still streaming.
//!
//! Every session's agent is the demo, a recorded Claude Code conversation played back
//! ([`DemoProvider`]): nothing runs and nothing is sent. Running an agent on this computer is
//! the next step (spec 056).

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_provider::{
    AgentEvent, Answer, Command, Decision, DemoProvider, InteractionId, PromptContext, Provider,
    ProviderId, Session, SessionConfig,
};
use editor::MultiBuffer;
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Global, Task, WeakEntity};
use markdown::Markdown;
use studio_ui::motion as studio_motion;

use crate::clock::DrivenClock;
use crate::conversation::{Conversation, EntryKind, Fold};
use crate::motion::time;
use crate::sessions::{self, SavedSession, SessionStore, now_ms};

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

/// The agent every session plays: the demo, which speaks Claude Code's protocol.
pub(crate) const PROVIDER: ProviderId = ProviderId::ClaudeCode;

/// What a session's agent is in tests, in place of the demo: a stand-in that speaks a
/// provider's protocol.
#[cfg(test)]
pub(crate) struct TestPrograms(pub Box<dyn Fn() -> Box<dyn Provider>>);

#[cfg(test)]
impl Global for TestPrograms {}

/// The title of a session nothing was said in yet.
pub(crate) const NEW_TITLE: &str = "New session";

/// What changed, for the views to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveEvent {
    /// The conversation's entries changed: these, and there are now `rows` of them.
    Changed { changed: Vec<usize>, rows: usize },
    /// Its title changed (a tab's title).
    Named,
}

pub struct LiveSession {
    pub(crate) id: String,
    pub(crate) title: String,
    created_ms: u64,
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
    /// Moves the demo's clock with GPUI's while a demo plays.
    _clock: Option<Task<()>>,
    ticker: Option<Task<()>>,
    /// Messages the session accepted whose end the conversation has not applied yet: from the
    /// moment [`Session::say`] takes one until its `TurnEnded` is drawn. What keeps the session,
    /// its agent and its events while work is under way (third review of PR #232, finding 7).
    accepted: usize,
    last_tick: Option<Instant>,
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
/// starts when the person next writes). `None` for an id neither runs nor is kept.
pub(crate) fn live(
    id: &str,
    store: &Entity<SessionStore>,
    cx: &mut App,
) -> Option<Entity<LiveSession>> {
    if let Some(running) = running(id, cx) {
        return Some(running);
    }
    let saved = store.read(cx).get(id).cloned()?;
    let store = store.clone();
    let live = cx.new(|cx| LiveSession::restored(store, &saved, cx));
    register(&live, cx);
    Some(live)
}

/// A new session nothing was said in.
pub(crate) fn fresh(store: &Entity<SessionStore>, cx: &mut App) -> Entity<LiveSession> {
    let store = store.clone();
    let live = cx.new(|cx| LiveSession::new(store, new_id(), cx));
    register(&live, cx);
    live
}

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

/// Ends every session's agent when Studio quits: `sessions`, taken once before anything is
/// kept. Called after the sessions were kept, so what each was doing is kept as it was.
pub(crate) fn end_all(
    sessions: &[Entity<LiveSession>],
    cx: &mut App,
) -> impl std::future::Future<Output = ()> + use<> {
    let ended: Vec<_> = sessions
        .iter()
        .filter_map(|live| live.update(cx, |live, _| live.session.take()))
        .map(Session::end)
        .collect();
    async move {
        for ended in ended {
            ended.await;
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
        let draft = cx.new(|cx| {
            let buffer = cx.new(|cx| language::Buffer::local("", cx));
            MultiBuffer::singleton(buffer, cx)
        });
        Self {
            id,
            title: NEW_TITLE.to_owned(),
            created_ms: now_ms(),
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
            ticker: None,
            accepted: 0,
            last_tick: None,
        }
    }

    /// A kept session, shown as it was; its agent starts when the person next writes.
    fn restored(store: Entity<SessionStore>, saved: &SavedSession, cx: &mut Context<Self>) -> Self {
        let mut live = Self::new(store, saved.id.clone(), cx);
        let now = studio_motion::now(cx);
        live.title = saved.title.clone();
        live.created_ms = saved.created_ms;
        live.conversation = sessions::restore(saved, now);
        if !saved.draft.is_empty()
            && let Some(buffer) = live.draft.read(cx).as_singleton()
        {
            buffer.update(cx, |buffer, cx| buffer.set_text(saved.draft.as_str(), cx));
        }
        let every: Vec<usize> = (0..live.conversation.entries.len()).collect();
        live.refresh_markdown(&every, cx);
        live.conversation.take_changed();
        live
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

    /// Lets the entity go (ending its agent) when no view shows it and its agent is idle.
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

    /// The session's agent: the demo, its pauses on GPUI's clock; in tests, the stand-in a test
    /// set, if any.
    fn provider_for(&mut self, cx: &mut Context<Self>) -> Box<dyn Provider> {
        #[cfg(test)]
        if let Some(programs) = cx.try_global::<TestPrograms>() {
            return (programs.0)();
        }
        let clock = DrivenClock::new(studio_motion::now(cx));
        let driven = clock.clone();
        self._clock = Some(cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor().timer(time::STREAM_TICK / 2).await;
                // Dropped with the session, which ends the loop.
                driven.set(cx.update(|cx| studio_motion::now(cx)));
            }
        }));
        let clock: Arc<dyn agent_provider::Clock> = clock;
        Box::new(DemoProvider { clock })
    }

    /// Its agent has exited: the session is over once it has ended, and the next message starts
    /// another. Every turn's end came before the exit and is applied.
    fn reap(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.take() else {
            self.restart();
            return;
        };
        let ended = session.end();
        // Restarted after this update, not in it: the task that told of the exit is the one a
        // restart replaces.
        cx.spawn(async move |this, cx| {
            ended.await;
            this.update(cx, |this, cx| {
                // One started since is its own.
                if this.session.is_none() {
                    this.restart();
                    this.persist(cx);
                    this.release_if_idle(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Starts the conversation's agent if it is not running; false when it cannot start.
    fn ensure_session(&mut self, cx: &mut Context<Self>) -> bool {
        if self.session.is_some() && !self.conversation.gone {
            return true;
        }
        let config = SessionConfig {
            // The demo works nowhere; its approvals name this folder.
            cwd: std::env::temp_dir(),
            // The seam for what a later version tells the agent (the graphs open, for one).
            context: PromptContext::default(),
        };
        match self.provider_for(cx).start(config) {
            Ok(session) => {
                let events = session.events.clone();
                self.session = Some(session);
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
                let now = studio_motion::now(cx);
                self.conversation.apply(AgentEvent::Notice(error.0), now);
                self.after_change(cx);
                false
            }
        }
    }

    fn on_events(&mut self, events: Vec<AgentEvent>, cx: &mut Context<Self>) {
        let now = studio_motion::now(cx);
        let mut turn_over = false;
        let mut exited = false;
        for event in events {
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
        }
        if exited {
            // Its agent takes nothing more: its run is over once it has ended.
            self.reap(cx);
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
        cx.notify();
    }

    fn send_command(&self, command: Command) {
        if let Some(session) = &self.session {
            session.send(command);
        }
    }

    /// The person writes `text` to the agent, starting it if it is not running.
    pub(crate) fn say(&mut self, text: String, cx: &mut Context<Self>) {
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
        self.conversation.push_user(text.clone(), now);
        self.after_change(cx);
        if self.ensure_session(cx)
            && let Some(session) = &self.session
            && session.say(text)
        {
            self.accepted += 1;
        }
        self.persist(cx);
    }

    pub(crate) fn rename(&mut self, title: impl Into<String>, cx: &mut Context<Self>) {
        let title = title.into();
        if title != self.title {
            self.title = title;
            cx.emit(LiveEvent::Named);
            cx.notify();
        }
    }

    /// Keeps the session in the store, as it is now. A session with nothing said in it and
    /// nothing written in its composer is not kept; one with only a draft is (round 2 of PR
    /// #232's review, finding 10). The session is bounded and measured on the background
    /// executor, and only put on the main thread; a newer keep replaces one still being made
    /// ready, so a burst of changes is kept once, as it ends (finding 16).
    pub(crate) fn persist(&mut self, cx: &mut Context<Self>) {
        // The change is taken by the store now, on this thread, before anything is made ready:
        // reopening the session, quitting or deleting it sees it from here on, and an older
        // change still being made ready never lands over it (third review of PR #232, finding
        // 9). Making it ready (bounded and measured) is done off the main thread.
        let Some((id, revision, session)) = self.submit(cx) else {
            return;
        };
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
    }

    /// [`Self::persist`] at once, on this thread: at quit, when nothing may wait.
    pub(crate) fn persist_now(&mut self, cx: &mut Context<Self>) {
        let Some((id, revision, session)) = self.submit(cx) else {
            return;
        };
        self.store.update(cx, |store, cx| {
            store.apply(&id, revision, sessions::prepare(session));
            cx.notify();
        });
    }

    /// Gives the store the session's change, if it has one: the session as it is now, taken as
    /// its newest; or, when it holds nothing any more, its removal. The change's id, revision
    /// and the session to make ready.
    fn submit(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(String, sessions::Revision, Arc<SavedSession>)> {
        match self.to_keep(cx) {
            Keep::Session(session) => {
                // Shared with the store, not copied: the copy that bounds it is made off the
                // main thread ([`sessions::prepare`]).
                let session = Arc::new(*session);
                let id = session.id.clone();
                let revision = self
                    .store
                    .update(cx, |store, _| store.submit(session.clone()))?;
                Some((id, revision, session))
            }
            Keep::Clear => {
                let id = self.id.clone();
                self.store.update(cx, |store, cx| {
                    store.clear(&id);
                    cx.notify();
                });
                None
            }
            Keep::Nothing => None,
        }
    }

    /// The session as it is now, to keep, or that it no longer holds anything the history had.
    fn to_keep(&self, cx: &App) -> Keep {
        let draft = self.draft.read(cx).snapshot(cx).text();
        if self.conversation.entries.is_empty() && draft.trim().is_empty() {
            // A draft-only session whose draft was cleared leaves the history; one never kept
            // has nothing to clear.
            return if self.store.read(cx).get(&self.id).is_some() {
                Keep::Clear
            } else {
                Keep::Nothing
            };
        }
        let now = studio_motion::now(cx);
        let mut session = SavedSession {
            id: self.id.clone(),
            title: self.title.clone(),
            created_ms: self.created_ms,
            updated_ms: now_ms(),
            model_name: self.conversation.model.clone(),
            usage: self
                .conversation
                .usage
                .map(|usage| (usage.used, usage.window)),
            entries: sessions::snapshot(&self.conversation, now),
            draft,
        };
        // A session is as recent as its last change: one only looked at keeps its time and
        // its place in the list.
        if let Some(kept) = self.store.read(cx).get(&session.id) {
            let updated = session.updated_ms;
            session.updated_ms = kept.updated_ms;
            if *kept == session {
                return Keep::Nothing;
            }
            session.updated_ms = updated;
        }
        Keep::Session(Box::new(session))
    }

    pub(crate) fn stop(&mut self, cx: &mut Context<Self>) {
        self.send_command(Command::Interrupt);
        cx.notify();
    }

    /// Its agent starts again with the next message (the last one exited).
    fn restart(&mut self) {
        // Only an agent with no accepted work is replaced: an exit has ended (and the
        // conversation applied) every turn before it.
        debug_assert_eq!(self.accepted, 0, "an agent replaced under accepted work");
        self.accepted = 0;
        self.session = None;
        self._events = None;
        self._clock = None;
    }

    /// Whether its agent has work: a message the session accepted whose end the conversation
    /// has not applied, or a turn the conversation shows running. One lifetime from acceptance
    /// to the end drawn, which retention and quit both read (third review of PR #232, finding
    /// 7): a turn that fails before its first event is taken keeps the session until its
    /// failure is shown.
    pub(crate) fn busy(&self) -> bool {
        self.accepted > 0 || self.conversation.is_running()
    }

    /// Decides approval `id`, the card the person decided on, and no other: one that is no
    /// longer in front (settled elsewhere, by another view or by the agent) is refused here, and
    /// again by the session and the agent's protocol (round 2, finding 2). False when refused.
    pub(crate) fn decide(
        &mut self,
        id: &InteractionId,
        decision: Decision,
        cx: &mut Context<Self>,
    ) -> bool {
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
    /// answer is one it takes; false when refused.
    pub(crate) fn answer(
        &mut self,
        id: &InteractionId,
        answer: Answer,
        cx: &mut Context<Self>,
    ) -> bool {
        let takes = self
            .conversation
            .question
            .as_ref()
            .is_some_and(|(question, _)| {
                question.id == *id
                    && match &answer {
                        Answer::Option(index) => *index < question.options.len(),
                        Answer::Text(_) => question.shape.words,
                        Answer::Skip => true,
                    }
            });
        if !takes {
            return false;
        }
        let Some(question) = self.conversation.take_question(id) else {
            return false;
        };
        let said = match &answer {
            Answer::Option(index) => question
                .options
                .get(*index)
                .map(|option| option.label.clone()),
            Answer::Text(text) => Some(text.clone()),
            Answer::Skip => None,
        };
        if let Some(said) = said {
            let now = studio_motion::now(cx);
            self.conversation.push_user(said, now);
        }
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
    Session(Box<SavedSession>),
    /// It holds nothing the history should keep any more.
    Clear,
    Nothing,
}

/// Keeps each of `sessions` as it stands, its reply so far and its draft: at quit, before its
/// agent is ended and before the last writes are waited for.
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
pub(crate) const QUIT_NOTICE: &str = "Studio quit while the agent was working: this turn did not finish, and nothing was sent again.";
