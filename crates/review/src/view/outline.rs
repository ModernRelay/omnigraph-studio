//! The review's outline (spec 054): the types the branch changed and their entities. A row shows
//! only what is an exception, since an untouched change is merged: a change nobody has looked at
//! reads in the unread weight, a rejected one struck through with a red cross, a conflict with
//! its mark. Reject shows only on the row hovered or selected; everything else a row can do is
//! in its context menu and on the keys.

use gpui::Role;
use graph_store::{EntityGroups, FoldedChanges};
use studio_ui::ds::menu::{ContextMenu, ContextMenuEntry};
use ui::right_click_menu;

use super::*;
use crate::decisions::{Draft, Fate, Mark, Share};

/// One row of the outline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Row {
    /// A type, by its index in the outline's types.
    Type(usize),
    /// An entity, by its group, under the type `of` (its index in the outline's types).
    Entity { group: usize, of: usize },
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

    /// Its entities neither added nor removed: changed, or there for their relationships.
    fn others(&self) -> usize {
        self.groups.len().saturating_sub(self.added + self.removed)
    }

    /// Whether its entities are of more than one kind (added, removed, the rest). Only then do
    /// its rows carry a kind's glyph: one kind is said once, by the type's count.
    pub(crate) fn mixed(&self) -> bool {
        [self.added, self.removed, self.others()]
            .iter()
            .filter(|&&n| n > 0)
            .count()
            > 1
    }

    /// What its count says: "4" when every entity is changed, "+4" or "−4" when every one is
    /// added or removed, and the total with its additions and removals when mixed, "4 · +1 −1".
    pub(crate) fn count_text(&self) -> String {
        let total = group_digits(self.groups.len());
        if !self.mixed() {
            return match (self.added, self.removed) {
                (0, 0) => total,
                (_, 0) => format!("+{total}"),
                _ => format!("−{total}"),
            };
        }
        let mut text = format!("{total} ·");
        if self.added > 0 {
            text.push_str(&format!(" +{}", group_digits(self.added)));
        }
        if self.removed > 0 {
            text.push_str(&format!(" −{}", group_digits(self.removed)));
        }
        text
    }

    /// Its count in words, for a screen reader: "4 entities, 1 new, 1 removed".
    pub(crate) fn count_words(&self) -> String {
        let one = if self.is_edge {
            "relationship"
        } else {
            "entity"
        };
        let many = if self.is_edge {
            "relationships"
        } else {
            "entities"
        };
        let mut words = studio_ui::plural(self.groups.len(), one, many);
        match (self.mixed(), self.added, self.removed) {
            (false, 0, 0) => words.push_str(", changed"),
            (false, _, 0) => words.push_str(", all new"),
            (false, _, _) => words.push_str(", all removed"),
            (true, added, removed) => {
                if added > 0 {
                    words.push_str(&format!(", {} new", group_digits(added)));
                }
                if removed > 0 {
                    words.push_str(&format!(", {} removed", group_digits(removed)));
                }
            }
        }
        words
    }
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

/// The outline's rows: each type of the index ([`index`]), and under a type not folded its
/// entities the search leaves (`matched`, each change's match; every entity without one), which
/// the type counts. An entity matches when its own change or a relationship reviewed on it does.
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
                    let mut kept = t.clone_empty();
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
    let mut rows = Vec::new();
    for (of, t) in types.iter().enumerate() {
        rows.push(Row::Type(of));
        if !collapsed.contains(&(t.is_edge, t.type_name.clone())) {
            rows.extend(t.groups.iter().map(|&group| Row::Entity { group, of }));
        }
    }
    (rows, types)
}

/// What a row's marks say, in words: its accessible description, and the tooltips' words. A
/// row draws an exception by weight, colour, strike-through and marks; a screen reader hears it
/// here (spec 054, Outline). `kind` is the entity's kind, said whether the row shows its glyph or
/// its type's count says it.
pub(crate) fn mark_words(kind: Option<ChangeKind>, mark: Mark, target: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    match kind {
        Some(ChangeKind::Added) => words.push("New on this branch".into()),
        Some(ChangeKind::Removed) => words.push("Removed on this branch".into()),
        Some(ChangeKind::Changed) => words.push("Changed on this branch".into()),
        Some(ChangeKind::Unchanged) => words.push("Its relationships changed".into()),
        None => {}
    }
    if mark.conflict {
        words.push(conflict_words(target));
    }
    match (mark.undone, mark.chosen) {
        (Share::All, true) => words.push(REJECTED.into()),
        (Share::All, false) => words.push(FOLLOWS.into()),
        (Share::Some, _) => words.push(PARTLY.into()),
        (Share::None, _) => {}
    }
    if mark.unseen {
        words.push("Not looked at".into());
    }
    words.join(". ")
}

