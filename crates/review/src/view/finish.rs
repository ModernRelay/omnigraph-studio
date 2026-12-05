//! The footer's one action and its summary (spec 054): what the draft comes to, in a label;
//! then, confirmed, the undo of what was rejected on the branch, the merge of the rest, or the
//! branch's deletion, each step's outcome in order, never sent again by itself.

use graph_store::{UndoWrite, undo_queries};

use super::*;
use crate::decisions::Finish as Plan;

/// One step of a confirmed finish.
pub(crate) struct Step {
    pub kind: StepKind,
    pub words: String,
    pub state: StepState,
}

pub(crate) enum StepKind {
    /// A write of the undo, on the branch, bound to the head the one before left.
    Undo(Box<UndoWrite>),
    /// The merge, as spec 008's Merge sends it, deleting the branch when that is checked.
    Merge,
    /// The branch deleted, with nothing written to the target.
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StepState {
    Waiting,
    Running,
    Done(String),
    Failed(String),
}

/// The summary of what the footer's action does: open, running, or done.
pub(crate) struct Finishing {
    pub plan: Plan,
    pub steps: Vec<Step>,
    /// Why it cannot start: a rejected change that cannot be undone.
    pub blocked: Option<String>,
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

    /// What the draft comes to.
    pub(super) fn plan(&self) -> Option<Plan> {
        let data = self.data.as_ref()?;
        let all = data.leaves.all();
        (!all.is_empty()).then(|| Plan::of(self.draft.tally(&data.leaves, &self.conflicted, &all)))
    }

    pub(super) fn finish_running(&self) -> bool {
        self.finishing.as_ref().is_some_and(Finishing::running)
    }

    /// A summary open and not confirmed says what the draft was: a decision since closes it.
    pub(super) fn close_finish_unstarted(&mut self) {
        if self.finishing.as_ref().is_some_and(|f| !f.started) {
            self.finishing = None;
        }
    }

    /// Why the footer's action may not open its summary now (constitution VI); `None` when it
    /// may.
    pub(super) fn finish_blocked(&self, cx: &App) -> Option<String> {
        if !self.decides() {
            return Some(if self.scope.is_some() {
                format!("Review all of {}'s commits to decide on them", self.branch)
            } else if self.branch_deleted {
                format!("{} was deleted", self.branch)
            } else {
                "This review is partial: decide on a review that holds every change".to_owned()
            });
        }
        if self.finishing.is_some() {
            return Some("The summary is open".to_owned());
        }
        let plan = self.plan()?;
        if !plan.writes() {
            return Some(format!(
                "{}: every change is accepted or rejected first",
                plan.label(&self.target)
            ));
        }
        if self.newer {
            return Some(format!(
                "{} changed after this review was read: Refresh, then decide what is new",
                self.branch
            ));
        }
        if let Some(blocked) = self.merge_blocked(cx) {
            return Some(blocked);
        }
        match plan {
            Plan::Delete if self.branch == "main" => Some("main is not deleted".to_owned()),
            Plan::Delete => self.delete_refusal(cx),
            Plan::Merge { rejected, .. } => self
                .merge_refusal(cx)
                .or_else(|| (rejected > 0).then(|| self.change_refusal(cx)).flatten()),
            _ => None,
        }
    }

