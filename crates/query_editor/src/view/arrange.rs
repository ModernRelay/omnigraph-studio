//! A stored question's answer, arranged where it is read (spec 063): the Data table's own
//! controls, over the rows the tab already holds. Chips for Columns, Sort, Group and Filters,
//! the filter being written and its pills, and a header with its order, menu and drag, are
//! `studio_ui::ds`'s (`arrange`), the pieces the Data table draws; what is this tab's own is
//! what they act on: the answer's columns, their kinds, and the arrangement the tab holds, which
//! the local projection (`studio_ui::projection`) applies without asking the server again.
//!
//! Nothing here reads the network or writes a graph. An arrangement is the tab's working copy
//! of its view (`QueryEditor::set_arrangement`): Save puts it in this view, Revert takes it back.

use std::cell::Cell;
use std::rc::Rc;

use studio_actions::table::{AddFilter, Cancel, ClearFilters, ConfirmEdit};
use studio_settings::{Arrangement, SavedFilter, SavedSort};
use studio_ui::column_order;
use studio_ui::ds::{ColumnCommand, OnColumn};
use studio_ui::projection::{Kind, Op, column_order as saved_order};

use super::*;

/// The most a toolbar of chips holds before it leaves their labels out: with every label the
/// four chips and the row count need about this much room (the table's own is 1,000 for six).
const COMPACT_ARRANGE_BELOW: f32 = 760.;

/// The filter being written: the column it tests, how, and what is wrong with it if it was
/// refused. It is the pill it will become.
pub(super) struct Draft {
    pub(super) column: String,
    pub(super) op: Op,
    pub(super) error: Option<String>,
    /// The applied filter this draft edits, by place: replaced where it stands when the draft
    /// is added, and left as it was when the draft goes.
    pub(super) replacing: Option<usize>,
}

/// What the tab holds for arranging, apart from the arrangement itself.
#[derive(Default)]
pub(super) struct ArrangeUi {
    pub(super) draft: Option<Draft>,
    /// The draft's value field, made when the first draft opens.
    pub(super) value: Option<Entity<Editor>>,
    _value_events: Option<Subscription>,
    /// Columns, Sort and Group.
    chips: [PopoverMenuHandle<ContextMenu>; 3],
    /// The draft's column and test menus.
    draft_menus: [PopoverMenuHandle<ContextMenu>; 2],
    /// A column's menu, where it was opened.
    header_menu: Option<(Entity<ContextMenu>, gpui::Point<Pixels>, Subscription)>,
    /// How wide the bar was laid out, for leaving the chips' labels out.
    pub(super) width: Rc<Cell<f32>>,
}

impl ArrangeUi {
    /// A column's menu, opened by a click or a right click on its header.
    pub(super) fn header_menu(&self) -> Option<AnyElement> {
        self.header_menu.as_ref().map(|(menu, position, _)| {
            studio_ui::ds::menu_at(menu.clone(), *position).into_any_element()
        })
    }

    pub(super) fn has_menu_open(&self) -> bool {
        self.header_menu.is_some()
    }
}

/// The operator a filter on a column of `kind` starts with: "is" where the column can be
/// tested so, else the first it can be.
fn default_op(kind: Kind) -> Op {
    let ops = Op::for_kind(kind);
    ops.iter()
        .copied()
        .find(|op| *op == Op::Eq)
        .or(ops.first().copied())
        .unwrap_or(Op::IsEmpty)
}

fn placeholder(op: Op) -> &'static str {
    match op {
        Op::In => "Values, separated by commas",
        Op::StartsWith => "Start of the value",
        _ => "Value",
    }
}

/// `names` as one arrangement's list keeps them after a change to its `order`: the names the
/// answer lacks stay where they were saved, so a question that returns them again finds them
/// as they were left.
fn keep_unknown(order: &mut Vec<String>, names: &[String], saved: &[String]) {
    let unknown: Vec<String> = saved
        .iter()
        .filter(|name| !names.contains(name))
        .cloned()
        .collect();
    if unknown.is_empty() {
        return;
    }
    if order.is_empty() {
        *order = column_order::arranged(names, &[]);
    }
    order.extend(unknown);
}

impl QueryEditor {
    fn answer(&self) -> Option<&RowsOutput> {
        match &self.output {
            Output::Rows(rows) => Some(rows),
            _ => None,
        }
    }

