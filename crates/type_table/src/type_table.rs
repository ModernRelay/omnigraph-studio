//! One virtualized table per node or edge type: engine-side filter and count, keyset pages
//! pinned to one commit, peek, value-bound cell edits.
//!
//! Layer 5 (`docs/architecture.md`). Plan: `specs/004-type-tables/plan.md`.

mod blob;
mod blob_view;
mod blob_write;
mod branch_diff;
mod card_format;
mod cards;
pub use cards::CardsStats;
mod cell_select;
mod dialogs;
mod fill;
mod filter_bar;
mod grouping;
mod masonry;
mod model;
mod new_view;
mod node_page;
mod offers;
mod pdf;
mod peek;
mod relations;
mod selection_summary;
mod suggest;
mod table;
#[cfg(test)]
mod test_support;
mod text_editor;
mod tile;
mod types_list;
mod words_field;
use filter_words as words;
mod write;

use gpui::{App, AppContext as _, Context, Entity, WeakEntity, Window};
use gq_language::{Filter, FilterOp};
use graph_store::GraphSession;
use serde_json::Value;
use studio_actions::graph::{
    OpenBlob, OpenNode, OpenNodePage, OpenSavedView, OpenTextEditor, OpenType, RestoreSavedView,
    ShowSetInCards, ShowSetInTable, UndoDelete,
};
use studio_settings::CardFormat;
use studio_workspace::{PanelPosition, ToastKind, Workspace};
use ui::IconName;

use blob_view::BlobView;
use cards::TypeCards;
use node_page::NodePage;
use peek::{NodePeek, PeekSubject};
use table::Opening;
pub use table::TypeTable;
use text_editor::TextEditor;
use types_list::TypesList;

