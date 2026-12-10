//! What a card's cover shows of a file (spec 048, first spec 035's gallery tile): its kind, size,
//! class and shape from its first bytes, and a preview made off the main thread at most
//! [`THUMB_EDGE`] pixels on its long side. Pure but for the decoded image, which the Cards tab
//! holds and frees; no reads.

use std::io::Cursor;

use gpui::{ImageFormat, SvgRenderer};

use crate::blob::{IMAGE_MAX, KIND_PREFIX, ShownImage, ValueKind, text_prefix, value_kind};

/// How much of a file a cover reads first: its kind, an image's header and a text's first lines
/// are in it, and most icons, diagrams and short texts are whole in it.
pub const FIRST_READ: u64 = 64 * 1024;
/// The long side of a cover's preview in pixels (spec 048, Reading): one preview serves every
/// card size, so a size change needs no read. A small or medium card's cover is drawn from it
/// at a 2x display's own pixels or more; a large card's is scaled up by about a third there.
pub const THUMB_EDGE: u32 = 480;
/// The most pixels an image may have to be decoded for a cover: past it, decoding would hold
/// hundreds of megabytes for a moment, and the cover shows its kind's icon.
pub const MAX_PIXELS: u64 = 40_000_000;
/// The most pixels a Cards tab decodes at once (about 7 bytes each at the peak: the decoded
/// image, its copy as RGBA, and the thumbnail): one 40-megapixel image and a 24-megapixel one,
/// some 450 MB, however many covers are read. A cover waits its turn, in order.
pub const DECODE_PIXELS_AT_ONCE: u64 = 64_000_000;
/// How much of a text a cover shows.
const TEXT_SHOWN: usize = 600;
const TEXT_LINES: usize = 12;

/// The shapes a cover takes in its picture's shape (spec 048, first spec 035), as height over
/// width, where its file's first bytes say none: each kind one shape, so the card is placed as
/// soon as its kind is known.
pub mod shape {
    /// A cover that is a typed label, not a picture (a [`super::Class::File`], or a row without
    /// a file shown): a short band, so it takes little room among pictures.
    pub const COMPACT: f32 = 0.5;
    /// A PDF's first page where it is drawn: a letter page upright.
    pub const DOCUMENT_PAGE: f32 = 11. / 8.5;
    /// An image or SVG whose size is not in its first bytes.
    pub const PICTURE: f32 = 1.;
}

/// Whether a PDF's first page is drawn, so that a PDF is a picture (`pdf::render`): on macOS.
pub const PAGES_DRAWN: bool = cfg!(target_os = "macos");

/// What an entity's cell is to its card's cover: the one rule for what it has to show.
///
/// A [`Class::Picture`] is drawn, in its own shape where the format asks for it; a
/// [`Class::File`] is a typed cover (its kind's icon), a short one in a picture's shape, and
/// never a broken image; a [`Class::Absent`] cell has nothing to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// A raster image or drawing, and a PDF where its first page is drawn.
    Picture,
    /// Any other file, an external reference, or a cell that could not be read.
    File,
    /// Null, or an empty value.
    Absent,
}

/// Which entities a Cards tab places; the rest stay reachable by switching scope (W), never as
/// empty cards among the rest. Rows keep the set's order in every scope.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Scope {
    /// Every entity with something to show: a picture or a file.
    #[default]
    WithFile,
    /// Every entity.
    All,
}

impl Scope {
    /// Whether a card whose cover is of `class` is placed in this scope.
    pub fn shows(self, class: Class) -> bool {
        match (self, class) {
            (Scope::All, _) => true,
            (Scope::WithFile, Class::Absent) => false,
            (Scope::WithFile, _) => true,
        }
    }
}

/// A budget of pixels being decoded at once, shared by every cover read of a Cards tab: a cover
/// `take`s what its image needs before it decodes and holds it until it is done. Waiting covers
/// are let in first come, first served, whenever what is held drops, so a big image is not
/// starved by small ones. Single-threaded (the foreground's tasks), no locks.
#[derive(Clone)]
pub struct PixelBudget(std::rc::Rc<std::cell::RefCell<BudgetState>>);

struct BudgetState {
    limit: u64,
    used: u64,
    peak: u64,
    waiting: std::collections::VecDeque<Waiting>,
}

