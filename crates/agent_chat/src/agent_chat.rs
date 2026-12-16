//! The agent chat panel (prototype, spec 056): a conversation with Claude Code or Codex on this
//! computer, in a dock, with a scripted demo that needs neither. The panel is a thin client of
//! `agent_provider`: it draws the provider's events and sends the person's messages and
//! decisions back. It gives the agent none of Studio's secrets: no graph, token or tool server.
//! It tells the agent it runs in Studio, and, while the person lets programs control Studio
//! (`control.enabled`), how to reach it and what the person is looking at ([`looking`]).
//!
//! Two panels per window: the conversation in the right dock ([`PANEL_ID`]), its title the
//! session's and its Demo and New buttons in the dock's title line; and every session Studio
//! keeps in the left dock ([`SESSIONS_PANEL_ID`]), which shows with no graph open.
//!
//! Layer 5 (`docs/architecture.md`).

mod activity;
mod clock;
mod conversation;
mod conversation_lock;
mod found;
mod history;
mod inspect;
mod journal;
mod launch;
mod live;
mod looking;
mod models;
mod motion;
mod pacer;
mod panel;
mod render;
#[cfg(test)]
mod replays;
mod seeds;
pub mod sessions;
mod sessions_panel;
pub mod tab;
#[cfg(test)]
mod tests;

pub use panel::AgentChatPanel;
pub use sessions::SessionStore;
pub use sessions_panel::{SESSIONS_PANEL_ID, SessionsPanel};

use std::collections::HashMap;

use gpui::{Action, App, AppContext as _, Context, Entity, EntityId, Global, WeakEntity, Window};
use studio_actions::agent_chat::{DeleteSession, OpenAgentChat, OpenSessionInTab};
use studio_workspace::{PanelPosition, Workspace};
use ui::IconName;

/// The panel's id in its dock (`studio::ActivatePanel`, `panels.agent-chat.dock`).
pub const PANEL_ID: &str = "agent-chat";

/// Every session Studio keeps, one store for the app, which each window's panel shows.
struct Sessions(Entity<SessionStore>);

impl Global for Sessions {}

/// Each window's panel, by its workspace.
#[derive(Default)]
struct Panels(HashMap<EntityId, WeakEntity<AgentChatPanel>>);

impl Global for Panels {}

/// The store every panel shares.
pub fn store(cx: &App) -> Option<Entity<SessionStore>> {
    cx.try_global::<Sessions>()
        .map(|sessions| sessions.0.clone())
}

/// The agent chat panel of a window.
pub fn panel_of(workspace: &Entity<Workspace>, cx: &App) -> Option<Entity<AgentChatPanel>> {
    cx.try_global::<Panels>()?
        .0
        .get(&workspace.entity_id())?
        .upgrade()
}

pub fn init(cx: &mut App) {
    // The history (its index, and the sessions it cannot stand for) is read off the main
    // thread; until it is, the store writes nothing. There is no earlier single file to read:
    // the history was a file of its own only before any release (spec 056).
    init_with_history(studio_settings::data_dir().join(history::DIR), cx);
}

/// [`init`] over the history in folder `path`, read off the main thread.
pub(crate) fn init_with_history(path: std::path::PathBuf, cx: &mut App) {
    init_with_store(SessionStore::unread(path.clone()), cx);
    if let Some(store) = store(cx) {
        let read = cx.background_spawn(async move { sessions::read(&path) });
        cx.spawn(async move |cx| {
            let loaded = read.await;
            store.update(cx, |store, cx| {
                store.loaded(loaded);
                cx.notify();
            });
        })
        .detach();
    }
}

/// Where this Studio's own `omnigraph-studio` command is: the folder put first on the PATH of
/// an agent that may control Studio; `None` when this Studio has none beside it, which such an
/// agent is told. `studio` finds it once, off the main thread, as it starts.
pub fn set_studio_command(folder: Option<std::path::PathBuf>, cx: &mut App) {
    let Some(state) = cx.try_global::<launch::LocalAgents>() else {
        return;
    };
    let mut state = state.clone();
    if state.command != folder {
        state.command = folder;
        launch::changed(state, cx);
    }
}

