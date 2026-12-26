//! Lenses: ways of looking at the scene that change none of its places, without GPUI.
//!
//! A lens is read off the scene the layout already placed, so turning one on or off moves no
//! chip (constitution V) and costs no layout. Isolating a neighbourhood and filtering
//! relationships say which chips are *shown*; a connection says which shown chips and lines
//! make a path; a comparison says which lines are new or gone between two commits, and adds
//! the chips of gone relationships as ghosts, which the next layout places beside the chips
//! that stay (`LayoutNode::previous`). Every answer says what it was computed from, so a
//! result is never read as wider than it is (constitution IX, "honest exit").

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use gq_language::{Direction, RelationshipGroup, SchemaModel};
use graph_store::{GroupKey, NodeRef, relationship_key};

use crate::model::{Scene, SceneEdge, SceneId, SceneKind, SceneNode};

/// Which chips an isolated chip's neighbourhood keeps: the chip, the relationships it is on
/// the end of, and every chip at their other ends (a "+K more" of one included, which says
/// what is not drawn). Isolating a relationship keeps the node that owns it and its neighbours.
pub fn neighbourhood(scene: &Scene, focus: usize) -> Vec<bool> {
    let mut shown = vec![false; scene.nodes.len()];
    let Some(slot) = shown.get_mut(focus) else {
        return shown;
    };
    *slot = true;
    let is_hub = |index: usize| matches!(scene.nodes[index].kind, SceneKind::Hub { .. });
    let touching = |index: usize| {
        scene.edges.iter().filter_map(move |edge| {
            if edge.from == index {
                Some(edge.to)
            } else if edge.to == index {
                Some(edge.from)
            } else {
                None
            }
        })
    };
    let mut hubs: Vec<usize> = Vec::new();
    for next in touching(focus) {
        shown[next] = true;
        if is_hub(next) {
            hubs.push(next);
        }
    }
    if is_hub(focus) {
        hubs.push(focus);
    }
    for hub in hubs {
        for next in touching(hub) {
            shown[next] = true;
        }
    }
    shown
}

/// Which chips stay when the relationships `hidden` (by [`relationship_key`]: `out:WorksAt`)
/// are filtered out: the chips reached from the walk's root without passing through one of
/// them. A node another relationship also reaches stays; the node that only a hidden one
/// reaches goes, with what hangs off it. A scene with no root (a query's nodes, the schema)
/// has nothing to filter by and shows every chip.
pub fn through(scene: &Scene, hidden: &BTreeSet<String>) -> Vec<bool> {
    let root = scene
        .nodes
        .iter()
        .position(|node| matches!(node.kind, SceneKind::Node { root: true, .. }));
    let Some(root) = root.filter(|_| !hidden.is_empty()) else {
        return vec![true; scene.nodes.len()];
    };
    let blocked = |index: usize| match &scene.nodes[index].kind {
        SceneKind::Hub { key, .. } | SceneKind::More { key, .. } => {
            hidden.contains(&relationship_key(&key.group))
        }
        _ => false,
    };
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); scene.nodes.len()];
    for edge in &scene.edges {
        out[edge.from].push(edge.to);
    }
    let mut shown = vec![false; scene.nodes.len()];
    shown[root] = true;
    let mut queue = VecDeque::from([root]);
    while let Some(at) = queue.pop_front() {
        for &next in &out[at] {
            if !shown[next] && !blocked(next) {
                shown[next] = true;
                queue.push_back(next);
            }
        }
    }
    // A chip hung off a node by its parent alone (a note) follows its parent.
    for (index, node) in scene.nodes.iter().enumerate() {
        if !shown[index]
            && !blocked(index)
            && let Some(parent) = node.parent
            && shown[parent]
            && out[parent].is_empty()
        {
            shown[index] = true;
        }
    }
    shown
}

/// The relationships the scene draws, by [`relationship_key`], with how many chips draw each
/// (hubs), in name order: what the filter offers.
pub fn relationships_in(scene: &Scene) -> Vec<(String, usize)> {
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    for node in &scene.nodes {
        if let SceneKind::Hub { key, .. } = &node.kind {
            *counts.entry(relationship_key(&key.group)).or_default() += 1;
        }
    }
    counts.into_iter().collect()
}

/// The shortest chain of relationships between two nodes, found among the chips shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Connection {
    /// The chips of the chain, from one node to the other: each step is a node, the
    /// relationship's chip, and the next node.
    pub chips: Vec<usize>,
    /// The scene's lines the chain runs along.
    pub lines: Vec<usize>,
    /// How many relationships it crosses.
    pub steps: usize,
    pub coverage: Coverage,
}

/// What a search looked at, so a result says how far it reaches: "no connection" is only ever
/// "none among these", and a found one "the shortest among these".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Coverage {
    /// Node chips the search could walk: those shown.
    pub nodes: usize,
    /// Of them, nodes not expanded: their relationships were not looked at.
    pub closed: usize,
    /// Neighbours the "+K more" chips stand for, not drawn and so not looked at.
    pub undrawn: u64,
}

