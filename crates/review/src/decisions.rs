//! A review's decisions (spec 054): the leaves a person decides, the draft of their verdicts,
//! the rules that keep a draft a graph, and what the footer's one action does with it.
//!
//! Nothing here writes. A rejected leaf is undone on the branch before the merge
//! (`graph_store::fixes::undo_queries`), which merges as the target holds it because a merge
//! compares whole rows with the merge base.

use std::collections::{HashMap, HashSet, VecDeque};

use gq_language::{Property, ScalarKind, SchemaModel};
use graph_store::{EntityGroups, FoldedChanges, NetChange, UndoPart};

/// What a person says of a leaf.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Verdict {
    /// It lands with the merge.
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
/// (`mark_of`, its entity and what its change does) and the part. An entity changed again since
/// is open again.
pub(crate) type LeafKey = (u64, Option<String>);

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

/// A review's leaves and how they hang together: by change, by group, and the implications
/// between them that keep a decided draft a graph.
#[derive(Debug, Clone, Default)]
pub(crate) struct Leaves {
    pub leaves: Vec<Leaf>,
    keys: Vec<LeafKey>,
    /// Each change's leaves.
    of_change: Vec<Vec<usize>>,
    /// Each group's leaves: its own change's, then the relationships reviewed on it.
    of_group: Vec<Vec<usize>>,
    /// Each change's bookkeeping properties that changed: set back with the change when every
    /// other leaf of it is rejected.
    bookkeeping: Vec<Vec<String>>,
    /// `implies[a]` holds `(v, b, w)`: deciding `a` as `v` decides `b` as `w`.
    implies: Vec<Vec<(Verdict, usize, Verdict)>>,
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
                let name = match &part {
                    Part::Whole => None,
                    Part::Property(name) => Some(name.clone()),
                };
                this.keys
                    .push((marks.get(ix).copied().unwrap_or_default(), name));
                this.leaves.push(Leaf { change: ix, part });
                this.of_change[ix].push(at);
            }
        }
        this.implies = vec![Vec::new(); this.leaves.len()];
        for group in &groups.groups {
            let mut own: Vec<usize> = Vec::new();
            for change in group.changes() {
                own.extend(this.of_change[change].iter().copied());
            }
            this.of_group.push(own);
            // A relationship's ends: what the branch did to this node decides what may be done
            // to the relationships with an end here.
            let Some(node) = group.change.filter(|_| !group.is_edge) else {
                continue;
            };
            let (Some(net), Some(&node_leaf)) =
                (folded.changes[node].net(), this.of_change[node].first())
            else {
                continue;
            };
            for relationship in group.relationships.iter().chain(&group.mirrors) {
                let edge = relationship.change;
                let Some(&edge_leaf) = this.of_change[edge].first() else {
                    continue;
                };
                match (net, folded.changes[edge].net()) {
                    // Accepting a new relationship accepts its new end; rejecting the end
                    // rejects the relationship.
                    (NetChange::Added, Some(NetChange::Added)) => {
                        this.imply(edge_leaf, Verdict::Accept, node_leaf, Verdict::Accept);
                        this.imply(node_leaf, Verdict::Reject, edge_leaf, Verdict::Reject);
                    }
                    // Restoring a removed relationship restores its removed end; accepting the
                    // end's removal accepts the relationship's.
                    (NetChange::Removed, Some(NetChange::Removed)) => {
                        this.imply(edge_leaf, Verdict::Reject, node_leaf, Verdict::Reject);
                        this.imply(node_leaf, Verdict::Accept, edge_leaf, Verdict::Accept);
                    }
                    _ => {}
                }
            }
        }
        // A relationship moved to another end on a `@card(..1)` edge: the old one cannot come
        // back while the new one stays.
        for group in &groups.groups {
            for &(removed, added) in &group.repoints {
                if let (Some(&r), Some(&a)) = (
                    this.of_change[removed].first(),
                    this.of_change[added].first(),
                ) {
                    this.imply(r, Verdict::Reject, a, Verdict::Reject);
                    this.imply(a, Verdict::Accept, r, Verdict::Accept);
                }
            }
        }
        this
    }

    fn imply(&mut self, from: usize, verdict: Verdict, to: usize, then: Verdict) {
        if from != to && !self.implies[from].contains(&(verdict, to, then)) {
            self.implies[from].push((verdict, to, then));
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
}

/// The changes a merge would stop on, by their index in the fold: each is decided whole, and
/// not accepted until the target can be written first (spec 054, step 2).
pub(crate) type Conflicted = HashSet<usize>;

/// What a set of leaves amounts to, as a row's mark says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    /// No leaf.
    None,
    Open,
    Partly,
    Accepted,
    Rejected,
    /// A conflict among them is open.
    Conflict,
}

