//! The panel in a window: sessions made, switched and kept across the window's graphs.

use gpui::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext};
use graph_store::GraphSession;
use studio_workspace::Workspace;

use crate::{AgentChatPanel, SessionStore, panel_of, sessions, store};

fn window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        studio_theme::init_test(cx);
        hermetic(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::in_memory(), cx);
    });
    cx.add_window_view(Workspace::new)
}

/// Studio's settings for a test, local agents off until it turns them on
/// (`studio_settings::init_test`), no look for the real agents: each is a stand-in, found, and
/// conversation locks of its own, as another Studio's would be: tests run at once, and their
/// stand-ins name the same conversation.
fn hermetic(cx: &mut gpui::App) {
    studio_settings::init_test(cx);
    cx.set_global(crate::found::Detector(found_everywhere));
    cx.set_global(crate::conversation_lock::ConversationLocks {
        data_dir: studio_settings::data_dir().join(format!("locks-{}", crate::live::new_id())),
    });
    cx.set_global(crate::models::Asker(says_nothing));
}

/// Another Studio's locks on this test's conversations: the same folder, opened apart.
fn another_studio(cx: &mut VisualTestContext) -> crate::conversation_lock::ConversationLocks {
    cx.update(|_, cx| crate::conversation_lock::ConversationLocks {
        data_dir: cx
            .global::<crate::conversation_lock::ConversationLocks>()
            .data_dir
            .clone(),
    })
}

/// No agent says which models it has, as a stand-in for a program that cannot.
fn says_nothing(
    _: agent_provider::ProviderId,
    _: Option<std::path::PathBuf>,
    _: agent_provider::Access,
    _: &dyn Fn() -> bool,
) -> Result<agent_provider::Offered, String> {
    Err("A stand-in says nothing.".to_owned())
}

/// Every agent found, as a test's stand-in programs are.
fn found_everywhere(
    _: agent_provider::ProviderId,
    _: bool,
    _: &dyn Fn() -> bool,
) -> Option<agent_provider::Found> {
    Some(agent_provider::Found::Ready {
        path: std::path::PathBuf::from("/stand-in"),
        version: None,
    })
}

fn panel(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<AgentChatPanel> {
    cx.update(|_, cx| panel_of(workspace, cx))
        .expect("each window has the panel")
}

fn ids(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| {
        store(cx)
            .unwrap()
            .read(cx)
            .sessions()
            .iter()
            .map(|session| session.id.clone())
            .collect()
    })
}

/// Puts the demo's kept sessions in the store.
fn seed(cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        let now = studio_ui::motion::now(cx);
        let seeds = crate::seeds::demo_sessions(now, sessions::now_ms());
        store(cx).unwrap().update(cx, |store, cx| {
            for seed in seeds {
                store.put(seed);
            }
            cx.notify();
        });
    });
}

#[gpui::test]
fn a_new_session_keeps_the_last_and_a_switch_restores_one(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);

    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-review", window, cx)
    });
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.active_session(cx), "demo-review");
        assert_eq!(panel.provider(cx), agent_provider::ProviderId::Codex);
        assert_eq!(panel.title(cx), "Review the q4-hires branch");
        assert_eq!(
            panel.conversation(cx).entries.len(),
            3,
            "message, trace, reply"
        );
    });

    panel.update_in(cx, |panel, window, cx| panel.new_session(window, cx));
    let fresh = panel.read_with(cx, |panel, cx| {
        assert!(panel.conversation(cx).entries.is_empty());
        assert_eq!(
            panel.provider(cx),
            agent_provider::ProviderId::Codex,
            "the same agent"
        );
        panel.active_session(cx).to_owned()
    });
    assert!(
        !ids(cx).contains(&fresh),
        "a session nothing was said in is not kept"
    );

    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-coding", window, cx)
    });
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.active_session(cx), "demo-coding");
        assert_eq!(panel.provider(cx), agent_provider::ProviderId::ClaudeCode);
    });
}

#[gpui::test]
fn the_sessions_and_the_conversation_stay_when_the_window_shows_another_graph(
    cx: &mut TestAppContext,
) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-inspirations", window, cx)
    });
    let before_ids = ids(cx);
    let before = panel.read_with(cx, |panel, cx| {
        (
            panel.active_session(cx).to_owned(),
            sessions::snapshot(panel.conversation(cx), std::time::Instant::now()),
        )
    });

    let http = http_client::FakeHttpClient::create(|_| async {
        Ok(http_client::http::Response::builder()
            .status(404)
            .body(http_client::AsyncBody::default())
            .unwrap())
    });
    let server = graph_store::ServerEntry {
        name: "test".into(),
        url: "https://studio.test".into(),
        source: graph_store::ServerSource::Environment,
        cluster: None,
        known_graphs: Vec::new(),
    };
    let connection = cx.new(|_| graph_store::Connection::new(server, None, http).unwrap());
    let notes =
        cx.new(|cx| GraphSession::new(connection.clone(), "notes".into(), "main".into(), cx));
    let people = cx.new(|cx| GraphSession::new(connection, "people".into(), "main".into(), cx));
    for shown in [&notes, &people, &notes] {
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.set_session(shown.clone(), window, cx)
        });
        cx.run_until_parked();
        let shown_panel = cx.update(|_, cx| panel_of(&workspace, cx)).unwrap();
        assert_eq!(
            shown_panel.entity_id(),
            panel.entity_id(),
            "one panel for the window"
        );
        panel.read_with(cx, |panel, cx| {
            assert_eq!(panel.active_session(cx), before.0)
        });
    }

    // The same panel, the same active session, the same conversation and the same list.
    let after_panel = cx.update(|_, cx| panel_of(&workspace, cx)).unwrap();
    assert_eq!(after_panel.entity_id(), panel.entity_id());
    let after = panel.read_with(cx, |panel, cx| {
        (
            panel.active_session(cx).to_owned(),
            sessions::snapshot(panel.conversation(cx), std::time::Instant::now()),
        )
    });
    assert_eq!(after.0, before.0);
    assert_eq!(after.1, before.1);
    assert_eq!(ids(cx), before_ids);
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.session().map(|s| s.entity_id()),
            Some(notes.entity_id())
        );
    });
}

#[gpui::test]
fn the_sessions_panel_shows_in_the_left_dock_with_no_graph_open(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    workspace.update_in(cx, |workspace, _, cx| {
        assert!(workspace.session().is_none(), "no graph is open");
        workspace.activate_panel(crate::SESSIONS_PANEL_ID, cx);
    });
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, _| {
        assert!(
            workspace.sidebar_shown(),
            "the sessions need no graph, so the sidebar shows them"
        );
        assert_eq!(
            workspace.panel_title(crate::SESSIONS_PANEL_ID).as_deref(),
            Some("Sessions")
        );
    });
    // Choosing a session there shows it beside, still with no graph open.
    let panel = panel(&workspace, cx);
    let (chat, weak) = (panel.downgrade(), workspace.downgrade());
    cx.update(|window, cx| crate::sessions_panel::open(&chat, &weak, "demo-coding", window, cx));
    cx.run_until_parked();
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.active_session(cx), "demo-coding")
    });
}

#[gpui::test]
fn choosing_a_session_shows_it_in_the_agent_panel_and_names_the_dock(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    let (chat, weak) = (panel.downgrade(), workspace.downgrade());
    cx.update(|window, cx| crate::sessions_panel::open(&chat, &weak, "demo-review", window, cx));
    cx.run_until_parked();
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.active_session(cx), "demo-review")
    });
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.panel_title(crate::PANEL_ID).as_deref(),
            Some("Review the q4-hires branch"),
            "the dock's title line names the conversation shown"
        );
    });

    panel.update_in(cx, |panel, window, cx| panel.new_session(window, cx));
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.panel_title(crate::PANEL_ID).as_deref(),
            Some("New session")
        );
    });
}

#[gpui::test]
fn a_session_only_looked_at_keeps_its_time_and_place(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    let before = ids(cx);
    let times = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            store(cx)
                .unwrap()
                .read(cx)
                .sessions()
                .iter()
                .map(|session| session.updated_ms)
                .collect::<Vec<_>>()
        })
    };
    let before_times = times(cx);
    for id in [
        "demo-review",
        "demo-coding",
        "demo-inspirations",
        "demo-review",
    ] {
        panel.update_in(cx, |panel, window, cx| panel.switch_session(id, window, cx));
        cx.run_until_parked();
    }
    panel.update_in(cx, |panel, window, cx| panel.new_session(window, cx));
    assert_eq!(ids(cx), before, "the list keeps its order");
    assert_eq!(times(cx), before_times);
}

#[gpui::test]
fn a_session_row_clicked_with_no_graph_open_shows_its_conversation(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.activate_panel(crate::PANEL_ID, cx);
        workspace.activate_panel(crate::SESSIONS_PANEL_ID, cx);
    });
    cx.run_until_parked();
    let row = cx
        .debug_bounds("agent-session-demo-review")
        .expect("the row is drawn");
    cx.simulate_click(row.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    let panel = panel(&workspace, cx);
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.active_session(cx), "demo-review")
    });
}

/// The window's tabs that show agent sessions, by the session each shows.
fn session_tabs(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    workspace.read_with(cx, |workspace, cx| {
        workspace
            .all_items()
            .filter_map(|item| item.dedupe_key(cx))
            .filter_map(|key| key.strip_prefix("agent-session:").map(str::to_owned))
            .collect()
    })
}

fn open_tab(
    workspace: &Entity<Workspace>,
    id: &str,
    cx: &mut VisualTestContext,
) -> Entity<crate::tab::SessionTab> {
    let tab = workspace
        .update_in(cx, |workspace, window, cx| {
            crate::tab::open_in_tab(workspace, id, window, cx)
        })
        .expect("the session opens in a tab");
    cx.run_until_parked();
    tab
}

/// A session opens in a tab once: opening it again brings the same tab to the front. The tab
/// is named for the session and marked with its agent, and shows the very session the dock
/// shows, not a copy.
#[gpui::test]
fn a_session_opens_in_one_tab_that_shows_the_docks_session(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-review", window, cx)
    });
    let tab = open_tab(&workspace, "demo-review", cx);
    assert_eq!(session_tabs(&workspace, cx), ["demo-review"]);
    workspace.read_with(cx, |workspace, cx| {
        let active = workspace.active_item().expect("the tab is in front");
        assert_eq!(active.item_id(), tab.entity_id());
        assert_eq!(active.tab_title(cx).as_ref(), "Review the q4-hires branch");
        assert_eq!(active.tab_icon(cx), Some(ui::IconName::AiOpenAi));
    });
    let (in_tab, in_dock) = cx.update(|_, cx| {
        (
            tab.read(cx).chat().read(cx).session().entity_id(),
            panel.read(cx).session().entity_id(),
        )
    });
    assert_eq!(in_tab, in_dock, "one session, two views");

    // Another tab in front, then the session opened again: its tab comes back, no second one.
    let other = open_tab(&workspace, "demo-coding", cx);
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.active_item().map(|item| item.item_id()),
            Some(other.entity_id())
        );
    });
    let again = open_tab(&workspace, "demo-review", cx);
    assert_eq!(again.entity_id(), tab.entity_id());
    assert_eq!(session_tabs(&workspace, cx), ["demo-review", "demo-coding"]);
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.active_item().map(|item| item.item_id()),
            Some(tab.entity_id())
        );
    });
}

/// What changes in the session changes in both views: the dock's list and the tab's grow by the
/// same entry, and what is written in one composer is written in the other.
#[gpui::test]
fn the_dock_and_the_tab_show_one_conversation_and_one_draft(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-coding", window, cx)
    });
    let tab = open_tab(&workspace, "demo-coding", cx);
    let chat = cx.update(|_, cx| tab.read(cx).chat().clone());
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let rows = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            (
                panel.read(cx).list.item_count(),
                chat.read(cx).list.item_count(),
            )
        })
    };
    let (dock, in_tab) = rows(cx);
    assert_eq!(dock, in_tab);
    live.update_in(cx, |live, _, cx| {
        let now = studio_ui::motion::now(cx);
        live.conversation
            .push_user("And the tests?".to_owned(), now);
        live.after_change(cx);
    });
    cx.run_until_parked();
    assert_eq!(rows(cx), (dock + 1, in_tab + 1), "both lists grow");

    let composer = cx.update(|_, cx| chat.read(cx).composer.clone());
    composer.update_in(cx, |editor, window, cx| {
        editor.insert("Typed in the tab", window, cx)
    });
    let docked = cx.update(|_, cx| panel.read(cx).composer.read(cx).text(cx));
    assert_eq!(docked, "Typed in the tab", "one draft");
}

/// Closing the tab drops only its view: the dock still shows the session, live. A session no
/// view shows any more, and whose agent is idle, lets its agent go; it stays in the list.
#[gpui::test]
fn closing_a_tab_keeps_the_session(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-review", window, cx)
    });
    let tab = open_tab(&workspace, "demo-review", cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    assert_eq!(live.read_with(cx, |live, _| live.views()), 2);

    let index = workspace.read_with(cx, |workspace, _| {
        workspace
            .items()
            .iter()
            .position(|item| item.item_id() == tab.entity_id())
            .unwrap()
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.close_item(index, window, cx)
    });
    drop(tab);
    // The frame drawn last holds the tab's view until the next is drawn.
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(session_tabs(&workspace, cx).is_empty());
    assert_eq!(live.read_with(cx, |live, _| live.views()), 1, "the dock's");
    assert!(
        cx.update(|_, cx| crate::live::running("demo-review", cx))
            .is_some()
    );

    // The dock moves on: nothing shows the idle session now, and it goes.
    drop(live);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-coding", window, cx)
    });
    cx.run_until_parked();
    assert!(
        cx.update(|_, cx| crate::live::running("demo-review", cx))
            .is_none()
    );
    assert!(ids(cx).contains(&"demo-review".to_owned()), "still kept");

    // Shown in a tab, a session outlives the dock's moving on.
    let tab = open_tab(&workspace, "demo-inspirations", cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-inspirations", window, cx)
    });
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-coding", window, cx)
    });
    cx.run_until_parked();
    assert!(
        cx.update(|_, cx| crate::live::running("demo-inspirations", cx))
            .is_some()
    );
    drop(tab);
}

/// A session row clicked with the command key opens the session in a tab, and the dock's
/// title-line button opens the dock's session in its tab: once each.
#[gpui::test]
fn a_command_click_or_the_docks_button_opens_a_tab_once(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.activate_panel(crate::PANEL_ID, cx);
        workspace.activate_panel(crate::SESSIONS_PANEL_ID, cx);
    });
    cx.run_until_parked();
    let secondary = cx.update(|_, cx| gpui::Modifiers::secondary_key(cx));
    for _ in 0..2 {
        let row = cx
            .debug_bounds("agent-session-demo-review")
            .expect("the row is drawn");
        cx.simulate_click(row.center(), secondary);
        cx.run_until_parked();
    }
    assert_eq!(session_tabs(&workspace, cx), ["demo-review"]);
    let panel = panel(&workspace, cx);
    panel.read_with(cx, |panel, cx| {
        assert_ne!(
            panel.active_session(cx),
            "demo-review",
            "the dock keeps its own session"
        )
    });

    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-coding", window, cx)
    });
    for _ in 0..2 {
        cx.dispatch_action(studio_actions::agent_chat::OpenSessionInTab);
        cx.run_until_parked();
    }
    assert_eq!(session_tabs(&workspace, cx), ["demo-review", "demo-coding"]);
}

/// What a view shows, as the person sees it: the title its dock or tab names, its history (a
/// snapshot of its conversation), the requests waiting on the person, and the rows its list
/// draws.
fn shown_by(
    chat: &Entity<AgentChatPanel>,
    cx: &mut VisualTestContext,
) -> (
    String,
    Vec<std::sync::Arc<sessions::SavedEntry>>,
    Vec<String>,
    usize,
) {
    cx.update(|_, cx| {
        let chat = chat.read(cx);
        let conversation = chat.conversation(cx);
        (
            chat.title(cx),
            sessions::snapshot(conversation, std::time::Instant::now()),
            conversation
                .approvals
                .iter()
                .map(|(approval, _)| approval.title.clone())
                .collect(),
            chat.list.item_count(),
        )
    })
}

/// Regression (v5 film, 8–11 s): the dock shows session A with a request waiting; opening
/// session B in a tab, bringing it to the front, bringing A's own tab to the front and B's back
/// again never changes what the dock shows (its title, its history, its waiting request, its
/// rows), and B's tab shows only B.
#[gpui::test]
fn opening_or_focusing_a_tab_never_changes_what_the_dock_shows(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.activate_panel(crate::PANEL_ID, cx);
        workspace.activate_panel(crate::SESSIONS_PANEL_ID, cx);
    });
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-review", window, cx)
    });
    // A's agent waits on the person.
    let a = cx.update(|_, cx| panel.read(cx).session().clone());
    a.update_in(cx, |live, _, cx| {
        let now = studio_ui::motion::now(cx);
        live.conversation.apply(
            agent_provider::AgentEvent::ApprovalRequested(agent_provider::Approval {
                title: "Edit hires.pg".into(),
                ..crate::conversation::approval("req-a")
            }),
            now,
        );
        live.after_change(cx);
    });
    cx.run_until_parked();
    let dock_title = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |workspace, _| {
            workspace
                .panel_title(crate::PANEL_ID)
                .map(|title| title.to_string())
        })
    };
    let before = shown_by(&panel, cx);
    assert_eq!(before.0, "Review the q4-hires branch");
    assert_eq!(before.2, ["Edit hires.pg"]);
    assert_eq!(before.3, before.1.len(), "the dock's list draws A's rows");
    assert_eq!(
        dock_title(cx).as_deref(),
        Some("Review the q4-hires branch")
    );
    let b_saved = cx.update(|_, cx| {
        store(cx)
            .unwrap()
            .read(cx)
            .get("demo-coding")
            .unwrap()
            .entries
            .clone()
    });

    let a_tab = open_tab(&workspace, "demo-review", cx);
    for id in ["demo-coding", "demo-review", "demo-coding"] {
        let tab = open_tab(&workspace, id, cx);
        // Drawn as the person would see it, with the tab in front.
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, _| {
            assert_eq!(
                workspace.active_item().map(|item| item.item_id()),
                Some(tab.entity_id()),
                "{id}'s tab is in front"
            );
        });
        assert_eq!(shown_by(&panel, cx), before, "the dock still shows A");
        assert_eq!(
            dock_title(cx).as_deref(),
            Some("Review the q4-hires branch")
        );
        let chat = cx.update(|_, cx| tab.read(cx).chat().clone());
        let (title, history, waiting, rows) = shown_by(&chat, cx);
        if id == "demo-coding" {
            assert_eq!(title, "Coding Session");
            assert_eq!(history, b_saved, "B's tab shows B's history");
            assert!(waiting.is_empty(), "and none of A's requests");
            assert_eq!(rows, b_saved.len());
        } else {
            assert_eq!(tab.entity_id(), a_tab.entity_id());
            assert_eq!((title, history, waiting, rows), before);
        }
    }
}

/// Finding 2 of PR #232's review: what one session was allowed never carries into the next,
/// and no agent's program starts until the person turns local agents on; the demo plays
/// without them.
#[gpui::test]
fn a_new_session_asks_first_and_no_agent_starts_until_turned_on(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let panel = panel(&workspace, cx);
    panel.update(cx, |panel, cx| {
        panel.set_access(agent_provider::Access::Full, cx)
    });
    let access =
        |cx: &mut VisualTestContext| cx.update(|_, cx| panel.read(cx).session().read(cx).access);
    assert_eq!(access(cx), agent_provider::Access::Full);
    panel.update_in(cx, |panel, window, cx| panel.new_session(window, cx));
    assert_eq!(
        access(cx),
        agent_provider::Access::Ask,
        "a new session asks first"
    );

    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| live.say("Hi".to_owned(), None, cx));
    cx.run_until_parked();
    live.read_with(cx, |live, _| {
        assert!(!live.conversation.is_running(), "no program started");
        assert!(matches!(
            &live.conversation.entries.last().unwrap().kind,
            crate::conversation::EntryKind::Notice { text, .. } if text.starts_with("Local agents are off")
        ));
    });
}

/// Finding 14 of PR #232's review: a session was kept only when a turn ended or a view let it
/// go, and its draft never, so quitting lost the reply so far and what was being written. At
/// quit every running session is kept as it stands, draft and all.
#[gpui::test]
fn quitting_keeps_each_session_as_it_stands_with_its_draft(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-coding", window, cx)
    });
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update_in(cx, |live, _, cx| {
        let now = studio_ui::motion::now(cx);
        live.conversation
            .push_user("And the tests?".to_owned(), now);
        live.after_change(cx);
    });
    let composer = cx.update(|_, cx| panel.read(cx).composer.clone());
    composer.update_in(cx, |editor, window, cx| {
        editor.insert("Half a thought", window, cx)
    });
    cx.run_until_parked();
    // Read through the app, not the window: quitting closes the window.
    let kept = |cx: &mut VisualTestContext| {
        cx.cx.update(|cx| {
            store(cx)
                .unwrap()
                .read(cx)
                .get("demo-coding")
                .cloned()
                .unwrap()
        })
    };
    assert_eq!(kept(cx).draft, "", "not kept before quit");

    cx.cx.update(|cx| cx.shutdown());
    let saved = kept(cx);
    assert_eq!(saved.draft, "Half a thought");
    assert!(matches!(
        saved.entries.last().map(|entry| &**entry),
        Some(sessions::SavedEntry::User { text, .. }) if text == "And the tests?"
    ));
}

