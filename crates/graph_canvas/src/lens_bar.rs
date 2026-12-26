//! What the lenses say (spec 058): one flat band across the canvas under the toolbar, whatever
//! lenses are on. Each lens is a block of the same shape: an icon, a headline that gives way when the
//! card is narrow (its full text is the tooltip), a figure, the one action that takes the lens
//! back, and under them a muted line for what it was computed from. A connection leads with its
//! two ends and how many relationships join them; its steps, in order and each with the way the
//! relationship runs, are one disclosure away (`D`).

use super::*;
use crate::lens::{Connection, Coverage, Search};
use crate::looking::CompareState;
use gpui::Stateful;
use gq_language::Direction;
use studio_actions::canvas::{
    FindConnection, IsolateNeighbourhood, ShowAllRelationships, StopComparing,
    ToggleConnectionSteps,
};
use studio_ui::ds::{self, Tipped, size};

/// The band's content column when there is room: wide enough for two names and a relationship
/// in a step. The band's rules run the canvas's width; what it says stays in a column the eye
/// can follow.
const CARD_WIDTH: f32 = 560.;
/// The room under the band, for the canvas and its caption.
const BELOW_CONTROLS: f32 = 96.;
/// The columns of a step: its number, and the relationship between its two nodes.
const STEP_NUMBER: f32 = 18.;
const STEP_RELATIONSHIP: f32 = 120.;
/// The least a list of steps is given before it scrolls.
const LEAST_STEPS_HEIGHT: f32 = 96.;

/// One step of a connection: the relationship crossed between the node walked from and the node
/// reached, and the way it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Step {
    pub from: String,
    pub to: String,
    pub relationship: String,
    /// Whether the relationship runs from `from` to `to`; otherwise from `to` to `from`.
    pub forward: bool,
}

impl Step {
    /// The step as a sentence in the relationship's own direction: "Leslie Wirth WorksAt
    /// Perlman Group".
    pub fn sentence(&self) -> String {
        let (subject, object) = if self.forward {
            (&self.from, &self.to)
        } else {
            (&self.to, &self.from)
        };
        format!("{subject} {} {object}", self.relationship)
    }
}

/// A connection's chain as steps. The chain alternates nodes and relationship chips; a line
/// between two nodes with no chip between them is a step without a name.
pub(crate) fn connection_steps(scene: &Scene, chips: &[usize]) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut from: Option<usize> = None;
    let mut crossing: Option<usize> = None;
    for &chip in chips {
        let node = &scene.nodes[chip];
        if matches!(node.kind, SceneKind::Hub { .. }) {
            crossing = Some(chip);
            continue;
        }
        if let Some(start) = from {
            let (relationship, forward) = match crossing.take() {
                Some(hub) => {
                    let hub_node = &scene.nodes[hub];
                    let SceneKind::Hub { key, .. } = &hub_node.kind else {
                        unreachable!("a hub chip");
                    };
                    // Walked from its owner, a relationship runs the way its arrow says;
                    // walked from a neighbour toward the owner, the other way.
                    let from_owner = hub_node.parent == Some(start);
                    (
                        key.group.edge.to_string(),
                        (key.group.direction == Direction::Outgoing) == from_owner,
                    )
                }
                None => (String::new(), true),
            };
            steps.push(Step {
                from: scene.nodes[start].label.clone(),
                to: node.label.clone(),
                relationship,
                forward,
            });
        }
        from = Some(chip);
    }
    steps
}

/// What a search looked at: the scope, and what stands between it and the whole graph.
fn scope(coverage: &Coverage, found: bool) -> (&'static str, Option<String>) {
    let mut parts: Vec<String> = Vec::new();
    if coverage.closed > 0 {
        parts.push(format!("{} not expanded", coverage.closed));
    }
    if coverage.undrawn > 0 {
        parts.push(format!("{} neighbours not drawn", coverage.undrawn));
    }
    let scope = if found {
        "Shortest among the nodes drawn"
    } else {
        "Nothing beyond what is drawn"
    };
    (scope, coverage.is_partial().then(|| parts.join(", ")))
}

/// What a lens block is made of.
struct Block {
    id: &'static str,
    icon: IconName,
    icon_color: Color,
    headline: AnyElement,
    /// A figure after the headline.
    figure: Option<AnyElement>,
    actions: Vec<AnyElement>,
    detail: Option<AnyElement>,
}

