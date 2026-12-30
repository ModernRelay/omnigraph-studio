//! The `.gq` editor and run loop (spec 007): Zed's editor with highlighting, diagnostics and
//! completion from `gq_language`, then reads, confirmed writes, parameters, results and plans.
//!
//! Layer 5 (`docs/architecture.md`). Plan: `specs/007-query-editor/plan.md`.

mod analysis;
#[cfg(feature = "bench-support")]
pub use analysis::Analysis;
mod completion;
mod hover;
mod name_view;
mod queries_panel;
mod result_workspace;
mod results;
mod row_note;
mod schema_view;
mod syntax;
mod view;

use std::collections::BTreeMap;
use std::path::PathBuf;

use gpui::{App, AppContext as _, Context, Entity, Global, PathPromptOptions, Window};
use graph_client::api::QueryCatalogEntry;
use serde_json::{Map, Value};
use studio_actions::graph::{
    NewQuery, NewQueryWithText, OpenQueryAt, OpenQueryFile, OpenScratchView, OpenSource,
    OpenStoredQuery,
};
use studio_workspace::{ItemEvent, PanelPosition, ToastKind, Workspace};
use ui::IconName;

use schema_view::SchemaView;
use view::QueryEditor;

/// Bumped whenever a query file is written, so lists of saved queries read the folder again.
#[derive(Default)]
pub struct SavedQueriesChanged(pub usize);

impl Global for SavedQueriesChanged {}

pub(crate) fn saved_queries_changed(cx: &mut App) {
    cx.default_global::<SavedQueriesChanged>().0 += 1;
}

