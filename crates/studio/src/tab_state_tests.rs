//! A tab's state through the control socket (spec 055, Tab state): what an agent asks of a
//! type's rows and a canvas, and what `view` reads back, with Studio's own handlers on a graph a
//! fake server serves. Each test drives Studio only by the control socket's JSON, as an agent
//! does, so the same tests build on a Studio before the tab state and show what it lacked.

use gpui::{TestAppContext, WindowHandle};
use serde_json::{Value, json};
use studio_control::protocol::{Answer, Call};
use studio_workspace::Workspace;

const PROJECTS: &str = "node Project {\n  slug: String @key\n  name: String\n  status: String\n}\n\
    edge DependsOn: Project -> Project\n";

/// A Studio with one window showing a graph of projects, Apollo depending on Zeus, its control
/// socket letting programs in, and the window's id as the control socket names it.
fn studio(cx: &mut TestAppContext) -> (WindowHandle<Workspace>, String) {
    cx.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        studio_settings::keep_changes_in_memory(cx);
        studio_settings::update(cx, |settings| settings.control.enabled = true);
        editor::init(cx);
        type_table::init(cx);
        graph_canvas::init(cx);
        crate::listed_graphs::init(cx);
    });
    let (session, _served) = graph_store::test_server::followed_session(
        PROJECTS,
        |asked| {
            let id = asked["params"]["id"].as_str().unwrap_or("p1").to_owned();
            let label = if id == "p1" { "Apollo" } else { "Zeus" };
            match asked["name"].as_str() {
                // Only Apollo and Zeus exist.
                Some("studio_node") if id == "p1" || id == "p2" => {
                    json!([{"id": id, "label": label}])
                }
                Some("studio_node") => json!([]),
                Some("studio_neighbours") if id == "p1" => json!([{"id": "p2", "label": "Zeus"}]),
                // Apollo depends on Zeus: one each way, by the degrees a page of nodes reads.
                Some("studio_page_degrees") => {
                    let out = asked["query"]
                        .as_str()
                        .unwrap_or_default()
                        .contains("$n dependsOn $m");
                    let ids = asked["params"]["ids"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    let rows: Vec<Value> = ids
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|id| (*id == "p1") == out)
                        .map(|id| json!({"id": id, "n": 1}))
                        .collect();
                    Value::Array(rows)
                }
                Some("studio_neighbours") if id == "p2" => json!([{"id": "p1", "label": "Apollo"}]),
                Some(name) if name.starts_with("studio_") => json!([]),
                _ => {
                    json!([{"n": {"@id": "p1", "slug": "p1", "name": "Apollo", "status": "active"}}])
                }
            }
        },
        cx,
    );
    cx.run_until_parked();
    // The graph is one of the person's list, which a link must name to be shown, on the
    // connection the session reads through.
    let (registry, _) = cx.update(graph_store::ConnectionRegistry::init_for_tests);
    let connection = session.read_with(cx, |session, _| session.connection.clone());
    registry.update(cx, |registry, cx| {
        registry.hold_connection_for_tests(connection);
        let address =
            graph_store::graph_list::Address::server("http://127.0.0.1:8787", "knowledge").unwrap();
        let entry =
            graph_store::graph_list::Entry::new(address, graph_store::graph_list::Origin::Manual);
        registry.add_entry(entry, cx);
    });
    let handle = cx.add_window(|window, cx| {
        let mut workspace = Workspace::new(window, cx);
        workspace.start_with_no_saved_tabs();
        workspace.set_session(session, window, cx);
        workspace
    });
    settle(cx);
    let id = studio_workspace::workspace_snapshot::window_id(handle.into());
    (handle, id)
}

/// Lets reads, layouts and drawing settle.
fn settle(cx: &mut TestAppContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(50));
    }
    cx.run_until_parked();
}

/// A call to the control socket, answered as it answers it.
fn call(method: &str, params: Value, cx: &mut TestAppContext) -> Answer {
    let call = Call {
        id: json!(1),
        method: method.into(),
        params,
    };
    let task = cx.update(|cx| cx.spawn(async move |cx| studio_control::answer(&call, cx).await));
    settle(cx);
    cx.foreground_executor().block_test(task)
}