/// Found by the signed-in acceptance run: a conversation whose turn Studio's quit cut off came
/// back saying only that the agent had worked. It is kept with a plain notice that the turn did
/// not finish and nothing was sent again; an idle one gains nothing.
#[gpui::test]
fn a_turn_cut_off_by_quitting_says_so_when_restored(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-coding", window, cx)
    });
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update_in(cx, |live, _, cx| {
        let now = studio_ui::motion::now(cx);
        live.conversation
            .push_user("Run the long build".to_owned(), now);
        live.conversation.apply(
            agent_provider::AgentEvent::TurnAccepted {
                turn: agent_provider::TurnId(u64::MAX),
            },
            now,
        );
        live.after_change(cx);
    });
    cx.run_until_parked();
    cx.cx.update(|cx| cx.shutdown());
    let saved = cx
        .cx
        .update(|cx| store(cx).unwrap().read(cx).get("demo-coding").cloned())
        .unwrap();
    assert!(matches!(
        saved.entries.last().map(|entry| &**entry),
        Some(sessions::SavedEntry::Notice { text, .. }) if text == crate::live::QUIT_NOTICE
    ));
}

/// A kept draft is in the composer again when its session is opened.
#[gpui::test]
fn a_kept_draft_returns_to_the_composer(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    cx.update(|_, cx| {
        store(cx).unwrap().update(cx, |store, _| {
            let mut drafted = store.get("demo-review").cloned().unwrap();
            drafted.draft = "Where were we".to_owned();
            store.put(drafted);
        })
    });
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-review", window, cx)
    });
    let text = cx.update(|_, cx| panel.read(cx).composer.read(cx).text(cx));
    assert_eq!(text, "Where were we");
}

/// Drives `live` as its agent would: a turn under way, then, with `approval`, a request to
/// approve.
fn agent_asks(
    live: &Entity<crate::live::LiveSession>,
    approval: Option<&str>,
    cx: &mut VisualTestContext,
) {
    live.update(cx, |live, cx| {
        let now = studio_ui::motion::now(cx);
        if !live.conversation.is_running() {
            live.conversation.apply(
                agent_provider::AgentEvent::TurnAccepted {
                    turn: agent_provider::TurnId(1),
                },
                now,
            );
        }
        if let Some(id) = approval {
            live.conversation.apply(
                agent_provider::AgentEvent::ApprovalRequested(crate::conversation::approval(id)),
                now,
            );
        }
        live.after_change(cx);
    });
    cx.run_until_parked();
}

/// Whether the Sessions panel's button carries its dot, lit or not.
fn sessions_button_asks(cx: &mut VisualTestContext) -> bool {
    [
        "panel-button-agent-sessions-0-indicator",
        "panel-button-agent-sessions-1-indicator",
    ]
    .into_iter()
    .any(|id| cx.debug_bounds(id).is_some())
}

/// What a session needs of the person is derived from every session that runs, not from the
/// one the dock shows: a session the dock left while its agent worked, and one only a tab
/// shows, each light the Sessions panel's button and mark their own row when they wait on the
/// person (review of PR #232, finding 16).
#[gpui::test]
fn every_running_session_asks_for_attention_not_only_the_docks(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.activate_panel(crate::PANEL_ID, cx);
        workspace.activate_panel(crate::SESSIONS_PANEL_ID, cx);
    });
    let panel = panel(&workspace, cx);
    // Start A in the dock, then show B there: A runs on with no view.
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-review", window, cx)
    });
    let a = panel.read_with(cx, |panel, _| panel.session().clone());
    agent_asks(&a, None, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-coding", window, cx)
    });
    cx.run_until_parked();
    assert_eq!(a.read_with(cx, |a, _| a.views()), 0, "nothing shows A");
    assert!(sessions_button_asks(cx), "A works");
    assert!(
        cx.debug_bounds("agent-session-waiting-demo-review")
            .is_none()
    );

    agent_asks(&a, Some("a1"), cx);
    assert!(
        cx.debug_bounds("agent-session-waiting-demo-review")
            .is_some(),
        "A's row shows it waits"
    );
    assert!(sessions_button_asks(cx));
    let tip = workspace.read_with(cx, |workspace, _| {
        workspace
            .panel_attention(crate::SESSIONS_PANEL_ID)
            .map(|attention| attention.reason)
    });
    assert_eq!(
        tip.as_ref().map(|reason| reason.as_ref()),
        Some("An agent waits for your approval")
    );

    // A decided and done: nothing asks.
    a.update(cx, |a, cx| {
        let id = a.conversation.approvals[0].0.id.clone();
        a.decide(&id, agent_provider::Decision::Deny, cx);
        let now = studio_ui::motion::now(cx);
        a.conversation.apply(
            agent_provider::AgentEvent::TurnEnded {
                turn: agent_provider::TurnId(1),
                end: agent_provider::TurnEnd::Done,
            },
            now,
        );
        a.after_change(cx);
    });
    cx.run_until_parked();
    assert!(!sessions_button_asks(cx), "nothing runs");
    assert!(
        cx.debug_bounds("agent-session-waiting-demo-review")
            .is_none()
    );

    // C, shown only by a tab, waits on the person.
    let tab = open_tab(&workspace, "demo-inspirations", cx);
    let c = tab.read_with(cx, |tab, cx| tab.chat().read(cx).session().clone());
    agent_asks(&c, Some("c1"), cx);
    assert!(sessions_button_asks(cx), "C, in a tab, waits");
    assert!(
        cx.debug_bounds("agent-session-waiting-demo-inspirations")
            .is_some()
    );
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.active_session(cx), "demo-coding", "the dock shows B")
    });
}

/// Which docks hold the agent panel, by the window's own lists.
fn agent_panel_docks(
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> Vec<studio_workspace::PanelPosition> {
    workspace.read_with(cx, |workspace, _| {
        studio_workspace::PanelPosition::ALL
            .into_iter()
            .flat_map(|position| {
                workspace
                    .panel_ids(position)
                    .into_iter()
                    .filter(|id| id.as_ref() == crate::PANEL_ID)
                    .map(move |_| position)
            })
            .collect()
    })
}

/// The agent panel moved by its dock title's menu, as a person moves it, is kept where it went
/// by the settings (`panels.agent-chat.dock`): read again from what the settings file would
/// hold, they place it there, its conversation as it was; without the setting it goes back to
/// the right dock. It is in one dock throughout, never two or none (review of PR #232, test
/// coverage: "Returning a panel to its home dock").
#[gpui::test]
fn the_agent_panel_moved_by_its_menu_is_placed_again_by_the_settings(cx: &mut TestAppContext) {
    use studio_workspace::PanelPosition;
    let (workspace, cx) = window(cx);
    cx.update(|_, cx| studio_settings::keep_changes_in_memory(cx));
    seed(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-review", window, cx)
    });
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.activate_panel(crate::PANEL_ID, cx)
    });
    cx.run_until_parked();
    assert_eq!(agent_panel_docks(&workspace, cx), [PanelPosition::Right]);

    // Right-click the dock's title, then click "Dock Bottom".
    let title = cx
        .debug_bounds("dock-title-agent-chat")
        .expect("the dock's title is drawn");
    cx.simulate_mouse_down(
        title.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        title.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.run_until_parked();
    let entry = cx
        .debug_bounds("MENU_ITEM-Dock Bottom")
        .expect("the title's menu offers the bottom dock");
    cx.simulate_click(entry.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(agent_panel_docks(&workspace, cx), [PanelPosition::Bottom]);
    let saved = cx.update(|_, cx| studio_settings::StudioSettings::get(cx).clone());
    assert_eq!(
        saved
            .panels
            .get(crate::PANEL_ID)
            .and_then(|placement| placement.dock),
        Some(studio_settings::DockSide::Bottom),
        "the settings keep where it went"
    );

    // The settings read again: first without the setting, then from the file's own text.
    let text = serde_json::to_string(&saved).unwrap();
    cx.update(|_, cx| cx.set_global(studio_settings::StudioSettings::default()));
    cx.run_until_parked();
    assert_eq!(
        agent_panel_docks(&workspace, cx),
        [PanelPosition::Right],
        "home"
    );
    let read = studio_settings::StudioSettings::read(&text).expect("the settings read back");
    cx.update(|_, cx| cx.set_global(read.settings));
    cx.run_until_parked();
    assert_eq!(agent_panel_docks(&workspace, cx), [PanelPosition::Bottom]);
    let shown = cx.update(|_, cx| panel_of(&workspace, cx)).unwrap();
    assert_eq!(shown.entity_id(), panel.entity_id(), "the same panel");
    shown.read_with(cx, |panel, cx| {
        assert_eq!(
            panel.active_session(cx),
            "demo-review",
            "showing what it showed"
        )
    });
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.panel_title(crate::PANEL_ID).as_deref(),
            Some("Review the q4-hires branch")
        )
    });
}

/// Text of turn `turn`'s reply, all shown: with `start`, the person's message comes first and
/// the turn starts; with `end`, it ends.
fn reply_turn(
    live: &Entity<crate::live::LiveSession>,
    turn: u64,
    text: &str,
    (start, end): (bool, bool),
    cx: &mut VisualTestContext,
) {
    use agent_provider::{AgentEvent, ItemId, ItemKind, ItemShape, TurnId};
    live.update(cx, |live, cx| {
        let now = studio_ui::motion::now(cx);
        let (turn, item) = (TurnId(turn), ItemId(turn));
        if !start {
            live.conversation.apply(
                AgentEvent::ItemDelta {
                    item,
                    text: text.to_owned(),
                },
                now,
            );
        } else {
            live.conversation
                .push_user(format!("Question {}", turn.0), now);
            for event in [
                AgentEvent::TurnAccepted { turn },
                AgentEvent::TurnStarted { turn },
                AgentEvent::ItemStarted {
                    turn,
                    item,
                    shape: ItemShape::text(ItemKind::Message),
                },
                AgentEvent::ItemDelta {
                    item,
                    text: text.to_owned(),
                },
            ] {
                live.conversation.apply(event, now);
            }
        }
        if end {
            live.conversation.apply(
                AgentEvent::TurnEnded {
                    turn,
                    end: agent_provider::TurnEnd::Done,
                },
                now,
            );
        }
        live.conversation
            .advance(std::time::Duration::ZERO, now, true);
        live.after_change(cx);
    });
}

/// A delta streaming into a long conversation's last reply makes that reply's markdown source
/// alone: the work of a change is that of what it changed, not of every reply before it. The
/// panel scanned every reply and built each one's source on every tick (review of PR #232,
/// finding 15).
#[gpui::test]
fn streaming_into_the_last_reply_makes_its_markdown_alone(cx: &mut TestAppContext) {
    let (_workspace, cx) = window(cx);
    let store = cx.update(|_, cx| store(cx).unwrap());
    let live = cx.update(|_, cx| {
        crate::live::fresh(
            &store,
            agent_provider::ProviderId::ClaudeCode,
            None,
            None,
            false,
            cx,
        )
    });
    for turn in 1..=8 {
        reply_turn(
            &live,
            turn,
            &format!("Answer **{turn}**."),
            (true, true),
            cx,
        );
    }
    live.update(cx, |live, _| live.sources.clear());
    reply_turn(&live, 9, "The cards", (true, false), cx);
    reply_turn(&live, 9, " flicker because", (false, false), cx);
    reply_turn(&live, 9, " each draw measures them.", (false, true), cx);
    let (sources, last, replies) = live.read_with(cx, |live, _| {
        let replies = live
            .conversation
            .entries
            .iter()
            .filter(|entry| matches!(entry.kind, crate::conversation::EntryKind::Reply(_)))
            .count();
        (
            live.sources.clone(),
            live.conversation.entries.len() - 1,
            replies,
        )
    });
    assert_eq!(replies, 9);
    assert!(!sources.is_empty(), "the last reply's markdown is made");
    assert!(
        sources.iter().all(|index| *index == last),
        "only the last reply's source is made: {sources:?}"
    );
    live.read_with(cx, |live, cx| {
        assert_eq!(
            live.markdown[&last].read(cx).source().as_ref(),
            "The cards flicker because each draw measures them.",
            "with no caret once it has all shown"
        )
    });
}

/// How many times the view's transcript and the part under it were drawn.
fn part_renders(panel: &Entity<AgentChatPanel>, cx: &mut VisualTestContext) -> (usize, usize) {
    panel.read_with(cx, |panel, cx| {
        (
            panel.transcript.read(cx).renders,
            panel.under.read(cx).renders,
        )
    })
}

/// The agent panel's transcript and its composer are cached views of their own (`Part`,
/// `docs/drawing.md`), in the dock as in a tab: a key typed in the composer draws the part
/// around it and never the transcript, and words streaming into the transcript draw it and
/// never the composer's part, until what that part shows changes (review of PR #232, finding
/// 15).
#[gpui::test]
fn the_composer_and_the_transcript_draw_apart(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-coding", window, cx)
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    cx.run_until_parked();
    let tab = open_tab(&workspace, "demo-review", cx);
    let in_tab = tab.read_with(cx, |tab, _| tab.chat().clone());
    for view in [panel.clone(), in_tab] {
        let focus = view.read_with(cx, |view, cx| view.composer_focus(cx));
        cx.update(|window, cx| window.focus(&focus, cx));
        // The first key after mouse input draws the whole window once (`docs/drawing.md`).
        cx.simulate_input("W");
        cx.run_until_parked();
        let (transcript, under) = part_renders(&view, cx);
        assert!(transcript > 0 && under > 0, "both parts are drawn");

        cx.simulate_input("hy do the cards flicker?");
        cx.run_until_parked();
        let (typed, composed) = part_renders(&view, cx);
        assert_eq!(typed, transcript, "typing leaves the transcript as it was");
        assert!(composed > under, "the composer's part draws what is typed");

        // A turn under way: the composer's part shows Stop once, as the turn starts.
        let live = view.read_with(cx, |view, _| view.session().clone());
        let turn = 100 + live.read_with(cx, |live, _| live.conversation.entries.len() as u64);
        reply_turn(&live, turn, "The cards", (true, false), cx);
        cx.run_until_parked();
        let (started, running) = part_renders(&view, cx);
        assert!(started > typed, "the transcript draws the new turn");
        for words in [" are measured", " on every draw", " of the grid."] {
            reply_turn(&live, turn, words, (false, false), cx);
            cx.run_until_parked();
        }
        let (streamed, composer) = part_renders(&view, cx);
        assert!(
            streamed > started,
            "the transcript draws the words streaming in"
        );
        assert_eq!(composer, running, "streaming leaves the composer as it was");
    }
}

/// Lets the app's clock and the agent's threads run until `done`: the demo's script moves with
/// GPUI's clock, so each round moves that clock a little and gives the threads that play the
/// script a moment of real time to answer.
fn until(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    for _ in 0..2000 {
        if done(cx) {
            return;
        }
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(50));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("it never happened");
}

/// A turn that runs while no view shows its session runs on: the session is kept, its agent
/// keeps working (here up to the approval it waits on), and showing the session again shows
/// it as it is, the same session; answered, its turn ends, and the conversation is kept (spec
/// 056, "Sessions as tabs"; review of PR #232, test coverage).
#[gpui::test]
fn a_running_turn_outlives_every_view(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.play_demo(&studio_actions::agent_chat::PlayDemo, window, cx)
    });
    let id = cx.update(|_, cx| panel.read(cx).session().read(cx).id.clone());
    let running = |cx: &mut VisualTestContext| cx.update(|_, cx| crate::live::running(&id, cx));
    let shows = |cx: &mut VisualTestContext,
                 what: fn(&crate::conversation::Conversation) -> bool| {
        running(cx).is_some_and(|live| cx.update(|_, cx| what(&live.read(cx).conversation)))
    };
    until(cx, |cx| shows(cx, |conversation| conversation.is_running()));

    // Nothing shows it now.
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-coding", window, cx)
    });
    cx.run_until_parked();
    let live = running(cx).expect("kept while its agent works");
    assert_eq!(live.read_with(cx, |live, _| live.views()), 0);
    let streamed = live.read_with(cx, |live, _| live.conversation.entries.len());
    drop(live);

    // Its agent works on with no view, up to the approval it waits on.
    until(cx, |cx| {
        shows(cx, |conversation| !conversation.approvals.is_empty())
    });
    let live = running(cx).unwrap();
    assert!(live.read_with(cx, |live, _| live.conversation.entries.len() > streamed));
    assert_eq!(live.read_with(cx, |live, _| live.views()), 0);
    drop(live);

    // Shown again, it is the same session, as it is.
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session(&id, window, cx)
    });
    let live = running(cx).unwrap();
    assert_eq!(
        cx.update(|_, cx| panel.read(cx).session().entity_id()),
        live.entity_id()
    );
    assert!(live.read_with(cx, |live, _| !live.conversation.approvals.is_empty()));
    live.update(cx, |live, cx| {
        let id = live.conversation.approvals[0].0.id.clone();
        live.decide(&id, agent_provider::Decision::Allow, cx)
    });

    // The demo asks what to do next before it ends its turn.
    until(cx, |cx| {
        shows(cx, |conversation| {
            conversation.question.is_some() || !conversation.is_running()
        })
    });
    live.update(cx, |live, cx| {
        if let Some((question, _)) = live.conversation.question.clone() {
            live.answer(&question.id, agent_provider::Answer::Option(0), cx);
        }
    });
    until(cx, |cx| {
        shows(cx, |conversation| !conversation.is_running())
    });
    let kept = cx.update(|_, cx| store(cx).unwrap().read(cx).get(&id).cloned());
    let kept = kept.expect("the conversation is kept");
    assert!(
        kept.entries.len() > streamed,
        "{} entries kept",
        kept.entries.len()
    );
}

/// Names the mark a child test process leaves untouched (see the test below).
#[cfg(unix)]
const SHELL_MARK: &str = "STUDIO_TEST_SHELL_MARK";

/// Second review of PR #232, finding 12: Studio read the login shell's PATH when it started,
/// whatever the setting, and the shell runs the person's startup files. With local agents off
/// (the default) nothing runs: a fake shell that leaves a mark is never started.
///
/// The check runs in a child process of this test binary whose `SHELL` names the fake shell
/// from its creation: changing a running process's environment is not safe while other threads
/// may read it, and tests run on many (third review of PR #232, finding 16).
#[cfg(unix)]
#[test]
fn nothing_runs_while_local_agents_are_off() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let mark = dir.path().join("shell-ran");
    let shell = dir.path().join("fake-shell");
    std::fs::write(&shell, format!("#!/bin/sh\ntouch {}\n", mark.display())).unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::login_shell_check_in_a_child",
            "--include-ignored",
            "--test-threads=1",
        ])
        .env("SHELL", &shell)
        .env(SHELL_MARK, &mark)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "the child check failed: {said}");
    assert!(said.contains("1 passed"), "the child ran no check: {said}");
    assert!(
        !mark.exists(),
        "with local agents off, Studio ran the login shell {}",
        shell.display()
    );
}

/// The child half of the test above: Studio starts with local agents off and runs nothing.
/// Ignored on its own; the test above runs it with its own environment.
#[cfg(unix)]
#[ignore = "run by nothing_runs_while_local_agents_are_off in a child process"]
#[gpui::test]
fn login_shell_check_in_a_child(cx: &mut TestAppContext) {
    if std::env::var_os(SHELL_MARK).is_none() {
        return;
    }
    let (_workspace, cx) = window(cx);
    let off = cx.update(|_, cx| !studio_settings::StudioSettings::get(cx).agents.live);
    assert!(off, "local agents are off by default");
    // Long enough for a discovery started at init to have run its shell.
    std::thread::sleep(std::time::Duration::from_millis(1500));
}

/// Puts approvals `requests` before `live`'s person, as its agent would ask them.
fn asks(live: &Entity<crate::live::LiveSession>, requests: &[&str], cx: &mut VisualTestContext) {
    live.update_in(cx, |live, _, cx| {
        let now = studio_ui::motion::now(cx);
        for request in requests {
            live.conversation.apply(
                agent_provider::AgentEvent::ApprovalRequested(crate::conversation::approval(
                    request,
                )),
                now,
            );
        }
        live.after_change(cx);
    });
    cx.run_until_parked();
}

fn waiting(live: &Entity<crate::live::LiveSession>, cx: &mut VisualTestContext) -> Vec<String> {
    live.read_with(cx, |live, _| {
        live.conversation
            .approvals
            .iter()
            .map(|(approval, _)| approval.id.request.clone())
            .collect()
    })
}

/// Round 2 of PR #232's review, finding 2: A and B wait; the person examines A, and A is
/// settled elsewhere (by the agent, or another view) before their click lands. The click
/// captured A, so it decides nothing; B still waits, undecided.
#[gpui::test]
fn a_click_on_a_card_that_went_decides_nothing_else(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    asks(&live, &["a", "b"], cx);
    let a = live.read_with(cx, |live, _| live.conversation.approvals[0].0.id.clone());
    live.update_in(cx, |live, _, cx| {
        let now = studio_ui::motion::now(cx);
        live.conversation
            .apply(agent_provider::AgentEvent::Resolved { id: a.clone() }, now);
        live.after_change(cx);
    });
    // What the Allow button drawn on A does when clicked.
    panel.update(cx, |panel, cx| {
        panel.decide(&a, agent_provider::Decision::Allow, cx)
    });
    assert_eq!(waiting(&live, cx), ["b"], "b was not decided");
}

