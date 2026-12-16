//! Creating and changing a graph's saved views from their whole shape (spec 055): `CreateView`
//! and `UpdateView`, which an agent runs as the person would, through Studio's one settings
//! writer (`studio_settings::update`). What the person does from a tab, saving what it shows,
//! is the tab's own (`SaveView`, `SaveViewAsNew`).

use std::time::{Duration, Instant};

use gpui::{App, Context, Entity, Global};
use graph_store::{ConnectionRegistry, GraphSession};
use studio_actions::graph::{CreateView, UpdateView};
use studio_settings::{SavedView, StudioSettings};
use studio_workspace::{ToastKind, Workspace};

/// How long a `CreateView` call is remembered by its idempotency key.
const REMEMBERED: Duration = Duration::from_secs(10 * 60);
/// The longest idempotency key.
const KEY_MAX: usize = 128;

/// The `CreateView` calls of the last 10 minutes that named an idempotency key: the key and
/// when it came.
#[derive(Default)]
struct Created(Vec<(String, Instant)>);

impl Global for Created {}

/// Saves the view `action` describes, or says in a toast why it does not.
pub(crate) fn create_view(
    workspace: &mut Workspace,
    action: &CreateView,
    cx: &mut Context<Workspace>,
) {
    let now = cx.background_executor().now();
    if let Some(key) = &action.idempotency_key {
        if key.len() > KEY_MAX {
            return refuse(
                workspace,
                format!("The view was not saved: an idempotency key is at most {KEY_MAX} bytes."),
                cx,
            );
        }
        let created = cx.default_global::<Created>();
        created
            .0
            .retain(|(_, when)| now.saturating_duration_since(*when) < REMEMBERED);
        if created.0.iter().any(|(made, _)| made == key) {
            return;
        }
    }
    let open = open_graphs(workspace, cx);
    if let Err(reason) = creatable(&action.graph, &action.view, &open, cx) {
        return refuse(workspace, format!("The view was not saved: {reason}"), cx);
    }
    let (graph, view) = (action.graph.clone(), action.view.clone());
    studio_settings::update(cx, move |settings| {
        settings.add_view(&graph, view);
    });
    if let Some(key) = action.idempotency_key.clone() {
        cx.default_global::<Created>().0.push((key, now));
    }
}

/// Why `view` cannot be saved as a new view of `graph`, if it cannot.
fn creatable(graph: &str, view: &SavedView, open: &[Session], cx: &App) -> Result<(), String> {
    known(graph, open, cx)?;
    if !view.id.is_empty() {
        return Err("Studio gives a new view its id, so `view` names none.".into());
    }
    let name = view.name.trim();
    if name.is_empty() {
        return Err("a view needs a name.".into());
    }
    if StudioSettings::get(cx).view_name_taken(graph, name, None) {
        return Err(format!("another view of the graph is named “{name}”."));
    }
    match (view.type_name.is_empty(), &view.query) {
        (true, None) => {
            Err("a view shows a type or runs a query, and this one names neither.".into())
        }
        (false, Some(_)) => {
            Err("a view shows a type or runs a query, and this one names both.".into())
        }
        (false, None) => known_type(graph, &view.type_name, open, cx),
        (true, Some(_)) => Ok(()),
    }
}

/// Changes the view `action` names, or says in a toast why it does not.
pub(crate) fn update_view(
    workspace: &mut Workspace,
    action: &UpdateView,
    cx: &mut Context<Workspace>,
) {
    let open = open_graphs(workspace, cx);
    let shown = match changed(action, &open, cx) {
        Ok(shown) => shown,
        Err(reason) => {
            return refuse(workspace, format!("The view was not changed: {reason}"), cx);
        }
    };
    let (graph, id, name) = (action.graph.clone(), action.id.clone(), action.name.clone());
    studio_settings::update(cx, move |settings| {
        if let Some(shown) = &shown {
            settings.update_view(&graph, &id, shown);
        }
        if let Some(name) = &name {
            settings.rename_view(&graph, &id, name);
        }
    });
}