struct Waiting {
    pixels: u64,
    granted: std::rc::Rc<std::cell::Cell<bool>>,
    sender: futures::channel::oneshot::Sender<()>,
}

/// What a cover holds of the budget while it decodes; letting go of it (the decode done, or the
/// cover's read dropped, even while it waited) gives it back and lets the next waiting one in.
pub struct Held {
    budget: PixelBudget,
    pixels: u64,
    granted: std::rc::Rc<std::cell::Cell<bool>>,
}

impl Default for PixelBudget {
    fn default() -> Self {
        Self::with_limit(DECODE_PIXELS_AT_ONCE)
    }
}

impl PixelBudget {
    pub fn with_limit(limit: u64) -> Self {
        Self(std::rc::Rc::new(std::cell::RefCell::new(BudgetState {
            limit,
            used: 0,
            peak: 0,
            waiting: Default::default(),
        })))
    }

    /// Waits until `pixels` fit beside what is held, then holds them. Nothing held lets any one
    /// image in, whatever its size.
    pub async fn take(&self, pixels: u64) -> Held {
        let granted = std::rc::Rc::new(std::cell::Cell::new(false));
        let wait = {
            let mut state = self.0.borrow_mut();
            if state.used == 0 || (state.waiting.is_empty() && state.used + pixels <= state.limit) {
                state.used += pixels;
                state.peak = state.peak.max(state.used);
                granted.set(true);
                None
            } else {
                let (sender, receiver) = futures::channel::oneshot::channel();
                state.waiting.push_back(Waiting {
                    pixels,
                    granted: granted.clone(),
                    sender,
                });
                Some(receiver)
            }
        };
        // Made before the wait: dropped while waiting, it takes the waiter out or gives back
        // what it was let in with.
        let held = Held {
            budget: self.clone(),
            pixels,
            granted,
        };
        if let Some(receiver) = wait {
            receiver.await.ok();
        }
        held
    }

    /// The most pixels held at once so far.
    pub fn peak(&self) -> u64 {
        self.0.borrow().peak
    }

    fn release(&self, pixels: u64) {
        let mut state = self.0.borrow_mut();
        state.used = state.used.saturating_sub(pixels);
        self.admit(&mut state);
    }

    /// Lets waiting covers in, in order, while they fit; one whose read was dropped is passed.
    fn admit(&self, state: &mut BudgetState) {
        while let Some(next) = state.waiting.front() {
            if next.sender.is_canceled() {
                state.waiting.pop_front();
                continue;
            }
            if state.used != 0 && state.used + next.pixels > state.limit {
                break;
            }
            let next = state.waiting.pop_front().expect("a waiting cover");
            state.used += next.pixels;
            state.peak = state.peak.max(state.used);
            next.granted.set(true);
            next.sender.send(()).ok();
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if self.granted.get() {
            self.budget.release(self.pixels);
        }
    }
}

/// What a file's first bytes say of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Facts {
    pub kind: ValueKind,
    /// An image's pixel size, from its header.
    pub pixels: Option<(u32, u32)>,
    /// An SVG's size, from its root element's `viewBox`, or its `width` and `height`.
    pub drawing: Option<(f32, f32)>,
}

impl Facts {
    /// What a file whose first bytes are `prefix` is.
    pub fn of(prefix: &[u8]) -> Self {
        let kind = value_kind(prefix);
        let pixels = match kind {
            ValueKind::Image(format) => image_size(format, prefix),
            _ => None,
        };
        let drawing = match kind {
            ValueKind::Svg => text_prefix(prefix).and_then(svg_size),
            _ => None,
        };
        Self {
            kind,
            pixels,
            drawing,
        }
    }

    /// The cover's shape in its picture's shape, height over width: an image's or a drawing's
    /// own, else its kind's ([`shape`]).
    pub fn shape(&self) -> f32 {
        let own = match (self.pixels, self.drawing) {
            (Some((w, h)), _) if w > 0 && h > 0 => Some(h as f32 / w as f32),
            (_, Some((w, h))) if w > 0. && h > 0. => Some(h / w),
            _ => None,
        };
        match self.class() {
            Class::Picture => own.unwrap_or(match self.kind {
                ValueKind::Pdf => shape::DOCUMENT_PAGE,
                _ => shape::PICTURE,
            }),
            Class::File | Class::Absent => shape::COMPACT,
        }
    }

