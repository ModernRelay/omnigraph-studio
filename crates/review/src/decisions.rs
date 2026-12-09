//! A review's decisions (spec 054): the leaves a person decides, the draft of what they did,
//! the rules that keep a draft a graph, and what the footer's one action does with it.
//!
//! An undecided change is merged: review is finding the exceptions. Nothing here writes. A
//! rejected leaf, and a conflict's, is undone on the branch before the merge
//! (`graph_store::fixes::undo_queries`), which merges as the target holds it because a merge
//! compares whole rows with the merge base.

use std::collections::{HashMap, HashSet, VecDeque};

use gq_language::{Property, ScalarKind, SchemaModel};
use graph_store::{EntityGroups, FoldedChanges, NetChange, UndoPart};

/// What of a change a leaf is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Part {
    /// The entity, whole: an added or removed node, a relationship, or a changed node whose only
    /// change is bookkeeping.
    Whole,
    /// One changed property of a changed node.
    Property(String),
}

/// What a decision is kept by across a read of the review again: the change as read
/// (`mark_of`, its entity and what its change does) and the part, hashed together into one
/// word as the mark itself is, so a draft of 80,000 decisions is set and read without a string
/// copied or compared (spec 054, Big branches). An entity changed again since is open again.
pub(crate) type LeafKey = u64;

/// The key of the leaf `part` of a change whose mark is `mark`.
fn leaf_key(mark: u64, part: &Part) -> LeafKey {
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};
    let mut hasher = DefaultHasher::new();
    mark.hash(&mut hasher);
    part.hash(&mut hasher);
    hasher.finish()
}

/// The smallest change a person decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Leaf {
    /// Its change, in `FoldedChanges::changes`.
    pub change: usize,
    pub part: Part,
}

/// Names (without case and `_`) of a `DateTime` property a writer sets with every edit: it
/// follows its entity and is not decided alone. A table, as a node's default label property is,
/// until the schema can say so (E65).
pub(crate) const BOOKKEEPING: &[&str] = &[
    "updatedat",
    "modifiedat",
    "lastmodified",
    "lastmodifiedat",
    "lastupdated",
    "lastupdatedat",
    "editedat",
];

/// Whether `property` is bookkeeping ([`BOOKKEEPING`]).
pub(crate) fn is_bookkeeping(property: &Property) -> bool {
    if property.kind != ScalarKind::DateTime || property.list {
        return false;
    }
    let name: String = property
        .name
        .chars()
        .filter(|c| *c != '_')
        .flat_map(char::to_lowercase)
        .collect();
    BOOKKEEPING.contains(&name.as_str())
}

/// A review's leaves and how they hang together: by change, by group, and the dependencies
/// between them that keep a decided draft a graph.
///
/// Every dependency is of one shape: rejecting one leaf rejects another (`rejects`), so for the
/// second to land the first must land too (`needs`, the reverse). A relationship the branch added
/// needs each end the branch added; restoring one it removed needs each end it removed restored;
/// an edge of a one-target type cannot come back while another from the same source stays.
#[derive(Debug, Clone, Default)]
pub(crate) struct Leaves {
    pub leaves: Vec<Leaf>,
    keys: Vec<LeafKey>,
    /// Each change's leaves.
    of_change: Vec<Vec<usize>>,
    /// Each group's leaves: its own change's, then the relationships reviewed on it.
    of_group: Vec<Vec<usize>>,
    /// Each change's bookkeeping properties that changed: set back with the change when every
    /// other leaf of it is undone.
    bookkeeping: Vec<Vec<String>>,
    /// `rejects[a]`: the leaves rejecting `a` rejects too.
    rejects: Vec<Vec<usize>>,
    /// `needs[b]`: the leaves that must land for `b` to land (`rejects` reversed).
    needs: Vec<Vec<usize>>,
}

impl Leaves {
    /// The leaves of `folded`, grouped as `groups` groups them; `marks` keeps each change's
    /// decisions across reads. Without a schema a changed node is one leaf.
    pub(crate) fn new(
        folded: &FoldedChanges,
        groups: &EntityGroups,
        schema: Option<&SchemaModel>,
        marks: &[u64],
    ) -> Self {
        let mut this = Leaves {
            of_change: vec![Vec::new(); folded.changes.len()],
            bookkeeping: vec![Vec::new(); folded.changes.len()],
            ..Default::default()
        };
        for (ix, change) in folded.changes.iter().enumerate() {
            let Some(net) = change.net() else { continue };
            let mut parts = Vec::new();
            let node = schema
                .filter(|_| !change.is_edge())
                .and_then(|schema| schema.node(&change.type_name));
            match (net, node) {
                (NetChange::Changed, Some(node)) => {
                    let order: Vec<String> =
                        node.properties.iter().map(|p| p.name.clone()).collect();
                    for diff in change.property_diffs(&order) {
                        if node.key.as_deref() == Some(diff.name.as_str()) {
                            continue;
                        }
                        match node.property(&diff.name) {
                            Some(property) if is_bookkeeping(property) => {
                                this.bookkeeping[ix].push(diff.name)
                            }
                            _ => parts.push(Part::Property(diff.name)),
                        }
                    }
                    if parts.is_empty() {
                        parts.push(Part::Whole);
                    }
                }
                _ => parts.push(Part::Whole),
            }
            for part in parts {
                let at = this.leaves.len();
                this.keys
                    .push(leaf_key(marks.get(ix).copied().unwrap_or_default(), &part));
                this.leaves.push(Leaf { change: ix, part });
                this.of_change[ix].push(at);
            }
        }
        this.rejects = vec![Vec::new(); this.leaves.len()];
        this.needs = vec![Vec::new(); this.leaves.len()];
        for group in &groups.groups {
            let own: Vec<usize> = group
                .changes()
                .flat_map(|change| this.of_change[change].iter().copied())
                .collect();
            this.of_group.push(own);
        }
        this.relate_ends(folded, schema);
        this.relate_one_target(folded, schema);
        this
    }

