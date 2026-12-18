//! A view of one running session ([`LiveSession`]): its transcript, what the agent waits on, and
//! the composer. The same view draws the agent panel in its dock, which shows the session the
//! person chose from those Studio keeps ([`crate::sessions`]) and moves between them, and a
//! session's tab in the center ([`crate::tab`]), which shows one session for good. Two views of
//! one session share it: its conversation, what it waits on and the composer's draft are the
//! session's; each view keeps how it draws them (its list's scroll and measures, its tiles' and
//! cards' motion, its own composer editor over the shared draft).
//!
//! The dock's view belongs to the window, not to a graph or a tab: showing another graph or tab
//! leaves its session and conversation as they are.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use agent_provider::{Access, Answer, DEMO_PROMPT, Decision, InteractionId, ProviderId};
use editor::{Editor, EditorMode};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, IntoElement, ListAlignment, ListState, Pixels, Render, Subscription, Task,
    WeakEntity, Window, px,
};
use studio_actions::agent_chat::{
    Allow, AnswerQuestion, ChooseOption, Deny, NewConversation, PickWorkingFolder, PlayDemo, Send,
    SkipQuestion, Stop, ToggleApprovalDetails, UseClaudeCode, UseCodex,
};
use studio_ui::motion as studio_motion;
use ui::PopoverMenuHandle;

use crate::conversation::{Conversation, Fold};
use crate::live::{self, LiveEvent, LiveSession};
use crate::motion::{ENTER, Folding, arrival, progress, time};
use crate::sessions::{Kept, SessionStore, now_ms};
use studio_ui::motion::Glide;

/// The demo's session, as its first message would name it.
const DEMO_TITLE: &str = "Fix the cards flicker";

/// How many of a tool's last lines its details show.
pub(crate) const DETAIL_LINES: usize = 10;

/// A tile that trades its mark for its chevron: a trace's or a phase's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TileKey {
    Trace(usize),
    Phase(usize, usize),
}

/// What the send button offers: its label, whether it is the stop square, and whether it has
/// grown into a pill that shows the label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Face {
    pub label: &'static str,
    pub stop: bool,
    pub expanded: bool,
}

/// The send button between renders: the face shown, its width gliding from one size to
/// another, and the line rolling out with its direction and when it began.
///
/// Ported from hardbeat920/monocode `crates/monocode-gpui/src/send_morph.rs` `Morph` @ 09d0443
/// (MIT), on Studio's glide and arrival timings.
#[derive(Default)]
pub(crate) struct SendMorph {
    shown: Option<Face>,
    width: Option<Glide<f32>>,
    roll: Option<(Face, f32, Instant)>,
}

/// One render of the send button: its width, how far it has grown into a pill (0 to 1), and
/// the line rolling out with its direction and progress.
pub(crate) struct SendFrame {
    pub width: f32,
    pub open: f32,
    pub roll: Option<(Face, f32, f32)>,
}

impl SendMorph {
    /// Steps toward `face`: a square `square` wide, or a pill `target` wide when grown.
    pub(crate) fn frame(
        &mut self,
        face: Face,
        square: f32,
        target: f32,
        animate: bool,
        now: Instant,
    ) -> SendFrame {
        let to = if face.expanded { target } else { square };
        let previous = self.shown.replace(face);
        match &mut self.width {
            Some(width) if animate => width.retarget(to, now),
            width => *width = Some(Glide::new(to, to, now)),
        }
        if let Some(previous) = previous.filter(|previous| {
            animate && (previous.label != face.label || previous.stop != face.stop)
        }) {
            // Toward Stop the line rises; back to Send it drops.
            let dir = if face.stop { 1. } else { -1. };
            self.roll = Some((previous, dir, now));
        }
        let width = self.width.as_ref().map_or(to, |width| width.value(now));
        let roll = self.roll.and_then(|(face, dir, start)| {
            let p = arrival(start, now);
            (p < 1.).then_some((face, dir, p))
        });
        if roll.is_none() {
            self.roll = None;
        }
        SendFrame {
            width,
            open: ((width - square) / (target - square).max(1.)).clamp(0., 1.),
            roll,
        }
    }

    pub(crate) fn moving(&self, now: Instant) -> bool {
        self.width
            .as_ref()
            .is_some_and(|width| width.is_running(now))
            || self
                .roll
                .is_some_and(|(_, _, start)| progress(start, ENTER, now) < 1.)
    }
}

