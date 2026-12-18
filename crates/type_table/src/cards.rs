//! A type's nodes as cards (spec 048): columns of one width, each card its cover (one of the
//! node's files, when the format has one), its title and a line a field, placed in row order
//! into the shortest column and never moved (`masonry`), one tab per set, read a page at a
//! time at one commit. The cover is a box of one shape, so every card is one height and the
//! cards are a grid, or each picture's own shape, as Gallery's masonry was (spec 035); and the
//! cards of rows with no file can be left out (W), which a query cannot do, so the cover's file
//! is measured before such a card is placed, a screen ahead of the view, and a long run of rows
//! without one stops and offers to read on. The tab keeps filters and an order of its own
//! after it opens, with the table's filter bar (`filter_bar`): a change reads the set again at
//! the commit the tab shows, and so does an answer to a sentence written in the toolbar's
//! "Filter in words" field, which is the table's too (`words_field`): in Cards it sets the
//! filters and the order. A field is a property of the row or one of its relationships,
//! whose neighbours are read as a table's relationship column reads them (`relations`), for
//! the cards near the view. What a card shows is the tab's format
//! (`card_format`): the tab saves it, and a change is kept as the type's in the settings. Each
//! card's cover is read on its own through the Blob route once scrolling pauses, a few at once,
//! only for the cards a frame lays out, and drawn from a preview decoded and scaled off the
//! main thread, within a budget of pixels decoded at once; the previews held are capped. It
//! grew out of spec 035's gallery, which it replaced.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use collections::IndexSet;
use gpui::{
    AnyView, App, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable,
    KeyContext, Render, ScrollHandle, SharedString, StyleRefinement, Subscription, Task,
    WeakEntity, Window, point,
};
use gq_language::{BuiltQuery, Filter, RelationshipGroup, ScalarKind, SchemaModel, Sort, builder};
use graph_client::api::ReadOutput;
use graph_client::{BlobCell, BlobMeta, HistoricalGap, PropertyThen, ReadError};
use graph_store::scope::ReadScope;
use graph_store::{GraphSession, HeadWatch, Loadable, NetChange, SessionEvent};
use serde_json::Value;
use studio_actions::cards::{
    Cancel, CopyIds, LargerCards, MoveDown, MoveLeft, MoveRight, MoveToFirst, MoveToLast, MoveUp,
    OpenCover, OpenPage, PickAll, Refresh, Retry, ShowNextCover, ShowOnCanvas, SmallerCards,
    ToggleCardsWithoutFile, ToggleCoverShape, TogglePick,
};
use studio_actions::graph::{
    OpenAsCanvas, OpenBlob, OpenNodePage, OpenView, ResultNode, ShowNodeOnCanvas, ShowSetInCards,
    ShowSetInTree, ShowView,
};
use studio_actions::table::{AddFilter, ClearFilters, ConfirmEdit, FilterInWords};
use studio_actions::workspace::ToggleInspector;
use studio_actions::{ViewKind, ViewLink};
use studio_settings::{CardFormat, CardSize, CoverShape, StudioSettings};
use studio_ui::ds::menu::{ContextMenu, ContextMenuEntry};
use studio_ui::ds::{Tipped, space};
use studio_ui::{ChangeKind, plural};
use studio_workspace::{
    Inspected, Item, ItemEvent, ItemStatus, KeyHint, SavedItem, ToastKind, Workspace,
};
use ui::prelude::*;
use ui::{PopoverMenu, PopoverMenuHandle};

use crate::branch_diff::{BranchDiff, TARGET};
use crate::card_format::{self, CardFace, CardField, CardType, FieldOf};
use crate::filter_bar::{FilterBar, FilterHost, filter_stands};
use crate::masonry::{self, Fit, Masonry, Place, Step};
use crate::model::{ColumnSpec, Paging, Row, TableKind, field_rows, node_columns, node_rows};
use crate::peek::{NodePeek, PeekSubject};
use crate::relations::{Relation, RelationHost, Relations};
use crate::tile::{self, FIRST_READ, Facts, Look, Scope};
use crate::words;
use crate::words_field::{WordsField, WordsHost};

/// How long scrolling rests before the covers of the cards laid out are read, as the table's
/// Blob cells wait.
const READ_AFTER: Duration = Duration::from_millis(120);
/// How many covers are read at once: three quarters of the connection's slots
/// (`graph_client::READ_CONCURRENCY`, so six of eight), which leaves two for pages, counts and
/// the inspector. A cover takes two or three round trips (its `HEAD`, its first bytes, the
/// rest), so on a slow link the number at once is what sets how fast the screen fills:
/// measured at 700 ms a request, 4 filled the first screen in 4.4 s (spec 035, #188).
pub(crate) const READS_AT_ONCE: usize = graph_client::READ_CONCURRENCY * 3 / 4;
/// The most the previews held may take; past it the cards drawn longest ago let theirs go,
/// and read it again if they come back.
pub(crate) const PREVIEWS_HELD: usize = 64 * 1024 * 1024;
/// How many rows in a row without a card (no file, while those are hidden) a Cards tab measures
/// before it stops and offers to read on (constitution IX): a type whose rows hold few files
/// would otherwise be read to its end, one `HEAD` a row, to fill a screen. One page of the
/// table's size.
pub(crate) const LOOK_RUN: usize = 200;
/// A cover's box, height over width, where covers are of one shape: 4 wide by 3 high.
pub(crate) const COVER_RATIO: f32 = 3. / 4.;
/// How long after a cover's read lands the grid draws it, taking every other landing meanwhile
/// in the same draw (the command palette's landing delay): covers land in bursts as a screen is
/// read, and one draw each would draw the grid dozens of times.
pub(crate) const LANDING_DELAY: Duration = Duration::from_millis(30);

/// How wide a Cards tab's columns are drawn at least at `size`; the columns grow from it to
/// fill the width.
pub(crate) fn size_edge(size: CardSize) -> f32 {
    match size {
        CardSize::Small => studio_ui::ds::size::CARD_SMALL,
        CardSize::Medium => studio_ui::ds::size::CARD,
        CardSize::Large => studio_ui::ds::size::CARD_LARGE,
    }
}

fn size_label(size: CardSize) -> &'static str {
    match size {
        CardSize::Small => "S",
        CardSize::Medium => "M",
        CardSize::Large => "L",
    }
}

/// The columns of a tab `width` wide for cards of `size`, and how wide each is: the tab's edges
/// keep [`space::EDGE`], and columns and cards are [`space::LG`] apart
/// ([`masonry::columns_for`]).
pub(crate) fn columns_of(width: f32, size: CardSize) -> (usize, f32) {
    masonry::columns_for(
        width - 2. * space::EDGE,
        size_edge(size),
        studio_ui::ds::size::CARD_SMALL,
        space::LG,
    )
}

/// What the Cards tab holds and has done, published as a global each time its cards are drawn,
/// for `script/measure-cards` (the snapshot tool's `cards:` step). Counters and sizes only,
/// kept up to date as they change, so publishing costs a copy.
#[derive(Clone, Copy, Debug, Default)]
pub struct CardsStats {
    pub rows: usize,
    pub placed: usize,
    pub covers: usize,
    /// Bytes of previews and first bytes held, against the cap.
    pub held: usize,
    pub peak_held: usize,
    pub reads_in_flight: usize,
    pub peak_reads_in_flight: usize,
    /// Reads started, and those dropped before they landed because their card scrolled away.
    pub reads_started: u64,
    pub reads_dropped: u64,
    pub stalled: bool,
    pub columns: usize,
    pub content_height: f32,
    /// Where the shortest column ends, and the height of the view: the first screen is filled
    /// once the first is past the second.
    pub shortest: f32,
    pub screen: f32,
    pub exhausted: bool,
    /// The most pixels decoding at once so far.
    pub peak_decode_pixels: u64,
}

impl gpui::Global for CardsStats {}

/// The tab width under which the toolbar's chips are their icons alone
/// ([`TypeCards::compact_toolbar`]), as a table's are in a narrow tab. With every label, the
/// toolbar of a type with a short name and nothing set takes about 880 px with the sentence
/// field at its least: beside the inspector in a window of the default size, where the tab is
/// about 840 px wide, its last control was cut off.
const COMPACT_TOOLBAR_BELOW: f32 = 960.;

/// How far a card's cover sits inside its edge: the cursor's ring and [`space::XS`].
fn card_inset() -> f32 {
    studio_ui::ds::size::ACCENT_LINE + space::XS
}

/// How tall the cover of a card `width` wide is, for a cover `ratio` high a unit wide across
/// the card ([`COVER_RATIO`], or a picture's shape), on whole pixels.
fn cover_height(width: f32, ratio: f32) -> f32 {
    ((width - 2. * card_inset()) * ratio).round()
}

/// The space under a card's last field, so its lines sit as far from the card's foot as its
/// title does from what is above it.
fn fields_foot(fields: usize) -> f32 {
    if fields > 0 { space::XS } else { 0. }
}

/// How tall a card `width` wide is, whatever its values hold: its cover, `cover` high a unit
/// wide when the format has one, its title line and a line a field, inside the ring.
pub(crate) fn card_height(width: f32, cover: Option<f32>, fields: usize) -> f32 {
    let cover = cover.map_or(0., |ratio| cover_height(width, ratio));
    2. * card_inset()
        + cover
        + studio_ui::ds::size::CARD_TITLE
        + fields as f32 * studio_ui::ds::size::CARD_LINE
        + fields_foot(fields)
}

/// What one field of a card shows of a row's value, as the table's cell shows it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FieldShown {
    /// No value: a dash.
    Null,
    /// An enum's member, in a chip.
    Member(SharedString),
    /// Any other value, on one line: text, a number, a date in the table's words, a list.
    Text(SharedString),
    /// A relationship: the row's neighbours, read apart from the row and drawn from what is
    /// held of them when the card is ([`related_shown`]).
    Related,
}

/// What a relationship field shows of one row's neighbours.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RelatedShown {
    /// Not read yet: nothing, in a line that keeps its height.
    Unread,
    /// The count could not be read.
    Failed,
    /// No neighbour: a dash.
    None,
    /// The first neighbours that fit, by name, and "+N" for the rest, or the count alone when
    /// none fits or the row's list was not read (a hub's).
    Chips(Vec<SharedString>, Option<SharedString>),
}

/// What `available` pixels of a card's line show of `relation`, as the table's relationship
/// cell shows it ([`Relation::chips`]).
pub(crate) fn related_shown(relation: Option<&Relation>, available: f32) -> RelatedShown {
    let Some(relation) = relation else {
        return RelatedShown::Unread;
    };
    match relation.count {
        Err(_) => RelatedShown::Failed,
        Ok(0) => RelatedShown::None,
        Ok(count) => {
            let (chips, more) = relation.chips(count, available);
            RelatedShown::Chips(chips, more)
        }
    }
}

/// What a row's fields show, made the first time its card is drawn and kept, so a frame does
/// not format every value again. A date or a time reads relative to now, so a row with one is
/// made again in a later minute than the one it was made in (`minute`).
struct RowFields {
    shown: Vec<FieldShown>,
    minute: Option<i64>,
}

/// What `fields` show of `values`, and whether any of them is a date or a time.
pub(crate) fn fields_shown(
    fields: &[CardField],
    row: &Row,
    now: chrono::DateTime<chrono::Local>,
) -> (Vec<FieldShown>, bool) {
    let mut temporal = false;
    let shown = fields
        .iter()
        .map(|field| {
            let property = match &field.of {
                FieldOf::Property(property) => property,
                FieldOf::Relationship(_) => return FieldShown::Related,
            };
            let value = row.value(&property.name);
            temporal |=
                !property.list && matches!(property.kind, ScalarKind::Date | ScalarKind::DateTime);
            if value.is_null() {
                return FieldShown::Null;
            }
            let text = match crate::model::relative_value(Some(property), value, now) {
                Some((shown, _)) => shown,
                None => crate::model::display_value(Some(property), value),
            };
            // No more than a line shows: a long text is not kept whole a second time.
            let text = studio_ui::shown_part(text.into());
            if property.enum_values.is_some() && !property.list {
                FieldShown::Member(text)
            } else {
                FieldShown::Text(text)
            }
        })
        .collect();
    (shown, temporal)
}

/// A cover's shape in its picture's shape (height over width) and what its cell is: known
/// together, or not at all.
#[derive(Debug, Clone, Copy)]
struct Measured {
    shape: f32,
    class: tile::Class,
}

/// What is known of one card's cover.
#[derive(Debug)]
struct Cover {
    meta: Loadable<BlobMeta>,
    /// What its first bytes said.
    facts: Option<Facts>,
    /// What the cell is and its picture's shape, once known: kept for the tab's life, so the
    /// cards are laid out again without a read, and one value so a cover is never half measured.
    fit: Option<Measured>,
    /// The first bytes of a file measured ahead of the view, kept for its preview's read to go
    /// on from.
    head: Option<Vec<u8>>,
    look: Loadable<Look>,
    /// The last frame (`TypeCards::frame`) that drew its card among those laid out; 0 when
    /// none has: what eviction orders by.
    drawn: u64,
}

impl Default for Cover {
    fn default() -> Self {
        Self {
            meta: Loadable::NotLoaded,
            facts: None,
            fit: None,
            head: None,
            look: Loadable::NotLoaded,
            drawn: 0,
        }
    }
}

impl Cover {
    /// What it holds against [`PREVIEWS_HELD`]: its preview and the first bytes it keeps.
    fn held(&self) -> usize {
        let look = match &self.look {
            Loadable::Loaded(look) => look.held(),
            _ => 0,
        };
        look + self.head.as_ref().map_or(0, Vec::len)
    }
}

/// What a cover's read is for: its shape alone (a card below the view, to place it), or its
/// preview too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Want {
    Shape,
    Preview,
}

/// A cover: a row, by id, and the property shown of it.
type CoverKey = (String, String);

pub struct TypeCards {
    workspace: WeakEntity<Workspace>,
    session: Entity<GraphSession>,
    type_name: String,
    /// A listed set in words, as the tab that opened it named it ("Note, 3 selected rows");
    /// a set under filters is worded from the filters it has now ([`Self::words`]).
    title: String,
    branch: String,
    /// The commit the cards are held at, read-only; `None` follows the branch.
    at_commit: Option<String>,
    /// The commit the table it came from read, which its first page is pinned to.
    opened_at: Option<String>,
    /// The filters and the order the rows are read under: the tab's own once it is open. A
    /// date preset is kept as the preset and resolved at each read
    /// ([`FilterHost::resolved_filters`]).
    filters: Vec<Filter>,
    sort: Option<Sort>,
    /// The filter bar's state (spec 048, "Filters and order"): the table's bar, from the same
    /// code ([`FilterHost`]).
    filter_bar: FilterBar,
    /// Filter in words (spec 019): the toolbar's sentence field, what its call is doing and
    /// the filters its last answer made ([`WordsHost`]).
    words: WordsField,
    /// The neighbours of the rows through the relationships the format shows as fields, read
    /// for the cards near the view at the commit the rows were ([`RelationHost`]).
    relations: Relations,
    /// Every column the schema gives the type: what a filter can test and an order can be by.
    all_columns: Vec<ColumnSpec>,
    /// The filters left out when the schema was last taken, in words: it no longer has what
    /// they test. Said in the bar until the filters next change or the set is refreshed.
    lost: Vec<String>,
    /// The person changed the tab's filters, order or format: a preview tab is then kept
    /// ([`studio_workspace::Workspace::keep_tab`], spec 020).
    changed: bool,
    /// The Sort menu, so its chip says what it is only while the menu is closed.
    sort_menu: PopoverMenuHandle<ContextMenu>,
    /// The rows it holds, when listed rather than read; how many of them were read.
    ids: Option<Vec<String>>,
    listed_asked: usize,
    /// Properties the commit read does not hold under their current names (a commit made
    /// before they were added or renamed): rows are read as columns without them, as the
    /// table reads them (spec 004).
    absent: HashMap<String, PropertyThen>,
    /// The commit the first page was asked at, so a read again after a refusal asks there.
    first_snapshot: Option<String>,
    /// The cursor's card is to be scrolled to once it is placed and the grid measured.
    scroll_owed: bool,
    /// What a card shows, as the tab keeps it (spec 048, "Format"): its fields, its cover and
    /// its size. Saved with the tab; a change is also kept as the type's in the settings.
    format: CardFormat,
    /// The format read against the schema as it is now: the fields a card shows, in order, and
    /// the Blob property that is its cover, if any; and the type's Blob properties.
    fields: Vec<CardField>,
    cover: Option<String>,
    files: Vec<String>,
    /// What each row's fields show, by row id, made as its card is first drawn.
    field_text: RefCell<HashMap<String, Rc<RowFields>>>,
    /// Now, and its minute, as of the frame being drawn: what a date reads relative to.
    clock: crate::model::FrameClock,
    /// The Fields menu, so its chip says what it is only while the menu is closed.
    fields_menu: PopoverMenuHandle<ContextMenu>,
    schema: Option<Arc<SchemaModel>>,
    rows: Vec<Row>,
    paging: Paging,
    first_page: Loadable<()>,
    loading_more: bool,
    more_error: Option<String>,
    _page: Option<Task<()>>,
    count: Loadable<i64>,
    _count: Option<Task<()>>,
    /// Bumped by each read from the start: an answer to an older one is let go.
    generation: u64,
    cursor: Option<usize>,
    select_on_load: Option<String>,
    picks: IndexSet<String>,
    pick_anchor: Option<usize>,
    covers: HashMap<CoverKey, Cover>,
    cover_tasks: HashMap<CoverKey, (Want, Task<()>)>,
    cover_queue: VecDeque<(CoverKey, Want)>,
    /// What the previews held take, against [`PREVIEWS_HELD`].
    held: usize,
    /// The covers that hold bytes (a preview or first bytes), which is all eviction looks at:
    /// its cost is what is held (at most the cap, a few hundred covers), never what was read.
    holders: HashSet<CoverKey>,
    /// The pixels decoding at once, bounded ([`tile::DECODE_PIXELS_AT_ONCE`]).
    budget: tile::PixelBudget,
    /// Counts the frames the cards drew, to stamp the covers laid out.
    frame: u64,
    /// The columns and where each card placed so far is (`masonry`), for the width last laid
    /// out and the format: laid out again from what is known when either changes, no read.
    masonry: Masonry,
    /// The cover's shape and which rows have a card, as the format says ([`CardFace`]).
    shape: CoverShape,
    shows: Scope,
    /// How many of the rows placed have no file, whether or not their cards are shown.
    without_file: usize,
    /// How many more rows without a card have been allowed past [`LOOK_RUN`], by Read on.
    look_more: usize,
    /// What it has done, for [`CardsStats`].
    peak_reads: usize,
    peak_held: usize,
    reads_started: u64,
    reads_dropped: u64,
    /// The card that was first in view and how far its top was below the view's, kept when the
    /// cards are laid out again for another format or width, so that card stays where it was
    /// (constitution V) rather than the view jumping to the cursor.
    scroll_anchor: Option<(usize, f32)>,
    /// The span of the grid the view showed last, top to bottom from the first line's top
    /// (empty until it is drawn), and the one whose covers were asked for, with the width it
    /// was laid out at: at another width other cards meet the same span.
    span: Range<f32>,
    span_read: Option<(i32, i32, i32)>,
    _read_wait: Option<Task<()>>,
    /// The branch's diff is being read: nothing is placed until it is in, since the rows the
    /// branch removed go first.
    diff_pending: bool,
    /// A draw owed for covers that landed, [`LANDING_DELAY`] after the first of them.
    _landing: Option<Task<()>>,
    /// The grid's width and height as last laid out; 0 until it is. A change of either draws
    /// the cards again, so a frame never lays out the cards of the size before.
    width: Rc<Cell<f32>>,
    height: Rc<Cell<f32>>,
    diff: Option<Arc<BranchDiff>>,
    /// The merge base the branch's diff is read from: a removed row's file is read there.
    diff_base: Option<String>,
    /// The commit the diff describes: the pin, once the first page set it (constitution II).
    diff_at: Option<String>,
    /// Why the branch's diff could not be read: the toolbar says the cards are not marked.
    diff_error: Option<String>,
    _diff: Option<Task<()>>,
    newer: bool,
    scope: Option<ReadScope>,
    _head_watch: Option<HeadWatch>,
    peek: Option<(String, Entity<NodePeek>)>,
    inspected_row: Option<String>,
    grid: Entity<CardsGrid>,
    scroll: ScrollHandle,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
    #[cfg(test)]
    pub(crate) renders: usize,
    /// How many cards the last frame laid out.
    #[cfg(test)]
    pub(crate) laid_out_last: usize,
}

