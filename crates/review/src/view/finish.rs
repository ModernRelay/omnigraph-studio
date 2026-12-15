//! The footer's one action and its summary (spec 054): what the draft comes to, in a label;
//! then the summary in the footer's place, and, confirmed, the undo of what does not land on the
//! branch, the merge of the rest, or the branch's deletion, each step's outcome in order, never
//! sent again by itself.
//!
//! A summary is a plan of one review: it holds which footer plan it was made from and the head
//! it binds to, so it cannot run against a head it was not made from, nor be shown once the plan
//! it said has moved. A review read again, a decision or a new dry run closes a summary not yet
//! confirmed; one running moves its head only by its own writes' receipts.

use gpui::{KeyContext, MouseDownEvent};
use graph_store::{UndoPart, UndoWrite, undo_queries};

use super::*;
use crate::decisions::Finish as Plan;

/// What the summary says while its undo is made, and why its confirm waits.
const MAKING_THE_UNDO: &str = "Making the undo…";

/// What the bar under the changes holds ([`ReviewView::finish_bar`]): the footer or the
/// summary, one or the other, with one action at most.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FinishBar {
    /// The footer with no action: why the review decides nothing now.
    Undecided(String),
    /// The footer: how much was looked at, whether the merge deletes the branch, and its one
    /// action, enabled unless `blocked` says why not.
    Footer { blocked: Option<String> },
    /// The summary in the footer's place, and its confirm.
    Summary(Confirm),
}

/// The summary's confirm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Confirm {
    /// It runs the steps: ↵ and the button.
    Offered,
    /// Shown disabled, saying why; ↵ is not registered.
    Refused(String),
    /// The steps were confirmed: the summary shows how they go, with no confirm.
    Sent,
}

/// Keeps a multiple click from acting on a bar it did not start on. The bar's controls swap
/// in place (the summary's confirm where the footer's action was, the footer's action and
/// checkbox where Cancel was), so the second press of a double click that opened or closed
/// the summary lands on a control the person never saw.
#[derive(Default)]
pub(crate) struct BarGuard {
    /// The bar the last frame drew.
    drawn: Option<FinishBar>,
    /// The bar changed since the last first press: a later press of a sequence under way
    /// began on another bar.
    swapped: bool,
}

impl BarGuard {
    /// The bar a frame draws: drawn otherwise than the frame before, it is a swap.
    pub(crate) fn draw(&mut self, bar: &Option<FinishBar>) {
        if self.drawn != *bar {
            self.drawn = bar.clone();
            self.swapped = true;
        }
    }

    /// Whether a press in the bar reaches its controls: the first of a sequence does, and
    /// starts one on the bar as drawn; a later one does only on the bar its first was on.
    pub(crate) fn takes(&mut self, click_count: usize) -> bool {
        if click_count <= 1 {
            self.swapped = false;
        }
        !self.swapped
    }
}

/// One step of a confirmed finish.
pub(crate) struct Step {
    pub kind: StepKind,
    pub words: String,
    pub state: StepState,
}

pub(crate) enum StepKind {
    /// The undo's deletes, or its restores, on the branch: writes within the server's bounds
    /// (`graph_store::WriteBounds`), sent one after another, each bound to the head the one
    /// before left; `sent` of them have landed.
    Undo { writes: Vec<UndoWrite>, sent: usize },
    /// The merge of the head the plan's steps left, deleting the branch when `delete`: decided
    /// once, when the summary is made, from the footer's checkbox and what the credential may
    /// do. The summary's words and the request both read it; nothing read since changes it, so
    /// a confirmed merge deletes the branch only when its summary said so.
    Merge { delete: bool },
    /// The branch deleted, once its head is read again and is still the one reviewed.
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StepState {
    Waiting,
    Running,
    Done(String),
    Failed(String),
}

/// The summary of what the footer's action does: being made, open, running, or done.
pub(crate) struct Finishing {
    pub plan: Plan,
    /// The footer plan it was made from ([`ReviewView::plan_basis`]): the digest and the dry run
    /// as they were. Not yet confirmed, it is shown only while that is the current plan.
    basis: u64,
    /// The branch head the plan's writes bind to: the head the review was read at, then each
    /// of the plan's own writes' commits, and nothing else.
    pub head: String,
    /// How many changes land that nobody looked at, for the summary's line.
    unseen: usize,
    pub steps: Vec<Step>,
    /// Why it cannot start: a change that cannot be undone, or the undo not made.
    pub blocked: Option<String>,
    /// The undo is being made, off the main thread.
    pub building: bool,
    /// The undo step running its writes: its place, how many landed, of how many.
    progress: Option<(usize, usize, usize)>,
    pub started: bool,
    _task: Option<Task<()>>,
}

impl Finishing {
    fn running(&self) -> bool {
        self.steps
            .iter()
            .any(|step| step.state == StepState::Running)
    }

    fn failed(&self) -> bool {
        self.steps
            .iter()
            .any(|step| matches!(step.state, StepState::Failed(_)))
    }
}

impl ReviewView {
    /// The changes a merge would stop on, by their index in the fold, from the conflicts
    /// shown (a merge's, else the dry run's).
    pub(super) fn conflicted_changes(&self) -> Conflicted {
        let (Some(conflicts), Some(data)) = (self.conflicts(), &self.data) else {
            return Conflicted::default();
        };
        conflicts
            .iter()
            .filter_map(|conflict| {
                data.change_to(&conflict.type_name, conflict.entity_id.as_deref()?)
            })
            .collect()
    }