    /// Each relationship and the nodes at its ends, from the ends its images name, whatever
    /// group the outline shows it in: an end the branch added is needed by a relationship that
    /// ends there now (one added, or moved there), and an end the branch removed comes back with
    /// a relationship that ended there before (one removed, or moved away).
    fn relate_ends(&mut self, folded: &FoldedChanges, schema: Option<&SchemaModel>) {
        let mut nodes: HashMap<(&str, &str), usize> = HashMap::new();
        let mut by_id: HashMap<&str, Vec<usize>> = HashMap::new();
        for (ix, change) in folded.changes.iter().enumerate() {
            if !change.is_edge() {
                nodes.insert((change.type_name.as_str(), change.id.as_str()), ix);
                by_id.entry(change.id.as_str()).or_default().push(ix);
            }
        }
        // A node change at an end: by its type when the schema names it, else by an id only one
        // changed node holds.
        let end = |id: &str, type_name: Option<&str>| match type_name {
            Some(type_name) => nodes.get(&(type_name, id)).copied(),
            None => match by_id.get(id).map(Vec::as_slice) {
                Some([one]) => Some(*one),
                _ => None,
            },
        };
        let mut pairs = Vec::new();
        for (ix, change) in folded.changes.iter().enumerate() {
            if !change.is_edge() {
                continue;
            }
            let Some(&edge) = self.of_change[ix].first() else {
                continue;
            };
            let types = schema
                .and_then(|schema| schema.edge(&change.type_name))
                .map(|edge| (edge.from.as_str(), edge.to.as_str()));
            let ends = |image: Option<&graph_client::api::ChangeImageOutput>| {
                image
                    .and_then(|image| image.endpoints.as_ref())
                    .and_then(|ends| {
                        let text = |key: &str| {
                            ends.get(key).map(|value| match value {
                                serde_json::Value::String(s) => s.clone(),
                                other => other.to_string(),
                            })
                        };
                        Some((text("from")?, text("to")?))
                    })
            };
            let node_leaf = |node: usize, this: &Self| this.of_change[node].first().copied();
            if let Some((from, to)) = ends(change.after.as_ref()) {
                for (id, type_name) in [(from, types.map(|t| t.0)), (to, types.map(|t| t.1))] {
                    if let Some(node) = end(&id, type_name)
                        && folded.changes[node].net() == Some(NetChange::Added)
                        && let Some(node) = node_leaf(node, self)
                    {
                        pairs.push((node, edge));
                    }
                }
            }
            if let Some((from, to)) = ends(change.before.as_ref()) {
                for (id, type_name) in [(from, types.map(|t| t.0)), (to, types.map(|t| t.1))] {
                    if let Some(node) = end(&id, type_name)
                        && folded.changes[node].net() == Some(NetChange::Removed)
                        && let Some(node) = node_leaf(node, self)
                    {
                        pairs.push((edge, node));
                    }
                }
            }
        }
        for (from, to) in pairs {
            self.reject_implies(from, to);
        }
    }

    /// A one-target relationship (`@card(..1)`) the branch removed cannot come back while one
    /// it added from the same source stays: paired by type and source across the fold, wherever
    /// the outline shows each.
    fn relate_one_target(&mut self, folded: &FoldedChanges, schema: Option<&SchemaModel>) {
        let Some(schema) = schema else { return };
        type Sides = (Vec<usize>, Vec<usize>);
        let mut by_source: HashMap<(&str, String), Sides> = HashMap::new();
        for (ix, change) in folded.changes.iter().enumerate() {
            if !change.is_edge()
                || !schema
                    .edge(&change.type_name)
                    .is_some_and(|edge| edge.at_most_one)
            {
                continue;
            }
            let Some(&leaf) = self.of_change[ix].first() else {
                continue;
            };
            let Some((from, _)) = change.endpoints() else {
                continue;
            };
            let sides = by_source
                .entry((change.type_name.as_str(), from))
                .or_default();
            match change.net() {
                Some(NetChange::Removed) => sides.0.push(leaf),
                Some(NetChange::Added) => sides.1.push(leaf),
                _ => {}
            }
        }
        for (removed, added) in by_source.into_values() {
            for &r in &removed {
                for &a in &added {
                    self.reject_implies(r, a);
                }
            }
        }
    }