    /// ⌘↵: opens the summary of what the action does; nothing is written until it is
    /// confirmed.
    pub(super) fn finish(&mut self, cx: &mut Context<Self>) {
        if self.finish_blocked(cx).is_some() {
            return;
        }
        let Some(plan) = self.plan() else { return };
        let Some(data) = &self.data else { return };
        let head = self
            .bound_head
            .as_deref()
            .map(short_commit_id)
            .unwrap_or_default();
        let (branch, target) = (&self.branch, &self.target);
        let mut steps = Vec::new();
        let mut blocked = None;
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
                        "Delete {branch}. {lost} not in {target} and lost; this cannot be undone."
                    ),
                    state: StepState::Waiting,
                });
            }
            Plan::Merge { accepted, rejected } => {
                if rejected > 0 {
                    let parts = self.draft.undo_parts(&data.leaves);
                    let parts: Vec<_> = parts
                        .iter()
                        .map(|(change, part)| (&data.folded.changes[*change], part.clone()))
                        .collect();
                    let undo = match self.session.read(cx).schema_model() {
                        Some(schema) => undo_queries(&schema, &parts).map_err(|e| e.0),
                        None => Err("the schema has not loaded yet".to_owned()),
                    };
                    match undo {
                        Ok(undo) => {
                            let two = undo.deletes.is_some() && undo.restores.is_some();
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
                                steps.push(Step {
                                    kind: StepKind::Undo(Box::new(write)),
                                    words: format!(
                                        "Undo rejected changes on {branch}: {what}, {bound}."
                                    ),
                                    state: StepState::Waiting,
                                });
                            }
                        }
                        Err(reason) => {
                            blocked = Some(format!(
                                "A rejected change cannot be undone on {branch}: {}. Accept \
                                 it, or reject everything to delete the branch.",
                                studio_ui::clause(&reason)
                            ));
                        }
                    }
                }
                let deletes = self.delete_after_merge(cx);
                steps.push(Step {
                    kind: StepKind::Merge,
                    words: format!(
                        "Merge {branch} into {target}: {}{}.",
                        studio_ui::plural(accepted, "accepted change", "accepted changes"),
                        if deletes {
                            format!(", then delete {branch}")
                        } else {
                            String::new()
                        }
                    ),
                    state: StepState::Waiting,
                });
            }
            Plan::Resolve(_) | Plan::Decide(_) => return,
        }
        self.finishing = Some(Finishing {
            plan,
            steps,
            blocked,
            started: false,
            _task: None,
        });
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

    /// ↵ in the summary: runs its steps in order, once.
    pub(super) fn confirm_finish(&mut self, cx: &mut Context<Self>) {
        let Some(finishing) = &mut self.finishing else {
            return;
        };
        if finishing.started || finishing.blocked.is_some() {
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
        match &finishing.steps[at].kind {
            StepKind::Undo(write) => {
                let write = (**write).clone();
                let request = ChangeRequest {
                    query: write.query.text.clone(),
                    name: Some(write.query.name.clone()),
                    params: write.query.params_value(),
                    branch: Some(self.branch.clone()),
                };
                let if_commit = self.bound_head.clone();
                let description = format!("Undo rejected changes on {}", self.branch);
                // Counted as a fix: the head it moves is this review's own, not another
                // writer's, and Merge waits for it.
                self.fixes_running += 1;
                let task = self.session.update(cx, |session, cx| {
                    session.write_request(request, if_commit, description, cx)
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
                self.merge(cx);
            }
            StepKind::Delete => {
                let branch = self.branch.clone();
                let task = self
                    .session
                    .update(cx, |session, cx| session.delete_branch(branch.clone(), cx));
                let task = cx.spawn(async move |this, cx| {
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
                                "The outcome is unknown: Studio did not retry. Check the \
                                 branch list for {branch} before deleting it again."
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

    /// An undo write is back: it lands whole and the next step goes, or the run stops saying
    /// why, with the draft kept.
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
                "{} moved after the undo: nothing was merged. Refresh.",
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
            _ => format!("Merge into {}", self.target),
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
        let primary = (!finishing.started).then(|| {
            studio_ui::ds::button(
                "finish-confirm",
                match finishing.plan {
                    Plan::Delete => "Delete",
                    _ => "Merge",
                },
            )
            .style(ButtonStyle::Filled)
            .disabled(finishing.blocked.is_some())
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

    /// Under the changes: how much of the draft is decided, whether the merge deletes the
    /// branch, and the one action, its label saying what it does.
    pub(super) fn render_footer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let data = self.data.as_ref()?;
        if !matches!(self.load, LoadState::Ready) || data.folded.changes.is_empty() {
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
        if !self.decides() {
            let reason = self.finish_blocked(cx).unwrap_or_default();
            return Some(
                row.child(studio_ui::ds::text::muted(reason))
                    .into_any_element(),
            );
        }
        let all = data.leaves.all();
        let tally = self.draft.tally(&data.leaves, &self.conflicted, &all);
        let plan = Plan::of(tally);
        let total = tally.total().max(1) as f32;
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
                    .w(gpui::relative(tally.accepted as f32 / total))
                    .bg(Color::Created.color(cx)),
            )
            .child(
                div()
                    .h_full()
                    .w(gpui::relative(tally.rejected as f32 / total))
                    .bg(Color::Deleted.color(cx)),
            );
        let mut progress = format!(
            "{} of {} decided",
            group_digits(tally.accepted + tally.rejected),
            group_digits(tally.total())
        );
        // The conflicts still to resolve; one rejected is resolved.
        if tally.conflicts_open > 0 {
            progress.push_str(&format!(
                " · {} open",
                studio_ui::plural(tally.conflicts_open, "conflict", "conflicts")
            ));
        }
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
        let writes = plan.writes();
        let label = plan.label(&self.target);
        let action = studio_ui::ds::button("finish", label)
            .style(if writes {
                ButtonStyle::Filled
            } else {
                ButtonStyle::Outlined
            })
            .when(writes && blocked.is_none(), |button| {
                button.key_binding(KeyBinding::for_action_in(&Finish, &focus, cx))
            })
            .when(!writes, |button| {
                button.key_binding(KeyBinding::for_action_in(&NextOpen, &focus, cx))
            })
            .disabled(writes && blocked.is_some())
            .tip_fn({
                let title = match (&blocked, plan) {
                    (Some(reason), _) if writes => reason.clone(),
                    (_, Plan::Resolve(_)) => "Go to the next conflict".to_owned(),
                    (_, Plan::Decide(_)) => "Go to the next change not decided".to_owned(),
                    _ => "See what this does before it runs".to_owned(),
                };
                move |_, cx| studio_ui::ds::tooltip_view(title.clone(), cx)
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if writes {
                    this.finish(cx)
                } else {
                    this.next_open(cx)
                }
            }));
        let merges = matches!(plan, Plan::Merge { .. });
        let delete_refused = self.delete_refusal(cx);
        Some(
            row.child(bar)
                .child(studio_ui::ds::text::meta(progress))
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
