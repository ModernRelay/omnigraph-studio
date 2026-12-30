//! Canvas layout, without GPUI, so it can run on a background thread and be tested.
//!
//! A walk ([`walk_positions`]) is a tree of bands: each node's children stand in a column
//! beside it, the first on its row, and each subtree owns the rows from its top to its bottom,
//! so what opens pushes the chips below it down and nothing else moves; a line from a node to
//! its children runs in the gutter between them, where no other chip stands. A query result is a
//! walk too (spec 061): its nodes are roots, which stand where [`result_root_positions`] puts them
//! and keep their places, and what opens under them is laid out as any walk is. No randomness:
//! the same input gives the same output.

use std::f32::consts::{PI, TAU};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn length(self) -> f32 {
        (self.x * self.x + self.y * self.y).sqrt()
    }

    fn polar(angle: f32, length: f32) -> Self {
        Self::new(angle.cos() * length, angle.sin() * length)
    }
}

impl std::ops::Add for Vec2 {
    type Output = Vec2;
    fn add(self, other: Vec2) -> Vec2 {
        Vec2::new(self.x + other.x, self.y + other.y)
    }
}

impl std::ops::Sub for Vec2 {
    type Output = Vec2;
    fn sub(self, other: Vec2) -> Vec2 {
        Vec2::new(self.x - other.x, self.y - other.y)
    }
}

