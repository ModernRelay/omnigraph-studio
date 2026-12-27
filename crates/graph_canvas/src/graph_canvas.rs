//! The graph canvas (spec 006): a growing neighbourhood of real nodes, drawn from the
//! session's shared [`Exploration`], so the relationship tree and the canvas always show the
//! same walk, and a query's result nodes. The schema's types have a page of their own, the
//! ontology ([`ontology`]).
//!
//! One `canvas()` element paints everything: dashed lines and chips as quads, a chip's name
//! above a zoom threshold and its letter mark (a hub, a dot) below it. Layout runs on a
//! background thread (`layout::walk_positions`); the main thread only paints. Nodes already
//! drawn never move.
//!
//! Layer 5 (`docs/architecture.md`). Plan: `specs/006-graph-canvas/plan.md`.

mod by_id;
mod domains;
mod layout;
#[cfg(feature = "bench-support")]
pub use layout::{Spacing, result_like, walk_positions};
mod model;
#[cfg(test)]
mod motion_tests;
mod ontology;
mod paint;
mod schema_walk;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    App, AppContext as _, Bounds, ContentMask, Context, Entity, EventEmitter, FocusHandle,
    Focusable, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PinchEvent, Pixels,
    Point, Render, ScrollEvent, SharedString, Size, Subscription, Task, Window, canvas, point, px,
};
use graph_store::{
    EntryKind, Exploration, ExplorationEvent, ExplorePath, GraphSession, GroupKey, Loadable,
    Neighbour, NodeRef, PageStatus, SessionEvent, SetRoots,
};
use studio_actions::canvas::{
    ClearSelection, CollapseNode, ExpandNode, FitToWindow, FocusSelected, FollowRelationship,
    MoveDown, MoveLeft, MoveRight, MoveUp, OpenSelectedPage, ResetLayout, SelectAll, WalkBack,
    WalkForward, ZoomIn, ZoomOut,
};
use studio_actions::graph::{
    OpenMap, OpenNodePage, OpenType, ResultNode, ShowNodeInTree, ShowNodeOnCanvas, ShowResultTable,
    ShowResultsOnCanvas, ShowSetInTree,
};
use studio_actions::workspace::Refresh;
use studio_actions::{ViewKind, ViewLink};
use studio_settings::StudioSettings;
use studio_ui::ds::Tipped;
use studio_ui::ds::space;
use studio_workspace::{Inspected, InspectedNode, Item, ItemEvent, SavedItem, Workspace};
use ui::prelude::*;

use layout::{LayoutKind, LayoutNode, Vec2};
use model::{HUB_STEP, Scene, SceneId, SceneKind, SceneNode};
use studio_ui::ds::menu::ContextMenu;
use studio_ui::motion::{self, Glide, Glides};

/// The closest the view zooms in.
const MAX_ZOOM: f32 = 2.;
/// How far one Zoom In or Zoom Out goes.
const ZOOM_STEP: f32 = 1.25;
/// The furthest a schema canvas zooms out on its own to show what an expansion opened:
/// further, its names are too small to read.
const REVEAL_MIN_ZOOM: f32 = 0.55;
/// The room kept between what an expansion shows and the canvas's edges, in screen pixels:
/// the floating controls stand there.
const REVEAL_MARGIN: f32 = 64.;
/// Half a chip's height, at zoom 1, for what an expansion shows.
const REVEAL_HALF_HEIGHT: f32 = 16.;
/// The room, in pixels, kept between the selected chip and the canvas's edge when the canvas's
/// size changes under a view the person placed ([`GraphCanvas::keep_selected_in`]).
const KEEP_MARGIN: f32 = 24.;

/// Registers the canvas's keys and the actions that open it.
pub fn init(cx: &mut App) {
    studio_workspace::register_item_kind(
        cx,
        ontology::ONTOLOGY_KIND,
        |data, workspace, window, cx| {
            let focus = ontology::saved_focus(data);
            if let Some(page) = open_ontology(workspace, false, window, cx)
                && let Some(focus) = focus
            {
                page.update(cx, |page, cx| page.focus_on(&focus, cx));
            }
        },
    );
    studio_workspace::register_item_kind(cx, "canvas", |data, workspace, window, cx| {
        let pinned = pins_from_json(data);
        let root = data
            .get("type_name")
            .and_then(serde_json::Value::as_str)
            .zip(data.get("id").and_then(serde_json::Value::as_str))
            .map(|(type_name, id)| NodeRef::new(type_name, id));
        match root {
            Some(root) => {
                let at_commit = data
                    .get("at_commit")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                if let Some(canvas) = open_canvas(workspace, root, at_commit, false, window, cx) {
                    canvas.update(cx, |canvas, cx| canvas.restore_pins(pinned, cx));
                }
            }
            // A canvas from before each had a root: no tab to come back as, but where the person
            // placed things stays, for each new canvas on this graph (spec 020).
            None => adopt_positions(workspace, pinned, cx),
        }
    });
    cx.observe_new(|workspace: &mut Workspace, window, _cx| {
        if window.is_none() {
            return;
        }
        workspace.register_action(|workspace, action: &ShowResultsOnCanvas, window, cx| {
            let Some(session) = workspace.session().cloned() else {
                return;
            };
            let action = action.clone();
            // A result of a query tab is one canvas, whatever rows it holds now; any other is a
            // canvas of its own each time.
            let key = match &action.from {
                Some(from) => result_key(&session.read(cx).graph_id, from),
                None => format!(
                    "canvas-results:{}",
                    NEXT_RESULTS.load(std::sync::atomic::Ordering::Relaxed)
                )
                .into(),
            };
            let shown = action.clone();
            let canvas = workspace.open_item::<GraphCanvas>(key, window, cx, move |_, cx| {
                GraphCanvas::with_results(session, &action, cx)
            });
            if let Some(canvas) = canvas.filter(|_| shown.from.is_some()) {
                canvas.update(cx, |canvas, cx| canvas.show_result(&shown, cx));
            }
        });
        workspace.register_action(|workspace, action: &OpenMap, window, cx| {
            open_ontology(workspace, action.preview, window, cx);
        });
        workspace.register_action(|workspace, action: &ShowNodeOnCanvas, window, cx| {
            let node = NodeRef::new(action.type_name.clone(), action.id.clone());
            show_node_on_canvas(
                workspace,
                node,
                action.at_commit.clone(),
                action.preview,
                window,
                cx,
            );
        });
    })
    .detach();
}

fn open_ontology(
    workspace: &mut Workspace,
    preview: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<ontology::OntologyPage>> {
    let session = workspace.session()?.clone();
    let key = ontology::ontology_key(&session.read(cx).graph_id);
    workspace.open_item_with::<ontology::OntologyPage>(key, preview, window, cx, |_window, cx| {
        ontology::OntologyPage::new(session, cx)
    })
}

/// `ShowNodeOnCanvas`: a canvas walking from `root`, which opens once the node is read, so a
/// canvas never opens on a node that does not exist: the read's words say why in a toast, and
/// nothing opens (spec 006). The read is the walk's own root read (`Exploration::for_walk`),
/// which the canvas then draws, so the node is read once; a walk that read it already opens at
/// once.
fn show_node_on_canvas(
    workspace: &mut Workspace,
    root: NodeRef,
    at_commit: Option<String>,
    preview: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(session) = workspace.session().cloned() else {
        return;
    };
    let walk = Exploration::for_walk(&session, root.clone(), at_commit.clone(), cx);
    match root_read(&walk, cx) {
        Some(Ok(())) => {
            open_canvas(workspace, root, at_commit, preview, window, cx);
        }
        Some(Err(message)) => {
            workspace.show_toast(studio_workspace::ToastKind::Error, message, cx);
        }
        None => {
            let (workspace, window) = (cx.entity().downgrade(), window.window_handle());
            when_root_read(walk, cx, move |read, cx| {
                window
                    .update(cx, |_, window, cx| {
                        workspace.update(cx, |workspace, cx| match read {
                            Ok(()) => {
                                open_canvas(workspace, root, at_commit, preview, window, cx);
                            }
                            Err(message) => workspace.show_toast(
                                studio_workspace::ToastKind::Error,
                                message,
                                cx,
                            ),
                        })
                    })
                    .ok();
            });
        }
    }
}

/// What a walk's read of its root said: `Ok` when the graph has the node, else the read's words;
/// none while it is out.
fn root_read(walk: &Entity<Exploration>, cx: &App) -> Option<Result<(), String>> {
    match &walk.read(cx).state().root_status {
        Loadable::Loaded(()) => Some(Ok(())),
        Loadable::Failed(message) => Some(Err(message.clone())),
        Loadable::NotLoaded | Loadable::Loading => None,
    }
}

/// Calls `then` once `walk` has read its root ([`root_read`]). The observer keeps the walk, and
/// itself, until the read lands, so a canvas opened then draws the walk read.
fn when_root_read(
    walk: Entity<Exploration>,
    cx: &mut App,
    then: impl FnOnce(Result<(), String>, &mut App) + 'static,
) {
    let observer: Rc<RefCell<Option<Subscription>>> = Rc::default();
    let slot = observer.clone();
    let mut then = Some(then);
    let held = walk.clone();
    let subscription = cx.observe(&walk, move |_, cx| {
        let Some(read) = root_read(&held, cx) else {
            return;
        };
        if let Some(then) = then.take() {
            then(read, cx);
        }
        // Let go once this notification has been handled: the walk lives on in the canvas.
        let slot = slot.clone();
        cx.defer(move |_| drop(slot.borrow_mut().take()));
    });
    *observer.borrow_mut() = Some(subscription);
}

fn open_canvas(
    workspace: &mut Workspace,
    root: NodeRef,
    at_commit: Option<String>,
    preview: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<GraphCanvas>> {
    let session = workspace.session()?.clone();
    let key = canvas_key(&session.read(cx).graph_id, &root, at_commit.as_deref());
    workspace.open_item_with::<GraphCanvas>(key, preview, window, cx, |_window, cx| {
        GraphCanvas::new(session, root, at_commit, cx)
    })
}

/// Keeps a saved root-less canvas's placed nodes on the graph's session.
fn adopt_positions(
    workspace: &mut Workspace,
    pinned: HashMap<String, Vec2>,
    cx: &mut Context<Workspace>,
) {
    let Some(session) = workspace.session().cloned() else {
        return;
    };
    session.update(cx, |session, _| {
        for (key, at) in pinned {
            session.canvas_positions.insert(key, [at.x, at.y]);
        }
    });
}

/// The tab of a query result's canvas (spec 061): one per query tab, whatever rows it holds
/// now.
fn result_key(graph_id: &str, from: &str) -> SharedString {
    format!("canvas-result:{graph_id}:{from}").into()
}

fn canvas_key(graph_id: &str, root: &NodeRef, at_commit: Option<&str>) -> SharedString {
    let key = format!("canvas:{graph_id}:{}:{}", root.type_name, root.id);
    match at_commit {
        Some(commit) => format!("{key}@{commit}").into(),
        None => key.into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// A walk from one node, or from the nodes a query's result holds (spec 061): both are one
    /// exploration, and the result's nodes are its roots.
    Explore,
    /// The schema's types, walked from one ([`schema_walk`]).
    Schema,
}

/// Asked of the page holding a schema canvas: show a type's description and properties.
pub(crate) enum TypeEvent {
    Details(String),
}

/// The query result a canvas draws the nodes of (spec 061): its nodes are the walk's roots, and
/// the pairs of them that share a row are drawn joined.
struct ResultsData {
    title: String,
    nodes: Vec<(NodeRef, Option<String>)>,
    links: Vec<(usize, usize)>,
    /// The commit the result was read at, when its query was held at one.
    at_commit: Option<String>,
    /// The commit the rows were read at while the canvas follows its branch.
    snapshot: Option<String>,
    /// The query tab that read it, by key: this canvas, the result's tree and its table are
    /// that tab's modes. None for a result nothing can go back to.
    from: Option<String>,
}

impl ResultsData {
    /// The nodes as the walk's roots.
    fn roots(&self) -> SetRoots {
        SetRoots::Listed(
            self.nodes
                .iter()
                .map(|(node, label)| Neighbour {
                    node: node.clone(),
                    label: label.clone(),
                    edge: Vec::new(),
                })
                .collect(),
        )
    }

    /// The nodes as an action names them.
    fn result_nodes(&self) -> Vec<ResultNode> {
        self.nodes
            .iter()
            .map(|(node, label)| ResultNode {
                type_name: node.type_name.clone(),
                id: node.id.clone(),
                label: label.clone(),
            })
            .collect()
    }
}

/// Results canvases are tabs of their own, one per showing.
static NEXT_RESULTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

/// Where the view looks and how close: what a camera glide moves.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Camera {
    center: Vec2,
    zoom: f32,
}

impl Glides for Camera {
    /// Zoom moves on a log scale, so a glide zooms at an even pace and changes of zoom add up
    /// as factors.
    type Delta = (Vec2, f32);
    fn toward(&self, to: &Self) -> (Vec2, f32) {
        (to.center - self.center, (to.zoom / self.zoom).ln())
    }
    fn moved(&self, (center, zoom): (Vec2, f32), t: f32) -> Self {
        Camera {
            center: self.center + center * t,
            zoom: self.zoom * (zoom * t).exp(),
        }
    }
    fn unseen((center, zoom): (Vec2, f32)) -> bool {
        center.length() < 0.01 && zoom.abs() < 1e-4
    }
}

impl Glides for Vec2 {
    type Delta = Vec2;
    fn toward(&self, to: &Self) -> Vec2 {
        *to - *self
    }
    fn moved(&self, by: Vec2, t: f32) -> Self {
        *self + by * t
    }
    /// Half a world unit: less than a pixel at any zoom a chip is drawn whole at.
    fn unseen(delta: Vec2) -> bool {
        delta.length() <= 0.5
    }
}

struct Drag {
    start: Point<Pixels>,
    center: Vec2,
    moved: bool,
    /// How far the pointer has moved since the drag began, in world units.
    delta: Vec2,
    /// A drag that began on a node or a relationship pill moves it (from where it was)
    /// instead of the view.
    node: Option<(usize, Vec2)>,
    /// It began on a chip: once a relayout removes the chip, it moves nothing, rather than
    /// turning into a pan by the whole distance dragged so far.
    took_chip: bool,
    /// What moves with it: a node's pills not placed by hand, and their "+K more"; with
    /// several chips marked, the other marked chips too.
    followers: Vec<(usize, Vec2)>,
    /// A drag begun with ⇧ on empty space draws an area instead of moving the view.
    area: bool,
    /// Chips that were gliding when the press took them, held where they were drawn, with the
    /// places they were going to: a press that ends without a drag lets them glide on.
    held: Vec<(usize, Vec2)>,
    /// The scene the indices above are in. Reads that finish during the drag lay the canvas
    /// out again, which can move a chip to another index or remove it.
    scene: Arc<Scene>,
}

impl Drag {
    /// Whether it pans the view: a drag begun on empty space.
    fn pans(&self) -> bool {
        self.node.is_none() && !self.took_chip
    }

    /// Points the drag's indices into `scene`, by the chips' ids, when the canvas was laid out
    /// again since; a chip no longer drawn stops moving.
    fn follow(&mut self, scene: &Arc<Scene>) {
        if Arc::ptr_eq(&self.scene, scene) {
            return;
        }
        // The layout placed the chips the press held.
        self.held.clear();
        let at = scene.indices();
        let moved = |index: usize| {
            self.scene
                .nodes
                .get(index)
                .and_then(|node| at.get(&node.id).copied())
        };
        self.node = self
            .node
            .and_then(|(index, from)| Some((moved(index)?, from)));
        self.followers = self
            .followers
            .iter()
            .filter_map(|&(index, from)| Some((moved(index)?, from)))
            .collect();
        self.scene = scene.clone();
    }
}

/// What "+K more" does: draws neighbours already read, reads more of a list, opens a value of a
/// grouped relationship, or reads again a page whose read failed.
enum More {
    Drawn,
    Read(GroupKey),
    Open(ExplorePath),
    Retry(GroupKey),
}

/// A layout to work out once the one running is applied ([`GraphCanvas::lay_out`]).
struct PendingLayout {
    generation: u64,
    scene: Scene,
    texts: Vec<paint::ChipText>,
    widths: Vec<f32>,
    place: Box<dyn FnOnce() -> Vec<Vec2> + Send>,
}

/// The key a placed chip is remembered by: a node or a relationship pill. "+K more" follows
/// its pill and is never placed by hand.
fn pin_key(id: &SceneId) -> Option<String> {
    match id {
        SceneId::Node(node) => Some(format!("node:{}/{}", node.type_name, node.id)),
        SceneId::Hub(key) => Some(format!(
            "hub:{}/{}/{}",
            key.node.type_name,
            key.node.id,
            gq_language::builder::relationship_key(&key.group)
        )),
        SceneId::More(_) | SceneId::Note(_) => None,
    }
}

/// The placed nodes of a saved canvas, `{key: [x, y]}`; anything else reads as none.
fn pins_from_json(data: &serde_json::Value) -> HashMap<String, Vec2> {
    data.get("pinned")
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, at)| {
            let at = at.as_array()?;
            let x = at.first()?.as_f64()? as f32;
            let y = at.get(1)?.as_f64()? as f32;
            (x.is_finite() && y.is_finite()).then(|| (key.clone(), Vec2::new(x, y)))
        })
        .collect()
}

fn pins_to_json(pinned: &HashMap<String, Vec2>) -> serde_json::Value {
    let mut keys: Vec<&String> = pinned.keys().collect();
    keys.sort();
    let map: serde_json::Map<String, serde_json::Value> = keys
        .into_iter()
        .map(|key| {
            let at = pinned[key];
            (key.clone(), serde_json::json!([at.x.round(), at.y.round()]))
        })
        .collect();
    serde_json::json!({ "pinned": map })
}

/// A canvas tab: a walk from one node, or a query's result nodes.
pub(crate) struct GraphCanvas {
    session: Entity<GraphSession>,
    exploration: Entity<Exploration>,
    /// The node the walk starts from and the commit it is held at; none on a results canvas.
    walk: Option<(NodeRef, Option<String>)>,
    /// Set for a canvas of query results; such a canvas never shows the exploration.
    results: Option<(usize, Arc<ResultsData>)>,
    /// Set for a canvas of the schema's types; such a canvas never shows the exploration.
    schema_walk: Option<schema_walk::SchemaWalk>,
    focus_handle: FocusHandle,
    scene: Arc<Scene>,
    positions: Arc<Vec<Vec2>>,
    /// Half of each node's chip width at zoom 1, as measured for the layout.
    half_widths: Arc<Vec<f32>>,
    /// What each chip of the scene says, made with the scene rather than on every frame.
    texts: Arc<Vec<paint::ChipText>>,
    /// The scene's node chips, counted with it for the caption and the overlay.
    node_count: usize,
    /// Where each node was drawn, for the explorer's root (or the query, on a results
    /// canvas): such nodes never move.
    known: HashMap<SceneId, Vec2>,
    /// The root the explorer's `known` places are for.
    known_root: Option<NodeRef>,
    /// Nodes the person dragged into place, by [`pin_key`]: kept across layouts and restarts,
    /// with the graph's tabs (spec 006, saved layouts).
    pinned: HashMap<String, Vec2>,
    layout_key: Option<(Mode, Option<NodeRef>)>,
    layout_generation: u64,
    /// The layout being worked out off the main thread, until it is applied: a fit waits
    /// for it, rather than framing the layout it replaces.
    layout_task: Option<Task<()>>,
    /// The newest layout asked for while one runs. A running layout is one poll of the
    /// background executor and cannot be stopped, so the newest waits for it, and those it
    /// replaced never start.
    next_layout: Option<PendingLayout>,
    /// The walk changed since the scene was laid out: it is laid out when the canvas is next
    /// drawn ([`Self::lay_out_owed`]), so a canvas tab behind another lays out nothing.
    layout_owed: bool,
    /// The node cap of the scene last asked for, laid out or on its way.
    requested_cap: usize,
    hub_limits: HashMap<GroupKey, usize>,
    center: Vec2,
    zoom: f32,
    /// The view on its way to `center` and `zoom` (spec 006: the view glides to what it
    /// centres on). Its target is always `center` and `zoom`.
    glide: Option<Glide<Camera>>,
    /// Nodes on their way to their places: new ones grow out of the node they came from. Each
    /// glide's target is the node's place in `positions`.
    appear: HashMap<usize, Glide<Vec2>>,
    /// The person moved the view by hand since the last fit: a resize then leaves it alone.
    camera_touched: bool,
    /// The canvas's size at the last fit, to fit again when it changes.
    fitted_size: Option<Size<Pixels>>,
    /// The canvas's size when it was last drawn: a view the person placed stays where it is
    /// when the size changes, but the selected chip is kept in it ([`Self::keep_selected_in`]).
    drawn_size: Option<Size<Pixels>>,
    fit_zoom: f32,
    fit_pending: bool,
    /// The fit pending is of a walk already drawn (Reset layout): the chips glide to their new
    /// places and the view to the fit, where a new walk's first fit is drawn at once.
    fit_glides: bool,
    center_on: Option<SceneId>,
    /// A schema canvas's expansion under way: once laid out, the view moves just enough to
    /// show what it opened.
    reveal_new: bool,
    selected: Option<SceneId>,
    /// The selected chip's node as the workspace was last told of it ([`ItemEvent::Selected`]):
    /// the inspector shows it.
    inspected: Option<NodeRef>,
    /// Nodes stepped back from with `[`, most recent last, for `]`.
    walked: Vec<SceneId>,
    hovered: Option<usize>,
    /// The cut chip the pointer rested on, shown open (spec 006, "Opened chips").
    opened: Option<SceneId>,
    drag: Option<Drag>,
    /// Chips marked together: by an area drawn with ⇧-drag, a ⇧-click or ⌘-click, or ⌘A.
    marked: HashSet<SceneId>,
    /// The area being drawn, from where the drag began to the pointer, in window pixels.
    area: Option<(Point<Pixels>, Point<Pixels>)>,
    /// The right-click menu and where it opened.
    context_menu: Option<(Entity<ContextMenu>, Point<Pixels>, Subscription)>,
    /// The read ahead for the chip the pointer rests on, once it has rested.
    _prefetch: Option<Task<()>>,
    /// Where the chip the pointer is on sits in the exploration, whose read ahead stops when
    /// the pointer leaves it.
    read_ahead: Option<ExplorePath>,
    /// The wait before the chip the pointer rests on opens.
    _open: Option<Task<()>>,
    /// A rebuild waiting for reads that finish together.
    _loaded: Option<Task<()>>,
    /// Each drawn chip's place in `scene`, by its id: made with the scene, so finding a chip
    /// (the selected one, the one opened, a menu's) walks nothing, at every frame and move.
    scene_index: HashMap<SceneId, usize>,
    /// The camera and placed chips the last frame drew: one that moves them under a pointer
    /// resting on a chip finds the chip under it again once painted ([`Self::hover_at`]).
    drawn: Option<(Camera, usize)>,
    char_widths: CharWidths,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Each node's chip on screen as last painted, for hit testing.
    chips: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    /// A single-target relationship being followed hop after hop ([`FollowRelationship`]).
    follow: Option<Follow>,
    /// Nodes hidden from the canvas, with what hangs off them (`HideNodes`), until
    /// Show hidden.
    hidden: HashSet<NodeRef>,
    /// How many times the canvas was drawn, for the drawing-cost guards (docs/drawing.md).
    #[cfg(test)]
    renders: Cell<usize>,
    _subscriptions: Vec<Subscription>,
}

/// A single-target relationship followed to the end of its chain: the field it waits on to
/// read its target, then the next node's field, until a node has none, the walk comes back
/// to a node on its path, or [`FOLLOW_MAX`] hops are taken.
#[derive(Debug, Clone)]
struct Follow {
    group: gq_language::RelationshipGroup,
    field: ExplorePath,
    hops: usize,
    /// The walk's root it started from: another root ends it.
    root: Option<NodeRef>,
    /// The walk's open paths as the follow's own opening left them: the walk opened or closed
    /// by anything else (a click, ⌫, a collapse of an ancestor) ends it.
    expected: HashSet<ExplorePath>,
    /// The last node it reached (or started from), drawn: where it ends when the next would not
    /// be drawn.
    last: NodeRef,
    /// The view centres on each node reached until the person moves it (a scroll, a pinch, a
    /// pan, a zoom or a fit); the follow then goes on walking and leaves the view where it is.
    recentre: bool,
}