impl Coverage {
    /// Whether anything stands between the search and the whole graph.
    pub fn is_partial(&self) -> bool {
        self.closed > 0 || self.undrawn > 0
    }
}

/// What a search for a connection found.
#[derive(Debug, Clone, PartialEq)]
pub enum Search {
    Found(Connection),
    /// None among the chips shown.
    Unconnected(Coverage),
}

/// One step along a relationship: the node reached, the relationship's chip (none for a line
/// between two nodes), and the lines walked.
type Step = (usize, Option<usize>, Vec<usize>);

/// Each shown node's neighbours: `(neighbour, hub, lines)`, where a relationship joins its
/// owner to each node it reaches, and never two of those to each other (two people who work
/// at one company are joined through the company, not to each other).
fn neighbours(scene: &Scene, shown: &[bool]) -> HashMap<usize, Vec<Step>> {
    let mut adjacent: HashMap<usize, Vec<Step>> = HashMap::new();
    let is_node = |index: usize| matches!(scene.nodes[index].kind, SceneKind::Node { .. });
    let line_of: HashMap<(usize, usize), usize> = scene
        .edges
        .iter()
        .enumerate()
        .map(|(line, edge)| ((edge.from, edge.to), line))
        .collect();
    for (index, node) in scene.nodes.iter().enumerate() {
        if !shown[index] {
            continue;
        }
        match node.kind {
            SceneKind::Hub { .. } => {
                let Some(owner) = node.parent.filter(|owner| shown[*owner] && is_node(*owner))
                else {
                    continue;
                };
                let Some(&owning) = line_of.get(&(owner, index)) else {
                    continue;
                };
                for edge in scene
                    .edges
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.from == index)
                {
                    let (line, SceneEdge { to, .. }) = edge;
                    if shown[*to] && is_node(*to) {
                        adjacent.entry(owner).or_default().push((
                            *to,
                            Some(index),
                            vec![owning, line],
                        ));
                        adjacent.entry(*to).or_default().push((
                            owner,
                            Some(index),
                            vec![line, owning],
                        ));
                    }
                }
            }
            SceneKind::Node { .. } => {}
            _ => {}
        }
    }
    // A node joined to a node by a line of its own (a query's nodes sharing a row).
    for (line, edge) in scene.edges.iter().enumerate() {
        if shown[edge.from] && shown[edge.to] && is_node(edge.from) && is_node(edge.to) {
            adjacent
                .entry(edge.from)
                .or_default()
                .push((edge.to, None, vec![line]));
            adjacent
                .entry(edge.to)
                .or_default()
                .push((edge.from, None, vec![line]));
        }
    }
    adjacent
}

/// The shortest connection between nodes `a` and `b` among the chips `shown`, by relationships
/// crossed; of equal ones, the first found in the scene's order, so the same scene gives the
/// same path. Looks only at what is drawn: [`Search::Unconnected`] and a found path both carry
/// the [`Coverage`] they hold for.
pub fn connect(scene: &Scene, shown: &[bool], a: usize, b: usize) -> Search {
    let coverage = coverage(scene, shown);
    if a >= scene.nodes.len() || b >= scene.nodes.len() {
        return Search::Unconnected(coverage);
    }
    if a == b {
        return Search::Found(Connection {
            chips: vec![a],
            lines: Vec::new(),
            steps: 0,
            coverage,
        });
    }
    let adjacent = neighbours(scene, shown);
    let mut came: HashMap<usize, Step> = HashMap::new();
    let mut queue = VecDeque::from([a]);
    let mut seen: HashSet<usize> = HashSet::from([a]);
    while let Some(at) = queue.pop_front() {
        if at == b {
            break;
        }
        for (next, hub, lines) in adjacent.get(&at).into_iter().flatten() {
            if seen.insert(*next) {
                came.insert(*next, (at, *hub, lines.clone()));
                queue.push_back(*next);
            }
        }
    }
    if !came.contains_key(&b) {
        return Search::Unconnected(coverage);
    }
    let mut chips = vec![b];
    let mut lines: Vec<usize> = Vec::new();
    let mut steps = 0;
    let mut at = b;
    while at != a {
        let (from, hub, along) = &came[&at];
        if let Some(hub) = hub {
            chips.push(*hub);
        }
        chips.push(*from);
        lines.extend(along.iter().copied());
        steps += 1;
        at = *from;
    }
    chips.reverse();
    lines.sort_unstable();
    lines.dedup();
    Search::Found(Connection {
        chips,
        lines,
        steps,
        coverage,
    })
}

