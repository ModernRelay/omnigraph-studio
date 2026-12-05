//! The canvas's actions that name their nodes by id: what a person reached only by pointer
//! (selecting a node, expanding several nodes' neighbourhoods, collapsing, showing more,
//! hiding, pinning, starting a walk from a node), from the palette and by the marked nodes.

use studio_actions::NodeId;
use studio_actions::canvas::{
    CollapseNodes, ExpandNeighbourhood, HideNodes, PinNodes, RerootHere, SelectNode, ShowHidden,
    ShowMore, UnpinNodes,
};

use super::*;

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
        _: &mut Window,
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
        let id = SceneId::Node(node);
        if let Some(index) = self.index_of(&id) {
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
        let (depth, confirm) = (expansion.depth.max(1), expansion.confirm);
        let asks = plan.opening.asks() && !confirm;
        let (opening_nodes, opening_reads) = (plan.opening.nodes, plan.opening.reads);
        let expand = move |_: &mut Window, cx: &mut App| {
            exploration.update(cx, |e, cx| {
                e.expand_planned(&plan, relationships, depth, limit, confirm, cx)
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
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.target_ids(&action.nodes);
        self.close_all(&ids, cx);
    }

    /// Shows more of a relationship's neighbours, as its "+K more" does.
    pub(crate) fn show_more_of(
        &mut self,
        action: &ShowMore,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(key) = self.more_key(action, cx) {
            self.show_more(key, cx);
        }
    }

    /// The relationship an action shows more of: the one named, else the selected one's.
    fn more_key(&self, action: &ShowMore, cx: &App) -> Option<GroupKey> {
        match (&action.node, &action.relationship) {
            (Some(node), Some(relationship)) => {
                let schema = self.session.read(cx).schema_model()?;
                let group = schema
                    .relationships_of(&node.type_name)
                    .iter()
                    .find(|group| graph_store::relationship_key(group) == *relationship)?
                    .clone();
                Some(GroupKey::new(node_ref(node), group))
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
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A query's result picture draws its result whole.
        if !self.draws_exploration() {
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

    pub(crate) fn pin_nodes(&mut self, action: &PinNodes, _: &mut Window, cx: &mut Context<Self>) {
        let ids = self.target_ids(&action.nodes);
        self.pin_marked(&ids, cx);
    }

    pub(crate) fn unpin_nodes(
        &mut self,
        action: &UnpinNodes,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.target_ids(&action.nodes);
        self.unpin(&ids, cx);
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
