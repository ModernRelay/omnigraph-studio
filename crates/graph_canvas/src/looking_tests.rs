//! The lenses on a canvas (spec 058): each turns on and off without moving a chip, a placed
//! chip stays through a filter and an expansion, and a lens that names a chip no longer drawn
//! lets go.

use super::*;
use crate::lens::tests::scene;
use gpui::VisualTestContext;
use studio_actions::canvas::{
    ConnectNodes, FindConnection, IsolateNeighbourhood, ShowAllRelationships,
    ToggleConnectionSteps, ToggleRelationship,
};

fn canvas_with_scene(
    cx: &mut gpui::TestAppContext,
) -> (Entity<GraphCanvas>, &mut VisualTestContext) {
    cx.update(studio_theme::init_test);
    let (session, _served) = graph_store::test_server::followed_session(
        "node Person {\n  slug: String @key\n  name: String\n}\n",
        |_| serde_json::json!([{ "id": "p1", "label": "Ada", "n": 0 }]),
        cx,
    );
    cx.run_until_parked();
    let (canvas, cx) = cx.add_window_view(|_, cx| {
        GraphCanvas::new(session, NodeRef::new("Person", "ada"), None, cx)
    });
    cx.run_until_parked();
    canvas.update(cx, |canvas, cx| lay_out(canvas, scene(), cx));
    (canvas, cx)
}

/// Lays `scene` out as the canvas does, with each chip at a place of its own.
fn lay_out(canvas: &mut GraphCanvas, scene: Scene, cx: &mut Context<GraphCanvas>) {
    let texts: Vec<paint::ChipText> = scene
        .nodes
        .iter()
        .map(|node| paint::chip_text(node, &|text: &str, _, _| text.len() as f32 * 7.))
        .collect();
    let positions: Vec<Vec2> = (0..scene.nodes.len())
        .map(|index| Vec2::new((index % 3) as f32 * 200., (index / 3) as f32 * 60.))
        .collect();
    let widths = vec![40.; scene.nodes.len()];
    canvas.apply_layout(scene, texts, widths, positions, cx);
}

fn at(canvas: &GraphCanvas, name: &str) -> usize {
    canvas
        .index_of(&SceneId::Node(NodeRef::new("Person", name)))
        .expect("drawn")
}

#[gpui::test]
async fn isolating_a_node_hides_the_rest_moves_nothing_and_undoes(cx: &mut gpui::TestAppContext) {
    let (canvas, cx) = canvas_with_scene(cx);
    canvas.update_in(cx, |canvas, window, cx| {
        let before = canvas.positions.clone();
        let bo = at(canvas, "bo");
        canvas.select(Some(bo), cx);
        canvas.isolate_neighbourhood(&IsolateNeighbourhood, window, cx);
        // bo, its parent relationship with ada and cy, its own with di.
        assert_eq!(canvas.looked.shown_nodes, 4);
        assert!(!canvas.is_shown(at(canvas, "ed")), "another relationship's");
        assert_eq!(canvas.positions, before, "no chip moved");
        canvas.isolate_neighbourhood(&IsolateNeighbourhood, window, cx);
        assert!(canvas.lenses.isolated.is_none());
        assert!(!canvas.looked.hides_any(), "everything is shown again");
        assert_eq!(canvas.positions, before);
    });
}