const REJECTED: &str = "Rejected: undone on the branch before the merge";
const FOLLOWS: &str = "Undone with a change it needs";
const PARTLY: &str = "Partly rejected: some of its changes are undone before the merge";

fn conflict_words(target: &str) -> String {
    format!("Conflicts with {target}: {target} keeps its version")
}

/// What the draft comes to, worked out once each time the draft, the conflicts, the changes or
/// the outline's types change, never in a frame: a frame reads it, so its work is what is on
/// screen however big the branch (spec 054, Big branches). Looking at a change updates it in
/// place, for the leaves looked at ([`Digest::relook`]).
#[derive(Debug, Clone, Default)]
pub(crate) struct Digest {
    /// Each leaf's fate.
    pub fates: Vec<Fate>,
    /// What the footer's action does.
    pub plan: Option<crate::decisions::Finish>,
    /// Leaves looked at (opened, marked or rejected), and rejected.
    pub looked: usize,
    pub rejected: usize,
    /// The whole branch's mark.
    pub branch: Mark,
    /// Each outline type's mark, worked out when its row is first drawn folded and kept until
    /// a rejection or the outline changes: looking changes no type's mark, since a type row
    /// shows only what it hides of conflicts and rejections.
    pub types: std::cell::RefCell<HashMap<usize, Mark>>,
}

impl Digest {
    /// `leaf` was looked at, or no longer is: its fate, the plan's unseen count and the count
    /// looked at follow, without the draft worked out again.
    fn relook(&mut self, leaf: usize, looked: bool) {
        self.looked = if looked {
            self.looked + 1
        } else {
            self.looked.saturating_sub(1)
        };
        if let Some(Fate::Lands { seen }) = self.fates.get_mut(leaf) {
            *seen = looked;
            if let Some(crate::decisions::Finish::Merge(plan)) = &mut self.plan {
                plan.unseen = if looked {
                    plan.unseen.saturating_sub(1)
                } else {
                    plan.unseen + 1
                };
            }
        }
    }
}

/// What a row's reject control is (spec 054, Outline): its icon, its words, whether it stays
/// when the row is neither hovered nor selected, and whether it acts. A row not rejected shows
/// Reject only while hovered or selected; a rejected row keeps a red cross that takes the
/// rejection back; a partly rejected one a red dash that rejects the rest; a row undone only
/// for a change it needs keeps a cross that does nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Control {
    pub icon: IconName,
    pub words: &'static str,
    pub persistent: bool,
    pub acts: bool,
}

impl Control {
    pub(crate) fn of(mark: Mark, decides: bool) -> Control {
        let (icon, words, persistent) = match (mark.undone, mark.chosen) {
            (Share::All, true) => (IconName::Close, "Take the rejection back", true),
            (Share::All, false) => (IconName::Close, FOLLOWS, true),
            (Share::Some, _) => (IconName::Dash, "Partly rejected: reject the rest", true),
            (Share::None, _) => (
                IconName::Close,
                "Reject: undo it on the branch before the merge",
                false,
            ),
        };
        Control {
            icon,
            words,
            persistent,
            acts: decides && !(mark.undone == Share::All && !mark.chosen),
        }
    }
}

/// What a row's kind glyph is: the entity's kind, added or removed, under a type whose entities
/// are of more than one kind ([`OutlineType::mixed`]); none else, the changed being the default.
pub(crate) fn glyph_of(t: &OutlineType, kind: ChangeKind) -> Option<ChangeKind> {
    (t.mixed() && matches!(kind, ChangeKind::Added | ChangeKind::Removed)).then_some(kind)
}

/// What a menu entry does: the outline's rows' menus and the header's … menu are lists of
/// these, so each is data a test reads and runs as the menu would.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    Reject(Level),
    Look(Level, bool),
    Fold((bool, String)),
}