/// What a search over the chips shown could and could not look at.
pub fn coverage(scene: &Scene, shown: &[bool]) -> Coverage {
    let mut coverage = Coverage::default();
    for (index, node) in scene.nodes.iter().enumerate() {
        if !shown.get(index).copied().unwrap_or(false) {
            continue;
        }
        match &node.kind {
            SceneKind::Node { expanded, .. } => {
                coverage.nodes += 1;
                if !expanded {
                    coverage.closed += 1;
                }
            }
            SceneKind::More { hidden, .. } => coverage.undrawn += hidden,
            _ => {}
        }
    }
    coverage
}

// ---- comparison of two commits ----

/// One relationship, by its edge type and the keys of its two ends.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Link {
    pub edge: String,
    pub from: String,
    pub to: String,
}

/// The relationships that differ between two commits, as the server's diff of them says
/// (`GET /diff`): net, so a relationship added and taken back between them is in neither.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    /// In the later commit, not in the earlier.
    pub added: BTreeSet<Link>,
    /// In the earlier commit, not in the later.
    pub removed: BTreeSet<Link>,
    /// Entity changes read from the diff, of any kind.
    pub read: usize,
    /// The diff has more pages than were read: a relationship not named here may have changed.
    pub partial: bool,
}

impl Changes {
    /// Folds one page of a diff in. `from` is the earlier commit, `to` the later: an inserted
    /// edge is in `to` alone, a deleted one in `from` alone, and an edge whose ends moved is
    /// the one at its old ends gone and the one at its new ends added.
    pub fn read_page(&mut self, changes: &[graph_client::api::EntityChangeOutput]) {
        use graph_client::api::{ChangeOp, EntityKind};
        let ends = |image: &Option<graph_client::api::ChangeImageOutput>| {
            let value = image.as_ref()?.endpoints.as_ref()?;
            let text = |key: &str| match value.get(key)? {
                serde_json::Value::String(s) => Some(s.clone()),
                other => Some(other.to_string()),
            };
            Some((text("from")?, text("to")?))
        };
        for change in changes {
            self.read += 1;
            if change.kind != EntityKind::Edge {
                continue;
            }
            let link = |(from, to): (String, String)| Link {
                edge: change.entity_type.name.clone(),
                from,
                to,
            };
            let (before, after) = (ends(&change.before), ends(&change.after));
            match change.op {
                ChangeOp::Insert => self.added.extend(after.map(link)),
                ChangeOp::Delete => self.removed.extend(before.map(link)),
                _ if before != after => {
                    self.removed.extend(before.map(link));
                    self.added.extend(after.map(link));
                }
                _ => {}
            }
        }
        // An edge added and deleted in the range is in neither.
        let both: Vec<Link> = self.added.intersection(&self.removed).cloned().collect();
        for link in both {
            self.added.remove(&link);
            self.removed.remove(&link);
        }
    }
}

/// How a chip or line differs between the two commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mark {
    /// Reached by a relationship the later commit has and the earlier does not.
    Added,
    /// A ghost: reached by a relationship the earlier commit had and the later does not.
    Removed,
    /// A relationship chip whose neighbours changed, which shows nothing of them while closed.
    Changed,
}

/// A relationship a change touches, from the drawn node that owns one end: the node's place, the
/// group, the node at the other end, how it changed, and the change.
type Touched<'a> = (usize, RelationshipGroup, NodeRef, Mark, (Mark, &'a Link));

/// A scene with the comparison drawn into it.
#[derive(Debug, Default)]
pub struct Compared {
    pub scene: Scene,
    /// Each chip's mark, by its place in `scene`.
    pub chip_marks: Vec<Option<Mark>>,
    /// Each line's mark, by its place in `scene.edges`.
    pub line_marks: Vec<Option<Mark>>,
    pub tally: Tally,
}

/// What a comparison found, and what it could not draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    /// Relationships added and gone that are drawn as lines.
    pub added: usize,
    pub removed: usize,
    /// Changed relationships of nodes drawn that the scene shows nothing of: a relationship
    /// closed, or whose neighbour is behind "+K more".
    pub unseen: usize,
}