/// Whether `node`'s type has `group` too, so a follow of it goes on from `node`: the same
/// relationship, the same way, to the same type (a manager's manager).
fn continues(
    schema: &gq_language::SchemaModel,
    group: &gq_language::RelationshipGroup,
    node: &NodeRef,
) -> bool {
    schema
        .relationships_of(&node.type_name)
        .iter()
        .any(|own| own == group)
}

/// The most hops one follow takes: a chain longer than this stops there, drawn as far as it
/// went, and following it again goes on from its end (constitution IX).
const FOLLOW_MAX: usize = 100;

impl EventEmitter<ItemEvent> for GraphCanvas {}
impl EventEmitter<TypeEvent> for GraphCanvas {}

impl Focusable for GraphCanvas {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Item for GraphCanvas {
    /// A query's result picture is a canvas too, with no view strip to say so.
    fn view_kind(&self, _cx: &App) -> Option<ViewKind> {
        match self.mode() {
            Mode::Schema => None,
            Mode::Explore => Some(ViewKind::Canvas),
        }
    }

    /// The selected chip's node, read as the canvas reads: held at its commit, or at the commit
    /// it shows, which may be behind the head ("Newer data").
    fn inspected(&mut self, cx: &mut Context<Self>) -> Option<Inspected> {
        let node = self.inspected_node()?;
        Some(Inspected::Node(InspectedNode {
            type_name: node.type_name,
            id: node.id,
            at_commit: self.held_at(),
            snapshot: self.exploration.read(cx).pin().map(str::to_owned),
        }))
    }

    fn tab_title(&self, cx: &App) -> SharedString {
        if let Some((_, results)) = &self.results {
            // A result's mode is said in its tab (spec 061).
            let name = match results.from {
                Some(_) => format!("{} · Canvas", results.title),
                None => results.title.clone(),
            };
            return match &results.at_commit {
                Some(commit) => format!("{name} @ {}", studio_ui::short_commit_id(commit)).into(),
                None => name.into(),
            };
        }
        let Some((root, at_commit)) = &self.walk else {
            return "Canvas".into();
        };
        let state = self.exploration.read(cx).state();
        let name = state.label(root).unwrap_or(&root.id);
        match at_commit {
            Some(commit) => format!("{name} @ {}", studio_ui::short_commit_id(commit)).into(),
            None => name.to_owned().into(),
        }
    }

    /// A walk's views; a query result's modes (spec 061). Another canvas has none.
    fn views(&self, _cx: &App) -> Vec<ViewLink> {
        if self
            .results
            .as_ref()
            .is_some_and(|(_, data)| data.from.is_some())
        {
            return vec![
                ViewLink::to(ViewKind::Table).saying("Back to the result's table"),
                ViewLink::to(ViewKind::Tree).saying("Show the result's nodes as a tree"),
                ViewLink::current(ViewKind::Canvas),
            ];
        }
        if self.walk.is_none() {
            return Vec::new();
        }
        vec![
            ViewLink::to(ViewKind::Page),
            ViewLink::to(ViewKind::Tree),
            ViewLink::current(ViewKind::Canvas),
            ViewLink::to(ViewKind::History),
        ]
    }

    fn view_action(&self, kind: ViewKind, _cx: &App) -> Option<Box<dyn gpui::Action>> {
        if let Some((_, data)) = self
            .results
            .as_ref()
            .filter(|(_, data)| data.from.is_some())
        {
            let selected = match &self.selected {
                Some(SceneId::Node(node)) => Some(studio_actions::NodeId {
                    type_name: node.type_name.clone(),
                    id: node.id.clone(),
                }),
                _ => None,
            };
            return match kind {
                ViewKind::Table => Some(Box::new(ShowResultTable {
                    key: data.from.clone()?,
                    select: selected,
                })),
                ViewKind::Tree => Some(Box::new(ShowSetInTree {
                    title: data.title.clone(),
                    nodes: Some(data.result_nodes()),
                    at_commit: data.at_commit.clone(),
                    snapshot: data.snapshot.clone(),
                    select: selected.as_ref().map(|node| node.id.clone()),
                    select_type: selected.map(|node| node.type_name),
                    from: data.from.clone(),
                    links: data.links.clone(),
                    ..Default::default()
                })),
                _ => None,
            };
        }
        let (root, at_commit) = self.walk.as_ref()?;
        match kind {
            ViewKind::Page => {
                let node = match &self.selected {
                    Some(SceneId::Node(node)) => node.clone(),
                    _ => root.clone(),
                };
                Some(Box::new(OpenNodePage::new(
                    node.type_name,
                    node.id,
                    at_commit.clone(),
                    false,
                )))
            }
            ViewKind::Tree => Some(Box::new(ShowNodeInTree {
                type_name: root.type_name.clone(),
                id: root.id.clone(),
                at_commit: at_commit.clone(),
                preview: true,
            })),
            // The root's history, at the branch head (spec 046).
            ViewKind::History => Some(Box::new(studio_actions::graph::ShowNodeHistory {
                type_name: root.type_name.clone(),
                id: root.id.clone(),
                preview: true,
            })),
            _ => None,
        }
    }

    fn held_at(&self, _cx: &App) -> Option<String> {
        GraphCanvas::held_at(self)
    }

    /// A result's canvas is a mode of the query tab that read it (spec 061).
    fn view_family(&self, cx: &App) -> Option<SharedString> {
        match self
            .results
            .as_ref()
            .and_then(|(_, data)| data.from.clone())
        {
            Some(from) => Some(from.into()),
            None => self.dedupe_key(cx),
        }
    }

    fn thing(&self, _cx: &App) -> Option<studio_actions::Thing> {
        self.walk
            .as_ref()
            .map(|(root, _)| studio_actions::Thing::Node {
                type_name: root.type_name.clone(),
                id: root.id.clone(),
            })
    }

    /// The icons of the Graph panel's rows: the canvas is a walk from a node, a query's result
    /// nodes are a map.
    fn tab_icon(&self, _cx: &App) -> Option<IconName> {
        Some(match self.mode() {
            Mode::Explore if self.results.is_some() => IconName::GitGraph,
            Mode::Explore => IconName::Crosshair,
            Mode::Schema => IconName::GitGraph,
        })
    }

    fn dedupe_key(&self, cx: &App) -> Option<SharedString> {
        match (&self.results, &self.walk) {
            (Some((_, data)), _) if data.from.is_some() => Some(result_key(
                &self.session.read(cx).graph_id,
                data.from.as_deref()?,
            )),
            (Some((seq, _)), _) => Some(format!("canvas-results:{seq}").into()),
            (None, Some((root, at_commit))) => Some(canvas_key(
                &self.session.read(cx).graph_id,
                root,
                at_commit.as_deref(),
            )),
            (None, None) => None,
        }
    }

    /// The exploration canvas comes back after a restart; a results canvas is transient.
    fn serialize(&self, _cx: &App) -> Option<SavedItem> {
        let (root, at_commit) = self.walk.as_ref()?;
        let mut data = pins_to_json(&self.pinned);
        data["type_name"] = root.type_name.clone().into();
        data["id"] = root.id.clone().into();
        data["at_commit"] = at_commit.clone().into();
        Some(SavedItem {
            kind: "canvas".into(),
            data,
        })
    }

    fn is_stale(&self, cx: &App) -> bool {
        self.results.is_none() && self.exploration.read(cx).newer_available()
    }
}

impl GraphCanvas {
    /// Whether the canvas draws the exploration: not a results or a schema canvas.
    fn draws_exploration(&self) -> bool {
        self.schema_walk.is_none()
    }

    /// What the canvas draws: a query's result nodes when it was opened with them (whether or
    /// not they are laid out yet), else the walk from a node.
    fn mode(&self) -> Mode {
        if self.schema_walk.is_some() {
            Mode::Schema
        } else {
            Mode::Explore
        }
    }
}

impl GraphCanvas {
    /// A canvas walking from `root`, starting from where the person placed things on the graph's
    /// canvas of before; a copy, so moving a node here moves it in no other tab (spec 020).
    fn new(
        session: Entity<GraphSession>,
        root: NodeRef,
        at_commit: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let exploration = Exploration::for_walk(&session, root.clone(), at_commit.clone(), cx);
        let pinned = session
            .read(cx)
            .canvas_positions
            .iter()
            .map(|(key, at)| (key.clone(), Vec2::new(at[0], at[1])))
            .collect();
        Self::build(
            session,
            exploration,
            Some((root, at_commit)),
            None,
            pinned,
            cx,
        )
    }