/// Registers this surface: the tabs it restores (a type's table, its cards, a node's page, a
/// Blob, a long text), and with every new workspace the left dock's Graph panel and the actions that open what it shows (`OpenType`, `OpenNode`, `OpenNodePage`,
/// `OpenBlob`, `OpenTextEditor`, `UndoDelete`), and the inspector's view of a node another
/// crate's tab has selected (`register_node_inspector`). Its keys are in `assets/keymaps/`
/// (`TypeTable`, `TypeTable && editing`).
pub fn init(cx: &mut App) {
    studio_workspace::register_node_inspector(cx, node_inspector);
    // A Blob tab comes back with the value it showed, at the commit it read it at, writing to
    // the branch it wrote to.
    studio_workspace::register_item_kind(cx, "blob", |data, workspace, window, cx| {
        if let Some(saved) = saved_blob(data) {
            open_blob(workspace, &saved.open, saved.branch, window, cx);
        }
    });
    // A node's page comes back at the head, or at the commit it held.
    studio_workspace::register_item_kind(cx, "node", |data, workspace, window, cx| {
        let text = |key: &str| data.get(key).and_then(|v| v.as_str()).map(str::to_owned);
        if let (Some(type_name), Some(id)) = (text("type_name"), text("id")) {
            let action = OpenNodePage::new(type_name, id, text("at_commit"), false);
            // Named as it was until it is shown: a page behind another tab reads nothing.
            open_node_page(workspace, &action, text("label"), window, cx);
        }
    });
    // A text property's editor comes back reading the node at the head.
    studio_workspace::register_item_kind(cx, "text", |data, workspace, window, cx| {
        let text = |key: &str| data.get(key).and_then(|v| v.as_str()).map(str::to_owned);
        if let (Some(type_name), Some(id), Some(property)) =
            (text("type_name"), text("id"), text("property"))
        {
            let action = OpenTextEditor {
                type_name,
                id,
                property,
                read_at: None,
                text: None,
            };
            open_text_editor(workspace, &action, window, cx);
        }
    });
    // A Cards tab comes back holding its set, at the commit it held or at the head (spec 048).
    studio_workspace::register_item_kind(cx, CARDS_KIND, restore_cards);
    studio_workspace::register_item_kind(cx, "type_table", |data, workspace, window, cx| {
        if let Some((type_name, at_commit, opening)) = saved_table(data) {
            open_type(workspace, &type_name, at_commit, opening, false, window, cx);
        }
    });
    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        let Some(window) = window else { return };
        let handle = cx.entity().downgrade();
        let session = workspace.session().cloned();
        let types = cx.new(|cx| TypesList::new(handle, session, window, cx));
        let types: gpui::AnyView = types.into();
        workspace.add_panel(
            PanelPosition::Left,
            "types",
            "Data",
            IconName::Blocks,
            types.clone(),
            cx,
        );
        // A schema can hold hundreds of types: the list draws those in view.
        workspace.set_panel_scrolls_itself(&types, cx);
        workspace.register_action(|workspace, action: &UndoDelete, _window, cx| {
            undo_delete(workspace, action, cx);
        });
        workspace.register_action(|workspace, action: &OpenSavedView, window, cx| {
            open_saved_view(workspace, action, window, cx);
        });
        workspace.register_action(
            |workspace, _: &studio_actions::graph::NewView, window, cx| {
                let Some(session) = workspace.session().cloned() else {
                    workspace.show_toast(
                        ToastKind::Info,
                        "Open a graph first; views belong to one.",
                        cx,
                    );
                    return;
                };
                let handle = cx.entity().downgrade();
                workspace.toggle_modal(window, cx, move |window, cx| {
                    new_view::NewViewModal::new(handle, session, window, cx)
                });
            },
        );
        workspace.register_action(|workspace, action: &RestoreSavedView, _window, cx| {
            restore_saved_view(workspace, action, cx);
        });
        workspace.register_action(|workspace, action: &ShowSetInCards, window, cx| {
            // A new tab starts from the type's format in the settings. The tab that shows these
            // rows already shows them in the set's order (spec 020, Tab identity).
            let sort = sort_from(action.sort.as_ref());
            if let Some(cards) = open_cards(workspace, action.clone(), None, window, cx) {
                // Once this update has ended: an order the cards take keeps their tab, which
                // updates the workspace.
                cx.defer(move |cx| cards.update(cx, |cards, cx| cards.set_sort(sort, cx)));
            }
        });
        workspace.register_action(|workspace, action: &ShowSetInTable, window, cx| {
            let opening = Opening {
                filters: filters_from(action.filters.as_ref()),
                sort: sort_from(action.sort.as_ref()),
                ..Opening::default()
            };
            let sort = opening.sort.clone();
            let table = open_type(
                workspace,
                &action.type_name,
                action.at_commit.clone(),
                opening,
                action.preview,
                window,
                cx,
            );
            // The tab that shows these rows shows them in the set's order.
            if let Some(table) = table {
                table.update(cx, |table, cx| table.set_sort(sort, cx));
            }
        });
        workspace.register_action(|workspace, action: &OpenBlob, window, cx| {
            open_blob(workspace, action, None, window, cx);
        });
        workspace.register_action(|workspace, action: &OpenType, window, cx| {
            let filter = action.filter_id.clone().map(|id| match &action.via {
                Some(via) => Filter {
                    property: via.clone(),
                    op: FilterOp::RelatedTo,
                    value: Value::String(id),
                },
                None => Filter {
                    property: gq_language::builder::ID_FILTER.into(),
                    op: FilterOp::Eq,
                    value: Value::String(id),
                },
            });
            // The rows the action names: a captured set's, reopened (spec 020). Their tab is the
            // one that shows exactly them, beside the type's other tables (Tab identity).
            let captured = filters_from(action.filters.as_ref());
            let opening = Opening {
                filters: filter.clone().into_iter().chain(captured.clone()).collect(),
                ..Opening::default()
            };
            // The node named narrows the tab of the captured rows when it is open, or opens a
            // tab of its own when asked to be separate, which leaves that tab as it is.
            let key = match (&filter, action.separate) {
                (Some(_), false) => {
                    table_key(&action.type_name, action.at_commit.as_deref(), &captured)
                }
                _ => table_key(
                    &action.type_name,
                    action.at_commit.as_deref(),
                    &opening.filters,
                ),
            };
            let before: Vec<_> = workspace.all_items().map(|item| item.item_id()).collect();
            let table = open_type_at(
                workspace,
                key,
                &action.type_name,
                action.at_commit.clone(),
                opening,
                action.preview,
                window,
                cx,
            );
            if let (Some(table), Some(filter), false) = (table, filter, action.separate)
                && before.contains(&table.entity_id())
            {
                table.update(cx, |table, cx| table.show_only(filter, cx));
            }
        });
        // A node opens in the center, as its page (spec 020); the inspector shows what a
        // tab has selected, and is asked for nothing.
        workspace.register_action(|workspace, action: &OpenNode, window, cx| {
            let page = OpenNodePage::new(action.type_name.clone(), action.id.clone(), None, false);
            open_node_page(workspace, &page, None, window, cx);
        });
        workspace.register_action(|workspace, action: &OpenNodePage, window, cx| {
            // A page is opened from what a tab shows or has selected (a row, a chip, a related
            // node). The tab it comes from is not kept: if it is the preview, the page takes its
            // place and Back reopens it with its selection and scroll, so a walk of many hops is
            // one tab and a trail (navigation.md, R3). Work in it keeps it, as always.
            open_node_page(workspace, action, None, window, cx);
        });
        workspace.register_action(|workspace, action: &OpenTextEditor, window, cx| {
            open_text_editor(workspace, action, window, cx);
        });
    })
    .detach();
}