    /// The conflicts shown that no change of this review stands for: one with no entity (a
    /// `@card` bound), or an entity only the target changed. No decision here resolves them.
    pub(super) fn unplaced_conflicts(&self) -> Vec<&MergeConflictOutput> {
        let (Some(conflicts), Some(data)) = (self.conflicts(), &self.data) else {
            return Vec::new();
        };
        conflicts
            .iter()
            .filter(|conflict| {
                conflict
                    .entity_id
                    .as_deref()
                    .and_then(|id| data.change_to(&conflict.type_name, id))
                    .is_none()
            })
            .collect()
    }

    /// What the draft comes to, for a review read whole; an empty one merges its history.
    /// Worked out with the digest, not in the frame that asks.
    pub(super) fn plan(&self) -> Option<Plan> {
        self.data.as_ref()?;
        self.digest.plan
    }

    pub(super) fn finish_running(&self) -> bool {
        self.finishing.as_ref().is_some_and(Finishing::running)
    }

    /// A summary open and not confirmed says what one review's draft was: a decision since, a
    /// read of the review again, a new credential or another writer's head closes it.
    pub(super) fn close_finish_unstarted(&mut self) {
        if self.finishing.as_ref().is_some_and(|f| !f.started) {
            self.finishing = None;
        }
    }

    /// What the footer's plan is made from moved: the digest was worked out again (a decision,
    /// the conflicts shown, the changes read again) or the dry run was asked or answered (the
    /// target moved). The plan is a new one, and a summary of the old one not yet confirmed
    /// closes, so the footer shows the new plan. A confirmed one runs the plan it said.
    pub(super) fn plan_moved(&mut self) {
        self.plan_basis += 1;
        self.close_finish_unstarted();
    }

    /// Why the footer's action may not open its summary now (constitution VI); `None` when it
    /// may.
    pub(super) fn finish_blocked(&self, cx: &App) -> Option<String> {
        if let Some(why) = self.decides_not() {
            return Some(why);
        }
        let plan = self.plan()?;
        if let Some(blocked) = self.merge_blocked(cx) {
            return Some(blocked);
        }
        if matches!(self.preview, Preview::Reading) {
            return Some("Checking what a merge would do…".to_owned());
        }
        match plan {
            Plan::Delete(_) if self.branch == "main" => Some("main is not deleted".to_owned()),
            Plan::Delete(_) => self.delete_refusal(cx),
            Plan::Merge(counts) => {
                let unplaced = self.unplaced_conflicts();
                if let Some(first) = unplaced.first() {
                    return Some(format!(
                        "A merge would stop on {} no change here stands for ({}): fix {} on {}, \
                         then Refresh",
                        studio_ui::plural(unplaced.len(), "conflict", "conflicts"),
                        studio_ui::clause(&first.message),
                        if unplaced.len() == 1 { "it" } else { "them" },
                        self.branch
                    ));
                }
                self.merge_refusal(cx).or_else(|| {
                    (counts.undone + counts.conflicts > 0)
                        .then(|| self.change_refusal(cx))
                        .flatten()
                })
            }
        }
    }

    /// ⌘↵: opens the summary of what the action does, made from this review and bound to the
    /// head it was read at; the undo is made off the main thread. Nothing is written until it is
    /// confirmed.
    pub(super) fn finish(&mut self, cx: &mut Context<Self>) {
        if self.finish_bar(cx) != Some(FinishBar::Footer { blocked: None }) {
            return;
        }
        let Some(plan) = self.plan() else { return };
        let Some(data) = &self.data else { return };
        let Some(head) = data.head.clone() else {
            return;
        };
        let (branch, target) = (self.branch.clone(), self.target.clone());
        let mut steps = Vec::new();
        let mut unseen = 0;
        let mut parts = Vec::new();
        match plan {
            Plan::Delete(_) => {
                let lost = if data.commits_capped.is_some() {
                    "Its commits since the fork are".to_owned()
                } else {
                    format!(
                        "Its {} {}",
                        studio_ui::plural(data.commits.len(), "commit", "commits"),
                        if data.commits.len() == 1 { "is" } else { "are" }
                    )
                };
                steps.push(Step {
                    kind: StepKind::Delete,
                    words: format!(
                        "Delete {branch}, once it is checked still at the head you reviewed \
                         ({}). {lost} not in {target} and lost; this cannot be undone.",
                        short_commit_id(&head)
                    ),
                    state: StepState::Waiting,
                });
            }
            Plan::Merge(counts) => {
                unseen = counts.unseen;
                parts = Draft::undo_parts(&data.leaves, &self.digest.fates);
                // Decided here, once: the step's words and its request read the same value.
                let delete = self.delete_after_merge(cx);
                // The footer's choice, said in words: the footer and its checkbox are not
                // shown while the summary is.
                let then = if delete {
                    format!(", then delete {branch}")
                } else if branch != "main" {
                    format!(", and keep {branch}")
                } else {
                    String::new()
                };
                let what = match (counts.lands, counts.unseen) {
                    (0, _) => format!("Merge {branch}'s history into {target}; it changes nothing"),
                    (lands, 0) => format!(
                        "Merge {} into {target}",
                        studio_ui::plural(lands, "change", "changes")
                    ),
                    (lands, unseen) => format!(
                        "Merge {} into {target}, {} of which you haven't looked at",
                        studio_ui::plural(lands, "change", "changes"),
                        group_digits(unseen)
                    ),
                };
                steps.push(Step {
                    kind: StepKind::Merge { delete },
                    words: format!("{what}{then}."),
                    state: StepState::Waiting,
                });
            }
        }
        let building = !parts.is_empty();
        let mut finishing = Finishing {
            plan,
            basis: self.plan_basis,
            head,
            unseen,
            steps,
            blocked: None,
            building,
            progress: None,
            started: false,
            _task: None,
        };
        if building {
            let schema = self.session.read(cx).schema_model();
            let folded = data.folded.clone();
            let conflicts = match plan {
                Plan::Merge(counts) => counts.conflicts,
                Plan::Delete(_) => 0,
            };
            finishing._task = Some(cx.spawn(async move |this, cx| {
                let built = cx
                    .background_executor()
                    .spawn(async move { build_undo(schema, folded, parts) })
                    .await;
                this.update(cx, |this, cx| this.undo_built(built, conflicts, cx))
                    .ok();
            }));
        }
        self.finishing = Some(finishing);
        cx.notify();
    }

