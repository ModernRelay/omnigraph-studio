//! Studio components on Zed's `ui`: the data grid pieces shared by type tables and query
//! results, value formatting, empty and error states.
//!
//! Layer 2 (`docs/architecture.md`). Plan: `specs/002-app-shell/plan.md`.

use gpui::{AnyElement, App, Div, Hsla, Pixels, SharedString};
use serde_json::Value;
use ui::prelude::*;

pub use studio_theme::TypeTints;

mod changes;
pub mod column_order;
pub mod ds;
mod grid_places;
pub mod motion;
pub mod node_names;
mod overlay_slot;
pub mod projection;
mod resize;
pub mod rows;
mod tags;
pub mod text;
mod values;
pub mod window_buttons;

pub use changes::{
    ChangeKind, PropertyRow, RelationshipLine, TextFolds, change_counts, changed_value,
    property_body, property_row, property_row_led,
};
pub use ds::cell_text::{CellText, cell_text, cell_text_width, shown_part};
pub use grid_places::{GridPlace, columns_in_view, grid_places, scrolled_within};
pub use overlay_slot::{OverlaySlot, OverlaySlotElement};
pub use resize::{
    COLUMN_MAX_WIDTH, COLUMN_MIN_WIDTH, ColumnDrag, ColumnEdge, ColumnResize, clamp_width,
    column_resize_handle,
};
pub use tags::{Tags, tags};
pub use values::{
    CopyableValue, format_bytes, format_elapsed, group_count, group_digits, now_micros, plural,
    relative_span, relative_time, short_commit_id, utc_date_time, value_text,
};

/// A column in a data grid.
#[derive(Debug, Clone)]
pub struct GridColumn {
    pub key: SharedString,
    pub title: SharedString,
    /// The declared type, shown under the title.
    pub detail: Option<SharedString>,
    pub width: Pixels,
    pub align_right: bool,
    /// The kind icon before the title, where the column's kind is known (`ds::header_cell`).
    pub icon: Option<IconName>,
}

impl GridColumn {
    pub fn new(key: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            key: key.into(),
            title: title.into(),
            detail: None,
            width: px(180.),
            align_right: false,
            icon: None,
        }
    }

    pub fn icon(mut self, icon: Option<IconName>) -> Self {
        self.icon = icon;
        self
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width;
        self
    }

    pub fn align_right(mut self, align_right: bool) -> Self {
        self.align_right = align_right;
        self
    }
}

pub const ROW_HEIGHT: f32 = ds::size::ROW;
pub const HEADER_HEIGHT: f32 = ds::size::HEADER;

/// The header row of a read-only grid, drawn as the type table draws its own: the header's
/// fill under a hairline, each column's kind icon, name and type from the same
/// [`ds::header_cell`], and a rule between columns (spec 062).
pub fn grid_header(columns: &[GridColumn], leading: Pixels, cx: &App) -> Div {
    resizable_grid_header(
        columns,
        None,
        leading,
        Pixels::ZERO,
        |_, _| None,
        |_| None,
        cx,
    )
}