impl std::ops::Mul<f32> for Vec2 {
    type Output = Vec2;
    fn mul(self, scale: f32) -> Vec2 {
        Vec2::new(self.x * scale, self.y * scale)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutKind {
    Node,
    Hub,
    More,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayoutNode {
    /// The node this one hangs off; it must come earlier in the list.
    pub parent: Option<usize>,
    pub kind: LayoutKind,
    /// The room the node and its label need: half its chip's width.
    pub space: f32,
    /// Half its chip's height, as tall as its name wraps ([`CHIP_HALF_HEIGHT`] for one line).
    pub half_height: f32,
    /// Where the person placed it by hand: it stands there, and what hangs off it with it.
    pub pinned: Option<Vec2>,
    /// Where it was drawn before; such a node does not move.
    pub previous: Option<Vec2>,
    /// The side of its root it stands on, right (1) or left (-1), when it hangs off a root:
    /// a schema's walk puts the types a type reaches on its right and those reaching it on
    /// its left. None shares the root's two sides by weight. Below a root, every child goes
    /// outward, away from where its parent hangs, whatever its side.
    pub side: Option<f32>,
}

/// Half the room a one-line chip takes up and down: its chip and the space about it.
pub const CHIP_HALF_HEIGHT: f32 = 16.;

/// Chips on a circle in the order given, so positions depend only on that order: a few
/// result roots stand this way.
fn ring_positions(count: usize) -> Vec<Vec2> {
    match count {
        0 => Vec::new(),
        1 => vec![Vec2::default()],
        2 => vec![Vec2::new(-170., 0.), Vec2::new(170., 0.)],
        _ => {
            // Room for a chip per place around the ring.
            let radius = (count as f32 * 210. / TAU).max(190.);
            (0..count)
                .map(|i| Vec2::polar(-PI / 2. + TAU * i as f32 / count as f32, radius))
                .collect()
        }
    }
}

/// Where a query result's roots stand (spec 006): a ring for a few; a landscape grid for more, since a ring sized for thousands of roots is wider than the
/// canvas can zoom out to and its middle, all the view shows, is empty. Each root's subtree
/// then grows beside it, moved to free room where it would land on another.
pub fn result_root_positions(count: usize) -> Vec<Vec2> {
    const RING_MAX: usize = 12;
    const ACROSS: f32 = 640.;
    const DOWN: f32 = 200.;
    if count <= RING_MAX {
        return ring_positions(count);
    }
    // Columns for a grid about 16:9 on screen, given each cell's shape.
    let columns = ((count as f32 * 16. / 9. * DOWN / ACROSS).sqrt().ceil() as usize).max(1);
    let rows = count.div_ceil(columns);
    let origin = Vec2::new(
        -(columns as f32 - 1.) * ACROSS / 2.,
        -(rows as f32 - 1.) * DOWN / 2.,
    );
    (0..count)
        .map(|i| origin + Vec2::new((i % columns) as f32 * ACROSS, (i / columns) as f32 * DOWN))
        .collect()
}

/// How much room a walk leaves between its chips.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spacing {
    /// One row of a column: a chip and the room under it.
    pub row: f32,
    /// Between a subtree and the next in a column.
    pub group_gap: f32,
    /// From a node to its hubs' near edges.
    pub hub_gap: f32,
    /// From a hub to its neighbours' near edges.
    pub node_gap: f32,
}

impl Spacing {
    /// Data: kept close, since a walk can hold thousands of nodes.
    pub const EXPLORE: Spacing = Spacing {
        row: EXPLORE_ROW,
        group_gap: EXPLORE_GROUP_GAP,
        hub_gap: EXPLORE_HUB_GAP,
        node_gap: EXPLORE_NODE_GAP,
    };
    /// A schema: a few dozen types, each a pill and a chip away, given room so its columns
    /// and their lines read apart.
    pub const SCHEMA: Spacing = Spacing {
        row: 56.,
        group_gap: 36.,
        hub_gap: 72.,
        node_gap: 64.,
    };
}

/// Positions for a walk (the exploration, and a schema walked a type at a time): a tree of
/// bands. A node's children stand in a column beside it, near edges aligned, the first on the
/// node's own row; each child's subtree owns the rows from its top to its bottom, and the next
/// child starts below them (with a gap after an open subtree, so groups read as groups). So:
///
/// - What opens pushes the chips below it down, and only down; it and everything above stay.
/// - A chip's row, read leftward, meets its parent first: no other chip stands between them,
///   and the parent's other children are below it.
/// - A line from a node to its children turns in the gutter between them, where no other
///   chip stands ([`elbow_route`]).
///
/// A root's children share its two sides: on the side they ask for, else the one they were
/// drawn on, else the lighter by chips (not by what is open below them, which changes). Below
/// a root every column goes outward. A pinned chip stands where it was placed, with what hangs
/// off it, and keeps its slot in its parent's column, so nothing moves up into it.
pub fn walk_positions(nodes: &[LayoutNode], spacing: Spacing) -> Vec<Vec2> {
    let count = nodes.len();
    let parent_of = |index: usize| nodes[index].parent.filter(|parent| *parent < index);
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); count];
    for index in 0..count {
        if let Some(parent) = parent_of(index) {
            children[parent].push(index);
        }
    }
    // "+K more" ends its column, after the neighbours it stands for.
    for list in &mut children {
        list.sort_by_key(|child| nodes[*child].kind == LayoutKind::More);
    }
    // Which side of its root each root child stands on, right (index 0) or left (1).
    let mut columns: Vec<[Vec<usize>; 2]> = vec![[Vec::new(), Vec::new()]; count];
    for index in 0..count {
        if parent_of(index).is_some() {
            columns[index][0] = children[index].clone();
            continue;
        }
        let origin = nodes[index].pinned.or(nodes[index].previous);
        let mut weight = [0usize; 2];
        let mut undecided = Vec::new();
        let mut sides = vec![None; children[index].len()];
        for (k, &child) in children[index].iter().enumerate() {
            let drawn = match (nodes[child].previous, origin) {
                (Some(at), Some(root)) => Some(at.x < root.x),
                (Some(at), None) => Some(at.x < 0.),
                _ => None,
            };
            let side = nodes[child].side.map(|side| side < 0.).or(drawn);
            match side {
                Some(left) => {
                    sides[k] = Some(usize::from(left));
                    weight[usize::from(left)] += 1;
                }
                None => undecided.push(k),
            }
        }
        for k in undecided {
            let side = usize::from(weight[1] < weight[0]);
            sides[k] = Some(side);
            weight[side] += 1;
        }
        for (k, &child) in children[index].iter().enumerate() {
            columns[index][sides[k].unwrap_or(0)].push(child);
        }
    }
    let row_gap = (spacing.row - 2. * CHIP_HALF_HEIGHT).max(0.);
    // Each subtree's reach above and below its node's centre, and each child's offset from its
    // parent's centre, children before parents.
    let mut up: Vec<f32> = nodes.iter().map(|node| node.half_height).collect();
    let mut down = up.clone();
    let mut offset = vec![0f32; count];
    for index in (0..count).rev() {
        for members in &columns[index] {
            let mut previous: Option<usize> = None;
            for &child in members {
                offset[child] = match previous {
                    None => 0.,
                    Some(before) => {
                        let opened = !children[before].is_empty();
                        offset[before]
                            + down[before]
                            + row_gap
                            + if opened { spacing.group_gap } else { 0. }
                            + up[child]
                    }
                };
                previous = Some(child);
            }
            if let (Some(&first), Some(&last)) = (members.first(), members.last()) {
                up[index] = up[index].max(up[first] - offset[first]);
                down[index] = down[index].max(offset[last] + down[last]);
            }
        }
    }
    let mut position = vec![Vec2::default(); count];
    let mut roots = 0;
    for index in 0..count {
        let Some(parent) = parent_of(index) else {
            position[index] = nodes[index]
                .pinned
                .or(nodes[index].previous)
                .unwrap_or_else(|| Vec2::new(roots as f32 * 900., 0.));
            roots += 1;
            continue;
        };
        let direction = match parent_of(parent) {
            // Outward, away from where the parent hangs.
            Some(grandparent) => {
                if position[parent].x >= position[grandparent].x {
                    1.
                } else {
                    -1.
                }
            }
            None => {
                if columns[parent][1].contains(&index) {
                    -1.
                } else {
                    1.
                }
            }
        };
        let gap = match nodes[index].kind {
            LayoutKind::Hub => spacing.hub_gap,
            LayoutKind::Node | LayoutKind::More => spacing.node_gap,
        };
        position[index] = nodes[index].pinned.unwrap_or_else(|| {
            Vec2::new(
                position[parent].x + direction * (nodes[parent].space + gap + nodes[index].space),
                position[parent].y + offset[index],
            )
        });
    }
    position
}

