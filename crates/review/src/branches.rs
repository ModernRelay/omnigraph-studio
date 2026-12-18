//! Branches (spec 008): the sidebar list, switching, and the create and delete dialogs.
//!
//! Omnigraph's `GET /branches` returns names only (E9 waits on branch details), so each
//! branch's last commit comes from its own `GET /commits?branch=`, for the branches the list
//! draws: none while it is hidden, and those in view while it is shown.

mod merge;

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use editor::{Editor, EditorEvent};
use gpui::{
    AnyElement, App, Context, DismissEvent, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    Render, SharedString, Subscription, Task, UniformListScrollHandle, WeakEntity, Window,
    uniform_list,
};
use graph_client::WriteOutcome;
use graph_client::api::{BranchStartRefusalReason, CommitOutput, ErrorCode, ErrorOutput};
use graph_store::{AccessAction, AccessScope, BranchStart, GraphSession, SessionEvent};
use studio_actions::graph::{
    CreateBranch, CreateBranchAt, DeleteBranch, OpenBranch, OpenBranchHistory, ReviewBranch,
};
use studio_ui::ds::Tipped;
use studio_ui::ds::menu::{ContextMenu, ContextMenuEntry};
use studio_ui::{ds, now_micros, relative_time, short_commit_id};
use studio_workspace::{Attention, Workspace, WorkspaceEvent};
use ui::prelude::*;
use ui::right_click_menu;

use crate::view::{open_review, open_review_with};
use studio_workspace::ModalView;

/// The branch every review and merge targets.
pub const TARGET: &str = "main";

#[derive(Debug, Clone)]
struct BranchDetail {
    head: String,
    created_at: i64,
    actor: Option<String>,
    /// When the branch was made, and what from, where the server details its branches
    /// (Omnigraph 0.15, `graph_store::ServerFeature::DetailedBranchList`); `None` else.
    started: Option<(i64, Option<String>)>,
}

/// The "Branches" sidebar section.
pub struct BranchList {
    workspace: WeakEntity<Workspace>,
    session: Option<Entity<GraphSession>>,
    details: HashMap<String, BranchDetail>,
    /// The branches whose head has been asked for since it last could have moved: read, or
    /// being read. A commit to one, or a change of the list, asks again for those drawn.
    asked: HashSet<String>,
    /// Each branch's head read, by branch: a newer one takes the place of one still out.
    reads: HashMap<String, Task<()>>,
    /// Branches drawn without their head asked for, and whether a read of them is due once the
    /// frame that drew them is out ([`Self::read_drawn`]).
    unread: Vec<String>,
    unread_due: bool,
    /// The list's scroll: it draws only the rows in view.
    scroll: UniformListScrollHandle,
    /// The merges into [`TARGET`] its menu started, by graph session and branch, each until it
    /// ends: one at a time for a branch.
    merging: HashMap<(EntityId, String), Task<()>>,
    /// How many rows the list has built, for the test that it builds only those in view.
    #[cfg(test)]
    rows_drawn: usize,
    _workspace_subscription: Option<Subscription>,
    _session_subscription: Option<Subscription>,
}

