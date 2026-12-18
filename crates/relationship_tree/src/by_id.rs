//! The tree's actions that name their nodes by id: selecting a node's row, expanding several
//! nodes' neighbourhoods and collapsing them, from the palette and by the selected node.

use studio_actions::NodeId;
use studio_actions::tree::{CollapseNodes, ExpandNeighbourhood, SelectNode};

use super::*;

fn node_ref(node: &NodeId) -> NodeRef {
    NodeRef::new(node.type_name.clone(), node.id.clone())
}

impl RelationshipTree {
    /// The first row shown of `node`, the shallowest.
    fn row_of(&self, node: &NodeRef) -> Option<usize> {
        self.visible.iter().position(|ix| {
            matches!(&self.entries[*ix].kind, EntryKind::Node { node: shown, .. } if shown == node)
        })
    }

    /// The nodes an action names, else the selected row's node.
    fn target_nodes(&self, nodes: &[NodeId]) -> Vec<NodeRef> {
        if !nodes.is_empty() {
            return nodes.iter().map(node_ref).collect();
        }
        match self.selected_entry().map(|entry| &entry.kind) {
            Some(EntryKind::Node { node, .. }) => vec![node.clone()],
            _ => Vec::new(),
        }
    }

    pub(crate) fn select_node(
        &mut self,
        action: &SelectNode,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // None named: the node the tree starts from, its first row.
        let row = if action.id.is_empty() {
            (!self.visible.is_empty()).then_some(0)
        } else {
            self.row_of(&NodeRef::new(action.type_name.clone(), action.id.clone()))
        };
        if let Some(row) = row {
            self.select_row(row, cx);
        }
    }

    /// Expands the nodes' neighbourhoods through the exploration, as Expand all does, asked
    /// first past what opens without asking unless the action brings its answer.
    pub(crate) fn expand_neighbourhood(
        &mut self,
        action: &ExpandNeighbourhood,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let expansion = &action.expansion;
        if let Some(reason) = expansion.depth_refusal() {
            match studio_workspace::workspace_for(window) {
                Some(workspace) => studio_workspace::toast_from(
                    &workspace.downgrade(),
                    studio_workspace::ToastKind::Error,
                    reason,
                    cx,
                ),
                None => studio_actions::registry::decline(reason, cx),
            }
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
        let limit = expansion
            .limit_per_relationship
            .unwrap_or(self.exploration.read(cx).page_size(cx) as usize)
            .max(1);
        let exploration = self.exploration.clone();
        let relationships = expansion.relationships.clone();
        let (depth, confirm) = (expansion.depth, expansion.confirm);
        let asks = plan.opening.asks() && !confirm;
        let (opening_nodes, opening_reads) = (plan.opening.nodes, plan.opening.reads);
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
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let nodes = self.target_nodes(&action.nodes);
        let paths: Vec<graph_store::ExplorePath> = self
            .entries
            .iter()
            .filter(|entry| {
                matches!(&entry.kind, EntryKind::Node { node, expanded: true, .. } if nodes.contains(node))
            })
            .map(|entry| entry.path.clone())
            .collect();
        if !paths.is_empty() {
            self.with_exploration(cx, |e, cx| e.set_open(&paths, false, cx));
        }
    }
}