/// How far beyond a node a line to its children turns, at zoom 1: inside the narrower of the
/// gaps a walk leaves between a node and its hubs and a hub and its neighbours, so a column of
/// children hangs from one upright.
pub const ELBOW: f32 = 18.;

/// A line from a parent at `parent` (its sides `parent_reach` either side) to a child at
/// `child`, as right-angle pieces: out of the parent's side towards the child, turning `turn`
/// beyond it (or halfway, where the two are closer), and into the child's side. What the
/// canvas paints, in world or screen coordinates alike.
pub fn elbow_route(
    (parent, parent_reach): (Vec2, f32),
    (child, child_reach): (Vec2, f32),
    turn: f32,
) -> [Vec2; 4] {
    let side = if child.x >= parent.x { 1. } else { -1. };
    let start = Vec2::new(parent.x + side * parent_reach, parent.y);
    let end = Vec2::new(child.x - side * child_reach, child.y);
    let room = (end.x - start.x).abs();
    let x = start.x + side * turn.min(room / 2.);
    [start, Vec2::new(x, parent.y), Vec2::new(x, child.y), end]
}

/// One row of an exploration column: a chip and the room under it.
pub const EXPLORE_ROW: f32 = 40.;
/// Between a subtree and the next in a column; single chips already have their row's room.
const EXPLORE_GROUP_GAP: f32 = 16.;

/// From a node to its hubs' near edges, and from a hub to its neighbours'.
const EXPLORE_HUB_GAP: f32 = 44.;
const EXPLORE_NODE_GAP: f32 = 36.;

/// The smallest box around every node, with its room: `(min, max)`. A node takes `space` to
/// each side, and as much above and below up to a chip's half height: a chip is wider than
/// it is tall.
pub fn extent(positions: &[Vec2], space: impl Fn(usize) -> f32) -> Option<(Vec2, Vec2)> {
    let pads = |index: usize| {
        let across = space(index);
        Vec2::new(across, across.min(CHIP_HALF_HEIGHT))
    };
    let mut iter = positions.iter().enumerate();
    let (first, point) = iter.next()?;
    let pad = pads(first);
    let mut min = Vec2::new(point.x - pad.x, point.y - pad.y);
    let mut max = Vec2::new(point.x + pad.x, point.y + pad.y);
    for (index, point) in iter {
        let pad = pads(index);
        min = Vec2::new(min.x.min(point.x - pad.x), min.y.min(point.y - pad.y));
        max = Vec2::new(max.x.max(point.x + pad.x), max.y.max(point.y + pad.y));
    }
    Some((min, max))
}