impl BranchList {
    /// `session` is the workspace's session when the list is created; later sessions arrive
    /// through [`WorkspaceEvent::SessionChanged`].
    pub fn new(
        workspace: WeakEntity<Workspace>,
        session: Option<Entity<GraphSession>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            workspace: workspace.clone(),
            session: None,
            details: HashMap::new(),
            asked: HashSet::new(),
            reads: HashMap::new(),
            unread: Vec::new(),
            unread_due: false,
            scroll: UniformListScrollHandle::new(),
            merging: HashMap::new(),
            #[cfg(test)]
            rows_drawn: 0,
            _workspace_subscription: None,
            _session_subscription: None,
        };
        if let Some(workspace) = workspace.upgrade() {
            this._workspace_subscription = Some(cx.subscribe_in(
                &workspace,
                window,
                |this, workspace, event: &WorkspaceEvent, _, cx| match event {
                    WorkspaceEvent::SessionChanged => {
                        this.watch(workspace.read(cx).session().cloned(), cx)
                    }
                    WorkspaceEvent::ActiveItemChanged => cx.notify(),
                },
            ));
        }
        this.watch(session, cx);
        this
    }

    fn watch(&mut self, session: Option<Entity<GraphSession>>, cx: &mut Context<Self>) {
        // The same graph shown again (another opened behind it): its details hold.
        if self.session.as_ref().map(Entity::entity_id) == session.as_ref().map(Entity::entity_id) {
            return;
        }
        self._session_subscription = session.as_ref().map(|session| {
            cx.subscribe(
                session,
                |this, session, event: &SessionEvent, cx| match event {
                    SessionEvent::BranchesChanged => this.branches_changed(&session, cx),
                    // The session forgot the branch's head: a read still out answers for before.
                    SessionEvent::Committed { branch } => {
                        this.asked.remove(branch);
                        this.reads.remove(branch);
                        cx.notify();
                    }
                    SessionEvent::BranchChanged => cx.notify(),
                    _ => {}
                },
            )
        });
        self.session = session;
        // The details shown and the reads still out are the previous graph's: a read landing
        // after the switch would name its heads on this graph's rows. This graph's are read
        // once its branches are drawn.
        self.details.clear();
        self.asked.clear();
        self.reads.clear();
        self.unread.clear();
        cx.notify();
    }

    /// What the panel's button asks attention for: the shown graph has a branch besides
    /// [`TARGET`], from the branch list the session reads and keeps current. The list notifies
    /// when that list changes or another graph is shown, which asks this again, and at each
    /// head it reads, so the count costs nothing however many branches there are.
    pub fn attention(&self, cx: &App) -> Option<Attention> {
        let others = self.session.as_ref()?.read(cx).branches_besides_main()?;
        (others > 0).then(|| {
            Attention::new(format!(
                "{} besides {TARGET}",
                studio_ui::plural(others, "branch", "branches")
            ))
        })
    }

    /// The branch list changed. A branch made, or deleted and made again, has another head, so
    /// those drawn are asked for again, the session answering the others from what it holds;
    /// one no longer listed is forgotten with its read.
    fn branches_changed(&mut self, session: &Entity<GraphSession>, cx: &mut Context<Self>) {
        let listed = session.read(cx).branches.loaded();
        let listed = |branch: &String| listed.is_some_and(|list| list.contains(branch));
        self.details.retain(|branch, _| listed(branch));
        self.reads.retain(|branch, _| listed(branch));
        self.asked.clear();
        cx.notify();
    }

    /// Notes the branches of `drawn` whose head is still to be asked for, to read once the
    /// frame is out: a list hidden in its dock is not drawn, so it asks for none, and a shown
    /// one only for the rows in view. Each is asked for once until it could have moved.
    fn note_drawn(&mut self, drawn: &[String], window: &mut Window, cx: &mut Context<Self>) {
        for branch in drawn {
            if !self.asked.contains(branch) && !self.unread.contains(branch) {
                self.unread.push(branch.clone());
            }
        }
        if !self.unread.is_empty() && !std::mem::replace(&mut self.unread_due, true) {
            cx.defer_in(window, |this, _, cx| {
                this.unread_due = false;
                this.read_drawn(cx);
            });
        }
    }

    /// Each drawn branch's head commit, read alone (or from a commit list the session holds:
    /// after a commit, only the branch it landed on is read again).
    fn read_drawn(&mut self, cx: &mut Context<Self>) {
        let unread = std::mem::take(&mut self.unread);
        let Some(session) = self.session.clone() else {
            return;
        };
        for branch in unread {
            if !self.asked.insert(branch.clone()) {
                continue;
            }
            let read = session.update(cx, |session, cx| session.head_commit(&branch, false, cx));
            let key = branch.clone();
            let task = cx.spawn(async move |this, cx| {
                let head = read.await;
                this.update(cx, |this, cx| {
                    let started = this.session.as_ref().and_then(|session| {
                        let detail = session.read(cx).branch_detail(&branch)?;
                        Some((detail.created_at?, detail.from.clone()))
                    });
                    match head {
                        Ok(Some(head)) => {
                            let detail = BranchDetail {
                                head: head.graph_commit_id,
                                created_at: head.created_at,
                                actor: head.actor_id,
                                started,
                            };
                            this.details.insert(branch, detail);
                        }
                        _ => {
                            this.details.remove(&branch);
                        }
                    }
                    cx.notify();
                })
                .ok();
            });
            self.reads.insert(key, task);
        }
    }

    /// Whether a merge of `branch` the menu started is out.
    fn merging(&self, branch: &str) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        self.merging
            .contains_key(&(session.entity_id(), branch.to_owned()))
    }

    /// Merges `branch` into [`TARGET`] in the background, bound to the head the list last read
    /// of it, if any ([`merge::merge_into`]). Once it ends, the heads it may have moved are read
    /// again.
    fn merge(&mut self, branch: String, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let key = (session.entity_id(), branch.clone());
        if branch == TARGET || self.merging.contains_key(&key) {
            return;
        }
        let expected = self.details.get(&branch).map(|detail| detail.head.clone());
        let workspace = self.workspace.clone();
        let task = cx.spawn({
            let key = key.clone();
            async move |this, cx| {
                let ended = merge::merge_into(
                    session.clone(),
                    workspace,
                    branch.clone(),
                    TARGET.to_owned(),
                    expected,
                    cx,
                )
                .await;
                this.update(cx, |this, cx| {
                    this.merging.remove(&key);
                    let again: &[&str] = match ended {
                        merge::Ended::Moved => &[&branch],
                        // It may have landed, and deleted the branch.
                        merge::Ended::Unknown => {
                            session.update(cx, |session, cx| session.reload_branches(cx));
                            &[&branch, TARGET]
                        }
                        merge::Ended::Known | merge::Ended::Unread => &[],
                    };
                    for branch in again {
                        session.update(cx, |session, cx| {
                            session.head_commit(branch, true, cx).detach()
                        });
                        this.asked.remove(*branch);
                        this.reads.remove(*branch);
                    }
                    cx.notify();
                })
                .ok();
            }
        });
        self.merging.insert(key, task);
        cx.notify();
    }

    fn render_branch(
        &self,
        index: usize,
        branch: String,
        current: bool,
        lit: bool,
        list: WeakEntity<Self>,
    ) -> impl IntoElement + use<> {
        let merging = self.merging(&branch);
        let detail = self.details.get(&branch).map(|d| {
            let actor = d.actor.clone().unwrap_or_else(|| "unknown actor".into());
            let now = now_micros();
            let when = relative_time(d.created_at, now);
            let started = match &d.started {
                Some((at, Some(from))) => {
                    format!(" · made {} from {from}", relative_time(*at, now))
                }
                Some((at, None)) => format!(" · made {}", relative_time(*at, now)),
                None => String::new(),
            };
            (
                when.clone(),
                format!(
                    "Head {} · {actor} · {when}{started}",
                    short_commit_id(&d.head)
                ),
            )
        });
        let session = self.session.clone();
        let workspace = self.workspace.clone();
        let name = branch.clone();
        let is_target = branch == TARGET;
        right_click_menu(("branch-menu", index))
            .trigger({
                let session = session.clone();
                move |_, _, _| {
                    let (when, tooltip) = detail.clone().unzip();
                    // Opening a branch leaves the window on the one it reads; moving the window
                    // is Switch, shown in the row's place for actions while it is hovered, the
                    // top bar's popover or the row's menu (spec 020).
                    let end = h_flex()
                        .gap(px(studio_ui::ds::space::XS))
                        .children(when.map(studio_ui::ds::sidebar_count))
                        .map(|end| {
                            if merging {
                                end.child(studio_ui::ds::spinner()).child(
                                    studio_ui::ds::text::meta(format!("Merging into {TARGET}…")),
                                )
                            } else if current {
                                end.child(studio_ui::ds::text::meta("current"))
                            } else {
                                end
                            }
                        });
                    let row = studio_ui::ds::SidebarRow::new(("branch", index), name.clone())
                        .icon(IconName::GitBranch)
                        .selected(lit)
                        .end(end)
                        .when(!current && !merging, |row| {
                            let session = session.clone();
                            let name = name.clone();
                            row.actions(
                                studio_ui::ds::row_action_button(("switch", index), "Switch")
                                    .tip(studio_ui::ds::tooltip("Read and edit this branch"))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(session) = &session {
                                            session
                                                .update(cx, |s, cx| s.set_branch(name.clone(), cx));
                                        }
                                    }),
                            )
                        });
                    let row = match tooltip {
                        Some(tooltip) => row.tip(studio_ui::ds::tooltip(tooltip)),
                        None => row,
                    };
                    row.on_click({
                        let name = name.clone();
                        move |event, window, cx| {
                            window.dispatch_action(
                                Box::new(OpenBranch {
                                    branch: name.clone(),
                                    preview: !studio_ui::ds::keeps_tab(event, cx),
                                }),
                                cx,
                            )
                        }
                    })
                }
            })
            .menu(move |window, cx| {
                let session = session.clone();
                let workspace = workspace.clone();
                let list = list.clone();
                let name = branch.clone();
                // What the credential may do with the branch is read as its menu opens (once,
                // until a 403 or a new token); until the answer lands, Delete is offered and the
                // server decides. A merge is judged with its target, which the review reads.
                // A merge whose outcome nobody knows is settled by the review, which reads the
                // target's history, never by merging again (constitution III).
                let (delete_refused, merge_refused) = match &session {
                    Some(session) => session.update(cx, |session, cx| {
                        let own = AccessScope::branch(&name);
                        session.read_access(own.clone(), cx);
                        let unsettled = session
                            .newest_merge(&name, TARGET)
                            .is_some_and(|entry| entry.merge_may_land());
                        (
                            session.refusal(AccessAction::BranchDelete, &own),
                            session
                                .refusal(
                                    AccessAction::BranchMerge,
                                    &AccessScope::branch_into(&name, TARGET),
                                )
                                .or_else(|| {
                                    unsettled.then(|| {
                                        "The last merge's outcome is unknown; open the review \
                                         to check it"
                                            .to_owned()
                                    })
                                }),
                        )
                    }),
                    None => (None, None),
                };
                let merging = list
                    .upgrade()
                    .is_some_and(|list| list.read(cx).merging(&name));
                ContextMenu::build(window, cx, move |menu, _, _| {
                    let switch = {
                        let session = session.clone();
                        let name = name.clone();
                        move |_: &mut Window, cx: &mut App| {
                            if let Some(session) = &session {
                                session.update(cx, |s, cx| s.set_branch(name.clone(), cx));
                            }
                        }
                    };
                    let review = {
                        let workspace = workspace.clone();
                        let name = name.clone();
                        move |window: &mut Window, cx: &mut App| {
                            workspace
                                .update(cx, |w, cx| {
                                    open_review(w, name.clone(), TARGET.into(), window, cx)
                                })
                                .ok();
                        }
                    };
                    // At once, in the background: no review opens (spec 008).
                    let merge = {
                        let list = list.clone();
                        let name = name.clone();
                        move |_: &mut Window, cx: &mut App| {
                            list.update(cx, |list, cx| list.merge(name.clone(), cx))
                                .ok();
                        }
                    };
                    let delete = {
                        let workspace = workspace.clone();
                        let session = session.clone();
                        let name = name.clone();
                        move |window: &mut Window, cx: &mut App| {
                            let Some(session) = session.clone() else {
                                return;
                            };
                            workspace
                                .update(cx, |w, cx| {
                                    w.toggle_modal(window, cx, |window, cx| {
                                        DeleteBranchModal::new(session, name.clone(), window, cx)
                                    })
                                })
                                .ok();
                        }
                    };
                    menu.header(name.clone())
                        .entry("Switch to this branch", None, switch)
                        // A menu entry has no tooltip: a disabled one says why in its label.
                        .item(
                            ContextMenuEntry::new(if is_target {
                                format!("Review against {TARGET} (this is {TARGET})")
                            } else {
                                format!("Review against {TARGET}")
                            })
                            .disabled(is_target)
                            .handler(review),
                        )
                        .item(
                            ContextMenuEntry::new(match &merge_refused {
                                _ if is_target => format!("Merge into {TARGET} (this is {TARGET})"),
                                _ if merging => format!("Merge into {TARGET} (merging now)"),
                                Some(reason) => format!("Merge into {TARGET} ({})", aside(reason)),
                                None => format!("Merge into {TARGET}"),
                            })
                            .disabled(is_target || merging || merge_refused.is_some())
                            .handler(merge),
                        )
                        .separator()
                        .item(
                            ContextMenuEntry::new(match &delete_refused {
                                _ if is_target => format!("Delete ({TARGET} cannot be deleted)"),
                                Some(reason) => format!("Delete ({})", aside(reason)),
                                None => "Delete…".to_owned(),
                            })
                            .icon(IconName::Trash)
                            .disabled(is_target || delete_refused.is_some())
                            .handler(delete),
                        )
                })
            })
    }
}