/// `scene` with `changes` marked in it. Each relationship the diff names, between two nodes of
/// which one is drawn expanded, is a line of the scene: marked [`Mark::Added`] where it is
/// there already, and added as a [`Mark::Removed`] ghost where it is not (a gone relationship
/// leaves nothing in the later commit to draw). One whose relationship chip is closed marks the
/// chip [`Mark::Changed`], and one behind "+K more" counts in [`Tally::unseen`].
/// `label_of` names a ghost's node.
pub fn compare(
    scene: Scene,
    changes: &Changes,
    schema: &SchemaModel,
    label_of: &dyn Fn(&NodeRef) -> Option<String>,
) -> Compared {
    let mut nodes = scene.nodes;
    let mut edges = scene.edges;
    let mut chip_marks: Vec<Option<Mark>> = vec![None; nodes.len()];
    let mut line_marks: Vec<Option<Mark>> = vec![None; edges.len()];
    let mut tally = Tally::default();
    let mut by_id: HashMap<SceneId, usize> = nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.clone(), index))
        .collect();
    let drawn_lines: HashMap<(usize, usize), usize> = edges
        .iter()
        .enumerate()
        .map(|(line, edge)| ((edge.from, edge.to), line))
        .collect();
    let mut drawn_lines = drawn_lines;

    // Each drawn node's relationships a change touches: (owner, group, neighbour, mark). The
    // chips are looked up by key, so a diff of thousands names its nodes without a walk of the
    // scene for each.
    let mut by_key: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, node) in nodes.iter().enumerate() {
        if let SceneKind::Node { node, .. } = &node.kind {
            by_key.entry(node.id.as_str()).or_default().push(index);
        }
    }
    let mut touched: Vec<Touched> = Vec::new();
    for (links, mark) in [
        (&changes.added, Mark::Added),
        (&changes.removed, Mark::Removed),
    ] {
        for link in links {
            for (end, other) in [(&link.from, &link.to), (&link.to, &link.from)] {
                for &index in by_key.get(end.as_str()).into_iter().flatten() {
                    let SceneKind::Node { node: owner, .. } = &nodes[index].kind else {
                        continue;
                    };
                    for group in schema.relationships_of(&owner.type_name) {
                        let ours = match group.direction {
                            Direction::Outgoing => end == &link.from,
                            Direction::Incoming => end == &link.to,
                        };
                        if group.edge == link.edge && ours {
                            touched.push((
                                index,
                                group.clone(),
                                NodeRef::new(group.other_type.clone(), other.clone()),
                                mark,
                                (mark, link),
                            ));
                        }
                    }
                }
            }
        }
    }

    // A relationship is seen once, from whichever end draws it; one that touches a drawn node
    // and is drawn from neither end is counted as unseen.
    let in_view: HashSet<(Mark, &Link)> = touched.iter().map(|t| t.4).collect();
    let mut seen: HashSet<(Mark, &Link)> = HashSet::new();
    for (owner, group, neighbour, mark, link) in touched {
        let SceneKind::Node {
            node: owner_node,
            expanded,
            ..
        } = nodes[owner].kind.clone()
        else {
            continue;
        };
        let key = GroupKey::new(owner_node.clone(), group.clone());
        let hub = by_id.get(&SceneId::Hub(key.clone())).copied();
        let hub = match hub {
            Some(hub) => hub,
            // Taken away, a node's last relationship of a kind leaves no chip in the later
            // commit: it is a ghost of the node's expansion.
            None if mark == Mark::Removed && expanded => {
                let label = format!("{} {} · gone", group.direction.arrow(), group.edge);
                let index = nodes.len();
                nodes.push(SceneNode {
                    id: SceneId::Hub(key.clone()),
                    kind: SceneKind::Hub {
                        key: key.clone(),
                        count: Some(0),
                        open: true,
                    },
                    label,
                    color_key: group.edge.clone(),
                    parent: Some(owner),
                    path: None,
                });
                chip_marks.push(Some(Mark::Removed));
                by_id.insert(SceneId::Hub(key.clone()), index);
                drawn_lines.insert((owner, index), edges.len());
                edges.push(SceneEdge {
                    from: owner,
                    to: index,
                });
                line_marks.push(Some(Mark::Removed));
                index
            }
            None => continue,
        };
        let open = matches!(nodes[hub].kind, SceneKind::Hub { open: true, .. });
        let id = SceneId::Node(neighbour.clone());
        match (by_id.get(&id).copied(), mark) {
            (Some(at), Mark::Added) => match drawn_lines.get(&(hub, at)) {
                Some(&line) => {
                    line_marks[line] = Some(Mark::Added);
                    chip_marks[at] = Some(Mark::Added);
                    tally.added += 1;
                    seen.insert(link);
                }
                None => {
                    chip_marks[hub].get_or_insert(Mark::Changed);
                }
            },
            (Some(at), _) => {
                // A gone relationship to a node the later commit draws elsewhere: a line to it.
                let line = *drawn_lines.entry((hub, at)).or_insert_with(|| {
                    edges.push(SceneEdge { from: hub, to: at });
                    line_marks.push(None);
                    edges.len() - 1
                });
                if line_marks[line].is_none() {
                    line_marks[line] = Some(Mark::Removed);
                    tally.removed += 1;
                }
                seen.insert(link);
            }
            (None, Mark::Removed) if open => {
                let label = label_of(&neighbour).unwrap_or_else(|| neighbour.id.clone());
                let index = nodes.len();
                nodes.push(SceneNode {
                    id: id.clone(),
                    kind: SceneKind::Node {
                        node: neighbour.clone(),
                        root: false,
                        expanded: false,
                    },
                    label,
                    color_key: neighbour.type_name.clone(),
                    parent: Some(hub),
                    path: None,
                });
                chip_marks.push(Some(Mark::Removed));
                by_id.insert(id, index);
                drawn_lines.insert((hub, index), edges.len());
                edges.push(SceneEdge {
                    from: hub,
                    to: index,
                });
                line_marks.push(Some(Mark::Removed));
                tally.removed += 1;
                seen.insert(link);
            }
            _ => {
                // Closed, or behind "+K more": say so on the chip.
                chip_marks[hub].get_or_insert(Mark::Changed);
            }
        }
    }
    tally.unseen = in_view.difference(&seen).count();
    Compared {
        scene: Scene {
            nodes,
            edges,
            capped: scene.capped,
            cap: scene.cap,
        },
        chip_marks,
        line_marks,
        tally,
    }
}

