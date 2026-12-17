//! The contract every tab in the center pane implements (spec 002). A small version of Zed's
//! `workspace::Item`.

use gpui::{
    Action, AnyElement, AnyView, App, Context, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, Render, SharedString, Window,
};
use ui::IconName;

use crate::persistence::SavedItem;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemEvent {
    /// The tab's title, icon or dirty state changed.
    UpdateTab,
    /// The item asks to be closed.
    Close,
    /// The person or a program changed what the tab shows (a table's filters, order, grouping or
    /// columns), or opened a view from it: a preview tab stops being one, so the next preview
    /// does not take its place (spec 020, spec 055). An event, not a call into the workspace, so
    /// a tab says it from anywhere, the workspace's own update included.
    Keep,
    /// What the tab has selected changed, or nothing is selected now: the inspector follows
    /// ([`Item::inspected`], spec 020).
    Selected,
}

/// What a tab has selected, as the inspector shows it (spec 020).
pub enum Inspected {
    /// A view the tab made of what is selected: a table's row, with the values it holds. The
    /// tab hands the same view back while the same thing is selected, so what is being edited
    /// in it stays. `scrolls_itself` is true for a list that draws only what is in view.
    View { view: AnyView, scrolls_itself: bool },
    /// A node. Whoever shows nodes makes its view ([`crate::register_node_inspector`]), so a
    /// tab of another crate needs only name it.
    Node(InspectedNode),
}

/// Makes the inspector's view of a node a tab has selected, in the window's graph.
pub type NodeInspector =
    fn(&InspectedNode, &Entity<graph_store::GraphSession>, &mut App) -> AnyView;

struct NodeInspectors(NodeInspector);

impl gpui::Global for NodeInspectors {}

/// Lets tabs name a node as their selection ([`Inspected::Node`]): `make` builds its view. The
/// crate that shows nodes registers it once, so the tabs of other crates need not depend on it.
pub fn register_node_inspector(cx: &mut App, make: NodeInspector) {
    cx.set_global(NodeInspectors(make));
}

pub(crate) fn node_inspector(cx: &App) -> Option<NodeInspector> {
    cx.try_global::<NodeInspectors>().map(|made| made.0)
}

/// A node a tab has selected: where it is read is the tab's own read context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedNode {
    pub type_name: String,
    pub id: String,
    /// The commit the tab is held at, which the inspector is held at too.
    pub at_commit: Option<String>,
    /// The commit the tab shows while it follows the head: the inspector reads there, as the
    /// tab does, and offers Refresh when the branch has moved past it.
    pub snapshot: Option<String>,
}

/// What a tab adds to the status bar (spec 002): a few facts after the graph and branch, as
/// Zed's status items, and the keys it answers, which the bar lists in a panel behind one
/// button rather than spelling them out. A tab's controls belong in the tab.
#[derive(Default)]
pub struct ItemStatus {
    pub start: Vec<AnyElement>,
    pub end: Vec<AnyElement>,
    pub keys: Vec<KeyHint>,
}

/// One key a tab answers, as its keys panel lists it: what it does, and the action whose
/// binding is shown, looked up from `focus` so the tab's own context decides it.
pub struct KeyHint {
    pub label: SharedString,
    pub action: Box<dyn Action>,
    pub focus: FocusHandle,
}

impl KeyHint {
    pub fn new(label: impl Into<SharedString>, action: &dyn Action, focus: &FocusHandle) -> Self {
        Self {
            label: label.into(),
            action: action.boxed_clone(),
            focus: focus.clone(),
        }
    }
}

impl Clone for KeyHint {
    fn clone(&self) -> Self {
        Self {
            label: self.label.clone(),
            action: self.action.boxed_clone(),
            focus: self.focus.clone(),
        }
    }
}

pub trait Item: Render + Focusable + EventEmitter<ItemEvent> {
    fn tab_title(&self, cx: &App) -> SharedString;

    fn tab_icon(&self, _cx: &App) -> Option<IconName> {
        None
    }

    /// Items with the same key are one tab: opening the item again activates the existing tab.
    fn dedupe_key(&self, _cx: &App) -> Option<SharedString> {
        None
    }

    /// What this tab shows, in any of its views (spec 020). The sidebar lights its row from this.
    fn thing(&self, _cx: &App) -> Option<studio_actions::Thing> {
        None
    }

    /// The views of what this tab shows, in strip order; none or one shows no strip (spec 020).
    /// Asked at every draw, so it reads what it needs cheaply.
    fn views(&self, _cx: &App) -> Vec<studio_actions::ViewLink> {
        Vec::new()
    }

    /// What opens this view of what the tab shows, with the tab's read context.
    fn view_action(&self, _kind: studio_actions::ViewKind, _cx: &App) -> Option<Box<dyn Action>> {
        None
    }

    /// The commit the tab is held at, read-only (spec 009); `None` follows its branch's head.
    fn held_at(&self, _cx: &App) -> Option<String> {
        None
    }

