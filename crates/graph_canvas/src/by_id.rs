//! The canvas's actions that name their nodes by id: what a person reached only by pointer
//! (selecting a node, expanding several nodes' neighbourhoods, collapsing, showing more,
//! hiding, pinning, starting a walk from a node), from the palette and by the marked nodes; and
//! the addressed forms of the keys that act on the selected node (focusing, following a
//! relationship) and of the zoom keys, which agents run through the control socket (spec 055).
//! A key and its addressed form run one handler: the key with the selected node, the form with
//! the node it names. A node named that the canvas does not draw is refused in words.

use studio_actions::NodeId;
use studio_actions::canvas::{
    CollapseNodes, ExpandNeighbourhood, FocusNode, FollowFrom, HideNodes, PinNodes, RerootHere,
    SelectNode, ShowHidden, ShowMore, UnpinNodes, ZoomTo,
};
use studio_workspace::ToastKind;
use studio_workspace::workspace_snapshot::{
    CanvasPending, CanvasShows, NodeCap, NodeRelationship, RelationshipLimit, TabShows,
};

use super::*;

/// The reads of nodes named and not drawn, as they land, and the call they hold.
type Answers = (
    Vec<(NodeId, Result<(), String>)>,
    Option<studio_actions::registry::Hold>,
);

/// The most nodes a refusal names before it counts the rest.
const NAMED_AT_MOST: usize = 3;

/// Why nodes named are not drawn, as their reads said: those the graph does not have, by the
/// read's words, and those it has that the canvas does not draw, with what would draw them.
fn undrawn_reason(read: &[(NodeId, Result<(), String>)], more: usize) -> String {
    let mut words: Vec<String> = read
        .iter()
        .filter_map(|(_, result)| result.as_ref().err().cloned())
        .collect();
    let there: Vec<String> = read
        .iter()
        .filter(|(_, result)| result.is_ok())
        .map(|(node, _)| format!("{} {}", node.type_name, node.id))
        .collect();
    match there.as_slice() {
        [] => {}
        [one] => words.push(format!(
            "{one} is in the graph but not drawn on this canvas: expand a node it neighbours, or walk from it with studio_graph::ShowNodeOnCanvas."
        )),
        many => words.push(format!(
            "{} are in the graph but not drawn on this canvas: expand nodes they neighbour, or walk from one with studio_graph::ShowNodeOnCanvas.",
            many.join(", ")
        )),
    }
    if more > 0 {
        words.push(format!(
            "{more} more named are not drawn on this canvas either."
        ));
    }
    words.join(" ")
}

pub(crate) fn node_id(node: &NodeRef) -> NodeId {
    NodeId {
        type_name: node.type_name.clone(),
        id: node.id.clone(),
    }
}

fn node_ref(node: &NodeId) -> NodeRef {
    NodeRef::new(node.type_name.clone(), node.id.clone())
}

impl GraphCanvas {
    /// The nodes an action names, else the marked ones, else the selected one.
    fn target_ids(&self, nodes: &[NodeId]) -> Vec<SceneId> {
        if !nodes.is_empty() {
            return nodes
                .iter()
                .map(|node| SceneId::Node(node_ref(node)))
                .collect();
        }
        if !self.marked.is_empty() {
            let mut marked: Vec<SceneId> = self.marked.iter().cloned().collect();
            marked.sort_by_key(|id| self.index_of(id));
            return marked;
        }
        self.selected.iter().cloned().collect()
    }

    /// Says why an action does nothing: an error toast in the canvas's window, which is the
    /// action's decline for a program that ran it (spec 055); without a workspace, as a canvas
    /// drawn alone in a test, the decline alone.
    pub(crate) fn refuse(&self, reason: String, window: &mut Window, cx: &mut Context<Self>) {
        match studio_workspace::workspace_for(window) {
            Some(workspace) => {
                studio_workspace::toast_from(&workspace.downgrade(), ToastKind::Error, reason, cx)
            }
            None => studio_actions::registry::decline(reason, cx),
        }
    }