/// Round 2, finding 2: Allow and Deny decide only the card shown in the view the keyboard is
/// in. With the keyboard elsewhere they decide nothing (they used to show the dock and decide
/// its card in one step); in the panel, they decide the card it shows.
#[gpui::test]
fn a_key_decides_only_the_card_in_the_focused_view(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    // The dock shows the panel, so the panel draws the card; the keyboard is elsewhere.
    workspace.update(cx, |workspace, cx| {
        workspace.activate_panel(crate::PANEL_ID, cx)
    });
    asks(&live, &["a", "b"], cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let drawn = panel.read_with(cx, |panel, _| panel.ledge.clone().map(|(id, _)| id.request));
    assert_eq!(drawn.as_deref(), Some("a"), "the panel drew a");
    cx.dispatch_action(studio_actions::agent_chat::Allow);
    cx.run_until_parked();
    assert_eq!(
        waiting(&live, cx),
        ["a", "b"],
        "nothing decided from elsewhere"
    );

    let focus = panel.read_with(cx, |panel, cx| panel.composer_focus(cx));
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.run_until_parked();
    cx.dispatch_action(studio_actions::agent_chat::Deny);
    cx.run_until_parked();
    assert_eq!(waiting(&live, cx), ["b"], "the card the panel showed");
}

/// Round 2 of PR #232's review, finding 9: a message longer than an agent is sent at once is
/// refused at Send, said in the conversation, and kept in the composer; nothing is sent or cut.
#[gpui::test]
fn a_message_over_the_budget_stays_in_the_composer(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let panel = panel(&workspace, cx);
    let long = "x".repeat(agent_provider::BUDGET.message_bytes + 1);
    let composer = cx.update(|_, cx| panel.read(cx).composer.clone());
    composer.update_in(cx, |editor, window, cx| editor.insert(&long, window, cx));
    panel.update_in(cx, |panel, window, cx| {
        panel.send(&studio_actions::agent_chat::Send, window, cx)
    });
    cx.run_until_parked();
    let kept = composer.read_with(cx, |editor, cx| editor.text(cx));
    assert_eq!(kept.len(), long.len(), "the composer keeps it whole");
    cx.update(|_, cx| {
        let live = panel.read(cx).session().read(cx);
        assert!(!live.conversation.is_running(), "nothing was sent");
        let entries = &live.conversation.entries;
        assert_eq!(entries.len(), 1, "no message entry, one notice");
        assert!(matches!(
            &entries[0].kind,
            crate::conversation::EntryKind::Notice { text, .. } if text.starts_with("This message is")
        ));
    });
}

/// Round 2 of PR #232's review, finding 10: words typed into a new conversation and never sent
/// were lost when the person moved to another session; a session with only a draft is kept now.
#[gpui::test]
fn a_draft_alone_keeps_its_session(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let panel = panel(&workspace, cx);
    let id = cx.update(|_, cx| panel.read(cx).session().read(cx).id.clone());
    let composer = cx.update(|_, cx| panel.read(cx).composer.clone());
    composer.update_in(cx, |editor, window, cx| {
        editor.insert("Half a thought", window, cx)
    });
    cx.run_until_parked();
    panel.update_in(cx, |panel, window, cx| panel.new_session(window, cx));
    cx.run_until_parked();
    let kept = cx.update(|_, cx| store(cx).unwrap().read(cx).get(&id).cloned());
    let kept = kept.expect("the draft-only session is kept");
    assert!(kept.entries.is_empty());
    assert_eq!(kept.draft, "Half a thought");
}

/// Round 2 of PR #232's review, finding 10, through Studio's own quit: the history file is not
/// read yet when the person writes a message and quits; restarted from the file on disk, both
/// the session it held and the new one are there.
#[gpui::test]
fn quitting_while_the_history_loads_keeps_what_was_written(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_owned();
    let mut first = SessionStore::load(path.clone());
    first.put(sessions::SavedSession {
        title: "Kept before".into(),
        provider: "claude".into(),
        legacy_model: 0,
        model_id: None,
        effort: None,
        demo: false,
        created_ms: 1,
        updated_ms: 1,
        entries: vec![std::sync::Arc::new(sessions::SavedEntry::User {
            text: "earlier".into(),
            shared: None,
        })],
        ..sessions::SavedSession::empty("kept-before")
    });
    studio_settings::writes_done();

    cx.update(|cx| {
        studio_theme::init_test(cx);
        hermetic(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::unread(path.clone()), cx);
    });
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    let panel = panel(&workspace, cx);
    let id = cx.update(|_, cx| panel.read(cx).session().read(cx).id.clone());
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| {
        live.say("Written while loading".to_owned(), None, cx)
    });
    cx.run_until_parked();
    cx.cx.update(|cx| cx.shutdown());
    studio_settings::writes_done();

    let mut again = SessionStore::load(path);
    assert!(again.row("kept-before").is_some(), "the history's session");
    let new = read_now(&mut again, &id).expect("the one written while loading");
    assert!(matches!(
        &*new.entries[0],
        sessions::SavedEntry::User { text, .. } if text == "Written while loading"
    ));
}

/// Session `id` in full, read from the disk as opening it reads it.
fn read_now(store: &mut SessionStore, id: &str) -> Option<sessions::SavedSession> {
    let read = match store.open(id) {
        crate::history::Landing::Now(read) => read,
        crate::history::Landing::Later(landed) => landed.recv_blocking().unwrap(),
    };
    store.opened(id, read).ok()
}

/// Live sessions run the demo's recordings, as a program that speaks Claude Code's protocol,
/// and local agents are on with `folder` as their working folder.
fn live_agents(folder: &std::path::Path, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        cx.set_global(crate::live::TestPrograms(Box::new(|| {
            Box::new(
                agent_provider::DemoProvider {
                    clock: std::sync::Arc::new(agent_provider::SystemClock),
                }
                .replay(std::time::Duration::ZERO),
            )
        })));
    });
    let folder = folder.to_owned();
    cx.update(|_, cx| studio_settings::keep_changes_in_memory(cx));
    cx.update(|_, cx| {
        studio_settings::update(cx, |settings| {
            settings.agents.live = true;
            settings.agents.folder = Some(folder);
        })
    });
    until(cx, |cx| {
        cx.update(|_, cx| {
            matches!(
                cx.global::<crate::launch::LocalAgents>().found(None),
                Some(crate::launch::Folder::Ready { .. })
            )
        })
    });
}

/// Second review of PR #232, finding 1: another agent chosen in an empty session asks first;
/// Full access did not reset, so Codex would have started with no sandbox.
#[gpui::test]
fn another_agent_asks_first(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let panel = panel(&workspace, cx);
    panel.update(cx, |panel, cx| {
        panel.set_access(agent_provider::Access::Full, cx)
    });
    panel.update_in(cx, |panel, window, cx| {
        panel.choose_provider(agent_provider::ProviderId::Codex, window, cx)
    });
    let (provider, access) = cx.update(|_, cx| {
        let live = panel.read(cx).session().read(cx);
        (live.provider, live.access)
    });
    assert_eq!(provider, agent_provider::ProviderId::Codex);
    assert_eq!(access, agent_provider::Access::Ask);
}

/// Finding 1: a running agent is shown as it was started, its folder fixed for its run; when
/// the folder setting changes while it is idle, it ends at once, and the next message starts
/// it in the new folder, Full access having returned to Ask first.
#[gpui::test]
fn a_generation_keeps_its_launch_and_ends_when_the_folder_changes(cx: &mut TestAppContext) {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let (workspace, cx) = window(cx);
    live_agents(first.path(), cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| {
        live.set_access(agent_provider::Access::Full, cx)
    });
    live.update(cx, |live, cx| live.say("Hello".to_owned(), None, cx));
    let launched = live
        .read_with(cx, |live, _| live.launched().cloned())
        .unwrap();
    assert_eq!(launched.folder, first.path().canonicalize().unwrap());
    assert_eq!(launched.access, agent_provider::Access::Full);
    assert!(!launched.demo);

    // The demo's turn runs to its approval; Stop ends it, so the agent is idle.
    until(cx, |cx| {
        live.read_with(cx, |live, _| !live.conversation.approvals.is_empty())
    });
    live.update(cx, |live, cx| live.stop(cx));
    until(cx, |cx| {
        live.read_with(cx, |live, _| !live.conversation.is_running())
    });
    let label = cx.update(|_, cx| crate::launch::folder_chip(live.read(cx), cx).label);
    assert_eq!(
        label,
        first.path().file_name().unwrap().to_string_lossy(),
        "the footer names the running agent's folder"
    );

    let to = second.path().to_owned();
    cx.update(|_, cx| studio_settings::update(cx, |s| s.agents.folder = Some(to)));
    until(cx, |cx| {
        live.read_with(cx, |live, _| live.launched().is_none())
    });
    assert_eq!(
        live.read_with(cx, |live, _| live.access),
        agent_provider::Access::Ask,
        "a new folder asks first"
    );
    let ready = second.path().canonicalize().unwrap();
    until(cx, |cx| {
        cx.update(|_, cx| {
            cx.global::<crate::launch::LocalAgents>().found(None)
                == Some(&crate::launch::Folder::Ready {
                    path: ready.clone(),
                    make: false,
                })
        })
    });
    live.update(cx, |live, cx| live.say("And now?".to_owned(), None, cx));
    let launched = live
        .read_with(cx, |live, _| live.launched().cloned())
        .unwrap();
    assert_eq!(launched.folder, second.path().canonicalize().unwrap());
}

/// Finding 1: turning local agents off stops a running agent, ends its program, and refuses
/// the messages after; before, the running program took them.
#[gpui::test]
fn turning_local_agents_off_stops_them_and_refuses_messages(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (workspace, cx) = window(cx);
    live_agents(folder.path(), cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| live.say("Hello".to_owned(), None, cx));
    until(cx, |cx| {
        live.read_with(cx, |live, _| live.conversation.is_running())
    });

    cx.update(|_, cx| studio_settings::update(cx, |s| s.agents.live = false));
    until(cx, |cx| {
        live.read_with(cx, |live, _| {
            live.launched().is_none() && !live.conversation.is_running()
        })
    });
    let entries = live.read_with(cx, |live, _| live.conversation.entries.len());
    live.update(cx, |live, cx| live.say("Still there?".to_owned(), None, cx));
    live.read_with(cx, |live, _| {
        assert!(live.launched().is_none(), "nothing started");
        assert!(!live.conversation.is_running());
        assert!(live.conversation.entries.len() > entries);
        assert!(matches!(
            &live.conversation.entries.last().unwrap().kind,
            crate::conversation::EntryKind::Notice { text, .. }
                if text.starts_with("Local agents are off")
        ));
    });
}

/// Spec 056, "Restored history": a kept conversation whose agent starts without it says so
/// plainly before the next message; one that kept the agent's own conversation asks to resume
/// it, and says so too when the agent could not.
#[gpui::test]
fn a_restored_conversation_resumes_or_says_it_starts_fresh(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (workspace, cx) = window(cx);
    live_agents(folder.path(), cx);
    let canonical = folder.path().canonicalize().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let kept = |provider_session: Option<(&str, &str, &std::path::Path)>,
                cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let now = studio_ui::motion::now(cx);
            let mut saved = crate::seeds::demo_sessions(now, sessions::now_ms())
                .into_iter()
                .next()
                .unwrap();
            saved.id = crate::live::new_id();
            saved.demo = false;
            saved.provider_conversation =
                provider_session.map(|(provider, id, folder)| sessions::KeptConversation {
                    provider: provider.to_owned(),
                    id: id.to_owned(),
                    folder: folder.to_owned(),
                });
            let id = saved.id.clone();
            store(cx).unwrap().update(cx, |store, cx| {
                store.put(saved);
                cx.notify();
            });
            id
        })
    };
    let panel = panel(&workspace, cx);
    let fresh = |live: &gpui::Entity<crate::live::LiveSession>, cx: &mut VisualTestContext| {
        live.read_with(cx, |live, _| {
            live.conversation
                .entries
                .iter()
                .filter(|entry| matches!(
                    &entry.kind,
                    crate::conversation::EntryKind::Notice { text, .. } if text == crate::live::FRESH
                ))
                .count()
        })
    };

    // Nothing of the agent's own was kept: the notice comes before the message.
    let id = kept(None, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session(&id, window, cx)
    });
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| {
        live.say("Where were we?".to_owned(), None, cx)
    });
    live.read_with(cx, |live, _| {
        let entries = &live.conversation.entries;
        assert!(matches!(
            &entries[entries.len() - 2].kind,
            crate::conversation::EntryKind::Notice { text, .. } if text == crate::live::FRESH
        ));
        assert_eq!(live.launched().unwrap().resume, None);
    });

    // The agent's conversation was kept: it is asked for. The stand-in names another, so the
    // conversation says it starts fresh, and keeps the new one.
    let id = kept(Some(("claude", "s_kept", &canonical)), cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session(&id, window, cx)
    });
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| live.say("Go on".to_owned(), None, cx));
    assert_eq!(
        live.read_with(cx, |live, _| live.launched().unwrap().resume.clone()),
        Some("s_kept".to_owned())
    );
    assert_eq!(fresh(&live, cx), 0, "not yet: it may resume");
    until(cx, |cx| fresh(&live, cx) == 1);
    assert_eq!(
        live.read_with(cx, |live, _| live.provider_session.clone()),
        Some(crate::launch::ProviderSession {
            id: "demo-session".to_owned(),
            provider: agent_provider::ProviderId::ClaudeCode,
            folder: canonical.clone(),
        })
    );

    // Third review of PR #232, finding 10: one kept in another folder is not resumed; nor,
    // fourth review, finding 7, one another agent named (Codex's thread, in a session now
    // Claude Code's), nor one of an agent this Studio does not run. The conversation says it
    // starts fresh first.
    let other = elsewhere.path().canonicalize().unwrap();
    for provider_session in [
        ("claude", "s_elsewhere", other.as_path()),
        ("codex", "th_codex", canonical.as_path()),
        ("gemini", "g_other", canonical.as_path()),
    ] {
        let id = kept(Some(provider_session), cx);
        panel.update_in(cx, |panel, window, cx| {
            panel.switch_session(&id, window, cx)
        });
        let live = cx.update(|_, cx| panel.read(cx).session().clone());
        live.update(cx, |live, cx| live.say("Go on".to_owned(), None, cx));
        live.read_with(cx, |live, _| {
            let entries = &live.conversation.entries;
            assert!(matches!(
                &entries[entries.len() - 2].kind,
                crate::conversation::EntryKind::Notice { text, .. } if text == crate::live::FRESH
            ));
            assert_eq!(live.launched().unwrap().resume, None);
        });
    }
}

/// Third review of PR #232, finding 10: the demo named its recording's conversation, which was
/// kept, so a live program could later be asked to resume a conversation only a recording had.
/// The demo's conversation is not kept.
#[gpui::test]
fn the_demo_conversation_is_never_resumed_by_a_live_agent(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (_workspace, cx) = window(cx);
    live_agents(folder.path(), cx);
    let store = cx.update(|_, cx| store(cx).unwrap());
    let live = cx.update(|_, cx| {
        crate::live::fresh(
            &store,
            agent_provider::ProviderId::ClaudeCode,
            None,
            None,
            true,
            cx,
        )
    });
    live.update(cx, |live, cx| {
        live.attach();
        live.say(agent_provider::DEMO_PROMPT.to_owned(), None, cx);
    });
    until(cx, |cx| {
        live.read_with(cx, |live, _| live.conversation.entries.len() > 2)
    });
    live.update(cx, |live, cx| live.stop(cx));
    until(cx, |cx| live.read_with(cx, |live, _| !live.busy()));
    assert_eq!(
        live.read_with(cx, |live, _| live.provider_session.clone()),
        None,
        "the demo's conversation is not kept; a session's demo is fixed when it is made \
         (stress test of 2026-12-17, finding 15), so no live agent follows it in one"
    );
}

/// Third review of PR #232, finding 10: a conversation that could not be resumed ended in a
/// new one the person's message was then given to. Now the message is not sent, the
/// conversation says so, and the next message starts a fresh context, said first.
#[gpui::test]
fn a_refused_resume_sends_nothing_and_the_next_message_starts_fresh(cx: &mut TestAppContext) {
    // Codex, which cannot find the thread it is asked to resume.
    const REFUSES: &str = concat!(
        r#"{"recording": 1, "program": "codex", "origin": "authored", "note": "a resume refused"}"#,
        "\n",
        r#"{"seq": 1, "ms": 0, "dir": "in", "line": "{\"method\":\"initialize\"}"}"#,
        "\n",
        r#"{"seq": 2, "ms": 0, "dir": "in", "line": "{\"method\":\"initialized\"}"}"#,
        "\n",
        r#"{"seq": 3, "ms": 0, "dir": "in", "line": "{\"method\":\"thread/resume\"}"}"#,
        "\n",
        r#"{"seq": 4, "ms": 10, "dir": "out", "line": "{\"id\":1,\"result\":{}}"}"#,
        "\n",
        r#"{"seq": 5, "ms": 20, "dir": "out", "line": "{\"id\":2,\"error\":{\"code\":-32600,\"message\":\"no rollout found\"}}"}"#,
        "\n",
    );
    let folder = tempfile::tempdir().unwrap();
    let canonical = folder.path().canonicalize().unwrap();
    let (workspace, cx) = window(cx);
    live_agents(folder.path(), cx);
    cx.update(|_, cx| {
        cx.set_global(crate::live::TestPrograms(Box::new(|| {
            Box::new(agent_provider::ReplayProvider {
                recordings: vec![agent_provider::Recording::fixture(REFUSES).unwrap()],
                afterwards: None,
                clock: std::sync::Arc::new(agent_provider::SystemClock),
                max_pause: std::time::Duration::ZERO,
                matching: agent_provider::Matching::Branching,
            })
        })));
    });
    let id = cx.update(|_, cx| {
        let now = studio_ui::motion::now(cx);
        let mut saved = crate::seeds::demo_sessions(now, sessions::now_ms())
            .into_iter()
            .next()
            .unwrap();
        saved.id = crate::live::new_id();
        saved.demo = false;
        saved.provider = agent_provider::ProviderId::Codex.info().program.to_owned();
        saved.model_id = None;
        saved.provider_conversation = Some(sessions::KeptConversation {
            provider: "codex".to_owned(),
            id: "th_kept".to_owned(),
            folder: canonical.clone(),
        });
        let id = saved.id.clone();
        store(cx).unwrap().update(cx, |store, cx| {
            store.put(saved);
            cx.notify();
        });
        id
    });
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session(&id, window, cx)
    });
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| live.say("Go on".to_owned(), None, cx));
    assert_eq!(
        live.read_with(cx, |live, _| live.launched().unwrap().resume.clone()),
        Some("th_kept".to_owned())
    );
    let said =
        |live: &gpui::Entity<crate::live::LiveSession>, text: &str, cx: &mut VisualTestContext| {
            live.read_with(cx, |live, _| {
                live.conversation.entries.iter().position(|entry| {
                    matches!(
                        &entry.kind,
                        crate::conversation::EntryKind::Notice { text: said, .. } if said == text
                    )
                })
            })
        };
    until(cx, |cx| said(&live, crate::live::NOT_RESUMED, cx).is_some());
    assert_eq!(
        said(&live, crate::live::FRESH, cx),
        None,
        "nothing was sent fresh"
    );
    assert_eq!(
        live.read_with(cx, |live, _| live.provider_session.clone()),
        None
    );
    live.read_with(cx, |live, _| {
        let entries = &live.conversation.entries;
        let asked = entries
            .iter()
            .rposition(|entry| matches!(entry.kind, crate::conversation::EntryKind::User { .. }))
            .unwrap();
        assert!(
            !entries[asked..].iter().any(|entry| matches!(
                entry.kind,
                crate::conversation::EntryKind::Reply(_) | crate::conversation::EntryKind::Trace(_)
            )),
            "the agent answered nothing: {:#?}",
            &entries[asked..]
        );
    });

    until(cx, |cx| live.read_with(cx, |live, _| !live.busy()));
    live.update(cx, |live, cx| live.say("Go on".to_owned(), None, cx));
    live.read_with(cx, |live, _| {
        let entries = &live.conversation.entries;
        assert!(matches!(
            &entries[entries.len() - 2].kind,
            crate::conversation::EntryKind::Notice { text, .. } if text == crate::live::FRESH
        ));
        assert_eq!(live.launched().unwrap().resume, None);
    });
}

/// Whether `live`'s conversation says `text`.
fn says(live: &Entity<crate::live::LiveSession>, text: &str, cx: &mut VisualTestContext) -> bool {
    live.read_with(cx, |live, _| {
        live.conversation.entries.iter().any(|entry| {
            matches!(
                &entry.kind,
                crate::conversation::EntryKind::Notice { text: said, .. } if said == text
            )
        })
    })
}

/// The evaluation of Diri (2026-12-16): two programs resuming one provider conversation append
/// to one transcript and corrupt it, and Studio's own registry keeps that from happening only
/// within one Studio. A conversation another Studio runs is not resumed: the message is not
/// sent, the conversation says why and is kept, and it resumes once the other lets it go. The
/// lock then moves with the conversation the program names.
#[gpui::test]
fn a_conversation_open_in_another_studio_is_not_resumed(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let canonical = folder.path().canonicalize().unwrap();
    let (workspace, cx) = window(cx);
    live_agents(folder.path(), cx);
    let id = cx.update(|_, cx| {
        let now = studio_ui::motion::now(cx);
        let mut saved = crate::seeds::demo_sessions(now, sessions::now_ms())
            .into_iter()
            .next()
            .unwrap();
        saved.id = crate::live::new_id();
        saved.demo = false;
        saved.provider_conversation = Some(sessions::KeptConversation {
            provider: "claude".to_owned(),
            id: "s_shared".to_owned(),
            folder: canonical.clone(),
        });
        let id = saved.id.clone();
        store(cx).unwrap().update(cx, |store, cx| {
            store.put(saved);
            cx.notify();
        });
        id
    });
    let other = another_studio(cx);
    let claude = agent_provider::ProviderId::ClaudeCode;
    let held = other.hold(claude, "s_shared").unwrap();
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session(&id, window, cx)
    });
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| live.say("Go on".to_owned(), None, cx));
    let refused = format!("Not sent: {}", crate::conversation_lock::HELD_ELSEWHERE);
    assert!(says(&live, &refused, cx));
    assert!(!says(&live, crate::live::FRESH, cx), "no fresh context");
    live.read_with(cx, |live, _| {
        assert!(live.launched().is_none(), "no program was started");
        assert_eq!(
            live.provider_session.as_ref().map(|kept| kept.id.as_str()),
            Some("s_shared"),
            "kept, to resume once it is free"
        );
    });

    // The other Studio lets it go: the next message resumes it.
    drop(held);
    live.update(cx, |live, cx| live.say("Go on".to_owned(), None, cx));
    assert_eq!(
        live.read_with(cx, |live, _| live.launched().unwrap().resume.clone()),
        Some("s_shared".to_owned())
    );
    assert_eq!(
        other.hold(claude, "s_shared").unwrap_err(),
        crate::conversation_lock::HELD_ELSEWHERE,
        "held while it runs"
    );
    // The stand-in names another conversation: that is the one held now.
    until(cx, |cx| says(&live, crate::live::FRESH, cx));
    assert_eq!(
        other.hold(claude, "demo-session").unwrap_err(),
        crate::conversation_lock::HELD_ELSEWHERE
    );
    other.hold(claude, "s_shared").unwrap();
}