impl EventEmitter<ItemEvent> for TypeCards {}

impl Focusable for TypeCards {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TypeCards {
    /// A Cards tab of the set `opening` names. `format` is what a restored tab kept; a new tab
    /// (`None`) starts from the type's format in the settings, else from the default card.
    pub(crate) fn new(
        workspace: WeakEntity<Workspace>,
        session: Entity<GraphSession>,
        opening: ShowSetInCards,
        format: Option<CardFormat>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let grid = CardsGrid::new(cx);
        let branch = session.read(cx).branch.clone();
        let format = format.unwrap_or_else(|| {
            let graph = session.read(cx).overrides_key();
            cx.try_global::<StudioSettings>()
                .and_then(|settings| settings.card_format(&graph, &opening.type_name))
                .unwrap_or_default()
        });
        let filters: Vec<Filter> =
            crate::filters_from(opening.filters.as_deref().unwrap_or_default());
        let sort = opening.sort.as_ref().map(|sort| Sort {
            property: sort.property.clone(),
            descending: sort.descending,
        });
        let scope = opening.at_commit.is_none().then(|| {
            session.update(cx, |session, _| {
                let branch = session.branch.clone();
                session.read_scope(&branch, graph_store::ledger::ReadView::Cards)
            })
        });
        let head_watch = opening.at_commit.is_none().then(|| {
            let branch = branch.clone();
            session.update(cx, |session, cx| session.watch_head(&branch, cx))
        });
        let subscriptions = vec![
            cx.subscribe_in(&session, window, Self::on_session_event),
            // The inspector shows the card under the cursor (spec 020).
            cx.observe_self(|this, cx| this.report_selection(cx)),
            cx.on_release(|this: &mut Self, cx| this.release_all(cx)),
        ];
        let mut this = Self {
            workspace,
            session,
            type_name: opening.type_name,
            title: opening.title,
            branch,
            at_commit: opening.at_commit,
            opened_at: opening.snapshot,
            filters,
            sort,
            filter_bar: FilterBar::new(window, cx),
            words: WordsField::new(window, cx),
            relations: Relations::default(),
            all_columns: Vec::new(),
            lost: Vec::new(),
            changed: false,
            sort_menu: PopoverMenuHandle::default(),
            ids: opening.ids,
            listed_asked: 0,
            absent: HashMap::new(),
            first_snapshot: None,
            scroll_owed: false,
            format,
            fields: Vec::new(),
            cover: None,
            files: Vec::new(),
            field_text: RefCell::default(),
            clock: crate::model::FrameClock::now(),
            fields_menu: PopoverMenuHandle::default(),
            schema: None,
            rows: Vec::new(),
            paging: Paging::default(),
            first_page: Loadable::NotLoaded,
            loading_more: false,
            more_error: None,
            _page: None,
            count: Loadable::NotLoaded,
            _count: None,
            generation: 0,
            cursor: None,
            select_on_load: opening.select,
            picks: IndexSet::default(),
            pick_anchor: None,
            covers: HashMap::new(),
            cover_tasks: HashMap::new(),
            cover_queue: VecDeque::new(),
            held: 0,
            holders: HashSet::new(),
            budget: tile::PixelBudget::default(),
            frame: 0,
            masonry: Masonry::new(1, 0., space::LG),
            shape: CoverShape::Fixed,
            shows: Scope::All,
            without_file: 0,
            look_more: 0,
            peak_reads: 0,
            peak_held: 0,
            reads_started: 0,
            reads_dropped: 0,
            scroll_anchor: None,
            span: 0.0..0.0,
            span_read: None,
            _read_wait: None,
            diff_pending: false,
            _landing: None,
            width: Rc::new(Cell::new(0.)),
            height: Rc::new(Cell::new(0.)),
            diff: None,
            diff_base: None,
            diff_at: None,
            diff_error: None,
            _diff: None,
            newer: false,
            scope,
            _head_watch: head_watch,
            peek: None,
            inspected_row: None,
            grid,
            scroll: ScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
            #[cfg(test)]
            renders: 0,
            #[cfg(test)]
            laid_out_last: 0,
        };
        this.read_from_start(cx);
        this
    }

    /// What reopens these cards, as an action: the set they hold and where it is read. What a
    /// card shows is the tab's format, saved beside it ([`Item::serialize`]).
    /// The tab's state (spec 055, Tab state): the view it shows now, as cards.
    pub(crate) fn state(&self) -> studio_settings::SavedView {
        crate::tab_view::cards_view(&self.opening())
    }

    /// `ShowView`: shows the filters and order of the view an action gives, or refuses it whole
    /// in an error toast, which is its decline, when the cards cannot show all of it.
    fn show_view(&mut self, action: &ShowView, _: &mut Window, cx: &mut Context<Self>) {
        let mut view = action.view.clone();
        if view.type_name.is_empty() {
            view.type_name = self.type_name.clone();
        }
        match self.refusal(&view, cx) {
            Some(reason) => {
                studio_workspace::toast_from(&self.workspace, ToastKind::Error, reason, cx)
            }
            None => self.show(&view, cx),
        }
    }

    /// Why the cards cannot show `view` whole, if they cannot; none when they show it already.
    /// It changes nothing, so the workspace asks it of a tab before the tab opens or changes
    /// (spec 055).
    pub(crate) fn refusal(&self, view: &studio_settings::SavedView, _cx: &App) -> Option<String> {
        let shown = self.state();
        if shown.shows_as(view) {
            return None;
        }
        if self.ids.is_some() {
            return Some(
                "These cards hold rows listed by id, which filters do not select: studio_graph::OpenView shows a view's rows as cards.".to_owned(),
            );
        }
        let choices = self.filter_choices();
        let fit = crate::tab_view::Fit {
            shown: &shown,
            filter_keys: choices.iter().map(|(key, _, _)| key.clone()).collect(),
            columns: &self.all_columns,
            schema_read: self.schema.is_some(),
            groups: None,
        };
        crate::tab_view::misfit(view, &fit)
    }

    /// Shows the filters and order of `view`, which [`Self::refusal`] passed, when they differ
    /// from what the cards show.
    pub(crate) fn show(&mut self, view: &studio_settings::SavedView, cx: &mut Context<Self>) {
        if self.state().shows_as(view) {
            return;
        }
        self.filters = crate::filters_from(&view.filters);
        self.sort = view.sort.as_ref().map(|sort| Sort {
            property: sort.property.clone(),
            descending: sort.descending,
        });
        self.lost.clear();
        self.read_again(cx);
        self.person_changed(cx);
    }

    pub(crate) fn opening(&self) -> ShowSetInCards {
        ShowSetInCards {
            title: self.words(),
            type_name: self.type_name.clone(),
            filters: self.filters_written(),
            sort: self.sort.as_ref().map(crate::saved_sort),
            ids: self.ids.clone(),
            at_commit: self.at_commit.clone(),
            snapshot: None,
            select: None,
            preview: false,
        }
    }

    // ---- reading ----

    /// Reads the set from its first page: at the held commit, at the commit the tab was
    /// opened at (its source's, once), or at the head. Every preview is let go; the cursor's
    /// row is found again.
    fn read_from_start(&mut self, cx: &mut Context<Self>) {
        self.absent.clear();
        self.start_reading(cx);
    }

    fn start_reading(&mut self, cx: &mut Context<Self>) {
        if self.select_on_load.is_none() {
            self.select_on_load = self.cursor_row().map(|row| row.id.clone());
        }
        self.cursor = None;
        self.generation += 1;
        self.release_all(cx);
        self.rows.clear();
        self.clear_layout();
        self.paging = Paging::default();
        self.listed_asked = 0;
        self.first_page = Loadable::Loading;
        self.loading_more = false;
        self.more_error = None;
        self.count = Loadable::NotLoaded;
        self.newer = false;
        self.diff = None;
        self.diff_base = None;
        self.diff_at = None;
        self.diff_error = None;
        self.diff_pending = false;
        self.span_read = None;
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.schema = self.session.read(cx).schema_model();
        self.field_text.borrow_mut().clear();
        self.read_format();
        self.take_schema();
        if self.schema.is_none() {
            // The schema is read with the session; its event reads the set then.
            cx.notify();
            return;
        }
        let snapshot = self.at_commit.clone().or_else(|| self.opened_at.take());
        self.first_snapshot = snapshot.clone();
        // One reading of the set: its pages and its count ask for the same days.
        self.resolve_presets_now();
        self.read_page(snapshot, true, cx);
        self.read_diff(cx);
        cx.notify();
    }

    /// The graph's page size (`studio.type_table_page_size`, or the graph's own).
    fn page_size(&self, cx: &App) -> u32 {
        self.session
            .read(cx)
            .options(cx)
            .type_table_page_size
            .max(1)
    }

    /// The next page's query, and for listed rows how far into the list it reads; the list
    /// moves on only once the page is read, so a page that failed is asked again. Why the
    /// query cannot be made, in the builder's words, when it cannot (a filter it refuses).
    fn page_query(&self, size: u32) -> Result<(BuiltQuery, Option<usize>), String> {
        let missing = || format!("The schema has no node type {} to read.", self.type_name);
        let schema = self.schema.clone().ok_or_else(missing)?;
        let without: Vec<String> = self.absent.keys().cloned().collect();
        match &self.ids {
            Some(ids) => {
                let from = self.listed_asked.min(ids.len());
                let to = (from + size as usize).min(ids.len());
                let listed = &ids[from..to];
                let query = if without.is_empty() {
                    builder::nodes_by_ids(&schema, &self.type_name, listed)
                } else {
                    let properties: Vec<String> = schema
                        .node(&self.type_name)
                        .ok_or_else(missing)?
                        .properties
                        .iter()
                        .filter(|p| p.projectable() && !without.contains(&p.name))
                        .map(|p| p.name.clone())
                        .collect();
                    builder::nodes_fields_by_id(&schema, &self.type_name, listed, &properties)
                };
                query
                    .map(|query| (query, Some(to)))
                    .map_err(|error| error.to_string())
            }
            None if without.is_empty() => builder::node_page(
                &schema,
                &self.type_name,
                &self.resolved_filters(),
                self.sort.as_ref(),
                &self.paging.start,
                size,
            )
            .map(|query| (query, None))
            .map_err(|error| error.to_string()),
            None => builder::node_page_fields(
                &schema,
                &self.type_name,
                &self.resolved_filters(),
                self.sort.as_ref(),
                &self.paging.start,
                size,
                &without,
            )
            .map(|query| (query, None))
            .map_err(|error| error.to_string()),
        }
    }