    /// Refuses an action that names nodes the canvas does not draw; whether it did. Each such
    /// node is read first (up to [`NAMED_AT_MOST`]), so the refusal tells a node the graph does
    /// not have from one it has and the canvas does not draw, and a program's call waits for it
    /// (spec 055).
    fn refused_undrawn(
        &self,
        nodes: &[NodeId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut undrawn: Vec<NodeId> = nodes
            .iter()
            .filter(|node| self.index_of(&SceneId::Node(node_ref(node))).is_none())
            .cloned()
            .collect();
        undrawn.dedup();
        if undrawn.is_empty() {
            return false;
        }
        let read: Vec<NodeId> = undrawn.iter().take(NAMED_AT_MOST).cloned().collect();
        let more = undrawn.len() - read.len();
        let hold =
            studio_actions::registry::hold("reading whether the nodes named are in the graph", cx);
        let workspace =
            studio_workspace::workspace_for(window).map(|workspace| workspace.downgrade());
        let total = read.len();
        let answers: Rc<RefCell<Answers>> = Rc::new(RefCell::new((Vec::new(), Some(hold))));
        for node in read {
            let (answers, workspace) = (answers.clone(), workspace.clone());
            let named = node.clone();
            crate::when_read(
                &self.session,
                node_ref(&node),
                self.held_at(),
                cx,
                move |result, cx| {
                    let (reason, hold) = {
                        let mut answers = answers.borrow_mut();
                        answers.0.push((named, result));
                        if answers.0.len() < total {
                            return;
                        }
                        answers.0.sort_by(|a, b| a.0.cmp(&b.0));
                        (undrawn_reason(&answers.0, more), answers.1.take())
                    };
                    match &workspace {
                        Some(workspace) => {
                            studio_workspace::toast_from(workspace, ToastKind::Error, reason, cx)
                        }
                        None => studio_actions::registry::decline(reason, cx),
                    }
                    drop(hold);
                },
            );
        }
        true
    }

    /// The nodes among [`Self::target_ids`].
    fn target_nodes(&self, nodes: &[NodeId]) -> Vec<NodeRef> {
        self.target_ids(nodes)
            .into_iter()
            .filter_map(|id| match id {
                SceneId::Node(node) => Some(node),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn select_node(
        &mut self,
        action: &SelectNode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // None named: the node the walk starts from.
        let node = if action.id.is_empty() {
            let Some(root) = self.exploration.read(cx).root().cloned() else {
                return;
            };
            root
        } else {
            NodeRef::new(action.type_name.clone(), action.id.clone())
        };
        if self.refused_undrawn(&[node_id(&node)], window, cx) {
            return;
        }
        if let Some(index) = self.index_of(&SceneId::Node(node)) {
            self.select(Some(index), cx);
        }
    }

    /// Expands the nodes' neighbourhoods through the exploration, as Expand all does: the
    /// same reads in batches, the same node cap, and the same question past what is opened
    /// without asking, unless the action brings its answer (`confirm`).
    pub(crate) fn expand_neighbourhood(
        &mut self,
        action: &ExpandNeighbourhood,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.draws_exploration() {
            return;
        }
        let expansion = &action.expansion;
        if let Some(reason) = expansion.depth_refusal() {
            self.refuse(reason, window, cx);
            return;
        }
        if self.refused_undrawn(&expansion.nodes, window, cx) {
            return;
        }
        let nodes = self.target_nodes(&expansion.nodes);
        if nodes.is_empty() {
            return;
        }
        let plan = self
            .exploration
            .read(cx)
            .plan_expand(&nodes, expansion.relationships.as_deref());
        let limit = expansion.limit_per_relationship.unwrap_or(HUB_STEP).max(1);
        let exploration = self.exploration.clone();
        let relationships = expansion.relationships.clone();
        let (depth, confirm) = (expansion.depth, expansion.confirm);
        let asks = plan.opening.asks() && !confirm;
        let (opening_nodes, opening_reads) = (plan.opening.nodes, plan.opening.reads);
        // A second level lands once the first is read, after a program's call is answered: the
        // canvas describes it as pending until then (spec 055).
        let ask = studio_workspace::second_level_question(window);
        let expand = move |_: &mut Window, cx: &mut App| {
            exploration.update(cx, |e, cx| {
                e.expand_planned(&plan, relationships, depth, limit, confirm, Some(ask), cx)
            });
        };
        if asks {
            studio_workspace::confirm_expand(window, cx, opening_nodes, opening_reads, expand);
        } else {
            expand(window, cx);
        }
    }

    pub(crate) fn collapse_nodes(
        &mut self,
        action: &CollapseNodes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.refused_undrawn(&action.nodes, window, cx) {
            return;
        }
        let ids = self.target_ids(&action.nodes);
        self.close_all(&ids, cx);
    }

    /// Shows more of a relationship's neighbours, as its "+K more" does.
    pub(crate) fn show_more_of(
        &mut self,
        action: &ShowMore,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(node) = &action.node
            && self.refused_undrawn(std::slice::from_ref(node), window, cx)
        {
            return;
        }
        match self.more_key(action, cx) {
            Some(key) => self.show_more(key, cx),
            None => {
                if let (Some(node), Some(relationship)) = (&action.node, &action.relationship) {
                    let reason = format!("{} has no relationship {relationship}.", node.type_name);
                    self.refuse(reason, window, cx);
                }
            }
        }
    }

    /// The relationship `relationship` (`out:ReportsTo`) of `node`'s type, by the schema.
    fn relationship_of(
        &self,
        node: &NodeRef,
        relationship: &str,
        cx: &App,
    ) -> Option<gq_language::RelationshipGroup> {
        let schema = self.session.read(cx).schema_model()?;
        schema
            .relationships_of(&node.type_name)
            .iter()
            .find(|group| graph_store::relationship_key(group) == relationship)
            .cloned()
    }

    /// The relationship an action shows more of: the one named, else the selected one's.
    fn more_key(&self, action: &ShowMore, cx: &App) -> Option<GroupKey> {
        match (&action.node, &action.relationship) {
            (Some(node), Some(relationship)) => {
                let node = node_ref(node);
                let group = self.relationship_of(&node, relationship, cx)?;
                Some(GroupKey::new(node, group))
            }
            _ => match self.selected.as_ref()? {
                SceneId::Hub(key) | SceneId::More(key) => Some(key.clone()),
                _ => None,
            },
        }
    }

    pub(crate) fn hide_nodes(
        &mut self,
        action: &HideNodes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A query's result picture draws its result whole.
        if !self.draws_exploration() {
            return;
        }
        if self.refused_undrawn(&action.nodes, window, cx) {
            return;
        }
        let root = self.exploration.read(cx).root().cloned();
        let nodes: Vec<NodeRef> = self
            .target_nodes(&action.nodes)
            .into_iter()
            .filter(|node| Some(node) != root.as_ref())
            .collect();
        if nodes.is_empty() {
            return;
        }
        if let Some(SceneId::Node(selected)) = &self.selected
            && nodes.contains(selected)
        {
            self.selected = None;
        }
        self.marked
            .retain(|id| !matches!(id, SceneId::Node(node) if nodes.contains(node)));
        self.hidden.extend(nodes);
        cx.emit(ItemEvent::Selected);
        self.rebuild(cx);
    }

    pub(crate) fn show_hidden(&mut self, _: &ShowHidden, _: &mut Window, cx: &mut Context<Self>) {
        if !self.hidden.is_empty() {
            self.hidden.clear();
            self.rebuild(cx);
        }
    }

    pub(crate) fn pin_nodes(
        &mut self,
        action: &PinNodes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.refused_undrawn(&action.nodes, window, cx) {
            return;
        }
        let ids = self.target_ids(&action.nodes);
        self.pin_marked(&ids, cx);
    }

    pub(crate) fn unpin_nodes(
        &mut self,
        action: &UnpinNodes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.refused_undrawn(&action.nodes, window, cx) {
            return;
        }
        let ids = self.target_ids(&action.nodes);
        self.unpin(&ids, cx);
    }

    /// F's addressed form: centres and zooms on the node named.
    pub(crate) fn focus_node(
        &mut self,
        action: &FocusNode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let node = NodeId {
            type_name: action.type_name.clone(),
            id: action.id.clone(),
        };
        if self.refused_undrawn(std::slice::from_ref(&node), window, cx) {
            return;
        }
        if let Some(index) = self.index_of(&SceneId::Node(node_ref(&node))) {
            self.focus_at(index, cx);
        }
    }

    /// ⌥↵'s addressed form: follows the relationship named from the node named, by its pill, or
    /// on along the relationship the node was reached through.
    pub(crate) fn follow_from(
        &mut self,
        action: &FollowFrom,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let named = NodeId {
            type_name: action.type_name.clone(),
            id: action.id.clone(),
        };
        if self.refused_undrawn(std::slice::from_ref(&named), window, cx) {
            return;
        }
        let node = node_ref(&named);
        let start = match &action.relationship {
            None => self.index_of(&SceneId::Node(node.clone())),
            Some(relationship) => {
                let Some(group) = self.relationship_of(&node, relationship, cx) else {
                    let reason = format!("{} has no relationship {relationship}.", node.type_name);
                    self.refuse(reason, window, cx);
                    return;
                };
                let pill = self.index_of(&SceneId::Hub(GroupKey::new(node.clone(), group)));
                if pill.is_none() {
                    let reason = format!(
                        "{} {} shows no {relationship} on this canvas: expand it first.",
                        node.type_name, node.id
                    );
                    self.refuse(reason, window, cx);
                    return;
                }
                pill
            }
        };
        let started = start.is_some_and(|index| self.start_follow(index, cx));
        if !started {
            let reason = match &action.relationship {
                Some(relationship) => format!(
                    "{relationship} is not a relationship to one node, which is what is followed."
                ),
                None => format!(
                    "{} {} was not reached through a relationship to one node: name the relationship to follow.",
                    node.type_name, node.id
                ),
            };
            self.refuse(reason, window, cx);
        }
    }

    /// The zoom keys' addressed form: zooms to the level named, within the canvas's reach.
    pub(crate) fn zoom_to_level(
        &mut self,
        action: &ZoomTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !action.zoom.is_finite() || action.zoom <= 0. {
            let reason = format!(
                "{} is not a zoom: 1 draws the chips at their own size.",
                action.zoom
            );
            self.refuse(reason, window, cx);
            return;
        }
        self.zoom_to(action.zoom, window, cx);
    }

    /// The canvas as the workspace snapshot describes it (spec 055); none for the schema's map,
    /// which has its own view.
    pub(crate) fn described(&self, cx: &App) -> Option<TabShows> {
        if self.schema_walk.is_some() {
            return None;
        }
        let state = self.exploration.read(cx).state();
        let root = self.walk.as_ref().map(|(root, _)| node_id(root));
        let expanded = match (&state.root, self.draws_exploration()) {
            (Some(root), true) => state
                .expanded
                .iter()
                .filter(|path| path.ends_at_node())
                .map(|path| node_id(path.node(root)))
                .collect(),
            _ => Vec::new(),
        };
        let mut relationships: Vec<NodeRelationship> = match (&state.root, self.draws_exploration())
        {
            (Some(root), true) => state
                .expanded
                .iter()
                .filter_map(|path| {
                    Some(NodeRelationship {
                        node: node_id(path.node(root)),
                        relationship: graph_store::relationship_key(path.last_group()?),
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        relationships.sort();
        relationships.dedup();
        let nodes = |ids: &mut dyn Iterator<Item = &SceneId>| -> Vec<NodeId> {
            ids.filter_map(|id| match id {
                SceneId::Node(node) => Some(node_id(node)),
                _ => None,
            })
            .collect()
        };
        // The numbers the canvas draws: each relationship's "+K more", and the banner's.
        let mut limits: Vec<RelationshipLimit> = Vec::new();
        for short in &self.scene.undrawn {
            let node = node_id(&short.key.node);
            let relationship = graph_store::relationship_key(&short.key.group);
            match limits
                .iter_mut()
                .find(|limit| limit.node == node && limit.relationship == relationship)
            {
                // A relationship grouped by a value is drawn as its parts: counted together.
                Some(limit) => {
                    limit.count += short.count;
                    limit.drawn += short.drawn;
                    limit.not_shown = limit.count.saturating_sub(limit.drawn);
                }
                None => limits.push(RelationshipLimit {
                    node,
                    relationship,
                    count: short.count,
                    drawn: short.drawn,
                    not_shown: short.count.saturating_sub(short.drawn),
                }),
            }
        }
        limits.sort_by(|a, b| {
            (&a.node.type_name, &a.node.id, &a.relationship).cmp(&(
                &b.node.type_name,
                &b.node.id,
                &b.relationship,
            ))
        });
        let capped = self.scene.capped.as_ref().map(|(not_shown, _)| NodeCap {
            not_shown: *not_shown,
            limit: self.scene.cap,
        });
        let exploration = self.exploration.read(cx);
        let mut second_level: Vec<NodeRelationship> = exploration
            .second_level()
            .iter()
            .map(|key| NodeRelationship {
                node: node_id(&key.node),
                relationship: graph_store::relationship_key(&key.group),
            })
            .collect();
        second_level.sort();
        second_level.dedup();
        let reading = self.draws_exploration() && exploration.reading();
        let laying_out = self.layout_owed || self.layout_task.is_some();
        let pending =
            (reading || laying_out || !second_level.is_empty()).then_some(CanvasPending {
                reading,
                laying_out,
                second_level,
            });
        // A pin's key names a node as `node:<type>/<id>`; a relationship's pill is not a node.
        let pinned = self
            .pinned
            .keys()
            .filter_map(|key| key.strip_prefix("node:")?.split_once('/'))
            .map(|(type_name, id)| NodeId {
                type_name: type_name.to_owned(),
                id: id.to_owned(),
            })
            .collect();
        Some(TabShows::Canvas(CanvasShows {
            root,
            expanded: CanvasShows::ordered(expanded),
            relationships,
            limits,
            capped,
            selected: nodes(&mut self.selected.iter()).into_iter().next(),
            marked: CanvasShows::ordered(nodes(&mut self.marked.iter())),
            hidden: CanvasShows::ordered(self.hidden.iter().map(node_id).collect()),
            pinned: CanvasShows::ordered(pinned),
            drawn: self.node_count,
            fitted: !self.camera_touched || self.fit_pending,
            center: [self.center.x.round() as i64, self.center.y.round() as i64],
            zoom: self.zoom,
            pending,
        }))
    }

    /// Starts a walk from the selected node in a tab of its own, as the tree's Re-root does and
    /// the chip menu's "Canvas from here": this walk stays as it is.
    pub(crate) fn reroot_here(
        &mut self,
        _: &RerootHere,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(SceneId::Node(node)) = self.selected.clone() else {
            return;
        };
        window.dispatch_action(
            Box::new(ShowNodeOnCanvas {
                type_name: node.type_name,
                id: node.id,
                at_commit: self.held_at(),
                preview: true,
            }),
            cx,
        );
    }
}