    /// The canvas, of `results` when given: built with them, so it lays out only them, not
    /// the exploration first.
    fn build(
        session: Entity<GraphSession>,
        exploration: Entity<Exploration>,
        walk: Option<(NodeRef, Option<String>)>,
        results: Option<(usize, Arc<ResultsData>)>,
        pinned: HashMap<String, Vec2>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            // The inspector shows the selected chip's node (spec 020).
            cx.observe_self(|this, cx| this.report_selection(cx)),
            cx.subscribe(&exploration, |this, _, event, cx| match event {
                // A results canvas draws none of the exploration, and its tab marks no newer
                // data ([`Self::is_stale`]): the walk's changes are nothing to it.
                ExplorationEvent::Changed | ExplorationEvent::Loaded
                    if !this.draws_exploration() => {}
                ExplorationEvent::Changed => {
                    this._loaded = None;
                    cx.emit(ItemEvent::UpdateTab);
                    this.owe_layout(cx);
                    this.follow_still_wanted(cx);
                    this.advance_follow(cx);
                }
                // Reads that finish together (a node's counts) are laid out in one go.
                ExplorationEvent::Loaded => {
                    this.advance_follow(cx);
                    if this._loaded.is_none() {
                        this._loaded = Some(cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(COALESCE_LOADS).await;
                            this.update(cx, |this, cx| {
                                this._loaded = None;
                                cx.emit(ItemEvent::UpdateTab);
                                this.owe_layout(cx);
                            })
                            .ok();
                        }));
                    }
                }
                // A results canvas keeps its own selection.
                ExplorationEvent::SelectionChanged => {
                    if this.draws_exploration() {
                        this.follow_selection(cx);
                    }
                }
            }),
            // Another writer's schema change shows as newer data, not at once.
            cx.subscribe(&session, |this, _, event: &SessionEvent, cx| {
                if let SessionEvent::SchemaChanged = event {
                    this.rebuild(cx)
                }
            }),
            // A new node cap (the setting, or the graph's own) is drawn at once, so the canvas
            // and its banner never show different limits.
            cx.observe_global::<StudioSettings>(|this, cx| {
                if this.requested_cap != this.node_cap(cx) {
                    this.rebuild(cx);
                }
            }),
        ];
        // A walk opens with the node it starts from selected, so the inspector shows it
        // (spec 020); a query's result picture starts with none.
        let selected = walk.as_ref().map(|(root, _)| SceneId::Node(root.clone()));
        let mut canvas = Self {
            session,
            exploration,
            walk,
            results,
            schema_walk: None,
            focus_handle: cx.focus_handle(),
            scene: Arc::default(),
            positions: Arc::default(),
            half_widths: Arc::default(),
            texts: Arc::default(),
            node_count: 0,
            known: HashMap::new(),
            known_root: None,
            pinned,
            layout_key: None,
            layout_generation: 0,
            layout_task: None,
            next_layout: None,
            layout_owed: false,
            requested_cap: 0,
            hub_limits: HashMap::new(),
            center: Vec2::default(),
            zoom: 1.,
            glide: None,
            fit_glides: false,
            appear: HashMap::new(),
            camera_touched: false,
            fitted_size: None,
            drawn_size: None,
            fit_zoom: 1.,
            fit_pending: true,
            center_on: None,
            reveal_new: false,
            selected,
            inspected: None,
            walked: Vec::new(),
            hovered: None,
            opened: None,
            drag: None,
            marked: HashSet::new(),
            area: None,
            context_menu: None,
            _prefetch: None,
            read_ahead: None,
            _open: None,
            _loaded: None,
            hidden: HashSet::new(),
            scene_index: HashMap::new(),
            drawn: None,
            char_widths: CharWidths::default(),
            bounds: Rc::new(Cell::new(None)),
            chips: Rc::new(RefCell::new(Vec::new())),
            follow: None,
            #[cfg(test)]
            renders: Cell::new(0),
            _subscriptions: subscriptions,
        };
        canvas.rebuild(cx);
        canvas
    }

    /// The data of the result an action names: its nodes, which of them share a row, and where
    /// it was read.
    fn results_data(action: &ShowResultsOnCanvas) -> ResultsData {
        ResultsData {
            title: action.title.clone(),
            nodes: action
                .nodes
                .iter()
                .map(|n| {
                    (
                        NodeRef::new(n.type_name.clone(), n.id.clone()),
                        n.label.clone(),
                    )
                })
                .collect(),
            links: action.links.clone(),
            at_commit: action.at_commit.clone(),
            snapshot: action.snapshot.clone(),
            from: action.from.clone(),
        }
    }

    /// A canvas of a query's result nodes: the nodes are the roots of a walk, which a click
    /// opens to what they relate to (spec 061). Shared with the result's tree when the query
    /// tab it came from is named, so what is open and selected in one is in the other.
    fn with_results(
        session: Entity<GraphSession>,
        action: &ShowResultsOnCanvas,
        cx: &mut Context<Self>,
    ) -> Self {
        let data = Self::results_data(action);
        let seq = NEXT_RESULTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let exploration = match &data.from {
            Some(from) => Exploration::for_result(
                &session,
                from,
                data.roots(),
                data.at_commit.clone(),
                data.snapshot.clone(),
                cx,
            ),
            None => Exploration::for_set(&session, data.roots(), data.at_commit.clone(), cx),
        };
        let select = action.select.clone();
        let mut canvas = Self::build(
            session,
            exploration,
            None,
            Some((seq, Arc::new(data))),
            HashMap::new(),
            cx,
        );
        canvas.select_result_node(select.as_ref(), cx);
        canvas
    }

    /// Takes the result the person asked for now, in the canvas they already have (spec 061):
    /// its nodes, and the node selected where they came from. What is open under a node that is
    /// still there stays open; the camera and the nodes dragged into place stay.
    fn show_result(&mut self, action: &ShowResultsOnCanvas, cx: &mut Context<Self>) {
        let data = Self::results_data(action);
        let (roots, at_commit, snapshot) =
            (data.roots(), data.at_commit.clone(), data.snapshot.clone());
        let seq = self.results.as_ref().map_or(0, |(seq, _)| *seq);
        self.results = Some((seq, Arc::new(data)));
        self.exploration.update(cx, |exploration, cx| {
            exploration.show_result(roots, at_commit, snapshot, cx)
        });
        self.select_result_node(action.select.as_ref(), cx);
        self.owe_layout(cx);
    }

    /// Selects a node of the result, in the walk the tree shares, and here.
    fn select_result_node(
        &mut self,
        node: Option<&studio_actions::NodeId>,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = node else {
            return;
        };
        let node = NodeRef::new(node.type_name.clone(), node.id.clone());
        let listed = self
            .results
            .as_ref()
            .is_some_and(|(_, data)| data.nodes.iter().any(|(n, _)| *n == node));
        if listed {
            let path = ExplorePath::root().child_node(&node);
            self.exploration
                .update(cx, |exploration, cx| exploration.select(Some(path), cx));
        }
        self.selected = Some(SceneId::Node(node));
        cx.notify();
    }

    /// A canvas of the schema's types, walked from `root` expanded, or with every type expanded
    /// when `whole` (spec 006, "Ontology on the canvas").
    pub(crate) fn for_schema(
        session: Entity<GraphSession>,
        root: &str,
        whole: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let exploration = Exploration::unrooted(&session, cx);
        let mut canvas = Self::build(session, exploration, None, None, HashMap::new(), cx);
        canvas.schema_walk = Some(match canvas.session.read(cx).schema_model() {
            Some(schema) if whole => schema_walk::SchemaWalk::whole(&schema, root),
            _ => schema_walk::SchemaWalk::new(root),
        });
        canvas.rebuild(cx);
        canvas
    }

    /// Walks the schema from `root` instead, expanded; the places of what was drawn go.
    pub(crate) fn walk_schema_from(&mut self, root: &str, cx: &mut Context<Self>) {
        if self
            .schema_walk
            .as_ref()
            .is_some_and(|walk| walk.root == root)
        {
            return;
        }
        self.schema_walk = Some(schema_walk::SchemaWalk::new(root));
        self.selected = Some(SceneId::Node(schema_walk::type_ref(root)));
        self.rebuild(cx);
    }

    /// Selects the type `name` on a schema canvas and glides to it, where it is drawn.
    pub(crate) fn show_type(&mut self, name: &str, cx: &mut Context<Self>) {
        let id = SceneId::Node(schema_walk::type_ref(name));
        if let Some(index) = self.index_of(&id) {
            let from = self.camera_now(motion::now(cx));
            self.center = self.positions[index];
            self.zoom = self.zoom.max(1.);
            self.camera_touched = true;
            self.glide_from(from, cx);
        }
        self.selected = Some(id);
        cx.notify();
    }

    /// The type a schema canvas starts from.
    pub(crate) fn schema_root(&self) -> Option<&str> {
        self.schema_walk.as_ref().map(|walk| walk.root.as_str())
    }

    /// The commit this canvas is held at, which what it opens is held at too (spec 020): a
    /// walk's, or the commit a query's result was read at.
    fn held_at(&self) -> Option<String> {
        match (&self.walk, &self.results) {
            (Some((_, at_commit)), _) => at_commit.clone(),
            (None, Some((_, results))) => results.at_commit.clone(),
            (None, None) => None,
        }
    }

    /// The explorer's scene as the exploration stands, under the node cap; none without a
    /// schema.
    fn explore_scene(&self, cx: &App) -> Option<Scene> {
        self.session.read(cx).schema_model()?;
        let exploration = self.exploration.read(cx);
        let entries = exploration.entries();
        // The more of what an expansion asked to be drawn of a relationship and what "+K more"
        // drew: neither takes back what the other drew.
        let mut limits = self.hub_limits.clone();
        for (key, limit) in exploration.expansion_limits() {
            let drawn = limits.entry(key.clone()).or_insert(*limit);
            *drawn = (*drawn).max(*limit);
        }
        let mut scene =
            model::explore_scene(&entries, exploration.state(), &limits, self.node_cap(cx));
        // A result's nodes that share a row are drawn joined: what the query itself related.
        if let Some((_, data)) = &self.results {
            model::join_rows(&mut scene, &data.nodes, &data.links);
        }
        Some(model::without(scene, &self.hidden))
    }

    /// Lays the walk out when the canvas is next drawn ([`Self::layout_owed`]).
    fn owe_layout(&mut self, cx: &mut Context<Self>) {
        self.layout_owed = true;
        cx.notify();
    }

    /// Lays out what the walk's changes left to lay out: called when the canvas is drawn. A
    /// change that leaves the walk's scene as it is drawn (a page asked for and not in yet, a
    /// selection, a read that changes no chip) lays out nothing: with no layout under way and
    /// no chip being dragged, the chips stay where they are. Pins and Reset layout ask for a
    /// layout of the same scene, and go through [`Self::rebuild`].
    fn lay_out_owed(&mut self, cx: &mut Context<Self>) {
        if !self.layout_owed {
            return;
        }
        // A layout under way is let finish and shown, and what the walk changed meanwhile is
        // laid out after it, from where it put the chips. Thrown away at each change, as it
        // was, a walk that changed faster than a layout ran (Expand all, pages landing near the
        // cap) showed none until the changes stopped.
        if self.layout_task.is_some() {
            return;
        }
        let settled = self.draws_exploration()
            && self.layout_task.is_none()
            && self.next_layout.is_none()
            && !self.drag.as_ref().is_some_and(|drag| drag.moved);
        if settled && let Some(scene) = self.explore_scene(cx) {
            let root = self.exploration.read(cx).root().cloned();
            if self.layout_key == Some((Mode::Explore, root)) && *self.scene == scene {
                self.layout_owed = false;
                return;
            }
            self.layout_owed = false;
            self.lay_out_explore(scene, cx);
            return;
        }
        self.rebuild(cx);
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        // A layout of the scene as it stands covers what is owed.
        self.layout_owed = false;
        if self.session.read(cx).schema_model().is_none() {
            self.scene = Arc::default();
            self.scene_index.clear();
            self.texts = Arc::default();
            self.node_count = 0;
            self.positions = Arc::default();
            self.hovered = None;
            self.chips.borrow_mut().clear();
            cx.notify();
            return;
        }
        if self.schema_walk.is_some() {
            self.rebuild_schema(cx);
            return;
        }
        if let Some(scene) = self.explore_scene(cx) {
            self.lay_out_explore(scene, cx);
        }
    }

    /// Lays out the schema's walk: the types it reaches, grown from where they were drawn.
    fn rebuild_schema(&mut self, cx: &mut Context<Self>) {
        let Some(schema) = self.session.read(cx).schema_model() else {
            return;
        };
        let cap = self.node_cap(cx);
        let Some(walk) = self.schema_walk.as_mut() else {
            return;
        };
        // A root the schema no longer has starts from its first type.
        if !schema.nodes.iter().any(|node| node.name == walk.root)
            && let Some(first) = schema.nodes.first()
        {
            *walk = schema_walk::SchemaWalk::new(first.name.clone());
        }
        let scene = schema_walk::schema_scene(&schema, walk, &self.hub_limits, cap);
        walk.keep_drawn(&scene);
        let root = Some(schema_walk::type_ref(&walk.root));
        self.lay_out_scene(scene, (Mode::Schema, root), cx);
    }

    /// Lays out `scene`, the exploration's as it stands, off the main thread: drawn chips keep
    /// their places, and what is new grows from beside them.
    fn lay_out_explore(&mut self, scene: Scene, cx: &mut Context<Self>) {
        let root = self.exploration.read(cx).root().cloned();
        self.lay_out_scene(scene, (Mode::Explore, root), cx);
    }

    /// Lays out `scene` of a walk from the root `key` names, as [`Self::lay_out_explore`].
    fn lay_out_scene(
        &mut self,
        scene: Scene,
        key: (Mode, Option<NodeRef>),
        cx: &mut Context<Self>,
    ) {
        if self.layout_key.as_ref() != Some(&key) {
            // Another root: the chips' places and the hubs widened are the old walk's.
            if self.known_root != key.1 {
                self.known.clear();
                self.hub_limits.clear();
                self.known_root = key.1.clone();
            }
            self.fit_pending = true;
            self.fit_glides = false;
            self.layout_key = Some(key);
        }
        self.layout_generation += 1;
        // Chips being dragged are laid out from where they are now, so what opens on
        // them meanwhile grows from there.
        let dragged: HashMap<SceneId, Vec2> = match self.drag.as_mut() {
            Some(drag) if drag.moved => {
                drag.follow(&self.scene);
                drag.node
                    .iter()
                    .chain(&drag.followers)
                    .filter_map(|&(index, _)| {
                        let id = self.scene.nodes.get(index)?.id.clone();
                        Some((id, *self.positions.get(index)?))
                    })
                    .collect()
            }
            _ => HashMap::new(),
        };
        let (texts, widths) = chip_texts(&scene, &measurer(cx, &self.char_widths));
        // A result's nodes are many roots: each first stands where the ring or the grid of the
        // result puts it, as a result's nodes always did; one drawn before keeps its place.
        let ring: Vec<Option<Vec2>> = if self.results.is_some() {
            let is_root = |node: &SceneNode| {
                node.parent.is_none() && matches!(node.kind, SceneKind::Node { .. })
            };
            let mut places =
                layout::result_root_positions(scene.nodes.iter().filter(|n| is_root(n)).count())
                    .into_iter();
            scene
                .nodes
                .iter()
                .map(|node| is_root(node).then(|| places.next()).flatten())
                .collect()
        } else {
            vec![None; scene.nodes.len()]
        };
        let nodes: Vec<LayoutNode> = scene
            .nodes
            .iter()
            .zip(widths.iter().zip(&texts))
            .zip(&ring)
            .map(|((node, (width, text)), ring)| LayoutNode {
                parent: node.parent,
                kind: match node.kind {
                    SceneKind::Hub { .. } => LayoutKind::Hub,
                    // A note ends its node's column, as "+K more" ends a relationship's.
                    SceneKind::More { .. } | SceneKind::Note { .. } => LayoutKind::More,
                    SceneKind::Node { .. } => LayoutKind::Node,
                },
                space: *width,
                // "+K more" stands for what is not drawn yet: it moves to the end of
                // its column as neighbours come in, while drawn nodes stay put.
                // On a schema canvas, a pill or "+K more" of the root stands on the side of
                // the way it runs: what the root reaches on its right.
                side: match &node.kind {
                    SceneKind::Hub { key, .. } | SceneKind::More { key, .. }
                        if self.schema_walk.is_some() =>
                    {
                        Some(match key.group.direction {
                            gq_language::Direction::Outgoing => 1.,
                            gq_language::Direction::Incoming => -1.,
                        })
                    }
                    _ => None,
                },
                // A chip dragged, or placed by hand, stands where it is, with what hangs off
                // it; where it was drawn keeps a root's chip on its side.
                pinned: dragged.get(&node.id).copied().or_else(|| {
                    pin_key(&node.id)
                        .and_then(|key| self.pinned.get(&key))
                        .copied()
                }),
                previous: self.known.get(&node.id).copied().or(*ring),
                half_height: paint::chip_half_height(text),
            })
            .collect();
        let spacing = if self.schema_walk.is_some() {
            layout::Spacing::SCHEMA
        } else {
            layout::Spacing::EXPLORE
        };
        self.lay_out(
            scene,
            texts,
            widths,
            move || layout::walk_positions(&nodes, spacing),
            cx,
        );
    }

    /// Places `scene` off the main thread with `place`, and shows it unless a newer layout
    /// was asked for meanwhile. One runs at a time: asked for while one runs, it waits for it,
    /// in place of any other waiting.
    fn lay_out(
        &mut self,
        scene: Scene,
        texts: Vec<paint::ChipText>,
        widths: Vec<f32>,
        place: impl FnOnce() -> Vec<Vec2> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.requested_cap = scene.cap;
        // A layout of the scene as it stands covers what is owed.
        self.layout_owed = false;
        let layout = PendingLayout {
            generation: self.layout_generation,
            scene,
            texts,
            widths,
            place: Box::new(place),
        };
        if self.layout_task.is_some() {
            self.next_layout = Some(layout);
            return;
        }
        self.start_layout(layout, cx);
    }

    fn start_layout(&mut self, layout: PendingLayout, cx: &mut Context<Self>) {
        let PendingLayout {
            generation,
            scene,
            texts,
            widths,
            place,
        } = layout;
        let positions = cx.background_spawn(async move { place() });
        self.layout_task = Some(cx.spawn(async move |this, cx| {
            let positions = positions.await;
            this.update(cx, |this, cx| {
                this.layout_task = None;
                if this.layout_generation == generation {
                    this.apply_layout(scene, texts, widths, positions, cx);
                }
                if let Some(next) = this.next_layout.take() {
                    this.start_layout(next, cx);
                } else if this.layout_owed {
                    // Drawn again, the canvas lays out what the walk changed meanwhile.
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn apply_layout(
        &mut self,
        scene: Scene,
        texts: Vec<paint::ChipText>,
        widths: Vec<f32>,
        mut positions: Vec<Vec2>,
        cx: &mut Context<Self>,
    ) {
        self.half_widths = Arc::new(widths);
        // A placed node stays exactly where it was put.
        for (node, position) in scene.nodes.iter().zip(positions.iter_mut()) {
            if let Some(pinned) = pin_key(&node.id).and_then(|key| self.pinned.get(&key)) {
                *position = *pinned;
            }
        }
        // The chips drawn now keep their places; one no longer drawn is placed again when it
        // comes back, beside what is drawn then, not over it.
        self.known = scene
            .nodes
            .iter()
            .zip(&positions)
            .map(|(node, position)| (node.id.clone(), *position))
            .collect();
        // So do the marks: an action on the marked chips acts on chips drawn.
        let known = &self.known;
        self.marked.retain(|id| known.contains_key(id));
        // Every node glides from where it is drawn now to its new place; a new one from where
        // the node it hangs off is drawn, so expanding reads as growing. A node already on its
        // way is sent on from where it is, keeping the motion it has (`Glide::retarget`): pages
        // landing one after another neither stop it nor start it over.
        let now = motion::now(cx);
        let drawn: HashMap<SceneId, Vec2> = self
            .scene
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id.clone(), self.drawn_position(index, now)))
            .collect();
        let mut under_way: HashMap<SceneId, Glide<Vec2>> = self
            .appear
            .drain()
            .filter_map(|(index, glide)| Some((self.scene.nodes.get(index)?.id.clone(), glide)))
            .collect();
        if motion::enabled(cx) && (!self.fit_pending || self.fit_glides) {
            for (index, node) in scene.nodes.iter().enumerate() {
                let to = positions[index];
                let glide = match under_way.remove(&node.id) {
                    Some(mut glide) => {
                        glide.retarget(to, now);
                        glide
                    }
                    None => {
                        let Some(from) = drawn.get(&node.id).copied().or_else(|| {
                            let parent = node.parent?;
                            drawn
                                .get(&scene.nodes.get(parent)?.id)
                                .copied()
                                .or_else(|| positions.get(parent).copied())
                        }) else {
                            continue;
                        };
                        Glide::new(from, to, now)
                    }
                };
                if glide.is_running(now) {
                    self.appear.insert(index, glide);
                }
            }
        }
        // The pointer is on the same chip, wherever the new scene puts it: dropping it would
        // hide its line labels and let a nudge close the chip shown open.
        let hovered = self
            .hovered
            .and_then(|index| self.scene.nodes.get(index))
            .map(|node| node.id.clone());
        self.texts = Arc::new(texts);
        self.node_count = scene
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, SceneKind::Node { .. }))
            .count();
        self.scene_index = scene
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id.clone(), index))
            .collect();
        self.scene = Arc::new(scene);
        self.hovered = hovered.and_then(|id| self.index_of(&id));
        self.positions = Arc::new(positions);
        // Chips being dragged stay under the pointer, not where the new layout put them.
        if let Some(drag) = self.drag.as_mut().filter(|drag| drag.moved) {
            // Followed first: a drag whose chip the layout removed moves nothing more.
            drag.follow(&self.scene);
            if drag.node.is_some() {
                let positions = Arc::make_mut(&mut self.positions);
                for &(index, from) in drag.node.iter().chain(&drag.followers) {
                    self.appear.remove(&index);
                    if let Some(position) = positions.get_mut(index) {
                        *position = from + drag.delta;
                    }
                }
            }
        }
        // The chips painted were the old scene's, by its indices: a click before the next
        // paint hits nothing rather than another node.
        self.chips.borrow_mut().clear();
        if let Some(target) = self.center_on.clone()
            && let Some(index) = self.index_of(&target)
        {
            let from = self.camera_now(now);
            self.center = self.positions[index];
            self.zoom = self.zoom.max(1.);
            self.center_on = None;
            self.fit_pending = false;
            self.camera_touched = true;
            self.glide_from(from, cx);
        }
        if std::mem::take(&mut self.reveal_new) {
            let new: Vec<usize> = (0..self.scene.nodes.len())
                .filter(|index| !drawn.contains_key(&self.scene.nodes[*index].id))
                .collect();
            self.reveal(&new, now, cx);
        }
        cx.notify();
    }

    /// Moves the view just enough to show the chips `indices`, and zooms out as far as it
    /// takes, down to [`REVEAL_MIN_ZOOM`]; past that, their top and leading edge show. Chips
    /// already in view leave it where it is.
    fn reveal(&mut self, indices: &[usize], now: Instant, cx: &App) {
        let Some(viewport) = self.bounds.get() else {
            return;
        };
        let widths = self.half_widths.clone();
        let mut chips = indices.iter().map(|&index| {
            let at = self.positions[index];
            let half = widths.get(index).copied().unwrap_or(60.);
            (
                at.x - half,
                at.x + half,
                at.y - REVEAL_HALF_HEIGHT,
                at.y + REVEAL_HALF_HEIGHT,
            )
        });
        let Some(first) = chips.next() else {
            return;
        };
        let (left, right, top, bottom) = chips.fold(first, |a, b| {
            (a.0.min(b.0), a.1.max(b.1), a.2.min(b.2), a.3.max(b.3))
        });
        let from = self.camera_now(now);
        let (width, height) = (
            f32::from(viewport.size.width).max(1.),
            f32::from(viewport.size.height).max(1.),
        );
        // Room for the controls floating over the canvas's edges.
        let room = |screen: f32| (screen - 2. * REVEAL_MARGIN).max(1.);
        let fits =
            (room(width) / (right - left).max(1.)).min(room(height) / (bottom - top).max(1.));
        let zoom = self.zoom.min(fits).max(REVEAL_MIN_ZOOM.min(self.zoom));
        // Along each axis: unmoved when the span is in view, else moved the least to show it,
        // or to show its start when it is longer than the view.
        let axis = |center: f32, low: f32, high: f32, screen: f32| {
            let half = room(screen) / 2. / zoom;
            if high - low > 2. * half || low < center - half {
                low + half
            } else if high > center + half {
                high - half
            } else {
                center
            }
        };
        let center = Vec2::new(
            axis(from.center.x, left, right, width),
            axis(from.center.y, top, bottom, height),
        );
        if center == from.center && zoom == from.zoom {
            return;
        }
        self.center = center;
        self.zoom = zoom;
        self.camera_touched = true;
        self.glide_from(from, cx);
    }

    /// Where node `index` is drawn at `now`: on its way, or at its place.
    fn drawn_position(&self, index: usize, now: Instant) -> Vec2 {
        match self.appear.get(&index) {
            Some(tween) => tween.value(now),
            None => self.positions.get(index).copied().unwrap_or_default(),
        }
    }

    /// The camera as drawn at `now`: mid-glide, or at rest.
    fn camera_now(&self, now: Instant) -> Camera {
        match &self.glide {
            Some(glide) if glide.is_running(now) => glide.value(now),
            _ => Camera {
                center: self.center,
                zoom: self.zoom,
            },
        }
    }

    /// Glides the view from `from` (where it was drawn) to the camera just set.
    /// A glide under way is sent on to it from where it is drawn, keeping its motion, so a key
    /// pressed again mid-glide (`=` `=` `=`) neither stops the view nor starts it over.
    fn glide_from(&mut self, from: Camera, cx: &App) {
        let to = Camera {
            center: self.center,
            zoom: self.zoom,
        };
        if !motion::enabled(cx) {
            self.glide = None;
            return;
        }
        let now = motion::now(cx);
        match self.glide.as_mut() {
            Some(glide) if glide.is_running(now) => glide.retarget(to, now),
            _ => self.glide = Some(Glide::new(from, to, now)).filter(|g| g.is_running(now)),
        }
    }

    /// The person takes the camera: a glide under way stops where it is drawn, and a node still
    /// to be centred on once drawn is let go, so the view does not move off on its own later.
    fn settle_camera(&mut self, cx: &App) {
        self.center_on = None;
        if let Some(glide) = self.glide.take() {
            let now = motion::now(cx);
            if glide.is_running(now) {
                let at = glide.value(now);
                self.center = at.center;
                self.zoom = at.zoom;
            }
        }
    }

    /// Mirrors the exploration's selection (a tree row, a reveal).
    fn follow_selection(&mut self, cx: &mut Context<Self>) {
        let exploration = self.exploration.read(cx);
        let (Some(root), Some(path)) = (exploration.root(), exploration.selection()) else {
            return;
        };
        self.selected = Some(scene_id_of(path, root));
        cx.notify();
    }

    // ---- camera ----

    fn viewport(&self, window: &Window) -> Bounds<Pixels> {
        self.bounds.get().unwrap_or_else(|| {
            let size = window.viewport_size();
            Bounds::new(point(px(0.), px(0.)), size)
        })
    }

    fn fit(&mut self, viewport: Bounds<Pixels>) {
        let widths = self.half_widths.clone();
        let Some((min, max)) = layout::extent(&self.positions, |index| {
            widths.get(index).copied().unwrap_or(60.)
        }) else {
            return;
        };
        let width = f32::from(viewport.size.width).max(1.);
        let height = f32::from(viewport.size.height).max(1.);
        let zoom = ((width - 80.) / (max.x - min.x).max(1.))
            .min((height - 120.) / (max.y - min.y).max(1.))
            // A fit never zooms a small walk past 1.1.
            .clamp(0.05, 1.1);
        self.zoom = zoom;
        self.fit_zoom = zoom;
        self.center = Vec2::new((min.x + max.x) / 2., (min.y + max.y) / 2.);
        self.fit_pending = false;
        self.fitted_size = Some(viewport.size);
    }

    /// Moves the view just enough to show the selected chip whole in `viewport`, at the zoom
    /// it has: the canvas's size changed under a view the person placed. Whether it moved.
    fn keep_selected_in(&mut self, viewport: Bounds<Pixels>) -> bool {
        let Some(index) = self.selected_index() else {
            return false;
        };
        let Some(at) = self.positions.get(index).copied() else {
            return false;
        };
        let half_width = self.half_widths.get(index).copied().unwrap_or(60.) * self.zoom;
        let half_height = REVEAL_HALF_HEIGHT * self.zoom;
        let margin = KEEP_MARGIN;
        let middle = viewport.center();
        let screen = to_screen(at, viewport, self.center, self.zoom);
        let (x, y) = (
            f32::from(screen.x - middle.x),
            f32::from(screen.y - middle.y),
        );
        let reach_x = (f32::from(viewport.size.width) / 2. - half_width - margin).max(0.);
        let reach_y = (f32::from(viewport.size.height) / 2. - half_height - margin).max(0.);
        let (over_x, over_y) = (
            x - x.clamp(-reach_x, reach_x),
            y - y.clamp(-reach_y, reach_y),
        );
        if over_x != 0. || over_y != 0. {
            self.center = self.center + Vec2::new(over_x / self.zoom, over_y / self.zoom);
            // A glide under way goes on, moved with the view: snapping it to its end would
            // jump.
            if let Some(glide) = self.glide.as_mut() {
                glide.shift_to(Camera {
                    center: self.center,
                    zoom: self.zoom,
                });
            }
            return true;
        }
        false
    }

    fn min_zoom(&self) -> f32 {
        (self.fit_zoom * 0.8).min(0.2)
    }

    fn zoom_around(&mut self, factor: f32, anchor: Option<Point<Pixels>>, window: &Window) {
        let viewport = self.viewport(window);
        let new_zoom = (self.zoom * factor).clamp(self.min_zoom(), MAX_ZOOM);
        if let Some(anchor) = anchor {
            let before = to_world(anchor, viewport, self.center, self.zoom);
            let after = to_world(anchor, viewport, self.center, new_zoom);
            self.center = self.center + (before - after);
        }
        self.zoom = new_zoom;
    }

    /// The node whose chip is under `position`, topmost first, by the chips as last painted.
    fn hit(&self, position: Point<Pixels>) -> Option<usize> {
        let chips = self.chips.borrow();
        // An opened chip lies over its neighbours.
        if let Some(index) = self.opened_index()
            && chips
                .get(index)
                .is_some_and(|rect| rect.dilate(px(3.)).contains(&position))
        {
            return Some(index);
        }
        chips
            .iter()
            .enumerate()
            .rev()
            .find(|(index, rect)| {
                *index < self.scene.nodes.len()
                    && rect.size.width > px(0.)
                    && rect.dilate(px(3.)).contains(&position)
            })
            .map(|(index, _)| index)
    }

    // ---- interaction ----

    /// The node the inspector shows: the selected chip's, a relationship's pill or "+K more"
    /// showing the node it belongs to. A schema canvas selects types, which its page describes.
    fn inspected_node(&self) -> Option<NodeRef> {
        if self.schema_walk.is_some() {
            return None;
        }
        match self.selected.as_ref()? {
            SceneId::Node(node) | SceneId::Note(node) => Some(node.clone()),
            SceneId::Hub(key) | SceneId::More(key) => Some(key.node.clone()),
        }
    }

    /// Tells the workspace when the selected chip is another node's, or none: called whenever
    /// the canvas notifies, so every way its selection changes is seen (a click, an arrow, a
    /// tree of the same walk). The inspector then asks for the node ([`Item::inspected`]) if it
    /// is shown.
    fn report_selection(&mut self, cx: &mut Context<Self>) {
        let node = self.inspected_node();
        if node != self.inspected {
            self.inspected = node;
            cx.emit(ItemEvent::Selected);
        }
    }

    /// The type selected on a schema canvas, which its page describes in the inspector.
    pub(crate) fn selected_type(&self) -> Option<&str> {
        self.schema_walk.as_ref()?;
        match self.selected.as_ref()? {
            SceneId::Node(node) => Some(node.type_name.as_str()),
            SceneId::Hub(_) | SceneId::More(_) | SceneId::Note(_) => None,
        }
    }

    fn select(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        // A new selection starts a new walk; `[` and `]` keep theirs.
        self.walked.clear();
        let Some(index) = index else {
            self.selected = None;
            cx.notify();
            return;
        };
        let node = &self.scene.nodes[index];
        self.selected = Some(node.id.clone());
        if let Some(path) = node.path.clone()
            && !matches!(node.kind, SceneKind::More { .. })
        {
            self.exploration
                .update(cx, |exploration, cx| exploration.select(Some(path), cx));
        }
        cx.notify();
    }

    /// The drawn chip with this id, by [`Self::scene_index`].
    fn index_of(&self, id: &SceneId) -> Option<usize> {
        self.scene_index.get(id).copied()
    }

    fn selected_index(&self) -> Option<usize> {
        self.index_of(self.selected.as_ref()?)
    }

    /// The pointer left the canvas, or went over something drawn on it: no chip is under it,
    /// and what resting on one would read or open is let go.
    fn pointer_left(&mut self, cx: &mut Context<Self>) {
        self._prefetch = None;
        self.end_read_ahead(None, cx);
        self._open = None;
        if self.hovered.take().is_some() | self.opened.take().is_some() {
            cx.notify();
        }
    }

    /// A cut chip the pointer rests on opens after a moment; one it leaves closes at once.
    fn open_after_rest(&mut self, cx: &mut Context<Self>) {
        self.opened = None;
        self._open = None;
        let Some(index) = self.hovered else {
            return;
        };
        if !self.is_cut(index) {
            return;
        }
        let id = self.scene.nodes[index].id.clone();
        self._open = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OPEN_AFTER).await;
            this.update(cx, |this, cx| {
                this.opened = Some(id);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Whether chip `index` is a node whose name its chip cuts.
    fn is_cut(&self, index: usize) -> bool {
        match (self.scene.nodes.get(index), self.texts.get(index)) {
            (Some(node), Some(text)) => paint::whole_label(node, text).is_some(),
            _ => false,
        }
    }

    /// The chip shown open: the one the pointer rested on, else the selected one, when its name
    /// is cut (spec 006, "Opened chips").
    fn opened_index(&self) -> Option<usize> {
        let cut = |index: &usize| self.is_cut(*index);
        self.opened
            .as_ref()
            .and_then(|id| self.index_of(id))
            .filter(cut)
            .or_else(|| self.selected_index().filter(cut))
    }

    /// Double click and ↵: expand a node or open a hub, or show more.
    fn activate(
        &mut self,
        index: usize,
        expand_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let node = self.scene.nodes[index].clone();
        if self.schema_walk.is_some() {
            self.activate_type(node, expand_only, cx);
            return;
        }
        match node.kind {
            SceneKind::Node {
                node: graph_node,
                expanded,
                ..
            } => match node.path {
                Some(_) if expanded && !expand_only => self.close(&node.id, cx),
                Some(path) => {
                    self.exploration.update(cx, |e, cx| e.expand(&path, cx));
                }
                None => {
                    window.dispatch_action(
                        Box::new(OpenNodePage::new(
                            graph_node.type_name,
                            graph_node.id,
                            self.held_at(),
                            false,
                        )),
                        cx,
                    );
                }
            },
            SceneKind::Hub { open, .. } => {
                if let Some(path) = node.path {
                    if open && !expand_only {
                        self.close(&node.id, cx);
                    } else {
                        self.exploration.update(cx, |e, cx| e.expand(&path, cx));
                    }
                }
            }
            // A read that failed is read again; otherwise "+K more" shows more.
            SceneKind::More {
                note: Some(model::Note::Failed(targets)),
                ..
            }
            | SceneKind::Note {
                note: model::Note::Failed(targets),
                ..
            } => self.retry(&targets, cx),
            SceneKind::More { key, .. } => self.show_more(key, cx),
            SceneKind::Note { .. } => {}
        }
    }

    /// Reads `targets` again, as a failed chip's Retry does.
    fn retry(&mut self, targets: &[graph_store::LoadTarget], cx: &mut Context<Self>) {
        self.exploration.update(cx, |exploration, cx| {
            for target in targets {
                exploration.retry(target, cx);
            }
        });
    }

    /// On a schema canvas: a type expands, or closes; a pill expands the type it leads to;
    /// "+K more" shows more.
    fn activate_type(&mut self, node: SceneNode, expand_only: bool, cx: &mut Context<Self>) {
        let Some(walk) = self.schema_walk.as_mut() else {
            return;
        };
        self.reveal_new = true;
        match node.kind {
            SceneKind::Node { node, expanded, .. } => {
                if expanded && !expand_only {
                    walk.collapse(&node.type_name);
                    self.reveal_new = false;
                } else {
                    walk.expand(&node.type_name);
                }
            }
            SceneKind::Hub { key, .. } => walk.expand(&key.group.other_type),
            SceneKind::More { key, .. } => {
                *self.hub_limits.entry(key).or_insert(HUB_STEP) += HUB_STEP;
            }
            // A schema canvas reads nothing, so it notes nothing.
            SceneKind::Note { .. } => {}
        }
        self.rebuild(cx);
    }

    /// Closes the node or relationship `id` by every path the exploration opened it by.
    fn close(&mut self, id: &SceneId, cx: &mut Context<Self>) {
        self.close_all(std::slice::from_ref(id), cx);
    }

    /// Closes every one of `ids` (nodes and relationships; "+K more" closes its relationship),
    /// as one change.
    fn close_all(&mut self, ids: &[SceneId], cx: &mut Context<Self>) {
        // A schema canvas closes the types; a pill or "+K more" closes the type it hangs off.
        if let Some(walk) = self.schema_walk.as_mut() {
            for id in ids {
                let ty = match id {
                    SceneId::Node(node) => &node.type_name,
                    SceneId::Hub(key) | SceneId::More(key) => &key.node.type_name,
                    SceneId::Note(node) => &node.type_name,
                };
                walk.collapse(ty);
            }
            self.rebuild(cx);
            return;
        }
        // A results canvas draws none of the walk, which it does not close.
        if !self.draws_exploration() {
            return;
        }
        let exploration = self.exploration.read(cx);
        let entries = exploration.entries();
        let paths = model::open_paths(&entries, exploration.state(), ids);
        self.exploration
            .update(cx, |e, cx| e.set_open(&paths, false, cx));
    }

    fn show_more(&mut self, key: GroupKey, cx: &mut Context<Self>) {
        if self.schema_walk.is_some() {
            *self.hub_limits.entry(key).or_insert(HUB_STEP) += HUB_STEP;
            self.rebuild(cx);
            return;
        }
        // From what is drawn: an expansion's limit, or the step.
        let drawn = self
            .exploration
            .read(cx)
            .expansion_limit(&key)
            .unwrap_or(HUB_STEP)
            .max(HUB_STEP);
        let limit = self.hub_limits.entry(key.clone()).or_insert(drawn);
        *limit += HUB_STEP;
        let wanted = *limit;
        let exploration = self.exploration.read(cx);
        let state = exploration.state();
        let ready = |key: &GroupKey| {
            state
                .neighbours
                .get(key)
                .is_some_and(|list| list.status == PageStatus::Idle && !list.exhausted)
        };
        let loaded = |key: &GroupKey| state.neighbours.get(key).map_or(0, |list| list.rows.len());
        let failed = |key: &GroupKey| {
            state
                .neighbours
                .get(key)
                .is_some_and(|list| matches!(list.status, PageStatus::Failed(_)))
        };
        let more = if exploration.grouping(&key.group).is_some() {
            // A grouped relationship is read a value at a time (spec 005), and its hub draws
            // the neighbours of the values open: more are those of an open value with more to
            // read, else those of the next value not open.
            let entries = exploration.entries();
            let values: Vec<(&GroupKey, &ExplorePath, bool)> = entries
                .iter()
                .filter_map(|entry| match &entry.kind {
                    EntryKind::Bucket {
                        key: value,
                        count,
                        expanded,
                    } if *count > 0 && value.node == key.node && value.group == key.group => {
                        Some((value, &entry.path, *expanded))
                    }
                    _ => None,
                })
                .collect();
            let drawn: usize = values
                .iter()
                .filter(|(.., open)| *open)
                .map(|(value, ..)| loaded(value))
                .sum();
            if drawn >= wanted {
                More::Drawn
            } else if let Some((value, ..)) = values
                .iter()
                .find(|(value, _, open)| *open && failed(value))
            {
                More::Retry((*value).clone())
            } else if let Some((value, ..)) =
                values.iter().find(|(value, _, open)| *open && ready(value))
            {
                More::Read((*value).clone())
            } else if let Some((_, path, _)) = values.iter().find(|(.., open)| !open) {
                More::Open((*path).clone())
            } else {
                More::Drawn
            }
        } else if failed(&key) {
            More::Retry(key)
        } else if loaded(&key) < wanted && ready(&key) {
            More::Read(key)
        } else {
            More::Drawn
        };
        match more {
            More::Drawn => self.rebuild(cx),
            More::Read(key) => self.exploration.update(cx, |e, cx| e.load_more(&key, cx)),
            More::Open(path) => self.exploration.update(cx, |e, cx| e.expand(&path, cx)),
            More::Retry(key) => self
                .exploration
                .update(cx, |e, cx| e.retry(&graph_store::LoadTarget::Page(key), cx)),
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.context_menu = None;
        self.settle_camera(cx);
        let hit = self.hit(event.position);
        // Chips are taken from where they are drawn: one still gliding to its place stays
        // under the pointer, rather than jumping to where it was going.
        let now = motion::now(cx);
        let node = hit
            .filter(|index| pin_key(&self.scene.nodes[*index].id).is_some())
            .filter(|index| *index < self.positions.len())
            .map(|index| (index, self.drawn_position(index, now)));
        // A marked chip moves with every other marked chip; any chip moves with its pills.
        let followers = match node {
            Some((index, _)) if self.is_marked(index) && self.marked.len() > 1 => {
                let mut moving: Vec<usize> = self.marked_indices();
                moving.retain(|other| *other != index);
                let mut followers: Vec<(usize, Vec2)> = moving
                    .iter()
                    .filter(|ix| **ix < self.positions.len())
                    .map(|ix| (*ix, self.drawn_position(*ix, now)))
                    .collect();
                moving.push(index);
                followers.extend(self.followers(&moving, now));
                followers
            }
            Some((index, _)) => self.followers(&[index], now),
            None => Vec::new(),
        };
        // What the press took stops where it is drawn and is held there, under the pointer,
        // until the drag moves it or the press ends.
        let mut held = Vec::new();
        for &(index, at) in node.iter().chain(&followers) {
            if self.appear.remove(&index).is_some()
                && let Some(position) = Arc::make_mut(&mut self.positions).get_mut(index)
            {
                held.push((index, *position));
                *position = at;
            }
        }
        self.drag = Some(Drag {
            start: event.position,
            center: self.center,
            moved: false,
            delta: Vec2::default(),
            node,
            took_chip: node.is_some(),
            followers,
            area: hit.is_none() && event.modifiers.shift,
            held,
            scene: self.scene.clone(),
        });
        // Drawn again, so the caption lets the drag pass over it.
        cx.notify();
    }

    /// A pointer that rests on a node or a relationship pill reads ahead what opening it will
    /// show, so it opens at once; passing over chips reads nothing, and leaving one after stops
    /// what was read ahead for it and is still out.
    fn prefetch_hovered(&mut self, cx: &mut Context<Self>) {
        let path = self
            .hovered
            .and_then(|index| self.scene.nodes.get(index))
            .filter(|node| matches!(node.kind, SceneKind::Node { .. } | SceneKind::Hub { .. }))
            .and_then(|node| node.path.clone());
        self.end_read_ahead(path.as_ref(), cx);
        self.read_ahead = path.clone();
        self._prefetch = path.map(|path| {
            let exploration = self.exploration.clone();
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(PREFETCH_AFTER).await;
                exploration.update(cx, |e, cx| e.prefetch(&path, cx));
            })
        });
    }

    /// The pointer left the chip it was on for `now` (another chip, or none): what was read
    /// ahead for the chip left and is still out stops, unless it was opened since
    /// ([`Exploration::end_prefetch`]).
    fn end_read_ahead(&mut self, now: Option<&ExplorePath>, cx: &mut Context<Self>) {
        if let Some(left) = self.read_ahead.take().filter(|left| Some(left) != now) {
            self.exploration
                .update(cx, |exploration, cx| exploration.end_prefetch(&left, cx));
        }
    }

    fn is_marked(&self, index: usize) -> bool {
        self.scene
            .nodes
            .get(index)
            .is_some_and(|node| self.marked.contains(&node.id))
    }

    /// The marked chips that are drawn, in scene order.
    fn marked_indices(&self) -> Vec<usize> {
        self.scene
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| self.marked.contains(&node.id))
            .map(|(index, _)| index)
            .collect()
    }

    /// The chips that move with the dragged ones (`owners`), from where they are, each once: a
    /// node's relationship pills, unless placed by hand, and each pill's "+K more".
    /// Each from where it is drawn at `now`.
    fn followers(&self, owners: &[usize], now: Instant) -> Vec<(usize, Vec2)> {
        // Each chip's children, found once: with every chip marked, a drag starts at once.
        let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
        for (child, node) in self.scene.nodes.iter().enumerate() {
            if let Some(parent) = node.parent {
                children.entry(parent).or_default().push(child);
            }
        }
        let mut taken: HashSet<usize> = owners.iter().copied().collect();
        let mut out = Vec::new();
        let mut stack = owners.to_vec();
        while let Some(owner) = stack.pop() {
            for &child in children.get(&owner).into_iter().flatten() {
                let node = &self.scene.nodes[child];
                let follows = match node.kind {
                    SceneKind::Hub { .. } => {
                        pin_key(&node.id).is_none_or(|key| !self.pinned.contains_key(&key))
                    }
                    // What hangs off it as text, not a chip of its own: "+K more" and the
                    // note of what its reads have come to.
                    SceneKind::More { .. } | SceneKind::Note { .. } => true,
                    SceneKind::Node { .. } => false,
                };
                if follows && taken.insert(child) && child < self.positions.len() {
                    out.push((child, self.drawn_position(child, now)));
                    stack.push(child);
                }
            }
        }
        out
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let (Some(drag), true) = (&mut self.drag, event.dragging()) {
            drag.follow(&self.scene);
            let dx = f32::from(event.position.x - drag.start.x);
            let dy = f32::from(event.position.y - drag.start.y);
            if drag.area {
                if drag.moved || dx.abs() + dy.abs() > 3. {
                    drag.moved = true;
                    self.area = Some((drag.start, event.position));
                    cx.notify();
                }
                return;
            }
            if drag.moved || dx.abs() + dy.abs() > 3. {
                drag.moved = true;
                let delta = Vec2::new(dx, dy) * (1. / self.zoom);
                drag.delta = delta;
                match drag.node {
                    // Where the chips end up is remembered once, at the drop.
                    Some(dragged) => {
                        let positions = Arc::make_mut(&mut self.positions);
                        for &(index, from) in std::iter::once(&dragged).chain(&drag.followers) {
                            self.appear.remove(&index);
                            if let Some(position) = positions.get_mut(index) {
                                *position = from + delta;
                            }
                        }
                    }
                    None if drag.pans() => {
                        self.center = drag.center - delta;
                        self.camera_touched = true;
                        self.view_moved_by_hand();
                    }
                    None => {}
                }
                cx.notify();
            }
            return;
        }
        self.hover_at(event.position, cx);
    }

    /// The chip under the pointer at `position` is the one it points at, by the chips as last
    /// painted: what resting on it reads ahead and opens follows it.
    fn hover_at(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let hovered = self.hit(position);
        if hovered != self.hovered {
            self.hovered = hovered;
            self.prefetch_hovered(cx);
            self.open_after_rest(cx);
            cx.notify();
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut drag) = self.drag.take() else {
            return;
        };
        // Drawn again, so the caption takes its own presses again.
        cx.notify();
        if !drag.moved {
            self.let_go(&drag, cx);
        }
        drag.follow(&self.scene);
        if drag.area {
            // The chips the area touches are marked, added to those marked before.
            if let Some((from, to)) = self.area.take() {
                let area = Bounds::from_corners(
                    point(from.x.min(to.x), from.y.min(to.y)),
                    point(from.x.max(to.x), from.y.max(to.y)),
                );
                let inside = chips_in(area, &self.chips.borrow());
                for index in inside {
                    if let Some(node) = self.scene.nodes.get(index) {
                        self.marked.insert(node.id.clone());
                    }
                }
                cx.notify();
            }
            return;
        }
        if drag.moved {
            self.place_dragged(&drag, cx);
            return;
        }
        let hit = self.hit(event.position);
        // ⌘-click and ⇧-click mark a chip, or unmark it, as they pick rows in a table.
        if event.modifiers.secondary(cx) || event.modifiers.shift {
            if let Some(index) = hit {
                let id = self.scene.nodes[index].id.clone();
                if !self.marked.remove(&id) {
                    self.marked.insert(id);
                }
                cx.notify();
            }
            return;
        }
        if !self.marked.is_empty() {
            self.marked.clear();
            cx.notify();
        }
        // A click selects the chip, and the inspector shows its node while it is shown.
        self.select(hit, cx);
        let Some(index) = hit else {
            return;
        };
        match self.scene.nodes[index].kind {
            // A click opens a relationship or closes it, and shows more; a double click is
            // that one click, not an open and a close.
            SceneKind::Hub { .. } | SceneKind::More { .. } | SceneKind::Note { .. } => {
                if event.click_count < 2 {
                    self.activate(index, false, window, cx);
                }
            }
            // A second click opens the node, as it opens a row of a tree or a table: its page,
            // or on a schema canvas the type's description. Closing is ⌫ and the menu's.
            SceneKind::Node { .. } if event.click_count >= 2 => self.open(index, window, cx),
            // A click expands a closed node; an open one is only selected, so a click never
            // folds away what was walked.
            SceneKind::Node { expanded, .. }
                if (self.scene.nodes[index].path.is_some() || self.schema_walk.is_some())
                    && !expanded =>
            {
                self.activate(index, true, window, cx);
            }
            _ => {}
        }
    }

    /// Opens a chip's node: its page, or on a schema canvas the type's description, which the
    /// page holding the canvas shows. A relationship's pill and "+K more" open nothing.
    fn open(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let SceneKind::Node { node, .. } = &self.scene.nodes[index].kind else {
            return;
        };
        if self.schema_walk.is_some() {
            cx.emit(TypeEvent::Details(node.type_name.clone()));
            return;
        }
        window.dispatch_action(
            Box::new(OpenNodePage::new(
                node.type_name.clone(),
                node.id.clone(),
                self.held_at(),
                false,
            )),
            cx,
        );
    }

    /// A drag released outside the canvas ends as one released on it, and an area is dropped.
    fn mouse_up_out(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(mut drag) = self.drag.take() else {
            return;
        };
        if !drag.moved {
            self.let_go(&drag, cx);
        }
        if drag.moved && !drag.area {
            drag.follow(&self.scene);
            self.place_dragged(&drag, cx);
        }
        self.area = None;
        cx.notify();
    }

    /// A press that ended without a drag lets the chips it held glide on to their places, from
    /// where they were held. A layout that landed meanwhile placed them itself.
    fn let_go(&mut self, drag: &Drag, cx: &App) {
        if drag.held.is_empty() || !Arc::ptr_eq(&drag.scene, &self.scene) {
            return;
        }
        let now = motion::now(cx);
        let positions = Arc::make_mut(&mut self.positions);
        for &(index, to) in &drag.held {
            let Some(position) = positions.get_mut(index) else {
                continue;
            };
            let from = std::mem::replace(position, to);
            if motion::enabled(cx) {
                self.appear.insert(index, Glide::new(from, to, now));
            }
        }
    }

    /// A dragged node or pill stays where it was dropped, and is remembered there, as does
    /// each marked chip that moved with it; the pills that moved with a node keep their new
    /// places without being pinned.
    fn place_dragged(&mut self, drag: &Drag, cx: &mut Context<Self>) {
        let Some((index, _)) = drag.node else {
            return;
        };
        for ix in std::iter::once(index).chain(drag.followers.iter().map(|(ix, _)| *ix)) {
            if let (Some(node), Some(at)) = (self.scene.nodes.get(ix), self.positions.get(ix)) {
                self.known.insert(node.id.clone(), *at);
            }
        }
        let mut placed = vec![index];
        if self.is_marked(index) {
            placed.extend(drag.followers.iter().map(|(ix, _)| *ix));
            placed.retain(|ix| self.is_marked(*ix));
        }
        for ix in placed {
            if let (Some(key), Some(at)) = (
                self.scene.nodes.get(ix).and_then(|node| pin_key(&node.id)),
                self.positions.get(ix),
            ) {
                self.pinned.insert(key, *at);
            }
        }
        cx.emit(ItemEvent::UpdateTab);
        // A layout begun during the drag took where the chips were then: laid out again from
        // where they were dropped.
        if self.layout_task.is_some() {
            self.rebuild(cx);
        }
        // The canvas is drawn cached: Reset layout shows once something is placed.
        cx.notify();
    }

    // ---- the right-click menu ----

    /// A right click: the menu for the marked chips when it lands on one of them, else for the
    /// chip under it (selected first), else for the canvas.
    fn secondary_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.settle_camera(cx);
        let hit = self.hit(event.position);
        let group = hit.is_some_and(|index| self.is_marked(index)) && self.marked.len() > 1;
        if let Some(index) = hit
            && !group
        {
            self.marked.clear();
            self.select(Some(index), cx);
        }
        let menu = if group {
            self.marked_menu(window, cx)
        } else {
            match hit {
                Some(index) if self.schema_walk.is_some() => {
                    match self.type_menu(index, window, cx) {
                        Some(menu) => menu,
                        None => return,
                    }
                }
                Some(index) => self.chip_menu(index, window, cx),
                None => self.canvas_menu(window, cx),
            }
        };
        let subscription = cx.subscribe_in(
            &menu,
            window,
            |this, _, _: &gpui::DismissEvent, window, cx| {
                this.context_menu = None;
                window.focus(&this.focus_handle, cx);
                cx.notify();
            },
        );
        window.focus(&menu.focus_handle(cx), cx);
        self.context_menu = Some((menu, event.position, subscription));
        cx.notify();
    }

    /// Runs `f` on this canvas from a menu entry.
    fn on_menu(
        this: &gpui::WeakEntity<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let this = this.clone();
        move |window, cx| {
            this.update(cx, |canvas, cx| f(canvas, window, cx)).ok();
        }
    }

    /// A type's menu on a schema canvas: expand or close it, walk from it, its table, and its
    /// description; none for a pill or "+K more".
    fn type_menu(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ContextMenu>> {
        let SceneKind::Node { node, expanded, .. } = self.scene.nodes[index].kind.clone() else {
            return None;
        };
        let this = cx.entity().downgrade();
        let id = self.scene.nodes[index].id.clone();
        let name = node.type_name;
        Some(ContextMenu::build(window, cx, move |menu, _, _| {
            let (close, from, details) = (id.clone(), name.clone(), name.clone());
            let menu = if expanded {
                menu.entry(
                    "Close",
                    Some(Box::new(CollapseNode)),
                    Self::on_menu(&this, move |canvas, _, cx| canvas.close(&close, cx)),
                )
            } else {
                menu.entry(
                    "Expand",
                    Some(Box::new(ExpandNode)),
                    Self::on_menu(&this, move |canvas, window, cx| {
                        if let Some(index) = canvas.index_of(&close) {
                            canvas.activate(index, true, window, cx);
                        }
                    }),
                )
            };
            menu.entry(
                "Explore from here",
                None,
                Self::on_menu(&this, move |canvas, _, cx| {
                    canvas.walk_schema_from(&from, cx)
                }),
            )
            .separator()
            .entry(
                "Open table",
                None,
                open_action(OpenType {
                    type_name: name.clone(),
                    at_commit: None,
                    filter_id: None,
                    via: None,
                    preview: true,
                    filters: None,
                    separate: false,
                }),
            )
            .entry(
                "Details",
                Some(Box::new(OpenSelectedPage)),
                Self::on_menu(&this, move |_, _, cx| {
                    cx.emit(TypeEvent::Details(details.clone()))
                }),
            )
        }))
    }

    fn chip_menu(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ContextMenu> {
        let this = cx.entity().downgrade();
        let node = self.scene.nodes[index].clone();
        let pinned = pin_key(&node.id).is_some_and(|key| self.pinned.contains_key(&key));
        let exploring = self.mode() == Mode::Explore;
        // The schema the rows shown were read under, which can be older than the session's
        // until Refresh, so the grouping choices match the rows.
        let schema = self.exploration.read(cx).schema();
        let grouping = match &node.kind {
            SceneKind::Hub { key, .. } => self.exploration.read(cx).grouping(&key.group).cloned(),
            _ => None,
        };
        let names = match &node.kind {
            SceneKind::Node { node, .. } => self.session.read(cx).type_naming(&node.type_name),
            _ => None,
        };
        let at_commit = self.held_at();
        ContextMenu::build(window, cx, move |mut menu, _, _| {
            let id = node.id.clone();
            match &node.kind {
                SceneKind::Node {
                    node: graph_node,
                    expanded,
                    ..
                } => {
                    let (type_name, key) = (graph_node.type_name.clone(), graph_node.id.clone());
                    menu = menu
                        .entry(
                            "Open",
                            Some(Box::new(OpenSelectedPage)),
                            open_action(OpenNodePage::new(
                                type_name.clone(),
                                key.clone(),
                                at_commit.clone(),
                                false,
                            )),
                        )
                        .when(node.path.is_some(), |menu| {
                            if *expanded {
                                menu.entry(
                                    "Collapse",
                                    Some(Box::new(CollapseNode)),
                                    Self::on_menu(&this, move |canvas, _, cx| {
                                        canvas.close(&id, cx)
                                    }),
                                )
                            } else {
                                menu.entry(
                                    "Expand",
                                    Some(Box::new(ExpandNode)),
                                    Self::on_menu(&this, move |canvas, window, cx| {
                                        if let Some(index) = canvas.index_of(&id) {
                                            canvas.activate(index, true, window, cx);
                                        }
                                    }),
                                )
                            }
                        })
                        .entry(
                            "Canvas from here",
                            None,
                            open_action(ShowNodeOnCanvas {
                                type_name: type_name.clone(),
                                id: key.clone(),
                                at_commit: at_commit.clone(),
                                preview: true,
                            }),
                        )
                        .entry(
                            "Tree from here",
                            None,
                            open_action(ShowNodeInTree {
                                type_name: type_name.clone(),
                                id: key.clone(),
                                at_commit: at_commit.clone(),
                                preview: true,
                            }),
                        )
                        .entry(
                            "Open in table",
                            None,
                            open_action(OpenType {
                                type_name,
                                at_commit: at_commit.clone(),
                                filter_id: Some(key.clone()),
                                via: None,
                                preview: false,
                                filters: None,
                                separate: false,
                            }),
                        )
                        .when_some(names.clone(), |menu, names| {
                            menu.submenu("Show as", move |menu, _, _| {
                                studio_ui::node_names::add_to(menu, &names)
                            })
                        })
                        .separator()
                        .entry("Copy key", None, move |_, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(key.clone()));
                        });
                }
                SceneKind::Hub { key, open, .. } => {
                    let group = key.group.clone();
                    let owner = key.node.clone();
                    menu = menu.entry(
                        if *open { "Close" } else { "Open" },
                        None,
                        Self::on_menu(&this, {
                            let id = id.clone();
                            move |canvas, window, cx| {
                                if let Some(index) = canvas.index_of(&id) {
                                    canvas.activate(index, false, window, cx);
                                }
                            }
                        }),
                    );
                    // A single-target relationship (a manager, a parent folder) is followed
                    // to the end of its chain in one go.
                    if exploring
                        && schema
                            .as_ref()
                            .is_some_and(|schema| graph_store::is_field(schema, &group))
                    {
                        menu = menu.entry(
                            format!("Follow {} all the way", group.edge),
                            Some(Box::new(FollowRelationship)),
                            Self::on_menu(&this, move |canvas, _, cx| {
                                if let Some(index) = canvas.index_of(&id) {
                                    canvas.start_follow(index, cx);
                                }
                            }),
                        );
                    }
                    let sections = schema
                        .as_ref()
                        .map(|schema| gq_language::builder::GroupBy::sections(schema, &group))
                        .unwrap_or_default();
                    if exploring && !sections.is_empty() {
                        let (this, path, current) =
                            (this.clone(), node.path.clone(), grouping.clone());
                        let group = group.clone();
                        menu = menu.submenu("Group by", move |mut menu, _, _| {
                            let set = |by: Option<gq_language::builder::GroupBy>| {
                                let (group, path) = (group.clone(), path.clone());
                                Self::on_menu(&this, move |canvas, _, cx| {
                                    canvas.exploration.update(cx, |e, cx| {
                                        e.set_grouping(&group, by.clone(), cx);
                                        if let (true, Some(path)) = (by.is_some(), &path) {
                                            e.expand(path, cx);
                                        }
                                    });
                                })
                            };
                            menu = menu.toggleable_entry(
                                "No grouping",
                                current.is_none(),
                                IconPosition::Start,
                                None,
                                set(None),
                            );
                            // As the tree's menu shows them (spec 005).
                            for (heading, section) in &sections {
                                menu = menu.separator().header(heading.clone());
                                for by in section {
                                    menu = menu.toggleable_entry(
                                        by.label(),
                                        current.as_ref() == Some(by),
                                        IconPosition::Start,
                                        None,
                                        set(Some(by.clone())),
                                    );
                                }
                            }
                            menu
                        });
                    }
                    let back = gq_language::builder::reversed(&group, &owner.type_name);
                    menu = menu.entry(
                        "Open related table",
                        None,
                        open_action(OpenType {
                            type_name: group.other_type,
                            at_commit: at_commit.clone(),
                            filter_id: Some(owner.id),
                            via: Some(gq_language::builder::relationship_key(&back)),
                            preview: false,
                            filters: None,
                            separate: false,
                        }),
                    );
                }
                SceneKind::More {
                    note: Some(model::Note::Failed(targets)),
                    ..
                }
                | SceneKind::Note {
                    note: model::Note::Failed(targets),
                    ..
                } => {
                    let targets = targets.clone();
                    menu = menu.entry(
                        "Retry",
                        None,
                        Self::on_menu(&this, move |canvas, _, cx| canvas.retry(&targets, cx)),
                    );
                }
                SceneKind::More { key, .. } => {
                    let key = key.clone();
                    menu = menu.entry(
                        "Show more",
                        None,
                        Self::on_menu(&this, move |canvas, _, cx| {
                            canvas.show_more(key.clone(), cx)
                        }),
                    );
                }
                SceneKind::Note { .. } => {}
            }
            if pinned {
                let id = node.id.clone();
                menu = menu.separator().entry(
                    "Let the layout place it",
                    None,
                    Self::on_menu(&this, move |canvas, _, cx| {
                        canvas.unpin(std::slice::from_ref(&id), cx)
                    }),
                );
            }
            menu
        })
    }

    /// The menu for several marked chips at once.
    fn marked_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<ContextMenu> {
        let this = cx.entity().downgrade();
        let marked: Vec<SceneId> = self.marked.iter().cloned().collect();
        let count = self.marked_indices().len();
        let any_pinned = marked
            .iter()
            .any(|id| pin_key(id).is_some_and(|key| self.pinned.contains_key(&key)));
        let exploring = self.mode() == Mode::Explore;
        ContextMenu::build(window, cx, move |menu, _, _| {
            let ids = marked.clone();
            menu.header(format!("{count} selected"))
                .when(exploring, |menu| {
                    let (expand, collapse) = (ids.clone(), ids.clone());
                    menu.entry(
                        "Expand all",
                        None,
                        Self::on_menu(&this, move |canvas, window, cx| {
                            canvas.expand_marked_asking(&expand, window, cx)
                        }),
                    )
                    .entry(
                        "Collapse all",
                        None,
                        Self::on_menu(&this, move |canvas, _, cx| {
                            canvas.expand_marked(&collapse, false, cx)
                        }),
                    )
                })
                .entry("Keep where they are", None, {
                    let ids = ids.clone();
                    Self::on_menu(&this, move |canvas, _, cx| canvas.pin_marked(&ids, cx))
                })
                .when(any_pinned, |menu| {
                    let ids = ids.clone();
                    menu.entry(
                        "Let the layout place them",
                        None,
                        Self::on_menu(&this, move |canvas, _, cx| canvas.unpin(&ids, cx)),
                    )
                })
                .separator()
                .entry(
                    "Clear selection",
                    Some(Box::new(ClearSelection)),
                    Self::on_menu(&this, |canvas, _, cx| {
                        canvas.marked.clear();
                        cx.notify();
                    }),
                )
        })
    }

    fn canvas_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<ContextMenu> {
        let any_pinned = !self.pinned.is_empty();
        let any_hidden = !self.hidden.is_empty();
        let empty = self.scene.nodes.is_empty();
        ContextMenu::build(window, cx, move |menu, _, _| {
            menu.when(!empty, |menu| {
                menu.action("Fit to window", Box::new(FitToWindow))
                    .action("Select all", Box::new(SelectAll))
            })
            .when(any_pinned, |menu| {
                menu.action("Reset layout", Box::new(ResetLayout))
            })
            .when(any_hidden, |menu| {
                menu.action("Show hidden", Box::new(studio_actions::canvas::ShowHidden))
            })
        })
    }

    /// Opens or closes every marked node and relationship.
    fn expand_marked(&mut self, ids: &[SceneId], open: bool, cx: &mut Context<Self>) {
        if !open {
            self.close_all(ids, cx);
            return;
        }
        let paths = self.marked_paths(ids);
        self.exploration
            .update(cx, |e, cx| e.set_open(&paths, true, cx));
    }

    /// The paths of the marked nodes and pills among `ids`.
    fn marked_paths(&self, ids: &[SceneId]) -> Vec<ExplorePath> {
        let at = self.scene.indices();
        ids.iter()
            .filter_map(|id| at.get(id).copied())
            .filter_map(|index| {
                let node = &self.scene.nodes[index];
                match node.kind {
                    SceneKind::Node { .. } | SceneKind::Hub { .. } => node.path.clone(),
                    _ => None,
                }
            })
            .collect()
    }

    /// Expand all on the marked chips, asked first when it opens more than a canvas can show
    /// well or asks thousands of reads ([`graph_store::Opening::asks`]; spec 006).
    fn expand_marked_asking(
        &mut self,
        ids: &[SceneId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = self.marked_paths(ids);
        let opening = self.exploration.read(cx).opening(&paths, false);
        let exploration = self.exploration.clone();
        let expand = move |_: &mut Window, cx: &mut App| {
            exploration.update(cx, |e, cx| e.set_open(&paths, true, cx));
        };
        if opening.asks() {
            studio_workspace::confirm_expand(window, cx, opening.nodes, opening.reads, expand);
        } else {
            expand(window, cx);
        }
    }

    /// Keeps the marked chips where they are drawn now.
    fn pin_marked(&mut self, ids: &[SceneId], cx: &mut Context<Self>) {
        let at = self.scene.indices();
        for id in ids {
            if let (Some(key), Some(index)) = (pin_key(id), at.get(id))
                && let Some(position) = self.positions.get(*index)
            {
                self.pinned.insert(key, *position);
            }
        }
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// Lets the layout place chips again.
    fn unpin(&mut self, ids: &[SceneId], cx: &mut Context<Self>) {
        for id in ids {
            if let Some(key) = pin_key(id) {
                self.pinned.remove(&key);
            }
            self.known.remove(id);
        }
        cx.emit(ItemEvent::UpdateTab);
        self.rebuild(cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = self
            .scene
            .nodes
            .iter()
            .map(|node| node.id.clone())
            .collect();
        cx.notify();
    }

    fn clear_selection(&mut self, _: &ClearSelection, _: &mut Window, cx: &mut Context<Self>) {
        // Esc ends a follow under way first: it stops where it got to.
        if self.follow.take().is_some() {
            cx.notify();
            return;
        }
        if self.marked.is_empty() {
            cx.propagate();
            return;
        }
        self.marked.clear();
        cx.notify();
    }

    fn scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.settle_camera(cx);
        self.camera_touched = true;
        self.view_moved_by_hand();
        let delta = event.delta.pixel_delta(window.line_height());
        let factor = (-f32::from(delta.y) * 0.004).exp();
        self.zoom_around(factor, Some(event.position), window);
        cx.notify();
    }

    fn pinch(&mut self, event: &PinchEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.settle_camera(cx);
        self.camera_touched = true;
        self.view_moved_by_hand();
        self.zoom_around(1. + event.delta, Some(event.position), window);
        cx.notify();
    }

    /// Takes the placed nodes of a restored canvas, and lays out again around them.
    fn restore_pins(&mut self, pinned: HashMap<String, Vec2>, cx: &mut Context<Self>) {
        self.pinned = pinned;
        self.fit_pending = true;
        self.rebuild(cx);
    }

    fn reset_layout(&mut self, _: &ResetLayout, _window: &mut Window, cx: &mut Context<Self>) {
        self.pinned.clear();
        self.known.clear();
        self.hub_limits.clear();
        self.fit_pending = true;
        // The chips drawn glide to their new places and the view to the fit (spec 006,
        // Motion); a walk not drawn yet is fitted at once.
        self.fit_glides = !self.scene.nodes.is_empty();
        cx.emit(ItemEvent::UpdateTab);
        self.rebuild(cx);
    }

    fn fit_to_window(&mut self, _: &FitToWindow, window: &mut Window, cx: &mut Context<Self>) {
        let from = self.camera_now(motion::now(cx));
        let viewport = self.viewport(window);
        self.fit(viewport);
        // Fitted on request: a resize fits again until the view is moved by hand.
        self.camera_touched = false;
        self.view_moved_by_hand();
        self.glide_from(from, cx);
        cx.notify();
    }

    fn zoom_in(&mut self, _: &ZoomIn, window: &mut Window, cx: &mut Context<Self>) {
        let from = self.camera_now(motion::now(cx));
        self.zoom_around(ZOOM_STEP, None, window);
        self.camera_touched = true;
        self.view_moved_by_hand();
        self.glide_from(from, cx);
        cx.notify();
    }

    fn zoom_out(&mut self, _: &ZoomOut, window: &mut Window, cx: &mut Context<Self>) {
        let from = self.camera_now(motion::now(cx));
        self.zoom_around(1. / ZOOM_STEP, None, window);
        self.camera_touched = true;
        self.view_moved_by_hand();
        self.glide_from(from, cx);
        cx.notify();
    }

    fn expand_node(&mut self, _: &ExpandNode, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.selected_index() {
            self.activate(index, true, window, cx);
        }
    }

    fn collapse_node(&mut self, _: &CollapseNode, _: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected_index() else {
            return;
        };
        let id = self.scene.nodes[index].id.clone();
        self.close(&id, cx);
    }

    /// The node a node was reached from, past its hub: what `[` walks back to.
    fn reached_from(&self, index: usize) -> Option<usize> {
        let mut current = self.scene.nodes.get(index)?.parent;
        while let Some(ix) = current {
            match self.scene.nodes[ix].kind {
                SceneKind::Hub { .. } | SceneKind::More { .. } => {
                    current = self.scene.nodes[ix].parent
                }
                _ => return Some(ix),
            }
        }
        None
    }

    fn walk_back(&mut self, _: &WalkBack, _: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.selected_index() else {
            return;
        };
        if let Some(parent) = self.reached_from(from) {
            let mut walked = std::mem::take(&mut self.walked);
            walked.push(self.scene.nodes[from].id.clone());
            self.select(Some(parent), cx);
            self.walked = walked;
        }
    }

    fn walk_forward(&mut self, _: &WalkForward, _: &mut Window, cx: &mut Context<Self>) {
        let mut walked = std::mem::take(&mut self.walked);
        while let Some(id) = walked.pop() {
            if let Some(index) = self.index_of(&id) {
                self.select(Some(index), cx);
                break;
            }
        }
        self.walked = walked;
    }

    /// ⌘↵: the selected node's page (spec 014), or the selected type's description, as a
    /// second click opens them.
    fn open_selected_page(
        &mut self,
        _: &OpenSelectedPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.selected_index() {
            self.open(index, window, cx);
        }
    }

    /// F: the selected node in the middle, close enough to read.
    fn focus_selected(&mut self, _: &FocusSelected, _: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected_index() else {
            return;
        };
        if let Some(position) = self.positions.get(index).copied() {
            let from = self.camera_now(motion::now(cx));
            self.center = position;
            self.zoom = self.zoom.clamp(1.25, 2.);
            self.camera_touched = true;
            self.glide_from(from, cx);
            cx.notify();
        }
    }

    /// ⌥↵: follows the selected single-target relationship (a manager, a parent folder) to
    /// the end of its chain, each node it reaches expanded, so a chain of 40 managers is one
    /// action on one canvas. On a node reached through one, it follows the same relationship
    /// on from that node.
    fn follow_relationship(
        &mut self,
        _: &FollowRelationship,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.selected_index() {
            self.start_follow(index, cx);
        }
    }

    /// Starts following from chip `index`: a single-target pill, or a node reached through one.
    fn start_follow(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.draws_exploration() {
            return;
        }
        let Some(node) = self.scene.nodes.get(index) else {
            return;
        };
        let Some(schema) = self.exploration.read(cx).schema() else {
            return;
        };
        // The relationship, its field's path, the node it starts from and that node's path.
        let (group, field, last, owner) = match (&node.kind, &node.path) {
            (SceneKind::Hub { key, .. }, Some(path))
                if graph_store::is_field(&schema, &key.group) =>
            {
                let owner = node
                    .parent
                    .and_then(|parent| self.scene.nodes.get(parent))
                    .and_then(|parent| parent.path.clone());
                (key.group.clone(), path.clone(), key.node.clone(), owner)
            }
            // A node reached through a single-target relationship goes on along it, when its
            // type has that relationship too (a manager's manager, not a person's employer's).
            (
                SceneKind::Node {
                    node: graph_node, ..
                },
                Some(path),
            ) => match path.steps() {
                [
                    ..,
                    graph_store::Step::Group(group),
                    graph_store::Step::Node(_),
                ] if graph_store::is_field(&schema, group)
                    && continues(&schema, group, graph_node) =>
                {
                    (
                        group.clone(),
                        path.child_group(group),
                        graph_node.clone(),
                        Some(path.clone()),
                    )
                }
                _ => return,
            },
            _ => return,
        };
        let opens: Vec<ExplorePath> = owner.into_iter().chain([field.clone()]).collect();
        self.follow = Some(Follow {
            group,
            field,
            hops: 0,
            root: self.exploration.read(cx).root().cloned(),
            expected: HashSet::new(),
            last,
            recentre: true,
        });
        self.open_for_follow(&opens, cx);
        self.advance_follow(cx);
    }

    /// Opens `paths` for the follow under way, and records the walk's open paths it leaves, so
    /// an opening or closing by anything else is seen ([`Self::follow_still_wanted`]).
    fn open_for_follow(&mut self, paths: &[ExplorePath], cx: &mut Context<Self>) {
        self.exploration
            .update(cx, |exploration, cx| exploration.set_open(paths, true, cx));
        let open = self.exploration.read(cx).state().expanded.clone();
        if let Some(follow) = self.follow.as_mut() {
            follow.expected = open;
        }
    }

    /// Ends the follow under way when the walk changed under it: another root, or a path
    /// opened or closed by anything but the follow (a click, ⌫, an ancestor collapsed, Expand
    /// all). A follow is the person's one action; anything else they do takes over.
    fn follow_still_wanted(&mut self, cx: &mut Context<Self>) {
        let Some(follow) = self.follow.as_ref() else {
            return;
        };
        let exploration = self.exploration.read(cx);
        if exploration.root() != follow.root.as_ref()
            || exploration.state().expanded != follow.expected
        {
            self.follow = None;
        }
    }

    /// The person moved the view: a follow under way stops centring it on each node it
    /// reaches, and goes on walking.
    fn view_moved_by_hand(&mut self) {
        if let Some(follow) = self.follow.as_mut() {
            follow.recentre = false;
        }
    }

    /// Takes the next hop of the relationship being followed once its field's target is read:
    /// opens the target and its own field. Ends at a node with none, at a node already on the
    /// path, after [`FOLLOW_MAX`] hops, or when the field could not be read; the view centres on
    /// each node reached, so it travels with the chain.
    fn advance_follow(&mut self, cx: &mut Context<Self>) {
        let Some(follow) = self.follow.clone() else {
            return;
        };
        let entries = self.exploration.read(cx).entries();
        let Some(at) = entries.iter().position(|entry| {
            entry.path == follow.field && matches!(entry.kind, EntryKind::Field { .. })
        }) else {
            // Its node is not open yet, or the walk closed it: wait, or stop if closed.
            if !self.exploration.read(cx).state().is_expanded(&follow.field) {
                self.follow = None;
            }
            return;
        };
        let EntryKind::Field {
            target, loading, ..
        } = &entries[at].kind
        else {
            return;
        };
        let failed = entries.get(at + 1).is_some_and(|next| {
            next.parent == Some(at) && matches!(next.kind, EntryKind::Error { .. })
        });
        let Some(target) = target else {
            if !*loading || failed {
                self.follow = None;
            }
            return;
        };
        let node_path = follow.field.child_node(&target.node);
        let cycle = entries
            .iter()
            .any(|entry| entry.path == node_path && matches!(entry.kind, EntryKind::Cycle { .. }));
        // The walk is read uncapped and drawn capped (`canvas_max_nodes`): a target the
        // scene would leave out is not followed to. The follow ends at the last node drawn,
        // and the cap's banner says what is not drawn.
        let id = SceneId::Node(target.node.clone());
        let (drawn, full) = self.explore_scene(cx).map_or((false, true), |scene| {
            (
                scene.nodes.iter().any(|node| node.id == id),
                scene.nodes.len() >= scene.cap,
            )
        });
        if !drawn {
            if follow.recentre {
                self.center_on = Some(SceneId::Node(follow.last.clone()));
            }
            self.follow = None;
            return;
        }
        if follow.recentre {
            self.center_on = Some(id);
        }
        // A relationship that reaches another type (a person's employer) ends at its target,
        // which has no such relationship to go on along.
        let goes_on = self
            .exploration
            .read(cx)
            .schema()
            .is_some_and(|schema| continues(&schema, &follow.group, &target.node));
        if cycle || !goes_on || full || follow.hops + 1 >= FOLLOW_MAX {
            self.follow = None;
            return;
        }
        let next = node_path.child_group(&follow.group);
        self.follow = Some(Follow {
            field: next.clone(),
            hops: follow.hops + 1,
            last: target.node.clone(),
            ..follow
        });
        self.open_for_follow(&[node_path, next], cx);
    }

    fn move_selection(&mut self, direction: Vec2, cx: &mut Context<Self>) {
        let from = self.selected_index();
        let next = match from {
            Some(from) => layout::nearest_in_direction(&self.positions, from, direction),
            None => (!self.scene.nodes.is_empty()).then_some(0),
        };
        if let Some(next) = next {
            self.select(Some(next), cx);
            // The view keeps the chip the keys reached in sight, at once: an arrow key is
            // pressed many times a minute, which never animates (constitution VII).
            // A view moved for the keys is one the person placed: a resize then keeps the chip
            // in sight rather than fitting the walk again.
            if let Some(viewport) = self.bounds.get()
                && self.keep_selected_in(viewport)
            {
                self.camera_touched = true;
            }
        }
    }

    // ---- painting ----

    /// Draws the canvas as it is at `now`, the frame's one reading of the clock.
    fn render_canvas(&self, now: Instant, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = paint::Palette {
            text: Color::Default.color(cx),
            muted: Color::Muted.color(cx),
            error: Color::Error.color(cx),
            // Chips are white cards in the light theme, with interfaces.dev's shadow.
            card: studio_ui::ds::surface::solid(cx),
            shadow: studio_ui::ds::elevation::layers(studio_ui::ds::elevation::Lift::Rest, cx),
            pointed: studio_ui::ds::elevation::layers(studio_ui::ds::elevation::Lift::Hover, cx),
            on_tint: studio_ui::ds::surface::on_tint(cx),
            here: studio_ui::ds::surface::here(cx),
            here_halo: studio_ui::ds::surface::here_halo(cx),
            grid_dot: studio_ui::ds::surface::grid_dot(cx),
            canvas: studio_ui::ds::surface::canvas(cx),
            hub_dot: studio_ui::ds::surface::canvas_hub(cx),
            font: theme::theme_settings(cx).ui_font(cx).clone(),
            tints: self.session.read(cx).type_tints().clone(),
        };
        let scene = self.scene.clone();
        let texts = self.texts.clone();
        let positions: Arc<Vec<Vec2>> = if self.appear.is_empty() {
            self.positions.clone()
        } else {
            Arc::new(
                (0..self.positions.len())
                    .map(|index| self.drawn_position(index, now))
                    .collect(),
            )
        };
        let camera = self.camera_now(now);
        let (center, zoom) = (camera.center, camera.zoom);
        let moving = self.glide.as_ref().is_some_and(|g| g.is_running(now))
            || self.appear.values().any(|t| t.is_running(now));
        let selected = self.selected_index();
        let marked: HashSet<usize> = self.marked_indices().into_iter().collect();
        let hovered = self.hovered;
        let opened = self.opened_index();
        let bounds_cell = self.bounds.clone();
        let chips = self.chips.clone();
        let half_widths = self.half_widths.clone();
        canvas(
            move |bounds, window, _cx| {
                // A new size is fitted on the next frame, once the view knows it. Only this view
                // draws again: a whole-window refresh would redraw every cached tab and dock on
                // each frame of a dock's glide.
                let resized = bounds_cell.get().map(|b| b.size) != Some(bounds.size);
                bounds_cell.set(Some(bounds));
                if resized {
                    window.request_animation_frame();
                }
            },
            move |bounds, (), window, cx| {
                motion::keep_animating(moving, window);
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let screen: Vec<Point<Pixels>> = positions
                        .iter()
                        .map(|world| to_screen(*world, bounds, center, zoom))
                        .collect();
                    let lines = paint::Lines {
                        half_widths: &half_widths,
                        origin: to_screen(Vec2::default(), bounds, center, zoom),
                    };
                    paint::paint(
                        &scene, &texts, &screen, &lines, bounds, zoom, selected, &marked, hovered,
                        opened, &palette, &chips, window, cx,
                    );
                });
            },
        )
        .size_full()
    }

    /// The caption, bottom left: what is drawn, and what a click does.
    fn render_caption(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // What a click does; the summary at the top says what is drawn.
        let text = caption(self.mode());
        // A floating bar as the summary and zoom are: one height, surface and corner.
        studio_ui::ds::float_bar("canvas-caption", cx)
            .absolute()
            .bottom(px(space::EDGE))
            .left(px(space::EDGE))
            // A press on the caption is not one on a chip drawn under it; a drag passes over it.
            .when(self.drag.is_none(), |caption| caption.occlude())
            .child(
                div()
                    .px(px(space::MD))
                    .child(studio_ui::ds::text::meta(text).single_line()),
            )
    }

    /// A schema canvas's root as a menu of every type, by name: picking one walks the schema
    /// from it. None on any other canvas.
    fn render_schema_root(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let root = self.schema_root()?.to_owned();
        let schema = self.session.read(cx).schema_model()?;
        let mut names: Vec<String> = schema.nodes.iter().map(|n| n.name.clone()).collect();
        names.sort_by_key(|name| name.to_lowercase());
        let canvas = cx.entity().downgrade();
        Some(
            ui::PopoverMenu::new("canvas-schema-root")
                .trigger(
                    studio_ui::ds::bar_button("canvas-schema-root-button", format!("From {root}"))
                        .end_icon(Icon::new(IconName::ChevronDown))
                        .tip(studio_ui::ds::tooltip("Explore from another type")),
                )
                .menu(move |window, cx| {
                    let (names, canvas, root) = (names.clone(), canvas.clone(), root.clone());
                    Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                        for name in names.iter() {
                            let (canvas, chosen) = (canvas.clone(), name.clone());
                            menu = menu.toggleable_entry(
                                name.clone(),
                                *name == root,
                                ui::IconPosition::Start,
                                None,
                                move |_, cx| {
                                    canvas
                                        .update(cx, |canvas, cx| {
                                            canvas.walk_schema_from(&chosen, cx)
                                        })
                                        .ok();
                                },
                            );
                        }
                        menu
                    }))
                })
                .into_any_element(),
        )
    }

    /// The most nodes this graph's canvas draws (setting `studio.canvas_max_nodes`, or the
    /// graph's own).
    fn node_cap(&self, cx: &App) -> usize {
        self.session.read(cx).options(cx).canvas_max_nodes.max(1) as usize
    }

    fn render_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let exploration = self.exploration.read(cx);
        let state = exploration.state();
        let newer = exploration.newer_available();
        let summary = match self.mode() {
            // A result's nodes are the walk's roots (spec 061): what opened from them is said
            // apart from them, as the chips are drawn.
            Mode::Explore if let Some((_, data)) = &self.results => {
                let matches = studio_ui::plural(data.nodes.len(), "match", "matches");
                let opened = self.node_count.saturating_sub(data.nodes.len());
                let opened = if opened > 0 {
                    format!(
                        " · {} opened",
                        studio_ui::plural(opened, "neighbour", "neighbours")
                    )
                } else {
                    String::new()
                };
                format!("{} · {matches}{opened}", data.title)
            }
            Mode::Explore => {
                let root = exploration
                    .root()
                    .map(|root| {
                        state
                            .label(root)
                            .map(str::to_owned)
                            .unwrap_or_else(|| root.id.clone())
                    })
                    .unwrap_or_default();
                let nodes = studio_ui::plural(self.node_count, "node", "nodes");
                // Nodes hidden (by Hide Nodes) are said, as the menu offers them back: the
                // canvas did not lose them (constitution V).
                match self.hidden.len() {
                    0 => format!("From {root} · {nodes}"),
                    hidden => format!("From {root} · {nodes} · {hidden} hidden"),
                }
            }
            // The root is the picker's label, beside this.
            Mode::Schema => studio_ui::plural(self.node_count, "type", "types"),
        };
        let root_error = match (&state.root_status, self.mode()) {
            (Loadable::Failed(message), Mode::Explore) => Some(message.clone()),
            _ => None,
        };
        let capped = self.scene.capped.clone();
        let cap = self.scene.cap;
        // Floating pills are white cards in the light theme, like the chips. The canvas's
        // floating controls (what is drawn, search and zoom) read as one family, each
        // concentric around what it holds.
        // A press on one is not one on a chip drawn under it; a drag passes over them, as over
        // the caption.
        let dragging = self.drag.is_some();
        let schema_root = self.render_schema_root(cx);
        let panel = |id: &'static str| {
            studio_ui::ds::float_bar(id, cx).when(!dragging, |bar| bar.occlude())
        };
        let mode = self.mode();
        v_flex()
            .absolute()
            // The canvas's controls stand in from its edges as a toolbar's do from its column's,
            // apart as controls are: their first row where a toolbar centres its controls, so the
            // view strip is where the page's and the tree's are.
            .top(px((studio_ui::ds::size::TOOLBAR
                - studio_ui::ds::size::CONTROL)
                / 2.))
            .left(px(space::EDGE))
            .right(px(space::EDGE))
            .gap(px(space::CONTROLS))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(space::CONTROLS))
                    // The view strip first, at the top left as every tab has it, so switching
                    // views leaves it where it is; what is drawn follows it, its width changing
                    // as nodes open.
                    .children(studio_workspace::view_strip(Item::views(self, cx), cx))
                    // What is drawn, in a floating pill: the walk's root and its nodes, or the
                    // query.
                    .child(
                        panel("canvas-summary").children(schema_root).child(
                            div()
                                .px(px(space::MD))
                                .when(mode == Mode::Schema, |d| d.pl(px(space::XS)))
                                .child(studio_ui::ds::text::muted(summary).single_line()),
                        ),
                    )
                    .when(newer && self.results.is_none(), |d| {
                        d.child(
                            panel("canvas-newer").child(
                                studio_ui::ds::bar_button("canvas-refresh", "Newer data · Refresh")
                                    .tip_fn(|_, cx| {
                                        studio_ui::ds::tooltip_for_action_view(
                                            "The branch moved since this exploration was read",
                                            &Refresh,
                                            cx,
                                        )
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.exploration.update(cx, |e, cx| e.refresh(cx));
                                    })),
                            ),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        panel("canvas-zoom")
                            .when(!self.pinned.is_empty(), |panel| {
                                panel.child(
                                    studio_ui::ds::icon_button("reset-layout", IconName::RotateCcw)
                                        .tip_fn(|_window, cx| {
                                            studio_ui::ds::tooltip_for_action_view(
                                                "Reset the layout: forget the nodes you placed",
                                                &ResetLayout,
                                                cx,
                                            )
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.reset_layout(&ResetLayout, window, cx)
                                        })),
                                )
                            })
                            .child(
                                studio_ui::ds::icon_button("zoom-out", IconName::Dash)
                                    .tip_fn(|_window, cx| {
                                        studio_ui::ds::tooltip_for_action_view(
                                            "Zoom out", &ZoomOut, cx,
                                        )
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.zoom_out(&ZoomOut, window, cx)
                                    })),
                            )
                            .child(
                                studio_ui::ds::bar_button("zoom-fit", "Fit")
                                    .tip_fn(|_window, cx| {
                                        studio_ui::ds::tooltip_for_action_view(
                                            "Fit to window",
                                            &FitToWindow,
                                            cx,
                                        )
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.fit_to_window(&FitToWindow, window, cx)
                                    })),
                            )
                            .child(
                                studio_ui::ds::icon_button("zoom-in", IconName::Plus)
                                    .tip_fn(|_window, cx| {
                                        studio_ui::ds::tooltip_for_action_view(
                                            "Zoom in", &ZoomIn, cx,
                                        )
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.zoom_in(&ZoomIn, window, cx)
                                    })),
                            ),
                    ),
            )
            .children(root_error.map(|message| {
                h_flex().child(
                    panel("canvas-error")
                        .child(studio_ui::ds::icon::lead(IconName::Warning).color(Color::Error))
                        .child(studio_ui::ds::text::error(message))
                        .child(studio_ui::ds::bar_button("canvas-retry", "Retry").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.exploration.update(cx, |e, cx| {
                                    e.retry(&graph_store::LoadTarget::Root, cx)
                                });
                            }),
                        )),
                )
            }))
            .children(capped.map(|(hidden, type_name)| {
                h_flex().child(
                    panel("canvas-capped")
                        .child(studio_ui::ds::icon::lead(IconName::Warning).color(Color::Warning))
                        .child(studio_ui::ds::text::body(format!(
                            "Too many nodes to draw · {hidden} not shown (limit {cap})"
                        )))
                        // The tree shows the walk, which a results canvas does not draw.
                        .when(mode == Mode::Explore, |banner| {
                            banner.child(
                                studio_ui::ds::bar_button("canvas-tree", "Show in tree")
                                    .style(ButtonStyle::Outlined)
                                    .on_click({
                                        let walk = self.walk.clone();
                                        move |_, window, cx| {
                                            let Some((root, at_commit)) = walk.clone() else {
                                                return;
                                            };
                                            window.dispatch_action(
                                                Box::new(ShowNodeInTree {
                                                    type_name: root.type_name,
                                                    id: root.id,
                                                    at_commit,
                                                    preview: false,
                                                }),
                                                cx,
                                            )
                                        }
                                    }),
                            )
                        })
                        .child(
                            studio_ui::ds::bar_button("canvas-table", "Open as table")
                                .style(ButtonStyle::Filled)
                                .on_click({
                                    let at_commit = self.held_at();
                                    move |_, window, cx| {
                                        window.dispatch_action(
                                            Box::new(OpenType {
                                                type_name: type_name.clone(),
                                                at_commit: at_commit.clone(),
                                                filter_id: None,
                                                via: None,
                                                preview: false,
                                                filters: None,
                                                separate: false,
                                            }),
                                            cx,
                                        )
                                    }
                                }),
                        ),
                )
            }))
    }
}

