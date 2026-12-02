//! A node's page (spec 014): the node view at full size in a tab of its own, read at the
//! branch head or held at a commit.

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Subscription,
    Window,
};
use graph_store::GraphSession;
use serde_json::json;
use studio_actions::graph::{OpenNodePage, PageList};
use studio_actions::node::{NextInList, PreviousInList};
use studio_actions::{ViewKind, ViewLink};
use studio_workspace::{Inspected, InspectedNode, Item, ItemEvent, SavedItem};
use ui::prelude::*;

use crate::peek::NodePeek;

pub struct NodePage {
    view: Entity<NodePeek>,
    type_name: String,
    id: String,
    at_commit: Option<String>,
    /// The node's label as the tab last named it, saved with the tab: a page restored behind
    /// another tab, or one whose branch changed, reads nothing until it is shown, and its tab
    /// is named by this until then.
    saved_label: Option<String>,
    /// The tab as it was last told: its title, and whether it says newer data.
    tab: (String, bool),
    /// The toolbar as it was last drawn: whether the relationships with none are hidden, and
    /// whether there are any.
    toolbar: (bool, bool),
    /// The related node selected on the page as the inspector was last told of it.
    selected: Option<InspectedNode>,
    /// The list the page was opened from, which previous and next step through. Not saved: a
    /// restored page, a link or a search hit is opened from no list.
    list: Option<(PageList, usize)>,
    _subscription: Subscription,
}

impl NodePage {
    pub fn new(
        session: Entity<GraphSession>,
        type_name: String,
        id: String,
        at_commit: Option<String>,
        saved_label: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let view = {
            let (type_name, id, at_commit) = (type_name.clone(), id.clone(), at_commit.clone());
            cx.new(|cx| NodePeek::page(session, type_name, id, at_commit, cx))
        };
        // The tab's title is the node's label once it is read, and its dot says newer data:
        // the tab is told when either changes, not at each change of the view, which draws
        // itself.
        let subscription = cx.observe(&view, |this, _, cx| {
            // The label read last names the tab while the view reads the node again, as it
            // does after a branch switch once the tab is shown; a node read with no name (an
            // empty or cleared one) forgets the old name.
            if let Some(label) = this.view.read(cx).read_label() {
                this.saved_label = label;
            }
            let tab = (this.title(cx), this.view.read(cx).is_newer());
            if tab != this.tab {
                this.tab = tab;
                cx.emit(ItemEvent::UpdateTab);
            }
            let toolbar = this.toolbar_state(cx);
            if toolbar != this.toolbar {
                this.toolbar = toolbar;
                cx.notify();
            }
            // A related node selected on the page is what the inspector shows (spec 020).
            let selected = this.view.read(cx).selected_node();
            if selected != this.selected {
                this.selected = selected;
                cx.emit(ItemEvent::Selected);
            }
        });
        let mut page = Self {
            view,
            type_name,
            id,
            at_commit,
            saved_label,
            tab: (String::new(), false),
            toolbar: (true, false),
            selected: None,
            list: None,
            _subscription: subscription,
        };
        page.tab = (page.title(cx), page.view.read(cx).is_newer());
        page.toolbar = page.toolbar_state(cx);
        page
    }

    /// The page's view of its node.
    #[cfg(test)]
    pub(crate) fn view(&self) -> &Entity<NodePeek> {
        &self.view
    }

    /// Opened from `list`: the page steps through it. A list that does not hold this node is
    /// none: there is no place to step from. The place is found once, here.
    pub(crate) fn set_list(&mut self, list: PageList, cx: &mut Context<Self>) {
        self.list = list
            .position(&self.type_name, &self.id)
            .map(|at| (list, at));
        cx.notify();
    }

    /// Where the page is in its list, and the list's size: none when it was opened from no list.
    fn place(&self) -> Option<(usize, usize)> {
        let (list, at) = self.list.as_ref()?;
        Some((*at, list.nodes().len()))
    }