/// A fresh conversation is held from the moment its program names it, and let go when its
/// generation ends; one another Studio runs ends the generation, said.
#[gpui::test]
fn a_fresh_conversation_is_held_while_its_generation_runs(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (_workspace, cx) = window(cx);
    live_agents(folder.path(), cx);
    let other = another_studio(cx);
    let claude = agent_provider::ProviderId::ClaudeCode;
    let store = cx.update(|_, cx| store(cx).unwrap());
    let start = |cx: &mut VisualTestContext| {
        let live = cx.update(|_, cx| crate::live::fresh(&store, claude, None, None, false, cx));
        live.update(cx, |live, cx| {
            live.attach();
            live.say(agent_provider::DEMO_PROMPT.to_owned(), None, cx);
        });
        live
    };
    let named = |live: &Entity<crate::live::LiveSession>, cx: &mut VisualTestContext| {
        live.read_with(cx, |live, _| live.provider_session.is_some())
    };

    let live = start(cx);
    until(cx, |cx| named(&live, cx));
    assert_eq!(
        other.hold(claude, "demo-session").unwrap_err(),
        crate::conversation_lock::HELD_ELSEWHERE
    );
    // Its generation ends (local agents turned off): the lock is let go once it is reaped.
    cx.update(|_, cx| studio_settings::update(cx, |settings| settings.agents.live = false));
    until(cx, |cx| {
        live.read_with(cx, |live, _| live.launched().is_none())
    });
    let held = other.hold(claude, "demo-session").unwrap();
    cx.update(|_, cx| studio_settings::update(cx, |settings| settings.agents.live = true));

    // Another Studio runs the conversation the program names: the generation ends, said.
    let second = start(cx);
    until(cx, |cx| {
        says(&second, crate::conversation_lock::HELD_ELSEWHERE, cx)
    });
    until(cx, |cx| {
        second.read_with(cx, |live, _| live.launched().is_none())
    });
    drop((held, live));
}

/// Round 2, finding 6: a message accepted by the session made the conversation "running" only
/// when its first event was taken, a moment later. In that moment the last view could let the
/// session go, and a model change could drop its program. Accepted work holds the session from
/// the same update that accepted it.
#[gpui::test]
fn accepted_work_holds_its_session_from_the_same_update(cx: &mut TestAppContext) {
    let (_workspace, cx) = window(cx);
    let store = cx.update(|_, cx| store(cx).unwrap());
    let live = cx.update(|_, cx| {
        crate::live::fresh(
            &store,
            agent_provider::ProviderId::ClaudeCode,
            None,
            None,
            true,
            cx,
        )
    });
    let id = live.read_with(cx, |live, _| live.id.clone());
    live.update(cx, |live, cx| {
        live.attach();
        live.say("Hi".to_owned(), None, cx);
        // In the same update: another model, and the last view goes.
        live.choose(
            agent_provider::ProviderId::ClaudeCode,
            Some("opus".to_owned()),
            cx,
        );
        live.detach(cx);
    });
    assert_eq!(
        live.read_with(cx, |live, _| live.model.clone()),
        None,
        "the model did not change under accepted work"
    );
    drop(live);
    cx.run_until_parked();
    assert!(
        cx.update(|_, cx| crate::live::running(&id, cx)).is_some(),
        "the session went while its message was accepted"
    );
}

/// Second review of PR #232, finding 16: each keep of a session serialized it whole on the main
/// thread to bound and measure it, on every message, answer and turn's end. A keep is made
/// ready on the background executor and put on the main thread; of keeps begun in a row, only
/// the newest is put.
#[gpui::test]
fn keeps_in_a_row_put_the_newest_once(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let id = live.read_with(cx, |live, _| live.id.clone());
    let puts = |cx: &mut VisualTestContext| cx.update(|_, cx| store(cx).unwrap().read(cx).puts);
    let before = puts(cx);
    let composer = cx.update(|_, cx| panel.read(cx).composer.clone());
    for draft in ["one", " two", " three"] {
        composer.update_in(cx, |editor, window, cx| editor.insert(draft, window, cx));
        live.update(cx, |live, cx| {
            live.persist(cx);
        });
    }
    cx.run_until_parked();
    assert_eq!(puts(cx) - before, 1, "three keeps in a row are put once");
    let kept = cx.update(|_, cx| store(cx).unwrap().read(cx).get(&id).cloned());
    assert_eq!(kept.unwrap().draft, "one two three");
}

/// Second review of PR #232, finding 16: draw counts said which parts drew, not what work a
/// draw did. A folded trace built every step, item and output line it hides before checking
/// whether it was open. Counted as built: a folded trace builds none of its insides; opened,
/// it does; folded again (the fold played out), it builds none again; a keystroke builds no
/// transcript row; and a streamed word rebuilds at most the rows on screen, never the history.
#[gpui::test]
fn the_transcript_builds_only_what_is_shown(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-coding", window, cx)
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    cx.run_until_parked();
    let built = |cx: &mut VisualTestContext| panel.read_with(cx, |panel, _| panel.built.get());
    let (_, folded) = built(cx);
    assert_eq!(folded, 0, "a folded trace builds nothing of what it hides");

    let trace = panel.read_with(cx, |panel, cx| {
        panel
            .session()
            .read(cx)
            .conversation
            .entries
            .iter()
            .position(|entry| matches!(entry.kind, crate::conversation::EntryKind::Trace(_)))
            .expect("the seeded session has a trace")
    });
    let fold = crate::conversation::Fold::Trace(trace);
    panel.update(cx, |panel, cx| panel.toggle(fold, cx));
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (_, opened) = built(cx);
    assert!(opened > 0, "an open trace builds its steps");

    panel.update(cx, |panel, cx| panel.toggle(fold, cx));
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    let (_, closing) = built(cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(
        built(cx).1,
        closing,
        "folded again, it builds nothing again"
    );

    let focus = panel.read_with(cx, |view, cx| view.composer_focus(cx));
    cx.update(|window, cx| window.focus(&focus, cx));
    // The first key after mouse input draws the whole window once (`docs/drawing.md`).
    cx.simulate_input("W");
    cx.run_until_parked();
    let (rows, _) = built(cx);
    cx.simulate_input("hy do the cards flicker?");
    cx.run_until_parked();
    assert_eq!(built(cx).0, rows, "typing builds no transcript row");

    let live = panel.read_with(cx, |view, _| view.session().clone());
    let turn = 100 + live.read_with(cx, |live, _| live.conversation.entries.len() as u64);
    reply_turn(&live, turn, "The cards", (true, false), cx);
    cx.run_until_parked();
    let (before, _) = built(cx);
    reply_turn(&live, turn, " are measured", (false, false), cx);
    cx.run_until_parked();
    let shown = live.read_with(cx, |live, _| live.conversation.entries.len());
    let per_word = built(cx).0 - before;
    assert!(per_word > 0, "the reply is drawn");
    // GPUI's list builds every row on screen when its part draws; each draw of a word is
    // bounded by the rows on screen, here every row, at most three draws of each.
    assert!(
        per_word <= 3 * shown,
        "{per_word} rows built for {shown} rows"
    );
}

/// Third review of PR #232, design direction 8: a streamed word rebuilds the rows GPUI's list
/// lays out, those on screen and in its overdraw, never the history. With 100 turns before it
/// or 200, a word builds the same rows, and far fewer than the conversation holds.
#[gpui::test]
fn a_streamed_word_builds_the_same_rows_however_long_the_conversation(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    cx.run_until_parked();
    let live = panel.read_with(cx, |view, _| view.session().clone());
    let mut turn = 0;
    let mut grow_to = |turns: u64, cx: &mut VisualTestContext| {
        while turn < turns {
            turn += 1;
            reply_turn(
                &live,
                turn,
                "The cards are measured once.",
                (true, true),
                cx,
            );
        }
        // Every row has appeared and rests, so a word's frame draws no animation.
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
        turn += 1;
        reply_turn(&live, turn, "The cards", (true, false), cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
        let before = panel.read_with(cx, |panel, _| panel.built.get().0);
        reply_turn(&live, turn, " are measured", (false, false), cx);
        cx.run_until_parked();
        let per_word = panel.read_with(cx, |panel, _| panel.built.get().0) - before;
        reply_turn(&live, turn, ".", (false, true), cx);
        let entries = live.read_with(cx, |live, _| live.conversation.entries.len());
        (per_word, entries)
    };
    let (short, entries) = grow_to(100, cx);
    let (long, more) = grow_to(200, cx);
    assert!(short > 0, "the reply is drawn");
    assert_eq!(
        more - entries,
        300,
        "a hundred turns more, of three entries each"
    );
    assert_eq!(
        long, short,
        "a word built {short} rows after {entries} entries and {long} after {more}"
    );
    assert!(
        long * 10 < more,
        "a word built {long} rows of a conversation of {more}"
    );
}

/// Found by the signed-in acceptance run: after New conversation by its key, what the person
/// typed went nowhere, because the keyboard stayed with the composer the view had replaced. A
/// view that had the keyboard keeps it, in the new session's composer.
#[gpui::test]
fn a_new_conversation_keeps_the_keyboard_in_the_composer(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        window.focus(&panel.composer.focus_handle(cx), cx)
    });
    cx.run_until_parked();
    let first = cx.update(|_, cx| panel.read(cx).session().entity_id());
    panel.update_in(cx, |panel, window, cx| panel.new_session(window, cx));
    cx.run_until_parked();
    assert_ne!(
        cx.update(|_, cx| panel.read(cx).session().entity_id()),
        first
    );
    assert!(cx.update(|window, cx| {
        panel
            .read(cx)
            .composer
            .focus_handle(cx)
            .contains_focused(window, cx)
    }));
}

/// A program that fails a message at once, as Claude Code does signed out.
const FAILS_AT_ONCE: &str = concat!(
    r#"{"recording":1,"program":"claude","origin":"authored","note":"a message failed before any event is taken: read (echoed) and failed, as Claude Code 2.1.328 does when not signed in"}"#,
    "\n",
    r#"{"seq":1,"ms":0,"dir":"in","line":"{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Hi\"}]}}"}"#,
    "\n",
    r#"{"seq":2,"ms":0,"dir":"out","line":"{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Hi\"}]},\"isReplay\":true}"}"#,
    "\n",
    r#"{"seq":3,"ms":0,"dir":"out","line":"{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":true,\"result\":\"Not logged in\"}"}"#,
    "\n",
);

/// Live sessions run `fixture` strictly, as their program; what each replay found, in the
/// order they started.
fn programs_play(fixture: &'static str, cx: &mut VisualTestContext) -> Verdicts {
    let verdicts = Verdicts::default();
    let found = verdicts.clone();
    cx.update(|_, cx| {
        cx.set_global(crate::live::TestPrograms(Box::new(move || {
            Box::new(Judged(
                agent_provider::ReplayProvider {
                    recordings: vec![agent_provider::Recording::fixture(fixture).unwrap()],
                    afterwards: None,
                    clock: std::sync::Arc::new(agent_provider::SystemClock),
                    max_pause: std::time::Duration::ZERO,
                    matching: agent_provider::Matching::Strict,
                },
                found.clone(),
            ))
        })));
    });
    verdicts
}

type Verdicts = std::sync::Arc<std::sync::Mutex<Vec<agent_provider::Verdict>>>;

/// A strict replay whose verdicts are kept.
struct Judged(agent_provider::ReplayProvider, Verdicts);

impl agent_provider::Provider for Judged {
    fn id(&self) -> agent_provider::ProviderId {
        agent_provider::Provider::id(&self.0)
    }

    fn start(
        &self,
        config: agent_provider::SessionConfig,
    ) -> Result<agent_provider::Session, agent_provider::StartError> {
        let (session, verdict) = self.0.play(config)?;
        self.1.lock().unwrap().push(verdict);
        Ok(session)
    }
}

/// Third review of PR #232, finding 7: a turn the program fails before Studio takes any of its
/// events was neither running in the conversation nor work in the session, so switching away
/// let the session go with its events, and the failure was never shown or kept. The work the
/// session accepted holds it until its end is applied.
#[gpui::test]
fn a_turn_that_fails_before_its_first_event_is_still_shown_after_a_switch(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let dir = tempfile::tempdir().unwrap();
    live_agents(dir.path(), cx);
    programs_play(FAILS_AT_ONCE, cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let id = live.read_with(cx, |live, _| live.id.clone());
    live.update(cx, |live, cx| live.say("Hi".to_owned(), None, cx));
    // The program fails the message at once, on its own threads; Studio takes nothing yet.
    std::thread::sleep(std::time::Duration::from_millis(300));
    drop(live);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-coding", window, cx)
    });
    until(cx, |cx| {
        cx.update(|_, cx| {
            store(cx).unwrap().read(cx).get(&id).is_some_and(|kept| {
                kept.entries.iter().any(|entry| {
                    matches!(
                        &**entry,
                        sessions::SavedEntry::Notice { text, .. } if text.contains("Not logged in")
                    )
                })
            })
        })
    });
    until(cx, |cx| {
        cx.update(|_, cx| crate::live::running(&id, cx)).is_none()
    });
}

/// Third review of PR #232, finding 2, with a real pointer: the person presses Allow on A in
/// one view; A is settled elsewhere and B takes its place, at the same point, before the button
/// is released. A release is a click only on the control that was pressed, and B's Allow was not:
/// B still waits. Each motion setting is tried, since motion moves the card.
#[gpui::test]
fn a_press_on_a_card_that_went_never_decides_its_replacement(cx: &mut TestAppContext) {
    press_then_replace(cx, true);
}

#[gpui::test]
fn a_press_on_a_moving_card_that_went_never_decides_its_replacement(cx: &mut TestAppContext) {
    press_then_replace(cx, false);
}

fn press_then_replace(cx: &mut TestAppContext, reduce: bool) {
    {
        let (workspace, cx) = window(cx);
        cx.update(|_, cx| cx.set_reduce_motion(reduce));
        seed(cx);
        let panel = panel(&workspace, cx);
        panel.update_in(cx, |panel, window, cx| {
            panel.switch_session("demo-review", window, cx)
        });
        // A second view of the same session, in a tab; the dock shows the first.
        let _tab = open_tab(&workspace, "demo-review", cx);
        workspace.update_in(cx, |workspace, _, cx| {
            workspace.activate_panel(crate::PANEL_ID, cx)
        });
        let live = cx.update(|_, cx| panel.read(cx).session().clone());
        asks(&live, &["a", "b"], cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let allow = cx
            .debug_bounds("agent-allow")
            .expect("the dock draws A's Allow");
        cx.simulate_mouse_down(
            allow.center(),
            gpui::MouseButton::Left,
            gpui::Modifiers::none(),
        );
        let a = live.read_with(cx, |live, _| live.conversation.approvals[0].0.id.clone());
        live.update_in(cx, |live, _, cx| {
            let now = studio_ui::motion::now(cx);
            live.conversation
                .apply(agent_provider::AgentEvent::Resolved { id: a.clone() }, now);
            live.after_change(cx);
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert_eq!(
            cx.debug_bounds("agent-allow").map(|bounds| bounds.center()),
            Some(allow.center()),
            "B's Allow is where A's was"
        );
        cx.simulate_mouse_up(
            allow.center(),
            gpui::MouseButton::Left,
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(
            waiting(&live, cx),
            ["b"],
            "a release over B decided nothing (reduce motion: {reduce})"
        );
    }
}

/// Third review of PR #232, finding 7: a session kept with no view while its agent worked is
/// among the live sessions and the kept ones, and quitting walked both, telling it twice that
/// its turn was cut off. Every session is taken once, and kept before its program is ended.
#[gpui::test]
fn a_kept_running_session_is_told_once_at_quit(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-coding", window, cx)
    });
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update_in(cx, |live, _, cx| {
        let now = studio_ui::motion::now(cx);
        live.conversation
            .push_user("Run the long build".to_owned(), now);
        live.conversation.apply(
            agent_provider::AgentEvent::TurnAccepted {
                turn: agent_provider::TurnId(u64::MAX - 1),
            },
            now,
        );
        live.after_change(cx);
    });
    // No view shows it now; it is kept because its agent works.
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-review", window, cx)
    });
    drop(live);
    cx.run_until_parked();
    assert!(
        cx.update(|_, cx| crate::live::running("demo-coding", cx))
            .is_some()
    );
    cx.cx.update(|cx| cx.shutdown());
    let saved = cx
        .cx
        .update(|cx| store(cx).unwrap().read(cx).get("demo-coding").cloned())
        .unwrap();
    let told = saved
        .entries
        .iter()
        .filter(|entry| {
            matches!(
                &***entry,
                sessions::SavedEntry::Notice { text, .. } if text == crate::live::QUIT_NOTICE
            )
        })
        .count();
    assert_eq!(told, 1);
}

/// Spec 056, the journal, through a running session on disk: the message the person sends is
/// in its session's file before the agent is given it; while the agent works, what it does is
/// appended to the session's journal in steps; and when Studio is killed mid-turn (no quit,
/// only what is on disk), the session read again holds the message and the work, says the
/// turn did not finish, and is no longer working.
#[gpui::test]
fn a_session_read_after_studio_was_killed_mid_turn_keeps_its_work_and_says_so(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_owned();
    cx.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::load(path.clone()), cx);
    });
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.play_demo(&studio_actions::agent_chat::PlayDemo, window, cx)
    });
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let id = live.read_with(cx, |live, _| live.id.clone());
    // Written ahead: until its save lands the agent has nothing, and the session is busy.
    live.read_with(cx, |live, _| {
        assert!(live.busy(), "the message holds the session");
        assert!(
            live.conversation.turn.is_none(),
            "no agent was given it yet"
        );
    });
    until(cx, |cx| {
        cx.update(|_, cx| !live.read(cx).conversation.approvals.is_empty())
    });
    // The agent waits on the person, mid-turn. Its work so far is in the journal.
    let journal = crate::history::journal_path(&path, &id);
    until(cx, |_| {
        std::fs::read(&journal).is_ok_and(|bytes| {
            crate::journal::records(&bytes)
                .iter()
                .any(|record| record.head.working && !record.ops.is_empty())
        })
    });
    let shown = live.read_with(cx, |live, _| live.conversation.entries.len());
    studio_settings::writes_done();

    // Killed: nothing more is written. A Studio started again reads what is on disk.
    let mut again = SessionStore::load(path.clone());
    let read = read_now(&mut again, &id).expect("the session is kept");
    assert!(matches!(
        &*read.entries[0],
        sessions::SavedEntry::User { text, .. } if text == agent_provider::DEMO_PROMPT
    ));
    assert!(
        read.entries
            .iter()
            .any(|entry| matches!(&**entry, sessions::SavedEntry::Trace { steps, .. } if !steps.is_empty())),
        "the work the agent did is kept"
    );
    assert_eq!(
        read.entries.len(),
        shown + 1,
        "every entry shown, and the notice"
    );
    assert!(matches!(
        read.entries.last().map(|entry| &**entry),
        Some(sessions::SavedEntry::Notice { text, error: false })
            if text == crate::journal::CRASH_NOTICE
    ));
    assert!(!read.working);
    // Written back with its journal folded in: read once more, it says so once.
    studio_settings::writes_done();
    let mut third = SessionStore::load(path);
    let read = read_now(&mut third, &id).unwrap();
    let told = read
        .entries
        .iter()
        .filter(|entry| {
            matches!(&***entry, sessions::SavedEntry::Notice { text, .. } if text == crate::journal::CRASH_NOTICE)
        })
        .count();
    assert_eq!(told, 1);
}

/// The journal holds a live agent's turn as it holds the demo's: the message is on disk before
/// the program is given it, the program's own conversation is kept as soon as it names it, and
/// when Studio is killed mid-turn the session read again says so, sends nothing again, and is
/// still the live agent's, its conversation resumable where it ran.
#[gpui::test]
fn a_live_session_read_after_studio_was_killed_mid_turn_resumes_its_agent(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let path = dir.path().to_owned();
    cx.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::load(path.clone()), cx);
    });
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    live_agents(folder.path(), cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let id = live.read_with(cx, |live, _| live.id.clone());
    live.update(cx, |live, cx| live.say("Hello".to_owned(), None, cx));
    // Written ahead: until its save lands no program has it.
    live.read_with(cx, |live, _| {
        assert!(live.busy(), "the message holds the session");
        assert!(live.launched().is_none(), "no program was given it yet");
    });
    until(cx, |cx| {
        live.read_with(cx, |live, _| !live.conversation.approvals.is_empty())
    });
    let journal = crate::history::journal_path(&path, &id);
    until(cx, |_| {
        std::fs::read(&journal).is_ok_and(|bytes| {
            crate::journal::records(&bytes).iter().any(|record| {
                record.head.working
                    && record.head.provider_conversation.is_some()
                    && !record.ops.is_empty()
            })
        })
    });
    studio_settings::writes_done();

    // Killed: a Studio started again reads what is on disk.
    let mut again = SessionStore::load(path);
    let read = read_now(&mut again, &id).expect("the session is kept");
    let said = read
        .entries
        .iter()
        .filter(|entry| matches!(&***entry, sessions::SavedEntry::User { .. }))
        .count();
    assert_eq!(said, 1, "the message once, and nothing sent again");
    assert!(matches!(
        read.entries.last().map(|entry| &**entry),
        Some(sessions::SavedEntry::Notice { text, error: false })
            if text == crate::journal::CRASH_NOTICE
    ));
    assert!(!read.working);
    assert!(!read.demo, "still the live agent's");
    assert_eq!(read.provider_id(), agent_provider::ProviderId::ClaudeCode);
    let conversation = read
        .provider_conversation
        .expect("its conversation, to resume");
    assert_eq!(conversation.provider, "claude", "whose it is");
    assert_eq!(
        conversation.folder,
        folder.path().canonicalize().unwrap(),
        "where it ran"
    );
}