/// Measures text with the UI font, as the painter shapes chip text, for the layout.
///
/// GPUI's app-level `layout_width` shapes each character with CoreText and keeps nothing, so
/// widths are kept here, per character, size and weight, for as long as the canvas lives.
fn measurer(cx: &App, widths: &CharWidths) -> impl Fn(&str, f32, gpui::FontWeight) -> f32 + use<> {
    let system = cx.text_system().clone();
    let font = theme::theme_settings(cx).ui_font(cx).clone();
    let widths = widths.clone();
    move |text, size, weight| {
        let mut widths = widths.borrow_mut();
        // The font changes with the theme settings: a new font starts afresh.
        if widths.0 != font.family {
            *widths = (font.family.clone(), HashMap::new());
        }
        let mut id = None;
        text.chars()
            .map(|ch| {
                *widths
                    .1
                    .entry((ch, size.to_bits(), weight.0.to_bits()))
                    .or_insert_with(|| {
                        let id = *id.get_or_insert_with(|| {
                            system.resolve_font(&gpui::Font {
                                weight,
                                ..font.clone()
                            })
                        });
                        f32::from(system.layout_width(id, px(size), ch))
                    })
            })
            .sum()
    }
}

/// Character widths measured so far, by character, size and weight, for one font family.
type CharWidths = Rc<RefCell<(SharedString, HashMap<(char, u32, u32), f32>)>>;