/// [`grid_header`] at a frame's `places` (every column when `None`; see [`grid_places`]),
/// with what `handle` gives for a column's edge, last in each cell: a [`column_resize_handle`]
/// for column `index`'s end in its own cell, and for the column before's edge at the start of
/// the next, where that column is drawn against it and its start is in view: the header is
/// `scrolled` that far sideways, and a start at or left of the view's edge has the column
/// before it out of view. The handle draws the rule after every column but the last
/// ([`ColumnEdge::End`]), as in the type table. `behavior` gives a column the header every
/// arranged grid has ([`ds::column_header`]: its order, its menu, its drag), or none.
pub fn resizable_grid_header(
    columns: &[GridColumn],
    places: Option<&[GridPlace]>,
    leading: Pixels,
    scrolled: Pixels,
    mut handle: impl FnMut(usize, ColumnEdge) -> Option<AnyElement>,
    mut behavior: impl FnMut(usize) -> Option<(ds::ColumnHeader, ds::OnColumn)>,
    cx: &App,
) -> Div {
    let every: Vec<GridPlace>;
    let places = match places {
        Some(places) => places,
        None => {
            every = (0..columns.len()).map(GridPlace::Column).collect();
            &every
        }
    };
    let last = columns.len().saturating_sub(1);
    h_flex()
        .h(px(HEADER_HEIGHT))
        .flex_none()
        .bg(ds::header_fill(cx))
        .border_b_1()
        .border_color(ds::surface::rule(cx))
        .child(
            div()
                .w(leading)
                .h_full()
                .flex_none()
                .when(leading > Pixels::ZERO, |gutter| ds::cell_rule(gutter, cx)),
        )
        .children(places.iter().enumerate().map(|(at, place)| {
            let index = match *place {
                GridPlace::Column(index) => index,
                GridPlace::Gap(width) => return div().w(width).flex_none().into_any_element(),
            };
            let start = leading
                + columns[..index]
                    .iter()
                    .fold(Pixels::ZERO, |x, c| x + c.width);
            let after = index.checked_sub(1).filter(|before| {
                at > 0 && places[at - 1] == GridPlace::Column(*before) && start > scrolled
            });
            let column = &columns[index];
            let cell = ds::header_cell(column.icon, column.title.clone(), false)
                .relative()
                .w(column.width)
                .flex_none()
                .when(column.align_right, |d| d.justify_end())
                .children(column.detail.clone().map(|detail| {
                    div().min_w_0().flex_shrink(1000.).child(
                        ds::text::meta(detail)
                            .color(Color::Disabled)
                            .single_line()
                            .truncate(),
                    )
                }));
            let edges: Vec<AnyElement> = handle(
                index,
                ColumnEdge::End {
                    ruled: index < last,
                },
            )
            .into_iter()
            .chain(after.and_then(|before| handle(before, ColumnEdge::Start)))
            .collect();
            match behavior(index) {
                Some((header, act)) => ds::column_header(cell, header, act, edges, cx),
                None => cell.children(edges).into_any_element(),
            }
        }))
}

/// One cell of a read-only grid's row: [`ROW_HEIGHT`] high, its value [`ds::space::LG`] in,
/// clipped to one line, as the type table's cells are ([`ds::data_cell`]), with the rule
/// between columns on its right unless `last`. `relative` so a cursor ([`ds::cell_cursor`])
/// can ring it.
pub fn grid_cell(width: Pixels, align_right: bool, last: bool, cx: &App) -> Div {
    let cell = ds::data_cell()
        .relative()
        .w(width)
        .flex_none()
        .when(align_right, |d| d.justify_end());
    if last { cell } else { ds::cell_rule(cell, cx) }
}

/// One row of a read-only grid, as the type table's rows are: a dotted hairline below, the
/// pointer's row on the hover fill, and the cursor's row, `cursor`, on the selection's.
pub fn grid_line(cursor: bool, cx: &App) -> Div {
    let hover = ds::surface::hover(cx);
    ds::dotted(h_flex().h(px(ROW_HEIGHT)).border_b_1(), cx)
        .hover(move |style| style.bg(hover))
        .when(cursor, |row| row.bg(ds::surface::selected_document(cx)))
}

/// The leading cell of a read-only grid's row, `width` wide: the row's number, muted, set off
/// by the same rule as a column. It stands where the type table's gutter does.
pub fn grid_gutter(width: Pixels, number: impl Into<SharedString>, cx: &App) -> Div {
    ds::cell_rule(
        h_flex()
            .w(width)
            .h_full()
            .flex_none()
            .px(px(ds::space::MD))
            .child(cell_text(number, cx).meta(cx).color(Color::Muted.color(cx))),
        cx,
    )
}