    /// Why this answer's rows cannot be filtered, ordered or grouped, when it is not every row
    /// its question has (a page, a cut, or fewer than the server counted): doing so would only
    /// look at the rows read and pass for the whole answer. Columns still apply.
    pub(super) fn rows_limit(&self) -> Option<String> {
        let rows = self.answer()?;
        match rows.whole {
            Whole::Yes => None,
            Whole::No { of } => Some(
                format!(
                    "{} Columns can still be hidden and moved.",
                    studio_ui::projection::Issue::Partial {
                        held: rows.table.rows.len(),
                        of,
                    }
                    .words()
                )
                .replace(
                    "so rows cannot be filtered, sorted or grouped.",
                    "so its rows cannot be filtered, sorted or grouped.",
                ),
            ),
        }
    }

    /// Says why rows cannot be arranged, when they cannot; true when it did.
    fn refuse_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.rows_limit() {
            Some(why) => {
                self.say(studio_workspace::ToastKind::Info, why, window, cx);
                true
            }
            None => false,
        }
    }

    /// Whether the chips leave their labels out: the bar is narrow.
    pub(super) fn arrange_compact(&self) -> bool {
        studio_ui::ds::compact_toolbar(self.arrange_ui.width.get(), COMPACT_ARRANGE_BELOW)
    }

    /// The names of the answer's columns.
    fn column_names(&self) -> Vec<String> {
        self.answer()
            .map(|rows| rows.table.columns.clone())
            .unwrap_or_default()
    }

    /// How many columns the arrangement shows.
    fn shown_count(&self) -> usize {
        self.answer()
            .map_or(0, |rows| rows.projection.columns.len())
    }

    // ---- the arrangement, changed one control at a time ----

    fn arranged(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Arrangement, &[String]),
    ) {
        let names = self.column_names();
        let mut arrangement = self.arrangement_shown().clone();
        change(&mut arrangement, &names);
        self.set_arrangement(arrangement, cx);
    }

    pub(super) fn set_sort(&mut self, sort: Option<(String, bool)>, cx: &mut Context<Self>) {
        // Taking an order off is always allowed; putting one on needs every row.
        if sort.is_some() && self.rows_limit().is_some() {
            return;
        }
        self.arranged(cx, |arrangement, _| {
            arrangement.sort = sort.map(|(property, descending)| SavedSort {
                property,
                descending,
            })
        });
    }

    pub(super) fn cycle_sort(&mut self, property: String, cx: &mut Context<Self>) {
        if self.rows_limit().is_some() {
            return;
        }
        let next = match &self.arrangement_shown().sort {
            Some(sort) if sort.property == property && !sort.descending => Some((property, true)),
            Some(sort) if sort.property == property => None,
            _ => Some((property, false)),
        };
        self.set_sort(next, cx);
    }

    pub(super) fn set_group(&mut self, column: Option<String>, cx: &mut Context<Self>) {
        if column.is_some() && self.rows_limit().is_some() {
            return;
        }
        self.arranged(cx, |arrangement, _| arrangement.group_by = column);
    }

    /// Shows or hides a column; the last one shown stays, since a grid with no column has
    /// nothing left to arrange.
    fn toggle_column(&mut self, name: &str, cx: &mut Context<Self>) {
        let shows = self.answer().is_some_and(|rows| {
            rows.projection
                .columns
                .iter()
                .any(|at| rows.table.columns[*at] == name)
        });
        if shows && self.shown_count() <= 1 {
            return;
        }
        self.arranged(cx, |arrangement, _| {
            column_order::toggle(&mut arrangement.hidden, name)
        });
    }

    fn show_all_columns(&mut self, cx: &mut Context<Self>) {
        self.arranged(cx, |arrangement, _| {
            arrangement.hidden.clear();
            arrangement.order.clear();
        });
    }

    fn move_column(&mut self, name: &str, step: isize, cx: &mut Context<Self>) {
        self.arranged(cx, |arrangement, names| {
            let saved = arrangement.order.clone();
            column_order::step(
                &mut arrangement.order,
                &arrangement.hidden,
                names,
                name,
                step,
            );
            keep_unknown(&mut arrangement.order, names, &saved);
        });
    }

    fn move_column_onto(&mut self, dragged: &str, target: &str, cx: &mut Context<Self>) {
        self.arranged(cx, |arrangement, names| {
            let saved = arrangement.order.clone();
            column_order::move_onto(&mut arrangement.order, names, dragged, target);
            keep_unknown(&mut arrangement.order, names, &saved);
        });
    }

    pub(super) fn remove_filter(&mut self, index: usize, cx: &mut Context<Self>) {
        self.arranged(cx, |arrangement, _| {
            if index < arrangement.filters.len() {
                arrangement.filters.remove(index);
            }
        });
        // A draft that edited this filter has nothing to replace.
        if let Some(draft) = &mut self.arrange_ui.draft {
            draft.replacing = match draft.replacing {
                Some(at) if at == index => None,
                Some(at) if at > index => Some(at - 1),
                other => other,
            };
        }
    }

    pub(super) fn clear_filters(
        &mut self,
        _: &ClearFilters,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_arrange() {
            return;
        }
        self.close_draft(window, cx);
        self.arranged(cx, |arrangement, _| arrangement.filters.clear());
    }

    // ---- what a person does to one column ----

    /// What a header or its menu does to the column `name`.
    fn column_commands(&self, name: &str, cx: &Context<Self>) -> OnColumn {
        let tab = cx.entity().downgrade();
        let name = name.to_owned();
        Rc::new(move |command, window, cx| {
            tab.update(cx, |tab, cx| {
                tab.run_column_command(&name, command, window, cx)
            })
            .ok();
        })
    }

    pub(super) fn run_column_command(
        &mut self,
        name: &str,
        command: ColumnCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Order, grouping and filters need every row; a partial answer says so and keeps what
        // it holds. Taking a grouping off, columns and the menu itself stay.
        if matches!(
            command,
            ColumnCommand::Sort(_)
                | ColumnCommand::CycleSort
                | ColumnCommand::Group(true)
                | ColumnCommand::Filter
        ) && self.refuse_rows(window, cx)
        {
            return;
        }
        match command {
            ColumnCommand::Sort(descending) => {
                self.set_sort(Some((name.to_owned(), descending)), cx)
            }
            ColumnCommand::CycleSort => self.cycle_sort(name.to_owned(), cx),
            ColumnCommand::Group(on) => self.set_group(on.then(|| name.to_owned()), cx),
            ColumnCommand::Filter => self.start_filter_on(name.to_owned(), window, cx),
            ColumnCommand::Move(step) => self.move_column(name, step, cx),
            ColumnCommand::MoveOnto { dragged } => self.move_column_onto(&dragged, name, cx),
            ColumnCommand::Hide => self.toggle_column(name, cx),
            ColumnCommand::ShowAll => self.show_all_columns(cx),
            ColumnCommand::OpenMenu(position) => self.open_header_menu(name, position, window, cx),
        }
    }

    /// What column `name`'s menu offers, by what the answer and the arrangement allow. On a
    /// partial answer it keeps what can still be done: taking a grouping off, moving, hiding and
    /// showing columns.
    pub(super) fn header_spec(&self, name: &str) -> Option<studio_ui::ds::ColumnMenu> {
        let rows = self.answer()?;
        let place = rows
            .projection
            .columns
            .iter()
            .position(|at| rows.table.columns[*at] == name)?;
        let shown = rows.projection.columns.len();
        let arrangement = self.arrangement_shown();
        let whole = self.rows_limit().is_none();
        let grouped = arrangement.group_by.as_deref() == Some(name);
        Some(studio_ui::ds::ColumnMenu {
            sort: whole.then(|| {
                arrangement
                    .sort
                    .as_ref()
                    .filter(|sort| sort.property == name)
                    .map(|sort| sort.descending)
            }),
            group: (whole || grouped).then_some(grouped),
            filter: whole,
            moves: Some([place == 0, place + 1 == shown]),
            hide: Some(shown <= 1),
            arranged: !arrangement.hidden.is_empty() || !arrangement.order.is_empty(),
        })
    }

    /// A column header's menu: order, group and filter by the column, move it, or hide it
    /// (`studio_ui::ds::column_menu`).
    fn open_header_menu(
        &mut self,
        name: &str,
        position: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(spec) = self.header_spec(name) else {
            return;
        };
        let act = self.column_commands(name, cx);
        let menu = ContextMenu::build(window, cx, move |menu, _, _| {
            studio_ui::ds::column_menu(menu, &spec, act.clone())
        });
        let subscription = cx.subscribe_in(
            &menu,
            window,
            |this, _, _: &gpui::DismissEvent, window, cx| {
                this.arrange_ui.header_menu = None;
                window.focus(&this.results_focus, cx);
                this.redraw_results(cx);
            },
        );
        window.focus(&menu.focus_handle(cx), cx);
        self.arrange_ui.header_menu = Some((menu, position, subscription));
        self.redraw_results(cx);
    }

    /// How column `place` of those shown behaves as a header: its order, its menu, its drag.
    pub(super) fn column_header(
        &self,
        rows: &RowsOutput,
        place: usize,
        width: f32,
        cx: &Context<Self>,
    ) -> Option<(studio_ui::ds::ColumnHeader, OnColumn)> {
        if !self.can_arrange() {
            return None;
        }
        let at = *rows.projection.columns.get(place)?;
        let name = rows.table.columns[at].clone();
        let sorted = self
            .arrangement_shown()
            .sort
            .as_ref()
            .filter(|sort| rows.projection.sorted && sort.property == name)
            .map(|sort| sort.descending);
        Some((
            studio_ui::ds::ColumnHeader {
                index: place,
                key: name.clone(),
                title: name.clone().into(),
                sorted,
                sortable: self.rows_limit().is_none(),
                movable: true,
                menu_open: self.arrange_ui.has_menu_open(),
                width: px(width),
                lead: Pixels::ZERO,
            },
            self.column_commands(&name, cx),
        ))
    }

    // ---- the filter being written ----

    pub(super) fn add_filter(
        &mut self,
        _: &AddFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_arrange() || self.refuse_rows(window, cx) {
            return;
        }
        let Some(rows) = self.answer() else {
            return;
        };
        // On the selected column when it is shown, else the first one shown.
        let at = self
            .selected
            .map(|(_, column)| column)
            .filter(|column| rows.projection.shows_column(*column))
            .or_else(|| rows.projection.columns.first().copied());
        if let Some(at) = at {
            let name = rows.table.columns[at].clone();
            self.start_filter_on(name, window, cx);
        }
    }

    fn kind_of(&self, name: &str) -> Kind {
        self.answer()
            .and_then(|rows| {
                let at = rows
                    .table
                    .columns
                    .iter()
                    .position(|column| column == name)?;
                rows.table.kinds.get(at).copied()
            })
            .unwrap_or(Kind::Unknown)
    }

    /// The value field, made the first time a filter is written.
    fn value_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<Editor> {
        if let Some(editor) = &self.arrange_ui.value {
            return editor.clone();
        }
        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Value", window, cx);
            editor.set_text_style_refinement(studio_ui::ds::field_text(cx));
            editor
        });
        self.arrange_ui._value_events =
            Some(cx.subscribe(&editor, |this, _, event: &EditorEvent, cx| {
                if let EditorEvent::BufferEdited = event {
                    if let Some(draft) = &mut this.arrange_ui.draft {
                        draft.error = None;
                    }
                    this.redraw_results(cx);
                }
                if matches!(event, EditorEvent::Focused | EditorEvent::Blurred) {
                    this.redraw_results(cx);
                }
            }));
        self.arrange_ui.value = Some(editor.clone());
        editor
    }

    /// Starts a filter on column `name`: a new one, which a filter being edited is left as it
    /// was by.
    pub(super) fn start_filter_on(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rows_limit().is_some() {
            return;
        }
        let op = default_op(self.kind_of(&name));
        let field = self.value_field(window, cx);
        field.update(cx, |field, cx| {
            field.set_text("", window, cx);
            field.set_placeholder_text(placeholder(op), window, cx);
        });
        self.arrange_ui.draft = Some(Draft {
            column: name,
            op,
            error: None,
            replacing: None,
        });
        self.focus_draft(window, cx);
        self.redraw_results(cx);
    }

    /// The draft tests another column, from its own menu: a filter being edited is still the
    /// one it replaces.
    fn change_draft_column(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let replacing = self
            .arrange_ui
            .draft
            .as_ref()
            .and_then(|draft| draft.replacing);
        self.start_filter_on(name, window, cx);
        if let Some(draft) = &mut self.arrange_ui.draft {
            draft.replacing = replacing;
        }
    }

    pub(super) fn set_draft_op(&mut self, op: Op, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(draft) = &mut self.arrange_ui.draft {
            draft.op = op;
            draft.error = None;
        }
        if let Some(field) = &self.arrange_ui.value {
            field.update(cx, |field, cx| {
                field.set_placeholder_text(placeholder(op), window, cx)
            });
        }
        self.focus_draft(window, cx);
        self.redraw_results(cx);
    }

    /// Edits the applied filter `index` in place of its pill.
    pub(super) fn edit_filter(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A filter kept on a partial answer is shown unapplied: it can be removed, and edited
        // once the answer holds every row.
        if self.refuse_rows(window, cx) {
            return;
        }
        let Some(filter) = self.arrangement_shown().filters.get(index).cloned() else {
            return;
        };
        let Some(op) = Op::from_key(&filter.op) else {
            return;
        };
        let text = match &filter.value {
            Value::Null => String::new(),
            other => gq_language::input::edit_text(other),
        };
        let field = self.value_field(window, cx);
        field.update(cx, |field, cx| {
            field.set_text(text.as_str(), window, cx);
            field.set_placeholder_text(placeholder(op), window, cx);
        });
        self.arrange_ui.draft = Some(Draft {
            column: filter.property,
            op,
            error: None,
            replacing: Some(index),
        });
        self.focus_draft(window, cx);
        self.redraw_results(cx);
    }

    /// Whether the draft takes the keyboard: its value field has it, or its test takes no value
    /// ("is empty"), so it has no field, and the results have it. The tab's own keys wait
    /// meanwhile, ↵ adds the draft and Esc closes it.
    pub(super) fn draft_takes_keys(&self, window: &Window, cx: &App) -> bool {
        let Some(draft) = &self.arrange_ui.draft else {
            return false;
        };
        self.arrange_ui
            .value
            .as_ref()
            .is_some_and(|field| field.focus_handle(cx).is_focused(window))
            || (!draft.op.takes_value() && self.results_focus.is_focused(window))
    }

    fn focus_draft(&self, window: &mut Window, cx: &mut Context<Self>) {
        let takes_value = self
            .arrange_ui
            .draft
            .as_ref()
            .is_some_and(|draft| draft.op.takes_value());
        match (&self.arrange_ui.value, takes_value) {
            (Some(field), true) => window.focus(&field.focus_handle(cx), cx),
            _ => window.focus(&self.results_focus, cx),
        }
    }

    pub(super) fn close_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.arrange_ui.draft.take().is_some() {
            window.focus(&self.results_focus, cx);
            self.redraw_results(cx);
        }
    }

    /// Esc: the draft goes, as it was; the filter it edited stays as it was.
    pub(super) fn cancel_draft(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        self.close_draft(window, cx);
    }

    /// ↵: adds the filter being written, when the answer can be tested with it as it is; else
    /// the draft says what is wrong and stays.
    pub(super) fn confirm_draft(
        &mut self,
        _: &ConfirmEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_draft(window, cx);
    }

    fn apply_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.arrange_ui.draft.is_none() {
            return false;
        }
        // The answer became partial under a draft: nothing is added, and the draft says why.
        if let Some(why) = self.rows_limit() {
            if let Some(draft) = &mut self.arrange_ui.draft {
                draft.error = Some(why);
            }
            self.redraw_results(cx);
            return false;
        }
        let Some(draft) = &self.arrange_ui.draft else {
            return false;
        };
        let text = self
            .arrange_ui
            .value
            .as_ref()
            .map(|field| field.read(cx).text(cx))
            .unwrap_or_default();
        let value = if draft.op.takes_value() {
            Value::String(text.clone())
        } else {
            Value::Null
        };
        let filter = SavedFilter {
            property: draft.column.clone(),
            op: draft.op.key().to_owned(),
            value,
        };
        let refusal = match self.answer() {
            None => {
                Some("Run the question first: rows are filtered once it has answered.".to_owned())
            }
            Some(_) if draft.op.takes_value() && text.trim().is_empty() => {
                Some("Give a value to test for, or choose “is empty”.".to_owned())
            }
            Some(rows) => studio_ui::projection::check_filter(&rows.table, &filter)
                .err()
                .map(|issue| issue.why()),
        };
        if let Some(error) = refusal {
            if let Some(draft) = &mut self.arrange_ui.draft {
                draft.error = Some(error);
            }
            self.redraw_results(cx);
            return false;
        }
        let replacing = draft.replacing;
        self.arrange_ui.draft = None;
        self.arranged(cx, |arrangement, _| match replacing {
            Some(at) if at < arrangement.filters.len() => arrangement.filters[at] = filter,
            _ => arrangement.filters.push(filter),
        });
        window.focus(&self.results_focus, cx);
        true
    }

    // ---- drawing ----

    /// The Columns chip: every column of the answer in the order shown, checked while it shows.
    fn columns_chip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let names = self.column_names();
        let hidden = names.len().saturating_sub(self.shown_count());
        let tab = cx.entity().downgrade();
        let (state_tab, toggle_tab, show_tab) = (tab.clone(), tab.clone(), tab);
        studio_ui::ds::columns_chip(
            studio_ui::ds::ColumnsControl {
                handle: self.arrange_ui.chips[0].clone(),
                hidden,
                compact: self.arrange_compact(),
                off: (names.len() < 2).then(|| "This answer has one column".to_owned()),
                about: "Show or hide columns · drag a column's header to move it".to_owned(),
                clear: "Show every column, in the order read",
            },
            Rc::new(move |cx: &App| {
                let Some(tab) = state_tab.upgrade() else {
                    return studio_ui::ds::ColumnsState {
                        choices: Vec::new(),
                        arranged: false,
                    };
                };
                let tab = tab.read(cx);
                let names = tab.column_names();
                let shown = tab.shown_count();
                let arrangement = tab.arrangement_shown();
                studio_ui::ds::ColumnsState {
                    choices: saved_order(&names, arrangement)
                        .into_iter()
                        .map(|key| {
                            let on = !arrangement.hidden.contains(&key);
                            studio_ui::ds::ColumnChoice {
                                title: key.clone(),
                                shown: on,
                                locked: on && shown <= 1,
                                key,
                            }
                        })
                        .collect(),
                    arranged: !arrangement.hidden.is_empty() || !arrangement.order.is_empty(),
                }
            }),
            Rc::new(move |key: &str, cx: &mut App| {
                let key = key.to_owned();
                toggle_tab
                    .update(cx, |tab, cx| tab.toggle_column(&key, cx))
                    .ok();
            }),
            Rc::new(move |cx: &mut App| {
                show_tab.update(cx, |tab, cx| tab.show_all_columns(cx)).ok();
            }),
        )
    }

    /// The Sort chip: any column, then the direction; the chip says the order and its × takes
    /// it off.
    fn sort_chip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let choices: Vec<(String, String)> = self
            .column_names()
            .into_iter()
            .map(|name| (name.clone(), name))
            .collect();
        let current = self
            .arrangement_shown()
            .sort
            .as_ref()
            .map(|sort| (sort.property.clone(), sort.descending));
        let label = current.as_ref().map(|(property, descending)| {
            SharedString::from(studio_ui::ds::sort_label(&choices, property, *descending))
        });
        let tab = cx.entity().downgrade();
        studio_ui::ds::sort_chip(
            studio_ui::ds::SortControl {
                prefix: "",
                handle: self.arrange_ui.chips[1].clone(),
                choices,
                current,
                label,
                compact: self.arrange_compact(),
                off: self.rows_limit(),
                about: "Order the rows by a column · a column's header orders by it too".to_owned(),
                clear: "Stop ordering the rows: they come as the question returns them",
            },
            Rc::new(move |sort, cx| {
                tab.update(cx, |tab, cx| tab.set_sort(sort, cx)).ok();
            }),
        )
    }

    /// The Group chip: any column; groups gather their rows under the column's value.
    fn group_chip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let own: Vec<(String, String)> = self
            .column_names()
            .into_iter()
            .map(|name| (name.clone(), name))
            .collect();
        let current = self.arrangement_shown().group_by.clone();
        let tab = cx.entity().downgrade();
        let set: studio_ui::ds::SetGroup = Rc::new(move |column, cx| {
            tab.update(cx, |tab, cx| tab.set_group(column, cx)).ok();
        });
        studio_ui::ds::group_chip(
            studio_ui::ds::GroupControl {
                handle: self.arrange_ui.chips[2].clone(),
                label: current.clone().map(SharedString::from),
                compact: self.arrange_compact(),
                off: self.rows_limit().or_else(|| {
                    own.is_empty()
                        .then(|| "This answer has no column to group by".to_owned())
                }),
                about: "Group the rows by a column's value".to_owned(),
                clear: "Stop grouping the rows",
            },
            Box::new(cx.listener(|this, _, _, cx| this.set_group(None, cx))),
            Rc::new(move |menu| {
                studio_ui::ds::group_menu_head(menu, &own, current.as_deref(), set.clone())
            }),
        )
    }

    fn filters_chip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let focus = self.results_focus.clone();
        let limit = self.rows_limit();
        studio_ui::ds::filters_chip(
            studio_ui::ds::FiltersControl {
                prefix: "",
                disabled: limit.is_some(),
                count: self.arrangement_shown().filters.len(),
                compact: self.arrange_compact(),
                clear: "Clear the filters",
            },
            move |_, cx| match &limit {
                Some(why) => studio_ui::ds::tooltip_view(why.clone(), cx),
                None => studio_ui::ds::tooltip_for_action_in_view(
                    "Add a filter",
                    &AddFilter,
                    &focus,
                    cx,
                ),
            },
            Box::new(cx.listener(|this, _, window, cx| this.add_filter(&AddFilter, window, cx))),
            Box::new(
                cx.listener(|this, _, window, cx| this.clear_filters(&ClearFilters, window, cx)),
            ),
        )
    }

    /// The pill of an applied filter: its column, test and value; a click edits it and its × takes
    /// it off. One whose operator a server alone can test is shown and removable, never edited.
    fn filter_pill(
        &self,
        index: usize,
        filter: &SavedFilter,
        rows: &RowsOutput,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let op = Op::from_key(&filter.op);
        let test = op.map_or_else(|| filter.op.clone(), |op| op.label().to_owned());
        let value = op
            .is_none_or(|op| op.takes_value())
            .then(|| match &filter.value {
                Value::Null => String::new(),
                other => gq_language::input::edit_text(other),
            });
        let icon = rows
            .table
            .columns
            .iter()
            .position(|name| *name == filter.property)
            .and_then(|at| rows.table.column_icon(at))
            .unwrap_or(IconName::CaseSensitive);
        let pill = studio_ui::ds::filter_pill(
            ("filter", index),
            icon,
            filter.property.clone(),
            test,
            value.filter(|value| !value.is_empty()).map(Into::into),
            cx.listener(move |this, _, _, cx| this.remove_filter(index, cx)),
            cx,
        );
        // A filter the answer cannot be tested with yet is shown as it was kept, dimmed, and
        // goes with its ×.
        let pill = pill.when(!rows.projection.filtered, |pill| {
            pill.opacity(studio_ui::ds::opacity::DIMMED)
        });
        match op {
            Some(_) if rows.whole != Whole::Yes => pill
                .tip(studio_ui::ds::tooltip(
                    "Not applied: this answer holds only some of its rows. Remove it, or edit it \
                     once every row is read",
                ))
                .into_any_element(),
            Some(_) => pill
                .cursor_pointer()
                .tip(studio_ui::ds::tooltip("Edit this filter"))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.edit_filter(index, window, cx)),
                )
                .into_any_element(),
            None => pill
                .tip(studio_ui::ds::tooltip(
                    "This test is not one an answer can make here: remove the filter",
                ))
                .into_any_element(),
        }
    }

    /// The filter being written, as the pill it will become.
    fn draft_pill(
        &self,
        draft: &Draft,
        rows: &RowsOutput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab = cx.entity().downgrade();
        let columns: Vec<(String, IconName)> = rows
            .table
            .columns
            .iter()
            .enumerate()
            .map(|(at, name)| {
                (
                    name.clone(),
                    rows.table
                        .column_icon(at)
                        .unwrap_or(IconName::CaseSensitive),
                )
            })
            .collect();
        let chosen_icon = columns
            .iter()
            .find(|(name, _)| *name == draft.column)
            .map(|(_, icon)| *icon);
        let ops = Op::for_kind(self.kind_of(&draft.column));
        let property_tab = tab.clone();
        let property_menu: studio_ui::ds::MakeMenu = Rc::new(move |window, cx| {
            let (tab, columns) = (property_tab.clone(), columns.clone());
            Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                for (name, icon) in columns.iter().cloned() {
                    let tab = tab.clone();
                    menu = menu.item(
                        ContextMenuEntry::new(name.clone())
                            .icon(icon)
                            .icon_color(Color::Muted)
                            .handler(move |window, cx| {
                                let name = name.clone();
                                tab.update(cx, |tab, cx| tab.change_draft_column(name, window, cx))
                                    .ok();
                            }),
                    );
                }
                menu
            }))
        });
        let op_menu: studio_ui::ds::MakeMenu = Rc::new(move |window, cx| {
            let (tab, ops) = (tab.clone(), ops.clone());
            Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                for op in ops {
                    let tab = tab.clone();
                    menu = menu.entry(op.label(), None, move |window, cx| {
                        tab.update(cx, |tab, cx| tab.set_draft_op(op, window, cx))
                            .ok();
                    });
                }
                menu
            }))
        });
        let value = draft.op.takes_value().then(|| {
            studio_ui::ds::filter_draft_value()
                .key_context("FilterValue")
                .children(
                    self.arrange_ui
                        .value
                        .clone()
                        .map(IntoElement::into_any_element),
                )
        });
        let _ = window;
        studio_ui::ds::filter_draft_pill(
            draft.error.is_some(),
            studio_ui::ds::DraftChoice {
                id: "filter-property",
                label: draft.column.clone().into(),
                icon: chosen_icon,
                handle: self.arrange_ui.draft_menus[0].clone(),
                menu: property_menu,
            },
            studio_ui::ds::DraftChoice {
                id: "filter-op",
                label: draft.op.label().into(),
                icon: None,
                handle: self.arrange_ui.draft_menus[1].clone(),
                menu: op_menu,
            },
            value,
            cx.listener(|this, _, window, cx| {
                this.apply_draft(window, cx);
            }),
            cx.listener(|this, _, window, cx| this.close_draft(window, cx)),
            cx,
        )
        .into_any_element()
    }

    /// The bar over a stored question's rows, as the Data table draws its own: the row count and
    /// the controls (Columns, Sort, Group, Filters) in a toolbar, and under it, while any filter
    /// stands or is being written, the filters as pills and what is not applied and why.
    pub(super) fn render_arrange_bar(
        &self,
        rows: &RowsOutput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use studio_ui::ds;
        if !self.can_arrange() {
            return None;
        }
        let projection = &rows.projection;
        // What it says: how many rows of how many are shown, as the table's count does.
        // A partial answer says it is one: the rows read, never the rows there are.
        let scope = if let Whole::No { of } = rows.whole {
            match of {
                Some(of) => format!(
                    "{} of {} read",
                    studio_ui::group_digits(projection.total),
                    studio_ui::plural(of, "row", "rows")
                ),
                None => format!(
                    "{} read, a page",
                    studio_ui::plural(projection.total, "row", "rows")
                ),
            }
        } else if projection.narrowed() {
            format!(
                "{} of {}",
                studio_ui::group_digits(projection.shown()),
                studio_ui::plural(projection.total, "row", "rows")
            )
        } else {
            studio_ui::plural(projection.total, "row", "rows")
        };
        let unsaved = !self.arrangement_shown().is_plain()
            && self
                .stored
                .as_ref()
                .is_some_and(|stored| stored.view.is_none());
        let toolbar = ds::toolbar_wrapping(cx)
            .id("arrange-bar")
            .relative()
            .child(self.measure_arrange_bar())
            .child(ds::text::muted(scope).single_line())
            .children(unsaved.then(|| {
                div()
                    .id("arrangement-unsaved")
                    .flex_none()
                    .tip(ds::tooltip("Not saved: Save as view… keeps it"))
                    .child(ds::text::meta("Unsaved".to_owned()).single_line())
            }))
            .child(div().flex_1())
            .child(
                // The controls as chips (spec 002, "Control chips"): each set one says what it
                // is set to and clears with its ×.
                ds::toolbar_actions()
                    .gap(px(space::SM))
                    .child(self.columns_chip(cx))
                    .child(self.sort_chip(cx))
                    .child(self.group_chip(cx))
                    .child(self.filters_chip(cx)),
            );
        let issues: Vec<String> = projection
            .issues
            .iter()
            .map(|issue| issue.words())
            .collect();
        let draft = self.arrange_ui.draft.as_ref();
        let editing = draft.and_then(|draft| draft.replacing);
        let filters = &self.arrangement_shown().filters;
        let filter_bar =
            (!filters.is_empty() || draft.is_some() || !issues.is_empty()).then(|| {
                let mut bar = h_flex()
                    .id("filter-bar")
                    .flex_none()
                    .flex_wrap()
                    .px(px(space::EDGE))
                    .py(px(space::SM))
                    .gap(px(space::SM))
                    .items_center()
                    .border_b_1()
                    .border_color(ds::surface::rule(cx));
                for (index, filter) in filters.iter().enumerate() {
                    if Some(index) != editing {
                        bar = bar.child(self.filter_pill(index, filter, rows, cx));
                    }
                }
                if let Some(draft) = draft {
                    bar = bar
                        .child(self.draft_pill(draft, rows, window, cx))
                        .children(draft.error.clone().map(ds::text::error));
                }
                bar = bar.children((!issues.is_empty()).then(|| {
                    let more = if issues.len() > 1 {
                        format!(" (+{} more)", issues.len() - 1)
                    } else {
                        String::new()
                    };
                    h_flex()
                        .id("arrange-issues")
                        .gap(px(space::XS))
                        .items_center()
                        .min_w_0()
                        .tip(ds::tooltip(issues.join(" ")))
                        .child(ds::icon::meta(IconName::Warning).color(Color::Warning))
                        .child(
                            ds::text::meta(format!("{}{more}", issues[0]))
                                .color(Color::Warning)
                                .truncate(),
                        )
                }));
                if !filters.is_empty() {
                    bar = bar.child(div().flex_1()).child(
                        ds::button("clear-filters", "Clear all")
                            .style(ButtonStyle::Subtle)
                            .tip_fn(|_, cx| {
                                ds::tooltip_for_action_view(
                                    "Remove every filter",
                                    &ClearFilters,
                                    cx,
                                )
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.clear_filters(&ClearFilters, window, cx)
                            })),
                    );
                }
                bar
            });
        Some(
            v_flex()
                .flex_none()
                .child(toolbar)
                .children(filter_bar)
                .into_any_element(),
        )
    }

    /// Reads the bar's width as it is laid out; a new one draws the tab again once this frame is
    /// done, as the table's toolbar does.
    fn measure_arrange_bar(&self) -> impl IntoElement {
        // The rows are drawn as a cached part of their own: it is the one to draw again.
        studio_ui::ds::measure_width(self.arrange_ui.width.clone(), self.results.entity_id())
    }
}
