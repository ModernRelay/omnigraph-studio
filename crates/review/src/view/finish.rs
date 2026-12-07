//! The footer's one action and its summary (spec 054): what the draft comes to, in a label;
//! then, confirmed, the undo of what does not land on the branch, the merge of the rest, or the
//! branch's deletion, each step's outcome in order, never sent again by itself.
//!
//! A summary is a plan of one review: it holds the fold it was made from and the head it binds
//! to, so it cannot run against a head it was not made from. A review read again closes a
//! summary not yet confirmed; one running moves its head only by its own writes' receipts.

use graph_store::{UndoPart, UndoWrite, undo_queries};

use super::*;
use crate::decisions::{Fate, Finish as Plan};

/// One step of a confirmed finish.
pub(crate) struct Step {
    pub kind: StepKind,
    pub words: String,
    pub state: StepState,
}

pub(crate) enum StepKind {
    /// A write of the undo, on the branch, bound to the head the plan's step before left.
    Undo(Box<UndoWrite>),
    /// The merge of the head the plan's steps left, deleting the branch when that is checked.
    Merge,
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
    /// The fold the plan was made from.
    folded: Arc<FoldedChanges>,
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

    /// What every leaf comes to under the draft and the conflicts shown.
    pub(super) fn current_fates(&self) -> Vec<Fate> {
        match &self.data {
            Some(data) => self.draft.fates(&data.leaves, &self.conflicted),
            None => Vec::new(),
        }
    }