/// One entry of a menu: its label, its key's action, whether it acts now, and what it does.
#[derive(Debug)]
pub(crate) struct Entry {
    pub label: String,
    pub key: Option<Box<dyn gpui::Action>>,
    pub enabled: bool,
    pub command: Command,
}

impl ReviewView {
    /// Runs a menu entry's command.
    pub(crate) fn run(&mut self, command: Command, cx: &mut Context<Self>) {
        match command {
            Command::Reject(level) => self.reject_level(level, cx),
            Command::Look(level, seen) => self.look_level(level, seen, cx),
            Command::Fold(key) => self.toggle_type(key, cx),
        }
    }

    /// An entity row's menu: Reject or take it back (X), and Mark as not looked at (U), or as
    /// looked at.
    pub(crate) fn entity_menu(&self, group: usize) -> Vec<Entry> {
        let level = Level::Entity(group);
        let mark = self.level_mark(level);
        let looked = self.looked_count(level) > 0;
        vec![
            Entry {
                label: if mark.undone == Share::All && mark.chosen {
                    "Take the rejection back".into()
                } else {
                    "Reject".into()
                },
                key: Some(Box::new(Reject)),
                enabled: Control::of(mark, self.decides()).acts,
                command: Command::Reject(level),
            },
            if looked {
                Entry {
                    label: "Mark as not looked at".into(),
                    key: Some(Box::new(MarkNotLookedAt)),
                    enabled: true,
                    command: Command::Look(level, false),
                }
            } else {
                Entry {
                    label: "Mark as looked at".into(),
                    key: None,
                    enabled: true,
                    command: Command::Look(level, true),
                }
            },
        ]
    }

    /// A type row's menu: reject every one of it or take that back (⇧X), mark every one looked
    /// at (⇧A), and fold or unfold it.
    pub(crate) fn type_menu(&self, at: usize) -> Vec<Entry> {
        let Some(t) = self.types.get(at) else {
            return Vec::new();
        };
        let level = Level::Type(at);
        let mark = self.level_mark(level);
        let key = (t.is_edge, t.type_name.clone());
        let folded = self.collapsed_types.contains(&key);
        let total = self.level_leaves(level).len();
        let looked = self.looked_count(level);
        vec![
            Entry {
                label: if mark.undone == Share::All && mark.chosen {
                    format!("Take back the rejection of every {}", t.type_name)
                } else {
                    format!("Reject every {}", t.type_name)
                },
                key: Some(Box::new(RejectType)),
                enabled: self.decides(),
                command: Command::Reject(level),
            },
            Entry {
                label: format!("Mark every {} looked at", t.type_name),
                key: Some(Box::new(MarkTypeLookedAt)),
                enabled: looked < total,
                command: Command::Look(level, true),
            },
            Entry {
                label: if folded {
                    "Unfold".into()
                } else {
                    "Fold".into()
                },
                key: None,
                enabled: true,
                command: Command::Fold(key),
            },
        ]
    }

    /// The header's … menu: what is done to every change at once (spec 054). The outline has no
    /// row for the whole branch.
    pub(crate) fn branch_menu(&self) -> Vec<Entry> {
        let mark = self.digest.branch;
        let total = self.data.as_ref().map_or(0, |data| data.leaves.len());
        vec![
            Entry {
                label: if mark.undone == Share::All && mark.chosen {
                    "Take back every rejection".into()
                } else {
                    "Reject all".into()
                },
                key: Some(Box::new(RejectBranch)),
                enabled: self.decides(),
                command: Command::Reject(Level::Branch),
            },
            Entry {
                label: "Mark all looked at".into(),
                key: Some(Box::new(MarkBranchLookedAt)),
                enabled: self.digest.looked < total,
                command: Command::Look(Level::Branch, true),
            },
        ]
    }