    /// Reads the next page, at `snapshot` (the pin once the first page set it).
    fn read_page(&mut self, snapshot: Option<String>, first: bool, cx: &mut Context<Self>) {
        let base = self.page_size(cx);
        let size = self.paging.next_page_size(base);
        let (query, listed_to) = match self.page_query(size) {
            Ok(query) => query,
            // Said where a read that failed is: the first page's state, or the next page's,
            // with Retry.
            Err(error) => {
                if first {
                    self.first_page = Loadable::Failed(error);
                } else {
                    self.more_error = Some(error);
                }
                cx.notify();
                return;
            }
        };
        let generation = self.generation;
        let read = self.read_shown(&query, snapshot, cx);
        if !first {
            self.loading_more = true;
        }
        self._page = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.take_page(result, first, size, base, listed_to, cx);
                }
            })
            .ok();
        }));
    }

    fn read_shown(
        &self,
        query: &BuiltQuery,
        snapshot: Option<String>,
        cx: &mut Context<Self>,
    ) -> Task<Result<ReadOutput, ReadError>> {
        let scope = self.scope.clone();
        self.session.update(cx, |session, cx| {
            session.read_scoped(scope.as_ref(), query, snapshot, cx)
        })
    }

    fn take_page(
        &mut self,
        result: Result<ReadOutput, ReadError>,
        first: bool,
        size: u32,
        base: u32,
        listed_to: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.loading_more = false;
        let output = match result {
            Ok(output) => output,
            // A commit made before a property was added: read again without it.
            Err(ReadError::Refused(refusal)) if self.read_without(refusal.historical_gap()) => {
                self.opened_at = self.first_snapshot.clone();
                self.start_reading(cx);
                return;
            }
            Err(error) => {
                if first {
                    self.first_page = Loadable::Failed(error.to_string());
                } else {
                    self.more_error = Some(error.to_string());
                }
                cx.notify();
                return;
            }
        };
        let mut page = if self.absent.is_empty() {
            node_rows(&output.rows)
        } else {
            field_rows(&output.rows)
        };
        if let Some(to) = listed_to {
            self.listed_asked = to;
        }
        match &self.ids {
            Some(ids) => {
                // Listed rows keep the order they were listed in.
                let place: HashMap<&str, usize> = ids
                    .iter()
                    .enumerate()
                    .map(|(ix, id)| (id.as_str(), ix))
                    .collect();
                page.sort_by_key(|row| place.get(row.id.as_str()).copied().unwrap_or(usize::MAX));
                if self.paging.pinned.is_none() {
                    self.paging.pinned = output.graph_commit_id.clone();
                }
                self.paging.exhausted = self.listed_asked >= ids.len();
                self.paging.page_size = size;
                self.paging.ahead = base;
            }
            None => {
                let sort_column = self.sort.as_ref().map(|sort| sort.property.clone());
                let nulls_follow = self.sort_nulls_follow();
                self.paging.accept(
                    output.graph_commit_id.as_deref(),
                    &page,
                    size,
                    base,
                    sort_column.as_deref(),
                    nulls_follow,
                );
            }
        }
        // A row the branch removed is shown first already; it is not read twice. Only such a
        // row can be: the check costs what the branch removed, never the rows read.
        let before = self.rows.len();
        let fresh: Vec<Row> = page
            .into_iter()
            .filter(|row| {
                !(self.is_removed(&row.id) && self.rows.iter().any(|shown| shown.id == row.id))
            })
            .collect();
        self.rows.extend(fresh);
        let added = self.rows.len() > before;
        if first {
            self.first_page = Loadable::Loaded(());
            self.compare_head(cx);
            self.read_count(cx);
            // A diff read before the pin was known, for another commit, is read again at it.
            if !self.diff_pending && self.diff.is_some() && !self.diff_matches_pin() {
                self.diff = None;
                self.read_diff(cx);
            }
            self.put_removed_first();
            cx.emit(ItemEvent::UpdateTab);
        }
        self.count_listed();
        self.find_cursor_row();
        // A page that showed no row and is not the last reads on at once: sorted, the rows with
        // a value ran out and those without one are next; listed, its rows are gone. The cards
        // drawn ask for nothing while there are none.
        if !added && !self.paging.exhausted {
            let pin = self.paging.pinned.clone();
            self.read_page(pin, false, cx);
        } else {
            self.want_more(cx);
        }
        self.read_covers(cx);
        cx.notify();
    }

    /// A listed set read whole counts the rows it shows: those gone at this commit are not in
    /// it, and those the branch removed are.
    fn count_listed(&mut self) {
        if self.ids.is_some() && self.paging.exhausted {
            self.count = Loadable::Loaded(self.rows.len() as i64);
        }
    }

    /// Whether a read failed that [`Retry`] reads again: the first page, or the next.
    fn failed(&self) -> bool {
        matches!(self.first_page, Loadable::Failed(_)) || self.more_error.is_some()
    }

    /// Retry, from the body, the status bar or its key: what failed is read again at the commit
    /// it was asked at. A first page that failed (a filter or an order changed, or the tab
    /// opened) is read again at its reading's first snapshot, the pin of a read again, so a tab
    /// that follows its branch does not move to a newer head (constitution II); Refresh is what
    /// moves it there. A later page is read again at the pin ([`Self::retry_page`]).
    pub(crate) fn retry(&mut self, cx: &mut Context<Self>) {
        if matches!(self.first_page, Loadable::Failed(_)) {
            self.first_page = Loadable::Loading;
            let snapshot = self.first_snapshot.clone();
            self.read_page(snapshot, true, cx);
            cx.notify();
        } else if self.more_error.is_some() {
            self.retry_page(cx);
        }
    }

    /// Reads the page that failed again, at the pin: the same rows, listed or keyset.
    pub(crate) fn retry_page(&mut self, cx: &mut Context<Self>) {
        self.more_error = None;
        let pin = self.paging.pinned.clone();
        self.read_page(pin, false, cx);
        cx.notify();
    }

    /// Puts the cursor on the row it was asked to open at (the table's cursor row, or the
    /// cursor's before a read again) once that row is read; meanwhile there is none, and pages
    /// are read on to find it. Once the set is read whole without it, the first card.
    fn find_cursor_row(&mut self) {
        // With no row to open at, the cursor is the first card, once there is one
        // (`settle_cursor`): never a row that may have none.
        let Some(id) = self.select_on_load.clone() else {
            self.place_known();
            return;
        };
        if let Some(row) = self.rows.iter().position(|row| row.id == id) {
            self.cursor = Some(row);
            self.select_on_load = None;
            self.scroll_owed = true;
        } else if self.paging.exhausted && !self.diff_pending {
            self.select_on_load = None;
        }
        self.place_known();
    }

    /// Notes a property the commit read does not hold under its current name, so the rows are
    /// read again without it; false when the refusal names no new property of the type. Once
    /// per property, so the reads end.
    fn read_without(&mut self, gap: Option<HistoricalGap>) -> bool {
        let Some(HistoricalGap::Property {
            owner,
            property,
            then,
        }) = gap
        else {
            return false;
        };
        let known = self
            .schema
            .as_ref()
            .and_then(|schema| schema.node(&self.type_name))
            .is_some_and(|node| node.property(&property).is_some());
        if owner != self.type_name || !known || self.absent.contains_key(&property) {
            return false;
        }
        self.absent.insert(property, then);
        true
    }

    fn sort_nulls_follow(&self) -> bool {
        self.at_commit.is_some()
            || self
                .sort
                .as_ref()
                .and_then(|sort| {
                    self.schema
                        .as_ref()?
                        .node(&self.type_name)?
                        .property(&sort.property)
                        .cloned()
                })
                .is_none_or(|property| property.nullable)
    }

    /// Reads the next page once the cards laid out come within a page of the last row read.
    fn want_more(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.first_page, Loadable::Loaded(())) || self.more_error.is_some() {
            return;
        }
        if self.stalled() && self.select_on_load.is_none() {
            return;
        }
        // The rows the cards laid out reach, and, while cards are placed only once measured,
        // those measured ahead of the last placed one.
        let ahead = match self.ahead_rows() {
            0 => 0,
            rows => self.masonry.placed() + rows,
        };
        let wanted = self.laid_out().last().map_or(0, |row| row + 1).max(ahead);
        // The row the cursor opens at is not read yet: the pages are read on to it.
        let finding = self.select_on_load.is_some() && !self.loading_more && !self.paging.exhausted;
        if finding
            || self
                .paging
                .wants_more(self.rows.len(), wanted, self.loading_more)
        {
            let pin = self.paging.pinned.clone();
            self.read_page(pin, false, cx);
        }
    }

    /// The count of the set at the pin: what the session counted, or one read; a listed set is
    /// as long as its list.
    fn read_count(&mut self, cx: &mut Context<Self>) {
        if let Some(ids) = &self.ids {
            self.count = Loadable::Loaded(ids.len() as i64);
            return;
        }
        if self.paging.exhausted {
            self.count = Loadable::Loaded(self.rows.len() as i64);
            return;
        }
        let filters = self.resolved_filters();
        let Some(query) = self
            .schema
            .as_ref()
            .and_then(|schema| builder::node_count(schema, &self.type_name, &filters).ok())
        else {
            return;
        };
        let generation = self.generation;
        self.count = Loadable::Loading;
        let read = self.read_shown(&query, self.paging.pinned.clone(), cx);
        self._count = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.count = match result {
                    Ok(output) => builder::count_of(&output.rows)
                        .map_or_else(|| Loadable::Failed("No count".into()), Loadable::Loaded),
                    Err(error) => Loadable::Failed(error.to_string()),
                };
                cx.notify();
            })
            .ok();
        }));
    }

    /// What the branch changed in the type, against its target (spec 033), read as the table
    /// reads it: on a branch other than the target, following it, at the commit the cards show
    /// (the pin, or the snapshot the first page is asked at). A diff that lands for another
    /// commit than the first page's (the page was read at the head, which moved meanwhile) is
    /// read again at the pin, and nothing is placed until it is ([`Self::diff_matches_pin`]).
    /// One that cannot be read leaves the cards unmarked and the toolbar says so.
    fn read_diff(&mut self, cx: &mut Context<Self>) {
        self._diff = None;
        if self.branch == TARGET || self.at_commit.is_some() {
            return;
        }
        let (session, branch, type_name) = (
            self.session.clone(),
            self.branch.clone(),
            self.type_name.clone(),
        );
        let at = self
            .paging
            .pinned
            .clone()
            .or_else(|| self.first_snapshot.clone());
        let generation = self.generation;
        self.diff_pending = true;
        self.diff_error = None;
        self._diff = Some(cx.spawn(async move |this, cx| {
            let changes = crate::table::read_branch_diff_at(&session, &branch, at, cx).await;
            let changes = match changes {
                Ok(changes) => changes,
                Err(error) => {
                    // Unread, the cards are placed unmarked, and the toolbar says why.
                    this.update(cx, |this, cx| {
                        if this.generation == generation {
                            this.diff_pending = false;
                            this.diff_error = Some(error);
                            this.find_cursor_row();
                            this.want_more(cx);
                            this.read_covers(cx);
                            cx.notify();
                        }
                    })
                    .ok();
                    return;
                }
            };
            let folded = changes.folded;
            let diff =
                cx.background_executor()
                    .spawn(async move {
                        BranchDiff::of(&folded, graph_store::EntityKind::Node, &type_name)
                    })
                    .await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.diff = Some(Arc::new(diff));
                this.diff_base = Some(changes.base);
                this.diff_at = Some(changes.at);
                if !this.diff_matches_pin() {
                    this.read_diff(cx);
                    return;
                }
                this.diff_pending = false;
                this.put_removed_first();
                this.count_listed();
                this.find_cursor_row();
                this.want_more(cx);
                this.read_covers(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Whether the diff held describes the commit the cards show: true until the first page
    /// has set the pin, which is what a diff is checked against.
    fn diff_matches_pin(&self) -> bool {
        match (&self.diff_at, &self.paging.pinned) {
            (Some(at), Some(pin)) => at == pin,
            _ => true,
        }
    }

    /// Puts the rows the branch removed first, once the first page and the diff are both in:
    /// before any card is placed ([`Self::diff_pending`]), so none moves for them.
    fn put_removed_first(&mut self) {
        let (Some(diff), Loadable::Loaded(())) = (self.diff.clone(), &self.first_page) else {
            return;
        };
        let shown: HashSet<&str> = self.rows.iter().map(|row| row.id.as_str()).collect();
        // Cards of listed rows show the listed ones the branch removed, in their order.
        let listed: Option<HashMap<&str, usize>> = self.ids.as_ref().map(|ids| {
            ids.iter()
                .enumerate()
                .map(|(ix, id)| (id.as_str(), ix))
                .collect()
        });
        let mut placed: Vec<Row> = diff
            .removed()
            .iter()
            .filter(|row| !shown.contains(row.id.as_str()))
            .filter(|row| {
                listed
                    .as_ref()
                    .is_none_or(|ids| ids.contains_key(row.id.as_str()))
            })
            .cloned()
            .collect();
        if let Some(listed) = &listed {
            placed.sort_by_key(|row| listed.get(row.id.as_str()).copied());
        }
        if placed.is_empty() {
            return;
        }
        let moved = placed.len();
        self.rows.splice(0..0, placed);
        // The cursor stays on its row, which moves on by the rows put before it.
        self.cursor = self.cursor.map(|cursor| cursor + moved);
        self.pick_anchor = self.pick_anchor.map(|anchor| anchor + moved);
    }

    fn change_of(&self, id: &str) -> Option<NetChange> {
        self.diff.as_ref()?.mark(id).map(|mark| mark.net)
    }

    fn is_removed(&self, id: &str) -> bool {
        self.change_of(id) == Some(NetChange::Removed)
    }

    /// Whether the branch changed the file the cards show as their cover in row `id`.
    fn file_changed(&self, id: &str) -> bool {
        let Some(property) = &self.cover else {
            return false;
        };
        self.diff
            .as_ref()
            .and_then(|diff| diff.mark(id))
            .is_some_and(|mark| mark.changed.contains(property))
    }

    /// Offers Refresh once the branch's head is past the pin.
    fn compare_head(&mut self, cx: &App) {
        if self.at_commit.is_some() {
            return;
        }
        let head = self.session.read(cx).head(&self.branch).map(str::to_owned);
        self.newer = head.is_some() && head != self.paging.pinned;
    }

    fn on_session_event(
        &mut self,
        _: &Entity<GraphSession>,
        event: &SessionEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SessionEvent::SchemaChanged if self.schema.is_none() => self.read_from_start(cx),
            SessionEvent::SchemaChanged | SessionEvent::SchemaMoved => {
                self.newer = true;
                cx.notify();
            }
            // The window moved to another branch: cards that follow their branch read it.
            SessionEvent::BranchChanged if self.at_commit.is_none() => {
                self.branch = self.session.read(cx).branch.clone();
                let branch = self.branch.clone();
                self.scope = Some(self.session.update(cx, |session, _| {
                    session.read_scope(&branch, graph_store::ledger::ReadView::Cards)
                }));
                self._head_watch = Some(
                    self.session
                        .update(cx, |session, cx| session.watch_head(&branch, cx)),
                );
                self.read_from_start(cx);
            }
            SessionEvent::HeadMoved { branch, head }
                if *branch == self.branch && self.at_commit.is_none() =>
            {
                let newer = self.paging.pinned.as_deref().is_some_and(|pin| pin != head);
                if newer != self.newer {
                    self.newer = newer;
                    cx.notify();
                }
            }
            // A new token may see less: what was read under the old one is read again.
            SessionEvent::CredentialChanged => {
                self.opened_at = self.paging.pinned.clone();
                self.read_from_start(cx);
            }
            _ => {}
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        // What the last schema left out is said once; this read says it again if it still does.
        self.lost.clear();
        self.read_from_start(cx);
    }

    // ---- filters and order ----

    /// The set in words, as the tab names it and a view opened from it is told: a listed set
    /// as it was named when it opened, else its type and the filters it has now ("Note",
    /// "Note, design").
    fn words(&self) -> String {
        if self.ids.is_some() {
            return self.title.clone();
        }
        crate::model::set_title(
            &self.type_name,
            &crate::model::filters_summary(&self.filters),
        )
    }

    /// Takes the schema as the session has it now: the type's columns, what the Filter menu
    /// offers, and the filters and the order it can still read under. A filter that tests what
    /// the schema no longer has is left out, by the table's test ([`filter_stands`]), and said
    /// ([`Self::lost`]). An order by a property that is gone or cannot order rows is left out
    /// unsaid, as the table leaves it out.
    fn take_schema(&mut self) {
        let Some(schema) = self.schema.clone() else {
            return;
        };
        let Some(node) = schema.node(&self.type_name) else {
            // The read says the type is gone; nothing can be filtered meanwhile.
            self.all_columns.clear();
            self.bar_mut().clear_choices();
            return;
        };
        self.all_columns = node_columns(node, schema.relationships_of(&self.type_name));
        self.rebuild_filter_choices();
        let names: HashSet<&str> = self.all_columns.iter().map(|c| c.key.as_str()).collect();
        let (kept, lost): (Vec<Filter>, Vec<Filter>) = std::mem::take(&mut self.filters)
            .into_iter()
            .partition(|filter| filter_stands(&schema, &self.type_name, &names, filter));
        if !lost.is_empty() {
            // A draft over a filter that is gone would put it back.
            self.bar_mut().draft = None;
            self.lost = lost
                .iter()
                .map(|filter| crate::model::filter_parts(filter).0)
                .collect();
        }
        self.filters = kept;
        if self
            .sort
            .as_ref()
            .is_some_and(|sort| !crate::model::can_sort_by(&self.all_columns, sort))
        {
            self.sort = None;
        }
    }

    /// A filter, the order or the listed set changed: reads the set again from its first page
    /// at the commit the tab shows, its pin (constitution II), and not at the head. The cursor
    /// goes to the first card. The picks stay, by id, as a table's selection does through a
    /// filter change; the card a range of picks starts from is a place in the old order, and
    /// goes. Covers read at this commit are kept.
    fn read_again(&mut self, cx: &mut Context<Self>) {
        if self.schema.is_none() {
            return;
        }
        let pin = self
            .paging
            .pinned
            .clone()
            .or_else(|| self.first_snapshot.clone());
        self.generation += 1;
        // A read the commit refuses for a property it lacks starts again, at this commit too.
        self.first_snapshot = pin.clone();
        self.cursor = None;
        self.select_on_load = None;
        self.scroll_owed = false;
        self.pick_anchor = None;
        self.rows.clear();
        self.clear_layout();
        self.field_text.borrow_mut().clear();
        self.paging.restart();
        self.listed_asked = 0;
        self.first_page = Loadable::Loading;
        self.loading_more = false;
        self.more_error = None;
        self.count = Loadable::NotLoaded;
        self._count = None;
        // The reads out are for cards that may not be shown again; what has landed stands.
        self.cover_tasks.clear();
        self.cover_queue.clear();
        for cover in self.covers.values_mut() {
            if matches!(cover.look, Loadable::Loading) {
                cover.look = Loadable::NotLoaded;
            }
        }
        self.span_read = None;
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.resolve_presets_now();
        self.read_page(pin, true, cx);
        // A diff still being read was for the reads before: it is asked for again.
        if self.diff_pending {
            self.read_diff(cx);
        }
        cx.notify();
    }

    /// The person changed what the tab shows: its title and its key follow, and a preview tab
    /// is kept ([`studio_workspace::Workspace::keep_tab`]).
    fn person_changed(&mut self, cx: &mut Context<Self>) {
        self.changed = true;
        self.keep_tab(cx);
        cx.emit(ItemEvent::UpdateTab);
    }

    /// Orders the rows by `sort`, or by their ids with `None`, and reads them again at the pin.
    /// An order the type's columns cannot give is left as it is.
    pub(crate) fn set_sort(&mut self, sort: Option<Sort>, cx: &mut Context<Self>) {
        let allowed = sort
            .as_ref()
            .is_none_or(|sort| crate::model::can_sort_by(&self.all_columns, sort));
        if !allowed || sort == self.sort || self.ids.is_some() {
            return;
        }
        self.sort = sort;
        self.read_again(cx);
        self.person_changed(cx);
    }

    /// Lets the listed rows go: the tab shows the type's rows, with no filter, at the commit it
    /// shows, and its filters and order can be set.
    pub(crate) fn clear_listed(&mut self, cx: &mut Context<Self>) {
        if self.ids.take().is_none() {
            return;
        }
        self.bar_mut().draft = None;
        self.filters.clear();
        self.sort = None;
        self.read_again(cx);
        self.person_changed(cx);
    }

    /// Why the Filters and Sort chips are off, when they are: the tab holds listed rows.
    fn listed_note(&self) -> Option<String> {
        let ids = self.ids.as_ref()?;
        Some(format!(
            "Showing {}. Clear the pill to filter {}",
            plural(ids.len(), "selected row", "selected rows"),
            self.type_name
        ))
    }

    // ---- cards and their covers ----

    /// The columns for the width last laid out and the card size.
    fn columns(&self) -> (usize, f32) {
        let width = self.width.get();
        let width = if width > 0. {
            width
        } else {
            studio_ui::ds::size::WINDOW_WIDTH - studio_ui::ds::size::SIDEBAR_WIDTH
        };
        columns_of(width, self.format.size)
    }

    /// How many rows are decided, placed as cards or left out: rows `0..placed()`. None until
    /// the first page is in, and on a branch its diff with it, since the rows it removed go
    /// first.
    #[cfg(test)]
    fn placed(&self) -> usize {
        self.masonry.placed()
    }

    /// How tall a card of the format is in a box of one shape, at the width laid out: every
    /// card's height while covers are of one shape.
    #[cfg(test)]
    fn card_height_now(&self) -> f32 {
        self.height_of(self.masonry.width(), None)
    }

    /// The cards laid out, and those in view, as the rows from the first to the last: what a
    /// grid's are, where every card is placed.
    #[cfg(test)]
    fn laid_out_range(&self) -> Range<usize> {
        let rows = self.laid_out();
        rows.first().map_or(0..0, |&first| {
            first..rows.last().map_or(first, |&last| last + 1)
        })
    }

    #[cfg(test)]
    fn shown_range(&self) -> Range<usize> {
        let rows = self.masonry.meeting(self.span.clone());
        rows.first().map_or(0..0, |&first| {
            first..rows.last().map_or(first, |&last| last + 1)
        })
    }

    /// Whether row `ix` has a card: a row the format leaves out (no file, while those are
    /// hidden) is neither moved to nor picked.
    fn is_shown(&self, ix: usize) -> bool {
        self.masonry.place_of(ix).is_some()
    }

    /// Whether the cover's file must be measured before a card is placed: its shape, in a
    /// picture's shape, or whether it has a file at all, while the cards of rows without one
    /// are hidden. A card of one shape that shows every row is placed at once, unread.
    fn measures(&self) -> bool {
        self.cover.is_some() && (self.shape == CoverShape::Picture || self.shows != Scope::All)
    }

    /// How tall card `row` is, `width` wide, its cover `measured` as it was where its shape
    /// matters: the format's fields and cover, the cover a box of one shape, or the picture's.
    fn height_of(&self, width: f32, measured: Option<Measured>) -> f32 {
        let ratio = self.cover.as_ref().map(|_| match (self.shape, measured) {
            (CoverShape::Picture, Some(measured)) => {
                measured.shape.clamp(masonry::MIN_RATIO, masonry::MAX_RATIO)
            }
            _ => COVER_RATIO,
        });
        card_height(width, ratio, self.fields.len())
    }

    /// What row `row` takes in the columns, once what it needs is known: a card of its height,
    /// or no place when the format leaves out a row without a file.
    fn fit_of(&self, row: usize) -> Option<Fit> {
        let width = self.masonry.width();
        if !self.measures() {
            return Some(Fit::Card(self.height_of(width, None)));
        }
        let measured = self.measured(row)?;
        Some(if self.shows.shows(measured.class) {
            Fit::Card(self.height_of(width, Some(measured)))
        } else {
            Fit::Skip
        })
    }

    /// What is known of row `row`'s cover: its class and its picture's shape.
    fn measured(&self, row: usize) -> Option<Measured> {
        let property = self.cover.as_ref()?;
        let id = &self.rows.get(row)?.id;
        self.covers.get(&(id.clone(), property.clone()))?.fit
    }

    /// Whether row `row` has no file to show, as far as is known.
    fn is_without_file(&self, row: usize) -> bool {
        self.measured(row)
            .is_some_and(|measured| measured.class == tile::Class::Absent)
    }

    /// Whether the tab stopped measuring rows: [`LOOK_RUN`] rows in a row (and what Read on
    /// added) left no card, and more rows remain. The band at the cards' end says so and
    /// offers the exits.
    fn stalled(&self) -> bool {
        self.masonry.skip_run() >= LOOK_RUN + self.look_more
            && (self.masonry.placed() < self.rows.len() || !self.paging.exhausted)
    }

    /// Read on: one more run of rows without a card.
    pub(crate) fn look_on(&mut self, cx: &mut Context<Self>) {
        self.look_more += LOOK_RUN;
        self.want_more(cx);
        self.read_covers(cx);
        cx.notify();
    }

    /// Lays the cards out again for the width, the card size and the format, from what is
    /// known: no read. `always` empties the columns even when they fit (a read from the start,
    /// another format). The card first in view keeps its place in the view.
    fn relayout(&mut self, always: bool) {
        let (columns, width) = self.columns();
        if !always && self.masonry.fits(columns, width) {
            return;
        }
        if self.scroll_anchor.is_none() {
            self.scroll_anchor = self.first_in_view();
        }
        self.masonry = Masonry::new(columns, width, space::LG);
        self.without_file = 0;
        self.place_known();
        // Other cards meet the same span now: they are asked for at the next draw.
        self.span_read = None;
    }

    /// The card whose top is first in view, and how far below the view's top it starts.
    fn first_in_view(&self) -> Option<(usize, f32)> {
        let top = self.span.start;
        let row = *self.masonry.meeting(self.span.clone()).first()?;
        let place = self.masonry.place_of(row)?;
        Some((row, place.top - top))
    }

    /// Puts the card the view held first back where it was, once it is placed again.
    fn keep_anchor(&mut self) {
        let Some((row, below)) = self.scroll_anchor else {
            return;
        };
        let Some(place) = self.masonry.place_of(row).copied() else {
            // Not placed yet; or never again (its row is left out now).
            if row < self.masonry.placed() {
                self.scroll_anchor = None;
            }
            return;
        };
        self.scroll_anchor = None;
        // The span is the cards' own, from the first line's top; the scroll area's starts
        // [`space::EDGE`] above it.
        let start = place.top - below;
        let to = (start + space::EDGE).max(0.);
        self.scroll.set_offset(point(px(0.), px(-to)));
        self.span = start..start + (self.span.end - self.span.start);
    }

    /// Places the rows whose cards are ready, in row order, up to the first that is not;
    /// nothing while the first page or the branch's diff is out, since the rows it removed go
    /// first.
    fn place_known(&mut self) -> usize {
        if self.diff_pending || !matches!(self.first_page, Loadable::Loaded(())) {
            return 0;
        }
        let from = self.masonry.placed();
        let fits: Vec<Option<Fit>> = (from..self.rows.len())
            .map(|row| self.fit_of(row))
            .collect();
        let placed = self.masonry.place_known(self.rows.len(), |row| {
            fits.get(row - from).copied().flatten()
        });
        self.without_file += (from..from + placed)
            .filter(|&row| self.is_without_file(row))
            .count();
        self.settle_cursor();
        self.drop_hidden_picks(from, from + placed);
        self.keep_anchor();
        // The card the tab opened at, once placed, is scrolled to.
        if self.scroll_owed
            && self.width.get() > 0.
            && let Some(cursor) = self.cursor.filter(|&row| self.is_shown(row))
        {
            self.scroll_owed = false;
            self.scroll_to_card(cursor);
        }
        placed
    }

    /// The one owner of "the cursor is on a card". Run whenever rows are placed, so every key,
    /// the inspector and ↵ act on what the tab shows: a cursor with no row goes to the first
    /// card the branch still has; one on a row the format left out goes to the nearest card
    /// after it, else before it; one on a row not decided yet waits. Not while the row to open
    /// at is still being looked for.
    fn settle_cursor(&mut self) {
        if self.select_on_load.is_some() {
            return;
        }
        let next = match self.cursor {
            Some(row) if row >= self.masonry.placed() || self.is_shown(row) => return,
            Some(row) => match self.masonry.next_shown(row) {
                Some(next) => Some(next),
                // Rows after it are still being measured: the nearest card after may be one.
                None if self.stalled() || self.is_decided_to_the_end() => {
                    self.masonry.prev_shown(row)
                }
                None => return,
            },
            // The first card a row can be read from: rows the branch removed come first and
            // have no inspector.
            None => (0..self.masonry.placed())
                .find(|&row| self.is_shown(row) && !self.is_removed(&self.rows[row].id))
                .or_else(|| self.masonry.first()),
        };
        if next != self.cursor {
            self.cursor = next;
        }
    }

    /// Whether every row of the set is read and decided.
    fn is_decided_to_the_end(&self) -> bool {
        self.paging.exhausted && self.masonry.placed() >= self.rows.len()
    }

    /// Takes a pick out when its row, decided now (`from..to`), has no card (the format left it
    /// out): a pick is of what is shown. Only the rows just decided are looked at, so a long
    /// tab costs what a landing placed, not what is placed.
    fn drop_hidden_picks(&mut self, from: usize, to: usize) {
        if self.picks.is_empty() || from >= to {
            return;
        }
        let hidden: Vec<&str> = (from..to.min(self.rows.len()))
            .filter(|&ix| !self.is_shown(ix))
            .map(|ix| self.rows[ix].id.as_str())
            .collect();
        if hidden.is_empty() {
            return;
        }
        self.picks.retain(|id| !hidden.contains(&id.as_str()));
        if self
            .pick_anchor
            .is_some_and(|ix| (from..to).contains(&ix) && !self.is_shown(ix))
        {
            self.pick_anchor = None;
        }
    }

    /// How many rows below the last placed one are measured ahead: a screen's worth of square
    /// cards and a line more, while the shortest column ends within a screen of the view's
    /// bottom. None while nothing needs measuring, or the tab stopped.
    fn ahead_rows(&self) -> usize {
        if !self.measures() || self.stalled() {
            return 0;
        }
        let screen = self.screen_height();
        if self.masonry.placed() > 0 && self.masonry.shortest() > self.span.end + screen {
            return 0;
        }
        let columns = self.masonry.columns();
        let lines = (screen / self.masonry.width().max(1.)).ceil() as usize;
        columns * (lines + 1)
    }

    /// The cards a frame lays out: those meeting the view and half a screen either side, so a
    /// scroll shows them drawn. None before the view is drawn.
    fn laid_out(&self) -> Vec<usize> {
        let screen = self.span.end - self.span.start;
        if screen <= 0. {
            return Vec::new();
        }
        self.masonry
            .meeting((self.span.start - screen / 2.)..(self.span.end + screen / 2.))
    }

    /// The height of the view, as last measured.
    fn screen_height(&self) -> f32 {
        match self.height.get() {
            measured if measured > 0. => measured,
            _ => studio_ui::ds::size::WINDOW_HEIGHT,
        }
    }

    /// The commit a row's file is read at: where it last was for a row the branch removed, else
    /// the pin.
    fn commit_of(&self, id: &str) -> Option<String> {
        if self.is_removed(id) {
            return self.diff_base.clone();
        }
        self.paging.pinned.clone()
    }

    /// The view showed `span` of the cards: the next page is read when the rows needed below
    /// near the end of those read, and the covers once scrolling rests. The covers of the
    /// cards laid out are stamped with this frame, and what the tab holds is published.
    fn saw(&mut self, span: Range<f32>, cx: &mut Context<Self>) {
        self.span = span.clone();
        self.frame += 1;
        if !self.holders.is_empty()
            && let Some(property) = self.cover.clone()
        {
            for row in self.laid_out() {
                let key = (self.rows[row].id.clone(), property.clone());
                if let Some(cover) = self.covers.get_mut(&key) {
                    cover.drawn = self.frame;
                }
            }
        }
        self.peak_held = self.peak_held.max(self.held);
        cx.set_global(CardsStats {
            rows: self.rows.len(),
            placed: self.masonry.placed(),
            covers: self.covers.len(),
            held: self.held,
            peak_held: self.peak_held,
            reads_in_flight: self.cover_tasks.len(),
            peak_reads_in_flight: self.peak_reads,
            reads_started: self.reads_started,
            reads_dropped: self.reads_dropped,
            stalled: self.stalled(),
            columns: self.masonry.columns(),
            content_height: self.masonry.height(),
            shortest: self.masonry.shortest(),
            screen: self.screen_height(),
            exhausted: self.paging.exhausted,
            peak_decode_pixels: self.budget.peak(),
        });
        self.want_more(cx);
        let key = (
            span.start.round() as i32,
            span.end.round() as i32,
            self.width.get().round() as i32,
        );
        // With no cover and no relationship field a screen of cards costs no read.
        if self.span_read == Some(key) || (self.cover.is_none() && !self.shows_relationships()) {
            return;
        }
        self.span_read = Some(key);
        self._read_wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(READ_AFTER).await;
            this.update(cx, |this, cx| this.read_covers(cx)).ok();
        }));
    }

    /// What the view wants read: the covers of the cards it shows, in row order, then those of
    /// the cards laid out below it and above it; then, where a card is placed only once its
    /// cover is measured, the shapes of the rows a screen below the last placed one.
    fn wanted(&self) -> Vec<(CoverKey, Want)> {
        let Some(property) = &self.cover else {
            return Vec::new();
        };
        let key = |row: usize| (self.rows[row].id.clone(), property.clone());
        let near = self.laid_out();
        let shown: HashSet<usize> = self
            .masonry
            .meeting(self.span.clone())
            .into_iter()
            .collect();
        let first_shown = near.iter().position(|row| shown.contains(row));
        let mut wanted: Vec<(CoverKey, Want)> = match first_shown {
            // Those shown, then those below, then those above.
            Some(at) => near[at..]
                .iter()
                .chain(&near[..at])
                .map(|&row| (key(row), Want::Preview))
                .collect(),
            None => near.iter().map(|&row| (key(row), Want::Preview)).collect(),
        };
        let from = self.masonry.placed();
        // The cursor's row, not placed yet (the row the tab opened at), is measured to as
        // well: every row before it is placed first.
        let to_cursor = self
            .cursor
            .filter(|_| self.scroll_owed && self.measures())
            .map_or(0, |cursor| cursor + 1);
        let to = (from + self.ahead_rows())
            .max(to_cursor)
            .min(self.rows.len());
        wanted.extend((from..to).map(|row| (key(row), Want::Shape)));
        wanted
    }

    /// Whether a cover still needs what `want` asks.
    fn needs(&self, key: &CoverKey, want: Want) -> bool {
        match self.covers.get(key) {
            None => true,
            Some(cover) if matches!(cover.meta, Loadable::Failed(_)) => false,
            Some(cover) => match want {
                Want::Shape => cover.fit.is_none(),
                Want::Preview => !matches!(cover.look, Loadable::Loaded(_) | Loadable::Failed(_)),
            },
        }
    }

    /// Reads what the view wants, the covers shown first. A preview's read out for a card no
    /// longer laid out is dropped, which stops its request, and asked again when the card
    /// comes back; a read out for a shape finishes, and its preview is asked after when it is
    /// shown.
    pub(crate) fn read_covers(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<(CoverKey, Want)> = self
            .wanted()
            .into_iter()
            .filter(|(key, want)| self.needs(key, *want))
            .collect();
        let wants: HashSet<&CoverKey> = wanted.iter().map(|(key, _)| key).collect();
        // A shape's read out is let finish: one bounded read, wanted again as soon as the
        // columns reach its row, and dropped it would be sent twice.
        let gone: Vec<CoverKey> = self
            .cover_tasks
            .iter()
            .filter(|(key, (want, _))| *want == Want::Preview && !wants.contains(key))
            .map(|(key, _)| key.clone())
            .collect();
        for key in gone {
            self.reads_dropped += 1;
            self.cover_tasks.remove(&key);
            if let Some(cover) = self.covers.get_mut(&key) {
                if matches!(cover.meta, Loadable::Loading) {
                    cover.meta = Loadable::NotLoaded;
                }
                if matches!(cover.look, Loadable::Loading) {
                    cover.look = Loadable::NotLoaded;
                }
            }
        }
        self.cover_queue = wanted.into_iter().collect();
        self.read_queued(cx);
        self.read_relationship_fields(cx);
    }

    /// Why a relationship field of the cards laid out could not be read, for the status bar:
    /// the first such field and its error. `None` while every one shown was read or waits.
    fn relations_failed(&self) -> Option<String> {
        let fields: Vec<&CardField> = self
            .fields
            .iter()
            .filter(|field| field.relationship().is_some())
            .collect();
        if fields.is_empty() {
            return None;
        }
        self.laid_out().into_iter().find_map(|row| {
            let id = &self.rows[row].id;
            fields.iter().find_map(|field| {
                let error = self.relations.get(id, &field.name)?.count.as_ref().err()?;
                Some(format!(
                    "{} could not be read, so its cards show ?: {error}",
                    field.title
                ))
            })
        })
    }

    /// Whether the format shows a relationship as a field.
    fn shows_relationships(&self) -> bool {
        self.fields
            .iter()
            .any(|field| field.relationship().is_some())
    }

    /// Reads the relationship fields of the cards laid out, as the covers are: only for the
    /// relationships the format shows, only for the cards near the view, a hundred rows a
    /// read ([`RelationHost::read_relations_of`]), at the commit the rows were read at. A row
    /// asked for at this commit is not asked for again, whatever the filters and the order
    /// become. A row the branch removed is no row at this commit: its line stays empty.
    fn read_relationship_fields(&mut self, cx: &mut Context<Self>) {
        let groups: Vec<RelationshipGroup> = self
            .fields
            .iter()
            .filter_map(CardField::relationship)
            .cloned()
            .collect();
        if groups.is_empty() {
            return;
        }
        let near = self.laid_out();
        // The cards' rows; which of them still need a read is the reads' own test
        // (`Relations::pending`).
        let ids: Vec<String> = near
            .iter()
            .map(|&row| &self.rows[row])
            .filter(|row| !self.is_removed(&row.id))
            .map(|row| row.id.clone())
            .collect();
        for group in groups {
            self.read_relations_of(&group, &ids, cx);
        }
    }

    fn read_queued(&mut self, cx: &mut Context<Self>) {
        while self.cover_tasks.len() < READS_AT_ONCE {
            let Some((key, want)) = self.cover_queue.pop_front() else {
                break;
            };
            if self.cover_tasks.contains_key(&key) || !self.needs(&key, want) {
                continue;
            }
            let cover = self.covers.entry(key.clone()).or_default();
            if want == Want::Preview {
                cover.look = Loadable::Loading;
            }
            let task = self.read_cover(key.clone(), want, cx);
            self.cover_tasks.insert(key, (want, task));
            self.reads_started += 1;
            self.peak_reads = self.peak_reads.max(self.cover_tasks.len());
        }
    }

    /// One cover's read: what the cell holds; its first bytes, which say what the file is and
    /// its shape; and, for a card laid out, the rest of a file drawn whole, then its preview,
    /// made off the main thread within the budget of pixels decoded at once. A file whose first
    /// bytes are all of it has its preview made at once, wherever its card is.
    fn read_cover(&mut self, key: CoverKey, want: Want, cx: &mut Context<Self>) -> Task<()> {
        let cell = BlobCell {
            edge: false,
            type_name: self.type_name.clone(),
            id: key.0.clone(),
            property: key.1.clone(),
        };
        let snapshot = self.commit_of(&key.0);
        // A removed row's file is read where it last was, which is no view's commit.
        let scope = (!self.is_removed(&key.0))
            .then(|| self.scope.clone())
            .flatten();
        let (known, head) = match self.covers.get_mut(&key) {
            Some(cover) => (cover.meta.loaded().cloned(), cover.head.take()),
            None => (None, None),
        };
        if let Some(head) = &head {
            self.held = self.held.saturating_sub(head.len());
        }
        let session = self.session.downgrade();
        let generation = self.generation;
        let budget = self.budget.clone();
        cx.spawn(async move |this, cx| {
            let meta = match known {
                Some(meta) => Ok(meta),
                None => {
                    let Ok(read) = session.update(cx, |session, cx| match &scope {
                        Some(scope) => {
                            session.blob_meta_in(scope, cell.clone(), snapshot.clone(), cx)
                        }
                        None => session.blob_meta(cell.clone(), snapshot.clone(), cx),
                    }) else {
                        return;
                    };
                    read.await.map_err(|error| error.to_string())
                }
            };
            let size = match &meta {
                Ok(BlobMeta::Managed { size, .. }) if *size > 0 => Some(*size),
                _ => None,
            };
            let go_on = this
                .update(cx, |this, cx| {
                    if this.generation != generation {
                        return false;
                    }
                    let cover = this.covers.entry(key.clone()).or_default();
                    match meta {
                        Ok(meta) => {
                            if size.is_none() {
                                // No file, an empty one or a reference: said at once, as a
                                // short cover in a picture's shape.
                                cover.fit = Some(Measured {
                                    shape: tile::shape::COMPACT,
                                    class: match meta {
                                        BlobMeta::External { .. } => tile::Class::File,
                                        _ => tile::Class::Absent,
                                    },
                                });
                                cover.look = Loadable::Loaded(match meta {
                                    BlobMeta::Managed { .. } => Look::Empty,
                                    _ => Look::Icon,
                                });
                            }
                            cover.meta = Loadable::Loaded(meta);
                        }
                        Err(error) => {
                            cover.fit = Some(Measured {
                                shape: tile::shape::COMPACT,
                                class: tile::Class::File,
                            });
                            cover.meta = Loadable::Failed(error.clone());
                            cover.look = Loadable::Failed(error);
                        }
                    }
                    if size.is_none() {
                        this.cover_landed(&key, cx);
                    }
                    true
                })
                .unwrap_or(false);
            let (Some(size), true) = (size, go_on) else {
                return;
            };
            let first = match head {
                Some(head) => Ok(head),
                None => {
                    let to = size.min(FIRST_READ);
                    read_bytes(&session, &cell, &snapshot, scope.as_ref(), 0, to, cx).await
                }
            };
            let first = match first {
                Ok(first) => first,
                Err(error) => {
                    this.update(cx, |this, cx| {
                        if this.generation != generation {
                            return;
                        }
                        if let Some(cover) = this.covers.get_mut(&key) {
                            cover.fit.get_or_insert(Measured {
                                shape: tile::shape::COMPACT,
                                class: tile::Class::File,
                            });
                            cover.look = Loadable::Failed(error);
                        }
                        this.cover_landed(&key, cx);
                    })
                    .ok();
                    return;
                }
            };
            let facts = Facts::of(&first);
            let whole = first.len() as u64 >= size;
            // Measured ahead and not whole: its first bytes wait for its preview's read.
            let measured_only = want == Want::Shape && !whole;
            let stop = this
                .update(cx, |this, cx| {
                    if this.generation != generation {
                        return true;
                    }
                    let cover = this.covers.entry(key.clone()).or_default();
                    cover.facts = Some(facts);
                    cover.fit = Some(Measured {
                        shape: facts.shape(),
                        class: facts.class(),
                    });
                    if measured_only {
                        cover.head = Some(first.clone());
                        if matches!(cover.look, Loadable::Loading) {
                            cover.look = Loadable::NotLoaded;
                        }
                        this.held += first.len();
                        this.holders.insert(key.clone());
                        this.cover_landed(&key, cx);
                    }
                    measured_only
                })
                .unwrap_or(true);
            if stop {
                return;
            }
            let bytes = if !whole && tile::draws_whole(&facts, size) {
                let from = first.len() as u64;
                read_bytes(&session, &cell, &snapshot, scope.as_ref(), from, size, cx)
                    .await
                    .map(|rest| {
                        let mut bytes = first;
                        bytes.extend(rest);
                        bytes
                    })
            } else {
                Ok(first)
            };
            // A picture decodes when its pixels fit the budget beside those already decoding:
            // kept, dropped with the read if the card scrolls away while it waits.
            let _decoding = match (&bytes, tile::draws_whole(&facts, size)) {
                (Ok(_), true) => Some(budget.take(facts.decode_pixels()).await),
                _ => None,
            };
            let look = match bytes {
                Ok(bytes) => {
                    let svg = cx.update(|cx| cx.svg_renderer());
                    Ok(cx
                        .background_spawn(async move { tile::look(bytes, size, &svg) })
                        .await)
                }
                Err(error) => Err(error),
            };
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    if let Ok(Look::Image { image, .. }) = &look {
                        image.release(cx);
                    }
                    return;
                }
                if let Some(cover) = this.covers.get_mut(&key) {
                    cover.look = match look {
                        Ok(look) => {
                            this.held += look.held();
                            this.holders.insert(key.clone());
                            Loadable::Loaded(look)
                        }
                        Err(error) => Loadable::Failed(error),
                    };
                }
                this.cover_landed(&key, cx);
                this.let_go_past_cap(cx);
            })
            .ok();
        })
    }

    /// A cover's read ended: what it made known is placed, the next read starts, and the grid
    /// draws what landed [`LANDING_DELAY`] from the first landing not yet drawn, with every
    /// other that lands meanwhile.
    fn cover_landed(&mut self, key: &CoverKey, cx: &mut Context<Self>) {
        self.cover_tasks.remove(key);
        if self.place_known() > 0 {
            // The columns grew: rows further below, or covers now shown, may be wanted.
            self.want_more(cx);
            self.read_covers(cx);
        } else {
            self.read_queued(cx);
        }
        self.draw_what_landed(cx);
    }

    /// Draws the grid [`LANDING_DELAY`] from now, once, with everything that lands meanwhile:
    /// covers, and the counts and neighbours of relationship fields.
    fn draw_what_landed(&mut self, cx: &mut Context<Self>) {
        if self._landing.is_some() {
            return;
        }
        self._landing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LANDING_DELAY).await;
            this.update(cx, |this, cx| {
                this._landing = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Frees what the covers hold while they hold more than [`PREVIEWS_HELD`]: those not drawn
    /// by the last frame, the longest undrawn first (never drawn before all), so a preview of a
    /// file that is no longer the cover, or of a row the filters no longer show, goes early,
    /// and the cards laid out keep theirs. Each is read again if its card comes back. It looks
    /// only at the covers that hold bytes, so it costs what is held, never what was read.
    fn let_go_past_cap(&mut self, cx: &mut App) {
        if self.held <= PREVIEWS_HELD {
            return;
        }
        let mut held: Vec<((bool, u64), CoverKey)> = self
            .holders
            .iter()
            .filter_map(|key| {
                let cover = self.covers.get(key)?;
                let shown = self.cover.as_ref() == Some(&key.1);
                (cover.held() > 0 && !(shown && cover.drawn == self.frame))
                    .then(|| ((shown, cover.drawn), key.clone()))
            })
            .collect();
        held.sort_by_key(|(order, _)| *order);
        for (_, key) in held {
            if self.held <= PREVIEWS_HELD {
                break;
            }
            let Some(cover) = self.covers.get_mut(&key) else {
                continue;
            };
            if let Some(head) = cover.head.take() {
                self.held = self.held.saturating_sub(head.len());
            }
            if let Loadable::Loaded(look) = std::mem::replace(&mut cover.look, Loadable::NotLoaded)
            {
                self.held = self.held.saturating_sub(look.held());
                if let Look::Image { image, .. } = look {
                    image.release(cx);
                }
            }
        }
        let covers = &self.covers;
        self.holders
            .retain(|key| covers.get(key).is_some_and(|cover| cover.held() > 0));
    }

    /// Frees every preview and drops every read: a read from the start, or the tab closed.
    fn release_all(&mut self, cx: &mut App) {
        for cover in self.covers.values() {
            if let Loadable::Loaded(Look::Image { image, .. }) = &cover.look {
                image.release(cx);
            }
        }
        self.covers.clear();
        self.cover_tasks.clear();
        self.cover_queue.clear();
        self.held = 0;
        self.holders.clear();
        self.relations.clear();
    }

    // ---- the cursor and picks ----

    fn cursor_row(&self) -> Option<&Row> {
        self.rows.get(self.cursor?)
    }

    fn selected_row_id(&self) -> Option<&str> {
        self.cursor_row()
            .filter(|row| !self.is_removed(&row.id))
            .map(|row| row.id.as_str())
    }

    fn report_selection(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected_row_id().map(str::to_owned);
        if selected != self.inspected_row {
            self.inspected_row = selected;
            cx.emit(ItemEvent::Selected);
        }
    }

    /// Scrolls the least that shows card `row` whole, once it is placed; whether it scrolled.
    fn scroll_to_card(&self, row: usize) -> bool {
        let Some(place) = self.masonry.place_of(row) else {
            return false;
        };
        let height = self.screen_height();
        let top = -f32::from(self.scroll.offset().y);
        // The cards start [`space::EDGE`] down the scroll area, and end as far above its end.
        let card_top = place.top;
        let card_bottom = place.bottom() + 2. * space::EDGE;
        let to = if card_top < top {
            card_top
        } else if card_bottom > top + height {
            card_bottom - height
        } else {
            return false;
        };
        self.scroll.set_offset(point(px(0.), px(-to.max(0.))));
        true
    }

    /// Moves the cursor by an arrow ([`Masonry::step`]): ← and → to the card before or after
    /// in row order, ↑ and ↓ in its column. A cursor on a row with no card goes to the first
    /// card.
    pub(crate) fn move_cursor(&mut self, step: Step, cx: &mut Context<Self>) {
        let next = match self.cursor.filter(|&row| self.is_shown(row)) {
            None => self.masonry.first(),
            Some(row) => self.masonry.step(row, step),
        };
        if let Some(next) = next {
            self.set_cursor(next, cx);
        }
    }

    /// Puts the cursor on card `ix` and shows it whole: a key that leaves the cursor where it
    /// is (Home on the first card) still brings its card back into view.
    fn set_cursor(&mut self, ix: usize, cx: &mut Context<Self>) {
        if !self.is_shown(ix) {
            return;
        }
        let moved = self.cursor != Some(ix);
        self.cursor = Some(ix);
        self.scroll_owed = false;
        if self.scroll_to_card(ix) || moved {
            cx.notify();
        }
    }

    /// Puts the cursor on the card the pointer chose, where it is: a card partly out of view
    /// is not scrolled in, which would move the cards under the pointer between the clicks of a
    /// double click (Codex review of #171). A key's move shows the card ([`Self::set_cursor`]).
    fn point_at(&mut self, ix: usize, cx: &mut Context<Self>) {
        if !self.is_shown(ix) {
            return;
        }
        self.scroll_owed = false;
        if self.cursor != Some(ix) {
            self.cursor = Some(ix);
            cx.notify();
        }
    }

    fn move_to_start(&mut self, cx: &mut Context<Self>) {
        if let Some(first) = self.masonry.first() {
            self.set_cursor(first, cx);
        }
    }

    fn move_to_end(&mut self, cx: &mut Context<Self>) {
        if let Some(last) = self.masonry.last() {
            self.set_cursor(last, cx);
        }
    }

    /// Picks the card at `ix`, or takes it out; with `range`, picks from the last card picked.
    /// A row the branch removed, or one with no card, is not picked.
    fn pick(&mut self, ix: usize, range: bool, cx: &mut Context<Self>) {
        let Some(id) = self.rows.get(ix).map(|row| row.id.clone()) else {
            return;
        };
        if self.is_removed(&id) || !self.is_shown(ix) {
            return;
        }
        match self.pick_anchor.filter(|_| range) {
            Some(anchor) => {
                for ix in anchor.min(ix)..=anchor.max(ix).min(self.rows.len() - 1) {
                    let id = self.rows[ix].id.clone();
                    if !self.is_removed(&id) && self.is_shown(ix) {
                        self.picks.insert(id);
                    }
                }
            }
            None => {
                if !self.picks.shift_remove(&id) {
                    self.picks.insert(id);
                }
                self.pick_anchor = Some(ix);
            }
        }
        cx.notify();
    }

    fn pick_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(ix, row)| self.is_shown(*ix) && !self.is_removed(&row.id))
            .map(|(_, row)| row.id.clone())
            .collect();
        self.picks.extend(ids);
        cx.notify();
    }

    /// Esc: leaves the sentence field and clears what it said; else closes the filter being
    /// written; else takes every pick out.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.leave_words(window, cx) {
            return;
        }
        if self.bar().draft.is_some() {
            self.cancel_filter_draft(window, cx);
            return;
        }
        if self.picks.is_empty() {
            return;
        }
        self.picks.clear();
        self.pick_anchor = None;
        cx.notify();
    }

    fn copy_ids(&self, cx: &mut App) {
        let ids: Vec<&str> = if self.picks.is_empty() {
            self.selected_row_id().into_iter().collect()
        } else {
            self.picks.iter().map(String::as_str).collect()
        };
        if !ids.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(ids.join("\n")));
        }
    }

    /// A click puts the cursor on a card, and a second opens its page, as ↵; with ⌘ it picks
    /// the card, and with ⇧ from the last card picked to it.
    fn click_card(
        &mut self,
        ix: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let modifiers = event.modifiers();
        if modifiers.secondary(cx) || modifiers.shift {
            self.pick(ix, modifiers.shift, cx);
            self.point_at(ix, cx);
            return;
        }
        self.point_at(ix, cx);
        if event.click_count() >= 2 {
            self.open_page(window, cx);
        }
    }

    /// ↵: the page of the node under the cursor.
    fn open_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected_row_id().map(str::to_owned) else {
            return;
        };
        self.keep_tab(cx);
        window.dispatch_action(
            Box::new(OpenNodePage::new(
                self.type_name.clone(),
                id,
                self.at_commit.clone(),
                false,
            )),
            cx,
        );
    }

    /// ⌥↵: the cover's file of the card under the cursor, in its Blob tab (spec 004).
    fn open_cover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(row), Some(property)) = (self.cursor_row(), self.cover.clone()) else {
            return;
        };
        let removed = self.is_removed(&row.id);
        let at_commit = self.commit_of(&row.id);
        window.dispatch_action(
            Box::new(OpenBlob {
                type_name: self.type_name.clone(),
                id: row.id.clone(),
                property,
                edge: false,
                // Held where it was read when the cards hold their commit or the row is gone
                // from the branch; else it writes on the branch, bound to the value read here.
                held: self.at_commit.is_some() || removed,
                at_commit,
            }),
            cx,
        );
    }

    /// G: a canvas walking from the cursor's node, as the strip's Canvas opens it. The workspace
    /// opens a view of the tab in front (`OpenAsCanvas`, spec 020), keeping this tab when it is
    /// the pane's preview: one way to open a view, whichever key or entry asks.
    fn show_on_canvas(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if Item::view_action(self, ViewKind::Canvas, cx).is_some() {
            window.dispatch_action(Box::new(OpenAsCanvas), cx);
        }
    }

    /// Keeps this tab when it is its pane's preview: a view opened from it must not take its
    /// place (spec 020). An event, so it is said safely from inside the workspace's update.
    fn keep_tab(&self, cx: &mut Context<Self>) {
        cx.emit(ItemEvent::Keep);
    }

    // ---- the format ----

    /// The type as a card sees it: its properties, and its relationships as a table has their
    /// columns.
    fn card_type(&self) -> Option<CardType<'_>> {
        let schema = self.schema.as_ref()?;
        Some(CardType {
            node: schema.node(&self.type_name)?,
            relationships: schema.relationships_of(&self.type_name),
        })
    }

    /// Reads the tab's format against the schema as it is: the fields a card shows and its
    /// cover, with what the type no longer has left out. The format is kept as it was written.
    fn read_format(&mut self) {
        let (face, files) = match self.card_type() {
            Some(of) => (
                card_format::face(&self.format, of),
                card_format::files(of.node),
            ),
            None => (CardFace::default(), Vec::new()),
        };
        self.fields = face.fields;
        self.cover = face.cover;
        self.shape = face.shape;
        self.shows = if face.hide_without_file {
            Scope::WithFile
        } else {
            Scope::All
        };
        self.files = files;
    }

    /// Forgets where the cards were placed: the rows are read again from the start.
    fn clear_layout(&mut self) {
        let (columns, width) = self.columns();
        self.masonry = Masonry::new(columns, width, space::LG);
        self.without_file = 0;
        self.look_more = 0;
        self.scroll_anchor = None;
    }

    /// Whether the tab shows another card than the default one: what the Fields chip's × and
    /// "Reset to the default" undo.
    fn format_changed(&self) -> bool {
        card_format::is_changed(&self.format)
    }

    /// Takes `format` as the tab's: every card is drawn again at its new height in its place,
    /// the covers of the cards laid out are read when the cover changed, and the format is
    /// kept as the type's in the settings, so the next Cards tab of the type opens the same
    /// way (spec 048, "Where it is kept"). Other tabs open keep theirs.
    fn set_format(&mut self, format: CardFormat, cx: &mut Context<Self>) {
        if self.format == format {
            return;
        }
        self.format = format;
        self.read_format();
        self.field_text.borrow_mut().clear();
        // Every card is laid out again from what is known, and the card first in view stays
        // where it was: a change that keeps the cards' places (a field moved) moves nothing,
        // and one that changes them does not jump to the cursor (constitution V). Rows left
        // out before may be shown now: the run of them is counted again.
        self.scroll_anchor = self.first_in_view();
        self.look_more = 0;
        self.relayout(true);
        // What the new card needs read, its covers and the relationships it shows, is asked
        // for by the next frame, from the places it lays out: the span read is forgotten.
        self.span_read = None;
        self.keep_format(cx);
        self.person_changed(cx);
        cx.notify();
    }

    /// Writes the tab's format as the type's, for this graph. The default card is no entry.
    fn keep_format(&self, cx: &mut Context<Self>) {
        let Some(settings) = cx.try_global::<StudioSettings>() else {
            return;
        };
        let graph = self.session.read(cx).overrides_key();
        let kept = Some(self.format.clone()).filter(|format| !format.is_default());
        if settings.card_format(&graph, &self.type_name) == kept {
            return;
        }
        let type_name = self.type_name.clone();
        studio_settings::update(cx, move |settings| {
            settings.set_card_format(&graph, &type_name, kept)
        });
    }

    /// Changes the format by `change`, which answers `None` when there is nothing to change
    /// (a field shown already, a card that is full).
    fn change_format(
        &mut self,
        change: impl FnOnce(&CardFormat, CardType<'_>) -> Option<CardFormat>,
        cx: &mut Context<Self>,
    ) {
        let Some(format) = self.card_type().and_then(|of| change(&self.format, of)) else {
            return;
        };
        self.set_format(format, cx);
    }

    /// Shows the property `name`, or the relationship whose key it is, as a card's last
    /// field; nothing past eight.
    pub(crate) fn show_field(&mut self, name: &str, cx: &mut Context<Self>) {
        self.change_format(
            |format, of| card_format::with_field_shown(format, of, name),
            cx,
        );
    }

    pub(crate) fn hide_field(&mut self, name: &str, cx: &mut Context<Self>) {
        self.change_format(
            |format, of| card_format::with_field_hidden(format, of, name),
            cx,
        );
    }

    /// Moves the field `name` up (`by` −1) or down (1) a card.
    pub(crate) fn move_field(&mut self, name: &str, by: isize, cx: &mut Context<Self>) {
        self.change_format(
            |format, of| card_format::with_field_moved(format, of, name, by),
            cx,
        );
    }

    /// Shows the file `cover` as the cards' cover, or none.
    pub(crate) fn show_cover(&mut self, cover: Option<&str>, cx: &mut Context<Self>) {
        self.change_format(
            |format, of| card_format::with_cover(format, of.node, cover),
            cx,
        );
    }

    /// F: the type's next file as the cover, then none, then the first again.
    fn show_next_cover(&mut self, cx: &mut Context<Self>) {
        self.change_format(
            |format, of| card_format::with_next_cover(format, of.node),
            cx,
        );
    }

    /// S: the cover's other shape, a box of one shape or each picture's own.
    pub(crate) fn toggle_cover_shape(&mut self, cx: &mut Context<Self>) {
        if self.cover.is_none() {
            return;
        }
        self.change_format(
            |format, of| Some(card_format::with_other_shape(format, of)),
            cx,
        );
    }

    /// W: shows the cards of rows with no file, or hides them. Placed again from the first row,
    /// from what is known: the rows measured are read no more.
    pub(crate) fn toggle_without_file(&mut self, cx: &mut Context<Self>) {
        self.change_format(
            |format, of| card_format::with_other_without_file(format, of),
            cx,
        );
    }

    /// The default card, at the size the tab has.
    pub(crate) fn reset_format(&mut self, cx: &mut Context<Self>) {
        self.set_format(card_format::reset(&self.format), cx);
    }

    /// Another card size: the columns flow again, the previews held are kept, and the covers
    /// of the cards that now meet the view are asked for at the next draw.
    fn set_size(&mut self, size: CardSize, cx: &mut Context<Self>) {
        self.set_format(
            CardFormat {
                size,
                ..self.format.clone()
            },
            cx,
        );
    }

    /// What a row's fields show, made once and kept until the set is read again, the format
    /// changes or, for a row with a date, the minute does.
    fn row_fields(&self, row: &Row) -> Rc<RowFields> {
        if let Some(made) = self
            .field_text
            .borrow()
            .get(&row.id)
            .filter(|made| self.clock.keeps(made.minute))
        {
            return made.clone();
        }
        let (shown, temporal) = fields_shown(&self.fields, row, self.clock.now);
        let made = Rc::new(RowFields {
            shown,
            minute: self.clock.stamp(temporal),
        });
        self.field_text
            .borrow_mut()
            .insert(row.id.clone(), made.clone());
        made
    }

    // ---- what it opens ----

    fn row_label(&self, row: &Row) -> Option<String> {
        let schema = self.schema.as_ref()?;
        let label = schema.node(&self.type_name)?.label_property()?;
        row.values
            .get(label)
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    fn picked_nodes(&self) -> Option<Vec<ResultNode>> {
        (!self.picks.is_empty()).then(|| {
            self.rows
                .iter()
                .filter(|row| self.picks.contains(&row.id))
                .map(|row| ResultNode {
                    type_name: self.type_name.clone(),
                    id: row.id.clone(),
                    label: self.row_label(row),
                })
                .collect()
        })
    }

    /// The tab's filters as actions and saved tabs write them; none when it has none.
    fn filters_written(&self) -> Option<Vec<studio_settings::SavedFilter>> {
        (!self.filters.is_empty()).then(|| crate::saved_filters(&self.filters))
    }

    // ---- drawing ----

    fn count_text(&self) -> String {
        let total = match &self.count {
            Loadable::Loaded(n) => Some(*n),
            _ => None,
        };
        match total {
            Some(total) if self.paging.exhausted || self.rows.len() as i64 >= total => {
                plural(total.max(0) as usize, "row", "rows")
            }
            Some(total) => format!(
                "{} of {} read",
                studio_ui::group_count(self.rows.len() as i64),
                studio_ui::group_count(total)
            ),
            None if matches!(self.count, Loadable::Loading) => "counting…".into(),
            None => plural(self.rows.len(), "row", "rows"),
        }
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus_handle.clone();
        // What the tab is, its view strip, type and counts, gives way in a tab too narrow for
        // the whole toolbar, after the sentence field, cut at its end, so the controls after it, and the chip that offers
        // newer data, stay whole and inside the tab (Codex review of #175).
        let what = h_flex()
            .debug_selector(|| "cards-what".into())
            .min_w_0()
            // Last to give way: the sentence field shrinks to its least first (its weight is
            // a thousand times this, base sizes alike).
            .flex_shrink(0.001)
            .overflow_hidden()
            .gap(px(space::CONTROLS))
            .items_center()
            .children(studio_workspace::view_strip(Item::views(self, cx), cx))
            .child(
                div()
                    .debug_selector(|| "cards-swatch".into())
                    .flex_none()
                    .child(studio_ui::kind_swatch(
                        &self.type_name,
                        false,
                        self.session.read(cx).type_tints(),
                        cx,
                    )),
            )
            .child(studio_ui::ds::toolbar_title(self.type_name.clone(), cx))
            .child(
                div()
                    .debug_selector(|| "cards-count".into())
                    .flex_none()
                    .child(studio_ui::ds::text::muted(self.count_text())),
            )
            .children(self.render_without_file(cx))
            .children(self.render_diff_counts())
            .when_some(self.at_commit.as_ref(), |bar, commit| {
                bar.child(studio_ui::ds::meta_code(
                    IconName::GitCommit,
                    format!("Read only · {}", studio_ui::short_commit_id(commit)),
                    cx,
                ))
            });
        studio_ui::ds::toolbar(cx)
            .child(what)
            .when(self.newer, |bar| {
                bar.child(
                    studio_ui::ds::button("cards-newer", "Newer data · Refresh")
                        .style(ButtonStyle::Tinted(ui::TintColor::Accent))
                        .tip(studio_ui::ds::tooltip_for_action_in(
                            "Read the branch head again",
                            &Refresh,
                            &focus,
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
            })
            .child(div().flex_1())
            // The sentence field, where the table has it; rows listed take no filter, and the
            // Filters chip beside it says why.
            .when(self.ids.is_none(), |bar| {
                bar.child(self.render_words_field(cx))
            })
            .child(
                studio_ui::ds::toolbar_actions()
                    .gap(px(space::SM))
                    .child(self.render_fields_menu(cx))
                    .child(
                        div()
                            .debug_selector(|| "cards-sort".into())
                            .child(self.render_sort_menu(cx)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "cards-filters".into())
                            .child(self.render_filters_chip(cx)),
                    )
                    .child(self.render_sizes(cx))
                    .child(
                        div().debug_selector(|| "cards-refresh".into()).child(
                            studio_ui::ds::icon_button("cards-refresh", IconName::RotateCw)
                                .tip(studio_ui::ds::tooltip_for_action_in(
                                    "Refresh", &Refresh, &focus,
                                ))
                                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                        ),
                    ),
            )
    }

    /// Whether the toolbar leaves its chips' labels out: in a tab too narrow for them all, as
    /// beside the inspector in a window of the default size. The sentence field gives way
    /// first, down to its least; then the chips are their icons, what each is set to still
    /// showing, and their tooltips name them. Not before the tab is measured.
    fn compact_toolbar(&self) -> bool {
        crate::filter_bar::compact_toolbar(self.width.get(), COMPACT_TOOLBAR_BELOW)
    }

    /// A toolbar chip's tooltip: what the chip does, after its name while its label is left out.
    fn chip_tip(&self, name: &str, about: &str) -> String {
        crate::filter_bar::chip_tip(self.compact_toolbar(), name, about)
    }

    /// The Sort chip, with the table's menu: the properties the rows can be ordered by, then
    /// the direction. Off while the tab holds listed rows, which keep the order they were
    /// listed in.
    fn render_sort_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        crate::filter_bar::sort_chip(
            self,
            crate::filter_bar::SortChip {
                prefix: "cards-",
                handle: self.sort_menu.clone(),
                current: self.sort.clone(),
                compact: self.compact_toolbar(),
                off: self.listed_note(),
                about: "Order the cards by a property",
                clear: "Stop ordering the cards: they follow their ids",
            },
            |cards, sort, cx| cards.set_sort(sort, cx),
            cx,
        )
    }

    /// The Filters chip, as the table's: a click opens a filter to write, it says how many
    /// there are, and its × clears them. Off while the tab holds listed rows.
    fn render_filters_chip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let listed = self.listed_note();
        let focus = self.focus_handle.clone();
        studio_ui::ds::control_chip(
            "cards-filter-chip",
            studio_ui::ds::chip_button(
                "cards-add-filter",
                IconName::Filter,
                "Filters",
                (!self.filters.is_empty())
                    .then(|| studio_ui::group_count(self.filters.len() as i64).into()),
            )
            .label_hidden(self.compact_toolbar())
            .disabled(listed.is_some())
            .tip(match listed {
                Some(listed) => studio_ui::ds::tooltip(self.chip_tip("Filters", &listed)),
                None => studio_ui::ds::tooltip_for_action_in(
                    self.chip_tip("Filters", "Add a filter"),
                    &AddFilter,
                    &focus,
                ),
            })
            .on_click(cx.listener(|this, _, window, cx| this.open_filter_draft(window, cx))),
        )
        .when(!self.filters.is_empty(), |chip| {
            chip.on_clear(
                "Clear the filters",
                cx.listener(|this, _, _, cx| this.clear_filters(cx)),
            )
        })
    }

    /// The rows read with no file, as a count that shows their cards or hides them (W): a
    /// count of those read so far, never a leading run of empty cards (spec 035, #188).
    fn render_without_file(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.without_file == 0 {
            return None;
        }
        let rows = plural(self.without_file, "row", "rows");
        let (label, tip) = match self.shows {
            Scope::WithFile => (
                format!("{} without a file", self.without_file),
                format!("Show the cards of the {rows} read that have no file"),
            ),
            Scope::All => (
                format!("Hide {} without a file", self.without_file),
                format!("Show only cards with a file; {rows} read have none"),
            ),
        };
        Some(
            div()
                .debug_selector(|| "cards-without-file".into())
                .child(
                    studio_ui::ds::button("cards-without-file", label)
                        .style(ButtonStyle::Subtle)
                        .tip(studio_ui::ds::tooltip_for_action(
                            tip,
                            &ToggleCardsWithoutFile,
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_without_file(cx))),
                )
                .into_any_element(),
        )
    }

    fn render_diff_counts(&self) -> Option<AnyElement> {
        if let Some(error) = &self.diff_error {
            return Some(
                div()
                    .id("cards-diff-counts")
                    .tip(studio_ui::ds::tooltip_for_action(
                        format!(
                            "What {} changed against {TARGET} could not be read, so no card is \
                             marked: {error}",
                            self.branch
                        ),
                        &Refresh,
                    ))
                    .child(studio_ui::ds::text::muted("Changes not read").color(Color::Warning))
                    .into_any_element(),
            );
        }
        let (added, changed, removed) = self.diff.as_ref()?.counts();
        if added + changed + removed == 0 {
            return None;
        }
        let tooltip = format!(
            "On {} against {TARGET}: {} added, {} changed, {} removed",
            self.branch,
            plural(added, "row", "rows"),
            plural(changed, "row", "rows"),
            plural(removed, "row", "rows"),
        );
        Some(
            div()
                .id("cards-diff-counts")
                .tip(studio_ui::ds::tooltip(tooltip))
                .child(studio_ui::change_counts(added, changed, removed))
                .into_any_element(),
        )
    }

    /// What the Fields menu lists: the fields shown, in card order; the properties that could
    /// be shown, in schema order, and after them the relationships, by their keys; the type's
    /// files and which is the cover; and whether the card is other than the default one.
    pub(crate) fn field_choices(&self) -> FieldChoices {
        let shown: Vec<String> = self.fields.iter().map(|field| field.name.clone()).collect();
        let hidden = self
            .card_type()
            .map(|of| {
                card_format::field_choices(of)
                    .into_iter()
                    .filter(|name| !shown.contains(name))
                    .collect()
            })
            .unwrap_or_default();
        FieldChoices {
            full: shown.len() >= CardFormat::MOST_FIELDS,
            shown,
            hidden,
            files: self.files.clone(),
            cover: self.cover.clone(),
            shape: self.shape,
            hide_without_file: self.shows == Scope::WithFile,
            changed: self.format_changed(),
        }
    }

    /// How the Fields menu names the type's relationships, by key: as the table titles their
    /// columns (`filedUnder →`).
    fn relationship_titles(&self) -> HashMap<String, String> {
        self.all_columns
            .iter()
            .filter(|column| column.relationship().is_some())
            .map(|column| (column.key.clone(), column.title.clone()))
            .collect()
    }

    /// The Fields chip (spec 048): what a card shows. Its menu stays open while it is used:
    /// the fields shown, each with Move up, Move down and Hide; the ones that could be shown;
    /// the cover, for a type with a file; and the way back to the default card, which the
    /// chip's × is too.
    fn render_fields_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cards = cx.entity().downgrade();
        let open = self.fields_menu.is_deployed();
        let changed = self.format_changed();
        let shown = self.fields.len();
        let menu = PopoverMenu::new("cards-fields-menu")
            .anchor(gpui::Anchor::TopRight)
            .with_handle(self.fields_menu.clone())
            .trigger(
                studio_ui::ds::chip_button(
                    "cards-fields",
                    IconName::Eye,
                    "Fields",
                    changed.then(|| format!("{shown} shown").into()),
                )
                .label_hidden(self.compact_toolbar())
                .when(!open, |button| {
                    button.tip(studio_ui::ds::tooltip(self.chip_tip(
                        "Fields",
                        "Choose what a card shows: its fields, their order and its cover",
                    )))
                }),
            )
            .menu(move |window, cx| {
                let cards = cards.clone();
                Some(ContextMenu::build_persistent(
                    window,
                    cx,
                    move |menu, _, cx| {
                        let menu = menu.keep_open_on_confirm(true);
                        match cards.upgrade() {
                            Some(entity) => fields_menu(
                                menu,
                                entity.read(cx).field_choices(),
                                &entity.read(cx).relationship_titles(),
                                cards.clone(),
                            ),
                            None => menu,
                        }
                    },
                ))
            });
        let reset = cx.listener(|this, _, _, cx| this.reset_format(cx));
        studio_ui::ds::control_chip("cards-fields-chip", menu).when(changed, |chip| {
            chip.on_clear("Show the default card", reset)
        })
    }

    /// The card size, as a segmented control; the keys that step it are in its tooltips.
    fn render_sizes(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus_handle.clone();
        studio_ui::ds::segmented_track(cx).children(CardSize::ALL.into_iter().map(|size| {
            let current = size == self.format.size;
            studio_ui::ds::segment(("cards-size", size as usize), size_label(size), current, cx)
                .tip(match size {
                    CardSize::Small => {
                        studio_ui::ds::tooltip_for_action_in("Small cards", &SmallerCards, &focus)
                    }
                    CardSize::Medium => studio_ui::ds::tooltip("Medium cards"),
                    CardSize::Large => {
                        studio_ui::ds::tooltip_for_action_in("Large cards", &LargerCards, &focus)
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| this.set_size(size, cx)))
        }))
    }

    /// The grid, or the state that stands in for it.
    fn render_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let focus = self.focus_handle.clone();
        #[cfg(test)]
        {
            self.laid_out_last = 0;
        }
        match &self.first_page {
            Loadable::NotLoaded | Loadable::Loading => {
                return studio_ui::ds::loading_state("Reading…").into_any_element();
            }
            Loadable::Failed(reason) => {
                return studio_ui::ds::error_state(
                    format!("Could not read {}", self.type_name),
                    reason.clone(),
                )
                .child(
                    // At the commit the failed read asked for, as the key does.
                    div().debug_selector(|| "cards-retry-first".into()).child(
                        studio_ui::ds::state_action("cards-retry", "Retry", &Retry, &focus, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                    ),
                )
                .into_any_element();
            }
            Loadable::Loaded(()) => {}
        }
        // Pages that showed no row read on: the set is empty only once read whole.
        if self.rows.is_empty() && !self.paging.exhausted {
            if let Some(error) = &self.more_error {
                return studio_ui::ds::error_state(
                    format!("Could not read {}", self.type_name),
                    error.clone(),
                )
                .child(
                    // The page that failed, again at the pin: a read from the start would move
                    // to the branch head and forget the properties the commit lacks.
                    div().debug_selector(|| "cards-retry-page".into()).child(
                        studio_ui::ds::state_action("cards-retry", "Retry", &Retry, &focus, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                    ),
                )
                .into_any_element();
            }
            return studio_ui::ds::loading_state("Reading…").into_any_element();
        }
        // Nothing is placed until the branch's diff is read: the rows it removed go first.
        if self.diff_pending {
            return studio_ui::ds::loading_state("Reading…").into_any_element();
        }
        if self.rows.is_empty() {
            let title = if self.filters.is_empty() && self.ids.is_none() {
                "No rows"
            } else {
                "No rows match"
            };
            return studio_ui::ds::empty_state(IconName::Image, title).into_any_element();
        }
        // The cards are laid out for the width and the format; a change of either lays them out
        // again from what is known, no read.
        self.relayout(false);
        // Every row read has no file, while those are hidden: said, with the way to see them,
        // not a blank view.
        if self.is_decided_to_the_end() && self.masonry.first().is_none() {
            return studio_ui::ds::empty_state(
                IconName::Image,
                format!("No {} has a file", self.type_name),
            )
            .child(
                div().debug_selector(|| "cards-show-all".into()).child(
                    studio_ui::ds::state_action(
                        "cards-show-all",
                        "Show cards without a file",
                        &ToggleCardsWithoutFile,
                        &focus,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_without_file(cx))),
                ),
            )
            .into_any_element();
        }
        let (width, tall) = (self.width.clone(), self.height.clone());
        let cards = cx.entity_id();
        let measure = gpui::canvas(
            move |bounds, _, cx| {
                let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                if (width.get() - w).abs() > 0.5 || (tall.get() - h).abs() > 0.5 {
                    width.set(w);
                    tall.set(h);
                    cx.defer(move |cx| cx.notify(cards));
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let inset = space::EDGE;
        // The card the tab opened at, once the cards are measured and the view has a height.
        if self.scroll_owed
            && self.width.get() > 0.
            && let Some(cursor) = self.cursor.filter(|&row| self.is_shown(row))
        {
            self.scroll_owed = false;
            self.scroll_to_card(cursor);
        }
        let screen = match self.height.get() {
            measured if measured > 0. => measured,
            _ => f32::from(window.viewport_size().height),
        };
        // Under the columns, while rows wait to be measured or the tab stopped measuring them:
        // a band where the next cards go, never a card's placeholder.
        let waiting =
            self.measures() && (self.masonry.placed() < self.rows.len() || !self.paging.exhausted);
        let band = if waiting {
            space::LG + studio_ui::ds::size::CARD_BAND
        } else {
            0.
        };
        let height = 2. * inset + self.masonry.height() + band;
        // Where the scroll will be held: GPUI holds the offset within the range only as it lays
        // the frame out, so cards that now take less height (a wider window, a smaller size)
        // would be chosen from an offset past their end, and none drawn.
        let top = f32::from(studio_ui::scrolled_within(
            -self.scroll.offset().y,
            px(height),
            px(screen),
        ));
        // The span of the cards in view; those half a screen either side are laid out too, so
        // a scroll shows them drawn. A frame lays out those and no others, whatever is read.
        self.saw((top - inset)..(top - inset + screen), cx);
        let drawn = self.laid_out();
        #[cfg(test)]
        {
            self.laid_out_last = drawn.len();
        }
        // A date reads relative to now, as of this frame.
        self.clock = crate::model::FrameClock::now();
        // The fields' names take one width, the widest of them and a third of the card at
        // most, so every value starts on one edge.
        let card_width = self.masonry.width();
        let third = ((card_width - 2. * card_inset()) / 3.).floor();
        let label_width = self
            .fields
            .iter()
            .map(|field| {
                f32::from(studio_ui::cell_text_width(field.title.clone(), window, cx)).ceil()
            })
            .fold(0., f32::max)
            .min(third);
        let cards: Vec<AnyElement> = drawn
            .into_iter()
            .filter_map(|row| self.render_card(row, label_width, cx))
            .collect();
        let bands = waiting.then(|| {
            if self.stalled() {
                vec![self.render_stall(cx)]
            } else {
                self.render_bands(cx)
            }
        });
        div()
            .relative()
            .size_full()
            .child(measure)
            .child(
                div()
                    .id("cards-grid")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(px(height))
                            .children(cards)
                            .children(bands.into_iter().flatten()),
                    ),
            )
            .into_any_element()
    }

    /// The exit when the tab stopped measuring rows ([`LOOK_RUN`] rows in a row without a
    /// card): one band across the columns' end that says so and offers to read on or to show
    /// the cards without a file.
    fn render_stall(&self, cx: &mut Context<Self>) -> AnyElement {
        let radius = studio_ui::ds::radii(cx).md;
        h_flex()
            .debug_selector(|| "cards-stalled".into())
            .absolute()
            .left(px(space::EDGE))
            .right(px(space::EDGE))
            .top(px(space::EDGE + self.masonry.height() + space::LG))
            .h(px(studio_ui::ds::size::CARD_BAND))
            .px(px(space::LG))
            .gap(px(space::LG))
            .rounded(px(radius))
            .bg(studio_ui::ds::surface::highlight(cx))
            .items_center()
            .child(studio_ui::ds::text::meta(format!(
                "No file in the last {} rows",
                self.masonry.skip_run()
            )))
            .child(
                studio_ui::ds::row_button("cards-look-on", "Read on")
                    .on_click(cx.listener(|this, _, _, cx| this.look_on(cx))),
            )
            .child(
                studio_ui::ds::row_button("cards-show-all-rows", "Show cards without a file")
                    .tip(studio_ui::ds::tooltip_for_action(
                        "Show the cards of rows that have no file",
                        &ToggleCardsWithoutFile,
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_without_file(cx))),
            )
            .into_any_element()
    }

    /// Under each column, while rows wait to be measured: a quiet band where the next cards go,
    /// never a card's placeholder. The shortest column's says what is being read.
    fn render_bands(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let bottoms = self.masonry.bottoms().to_vec();
        let shortest = (0..bottoms.len())
            .min_by(|a, b| bottoms[*a].total_cmp(&bottoms[*b]))
            .unwrap_or(0);
        let radius = studio_ui::ds::radii(cx).md;
        bottoms
            .iter()
            .enumerate()
            .map(|(column, bottom)| {
                // A run of rows with no file is being measured one `HEAD` a row: said, so a
                // slow link shows progress (the cap is `LOOK_RUN`).
                let says = (column == shortest).then(|| match self.masonry.skip_run() {
                    0 => studio_ui::ds::text::meta("Reading…"),
                    run => studio_ui::ds::text::meta(format!(
                        "Reading… {run} rows without a file so far"
                    )),
                });
                div()
                    .absolute()
                    .left(px(self.masonry.left(column, space::EDGE)))
                    .top(px(space::EDGE + bottom))
                    .w(px(self.masonry.width()))
                    .h(px(studio_ui::ds::size::CARD_BAND))
                    .rounded(px(radius))
                    .bg(studio_ui::ds::surface::highlight(cx))
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(says)
                    .into_any_element()
            })
            .collect()
    }

    /// One card: its cover, a box of one shape across it, when the format has one; the node's
    /// name on one line; then a line a field, its name and its value. The cursor's card is
    /// ringed in the focus colour, a picked one filled and checked, and a branch's change
    /// marked as every change is (spec 033). One element id and one click handler a card;
    /// none a field.
    fn render_card(
        &self,
        ix: usize,
        label_width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let place: Place = *self.masonry.place_of(ix)?;
        let row = self.rows.get(ix)?;
        let width = self.masonry.width();
        let radii = studio_ui::ds::radii(cx);
        let cover = self.cover.as_ref().map(|property| {
            (
                property,
                self.covers.get(&(row.id.clone(), property.clone())),
            )
        });
        let cursor = self.cursor == Some(ix);
        let picked = self.picks.contains(&row.id);
        let change = self.change_of(&row.id);
        let removed = change == Some(NetChange::Removed);
        let name = self.row_label(row).unwrap_or_else(|| row.id.clone());
        // The ring and the fill sit [`space::XS`] outside the cover, inside a ring as wide as
        // the accent line: the cover's corner is concentric within the card's.
        let outer = radii.md;
        let well_radius = studio_ui::ds::radius::within(outer, card_inset());
        let inner = width - 2. * card_inset();
        // With no cover's box to give it a body, a card is drawn on the fill the box has, so a
        // title and its fields read as a card and not as lines of a list.
        let fill = if cursor {
            Some(studio_ui::ds::surface::selected_document(cx))
        } else if picked {
            Some(studio_ui::ds::surface::picked(cx))
        } else if self.cover.is_none() {
            Some(studio_ui::ds::surface::well(cx))
        } else {
            None
        };
        let kind = change.map(|net| match net {
            NetChange::Added => ChangeKind::Added,
            NetChange::Changed => ChangeKind::Changed,
            NetChange::Removed => ChangeKind::Removed,
        });
        // A bar of the change's colour along the top: the cover's top edge, or the card's.
        let bar = kind
            .filter(|kind| *kind != ChangeKind::Removed)
            .map(|kind| kind.color().color(cx));
        let line = cover.and_then(|(property, cover)| self.cover_line(&row.id, cover, property));
        let tip = match line {
            Some(line) => studio_ui::ds::tooltip(name.clone()).meta(line),
            None => studio_ui::ds::tooltip(name.clone()),
        };
        let title = studio_ui::cell_text(name, cx).weight(studio_ui::ds::text::weight::HEADING);
        let well = cover.map(|(_, cover)| {
            // What the card is past its title and fields: its cover, a box of one shape or its
            // picture's.
            let cover_height = place.height - card_height(width, None, self.fields.len());
            div()
                .relative()
                .flex_none()
                .w(px(inner))
                .h(px(cover_height))
                .rounded(px(well_radius))
                .overflow_hidden()
                .bg(studio_ui::ds::surface::well(cx))
                .child(self.render_cover(cover, inner, cover_height, well_radius, cx))
                .when_some(bar, |well, color| {
                    well.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .w_full()
                            .h(px(studio_ui::ds::size::ACCENT_LINE))
                            .bg(color),
                    )
                })
                .when(picked, |well| {
                    well.child(
                        div()
                            .absolute()
                            .top(px(space::SM))
                            .left(px(space::SM))
                            .child(studio_ui::ds::picked_mark(cx)),
                    )
                })
        });
        let covered = well.is_some();
        let lines: Vec<AnyElement> = if self.fields.is_empty() {
            Vec::new()
        } else {
            let fields = self.row_fields(row);
            // What is left of a line for its value: the card inside its ring, the line's own
            // inset, the names' width and the gap after it.
            let value_width =
                (width - 2. * card_inset() - 2. * space::XS - label_width - space::MD).max(0.);
            self.fields
                .iter()
                .zip(&fields.shown)
                .map(|(field, shown)| {
                    let related = matches!(shown, FieldShown::Related).then(|| {
                        related_shown(self.relations.get(&row.id, &field.name), value_width)
                    });
                    self.render_field(
                        &field.title,
                        shown,
                        related,
                        label_width,
                        (ix, &field.name),
                        cx,
                    )
                })
                .collect()
        };
        Some(
            v_flex()
                .id(("card", ix))
                .debug_selector(move || format!("card-{ix}"))
                .absolute()
                .left(px(self.masonry.left(place.column, space::EDGE)))
                .top(px(space::EDGE + place.top))
                .w(px(width))
                .h(px(place.height))
                .p(px(space::XS))
                .rounded(px(outer))
                .border(px(studio_ui::ds::size::ACCENT_LINE))
                .border_color(if cursor {
                    studio_ui::ds::surface::focus(cx)
                } else {
                    gpui::transparent_black()
                })
                .when_some(fill, |card, fill| card.bg(fill))
                .when(removed, |card| card.opacity(studio_ui::ds::opacity::DIMMED))
                .cursor_pointer()
                .tip(tip)
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    this.click_card(ix, event, window, cx)
                }))
                .children(well)
                // With no cover the bar runs along the card's own top, inside its corners.
                .when_some(bar.filter(|_| !covered), |card, color| {
                    card.child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(outer))
                            .right(px(outer))
                            .h(px(studio_ui::ds::size::ACCENT_LINE))
                            .bg(color),
                    )
                })
                .child(
                    h_flex()
                        .flex_none()
                        .h(px(studio_ui::ds::size::CARD_TITLE))
                        .px(px(space::XS))
                        .gap(px(space::XS))
                        .items_center()
                        .when(kind == Some(ChangeKind::Added), |line| {
                            line.rounded(px(well_radius))
                                .bg(studio_ui::ds::surface::wash(Color::Created, cx))
                        })
                        .when_some(kind, |line, kind| {
                            line.child(studio_ui::ds::text::body(kind.symbol()).color(kind.color()))
                        })
                        .child(if removed { title.struck() } else { title })
                        // With no cover to carry it, the check is at the title's end.
                        .when(picked && !covered, |line| {
                            line.child(studio_ui::ds::picked_mark(cx))
                        }),
                )
                .children(lines)
                .into_any_element(),
        )
    }

    /// One field's line: its name in the muted colour, in the width every name of the card
    /// takes, then its value as the table's cell shows it, cut where the card ends. A
    /// relationship's value is `related`: its neighbours as tags and "+N", a dash for none,
    /// and nothing until they are read, in a line of the same height. No element id and no
    /// handler: the card takes the click, and the inspector shows the whole value.
    fn render_field(
        &self,
        name: &str,
        shown: &FieldShown,
        related: Option<RelatedShown>,
        label_width: f32,
        (card, key): (usize, &str),
        cx: &App,
    ) -> AnyElement {
        let dash = || {
            studio_ui::cell_text("—", cx)
                .color(Color::Disabled.color(cx))
                .into_any_element()
        };
        let value: AnyElement = match shown {
            FieldShown::Related => match related.unwrap_or(RelatedShown::Unread) {
                RelatedShown::Unread => gpui::Empty.into_any_element(),
                RelatedShown::Failed => studio_ui::ds::text::body("?")
                    .color(Color::Warning)
                    .into_any_element(),
                RelatedShown::None => dash(),
                // The tags fill the rest of the line and centre themselves in its height.
                RelatedShown::Chips(chips, more) => div()
                    // For the tests: where card `card`'s neighbours through `key` are drawn.
                    .debug_selector({
                        let key = key.to_owned();
                        move || format!("card-{card}-{key}")
                    })
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(studio_ui::tags(chips, more, cx))
                    .into_any_element(),
            },
            FieldShown::Null => dash(),
            // A chip keeps its width: one wider than the card's room is cut at the card's edge.
            FieldShown::Member(member) => h_flex()
                .min_w_0()
                .flex_1()
                .overflow_hidden()
                .child(studio_ui::ds::chip(member.clone(), cx))
                .into_any_element(),
            FieldShown::Text(text) => studio_ui::cell_text(text.clone(), cx).into_any_element(),
        };
        h_flex()
            .flex_none()
            .h(px(studio_ui::ds::size::CARD_LINE))
            .px(px(space::XS))
            .gap(px(space::MD))
            .items_center()
            .child(
                h_flex()
                    .flex_none()
                    .w(px(label_width))
                    .child(studio_ui::cell_text(name.to_owned(), cx).color(Color::Muted.color(cx))),
            )
            .child(value)
            .into_any_element()
    }

    /// What a card's tooltip says of its cover, under the node's name: what the file is, why
    /// there is none, or that the branch changed it. Nothing before it is read.
    fn cover_line(&self, id: &str, cover: Option<&Cover>, property: &str) -> Option<String> {
        if self.file_changed(id) {
            return Some(format!("{property} changed on {}", self.branch));
        }
        match cover.map(|cover| (&cover.meta, cover.facts.as_ref())) {
            Some((Loadable::Loaded(BlobMeta::Managed { size, .. }), facts)) => {
                Some(tile::meta_line(facts, *size))
            }
            Some((Loadable::Loaded(BlobMeta::Null), _)) => Some(format!("No {property}")),
            Some((Loadable::Loaded(BlobMeta::External { uri }), _)) => {
                Some(format!("External · {}", crate::blob::host(uri)))
            }
            Some((Loadable::Failed(reason), _)) => {
                Some(format!("Could not read {property}: {reason}"))
            }
            _ => None,
        }
    }

    /// What a card's cover shows, in its box: a picture fitted inside it and centered, never
    /// drawn past twice its pixels (one that fills the box takes its corner), the first lines
    /// of a text, or its kind's icon.
    fn render_cover(
        &self,
        cover: Option<&Cover>,
        width: f32,
        height: f32,
        radius: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let centered = || div().size_full().flex().items_center().justify_center();
        let Some(cover) = cover else {
            return centered().into_any_element();
        };
        let icon = |name: IconName, color: Color| {
            centered()
                .child(studio_ui::ds::icon::cover(name).color(color))
                .into_any_element()
        };
        match (&cover.meta, &cover.look) {
            (Loadable::Loaded(BlobMeta::Null), _) => icon(IconName::Dash, Color::Disabled),
            (Loadable::Loaded(BlobMeta::External { .. }), _) => icon(IconName::Link, Color::Muted),
            (_, Loadable::Failed(_)) | (Loadable::Failed(_), _) => {
                icon(IconName::Warning, Color::Warning)
            }
            (_, Loadable::Loaded(Look::Image { image, .. })) => {
                let (w, h) = image_size(image, cover.facts.as_ref());
                let scale = (width / w).min(height / h).min(2.);
                let (w, h) = (w * scale, h * scale);
                // Edge to edge it takes the box's corner; inside it, a picture's square one.
                let fills = width - w < 1. && height - h < 1.;
                let corner = if fills { radius } else { 0. };
                centered()
                    .child(
                        div()
                            .relative()
                            .w(px(w))
                            .h(px(h))
                            .child(
                                gpui::img(image.source())
                                    .size_full()
                                    .rounded(px(corner))
                                    .object_fit(gpui::ObjectFit::Contain),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .size_full()
                                    .rounded(px(corner))
                                    .border(px(studio_ui::ds::size::HAIRLINE))
                                    .border_color(studio_ui::ds::surface::image_outline(cx)),
                            ),
                    )
                    .into_any_element()
            }
            (_, Loadable::Loaded(Look::Text(text))) => {
                studio_ui::ds::preview_text(text.clone(), cx).into_any_element()
            }
            (_, Loadable::Loaded(Look::Empty)) => centered()
                .child(studio_ui::ds::text::meta("Empty"))
                .into_any_element(),
            (_, Loadable::Loaded(Look::Icon)) => {
                let kind = cover.facts.map(|facts| facts.kind);
                icon(kind_icon(kind), Color::Muted)
            }
            _ => match cover.facts {
                Some(facts) => icon(kind_icon(Some(facts.kind)), Color::Disabled),
                None => centered().into_any_element(),
            },
        }
    }
}

