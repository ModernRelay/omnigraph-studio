//! The agent's sessions as a panel of the left dock: every conversation Studio keeps, grouped
//! by how recent it is (Today, Yesterday, Last 7 days, Older), the window's own conversation
//! selected. Every session that runs is marked by what it needs of the person, whichever view
//! shows it or none does: working while its agent works, a dot while it waits on an answer or
//! a decision; the panel's button asks for attention from all of them. Choosing one shows it in the window's
//! agent panel; choosing it with the command key, or Open in Tab from its menu, opens it as a tab
//! of the center ([`crate::tab`]). The sessions belong to Studio, not to a graph, so the panel
//! shows with no graph open.
//!
//! Its title line carries New ([`SessionsActions`]), as the dock's other panels carry theirs; the
//! agent panel's carries Demo, Open in Tab and New ([`AgentActions`]).

use std::collections::{BTreeMap, HashMap};

use gpui::{
    App, Context, Entity, EntityId, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, WeakEntity, Window, div, prelude::*, px,
};
use studio_actions::agent_chat::{DeleteSession, NewConversation, OpenSessionInTab};
use studio_ui::ds::menu::{ContextMenu, ContextMenuEntry};
use studio_ui::ds::{self, Tipped as _, space, text};
use studio_workspace::{Attention, Workspace};
use ui::{Clickable as _, Color, IconName, Toggleable as _, right_click_menu, v_flex};

use crate::live::{self, LiveSession};
use crate::render::provider_mark;
use crate::sessions::{self, SessionStore};
use crate::{AgentChatPanel, PANEL_ID};

/// The panel's id in its dock (`studio::ActivatePanel`, `panels.agent-sessions.dock`).
pub const SESSIONS_PANEL_ID: &str = "agent-sessions";

/// What a running session needs of the person, the most pressing first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Need {
    /// Its agent asks a question.
    Answer,
    /// Its agent waits for an approval.
    Decision,
    /// Its agent works.
    Working,
}

impl Need {
    /// What `live` needs of the person now; `None` while it is idle.
    pub(crate) fn of(live: &LiveSession) -> Option<Need> {
        let conversation = &live.conversation;
        if conversation.question.is_some() {
            Some(Need::Answer)
        } else if !conversation.approvals.is_empty() {
            Some(Need::Decision)
        } else if conversation.is_running() {
            Some(Need::Working)
        } else {
            None
        }
    }
}

/// The list of sessions, for one window.
pub struct SessionsPanel {
    focus: FocusHandle,
    store: Entity<SessionStore>,
    chat: WeakEntity<AgentChatPanel>,
    workspace: WeakEntity<Workspace>,
    /// The session the window's agent panel shows, selected in the list.
    active: String,
    /// What each session that runs needs of the person, by its id: derived from every running
    /// session, whichever view shows it or none does, not from the one the dock shows. A
    /// session notifies with every word that streams in; the list is drawn again, and its
    /// button asked again, only when this changes.
    needs: BTreeMap<String, Need>,
    /// Each running session's subscription, by its entity, while it lives.
    watched: HashMap<EntityId, Subscription>,
    _observe: [Subscription; 3],
}

impl SessionsPanel {
    pub fn new(
        store: Entity<SessionStore>,
        chat: &Entity<AgentChatPanel>,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = cx.entity().downgrade();
        let mut panel = Self {
            focus: cx.focus_handle(),
            active: chat.read(cx).active_session(cx).to_owned(),
            _observe: [
                cx.observe(&store, |_, _, cx| cx.notify()),
                cx.observe(chat, |this: &mut Self, chat, cx| {
                    let active = chat.read(cx).active_session(cx);
                    if active != this.active {
                        this.active = active.to_owned();
                        cx.notify();
                    }
                }),
                // A session made later, in any window or view, is watched as it is made.
                cx.observe_new(move |_: &mut LiveSession, _, cx| {
                    let (live, this) = (cx.entity(), this.clone());
                    // The new session is being updated while this runs: it is read once not.
                    App::defer(cx, move |cx| {
                        this.update(cx, |this, cx| this.watch(&live, cx)).ok();
                    });
                }),
            ],
            store,
            chat: chat.downgrade(),
            workspace,
            needs: BTreeMap::new(),
            watched: HashMap::new(),
        };
        for live in live::all(cx) {
            panel.watch(&live, cx);
        }
        panel
    }