/// `text` without the one stop that ends it, for a sentence that goes on after it: a message
/// quoted into "<message>. Nothing was written." ends once, whether or not it ended its own
/// sentence. An ellipsis ("...") keeps reading as one.
pub fn clause(text: &str) -> &str {
    text.strip_suffix('.').unwrap_or(text)
}

/// How a JSON value from a query result reads in a cell. Null is an em dash; lists show the
/// first items then "+N"; objects show their `@id` when they have one.
pub fn format_value(value: &Value) -> String {
    match value {
        Value::Null => "—".into(),
        Value::Bool(b) => if *b { "true" } else { "false" }.into(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let shown: Vec<String> = items.iter().take(3).map(format_value).collect();
            let mut text = shown.join(", ");
            if items.len() > 3 {
                text.push_str(&format!(" +{}", items.len() - 3));
            }
            text
        }
        Value::Object(map) => match map.get("@id") {
            Some(Value::String(id)) => id.clone(),
            _ => serde_json::to_string(value).unwrap_or_default(),
        },
    }
}

/// The icon a header cell shows for a JSON value's kind, as the type table picks a property's
/// by what it holds: text, a number, a truth value, a time (a string that starts as an ISO
/// date), a list by its first item.
pub fn value_icon(value: &Value) -> IconName {
    match value {
        Value::Number(_) => IconName::Hash,
        Value::Bool(_) => IconName::Check,
        Value::String(text) if is_iso_date(text) => IconName::Clock,
        Value::Array(items) => items.first().map_or(IconName::CaseSensitive, value_icon),
        _ => IconName::CaseSensitive,
    }
}