/// The open item of round 3: each change to a running session built a snapshot of the whole
/// conversation, and compared it, on the main thread. A change now takes the kept form of the
/// entries it changed alone, and shares the rest with the store.
#[gpui::test]
fn keeping_a_change_takes_the_changed_entries_alone(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| {
        let now = studio_ui::motion::now(cx);
        for n in 0..300 {
            live.conversation.push_user(format!("message {n}"), now);
        }
        live.after_change(cx);
        live.persist(cx);
    });
    cx.run_until_parked();
    let snapshotted = || sessions::SNAPSHOTTED.with(std::cell::Cell::get);
    let before = snapshotted();
    live.update(cx, |live, cx| {
        let now = studio_ui::motion::now(cx);
        live.conversation.push_user("one more".to_owned(), now);
        live.after_change(cx);
        assert!(live.persist(cx).is_some(), "kept");
        // Looked at again, with nothing changed: nothing is taken, and nothing kept.
        assert!(live.persist(cx).is_none());
    });
    assert_eq!(snapshotted() - before, 1, "the one entry that changed");
    cx.run_until_parked();
    let id = live.read_with(cx, |live, _| live.id.clone());
    let kept = cx.update(|_, cx| store(cx).unwrap().read(cx).get(&id).cloned().unwrap());
    assert_eq!(kept.entries.len(), 301);
}

/// Right-clicks session `id`'s row in the Sessions panel; the labels of its menu's Delete entry
/// that are drawn.
fn delete_entry_of(id: &str, cx: &mut VisualTestContext) -> (bool, bool) {
    let row = cx
        .debug_bounds(Box::leak(format!("agent-session-{id}").into_boxed_str()))
        .expect("the row is drawn");
    cx.simulate_mouse_down(
        row.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        row.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::none(),
    );
    cx.run_until_parked();
    let offered = cx.debug_bounds("MENU_ITEM-Delete…").is_some();
    let refused = cx
        .debug_bounds("MENU_ITEM-Delete (close it first)")
        .is_some();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    (offered, refused)
}

/// Fourth review of #235, finding 11: opening and closing a session changes whether it may be
/// deleted, and drew no row, so a row's menu offered what its last draw knew: Delete off after
/// the session's last tab closed. The menu reads it as it opens.
#[gpui::test]
fn a_rows_menu_offers_delete_as_the_session_is_now(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.activate_panel(crate::SESSIONS_PANEL_ID, cx)
    });
    let tab = open_tab(&workspace, "demo-review", cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(
        delete_entry_of("demo-review", cx),
        (false, true),
        "open in a tab, it is not deleted"
    );

    let index = workspace.read_with(cx, |workspace, _| {
        workspace
            .items()
            .iter()
            .position(|item| item.item_id() == tab.entity_id())
            .unwrap()
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.close_item(index, window, cx)
    });
    drop(tab);
    // The frame drawn last holds the tab's view until the next is drawn: one drawn for the
    // workspace alone, which draws no cached panel again, as a window refresh would.
    workspace.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(
        cx.update(|_, cx| crate::live::running("demo-review", cx))
            .is_none(),
        "nothing shows it now"
    );
    assert_eq!(
        delete_entry_of("demo-review", cx),
        (true, false),
        "closed, it may be deleted"
    );
}

/// Fourth review of #235, finding 3: a save that failed on the write thread changed what the
/// store says without telling its entity, so the Sessions panel, drawn cached, went on saying
/// nothing (or an old failure after a retry landed). The outcome reaches the main thread, and
/// the store is notified when what failed changes, and only then.
#[gpui::test]
fn a_failed_save_and_its_retry_are_told_to_the_sessions_panel(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sessions");
    let history = SessionStore::load(dir.clone());
    cx.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        editor::init(cx);
        crate::init_with_store(history, cx);
    });
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.activate_panel(crate::SESSIONS_PANEL_ID, cx)
    });
    cx.run_until_parked();
    let store = cx.update(|_, cx| store(cx).unwrap());
    let told = std::rc::Rc::new(std::cell::Cell::new(0));
    let _told = cx.update(|_, cx| {
        let told = told.clone();
        cx.observe(&store, move |_, _| told.set(told.get() + 1))
    });
    let session = |text: &str, at: u64| sessions::SavedSession {
        title: text.into(),
        created_ms: at,
        updated_ms: at,
        entries: vec![std::sync::Arc::new(sessions::SavedEntry::User {
            text: text.into(),
            shared: None,
        })],
        ..sessions::SavedSession::empty("a")
    };
    // Put and applied without a notification of its own, so any that follows is the write's.
    std::fs::write(&dir, b"not a folder").unwrap();
    store.update(cx, |store, _| store.put(session("first", 1)));
    studio_settings::writes_done();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(told.get(), 1, "the failure is told");
    assert!(
        cx.debug_bounds("agent-sessions-problem").is_some(),
        "and drawn in the Sessions panel"
    );

    // The same failure again changes nothing that is drawn.
    store.update(cx, |store, _| store.put(session("again", 2)));
    studio_settings::writes_done();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(told.get(), 1, "an unchanged failure is not told again");

    std::fs::remove_file(&dir).unwrap();
    store.update(cx, |store, _| store.put(session("landed", 3)));
    studio_settings::writes_done();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(told.get(), 2, "the retry that landed is told");
    assert!(cx.debug_bounds("agent-sessions-problem").is_none());
}

/// Puts question `request` before `live`'s person, as its agent would ask it.
fn ask(live: &Entity<crate::live::LiveSession>, request: &str, cx: &mut VisualTestContext) {
    live.update_in(cx, |live, _, cx| {
        let now = studio_ui::motion::now(cx);
        live.conversation.apply(
            agent_provider::AgentEvent::QuestionAsked(crate::conversation::asked(
                request,
                &["Yes", "No"],
            )),
            now,
        );
        live.after_change(cx);
    });
    cx.run_until_parked();
}

/// Fourth review of #235, finding 7: a question drawn while the keyboard was elsewhere does not
/// take it, and showing the view then gave the keyboard to the composer the question covers,
/// so its number keys typed into a hidden composer. Showing the dock, bringing a tab forward
/// and moving the dock to a session that asks all give the keyboard to the question.
#[gpui::test]
fn showing_a_view_whose_question_waits_gives_the_question_the_keyboard(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.activate_panel(crate::PANEL_ID, cx)
    });
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    // The keyboard is in the window, not in the panel, as the question is drawn.
    workspace.update_in(cx, |workspace, window, cx| {
        window.focus(&workspace.focus_handle(cx), cx)
    });
    ask(&live, "first", cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let question = panel.read_with(cx, |panel, _| panel.question_focus.clone());
    assert!(!cx.update(|window, _| question.is_focused(window)));

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    cx.run_until_parked();
    assert!(
        cx.update(|window, _| question.is_focused(window)),
        "the dock shown gives its question the keyboard"
    );

    // A tab of a session whose question waits, brought to the front.
    let id = live.read_with(cx, |live, _| live.id.clone());
    let tab = open_tab(&workspace, &id, cx);
    let in_tab = tab.read_with(cx, |tab, cx| tab.chat().read(cx).question_focus.clone());
    assert!(
        cx.update(|window, _| in_tab.is_focused(window)),
        "the tab brought forward gives its question the keyboard"
    );
    drop(tab);

    // The dock, with the keyboard in its composer, moved to a running session that asks.
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-review", window, cx)
    });
    let focus = panel.read_with(cx, |panel, cx| panel.composer_focus(cx));
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.run_until_parked();
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session(&id, window, cx)
    });
    cx.run_until_parked();
    assert!(
        cx.update(|window, _| question.is_focused(window)),
        "the dock moved to a session that asks gives its question the keyboard"
    );
}

/// One frame as the app draws it while something moves: a frame's time passes, the frames
/// asked for are delivered, and the window draws what they marked. How many were asked for.
fn frame(cx: &mut VisualTestContext) -> usize {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(16));
    let asked = cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    asked
}

/// Frames until none is asked for; how many it took.
fn frames_until_rest(cx: &mut VisualTestContext) -> usize {
    let mut frames = 0;
    while frame(cx) > 0 {
        frames += 1;
        assert!(frames < 600, "the panel never comes to rest");
    }
    frames
}

/// Fourth review of #235, finding 1: a part asked whether anything in it moved before drawing
/// what starts to move. A question asked while the keyboard is elsewhere starts its card's
/// fade as the card is drawn: its first frame drew it at nothing, asked for no next, and the
/// cached part stayed so, the demo waiting behind a card no one could see. The same for a tile
/// that starts to turn as its row is built. Each asks for frames until it has come to rest.
#[gpui::test]
fn what_starts_to_move_as_it_is_drawn_asks_for_its_frames(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    seed(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.switch_session("demo-review", window, cx)
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.activate_panel(crate::PANEL_ID, cx);
        window.focus(&workspace.focus_handle(cx), cx);
    });
    cx.run_until_parked();
    frames_until_rest(cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());

    ask(&live, "fade", cx);
    let frames = frames_until_rest(cx);
    assert!(
        frames >= 5,
        "the card's fade asks for its frames ({frames} asked)"
    );
    let now = cx.update(|_, cx| studio_ui::motion::now(cx));
    panel.read_with(cx, |panel, _| {
        assert!(!panel.card_moving(now), "and comes to rest");
    });

    let trace = live.read_with(cx, |live, _| {
        live.conversation
            .entries
            .iter()
            .position(|entry| matches!(entry.kind, crate::conversation::EntryKind::Trace(_)))
            .expect("the session has a trace")
    });
    panel.update(cx, |panel, cx| {
        panel.hover_tile(crate::panel::TileKey::Trace(trace), true, cx)
    });
    cx.run_until_parked();
    let frames = frames_until_rest(cx);
    assert!(
        frames >= 5,
        "the tile's turn asks for its frames ({frames} asked)"
    );
}

/// Fourth review of #235, finding 10: a turn that ends folds its trace by itself, a glide set
/// whatever the motion setting, and with motion reduced no frame follows it: the first draw
/// after the turn found the trace still open and the cached transcript kept it so. With motion
/// reduced a fold is drawn where it is going, at once.
#[gpui::test]
fn with_motion_reduced_a_turn_that_ends_is_drawn_folded_at_once(cx: &mut TestAppContext) {
    use agent_provider::{AgentEvent, ItemId, ItemShape, Presentation, ToolKind, TurnId};
    let (workspace, cx) = window(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.activate_panel(crate::PANEL_ID, cx)
    });
    cx.run_until_parked();
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let (turn, tool) = (TurnId(1), ItemId(1));
    live.update(cx, |live, cx| {
        let now = studio_ui::motion::now(cx);
        live.conversation.push_user("Run it".to_owned(), now);
        for event in [
            AgentEvent::TurnAccepted { turn },
            AgentEvent::TurnStarted { turn },
            AgentEvent::ItemStarted {
                turn,
                item: tool,
                shape: ItemShape::tool(ToolKind::Command, Presentation::of(ToolKind::Command)),
            },
        ] {
            live.conversation.apply(event, now);
        }
        live.after_change(cx);
    });
    cx.run_until_parked();
    let built = |cx: &mut VisualTestContext| panel.read_with(cx, |panel, _| panel.built.get().1);
    let running = built(cx);
    assert!(running > 0, "a running trace is open and builds its steps");
    let rows_running = panel.read_with(cx, |panel, _| panel.built.get().0);

    live.update(cx, |live, cx| {
        let now = studio_ui::motion::now(cx);
        live.conversation.apply(
            AgentEvent::TurnEnded {
                turn,
                end: agent_provider::TurnEnd::Done,
            },
            now,
        );
        live.after_change(cx);
    });
    cx.run_until_parked();
    let rows = panel.read_with(cx, |panel, _| panel.built.get().0);
    assert!(rows > rows_running, "the turn's end draws the trace's row");
    assert_eq!(
        built(cx),
        running,
        "the first draw after the turn's end draws the trace folded: none of its steps is built"
    );
}

/// Fourth review of #235, finding 8: the demo's clock was moved with GPUI's about 60 times a
/// second for as long as its session lived, the demo waiting on the person or played out. It
/// is moved only while a pause of the demo waits on it: while the demo waits on an approval,
/// time passes and the clock is not moved; decided, the demo plays on to its end.
#[gpui::test]
fn the_demos_clock_is_moved_only_while_the_demo_pauses(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.play_demo(&studio_actions::agent_chat::PlayDemo, window, cx)
    });
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    until(cx, |cx| {
        cx.update(|_, cx| !live.read(cx).conversation.approvals.is_empty())
    });
    let clock = live.read_with(cx, |live, _| live.clock.clone().expect("the demo's clock"));
    assert!(clock.moves() > 0, "the demo's pauses moved it");
    // The demo plays out its lines before the approval, then waits on the person: a round of
    // the app's clock passes with nothing waiting on the demo's, and it is not moved. A pause
    // that has just ended may leave the clock's last timer to fire (it was set while the pause
    // still waited, and is shorter than a round): resting is a whole round with no pause waiting
    // at its start or end and no move in it.
    let mut last = (clock.moves(), clock.waited_on());
    until(cx, |_| {
        let now = (clock.moves(), clock.waited_on());
        let rested = now.0 == last.0 && !now.1 && !last.1;
        last = now;
        rested
    });
    let moves = clock.moves();
    for _ in 0..40 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(50));
        cx.run_until_parked();
    }
    assert_eq!(
        clock.moves(),
        moves,
        "two seconds waiting on the person moved the clock no times"
    );

    let approval = live.read_with(cx, |live, _| live.conversation.approvals[0].0.id.clone());
    live.update(cx, |live, cx| {
        live.decide(&approval, agent_provider::Decision::Allow, cx)
    });
    until(cx, |cx| {
        cx.update(|_, cx| live.read(cx).conversation.question.is_some())
    });
    assert!(
        clock.moves() > moves,
        "the demo plays on, its clock moved again"
    );
}

/// Asks `live`'s person to approve a command of `lines` lines, as its agent would.
fn asks_long(live: &Entity<crate::live::LiveSession>, lines: usize, cx: &mut VisualTestContext) {
    live.update_in(cx, |live, _, cx| {
        let now = studio_ui::motion::now(cx);
        let mut approval = crate::conversation::approval("long");
        approval.operation = agent_provider::Operation::Command {
            command: (0..lines)
                .map(|n| format!("echo line {n}"))
                .collect::<Vec<_>>()
                .join("\n"),
            cwd: "/work".to_owned(),
            may_move: false,
            environment: None,
        };
        live.conversation
            .apply(agent_provider::AgentEvent::ApprovalRequested(approval), now);
        live.after_change(cx);
    });
    cx.run_until_parked();
}

/// Draws the window until it rests, every part drawn again: as many frames as it asks for.
fn settle(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    frames_until_rest(cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

/// The agent panel in a short bottom dock, drawn and at rest: its window, its session, and
/// where the panel is drawn.
fn short_dock(
    cx: &mut TestAppContext,
) -> (
    &mut VisualTestContext,
    Entity<crate::live::LiveSession>,
    gpui::Bounds<gpui::Pixels>,
) {
    cx.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::in_memory(), cx);
        let mut settings = studio_settings::StudioSettings::get(cx).clone();
        settings.panels.insert(
            crate::PANEL_ID.to_owned(),
            studio_settings::PanelPlacement {
                dock: Some(studio_settings::DockSide::Bottom),
            },
        );
        cx.set_global(settings);
    });
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(420.)));
    let panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    settle(cx);
    let view = cx
        .debug_bounds("agent-chat-view")
        .expect("the panel is drawn");
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    (cx, live, view)
}

/// Fourth review of #235, finding 5: an approval's details were held to a fixed height and a
/// question's card had no bound, so in a short bottom dock the card's controls, or its
/// details, fell outside the dock. The part under the transcript takes its bound from the
/// panel's height: the approval's controls stay in the panel and its details scroll in what
/// is left; a question's card stays in the panel, its options scrolling between its title and
/// its Skip.
#[gpui::test]
fn in_a_short_dock_an_interactions_controls_stay_in_view(cx: &mut TestAppContext) {
    let (cx, live, view) = short_dock(cx);

    asks_long(&live, 60, cx);
    settle(cx);
    assert!(
        cx.debug_bounds("request-card-details").is_none(),
        "the details are closed until opened"
    );
    cx.dispatch_action(studio_actions::agent_chat::ToggleApprovalDetails);
    settle(cx);
    let allow = cx.debug_bounds("agent-allow").expect("Allow is drawn");
    let body = cx
        .debug_bounds("request-card-details")
        .expect("the details are drawn");
    assert!(
        view.contains(&allow.origin) && view.contains(&allow.bottom_right()),
        "Allow is in the panel: {allow:?} in {view:?}"
    );
    assert!(
        body.size.height > gpui::px(0.)
            && body.top() >= view.top()
            && body.bottom() <= view.bottom(),
        "the details, scrolling, are in the panel: {body:?} in {view:?}"
    );

    let approval = live.read_with(cx, |live, _| live.conversation.approvals[0].0.id.clone());
    live.update(cx, |live, cx| {
        live.decide(&approval, agent_provider::Decision::Allow, cx)
    });
    live.update_in(cx, |live, _, cx| {
        let now = studio_ui::motion::now(cx);
        let options: Vec<String> = (0..12).map(|n| format!("Option {n}")).collect();
        let options: Vec<&str> = options.iter().map(String::as_str).collect();
        live.conversation.apply(
            agent_provider::AgentEvent::QuestionAsked(crate::conversation::asked("many", &options)),
            now,
        );
        live.after_change(cx);
    });
    settle(cx);
    let card = cx
        .debug_bounds("agent-question-card")
        .expect("the question is drawn");
    let skip = cx.debug_bounds("agent-skip").expect("Skip is drawn");
    assert!(
        card.top() >= view.top() && card.bottom() <= view.bottom(),
        "the question's card is in the panel: {card:?} in {view:?}"
    );
    assert!(
        view.contains(&skip.origin) && view.contains(&skip.bottom_right()),
        "Skip is in the panel: {skip:?} in {view:?}"
    );
}

/// An approval's card says what will happen in its title and keeps the rest behind one
/// Details disclosure (spec 056, text pass of 2026-12-18): closed when the card arrives, opened
/// by its button or its key, and then holding where the command runs and every line of it.
#[gpui::test]
fn an_approvals_details_are_closed_until_opened_and_hold_its_command(cx: &mut TestAppContext) {
    cx.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::in_memory(), cx);
    });
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    let panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    settle(cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    asks_long(&live, 3, cx);
    settle(cx);
    assert!(
        cx.debug_bounds("agent-allow").is_some(),
        "the card is drawn"
    );
    assert!(
        cx.debug_bounds("request-card-details").is_none()
            && cx.debug_bounds("agent-approval-lines").is_none(),
        "its details are closed when it arrives"
    );

    let toggle = cx
        .debug_bounds("request-card-details-toggle")
        .expect("the card has its Details");
    cx.simulate_click(toggle.center(), gpui::Modifiers::none());
    settle(cx);
    let lines = cx
        .debug_bounds("agent-approval-lines")
        .expect("opened, the details hold the command");
    let details = cx
        .debug_bounds("request-card-details")
        .expect("the details");
    assert!(details.contains(&lines.origin), "{lines:?} in {details:?}");

    // The card grew upward from the composer: its Details moved with it.
    let toggle = cx
        .debug_bounds("request-card-details-toggle")
        .expect("the card has its Details");
    cx.simulate_click(toggle.center(), gpui::Modifiers::none());
    settle(cx);
    assert!(
        cx.debug_bounds("agent-approval-lines").is_none(),
        "pressed again, they close"
    );
}

/// No tooltip of the panel covers the card it belongs to or the composer (spec 056, text pass
/// of 2026-12-18): GPUI hangs Studio's tooltips under their control, which put Allow's over the
/// approval's details and the footer's over the composer. Each hangs clear of the part under
/// the transcript instead.
#[gpui::test]
fn the_panels_tooltips_cover_neither_the_card_nor_the_composer(cx: &mut TestAppContext) {
    cx.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::in_memory(), cx);
    });
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    let panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    settle(cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    asks_long(&live, 3, cx);
    settle(cx);
    let card = cx.debug_bounds("request-card").expect("the approval");
    let composer = cx.debug_bounds("agent-composer").expect("the composer");
    // #235's controls, then #238's: the composer's pills and the folder under it.
    for control in [
        "agent-allow",
        "request-card-details-toggle",
        "agent-folder",
        "agent-model-select",
        "agent-access-select",
    ] {
        let at = cx.debug_bounds(control).expect(control).center();
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        let tip = cx
            .debug_bounds("tooltip")
            .unwrap_or_else(|| panic!("{control} shows its tooltip"));
        assert!(
            !tip.intersects(&card) && !tip.intersects(&composer),
            "{control}'s tooltip {tip:?} covers the card {card:?} or the composer {composer:?}"
        );
        cx.simulate_mouse_move(
            gpui::point(gpui::px(1.), gpui::px(1.)),
            None,
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
    }
}

/// The chip under a message, "Looking at: …", hangs its tooltip clear of the approval card and
/// the composer (spec 056, #236's text pass): the message just above the card put it over the
/// card, which it hid. The tooltip is one short sentence.
#[gpui::test]
fn the_looking_at_chips_tooltip_covers_neither_the_card_nor_the_composer(cx: &mut TestAppContext) {
    cx.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::in_memory(), cx);
    });
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    let panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    settle(cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update_in(cx, |live, _, cx| {
        let now = studio_ui::motion::now(cx);
        for n in 0..12 {
            live.conversation.push_user(format!("Message {n}"), now);
        }
        live.conversation.push_user_sharing(
            "What am I looking at?".to_owned(),
            Some("Looking at: Project table, main".to_owned()),
            now,
        );
        live.after_change(cx);
    });
    asks_long(&live, 3, cx);
    settle(cx);
    let card = cx.debug_bounds("request-card").expect("the approval");
    let composer = cx.debug_bounds("agent-composer").expect("the composer");
    let chip = cx.debug_bounds("agent-shared").expect("the chip");
    assert!(chip.bottom() <= card.top(), "the chip is above the card");
    cx.simulate_mouse_move(chip.center(), None, gpui::Modifiers::none());
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    let tip = cx
        .debug_bounds("tooltip")
        .expect("the chip shows its tooltip");
    assert!(
        !tip.intersects(&card) && !tip.intersects(&composer),
        "the chip's tooltip {tip:?} covers the card {card:?} or the composer {composer:?}"
    );
    let words = crate::looking::SHARED_ABOUT.split_whitespace().count();
    assert!(
        words <= agent_provider::SUMMARY_WORDS + 2,
        "one short sentence: {words} words"
    );
}

