//! A timeline of work: a tile that marks who worked or what kind of work a step was, and the
//! rail its steps hang from, a hairline down the tile's middle with a curve into each step
//! (spec 056). An agent's trace is drawn with it; any record of steps under a heading can be.
//!
//! The tile is lit as an app icon is: a hairline of lift under it, its face a gradient from the
//! colours `studio_theme::agent::Tile` names, a sheen over its top and a rim. Its mark can trade
//! places with a chevron ([`tile_morph`]), so a heading that folds shows how it folds.
//!
//! Ported from hardbeat920/monocode @ 09d0443 (MIT): the tile's face from
//! `crates/monocode-gpui/src/tab_tile.rs` `surface` and `ACTIVITY_TILE`, the rail from
//! `crates/monocode-gpui/src/activity.rs` `tile_rail` and `rail_from`, the mark's trade with the
//! chevron from `crates/monocode-gpui/src/phase_tile.rs`; sizes are Studio's tokens.

use gpui::{AnyElement, App, Div, IntoElement, Window, canvas, div, linear_color_stop};
use gpui::{linear_gradient, point, prelude::*, px};
use studio_theme::agent::{Tile, rail, tile as tile_face};

use super::{radii, size, space};

/// A tile's width and height: a little wider than tall, to sit on a 20 px line.
pub const TILE_WIDTH: f32 = size::ICON_TILE + space::XXS;
pub const TILE_HEIGHT: f32 = size::TAG;
/// The mark on a tile.
pub const TILE_MARK: f32 = size::DISCLOSURE;
/// Where the rail drops: down the tile's middle, half a pixel left of it so the hairline lands
/// on whole device pixels on a 2x screen.
pub const RAIL_X: f32 = TILE_WIDTH / 2. - size::HAIRLINE / 2.;
/// How far a step sits in from its heading: past the tile and the gap after it.
pub const RAIL_INDENT: f32 = TILE_WIDTH + space::MD;
/// The curve into a step: its side, and how far down the step it ends.
const BRANCH: f32 = space::MD + size::HAIRLINE;
const BRANCH_TOP: f32 = space::SM;
/// Where the last step's line stops: at its curve.
const LAST: f32 = BRANCH_TOP + size::HAIRLINE;

/// A tile's face, painted under its mark.
fn surface(tile: Tile, cx: &App) -> impl IntoElement {
    let face = tile_face(tile, cx);
    let radius = px(radii(cx).xs);
    canvas(
        |_, _, _| {},
        move |bounds, (), window: &mut Window, _| {
            let corners = gpui::Corners::all(radius);
            let mut lift = bounds;
            lift.origin.y += px(size::HAIRLINE);
            window.paint_quad(gpui::fill(lift, face.lift).corner_radii(corners));
            window.paint_quad(
                gpui::fill(
                    bounds,
                    linear_gradient(
                        180.,
                        linear_color_stop(face.top, 0.),
                        linear_color_stop(face.bottom, 1.),
                    ),
                )
                .corner_radii(corners),
            );
            window.paint_quad(
                gpui::fill(
                    bounds,
                    linear_gradient(
                        180.,
                        linear_color_stop(face.sheen, 0.),
                        linear_color_stop(face.sheen.opacity(0.), 1.),
                    ),
                )
                .corner_radii(corners),
            );
            window.paint_quad(
                gpui::fill(bounds, gpui::transparent_black())
                    .corner_radii(corners)
                    .border_widths(px(size::HAIRLINE))
                    .border_color(face.rim),
            );
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The ink of a mark on `tile`: white on a coloured face, the page's ink on a neutral one.
pub fn tile_ink(tile: Tile, cx: &App) -> gpui::Hsla {
    tile_face(tile, cx).ink
}

/// A tile with `mark` on it.
pub fn tile(tile: Tile, mark: impl IntoElement, cx: &App) -> Div {
    tile_morph(
        tile,
        mark.into_any_element(),
        div().into_any_element(),
        0.,
        cx,
    )
}

/// A tile whose mark slides out to the right as `incoming` (a chevron) slides in from the left,
/// `t` of the way: 0 the mark, 1 what came in.
pub fn tile_morph(tile: Tile, mark: AnyElement, incoming: AnyElement, t: f32, cx: &App) -> Div {
    let slot = |mark: AnyElement, x: f32| {
        div()
            .absolute()
            .top_0()
            .left(px(x))
            .w(px(TILE_WIDTH))
            .h(px(TILE_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .child(mark)
    };
    div()
        .w(px(TILE_WIDTH))
        .h(px(TILE_HEIGHT))
        .flex_none()
        .relative()
        .child(surface(tile, cx))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .overflow_hidden()
                .when(t < 1., |lane| lane.child(slot(mark, t * TILE_WIDTH)))
                .when(t > 0., |lane| {
                    lane.child(slot(incoming, (t - 1.) * TILE_WIDTH))
                }),
        )
}

/// The rail beside a step: the hairline down the heading tile's middle, the curve into the step
/// (painted, so it meets the line exactly at any scale), and for the last step the line stopping
/// at its curve. Place it in a step [`step`] makes, or any `relative` row indented by
/// [`RAIL_INDENT`].
pub fn rail_beside(last: bool, branch: bool, cx: &App) -> impl IntoElement {
    let color = rail(cx);
    div()
        .absolute()
        .top_0()
        .left(px(RAIL_X))
        .w(px(BRANCH))
        .h_full()
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w(px(size::HAIRLINE))
                .map(|line| {
                    if last {
                        line.h(px(LAST))
                    } else {
                        line.h_full()
                    }
                })
                .bg(color),
        )
        .when(branch, |rail| {
            rail.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window: &mut Window, _| {
                        let half = size::HAIRLINE / 2.;
                        let o = bounds.origin;
                        // A quarter of a circle drawn as its cubic: from the line down and
                        // round into the step.
                        let mut path = gpui::PathBuilder::stroke(px(size::HAIRLINE));
                        path.move_to(o + point(px(half), px(0.)));
                        path.cubic_bezier_to(
                            o + point(px(BRANCH - half), px(BRANCH - size::HAIRLINE)),
                            o + point(px(half), px((BRANCH - size::HAIRLINE) * 0.552)),
                            o + point(
                                px(BRANCH - half - (BRANCH - size::HAIRLINE) * 0.552),
                                px(BRANCH - size::HAIRLINE),
                            ),
                        );
                        if let Ok(path) = path.build() {
                            window.paint_path(path, color);
                        }
                    },
                )
                .absolute()
                .left_0()
                .top(px(BRANCH_TOP))
                .size(px(BRANCH)),
            )
        })
}

/// A step under a heading: `content` indented past the heading's tile, with its rail.
pub fn step(last: bool, branch: bool, content: impl IntoElement, cx: &App) -> Div {
    div()
        .relative()
        .w_full()
        .pl(px(RAIL_INDENT))
        .child(rail_beside(last, branch, cx))
        .child(content)
}

/// The hairline from under a heading's tile down to its first step: put it in the heading's
/// `relative` row while the steps show.
pub fn rail_from_heading(cx: &App) -> impl IntoElement {
    div()
        .absolute()
        .left(px(RAIL_X))
        .top(px(space::XS + TILE_HEIGHT))
        .bottom_0()
        .w(px(size::HAIRLINE))
        .bg(rail(cx))
}