/// Each chip's text, its name wrapped, and half its width as `measure` measures it: made
/// once a layout, for the layout's room and for drawing the chips it places, so a frame
/// wraps and measures nothing.
fn chip_texts(
    scene: &Scene,
    measure: &impl Fn(&str, f32, gpui::FontWeight) -> f32,
) -> (Vec<paint::ChipText>, Vec<f32>) {
    scene
        .nodes
        .iter()
        .map(|node| {
            let text = paint::chip_text(node, measure);
            let half = paint::chip_width(&text, measure) / 2.;
            (text, half)
        })
        .unzip()
}

/// What a click does on a canvas in `mode`, as its caption says it; [`GraphCanvas::mouse_up`]
/// and [`GraphCanvas::activate`] do what it says.
fn caption(mode: Mode) -> &'static str {
    match mode {
        Mode::Schema => "click to expand · double-click for details · ⇧-drag to select",
        Mode::Explore => "click to expand · double-click to open · ⇧-drag to select",
    }
}

/// How long finished reads are gathered before the canvas is laid out again: about a frame.
const COALESCE_LOADS: std::time::Duration = std::time::Duration::from_millis(8);

/// How long the pointer rests on a chip before what it opens is read ahead.
const PREFETCH_AFTER: std::time::Duration = std::time::Duration::from_millis(120);
/// How long the pointer rests on a cut chip before it opens to its whole name: long enough
/// that passing over chips opens none.
const OPEN_AFTER: std::time::Duration = std::time::Duration::from_millis(400);