    /// Rejecting `from` rejects `to`; `to` landing needs `from` to land.
    fn reject_implies(&mut self, from: usize, to: usize) {
        if from != to && !self.rejects[from].contains(&to) {
            self.rejects[from].push(to);
            self.needs[to].push(from);
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.leaves.len()
    }

    /// Every leaf.
    pub(crate) fn all(&self) -> Vec<usize> {
        (0..self.leaves.len()).collect()
    }

    /// The leaves of change `change`.
    pub(crate) fn of_change(&self, change: usize) -> &[usize] {
        self.of_change.get(change).map_or(&[], Vec::as_slice)
    }

    /// The leaves of group `group`: its own change's and its relationships'.
    pub(crate) fn of_group(&self, group: usize) -> &[usize] {
        self.of_group.get(group).map_or(&[], Vec::as_slice)
    }

    /// The bookkeeping properties of change `change` that changed.
    pub(crate) fn bookkeeping(&self, change: usize) -> &[String] {
        self.bookkeeping.get(change).map_or(&[], Vec::as_slice)
    }

    /// The leaf of `change` that is property `name`, or the change whole.
    pub(crate) fn leaf_of(&self, change: usize, name: Option<&str>) -> Option<usize> {
        self.of_change(change)
            .iter()
            .copied()
            .find(|&leaf| match (&self.leaves[leaf].part, name) {
                (Part::Property(own), Some(name)) => own == name,
                (Part::Whole, None) => true,
                _ => false,
            })
    }

    /// `roots` and every leaf reached from them through `edges`, and through the other leaves of
    /// a change a merge would stop on, which go together.
    fn reach(
        &self,
        conflicted: &Conflicted,
        roots: impl IntoIterator<Item = usize>,
        edges: &[Vec<usize>],
    ) -> Vec<usize> {
        let mut seen = vec![false; self.leaves.len()];
        let mut queue: VecDeque<usize> = roots.into_iter().collect();
        let mut reached = Vec::new();
        while let Some(leaf) = queue.pop_front() {
            if std::mem::replace(&mut seen[leaf], true) {
                continue;
            }
            reached.push(leaf);
            let change = self.leaves[leaf].change;
            if conflicted.contains(&change) {
                queue.extend(self.of_change(change).iter().copied());
            }
            queue.extend(edges[leaf].iter().copied());
        }
        reached
    }
}

/// The changes a merge would stop on, by their index in the fold: each is decided whole, and
/// not accepted until the target can be written first (spec 054, step 2).
pub(crate) type Conflicted = HashSet<usize>;

/// Why a leaf does not land.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Undone {
    /// The person rejected it.
    Rejected,
    /// A merge would stop on its change: the target's version is kept.
    Conflict,
    /// A leaf it needs does not land.
    Follows,
}

/// What a leaf comes to under a draft (spec 054): it lands, seen or not, or it is undone on the
/// branch before the merge. An undecided leaf lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fate {
    Lands { seen: bool },
    Undone(Undone),
}

/// How many of a set of leaves are so.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Share {
    #[default]
    None,
    Some,
    All,
}

/// What a set of leaves amounts to, as a row says it (spec 054, Outline): only the exceptions
/// show, since an untouched change is merged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Mark {
    /// Leaves undone for a rejection, the person's or one they follow; a conflict's are apart.
    pub undone: Share,
    /// Whether the person rejected any of them themselves, not only by what they need.
    pub chosen: bool,
    /// A merge would stop on one, which keeps the target's version unless rejected.
    pub conflict: bool,
    /// One lands that nobody looked at.
    pub unseen: bool,
}

/// What the footer's one action does with a draft (spec 054, Footer), and the counts that
/// come to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Finish {
    /// Nothing lands: the branch goes, and nothing is written to the target.
    Delete(Plan),
    /// Undoes what does not land on the branch, then merges.
    Merge(Plan),
}

/// The counts a finish's label, the footer's progress and the summary say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    /// Leaves that land.
    pub lands: usize,
    /// Of those, the ones nobody looked at.
    pub unseen: usize,
    /// Leaves undone that are not a conflict's: rejected, or following a rejection.
    pub undone: usize,
    /// Changes a merge would stop on whose target version is kept.
    pub conflicts: usize,
}

impl Finish {
    /// What `fates` come to: a branch whose changes all are undone is deleted; any other is
    /// merged, an empty one too, for the history it holds.
    pub(crate) fn of(leaves: &Leaves, fates: &[Fate]) -> Self {
        let mut plan = Plan::default();
        let mut conflicts = HashSet::new();
        for (leaf, fate) in fates.iter().enumerate() {
            match fate {
                Fate::Lands { seen } => {
                    plan.lands += 1;
                    plan.unseen += usize::from(!seen);
                }
                Fate::Undone(Undone::Conflict) => {
                    conflicts.insert(leaves.leaves[leaf].change);
                }
                Fate::Undone(_) => plan.undone += 1,
            }
        }
        plan.conflicts = conflicts.len();
        if plan.lands == 0 && !fates.is_empty() {
            Finish::Delete(plan)
        } else {
            Finish::Merge(plan)
        }
    }

    /// The counts, whichever the action.
    pub(crate) fn plan(self) -> Plan {
        match self {
            Finish::Delete(plan) | Finish::Merge(plan) => plan,
        }
    }

    /// The footer's label: the act, and what goes into the target. What is undone and what
    /// keeps the target's version the progress beside it says, and the summary before
    /// anything is written; [`Self::description`] says all of it.
    pub(crate) fn label(self, target: &str) -> String {
        match self {
            Finish::Delete(_) => "Delete branch".to_owned(),
            Finish::Merge(Plan { lands: 0, .. }) => format!("Merge into {target}"),
            Finish::Merge(Plan { lands, .. }) => {
                format!("Merge {}", studio_ui::plural(lands, "change", "changes"))
            }
        }
    }