/// Text that gives way to what is beside it, and says all of itself when hovered.
fn clipped(id: impl Into<ElementId>, label: Label, full: impl Into<SharedString>) -> Stateful<Div> {
    let full: SharedString = full.into();
    div()
        .id(id.into())
        .min_w_0()
        .overflow_hidden()
        .child(label.single_line().truncate())
        .tip_fn(move |_, cx| ds::tooltip_view(full.clone(), cx))
}

impl GraphCanvas {
    pub(super) fn toggle_connection_steps(
        &mut self,
        _: &ToggleConnectionSteps,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.looked.search, Some(Search::Found(_))) {
            self.steps_open = !self.steps_open;
            cx.notify();
        }
    }

    /// The card: a block for each lens that is on, none when none is.
    pub(super) fn render_lenses(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut blocks: Vec<Block> = Vec::new();
        let name_of = |index: usize| -> String {
            let node = &self.scene.nodes[index];
            match &node.kind {
                SceneKind::Hub { key, .. } => {
                    format!("{} {}", key.group.direction.arrow(), key.group.edge)
                }
                _ => node.label.clone(),
            }
        };

        if let Some(id) = &self.lenses.isolated {
            let name = self.index_of(id).map(name_of).unwrap_or_default();
            blocks.push(Block {
                id: "isolated",
                icon: IconName::Crosshair,
                icon_color: Color::Muted,
                headline: clipped(
                    "canvas-isolated-name",
                    ds::text::body(format!("Isolated · {name}")),
                    format!("Isolated · {name}"),
                )
                .into_any_element(),
                figure: Some(
                    ds::text::muted(format!(
                        "{} of {}",
                        self.looked.shown_nodes,
                        studio_ui::plural(self.looked.total_nodes, "node", "nodes")
                    ))
                    .single_line()
                    .into_any_element(),
                ),
                actions: vec![
                    ds::bar_button("canvas-isolated-end", "Show all")
                        .tip_fn(|_, cx| {
                            ds::tooltip_for_action_view(
                                "Show the whole canvas again",
                                &IsolateNeighbourhood,
                                cx,
                            )
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.isolate_neighbourhood(&IsolateNeighbourhood, window, cx)
                        }))
                        .into_any_element(),
                ],
                detail: None,
            });
        }

        if !self.lenses.hidden_relationships.is_empty() {
            let hidden = studio_ui::plural(
                self.lenses.hidden_relationships.len(),
                "relationship",
                "relationships",
            );
            blocks.push(Block {
                id: "filtered",
                icon: IconName::Filter,
                icon_color: Color::Muted,
                headline: clipped(
                    "canvas-filtered-name",
                    ds::text::body(format!("{hidden} hidden")),
                    format!("{hidden} hidden"),
                )
                .into_any_element(),
                figure: Some(
                    ds::text::muted(format!(
                        "{} of {} shown",
                        self.looked.shown_nodes,
                        studio_ui::plural(self.looked.total_nodes, "node", "nodes")
                    ))
                    .single_line()
                    .into_any_element(),
                ),
                actions: vec![
                    ds::bar_button("canvas-filtered-end", "Show all")
                        .tip_fn(|_, cx| {
                            ds::tooltip_for_action_view(
                                "Draw every relationship again",
                                &ShowAllRelationships,
                                cx,
                            )
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_all_relationships(&ShowAllRelationships, window, cx)
                        }))
                        .into_any_element(),
                ],
                detail: None,
            });
        }

        let mut steps_list: Option<Vec<Step>> = None;
        if let Some(search) = &self.looked.search {
            let clear = ds::bar_button("canvas-connection-end", "Clear")
                .tip_fn(|_, cx| {
                    ds::tooltip_for_action_view("Stop showing the connection", &FindConnection, cx)
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.find_connection(&FindConnection, window, cx)
                }))
                .into_any_element();
            match search {
                Search::Found(found) => {
                    let steps = connection_steps(&self.scene, &found.chips);
                    let ends = (
                        name_of(found.chips[0]),
                        name_of(found.chips[found.chips.len() - 1]),
                    );
                    blocks.push(self.connection_block(found, &ends, clear, cx));
                    steps_list = Some(steps);
                }
                Search::Unconnected(coverage) => {
                    let text = format!(
                        "No connection among the {} drawn",
                        studio_ui::plural(coverage.nodes, "node", "nodes")
                    );
                    blocks.push(Block {
                        id: "connection",
                        icon: IconName::ArrowRight,
                        icon_color: Color::Warning,
                        headline: clipped(
                            "canvas-connection-name",
                            ds::text::body(text.clone()),
                            text,
                        )
                        .into_any_element(),
                        figure: None,
                        actions: vec![clear],
                        detail: Some(scope_line(coverage, false)),
                    });
                }
            }
        }

        if let Some(compare) = &self.compare {
            let tally = self.marks.tally;
            let from = studio_ui::short_commit_id(&compare.from);
            let to = studio_ui::short_commit_id(&compare.to);
            let title = format!("Comparing {from} → {to}");
            let detail = match &compare.state {
                CompareState::Reading => ds::text::muted("Reading the difference…")
                    .single_line()
                    .into_any_element(),
                CompareState::Failed(error) => clipped(
                    "canvas-compare-error",
                    ds::text::error(format!("Couldn't compare: {error}")),
                    format!("Couldn't compare: {error}"),
                )
                .into_any_element(),
                CompareState::Done => {
                    let rest = [
                        (tally.unseen > 0).then(|| {
                            format!("{} not drawn (closed, or behind “+K more”)", tally.unseen)
                        }),
                        compare.changes.partial.then(|| {
                            format!("partial · first {} changes read", compare.changes.read)
                        }),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · ");
                    h_flex()
                        .min_w_0()
                        .gap(px(space::MD))
                        .child(
                            ds::text::muted(format!("+{} added", tally.added))
                                .color(Color::Created)
                                .single_line(),
                        )
                        .child(
                            ds::text::muted(format!("−{} gone", tally.removed))
                                .color(Color::Deleted)
                                .single_line(),
                        )
                        .when(!rest.is_empty(), |row| {
                            row.child(clipped(
                                "canvas-compare-rest",
                                ds::text::muted(rest.clone()),
                                rest.clone(),
                            ))
                        })
                        .into_any_element()
                }
            };
            blocks.push(Block {
                id: "compare",
                icon: IconName::GitBranch,
                icon_color: Color::Muted,
                headline: clipped("canvas-compare-name", ds::text::body(title.clone()), title)
                    .into_any_element(),
                figure: None,
                actions: vec![
                    ds::bar_button("canvas-compare-end", "Stop comparing")
                        .tip_fn(|_, cx| {
                            ds::tooltip_view(
                                "Stop comparing: the ghosts leave, nothing else moves",
                                cx,
                            )
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.stop_comparing(&StopComparing, window, cx)
                        }))
                        .into_any_element(),
                ],
                detail: Some(detail),
            });
        }

        if let Some(note) = &self.lens_note {
            blocks.push(Block {
                id: "note",
                icon: IconName::Info,
                icon_color: Color::Muted,
                headline: clipped(
                    "canvas-lens-note-text",
                    ds::text::body(note.clone()),
                    note.clone(),
                )
                .into_any_element(),
                figure: None,
                actions: Vec::new(),
                detail: None,
            });
        }

        if blocks.is_empty() {
            return Vec::new();
        }
        let open = self.steps_open && steps_list.is_some();
        vec![self.lens_card(blocks, open.then_some(steps_list).flatten(), cx)]
    }

    /// A connection's block: its ends and how many relationships join them, the disclosure of
    /// its steps and the way to clear it, and what it was found among.
    fn connection_block(
        &self,
        found: &Connection,
        ends: &(String, String),
        clear: AnyElement,
        cx: &mut Context<Self>,
    ) -> Block {
        let relationships = studio_ui::plural(found.steps, "relationship", "relationships");
        let open = self.steps_open;
        let title = format!("{} to {} · {relationships}", ends.0, ends.1);
        let headline = h_flex()
            .id("canvas-connection-name")
            .min_w_0()
            .gap(px(space::SM))
            .overflow_hidden()
            .child(clipped(
                "canvas-connection-from",
                ds::text::body(ends.0.clone()),
                ends.0.clone(),
            ))
            .child(ds::text::muted("to").single_line())
            .child(clipped(
                "canvas-connection-to",
                ds::text::body(ends.1.clone()),
                ends.1.clone(),
            ))
            .tip_fn(move |_, cx| ds::tooltip_view(title.clone(), cx))
            .into_any_element();
        let disclose = ds::bar_button("canvas-connection-steps", relationships)
            .end_icon(ds::icon::meta(if open {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            }))
            .tip_fn(move |_, cx| {
                ds::tooltip_for_action_view(
                    if open {
                        "Hide the steps of the connection"
                    } else {
                        "Show the steps of the connection, in order"
                    },
                    &ToggleConnectionSteps,
                    cx,
                )
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_connection_steps(&ToggleConnectionSteps, window, cx)
            }))
            .into_any_element();
        Block {
            id: "connection",
            icon: IconName::ArrowRight,
            icon_color: Color::Muted,
            headline,
            figure: None,
            actions: vec![disclose, clear],
            detail: Some(scope_line(&found.coverage, true)),
        }
    }

    /// The blocks in one card, with the connection's steps under everything when open. The card
    /// is as wide as the canvas allows and no taller, so a long list scrolls inside it.
    fn lens_card(
        &self,
        blocks: Vec<Block>,
        steps: Option<Vec<Step>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let viewport = self.bounds.get().map(|bounds| bounds.size);
        let height = viewport.map(|size| (f32::from(size.height) - BELOW_CONTROLS).max(120.));
        let dragging = self.drag.is_some();
        let divider = ds::surface::divider(cx);

        let mut column = v_flex().w_full().max_w(px(CARD_WIDTH)).min_w_0();
        let count = blocks.len();
        for (index, block) in blocks.into_iter().enumerate() {
            column = column.child(render_block(block));
            if index + 1 < count || steps.is_some() {
                column = column.child(div().flex_none().h(px(size::HAIRLINE)).bg(divider));
            }
        }
        if let Some(steps) = steps {
            column = column.child(render_steps(&steps));
        }
        band("canvas-lenses", dragging, cx)
            .items_start()
            .py(px(space::XXS))
            .when_some(height, |band, height| band.max_h(px(height)))
            .child(column)
            .into_any_element()
    }
}