    /// Opens the page of the node `by` places away in the list, in the preview slot, with the
    /// same list. Past either end it does nothing.
    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((at, len)), Some((list, _))) = (self.place(), self.list.as_ref()) else {
            return;
        };
        let Some(to) = at.checked_add_signed(by).filter(|to| *to < len) else {
            return;
        };
        let node = &list.nodes()[to];
        let action = OpenNodePage::new(
            node.type_name.clone(),
            node.id.clone(),
            self.at_commit.clone(),
            true,
        )
        .from_list(list.clone());
        window.dispatch_action(Box::new(action), cx);
    }

    /// What names the tab: the node's label once the page reads it, else the one the tab was
    /// saved with, else the node's id.
    fn title(&self, cx: &App) -> String {
        match self.view.read(cx).read_label() {
            Some(label) => label,
            None => self.saved_label.clone(),
        }
        .unwrap_or_else(|| self.id.clone())
    }

    fn toolbar_state(&self, cx: &App) -> (bool, bool) {
        let view = self.view.read(cx);
        (view.hides_empty(), view.any_empty())
    }

    /// One page per node at the head, and one per node and commit.
    pub fn key(type_name: &str, id: &str, at_commit: Option<&str>) -> String {
        match at_commit {
            Some(commit) => format!("node:{type_name}:{id}@{commit}"),
            None => format!("node:{type_name}:{id}"),
        }
    }
}

impl EventEmitter<ItemEvent> for NodePage {}

/// The page's keyboard is its view's, so the view's keys (⌘S saves the drafts) reach it when the
/// tab is shown, with no field open.
impl Focusable for NodePage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.view.read(cx).focus_handle(cx)
    }
}

impl Item for NodePage {
    fn tab_title(&self, cx: &App) -> SharedString {
        self.title(cx).into()
    }

    fn inspected(&mut self, _cx: &mut Context<Self>) -> Option<Inspected> {
        self.selected.clone().map(Inspected::Node)
    }

    /// The page's view (selection and scroll) and the list it steps through: Back to a page a
    /// step replaced reopens it with both, so `j` goes on from where it left off (navigation.md,
    /// R3). The page's place in the list is not saved: it is the node's position in the list.
    fn place_state(&self, cx: &App) -> Option<serde_json::Value> {
        let mut state = self.view.read(cx).place_state()?;
        if let (Some((list, _)), Some(state)) = (&self.list, state.as_object_mut()) {
            state.insert(
                "list".into(),
                serde_json::json!({ "nodes": list.nodes(), "more": list.more() }),
            );
        }
        Some(state)
    }

    fn restore_place(
        &mut self,
        state: &serde_json::Value,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.view
            .update(cx, |view, cx| view.restore_place(state, cx));
        let list = state.get("list").and_then(|list| {
            let nodes: Vec<studio_actions::graph::ResultNode> =
                serde_json::from_value(list.get("nodes")?.clone()).ok()?;
            Some(PageList::new(nodes, list.get("more")?.as_bool()?))
        });
        if let Some(list) = list {
            self.set_list(list, cx);
        }
    }

    fn views(&self, _cx: &App) -> Vec<ViewLink> {
        vec![
            ViewLink::current(ViewKind::Page),
            ViewLink::to(ViewKind::Tree),
            ViewLink::to(ViewKind::Canvas),
            // Read at the branch head, also from a page held at a commit (spec 046).
            ViewLink::to(ViewKind::History),
        ]
    }

    fn view_action(&self, kind: ViewKind, _cx: &App) -> Option<Box<dyn gpui::Action>> {
        let (type_name, id, at_commit) = (
            self.type_name.clone(),
            self.id.clone(),
            self.at_commit.clone(),
        );
        match kind {
            ViewKind::Tree => Some(Box::new(studio_actions::graph::ShowNodeInTree {
                type_name,
                id,
                at_commit,
                preview: true,
            })),
            ViewKind::Canvas => Some(Box::new(studio_actions::graph::ShowNodeOnCanvas {
                type_name,
                id,
                at_commit,
                preview: true,
            })),
            ViewKind::History => Some(Box::new(studio_actions::graph::ShowNodeHistory {
                type_name,
                id,
                preview: true,
            })),
            _ => None,
        }
    }

    fn held_at(&self, _cx: &App) -> Option<String> {
        self.at_commit.clone()
    }

    /// The page's node (spec 032).
    fn selected_ids(&self, _cx: &App) -> Option<studio_workspace::SelectedIds> {
        Some(studio_workspace::SelectedIds {
            type_name: Some(self.type_name.clone()),
            ids: vec![self.id.clone()],
            root: None,
        })
    }

    fn thing(&self, _cx: &App) -> Option<studio_actions::Thing> {
        Some(studio_actions::Thing::Node {
            type_name: self.type_name.clone(),
            id: self.id.clone(),
        })
    }

    fn tab_icon(&self, _cx: &App) -> Option<IconName> {
        Some(IconName::Reader)
    }

    fn dedupe_key(&self, _cx: &App) -> Option<SharedString> {
        Some(Self::key(&self.type_name, &self.id, self.at_commit.as_deref()).into())
    }

    fn is_stale(&self, cx: &App) -> bool {
        self.view.read(cx).is_newer()
    }