    /// The whole of what the action does, as one sentence: the label's accessible
    /// description, since a screen reader reaches the button without the progress beside it.
    pub(crate) fn description(self, target: &str) -> String {
        let Plan {
            lands,
            undone,
            conflicts,
            ..
        } = self.plan();
        let act = match self {
            Finish::Delete(_) => return format!("Delete the branch; nothing goes into {target}"),
            Finish::Merge(_) if lands == 0 => format!("Merge into {target}; it changes nothing"),
            Finish::Merge(_) => format!(
                "Merge {} into {target}",
                studio_ui::plural(lands, "change", "changes")
            ),
        };
        let undo =
            (undone > 0).then(|| format!("undo {} rejected", studio_ui::group_digits(undone)));
        let keep = (conflicts > 0).then(|| {
            format!(
                "keep {target}'s version of {}",
                studio_ui::plural(conflicts, "conflict", "conflicts")
            )
        });
        match (undo, keep) {
            (None, None) => act,
            (Some(one), None) | (None, Some(one)) => format!("{act} and {one}"),
            (Some(undo), Some(keep)) => format!("{act}, {undo}, and {keep}"),
        }
    }
}

/// What the person did with a review, kept by leaf key across reads of it (spec 054): the
/// leaves they rejected, and the leaves they looked at. The two are apart: looking writes nothing
/// and constrains nothing, rejecting keeps the draft a graph. A leaf in neither lands unseen.
///
/// The keys are hashes already, so the sets hash them with Fx, not SipHash: Reject all and Mark
/// all looked at touch every leaf of a review of up to 80,000 (spec 054, Big branches).
#[derive(Debug, Clone, Default)]
pub(crate) struct Draft {
    rejected: collections::FxHashSet<LeafKey>,
    seen: collections::FxHashSet<LeafKey>,
}

impl Draft {
    /// How many leaves are rejected, of every review read.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.rejected.len()
    }

    /// Whether the person rejected `leaf`.
    pub(crate) fn is_rejected(&self, leaves: &Leaves, leaf: usize) -> bool {
        leaves
            .keys
            .get(leaf)
            .is_some_and(|key| self.rejected.contains(key))
    }

    /// Whether the person looked at `leaf`: opened it, or marked it, or rejected it.
    pub(crate) fn looked_at(&self, leaves: &Leaves, leaf: usize) -> bool {
        leaves
            .keys
            .get(leaf)
            .is_some_and(|key| self.seen.contains(key) || self.rejected.contains(key))
    }

    fn set_rejected(&mut self, leaves: &Leaves, leaf: usize, rejected: bool) {
        let key = leaves.keys[leaf];
        if rejected {
            self.rejected.insert(key);
        } else {
            self.rejected.remove(&key);
        }
    }

    /// Marks `targets` looked at, or not: nothing else changes, whatever they need.
    #[cfg(test)]
    pub(crate) fn look(&mut self, leaves: &Leaves, targets: &[usize], seen: bool) {
        for &leaf in targets {
            self.look_one(leaves, leaf, seen);
        }
    }

    /// Marks `leaf` looked at, or not, in one probe of each set: whether that moved it, and
    /// whether it now counts as looked at when that changed (a rejected leaf counts either way).
    pub(crate) fn look_one(
        &mut self,
        leaves: &Leaves,
        leaf: usize,
        seen: bool,
    ) -> (bool, Option<bool>) {
        let Some(&key) = leaves.keys.get(leaf) else {
            return (false, None);
        };
        let moved = if seen {
            self.seen.insert(key)
        } else {
            self.seen.remove(&key)
        };
        if !moved || self.rejected.contains(&key) {
            return (moved, None);
        }
        (true, Some(seen))
    }

    /// Rejects a row (spec 054): its leaves not rejected yet, and every leaf that needs one of
    /// them; a row whose leaves all are rejected already has its rejection taken back instead
    /// ([`Self::take_back`]).
    pub(crate) fn reject(&mut self, leaves: &Leaves, conflicted: &Conflicted, targets: &[usize]) {
        if targets.is_empty() {
            return;
        }
        let open: Vec<usize> = targets
            .iter()
            .copied()
            .filter(|&leaf| !self.is_rejected(leaves, leaf))
            .collect();
        if open.is_empty() {
            self.take_back(leaves, conflicted, targets);
            return;
        }
        for leaf in leaves.reach(conflicted, open, &leaves.rejects) {
            self.set_rejected(leaves, leaf, true);
        }
    }

    /// Takes the rejection of `targets` back: they land, and so must every leaf they need, so a
    /// rejection among those is taken back too.
    pub(crate) fn take_back(
        &mut self,
        leaves: &Leaves,
        conflicted: &Conflicted,
        targets: &[usize],
    ) {
        for leaf in leaves.reach(conflicted, targets.iter().copied(), &leaves.needs) {
            self.set_rejected(leaves, leaf, false);
        }
    }

    /// What every leaf comes to: the rejected and the conflicts are undone, and so is every leaf
    /// that needs one of them; the rest land, seen when looked at.
    #[cfg(test)]
    pub(crate) fn fates(&self, leaves: &Leaves, conflicted: &Conflicted) -> Vec<Fate> {
        self.tally(leaves, conflicted).0
    }

    /// [`Self::fates`], with how many leaves were looked at and how many rejected, in one probe
    /// of each set a leaf.
    pub(crate) fn tally(
        &self,
        leaves: &Leaves,
        conflicted: &Conflicted,
    ) -> (Vec<Fate>, usize, usize) {
        let (mut looked, mut rejected) = (0, 0);
        let mut fates: Vec<Fate> = (0..leaves.len())
            .map(|leaf| {
                let key = leaves.keys[leaf];
                let is_rejected = self.rejected.contains(&key);
                let seen = is_rejected || self.seen.contains(&key);
                looked += usize::from(seen);
                rejected += usize::from(is_rejected);
                if is_rejected {
                    Fate::Undone(Undone::Rejected)
                } else if conflicted.contains(&leaves.leaves[leaf].change) {
                    Fate::Undone(Undone::Conflict)
                } else {
                    Fate::Lands { seen }
                }
            })
            .collect();
        let roots: Vec<usize> = (0..leaves.len())
            .filter(|&leaf| matches!(fates[leaf], Fate::Undone(_)))
            .collect();
        for leaf in leaves.reach(conflicted, roots, &leaves.rejects) {
            if matches!(fates[leaf], Fate::Lands { .. }) {
                fates[leaf] = Fate::Undone(Undone::Follows);
            }
        }
        (fates, looked, rejected)
    }

    /// The mark of `targets` under `fates`.
    pub(crate) fn mark(fates: &[Fate], targets: &[usize]) -> Mark {
        let mut mark = Mark::default();
        let mut undone = 0;
        for &leaf in targets {
            match fates.get(leaf) {
                Some(Fate::Lands { seen }) => mark.unseen |= !seen,
                Some(Fate::Undone(Undone::Conflict)) => mark.conflict = true,
                Some(Fate::Undone(why)) => {
                    undone += 1;
                    mark.chosen |= *why == Undone::Rejected;
                }
                None => {}
            }
        }
        mark.undone = match undone {
            0 => Share::None,
            n if n == targets.len() => Share::All,
            _ => Share::Some,
        };
        mark
    }

    /// What the undo puts back, by change: the whole entity when a whole leaf is undone, else
    /// its undone properties, with its changed bookkeeping when every other leaf of it is undone
    /// too.
    pub(crate) fn undo_parts(leaves: &Leaves, fates: &[Fate]) -> Vec<(usize, UndoPart)> {
        let undone = |leaf: usize| matches!(fates.get(leaf), Some(Fate::Undone(_)));
        let mut parts = Vec::new();
        for (change, own) in leaves.of_change.iter().enumerate() {
            let gone: Vec<usize> = own.iter().copied().filter(|&leaf| undone(leaf)).collect();
            if gone.is_empty() {
                continue;
            }
            if gone
                .iter()
                .any(|&leaf| leaves.leaves[leaf].part == Part::Whole)
            {
                parts.push((change, UndoPart::Whole));
                continue;
            }
            let mut names: Vec<String> = gone
                .iter()
                .filter_map(|&leaf| match &leaves.leaves[leaf].part {
                    Part::Property(name) => Some(name.clone()),
                    Part::Whole => None,
                })
                .collect();
            if gone.len() == own.len() {
                names.extend(leaves.bookkeeping(change).iter().cloned());
            }
            parts.push((change, UndoPart::Properties(names)));
        }
        parts
    }
}