/// The size a preview is fitted from, in pixels: an image's own, a drawing's shape at a
/// preview's size, else a square.
fn image_size(image: &crate::blob::ShownImage, facts: Option<&Facts>) -> (f32, f32) {
    match image {
        crate::blob::ShownImage::Raster(render) => {
            let size = render.size(0);
            let (w, h) = (size.width.0 as f32, size.height.0 as f32);
            // A thumbnail stands for the image's own size, which may be larger.
            match facts.and_then(|facts| facts.pixels) {
                Some((pw, ph)) if pw as f32 >= w => (pw as f32, ph as f32),
                _ => (w.max(1.), h.max(1.)),
            }
        }
        // A drawing has no pixels of its own: its shape, as large as a preview is held.
        crate::blob::ShownImage::Svg(_) => {
            let edge = tile::THUMB_EDGE as f32;
            match facts.and_then(|facts| facts.drawing) {
                Some((w, h)) if w > 0. && h > 0. => {
                    let scale = edge / w.max(h);
                    (w * scale, h * scale)
                }
                _ => (edge, edge),
            }
        }
    }
}

/// The icon a file of `kind` stands as when it is not drawn.
fn kind_icon(kind: Option<crate::blob::ValueKind>) -> IconName {
    use crate::blob::ValueKind;
    match kind {
        Some(ValueKind::Image(_)) | Some(ValueKind::Svg) => IconName::Image,
        Some(ValueKind::Pdf) => IconName::FileDoc,
        Some(ValueKind::Text) => IconName::FileTextOutlined,
        Some(ValueKind::Binary) | None => IconName::FileGeneric,
    }
}