/// Opens `path` in a query tab, or shows the tab already editing it as it is. A new tab opens
/// at once, in its place among the others, and reads the file off the main thread, saying it
/// is reading until the text is in. `draft` is a remembered tab's text and what it was typed
/// over (`QueryEditor::file_read` decides between it and the file); with nothing remembered, a
/// file that cannot be read closes the tab and says so. With `preview` it is the pane's
/// preview tab, which typing in it keeps.
fn open_file(
    workspace: &mut Workspace,
    path: PathBuf,
    draft: Option<view::Draft>,
    preview: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<QueryEditor>> {
    let session = workspace.session().cloned()?;
    let number = view::next_number();
    let key = view::file_key(&path);
    let mut opened = false;
    let tab_path = path.clone();
    let editor = workspace.open_item_with(key, preview, window, cx, |window, cx| {
        opened = true;
        QueryEditor::reading(number, session, tab_path, draft, window, cx)
    })?;
    if !opened {
        return Some(editor);
    }
    read_into(&editor, path, window, cx);
    Some(editor)
}

/// Opens the saved view `id` of a query of the file `path` in a tab of its own, keyed
/// `view:<id>` as a stored question's and a scratch query's views are (spec 066), or shows the
/// one open. Several views of one file are several tabs, each with its own answer, arrangement
/// and values, beside the file's own tab; each reads the file itself, and a change to it made in
/// one is told to the others as a file changed on disk is. The view's answer runs only when
/// asked for (`run`); `answer` is one handed over by the tab the view was saved from, shown as it
/// is. A view that is not of this file opens nothing and says so.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_file_view(
    workspace: &mut Workspace,
    path: PathBuf,
    id: &str,
    draft: Option<view::Draft>,
    preview: bool,
    run: bool,
    answer: Option<result_workspace::ResultWorkspace>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<QueryEditor>> {
    let session = workspace.session().cloned()?;
    let Some((id, query)) = view_of_file(&session, id, &path, cx) else {
        workspace.show_toast(
            ToastKind::Error,
            "That view is not a view of this file's query.",
            cx,
        );
        return None;
    };
    let number = view::next_number();
    let mut opened = false;
    let tab_path = path.clone();
    let editor = workspace.open_item_with(
        view::view_key(&id, None),
        preview,
        window,
        cx,
        |window, cx| {
            opened = true;
            QueryEditor::reading(number, session, tab_path, draft, window, cx)
        },
    )?;
    if !opened {
        // A tab already open keeps what it shows, saved or not; the answer is asked for only
        // when the person did.
        if run {
            editor.update(cx, |editor, cx| editor.show_answer_of_view(window, cx));
        }
        return Some(editor);
    }
    // The tab is the view's from the start, before its file is read: the key it opened under
    // is the view's, and so is every later state (spec 066).
    editor.update(cx, |editor, cx| {
        editor
            .show_view(id, query.name, query.params, run, window, cx)
            .ok();
        if let Some(answer) = answer {
            editor.adopt_answer(answer, cx);
        }
    });
    read_into(&editor, path, window, cx);
    Some(editor)
}

/// Reads the file `path` off the main thread into the tab just made for it, which says it is
/// reading until the text is in; a file that cannot be read closes the tab and says so.
fn read_into(
    editor: &Entity<QueryEditor>,
    path: PathBuf,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let read = {
        let path = path.clone();
        cx.background_spawn(async move { crate::view::read_text_file(&path) })
    };
    let tab = editor.downgrade();
    cx.spawn_in(window, async move |workspace, cx| {
        let (on_disk, why) = match read.await {
            Ok(text) => (text, None),
            // One there that cannot be read: the tab keeps what it remembered, as for a file
            // gone, and a save refuses to write over it.
            Err(why) => (None, Some(why)),
        };
        workspace
            .update_in(cx, |workspace, window, cx| {
                let Some(tab) = tab.upgrade() else {
                    return;
                };
                if !tab.update(cx, |tab, cx| tab.file_read(on_disk, window, cx)) {
                    workspace.show_toast(
                        ToastKind::Error,
                        match &why {
                            Some(why) => format!("{} could not be read: {why}.", path.display()),
                            None => format!("{} could not be read.", path.display()),
                        },
                        cx,
                    );
                    tab.update(cx, |_, cx| cx.emit(ItemEvent::Close));
                }
            })
            .ok();
    })
    .detach();
}

/// What opens a stored query's tab (spec 007, 024, 060).
#[derive(Default)]
pub(crate) struct StoredOpen {
    pub name: String,
    /// A remembered tab's or a saved view's values for the parameters.
    pub values: Option<Map<String, Value>>,
    /// Read at this commit instead of the branch head.
    pub at_commit: Option<String>,
    /// The saved view (spec 024) it is the tab of.
    pub view: Option<String>,
    /// The pane's preview tab, which the next preview replaces.
    pub preview: bool,
    /// The person asked for the answer: a ready read shows it as the tab opens
    /// ([`QueryEditor::show_when_ready`]). Never a preview, a restored tab or a link.
    pub run: bool,
    /// A node whose key fills one parameter, the rest cleared ([`QueryEditor::show_node`]).
    pub node: Option<studio_actions::graph::StoredNode>,
}

/// Opens the tab running the stored query `open.name`, or the one already open (spec 007). A
/// query the catalog has not been read for yet opens and takes its parameters when it is.
pub(crate) fn open_stored(
    workspace: &mut Workspace,
    open: StoredOpen,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<QueryEditor>> {
    let StoredOpen {
        name,
        values,
        at_commit,
        view,
        preview,
        run,
        node,
    } = open;
    let Some(session) = workspace.session().cloned() else {
        workspace.show_toast(
            ToastKind::Info,
            "Open a graph first; stored queries belong to one.",
            cx,
        );
        return None;
    };
    session.update(cx, |session, cx| session.want_stored_queries(cx));
    let entry = session
        .read(cx)
        .stored_query(&name)
        .unwrap_or_else(|| QueryCatalogEntry {
            name: name.clone(),
            tool_name: None,
            description: None,
            instruction: None,
            mutation: false,
            params: Vec::new(),
        });
    let number = view::next_number();
    let key = match &view {
        Some(id) => view::view_key(id, at_commit.as_deref()),
        None => view::stored_key(&name, at_commit.as_deref()),
    };
    let mut made = false;
    let opened = workspace.open_item_with(key, preview, window, cx, |window, cx| {
        made = true;
        let mut editor = QueryEditor::new_stored(number, session, entry, view, window, cx);
        if let Some(commit) = at_commit {
            editor.pin_to(commit, cx);
        }
        editor
    });
    let editor = opened?;
    // A view's tab already open keeps the values it shows, saved or not.
    if let Some(values) = values.filter(|_| made) {
        editor.update(cx, |editor, cx| editor.fill_params(&values, window, cx));
    }
    // A node's key replaces what the tab held, so no other node's value stays in it.
    if let Some(node) = node {
        let shown = editor.update(cx, |editor, cx| {
            editor.show_node(&node.param, &node.key, window, cx)
        });
        if !shown {
            workspace.show_toast(
                ToastKind::Info,
                "A write from this tab is still going out. Open it again once its outcome is in.",
                cx,
            );
            return Some(editor);
        }
    }
    if run {
        editor.update(cx, |editor, cx| editor.show_when_ready(window, cx));
    }
    Some(editor)
}

/// The saved view `id` of the graph `session` shows, with its query when it is a view of one.
fn saved_view(
    session: &Entity<graph_store::GraphSession>,
    id: &str,
    cx: &App,
) -> Option<studio_settings::SavedView> {
    let graph = session.read(cx).overrides_key();
    cx.try_global::<studio_settings::StudioSettings>()?
        .view(&graph, id)
        .cloned()
}

/// The saved view `id` as a view of the query `name` of the file at `path`: what a file's tab may
/// show. A view of another file, another source or settings that name no one source is not, so a
/// tab never takes another file's view (spec 065).
fn view_of_file(
    session: &Entity<graph_store::GraphSession>,
    id: &str,
    path: &std::path::Path,
    cx: &App,
) -> Option<(String, studio_settings::ViewQuery)> {
    let view = saved_view(session, id, cx)?;
    let key = view.key();
    let query = view.query?;
    (query.file_path().map(std::path::Path::new) == Some(path)).then_some((key, query))
}

/// Opens the saved view `id`, which holds the query it runs itself (spec 065), in a scratch tab
/// named by the view, or shows the one open. The query is read before the tab is made: it must be
/// the one read the view names and nothing else, so a view edited by hand into a statement, a
/// write or other text opens nothing. It runs only when the person asked for the answer.
fn open_scratch_view(
    workspace: &mut Workspace,
    id: &str,
    preview: bool,
    run: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<QueryEditor>> {
    let session = workspace.session().cloned()?;
    let graph = session.read(cx).overrides_key();
    let Some(view) = studio_settings::StudioSettings::get(cx)
        .view(&graph, id)
        .cloned()
    else {
        workspace.show_toast(ToastKind::Error, "That view was deleted.", cx);
        return None;
    };
    let query = view.query.clone()?;
    let studio_settings::ViewSource::Inline(text) = query.source.clone() else {
        workspace.show_toast(
            ToastKind::Error,
            format!("“{}” does not hold a query of its own.", view.name),
            cx,
        );
        return None;
    };
    if let Err(why) = gq_language::single_read(&text, &query.name) {
        workspace.show_toast(
            ToastKind::Error,
            format!(
                "“{}” was not opened: its query is not one read ({why}).",
                view.name
            ),
            cx,
        );
        return None;
    }
    let number = view::next_number();
    let mut made = false;
    let editor = workspace.open_item_with(
        view::view_key(&view.key(), None),
        preview,
        window,
        cx,
        |window, cx| {
            made = true;
            QueryEditor::with_text(number, session, &text, window, cx)
        },
    )?;
    // A tab already open keeps what it shows, saved or not; one only looked at (a preview, with
    // no answer) takes the answer when it is asked for.
    editor.update(cx, |editor, cx| {
        if made {
            editor
                .show_view(view.key(), query.name, query.params, run, window, cx)
                .ok();
        } else if run {
            editor.show_answer_of_view(window, cx)
        }
    });
    Some(editor)
}

/// The result columns' dragged widths a remembered tab had.
fn saved_widths(data: &Value) -> BTreeMap<String, f32> {
    data.get("widths")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, width)| Some((name.clone(), width.as_f64()? as f32)))
        .collect()
}

/// Opens the schema tab, or activates it; with a type, shows its declaration.
fn open_schema(
    workspace: &mut Workspace,
    type_name: Option<String>,
    preview: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(session) = workspace.session().cloned() else {
        workspace.show_toast(
            ToastKind::Info,
            "Open a graph first to read its schema.",
            cx,
        );
        return;
    };
    let view = workspace.open_item_with(
        schema_view::SCHEMA_KEY,
        preview,
        window,
        cx,
        |window, cx| SchemaView::new(session, window, cx),
    );
    if let Some(type_name) = type_name
        && let Some(view) = view
    {
        view.update(cx, |view, cx| view.reveal(type_name, window, cx));
    }
}

/// Registers `NewQuery` with every new workspace. The editor's keys are in `assets/keymaps/`.
pub fn init(cx: &mut App) {
    studio_workspace::register_item_kind(cx, "query", |data, workspace, window, cx| {
        let Some(session) = workspace.session().cloned() else {
            return;
        };
        let text = data
            .get("text")
            .and_then(|text| text.as_str())
            .map(str::to_owned);
        let at_commit = data
            .get("at_commit")
            .and_then(|commit| commit.as_str())
            .map(str::to_owned);
        let widths = saved_widths(data);
        // Edit source was open when the tab was remembered (spec 066).
        let source = data.get("source").and_then(Value::as_bool).unwrap_or(false);
        if let Some(path) = data.get("path").and_then(|path| path.as_str()) {
            // A file tab keeps its text with the hash of the file's text it was typed over,
            // and says whether it was the file's (`saved`): that is shown only when the file
            // cannot be read. A build that kept no hash kept its text always, and whether its
            // file changed since is not known.
            let draft = text.map(|text| view::Draft {
                text,
                based_on: data
                    .get("based_on")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                saved: data.get("saved").and_then(Value::as_bool).unwrap_or(false),
            });
            // A view's tab comes back as it, keyed by the view and not run until asked (spec 024,
            // 066); the view deleted or moved since leaves the file's own tab.
            let view = data
                .get("view")
                .and_then(Value::as_str)
                .filter(|id| view_of_file(&session, id, std::path::Path::new(path), cx).is_some());
            let editor = match view {
                Some(id) => open_file_view(
                    workspace,
                    PathBuf::from(path),
                    id,
                    draft,
                    false,
                    false,
                    None,
                    window,
                    cx,
                ),
                None => open_file(workspace, PathBuf::from(path), draft, false, window, cx),
            };
            if let Some(editor) = editor {
                editor.update(cx, |editor, cx| {
                    editor.set_column_widths(widths);
                    editor.set_source_shown(source);
                    if let Some(commit) = at_commit {
                        editor.pin_to(commit, cx);
                    }
                });
            }
            return;
        }
        let number = view::next_number();
        let text = text.unwrap_or_default();
        // A scratch tab that was a saved view comes back as it, with its text as it was left:
        // not run until asked (spec 065). A view deleted since leaves a plain scratch tab.
        let view = data.get("view").and_then(Value::as_str).and_then(|id| {
            let query = saved_view(&session, id, cx)?.query?;
            matches!(query.source, studio_settings::ViewSource::Inline(_))
                .then(|| (id.to_owned(), query))
        });
        let key = match &view {
            Some((id, _)) => view::view_key(id, at_commit.as_deref()),
            None => format!("query:{number}"),
        };
        let editor = workspace.open_item(key, window, cx, |window, cx| {
            // Its text, even emptied, is the tab's: the example does not fill it again.
            let mut editor = QueryEditor::with_text(number, session, &text, window, cx);
            editor.set_column_widths(widths);
            if let Some(commit) = at_commit {
                editor.pin_to(commit, cx);
            }
            editor
        });
        if let (Some(editor), Some((id, query))) = (editor, view) {
            editor.update(cx, |editor, cx| {
                editor
                    .show_view(id, query.name, query.params, false, window, cx)
                    .ok();
                editor.set_source_shown(source);
            });
        }
    });
    studio_workspace::register_item_kind(cx, "stored_query", |data, workspace, window, cx| {
        let Some(name) = data.get("name").and_then(Value::as_str) else {
            return;
        };
        let text = |key: &str| data.get(key).and_then(Value::as_str).map(str::to_owned);
        let values = data.get("values").and_then(Value::as_object).cloned();
        // A tab that comes back with the window shows what it was; it never runs by itself.
        let opened = open_stored(
            workspace,
            StoredOpen {
                name: name.to_owned(),
                values,
                at_commit: text("at_commit"),
                view: text("view"),
                ..StoredOpen::default()
            },
            window,
            cx,
        );
        if let Some(editor) = opened {
            let widths = saved_widths(data);
            editor.update(cx, |editor, _| editor.set_column_widths(widths));
        }
    });
    studio_workspace::register_item_kind(
        cx,
        schema_view::SCHEMA_KEY,
        |_, workspace, window, cx| {
            open_schema(workspace, None, false, window, cx);
        },
    );
    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        if let Some(window) = window {
            let handle = cx.entity().downgrade();
            let session = workspace.session().cloned();
            let panel = cx.new(|cx| queries_panel::QueriesPanel::new(handle, session, window, cx));
            let actions = cx.new(|cx| queries_panel::QueriesActions::new(&panel, cx));
            workspace.add_panel(
                PanelPosition::Left,
                queries_panel::QUERIES_PANEL,
                "Queries",
                IconName::FileCode,
                panel.clone().into(),
                cx,
            );
            workspace.set_panel_actions(queries_panel::QUERIES_PANEL, actions.into(), cx);
            // Shown from its button or its key, the panel takes the keyboard: ↑ ↓ and ↵.
            workspace.set_panel_focus(
                queries_panel::QUERIES_PANEL,
                move |cx| Some(gpui::Focusable::focus_handle(panel.read(cx), cx)),
                cx,
            );
        }
        workspace.register_action(|workspace, action: &OpenQueryFile, window, cx| {
            match &action.path {
                Some(path) => {
                    // A view of one of its queries (spec 024) opens in its own tab, shown and
                    // run with its values when asked (spec 066); a file alone opens as the file.
                    match &action.view {
                        Some(id) => {
                            open_file_view(
                                workspace,
                                PathBuf::from(path),
                                id,
                                None,
                                action.preview,
                                action.run,
                                None,
                                window,
                                cx,
                            );
                        }
                        None => {
                            open_file(
                                workspace,
                                PathBuf::from(path),
                                None,
                                action.preview,
                                window,
                                cx,
                            );
                        }
                    }
                }
                None => {
                    let chosen = cx.prompt_for_paths(PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some("Open".into()),
                    });
                    cx.spawn_in(window, async move |workspace, cx| {
                        let Ok(Ok(Some(paths))) = chosen.await else {
                            return;
                        };
                        let Some(path) = paths.into_iter().next() else {
                            return;
                        };
                        workspace
                            .update_in(cx, |workspace, window, cx| {
                                open_file(workspace, path, None, false, window, cx)
                            })
                            .ok();
                    })
                    .detach();
                }
            }
        });
        workspace.register_action(|workspace, action: &OpenScratchView, window, cx| {
            open_scratch_view(
                workspace,
                &action.id,
                action.preview,
                action.run,
                window,
                cx,
            );
        });
        workspace.register_action(|workspace, action: &OpenQueryAt, window, cx| {
            let Some(session) = workspace.session().cloned() else {
                return;
            };
            let number = view::next_number();
            let commit = action.commit_id.clone();
            workspace.open_item(format!("query:{number}"), window, cx, |window, cx| {
                let mut editor = QueryEditor::new(number, session, window, cx);
                editor.pin_to(commit, cx);
                editor
            });
        });
        workspace.register_action(|workspace, action: &NewQueryWithText, window, cx| {
            let Some(session) = workspace.session().cloned() else {
                return;
            };
            let number = view::next_number();
            let text = action.text.clone();
            workspace.open_item(format!("query:{number}"), window, cx, |window, cx| {
                QueryEditor::with_text(number, session, &text, window, cx)
            });
        });
        workspace.register_action(|workspace, action: &OpenStoredQuery, window, cx| {
            // A saved view of the stored query opens with the values it keeps (spec 024).
            let values = action.view.as_ref().and_then(|id| {
                let graph = workspace.session()?.read(cx).overrides_key();
                cx.try_global::<studio_settings::StudioSettings>()?
                    .view(&graph, id)?
                    .query
                    .clone()
                    .map(|query| query.params)
            });
            open_stored(
                workspace,
                StoredOpen {
                    name: action.name.clone(),
                    values,
                    at_commit: action.at_commit.clone(),
                    view: action.view.clone(),
                    preview: action.preview,
                    run: action.run,
                    node: action.node.clone(),
                },
                window,
                cx,
            );
        });
        workspace.register_action(|workspace, action: &OpenSource, window, cx| {
            open_schema(
                workspace,
                action.type_name.clone(),
                action.preview,
                window,
                cx,
            );
        });
        workspace.register_action(|workspace, _: &NewQuery, window, cx| {
            let Some(session) = workspace.session().cloned() else {
                workspace.show_toast(
                    ToastKind::Info,
                    "Open a graph first; queries run against its branch.",
                    cx,
                );
                return;
            };
            let number = view::next_number();
            workspace.open_item(format!("query:{number}"), window, cx, |window, cx| {
                QueryEditor::new(number, session, window, cx)
            });
        });
    })
    .detach();
}