    /// The pixels decoding this file takes: an image's own, a drawing or a page at the size a
    /// thumbnail is made.
    pub fn decode_pixels(&self) -> u64 {
        match (self.pixels, self.drawing) {
            (Some((w, h)), _) => u64::from(w) * u64::from(h),
            _ => u64::from(THUMB_EDGE) * u64::from(THUMB_EDGE),
        }
    }

    /// What the file is to its card's cover ([`Class`]).
    pub fn class(&self) -> Class {
        match self.kind {
            ValueKind::Image(_) | ValueKind::Svg => Class::Picture,
            ValueKind::Pdf if PAGES_DRAWN => Class::Picture,
            ValueKind::Pdf | ValueKind::Text | ValueKind::Binary => Class::File,
        }
    }

    /// The kind in a word, as a cover's line in its card's tooltip starts.
    pub fn kind_word(&self) -> &'static str {
        kind_word(self.kind)
    }
}

/// A kind in a word.
pub fn kind_word(kind: ValueKind) -> &'static str {
    match kind {
        ValueKind::Image(ImageFormat::Png) => "PNG",
        ValueKind::Image(ImageFormat::Jpeg) => "JPEG",
        ValueKind::Image(ImageFormat::Gif) => "GIF",
        ValueKind::Image(ImageFormat::Webp) => "WebP",
        ValueKind::Image(_) => "Image",
        ValueKind::Svg => "SVG",
        ValueKind::Pdf => "PDF",
        ValueKind::Text => "Text",
        ValueKind::Binary => "Bytes",
    }
}

/// An image's pixel size from its header, when the bytes hold it. A PNG's is in its first chunk
/// and a GIF's in its screen descriptor, read here from 24 and 10 bytes; a JPEG's and a WebP's
/// are found by the decoder, past whatever metadata comes first.
fn image_size(format: ImageFormat, bytes: &[u8]) -> Option<(u32, u32)> {
    let be = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let le16 = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    match format {
        // The signature, then IHDR's length and name, then its width and height.
        ImageFormat::Png if bytes.get(12..16) == Some(b"IHDR") => {
            return Some((be(16)?, be(20)?));
        }
        ImageFormat::Gif => return Some((u32::from(le16(6)?), u32::from(le16(8)?))),
        _ => {}
    }
    let format = match format {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Gif => image::ImageFormat::Gif,
        ImageFormat::Webp => image::ImageFormat::WebP,
        _ => return None,
    };
    image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .ok()
}

/// An SVG's size from its root element: its `viewBox`'s width and height, else its `width` and
/// `height` in user units (a trailing `px` allowed; a percentage or other unit says nothing).
fn svg_size(text: &str) -> Option<(f32, f32)> {
    let start = text.find("<svg")?;
    let tag = &text[start..];
    let tag = &tag[..tag.find('>')?];
    let attribute = |name: &str| -> Option<&str> {
        let mut rest = tag;
        loop {
            let at = rest.find(name)?;
            let before = rest[..at].chars().next_back();
            let after = rest[at + name.len()..].trim_start();
            rest = &rest[at + name.len()..];
            if before.is_some_and(char::is_whitespace)
                && let Some(value) = after.strip_prefix('=')
            {
                let value = value.trim_start();
                let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
                let value = &value[1..];
                return Some(&value[..value.find(quote)?]);
            }
        }
    };
    if let Some(view_box) = attribute("viewBox") {
        let numbers: Vec<f32> = view_box
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse().ok())
            .collect();
        if let [_, _, w, h] = numbers[..] {
            return Some((w, h));
        }
    }
    let length = |value: &str| value.trim().trim_end_matches("px").parse::<f32>().ok();
    Some((length(attribute("width")?)?, length(attribute("height")?)?))
}

/// What to read past the first bytes of a file of `size` bytes: `true` when the whole is read
/// to draw it (an image, an SVG or a PDF of at most [`IMAGE_MAX`], an image of at most
/// [`MAX_PIXELS`]).
pub fn draws_whole(facts: &Facts, size: u64) -> bool {
    let drawn = matches!(
        facts.kind,
        ValueKind::Image(_) | ValueKind::Svg | ValueKind::Pdf
    );
    let pixels_fit = facts
        .pixels
        .is_none_or(|(w, h)| u64::from(w) * u64::from(h) <= MAX_PIXELS);
    drawn && size <= IMAGE_MAX && pixels_fit
}