    /// The undo is made: its writes go before the merge, or the summary says why it cannot run.
    fn undo_built(
        &mut self,
        built: Result<graph_store::Undo, String>,
        conflicts: usize,
        cx: &mut Context<Self>,
    ) {
        let (branch, target) = (self.branch.clone(), self.target.clone());
        let Some(finishing) = &mut self.finishing else {
            return;
        };
        finishing.building = false;
        finishing._task = None;
        let undo = match built {
            Ok(undo) => undo,
            Err(reason) => {
                finishing.blocked = Some(format!(
                    "A change that does not land cannot be undone on {branch}: {}. Let it \
                     land, or reject everything to delete the branch.",
                    studio_ui::clause(&reason)
                ));
                cx.notify();
                return;
            }
        };
        let head = short_commit_id(&finishing.head);
        let two = !undo.deletes.is_empty() && !undo.restores.is_empty();
        let kept = (conflicts > 0).then(|| {
            format!(
                ", so {target} keeps its version of {}",
                studio_ui::plural(conflicts, "conflict", "conflicts")
            )
        });
        let mut undos = Vec::new();
        for (first, writes) in [(true, undo.deletes), (false, undo.restores)] {
            if writes.is_empty() {
                continue;
            }
            let count: usize = writes.iter().map(|write| write.nodes + write.edges).sum();
            let what = if first {
                format!(
                    "remove {} the branch added",
                    studio_ui::plural(count, "entity", "entities")
                )
            } else {
                format!(
                    "put {} back as at the fork",
                    studio_ui::plural(count, "entity", "entities")
                )
            };
            let reviewed = first || !two;
            let bound = match (writes.len(), reviewed) {
                (1, true) => format!(", bound to the head you reviewed ({head})"),
                (1, false) => ", bound to the commit before".to_owned(),
                (n, true) => format!(
                    ", in {} commits, the first bound to the head you reviewed ({head}), each \
                     other to the one before",
                    group_digits(n)
                ),
                (n, false) => format!(
                    ", in {} commits, each bound to the one before",
                    group_digits(n)
                ),
            };
            let last = !first || !two;
            undos.push(Step {
                kind: StepKind::Undo { writes, sent: 0 },
                words: format!(
                    "Undo on {branch}: {what}{bound}{}.",
                    if last {
                        kept.clone().unwrap_or_default()
                    } else {
                        String::new()
                    }
                ),
                state: StepState::Waiting,
            });
        }
        finishing.steps.splice(0..0, undos);
        cx.notify();
    }

    /// Esc: closes the summary, unless a step is out.
    pub(super) fn cancel_finish(&mut self, cx: &mut Context<Self>) {
        if self.finish_running() {
            return;
        }
        self.finishing = None;
        cx.notify();
    }

    /// ↵ in the summary, or its confirm: runs its steps in order, once. It runs only where the
    /// bar offers the confirm ([`Self::finish_bar`]), which draws it disabled, saying why, and
    /// registers ↵ only while it is offered. A key pressed before the frame that withdrew it
    /// still reaches here, and does nothing: that frame says why.
    pub(super) fn confirm_finish(&mut self, cx: &mut Context<Self>) {
        if self.finish_bar(cx) != Some(FinishBar::Summary(Confirm::Offered)) {
            return;
        }
        let Some(finishing) = &mut self.finishing else {
            return;
        };
        finishing.started = true;
        self.run_next_step(cx);
        cx.notify();
    }

