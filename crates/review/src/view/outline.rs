//! The review's outline (spec 054): the whole branch, the types it changed, and their entities,
//! each row with the mark of its decisions and, on hover, Accept and Reject.

use graph_store::{EntityGroups, FoldedChanges};

use super::*;
use crate::decisions::{Draft, Fate, Mark};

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

/// Each type the branch changed, with all its entities' groups and its counts, in the order
/// its first entity is grouped (what the target holds before what the branch added, as spec 008
/// orders them): made off the main thread with the groups, so laying the outline out, and N's
/// walk, cost no grouping by type in a frame or a key (spec 054, Big branches).
pub(crate) fn index(folded: &FoldedChanges, groups: &EntityGroups) -> Vec<OutlineType> {
    let mut types: Vec<OutlineType> = Vec::new();
    let mut at: HashMap<(bool, &str), usize> = HashMap::new();
    for (ix, group) in groups.groups.iter().enumerate() {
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
        match group.change.and_then(|own| folded.changes[own].net()) {
            Some(NetChange::Added) => t.added += 1,
            Some(NetChange::Changed) => t.changed += 1,
            Some(NetChange::Removed) => t.removed += 1,
            None => {}
        }
    }
    types
}

/// The outline's rows: the branch, then each type of the index ([`index`]), and under a type
/// not folded its entities the search leaves (`matched`, each change's match; every entity
/// without one), which the type counts. An entity matches when its own change or a
/// relationship reviewed on it does.
pub(crate) fn rows(
    data: &ReviewData,
    matched: Option<&[bool]>,
    collapsed: &HashSet<(bool, String)>,
) -> (Vec<Row>, Vec<OutlineType>) {
    let types: Vec<OutlineType> = match matched {
        None => data.outline.to_vec(),
        Some(matched) => {
            let matches = |change: usize| matched.get(change).copied().unwrap_or(false);
            data.outline
                .iter()
                .filter_map(|t| {
                    let mut kept = OutlineType {
                        groups: Vec::new(),
                        added: 0,
                        changed: 0,
                        removed: 0,
                        ..t.clone_empty()
                    };
                    for &ix in &t.groups {
                        let group = &data.groups.groups[ix];
                        if !group.changes().any(matches) {
                            continue;
                        }
                        kept.groups.push(ix);
                        match group.change.and_then(|own| data.folded.changes[own].net()) {
                            Some(NetChange::Added) => kept.added += 1,
                            Some(NetChange::Changed) => kept.changed += 1,
                            Some(NetChange::Removed) => kept.removed += 1,
                            None => {}
                        }
                    }
                    (!kept.groups.is_empty()).then_some(kept)
                })
                .collect()
        }
    };
    let mut rows = vec![Row::Branch];
    for (ix, t) in types.iter().enumerate() {
        rows.push(Row::Type(ix));
        if !collapsed.contains(&(t.is_edge, t.type_name.clone())) {
            rows.extend(t.groups.iter().map(|&group| Row::Entity(group)));
        }
    }
    (rows, types)
}

