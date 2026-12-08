//! A branch merged into the target from its row's menu (spec 008, "Merge from the list"): at
//! once, in the background, with no review open. The review stays the place to merge
//! selectively or to look first.
//!
//! Omnigraph's merge takes no precondition on its source (E28), so the merge is bound to the
//! head the list last read the way the review binds it to the head it reviewed: the source head
//! is read just before the merge is sent, and a branch that moved since is not merged. A
//! branch whose head the list has not read yet merges at the head that read finds.

use gpui::{AsyncApp, Entity, WeakEntity};
use graph_client::WriteOutcome;
use graph_client::api::BranchMergeOutput;
use graph_store::{AccessAction, AccessScope, GraphSession, MergeSent};
use studio_ui::short_commit_id;
use studio_workspace::{ToastKind, Workspace};

/// How a merge from the list ended, for the list to read again what it may have changed. A
/// merge sent is the session's write: its outcome is logged there, and the window toasts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ended {
    /// Not sent, because the branch's head was not the one the list read.
    Moved,
    /// Not sent, because the branch's head could not be read.
    Unread,
    /// Sent, and committed or refused.
    Known,
    /// Sent, and the answer was lost: it may or may not have landed.
    Unknown,
}

/// Merges `branch` into `target` once its head is still `expected` (when the list read one),
/// deleting the branch afterwards as the review's merge does unless the credential may not.
/// Sent once and never again (constitution III).
pub(super) async fn merge_into(
    session: Entity<GraphSession>,
    workspace: WeakEntity<Workspace>,
    branch: String,
    target: String,
    expected: Option<String>,
    cx: &mut AsyncApp,
) -> Ended {
    let toast = |kind, text: String, cx: &mut AsyncApp| {
        workspace
            .update(cx, |workspace, cx| workspace.show_toast(kind, text, cx))
            .ok();
    };
    let read = session.update(cx, |session, cx| session.merge_base(&branch, &target, cx));
    let base = match read.await {
        Ok(base) => base,
        Err(error) => {
            let text = format!(
                "{branch} was not merged: Studio could not read its head ({error}). Nothing \
                 was sent."
            );
            toast(ToastKind::Error, text, cx);
            return Ended::Unread;
        }
    };
    if let Some(expected) = expected.filter(|head| *head != base.source_commit_id) {
        let text = format!(
            "{branch} was not merged: it moved from {} to {} since the list read it. Nothing \
             was sent; merge again to take its new commits.",
            short_commit_id(&expected),
            short_commit_id(&base.source_commit_id)
        );
        toast(ToastKind::Error, text, cx);
        return Ended::Moved;
    }
    let sent = MergeSent {
        source_head: Some(base.source_commit_id),
        target_head: Some(base.target_commit_id),
    };
    let write = session.update(cx, |session, cx| {
        let delete = session
            .refusal(
                AccessAction::BranchDelete,
                &AccessScope::branch_into(&branch, &target),
            )
            .is_none();
        session.merge(branch.clone(), target.clone(), sent, delete, cx)
    });
    match write.await {
        // Nothing published, so the window toasts nothing (constitution VII); the list has no
        // surface of its own to say it, so this toast does, in the words the session logged.
        WriteOutcome::Committed(BranchMergeOutput { commit: None, .. }) => {
            let said = session.read_with(cx, |session, _| {
                session
                    .newest_merge(&branch, &target)
                    .map(|entry| entry.description.clone())
            });
            let text =
                said.unwrap_or_else(|| format!("{target} already had everything on {branch}"));
            toast(ToastKind::Info, format!("{text}. Nothing was merged."), cx);
            Ended::Known
        }
        WriteOutcome::Unknown { .. } => Ended::Unknown,
        _ => Ended::Known,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use futures::FutureExt as _;
    use futures::future::BoxFuture;
    use gpui::{AppContext as _, Entity, Render, TestAppContext, VisualTestContext};
    use serde_json::{Value, json};
    use ui::prelude::*;

    use super::super::{BranchList, TARGET};
    use crate::view::tests::fake_server_held;
    use studio_ui::short_commit_id;
    use studio_workspace::Workspace;

    type Asked = Arc<Mutex<Vec<String>>>;
    /// Requests held until the test lets them go: each is a sender the test fires.
    type Gates = Arc<
        Mutex<
            Vec<(
                String,
                futures::channel::oneshot::Sender<std::io::Result<()>>,
            )>,
        >,
    >;

    fn commit(id: &str) -> Value {
        json!({ "graph_commit_id": id, "graph_manifest_version": 1, "kind": "published", "created_at": 0, "actor_id": "act-alice" })
    }

    /// What the fake server answers besides the merge: `main`, `feature` and `fix`, each head
    /// `<branch>-1`, and a merge base of `feature` at `feature-1` over `main-1`.
    fn answer_besides(path: &str, query: &str) -> (u16, Value) {
        if path.ends_with("/branches") {
            (200, json!({ "branches": ["main", "feature", "fix"] }))
        } else if path.ends_with("/commits") {
            let branch = query
                .split('&')
                .find_map(|pair| pair.strip_prefix("branch="))
                .unwrap_or_default();
            (200, json!({ "commits": [commit(&format!("{branch}-1"))] }))
        } else if path.ends_with("/branches/merge-base") {
            (
                200,
                json!({ "merge_base": commit("main-0"), "source": "feature", "source_commit_id": "feature-1", "target": "main", "target_commit_id": "main-1" }),
            )
        } else {
            (404, json!({ "error": "not here", "code": "not_found" }))
        }
    }

    /// Draws the window's workspace with the branch list beside it, as the sidebar does.
    struct Window2 {
        workspace: Entity<Workspace>,
        list: Entity<BranchList>,
    }

    impl Render for Window2 {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            h_flex()
                .size_full()
                .child(div().w(px(260.)).h(px(320.)).child(self.list.clone()))
                .child(div().flex_1().h_full().child(self.workspace.clone()))
        }
    }

    struct Harness {
        workspace: Entity<Workspace>,
        list: Entity<BranchList>,
        session: Entity<graph_store::GraphSession>,
        asked: Asked,
        gates: Gates,
    }

    impl Harness {
        /// `merge` answers a merge; a request `hold` names waits until [`Self::release`].
        fn new(
            merge: impl Fn() -> (u16, Value) + Send + Sync + 'static,
            hold: impl Fn(&str, &str) -> bool + Send + Sync + 'static,
            cx: &mut TestAppContext,
        ) -> (Self, &mut VisualTestContext) {
            cx.update(|cx| {
                studio_theme::init_test(cx);
                studio_settings::init_test(cx);
            });
            let gates: Gates = Arc::default();
            let held = gates.clone();
            let (session, asked) = fake_server_held(
                move |path, query, _| match path.ends_with("/branches/merge") {
                    true => merge(),
                    false => answer_besides(path, query),
                },
                move |path, query| {
                    if !hold(path, query) {
                        return None;
                    }
                    let (send, wait) = futures::channel::oneshot::channel();
                    held.lock().unwrap().push((path.to_owned(), send));
                    Some(wait.map(|sent| sent.unwrap_or(Ok(()))).boxed()
                        as BoxFuture<'static, std::io::Result<()>>)
                },
                cx,
            );
            let shown = session.clone();
            let (root, cx) = cx.add_window_view(move |window, cx| {
                let workspace = cx.new(|cx| Workspace::new(window, cx));
                workspace.update(cx, |workspace, cx| {
                    super::super::register(workspace);
                    workspace.set_session(shown.clone(), window, cx);
                });
                let list =
                    cx.new(|cx| BranchList::new(workspace.downgrade(), Some(shown), window, cx));
                Window2 { workspace, list }
            });
            cx.run_until_parked();
            let (workspace, list) =
                root.read_with(cx, |root, _| (root.workspace.clone(), root.list.clone()));
            let harness = Self {
                workspace,
                list,
                session,
                asked,
                gates,
            };
            (harness, cx)
        }

        /// Lets every held request whose path ends with `end` go on, or fail with `error`.
        fn release(&self, end: &str, error: Option<&str>, cx: &mut VisualTestContext) {
            let mut gates = self.gates.lock().unwrap();
            let (go, keep): (Vec<_>, Vec<_>) =
                gates.drain(..).partition(|(path, _)| path.ends_with(end));
            *gates = keep;
            drop(gates);
            for (_, send) in go {
                let outcome = match error {
                    Some(error) => Err(std::io::Error::new(
                        std::io::ErrorKind::ConnectionReset,
                        error.to_owned(),
                    )),
                    None => Ok(()),
                };
                send.send(outcome).ok();
            }
            cx.run_until_parked();
        }

        /// Merges `branch` from its row's menu.
        fn merge(&self, branch: &str, cx: &mut VisualTestContext) {
            self.list
                .update(cx, |list, cx| list.merge(branch.to_owned(), cx));
            cx.run_until_parked();
        }

        fn merging(&self, branch: &str, cx: &mut VisualTestContext) -> bool {
            self.list.read_with(cx, |list, _| list.merging(branch))
        }

        fn merges_sent(&self) -> Vec<String> {
            self.asked
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.contains("/branches/merge?"))
                .cloned()
                .collect()
        }

        fn requests_to(&self, end: &str) -> usize {
            self.asked
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.split('?').next().is_some_and(|p| p.ends_with(end)))
                .count()
        }

        fn toasts(&self, cx: &mut VisualTestContext) -> Vec<(String, Option<String>)> {
            self.workspace.read_with(cx, |workspace, _| {
                workspace
                    .toasts_with_follow_ups()
                    .into_iter()
                    .map(|(text, label)| (text.to_string(), label.map(|l| l.to_string())))
                    .collect()
            })
        }

        fn tabs(&self, cx: &mut VisualTestContext) -> usize {
            self.workspace
                .read_with(cx, |workspace, _| workspace.items().len())
        }
    }

    fn merged(deleted: bool) -> (u16, Value) {
        let mut landed = commit("main-2");
        landed["parent_commit_id"] = json!("main-1");
        landed["merged_parent_commit_id"] = json!("feature-1");
        (
            200,
            json!({ "source": "feature", "target": "main", "outcome": "merged", "commit": landed, "branch_deleted": deleted }),
        )
    }

    /// "Merge into main" merges at once, with no review: the row says it is merging while the
    /// merge is out, the merge is bound to the head the list read (`feature-1`, which the merge
    /// base still names) and deletes the branch as the review's does. A second click while it
    /// is out sends nothing. Once it lands, one toast says so, with the commit, and the list is
    /// read again.
    #[gpui::test]
    async fn a_branch_merges_from_its_menu_at_once_and_once(cx: &mut TestAppContext) {
        let (h, cx) = Harness::new(
            || merged(true),
            |path, _| path.ends_with("/branches/merge"),
            cx,
        );
        h.list.read_with(cx, |list, _| {
            assert_eq!(
                list.details.get("feature").map(|d| d.head.as_str()),
                Some("feature-1"),
                "the list read the head"
            )
        });
        let lists_before = h.requests_to("/branches");

        h.merge("feature", cx);
        assert!(h.merging("feature", cx), "the row says it is merging");
        h.merge("feature", cx);
        assert_eq!(h.gates.lock().unwrap().len(), 1, "one merge out, not two");
        assert_eq!(h.tabs(cx), 0, "no review opened");
        assert!(h.toasts(cx).is_empty(), "nothing said before it ends");

        h.release("/branches/merge", None, cx);
        let sent = h.merges_sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].contains("\"source\":\"feature\""), "{}", sent[0]);
        assert!(sent[0].contains("\"delete_branch\":true"), "{}", sent[0]);
        assert!(!h.merging("feature", cx));
        assert_eq!(
            h.toasts(cx),
            [(
                "Merged feature into main; deleted feature".to_owned(),
                Some("View commit".to_owned())
            )]
        );
        assert!(
            h.requests_to("/branches") > lists_before,
            "the list is read again"
        );
        assert_eq!(h.tabs(cx), 0, "still no review");
        h.session.read_with(cx, |session, _| {
            assert_eq!(session.branch, TARGET, "the window left the deleted branch")
        });
        assert_eq!(h.merges_sent().len(), 1, "never sent again");
    }

    /// A merge the server refuses for its conflicts says how many, and its toast offers the
    /// review, which lists them: "Review conflicts" opens it.
    #[gpui::test]
    async fn a_merge_with_conflicts_offers_their_review(cx: &mut TestAppContext) {
        let conflicts = || {
            let conflict = |id: &str| json!({ "entity_kind": "node", "type_name": "Person", "entity_id": id, "kind": "divergent_update", "message": "both changed name" });
            (
                409,
                json!({ "error": "merge has conflicts", "code": "conflict", "disposition": { "action": "fix", "effects": "none" }, "merge_conflicts": [conflict("p1"), conflict("p2"), conflict("p3")] }),
            )
        };
        let (h, cx) = Harness::new(conflicts, |_, _| false, cx);
        h.merge("feature", cx);
        assert_eq!(h.merges_sent().len(), 1);
        assert_eq!(
            h.toasts(cx),
            [(
                "Merge feature into main and delete feature (3 conflicts) · refused: merge has \
                 conflicts. Nothing was written."
                    .to_owned(),
                Some("Review conflicts".to_owned())
            )]
        );
        assert_eq!(h.tabs(cx), 0);
        h.workspace.update_in(cx, |workspace, window, cx| {
            workspace.run_toast_follow_up("3 conflicts", window, cx)
        });
        cx.run_until_parked();
        let reviewed = h.workspace.read_with(cx, |workspace, cx| {
            workspace
                .active_item()
                .filter(|item| item.to_any().downcast::<crate::view::ReviewView>().is_ok())
                .and_then(|item| item.thing(cx))
        });
        assert_eq!(
            reviewed,
            Some(studio_actions::Thing::Branch("feature".into())),
            "the review opened"
        );
        assert_eq!(h.merges_sent().len(), 1, "never sent again");
    }

    /// A merge the policy refuses says the server's reason, and nothing else.
    #[gpui::test]
    async fn a_refused_merge_says_the_servers_reason(cx: &mut TestAppContext) {
        let refused = || {
            (
                403,
                json!({ "error": "policy denies branch_merge into main", "code": "forbidden", "disposition": { "action": "refresh", "effects": "none" } }),
            )
        };
        let (h, cx) = Harness::new(refused, |_, _| false, cx);
        h.merge("feature", cx);
        assert_eq!(
            h.toasts(cx),
            [(
                "Merge feature into main and delete feature · refused: policy denies \
                 branch_merge into main. Nothing was written."
                    .to_owned(),
                None
            )]
        );
        assert!(!h.merging("feature", cx));
        assert_eq!(h.merges_sent().len(), 1, "never sent again");
    }

    /// A merge whose answer is lost is unknown: its toast says so and offers main's history,
    /// it is not called merged or refused, the branch list and both heads are read again, and
    /// it is not sent again; the menu keeps Merge off until the review settles it.
    #[gpui::test]
    async fn a_merge_whose_answer_is_lost_is_unknown(cx: &mut TestAppContext) {
        let (h, cx) = Harness::new(
            || merged(true),
            |path, _| path.ends_with("/branches/merge"),
            cx,
        );
        h.merge("feature", cx);
        assert_eq!(h.gates.lock().unwrap().len(), 1, "the merge is out");
        let lists_before = h.requests_to("/branches");
        let heads_before = h.requests_to("/commits");
        h.release("/branches/merge", Some("connection reset"), cx);
        let toasts = h.toasts(cx);
        assert_eq!(toasts.len(), 1, "{toasts:?}");
        let (text, label) = &toasts[0];
        assert!(text.contains("outcome unknown on main"), "{text}");
        assert!(
            !text.contains("Merged") && !text.contains("refused"),
            "{text}"
        );
        assert_eq!(label.as_deref(), Some("Open history"));
        assert!(
            h.requests_to("/branches") > lists_before,
            "the list is read again"
        );
        assert!(
            h.requests_to("/commits") >= heads_before + 2,
            "both heads read again"
        );
        assert!(h.gates.lock().unwrap().is_empty(), "never sent again");
        h.session.read_with(cx, |session, _| {
            assert!(
                session
                    .newest_merge("feature", TARGET)
                    .is_some_and(|entry| entry.merge_may_land()),
                "the menu's Merge stays off until a review settles it"
            )
        });
    }

    /// A branch whose head the list has not read yet, while the branch list is itself being read
    /// again, merges at once, at the head the merge base names.
    #[gpui::test]
    async fn a_branch_still_loading_in_the_list_merges(cx: &mut TestAppContext) {
        let lists = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = lists.clone();
        let (h, cx) = Harness::new(
            || merged(false),
            move |path, _| {
                // Every head is held, and the branch list once it is read a second time.
                path.ends_with("/commits")
                    || (path.ends_with("/branches")
                        && counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0)
            },
            cx,
        );
        h.session
            .update(cx, |session, cx| session.reload_branches(cx));
        cx.run_until_parked();
        h.list.read_with(cx, |list, _| {
            assert!(
                !list.details.contains_key("feature"),
                "its head is still being read"
            )
        });
        h.merge("feature", cx);
        let sent = h.merges_sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].contains("\"delete_branch\":true"), "{}", sent[0]);
        assert!(!h.merging("feature", cx));
        assert_eq!(
            h.toasts(cx),
            [(
                "Merged feature into main; feature was not deleted".to_owned(),
                Some("View commit".to_owned())
            )]
        );
    }

    /// A branch that moved since the list read its head is not merged: the toast says so with
    /// both heads, and the list reads the head again.
    #[gpui::test]
    async fn a_branch_that_moved_is_not_merged(cx: &mut TestAppContext) {
        let (h, cx) = Harness::new(|| merged(true), |_, _| false, cx);
        h.list.update(cx, |list, _| {
            if let Some(detail) = list.details.get_mut("feature") {
                detail.head = "feature-0".into();
            }
        });
        h.merge("feature", cx);
        assert!(h.merges_sent().is_empty(), "nothing sent");
        assert_eq!(
            h.toasts(cx),
            [(
                format!(
                    "feature was not merged: it moved from {} to {} since the list read it. \
                     Nothing was sent; merge again to take its new commits.",
                    short_commit_id("feature-0"),
                    short_commit_id("feature-1")
                ),
                None
            )]
        );
        h.list.read_with(cx, |list, _| {
            assert_eq!(
                list.details.get("feature").map(|d| d.head.as_str()),
                Some("feature-1")
            )
        });
    }
}
