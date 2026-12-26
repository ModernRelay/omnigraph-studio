//! The canvas's lenses on a walk (spec 058): isolate a neighbourhood, find the connection
//! between two nodes, filter relationships, compare with an earlier commit. Each is read off
//! the scene as laid out ([`lens`]), so none moves a chip and each undoes exactly: turning it
//! off shows the canvas as it was. The state is [`lens::Lenses`], by chip id; what it comes to
//! on the scene drawn is [`lens::Resolved`], made again whenever either changes.

use super::*;
use crate::lens;
use studio_actions::canvas::{
    CompareWithCommit, ConnectNodes, FindConnection, IsolateNeighbourhood, ShowAllRelationships,
    StopComparing, ToggleRelationship,
};

/// Diff pages read for a comparison, and the changes in each: a comparison reads at most
/// `COMPARE_PAGES × COMPARE_PAGE` changes and then says it is partial (constitution IX).
const COMPARE_PAGES: usize = 8;
const COMPARE_PAGE: u32 = 2_048;
/// The zoom a press on a bubble draws to: past where leaves gather into bubbles, and still a
/// view of the whole relationship.
const ZOOM_OUT_OF_BUBBLES: f32 = 0.5;
/// The least zoom at which chips show their names.
const READABLE_ZOOM: f32 = 0.7;
/// The recent commits the Compare menu offers.
const COMPARE_MENU: u32 = 12;

/// A comparison with an earlier commit: the relationships that differ between `from` and the
/// commit the canvas is held at, as the server's diff of the two says. Immutable commits on both
/// sides, so the answer cannot mix two snapshots: when the canvas moves to another commit
/// (Refresh) it is read again between `from` and that one.
pub(crate) struct Compare {
    pub from: String,
    pub to: String,
    pub changes: lens::Changes,
    pub state: CompareState,
    _task: Task<()>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompareState {
    Reading,
    Done,
    Failed(String),
}

impl GraphCanvas {
    /// Reads the lenses off the scene drawn, and drops one whose chip is no longer drawn.
    pub(super) fn resolve_lenses(&mut self, cx: &mut Context<Self>) {
        let resolved = lens::resolve(&self.scene, &self.lenses, &self.marks);
        if resolved.lost.isolation {
            self.lenses.isolated = None;
        }
        if resolved.lost.connection {
            self.lenses.connection = None;
        }
        self.looked = Arc::new(if resolved.lost.isolation || resolved.lost.connection {
            lens::resolve(&self.scene, &self.lenses, &self.marks)
        } else {
            resolved
        });
        // The steps are a connection's: they close with it, and a later one starts closed.
        if !matches!(self.looked.search, Some(lens::Search::Found(_))) {
            self.steps_open = false;
        }
        cx.notify();
    }

    /// Whether chip `index` is drawn: every chip is, unless a lens leaves it out.
    pub(super) fn is_shown(&self, index: usize) -> bool {
        self.looked.is_shown(index)
    }

    /// The scene's chip ids of the nodes a connection could join: the marked nodes, then the
    /// selected one, drawn.
    fn ends_to_connect(&self) -> Vec<SceneId> {
        let mut ends: Vec<SceneId> = self
            .marked
            .iter()
            .filter(|id| matches!(id, SceneId::Node(_)))
            .filter(|id| self.index_of(id).is_some_and(|index| self.is_shown(index)))
            .cloned()
            .collect();
        ends.sort_by_key(|id| self.index_of(id));
        if ends.len() < 2
            && let Some(selected) = self.selected.clone()
            && matches!(selected, SceneId::Node(_))
            && !ends.contains(&selected)
        {
            ends.insert(0, selected);
        }
        ends
    }