    /// Whether the summary's confirm runs its steps now, or why not: the same reasons that keep
    /// the footer from deciding ([`Self::decides_not`]), then the summary's own.
    fn confirm(&self, finishing: &Finishing) -> Confirm {
        if finishing.started {
            return Confirm::Sent;
        }
        let why = self
            .decides_not()
            .or_else(|| finishing.blocked.clone())
            .or_else(|| finishing.building.then(|| MAKING_THE_UNDO.to_owned()));
        match why {
            Some(why) => Confirm::Refused(why),
            None => Confirm::Offered,
        }
    }

    /// What the bar under the changes holds now (spec 054, Footer and Summary): the summary
    /// while one is open, else the footer, else nothing. The bar is drawn from it, the footer's
    /// and the summary's keys are registered from it, and a confirm runs only as it says, so
    /// what the person sees and what a key or a click does are one answer. It holds one action
    /// at most: the page offers one merge (or delete) at a time.
    ///
    /// A summary not yet confirmed is the plan of the footer it was made from, and is the bar
    /// only while that is the current plan ([`Self::plan_moved`]): a stale plan, such as Delete
    /// after the target resolved the conflicts that made it, is never shown nor confirmed.
    pub(super) fn finish_bar(&self, cx: &App) -> Option<FinishBar> {
        if let Some(finishing) = self
            .finishing
            .as_ref()
            .filter(|finishing| finishing.started || finishing.basis == self.plan_basis)
        {
            return Some(FinishBar::Summary(self.confirm(finishing)));
        }
        let data = self.data.as_ref()?;
        if !matches!(self.load, LoadState::Ready)
            || (data.folded.changes.is_empty() && data.commits.is_empty())
        {
            return None;
        }
        if let Some(why) = self.decides_not() {
            return Some(FinishBar::Undecided(why));
        }
        self.plan()?;
        Some(FinishBar::Footer {
            blocked: self.finish_blocked(cx),
        })
    }

    /// Sends the first step still waiting; a step that did not land stops the rest.
    fn run_next_step(&mut self, cx: &mut Context<Self>) {
        let Some(finishing) = &mut self.finishing else {
            return;
        };
        if finishing.failed() {
            return;
        }
        let Some(at) = finishing
            .steps
            .iter()
            .position(|step| step.state == StepState::Waiting)
        else {
            return;
        };
        finishing.steps[at].state = StepState::Running;
        let head = finishing.head.clone();
        match &finishing.steps[at].kind {
            StepKind::Undo { .. } => self.send_undo(at, cx),
            &StepKind::Merge { delete } => {
                if let Some(blocked) = self.merge_blocked(cx).or_else(|| self.merge_refusal(cx)) {
                    self.step_done(at, StepState::Failed(blocked));
                    return;
                }
                self.merge_at(Some(head), delete, cx);
            }
            StepKind::Delete => self.delete_reviewed(at, head, cx),
        }
    }

    /// Deletes the branch once its head, read again, is the one reviewed: the summary said
    /// what goes, and only that.
    fn delete_reviewed(&mut self, at: usize, head: String, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let (branch, target) = (self.branch.clone(), self.target.clone());
        let task = cx.spawn(async move |this, cx| {
            let read = session.update(cx, |session, cx| session.merge_base(&branch, &target, cx));
            let moved = match read.await {
                Ok(base) if base.source_commit_id == head => None,
                Ok(base) => Some(format!(
                    "{branch} moved to {} since you reviewed it, and nothing was deleted. \
                     Refresh and review what is new.",
                    short_commit_id(&base.source_commit_id)
                )),
                Err(error) => Some(format!(
                    "Studio could not read {branch}'s head ({}), and nothing was deleted.",
                    studio_ui::clause(&error.to_string())
                )),
            };
            if let Some(why) = moved {
                this.update(cx, |this, cx| {
                    this.step_done(at, StepState::Failed(why));
                    this.mark_newer(cx);
                    cx.notify();
                })
                .ok();
                return;
            }
            let Ok(task) = this.update(cx, |this, cx| {
                this.session
                    .update(cx, |session, cx| session.delete_branch(branch.clone(), cx))
            }) else {
                return;
            };
            let outcome = task.await;
            this.update(cx, |this, cx| {
                let state = match outcome {
                    WriteOutcome::Committed(_) => {
                        this._head_watch = None;
                        this.branch_deleted = true;
                        cx.emit(ItemEvent::UpdateTab);
                        StepState::Done(format!("Deleted {branch}."))
                    }
                    WriteOutcome::Refused(error) => StepState::Failed(format!(
                        "Refused: {}. Nothing was deleted.",
                        studio_ui::clause(error.reason())
                    )),
                    WriteOutcome::NotSent { reason } => StepState::Failed(format!(
                        "Not sent: {}. Nothing was deleted.",
                        studio_ui::clause(&reason)
                    )),
                    WriteOutcome::Unknown { .. } => StepState::Failed(format!(
                        "The outcome is unknown: Studio did not retry. Check the branch list \
                         for {branch} before deleting it again."
                    )),
                };
                this.session.update(cx, |s, cx| s.reload_branches(cx));
                this.step_done(at, state);
                cx.notify();
            })
            .ok();
        });
        if let Some(finishing) = &mut self.finishing {
            finishing._task = Some(task);
        }
    }