/// A flat band across the top of the canvas, under the toolbar, for what the canvas has to say:
/// the canvas's own ground, the toolbar's hairline under it, no shadow and no corner. It holds
/// the pointer while it covers the canvas, and lets a drag pass.
pub(super) fn band(id: &'static str, dragging: bool, cx: &App) -> Stateful<Div> {
    h_flex()
        .id(id)
        .w_full()
        .flex_none()
        .min_h(px(size::BAR_BUTTON + 2. * space::XS))
        .px(px(space::EDGE))
        .gap(px(space::MD))
        .items_center()
        .overflow_hidden()
        .bg(ds::surface::canvas(cx))
        .border_b_1()
        .border_color(ds::surface::rule(cx))
        .when(!dragging, |band| band.occlude())
}

/// The muted line under a connection: what it was found among, and in the ink of the text
/// above it what stands between that and the whole graph.
fn scope_line(coverage: &Coverage, found: bool) -> AnyElement {
    let (scope, partial) = scope(coverage, found);
    let full = match &partial {
        Some(partial) => format!("{scope} · {partial}. Expand them to look further."),
        None => scope.to_owned(),
    };
    h_flex()
        .id("canvas-connection-scope")
        .min_w_0()
        .overflow_hidden()
        .gap(px(space::SM))
        .child(ds::text::muted(scope).single_line())
        .when_some(partial, |row, partial| {
            row.child(
                ds::text::body(format!("· {partial}"))
                    .single_line()
                    .truncate(),
            )
        })
        .tip_fn(move |_, cx| ds::tooltip_view(full.clone(), cx))
        .into_any_element()
}

