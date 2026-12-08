//! A review's decisions (spec 054): the leaves a person decides, the draft of their verdicts,
//! the rules that keep a draft a graph, and what the footer's one action does with it.
//!
//! An undecided change is merged: review is finding the exceptions. Nothing here writes. A
//! rejected leaf, and a conflict's, is undone on the branch before the merge
//! (`graph_store::fixes::undo_queries`), which merges as the target holds it because a merge
//! compares whole rows with the merge base.

use std::collections::{HashMap, HashSet, VecDeque};

use gq_language::{Property, ScalarKind, SchemaModel};
use graph_store::{EntityGroups, FoldedChanges, NetChange, UndoPart};

/// What a person says of a leaf.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Verdict {
    /// Looked at, and it lands with the merge, as an undecided leaf does.
    Accept,
    /// It is put back to the merge base on the branch before the merge.
    Reject,
}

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

/// What a set of leaves amounts to, as a row's mark says it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Mark {
    /// No leaf.
    #[default]
    None,
    /// Every one lands and none was looked at.
    Open,
    Partly,
    /// Every one lands, looked at.
    Accepted,
    /// Every one is undone.
    Rejected,
    /// A merge would stop on one, which keeps the target's version unless rejected.
    Conflict,
}

/// What the footer's one action does with a draft (spec 054, Footer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Finish {
    /// Nothing lands: the branch goes, and nothing is written to the target.
    Delete,
    /// Undoes what does not land on the branch, then merges.
    Merge(Plan),
}

/// The counts a merge's label and summary say.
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
            Finish::Delete
        } else {
            Finish::Merge(plan)
        }
    }

    /// The footer's label.
    pub(crate) fn label(self, target: &str) -> String {
        match self {
            Finish::Delete => "Delete branch".to_owned(),
            Finish::Merge(Plan {
                lands: 0,
                undone: 0,
                conflicts: 0,
                ..
            }) => format!("Merge into {target}"),
            Finish::Merge(Plan {
                lands,
                undone: 0,
                conflicts: 0,
                ..
            }) => format!(
                "Merge into {target} · {}",
                studio_ui::plural(lands, "change", "changes")
            ),
            Finish::Merge(Plan {
                lands,
                undone,
                conflicts,
                ..
            }) => {
                let mut label = format!("Merge {}", studio_ui::group_digits(lands));
                if undone > 0 {
                    label.push_str(&format!(
                        " · undo {} rejected",
                        studio_ui::group_digits(undone)
                    ));
                }
                if conflicts > 0 {
                    label.push_str(&format!(
                        " · keep {target}'s version of {}",
                        studio_ui::plural(conflicts, "conflict", "conflicts")
                    ));
                }
                label
            }
        }
    }
}

/// The person's verdicts, kept by leaf key across reads of the review. Accept says a leaf was
/// looked at; Reject undoes it; a leaf with neither lands unseen.
#[derive(Debug, Clone, Default)]
pub(crate) struct Draft {
    verdicts: HashMap<LeafKey, Verdict>,
}