/// Bytes `from..to` of a file read at `snapshot`, in as many reads as the server takes to give
/// them (it answers up to 4 MiB a range).
async fn read_bytes(
    session: &WeakEntity<GraphSession>,
    cell: &BlobCell,
    snapshot: &Option<String>,
    scope: Option<&ReadScope>,
    from: u64,
    to: u64,
    cx: &mut gpui::AsyncApp,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    while from + (bytes.len() as u64) < to {
        let at = from + bytes.len() as u64;
        let read = session
            .update(cx, |session, cx| match scope {
                Some(scope) => {
                    session.blob_bytes_in(scope, cell.clone(), snapshot.clone(), at..to, cx)
                }
                None => session.blob_bytes(cell.clone(), snapshot.clone(), at..to, cx),
            })
            .map_err(|_| "The graph closed.".to_owned())?;
        let chunk = read.await.map_err(|error| error.to_string())?;
        if chunk.is_empty() {
            break;
        }
        bytes.extend(chunk);
    }
    Ok(bytes)
}

/// "Filter in words" is the table's ([`WordsHost`]): the same field, question and model. A
/// Cards tab has an order and no grouping or columns, so a sentence is offered the orders
/// alone, and an answer that names a grouping or a column all the same is told it could not
/// be used, in the bar's note, as the table tells what it could not use.
impl WordsHost for TypeCards {
    fn words(&self) -> &WordsField {
        &self.words
    }