#[cfg(test)]
mod tests {
    use graph_client::api::{ChangeImageOutput, EntityKind};
    use graph_store::FoldedChange;
    use serde_json::{Value, json};

    use super::*;

    const SCHEMA: &str = "node Person {\n  slug: String @key\n  name: String\n  title: String?\n  updatedAt: DateTime?\n  resolved_at: DateTime?\n}\nnode Company {\n  slug: String @key\n  name: String\n}\nedge WorksAt: Person -> Company {\n  role: String?\n}\nedge Mentor: Person -> Person @card(0..1)\n";

    fn schema() -> SchemaModel {
        SchemaModel::parse(SCHEMA).unwrap()
    }

    fn node(
        type_name: &str,
        id: &str,
        before: Option<Value>,
        after: Option<Value>,
    ) -> FoldedChange {
        let image = |v: Value| ChangeImageOutput {
            properties: v.as_object().unwrap().clone(),
            endpoints: None,
        };
        FoldedChange {
            kind: EntityKind::Node,
            type_id: format!("t-{type_name}"),
            type_name: type_name.into(),
            id: id.into(),
            before: before.map(image),
            after: after.map(image),
            commits: vec!["c1".into()],
        }
    }

    /// A relationship whose before image joins `before` and after image joins `after`.
    fn edge(
        type_name: &str,
        id: &str,
        before: Option<(&str, &str)>,
        after: Option<(&str, &str)>,
    ) -> FoldedChange {
        let image = |(from, to): (&str, &str), role: &str| ChangeImageOutput {
            properties: json!({ "role": role }).as_object().unwrap().clone(),
            endpoints: Some(json!({"from": from, "to": to})),
        };
        FoldedChange {
            kind: EntityKind::Edge,
            type_id: format!("t-{type_name}"),
            type_name: type_name.into(),
            id: id.into(),
            before: before.map(|ends| image(ends, "before")),
            after: after.map(|ends| image(ends, "after")),
            commits: vec!["c1".into()],
        }
    }