    /// Moves the view to frame the chips a lens left shown (or the whole scene, none left out),
    /// remembering where it was so turning the lens off puts it back.
    fn frame_shown(&mut self, cx: &mut Context<Self>) {
        let Some(viewport) = self.bounds.get() else {
            return;
        };
        let widths = self.half_widths.clone();
        let shown: Vec<Vec2> = self
            .positions
            .iter()
            .enumerate()
            .filter(|(index, _)| self.is_shown(*index))
            .map(|(_, at)| *at)
            .collect();
        let Some((min, max)) =
            layout::extent(&shown, |_| widths.iter().copied().fold(60., f32::max))
        else {
            return;
        };
        let from = self.camera_now(motion::now(cx));
        let width = f32::from(viewport.size.width).max(1.);
        let height = f32::from(viewport.size.height).max(1.);
        let zoom = ((width - 160.) / (max.x - min.x).max(1.))
            .min((height - 220.) / (max.y - min.y).max(1.))
            .clamp(self.min_zoom(), 1.1);
        self.center = Vec2::new((min.x + max.x) / 2., (min.y + max.y) / 2.);
        self.zoom = zoom;
        // Chips stay where they were, so what a neighbourhood keeps can be far apart: past the
        // zoom where names read, the view centres on the chip isolated instead of framing
        // all of them.
        if zoom < READABLE_ZOOM
            && let Some(at) = self
                .selected_index()
                .and_then(|i| self.positions.get(i))
                .copied()
        {
            self.center = at;
            self.zoom = READABLE_ZOOM;
        }
        self.camera_touched = true;
        self.fit_pending = false;
        self.glide_from(from, cx);
    }

    /// Draws nearer to the chips of one bubble: centred on them, at the zoom where chips show
    /// as marks again.
    pub(super) fn zoom_into(&mut self, group: &[usize], cx: &mut Context<Self>) {
        let at: Vec<Vec2> = group
            .iter()
            .filter_map(|index| self.positions.get(*index).copied())
            .collect();
        if at.is_empty() {
            return;
        }
        let count = at.len() as f32;
        let from = self.camera_now(motion::now(cx));
        self.center = Vec2::new(
            at.iter().map(|p| p.x).sum::<f32>() / count,
            at.iter().map(|p| p.y).sum::<f32>() / count,
        );
        self.zoom = ZOOM_OUT_OF_BUBBLES;
        self.camera_touched = true;
        self.fit_pending = false;
        self.glide_from(from, cx);
    }

    /// Puts the view back where it was before a lens moved it, when nothing has moved it since.
    pub(super) fn restore_view(&mut self, cx: &mut Context<Self>) {
        if let Some(before) = self.view_before_lens.take() {
            let from = self.camera_now(motion::now(cx));
            self.center = before.center;
            self.zoom = before.zoom;
            self.glide_from(from, cx);
        }
    }

    /// Notes where the view was, once, as a lens is turned on.
    fn remember_view(&mut self, cx: &App) {
        if self.view_before_lens.is_none() {
            self.view_before_lens = Some(self.camera_now(motion::now(cx)));
        }
    }

    fn lens_changed(&mut self, frame: bool, cx: &mut Context<Self>) {
        self.lens_note = None;
        self.resolve_lenses(cx);
        if frame {
            self.frame_shown(cx);
        }
    }

    pub(super) fn isolate_neighbourhood(
        &mut self,
        _: &IsolateNeighbourhood,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.lenses.isolated.take().is_some() {
            self.lens_changed(false, cx);
            // The view goes back unless a connection or a filter still holds it.
            if self.lenses.connection.is_none() && self.lenses.hidden_relationships.is_empty() {
                self.restore_view(cx);
            }
            return;
        }
        let Some(id) = self.selected.clone() else {
            self.lens_note = Some("Select a node first, then isolate its neighbourhood.".into());
            cx.notify();
            return;
        };
        if self.index_of(&id).is_none() {
            return;
        }
        self.remember_view(cx);
        self.lenses.isolated = Some(id);
        self.lens_changed(true, cx);
    }

    pub(super) fn find_connection(
        &mut self,
        _: &FindConnection,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.lenses.connection.take().is_some() {
            self.lens_changed(false, cx);
            return;
        }
        let ends = self.ends_to_connect();
        let [a, b, ..] = ends.as_slice() else {
            self.lens_note = Some(
                "Mark two nodes (⇧-click the second), then find the connection between them."
                    .into(),
            );
            cx.notify();
            return;
        };
        self.connect(a.clone(), b.clone(), cx);
    }