    fn words_mut(&mut self) -> &mut WordsField {
        &mut self.words
    }

    fn view_choices(&self) -> words::ViewChoices {
        words::ViewChoices {
            sorts: crate::model::sort_choices(&self.all_columns)
                .into_iter()
                .map(|(name, _)| name)
                .collect(),
            ..words::ViewChoices::default()
        }
    }

    /// Takes the answer's order; the filters are set and the set is read again, once, by the
    /// caller. Judged as it lands: the schema can change while the model answers.
    fn apply_words_view(&mut self, view: words::View, _cx: &mut Context<Self>) {
        if let Some(sort) = view
            .sort
            .filter(|sort| crate::model::can_sort_by(&self.all_columns, sort))
        {
            self.sort = Some(sort);
        }
    }
}

/// The relationship fields' reads are the table's relationship columns' ([`RelationHost`]):
/// the tab says which rows to read ([`TypeCards::read_relationship_fields`]) and draws what
/// lands with what else lands meanwhile.
impl RelationHost for TypeCards {
    fn relations(&self) -> &Relations {
        &self.relations
    }

    fn relations_mut(&mut self) -> &mut Relations {
        &mut self.relations
    }

    fn relation_rows(&self) -> Option<(Arc<SchemaModel>, &str)> {
        Some((self.schema.clone()?, self.type_name.as_str()))
    }