/// A comparison's marks by what they mark, so they hold across layouts: the scene's places
/// change as chips come and go, the chips' ids do not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    pub chips: HashMap<SceneId, Mark>,
    pub lines: HashMap<(SceneId, SceneId), Mark>,
    pub tally: Tally,
}

impl Compared {
    /// The marks by id.
    pub fn marks(&self) -> Marks {
        let id = |index: usize| self.scene.nodes[index].id.clone();
        Marks {
            tally: self.tally,
            chips: self
                .chip_marks
                .iter()
                .enumerate()
                .filter_map(|(index, mark)| Some((id(index), (*mark)?)))
                .collect(),
            lines: self
                .line_marks
                .iter()
                .enumerate()
                .filter_map(|(line, mark)| {
                    let edge = &self.scene.edges[line];
                    Some(((id(edge.from), id(edge.to)), (*mark)?))
                })
                .collect(),
        }
    }
}

// ---- what is on, and what it comes to ----

/// The lenses that are on, by chip id so they hold as the scene changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lenses {
    /// Only this chip's neighbourhood is shown.
    pub isolated: Option<SceneId>,
    /// Relationships (by [`relationship_key`]) filtered out.
    pub hidden_relationships: BTreeSet<String>,
    /// The two nodes a connection is looked for between.
    pub connection: Option<(SceneId, SceneId)>,
}

/// What the lenses come to on one scene: read by the painter, the hit test and the summary.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resolved {
    /// The chips shown, by place in the scene; empty when every chip is.
    pub shown: Vec<bool>,
    /// How many chips are shown, and how many nodes among them.
    pub shown_chips: usize,
    pub shown_nodes: usize,
    pub total_nodes: usize,
    /// The connection searched for, when one is.
    pub search: Option<Search>,
    /// A connection's chips and lines, for the painter.
    pub on_path: HashSet<usize>,
    pub path_lines: HashSet<usize>,
    /// A comparison's marks by place.
    pub chip_marks: Vec<Option<Mark>>,
    pub line_marks: Vec<Option<Mark>>,
    /// The isolated chip is no longer drawn, or an end of the connection: the lens is dropped.
    pub lost: LensesLost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LensesLost {
    pub isolation: bool,
    pub connection: bool,
}

impl Resolved {
    /// Whether a chip is shown.
    pub fn is_shown(&self, index: usize) -> bool {
        self.shown.get(index).copied().unwrap_or(true)
    }

    pub fn hides_any(&self) -> bool {
        !self.shown.is_empty() && self.shown.iter().any(|shown| !shown)
    }
}