    /// The branch the tab is about when it is a branch of its own rather than where the
    /// window is (a branch's review or history): the tab strip says it in a chip only when it
    /// differs from the window's, so a title is the thing's own name (navigation.md, R4).
    fn branch(&self, _cx: &App) -> Option<String> {
        None
    }

    /// What Copy Link carries for this tab: the thing, the view and the commit held, or a query's
    /// text. By default what [`Self::thing`], [`Self::view_kind`] and [`Self::held_at`] say, so a
    /// tab that can be named can be linked (navigation.md, R6); `None` is a tab that shows no
    /// thing (settings), which links to the graph.
    fn link(&self, cx: &App) -> Option<studio_actions::Link> {
        Some(studio_actions::Link::thing(
            self.thing(cx)?,
            self.view_kind(cx),
            self.held_at(cx),
        ))
    }

    /// Where the person is in the tab (the selected row, the scroll), for the Trail: kept with a
    /// preview that the next one replaces, and given back to [`Self::restore_place`] when Back
    /// reopens it. `None` when the tab has nothing to put back.
    fn place_state(&self, _cx: &App) -> Option<serde_json::Value> {
        None
    }

    /// Puts the person back where [`Self::place_state`] said they were. The tab may still be
    /// reading, so a state it cannot apply yet waits for its rows.
    fn restore_place(
        &mut self,
        _state: &serde_json::Value,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }

    /// The view this tab is (spec 020): by default the current entry of its view strip.
    fn view_kind(&self, cx: &App) -> Option<studio_actions::ViewKind> {
        self.views(cx)
            .into_iter()
            .find(|link| link.current)
            .map(|link| link.kind)
    }

    /// What the tab has selected, which the inspector shows (spec 020): `None` when nothing is.
    /// Asked while the inspector is shown, when the tab says its selection changed
    /// ([`ItemEvent::Selected`]) and when the tab comes to the front, so a hidden inspector
    /// costs a tab nothing. It must not reach for the workspace, which is asking.
    fn inspected(&mut self, _cx: &mut Context<Self>) -> Option<Inspected> {
        None
    }

    /// What the tab shows of its thing beyond its view, as the workspace snapshot describes it
    /// (spec 055): a table's view, a canvas's walk. By identifiers and the values a view was
    /// given, never rows or text read. `None` for a tab with nothing more to describe. Asked
    /// whenever the tab notifies while an agent reads the snapshot, so it reads what it needs
    /// cheaply.
    fn shows(&self, _cx: &App) -> Option<crate::workspace_snapshot::TabShows> {
        None
    }

    /// Runs `action` on the tab when the tab handles it itself ([`crate::TabActions`]), whether or
    /// not the tab is drawn: what a call named to the tab runs (spec 055). Whether it did; an
    /// action the tab does not handle (one the workspace runs on the tab in front) is not run.
    fn run_named(
        &mut self,
        _action: &dyn gpui::Action,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> bool {
        false
    }

    /// The item has unsaved work; closing asks first, and the next preview does not take its
    /// place (spec 020). Asked when a preview would replace the tab, and when the tab says its
    /// state changed ([`ItemEvent::UpdateTab`]), which keeps it.
    fn is_dirty(&self, _cx: &App) -> bool {
        false
    }

    /// The item reads an older commit than the branch head.
    fn is_stale(&self, _cx: &App) -> bool {
        false
    }

    /// What reopens this tab after a restart; `None` is not remembered. The kind must be
    /// registered with `register_item_kind`.
    fn serialize(&self, _cx: &App) -> Option<SavedItem> {
        None
    }

    /// The tab's part of the status bar; `None` shows only the graph and branch.
    fn status(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<ItemStatus> {
        None
    }

    /// The item draws its costly part as a cached view of its own, so its pane draws it
    /// uncached. A cached view that draws again draws every cached view inside it again too
    /// (GPUI's `prepaint_view`), so a keystroke in one of the item's fields would lay that part
    /// out again if the pane cached the whole item.
    fn caches_its_parts(&self) -> bool {
        false
    }

    /// The tab shows what the window's graph reads from its server, so while a credential is
    /// missing its pane shows the graph's page instead ([`crate::open_failure`]).
    /// A tab that reads nothing from it (settings) is drawn as it is.
    fn reads_graph(&self) -> bool {
        true
    }

    /// The tab is shown alone, full screen, in focus mode (spec 002), or no longer is. A tab
    /// that writes prose gives up its chrome while it is; the rest are drawn as they are.
    fn set_focus_mode(&mut self, _on: bool, _window: &mut Window, _cx: &mut Context<Self>) {}
}

pub trait ItemHandle: 'static {
    fn item_id(&self) -> EntityId;
    fn boxed_clone(&self) -> Box<dyn ItemHandle>;
    fn to_any(&self) -> AnyView;
    fn tab_title(&self, cx: &App) -> SharedString;
    fn tab_icon(&self, cx: &App) -> Option<IconName>;
    fn dedupe_key(&self, cx: &App) -> Option<SharedString>;
    fn thing(&self, cx: &App) -> Option<studio_actions::Thing>;
    fn views(&self, cx: &App) -> Vec<studio_actions::ViewLink>;
    fn view_action(&self, kind: studio_actions::ViewKind, cx: &App) -> Option<Box<dyn Action>>;
    fn held_at(&self, cx: &App) -> Option<String>;
    fn branch(&self, cx: &App) -> Option<String>;
    fn link(&self, cx: &App) -> Option<studio_actions::Link>;
    fn place_state(&self, cx: &App) -> Option<serde_json::Value>;
    fn restore_place(&self, state: &serde_json::Value, window: &mut Window, cx: &mut App);
    fn run_named(&self, action: &dyn gpui::Action, window: &mut Window, cx: &mut App) -> bool;
    fn view_kind(&self, cx: &App) -> Option<studio_actions::ViewKind>;
    fn inspected(&self, cx: &mut App) -> Option<Inspected>;
    fn shows(&self, cx: &App) -> Option<crate::workspace_snapshot::TabShows>;
    /// Calls `on_notify` whenever the item notifies, until the subscription is dropped.
    fn observe(&self, on_notify: Box<dyn Fn(&mut App)>, cx: &mut App) -> gpui::Subscription;
    fn is_dirty(&self, cx: &App) -> bool;
    fn is_stale(&self, cx: &App) -> bool;
    fn focus_handle(&self, cx: &App) -> FocusHandle;
    fn serialize(&self, cx: &App) -> Option<SavedItem>;
    fn status(&self, window: &mut Window, cx: &mut App) -> Option<ItemStatus>;
    fn caches_its_parts(&self, cx: &App) -> bool;
    fn reads_graph(&self, cx: &App) -> bool;
    fn set_focus_mode(&self, on: bool, window: &mut Window, cx: &mut App);
}

impl<T: Item> ItemHandle for Entity<T> {
    fn item_id(&self) -> EntityId {
        self.entity_id()
    }