impl Draft {
    /// How many leaves are decided, of every review read.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.verdicts.len()
    }

    pub(crate) fn of(&self, leaves: &Leaves, leaf: usize) -> Option<Verdict> {
        self.verdicts.get(leaves.keys.get(leaf)?).copied()
    }

    fn set(&mut self, leaves: &Leaves, leaf: usize, verdict: Option<Verdict>) {
        let key = leaves.keys[leaf];
        match verdict {
            Some(verdict) => self.verdicts.insert(key, verdict),
            None => self.verdicts.remove(&key),
        };
    }

    /// Which leaves cannot land whatever the draft: a conflict's, and every leaf that needs
    /// one (accepting a conflict waits for step 2). One walk for every leaf: rejecting a
    /// conflict rejects what needs it, so these are what the conflicts reach.
    pub(crate) fn blocked(leaves: &Leaves, conflicted: &Conflicted) -> Vec<bool> {
        let mut blocked = vec![false; leaves.len()];
        let roots = (0..leaves.len())
            .filter(|&leaf| conflicted.contains(&leaves.leaves[leaf].change))
            .collect::<Vec<_>>();
        for leaf in leaves.reach(conflicted, roots, &leaves.rejects) {
            blocked[leaf] = true;
        }
        blocked
    }

    /// Whether any of `targets` can take `verdict`, by [`Self::blocked`].
    pub(crate) fn can(blocked: &[bool], targets: &[usize], verdict: Verdict) -> bool {
        match verdict {
            Verdict::Reject => !targets.is_empty(),
            Verdict::Accept => targets
                .iter()
                .any(|&leaf| !blocked.get(leaf).copied().unwrap_or(true)),
        }
    }

    /// Decides a row (spec 054): its leaves without a verdict, or all of them when each has
    /// one; a row whose leaves all hold this verdict already is cleared instead. Rejecting a leaf
    /// rejects what needs it; accepting or clearing one lets what it needs land again, so the
    /// draft never holds a leaf that lands without a leaf it needs.
    pub(crate) fn decide(
        &mut self,
        leaves: &Leaves,
        conflicted: &Conflicted,
        targets: &[usize],
        verdict: Verdict,
    ) {
        let blocked = match verdict {
            Verdict::Accept => Self::blocked(leaves, conflicted),
            Verdict::Reject => Vec::new(),
        };
        let able: Vec<usize> = targets
            .iter()
            .copied()
            .filter(|&leaf| verdict == Verdict::Reject || !blocked[leaf])
            .collect();
        if able.is_empty() {
            return;
        }
        let open: Vec<usize> = able
            .iter()
            .copied()
            .filter(|&leaf| self.of(leaves, leaf).is_none())
            .collect();
        if open.is_empty()
            && able
                .iter()
                .all(|&leaf| self.of(leaves, leaf) == Some(verdict))
        {
            self.clear(leaves, conflicted, &able);
            return;
        }
        let roots = if open.is_empty() { able } else { open };
        match verdict {
            Verdict::Reject => {
                for leaf in leaves.reach(conflicted, roots, &leaves.rejects) {
                    self.set(leaves, leaf, Some(Verdict::Reject));
                }
            }
            Verdict::Accept => {
                for &leaf in &roots {
                    self.set(leaves, leaf, Some(Verdict::Accept));
                }
                self.unreject_needed(leaves, conflicted, &roots, Some(Verdict::Accept));
            }
        }
    }

    /// Clears `targets`: they land unseen, and so must every leaf they need, so a rejection
    /// among those is taken back too.
    pub(crate) fn clear(&mut self, leaves: &Leaves, conflicted: &Conflicted, targets: &[usize]) {
        for &leaf in targets {
            self.set(leaves, leaf, None);
        }
        self.unreject_needed(leaves, conflicted, targets, None);
    }

    /// Every rejected leaf `roots` need, set to `to`.
    fn unreject_needed(
        &mut self,
        leaves: &Leaves,
        conflicted: &Conflicted,
        roots: &[usize],
        to: Option<Verdict>,
    ) {
        let mut root = vec![false; leaves.len()];
        for &leaf in roots {
            root[leaf] = true;
        }
        for leaf in leaves.reach(conflicted, roots.iter().copied(), &leaves.needs) {
            if !root[leaf] && self.of(leaves, leaf) == Some(Verdict::Reject) {
                self.set(leaves, leaf, to);
            }
        }
    }

    /// What every leaf comes to: the rejected and the conflicts are undone, and so is every leaf
    /// that needs one of them; the rest land, seen when accepted.
    pub(crate) fn fates(&self, leaves: &Leaves, conflicted: &Conflicted) -> Vec<Fate> {
        let mut fates: Vec<Fate> = (0..leaves.len())
            .map(|leaf| match self.of(leaves, leaf) {
                Some(Verdict::Reject) => Fate::Undone(Undone::Rejected),
                _ if conflicted.contains(&leaves.leaves[leaf].change) => {
                    Fate::Undone(Undone::Conflict)
                }
                verdict => Fate::Lands {
                    seen: verdict == Some(Verdict::Accept),
                },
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
        fates
    }

    /// How many of `targets` were looked at (accepted or rejected).
    #[cfg(test)]
    pub(crate) fn looked_at(&self, leaves: &Leaves, targets: &[usize]) -> usize {
        targets
            .iter()
            .filter(|&&leaf| self.of(leaves, leaf).is_some())
            .count()
    }

    /// The mark of `targets` under `fates`.
    pub(crate) fn mark(fates: &[Fate], targets: &[usize]) -> Mark {
        let of = |leaf: usize| fates.get(leaf).copied();
        if targets.is_empty() {
            Mark::None
        } else if targets
            .iter()
            .any(|&leaf| of(leaf) == Some(Fate::Undone(Undone::Conflict)))
        {
            Mark::Conflict
        } else if targets
            .iter()
            .all(|&leaf| matches!(of(leaf), Some(Fate::Undone(_))))
        {
            Mark::Rejected
        } else if targets
            .iter()
            .all(|&leaf| of(leaf) == Some(Fate::Lands { seen: true }))
        {
            Mark::Accepted
        } else if targets
            .iter()
            .all(|&leaf| of(leaf) == Some(Fate::Lands { seen: false }))
        {
            Mark::Open
        } else {
            Mark::Partly
        }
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
        draft.decide(
            &leaves,
            &none,
            &[leaf(&leaves, 0, Some("title"))],
            Verdict::Reject,
        );
        let fates = draft.fates(&leaves, &none);
        // One of two undone: the title alone goes back.
        assert_eq!(
            Draft::undo_parts(&leaves, &fates),
            [(0, UndoPart::Properties(vec!["title".into()]))]
        );
        draft.decide(&leaves, &none, leaves.of_change(0), Verdict::Reject);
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
        assert_eq!(finish.label("main"), "Merge into main · 7 changes");
        draft.decide(&leaves, &none, &[leaf(&leaves, 1, None)], Verdict::Accept);
        let finish = Finish::of(&leaves, &draft.fates(&leaves, &none));
        assert_eq!(finish.label("main"), "Merge into main · 7 changes");
        let Finish::Merge(plan) = finish else {
            panic!()
        };
        assert_eq!(plan.unseen, 6, "Accept marks it looked at");
        assert_eq!(draft.looked_at(&leaves, &all), 1);
        draft.decide(
            &leaves,
            &none,
            &[leaf(&leaves, 0, Some("title"))],
            Verdict::Reject,
        );
        assert_eq!(
            Finish::of(&leaves, &draft.fates(&leaves, &none)).label("main"),
            "Merge 6 · undo 1 rejected"
        );
        // Everything rejected deletes the branch; the same again clears it, and it all lands.
        draft.decide(&leaves, &none, &all, Verdict::Reject);
        draft.decide(&leaves, &none, &all, Verdict::Reject);
        assert_eq!(
            Finish::of(&leaves, &draft.fates(&leaves, &none)),
            Finish::Delete
        );
        draft.decide(&leaves, &none, &all, Verdict::Reject);
        assert_eq!(draft.looked_at(&leaves, &all), 0);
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
        draft.decide(&leaves, &none, &[lumen], Verdict::Reject);
        assert_eq!(draft.of(&leaves, works), Some(Verdict::Reject));
        assert_eq!(draft.of(&leaves, theo), None);
        // Accepting the relationship again takes its end's rejection back.
        draft.decide(&leaves, &none, &[works], Verdict::Accept);
        assert_eq!(draft.of(&leaves, lumen), Some(Verdict::Accept));
        // So does clearing it: what lands unseen needs its end to land.
        draft.decide(&leaves, &none, &[lumen], Verdict::Reject);
        draft.clear(&leaves, &none, &[works]);
        assert_eq!(draft.of(&leaves, lumen), None);
        let fates = draft.fates(&leaves, &none);
        assert!(lands(&fates, works) && lands(&fates, lumen));
    }

    #[test]
    fn a_removed_relationship_comes_back_only_with_its_removed_end() {
        let (_, leaves) = review();
        let none = Conflicted::new();
        let (gone, works) = (leaf(&leaves, 4, None), leaf(&leaves, 5, None));
        let mut draft = Draft::default();
        draft.decide(&leaves, &none, &[works], Verdict::Reject);
        assert_eq!(draft.of(&leaves, gone), Some(Verdict::Reject));
        draft.decide(&leaves, &none, &[gone], Verdict::Accept);
        assert_eq!(draft.of(&leaves, works), Some(Verdict::Accept));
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
        draft.decide(&leaves, &none, &[lumen], Verdict::Reject);
        assert_eq!(
            draft.of(&leaves, moved),
            Some(Verdict::Reject),
            "it needs Lumen"
        );
        let mut draft = Draft::default();
        draft.decide(&leaves, &none, &[moved], Verdict::Reject);
        assert_eq!(
            draft.of(&leaves, gone),
            Some(Verdict::Reject),
            "undone, it ends at Gone"
        );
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
        draft.decide(&leaves, &none, &[old], Verdict::Reject);
        assert_eq!(draft.of(&leaves, new), Some(Verdict::Reject));
        draft.decide(&leaves, &none, &[new], Verdict::Accept);
        assert_eq!(draft.of(&leaves, old), Some(Verdict::Accept));
    }

    /// A conflict keeps the target's version unless rejected, and is decided whole. Review of
    /// #205, P2: one accepted before the dry run found it is a conflict again, not a decided
    /// change, and what needs it does not land.
    #[test]
    fn a_conflict_keeps_the_targets_version_whatever_was_accepted_before() {
        let (_, leaves) = review();
        let all = leaves.all();
        let mut draft = Draft::default();
        // Accepted while the dry run was still out.
        draft.decide(&leaves, &Conflicted::new(), &all, Verdict::Accept);
        let conflicted: Conflicted = [0, 2].into();
        let fates = draft.fates(&leaves, &conflicted);
        assert_eq!(Draft::mark(&fates, leaves.of_change(0)), Mark::Conflict);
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
        assert_eq!(
            finish.label("main"),
            "Merge 3 · undo 1 rejected · keep main's version of 2 conflicts"
        );
        let blocked = Draft::blocked(&leaves, &conflicted);
        assert!(!Draft::can(&blocked, leaves.of_change(0), Verdict::Accept));
        assert!(!Draft::can(&blocked, &[works], Verdict::Accept));
        // Rejecting one property of the conflicting node rejects it whole.
        draft.decide(
            &leaves,
            &conflicted,
            &[leaf(&leaves, 0, Some("title"))],
            Verdict::Reject,
        );
        let fates = draft.fates(&leaves, &conflicted);
        assert_eq!(Draft::mark(&fates, leaves.of_change(0)), Mark::Rejected);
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
            .label("main")
        };
        assert_eq!(
            plan(1_696, 0, 10),
            "Merge 1,696 · keep main's version of 10 conflicts"
        );
        assert_eq!(plan(924, 13_567, 0), "Merge 924 · undo 13,567 rejected");
        assert_eq!(plan(30_259, 0, 0), "Merge into main · 30,259 changes");
    }

    #[test]
    fn a_decision_is_kept_by_its_change_as_read() {
        let (folded, leaves) = review();
        let none = Conflicted::new();
        let mut draft = Draft::default();
        draft.decide(&leaves, &none, &[leaf(&leaves, 1, None)], Verdict::Accept);
        // Read again: the same changes in another order keep their decisions by key.
        let mut changes = folded.changes.clone();
        changes.swap(1, 2);
        let again = super::tests::folded(changes);
        let regrouped = EntityGroups::new(&again, Some(&schema()));
        let reread = Leaves::new(&again, &regrouped, Some(&schema()), &[0, 2, 1, 3, 4, 5]);
        assert_eq!(
            draft.of(&reread, leaf(&reread, 2, None)),
            Some(Verdict::Accept)
        );
        // Theo changed again since: another mark, open again.
        let moved = Leaves::new(&again, &regrouped, Some(&schema()), &[0, 2, 9, 3, 4, 5]);
        assert_eq!(draft.of(&moved, leaf(&moved, 2, None)), None);
    }
}