/// A part of a view drawn as a cached view of its own (`docs/drawing.md`): the view's
/// transcript, or what is under it. The view draws it ([`AgentChatPanel::render_transcript`],
/// [`AgentChatPanel::render_under`]); the part is drawn again only when the view tells it to,
/// or when a field inside it changes, and otherwise its last frame is replayed.
pub(crate) struct Part {
    view: WeakEntity<AgentChatPanel>,
    draw: fn(&mut AgentChatPanel, &mut Window, &mut Context<AgentChatPanel>) -> AnyElement,
    /// How many times it was drawn, for the draw-count tests.
    #[cfg(test)]
    pub(crate) renders: usize,
}

impl Render for Part {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let draw = self.draw;
        self.view
            .update(cx, |view, cx| draw(view, window, cx))
            .unwrap_or_else(|_| gpui::Empty.into_any_element())
    }
}

/// What the part under the transcript shows of the session: it is drawn again when this
/// changes, not with every word that streams in.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Under {
    approval: Option<InteractionId>,
    question: Option<InteractionId>,
    running: bool,
    provider: ProviderId,
    model: Option<String>,
    effort: Option<String>,
    /// What the menus offer for its agent: which models and efforts, and where the list came
    /// from.
    offered: crate::models::Shown,
    access: Access,
    spoken: Option<String>,
    usage: Option<(u64, u64)>,
    other_agents: bool,
    recording: Option<agent_provider::RecordingState>,
    /// The running generation's launch configuration, which the menus and footer show.
    launched: Option<crate::launch::LaunchConfig>,
    /// Local agents and their folder as the settings allow them, which the footer shows.
    agents: Option<crate::launch::LocalAgents>,
}

pub struct AgentChatPanel {
    /// How many transcript rows, and steps, items and output lines inside them, this view has
    /// built, for the tests that hold drawing to what is shown (`docs/drawing.md`).
    #[cfg(test)]
    pub(crate) built: std::cell::Cell<(usize, usize)>,
    pub(crate) focus: FocusHandle,
    /// The dock's view, which moves between sessions; a tab's shows one for good.
    pub(crate) docked: bool,
    /// Every session Studio keeps, shared by every window.
    pub(crate) store: Entity<SessionStore>,
    /// The session shown.
    pub(crate) live: Entity<LiveSession>,
    pub(crate) list: ListState,
    /// The list's rows as last told.
    rows: usize,
    /// This view's editor over the session's draft.
    pub(crate) composer: Entity<Editor>,
    pub(crate) model_menu: PopoverMenuHandle<studio_ui::ds::menu::ContextMenu>,
    pub(crate) effort_menu: PopoverMenuHandle<studio_ui::ds::menu::ContextMenu>,
    pub(crate) permission_menu: PopoverMenuHandle<studio_ui::ds::menu::ContextMenu>,
    pub(crate) send_morph: SendMorph,
    /// Each tile's morph toward its chevron (`true`) or back, and since when.
    tiles: RefCell<HashMap<TileKey, Folding>>,
    hovered: Option<TileKey>,
    /// Draws live labels and spinners about 15 times a second while the agent works.
    pulse: Option<Task<()>>,
    pub(crate) question_focus: FocusHandle,
    /// The approval whose every line this view shows, when the person opened it whole.
    pub(crate) approval_open: Option<InteractionId>,
    /// The approval whose details this view shows; every card's are closed until opened.
    pub(crate) details_open: Option<InteractionId>,
    /// Whether the empty conversation's Details (what the agent can reach) are open.
    pub(crate) reach_open: bool,
    /// The question this view last drew, so it takes the focus only when a new one is asked.
    pub(crate) question_seen: Option<InteractionId>,
    /// The options this view's person has picked so far of the question in front, where it
    /// takes several, in the order they were picked.
    pub(crate) picked: Option<(InteractionId, Vec<usize>)>,
    /// The question card crossfading with the composer: shown or not, and since when.
    card: Option<(bool, Instant)>,
    /// The approval on the ledge, and when it arrived.
    pub(crate) ledge: Option<(InteractionId, Instant)>,
    /// What the approval card in front shows, made once for it.
    pub(crate) inspection: Option<(InteractionId, crate::render::Inspected)>,
    pub(crate) list_width: Rc<Cell<Option<Pixels>>>,
    pub(crate) composer_width: Rc<Cell<Option<Pixels>>>,
    /// Where the part under the transcript (the approval, the composer or the question, the
    /// footer) was laid out: every tooltip of the panel hangs clear of it.
    pub(crate) foot: studio_ui::ds::Anchor,
    /// The transcript, a cached view of its own.
    pub(crate) transcript: Entity<Part>,
    /// What is under the transcript (the approval, the composer, the question, the footer), a
    /// cached view of its own.
    pub(crate) under: Entity<Part>,
    /// The height the part under the transcript measured itself at, which the shell caches it
    /// at; `None` until it has drawn once.
    pub(crate) under_height: Rc<Cell<Option<Pixels>>>,
    /// How tall the view is, as last laid out: the most the part under the transcript may take
    /// (fourth review of #235, finding 5).
    pub(crate) room: Rc<Cell<Option<Pixels>>>,
    /// How far below the composer's foot the part under the transcript ends (the footer and
    /// its gap), as last laid out: what a question's card, which stands on that foot, may not
    /// take of the room.
    pub(crate) below_composer: Rc<Cell<Option<Pixels>>>,
    /// How tall the part under the transcript is beside an approval's details, as last laid
    /// out: what those details may not take of the room.
    pub(crate) beside_details: Rc<Cell<Option<Pixels>>>,
    /// What that part showed of the session when last told to draw.
    under_shows: Option<Under>,
    /// The new session the dock's view started on while the history was still being read: it
    /// gives way to the newest kept session once the history is read, if nothing was said or
    /// written in it meanwhile ([`Self::open_newest`]).
    starting: Option<EntityId>,
    _live: [Subscription; 2],
    _store: Subscription,
}

