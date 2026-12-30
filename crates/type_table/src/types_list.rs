//! The sidebar's Data panel (spec 020): the schema, the graph's saved views (spec 024), every node
//! type, then every edge type, each type with its color and its row count at the branch head.
//! Every row is a thing: a click opens it, and the tab's view strip offers its other shapes. A
//! saved view is a thing ("active customers"); Table, Tree and Canvas have no row.

use std::sync::Arc;

use editor::{Editor, EditorEvent};
use gpui::{
    Context, Entity, Focusable as _, ListAlignment, ListState, Render, Subscription, WeakEntity,
    Window, list,
};
use gq_language::SchemaModel;
use graph_client::api::QueryCatalogEntry;
use graph_store::{GraphSession, Loadable, SessionEvent};
use studio_actions::Thing;
use studio_actions::graph::{NewView, OpenMap, OpenSavedView, OpenType};
use studio_settings::StudioSettings;
use studio_ui::ds::Prose as _;
use studio_ui::ds::Tipped;
use studio_ui::ds::menu::ContextMenu;
use studio_workspace::{ToastKind, Workspace, WorkspaceEvent};
use ui::prelude::*;
use ui::right_click_menu;

/// What the Data panel says while the graph's page says why it did not open.
const UNOPENED: &str = "Types show once the graph opens.";

/// What the rows were made from: the schema's text and the views' ids and names.
type RowsFor = (Arc<str>, Vec<ViewEntry>);

/// A saved view as its row shows it.
#[derive(Debug, Clone, PartialEq)]
struct ViewEntry {
    id: String,
    name: String,
    /// The stored query a query view runs (spec 024); `None` for a type view.
    query: Option<String>,
    /// The graph's catalog, read, no longer has that stored query.
    gone: bool,
    /// What the view is made from.
    origin: Origin,
}

/// What a saved view is made from (spec 065), as its row shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// A node or edge type's table.
    Type,
    /// A stored query.
    Stored,
    /// A query of a `.gq` file, which opens in the file's own tab.
    File,
    /// A query the view holds itself, written in a scratch tab.
    Inline,
    /// Settings that name no one source for it: it opens nothing.
    Unusable,
}

impl ViewEntry {
    /// The row of `view`, with the graph's stored queries as the catalog lists them once read.
    fn of(view: &studio_settings::SavedView, catalog: Option<&[QueryCatalogEntry]>) -> Self {
        use studio_settings::ViewSource;
        let (origin, gone) = match view.query.as_ref().map(|query| &query.source) {
            None => (Origin::Type, false),
            Some(ViewSource::Stored(name)) => (
                Origin::Stored,
                // Only a stored query can have left the catalog.
                catalog.is_some_and(|queries| !queries.iter().any(|q| &q.name == name)),
            ),
            Some(ViewSource::File(_)) => (Origin::File, false),
            Some(ViewSource::Inline(_)) => (Origin::Inline, false),
            Some(ViewSource::Unusable(_)) => (Origin::Unusable, false),
        };
        ViewEntry {
            id: view.key(),
            name: view.name.clone(),
            query: view.query.as_ref().map(|query| query.label()),
            gone,
            origin,
        }
    }
}