    /// Follows what `live` needs of the person for as long as it runs.
    fn watch(&mut self, live: &Entity<LiveSession>, cx: &mut Context<Self>) {
        let id = live.entity_id();
        if self.watched.contains_key(&id) {
            return;
        }
        let session = live.read(cx).id.clone();
        let observed = cx.observe(live, |this: &mut Self, live, cx| {
            let live = live.read(cx);
            this.set_need(live.id.clone(), Need::of(live), cx);
        });
        let released = cx.observe_release(live, move |this: &mut Self, _, cx| {
            this.watched.remove(&id);
            this.set_need(session.clone(), None, cx);
        });
        self.watched
            .insert(id, Subscription::join(observed, released));
        let live = live.read(cx);
        self.set_need(live.id.clone(), Need::of(live), cx);
    }

    fn set_need(&mut self, session: String, need: Option<Need>, cx: &mut Context<Self>) {
        let changed = match need {
            Some(need) => self.needs.insert(session, need) != Some(need),
            None => self.needs.remove(&session).is_some(),
        };
        if changed {
            cx.notify();
        }
    }

    /// What a session needs of the person, while it runs.
    pub(crate) fn need(&self, session: &str) -> Option<Need> {
        self.needs.get(session).copied()
    }

    /// What every running session needs of the person, for the panel's button: an answer, a
    /// decision, or that agents work, the most pressing first and counted.
    pub fn attention(&self, _cx: &App) -> Option<Attention> {
        let most = self.needs.values().min().copied()?;
        let count = self.needs.values().filter(|need| **need == most).count();
        let reason = match (most, count) {
            (Need::Answer, 1) => "An agent asks a question".to_owned(),
            (Need::Answer, n) => format!("{n} agents ask questions"),
            (Need::Decision, 1) => "An agent waits for your approval".to_owned(),
            (Need::Decision, n) => format!("{n} agents wait for your approval"),
            (Need::Working, 1) => "An agent is working".to_owned(),
            (Need::Working, n) => format!("{n} agents are working"),
        };
        Some(Attention::new(reason))
    }
}

/// Shows a session in the window's agent panel.
pub(crate) fn open(
    chat: &WeakEntity<AgentChatPanel>,
    workspace: &WeakEntity<Workspace>,
    id: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(chat) = chat.upgrade() else {
        return;
    };
    chat.update(cx, |chat, cx| chat.switch_session(id, window, cx));
    if let Some(workspace) = workspace.upgrade() {
        workspace.update(cx, |workspace, cx| workspace.activate_panel(PANEL_ID, cx));
    }
}

/// Opens a session as a tab of the window's center, or brings its tab to the front.
pub(crate) fn open_in_tab(
    workspace: &WeakEntity<Workspace>,
    id: &str,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(workspace) = workspace.upgrade() {
        workspace.update(cx, |workspace, cx| {
            crate::tab::open_in_tab(workspace, id, window, cx);
        });
    }
}