/// What the view `action` names shows once changed, when `view` changes it; or why it cannot
/// be changed so.
fn changed(action: &UpdateView, open: &[Session], cx: &App) -> Result<Option<SavedView>, String> {
    known(&action.graph, open, cx)?;
    let settings = StudioSettings::get(cx);
    let Some(saved) = settings.view(&action.graph, &action.id) else {
        return Err(format!(
            "the graph has no view with the id “{}”.",
            action.id
        ));
    };
    if let Some(name) = &action.name {
        let name = name.trim();
        if name.is_empty() {
            return Err("a view needs a name.".into());
        }
        if settings.view_name_taken(&action.graph, name, Some(&action.id)) {
            return Err(format!("another view of the graph is named “{name}”."));
        }
    }
    let Some(view) = &action.view else {
        return Ok(None);
    };
    if !view.id.is_empty() && view.id != saved.key() {
        return Err("`view` names another view's id.".into());
    }
    if !view.type_name.is_empty() && view.type_name != saved.type_name {
        return Err(format!(
            "the view shows {}, and its type stays.",
            if saved.type_name.is_empty() {
                "a query".to_owned()
            } else {
                saved.type_name.clone()
            }
        ));
    }
    // A query's view keeps its query, whose parameters may change; a type's view takes none.
    let query = match (&saved.query, &view.query) {
        (None, None) => None,
        (None, Some(_)) => return Err("the view shows a type, and runs no query.".into()),
        (Some(saved), None) => Some(saved.clone()),
        (Some(saved), Some(query)) => {
            if (&query.stored, &query.file, &query.name)
                != (&saved.stored, &saved.file, &saved.name)
            {
                return Err(format!(
                    "the view runs {}, and its query stays.",
                    saved.label()
                ));
            }
            Some(query.clone())
        }
    };
    Ok(Some(SavedView {
        type_name: saved.type_name.clone(),
        query,
        ..view.clone()
    }))
}

/// Whether `graph` is one Studio knows: in its list, or open in a window.
fn known(graph: &str, open: &[Session], cx: &App) -> Result<(), String> {
    let listed = ConnectionRegistry::try_global(cx).is_some_and(|registry| {
        registry
            .read(cx)
            .entries()
            .iter()
            .any(|entry| entry.address.key() == graph)
    });
    if listed || session_of(graph, open, cx).is_some() {
        Ok(())
    } else {
        Err(format!("“{graph}” is not a graph of your list."))
    }
}

/// Whether the graph's schema, where a window has read it, has the type `type_name`. A graph
/// whose schema no window holds is not checked: the view says so when it is opened.
fn known_type(graph: &str, type_name: &str, open: &[Session], cx: &App) -> Result<(), String> {
    let schema = session_of(graph, open, cx).and_then(|session| session.read(cx).schema_model());
    match schema {
        Some(schema) if schema.node(type_name).is_none() && schema.edge(type_name).is_none() => {
            Err(format!("the graph's schema has no type {type_name}."))
        }
        _ => Ok(()),
    }
}

type Session = Entity<GraphSession>;

/// Every window's open graphs: this workspace's, which an action is updating and so cannot be
/// read as an entity, and the other windows'.
fn open_graphs(here: &Workspace, cx: &Context<Workspace>) -> Vec<Session> {
    let others = studio_workspace::workspaces(cx)
        .into_iter()
        .filter(|(workspace, _)| workspace.entity_id() != cx.entity_id())
        .flat_map(|(workspace, _)| workspace.read(cx).open_graphs());
    here.open_graphs()
        .into_iter()
        .chain(others)
        .map(|(session, _)| session)
        .collect()
}

/// The session of `graph` among those open.
fn session_of<'a>(graph: &str, open: &'a [Session], cx: &App) -> Option<&'a Session> {
    open.iter()
        .find(|session| session.read(cx).overrides_key() == graph)
}