/// The node an arrow key moves to: the nearest in a 45° cone around `direction`, scored
/// `along + 2 × across` so straight ahead wins over diagonal.
pub fn nearest_in_direction(positions: &[Vec2], from: usize, direction: Vec2) -> Option<usize> {
    let origin = *positions.get(from)?;
    positions
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != from)
        .filter_map(|(index, point)| {
            let delta = *point - origin;
            let along = delta.x * direction.x + delta.y * direction.y;
            let across = (delta.x * direction.y - delta.y * direction.x).abs();
            (along > 0. && across <= along).then_some((index, along + 2. * across))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)))
        .map(|(index, _)| index)
}

/// A query result as the canvas lays it out (spec 061): `count` nodes, each linked to about two
/// others picked by a fixed sequence, roots on a ring or a grid. For `studio_bench`'s
/// `canvas_layout`.
#[cfg(feature = "bench-support")]
pub fn result_like(count: usize) -> Vec<LayoutNode> {
    let mut next = 7_u64;
    let mut pick = |below: usize| {
        next = next
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (next >> 33) as usize % below
    };
    let mut parent = vec![None; count];
    for from in 0..count {
        for _ in 0..2 {
            let to = pick(count);
            if from < to && parent[to].is_none() {
                parent[to] = Some(from);
            }
        }
    }
    let roots: Vec<usize> = (0..count).filter(|i| parent[*i].is_none()).collect();
    let mut fixed = vec![None; count];
    for (root, position) in roots.iter().zip(result_root_positions(roots.len())) {
        fixed[*root] = Some(position);
    }
    (0..count)
        .map(|i| LayoutNode {
            parent: parent[i],
            kind: LayoutKind::Node,
            space: 40.,
            previous: fixed[i],
            half_height: CHIP_HALF_HEIGHT,
            pinned: None,
            side: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn star(hubs: usize, per_hub: usize) -> Vec<LayoutNode> {
        let mut nodes = vec![LayoutNode {
            parent: None,
            kind: LayoutKind::Node,
            space: 24.,
            previous: None,
            half_height: CHIP_HALF_HEIGHT,
            pinned: None,
            side: None,
        }];
        for _ in 0..hubs {
            let hub = nodes.len();
            nodes.push(LayoutNode {
                parent: Some(0),
                kind: LayoutKind::Hub,
                space: 34.,
                previous: None,
                half_height: CHIP_HALF_HEIGHT,
                pinned: None,
                side: None,
            });
            for _ in 0..per_hub {
                nodes.push(LayoutNode {
                    parent: Some(hub),
                    kind: LayoutKind::Node,
                    space: 22.,
                    previous: None,
                    half_height: CHIP_HALF_HEIGHT,
                    pinned: None,
                    side: None,
                });
            }
        }
        nodes
    }

    #[test]
    fn the_same_input_lays_out_the_same() {
        let nodes = star(4, 8);
        assert_eq!(
            walk_positions(&nodes, Spacing::EXPLORE),
            walk_positions(&nodes, Spacing::EXPLORE)
        );
        assert_eq!(ring_positions(5), ring_positions(5));
    }

    #[test]
    fn nodes_laid_out_before_do_not_move() {
        let nodes = star(3, 8);
        let first = walk_positions(&nodes, Spacing::EXPLORE);
        let mut grown = nodes.clone();
        for (node, point) in grown.iter_mut().zip(&first) {
            node.previous = Some(*point);
        }
        grown.extend(star(1, 8).into_iter().skip(1).map(|mut node| {
            node.parent = node
                .parent
                .map(|p| if p == 0 { 0 } else { p + nodes.len() - 1 });
            node
        }));
        let second = walk_positions(&grown, Spacing::EXPLORE);
        assert_eq!(&second[..first.len()], &first[..]);
    }

    #[test]
    fn new_members_join_the_bottom_of_a_drawn_column() {
        let mut nodes = star(1, 4);
        let first = walk_positions(&nodes, Spacing::EXPLORE);
        for (node, at) in nodes.iter_mut().zip(&first) {
            node.previous = Some(*at);
        }
        // Two more neighbours and a "+K more" come in under the hub.
        for kind in [LayoutKind::Node, LayoutKind::More, LayoutKind::Node] {
            nodes.push(LayoutNode {
                parent: Some(1),
                kind,
                space: 22.,
                previous: None,
                half_height: CHIP_HALF_HEIGHT,
                pinned: None,
                side: None,
            });
        }
        let next = walk_positions(&nodes, Spacing::EXPLORE);
        assert_eq!(&next[..first.len()], &first[..], "drawn nodes moved");
        let lowest_drawn = first[2..].iter().map(|p| p.y).fold(f32::MIN, f32::max);
        let (a, more, b) = (
            next[first.len()],
            next[first.len() + 1],
            next[first.len() + 2],
        );
        assert!(
            a.y > lowest_drawn && b.y > a.y,
            "{a:?} {b:?} below {lowest_drawn}"
        );
        assert!(more.y > b.y, "+K more ends the column");
    }

    fn assert_apart(nodes: &[LayoutNode], positions: &[Vec2]) {
        for i in 0..nodes.len() {
            for j in i + 1..nodes.len() {
                let d = positions[j] - positions[i];
                let apart_x = d.x.abs() >= nodes[i].space + nodes[j].space;
                let apart_y = d.y.abs() >= 2. * CHIP_HALF_HEIGHT;
                assert!(apart_x || apart_y, "{i} and {j} overlap: {positions:?}");
            }
        }
    }

    #[test]
    fn exploration_chips_do_not_overlap() {
        let nodes = star(6, 8);
        assert_apart(&nodes, &walk_positions(&nodes, Spacing::EXPLORE));

        // Opened one at a time, as a person clicks: a column added later under a hub whose
        // neighbour's column already reaches past it finds room rather than landing on a drawn
        // chip (a person's four acquaintances, then the one who knows them).
        let chip = |parent: Option<usize>, kind: LayoutKind, space: f32| LayoutNode {
            parent,
            kind,
            space,
            previous: None,
            half_height: CHIP_HALF_HEIGHT,
            pinned: None,
            side: None,
        };
        let mut nodes = vec![chip(None, LayoutKind::Node, 70.)];
        for _ in 0..4 {
            nodes.push(chip(Some(0), LayoutKind::Hub, 50.));
        }
        let settle = |nodes: &mut Vec<LayoutNode>| {
            let positions = walk_positions(nodes, Spacing::EXPLORE);
            assert_apart(nodes, &positions);
            for (node, at) in nodes.iter_mut().zip(&positions) {
                node.previous = Some(*at);
            }
        };
        settle(&mut nodes);
        let same_side: Vec<usize> = (2..5)
            .filter(|hub| {
                (nodes[*hub].previous.unwrap().x > 0.) == (nodes[1].previous.unwrap().x > 0.)
            })
            .collect();
        for _ in 0..4 {
            nodes.push(chip(Some(1), LayoutKind::Node, 80.));
        }
        settle(&mut nodes);
        nodes.push(chip(Some(same_side[0]), LayoutKind::Node, 80.));
        settle(&mut nodes);
    }

    #[test]
    fn an_exploration_reads_as_a_compact_mind_map() {
        let (hubs, per_hub) = (4, 8);
        let nodes = star(hubs, per_hub);
        let at = walk_positions(&nodes, Spacing::EXPLORE);
        let hub_index = |h: usize| 1 + h * (per_hub + 1);
        // The root's hubs share its two sides.
        let right = (0..hubs).filter(|h| at[hub_index(*h)].x > at[0].x).count();
        assert_eq!(right, hubs / 2);
        for h in 0..hubs {
            let hub = hub_index(h);
            let side = (at[hub].x - at[0].x).signum();
            for k in 1..=per_hub {
                let node = hub + k;
                // Each neighbour is beyond its hub, on the same side, in one column.
                assert_eq!((at[node].x - at[hub].x).signum(), side);
                assert!((at[node].x - at[hub + 1].x).abs() < 1.);
                // Close: a hub's width and a short gap away, not a ring's radius.
                let reach = nodes[hub].space + nodes[node].space + EXPLORE_NODE_GAP;
                assert!((at[node].x - at[hub].x).abs() <= reach + 1.);
            }
        }
        // The whole map is as tall as its rows, and about three chips wide on each side.
        let (min, max) = extent(&at, |i| nodes[i].space).unwrap();
        let rows_per_side = (hubs / 2 * per_hub) as f32;
        assert!(max.y - min.y <= rows_per_side * EXPLORE_ROW + EXPLORE_GROUP_GAP + 40.);
        assert!(max.x - min.x < 2. * (24. + 34. * 2. + 22. * 2. + 44. + 36.) + 48.);
    }

    #[test]
    fn a_graph_at_the_node_cap_lays_out_finitely() {
        // 1 + 222 × 9 = 1,999 nodes, just under the canvas cap.
        let nodes = star(222, 8);
        let started = std::time::Instant::now();
        let positions = walk_positions(&nodes, Spacing::EXPLORE);
        eprintln!(
            "walk_positions: {} nodes in {:?}",
            nodes.len(),
            started.elapsed()
        );
        assert_eq!(positions.len(), nodes.len());
        assert!(positions.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
    }

    #[test]
    fn arrows_move_to_the_nearest_node_in_their_cone() {
        let points = [
            Vec2::new(0., 0.),
            Vec2::new(100., 10.),
            Vec2::new(60., 55.),
            Vec2::new(-80., 0.),
            Vec2::new(0., 90.),
        ];
        assert_eq!(nearest_in_direction(&points, 0, Vec2::new(1., 0.)), Some(1));
        assert_eq!(
            nearest_in_direction(&points, 0, Vec2::new(-1., 0.)),
            Some(3)
        );
        assert_eq!(nearest_in_direction(&points, 0, Vec2::new(0., 1.)), Some(4));
        assert_eq!(nearest_in_direction(&points, 0, Vec2::new(0., -1.)), None);
    }

    #[test]
    fn ring_positions_depend_only_on_order() {
        let positions = ring_positions(3);
        assert_eq!(positions.len(), 3);
        assert!((positions[0].x).abs() < 1e-3 && positions[0].y < 0.);
        let (min, max) = extent(&positions, |_| 10.).unwrap();
        assert!(min.x < 0. && max.x > 0.);
    }

    /// A root's children with a side stand on it, whatever the weights: a schema's walk puts
    /// what a type reaches on its right and what reaches it on its left.
    #[test]
    fn a_roots_children_keep_their_side() {
        let node = |parent: Option<usize>, kind: LayoutKind, side: Option<f32>| LayoutNode {
            parent,
            kind,
            space: 40.,
            previous: None,
            half_height: CHIP_HALF_HEIGHT,
            pinned: None,
            side,
        };
        let mut nodes = vec![node(None, LayoutKind::Node, None)];
        for _ in 0..5 {
            nodes.push(node(Some(0), LayoutKind::Hub, Some(1.)));
        }
        nodes.push(node(Some(0), LayoutKind::Hub, Some(-1.)));
        let at = walk_positions(&nodes, Spacing::EXPLORE);
        assert!((1..6).all(|i| at[i].x > at[0].x), "reached on the right");
        assert!(at[6].x < at[0].x, "reaching on the left");
        // Below the root a branch grows outward, whatever its children's sides: folded back,
        // it would cross what it hangs from.
        let child = nodes.len();
        nodes.push(node(Some(1), LayoutKind::Node, None));
        nodes.push(node(Some(child), LayoutKind::Hub, Some(-1.)));
        nodes.push(node(Some(child), LayoutKind::Hub, Some(1.)));
        let at = walk_positions(&nodes, Spacing::EXPLORE);
        assert!(at[child + 1].x > at[child].x, "outward");
        assert!(at[child + 2].x > at[child].x, "outward");
        // A schema's walk leaves more room than data's.
        let roomy = walk_positions(&nodes, Spacing::SCHEMA);
        assert!(roomy[2].y - roomy[1].y > at[2].y - at[1].y);
        assert!(roomy[1].x - roomy[0].x > at[1].x - at[0].x);
    }
    /// A deterministic walk: a root with hubs, hubs with neighbours (and sometimes "+K more"),
    /// some neighbours opened to hubs of their own, three levels deep, with chips of many
    /// widths and of one to three lines.
    fn random_walk(seed: u64) -> Vec<LayoutNode> {
        let mut state = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let mut next = move |below: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) % below.max(1)
        };
        let mut nodes = Vec::new();
        let chip = |nodes: &mut Vec<LayoutNode>,
                    parent: Option<usize>,
                    kind,
                    next: &mut dyn FnMut(u64) -> u64| {
            let lines = 1. + next(3) as f32;
            nodes.push(LayoutNode {
                parent,
                kind,
                space: 20. + next(120) as f32,
                half_height: CHIP_HALF_HEIGHT + (lines - 1.) * 9.,
                pinned: None,
                previous: None,
                side: None,
            });
            nodes.len() - 1
        };
        let root = chip(&mut nodes, None, LayoutKind::Node, &mut next);
        let mut open = vec![(root, 0)];
        while let Some((node, depth)) = open.pop() {
            for _ in 0..1 + next(5) {
                let hub = chip(&mut nodes, Some(node), LayoutKind::Hub, &mut next);
                if next(3) == 0 {
                    continue;
                }
                for _ in 0..1 + next(6) {
                    let child = chip(&mut nodes, Some(hub), LayoutKind::Node, &mut next);
                    if depth < 2 && next(4) == 0 {
                        open.push((child, depth + 1));
                    }
                }
                if next(2) == 0 {
                    chip(&mut nodes, Some(hub), LayoutKind::More, &mut next);
                }
            }
        }
        nodes
    }

    /// A chip's box: its half width and half height about its centre.
    fn chip_box(node: &LayoutNode, at: Vec2) -> (f32, f32, f32, f32) {
        (
            at.x - node.space,
            at.x + node.space,
            at.y - node.half_height,
            at.y + node.half_height,
        )
    }

    /// Whether a straight, level or upright piece from `a` to `b` passes through the inside of
    /// `rect` (left, right, top, bottom), a pixel in from its edges.
    fn piece_crosses(a: Vec2, b: Vec2, (left, right, top, bottom): (f32, f32, f32, f32)) -> bool {
        let (x0, x1) = (a.x.min(b.x), a.x.max(b.x));
        let (y0, y1) = (a.y.min(b.y), a.y.max(b.y));
        x1 > left + 1. && x0 < right - 1. && y1 > top + 1. && y0 < bottom - 1.
    }

    /// The canvas's chips as they stand: their boxes do not overlap, every line from a chip to
    /// one hanging off it runs clear of every other chip, and a chip's row read leftward meets
    /// its parent first, so no line can be read as joining a chip to another relationship (H2
    /// in the canvas UX report). Each column starts on its parent's row.
    fn assert_readable(nodes: &[LayoutNode], at: &[Vec2], case: &str) {
        let boxes: Vec<_> = nodes.iter().zip(at).map(|(n, p)| chip_box(n, *p)).collect();
        for i in 0..nodes.len() {
            for j in i + 1..nodes.len() {
                let (a, b) = (boxes[i], boxes[j]);
                let apart = a.1 <= b.0 + 0.01
                    || b.1 <= a.0 + 0.01
                    || a.3 <= b.2 + 0.01
                    || b.3 <= a.2 + 0.01;
                assert!(apart, "{case}: chips {i} and {j} overlap");
            }
        }
        let mut first_child: std::collections::HashMap<usize, usize> = Default::default();
        for (child, node) in nodes.iter().enumerate() {
            let Some(parent) = node.parent else { continue };
            first_child.entry(parent).or_insert(child);
            let route = elbow_route(
                (at[parent], nodes[parent].space),
                (at[child], nodes[child].space),
                ELBOW,
            );
            for (other, rect) in boxes.iter().enumerate() {
                if other == parent || other == child {
                    continue;
                }
                for piece in route.windows(2) {
                    assert!(
                        !piece_crosses(piece[0], piece[1], *rect),
                        "{case}: the line from {parent} to {child} crosses chip {other}"
                    );
                }
            }
            // Read leftward along the child's row, the first chip met is its parent.
            let (row_top, row_bottom) = (boxes[child].2, boxes[child].3);
            let (from, to) = if at[child].x >= at[parent].x {
                (boxes[parent].0, boxes[child].0)
            } else {
                (boxes[child].1, boxes[parent].1)
            };
            for (other, rect) in boxes.iter().enumerate() {
                if other == parent || other == child {
                    continue;
                }
                let in_row = rect.3 > row_top + 0.5 && rect.2 < row_bottom - 0.5;
                let between = rect.1 > from + 0.5 && rect.0 < to - 0.5;
                assert!(
                    !(in_row && between),
                    "{case}: chip {other} stands between {child} and its parent {parent}"
                );
            }
        }
        for (parent, child) in first_child {
            if nodes[child].pinned.is_none() {
                assert!(
                    (at[child].y - at[parent].y).abs() < 0.01,
                    "{case}: {parent}'s column starts on its row"
                );
            }
        }
    }

    /// Over 300 random walks with chips of every size, a walk's layout keeps every chip with
    /// its own relationship (H2): no overlaps, no line through a chip, no chip between one and
    /// its parent, each column on its parent's row. The old layout centred a column on its hub
    /// and moved it to free room, so it stood level with its hub's siblings.
    #[test]
    fn a_walk_never_reads_as_joining_a_chip_to_the_wrong_relationship() {
        for seed in 0..300 {
            let full = random_walk(seed);
            for spacing in [Spacing::EXPLORE, Spacing::SCHEMA] {
                // Opened a few chips at a time, as a person clicks: each layout starts from
                // where the one before drew the chips.
                let mut drawn: Vec<Vec2> = Vec::new();
                let mut end = 1;
                while end < full.len() {
                    end = (end + 1 + (seed as usize + end) % 6).min(full.len());
                    let mut nodes = full[..end].to_vec();
                    for (node, at) in nodes.iter_mut().zip(&drawn) {
                        node.previous = Some(*at);
                    }
                    drawn = walk_positions(&nodes, spacing);
                    assert_readable(&nodes, &drawn, &format!("seed {seed}, {end} chips"));
                }
            }
        }
    }

    /// Opening a node pushes the chips below it down, and only down: it, and every chip at
    /// or above its row, stays where it was drawn, and nothing moves sideways.
    #[test]
    fn what_opens_pushes_only_the_chips_below_it_down() {
        for seed in 0..200 {
            let mut nodes = random_walk(seed);
            let before = walk_positions(&nodes, Spacing::EXPLORE);
            for (node, at) in nodes.iter_mut().zip(&before) {
                node.previous = Some(*at);
            }
            // Open one of its chips (a neighbour or a hub) to four more.
            let opened = 1 + (seed as usize * 7919) % (nodes.len() - 1).max(1);
            let opened = opened.min(nodes.len() - 1);
            let kind = match nodes[opened].kind {
                LayoutKind::Node => LayoutKind::Hub,
                _ => LayoutKind::Node,
            };
            for k in 0..4 {
                nodes.push(LayoutNode {
                    parent: Some(opened),
                    kind,
                    space: 30. + k as f32 * 10.,
                    half_height: CHIP_HALF_HEIGHT,
                    pinned: None,
                    previous: None,
                    side: None,
                });
            }
            let after = walk_positions(&nodes, Spacing::EXPLORE);
            assert_readable(&nodes, &after, &format!("seed {seed}, opened"));
            for (index, (was, now)) in before.iter().zip(&after).enumerate() {
                assert_eq!(was.x, now.x, "seed {seed}: chip {index} moved sideways");
                assert!(now.y >= was.y - 0.01, "seed {seed}: chip {index} moved up");
                if was.y <= before[opened].y + 0.01 {
                    assert!(
                        (now.y - was.y).abs() < 0.01,
                        "seed {seed}: chip {index} at or above the opened chip moved"
                    );
                }
            }
        }
    }

    /// A chip placed by hand stands there with what hangs off it, and keeps its slot in its
    /// parent's column, so its siblings below do not move up into it.
    #[test]
    fn a_pinned_chip_takes_what_hangs_off_it_and_keeps_its_slot() {
        let nodes = star(2, 4);
        let at = walk_positions(&nodes, Spacing::EXPLORE);
        let mut pinned = nodes.clone();
        // The first hub's second neighbour, placed far away; give it a hub of its own.
        let moved = 3;
        pinned[moved].pinned = Some(Vec2::new(900., 900.));
        pinned.push(LayoutNode {
            parent: Some(moved),
            kind: LayoutKind::Hub,
            space: 30.,
            half_height: CHIP_HALF_HEIGHT,
            pinned: None,
            previous: None,
            side: None,
        });
        let now = walk_positions(&pinned, Spacing::EXPLORE);
        assert_eq!(now[moved], Vec2::new(900., 900.));
        let hub = pinned.len() - 1;
        assert!(
            (now[hub].y - 900.).abs() < 0.01 && now[hub].x > 900.,
            "beside its pin"
        );
        for index in 0..nodes.len() {
            if index != moved {
                assert!(now[index].y >= at[index].y - 0.01, "{index} moved up");
            }
        }
    }

    /// A taller chip (a name wrapped over three lines) takes the rows it needs: the chips
    /// below it start under its bottom.
    #[test]
    fn a_tall_chip_takes_its_rows() {
        let mut nodes = star(1, 3);
        nodes[3].half_height = CHIP_HALF_HEIGHT + 18.;
        let at = walk_positions(&nodes, Spacing::EXPLORE);
        let bottom = at[3].y + nodes[3].half_height;
        assert!(at[4].y - nodes[4].half_height >= bottom, "{at:?}");
        assert_readable(&nodes, &at, "tall");
    }
}
