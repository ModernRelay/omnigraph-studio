//! What the inspector shows while several rows of a table are picked: how many, of which type,
//! and by name, so the pick can be checked before a bulk change is made (spec 020).

use gpui::{Context, IntoElement, Render, SharedString, Window};
use studio_ui::ds::{self, space};
use ui::prelude::*;

/// The names listed before "and N more": enough to recognise a pick, few enough to read.
pub(crate) const LISTED: usize = 10;

/// The rows picked, as the table last told this view of them.
pub(crate) struct SelectionSummary {
    type_name: SharedString,
    /// How many rows are picked.
    count: usize,
    /// The first [`LISTED`] picked rows' names, in the order picked: a row's label, else its id.
    names: Vec<SharedString>,
    /// The bar above the rows can change the picked rows: it does not on an edge table, at a
    /// commit, or for a credential that may not write.
    pub(crate) can_change: bool,
}

impl SelectionSummary {
    pub(crate) fn new(
        type_name: impl Into<SharedString>,
        count: usize,
        names: Vec<SharedString>,
        can_change: bool,
    ) -> Self {
        Self {
            type_name: type_name.into(),
            count,
            names,
            can_change,
        }
    }

    /// Tells the view of the rows now picked; it draws again only when they are others.
    pub(crate) fn set(
        &mut self,
        count: usize,
        names: Vec<SharedString>,
        can_change: bool,
        cx: &mut Context<Self>,
    ) {
        if self.count != count || self.names != names || self.can_change != can_change {
            self.count = count;
            self.names = names;
            self.can_change = can_change;
            cx.notify();
        }
    }
}

impl Render for SelectionSummary {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let hidden = self.count.saturating_sub(self.names.len());
        v_flex()
            .id("selection-summary")
            .px(px(space::LG))
            .py(px(space::MD))
            .gap(px(space::SM))
            .child(ds::text::title(studio_ui::plural(
                self.count, "row", "rows",
            )))
            .child(ds::text::muted(format!("{} selected", self.type_name)))
            .child(
                v_flex()
                    .gap(px(space::XS))
                    .children(self.names.iter().enumerate().map(|(ix, name)| {
                        div()
                            .id(("picked-name", ix))
                            .truncate()
                            .child(ds::text::body(name.clone()))
                    }))
                    .when(hidden > 0, |list| {
                        list.child(ds::text::muted(format!(
                            "and {} more",
                            studio_ui::group_digits(hidden)
                        )))
                    }),
            )
            .child(ds::text::meta(if self.can_change {
                "The bar above the rows sets a property or deletes them. Esc clears the pick."
            } else {
                "Esc clears the pick."
            }))
    }
}
