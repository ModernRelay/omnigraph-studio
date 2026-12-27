//! Arranges a stored question's answer for one saved view (spec 063): which rows, in what order,
//! grouped how, and which columns, over the rows the tab already holds.
//!
//! The modal edits a copy. Nothing is asked of the server, and nothing is kept until the person
//! applies it: the tab then holds the arrangement as a change to its view, which Save puts into
//! the view, Save as new view puts into another, and Revert takes back.

use editor::{Editor, EditorEvent};
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render, Subscription,
    WeakEntity, Window,
};
use serde_json::Value;
use studio_settings::{Arrangement, SavedFilter, SavedSort};
use studio_ui::ds::Tipped as _;
use studio_ui::ds::menu::ContextMenu;
use studio_ui::ds::{ModalHeader, action_button, cancel_button, modal, modal_body, modal_footer};
use studio_ui::projection::{Kind, Op, column_order};
use studio_workspace::ModalView;
use ui::prelude::*;
use ui::{IconPosition, PopoverMenu};

/// What the answer is, as the modal needs it.
#[derive(Clone)]
pub struct Answer {
    /// The answer's column names, in the order read.
    pub columns: Vec<String>,
    /// How many rows it holds.
    pub rows: usize,
    /// Whether it holds every row the question has: with no, rows are not arranged.
    pub whole: bool,
    /// What each column holds, by column ([`Kind`]): the one rule the operators offered, and a
    /// saved filter's check, follow.
    pub kinds: Vec<Kind>,
}

/// What applying does: the tab takes the arrangement.
type Applied = Box<dyn Fn(Arrangement, &mut App)>;

/// A filter being edited: the column it tests, how, and the value typed.
struct FilterRow {
    column: String,
    /// The operator; one only a server can test is kept, shown and removable, never edited.
    op: Result<Op, String>,
    value: Entity<Editor>,
    /// What the value read as when the modal opened, and the saved value it came from: left
    /// alone unless the person changes the text.
    opened_as: String,
    saved: Value,
}

pub struct ArrangeModal {
    title: SharedString,
    answer: Answer,
    filters: Vec<FilterRow>,
    sort: Option<SavedSort>,
    group_by: Option<String>,
    /// Every column of the answer in the order shown, and whether it is hidden.
    columns: Vec<(String, bool)>,
    /// Saved names the answer does not have, kept as saved so a question that returns them again
    /// finds them as they were left.
    unknown_order: Vec<String>,
    unknown_hidden: Vec<String>,
    applied: Applied,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DismissEvent> for ArrangeModal {}

impl ModalView for ArrangeModal {}

impl Focusable for ArrangeModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ArrangeModal {
    pub fn new(
        title: impl Into<SharedString>,
        answer: Answer,
        arrangement: &Arrangement,
        applied: impl Fn(Arrangement, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let order = column_order(&answer.columns, arrangement);
        let columns = order
            .into_iter()
            .map(|name| {
                let hidden = arrangement.hidden.contains(&name);
                (name, hidden)
            })
            .collect();
        let unknown = |names: &[String]| -> Vec<String> {
            names
                .iter()
                .filter(|name| !answer.columns.contains(name))
                .cloned()
                .collect()
        };
        let mut this = Self {
            title: title.into(),
            filters: Vec::new(),
            sort: arrangement.sort.clone(),
            group_by: arrangement.group_by.clone(),
            columns,
            unknown_order: unknown(&arrangement.order),
            unknown_hidden: unknown(&arrangement.hidden),
            answer,
            applied: Box::new(applied),
            focus: cx.focus_handle(),
            _subscriptions: Vec::new(),
        };
        for filter in &arrangement.filters {
            this.push_filter(
                filter.property.clone(),
                Op::from_key(&filter.op).ok_or_else(|| filter.op.clone()),
                filter.value.clone(),
                window,
                cx,
            );
        }
        this
    }

    fn push_filter(
        &mut self,
        column: String,
        op: Result<Op, String>,
        saved: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = match &saved {
            Value::Null => String::new(),
            other => gq_language::input::edit_text(other),
        };
        let value = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Value", window, cx);
            editor.set_text(text.clone(), window, cx);
            editor
        });
        self._subscriptions
            .push(cx.subscribe(&value, |_, _, event: &EditorEvent, cx| {
                if let EditorEvent::BufferEdited = event {
                    cx.notify();
                }
            }));
        self.filters.push(FilterRow {
            column,
            op,
            value,
            opened_as: text,
            saved,
        });
    }

