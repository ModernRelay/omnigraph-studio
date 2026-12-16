//! The panel's motion, on Studio's (`studio_ui::motion`): folds that open and close glide over
//! [`GLIDE`] (220 ms, ease-out), rows and cards arrive over [`ENTER`] (150 ms), and the two
//! loops that say work is under way keep their own pace: the shimmer over a live label, and
//! the design system's working mark (`studio_ui::ds::working_mark`).
//!
//! Time is GPUI's clock (`studio_ui::motion::now`), which tests and offscreen recordings move,
//! and nothing moves where the system asks for reduced motion.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ElementId, GlobalElementId, Hsla, InspectorElementId,
    IntoElement, LayoutId, Pixels, SharedString, Style, TextAlign, TextRun, Window, canvas,
    prelude::*, px, size,
};
use studio_theme::agent::{Ink, ink};
use studio_ui::motion::Glide;
pub use studio_ui::motion::{ENTER, GLIDE, GLIDE_EASE};

/// A trace row's line: a row icon and the gap around it, as a phase's tile needs.
pub const LINE: f32 = studio_ui::ds::size::ROW_ICON + studio_ui::ds::space::XS;

/// How long the panel's loops and ticks take.
pub mod time {
    use std::time::Duration;

    /// One sweep of the shimmer across a live label.
    pub const SHIMMER: Duration = Duration::from_millis(1600);
    /// How often live labels are drawn while the agent works: every other 33 ms tick.
    pub const PULSE: Duration = Duration::from_millis(66);
    /// How often the transcript takes streamed text: about 30 times a second.
    pub const STREAM_TICK: Duration = Duration::from_millis(33);
}

/// Something that opens and closes: 0 closed, 1 open, gliding between.
#[derive(Clone, Debug)]
pub struct Folding(Glide<f32>);

impl Folding {
    /// At rest at `value`.
    pub fn at(value: f32, now: Instant) -> Self {
        Self(Glide::new(value, value, now))
    }

    pub fn target(&self) -> f32 {
        *self.0.target()
    }

    pub fn is_open(&self) -> bool {
        self.target() > 0.5
    }

    pub fn value(&self, now: Instant) -> f32 {
        self.0.value(now).clamp(0., 1.)
    }

    pub fn running(&self, now: Instant) -> bool {
        self.0.is_running(now)
    }

    /// How open it is drawn: as it glides, or, where motion is reduced (`animate` false), at
    /// where it is going. A fold the conversation starts by itself (a turn folding its work as
    /// it ends) is set gliding whatever the setting, and with motion reduced no frame follows
    /// it, so it is drawn at its end at once rather than where its first frame found it
    /// (fourth review of #235, finding 10).
    pub fn shown(&self, now: Instant, animate: bool) -> f32 {
        if animate {
            self.value(now)
        } else {
            self.target().clamp(0., 1.)
        }
    }

    /// Opens (1) or closes (0) it from wherever it is; at once without `animate`.
    pub fn set(&mut self, to: f32, now: Instant, animate: bool) {
        if (self.target() - to).abs() < f32::EPSILON {
            return;
        }
        if animate {
            self.0.retarget(to, now);
        } else {
            *self = Self::at(to, now);
        }
    }
}

/// The share of a duration that has passed since `since`, 0 to 1.
pub fn progress(since: Instant, duration: Duration, now: Instant) -> f32 {
    if duration.is_zero() {
        return 1.;
    }
    (now.saturating_duration_since(since).as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.)
}

/// How far something that arrived at `since` has come in, eased: a row, a card.
pub fn arrival(since: Instant, now: Instant) -> f32 {
    GLIDE_EASE.apply(progress(since, ENTER, now))
}

/// An element laid out at its natural height for its width, then drawn `progress` of that
/// height tall: what opens grows to its own size, and what closes shrinks from it, with no
/// guess at how tall it is. Clip it (`overflow_hidden`) where it is placed.
///
/// Ported from hardbeat920/monocode `crates/monocode-gpui/src/reveal.rs` `Disclosure` @ 09d0443
/// (MIT).
pub struct Disclosure {
    child: AnyElement,
    width: Pixels,
    progress: f32,
}

impl Disclosure {
    pub fn new(child: impl IntoElement, width: Pixels, progress: f32) -> Self {
        Self {
            child: child.into_any_element(),
            width,
            progress,
        }
    }
}

