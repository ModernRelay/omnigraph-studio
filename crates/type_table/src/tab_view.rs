//! A tab of a type's rows has one state (spec 055, Tab state): the view it shows, written as a
//! saved view is ([`SavedView`]): its type, the filters that select its rows, their order,
//! grouping and columns, its shape (a table or cards), and the saved view it is, if it is one.
//! The tab's identity (`SavedView::tab_key`), its link, what the workspace snapshot says of it,
//! the view strip's way to show its rows as cards or as a table, and an edit of what it shows
//! are each made from that one value, so none can say other than the tab shows.
//!
//! This module holds what a table and cards share of it: going to a view (`OpenView`), and why a
//! tab cannot show one it is asked to (`ShowView`).

use gpui::{Context, Window};
use studio_actions::graph::{OpenSavedView, OpenView, ShowSetInCards};
use studio_settings::{SavedView, ViewShape};
use studio_workspace::{ToastKind, Workspace};

use crate::model::ColumnSpec;

/// The view a Cards tab opening with `opening` shows: its type, filters and order, as cards.
pub(crate) fn cards_view(opening: &ShowSetInCards) -> SavedView {
    SavedView {
        type_name: opening.type_name.clone(),
        shape: ViewShape::Cards,
        filters: opening.filters.clone().unwrap_or_default(),
        sort: opening.sort.clone(),
        ..SavedView::default()
    }
}

/// What a tab can check a view against: what it shows now, the keys its filters take, its
/// columns, and whether it has read the schema they come from.
pub(crate) struct Fit<'a> {
    pub shown: &'a SavedView,
    pub filter_keys: Vec<String>,
    pub columns: &'a [ColumnSpec],
    pub schema_read: bool,
    /// The tab can group its rows by a key; none for cards, which group nothing.
    pub groups: Option<&'a dyn Fn(&str) -> bool>,
}

/// Why a tab that shows `fit.shown` cannot show `view` whole, if it cannot. Its type and saved
/// view, left empty, are the tab's; its shape is the tab's own view, which `OpenView` changes,
/// not this. A view of the tab is shown whole or not at all, so nothing is left out unsaid.
pub(crate) fn misfit(view: &SavedView, fit: &Fit<'_>) -> Option<String> {
    let shown = fit.shown;
    let ty = &shown.type_name;
    if view.query.is_some() {
        return Some("A query's view shows in its query's tab, not a type's rows.".into());
    }
    if !view.type_name.is_empty() && view.type_name != *ty {
        return Some(format!(
            "This tab shows {ty}, and the view shows {}: studio_graph::OpenView opens it.",
            view.type_name
        ));
    }
    if view.shape != shown.shape {
        return Some(format!(
            "This tab shows {ty} as {}, and the view as {}: studio_graph::OpenView shows its rows that way.",
            shown.shape.kind().slug(),
            view.shape.kind().slug()
        ));
    }
    if !view.id.is_empty() && view.id != shown.id {
        return Some(format!(
            "The view is the saved view {}, which this tab is not: studio_graph::OpenView opens it.",
            view.id
        ));
    }
    if !fit.schema_read {
        return Some(format!(
            "This tab is still reading {ty}'s schema: show the view once it has."
        ));
    }
    if let Some(filter) = view
        .filters
        .iter()
        .find(|filter| !fit.filter_keys.contains(&filter.property))
    {
        return Some(format!("{ty} has no {} to filter by.", filter.property));
    }
    if let Some(filter) = view
        .filters
        .iter()
        .find(|filter| gq_language::FilterOp::from_key(&filter.op).is_none())
    {
        return Some(format!("{} is not a filter's operator.", filter.op));
    }
    if let Some(sort) = &view.sort {
        let sort = gq_language::Sort {
            property: sort.property.clone(),
            descending: sort.descending,
        };
        if !crate::model::can_sort_by(fit.columns, &sort) {
            return Some(format!(
                "{ty}'s rows cannot be ordered by {}.",
                sort.property
            ));
        }
    }
    match fit.groups {
        None if view.group_by.is_some() || !view.hidden.is_empty() || !view.order.is_empty() => {
            Some("Cards show no grouping or columns: show these rows as a table for those.".into())
        }
        Some(groups) if view.group_by.as_deref().is_some_and(|key| !groups(key)) => Some(format!(
            "{ty}'s rows cannot be grouped by {}.",
            view.group_by.as_deref().unwrap_or_default()
        )),
        _ => view
            .hidden
            .iter()
            .chain(&view.order)
            .find(|key| !fit.columns.iter().any(|column| column.key == **key))
            .map(|key| format!("{ty} has no column {key}.")),
    }
}

/// Refuses in the window: an error toast, which is the action's decline for a program that ran
/// it (spec 055).
fn refuse(workspace: &mut Workspace, message: String, cx: &mut Context<Workspace>) {
    workspace.show_toast(ToastKind::Error, message, cx);
}

/// `OpenView`: the tab that shows the rows the view selects, in its shape, brought to the front
/// and shown as the view says; a new one when none is open. A saved view's id names its tab.
pub(crate) fn open_view(
    workspace: &mut Workspace,
    action: &OpenView,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let view = &action.view;
    if view.query.is_some() {
        refuse(
            workspace,
            "A query's view opens with studio_graph::OpenSavedView, by its id.".into(),
            cx,
        );
        return;
    }
    if !view.id.is_empty() {
        if view.shape != ViewShape::Table {
            refuse(
                workspace,
                "A saved view opens as a table; studio_graph::OpenAsCards shows its rows as cards."
                    .into(),
                cx,
            );
            return;
        }
        let open = OpenSavedView {
            id: view.id.clone(),
            preview: action.preview,
        };
        if let Some(table) = crate::open_saved_view(workspace, &open, window, cx) {
            table.update(cx, |table, cx| table.show_if_other(view, cx));
        }
        return;
    }
    if view.type_name.is_empty() {
        refuse(workspace, "The view names no type.".into(), cx);
        return;
    }
    match view.shape {
        ViewShape::Table => {
            let opening = crate::unsaved_opening(view);
            let key = view.tab_key(action.at_commit.as_deref());
            let table = crate::open_type_at(
                workspace,
                key,
                &view.type_name,
                action.at_commit.clone(),
                opening,
                action.preview,
                window,
                cx,
            );
            if let Some(table) = table {
                table.update(cx, |table, cx| table.show_if_other(view, cx));
            }
        }
        ViewShape::Cards => {
            if view.group_by.is_some() || !view.hidden.is_empty() || !view.order.is_empty() {
                refuse(
                    workspace,
                    "Cards show no grouping or columns: show these rows as a table for those."
                        .into(),
                    cx,
                );
                return;
            }
            let summary = crate::model::filters_summary(&crate::filters_from(&view.filters));
            let opening = ShowSetInCards {
                title: crate::model::set_title(&view.type_name, &summary),
                type_name: view.type_name.clone(),
                filters: (!view.filters.is_empty()).then(|| view.filters.clone()),
                sort: view.sort.clone(),
                ids: None,
                at_commit: action.at_commit.clone(),
                snapshot: None,
                select: None,
                preview: action.preview,
            };
            if let Some(cards) = crate::open_cards(workspace, opening, None, window, cx) {
                cards.update(cx, |cards, cx| cards.show_if_other(view, cx));
            }
        }
        ViewShape::Tree | ViewShape::Canvas => refuse(
            workspace,
            "A view of a type's rows opens as a table or as cards. From there, studio_graph::OpenAsTree shows them as a tree; a canvas walks from one node.".into(),
            cx,
        ),
    }
}