    /// A menu of `entries`, each running its command on this review, its key shown as the
    /// review's focus binds it.
    pub(crate) fn menu_of(
        &self,
        entries: Vec<Entry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ContextMenu> {
        let view = cx.entity().downgrade();
        let focus = self.focus_handle.clone();
        ContextMenu::build(window, cx, move |mut menu, _, _| {
            menu = menu.context(focus);
            for entry in entries {
                let view = view.clone();
                let command = entry.command.clone();
                let mut item = ContextMenuEntry::new(entry.label)
                    .disabled(!entry.enabled)
                    .handler(move |_, cx| {
                        view.update(cx, |view, cx| view.run(command.clone(), cx))
                            .ok();
                    });
                if let Some(key) = entry.key {
                    item = item.action(key);
                }
                menu = menu.item(item);
            }
            menu
        })
    }

    /// How many of a level's leaves were looked at.
    fn looked_count(&self, level: Level) -> usize {
        let Some(data) = &self.data else { return 0 };
        self.level_leaves(level)
            .iter()
            .filter(|&&leaf| self.draft.looked_at(&data.leaves, leaf))
            .count()
    }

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
        let (fates, looked, rejected) = self.draft.tally(leaves, &self.conflicted);
        let branch = Draft::mark(&fates, &leaves.all());
        let plan = Some(crate::decisions::Finish::of(leaves, &fates));
        self.digest = Digest {
            fates,
            plan,
            looked,
            rejected,
            branch,
            types: Default::default(),
        };
    }

    /// Marks `leaves` looked at, or not, and the digest with them: nothing is written and
    /// nothing else changes, so a summary open stays.
    pub(super) fn look(&mut self, leaves: &[usize], seen: bool, cx: &mut Context<Self>) {
        if self.note_looked(leaves, seen) {
            cx.notify();
        }
    }

    /// [`Self::look`] without drawing again, for a layout that draws anyway; whether anything
    /// moved. Called on every change shown, it works only on the leaves whose state moves, and
    /// the digest follows them in place ([`Digest::relook`]).
    pub(super) fn note_looked(&mut self, leaves: &[usize], seen: bool) -> bool {
        let Some(data) = &self.data else { return false };
        let mut moved = false;
        for &leaf in leaves {
            let (now, looked) = self.draft.look_one(&data.leaves, leaf, seen);
            moved |= now;
            if let Some(looked) = looked {
                self.digest.relook(leaf, looked);
            }
        }
        moved
    }

    /// Marks a level looked at, or not.
    pub(super) fn look_level(&mut self, level: Level, seen: bool, cx: &mut Context<Self>) {
        let leaves = self.level_leaves(level);
        self.look(&leaves, seen, cx);
    }

    /// The mark of `leaves` under the draft.
    #[cfg(test)]
    pub(super) fn mark_of_leaves(&self, leaves: &[usize]) -> Mark {
        match &self.data {
            Some(_) => Draft::mark(&self.digest.fates, leaves),
            None => Mark::default(),
        }
    }

    /// A level's mark: the branch's and a type's from the digest, an entity's from its own
    /// leaves.
    pub(super) fn level_mark(&self, level: Level) -> Mark {
        match level {
            Level::Branch => self.digest.branch,
            Level::Type(at) => {
                if let Some(mark) = self.digest.types.borrow().get(&at) {
                    return *mark;
                }
                let mark = Draft::mark(&self.digest.fates, &self.level_leaves(level));
                self.digest.types.borrow_mut().insert(at, mark);
                mark
            }
            Level::Entity(group) => self
                .data
                .as_ref()
                .map(|data| Draft::mark(&self.digest.fates, data.leaves.of_group(group)))
                .unwrap_or_default(),
        }
    }

    /// The persistent marks of what a row stands for: a conflict, and a rejection when it is
    /// not the row's own control (a folded type's), each with its words in its tooltip.
    fn conflict_mark(&self, id: impl Into<ElementId>) -> AnyElement {
        h_flex()
            .id(id)
            .w(px(studio_ui::ds::size::ROW_ICON))
            .flex_none()
            .justify_center()
            .child(studio_ui::ds::icon::meta(IconName::Warning).color(Color::Conflict))
            .tip(studio_ui::ds::tooltip(conflict_words(&self.target)))
            .into_any_element()
    }