fn refuse(workspace: &mut Workspace, message: String, cx: &mut Context<Workspace>) {
    workspace.show_toast(ToastKind::Error, message, cx);
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::{Value, json};
    use studio_actions::registry;

    use super::*;
    use crate::test_support::{PEOPLE, session};

    /// A window showing a graph whose schema has `Person`, with the actions registered, and the
    /// graph's key.
    fn window(
        cx: &mut TestAppContext,
    ) -> (gpui::Entity<Workspace>, String, &mut VisualTestContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            studio_settings::keep_changes_in_memory(cx);
        });
        let session = session(PEOPLE, cx);
        let graph = session.read_with(cx, |session, _| session.overrides_key());
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.start_with_no_saved_tabs();
            workspace.register_action(|workspace, action: &CreateView, _, cx| {
                create_view(workspace, action, cx)
            });
            workspace.register_action(|workspace, action: &UpdateView, _, cx| {
                update_view(workspace, action, cx)
            });
            workspace.set_session(session, window, cx);
        });
        cx.run_until_parked();
        (workspace, graph, cx)
    }

    /// Runs an action by name, as the control socket will, and lets it land.
    fn run(name: &str, args: Value, cx: &mut VisualTestContext) {
        cx.update(|window, cx| registry::dispatch(name, Some(args), window, cx).unwrap());
        cx.run_until_parked();
    }

    fn views(graph: &str, cx: &mut VisualTestContext) -> Vec<SavedView> {
        cx.update(|_, cx| StudioSettings::get(cx).graph_views(graph).to_vec())
    }

    fn toasts(workspace: &gpui::Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        workspace.read_with(cx, |workspace, _| {
            workspace
                .toast_messages()
                .into_iter()
                .map(|message| message.to_string())
                .collect()
        })
    }

    /// Studio's handlers refuse an unknown type, cards of one, and a deleted view with an error
    /// toast, which is also the action's decline: a program that ran it through the control
    /// socket hears the reason the person sees, not that it was done (spec 055).
    #[gpui::test]
    fn a_refusal_the_person_is_shown_is_the_actions_decline(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            crate::init(cx);
        });
        let session = session(PEOPLE, cx);
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.start_with_no_saved_tabs();
            workspace.set_session(session, window, cx);
        });
        cx.run_until_parked();
        for (name, args, reason) in [
            (
                "studio_graph::OpenType",
                json!({"type_name": "Nope"}),
                "The schema has no type Nope.",
            ),
            (
                "studio_graph::ShowSetInCards",
                json!({"title": "Nope", "type_name": "Nope"}),
                "The schema has no node type Nope.",
            ),
            (
                "studio_graph::OpenSavedView",
                json!({"id": "gone"}),
                "That view was deleted.",
            ),
        ] {
            cx.update(|window, cx| {
                registry::listen(cx);
                registry::dispatch(name, Some(args), window, cx).unwrap();
            });
            cx.run_until_parked();
            let declined = cx.update(|_, cx| registry::declined(cx));
            assert_eq!(declined.as_deref(), Some(reason), "{name}");
        }
    }

    /// CreateView saves the view it is given under an id of Studio's, through the settings'
    /// one writer, so the workspace snapshot lists it. A repeat with its idempotency key creates
    /// nothing; one without is refused by the name, which is taken. A view with an id, of a
    /// graph not listed or open, of a type the schema lacks, or of neither a type nor a query, is
    /// refused with the reason and nothing is saved.
    #[gpui::test]
    fn create_view_saves_a_view_once(cx: &mut TestAppContext) {
        let (workspace, graph, cx) = window(cx);
        let create = |view: Value, key: Option<&str>| json!({"graph": graph, "view": view, "idempotency_key": key});
        let no_owner = json!({
            "name": "No owner",
            "type": "Person",
            "filters": [{"property": "owner", "op": "is_empty", "value": null}],
            "sort": {"property": "name", "descending": false}
        });
        run(
            "studio_graph::CreateView",
            create(no_owner.clone(), Some("k1")),
            cx,
        );
        let saved = views(&graph, cx);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].name, "No owner");
        assert_eq!(saved[0].type_name, "Person");
        assert_eq!(saved[0].filters[0].property, "owner");
        assert_eq!(saved[0].id.len(), 32, "Studio's id: {}", saved[0].id);
        let described = cx.update(|_, cx| studio_workspace::workspace_snapshot::describe(cx));
        assert_eq!(described.views[&graph][0].id, saved[0].id);

        run(
            "studio_graph::CreateView",
            create(no_owner.clone(), Some("k1")),
            cx,
        );
        assert_eq!(views(&graph, cx).len(), 1, "a repeat creates nothing");
        assert!(toasts(&workspace, cx).is_empty(), "and says nothing");

        run(
            "studio_graph::CreateView",
            create(no_owner.clone(), None),
            cx,
        );
        assert_eq!(views(&graph, cx).len(), 1);
        assert_eq!(
            toasts(&workspace, cx).last().map(String::as_str),
            Some("The view was not saved: another view of the graph is named “No owner”.")
        );

        // Ten minutes on, the key is forgotten, and the name still refuses it.
        cx.executor().advance_clock(Duration::from_secs(11 * 60));
        run("studio_graph::CreateView", create(no_owner, Some("k1")), cx);
        assert_eq!(views(&graph, cx).len(), 1);

        let refused = [
            (
                json!({"id": "mine", "name": "A", "type": "Person"}),
                "names none",
            ),
            (json!({"name": "  ", "type": "Person"}), "needs a name"),
            (json!({"name": "B", "type": "Planet"}), "no type Planet"),
            (json!({"name": "C"}), "names neither"),
        ];
        for (view, why) in refused {
            run("studio_graph::CreateView", create(view, None), cx);
            let said = toasts(&workspace, cx).last().cloned().unwrap_or_default();
            assert!(said.contains(why), "{why}: {said}");
        }
        run(
            "studio_graph::CreateView",
            json!({"graph": "server:http://elsewhere/g", "view": {"name": "D", "type": "Person"}}),
            cx,
        );
        let said = toasts(&workspace, cx).last().cloned().unwrap_or_default();
        assert!(said.contains("not a graph of your list"), "{said}");
        let long = "k".repeat(KEY_MAX + 1);
        run(
            "studio_graph::CreateView",
            create(json!({"name": "E", "type": "Person"}), Some(&long)),
            cx,
        );
        assert_eq!(views(&graph, cx).len(), 1, "nothing refused was saved");

        run(
            "studio_graph::CreateView",
            create(
                json!({"name": "People query", "query": {"stored": "people", "params": {"n": 3}}}),
                None,
            ),
            cx,
        );
        let saved = views(&graph, cx);
        assert_eq!(saved.len(), 2);
        assert_eq!(
            saved[1].query.as_ref().map(|q| q.stored.as_str()),
            Some("people")
        );
    }

    /// UpdateView renames a view, and changes what it shows while its type or query, id, name
    /// and shape stay; a change it refuses changes nothing.
    #[gpui::test]
    fn update_view_renames_and_changes_what_a_view_shows(cx: &mut TestAppContext) {
        let (workspace, graph, cx) = window(cx);
        for name in ["Founders", "Engineers"] {
            run(
                "studio_graph::CreateView",
                json!({"graph": graph, "view": {"name": name, "type": "Person", "shape": "tree"}}),
                cx,
            );
        }
        let id = views(&graph, cx)[0].id.clone();
        let update = |args: Value| {
            let mut call = json!({"graph": graph, "id": id});
            call.as_object_mut()
                .unwrap()
                .extend(args.as_object().unwrap().clone());
            call
        };

        run(
            "studio_graph::UpdateView",
            update(json!({"name": "Founders 2026"})),
            cx,
        );
        assert_eq!(views(&graph, cx)[0].name, "Founders 2026");

        run(
            "studio_graph::UpdateView",
            update(
                json!({"view": {"filters": [{"property": "name", "op": "contains", "value": "a"}]}}),
            ),
            cx,
        );
        let view = &views(&graph, cx)[0];
        assert_eq!(view.filters.len(), 1);
        assert_eq!(
            (
                view.id.as_str(),
                view.name.as_str(),
                view.type_name.as_str(),
                view.shape
            ),
            (
                id.as_str(),
                "Founders 2026",
                "Person",
                studio_settings::ViewShape::Tree
            ),
            "its id, name, type and shape stay"
        );

        let before = views(&graph, cx);
        let refused = [
            (json!({"name": "Engineers"}), "is named “Engineers”"),
            (
                json!({"name": "Fine", "view": {"type": "Team"}}),
                "its type stays",
            ),
            (
                json!({"view": {"query": {"stored": "people"}}}),
                "runs no query",
            ),
        ];
        for (args, why) in refused {
            run("studio_graph::UpdateView", update(args), cx);
            let said = toasts(&workspace, cx).last().cloned().unwrap_or_default();
            assert!(said.contains(why), "{why}: {said}");
        }
        run(
            "studio_graph::UpdateView",
            json!({"graph": graph, "id": "nothing", "name": "X"}),
            cx,
        );
        let said = toasts(&workspace, cx).last().cloned().unwrap_or_default();
        assert!(said.contains("no view with the id"), "{said}");
        assert_eq!(views(&graph, cx), before, "nothing refused was changed");
    }
}
