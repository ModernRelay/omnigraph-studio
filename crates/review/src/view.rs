//! The review tab (spec 008, spec 054): what a branch changed since it forked from its target,
//! folded per entity, as an outline beside the selected entity's whole record; decisions as a
//! draft, and one action that undoes what was rejected, bound to the reviewed head, and merges
//! the rest after checking the head.

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use change_cards::{CardLines, CardRows};
use editor::{Editor, EditorEvent};
use gpui::{
    AnyElement, AnyView, App, AsyncApp, Context, Entity, EventEmitter, FocusHandle, Focusable,
    ListAlignment, ListState, Render, SharedString, StyleRefinement, Subscription, Task, Window,
    list,
};
use gq_language::SchemaModel;
use graph_client::api::{
    BranchMergeOutcome, BranchMergeOutput, ChangeBlockOutput, ChangeCauseOutput, ChangeOutput,
    ChangeRequest, CommitListOutput, CommitOutput, MergeConflictOutput,
};
use graph_client::{ReadError, WriteOutcome};
use graph_store::{
    AccessAction, AccessScope, ChangeFold, EntityGroup, EntityGroups, FoldedChange, FoldedChanges,
    ForkSearch, GraphSession, HeadWatch, MergeSent, MergeSettled, NetChange, NodeNames,
    OutcomeEntry, OutcomeKind, REVIEW_CHANGE_CAP, SessionEvent, TypeCounts, contains_merge_of,
    summary_sentence,
};
use serde_json::Value;
use studio_actions::changes::OpenChanged;
use studio_actions::graph::OpenNodePage;
use studio_actions::review::{
    CancelFinish, ConfirmFinish, EditChange, Finish, MarkBranchLookedAt, MarkNotLookedAt,
    MarkTypeLookedAt, NextChange, NextLeaf, NextOpen, PreviousChange, PreviousLeaf, Reject,
    RejectBranch, RejectType, Summarize,
};
use studio_actions::workspace::Refresh;
use studio_actions::{ViewKind, ViewLink};
use studio_ui::ds::Tipped;
use studio_ui::ds::{radii, space};
use studio_ui::{ChangeKind, TextFolds, group_digits, short_commit_id, type_swatch};
use studio_workspace::models::{self, Error as ModelError, Models, Request as ModelRequest};
use studio_workspace::{
    Inspected, InspectedNode, Item, ItemEvent, SavedItem, Workspace, workspace_for,
};
use ui::prelude::*;
use ui::{KeyBinding, PopoverMenu, Severity};

use crate::conflicts::{conflict_wording, resolution_hint};
use crate::decisions::{Conflicted, Draft, Fate, Leaves};
use crate::scope_menu::{ReviewCommit, ScopeMenu};
use crate::summary;

mod finish;
use finish::{Confirm, FinishBar};
mod outline;
mod record;

/// How long typing in the search pauses before the cards are filtered.
const SEARCH_DELAY: Duration = Duration::from_millis(80);
/// How long a review is read before it says the server is still working out the changes. A
/// small branch is read well within it; on a large graph one page of changes takes the server
/// most of a minute, with nothing to show until it is whole (spec 008, validation 2026-10-26).
const SLOW_READ: Duration = Duration::from_secs(10);

/// Changes asked for per change-feed page: the server's most (`COMMIT_CHANGES_MAX_CHANGES`),
/// as the CLI asks when it follows every page. Each page restarts the server's comparison
/// after the last change returned, so fewer, larger pages cost fewer reads; the server's byte
/// budget still bounds what one page holds.
const FEED_PAGE: usize = 8_192;
/// Commits asked for per page of a history: a branch's and its target's when the branch's
/// commits since the fork are read ([`commits_since_fork`]), a target's when a merge is looked
/// for in it ([`merge_shown`]). A page costs only the commits it returns; the server's most is
/// 1,000.
const FORK_PAGE: u32 = 500;
/// Pages of one history read, at most. Past them the fork, or a merge, is not looked for
/// further: the review shows what was read and says so.
const FORK_PAGES: usize = 20;
/// The most commits of one history a review reads.
const FORK_BOUND: usize = FORK_PAGE as usize * FORK_PAGES;

#[derive(Debug, Clone, PartialEq)]
enum FixState {
    Idle,
    Running,
    Reverted {
        commit: String,
    },
    Saving,
    Edited {
        commit: String,
    },
    Unchanged,
    Moved,
    Refused(String),
    /// Never sent (its connection retired, the server refusing the connection, the request not
    /// made, or dropped because the fix before it did not land or has an unknown outcome):
    /// nothing was written.
    NotSent(String),
    Unknown,
}

impl FixState {
    /// A fix is out or has landed: the card shows the review as read, so the next fix waits for
    /// Refresh, from the buttons and the keys alike.
    fn done(&self) -> bool {
        matches!(
            self,
            Self::Running | Self::Saving | Self::Reverted { .. } | Self::Edited { .. }
        )
    }
}

/// What a change's last fix did: an edit made from the record (spec 008).
#[derive(Debug, Clone)]
struct CardState {
    fix: FixState,
}

/// What reading a merge's target showed of the merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Check {
    /// The history is being read.
    Reading,
    Shown,
    /// The target's history, read to its end, does not show it.
    NotShown,
    /// The newest [`FORK_BOUND`] commits of the target's history do not show it, and the
    /// history goes on: Studio read no further, so it cannot tell.
    NotReached,
    /// The history could not be read, or the source head was not known: Studio cannot tell.
    Unread,
}

impl Check {
    /// What a read of a lost merge's target settles of it, for the session's log: a read that
    /// shows the merge or reaches past where it can be tells; one that stopped short does not.
    fn settled(self) -> Option<MergeSettled> {
        match self {
            Check::Shown => Some(MergeSettled::Landed),
            Check::NotShown => Some(MergeSettled::NotShown),
            Check::Reading | Check::NotReached | Check::Unread => None,
        }
    }
}

impl From<MergeSettled> for Check {
    fn from(settled: MergeSettled) -> Self {
        match settled {
            MergeSettled::Landed => Check::Shown,
            MergeSettled::NotShown => Check::NotShown,
        }
    }
}

/// The conflicts a merge or its dry run stops on, and each one's place by its type and entity,
/// made together where the conflicts are, so a drawn card finds its own in one lookup and the
/// two never drift apart (spec 033).
#[derive(Debug, Clone)]
struct Conflicts {
    list: Vec<MergeConflictOutput>,
    by_entity: HashMap<(String, String), usize>,
}

impl Conflicts {
    fn new(list: Vec<MergeConflictOutput>) -> Self {
        let by_entity = list
            .iter()
            .enumerate()
            .filter_map(|(ix, conflict)| {
                Some((
                    (conflict.type_name.clone(), conflict.entity_id.clone()?),
                    ix,
                ))
            })
            .collect();
        Self { list, by_entity }
    }

    /// The conflict at the entity `id` of type `type_name`, if there is one.
    fn of(&self, type_name: &str, id: &str) -> Option<&MergeConflictOutput> {
        let &at = self.by_entity.get(&(type_name.to_owned(), id.to_owned()))?;
        self.list.get(at)
    }
}

impl std::ops::Deref for Conflicts {
    type Target = [MergeConflictOutput];

    fn deref(&self) -> &[MergeConflictOutput] {
        &self.list
    }
}

#[derive(Debug, Clone)]
enum MergeState {
    Idle,
    Checking,
    Moved {
        head: Option<String>,
    },
    Merging,
    Merged {
        outcome: BranchMergeOutcome,
        commit: Option<String>,
        /// What the target's history shows of it.
        verified: Check,
        /// The merge took a head of the branch other than the one reviewed: someone committed
        /// to it between Studio's check and the merge.
        beyond_review: bool,
        /// The branch's deletion after the merge, when asked for: done, or why not.
        deleted: Option<Result<(), String>>,
    },
    Conflicts(Conflicts),
    Refused(String),
    /// Never sent (its connection retired, the server refusing the connection, the request not
    /// made, or the branch's head not read before it): nothing was merged, and nothing is to be
    /// settled.
    NotSent(String),
    Unknown {
        reason: String,
        /// What the target's history shows of it.
        landed: Check,
        /// The heads the merge was sent over, which the target's history is read for. The
        /// session's outcome log keeps them with the merge's outcome, and what a read of the
        /// history showed of it: every review of these branches in the session starts from
        /// there ([`GraphSession::newest_merge`]).
        sent: MergeSent,
    },
}

/// The indexes of `changes` in order of type and id, for [`ReviewData::change_to`].
fn entity_order(changes: &[FoldedChange]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..changes.len()).collect();
    order.sort_by(|&a, &b| {
        (changes[a].type_name.as_str(), changes[a].id.as_str())
            .cmp(&(changes[b].type_name.as_str(), changes[b].id.as_str()))
    });
    order
}

impl ReviewData {
    /// The change to the entity of type `type_name` with `id`, if the branch changed it.
    fn change_to(&self, type_name: &str, id: &str) -> Option<usize> {
        let changes = &self.folded.changes;
        let key = |ix: usize| (changes[ix].type_name.as_str(), changes[ix].id.as_str());
        let found = self
            .by_entity
            .binary_search_by(|&ix| key(ix).cmp(&(type_name, id)))
            .ok()?;
        Some(self.by_entity[found])
    }
}

struct ReviewData {
    /// The merge base: the newest commit of the branch's history the target holds.
    fork: Option<String>,
    /// The branch head the review read (the reviewed head).
    head: Option<String>,
    /// The branch's commits since the fork, newest first: shared with the scope menu, which
    /// labels only the rows it draws.
    commits: Arc<[ReviewCommit]>,
    /// The merge base and the commits since the fork as they were read, for the heads they
    /// answer for: a scope change at the same heads takes them rather than reading them again.
    fork_read: Option<ForkRead>,
    /// Shared with the work done off the main thread: grouping again under another schema.
    folded: Arc<FoldedChanges>,
    /// The changes by entity: each node with the relationship changes reviewed on its card.
    groups: EntityGroups,
    /// Each type the outline lists, with all its groups, made with the groups
    /// ([`outline::index`]).
    outline: Arc<[outline::OutlineType]>,
    /// Each change's search text ([`SearchIndex`]).
    search: SearchIndex,
    counts: Vec<TypeCounts>,
    /// The leaves a person decides (spec 054), made with the groups, off the main thread.
    leaves: Leaves,
    /// The changes' indexes in order of type and id, sorted with the fold: a conflict finds its
    /// entity's change by a search, not a walk of every change at each frame.
    by_entity: Vec<usize>,
    /// Each change's index by its key ([`FoldedChange::key`]), made with the fold: a fix's
    /// outcome finds its card without a walk of every change.
    by_key: HashMap<String, usize>,
    /// The cards' property rows, made as they are first drawn.
    card_rows: CardRows,
    /// What each change's decisions are kept by ([`mark_of`]), made with the fold.
    marks: Vec<u64>,
    /// The schema the groups, the leaves and the cards' rows were made with: one with
    /// another text, loaded since or applied, or naming nodes otherwise, makes them again.
    schema: Option<Arc<SchemaModel>>,
    partial: bool,
    /// The feed went past the reviewed head while reading: the branch moved.
    moved_while_reading: bool,
    /// The target was merged into the branch since it forked: `fork` is that merge's base, and
    /// the changes are the net ones since it, without the target's own.
    merged_in: bool,
    /// The fork lies past the commits read, [`FORK_BOUND`] of a history, and which history
    /// stopped the read: `commits` are the branch's own read, so their count and authors are
    /// not all known.
    commits_capped: Option<Capped>,
}

/// The model's summary of the branch (spec 019): none asked, under way, done, or failed with
/// why.
enum SummaryState {
    None,
    Running {
        _call: Task<()>,
    },
    Done {
        answer: summary::Answer,
        model: String,
        titles: usize,
        cut: bool,
    },
    Failed(String),
}

/// A fix asked for on a card: sent once the fixes before it are back.
struct Fix {
    /// The change's key, which finds its card when the outcome is back.
    key: String,
    request: ChangeRequest,
    description: String,
    edited: bool,
}

/// Why a fix is not sent while a merge is out, or its lost response is being settled.
const MERGE_RUNNING: &str =
    "A merge is running, or may be: a fix now could land on either side of it.";
const BRANCH_DELETED: &str = "The merge deleted the branch: there is no branch to fix now.";

/// What an entity group is, whatever its place among the groups: an edge or a node, its type
/// and its id.
type GroupId = (bool, String, String);

/// What an outline row is, whatever its place, read from the review it is in: the branch, a
/// type by kind and name, an entity by kind, type and id. The reader's place is kept by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum RowKey<'a> {
    Type(bool, &'a str),
    Entity(bool, &'a str, &'a str),
}

impl RowKey<'_> {
    /// The key as a number, which outlives the review it was read from (a regroup replaces
    /// it) and costs no copy of its names: an outline of 50,000 rows is keyed in about 3 ms,
    /// where copying the names took 15 (`big_outline_instrument`). Two rows rarely share one,
    /// and the cost of that is a place kept at the wrong row.
    fn id(self) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        let mut hasher = collections::FxHasher::default();
        self.hash(&mut hasher);
        hasher.finish()
    }
}

/// Where the outline was scrolled to: the top row's place and how far into it, with what each
/// row then was ([`RowKey::id`]).
pub(crate) struct OutlinePlace {
    top: gpui::ListOffset,
    keys: Vec<Option<u64>>,
}

fn group_id(group: &EntityGroup) -> GroupId {
    (group.is_edge, group.type_name.clone(), group.id.clone())
}

/// What a reviewed mark is kept by: the entity and what its change does, so the mark holds
/// until the entity changes again, whichever commits the review reads the change from. A review
/// since a merge reads every change at the reviewed head, which a fix moves. Made with the fold,
/// off the main thread: a review holds up to 50,000 changes, and their values can be long.
fn mark_of(change: &FoldedChange) -> u64 {
    use std::fmt::Write as _;
    use std::hash::{DefaultHasher, Hash as _, Hasher};
    /// Hashes what is written to it, without making the text.
    struct Hashing<'a>(&'a mut DefaultHasher);
    impl std::fmt::Write for Hashing<'_> {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            self.0.write(text.as_bytes());
            Ok(())
        }
    }
    let mut hasher = DefaultHasher::new();
    change.key().hash(&mut hasher);
    write!(
        Hashing(&mut hasher),
        "{:?}{:?}",
        change.before,
        change.after
    )
    .ok();
    hasher.finish()
}

/// What a review read of the branch and its target that a review of another scope at the same
/// heads needs again: the merge base the server named for both heads and, once read, the
/// branch's commits since its fork.
#[derive(Debug, Clone)]
struct ForkRead {
    /// The merge base's commit.
    base: String,
    /// The branch's head and the target's, as the merge base answered for them.
    head: String,
    target_head: String,
    /// The branch's commits since the fork, once read ([`commits_since_fork`]), by whether the
    /// read started knowing the target was merged in (`[not knowing, knowing]`): that decides
    /// which pages it reads, so one started otherwise is not taken for it.
    since: [Option<Since>; 2],
}

impl ForkRead {
    /// The commits since the fork as read from a start knowing, or not, that the target was
    /// merged in.
    fn since(&self, merged_in: bool) -> Option<Since> {
        self.since[usize::from(merged_in)].clone()
    }

    fn keep_since(&mut self, merged_in: bool, since: Since) {
        self.since[usize::from(merged_in)] = Some(since);
    }
}

/// What a merge of the branch into its target would do now: a dry run read with the review,
/// which writes nothing.
#[derive(Debug, Clone)]
enum Preview {
    /// Not asked: a review of one commit, or the dry run could not be read.
    Unread,
    Reading,
    Merges(BranchMergeOutcome),
    Conflicts(Conflicts),
}

enum LoadState {
    Loading { folded: usize },
    Failed(SharedString),
    Ready,
}

/// Why a list is not edited from a review that does not show what the branch holds now.
const LIST_NEEDS_HEAD: &str = "A list is checked only against what the branch holds now, which \
     this review does not show: edit it from the review of all the branch's changes.";

/// The changes a search leaves, found off the main thread: each change's match for `query`,
/// none for an empty search, which leaves every card.
#[derive(Debug, Default)]
struct Searched {
    query: String,
    matched: Option<Vec<bool>>,
}

/// Each change's match for `query` (lowercase) in its search text; `None` for an empty query.
fn search_matches(texts: &[String], query: &str) -> Option<Vec<bool>> {
    (!query.is_empty()).then(|| texts.iter().map(|text| text.contains(query)).collect())
}

/// Each change's search text, lowercase ([`search_text_of`]), made the first time a search is
/// made, off the main thread: a search goes through these, not through every value of every
/// change on each key, and a review that is never searched never makes them.
#[derive(Clone, Default)]
struct SearchIndex {
    folded: Arc<FoldedChanges>,
    texts: Arc<std::sync::OnceLock<Vec<String>>>,
}

impl SearchIndex {
    fn new(folded: Arc<FoldedChanges>) -> Self {
        Self {
            folded,
            texts: Arc::default(),
        }
    }

    /// Which changes `query` matches, none asked when it is empty ([`search_matches`]).
    fn matches(&self, query: &str) -> Option<Vec<bool>> {
        if query.is_empty() {
            return None;
        }
        let texts = self
            .texts
            .get_or_init(|| self.folded.changes.iter().map(search_text_of).collect());
        search_matches(texts, query)
    }

    /// Whether `other` is this review's index, not one of a review read again since.
    fn is(&self, other: &SearchIndex) -> bool {
        Arc::ptr_eq(&self.texts, &other.texts)
    }
}

/// A branch's review against its target (spec 008): its changes as cards, fixed and merged
/// from here.
pub struct ReviewView {
    session: Entity<GraphSession>,
    /// The saved questions the person put into review and how their answers differ between the
    /// commits reviewed (spec 060).
    answers: Entity<crate::answers::ReviewAnswers>,
    branch: String,
    target: String,
    /// `None` reviews everything since the fork; `Some` one commit of the branch.
    scope: Option<String>,
    /// Narrows the cards to those whose id, type or values contain the text.
    search: Entity<Editor>,
    /// What the search left of the review shown.
    searched: Searched,
    focus_handle: FocusHandle,
    load: LoadState,
    data: Option<ReviewData>,
    /// Each change's state, by its index in the fold: a card's own change and each
    /// relationship line have one.
    cards: Vec<CardState>,
    /// The outline's rows, as the search and the folds leave them (spec 054).
    rows: Vec<outline::Row>,
    /// The types the outline lists, each with its entities' groups.
    types: Vec<outline::OutlineType>,
    /// The person's verdicts, kept by leaf across reads (spec 054). Nothing is written until
    /// the footer's action is confirmed.
    draft: Draft,
    /// The changes a merge would stop on, from the conflicts shown, worked out once a frame.
    conflicted: Conflicted,
    /// What the draft comes to, worked out when it, the conflicts, the changes or the outline
    /// change ([`outline::Digest`]), never in a frame.
    digest: outline::Digest,
    /// How many times the digest was worked out, for the test that a frame does not.
    #[cfg(test)]
    digests_made: usize,
    /// The leaf of the record the keys act on, when one is selected (] and [).
    selected_leaf: Option<usize>,
    /// The summary of what the footer's action does, open, running or done (spec 054).
    finishing: Option<finish::Finishing>,
    /// Which footer plan is current: counts each time the digest is worked out again or the
    /// dry run is asked or answered ([`Self::plan_moved`]). A summary holds the count it was
    /// made at and is shown only while that count is current ([`Self::finish_bar`]).
    plan_basis: u64,
    /// Keeps a multiple click from acting on the bar under the changes once it swapped.
    bar_guard: finish::BarGuard,
    /// The summary's row of controls as the last frame laid it out (the space for why its
    /// confirm waits, Cancel, the confirm), for the test that they do not move.
    #[cfg(test)]
    drawn_controls: std::rc::Rc<std::cell::RefCell<Vec<gpui::Bounds<Pixels>>>>,
    /// The selected node's relationships the branch did not change, read at the head.
    relations: record::Relations,
    /// The selected change: an entity's own, or one relationship on its card.
    selected: Option<usize>,
    /// The node whose card holds the selected change, as the workspace was last told of it
    /// ([`ItemEvent::Selected`]): the inspector shows it.
    inspected: Option<InspectedNode>,
    /// Names of the nodes the review knows only by id, read at the reviewed head after it
    /// loads; until then, and for a node without a name, its id shows.
    names: NodeNames,
    /// The head whose names `names` hold, once a read of them there was answered in full: a
    /// review read at another head reads them again, and one whose read failed reads it again.
    names_at: Option<String>,
    /// How many relationship lines each card shows.
    card_lines: CardLines,
    list_state: ListState,
    /// The conflicts list, drawn a screen at a time: the server's list has no bound.
    conflict_list: ListState,
    /// The head fixes and the merge bind to: the reviewed head, then each fix's own commit.
    bound_head: Option<String>,
    /// What the review holds, in a sentence, made when it loads: the header draws at every frame.
    summary: String,
    /// Who made the reviewed commits and how many, for the header beside the summary line
    /// ("5 commits by act-dev"); empty when the commits are not all known.
    made_by: String,
    /// The large types were folded once, when the review was first read (spec 033).
    folded_large: bool,
    /// The changes' list, a view of its own drawn cached (`docs/drawing.md`): typing in the
    /// search, a field of this view, leaves it as it was until the search lands.
    list_view: Entity<ReviewRows>,
    /// A model's summary of the branch (spec 019), kept until the head moves.
    ai_summary: SummaryState,
    /// Types folded to their row in the outline, by kind and name: a type looked through is
    /// folded away.
    collapsed_types: HashSet<(bool, String)>,
    /// Long texts shown whole, by group ([`group_id`]) and property.
    whole_texts: HashSet<(GroupId, SharedString)>,
    /// The record's bookkeeping rows shown, by group ([`group_id`]).
    shown_bookkeeping: HashSet<GroupId>,
    merge: MergeState,
    /// Whether the session's log held a merge of these branches that may still land at the
    /// session's last event ([`Self::logged_merge_may_land`]): a hint to draw Merge and the fixes
    /// again when that changes, as another review's merge or read of the target's history does.
    /// Every decision reads the log itself.
    logged_merge_held: bool,
    /// The merge deleted the branch: the tab is not opened again with the window, whatever a
    /// Refresh since reads.
    branch_deleted: bool,
    /// What a merge would do now, read with the review by a dry run.
    preview: Preview,
    /// Whether the merge deletes the branch once it lands; on unless the person turns it off.
    delete_branch: bool,
    show_conflicts: bool,
    /// Someone else wrote to the branch after this review was read.
    newer: bool,
    /// The review being read has been read for longer than [`SLOW_READ`]: it says the server is
    /// still working out the changes.
    reading_slowly: bool,
    /// Another writer changed the schema while the review being read was read: the review it
    /// finishes with is newer at once.
    schema_moved_while_loading: bool,
    /// Fixes asked for and not yet back, the one out and those waiting for it.
    fixes_running: usize,
    /// Fixes waiting for the one out: each is sent bound to the head the one before left.
    fix_queue: VecDeque<Fix>,
    fix_out: bool,
    /// What each fix asked for and not back yet shows, by its change's key: a Refresh while it
    /// is out keeps its card showing it, so the fix is not asked for a second time.
    fixes_in_flight: HashMap<String, FixState>,
    /// The session saw the branch's head move while a fix or the merge was out; compared once
    /// they are back, since each moves the bound head itself.
    head_moved_while_writing: bool,
    /// The session asks after the reviewed branch's head while the review is open.
    _head_watch: Option<HeadWatch>,
    _target_watch: HeadWatch,
    /// The dry run is for heads that moved (a fix landed, the target moved) and is read again
    /// once no fix or merge is out.
    preview_again: bool,
    /// The target moved since the dry run: it is read again at the next frame the review is
    /// drawn in ([`ReviewView::preview_moved`]), and a hidden review reads nothing.
    preview_owed: bool,
    /// The review is read when it is next drawn ([`Self::owe_read`]): a review restored behind
    /// another tab reads no diff, nor after a new token, until it is shown.
    read_owed: bool,
    /// The target's head as the session knew it when the dry run was asked for.
    preview_target: Option<String>,
    _load_task: Option<Task<()>>,
    /// Marks the review being read as slow once [`SLOW_READ`] has passed.
    _slow_task: Option<Task<()>>,
    _names_task: Option<Task<()>>,
    _preview_task: Option<Task<()>>,
    _merge_task: Option<Task<()>>,
    _search_task: Option<Task<()>>,
    /// The review grouped again under a schema that arrived since it was grouped.
    _regroup_task: Option<Task<()>>,
    /// The fix out: they go one at a time.
    _fix_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ItemEvent> for ReviewView {}

impl Focusable for ReviewView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Item for ReviewView {
    /// The node whose card holds the selected change (spec 020).
    fn inspected(&mut self, _cx: &mut Context<Self>) -> Option<Inspected> {
        self.selected_node().map(Inspected::Node)
    }

    /// The list of changes is a cached view of its own, and the search a field beside it: the
    /// pane draws the review uncached, so a key in the field leaves the list as it was.
    fn caches_its_parts(&self) -> bool {
        true
    }

    fn tab_title(&self, _cx: &App) -> SharedString {
        "Review".into()
    }

    fn branch(&self, _cx: &App) -> Option<String> {
        Some(self.branch.clone())
    }

    fn tab_icon(&self, _cx: &App) -> Option<IconName> {
        Some(IconName::GitBranch)
    }

    fn thing(&self, _cx: &App) -> Option<studio_actions::Thing> {
        Some(studio_actions::Thing::Branch(self.branch.clone()))
    }

    fn views(&self, _cx: &App) -> Vec<ViewLink> {
        vec![
            ViewLink::current(ViewKind::Review),
            ViewLink::to(ViewKind::History),
        ]
    }

    fn view_action(&self, kind: ViewKind, _cx: &App) -> Option<Box<dyn gpui::Action>> {
        (kind == ViewKind::History).then(|| {
            Box::new(studio_actions::graph::OpenBranchHistory {
                branch: self.branch.clone(),
                preview: true,
            }) as Box<dyn gpui::Action>
        })
    }

    fn dedupe_key(&self, _cx: &App) -> Option<SharedString> {
        Some(review_key(&self.branch, &self.target).into())
    }

    fn serialize(&self, _cx: &App) -> Option<SavedItem> {
        (!self.branch_deleted).then(|| SavedItem {
            kind: "review".into(),
            data: serde_json::json!({ "branch": self.branch, "target": self.target }),
        })
    }

    fn is_stale(&self, _cx: &App) -> bool {
        self.newer || self.bound_head != self.reviewed_head()
    }
}

/// The dedupe key of a review tab.
pub fn review_key(branch: &str, target: &str) -> String {
    format!("review:{branch}->{target}")
}

impl ReviewView {
    pub fn new(
        session: Entity<GraphSession>,
        branch: String,
        target: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Filter changes", window, cx);
            editor
        });
        let search_subscription = cx.subscribe(&search, |this, _, event: &EditorEvent, cx| {
            if let EditorEvent::BufferEdited = event {
                // Once typing pauses: each search goes through every change.
                this.search_after(Some(SEARCH_DELAY), cx);
            }
        });
        let subscription =
            cx.subscribe(&session, |this, _, event: &SessionEvent, cx| match event {
                SessionEvent::HeadMoved { branch, .. } if *branch == this.branch => {
                    this.compare_head(cx)
                }
                // The dry run merged into the target as it was. It is read again when the review
                // is next drawn: a review behind another tab asks the server nothing meanwhile.
                SessionEvent::HeadMoved { branch, head }
                    if *branch == this.target
                        && this.preview_target.as_deref() != Some(head.as_str()) =>
                {
                    this.preview_owed = true;
                    cx.notify();
                }
                SessionEvent::SchemaChanged => this.schema_changed(cx),
                SessionEvent::SchemaMoved => this.schema_moved(cx),
                SessionEvent::CredentialChanged => this.credential_changed(cx),
                SessionEvent::ActivityChanged => this.activity_changed(cx),
                SessionEvent::BranchesChanged => this.branches_changed(cx),
                // Merge, and deleting the branch with it, follow what the credential may do. An
                // answer dropped (a 403, a new token) is read again; one held asks nothing.
                SessionEvent::AccessChanged => {
                    let scope = AccessScope::branch_into(&this.branch, &this.target);
                    this.session
                        .update(cx, |session, cx| session.read_access(scope, cx));
                    cx.notify();
                }
                _ => {}
            });
        let head_watch = session.update(cx, |session, cx| session.watch_head(&branch, cx));
        // What the credential may do with the branch and its target, merging included: read
        // once per credential, so a review opened again asks nothing.
        session.update(cx, |session, cx| {
            session.read_access(AccessScope::branch_into(&branch, &target), cx)
        });
        let target_watch = session.update(cx, |session, cx| session.watch_head(&target, cx));
        let answers = {
            let session = session.clone();
            cx.new(|cx| crate::answers::ReviewAnswers::new(session, cx))
        };
        // The answers draw themselves; the review draws them again when they change.
        let answers_subscription = cx.observe(&answers, |_, _, cx| cx.notify());
        let mut view = Self {
            answers,
            session,
            branch,
            target,
            scope: None,
            search,
            searched: Searched::default(),
            focus_handle: cx.focus_handle(),
            load: LoadState::Loading { folded: 0 },
            data: None,
            cards: Vec::new(),
            rows: Vec::new(),
            types: Vec::new(),
            draft: Draft::default(),
            conflicted: Conflicted::default(),
            digest: outline::Digest::default(),
            #[cfg(test)]
            digests_made: 0,
            selected_leaf: None,
            finishing: None,
            plan_basis: 0,
            bar_guard: finish::BarGuard::default(),
            #[cfg(test)]
            drawn_controls: Default::default(),
            relations: record::Relations::default(),
            selected: None,
            inspected: None,
            names: NodeNames::default(),
            names_at: None,
            card_lines: CardLines::default(),
            list_state: ListState::new(0, ListAlignment::Top, px(800.)),
            conflict_list: ListState::new(0, ListAlignment::Top, px(800.)),
            bound_head: None,
            summary: String::new(),
            made_by: String::new(),
            folded_large: false,
            list_view: Self::rows_view(cx),
            ai_summary: SummaryState::None,
            collapsed_types: HashSet::new(),
            whole_texts: HashSet::new(),
            shown_bookkeeping: HashSet::new(),
            merge: MergeState::Idle,
            logged_merge_held: false,
            branch_deleted: false,
            preview: Preview::Unread,
            delete_branch: true,
            show_conflicts: false,
            newer: false,
            reading_slowly: false,
            schema_moved_while_loading: false,
            fixes_running: 0,
            fix_queue: VecDeque::new(),
            fix_out: false,
            fixes_in_flight: HashMap::new(),
            head_moved_while_writing: false,
            _head_watch: Some(head_watch),
            _target_watch: target_watch,
            preview_again: false,
            preview_owed: false,
            read_owed: false,
            preview_target: None,
            _load_task: None,
            _slow_task: None,
            _names_task: None,
            _preview_task: None,
            _merge_task: None,
            _search_task: None,
            _regroup_task: None,
            _fix_task: None,
            _subscriptions: vec![
                subscription,
                search_subscription,
                answers_subscription,
                // The inspector shows the selected change's node (spec 020).
                cx.observe_self(|this, cx| this.report_selection(cx)),
            ],
        };
        // Read as any Refresh is, once shown: a merge of these branches whose response was lost
        // and may still land, sent from a review closed since or open elsewhere, is where this
        // one starts, from the session's log.
        view.owe_read(cx);
        view.logged_merge_held = view.logged_merge_may_land(cx);
        view
    }

    /// Reads the review again from the branch head when it is next drawn ([`Self::read_owed`]),
    /// as [`Self::reload`] does at once.
    fn owe_read(&mut self, cx: &mut Context<Self>) {
        self.load = LoadState::Loading { folded: 0 };
        self.read_owed = true;
        cx.notify();
    }

    /// The session logged an outcome, recorded what a target's history showed of a lost merge,
    /// or sent or answered a read. What another review of these branches recorded for the lost
    /// merge this one holds, and could not tell of, is this one's too. Merge and the fixes follow
    /// the log's newest merge of these branches, so the review draws again when what it says
    /// changes, and a fix refused while it might land may be asked for again.
    fn activity_changed(&mut self, cx: &mut Context<Self>) {
        let mut settled = false;
        if let MergeState::Unknown {
            landed: landed @ (Check::NotReached | Check::Unread),
            sent,
            ..
        } = &mut self.merge
            && let Some(logged) = self
                .session
                .read(cx)
                .merge_sent(&self.branch, &self.target, sent)
                .and_then(|merge| merge.settled)
        {
            *landed = logged.into();
            settled = true;
        }
        let held = self.logged_merge_may_land(cx);
        if settled || held != self.logged_merge_held {
            self.logged_merge_held = held;
            self.offer_fixes_again(cx);
            if settled {
                cx.emit(ItemEvent::UpdateTab);
            }
            cx.notify();
        }
    }

    /// The branch list was read. A reviewed branch it no longer holds was deleted: by the delete
    /// of a merge whose answer was lost and that landed, or outside Studio. Like one the merge
    /// said it deleted, its head is not watched, nothing is fixed on it, and its review is not
    /// opened again with the window. A deleted branch the list holds again was made again under
    /// its name: another branch, whose head is watched and whose review is read afresh, as the
    /// tab is reused for it.
    fn branches_changed(&mut self, cx: &mut Context<Self>) {
        let Some(listed) = self
            .session
            .read(cx)
            .branches
            .loaded()
            .map(|branches| branches.contains(&self.branch))
        else {
            return;
        };
        match (self.branch_deleted, listed) {
            (false, false) => {
                self._head_watch = None;
                self.branch_deleted = true;
            }
            (true, true) => {
                let branch = self.branch.clone();
                self._head_watch = Some(
                    self.session
                        .update(cx, |session, cx| session.watch_head(&branch, cx)),
                );
                self.branch_deleted = false;
                self.merge = MergeState::Idle;
                // Nothing of the deleted branch's review holds for this one: not a commit it was
                // scoped to, which this branch may not hold, nor the decisions made on its
                // changes.
                self.scope = None;
                self.draft = Draft::default();
                self.finishing = None;
                self.whole_texts.clear();
                self.shown_bookkeeping.clear();
                // Its folds are the deleted branch's: this branch's long types fold at first again.
                self.collapsed_types.clear();
                self.folded_large = false;
                self.reload(cx);
            }
            _ => return,
        }
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// The session's schema was loaded, applied, or names nodes otherwise: the review shown is
    /// grouped again under it. One being read compares its schema once it is in.
    fn schema_changed(&mut self, cx: &mut Context<Self>) {
        if matches!(self.load, LoadState::Ready) {
            self.regroup(cx);
        }
        cx.notify();
    }

    /// The session reads under a new token, which may see less than the one the cards, their
    /// names and the dry run were read with: none of them shows while the review is read again
    /// under it, the names included, which a Refresh otherwise keeps.
    ///
    /// Everything the old token read goes: the cards, the counts, the banners and the scope
    /// menu's commits with the review it read, and the merge base and commits since the fork a
    /// scope change would take. A read the new token is refused leaves none of it. Decisions
    /// are the person's and stay. A fix asked for and not back is still sent, bound to the
    /// head the one before it left, and the server judges it under the new token.
    fn credential_changed(&mut self, cx: &mut Context<Self>) {
        self.close_finish_unstarted();
        self.data = None;
        self.refresh_digest();
        self.cards.clear();
        self.rows.clear();
        self.types.clear();
        self.relations = record::Relations::default();
        self.list_state.reset(0);
        self.selected = None;
        self.searched = Searched::default();
        self.summary.clear();
        // The model's summary names what the old token read: it goes, with a call under way.
        self.ai_summary = SummaryState::None;
        self._search_task = None;
        self._regroup_task = None;
        if self.fixes_running == 0 {
            self.bound_head = None;
        }
        self.names.clear();
        self._names_task = None;
        self.set_preview(Preview::Unread);
        self._preview_task = None;
        // A read under way is the old token's: landing, it would show its cards.
        self._load_task = None;
        self._slow_task = None;
        self.reading_slowly = false;
        self.owe_read(cx);
    }

    /// Another writer's schema: the cards were made under the one before, as are those of a
    /// review being read, which keeps it for when it finishes.
    fn schema_moved(&mut self, cx: &mut Context<Self>) {
        if matches!(self.load, LoadState::Loading { .. }) {
            self.schema_moved_while_loading = true;
        }
        if !self.newer {
            self.mark_newer(cx);
        }
    }

    /// Groups the review again when it was grouped under another schema than the session's,
    /// off the main thread: its cards pair moved relationships, say what cannot be reverted and
    /// show their rows by the schema they are drawn with. A tab opened again with the window can
    /// finish reading before the schema loads. The changes stay as read: a schema changes how
    /// they are grouped, not what the branch changed.
    fn regroup(&mut self, cx: &mut Context<Self>) {
        let schema = self.session.read(cx).schema_model();
        let Some(data) = &self.data else { return };
        if SchemaModel::same_held(data.schema.as_ref(), schema.as_ref()) {
            // Grouped as the session's schema groups: a regroup under way is for one since gone.
            self._regroup_task = None;
            return;
        }
        let folded = data.folded.clone();
        let marks = data.marks.clone();
        self._regroup_task = Some(cx.spawn(async move |this, cx| {
            let (grouping, made_with) = (folded.clone(), schema.clone());
            let (groups, leaves, index) = cx
                .background_executor()
                .spawn(async move {
                    let groups = EntityGroups::new(&grouping, schema.as_deref());
                    let leaves = Leaves::new(&grouping, &groups, schema.as_deref(), &marks);
                    let index: Arc<[outline::OutlineType]> =
                        outline::index(&grouping, &groups).into();
                    (groups, leaves, index)
                })
                .await;
            this.update(cx, |this, cx| {
                // The place in the outline, by what its rows are, before they are numbered anew.
                let place = this.outline_place();
                // Grouped for a review read again since: that one compares its own schema.
                let Some(data) = this
                    .data
                    .as_mut()
                    .filter(|data| Arc::ptr_eq(&data.folded, &folded))
                else {
                    return;
                };
                data.groups = groups;
                data.schema = made_with;
                data.card_rows = CardRows::default();
                data.leaves = leaves;
                data.outline = index;
                let ends = data.groups.unnamed_ends();
                let head = data.head.clone();
                this.lay_out_at(place);
                this.refresh_digest();
                this.read_names(ends, head, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn reviewed_head(&self) -> Option<String> {
        self.data.as_ref().and_then(|d| d.head.clone())
    }

    /// Reads the review again from the branch head. Decisions are kept, by leaf.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.read_again(None, cx);
    }

    /// Reads the review again: from the merge base and the commits since the fork in `held`,
    /// read for heads the branch and its target still stand at, else from the branch head.
    fn read_again(&mut self, held: Option<ForkRead>, cx: &mut Context<Self>) {
        self.load = LoadState::Loading { folded: 0 };
        self.reading_slowly = false;
        self._slow_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW_READ).await;
            this.update(cx, |this, cx| {
                this.reading_slowly = true;
                cx.notify();
            })
            .ok();
        }));
        self.newer = false;
        self.schema_moved_while_loading = false;
        self.show_conflicts = false;
        // A merge out keeps its state and its task. One whose lost response the target's
        // history did not settle is settled by reading that history again, never by merging
        // again (constitution III); so is the newest merge of these branches the session's log
        // holds, sent by a review closed since or open elsewhere, when it may still land.
        if !self.merging() {
            if self.merge_unsettled() {
                self.settle_merge(cx);
            } else if let Some((reason, sent)) = self.logged_lost_merge(cx) {
                self.merge = MergeState::Unknown {
                    reason,
                    landed: Check::Reading,
                    sent,
                };
                self.settle_merge(cx);
            } else {
                self.merge = MergeState::Idle;
            }
        }
        let session = self.session.clone();
        let branch = self.branch.clone();
        let target = self.target.clone();
        let scope = self.scope.clone();
        self._load_task = Some(cx.spawn(async move |this, cx| {
            let folded = |folded, cx: &mut AsyncApp| {
                this.update(cx, |this, cx| this.show_folded(folded, cx))
                    .ok();
            };
            let result = read_review(session, branch, target, scope, held, &folded, cx).await;
            // The search's matches among the changes read, found off the main thread too.
            let searched = match &result {
                Ok(data) => {
                    let query = this
                        .update(cx, |this, cx| this.search_text(cx))
                        .unwrap_or_default();
                    let (texts, text) = (data.search.clone(), query.clone());
                    let matched = cx
                        .background_executor()
                        .spawn(async move { texts.matches(&text) })
                        .await;
                    Searched { query, matched }
                }
                Err(_) => Searched::default(),
            };
            this.update(cx, |this, cx| this.finish_load(result, searched, cx))
                .ok();
        }));
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    fn finish_load(
        &mut self,
        result: Result<ReviewData, String>,
        searched: Searched,
        cx: &mut Context<Self>,
    ) {
        self.reading_slowly = false;
        self._slow_task = None;
        // A summary not yet confirmed was made from the review shown until now.
        self.close_finish_unstarted();
        match result {
            Ok(data) => {
                self.cards = vec![
                    CardState {
                        fix: FixState::Idle
                    };
                    data.folded.changes.len()
                ];
                // A fix still out keeps its card showing it, so it is not asked for again.
                for (key, fix) in &self.fixes_in_flight {
                    if let Some(&ix) = data.by_key.get(key) {
                        self.cards[ix].fix = fix.clone();
                    }
                }
                if self.bound_head != data.head {
                    self.ai_summary = SummaryState::None;
                }
                self.bound_head = data.head.clone();
                let schema_moved = std::mem::take(&mut self.schema_moved_while_loading);
                self.newer = data.moved_while_reading || schema_moved;
                self.summary = self.summary_of(&data);
                self.made_by = self.made_by_of(&data);
                let ends = data.groups.unnamed_ends();
                let head = data.head.clone();
                let changed = !data.folded.changes.is_empty();
                // Typed while the changes were gone through: gone through again for the text.
                let typed_since = searched.query != self.search_text(cx);
                self.searched = searched;
                // Asked at the commits reviewed: the fork, and the head the cards show.
                let (whole, fork, reviewed) =
                    (self.scope.is_none(), data.fork.clone(), data.head.clone());
                self.answers
                    .update(cx, |answers, cx| answers.compare(whole, fork, reviewed, cx));
                self.data = Some(data);
                self.load = LoadState::Ready;
                self.selected = None;
                // Folded before the first layout, so the outline is laid out once.
                self.fold_large_once();
                self.lay_out();
                // The changes are new: what the draft comes to is worked out again.
                self.refresh_digest();
                if typed_since {
                    self.search_after(None, cx);
                }
                self.read_names(ends, head, cx);
                self.set_preview(Preview::Unread);
                self._preview_task = None;
                // A head that moved while this was read, a fix of this review's included, is
                // offered as newer: the cards show the head read. Compared before the dry run,
                // which is not read for a head the cards no longer show.
                self.compare_head(cx);
                // Read now, or once the fix or merge out is back.
                if changed {
                    self.preview_moved(cx);
                }
                // A schema that arrived while this was read groups it again.
                self.regroup(cx);
            }
            Err(error) => self.load = LoadState::Failed(error.into()),
        }
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// Reads the names of the nodes the review knows only by id, at the head it read. A name
    /// read at that head is not read again, so a Refresh at the same head keeps showing it; a
    /// review read at another head reads every name again, since a merge into the branch (or
    /// the branch deleted and made again) may have renamed a node it did not change. The names
    /// shown stay until the new ones replace them, and stay if they cannot be read.
    fn read_names(
        &mut self,
        ends: Vec<(String, String)>,
        head: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let moved = self.names_at != head;
        let missing: Vec<_> = ends
            .iter()
            .filter(|end| moved || !self.names.contains_key(*end))
            .cloned()
            .collect();
        if missing.is_empty() {
            self._names_task = None;
            return;
        }
        // At a new head, the nodes shown now: once their names land, those of nodes no longer
        // shown go, so the names held follow what the review shows.
        let shown: Option<std::collections::HashSet<(String, String)>> =
            moved.then(|| ends.into_iter().collect());
        let names = self.session.update(cx, |session, cx| {
            session.node_names(missing, head.clone(), cx)
        });
        self._names_task = Some(cx.spawn(async move |this, cx| {
            let (names, answered) = names.await;
            this.update(cx, |this, cx| {
                if let Some(shown) = shown {
                    this.names.retain(|end, _| shown.contains(end));
                }
                // A read that failed leaves the names it would have replaced shown, and is read
                // again at the next ask, rather than taken as the head's.
                if answered {
                    this.names_at = head;
                }
                this.names.extend(names);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Asks what a merge would do now, by a dry run: the branch reads as merging cleanly, or
    /// its conflicts show before anyone merges. A dry run that cannot be read says nothing.
    fn read_preview(&mut self, cx: &mut Context<Self>) {
        self.set_preview(Preview::Reading);
        self.preview_target = self.session.read(cx).head(&self.target).map(str::to_owned);
        let read = self.session.update(cx, |session, cx| {
            session.merge_preview(&self.branch, &self.target, cx)
        });
        self._preview_task = Some(cx.spawn(async move |this, cx| {
            let preview = match read.await {
                Ok(graph_client::MergePreview::Merges(outcome)) => Preview::Merges(outcome),
                Ok(graph_client::MergePreview::Conflicts(conflicts)) => {
                    Preview::Conflicts(Conflicts::new(conflicts))
                }
                Err(_) => Preview::Unread,
            };
            this.update(cx, |this, cx| {
                this.set_preview(preview);
                cx.notify();
            })
            .ok();
        }));
    }

    /// The heads the dry run merged moved: it is read again for them, once no fix or merge is
    /// out; a review being read reads its own.
    fn preview_moved(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.load, LoadState::Ready) {
            return;
        }
        // The cards show a head another writer has moved past: a dry run now would merge
        // changes they do not show. Refresh reads it with the review.
        if self.newer {
            self.preview_again = false;
            self.set_preview(Preview::Unread);
            self._preview_task = None;
            return;
        }
        if self.fixes_running > 0 || self.merging() {
            self.preview_again = true;
            return;
        }
        self.preview_again = false;
        // A merge's own outcome shows in its place.
        if !matches!(self.merge, MergeState::Idle) {
            return;
        }
        let changed = self
            .data
            .as_ref()
            .is_some_and(|data| !data.folded.changes.is_empty());
        // A merge the credential may not make is not previewed: the dry run asks the server
        // what that merge would do.
        if self.scope.is_none() && changed && self.merge_refusal(cx).is_none() {
            self.read_preview(cx);
        } else {
            self.set_preview(Preview::Unread);
        }
    }

    /// What a merge would do now, as the dry run says. The footer's plan and whether it may run
    /// rest on it, so a summary not yet confirmed closes ([`Self::plan_moved`]).
    fn set_preview(&mut self, preview: Preview) {
        self.preview = preview;
        self.plan_moved();
    }

    /// The conflicts the conflicts view lists: a merge's, else a dry run's.
    fn conflicts(&self) -> Option<&Conflicts> {
        match (&self.merge, &self.preview) {
            (MergeState::Conflicts(conflicts), _) => Some(conflicts),
            (MergeState::Idle, Preview::Conflicts(conflicts)) => Some(conflicts),
            _ => None,
        }
    }

    fn change_count(&self) -> usize {
        self.data.as_ref().map_or(0, |d| d.folded.changes.len())
    }

    /// The group whose card a change is reviewed on.
    fn group_of(&self, change: usize) -> Option<usize> {
        self.data.as_ref()?.groups.home.get(change).copied()
    }

    fn row_of_group(&self, group: usize) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| matches!(row, outline::Row::Entity { group: g, .. } if *g == group))
    }

    /// The node whose card holds the selected change, as the inspector shows it (spec 020): a
    /// change of its own, or of a relationship reviewed on its card. It is read where the
    /// review reads it, and held there, so it is read-only as the review is: at the reviewed
    /// head, or, for a node the branch removes, at the fork, where it last was. None for an
    /// edge whose type the schema lacks, which has a card of its own and no node.
    fn selected_node(&self) -> Option<InspectedNode> {
        let data = self.data.as_ref()?;
        let at = *data.groups.home.get(self.selected?)?;
        let group = data.groups.groups.get(at)?;
        if group.is_edge {
            return None;
        }
        // What the branch does to the node itself; one standing only for its relationships is
        // unchanged, and read at the head as a changed one is.
        let removed = group.change.is_some_and(|own| {
            change_cards::kind_of_change(&data.folded.changes[own]) == ChangeKind::Removed
        });
        let commit = if removed {
            data.fork.clone()
        } else {
            data.head.clone()
        }?;
        Some(InspectedNode {
            type_name: group.type_name.clone(),
            id: group.id.clone(),
            at_commit: Some(commit),
            snapshot: None,
        })
    }

    /// Tells the workspace when the selected change's node is another one, or none: called
    /// whenever the review notifies, so every way the selection and the changes move is seen
    /// (a key, a click, a conflict's "Show change", a review read again at another head).
    fn report_selection(&mut self, cx: &mut Context<Self>) {
        let node = self.selected_node();
        if node != self.inspected {
            self.inspected = node;
            cx.emit(ItemEvent::Selected);
        }
    }

    /// Selects a change, on its entity's card, and scrolls the card into view. Shown in the
    /// record, its entity's changes are looked at, as a message read is (spec 054).
    fn select(&mut self, change: usize, cx: &mut Context<Self>) {
        if let Some(group) = self.group_of(change) {
            let leaves = self.level_leaves(outline::Level::Entity(group));
            self.look(&leaves, true, cx);
        }
        if change < self.change_count() {
            if self.group_of(change) != self.selected_group_ix() {
                self.selected_leaf = None;
            }
            self.selected = Some(change);
            if let Some(group) = self.group_of(change) {
                // A change selected from elsewhere (a conflict's "Show change", a relationship
                // line, N) whose type is folded shows: the type opens. One a search hides stays
                // hidden, and the keys do not act on it ([`Self::cards_shown`]).
                if self.row_of_group(group).is_none() && self.unfold_type_of(group) {
                    self.lay_out_in_place();
                    // Laid out with the card still hidden (a search hides it), the selection
                    // would move to the first card shown, and the keys act on that one: the
                    // change asked for stays selected, and they act on nothing.
                    self.selected = Some(change);
                }
                if let Some(row) = self.row_of_group(group) {
                    self.list_state.scroll_to_reveal_item(row);
                }
            }
            cx.notify();
        }
    }

    /// Opens the folded type `group` is in; whether it was folded.
    fn unfold_type_of(&mut self, group: usize) -> bool {
        let Some(group) = self
            .data
            .as_ref()
            .and_then(|data| data.groups.groups.get(group))
        else {
            return false;
        };
        let key = (group.is_edge, group.type_name.clone());
        self.collapsed_types.remove(&key)
    }

    /// The groups the search leaves, in list order.
    fn visible_groups(&self) -> Vec<usize> {
        self.rows
            .iter()
            .filter_map(|row| match row {
                outline::Row::Entity { group, .. } => Some(*group),
                outline::Row::Type(_) => None,
            })
            .collect()
    }

    /// Moves to the next or previous entity, selecting its own change (or its first
    /// relationship's).
    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(data) = &self.data else { return };
        let visible = self.visible_groups();
        let Some(&first) = visible.first() else {
            return;
        };
        let next = match self
            .selected
            .and_then(|s| data.groups.home.get(s))
            .and_then(|g| visible.iter().position(|ix| ix == g))
        {
            Some(at) if forward => visible[(at + 1).min(visible.len() - 1)],
            Some(at) => visible[at.saturating_sub(1)],
            None => first,
        };
        if let Some(change) = data.groups.groups[next].primary() {
            self.select(change, cx);
        }
    }

    fn select_next(&mut self, _: &NextChange, _: &mut Window, cx: &mut Context<Self>) {
        self.step(true, cx);
    }

    fn select_previous(&mut self, _: &PreviousChange, _: &mut Window, cx: &mut Context<Self>) {
        self.step(false, cx);
    }

    fn search_text(&self, cx: &App) -> String {
        self.search.read(cx).text(cx).trim().to_lowercase()
    }

    /// Shows only the cards matching the search, once typing has paused for `delay`: the
    /// changes' texts are gone through off the main thread, since a review holds up to 50,000
    /// changes. The latest search wins, and one made for a review read again since is let go.
    fn search_after(&mut self, delay: Option<Duration>, cx: &mut Context<Self>) {
        self._search_task = Some(cx.spawn(async move |this, cx| {
            if let Some(delay) = delay {
                cx.background_executor().timer(delay).await;
            }
            let Ok(Some((texts, query))) = this.update(cx, |this, cx| {
                let texts = this.data.as_ref()?.search.clone();
                Some((texts, this.search_text(cx)))
            }) else {
                return;
            };
            let (scanned, text) = (texts.clone(), query.clone());
            let matched = cx
                .background_executor()
                .spawn(async move { scanned.matches(&text) })
                .await;
            this.update(cx, |this, cx| {
                if this
                    .data
                    .as_ref()
                    .is_some_and(|data| data.search.is(&texts))
                {
                    this.searched = Searched { query, matched };
                    this.lay_out();
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Lays the outline out as the search and the folds leave it, keeping the selection while
    /// its entity shows, else selecting the first shown.
    fn lay_out(&mut self) {
        let Some(data) = &self.data else { return };
        (self.rows, self.types) = outline::rows(
            data,
            self.searched.matched.as_deref(),
            &self.collapsed_types,
        );
        // The types' marks are by the types shown: worked out again as their rows are drawn.
        self.digest.types.borrow_mut().clear();
        let Some(data) = &self.data else { return };
        self.list_state.reset(self.rows.len());
        let visible = self.visible_groups();
        let shown = self
            .selected
            .and_then(|s| data.groups.home.get(s))
            .is_some_and(|g| visible.contains(g));
        if !shown {
            let first = visible.first().copied();
            self.selected = first.and_then(|group| data.groups.groups[group].primary());
            // Shown in the record, it is looked at, as the first message a mailbox opens on is.
            if let Some(group) = first {
                let leaves = self.level_leaves(outline::Level::Entity(group));
                self.note_looked(&leaves, true);
            }
        }
    }

    /// Folds a type to its row in the outline, or unfolds it.
    fn toggle_type(&mut self, key: (bool, String), cx: &mut Context<Self>) {
        if !self.collapsed_types.remove(&key) {
            self.collapsed_types.insert(key);
        }
        self.lay_out_in_place();
        cx.notify();
    }

    /// What group `group` of the review as read is ([`group_id`]).
    fn group_id(&self, group: usize) -> Option<GroupId> {
        self.data.as_ref()?.groups.groups.get(group).map(group_id)
    }

    /// [`Self::lay_out`] again, keeping the place the person scrolled to: the row at the top,
    /// by what it is, and how far into it ([`Self::lay_out_at`]).
    fn lay_out_in_place(&mut self) {
        let place = self.outline_place();
        self.lay_out_at(place);
    }

    /// What outline row `row` is, whatever its place: the branch, a type by kind and name, an
    /// entity by what it is ([`group_id`]).
    fn row_key(&self, row: outline::Row) -> Option<RowKey<'_>> {
        Some(match row {
            outline::Row::Type(at) => {
                let t = self.types.get(at)?;
                RowKey::Type(t.is_edge, &t.type_name)
            }
            outline::Row::Entity { group, .. } => {
                let group = self.data.as_ref()?.groups.groups.get(group)?;
                RowKey::Entity(group.is_edge, &group.type_name, &group.id)
            }
        })
    }

    /// Where the outline is scrolled to, by its rows' identities: read before the rows are
    /// numbered anew (a fold, a search, a regroup).
    fn outline_place(&self) -> OutlinePlace {
        OutlinePlace {
            top: self.list_state.logical_scroll_top(),
            keys: self
                .rows
                .iter()
                .map(|&row| self.row_key(row).map(RowKey::id))
                .collect(),
        }
    }

    /// [`Self::lay_out`], then the row that was at the top back at the top, as far into it as
    /// it was, wherever it is now: a fold or a decision above it leaves the reader where they
    /// were. Gone, the nearest row before it that is still there takes its place, else the
    /// nearest after it.
    fn lay_out_at(&mut self, place: OutlinePlace) {
        self.lay_out();
        let now: collections::FxHashMap<u64, usize> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(ix, &row)| Some((self.row_key(row)?.id(), ix)))
            .collect();
        let top = place.top.item_ix.min(place.keys.len().saturating_sub(1));
        let before = (0..=top).rev();
        let after = top + 1..place.keys.len();
        let found = before.chain(after).find_map(|old| {
            let key = (*place.keys.get(old)?)?;
            Some((old, *now.get(&key)?))
        });
        if let Some((old, ix)) = found {
            let offset_in_item = if old == place.top.item_ix {
                place.top.offset_in_item
            } else {
                px(0.)
            };
            self.list_state.scroll_to(gpui::ListOffset {
                item_ix: ix,
                offset_in_item,
            });
        }
    }

    /// What the scope menu lists, the review's own commits shared, and the scope shown.
    pub(crate) fn scope_menu_input(&self) -> (Arc<[ReviewCommit]>, Option<String>) {
        let commits = self
            .data
            .as_ref()
            .map_or_else(|| Vec::new().into(), |data| data.commits.clone());
        (commits, self.scope.clone())
    }

    /// Reviews everything since the fork (`None`) or one commit, reading again. The merge base
    /// and the commits since the fork read for the heads the review shows are taken as held
    /// while those heads stand: a scope change reads only what the new scope shows.
    pub(crate) fn set_scope(&mut self, scope: Option<String>, cx: &mut Context<Self>) {
        if self.scope != scope {
            let held = self.held_fork_read(cx);
            self.scope = scope;
            // A summary of the scope left is not this one's, though the head is the same.
            self.ai_summary = SummaryState::None;
            self.read_again(held, cx);
        }
    }

    /// The merge base and the commits since the fork the review read, while the heads they
    /// answer for stand as far as Studio knows: no other writer's commit or schema seen on the
    /// branch since (`newer`), no fix of this review's landed, and the session seeing neither
    /// branch at another commit. A head that moved unseen is offered as newer once seen, as for
    /// any review.
    fn held_fork_read(&self, cx: &App) -> Option<ForkRead> {
        let read = self.data.as_ref()?.fork_read.as_ref()?;
        let session = self.session.read(cx);
        let moved =
            |branch: &str, head: &str| session.head(branch).is_some_and(|seen| seen != head);
        let stands = !self.newer
            && self.bound_head.as_deref() == Some(read.head.as_str())
            && !moved(&self.branch, &read.head)
            && !moved(&self.target, &read.target_head);
        stands.then(|| read.clone())
    }

    /// Whether the keys may act on the entities: they are on screen. A review being read again
    /// keeps what it read before, under "Reading changes…", an error or the conflicts list, and
    /// a key there would decide on an entity nobody sees.
    fn cards_shown(&self) -> bool {
        matches!(self.load, LoadState::Ready)
            && !self.show_conflicts
            // The selected change's entity among them: one a search or a folded type hides is
            // not acted on.
            && self
                .selected
                .and_then(|change| self.group_of(change))
                .is_none_or(|group| self.row_of_group(group).is_some())
    }

    /// Whether this review takes decisions (spec 054): [`Self::decides_not`] says no reason.
    fn decides(&self) -> bool {
        self.decides_not().is_none()
    }

    /// Why this review takes no decisions and opens no summary now, when it does not. A
    /// decision is on the changes as read, so the review must show what the whole branch holds
    /// at the head it was read at: not one commit, not a read cut short, not a branch since
    /// deleted, nor a head another writer or this review's own writes (an undo, an edit) have
    /// moved past. Those are read again first.
    fn decides_not(&self) -> Option<String> {
        let Some(data) = self
            .data
            .as_ref()
            .filter(|_| matches!(self.load, LoadState::Ready))
        else {
            return Some("The review is not read yet".to_owned());
        };
        if self.scope.is_some() {
            return Some(format!(
                "Review all of {}'s commits to decide on them",
                self.branch
            ));
        }
        if self.branch_deleted {
            return Some(format!("{} was deleted", self.branch));
        }
        if data.partial {
            return Some(format!(
                "{} holds more than {} changes, the most a review reads: merge it whole with \
                 `omnigraph branch merge {} --into {}`, or split it into smaller branches",
                self.branch,
                group_digits(REVIEW_CHANGE_CAP),
                self.branch,
                self.target
            ));
        }
        if self.newer {
            return Some(format!(
                "{} changed after this review was read: Refresh, then decide what is new",
                self.branch
            ));
        }
        match (&self.bound_head, &data.head) {
            (Some(bound), Some(head)) if bound == head => None,
            (Some(bound), Some(_)) => Some(format!(
                "Your writes moved {} to {}: Refresh to decide on what it holds now",
                self.branch,
                short_commit_id(bound)
            )),
            _ => Some("The head this review was read at is not known: Refresh".to_owned()),
        }
    }

    /// The group of the selected change.
    fn selected_group_ix(&self) -> Option<usize> {
        self.group_of(self.selected?)
    }

    /// The leaves a level selects: the selected entity's, its type's as the outline lists it,
    /// or the whole branch's.
    fn level_leaves(&self, level: outline::Level) -> Vec<usize> {
        let Some(data) = &self.data else {
            return Vec::new();
        };
        match level {
            outline::Level::Branch => data.leaves.all(),
            outline::Level::Type(at) => self
                .types
                .get(at)
                .map(|t| {
                    t.groups
                        .iter()
                        .flat_map(|&g| data.leaves.of_group(g).iter().copied())
                        .collect()
                })
                .unwrap_or_default(),
            outline::Level::Entity(group) => data.leaves.of_group(group).to_vec(),
        }
    }

    /// The leaves the record shows for `group`, in its order: its own change's properties, then
    /// its relationships', those reviewed at their other end too. ] and [ step through them.
    pub(crate) fn record_leaves(&self, group: usize) -> Vec<usize> {
        let Some(data) = &self.data else {
            return Vec::new();
        };
        let Some(g) = data.groups.groups.get(group) else {
            return Vec::new();
        };
        let mut leaves: Vec<usize> = g
            .change
            .into_iter()
            .flat_map(|own| data.leaves.of_change(own).iter().copied())
            .collect();
        for relationship in g.relationships.iter().chain(&g.mirrors) {
            leaves.extend(data.leaves.of_change(relationship.change).iter().copied());
        }
        leaves.dedup();
        leaves
    }

    /// The level the keys act on: the selected entity, or its type.
    fn selected_level(&self, of_type: bool) -> Option<outline::Level> {
        let group = self.selected_group_ix()?;
        if of_type {
            let at = self.types.iter().position(|t| t.groups.contains(&group))?;
            Some(outline::Level::Type(at))
        } else {
            Some(outline::Level::Entity(group))
        }
    }

    /// The leaves the keys act on: the leaf selected in the record, else the selected
    /// entity's, or its type's.
    fn selected_leaves(&self, of_type: bool) -> Vec<usize> {
        if !of_type
            && let Some(leaf) = self.selected_leaf
            && self
                .selected_group_ix()
                .is_some_and(|group| self.record_leaves(group).contains(&leaf))
        {
            return vec![leaf];
        }
        self.selected_level(of_type)
            .map(|level| self.level_leaves(level))
            .unwrap_or_default()
    }

    /// ] and [: selects the record's next or previous leaf, so the keys decide on one
    /// property or relationship; past either end, the entity is selected whole again.
    fn step_leaf(&mut self, forward: bool, cx: &mut Context<Self>) {
        if !self.cards_shown() {
            return;
        }
        let Some(group) = self.selected_group_ix() else {
            return;
        };
        let leaves = self.record_leaves(group);
        let at = self
            .selected_leaf
            .and_then(|leaf| leaves.iter().position(|&l| l == leaf));
        self.selected_leaf = match (at, forward) {
            (None, true) => leaves.first().copied(),
            (None, false) => leaves.last().copied(),
            (Some(at), true) => leaves.get(at + 1).copied(),
            (Some(at), false) => at.checked_sub(1).and_then(|at| leaves.get(at).copied()),
        };
        cx.notify();
    }

    /// Rejects `leaves`, or takes their rejection back when every one is rejected (spec 054):
    /// nothing is written. A summary open and not started closes with the digest it was made
    /// from ([`Self::plan_moved`]), since it said what the draft was.
    fn reject(&mut self, leaves: &[usize], cx: &mut Context<Self>) {
        if !self.decides() || self.finish_running() {
            return;
        }
        let Some(data) = &self.data else { return };
        self.draft.reject(&data.leaves, &self.conflicted, leaves);
        self.refresh_digest();
        cx.notify();
    }

    fn reject_level(&mut self, level: outline::Level, cx: &mut Context<Self>) {
        let leaves = self.level_leaves(level);
        self.reject(&leaves, cx);
    }

    /// X and ⇧X: rejects the leaf selected in the record, the selected entity, or its type.
    fn reject_selected(&mut self, of_type: bool, cx: &mut Context<Self>) {
        if !self.cards_shown() {
            return;
        }
        let leaves = self.selected_leaves(of_type);
        self.reject(&leaves, cx);
    }

    /// U and ⇧A: marks the leaf selected in the record or the selected entity not looked at,
    /// or the selected entity's type looked at.
    fn look_selected(&mut self, of_type: bool, seen: bool, cx: &mut Context<Self>) {
        if !self.cards_shown() {
            return;
        }
        let leaves = self.selected_leaves(of_type);
        self.look(&leaves, seen, cx);
    }

    /// N: the next entity with a conflict not rejected, else the next with a change nobody
    /// looked at, after the selected one and round again, through the whole branch: the
    /// footer counts every one, so a filter that hides it is cleared, and a folded type opens.
    fn next_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(data) = &self.data else { return };
        let order: Vec<usize> = data
            .outline
            .iter()
            .flat_map(|t| t.groups.iter().copied())
            .collect();
        if order.is_empty() {
            return;
        }
        let from = self
            .selected_group_ix()
            .and_then(|g| order.iter().position(|&o| o == g))
            .map_or(0, |at| at + 1);
        let unseen = |group: usize, conflicts: bool| {
            data.leaves.of_group(group).iter().any(|&leaf| {
                let decided = self.draft.looked_at(&data.leaves, leaf);
                let conflict = matches!(
                    self.digest.fates.get(leaf),
                    Some(Fate::Undone(crate::decisions::Undone::Conflict))
                );
                if conflicts { conflict } else { !decided }
            })
        };
        let found = [true, false].into_iter().find_map(|conflicts| {
            (0..order.len())
                .map(|k| order[(from + k) % order.len()])
                .find(|&group| unseen(group, conflicts))
        });
        let Some(group) = found else { return };
        if !self.visible_groups().contains(&group) && self.searched.matched.is_some() {
            self.search
                .update(cx, |search, cx| search.set_text("", window, cx));
            self.searched = Searched::default();
            self.lay_out_in_place();
        }
        self.select_group(group, cx);
    }

    /// A merge is out: its check, its request, or the read of the target's history that settles
    /// a response that was lost. A fix now could land on either side of it, and a second merge
    /// would cancel that read and be sent while the first may still land.
    fn merging(&self) -> bool {
        matches!(
            self.merge,
            MergeState::Checking
                | MergeState::Merging
                | MergeState::Unknown {
                    landed: Check::Reading,
                    ..
                }
        )
    }

    /// A merge whose response was lost and which the target's history read did not settle: it
    /// did not reach far enough ([`Check::NotReached`]) or could not be read ([`Check::Unread`]).
    /// The merge may have landed, or still land, so Merge waits for a read that tells, which a
    /// Refresh asks for.
    fn merge_unsettled(&self) -> bool {
        matches!(
            self.merge,
            MergeState::Unknown {
                landed: Check::NotReached | Check::Unread,
                ..
            }
        )
    }

    /// A merge is out, or its lost response is not settled, this review's or another's of these
    /// branches: either may still land, so a fix now could land on either side of it, and the
    /// fixes wait, as Merge does.
    fn merge_may_land(&self, cx: &App) -> bool {
        self.merging() || self.merge_unsettled() || self.logged_merge_may_land(cx)
    }

    /// Whether the newest merge of these branches the session's log holds may still land: its
    /// outcome is unknown and no read of the target's history has settled it, whichever review
    /// sent it, open still or closed since.
    fn logged_merge_may_land(&self, cx: &App) -> bool {
        self.session
            .read(cx)
            .newest_merge(&self.branch, &self.target)
            .is_some_and(OutcomeEntry::merge_may_land)
    }

    /// That merge, when it may still land: why its outcome is unknown, and the heads it was
    /// sent over, which the target's history is read for.
    fn logged_lost_merge(&self, cx: &App) -> Option<(String, MergeSent)> {
        let entry = self
            .session
            .read(cx)
            .newest_merge(&self.branch, &self.target)
            .filter(|entry| entry.merge_may_land())?;
        let OutcomeKind::Unknown { reason } = &entry.outcome else {
            return None;
        };
        Some((reason.clone(), entry.merge.as_ref()?.sent.clone()))
    }

    /// Takes what a read of the target's history showed of this review's lost merge `sent`. A
    /// read that tells is recorded in the session's log, where every review of these branches
    /// reads it; one that cannot tell takes what another review's read recorded there
    /// meanwhile. A merge shown to have landed stays so.
    fn lost_merge_read(
        &mut self,
        reason: String,
        read: Check,
        sent: MergeSent,
        cx: &mut Context<Self>,
    ) {
        let (branch, target) = (self.branch.clone(), self.target.clone());
        let logged = self.session.update(cx, |session, cx| match read.settled() {
            Some(settled) => session.settle_merge(&branch, &target, &sent, settled, cx),
            None => session
                .merge_sent(&branch, &target, &sent)
                .and_then(|merge| merge.settled),
        });
        self.merge = MergeState::Unknown {
            reason,
            landed: logged.map_or(read, Check::from),
            sent,
        };
    }

    /// Reads the target's history again for a merge whose response was lost, which the history
    /// read before did not settle: never by merging again (constitution III).
    fn settle_merge(&mut self, cx: &mut Context<Self>) {
        let MergeState::Unknown { reason, sent, .. } = &self.merge else {
            return;
        };
        let (reason, sent) = (reason.clone(), sent.clone());
        self.merge = MergeState::Unknown {
            reason: reason.clone(),
            landed: Check::Reading,
            sent: sent.clone(),
        };
        let session = self.session.clone();
        let (branch, target) = (self.branch.clone(), self.target.clone());
        self._merge_task = Some(cx.spawn(async move |this, cx| {
            let landed = merge_landed(&session, &branch, &target, &sent, cx).await;
            this.update(cx, |this, cx| {
                // The merge may have deleted the branch: the session reads the branches again.
                this.session.update(cx, |s, cx| s.reload_branches(cx));
                this.lost_merge_read(reason, landed, sent, cx);
                this.writes_settled(cx);
                cx.emit(ItemEvent::UpdateTab);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Why the credential may not change the branch, once the access route said so (spec 002),
    /// from the answer the review reads for the branch and its target, or one read for the
    /// branch alone: Revert and Edit are disabled with it as their reason, and their keys are
    /// not registered.
    fn change_refusal(&self, cx: &App) -> Option<String> {
        let session = self.session.read(cx);
        session
            .refusal(
                AccessAction::Change,
                &AccessScope::branch_into(&self.branch, &self.target),
            )
            .or_else(|| session.refusal(AccessAction::Change, &AccessScope::branch(&self.branch)))
    }

    /// Whether every card shows its entity as the reviewed head holds it: not so for one commit
    /// of the branch, nor for a review cut short. A fix is bound to that head; a list, which a
    /// write's `where` cannot compare, and a delete, bound to no value, are safe to send only
    /// from what it holds.
    fn shows_head(&self) -> bool {
        self.scope.is_none() && self.data.as_ref().is_some_and(|data| !data.partial)
    }

    /// Sends `fix` once the fixes before it are back. Each is bound to the head the one before
    /// left, so a second fix asked for quickly is not refused as "moved" by the first.
    fn queue_fix(&mut self, fix: Fix, cx: &mut Context<Self>) {
        self.fixes_running += 1;
        let showing = if fix.edited {
            FixState::Saving
        } else {
            FixState::Running
        };
        self.fixes_in_flight.insert(fix.key.clone(), showing);
        self.fix_queue.push_back(fix);
        self.send_next_fix(cx);
        cx.notify();
    }

    fn send_next_fix(&mut self, cx: &mut Context<Self>) {
        if self.fix_out {
            return;
        }
        let Some(Fix {
            key,
            request,
            description,
            edited,
            ..
        }) = self.fix_queue.pop_front()
        else {
            return;
        };
        self.fix_out = true;
        let if_commit = self.bound_head.clone();
        let task = self.session.update(cx, |session, cx| {
            session.write_request(request, if_commit, description, cx)
        });
        self._fix_task = Some(cx.spawn(async move |this, cx| {
            let outcome = task.await;
            this.update(cx, |this, cx| this.finish_fix(&key, outcome, edited, cx))
                .ok();
        }));
    }

    /// The editable properties of a node change, with what the branch holds now; `None` for
    /// a relationship, a removed node, or a type the schema no longer has.
    fn edit_values(&self, ix: usize, cx: &App) -> Option<Vec<(gq_language::Property, Value)>> {
        let change = self.data.as_ref()?.folded.changes.get(ix)?;
        if change.is_edge() {
            return None;
        }
        let after = change.after.as_ref()?;
        let schema = self.session.read(cx).schema_model()?;
        let node = schema.node(&change.type_name)?;
        let values: Vec<_> = node
            .properties
            .iter()
            .filter(|p| p.editable_in_cell())
            .map(|p| {
                let value = after
                    .properties
                    .get(&p.name)
                    .cloned()
                    .unwrap_or(Value::Null);
                (p.clone(), value)
            })
            .collect();
        (!values.is_empty()).then_some(values)
    }

    /// Whether a change offers Edit, as [`Self::edit_values`] would find, without copying them:
    /// asked by every card drawn.
    fn editable(&self, ix: usize, cx: &App) -> bool {
        let Some(change) = self
            .data
            .as_ref()
            .and_then(|data| data.folded.changes.get(ix))
        else {
            return false;
        };
        if change.is_edge() || change.after.is_none() {
            return false;
        }
        self.session
            .read(cx)
            .schema_model()
            .and_then(|schema| {
                let node = schema.node(&change.type_name)?;
                Some(node.properties.iter().any(|p| p.editable_in_cell()))
            })
            .unwrap_or(false)
    }

    fn open_edit(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        // As the button is: a card fixed already shows values its fix replaced, an edit during a
        // merge could land on either side of it, and a credential refused changes writes none.
        if self.merge_may_land(cx)
            || self.cards.get(ix).is_none_or(|card| card.fix.done())
            || self.change_refusal(cx).is_some()
        {
            return;
        }
        let Some(values) = self.edit_values(ix, cx) else {
            return;
        };
        let Some(change) = self.data.as_ref().and_then(|d| d.folded.changes.get(ix)) else {
            return;
        };
        let title = format!("{} {}", change.type_name, change.id);
        let key = change.key();
        let scope = self.session.read(cx).write_scope(&self.branch, cx);
        let view = cx.entity().downgrade();
        // A review closed meanwhile has no edit to refuse: the form closes.
        let save = move |changes, cx: &mut App| {
            view.update(cx, |view, cx| view.save_edit(&key, changes, cx))
                .unwrap_or(Ok(()))
        };
        let Some(workspace) = workspace_for(window) else {
            return;
        };
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_modal(window, cx, move |window, cx| {
                crate::edit::EditModal::new(title, scope, values, save, window, cx)
            })
        });
    }

    /// Writes edited fields on the reviewed branch: one statement bound to every value the
    /// review showed for them, so a node with any of them changed since is left alone whole,
    /// sent bound to the head this review holds. Never retried. An edit that cannot be sent
    /// says why, for the form to show while it stays open.
    fn save_edit(
        &mut self,
        key: &str,
        changes: Vec<(String, Value, Value)>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.merge_may_land(cx) {
            return Err(MERGE_RUNNING.into());
        }
        if self.branch_deleted {
            return Err(BRANCH_DELETED.into());
        }
        if let Some(refused) = self.change_refusal(cx) {
            return Err(refused);
        }
        // The form was filled from the change with this key; the review may have been read
        // again since, and its cards moved.
        const GONE: &str = "The review was read again and no longer shows this change.";
        let ix = self.card_of(key).ok_or(GONE)?;
        if self.cards.get(ix).is_none_or(|card| card.fix.done()) {
            return Err("This card was fixed already: Refresh to edit it again.".into());
        }
        let change = self
            .data
            .as_ref()
            .and_then(|d| d.folded.changes.get(ix))
            .ok_or(GONE)?;
        let schema = self
            .session
            .read(cx)
            .schema_model()
            .ok_or("The schema has not loaded yet.")?;
        let lists = changes.iter().any(|(property, ..)| {
            schema
                .node(&change.type_name)
                .and_then(|node| node.property(property))
                .is_some_and(|property| property.list)
        });
        if lists && !self.shows_head() {
            return Err(LIST_NEEDS_HEAD.into());
        }
        let row = gq_language::builder::RowEdit {
            id: change.id.clone(),
            cells: changes,
        };
        let query = gq_language::builder::update_rows(&schema, &change.type_name, &[row])
            .map_err(|error| error.to_string())?;
        let request = ChangeRequest {
            query: query.text.clone(),
            name: Some(query.name.clone()),
            params: query.params_value(),
            branch: Some(self.branch.clone()),
        };
        let fix = Fix {
            key: key.to_owned(),
            request,
            description: format!("Edit {} {}", change.type_name, change.id),
            edited: true,
        };
        self.cards[ix].fix = FixState::Saving;
        self.queue_fix(fix, cx);
        Ok(())
    }

    /// The card of the change with `key` in the review as it is now.
    fn card_of(&self, key: &str) -> Option<usize> {
        self.data.as_ref()?.by_key.get(key).copied()
    }

    fn finish_fix(
        &mut self,
        key: &str,
        outcome: WriteOutcome<ChangeOutput>,
        edited: bool,
        cx: &mut Context<Self>,
    ) {
        self.fixes_running = self.fixes_running.saturating_sub(1);
        self.fix_out = false;
        self.fixes_in_flight.remove(key);
        let fix = match outcome {
            WriteOutcome::Committed(output) => {
                // A commit moves the branch's head even when its statement matched nothing.
                if let Some(commit) = &output.commit {
                    self.bound_head = Some(commit.graph_commit_id.clone());
                    self.preview_again = true;
                }
                match output.commit {
                    // A statement bound to values changed since matches nothing: not a fix.
                    Some(commit) if output.affected_nodes + output.affected_edges > 0 => {
                        let commit = commit.graph_commit_id;
                        if edited {
                            FixState::Edited { commit }
                        } else {
                            FixState::Reverted { commit }
                        }
                    }
                    _ => FixState::Unchanged,
                }
            }
            WriteOutcome::Refused(error) if error.status == 412 => FixState::Moved,
            WriteOutcome::Refused(error) => FixState::Refused(error.reason().to_owned()),
            WriteOutcome::NotSent { reason } => FixState::NotSent(reason),
            WriteOutcome::Unknown { .. } => FixState::Unknown,
        };
        // Found by the change's key: a Refresh while the fix was out may have moved its card.
        if let Some(card) = self.card_of(key).and_then(|ix| self.cards.get_mut(ix)) {
            card.fix = fix;
        }
        self.send_next_fix(cx);
        self.writes_settled(cx);
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// The review in a sentence: what changed, in how many commits, by whom.
    fn summary_of(&self, data: &ReviewData) -> String {
        // The commits in scope: all since the fork, or the one chosen.
        let in_scope: Vec<&ReviewCommit> = data
            .commits
            .iter()
            .filter(|c| self.scope.as_ref().is_none_or(|id| *id == c.id))
            .collect();
        let mut actors: Vec<String> = in_scope.iter().filter_map(|c| c.actor_id.clone()).collect();
        actors.sort();
        actors.dedup();
        // The commits read short of the fork are not all of them: their count and authors are
        // not said. One commit chosen is that one.
        let commits = (self.scope.is_some() || data.commits_capped.is_none())
            .then(|| in_scope.len().max(usize::from(self.scope.is_some())));
        summary_sentence(
            data.folded.entity_count(),
            data.folded.relationship_count(),
            commits,
            &actors,
        )
    }

    /// How many commits the review holds and who made them ("5 commits by act-dev"), beside
    /// the summary line; empty when the commits are not all known.
    fn made_by_of(&self, data: &ReviewData) -> String {
        if self.scope.is_some() || data.commits_capped.is_some() {
            return String::new();
        }
        let mut actors: Vec<String> = data
            .commits
            .iter()
            .filter_map(|c| c.actor_id.clone())
            .collect();
        actors.sort();
        actors.dedup();
        let commits = studio_ui::plural(data.commits.len(), "commit", "commits");
        match actors.as_slice() {
            [] => commits,
            [one] => format!("{commits} by {one}"),
            [one, two] => format!("{commits} by {one} and {two}"),
            many => format!("{commits} by {} actors", many.len()),
        }
    }

    /// Folds the types too long to read row by row the first time the review is shown, when
    /// it holds others ([`change_cards::FOLD_PAST`]); a review read again keeps the person's
    /// folds.
    fn fold_large_once(&mut self) {
        if self.folded_large {
            return;
        }
        let Some(data) = &self.data else { return };
        if data.folded.changes.is_empty() {
            return;
        }
        self.folded_large = true;
        if data.outline.len() < 2 {
            return;
        }
        let keys: Vec<_> = data
            .outline
            .iter()
            .filter(|t| t.groups.len() > change_cards::FOLD_PAST)
            .map(|t| (t.is_edge, t.type_name.clone()))
            .collect();
        self.collapsed_types.extend(keys);
    }

    /// The conflict a merge would stop on at the entity of `group`'s own change, by the dry
    /// run or the merge, in words: one lookup, whatever the number of conflicts.
    fn conflict_of(&self, data: &ReviewData, group: usize) -> Option<String> {
        let g = &data.groups.groups[group];
        let conflict = self.conflicts()?.of(&g.type_name, &g.id)?;
        let here = g.change.and_then(|own| data.folded.changes[own].net());
        Some(conflict_wording(conflict.kind, here, &self.target))
    }

    /// Opens the selected change's node page where the review holds it, read-only: at the
    /// reviewed head, or at the fork for a node the branch removes ([`Self::selected_node`]).
    fn open_selected_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.selected_node() else {
            return;
        };
        window.dispatch_action(
            Box::new(OpenNodePage::new(
                node.type_name,
                node.id,
                node.at_commit,
                false,
            )),
            cx,
        );
    }

    /// The list of changes as a view of its own, which draws [`Self::render_list`].
    fn rows_view(cx: &mut Context<Self>) -> Entity<ReviewRows> {
        let review = cx.entity();
        let list = review.downgrade();
        ReviewRows::new(
            move |cx| {
                list.update(cx, |review, cx| review.render_list(cx))
                    .unwrap_or_else(|_| gpui::Empty.into_any_element())
            },
            move |cx| cx.observe(&review, |_, _, cx| cx.notify()),
            cx,
        )
    }

    /// A read under way has folded `folded` changes so far.
    fn show_folded(&mut self, folded: usize, cx: &mut Context<Self>) {
        self.load = LoadState::Loading { folded };
        cx.notify();
    }

    /// The list of changes, as [`ReviewRows`] draws it.
    fn render_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        list(
            self.list_state.clone(),
            cx.processor(|this, row, _window, cx| this.render_outline_row(row, cx)),
        )
        .flex_1()
        .min_h_0()
        .py(px(space::SM))
        .into_any_element()
    }

    /// Offers Refresh when the session saw the branch's head at another commit than the one
    /// fixes and the merge bind to. Studio's own fixes move that head themselves, so a head seen
    /// while a fix or the merge is out is compared once they are back.
    fn compare_head(&mut self, cx: &mut Context<Self>) {
        if self.fixes_running > 0 || matches!(self.merge, MergeState::Merging) {
            self.head_moved_while_writing = true;
            return;
        }
        if self.newer {
            return;
        }
        let Some(bound) = self.bound_head.as_deref() else {
            return;
        };
        if self
            .session
            .read(cx)
            .head(&self.branch)
            .is_some_and(|head| head != bound)
        {
            self.mark_newer(cx);
        }
    }

    /// Someone else wrote to the branch, or its schema, after this review was read: Refresh is
    /// offered. The dry run merged the head reviewed, which the writer has moved past: its
    /// answer, shown or still to come, is not shown.
    fn mark_newer(&mut self, cx: &mut Context<Self>) {
        self.newer = true;
        // Its confirmation describes the head the review was read at, which moved.
        self.close_finish_unstarted();
        self.set_preview(Preview::Unread);
        self._preview_task = None;
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    fn writes_settled(&mut self, cx: &mut Context<Self>) {
        self.offer_fixes_again(cx);
        if self.fixes_running == 0
            && !matches!(self.merge, MergeState::Merging)
            && std::mem::take(&mut self.head_moved_while_writing)
        {
            self.compare_head(cx);
        }
        if self.preview_again && self.fixes_running == 0 && !self.merging() {
            self.preview_moved(cx);
        }
    }

    /// Once no merge may land: a fix refused while one might may be asked for again; one that
    /// would write to a branch the merge deleted is refused when asked.
    fn offer_fixes_again(&mut self, cx: &App) {
        if self.merge_may_land(cx) {
            return;
        }
        for card in &mut self.cards {
            if matches!(&card.fix, FixState::Refused(reason) if reason == MERGE_RUNNING) {
                card.fix = FixState::Idle;
            }
        }
    }

    /// Whether Merge may run ([`Self::merge_blocked`]).
    fn mergeable(&self, cx: &App) -> bool {
        self.merge_blocked(cx).is_none()
    }

    /// Why Merge may not run now, for its tooltip (constitution VI); `None` for a review of the
    /// whole branch on screen with no fix out and no merge out, done or unsettled. A merge out
    /// or one whose lost response is not settled may still land, and a second would be sent
    /// beside it; a review being read shows a head nobody has seen; a fix still out would land
    /// on either side of the merge; a review of one commit has not shown what else the merge
    /// takes.
    fn merge_blocked(&self, cx: &App) -> Option<String> {
        Some(match &self.merge {
            MergeState::Checking | MergeState::Merging => {
                format!("Merging {} into {}…", self.branch, self.target)
            }
            MergeState::Unknown {
                landed: Check::Reading,
                ..
            } => format!(
                "Reading {}'s history for the merge sent before",
                self.target
            ),
            MergeState::Unknown {
                landed: Check::NotReached | Check::Unread,
                ..
            } => format!(
                "The merge sent before may have landed: Refresh to read {}'s history again",
                self.target
            ),
            MergeState::Merged { .. }
            | MergeState::Unknown {
                landed: Check::Shown,
                ..
            } => "This review's merge is done: Refresh to read the branch again".to_owned(),
            // Another review of these branches sent a merge whose response was lost.
            _ if self.logged_merge_may_land(cx) => format!(
                "A merge of {} into {} sent before may have landed: Refresh to read {}'s \
                 history again",
                self.branch, self.target, self.target
            ),
            _ if !matches!(self.load, LoadState::Ready) => "The review is not read yet".to_owned(),
            _ if self.fixes_running > 0 => "A fix is out: merge once it is back".to_owned(),
            _ if self.scope.is_some() => {
                format!("Review all of {}'s commits to merge it", self.branch)
            }
            _ => return None,
        })
    }

    /// Whether the merge deletes the branch: as the checkbox says, never `main`, and not when
    /// the credential may not delete it.
    fn delete_after_merge(&self, cx: &App) -> bool {
        self.delete_branch && self.branch != "main" && self.delete_refusal(cx).is_none()
    }

    /// Why the credential may not merge the branch into the target, once the access route said
    /// so (spec 002): Merge is disabled with it and its key not registered.
    fn merge_refusal(&self, cx: &App) -> Option<String> {
        self.session.read(cx).refusal(
            AccessAction::BranchMerge,
            &AccessScope::branch_into(&self.branch, &self.target),
        )
    }

    /// Why the credential may not delete the branch, from the same answer as the merge's.
    fn delete_refusal(&self, cx: &App) -> Option<String> {
        self.session.read(cx).refusal(
            AccessAction::BranchDelete,
            &AccessScope::branch_into(&self.branch, &self.target),
        )
    }

    /// Merges the branch into the target after checking the branch still sits at the head this
    /// review holds. The outcome is shown, then confirmed against the target's history.
    #[cfg(test)]
    pub fn merge(&mut self, cx: &mut Context<Self>) {
        let bound = self.bound_head.clone();
        let delete = self.delete_after_merge(cx);
        self.merge_at(bound, delete, cx);
    }

    /// [`Self::merge`] of the branch only while its head is `bound`, deleting it when `delete`:
    /// a finish's plan passes the head its own writes left (spec 054), never one a read since
    /// took in its place, and the deletion its summary said, decided when the summary was made.
    /// Nothing read here or since, neither the checkbox nor what the credential may do,
    /// changes it: the server refuses a deletion it does not allow, and the merge says so.
    pub(crate) fn merge_at(&mut self, bound: Option<String>, delete: bool, cx: &mut Context<Self>) {
        if !self.mergeable(cx) || self.merge_refusal(cx).is_some() {
            return;
        }
        self.merge = MergeState::Checking;
        self.show_conflicts = false;
        cx.notify();
        let session = self.session.clone();
        let branch = self.branch.clone();
        let target = self.target.clone();
        self._merge_task = Some(cx.spawn(async move |this, cx| {
            let read = session.update(cx, |session, cx| session.merge_base(&branch, &target, cx));
            let (head, before) = match read.await {
                Ok(base) => (Some(base.source_commit_id), Some(base.target_commit_id)),
                Err(error) => {
                    this.update(cx, |this, cx| {
                        this.merge = MergeState::NotSent(format!(
                            "Studio could not read {branch}'s head: {error}"
                        ));
                        this.writes_settled(cx);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            if head != bound {
                this.update(cx, |this, cx| {
                    this.merge = MergeState::Moved { head };
                    this.mark_newer(cx);
                    this.writes_settled(cx);
                })
                .ok();
                return;
            }
            let Ok(task) = this.update(cx, |this, cx| {
                this.merge = MergeState::Merging;
                cx.notify();
                // The session's log keeps the heads the merge is sent over with its outcome.
                let sent = MergeSent {
                    source_head: bound.clone(),
                    target_head: before.clone(),
                };
                session.update(cx, |s, cx| {
                    s.merge(branch.clone(), target.clone(), sent, delete, cx)
                })
            }) else {
                return;
            };
            let outcome = task.await;
            let state = match outcome {
                WriteOutcome::Committed(output) => {
                    let BranchMergeOutput {
                        outcome,
                        commit,
                        branch_deleted,
                        branch_delete_error_details,
                        ..
                    } = output;
                    let deleted = branch_deleted.map(|deleted| {
                        if deleted {
                            Ok(())
                        } else {
                            Err(branch_delete_error_details
                                .map(|details| details.error)
                                .unwrap_or_else(|| "the server did not say why".into()))
                        }
                    });
                    // The head the merge took: the merged parent of the commit it published. A
                    // fast-forward publishes a new commit of the target too, whose merged parent
                    // is the branch head; its own id is never the branch's.
                    let took = match outcome {
                        BranchMergeOutcome::Merged | BranchMergeOutcome::FastForward => commit
                            .as_ref()
                            .and_then(|c| c.merged_parent_commit_id.clone()),
                        // An outcome this build does not know names no head to compare.
                        BranchMergeOutcome::AlreadyUpToDate | BranchMergeOutcome::Other => None,
                    };
                    let beyond_review = took.is_some() && took != bound;
                    let commit = commit.map(|c| c.graph_commit_id);
                    this.update(cx, |this, cx| {
                        // Known gone as soon as the merge says so, while what it took is
                        // checked: a fix asked for meanwhile is refused for that reason. It has
                        // no head to watch, and its review is not opened again with the window.
                        if matches!(deleted, Some(Ok(()))) {
                            this._head_watch = None;
                            this.branch_deleted = true;
                        }
                        this.merge = MergeState::Merged {
                            outcome,
                            commit: commit.clone(),
                            verified: Check::Reading,
                            beyond_review,
                            deleted: deleted.clone(),
                        };
                        cx.notify();
                    })
                    .ok();
                    let verified = merge_shown(
                        &session,
                        &branch,
                        &target,
                        commit.as_deref(),
                        bound.as_deref(),
                        before.as_deref(),
                        cx,
                    )
                    .await;
                    MergeState::Merged {
                        outcome,
                        commit,
                        verified,
                        beyond_review,
                        deleted,
                    }
                }
                WriteOutcome::Refused(mut error) => match error.body.merge_conflicts.take() {
                    Some(conflicts) if !conflicts.is_empty() => {
                        MergeState::Conflicts(Conflicts::new(conflicts))
                    }
                    _ => MergeState::Refused(merge_refused_words(&error, &branch, &target)),
                },
                WriteOutcome::NotSent { reason } => MergeState::NotSent(reason),
                WriteOutcome::Unknown { reason } => {
                    let sent = MergeSent {
                        source_head: bound,
                        target_head: before,
                    };
                    // Merge stays off while this read is out: a second merge would cancel it.
                    // The review's tab opened again starts from the session's log of it.
                    this.update(cx, |this, cx| {
                        this.merge = MergeState::Unknown {
                            reason: reason.clone(),
                            landed: Check::Reading,
                            sent: sent.clone(),
                        };
                        cx.notify();
                    })
                    .ok();
                    // Settle by reading history, never by merging again (constitution III).
                    let landed = merge_landed(&session, &branch, &target, &sent, cx).await;
                    MergeState::Unknown {
                        reason,
                        landed,
                        sent,
                    }
                }
            };
            this.update(cx, |this, cx| {
                this.show_conflicts = matches!(state, MergeState::Conflicts(_));
                // The session reads the branches again after a deletion it saw; after an
                // outcome nobody knows, the branch may be gone too.
                match state {
                    MergeState::Unknown {
                        reason,
                        landed,
                        sent,
                    } => {
                        this.session.update(cx, |s, cx| s.reload_branches(cx));
                        this.lost_merge_read(reason, landed, sent, cx);
                    }
                    state => this.merge = state,
                }
                this.writes_settled(cx);
                cx.emit(ItemEvent::UpdateTab);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Shows the change of the conflict at `at` in the list, on its card.
    fn open_conflict(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(MergeConflictOutput {
            type_name,
            entity_id: Some(id),
            ..
        }) = self.conflicts().and_then(|conflicts| conflicts.get(at))
        else {
            return;
        };
        let Some(data) = &self.data else { return };
        if let Some(ix) = data.change_to(type_name, id) {
            self.show_conflicts = false;
            self.select(ix, cx);
        }
    }

    /// Shows the conflicts list, from its top, or the cards again.
    fn toggle_conflicts(&mut self, cx: &mut Context<Self>) {
        self.show_conflicts = !self.show_conflicts;
        if self.show_conflicts {
            self.conflict_list
                .reset(self.conflicts().map_or(0, |conflicts| conflicts.len()));
        }
        cx.notify();
    }

    // ---- rendering ----

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let sentence = match (&self.load, &self.data) {
            (LoadState::Ready, Some(_)) => self.summary.clone(),
            (LoadState::Loading { folded }, _) => {
                let mut text = if *folded == 0 {
                    format!("Reading what {} changed…", self.branch)
                } else {
                    format!(
                        "Reading what {} changed… {folded} changes so far",
                        self.branch
                    )
                };
                if self.reading_slowly {
                    text.push_str(" On a large graph this can take a few minutes.");
                }
                text
            }
            (LoadState::Failed(error), _) => {
                format!("The review could not be read: {error}")
            }
            _ => String::new(),
        };

        // What is reviewed: everything since the fork, or one commit.
        let scope_label = match &self.scope {
            None => "Since the fork".to_owned(),
            Some(id) => format!("Commit {}", short_commit_id(id)),
        };
        let view = cx.entity().downgrade();
        // The toolbar's controls are chips, as a table's are (spec 002, "Control chips").
        let scope_menu = PopoverMenu::new("review-scope")
            .trigger(
                studio_ui::ds::chip_button(
                    "review-scope-button",
                    IconName::GitCommit,
                    scope_label,
                    None,
                )
                .end_icon(Icon::new(IconName::ChevronDown)),
            )
            // A branch can hold thousands of commits since its fork: the menu shares the
            // review's list and draws, and labels, only the rows in view.
            .menu(move |_, cx| {
                let (commits, scope) = view.upgrade()?.read(cx).scope_menu_input();
                let view = view.clone();
                let choose = move |scope, cx: &mut App| {
                    view.update(cx, |view, cx| view.set_scope(scope, cx)).ok();
                };
                Some(cx.new(|cx| ScopeMenu::new(commits, scope, choose, cx)))
            });
        let ready = self.data.is_some() && matches!(self.load, LoadState::Ready);

        // The facts under the heading, as the commit view's: who made it, then where the
        // branch forked from its target. What changed, by type, is the outline's (spec 054).
        let mut facts: Vec<AnyElement> = Vec::new();
        let changed = self
            .data
            .as_ref()
            .is_some_and(|data| !data.folded.changes.is_empty());
        if ready {
            if !changed || self.made_by.is_empty() {
                facts.push(studio_ui::ds::text::meta(sentence).into_any_element());
            } else {
                // The totals, said once here: the outline's rows say only the exceptions.
                let changes = self.data.as_ref().map_or(0, |data| data.leaves.len());
                facts.push(
                    studio_ui::ds::meta(
                        IconName::GitCommit,
                        format!(
                            "{} · {}",
                            studio_ui::plural(changes, "change", "changes"),
                            self.made_by
                        ),
                    )
                    .into_any_element(),
                );
            }
        } else if !sentence.is_empty() {
            facts.push(studio_ui::ds::text::meta(sentence).into_any_element());
        }
        if let Some(data) = self.data.as_ref().filter(|_| ready) {
            match (&data.fork, &data.head) {
                (Some(fork), Some(_)) => {
                    let fork_tooltip = if data.merged_in {
                        format!("Since {} was last merged in at {fork}", self.target)
                    } else {
                        format!("Forked from {} at {fork}", self.target)
                    };
                    facts.push(
                        div()
                            .id("review-fork")
                            .tip(studio_ui::ds::tooltip(fork_tooltip))
                            .child(studio_ui::ds::meta_code(
                                IconName::GitBranch,
                                format!("{} at {}", self.target, short_commit_id(fork)),
                                cx,
                            ))
                            .into_any_element(),
                    );
                }
                (None, _) => facts.push(
                    studio_ui::ds::text::meta(format!("shares no history with {}", self.target))
                        .into_any_element(),
                ),
                _ => {}
            }
        }

        v_flex()
            .flex_none()
            .border_b_1()
            .border_color(studio_ui::ds::surface::rule(cx))
            .child(
                v_flex()
                    .px(px(space::EDGE))
                    .py(px(space::LG))
                    .gap(px(space::SM))
                    .child(
                        h_flex()
                            .gap(px(space::INLINE))
                            .items_center()
                            .children(studio_workspace::view_strip(Item::views(self, cx), cx))
                            .child(div().flex_1())
                            .child(
                                h_flex()
                                    .gap(px(space::CONTROLS))
                                    .items_center()
                                    .child(studio_ui::ds::control_chip(
                                        "review-scope-chip",
                                        scope_menu,
                                    ))
                                    .when(ready, |row| row.child(self.render_summarize_button(cx)))
                                    .when(ready && changed, |row| {
                                        row.child(self.render_decisions_menu(cx))
                                    }),
                            ),
                    )
                    .child(studio_ui::ds::text::heading(format!(
                        "{} → {}",
                        self.branch, self.target
                    )))
                    .when(!facts.is_empty(), |header| {
                        header.child(studio_ui::ds::meta_row(facts).flex_wrap())
                    }),
            )
            .children(self.render_ai_summary(cx))
            .children(self.render_notices(cx))
            .when(self.answers.read(cx).shown(), |header| {
                header.child(self.answers.clone())
            })
            .into_any_element()
    }

    /// The header's … menu: what is done to every change at once, Reject all and Mark all looked
    /// at, each with its key (spec 054). The outline has no row for the whole branch.
    fn render_decisions_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        PopoverMenu::new("review-decisions")
            // The tooltip is the menu's: shown only while the menu is closed.
            .trigger_with_tooltip(
                studio_ui::ds::icon_button("review-decisions-button", IconName::Ellipsis)
                    .aria_label("Every change"),
                |_, cx| studio_ui::ds::tooltip_view("Every change", cx),
            )
            .anchor(gpui::Anchor::TopRight)
            .menu(move |window, cx| {
                Some(outline::menu_for(
                    &view,
                    ReviewView::branch_menu,
                    window,
                    cx,
                ))
            })
            .into_any_element()
    }

    /// What qualifies the review, as strips under the header: a partial read, a cap on the
    /// commits, heads that moved, and what the merge did or would do.
    fn render_notices(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut notices: Vec<AnyElement> = Vec::new();
        if self.data.as_ref().is_some_and(|data| data.partial) {
            notices.push(notice(
                Severity::Warning,
                format!(
                    "Partial: showing the first {} changes, the most a review holds.",
                    group_digits(REVIEW_CHANGE_CAP)
                ),
                None,
            ));
        }
        if let Some(note) = self
            .data
            .as_ref()
            .and_then(|data| capped_commits_note(data, &self.branch, &self.target))
        {
            notices.push(notice(Severity::Info, note, None));
        }
        let refresh = |id: &'static str, cx: &mut Context<Self>| {
            studio_ui::ds::button(id, "Refresh")
                .tip_fn(refresh_tooltip(
                    "Read the review again at the branch's head",
                    &self.focus_handle,
                ))
                .on_click(cx.listener(|this, _, _, cx| this.reload(cx)))
                .into_any_element()
        };
        // Only over cards read: without them there is nothing the fixes moved past.
        let own_head = self
            .bound_head
            .as_ref()
            .filter(|_| self.data.is_some())
            .filter(|head| Some(*head) != self.reviewed_head().as_ref());
        if let (Some(head), false) = (own_head, self.newer) {
            notices.push(notice(
                Severity::Info,
                format!(
                    "Your fixes moved {} to {}. The changes show the review as read; merging uses the new head.",
                    self.branch,
                    short_commit_id(head)
                ),
                Some(refresh("refresh-own", cx)),
            ));
        }
        if self.newer && !matches!(self.merge, MergeState::Moved { .. }) {
            notices.push(notice(
                Severity::Info,
                format!(
                    "Newer data: {} changed after this review was read.",
                    self.branch
                ),
                Some(refresh("refresh-newer", cx)),
            ));
        }
        // Conflicts the dry run found that no change here stands for: no decision resolves
        // them, so they say so in the server's words (spec 054).
        let unplaced = self.unplaced_conflicts();
        if let Some(first) = unplaced.first()
            && matches!(self.merge, MergeState::Idle)
        {
            let count = unplaced.len();
            let words = format!(
                "A merge into {} would stop on {} no change here stands for: {}",
                self.target,
                studio_ui::plural(count, "conflict", "conflicts"),
                studio_ui::clause(&first.message)
            );
            notices.push(notice(
                Severity::Warning,
                words,
                Some(
                    studio_ui::ds::button("show-unplaced-conflicts", "Show conflicts")
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_conflicts(cx)))
                        .into_any_element(),
                ),
            ));
        }
        if let Some(banner) = self.render_merge_banner(cx) {
            notices.push(banner);
        }
        notices
    }

    // ---- a model's summary (spec 019) ----

    fn render_summarize_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let running = matches!(self.ai_summary, SummaryState::Running { .. });
        let label = match &self.ai_summary {
            SummaryState::Done { .. } => "Summarize again",
            _ => "Summarize",
        };
        let button = studio_ui::ds::chip_button("summarize", IconName::ZedAssistant, label, None)
            .disabled(running)
            .tip_fn(|_, cx| {
                studio_ui::ds::tooltip_with_meta(
                    "A model's summary of the branch, for the reviewer",
                    Some(&Summarize),
                    if Models::needs_key(cx) {
                        models::needs_key_tip("Summarize")
                    } else {
                        format!(
                            "{} go to {}",
                            summary::TASK.sends,
                            Models::model_for(summary::TASK.tier, cx)
                        )
                    },
                    cx,
                )
            })
            .on_click(cx.listener(|this, _, _, cx| this.summarize(cx)));
        studio_ui::ds::control_chip("summarize-chip", button).into_any_element()
    }

    fn render_ai_summary(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let card = |cx: &App| {
            studio_ui::ds::card(cx)
                .px(px(space::LG))
                .py(px(space::MD))
                .gap(px(space::SM))
        };
        Some(match &self.ai_summary {
            SummaryState::None => return None,
            SummaryState::Running { .. } => card(cx)
                .child(
                    h_flex()
                        .gap(px(space::SM))
                        .items_center()
                        .child(studio_ui::ds::spinner())
                        .child(studio_ui::ds::text::muted("Summarizing the branch…")),
                )
                .into_any_element(),
            SummaryState::Failed(why) => card(cx)
                .child(studio_ui::ds::text::error(why.clone()))
                .into_any_element(),
            SummaryState::Done {
                answer,
                model,
                titles,
                cut,
            } => {
                let mut meta = format!(
                    "{model} · sent {}",
                    studio_ui::plural(*titles, "record's title", "records' titles")
                );
                if *cut {
                    meta.push_str(&format!(
                        " · the first {} changes of each type",
                        summary::PER_TYPE
                    ));
                }
                card(cx)
                    .child(studio_ui::ds::text::body(answer.headline.clone()))
                    .children(answer.points.iter().map(|point| {
                        h_flex()
                            .gap(px(space::SM))
                            .items_start()
                            .child(studio_ui::ds::text::muted("•"))
                            .child(studio_ui::ds::text::body(point.clone()))
                    }))
                    .when(!answer.needs_attention.is_empty(), |card| {
                        card.child(studio_ui::ds::text::meta("Needs attention"))
                            .children(answer.needs_attention.iter().map(|line| {
                                h_flex()
                                    .gap(px(space::SM))
                                    .items_start()
                                    .child(studio_ui::ds::icon::meta(IconName::Warning))
                                    .child(studio_ui::ds::text::body(line.clone()))
                            }))
                    })
                    .child(studio_ui::ds::text::meta(meta))
                    .into_any_element()
            }
        })
    }

    fn summarize(&mut self, cx: &mut Context<Self>) {
        if self.data.is_none() || matches!(self.ai_summary, SummaryState::Running { .. }) {
            return;
        }
        let Some(models) = Models::try_global(cx) else {
            self.ai_summary = SummaryState::Failed(ModelError::NoKey.to_string());
            cx.notify();
            return;
        };
        self.start_summary(models, cx);
    }

    fn start_summary(&mut self, models: Entity<Models>, cx: &mut Context<Self>) {
        let Some(data) = &self.data else {
            return;
        };
        let condensed = summary::condense(&self.branch, &self.target, &data.folded, &data.counts);
        let (titles, cut) = (condensed.titles, condensed.cut);
        let request = ModelRequest {
            task: &summary::TASK,
            instructions: summary::INSTRUCTIONS,
            input: condensed.text,
            schema: summary::schema(),
        };
        let call = models.read(cx).call::<summary::Answer>(request, cx);
        let task = cx.spawn(async move |this, cx| {
            let answer = call.await;
            this.update(cx, |this, cx| {
                this.ai_summary = match answer {
                    Ok(answer) => SummaryState::Done {
                        answer: answer.value,
                        model: answer.model,
                        titles,
                        cut,
                    },
                    Err(error) => SummaryState::Failed(error.to_string()),
                };
                cx.notify();
            })
            .ok();
        });
        self.ai_summary = SummaryState::Running { _call: task };
        cx.notify();
    }

    fn render_merge_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (severity, text, action): (Severity, String, Option<AnyElement>) = match &self.merge {
            MergeState::Idle => return None,
            MergeState::Checking => (
                Severity::Info,
                format!("Checking that {} has not moved…", self.branch),
                None,
            ),
            MergeState::Moved { head } => (
                Severity::Warning,
                format!(
                    "{} moved to {} after this review was read. Refresh and review the new changes before merging.",
                    self.branch,
                    head.as_deref()
                        .map(short_commit_id)
                        .unwrap_or_else(|| "nothing".into())
                ),
                Some(
                    studio_ui::ds::button("refresh-moved", "Refresh")
                        .tip_fn(refresh_tooltip(
                            "Read the review again at the branch's head",
                            &self.focus_handle,
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.reload(cx)))
                        .into_any_element(),
                ),
            ),
            MergeState::Merging => (
                Severity::Info,
                format!("Merging {} into {}…", self.branch, self.target),
                None,
            ),
            MergeState::Merged {
                outcome,
                commit,
                verified,
                beyond_review,
                deleted,
            } => {
                let what = match outcome {
                    BranchMergeOutcome::FastForward => {
                        format!("Fast-forwarded {} to {}.", self.target, self.branch)
                    }
                    BranchMergeOutcome::Merged => format!(
                        "Merged {} into {} as commit {}.",
                        self.branch,
                        self.target,
                        commit.as_deref().map(short_commit_id).unwrap_or_default()
                    ),
                    BranchMergeOutcome::AlreadyUpToDate => {
                        format!(
                            "{} is already up to date with {}.",
                            self.target, self.branch
                        )
                    }
                    BranchMergeOutcome::Other => {
                        format!("Merged {} into {}.", self.branch, self.target)
                    }
                };
                let check = merged_check_words(*verified, &self.target);
                let beyond = if *beyond_review {
                    format!(
                        " The merge took a commit of {} made after the review was read; open \
                         History to see what else landed.",
                        self.branch
                    )
                } else {
                    String::new()
                };
                let deletion = match deleted {
                    None => String::new(),
                    Some(Ok(())) => format!(" Deleted {}.", self.branch),
                    Some(Err(why)) => format!(
                        " {} was not deleted: {}.",
                        self.branch,
                        studio_ui::clause(why)
                    ),
                };
                let beyond = format!("{beyond}{deletion}");
                (
                    if matches!(
                        verified,
                        Check::NotShown | Check::NotReached | Check::Unread
                    ) || *beyond_review
                        || matches!(deleted, Some(Err(_)))
                    {
                        Severity::Warning
                    } else {
                        Severity::Success
                    },
                    format!("{what}{check}{beyond}"),
                    None,
                )
            }
            MergeState::Conflicts(conflicts) => (
                Severity::Error,
                format!(
                    "{} stopped the merge, and nothing was merged. {}",
                    studio_ui::plural(conflicts.len(), "conflict", "conflicts"),
                    resolution_hint(&self.branch, &self.target)
                ),
                Some(
                    studio_ui::ds::button(
                        "toggle-conflicts",
                        if self.show_conflicts {
                            "Show changes"
                        } else {
                            "Show conflicts"
                        },
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_conflicts(cx)))
                    .into_any_element(),
                ),
            ),
            MergeState::Refused(words) => (Severity::Error, words.clone(), None),
            MergeState::NotSent(reason) => (
                Severity::Error,
                format!(
                    "The merge was not sent: {}. Nothing was merged.",
                    studio_ui::clause(reason)
                ),
                None,
            ),
            MergeState::Unknown { reason, landed, .. } => (
                Severity::Warning,
                unknown_merge_words(reason, *landed, &self.target),
                None,
            ),
        };
        Some(notice(severity, text, action))
    }

    fn render_conflicts(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.conflicts().map_or(0, |conflicts| conflicts.len());
        // A merge's own conflicts, or a dry run's read again, replace the list shown.
        if self.conflict_list.item_count() != count {
            self.conflict_list.reset(count);
        }
        v_flex()
            .flex_1()
            .min_h_0()
            .pt(px(space::XL))
            .gap(px(space::MD))
            .child(div().px(px(space::XL)).child(studio_ui::ds::text::muted(
                if matches!(self.merge, MergeState::Conflicts(_)) {
                    format!("Conflicts merging {} into {}", self.branch, self.target)
                } else {
                    format!(
                        "Conflicts a merge of {} into {} would stop on",
                        self.branch, self.target
                    )
                },
            )))
            .child(
                list(
                    self.conflict_list.clone(),
                    cx.processor(|this, ix, _, cx| this.render_conflict(ix, cx)),
                )
                .flex_1()
                .min_h_0(),
            )
            .into_any_element()
    }

    /// One conflict of the list, made only while it is on screen.
    fn render_conflict(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(conflict) = self.conflicts().and_then(|conflicts| conflicts.get(ix)) else {
            return div().into_any_element();
        };
        // What the branch did to the conflict's entity.
        let here = conflict.entity_id.as_deref().and_then(|id| {
            let data = self.data.as_ref()?;
            data.folded.changes[data.change_to(&conflict.type_name, id)?].net()
        });
        let words = conflict_wording(conflict.kind, here, &self.target);
        let entity = conflict.entity_id.clone().unwrap_or_else(|| "—".into());
        div()
            .px(px(space::XL))
            .pb(px(space::MD))
            .child(
                studio_ui::ds::lifted(h_flex().id(("conflict", ix)), cx)
                    .w_full()
                    .gap(px(space::LG))
                    .px(px(space::LG))
                    .py(px(space::MD))
                    .rounded(px(radii(cx).md))
                    .bg(studio_ui::ds::surface::document(cx))
                    .child(Icon::new(IconName::GitMergeConflict).color(Color::Conflict))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(studio_ui::ds::text::plain(words).color(Color::Conflict))
                            .child(
                                h_flex()
                                    .gap(px(space::MD))
                                    .child(type_swatch(
                                        &conflict.type_name,
                                        self.session.read(cx).type_tints(),
                                        cx,
                                    ))
                                    .child(studio_ui::ds::text::muted(conflict.type_name.clone()))
                                    .child(studio_ui::ds::text::body(entity).buffer_font(cx)),
                            )
                            .child(studio_ui::ds::text::meta(conflict.message.clone())),
                    )
                    .when(here.is_some(), |d| {
                        d.cursor_pointer()
                            .child(studio_ui::ds::text::meta("Show change").color(Color::Accent))
                            .on_click(cx.listener(move |this, _, _, cx| this.open_conflict(ix, cx)))
                    }),
            )
            .into_any_element()
    }

    /// Selects a group: its own change, or its first relationship's.
    fn select_group(&mut self, group: usize, cx: &mut Context<Self>) {
        let primary = self
            .data
            .as_ref()
            .and_then(|data| data.groups.groups[group].primary());
        if let Some(change) = primary {
            self.select(change, cx);
        }
    }
}

/// A notice under the header: a strip of the severity's tint, with its action at the end.
/// What a refused merge says, by what refused it, and what to do next: the server's policy
/// (403, the credential's answer the review read before may be out of date), a busy server
/// (429) or a graph not ready (503) take the merge again later; any other says the server's
/// words. Nothing was merged.
fn merge_refused_words(error: &graph_client::ApiError, branch: &str, target: &str) -> String {
    let reason = studio_ui::clause(error.reason());
    match error.status {
        403 => format!("Your credential may not merge {branch} into {target}. Nothing was merged."),
        429 => {
            format!("The server is busy: {reason}. Nothing was merged; merge again in a moment.")
        }
        503 => format!(
            "The graph is not available: {reason}. Nothing was merged; merge again once it is."
        ),
        _ => format!("The merge was refused: {reason}. Nothing was merged."),
    }
}

fn notice(severity: Severity, text: String, action: Option<AnyElement>) -> AnyElement {
    let mut callout = studio_ui::ds::callout(severity, text);
    if let Some(action) = action {
        callout = callout.actions_slot(action);
    }
    callout.into_any_element()
}

/// What the merge banner says the target's history showed of a merge that committed.
fn merged_check_words(verified: Check, target: &str) -> String {
    match verified {
        Check::Reading => format!(" Checking {target}'s history…"),
        Check::Shown => format!(" Confirmed in {target}'s history."),
        Check::NotShown => format!(" Not found in {target}'s history yet; open History to check."),
        Check::NotReached => format!(
            " Not confirmed: the newest {} commits of {target}'s history do not show it, and \
             Studio read no further; open History to check.",
            group_digits(FORK_BOUND)
        ),
        Check::Unread => {
            format!(" {target}'s history could not be read to confirm it; open History to check.")
        }
    }
}

/// What the merge banner says of a merge whose response was lost, by what the target's history
/// showed of it (constitution III: unknown until history says otherwise, and never sent again).
/// History that does not show it yet is no proof it will not land: the merge may still be
/// running on the server.
fn unknown_merge_words(reason: &str, landed: Check, target: &str) -> String {
    let reason = studio_ui::clause(reason);
    match landed {
        Check::Reading => format!(
            "The merge outcome is unknown ({reason}). Studio did not retry; reading {target}'s history…"
        ),
        Check::Shown => format!(
            "The merge response was lost ({reason}), but {target}'s history shows the merge landed."
        ),
        Check::NotShown => format!(
            "The merge response was lost ({reason}) and {target}'s history does not show it yet, but the merge may still land. Studio did not retry; open History to check before merging again."
        ),
        Check::NotReached => format!(
            "The merge outcome is unknown ({reason}): the newest {} commits of {target}'s history do not show it, and Studio read no further. Studio did not retry, and Merge stays off until {target}'s history settles it: open History to check, or Refresh to read it again.",
            group_digits(FORK_BOUND)
        ),
        Check::Unread => format!(
            "The merge outcome is unknown ({reason}), and {target}'s history could not be read to tell. Studio did not retry, and Merge stays off until {target}'s history settles it: open History to check, or Refresh to read it again."
        ),
    }
}

/// What a review of `branch` into `target` says when the fork lies past the history it read:
/// which history stopped it, that it read no further, and what the scope menu's One commit
/// lists. Counts are of commits at or below the reviewed head, never of the commits the branch
/// made after it, which the pages read too.
fn capped_commits_note(data: &ReviewData, branch: &str, target: &str) -> Option<String> {
    let commits = |n: usize| studio_ui::plural(n, "commit", "commits");
    Some(match data.commits_capped.as_ref()? {
        Capped::Own { read: 0 } => format!(
            "{branch} has more than {} commits since this review was read: Studio read no \
             further. Refresh to review its head.",
            group_digits(FORK_BOUND)
        ),
        Capped::Own { read } => format!(
            "More than {} since the fork: Studio read no further, and One commit lists only \
             those it read.",
            commits(*read)
        ),
        Capped::Fork { made, target: true } => format!(
            "The fork is past the newest {} of {target}'s history: Studio read no further, and \
             One commit lists the {} made on {branch}.",
            commits(FORK_BOUND),
            commits(*made)
        ),
        Capped::Fork {
            made,
            target: false,
        } => format!(
            "The fork is more than {} down {branch}'s history: Studio read no further, and One \
             commit lists the {} made on {branch}.",
            commits(FORK_BOUND),
            commits(*made)
        ),
    })
}

/// What a fix on a change says on its card or line, once one was asked for.
fn fix_status(fix: &FixState) -> Option<(String, Color)> {
    Some(match fix {
        FixState::Idle => return None,
        FixState::Running => ("Reverting…".to_owned(), Color::Muted),
        FixState::Saving => ("Saving…".to_owned(), Color::Muted),
        FixState::Reverted { commit } => (
            format!("Reverted in {}", short_commit_id(commit)),
            Color::Success,
        ),
        FixState::Edited { commit } => (
            format!("Edited in {}", short_commit_id(commit)),
            Color::Success,
        ),
        FixState::Unchanged => (
            "Not written: the value changed since this review. Refresh.".to_owned(),
            Color::Warning,
        ),
        FixState::Moved => (
            "Not written: the branch moved. Refresh, then try again.".to_owned(),
            Color::Warning,
        ),
        FixState::Refused(message) => (format!("Refused: {message}"), Color::Error),
        FixState::NotSent(reason) => (
            format!(
                "Not sent: {}. Nothing was written.",
                studio_ui::clause(reason)
            ),
            Color::Error,
        ),
        FixState::Unknown => (
            "Outcome unknown. Check History before trying again.".to_owned(),
            Color::Warning,
        ),
    })
}

/// What a search finds a change by, lowercase: its id, its type, a relationship's two ends and
/// each value before and after, one per line, so a search never matches across two of them.
fn search_text_of(change: &FoldedChange) -> String {
    let mut text = format!("{}\n{}", change.id, change.type_name);
    if let Some((from, to)) = change.endpoints() {
        text.push_str(&format!("\n{from}\n{to}"));
    }
    for value in [&change.before, &change.after]
        .into_iter()
        .flatten()
        .flat_map(|image| image.properties.values())
    {
        text.push('\n');
        match value {
            Value::String(value) => text.push_str(value),
            other => text.push_str(&other.to_string()),
        }
    }
    text.to_lowercase()
}

/// A run's fold key: its section, whether it is of edges, and its type.
/// Reads what the branch changed since its merge base with the target: the base and the head
/// from `branches/merge-base`, then the branch's change feed after the base, folded up to the
/// head and the change cap. A review of one commit, and a base the feed refuses as a start
/// (off the branch's first-parent history, after the target was merged in), read both
/// histories instead. A merge base and commits since the fork already read for heads that still
/// stand (`held`) are taken as read.
async fn read_review(
    session: Entity<GraphSession>,
    branch: String,
    target: String,
    scope: Option<String>,
    held: Option<ForkRead>,
    folded: &dyn Fn(usize, &mut AsyncApp),
    cx: &mut AsyncApp,
) -> Result<ReviewData, String> {
    let read = match held {
        Some(read) => read,
        None => {
            let base = session
                .update(cx, |session, cx| session.merge_base(&branch, &target, cx))
                .await
                .map_err(|e| e.to_string())?;
            ForkRead {
                base: base.merge_base.graph_commit_id,
                head: base.source_commit_id,
                target_head: base.target_commit_id,
                since: [None, None],
            }
        }
    };
    if scope.is_none() {
        let (fork, head) = (read.base.clone(), read.head.clone());
        if fork == head {
            return Ok(ReviewData {
                fork: Some(fork),
                head: Some(head),
                commits: Vec::new().into(),
                fork_read: Some(read),
                folded: Arc::new(ChangeFold::new().finish()),
                groups: EntityGroups::default(),
                outline: Arc::from([]),
                search: SearchIndex::default(),
                counts: Vec::new(),
                leaves: Leaves::default(),
                by_entity: Vec::new(),
                by_key: HashMap::new(),
                card_rows: CardRows::default(),
                marks: Vec::new(),
                schema: session.read_with(cx, |session, _| session.schema_model()),
                partial: false,
                moved_while_reading: false,
                merged_in: false,
                commits_capped: None,
            });
        }
        let start = format!("after:{fork}");
        return match fold_feed(&session, &branch, start, &head, folded, cx).await {
            Ok(fed) => {
                let mut data = fed.into_review(&session, Some(fork), Some(head), cx).await;
                data.fork_read = Some(read);
                Ok(data)
            }
            Err(FeedError::Refused) => {
                read_review_since_merge(session, branch, target, read, folded, cx).await
            }
            Err(FeedError::Failed(error)) => Err(error),
        };
    }
    read_commit_review(session, branch, target, scope, read, folded, cx).await
}

/// What folding a branch's change feed gave.
struct Fed {
    fold: ChangeFold,
    /// The commits folded, oldest first.
    commits: Vec<ReviewCommit>,
    partial: bool,
    moved_while_reading: bool,
}

impl Fed {
    /// The review of what was folded.
    async fn into_review(
        self,
        session: &Entity<GraphSession>,
        fork: Option<String>,
        head: Option<String>,
        cx: &mut AsyncApp,
    ) -> ReviewData {
        let fold = self.fold;
        let schema = session.read_with(cx, |session, _| session.schema_model());
        let made_with = schema.clone();
        let (folded, (groups, outline), search, leaves, by_entity, by_key, marks) = cx
            .background_executor()
            .spawn(async move {
                let folded = Arc::new(fold.finish());
                let groups = EntityGroups::new(&folded, schema.as_deref());
                let search = SearchIndex::new(folded.clone());
                let marks: Vec<u64> = folded.changes.iter().map(mark_of).collect();
                let leaves = Leaves::new(&folded, &groups, schema.as_deref(), &marks);
                let outline: Arc<[outline::OutlineType]> = outline::index(&folded, &groups).into();
                let by_entity = entity_order(&folded.changes);
                let by_key: HashMap<String, usize> = folded
                    .changes
                    .iter()
                    .enumerate()
                    .map(|(ix, change)| (change.key(), ix))
                    .collect();
                (
                    folded,
                    (groups, outline),
                    search,
                    leaves,
                    by_entity,
                    by_key,
                    marks,
                )
            })
            .await;
        let counts = folded.counts();
        let mut commits = self.commits;
        commits.reverse();
        ReviewData {
            fork,
            head,
            commits: commits.into(),
            fork_read: None,
            folded,
            groups,
            outline,
            search,
            counts,
            leaves,
            by_entity,
            by_key,
            card_rows: CardRows::default(),
            marks,
            schema: made_with,
            partial: self.partial,
            moved_while_reading: self.moved_while_reading,
            merged_in: false,
            commits_capped: None,
        }
    }
}

enum FeedError {
    /// The feed refused the start commit.
    Refused,
    Failed(String),
}

/// Why a page of changes could not be read, in words. The server works a page out whole before
/// it answers and sets no deadline, and on a large graph that takes minutes (spec 012, E35 to
/// E38): one it took and had not answered when Studio stopped waiting says so, rather than that
/// the server could not be reached.
fn change_read_failure(error: &ReadError) -> String {
    if error.timed_out() {
        format!(
            "The server was still working out the changes after {} minutes, and Studio \
             stopped waiting.",
            graph_client::CHANGE_READ_TIMEOUT.as_secs() / 60
        )
    } else {
        error.to_string()
    }
}

/// Folds `branch`'s change feed from `start` (`after:<fork>`) up to `head`, the change cap, or
/// a block after `head`.
async fn fold_feed(
    session: &Entity<GraphSession>,
    branch: &str,
    start: String,
    head: &str,
    folded: &dyn Fn(usize, &mut AsyncApp),
    cx: &mut AsyncApp,
) -> Result<Fed, FeedError> {
    let mut fold = ChangeFold::new();
    let mut commits = Vec::new();
    let mut partial = false;
    let mut moved_while_reading = false;
    let mut reached_head = false;
    let mut start = Some(start);
    let mut token: Option<String> = None;
    loop {
        let limit = FEED_PAGE.min(REVIEW_CHANGE_CAP - fold.raw_changes()).max(1) as u32;
        let first = commits.is_empty() && token.is_none();
        let page = session
            .update(cx, |session, cx| {
                session.changes(branch, start.clone(), token.clone(), limit, cx)
            })
            .await
            .map_err(|error| match error {
                ReadError::Refused(refusal) if first && refusal.status == 400 => FeedError::Refused,
                error => FeedError::Failed(change_read_failure(&error)),
            })?;
        let mut blocks = Vec::new();
        let mut last_commit = None;
        for block in page.blocks {
            let id = &block.cause.graph_commit_id;
            if reached_head && commits.last().map(|c: &ReviewCommit| &c.id) != Some(id) {
                // Past the head the review read: the branch moved while reading.
                moved_while_reading = true;
                break;
            }
            if commits.last().map(|c: &ReviewCommit| &c.id) != Some(id) {
                commits.push(ReviewCommit {
                    id: id.clone(),
                    actor_id: block.cause.actor_id.clone(),
                    created_at: block.cause.authored_at,
                });
            }
            last_commit = Some(id.clone());
            reached_head |= id == head;
            blocks.push(block);
        }
        let (fold_now, complete) = fold_blocks(fold, blocks, folded, cx).await;
        fold = fold_now;
        let raw = fold.raw_changes();
        let more =
            page.next_page_token.is_some() || (!reached_head && page.caught_up == Some(false));
        if !complete || (raw >= REVIEW_CHANGE_CAP && more) {
            partial = true;
            break;
        }
        if moved_while_reading {
            break;
        }
        if let Some(next) = page.next_page_token {
            token = Some(next);
            start = None;
            continue;
        }
        token = None;
        if reached_head || page.caught_up != Some(false) {
            break;
        }
        match last_commit {
            Some(id) => start = Some(format!("after:{id}")),
            None => break,
        }
    }
    Ok(Fed {
        fold,
        commits,
        partial,
        moved_while_reading,
    })
}

/// Folds `blocks` into `fold` off the main thread (constitution IX), up to the change cap, and
/// tells `folded` how many changes are folded: the fold, and whether every change fit.
async fn fold_blocks(
    mut fold: ChangeFold,
    blocks: Vec<ChangeBlockOutput>,
    folded: &dyn Fn(usize, &mut AsyncApp),
    cx: &mut AsyncApp,
) -> (ChangeFold, bool) {
    let (fold, complete) = cx
        .background_executor()
        .spawn(async move {
            let mut complete = true;
            for block in blocks {
                complete &= fold.add_block_capped(block, REVIEW_CHANGE_CAP);
            }
            (fold, complete)
        })
        .await;
    folded(fold.raw_changes(), cx);
    (fold, complete)
}

/// Folds a paged list of changes up to the change cap: `read` reads the page a token names
/// (the first for none), at most `limit` changes, as one block and the next page's token. The
/// fold, and whether the cap left changes out.
async fn fold_pages(
    folded: &dyn Fn(usize, &mut AsyncApp),
    cx: &mut AsyncApp,
    mut read: impl AsyncFnMut(
        Option<String>,
        u32,
        &mut AsyncApp,
    ) -> Result<(ChangeBlockOutput, Option<String>), String>,
) -> Result<(ChangeFold, bool), String> {
    let mut fold = ChangeFold::new();
    let mut token = None;
    loop {
        let limit = FEED_PAGE.min(REVIEW_CHANGE_CAP - fold.raw_changes()).max(1) as u32;
        let (block, next) = read(token.take(), limit, cx).await?;
        let (fold_now, complete) = fold_blocks(fold, vec![block], folded, cx).await;
        fold = fold_now;
        match next {
            Some(next) if complete && fold.raw_changes() < REVIEW_CHANGE_CAP => token = Some(next),
            Some(_) => return Ok((fold, true)),
            // A last page the cap cut is partial too, as the feed's fold says it.
            None => return Ok((fold, !complete)),
        }
    }
}

/// A branch's history read a page of [`FORK_PAGE`] at a time, newest first, for at most
/// [`FORK_PAGES`] pages. Later pages continue the listing the first resolved, so they answer
/// for that head while the branch moves on.
struct Pages<'a> {
    branch: &'a str,
    token: Option<String>,
    read: usize,
    /// The listing has no page after the last read.
    done: bool,
}

impl<'a> Pages<'a> {
    fn new(branch: &'a str) -> Self {
        Self {
            branch,
            token: None,
            read: 0,
            done: false,
        }
    }

    /// Whether another page may be read: the listing goes on, and the bound is not reached.
    fn more(&self) -> bool {
        !self.done && self.read < FORK_PAGES
    }

    /// Asks for the next page: the read starts now, beside any other, and counts once its
    /// answer is taken ([`Self::take`]). One dropped unread stops, and counts for nothing.
    fn ask(
        &self,
        session: &Entity<GraphSession>,
        cx: &mut AsyncApp,
    ) -> Task<Result<CommitListOutput, ReadError>> {
        let (branch, token) = (self.branch, self.token.clone());
        session.update(cx, |session, cx| {
            session.commit_page(branch, FORK_PAGE, token, cx)
        })
    }

    /// Takes the page asked for: the listing goes on from its token.
    fn take(&mut self, page: CommitListOutput) -> Vec<CommitOutput> {
        self.read += 1;
        // A page with no commits ends the listing: a token after nothing would only ask for
        // nothing again.
        self.token = page.next_page_token.filter(|_| !page.commits.is_empty());
        self.done = self.token.is_none();
        page.commits
    }

    async fn next(
        &mut self,
        session: &Entity<GraphSession>,
        cx: &mut AsyncApp,
    ) -> Result<Vec<CommitOutput>, ReadError> {
        let page = self.ask(session, cx).await?;
        Ok(self.take(page))
    }
}

/// A branch's commits since it forked from its target, as far as the histories read reach.
#[derive(Debug, Clone)]
struct Since {
    fork: Option<String>,
    head: String,
    /// Newest first.
    commits: Vec<ReviewCommit>,
    /// The target was merged into the branch since it forked: the merge base is off the
    /// branch's own chain.
    merged_in: bool,
    /// The fork lies past the commits read: `commits` are the branch's own read, `fork` the
    /// merge base, and this says which history stopped the read.
    capped: Option<Capped>,
}

/// Which history a review stopped reading before it reached the fork, for the note that says
/// so ([`capped_commits_note`]).
#[derive(Debug, Clone, PartialEq)]
enum Capped {
    /// The branch's own pages ran out while its own commits went on: `read` of them were read at
    /// or below the reviewed head (none when every page read was of commits made after it).
    Own { read: usize },
    /// Every commit the branch made since the reviewed head was read, `made` of them, and the
    /// fork lies past what was read of a history: the target's (`target`), or the branch's own
    /// below them.
    Fork { made: usize, target: bool },
}

/// Whether `commit` is one the branch published: the server records each commit with the branch
/// that wrote it (`None` for main), so a branch's chain holds its own commits, then those of the
/// branch it forked from, which it shares with that branch.
fn made_on(commit: &CommitOutput, branch: &str) -> bool {
    commit.graph_branch.as_deref().unwrap_or("main") == branch
}

/// The branch's commits since it forked from `target`, newest first, with the fork, read a page
/// at a time ([`Pages`], [`ForkSearch`]).
///
/// The branch's first-parent chain is read from the reviewed `head` down to the merge base the
/// server names (`base`). A branch the target was merged into (`merged_in`, or a commit of its
/// chain naming `base` as its merged parent) has its merge base off its chain: its fork is the
/// newest commit of its chain that the target's history holds, so the target's history is read
/// too, a page with each of the branch's. So is it for a chain that ends without reaching
/// `base`. Once the target's page is known to be needed, whatever the branch's next page shows,
/// the two are asked for together, so their reads overlap; they are taken in the order a read
/// of one after the other takes them, so the answer is the same, and a target page the branch's
/// page made needless (it reached the fork) is dropped unread. A fork not reached within
/// [`FORK_PAGES`] pages of each history leaves `capped`, with `base` for the fork: the review
/// says so rather than reading on, and its commits are the branch's own read, down to the first
/// commit another branch published (the history it shares with the branch it forked from,
/// which the pages go on into).
async fn commits_since_fork(
    session: &Entity<GraphSession>,
    branch: &str,
    target: &str,
    base: &str,
    head: &str,
    mut merged_in: bool,
    cx: &mut AsyncApp,
) -> Result<Since, String> {
    let mut search = ForkSearch::default();
    search.hold(base);
    let (mut own, mut theirs) = (Pages::new(branch), Pages::new(target));
    // The listing starts at the branch's head now: commits made after the reviewed head are
    // not the review's.
    let mut above_head = true;
    // The chain's commits read, at or below the reviewed head, and how many of them the branch
    // made before the first commit another branch published: known once that commit is read.
    let mut chained = 0;
    let mut made = None;
    while search.fork().is_none() {
        // The target's history decides the fork only for a merge base off the branch's chain,
        // or a chain that ended short of it. Known before this round, its page is asked for
        // beside the branch's.
        let own_read = own.more().then(|| own.ask(session, cx));
        let mut target_read =
            ((merged_in || own.done) && theirs.more()).then(|| theirs.ask(session, cx));
        if own_read.is_none() && target_read.is_none() {
            break;
        }
        if let Some(read) = own_read {
            let page = own.take(read.await.map_err(|e| e.to_string())?);
            let mut chain = Vec::with_capacity(page.len());
            for commit in page {
                if above_head {
                    if commit.graph_commit_id != head {
                        continue;
                    }
                    above_head = false;
                }
                merged_in |= commit.merged_parent_commit_id.as_deref() == Some(base);
                if made.is_none() && !made_on(&commit, branch) {
                    made = Some(chained);
                }
                chained += 1;
                chain.push(commit);
            }
            search.branch_page(chain);
        }
        // Needed only now (the branch's page named the merge base as a merged parent, or ended
        // its chain), the target's page is asked for after it. Past the fork, a page asked for
        // beside the branch's is dropped unread.
        if search.fork().is_none() && (merged_in || own.done) {
            if target_read.is_none() && theirs.more() {
                target_read = Some(theirs.ask(session, cx));
            }
            if let Some(read) = target_read {
                let page = theirs.take(read.await.map_err(|e| e.to_string())?);
                search.target_page(&page);
            }
        }
    }
    // Both histories read to their ends and sharing nothing is an answer; anything less is
    // the bound.
    let capped = (search.fork().is_none() && !(own.done && theirs.done)).then(|| match made {
        // The branch's own commits went on past its pages.
        None if !own.done => Capped::Own { read: chained },
        made => Capped::Fork {
            made: made.unwrap_or(chained),
            target: theirs.read > 0 && !theirs.done,
        },
    });
    let fork = match search.fork() {
        Some(fork) => Some(fork.graph_commit_id.clone()),
        None if capped.is_some() => Some(base.to_owned()),
        None => None,
    };
    let since = search.since();
    // Short of the fork, the pages go on into history shared with another branch: those
    // commits are not the branch's.
    let since = match (&capped, made) {
        (Some(_), Some(made)) => &since[..made.min(since.len())],
        _ => since,
    };
    Ok(Since {
        fork,
        head: head.to_owned(),
        commits: since.iter().map(ReviewCommit::from).collect(),
        merged_in,
        capped,
    })
}

/// The branch's commits since its fork: those `read` holds from a read started as this one
/// would be (`merged_in`), else read now ([`commits_since_fork`]).
async fn since_of(
    read: &ForkRead,
    merged_in: bool,
    session: &Entity<GraphSession>,
    branch: &str,
    target: &str,
    cx: &mut AsyncApp,
) -> Result<Since, String> {
    match read.since(merged_in) {
        Some(since) => Ok(since),
        None => {
            commits_since_fork(
                session, branch, target, &read.base, &read.head, merged_in, cx,
            )
            .await
        }
    }
}

/// Reads a branch the target was merged into since it forked: its feed holds that merge's
/// block, which carries the target's own changes, so the changes are the net ones from the
/// merge base to the reviewed head (`GET /diff`, pinned to both), up to the change cap. The
/// commits are the branch's own since it forked. The changes do not depend on the commits:
/// both are read at once, and a failure is told as when read in turn, the commits' first.
async fn read_review_since_merge(
    session: Entity<GraphSession>,
    branch: String,
    target: String,
    mut read: ForkRead,
    folded: &dyn Fn(usize, &mut AsyncApp),
    cx: &mut AsyncApp,
) -> Result<ReviewData, String> {
    let (base, head) = (read.base.clone(), read.head.clone());
    // A range has no single commit: each change is the reviewed head's.
    let cause = ChangeCauseOutput {
        graph_commit_id: head.clone(),
        authored_branch: branch.clone(),
        authored_at: 0,
        parent_commit_id: None,
        merged_parent_commit_id: None,
        actor_id: None,
    };
    let mut since_cx = cx.clone();
    let (since, folded) = futures::join!(
        since_of(&read, true, &session, &branch, &target, &mut since_cx),
        fold_pages(
            folded,
            cx,
            async |token: Option<String>, limit: u32, cx: &mut AsyncApp| {
                let page = session
                    .update(cx, |session, cx| {
                        session.diff(&base, &head, token, limit, cx)
                    })
                    .await
                    .map_err(|e| change_read_failure(&e))?;
                // The page is the session's, shared with the branch's tables: copy it off the
                // main thread.
                let shared = page.changes;
                let changes = cx
                    .background_executor()
                    .spawn(async move { Arc::unwrap_or_clone(shared) })
                    .await;
                let block = ChangeBlockOutput {
                    cause: cause.clone(),
                    changes,
                };
                Ok((block, page.next_page_token))
            },
        ),
    );
    let since = since?;
    let (fold, partial) = folded?;
    let fed = Fed {
        fold,
        commits: since.commits.iter().rev().cloned().collect(),
        partial,
        moved_while_reading: false,
    };
    let mut data = fed.into_review(&session, Some(base), Some(head), cx).await;
    data.merged_in = true;
    data.commits_capped = since.capped.clone();
    read.keep_since(true, since);
    data.fork_read = Some(read);
    Ok(data)
}

/// Reads one commit's own changes, page by page, up to the cap, with the branch's commits since
/// it forked from `target`: both at once, as neither depends on the other, a failure told as
/// when read in turn, the commits' first.
async fn read_commit_review(
    session: Entity<GraphSession>,
    branch: String,
    target: String,
    scope: Option<String>,
    mut read: ForkRead,
    folded: &dyn Fn(usize, &mut AsyncApp),
    cx: &mut AsyncApp,
) -> Result<ReviewData, String> {
    let Some(commit) = scope else {
        return Err("A review of one commit names the commit.".into());
    };
    let mut since_cx = cx.clone();
    let (since, folded) = futures::join!(
        since_of(&read, false, &session, &branch, &target, &mut since_cx),
        fold_pages(
            folded,
            cx,
            async |token: Option<String>, limit: u32, cx: &mut AsyncApp| {
                let page = session
                    .update(cx, |session, cx| {
                        session.commit_changes(&commit, token, limit, cx)
                    })
                    .await
                    .map_err(|e| change_read_failure(&e))?;
                // The page is shared with the session's memo: its changes are copied for the
                // fold off the main thread.
                let (cause, changes) = (page.cause, page.changes);
                let block = cx
                    .background_executor()
                    .spawn(async move {
                        ChangeBlockOutput {
                            cause,
                            changes: Arc::unwrap_or_clone(changes),
                        }
                    })
                    .await;
                Ok((block, page.next_page_token))
            },
        ),
    );
    let since = since?;
    let (fold, partial) = folded?;
    let fed = Fed {
        fold,
        commits: since.commits.iter().rev().cloned().collect(),
        partial,
        moved_while_reading: false,
    };
    // A branch the target was merged into is reviewed since that merge's base, as a review of
    // all its commits is.
    let fork = if since.merged_in {
        Some(read.base.clone())
    } else {
        since.fork.clone()
    };
    let mut data = fed
        .into_review(&session, fork, Some(since.head.clone()), cx)
        .await;
    data.merged_in = since.merged_in;
    data.commits_capped = since.capped.clone();
    read.keep_since(false, since);
    data.fork_read = Some(read);
    Ok(data)
}

/// After a lost merge response: whether the target holds the source head the merge was sent for.
async fn merge_landed(
    session: &Entity<GraphSession>,
    source: &str,
    target: &str,
    sent: &MergeSent,
    cx: &mut AsyncApp,
) -> Check {
    if sent.source_head.is_none() {
        return Check::Unread;
    }
    merge_shown(
        session,
        source,
        target,
        None,
        sent.source_head.as_deref(),
        sent.target_head.as_deref(),
        cx,
    )
    .await
}

/// Whether the target shows the merge of `source_head` (or the merge commit `commit`). The source
/// head being the merge base of the two proves it with one read: merged, fast-forwarded, or
/// already there. When the merge base has moved past it (more of the source was merged since),
/// the target's history is read from its head, where a merge just made is, a page at a time
/// for at most [`FORK_PAGES`] pages: the merge commit, or a commit carrying the source head. A
/// merge publishes a commit of the target above the head the target had before it was sent
/// (`before`), so a read that reaches that head without it has read every commit the merge can
/// be ([`Check::NotShown`]). A merge not in the pages read is not confirmed
/// ([`Check::NotReached`]), rather than looked for in the rest of the history.
async fn merge_shown(
    session: &Entity<GraphSession>,
    source: &str,
    target: &str,
    commit: Option<&str>,
    source_head: Option<&str>,
    before: Option<&str>,
    cx: &mut AsyncApp,
) -> Check {
    // The source head being the merge base, or the target at the merge commit, proves it. So
    // does the source's head now being the merge base: the merge took a newer head than the
    // one asked about, and that one's history with it.
    let read = session.update(cx, |session, cx| session.merge_base(source, target, cx));
    if let Ok(base) = read.await
        && (source_head == Some(base.merge_base.graph_commit_id.as_str())
            || commit == Some(base.target_commit_id.as_str())
            || (source_head.is_some() && base.source_commit_id == base.merge_base.graph_commit_id))
    {
        return Check::Shown;
    }
    let shows = |list: &[CommitOutput]| {
        commit.is_some_and(|c| list.iter().any(|t| t.graph_commit_id == c))
            || source_head.is_some_and(|head| contains_merge_of(list, head))
    };
    let mut pages = Pages::new(target);
    while pages.more() {
        let Ok(page) = pages.next(session, cx).await else {
            return Check::Unread;
        };
        if shows(&page) {
            return Check::Shown;
        }
        // Below here is older than the merge.
        if before.is_some_and(|before| page.iter().any(|c| c.graph_commit_id == before)) {
            return Check::NotShown;
        }
    }
    if pages.done {
        Check::NotShown
    } else {
        Check::NotReached
    }
}

impl Render for ReviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Drawn, so shown: the dry run owed is read once the frame is out, not inside it.
        if std::mem::take(&mut self.preview_owed) {
            cx.defer_in(window, |this, _, cx| this.preview_moved(cx));
        }
        if std::mem::take(&mut self.read_owed) {
            cx.defer_in(window, |this, _, cx| this.reload(cx));
        }
        // The conflicts shown change with a dry run or a merge read: the digest follows.
        let conflicted = self.conflicted_changes();
        if conflicted != self.conflicted {
            self.conflicted = conflicted;
            self.refresh_digest();
        }
        self.want_relations(window, cx);
        let header = self.render_header(cx);
        let body = match (&self.load, &self.data) {
            (LoadState::Ready, Some(_)) if self.show_conflicts => self.render_conflicts(cx),
            (LoadState::Ready, Some(data)) if data.folded.changes.is_empty() => {
                change_cards::no_changes_state(if data.commits.is_empty() {
                    format!("{} has no commits of its own.", self.branch)
                } else {
                    format!(
                        "Its commits change nothing against {} in the end.",
                        self.target
                    )
                })
                .into_any_element()
            }
            (LoadState::Ready, Some(_)) => {
                let rows = AnyView::from(self.list_view.clone())
                    .cached(StyleRefinement::default().size_full());
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(
                        v_flex()
                            .w(px(OUTLINE_WIDTH))
                            .flex_none()
                            .min_h_0()
                            .border_r_1()
                            .border_color(studio_ui::ds::surface::rule(cx))
                            .child(
                                div().px(px(space::MD)).pt(px(space::MD)).child(
                                    studio_ui::ds::pill_search(
                                        "review-search",
                                        self.search.clone(),
                                        cx,
                                    )
                                    .w_full(),
                                ),
                            )
                            .child(rows),
                    )
                    .child(self.render_record(cx))
                    .into_any_element()
            }
            (LoadState::Failed(error), _) => {
                studio_ui::ds::error_state("The review could not be read", error.clone())
                    .child(
                        studio_ui::ds::state_action(
                            "refresh-failed",
                            "Refresh",
                            &Refresh,
                            &self.focus_handle,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                    )
                    .into_any_element()
            }
            _ if self.reading_slowly => change_cards::reading_state(Some(
                "The server is still working out the changes. On a large graph this can take a \
                 few minutes.",
            ))
            .into_any_element(),
            _ => change_cards::reading_state(None).into_any_element(),
        };
        // Typing in the search box must not move between entities, nor decide on them; the
        // summary takes ↵ and Esc while it is open.
        // What the bar under the changes holds: it is drawn from this, and its keys are
        // registered from it, as its buttons are enabled (constitution VIII), its key context
        // included.
        self.sync_merge_step();
        let bar = self.finish_bar(cx);
        let finishes = bar == Some(FinishBar::Footer { blocked: None });
        let confirms = bar == Some(FinishBar::Summary(Confirm::Offered));
        let summary = matches!(bar, Some(FinishBar::Summary(_)));
        let mut context =
            studio_ui::ds::search_key_context("Review", &self.search.focus_handle(cx), window, cx);
        if summary {
            context.add("finishing");
        }
        // The bar's buttons show the keys of this frame's context, not the frame before's.
        let bar_keys = context.clone();
        let decides = self.decides() && self.data.is_some();
        v_flex()
            .key_context(context)
            .track_focus(&self.focus_handle)
            .size_full()
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(|this, _: &NextOpen, window, cx| this.next_open(window, cx)))
            .on_action(cx.listener(|this, _: &NextLeaf, _, cx| this.step_leaf(true, cx)))
            .on_action(cx.listener(|this, _: &PreviousLeaf, _, cx| this.step_leaf(false, cx)))
            // Deciding writes nothing; it is offered wherever this review decides (spec 054).
            // Looking writes nothing and decides nothing: it is offered on any review read.
            .when(self.data.is_some(), |view| {
                view.on_action(cx.listener(|this, _: &MarkNotLookedAt, _, cx| {
                    this.look_selected(false, false, cx)
                }))
                .on_action(cx.listener(|this, _: &MarkTypeLookedAt, _, cx| {
                    this.look_selected(true, true, cx)
                }))
                .on_action(cx.listener(|this, _: &MarkBranchLookedAt, _, cx| {
                    this.look_level(outline::Level::Branch, true, cx)
                }))
            })
            .when(decides, |view| {
                view.on_action(
                    cx.listener(|this, _: &Reject, _, cx| this.reject_selected(false, cx)),
                )
                .on_action(
                    cx.listener(|this, _: &RejectType, _, cx| this.reject_selected(true, cx)),
                )
                .on_action(cx.listener(|this, _: &RejectBranch, _, cx| {
                    this.reject_level(outline::Level::Branch, cx)
                }))
            })
            .when(finishes, |view| {
                view.on_action(cx.listener(|this, _: &Finish, _, cx| this.finish(cx)))
            })
            .when(confirms, |view| {
                view.on_action(
                    cx.listener(|this, _: &ConfirmFinish, _, cx| this.confirm_finish(cx)),
                )
            })
            .when(summary, |view| {
                view.on_action(cx.listener(|this, _: &CancelFinish, _, cx| this.cancel_finish(cx)))
            })
            // Edit is registered only while the credential may change the branch, as its
            // button is enabled (constitution VIII).
            .when(self.change_refusal(cx).is_none(), |view| {
                view.on_action(cx.listener(|this, _: &EditChange, window, cx| {
                    if this.cards_shown()
                        && this.finishing.is_none()
                        && let Some(ix) = this.selected
                    {
                        this.open_edit(ix, window, cx);
                    }
                }))
            })
            // Summarizing the review writes nothing: it works whatever the credential may do.
            .on_action(cx.listener(|this, _: &Summarize, _, cx| this.summarize(cx)))
            .when(self.selected_node().is_some(), |view| {
                view.on_action(cx.listener(|this, _: &OpenChanged, window, cx| {
                    this.open_selected_page(window, cx)
                }))
            })
            // ⌘R reads the review again, as its Refresh buttons do, and goes on to the
            // workspace, which reads the graph's schema, branches and counts again.
            .on_action(cx.listener(|this, _: &Refresh, _, cx| {
                this.reload(cx);
                cx.propagate();
            }))
            .child(header)
            .child(body)
            .children(self.render_finish_bar(bar, &bar_keys, window, cx))
    }
}

/// The outline's width, beside the record.
const OUTLINE_WIDTH: f32 = 300.;

/// A review's list of changes as a view of its own, drawn cached and again when the review
/// notifies (it observes it), as History's rows are (`docs/drawing.md`): a key typed in the
/// review's search draws the review around the field and leaves the list as it was.
pub(crate) struct ReviewRows {
    /// Draws the list: the review's function for it, which is all the list knows of the review.
    draw: Box<dyn Fn(&mut App) -> AnyElement>,
    _changed: Subscription,
    /// How often the list was drawn, for the test that typing leaves it.
    #[cfg(test)]
    pub(crate) renders: usize,
}

impl ReviewRows {
    /// Made with the review, not on its first draw: the list `draw` draws, drawn again when
    /// what `follow` subscribes it to (the review's notifies) says it changed.
    fn new(
        draw: impl Fn(&mut App) -> AnyElement + 'static,
        follow: impl FnOnce(&mut Context<Self>) -> Subscription,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|cx| ReviewRows {
            draw: Box::new(draw),
            _changed: follow(cx),
            #[cfg(test)]
            renders: 0,
        })
    }
}

impl Render for ReviewRows {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let list = (self.draw)(cx);
        v_flex().size_full().child(list)
    }
}

/// A Refresh button's tooltip, which shows the key that does the same in the review.
fn refresh_tooltip(
    title: &'static str,
    focus: &FocusHandle,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + use<> {
    let focus = focus.clone();
    move |_, cx| studio_ui::ds::tooltip_for_action_in_view(title, &Refresh, &focus, cx)
}

/// Opens the review of `branch` against `target`. A merge starts there, from a head the person
/// has seen: opening never merges.
pub fn open_review(
    workspace: &mut Workspace,
    branch: String,
    target: String,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    open_review_with(workspace, branch, target, false, window, cx)
}

/// [`open_review`], as the pane's preview tab when `preview` says so.
pub fn open_review_with(
    workspace: &mut Workspace,
    branch: String,
    target: String,
    preview: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(session) = workspace.session().cloned() else {
        return;
    };
    if branch == target {
        workspace.show_toast(
            studio_workspace::ToastKind::Info,
            format!("You are on {target}. Switch to another branch to review it against {target}."),
            cx,
        );
        return;
    }
    let key = review_key(&branch, &target);
    workspace.open_item_with::<ReviewView>(key, preview, window, cx, |window, cx| {
        ReviewView::new(session, branch, target, window, cx)
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use graph_client::api::{ChangeImageOutput, EntityKind};
    use serde_json::json;

    use super::*;
    use graph_store::test_server::snapshot;

    fn change(id: &str, after: Value) -> FoldedChange {
        FoldedChange {
            kind: EntityKind::Node,
            type_id: "t-Person".into(),
            type_name: "Person".into(),
            id: id.into(),
            before: None,
            after: Some(ChangeImageOutput {
                properties: after.as_object().unwrap().clone(),
                endpoints: None,
            }),
            commits: vec!["c1".into()],
        }
    }

    #[test]
    fn search_matches_ids_types_and_values_case_blind() {
        let c = change(
            "person-000001",
            json!({"name": "Donald Dijkstra", "born": 1985}),
        );
        let text = search_text_of(&c);
        for found in ["000001", "person", "dijkstra", "1985"] {
            assert!(text.contains(found), "{found}");
        }
        assert!(!text.contains("lovelace"));
    }

    /// An entity shows in the outline when its own change or a relationship on it matches the
    /// search, under its type, which counts what it shows (spec 054).
    #[test]
    fn a_search_keeps_the_entities_whose_changes_match_and_types_count_what_shows() {
        let schema = SchemaModel::parse(
            "node Person {\n    slug: String @key\n    name: String?\n}\n\
             node Note {\n    slug: String @key\n    title: String?\n}\n\
             edge About: Note -> Person\n",
        )
        .unwrap();
        let mut note = change("lunch", json!({"slug": "lunch", "title": "Lunch notes"}));
        note.type_id = "t-Note".into();
        note.type_name = "Note".into();
        let mut about = change("e1", json!({}));
        about.kind = EntityKind::Edge;
        about.type_id = "t-About".into();
        about.type_name = "About".into();
        about.after.as_mut().unwrap().endpoints = Some(json!({"from": "lunch", "to": "maya"}));
        let folded = FoldedChanges {
            changes: vec![
                change("maya", json!({"slug": "maya", "name": "Ada"})),
                note,
                about,
            ],
            raw_changes: 3,
        };
        let groups = EntityGroups::new(&folded, Some(&schema));
        let folded = Arc::new(folded);
        let index: Arc<[outline::OutlineType]> = outline::index(&folded, &groups).into();
        let data = ReviewData {
            fork: None,
            head: None,
            commits: Vec::new().into(),
            fork_read: None,
            outline: index,
            search: SearchIndex::new(folded.clone()),
            counts: folded.counts(),
            leaves: Leaves::default(),
            by_entity: entity_order(&folded.changes),
            by_key: HashMap::new(),
            card_rows: CardRows::default(),
            marks: folded.changes.iter().map(mark_of).collect(),
            schema: None,
            folded,
            groups,
            partial: false,
            moved_while_reading: false,
            merged_in: false,
            commits_capped: None,
        };
        let shown = |query: &str| {
            let matched = data.search.matches(query);
            let (rows, types) = outline::rows(&data, matched.as_deref(), &HashSet::new());
            assert!(matches!(rows.first(), Some(outline::Row::Type(0)) | None));
            rows.iter()
                .map(|row| match row {
                    outline::Row::Type(ix) => {
                        format!("{} +{}", types[*ix].type_name, types[*ix].added)
                    }
                    outline::Row::Entity { group, .. } => data.groups.groups[*group].id.clone(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(""), ["Person +1", "maya", "Note +1", "lunch"]);
        assert_eq!(shown("ada"), ["Person +1", "maya"]);
        assert_eq!(shown("lunch notes"), ["Note +1", "lunch"]);
        // An end of a relationship finds the entity it is reviewed on.
        assert_eq!(shown("maya"), ["Person +1", "maya", "Note +1", "lunch"]);
        // A folded type keeps its row and hides its entities.
        let folded_types: HashSet<(bool, String)> = [(false, "Note".to_owned())].into();
        let (rows, _) = outline::rows(&data, None, &folded_types);
        assert_eq!(rows.len(), 2 + 1);
        // A conflict finds its entity's change by type and id.
        assert_eq!(data.change_to("Person", "maya"), Some(0));
        assert_eq!(data.change_to("Note", "lunch"), Some(1));
        assert_eq!(data.change_to("About", "e1"), Some(2));
        assert_eq!(data.change_to("Person", "lunch"), None);
    }

    /// A decision holds for the change as it was decided, read from any commit: changed again
    /// since, it is open again.
    #[test]
    fn a_decision_is_kept_by_the_change_as_it_was_decided() {
        let reviewed = change("p1", json!({"name": "Ada"}));
        let mut read_again = reviewed.clone();
        read_again.commits = vec!["r1".into()];
        assert_eq!(
            mark_of(&reviewed),
            mark_of(&read_again),
            "another head, same change"
        );
        let again = change("p1", json!({"name": "Ada Lovelace"}));
        assert_ne!(mark_of(&reviewed), mark_of(&again), "changed again");
        assert_ne!(
            mark_of(&reviewed),
            mark_of(&change("p2", json!({"name": "Ada"}))),
            "another entity"
        );
    }

    /// A last page of changes past the cap is said partial, as the feed's fold says it: the cap
    /// left changes out whether or not the server named a page after it. Before, the diff's
    /// fold said such a review whole.
    #[gpui::test]
    async fn a_last_page_past_the_cap_is_partial(cx: &mut gpui::TestAppContext) {
        let mut acx = cx.to_async();
        let cause: ChangeCauseOutput = serde_json::from_value(json!({
            "graph_commit_id": "c1", "authored_branch": "feature", "authored_at": 0
        }))
        .unwrap();
        let change: graph_client::api::EntityChangeOutput = serde_json::from_value(json!({
            "kind": "node", "type": { "id": "Person", "name": "Person" }, "id": "p", "op": "update"
        }))
        .unwrap();
        let (fold, partial) = fold_pages(
            &|_, _| {},
            &mut acx,
            async |_: Option<String>, _: u32, _: &mut AsyncApp| {
                let changes = (0..=REVIEW_CHANGE_CAP)
                    .map(|i| graph_client::api::EntityChangeOutput {
                        id: format!("p{i}"),
                        ..change.clone()
                    })
                    .collect();
                let block = ChangeBlockOutput {
                    cause: cause.clone(),
                    changes,
                };
                Ok((block, None))
            },
        )
        .await
        .unwrap();
        assert_eq!(fold.raw_changes(), REVIEW_CHANGE_CAP);
        assert!(partial, "the cap left a change out");
    }

    /// A review behind another tab whose read is out when the token changes lets that read go:
    /// it is the old token's, and nothing reads the review again until it is drawn. Before, the
    /// read stayed, and landing showed the old token's cards, with Revert and Edit, until the
    /// review was shown.
    #[gpui::test]
    async fn a_hidden_reviews_read_under_the_old_token_does_not_land(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, _) = reviewed_server_writing(false, cx);
        let (_blank, cx) = cx.add_window_view(|_, _| gpui::EmptyView);
        let hidden = cx.update(|window, cx| {
            let session = session.clone();
            cx.new(|cx| ReviewView::new(session, "feature".into(), "main".into(), window, cx))
        });
        cx.run_until_parked();
        // A Refresh's read is out under the old token when the token changes.
        hidden.update(cx, |view, cx| view.reload(cx));
        session.update(cx, |_, cx| cx.emit(SessionEvent::CredentialChanged));
        cx.run_until_parked();
        hidden.read_with(cx, |view, _| {
            assert!(
                view.data.is_none() && view.cards.is_empty(),
                "no cards landed"
            );
            assert!(matches!(view.load, LoadState::Loading { .. }));
            assert!(view.read_owed, "read again when drawn");
            assert!(!view.reading_slowly);
        });
    }

    /// A review not drawn (restored with the workspace behind another tab) reads no diff until
    /// it is shown; drawn, it reads. Before, every restored review read its whole diff at start.
    #[gpui::test]
    async fn a_review_not_drawn_reads_no_diff(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, _) = reviewed_server_writing(false, cx);
        let (_blank, cx) = cx.add_window_view(|_, _| gpui::EmptyView);
        let hidden = cx.update(|window, cx| {
            let session = session.clone();
            cx.new(|cx| ReviewView::new(session, "feature".into(), "main".into(), window, cx))
        });
        cx.run_until_parked();
        hidden.read_with(cx, |view, _| {
            assert!(
                view._load_task.is_none() && view.data.is_none(),
                "no diff read"
            );
            assert!(view.read_owed, "it reads when drawn");
        });
        let (shown, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        shown.read_with(cx, |view, _| assert!(matches!(view.load, LoadState::Ready)));
    }

    /// Typing in the review's search draws the review around the field and leaves its list of
    /// changes as it was until the search lands, which draws it once (`docs/drawing.md`,
    /// spec 033): the list is a cached view of its own.
    #[gpui::test]
    async fn typing_in_the_search_leaves_the_changes_as_they_were(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            // Nothing turns while draws are counted: a spinner (this server answers no dry run)
            // draws the review a few times a second.
            cx.set_reduce_motion(true);
        });
        let (session, _asked) = reviewed_server_writing(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        let renders = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, cx| view.list_view.read(cx).renders)
        };
        assert!(renders(cx) > 0, "the list is drawn");
        // The list follows the review.
        let before = renders(cx);
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(renders(cx), before + 1);
        // The first key also switches GPUI to keyboard input, which draws the whole window
        // once; the keys after it are the ones counted.
        view.update_in(cx, |view, window, cx| {
            window.focus(&view.search.focus_handle(cx), cx)
        });
        cx.simulate_input("p");
        cx.run_until_parked();
        let before = renders(cx);
        cx.simulate_input("er");
        cx.run_until_parked();
        view.read_with(cx, |view, cx| assert_eq!(view.search_text(cx), "per"));
        assert_eq!(renders(cx), before, "the search field drew the list");
        // The search lands once typing pauses, and draws the list once.
        cx.executor().advance_clock(SEARCH_DELAY * 2);
        cx.run_until_parked();
        assert_eq!(renders(cx), before + 1);
    }

    /// Round 4: J and K open a change, which looks at it, and a key that looks at something new
    /// draws the outline as often as one that does not: the look is the digest followed in
    /// place, not the draft worked out again (`docs/drawing.md`).
    #[gpui::test]
    async fn a_key_that_looks_at_a_change_draws_the_outline_once(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            cx.set_reduce_motion(true);
            let context = Some("Review && !searching && !finishing");
            cx.bind_keys([
                gpui::KeyBinding::new("j", NextChange, context),
                gpui::KeyBinding::new("k", PreviousChange, context),
            ]);
        });
        let (session, _asked) = reviewed_server_writing(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| window.focus(&view.focus_handle, cx));
        // The first key also switches GPUI to keyboard input, which draws the window once.
        cx.simulate_keystrokes("j");
        cx.run_until_parked();
        let counts = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, cx| {
                (view.list_view.read(cx).renders, view.digests_made)
            })
        };
        // K opens p1, looked at already: what a key draws when it looks at nothing new (the
        // record's relationships landing draw too).
        let (renders, digests) = counts(cx);
        cx.simulate_keystrokes("k");
        cx.run_until_parked();
        let plain = counts(cx).0 - renders;
        // J opens p2, marked not looked at first: looking at it draws nothing more.
        view.update(cx, |view, cx| {
            view.look_level(outline::Level::Entity(1), false, cx)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert_eq!(view.digest.looked, 1));
        let (renders, _) = counts(cx);
        cx.simulate_keystrokes("j");
        cx.run_until_parked();
        assert_eq!(
            counts(cx),
            (renders + plain, digests),
            "no more draws, no digest"
        );
        view.read_with(cx, |view, _| assert_eq!(view.digest.looked, 2));
    }

    /// Round 4: a row shows only its exceptions (spec 054, Outline). Reject shows on the row
    /// hovered or selected and stays only while it stands; a row undone only for a change it
    /// needs keeps a cross that does nothing; a kind's glyph shows only under a type of mixed
    /// kinds, whose count then splits; and what weight, colour and strike-through draw is said
    /// to a screen reader in words.
    #[test]
    fn a_row_shows_only_its_exceptions() {
        use crate::decisions::{Mark, Share};
        use outline::{Control, OutlineType, glyph_of, mark_words};
        let untouched = Mark::default();
        let rejected = Mark {
            undone: Share::All,
            chosen: true,
            ..Mark::default()
        };
        let follows = Mark {
            undone: Share::All,
            ..Mark::default()
        };
        let partly = Mark {
            undone: Share::Some,
            chosen: true,
            ..Mark::default()
        };
        let control = Control::of(untouched, true);
        assert!(
            !control.persistent && control.acts,
            "Reject on hover or selection only"
        );
        let control = Control::of(rejected, true);
        assert!(control.persistent && control.acts && control.icon == IconName::Close);
        assert_eq!(control.words, "Take the rejection back");
        let control = Control::of(follows, true);
        assert!(control.persistent && !control.acts);
        let control = Control::of(partly, true);
        assert!(control.persistent && control.acts && control.icon == IconName::Dash);
        assert!(
            !Control::of(rejected, false).acts,
            "a review that decides nothing"
        );

        let of = |added: usize, changed: usize, removed: usize| OutlineType {
            is_edge: false,
            type_name: "Person".into(),
            groups: (0..added + changed + removed).collect(),
            added,
            changed,
            removed,
        };
        let uniform = of(0, 4, 0);
        assert!(!uniform.mixed());
        assert_eq!(uniform.count_text(), "4");
        assert_eq!(glyph_of(&uniform, ChangeKind::Changed), None);
        assert_eq!(of(3, 0, 0).count_text(), "+3");
        assert_eq!(of(0, 0, 2).count_text(), "−2");
        assert_eq!(glyph_of(&of(3, 0, 0), ChangeKind::Added), None);
        let mixed = of(1, 2, 1);
        assert!(mixed.mixed());
        assert_eq!(mixed.count_text(), "4 · +1 −1");
        assert_eq!(mixed.count_words(), "4 entities, 1 new, 1 removed");
        assert_eq!(glyph_of(&mixed, ChangeKind::Added), Some(ChangeKind::Added));
        assert_eq!(
            glyph_of(&mixed, ChangeKind::Removed),
            Some(ChangeKind::Removed)
        );
        assert_eq!(glyph_of(&mixed, ChangeKind::Changed), None);
        assert_eq!(of(1_200, 0, 0).count_words(), "1,200 entities, all new");

        assert_eq!(
            mark_words(Some(ChangeKind::Changed), untouched, "main"),
            "Changed on this branch"
        );
        assert_eq!(
            mark_words(
                Some(ChangeKind::Added),
                Mark {
                    unseen: true,
                    ..rejected
                },
                "main"
            ),
            "New on this branch. Rejected: undone on the branch before the merge. Not looked at"
        );
        assert_eq!(
            mark_words(
                None,
                Mark {
                    conflict: true,
                    ..Mark::default()
                },
                "main"
            ),
            "Conflicts with main: main keeps its version"
        );
    }

    /// Round 4: the rows' and the header's menus (spec 054, Outline): an entity's offers Reject,
    /// or taking it back, and Mark as not looked at, or as looked at; a type's rejects or marks
    /// every one of it; the header's Reject all and Mark all looked at, the outline having no
    /// row for the branch. Each runs what it says, and a row clicked is looked at.
    #[gpui::test]
    async fn the_menus_reject_and_look_at_rows_types_and_the_branch(cx: &mut gpui::TestAppContext) {
        use crate::decisions::Finish as Plan;
        use outline::{Command, Level};
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, _asked) = reviewed_server_writing(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            let labels = |entries: Vec<outline::Entry>| {
                entries
                    .into_iter()
                    .map(|entry| (entry.label, entry.enabled))
                    .collect::<Vec<_>>()
            };
            let looked = |view: &ReviewView| view.digest.looked;
            // p1 is looked at as the review opens on it; p2 is not.
            assert_eq!(
                labels(view.entity_menu(0)),
                [
                    ("Reject".into(), true),
                    ("Mark as not looked at".into(), true)
                ]
            );
            assert_eq!(
                labels(view.entity_menu(1)),
                [("Reject".into(), true), ("Mark as looked at".into(), true)]
            );
            view.run(Command::Look(Level::Entity(0), false), cx);
            assert_eq!(looked(view), 0);
            // A row clicked is looked at.
            view.select_group(1, cx);
            assert_eq!(looked(view), 1);
            view.run(Command::Reject(Level::Entity(1)), cx);
            assert_eq!(
                labels(view.entity_menu(1))[0],
                ("Take the rejection back".into(), true)
            );
            assert_eq!(
                view.plan().unwrap().description("main"),
                "Merge 1 change into main and undo 1 rejected"
            );
            view.run(Command::Reject(Level::Entity(1)), cx);
            assert_eq!(view.plan().unwrap().label("main"), "Merge 2 changes");
            // The type: every one of it, and its fold.
            assert_eq!(
                labels(view.type_menu(0)),
                [
                    ("Reject every Person".into(), true),
                    ("Mark every Person looked at".into(), true),
                    ("Fold".into(), true),
                ]
            );
            view.run(Command::Look(Level::Type(0), true), cx);
            assert_eq!(looked(view), 2);
            assert!(!view.type_menu(0)[1].enabled, "every one looked at");
            let Command::Fold(key) = view.type_menu(0)[2].command.clone() else {
                panic!("the third entry folds")
            };
            view.run(Command::Fold(key), cx);
            assert_eq!(view.type_menu(0)[2].label, "Unfold");
            // The header's menu: the whole branch.
            assert_eq!(
                labels(view.branch_menu()),
                [
                    ("Reject all".into(), true),
                    ("Mark all looked at".into(), false)
                ]
            );
            view.run(view.branch_menu()[0].command.clone(), cx);
            assert!(matches!(view.plan(), Some(Plan::Delete(_))));
            assert_eq!(view.branch_menu()[0].label, "Take back every rejection");
            view.run(view.branch_menu()[0].command.clone(), cx);
            view.run(Command::Look(Level::Branch, false), cx);
            assert_eq!(looked(view), 0);
            assert!(view.branch_menu()[1].enabled);
            view.run(view.branch_menu()[1].command.clone(), cx);
            assert_eq!(looked(view), 2);
        });
    }

    /// A card a merge would stop on says so, found in one lookup of the conflicts; conflicts
    /// that replaced them with none at that card mark nothing (spec 033).
    #[gpui::test]
    async fn a_card_a_merge_would_stop_on_says_so(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, _asked) = reviewed_server_writing(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, _| {
            let data = view.data.as_ref().expect("read");
            let (type_name, id) = {
                let g = &data.groups.groups[0];
                (g.type_name.clone(), g.id.clone())
            };
            let conflict = |id: &str| MergeConflictOutput {
                entity_kind: graph_client::api::EntityKind::Node,
                type_name: type_name.clone(),
                kind: graph_client::api::MergeConflictKind::DivergentUpdate,
                message: "changed on both".into(),
                entity_id: Some(id.to_owned()),
            };
            view._preview_task = None;
            view.preview = Preview::Conflicts(Conflicts::new(vec![
                conflict("someone-else"),
                conflict(&id),
            ]));
            let data = view.data.as_ref().expect("read");
            assert!(view.conflict_of(data, 0).is_some());
            view.conflicted = view.conflicted_changes();
            view.refresh_digest();
            let leaves = view.level_leaves(outline::Level::Entity(0));
            assert!(view.mark_of_leaves(&leaves).conflict);
            // Conflicts that replaced those, which hold no conflict at it.
            view.preview = Preview::Conflicts(Conflicts::new(vec![conflict("someone-else")]));
            let data = view.data.as_ref().expect("read");
            assert!(view.conflict_of(data, 0).is_none());
        });
    }

    /// The leaf of the change to `id`: its property `name`, or the change whole.
    fn leaf_of_id(view: &ReviewView, id: &str, name: Option<&str>) -> usize {
        let data = view.data.as_ref().expect("read");
        let change = data
            .folded
            .changes
            .iter()
            .position(|change| change.id == id)
            .unwrap_or_else(|| panic!("the review holds {id}"));
        data.leaves.leaf_of(change, name).expect("a leaf")
    }

    /// A review of p1 added, p2's name set and p3 added on feature, whose writes each commit
    /// `r<n>` over the one before and affect one node, and whose merge base names the head the
    /// last write left, as a server's does.
    fn undo_server(
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        undo_server_answering(200, 1, cx)
    }

    /// As [`undo_server`], each write answered `status`, affecting `affected` nodes.
    fn undo_server_answering(
        status: u16,
        affected: i64,
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        let block = |id: &str, parent: &str, change: Value| json!({ "cause": { "graph_commit_id": id, "parent_commit_id": parent, "authored_branch": "feature", "authored_at": 0, "actor_id": "act-dev" }, "changes": [change] });
        let added = |id: &str| json!({ "kind": "node", "type": { "id": "Person", "name": "Person" }, "id": id, "op": "insert", "before": null, "after": { "properties": { "slug": id, "name": "x" } } });
        let named = json!({ "kind": "node", "type": { "id": "Person", "name": "Person" }, "id": "p2", "op": "update", "before": { "properties": { "slug": "p2", "name": "Ada" } }, "after": { "properties": { "slug": "p2", "name": "Ada Lovelace" } } });
        let feed = json!({ "blocks": [block("f1", "m1", added("p1")), block("f2", "f1", named), block("f3", "f2", added("p3"))], "cursor": "c", "caught_up": true });
        let written = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let head = written.clone();
        review_server_with(
            None,
            false,
            Some(feed),
            "r2",
            move |n| {
                if status != 200 {
                    return (
                        status,
                        json!({ "error": "the branch moved", "code": "graph_commit_mismatch", "disposition": { "effects": "none", "action": "refresh" } }),
                    );
                }
                written.store(n + 1, std::sync::atomic::Ordering::SeqCst);
                let parent = if n == 0 {
                    "f3".to_owned()
                } else {
                    format!("r{n}")
                };
                (
                    200,
                    json!({ "branch": "feature", "query_name": "q", "affected_nodes": affected, "affected_edges": 0,
                        "commit": { "graph_commit_id": format!("r{}", n + 1), "graph_manifest_version": 3, "kind": "published", "created_at": 0, "parent_commit_id": parent } }),
                )
            },
            move |path, _, _| {
                path.ends_with("/branches/merge-base").then(|| {
                    let n = head.load(std::sync::atomic::Ordering::SeqCst);
                    let source = if n == 0 { "f3".to_owned() } else { format!("r{n}") };
                    let commit = json!({ "graph_commit_id": "m1", "graph_manifest_version": 1, "kind": "published", "created_at": 0, "parent_commit_id": null });
                    (200, json!({ "merge_base": commit, "source": "feature", "source_commit_id": source, "target": "main", "target_commit_id": "m2" }))
                })
            },
            cx,
        )
    }

    /// Rejected changes are undone on the branch before the merge (spec 054): nothing is written
    /// while deciding or with the summary open; confirmed, the deletes go bound to the reviewed
    /// head, the restores bound to the commit the deletes left, and the merge, of the head the
    /// undo left, only once both landed.
    /// Big branches (spec 054): the summary writes its counts grouped, as Studio writes every
    /// count. A 47,000-change review read "4500 of which you haven't looked at".
    #[gpui::test]
    async fn the_summary_groups_its_counts(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let changes = (0..1_200)
            .map(|k| {
                let id = format!("person-{k:05}");
                node_change(
                    "Person",
                    &id,
                    "update",
                    json!({ "properties": { "slug": id, "name": "Old" } }),
                    json!({ "properties": { "slug": id, "name": "New" } }),
                )
            })
            .collect();
        let (session, _) = server_of(PEOPLE, changes, |_, _, _| None, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| view.finish(cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let finishing = view.finishing.as_ref().expect("the summary is open");
            assert_eq!(
                finishing.steps[0].words,
                "Merge 1,200 changes into main, 1,199 of which you haven't looked at, then \
                 delete feature."
            );
        });
    }

    #[gpui::test]
    async fn rejected_changes_are_undone_on_the_branch_then_the_rest_merges(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, asked) = undo_server(cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        asked.lock().unwrap().clear();
        view.update(cx, |view, cx| {
            assert!(matches!(view.load, LoadState::Ready));
            let rejected = [
                leaf_of_id(view, "p1", None),
                leaf_of_id(view, "p2", Some("name")),
            ];
            view.reject(&rejected, cx);
            // p3 is not looked at: it lands all the same.
            assert_eq!(
                view.plan().unwrap().description("main"),
                "Merge 1 change into main and undo 2 rejected"
            );
            assert_eq!(view.finish_blocked(cx), None);
            view.finish(cx);
            assert!(
                view.finishing.as_ref().unwrap().building,
                "made off the main thread"
            );
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let finishing = view.finishing.as_ref().expect("the summary is open");
            let words: Vec<&str> = finishing.steps.iter().map(|s| s.words.as_str()).collect();
            assert_eq!(words.len(), 3, "{words:?}");
            assert!(words[0].contains("remove 1 entity"), "{words:?}");
            assert!(words[1].contains("put 1 entity back"), "{words:?}");
            assert_eq!(
                words[2],
                "Merge 1 change into main, 1 of which you haven't looked at, then delete feature.",
            );
        });
        cx.run_until_parked();
        assert!(
            !asked.lock().unwrap().iter().any(|r| r.contains("/mutate")
                || (r.contains("/branches/merge?") && !r.contains("\"dry_run\":true"))),
            "the summary writes nothing until it is confirmed"
        );
        view.update(cx, |view, cx| view.confirm_finish(cx));
        cx.run_until_parked();
        let asked = asked.lock().unwrap().clone();
        let bound: Vec<String> = asked
            .iter()
            .filter(|request| request.contains("/mutate"))
            .map(|request| request.rsplit(' ').next().unwrap().to_owned())
            .collect();
        assert_eq!(bound, ["f3", "r1"], "{asked:?}");
        let merged = asked
            .iter()
            .position(|r| r.contains("/branches/merge?") && !r.contains("\"dry_run\":true"))
            .expect("the merge was sent");
        let last_write = asked.iter().rposition(|r| r.contains("/mutate")).unwrap();
        assert!(merged > last_write, "the merge goes after the undo");
        view.read_with(cx, |view, _| {
            assert_eq!(view.fixes_running, 0);
            assert_eq!(view.bound_head.as_deref(), Some("r2"));
            let finishing = view.finishing.as_ref().unwrap();
            for step in &finishing.steps {
                assert!(
                    matches!(step.state, finish::StepState::Done(_)),
                    "{}: {:?}",
                    step.words,
                    step.state
                );
            }
            assert!(matches!(view.merge, MergeState::Merged { .. }));
        });
    }

    /// The keys decide on entities on screen only: not under "Reading changes…" while a Refresh
    /// reads, nor under the conflicts list, where a key would decide on an entity nobody sees.
    #[gpui::test]
    async fn keys_act_only_on_the_cards_shown(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, asked) = reviewed_server_writing(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        asked.lock().unwrap().clear();
        for hide in [
            |view: &mut ReviewView| view.load = LoadState::Loading { folded: 0 },
            |view: &mut ReviewView| view.show_conflicts = true,
        ] {
            view.update(cx, |view, cx| {
                hide(view);
                let looked = view.digest.looked;
                view.reject_selected(false, cx);
                view.reject_selected(true, cx);
                view.look_selected(true, true, cx);
                view.look_selected(false, false, cx);
                assert_eq!(view.draft.len(), 0);
                assert_eq!(view.digest.looked, looked);
                view.load = LoadState::Ready;
                view.show_conflicts = false;
            });
        }
        cx.run_until_parked();
        assert!(
            !asked
                .lock()
                .unwrap()
                .iter()
                .any(|request| request.contains("/mutate"))
        );
    }

    /// The keys (spec 054, round 4): a change opened is looked at (J, K, N), as a message read
    /// is, and U marks it not looked at again; X rejects the selected entity, ⇧X its type and ⌥X
    /// the whole branch, and the same key again takes the rejection back; ⇧A and ⌥A mark a type
    /// or everything looked at; ⌘↵ opens the summary, Esc closes it, and nothing is written. The
    /// entity the review opens on is looked at: the record shows it.
    #[gpui::test]
    async fn the_keys_look_and_reject_at_each_level(cx: &mut gpui::TestAppContext) {
        use crate::decisions::Finish as Plan;
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            let context = Some("Review && !searching && !finishing");
            cx.bind_keys([
                gpui::KeyBinding::new("j", NextChange, context),
                gpui::KeyBinding::new("k", PreviousChange, context),
                gpui::KeyBinding::new("n", NextOpen, context),
                gpui::KeyBinding::new("x", Reject, context),
                gpui::KeyBinding::new("u", MarkNotLookedAt, context),
                gpui::KeyBinding::new("shift-a", MarkTypeLookedAt, context),
                gpui::KeyBinding::new("shift-x", RejectType, context),
                gpui::KeyBinding::new("alt-a", MarkBranchLookedAt, context),
                gpui::KeyBinding::new("alt-x", RejectBranch, context),
            ]);
            cx.bind_keys([
                gpui::KeyBinding::new("cmd-enter", Finish, Some("Review")),
                gpui::KeyBinding::new("escape", CancelFinish, Some("Review && finishing")),
            ]);
        });
        let (session, asked) = reviewed_server_writing(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| window.focus(&view.focus_handle, cx));
        asked.lock().unwrap().clear();
        let plan = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |view, _| view.plan());
        let label = |cx: &mut gpui::VisualTestContext| plan(cx).unwrap().label("main");
        let looked = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| {
                let data = view.data.as_ref().unwrap();
                let counted = (0..data.leaves.len())
                    .filter(|&leaf| view.draft.looked_at(&data.leaves, leaf))
                    .count();
                assert_eq!(view.digest.looked, counted, "the digest follows the draft");
                counted
            })
        };
        let selected = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| view.selected_group_ix())
        };
        // Nothing done merges everything; p1, which the review opens on, is looked at.
        assert_eq!(label(cx), "Merge 2 changes");
        assert_eq!(selected(cx), Some(0));
        assert_eq!(looked(cx), 1);
        // Opened, a change is looked at: J opens p2, K p1 again.
        cx.simulate_keystrokes("j");
        assert_eq!(looked(cx), 2);
        cx.simulate_keystrokes("k");
        assert_eq!(looked(cx), 2);
        // U marks p1 not looked at; nothing else moves.
        cx.simulate_keystrokes("u");
        assert_eq!(looked(cx), 1);
        assert_eq!(label(cx), "Merge 2 changes");
        // X rejects p1, and again takes it back: a rejection is a look while it stands.
        cx.simulate_keystrokes("x");
        assert_eq!(label(cx), "Merge 1 change");
        assert_eq!(
            plan(cx).unwrap().description("main"),
            "Merge 1 change into main and undo 1 rejected"
        );
        // The label leaves the rejection to the progress beside it.
        assert_eq!(
            view.read_with(cx, |view, _| view.progress(view.plan().unwrap())),
            "2 of 2 looked at · 1 rejected"
        );
        assert_eq!(looked(cx), 2);
        cx.simulate_keystrokes("x");
        assert_eq!(label(cx), "Merge 2 changes");
        assert_eq!(looked(cx), 1);
        // ⇧X the type, ⌥X the branch, each a toggle.
        cx.simulate_keystrokes("shift-x");
        assert!(matches!(plan(cx), Some(Plan::Delete(_))));
        assert_eq!(
            view.read_with(cx, |view, _| view.progress(view.plan().unwrap())),
            "2 of 2 looked at · 2 rejected"
        );
        cx.simulate_keystrokes("shift-x");
        assert_eq!(label(cx), "Merge 2 changes");
        cx.simulate_keystrokes("alt-x");
        assert!(matches!(plan(cx), Some(Plan::Delete(_))));
        cx.simulate_keystrokes("alt-x");
        assert_eq!(label(cx), "Merge 2 changes");
        // N goes to the change not looked at, p1, round from p1 itself, and opens it.
        cx.simulate_keystrokes("j n");
        assert_eq!(selected(cx), Some(0));
        assert_eq!(looked(cx), 2);
        // ⇧A and ⌥A mark a type, and everything, looked at.
        cx.simulate_keystrokes("u j u");
        assert_eq!(looked(cx), 0);
        cx.simulate_keystrokes("shift-a");
        assert_eq!(looked(cx), 2);
        cx.simulate_keystrokes("u alt-a");
        assert_eq!(looked(cx), 2);
        cx.simulate_keystrokes("cmd-enter");
        view.read_with(cx, |view, _| {
            assert!(view.finishing.is_some(), "⌘↵ opens the summary");
        });
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |view, _| assert!(view.finishing.is_none()));
        cx.run_until_parked();
        assert!(
            !asked.lock().unwrap().iter().any(|r| r.contains("/mutate")
                || (r.contains("/branches/merge?") && !r.contains("\"dry_run\":true"))),
            "looking and deciding write nothing"
        );
    }

    /// The review offers one merge at a time (spec 054, Footer and Summary): the bar under the
    /// changes holds the footer, or the summary in its place, never both, and the keys follow
    /// it: ⌘↵ opens, Esc closes, ↵ confirms. Asked of [`ReviewView::finish_bar`], which the
    /// bar is drawn from, so it holds in every build profile.
    #[gpui::test]
    async fn the_review_offers_one_merge_at_a_time(cx: &mut gpui::TestAppContext) {
        let (view, cx, asked) = finishing_review(cx);
        let bar = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            let bar = view.update(cx, |view, cx| view.finish_bar(cx));
            let keys = cx.update(|window, cx| {
                (
                    window.is_action_available(&Finish, cx),
                    window.is_action_available(&ConfirmFinish, cx),
                )
            });
            (bar, keys)
        };
        let footer = Some(FinishBar::Footer { blocked: None });
        let summary = |confirm| Some(FinishBar::Summary(confirm));
        assert_eq!(
            bar(cx),
            (footer.clone(), (true, false)),
            "at rest, the footer"
        );
        cx.simulate_keystrokes("cmd-enter");
        assert_eq!(
            bar(cx),
            (summary(Confirm::Offered), (false, true)),
            "open, the summary alone"
        );
        cx.simulate_keystrokes("escape");
        assert_eq!(bar(cx), (footer, (true, false)), "closed, the footer again");
        cx.simulate_keystrokes("cmd-enter");
        cx.simulate_keystrokes("enter");
        assert!(merge_sent(&asked), "confirmed, the merge is sent");
        assert_eq!(
            bar(cx),
            (summary(Confirm::Sent), (false, false)),
            "run and done, the summary stays the one bar"
        );
    }

    /// The bar's controls swap in place: the summary's confirm lies where the footer's action
    /// was, and the footer's action or checkbox where Cancel was. A double click that opens or
    /// closes the summary acts once; its second press reaches no control of the bar it did not
    /// start on, in either direction. A single press then reaches what lies there, which shows
    /// the second press had a control under it.
    #[gpui::test]
    async fn a_double_click_acts_once_on_the_bar_it_started_on(cx: &mut gpui::TestAppContext) {
        let (view, cx, asked) = finishing_review(cx);
        // Both bars end at the window's bottom right, their buttons on one line there.
        let size = cx.update(|window, _| window.viewport_size());
        let y = size.height - px(space::LG) - px(6.);
        let right = gpui::point(size.width - px(space::EDGE) - px(4.), y);
        let click = |cx: &mut gpui::VisualTestContext, at: gpui::Point<Pixels>, count: usize| {
            cx.simulate_event(gpui::MouseDownEvent {
                position: at,
                modifiers: gpui::Modifiers::none(),
                button: gpui::MouseButton::Left,
                click_count: count,
                first_mouse: false,
            });
            cx.simulate_event(gpui::MouseUpEvent {
                position: at,
                modifiers: gpui::Modifiers::none(),
                button: gpui::MouseButton::Left,
                click_count: count,
            });
            cx.run_until_parked();
        };
        let state = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| {
                (
                    view.finishing.as_ref().map(|finishing| finishing.started),
                    view.delete_branch,
                )
            })
        };

        // Opening: the first press is on the footer's action, the second on the confirm.
        click(cx, right, 1);
        assert_eq!(
            state(cx),
            (Some(false), true),
            "the action opens the summary"
        );
        click(cx, right, 2);
        assert_eq!(
            state(cx),
            (Some(false), true),
            "the second press confirms nothing"
        );

        // Closing: Cancel's middle, where the summary laid it out; the footer's action lies
        // there once it closes.
        let cancel = view.read_with(cx, |view, _| view.drawn_controls.borrow()[1].center());
        click(cx, cancel, 1);
        assert_eq!(state(cx), (None, true), "Cancel lies there");
        cx.simulate_keystrokes("cmd-enter");
        assert_eq!(state(cx), (Some(false), true));
        click(cx, cancel, 1);
        assert_eq!(state(cx), (None, true), "Cancel closes the summary");
        click(cx, cancel, 2);
        assert_eq!(
            state(cx),
            (None, true),
            "the second press neither opens it again nor turns the deletion off"
        );
        click(cx, cancel, 1);
        assert_ne!(
            state(cx),
            (None, true),
            "a control of the footer lies there"
        );
        assert!(!merge_sent(&asked), "nothing written");

        // A single press on the confirm confirms.
        view.update(cx, |view, cx| {
            view.finishing = None;
            view.delete_branch = true;
            cx.notify();
        });
        cx.simulate_keystrokes("cmd-enter");
        click(cx, right, 1);
        assert_eq!(
            state(cx).0,
            Some(true),
            "the confirm lies at the action's end"
        );
        assert!(merge_sent(&asked));
    }

    /// The guard on the bar's swaps, alone: a later press of a sequence is taken only on the
    /// bar its first press was on.
    #[test]
    fn a_press_after_a_swap_is_taken_from_the_next_sequence_on() {
        let footer = Some(FinishBar::Footer { blocked: None });
        let summary = Some(FinishBar::Summary(Confirm::Offered));
        let mut guard = finish::BarGuard::default();
        guard.draw(&footer);
        assert!(guard.takes(1), "a first press is always taken");
        guard.draw(&footer);
        assert!(guard.takes(2), "the bar it began on");
        guard.draw(&summary);
        assert!(!guard.takes(2), "swapped since its first press");
        assert!(!guard.takes(3));
        assert!(guard.takes(1), "a new sequence");
        assert!(guard.takes(2));
    }

    /// Another writer deletes the branch while a summary is open and not confirmed: the
    /// confirm is shown disabled, saying why in the words that keep the footer from deciding,
    /// and ↵ is not registered.
    #[gpui::test]
    async fn a_summary_of_a_branch_deleted_since_cannot_be_confirmed(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx, asked) = finishing_review(cx);
        cx.simulate_keystrokes("cmd-enter");
        cx.run_until_parked();
        let session = view.read_with(cx, |view, _| view.session.clone());
        session.update(cx, |session, cx| {
            session.branches = graph_store::Loadable::Loaded(vec!["main".into()]);
            cx.emit(graph_store::SessionEvent::BranchesChanged);
        });
        cx.run_until_parked();
        let deleted = "feature was deleted".to_owned();
        view.update(cx, |view, cx| {
            assert_eq!(
                view.finish_bar(cx),
                Some(FinishBar::Summary(Confirm::Refused(deleted)))
            );
        });
        assert!(!cx.update(|window, cx| window.is_action_available(&ConfirmFinish, cx)));
        assert!(cx.update(|window, cx| window.is_action_available(&CancelFinish, cx)));
        // A ↵ that was on its way before the frame that withdrew it does nothing.
        view.update(cx, |view, cx| view.confirm_finish(cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(!view.finishing.as_ref().unwrap().started);
        });
        assert!(!merge_sent(&asked));
    }

    /// Spec 054, Corrections (2026-12-15): a summary not yet confirmed is the plan of the dry
    /// run it was made from. Every change conflicted when it opened, so it offered only Delete;
    /// the target then resolved the conflicts and the dry run read again merges cleanly. The
    /// summary closes and the footer offers the new plan, the merge. Before, the summary kept
    /// offering Delete. A confirmed summary runs the plan it said whatever is read since.
    #[gpui::test]
    async fn a_summary_closes_when_the_dry_run_moves_its_plan(cx: &mut gpui::TestAppContext) {
        use std::sync::atomic::{AtomicBool, Ordering};
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            cx.bind_keys([
                gpui::KeyBinding::new("cmd-enter", Finish, Some("Review")),
                gpui::KeyBinding::new("enter", ConfirmFinish, Some("Review && finishing")),
                gpui::KeyBinding::new("escape", CancelFinish, Some("Review && finishing")),
            ]);
        });
        let added = |id: &str| json!({ "kind": "node", "type": { "id": "Person", "name": "Person" }, "id": id, "op": "insert", "before": null, "after": { "properties": { "slug": id, "name": "x" } } });
        let block = |id: &str, parent: &str, change: Value| json!({ "cause": { "graph_commit_id": id, "parent_commit_id": parent, "authored_branch": "feature", "authored_at": 0, "actor_id": "act-dev" }, "changes": [change] });
        let feed = json!({ "blocks": [block("f1", "m1", added("p1")), block("f2", "f1", added("p2"))], "cursor": "c", "caught_up": true });
        let conflicted = std::sync::Arc::new(AtomicBool::new(true));
        let over = {
            let conflicted = conflicted.clone();
            move |path: &str, _: &str, sent: &str| {
                (path.ends_with("/branches/merge")
                    && sent.contains("\"dry_run\":true")
                    && conflicted.load(Ordering::SeqCst))
                .then(|| {
                    let conflict = |id: &str| json!({ "entity_kind": "node", "type_name": "Person", "kind": "divergent_update", "message": "changed on both", "entity_id": id });
                    (
                        409,
                        json!({ "error": "merge conflicts", "code": "conflict", "merge_conflicts": [conflict("p1"), conflict("p2")] }),
                    )
                })
            }
        };
        let (session, asked) = review_server_with(
            None,
            false,
            Some(feed),
            "f2",
            |_| (500, json!({})),
            over,
            cx,
        );
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session.clone(), "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| window.focus(&view.focus_handle, cx));
        cx.run_until_parked();
        let shown = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            let (bar, label, summary) = view.update(cx, |view, cx| {
                (
                    view.finish_bar(cx),
                    view.plan().map(|plan| plan.label("main")),
                    view.finishing
                        .as_ref()
                        .map(|finishing| finishing.plan.label("main")),
                )
            });
            let keys = cx.update(|window, cx| {
                (
                    window.is_action_available(&Finish, cx),
                    window.is_action_available(&ConfirmFinish, cx),
                )
            });
            (bar, label, summary, keys)
        };
        let footer = Some(FinishBar::Footer { blocked: None });
        assert_eq!(
            shown(cx),
            (
                footer.clone(),
                Some("Delete branch".into()),
                None,
                (true, false)
            ),
            "every change conflicts: nothing lands"
        );
        cx.simulate_keystrokes("cmd-enter");
        assert_eq!(
            shown(cx),
            (
                Some(FinishBar::Summary(Confirm::Offered)),
                Some("Delete branch".into()),
                Some("Delete branch".into()),
                (false, true)
            ),
            "the summary offers the deletion"
        );

        // main resolves the conflicts: it moves, and the dry run read again merges cleanly.
        conflicted.store(false, Ordering::SeqCst);
        session.update(cx, |_, cx| {
            cx.emit(graph_store::SessionEvent::HeadMoved {
                branch: "main".into(),
                head: "m3".into(),
            })
        });
        assert_eq!(
            shown(cx),
            (footer, Some("Merge 2 changes".into()), None, (true, false)),
            "the summary of the deletion closed, and the footer offers the merge"
        );
        assert!(!merge_sent(&asked), "nothing written");

        // Confirmed, a summary runs the plan it said: a dry run or a digest since leaves it.
        cx.simulate_keystrokes("cmd-enter");
        cx.simulate_keystrokes("enter");
        assert!(merge_sent(&asked));
        view.update(cx, |view, cx| {
            view.set_preview(Preview::Unread);
            view.refresh_digest();
            assert_eq!(view.finish_bar(cx), Some(FinishBar::Summary(Confirm::Sent)));
        });
    }

    /// Spec 054, Corrections (2026-12-15): no control of the summary moves between its frames.
    /// While its undo is made the confirm waits, and ↵ does nothing; once made, ↵ confirms. The
    /// confirm lays out its key in both, and both frames show the keys of the summary's own
    /// key context, so Cancel and the confirm keep their bounds from the summary's first frame
    /// on. Before, the waiting confirm left ↵ out and its first frame read the keys of the
    /// footer's context, so the confirm widened once the undo was made and Cancel moved left,
    /// part of its old place then an enabled Merge. Bounds come from the row's own layout, so
    /// this holds in every build profile.
    #[gpui::test]
    async fn the_summarys_controls_stay_put_while_its_undo_is_made(cx: &mut gpui::TestAppContext) {
        let (view, cx, asked) = finishing_review(cx);
        // A rejection, so the summary makes an undo off the main thread.
        view.update(cx, |view, cx| {
            let p1 = leaf_of_id(view, "p1", None);
            view.reject(&[p1], cx);
        });
        cx.run_until_parked();
        let controls = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| view.drawn_controls.borrow().clone())
        };
        // Opened, and drawn once before the undo is made.
        view.update(cx, |view, cx| view.finish(cx));
        let building = controls(cx);
        view.update(cx, |view, cx| {
            assert!(view.finishing.as_ref().expect("open").building);
            assert_eq!(
                view.finish_bar(cx),
                Some(FinishBar::Summary(Confirm::Refused(
                    "Making the undo…".into()
                )))
            );
        });
        cx.run_until_parked();
        let ready = controls(cx);
        view.update(cx, |view, cx| {
            assert_eq!(
                view.finish_bar(cx),
                Some(FinishBar::Summary(Confirm::Offered))
            );
        });
        assert_eq!(building.len(), 3, "why it waits, Cancel and the confirm");
        assert_eq!(building[1], ready[1], "Cancel keeps its place");
        assert_eq!(
            building[2], ready[2],
            "the confirm keeps its place and width"
        );
        assert!(!merge_sent(&asked));
    }

    /// The deletion is decided once, when the summary is made, and the merge sends what its
    /// summary said: a 403 elsewhere that drops what the credential may do, the deletion's
    /// refusal included, does not turn a "keep" into a deletion. A confirmed deletion the
    /// server then refuses is lost, and the summary says so.
    #[gpui::test]
    async fn a_merge_deletes_the_branch_only_as_its_summary_said(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let forbidden = json!({ "error": "forbidden", "code": "forbidden", "disposition": { "action": "refresh", "effects": "none" } });
        for may_delete in [false, true] {
            let mut actions = vec!["read", "change", "branch_merge"];
            if may_delete {
                actions.push("branch_delete");
            }
            let access = json!({ "graph_id": "knowledge", "actor_id": "act-dev", "graph_wide": ["read"], "actions": actions });
            let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let over = {
                let (dropped, forbidden) = (dropped.clone(), forbidden.clone());
                move |path: &str, query: &str, sent: &str| {
                    if path.ends_with("/access") && query.contains("branch=other") {
                        // A 403 on another branch: what the credential may do is dropped, and
                        // read again, which fails, so it stays unknown.
                        dropped.store(true, std::sync::atomic::Ordering::SeqCst);
                        return Some((403, forbidden.clone()));
                    }
                    if path.ends_with("/access")
                        && dropped.load(std::sync::atomic::Ordering::SeqCst)
                    {
                        return Some((
                            500,
                            json!({ "error": "busy", "code": "internal", "disposition": { "action": "retry", "effects": "none" } }),
                        ));
                    }
                    // The server deletes nothing this time.
                    (path.ends_with("/branches/merge") && sent.contains("\"delete_branch\":true")).then(|| {
                        let merge = json!({ "graph_commit_id": "m3", "graph_manifest_version": 4, "kind": "published", "created_at": 0, "parent_commit_id": "m2", "merged_parent_commit_id": "f2" });
                        (200, json!({ "source": "feature", "target": "main", "outcome": "merged", "commit": merge, "branch_deleted": false, "branch_delete_error_details": { "error": "the policy keeps it" } }))
                    })
                }
            };
            let (session, asked) = review_server_with(
                Some(access),
                false,
                None,
                "f2",
                |_| (500, json!({})),
                over,
                cx,
            );
            let (view, cx) = cx.add_window_view(|window, cx| {
                ReviewView::new(session.clone(), "feature".into(), "main".into(), window, cx)
            });
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                assert_eq!(view.delete_after_merge(cx), may_delete);
                view.finish(cx);
                let step = &view.finishing.as_ref().expect("the summary is open").steps[0];
                assert!(
                    matches!(step.kind, finish::StepKind::Merge { delete } if delete == may_delete)
                );
                let then = if may_delete {
                    ", then delete feature."
                } else {
                    ", and keep feature."
                };
                assert!(step.words.ends_with(then), "{}", step.words);
            });
            session.update(cx, |session, cx| {
                session.read_access(graph_store::AccessScope::branch("other"), cx)
            });
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                assert!(view.delete_after_merge(cx), "the refusal was dropped");
                view.confirm_finish(cx);
            });
            cx.run_until_parked();
            let merges: Vec<String> = asked
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.contains("/branches/merge?") && !r.contains("\"dry_run\":true"))
                .cloned()
                .collect();
            assert_eq!(merges.len(), 1, "{merges:?}");
            assert_eq!(
                merges[0].contains("\"delete_branch\":true"),
                may_delete,
                "{merges:?}"
            );
            view.read_with(cx, |view, _| {
                let step = &view.finishing.as_ref().unwrap().steps[0];
                let finish::StepState::Done(words) = &step.state else {
                    panic!("{:?}", step.state);
                };
                assert_eq!(
                    words.contains("feature was not deleted: the policy keeps it."),
                    may_delete,
                    "{words}"
                );
                assert!(!view.branch_deleted);
            });
        }
    }

    /// A review of `feature` with two people added, read whole, focused, with the summary's
    /// keys bound; and the requests its server was asked since it was read.
    fn finishing_review(
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<ReviewView>,
        &mut gpui::VisualTestContext,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            cx.bind_keys([
                gpui::KeyBinding::new("cmd-enter", Finish, Some("Review")),
                gpui::KeyBinding::new("enter", ConfirmFinish, Some("Review && finishing")),
                gpui::KeyBinding::new("escape", CancelFinish, Some("Review && finishing")),
            ]);
        });
        let (session, asked) = reviewed_server_writing(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| window.focus(&view.focus_handle, cx));
        cx.run_until_parked();
        asked.lock().unwrap().clear();
        (view, cx, asked)
    }

    /// Whether a write was sent: an undo, or a merge that is not a dry run.
    fn merge_sent(asked: &std::sync::Arc<std::sync::Mutex<Vec<String>>>) -> bool {
        asked.lock().unwrap().iter().any(|r| {
            r.contains("/mutate")
                || (r.contains("/branches/merge?") && !r.contains("\"dry_run\":true"))
        })
    }

    /// The inspector shows the node whose card holds the selected change (spec 020), read where
    /// the review reads it and held there, so it is read-only as the review is: at the reviewed
    /// head, or, for a node the branch removes, at the fork, where it last was. The workspace
    /// is told when the selection is another node's, and not when it stays on the same one.
    /// Before, the inspector read "Nothing selected" beside a selected change.
    #[gpui::test]
    async fn the_inspector_shows_the_selected_changes_node_where_the_review_reads_it(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::{cell::Cell, rc::Rc};
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        // feature adds p1 at f1 and removes p2 at f2, forked from main at m1.
        let person = |id: &str, op: &str, before: Value, after: Value| json!({ "kind": "node", "type": { "id": "Person", "name": "Person" }, "id": id, "op": op, "before": before, "after": after });
        let block = |id: &str, parent: &str, change: Value| json!({ "cause": { "graph_commit_id": id, "parent_commit_id": parent, "authored_branch": "feature", "authored_at": 0, "actor_id": "act-dev" }, "changes": [change] });
        let image = |id: &str| json!({ "properties": { "slug": id } });
        let added = person("p1", "insert", Value::Null, image("p1"));
        let removed = person("p2", "delete", image("p2"), Value::Null);
        let feed = json!({ "blocks": [block("f1", "m1", added), block("f2", "f1", removed)], "cursor": "c", "caught_up": true });
        let (session, _asked) = review_server(false, Some(feed), "f2", |_| (200, json!({})), cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        let told = Rc::new(Cell::new(0));
        let _subscription = cx.update(|_, cx| {
            let told = told.clone();
            cx.subscribe(&view, move |_, event: &ItemEvent, _| {
                if matches!(event, ItemEvent::Selected) {
                    told.set(told.get() + 1);
                }
            })
        });
        let select = |id: &str, cx: &mut gpui::VisualTestContext| {
            view.update(cx, |view, cx| {
                let data = view.data.as_ref().unwrap();
                let change = data
                    .folded
                    .changes
                    .iter()
                    .position(|change| change.id == id)
                    .unwrap_or_else(|| panic!("the review holds {id}"));
                view.select(change, cx);
            });
            cx.run_until_parked();
        };
        let inspected = |cx: &mut gpui::VisualTestContext| {
            view.update(cx, |view, cx| match Item::inspected(view, cx) {
                Some(Inspected::Node(node)) => Some(node),
                _ => None,
            })
        };
        let node = |id: &str, commit: &str| InspectedNode {
            type_name: "Person".into(),
            id: id.into(),
            at_commit: Some(commit.into()),
            snapshot: None,
        };

        select("p1", cx);
        assert_eq!(
            inspected(cx),
            Some(node("p1", "f2")),
            "at the reviewed head"
        );
        let before = told.get();
        select("p2", cx);
        assert_eq!(
            inspected(cx),
            Some(node("p2", "m1")),
            "a removed node is read at the fork, where it last was"
        );
        assert_eq!(told.get(), before + 1, "told of the other node, once");
        select("p2", cx);
        assert_eq!(told.get(), before + 1, "the same node again says nothing");
    }

    /// A change selected from elsewhere (a conflict's "Show change", a relationship line, N)
    /// whose type is folded shows: its type opens. An entity that stays hidden is selected but
    /// not acted on: the keys that decide or edit wait for it to show.
    #[gpui::test]
    async fn a_change_selected_in_a_folded_type_shows(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, _asked) = reviewed_server_writing(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            let group = view.visible_groups()[0];
            let (change, run) = {
                let found = &view.data.as_ref().unwrap().groups.groups[group];
                let run = (found.is_edge, found.type_name.clone());
                (found.primary().unwrap(), run)
            };
            view.toggle_type(run.clone(), cx);
            assert!(view.row_of_group(group).is_none(), "folded away");
            view.select(change, cx);
            assert!(view.row_of_group(group).is_some(), "its type opened");
            assert!(view.cards_shown());

            view.toggle_type(run.clone(), cx);
            view.selected = Some(change);
            assert!(!view.cards_shown(), "a hidden card is not acted on");

            // Its run folded and a search hiding it, the change asked for stays selected rather
            // than the first card shown taking its place, and the keys act on nothing.
            view.searched.matched = Some(vec![false; view.change_count()]);
            view.lay_out();
            view.select(change, cx);
            assert_eq!(view.selected, Some(change));
            assert!(!view.cards_shown());
            view.searched = Searched::default();
            view.lay_out();

            // The model's summary is of the review it read: another scope, or another token,
            // lets it go, though the head is the same.
            view.ai_summary = SummaryState::Failed("of the scope before".into());
            view.set_scope(Some("c1".into()), cx);
            assert!(matches!(view.ai_summary, SummaryState::None));
            view.ai_summary = SummaryState::Failed("of the token before".into());
            view.credential_changed(cx);
            assert!(matches!(view.ai_summary, SummaryState::None));
        });
    }

    /// An undo write that does not land whole stops the run (spec 054): refused because the
    /// branch moved, or affecting fewer entities than it names. Nothing after it is sent, the
    /// merge least of all, and the draft stays for the person to finish again after a Refresh.
    #[gpui::test]
    async fn an_undo_that_does_not_land_stops_the_merge(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        for (status, affected, says) in [(412, 1, "moved"), (200, 0, "Not everything")] {
            let (session, asked) = undo_server_answering(status, affected, cx);
            let (view, cx) = cx.add_window_view(|window, cx| {
                ReviewView::new(session, "feature".into(), "main".into(), window, cx)
            });
            cx.run_until_parked();
            asked.lock().unwrap().clear();
            view.update(cx, |view, cx| {
                let rejected = [leaf_of_id(view, "p1", None)];
                view.reject(&rejected, cx);
                let rest = view
                    .data
                    .as_ref()
                    .unwrap()
                    .leaves
                    .all()
                    .into_iter()
                    .filter(|leaf| !rejected.contains(leaf))
                    .collect::<Vec<_>>();
                view.look(&rest, true, cx);
                view.finish(cx);
                // Not while the undo is being made.
                view.confirm_finish(cx);
                assert!(!view.finishing.as_ref().unwrap().started);
            });
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                view.confirm_finish(cx);
                // A second confirm, as a key held down, sends nothing more.
                view.confirm_finish(cx);
            });
            cx.run_until_parked();
            let asked = asked.lock().unwrap().clone();
            assert_eq!(
                asked.iter().filter(|r| r.contains("/mutate")).count(),
                1,
                "{asked:?}"
            );
            assert!(
                !asked
                    .iter()
                    .any(|r| r.contains("/branches/merge?") && !r.contains(DRY_RUN)),
                "no merge after an undo that did not land: {asked:?}"
            );
            view.read_with(cx, |view, _| {
                let finishing = view.finishing.as_ref().unwrap();
                assert!(
                    matches!(&finishing.steps[0].state, finish::StepState::Failed(why) if why.contains(says)),
                    "{:?}",
                    finishing.steps[0].state
                );
                assert_eq!(finishing.steps[1].state, finish::StepState::Waiting);
                assert!(matches!(view.merge, MergeState::Idle));
                assert_eq!(
                    view.plan().unwrap().description("main"),
                    "Merge 2 changes into main and undo 1 rejected",
                    "the draft stays"
                );
                assert_eq!(view.fixes_running, 0);
            });
            // Review of #205, P1: an undo that committed (here, short) moved the branch past
            // the changes as read. The draft stays for after a Refresh, but nothing is decided
            // or finished on the old fold: taking p1's rejection back now would merge a branch
            // without it.
            view.update(cx, |view, cx| {
                view.cancel_finish(cx);
                let p1 = leaf_of_id(view, "p1", None);
                view.reject(&[p1], cx);
                let moved = status == 200;
                assert_eq!(
                    view.draft
                        .is_rejected(&view.data.as_ref().unwrap().leaves, p1),
                    moved
                );
                let blocked = view.finish_blocked(cx);
                if moved {
                    assert!(
                        blocked
                            .as_deref()
                            .is_some_and(|why| why.starts_with("Your writes moved")),
                        "{blocked:?}"
                    );
                    view.finish(cx);
                    assert!(view.finishing.is_none());
                }
            });
        }
    }

    /// Review of #205, P1: a summary is one review's plan. Read again at another head (another
    /// writer's commit) before it is confirmed, it closes, and nothing it said is sent; a new
    /// credential, which leaves no head known, closes it too and opens none.
    #[gpui::test]
    async fn a_summary_closes_when_its_review_is_read_again(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, asked) = undo_server(cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            let p1 = leaf_of_id(view, "p1", None);
            view.reject(&[p1], cx);
            view.finish(cx);
        });
        cx.run_until_parked();
        asked.lock().unwrap().clear();
        view.update(cx, |view, cx| {
            assert!(view.finishing.is_some());
            // The review read again lands.
            let mut data = view.data.take().unwrap();
            data.folded = Arc::new((*data.folded).clone());
            view.finish_load(Ok(data), Searched::default(), cx);
            assert!(
                view.finishing.is_none(),
                "the plan was of the review before"
            );
            view.confirm_finish(cx);
        });
        // Its dry run read again first.
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            // Opened again, it is of this review, bound to the head it was read at.
            view.finish(cx);
            assert_eq!(view.finishing.as_ref().map(|f| f.head.as_str()), Some("f3"));
            // Another writer's head seen: it closes, and none opens until a Refresh.
            view.mark_newer(cx);
            assert!(view.finishing.is_none());
            view.finish(cx);
            assert!(view.finishing.is_none());
            view.newer = false;
            view.finish(cx);
            assert!(view.finishing.is_some());
            view.credential_changed(cx);
            assert!(view.finishing.is_none());
            assert!(view.finish_blocked(cx).is_some());
        });
        cx.run_until_parked();
        assert!(
            !asked.lock().unwrap().iter().any(|r| r.contains("/mutate")),
            "nothing of the closed plan was sent"
        );
    }

    /// Review of #205, P1: everything rejected deletes the branch only once its head, read
    /// again, is the one reviewed: another writer's commit since is not deleted with it.
    #[gpui::test]
    async fn a_branch_is_deleted_only_at_the_head_reviewed(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        for (moved, deleted) in [(true, false), (false, true)] {
            // Another writer commits f9 once the summary is open.
            let now_moved = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let seen = now_moved.clone();
            let gone = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let base = move |path: &str, _: &str, _: &str| {
                let head = if seen.load(std::sync::atomic::Ordering::SeqCst) {
                    "f9"
                } else {
                    "f2"
                };
                if path.ends_with("/branches/feature") {
                    gone.store(true, std::sync::atomic::Ordering::SeqCst);
                    return Some((
                        200,
                        json!({ "uri": "memory://knowledge", "name": "feature" }),
                    ));
                }
                if path.ends_with("/branches") && gone.load(std::sync::atomic::Ordering::SeqCst) {
                    return Some((200, json!({ "branches": ["main"] })));
                }
                path.ends_with("/branches/merge-base").then(|| {
                    let commit = json!({ "graph_commit_id": "m1", "graph_manifest_version": 1, "kind": "published", "created_at": 0, "parent_commit_id": null });
                    (200, json!({ "merge_base": commit, "source": "feature", "source_commit_id": head, "target": "main", "target_commit_id": "m2" }))
                })
            };
            let (session, asked) =
                review_server_with(None, false, None, "f2", |_| (500, json!({})), base, cx);
            let (view, cx) = cx.add_window_view(|window, cx| {
                ReviewView::new(session, "feature".into(), "main".into(), window, cx)
            });
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                let all = view.data.as_ref().unwrap().leaves.all();
                view.reject(&all, cx);
                assert!(matches!(
                    view.plan(),
                    Some(crate::decisions::Finish::Delete(_))
                ));
                view.finish(cx);
                assert!(view.finishing.is_some(), "{:?}", view.finish_blocked(cx));
                now_moved.store(moved, std::sync::atomic::Ordering::SeqCst);
                view.confirm_finish(cx);
            });
            cx.run_until_parked();
            let deletes = asked
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.contains("/branches/feature"))
                .count();
            assert_eq!(deletes, usize::from(deleted), "{:?}", asked.lock().unwrap());
            view.read_with(cx, |view, _| {
                let step = &view.finishing.as_ref().unwrap().steps[0];
                if moved {
                    assert!(
                        matches!(&step.state, finish::StepState::Failed(why) if why.contains("moved to") && why.contains("nothing was deleted")),
                        "{:?}",
                        step.state
                    );
                } else {
                    assert!(matches!(step.state, finish::StepState::Done(_)), "{:?}", step.state);
                }
            });
        }
    }

    /// An edit that cannot be sent says why, for the form to show, rather than closing with
    /// nothing written: during a merge, or once the review no longer shows the change.
    #[gpui::test]
    async fn an_edit_not_sent_says_why(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, _) = reviewed_server_writing(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            let key = view.data.as_ref().unwrap().folded.changes[0].key();
            let edit = || vec![("name".to_owned(), json!("x"), json!("y"))];
            view.merge = MergeState::Merging;
            assert_eq!(view.save_edit(&key, edit(), cx), Err(MERGE_RUNNING.into()));
            view.merge = MergeState::Idle;
            assert!(view.save_edit("Person/gone", edit(), cx).is_err());
            assert_eq!(view.fixes_running, 0);
        });
    }

    /// A Refresh that lands while the undo is out keeps the summary running: the undo is sent
    /// once, and the merge follows it.
    #[gpui::test]
    async fn a_refresh_while_the_undo_is_out_does_not_send_it_again(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, asked) = undo_server(cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        asked.lock().unwrap().clear();
        view.update(cx, |view, cx| {
            let rejected = [leaf_of_id(view, "p1", None)];
            view.reject(&rejected, cx);
            let all = view.data.as_ref().unwrap().leaves.all();
            view.look(&all, true, cx);
            view.finish(cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.confirm_finish(cx);
            assert_eq!(view.fixes_running, 1);
            // The review read again lands before the undo is back.
            let data = view.data.take().unwrap();
            view.finish_load(Ok(data), Searched::default(), cx);
            assert!(view.finish_running());
            view.confirm_finish(cx);
            assert_eq!(view.fixes_running, 1, "not sent again");
        });
        cx.run_until_parked();
        let writes = asked
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.contains("/mutate"))
            .count();
        assert_eq!(writes, 1);
        view.read_with(cx, |view, _| {
            assert!(matches!(view.merge, MergeState::Merged { .. }));
        });
    }

    /// A merge that took a commit of the branch made after Studio's check says so: what landed
    /// is more than was reviewed. A fast-forward publishes a new commit of the target whose
    /// merged parent is the head it took, as a merge commit does: one of the reviewed head is
    /// not said to take more.
    #[gpui::test]
    async fn a_merge_of_a_head_newer_than_the_review_says_so(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        for (outcome, took, beyond) in [
            ("merged", "f2", false),
            ("merged", "f3", true),
            ("fast_forward", "f2", false),
            ("fast_forward", "f3", true),
        ] {
            // The merge's answer: a new commit of main, m3, whose merged parent is `took`.
            let merge = move |path: &str, _: &str, sent: &str| {
                (path.ends_with("/branches/merge") && !sent.contains(DRY_RUN)).then(|| {
                    let commit = json!({ "graph_commit_id": "m3", "graph_manifest_version": 4, "kind": "published", "created_at": 0, "parent_commit_id": "m2", "merged_parent_commit_id": took });
                    (
                        200,
                        json!({ "source": "feature", "target": "main", "outcome": outcome, "commit": commit }),
                    )
                })
            };
            let (session, _) =
                review_server_with(None, false, None, took, |_| (500, json!({})), merge, cx);
            let (view, cx) = cx.add_window_view(|window, cx| {
                ReviewView::new(session, "feature".into(), "main".into(), window, cx)
            });
            cx.run_until_parked();
            view.update(cx, |view, cx| view.merge(cx));
            cx.run_until_parked();
            view.read_with(cx, |view, _| match &view.merge {
                MergeState::Merged { beyond_review, .. } => {
                    assert_eq!(*beyond_review, beyond, "{outcome} of {took}")
                }
                _ => panic!("not merged"),
            });
        }
    }

    /// A refused merge says what refused it and what to do next: a denial in the credential's
    /// words, a busy server or a graph not ready to be merged into again later, and anything
    /// else in the server's words. Nothing was merged.
    #[gpui::test]
    async fn a_refused_merge_says_what_refused_it(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        for (status, error, said) in [
            (
                403,
                "policy denied action 'branch_merge' on branch 'feature' for actor 'act-dev'",
                "Your credential may not merge feature into main. Nothing was merged.",
            ),
            (
                429,
                "too many writes in flight for actor 'act-dev'",
                "The server is busy: too many writes in flight for actor 'act-dev'. Nothing was \
                 merged; merge again in a moment.",
            ),
            (
                503,
                "graph knowledge is loading",
                "The graph is not available: graph knowledge is loading. Nothing was merged; \
                 merge again once it is.",
            ),
            (
                400,
                "feature is not a branch.",
                "The merge was refused: feature is not a branch. Nothing was merged.",
            ),
        ] {
            let refuse = move |path: &str, _: &str, sent: &str| {
                (path.ends_with("/branches/merge") && !sent.contains(DRY_RUN)).then(|| {
                    let action = if status == 429 || status == 503 {
                        "retry"
                    } else {
                        "fix"
                    };
                    let disposition = json!({ "action": action, "effects": "none" });
                    (
                        status,
                        json!({ "error": error, "disposition": disposition }),
                    )
                })
            };
            let (session, _) =
                review_server_with(None, false, None, "f2", |_| (500, json!({})), refuse, cx);
            let (view, cx) = cx.add_window_view(|window, cx| {
                ReviewView::new(session, "feature".into(), "main".into(), window, cx)
            });
            cx.run_until_parked();
            view.update(cx, |view, cx| view.merge(cx));
            cx.run_until_parked();
            view.read_with(cx, |view, _| match &view.merge {
                MergeState::Refused(words) => assert_eq!(words, said, "{status}"),
                other => panic!("{status}: {other:?}"),
            });
        }
    }

    /// What a lost merge was sent for: `head`, over a target head not known.
    fn sent(head: &str) -> MergeSent {
        MergeSent {
            source_head: Some(head.into()),
            target_head: None,
        }
    }

    /// A merge request's body when it is a dry run.
    const DRY_RUN: &str = "\"dry_run\":true";

    /// A merge whose response was lost keeps Merge, and every fix, off while main's history is
    /// read for it, and while what was read does not settle it: a second merge would cancel that
    /// read and be sent, and a fix could land on either side of it, while the first may still
    /// land. A Refresh reads the history again, never the merge. A review of the same branches
    /// opened again starts from the lost merge and reads for it too, so closing the tab does not
    /// offer Merge again. History read to its end without the merge lets Merge and the fixes run
    /// again, saying the first may still land; a Refresh after that forgets it.
    #[gpui::test]
    async fn a_lost_merge_keeps_merge_off_until_history_settles_it(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let readable = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let main_readable = readable.clone();
        // The merge's answer is lost at a gateway; main's history cannot be read at first.
        let lost = move |path: &str, query: &str, sent: &str| {
            if path.ends_with("/branches/merge") && !sent.contains(DRY_RUN) {
                Some((504, json!({})))
            } else if path.ends_with("/commits")
                && query.contains("branch=main")
                && !main_readable.load(std::sync::atomic::Ordering::SeqCst)
            {
                Some((500, json!({ "error": "down" })))
            } else {
                None
            }
        };
        let (session, asked) =
            review_server_with(None, false, None, "f2", |_| (500, json!({})), lost, cx);
        let open = |cx: &mut gpui::TestAppContext| {
            let session = session.clone();
            let (view, cx) = cx.add_window_view(|window, cx| {
                ReviewView::new(session, "feature".into(), "main".into(), window, cx)
            });
            cx.run_until_parked();
            (view, cx.clone())
        };
        let (view, mut window) = open(cx);
        let cx = &mut window;
        let count = |route: &dyn Fn(&String) -> bool| {
            asked.lock().unwrap().iter().filter(|r| route(r)).count()
        };
        let merges = || count(&|r| r.contains("/branches/merge?") && !r.contains(DRY_RUN));
        let main_reads = || count(&|r| r.contains("/commits?branch=main"));
        let writes = || count(&|r| r.contains("/mutate"));

        // While main's history is read for it, the merge is out.
        view.update(cx, |view, cx| {
            view.merge = MergeState::Unknown {
                reason: "the server answered 504".into(),
                landed: Check::Reading,
                sent: MergeSent::default(),
            };
            assert!(view.merging());
            assert!(!view.mergeable(cx));
            view.merge(cx);
            assert!(matches!(
                view.merge,
                MergeState::Unknown {
                    landed: Check::Reading,
                    ..
                }
            ));
            // A Refresh meanwhile leaves the read out, and Merge off.
            view.reload(cx);
            assert!(!view.mergeable(cx));
            view.merge = MergeState::Idle;
        });
        cx.run_until_parked();

        view.update(cx, |view, cx| view.merge(cx));
        cx.run_until_parked();
        assert_eq!(merges(), 1);
        view.update(cx, |view, cx| {
            assert!(
                matches!(
                    &view.merge,
                    MergeState::Unknown {
                        landed: Check::Unread,
                        sent,
                        ..
                    } if sent.source_head.as_deref() == Some("f2")
                        && sent.target_head.as_deref() == Some("m2")
                ),
                "{:?}",
                view.merge
            );
            assert!(!view.mergeable(cx));
            assert_eq!(
                view.merge_blocked(cx).as_deref(),
                Some("The merge sent before may have landed: Refresh to read main's history again")
            );
            view.merge(cx);
            // Nor a fix: it could land on either side of the merge.
            assert_eq!(try_edit(view, cx), Err(MERGE_RUNNING.into()));
            assert_eq!(view.fixes_running, 0);
        });
        cx.run_until_parked();
        assert_eq!(merges(), 1, "not sent again");
        assert_eq!(writes(), 0);

        // The review opened again, as after its tab was closed: it starts from the lost merge,
        // reads main's history for it, and offers neither Merge nor a fix.
        let before = main_reads();
        let (again, mut again_window) = open(cx);
        let again_cx = &mut again_window;
        again.update(again_cx, |again, cx| {
            assert!(
                matches!(again.merge, MergeState::Unknown { .. }),
                "{:?}",
                again.merge
            );
            assert!(!again.mergeable(cx));
            again.merge(cx);
            assert!(try_edit(again, cx).is_err());
            assert_eq!(again.fixes_running, 0);
        });
        again_cx.run_until_parked();
        assert!(main_reads() > before, "read for the merge again");
        assert_eq!(merges(), 1, "not sent again");
        assert_eq!(writes(), 0);

        // Readable now, and without the merge: a Refresh reads it, and Merge runs again.
        readable.store(true, std::sync::atomic::Ordering::SeqCst);
        let before = main_reads();
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        assert!(main_reads() > before, "main's history read again");
        assert_eq!(merges(), 1, "not sent again");
        view.read_with(cx, |view, cx| {
            assert!(
                matches!(
                    view.merge,
                    MergeState::Unknown {
                        landed: Check::NotShown,
                        ..
                    }
                ),
                "{:?}",
                view.merge
            );
            assert!(view.mergeable(cx));
            assert!(!view.merge_may_land(cx), "fixes are offered again");
        });
        assert_eq!(
            unknown_merge_words("the server answered 504", Check::NotShown, "main"),
            "The merge response was lost (the server answered 504) and main's history does not \
             show it yet, but the merge may still land. Studio did not retry; open History to \
             check before merging again."
        );
        // Read again after that, the review forgets it, and so does one opened since.
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(matches!(view.merge, MergeState::Idle))
        });
        let (third, third_window) = open(cx);
        third.read_with(&third_window, |third, cx| {
            assert!(matches!(third.merge, MergeState::Idle));
            assert!(third.mergeable(cx));
        });
    }

    /// A merge that lands publishes a commit of main above the head main had when Studio checked
    /// the branch before sending it, so a lost merge is looked for only down to that head: on a
    /// main of more than 10,000 commits, one that never landed reads one page and is not shown,
    /// rather than 20 pages and "not reached", which would keep Merge off for good.
    #[gpui::test]
    async fn a_lost_merge_is_looked_for_only_above_the_head_it_was_sent_over(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let main = chain_of("m", FORK_BOUND + 501, None);
        let base = json!({ "merge_base": listed("m1", None, None), "source": "feature", "source_commit_id": "f2", "target": "main", "target_commit_id": "m10500" });
        let lost = move |path: &str, query: &str, sent: &str| {
            if path.ends_with("/branches/merge") && !sent.contains(DRY_RUN) {
                Some((504, json!({})))
            } else if path.ends_with("/branches/merge-base") {
                Some((200, base.clone()))
            } else if path.ends_with("/commits") && query.contains("branch=main") {
                Some((200, page_of(&main, query)))
            } else {
                None
            }
        };
        let (session, asked) =
            review_server_with(None, false, None, "f2", |_| (500, json!({})), lost, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| view.merge(cx));
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(
                matches!(
                    view.merge,
                    MergeState::Unknown {
                        landed: Check::NotShown,
                        ..
                    }
                ),
                "{:?}",
                view.merge
            );
            assert!(view.mergeable(cx));
        });
        assert_eq!(listings(&asked, "main"), 1);
    }

    /// A server whose answer to the first merge of feature into main is lost at a gateway, and
    /// whose main history cannot be read until `readable` is set. Later merges are answered.
    fn lost_merge_server(
        readable: std::sync::Arc<std::sync::atomic::AtomicBool>,
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        let answered = std::sync::atomic::AtomicBool::new(false);
        let lost = move |path: &str, query: &str, sent: &str| {
            use std::sync::atomic::Ordering::SeqCst;
            if path.ends_with("/branches/merge") && !sent.contains(DRY_RUN) {
                (!answered.swap(true, SeqCst)).then(|| (504, json!({})))
            } else if path.ends_with("/commits")
                && query.contains("branch=main")
                && !readable.load(SeqCst)
            {
                Some((500, json!({ "error": "down" })))
            } else {
                None
            }
        };
        review_server_with(None, false, None, "f2", |_| (500, json!({})), lost, cx)
    }

    /// The session's outcome log is the one record of a lost merge: the review that sent it
    /// closed, a review of the same branches opened afterwards starts from the log's entry
    /// alone, which names the merge's source and target, the heads it was sent over and its
    /// unknown outcome, reads main's history for those heads, and offers neither Merge nor a fix.
    #[gpui::test]
    async fn a_review_opened_after_the_one_that_merged_closed_starts_from_the_log(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let readable = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (session, asked) = lost_merge_server(readable, cx);
        let count = |route: &dyn Fn(&String) -> bool| {
            asked.lock().unwrap().iter().filter(|r| route(r)).count()
        };
        let merges = || count(&|r| r.contains("/branches/merge?") && !r.contains(DRY_RUN));
        let main_reads = || count(&|r| r.contains("/commits?branch=main"));
        let writes = || count(&|r| r.contains("/mutate"));

        let first = {
            let session = session.clone();
            let (view, window) = cx.add_window_view(|window, cx| {
                ReviewView::new(session, "feature".into(), "main".into(), window, cx)
            });
            window.run_until_parked();
            view.update(window, |view, cx| view.merge(cx));
            window.run_until_parked();
            view.read_with(window, |view, _| {
                assert!(
                    matches!(
                        view.merge,
                        MergeState::Unknown {
                            landed: Check::Unread,
                            ..
                        }
                    ),
                    "{:?}",
                    view.merge
                );
            });
            // Its tab closed: the window goes, and the review with it.
            let first = view.downgrade();
            drop(view);
            window.update(|window, _| window.remove_window());
            window.run_until_parked();
            first
        };
        assert!(first.upgrade().is_none(), "the first review is gone");
        assert_eq!(merges(), 1);

        let sent = MergeSent {
            source_head: Some("f2".into()),
            target_head: Some("m2".into()),
        };
        session.read_with(cx, |session, _| {
            let entry = session.newest_merge("feature", "main").unwrap();
            assert_eq!(entry.branch, "main");
            assert!(
                matches!(&entry.outcome, OutcomeKind::Unknown { reason } if reason.contains("504")),
                "{:?}",
                entry.outcome
            );
            assert_eq!(
                entry.merge,
                Some(graph_store::MergeEntry {
                    source: "feature".into(),
                    sent: sent.clone(),
                    settled: None,
                })
            );
        });

        let before = main_reads();
        let (again, again_cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        again_cx.run_until_parked();
        again.update(again_cx, |again, cx| {
            assert!(
                matches!(
                    &again.merge,
                    MergeState::Unknown {
                        landed: Check::Unread,
                        sent: held,
                        ..
                    } if *held == sent
                ),
                "{:?}",
                again.merge
            );
            assert!(!again.mergeable(cx));
            again.merge(cx);
            assert_eq!(try_edit(again, cx), Err(MERGE_RUNNING.into()));
            assert_eq!(again.fixes_running, 0);
        });
        again_cx.run_until_parked();
        assert!(main_reads() > before, "main's history read for the merge");
        assert_eq!(merges(), 1, "not sent again");
        assert_eq!(writes(), 0);
    }

    /// What one review's read of main's history shows of a lost merge is recorded in the
    /// session's log, and every other review of the same branches takes it from there: one open
    /// since before the merge, held only by the log, and one opened after it, whose own read could
    /// not tell. Once the first review's read shows main without the merge, both offer Merge and
    /// the fixes again without a Refresh of their own, and the second's merge is sent.
    #[gpui::test]
    async fn settling_a_lost_merge_in_one_review_lets_another_merge(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let readable = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (session, asked) = lost_merge_server(readable.clone(), cx);
        let merges = || {
            asked
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.contains("/branches/merge?") && !r.contains(DRY_RUN))
                .count()
        };
        let open = |cx: &mut gpui::TestAppContext| {
            let session = session.clone();
            let (view, cx) = cx.add_window_view(|window, cx| {
                ReviewView::new(session, "feature".into(), "main".into(), window, cx)
            });
            cx.run_until_parked();
            (view, cx.clone())
        };
        let (earlier, mut earlier_window) = open(cx);
        let (sender, mut sender_window) = open(cx);
        sender.update(&mut sender_window, |sender, cx| sender.merge(cx));
        sender_window.run_until_parked();
        assert_eq!(merges(), 1);

        // Open since before the merge, the review holds nothing of it: the log keeps Merge off.
        earlier.update(&mut earlier_window, |earlier, cx| {
            assert!(
                matches!(earlier.merge, MergeState::Idle),
                "{:?}",
                earlier.merge
            );
            assert_eq!(
                earlier.merge_blocked(cx).as_deref(),
                Some(
                    "A merge of feature into main sent before may have landed: Refresh to read \
                     main's history again"
                )
            );
            assert_eq!(try_edit(earlier, cx), Err(MERGE_RUNNING.into()));
        });
        let (later, mut later_window) = open(cx);
        later.read_with(&later_window, |later, cx| {
            assert!(
                matches!(
                    later.merge,
                    MergeState::Unknown {
                        landed: Check::Unread,
                        ..
                    }
                ),
                "{:?}",
                later.merge
            );
            assert!(!later.mergeable(cx));
        });

        // The sender's Refresh reads main to the head it was before the merge, without it.
        readable.store(true, std::sync::atomic::Ordering::SeqCst);
        sender.update(&mut sender_window, |sender, cx| sender.reload(cx));
        sender_window.run_until_parked();
        session.read_with(cx, |session, _| {
            let entry = session.newest_merge("feature", "main").unwrap();
            assert_eq!(
                entry.merge.as_ref().unwrap().settled,
                Some(MergeSettled::NotShown)
            );
        });
        earlier.read_with(&earlier_window, |earlier, cx| {
            assert!(earlier.mergeable(cx));
            assert_eq!(earlier.cards[0].fix, FixState::Idle, "offered again");
        });
        later.read_with(&later_window, |later, cx| {
            assert!(
                matches!(
                    later.merge,
                    MergeState::Unknown {
                        landed: Check::NotShown,
                        ..
                    }
                ),
                "{:?}",
                later.merge
            );
            assert!(later.mergeable(cx));
            assert!(!later.merge_may_land(cx));
        });

        later.update(&mut later_window, |later, cx| later.merge(cx));
        later_window.run_until_parked();
        assert_eq!(merges(), 2, "merged from the other review");
        later.read_with(&later_window, |later, _| {
            assert!(
                matches!(later.merge, MergeState::Merged { .. }),
                "{:?}",
                later.merge
            );
        });
    }

    /// A credential the access route refuses changes on the branch undoes and edits nothing
    /// from the review: Edit says why and its key (↵) is not registered, deciding writes nothing
    /// and is offered, and a finish that would undo a rejection on the branch is refused with
    /// that reason, while one that only merges is not.
    #[gpui::test]
    async fn a_change_the_credential_may_not_make_is_not_offered(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let access = json!({ "graph_id": "knowledge", "actor_id": "act-dev", "graph_wide": ["read"], "actions": ["read", "branch_merge"] });
        let (session, asked) = review_server_with(
            Some(access),
            false,
            None,
            "f2",
            |_| (500, json!({})),
            |_, _, _| None,
            cx,
        );
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| window.is_action_available(&EditChange, cx)));
        assert!(cx.update(|window, cx| window.is_action_available(&Reject, cx)));
        assert!(cx.update(|window, cx| window.is_action_available(&MarkBranchLookedAt, cx)));
        let refused = "Your credential may not change feature";
        view.update_in(cx, |view, window, cx| {
            assert!(matches!(view.load, LoadState::Ready));
            assert_eq!(view.change_refusal(cx).as_deref(), Some(refused));
            let key = view.data.as_ref().unwrap().folded.changes[1].key();
            let edit = vec![("name".to_owned(), json!("x"), json!("y"))];
            assert_eq!(view.save_edit(&key, edit, cx), Err(refused.into()));
            view.open_edit(1, window, cx);
            let all = view.data.as_ref().unwrap().leaves.all();
            view.look(&all, true, cx);
            assert_eq!(
                view.finish_blocked(cx),
                None,
                "a merge alone needs no change"
            );
            view.reject(&all[..1], cx);
            assert_eq!(view.finish_blocked(cx).as_deref(), Some(refused));
            view.finish(cx);
            view.confirm_finish(cx);
            assert_eq!(view.fixes_running, 0);
        });
        cx.run_until_parked();
        assert!(
            !asked
                .lock()
                .unwrap()
                .iter()
                .any(|request| request.contains("/mutate"))
        );
    }

    /// A name read for a node the review knows only by id is kept while the review is read at
    /// the same head, and read again at another, a merge into the branch having perhaps renamed
    /// it; the name shown stays until the new one replaces it, and a read that failed is read
    /// again at the next ask. Before, a name once read stood for the life of the tab.
    #[gpui::test]
    async fn names_are_read_again_at_a_new_head(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, _) = review_server(false, None, "f2", |_| (500, json!({})), cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        let end = ("Person".to_owned(), "p9".to_owned());
        let gone = ("Person".to_owned(), "p8".to_owned());
        view.update(cx, |view, cx| {
            let head = view.data.as_ref().and_then(|data| data.head.clone());
            view.names.insert(end.clone(), "Ada".into());
            view.names_at.clone_from(&head);
            view.read_names(vec![end.clone()], head, cx);
            assert!(view._names_task.is_none(), "same head: not read again");
            view.names.insert(gone.clone(), "Grace".into());
            view.read_names(vec![end.clone()], Some("f3".into()), cx);
            assert!(view._names_task.is_some(), "another head: read again");
            assert_eq!(
                view.names.get(&end).map(String::as_str),
                Some("Ada"),
                "shown until replaced"
            );
            // Asked again before that read lands (a regroup), it is read again, not taken as
            // read at the new head.
            view._names_task = None;
            view.read_names(vec![end.clone()], Some("f3".into()), cx);
            assert!(view._names_task.is_some(), "still read at the new head");
        });
        cx.run_until_parked();
        // The read fails (this server answers it with no read's answer): the names stay shown,
        // those of nodes no longer shown go, and the head is not taken as read, so the next ask
        // reads again.
        view.update(cx, |view, cx| {
            assert_eq!(view.names_at.as_deref(), Some("f2"));
            assert_eq!(view.names.get(&end).map(String::as_str), Some("Ada"));
            assert!(!view.names.contains_key(&gone), "a node no longer shown");
            view.read_names(vec![end.clone()], Some("f3".into()), cx);
            assert!(view._names_task.is_some(), "read again after the failure");
        });
    }

    /// A new token may see less than the one the review was read with: nothing read under the
    /// old one shows while the review is read again under the new one, not the cards, the
    /// counts, the names, the dry run or the scope menu's commits, and none of it comes back
    /// when the new token is refused the read. A scope change then reads the merge base again,
    /// rather than take the one the old token read. Reviewed marks are the person's, and stay.
    #[gpui::test]
    async fn a_new_credential_reads_the_review_again(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let refused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let new_token = refused.clone();
        // The new token is refused what the old one read.
        let over = move |path: &str, _: &str, _: &str| {
            (new_token.load(std::sync::atomic::Ordering::SeqCst)
                && path.ends_with("/branches/merge-base"))
            .then(|| (403, json!({ "error": "forbidden", "code": "forbidden", "disposition": { "action": "refresh", "effects": "none" } })))
        };
        let (session, asked) =
            review_server_with(None, false, None, "f2", |_| (500, json!({})), over, cx);
        let (view, cx) = cx.add_window_view({
            let session = session.clone();
            |window, cx| ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert!(matches!(view.preview, Preview::Merges(_)));
            view.names.insert(
                ("Person".into(), "p9".into()),
                "Read with the old token".into(),
            );
            let first = view.data.as_ref().unwrap().leaves.of_change(0).to_vec();
            view.reject(&first, cx);
        });
        refused.store(true, std::sync::atomic::Ordering::SeqCst);
        asked.lock().unwrap().clear();
        session.update(cx, |_, cx| cx.emit(SessionEvent::CredentialChanged));
        let gone = |view: &ReviewView| {
            assert!(view.data.is_none(), "the old token's review");
            assert!(view.cards.is_empty() && view.rows.is_empty());
            assert!(
                view.scope_menu_input().0.is_empty(),
                "the old token's commits"
            );
            assert!(view.names.is_empty());
            assert!(matches!(view.preview, Preview::Unread));
            assert!(view.bound_head.is_none());
        };
        view.read_with(cx, |view, _| {
            assert!(matches!(view.load, LoadState::Loading { .. }));
            assert_eq!(view.draft.len(), 1, "the person's decision");
            gone(view);
        });
        cx.run_until_parked();
        let asked_now = std::mem::take(&mut *asked.lock().unwrap());
        assert!(
            asked_now.iter().any(|r| r.contains("/branches/merge-base")),
            "{asked_now:?}"
        );
        view.read_with(cx, |view, cx| {
            assert!(matches!(view.load, LoadState::Failed(_)), "refused");
            gone(view);
            assert!(view.held_fork_read(cx).is_none());
        });

        // Allowed again: a scope change reads the merge base, not the old token's.
        refused.store(false, std::sync::atomic::Ordering::SeqCst);
        view.update(cx, |view, cx| view.set_scope(Some("f1".into()), cx));
        cx.run_until_parked();
        let asked_now = std::mem::take(&mut *asked.lock().unwrap());
        assert!(
            asked_now.iter().any(|r| r.contains("/branches/merge-base")),
            "{asked_now:?}"
        );
        view.read_with(cx, |view, _| assert!(matches!(view.load, LoadState::Ready)));
    }

    /// A scope change at the heads the review was read at takes the merge base and the commits
    /// since the fork it holds: choosing a commit reads its changes beside the branch's history,
    /// never the merge base; choosing another, or going back to every commit, reads neither.
    /// The commits are those a fresh read lists. A head seen moving reads the base again.
    #[gpui::test]
    async fn a_scope_change_at_the_same_heads_reads_no_base_again(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, asked) = reviewed_server(false, cx);
        let (view, cx) = cx.add_window_view({
            let session = session.clone();
            |window, cx| ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        let take = || std::mem::take(&mut *asked.lock().unwrap());
        let ids = |view: &ReviewView| -> Vec<String> {
            let data = view.data.as_ref().unwrap();
            data.commits.iter().map(|c| c.id.clone()).collect()
        };
        let bases = |asked: &[String]| asked.iter().filter(|r| r.contains("/merge-base")).count();
        let listings = |asked: &[String]| asked.iter().filter(|r| r.contains("/commits?")).count();
        take();

        view.update(cx, |view, cx| view.set_scope(Some("f1".into()), cx));
        cx.run_until_parked();
        let asked_now = take();
        assert_eq!(bases(&asked_now), 0, "{asked_now:?}");
        assert_eq!(listings(&asked_now), 1, "{asked_now:?}");
        assert!(asked_now.iter().any(|r| r.contains("/commits/f1/changes")));
        view.read_with(cx, |view, _| {
            assert!(matches!(view.load, LoadState::Ready));
            assert_eq!(ids(view), ["f2", "f1"]);
            assert_eq!(view.data.as_ref().unwrap().fork.as_deref(), Some("m1"));
        });

        view.update(cx, |view, cx| view.set_scope(Some("f2".into()), cx));
        cx.run_until_parked();
        let asked_now = take();
        assert_eq!(bases(&asked_now), 0, "{asked_now:?}");
        assert_eq!(listings(&asked_now), 0, "the commits held: {asked_now:?}");
        assert!(asked_now.iter().any(|r| r.contains("/commits/f2/changes")));
        view.read_with(cx, |view, _| assert_eq!(ids(view), ["f2", "f1"]));

        view.update(cx, |view, cx| view.set_scope(None, cx));
        cx.run_until_parked();
        let asked_now = take();
        assert_eq!(bases(&asked_now), 0, "{asked_now:?}");
        assert!(
            asked_now
                .iter()
                .any(|r| r.contains("/changes?branch=feature"))
        );
        view.read_with(cx, |view, _| {
            assert_eq!(view.change_count(), 2);
            assert_eq!(ids(view), ["f2", "f1"]);
        });

        // Another writer's commit, seen by the session: the heads held no longer stand.
        session.update(cx, |session, cx| {
            session
                .external_write("feature".into(), "Write".into(), cx)
                .finish(graph_store::OutcomeKind::Committed {
                    commit: Some("f3".into()),
                })
        });
        cx.run_until_parked();
        take();
        view.update(cx, |view, cx| view.set_scope(Some("f1".into()), cx));
        cx.run_until_parked();
        let asked_now = take();
        assert_eq!(bases(&asked_now), 1, "{asked_now:?}");
    }

    /// A merge deletes the branch unless the person turns that off, and says what became of it.
    #[gpui::test]
    async fn a_merge_deletes_the_branch_unless_the_person_says_not(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        for delete in [true, false] {
            let (session, asked) = review_server(false, None, "f2", |_| (500, json!({})), cx);
            let (view, cx) = cx.add_window_view(|window, cx| {
                ReviewView::new(session, "feature".into(), "main".into(), window, cx)
            });
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                assert!(view.delete_branch, "on unless turned off");
                view.delete_branch = delete;
                view.merge(cx);
            });
            cx.run_until_parked();
            let (previews, merges): (Vec<String>, Vec<String>) = asked
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.contains("/branches/merge?"))
                .cloned()
                .partition(|request| request.contains("\"dry_run\":true"));
            // The review asked what a merge would do once, writing nothing, before the merge.
            assert_eq!(previews.len(), 1, "{previews:?}");
            assert_eq!(merges.len(), 1, "{merges:?}");
            assert_eq!(merges[0].contains("\"delete_branch\":true"), delete);
            view.read_with(cx, |view, cx| {
                match &view.merge {
                    MergeState::Merged { deleted, .. } => {
                        assert_eq!(deleted.as_ref().map(Result::is_ok), delete.then_some(true));
                    }
                    _ => panic!("not merged"),
                }
                // A session on the deleted branch moves to the branch it was merged into.
                let branch = view.session.read(cx).branch.clone();
                assert_eq!(branch, if delete { "main" } else { "feature" });
                // The merge is the end: Merge is not offered again, and a deleted branch's
                // review is neither watched nor opened again with the window.
                assert!(!view.mergeable(cx));
                assert_eq!(view._head_watch.is_none(), delete);
                assert_eq!(view.serialize(cx).is_none(), delete);
            });
            // Nothing is fixed on a branch the merge deleted.
            if delete {
                view.update(cx, |view, cx| {
                    assert_eq!(try_edit(view, cx), Err(BRANCH_DELETED.into()));
                    assert!(!view.decides(), "a deleted branch takes no decisions");
                });
            }
            // A Refresh after the merge does not bring the deleted branch's tab back.
            view.update(cx, |view, cx| view.reload(cx));
            cx.run_until_parked();
            view.read_with(cx, |view, cx| {
                assert!(matches!(view.merge, MergeState::Idle));
                assert_eq!(view.serialize(cx).is_none(), delete);
            });
            // A branch kept, then deleted outside Studio: once the list no longer holds it, its
            // review is the deleted branch's.
            if !delete {
                let session = view.read_with(cx, |view, _| view.session.clone());
                session.update(cx, |session, cx| {
                    session.branches = graph_store::Loadable::Loaded(vec!["main".into()]);
                    cx.emit(graph_store::SessionEvent::BranchesChanged);
                });
                view.update(cx, |view, cx| {
                    assert!(view._head_watch.is_none());
                    assert!(view.serialize(cx).is_none());
                    assert_eq!(try_edit(view, cx), Err(BRANCH_DELETED.into()));
                });
            }
            // Made again under its name, the branch is another, whose review the tab, reused for
            // it, reads afresh: its head watched, its fixes not refused, and kept with the window;
            // neither the commit the old review was scoped to nor its decisions carry over.
            view.update(cx, |view, cx| {
                view.scope = Some("f1".into());
                if let Some(data) = &view.data {
                    let all = data.leaves.all();
                    view.draft
                        .reject(&data.leaves, &Conflicted::default(), &all);
                }
                assert!(view.draft.len() > 0);
                cx.notify();
            });
            let session = view.read_with(cx, |view, _| view.session.clone());
            session.update(cx, |session, cx| {
                session.branches =
                    graph_store::Loadable::Loaded(vec!["main".into(), "feature".into()]);
                cx.emit(graph_store::SessionEvent::BranchesChanged);
            });
            view.update(cx, |view, cx| view.reload(cx));
            cx.run_until_parked();
            view.read_with(cx, |view, cx| {
                assert!(!view.branch_deleted);
                assert!(view._head_watch.is_some());
                assert!(view.serialize(cx).is_some());
                assert!(matches!(view.merge, MergeState::Idle));
                assert!(view.scope.is_none(), "no commit of the branch deleted");
                assert_eq!(view.draft.len(), 0, "nor its decisions");
            });
        }
    }

    /// The footer's action is offered by key and in the palette only while it can run: with
    /// nothing decided (an undecided change is merged), and not on a review of one commit,
    /// whose footer says to review them all.
    #[gpui::test]
    async fn merge_is_offered_only_while_it_can_run(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, _) = review_server(false, None, "f2", |_| (500, json!({})), cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
        cx.run_until_parked();
        assert!(cx.update(|window, cx| window.is_action_available(&Finish, cx)));
        view.update(cx, |view, cx| {
            view.scope = Some("f1".into());
            cx.notify();
        });
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| window.is_action_available(&Finish, cx)));
    }

    /// A merge the access route says the credential may not make is not offered: Merge is
    /// disabled and its key not registered, the branch is not deleted with it, and neither the
    /// dry run nor the merge is sent. The review asked about the branch and its target once.
    #[gpui::test]
    async fn a_merge_the_credential_may_not_make_is_not_offered(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        // Changes on every branch, and nothing else of a branch's.
        let access = json!({ "graph_id": "knowledge", "actor_id": "act-dev", "graph_wide": ["read"], "actions": ["read", "change"] });
        let (session, asked) = review_server_with(
            Some(access),
            false,
            None,
            "f2",
            |_| (500, json!({})),
            |_, _, _| None,
            cx,
        );
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
        view.update(cx, |view, cx| {
            let all = view.data.as_ref().unwrap().leaves.all();
            view.look(&all, true, cx);
        });
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| window.is_action_available(&Finish, cx)));
        // Deciding and summarizing write nothing: their keys stay.
        assert!(cx.update(|window, cx| window.is_action_available(&Reject, cx)));
        assert!(cx.update(|window, cx| window.is_action_available(&Summarize, cx)));
        view.update(cx, |view, cx| {
            assert!(view.mergeable(cx), "the whole review is on screen");
            assert_eq!(
                view.merge_refusal(cx).as_deref(),
                Some("Your credential may not merge feature into main")
            );
            assert!(!view.delete_after_merge(cx));
            assert!(view.finish_blocked(cx).is_some());
            view.finish(cx);
            assert!(view.finishing.is_none());
            view.merge(cx);
        });
        cx.run_until_parked();
        let asked = asked.lock().unwrap();
        let reads = |route: &str| asked.iter().filter(|r| r.contains(route)).count();
        assert_eq!(reads("/access?branch=feature&target_branch=main"), 1);
        assert_eq!(reads("/branches/merge?"), 0, "{asked:?}");
    }

    /// An edit binds one statement to every value it read: the server's answer that it matched
    /// nothing (a value changed since) leaves the entity unfixed, though a commit came back and
    /// the head the next write binds to moved to it.
    #[gpui::test]
    async fn a_fix_that_matched_nothing_is_not_shown_as_done(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, _) = reviewed_server_writing_affecting(false, 0, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| try_edit(view, cx).unwrap());
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.cards[0].fix, FixState::Unchanged);
            assert_eq!(view.bound_head.as_deref(), Some("r1"));
        });
    }

    /// A review of one commit does not show what the branch holds now: it takes no decisions
    /// (spec 054), since an undo is bound to what the branch holds now and a merge takes every
    /// commit. The footer says to review them all, and the keys decide and send nothing.
    #[gpui::test]
    async fn a_review_of_one_commit_takes_no_decisions(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, asked) = reviewed_server_writing(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| view.set_scope(Some("f1".into()), cx));
        cx.run_until_parked();
        asked.lock().unwrap().clear();
        view.update(cx, |view, cx| {
            assert!(matches!(view.load, LoadState::Ready));
            assert_eq!(view.change_count(), 1);
            assert!(!view.decides());
            assert_eq!(
                view.finish_blocked(cx).as_deref(),
                Some("Review all of feature's commits to decide on them")
            );
            view.reject_selected(false, cx);
            assert_eq!(view.draft.len(), 0);
            view.finish(cx);
            assert!(view.finishing.is_none());
            assert_eq!(view.fixes_running, 0);
        });
        cx.run_until_parked();
        assert!(
            !asked
                .lock()
                .unwrap()
                .iter()
                .any(|request| request.contains("/mutate"))
        );
    }

    /// The dry run is for the head the cards show: a review whose branch moved while it was
    /// read shows none, and neither a target that moves nor fixes that settle read one, until
    /// a Refresh shows the new head.
    #[gpui::test]
    async fn a_review_newer_than_its_cards_shows_no_dry_run(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, asked) = reviewed_server(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(
                matches!(view.preview, Preview::Merges(_)),
                "{:?}",
                view.preview
            )
        });
        asked.lock().unwrap().clear();
        view.update(cx, |view, cx| {
            let mut data = view.data.take().unwrap();
            data.moved_while_reading = true;
            view.finish_load(Ok(data), Searched::default(), cx);
            assert!(view.newer);
            assert!(matches!(view.preview, Preview::Unread));
            view.preview_moved(cx);
            view.preview_again = true;
            view.writes_settled(cx);
            assert!(matches!(view.preview, Preview::Unread));
        });
        cx.run_until_parked();
        let asked_now = snapshot(&asked);
        assert!(
            !asked_now
                .iter()
                .any(|request| request.contains("\"dry_run\":true")),
            "{asked_now:?}"
        );
    }

    /// Draws a review tab, cached, while it is its pane's active item, as a pane draws it.
    struct PaneStandIn {
        review: Entity<ReviewView>,
        shown: bool,
    }

    impl Render for PaneStandIn {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().when(self.shown, |pane| {
                pane.child(
                    gpui::AnyView::from(self.review.clone())
                        .cached(gpui::StyleRefinement::default().size_full()),
                )
            })
        }
    }

    /// A review behind another tab sends no dry run when its target moves: shown again, it
    /// sends one for all the moves. Before, every open review asked the server to classify its
    /// whole merge each time main moved, unseen.
    #[gpui::test]
    async fn a_hidden_review_sends_no_dry_run_until_shown_again(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, asked) = reviewed_server(false, cx);
        let held = session.clone();
        let (pane, cx) = cx.add_window_view(move |window, cx| {
            let review =
                cx.new(|cx| ReviewView::new(held, "feature".into(), "main".into(), window, cx));
            PaneStandIn {
                review,
                shown: true,
            }
        });
        cx.run_until_parked();
        let dry_runs = |asked: &std::sync::Mutex<Vec<String>>| {
            asked
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.contains("\"dry_run\":true"))
                .count()
        };
        assert_eq!(dry_runs(&asked), 1, "the review's own dry run");
        pane.update(cx, |pane, cx| {
            pane.shown = false;
            cx.notify();
        });
        cx.run_until_parked();
        for head in ["m8", "m9"] {
            session.update(cx, |_, cx| {
                cx.emit(SessionEvent::HeadMoved {
                    branch: "main".into(),
                    head: head.into(),
                })
            });
            cx.run_until_parked();
        }
        assert_eq!(dry_runs(&asked), 1, "nothing sent while hidden");
        pane.update(cx, |pane, cx| {
            pane.shown = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(dry_runs(&asked), 2, "one for both moves");
    }

    /// A review read while another writer changed the schema is newer once it is in, as is
    /// one read at a head behind the one the session saw, read again with ⌘R; neither sends a
    /// dry run for the head its cards show.
    #[gpui::test]
    async fn a_review_read_behind_the_schema_or_the_head_is_newer(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, asked) = reviewed_server(false, cx);
        let (view, cx) = cx.add_window_view({
            let session = session.clone();
            |window, cx| ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        let dry_runs = |asked: &std::sync::Mutex<Vec<String>>| {
            asked
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.contains("\"dry_run\":true"))
                .count()
        };
        let assert_newer = |view: &ReviewView| {
            assert!(matches!(view.load, LoadState::Ready));
            assert!(view.newer);
            assert!(
                matches!(view.preview, Preview::Unread),
                "{:?}",
                view.preview
            );
        };

        asked.lock().unwrap().clear();
        view.update(cx, |view, cx| view.reload(cx));
        session.update(cx, |_, cx| cx.emit(SessionEvent::SchemaMoved));
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert_newer(view));
        assert_eq!(dry_runs(&asked), 0);

        // Another writer's commit f3, seen by the session; the review read again shows f2.
        session.update(cx, |session, cx| {
            session
                .external_write("feature".into(), "Write".into(), cx)
                .finish(graph_store::OutcomeKind::Committed {
                    commit: Some("f3".into()),
                })
        });
        cx.run_until_parked();
        asked.lock().unwrap().clear();
        // ⌘R, where the review has the keyboard, is its Refresh.
        cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
        cx.dispatch_action(Refresh);
        cx.run_until_parked();
        assert!(
            !asked.lock().unwrap().is_empty(),
            "the review was read again"
        );
        view.read_with(cx, |view, _| {
            assert_eq!(view.bound_head.as_deref(), Some("f2"));
            assert_newer(view);
        });
        assert_eq!(dry_runs(&asked), 0);
    }

    /// A review whose changes the server takes long to work out says, after [`SLOW_READ`], that
    /// the server is still working on them, and stops saying so once they are read.
    #[gpui::test]
    async fn a_slow_review_says_the_server_is_still_working(cx: &mut gpui::TestAppContext) {
        use futures::FutureExt as _;
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (answered, held) = futures::channel::oneshot::channel::<()>();
        let held = std::sync::Mutex::new(Some(held));
        // The feed's first page after the fork, m1, is the slow read.
        let (session, _) = fake_server_held(
            review_answers(
                None,
                false,
                None,
                "f2",
                |_| (500, json!({})),
                |_, _, _| None,
            ),
            move |path, query| {
                let held = held
                    .lock()
                    .unwrap()
                    .take_if(|_| path.ends_with("/changes") && query.contains("after%3Am1"))?;
                Some(
                    async move {
                        held.await.ok();
                        Ok(())
                    }
                    .boxed(),
                )
            },
            cx,
        );
        let (view, cx) = cx.add_window_view({
            let session = session.clone();
            |window, cx| ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(matches!(view.load, LoadState::Loading { .. }));
            assert!(!view.reading_slowly, "not yet");
        });
        cx.executor().advance_clock(SLOW_READ);
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(matches!(view.load, LoadState::Loading { .. }));
            assert!(view.reading_slowly);
        });
        answered.send(()).unwrap();
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(matches!(view.load, LoadState::Ready));
            assert!(!view.reading_slowly);
            assert_eq!(view.bound_head.as_deref(), Some("f2"));
        });
        // Read again, the review is slow only once its own read is.
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(matches!(view.load, LoadState::Ready));
            assert!(!view.reading_slowly);
        });
    }

    /// A page of changes the server had not answered when Studio stopped waiting says the
    /// server was still working on them, not that it could not be reached, and offers Refresh.
    #[gpui::test]
    async fn a_review_that_timed_out_says_the_server_was_still_working(
        cx: &mut gpui::TestAppContext,
    ) {
        use futures::FutureExt as _;
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, _) = fake_server_held(
            review_answers(
                None,
                false,
                None,
                "f2",
                |_| (500, json!({})),
                |_, _, _| None,
            ),
            |path, query| {
                (path.ends_with("/changes") && query.contains("after%3Am1"))
                    .then(|| async { Err(std::io::Error::other("operation timed out")) }.boxed())
            },
            cx,
        );
        let (view, cx) = cx.add_window_view({
            let session = session.clone();
            |window, cx| ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let LoadState::Failed(error) = &view.load else {
                panic!("the review was read");
            };
            assert_eq!(
                error.as_ref(),
                "The server was still working out the changes after 5 minutes, and Studio \
                 stopped waiting."
            );
            assert!(!view.reading_slowly);
        });
        // Any other failure reads as it came.
        assert_eq!(
            change_read_failure(&ReadError::Transport("the connection was refused".into())),
            "Could not reach the server: the connection was refused"
        );
    }

    /// A fix asked for while the merge is out is refused on its card until the merge is back,
    /// and offered again then.
    #[gpui::test]
    async fn a_fix_refused_for_a_running_merge_is_offered_again_once_it_is_back(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, asked) = reviewed_server(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.merge(cx);
            assert_eq!(try_edit(view, cx), Err(MERGE_RUNNING.into()));
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(matches!(view.merge, MergeState::Merged { .. }));
            assert_eq!(view.cards[0].fix, FixState::Idle);
        });
        assert!(
            !asked
                .lock()
                .unwrap()
                .iter()
                .any(|request| request.contains("/mutate"))
        );
    }

    /// A schema that arrives after the review was grouped (one loaded after a tab restored
    /// with the window read, or one naming nodes otherwise in the settings) groups the cards
    /// again from the changes read, without reading the branch again.
    #[gpui::test]
    async fn a_schema_that_arrives_after_the_read_groups_the_cards_again(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, asked) = reviewed_server(false, cx);
        let (view, cx) = cx.add_window_view({
            let session = session.clone();
            |window, cx| ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        let loaded = session
            .read_with(cx, |session, _| session.schema_model())
            .expect("the schema loaded");
        view.update(cx, |view, cx| {
            // Read while the schema had not loaded: grouped without it.
            let mut data = view.data.take().unwrap();
            data.schema = None;
            data.groups = EntityGroups::new(&data.folded, None);
            view.finish_load(Ok(data), Searched::default(), cx);
        });
        asked.lock().unwrap().clear();
        cx.run_until_parked();
        let grouped_with = |view: &ReviewView| view.data.as_ref().unwrap().schema.clone();
        view.read_with(cx, |view, _| {
            assert!(SchemaModel::same_held(
                grouped_with(view).as_ref(),
                Some(&loaded)
            ));
            let data = view.data.as_ref().unwrap();
            assert_eq!(data.groups, EntityGroups::new(&data.folded, Some(&*loaded)));
        });
        // A schema read again with the same text, as after the graph answers again, is the same
        // one: the cards stay as grouped, where the person scrolled to.
        let grouped = view.read_with(cx, |view, _| grouped_with(view).unwrap());
        session.update(cx, |session, cx| session.reload_schema(cx));
        cx.run_until_parked();
        let again = session
            .read_with(cx, |session, _| session.schema_model())
            .unwrap();
        assert!(
            Arc::ptr_eq(&again, &loaded),
            "the schema held, not compiled again"
        );
        view.read_with(cx, |view, _| {
            assert!(SchemaModel::same_held(
                grouped_with(view).as_ref(),
                Some(&again)
            ));
            assert!(
                Arc::ptr_eq(&grouped_with(view).unwrap(), &grouped),
                "not grouped again"
            );
            assert!(view._regroup_task.is_none());
        });
        let asked = asked.lock().unwrap();
        assert!(
            !asked
                .iter()
                .any(|request| request.contains("/changes") || request.contains("/merge-base")),
            "read again: {asked:?}"
        );
    }

    /// A server for a review of `feature` against `main`: `feature` forked at m1 and committed
    /// f1 (a person added) and f2 (one changed). Every request's path and query is recorded.
    /// With `merged_in`, `main`'s m2 was merged into `feature`: the merge base is m2, off
    /// `feature`'s first-parent history, and the feed refuses it as a start.
    pub(crate) fn reviewed_server(
        merged_in: bool,
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        review_server(merged_in, None, "f2", |_| (500, json!({})), cx)
    }

    /// As [`reviewed_server`], the branch's writes committing r1, r2, … each on the last.
    fn reviewed_server_writing(
        merged_in: bool,
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        reviewed_server_writing_affecting(merged_in, 1, cx)
    }

    /// As [`reviewed_server_writing`], each write saying it changed `affected` nodes.
    fn reviewed_server_writing_affecting(
        merged_in: bool,
        affected: i64,
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        // Two people added: each revert deletes one.
        let added = |id: &str| json!({ "kind": "node", "type": { "id": "Person", "name": "Person" }, "id": id, "op": "insert", "before": null, "after": { "properties": { "slug": id, "name": "x" } } });
        let block = |id: &str, parent: &str, change: Value| json!({ "cause": { "graph_commit_id": id, "parent_commit_id": parent, "authored_branch": "feature", "authored_at": 0, "actor_id": "act-dev" }, "changes": [change] });
        let feed = json!({ "blocks": [block("f1", "m1", added("p1")), block("f2", "f1", added("p2"))], "cursor": "c", "caught_up": true });
        review_server(
            merged_in,
            Some(feed),
            "f2",
            move |n| {
                let parent = if n == 0 {
                    "f2".to_owned()
                } else {
                    format!("r{n}")
                };
                (
                    200,
                    json!({ "branch": "feature", "query_name": "q", "affected_nodes": affected, "affected_edges": 0,
                        "commit": { "graph_commit_id": format!("r{}", n + 1), "graph_manifest_version": 3, "kind": "published", "created_at": 0, "parent_commit_id": parent } }),
                )
            },
            cx,
        )
    }

    /// A merge commits m3, merging `took` of `feature`.
    fn review_server(
        merged_in: bool,
        feed: Option<Value>,
        took: &'static str,
        write: impl Fn(usize) -> (u16, Value) + Send + Sync + 'static,
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        review_server_with(None, merged_in, feed, took, write, |_, _, _| None, cx)
    }

    /// As [`review_server`], the access route answering `access` for every branch; without it,
    /// it answers nothing Studio can read, so what the credential may do stays unknown. `over`
    /// answers first, for each request's path, query and body, where it has an answer.
    fn review_server_with(
        access: Option<Value>,
        merged_in: bool,
        feed: Option<Value>,
        took: &'static str,
        write: impl Fn(usize) -> (u16, Value) + Send + Sync + 'static,
        over: impl Fn(&str, &str, &str) -> Option<(u16, Value)> + Send + Sync + 'static,
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        fake_server(
            review_answers(access, merged_in, feed, took, write, over),
            cx,
        )
    }

    /// What [`review_server_with`]'s server answers each request's path, query and body with.
    fn review_answers(
        access: Option<Value>,
        merged_in: bool,
        feed: Option<Value>,
        took: &'static str,
        write: impl Fn(usize) -> (u16, Value) + Send + Sync + 'static,
        over: impl Fn(&str, &str, &str) -> Option<(u16, Value)> + Send + Sync + 'static,
    ) -> impl Fn(&str, &str, &str) -> (u16, Value) + Send + Sync + 'static {
        let writes = std::sync::atomic::AtomicUsize::new(0);
        let commit = |id: &str, parent: Option<&str>| json!({ "graph_commit_id": id, "graph_manifest_version": 1, "kind": "published", "created_at": 0, "parent_commit_id": parent, "actor_id": "act-dev" });
        let person = |id: &str, op: &str| json!({ "kind": "node", "type": { "id": "Person", "name": "Person" }, "id": id, "op": op, "before": { "properties": { "slug": id } }, "after": { "properties": { "slug": id, "name": "x" } } });
        let block = |id: &str, parent: &str, change: Value| json!({ "cause": { "graph_commit_id": id, "parent_commit_id": parent, "authored_branch": "feature", "authored_at": 0, "actor_id": "act-dev" }, "changes": [change] });
        let base_id = if merged_in { "m2" } else { "m1" };
        let base = json!({ "merge_base": commit(base_id, Some("m1")), "source": "feature", "source_commit_id": "f2", "target": "main", "target_commit_id": "m2" });
        // Merged in, main's m2 came into the branch by the merge commit fm, whose feed block
        // carries main's own change (p9); the net diff from the merge base does not.
        let feed = feed.unwrap_or_else(|| {
            let mut blocks = vec![block("f1", "m1", person("p1", "insert"))];
            if merged_in {
                blocks.push(block("fm", "f1", person("p9", "insert")));
            }
            blocks.push(block(
                "f2",
                if merged_in { "fm" } else { "f1" },
                person("p2", "update"),
            ));
            json!({ "blocks": blocks, "cursor": "c", "caught_up": true })
        });
        let diff = json!({ "from_commit_id": "m2", "to_commit_id": "f2", "changes": [person("p1", "insert"), person("p2", "update")] });
        let feature = if merged_in {
            let mut merge = commit("fm", Some("f1"));
            merge["merged_parent_commit_id"] = json!("m2");
            json!({ "commits": [commit("f2", Some("fm")), merge, commit("f1", Some("m1")), commit("m1", None)] })
        } else {
            json!({ "commits": [commit("f2", Some("f1")), commit("f1", Some("m1")), commit("m1", None)] })
        };
        let main = json!({ "commits": [commit("m2", Some("m1")), commit("m1", None)] });
        move |path: &str, query: &str, sent: &str| {
            if let Some(answer) = over(path, query, sent) {
                answer
            } else if let Some(access) = access.as_ref().filter(|_| path.ends_with("/access")) {
                (200, access.clone())
            } else if path.contains("/mutate") {
                write(writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
            } else if path.ends_with("/branches/merge") {
                let merge = json!({ "graph_commit_id": "m3", "graph_manifest_version": 4, "kind": "published", "created_at": 0, "parent_commit_id": "m2", "merged_parent_commit_id": took });
                let mut answer = json!({ "source": "feature", "target": "main", "outcome": "merged", "commit": merge });
                if sent.contains("\"delete_branch\":true") {
                    answer["branch_deleted"] = json!(true);
                }
                (200, answer)
            } else if path.ends_with("/schema") {
                (
                    200,
                    json!({ "schema_source": "node Person {\n  slug: String @key\n  name: String?\n}\n" }),
                )
            } else if path.ends_with("/branches/merge-base") {
                (200, base.clone())
            } else if let Some((_, id)) = path
                .strip_suffix("/changes")
                .and_then(|commit| commit.rsplit_once("/commits/"))
            {
                // One commit's own changes: its block of the feed.
                let blocks = feed["blocks"].as_array().cloned().unwrap_or_default();
                match blocks
                    .iter()
                    .find(|block| block["cause"]["graph_commit_id"] == id)
                {
                    Some(block) => (
                        200,
                        json!({ "cause": block["cause"], "changes": block["changes"] }),
                    ),
                    None => (
                        404,
                        json!({ "error": "no such commit", "code": "not_found" }),
                    ),
                }
            } else if path.ends_with("/changes") && query.contains("start=after%3Am2") {
                (
                    400,
                    json!({ "error": "start commit is not on this branch's first-parent chain", "code": "bad_request", "disposition": { "action": "fix", "effects": "none" } }),
                )
            } else if path.ends_with("/changes") {
                (200, feed.clone())
            } else if path.ends_with("/diff") && query.contains("from=m2&to=f2") {
                (200, diff.clone())
            } else if path.ends_with("/commits") && query.contains("branch=feature") {
                (200, feature.clone())
            } else if path.ends_with("/commits") {
                (200, main.clone())
            } else {
                (200, json!({ "branches": ["main", "feature"] }))
            }
        }
    }

    /// A feed of one block per change, `changes` in order, each its own commit `f<n>` over the
    /// one before, the last being the head the merge base names.
    fn feed_of(changes: Vec<Value>) -> (Value, String) {
        let block = |id: &str, parent: &str, change: Value| json!({ "cause": { "graph_commit_id": id, "parent_commit_id": parent, "authored_branch": "feature", "authored_at": 0, "actor_id": "act-dev" }, "changes": [change] });
        let mut blocks = Vec::new();
        let mut parent = "m1".to_owned();
        for (n, change) in changes.into_iter().enumerate() {
            let id = format!("f{}", n + 1);
            blocks.push(block(&id, &parent, change));
            parent = id;
        }
        (
            json!({ "blocks": blocks, "cursor": "c", "caught_up": true }),
            parent,
        )
    }

    /// A server for a review of `changes` under `schema`, its merge base naming their head, and
    /// `more` answering first where it has an answer.
    fn server_of(
        schema: &'static str,
        changes: Vec<Value>,
        more: impl Fn(&str, &str, &str) -> Option<(u16, Value)> + Send + Sync + 'static,
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        let (feed, head) = feed_of(changes);
        let over = move |path: &str, query: &str, sent: &str| {
            if let Some(answer) = more(path, query, sent) {
                return Some(answer);
            }
            if path.ends_with("/schema") {
                return Some((200, json!({ "schema_source": schema })));
            }
            path.ends_with("/branches/merge-base").then(|| {
                let commit = json!({ "graph_commit_id": "m1", "graph_manifest_version": 1, "kind": "published", "created_at": 0, "parent_commit_id": null });
                (200, json!({ "merge_base": commit, "source": "feature", "source_commit_id": head, "target": "main", "target_commit_id": "m2" }))
            })
        };
        review_server_with(
            None,
            false,
            Some(feed),
            "f9",
            |_| (500, json!({})),
            over,
            cx,
        )
    }

    fn node_change(type_name: &str, id: &str, op: &str, before: Value, after: Value) -> Value {
        json!({ "kind": "node", "type": { "id": type_name, "name": type_name }, "id": id, "op": op, "before": before, "after": after })
    }

    fn edge_change(type_name: &str, id: &str, op: &str, ends: (&str, &str)) -> Value {
        let image = json!({ "properties": {}, "endpoints": { "from": ends.0, "to": ends.1 } });
        let (before, after) = match op {
            "insert" => (Value::Null, image),
            _ => (image, Value::Null),
        };
        json!({ "kind": "edge", "type": { "id": type_name, "name": type_name }, "id": id, "op": op, "before": before, "after": after })
    }

    const PEOPLE: &str = "node Person {\n  slug: String @key\n  name: String?\n  title: String?\n}\nnode Company {\n  slug: String @key\n  name: String?\n}\nedge Knows: Person -> Person\nedge WorksAt: Person -> Company\n";

    /// Review of #205, P2: a branch whose commits change nothing in the end still has history
    /// to merge: its review offers the merge, which says it changes nothing.
    #[gpui::test]
    async fn a_branch_that_changes_nothing_in_the_end_still_merges(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let image = json!({ "properties": { "slug": "p1" } });
        let (session, _) = server_of(
            PEOPLE,
            vec![
                node_change("Person", "p1", "insert", Value::Null, image.clone()),
                node_change("Person", "p1", "delete", image, Value::Null),
            ],
            |_, _, _| None,
            cx,
        );
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert_eq!(view.change_count(), 0);
            assert_eq!(
                view.plan().map(|plan| plan.label("main")).as_deref(),
                Some("Merge into main")
            );
            assert_eq!(
                view.finish_bar(cx),
                Some(FinishBar::Footer { blocked: None }),
                "the footer offers it"
            );
            view.finish(cx);
            let words = &view.finishing.as_ref().unwrap().steps[0].words;
            assert_eq!(
                words,
                "Merge feature's history into main; it changes nothing, then delete feature."
            );
        });
    }

    /// Review of #205, P2: a conflict the dry run found that no change here stands for (a
    /// `@card` bound names no entity) blocks Finish in the server's words, and shows as a
    /// notice, rather than being left out of what the summary says.
    #[gpui::test]
    async fn a_conflict_no_change_stands_for_blocks_finish(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, _) = reviewed_server_writing(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view._preview_task = None;
            view.preview = Preview::Conflicts(Conflicts::new(vec![MergeConflictOutput {
                entity_kind: graph_client::api::EntityKind::Edge,
                type_name: "Mentor".into(),
                kind: graph_client::api::MergeConflictKind::CardinalityViolation,
                message: "@card violation on edge Mentor: source 'p1' has 2 edges".into(),
                entity_id: None,
            }]));
            view.conflicted = view.conflicted_changes();
            view.refresh_digest();
            assert_eq!(view.unplaced_conflicts().len(), 1);
            let blocked = view.finish_blocked(cx).unwrap_or_default();
            assert!(
                blocked.contains("@card violation on edge Mentor"),
                "{blocked}"
            );
            assert_eq!(view.render_notices(cx).len(), 1);
            view.finish(cx);
            assert!(view.finishing.is_none());
        });
    }

    /// Review of #205, P2: ] and [ select one change of the record, a property or a
    /// relationship, and the keys then decide that one alone, not its siblings: X rejects it and
    /// takes the rejection back, U marks it not looked at.
    #[gpui::test]
    async fn the_keys_decide_one_property_of_an_entity(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            let context = Some("Review && !searching && !finishing");
            cx.bind_keys([
                gpui::KeyBinding::new("]", NextLeaf, context),
                gpui::KeyBinding::new("[", PreviousLeaf, context),
                gpui::KeyBinding::new("x", Reject, context),
                gpui::KeyBinding::new("u", MarkNotLookedAt, context),
            ]);
        });
        let (session, _) = server_of(
            PEOPLE,
            vec![node_change(
                "Person",
                "p2",
                "update",
                json!({ "properties": { "slug": "p2", "name": "Ada", "title": "Researcher" } }),
                json!({ "properties": { "slug": "p2", "name": "Ada Lovelace", "title": "Principal" } }),
            )],
            |_, _, _| None,
            cx,
        );
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| window.focus(&view.focus_handle, cx));
        // Each leaf: (rejected, looked at).
        let states = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| {
                let data = view.data.as_ref().unwrap();
                let state = |name: &str| {
                    let leaf = data.leaves.leaf_of(0, Some(name)).unwrap();
                    (
                        view.draft.is_rejected(&data.leaves, leaf),
                        view.draft.looked_at(&data.leaves, leaf),
                    )
                };
                (state("name"), state("title"))
            })
        };
        // The review opens on p2: both its properties are looked at.
        assert_eq!(states(cx), ((false, true), (false, true)));
        cx.simulate_keystrokes("] x");
        assert_eq!(states(cx), ((true, true), (false, true)));
        cx.simulate_keystrokes("] x");
        assert_eq!(states(cx), ((true, true), (true, true)));
        cx.simulate_keystrokes("x u");
        assert_eq!(
            states(cx),
            ((true, true), (false, false)),
            "taken back, then unseen"
        );
        // Past the last, the entity is selected whole again: X rejects what is open of it.
        cx.simulate_keystrokes("] x");
        assert_eq!(states(cx), ((true, true), (true, true)));
        cx.simulate_keystrokes("x u");
        assert_eq!(states(cx), ((false, false), (false, false)));
    }

    /// Review of #205, P2: N reaches a change the footer counts though a filter hides it: the
    /// filter is cleared and the change selected, rather than N doing nothing.
    #[gpui::test]
    async fn next_unseen_reaches_a_change_the_filter_hides(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, _) = reviewed_server_writing(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            let p1 = leaf_of_id(view, "p1", None);
            view.searched = Searched {
                query: "p1".into(),
                matched: Some(vec![true, false]),
            };
            view.lay_out();
            assert_eq!(view.visible_groups().len(), 1);
            view.look(&[p1], true, cx);
            view.next_open(window, cx);
            let data = view.data.as_ref().unwrap();
            let selected = view
                .selected
                .map(|change| data.folded.changes[change].id.clone());
            assert_eq!(selected.as_deref(), Some("p2"));
            assert!(view.searched.matched.is_none(), "the filter is cleared");
            assert_eq!(view.visible_groups().len(), 2);
        });
    }

    /// Review of #205, P2: the relationships the branch left alone leave out every one it
    /// changed with an end at the entity, also those "Show more" still folds away.
    #[gpui::test]
    async fn every_changed_relationship_is_left_out_of_the_unchanged_ones(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let mut changes = vec![node_change(
            "Person",
            "p1",
            "update",
            json!({ "properties": { "slug": "p1", "name": "Ada" } }),
            json!({ "properties": { "slug": "p1", "name": "Ada L" } }),
        )];
        for n in 0..30 {
            changes.push(edge_change(
                "Knows",
                &format!("k{n}"),
                "insert",
                ("p1", &format!("q{n}")),
            ));
        }
        let (session, _) = server_of(PEOPLE, changes, |_, _, _| None, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let data = view.data.as_ref().unwrap();
            let group = data.groups.home[0];
            assert!(data.groups.line_count(group) > change_cards::CARD_LINES);
            let ids = record::changed_edge_ids(data, group);
            for n in 0..30 {
                assert!(ids.contains(format!("k{n}").as_str()), "k{n}");
            }
        });
    }

    /// Review of #205, P2: a record's relationships are read only with a schema to read them
    /// by, and nothing is kept as read without one, so they are read once it arrives; one group
    /// that cannot be read says so beside those that could.
    #[gpui::test]
    async fn relationships_are_read_once_a_schema_is_there_and_a_partial_read_says_so(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let schema_ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ready = schema_ready.clone();
        let more = move |path: &str, _: &str, sent: &str| {
            if path.ends_with("/schema") && !ready.load(std::sync::atomic::Ordering::SeqCst) {
                return Some((503, json!({ "error": "not yet", "code": "unavailable" })));
            }
            if path.ends_with("/query") {
                return Some(if sent.contains("orksAt") {
                    (500, json!({ "error": "boom", "code": "internal" }))
                } else {
                    (
                        200,
                        json!({ "query_name": "q", "target": { "branch": null, "snapshot": "f1" }, "row_count": 0, "columns": ["id", "edge_id", "label"], "rows": [] }),
                    )
                });
            }
            None
        };
        let (session, _) = server_of(
            PEOPLE,
            vec![node_change(
                "Person",
                "p1",
                "update",
                json!({ "properties": { "slug": "p1", "name": "Ada" } }),
                json!({ "properties": { "slug": "p1", "name": "Ada L" } }),
            )],
            more,
            cx,
        );
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session.clone(), "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(
                view.relations.key().is_none(),
                "nothing kept as read without a schema"
            );
        });
        schema_ready.store(true, std::sync::atomic::Ordering::SeqCst);
        session.update(cx, |session, cx| session.reload(cx));
        cx.run_until_parked();
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        view.read_with(cx, |view, _| match &view.relations.state {
            record::RelationsState::Read { groups, failed } => {
                assert_eq!(groups.len(), 2, "Knows out and in");
                assert_eq!(failed.len(), 1);
                assert!(failed[0].0.contains("works at"), "{failed:?}");
            }
            other => panic!("{other:?}"),
        });
    }

    /// What a fold costs on a big outline with every type open: the reader's place read, the
    /// rows laid out again, the place found in them. Run with
    /// `cargo test --profile release-fast -p review --lib big_outline_instrument -- --ignored --nocapture`.
    #[gpui::test]
    #[ignore = "an instrument: prints timings, asserts nothing"]
    async fn big_outline_instrument(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        for n in [1_000usize, 10_000, 50_000] {
            let mut changes = vec![node_change(
                "Company",
                "c0",
                "update",
                json!({ "properties": { "slug": "c0", "name": "Old" } }),
                json!({ "properties": { "slug": "c0", "name": "New" } }),
            )];
            for k in 0..n {
                let id = format!("person-{k:06}");
                changes.push(node_change(
                    "Person",
                    &id,
                    "update",
                    json!({ "properties": { "slug": id, "name": "Old" } }),
                    json!({ "properties": { "slug": id, "name": "New" } }),
                ));
            }
            let (session, _) = server_of(PEOPLE, changes, |_, _, _| None, cx);
            let (view, cx) = cx.add_window_view(|window, cx| {
                ReviewView::new(session, "feature".into(), "main".into(), window, cx)
            });
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                view.collapsed_types.clear();
                view.lay_out();
                let rows = view.rows.len();
                view.list_state.scroll_to(gpui::ListOffset {
                    item_ix: rows / 2,
                    offset_in_item: px(0.),
                });
                let company = (false, "Company".to_owned());
                let t = std::time::Instant::now();
                view.toggle_type(company.clone(), cx);
                let folded = t.elapsed();
                let t = std::time::Instant::now();
                view.toggle_type(company, cx);
                println!(
                    "rows={rows} | fold a type above the top row {folded:.1?}, unfold it {:.1?}",
                    t.elapsed()
                );
            });
        }
    }

    /// Part 3 of the 2026-12-07 round: the outline keeps the reader's place by what its rows
    /// are. A type folded above the top row, or a decision on a type or the whole branch,
    /// leaves the same row at the top, as far into it as it was.
    #[gpui::test]
    async fn a_change_above_the_view_leaves_the_top_row_in_place(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let mut changes = Vec::new();
        for n in 0..8 {
            let id = format!("c{n}");
            changes.push(node_change(
                "Company",
                &id,
                "update",
                json!({ "properties": { "slug": id, "name": "Old" } }),
                json!({ "properties": { "slug": id, "name": "New" } }),
            ));
        }
        for n in 0..40 {
            let id = format!("p{n:02}");
            changes.push(node_change(
                "Person",
                &id,
                "insert",
                Value::Null,
                json!({ "properties": { "slug": id } }),
            ));
        }
        let (session, _) = server_of(PEOPLE, changes, |_, _, _| None, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        let top = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| {
                let at = view.list_state.logical_scroll_top();
                // The top row's id, by what it is.
                let key = view.row_key(view.rows[at.item_ix]);
                let id = match key {
                    Some(RowKey::Entity(_, _, id)) => Some(id.to_owned()),
                    _ => None,
                };
                (key.map(RowKey::id), id, at.offset_in_item)
            })
        };
        view.update(cx, |view, _| {
            let ix = view
                .rows
                .iter()
                .position(|&row| matches!(view.row_key(row), Some(RowKey::Entity(_, _, "p05"))))
                .unwrap();
            view.list_state.scroll_to(gpui::ListOffset {
                item_ix: ix,
                offset_in_item: px(4.),
            });
        });
        let before = top(cx);
        assert_eq!(before.1.as_deref(), Some("p05"));
        view.update(cx, |view, cx| {
            let company = (false, "Company".to_owned());
            view.toggle_type(company, cx);
            view.reject_level(outline::Level::Branch, cx);
            view.look_level(outline::Level::Type(0), true, cx);
        });
        cx.run_until_parked();
        assert_eq!(top(cx), before, "the same row, as far into it");
        // A row that is gone: the nearest one before it that is still there takes its place.
        view.update(cx, |view, cx| {
            view.searched = Searched {
                query: "x".into(),
                matched: Some(
                    view.data
                        .as_ref()
                        .unwrap()
                        .folded
                        .changes
                        .iter()
                        .map(|change| change.id != "p05")
                        .collect(),
                ),
            };
            view.lay_out_in_place();
            cx.notify();
        });
        let (_, id, _) = top(cx);
        assert_eq!(id.as_deref(), Some("p04"));
    }

    /// A branch shaped like the dense graph's big review branches (`script/dense-graph.pg`):
    /// about 35% wide node updates (three properties, one a long text) across the five node
    /// types, 15% added Mentions each with a `FoundIn`, 10% added `Cites`, 3% removed Mentions
    /// with their relationships, about `n` changes in all.
    fn dense_branch(n: usize) -> (FoldedChanges, Arc<SchemaModel>) {
        let schema = Arc::new(
            SchemaModel::parse(include_str!("../../../script/dense-graph.pg"))
                .expect("dense schema"),
        );
        let image = |v: Value| ChangeImageOutput {
            properties: v.as_object().unwrap().clone(),
            endpoints: None,
        };
        let edge_image = |from: &str, to: &str| ChangeImageOutput {
            properties: serde_json::Map::new(),
            endpoints: Some(json!({"from": from, "to": to})),
        };
        let words = |seed: usize, count: usize| {
            (0..count)
                .map(|w| ["graph", "branch", "merge", "review", "value"][(seed + w * 7) % 5])
                .collect::<Vec<_>>()
                .join(" ")
        };
        let types = [
            ("Artifact", "title", "summary", "url"),
            ("Mention", "title", "quote", "context"),
            ("Person", "name", "bio", "headline"),
            ("Topic", "name", "summary", "category"),
            ("Org", "name", "description", "domain"),
        ];
        let mut changes = Vec::new();
        let push =
            |changes: &mut Vec<FoldedChange>, kind, type_name: &str, id: String, before, after| {
                changes.push(FoldedChange {
                    kind,
                    type_id: format!("t-{type_name}"),
                    type_name: type_name.into(),
                    id,
                    before,
                    after,
                    commits: vec!["c1".into()],
                });
            };
        for i in 0..n * 35 / 100 {
            let (t, a, b, c) = types[i % 5];
            let id = format!("{}-{i:05}", t.to_lowercase());
            let before = json!({"slug": id, a: words(i, 3), b: words(i, 60), c: words(i, 8)});
            let after =
                json!({"slug": id, a: words(i + 1, 3), b: words(i + 2, 60), c: words(i + 3, 8)});
            push(
                &mut changes,
                EntityKind::Node,
                t,
                id,
                Some(image(before)),
                Some(image(after)),
            );
        }
        for k in 0..n * 15 / 100 {
            let id = format!("mention-9{k:05}");
            push(
                &mut changes,
                EntityKind::Node,
                "Mention",
                id.clone(),
                None,
                Some(image(
                    json!({"slug": id, "title": words(k, 4), "quote": words(k, 40)}),
                )),
            );
            push(
                &mut changes,
                EntityKind::Edge,
                "FoundIn",
                format!("f{k}"),
                None,
                Some(edge_image(&id, &format!("artifact-{:05}", k % 5000))),
            );
        }
        for k in 0..n * 10 / 100 {
            push(
                &mut changes,
                EntityKind::Edge,
                "Cites",
                format!("c{k}"),
                None,
                Some(edge_image(
                    &format!("artifact-{:05}", k % 5000),
                    &format!("artifact-{:05}", (k * 7) % 5000),
                )),
            );
        }
        for k in 0..n * 3 / 100 {
            let id = format!("mention-{:05}", 7499 - k);
            push(
                &mut changes,
                EntityKind::Node,
                "Mention",
                id.clone(),
                Some(image(json!({"slug": id, "title": "gone"}))),
                None,
            );
            for e in 0..3 {
                push(
                    &mut changes,
                    EntityKind::Edge,
                    "MentionsTopic",
                    format!("r{k}-{e}"),
                    Some(edge_image(&id, &format!("topic-{:05}", (k + e) % 1500))),
                    None,
                );
            }
        }
        let raw_changes = changes.len();
        (
            FoldedChanges {
                changes,
                raw_changes,
            },
            schema,
        )
    }

    /// Spec 054's big branches: what deciding and finishing cost at 1k to 50k changes, off and
    /// on the main thread. Run with `cargo test --profile release-fast -p review big_branch_instrument
    /// -- --ignored --nocapture`.
    #[test]
    #[ignore = "instrument: prints what a big review's paths cost"]
    fn big_branch_instrument() {
        use std::time::Instant;
        for n in [1_000, 10_000, 20_000, 50_000] {
            let (folded, schema) = dense_branch(n);
            let t = Instant::now();
            let groups = EntityGroups::new(&folded, Some(&schema));
            let grouped = t.elapsed();
            let marks: Vec<u64> = folded.changes.iter().map(mark_of).collect();
            let t = Instant::now();
            let leaves = Leaves::new(&folded, &groups, Some(&schema), &marks);
            let made = t.elapsed();
            let none = Conflicted::new();
            let all = leaves.all();
            let t = Instant::now();
            let fates = Draft::default().fates(&leaves, &none);
            let fated = t.elapsed();
            let t = Instant::now();
            let _ = crate::decisions::Finish::of(&leaves, &fates);
            let planned = t.elapsed();
            let mut draft = Draft::default();
            let t = Instant::now();
            draft.reject(&leaves, &none, &all);
            let rejected = t.elapsed();
            let mut draft = Draft::default();
            let t = Instant::now();
            draft.look(&leaves, &all, true);
            let accepted = t.elapsed();
            let mention: Vec<usize> = all
                .iter()
                .copied()
                .filter(|&l| folded.changes[leaves.leaves[l].change].type_name == "Mention")
                .collect();
            let mut draft = Draft::default();
            let t = Instant::now();
            draft.reject(&leaves, &none, &mention);
            let typed = t.elapsed();
            // The undo of every node change and every added relationship: removed unkeyed
            // relationships cannot be undone (they are left to land).
            let mut undoing = Draft::default();
            let nodes: Vec<usize> = all
                .iter()
                .copied()
                .filter(|&l| {
                    !folded.changes[leaves.leaves[l].change].is_edge()
                        || folded.changes[leaves.leaves[l].change].before.is_none()
                })
                .collect();
            undoing.reject(&leaves, &none, &nodes);
            let fates = undoing.fates(&leaves, &none);
            let parts: Vec<_> = Draft::undo_parts(&leaves, &fates)
                .into_iter()
                .map(|(c, p)| (&folded.changes[c], p))
                .collect();
            let t = Instant::now();
            let undo = graph_store::undo_queries(&schema, &parts);
            let built = t.elapsed();
            let sizes = match &undo {
                Ok(undo) => {
                    let largest = undo
                        .writes()
                        .map(graph_store::UndoWrite::body_bytes)
                        .max()
                        .unwrap_or(0);
                    let operators = undo
                        .writes()
                        .map(|w| w.query.text.matches(" and ").count())
                        .max()
                        .unwrap_or(0);
                    format!(
                        "{} writes ({} deletes), largest {largest} B, at most {operators} `and`",
                        undo.writes().count(),
                        undo.deletes.len()
                    )
                }
                Err(e) => format!("refused: {}", e.0),
            };
            println!(
                "n={n} changes={} leaves={} | groups {grouped:.1?} leaves {made:.1?} fates {fated:.1?} plan {planned:.1?} | reject all {rejected:.1?} look at all {accepted:.1?} reject type {typed:.1?} | undo of {} parts built {built:.1?}: {sizes}",
                folded.changes.len(),
                leaves.len(),
                parts.len(),
            );
        }
    }

    /// Spec 054's big branches: a frame reads what the draft comes to and never works it out,
    /// so its work is what is on screen however many changes the branch holds; a decision works
    /// it out once. Before, every frame walked every leaf several times (the fates, the plan,
    /// the counts, the branch's mark), and at 18,000 changes a frame after a whole-branch
    /// decision took 8.6 ms where it had taken 4.9.
    #[gpui::test]
    async fn a_frame_does_not_work_the_draft_out(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let (session, _) = reviewed_server_writing(false, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        let made = view.read_with(cx, |view, _| view.digests_made);
        for _ in 0..5 {
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        assert_eq!(
            view.read_with(cx, |view, _| view.digests_made),
            made,
            "frames"
        );
        view.update(cx, |view, cx| {
            let all = view.data.as_ref().unwrap().leaves.all();
            view.reject(&all, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |view, _| view.digests_made),
            made + 1,
            "a decision"
        );
    }

    /// An edit of the first change's name, as the record's Edit saves it: refused while a
    /// merge may land, as every write from the review is.
    fn try_edit(view: &mut ReviewView, cx: &mut Context<ReviewView>) -> Result<(), String> {
        let key = view.data.as_ref().unwrap().folded.changes[0].key();
        let edit = vec![("name".to_owned(), json!("x"), json!("y"))];
        view.save_edit(&key, edit, cx)
    }

    /// A session on a server answering each request's path, query and body with `answer`;
    /// every request is recorded, a merge with its body.
    pub(crate) fn fake_server(
        answer: impl Fn(&str, &str, &str) -> (u16, Value) + Send + Sync + 'static,
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        fake_server_held(answer, |_, _| None, cx)
    }

    /// As [`fake_server`], a request whose path and query `held` gives a wait for answered only
    /// once that wait is over, or never answered when it ends in an error: the request fails
    /// with it, as one the client stopped waiting for does.
    pub(crate) fn fake_server_held(
        answer: impl Fn(&str, &str, &str) -> (u16, Value) + Send + Sync + 'static,
        held: impl Fn(&str, &str) -> Option<futures::future::BoxFuture<'static, std::io::Result<()>>>
        + Send
        + Sync
        + 'static,
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        use gpui::AppContext as _;
        use graph_store::{Connection, ServerEntry, ServerSource};
        use http_client::http::Response;
        use http_client::{AsyncBody, FakeHttpClient};

        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let answer = std::sync::Arc::new(answer);
        let http = FakeHttpClient::create(move |request| {
            let path = request.uri().path().to_owned();
            let query = request.uri().query().unwrap_or_default().to_owned();
            let wait = held(&path, &query);
            let bound = request
                .headers()
                .get(graph_client::IF_GRAPH_COMMIT_HEADER)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            let (seen, answer) = (seen.clone(), answer.clone());
            async move {
                use futures::AsyncReadExt as _;
                if let Some(wait) = wait {
                    wait.await?;
                }
                let mut sent = String::new();
                request.into_body().read_to_string(&mut sent).await.ok();
                let merge = if path.ends_with("/branches/merge") {
                    format!(" {sent}")
                } else {
                    String::new()
                };
                seen.lock()
                    .unwrap()
                    .push(format!("{path}?{query} {bound}{merge}"));
                let (status, body) = answer(&path, &query, &sent);
                Ok(Response::builder()
                    .status(status)
                    .header(
                        graph_client::CONTRACT_HEADER,
                        graph_client::Contract::V0_14.header_value(),
                    )
                    .body(AsyncBody::from(body.to_string()))
                    .unwrap())
            }
        });
        let server = ServerEntry {
            name: "dev".into(),
            url: "http://127.0.0.1:8787".into(),
            source: ServerSource::Environment,
            cluster: None,
            known_graphs: Vec::new(),
        };
        let connection = cx.new(|_| Connection::new(server, Some("t".into()), http).unwrap());
        let session =
            cx.new(|cx| GraphSession::new(connection, "knowledge".into(), "feature".into(), cx));
        cx.run_until_parked();
        (session, asked)
    }

    /// A review reads the merge base and the branch's feed after it, never the two commit
    /// lists; a review of one commit reads the branch's history a page at a time down to the
    /// merge base, and never main's. A branch main was merged into has a feed that refuses the
    /// base as a start, and whose merge block carries main's own changes: the review reads the
    /// net diff from the base instead, and a page of each history for the branch's commits.
    /// No history is ever asked for whole.
    #[gpui::test]
    async fn a_review_reads_the_merge_base_and_the_feed_after_it(cx: &mut gpui::TestAppContext) {
        let (session, asked) = reviewed_server(false, cx);
        asked.lock().unwrap().clear();
        let mut async_cx = cx.to_async();
        let data = read_review(
            session,
            "feature".into(),
            "main".into(),
            None,
            None,
            &|_, _| {},
            &mut async_cx,
        )
        .await
        .unwrap();
        assert_eq!(data.fork.as_deref(), Some("m1"));
        assert_eq!(data.head.as_deref(), Some("f2"));
        let commits: Vec<&str> = data.commits.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(commits, ["f2", "f1"], "newest first");
        assert_eq!(data.folded.changes.len(), 2);
        assert!(!data.partial && !data.moved_while_reading);
        let asked = asked.lock().unwrap().clone();
        assert!(
            asked.iter().all(|request| !request.contains("/commits")),
            "no commit list: {asked:?}"
        );
        assert!(
            asked
                .iter()
                .any(|request| request.contains("start=after%3Am1"))
        );

        let (session, asked) = reviewed_server(false, cx);
        asked.lock().unwrap().clear();
        let mut async_cx = cx.to_async();
        let data = read_review(
            session,
            "feature".into(),
            "main".into(),
            Some("f1".into()),
            None,
            &|_, _| {},
            &mut async_cx,
        )
        .await
        .unwrap();
        assert_eq!(data.fork.as_deref(), Some("m1"));
        let commits: Vec<&str> = data.commits.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(commits, ["f2", "f1"], "newest first");
        let asked = asked.lock().unwrap().clone();
        let lists: Vec<&String> = asked.iter().filter(|r| r.contains("/commits?")).collect();
        assert_eq!(lists.len(), 1, "{asked:?}");
        assert!(lists[0].contains("branch=feature&limit=500"), "{asked:?}");

        let (session, asked) = reviewed_server(true, cx);
        asked.lock().unwrap().clear();
        let mut async_cx = cx.to_async();
        let data = read_review(
            session,
            "feature".into(),
            "main".into(),
            None,
            None,
            &|_, _| {},
            &mut async_cx,
        )
        .await
        .unwrap();
        assert_eq!(data.fork.as_deref(), Some("m2"), "the merge base");
        assert_eq!(data.head.as_deref(), Some("f2"));
        assert!(data.merged_in);
        let ids: Vec<&str> = data.folded.changes.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["p1", "p2"], "the branch's own changes, not main's p9");
        let commits: Vec<&str> = data.commits.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(commits, ["f2", "fm", "f1"]);
        let asked = asked.lock().unwrap().clone();
        assert!(
            asked
                .iter()
                .any(|request| request.contains("/diff?from=m2&to=f2")),
            "{asked:?}"
        );
        // A page of each, asked for together, beside the diff, which does not wait for them.
        let lists: Vec<&String> = asked.iter().filter(|r| r.contains("/commits?")).collect();
        assert_eq!(lists.len(), 2, "a page of each: {asked:?}");
        for branch in ["feature", "main"] {
            let page = format!("branch={branch}&limit=500");
            assert!(lists.iter().any(|list| list.contains(&page)), "{asked:?}");
        }
        assert_eq!(data.commits_capped, None);
    }

    /// A commit as a listing has it: `id`, its parent and merged parent, and the branch that
    /// published it as the server records it: `feature` for an `f…` id, `dev` for a `d…` one,
    /// main (none) otherwise.
    fn listed(id: &str, parent: Option<&str>, merged: Option<&str>) -> Value {
        let branch = match id.chars().next() {
            Some('f') => Some("feature"),
            Some('d') => Some("dev"),
            _ => None,
        };
        json!({ "graph_commit_id": id, "graph_branch": branch, "graph_manifest_version": 1, "kind": "published", "created_at": 0, "parent_commit_id": parent, "merged_parent_commit_id": merged, "actor_id": "act-dev" })
    }

    /// A chain of `n` commits, newest first, `{prefix}{n-1}` down to `{prefix}0`, whose oldest
    /// commit's parent is `below`.
    fn chain_of(prefix: &str, n: usize, below: Option<&str>) -> Vec<Value> {
        (0..n)
            .rev()
            .map(|i| {
                let parent = match i {
                    0 => below.map(str::to_owned),
                    i => Some(format!("{prefix}{}", i - 1)),
                };
                listed(&format!("{prefix}{i}"), parent.as_deref(), None)
            })
            .collect()
    }

    /// A page of `chain` as Omnigraph pages a listing: `limit` commits from the place a
    /// `page_token` names, and a token for the next page while more follow. Without `limit`,
    /// the whole chain.
    fn page_of(chain: &[Value], query: &str) -> Value {
        let pairs: HashMap<&str, &str> = query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .collect();
        let Some(limit) = pairs
            .get("limit")
            .and_then(|limit| limit.parse::<usize>().ok())
        else {
            return json!({ "commits": chain });
        };
        let start = pairs
            .get("page_token")
            .and_then(|token| token.parse::<usize>().ok())
            .unwrap_or(0)
            .min(chain.len());
        let end = (start + limit).min(chain.len());
        let next = (end < chain.len()).then(|| end.to_string());
        json!({ "commits": &chain[start..end], "head_commit_id": chain.first().map(|c| c["graph_commit_id"].clone()), "next_page_token": next })
    }

    /// A server for `feature` and `main` whose histories page, with `base` their merge base and
    /// `feature`'s first commit its head. `feature`'s feed refuses the base as a start when
    /// main was merged into it (`merged_in`); every diff and commit holds one person's change.
    fn paged_server(
        feature: Vec<Value>,
        main: Vec<Value>,
        base: &str,
        merged_in: bool,
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        let head = feature[0]["graph_commit_id"].as_str().unwrap().to_owned();
        paged_server_at(feature, main, base, &head, merged_in, cx)
    }

    /// [`paged_server`] whose merge base names `head` as `feature`'s head: the branch moved on
    /// past it before its listing was read, which starts at the commits made since.
    fn paged_server_at(
        feature: Vec<Value>,
        main: Vec<Value>,
        base: &str,
        head: &str,
        merged_in: bool,
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        let merge_base = json!({ "merge_base": listed(base, None, None), "source": "feature", "source_commit_id": head, "target": "main", "target_commit_id": main[0]["graph_commit_id"] });
        let person = json!({ "kind": "node", "type": { "id": "Person", "name": "Person" }, "id": "p1", "op": "insert", "before": null, "after": { "properties": { "slug": "p1" } } });
        let refused = format!("start=after%3A{base}");
        fake_server(
            move |path, query, _| {
                if path.ends_with("/branches/merge-base") {
                    (200, merge_base.clone())
                } else if path.ends_with("/schema") {
                    (
                        200,
                        json!({ "schema_source": "node Person {\n  slug: String @key\n}\n" }),
                    )
                } else if path.ends_with("/commits") && query.contains("branch=feature") {
                    (200, page_of(&feature, query))
                } else if path.ends_with("/commits") {
                    (200, page_of(&main, query))
                } else if let Some((_, id)) = path
                    .strip_suffix("/changes")
                    .and_then(|commit| commit.rsplit_once("/commits/"))
                {
                    let cause = json!({ "graph_commit_id": id, "authored_branch": "feature", "authored_at": 0, "actor_id": "act-dev" });
                    (200, json!({ "cause": cause, "changes": [person] }))
                } else if path.ends_with("/changes") && merged_in && query.contains(&refused) {
                    (
                        400,
                        json!({ "error": "start commit is not on this branch's first-parent chain", "code": "bad_request", "disposition": { "action": "fix", "effects": "none" } }),
                    )
                } else if path.ends_with("/diff") {
                    (
                        200,
                        json!({ "from_commit_id": "x", "to_commit_id": "y", "changes": [person] }),
                    )
                } else {
                    (200, json!({ "branches": ["main", "feature"] }))
                }
            },
            cx,
        )
    }

    /// Listings asked for, and none whole: each names a page size.
    fn listings(asked: &std::sync::Arc<std::sync::Mutex<Vec<String>>>, branch: &str) -> usize {
        let asked = asked.lock().unwrap();
        let lists: Vec<&String> = asked.iter().filter(|r| r.contains("/commits?")).collect();
        assert!(
            lists.iter().all(|list| list.contains("limit=")),
            "a history asked for whole: {lists:?}"
        );
        lists
            .iter()
            .filter(|list| list.contains(&format!("branch={branch}&")))
            .count()
    }

    /// A fork past the history a review reads is not looked for in the whole lists: the review
    /// shows the branch's own commits it read, says which history it stopped reading, and
    /// names no commit count. Past the branch's own pages (a review of one commit on a long
    /// branch), the merge base the server names is the fork, and the count is of the commits at
    /// or below the reviewed head, not of those the branch made after it; past main's (a branch
    /// main was merged into, whose fork is deep in main), and past the branch's pages below its
    /// own commits (a branch forked from another), the branch's own commits are shown, and
    /// none of the history it shares with another branch.
    #[gpui::test]
    async fn a_fork_past_the_history_read_is_said_and_no_history_is_read_whole(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        // More of feature's own commits than a review reads: main is not read at all.
        let feature = chain_of("f", FORK_BOUND + 500, Some("m0"));
        let (session, asked) = paged_server(feature, chain_of("m", 1, None), "m0", false, cx);
        let mut async_cx = cx.to_async();
        let data = read_review(
            session,
            "feature".into(),
            "main".into(),
            Some("f10499".into()),
            None,
            &|_, _| {},
            &mut async_cx,
        )
        .await
        .unwrap();
        assert_eq!(data.commits.len(), FORK_BOUND, "the commits read");
        assert_eq!(data.commits[0].id, "f10499", "newest first");
        assert_eq!(data.commits_capped, Some(Capped::Own { read: FORK_BOUND }));
        assert!(!data.merged_in);
        assert_eq!(data.fork.as_deref(), Some("m0"), "the merge base");
        assert_eq!(
            capped_commits_note(&data, "feature", "main").as_deref(),
            Some(
                "More than 10,000 commits since the fork: Studio read no further, and One \
                 commit lists only those it read."
            )
        );
        assert_eq!(listings(&asked, "feature"), FORK_PAGES);
        assert_eq!(listings(&asked, "main"), 0);

        // feature moved 300 commits past the reviewed head, f9899, before its listing was read:
        // those 300 are read and skipped, so 9,700 of the pages' commits are the review's, and
        // the branch has 9,900 since the fork, not more than 10,000.
        let feature = chain_of("f", FORK_BOUND + 200, Some("m0"));
        let (session, _) =
            paged_server_at(feature, chain_of("m", 1, None), "m0", "f9899", false, cx);
        let mut async_cx = cx.to_async();
        let data = read_review(
            session,
            "feature".into(),
            "main".into(),
            Some("f9899".into()),
            None,
            &|_, _| {},
            &mut async_cx,
        )
        .await
        .unwrap();
        assert_eq!(data.commits.len(), 9_700);
        assert_eq!(data.commits[0].id, "f9899", "nothing made after the head");
        assert_eq!(
            capped_commits_note(&data, "feature", "main").as_deref(),
            Some(
                "More than 9,700 commits since the fork: Studio read no further, and One \
                 commit lists only those it read."
            )
        );

        // feature forked from dev, which has more commits than a review reads above main's m0:
        // feature's two are listed, not dev's, and the note says feature's history stopped the
        // read below them.
        let mut feature = vec![
            listed("f1", Some("f0"), None),
            listed("f0", Some("d9999"), None),
        ];
        feature.extend(chain_of("d", FORK_BOUND, Some("m0")));
        let (session, asked) = paged_server(feature, chain_of("m", 1, None), "m0", false, cx);
        let mut async_cx = cx.to_async();
        let data = read_review(
            session,
            "feature".into(),
            "main".into(),
            Some("f1".into()),
            None,
            &|_, _| {},
            &mut async_cx,
        )
        .await
        .unwrap();
        let commits: Vec<&str> = data.commits.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(commits, ["f1", "f0"], "dev's commits are not feature's");
        assert_eq!(
            data.commits_capped,
            Some(Capped::Fork {
                made: 2,
                target: false
            })
        );
        assert_eq!(
            capped_commits_note(&data, "feature", "main").as_deref(),
            Some(
                "The fork is more than 10,000 commits down feature's history: Studio read no \
                 further, and One commit lists the 2 commits made on feature."
            )
        );
        assert_eq!(listings(&asked, "feature"), FORK_PAGES);
        assert_eq!(listings(&asked, "main"), 0);

        // main merged into feature at m10500, feature forked at m0: main's pages end before m0.
        let feature = vec![
            listed("f2", Some("fm"), None),
            listed("fm", Some("f1"), Some("m10500")),
            listed("f1", Some("m0"), None),
            listed("m0", None, None),
        ];
        let main = chain_of("m", 10_501, None);
        let (session, asked) = paged_server(feature, main, "m10500", true, cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ReviewView::new(session, "feature".into(), "main".into(), window, cx)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let data = view.data.as_ref().expect("read");
            assert!(data.merged_in);
            assert_eq!(
                data.commits_capped,
                Some(Capped::Fork {
                    made: 3,
                    target: true
                })
            );
            assert_eq!(data.fork.as_deref(), Some("m10500"));
            let commits: Vec<&str> = data.commits.iter().map(|c| c.id.as_str()).collect();
            assert_eq!(commits, ["f2", "fm", "f1"], "main's m0 is not feature's");
            assert_eq!(
                capped_commits_note(data, "feature", "main").as_deref(),
                Some(
                    "The fork is past the newest 10,000 commits of main's history: Studio read \
                     no further, and One commit lists the 3 commits made on feature."
                )
            );
            assert_eq!(view.summary, "1 entity changed", "no count, nobody");
        });
        assert_eq!(listings(&asked, "feature"), 1);
        assert_eq!(listings(&asked, "main"), FORK_PAGES);
    }

    /// A merge is confirmed by its source head being the merge base; when more of the source
    /// was merged since, the merge base has moved past it, and the target's history shows it.
    /// A source merged whole holds every head it had; one that moved on since does not say.
    #[gpui::test]
    async fn a_merge_is_confirmed_after_more_of_the_source_was_merged(
        cx: &mut gpui::TestAppContext,
    ) {
        let commit = |id: &str, merged: Option<&str>| json!({ "graph_commit_id": id, "graph_manifest_version": 1, "kind": "published", "created_at": 0, "merged_parent_commit_id": merged });
        // main merged f2 (as m3), then f3 (as m4).
        let base = json!({ "merge_base": commit("f3", None), "source": "feature", "source_commit_id": "f3", "target": "main", "target_commit_id": "m4" });
        let main = json!({ "commits": [commit("m4", Some("f3")), commit("m3", Some("f2")), commit("m1", None)] });
        let (session, _) = fake_server(
            move |path, _, _| {
                if path.ends_with("/branches/merge-base") {
                    (200, base.clone())
                } else if path.ends_with("/commits") {
                    (200, main.clone())
                } else {
                    (200, json!({ "branches": ["main", "feature"] }))
                }
            },
            cx,
        );
        let mut async_cx = cx.to_async();
        assert_eq!(
            merge_shown(
                &session,
                "feature",
                "main",
                Some("m3"),
                Some("f2"),
                None,
                &mut async_cx
            )
            .await,
            Check::Shown
        );
        assert_eq!(
            merge_landed(&session, "feature", "main", &sent("f2"), &mut async_cx).await,
            Check::Shown,
            "f2 was merged, though the merge base is f3 now"
        );
        assert_eq!(
            merge_landed(&session, "feature", "main", &sent("f9"), &mut async_cx).await,
            Check::Shown,
            "the source is merged whole, and its heads with it"
        );

        // The source moved on to f4 since main merged f3: a head main's history does not
        // show was not merged.
        let moved = json!({ "merge_base": commit("f3", None), "source": "feature", "source_commit_id": "f4", "target": "main", "target_commit_id": "m4" });
        let main = json!({ "commits": [commit("m4", Some("f3")), commit("m3", Some("f2")), commit("m1", None)] });
        let (session, _) = fake_server(
            move |path, _, _| {
                if path.ends_with("/branches/merge-base") {
                    (200, moved.clone())
                } else if path.ends_with("/commits") {
                    (200, main.clone())
                } else {
                    (200, json!({ "branches": ["main", "feature"] }))
                }
            },
            cx,
        );
        let mut async_cx = cx.to_async();
        assert_eq!(
            merge_landed(&session, "feature", "main", &sent("f9"), &mut async_cx).await,
            Check::NotShown
        );

        // A history that cannot be read tells nothing: not "not found".
        let (session, _) = fake_server(|_, _, _| (500, json!({ "error": "down" })), cx);
        let mut async_cx = cx.to_async();
        let shown = merge_shown(
            &session,
            "feature",
            "main",
            Some("m3"),
            Some("f2"),
            None,
            &mut async_cx,
        )
        .await;
        assert_eq!(shown, Check::Unread);
    }

    /// A merge not in the newest pages of the target's history read is not confirmed, and the
    /// rest of the history is not read for it: a committed merge says so, and a merge whose
    /// response was lost stays unknown, never "merge again".
    #[gpui::test]
    async fn a_merge_past_the_history_read_is_not_confirmed(cx: &mut gpui::TestAppContext) {
        // The source moved on to f4 since main merged f3; f2's merge is older than main's
        // newest commits read.
        let base = json!({ "merge_base": listed("f3", None, None), "source": "feature", "source_commit_id": "f4", "target": "main", "target_commit_id": "m10500" });
        let main = chain_of("m", FORK_BOUND + 501, None);
        let (session, asked) = fake_server(
            move |path, query, _| {
                if path.ends_with("/branches/merge-base") {
                    (200, base.clone())
                } else if path.ends_with("/commits") {
                    (200, page_of(&main, query))
                } else {
                    (200, json!({ "branches": ["main", "feature"] }))
                }
            },
            cx,
        );
        let mut async_cx = cx.to_async();
        let landed = merge_landed(&session, "feature", "main", &sent("f2"), &mut async_cx).await;
        assert_eq!(landed, Check::NotReached);
        assert_eq!(listings(&asked, "main"), FORK_PAGES);
        let lost = unknown_merge_words("the connection closed", landed, "main");
        assert_eq!(
            lost,
            "The merge outcome is unknown (the connection closed): the newest 10,000 commits of \
             main's history do not show it, and Studio read no further. Studio did not retry, \
             and Merge stays off until main's history settles it: open History to check, or \
             Refresh to read it again."
        );
        assert_eq!(
            merged_check_words(landed, "main"),
            " Not confirmed: the newest 10,000 commits of main's history do not show it, and \
             Studio read no further; open History to check."
        );
    }
}