/// One row of the sidebar's list.
#[derive(Debug, PartialEq)]
enum Row {
    Schema,
    Section(&'static str),
    /// The Views section's label, with its "+".
    ViewsSection,
    /// The Views section with none yet: says what a view is and how to make one.
    NoViews,
    /// A saved view.
    View(ViewEntry),
    Type {
        name: String,
        is_edge: bool,
    },
    /// A schema with no types: said so, where its types would be.
    NoTypes,
}

pub struct TypesList {
    workspace: WeakEntity<Workspace>,
    session: Option<Entity<GraphSession>>,
    /// The rows for the schema they were made from: a schema can hold hundreds of types, so
    /// the list draws only the rows in view.
    rows: Vec<Row>,
    rows_for: Option<RowsFor>,
    /// The view being renamed, and its name field.
    renaming: Option<(String, Entity<Editor>, Subscription)>,
    /// What the active tab shows as this frame draws the rows, taken once for all of them.
    frame_active: Option<Thing>,
    /// The saved view the active tab is, as this frame draws the rows.
    frame_view: Option<String>,
    list: ListState,
    _workspace_subscription: Option<Subscription>,
    _session_subscription: Option<Subscription>,
    /// Views saved, renamed or deleted anywhere: the list follows.
    _settings_subscription: Subscription,
}

impl TypesList {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        session: Option<Entity<GraphSession>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let workspace_subscription = workspace.upgrade().map(|workspace| {
            cx.subscribe_in(
                &workspace,
                window,
                |this, workspace, event: &WorkspaceEvent, _, cx| match event {
                    WorkspaceEvent::SessionChanged => {
                        let session = workspace.read(cx).session().cloned();
                        this.watch(session, cx);
                    }
                    WorkspaceEvent::ActiveItemChanged => cx.notify(),
                },
            )
        });
        let mut this = Self {
            workspace,
            session: None,
            rows: Vec::new(),
            rows_for: None,
            renaming: None,
            frame_active: None,
            frame_view: None,
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            _workspace_subscription: workspace_subscription,
            _session_subscription: None,
            _settings_subscription: cx.observe_global::<StudioSettings>(|this, cx| {
                this.want_catalog(cx);
                cx.notify()
            }),
        };
        this.watch(session, cx);
        this
    }

    fn watch(&mut self, session: Option<Entity<GraphSession>>, cx: &mut Context<Self>) {
        self._session_subscription = session.as_ref().map(|session| {
            cx.subscribe(session, |_, _, event: &SessionEvent, cx| match event {
                SessionEvent::SchemaChanged
                | SessionEvent::SchemaMoved
                | SessionEvent::CountsChanged
                | SessionEvent::BranchChanged
                | SessionEvent::StoredQueriesChanged => cx.notify(),
                _ => {}
            })
        });
        self.session = session;
        self.want_catalog(cx);
        cx.notify();
    }

    /// A view of a stored query says whether the graph still serves it, so the catalog is read
    /// once any view runs one.
    fn want_catalog(&self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let graph = session.read(cx).overrides_key();
        let runs_one = cx.try_global::<StudioSettings>().is_some_and(|settings| {
            settings
                .graph_views(&graph)
                .iter()
                .any(|view| view.query.is_some())
        });
        if runs_one {
            session.update(cx, |session, cx| session.want_stored_queries(cx));
        }
    }

    fn active_thing(&self, cx: &App) -> Option<Thing> {
        let workspace = self.workspace.upgrade()?;
        workspace.read(cx).active_item()?.thing(cx)
    }

    /// Copies the type view `id` as a stored query (spec 024).
    fn copy_as_stored_query(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let graph = session.read(cx).overrides_key();
        let Some(view) = StudioSettings::get(cx).view(&graph, &id).cloned() else {
            return;
        };
        let schema = session.read(cx).schema_model();
        let filters = crate::view_opening(&view).filters;
        crate::copy_as_stored_query(&self.workspace, schema.as_deref(), &view, &filters, cx);
    }

    /// The saved view the active tab is, a type's or a query's, from its tab's key
    /// (`view:<id>`, `@<commit>` after it when pinned).
    fn active_view(&self, cx: &App) -> Option<String> {
        let workspace = self.workspace.upgrade()?;
        let key = workspace.read(cx).active_item()?.dedupe_key(cx)?;
        let id = key.strip_prefix(crate::VIEW_KEY_PREFIX)?;
        Some(id.split_once('@').map_or(id, |(id, _)| id).to_owned())
    }

    /// The graph's settings key, which its views are kept under.
    fn graph(&self, cx: &App) -> Option<String> {
        Some(self.session.as_ref()?.read(cx).overrides_key())
    }

    // ---- views ----