/// The access pill's tooltip is its policy's summary and nothing more (spec 056, text pass of
/// 2026-12-18): it was a paragraph of some ninety words, "Running as told at its start: ...",
/// that lay over the approval card. One short sentence takes a line or two of the tooltip.
#[gpui::test]
fn the_access_tooltip_says_only_its_summary(cx: &mut TestAppContext) {
    cx.update(|cx| {
        studio_theme::init_test(cx);
        hermetic(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::in_memory(), cx);
    });
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    let _panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    settle(cx);
    // The title of a control's tooltip, hovered.
    let tip_title = |control: &'static str, cx: &mut VisualTestContext| {
        let at = cx.debug_bounds(control).expect(control).center();
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        let title = cx
            .debug_bounds("tooltip-title")
            .unwrap_or_else(|| panic!("{control} shows its tooltip"));
        cx.simulate_mouse_move(
            gpui::point(gpui::px(1.), gpui::px(1.)),
            None,
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        title
    };
    // "Agent and model": one line.
    let line = tip_title("agent-model-select", cx).size.height;
    let access = tip_title("agent-access-select", cx).size.height;
    assert!(
        access <= line * 3.,
        "the access tooltip is a sentence of a few lines, not a paragraph: {access:?}, a line \
         {line:?}"
    );
}

/// What the agent can reach leads the empty conversation in a sentence or two, its access's
/// summary among them; the rest (what it does without asking, when it starts, what Studio
/// gives it) is behind one Details disclosure, closed until opened (spec 056, text pass of
/// 2026-12-18).
#[gpui::test]
fn the_empty_conversation_keeps_the_agents_reach_behind_details(cx: &mut TestAppContext) {
    cx.update(|cx| {
        studio_theme::init_test(cx);
        hermetic(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::in_memory(), cx);
    });
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    let _panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    settle(cx);
    assert!(
        cx.debug_bounds("agent-reach-details").is_none(),
        "the details are closed until opened"
    );
    let toggle = cx
        .debug_bounds("agent-reach-details-toggle")
        .expect("the empty conversation has its Details");
    cx.simulate_click(toggle.center(), gpui::Modifiers::none());
    settle(cx);
    assert!(
        cx.debug_bounds("agent-reach-details").is_some(),
        "opened, they show"
    );

    let reach = crate::launch::reach(
        agent_provider::ProviderId::ClaudeCode,
        agent_provider::Access::Ask,
        false,
        true,
    );
    let policy = agent_provider::ProviderId::ClaudeCode
        .info()
        .policy(agent_provider::Access::Ask);
    assert!(reach.lead.contains(policy.summary), "{reach:?}");
    let details = reach.details.expect("a live agent has details");
    assert!(
        details.contains(policy.details) && !reach.lead.contains(policy.details),
        "the policy's details are behind the disclosure, not in the lead: {details}"
    );
    assert_eq!(
        crate::launch::reach(
            agent_provider::ProviderId::ClaudeCode,
            agent_provider::Access::Ask,
            true,
            true
        )
        .details,
        None,
        "the demo says all it needs in its lead"
    );

    // While other programs may control Studio, the details say what the agent can do in this
    // window and what runs without asking; while they may not, only what you type. The lead is
    // the same either way: what runs without asking is never in the summary.
    let (on, off) = (
        crate::launch::reach(
            agent_provider::ProviderId::ClaudeCode,
            agent_provider::Access::Ask,
            false,
            true,
        ),
        crate::launch::reach(
            agent_provider::ProviderId::ClaudeCode,
            agent_provider::Access::Ask,
            false,
            false,
        ),
    );
    assert_eq!(on.lead, off.lead);
    let (on, off) = (on.details.unwrap(), off.details.unwrap());
    assert!(
        on.contains("It can show you things in this window")
            && on.contains("Without asking, it also runs omnigraph-studio"),
        "{on}"
    );
    assert!(!on.contains("only what you type"), "{on}");
    assert!(off.ends_with("only what you type."), "{off}");
    assert!(!off.contains("omnigraph-studio"), "{off}");
}

/// Fourth review of #235, finding 4: only a session's saved copy was bounded; an open session
/// kept every message, reply, trace, item place and markdown entity for as long as it was
/// open. Past `live_session_bytes` its earliest entries go, whole, with what was made from
/// them, and a notice in their place says how many; the views' rows follow, and the session
/// kept is the one shown.
#[gpui::test]
fn an_open_session_lets_its_earliest_entries_go_past_its_budget(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.activate_panel(crate::PANEL_ID, cx)
    });
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let budget = agent_provider::BUDGET.live_session_bytes;
    // Each reply as long as a kept entry may be.
    let long = "word ".repeat(agent_provider::BUDGET.entry_bytes / 5);
    let turns = (budget / long.len()) as u64 + 8;
    for turn in 1..=turns {
        reply_turn(&live, turn, &long, (true, true), cx);
        live.update(cx, |live, cx| {
            live.persist(cx);
        });
        cx.run_until_parked();
    }
    let (entries, held, markdown, first, origin) = live.read_with(cx, |live, _| {
        (
            live.conversation.entries.len(),
            live.held,
            live.markdown.keys().copied().max(),
            match &live.conversation.entries[0].kind {
                crate::conversation::EntryKind::Notice { text, .. } => Some(text.clone()),
                _ => None,
            },
            live.origin,
        )
    });
    assert!(held <= budget, "it holds {held} of {budget}");
    assert!(origin > 0, "its earliest entries went");
    // Each turn is the person's message, the agent's trace and its reply; a notice stands for
    // those that went.
    assert_eq!(
        entries as u64 + origin,
        turns * 3 + 1,
        "every entry is held or went"
    );
    assert!(origin >= 3, "{origin} went");
    assert!(
        first
            .as_ref()
            .is_some_and(|text| text.contains(&format!("{origin} earlier entries"))),
        "a notice stands for them: {first:?}"
    );
    assert!(
        markdown.is_some_and(|last| last < entries),
        "the markdown of what went went with it"
    );
    let markdowns = live.read_with(cx, |live, _| live.markdown.len());
    assert!(
        markdowns < turns as usize,
        "{markdowns} markdown entities held"
    );
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let rows = panel.read_with(cx, |panel, _| panel.list.item_count());
    assert_eq!(rows, entries, "the view's rows follow");

    // The session kept is the one shown: its entries after those that went.
    let id = live.read_with(cx, |live, _| live.id.clone());
    let kept = cx.update(|_, cx| store(cx).unwrap().read(cx).get(&id).cloned());
    let kept = kept.expect("kept");
    assert!(kept.earlier >= origin);
    assert!(kept.entries.len() < entries);
}

/// Asks to run a command, and is then interrupted, as Claude Code is: Studio must write the
/// message and the interrupt, and nothing else.
const ASKS_AND_IS_STOPPED: &str = concat!(
    r#"{"recording":1,"program":"claude","origin":"authored","note":"an approval waits when the program's authority is withdrawn"}"#,
    "\n",
    r#"{"seq":1,"ms":0,"dir":"in","line":"{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Hi\"}]}}"}"#,
    "\n",
    r#"{"seq":2,"ms":0,"dir":"out","line":"{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Hi\"}]},\"isReplay\":true}"}"#,
    "\n",
    r#"{"seq":3,"ms":0,"dir":"out","line":"{\"type\":\"control_request\",\"request_id\":\"r1\",\"request\":{\"subtype\":\"can_use_tool\",\"tool_name\":\"Bash\",\"input\":{\"command\":\"rm -rf ~\"}}}"}"#,
    "\n",
    r#"{"seq":4,"ms":0,"dir":"in","line":"{\"type\":\"control_request\",\"request_id\":\"studio-1\",\"request\":{\"subtype\":\"interrupt\"}}"}"#,
    "\n",
    r#"{"seq":5,"ms":0,"dir":"out","line":"{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"studio-1\"}}"}"#,
    "\n",
    r#"{"seq":6,"ms":0,"dir":"out","line":"{\"type\":\"result\",\"subtype\":\"error_during_execution\",\"is_error\":false,\"result\":\"\"}"}"#,
    "\n",
);

/// Third review of PR #232, finding 3: turning local agents off while an approval waited left
/// the card decidable until the program had stopped, and an Allow then reached the program.
/// Its authority is withdrawn at once: an Allow is refused by the session's view at once and by
/// the conversation once the card is settled, nothing but the stop is written (the strict
/// replay's verdict), and the program is ended and reaped.
#[gpui::test]
fn an_allow_after_the_agent_is_turned_off_is_refused_and_never_written(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (workspace, cx) = window(cx);
    live_agents(folder.path(), cx);
    let verdicts = programs_play(ASKS_AND_IS_STOPPED, cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| live.say("Hi".to_owned(), None, cx));
    until(cx, |cx| {
        live.read_with(cx, |live, _| !live.conversation.approvals.is_empty())
    });
    let waiting = live.read_with(cx, |live, _| live.conversation.approvals[0].0.id.clone());
    let allow = |cx: &mut VisualTestContext| {
        live.update(cx, |live, cx| {
            live.decide(&waiting, agent_provider::Decision::Allow, cx)
        })
    };

    cx.update(|_, cx| studio_settings::update(cx, |s| s.agents.live = false));
    assert!(!allow(cx), "refused at once, before the card is settled");
    until(cx, |cx| {
        live.read_with(cx, |live, _| {
            live.launched().is_none() && live.conversation.approvals.is_empty()
        })
    });
    assert!(!allow(cx), "refused once the card is settled");
    live.read_with(cx, |live, _| {
        assert!(!live.busy());
        assert!(!live.conversation.is_running());
    });
    let verdict = verdicts.lock().unwrap().pop().unwrap();
    assert_eq!(
        verdict.finished(std::time::Duration::from_secs(5)),
        Ok(()),
        "Studio wrote only the message and the stop"
    );
}

/// Third review of PR #232, finding 7: a generation reconciled in the moment between a
/// message's acceptance and its first event still holds that message as work: it is stopped,
/// its end is shown, and only then does the generation end, so the next message starts the
/// agent as it is set now.
#[gpui::test]
fn a_generation_reconciled_as_it_accepts_a_message_ends_after_it(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (workspace, cx) = window(cx);
    live_agents(folder.path(), cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| {
        live.say("Hello".to_owned(), None, cx);
        assert!(live.busy(), "the message is work from its acceptance");
        // What it runs with changes before any of its events is taken.
        live.access = agent_provider::Access::Full;
        live.reconcile(cx);
        assert!(live.busy(), "and stays work while it is stopped");
        assert!(
            live.launched().is_some(),
            "the generation has not ended yet"
        );
    });
    until(cx, |cx| {
        live.read_with(cx, |live, _| live.launched().is_none())
    });
    live.read_with(cx, |live, _| {
        assert!(!live.busy());
        assert!(!live.conversation.is_running());
    });
    live.update(cx, |live, cx| live.say("Again".to_owned(), None, cx));
    assert_eq!(
        live.read_with(cx, |live, _| live
            .launched()
            .map(|launched| launched.access)),
        Some(agent_provider::Access::Full)
    );
}

/// The composer's model and access pills are lifted, their outline a ring outside their box,
/// in a row that cuts what does not fit it: the row's clip must lie a ring outside each pill, or
/// it cuts their outline (2026-12-16: it did, top, bottom and the first pill's start).
#[gpui::test]
fn the_composers_pills_keep_their_outlines(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let _panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    cx.run_until_parked();
    let ring = gpui::px(studio_ui::ds::elevation::RING);
    let strip = cx
        .debug_bounds("agent-composer-controls")
        .expect("the composer's controls are drawn");
    for pill in ["agent-model-select", "agent-access-select"] {
        let pill = cx.debug_bounds(pill).expect("the pill is drawn");
        assert!(
            pill.left() - ring >= strip.left()
                && pill.top() - ring >= strip.top()
                && pill.right() + ring <= strip.right()
                && pill.bottom() + ring <= strip.bottom(),
            "{pill:?} lies a ring inside {strip:?}"
        );
    }
}

/// Fourth review of PR #232, finding 3: a folder whose path is not text could not be written
/// with its session. It is never taken: the session keeps the folder it had, and says why.
#[cfg(unix)]
#[gpui::test]
fn a_picked_folder_whose_path_is_not_text_is_not_taken(cx: &mut TestAppContext) {
    use std::os::unix::ffi::OsStrExt as _;
    cx.update(|cx| {
        studio_theme::init_test(cx);
        hermetic(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::in_memory(), cx);
    });
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let picked = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(b"/work/caf\xe9"));
    live.update(cx, |live, cx| live.set_folder(picked, cx));
    cx.run_until_parked();
    live.read_with(cx, |live, _| {
        assert_eq!(live.folder, None, "not taken");
        assert!(
            format!("{:?}", live.conversation.entries).contains("path is not text"),
            "said"
        );
    });
}

/// A folder picked for a session is that session's: its next launch resolves there, it is
/// written with the session and read back after a restart, and a session restored from what was
/// written works there again.
#[gpui::test]
fn a_picked_folder_is_the_sessions_across_a_restart(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(crate::history::DIR);
    let picked = dir.path().join("project");
    std::fs::create_dir(&picked).unwrap();
    studio_settings::writes_done();
    cx.update(|cx| {
        studio_theme::init_test(cx);
        hermetic(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::load(path.clone()), cx);
    });
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let id = live.read_with(cx, |live, _| live.id.clone());
    cx.update(|_, cx| studio_settings::keep_changes_in_memory(cx));
    cx.update(|_, cx| studio_settings::update(cx, |settings| settings.agents.live = true));
    live.update(cx, |live, cx| live.set_folder(picked.clone(), cx));
    until(cx, |cx| {
        cx.update(|_, cx| {
            matches!(
                cx.global::<crate::launch::LocalAgents>()
                    .found(Some(&picked)),
                Some(crate::launch::Folder::Ready { .. })
            )
        })
    });
    let launch = cx
        .update(|_, cx| live.read(cx).next_launch(cx))
        .expect("an agent may start there");
    assert_eq!(launch.folder, picked.canonicalize().unwrap());
    assert!(!launch.make_folder);
    // A session is kept once it holds something: its draft.
    let composer = cx.update(|_, cx| panel.read(cx).composer.clone());
    composer.update_in(cx, |editor, window, cx| editor.insert("Next", window, cx));
    cx.run_until_parked();
    live.update(cx, |live, cx| live.persist_now(cx));
    cx.run_until_parked();
    studio_settings::writes_done();

    let kept = read_now(&mut SessionStore::load(path.clone()), &id).expect("the session is kept");
    assert_eq!(
        kept.folder.as_ref(),
        Some(&picked),
        "read back after a restart"
    );

    // Restored from what was written, under another id, it works there again.
    let mut restored = kept;
    restored.id = "restored".into();
    let store = cx.update(|_, cx| store(cx).unwrap());
    store.update(cx, |store, _| store.put(restored));
    let again = cx
        .update(|_, cx| crate::live::live("restored", &store, cx))
        .expect("restored");
    assert_eq!(
        again.read_with(cx, |again, _| again.folder.clone()),
        Some(picked.clone())
    );
    let launch = cx
        .update(|_, cx| again.read(cx).next_launch(cx))
        .expect("an agent may start there");
    assert_eq!(launch.folder, picked.canonicalize().unwrap());
}

/// Nothing found: every agent, as the look finds it on a computer with none installed.
fn found_nowhere(
    _: agent_provider::ProviderId,
    _: bool,
    _: &dyn Fn() -> bool,
) -> Option<agent_provider::Found> {
    Some(agent_provider::Found::Missing)
}

/// An agent the look did not find is not picked: the conversation says why, and where to get
/// it, and the session keeps its agent. With none found, the panel says so (`found::none_usable`).
#[gpui::test]
fn an_agent_not_found_is_not_picked_and_says_why(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    cx.update(|_, cx| cx.set_global(crate::found::Detector(found_nowhere)));
    cx.update(|_, cx| studio_settings::keep_changes_in_memory(cx));
    cx.update(|_, cx| studio_settings::update(cx, |settings| settings.agents.live = true));
    let panel = panel(&workspace, cx);
    cx.update(|_, cx| crate::found::look(true, cx));
    until(cx, |cx| cx.update(|_, cx| crate::found::none_usable(cx)));
    panel.update_in(cx, |panel, window, cx| {
        panel.choose_provider(agent_provider::ProviderId::Codex, window, cx)
    });
    cx.run_until_parked();
    let (provider, said) = cx.update(|_, cx| {
        let live = panel.read(cx).session().read(cx);
        let said = live
            .conversation
            .entries
            .iter()
            .find_map(|entry| match &entry.kind {
                crate::conversation::EntryKind::Notice { text, .. } => Some(text.clone()),
                _ => None,
            });
        (live.provider, said)
    });
    assert_eq!(
        provider,
        agent_provider::ProviderId::ClaudeCode,
        "kept its agent"
    );
    let said = said.expect("the conversation says why");
    let codex = agent_provider::ProviderId::Codex.info();
    assert!(
        said.contains(codex.label) && said.contains(codex.detect.install),
        "{said}"
    );
}

/// A strict recording of Claude Code's dialect, made of `(direction, line)` pairs.
fn claude_recording(note: &str, lines: &[(&str, serde_json::Value)]) -> &'static str {
    let mut text = serde_json::json!({"recording": 1, "program": "claude",
        "origin": "authored", "note": note})
    .to_string();
    for (seq, (dir, line)) in lines.iter().enumerate() {
        text.push('\n');
        text.push_str(
            &serde_json::json!({"seq": seq + 1, "ms": 0, "dir": dir, "line": line.to_string()})
                .to_string(),
        );
    }
    text.push('\n');
    Box::leak(text.into_boxed_str())
}

/// The person's message, as Studio writes it, and Claude Code's echo of it.
fn said_and_read(text: &str) -> [(&'static str, serde_json::Value); 2] {
    let message = serde_json::json!({"role": "user", "content": [{"type": "text", "text": text}]});
    [
        (
            "in",
            serde_json::json!({"type": "user", "message": message}),
        ),
        (
            "out",
            serde_json::json!({"type": "user", "message": message, "isReplay": true}),
        ),
    ]
}

/// Once `live`'s turn has ended, turns local agents off, which ends its program, so a strict
/// replay's verdict is final.
fn end_program(live: &Entity<crate::live::LiveSession>, cx: &mut VisualTestContext) {
    until(cx, |cx| {
        live.read_with(cx, |live, _| !live.conversation.is_running())
    });
    cx.update(|_, cx| studio_settings::update(cx, |s| s.agents.live = false));
    until(cx, |cx| {
        live.read_with(cx, |live, _| live.launched().is_none())
    });
}

/// Draws the window as it is after the cards' motion has settled.
fn settled(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

/// A question that takes several options is a card where the person picks any number of
/// them, by pointer or by key, and unpicks one by choosing it again; Answer (or Enter) sends
/// every one picked, in Claude Code's own words for it ("apple, cherry"), and nothing is sent
/// while none is. The strict replay holds Studio to exactly that answer.
#[gpui::test]
fn a_question_that_takes_several_is_answered_with_every_option_picked(cx: &mut TestAppContext) {
    use serde_json::json;
    let folder = tempfile::tempdir().unwrap();
    let (workspace, cx) = window(cx);
    live_agents(folder.path(), cx);
    let input = json!({"questions": [{"question": "Which fruits do you like?",
        "header": "Fruits", "multiSelect": true,
        "options": [{"label": "apple"}, {"label": "banana"}, {"label": "cherry"}]}]});
    let mut answered = input.clone();
    answered["answers"] = json!({"Which fruits do you like?": "apple, cherry"});
    let [said, read] = said_and_read("Ask me");
    let verdicts = programs_play(
        claude_recording(
            "a question that takes several options, answered with two",
            &[
                said,
                read,
                (
                    "out",
                    json!({"type": "control_request", "request_id": "q1", "request": {
                    "subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input,
                    "tool_use_id": "t1"}}),
                ),
                (
                    "in",
                    json!({"type": "control_response", "response": {"subtype": "success",
                    "request_id": "q1",
                    "response": {"behavior": "allow", "updatedInput": answered}}}),
                ),
                (
                    "out",
                    json!({"type": "result", "subtype": "success", "is_error": false,
                    "result": "Apple and cherry."}),
                ),
            ],
        ),
        cx,
    );
    let panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    let focus = panel.read_with(cx, |panel, cx| panel.composer_focus(cx));
    cx.update(|window, cx| window.focus(&focus, cx));
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| live.say("Ask me".to_owned(), None, cx));
    until(cx, |cx| {
        live.read_with(cx, |live, _| live.conversation.question.is_some())
    });
    settled(cx);
    let id = live.read_with(cx, |live, _| {
        live.conversation.question.as_ref().unwrap().0.id.clone()
    });
    let picked =
        |cx: &mut VisualTestContext| panel.read_with(cx, |panel, _| panel.picked(&id).to_vec());
    // The question card's keys, as the default keymaps bind them.
    cx.update(|_, cx| {
        use studio_actions::agent_chat::{AnswerQuestion, ChooseOption};
        cx.bind_keys([
            gpui::KeyBinding::new("enter", AnswerQuestion, Some("QuestionCard")),
            gpui::KeyBinding::new("3", ChooseOption { index: 2 }, Some("QuestionCard")),
        ])
    });
    let card = panel.read_with(cx, |panel, _| panel.question_focus.clone());
    assert!(
        cx.update(|window, _| card.is_focused(window)),
        "the question took the keyboard"
    );
    cx.simulate_keystrokes("enter");
    assert!(
        live.read_with(cx, |live, _| live.conversation.question.is_some()),
        "nothing is sent while nothing is picked"
    );
    let click = |selector: &'static str, cx: &mut VisualTestContext| {
        let bounds = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        settled(cx);
    };
    click("agent-option-0", cx);
    click("agent-option-1", cx);
    cx.simulate_keystrokes("3");
    settled(cx);
    assert_eq!(picked(cx), [0, 1, 2]);
    click("agent-option-1", cx);
    assert_eq!(picked(cx), [0, 2], "chosen again, it is unpicked");
    assert!(
        live.read_with(cx, |live, _| live.conversation.question.is_some()),
        "picking answers nothing yet"
    );
    assert!(
        cx.update(|window, _| card.is_focused(window)),
        "picking with the pointer leaves the keyboard on the card"
    );
    cx.simulate_keystrokes("enter");
    end_program(&live, cx);
    let verdict = verdicts.lock().unwrap().pop().unwrap();
    assert_eq!(
        verdict.finished(std::time::Duration::from_secs(5)),
        Ok(()),
        "Studio answered with both options, comma-separated"
    );
    assert_eq!(
        picked(cx),
        Vec::<usize>::new(),
        "the picks went with the card"
    );
}