/// Counts over a set of leaves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    pub accepted: usize,
    pub rejected: usize,
    pub open: usize,
    /// Open leaves of a change a merge would stop on.
    pub open_conflicts: usize,
    /// Changes a merge would stop on with a leaf open: the conflicts to resolve.
    pub conflicts_open: usize,
}

impl Tally {
    pub(crate) fn total(&self) -> usize {
        self.accepted + self.rejected + self.open
    }
}

/// What the footer's one action does with the draft (spec 054, Footer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Finish {
    /// Selects the next open conflict.
    Resolve(usize),
    /// Selects the next entity with an open leaf.
    Decide(usize),
    /// Every leaf rejected: the branch goes, nothing is written to the target.
    Delete,
    /// Undoes the rejected leaves on the branch, then merges.
    Merge { accepted: usize, rejected: usize },
}

impl Finish {
    pub(crate) fn of(tally: Tally) -> Self {
        if tally.conflicts_open > 0 {
            Finish::Resolve(tally.conflicts_open)
        } else if tally.open > 0 {
            Finish::Decide(tally.open)
        } else if tally.accepted == 0 && tally.rejected > 0 {
            Finish::Delete
        } else {
            Finish::Merge {
                accepted: tally.accepted,
                rejected: tally.rejected,
            }
        }
    }

    /// Whether it opens the summary (it writes), rather than moving the selection.
    pub(crate) fn writes(self) -> bool {
        matches!(self, Finish::Delete | Finish::Merge { .. })
    }

    /// The footer's label.
    pub(crate) fn label(self, target: &str) -> String {
        match self {
            Finish::Resolve(n) => {
                format!("Resolve {}", studio_ui::plural(n, "conflict", "conflicts"))
            }
            Finish::Decide(n) => format!("Decide {n} more"),
            Finish::Delete => "Delete branch".to_owned(),
            Finish::Merge { rejected: 0, .. } => format!("Merge into {target}"),
            Finish::Merge { accepted, rejected } => {
                format!("Merge {accepted} accepted · undo {rejected} rejected")
            }
        }
    }
}