impl BranchList {
    /// The "New branch…" row, after the branches.
    fn render_new_branch(current: &str) -> studio_ui::ds::SidebarRow {
        let current = current.to_owned();
        studio_ui::ds::SidebarRow::new("new-branch", "New branch…")
            .muted(true)
            .icon(IconName::Plus)
            .tip_fn(move |_, cx| {
                studio_ui::ds::tooltip_with_meta(
                    format!("New branch from {current}"),
                    Some(&CreateBranch),
                    format!("omnigraph branch create <name> --from {current}"),
                    cx,
                )
            })
            .on_click(|_, window, cx| window.dispatch_action(Box::new(CreateBranch), cx))
    }

    /// The rows in `range` of the list: the branches it reaches, each with its right-click menu
    /// (built only when it opens), then "New branch…" after the last. The heads of the branches
    /// drawn are read after the frame ([`Self::note_drawn`]).
    fn render_rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        #[cfg(test)]
        {
            self.rows_drawn += range.len();
        }
        let Some(session) = self.session.clone() else {
            return Vec::new();
        };
        let session = session.read(cx);
        let Some(branches) = session.branches.loaded() else {
            return Vec::new();
        };
        let current = session.branch.as_str();
        // The branch the active tab shows is the lit row; the one the window reads says so.
        let active = self
            .workspace
            .upgrade()
            .and_then(|workspace| workspace.read(cx).active_item()?.thing(cx))
            .and_then(|thing| match thing {
                studio_actions::Thing::Branch(branch) => Some(branch),
                _ => None,
            });
        let list = cx.entity().downgrade();
        let rows = range
            .clone()
            .map(|index| match branches.get(index) {
                Some(branch) => self
                    .render_branch(
                        index,
                        branch.clone(),
                        *branch == current,
                        active.as_deref() == Some(branch.as_str()),
                        list.clone(),
                    )
                    .into_any_element(),
                None => Self::render_new_branch(current).into_any_element(),
            })
            .collect();
        let end = range.end.min(branches.len());
        let drawn = branches[range.start.min(end)..end].to_vec();
        self.note_drawn(&drawn, window, cx);
        rows
    }
}

impl Render for BranchList {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(session) = self.session.clone() else {
            return v_flex().into_any_element();
        };
        let s = session.read(cx);
        let rows = s.branches.loaded().map(|branches| branches.len() + 1);
        let failed = match &s.branches {
            graph_store::Loadable::Failed(error) => Some(error.clone()),
            _ => None,
        };
        let current = s.branch.clone();
        // Every branch is a row of a list that draws only the rows in view, as a graph can have
        // thousands; "New branch…" is the row after the last.
        if let Some(rows) = rows {
            return uniform_list(
                "branch-rows",
                rows,
                cx.processor(|this, range: Range<usize>, window, cx| {
                    this.render_rows(range, window, cx)
                }),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .pb(px(ds::space::MD))
            .into_any_element();
        }
        let note = match failed {
            Some(error) => div()
                .px(px(ds::space::MD))
                .child(studio_ui::ds::text::error_note(format!(
                    "Branches could not be read: {error}"
                ))),
            None => studio_ui::ds::sidebar_note("Reading branches…"),
        };
        v_flex()
            .w_full()
            .child(note)
            .child(Self::render_new_branch(&current))
            .into_any_element()
    }
}

/// A refusal as a disabled menu entry's aside: "Delete (your credential may not delete fix)".
fn aside(reason: &str) -> String {
    let mut chars = reason.chars();
    chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

// ---- dialogs ----

fn field(editor: &Entity<Editor>, cx: &App) -> Div {
    studio_ui::ds::field_frame(false, cx).child(studio_ui::ds::field_input(editor.clone()))
}

/// Where the new branch starts, as the dialog shows it.
enum Start {
    /// The current branch's head.
    Head(String),
    /// A published commit, read as the dialog opens to say who made it and when.
    Commit { id: String, read: CommitRead },
}

enum CommitRead {
    Reading,
    Read(CommitOutput),
    /// Not read (a token whose read grant names branches is refused commits by id): the commit
    /// is named by its id alone, and the server still decides.
    Failed,
}

/// "New branch": a name, then the branch is created where it starts and switched to: the
/// current branch's head, or a published commit (History's "New branch here").
pub struct CreateBranchModal {
    session: Entity<GraphSession>,
    start: Start,
    name: Entity<Editor>,
    error: Option<SharedString>,
    /// Why the server would not start a branch at the commit. It is the commit's, not the
    /// name's, so it stays while the name changes, and Create with it: another name would be
    /// refused the same.
    refused_start: Option<SharedString>,
    running: bool,
    focus_handle: FocusHandle,
    _read: Option<Task<()>>,
    _task: Option<Task<()>>,
    _subscription: Subscription,
}

impl EventEmitter<DismissEvent> for CreateBranchModal {}

impl ModalView for CreateBranchModal {
    /// A write still running keeps the dialog open: its outcome shows here.
    fn on_before_dismiss(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        !self.running
    }
}

impl Focusable for CreateBranchModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.name.focus_handle(cx)
    }
}

impl CreateBranchModal {
    /// At the current branch's head.
    pub fn new(session: Entity<GraphSession>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let from = session.read(cx).branch.clone();
        Self::starting(session, Start::Head(from), window, cx)
    }