    pub(super) fn connect_nodes(
        &mut self,
        action: &ConnectNodes,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let named = |node: &Option<studio_actions::NodeId>| {
            node.as_ref()
                .map(|n| SceneId::Node(NodeRef::new(n.type_name.clone(), n.id.clone())))
        };
        let (a, b) = match (named(&action.from), named(&action.to)) {
            (Some(a), Some(b)) => (a, b),
            _ => {
                let ends = self.ends_to_connect();
                let [a, b, ..] = ends.as_slice() else {
                    return;
                };
                (a.clone(), b.clone())
            }
        };
        self.connect(a, b, cx);
    }

    fn connect(&mut self, a: SceneId, b: SceneId, cx: &mut Context<Self>) {
        self.lenses.connection = Some((a, b));
        self.lens_changed(false, cx);
        // The path is framed when there is one: its chips, not the whole walk.
        let path: Vec<usize> = self.looked.on_path.iter().copied().collect();
        if path.len() > 1 {
            self.remember_view(cx);
            self.frame_chips(&path, cx);
        }
    }

    /// Moves the view to frame `indices`, as [`Self::frame_shown`] does the shown chips.
    fn frame_chips(&mut self, indices: &[usize], cx: &mut Context<Self>) {
        let Some(viewport) = self.bounds.get() else {
            return;
        };
        let widths = self.half_widths.clone();
        let at: Vec<Vec2> = indices
            .iter()
            .filter_map(|index| self.positions.get(*index).copied())
            .collect();
        let Some((min, max)) = layout::extent(&at, |_| widths.iter().copied().fold(60., f32::max))
        else {
            return;
        };
        let from = self.camera_now(motion::now(cx));
        let width = f32::from(viewport.size.width).max(1.);
        let height = f32::from(viewport.size.height).max(1.);
        self.zoom = ((width - 200.) / (max.x - min.x).max(1.))
            .min((height - 260.) / (max.y - min.y).max(1.))
            .clamp(self.min_zoom(), 1.1);
        self.center = Vec2::new((min.x + max.x) / 2., (min.y + max.y) / 2.);
        self.camera_touched = true;
        self.fit_pending = false;
        self.glide_from(from, cx);
    }

    pub(super) fn toggle_relationship(
        &mut self,
        action: &ToggleRelationship,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = action.relationship.clone();
        if key.is_empty() {
            return;
        }
        if !self.lenses.hidden_relationships.remove(&key) {
            self.lenses.hidden_relationships.insert(key);
        }
        // No chip moves: what is hidden keeps its place, and so does what stays.
        self.lens_changed(false, cx);
    }

    pub(super) fn show_all_relationships(
        &mut self,
        _: &ShowAllRelationships,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.lenses.hidden_relationships.clear();
        self.lens_changed(false, cx);
    }

    /// Reads what differs between commit `from` and the one the canvas is held at, a page at a
    /// time, drawing what each page tells as it lands.
    pub(super) fn compare_with_commit(
        &mut self,
        action: &CompareWithCommit,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_compare(action.commit.clone(), cx);
    }

    fn start_compare(&mut self, from: String, cx: &mut Context<Self>) {
        if !self.draws_exploration() || from.is_empty() {
            return;
        }
        let Some(to) = self.exploration.read(cx).pin().map(str::to_owned) else {
            self.lens_note = Some("The canvas has not read its commit yet.".into());
            cx.notify();
            return;
        };
        if from == to {
            self.lens_note = Some("That is the commit this canvas shows.".into());
            cx.notify();
            return;
        }
        let session = self.session.clone();
        let task = {
            let (from, to) = (from.clone(), to.clone());
            cx.spawn(async move |this, cx| {
                let mut changes = lens::Changes::default();
                let mut token: Option<String> = None;
                for page in 0..COMPARE_PAGES {
                    let read = session.update(cx, |session, cx| {
                        session.diff(&from, &to, token.clone(), COMPARE_PAGE, cx)
                    });
                    match read.await {
                        Ok(output) => {
                            changes.read_page(&output.changes);
                            token = output.next_page_token.clone();
                            changes.partial = token.is_some() && page + 1 == COMPARE_PAGES;
                        }
                        Err(error) => {
                            this.update(cx, |this, cx| {
                                if let Some(compare) = this.compare.as_mut() {
                                    compare.state = CompareState::Failed(error.to_string());
                                }
                                cx.notify();
                            })
                            .ok();
                            return;
                        }
                    }
                    let done = token.is_none() || page + 1 == COMPARE_PAGES;
                    let seen = changes.clone();
                    let kept = this.update(cx, |this, cx| {
                        let Some(compare) = this.compare.as_mut() else {
                            return false;
                        };
                        if compare.from != from || compare.to != to {
                            return false;
                        }
                        compare.changes = seen;
                        if done {
                            compare.state = CompareState::Done;
                        }
                        this.owe_layout(cx);
                        true
                    });
                    if !kept.unwrap_or(false) || done {
                        return;
                    }
                }
            })
        };
        self.compare = Some(Compare {
            from,
            to,
            changes: lens::Changes::default(),
            state: CompareState::Reading,
            _task: task,
        });
        self.lens_note = None;
        cx.notify();
    }