    fn start_rename(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(graph) = self.graph(cx) else { return };
        let Some(name) = StudioSettings::get(cx)
            .view(&graph, &id)
            .map(|v| v.name.clone())
        else {
            return;
        };
        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_text(name, window, cx);
            editor.select_all(&Default::default(), window, cx);
            editor
        });
        window.focus(&editor.focus_handle(cx), cx);
        // Leaving the field keeps what was typed, as renaming in a list does.
        let subscription =
            cx.subscribe_in(&editor, window, |this, _, event: &EditorEvent, _, cx| {
                if let EditorEvent::Blurred = event {
                    this.commit_rename(cx);
                }
            });
        self.renaming = Some((id, editor, subscription));
        cx.notify();
    }

    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let Some((id, editor, _)) = self.renaming.take() else {
            return;
        };
        cx.notify();
        let Some(graph) = self.graph(cx) else { return };
        let name = editor.read(cx).text(cx).trim().to_owned();
        let settings = StudioSettings::get(cx);
        if settings
            .view(&graph, &id)
            .is_none_or(|view| view.name == name)
            || name.is_empty()
        {
            return;
        }
        if settings.view_name_taken(&graph, &name, Some(&id)) {
            self.toast(
                ToastKind::Error,
                format!("Not renamed: another view is named “{name}”."),
                cx,
            );
            return;
        }
        studio_settings::update(cx, move |settings| {
            settings.rename_view(&graph, &id, &name);
        });
    }

    fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.renaming = None;
        cx.notify();
    }

    fn duplicate(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(graph) = self.graph(cx) else { return };
        studio_settings::update(cx, move |settings| {
            settings.duplicate_view(&graph, &id);
        });
    }

    fn delete(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(graph) = self.graph(cx) else { return };
        crate::delete_view(&self.workspace, graph, id, cx);
    }

    /// Opens the view `id` to be looked at in `shape`: the mode is the view's from now on, as
    /// it is when the person chooses it in the strip (spec 061). Its answer is asked for, since
    /// choosing a mode of a view is choosing to see it.
    fn open_as(
        &mut self,
        id: String,
        shape: studio_settings::ViewShape,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(graph) = self.graph(cx) else { return };
        let open = OpenSavedView {
            id: id.clone(),
            preview: false,
            run: true,
        };
        studio_settings::update(cx, move |settings| {
            settings.set_view_shape(&graph, &id, shape)
        });
        window.dispatch_action(Box::new(open), cx);
    }

    fn toast(&self, kind: ToastKind, message: String, cx: &mut Context<Self>) {
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |workspace, cx| workspace.show_toast(kind, message, cx));
        }
    }
}

/// The rows for a schema and the graph's views: the schema itself, the views by name, then the
/// types.
fn rows_of(schema: &SchemaModel, views: &[ViewEntry]) -> Vec<Row> {
    // Views come first and are always there: with none, the section says how to make one
    // (spec 061), so the way to start a view is never found only by having one.
    let mut rows = vec![Row::Schema, Row::ViewsSection];
    if views.is_empty() {
        rows.push(Row::NoViews);
    }
    rows.extend(views.iter().cloned().map(Row::View));
    // A graph whose schema has no types yet says so, rather than a heading with nothing under
    // it.
    if schema.nodes.is_empty() && schema.edges.is_empty() {
        rows.push(Row::NoTypes);
        return rows;
    }
    rows.push(Row::Section("Node types"));
    rows.extend(schema.nodes.iter().map(|node| Row::Type {
        name: node.name.clone(),
        is_edge: false,
    }));
    if !schema.edges.is_empty() {
        rows.push(Row::Section("Edge types"));
    }
    rows.extend(schema.edges.iter().map(|edge| Row::Type {
        name: edge.name.clone(),
        is_edge: true,
    }));
    rows
}