    fn folded(changes: Vec<FoldedChange>) -> FoldedChanges {
        FoldedChanges {
            changes,
            ..Default::default()
        }
    }

    fn leaves_of(folded: &FoldedChanges) -> Leaves {
        let schema = schema();
        let groups = EntityGroups::new(folded, Some(&schema));
        let marks: Vec<u64> = (0..folded.changes.len() as u64).collect();
        Leaves::new(folded, &groups, Some(&schema), &marks)
    }

    /// The review in the spec's sketch, shaped as the dev graph: Ada changed (title, and her
    /// `updatedAt` with it), Theo added with a `WorksAt` to the added Lumen, a `WorksAt` of
    /// Grace's to the removed Gone removed with it.
    fn review() -> (FoldedChanges, Leaves) {
        let folded = folded(vec![
            node(
                "Person",
                "ada",
                Some(
                    json!({"slug": "ada", "name": "Ada", "title": "Researcher", "updatedAt": "2026-01-01T00:00:00Z", "resolved_at": null}),
                ),
                Some(
                    json!({"slug": "ada", "name": "Ada", "title": "Principal", "updatedAt": "2026-12-01T00:00:00Z", "resolved_at": "2026-12-01T00:00:00Z"}),
                ),
            ),
            node(
                "Person",
                "theo",
                None,
                Some(json!({"slug": "theo", "name": "Theo"})),
            ),
            node(
                "Company",
                "lumen",
                None,
                Some(json!({"slug": "lumen", "name": "Lumen"})),
            ),
            edge("WorksAt", "w-new", None, Some(("theo", "lumen"))),
            node(
                "Company",
                "gone",
                Some(json!({"slug": "gone", "name": "Gone"})),
                None,
            ),
            edge("WorksAt", "w-old", Some(("grace", "gone")), None),
        ]);
        let leaves = leaves_of(&folded);
        (folded, leaves)
    }

    fn leaf(leaves: &Leaves, change: usize, name: Option<&str>) -> usize {
        leaves.leaf_of(change, name).unwrap()
    }

    fn lands(fates: &[Fate], leaf: usize) -> bool {
        matches!(fates[leaf], Fate::Lands { .. })
    }

    #[test]
    fn a_changed_node_is_decided_by_property_and_its_bookkeeping_follows_it() {
        let (_, leaves) = review();
        let none = Conflicted::new();
        // Ada: title and resolved_at, a real date, are leaves; updatedAt follows them.
        assert_eq!(leaves.of_change(0).len(), 2);
        assert_eq!(leaves.bookkeeping(0), ["updatedAt"]);
        for change in 1..6 {
            assert_eq!(leaves.of_change(change).len(), 1);
            assert!(leaves.leaf_of(change, None).is_some());
        }
        let mut draft = Draft::default();
        draft.reject(&leaves, &none, &[leaf(&leaves, 0, Some("title"))]);
        let fates = draft.fates(&leaves, &none);
        // One of two undone: the title alone goes back.
        assert_eq!(
            Draft::undo_parts(&leaves, &fates),
            [(0, UndoPart::Properties(vec!["title".into()]))]
        );
        draft.reject(&leaves, &none, leaves.of_change(0));
        let fates = draft.fates(&leaves, &none);
        let parts = Draft::undo_parts(&leaves, &fates);
        let UndoPart::Properties(names) = &parts[0].1 else {
            panic!("{parts:?}")
        };
        assert_eq!(
            names.len(),
            3,
            "the row goes back whole, its updatedAt with it"
        );
        assert!(names.contains(&"updatedAt".to_owned()));
    }

    #[test]
    fn a_node_whose_only_change_is_bookkeeping_is_one_leaf() {
        let folded = folded(vec![node(
            "Person",
            "ada",
            Some(json!({"slug": "ada", "name": "Ada", "updatedAt": "2026-01-01T00:00:00Z"})),
            Some(json!({"slug": "ada", "name": "Ada", "updatedAt": "2026-12-01T00:00:00Z"})),
        )]);
        let leaves = leaves_of(&folded);
        assert_eq!(leaves.len(), 1);
        assert_eq!(leaves.leaves[0].part, Part::Whole);
    }

