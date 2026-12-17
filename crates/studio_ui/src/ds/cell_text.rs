//! One line of text, cut with "…" when it does not fit: what a grid cell, a tag or a count
//! beside them shows. A text element measures its text for the layout, and a truncated one
//! measures it on every pass of every frame (GPUI's `TextLayout::layout` keeps no size for
//! it), taking a line wrapper from the shared pool each time. This element is never measured:
//! it fills the room its parent gives it (a cell's box, fixed by its column), or asks for the
//! width of its line and gives way when there is less ([`CellText::hug`]). It shapes its line
//! once a frame (GPUI keeps shaped lines from the frame before) and cuts it only when it is
//! wider than its room. It works out its text style once a frame: GPUI makes a style from
//! every refinement on its stack each time it is asked (`Window::text_style`), and allocates as
//! it does, so the line is shaped as it is laid out and kept for the steps after.
//!
//! It looks as a small `Label` does: the UI font at the small size and weight, in the colour
//! given, or the buffer font.

use gpui::{
    App, Bounds, DefiniteLength, Element, ElementId, FontWeight, GlobalElementId, Hsla,
    InspectorElementId, LayoutId, Length, Pixels, ShapedLine, SharedString, Style, TextAlign,
    TextStyle, TextStyleRefinement, TruncateFrom, Window, px,
};

/// See the module documentation.
pub struct CellText {
    text: SharedString,
    align: TextAlign,
    hug: bool,
    /// How readily a hugging line gives way beside other items that shrink (flex shrink).
    yields: f32,
    pub(crate) style: TextStyleRefinement,
}

/// The most of a text one line shows: a column is at most `COLUMN_MAX_WIDTH` wide, so the rest
/// of a long value (a paragraph in a Text cell) is never copied, scanned or shaped.
pub(crate) const SHOWN_CHARS: usize = 512;

/// `text` on one line, from the start of its room, as a small label draws it. A control
/// character (a line break, a tab) shows as its picture, as a single-line label has it.
pub fn cell_text(text: impl Into<SharedString>, cx: &App) -> CellText {
    CellText {
        text: one_line(shown_part(text.into())),
        align: TextAlign::Left,
        hug: false,
        yields: 1.,
        style: TextStyleRefinement {
            color: Some(ui::Color::Default.color(cx)),
            font_size: Some(crate::ds::text::body_size(cx).into()),
            font_weight: Some(theme::theme_settings(cx).ui_font(cx).weight),
            ..TextStyleRefinement::default()
        },
    }
}

impl CellText {
    pub fn color(mut self, color: Hsla) -> Self {
        self.style.color = Some(color);
        self
    }

    /// At the metadata size, as a `meta` label beside it.
    pub fn meta(mut self, cx: &App) -> Self {
        self.style.font_size = Some(crate::ds::text::meta_size(cx).into());
        self
    }

    /// The buffer font, at its weight, as `Label::buffer_font` sets it.
    pub fn buffer_font(mut self, cx: &App) -> Self {
        let font = theme::theme_settings(cx).buffer_font(cx).clone();
        self.style.font_family = Some(font.family);
        self.style.font_features = Some(font.features);
        self.style.font_fallbacks = font.fallbacks;
        self.style.font_weight = Some(font.weight);
        self.style.font_style = Some(font.style);
        self
    }

    pub fn weight(mut self, weight: FontWeight) -> Self {
        self.style.font_weight = Some(weight);
        self
    }

    /// Struck through, as a value that is gone is.
    pub fn struck(mut self) -> Self {
        self.style.strikethrough = Some(gpui::StrikethroughStyle {
            thickness: px(crate::ds::size::HAIRLINE),
            color: None,
        });
        self
    }

    /// Set against the end of its room, as numbers are.
    pub fn align_end(mut self) -> Self {
        self.align = TextAlign::Right;
        self
    }

    /// At a title's size and weight, as [`crate::ds::text::title`] draws one.
    pub fn title(mut self, cx: &App) -> Self {
        self.style.font_size = Some(ui::TextSize::default().rems(cx).into());
        self.style.font_weight = Some(crate::ds::text::weight::HEADING);
        self
    }

    /// As wide as its line, narrower (and cut) when its parent has less room, as a tag is.
    pub fn hug(mut self) -> Self {
        self.hug = true;
        self
    }

    /// A hugging line that gives way after the items beside it that shrink have, down to their
    /// least (a toolbar's sentence field), rather than with them: a name before a field's room.
    pub fn yields_last(mut self) -> Self {
        self.yields = 0.001;
        self
    }
}