    /// How many writes of step `at`'s undo landed, of how many.
    fn undo_sent(&self, at: usize) -> (usize, usize) {
        match self.finishing.as_ref().map(|f| &f.steps[at].kind) {
            Some(StepKind::Undo { writes, sent }) => (*sent, writes.len()),
            _ => (0, 0),
        }
    }

    fn undo_writes(&self, at: usize) -> usize {
        self.undo_sent(at).1
    }

    /// Step `at` is running its undo's writes: `sent` of `of` landed.
    fn step_progress(&mut self, at: usize, sent: usize, of: usize) {
        if let Some(finishing) = &mut self.finishing {
            finishing.progress = Some((at, sent, of));
        }
    }

    fn step_done(&mut self, at: usize, state: StepState) {
        if let Some(step) = self
            .finishing
            .as_mut()
            .and_then(|finishing| finishing.steps.get_mut(at))
        {
            step.state = state;
        }
    }

    /// Sends the next write of step `at`'s undo, bound to the head the plan's writes left.
    fn send_undo(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(finishing) = &mut self.finishing else {
            return;
        };
        let head = finishing.head.clone();
        let StepKind::Undo { writes, sent } = &finishing.steps[at].kind else {
            return;
        };
        let Some(write) = writes.get(*sent).cloned() else {
            return;
        };
        let request = ChangeRequest {
            query: write.query.text.clone(),
            name: Some(write.query.name.clone()),
            params: write.query.params_value(),
            branch: Some(self.branch.clone()),
        };
        let description = format!("Undo rejected changes on {}", self.branch);
        // Counted as a fix: the head it moves is this review's own, not another writer's, and
        // Merge waits for it.
        self.fixes_running += 1;
        let task = self.session.update(cx, |session, cx| {
            session.write_request(request, Some(head), description, cx)
        });
        let task = cx.spawn(async move |this, cx| {
            let outcome = task.await;
            this.update(cx, |this, cx| this.finish_undo(at, &write, outcome, cx))
                .ok();
        });
        if let Some(finishing) = &mut self.finishing {
            finishing._task = Some(task);
        }
    }