    fn serialize(&self, cx: &App) -> Option<SavedItem> {
        let label = match self.view.read(cx).read_label() {
            Some(label) => label,
            None => self.saved_label.clone(),
        };
        Some(SavedItem {
            kind: "node".into(),
            data: json!({
                "type_name": self.type_name,
                "id": self.id,
                "at_commit": self.at_commit,
                "label": label,
            }),
        })
    }
}

impl NodePage {
    /// The tab's toolbar: its views, then the tree's eye over the relationships with none and
    /// Collapse all.
    fn render_toolbar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (hide_empty, any_empty) = self.toolbar;
        studio_ui::ds::toolbar(cx)
            .children(studio_workspace::view_strip(Item::views(self, cx), cx))
            .child(div().flex_1())
            .children(self.render_steps(cx))
            .child(
                studio_ui::ds::toolbar_actions()
                    // The eye shows only when it changes something, as on a tree.
                    .when(hide_empty || any_empty, |row| {
                        row.child(
                            studio_workspace::empty_groups_toggle(hide_empty, false).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.view.update(cx, |view, cx| view.toggle_empty(cx))
                                }),
                            ),
                        )
                    })
                    .child(
                        studio_workspace::collapse_all_button().on_click(cx.listener(
                            |this, _, _, cx| this.view.update(cx, |view, cx| view.collapse_all(cx)),
                        )),
                    ),
            )
    }
}

impl NodePage {
    /// "3 / 200 ↑ ↓" for a page opened from a list: where it is, and the two steps. Nothing for
    /// a page opened from a link.
    fn render_steps(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        use studio_ui::ds;
        let (at, len) = self.place()?;
        let more = self.list.as_ref().is_some_and(|(list, _)| list.more());
        let focus = self.view.read(cx).focus_handle(cx);
        let count = if more {
            format!("{} / {}+", ds_count(at + 1), ds_count(len))
        } else {
            format!("{} / {}", ds_count(at + 1), ds_count(len))
        };
        let button = |id: &'static str,
                      icon: IconName,
                      action: &dyn gpui::Action,
                      title: &str,
                      none: &str,
                      ends: bool| {
            let tip = if ends {
                ds::tooltip(none.to_owned())
            } else {
                ds::tooltip_for_action_in(title.to_owned(), action, &focus)
            };
            ds::row_icon_button(id, icon)
                .icon_color(Color::Muted)
                .disabled(ends)
                .tip(tip)
        };
        use ds::Tipped as _;
        Some(
            h_flex()
                .gap(px(ds::space::XS))
                .items_center()
                .child(ds::text::meta(count))
                .child(
                    button(
                        "previous-in-list",
                        IconName::ArrowUp,
                        &PreviousInList,
                        "Previous in the list",
                        "This is the first row of the list",
                        at == 0,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.step(-1, window, cx))),
                )
                .child(
                    button(
                        "next-in-list",
                        IconName::ArrowDown,
                        &NextInList,
                        "Next in the list",
                        if more {
                            "The rows after these were not read: go back to the table to read more"
                        } else {
                            "This is the last row of the list"
                        },
                        at + 1 == len,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.step(1, window, cx))),
                )
                .into_any_element(),
        )
    }
}

fn ds_count(n: usize) -> String {
    studio_ui::group_digits(n)
}