    /// The reject control at a row's end (spec 054): on a row not rejected, Reject, shown only
    /// while the row is hovered or selected (`show`); on a rejected row, a red cross that stays,
    /// whose click takes the rejection back; on a partly rejected one, a red dash that rejects
    /// the rest. Undone only for a change it needs, the cross is a mark, not a control. Its key
    /// is X's (`Reject`).
    pub(super) fn reject_control(
        &self,
        id: SharedString,
        leaves: Vec<usize>,
        mark: Mark,
        hover: SharedString,
        show: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let slot = || {
            h_flex()
                .w(px(studio_ui::ds::size::ROW_ICON))
                .flex_none()
                .justify_center()
        };
        let Control {
            icon,
            words,
            persistent,
            acts,
        } = Control::of(mark, self.decides());
        if !acts || leaves.is_empty() {
            if !persistent {
                return slot().into_any_element();
            }
            return slot()
                .id(id)
                .child(studio_ui::ds::icon::meta(icon).color(Color::Deleted))
                .tip(studio_ui::ds::tooltip(match mark.chosen {
                    true => REJECTED,
                    false => FOLLOWS,
                }))
                .into_any_element();
        }
        let focus = self.focus_handle.clone();
        let button = studio_ui::ds::row_icon_button(id, icon)
            .style(ButtonStyle::Subtle)
            .aria_label(words)
            .when(persistent, |button| button.icon_color(Color::Deleted))
            .tip_fn(move |_, cx| {
                studio_ui::ds::tooltip_for_action_in_view(words, &Reject, &focus, cx)
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                // Decided, not opened: the row's own click does not follow.
                cx.stop_propagation();
                this.reject(&leaves, cx)
            }));
        let button = if show || persistent {
            button
        } else {
            button.visible_on_hover(hover)
        };
        slot().child(button).into_any_element()
    }

    /// One outline row, made only while it is on screen, with its context menu.
    pub(super) fn render_outline_row(&mut self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(&kind) = self.rows.get(row) else {
            return div().into_any_element();
        };
        match kind {
            Row::Type(at) => self.render_type_row(row, at, cx),
            Row::Entity { group, of } => self.render_entity_row(row, group, of, cx),
        }
    }

    /// A type's row: the fold chevron at the left edge, the type's badge, its name, its count at
    /// the right edge, and folded, the marks of what it hides.
    fn render_type_row(&mut self, row: usize, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(t) = self.types.get(at) else {
            return div().into_any_element();
        };
        let key = (t.is_edge, t.type_name.clone());
        let folded = self.collapsed_types.contains(&key);
        let name = t.type_name.clone();
        let tints = self.session.read(cx).type_tints();
        let swatch = studio_ui::kind_swatch(&t.type_name, t.is_edge, tints, cx);
        let count_text = t.count_text();
        let mut words = t.count_words();
        let hidden = if folded {
            let mark = self.level_mark(Level::Type(at));
            let described = mark_words(
                None,
                Mark {
                    unseen: false,
                    ..mark
                },
                &self.target,
            );
            if !described.is_empty() {
                words.push_str(". ");
                words.push_str(&described);
            }
            Some(mark)
        } else {
            None
        };
        let hover_fill = studio_ui::ds::surface::hover(cx);
        let mut end = h_flex()
            .flex_none()
            .gap(px(space::WITHIN))
            .items_center()
            .child(
                studio_ui::ds::text::meta(count_text)
                    .single_line()
                    .into_any_element(),
            );
        if let Some(mark) = hidden {
            if mark.conflict {
                end = end.child(self.conflict_mark(("outline-type-conflict", row)));
            }
            if mark.undone != Share::None {
                end = end.child(
                    h_flex()
                        .id(("outline-type-rejected", row))
                        .w(px(studio_ui::ds::size::ROW_ICON))
                        .flex_none()
                        .justify_center()
                        .child(
                            studio_ui::ds::icon::meta(if mark.undone == Share::All {
                                IconName::Close
                            } else {
                                IconName::Dash
                            })
                            .color(Color::Deleted),
                        )
                        .tip(studio_ui::ds::tooltip(if mark.undone == Share::All {
                            "Every one rejected"
                        } else {
                            "Some rejected"
                        })),
                );
            }
        }
        let toggle_key = key.clone();
        let element = h_flex()
            .id(("outline", row))
            .role(Role::TreeItem)
            .aria_label(name.clone())
            .aria_description(words)
            .aria_expanded(!folded)
            .aria_level(1)
            .h(px(studio_ui::ds::size::ROW))
            .px(px(space::SM))
            .gap(px(space::SM))
            .items_center()
            .rounded(px(radii(cx).sm))
            .cursor_pointer()
            .hover(move |style| style.bg(hover_fill))
            .child(
                h_flex()
                    .w(px(studio_ui::ds::size::ROW_ICON))
                    .flex_none()
                    .justify_center()
                    .child(
                        studio_ui::ds::icon::meta(if folded {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .color(Color::Muted),
                    ),
            )
            .child(swatch)
            .child(
                div().flex_1().min_w_0().child(
                    studio_ui::ds::text::body(name.clone())
                        .weight(studio_ui::ds::text::weight::HEADING)
                        .single_line()
                        .truncate(),
                ),
            )
            .child(end)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_type(toggle_key.clone(), cx)))
            .into_any_element();
        let view = cx.entity().downgrade();
        let menu_element = div().w_full().px(px(space::SM)).child(element);
        right_click_menu(("outline-type-menu", row))
            .trigger(move |_, _, _| menu_element)
            .menu(move |window, cx| menu_for(&view, |v| v.type_menu(at), window, cx))
            .into_any_element()
    }

    /// An entity's row: its kind's glyph when its type is mixed, its name (unread until looked
    /// at, struck through when rejected), a conflict's mark, and the reject control.
    fn render_entity_row(
        &mut self,
        row: usize,
        group: usize,
        of: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(data) = &self.data else {
            return div().into_any_element();
        };
        let selected = self.selected_group_ix() == Some(group);
        let hover = SharedString::from(format!("outline-row-{row}"));
        let level = Level::Entity(group);
        let mark = self.level_mark(level);
        let (kind, name, _) = self.group_identity(data, group);
        let mixed = self.types.get(of).is_some_and(OutlineType::mixed);
        let glyph = self
            .types
            .get(of)
            .and_then(|t| glyph_of(t, kind))
            .map(|kind| change_cards::kind_mark(("outline-kind", group), kind));
        let struck = mark.undone == Share::All;
        let label = studio_ui::ds::text::body(name.clone())
            .weight(if mark.unseen {
                studio_ui::ds::text::weight::UNREAD
            } else {
                studio_ui::ds::text::weight::BODY
            })
            .when(struck, |name| name.strikethrough().color(Color::Muted))
            .single_line()
            .truncate();
        let leaves = data.leaves.of_group(group).to_vec();
        let words = mark_words(Some(kind), mark, &self.target);
        let control = self.reject_control(
            SharedString::from(format!("outline-reject-{row}")),
            leaves,
            mark,
            hover.clone(),
            selected,
            cx,
        );
        let hover_fill = studio_ui::ds::surface::hover(cx);
        let element = h_flex()
            .id(("outline", row))
            .role(Role::TreeItem)
            .aria_label(name)
            .aria_description(words)
            .aria_selected(selected)
            .aria_level(2)
            .group(hover)
            .h(px(studio_ui::ds::size::ROW))
            .pl(px(space::XXL))
            .pr(px(space::SM))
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
            .when(mixed, |row| {
                row.child(h_flex().w(px(space::MD)).flex_none().children(glyph))
            })
            .child(div().flex_1().min_w_0().child(label))
            .when(mark.conflict, |row| {
                row.child(self.conflict_mark(("outline-conflict", group)))
            })
            .child(control)
            .on_click(cx.listener(move |this, _, _, cx| this.select_group(group, cx)))
            .into_any_element();
        let view = cx.entity().downgrade();
        let menu_element = div().w_full().px(px(space::SM)).child(element);
        right_click_menu(("outline-entity-menu", row))
            .trigger(move |_, _, _| menu_element)
            .menu(move |window, cx| menu_for(&view, |v| v.entity_menu(group), window, cx))
            .into_any_element()
    }
}

/// The menu `entries` makes of the review `view` holds, as a row's or the header's menu opens.
pub(crate) fn menu_for(
    view: &gpui::WeakEntity<ReviewView>,
    entries: impl Fn(&ReviewView) -> Vec<Entry>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ContextMenu> {
    match view.upgrade() {
        Some(view) => view.update(cx, |view, cx| {
            let entries = entries(view);
            view.menu_of(entries, window, cx)
        }),
        None => ContextMenu::build(window, cx, |menu, _, _| menu),
    }
}