    fn relation_pin(&self) -> Option<String> {
        self.paging.pinned.clone()
    }

    fn read_relations(
        &self,
        query: &BuiltQuery,
        snapshot: Option<String>,
        cx: &mut Context<Self>,
    ) -> Task<Result<ReadOutput, ReadError>> {
        self.read_shown(query, snapshot, cx)
    }

    /// A screen of counts and neighbours landing draws the grid once, with the covers that
    /// land meanwhile.
    fn relations_landed(&mut self, cx: &mut Context<Self>) {
        self.draw_what_landed(cx);
    }
}

/// The filter bar is the table's ([`FilterHost`]): the tab keeps its own filters, answers what
/// the bar asks, and reads its rows again at its pin when they change.
impl FilterHost for TypeCards {
    fn bar(&self) -> &FilterBar {
        &self.filter_bar
    }

    fn bar_mut(&mut self) -> &mut FilterBar {
        &mut self.filter_bar
    }

    fn filters(&self) -> &[Filter] {
        &self.filters
    }

    fn filters_mut(&mut self) -> &mut Vec<Filter> {
        &mut self.filters
    }

    fn schema(&self) -> Option<&Arc<SchemaModel>> {
        self.schema.as_ref()
    }

    fn type_name(&self) -> &str {
        &self.type_name
    }

    fn kind(&self) -> TableKind {
        TableKind::Node
    }

    fn all_columns(&self) -> &[ColumnSpec] {
        &self.all_columns
    }

    fn session(&self) -> &Entity<GraphSession> {
        &self.session
    }

    fn pinned(&self) -> Option<String> {
        self.paging.pinned.clone()
    }

    fn host_focus(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// The bar changed the filters: the set is read again at the pin, and the tab's title
    /// follows.
    fn filters_changed(&mut self, cx: &mut Context<Self>) {
        self.lost.clear();
        self.read_again(cx);
        self.person_changed(cx);
    }

    /// What "Filter in words" could not use, or why its call failed; else the filters the
    /// schema no longer reads, left out when it was taken.
    fn bar_note(&self) -> Option<Label> {
        if let Some(note) = self.words_note() {
            return Some(note);
        }
        let note = match self.lost.as_slice() {
            [] => return None,
            [one] => format!("The schema no longer has {one}: its filter was left out"),
            many => format!(
                "The schema no longer has {}: their filters were left out",
                many.join(", ")
            ),
        };
        Some(studio_ui::ds::text::muted(note))
    }

    /// A tab of rows selected in a table says so before any filter, in the words its title
    /// has ("3 selected rows"): its rows are those listed, until the pill is cleared.
    fn bar_lead(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ids = self.ids.as_ref()?;
        Some(
            studio_ui::ds::set_pill(
                "cards-listed",
                IconName::ListTodo,
                plural(ids.len(), "selected row", "selected rows"),
                format!("Show every {} row", self.type_name),
                cx.listener(|this, _, _, cx| this.clear_listed(cx)),
                cx,
            )
            .debug_selector(|| "cards-listed".into())
            .into_any_element(),
        )
    }

    fn nothing_to_filter(&self, cx: &mut Context<Self>) {
        let message = format!("{} has no property to filter by.", self.type_name);
        studio_workspace::toast_from(&self.workspace, ToastKind::Info, message, cx);
    }
}

/// What the Fields menu lists ([`TypeCards::field_choices`]).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FieldChoices {
    /// The fields a card shows, in card order.
    pub shown: Vec<String>,
    /// The properties that could be shown and are not, in schema order, then the
    /// relationships, by their keys.
    pub hidden: Vec<String>,
    /// A card shows as many fields as it may: none can be added.
    pub full: bool,
    /// The type's file properties, and the one that is the cover.
    pub files: Vec<String>,
    pub cover: Option<String>,
    /// The cover's shape, and whether the cards of rows without a file are hidden.
    pub shape: CoverShape,
    pub hide_without_file: bool,
    /// The card is other than the default one.
    pub changed: bool,
}

/// What the Fields menu says in place of "Not shown" once a card is full.
pub(crate) const CARD_FULL: &str = "A card shows at most 8 fields";

