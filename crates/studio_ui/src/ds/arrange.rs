//! The controls that arrange a grid's answer, drawn once for every grid that has them (spec 002,
//! "Control chips"; spec 063): the Data table's toolbar and the query tab's rows both call these,
//! so a chip, a column's header and the filter being written look and behave alike.
//!
//! Nothing here knows what the rows are. A control is given its choices as data and says what the
//! person did through a callback; the host (a type table reading a server, a query tab arranging
//! the answer it holds) decides what that means. What stays in a host is what is its own: the
//! table's relationships and their paths, and the tab's local typed projection.

use std::rc::Rc;

use gpui::{
    AnyElement, AnyView, App, ClickEvent, Div, Entity, MouseButton, MouseDownEvent, Pixels, Point,
    Render, SharedString, Stateful, Window,
};
use ui::prelude::*;
use ui::{IconPosition, PopoverMenu, PopoverMenuHandle};

use super::menu::{ContextMenu, ContextMenuEntry};
use super::{
    ControlChip, SetSort, Tipped as _, chip_button, control_chip, drag_preview, filter_draft,
    filter_draft_choice, filter_draft_end, header_fill_opaque, header_slot, icon, pill_rule,
    surface, text, tooltip,
};

/// What a menu's trigger makes each time it opens.
pub type MakeMenu = Rc<dyn Fn(&mut Window, &mut App) -> Option<Entity<ContextMenu>>>;

/// What a Columns menu entry does with a column's key.
pub type ToggleColumn = Rc<dyn Fn(&str, &mut App)>;

/// What a control does when pressed, as a host's own listener.
pub type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Whether a toolbar `width` wide (0 until measured) leaves its chips' labels out: under
/// `below`, where each host's toolbar with every label would not fit (hosts differ in what they
/// hold). The chips are then their icons, what each is set to still showing, and their tooltips
/// name them.
pub fn compact_toolbar(width: f32, below: f32) -> bool {
    width > 0. && width < below
}

/// A toolbar chip's tooltip: what the chip does, after its name while its label is left out.
pub fn chip_tip(compact: bool, name: &str, about: &str) -> String {
    if compact {
        format!("{name} · {about}")
    } else {
        about.to_owned()
    }
}

/// A chip that opens a menu: what it is, what it is set to, and why it is off when it is.
/// Its element ids are `id`, `{id}-menu` (the popover) and `{id}-chip`.
pub struct MenuChip {
    pub id: SharedString,
    pub icon: IconName,
    pub name: &'static str,
    /// What the control is set to, in the accent; none while it is not set.
    pub value: Option<SharedString>,
    pub handle: PopoverMenuHandle<ContextMenu>,
    /// Whether the label is left out ([`compact_toolbar`]).
    pub compact: bool,
    /// Why the control is off (constitution VI); `None` while it works.
    pub off: Option<String>,
    /// What it does, for the tooltip.
    pub about: String,
}

/// A [`MenuChip`] as the toolbar draws it: one raised pill holding its button and, while the
/// control is set and can be cleared, a hairline and its clear button. `menu` makes the menu
/// each time it opens.
pub fn menu_chip(
    chip: MenuChip,
    clear: Option<(SharedString, OnClick)>,
    menu: impl Fn(&mut Window, &mut App) -> Option<Entity<ContextMenu>> + 'static,
) -> ControlChip {
    let MenuChip {
        id,
        icon,
        name,
        value,
        handle,
        compact,
        off,
        about,
    } = chip;
    let open = handle.is_deployed();
    let trigger = chip_button(id.clone(), icon, name, value)
        .label_hidden(compact)
        .disabled(off.is_some())
        .when(!open, |button| {
            // Off, it says why rather than what it would do (constitution VI).
            let tip = chip_tip(compact, name, off.as_deref().unwrap_or(&about));
            button.tip(tooltip(tip))
        });
    let popover = PopoverMenu::new(SharedString::from(format!("{id}-menu")))
        .anchor(gpui::Anchor::TopRight)
        .with_handle(handle)
        .trigger(trigger)
        .menu(menu);
    let chip = control_chip(SharedString::from(format!("{id}-chip")), popover);
    match clear {
        Some((tip, on_clear)) => {
            chip.on_clear(tip, move |event, window, cx| on_clear(event, window, cx))
        }
        None => chip,
    }
}