impl Focusable for SessionsPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SessionsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now_ms = sessions::now_ms();
        let active = self.active.clone();
        let store = self.store.read(cx);
        let blank = !store.sessions().iter().any(|session| session.id == active);
        let mut list = v_flex()
            .id("agent-sessions")
            .size_full()
            .overflow_y_scroll()
            .pt(px(space::XS))
            .pb(px(space::LG))
            .child(
                ds::SidebarRow::new("agent-session-new", "New session")
                    .icon(IconName::Plus)
                    .muted(!blank)
                    .selected(blank)
                    .tip(ds::tooltip_for_action("New session", &NewConversation))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(NewConversation), cx)
                    }),
            );
        // What the person should know of the file: it was set aside, is left unwritten, or
        // could not be written.
        if let Some(problem) = store.problem() {
            list = list.child(
                div()
                    .debug_selector(|| "agent-sessions-problem".into())
                    .px(px(space::LG))
                    .py(px(space::SM))
                    .child(text::meta(problem)),
            );
        }
        for (recency, group) in store.groups(now_ms) {
            list = list.child(ds::section_label(recency.label()));
            for session in group {
                let selected = session.id == active;
                let id: SharedString = session.id.clone().into();
                let need = self.need(&session.id);
                let (working, provider) = (need == Some(Need::Working), session.provider_id());
                // An answer or a decision waits: the accent's dot, as the panel's button carries.
                let waiting = matches!(need, Some(Need::Answer | Need::Decision));
                let (chat, workspace) = (self.chat.clone(), self.workspace.clone());
                let selector = format!("agent-session-{}", session.id);
                let (title, age) = (
                    session.title.clone(),
                    sessions::age(session.updated_ms, now_ms),
                );
                let row = {
                    let id = id.clone();
                    move |menu_open: bool, _: &mut Window, cx: &mut App| {
                        let (chat, workspace, id) = (chat.clone(), workspace.clone(), id.clone());
                        let start = if working {
                            ds::working_mark().into_any_element()
                        } else {
                            provider_mark(provider, cx).into_any_element()
                        };
                        let row = ds::SidebarRow::new(
                            SharedString::from(format!("agent-session-{id}")),
                            title.clone(),
                        )
                        .start(start)
                        .selected(selected)
                        .end(
                            ui::h_flex()
                                .gap(px(space::XS))
                                .when(waiting, |end| {
                                    end.child(
                                        div()
                                            .debug_selector({
                                                let id = id.clone();
                                                move || format!("agent-session-waiting-{id}")
                                            })
                                            .child(ds::dot(Color::Accent)),
                                    )
                                })
                                .child(ds::sidebar_count(age.clone())),
                        );
                        // No tooltip covers the row's menu while it is open.
                        let row = if menu_open {
                            row
                        } else {
                            row.tip(ds::tooltip(format!(
                                "{}-click to open in a tab",
                                ds::KEEP_TAB_KEY
                            )))
                        };
                        row.on_click(move |event, window, cx| {
                            // With the command key, as a link opened in a tab of its own.
                            if ds::keeps_tab_by_modifier(event, cx) {
                                open_in_tab(&workspace, &id, window, cx);
                            } else {
                                open(&chat, &workspace, &id, window, cx);
                            }
                        })
                    }
                };
                let menu = {
                    let (chat, workspace) = (self.chat.clone(), self.workspace.clone());
                    let held = self.store.downgrade();
                    move |window: &mut Window, cx: &mut App| {
                        // A session open in Studio is not deleted; the entry says so by being
                        // off. Whether it is open is read as the menu opens, never kept from
                        // the row's last draw: opening or closing a session draws no row
                        // (fourth review of #235, finding 11).
                        let in_use = held
                            .upgrade()
                            .is_some_and(|store| store.read(cx).is_pinned(&id));
                        let (chat, workspace, id) = (chat.clone(), workspace.clone(), id.clone());
                        ContextMenu::build(window, cx, move |menu, _, _| {
                            let (chat, panel_workspace, panel_id) =
                                (chat.clone(), workspace.clone(), id.clone());
                            let (workspace, id) = (workspace.clone(), id.clone());
                            menu.entry("Open", None, move |window, cx| {
                                open(&chat, &panel_workspace, &panel_id, window, cx)
                            })
                            .entry("Open in Tab", Some(Box::new(OpenSessionInTab)), {
                                let id = id.clone();
                                move |window, cx| open_in_tab(&workspace, &id, window, cx)
                            })
                            .separator()
                            .item(
                                ContextMenuEntry::new(if in_use {
                                    "Delete (close it first)"
                                } else {
                                    "Delete…"
                                })
                                .disabled(in_use)
                                .handler({
                                    let id = id.to_string();
                                    move |window, cx| {
                                        window.dispatch_action(
                                            Box::new(DeleteSession { id: id.clone() }),
                                            cx,
                                        )
                                    }
                                }),
                            )
                        })
                    }
                };
                list = list.child(
                    div().debug_selector(move || selector).child(
                        right_click_menu(SharedString::from(format!(
                            "agent-session-menu-{}",
                            session.id
                        )))
                        .trigger(row)
                        .menu(menu),
                    ),
                );
            }
        }
        // Sessions let go to keep the list within its bounds are counted, never lost unsaid.
        let dropped = store.dropped();
        if dropped > 0 {
            list = list.child(div().px(px(space::LG)).pt(px(space::SM)).child(text::meta(
                if dropped == 1 {
                    "1 older session was not kept".to_owned()
                } else {
                    format!("{dropped} older sessions were not kept")
                },
            )));
        }
        div().track_focus(&self.focus).size_full().child(list)
    }
}