/// A cover's preview, made from what was read of its file.
#[derive(Debug, Clone)]
pub enum Look {
    /// Drawn: decoded and scaled, held until freed. `bytes` is what it holds.
    Image {
        image: ShownImage,
        bytes: usize,
    },
    /// The first lines of a text.
    Text(String),
    /// The kind's icon alone: bytes, a PDF where pages are not drawn, a file too large to draw,
    /// or one that did not decode.
    Icon,
    Empty,
}

impl Look {
    /// The bytes the look holds, against the Cards tab's cap.
    pub fn held(&self) -> usize {
        match self {
            Look::Image { bytes, .. } => *bytes,
            Look::Text(text) => text.len(),
            Look::Icon | Look::Empty => 0,
        }
    }
}

/// The preview of a file of `size` bytes whose first bytes, or all of them, are `bytes`; call it
/// from a background task, as it decodes. An image is scaled to [`THUMB_EDGE`] on its long side
/// and the bytes dropped; a PDF's first page drawn as wide; an SVG kept for GPUI to draw.
pub fn look(bytes: Vec<u8>, size: u64, svg: &SvgRenderer) -> Look {
    if size == 0 {
        return Look::Empty;
    }
    let facts = Facts::of(&bytes);
    let whole = bytes.len() as u64 == size;
    let drawn = match facts.kind {
        _ if !whole || !draws_whole(&facts, size) => None,
        ValueKind::Image(format) => thumbnail(format, &bytes),
        ValueKind::Svg => {
            let held = bytes.len();
            ShownImage::decode(ImageFormat::Svg, bytes.clone(), svg).map(|image| (image, held))
        }
        ValueKind::Pdf => crate::pdf::render(&bytes, THUMB_EDGE, 1)
            .ok()
            .and_then(|(pages, _)| pages.into_iter().next())
            .and_then(|page| {
                let held = page.rgba.len();
                ShownImage::from_rgba(page.width, page.height, page.rgba).map(|image| (image, held))
            }),
        ValueKind::Text | ValueKind::Binary => None,
    };
    if let Some((image, bytes)) = drawn {
        return Look::Image { image, bytes };
    }
    match facts.kind {
        ValueKind::Text | ValueKind::Svg => {
            match text_prefix(&bytes[..bytes.len().min(KIND_PREFIX)]) {
                Some(text) => Look::Text(first_lines(text)),
                None => Look::Icon,
            }
        }
        _ => Look::Icon,
    }
}

/// An image decoded and scaled to fit [`THUMB_EDGE`], as GPUI draws it, and the bytes it holds.
fn thumbnail(format: ImageFormat, bytes: &[u8]) -> Option<(ShownImage, usize)> {
    let format = match format {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Gif => image::ImageFormat::Gif,
        ImageFormat::Webp => image::ImageFormat::WebP,
        _ => return None,
    };
    let decoded = image::load_from_memory_with_format(bytes, format).ok()?;
    // Never larger than the image: a small icon is drawn at its own pixels.
    let scaled = if decoded.width() > THUMB_EDGE || decoded.height() > THUMB_EDGE {
        decoded.thumbnail(THUMB_EDGE, THUMB_EDGE)
    } else {
        decoded
    };
    let rgba = scaled.to_rgba8();
    let (width, height) = rgba.dimensions();
    let rgba = rgba.into_raw();
    let held = rgba.len();
    ShownImage::from_rgba(width, height, rgba).map(|image| (image, held))
}