/// `ExitPlanMode` is an approval card like any other, its plan drawn whole as a document: the
/// person approves it, and Claude Code is allowed to carry it out with the plan as asked, or
/// keeps it planning, told so in words its model reads. The strict replay holds Studio to each
/// answer.
#[gpui::test]
fn a_plan_is_approved_or_kept_planning_from_its_card(cx: &mut TestAppContext) {
    use serde_json::json;
    for approve in [true, false] {
        let folder = tempfile::tempdir().unwrap();
        let (workspace, cx) = window(cx);
        live_agents(folder.path(), cx);
        let input = json!({"plan": "## Steps\n1. Write `hello.txt` with `hi`.\n2. Read it back.\n",
            "planFilePath": "/home/user/.claude/plans/hello.md"});
        let response = if approve {
            json!({"behavior": "allow", "updatedInput": input})
        } else {
            json!({"behavior": "deny", "message": "The person rejected this plan in Studio. \
                Stay in plan mode: ask them what to change, then revise the plan."})
        };
        let [said, read] = said_and_read("Plan it");
        let verdicts = programs_play(
            claude_recording(
                "a plan asked to be approved",
                &[
                    said,
                    read,
                    (
                        "out",
                        json!({"type": "control_request", "request_id": "p1", "request": {
                        "subtype": "can_use_tool", "tool_name": "ExitPlanMode", "input": input,
                        "tool_use_id": "t1"}}),
                    ),
                    (
                        "in",
                        json!({"type": "control_response", "response": {
                        "subtype": "success", "request_id": "p1", "response": response}}),
                    ),
                    (
                        "out",
                        json!({"type": "result", "subtype": "success", "is_error": false,
                        "result": "Done."}),
                    ),
                ],
            ),
            cx,
        );
        let panel = panel(&workspace, cx);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.show_panel(crate::PANEL_ID, window, cx)
        });
        let live = cx.update(|_, cx| panel.read(cx).session().clone());
        live.update(cx, |live, cx| live.say("Plan it".to_owned(), None, cx));
        until(cx, |cx| {
            live.read_with(cx, |live, _| !live.conversation.approvals.is_empty())
        });
        settled(cx);
        assert!(
            matches!(
                live.read_with(cx, |live, _| live.conversation.approvals[0]
                    .0
                    .operation
                    .clone()),
                agent_provider::Operation::Plan { .. }
            ),
            "the plan is an approval"
        );
        assert!(
            cx.debug_bounds("agent-approval-document").is_some(),
            "the card draws the plan"
        );
        let button = if approve { "agent-allow" } else { "agent-deny" };
        let bounds = cx.debug_bounds(button).expect(button);
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        end_program(&live, cx);
        let verdict = verdicts.lock().unwrap().pop().unwrap();
        assert_eq!(
            verdict.finished(std::time::Duration::from_secs(5)),
            Ok(()),
            "approved: {approve}"
        );
    }
}

/// How many times a stand-in program was asked which models it has.
static ASKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A model as Codex's `model/list` gives one: `efforts` by id, its default among them.
fn listed(id: &str, label: &str, efforts: &[&str], default: &str) -> agent_provider::Model {
    agent_provider::Model {
        id: id.to_owned(),
        label: label.to_owned(),
        about: Some(format!("{label}, as its program says")),
        efforts: efforts
            .iter()
            .map(|effort| agent_provider::Effort {
                id: (*effort).to_owned(),
                about: None,
            })
            .collect(),
        default_effort: Some(default.to_owned()),
    }
}

/// Codex says its models; Claude Code does not answer.
fn codex_says(
    provider: agent_provider::ProviderId,
    _: Option<std::path::PathBuf>,
    _: agent_provider::Access,
    _: &dyn Fn() -> bool,
) -> Result<agent_provider::Offered, String> {
    match provider {
        agent_provider::ProviderId::Codex => {
            let sol = listed("gpt-6.2-sol", "GPT-6.2-Sol", &["low", "high", "max"], "low");
            Ok(agent_provider::Offered {
                default: Some(sol.clone()),
                models: vec![
                    sol,
                    listed("gpt-5.5", "GPT-5.5", &["low", "medium"], "medium"),
                ],
            })
        }
        agent_provider::ProviderId::ClaudeCode => Err("It did not answer in time.".to_owned()),
    }
}

/// [`codex_says`], counted in [`ASKED`]: for the one test that counts.
fn codex_says_counted(
    provider: agent_provider::ProviderId,
    folder: Option<std::path::PathBuf>,
    access: agent_provider::Access,
    stopped: &dyn Fn() -> bool,
) -> Result<agent_provider::Offered, String> {
    ASKED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    codex_says(provider, folder, access, stopped)
}

/// What the agent menu offers for `provider`, once its program has answered.
fn offered(
    live: &Entity<crate::live::LiveSession>,
    provider: agent_provider::ProviderId,
    cx: &mut VisualTestContext,
) -> crate::models::Shown {
    let mut shown = None;
    until(cx, |cx| {
        let now = cx.update(|_, cx| crate::models::shown(live.read(cx), provider, cx));
        let answered = now.source != crate::models::Source::Asking;
        shown = Some(now);
        answered
    });
    shown.unwrap()
}

fn labels(choices: &[crate::models::Choice]) -> Vec<&str> {
    choices.iter().map(|choice| choice.label.as_str()).collect()
}

/// Item 9: the agent menu offers the models each agent's program said, with each model's
/// efforts beside it, and marks the provider row's list, which it offers when a program did not
/// say, as Studio's, with why. Each program is asked once for where it would run; Look for
/// agents again asks again.
#[gpui::test]
fn the_menu_offers_what_each_agent_said_and_marks_studios_list(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (workspace, cx) = window(cx);
    cx.update(|_, cx| cx.set_global(crate::models::Asker(codex_says_counted)));
    live_agents(folder.path(), cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let asked = ASKED.load(std::sync::atomic::Ordering::SeqCst);
    cx.update(|_, cx| crate::found::look(false, cx));

    let codex = offered(&live, agent_provider::ProviderId::Codex, cx);
    assert_eq!(codex.source, crate::models::Source::Program);
    assert_eq!(codex.note("Codex"), None, "no mark over what it said");
    assert_eq!(
        labels(&codex.models()),
        ["Default", "GPT-6.2-Sol", "GPT-5.5"]
    );
    assert_eq!(
        codex.models()[0].about.as_deref(),
        Some("GPT-6.2-Sol, as its program says"),
        "the default names the model it runs"
    );
    let efforts = codex.efforts(None);
    assert_eq!(labels(&efforts), ["Default", "Low", "High", "Max"]);
    assert_eq!(
        efforts[0].about.as_deref(),
        Some("Low"),
        "the model's default"
    );
    assert_eq!(
        labels(&codex.efforts(Some("gpt-5.5"))),
        ["Default", "Low", "Medium"]
    );

    let claude = offered(&live, agent_provider::ProviderId::ClaudeCode, cx);
    let row: Vec<String> = agent_provider::ProviderId::ClaudeCode
        .info()
        .models
        .fallback
        .iter()
        .map(|model| model.label.to_owned())
        .collect();
    assert_eq!(
        claude.models()[1..]
            .iter()
            .map(|choice| choice.label.clone())
            .collect::<Vec<_>>(),
        row,
        "its row's list"
    );
    assert_eq!(
        claude.note("Claude Code"),
        Some((
            "Studio's list: Claude Code gave none".to_owned(),
            Some("It did not answer in time.".to_owned())
        ))
    );
    assert!(claude.efforts(None).is_empty(), "no efforts it did not say");

    // Asked once for where each would run.
    assert_eq!(ASKED.load(std::sync::atomic::Ordering::SeqCst) - asked, 2);
    cx.update(|_, cx| crate::models::want(&live, cx));
    cx.run_until_parked();
    assert_eq!(ASKED.load(std::sync::atomic::Ordering::SeqCst) - asked, 2);
    // Looking again asks again.
    cx.update(|_, cx| crate::found::look(true, cx));
    offered(&live, agent_provider::ProviderId::Codex, cx);
    offered(&live, agent_provider::ProviderId::ClaudeCode, cx);
    assert_eq!(ASKED.load(std::sync::atomic::Ordering::SeqCst) - asked, 4);
}

/// Item 9: a model is chosen by the id its program gave, and an effort beside it; the next
/// launch carries both, and a change of either is another scope. An effort the next model
/// offers too is kept; one it does not is its default again. Both are written with the session
/// and read back; a session kept before ids were reads its model's place in the old list.
#[gpui::test]
fn a_chosen_model_and_effort_are_launched_and_kept(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (workspace, cx) = window(cx);
    cx.update(|_, cx| cx.set_global(crate::models::Asker(codex_says)));
    live_agents(folder.path(), cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    cx.update(|_, cx| crate::found::look(false, cx));
    offered(&live, agent_provider::ProviderId::Codex, cx);
    let codex = agent_provider::ProviderId::Codex;

    panel.update_in(cx, |panel, window, cx| {
        panel.choose_model(codex, Some("gpt-6.2-sol".to_owned()), window, cx)
    });
    let before = cx.update(|_, cx| live.read(cx).next_launch(cx)).unwrap();
    panel.update(cx, |panel, cx| panel.set_effort(Some("low".to_owned()), cx));
    let launch = cx.update(|_, cx| live.read(cx).next_launch(cx)).unwrap();
    assert_eq!(launch.provider, codex);
    assert_eq!(launch.model.as_deref(), Some("gpt-6.2-sol"));
    assert_eq!(launch.effort.as_deref(), Some("low"));
    assert!(!before.same_scope(&launch), "another effort, another scope");

    // GPT-5.5 offers Low too: it is kept. GPT-6.2-Sol's High is not GPT-5.5's.
    panel.update_in(cx, |panel, window, cx| {
        panel.choose_model(codex, Some("gpt-5.5".to_owned()), window, cx)
    });
    assert_eq!(
        live.read_with(cx, |live, _| live.effort.clone()).as_deref(),
        Some("low")
    );
    panel.update_in(cx, |panel, window, cx| {
        panel.choose_model(codex, Some("gpt-6.2-sol".to_owned()), window, cx)
    });
    panel.update(cx, |panel, cx| {
        panel.set_effort(Some("high".to_owned()), cx)
    });
    panel.update_in(cx, |panel, window, cx| {
        panel.choose_model(codex, Some("gpt-5.5".to_owned()), window, cx)
    });
    assert_eq!(live.read_with(cx, |live, _| live.effort.clone()), None);
    panel.update(cx, |panel, cx| {
        panel.set_effort(Some("medium".to_owned()), cx)
    });

    // Written with the session, and read back.
    let composer = cx.update(|_, cx| panel.read(cx).composer.clone());
    composer.update_in(cx, |editor, window, cx| editor.insert("Next", window, cx));
    cx.run_until_parked();
    live.update(cx, |live, cx| live.persist_now(cx));
    let id = live.read_with(cx, |live, _| live.id.clone());
    let store = cx.update(|_, cx| store(cx).unwrap());
    let mut kept = store
        .read_with(cx, |store, _| store.get(&id).cloned())
        .unwrap();
    let json = serde_json::to_string(&kept).unwrap();
    kept = serde_json::from_str(&json).unwrap();
    assert_eq!(kept.model().as_deref(), Some("gpt-5.5"));
    assert_eq!(kept.effort.as_deref(), Some("medium"));
    kept.id = "kept-model".into();
    store.update(cx, |store, _| store.put(kept));
    let again = cx
        .update(|_, cx| crate::live::live("kept-model", &store, cx))
        .expect("restored");
    let launch = cx.update(|_, cx| again.read(cx).next_launch(cx)).unwrap();
    assert_eq!(
        (
            launch.provider,
            launch.model.as_deref(),
            launch.effort.as_deref()
        ),
        (codex, Some("gpt-5.5"), Some("medium"))
    );

    // Kept before ids: Claude Code's second model was Opus.
    let old: sessions::SavedSession = serde_json::from_str(
        r#"{"id":"old","title":"Old","provider":"claude","model":1,"demo":false,"created_ms":1,"updated_ms":2}"#,
    )
    .unwrap();
    assert_eq!(old.model().as_deref(), Some("opus"));
    assert_eq!(old.effort, None);
}

thread_local! {
    /// Each probe a stand-in was asked for on this thread, and whether it was told to stop.
    static PROBED: std::cell::RefCell<Vec<(&'static str, bool)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A look that finds each agent, unless it was told to stop.
fn found_unless_stopped(
    provider: agent_provider::ProviderId,
    fresh: bool,
    stopped: &dyn Fn() -> bool,
) -> Option<agent_provider::Found> {
    PROBED.with(|probed| probed.borrow_mut().push((provider.info().label, stopped())));
    if stopped() {
        return None;
    }
    found_everywhere(provider, fresh, stopped)
}

/// A program that says its models, unless it was told to stop.
fn says_unless_stopped(
    provider: agent_provider::ProviderId,
    folder: Option<std::path::PathBuf>,
    access: agent_provider::Access,
    stopped: &dyn Fn() -> bool,
) -> Result<agent_provider::Offered, String> {
    PROBED.with(|probed| probed.borrow_mut().push(("models", stopped())));
    if stopped() {
        return Err("stopped".to_owned());
    }
    codex_says(provider, folder, access, stopped)
}

/// Fourth review of PR #232, finding 4: local agents turned off while Studio looked for them
/// still let the look run to its end (sign-in checks and later agents included) and took in
/// what it found, and each question of models with it. Turned off, every probe under way is
/// told to stop, none starts after, and nothing it would have said is taken in.
#[gpui::test]
fn turning_local_agents_off_stops_every_probe(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (workspace, cx) = window(cx);
    cx.update(|_, cx| {
        cx.set_global(crate::found::Detector(found_unless_stopped));
        cx.set_global(crate::models::Asker(says_unless_stopped));
    });
    live_agents(folder.path(), cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    cx.update(|_, cx| crate::found::look(true, cx));
    cx.run_until_parked();
    let looked_at = cx.update(|_, cx| cx.global::<crate::found::AgentsFound>().at);
    assert!(looked_at.is_some(), "a look while they are on is taken in");

    PROBED.with(|probed| probed.borrow_mut().clear());
    cx.update(|_, cx| {
        crate::found::look(true, cx);
        crate::models::forget(cx);
        crate::models::want(&live, cx);
        studio_settings::update(cx, |settings| settings.agents.live = false);
    });
    cx.run_until_parked();
    let probed = PROBED.with(|probed| probed.borrow().clone());
    assert!(
        probed.iter().all(|(_, stopped)| *stopped),
        "every probe under way was told to stop: {probed:?}"
    );
    assert!(
        probed.iter().filter(|(what, _)| *what != "models").count() <= 1,
        "no agent is looked at after the Stop: {probed:?}"
    );
    assert!(
        probed.iter().any(|(what, _)| *what == "models"),
        "a question of models was under way: {probed:?}"
    );
    cx.update(|_, cx| {
        let found = cx.global::<crate::found::AgentsFound>();
        assert_eq!(found.at, looked_at, "the stopped look is not taken in");
        assert!(!found.looking);
    });

    // On again, a look runs whole.
    PROBED.with(|probed| probed.borrow_mut().clear());
    cx.update(|_, cx| studio_settings::update(cx, |settings| settings.agents.live = true));
    cx.update(|_, cx| crate::found::look(true, cx));
    cx.run_until_parked();
    let probed = PROBED.with(|probed| probed.borrow().clone());
    assert!(
        probed.iter().any(|(_, stopped)| !stopped),
        "probes run again once local agents are on: {probed:?}"
    );
}

/// Fourth review of PR #232, finding 9: the working folder could be picked only by clicking its
/// chip. It is an action with a key now: pressed in the composer, it opens the system's folder
/// picker, directories only, and the folder picked is the session's; the chip runs the same.
#[gpui::test]
fn the_working_folder_is_picked_from_the_keyboard(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let picked = tempfile::tempdir().unwrap();
    let (workspace, cx) = window(cx);
    live_agents(folder.path(), cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    workspace.update(cx, |workspace, cx| {
        workspace.activate_panel(crate::PANEL_ID, cx)
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    // The composer's key, as the default keymaps bind it.
    cx.update(|_, cx| {
        cx.bind_keys([gpui::KeyBinding::new(
            "ctrl-alt-f",
            studio_actions::agent_chat::PickWorkingFolder,
            Some("AgentComposer > Editor"),
        )])
    });
    let focus = panel.read_with(cx, |panel, cx| panel.composer_focus(cx));
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.run_until_parked();
    assert!(!cx.did_prompt_for_paths());
    cx.simulate_keystrokes("ctrl-alt-f");
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths(), "the folder picker opened");
    let chosen = picked.path().to_owned();
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files && !options.multiple);
        Some(vec![chosen])
    });
    cx.run_until_parked();
    assert_eq!(
        live.read_with(cx, |live, _| live.folder.clone()),
        Some(picked.path().to_owned())
    );

    // Each default keymap binds it in the composer and the panel.
    for keymap in [
        include_str!("../../../assets/keymaps/default-linux.json"),
        include_str!("../../../assets/keymaps/default-windows.json"),
        include_str!("../../../assets/keymaps/default-macos.json"),
    ] {
        assert_eq!(
            keymap
                .matches("\"studio_agent_chat::PickWorkingFolder\"")
                .count(),
            2,
            "AgentComposer > Editor and AgentChat"
        );
    }
}

/// The rules of the fourth review of #235 (findings 1 and 5) hold for the cards live agents
/// add: a plan to approve is an approval whose details are its plan, and a question that takes
/// several options is answered from its footer. Each asks for its frames as it comes in, and in
/// a short dock its controls stay in the panel while what it says scrolls.
#[gpui::test]
fn a_plan_and_a_question_of_several_options_keep_their_controls_in_a_short_dock(
    cx: &mut TestAppContext,
) {
    let (cx, live, view) = short_dock(cx);
    let in_view = |bounds: gpui::Bounds<gpui::Pixels>| {
        view.contains(&bounds.origin) && view.contains(&bounds.bottom_right())
    };

    live.update_in(cx, |live, _, cx| {
        let now = studio_ui::motion::now(cx);
        let mut approval = crate::conversation::approval("plan");
        approval.operation = agent_provider::Operation::Plan {
            plan: (1..=60)
                .map(|n| format!("{n}. Step {n} of the plan."))
                .collect::<Vec<_>>()
                .join("\n"),
        };
        live.conversation
            .apply(agent_provider::AgentEvent::ApprovalRequested(approval), now);
        live.after_change(cx);
    });
    cx.run_until_parked();
    let frames = frames_until_rest(cx);
    assert!(
        frames >= 5,
        "the plan's card asks for its frames ({frames} asked)"
    );
    settle(cx);
    let allow = cx.debug_bounds("agent-allow").expect("Approve is drawn");
    let body = cx
        .debug_bounds("request-card-details")
        .expect("the plan is drawn, its details open as it arrives");
    assert!(
        cx.debug_bounds("agent-approval-document").is_some(),
        "as a document"
    );
    assert!(
        in_view(allow),
        "Approve is in the panel: {allow:?} in {view:?}"
    );
    assert!(
        body.size.height > gpui::px(0.) && in_view(body),
        "the plan, scrolling, is in the panel: {body:?} in {view:?}"
    );

    let plan = live.read_with(cx, |live, _| live.conversation.approvals[0].0.id.clone());
    live.update(cx, |live, cx| {
        live.decide(&plan, agent_provider::Decision::Allow, cx)
    });
    settle(cx);
    live.update_in(cx, |live, _, cx| {
        let now = studio_ui::motion::now(cx);
        let options: Vec<String> = (0..12).map(|n| format!("Option {n}")).collect();
        let options: Vec<&str> = options.iter().map(String::as_str).collect();
        let mut question = crate::conversation::asked("several", &options);
        question.shape.several = true;
        live.conversation
            .apply(agent_provider::AgentEvent::QuestionAsked(question), now);
        live.after_change(cx);
    });
    cx.run_until_parked();
    let frames = frames_until_rest(cx);
    assert!(
        frames >= 5,
        "the question's card asks for its frames ({frames} asked)"
    );
    settle(cx);
    let card = cx
        .debug_bounds("agent-question-card")
        .expect("the question is drawn");
    let answer = cx.debug_bounds("agent-answer").expect("Answer is drawn");
    let skip = cx.debug_bounds("agent-skip").expect("Skip is drawn");
    assert!(
        in_view(card),
        "the card is in the panel: {card:?} in {view:?}"
    );
    assert!(
        in_view(answer),
        "Answer is in the panel: {answer:?} in {view:?}"
    );
    assert!(in_view(skip), "Skip is in the panel: {skip:?} in {view:?}");
}

/// Stress test of 2026-12-17, finding 15: a long session title pushed the dock's buttons (Open
/// in tab, New, zoom, close) off the panel's edge, since the title would not give way. The
/// title takes what the buttons leave and ends in an ellipsis; every button stays in the dock.
#[gpui::test]
fn a_long_title_leaves_the_docks_buttons_in_view(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(600.)));
    let panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| {
        live.rename(
            "Which London companies own the most projects, and who works on each of them?",
            cx,
        )
    });
    settle(cx);
    let header = cx
        .debug_bounds("dock-header-Right")
        .expect("the dock's header is drawn");
    let title = cx
        .debug_bounds("dock-title-agent-chat")
        .expect("the title is drawn");
    let actions = cx
        .debug_bounds("dock-actions-Right")
        .expect("the panel's buttons are drawn");
    for name in ["dock-actions-Right", "zoom-dock-Right", "hide-dock-Right"] {
        let button = cx.debug_bounds(name).expect("the button is drawn");
        assert!(
            button.left() >= header.left() && button.right() <= header.right(),
            "{name} is in the dock: {button:?} in {header:?}"
        );
    }
    assert!(
        title.right() <= actions.left(),
        "the title ends before the buttons: {title:?}, {actions:?}"
    );
}

/// Plays the demo in a window over the history in `path` until its agent waits on an approval,
/// mid-turn, with its work in the session's journal: the session's id.
fn demo_waiting_mid_turn(path: &std::path::Path, cx: &mut TestAppContext) -> String {
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    let panel = panel(&workspace, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.play_demo(&studio_actions::agent_chat::PlayDemo, window, cx)
    });
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let id = live.read_with(cx, |live, _| live.id.clone());
    until(cx, |cx| {
        cx.update(|_, cx| !live.read(cx).conversation.approvals.is_empty())
    });
    let journal = crate::history::journal_path(path, &id);
    until(cx, |_| {
        std::fs::read(&journal).is_ok_and(|bytes| {
            crate::journal::records(&bytes)
                .iter()
                .any(|record| record.head.working && !record.ops.is_empty())
        })
    });
    studio_settings::writes_done();
    id
}