    /// The canvas moved to another commit (Refresh): a comparison is read again between the
    /// commit it was asked against and the new one, never kept across two snapshots.
    pub(super) fn sync_compare(&mut self, cx: &mut Context<Self>) {
        let Some(compare) = &self.compare else {
            return;
        };
        let to = self.exploration.read(cx).pin().map(str::to_owned);
        if to.as_deref().is_some_and(|to| to != compare.to) {
            let from = compare.from.clone();
            self.start_compare(from, cx);
        }
    }

    pub(super) fn stop_comparing(
        &mut self,
        _: &StopComparing,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.compare.take().is_some() {
            self.marks = lens::Marks::default();
            // The ghosts leave with it: laid out again, the chips that stay keep their places.
            self.rebuild(cx);
        }
    }

    /// The scene with a comparison's ghosts drawn into it, and what it marks.
    pub(super) fn compared(&self, scene: Scene, cx: &App) -> (Scene, lens::Marks) {
        let (Some(compare), Some(schema)) =
            (self.compare.as_ref(), self.session.read(cx).schema_model())
        else {
            return (scene, lens::Marks::default());
        };
        if compare.changes.read == 0 {
            return (scene, lens::Marks::default());
        }
        let exploration = self.exploration.read(cx);
        let session = self.session.read(cx);
        let label = |node: &NodeRef| {
            exploration
                .state()
                .label(node)
                .map(str::to_owned)
                .or_else(|| session.known_label(&node.type_name, &node.id))
        };
        let compared = lens::compare(scene, &compare.changes, &schema, &label);
        let marks = compared.marks();
        (compared.scene, marks)
    }