/// [`init`] with a store of the caller's (tests).
pub fn init_with_store(kept: SessionStore, cx: &mut App) {
    let failures = kept.failures_changed();
    launch::init(cx);
    // The conversations' locks in Studio's data directory, unless a test gave its own.
    if !cx.has_global::<conversation_lock::ConversationLocks>() {
        cx.set_global(conversation_lock::ConversationLocks {
            data_dir: studio_settings::data_dir(),
        });
    }
    let held = cx.new(|_| kept);
    // A write's outcome reaches the main thread: what could not be written, or now has been,
    // is drawn where the store is shown (fourth review of #235, finding 3).
    let told = held.downgrade();
    cx.spawn(async move |cx| {
        while live::landed(history::Landing::Later(failures.clone()), cx)
            .await
            .is_some()
        {
            if told.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        }
    })
    .detach();
    cx.set_global(Sessions(held));
    // Quitting, in one order (third review of PR #232, finding 7): every session is taken once;
    // each is kept as it stands, its reply so far, its draft and whether its agent was working;
    // the history is saved and its writes waited for; and only then are the programs ended.
    cx.on_app_quit(|cx| {
        // An app shut down while a panic unwinds (a headless Studio's context dropped, as the
        // offscreen tool's is) did not quit: it stopped. What it was doing is not kept as a
        // quit: the sessions' files and journals, written ahead, say their agents were working,
        // and read again they end with `CRASH_NOTICE` (stress test of 2026-12-17). Only the
        // writes already asked for are waited for; nothing is taken from state the panic may
        // have left half changed.
        if std::thread::panicking() {
            studio_settings::writes_done();
            return live::end_all(&[], cx);
        }
        let sessions = live::every_session(cx);
        live::persist_all(&sessions, cx);
        // The history read now if it had not been yet, what was put meanwhile merged into it,
        // and saved, before the writes are waited for (round 2, finding 10).
        if let Some(store) = store(cx) {
            store.update(cx, |store, _| store.finish());
        }
        studio_settings::writes_done();
        live::end_all(&sessions, cx)
    })
    .detach();
    cx.set_global(Panels::default());
    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        if let Some(window) = window {
            let Some(store) = store(cx) else {
                return;
            };
            let panel = cx.new(|cx| AgentChatPanel::new(store.clone(), window, cx));
            let id = cx.entity().entity_id();
            cx.global_mut::<Panels>().0.insert(id, panel.downgrade());
            workspace.add_panel(
                PanelPosition::Right,
                PANEL_ID,
                "Agent",
                IconName::ZedAssistant,
                panel.clone().into(),
                cx,
            );
            let focus = panel.downgrade();
            workspace.set_panel_focus(
                PANEL_ID,
                move |cx| {
                    focus
                        .upgrade()
                        .map(|panel| panel.read(cx).keyboard_focus(cx))
                },
                cx,
            );
            workspace.set_panel_scrolls_itself(&panel.clone().into(), cx);
            // Its transcript and its composer are cached views of their own: drawn inside a
            // cached host, a key in the composer would lay the transcript out again.
            workspace.set_panel_caches_its_parts(&panel.clone().into(), cx);
            // The conversation reads nothing of a graph either.
            workspace.set_panel_works_without_graph(PANEL_ID, cx);
            let actions = cx.new(|cx| sessions_panel::AgentActions::new(&panel, cx));
            workspace.set_panel_actions(PANEL_ID, actions.into(), cx);
            // The dock's title line names the conversation shown.
            workspace.set_panel_title(PANEL_ID, panel.read(cx).title(cx), cx);
            cx.observe(&panel, |workspace, panel, cx| {
                let title = panel.read(cx).title(cx);
                workspace.set_panel_title(PANEL_ID, title, cx);
            })
            .detach();

            let this = cx.weak_entity();
            let list = cx.new(|cx| SessionsPanel::new(store, &panel, this, cx));
            workspace.add_panel(
                PanelPosition::Left,
                SESSIONS_PANEL_ID,
                "Sessions",
                IconName::Chat,
                list.clone().into(),
                cx,
            );
            workspace.set_panel_works_without_graph(SESSIONS_PANEL_ID, cx);
            workspace.set_panel_scrolls_itself(&list.clone().into(), cx);
            let actions = cx.new(|_| sessions_panel::SessionsActions);
            workspace.set_panel_actions(SESSIONS_PANEL_ID, actions.into(), cx);
            // What every running session needs of the person, not only the one the dock shows.
            workspace.set_panel_attention(SESSIONS_PANEL_ID, &list, SessionsPanel::attention, cx);
            let panel = panel.downgrade();
            forward(workspace, &panel, AgentChatPanel::send);
            forward(workspace, &panel, AgentChatPanel::stop);
            forward(workspace, &panel, AgentChatPanel::new_conversation);
            forward(workspace, &panel, AgentChatPanel::play_demo);
            // Allow, Deny, an option and Skip are not forwarded: a decision is taken only in the
            // view the keyboard is in, on the card that view shows, never by showing the dock
            // and deciding what it holds in one step (round 2 of PR #232's review, finding 2).
            forward(workspace, &panel, AgentChatPanel::use_claude);
            forward(workspace, &panel, AgentChatPanel::use_codex);
        }
        // A kept session deleted from the history, asked first; never one open in Studio.
        workspace.register_action(|_, action: &DeleteSession, window, cx| {
            let Some(store) = store(cx) else {
                return;
            };
            let id = action.id.clone();
            let Some(title) = store
                .read(cx)
                .row(&id)
                .filter(|_| !store.read(cx).is_pinned(&id))
                .map(|session| session.title.clone())
            else {
                return;
            };
            let answer = window.prompt(
                gpui::PromptLevel::Warning,
                &format!("Delete \u{201c}{title}\u{201d}?"),
                Some(
                    "Its conversation and unsent text are deleted; the agent's own files and its \
                     changes are not. This cannot be undone.",
                ),
                &["Delete", "Cancel"],
                cx,
            );
            cx.spawn(async move |_, cx| {
                if answer.await == Ok(0) {
                    store.update(cx, |store, cx| {
                        if store.remove(&id) {
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        });
        workspace.register_action(|workspace, _: &OpenAgentChat, window, cx| {
            workspace.show_panel(PANEL_ID, window, cx);
        });
        // The agent panel's session in a tab of its own (its title line's button, its key).
        workspace.register_action(|workspace, _: &OpenSessionInTab, window, cx| {
            let Some(panel) = panel_of(&cx.entity(), cx) else {
                return;
            };
            let id = panel.read(cx).active_session(cx).to_owned();
            tab::open_in_tab(workspace, &id, window, cx);
        });
    })
    .detach();
}

/// Handles `A` anywhere in the window (its keys, the palette) by showing the panel and acting
/// there, so the panel's actions work wherever the keyboard is.
fn forward<A: Action>(
    workspace: &mut Workspace,
    panel: &WeakEntity<AgentChatPanel>,
    act: fn(&mut AgentChatPanel, &A, &mut Window, &mut Context<AgentChatPanel>),
) {
    let panel = panel.clone();
    workspace.register_action(move |workspace, action: &A, window, cx| {
        let Some(panel) = panel.upgrade() else {
            return;
        };
        workspace.activate_panel(PANEL_ID, cx);
        panel.update(cx, |panel, cx| act(panel, action, window, cx));
    });
}