    /// At a published commit, which is read for who made it and when.
    pub fn at_commit(
        session: Entity<GraphSession>,
        commit_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let read = session.update(cx, |session, cx| session.commit(&commit_id, cx));
        let start = Start::Commit {
            id: commit_id,
            read: CommitRead::Reading,
        };
        let mut this = Self::starting(session, start, window, cx);
        this._read = Some(cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| {
                if let Start::Commit { read: shown, .. } = &mut this.start {
                    *shown = read.map_or(CommitRead::Failed, CommitRead::Read);
                }
                cx.notify();
            })
            .ok();
        }));
        this
    }

    fn starting(
        session: Entity<GraphSession>,
        start: Start,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Branch name, for example fix-titles", window, cx);
            editor
        });
        let subscription = cx.subscribe(&name, |this, _, event: &EditorEvent, cx| {
            if let EditorEvent::BufferEdited = event {
                this.error = None;
                cx.notify();
            }
        });
        Self {
            session,
            start,
            name,
            error: None,
            refused_start: None,
            running: false,
            focus_handle: cx.focus_handle(),
            _read: None,
            _task: None,
            _subscription: subscription,
        }
    }

    fn branch_start(&self) -> BranchStart {
        match &self.start {
            Start::Head(branch) => BranchStart::Head(branch.clone()),
            Start::Commit { id, .. } => BranchStart::Commit(id.clone()),
        }
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        if self.running || self.refused_start.is_some() {
            return;
        }
        let name = self.name.read(cx).text(cx).trim().to_owned();
        if name.is_empty() {
            self.error = Some("Enter a name for the branch.".into());
            cx.notify();
            return;
        }
        self.running = true;
        let start = self.branch_start();
        let task = self
            .session
            .update(cx, |s, cx| s.create_branch(name.clone(), start, cx));
        self._task = Some(cx.spawn(async move |this, cx| {
            let outcome = task.await;
            this.update(cx, |this, cx| {
                this.running = false;
                match outcome {
                    WriteOutcome::Committed(_) => {
                        this.session.update(cx, |s, cx| s.set_branch(name, cx));
                        cx.emit(DismissEvent);
                    }
                    WriteOutcome::Refused(error) => {
                        let asked = match &this.start {
                            Start::Commit { id, .. } => Some(id.as_str()),
                            Start::Head(_) => None,
                        };
                        match start_refusal_notice(&error.body, asked) {
                            Some(notice) => this.refused_start = Some(notice.into()),
                            None => {
                                this.error = Some(format!("Not created: {}", error.reason()).into())
                            }
                        }
                    }
                    WriteOutcome::NotSent { reason } => {
                        this.error = Some(format!("Not created: {reason}").into())
                    }
                    WriteOutcome::Unknown { .. } => {
                        this.error = Some(
                            "The outcome is unknown. Check the branch list before trying again."
                                .into(),
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

/// Why the server would not start a branch at a commit, in plain words, with what to do
/// instead; nothing was created. `None` when the refusal is not of the start (a name taken, a
/// policy), which reads as any other refusal. `asked` is the commit the dialog asked to start
/// at: a cleanup's release of it is answered `snapshot_released` with no commit named
/// (Omnigraph 0.18.0 and later; earlier servers answered `not_retained`). A reason this build
/// does not know reads as the server's own message.
fn start_refusal_notice(error: &ErrorOutput, asked: Option<&str>) -> Option<String> {
    let Some(refusal) = &error.branch_start_refusal else {
        return match (error.code, asked) {
            (Some(ErrorCode::SnapshotReleased), Some(commit)) => Some(format!(
                "Not created: cleanup no longer keeps the graph as it was at {}. Start the \
                 branch at a newer commit.",
                short_commit_id(commit)
            )),
            _ => None,
        };
    };
    let message = &error.error;
    let commit = short_commit_id(&refusal.graph_commit_id);
    Some(match refusal.reason {
        BranchStartRefusalReason::NotRetained => format!(
            "Not created: cleanup no longer keeps {} as it was at {commit}. Start the branch at \
             a newer commit.",
            refusal.type_name.as_deref().unwrap_or("the graph")
        ),
        BranchStartRefusalReason::SchemaChanged => format!(
            "Not created: {commit} was written under an earlier schema. Start the branch at a \
             commit made since the schema last changed."
        ),
        BranchStartRefusalReason::EarlierStorageFormat => format!(
            "Not created: {commit} was written before the graph's storage was upgraded. Start \
             the branch at a commit made since the upgrade."
        ),
        BranchStartRefusalReason::BranchDeleted => format!(
            "Not created: {}, the branch that wrote {commit}, was deleted. Start the branch at a \
             commit of a branch that still exists.",
            refusal.branch.as_deref().unwrap_or("the branch")
        ),
        BranchStartRefusalReason::UnpublishedCommit => format!(
            "Not created: {commit} is not published yet. A branch can start at it once it is \
             published."
        ),
        BranchStartRefusalReason::UnattachedSnapshot => format!(
            "Not created: {commit} is an unattached snapshot, which never joins a branch's \
             history."
        ),
        BranchStartRefusalReason::Unknown | BranchStartRefusalReason::Other => {
            format!("Not created: {message}")
        }
    })
}

impl Render for CreateBranchModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.name.read(cx).text(cx);
        let name = if name.trim().is_empty() {
            "<name>"
        } else {
            name.trim()
        };
        // A commit start is headed by its short id, then who made it and when, as History
        // shows a commit; the line keeps its place while the commit is read.
        let (title, about, cli) = match &self.start {
            Start::Head(from) => (
                format!("New branch from {from}"),
                None,
                format!("omnigraph branch create {name} --from {from}"),
            ),
            Start::Commit { id, read } => {
                let about = match read {
                    CommitRead::Reading => "Reading the commit…".to_owned(),
                    CommitRead::Read(commit) => format!(
                        "{} · {}",
                        commit.actor_id.as_deref().unwrap_or("—"),
                        relative_time(commit.created_at, now_micros())
                    ),
                    CommitRead::Failed => {
                        "Who made the commit, and when, could not be read.".to_owned()
                    }
                };
                (
                    format!("New branch at {}", short_commit_id(id)),
                    Some(SharedString::from(about)),
                    format!("omnigraph branch create {name} --from-commit {id}"),
                )
            }
        };
        let refused = self.refused_start.is_some();
        ds::modal(cx)
            .key_context("CreateBranchModal")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_action(cx.listener(|this, _: &menu::Confirm, _, cx| this.create(cx)))
            .child(
                ds::ModalHeader::new(title)
                    .description(about)
                    .on_close(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            )
            .child(
                ds::modal_body()
                    .child(field(&self.name, cx))
                    .child(studio_ui::ds::text::meta(cli).buffer_font(cx))
                    .children(self.error.clone().map(studio_ui::ds::text::error))
                    .children(self.refused_start.clone().map(studio_ui::ds::text::error)),
            )
            .child(
                ds::modal_footer(cx)
                    .child(
                        ds::cancel_button("cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                    )
                    .child(
                        ds::action_button(
                            "create",
                            if self.running {
                                "Creating…"
                            } else {
                                "Create"
                            },
                        )
                        .disabled(self.running || refused)
                        .when(refused, |button| {
                            button.tip(studio_ui::ds::tooltip(
                                "A branch cannot start at this commit",
                            ))
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                    ),
            )
    }
}

/// What deleting a branch would lose, read from its merge base with [`TARGET`] when the
/// dialog opens.
#[derive(Debug, Clone, PartialEq)]
enum Holds {
    Reading,
    /// Its head is in the target: deleting it loses no commit.
    Merged,
    /// It has commits the target does not.
    Unmerged,
    /// The check could not be read: treated as unmerged.
    Unknown(String),
}

/// "Delete branch" (constitution IV). The dialog says first what deleting loses: nothing, for a
/// branch whose every commit is already in `main`; for one with commits only it holds, or one
/// the check could not read, those commits, which Studio cannot bring back. Either way ↵ or
/// Delete deletes it. `main` cannot be deleted.
pub struct DeleteBranchModal {
    session: Entity<GraphSession>,
    branch: String,
    holds: Holds,
    error: Option<SharedString>,
    running: bool,
    focus_handle: FocusHandle,
    _check: Task<()>,
    _task: Option<Task<()>>,
}

impl EventEmitter<DismissEvent> for DeleteBranchModal {}

impl ModalView for DeleteBranchModal {
    /// A write still running keeps the dialog open: its outcome shows here.
    fn on_before_dismiss(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        !self.running
    }
}

impl Focusable for DeleteBranchModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl DeleteBranchModal {
    pub fn new(
        session: Entity<GraphSession>,
        branch: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let read = session.update(cx, |session, cx| session.merge_base(&branch, TARGET, cx));
        let check = cx.spawn_in(window, async move |this, cx| {
            let holds = match read.await {
                Ok(base) if base.merge_base.graph_commit_id == base.source_commit_id => {
                    Holds::Merged
                }
                Ok(_) => Holds::Unmerged,
                Err(error) => Holds::Unknown(error.to_string()),
            };
            this.update(cx, |this, cx| {
                this.holds = holds;
                cx.notify();
            })
            .ok();
        });
        Self {
            session,
            branch,
            holds: Holds::Reading,
            error: None,
            running: false,
            focus_handle: cx.focus_handle(),
            _check: check,
            _task: None,
        }
    }

    /// Whether Delete may run: once the dialog has said what deleting loses, and never `main`.
    fn ready(&self) -> bool {
        self.branch != TARGET && self.holds != Holds::Reading
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        if self.running || !self.ready() {
            return;
        }
        self.running = true;
        self.error = None;
        let branch = self.branch.clone();
        // Merged when the dialog opened, and asked again now: a commit landed on the branch
        // meanwhile is the branch's alone, so nothing is sent and the dialog says what deleting
        // now loses; ↵ again deletes it.
        let recheck = matches!(self.holds, Holds::Merged).then(|| {
            self.session
                .update(cx, |session, cx| session.merge_base(&branch, TARGET, cx))
        });
        self._task =
            Some(cx.spawn(async move |this, cx| {
                if let Some(read) = recheck {
                    let holds = match read.await {
                        Ok(base) if base.merge_base.graph_commit_id == base.source_commit_id => {
                            Holds::Merged
                        }
                        Ok(_) => Holds::Unmerged,
                        Err(error) => Holds::Unknown(error.to_string()),
                    };
                    if !matches!(holds, Holds::Merged) {
                        this.update(cx, |this, cx| {
                            this.running = false;
                            this.error = Some(
                                match &holds {
                                    Holds::Unknown(error) => format!(
                                        "Not deleted: Studio could not check {} again ({}).",
                                        this.branch,
                                        studio_ui::clause(&error.to_string())
                                    ),
                                    _ => format!(
                                        "Not deleted: {} has a commit {TARGET} does not since \
                                         this opened.",
                                        this.branch
                                    ),
                                }
                                .into(),
                            );
                            this.holds = holds;
                            cx.notify();
                        })
                        .ok();
                        return;
                    }
                }
                let Ok(task) = this.update(cx, |this, cx| {
                    this.session.update(cx, |s, cx| s.delete_branch(branch, cx))
                }) else {
                    return;
                };
                let outcome = task.await;
                this.update(cx, |this, cx| {
                    this.running = false;
                    match outcome {
                        WriteOutcome::Committed(_) => cx.emit(DismissEvent),
                        WriteOutcome::Refused(error) => {
                            this.error = Some(format!("Not deleted: {}", error.reason()).into())
                        }
                        WriteOutcome::NotSent { reason } => {
                            this.error = Some(format!("Not deleted: {reason}").into())
                        }
                        WriteOutcome::Unknown { .. } => this.error = Some(
                            "The outcome is unknown. Check the branch list before trying again."
                                .into(),
                        ),
                    }
                    cx.notify();
                })
                .ok();
            }));
        cx.notify();
    }
}

impl DeleteBranchModal {
    /// What deleting the branch loses, and, when that is commits, that they cannot be brought
    /// back (constitution IV).
    fn description(&self) -> String {
        let branch = &self.branch;
        match &self.holds {
            Holds::Reading => format!("Checking whether {branch} is merged into {TARGET}…"),
            Holds::Merged => {
                format!("Everything on {branch} is in {TARGET}, so deleting it loses nothing.")
            }
            Holds::Unmerged => format!(
                "{branch} has commits that are not in {TARGET}. Deleting it loses them, and \
                 this cannot be undone."
            ),
            Holds::Unknown(error) => format!(
                "Studio could not tell whether {branch} is merged into {TARGET} ({error}). \
                 Deleting it may lose commits, and this cannot be undone."
            ),
        }
    }
}

impl Render for DeleteBranchModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.ready();
        let what = self.description();
        let branch = &self.branch;
        let cli = format!("omnigraph branch delete {branch}");
        let running = self.running;
        ds::modal(cx)
            .key_context("DeleteBranchModal")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_action(cx.listener(|this, _: &menu::Confirm, _, cx| this.delete(cx)))
            // What it loses is the description; the body holds only why it was not deleted.
            .child(
                ds::ModalHeader::new(format!("Delete {branch}?"))
                    .description(SharedString::from(what))
                    .meta(ds::write_target(
                        self.session.read(cx).write_scope(branch, cx),
                        cx,
                    ))
                    .close_disabled(running)
                    .on_close(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            )
            .when_some(self.error.clone(), |dialog, error| {
                dialog.child(ds::modal_body().child(studio_ui::ds::text::error(error)))
            })
            .child(
                ds::modal_footer(cx)
                    .child(
                        ds::cancel_button("cancel")
                            .disabled(running)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                    )
                    .child(
                        ds::action_button(
                            "delete",
                            if self.running {
                                "Deleting…"
                            } else {
                                "Delete"
                            },
                        )
                        .variant(ds::Variant::Destructive)
                        .disabled(!ready || self.running)
                        .key_binding(ui::KeyBinding::for_action(&menu::Confirm, cx))
                        .tip_fn(move |_, cx| {
                            studio_ui::ds::tooltip_with_meta(
                                "Delete the branch",
                                None,
                                cli.clone(),
                                cx,
                            )
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.delete(cx))),
                    ),
            )
    }
}

/// Registers the branch actions on a workspace.
pub fn register(workspace: &mut Workspace) {
    // The review is where a branch is read before it merges, or merged in part (spec 008).
    workspace.register_action(|workspace, _: &ReviewBranch, window, cx| {
        let Some(session) = workspace.session() else {
            return;
        };
        let branch = session.read(cx).branch.clone();
        open_review(workspace, branch, TARGET.into(), window, cx);
    });
    workspace.register_action(|workspace, action: &OpenBranch, window, cx| {
        if action.branch == TARGET {
            window.dispatch_action(
                Box::new(OpenBranchHistory {
                    branch: action.branch.clone(),
                    preview: action.preview,
                }),
                cx,
            );
            return;
        }
        // A branch the graph does not have declines, rather than opening a review that cannot
        // be read (agent stress test, 2026-12-17).
        let (branch, preview) = (action.branch.clone(), action.preview);
        workspace.open_with_branch(branch.clone(), window, cx, move |workspace, window, cx| {
            open_review_with(workspace, branch, TARGET.into(), preview, window, cx)
        });
    });
    workspace.register_action(|workspace, _: &CreateBranch, window, cx| {
        let Some(session) = workspace.session().cloned() else {
            return;
        };
        workspace.toggle_modal(window, cx, |window, cx| {
            CreateBranchModal::new(session, window, cx)
        });
    });
    // A start at a commit replaces whatever dialog is open, rather than closing one.
    workspace.register_action(|workspace, action: &CreateBranchAt, window, cx| {
        let Some(session) = workspace.session().cloned() else {
            return;
        };
        let commit = action.commit_id.clone();
        workspace.show_modal(window, cx, |window, cx| {
            CreateBranchModal::at_commit(session, commit, window, cx)
        });
    });
    // Not registered while the credential may not delete the window's branch, so the palette
    // does not offer it (constitution VIII).
    workspace.register_action_when(
        |workspace, cx| {
            workspace.session().is_none_or(|session| {
                let session = session.read(cx);
                let own = AccessScope::branch(&session.branch);
                session.refusal(AccessAction::BranchDelete, &own).is_none()
            })
        },
        delete_current,
    );
}

/// Deletes the window's branch, after the dialog asks.
fn delete_current(
    workspace: &mut Workspace,
    _: &DeleteBranch,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(session) = workspace.session().cloned() else {
        return;
    };
    let branch = session.read(cx).branch.clone();
    if branch == TARGET {
        workspace.show_toast(
            studio_workspace::ToastKind::Info,
            format!("{TARGET} cannot be deleted. Switch to another branch first."),
            cx,
        );
        return;
    }
    workspace.toggle_modal(window, cx, |window, cx| {
        DeleteBranchModal::new(session, branch, window, cx)
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::view::tests::fake_server;

    /// The branches whose head was asked for, sorted: the reads go out together, in no set order.
    fn heads_asked(asked: &std::sync::Mutex<Vec<String>>) -> Vec<String> {
        let mut heads: Vec<String> = asked
            .lock()
            .unwrap()
            .iter()
            .filter_map(|request| {
                let (path, rest) = request.split_once('?')?;
                if !path.ends_with("/commits") {
                    return None;
                }
                let query = rest.split(' ').next()?;
                query
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("branch="))
                    .map(str::to_owned)
            })
            .collect();
        heads.sort();
        heads
    }

    /// The Branches button in the status bar carries a dot while the shown graph has a branch
    /// besides main, from the branch list the session reads anyway: none with main alone, one
    /// once a branch is made, and none again once it is gone. Its tooltip counts them.
    #[gpui::test]
    async fn the_branches_button_marks_a_branch_besides_main(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            cx.set_global(studio_settings::StudioSettings::default());
            crate::init(cx);
        });
        let listed = std::sync::Arc::new(std::sync::Mutex::new(vec!["main".to_owned()]));
        let served = listed.clone();
        let (session, asked) = fake_server(
            move |path, _, _| {
                if path.ends_with("/branches") {
                    (200, json!({ "branches": *served.lock().unwrap() }))
                } else {
                    (404, json!({ "error": "not here" }))
                }
            },
            cx,
        );
        cx.run_until_parked();
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.set_session(session.clone(), window, cx)
        });
        cx.run_until_parked();
        // The button's id says whether it is lit; the dot is the same either way.
        let dotted = |cx: &mut gpui::VisualTestContext| {
            [
                "panel-button-branches-0-indicator",
                "panel-button-branches-1-indicator",
            ]
            .into_iter()
            .any(|dot| cx.debug_bounds(dot).is_some())
        };
        let branch_lists = |asked: &std::sync::Mutex<Vec<String>>| {
            asked
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.contains("/branches"))
                .count()
        };
        let reads = branch_lists(&asked);
        assert!(reads > 0, "the session read its branch list");
        assert!(!dotted(cx), "main alone: no dot");

        listed.lock().unwrap().push("feature".into());
        session.update(cx, |session, cx| session.reload_branches(cx));
        cx.run_until_parked();
        assert!(dotted(cx), "a branch besides main");
        // What its tooltip says under the title.
        let held = session.clone();
        let reason = workspace.update_in(cx, |_, window, cx| {
            let list =
                cx.new(|cx| BranchList::new(WeakEntity::new_invalid(), Some(held), window, cx));
            list.read(cx).attention(cx).map(|a| a.reason)
        });
        assert_eq!(reason.as_deref(), Some("1 branch besides main"));
        assert_eq!(
            branch_lists(&asked),
            reads + 1,
            "the mark asked the server nothing of its own"
        );

        listed.lock().unwrap().retain(|branch| branch == TARGET);
        session.update(cx, |session, cx| session.reload_branches(cx));
        cx.run_until_parked();
        assert!(!dotted(cx), "the branch is gone");
    }

    /// A branch the graph does not have declines, with the branches it has, and opens no review
    /// that cannot be read; a branch made a moment ago elsewhere (by the CLI, an agent), which
    /// the list Studio holds does not have yet, is asked of the server and opens (agent stress
    /// test, 2026-12-17: a review of a branch that did not exist opened to say 404).
    #[gpui::test]
    async fn a_branch_the_graph_does_not_have_declines(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            cx.set_global(studio_settings::StudioSettings::default());
            crate::init(cx);
        });
        let listed = std::sync::Arc::new(std::sync::Mutex::new(vec!["main".to_owned()]));
        let served = listed.clone();
        let (session, _asked) = fake_server(
            move |path, _, _| {
                if path.ends_with("/branches") {
                    (200, json!({ "branches": *served.lock().unwrap() }))
                } else {
                    (404, json!({ "error": "not here" }))
                }
            },
            cx,
        );
        cx.run_until_parked();
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.start_with_no_saved_tabs();
            workspace.set_session(session.clone(), window, cx)
        });
        cx.run_until_parked();
        // As a program's call runs it: held while the server is asked, then its decline, if any.
        let open = |branch: &str, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| studio_actions::registry::listen(cx));
            let branch = branch.to_owned();
            workspace.update_in(cx, |_, window, cx| {
                window.dispatch_action(
                    Box::new(OpenBranch {
                        branch,
                        preview: false,
                    }),
                    cx,
                )
            });
            let held = cx.update(|_, cx| studio_actions::registry::held(cx));
            assert_eq!(
                held.len(),
                1,
                "the call is held while the server is asked: {held:?}"
            );
            cx.run_until_parked();
            assert!(
                cx.update(|_, cx| studio_actions::registry::held(cx))
                    .is_empty(),
                "let go once it answered"
            );
            cx.update(|_, cx| studio_actions::registry::declined(cx))
        };
        let tabs = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |workspace, _| workspace.all_items().count())
        };

        // Made on the server after Studio read its list.
        listed.lock().unwrap().push("made-elsewhere".into());
        assert_eq!(open("made-elsewhere", cx), None);
        assert_eq!(tabs(cx), 1, "its review opens");

        let declined = open("nope", cx);
        assert_eq!(
            declined.as_deref(),
            Some("knowledge has no branch nope. Its branches: main, made-elsewhere.")
        );
        assert_eq!(tabs(cx), 1, "no review opens for it");
    }

    /// The sidebar's branches are a list that builds only the rows in view, however many
    /// branches the graph has: of 2,000, a dock of 320 pt builds a screenful, not every row and
    /// its menu at every frame, and reads the heads of those rows alone, once.
    #[gpui::test]
    async fn the_branch_list_builds_only_the_rows_in_view(cx: &mut gpui::TestAppContext) {
        cx.update(studio_theme::init_test);
        let names: Vec<String> = std::iter::once("main".to_owned())
            .chain((1..2_000).map(|i| format!("feature-{i:04}")))
            .collect();
        let (session, asked) = fake_server(
            move |path, _, _| {
                if path.ends_with("/branches") {
                    (200, json!({ "branches": names }))
                } else {
                    (404, json!({ "error": "not here" }))
                }
            },
            cx,
        );
        cx.run_until_parked();
        struct Dock(Entity<BranchList>);
        impl Render for Dock {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(260.)).h(px(320.)).child(self.0.clone())
            }
        }
        let (dock, cx) = cx.add_window_view(|window, cx| {
            Dock(cx.new(|cx| BranchList::new(WeakEntity::new_invalid(), Some(session), window, cx)))
        });
        cx.run_until_parked();
        let list = dock.read_with(cx, |dock, _| dock.0.clone());
        list.update(cx, |list, cx| {
            list.rows_drawn = 0;
            cx.notify();
        });
        cx.run_until_parked();
        let drawn = list.read_with(cx, |list, _| list.rows_drawn);
        assert!(drawn > 0, "the rows in view are drawn");
        assert!(drawn < 100, "{drawn} rows built of 2,001");
        // The heads read are those of the first rows, the ones in view, each once however often
        // they are drawn (`drawn` also counts the row the list measures).
        let heads = heads_asked(&asked);
        assert!(!heads.is_empty() && heads.len() <= drawn, "{heads:?}");
        let mut in_view: Vec<String> = std::iter::once("main".to_owned())
            .chain((1..heads.len()).map(|i| format!("feature-{i:04}")))
            .collect();
        in_view.sort();
        assert_eq!(heads, in_view);
    }

    /// Draws the branch list, cached, while it shows it, as a dock draws its active panel.
    struct DockStandIn {
        list: Entity<BranchList>,
        shown: bool,
    }

    impl Render for DockStandIn {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(260.)).h(px(320.)).when(self.shown, |dock| {
                dock.child(
                    gpui::AnyView::from(self.list.clone())
                        .cached(gpui::StyleRefinement::default().size_full()),
                )
            })
        }
    }

    /// A branch list hidden in its dock reads no branch's head, as the window opens or when the
    /// branches change: each read takes one of the session's read slots from what is shown.
    /// Shown, it reads each head once; a change of the list while it is hidden is read when it
    /// is shown again, the heads the session holds answered without a request.
    #[gpui::test]
    async fn a_hidden_branch_list_reads_no_heads_until_shown(cx: &mut gpui::TestAppContext) {
        cx.update(studio_theme::init_test);
        let listed = std::sync::Arc::new(std::sync::Mutex::new(vec![
            "main".to_owned(),
            "feature".to_owned(),
            "spike".to_owned(),
        ]));
        let served = listed.clone();
        let (session, asked) = fake_server(
            move |path, query, _| {
                if path.ends_with("/branches") {
                    (200, json!({ "branches": *served.lock().unwrap() }))
                } else if path.ends_with("/commits") {
                    let branch = query
                        .split('&')
                        .find_map(|pair| pair.strip_prefix("branch="))
                        .unwrap_or_default();
                    let commit = json!({ "graph_commit_id": format!("{branch}-1"), "graph_manifest_version": 1, "kind": "published", "created_at": 0, "actor_id": "act-alice" });
                    (200, json!({ "commits": [commit] }))
                } else {
                    (404, json!({ "error": "not here" }))
                }
            },
            cx,
        );
        cx.run_until_parked();
        let held = session.clone();
        let (dock, cx) = cx.add_window_view(move |window, cx| {
            let list =
                cx.new(|cx| BranchList::new(WeakEntity::new_invalid(), Some(held), window, cx));
            DockStandIn { list, shown: false }
        });
        cx.run_until_parked();
        let show = |shown: bool, cx: &mut gpui::VisualTestContext| {
            dock.update(cx, |dock, cx| {
                dock.shown = shown;
                cx.notify();
            });
            cx.run_until_parked();
        };
        assert!(heads_asked(&asked).is_empty(), "nothing read while hidden");
        session.update(cx, |session, cx| session.reload_branches(cx));
        cx.run_until_parked();
        assert!(
            heads_asked(&asked).is_empty(),
            "nor when the branches change"
        );

        show(true, cx);
        assert_eq!(heads_asked(&asked), ["feature", "main", "spike"]);
        let list = dock.read_with(cx, |dock, _| dock.list.clone());
        list.read_with(cx, |list, _| {
            assert_eq!(list.details.len(), 3, "{:?}", list.details);
            assert_eq!(list.details["feature"].head, "feature-1");
        });
        // Drawn again, nothing is read again.
        list.update(cx, |list, cx| {
            list.rows_drawn = 0;
            cx.notify();
        });
        cx.run_until_parked();
        list.read_with(cx, |list, _| assert!(list.rows_drawn > 0, "drawn again"));
        assert_eq!(heads_asked(&asked).len(), 3);

        // A branch made while the list is hidden is read when it is shown, the others from
        // the heads the session holds.
        show(false, cx);
        listed.lock().unwrap().push("late".into());
        session.update(cx, |session, cx| session.reload_branches(cx));
        cx.run_until_parked();
        assert_eq!(heads_asked(&asked).len(), 3, "nothing read while hidden");
        show(true, cx);
        assert_eq!(heads_asked(&asked), ["feature", "late", "main", "spike"]);
        list.read_with(cx, |list, _| {
            assert_eq!(list.details["late"].head, "late-1");
            assert_eq!(list.details.len(), 4);
        });
    }

    /// The details shown are the shown graph's own: a switch to another graph while the first
    /// graph's heads are still being read shows none of them, as the other graph's branches
    /// are still to be read, and the other graph's heads once they are.
    #[gpui::test]
    async fn a_switch_of_graph_shows_none_of_the_previous_graphs_details(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(studio_theme::init_test);
        // Each graph's main has its own head, by its own actor.
        let graph = |head: &'static str, listed: std::sync::Arc<std::sync::atomic::AtomicBool>| {
            move |path: &str, _: &str, _: &str| {
                if path.ends_with("/branches") {
                    if listed.load(std::sync::atomic::Ordering::SeqCst) {
                        (200, json!({ "branches": ["main"] }))
                    } else {
                        (500, json!({ "error": "not yet" }))
                    }
                } else if path.ends_with("/commits") {
                    let commit = json!({ "graph_commit_id": head, "graph_manifest_version": 1, "kind": "published", "created_at": 0, "actor_id": format!("act-{head}") });
                    (200, json!({ "commits": [commit] }))
                } else {
                    (404, json!({ "error": "not here" }))
                }
            }
        };
        let listed = |now: bool| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(now));
        let (first, _) = fake_server(graph("a1", listed(true)), cx);
        let second_listed = listed(false);
        let (second, _) = fake_server(graph("b1", second_listed.clone()), cx);
        struct Dock(Entity<BranchList>);
        impl Render for Dock {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(260.)).h(px(320.)).child(self.0.clone())
            }
        }
        let (dock, cx) = cx.add_window_view(|window, cx| {
            Dock(cx.new(|cx| {
                let mut list = BranchList::new(WeakEntity::new_invalid(), Some(first), window, cx);
                // Switched before the first graph's heads are back.
                list.watch(Some(second.clone()), cx);
                list
            }))
        });
        cx.run_until_parked();
        let list = dock.read_with(cx, |dock, _| dock.0.clone());
        list.read_with(cx, |list, _| {
            assert!(list.details.is_empty(), "{:?}", list.details)
        });

        second_listed.store(true, std::sync::atomic::Ordering::SeqCst);
        second.update(cx, |session, cx| session.reload_branches(cx));
        cx.run_until_parked();
        list.read_with(cx, |list, _| {
            let main = list.details.get("main").expect("read");
            assert_eq!(main.head, "b1");
            assert_eq!(main.actor.as_deref(), Some("act-b1"));
        });
    }

    /// Every branch is deleted with ↵, nothing typed. The dialog says first what goes: nothing
    /// for a merged branch; for one with commits only it holds, those commits and that this
    /// cannot be undone. A merged branch that took a commit of its own after the dialog opened
    /// is not deleted on that ↵: the dialog says what deleting now loses, and ↵ again deletes it.
    #[gpui::test]
    async fn every_branch_deletes_with_enter_once_the_dialog_says_what_goes(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            cx.bind_keys([gpui::KeyBinding::new("enter", menu::Confirm, None)]);
        });
        let commit = |id: &str| json!({ "graph_commit_id": id, "graph_manifest_version": 1, "kind": "published", "created_at": 0 });
        let late_reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let late = late_reads.clone();
        let (session, asked) = fake_server(
            move |path, query, _| {
                if path.ends_with("/branches/merge-base") {
                    // `feature`'s head is in main; `spike` has a commit of its own; `late` is
                    // merged when its dialog opens and has a commit of its own at the delete.
                    let late_merged = query.contains("source=late")
                        && late.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
                    let (base, head) = if query.contains("source=feature") || late_merged {
                        ("f1", "f1")
                    } else {
                        ("m1", "s1")
                    };
                    (
                        200,
                        json!({ "merge_base": commit(base), "source": "x", "source_commit_id": head, "target": "main", "target_commit_id": "m2" }),
                    )
                } else if let Some((_, branch)) = path.split_once("/branches/") {
                    // A branch delete's receipt, as the server answers it.
                    (
                        200,
                        json!({ "uri": "memory://knowledge", "name": branch, "actor_id": null }),
                    )
                } else {
                    (200, json!({ "branches": ["main", "feature", "spike"] }))
                }
            },
            cx,
        );
        let deletes = || {
            asked
                .lock()
                .unwrap()
                .iter()
                .filter(|request| {
                    request.contains("/branches/feature?")
                        || request.contains("/branches/spike?")
                        || request.contains("/branches/late?")
                })
                .count()
        };
        // ↵ in the dialog, as the person presses it.
        let enter = |modal: &Entity<DeleteBranchModal>, cx: &mut gpui::VisualTestContext| {
            modal.update_in(cx, |modal, window, cx| {
                window.focus(&modal.focus_handle(cx), cx)
            });
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
        };
        let (merged, cx) = cx.add_window_view(|window, cx| {
            DeleteBranchModal::new(session.clone(), "feature".into(), window, cx)
        });
        cx.run_until_parked();
        merged.read_with(cx, |modal, _| {
            assert_eq!(modal.holds, Holds::Merged);
            assert_eq!(
                modal.description(),
                "Everything on feature is in main, so deleting it loses nothing."
            );
        });
        enter(&merged, cx);
        assert_eq!(deletes(), 1, "deleted with ↵");
        merged.read_with(cx, |modal, _| {
            assert_eq!(modal.error, None, "the receipt settles the delete")
        });

        let (unmerged, cx) = cx.add_window_view(|window, cx| {
            DeleteBranchModal::new(session.clone(), "spike".into(), window, cx)
        });
        cx.run_until_parked();
        unmerged.read_with(cx, |modal, _| {
            assert_eq!(modal.holds, Holds::Unmerged);
            assert_eq!(
                modal.description(),
                "spike has commits that are not in main. Deleting it loses them, and this \
                 cannot be undone."
            );
        });
        enter(&unmerged, cx);
        assert_eq!(deletes(), 2, "deleted with ↵, nothing typed");

        let (late, cx) = cx.add_window_view(|window, cx| {
            DeleteBranchModal::new(session.clone(), "late".into(), window, cx)
        });
        cx.run_until_parked();
        late.read_with(cx, |modal, _| assert_eq!(modal.holds, Holds::Merged));
        enter(&late, cx);
        assert_eq!(
            deletes(),
            2,
            "a commit landed meanwhile: not on the ↵ that said it loses nothing"
        );
        late.read_with(cx, |modal, _| {
            assert_eq!(modal.holds, Holds::Unmerged);
            assert!(modal.error.is_some());
            assert!(
                modal.description().contains("this cannot be undone"),
                "{}",
                modal.description()
            );
        });
        enter(&late, cx);
        assert_eq!(deletes(), 3, "↵ again, once it says what goes");
        late.read_with(cx, |modal, _| assert_eq!(modal.error, None));
    }

    /// A branch at a commit is asked for with the commit alone, never a branch too, and the
    /// dialog names who made the commit and when. Each refusal to start there says why in
    /// words, naming the type or the branch it is about, and nothing is sent again: not by
    /// itself, and not by Create, which stays off while the name changes. A reason this build
    /// does not know reads as the server's message. A commit cleanup released is refused as
    /// `not_retained` up to Omnigraph 0.17 and as `snapshot_released` from 0.18.0, which names
    /// no commit; both say the same.
    #[gpui::test]
    async fn a_branch_at_a_commit_says_why_it_was_refused_and_is_not_sent_again(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        // What each commit's start is refused with: the reason, its detail and its status.
        let refusals = [
            ("c1", "not_retained", json!({ "type_name": "Person" }), 410),
            ("c2", "schema_changed", json!({}), 409),
            ("c3", "earlier_storage_format", json!({}), 409),
            ("c4", "branch_deleted", json!({ "branch": "spike" }), 409),
            ("c5", "unpublished_commit", json!({}), 409),
            ("c6", "unattached_snapshot", json!({}), 409),
            ("c7", "unknown", json!({}), 409),
            ("c8", "a_later_reason", json!({}), 409),
            ("ca", "snapshot_released", json!({}), 410),
        ];
        let notices = [
            "Not created: cleanup no longer keeps Person as it was at c1. Start the branch at a \
             newer commit.",
            "Not created: c2 was written under an earlier schema. Start the branch at a commit \
             made since the schema last changed.",
            "Not created: c3 was written before the graph's storage was upgraded. Start the \
             branch at a commit made since the upgrade.",
            "Not created: spike, the branch that wrote c4, was deleted. Start the branch at a \
             commit of a branch that still exists.",
            "Not created: c5 is not published yet. A branch can start at it once it is \
             published.",
            "Not created: c6 is an unattached snapshot, which never joins a branch's history.",
            "Not created: cannot start a branch at commit 'c7'",
            "Not created: cannot start a branch at commit 'c8'",
            "Not created: cleanup no longer keeps the graph as it was at ca. Start the branch at \
             a newer commit.",
        ];
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let creates = sent.clone();
        let served = refusals.clone();
        // The branches the server lists: those it made, once it makes them.
        let made = std::sync::Arc::new(std::sync::Mutex::new(vec![
            "main".to_owned(),
            "feature".to_owned(),
        ]));
        let (session, _) = fake_server(
            move |path, _, body| {
                if let Some(id) = path.rsplit_once("/commits/").map(|(_, id)| id) {
                    let commit = json!({ "graph_commit_id": id, "graph_manifest_version": 1, "kind": "published", "created_at": 0, "actor_id": "act-alice" });
                    return (200, commit);
                }
                if !path.ends_with("/branches") || body.is_empty() {
                    return (200, json!({ "branches": *made.lock().unwrap() }));
                }
                let asked: serde_json::Value = serde_json::from_str(body).unwrap();
                creates.lock().unwrap().push(asked.clone());
                let at = asked["from_commit"].as_str().unwrap_or_default().to_owned();
                match served.iter().find(|(commit, ..)| *commit == at) {
                    // A 0.18.0 server: the code alone, no refusal detail.
                    Some((_, "snapshot_released", _, status)) => (
                        *status,
                        json!({ "error": "a completed cleanup release excludes the snapshot", "code": "snapshot_released", "disposition": { "action": "fix", "effects": "none" } }),
                    ),
                    Some((commit, reason, detail, status)) => {
                        let mut refusal = json!({ "reason": reason, "graph_commit_id": commit });
                        for (key, value) in detail.as_object().unwrap() {
                            refusal[key] = value.clone();
                        }
                        let error = format!("cannot start a branch at commit '{commit}'");
                        (
                            *status,
                            json!({ "error": error, "code": "branch_start_refusal", "disposition": { "action": "fix", "effects": "none" }, "branch_start_refusal": refusal }),
                        )
                    }
                    None => {
                        let name = asked["name"].as_str().unwrap_or_default().to_owned();
                        made.lock().unwrap().push(name.clone());
                        (
                            200,
                            json!({ "uri": "u", "from": "main", "name": name, "from_commit_id": at }),
                        )
                    }
                }
            },
            cx,
        );
        for ((commit, ..), notice) in refusals.iter().zip(notices) {
            let (modal, cx) = cx.add_window_view(|window, cx| {
                CreateBranchModal::at_commit(session.clone(), (*commit).to_owned(), window, cx)
            });
            cx.run_until_parked();
            modal.update_in(cx, |modal, window, cx| {
                assert!(matches!(
                    &modal.start,
                    Start::Commit { read: CommitRead::Read(read), .. }
                        if read.actor_id.as_deref() == Some("act-alice")
                ));
                modal
                    .name
                    .update(cx, |editor, cx| editor.set_text("then", window, cx));
                modal.create(cx);
            });
            cx.run_until_parked();
            modal.update_in(cx, |modal, window, cx| {
                assert_eq!(modal.refused_start.as_deref(), Some(notice), "{commit}");
                assert_eq!(modal.error, None);
                // The refusal is the commit's: another name keeps it, and sends nothing.
                modal
                    .name
                    .update(cx, |editor, cx| editor.set_text("again", window, cx));
                modal.create(cx);
            });
            cx.run_until_parked();
            modal.read_with(cx, |modal, _| {
                assert_eq!(modal.refused_start.as_deref(), Some(notice));
                assert!(!modal.running);
            });
        }
        assert_eq!(
            sent.lock().unwrap().len(),
            refusals.len(),
            "each start was sent once"
        );

        // A start the server takes: the commit alone is sent, and the session moves there.
        let (modal, cx) = cx.add_window_view(|window, cx| {
            CreateBranchModal::at_commit(session.clone(), "c9".into(), window, cx)
        });
        cx.run_until_parked();
        modal.update_in(cx, |modal, window, cx| {
            modal
                .name
                .update(cx, |editor, cx| editor.set_text("then", window, cx));
            modal.create(cx);
        });
        cx.run_until_parked();
        assert!(
            sent.lock()
                .unwrap()
                .iter()
                .all(|asked| asked.get("from").is_none())
        );
        assert_eq!(
            sent.lock().unwrap().last(),
            Some(&json!({ "name": "then", "from_commit": "c9" }))
        );
        session.read_with(cx, |session, _| {
            assert_eq!(session.branch, "then");
            assert_eq!(session.head("then"), Some("c9"));
        });
    }
}