// ---- Sort ----

/// How a Sort chip says an order: the property's title among `choices` (name, title), and an
/// arrow.
pub fn sort_label(choices: &[(String, String)], property: &str, descending: bool) -> String {
    let title = choices
        .iter()
        .find(|(name, _)| name == property)
        .map_or(property, |(_, title)| title.as_str());
    format!("{title} {}", if descending { "↓" } else { "↑" })
}

/// What a Sort chip says and offers.
pub struct SortControl {
    /// Its element ids' prefix.
    pub prefix: &'static str,
    pub handle: PopoverMenuHandle<ContextMenu>,
    /// The properties the rows can be ordered by: name and title.
    pub choices: Vec<(String, String)>,
    /// The order held: property and whether it runs descending.
    pub current: Option<(String, bool)>,
    /// How the order reads in the chip.
    pub label: Option<SharedString>,
    pub compact: bool,
    pub off: Option<String>,
    pub about: String,
    /// What its × says.
    pub clear: &'static str,
}

/// The Sort chip: the properties its rows can be ordered by, then the direction, in
/// [`super::sort_menu`]; the chip says the order and its × takes it off.
pub fn sort_chip(control: SortControl, set: SetSort) -> ControlChip {
    let SortControl {
        prefix,
        handle,
        choices,
        current,
        label,
        compact,
        off,
        about,
        clear,
    } = control;
    let sorted = current.is_some();
    let off = off.or_else(|| {
        choices
            .is_empty()
            .then(|| "Nothing here can be ordered".to_owned())
    });
    let clear_set = set.clone();
    menu_chip(
        MenuChip {
            id: format!("{prefix}sort").into(),
            icon: IconName::ChevronUpDown,
            name: "Sort",
            value: label,
            handle,
            compact,
            off,
            about,
        },
        sorted.then(|| {
            let on_clear: OnClick = Box::new(move |_, _, cx| clear_set(None, cx));
            (SharedString::from(clear), on_clear)
        }),
        move |window, cx| {
            let (current, choices, set) = (current.clone(), choices.clone(), set.clone());
            Some(ContextMenu::build(window, cx, move |menu, _, _| {
                super::sort_menu(menu, &choices, current.clone(), set.clone())
            }))
        },
    )
}

// ---- Columns ----

/// A column the Columns menu lists.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnChoice {
    pub key: String,
    pub title: String,
    pub shown: bool,
    /// The one left shown: hiding it would leave nothing to arrange.
    pub locked: bool,
}

/// What the Columns menu lists, read again each time the menu is rebuilt while it stays open.
pub struct ColumnsState {
    pub choices: Vec<ColumnChoice>,
    /// Whether a column is hidden or moved: "Show all columns" has something to undo.
    pub arranged: bool,
}

/// What a Columns chip says.
pub struct ColumnsControl {
    pub handle: PopoverMenuHandle<ContextMenu>,
    /// How many columns are not shown.
    pub hidden: usize,
    pub compact: bool,
    pub off: Option<String>,
    pub about: String,
    /// What its × says.
    pub clear: &'static str,
}

/// The Columns chip: every column, checked while it shows. The menu stays open while columns
/// are picked; its × and its last entry show every column in the order read.
pub fn columns_chip(
    control: ColumnsControl,
    state: Rc<dyn Fn(&App) -> ColumnsState>,
    toggle: ToggleColumn,
    show_all: Rc<dyn Fn(&mut App)>,
) -> ControlChip {
    let ColumnsControl {
        handle,
        hidden,
        compact,
        off,
        about,
        clear,
    } = control;
    let clear_all = show_all.clone();
    menu_chip(
        MenuChip {
            id: "columns".into(),
            icon: IconName::Eye,
            name: "Columns",
            value: (hidden > 0).then(|| format!("{hidden} hidden").into()),
            handle,
            compact,
            off,
            about,
        },
        (hidden > 0).then(|| {
            let on_clear: OnClick = Box::new(move |_, _, cx| clear_all(cx));
            (SharedString::from(clear), on_clear)
        }),
        move |window, cx| {
            let (state, toggle, show_all) = (state.clone(), toggle.clone(), show_all.clone());
            Some(ContextMenu::build_persistent(
                window,
                cx,
                move |menu, _, cx| {
                    let mut menu = menu.keep_open_on_confirm(true);
                    let ColumnsState { choices, arranged } = state(cx);
                    for ColumnChoice {
                        key,
                        title,
                        shown,
                        locked,
                    } in choices
                    {
                        let toggle = toggle.clone();
                        menu = menu.item(
                            ContextMenuEntry::new(title)
                                .toggleable(IconPosition::Start, shown)
                                .disabled(locked)
                                .handler(move |_, cx| toggle(&key, cx)),
                        );
                    }
                    let show_all = show_all.clone();
                    menu.separator().item(
                        ContextMenuEntry::new("Show all columns")
                            .toggleable(IconPosition::Start, false)
                            .disabled(!arranged)
                            .handler(move |_, cx| show_all(cx)),
                    )
                },
            ))
        },
    )
}