    /// An undo write is back: it lands whole and the plan's head moves to its commit, and the
    /// step's next write goes, or the next step; or the run stops saying why, and how many of
    /// the step's writes landed before. Either way the review is then behind its own writes and
    /// decides nothing until it is read again ([`Self::decides_not`]).
    fn finish_undo(
        &mut self,
        at: usize,
        write: &UndoWrite,
        outcome: WriteOutcome<ChangeOutput>,
        cx: &mut Context<Self>,
    ) {
        self.fixes_running = self.fixes_running.saturating_sub(1);
        let branch = self.branch.clone();
        let state = match outcome {
            WriteOutcome::Committed(output) => {
                if let Some(commit) = &output.commit {
                    self.bound_head = Some(commit.graph_commit_id.clone());
                    if let Some(finishing) = &mut self.finishing {
                        finishing.head = commit.graph_commit_id.clone();
                    }
                    self.preview_again = true;
                }
                let (nodes, edges) = (
                    usize::try_from(output.affected_nodes).unwrap_or_default(),
                    usize::try_from(output.affected_edges).unwrap_or_default(),
                );
                match output.commit {
                    Some(commit) if write.undid_all(nodes, edges) => {
                        // The step's next write, or the step is done.
                        let more = self.finishing.as_mut().and_then(|finishing| {
                            let StepKind::Undo { writes, sent } = &mut finishing.steps[at].kind
                            else {
                                return None;
                            };
                            *sent += 1;
                            (*sent < writes.len()).then_some((*sent, writes.len()))
                        });
                        if let Some((sent, of)) = more {
                            self.step_progress(at, sent, of);
                            self.writes_settled(cx);
                            self.send_undo(at, cx);
                            cx.notify();
                            return;
                        }
                        let of = self.undo_writes(at);
                        StepState::Done(if of > 1 {
                            format!(
                                "Undone in {} commits, the last {}.",
                                group_digits(of),
                                short_commit_id(&commit.graph_commit_id)
                            )
                        } else {
                            format!("Undone in {}.", short_commit_id(&commit.graph_commit_id))
                        })
                    }
                    _ => StepState::Failed(format!(
                        "Not everything was undone: {branch} changed since this review was read. \
                         Refresh, then finish again."
                    )),
                }
            }
            WriteOutcome::Refused(error) if error.status == 412 => StepState::Failed(format!(
                "{branch} moved since this review was read, and nothing was written. Refresh, \
                 then finish again."
            )),
            WriteOutcome::Refused(error) => StepState::Failed(format!(
                "Refused: {}. Nothing was written.",
                studio_ui::clause(error.reason())
            )),
            WriteOutcome::NotSent { reason } => StepState::Failed(format!(
                "Not sent: {}. Nothing was written.",
                studio_ui::clause(&reason)
            )),
            WriteOutcome::Unknown { .. } => StepState::Failed(format!(
                "The outcome is unknown: Studio did not retry. Check {branch}'s History before \
                 finishing again."
            )),
        };
        let landed = matches!(state, StepState::Done(_));
        // A write that did not land after others of the step did says how many landed.
        let state = match state {
            StepState::Failed(why) => match self.undo_sent(at) {
                (0, _) => StepState::Failed(why),
                (sent, of) => StepState::Failed(format!(
                    "{} of {} commits of the undo landed first. {why}",
                    group_digits(sent),
                    group_digits(of)
                )),
            },
            state => state,
        };
        self.step_done(at, state);
        self.writes_settled(cx);
        if landed {
            self.run_next_step(cx);
        }
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// The merge step reads as the merge does (spec 008's states), once it was sent. A merge
    /// that was to delete the branch and did not says so: a confirmed plan may lose its
    /// deletion to the server's refusal, and never gains one.
    pub(super) fn sync_merge_step(&mut self) {
        let (branch, target) = (self.branch.clone(), self.target.clone());
        let state = match &self.merge {
            MergeState::Idle
            | MergeState::Checking
            | MergeState::Merging
            | MergeState::Unknown {
                landed: Check::Reading,
                ..
            } => return,
            MergeState::Merged {
                commit, deleted, ..
            } => StepState::Done(format!(
                "{}{}",
                match commit {
                    Some(commit) => format!("Merged as {}.", short_commit_id(commit)),
                    None => format!("{target} already holds it."),
                },
                match deleted {
                    Some(Err(why)) => {
                        format!(" {branch} was not deleted: {}.", studio_ui::clause(why))
                    }
                    _ => String::new(),
                }
            )),
            MergeState::Moved { .. } => StepState::Failed(format!(
                "{} moved since you reviewed it: nothing was merged. Refresh.",
                self.branch
            )),
            MergeState::Conflicts(conflicts) => StepState::Failed(format!(
                "{} stopped the merge; nothing was merged.",
                studio_ui::plural(conflicts.len(), "conflict", "conflicts")
            )),
            MergeState::Refused(words) => StepState::Failed(words.clone()),
            MergeState::NotSent(reason) => StepState::Failed(format!(
                "Not sent: {}. Nothing was merged.",
                studio_ui::clause(reason)
            )),
            MergeState::Unknown { reason, landed, .. } => {
                StepState::Failed(unknown_merge_words(reason, *landed, &target))
            }
        };
        let Some(finishing) = &mut self.finishing else {
            return;
        };
        if let Some(step) = finishing.steps.iter_mut().find(|step| {
            matches!(step.kind, StepKind::Merge { .. }) && step.state == StepState::Running
        }) {
            step.state = state;
        }
    }

    /// The bar under the changes, drawn from [`Self::finish_bar`]: the summary in the footer's
    /// place, or the footer, never both, so the bar says which step the person is in:
    /// deciding, or confirming, running and done.
    ///
    /// A bar drawn otherwise than the frame before swapped its controls under the pointer: the
    /// summary's confirm lies where the footer's action was, and the footer's action and
    /// checkbox where the summary's Cancel was. No control of the bar takes a later press of a
    /// multiple click begun before the swap ([`BarGuard`]), so a double click acts once, on
    /// what the person saw.
    ///
    /// Within one bar nothing moves: each button lays out its key whether or not the key is
    /// taken (`ds::Button::key_visible`), and the keys are those of `keys`, the key context
    /// this frame sets, so a bar's first frame shows the keys its next does.
    pub(super) fn render_finish_bar(
        &mut self,
        bar: Option<FinishBar>,
        keys: &KeyContext,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.bar_guard.draw(&bar);
        let content = match bar? {
            FinishBar::Undecided(why) => Self::render_undecided(why, cx),
            FinishBar::Footer { blocked } => self.render_footer(blocked, keys, window, cx)?,
            FinishBar::Summary(confirm) => self.render_finishing(confirm, keys, window, cx)?,
        };
        Some(
            v_flex()
                .flex_none()
                .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if !this.bar_guard.takes(event.click_count) {
                        cx.stop_propagation();
                    }
                }))
                .child(content)
                .into_any_element(),
        )
    }

    /// The summary, in the footer's place: what each step does, in order, and how it went; its
    /// confirm as `confirm` says.
    fn render_finishing(
        &self,
        confirm: Confirm,
        keys: &KeyContext,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let finishing = self.finishing.as_ref()?;
        let title = match finishing.plan {
            Plan::Delete(_) => "Delete the branch".to_owned(),
            Plan::Merge(_) => format!("Merge into {}", self.target),
        };
        let running = finishing.running();
        let over = finishing.started && !running;
        let steps = finishing.steps.iter().enumerate().map(|(at, step)| {
            let (icon, note): (AnyElement, Option<AnyElement>) = match &step.state {
                StepState::Waiting => (
                    studio_ui::ds::text::meta(format!("{}.", at + 1)).into_any_element(),
                    None,
                ),
                StepState::Running => (
                    studio_ui::ds::spinner().into_any_element(),
                    finishing
                        .progress
                        .filter(|(step, ..)| *step == at)
                        .map(|(_, sent, of)| {
                            studio_ui::ds::text::meta(format!(
                                "{} of {} commits landed",
                                group_digits(sent),
                                group_digits(of)
                            ))
                            .into_any_element()
                        }),
                ),
                StepState::Done(words) => (
                    studio_ui::ds::icon::meta(IconName::Check)
                        .color(Color::Created)
                        .into_any_element(),
                    Some(studio_ui::ds::text::meta(words.clone()).into_any_element()),
                ),
                StepState::Failed(words) => (
                    studio_ui::ds::icon::meta(IconName::Warning)
                        .color(Color::Error)
                        .into_any_element(),
                    Some(
                        studio_ui::ds::text::meta(words.clone())
                            .color(Color::Error)
                            .into_any_element(),
                    ),
                ),
            };
            h_flex()
                .gap(px(space::SM))
                .items_start()
                .child(
                    h_flex()
                        .w(px(studio_ui::ds::size::ROW_ICON))
                        .flex_none()
                        .justify_center()
                        .child(icon),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(studio_ui::ds::text::body(step.words.clone()))
                        .children(note),
                )
        });
        let unseen = (finishing.unseen > 0 && !finishing.started).then(|| {
            studio_ui::ds::text::meta(format!(
                "Changes you haven't looked at go in as they are ({}): reject one to keep it out.",
                group_digits(finishing.unseen)
            ))
        });
        let building = finishing.building.then(|| {
            h_flex()
                .gap(px(space::SM))
                .items_center()
                .child(studio_ui::ds::spinner())
                .child(studio_ui::ds::text::meta(MAKING_THE_UNDO))
        });
        // Disabled, it says why (constitution VI): the same words that keep the footer from
        // deciding, or the summary's own.
        let refused = match &confirm {
            Confirm::Refused(why) => Some(why.clone()),
            Confirm::Offered | Confirm::Sent => None,
        };
        let primary = (confirm != Confirm::Sent).then(|| {
            studio_ui::ds::button(
                "finish-confirm",
                match finishing.plan {
                    Plan::Delete(_) => "Delete",
                    Plan::Merge(_) => "Merge",
                },
            )
            .style(ButtonStyle::Filled)
            .disabled(refused.is_some())
            // ↵ is laid out while it waits, and shows once it is taken: the confirm is one
            // width, so Cancel beside it never moves under the pointer.
            .key_binding(studio_ui::ds::key_in_context(
                &ConfirmFinish,
                keys,
                window,
                cx,
            ))
            .key_visible(refused.is_none())
            .when_some(refused.clone(), |button, why| {
                button.tip(studio_ui::ds::tooltip(why))
            })
            .on_click(cx.listener(|this, _, _, cx| this.confirm_finish(cx)))
        });
        // The undo being made shows as its own line, and a summary that cannot run as its
        // callout: other reasons show beside the confirm.
        let refused = refused.filter(|why| {
            why != MAKING_THE_UNDO && finishing.blocked.as_deref() != Some(why.as_str())
        });
        let close = (!running).then(|| {
            studio_ui::ds::button("finish-cancel", if over { "Close" } else { "Cancel" })
                .style(ButtonStyle::Outlined)
                .key_binding(studio_ui::ds::key_in_context(
                    &CancelFinish,
                    keys,
                    window,
                    cx,
                ))
                .on_click(cx.listener(|this, _, _, cx| this.cancel_finish(cx)))
        });
        let controls = h_flex()
            .gap(px(space::CONTROLS))
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(refused.map(studio_ui::ds::text::muted)),
            )
            .children(close)
            .children(primary);
        #[cfg(test)]
        let controls = {
            let drawn = self.drawn_controls.clone();
            controls.on_children_prepainted(move |bounds, _, _| *drawn.borrow_mut() = bounds)
        };
        Some(
            v_flex()
                .flex_none()
                .px(px(space::EDGE))
                .py(px(space::LG))
                .gap(px(space::MD))
                .border_t_1()
                .border_color(studio_ui::ds::surface::rule(cx))
                .bg(studio_ui::ds::surface::document(cx))
                .child(studio_ui::ds::text::title(title))
                .children(steps)
                .children(building)
                .children(unseen)
                .children(finishing.blocked.clone().map(|blocked| {
                    studio_ui::ds::callout(Severity::Error, blocked).into_any_element()
                }))
                .child(controls)
                .into_any_element(),
        )
    }

    /// The footer's progress: how much was looked at, then what the action's label leaves out,
    /// what is undone and what keeps the target's version (spec 054, Footer).
    pub(super) fn progress(&self, plan: Plan) -> String {
        let total = self.data.as_ref().map_or(0, |data| data.leaves.len());
        let mut progress = format!(
            "{} of {} looked at",
            group_digits(self.digest.looked),
            group_digits(total)
        );
        let counts = plan.plan();
        if counts.undone > 0 {
            progress.push_str(&format!(" · {} rejected", group_digits(counts.undone)));
        }
        if counts.conflicts > 0 {
            progress.push_str(&format!(
                " · {} keep {}'s version",
                studio_ui::plural(counts.conflicts, "conflict", "conflicts"),
                self.target
            ));
        }
        progress
    }

    /// The footer's row, its action or why it has none.
    fn footer_row(cx: &App) -> gpui::Div {
        h_flex()
            .flex_none()
            .px(px(space::EDGE))
            .py(px(space::LG))
            .gap(px(space::CONTROLS))
            .items_center()
            .border_t_1()
            .border_color(studio_ui::ds::surface::rule(cx))
    }

    /// The footer of a review that decides nothing now: why, and no action.
    fn render_undecided(why: String, cx: &App) -> AnyElement {
        Self::footer_row(cx)
            .child(studio_ui::ds::text::muted(why))
            .into_any_element()
    }

    /// Under the changes: how much was looked at, whether the merge deletes the branch, and the
    /// one action, its label saying what it does, enabled unless `blocked` says why not.
    fn render_footer(
        &self,
        blocked: Option<String>,
        keys: &KeyContext,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let data = self.data.as_ref()?;
        let row = Self::footer_row(cx);
        let plan = self.plan()?;
        let (looked, rejected) = (self.digest.looked, self.digest.rejected);
        let total = data.leaves.len();
        let fraction = |count: usize| count as f32 / total.max(1) as f32;
        let bar = h_flex()
            .w(px(studio_ui::ds::size::FIELD_LABEL))
            .h(px(space::XS))
            .flex_none()
            .rounded_full()
            .overflow_hidden()
            .bg(studio_ui::ds::surface::rule(cx))
            .child(
                div()
                    .h_full()
                    .w(gpui::relative(fraction(looked.saturating_sub(rejected))))
                    .bg(Color::Muted.color(cx)),
            )
            .child(
                div()
                    .h_full()
                    .w(gpui::relative(fraction(rejected)))
                    .bg(Color::Deleted.color(cx)),
            );
        let progress = self.progress(plan);
        let next = (looked < total).then(|| {
            studio_ui::ds::button("next-unseen", "Next unseen")
                .style(ButtonStyle::Subtle)
                .key_binding(studio_ui::ds::key_in_context(&NextOpen, keys, window, cx))
                .on_click(cx.listener(|this, _, window, cx| this.next_open(window, cx)))
        });
        // What the dry run read with the review says a merge would do now.
        let merges_cleanly = |words: String| {
            h_flex()
                .gap(px(space::SM))
                .items_center()
                .child(studio_ui::ds::icon::meta(IconName::Check).color(Color::Success))
                .child(studio_ui::ds::text::muted(words))
                .into_any_element()
        };
        let checking = match &self.preview {
            Preview::Reading => Some(
                h_flex()
                    .gap(px(space::SM))
                    .items_center()
                    .child(studio_ui::ds::spinner())
                    .child(studio_ui::ds::text::muted("Checking the merge…"))
                    .into_any_element(),
            ),
            Preview::Merges(BranchMergeOutcome::FastForward) => Some(merges_cleanly(format!(
                "Merges cleanly into {} as a fast-forward",
                self.target
            ))),
            Preview::Merges(BranchMergeOutcome::AlreadyUpToDate) => Some(merges_cleanly(format!(
                "Already merged into {}",
                self.target
            ))),
            Preview::Merges(_) => Some(merges_cleanly(format!(
                "Merges cleanly into {}",
                self.target
            ))),
            _ => None,
        };
        let action = studio_ui::ds::button("finish", plan.label(&self.target))
            .aria_description(plan.description(&self.target))
            .style(ButtonStyle::Filled)
            // As the confirm's: laid out while blocked, so the checkbox beside it stays put.
            .key_binding(studio_ui::ds::key_in_context(&Finish, keys, window, cx))
            .key_visible(blocked.is_none())
            .disabled(blocked.is_some())
            .tip_fn({
                let title =
                    blocked.unwrap_or_else(|| "See what this does before it runs".to_owned());
                move |_, cx| studio_ui::ds::tooltip_view(title.clone(), cx)
            })
            .on_click(cx.listener(|this, _, _, cx| this.finish(cx)));
        let merges = matches!(plan, Plan::Merge(_));
        let delete_refused = self.delete_refusal(cx);
        Some(
            row.child(bar)
                .child(studio_ui::ds::text::muted(progress))
                .children(next)
                .children(checking)
                .child(div().flex_1())
                .when(merges && self.branch != "main", |row| {
                    let deletable = delete_refused.is_none();
                    row.child(
                        studio_ui::ds::checkbox(
                            "delete-after-merge",
                            self.delete_branch && delete_refused.is_none(),
                            "Delete the branch after merging",
                            !deletable,
                            cx,
                        )
                        .when_some(delete_refused.clone(), |checkbox, reason| {
                            checkbox.tip(studio_ui::ds::tooltip(reason))
                        })
                        .when(deletable, |checkbox| {
                            checkbox.on_click(cx.listener(|this, _, _, cx| {
                                this.delete_branch = !this.delete_branch;
                                cx.notify();
                            }))
                        }),
                    )
                })
                .child(action)
                .into_any_element(),
        )
    }
}

/// The undo of `parts` of `folded`, made off the main thread: a review holds up to 50,000
/// changes, and each rejected row is a statement.
fn build_undo(
    schema: Option<Arc<gq_language::SchemaModel>>,
    folded: Arc<FoldedChanges>,
    parts: Vec<(usize, UndoPart)>,
) -> Result<graph_store::Undo, String> {
    let schema = schema.ok_or_else(|| "the schema has not loaded yet".to_owned())?;
    let parts: Vec<_> = parts
        .into_iter()
        .map(|(change, part)| (&folded.changes[change], part))
        .collect();
    undo_queries(&schema, &parts).map_err(|e| e.0)
}