impl Render for TypesList {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(session) = self.session.clone() else {
            return v_flex().into_any_element();
        };
        let s = session.read(cx);
        // The window's page says why the graph did not open and offers what helps: said once,
        // there. This repeats neither its words nor the server's, nor offers a Try again a
        // refusal would refuse too.
        if !matches!(s.schema, Loadable::Loaded(_))
            && studio_workspace::open_failure::open_failure_of(s, cx).is_some()
        {
            return studio_ui::ds::sidebar_note(UNOPENED).into_any_element();
        }
        let schema = match &s.schema {
            Loadable::Loaded(schema) => schema.clone(),
            Loadable::Failed(error) => {
                let error = error.clone();
                return v_flex()
                    .px(px(studio_ui::ds::space::LG))
                    .py(px(studio_ui::ds::space::XS))
                    .gap(px(studio_ui::ds::space::XS))
                    // What the server answered is said in full on the centre's page (spec 029).
                    .child(studio_ui::ds::text::error("The graph did not open."))
                    .child(studio_ui::ds::text::meta(error))
                    .child(
                        studio_ui::ds::button("reload-schema", "Try again")
                            .style(ButtonStyle::Subtle)
                            .on_click(move |_, _, cx| {
                                session.update(cx, |session, cx| session.reload_schema(cx))
                            }),
                    )
                    .into_any_element();
            }
            _ => {
                return studio_ui::ds::sidebar_note("Reading types…").into_any_element();
            }
        };
        let catalog = s.stored_queries.loaded();
        let views: Vec<ViewEntry> = StudioSettings::get(cx)
            .graph_views(&s.overrides_key())
            .iter()
            .map(|view| ViewEntry::of(view, catalog.map(|queries| queries.as_slice())))
            .collect();
        let made_for = (schema.source.clone(), views);
        if self.rows_for.as_ref() != Some(&made_for) {
            let rows = rows_of(&schema, &made_for.1);
            self.list.reset(rows.len());
            self.rows = rows;
            self.rows_for = Some(made_for);
        }
        self.frame_active = self.active_thing(cx);
        self.frame_view = self.active_view(cx);
        list(
            self.list.clone(),
            // Each row in a column of the list's width, as the rows sat in one before.
            cx.processor(|this, ix: usize, _, cx| {
                v_flex()
                    .w_full()
                    .child(this.render_row(ix, cx))
                    .into_any_element()
            }),
        )
        .size_full()
        .pb(px(studio_ui::ds::space::MD))
        .into_any_element()
    }
}