// ---- Group ----

/// What a Group menu's choice sets: a property's key, or none.
pub type SetGroup = Rc<dyn Fn(Option<String>, &mut App)>;

/// What a Group chip says.
pub struct GroupControl {
    pub handle: PopoverMenuHandle<ContextMenu>,
    /// How the grouping reads in the chip.
    pub label: Option<SharedString>,
    pub compact: bool,
    pub off: Option<String>,
    pub about: String,
    /// What its × says.
    pub clear: &'static str,
}

/// The Group chip. `menu` fills the menu: a host adds what only it has (the table's
/// relationships) after [`group_menu_head`].
pub fn group_chip(
    control: GroupControl,
    on_clear: OnClick,
    menu: Rc<dyn Fn(ContextMenu) -> ContextMenu>,
) -> ControlChip {
    let GroupControl {
        handle,
        label,
        compact,
        off,
        about,
        clear,
    } = control;
    let grouped = label.is_some();
    menu_chip(
        MenuChip {
            id: "group".into(),
            icon: IconName::ListTree,
            name: "Group",
            value: label,
            handle,
            compact,
            off,
            about,
        },
        grouped.then(|| (SharedString::from(clear), on_clear)),
        move |window, cx| {
            let menu = menu.clone();
            Some(ContextMenu::build(window, cx, move |built, _, _| {
                menu(built)
            }))
        },
    )
}

/// The start of every Group menu: no grouping, then each own property of the rows by
/// `(key, title)`, the current one checked.
pub fn group_menu_head(
    mut menu: ContextMenu,
    own: &[(String, String)],
    current: Option<&str>,
    set: SetGroup,
) -> ContextMenu {
    let pick = |property: Option<String>| {
        let set = set.clone();
        move |_: &mut Window, cx: &mut App| set(property.clone(), cx)
    };
    menu = menu
        .toggleable_entry(
            "No grouping",
            current.is_none(),
            IconPosition::Start,
            None,
            pick(None),
        )
        .separator();
    for (key, title) in own {
        menu = menu.toggleable_entry(
            title.clone(),
            current == Some(key.as_str()),
            IconPosition::Start,
            None,
            pick(Some(key.clone())),
        );
    }
    menu
}

// ---- Filters ----

/// What a Filters chip says.
pub struct FiltersControl {
    /// Its element ids' prefix.
    pub prefix: &'static str,
    /// Whether adding is off (the host says why in the tooltip).
    pub disabled: bool,
    /// How many filters are set.
    pub count: usize,
    pub compact: bool,
    /// What its × says.
    pub clear: &'static str,
}

/// The Filters chip: its button adds a filter (the draft opens in the filter bar under the
/// toolbar), and the count and × say and clear the ones set.
pub fn filters_chip(
    control: FiltersControl,
    tip: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
    on_add: OnClick,
    on_clear: OnClick,
) -> ControlChip {
    let FiltersControl {
        prefix,
        disabled,
        count,
        compact,
        clear,
    } = control;
    let chip = control_chip(
        SharedString::from(format!("{prefix}filter-chip")),
        chip_button(
            SharedString::from(format!("{prefix}add-filter")),
            IconName::Filter,
            "Filters",
            (count > 0).then(|| crate::group_count(count as i64).into()),
        )
        .label_hidden(compact)
        .disabled(disabled)
        .tip_fn(tip)
        .on_click(move |event, window, cx| on_add(event, window, cx)),
    );
    if count > 0 {
        chip.on_clear(clear, move |event, window, cx| on_clear(event, window, cx))
    } else {
        chip
    }
}