/// The Fields menu's rows for `choices`, each acting on `cards`. A relationship reads by its
/// title in `titles`; a property by its name.
fn fields_menu(
    mut menu: ContextMenu,
    choices: FieldChoices,
    titles: &HashMap<String, String>,
    cards: WeakEntity<TypeCards>,
) -> ContextMenu {
    let title = |name: &String| titles.get(name).unwrap_or(name).clone();
    /// A row's handler: `change` made to the field `name` of `cards`.
    fn act(
        cards: &WeakEntity<TypeCards>,
        change: fn(&mut TypeCards, &str, &mut Context<TypeCards>),
        name: &str,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let (cards, name) = (cards.clone(), name.to_owned());
        move |_, cx| {
            cards.update(cx, |cards, cx| change(cards, &name, cx)).ok();
        }
    }
    if !choices.shown.is_empty() {
        menu = menu.header("Fields");
    }
    let last = choices.shown.len().saturating_sub(1);
    for (at, name) in choices.shown.iter().enumerate() {
        let (cards, field) = (cards.clone(), name.clone());
        menu = menu.submenu(title(name), move |menu, _, _| {
            menu.item(
                ContextMenuEntry::new("Move up")
                    .disabled(at == 0)
                    .handler(act(
                        &cards,
                        |cards, name, cx| cards.move_field(name, -1, cx),
                        &field,
                    )),
            )
            .item(
                ContextMenuEntry::new("Move down")
                    .disabled(at == last)
                    .handler(act(
                        &cards,
                        |cards, name, cx| cards.move_field(name, 1, cx),
                        &field,
                    )),
            )
            .separator()
            .entry("Hide", None, act(&cards, TypeCards::hide_field, &field))
        });
    }
    if !choices.hidden.is_empty() {
        menu = menu.header(if choices.full { CARD_FULL } else { "Not shown" });
    }
    for name in &choices.hidden {
        menu = menu.item(
            ContextMenuEntry::new(title(name))
                .disabled(choices.full)
                .handler(act(&cards, TypeCards::show_field, name)),
        );
    }
    if !choices.files.is_empty() {
        menu = menu.header("Cover");
        for file in &choices.files {
            let (cards, chosen) = (cards.clone(), file.clone());
            menu = menu.toggleable_entry(
                file.clone(),
                choices.cover.as_ref() == Some(file),
                ui::IconPosition::Start,
                None,
                move |_, cx| {
                    cards
                        .update(cx, |cards, cx| cards.show_cover(Some(&chosen), cx))
                        .ok();
                },
            );
        }
        let none = cards.clone();
        menu = menu.toggleable_entry(
            "None",
            choices.cover.is_none(),
            ui::IconPosition::Start,
            None,
            move |_, cx| {
                none.update(cx, |cards, cx| cards.show_cover(None, cx)).ok();
            },
        );
        // The cover's shape, and the cards without a file: settings of a card with a cover.
        if choices.cover.is_some() {
            menu = menu.header("Cover shape");
            for (shape, label) in [
                (CoverShape::Fixed, "Fixed"),
                (CoverShape::Picture, "Picture's shape"),
            ] {
                let cards = cards.clone();
                menu = menu.toggleable_entry(
                    label,
                    choices.shape == shape,
                    ui::IconPosition::Start,
                    Some(Box::new(ToggleCoverShape)),
                    move |_, cx| {
                        cards
                            .update(cx, |cards, cx| {
                                if cards.shape != shape {
                                    cards.toggle_cover_shape(cx);
                                }
                            })
                            .ok();
                    },
                );
            }
            let cards = cards.clone();
            menu = menu.separator().toggleable_entry(
                "Hide cards without a file",
                choices.hide_without_file,
                ui::IconPosition::Start,
                Some(Box::new(ToggleCardsWithoutFile)),
                move |_, cx| {
                    cards
                        .update(cx, |cards, cx| cards.toggle_without_file(cx))
                        .ok();
                },
            );
        }
    }
    menu.separator().item(
        ContextMenuEntry::new("Reset to the default")
            .disabled(!choices.changed)
            .handler(move |_, cx| {
                cards.update(cx, |cards, cx| cards.reset_format(cx)).ok();
            }),
    )
}

/// The actions a Cards tab handles itself, which agents reach (spec 055): its render
/// listens for them, and a call named to the tab runs them wherever the tab is.
fn tab_actions() -> &'static studio_workspace::TabActions<TypeCards> {
    static ACTIONS: std::sync::OnceLock<studio_workspace::TabActions<TypeCards>> =
        std::sync::OnceLock::new();
    ACTIONS.get_or_init(|| studio_workspace::TabActions::default().with(TypeCards::show_view))
}

impl Item for TypeCards {
    fn run_named(
        &mut self,
        action: &dyn gpui::Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        tab_actions().run(self, action, window, cx)
    }

    fn thing(&self, _cx: &App) -> Option<studio_actions::Thing> {
        Some(studio_actions::Thing::Type(self.type_name.clone()))
    }

    fn view_kind(&self, _cx: &App) -> Option<ViewKind> {
        Some(ViewKind::Cards)
    }

    fn held_at(&self, _cx: &App) -> Option<String> {
        self.at_commit.clone()
    }

    /// The strip a node table has, Cards current (spec 020).
    fn views(&self, _cx: &App) -> Vec<ViewLink> {
        let tree = if self.rows.is_empty() {
            ViewLink::disabled_because(ViewKind::Tree, "No rows to show")
        } else if self.picks.is_empty() {
            ViewLink::to(ViewKind::Tree)
                .saying("Show these rows, each opening to its relationships")
        } else {
            ViewLink::to(ViewKind::Tree).saying(format!(
                "Show the {}, each opening to its relationships",
                plural(self.picks.len(), "picked row", "picked rows")
            ))
        };
        let canvas = match self.selected_row_id() {
            Some(id) => {
                let name = self
                    .cursor_row()
                    .and_then(|row| self.row_label(row))
                    .unwrap_or_else(|| id.to_owned());
                ViewLink::to(ViewKind::Canvas).saying(format!("Walk from {name}"))
            }
            None => ViewLink::disabled_because(ViewKind::Canvas, "Select a card to walk from it"),
        };
        vec![
            ViewLink::to(ViewKind::Table).saying(format!("The {} table", self.type_name)),
            tree,
            canvas,
            ViewLink::current(ViewKind::Cards),
        ]
    }

    fn view_action(&self, kind: ViewKind, _cx: &App) -> Option<Box<dyn gpui::Action>> {
        match kind {
            // The same rows as a table, in their order: the tab that shows them (spec 055).
            ViewKind::Table if self.ids.is_none() => Some(Box::new(OpenView {
                view: studio_settings::SavedView {
                    shape: studio_settings::ViewShape::Table,
                    ..self.state()
                },
                at_commit: self.at_commit.clone(),
                preview: true,
            })),
            // A pick of rows has no table of its own: the type's.
            ViewKind::Table => Some(Box::new(OpenView {
                view: studio_settings::SavedView {
                    type_name: self.type_name.clone(),
                    ..studio_settings::SavedView::default()
                },
                at_commit: self.at_commit.clone(),
                preview: true,
            })),
            ViewKind::Tree => Some(Box::new(ShowSetInTree {
                title: self.words(),
                type_name: Some(self.type_name.clone()),
                filters: self.filters_written(),
                nodes: self.picked_nodes().or_else(|| {
                    self.ids.as_ref().map(|ids| {
                        ids.iter()
                            .map(|id| ResultNode {
                                type_name: self.type_name.clone(),
                                id: id.clone(),
                                label: None,
                            })
                            .collect()
                    })
                }),
                total: match &self.count {
                    Loadable::Loaded(n) if self.picks.is_empty() => Some((*n).max(0) as u64),
                    _ => None,
                },
                at_commit: self.at_commit.clone(),
                select: self.selected_row_id().map(str::to_owned),
                preview: true,
            })),
            ViewKind::Canvas => Some(Box::new(ShowNodeOnCanvas {
                type_name: self.type_name.clone(),
                id: self.selected_row_id()?.to_owned(),
                at_commit: self.at_commit.clone(),
                preview: true,
            })),
            _ => None,
        }
    }

    /// The node of the card under the cursor, whole, with the values the cards read of it, as
    /// the table's peek shows a row.
    fn inspected(&mut self, cx: &mut Context<Self>) -> Option<Inspected> {
        let Some(id) = self.selected_row_id().map(str::to_owned) else {
            self.peek = None;
            return None;
        };
        if let Some((shown, peek)) = &self.peek
            && *shown == id
        {
            return Some(Inspected::View {
                view: peek.clone().into(),
                scrolls_itself: true,
            });
        }
        let values = self.cursor_row()?.values.clone();
        let (session, type_name, snapshot) = (
            self.session.clone(),
            self.type_name.clone(),
            self.paging.pinned.clone(),
        );
        let held = self.at_commit.is_some();
        let peek = cx.new(|cx| {
            let mut peek = NodePeek::new(
                session,
                PeekSubject::Node {
                    type_name,
                    id: id.clone(),
                },
                Some(values),
                snapshot,
                HashMap::new(),
                true,
                cx,
            );
            if held {
                peek.hold_commit();
            }
            peek
        });
        self.peek = Some((id, peek.clone()));
        Some(Inspected::View {
            view: peek.into(),
            scrolls_itself: true,
        })
    }

    fn caches_its_parts(&self) -> bool {
        true
    }

    fn tab_title(&self, _cx: &App) -> SharedString {
        let title = format!("Cards: {}", self.words());
        match &self.at_commit {
            Some(commit) => format!("{title} @ {}", studio_ui::short_commit_id(commit)).into(),
            None => title.into(),
        }
    }

    fn tab_icon(&self, _cx: &App) -> Option<IconName> {
        Some(IconName::Image)
    }

    /// The tab that shows what this one shows now (spec 055, Tab state).
    fn dedupe_key(&self, _cx: &App) -> Option<SharedString> {
        Some(crate::cards_key(&self.opening()).into())
    }

    /// Opens what this tab shows now: its view, round-tripped. A pick of rows, listed by id,
    /// has no link: a link names rows by the filters that select them.
    fn link(&self, _cx: &App) -> Option<studio_actions::Link> {
        self.ids
            .is_none()
            .then(|| studio_actions::Link::set(self.state(), self.at_commit.clone()))
    }

    /// The view the cards show now (spec 055, Tab state), and the rows when they are listed.
    fn shows(&self, _cx: &App) -> Option<studio_workspace::workspace_snapshot::TabShows> {
        Some(studio_workspace::workspace_snapshot::TabShows::Set(
            studio_workspace::workspace_snapshot::SetShows {
                view: self.state(),
                ids: self.ids.clone(),
            },
        ))
    }

    /// Saved as kind `cards`: the set, and the tab's format as `format`, which the tab keeps
    /// when it comes back whatever the type's is by then ([`crate::saved_cards`]).
    fn serialize(&self, _cx: &App) -> Option<SavedItem> {
        let mut data = serde_json::to_value(self.opening()).ok()?;
        if let Some(map) = data.as_object_mut() {
            map.insert(
                "format".into(),
                serde_json::to_value(&self.format).unwrap_or(Value::Null),
            );
        }
        Some(SavedItem {
            kind: crate::CARDS_KIND.into(),
            data,
        })
    }

    fn is_stale(&self, _cx: &App) -> bool {
        self.newer
    }

    /// The cards' part of the status bar: a page or covers being read, a Retry when the next
    /// page could not be, how many cards are picked, and the keys, each from its action.
    fn status(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Option<ItemStatus> {
        let mut start = Vec::new();
        if self.loading_more || !self.cover_tasks.is_empty() {
            start.push(studio_ui::ds::spinner().into_any_element());
        }
        // With no row shown the grid's place says so, and offers the same Retry.
        if let Some(error) = self.more_error.clone().filter(|_| !self.rows.is_empty()) {
            start.push(
                studio_ui::ds::row_button("cards-retry-more", "Retry")
                    .style(ButtonStyle::Subtle)
                    .start_icon(Icon::new(IconName::Warning))
                    .tip(studio_ui::ds::tooltip_for_action(
                        format!("The next page could not be read: {error}"),
                        &Retry,
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.retry(cx)))
                    .into_any_element(),
            );
        }
        // A relationship field whose counts could not be read shows "?" on its cards, which
        // carry no tooltip of their own: the reason is here, with Refresh, which reads them again.
        if let Some(why) = self.relations_failed() {
            start.push(
                studio_ui::ds::row_button("cards-relations-failed", "Relationships not read")
                    .style(ButtonStyle::Subtle)
                    .start_icon(Icon::new(IconName::Warning))
                    .tip(studio_ui::ds::tooltip_for_action(why, &Refresh))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)))
                    .into_any_element(),
            );
        }
        if !self.picks.is_empty() {
            start.push(
                studio_ui::ds::text::meta(plural(self.picks.len(), "picked", "picked"))
                    .into_any_element(),
            );
        }
        let focus = self.focus_handle.clone();
        let key =
            |label: &str, action: &dyn gpui::Action| KeyHint::new(label.to_owned(), action, &focus);
        let mut keys = vec![
            key("Move", &MoveRight),
            key("Inspector", &ToggleInspector),
            key("Open page", &OpenPage),
        ];
        // What a card with no cover has no file for.
        if self.cover.is_some() {
            keys.push(key("Open the cover", &OpenCover));
        }
        keys.extend([
            key("Canvas", &ShowOnCanvas),
            key("Pick", &TogglePick),
            key("Pick all", &PickAll),
            key("Clear picks", &Cancel),
            key("Copy ids", &CopyIds),
        ]);
        // Registered only while the type has a file to show.
        if !self.files.is_empty() {
            keys.push(key("Next cover", &ShowNextCover));
        }
        // Listed rows take no filter until their pill is cleared.
        if self.ids.is_none() {
            keys.push(key("Add a filter", &AddFilter));
            keys.push(key("Filter in words", &FilterInWords));
            if !self.filters.is_empty() {
                keys.push(key("Clear the filters", &ClearFilters));
            }
        }
        keys.extend([
            key("Larger cards", &LargerCards),
            key("Smaller cards", &SmallerCards),
            key("Refresh", &Refresh),
        ]);
        Some(ItemStatus {
            start,
            end: Vec::new(),
            keys,
        })
    }
}

impl Render for TypeCards {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let mut context = KeyContext::new_with_defaults(cx.platform_info().os);
        context.add("Cards");
        // Keys typed into the filter's value field or the sentence field are text, not the
        // cards'; a draft with no field takes ↵ and Esc all the same, and the keys that act on
        // cards wait for one of them. The bar says which
        // (`FilterHost::filter_draft_takes_keys`), as for the table.
        if self.filter_draft_takes_keys(window, cx) || self.words_field_focused(window, cx) {
            context.add("editing");
        }
        let filter_bar = self.render_filter_bar(window, cx);
        let grid = self.grid.clone();
        v_flex()
            .key_context(context)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(studio_ui::ds::surface::document(cx))
            .map(|root| tab_actions().listen(root, cx.entity().downgrade()))
            .on_action(cx.listener(|this, _: &MoveLeft, _, cx| this.move_cursor(Step::Left, cx)))
            .on_action(cx.listener(|this, _: &MoveRight, _, cx| this.move_cursor(Step::Right, cx)))
            .on_action(cx.listener(|this, _: &MoveUp, _, cx| this.move_cursor(Step::Up, cx)))
            .on_action(cx.listener(|this, _: &MoveDown, _, cx| this.move_cursor(Step::Down, cx)))
            .on_action(cx.listener(|this, _: &MoveToFirst, _, cx| this.move_to_start(cx)))
            .on_action(cx.listener(|this, _: &MoveToLast, _, cx| this.move_to_end(cx)))
            .on_action(cx.listener(|this, _: &OpenPage, window, cx| this.open_page(window, cx)))
            .on_action(cx.listener(|this, _: &OpenCover, window, cx| this.open_cover(window, cx)))
            .on_action(
                cx.listener(|this, _: &ShowOnCanvas, window, cx| this.show_on_canvas(window, cx)),
            )
            .on_action(cx.listener(|this, _: &TogglePick, _, cx| {
                if let Some(cursor) = this.cursor {
                    this.pick(cursor, false, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PickAll, _, cx| this.pick_all(cx)))
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.cancel(window, cx)))
            // ↵ while something is being written (`editing`): in the sentence field it asks
            // the model, else it applies the filter being written. Listed rows take no filter.
            .on_action(cx.listener(|this, _: &ConfirmEdit, window, cx| {
                if this.words_field_focused(window, cx) {
                    this.run_words(window, cx);
                    return;
                }
                this.confirm_filter_draft(window, cx);
            }))
            .when(self.ids.is_none(), |cards| {
                cards
                    .on_action(cx.listener(|this, _: &AddFilter, window, cx| {
                        this.open_filter_draft(window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &FilterInWords, window, cx| {
                        this.open_words(window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &ClearFilters, _, cx| this.clear_filters(cx)))
            })
            .on_action(cx.listener(|this, _: &CopyIds, _, cx| this.copy_ids(cx)))
            .when(!self.files.is_empty(), |cards| {
                cards.on_action(
                    cx.listener(|this, _: &ShowNextCover, _, cx| this.show_next_cover(cx)),
                )
            })
            .on_action(cx.listener(|this, _: &LargerCards, _, cx| {
                let size = this.format.size.larger();
                this.set_size(size, cx)
            }))
            .on_action(cx.listener(|this, _: &SmallerCards, _, cx| {
                let size = this.format.size.smaller();
                this.set_size(size, cx)
            }))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(cx)))
            // A cover's shape and the cards without a file mean something only with a cover.
            .when(self.cover.is_some(), |cards| {
                cards
                    .on_action(
                        cx.listener(|this, _: &ToggleCoverShape, _, cx| {
                            this.toggle_cover_shape(cx)
                        }),
                    )
                    .on_action(cx.listener(|this, _: &ToggleCardsWithoutFile, _, cx| {
                        this.toggle_without_file(cx)
                    }))
            })
            // Offered only while something failed (constitution VIII).
            .when(self.failed(), |cards| {
                cards.on_action(cx.listener(|this, _: &Retry, _, cx| this.retry(cx)))
            })
            .child(self.render_toolbar(cx))
            .children(filter_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(AnyView::from(grid).cached(StyleRefinement::default().size_full())),
            )
            // A group pill's menu (spec 025), where it was opened.
            .children(
                self.bar()
                    .group_menu
                    .as_ref()
                    .map(|(menu, position, _)| studio_ui::ds::menu_at(menu.clone(), *position)),
            )
    }
}

/// The cards, drawn as a view of their own and cached (`docs/drawing.md`): the toolbar's menus
/// and the status bar draw without them.
pub(crate) struct CardsGrid {
    cards: WeakEntity<TypeCards>,
    _cards_changed: Subscription,
    #[cfg(test)]
    pub(crate) renders: usize,
}

impl CardsGrid {
    /// Made with the tab, not on its first draw, so GPUI counts it among what the tab's draw
    /// depends on (`docs/drawing.md`).
    fn new(cx: &mut Context<TypeCards>) -> Entity<Self> {
        let cards = cx.entity();
        cx.new(|cx| CardsGrid {
            cards: cards.downgrade(),
            _cards_changed: cx.observe(&cards, |_, _, cx| cx.notify()),
            #[cfg(test)]
            renders: 0,
        })
    }
}

impl Render for CardsGrid {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        self.cards
            .update(cx, |cards, cx| cards.render_body(window, cx))
            .unwrap_or_else(|_| gpui::Empty.into_any_element())
    }
}

#[cfg(test)]
mod tests;
