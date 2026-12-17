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
                Some("studio_node") => json!([{"id": id, "label": label}]),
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