/// `do name args` in `window`, in `tab` when one is named.
fn run(
    name: &str,
    args: Value,
    window: &str,
    tab: Option<&str>,
    cx: &mut TestAppContext,
) -> Answer {
    let mut params = json!({"name": name, "args": args, "window": window});
    if let Some(tab) = tab {
        params["tab"] = json!(tab);
    }
    call("do", params, cx)
}

/// The tabs of the window's first pane as `view` describes them, and the one in front.
fn tabs(window: &str, cx: &mut TestAppContext) -> (Vec<Value>, Option<String>) {
    let view = call("view", json!({"window": window}), cx).expect("view answers");
    let pane = &view["windows"][0]["panes"][0];
    let tabs = pane["tabs"].as_array().cloned().unwrap_or_default();
    let front = pane["active"]
        .as_u64()
        .and_then(|at| tabs.get(at as usize))
        .and_then(|tab| tab["id"].as_str())
        .map(str::to_owned);
    (tabs, front)
}

fn tab<'a>(tabs: &'a [Value], id: &str) -> &'a Value {
    tabs.iter()
        .find(|tab| tab["id"] == id)
        .unwrap_or_else(|| panic!("{id} is described: {tabs:?}"))
}

fn active() -> Value {
    json!([{"property": "status", "op": "eq", "value": "active"}])
}