impl EventEmitter<()> for AgentChatPanel {}

impl Focusable for AgentChatPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl AgentChatPanel {
    /// Counts `n` parts built inside a transcript row (tests only).
    pub(crate) fn built(&self, n: usize) {
        #[cfg(test)]
        {
            let (rows, parts) = self.built.get();
            self.built.set((rows, parts + n));
        }
        let _ = n;
    }

    /// Counts a transcript row built (tests only).
    pub(crate) fn built_row(&self) {
        #[cfg(test)]
        {
            let (rows, parts) = self.built.get();
            self.built.set((rows + 1, parts));
        }
    }

    /// The dock's view, showing the session last worked in: the newest the history keeps, the
    /// first of the Sessions list. After a stop mid-turn that is the session the turn was cut
    /// off in, whose message and work were written ahead of the agent; after a quit, the one
    /// last written in. A new session when the history keeps none, and while it is still being
    /// read, until it is.
    pub fn new(store: Entity<SessionStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let read = *store.read(cx).kept() != Kept::Unread;
        let newest = read
            .then(|| newest_session(&store, cx))
            .flatten()
            .and_then(|id| live::live(&id, &store, cx));
        let (live, starting) = match newest {
            Some(live) => (live, None),
            None => {
                // Snapshots and tests only: a debug build started with this variable opens on the
                // demo. Nothing else makes a session the demo but the person.
                let demo = cfg!(debug_assertions)
                    && std::env::var_os("OMNIGRAPH_STUDIO_AGENT_DEMO").is_some();
                let what = if demo {
                    live::Fresh::Demo
                } else {
                    live::Fresh::live(ProviderId::ClaudeCode)
                };
                let live = live::fresh(&store, what, cx);
                let starting = (!read).then(|| live.entity_id());
                (live, starting)
            }
        };
        let mut this = Self::showing(store.clone(), live, true, window, cx);
        this.starting = starting;
        this._store = cx.observe_in(&store, window, |this, _, window, cx| {
            this.open_newest(window, cx);
            cx.notify()
        });
        this
    }