/// Whether `text` starts with a `YYYY-MM-DD` date.
fn is_iso_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 10
        && bytes[..10].iter().enumerate().all(|(at, byte)| match at {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

/// Whether a value is a number, for right alignment.
pub fn is_numeric(value: &Value) -> bool {
    matches!(value, Value::Number(_))
}

/// A small colored square for a node or edge type, in its graph's tint (`tints`).
pub fn type_swatch(type_name: &str, tints: &TypeTints, cx: &App) -> Div {
    type_mark(type_name, type_name, tints, cx)
}

/// A node type's tinted mark, or for a relationship a neutral arrow: a relationship is a line,
/// not a thing, so only node types carry a colour.
pub fn kind_swatch(type_name: &str, is_edge: bool, tints: &TypeTints, cx: &App) -> Div {
    if is_edge {
        ds::icon_slot(crate::ds::icon::meta(IconName::ArrowRight))
    } else {
        type_swatch(type_name, tints, cx)
    }
}

/// The type mark: the initial of `label` (a node's label, or the type's name) in white on
/// the type's tint, a 16-pixel rounded square. The tint says what kind of thing it is, the
/// letter which one. The tint is its graph's (`tints`).
pub fn type_mark(type_name: &str, label: &str, tints: &TypeTints, cx: &App) -> Div {
    let color: Hsla = tints.color(type_name);
    let initial = text::initial(label, type_name);
    div()
        .size(px(ds::size::ROW_ICON))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(ds::radii(cx).xs))
        .bg(color)
        .text_color(ds::surface::on_tint(cx))
        .text_size(px(ds::size::MARK_TEXT))
        .font_weight(ds::text::weight::HEADING)
        .line_height(px(ds::size::MARK_TEXT))
        .child(initial)
}

/// The keys bound to `action`, written as this platform writes a shortcut in text: "⌘⇧A" on
/// macOS, "Ctrl+Shift+A" elsewhere, modifiers in the order Zed's key hints draw them. For text
/// that names a shortcut, so it follows the keymap and the platform rather than a constant. The
/// binding added last wins, as in dispatch, whatever context it applies in; `None` when nothing
/// binds the action.
pub fn shortcut_text(action: &dyn gpui::Action, cx: &App) -> Option<String> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let binding = keymap.bindings_for_action(action).last()?;
    let style = ui::PlatformStyle::platform();
    Some(
        binding
            .keystrokes()
            .iter()
            .map(|stroke| keystroke_text(stroke.modifiers(), stroke.key(), style))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// One keystroke as text, its keys named as the key caps name them (`ds::key_names`): run
/// together on macOS, joined by "+" elsewhere.
fn keystroke_text(modifiers: &gpui::Modifiers, key: &str, style: ui::PlatformStyle) -> String {
    let names: Vec<String> = ds::key_names(modifiers, key, style)
        .into_iter()
        .map(|name| name.text.to_string())
        .collect();
    names.join(if style == ui::PlatformStyle::Mac {
        ""
    } else {
        "+"
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A shortcut reads as the platform writes one: symbols run together on macOS, words joined
    /// by "+" elsewhere, modifiers in the order of Zed's key hints.
    #[test]
    fn shortcuts_are_written_as_the_platform_writes_them() {
        let held = |control, alt, platform, shift| gpui::Modifiers {
            control,
            alt,
            platform,
            shift,
            function: false,
        };
        let mac = ui::PlatformStyle::Mac;
        let linux = ui::PlatformStyle::Linux;
        assert_eq!(
            keystroke_text(&held(false, false, true, true), "a", mac),
            "⌘⇧A"
        );
        assert_eq!(
            keystroke_text(&held(false, false, true, false), "enter", mac),
            "⌘↵"
        );
        assert_eq!(
            keystroke_text(&held(true, false, true, false), "]", mac),
            "⌃⌘]"
        );
        assert_eq!(
            keystroke_text(&held(false, false, false, false), "g", mac),
            "G"
        );
        assert_eq!(
            keystroke_text(&held(true, false, false, true), "a", linux),
            "Ctrl+Shift+A"
        );
        assert_eq!(
            keystroke_text(&held(true, false, false, false), "enter", linux),
            "Ctrl+Enter"
        );
        assert_eq!(
            keystroke_text(&held(false, false, false, false), "escape", linux),
            "Esc"
        );
        // Text names the keys as the key caps do: Escape is "Esc" on macOS too, and the
        // forward delete is ⌦, not backspace's ⌫.
        assert_eq!(
            keystroke_text(&held(false, false, false, false), "escape", mac),
            "Esc"
        );
        assert_eq!(
            keystroke_text(&held(false, false, true, false), "backspace", mac),
            "⌘⌫"
        );
        assert_eq!(
            keystroke_text(&held(false, false, false, false), "delete", mac),
            "⌦"
        );
        assert_eq!(
            keystroke_text(&held(false, false, false, false), "delete", linux),
            "Delete"
        );
        let windows = ui::PlatformStyle::Windows;
        assert_eq!(
            keystroke_text(&held(true, true, false, false), "backspace", windows),
            "Ctrl+Alt+Backspace"
        );
    }

    #[test]
    fn formats_values_for_cells() {
        assert_eq!(format_value(&Value::Null), "—");
        assert_eq!(
            format_value(&json!(["a", "b", "c", "d", "e"])),
            "a, b, c +2"
        );
        assert_eq!(
            format_value(&json!({"@id": "person-1", "name": "Ada"})),
            "person-1"
        );
        assert_eq!(format_value(&json!(42)), "42");
    }

    /// A header cell's icon follows what a value holds, as the type table's does by kind.
    #[test]
    fn values_pick_their_kind_icon() {
        let icon = |value: Value| value_icon(&value);
        assert!(icon(json!(3)) == IconName::Hash);
        assert!(icon(json!(true)) == IconName::Check);
        assert!(icon(json!("1985-01-11")) == IconName::Clock);
        assert!(icon(json!("2026-10-21T08:00:00Z")) == IconName::Clock);
        assert!(icon(json!("Radia Knuth")) == IconName::CaseSensitive);
        assert!(icon(json!("1985-1-11")) == IconName::CaseSensitive);
        assert!(icon(json!([1, 2])) == IconName::Hash);
        assert!(icon(json!(null)) == IconName::CaseSensitive);
    }
}