impl gpui::Element for Disclosure {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let natural = self.child.layout_as_root(
            size(
                AvailableSpace::Definite(self.width),
                AvailableSpace::MinContent,
            ),
            window,
            cx,
        );
        let mut style = Style::default();
        style.size.width = self.width.into();
        style.size.height = (natural.height * self.progress).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint_at(bounds.origin, window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

/// The ink of a letter as the shimmer passes, `elapsed` seconds into the turn: a band of full
/// ink, a triangle 2/7 of the line wide on each side, sweeps from a quarter line before the
/// start to a quarter past the end every 1.6 s, over letters at 40 % ink. Each letter is
/// sampled a quarter of the type size into its glyph.
///
/// Ported from hardbeat920/monocode `crates/monocode-gpui/src/activity.rs` `shimmer` @ 09d0443
/// (MIT).
pub fn sweep_alpha(glyph_x: f32, font_size: f32, line_width: f32, elapsed: f32) -> f32 {
    let width = line_width.max(1.);
    let center = -0.25 + (elapsed / time::SHIMMER.as_secs_f32()).fract() * 1.5;
    let x = (glyph_x + font_size * 0.25) / width;
    let sweep = (1. - (x - center).abs() / (2. / 7.)).max(0.);
    Ink::Faint.share() + (1. - Ink::Faint.share()) * sweep
}

/// A live label with the shimmer passing over it, as one line clipped to its box. Each glyph
/// keeps the place plain text gives it: the line is shaped once to find its glyphs, then each
/// letter takes its own ink, which colours glyphs and never reshapes them.
///
/// Ported from hardbeat920/monocode `crates/monocode-gpui/src/activity.rs` `shimmer` @ 09d0443
/// (MIT), drawn with stock GPUI's text runs in place of its fork-only glyph painting.
pub fn shimmer(text: SharedString, elapsed: f32, cx: &App) -> AnyElement {
    let base = ink(Ink::Strong, cx);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, cx| {
            let font_size = window.text_style().font_size.to_pixels(window.rem_size());
            let font = window.text_style().font();
            let run = |len: usize, color: Hsla| TextRun {
                len,
                font: font.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let plain = window.text_system().shape_line(
                text.clone(),
                font_size,
                &[run(text.len(), base)],
                None,
            );
            let width = f32::from(plain.width);
            let mut inks = vec![base; text.len()];
            for shaped in &plain.runs {
                for glyph in &shaped.glyphs {
                    let mut letter = base;
                    letter.a = sweep_alpha(
                        f32::from(glyph.position.x),
                        f32::from(font_size),
                        width,
                        elapsed,
                    );
                    if let Some(slot) = inks.get_mut(glyph.index) {
                        *slot = letter;
                    }
                }
            }
            let mut runs: Vec<TextRun> = Vec::new();
            for (at, letter) in text.char_indices() {
                let color = inks[at];
                match runs.last_mut() {
                    Some(last) if last.color == color => last.len += letter.len_utf8(),
                    _ => runs.push(run(letter.len_utf8(), color)),
                }
            }
            let line = window
                .text_system()
                .shape_line(text.clone(), font_size, &runs, None);
            let line_height = bounds.size.height;
            window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                line.paint(
                    bounds.origin,
                    line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .ok();
            });
        },
    )
    .w_full()
    .h(px(LINE))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fold_glides_and_settles_at_its_target() {
        let start = Instant::now();
        let mut fold = Folding::at(0., start);
        fold.set(1., start, true);
        assert!(fold.is_open());
        assert!(fold.running(start + Duration::from_millis(100)));
        let halfway = fold.value(start + Duration::from_millis(100));
        assert!(halfway > 0. && halfway < 1.);
        assert_eq!(fold.value(start + GLIDE), 1.);
        fold.set(0., start, false);
        assert_eq!(fold.value(start), 0.);
    }

    #[test]
    fn the_shimmer_crest_crosses_the_line_once_a_period() {
        let (width, size) = (200., 14.);
        let at = |x: f32, elapsed: f32| sweep_alpha(x - size * 0.25, size, width, elapsed);
        let crest = (-0.25 + 0.25 * 1.5) * width;
        assert!((at(crest, 0.4) - 1.).abs() < 1e-3);
        assert!(
            (at(width, 0.4) - Ink::Faint.share()).abs() < 1e-3,
            "far letters rest"
        );
        assert!(
            (at(crest, 2.0) - 1.).abs() < 1e-3,
            "a period later, the same place"
        );
    }
}
