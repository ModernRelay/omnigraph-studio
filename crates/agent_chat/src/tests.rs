//! The panel in a window: sessions made, switched and kept across the window's graphs.

use gpui::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext};
use graph_store::GraphSession;
use studio_workspace::Workspace;

use crate::{AgentChatPanel, SessionStore, panel_of, sessions, store};

fn window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::in_memory(), cx);
    });
    cx.add_window_view(Workspace::new)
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
        assert_eq!(active.tab_icon(cx), Some(ui::IconName::AiClaude));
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
        Some(sessions::SavedEntry::User { text }) if text == "And the tests?"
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
    let live = cx.update(|_, cx| crate::live::fresh(&store, cx));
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
        created_ms: 1,
        updated_ms: 1,
        entries: vec![std::sync::Arc::new(sessions::SavedEntry::User {
            text: "earlier".into(),
        })],
        ..sessions::SavedSession::empty("kept-before")
    });
    studio_settings::writes_done();

    cx.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        editor::init(cx);
        crate::init_with_store(SessionStore::unread(path.clone()), cx);
    });
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    let panel = panel(&workspace, cx);
    let id = cx.update(|_, cx| panel.read(cx).session().read(cx).id.clone());
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    live.update(cx, |live, cx| {
        live.say("Written while loading".to_owned(), cx)
    });
    cx.run_until_parked();
    cx.cx.update(|cx| cx.shutdown());
    studio_settings::writes_done();

    let mut again = SessionStore::load(path);
    assert!(again.row("kept-before").is_some(), "the history's session");
    let new = read_now(&mut again, &id).expect("the one written while loading");
    assert!(matches!(
        &*new.entries[0],
        sessions::SavedEntry::User { text } if text == "Written while loading"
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

/// Round 2, finding 6: a message accepted by the session made the conversation "running" only
/// when its first event was taken, a moment later. In that moment the last view could let the
/// session go. Accepted work holds the session from the same update that accepted it.
#[gpui::test]
fn accepted_work_holds_its_session_from_the_same_update(cx: &mut TestAppContext) {
    let (_workspace, cx) = window(cx);
    let store = cx.update(|_, cx| store(cx).unwrap());
    let live = cx.update(|_, cx| crate::live::fresh(&store, cx));
    let id = live.read_with(cx, |live, _| live.id.clone());
    live.update(cx, |live, cx| {
        live.attach();
        live.say("Hi".to_owned(), cx);
        // In the same update, the last view goes.
        live.detach(cx);
    });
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
    r#"{"recording":1,"program":"claude","origin":"authored","note":"a message failed before any event is taken"}"#,
    "\n",
    r#"{"seq":1,"ms":0,"dir":"in","line":"{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Hi\"}]}}"}"#,
    "\n",
    r#"{"seq":2,"ms":0,"dir":"out","line":"{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":true,\"result\":\"Not logged in\"}"}"#,
    "\n",
);

/// Sessions run `fixture` strictly, as their agent; what each replay found, in the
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
    programs_play(FAILS_AT_ONCE, cx);
    let panel = panel(&workspace, cx);
    let live = cx.update(|_, cx| panel.read(cx).session().clone());
    let id = live.read_with(cx, |live, _| live.id.clone());
    live.update(cx, |live, cx| live.say("Hi".to_owned(), cx));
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
/// its turn was cut off. Every session is taken once, and kept before its agent is ended.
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
        sessions::SavedEntry::User { text } if text == agent_provider::DEMO_PROMPT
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

/// Fourth review of #235, finding 5: an approval's details were held to a fixed height and a
/// question's card had no bound, so in a short bottom dock the card's controls, or its
/// details, fell outside the dock. The part under the transcript takes its bound from the
/// panel's height: the approval's controls stay in the panel and its details scroll in what
/// is left; a question's card stays in the panel, its options scrolling between its title and
/// its Skip.
#[gpui::test]
fn in_a_short_dock_an_interactions_controls_stay_in_view(cx: &mut TestAppContext) {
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
    for control in ["agent-allow", "request-card-details-toggle", "agent-demo"] {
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
