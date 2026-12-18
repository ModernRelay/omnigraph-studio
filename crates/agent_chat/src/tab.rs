//! An agent's session as a tab in the center, beside the graph's tabs: a view of the same
//! running session the agent panel shows ([`LiveSession`]), so the dock and the tab stream the
//! same words, wait on the same approval and edit the same draft. The tab shows one session for
//! good; it is named for the session, as it is renamed, and marked with its agent's brand.
//!
//! One tab per session: opening a session that has a tab brings that tab to the front, as Zed's
//! `AgentDiffPane::deploy_in_workspace` finds its pane before adding another. Closing the tab
//! drops only its view: the session runs on while the dock shows it or its agent works, and is
//! kept in Studio's sessions either way.
//!
//! Zed (v1.32.0) shows a live agent thread only in its panel, and gives it the center's room by
//! zooming the panel; it opens no thread as an item (spec 056, "Sessions as tabs"). Studio's
//! tab is the Item Zed has not made, built on its patterns: an `Item` over a shared entity, as
//! split editors share a buffer.

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, Window, div,
};
use studio_workspace::{Item, ItemEvent, Workspace};
use ui::IconName;

use crate::AgentChatPanel;
use crate::live::{self, LiveEvent, LiveSession};
use crate::render::provider_icon;
use crate::sessions::SessionStore;

/// The key that makes a session's tabs one (`Item::dedupe_key`).
pub fn tab_key(id: &str) -> String {
    format!("agent-session:{id}")
}

pub struct SessionTab {
    chat: Entity<AgentChatPanel>,
    _named: Subscription,
}

impl SessionTab {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        live: Entity<LiveSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let chat = cx.new(|cx| AgentChatPanel::showing(store, live.clone(), false, window, cx));
        // Only a new name or agent changes the tab; the words streaming in do not.
        let named = cx.subscribe(&live, |_, _, event: &LiveEvent, cx| {
            if *event == LiveEvent::Named {
                cx.emit(ItemEvent::UpdateTab);
            }
        });
        Self {
            chat,
            _named: named,
        }
    }

    /// The view the tab draws.
    pub fn chat(&self) -> &Entity<AgentChatPanel> {
        &self.chat
    }
}

impl EventEmitter<ItemEvent> for SessionTab {}

impl Focusable for SessionTab {
    /// The question asked, else the composer: a tab brought to the front is ready for the
    /// person's keys.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.chat.read(cx).keyboard_focus(cx)
    }
}

impl Render for SessionTab {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.chat.clone())
    }
}

impl Item for SessionTab {
    fn tab_title(&self, cx: &App) -> SharedString {
        self.chat.read(cx).title(cx).into()
    }

    fn tab_icon(&self, cx: &App) -> Option<IconName> {
        Some(provider_icon(self.chat.read(cx).provider(cx)))
    }

    fn dedupe_key(&self, cx: &App) -> Option<SharedString> {
        Some(tab_key(self.chat.read(cx).active_session(cx)).into())
    }

    /// Its transcript and its composer are cached views of their own
    /// ([`crate::panel::Part`]), so its pane draws the tab uncached.
    fn caches_its_parts(&self) -> bool {
        true
    }

    /// The session is Studio's, not the graph's: the tab shows whatever the graph's server says.
    fn reads_graph(&self) -> bool {
        false
    }
}

/// Opens session `id` in a tab of the center, or brings its tab to the front if it has one.
/// `None` when no session has that id.
pub fn open_in_tab(
    workspace: &mut Workspace,
    id: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<SessionTab>> {
    let store = crate::store(cx)?;
    let live = live::live(id, &store, cx)?;
    workspace.open_item(tab_key(id), window, cx, move |window, cx| {
        SessionTab::new(store, live, window, cx)
    })
}