fn opened(answer: &Answer) -> Vec<String> {
    answer.as_ref().expect("done")["changed"]["tabs_opened"]
        .as_array()
        .map(|tabs| {
            tabs.iter()
                .filter_map(|tab| tab.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Problem 1: a type's rows under filters are another tab than its unfiltered table. Before,
/// `OpenType` with filters found the open unfiltered table, left it as it was and answered
/// that nothing changed.
#[gpui::test]
fn filtered_rows_open_in_a_tab_of_their_own(cx: &mut TestAppContext) {
    let (_, window) = studio(cx);
    let all = opened(&run(
        "studio_graph::OpenType",
        json!({"type_name": "Project"}),
        &window,
        None,
        cx,
    ));
    assert_eq!(all.len(), 1);
    let answer = run(
        "studio_graph::OpenType",
        json!({"type_name": "Project", "filters": active()}),
        &window,
        None,
        cx,
    );
    let filtered = opened(&answer);
    assert_eq!(filtered.len(), 1, "a tab of its own: {answer:?}");
    assert_ne!(filtered, all);
    let (tabs, front) = tabs(&window, cx);
    assert_eq!(front.as_deref(), Some(filtered[0].as_str()));
    assert_eq!(
        tab(&tabs, &filtered[0])["shows"]["set"]["view"]["filters"],
        active()
    );
    assert_eq!(
        tab(&tabs, &all[0])["shows"]["set"]["view"].get("filters"),
        None
    );
}

/// Problem 2: cards shown as a table keep their rows and order. Before, the view strip's Table
/// went to the type's open unfiltered table.
#[gpui::test]
fn cards_shown_as_a_table_keep_their_rows(cx: &mut TestAppContext) {
    let (_, window) = studio(cx);
    let all = opened(&run(
        "studio_graph::OpenType",
        json!({"type_name": "Project"}),
        &window,
        None,
        cx,
    ));
    let cards = opened(&run(
        "studio_graph::ShowSetInCards",
        json!({"title": "Active projects", "type_name": "Project", "filters": active(),
               "sort": {"property": "name", "descending": true}}),
        &window,
        None,
        cx,
    ));
    assert_eq!(cards.len(), 1);
    let table = opened(&run(
        "studio_graph::OpenAsTable",
        json!({}),
        &window,
        None,
        cx,
    ));
    assert_eq!(table.len(), 1, "a table of the cards' rows");
    assert_ne!(table, all, "not the type's unfiltered table");
    let (tabs, front) = tabs(&window, cx);
    assert_eq!(front.as_deref(), Some(table[0].as_str()));
    let view = &tab(&tabs, &table[0])["shows"]["set"]["view"];
    assert_eq!(view["filters"], active());
    assert_eq!(
        view["sort"],
        json!({"property": "name", "descending": true})
    );
    assert_eq!(
        view.get("shape"),
        None,
        "a table, which is the shape left unsaid"
    );
}

/// Problem 3: `view` says what a filtered tab shows, and its link opens that tab again rather
/// than an unfiltered one. Before, a filtered Cards tab read as the type alone, and its link
/// opened the type's unfiltered cards.
#[gpui::test]
fn a_tab_says_what_it_shows_and_its_link_opens_it(cx: &mut TestAppContext) {
    let (_, window) = studio(cx);
    let cards = opened(&run(
        "studio_graph::ShowSetInCards",
        json!({"title": "Active projects", "type_name": "Project", "filters": active()}),
        &window,
        None,
        cx,
    ));
    let (tabs_now, _) = tabs(&window, cx);
    let described = tab(&tabs_now, &cards[0]).clone();
    assert_eq!(described["view"], "cards");
    assert_eq!(described["shows"]["set"]["view"]["filters"], active());
    assert_eq!(described["shows"]["set"]["view"]["shape"], "cards");
    let link = described["link"].as_str().expect("a link").to_owned();
    assert!(link.contains("shows="), "{link}");

    run(
        "studio_graph::OpenType",
        json!({"type_name": "Project"}),
        &window,
        None,
        cx,
    )
    .unwrap();
    let back = run("studio::ShowLink", json!({"url": link}), &window, None, cx).expect("shown");
    assert!(opened(&Ok(back.clone())).is_empty(), "no duplicate: {back}");
    assert_eq!(back["changed"]["focus"]["tab"], json!(cards[0]));
}

/// Problem 4: a tab comes to the front by its id, and one in front already is declined.
#[gpui::test]
fn a_tab_comes_to_the_front_by_its_id(cx: &mut TestAppContext) {
    let (_, window) = studio(cx);
    let first = opened(&run(
        "studio_graph::OpenType",
        json!({"type_name": "Project"}),
        &window,
        None,
        cx,
    ));
    run(
        "studio_graph::OpenType",
        json!({"type_name": "Project", "filters": active()}),
        &window,
        None,
        cx,
    )
    .unwrap();
    let back = run(
        "studio::ActivateTab",
        json!({"tab": first[0]}),
        &window,
        None,
        cx,
    )
    .expect("in front");
    assert_eq!(back["changed"]["focus"]["tab"], json!(first[0]));
    assert_eq!(tabs(&window, cx).1.as_deref(), Some(first[0].as_str()));
    let again = run(
        "studio::ActivateTab",
        json!({"tab": first[0]}),
        &window,
        None,
        cx,
    )
    .unwrap_err();
    assert_eq!(again.code, studio_control::protocol::Code::Declined);
    assert!(
        again.message.contains("in front already"),
        "{}",
        again.message
    );
    let none = run(
        "studio::ActivateTab",
        json!({"tab": "tab:999999"}),
        &window,
        None,
        cx,
    )
    .unwrap_err();
    assert_eq!(none.code, studio_control::protocol::Code::Declined);
}

/// Problem 5: an open table's filters, order and columns change in place, named by its tab,
/// wherever the window's keyboard is; a view the table cannot show whole is refused, and
/// nothing changes. A canvas node expands the same way. `view` reads back both.
#[gpui::test]
fn an_open_tabs_view_and_a_canvas_change_in_place(cx: &mut TestAppContext) {
    let (_, window) = studio(cx);
    let table = opened(&run(
        "studio_graph::OpenType",
        json!({"type_name": "Project"}),
        &window,
        None,
        cx,
    ));
    let canvas = opened(&run(
        "studio_graph::ShowNodeOnCanvas",
        json!({"type_name": "Project", "id": "p1"}),
        &window,
        None,
        cx,
    ));
    assert_eq!(canvas.len(), 1);
    // The canvas is in front of the pane; the table behind it is brought forward by id.
    run(
        "studio::ActivateTab",
        json!({"tab": table[0]}),
        &window,
        None,
        cx,
    )
    .unwrap();
    let shown = run(
        "studio_graph::ShowView",
        json!({"view": {"filters": active(), "sort": {"property": "name", "descending": false}}}),
        &window,
        Some(&table[0]),
        cx,
    )
    .expect("shown");
    assert_eq!(shown["changed"]["tabs_changed"], json!([table[0]]));
    assert!(opened(&Ok(shown)).is_empty());
    let refused = run(
        "studio_graph::ShowView",
        json!({"view": {"filters": [{"property": "owner", "op": "is_empty", "value": null}]}}),
        &window,
        Some(&table[0]),
        cx,
    )
    .unwrap_err();
    assert!(
        refused.message.contains("Project has no owner"),
        "{}",
        refused.message
    );

    run(
        "studio::ActivateTab",
        json!({"tab": canvas[0]}),
        &window,
        None,
        cx,
    )
    .unwrap();
    let apollo = json!({"type_name": "Project", "id": "p1"});
    let zeus = json!({"type_name": "Project", "id": "p2"});
    let first = run(
        "studio_canvas::ExpandNeighbourhood",
        json!({"nodes": [apollo]}),
        &window,
        Some(&canvas[0]),
        cx,
    );
    assert!(first.is_ok(), "Apollo's relationships open: {first:?}");
    let expanded = run(
        "studio_canvas::ExpandNeighbourhood",
        json!({"nodes": [zeus]}),
        &window,
        Some(&canvas[0]),
        cx,
    );
    assert!(expanded.is_ok(), "{expanded:?}");

    let (tabs, _) = tabs(&window, cx);
    let view = &tab(&tabs, &table[0])["shows"]["set"]["view"];
    assert_eq!(view["filters"], active());
    assert_eq!(view["sort"]["property"], "name");
    let walk = &tab(&tabs, &canvas[0])["shows"]["canvas"];
    assert_eq!(walk["root"], apollo);
    assert!(
        walk["expanded"].as_array().unwrap().contains(&zeus),
        "{walk}"
    );
}

/// Every call that changes nothing `view` describes answers `declined`, whatever the action:
/// before, opening a tab that was already in front answered as done.
#[gpui::test]
fn a_call_that_changes_nothing_is_declined(cx: &mut TestAppContext) {
    let (_, window) = studio(cx);
    run(
        "studio_graph::OpenType",
        json!({"type_name": "Project"}),
        &window,
        None,
        cx,
    )
    .unwrap();
    let again = run(
        "studio_graph::OpenType",
        json!({"type_name": "Project"}),
        &window,
        None,
        cx,
    )
    .unwrap_err();
    assert_eq!(again.code, studio_control::protocol::Code::Declined);
    assert!(
        again.message.contains("changed nothing"),
        "{}",
        again.message
    );
}

fn declined(answer: Answer) -> String {
    let error = answer.expect_err("declined");
    assert_eq!(
        error.code,
        studio_control::protocol::Code::Declined,
        "{}",
        error.message
    );
    error.message
}

fn left_out(answer: &Answer) -> Value {
    answer.as_ref().expect("done")["changed"]["left_out"].clone()
}

/// Finding 1 of the stress run (2026-12-17): a view whose order or filter names a property the
/// type lacks is declined with why, as a table or as cards, new or open, and Studio carries on.
/// Before, the tab told its refusal by updating the workspace from inside the workspace's own
/// update, and GPUI panicked: "cannot update Workspace while it is already being updated".
#[gpui::test]
fn a_view_no_tab_can_show_is_declined_and_studio_carries_on(cx: &mut TestAppContext) {
    let (_, window) = studio(cx);
    let created_at = json!({"property": "created_at", "descending": true});
    for shape in ["table", "cards"] {
        let message = declined(run(
            "studio_graph::OpenView",
            json!({"view": {"type": "Project", "shape": shape, "sort": created_at}}),
            &window,
            None,
            cx,
        ));
        assert!(
            message.contains("cannot be ordered by created_at"),
            "{shape}: {message}"
        );
        let message = declined(run(
            "studio_graph::OpenView",
            json!({"view": {"type": "Project", "shape": shape,
                "filters": [{"property": "created_at", "op": "is_empty", "value": null}]}}),
            &window,
            None,
            cx,
        ));
        assert!(
            message.contains("Project has no created_at"),
            "{shape}: {message}"
        );
    }
    assert!(tabs(&window, cx).0.is_empty(), "a refusal opens nothing");

    // A tab that is open already is asked the same, and is left as it was.
    let table = opened(&run(
        "studio_graph::OpenType",
        json!({"type_name": "Project"}),
        &window,
        None,
        cx,
    ));
    let message = declined(run(
        "studio_graph::OpenView",
        json!({"view": {"type": "Project", "sort": created_at}}),
        &window,
        None,
        cx,
    ));
    assert!(message.contains("created_at"), "{message}");
    assert_eq!(
        tab(&tabs(&window, cx).0, &table[0])["shows"]["set"]["view"].get("sort"),
        None
    );

    // Cards shown in another order change in place, which a preview's keep told the workspace
    // from inside its update before.
    let cards = opened(&run(
        "studio_graph::OpenView",
        json!({"view": {"type": "Project", "shape": "cards",
            "sort": {"property": "name", "descending": true}}}),
        &window,
        None,
        cx,
    ));
    assert_eq!(cards.len(), 1);
    let resorted = run(
        "studio_graph::OpenView",
        json!({"view": {"type": "Project", "shape": "cards",
            "sort": {"property": "name", "descending": false}}}),
        &window,
        None,
        cx,
    )
    .expect("shown in place");
    assert_eq!(resorted["changed"]["tabs_changed"], json!(cards));
    // Studio still answers.
    assert!(call("view", json!({"window": window}), cx).is_ok());
}

/// Finding 5: a shape change shows what it can and says what it left out, one rule for every
/// shape change. Before, the view strip's Cards dropped a table's grouping and hidden columns
/// unsaid, while `OpenView` refused them.
#[gpui::test]
fn a_shape_change_says_what_it_left_out(cx: &mut TestAppContext) {
    let (_, window) = studio(cx);
    let grouped = json!({"type": "Project", "group_by": "status", "hidden": ["name"]});
    let table = opened(&run(
        "studio_graph::OpenView",
        json!({"view": grouped}),
        &window,
        None,
        cx,
    ));
    let view = tab(&tabs(&window, cx).0, &table[0])["shows"]["set"]["view"].clone();
    assert_eq!(view["group_by"], "status", "{view}");
    let cards = run(
        "studio_graph::OpenAsCards",
        json!({}),
        &window,
        Some(&table[0]),
        cx,
    );
    assert_eq!(opened(&cards).len(), 1, "{cards:?}");
    assert_eq!(left_out(&cards), json!(["group_by", "hidden"]));

    let asked = run(
        "studio_graph::OpenView",
        json!({"view": {"type": "Project", "shape": "cards", "filters": active(), "group_by": "status"}}),
        &window,
        None,
        cx,
    );
    assert_eq!(opened(&asked).len(), 1, "{asked:?}");
    assert_eq!(left_out(&asked), json!(["group_by"]));
}

/// Finding 6: a call never closes a tab it did not name, and a tab whose view was changed is
/// no longer a preview. Before, an agent's `OpenAsCards` replaced the unrelated preview table
/// another call had filtered.
#[gpui::test]
fn a_call_closes_no_tab_it_did_not_name(cx: &mut TestAppContext) {
    let (handle, window) = studio(cx);
    let preview = opened(&run(
        "studio_graph::OpenView",
        json!({"view": {"type": "Project"}, "preview": true}),
        &window,
        None,
        cx,
    ));
    assert_eq!(preview.len(), 1);
    let next = run(
        "studio_graph::OpenView",
        json!({"view": {"type": "Project", "filters": active()}, "preview": true}),
        &window,
        None,
        cx,
    )
    .expect("opened");
    assert_eq!(next["changed"].get("tabs_closed"), None, "{next}");
    let (all, _) = tabs(&window, cx);
    assert!(all.iter().any(|tab| tab["id"] == preview[0]));

    // A preview the person opens and a program changes is kept by the change: the person's
    // next preview opens beside it.
    let person = |status: &str, cx: &mut TestAppContext| {
        handle
            .update(cx, |_, window, cx| {
                studio_actions::registry::dispatch(
                    "studio_graph::OpenType",
                    Some(json!({"type_name": "Project", "preview": true,
                        "filters": [{"property": "status", "op": "eq", "value": status}]})),
                    window,
                    cx,
                )
                .unwrap();
            })
            .unwrap();
        settle(cx);
    };
    person("paused", cx);
    let theirs = tabs(&window, cx).1.expect("the person's preview");
    run(
        "studio_graph::ShowView",
        json!({"view": {"filters": [{"property": "status", "op": "eq", "value": "done"}]}}),
        &window,
        Some(&theirs),
        cx,
    )
    .expect("changed");
    person("cancelled", cx);
    let (after, _) = tabs(&window, cx);
    assert!(
        after.iter().any(|tab| tab["id"] == json!(theirs)),
        "a tab whose view changed stays: {after:?}"
    );
}

/// Finding 8: an expansion's depth is done or refused, and what lands after the answer is
/// `pending`, never `declined`. Before, depth 3 was taken as 2, and depth 2 over a first level
/// opened already answered "changed nothing", then opened its second level after the answer.
#[gpui::test]
fn an_expansion_is_done_to_its_depth_or_refused(cx: &mut TestAppContext) {
    let (_, window) = studio(cx);
    let canvas = opened(&run(
        "studio_graph::ShowNodeOnCanvas",
        json!({"type_name": "Project", "id": "p1"}),
        &window,
        None,
        cx,
    ));
    let apollo = json!({"type_name": "Project", "id": "p1"});
    let zeus = json!({"type_name": "Project", "id": "p2"});
    let message = declined(run(
        "studio_canvas::ExpandNeighbourhood",
        json!({"nodes": [apollo], "depth": 3}),
        &window,
        Some(&canvas[0]),
        cx,
    ));
    assert!(
        message.contains("depth 1") && message.contains("not 3"),
        "{message}"
    );
    run(
        "studio_canvas::ExpandNeighbourhood",
        json!({"nodes": [apollo]}),
        &window,
        Some(&canvas[0]),
        cx,
    )
    .ok();
    let deeper = run(
        "studio_canvas::ExpandNeighbourhood",
        json!({"nodes": [apollo], "depth": 2, "confirm": true}),
        &window,
        Some(&canvas[0]),
        cx,
    )
    .expect("the second level opens");
    assert_eq!(deeper["changed"]["tabs_changed"], json!(canvas), "{deeper}");
    let pending = deeper["pending"].to_string();
    assert!(pending.contains("second level"), "{deeper}");
    settle(cx);
    let walk = tab(&tabs(&window, cx).0, &canvas[0])["shows"]["canvas"].clone();
    assert!(
        walk["expanded"].as_array().unwrap().contains(&zeus),
        "{walk}"
    );
}

/// Finding 9: a canvas of a node that does not exist is declined with the read's words, and
/// nothing opens. Before, it answered success, and `view` called the missing node the root.
#[gpui::test]
fn a_canvas_of_a_node_that_does_not_exist_is_declined(cx: &mut TestAppContext) {
    let (_, window) = studio(cx);
    let message = declined(run(
        "studio_graph::ShowNodeOnCanvas",
        json!({"type_name": "Project", "id": "nope"}),
        &window,
        None,
        cx,
    ));
    assert!(
        message.contains("There is no Project nope in this graph"),
        "{message}"
    );
    assert!(tabs(&window, cx).0.is_empty(), "nothing opened");
    let apollo = run(
        "studio_graph::ShowNodeOnCanvas",
        json!({"type_name": "Project", "id": "p1"}),
        &window,
        None,
        cx,
    );
    assert_eq!(
        opened(&apollo).len(),
        1,
        "a node that exists opens: {apollo:?}"
    );
}

/// Findings 18 and 19: a filtered table is titled by its rows, as cards are, and a view that is
/// not saved has no name at all, in `view` and in its link.
#[gpui::test]
fn an_unsaved_view_is_titled_by_its_rows_and_has_no_name(cx: &mut TestAppContext) {
    let (handle, window) = studio(cx);
    let filtered = opened(&run(
        "studio_graph::OpenType",
        json!({"type_name": "Project", "filters": active()}),
        &window,
        None,
        cx,
    ));
    let described = tab(&tabs(&window, cx).0, &filtered[0]).clone();
    let view = &described["shows"]["set"]["view"];
    assert_eq!(view.get("name"), None, "{view}");
    let link = described["link"].as_str().unwrap();
    assert!(!link.contains("%22name%22"), "{link}");
    let titles: Vec<String> = handle
        .update(cx, |workspace, _, cx| {
            workspace
                .all_items()
                .map(|item| item.tab_title(cx).to_string())
                .collect()
        })
        .unwrap();
    assert_eq!(titles, ["Project, active"]);
}

/// Trace item F6: `do` answers with what each tab it opened or changed now shows, the same
/// `shows` value `view` gives, and what lands after the answer is `pending`. Before, the answer
/// named the tabs only, and agents read `view` back, often after a `sleep`.
#[gpui::test]
fn an_answer_says_what_each_tab_it_changed_shows(cx: &mut TestAppContext) {
    let (_, window) = studio(cx);
    let answer = run(
        "studio_graph::OpenView",
        json!({"view": {"type": "Project", "filters": active()}}),
        &window,
        None,
        cx,
    )
    .expect("opened");
    let table = answer["changed"]["tabs_opened"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let (now, _) = tabs(&window, cx);
    assert_eq!(
        answer["changed"]["shows"][&table],
        tab(&now, &table)["shows"]
    );

    let shown = run(
        "studio_graph::ShowView",
        json!({"view": {"filters": active(), "sort": {"property": "name", "descending": true}}}),
        &window,
        Some(&table),
        cx,
    )
    .expect("shown");
    let (now, _) = tabs(&window, cx);
    assert_eq!(
        shown["changed"]["shows"][&table],
        tab(&now, &table)["shows"]
    );
    assert_eq!(
        shown["changed"]["shows"][&table]["set"]["view"]["sort"]["property"],
        "name"
    );

    // A canvas's reads and layout land after the answer: what the answer shows is so then, and
    // anything still to land is pending.
    let opened = run(
        "studio_graph::ShowNodeOnCanvas",
        json!({"type_name": "Project", "id": "p1"}),
        &window,
        None,
        cx,
    )
    .expect("opened");
    let canvas = opened["changed"]["tabs_opened"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let expanded = run(
        "studio_canvas::ExpandNeighbourhood",
        json!({"nodes": [{"type_name": "Project", "id": "p1"}]}),
        &window,
        Some(&canvas),
        cx,
    )
    .expect("expanded");
    let answered = expanded["changed"]["shows"][&canvas].clone();
    assert!(answered["canvas"].is_object(), "{expanded}");
    let (later, _) = tabs(&window, cx);
    let landed = tab(&later, &canvas)["shows"].clone();
    if answered != landed {
        assert!(
            expanded["pending"].to_string().contains(&canvas),
            "what changed after the answer was pending in it: {expanded} then {landed}"
        );
    }
}

/// Trace item F5: a decline names what would work, from the schema and the canvas. Before, ten
/// guessed sort properties drew ten declines that named none, and a node the graph lacks was
/// "not drawn on this canvas", like one it has.
#[gpui::test]
fn a_decline_names_what_would_work(cx: &mut TestAppContext) {
    let (_, window) = studio(cx);
    let table = opened(&run(
        "studio_graph::OpenType",
        json!({"type_name": "Project"}),
        &window,
        None,
        cx,
    ));
    let sort = declined(run(
        "studio_graph::ShowView",
        json!({"view": {"sort": {"property": "created_at", "descending": true}}}),
        &window,
        Some(&table[0]),
        cx,
    ));
    for property in ["`name`", "`status`"] {
        assert!(sort.contains(property), "{sort}");
    }
    assert!(sort.contains("can be ordered by"), "{sort}");
    let filter = declined(run(
        "studio_graph::ShowView",
        json!({"view": {"filters": [{"property": "owner", "op": "is_empty", "value": null}]}}),
        &window,
        Some(&table[0]),
        cx,
    ));
    assert!(filter.contains("can be filtered by"), "{filter}");
    assert!(
        filter.contains("`status`") && filter.contains("`out:DependsOn`"),
        "{filter}"
    );

    let canvas = opened(&run(
        "studio_graph::ShowNodeOnCanvas",
        json!({"type_name": "Project", "id": "p1"}),
        &window,
        None,
        cx,
    ));
    let missing = declined(run(
        "studio_canvas::SelectNode",
        json!({"type_name": "Project", "id": "nope"}),
        &window,
        Some(&canvas[0]),
        cx,
    ));
    assert!(
        missing.contains("no Project nope in this graph"),
        "{missing}"
    );
    let undrawn = declined(run(
        "studio_canvas::SelectNode",
        json!({"type_name": "Project", "id": "p2"}),
        &window,
        Some(&canvas[0]),
        cx,
    ));
    assert!(
        undrawn.contains("Project p2 is in the graph but not drawn"),
        "{undrawn}"
    );
}

/// Trace item F12: a call named to a tab acts on that tab wherever it is, without bringing it
/// forward; an action that works only on the tab in front is declined with why. Before, every
/// call named to a tab behind another was refused until `ActivateTab`.
#[gpui::test]
fn a_call_named_to_a_tab_acts_on_it_where_it_is(cx: &mut TestAppContext) {
    let (_, window) = studio(cx);
    let table = opened(&run(
        "studio_graph::OpenType",
        json!({"type_name": "Project"}),
        &window,
        None,
        cx,
    ));
    let canvas = opened(&run(
        "studio_graph::ShowNodeOnCanvas",
        json!({"type_name": "Project", "id": "p1"}),
        &window,
        None,
        cx,
    ));
    assert_eq!(tabs(&window, cx).1.as_deref(), Some(canvas[0].as_str()));
    let shown = run(
        "studio_graph::ShowView",
        json!({"view": {"filters": active()}}),
        &window,
        Some(&table[0]),
        cx,
    )
    .expect("the table behind the canvas changes");
    assert_eq!(shown["changed"]["tabs_changed"], json!(table));
    assert_eq!(shown["changed"].get("focus"), None, "nothing came forward");
    assert_eq!(tabs(&window, cx).1.as_deref(), Some(canvas[0].as_str()));

    // The canvas, behind the table now, expands where it is.
    run(
        "studio::ActivateTab",
        json!({"tab": table[0]}),
        &window,
        None,
        cx,
    )
    .unwrap();
    let expanded = run(
        "studio_canvas::ExpandNeighbourhood",
        json!({"nodes": [{"type_name": "Project", "id": "p1"}]}),
        &window,
        Some(&canvas[0]),
        cx,
    )
    .expect("the canvas behind the table expands");
    assert_eq!(expanded["changed"]["tabs_changed"], json!(canvas));
    assert_eq!(tabs(&window, cx).1.as_deref(), Some(table[0].as_str()));

    // The view strip acts on the tab in front, so a tab behind declines it, with why.
    let strip = declined(run(
        "studio_graph::OpenAsCards",
        json!({}),
        &window,
        Some(&canvas[0]),
        cx,
    ));
    assert!(strip.contains("acts on the tab in front"), "{strip}");
}