    fn boxed_clone(&self) -> Box<dyn ItemHandle> {
        Box::new(self.clone())
    }

    fn to_any(&self) -> AnyView {
        self.clone().into()
    }

    fn tab_title(&self, cx: &App) -> SharedString {
        self.read(cx).tab_title(cx)
    }

    fn tab_icon(&self, cx: &App) -> Option<IconName> {
        self.read(cx).tab_icon(cx)
    }

    fn dedupe_key(&self, cx: &App) -> Option<SharedString> {
        self.read(cx).dedupe_key(cx)
    }

    fn thing(&self, cx: &App) -> Option<studio_actions::Thing> {
        self.read(cx).thing(cx)
    }

    fn views(&self, cx: &App) -> Vec<studio_actions::ViewLink> {
        self.read(cx).views(cx)
    }

    fn view_action(&self, kind: studio_actions::ViewKind, cx: &App) -> Option<Box<dyn Action>> {
        self.read(cx).view_action(kind, cx)
    }

    fn held_at(&self, cx: &App) -> Option<String> {
        self.read(cx).held_at(cx)
    }

    fn branch(&self, cx: &App) -> Option<String> {
        self.read(cx).branch(cx)
    }

    fn link(&self, cx: &App) -> Option<studio_actions::Link> {
        self.read(cx).link(cx)
    }

    fn place_state(&self, cx: &App) -> Option<serde_json::Value> {
        self.read(cx).place_state(cx)
    }

    fn restore_place(&self, state: &serde_json::Value, window: &mut Window, cx: &mut App) {
        self.update(cx, |item, cx| item.restore_place(state, window, cx));
    }

    fn run_named(&self, action: &dyn gpui::Action, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |item, cx| item.run_named(action, window, cx))
    }

    fn view_kind(&self, cx: &App) -> Option<studio_actions::ViewKind> {
        self.read(cx).view_kind(cx)
    }

    fn inspected(&self, cx: &mut App) -> Option<Inspected> {
        self.update(cx, |item, cx| item.inspected(cx))
    }

    fn shows(&self, cx: &App) -> Option<crate::workspace_snapshot::TabShows> {
        self.read(cx).shows(cx)
    }

    fn observe(&self, on_notify: Box<dyn Fn(&mut App)>, cx: &mut App) -> gpui::Subscription {
        cx.observe(self, move |_, cx| on_notify(cx))
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.read(cx).is_dirty(cx)
    }

    fn is_stale(&self, cx: &App) -> bool {
        self.read(cx).is_stale(cx)
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        Focusable::focus_handle(self.read(cx), cx)
    }

    fn serialize(&self, cx: &App) -> Option<SavedItem> {
        self.read(cx).serialize(cx)
    }

    fn status(&self, window: &mut Window, cx: &mut App) -> Option<ItemStatus> {
        self.update(cx, |item, cx| item.status(window, cx))
    }

    fn caches_its_parts(&self, cx: &App) -> bool {
        self.read(cx).caches_its_parts()
    }

    fn reads_graph(&self, cx: &App) -> bool {
        self.read(cx).reads_graph()
    }

    fn set_focus_mode(&self, on: bool, window: &mut Window, cx: &mut App) {
        self.update(cx, |item, cx| item.set_focus_mode(on, window, cx));
    }
}