    /// Spec 054's rule since 2026-12-07: an undecided change is merged, review finds the
    /// exceptions. Nothing decided merges everything unseen; a rejection undoes; everything
    /// rejected deletes the branch; Accept only says a change was looked at.
    #[test]
    fn an_undecided_change_is_merged() {
        let (_, leaves) = review();
        let none = Conflicted::new();
        let all = leaves.all();
        let mut draft = Draft::default();
        let finish = Finish::of(&leaves, &draft.fates(&leaves, &none));
        assert_eq!(
            finish,
            Finish::Merge(Plan {
                lands: 7,
                unseen: 7,
                undone: 0,
                conflicts: 0
            })
        );
        assert_eq!(finish.label("main"), "Merge 7 changes");
        assert_eq!(finish.description("main"), "Merge 7 changes into main");
        draft.look(&leaves, &[leaf(&leaves, 1, None)], true);
        let finish = Finish::of(&leaves, &draft.fates(&leaves, &none));
        assert_eq!(finish.label("main"), "Merge 7 changes");
        let Finish::Merge(plan) = finish else {
            panic!()
        };
        assert_eq!(plan.unseen, 6, "looking at it changes nothing else");
        let looked = |draft: &Draft| all.iter().filter(|&&l| draft.looked_at(&leaves, l)).count();
        assert_eq!(looked(&draft), 1);
        draft.reject(&leaves, &none, &[leaf(&leaves, 0, Some("title"))]);
        let finish = Finish::of(&leaves, &draft.fates(&leaves, &none));
        // The label names what goes in; the progress beside it, what is undone.
        assert_eq!(finish.label("main"), "Merge 6 changes");
        assert_eq!(
            finish.description("main"),
            "Merge 6 changes into main and undo 1 rejected"
        );
        // Everything rejected deletes the branch; the same again takes it back, and it all
        // lands, seen as far as it was looked at: a rejection is a look, taken back with it.
        draft.reject(&leaves, &none, &all);
        assert_eq!(looked(&draft), 7);
        let finish = Finish::of(&leaves, &draft.fates(&leaves, &none));
        assert_eq!(
            finish,
            Finish::Delete(Plan {
                lands: 0,
                unseen: 0,
                undone: 7,
                conflicts: 0
            })
        );
        assert_eq!(finish.label("main"), "Delete branch");
        assert_eq!(
            finish.description("main"),
            "Delete the branch; nothing goes into main"
        );
        draft.reject(&leaves, &none, &all);
        assert_eq!(looked(&draft), 1);
        draft.look(&leaves, &all, true);
        assert_eq!(looked(&draft), 7);
        draft.look(&leaves, &all, false);
        assert_eq!(looked(&draft), 0);
        // A fold with nothing in it still merges, for its history.
        assert_eq!(
            Finish::of(&Leaves::default(), &[]).label("main"),
            "Merge into main"
        );
    }

    #[test]
    fn a_relationship_and_its_new_end_are_decided_consistently() {
        let (_, leaves) = review();
        let none = Conflicted::new();
        let (theo, lumen, works) = (
            leaf(&leaves, 1, None),
            leaf(&leaves, 2, None),
            leaf(&leaves, 3, None),
        );
        let mut draft = Draft::default();
        // Rejecting a new end rejects the relationship that needs it; Theo stays.
        draft.reject(&leaves, &none, &[lumen]);
        assert!(draft.is_rejected(&leaves, works));
        assert!(!draft.is_rejected(&leaves, theo));
        // Taking the relationship's rejection back takes its end's back: it needs it to land.
        draft.take_back(&leaves, &none, &[works]);
        assert!(!draft.is_rejected(&leaves, lumen));
        // Looking at it does not: looking constrains nothing.
        draft.reject(&leaves, &none, &[lumen]);
        draft.look(&leaves, &[works], true);
        assert!(draft.is_rejected(&leaves, lumen));
        draft.reject(&leaves, &none, &[works]);
        assert!(
            !draft.is_rejected(&leaves, lumen),
            "rejected already: taken back"
        );
        let fates = draft.fates(&leaves, &none);
        assert!(lands(&fates, works) && lands(&fates, lumen));
    }

    #[test]
    fn a_removed_relationship_comes_back_only_with_its_removed_end() {
        let (_, leaves) = review();
        let none = Conflicted::new();
        let (gone, works) = (leaf(&leaves, 4, None), leaf(&leaves, 5, None));
        let mut draft = Draft::default();
        draft.reject(&leaves, &none, &[works]);
        assert!(draft.is_rejected(&leaves, gone));
        // Gone removed again, the relationship cannot come back to it.
        draft.take_back(&leaves, &none, &[gone]);
        assert!(!draft.is_rejected(&leaves, works));
    }

    /// Review of #205, P1: an existing relationship moved, under its id, to a node the branch
    /// added is a changed relationship, not an added one, and still needs that node; moved away
    /// from a node the branch removed, undoing the move needs that node back. Before, only an
    /// added or removed relationship was related to its ends, so the move could be accepted and
    /// its new end rejected, and deleting the node took the accepted relationship with it.
    #[test]
    fn a_moved_relationship_needs_the_ends_it_moved_between() {
        let folded = folded(vec![
            node(
                "Company",
                "lumen",
                None,
                Some(json!({"slug": "lumen", "name": "Lumen"})),
            ),
            node(
                "Company",
                "gone",
                Some(json!({"slug": "gone", "name": "Gone"})),
                None,
            ),
            edge(
                "WorksAt",
                "w1",
                Some(("ada", "gone")),
                Some(("ada", "lumen")),
            ),
        ]);
        let leaves = leaves_of(&folded);
        let none = Conflicted::new();
        let (lumen, gone, moved) = (
            leaf(&leaves, 0, None),
            leaf(&leaves, 1, None),
            leaf(&leaves, 2, None),
        );
        let mut draft = Draft::default();
        draft.reject(&leaves, &none, &[lumen]);
        assert!(draft.is_rejected(&leaves, moved), "it needs Lumen");
        let mut draft = Draft::default();
        draft.reject(&leaves, &none, &[moved]);
        assert!(draft.is_rejected(&leaves, gone), "undone, it ends at Gone");
        let fates = draft.fates(&leaves, &none);
        assert!(!lands(&fates, gone) && lands(&fates, lumen));
    }