    /// The Relationships menu: each relationship the canvas draws, checked while it is.
    pub(super) fn open_relationships_menu(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let drawn = lens::relationships_in(&self.scene);
        let mut keys: std::collections::BTreeMap<String, usize> = drawn.into_iter().collect();
        for key in &self.lenses.hidden_relationships {
            keys.entry(key.clone()).or_insert(0);
        }
        let hidden = self.lenses.hidden_relationships.clone();
        let this = cx.weak_entity();
        let menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
            menu = menu.header("Relationships");
            if keys.is_empty() {
                return menu.entry("None drawn yet", None, |_, _| {}).item({
                    let mut entry =
                        studio_ui::ds::menu::ContextMenuEntry::new("Expand a node first");
                    entry = entry.disabled(true);
                    entry
                });
            }
            for (key, hubs) in &keys {
                let shown = !hidden.contains(key);
                let label = format!("{} · {hubs}", relationship_label(key));
                let toggle = ToggleRelationship {
                    relationship: key.clone(),
                };
                let (this, toggle_again) = (this.clone(), toggle.clone());
                menu = menu.toggleable_entry(
                    label,
                    shown,
                    ui::IconPosition::Start,
                    None,
                    move |window, cx| {
                        this.update(cx, |canvas, cx| {
                            canvas.toggle_relationship(&toggle_again, window, cx)
                        })
                        .ok();
                    },
                );
            }
            menu.separator()
                .action("Show all relationships", Box::new(ShowAllRelationships))
        });
        self.show_menu(menu, at, window, cx);
    }

    /// The Compare menu: the branch's recent commits before the one the canvas shows.
    pub(super) fn open_compare_menu(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(to) = self.exploration.read(cx).pin().map(str::to_owned) else {
            self.lens_note = Some("The canvas has not read its commit yet.".into());
            cx.notify();
            return;
        };
        let session = self.session.clone();
        let branch = session.read(cx).branch.clone();
        let read = session.update(cx, |session, cx| {
            session.commit_page(&branch, COMPARE_MENU + 1, None, cx)
        });
        cx.spawn_in(window, async move |this, cx| {
            let page = read.await;
            this.update_in(cx, |this, window, cx| {
                let commits = match page {
                    Ok(page) => page.commits,
                    Err(error) => {
                        this.lens_note = Some(format!("Couldn't list commits: {error}"));
                        cx.notify();
                        return;
                    }
                };
                let now = studio_ui::now_micros();
                let weak = cx.weak_entity();
                let menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
                    menu = menu.header("Compare with an earlier commit");
                    let mut any = false;
                    for commit in commits.iter().filter(|c| c.graph_commit_id != to) {
                        any = true;
                        let short = studio_ui::short_commit_id(&commit.graph_commit_id);
                        let when = studio_ui::relative_time(commit.created_at, now);
                        let action = CompareWithCommit {
                            commit: commit.graph_commit_id.clone(),
                        };
                        let weak = weak.clone();
                        menu = menu.entry(format!("{short} · {when}"), None, move |window, cx| {
                            weak.update(cx, |canvas, cx| {
                                canvas.compare_with_commit(&action, window, cx)
                            })
                            .ok();
                        });
                    }
                    if !any {
                        menu = menu.item({
                            studio_ui::ds::menu::ContextMenuEntry::new("No earlier commits")
                                .disabled(true)
                        });
                    }
                    menu
                });
                this.show_menu(menu, at, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Shows `menu` at `at` as the canvas's context menu.
    pub(super) fn show_menu(
        &mut self,
        menu: Entity<ContextMenu>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        self.context_menu = Some((menu, at, subscription));
        cx.notify();
    }

    /// The Relationships and Compare buttons, on a walk of data: labelled when the toolbar has
    /// room, else icons with the same tooltips. Nothing on any other canvas.
    pub(super) fn render_lens_actions(
        &self,
        tier: Tier,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if self.mode() != Mode::Explore {
            return Vec::new();
        }
        let hidden = self.lenses.hidden_relationships.len();
        let comparing = self.compare.is_some();
        let relationships_tip = |_: &mut Window, cx: &mut App| {
            studio_ui::ds::tooltip_view(
                "Choose which relationships the canvas draws; nothing moves",
                cx,
            )
        };
        let compare_tip = |_: &mut Window, cx: &mut App| {
            studio_ui::ds::tooltip_view("Compare relationships with an earlier commit", cx)
        };
        let relationships_click = cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
            let at = event.position();
            this.open_relationships_menu(at, window, cx)
        });
        let compare_click = cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
            let at = event.position();
            this.open_compare_menu(at, window, cx)
        });
        if tier == Tier::Wide {
            vec![
                studio_ui::ds::bar_button(
                    "canvas-relationships",
                    if hidden == 0 {
                        "Relationships".to_owned()
                    } else {
                        format!("Relationships · {hidden} hidden")
                    },
                )
                .tip_fn(relationships_tip)
                .on_click(relationships_click)
                .into_any_element(),
                studio_ui::ds::bar_button(
                    "canvas-compare-menu",
                    if comparing { "Compare…" } else { "Compare" },
                )
                .tip_fn(compare_tip)
                .on_click(compare_click)
                .into_any_element(),
            ]
        } else {
            vec![
                studio_ui::ds::icon_button("canvas-relationships", IconName::Filter)
                    .toggle_state(hidden > 0)
                    .tip_fn(relationships_tip)
                    .on_click(relationships_click)
                    .into_any_element(),
                studio_ui::ds::icon_button("canvas-compare-menu", IconName::GitCommit)
                    .toggle_state(comparing)
                    .tip_fn(compare_tip)
                    .on_click(compare_click)
                    .into_any_element(),
            ]
        }
    }
}

/// `out:WorksAt` as the canvas writes it: `→ WorksAt`.
fn relationship_label(key: &str) -> String {
    match key.split_once(':') {
        Some(("out", name)) => format!("→ {name}"),
        Some(("in", name)) => format!("← {name}"),
        _ => key.to_owned(),
    }
}