    /// Once the history is read, the dock's view that started on a new session while it was
    /// being read shows the newest kept session in its place, as [`Self::new`] would have, if
    /// that new session is still as it began: nothing said, written or sent in it.
    fn open_newest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(starting) = self.starting else {
            return;
        };
        if *self.store.read(cx).kept() == Kept::Unread {
            return;
        }
        self.starting = None;
        let untouched = self.live.entity_id() == starting
            && self.conversation(cx).entries.is_empty()
            && !self.live.read(cx).busy()
            && self.composer.read(cx).is_empty(cx);
        if !untouched {
            return;
        }
        if let Some(id) = newest_session(&self.store, cx) {
            self.switch_session(&id, window, cx);
        }
    }

    /// A view of `live`: the dock's (`docked`), or a tab's, which shows it for good.
    pub(crate) fn showing(
        store: Entity<SessionStore>,
        live: Entity<LiveSession>,
        docked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Which agents are here, looked for once a view would show them (off the main thread,
        // and only while local agents are on).
        crate::found::look(false, cx);
        let list = ListState::new(0, ListAlignment::Top, px(512.));
        list.set_follow_mode(gpui::FollowMode::Tail);
        let panel = cx.entity().downgrade();
        // The parts are made with the view, not on its first draw, so GPUI follows their
        // notifications from the first frame (`docs/drawing.md`).
        let transcript = cx.new(|_| Part {
            view: panel.clone(),
            draw: Self::render_transcript,
            #[cfg(test)]
            renders: 0,
        });
        let under = cx.new(|_| Part {
            view: panel.clone(),
            draw: Self::render_under,
            #[cfg(test)]
            renders: 0,
        });
        list.set_scroll_handler(move |_, _, cx| {
            // The jump-to-end button shows while the list is not at its end.
            panel.update(cx, |this, cx| this.redraw_transcript(cx)).ok();
        });
        live.update(cx, |live, _| live.attach());
        cx.on_release(|this: &mut Self, cx| {
            this.live.update(cx, |live, cx| live.detach(cx));
        })
        .detach();
        let rows = live.read(cx).conversation.entries.len();
        list.reset(rows);
        Self {
            focus: cx.focus_handle(),
            docked,
            composer: Self::composer_for(&live, window, cx),
            _live: Self::follow(&live, cx),
            _store: cx.observe(&store, |_, _, cx| cx.notify()),
            store,
            live,
            list,
            rows,
            model_menu: PopoverMenuHandle::default(),
            effort_menu: PopoverMenuHandle::default(),
            permission_menu: PopoverMenuHandle::default(),
            send_morph: SendMorph::default(),
            tiles: RefCell::new(HashMap::new()),
            hovered: None,
            pulse: None,
            question_focus: cx.focus_handle(),
            approval_open: None,
            details_open: None,
            reach_open: false,
            question_seen: None,
            picked: None,
            #[cfg(test)]
            built: std::cell::Cell::new((0, 0)),
            card: None,
            ledge: None,
            inspection: None,
            list_width: Rc::new(Cell::new(None)),
            composer_width: Rc::new(Cell::new(None)),
            foot: studio_ui::ds::Anchor::new(),
            transcript,
            under,
            under_height: Rc::new(Cell::new(None)),
            room: Rc::new(Cell::new(None)),
            below_composer: Rc::new(Cell::new(None)),
            beside_details: Rc::new(Cell::new(None)),
            under_shows: None,
            starting: None,
        }
    }

    /// Draws the transcript part again, next frame.
    pub(crate) fn redraw_transcript(&self, cx: &mut App) {
        self.transcript.update(cx, |_, cx| cx.notify());
    }

    /// Draws the part under the transcript again when what it shows of the session changed.
    fn redraw_under_if_changed(&mut self, cx: &mut App) {
        let live = self.live.read(cx);
        let conversation = &live.conversation;
        let shows = Under {
            approval: conversation
                .approvals
                .front()
                .map(|(approval, _)| approval.id.clone()),
            question: conversation
                .question
                .as_ref()
                .map(|(question, _)| question.id.clone()),
            running: conversation.is_running(),
            provider: live.provider,
            model: live.model.clone(),
            effort: live.effort.clone(),
            offered: crate::models::shown(live, live.provider, cx),
            access: live.access,
            spoken: conversation.model.clone(),
            usage: conversation.usage.map(|usage| (usage.used, usage.window)),
            other_agents: self.docked || conversation.entries.is_empty(),
            recording: live.recording(),
            launched: live.launched().cloned(),
            agents: cx.try_global::<crate::launch::LocalAgents>().cloned(),
        };
        if self.under_shows.as_ref() != Some(&shows) {
            self.under_shows = Some(shows);
            self.under.update(cx, |_, cx| cx.notify());
        }
    }

    /// An editor over the session's draft: what is written in one view is written in all.
    fn composer_for(
        live: &Entity<LiveSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Editor> {
        let draft = live.read(cx).draft.clone();
        cx.new(|cx| {
            let mut editor = Editor::new(
                EditorMode::AutoHeight {
                    min_lines: 1,
                    max_lines: Some(8),
                },
                draft,
                None,
                window,
                cx,
            );
            editor.set_placeholder_text("Ask, build, or describe a change…", window, cx);
            editor
        })
    }

    /// Follows the session shown: what changed in it is drawn by the part that shows it, and
    /// the view itself is notified for those that observe it (its dock's title, the Sessions
    /// panel), which draws neither part.
    fn follow(live: &Entity<LiveSession>, cx: &mut Context<Self>) -> [Subscription; 2] {
        [
            cx.subscribe(live, |this, _, event: &LiveEvent, cx| match event {
                LiveEvent::Changed { changed, rows } => this.on_changed(changed, *rows, cx),
                LiveEvent::Released { rows } => this.on_released(*rows, cx),
                LiveEvent::Named => {
                    // The empty state names the agent, as the composer's menu does.
                    this.redraw_transcript(cx);
                    this.under_shows = None;
                    this.redraw_under_if_changed(cx);
                }
            }),
            cx.observe(live, |this, _, cx| {
                this.redraw_under_if_changed(cx);
                cx.notify();
            }),
        ]
    }

    /// Shows another session in this view (the dock's): the one shown before is left running
    /// for whatever else shows it, or until its agent is idle.
    pub(crate) fn show(
        &mut self,
        live: Entity<LiveSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if live == self.live {
            return;
        }
        // A view that had the keyboard keeps it, in the composer of the session it now shows:
        // New conversation by its key left the keyboard in the composer it replaced, and
        // what was typed next went nowhere (found by the signed-in acceptance run).
        let had_keyboard = self.focus.contains_focused(window, cx)
            || self.composer.focus_handle(cx).is_focused(window)
            || self.question_focus.is_focused(window);
        live.update(cx, |live, _| live.attach());
        let old = std::mem::replace(&mut self.live, live.clone());
        old.update(cx, |old, cx| old.detach(cx));
        self._live = Self::follow(&live, cx);
        self.composer = Self::composer_for(&live, window, cx);
        if had_keyboard {
            window.focus(&self.keyboard_focus(cx), cx);
        }
        self.rows = live.read(cx).conversation.entries.len();
        self.list.reset(self.rows);
        self.list.set_follow_mode(gpui::FollowMode::Tail);
        self.list.scroll_to_end();
        self.tiles.borrow_mut().clear();
        self.hovered = None;
        self.card = None;
        self.ledge = None;
        self.send_morph = SendMorph::default();
        self.redraw_transcript(cx);
        self.under_shows = None;
        self.redraw_under_if_changed(cx);
        cx.notify();
    }

    /// The session's first `rows` entries went, one notice in their place: the list lets their
    /// rows go and keeps the rest, measured, where they are; the tiles' motion, kept by row,
    /// starts again.
    fn on_released(&mut self, rows: usize, cx: &mut Context<Self>) {
        let rows = rows.min(self.rows);
        self.list.splice(0..rows, 1);
        self.rows = self.rows - rows + 1;
        self.tiles.borrow_mut().clear();
        self.hovered = None;
        self.redraw_transcript(cx);
    }

    /// Brings the list's rows up to the session's entries.
    fn on_changed(&mut self, changed: &[usize], rows: usize, cx: &mut Context<Self>) {
        if rows > self.rows {
            self.list.splice(self.rows..self.rows, rows - self.rows);
        } else if rows < self.rows {
            self.list.reset(rows);
        }
        self.rows = rows;
        for &index in changed {
            if index < rows {
                self.list.remeasure_items(index..index + 1);
            }
        }
        self.redraw_transcript(cx);
    }

    pub fn composer_focus(&self, cx: &App) -> FocusHandle {
        self.composer.focus_handle(cx)
    }

    /// What takes the keyboard when the view is shown (its dock opened, its tab brought to the
    /// front, the dock moved to its session): the question asked, which covers the composer
    /// and answers to its keys, else the composer (fourth review of #235, finding 7).
    pub fn keyboard_focus(&self, cx: &App) -> FocusHandle {
        if self.conversation(cx).question.is_some() {
            self.question_focus.clone()
        } else {
            self.composer_focus(cx)
        }
    }

    /// The session shown, by id.
    pub fn active_session<'a>(&self, cx: &'a App) -> &'a str {
        &self.live.read(cx).id
    }

    /// The session shown.
    pub fn session(&self) -> &Entity<LiveSession> {
        &self.live
    }

    pub fn title(&self, cx: &App) -> String {
        self.live.read(cx).title.clone()
    }

    pub fn provider(&self, cx: &App) -> ProviderId {
        self.live.read(cx).provider
    }

    /// The conversation shown.
    pub fn conversation<'a>(&self, cx: &'a App) -> &'a Conversation {
        &self.live.read(cx).conversation
    }

    pub(crate) fn send(&mut self, _: &Send, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).text(cx).trim().to_owned();
        if text.is_empty() {
            return;
        }
        // Too long to send, it stays in the composer, and the conversation says why.
        if agent_provider::BUDGET.refuse_message(&text).is_none() {
            self.composer
                .update(cx, |composer, cx| composer.clear(window, cx));
        }
        self.say(text, cx);
    }

    fn say(&mut self, text: String, cx: &mut Context<Self>) {
        self.list.set_follow_mode(gpui::FollowMode::Tail);
        self.live.update(cx, |live, cx| live.say(text, cx));
    }

    /// Keeps the session shown in the store, as it is now.
    pub(crate) fn persist(&mut self, cx: &mut Context<Self>) {
        self.live.update(cx, |live, cx| {
            live.persist(cx);
        });
    }

    pub(crate) fn stop(&mut self, _: &Stop, _: &mut Window, cx: &mut Context<Self>) {
        self.live.update(cx, |live, cx| live.stop(cx));
    }

    pub(crate) fn new_conversation(
        &mut self,
        _: &NewConversation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_session(window, cx);
    }

    /// Keeps the session shown and starts a new one with the same agent (the dock's view).
    pub fn new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Live, always: the current session's agent, model and effort carry over, never its
        // being the demo.
        let current = self.live.read(cx);
        let what = live::Fresh::Live {
            provider: current.provider,
            model: current.model.clone(),
            effort: current.effort.clone(),
        };
        self.new_session_with(what, window, cx);
    }

    fn new_session_with(&mut self, what: live::Fresh, window: &mut Window, cx: &mut Context<Self>) {
        if !self.docked {
            return;
        }
        self.persist(cx);
        // A new session asks first, whatever the last one was allowed (finding 2).
        let live = live::fresh(&self.store, what, cx);
        self.show(live, window, cx);
    }

    /// Shows a kept session (the dock's view): as it runs, if it does, else as it was, its agent
    /// started again when the person next writes.
    pub fn switch_session(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.docked || id == self.active_session(cx) {
            return;
        }
        let Some(live) = live::live(id, &self.store, cx) else {
            return;
        };
        self.persist(cx);
        self.show(live, window, cx);
    }

    /// Adds the demo's sessions to the store where it has none of their id: never over a
    /// session the person kept, and only once the history is read (round 2, finding 10).
    fn seed_demo(&mut self, cx: &mut Context<Self>) {
        let now = studio_motion::now(cx);
        self.store.update(cx, |store, cx| {
            store.seed(crate::seeds::demo_sessions(now, now_ms()));
            cx.notify();
        });
    }

    pub(crate) fn play_demo(&mut self, _: &PlayDemo, window: &mut Window, cx: &mut Context<Self>) {
        if !self.docked {
            return;
        }
        self.seed_demo(cx);
        self.new_session_with(live::Fresh::Demo, window, cx);
        self.live.update(cx, |live, cx| live.rename(DEMO_TITLE, cx));
        self.say(DEMO_PROMPT.to_owned(), cx);
    }

    /// Talks to another agent: in this conversation if nothing was said in it, else in a new
    /// one (the dock's view; a tab keeps its conversation's agent).
    pub(crate) fn choose_provider(
        &mut self,
        provider: ProviderId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let live = self.live.read(cx);
        if live.provider == provider {
            return;
        }
        // An agent that is not usable here is not chosen, in this session or a new one: the
        // conversation says why.
        if let Some(why) = crate::found::why_not(provider, cx).filter(|_| !live.demo) {
            self.live.update(cx, |live, cx| live.tell(why, cx));
            return;
        }
        // An agent chosen in the demo leaves it: a live session of that agent.
        if live.conversation.entries.is_empty() && !live.demo {
            self.live
                .update(cx, |live, cx| live.choose(provider, None, cx));
        } else {
            self.new_session_with(live::Fresh::live(provider), window, cx);
        }
    }

    /// Whether this view can change its conversation's agent to another.
    pub(crate) fn can_change_agent(&self, cx: &App) -> bool {
        self.docked || self.live.read(cx).conversation.entries.is_empty()
    }

    pub(crate) fn use_claude(
        &mut self,
        _: &UseClaudeCode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choose_provider(ProviderId::ClaudeCode, window, cx);
    }

    pub(crate) fn use_codex(&mut self, _: &UseCodex, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_provider(ProviderId::Codex, window, cx);
    }

    pub(crate) fn set_access(&mut self, access: Access, cx: &mut Context<Self>) {
        self.live.update(cx, |live, cx| live.set_access(access, cx));
    }

    pub(crate) fn choose_model(
        &mut self,
        provider: ProviderId,
        model: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choose_provider(provider, window, cx);
        self.live.update(cx, |live, cx| {
            if live.provider == provider {
                live.choose(provider, model, cx);
            }
        });
    }

    pub(crate) fn set_effort(&mut self, effort: Option<String>, cx: &mut Context<Self>) {
        self.live.update(cx, |live, cx| live.set_effort(effort, cx));
    }

    /// [`PickWorkingFolder`], from its key or the folder chip: the system's folder picker, while
    /// the session's agent may change ([`LiveSession::may_switch`]), as the chip offers it.
    pub(crate) fn pick_working_folder(
        &mut self,
        _: &PickWorkingFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.read(cx).may_switch() {
            self.pick_folder(window, cx);
        }
    }

    /// Opens the system's folder picker for this session's working folder, directories only; the
    /// folder picked is the session's from its next start on ([`LiveSession::set_folder`]).
    pub(crate) fn pick_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Work here".into()),
        });
        let live = self.live.downgrade();
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(folder) = paths.into_iter().next() else {
                return;
            };
            live.update(cx, |live, cx| live.set_folder(folder, cx)).ok();
        })
        .detach();
    }

    /// Decides approval `id`, the card the person acted on: a button captures the card it was
    /// drawn on, and a key acts on the card this view last drew (round 2, finding 2).
    pub(crate) fn decide(
        &mut self,
        id: &InteractionId,
        decision: Decision,
        cx: &mut Context<Self>,
    ) {
        self.live
            .update(cx, |live, cx| live.decide(id, decision, cx));
    }

    /// The approval card this view drew last, which its keys decide: only reached when the
    /// keyboard is in this view (its actions are this view's, never forwarded to it).
    fn drawn_approval(&self) -> Option<InteractionId> {
        self.ledge.as_ref().map(|(id, _)| id.clone())
    }

    pub(crate) fn allow(&mut self, _: &Allow, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.drawn_approval() {
            self.decide(&id, Decision::Allow, cx);
        }
    }

    pub(crate) fn deny(&mut self, _: &Deny, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.drawn_approval() {
            self.decide(&id, Decision::Deny, cx);
        }
    }

    /// Opens approval `id`'s details, or closes them.
    pub(crate) fn toggle_details(&mut self, id: &InteractionId, cx: &mut Context<Self>) {
        self.details_open = if self.details_open.as_ref() == Some(id) {
            None
        } else {
            Some(id.clone())
        };
        // The card is in the part under the transcript, which is cached.
        self.under.update(cx, |_, cx| cx.notify());
    }

    pub(crate) fn toggle_approval_details(
        &mut self,
        _: &ToggleApprovalDetails,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.drawn_approval() {
            self.toggle_details(&id, cx);
        }
    }

    /// Answers question `id`, the card the person acted on, and gives the keyboard back to the
    /// composer the card covered.
    pub(crate) fn answer(
        &mut self,
        id: &InteractionId,
        answer: Answer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.update(cx, |live, cx| live.answer(id, answer, cx)) {
            self.picked = None;
            window.focus(&self.composer.focus_handle(cx), cx);
        }
    }

    /// Option `index` of question `id`: its answer, or, where the question takes several,
    /// picked or unpicked, to be answered with the rest ([`AgentChatPanel::answer_picked`]).
    pub(crate) fn choose(
        &mut self,
        id: &InteractionId,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let several = self
            .conversation(cx)
            .question
            .as_ref()
            .filter(|(question, _)| question.id == *id)
            .map(|(question, _)| (question.shape.several, question.options.len()));
        match several {
            Some((true, options)) if index < options => {
                let picked = match &mut self.picked {
                    Some((of, picked)) if of == id => picked,
                    other => &mut other.insert((id.clone(), Vec::new())).1,
                };
                match picked.iter().position(|at| *at == index) {
                    Some(at) => {
                        picked.remove(at);
                    }
                    None => picked.push(index),
                }
                // The card is in the part under the transcript, which is cached.
                self.under.update(cx, |_, cx| cx.notify());
            }
            Some((true, _)) => {}
            _ => self.answer(id, Answer::Option(index), window, cx),
        }
    }

    /// What this view's person has picked of question `id`.
    pub(crate) fn picked(&self, id: &InteractionId) -> &[usize] {
        match &self.picked {
            Some((of, picked)) if of == id => picked,
            _ => &[],
        }
    }

    /// Answers question `id`, which takes several, with every option picked; nothing while
    /// none is.
    pub(crate) fn answer_picked(
        &mut self,
        id: &InteractionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = self.picked(id).to_vec();
        if !picked.is_empty() {
            let answer = Answer::Options {
                picked,
                words: None,
            };
            self.answer(id, answer, window, cx);
        }
    }

    pub(crate) fn choose_option(
        &mut self,
        action: &ChooseOption,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.question_seen.clone() {
            self.choose(&id, action.index, window, cx);
        }
    }

    pub(crate) fn answer_question(
        &mut self,
        _: &AnswerQuestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.question_seen.clone() {
            self.answer_picked(&id, window, cx);
        }
    }

    pub(crate) fn skip_question(
        &mut self,
        _: &SkipQuestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.question_seen.clone() {
            self.answer(&id, Answer::Skip, window, cx);
        }
    }

    pub(crate) fn toggle(&mut self, fold: Fold, cx: &mut Context<Self>) {
        // What the person opens stays where it is: the list stops following its end until
        // they send a message or jump back to it.
        self.list.set_follow_mode(gpui::FollowMode::Normal);
        self.live.update(cx, |live, cx| live.toggle(fold, cx));
    }

    /// Brings the list back to its end and follows it again.
    pub(crate) fn jump_to_end(&mut self, cx: &mut Context<Self>) {
        self.list.scroll_to_end();
        self.list.set_follow_mode(gpui::FollowMode::Tail);
        self.redraw_transcript(cx);
    }

    /// How far a tile has turned into its chevron (0 its mark, 1 the chevron): toward the
    /// chevron while its fold is open or the pointer is on it, gliding back from wherever it is
    /// when that changes. Open when first drawn, it starts there.
    pub(crate) fn tile_morph(&self, key: TileKey, open: bool, now: Instant, animate: bool) -> f32 {
        let wanted = open || self.hovered == Some(key);
        let mut tiles = self.tiles.borrow_mut();
        let folding = tiles
            .entry(key)
            .or_insert_with(|| Folding::at(if open { 1. } else { 0. }, now));
        folding.set(if wanted { 1. } else { 0. }, now, animate);
        folding.value(now)
    }

    pub(crate) fn tiles_moving(&self, now: Instant) -> bool {
        self.tiles
            .borrow()
            .values()
            .any(|folding| folding.running(now))
    }

    pub(crate) fn hover_tile(&mut self, key: TileKey, hovered: bool, cx: &mut Context<Self>) {
        let next = if hovered {
            Some(key)
        } else if self.hovered == Some(key) {
            None
        } else {
            self.hovered
        };
        if next != self.hovered {
            self.hovered = next;
            self.redraw_transcript(cx);
        }
    }

    pub(crate) fn send_moving(&self, now: Instant) -> bool {
        self.send_morph.moving(now)
    }

    /// While the agent works, live labels and spinners are drawn every other 33 ms tick.
    pub(crate) fn ensure_pulse(&mut self, cx: &mut Context<Self>) {
        let live = self.conversation(cx).is_running() && studio_motion::enabled(cx);
        if !live {
            self.pulse = None;
            return;
        }
        if self.pulse.is_some() {
            return;
        }
        self.pulse = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(time::PULSE).await;
                let live = this
                    .update(cx, |this, cx| {
                        // The live labels and spinners are the transcript's.
                        this.redraw_transcript(cx);
                        this.conversation(cx).is_running()
                    })
                    .unwrap_or(false);
                if !live {
                    break;
                }
            }
            this.update(cx, |this, _| this.pulse = None).ok();
        }));
    }

    /// How far the question card has come in (or the composer back), 0 to 1, eased; 1 at rest.
    /// `covered`: whether a question covers the composer now.
    pub(crate) fn card_progress(&mut self, covered: bool, now: Instant, animate: bool) -> f32 {
        match self.card {
            Some((shown, _)) if shown == covered => {}
            Some(_) => self.card = Some((covered, now)),
            None if covered => self.card = Some((true, now)),
            None => return 1.,
        }
        if !animate {
            return 1.;
        }
        let (_, at) = self.card.expect("set above");
        arrival(at, now)
    }

    pub(crate) fn card_moving(&self, now: Instant) -> bool {
        self.card
            .is_some_and(|(_, at)| progress(at, ENTER, now) < 1.)
    }

    /// How far the approval in front has come in, 0 to 1, eased.
    pub(crate) fn shelf_progress(
        &mut self,
        id: &InteractionId,
        now: Instant,
        animate: bool,
    ) -> f32 {
        // It is also the card this view's keys decide, so it is kept whether or not it moves.
        match &self.ledge {
            Some((held, _)) if held == id => {}
            _ => self.ledge = Some((id.clone(), now)),
        }
        if !animate {
            return 1.;
        }
        let (_, at) = self.ledge.as_ref().expect("set above");
        arrival(*at, now)
    }

    /// `waiting`: whether an approval waits now.
    pub(crate) fn shelf_moving(&self, waiting: bool, now: Instant) -> bool {
        waiting
            && self
                .ledge
                .as_ref()
                .is_some_and(|(_, at)| progress(*at, ENTER, now) < 1.)
    }
}

/// The session last worked in: the newest the history keeps, as the Sessions list orders it.
fn newest_session(store: &Entity<SessionStore>, cx: &App) -> Option<String> {
    store.read(cx).sessions().first().map(|row| row.id.clone())
}

#[cfg(test)]
mod morph_tests {
    use super::*;

    #[test]
    fn the_send_button_grows_into_a_pill_and_rolls_to_stop() {
        let start = Instant::now();
        let mut morph = SendMorph::default();
        let send = Face {
            label: "Send",
            stop: false,
            expanded: true,
        };
        let first = morph.frame(send, 22., 70., true, start);
        assert_eq!(first.width, 70., "drawn at its size the first time");
        let stop = Face {
            label: "Stop",
            stop: true,
            expanded: false,
        };
        let rolling = morph.frame(
            stop,
            22.,
            70.,
            true,
            start + std::time::Duration::from_millis(1),
        );
        assert!(
            rolling
                .roll
                .is_some_and(|(old, dir, _)| old == send && dir == 1.)
        );
        let later = morph.frame(
            stop,
            22.,
            70.,
            true,
            start + std::time::Duration::from_secs(1),
        );
        assert_eq!(later.width, 22.);
        assert!(later.roll.is_none());
    }
}