// ---- A column's header and menu ----

/// Reads the width of the bar it is placed in as it is laid out, into `width` (0 until it is):
/// an empty, absolutely placed strip as wide as its parent, which a toolbar asks
/// [`compact_toolbar`] about. A new width draws `view` again once the frame is done.
pub fn measure_width(width: Rc<std::cell::Cell<f32>>, view: gpui::EntityId) -> impl IntoElement {
    gpui::canvas(
        move |bounds, _, cx| {
            let now = f32::from(bounds.size.width);
            if (width.get() - now).abs() > 0.5 {
                width.set(now);
                cx.defer(move |cx| cx.notify(view));
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .w_full()
    .h(px(0.))
}

/// What a person does to a column from its header or its menu.
#[derive(Clone, Debug, PartialEq)]
pub enum ColumnCommand {
    /// Order by the column: ascending when `false`, descending when `true`.
    Sort(bool),
    /// A click on the header: ascending, then descending, then no order.
    CycleSort,
    /// Group by the column (`true`) or stop grouping by it.
    Group(bool),
    /// Write a filter on the column.
    Filter,
    /// Move the column this many places among the shown ones.
    Move(isize),
    /// The column `dragged` was dropped on this one: it takes this one's place.
    MoveOnto {
        dragged: String,
    },
    Hide,
    ShowAll,
    /// Open the column's menu where the pointer is.
    OpenMenu(Point<Pixels>),
}

/// What a host does with a [`ColumnCommand`] on one column.
pub type OnColumn = Rc<dyn Fn(ColumnCommand, &mut Window, &mut App)>;

/// What a column's menu offers; an entry the column cannot have is left out.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnMenu {
    /// Order by it, with the direction now held on it (`Some(descending)`), if it can be.
    pub sort: Option<Option<bool>>,
    /// Group by it, with whether the rows are grouped by it now, if they can be.
    pub group: Option<bool>,
    /// Whether a filter can be written on it.
    pub filter: bool,
    /// Move it earlier and later, each disabled where it cannot go; none for a pinned column.
    pub moves: Option<[bool; 2]>,
    /// Hide it, disabled when it is the last shown; none for a pinned column.
    pub hide: Option<bool>,
    /// Whether "Show all columns" has anything to undo.
    pub arranged: bool,
}

/// A column's menu, in the one order every grid has: order, group, filter, move, hide, show all.
pub fn column_menu(mut menu: ContextMenu, spec: &ColumnMenu, act: OnColumn) -> ContextMenu {
    // Entries line up with the checked ones when the menu has any.
    let checks = spec.sort.is_some() || spec.group.is_some();
    let entry = |label: &'static str, command: ColumnCommand| {
        let act = act.clone();
        let entry = ContextMenuEntry::new(label);
        let entry = if checks {
            entry.toggleable(IconPosition::Start, false)
        } else {
            entry
        };
        entry.handler(move |window, cx| act(command.clone(), window, cx))
    };
    if let Some(held) = spec.sort {
        for (label, descending) in [("Sort ascending", false), ("Sort descending", true)] {
            let act = act.clone();
            menu = menu.toggleable_entry(
                label,
                held == Some(descending),
                IconPosition::Start,
                None,
                move |window, cx| act(ColumnCommand::Sort(descending), window, cx),
            );
        }
    }
    if let Some(on) = spec.group {
        let act = act.clone();
        menu = menu.toggleable_entry(
            "Group by this column",
            on,
            IconPosition::Start,
            None,
            move |window, cx| act(ColumnCommand::Group(!on), window, cx),
        );
    }
    if spec.filter {
        menu = menu.item(entry("Filter…", ColumnCommand::Filter));
    }
    if let Some([earlier, later]) = spec.moves {
        menu = menu.separator();
        menu = menu.item(entry("Move left", ColumnCommand::Move(-1)).disabled(earlier));
        menu = menu.item(entry("Move right", ColumnCommand::Move(1)).disabled(later));
    }
    if let Some(disabled) = spec.hide {
        menu = menu.item(entry("Hide column", ColumnCommand::Hide).disabled(disabled));
    }
    if spec.arranged {
        menu = menu
            .separator()
            .item(entry("Show all columns", ColumnCommand::ShowAll));
    }
    menu
}

/// A column header being dragged onto another.
#[derive(Clone)]
pub struct DraggedColumn {
    pub key: String,
    pub title: SharedString,
}

impl Render for DraggedColumn {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        drag_preview(cx).child(text::body(self.title.clone()))
    }
}