#[gpui::test]
async fn a_filter_keeps_every_place_and_a_placed_chip_through_an_expansion(
    cx: &mut gpui::TestAppContext,
) {
    let (canvas, cx) = canvas_with_scene(cx);
    canvas.update_in(cx, |canvas, window, cx| {
        let before = canvas.positions.clone();
        canvas.toggle_relationship(
            &ToggleRelationship {
                relationship: "out:Knows".into(),
            },
            window,
            cx,
        );
        assert!(canvas.is_shown(at(canvas, "ed")));
        assert!(!canvas.is_shown(at(canvas, "bo")));
        assert_eq!(canvas.positions, before, "hiding moves nothing");
        // The person places ed by hand; the walk then grows (a new node under ed's
        // relationship) and is laid out again with ed pinned where it was put.
        let ed = SceneId::Node(NodeRef::new("Person", "ed"));
        canvas.pinned.insert(
            pin_key(&ed).expect("a node can be placed"),
            Vec2::new(500., 500.),
        );
        let mut grown = scene();
        let mut extra = grown.nodes[7].clone();
        extra.id = SceneId::Node(NodeRef::new("Person", "fay"));
        extra.label = "fay".into();
        extra.kind = SceneKind::Node {
            node: NodeRef::new("Person", "fay"),
            root: false,
            expanded: false,
        };
        extra.parent = Some(6);
        grown.nodes.push(extra);
        grown.edges.push(model::SceneEdge { from: 6, to: 9 });
        lay_out(canvas, grown, cx);
        let ed_at = at(canvas, "ed");
        assert_eq!(
            canvas.positions[ed_at],
            Vec2::new(500., 500.),
            "placed ed stays"
        );
        assert!(canvas.is_shown(ed_at), "still shown");
        assert!(
            canvas.is_shown(at(canvas, "fay")),
            "new through WorksAt shows"
        );
        assert!(
            !canvas.is_shown(at(canvas, "bo")),
            "the filter holds as the walk grows"
        );
        canvas.show_all_relationships(&ShowAllRelationships, window, cx);
        assert!(!canvas.looked.hides_any());
    });
}

#[gpui::test]
async fn a_connection_lights_its_path_and_says_when_there_is_none(cx: &mut gpui::TestAppContext) {
    let (canvas, cx) = canvas_with_scene(cx);
    canvas.update_in(cx, |canvas, window, cx| {
        let node = |id: &str| studio_actions::NodeId {
            type_name: "Person".into(),
            id: id.into(),
        };
        canvas.connect_nodes(
            &ConnectNodes {
                from: Some(node("di")),
                to: Some(node("cy")),
            },
            window,
            cx,
        );
        let Some(lens::Search::Found(found)) = &canvas.looked.search else {
            panic!("di reaches cy");
        };
        assert_eq!(found.steps, 3);
        // ada's Knows chip is crossed twice and lit once.
        assert_eq!(canvas.looked.on_path.len(), found.chips.len() - 1);
        // Again takes it away.
        canvas.find_connection(&FindConnection, window, cx);
        assert!(canvas.looked.search.is_none() && canvas.looked.on_path.is_empty());
    });
}

#[gpui::test]
async fn a_lens_on_a_chip_no_longer_drawn_lets_go(cx: &mut gpui::TestAppContext) {
    let (canvas, cx) = canvas_with_scene(cx);
    canvas.update_in(cx, |canvas, window, cx| {
        let di = at(canvas, "di");
        canvas.select(Some(di), cx);
        canvas.isolate_neighbourhood(&IsolateNeighbourhood, window, cx);
        assert!(canvas.lenses.isolated.is_some());
        // The walk is laid out again without di.
        let mut smaller = scene();
        smaller.nodes.truncate(4);
        smaller.edges.retain(|e| e.from < 4 && e.to < 4);
        lay_out(canvas, smaller, cx);
        assert!(
            canvas.lenses.isolated.is_none(),
            "let go of a chip that is gone"
        );
        assert!(!canvas.looked.hides_any());
    });
}

#[gpui::test]
async fn the_steps_of_a_connection_open_and_close_with_it(cx: &mut gpui::TestAppContext) {
    let (canvas, cx) = canvas_with_scene(cx);
    canvas.update_in(cx, |canvas, window, cx| {
        // Nothing to disclose before there is a connection.
        canvas.toggle_connection_steps(&ToggleConnectionSteps, window, cx);
        assert!(!canvas.steps_open);
        let node = |id: &str| studio_actions::NodeId {
            type_name: "Person".into(),
            id: id.into(),
        };
        canvas.connect_nodes(
            &ConnectNodes {
                from: Some(node("di")),
                to: Some(node("cy")),
            },
            window,
            cx,
        );
        canvas.toggle_connection_steps(&ToggleConnectionSteps, window, cx);
        assert!(canvas.steps_open);
        canvas.toggle_connection_steps(&ToggleConnectionSteps, window, cx);
        assert!(!canvas.steps_open);
    });
}