/// A menu entry that dispatches `action` from the window.
fn open_action<A: gpui::Action + Clone>(action: A) -> impl Fn(&mut Window, &mut App) + 'static {
    move |window, cx| window.dispatch_action(Box::new(action.clone()), cx)
}

/// The chips an area touches, by their bounds as last painted.
fn chips_in(area: Bounds<Pixels>, chips: &[Bounds<Pixels>]) -> Vec<usize> {
    chips
        .iter()
        .enumerate()
        .filter(|(_, chip)| chip.size.width > px(0.) && chip.intersects(&area))
        .map(|(index, _)| index)
        .collect()
}

fn scene_id_of(path: &ExplorePath, root: &NodeRef) -> SceneId {
    // A value of a grouped relationship is drawn as the relationship's hub.
    match path.group_step() {
        Some((group, _)) => SceneId::Hub(GroupKey::new(path.node(root).clone(), group.clone())),
        None => SceneId::Node(path.node(root).clone()),
    }
}

fn to_screen(world: Vec2, viewport: Bounds<Pixels>, center: Vec2, zoom: f32) -> Point<Pixels> {
    let middle = viewport.center();
    point(
        middle.x + px((world.x - center.x) * zoom),
        middle.y + px((world.y - center.y) * zoom),
    )
}

fn to_world(screen: Point<Pixels>, viewport: Bounds<Pixels>, center: Vec2, zoom: f32) -> Vec2 {
    let middle = viewport.center();
    Vec2::new(
        center.x + f32::from(screen.x - middle.x) / zoom,
        center.y + f32::from(screen.y - middle.y) / zoom,
    )
}

