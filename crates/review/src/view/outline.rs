//! The review's outline (spec 054): the whole branch, the types it changed, and their entities,
//! each row with the mark of its decisions and, on hover, Accept and Reject.

use super::*;
use crate::decisions::{Draft, Mark};

/// One row of the outline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Row {
    Branch,
    /// A type, by its index in the outline's types.
    Type(usize),
    /// An entity, by its group.
    Entity(usize),
}

/// What a decision is made on: the whole branch, a type of the outline, or one entity's group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    Branch,
    Type(usize),
    Entity(usize),
}

/// A type the branch changed, with its entities as the search leaves them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OutlineType {
    pub is_edge: bool,
    pub type_name: String,
    pub groups: Vec<usize>,
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
}

/// The outline's rows: the branch, then each type in the order its first entity is grouped
/// (what the target holds before what the branch added, as spec 008 orders them), and under a
/// type not folded its entities the search leaves (`matched`, each change's match; every entity
/// without one). An entity matches when its own change or a relationship reviewed on it does.
pub(crate) fn rows(
    data: &ReviewData,
    matched: Option<&[bool]>,
    collapsed: &HashSet<(bool, String)>,
) -> (Vec<Row>, Vec<OutlineType>) {
    let matches =
        |change: usize| matched.is_none_or(|matched| matched.get(change).copied().unwrap_or(false));
    let mut types: Vec<OutlineType> = Vec::new();
    let mut at: HashMap<(bool, &str), usize> = HashMap::new();
    for (ix, group) in data.groups.groups.iter().enumerate() {
        if !group.changes().any(matches) {
            continue;
        }
        let slot = *at
            .entry((group.is_edge, group.type_name.as_str()))
            .or_insert_with(|| {
                types.push(OutlineType {
                    is_edge: group.is_edge,
                    type_name: group.type_name.clone(),
                    groups: Vec::new(),
                    added: 0,
                    changed: 0,
                    removed: 0,
                });
                types.len() - 1
            });
        let t = &mut types[slot];
        t.groups.push(ix);
        match group.change.and_then(|own| data.folded.changes[own].net()) {
            Some(NetChange::Added) => t.added += 1,
            Some(NetChange::Changed) => t.changed += 1,
            Some(NetChange::Removed) => t.removed += 1,
            None => {}
        }
    }
    let mut rows = vec![Row::Branch];
    for (ix, t) in types.iter().enumerate() {
        rows.push(Row::Type(ix));
        if !collapsed.contains(&(t.is_edge, t.type_name.clone())) {
            rows.extend(t.groups.iter().map(|&group| Row::Entity(group)));
        }
    }
    (rows, types)
}

/// A decision's mark: its symbol in its colour in a slot as wide on every row, its word in the
/// tooltip, so it never rests on colour alone.
pub(crate) fn mark_element(id: impl Into<ElementId>, mark: Mark, cx: &App) -> AnyElement {
    let (symbol, word): (Option<AnyElement>, &str) = match mark {
        Mark::None => (None, ""),
        Mark::Accepted => (
            Some(
                studio_ui::ds::icon::meta(IconName::Check)
                    .color(Color::Created)
                    .into_any_element(),
            ),
            "Looked at: it lands",
        ),
        Mark::Rejected => (
            Some(
                studio_ui::ds::icon::meta(IconName::Close)
                    .color(Color::Deleted)
                    .into_any_element(),
            ),
            "Undone on the branch before the merge",
        ),
        Mark::Partly => (
            Some(
                studio_ui::ds::icon::meta(IconName::Dash)
                    .color(Color::Muted)
                    .into_any_element(),
            ),
            "Partly decided",
        ),
        Mark::Open => (
            Some(
                div()
                    .size(px(studio_ui::ds::size::DOT))
                    .rounded_full()
                    .border_1()
                    .border_color(Color::Muted.color(cx))
                    .into_any_element(),
            ),
            "Not looked at: it lands with the merge",
        ),
        Mark::Conflict => (
            Some(
                studio_ui::ds::icon::meta(IconName::GitMergeConflict)
                    .color(Color::Conflict)
                    .into_any_element(),
            ),
            "A conflict: the target keeps its version unless you reject this",
        ),
    };
    h_flex()
        .id(id)
        .w(px(studio_ui::ds::size::ROW_ICON))
        .flex_none()
        .justify_center()
        .children(symbol)
        .when(!word.is_empty(), |slot| {
            slot.tip(studio_ui::ds::tooltip(word))
        })
        .into_any_element()
}