/// A text's first lines, as a cover shows them: at most [`TEXT_LINES`] lines and
/// [`TEXT_SHOWN`] bytes, cut on a character's edge.
fn first_lines(text: &str) -> String {
    let end = text.floor_char_boundary(TEXT_SHOWN);
    text[..end]
        .lines()
        .take(TEXT_LINES)
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a managed file is, in a line: its kind, an image's pixel size and its size
/// ("PNG · 640 × 400 · 2.6 KB"); past what a cover draws, "open to see it".
pub fn meta_line(facts: Option<&Facts>, size: u64) -> String {
    let size_text = studio_ui::format_bytes(size);
    // An empty value has no kind: its preview says it is empty.
    let Some(facts) = facts.filter(|_| size > 0) else {
        return size_text;
    };
    let mut parts = vec![facts.kind_word().to_owned()];
    if let Some((w, h)) = facts.pixels {
        parts.push(format!("{w} × {h}"));
    }
    parts.push(size_text);
    let drawn = matches!(
        facts.kind,
        ValueKind::Image(_) | ValueKind::Svg | ValueKind::Pdf
    );
    if drawn && !draws_whole(facts, size) {
        parts.push("open to see it".to_owned());
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn svg() -> SvgRenderer {
        SvgRenderer::new(Arc::new(()))
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(width, height, image::Rgba([200, 40, 40, 255]))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    /// An image's size is read from its first bytes, before it is decoded, and an image is
    /// held at most [`THUMB_EDGE`] on its long side: a large picture costs a cover under a
    /// megabyte, a small one its own pixels.
    #[test]
    fn an_image_is_judged_by_its_header_and_held_small() {
        let large = png(1200, 600);
        let facts = Facts::of(&large[..64]);
        assert_eq!(facts.kind, ValueKind::Image(ImageFormat::Png));
        assert_eq!(facts.pixels, Some((1200, 600)));
        let size = large.len() as u64;
        match look(large, size, &svg()) {
            Look::Image { bytes, .. } => assert_eq!(bytes, 480 * 240 * 4),
            other => panic!("{other:?}"),
        }
        let small = png(40, 20);
        let size = small.len() as u64;
        match look(small, size, &svg()) {
            Look::Image { bytes, .. } => assert_eq!(bytes, 40 * 20 * 4),
            other => panic!("{other:?}"),
        }
    }

    /// Only the first bytes of a drawn kind show its icon, not a broken image; text shows its
    /// first lines; bytes and an empty value say what they are.
    #[test]
    fn a_cover_shows_what_was_read_for_its_kind() {
        let picture = png(300, 300);
        let size = picture.len() as u64;
        assert!(matches!(
            look(picture[..100].to_vec(), size, &svg()),
            Look::Icon
        ));
        let text: String = (0..40).map(|n| format!("line {n}\n")).collect();
        match look(text.clone().into_bytes(), text.len() as u64, &svg()) {
            Look::Text(shown) => {
                assert_eq!(shown.lines().count(), TEXT_LINES);
                assert!(shown.starts_with("line 0\nline 1"));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(look(vec![0, 1, 2, 255], 4, &svg()), Look::Icon));
        assert!(matches!(look(Vec::new(), 0, &svg()), Look::Empty));
        let drawing = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>"#;
        assert!(matches!(
            look(drawing.to_vec(), drawing.len() as u64, &svg()),
            Look::Image { .. }
        ));
    }

    /// A file too large to draw is not read whole, and its meta line says to open it.
    #[test]
    fn a_file_past_the_caps_is_named_not_drawn() {
        let facts = Facts {
            kind: ValueKind::Image(ImageFormat::Jpeg),
            pixels: Some((3024, 4032)),
            drawing: None,
        };
        assert!(draws_whole(&facts, 2_400_000));
        assert!(!draws_whole(&facts, IMAGE_MAX + 1));
        let huge = Facts {
            pixels: Some((10_000, 10_000)),
            ..facts
        };
        assert!(!draws_whole(&huge, 1_000_000));
        assert_eq!(
            meta_line(Some(&facts), 2_400_000),
            format!(
                "JPEG · 3024 × 4032 · {}",
                studio_ui::format_bytes(2_400_000)
            )
        );
        assert!(meta_line(Some(&huge), 1_000_000).ends_with("open to see it"));
        let text = Facts::of(b"hello");
        assert!(!draws_whole(&text, 5));
        assert_eq!(meta_line(Some(&text), 5), "Text · 5 B");
        assert_eq!(meta_line(Some(&Facts::of(b"")), 0), "0 B");
    }

    /// A cover's shape is its picture's own, read from a header in the first bytes (a JPEG's
    /// past its metadata too), or a drawing's from its root element; other kinds take theirs.
    #[test]
    fn a_covers_shape_comes_from_the_first_bytes_or_its_kind() {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode_image(&image::RgbImage::from_pixel(
                300,
                450,
                image::Rgb([9, 9, 9]),
            ))
            .unwrap();
        // Metadata before the frame header, as a camera writes it.
        let mut with_metadata = jpeg[..2].to_vec();
        let comment = vec![b'x'; 20_000];
        with_metadata.extend([0xff, 0xfe]);
        with_metadata.extend(((comment.len() + 2) as u16).to_be_bytes());
        with_metadata.extend(&comment);
        with_metadata.extend(&jpeg[2..]);
        // Its first bytes only, the frame header past 20 KB of metadata.
        let facts = Facts::of(&with_metadata[..comment.len() + 1_000]);
        assert_eq!(facts.pixels, Some((300, 450)));
        assert_eq!(facts.shape(), 1.5);
        let png = png(400, 100);
        assert_eq!(Facts::of(&png[..32]).shape(), 0.25);

        let drawing = br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" width="480" height="300" viewBox="0 0 960 600"><rect/></svg>"#;
        assert_eq!(Facts::of(drawing).drawing, Some((960., 600.)));
        assert_eq!(Facts::of(drawing).shape(), 0.625);
        let sized = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40px" height='80'></svg>"#;
        assert_eq!(Facts::of(sized).shape(), 2.);
        let no_size = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100%"></svg>"#;
        assert_eq!(Facts::of(no_size).shape(), shape::PICTURE);

        // A file that is not a picture is a short typed cover, whatever its kind.
        assert_eq!(Facts::of(b"some text").shape(), shape::COMPACT);
        assert_eq!(Facts::of(&[0, 1, 2, 255]).shape(), shape::COMPACT);
    }

    /// The pixel budget lets covers decode in order within its limit, gives back what a
    /// dropped cover held or was waiting with, and lets one image in whatever its size.
    #[test]
    fn the_pixel_budget_admits_in_order_within_its_limit() {
        use futures::FutureExt as _;
        let budget = PixelBudget::with_limit(10);
        let a = budget.take(6).now_or_never().expect("fits");
        let mut b = Box::pin(budget.take(6));
        assert!(
            b.as_mut().now_or_never().is_none(),
            "6 and 6 do not fit in 10"
        );
        // A small one waits behind the big one: first come, first served.
        let mut c = Box::pin(budget.take(1));
        assert!(c.as_mut().now_or_never().is_none());
        drop(a);
        // Admission is done when the budget lets go; the futures only observe it.
        let b = b.now_or_never().expect("b let in");
        let c = c
            .now_or_never()
            .expect("c let in after b, together with it (7 of 10)");
        assert_eq!(budget.peak(), 7);
        // Dropped while waiting: it takes nothing and holds nobody up.
        let mut d = Box::pin(budget.take(9));
        assert!(d.as_mut().now_or_never().is_none());
        drop(d);
        drop(b);
        drop(c);
        let big = budget
            .take(50)
            .now_or_never()
            .expect("one image is let in whatever its size");
        let mut next = Box::pin(budget.take(1));
        assert!(
            next.as_mut().now_or_never().is_none(),
            "nothing else beside it"
        );
        drop(big);
        assert!(next.now_or_never().is_some());
    }

    /// One rule says what a cell has to show, and the scope says which are placed: pictures
    /// and files by default, a cell with nothing only on request. A PDF is a picture only where
    /// its page is drawn.
    #[test]
    fn a_cell_is_a_picture_a_file_or_nothing_and_the_scope_places_it() {
        let class = |bytes: &[u8]| Facts::of(bytes).class();
        assert_eq!(class(&png(4, 4)), Class::Picture);
        assert_eq!(
            class(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"),
            Class::Picture
        );
        assert_eq!(class(b"some text"), Class::File);
        assert_eq!(class(&[0, 1, 2, 255]), Class::File);
        assert_eq!(
            class(b"%PDF-1.4\n"),
            if PAGES_DRAWN {
                Class::Picture
            } else {
                Class::File
            }
        );
        assert_eq!(
            Facts::of(b"%PDF-1.4\n").shape() == shape::COMPACT,
            !PAGES_DRAWN
        );
        for class in [Class::Picture, Class::File] {
            assert!(Scope::WithFile.shows(class));
            assert!(Scope::All.shows(class));
        }
        assert!(!Scope::WithFile.shows(Class::Absent));
        assert!(Scope::All.shows(Class::Absent));
    }
}
