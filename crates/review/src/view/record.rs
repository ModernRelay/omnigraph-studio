//! The selected entity, whole (spec 054): every property, the changed ones before → after and
//! each a leaf to decide; the relationships the branch changed, each a leaf; then the ones it
//! did not, read at the head, so a change reads with what it sits among.

use std::collections::BTreeSet;

use gq_language::builder;

use graph_store::relationship_words;

use super::*;
use crate::decisions::{Draft, Mark};
use crate::view::outline::{CONFLICT_ACCEPT, Level, mark_element};

/// Relationships read per relationship group for a record: the record shows what a change sits
/// among, not every neighbour; the node's page lists them all.
const RELATIONS_SHOWN: u32 = 20;

/// One relationship group of the selected node, as read at the head.
#[derive(Debug, Clone)]
pub(crate) struct RelationRead {
    pub words: String,
    pub outgoing: bool,
    pub other_type: String,
    /// `(edge id, other end's id, its label)`.
    pub rows: Vec<(String, String, Option<String>)>,
    /// The group holds more than [`RELATIONS_SHOWN`].
    pub more: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) enum RelationsState {
    #[default]
    None,
    Reading,
    /// The groups read, and those that could not be, each its words and why.
    Read {
        groups: Rc<[RelationRead]>,
        failed: Rc<[(String, String)]>,
    },
    Failed(SharedString),
}

/// The selected node's relationships, read at the commit the record shows it at.
#[derive(Default)]
pub(crate) struct Relations {
    /// `(type, id, commit)` of the node they are read for.
    key: Option<(String, String, String)>,
    pub state: RelationsState,
    _task: Option<Task<()>>,
}

impl Relations {
    /// The node and commit read for, once a read was started.
    #[cfg(test)]
    pub(crate) fn key(&self) -> Option<&(String, String, String)> {
        self.key.as_ref()
    }
}

impl ReviewView {
    /// What group `group`'s row names: what happened to its entity, the entity's name (a
    /// relationship's ends), and its id when the name is not it.
    pub(super) fn group_identity(
        &self,
        data: &ReviewData,
        group: usize,
    ) -> (ChangeKind, String, Option<String>) {
        change_cards::identity(
            &data.groups,
            &data.folded,
            group,
            data.schema.as_deref(),
            &self.names,
        )
    }

    /// Which of a group's long texts show whole, and what a fold's click does.
    fn text_folds(&self, group: usize, cx: &mut Context<Self>) -> TextFolds {
        // Drawn, the group is one of the review read.
        let id = self.group_id(group).unwrap_or_default();
        let whole: HashSet<SharedString> = self
            .whole_texts
            .iter()
            .filter(|(g, _)| *g == id)
            .map(|(_, name)| name.clone())
            .collect();
        let on_toggle = cx.listener(move |this, name: &SharedString, _, cx| {
            let key = (id.clone(), name.clone());
            if !this.whole_texts.remove(&key) {
                this.whole_texts.insert(key);
            }
            cx.notify();
        });
        TextFolds {
            whole: Rc::new(move |name| whole.contains(name)),
            on_toggle: Rc::new(on_toggle),
        }
    }