    /// What the answer's column `name` holds; `None` for a column it does not have.
    fn kind_of(&self, name: &str) -> Option<Kind> {
        let at = self
            .answer
            .columns
            .iter()
            .position(|column| column == name)?;
        self.answer.kinds.get(at).copied()
    }

    /// The operator a filter on `name` starts with, and the one a filter keeps when its column
    /// changes: "is" where the column can be tested so, else the first it can be.
    fn default_op(&self, name: &str) -> Op {
        let ops = Op::for_kind(self.kind_of(name).unwrap_or(Kind::Unknown));
        ops.iter()
            .copied()
            .find(|op| *op == Op::Eq)
            .or(ops.first().copied())
            .unwrap_or(Op::IsEmpty)
    }

    fn add_filter(&mut self, column: String, window: &mut Window, cx: &mut Context<Self>) {
        let op = self.default_op(&column);
        self.push_filter(column, Ok(op), Value::Null, window, cx);
        if let Some(row) = self.filters.last() {
            window.focus(&row.value.focus_handle(cx), cx);
        }
        cx.notify();
    }

    /// What the modal holds, as a view keeps it. The default order and an empty list are no
    /// arrangement, so a view with nothing arranged saves nothing.
    fn arrangement(&self, cx: &App) -> Arrangement {
        let filters = self
            .filters
            .iter()
            .map(|row| {
                let text = row.value.read(cx).text(cx);
                let takes_value = row.op.as_ref().map_or(true, |op| op.takes_value());
                let value = if !takes_value {
                    Value::Null
                } else if text == row.opened_as && !row.saved.is_null() {
                    row.saved.clone()
                } else {
                    Value::String(text)
                };
                SavedFilter {
                    property: row.column.clone(),
                    op: match &row.op {
                        Ok(op) => op.key().to_owned(),
                        Err(key) => key.clone(),
                    },
                    value,
                }
            })
            .collect();
        let natural = self
            .columns
            .iter()
            .map(|(name, _)| name)
            .eq(&self.answer.columns);
        let order = if natural && self.unknown_order.is_empty() {
            Vec::new()
        } else {
            self.columns
                .iter()
                .map(|(name, _)| name.clone())
                .chain(self.unknown_order.iter().cloned())
                .collect()
        };
        let hidden = self
            .columns
            .iter()
            .filter(|(_, hidden)| *hidden)
            .map(|(name, _)| name.clone())
            .chain(self.unknown_hidden.iter().cloned())
            .collect();
        Arrangement {
            filters,
            sort: self.sort.clone(),
            group_by: self.group_by.clone(),
            hidden,
            order,
        }
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        let arrangement = self.arrangement(cx);
        (self.applied)(arrangement, cx);
        cx.emit(DismissEvent);
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.filters.clear();
        self.sort = None;
        self.group_by = None;
        self.columns = self
            .answer
            .columns
            .iter()
            .map(|name| (name.clone(), false))
            .collect();
        self.unknown_order.clear();
        self.unknown_hidden.clear();
        cx.notify();
    }

    fn shown_count(&self) -> usize {
        self.columns.iter().filter(|(_, hidden)| !hidden).count()
    }

    fn move_column(&mut self, at: usize, by: isize, cx: &mut Context<Self>) {
        let to = at as isize + by;
        if to < 0 || to as usize >= self.columns.len() {
            return;
        }
        self.columns.swap(at, to as usize);
        cx.notify();
    }

    fn toggle_column(&mut self, at: usize, cx: &mut Context<Self>) {
        // The last column shown stays: a grid with no column shows nothing to arrange.
        let last_shown = !self.columns[at].1 && self.shown_count() == 1;
        if last_shown {
            return;
        }
        self.columns[at].1 = !self.columns[at].1;
        cx.notify();
    }