impl OutlineType {
    /// The type with no groups and no counts.
    fn clone_empty(&self) -> OutlineType {
        OutlineType {
            is_edge: self.is_edge,
            type_name: self.type_name.clone(),
            groups: Vec::new(),
            added: 0,
            changed: 0,
            removed: 0,
        }
    }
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

/// What the draft comes to, worked out once each time the draft, the conflicts, the changes or
/// the outline's types change, never in a frame: a frame reads it, so its work is what is on
/// screen however big the branch (spec 054, Big branches).
#[derive(Debug, Clone, Default)]
pub(crate) struct Digest {
    /// Each leaf's fate.
    pub fates: Vec<Fate>,
    /// Each leaf that cannot land, a conflict's or one that needs one ([`Draft::blocked`]).
    pub blocked: Vec<bool>,
    /// What the footer's action does.
    pub plan: Option<crate::decisions::Finish>,
    /// Leaves accepted, and rejected.
    pub accepted: usize,
    pub rejected: usize,
    /// The whole branch's mark, and whether any of it can be accepted.
    pub branch: (Mark, bool),
    /// Each outline type's mark, whether any of it can be accepted, and its leaves, worked out
    /// when its row is first drawn and kept until the draft or the outline changes: a frame
    /// draws a few type rows, and N or a fold lays the outline out again without walking every
    /// leaf.
    pub types: std::cell::RefCell<HashMap<usize, (Mark, bool, usize)>>,
}

impl ReviewView {
    /// Works the draft out again ([`Digest`]), for the frames that follow.
    pub(super) fn refresh_digest(&mut self) {
        #[cfg(test)]
        {
            self.digests_made += 1;
        }
        let Some(data) = &self.data else {
            self.digest = Digest::default();
            return;
        };
        let leaves = &data.leaves;
        let fates = self.draft.fates(leaves, &self.conflicted);
        let blocked = Draft::blocked(leaves, &self.conflicted);
        let (mut accepted, mut rejected) = (0, 0);
        for leaf in 0..leaves.len() {
            match self.draft.of(leaves, leaf) {
                Some(Verdict::Accept) => accepted += 1,
                Some(Verdict::Reject) => rejected += 1,
                None => {}
            }
        }
        let all = leaves.all();
        let branch = (
            Draft::mark(&fates, &all),
            Draft::can(&blocked, &all, Verdict::Accept),
        );
        let types = Default::default();
        let plan = Some(crate::decisions::Finish::of(leaves, &fates));
        self.digest = Digest {
            fates,
            blocked,
            plan,
            accepted,
            rejected,
            branch,
            types,
        };
    }

    /// The mark of `leaves` under the draft.
    #[cfg(test)]
    pub(super) fn mark_of_leaves(&self, leaves: &[usize]) -> Mark {
        match &self.data {
            Some(_) => Draft::mark(&self.digest.fates, leaves),
            None => Mark::None,
        }
    }

    /// A level's mark, whether any of it can be accepted, and whether it has leaves: the
    /// branch's and a type's from the digest, an entity's from its own leaves.
    fn level_state(&self, level: Level) -> (Mark, bool, bool) {
        match level {
            Level::Branch => {
                let (mark, can) = self.digest.branch;
                (mark, can, !self.digest.fates.is_empty())
            }
            Level::Type(at) => {
                let held = self.digest.types.borrow().get(&at).copied();
                let (mark, can, count) = held.unwrap_or_else(|| {
                    let own = self.level_leaves(level);
                    let state = (
                        Draft::mark(&self.digest.fates, &own),
                        Draft::can(&self.digest.blocked, &own, Verdict::Accept),
                        own.len(),
                    );
                    self.digest.types.borrow_mut().insert(at, state);
                    state
                });
                (mark, can, count > 0)
            }
            Level::Entity(group) => {
                let leaves = self
                    .data
                    .as_ref()
                    .map(|data| data.leaves.of_group(group))
                    .unwrap_or_default();
                (
                    Draft::mark(&self.digest.fates, leaves),
                    Draft::can(&self.digest.blocked, leaves, Verdict::Accept),
                    !leaves.is_empty(),
                )
            }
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
        let (mark, can_accept, any) = self.level_state(level);
        if !any {
            return None;
        }
        let focus = self.focus_handle.clone();
        let (accept_action, reject_action): (Box<dyn gpui::Action>, Box<dyn gpui::Action>) =
            match level {
                Level::Branch => (Box::new(AcceptBranch), Box::new(RejectBranch)),
                Level::Type(_) => (Box::new(AcceptType), Box::new(RejectType)),
                Level::Entity(_) => (Box::new(Accept), Box::new(Reject)),
            };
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
        let (mark, _, _) = self.level_state(level);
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