/// The person's verdicts, kept by leaf key across reads of the review.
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
        let key = leaves.keys[leaf].clone();
        match verdict {
            Some(verdict) => self.verdicts.insert(key, verdict),
            None => self.verdicts.remove(&key),
        };
    }

    /// Whether `leaf` may take `verdict`: a conflict is not accepted (step 2).
    fn allowed(leaves: &Leaves, conflicted: &Conflicted, leaf: usize, verdict: Verdict) -> bool {
        verdict == Verdict::Reject || !conflicted.contains(&leaves.leaves[leaf].change)
    }

    /// `root` decided `verdict` with everything that follows from it: the implications between
    /// leaves and the other leaves of a conflicting change. `None` when any of them may not take
    /// its verdict.
    fn closure(
        leaves: &Leaves,
        conflicted: &Conflicted,
        root: usize,
        verdict: Verdict,
    ) -> Option<Vec<(usize, Verdict)>> {
        let mut seen: HashMap<usize, Verdict> = HashMap::new();
        let mut queue = VecDeque::from([(root, verdict)]);
        while let Some((leaf, verdict)) = queue.pop_front() {
            if seen.contains_key(&leaf) {
                continue;
            }
            if !Self::allowed(leaves, conflicted, leaf, verdict) {
                return None;
            }
            seen.insert(leaf, verdict);
            let change = leaves.leaves[leaf].change;
            if conflicted.contains(&change) {
                for &tied in leaves.of_change(change) {
                    queue.push_back((tied, verdict));
                }
            }
            for &(when, next, then) in &leaves.implies[leaf] {
                if when == verdict {
                    queue.push_back((next, then));
                }
            }
        }
        Some(seen.into_iter().collect())
    }

    /// Whether any of `targets` can take `verdict`, with what follows from it.
    pub(crate) fn can(
        leaves: &Leaves,
        conflicted: &Conflicted,
        targets: &[usize],
        verdict: Verdict,
    ) -> bool {
        targets
            .iter()
            .any(|&leaf| Self::closure(leaves, conflicted, leaf, verdict).is_some())
    }

    /// Decides a row (spec 054): its open leaves, or all of them when none is open, each with
    /// what follows from it; a row whose leaves are all already so decided is cleared, without
    /// cascading. A leaf that may not take the verdict, with what follows, is left as it is.
    pub(crate) fn decide(
        &mut self,
        leaves: &Leaves,
        conflicted: &Conflicted,
        targets: &[usize],
        verdict: Verdict,
    ) {
        let able: Vec<(usize, Vec<(usize, Verdict)>)> = targets
            .iter()
            .filter_map(|&leaf| Some((leaf, Self::closure(leaves, conflicted, leaf, verdict)?)))
            .collect();
        if able.is_empty() {
            return;
        }
        let open: Vec<&(usize, Vec<(usize, Verdict)>)> = able
            .iter()
            .filter(|(leaf, _)| self.of(leaves, *leaf).is_none())
            .collect();
        if open.is_empty() {
            if able
                .iter()
                .all(|(leaf, _)| self.of(leaves, *leaf) == Some(verdict))
            {
                for (leaf, _) in &able {
                    self.set(leaves, *leaf, None);
                }
            } else {
                for (_, closure) in &able {
                    for &(leaf, verdict) in closure {
                        self.set(leaves, leaf, Some(verdict));
                    }
                }
            }
            return;
        }
        for (_, closure) in open {
            for &(leaf, verdict) in closure {
                self.set(leaves, leaf, Some(verdict));
            }
        }
    }

    /// Clears `targets`, without cascading: an open leaf never makes a draft invalid.
    pub(crate) fn clear(&mut self, leaves: &Leaves, targets: &[usize]) {
        for &leaf in targets {
            self.set(leaves, leaf, None);
        }
    }

    pub(crate) fn tally(
        &self,
        leaves: &Leaves,
        conflicted: &Conflicted,
        targets: &[usize],
    ) -> Tally {
        let mut tally = Tally::default();
        let mut open_changes: HashSet<usize> = HashSet::new();
        for &leaf in targets {
            match self.of(leaves, leaf) {
                Some(Verdict::Accept) => tally.accepted += 1,
                Some(Verdict::Reject) => tally.rejected += 1,
                None => {
                    tally.open += 1;
                    let change = leaves.leaves[leaf].change;
                    if conflicted.contains(&change) {
                        tally.open_conflicts += 1;
                        open_changes.insert(change);
                    }
                }
            }
        }
        tally.conflicts_open = open_changes.len();
        tally
    }

    pub(crate) fn mark(&self, leaves: &Leaves, conflicted: &Conflicted, targets: &[usize]) -> Mark {
        let tally = self.tally(leaves, conflicted, targets);
        if tally.total() == 0 {
            Mark::None
        } else if tally.open_conflicts > 0 {
            Mark::Conflict
        } else if tally.accepted == tally.total() {
            Mark::Accepted
        } else if tally.rejected == tally.total() {
            Mark::Rejected
        } else if tally.open == tally.total() {
            Mark::Open
        } else {
            Mark::Partly
        }
    }

    /// What the undo puts back, by change: the whole entity when a whole leaf is rejected, else
    /// its rejected properties, with its changed bookkeeping when every other leaf of it is
    /// rejected too.
    pub(crate) fn undo_parts(&self, leaves: &Leaves) -> Vec<(usize, UndoPart)> {
        let mut parts = Vec::new();
        for (change, own) in leaves.of_change.iter().enumerate() {
            let rejected: Vec<usize> = own
                .iter()
                .copied()
                .filter(|&leaf| self.of(leaves, leaf) == Some(Verdict::Reject))
                .collect();
            if rejected.is_empty() {
                continue;
            }
            if rejected
                .iter()
                .any(|&leaf| leaves.leaves[leaf].part == Part::Whole)
            {
                parts.push((change, UndoPart::Whole));
                continue;
            }
            let mut names: Vec<String> = rejected
                .iter()
                .filter_map(|&leaf| match &leaves.leaves[leaf].part {
                    Part::Property(name) => Some(name.clone()),
                    Part::Whole => None,
                })
                .collect();
            if rejected.len() == own.len() {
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

    fn edge(
        type_name: &str,
        id: &str,
        (from, to): (&str, &str),
        before: bool,
        after: bool,
    ) -> FoldedChange {
        let image = || ChangeImageOutput {
            properties: serde_json::Map::new(),
            endpoints: Some(json!({"from": from, "to": to})),
        };
        FoldedChange {
            kind: EntityKind::Edge,
            type_id: format!("t-{type_name}"),
            type_name: type_name.into(),
            id: id.into(),
            before: before.then(image),
            after: after.then(image),
            commits: vec!["c1".into()],
        }
    }

    fn folded(changes: Vec<FoldedChange>) -> FoldedChanges {
        FoldedChanges {
            changes,
            ..Default::default()
        }
    }

    /// The review in the spec's sketch, shaped as the dev graph: Ada changed (title, and her
    /// `updatedAt` with it), Theo added with a `WorksAt` to the added Lumen, a `WorksAt` of
    /// Grace's to the removed Gone removed with it.
    fn review() -> (FoldedChanges, EntityGroups, Leaves) {
        let changes = vec![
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
            edge("WorksAt", "w-new", ("theo", "lumen"), false, true),
            node(
                "Company",
                "gone",
                Some(json!({"slug": "gone", "name": "Gone"})),
                None,
            ),
            edge("WorksAt", "w-old", ("grace", "gone"), true, false),
        ];
        let folded = folded(changes);
        let schema = schema();
        let groups = EntityGroups::new(&folded, Some(&schema));
        let marks: Vec<u64> = (0..folded.changes.len() as u64).collect();
        let leaves = Leaves::new(&folded, &groups, Some(&schema), &marks);
        (folded, groups, leaves)
    }

    fn leaf(leaves: &Leaves, change: usize, name: Option<&str>) -> usize {
        leaves.leaf_of(change, name).unwrap()
    }

    #[test]
    fn a_changed_node_is_decided_by_property_and_its_bookkeeping_follows_it() {
        let (_, _, leaves) = review();
        // Ada: title and resolved_at, a real date, are leaves; updatedAt follows them.
        assert_eq!(leaves.of_change(0).len(), 2);
        assert!(leaves.leaf_of(0, Some("title")).is_some());
        assert!(leaves.leaf_of(0, Some("resolved_at")).is_some());
        assert_eq!(leaves.bookkeeping(0), ["updatedAt"]);
        // Added, removed and relationships are whole.
        for change in 1..6 {
            assert_eq!(leaves.of_change(change).len(), 1);
            assert!(leaves.leaf_of(change, None).is_some());
        }
        let mut draft = Draft::default();
        let none = Conflicted::new();
        draft.decide(
            &leaves,
            &none,
            &[leaf(&leaves, 0, Some("title"))],
            Verdict::Reject,
        );
        // One of two rejected: the title alone goes back.
        assert_eq!(
            draft.undo_parts(&leaves),
            [(0, UndoPart::Properties(vec!["title".into()]))]
        );
        draft.decide(&leaves, &none, leaves.of_change(0), Verdict::Reject);
        // Both rejected: the row goes back whole, its updatedAt with it.
        let parts = draft.undo_parts(&leaves);
        let UndoPart::Properties(names) = &parts[0].1 else {
            panic!("{parts:?}")
        };
        assert_eq!(names.len(), 3);
        assert!(names.contains(&"updatedAt".to_owned()));
    }

    #[test]
    fn a_node_whose_only_change_is_bookkeeping_is_one_leaf() {
        let changes = vec![node(
            "Person",
            "ada",
            Some(json!({"slug": "ada", "name": "Ada", "updatedAt": "2026-01-01T00:00:00Z"})),
            Some(json!({"slug": "ada", "name": "Ada", "updatedAt": "2026-12-01T00:00:00Z"})),
        )];
        let folded = folded(changes);
        let groups = EntityGroups::new(&folded, Some(&schema()));
        let leaves = Leaves::new(&folded, &groups, Some(&schema()), &[7]);
        assert_eq!(leaves.len(), 1);
        assert_eq!(leaves.leaves[0].part, Part::Whole);
    }

    #[test]
    fn a_relationship_and_its_new_end_are_decided_consistently() {
        let (_, _, leaves) = review();
        let none = Conflicted::new();
        let (theo, lumen, works) = (
            leaf(&leaves, 1, None),
            leaf(&leaves, 2, None),
            leaf(&leaves, 3, None),
        );
        // Accepting the new relationship accepts both its new ends.
        let mut draft = Draft::default();
        draft.decide(&leaves, &none, &[works], Verdict::Accept);
        assert_eq!(draft.of(&leaves, theo), Some(Verdict::Accept));
        assert_eq!(draft.of(&leaves, lumen), Some(Verdict::Accept));
        // Rejecting an end rejects the relationship that needs it.
        draft.decide(&leaves, &none, &[lumen], Verdict::Reject);
        assert_eq!(draft.of(&leaves, lumen), Some(Verdict::Reject));
        assert_eq!(draft.of(&leaves, works), Some(Verdict::Reject));
        // Theo stays accepted: he does not need the relationship.
        assert_eq!(draft.of(&leaves, theo), Some(Verdict::Accept));
        // Never an accepted relationship whose new end is rejected.
        for verdicts in [Verdict::Accept, Verdict::Reject] {
            draft.decide(&leaves, &none, &[works], verdicts);
            let ends = [draft.of(&leaves, theo), draft.of(&leaves, lumen)];
            if draft.of(&leaves, works) == Some(Verdict::Accept) {
                assert!(ends.iter().all(|end| *end == Some(Verdict::Accept)));
            }
        }
    }

    #[test]
    fn a_removed_relationship_comes_back_only_with_its_removed_end() {
        let (_, _, leaves) = review();
        let none = Conflicted::new();
        let (gone, works) = (leaf(&leaves, 4, None), leaf(&leaves, 5, None));
        let mut draft = Draft::default();
        draft.decide(&leaves, &none, &[works], Verdict::Reject);
        assert_eq!(draft.of(&leaves, gone), Some(Verdict::Reject));
        draft.decide(&leaves, &none, &[gone], Verdict::Accept);
        assert_eq!(draft.of(&leaves, works), Some(Verdict::Accept));
    }

    #[test]
    fn deciding_a_row_decides_its_open_leaves_and_again_clears_them() {
        let (_, _, leaves) = review();
        let none = Conflicted::new();
        let all = leaves.all();
        let title = leaf(&leaves, 0, Some("title"));
        let mut draft = Draft::default();
        draft.decide(&leaves, &none, &[title], Verdict::Reject);
        // The open rest accepted; the title keeps its rejection.
        draft.decide(&leaves, &none, &all, Verdict::Accept);
        assert_eq!(draft.of(&leaves, title), Some(Verdict::Reject));
        assert_eq!(draft.mark(&leaves, &none, &all), Mark::Partly);
        let tally = draft.tally(&leaves, &none, &all);
        assert_eq!((tally.accepted, tally.rejected, tally.open), (6, 1, 0));
        assert_eq!(
            Finish::of(tally),
            Finish::Merge {
                accepted: 6,
                rejected: 1
            }
        );
        assert_eq!(
            Finish::of(tally).label("main"),
            "Merge 6 accepted · undo 1 rejected"
        );
        // None open: all of them take the verdict, then the same again clears them.
        draft.decide(&leaves, &none, &all, Verdict::Reject);
        assert_eq!(draft.mark(&leaves, &none, &all), Mark::Rejected);
        assert_eq!(
            Finish::of(draft.tally(&leaves, &none, &all)),
            Finish::Delete
        );
        draft.decide(&leaves, &none, &all, Verdict::Reject);
        assert_eq!(draft.mark(&leaves, &none, &all), Mark::Open);
        assert_eq!(
            Finish::of(draft.tally(&leaves, &none, &all)),
            Finish::Decide(7)
        );
        draft.decide(&leaves, &none, &all, Verdict::Accept);
        assert_eq!(
            Finish::of(draft.tally(&leaves, &none, &all)).label("main"),
            "Merge into main"
        );
    }

    #[test]
    fn a_conflict_is_decided_whole_and_only_rejected() {
        let (_, _, leaves) = review();
        let conflicted: Conflicted = [0].into();
        let all = leaves.all();
        let mut draft = Draft::default();
        assert_eq!(
            draft.mark(&leaves, &conflicted, leaves.of_change(0)),
            Mark::Conflict
        );
        // Accepting everything leaves the conflict open; the same again clears what it decided,
        // the open conflict notwithstanding.
        draft.decide(&leaves, &conflicted, &all, Verdict::Accept);
        // One conflicting node of two open leaves is one conflict to resolve.
        assert_eq!(
            Finish::of(draft.tally(&leaves, &conflicted, &all)),
            Finish::Resolve(1)
        );
        draft.decide(&leaves, &conflicted, &all, Verdict::Accept);
        assert_eq!(draft.tally(&leaves, &conflicted, &all).accepted, 0);
        draft.decide(&leaves, &conflicted, &all, Verdict::Accept);
        assert_eq!(draft.tally(&leaves, &conflicted, &all).accepted, 5);
        assert!(!Draft::can(
            &leaves,
            &conflicted,
            leaves.of_change(0),
            Verdict::Accept
        ));
        // Rejecting one property of the conflicting node rejects the node whole.
        draft.decide(
            &leaves,
            &conflicted,
            &[leaf(&leaves, 0, Some("title"))],
            Verdict::Reject,
        );
        assert_eq!(
            draft.mark(&leaves, &conflicted, leaves.of_change(0)),
            Mark::Rejected
        );
        assert_eq!(
            Finish::of(draft.tally(&leaves, &conflicted, &all)),
            Finish::Merge {
                accepted: 5,
                rejected: 2
            }
        );
    }

    #[test]
    fn a_decision_is_kept_by_its_change_as_read() {
        let (folded, groups, leaves) = review();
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
        let _ = groups;
    }
}