/// Opens a type's table, at the branch head or read-only at a commit, showing what `opening`
/// says, or activates the tab that shows those rows (spec 020, Tab identity).
fn open_type(
    workspace: &mut Workspace,
    type_name: &str,
    at_commit: Option<String>,
    opening: Opening,
    preview: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<TypeTable>> {
    let key = match &opening.view {
        Some(view) => view_key(view, at_commit.as_deref()),
        None => table_key(type_name, at_commit.as_deref(), &opening.filters),
    };
    open_type_at(
        workspace, key, type_name, at_commit, opening, preview, window, cx,
    )
}

/// Opens a type's table as [`open_type`] does, or activates the tab whose key is `key`.
#[allow(clippy::too_many_arguments)]
fn open_type_at(
    workspace: &mut Workspace,
    key: String,
    type_name: &str,
    at_commit: Option<String>,
    opening: Opening,
    preview: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<TypeTable>> {
    let session = workspace.session().cloned()?;
    if let Some(schema) = session.read(cx).schema_model()
        && schema.node(type_name).is_none()
        && schema.edge(type_name).is_none()
    {
        workspace.show_toast(
            ToastKind::Error,
            format!("The schema has no type {type_name}."),
            cx,
        );
        return None;
    }
    let handle = cx.entity().downgrade();
    let name = type_name.to_owned();
    workspace.open_item_with::<TypeTable>(key, preview, window, cx, move |window, cx| {
        TypeTable::opening(handle, session, name, at_commit, opening, window, cx)
    })
}

/// The kind a Cards tab is saved as.
pub(crate) const CARDS_KIND: &str = "cards";

/// A Cards tab as it was saved: the set it holds, and its format (spec 048), which the tab
/// keeps whatever the type's is by now. `None` for the format when the tab kept none that
/// reads: it then opens as a new tab does.
pub(crate) fn saved_cards(data: &Value) -> Option<(ShowSetInCards, Option<CardFormat>)> {
    let opening = serde_json::from_value::<ShowSetInCards>(data.clone()).ok()?;
    let format = data
        .get("format")
        .and_then(|format| serde_json::from_value(format.clone()).ok());
    Some((opening, format))
}

/// Opens a saved Cards tab again ([`saved_cards`]).
fn restore_cards(
    data: &Value,
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    if let Some((opening, format)) = saved_cards(data) {
        open_cards(workspace, opening, format, window, cx);
    }
}

/// Opens a set's cards (spec 048), or activates their tab when it is open. `format` is what a
/// saved tab kept; a new tab (`None`) takes the type's from the settings.
fn open_cards(
    workspace: &mut Workspace,
    opening: ShowSetInCards,
    format: Option<CardFormat>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<TypeCards>> {
    let session = workspace.session().cloned()?;
    if let Some(schema) = session.read(cx).schema_model()
        && schema.node(&opening.type_name).is_none()
    {
        workspace.show_toast(
            ToastKind::Error,
            format!("The schema has no node type {}.", opening.type_name),
            cx,
        );
        return None;
    }
    let handle = cx.entity().downgrade();
    let key = cards_key(&opening);
    let preview = opening.preview;
    workspace.open_item_with::<TypeCards>(key, preview, window, cx, move |window, cx| {
        TypeCards::new(handle, session, opening, format, window, cx)
    })
}

/// A Cards tab's key: its type, the commit it holds, and the rows it shows, by the filters that
/// select them or listed (spec 020, "Tab identity"); not their order, nor its format, which
/// change how the tab shows its rows, not which.
pub(crate) fn cards_key(opening: &ShowSetInCards) -> String {
    let set = serde_json::json!({
        "filters": filters_from(opening.filters.as_ref()),
        "ids": opening.ids,
    });
    format!(
        "cards/{}@{}/{set}",
        opening.type_name,
        opening.at_commit.as_deref().unwrap_or("head")
    )
}

/// A type table tab as `TypeTable::serialize` saved it: its type, the commit it is held at, and
/// how it opens again.
pub(crate) fn saved_table(data: &Value) -> Option<(String, Option<String>, Opening)> {
    let type_name = data.get("type_name")?.as_str()?.to_owned();
    let at_commit = data
        .get("at_commit")
        .and_then(|commit| commit.as_str())
        .map(str::to_owned);
    let sort = data.get("sort").and_then(|sort| {
        Some(gq_language::Sort {
            property: sort.get("property")?.as_str()?.to_owned(),
            descending: sort.get("descending")?.as_bool()?,
        })
    });
    let group_by = data
        .get("group_by")
        .and_then(|property| property.as_str())
        .map(str::to_owned);
    let keys = |name: &str| -> Vec<String> {
        data.get(name)
            .and_then(Value::as_array)
            .map(|keys| {
                keys.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut layout = model::ColumnLayout::new(keys("hidden"), keys("order"));
    if let Some(widths) = data.get("widths").and_then(Value::as_object) {
        for (key, width) in widths {
            if let Some(width) = width.as_f64() {
                layout.set_width(key, Some(width as f32));
            }
        }
    }
    let filters = data
        .get("filters")
        .cloned()
        .and_then(|filters| {
            serde_json::from_value::<Vec<studio_settings::SavedFilter>>(filters).ok()
        })
        .unwrap_or_default()
        .into_iter()
        .filter_map(|filter| {
            Some(gq_language::Filter {
                property: filter.property,
                op: gq_language::FilterOp::from_key(&filter.op)?,
                value: filter.value,
            })
        })
        .collect();
    // Its first read is the one its filters, order and grouping make.
    let opening = Opening {
        filters,
        sort,
        group_by,
        layout,
        // A tab saved with a key of its own (`own_key`, before a tab's key was the rows it
        // shows) is found by its filters now.
        view: data.get("view").and_then(Value::as_str).map(str::to_owned),
    };
    Some((type_name, at_commit, opening))
}

/// What a saved view's tab first shows: its filters, order, grouping and columns. Those the
/// schema no longer has are left out when it is read, as a restored tab's are.
pub(crate) fn view_opening(view: &studio_settings::SavedView) -> Opening {
    Opening {
        filters: view
            .filters
            .iter()
            .filter_map(|filter| {
                Some(Filter {
                    property: filter.property.clone(),
                    op: FilterOp::from_key(&filter.op)?,
                    value: filter.value.clone(),
                })
            })
            .collect(),
        sort: view.sort.as_ref().map(|sort| gq_language::Sort {
            property: sort.property.clone(),
            descending: sort.descending,
        }),
        group_by: view.group_by.clone(),
        layout: model::ColumnLayout::new(view.hidden.clone(), view.order.clone()),
        view: Some(view.key()),
    }
}

/// Filters as an action carries them (`OpenType`, `ShowSetInTable`, `ShowSetInCards`), a list
/// as a table keeps them; none, or a value that does not read as one, is no filter.
pub(crate) fn filters_from(filters: Option<&Value>) -> Vec<Filter> {
    filters
        .and_then(|filters| serde_json::from_value(filters.clone()).ok())
        .unwrap_or_default()
}

/// An order as an action carries it, `{"property", "descending"}`; none, or a value that does
/// not read as one, is the order the rows are stored in.
pub(crate) fn sort_from(sort: Option<&Value>) -> Option<gq_language::Sort> {
    let sort = sort?;
    Some(gq_language::Sort {
        property: sort.get("property")?.as_str()?.to_owned(),
        descending: sort.get("descending")?.as_bool()?,
    })
}

/// A node type's view as a stored query (spec 024), ready to paste into a `.gq` file in the
/// cluster's `queries/` folder: the query, then the values the view used for its parameters,
/// in comments above it. `Err` says why it cannot be one.
pub(crate) fn stored_query_text(
    schema: &gq_language::SchemaModel,
    view: &studio_settings::SavedView,
    filters: &[Filter],
) -> Result<(String, String), String> {
    if schema.node(&view.type_name).is_none() {
        return Err(format!(
            "Only a view of a node type can be a stored query, and {} is not one.",
            view.type_name
        ));
    }
    if filters.iter().any(|filter| filter.op.is_date_preset()) {
        return Err(
            "A filter for today, this week or the last 30 days moves every day, and a stored \
             query's parameter is a fixed date. Use an on-or-after filter, then copy it."
                .to_owned(),
        );
    }
    let sort = view.sort.as_ref().map(|sort| gq_language::Sort {
        property: sort.property.clone(),
        descending: sort.descending,
    });
    let name = if view.name.is_empty() {
        &view.type_name
    } else {
        &view.name
    };
    let query = gq_language::builder::stored_view_query(
        schema,
        &view.type_name,
        filters,
        sort.as_ref(),
        name,
    )
    .map_err(|error| format!("Studio could not write it as a query: {error:?}"))?;
    let mut text = format!(
        "// {} as a stored query. Save it in your cluster's queries/ folder, then run\n\
         // `omnigraph cluster apply`.\n",
        if view.name.is_empty() {
            format!("The {} table", view.type_name)
        } else {
            format!("The view “{}” of {}", view.name, view.type_name)
        }
    );
    if !query.params.is_empty() {
        text.push_str(&format!(
            "// The values the view used: {}\n",
            Value::Object(query.params.clone())
        ));
    }
    text.push_str(&query.text);
    Ok((query.name, text))
}

/// Copies a node type's view as a stored query (spec 024) and says so, or why it could not.
pub(crate) fn copy_as_stored_query(
    workspace: &WeakEntity<Workspace>,
    schema: Option<&gq_language::SchemaModel>,
    view: &studio_settings::SavedView,
    filters: &[Filter],
    cx: &mut App,
) {
    let Some(workspace) = workspace.upgrade() else {
        return;
    };
    let outcome = match schema {
        Some(schema) => stored_query_text(schema, view, filters),
        None => Err("The schema is still being read; try again in a moment.".to_owned()),
    };
    match outcome {
        Ok((name, text)) => {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            workspace.update(cx, |workspace, cx| {
                workspace.show_toast(
                    ToastKind::Info,
                    format!(
                        "Copied the stored query {name}. Save it in your cluster's queries/ \
                         folder and apply the cluster."
                    ),
                    cx,
                )
            });
        }
        Err(why) => workspace.update(cx, |workspace, cx| {
            workspace.show_toast(ToastKind::Error, why, cx)
        }),
    }
}

/// Opens a saved view's tab (spec 024), or shows the one it is in. Step 1 opens every view as
/// a table.
fn open_saved_view(
    workspace: &mut Workspace,
    action: &OpenSavedView,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<TypeTable>> {
    let session = workspace.session().cloned()?;
    let graph = session.read(cx).overrides_key();
    let Some(view) = studio_settings::StudioSettings::get(cx)
        .view(&graph, &action.id)
        .cloned()
    else {
        workspace.show_toast(ToastKind::Error, "That view was deleted.", cx);
        return None;
    };
    // A view of a query opens in the tab its source says (spec 024, 065), and runs only when the
    // person asked for the answer. A view whose settings name no one source opens nothing.
    if let Some(query) = &view.query {
        use studio_settings::ViewSource;
        match &query.source {
            ViewSource::File(path) => window.dispatch_action(
                Box::new(studio_actions::graph::OpenQueryFile {
                    path: Some(path.clone()),
                    view: Some(view.key()),
                    preview: action.preview,
                    run: action.run,
                }),
                cx,
            ),
            ViewSource::Inline(_) => window.dispatch_action(
                Box::new(studio_actions::graph::OpenScratchView {
                    id: view.key(),
                    preview: action.preview,
                    run: action.run,
                }),
                cx,
            ),
            ViewSource::Stored(name) => {
                let gone = session
                    .read(cx)
                    .stored_queries
                    .loaded()
                    .is_some_and(|queries| !queries.iter().any(|q| &q.name == name));
                if gone {
                    workspace.show_toast(
                        ToastKind::Error,
                        format!(
                            "“{}” runs the stored query {name}, which this graph no longer serves.",
                            view.name
                        ),
                        cx,
                    );
                } else {
                    window.dispatch_action(
                        Box::new(studio_actions::graph::OpenStoredQuery {
                            name: name.clone(),
                            view: Some(view.key()),
                            preview: action.preview,
                            run: action.run,
                            node: None,
                            at_commit: None,
                        }),
                        cx,
                    );
                }
            }
            ViewSource::Unusable(fault) => workspace.show_toast(
                ToastKind::Error,
                format!(
                    "“{}” was not opened: {}.",
                    view.name,
                    fault.why(&query.name)
                ),
                cx,
            ),
        }
        return None;
    }
    if let Some(schema) = session.read(cx).schema_model()
        && schema.node(&view.type_name).is_none()
        && schema.edge(&view.type_name).is_none()
    {
        workspace.show_toast(
            ToastKind::Error,
            format!(
                "“{}” shows {}, which this branch's schema does not have.",
                view.name, view.type_name
            ),
            cx,
        );
        return None;
    }
    let handle = cx.entity().downgrade();
    let opening = view_opening(&view);
    let shape = view.shape;
    let table = workspace.open_item_with::<TypeTable>(
        view_key(&view.key(), None),
        action.preview,
        window,
        cx,
        move |window, cx| {
            TypeTable::opening(handle, session, view.type_name, None, opening, window, cx)
        },
    );
    // Opened to be looked at, a view goes to the mode it was last shown in (spec 061). Its tree
    // is the same rows; nothing is read that the table did not read. A click only looks, and
    // a restored tab never comes here.
    if action.run
        && shape == studio_settings::ViewShape::Tree
        && let Some(table) = &table
    {
        use studio_workspace::Item as _;
        if let Some(tree) = table
            .read(cx)
            .view_action(studio_actions::ViewKind::Tree, cx)
        {
            window.dispatch_action(tree, cx);
        }
    }
    table
}

/// Deletes the view `id` of `graph`, with Undo on the toast, wherever it is deleted from: a view
/// is a setting, so Undo puts it back.
pub(crate) fn delete_view(
    workspace: &WeakEntity<Workspace>,
    graph: String,
    id: String,
    cx: &mut App,
) {
    let views = studio_settings::StudioSettings::get(cx).graph_views(&graph);
    let Some(at) = views.iter().position(|view| view.key() == id) else {
        return;
    };
    let view = views[at].clone();
    let name = view.name.clone();
    let restore = RestoreSavedView {
        graph: graph.clone(),
        at,
        view: serde_json::to_value(&view).unwrap_or_default(),
    };
    studio_settings::update(cx, move |settings| {
        settings.remove_view(&graph, &id);
    });
    if let Some(workspace) = workspace.upgrade() {
        workspace.update(cx, |workspace, cx| {
            workspace.show_toast_with_action(
                ToastKind::Success,
                format!("Deleted the view “{name}”."),
                "Undo",
                Box::new(restore),
                cx,
            )
        });
    }
}

/// Puts back a deleted view where it was (the Undo on its toast).
fn restore_saved_view(
    workspace: &mut Workspace,
    action: &RestoreSavedView,
    cx: &mut Context<Workspace>,
) {
    let Ok(view) = serde_json::from_value::<studio_settings::SavedView>(action.view.clone()) else {
        return;
    };
    let name = view.name.clone();
    let graph = action.graph.clone();
    let at = action.at;
    let taken = studio_settings::StudioSettings::get(cx).view_name_taken(&graph, &name, None);
    if taken {
        workspace.show_toast(
            ToastKind::Error,
            format!("“{name}” was not restored: another view has its name now."),
            cx,
        );
        return;
    }
    studio_settings::update(cx, move |settings| {
        settings.restore_view(&graph, at, view);
    });
}

/// What a saved view's tab key starts with ([`view_key`]).
pub(crate) const VIEW_KEY_PREFIX: &str = "view:";

/// One tab per saved view at the head, and one per view and commit.
pub(crate) fn view_key(id: &str, at_commit: Option<&str>) -> String {
    match at_commit {
        Some(commit) => format!("{VIEW_KEY_PREFIX}{id}@{commit}"),
        None => format!("{VIEW_KEY_PREFIX}{id}"),
    }
}

pub(crate) const TABLE_KEY_PREFIX: &str = "type:";

/// A table's key (spec 020, Tab identity): its type, the commit it holds, and the rows its
/// filters select. One tab per set of rows at the head, and one per set and commit; their
/// order, grouping and columns change how a tab shows its rows, not which tab it is.
pub(crate) fn table_key(type_name: &str, at_commit: Option<&str>, filters: &[Filter]) -> String {
    let at = at_commit
        .map(|commit| format!("@{commit}"))
        .unwrap_or_default();
    let rows = if filters.is_empty() {
        String::new()
    } else {
        format!("?{}", serde_json::to_string(filters).unwrap_or_default())
    };
    format!("{TABLE_KEY_PREFIX}{type_name}{at}{rows}")
}

/// The inspector's view of a node a tab of another crate has selected (a tree's row, a canvas's
/// chip): held at the commit the tab is held at, or else read at the commit the tab shows, or
/// at the branch head. It follows a selection that may be moving, so what it reads waits a
/// moment, and a node the selection passes is not read.
fn node_inspector(
    node: &studio_workspace::InspectedNode,
    session: &Entity<GraphSession>,
    cx: &mut App,
) -> gpui::AnyView {
    let subject = PeekSubject::Node {
        type_name: node.type_name.clone(),
        id: node.id.clone(),
    };
    let holds = node.at_commit.is_some();
    let snapshot = node.at_commit.clone().or_else(|| node.snapshot.clone());
    let session = session.clone();
    cx.new(|cx| {
        let mut peek = NodePeek::new(
            session,
            subject,
            None,
            snapshot,
            Default::default(),
            true,
            cx,
        );
        if holds {
            peek.hold_commit();
        }
        peek
    })
    .into()
}

/// Opens a text property in its editor, or shows the tab it is in.
fn open_text_editor(
    workspace: &mut Workspace,
    action: &OpenTextEditor,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(session) = workspace.session().cloned() else {
        return;
    };
    let key = TextEditor::key(&action.type_name, &action.id, &action.property);
    let action = action.clone();
    workspace.open_item(key, window, cx, move |window, cx| {
        TextEditor::new(
            session,
            action.type_name,
            action.id,
            action.property,
            action.read_at,
            action.text,
            window,
            cx,
        )
    });
}

/// Opens a node's page in a tab, or shows the tab it is in.
fn open_node_page(
    workspace: &mut Workspace,
    action: &OpenNodePage,
    saved_label: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(session) = workspace.session().cloned() else {
        return;
    };
    let key = NodePage::key(&action.type_name, &action.id, action.at_commit.as_deref());
    let (type_name, id, at_commit) = (
        action.type_name.clone(),
        action.id.clone(),
        action.at_commit.clone(),
    );
    let page = workspace.open_item_with::<NodePage>(
        key,
        action.preview,
        window,
        cx,
        move |_window, cx| NodePage::new(session, type_name, id, at_commit, saved_label, cx),
    );
    // Opened from a list, the page steps through it, also when the node's page was open already.
    if let (Some(page), Some(list)) = (page, &action.list) {
        page.update(cx, |page, cx| page.set_list(list.clone(), cx));
    }
}

/// A Blob tab as saved ([`BlobView`]'s `serialize`): the value it opens, and the branch it
/// writes to.
struct SavedBlob {
    open: OpenBlob,
    /// `None` only for a tab held at a commit, which writes nowhere.
    branch: Option<String>,
}

/// The Blob tab a saved one names: its value, the commit it read at, whether it holds that
/// commit, and the branch it writes to. One saved without saying whether it holds its commit
/// does not come back, nor one that writes without saying where: it would write to the branch
/// the window shows, which the commit it reads may not be on.
fn saved_blob(data: &Value) -> Option<SavedBlob> {
    let text = |key: &str| data.get(key).and_then(Value::as_str).map(str::to_owned);
    let open = OpenBlob {
        type_name: text("type_name")?,
        id: text("id")?,
        property: text("property")?,
        edge: data.get("edge").and_then(Value::as_bool).unwrap_or(false),
        at_commit: text("at_commit"),
        held: data.get("held")?.as_bool()?,
    };
    let held = open.held && open.at_commit.is_some();
    let branch = text("branch");
    if branch.is_none() && !held {
        return None;
    }
    Some(SavedBlob { open, branch })
}

/// The value `action` opens.
fn blob_cell(action: &OpenBlob) -> graph_client::BlobCell {
    graph_client::BlobCell {
        edge: action.edge,
        type_name: action.type_name.clone(),
        id: action.id.clone(),
        property: action.property.clone(),
    }
}

/// The tab `action` opens, on `branch` when it is given (one restored on the branch it was
/// saved on), else on the session's.
fn blob_view(
    session: Entity<GraphSession>,
    action: &OpenBlob,
    branch: Option<String>,
    window: &mut Window,
    cx: &mut Context<BlobView>,
) -> BlobView {
    let view = BlobView::new(
        session,
        blob_cell(action),
        action.at_commit.clone(),
        action.held,
        window,
        cx,
    );
    match branch {
        Some(branch) => view.on_branch(branch),
        None => view,
    }
}

/// Opens a Blob value in a tab of its own, or shows the tab it is in: the one for its commit
/// and for the branch it writes to, `branch` or the session's.
fn open_blob(
    workspace: &mut Workspace,
    action: &OpenBlob,
    branch: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(session) = workspace.session().cloned() else {
        return;
    };
    let writes_to = branch
        .clone()
        .unwrap_or_else(|| session.read(cx).branch.clone());
    let at = action.at_commit.as_deref();
    let key = BlobView::key(&blob_cell(action), at, action.held, &writes_to);
    let action = action.clone();
    workspace.open_item(key, window, cx, move |window, cx| {
        blob_view(session, &action, branch, window, cx)
    });
}

/// Undo on a delete's toast (spec 004): reads what the delete commit removed and inserts it
/// all again in one commit, bound to that commit, so it applies only while the branch still
/// stands where the delete left it. Nothing is retried. The write's outcome toasts as every
/// write's does; this says only why nothing was sent.
fn undo_delete(workspace: &mut Workspace, action: &UndoDelete, cx: &mut Context<Workspace>) {
    let Some(session) = workspace.session().cloned() else {
        return;
    };
    let (branch, schema) = {
        let session = session.read(cx);
        (session.branch.clone(), session.schema_model())
    };
    if branch != action.branch {
        workspace.show_toast(
            ToastKind::Error,
            format!(
                "Nothing was restored: the delete was on {}. Switch to it to undo.",
                action.branch
            ),
            cx,
        );
        return;
    }
    let Some(schema) = schema else {
        return;
    };
    let query =
        graph_store::deletes::undo_query(session.clone(), schema, action.commit.clone(), cx);
    let (commit, what) = (action.commit.clone(), action.what.clone());
    // To the delete's branch, though the window moves elsewhere while the rows are read.
    let branch = action.branch.clone();
    cx.spawn(async move |workspace, cx| {
        let toast = |kind: ToastKind, message: String, cx: &mut gpui::AsyncApp| {
            workspace
                .update(cx, |workspace, cx| workspace.show_toast(kind, message, cx))
                .ok();
        };
        let query = match query.await {
            Ok(query) => query,
            Err(reason) => {
                toast(
                    ToastKind::Error,
                    format!("Nothing was restored. {reason}"),
                    cx,
                );
                return;
            }
        };
        let write = session.update(cx, |session, cx| {
            let description = format!("Undo: {what}");
            session.write_on(&branch, &query, Some(commit), description, None, cx)
        });
        write.await;
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A view deleted from a table's Views menu goes as one deleted from the sidebar: that view
    /// alone, by its id, with Undo on the toast (constitution IV). The menu used to delete by
    /// type and name, at once and with no toast.
    #[gpui::test]
    fn a_deleted_view_offers_undo(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            studio_settings::keep_changes_in_memory(cx);
        });
        let graph = "dev/knowledge";
        cx.update(|cx| {
            studio_settings::update(cx, move |settings| {
                for name in ["Founders", "Engineers"] {
                    settings.save_view(
                        graph,
                        studio_settings::SavedView {
                            name: name.into(),
                            type_name: "Person".into(),
                            ..Default::default()
                        },
                    );
                }
            })
        });
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        let names = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                studio_settings::StudioSettings::get(cx)
                    .views_for(graph, "Person")
                    .into_iter()
                    .map(|view| view.name)
                    .collect::<Vec<_>>()
            })
        };
        let founders = cx.update(|_, cx| {
            studio_settings::StudioSettings::get(cx).views_for(graph, "Person")[0].key()
        });
        let weak = workspace.downgrade();
        cx.update(|_, cx| delete_view(&weak, graph.into(), founders, cx));
        cx.run_until_parked();
        assert_eq!(names(cx), ["Engineers"]);
        workspace.read_with(cx, |workspace, _| {
            assert_eq!(
                workspace.toast_messages(),
                [gpui::SharedString::from("Deleted the view “Founders”.")]
            )
        });
    }

    /// A node type's view copies as a stored query with its values in a comment above it; an
    /// edge type's, or one filtered by a moving date, says why it cannot (spec 024).
    #[test]
    fn a_view_copies_as_a_stored_query_or_says_why_not() {
        let schema =
            gq_language::SchemaModel::parse(include_str!("../../../dev/cluster/knowledge.pg"))
                .unwrap();
        let view = studio_settings::SavedView {
            name: "Berlin companies".into(),
            type_name: "Company".into(),
            ..studio_settings::SavedView::default()
        };
        let filters = [Filter {
            property: "city".into(),
            op: FilterOp::Eq,
            value: serde_json::json!("Berlin"),
        }];
        let (name, text) = stored_query_text(&schema, &view, &filters).unwrap();
        assert_eq!(name, "berlin_companies");
        assert!(
            text.starts_with("// The view “Berlin companies” of Company as a stored query."),
            "{text}"
        );
        assert!(
            text.contains(r#"// The values the view used: {"city":"Berlin"}"#),
            "{text}"
        );
        assert!(
            text.contains("query berlin_companies($city: String)"),
            "{text}"
        );
        assert!(
            gq_language::check::check(&schema, &text)
                .diagnostics
                .is_empty(),
            "it type-checks with its comments: {text}"
        );

        let edge = schema.edges.first().unwrap().name.clone();
        let of_edge = studio_settings::SavedView {
            type_name: edge,
            ..view.clone()
        };
        assert!(stored_query_text(&schema, &of_edge, &[]).is_err());
        let today = [Filter {
            property: "created_at".into(),
            op: FilterOp::Today,
            value: Value::Null,
        }];
        let why = stored_query_text(&schema, &view, &today).unwrap_err();
        assert!(why.contains("fixed date"), "{why}");
    }
}