impl TypesList {
    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let (Some(row), Some(session)) = (self.rows.get(ix), &self.session) else {
            return div().into_any_element();
        };
        match row {
            Row::Schema => studio_ui::ds::SidebarRow::new("schema", "Schema")
                .icon(IconName::Code)
                .selected(self.frame_active == Some(Thing::Schema))
                .tip_fn(|_, cx| {
                    studio_ui::ds::tooltip_for_action_view(
                        "The graph's types and how they relate",
                        &OpenMap::default(),
                        cx,
                    )
                })
                // A click previews the map in the pane's preview tab; a double click keeps it.
                .on_click(|event, window, cx| {
                    let preview = !studio_ui::ds::keeps_tab(event, cx);
                    window.dispatch_action(Box::new(OpenMap { preview }), cx)
                })
                .into_any_element(),
            Row::Section(title) => studio_ui::ds::section_label(*title)
                .pt(px(studio_ui::ds::space::LG))
                .into_any_element(),
            Row::NoTypes => v_flex()
                .pt(px(studio_ui::ds::space::LG))
                .child(studio_ui::ds::section_label("Types"))
                .child(
                    studio_ui::ds::sidebar_placeholder(
                        "no-types",
                        IconName::Table,
                        "No types yet",
                        "This graph's schema has no types. Open the schema to write some; \
                         its rows can be loaded once they exist.",
                    )
                    .debug_selector(|| "no-types".into()),
                )
                .into_any_element(),
            Row::ViewsSection => h_flex()
                .justify_between()
                .items_center()
                .pr(px(studio_ui::ds::space::SM))
                .child(studio_ui::ds::section_label("Views").pt(px(studio_ui::ds::space::LG)))
                .child(
                    div().pt(px(studio_ui::ds::space::LG)).child(
                        studio_ui::ds::row_icon_button("new-view", IconName::Plus)
                            .tip_fn(|_, cx| {
                                studio_ui::ds::tooltip_for_action_view(
                                    "New view from a type or a stored question",
                                    &NewView,
                                    cx,
                                )
                            })
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(NewView), cx)
                            }),
                    ),
                )
                .into_any_element(),
            Row::NoViews => studio_ui::ds::sidebar_placeholder(
                "no-views",
                IconName::Table,
                "No views yet",
                "A view keeps a table's filters, or a stored question's answer, here. Press + \
                 to make one.",
            )
            .debug_selector(|| "no-views".into())
            .into_any_element(),
            Row::View(view) => self.render_view_row(ix, view, cx),
            Row::Type { name, is_edge } => {
                let s = session.read(cx);
                let entity = if *is_edge {
                    graph_store::EntityKind::Edge
                } else {
                    graph_store::EntityKind::Node
                };
                let count = match s.count_of(entity, name) {
                    Some(n) => studio_ui::group_count(n),
                    None if matches!(s.counts, Loadable::Loading | Loadable::NotLoaded) => {
                        "…".into()
                    }
                    None => "—".into(),
                };
                let tooltip = match (&s.counts, s.counts_stale()) {
                    (Loadable::Failed(error), _) => format!("Counts could not be read: {error}"),
                    (_, Some(error)) => format!(
                        "Rows as last read on {}: reading them again failed ({error}). They \
                         are read again shortly.",
                        s.branch
                    ),
                    _ => format!("Rows at the head of {}", s.branch),
                };
                // A view's tab lights its view's row, not its type's.
                let selected = self.frame_view.is_none()
                    && matches!(&self.frame_active, Some(Thing::Type(active)) if active == name);
                // A click previews the type in the pane's preview tab; a double click keeps it.
                let action = OpenType {
                    type_name: name.clone(),
                    at_commit: None,
                    filter_id: None,
                    via: None,
                    preview: true,
                    filters: None,
                    separate: false,
                };
                studio_ui::ds::SidebarRow::new(("type", ix), name.clone())
                    .start(studio_ui::kind_swatch(
                        name,
                        *is_edge,
                        session.read(cx).type_tints(),
                        cx,
                    ))
                    .end(studio_ui::ds::sidebar_count(count))
                    .muted(*is_edge)
                    .selected(selected)
                    .tip(studio_ui::ds::tooltip(tooltip))
                    .on_click(move |event, window, cx| {
                        let mut action = action.clone();
                        action.preview = !studio_ui::ds::keeps_tab(event, cx);
                        window.dispatch_action(Box::new(action), cx)
                    })
                    .into_any_element()
            }
        }
    }
}