impl Render for NodePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("node-page")
            .key_context("NodePage")
            .on_action(
                cx.listener(|this, _: &PreviousInList, window, cx| this.step(-1, window, cx)),
            )
            .on_action(cx.listener(|this, _: &NextInList, window, cx| this.step(1, window, cx)))
            .size_full()
            .bg(studio_ui::ds::surface::document(cx))
            .child(self.render_toolbar(cx))
            // The page scrolls as a list of its own, drawing only what is in view.
            .child(div().flex_1().min_h_0().child(self.view.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use serde_json::json;

    /// A page saved under a name whose node now has none (cleared to empty) names its tab by
    /// the id once the node is read, as its title does, not by the old name (Bugbot, #161).
    #[gpui::test]
    async fn a_cleared_name_leaves_no_stale_tab_title(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let schema = "node Person {\n  slug: String @key\n  name: String\n}\n";
        let rows = json!([{"n": {"@id": "p1", "slug": "p1", "name": ""}}]);
        let session = crate::test_support::session_reading(schema, rows, cx);
        let (page, cx) = cx.add_window_view(move |_, cx| {
            NodePage::new(
                session,
                "Person".into(),
                "p1".into(),
                None,
                Some("Old name".into()),
                cx,
            )
        });
        cx.run_until_parked();
        page.read_with(cx, |page, cx| assert_eq!(page.title(cx), "p1"));
    }

    /// A page opened from a list steps through it in the preview slot, with the list it came
    /// from, and stops at either end; one opened from no list has no strip.
    #[gpui::test]
    async fn a_page_steps_through_the_list_it_was_opened_from(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let opened: std::rc::Rc<std::cell::RefCell<Vec<OpenNodePage>>> = Default::default();
        cx.update(|cx| {
            let heard = opened.clone();
            cx.on_action(move |action: &OpenNodePage, _| heard.borrow_mut().push(action.clone()));
        });
        let schema = "node Person {\n  slug: String @key\n  name: String\n}\n";
        let rows = json!([{"n": {"@id": "p2", "slug": "p2", "name": "Two"}}]);
        let session = crate::test_support::session_reading(schema, rows, cx);
        let (page, cx) = cx.add_window_view(move |_, cx| {
            NodePage::new(session, "Person".into(), "p2".into(), None, None, cx)
        });
        cx.run_until_parked();
        page.update_in(cx, |page, window, cx| {
            assert!(page.place().is_none(), "no list, no strip");
            page.step(1, window, cx);
        });
        assert!(opened.borrow().is_empty(), "and nothing to step to");

        let list = page_list(&["p1", "p2", "p3"], false);
        page.update_in(cx, |page, window, cx| {
            page.set_list(list, cx);
            assert_eq!(page.place(), Some((1, 3)));
            page.step(1, window, cx);
            page.step(-1, window, cx);
        });
        let opened = opened.borrow();
        assert_eq!(opened.len(), 2);
        assert_eq!((opened[0].id.as_str(), opened[1].id.as_str()), ("p3", "p1"));
        assert!(opened.iter().all(|a| a.preview));
        assert!(opened.iter().all(|a| a.list.is_some()));
    }

    fn page_list(ids: &[&str], more: bool) -> PageList {
        PageList::new(
            ids.iter().map(|id| studio_actions::graph::ResultNode {
                type_name: "Person".into(),
                id: (*id).into(),
                label: None,
            }),
            more,
        )
    }

    /// Back to a page a step replaced reopens it with the list it stepped through, as its place
    /// says: the same list, the page's own position in it, and nothing for a page with none.
    #[gpui::test]
    async fn a_reopened_page_gets_its_list_back_with_its_place(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let schema = "node Person {\n  slug: String @key\n  name: String\n}\n";
        let session = crate::test_support::session_reading(schema, json!([]), cx);
        let make = |session: Entity<GraphSession>| {
            move |_: &mut Window, cx: &mut Context<NodePage>| {
                NodePage::new(session, "Person".into(), "p2".into(), None, None, cx)
            }
        };
        let (page, cx) = cx.add_window_view(make(session.clone()));
        page.update(cx, |page, cx| {
            let no_list = Item::place_state(page, cx).unwrap();
            assert!(no_list.get("list").is_none(), "no list, none saved");
            page.set_list(page_list(&["p1", "p2", "p3"], true), cx);
        });
        let state = page.read_with(cx, |page, cx| Item::place_state(page, cx).unwrap());
        let (again, cx) = cx.add_window_view(make(session));
        again.update_in(cx, |page, window, cx| {
            assert_eq!(page.place(), None, "made from no list");
            Item::restore_place(page, &state, window, cx);
            assert_eq!(page.place(), Some((1, 3)));
            assert!(page.list.as_ref().unwrap().0.more());
        });
    }

    /// A list that names a node twice, as a table grouped by a relationship does, holds it once:
    /// next walks every node and ends, and the page's place and the count are the node's own.
    #[gpui::test]
    async fn next_walks_a_list_that_named_a_node_twice_to_its_end(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let schema = "node Person {\n  slug: String @key\n  name: String\n}\n";
        let session = crate::test_support::session_reading(schema, json!([]), cx);
        let (page, cx) = cx.add_window_view(move |_, cx| {
            NodePage::new(session, "Person".into(), "p2".into(), None, None, cx)
        });
        let list = page_list(&["p1", "p2", "p1", "p3"], false);
        assert_eq!(list.nodes().len(), 3);
        page.update(cx, |page, cx| {
            page.set_list(list.clone(), cx);
            assert_eq!(page.place(), Some((1, 3)));
        });
        // A page that is not in its list has no place to step from.
        let other = page_list(&["p7"], false);
        page.update(cx, |page, cx| {
            page.set_list(other, cx);
            assert_eq!(page.place(), None);
        });
    }
}