/// The line as it fits, and the height it is drawn in. A shaped line is about 3 KB (its runs
/// are held inline), and GPUI moves an element's states from step to step of every frame: boxed,
/// a cell moves a pointer, not the line, which in a table was a tenth of a scroll frame
/// (`docs/drawing.md`).
pub struct Fitted {
    line: Box<ShapedLine>,
    line_height: Pixels,
}

/// What laying the text out found, kept for its prepaint: the whole line (for a hugging one,
/// also its width), and the height it is drawn in. Shaped as it is laid out, so a frame works
/// out the text style once, not again to shape it and again for its height.
pub struct Shaped {
    whole: Option<Box<ShapedLine>>,
    line_height: Pixels,
}

impl Element for CellText {
    type RequestLayoutState = Shaped;
    type PrepaintState = Option<Fitted>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    /// One line high; the rest of the parent's row, or the line's width, and no narrower than
    /// nothing. Never measured.
    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Shaped) {
        let shaped = window.with_text_style(Some(self.style.clone()), |window| {
            let text_style = window.text_style();
            let font_size = text_style.font_size.to_pixels(window.rem_size());
            // A hugging line asks for its width, even an empty one's; an empty line in a cell
            // draws nothing.
            let whole = (self.hug || !self.text.is_empty())
                .then(|| Box::new(self.shape(&text_style, font_size, window)));
            Shaped {
                whole,
                line_height: line_height(&text_style, font_size, window),
            }
        });
        let none = Length::Definite(DefiniteLength::Absolute(px(0.).into()));
        let mut style = match shaped.whole.as_ref().filter(|_| self.hug) {
            Some(whole) => {
                let mut style = Style {
                    flex_shrink: self.yields,
                    ..Style::default()
                };
                // Up to a whole device pixel: a size set is rounded to the nearest, which can
                // leave the line a fraction wider than its room, and cut it at every frame.
                let scale = window.scale_factor();
                let width = px((f32::from(whole.width) * scale).ceil() / scale);
                style.size.width = Length::Definite(DefiniteLength::Absolute(width.into()));
                style
            }
            None => Style {
                flex_grow: 1.,
                flex_shrink: 1.,
                flex_basis: none,
                ..Style::default()
            },
        };
        style.min_size.width = none;
        style.size.height = Length::Definite(DefiniteLength::Absolute(shaped.line_height.into()));
        (window.request_layout(style, [], cx), shaped)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        shaped: &mut Shaped,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Fitted> {
        if self.text.is_empty() {
            return None;
        }
        let whole = shaped.whole.take()?;
        let line = if whole.width <= bounds.size.width {
            whole
        } else {
            // Wider than its room, as few are: cut at the end, "…" taking the place of what
            // does not show.
            window.with_text_style(Some(self.style.clone()), |window| {
                self.cut(bounds.size.width, window, cx)
            })
        };
        Some(Fitted {
            line,
            line_height: shaped.line_height,
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _shaped: &mut Shaped,
        fitted: &mut Option<Fitted>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(fitted) = fitted {
            fitted
                .line
                .paint(
                    bounds.origin,
                    fitted.line_height,
                    self.align,
                    Some(bounds.size.width),
                    window,
                    cx,
                )
                .ok();
        }
    }
}

impl CellText {
    /// The whole line, shaped in `text_style`.
    fn shape(&self, text_style: &TextStyle, font_size: Pixels, window: &Window) -> ShapedLine {
        shape_line(&self.text, text_style, font_size, window)
    }

    /// The line cut to `width` at its end, in the text style in effect.
    fn cut(&self, width: Pixels, window: &mut Window, cx: &mut App) -> Box<ShapedLine> {
        Box::new(cut_line(&self.text, width, window, cx))
    }
}

/// `text`, shaped whole in `text_style`.
pub(crate) fn shape_line(
    text: &SharedString,
    text_style: &TextStyle,
    font_size: Pixels,
    window: &Window,
) -> ShapedLine {
    window.text_system().shape_line(
        text.clone(),
        font_size,
        &[text_style.to_run(text.len())],
        None,
    )
}

/// How wide [`cell_text`] draws `text` when it has the room: what a view asks to give several
/// lines' labels one width, so the values after them line up (a card's fields). The line is
/// shaped as a cell's is, so the frames after the first take it from GPUI's cache.
pub fn cell_text_width(text: impl Into<SharedString>, window: &Window, cx: &App) -> Pixels {
    use gpui::Refineable as _;

    let cell = cell_text(text, cx);
    // The style in effect where the caller draws, with the cell's own over it: what the cell
    // is shaped in when it is laid out there.
    let mut text_style = window.text_style();
    text_style.refine(&cell.style);
    let font_size = text_style.font_size.to_pixels(window.rem_size());
    cell.shape(&text_style, font_size, window).width
}

/// `text` cut to `width` at its end, "…" taking the place of what does not show, in the text
/// style in effect.
pub(crate) fn cut_line(
    text: &SharedString,
    width: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> ShapedLine {
    let text_style = window.text_style();
    let font_size = text_style.font_size.to_pixels(window.rem_size());
    let runs = [text_style.to_run(text.len())];
    let (text, runs) = cx
        .text_system()
        .line_wrapper(text_style.font(), font_size)
        .truncate_line(text.clone(), width, "…", &runs, TruncateFrom::End);
    window
        .text_system()
        .shape_line(text, font_size, &runs, None)
}

/// The start of `text` one line can show ([`SHOWN_CHARS`]), found without reading the rest: what
/// a view that keeps a cell's text keeps of it.
pub fn shown_part(text: SharedString) -> SharedString {
    match text.char_indices().nth(SHOWN_CHARS) {
        Some((end, _)) => text[..end].to_owned().into(),
        None => text,
    }
}

/// `text` with each control character as its picture: GPUI shapes one line only.
pub(crate) fn one_line(text: SharedString) -> SharedString {
    match ui::utils::replace_control_characters(&text) {
        std::borrow::Cow::Owned(replaced) => replaced.into(),
        std::borrow::Cow::Borrowed(_) => text,
    }
}

/// The height of a line of `text_style`, on whole pixels as GPUI's text is.
pub(crate) fn line_height(text_style: &TextStyle, font_size: Pixels, window: &Window) -> Pixels {
    window.pixel_snap(
        text_style
            .line_height
            .to_pixels(font_size.into(), window.rem_size()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::IntoElement;

    #[test]
    fn a_long_value_is_kept_to_what_a_line_shows() {
        let long: String = "é".repeat(SHOWN_CHARS * 4);
        let shown = shown_part(long.into());
        assert_eq!(shown.chars().count(), SHOWN_CHARS);
        let short = SharedString::from("Ada");
        assert_eq!(shown_part(short.clone()), short);
    }

    #[test]
    fn a_value_with_line_breaks_is_drawn_on_one_line() {
        assert_eq!(one_line("plain".into()), SharedString::from("plain"));
        let shown = one_line("first\nsecond\tthird".into());
        assert!(!shown.contains('\n') && !shown.contains('\t'), "{shown}");
        assert!(
            shown.starts_with("first") && shown.ends_with("third"),
            "{shown}"
        );
    }

    /// GPUI moves an element and its states from step to step of every frame, for each of a
    /// table's hundreds of cells: they stay small, the shaped line behind a pointer.
    #[test]
    fn a_cell_moves_a_pointer_not_its_line() {
        assert!(
            std::mem::size_of::<gpui::ShapedLine>() > 1024,
            "a line is large"
        );
        assert!(std::mem::size_of::<Shaped>() <= 16);
        assert!(std::mem::size_of::<Option<Fitted>>() <= 16);
        assert!(std::mem::size_of::<CellText>() <= 256);
    }

    /// A text's width is what a cell that hugs it is laid out at: a view that gives several
    /// labels the widest one's width cuts none of them.
    #[gpui::test]
    fn a_texts_width_is_what_a_hugging_cell_takes(cx: &mut gpui::TestAppContext) {
        use gpui::{InteractiveElement as _, ParentElement as _, Styled as _, div};

        struct Probe;
        impl gpui::Render for Probe {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                div().flex().child(
                    div()
                        .debug_selector(|| "hugging".into())
                        .child(cell_text("estimate", cx).hug()),
                )
            }
        }
        cx.update(studio_theme::init_test);
        let (_, cx) = cx.add_window_view(|_, _| Probe);
        let drawn = cx.debug_bounds("hugging").expect("drawn").size.width;
        let (wide, narrow, none) = cx.update(|window, cx| {
            (
                cell_text_width("estimate", window, cx),
                cell_text_width("due", window, cx),
                cell_text_width("", window, cx),
            )
        });
        assert!(wide > narrow && narrow > px(0.), "{wide:?} {narrow:?}");
        assert_eq!(none, px(0.));
        // The hugging cell is laid out up to a whole device pixel wider than its line.
        assert!(drawn >= wide && drawn - wide < px(1.), "{drawn:?} {wide:?}");
    }
}