impl TypesList {
    /// A saved view's row: its name, lit while the active tab is it; a click previews it, a
    /// double click keeps it, and a right click opens, renames, duplicates or deletes it.
    fn render_view_row(&self, ix: usize, view: &ViewEntry, cx: &mut Context<Self>) -> AnyElement {
        let (id, name) = (view.id.as_str(), view.name.as_str());
        if let Some((_, editor, _)) = self.renaming.as_ref().filter(|(r, _, _)| r == id) {
            return h_flex()
                .h(px(studio_ui::ds::size::SIDEBAR_ROW))
                .mx(px(studio_ui::ds::space::SM))
                .px(px(studio_ui::ds::space::SM))
                .items_center()
                .rounded(px(studio_ui::ds::radii(cx).sm))
                .bg(studio_ui::ds::surface::selected_chrome(cx))
                .key_context("ViewName")
                .on_action(cx.listener(|this, _: &menu::Confirm, _, cx| this.commit_rename(cx)))
                .on_action(cx.listener(|this, _: &menu::Cancel, _, cx| this.cancel_rename(cx)))
                .child(div().flex_1().prose().child(editor.clone()))
                .into_any_element();
        }
        let selected = self.frame_view.as_deref() == Some(id);
        let open = OpenSavedView {
            id: id.to_owned(),
            preview: true,
            run: false,
        };
        let query = view.query.clone().unwrap_or_default();
        let (icon, tip) = match (view.origin, view.gone) {
            (Origin::Inline, _) => (
                IconName::FileCode,
                format!(
                    "A saved view of the scratch query {query}: right-click to rename, duplicate \
                     or delete it"
                ),
            ),
            (Origin::File, _) => (
                IconName::FileCode,
                format!(
                    "A saved view of the file query {query}: right-click to rename, duplicate \
                     or delete it"
                ),
            ),
            (Origin::Unusable, _) => (
                IconName::Warning,
                "This view's settings name no one query to run, so it opens nothing: fix its \
                 query in the settings file, or delete it"
                    .to_owned(),
            ),
            (Origin::Stored, true) => (
                IconName::Warning,
                format!("Stored query {query} is gone: this graph no longer serves it"),
            ),
            (Origin::Stored, false) => (
                IconName::Server,
                format!(
                    "A saved view of the stored query {query}: right-click to rename, duplicate \
                     or delete it"
                ),
            ),
            (Origin::Type, _) => (
                IconName::Table,
                "A saved view: right-click to rename, duplicate or delete it".to_owned(),
            ),
        };
        let gone = view.gone || view.origin == Origin::Unusable;
        let is_query = view.origin != Origin::Type;
        let row = {
            let (name, open) = (name.to_owned(), open.clone());
            move |_: &mut Window, _: &mut App| {
                let open = open.clone();
                studio_ui::ds::SidebarRow::new(("view", ix), name.clone())
                    .icon(icon)
                    .selected(selected)
                    .muted(gone)
                    .tip(studio_ui::ds::tooltip(tip.clone()))
                    .on_click(move |event, window, cx| {
                        let mut action = open.clone();
                        action.preview = !studio_ui::ds::keeps_tab(event, cx);
                        // A click only looks; keeping the tab asks for the answer (spec 060).
                        action.run = !action.preview;
                        window.dispatch_action(Box::new(action), cx)
                    })
            }
        };
        let list = cx.entity().downgrade();
        let id = id.to_owned();
        right_click_menu(SharedString::from(format!("view-menu-{id}")))
            .trigger(move |_, window, cx| row(window, cx))
            .menu(move |window, cx| {
                let (list, id) = (list.clone(), id.clone());
                ContextMenu::build(window, cx, move |menu, _, _| {
                    let keep = OpenSavedView {
                        id: id.clone(),
                        preview: false,
                        run: true,
                    };
                    let on =
                        |f: fn(&mut TypesList, String, &mut Window, &mut Context<TypesList>)| {
                            let (list, id) = (list.clone(), id.clone());
                            move |window: &mut Window, cx: &mut App| {
                                list.update(cx, |this, cx| f(this, id.clone(), window, cx))
                                    .ok();
                            }
                        };
                    use studio_settings::ViewShape;
                    // What the view is shown as is the view's: it opens so next time (spec 061).
                    // Every query view has the modes of its answer (spec 065); a type's table
                    // has two.
                    let shapes = |menu: ContextMenu| {
                        let mut menu = menu.separator();
                        for (label, shape) in [
                            ("Open as Table", ViewShape::Table),
                            ("Open as Tree", ViewShape::Tree),
                            ("Open as Canvas", ViewShape::Canvas),
                        ] {
                            // A type's rows are a table or a tree; a canvas draws nodes a
                            // question returned.
                            if shape == ViewShape::Canvas && !is_query {
                                continue;
                            }
                            let (list, id) = (list.clone(), id.clone());
                            menu = menu.entry(label, None, move |window, cx| {
                                list.update(cx, |this, cx| {
                                    this.open_as(id.clone(), shape, window, cx)
                                })
                                .ok();
                            });
                        }
                        menu
                    };
                    shapes(menu.entry("Open", None, move |window, cx| {
                        window.dispatch_action(Box::new(keep.clone()), cx)
                    }))
                    .separator()
                    .entry(
                        "Rename",
                        None,
                        on(|this, id, window, cx| this.start_rename(id, window, cx)),
                    )
                    .entry(
                        "Duplicate",
                        None,
                        on(|this, id, _, cx| this.duplicate(id, cx)),
                    )
                    .when(!is_query, |menu| {
                        menu.entry(
                            "Copy as stored query",
                            None,
                            on(|this, id, _, cx| this.copy_as_stored_query(id, cx)),
                        )
                    })
                    .separator()
                    .entry(
                        "Delete",
                        None,
                        on(|this, id, _, cx| this.delete(id, cx)),
                    )
                })
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a stored query can be gone from the catalog; a file's, a scratch and an unusable view
    /// are never "gone" for a catalog that does not list them (spec 065).
    #[test]
    fn only_a_stored_query_can_be_gone_from_the_catalog() {
        use studio_settings::{SavedView, ViewQuery};
        let with = |query: Option<ViewQuery>| SavedView {
            name: "V".into(),
            query,
            ..Default::default()
        };
        let entry = |query: Option<ViewQuery>, listed: &[&str]| {
            let catalog: Vec<QueryCatalogEntry> = listed
                .iter()
                .map(|name| QueryCatalogEntry {
                    name: (*name).into(),
                    tool_name: None,
                    description: None,
                    instruction: None,
                    mutation: false,
                    params: Vec::new(),
                })
                .collect();
            ViewEntry::of(&with(query), Some(&catalog))
        };
        let scratch = entry(Some(ViewQuery::inline("query q() { }", "q")), &[]);
        assert_eq!((scratch.origin, scratch.gone), (Origin::Inline, false));
        let file = entry(Some(ViewQuery::file("/q/a.gq", "q")), &[]);
        assert_eq!((file.origin, file.gone), (Origin::File, false));
        let stored = entry(Some(ViewQuery::stored("gone_q")), &["other"]);
        assert_eq!((stored.origin, stored.gone), (Origin::Stored, true));
        let kept = entry(Some(ViewQuery::stored("other")), &["other"]);
        assert!(!kept.gone);
        let both: ViewQuery = serde_json::from_value(
            serde_json::json!({"stored": "a", "file": "/q.gq", "name": "n"}),
        )
        .unwrap();
        assert_eq!(entry(Some(both), &["a"]).origin, Origin::Unusable);
        assert_eq!(entry(None, &[]).origin, Origin::Type);
    }

    /// A graph's saved views list first, under their own label, which is always there: with none
    /// it says how to make one (spec 061).
    #[test]
    fn saved_views_list_before_the_types() {
        let schema = SchemaModel::parse("node Person {\n  slug: String @key\n}\n")
            .expect("the schema parses");
        let views = [ViewEntry {
            id: "v1".into(),
            name: "Founders".into(),
            query: None,
            gone: false,
            origin: Origin::Type,
        }];
        assert_eq!(
            rows_of(&schema, &views),
            vec![
                Row::Schema,
                Row::ViewsSection,
                Row::View(views[0].clone()),
                Row::Section("Node types"),
                Row::Type {
                    name: "Person".into(),
                    is_edge: false
                },
            ]
        );
    }

    /// A graph whose schema has no types says so where they would be, under one heading,
    /// rather than a "Node types" heading with nothing under it.
    #[test]
    fn a_schema_with_no_types_says_so() {
        let schema = SchemaModel::parse("").expect("an empty schema parses");
        assert_eq!(
            rows_of(&schema, &[]),
            vec![Row::Schema, Row::ViewsSection, Row::NoViews, Row::NoTypes]
        );
    }

    /// Every row names a thing: the schema, or a type. Table, Tree and Canvas
    /// have no row (spec 020).
    #[test]
    fn every_row_is_a_thing() {
        let schema = SchemaModel::parse(
            "node Person {\n  slug: String @key\n}\nedge Knows: Person -> Person\n",
        )
        .expect("the schema parses");
        assert_eq!(
            rows_of(&schema, &[]),
            vec![
                Row::Schema,
                Row::ViewsSection,
                Row::NoViews,
                Row::Section("Node types"),
                Row::Type {
                    name: "Person".into(),
                    is_edge: false
                },
                Row::Section("Edge types"),
                Row::Type {
                    name: "Knows".into(),
                    is_edge: true
                },
            ]
        );
    }
}