    /// What the draft comes to, for a review read whole; an empty one merges its history.
    pub(super) fn plan(&self) -> Option<Plan> {
        let data = self.data.as_ref()?;
        Some(Plan::of(&data.leaves, &self.fates))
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

    /// Why the footer's action may not open its summary now (constitution VI); `None` when it
    /// may.
    pub(super) fn finish_blocked(&self, cx: &App) -> Option<String> {
        if let Some(why) = self.decides_not() {
            return Some(why);
        }
        if self.finishing.is_some() {
            return Some("The summary is open".to_owned());
        }
        let plan = self.plan()?;
        if let Some(blocked) = self.merge_blocked(cx) {
            return Some(blocked);
        }
        if matches!(self.preview, Preview::Reading) {
            return Some("Checking what a merge would do…".to_owned());
        }
        match plan {
            Plan::Delete if self.branch == "main" => Some("main is not deleted".to_owned()),
            Plan::Delete => self.delete_refusal(cx),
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
        if self.finish_blocked(cx).is_some() {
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
            Plan::Delete => {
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
                parts = Draft::undo_parts(&data.leaves, &self.fates);
                let then = if self.delete_after_merge(cx) {
                    format!(", then delete {branch}")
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
                        "Merge {} into {target}, {unseen} of which you haven't looked at",
                        studio_ui::plural(lands, "change", "changes")
                    ),
                };
                steps.push(Step {
                    kind: StepKind::Merge,
                    words: format!("{what}{then}."),
                    state: StepState::Waiting,
                });
            }
        }
        let building = !parts.is_empty();
        let mut finishing = Finishing {
            plan,
            folded: data.folded.clone(),
            head,
            unseen,
            steps,
            blocked: None,
            building,
            started: false,
            _task: None,
        };
        if building {
            let schema = self.session.read(cx).schema_model();
            let folded = data.folded.clone();
            let conflicts = match plan {
                Plan::Merge(counts) => counts.conflicts,
                Plan::Delete => 0,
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
        let two = undo.deletes.is_some() && undo.restores.is_some();
        let kept = (conflicts > 0).then(|| {
            format!(
                ", so {target} keeps its version of {}",
                studio_ui::plural(conflicts, "conflict", "conflicts")
            )
        });
        let mut undos = Vec::new();
        for (first, write) in [(true, undo.deletes), (false, undo.restores)] {
            let Some(write) = write else { continue };
            let count = write.nodes + write.edges;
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
            let bound = if first || !two {
                format!("bound to the head you reviewed ({head})")
            } else {
                "bound to the commit before".to_owned()
            };
            let last = !first || !two;
            undos.push(Step {
                kind: StepKind::Undo(Box::new(write)),
                words: format!(
                    "Undo on {branch}: {what}, {bound}{}.",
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

    /// ↵ in the summary: runs its steps in order, once, while the review it was made from is
    /// the one shown and still decides.
    pub(super) fn confirm_finish(&mut self, cx: &mut Context<Self>) {
        let current = self.data.as_ref().map(|data| data.folded.clone());
        let decides = self.decides_not().is_none();
        let Some(finishing) = &mut self.finishing else {
            return;
        };
        let same = current.is_some_and(|folded| Arc::ptr_eq(&folded, &finishing.folded));
        if finishing.started
            || finishing.building
            || finishing.blocked.is_some()
            || !same
            || !decides
        {
            return;
        }
        finishing.started = true;
        self.run_next_step(cx);
        cx.notify();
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
            StepKind::Undo(write) => {
                let write = (**write).clone();
                let request = ChangeRequest {
                    query: write.query.text.clone(),
                    name: Some(write.query.name.clone()),
                    params: write.query.params_value(),
                    branch: Some(self.branch.clone()),
                };
                let description = format!("Undo rejected changes on {}", self.branch);
                // Counted as a fix: the head it moves is this review's own, not another
                // writer's, and Merge waits for it.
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
            StepKind::Merge => {
                if let Some(blocked) = self.merge_blocked(cx).or_else(|| self.merge_refusal(cx)) {
                    self.step_done(at, StepState::Failed(blocked));
                    return;
                }
                self.merge_at(Some(head), cx);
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

    fn step_done(&mut self, at: usize, state: StepState) {
        if let Some(step) = self
            .finishing
            .as_mut()
            .and_then(|finishing| finishing.steps.get_mut(at))
        {
            step.state = state;
        }
    }

    /// An undo write is back: it lands whole and the plan's head moves to its commit, and the
    /// next step goes; or the run stops saying why. Either way the review is then behind its
    /// own writes and decides nothing until it is read again ([`Self::decides_not`]).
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
                    Some(commit) if write.undid_all(nodes, edges) => StepState::Done(format!(
                        "Undone in {}.",
                        short_commit_id(&commit.graph_commit_id)
                    )),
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
        self.step_done(at, state);
        self.writes_settled(cx);
        if landed {
            self.run_next_step(cx);
        }
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// The merge step reads as the merge does (spec 008's states), once it was sent.
    pub(super) fn sync_merge_step(&mut self) {
        let target = self.target.clone();
        let state = match &self.merge {
            MergeState::Idle
            | MergeState::Checking
            | MergeState::Merging
            | MergeState::Unknown {
                landed: Check::Reading,
                ..
            } => return,
            MergeState::Merged { commit, .. } => StepState::Done(match commit {
                Some(commit) => format!("Merged as {}.", short_commit_id(commit)),
                None => format!("{target} already holds it."),
            }),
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
        if let Some(step) = finishing
            .steps
            .iter_mut()
            .find(|step| matches!(step.kind, StepKind::Merge) && step.state == StepState::Running)
        {
            step.state = state;
        }
    }

    /// The summary, above the footer: what each step does, in order, and how it went.
    pub(super) fn render_finishing(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.sync_merge_step();
        let finishing = self.finishing.as_ref()?;
        let focus = self.focus_handle.clone();
        let title = match finishing.plan {
            Plan::Delete => "Delete the branch".to_owned(),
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
                StepState::Running => (studio_ui::ds::spinner().into_any_element(), None),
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
                .child(studio_ui::ds::text::meta("Making the undo…"))
        });
        let primary = (!finishing.started).then(|| {
            studio_ui::ds::button(
                "finish-confirm",
                match finishing.plan {
                    Plan::Delete => "Delete",
                    Plan::Merge(_) => "Merge",
                },
            )
            .style(ButtonStyle::Filled)
            .disabled(finishing.blocked.is_some() || finishing.building)
            .key_binding(KeyBinding::for_action_in(&ConfirmFinish, &focus, cx))
            .on_click(cx.listener(|this, _, _, cx| this.confirm_finish(cx)))
        });
        let close = (!running).then(|| {
            studio_ui::ds::button("finish-cancel", if over { "Close" } else { "Cancel" })
                .style(ButtonStyle::Outlined)
                .key_binding(KeyBinding::for_action_in(&CancelFinish, &focus, cx))
                .on_click(cx.listener(|this, _, _, cx| this.cancel_finish(cx)))
        });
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
                .child(
                    h_flex()
                        .justify_end()
                        .gap(px(space::CONTROLS))
                        .children(close)
                        .children(primary),
                )
                .into_any_element(),
        )
    }

    /// Under the changes: how much was looked at, whether the merge deletes the branch, and the
    /// one action, its label saying what it does.
    pub(super) fn render_footer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let data = self.data.as_ref()?;
        if !matches!(self.load, LoadState::Ready)
            || (data.folded.changes.is_empty() && data.commits.is_empty())
        {
            return None;
        }
        let focus = self.focus_handle.clone();
        let row = h_flex()
            .flex_none()
            .px(px(space::EDGE))
            .py(px(space::LG))
            .gap(px(space::CONTROLS))
            .items_center()
            .border_t_1()
            .border_color(studio_ui::ds::surface::rule(cx));
        if let Some(why) = self.decides_not() {
            return Some(
                row.child(studio_ui::ds::text::muted(why))
                    .into_any_element(),
            );
        }
        let plan = self.plan()?;
        let all = data.leaves.all();
        let looked = self.draft.looked_at(&data.leaves, &all);
        let total = all.len();
        let fraction = |count: usize| count as f32 / total.max(1) as f32;
        let (accepted, rejected) = all.iter().fold((0, 0), |(a, r), &leaf| {
            match self.draft.of(&data.leaves, leaf) {
                Some(Verdict::Accept) => (a + 1, r),
                Some(Verdict::Reject) => (a, r + 1),
                None => (a, r),
            }
        });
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
                    .w(gpui::relative(fraction(accepted)))
                    .bg(Color::Created.color(cx)),
            )
            .child(
                div()
                    .h_full()
                    .w(gpui::relative(fraction(rejected)))
                    .bg(Color::Deleted.color(cx)),
            );
        let mut progress = format!(
            "{} of {} looked at",
            group_digits(looked),
            group_digits(total)
        );
        if let Plan::Merge(counts) = plan
            && counts.conflicts > 0
        {
            progress.push_str(&format!(
                " · {} keep {}'s version",
                studio_ui::plural(counts.conflicts, "conflict", "conflicts"),
                self.target
            ));
        }
        let next = (looked < total).then(|| {
            studio_ui::ds::button("next-unseen", "Next unseen")
                .style(ButtonStyle::Subtle)
                .key_binding(KeyBinding::for_action_in(&NextOpen, &focus, cx))
                .on_click(cx.listener(|this, _, window, cx| this.next_open(window, cx)))
        });
        // What the dry run read with the review says a merge would do now.
        let merges_cleanly = |words: String| {
            h_flex()
                .gap(px(space::SM))
                .items_center()
                .child(studio_ui::ds::icon::meta(IconName::Check).color(Color::Success))
                .child(studio_ui::ds::text::meta(words))
                .into_any_element()
        };
        let checking = match &self.preview {
            Preview::Reading => Some(
                h_flex()
                    .gap(px(space::SM))
                    .items_center()
                    .child(studio_ui::ds::spinner())
                    .child(studio_ui::ds::text::meta("Checking the merge…"))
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
        let blocked = self.finish_blocked(cx);
        let action = studio_ui::ds::button("finish", plan.label(&self.target))
            .style(ButtonStyle::Filled)
            .when(blocked.is_none(), |button| {
                button.key_binding(KeyBinding::for_action_in(&Finish, &focus, cx))
            })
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
                .child(studio_ui::ds::text::meta(progress))
                .children(next)
                .children(checking)
                .child(div().flex_1())
                .when(merges && self.branch != "main", |row| {
                    let deletable = delete_refused.is_none() && self.finishing.is_none();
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

/// The undo of `parts` of `folded`, made off the main thread: a review holds up to 20,000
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