fn render_block(block: Block) -> AnyElement {
    let head = h_flex()
        .h(px(size::BAR_BUTTON))
        .flex_none()
        .min_w_0()
        .gap(px(space::MD))
        .items_center()
        .child(block.headline)
        .children(block.figure.map(|figure| div().flex_none().child(figure)))
        .child(div().flex_1())
        .children((!block.actions.is_empty()).then(|| {
            h_flex()
                .flex_none()
                .gap(px(space::XXS))
                .children(block.actions)
        }));
    h_flex()
        .id(block.id)
        .flex_none()
        .py(px(size::HAIRLINE))
        .min_w_0()
        .items_start()
        .gap(px(space::MD))
        .child(
            div()
                .h(px(size::BAR_BUTTON))
                .flex_none()
                .flex()
                .items_center()
                .child(ds::icon::lead(block.icon).color(block.icon_color)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(head)
                .children(block.detail.map(|detail| {
                    h_flex()
                        .h(px(size::BAR_BUTTON - 4.))
                        .min_w_0()
                        .items_start()
                        .child(detail)
                })),
        )
        .into_any_element()
}

/// The steps of a connection in the order they are walked, a row for each: the node walked
/// from, the relationship with an arrow toward the node it runs to, and the node reached. The
/// list scrolls when the card has no more room.
fn render_steps(steps: &[Step]) -> AnyElement {
    let rows = steps.iter().enumerate().map(|(index, step)| {
        let arrow = |name| ds::icon::meta(name);
        let relationship = if step.relationship.is_empty() {
            "linked".to_owned()
        } else {
            step.relationship.clone()
        };
        let middle = h_flex()
            .w(px(STEP_RELATIONSHIP))
            .flex_none()
            .min_w_0()
            .gap(px(space::XS))
            .justify_center()
            .when(!step.forward, |row| row.child(arrow(IconName::ArrowLeft)))
            .child(clipped(
                ("canvas-step-relationship", index),
                ds::text::muted(relationship.clone()),
                relationship,
            ))
            .when(step.forward, |row| row.child(arrow(IconName::ArrowRight)));
        let sentence = step.sentence();
        h_flex()
            .id(("canvas-step", index))
            .h(px(size::BAR_BUTTON))
            .flex_none()
            .gap(px(space::SM))
            .items_center()
            .child(
                div()
                    .w(px(STEP_NUMBER))
                    .flex_none()
                    .child(ds::text::meta(format!("{}", index + 1)).single_line()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(ds::text::body(step.from.clone()).single_line().truncate()),
            )
            .child(middle)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(ds::text::body(step.to.clone()).single_line().truncate()),
            )
            .tip_fn(move |_, cx| ds::tooltip_view(sentence.clone(), cx))
    });
    div()
        .id("canvas-connection-step-list")
        .flex_1()
        .min_h(px(
            LEAST_STEPS_HEIGHT.min(steps.len() as f32 * size::BAR_BUTTON)
        ))
        .overflow_y_scroll()
        .py(px(space::XS))
        .child(v_flex().children(rows))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lens::tests::scene;

    fn step(from: &str, relationship: &str, to: &str, forward: bool) -> Step {
        Step {
            from: from.into(),
            to: to.into(),
            relationship: relationship.into(),
            forward,
        }
    }

    /// 0 ada  1 Knows(ada)  2 bo  3 cy  4 Knows(bo)  5 di: from di to cy runs against bo's
    /// relationship, against ada's toward ada, and with it away from ada.
    #[test]
    fn a_step_says_the_way_its_relationship_runs() {
        let steps = connection_steps(&scene(), &[5, 4, 2, 1, 0, 1, 3]);
        assert_eq!(
            steps,
            vec![
                step("di", "Knows", "bo", false),
                step("bo", "Knows", "ada", false),
                step("ada", "Knows", "cy", true),
            ]
        );
        assert_eq!(steps[0].sentence(), "bo Knows di");
        assert_eq!(steps[2].sentence(), "ada Knows cy");
    }

    #[test]
    fn a_line_between_two_nodes_is_a_step_without_a_name() {
        let steps = connection_steps(&scene(), &[0, 2]);
        assert_eq!(steps, vec![step("ada", "", "bo", true)]);
    }

    #[test]
    fn scope_names_what_stands_between_a_search_and_the_graph() {
        let whole = Coverage {
            nodes: 4,
            closed: 0,
            undrawn: 0,
        };
        assert_eq!(
            scope(&whole, true),
            ("Shortest among the nodes drawn", None)
        );
        let partial = Coverage {
            nodes: 4,
            closed: 12,
            undrawn: 3,
        };
        assert_eq!(
            scope(&partial, false).1.as_deref(),
            Some("12 not expanded, 3 neighbours not drawn")
        );
    }
}