/// Reads `lenses` and `marks` off `scene`: isolating and filtering together show a chip only if
/// both do; a connection is then looked for among those, which is how its answer says "shown".
pub fn resolve(scene: &Scene, lenses: &Lenses, marks: &Marks) -> Resolved {
    let ids: HashMap<&SceneId, usize> = scene.indices();
    let mut resolved = Resolved {
        total_nodes: scene
            .nodes
            .iter()
            .filter(|node| matches!(node.kind, SceneKind::Node { .. }))
            .count(),
        ..Resolved::default()
    };
    let mut shown: Option<Vec<bool>> = None;
    let and = |shown: &mut Option<Vec<bool>>, mask: Vec<bool>| match shown {
        Some(shown) => shown.iter_mut().zip(mask).for_each(|(a, b)| *a &= b),
        None => *shown = Some(mask),
    };
    if let Some(id) = &lenses.isolated {
        match ids.get(id) {
            Some(&focus) => and(&mut shown, neighbourhood(scene, focus)),
            None => resolved.lost.isolation = true,
        }
    }
    if !lenses.hidden_relationships.is_empty() {
        and(&mut shown, through(scene, &lenses.hidden_relationships));
    }
    let everything = vec![true; scene.nodes.len()];
    if let Some((a, b)) = &lenses.connection {
        match (ids.get(a), ids.get(b)) {
            (Some(&a), Some(&b)) => {
                let search = connect(scene, shown.as_deref().unwrap_or(&everything), a, b);
                if let Search::Found(found) = &search {
                    resolved.on_path = found.chips.iter().copied().collect();
                    resolved.path_lines = found.lines.iter().copied().collect();
                }
                resolved.search = Some(search);
            }
            _ => resolved.lost.connection = true,
        }
    }
    let shown_all = shown.unwrap_or_else(|| everything.clone());
    resolved.shown_chips = shown_all.iter().filter(|shown| **shown).count();
    resolved.shown_nodes = scene
        .nodes
        .iter()
        .zip(&shown_all)
        .filter(|(node, shown)| **shown && matches!(node.kind, SceneKind::Node { .. }))
        .count();
    if shown_all.iter().any(|shown| !shown) {
        resolved.shown = shown_all;
    }
    resolved.chip_marks = scene
        .nodes
        .iter()
        .map(|node| marks.chips.get(&node.id).copied())
        .collect();
    resolved.line_marks = scene
        .edges
        .iter()
        .map(|edge| {
            marks
                .lines
                .get(&(
                    scene.nodes[edge.from].id.clone(),
                    scene.nodes[edge.to].id.clone(),
                ))
                .copied()
        })
        .collect();
    resolved
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use graph_store::{GroupKey, NodeRef};

    fn group(edge: &str, direction: Direction, other: &str) -> RelationshipGroup {
        RelationshipGroup {
            edge: edge.into(),
            direction,
            other_type: other.into(),
        }
    }

    fn node(name: &str, parent: Option<usize>, root: bool, expanded: bool) -> SceneNode {
        let node = NodeRef::new("Person", name);
        SceneNode {
            id: SceneId::Node(node.clone()),
            kind: SceneKind::Node {
                node,
                root,
                expanded,
            },
            label: name.into(),
            color_key: "Person".into(),
            parent,
            path: None,
        }
    }

    fn hub(owner: &str, edge: &str, direction: Direction, parent: usize, count: u64) -> SceneNode {
        let key = GroupKey::new(
            NodeRef::new("Person", owner),
            group(edge, direction, "Person"),
        );
        SceneNode {
            id: SceneId::Hub(key.clone()),
            kind: SceneKind::Hub {
                key,
                count: Some(count),
                open: true,
            },
            label: format!("{edge} · {count}"),
            color_key: edge.into(),
            parent: Some(parent),
            path: None,
        }
    }

    /// ada -Knows-> bo, cy; bo -Knows-> di; ed alone (a second root-less node under ada's
    /// WorksAt hub).
    ///
    /// 0 ada  1 Knows(ada)  2 bo  3 cy  4 Knows(bo)  5 di  6 WorksAt(ada)  7 ed  8 more
    pub(crate) fn scene() -> Scene {
        let nodes = vec![
            node("ada", None, true, true),
            hub("ada", "Knows", Direction::Outgoing, 0, 2),
            node("bo", Some(1), false, true),
            node("cy", Some(1), false, false),
            hub("bo", "Knows", Direction::Outgoing, 2, 1),
            node("di", Some(4), false, false),
            hub("ada", "WorksAt", Direction::Outgoing, 0, 3),
            node("ed", Some(6), false, false),
            SceneNode {
                id: SceneId::More(GroupKey::new(
                    NodeRef::new("Person", "ada"),
                    group("WorksAt", Direction::Outgoing, "Person"),
                )),
                kind: SceneKind::More {
                    key: GroupKey::new(
                        NodeRef::new("Person", "ada"),
                        group("WorksAt", Direction::Outgoing, "Person"),
                    ),
                    hidden: 2,
                    note: None,
                },
                label: "+2 more".into(),
                color_key: "WorksAt".into(),
                parent: Some(6),
                path: None,
            },
        ];
        let edges = [
            (0, 1),
            (1, 2),
            (1, 3),
            (2, 4),
            (4, 5),
            (0, 6),
            (6, 7),
            (6, 8),
        ]
        .into_iter()
        .map(|(from, to)| SceneEdge { from, to })
        .collect();
        Scene {
            nodes,
            edges,
            capped: None,
            cap: 100,
        }
    }

    fn shown_names(scene: &Scene, shown: &[bool]) -> Vec<String> {
        scene
            .nodes
            .iter()
            .zip(shown)
            .filter(|(_, shown)| **shown)
            .map(|(node, _)| node.label.clone())
            .collect()
    }

    #[test]
    fn isolating_a_node_keeps_its_relationships_and_their_neighbours() {
        let scene = scene();
        let shown = neighbourhood(&scene, 2);
        // bo: its parent relationship and everything on it, its own relationship and di.
        assert_eq!(
            shown_names(&scene, &shown),
            ["ada", "Knows · 2", "bo", "cy", "Knows · 1", "di"]
        );
        // ada's other relationship is not bo's.
        assert!(!shown[6] && !shown[7]);
    }

    #[test]
    fn isolating_a_relationship_keeps_its_owner_and_neighbours() {
        let scene = scene();
        let shown = neighbourhood(&scene, 6);
        assert_eq!(
            shown_names(&scene, &shown),
            ["ada", "WorksAt · 3", "ed", "+2 more"]
        );
    }

    #[test]
    fn hiding_a_relationship_hides_what_only_it_reaches() {
        let scene = scene();
        let hidden = BTreeSet::from(["out:Knows".to_owned()]);
        let shown = through(&scene, &hidden);
        assert_eq!(
            shown_names(&scene, &shown),
            ["ada", "WorksAt · 3", "ed", "+2 more"]
        );
        assert!(through(&scene, &BTreeSet::new()).iter().all(|shown| *shown));
    }

    #[test]
    fn a_node_another_relationship_reaches_stays() {
        let mut scene = scene();
        // ed is also reached through bo's relationship (a second way to it).
        scene.edges.push(SceneEdge { from: 4, to: 7 });
        let hidden = BTreeSet::from(["out:WorksAt".to_owned()]);
        let shown = through(&scene, &hidden);
        assert!(shown[7], "reached through Knows too");
        assert!(!shown[6] && !shown[8]);
    }

    #[test]
    fn a_scene_without_a_root_has_nothing_to_filter() {
        let mut scene = scene();
        if let SceneKind::Node { root, .. } = &mut scene.nodes[0].kind {
            *root = false;
        }
        let hidden = BTreeSet::from(["out:Knows".to_owned()]);
        assert!(through(&scene, &hidden).iter().all(|shown| *shown));
    }

    #[test]
    fn the_connection_is_the_shortest_through_relationships_not_siblings() {
        let scene = scene();
        let all = vec![true; scene.nodes.len()];
        let Search::Found(found) = connect(&scene, &all, 5, 3) else {
            panic!("di reaches cy through bo and ada");
        };
        // di <- bo <- ada -> cy: three relationships.
        assert_eq!(found.steps, 3);
        assert_eq!(found.chips.first(), Some(&5));
        assert_eq!(found.chips.last(), Some(&3));
        // Two neighbours of one relationship are joined through its owner: bo and cy are two
        // steps apart, not one.
        let Search::Found(siblings) = connect(&scene, &all, 2, 3) else {
            panic!("bo and cy share ada");
        };
        assert_eq!(siblings.steps, 2);
        assert!(siblings.chips.contains(&0), "through ada");
        // The chain's lines run along ada's relationship to both.
        assert_eq!(siblings.lines, vec![0, 1, 2]);
    }

    #[test]
    fn a_connection_is_the_same_each_time() {
        let scene = scene();
        let all = vec![true; scene.nodes.len()];
        assert_eq!(connect(&scene, &all, 5, 7), connect(&scene, &all, 5, 7));
    }

    #[test]
    fn no_connection_says_what_was_looked_at() {
        let mut scene = scene();
        scene.nodes.push(node("zed", None, false, false));
        let all = vec![true; scene.nodes.len()];
        let Search::Unconnected(coverage) = connect(&scene, &all, 0, 9) else {
            panic!("zed is joined to nothing");
        };
        // Six nodes drawn; the four not expanded; two more behind "+2 more".
        assert_eq!(coverage.nodes, 6);
        assert_eq!(coverage.closed, 4);
        assert_eq!(coverage.undrawn, 2);
        assert!(coverage.is_partial());
    }

    #[test]
    fn a_connection_stays_among_the_chips_shown() {
        let scene = scene();
        let mut shown = vec![true; scene.nodes.len()];
        shown[1] = false; // ada's Knows is filtered out
        let Search::Unconnected(coverage) = connect(&scene, &shown, 0, 5) else {
            panic!("the only way is through the hidden relationship");
        };
        assert_eq!(coverage.nodes, 5);
    }

    fn changes(added: &[(&str, &str, &str)], removed: &[(&str, &str, &str)]) -> Changes {
        let link = |(edge, from, to): &(&str, &str, &str)| Link {
            edge: (*edge).into(),
            from: (*from).into(),
            to: (*to).into(),
        };
        Changes {
            added: added.iter().map(link).collect(),
            removed: removed.iter().map(link).collect(),
            read: added.len() + removed.len(),
            partial: false,
        }
    }

    fn schema() -> SchemaModel {
        SchemaModel::parse(
            "node Person {\n  slug: String @key\n}\nedge Knows: Person -> Person\nedge WorksAt: Person -> Person\n",
        )
        .expect("the schema compiles")
    }

    #[test]
    fn an_added_relationship_marks_its_line_and_chip() {
        let compared = compare(
            scene(),
            &changes(&[("Knows", "ada", "cy")], &[]),
            &schema(),
            &|_| None,
        );
        assert_eq!(
            compared.tally,
            Tally {
                added: 1,
                removed: 0,
                unseen: 0
            }
        );
        assert_eq!(compared.chip_marks[3], Some(Mark::Added));
        assert_eq!(compared.line_marks[2], Some(Mark::Added));
        assert_eq!(
            compared.scene.nodes.len(),
            scene().nodes.len(),
            "nothing added to draw"
        );
    }

    #[test]
    fn a_gone_relationship_is_a_ghost_under_its_open_relationship() {
        let compared = compare(
            scene(),
            &changes(&[], &[("Knows", "ada", "fay")]),
            &schema(),
            &|node| (node.id == "fay").then(|| "Fay".to_owned()),
        );
        assert_eq!(compared.tally.removed, 1);
        let ghost = compared.scene.nodes.last().expect("a ghost");
        assert_eq!(ghost.label, "Fay");
        assert_eq!(ghost.parent, Some(1), "under ada's Knows");
        assert_eq!(compared.chip_marks.last(), Some(&Some(Mark::Removed)));
        assert_eq!(compared.line_marks.last(), Some(&Some(Mark::Removed)));
    }

    #[test]
    fn the_last_gone_relationship_of_a_kind_leaves_a_ghost_relationship() {
        // bo -WorksAt-> gus: bo has no WorksAt chip now, as bo is open and none is left.
        let compared = compare(
            scene(),
            &changes(&[], &[("WorksAt", "bo", "gus")]),
            &schema(),
            &|_| None,
        );
        assert_eq!(compared.tally.removed, 1);
        let count = compared.scene.nodes.len();
        assert_eq!(
            count,
            scene().nodes.len() + 2,
            "a ghost relationship and its node"
        );
        assert!(matches!(
            compared.scene.nodes[count - 2].kind,
            SceneKind::Hub { .. }
        ));
        assert_eq!(compared.scene.nodes[count - 2].parent, Some(2));
        assert_eq!(compared.scene.nodes[count - 1].label, "gus");
    }

    #[test]
    fn a_relationship_shown_nowhere_is_counted_not_drawn() {
        // cy is not expanded, so a change at cy has nowhere to be drawn; ada's WorksAt change
        // to a node behind "+2 more" is counted too.
        let compared = compare(
            scene(),
            &changes(&[("Knows", "cy", "ed"), ("WorksAt", "ada", "hal")], &[]),
            &schema(),
            &|_| None,
        );
        assert_eq!(
            compared.tally,
            Tally {
                added: 0,
                removed: 0,
                unseen: 2
            }
        );
        assert_eq!(
            compared.chip_marks[6],
            Some(Mark::Changed),
            "ada's WorksAt names it"
        );
    }

    #[test]
    fn an_edge_added_and_deleted_in_a_range_is_in_neither() {
        use graph_client::api::{
            ChangeImageOutput, ChangeOp, ChangeTypeOutput, EntityChangeOutput, EntityKind,
        };
        let edge = |op, from: &str, to: &str| {
            EntityChangeOutput {
                kind: EntityKind::Edge,
                entity_type: ChangeTypeOutput {
                    id: "t".into(),
                    name: "Knows".into(),
                },
                id: "e".into(),
                op,
                before: None,
                after: None,
            }
            .with_ends(op, from, to)
        };
        let mut changes = Changes::default();
        changes.read_page(&[
            edge(ChangeOp::Insert, "ada", "bo"),
            edge(ChangeOp::Delete, "ada", "cy"),
            edge(ChangeOp::Insert, "x", "y"),
            edge(ChangeOp::Delete, "x", "y"),
        ]);
        assert_eq!(changes.read, 4);
        assert_eq!(changes.added.len(), 1);
        assert_eq!(changes.removed.len(), 1);
        let _ = ChangeImageOutput {
            properties: Default::default(),
            endpoints: None,
        };
    }

    trait WithEnds {
        fn with_ends(self, op: graph_client::api::ChangeOp, from: &str, to: &str) -> Self;
    }

    impl WithEnds for graph_client::api::EntityChangeOutput {
        fn with_ends(mut self, op: graph_client::api::ChangeOp, from: &str, to: &str) -> Self {
            let image = Some(graph_client::api::ChangeImageOutput {
                properties: Default::default(),
                endpoints: Some(serde_json::json!({ "from": from, "to": to })),
            });
            match op {
                graph_client::api::ChangeOp::Delete => self.before = image,
                _ => self.after = image,
            }
            self
        }
    }

    #[test]
    fn an_edge_whose_ends_moved_is_gone_at_the_old_ends_and_added_at_the_new() {
        use graph_client::api::{
            ChangeImageOutput, ChangeOp, ChangeTypeOutput, EntityChangeOutput, EntityKind,
        };
        let image = |from: &str, to: &str| {
            Some(ChangeImageOutput {
                properties: Default::default(),
                endpoints: Some(serde_json::json!({ "from": from, "to": to })),
            })
        };
        let mut changes = Changes::default();
        changes.read_page(&[EntityChangeOutput {
            kind: EntityKind::Edge,
            entity_type: ChangeTypeOutput {
                id: "t".into(),
                name: "WorksAt".into(),
            },
            id: "e".into(),
            op: ChangeOp::Update,
            before: image("ada", "acme"),
            after: image("ada", "beta"),
        }]);
        assert_eq!(
            changes.added.iter().next().map(|l| l.to.as_str()),
            Some("beta")
        );
        assert_eq!(
            changes.removed.iter().next().map(|l| l.to.as_str()),
            Some("acme")
        );
    }
}