    /// A menu of `options` under a select trigger, the current one checked; `pick` gets the
    /// index chosen.
    fn select(
        &self,
        id: impl Into<SharedString>,
        shown: impl Into<SharedString>,
        tip: Option<SharedString>,
        options: Vec<(SharedString, bool)>,
        pick: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let this = cx.entity().downgrade();
        let id: SharedString = id.into();
        let pick = std::rc::Rc::new(pick);
        PopoverMenu::new(SharedString::from(format!("{id}-menu")))
            .full_width(true)
            .trigger(studio_ui::ds::select_trigger(
                SharedString::from(format!("{id}-trigger")),
                shown,
                tip,
            ))
            .menu(move |window, cx| {
                let (this, options, pick): (WeakEntity<Self>, _, _) =
                    (this.clone(), options.clone(), pick.clone());
                Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                    for (at, (label, checked)) in options.iter().enumerate() {
                        let (this, pick) = (this.clone(), pick.clone());
                        menu = menu.toggleable_entry(
                            label.clone(),
                            *checked,
                            IconPosition::Start,
                            None,
                            move |window, cx| {
                                this.update(cx, |this, cx| pick(this, at, window, cx)).ok();
                            },
                        );
                    }
                    menu
                }))
            })
            .anchor(gpui::Anchor::TopLeft)
            .into_any_element()
    }

    fn column_options(&self, current: Option<&str>) -> Vec<(SharedString, bool)> {
        self.answer
            .columns
            .iter()
            .map(|name| {
                (
                    SharedString::from(name.clone()),
                    current == Some(name.as_str()),
                )
            })
            .collect()
    }

    fn render_filters(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self
            .filters
            .iter()
            .enumerate()
            .map(|(at, row)| {
                let missing = !self.answer.columns.contains(&row.column);
                let column = if missing {
                    format!("{} (not in this answer)", row.column)
                } else {
                    row.column.clone()
                };
                let mut options = self.column_options(Some(&row.column));
                if missing {
                    options.insert(0, (SharedString::from(column.clone()), true));
                }
                let names = self.answer.columns.clone();
                let column_select = self.select(
                    format!("filter-column-{at}"),
                    column,
                    Some("The column this filter tests".into()),
                    options,
                    move |this, picked, _, cx| {
                        // With the missing column listed first, the picks are shifted by one.
                        if let Some(name) = picked
                            .checked_sub(usize::from(missing))
                            .and_then(|picked| names.get(picked))
                        {
                            this.filters[at].column = name.clone();
                            // An operator the new column cannot be tested with gives way.
                            let kind = this.kind_of(name).unwrap_or(Kind::Unknown);
                            if this.filters[at]
                                .op
                                .as_ref()
                                .is_ok_and(|op| !op.allows(kind))
                            {
                                this.filters[at].op = Ok(this.default_op(name));
                            }
                        }
                        cx.notify();
                    },
                    cx,
                );
                // Only what this column can be tested with is offered; an operator a saved filter
                // has that it cannot be (the column's type changed, or only a server can test it)
                // is shown first, as it is, and says so, so nothing is dropped quietly.
                let kind = self.kind_of(&row.column);
                let offered: Vec<Op> = kind.map(Op::for_kind).unwrap_or_default();
                let current = match &row.op {
                    Ok(op) if offered.contains(op) => None,
                    Ok(op) => Some(match kind {
                        Some(kind) => format!("{} (cannot test {})", op.label(), kind.label()),
                        None => format!("{} (column not in this answer)", op.label()),
                    }),
                    Err(key) => Some(format!("{key} (cannot be tested here)")),
                };
                let op_label = match (&current, &row.op) {
                    (Some(label), _) => label.clone(),
                    (None, Ok(op)) => op.label().to_owned(),
                    (None, Err(key)) => key.clone(),
                };
                let mut ops: Vec<(SharedString, bool)> = offered
                    .iter()
                    .map(|op| (SharedString::from(op.label()), row.op.as_ref() == Ok(op)))
                    .collect();
                let had_kept = current.is_some();
                if let Some(label) = current {
                    ops.insert(0, (SharedString::from(label), true));
                }
                let op_select = self.select(
                    format!("filter-op-{at}"),
                    op_label,
                    Some(
                        "How the column is tested; only what it can be tested with is listed"
                            .into(),
                    ),
                    ops,
                    move |this, picked, _, cx| {
                        let picked = picked.checked_sub(usize::from(had_kept));
                        let kind = this.kind_of(&this.filters[at].column);
                        if let Some(op) = picked
                            .zip(kind)
                            .and_then(|(p, kind)| Op::for_kind(kind).get(p).copied())
                        {
                            this.filters[at].op = Ok(op);
                        }
                        cx.notify();
                    },
                    cx,
                );
                let takes_value = row.op.as_ref().map_or(true, |op| op.takes_value());
                v_flex()
                    .gap(px(studio_ui::ds::space::XS))
                    .child(
                        h_flex()
                            .gap(px(studio_ui::ds::space::SM))
                            .items_center()
                            .child(div().flex_1().min_w_0().child(column_select))
                            .child(div().flex_1().min_w_0().child(op_select))
                            .child(
                                studio_ui::ds::icon_button(("filter-remove", at), IconName::Close)
                                    .tip(studio_ui::ds::tooltip("Remove this filter"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.filters.remove(at);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(takes_value, |column| {
                        column.child(
                            studio_ui::ds::field_frame(false, cx)
                                .child(studio_ui::ds::field_input(row.value.clone())),
                        )
                    })
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let add = self.select(
            "filter-add".to_string(),
            "Add a filter on…".to_string(),
            Some("Keep only the rows whose column passes a test".into()),
            self.column_options(None),
            |this, picked, window, cx| {
                if let Some(name) = this.answer.columns.get(picked).cloned() {
                    this.add_filter(name, window, cx);
                }
            },
            cx,
        );
        v_flex()
            .gap(px(studio_ui::ds::space::MD))
            .child(studio_ui::ds::text::muted("Match all filters".to_string()))
            .children(rows)
            .child(add)
    }

    fn render_order(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sort_label = match &self.sort {
            Some(sort) => sort.property.clone(),
            None => "No sort".to_owned(),
        };
        let mut sort_options = vec![(SharedString::from("No sort"), self.sort.is_none())];
        sort_options.extend(self.column_options(self.sort.as_ref().map(|s| s.property.as_str())));
        let sort = self.select(
            "sort-column".to_string(),
            sort_label,
            Some("Order the rows by a column".into()),
            sort_options,
            |this, picked, _, cx| {
                this.sort = match picked
                    .checked_sub(1)
                    .and_then(|p| this.answer.columns.get(p))
                {
                    Some(name) => Some(SavedSort {
                        property: name.clone(),
                        descending: this.sort.as_ref().is_some_and(|s| s.descending),
                    }),
                    None => None,
                };
                cx.notify();
            },
            cx,
        );
        let descending = self.sort.as_ref().is_some_and(|sort| sort.descending);
        let group_label = self
            .group_by
            .clone()
            .unwrap_or_else(|| "No grouping".to_owned());
        let mut group_options = vec![(SharedString::from("No grouping"), self.group_by.is_none())];
        group_options.extend(self.column_options(self.group_by.as_deref()));
        let group = self.select(
            "group-column".to_string(),
            group_label,
            Some("Gather the rows under each value of a column".into()),
            group_options,
            |this, picked, _, cx| {
                this.group_by = picked
                    .checked_sub(1)
                    .and_then(|p| this.answer.columns.get(p))
                    .cloned();
                cx.notify();
            },
            cx,
        );
        v_flex()
            .gap(px(studio_ui::ds::space::MD))
            .child(studio_ui::ds::text::muted("Order and groups".to_string()))
            .child(
                h_flex()
                    .gap(px(studio_ui::ds::space::SM))
                    .items_center()
                    .child(div().flex_1().min_w_0().child(sort))
                    .child(
                        studio_ui::ds::button(
                            "sort-direction",
                            if descending {
                                "Descending"
                            } else {
                                "Ascending"
                            },
                        )
                        .style(ButtonStyle::Subtle)
                        .start_icon(Icon::new(if descending {
                            IconName::ArrowDown
                        } else {
                            IconName::ArrowUp
                        }))
                        .disabled(self.sort.is_none())
                        .tip(studio_ui::ds::tooltip(if self.sort.is_none() {
                            "Choose a column to sort by first"
                        } else {
                            "Reverse the order; empty cells stay last"
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(sort) = &mut this.sort {
                                sort.descending = !sort.descending;
                            }
                            cx.notify();
                        })),
                    ),
            )
            .child(group)
    }

    fn render_columns(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let last = self.columns.len().saturating_sub(1);
        let only_shown = self.shown_count() == 1;
        let rows = self.columns.iter().enumerate().map(|(at, (name, hidden))| {
            let locked = !*hidden && only_shown;
            h_flex()
                .id(("arrange-column", at))
                .h(px(studio_ui::ds::size::ROW))
                .gap(px(studio_ui::ds::space::SM))
                .items_center()
                .child(
                    div().flex_1().min_w_0().child(
                        studio_ui::ds::checkbox(
                            ("arrange-show", at),
                            !*hidden,
                            name.clone(),
                            locked,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_column(at, cx)))
                        .tip(studio_ui::ds::tooltip(if locked {
                            "The last column shown stays"
                        } else if *hidden {
                            "Show this column"
                        } else {
                            "Hide this column; its cells stay in the answer"
                        })),
                    ),
                )
                .child(
                    studio_ui::ds::icon_button(("column-up", at), IconName::ArrowUp)
                        .disabled(at == 0)
                        .tip(studio_ui::ds::tooltip("Move earlier"))
                        .on_click(cx.listener(move |this, _, _, cx| this.move_column(at, -1, cx))),
                )
                .child(
                    studio_ui::ds::icon_button(("column-down", at), IconName::ArrowDown)
                        .disabled(at == last)
                        .tip(studio_ui::ds::tooltip("Move later"))
                        .on_click(cx.listener(move |this, _, _, cx| this.move_column(at, 1, cx))),
                )
        });
        v_flex()
            .gap(px(studio_ui::ds::space::XS))
            .child(studio_ui::ds::text::muted(format!(
                "Columns · {} of {} shown",
                self.shown_count(),
                self.columns.len()
            )))
            .child(
                div()
                    .id("arrange-columns")
                    .max_h(px(studio_ui::ds::size::LIST_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .children(rows),
            )
    }
}

impl Render for ArrangeModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scope = match (self.answer.whole, self.answer.rows) {
            (true, 1) => {
                "Filter and organize this result without running the query again.".to_owned()
            }
            (true, n) => {
                format!("Filter and organize these {n} results without running the query again.")
            }
            (false, n) => format!(
                "This answer holds only {} so far, so only its columns can be arranged: filters, \
                 order and groups need every result.",
                studio_ui::plural(n, "result", "results")
            ),
        };
        let rows_arranged = self.answer.whole;
        modal(cx)
            .key_context("ArrangeModal")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &menu::Confirm, _, cx| this.apply(cx)))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .child(
                ModalHeader::new(format!("Arrange {}", self.title))
                    .description(SharedString::from(scope))
                    .on_close(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            )
            .child(
                modal_body()
                    .id("arrange-body")
                    .max_h(relative(0.7))
                    .overflow_y_scroll()
                    .when(rows_arranged, |body| {
                        body.child(self.render_filters(cx))
                            .child(self.render_order(cx))
                    })
                    .child(self.render_columns(cx)),
            )
            .child(
                modal_footer(cx)
                    .child(
                        studio_ui::ds::button("arrange-reset", "Reset")
                            .style(ButtonStyle::Subtle)
                            .tip(studio_ui::ds::tooltip(
                                "Show every row and every column, as the question returns them",
                            ))
                            .on_click(cx.listener(|this, _, _, cx| this.reset(cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        cancel_button("arrange-cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                    )
                    .child(
                        action_button("arrange-apply", "Apply")
                            .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
                    ),
            )
    }
}