/// The Sessions panel's buttons in its dock's title line: New.
pub struct SessionsActions;

impl Render for SessionsActions {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        ds::row_icon_button("agent-sessions-new", IconName::Plus)
            .icon_color(Color::Muted)
            .tip_fn(|_, cx| ds::tooltip_for_action_view("New session", &NewConversation, cx))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(NewConversation), cx))
    }
}

/// The agent panel's buttons in its dock's title line: the demo, its session in a tab, and a new
/// session.
pub struct AgentActions {
    chat: WeakEntity<AgentChatPanel>,
    demo: bool,
    _observe: Subscription,
}

impl AgentActions {
    pub fn new(chat: &Entity<AgentChatPanel>, cx: &mut Context<Self>) -> Self {
        Self {
            chat: chat.downgrade(),
            demo: chat.read(cx).demo(cx),
            _observe: cx.observe(chat, |this: &mut Self, chat, cx| {
                let demo = chat.read(cx).demo(cx);
                if demo != this.demo {
                    this.demo = demo;
                    cx.notify();
                }
            }),
        }
    }
}

impl Render for AgentActions {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let chat = self.chat.clone();
        let demo = self.demo;
        ui::h_flex()
            .gap(px(space::XXS))
            .child(
                ds::row_button("agent-demo", "Demo")
                    .variant(ds::Variant::Ghost)
                    .toggle_state(demo)
                    .tip(ds::tooltip(if demo {
                        "The next message goes to the demo, a recorded Claude Code"
                    } else {
                        "Send the next message to the demo, a recorded Claude Code"
                    }))
                    .on_click(move |_, _, cx| {
                        if let Some(chat) = chat.upgrade() {
                            chat.update(cx, |chat, cx| chat.set_demo(!demo, cx));
                        }
                    }),
            )
            .child(
                // As a link opened in a tab of its own: the session beside the graph's tabs.
                ds::row_icon_button("agent-open-in-tab", IconName::ArrowUpRight)
                    .icon_color(Color::Muted)
                    .tip_fn(|_, cx| {
                        ds::tooltip_for_action_view("Open in tab", &OpenSessionInTab, cx)
                    })
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(OpenSessionInTab), cx)
                    }),
            )
            .child(
                ds::row_icon_button("agent-new", IconName::Plus)
                    .icon_color(Color::Muted)
                    .tip_fn(|_, cx| {
                        ds::tooltip_for_action_view("New session", &NewConversation, cx)
                    })
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(NewConversation), cx)
                    }),
            )
    }
}