    /// Reads the selected node's relationships at the commit its record shows it at, once the
    /// frame is out, when that node or commit is not the one read.
    pub(super) fn want_relations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.selected_node() else {
            return;
        };
        let Some(commit) = node.at_commit.clone() else {
            return;
        };
        let key = (node.type_name.clone(), node.id.clone(), commit);
        if self.relations.key.as_ref() == Some(&key) {
            return;
        }
        // Read only with a schema to read by: without one nothing is kept as read, and the
        // schema's arrival draws the review again, which asks again.
        if self.session.read(cx).schema_model().is_none() {
            return;
        }
        self.relations.key = Some(key.clone());
        self.relations.state = RelationsState::Reading;
        self.relations._task = None;
        cx.defer_in(window, move |this, _, cx| this.read_relations(key, cx));
    }

    fn read_relations(&mut self, key: (String, String, String), cx: &mut Context<Self>) {
        if self.relations.key.as_ref() != Some(&key) {
            return;
        }
        let Some(schema) = self.session.read(cx).schema_model() else {
            self.relations.key = None;
            self.relations.state = RelationsState::None;
            return;
        };
        let (type_name, id, commit) = key.clone();
        let mut reads = Vec::new();
        for group in schema.relationships_of(&type_name).iter() {
            let Ok(query) = builder::neighbours(
                &schema,
                &type_name,
                group,
                &id,
                None,
                builder::Narrow::default(),
                RELATIONS_SHOWN + 1,
            ) else {
                continue;
            };
            let outgoing = group.direction == gq_language::Direction::Outgoing;
            let words = if outgoing {
                relationship_words(&group.edge, &type_name, &group.other_type)
            } else {
                relationship_words(&group.edge, &group.other_type, &type_name)
            };
            let read = self.session.update(cx, |session, cx| {
                session.read(&query, Some(commit.clone()), cx)
            });
            reads.push((words, outgoing, group.other_type.clone(), read));
        }
        self.relations._task = Some(cx.spawn(async move |this, cx| {
            let mut read = Vec::new();
            let mut failed = Vec::new();
            for (words, outgoing, other_type, task) in reads {
                match task.await {
                    Ok(output) => {
                        let mut rows: Vec<(String, String, Option<String>)> = output
                            .rows
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|row| {
                                let text = |name: &str| {
                                    row.get(name).and_then(Value::as_str).map(str::to_owned)
                                };
                                Some((text("edge_id")?, text("id")?, text("label")))
                            })
                            .collect();
                        let more = rows.len() > RELATIONS_SHOWN as usize;
                        rows.truncate(RELATIONS_SHOWN as usize);
                        read.push(RelationRead {
                            words,
                            outgoing,
                            other_type,
                            rows,
                            more,
                        });
                    }
                    Err(error) => failed.push((words, error.to_string())),
                }
            }
            this.update(cx, |this, cx| {
                if this.relations.key.as_ref() != Some(&key) {
                    return;
                }
                this.relations.state = match failed.first() {
                    Some((_, error)) if read.is_empty() => {
                        RelationsState::Failed(error.clone().into())
                    }
                    _ => RelationsState::Read {
                        groups: read.into(),
                        failed: failed.into(),
                    },
                };
                cx.notify();
            })
            .ok();
        }));
    }

    /// The record of the selected entity, or what to do when none is.
    pub(super) fn render_record(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(data) = &self.data else {
            return div().into_any_element();
        };
        let Some(group) = self.selected_group_ix() else {
            return studio_ui::ds::empty_state(IconName::ListTree, "Choose a change")
                .child(studio_ui::ds::state_detail(
                    "Its whole record shows here: what changed, with what it sits among.",
                ))
                .into_any_element();
        };
        div()
            .id("review-record")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .px(px(space::XXL))
                    .pt(px(space::XL))
                    .pb(px(space::XXL))
                    .gap(px(space::LG))
                    .child(self.record_header(data, group, cx))
                    .children(self.record_conflict(data, group))
                    .child(self.record_properties(data, group, cx))
                    .child(self.record_relationships(data, group, cx)),
            )
            .into_any_element()
    }

    fn record_header(&self, data: &ReviewData, group: usize, cx: &mut Context<Self>) -> Div {
        let g = &data.groups.groups[group];
        let (kind, name, id) = self.group_identity(data, group);
        let conflict = self.conflict_of(data, group).is_some();
        let kind_words = if conflict {
            format!("Conflicts with {}", self.target)
        } else {
            match kind {
                ChangeKind::Added => "New on this branch".to_owned(),
                ChangeKind::Removed => "Removed on this branch".to_owned(),
                ChangeKind::Changed => "Changed on this branch".to_owned(),
                ChangeKind::Unchanged => "Unchanged; relationships changed".to_owned(),
            }
        };
        let crumb = h_flex()
            .gap(px(space::SM))
            .items_center()
            .child(studio_ui::kind_swatch(
                &g.type_name,
                g.is_edge,
                self.session.read(cx).type_tints(),
                cx,
            ))
            .child(studio_ui::ds::text::muted(g.type_name.clone()))
            .child(studio_ui::ds::text::meta("·"))
            .child(studio_ui::ds::text::meta(kind_words).color(if conflict {
                Color::Conflict
            } else {
                kind.color()
            }));
        let mut actions = h_flex().gap(px(space::SM)).flex_none().items_center();
        if self.decides() {
            let leaves = data.leaves.of_group(group).to_vec();
            if !leaves.is_empty() {
                let mark = Draft::mark(&self.fates, &leaves);
                let can_accept =
                    Draft::can(&data.leaves, &self.conflicted, &leaves, Verdict::Accept);
                let focus = self.focus_handle.clone();
                let reject = studio_ui::ds::button("record-reject", "Reject")
                    .style(ButtonStyle::Outlined)
                    .start_icon(Icon::new(IconName::Close))
                    .toggle_state(mark == Mark::Rejected)
                    .key_binding(KeyBinding::for_action_in(&Reject, &focus, cx))
                    .tip_fn({
                        let focus = focus.clone();
                        let branch = self.branch.clone();
                        move |_, cx| {
                            studio_ui::ds::tooltip_for_action_in_view(
                                format!("Undo this on {branch} before the merge"),
                                &Reject,
                                &focus,
                                cx,
                            )
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.decide_level(Level::Entity(group), Verdict::Reject, cx)
                    }));
                let accept = studio_ui::ds::button("record-accept", "Accept")
                    .style(ButtonStyle::Outlined)
                    .start_icon(Icon::new(IconName::Check))
                    .toggle_state(mark == Mark::Accepted)
                    .disabled(!can_accept)
                    .key_binding(KeyBinding::for_action_in(&Accept, &focus, cx))
                    .tip_fn({
                        let focus = focus.clone();
                        let target = self.target.clone();
                        move |_, cx| {
                            if can_accept {
                                studio_ui::ds::tooltip_for_action_in_view(
                                    format!("Let this land in {target} with the merge"),
                                    &Accept,
                                    &focus,
                                    cx,
                                )
                            } else {
                                studio_ui::ds::tooltip_view(CONFLICT_ACCEPT, cx)
                            }
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.decide_level(Level::Entity(group), Verdict::Accept, cx)
                    }));
                actions = actions.child(reject).child(accept);
            }
        }
        if let Some(own) = g.change.filter(|&own| self.editable(own, cx)) {
            let refused = self.change_refusal(cx);
            let done =
                self.cards[own].fix.done() || self.merge_may_land(cx) || self.finishing.is_some();
            let branch = self.branch.clone();
            let focus = self.focus_handle.clone();
            actions = actions.child(
                studio_ui::ds::button("record-edit", "Edit")
                    .style(ButtonStyle::Subtle)
                    .start_icon(Icon::new(IconName::Pencil))
                    .disabled(done || refused.is_some())
                    .tip_fn(move |_, cx| match &refused {
                        Some(reason) => studio_ui::ds::tooltip_view(reason.clone(), cx),
                        None => studio_ui::ds::tooltip_for_action_in_view(
                            format!("Change what {branch} holds now"),
                            &EditChange,
                            &focus,
                            cx,
                        ),
                    })
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.open_edit(own, window, cx)),
                    ),
            );
        }
        if !g.is_edge {
            actions = actions.child(change_cards::open_button(
                "record-open",
                &self.focus_handle,
                cx.listener(move |this, _, window, cx| {
                    this.select_group(group, cx);
                    this.open_selected_page(window, cx);
                }),
            ));
        }
        let status = g
            .change
            .and_then(|own| fix_status(&self.cards[own].fix))
            .map(|(text, color)| studio_ui::ds::text::meta(text).color(color));
        h_flex()
            .gap(px(space::LG))
            .items_start()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(space::XS))
                    .child(crumb)
                    .child(studio_ui::ds::text::heading(name))
                    .children(id.map(|id| studio_ui::ds::text::meta(id).buffer_font(cx)))
                    .children(status),
            )
            .child(actions)
    }

    /// A conflict's line: what both sides did, and what Reject does about it.
    fn record_conflict(&self, data: &ReviewData, group: usize) -> Option<AnyElement> {
        let words = self.conflict_of(data, group)?;
        Some(
            studio_ui::ds::callout(
                Severity::Warning,
                format!(
                    "{words}. Reject keeps {}'s version; keeping this branch's needs a write to {} first, which Studio does not do yet.",
                    self.target, self.target
                ),
            )
            .into_any_element(),
        )
    }

    /// A section's title above its framed rows.
    fn section(title: &'static str, rows: Vec<AnyElement>, cx: &App) -> Div {
        v_flex()
            .gap(px(space::SM))
            .child(studio_ui::ds::section_label(title))
            .child(
                v_flex()
                    .py(px(space::XS))
                    .rounded(px(radii(cx).md))
                    .border_1()
                    .border_color(studio_ui::ds::surface::rule(cx))
                    .bg(studio_ui::ds::surface::document(cx))
                    .children(rows),
            )
    }

    /// The decision cell at a leaf row's end: its mark, and Accept and Reject on hover.
    fn leaf_cell(
        &self,
        id: SharedString,
        leaves: Vec<usize>,
        hover: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(data) = self.data.as_ref().filter(|_| self.decides()) else {
            return div().into_any_element();
        };
        if leaves.is_empty() {
            return div().into_any_element();
        }
        let mark = Draft::mark(&self.fates, &leaves);
        let can_accept = Draft::can(&data.leaves, &self.conflicted, &leaves, Verdict::Accept);
        let button = |verdict: Verdict, cx: &mut Context<Self>| {
            let leaves = leaves.clone();
            let (icon, on, title) = match verdict {
                Verdict::Accept => (
                    IconName::Check,
                    mark == Mark::Accepted,
                    "Looked at: it lands",
                ),
                Verdict::Reject => (
                    IconName::Close,
                    mark == Mark::Rejected,
                    "Reject: undo it before the merge",
                ),
            };
            let blocked = verdict == Verdict::Accept && !can_accept;
            studio_ui::ds::row_icon_button(SharedString::from(format!("{id}-{verdict:?}")), icon)
                .style(ButtonStyle::Subtle)
                .toggle_state(on)
                .disabled(blocked)
                .visible_on_hover(hover.clone())
                .tip(studio_ui::ds::tooltip(if blocked {
                    CONFLICT_ACCEPT
                } else {
                    title
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.decide(&leaves, verdict, cx)))
        };
        h_flex()
            .flex_none()
            .gap(px(space::WITHIN))
            .items_center()
            .child(button(Verdict::Accept, cx))
            .child(button(Verdict::Reject, cx))
            .child(mark_element(
                SharedString::from(format!("{id}-mark")),
                mark,
                cx,
            ))
            .into_any_element()
    }

    /// One property's row: a dot of its kind when it changed, its name, its value or what
    /// changed in it, and its decision cell.
    #[allow(clippy::too_many_arguments)]
    fn property_line(
        &self,
        at: usize,
        row: &studio_ui::PropertyRow,
        kind: ChangeKind,
        changed: bool,
        folds: &TextFolds,
        cell: AnyElement,
        hover: SharedString,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        h_flex()
            .id(("record-property", at))
            .group(hover)
            .when(selected, |row| {
                row.bg(studio_ui::ds::surface::selected_document(cx))
            })
            .px(px(space::LG))
            .py(px(space::XS))
            .gap(px(space::SM))
            .items_start()
            .child(
                h_flex()
                    .w(px(space::MD))
                    .pt(px(space::SM))
                    .flex_none()
                    .when(changed, |slot| slot.child(studio_ui::ds::dot(kind.color()))),
            )
            .child(
                div().flex_1().min_w_0().child(
                    studio_ui::property_row(
                        row,
                        if changed { kind } else { ChangeKind::Removed },
                        Some(folds),
                        cx,
                    )
                    .when(changed, |line| line),
                ),
            )
            .child(cell)
            .into_any_element()
    }

    fn record_properties(&self, data: &ReviewData, group: usize, cx: &mut Context<Self>) -> Div {
        let g = &data.groups.groups[group];
        let schema = data.schema.as_deref();
        let Some(own) = g.change else {
            return v_flex().child(studio_ui::ds::text::muted(
                "Its properties did not change on this branch; its relationships did.",
            ));
        };
        let change = &data.folded.changes[own];
        let net = change.net();
        let folds = self.text_folds(group, cx);
        let changed_rows = change_cards::change_rows(&data.folded, own, schema, &data.card_rows);
        let order: Vec<String> = match schema {
            Some(schema) if change.is_edge() => schema
                .edge(&change.type_name)
                .map(|e| e.properties.iter().map(|p| p.name.clone()).collect())
                .unwrap_or_default(),
            Some(schema) => schema
                .node(&change.type_name)
                .map(|n| n.properties.iter().map(|p| p.name.clone()).collect())
                .unwrap_or_default(),
            None => Vec::new(),
        };
        // Every property the schema names, then any an image holds that it does not.
        let empty = serde_json::Map::new();
        let before = change.before.as_ref().map_or(&empty, |i| &i.properties);
        let after = change.after.as_ref().map_or(&empty, |i| &i.properties);
        let mut names: Vec<String> = order.clone();
        let extra: BTreeSet<&String> = before
            .keys()
            .chain(after.keys())
            .filter(|name| !order.contains(name))
            .collect();
        names.extend(extra.into_iter().cloned());
        let bookkeeping = data.leaves.bookkeeping(own);
        let show_bookkeeping = self
            .group_id(group)
            .is_some_and(|id| self.shown_bookkeeping.contains(&id));
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut folded_bookkeeping: Vec<String> = Vec::new();
        for (at, name) in names.iter().enumerate() {
            let (b, a) = (before.get(name), after.get(name));
            let has_value = |v: Option<&Value>| v.is_some_and(|v| !v.is_null());
            let hover = SharedString::from(format!("record-property-{at}"));
            let line = match net {
                Some(NetChange::Changed) if b != a => {
                    if bookkeeping.contains(name) && !show_bookkeeping {
                        folded_bookkeeping.push(name.clone());
                        continue;
                    }
                    let row = changed_rows
                        .iter()
                        .find(|row| row.name().as_ref() == name.as_str())
                        .cloned()
                        .unwrap_or_else(|| studio_ui::PropertyRow::new(name.clone(), b, a));
                    let leaf = data.leaves.leaf_of(own, Some(name));
                    let selected = leaf.is_some() && leaf == self.selected_leaf;
                    let cell = match leaf {
                        Some(leaf) => self.leaf_cell(
                            SharedString::from(format!("leaf-{own}-{at}")),
                            vec![leaf],
                            hover.clone(),
                            cx,
                        ),
                        None => div().into_any_element(),
                    };
                    self.property_line(
                        at,
                        &row,
                        ChangeKind::Changed,
                        true,
                        &folds,
                        cell,
                        hover,
                        selected,
                        cx,
                    )
                }
                Some(NetChange::Added) if has_value(a) => {
                    let row = studio_ui::PropertyRow::new(name.clone(), None, a);
                    self.property_line(
                        at,
                        &row,
                        ChangeKind::Added,
                        true,
                        &folds,
                        div().into_any_element(),
                        hover,
                        false,
                        cx,
                    )
                }
                Some(NetChange::Removed) if has_value(b) => {
                    let row = studio_ui::PropertyRow::new(name.clone(), b, None);
                    self.property_line(
                        at,
                        &row,
                        ChangeKind::Removed,
                        true,
                        &folds,
                        div().into_any_element(),
                        hover,
                        false,
                        cx,
                    )
                }
                // Unchanged: its value, muted.
                Some(NetChange::Changed) if has_value(a) => {
                    let row = studio_ui::PropertyRow::new(name.clone(), a, None);
                    self.property_line(
                        at,
                        &row,
                        ChangeKind::Unchanged,
                        false,
                        &folds,
                        div().into_any_element(),
                        hover,
                        false,
                        cx,
                    )
                }
                _ => continue,
            };
            rows.push(line);
        }
        if !folded_bookkeeping.is_empty() || (show_bookkeeping && !bookkeeping.is_empty()) {
            let words = if show_bookkeeping {
                "Hide what changed with the edit".to_owned()
            } else {
                format!("{} changed with the edit", folded_bookkeeping.join(", "))
            };
            let id = self.group_id(group);
            rows.push(
                h_flex()
                    .id("record-bookkeeping")
                    .px(px(space::LG))
                    .py(px(space::XS))
                    .gap(px(space::SM))
                    .cursor_pointer()
                    .child(
                        studio_ui::ds::icon::meta(if show_bookkeeping {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .color(Color::Muted),
                    )
                    .child(studio_ui::ds::text::meta(words))
                    .tip(studio_ui::ds::tooltip(
                        "Kept when anything else on this entity lands, undone when all of it is rejected",
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(id) = id.clone()
                            && !this.shown_bookkeeping.remove(&id)
                        {
                            this.shown_bookkeeping.insert(id);
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        // An added or removed entity is decided whole: its leaf's cell ends the section's title.
        let mut section = Self::section("Properties", rows, cx);
        if matches!(net, Some(NetChange::Added | NetChange::Removed))
            && data.leaves.leaf_of(own, None).is_some()
            && self.decides()
        {
            let hint = studio_ui::ds::text::meta(match net {
                Some(NetChange::Added) => "Accept keeps it; Reject removes it from the branch.",
                _ => "Accept removes it; Reject puts it back on the branch.",
            });
            section = section.child(hint);
        }
        section
    }

    fn record_relationships(&self, data: &ReviewData, ix: usize, cx: &mut Context<Self>) -> Div {
        let group = &data.groups.groups[ix];
        let schema = data.schema.as_deref();
        let card_key = (group.type_name.clone(), group.id.clone());
        let total = data.groups.line_count(ix);
        let selected_at = self.selected.and_then(|s| data.groups.line_of(ix, s));
        let shown = self.card_lines.shown(&card_key, total, selected_at);
        let left_out = total - shown;
        let lines = data
            .groups
            .lines(&data.folded, ix, schema, &self.names, shown);
        let changed_edges = changed_edge_ids(data, ix);
        let mut rows: Vec<AnyElement> = Vec::new();
        for mut entry in lines.entries {
            let change = entry.change;
            // A relationship reviewed at its other end is the same leaf here: decided either
            // way, it reads as its own change.
            if entry.net.is_none() {
                entry.net = data.folded.changes[change].net();
            }
            let mut leaves: Vec<usize> = data.leaves.of_change(change).to_vec();
            if let Some((removed, _)) = &entry.replaces {
                leaves.extend(data.leaves.of_change(*removed).iter().copied());
            }
            let leaf_selected = self
                .selected_leaf
                .is_some_and(|leaf| leaves.contains(&leaf));
            let hover = SharedString::from(format!("record-relationship-{change}"));
            let cell = self.leaf_cell(
                SharedString::from(format!("leaf-edge-{change}")),
                leaves,
                hover.clone(),
                cx,
            );
            let line =
                change_cards::relationship_line(entry, &data.folded, schema, &data.card_rows, "")
                    .selected(self.selected == Some(change) || leaf_selected)
                    .hover_group(hover)
                    .action(cell)
                    .on_click(cx.listener(move |this, _, _, cx| this.select(change, cx)));
            rows.push(div().px(px(space::SM)).child(line).into_any_element());
        }
        if left_out > 0 {
            rows.push(
                div()
                    .px(px(space::LG))
                    .child(change_cards::more_lines_button(
                        ix,
                        left_out,
                        cx.listener(move |this, _, _, cx| {
                            this.card_lines.show_more(card_key.clone(), shown);
                            cx.notify();
                        }),
                    ))
                    .into_any_element(),
            );
        }
        // What the branch left alone, read at the head.
        if !group.is_edge {
            match &self.relations.state {
                RelationsState::Reading => rows.push(
                    div()
                        .px(px(space::LG))
                        .py(px(space::XS))
                        .child(studio_ui::ds::text::meta("Reading relationships…"))
                        .into_any_element(),
                ),
                RelationsState::Failed(error) => rows.push(
                    div()
                        .px(px(space::LG))
                        .py(px(space::XS))
                        .child(studio_ui::ds::text::meta(format!(
                            "The relationships it kept could not be read: {error}"
                        )))
                        .into_any_element(),
                ),
                RelationsState::Read { groups, failed } => {
                    if !failed.is_empty() {
                        let words: Vec<&str> = failed.iter().map(|(w, _)| w.as_str()).collect();
                        rows.push(
                            div()
                                .px(px(space::LG))
                                .py(px(space::XS))
                                .child(
                                    studio_ui::ds::text::meta(format!(
                                        "Not all of what it kept could be read: {} ({}).",
                                        words.join(", "),
                                        studio_ui::clause(&failed[0].1)
                                    ))
                                    .color(Color::Warning),
                                )
                                .into_any_element(),
                        );
                    }
                    for (g, relation) in groups.iter().enumerate() {
                        for (r, (edge, other, label)) in relation.rows.iter().enumerate() {
                            if changed_edges.contains(edge.as_str()) {
                                continue;
                            }
                            let line = studio_ui::RelationshipLine::new(
                                ("kept", g * 1_000 + r),
                                Some(ChangeKind::Unchanged),
                                relation.words.clone(),
                                relation.outgoing,
                                label.clone().unwrap_or_else(|| other.clone()),
                            )
                            .other_detail(relation.other_type.clone())
                            .hollow(true);
                            rows.push(div().px(px(space::SM)).child(line).into_any_element());
                        }
                        if relation.more {
                            rows.push(
                                div()
                                    .px(px(space::LG))
                                    .py(px(space::XS))
                                    .child(studio_ui::ds::text::meta(format!(
                                        "More {} than shown: open the node's page for all of them",
                                        relation.words
                                    )))
                                    .into_any_element(),
                            );
                        }
                    }
                }
                RelationsState::None => {}
            }
        }
        if rows.is_empty() {
            rows.push(
                div()
                    .px(px(space::LG))
                    .py(px(space::XS))
                    .child(studio_ui::ds::text::meta("None"))
                    .into_any_element(),
            );
        }
        Self::section("Relationships", rows, cx)
    }
}

/// The ids of every relationship change with an end at group `ix`'s entity: those reviewed
/// on it, those reviewed at their other end, and both halves of a move, whatever the record
/// shows of them now. None of them is shown among the relationships the branch left alone,
/// however many "Show more" still folds away.
pub(crate) fn changed_edge_ids(data: &ReviewData, ix: usize) -> HashSet<&str> {
    let Some(group) = data.groups.groups.get(ix) else {
        return HashSet::new();
    };
    let id = |change: usize| data.folded.changes[change].id.as_str();
    group
        .relationships
        .iter()
        .chain(&group.mirrors)
        .map(|relationship| id(relationship.change))
        .chain(
            group
                .repoints
                .iter()
                .flat_map(|&(removed, added)| [id(removed), id(added)]),
        )
        .collect()
}