impl Render for GraphCanvas {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        self.renders.set(self.renders.get() + 1);
        // What the session's events left to read is read once the walk is drawn, and what its
        // changes left to lay out is laid out.
        if self.draws_exploration() && self.exploration.read(cx).owes_reads() {
            let exploration = self.exploration.clone();
            cx.defer(move |cx| exploration.update(cx, |e, cx| e.read_owed(cx)));
        }
        if self.layout_owed {
            cx.defer_in(window, |this, _, cx| this.lay_out_owed(cx));
        }
        let schema = self.session.read(cx).schema.clone();
        let body = match schema {
            Loadable::NotLoaded | Loadable::Loading => {
                Some(studio_ui::ds::loading_state("Reading the schema…").into_any_element())
            }
            Loadable::Failed(message) => Some(
                studio_ui::ds::error_state("The schema could not be read", message)
                    .into_any_element(),
            ),
            // A root that could not be read is drawn as no chip; the banner above says why.
            Loadable::Loaded(_)
                if self.mode() == Mode::Explore
                    && matches!(
                        self.exploration.read(cx).state().root_status,
                        Loadable::Failed(_)
                    ) =>
            {
                None
            }
            Loadable::Loaded(_) if self.scene.nodes.is_empty() => Some(
                match self.mode() {
                    // A result with no nodes says so, rather than laying nothing out.
                    Mode::Explore
                        if self
                            .results
                            .as_ref()
                            .is_some_and(|(_, results)| results.nodes.is_empty()) =>
                    {
                        studio_ui::ds::empty_state(IconName::Hash, "No nodes in the result")
                    }
                    Mode::Explore | Mode::Schema => studio_ui::ds::loading_state("Laying out…"),
                }
                .into_any_element(),
            ),
            Loadable::Loaded(_) => None,
        };
        let now = motion::now(cx);
        // The view or the chips moved under a pointer resting on a chip (a fit, a zoom key, a
        // glide, a layout): the chip under it is found again once this frame is painted, as a
        // pointer move would find it. A drag keeps its own.
        let drawn = (self.camera_now(now), Arc::as_ptr(&self.positions) as usize);
        let moving = !self.appear.is_empty() || self.glide.is_some();
        if self.hovered.is_some() && self.drag.is_none() && (moving || self.drawn != Some(drawn)) {
            let this = cx.entity().downgrade();
            window.on_next_frame(move |window, cx| {
                let position = window.mouse_position();
                this.update(cx, |this, cx| this.hover_at(position, cx)).ok();
            });
        }
        self.drawn = Some(drawn);
        // What has come to rest is forgotten, so nothing asks for another frame for it.
        self.appear.retain(|_, glide| glide.settle(now));
        if self.glide.as_mut().is_some_and(|glide| !glide.settle(now)) {
            self.glide = None;
        }
        // The fit waits for the canvas's own bounds, known once it has been painted, and
        // follows them while the person has not moved the view.
        if let Some(viewport) = self.bounds.get()
            && !self.scene.nodes.is_empty()
        {
            let resized = self.fitted_size.is_some_and(|size| size != viewport.size);
            // A fit asked for waits for the layout under way: drawn meanwhile, the canvas
            // still shows the one it replaces.
            let fit = self.fit_pending && self.layout_task.is_none();
            if fit || (resized && !self.camera_touched) {
                if self.fit_pending {
                    self.camera_touched = false;
                }
                // A fit after Reset layout glides there from where the view is drawn; a new
                // walk's first fit, and a fit that follows the canvas's size, are at once.
                let from = self.camera_now(now);
                let glides = fit && std::mem::take(&mut self.fit_glides);
                self.glide = None;
                self.fit(viewport);
                if glides {
                    self.glide_from(from, cx);
                }
            } else if self.drawn_size.is_some_and(|size| size != viewport.size) {
                // The person placed the view, so it is not fitted again; what is selected
                // stays in sight, as when the inspector opens beside the canvas.
                self.keep_selected_in(viewport);
            }
            self.drawn_size = Some(viewport.size);
        }
        let background = studio_ui::ds::surface::canvas(cx);
        let canvas = self.render_canvas(now, cx).into_any_element();
        let overlay = self.render_overlay(cx).into_any_element();
        // The area being drawn: a tinted rectangle from where the drag began to the pointer.
        let area = self
            .area
            .zip(self.bounds.get())
            .map(|((from, to), bounds)| {
                div()
                    .absolute()
                    .left(from.x.min(to.x) - bounds.origin.x)
                    .top(from.y.min(to.y) - bounds.origin.y)
                    .w((to.x - from.x).abs())
                    .h((to.y - from.y).abs())
                    .rounded(px(studio_ui::ds::radii(cx).xs))
                    .border_1()
                    .border_color(studio_ui::ds::surface::marquee_border(cx))
                    .bg(studio_ui::ds::surface::marquee(cx))
            });
        div()
            .id("graph-canvas")
            .key_context("Canvas")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(background)
            .on_action(cx.listener(Self::fit_to_window))
            .on_action(cx.listener(Self::reset_layout))
            .on_action(cx.listener(Self::zoom_in))
            .on_action(cx.listener(Self::zoom_out))
            .on_action(cx.listener(Self::expand_node))
            .on_action(cx.listener(Self::collapse_node))
            .on_action(cx.listener(Self::walk_back))
            .on_action(cx.listener(Self::walk_forward))
            .on_action(cx.listener(Self::open_selected_page))
            .on_action(cx.listener(Self::focus_selected))
            .on_action(cx.listener(Self::follow_relationship))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::clear_selection))
            .on_action(cx.listener(Self::select_node))
            .on_action(cx.listener(Self::expand_neighbourhood))
            .on_action(cx.listener(Self::collapse_nodes))
            .on_action(cx.listener(Self::show_more_of))
            .on_action(cx.listener(Self::hide_nodes))
            .on_action(cx.listener(Self::show_hidden))
            .on_action(cx.listener(Self::pin_nodes))
            .on_action(cx.listener(Self::unpin_nodes))
            .on_action(cx.listener(Self::reroot_here))
            // As in the tree: Refresh reads the walk again, and the workspace the session.
            .on_action(cx.listener(|this, _: &Refresh, _, cx| {
                if this.draws_exploration() {
                    this.exploration.update(cx, |e, cx| e.refresh(cx));
                }
                cx.propagate();
            }))
            .on_action(
                cx.listener(|this, _: &MoveLeft, _, cx| {
                    this.move_selection(Vec2::new(-1., 0.), cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &MoveRight, _, cx| {
                    this.move_selection(Vec2::new(1., 0.), cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &MoveUp, _, cx| this.move_selection(Vec2::new(0., -1.), cx)),
            )
            .on_action(
                cx.listener(|this, _: &MoveDown, _, cx| this.move_selection(Vec2::new(0., 1.), cx)),
            )
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::secondary_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            // Keys pressed do not count as the pointer leaving.
            .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered {
                    this.pointer_left(cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up_out))
            .on_scroll(cx.listener(Self::scroll))
            .on_pinch(cx.listener(Self::pinch))
            .child(canvas)
            .children(area)
            .children(body.map(|body| div().absolute().size_full().top_0().left_0().child(body)))
            .child(overlay)
            .children(
                self.context_menu
                    .as_ref()
                    .map(|(menu, position, _)| studio_ui::ds::menu_at(menu.clone(), *position)),
            )
            // Nothing drawn yet: the start state says it all.
            .when(!self.scene.nodes.is_empty(), |canvas| {
                canvas.child(self.render_caption(cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads that finish during a drag lay the canvas out again: the drag keeps moving the
    /// chips it took, wherever they now are, and stops moving one that is gone.
    #[test]
    fn a_drag_follows_its_chips_into_a_new_layout() {
        let scene = |names: &[&str]| {
            Arc::new(Scene {
                nodes: names
                    .iter()
                    .map(|name| crate::model::SceneNode {
                        id: SceneId::Node(NodeRef::new("T", *name)),
                        kind: SceneKind::Node {
                            node: NodeRef::new("T", *name),
                            root: false,
                            expanded: false,
                        },
                        label: (*name).into(),
                        color_key: (*name).into(),
                        parent: None,
                        path: None,
                    })
                    .collect(),
                edges: Vec::new(),
                capped: None,
                cap: 0,
            })
        };
        let before = scene(&["A", "B", "C"]);
        let mut drag = Drag {
            start: point(px(0.), px(0.)),
            center: Vec2::new(0., 0.),
            moved: true,
            delta: Vec2::default(),
            node: Some((1, Vec2::new(1., 1.))),
            took_chip: true,
            followers: vec![(2, Vec2::new(2., 2.)), (0, Vec2::new(0., 0.))],
            area: false,
            held: Vec::new(),
            scene: before.clone(),
        };
        drag.follow(&before);
        assert_eq!(drag.node, Some((1, Vec2::new(1., 1.))), "the same scene");
        // A chip inserted ahead of B, and A gone.
        let after = scene(&["New", "B", "Other", "C"]);
        drag.follow(&after);
        assert_eq!(drag.node, Some((1, Vec2::new(1., 1.))));
        assert_eq!(drag.followers, vec![(3, Vec2::new(2., 2.))]);
        // The dragged chip itself gone: the drag moves nothing, the view included.
        assert!(!drag.pans());
        drag.follow(&scene(&["C"]));
        assert_eq!(drag.node, None);
        assert_eq!(drag.followers, vec![(0, Vec2::new(2., 2.))]);
        assert!(!drag.pans());
    }

    #[test]
    fn an_area_marks_the_chips_it_touches() {
        let chip = |x: f32, y: f32| Bounds::new(point(px(x), px(y)), gpui::size(px(80.), px(24.)));
        let chips = vec![
            chip(0., 0.),
            chip(200., 0.),
            chip(100., 100.),
            // A chip not painted this frame (off screen) has no width and is never marked.
            Bounds::default(),
        ];
        let area = Bounds::from_corners(point(px(60.), px(-10.)), point(px(150.), px(110.)));
        assert_eq!(chips_in(area, &chips), [0, 2], "touching is enough");
        let nothing = Bounds::from_corners(point(px(500.), px(500.)), point(px(600.), px(600.)));
        assert!(chips_in(nothing, &chips).is_empty());
    }

    #[test]
    fn placed_nodes_round_trip_and_bad_data_reads_as_none() {
        let node = SceneId::Node(NodeRef {
            type_name: "Person".into(),
            id: "person-000001".into(),
        });
        let mut pinned = HashMap::new();
        pinned.insert(pin_key(&node).unwrap(), Vec2::new(-5.4, 7.4));
        let saved = pins_to_json(&pinned);
        let back = pins_from_json(&saved);
        assert_eq!(back.len(), 1);
        assert_eq!(back["node:Person/person-000001"], Vec2::new(-5., 7.));
        // A relationship pill is placed by hand like a node; "+K more" follows its pill.
        let hub = SceneId::Hub(GroupKey::new(
            NodeRef {
                type_name: "Person".into(),
                id: "person-000001".into(),
            },
            gq_language::RelationshipGroup {
                edge: "Knows".into(),
                direction: gq_language::Direction::Outgoing,
                other_type: "Person".into(),
            },
        ));
        assert_eq!(
            pin_key(&hub).as_deref(),
            Some("hub:Person/person-000001/out:Knows")
        );
        pinned.insert(pin_key(&hub).unwrap(), Vec2::new(40., 2.));
        assert_eq!(
            pins_from_json(&pins_to_json(&pinned))["hub:Person/person-000001/out:Knows"],
            Vec2::new(40., 2.)
        );
        assert!(pins_from_json(&serde_json::Value::Null).is_empty());
        assert!(
            pins_from_json(&serde_json::json!({"pinned": {"a": [1, "x"], "b": [1]}})).is_empty()
        );
    }

    /// A canvas over a session serving people, with Ada as the exploration's root.
    fn canvas_of_ada(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<GraphCanvas>, Entity<Exploration>, NodeRef) {
        cx.update(studio_theme::init_test);
        let (session, _served) = graph_store::test_server::followed_session(
            "node Person {\n  slug: String @key\n  name: String\n}\n",
            |_| serde_json::json!([{ "id": "p1", "label": "Ada", "n": 0 }]),
            cx,
        );
        cx.run_until_parked();
        let ada = NodeRef::new("Person", "p1");
        let canvas = cx.new(|cx| GraphCanvas::new(session, ada.clone(), None, cx));
        let exploration = canvas.read_with(cx, |canvas, _| canvas.exploration.clone());
        cx.run_until_parked();
        (canvas, exploration, ada)
    }

    /// The chips' texts of [`scene_of`]'s scene.
    fn texts_of(names: &[&str]) -> Vec<paint::ChipText> {
        let measure = |text: &str, _: f32, _: gpui::FontWeight| text.len() as f32 * 7.;
        scene_of(names)
            .nodes
            .iter()
            .map(|node| paint::chip_text(node, &measure))
            .collect()
    }

    fn scene_of(names: &[&str]) -> Scene {
        Scene {
            nodes: names
                .iter()
                .map(|name| crate::model::SceneNode {
                    id: SceneId::Node(NodeRef::new("T", *name)),
                    kind: SceneKind::Node {
                        node: NodeRef::new("T", *name),
                        root: false,
                        expanded: false,
                    },
                    label: (*name).into(),
                    color_key: (*name).into(),
                    parent: None,
                    path: None,
                })
                .collect(),
            edges: Vec::new(),
            capped: None,
            cap: 0,
        }
    }

    /// A relayout keeps the pointer on the chip it was on, wherever the chip now is; a drop
    /// redraws the canvas, which is drawn cached, so Reset layout shows.
    #[gpui::test]
    async fn a_relayout_keeps_the_hover_and_the_drag_and_a_drop_redraws(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let (canvas, _, _) = canvas_of_ada(cx);
        canvas.update(cx, |canvas, cx| {
            canvas.apply_layout(
                scene_of(&["A", "B"]),
                texts_of(&["A", "B"]),
                vec![10.; 2],
                vec![Vec2::default(); 2],
                cx,
            );
            canvas.hovered = Some(1);
            canvas.apply_layout(
                scene_of(&["New", "A", "B"]),
                texts_of(&["New", "A", "B"]),
                vec![10.; 3],
                vec![Vec2::default(); 3],
                cx,
            );
            assert_eq!(canvas.hovered, Some(2), "still on B");
            // A read that lands mid-drag lays out again: A stays under the pointer.
            canvas.drag = Some(Drag {
                start: point(px(0.), px(0.)),
                center: Vec2::default(),
                moved: true,
                delta: Vec2::new(5., 5.),
                node: Some((1, Vec2::new(1., 1.))),
                took_chip: true,
                followers: Vec::new(),
                area: false,
                held: Vec::new(),
                scene: canvas.scene.clone(),
            });
            canvas.apply_layout(
                scene_of(&["Z", "New", "A", "B"]),
                texts_of(&["Z", "New", "A", "B"]),
                vec![10.; 4],
                vec![Vec2::default(); 4],
                cx,
            );
            assert_eq!(canvas.positions[2], Vec2::new(6., 6.));
            assert!(
                !canvas.appear.contains_key(&2),
                "no glide away from the pointer"
            );
            let drag = canvas.drag.take().unwrap();
            assert_eq!(drag.node, Some((2, Vec2::new(1., 1.))));
        });
        let notified = Arc::new(AtomicUsize::new(0));
        let counted = notified.clone();
        let _counting = cx.update(|cx| {
            cx.observe(&canvas, move |_, _| {
                counted.fetch_add(1, Ordering::SeqCst);
            })
        });
        canvas.update(cx, |canvas, cx| {
            let drag = Drag {
                start: point(px(0.), px(0.)),
                center: Vec2::default(),
                moved: true,
                delta: Vec2::default(),
                node: Some((1, Vec2::default())),
                took_chip: true,
                followers: Vec::new(),
                area: false,
                held: Vec::new(),
                scene: canvas.scene.clone(),
            };
            canvas.place_dragged(&drag, cx);
            assert!(!canvas.pinned.is_empty());
        });
        cx.run_until_parked();
        assert!(notified.load(Ordering::SeqCst) > 0);
    }

    /// A new node cap is drawn at once: the canvas lays out again under it, and its banner names
    /// the cap the drawn scene was built under, never a newer one.
    #[gpui::test]
    async fn a_new_node_cap_is_drawn_at_once(cx: &mut gpui::TestAppContext) {
        cx.update(studio_theme::init_test);
        let (session, _served) = graph_store::test_server::followed_session(
            "node Person {\n  slug: String @key\n  name: String\n}\n",
            |_| serde_json::json!([]),
            cx,
        );
        cx.run_until_parked();
        let cap = |limit: u32, cx: &mut gpui::TestAppContext| {
            cx.update(|cx| {
                let mut settings = StudioSettings::default();
                settings.studio.canvas_max_nodes = limit;
                cx.set_global(settings);
            })
        };
        cap(2, cx);
        let person = |id: &str| studio_actions::graph::ResultNode {
            type_name: "Person".into(),
            id: id.into(),
            label: None,
        };
        let action = ShowResultsOnCanvas {
            title: "people".into(),
            nodes: vec![person("p1"), person("p2"), person("p3")],
            links: Vec::new(),
            at_commit: None,
            ..Default::default()
        };
        let canvas = cx.new(|cx| GraphCanvas::with_results(session, &action, cx));
        cx.run_until_parked();
        canvas.read_with(cx, |canvas, _| {
            assert_eq!(canvas.scene.nodes.len(), 2);
            assert_eq!(canvas.scene.cap, 2);
            assert_eq!(canvas.scene.capped.as_ref().map(|c| c.0), Some(1));
        });
        cap(3, cx);
        cx.run_until_parked();
        canvas.read_with(cx, |canvas, _| {
            assert_eq!(
                canvas.scene.nodes.len(),
                3,
                "laid out again under the new cap"
            );
            assert_eq!(canvas.scene.cap, 3);
            assert!(canvas.scene.capped.is_none());
        });
    }

    /// A query's result on a canvas is a walk from its nodes (spec 061): they are its roots,
    /// drawn as matches, the ones that share a row joined; the canvas is one tab per query tab
    /// whatever rows it holds, its strip is Table, Tree and Canvas, and the result read again
    /// shows its new rows in the canvas already open, with the node the person left the table
    /// on selected.
    #[gpui::test]
    async fn a_result_is_a_walk_from_its_nodes_in_a_mode_of_its_query_tab(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(studio_theme::init_test);
        let (session, _served) = graph_store::test_server::followed_session(
            "node Person {\n  slug: String @key\n  name: String\n}\n",
            |_| serde_json::json!([]),
            cx,
        );
        cx.run_until_parked();
        let person = |id: &str| studio_actions::graph::ResultNode {
            type_name: "Person".into(),
            id: id.into(),
            label: Some(id.to_uppercase()),
        };
        let result =
            |ids: &[&str], links: Vec<(usize, usize)>, select: Option<&str>| ShowResultsOnCanvas {
                title: "people".into(),
                nodes: ids.iter().map(|id| person(id)).collect(),
                links,
                snapshot: Some("c1".into()),
                from: Some("stored-query:people".into()),
                select: select.map(|id| studio_actions::NodeId {
                    type_name: "Person".into(),
                    id: id.into(),
                }),
                ..Default::default()
            };
        let first = result(&["p1", "p2", "p3"], vec![(0, 1)], Some("p2"));
        let canvas = cx.new(|cx| GraphCanvas::with_results(session.clone(), &first, cx));
        cx.run_until_parked();
        canvas.read_with(cx, |canvas, cx| {
            let key = Item::dedupe_key(canvas, cx).expect("a key").to_string();
            assert!(
                key.starts_with("canvas-result:") && key.ends_with(":stored-query:people"),
                "{key}"
            );
            assert_eq!(
                Item::view_family(canvas, cx).as_deref(),
                Some("stored-query:people")
            );
            // Roots are the matches: drawn as a walk's root is, with the pair of one row joined.
            let roots: Vec<&str> = canvas
                .scene
                .nodes
                .iter()
                .filter_map(|node| match &node.kind {
                    SceneKind::Node {
                        root: true, node, ..
                    } => Some(node.id.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(roots, ["p1", "p2", "p3"]);
            assert_eq!(Item::tab_title(canvas, cx).as_ref(), "people · Canvas");
            assert_eq!(canvas.scene.edges.len(), 1, "p1 and p2 share a row");
            assert_eq!(canvas.positions.len(), 3, "each laid out");
            assert_eq!(
                canvas.selected,
                Some(SceneId::Node(NodeRef::new("Person", "p2")))
            );
            let modes: Vec<_> = Item::views(canvas, cx)
                .iter()
                .map(|link| (link.kind, link.current))
                .collect();
            assert_eq!(
                modes,
                [
                    (ViewKind::Table, false),
                    (ViewKind::Tree, false),
                    (ViewKind::Canvas, true)
                ]
            );
            let back = Item::view_action(canvas, ViewKind::Table, cx).expect("its table");
            assert!(back.partial_eq(&ShowResultTable {
                key: "stored-query:people".into(),
                select: Some(studio_actions::NodeId {
                    type_name: "Person".into(),
                    id: "p2".into(),
                }),
            }));
            let tree = Item::view_action(canvas, ViewKind::Tree, cx).expect("its tree");
            let tree = tree
                .as_any()
                .downcast_ref::<ShowSetInTree>()
                .expect("an action");
            assert_eq!(tree.nodes.as_ref().map(Vec::len), Some(3));
            assert_eq!(tree.links, [(0, 1)]);
            assert_eq!(tree.snapshot.as_deref(), Some("c1"));
        });
        // Opening a node keeps the row's joining line: what the query related stays drawn
        // beside what opened, and nothing else is joined.
        canvas.update(cx, |canvas, cx| {
            let p3 = ExplorePath::root().child_node(&NodeRef::new("Person", "p3"));
            canvas
                .exploration
                .update(cx, |walk, cx| walk.expand(&p3, cx));
            canvas.lay_out_owed(cx);
        });
        cx.run_until_parked();
        canvas.read_with(cx, |canvas, _| {
            let at = |id: &str| canvas.index_of(&SceneId::Node(NodeRef::new("Person", id)));
            let (p1, p2, p3) = (at("p1").unwrap(), at("p2").unwrap(), at("p3").unwrap());
            let joined =
                |a: usize, b: usize| {
                    canvas.scene.edges.iter().any(|edge| {
                        (edge.from, edge.to) == (a, b) || (edge.from, edge.to) == (b, a)
                    })
                };
            assert!(joined(p1, p2), "the row's pair is still joined");
            assert!(
                !joined(p1, p3) && !joined(p2, p3),
                "nothing else is invented"
            );
        });
        // Read again: p1 leaves, p4 comes, the table was left on p4.
        canvas.update(cx, |canvas, cx| {
            canvas.show_result(&result(&["p2", "p3", "p4"], Vec::new(), Some("p4")), cx);
            // What a draw does when the walk owes a layout.
            canvas.lay_out_owed(cx);
        });
        cx.run_until_parked();
        canvas.read_with(cx, |canvas, _| {
            let drawn: Vec<&str> = canvas
                .scene
                .nodes
                .iter()
                .filter_map(|node| match &node.kind {
                    SceneKind::Node { node, .. } => Some(node.id.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(drawn, ["p2", "p3", "p4"]);
            assert!(
                canvas.scene.edges.is_empty(),
                "the pair is gone with its row"
            );
            assert_eq!(
                canvas.selected,
                Some(SceneId::Node(NodeRef::new("Person", "p4")))
            );
        });
    }

    /// Leaving a chip stops what was read ahead for it and is still out, as leaving a tree row
    /// does: the read is let go, and nothing says it was asked for.
    /// A schema canvas walks types: it opens from its root expanded, a type it reaches
    /// expands to its related types, "+K more" shows more, closing a type takes back what
    /// only it reached, and walking from another type starts again from it (spec 006,
    /// "Ontology on the canvas").
    #[gpui::test]
    async fn a_schema_canvas_walks_types(cx: &mut gpui::TestAppContext) {
        cx.update(studio_theme::init_test);
        let (session, _served) = graph_store::test_server::followed_session(
            "node Person { slug: String @key }\nnode Task { slug: String @key }\nnode Org { slug: String @key }\nedge AssignedTo: Task -> Person\nedge WorksAt: Person -> Org\n",
            |_| serde_json::json!([]),
            cx,
        );
        cx.run_until_parked();
        let canvas = cx.new(|cx| GraphCanvas::for_schema(session, "Task", false, cx));
        cx.run_until_parked();
        let labels = |canvas: &Entity<GraphCanvas>, cx: &mut gpui::TestAppContext| {
            canvas.read_with(cx, |canvas, _| {
                canvas
                    .scene
                    .nodes
                    .iter()
                    .map(|node| node.label.clone())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(labels(&canvas, cx), ["Task", "→ AssignedTo", "Person"]);
        let person = canvas
            .read_with(cx, |canvas, _| {
                canvas.index_of(&SceneId::Node(schema_walk::type_ref("Person")))
            })
            .unwrap();
        canvas.update(cx, |canvas, cx| {
            let node = canvas.scene.nodes[person].clone();
            canvas.activate_type(node, true, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            labels(&canvas, cx),
            ["Task", "→ AssignedTo", "Person", "→ WorksAt", "Org"]
        );
        canvas.update(cx, |canvas, cx| {
            canvas.close(&SceneId::Node(schema_walk::type_ref("Person")), cx)
        });
        cx.run_until_parked();
        assert_eq!(labels(&canvas, cx), ["Task", "→ AssignedTo", "Person"]);
        canvas.update(cx, |canvas, cx| canvas.walk_schema_from("Org", cx));
        cx.run_until_parked();
        assert_eq!(labels(&canvas, cx), ["Org", "← WorksAt", "Person"]);
        canvas.read_with(cx, |canvas, _| assert_eq!(canvas.mode(), Mode::Schema));
    }

    #[gpui::test]
    async fn leaving_a_chip_stops_its_read_ahead(cx: &mut gpui::TestAppContext) {
        cx.update(studio_theme::init_test);
        let (session, _served) = graph_store::test_server::followed_session(
            "node Person {\n  slug: String @key\n  name: String\n}\nedge Knows: Person -> Person\n",
            |_| serde_json::json!([{ "id": "p1", "label": "Ada", "n": 1 }]),
            cx,
        );
        cx.run_until_parked();
        let canvas = cx.new(|cx| GraphCanvas::new(session, NodeRef::new("Person", "p1"), None, cx));
        let exploration = canvas.read_with(cx, |canvas, _| canvas.exploration.clone());
        cx.run_until_parked();
        // Answers that come in together are laid out after a short wait, when the canvas is
        // drawn (here, by hand: it has no window).
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        canvas.update(cx, |canvas, cx| canvas.lay_out_owed(cx));
        cx.run_until_parked();
        let (hub, key) = canvas.read_with(cx, |canvas, _| {
            canvas
                .scene
                .nodes
                .iter()
                .enumerate()
                .find_map(|(index, node)| match &node.kind {
                    SceneKind::Hub { key, .. } => Some((index, key.clone())),
                    _ => None,
                })
                .unwrap()
        });
        let asked = |cx: &mut gpui::TestAppContext| {
            exploration.read_with(cx, |exploration, _| {
                exploration.state().neighbours.contains_key(&key)
            })
        };
        // The pointer rests on a relationship pill: its first neighbours are read ahead.
        canvas.update(cx, |canvas, cx| {
            canvas.hovered = Some(hub);
            canvas.prefetch_hovered(cx);
            let path = canvas.read_ahead.clone().unwrap();
            canvas
                .exploration
                .update(cx, |exploration, cx| exploration.prefetch(&path, cx));
        });
        assert!(asked(cx), "read ahead");
        // It leaves before they answer: they stop.
        canvas.update(cx, |canvas, cx| canvas.pointer_left(cx));
        cx.run_until_parked();
        assert!(!asked(cx), "stopped, and nothing says they were asked for");
    }

    /// ⌘R reads the walk again, as in the tree: a canvas on a branch another writer moved
    /// offers the newer data, and the key takes it.
    #[gpui::test]
    async fn cmd_r_reads_the_canvas_again(cx: &mut gpui::TestAppContext) {
        cx.update(studio_theme::init_test);
        let (session, served) = graph_store::test_server::followed_session(
            "node Person {\n  slug: String @key\n  name: String\n}\nedge Knows: Person -> Person\n",
            |_| serde_json::json!([{ "id": "p1", "label": "Ada", "n": 0 }]),
            cx,
        );
        cx.run_until_parked();
        let shown = session.clone();
        let (canvas, cx) = cx.add_window_view(move |_, cx| {
            GraphCanvas::new(shown.clone(), NodeRef::new("Person", "p1"), None, cx)
        });
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.executor()
                    .advance_clock(std::time::Duration::from_millis(10));
            }
            cx.run_until_parked();
        };
        settle(cx);
        served.lock().unwrap().commit(
            "c2",
            vec![graph_store::test_server::node_change("Person", "p1")],
        );
        session.update(cx, |session, cx| session.check_heads(cx));
        settle(cx);
        let exploration = canvas.read_with(cx, |canvas, _| canvas.exploration.clone());
        assert!(exploration.read_with(cx, |exploration, _| exploration.newer_available()));
        cx.update(|window, cx| window.focus(&canvas.focus_handle(cx), cx));
        cx.dispatch_action(Refresh);
        settle(cx);
        assert!(!exploration.read_with(cx, |exploration, _| exploration.newer_available()));
    }

    /// A walk's change that leaves its scene as drawn lays out nothing: the chips stay put, and
    /// no layout runs off the main thread for them. Before, every change laid the same scene
    /// out again, as "+K more" did while its page was read. A change of the scene lays out.
    #[gpui::test]
    async fn a_change_that_moves_no_chip_lays_out_nothing(cx: &mut gpui::TestAppContext) {
        cx.update(studio_theme::init_test);
        let (session, _served) = graph_store::test_server::followed_session(
            "node Person {\n  slug: String @key\n  name: String\n}\nedge Knows: Person -> Person\n",
            |_| serde_json::json!([{ "id": "p1", "label": "Ada", "n": 1 }]),
            cx,
        );
        cx.run_until_parked();
        let canvas = cx.new(|cx| GraphCanvas::new(session, NodeRef::new("Person", "p1"), None, cx));
        let exploration = canvas.read_with(cx, |canvas, _| canvas.exploration.clone());
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        canvas.update(cx, |canvas, cx| canvas.lay_out_owed(cx));
        cx.run_until_parked();
        let laid_out = canvas.read_with(cx, |canvas, _| {
            assert!(!canvas.scene.nodes.is_empty());
            canvas.layout_generation
        });

        canvas.update(cx, |canvas, cx| {
            canvas.owe_layout(cx);
            canvas.lay_out_owed(cx);
            assert!(!canvas.layout_owed);
        });
        cx.run_until_parked();
        assert_eq!(
            canvas.read_with(cx, |canvas, _| canvas.layout_generation),
            laid_out,
            "the same scene is not laid out again"
        );

        // A hub widened under the old root is not, under the new one.
        let widened = canvas.read_with(cx, |canvas, cx| {
            let root = NodeRef::new("Person", "p1");
            let group = canvas
                .session
                .read(cx)
                .schema_model()
                .unwrap()
                .relationships_of("Person")[0]
                .clone();
            GroupKey::new(root, group)
        });
        canvas.update(cx, |canvas, _| canvas.hub_limits.insert(widened, 48));
        exploration.update(cx, |exploration, cx| {
            exploration.root_at(NodeRef::new("Person", "p2"), cx)
        });
        let running = canvas.update(cx, |canvas, cx| {
            canvas.lay_out_owed(cx);
            assert!(canvas.layout_task.is_some(), "under way");
            // A change while it runs leaves it to finish and be shown, and is owed after it.
            canvas.owe_layout(cx);
            canvas.lay_out_owed(cx);
            assert!(canvas.layout_owed);
            canvas.layout_generation
        });
        assert!(running > laid_out, "another scene is");
        cx.run_until_parked();
        canvas.read_with(cx, |canvas, _| {
            assert_eq!(
                canvas.layout_generation, running,
                "the layout under way was kept"
            );
            assert!(canvas.hub_limits.is_empty(), "the old root's hubs");
            assert!(canvas.layout_task.is_none());
            assert!(!canvas.scene.nodes.is_empty(), "and shown");
        });
    }

    /// What a press on a chip does (spec 020): one click selects it, which the inspector shows; a
    /// second opens the node's page, kept, as it opens a row of a tree; ⇧-click marks a chip and
    /// leaves the selection where it is; a click on the canvas lets both go.
    #[gpui::test]
    async fn a_click_selects_a_chip_and_a_second_opens_its_page(cx: &mut gpui::TestAppContext) {
        cx.update(studio_theme::init_test);
        let (session, _served) = graph_store::test_server::followed_session(
            "node Person {\n  slug: String @key\n  name: String\n}\n",
            |_| serde_json::json!([]),
            cx,
        );
        cx.run_until_parked();
        let pages: Rc<RefCell<Vec<OpenNodePage>>> = Rc::default();
        cx.update(|cx| {
            let heard = pages.clone();
            cx.on_action(move |action: &OpenNodePage, _| heard.borrow_mut().push(action.clone()));
        });
        let person = |id: &str| studio_actions::graph::ResultNode {
            type_name: "Person".into(),
            id: id.into(),
            label: Some(id.to_uppercase()),
        };
        let action = ShowResultsOnCanvas {
            title: "people · result".into(),
            nodes: vec![person("p1"), person("p2")],
            links: vec![(0, 1)],
            at_commit: None,
            ..Default::default()
        };
        let (canvas, cx) =
            cx.add_window_view(|_, cx| GraphCanvas::with_results(session, &action, cx));
        cx.run_until_parked();
        // The chips where a frame would have painted them: one per node, side by side.
        let chip = |index: usize| {
            Bounds::new(
                point(px(100. * index as f32 + 20.), px(20.)),
                gpui::size(px(40.), px(20.)),
            )
        };
        let middle = |id: &str, cx: &mut gpui::VisualTestContext| {
            canvas.read_with(cx, |canvas, _| {
                let index = canvas
                    .index_of(&SceneId::Node(NodeRef::new("Person", id)))
                    .expect("drawn");
                chip(index).center()
            })
        };
        let press =
            |at: Point<Pixels>, shift: bool, clicks: usize, cx: &mut gpui::VisualTestContext| {
                let modifiers = gpui::Modifiers {
                    shift,
                    ..Default::default()
                };
                canvas.update_in(cx, |canvas, window, cx| {
                    let chips = (0..canvas.scene.nodes.len()).map(chip).collect();
                    *canvas.chips.borrow_mut() = chips;
                    for click_count in 1..=clicks {
                        let down = MouseDownEvent {
                            button: MouseButton::Left,
                            position: at,
                            modifiers,
                            click_count,
                            first_mouse: false,
                        };
                        canvas.mouse_down(&down, window, cx);
                        let up = MouseUpEvent {
                            button: MouseButton::Left,
                            position: at,
                            modifiers,
                            click_count,
                        };
                        canvas.mouse_up(&up, window, cx);
                    }
                });
                cx.run_until_parked();
            };
        let inspected = |cx: &mut gpui::VisualTestContext| {
            canvas.read_with(cx, |canvas, _| canvas.inspected_node().map(|node| node.id))
        };
        let (p1, p2) = (middle("p1", cx), middle("p2", cx));
        assert_eq!(
            inspected(cx),
            None,
            "a result's picture starts with nothing selected"
        );

        press(p1, false, 1, cx);
        assert_eq!(inspected(cx).as_deref(), Some("p1"));
        assert!(pages.borrow().is_empty(), "a click opens nothing");

        press(p1, false, 2, cx);
        let opened = pages.borrow_mut().drain(..).collect::<Vec<_>>();
        assert_eq!(opened.len(), 1, "{opened:?}");
        assert_eq!((opened[0].id.as_str(), opened[0].preview), ("p1", false));

        press(p2, true, 1, cx);
        assert_eq!(
            inspected(cx).as_deref(),
            Some("p1"),
            "a marked chip is not selected"
        );
        canvas.read_with(cx, |canvas, _| {
            assert!(
                canvas
                    .marked
                    .contains(&SceneId::Node(NodeRef::new("Person", "p2")))
            );
        });
        assert!(pages.borrow().is_empty());

        press(point(px(900.), px(600.)), false, 1, cx);
        assert_eq!(
            inspected(cx),
            None,
            "a click on the canvas lets the selection go"
        );
        canvas.read_with(cx, |canvas, _| assert!(canvas.marked.is_empty()));
    }

    /// A canvas of a result read at a commit holds that commit: the node it hands the inspector
    /// and the page it opens read there, after the session moves to another branch too, and
    /// its tab says so. A result read at the branch head opens what it opens at the head.
    #[gpui::test]
    async fn a_result_read_at_a_commit_opens_its_nodes_there(cx: &mut gpui::TestAppContext) {
        cx.update(studio_theme::init_test);
        let (session, _served) = graph_store::test_server::followed_session(
            "node Person {\n  slug: String @key\n  name: String\n}\n",
            |_| serde_json::json!([]),
            cx,
        );
        cx.run_until_parked();
        // What was opened, and at which commit.
        type Opened = Rc<RefCell<Vec<(&'static str, Option<String>)>>>;
        let opened: Opened = Rc::default();
        cx.update(|cx| {
            let heard = opened.clone();
            cx.on_action(move |action: &OpenNodePage, _| {
                heard.borrow_mut().push(("page", action.at_commit.clone()))
            });
        });
        let person = |id: &str| studio_actions::graph::ResultNode {
            type_name: "Person".into(),
            id: id.into(),
            label: Some(id.to_uppercase()),
        };
        for (held, title) in [
            (Some("c1"), "people · result @ c1"),
            (None, "people · result"),
        ] {
            let action = ShowResultsOnCanvas {
                title: "people · result".into(),
                nodes: vec![person("p1"), person("p2")],
                links: vec![(0, 1)],
                at_commit: held.map(str::to_owned),
                ..Default::default()
            };
            let session = session.clone();
            let (canvas, cx) =
                cx.add_window_view(|_, cx| GraphCanvas::with_results(session, &action, cx));
            cx.update(|window, cx| window.focus(&canvas.focus_handle(cx), cx));
            cx.run_until_parked();
            // What the inspector is handed for the selected chip, and where it reads.
            let inspects =
                |canvas: &mut GraphCanvas, cx: &mut Context<GraphCanvas>| match Item::inspected(
                    canvas, cx,
                ) {
                    Some(Inspected::Node(node)) => {
                        assert_eq!(
                            (node.type_name.as_str(), node.id.as_str()),
                            ("Person", "p1")
                        );
                        node.at_commit
                    }
                    _ => panic!("the selected chip's node"),
                };
            canvas.update(cx, |canvas, cx| {
                assert_eq!(Item::tab_title(canvas, cx).as_ref(), title);
                canvas
                    .index_of(&SceneId::Node(NodeRef::new("Person", "p1")))
                    .expect("p1 is drawn");
                assert!(
                    Item::inspected(canvas, cx).is_none(),
                    "nothing selected yet"
                );
                canvas.selected = Some(SceneId::Node(NodeRef::new("Person", "p1")));
                let at = inspects(canvas, cx);
                opened.borrow_mut().push(("inspect", at));
            });
            cx.dispatch_action(OpenSelectedPage);
            // The session moves to another branch: the result's commit still holds.
            canvas.update(cx, |canvas, cx| {
                canvas
                    .session
                    .update(cx, |session, cx| session.set_branch("fix".into(), cx))
            });
            cx.run_until_parked();
            canvas.update(cx, |canvas, cx| {
                canvas.selected_index().expect("still selected");
                let at = inspects(canvas, cx);
                opened.borrow_mut().push(("inspect", at));
            });
            cx.dispatch_action(OpenSelectedPage);
            cx.run_until_parked();
            let held = held.map(str::to_owned);
            assert_eq!(
                opened.borrow_mut().drain(..).collect::<Vec<_>>(),
                [
                    ("inspect", held.clone()),
                    ("page", held.clone()),
                    ("inspect", held.clone()),
                    ("page", held),
                ],
            );
            canvas.update(cx, |canvas, cx| {
                canvas
                    .session
                    .update(cx, |session, cx| session.set_branch("main".into(), cx))
            });
        }
    }

    /// A canvas starts from where the person placed things on the graph's old canvas, as its own
    /// copy, and saves its root with them, so it comes back as the same walk (spec 020).
    #[gpui::test]
    async fn a_canvas_starts_from_the_graphs_saved_positions(cx: &mut gpui::TestAppContext) {
        cx.update(studio_theme::init_test);
        let (session, _served) = graph_store::test_server::followed_session(
            "node Person {\n  slug: String @key\n  name: String\n}\n",
            |_| serde_json::json!([{ "id": "p1", "label": "Ada", "n": 0 }]),
            cx,
        );
        cx.run_until_parked();
        // As a saved root-less canvas leaves them.
        let old = serde_json::json!({ "pinned": { "n:Person:p1": [12.0, 34.0] } });
        let positions = pins_from_json(&old);
        session.update(cx, |session, _| {
            for (key, at) in positions {
                session.canvas_positions.insert(key, [at.x, at.y]);
            }
        });
        let ada = NodeRef::new("Person", "p1");
        let held = Some("c1".to_owned());
        let canvas = cx.new(|cx| GraphCanvas::new(session.clone(), ada.clone(), held, cx));
        canvas.update(cx, |canvas, cx| {
            assert_eq!(canvas.pinned["n:Person:p1"], Vec2::new(12., 34.));
            canvas.pinned.clear();
            let saved = Item::serialize(canvas, cx).expect("a walk is saved");
            assert_eq!(saved.data["type_name"], "Person");
            assert_eq!(saved.data["id"], "p1");
            assert_eq!(saved.data["at_commit"], "c1");
            let key = Item::dedupe_key(canvas, cx).expect("a walk has a key");
            assert_eq!(
                key.as_ref(),
                format!("canvas:{}:Person:p1@c1", canvas.session.read(cx).graph_id)
            );
        });
        session.read_with(cx, |session, _| {
            assert!(
                session.canvas_positions.contains_key("n:Person:p1"),
                "a tab's reset leaves the graph's saved positions alone"
            );
        });
    }
    /// A reporting chain on a fake server: p1 reports to p2, p2 to p3, and so on up to
    /// `length` people; the last reports to nobody. Each person's manager is a single-target
    /// relationship, drawn as a pill.
    pub(super) const CHAIN_SCHEMA: &str = "node Person {\n  slug: String @key\n  name: String\n}\n\
        edge ReportsTo: Person -> Person @card(0..1)\n";

    pub(super) fn chain_session(
        length: usize,
        cx: &mut gpui::TestAppContext,
    ) -> Entity<GraphSession> {
        named_chain_session(length, |n| format!("Person {n}"), cx)
    }

    /// [`chain_session`], each person named by `name`.
    pub(super) fn named_chain_session(
        length: usize,
        name: fn(usize) -> String,
        cx: &mut gpui::TestAppContext,
    ) -> Entity<GraphSession> {
        served_chain_session(length, name, cx).0
    }

    /// [`named_chain_session`], with the fake server, to hold its reads.
    pub(super) fn served_chain_session(
        length: usize,
        name: fn(usize) -> String,
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<GraphSession>,
        std::sync::Arc<std::sync::Mutex<graph_store::test_server::Served>>,
    ) {
        cx.update(studio_theme::init_test);
        let (session, served) = graph_store::test_server::followed_session(
            CHAIN_SCHEMA,
            move |asked| {
                let id = asked["params"]["id"].as_str().unwrap_or("p1").to_owned();
                let n: usize = id.trim_start_matches('p').parse().unwrap_or(1);
                match asked["name"].as_str() {
                    Some("studio_node") => serde_json::json!([{ "id": id, "label": name(n) }]),
                    Some("studio_neighbours") if n < length => serde_json::json!([{
                        "id": format!("p{}", n + 1),
                        "label": name(n + 1),
                    }]),
                    _ => serde_json::json!([]),
                }
            },
            cx,
        );
        cx.run_until_parked();
        (session, served)
    }

    /// Settles a canvas's reads and layouts.
    pub(super) fn settle(cx: &mut gpui::VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(50));
        }
        cx.run_until_parked();
    }

    /// A canvas of a node reads the node before it opens (spec 006): one the graph has opens,
    /// on the walk that read it; one it does not have opens no canvas, and a toast says so.
    /// Before, a canvas opened on a node that does not exist and said so inside itself.
    #[gpui::test]
    async fn a_canvas_opens_only_on_a_node_that_exists(cx: &mut gpui::TestAppContext) {
        cx.update(studio_theme::init_test);
        let (session, _) = graph_store::test_server::followed_session(
            CHAIN_SCHEMA,
            |asked| {
                let id = asked["params"]["id"].as_str().unwrap_or_default();
                match (asked["name"].as_str(), id) {
                    (Some("studio_node"), "p1") => {
                        serde_json::json!([{ "id": id, "label": "Ada" }])
                    }
                    _ => serde_json::json!([]),
                }
            },
            cx,
        );
        cx.run_until_parked();
        cx.update(crate::init);
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.start_with_no_saved_tabs();
            workspace.set_session(session, window, cx)
        });
        settle(cx);
        let show = |id: &str| ShowNodeOnCanvas {
            type_name: "Person".into(),
            id: id.into(),
            at_commit: None,
            preview: false,
        };
        let tabs = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |workspace, _| {
                (
                    workspace.items().len(),
                    workspace
                        .toast_messages()
                        .last()
                        .map(|toast| toast.to_string()),
                )
            })
        };

        workspace.update_in(cx, |_, window, cx| {
            window.dispatch_action(Box::new(show("p404")), cx)
        });
        settle(cx);
        let (count, toast) = tabs(cx);
        assert_eq!(count, 0, "no canvas of nothing");
        assert!(
            toast.as_deref().is_some_and(|toast| toast.contains("p404")),
            "and it says so: {toast:?}"
        );

        workspace.update_in(cx, |_, window, cx| {
            window.dispatch_action(Box::new(show("p1")), cx)
        });
        settle(cx);
        let canvas = workspace.read_with(cx, |workspace, _| {
            workspace
                .active_item()
                .and_then(|item| item.to_any().downcast::<GraphCanvas>().ok())
        });
        let canvas = canvas.expect("a canvas of the node that exists");
        canvas.read_with(cx, |canvas, cx| {
            assert_eq!(
                canvas.exploration.read(cx).state().root_status,
                Loadable::Loaded(()),
                "on the walk that read it"
            );
        });
        assert_eq!(tabs(cx).0, 1);
    }

    /// The node a single-target relationship reaches expands on a click and on ↵, as the
    /// caption says ("click to expand"), and opens no page (H1 in the canvas UX report). Before,
    /// a click only selected it and ↵ opened its page in another tab, so a chain of managers
    /// stopped after one hop.
    #[gpui::test]
    async fn a_node_reached_through_a_single_target_relationship_expands(
        cx: &mut gpui::TestAppContext,
    ) {
        let session = chain_session(3, cx);
        let pages: Rc<RefCell<usize>> = Rc::default();
        cx.update(|cx| {
            let heard = pages.clone();
            cx.on_action(move |_: &OpenNodePage, _| *heard.borrow_mut() += 1);
        });
        let (canvas, cx) = cx.add_window_view(|_, cx| {
            GraphCanvas::new(session, NodeRef::new("Person", "p1"), None, cx)
        });
        cx.update(|window, cx| window.focus(&canvas.focus_handle(cx), cx));
        settle(cx);
        let exploration = canvas.read_with(cx, |canvas, _| canvas.exploration.clone());
        // Open p1's manager pill.
        canvas.update_in(cx, |canvas, window, cx| {
            let hub = canvas
                .scene
                .nodes
                .iter()
                .position(|node| matches!(node.kind, SceneKind::Hub { .. }))
                .expect("p1's manager pill");
            canvas.activate(hub, false, window, cx);
        });
        settle(cx);
        let p2 = SceneId::Node(NodeRef::new("Person", "p2"));
        let p2_path = canvas.read_with(cx, |canvas, _| {
            let index = canvas.index_of(&p2).expect("p2 is drawn");
            canvas.scene.nodes[index]
                .path
                .clone()
                .expect("p2 has a path")
        });
        // ↵ on p2 expands it, and opens no page.
        canvas.update_in(cx, |canvas, _, cx| {
            let index = canvas.index_of(&p2).unwrap();
            canvas.select(Some(index), cx);
        });
        cx.dispatch_action(ExpandNode);
        settle(cx);
        assert!(exploration.read_with(cx, |e, _| e.state().is_expanded(&p2_path)));
        assert_eq!(*pages.borrow(), 0, "no page opened");
        // p2's own manager pill is drawn, hanging off p2.
        canvas.read_with(cx, |canvas, _| {
            let p2 = canvas.index_of(&p2).unwrap();
            assert!(canvas.scene.nodes.iter().any(|node| {
                matches!(node.kind, SceneKind::Hub { .. }) && node.parent == Some(p2)
            }));
        });
    }

    /// Following a single-target relationship walks its whole chain on one canvas: from p1's
    /// manager pill, 41 people, each reached through the one before, and it stops at the one
    /// who reports to nobody. ⌥↵ on a node reached through one goes on from there.
    #[gpui::test]
    async fn following_a_relationship_walks_its_whole_chain(cx: &mut gpui::TestAppContext) {
        let session = chain_session(41, cx);
        let (canvas, cx) = cx.add_window_view(|_, cx| {
            GraphCanvas::new(session, NodeRef::new("Person", "p1"), None, cx)
        });
        cx.update(|window, cx| window.focus(&canvas.focus_handle(cx), cx));
        settle(cx);
        canvas.update_in(cx, |canvas, _, cx| {
            let hub = canvas
                .scene
                .nodes
                .iter()
                .position(|node| matches!(node.kind, SceneKind::Hub { .. }))
                .expect("p1's manager pill");
            canvas.select(Some(hub), cx);
        });
        cx.dispatch_action(FollowRelationship);
        for _ in 0..200 {
            settle(cx);
            if canvas.read_with(cx, |canvas, _| canvas.follow.is_none()) {
                break;
            }
        }
        canvas.update_in(cx, |canvas, _, cx| canvas.lay_out_owed(cx));
        settle(cx);
        canvas.read_with(cx, |canvas, _| {
            assert!(canvas.follow.is_none(), "the follow ended");
            for n in 1..=41 {
                let id = SceneId::Node(NodeRef::new("Person", format!("p{n}")));
                let index = canvas
                    .index_of(&id)
                    .unwrap_or_else(|| panic!("p{n} is drawn"));
                if n > 1 {
                    // Each hangs off the pill of the one before.
                    let pill = canvas.scene.nodes[index].parent.expect("a pill");
                    let owner = canvas.scene.nodes[pill].parent.expect("an owner");
                    assert_eq!(
                        canvas.scene.nodes[owner].id,
                        SceneId::Node(NodeRef::new("Person", format!("p{}", n - 1)))
                    );
                }
            }
            assert!(
                canvas
                    .index_of(&SceneId::Node(NodeRef::new("Person", "p42")))
                    .is_none(),
                "nobody past the end"
            );
        });
    }

    /// Long names wrap and their chips grow: drawn, a chain of file paths and meeting titles
    /// shows each over up to three lines, and no two chips overlap, since the layout makes
    /// room for each chip as tall and as wide as it is drawn. Pointing at chips and zooming
    /// then draw the canvas and wrap or lay out nothing: names are wrapped once, with the
    /// layout (docs/drawing.md).
    #[gpui::test]
    async fn long_names_wrap_and_drawing_them_wraps_nothing(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, ScrollDelta};
        let session = named_chain_session(
            6,
            |n| match n % 2 {
                0 => format!("/archive/2024/q3/contracts/northwind-global-msa-v{n}-final.pdf"),
                _ => format!("Quarterly business review {n} with Northwind Global procurement"),
            },
            cx,
        );
        let (canvas, cx) = cx.add_window_view(|_, cx| {
            GraphCanvas::new(session, NodeRef::new("Person", "p1"), None, cx)
        });
        cx.update(|window, cx| window.focus(&canvas.focus_handle(cx), cx));
        settle(cx);
        canvas.update_in(cx, |canvas, _, cx| {
            let hub = canvas
                .scene
                .nodes
                .iter()
                .position(|node| matches!(node.kind, SceneKind::Hub { .. }))
                .expect("p1's manager pill");
            canvas.start_follow(hub, cx);
        });
        for _ in 0..40 {
            settle(cx);
            if canvas.read_with(cx, |canvas, _| canvas.follow.is_none()) {
                break;
            }
        }
        // Every layout in, then the whole chain fitted to the window.
        canvas.update_in(cx, |canvas, _, cx| canvas.lay_out_owed(cx));
        settle(cx);
        canvas.update_in(cx, |canvas, window, cx| {
            canvas.center_on = None;
            // Fitted at once: the chips' places are checked, not a glide to them.
            canvas.glide = None;
            canvas.appear.clear();
            canvas.fit(canvas.viewport(window));
            cx.notify();
        });
        settle(cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let rects: Vec<Bounds<Pixels>> = canvas.read_with(cx, |canvas, _| {
            let wrapped = canvas
                .texts
                .iter()
                .filter(|text| text.rows.len() > 1)
                .count();
            assert!(wrapped >= 6, "every long name wraps ({wrapped})");
            assert!(
                canvas
                    .texts
                    .iter()
                    .all(|text| text.rows.len() <= paint::CHIP_MAX_LINES)
            );
            canvas.chips.borrow().clone()
        });
        let drawn: Vec<&Bounds<Pixels>> = rects
            .iter()
            .filter(|rect| rect.size.width > px(0.))
            .collect();
        assert!(drawn.len() >= 12, "the chain is drawn: {}", drawn.len());
        for (i, a) in drawn.iter().enumerate() {
            for b in &drawn[i + 1..] {
                assert!(!a.intersects(b), "chips overlap: {a:?} {b:?}");
            }
        }
        // Point at every chip, then zoom: drawn again, nothing wrapped or laid out.
        let (made, generation, renders) = canvas.read_with(cx, |canvas, _| {
            (
                paint::CHIP_TEXTS_MADE.with(std::cell::Cell::get),
                canvas.layout_generation,
                canvas.renders.get(),
            )
        });
        for rect in &drawn {
            cx.simulate_mouse_move(rect.center(), None, Modifiers::none());
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        cx.simulate_event(ScrollEvent {
            position: drawn[0].center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(40.))),
            ..Default::default()
        });
        settle(cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        canvas.read_with(cx, |canvas, _| {
            assert!(canvas.renders.get() > renders, "pointing draws the canvas");
            assert_eq!(canvas.layout_generation, generation, "no layout");
            assert_eq!(
                paint::CHIP_TEXTS_MADE.with(std::cell::Cell::get),
                made,
                "no name wrapped again"
            );
        });
    }

    /// Following a single-target relationship to another type (a person's employer) ends at
    /// its target, which has no such relationship: the company is drawn and the follow
    /// stops. Before, it opened the relationship on the company too and never ended.
    #[gpui::test]
    async fn following_a_relationship_to_another_type_ends_at_its_target(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(studio_theme::init_test);
        let (session, _served) = graph_store::test_server::followed_session(
            "node Person {\n  slug: String @key\n  name: String\n}\n\
             node Company {\n  slug: String @key\n  name: String\n}\n\
             edge Employer: Person -> Company @card(0..1)\n",
            |asked| match (asked["name"].as_str(), asked["params"]["id"].as_str()) {
                (Some("studio_node"), _) => serde_json::json!([{ "id": "p1", "label": "Ada" }]),
                (Some("studio_neighbours"), Some("p1")) => {
                    serde_json::json!([{ "id": "c1", "label": "Acme" }])
                }
                _ => serde_json::json!([]),
            },
            cx,
        );
        cx.run_until_parked();
        let (canvas, cx) = cx.add_window_view(|_, cx| {
            GraphCanvas::new(session, NodeRef::new("Person", "p1"), None, cx)
        });
        settle(cx);
        canvas.update_in(cx, |canvas, _, cx| {
            let hub = canvas
                .scene
                .nodes
                .iter()
                .position(|node| matches!(node.kind, SceneKind::Hub { .. }))
                .expect("Ada's employer pill");
            canvas.start_follow(hub, cx);
        });
        for _ in 0..10 {
            settle(cx);
        }
        canvas.read_with(cx, |canvas, _| {
            assert!(canvas.follow.is_none(), "the follow ended at the company");
            assert!(
                canvas
                    .index_of(&SceneId::Node(NodeRef::new("Company", "c1")))
                    .is_some(),
                "the company is drawn"
            );
        });
    }

    /// A follow p1's manager pill started, on a canvas of a chain of `length`, with the server
    /// holding every read once it has started, so the follow waits on its next hop.
    fn waiting_follow(
        length: usize,
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<GraphCanvas>, &mut gpui::VisualTestContext) {
        let (session, served) = served_chain_session(length, |n| format!("Person {n}"), cx);
        let (canvas, cx) = cx.add_window_view(|_, cx| {
            GraphCanvas::new(session, NodeRef::new("Person", "p1"), None, cx)
        });
        cx.update(|window, cx| window.focus(&canvas.focus_handle(cx), cx));
        settle(cx);
        served.lock().unwrap().hold = Box::new(|_| true);
        canvas.update_in(cx, |canvas, _, cx| {
            let hub = canvas
                .scene
                .nodes
                .iter()
                .position(|node| matches!(node.kind, SceneKind::Hub { .. }))
                .expect("p1's manager pill");
            canvas.start_follow(hub, cx);
        });
        settle(cx);
        assert!(
            canvas.read_with(cx, |canvas, _| canvas.follow.is_some()),
            "waiting"
        );
        (canvas, cx)
    }

    /// A follow is the person's one action, and anything else they do takes over: it ends when
    /// the walk is closed under it (here its root collapsed). Before, it ended only by itself:
    /// a collapse of its ancestor left it waiting, and it went on, expanding and centring the
    /// view, when the walk was opened again.
    #[gpui::test]
    async fn a_follow_ends_when_its_ancestor_is_collapsed(cx: &mut gpui::TestAppContext) {
        // The root collapsed: the follow's paths below it are left open, and it ends.
        let (canvas, cx) = waiting_follow(41, cx);
        let exploration = canvas.read_with(cx, |canvas, _| canvas.exploration.clone());
        exploration.update(cx, |e, cx| e.set_open(&[ExplorePath::root()], false, cx));
        settle(cx);
        assert!(
            canvas.read_with(cx, |canvas, _| canvas.follow.is_none()),
            "collapsed"
        );
        // Opened again, nothing goes on by itself.
        exploration.update(cx, |e, cx| e.set_open(&[ExplorePath::root()], true, cx));
        settle(cx);
        assert!(
            canvas.read_with(cx, |canvas, _| canvas.follow.is_none()),
            "stays ended"
        );
    }

    /// Esc ends a follow under way, where it got to.
    #[gpui::test]
    async fn escape_ends_a_follow(cx: &mut gpui::TestAppContext) {
        let (canvas, cx) = waiting_follow(41, cx);
        cx.dispatch_action(ClearSelection);
        assert!(canvas.read_with(cx, |canvas, _| canvas.follow.is_none()));
    }

    /// Another chip opened by the person (here the manager reached so far, closed with ⌫)
    /// ends a follow under way.
    #[gpui::test]
    async fn opening_or_closing_by_hand_ends_a_follow(cx: &mut gpui::TestAppContext) {
        let (canvas, cx) = waiting_follow(41, cx);
        let exploration = canvas.read_with(cx, |canvas, _| canvas.exploration.clone());
        let other = exploration.read_with(cx, |exploration, _| {
            let state = exploration.state();
            state
                .expanded
                .iter()
                .find(|path| !path.is_root() && path.ends_at_node())
                .cloned()
                .expect("a node the follow opened")
        });
        exploration.update(cx, |e, cx| e.collapse(&other, cx));
        settle(cx);
        assert!(canvas.read_with(cx, |canvas, _| canvas.follow.is_none()));
    }

    /// Scrolling (a zoom) during a follow leaves the view where the person put it: the follow
    /// goes on walking and stops centring the view on each node it reaches.
    #[gpui::test]
    async fn a_view_moved_by_hand_is_left_alone_by_a_follow(cx: &mut gpui::TestAppContext) {
        let (canvas, cx) = waiting_follow(41, cx);
        canvas.update_in(cx, |canvas, window, cx| {
            let event = ScrollEvent {
                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(40.))),
                ..Default::default()
            };
            canvas.scroll(&event, window, cx);
            assert!(
                canvas
                    .follow
                    .as_ref()
                    .is_some_and(|follow| !follow.recentre)
            );
            assert!(canvas.center_on.is_none());
        });
    }

    /// A follow reads no further than the canvas draws: with the node cap at 12, it ends at the
    /// last person drawn, and opens nobody the scene leaves out. Before, it checked its hops
    /// against the walk, which is read uncapped, and went on through all 41 people.
    #[gpui::test]
    async fn a_follow_ends_at_the_last_node_the_cap_draws(cx: &mut gpui::TestAppContext) {
        let session = chain_session(41, cx);
        cx.update(|cx| {
            let mut settings = StudioSettings::default();
            settings.studio.canvas_max_nodes = 12;
            cx.set_global(settings);
        });
        let (canvas, cx) = cx.add_window_view(|_, cx| {
            GraphCanvas::new(session, NodeRef::new("Person", "p1"), None, cx)
        });
        settle(cx);
        canvas.update_in(cx, |canvas, _, cx| {
            let hub = canvas
                .scene
                .nodes
                .iter()
                .position(|node| matches!(node.kind, SceneKind::Hub { .. }))
                .expect("p1's manager pill");
            canvas.start_follow(hub, cx);
        });
        for _ in 0..60 {
            settle(cx);
            if canvas.read_with(cx, |canvas, _| canvas.follow.is_none()) {
                break;
            }
        }
        canvas.update_in(cx, |canvas, _, cx| canvas.lay_out_owed(cx));
        settle(cx);
        canvas.read_with(cx, |canvas, cx| {
            assert!(canvas.follow.is_none(), "the follow ended");
            let drawn: HashSet<NodeRef> = canvas
                .scene
                .nodes
                .iter()
                .filter_map(|node| match &node.kind {
                    SceneKind::Node { node, .. } => Some(node.clone()),
                    _ => None,
                })
                .collect();
            assert!(canvas.scene.nodes.len() <= 12, "under the cap");
            let opened: Vec<NodeRef> = canvas
                .exploration
                .read(cx)
                .state()
                .expanded
                .iter()
                .filter(|path| path.ends_at_node() && !path.is_root())
                .filter_map(|path| path.nodes().last().cloned())
                .collect();
            assert!(!opened.is_empty(), "it walked");
            for node in &opened {
                assert!(drawn.contains(node), "{node:?} was opened, not drawn");
            }
        });
    }

    /// A dragged node takes its note with it ("No relationships", Retry), as it takes its
    /// pills and "+K more": the note is laid out as its child, so one left behind would jump
    /// back at the next layout. Found by Cursor Bugbot on #110.
    #[gpui::test]
    async fn a_dragged_node_takes_its_note(cx: &mut gpui::TestAppContext) {
        let (canvas, _, ada) = canvas_of_ada(cx);
        canvas.update(cx, |canvas, cx| {
            let mut scene = scene_of(&["Ada"]);
            scene.nodes.push(crate::model::SceneNode {
                id: SceneId::Note(ada.clone()),
                kind: SceneKind::Note {
                    node: ada.clone(),
                    note: crate::model::Note::Empty,
                },
                label: "No relationships".into(),
                color_key: "Person".into(),
                parent: Some(0),
                path: None,
            });
            let texts = vec![texts_of(&["Ada"]).remove(0), texts_of(&["x"]).remove(0)];
            canvas.apply_layout(
                scene,
                texts,
                vec![10.; 2],
                vec![Vec2::default(), Vec2::new(60., 0.)],
                cx,
            );
            let followers: Vec<usize> = canvas
                .followers(&[0], motion::now(cx))
                .into_iter()
                .map(|(index, _)| index)
                .collect();
            assert_eq!(followers, [1], "the note goes with its node");
        });
    }

    /// The caption says what a click does where it is drawn: a result's node is selected by
    /// a click and opened by a double click.
    #[test]
    fn the_caption_says_what_a_click_does() {
        assert!(caption(Mode::Explore).starts_with("click to expand · double-click to open"));
        assert!(caption(Mode::Schema).starts_with("click to expand"));
    }
}