/// How one column's header behaves.
pub struct ColumnHeader {
    pub index: usize,
    /// The column's key, which a drag carries.
    pub key: String,
    pub title: SharedString,
    /// The direction the rows are ordered in by this column, if they are.
    pub sorted: Option<bool>,
    pub sortable: bool,
    /// Whether it can be dragged onto another: a pinned column cannot.
    pub movable: bool,
    /// Whether a column menu is open, which hides the header's tooltip under it.
    pub menu_open: bool,
    /// The column's width, which the menu's button must fit in.
    pub width: Pixels,
    /// How far into the cell the controls at its start reach (a select-all check).
    pub lead: Pixels,
}

/// A grid column's header, as the Data table has always behaved and every grid now does: its
/// order shown by an arrow, a click ordering by it (ascending, descending, none), a right click
/// or the button at its end opening its menu, a drag onto another header moving it, and the
/// column's edge handles (`edges`) last, over everything. `cell` is the [`super::header_cell`]
/// with what is its own (a type, a select-all check) already in it.
pub fn column_header(
    cell: Div,
    header: ColumnHeader,
    act: OnColumn,
    edges: Vec<AnyElement>,
    cx: &App,
) -> AnyElement {
    let ColumnHeader {
        index,
        key,
        title,
        sorted,
        sortable,
        movable,
        menu_open,
        width,
        lead,
    } = header;
    let group = SharedString::from(format!("column-header-{index}"));
    let hover_bg = surface::hover(cx);
    let drop_bg = surface::selected_document(cx);
    let on_right = act.clone();
    let on_button = act.clone();
    let slot = header_slot(
        group.clone(),
        header_fill_opaque(sortable, cx),
        super::cell_action(("column-menu", index), IconName::Ellipsis)
            .tip(tooltip("Column menu"))
            .on_click(move |event: &ClickEvent, window, cx| {
                on_button(ColumnCommand::OpenMenu(event.position()), window, cx)
            }),
        width,
        lead,
    );
    let header_cell = cell
        .id(("column-header", index))
        .group(group)
        .relative()
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                on_right(ColumnCommand::OpenMenu(event.position), window, cx)
            },
        )
        .children(sorted.map(|descending| {
            icon::meta(if descending {
                IconName::ArrowDown
            } else {
                IconName::ArrowUp
            })
            .color(Color::Accent)
        }))
        .children(slot)
        .children(edges);
    // An unpinned header drags onto another to move its column there.
    let header_cell = if movable {
        let on_drop = act.clone();
        header_cell
            .on_drag(
                DraggedColumn {
                    key: key.clone(),
                    title,
                },
                |dragged, _, _, cx| {
                    cx.stop_propagation();
                    cx.new(|_| dragged.clone())
                },
            )
            .drag_over::<DraggedColumn>(move |style, _, _, _| style.bg(drop_bg))
            .on_drop(move |dragged: &DraggedColumn, window, cx| {
                on_drop(
                    ColumnCommand::MoveOnto {
                        dragged: dragged.key.clone(),
                    },
                    window,
                    cx,
                )
            })
    } else {
        header_cell
    };
    if !sortable {
        return header_cell.into_any_element();
    }
    let next = match sorted {
        None => "Sort ascending",
        Some(false) => "Sort descending",
        Some(true) => "Back to the order read",
    };
    header_cell
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg))
        // Not over the header's own menu, which opens under the pointer.
        .when(!menu_open, |header| {
            header.tip(tooltip(format!("{next} · rows without a value come last")))
        })
        .on_click(move |_, window, cx| act(ColumnCommand::CycleSort, window, cx))
        .into_any_element()
}

// ---- The filter being written ----