impl ReviewView {
    /// The mark of `leaves` under the draft.
    pub(super) fn mark_of_leaves(&self, leaves: &[usize]) -> Mark {
        match &self.data {
            Some(_) => Draft::mark(&self.fates, leaves),
            None => Mark::None,
        }
    }

    /// Accept and Reject for a level, shown on the row's hover and while it is selected; each
    /// says its key, and a decision that cannot be made says why.
    pub(super) fn decision_buttons(
        &self,
        id: &'static str,
        at: usize,
        level: Level,
        hover: SharedString,
        show: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.decides() {
            return None;
        }
        let data = self.data.as_ref()?;
        let leaves = self.level_leaves(level);
        if leaves.is_empty() {
            return None;
        }
        let mark = Draft::mark(&self.fates, &leaves);
        let focus = self.focus_handle.clone();
        let (accept_action, reject_action): (Box<dyn gpui::Action>, Box<dyn gpui::Action>) =
            match level {
                Level::Branch => (Box::new(AcceptBranch), Box::new(RejectBranch)),
                Level::Type(_) => (Box::new(AcceptType), Box::new(RejectType)),
                Level::Entity(_) => (Box::new(Accept), Box::new(Reject)),
            };
        let can_accept = Draft::can(&data.leaves, &self.conflicted, &leaves, Verdict::Accept);
        let button = |verdict: Verdict, cx: &mut Context<Self>| {
            let (icon, on, title, action) = match verdict {
                Verdict::Accept => (
                    IconName::Check,
                    mark == Mark::Accepted,
                    "Looked at: it lands with the merge, as anything not rejected does",
                    accept_action.boxed_clone(),
                ),
                Verdict::Reject => (
                    IconName::Close,
                    mark == Mark::Rejected,
                    "Reject: it is undone on the branch before the merge",
                    reject_action.boxed_clone(),
                ),
            };
            let blocked = (verdict == Verdict::Accept && !can_accept).then_some(CONFLICT_ACCEPT);
            let focus = focus.clone();
            let button = studio_ui::ds::row_icon_button(
                SharedString::from(format!("{id}-{at}-{verdict:?}")),
                icon,
            )
            .style(ButtonStyle::Subtle)
            .toggle_state(on)
            .disabled(blocked.is_some())
            .tip_fn(move |_, cx| match blocked {
                Some(reason) => studio_ui::ds::tooltip_view(reason, cx),
                None => {
                    studio_ui::ds::tooltip_for_action_in_view(title, action.as_ref(), &focus, cx)
                }
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                // Decided, not folded: the row's own click does not follow.
                cx.stop_propagation();
                this.decide_level(level, verdict, cx)
            }));
            if show {
                button
            } else {
                button.visible_on_hover(hover.clone())
            }
        };
        Some(
            h_flex()
                .flex_none()
                .gap(px(space::WITHIN))
                .child(button(Verdict::Accept, cx))
                .child(button(Verdict::Reject, cx))
                .into_any_element(),
        )
    }

    /// One outline row, made only while it is on screen.
    pub(super) fn render_outline_row(&mut self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let (Some(data), Some(&kind)) = (&self.data, self.rows.get(row)) else {
            return div().into_any_element();
        };
        let selected_group = self.selected_group_ix();
        let hover = SharedString::from(format!("outline-row-{row}"));
        let (level, selected) = match kind {
            Row::Branch => (Level::Branch, false),
            Row::Type(at) => (Level::Type(at), false),
            Row::Entity(group) => (Level::Entity(group), selected_group == Some(group)),
        };
        let leaves = self.level_leaves(level);
        let mark = self.mark_of_leaves(&leaves);
        let tints = self.session.read(cx).type_tints();
        let (lead, label, detail): (AnyElement, AnyElement, Option<AnyElement>) = match kind {
            Row::Branch => (
                studio_ui::ds::icon::meta(IconName::GitBranch).into_any_element(),
                studio_ui::ds::text::body("Whole branch")
                    .weight(studio_ui::ds::text::weight::HEADING)
                    .into_any_element(),
                Some(studio_ui::ds::text::meta(group_digits(data.leaves.len())).into_any_element()),
            ),
            Row::Type(at) => {
                let t = &self.types[at];
                (
                    studio_ui::kind_swatch(&t.type_name, t.is_edge, tints, cx).into_any_element(),
                    studio_ui::ds::text::body(t.type_name.clone())
                        .weight(studio_ui::ds::text::weight::HEADING)
                        .single_line()
                        .truncate()
                        .into_any_element(),
                    Some(
                        studio_ui::change_counts(t.added, t.changed, t.removed).into_any_element(),
                    ),
                )
            }
            Row::Entity(group) => {
                let (kind, name, _) = self.group_identity(data, group);
                // A conflict shows in the row's mark, at its end.
                let lead =
                    change_cards::kind_mark(("outline-kind", group), kind).into_any_element();
                (
                    lead,
                    studio_ui::ds::text::body(name)
                        .when(kind == ChangeKind::Removed, |name| name.strikethrough())
                        .single_line()
                        .truncate()
                        .into_any_element(),
                    None,
                )
            }
        };
        let buttons = self.decision_buttons("decide", row, level, hover.clone(), selected, cx);
        let hover_fill = studio_ui::ds::surface::hover(cx);
        let indent = matches!(kind, Row::Entity(_));
        let toggle_key = match kind {
            Row::Type(at) => Some((self.types[at].is_edge, self.types[at].type_name.clone())),
            _ => None,
        };
        let folded = toggle_key
            .as_ref()
            .is_some_and(|key| self.collapsed_types.contains(key));
        div()
            .w_full()
            .px(px(space::SM))
            .child(
                h_flex()
                    .id(("outline", row))
                    .group(hover)
                    .h(px(studio_ui::ds::size::ROW))
                    .px(px(space::SM))
                    .when(indent, |row| row.pl(px(space::XXL)))
                    .gap(px(space::SM))
                    .items_center()
                    .rounded(px(radii(cx).sm))
                    .cursor_pointer()
                    .when(selected, |row| {
                        row.bg(studio_ui::ds::surface::selected_document(cx))
                    })
                    .when(!selected, |row| {
                        row.hover(move |style| style.bg(hover_fill))
                    })
                    .child(
                        h_flex()
                            .w(px(studio_ui::ds::size::ROW_ICON))
                            .flex_none()
                            .justify_center()
                            .child(lead),
                    )
                    .child(div().flex_1().min_w_0().child(label))
                    .children(detail)
                    .when(toggle_key.is_some(), |row| {
                        row.child(
                            studio_ui::ds::icon::meta(if folded {
                                IconName::ChevronRight
                            } else {
                                IconName::ChevronDown
                            })
                            .color(Color::Muted),
                        )
                    })
                    .children(buttons)
                    .child(mark_element(("outline-mark", row), mark, cx))
                    .on_click(cx.listener(move |this, _, _, cx| match kind {
                        Row::Entity(group) => this.select_group(group, cx),
                        Row::Type(_) => {
                            if let Some(key) = toggle_key.clone() {
                                this.toggle_type(key, cx)
                            }
                        }
                        Row::Branch => {}
                    })),
            )
            .into_any_element()
    }
}

/// Why a conflict is not accepted (spec 054, step 2).
pub(crate) const CONFLICT_ACCEPT: &str = "Keeping this branch's version of a conflict needs it \
     written to the target before the merge, which Studio does not do yet. Reject keeps the \
     target's, or edit the branch.";