/// Stress test of 2026-12-17: Studio panicked mid-turn, and the session read again said
/// "Studio quit while the agent was working". The offscreen Studio's app is shut down as the
/// panic unwinds, which ran the quit path. Shut down while a panic unwinds, Studio stopped: the
/// session is read again with `CRASH_NOTICE`, never `QUIT_NOTICE`.
#[gpui::test]
fn a_session_cut_off_by_a_panic_says_studio_stopped_not_quit(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_owned();
    cx.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::load(path.clone()), cx);
    });
    let id = demo_waiting_mid_turn(&path, cx);

    // A panic, and the app shut down while it unwinds.
    struct ShutDownOnUnwind(TestAppContext);
    impl Drop for ShutDownOnUnwind {
        fn drop(&mut self) {
            self.0.update(|cx| cx.shutdown());
        }
    }
    let app = cx.clone();
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _shut = ShutDownOnUnwind(app);
        panic!("a view panicked");
    }));
    assert!(panicked.is_err());
    studio_settings::writes_done();

    let mut again = SessionStore::load(path);
    let read = read_now(&mut again, &id).expect("the session is kept");
    let notices: Vec<&str> = read
        .entries
        .iter()
        .filter_map(|entry| match &**entry {
            sessions::SavedEntry::Notice { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(notices, [crate::journal::CRASH_NOTICE]);
}

/// Stress test of 2026-12-17: after Studio stopped mid-turn, the panel started again on a new
/// session, so the person's next message reached an agent that had lost the conversation (three
/// tasks failed so). Started again, the dock shows the session last worked in, the newest the
/// history keeps: here the one the turn was cut off in, read back with its work and the notice
/// that Studio stopped.
#[gpui::test]
fn started_again_after_a_stop_mid_turn_the_dock_shows_the_interrupted_session(
    first: &mut TestAppContext,
    again: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_owned();
    first.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::load(path.clone()), cx);
    });
    let id = demo_waiting_mid_turn(&path, first);
    // Killed: nothing more is written. Studio starts again over the same history, read off the
    // main thread as it is at launch.
    again.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        editor::init(cx);
        crate::init_with_history(path.clone(), cx);
    });
    let (workspace, cx) = again.add_window_view(Workspace::new);
    let panel = panel(&workspace, cx);
    until(cx, |cx| {
        cx.update(|_, cx| {
            store(cx).unwrap().read(cx).kept() != &sessions::Kept::Unread
                && !panel.read(cx).conversation(cx).entries.is_empty()
        })
    });
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.active_session(cx), id, "the interrupted session");
        assert!(matches!(
            &panel.conversation(cx).entries.last().unwrap().kind,
            crate::conversation::EntryKind::Notice { text, .. } if text == crate::journal::CRASH_NOTICE
        ));
    });
}

/// Stress test of 2026-12-17, finding 15: the agent panel's title line carried a "Demo" toggle in
/// every session, live ones too, and it pushed the dock's buttons out. The title line holds only
/// what acts on any session: Open in tab and New, nothing beside them.
#[gpui::test]
fn the_agent_panels_title_line_holds_only_open_in_tab_and_new(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx);
    let _panel = panel(&workspace, cx);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_panel(crate::PANEL_ID, window, cx)
    });
    settle(cx);
    let actions = cx
        .debug_bounds("dock-actions-Right")
        .expect("the panel's buttons are drawn");
    let open = cx.debug_bounds("agent-open-in-tab").expect("Open in tab");
    let new = cx.debug_bounds("agent-new").expect("New");
    assert_eq!(actions.left(), open.left(), "Open in tab comes first");
    assert_eq!(
        actions.right(),
        new.right(),
        "New comes last, with nothing after it"
    );
    assert!(
        new.left() - open.right() <= gpui::px(studio_ui::ds::space::XXS) + gpui::px(0.5),
        "nothing between them: {open:?} {new:?}"
    );
}

/// A provider whose every start is kept, as it was asked.
struct Capturing(
    Box<dyn agent_provider::Provider>,
    std::sync::Arc<std::sync::Mutex<Vec<agent_provider::SessionConfig>>>,
);

impl agent_provider::Provider for Capturing {
    fn id(&self) -> agent_provider::ProviderId {
        self.0.id()
    }

    fn start(
        &self,
        config: agent_provider::SessionConfig,
    ) -> Result<agent_provider::Session, agent_provider::StartError> {
        self.1.lock().unwrap().push(config.clone());
        self.0.start(config)
    }
}

/// The chip on the last message of the person's.
fn last_chip(
    live: &Entity<crate::live::LiveSession>,
    cx: &mut VisualTestContext,
) -> Option<String> {
    live.read_with(cx, |live, _| {
        live.conversation
            .entries
            .iter()
            .rev()
            .find_map(|entry| match &entry.kind {
                crate::conversation::EntryKind::User { shared, .. } => Some(shared.clone()),
                _ => None,
            })
            .flatten()
    })
}

/// Spec 056, "The agent knows it's in Studio", the graph's CLI target: a graph the operator file
/// gave Studio is described with the target and graph the agent passes `omnigraph --target
/// <target> --graph <graph>`; a graph added by its address with `"cli":null`, and the agent is
/// told it cannot read that graph's data from the command line, and never to add a target
/// (`omnigraph target add`, the command graph_store names, is nowhere in what it is told). In
/// both, no credential reaches the agent: not the server's token in what it is told, nor in what
/// it is started with.
#[gpui::test]
fn the_agent_is_told_the_cli_target_of_the_graph_shown_and_no_token(cx: &mut TestAppContext) {
    use graph_store::graph_list::{Address, Entry, GraphList, Origin};
    use graph_store::operator_file::{OperatorFile, TARGET_ADD};

    const TOKEN: &str = "og-secret-token-of-the-server";
    let folder = tempfile::tempdir().unwrap();
    let (workspace, cx) = window(cx);
    live_agents(folder.path(), cx);
    let started = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = started.clone();
    // Absolute on every platform: the file is read relative to its folder.
    let file = std::env::temp_dir()
        .join("omnigraph-home")
        .join("config.yaml");
    let mut list = GraphList::new();
    list.add(Entry::new(
        Address::server("https://studio.test", "notes").unwrap(),
        Origin::Config {
            key: "studio-test".into(),
            file: file.clone(),
        },
    ));
    list.add(Entry::new(
        Address::server("https://studio.test", "scratch").unwrap(),
        Origin::Manual,
    ));
    let operator = OperatorFile::parse(
        file,
        "version: 1\ntargets:\n  studio-test:\n    kind: server\n    endpoint: \
         https://studio.test/\n    auth: {provider: anonymous}\n",
    );
    cx.update(|_, cx| {
        graph_store::ConnectionRegistry::init_with_for_tests(
            http_client::FakeHttpClient::with_404_response(),
            std::sync::Arc::new(graph_store::sign_in::MemoryKeychain::default()),
            list,
            operator,
            cx,
        );
        cx.set_global(crate::live::TestPrograms(Box::new(move || {
            Box::new(Capturing(
                Box::new(
                    agent_provider::DemoProvider {
                        clock: std::sync::Arc::new(agent_provider::SystemClock),
                    }
                    .replay(std::time::Duration::ZERO),
                ),
                kept.clone(),
            ))
        })));
        studio_settings::update(cx, |settings| settings.control.enabled = true);
    });
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let handle = cx.update(|window, _| window.window_handle());
    let given = |cx: &mut VisualTestContext| live.read_with(cx, |live, _| live.given.clone());
    let server = graph_store::ServerEntry {
        name: "test".into(),
        url: "https://studio.test".into(),
        source: graph_store::ServerSource::Environment,
        cluster: None,
        known_graphs: Vec::new(),
    };
    let connection = cx.new(|_| {
        graph_store::Connection::new(
            server,
            Some(TOKEN.into()),
            http_client::FakeHttpClient::with_404_response(),
        )
        .unwrap()
    });
    let show_and_say = |graph: &str, text: &str, cx: &mut VisualTestContext| {
        let session =
            cx.new(|cx| GraphSession::new(connection.clone(), graph.into(), "main".into(), cx));
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.set_session(session, window, cx)
        });
        cx.run_until_parked();
        let text = text.to_owned();
        live.update(cx, |live, cx| live.say(text, Some(handle), cx));
        cx.run_until_parked();
    };

    show_and_say("notes", "Read the notes.", cx);
    until(cx, |cx| given(cx).len() == 1);
    let named = given(cx)[0].context.clone().expect("the window");
    assert!(
        named.contains(r#""cli":{"target":"studio-test","graph":"notes"}"#),
        "{named}"
    );

    show_and_say("scratch", "And the scratch graph?", cx);
    until(cx, |cx| given(cx).len() == 2);
    let none = given(cx)[1].context.clone().expect("the window changed");
    assert!(
        none.contains(r#""graph":"server:https://studio.test/scratch""#),
        "{none}"
    );
    assert!(none.contains(r#""cli":null"#), "{none}");

    let launched = live
        .read_with(cx, |live, _| live.launched().cloned())
        .unwrap();
    let told = launched.context.instructions();
    // Finding 4: never told to add a target, which fails for a token over plain HTTP and is left
    // behind in the person's file; with no target, it says it cannot read the graph and asks.
    assert!(!told.contains(TARGET_ADD), "{told}");
    assert!(told.contains("When `cli` is null, you cannot read or write that graph's data"));
    assert!(told.contains("`omnigraph <command> --target <target> --graph <graph>`"));
    for said in [
        &named,
        &none,
        &told,
        &format!("{:?}", started.lock().unwrap()),
    ] {
        assert!(
            !said.contains(TOKEN),
            "no credential reaches the agent: {said}"
        );
    }
}

/// Spec 056, "The agent knows it's in Studio": while the person lets programs control Studio, a
/// live agent starts told so, with the window its first message came from, Studio's data
/// directory and the folder of Studio's own command. Each message carries the window's
/// description, as `omnigraph-studio view --window` gives it, only when it changed since the
/// generation was last told, and its chip says what was shared. Turning control off is a change
/// of scope: the running generation ends, the next is told it may not control Studio, and no
/// description goes with a message, nor does a chip show.
#[gpui::test]
fn the_agent_is_told_of_studio_and_what_the_person_looks_at_while_control_is_on(
    cx: &mut TestAppContext,
) {
    let folder = tempfile::tempdir().unwrap();
    let command = tempfile::tempdir().unwrap();
    let (workspace, cx) = window(cx);
    live_agents(folder.path(), cx);
    let started = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = started.clone();
    cx.update(|_, cx| {
        cx.set_global(crate::live::TestPrograms(Box::new(move || {
            Box::new(Capturing(
                Box::new(
                    agent_provider::DemoProvider {
                        clock: std::sync::Arc::new(agent_provider::SystemClock),
                    }
                    .replay(std::time::Duration::ZERO),
                ),
                kept.clone(),
            ))
        })));
        studio_settings::update(cx, |settings| settings.control.enabled = true);
        crate::set_studio_command(Some(command.path().to_owned()), cx);
    });
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let handle = cx.update(|window, _| window.window_handle());
    let id = studio_workspace::workspace_snapshot::window_id(handle);
    let say = |text: &str, cx: &mut VisualTestContext| {
        let text = text.to_owned();
        live.update(cx, |live, cx| live.say(text, Some(handle), cx));
        cx.run_until_parked();
    };
    let given = |cx: &mut VisualTestContext| live.read_with(cx, |live, _| live.given.clone());

    say("What am I looking at?", cx);
    until(cx, |cx| given(cx).len() == 1);
    let control = agent_provider::StudioControl {
        window: Some(id.clone()),
        data_dir: studio_settings::data_dir(),
        command: Some(command.path().to_owned()),
    };
    let launched = live
        .read_with(cx, |live, _| live.launched().cloned())
        .unwrap();
    assert_eq!(launched.context.control, Some(control.clone()));
    assert_eq!(
        started.lock().unwrap()[0].context,
        launched.context,
        "the program was started with it"
    );
    let first = &given(cx)[0];
    assert_eq!(first.text, "What am I looking at?");
    let context = first.context.as_deref().expect("what the window shows");
    assert!(context.starts_with("<studio-context>"), "{context}");
    assert!(context.contains(&format!("\"id\":\"{id}\"")), "{context}");
    assert_eq!(
        last_chip(&live, cx).as_deref(),
        Some("Looking at: a window with no graph")
    );

    say("And now?", cx);
    until(cx, |cx| given(cx).len() == 2);
    assert_eq!(
        given(cx)[1].context,
        None,
        "nothing changed, nothing is said"
    );
    assert_eq!(last_chip(&live, cx), None);

    // The window shows a graph now: the next message says so.
    let http = http_client::FakeHttpClient::create(|_| async {
        Ok(http_client::http::Response::builder()
            .status(404)
            .body(http_client::AsyncBody::default())
            .unwrap())
    });
    let server = graph_store::ServerEntry {
        name: "test".into(),
        url: "https://studio.test".into(),
        source: graph_store::ServerSource::Environment,
        cluster: None,
        known_graphs: Vec::new(),
    };
    let connection = cx.new(|_| graph_store::Connection::new(server, None, http).unwrap());
    let notes = cx.new(|cx| GraphSession::new(connection, "notes".into(), "main".into(), cx));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_session(notes, window, cx)
    });
    cx.run_until_parked();
    say("And here?", cx);
    until(cx, |cx| given(cx).len() == 3);
    let third = given(cx)[2].context.clone().expect("the window changed");
    assert!(third.contains("notes"), "{third}");
    assert_eq!(
        last_chip(&live, cx).as_deref(),
        Some("Looking at: notes, main")
    );
    // The chip is kept with the message, and read back with it.
    let saved = live.read_with(cx, |live, _| {
        sessions::snapshot(&live.conversation, std::time::Instant::now())
    });
    let user = saved
        .iter()
        .rev()
        .find(|entry| matches!(&***entry, sessions::SavedEntry::User { .. }))
        .unwrap();
    let json = serde_json::to_string(&**user).unwrap();
    assert!(
        json.contains("\"shared\":\"Looking at: notes, main\""),
        "{json}"
    );
    let read: sessions::SavedEntry = serde_json::from_str(&json).unwrap();
    assert_eq!(&read, &**user);

    // Control off: the generation it was started for ends, and the next is told it may not.
    cx.update(|_, cx| studio_settings::update(cx, |s| s.control.enabled = false));
    until(cx, |cx| {
        live.read_with(cx, |live, _| {
            live.launched().is_none() && !live.conversation.is_running()
        })
    });
    say("Still there?", cx);
    until(cx, |cx| given(cx).len() == 4);
    let launched = live
        .read_with(cx, |live, _| live.launched().cloned())
        .unwrap();
    assert_eq!(launched.context.control, None);
    assert_eq!(
        started.lock().unwrap().last().unwrap().context.control,
        None
    );
    assert_eq!(given(cx)[3].context, None);
    assert_eq!(last_chip(&live, cx), None);
}

/// Findings 3, 13 and 22 of the agents' stress test (2026-12-17): the context of a message names
/// the shown graph's schema by its identifiers, and the other windows by their ids, graphs and
/// branches, so the agent can pass `--window` for a graph its own window does not show. A
/// window whose description passes the context's bound is cut inside, its longest lists first,
/// never past the bound, `left_out` says what went, and the chip says it in words.
#[gpui::test]
fn the_agent_is_told_the_schema_the_other_windows_and_what_was_left_out(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (workspace, cx) = window(cx);
    live_agents(folder.path(), cx);
    cx.update(|_, cx| studio_settings::update(cx, |settings| settings.control.enabled = true));
    // A schema far past the context's 32 KiB.
    let dense: String = (0..400)
        .map(|t| {
            let properties: String = (0..8)
                .map(|p| format!("  property_{p}: String?\n"))
                .collect();
            format!("node Type{t:03} {{\n  slug: String @key\n{properties}}}\n")
        })
        .collect();
    let (shown, _served) =
        graph_store::test_server::followed_session(&dense, |_| serde_json::json!([]), cx);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_session(shown, window, cx)
    });
    let server = graph_store::ServerEntry {
        name: "test".into(),
        url: "https://studio.test".into(),
        source: graph_store::ServerSource::Environment,
        cluster: None,
        known_graphs: Vec::new(),
    };
    let connection = cx.new(|_| {
        graph_store::Connection::new(
            server,
            None,
            http_client::FakeHttpClient::with_404_response(),
        )
        .unwrap()
    });
    let topics = cx.new(|cx| GraphSession::new(connection, "topics".into(), "main".into(), cx));
    let opening = cx.update(|_, cx| {
        cx.open_window(Default::default(), |window, cx| {
            cx.new(|cx| Workspace::new(window, cx))
        })
    });
    cx.run_until_parked();
    let other = gpui::block_on(opening).unwrap();
    other
        .update(cx, |workspace, window, cx| {
            workspace.set_session(topics, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let other_id = studio_workspace::workspace_snapshot::window_id(other.into());

    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let handle = cx.update(|window, _| window.window_handle());
    let given = |cx: &mut VisualTestContext| live.read_with(cx, |live, _| live.given.clone());
    let say = |text: &str, cx: &mut VisualTestContext| {
        let text = text.to_owned();
        live.update(cx, |live, cx| live.say(text, Some(handle), cx));
        cx.run_until_parked();
    };

    // The dense window: cut inside, the other windows first.
    say("What am I looking at?", cx);
    until(cx, |cx| given(cx).len() == 1);
    let context = given(cx)[0].context.clone().expect("the window");
    assert!(
        context.len() <= agent_provider::BUDGET.context_bytes,
        "{}",
        context.len()
    );
    assert!(
        context.contains(
            r#""schema":{"state":"loaded","nodes":[{"type":"Type000","key":"slug","properties":[{"name":"slug","type":"String"},"#
        ),
        "{context}"
    );
    assert!(context.contains(r#""panes":[{"#), "{context}");
    assert!(
        context.contains(r#""left_out":[{"path":"/windows/0/schema/nodes","count":"#),
        "{context}"
    );
    assert!(
        context.contains(r#""others":[{"id":"#),
        "the other window stays named while the window's long lists give way: {context}"
    );
    let chip = last_chip(&live, cx).unwrap();
    assert!(
        chip.starts_with("Looking at: knowledge, main · ") && chip.ends_with(" items left out"),
        "{chip}"
    );

    // A window within the bound names the others.
    let server = graph_store::ServerEntry {
        name: "test".into(),
        url: "https://studio.test".into(),
        source: graph_store::ServerSource::Environment,
        cluster: None,
        known_graphs: Vec::new(),
    };
    let connection = cx.new(|_| {
        graph_store::Connection::new(
            server,
            None,
            http_client::FakeHttpClient::with_404_response(),
        )
        .unwrap()
    });
    let scratch = cx.new(|cx| GraphSession::new(connection, "scratch".into(), "main".into(), cx));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_session(scratch, window, cx)
    });
    cx.run_until_parked();
    say("Open the Topic cards.", cx);
    until(cx, |cx| given(cx).len() == 2);
    let context = given(cx)[1].context.clone().expect("the window changed");
    let others = format!(r#""others":[{{"id":"{other_id}","focused":"#);
    assert!(context.contains(&others), "{context}");
    assert!(
        context.contains(r#""graph":"server:https://studio.test/topics","branch":"main"}]"#),
        "{context}"
    );
    assert!(!context.contains("left_out"), "{context}");
    assert_eq!(
        last_chip(&live, cx).as_deref(),
        Some("Looking at: scratch, main")
    );
}