/// One menu segment of the filter being written: what it says now, its icon, and its menu.
pub struct DraftChoice {
    pub id: &'static str,
    pub label: SharedString,
    pub icon: Option<IconName>,
    pub handle: PopoverMenuHandle<ContextMenu>,
    pub menu: MakeMenu,
}

fn draft_choice(choice: DraftChoice) -> AnyElement {
    let DraftChoice {
        id,
        label,
        icon,
        handle,
        menu,
    } = choice;
    PopoverMenu::new(id)
        .with_handle(handle)
        .trigger(filter_draft_choice(
            SharedString::from(format!("{id}-button")),
            label,
            icon,
        ))
        .menu(move |window, cx| menu(window, cx))
        .into_any_element()
}

/// The filter being written, as the pill it will become (spec 002): its column, its test and,
/// when the test takes one, its value (`value` is the host's segment from
/// [`super::filter_draft_value`], which holds the field and the keys that go with it), then
/// add (↵) and discard (Esc). Every host's draft is this pill, so it reads and acts alike.
pub fn filter_draft_pill(
    invalid: bool,
    property: DraftChoice,
    op: DraftChoice,
    value: Option<Div>,
    on_apply: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_cancel: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    filter_draft("filter-draft", invalid, cx)
        .child(draft_choice(property))
        .child(pill_rule(cx))
        .child(draft_choice(op))
        .when_some(value, |pill, value| pill.child(pill_rule(cx)).child(value))
        .child(pill_rule(cx))
        .child(filter_draft_end(on_apply, on_cancel, cx))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui::{Modifiers, TestAppContext, point};

    use super::*;

    #[test]
    fn labels_go_when_the_bar_is_narrow_and_the_tip_then_names_the_chip() {
        assert!(!compact_toolbar(0., 1000.), "not before it is measured");
        assert!(compact_toolbar(500., 1000.));
        assert!(!compact_toolbar(1000., 1000.));
        assert_eq!(
            chip_tip(true, "Sort", "Order the rows"),
            "Sort · Order the rows"
        );
        assert_eq!(chip_tip(false, "Sort", "Order the rows"), "Order the rows");
    }

    #[test]
    fn a_sort_reads_as_its_title_and_an_arrow() {
        let choices = vec![("t.points".to_owned(), "Points".to_owned())];
        assert_eq!(sort_label(&choices, "t.points", true), "Points ↓");
        assert_eq!(sort_label(&choices, "other", false), "other ↑");
    }

    struct Header {
        said: Rc<RefCell<Vec<ColumnCommand>>>,
        sortable: bool,
    }

    impl Render for Header {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let said = self.said.clone();
            column_header(
                super::super::header_cell(None, "points", false).w(px(200.)),
                ColumnHeader {
                    index: 0,
                    key: "points".into(),
                    title: "points".into(),
                    sorted: None,
                    sortable: self.sortable,
                    movable: true,
                    menu_open: false,
                    width: px(200.),
                    lead: Pixels::ZERO,
                },
                Rc::new(move |command, _, _| said.borrow_mut().push(command)),
                Vec::new(),
                cx,
            )
        }
    }

    /// Every grid's header says the same things: a click orders, a right click and the menu's
    /// button open the menu where the pointer is, and a column that cannot be ordered ignores a
    /// click but still has its menu.
    #[gpui::test]
    async fn a_header_orders_on_a_click_and_opens_its_menu_on_a_right_click(
        cx: &mut TestAppContext,
    ) {
        cx.update(studio_theme::init_test);
        for sortable in [true, false] {
            let said: Rc<RefCell<Vec<ColumnCommand>>> = Rc::default();
            let (_, cx) = cx.add_window_view({
                let said = said.clone();
                move |_, _| Header { said, sortable }
            });
            let none = Modifiers::default();
            let at = point(px(60.), px(10.));
            cx.simulate_mouse_move(at, None, none);
            cx.simulate_click(at, none);
            cx.simulate_mouse_down(at, MouseButton::Right, none);
            cx.simulate_mouse_up(at, MouseButton::Right, none);
            let said = said.borrow().clone();
            assert_eq!(
                said.first() == Some(&ColumnCommand::CycleSort),
                sortable,
                "{said:?}"
            );
            assert!(
                matches!(said.last(), Some(ColumnCommand::OpenMenu(_))),
                "{said:?}"
            );
        }
    }
}