    /// Review of #205, P2: a one-target relationship moved from an existing node to one the
    /// branch added is paired by type and source across the fold, though the outline shows the
    /// added one with the new node. Before, only pairs shown on one entity were related, and the
    /// removed one could be restored beside the added one, two on a `@card(0..1)` source.
    #[test]
    fn a_one_target_move_pairs_across_the_outline() {
        let folded = folded(vec![
            node(
                "Person",
                "theo",
                None,
                Some(json!({"slug": "theo", "name": "Theo"})),
            ),
            edge("Mentor", "m-old", Some(("ada", "grace")), None),
            edge("Mentor", "m-new", None, Some(("ada", "theo"))),
        ]);
        let leaves = leaves_of(&folded);
        let none = Conflicted::new();
        let (old, new) = (leaf(&leaves, 1, None), leaf(&leaves, 2, None));
        let mut draft = Draft::default();
        draft.reject(&leaves, &none, &[old]);
        assert!(draft.is_rejected(&leaves, new));
        draft.take_back(&leaves, &none, &[new]);
        assert!(!draft.is_rejected(&leaves, old));
    }

    /// A conflict keeps the target's version unless rejected, and is decided whole. Review of
    /// #205, P2: one looked at before the dry run found it is a conflict all the same, and what
    /// needs it does not land.
    #[test]
    fn a_conflict_keeps_the_targets_version_whatever_was_looked_at_before() {
        let (_, leaves) = review();
        let all = leaves.all();
        let mut draft = Draft::default();
        // Looked at while the dry run was still out.
        draft.look(&leaves, &all, true);
        let conflicted: Conflicted = [0, 2].into();
        let fates = draft.fates(&leaves, &conflicted);
        let mark = Draft::mark(&fates, leaves.of_change(0));
        assert!(mark.conflict && mark.undone == Share::None, "{mark:?}");
        let works = leaf(&leaves, 3, None);
        assert_eq!(
            fates[works],
            Fate::Undone(Undone::Follows),
            "it needs Lumen"
        );
        let finish = Finish::of(&leaves, &fates);
        assert_eq!(
            finish,
            Finish::Merge(Plan {
                lands: 3,
                unseen: 0,
                undone: 1,
                conflicts: 2
            })
        );
        assert_eq!(finish.label("main"), "Merge 3 changes");
        assert_eq!(
            finish.description("main"),
            "Merge 3 changes into main, undo 1 rejected, and keep main's version of 2 conflicts"
        );
        // Rejecting one property of the conflicting node rejects it whole.
        draft.reject(&leaves, &conflicted, &[leaf(&leaves, 0, Some("title"))]);
        let fates = draft.fates(&leaves, &conflicted);
        let mark = Draft::mark(&fates, leaves.of_change(0));
        assert!(
            !mark.conflict && mark.undone == Share::All && mark.chosen,
            "{mark:?}"
        );
    }

    /// Big branches (spec 054): the footer writes its counts grouped. A 1,726-change review
    /// read "Merge 1696 · keep main's version of 10 conflicts".
    #[test]
    fn a_label_groups_its_counts() {
        let plan = |lands, undone, conflicts| {
            Finish::Merge(Plan {
                lands,
                unseen: 0,
                undone,
                conflicts,
            })
        };
        assert_eq!(plan(1_696, 0, 10).label("main"), "Merge 1,696 changes");
        assert_eq!(
            plan(1_696, 0, 10).description("main"),
            "Merge 1,696 changes into main and keep main's version of 10 conflicts"
        );
        assert_eq!(
            plan(924, 13_567, 0).description("main"),
            "Merge 924 changes into main and undo 13,567 rejected"
        );
        assert_eq!(plan(30_259, 0, 0).label("main"), "Merge 30,259 changes");
    }

    /// The label names the act and what goes in, and nothing else: one change is singular,
    /// and a branch whose changes cancel out merges only its history.
    #[test]
    fn a_label_names_only_what_goes_in() {
        let merge = |lands, undone| {
            Finish::Merge(Plan {
                lands,
                unseen: 0,
                undone,
                conflicts: 0,
            })
        };
        assert_eq!(merge(1, 3).label("main"), "Merge 1 change");
        assert_eq!(merge(0, 0).label("main"), "Merge into main");
        assert_eq!(
            merge(0, 0).description("main"),
            "Merge into main; it changes nothing"
        );
    }

    #[test]
    fn a_decision_is_kept_by_its_change_as_read() {
        let (folded, leaves) = review();
        let none = Conflicted::new();
        let mut draft = Draft::default();
        draft.look(&leaves, &[leaf(&leaves, 1, None)], true);
        draft.reject(&leaves, &none, &[leaf(&leaves, 4, None)]);
        // Read again: the same changes in another order keep their decisions by key.
        let mut changes = folded.changes.clone();
        changes.swap(1, 2);
        let again = super::tests::folded(changes);
        let regrouped = EntityGroups::new(&again, Some(&schema()));
        let reread = Leaves::new(&again, &regrouped, Some(&schema()), &[0, 2, 1, 3, 4, 5]);
        assert!(draft.looked_at(&reread, leaf(&reread, 2, None)));
        assert!(draft.is_rejected(&reread, leaf(&reread, 4, None)));
        // Theo changed again since: another mark, open again.
        let moved = Leaves::new(&again, &regrouped, Some(&schema()), &[0, 2, 9, 3, 4, 5]);
        assert!(!draft.looked_at(&moved, leaf(&moved, 2, None)));
    }
}
