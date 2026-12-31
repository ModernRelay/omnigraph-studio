//! The query editor tab (spec 007): Zed's editor over `.gq` text with highlighting, checks as
//! you type and completion, then a run loop with parameters, a confirm step for writes,
//! results, plans and outcomes under it.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use editor::display_map::{
    BlockContext, BlockPlacement, BlockProperties, BlockStyle, CustomBlockId,
};
use editor::scroll::Autoscroll;
use editor::{
    Anchor, Bias, Editor, EditorEvent, HighlightKey, MultiBufferOffset, MultiBufferSnapshot,
    SelectionEffects, ToOffset as _,
};
use gpui::{
    AnyView, App, ClickEvent, ClipboardItem, Context, DragMoveEvent, Entity, EventEmitter,
    FocusHandle, Focusable, HighlightStyle, MouseButton, MouseDownEvent, Pixels, Render,
    ScrollHandle, ScrollStrategy, SharedString, StyleRefinement, Subscription, Task,
    UnderlineStyle, UniformListScrollHandle, WeakEntity, Window, uniform_list,
};
use gq_language::check::{Destroys, Publication};
use gq_language::{QueryInfo, ResultColumn, SchemaModel};
#[cfg(test)]
use graph_client::Unauthorized;
use graph_client::api::{
    ChangeRequest, ParamDescriptor, ParamKind, QueryCatalogEntry, QueryRequest, ReadPageOutput,
};
#[cfg(test)]
use graph_client::api::{ErrorCode, ReadOutput};
use graph_client::{ReadError, WriteOutcome};
use graph_store::{GraphSession, SessionEvent};
use serde_json::{Map, Value};
use studio_actions::NodeId;
use studio_actions::query::{
    ApplyFix, CopyCell, CopyRow, Explain, LinkNodes, NextPage, NextProblem, OpenRowNode,
    PreviousProblem, ResetArrangement, Run, Save, SaveAs, SelectNextColumn, SelectPreviousColumn,
    ToggleResultsFocus, ToggleReviewView, ToggleSource,
};
use studio_actions::table::RevertView;
use studio_actions::workspace::Refresh;
use studio_ui::ds::Tipped;
use studio_ui::ds::menu::{ContextMenu, ContextMenuEntry};
use studio_ui::ds::space;
use studio_ui::projection::{Line, Whole};
use studio_ui::{
    ColumnDrag, ColumnEdge, ColumnResize, GridColumn, GridPlace, columns_in_view, format_elapsed,
    format_value, grid_cell, grid_gutter, grid_header, grid_line, grid_places,
    resizable_grid_header, short_commit_id, value_text,
};
use studio_workspace::{Inspected, InspectedNode, Item, ItemEvent, ItemStatus, KeyHint, SavedItem};
use ui::prelude::*;
use ui::{KeyBinding, PopoverMenu, PopoverMenuHandle};

mod arrange;

use crate::analysis::Analysis;
use crate::completion::GqCompletionProvider;
use crate::result_workspace::{
    Answer, AnswerKey, Ask, Asked, Bound, BuiltRows, Failure, GraphKey, Output, Picked, PlanOutput,
    Presentation, RanFrom, ReadAt, ReadContext, ResultWorkspace, RowsOutput, WriteResult,
};
use crate::results::{
    PlanItem, ResultGraph, ResultTable, ServerDiagnostic, SourceMap, WriteEffect, diff_page_text,
    is_branch_diff, plan_items, ranking_fact, rows_label, server_diagnostic, type_label,
};
use crate::row_note::RowNote;

/// How long typing pauses before the source is checked again.
const CHECK_DELAY: Duration = Duration::from_millis(150);
/// The width of the row-number column in the result grid.
const ROW_NUMBER_WIDTH: f32 = 48.;
const PLAN_ROW_HEIGHT: f32 = studio_ui::ds::size::SIDEBAR_ROW;

/// Highlight keys: Zed's editor has a closed set; `ConsoleAnsiHighlight(n)` is the one keyed by
/// a number. Studio's diagnostics take numbers no Zed console uses.
const DIAGNOSTIC_KEY: usize = 0x6751_0100;
/// The parts of the query the hovered plan operator stands for.
const PLAN_KEY: usize = 0x6751_0200;

/// A run that is ready to send.
#[derive(Clone, Default)]
pub(crate) struct Prepared {
    pub(crate) text: String,
    pub(crate) name: Option<String>,
    /// The query's name, or the statement, for status lines.
    pub(crate) label: String,
    pub(crate) write: bool,
    pub(crate) statement: bool,
    pub(crate) params: Option<Value>,
    pub(crate) columns: Option<Vec<ResultColumn>>,
    pub(crate) map: SourceMap,
    /// The editor's text as it was sent, which `map` maps into: a place the answer names is
    /// anchored in it, so the anchor follows every edit made since.
    pub(crate) sent: Option<MultiBufferSnapshot>,
    /// The stored query to invoke by name instead of sending `text` (spec 007).
    pub(crate) stored: Option<String>,
    /// What the write destroys that Studio cannot put back, which the confirm bar says.
    pub(crate) destroys: Option<Destroys>,
    /// Where the write's result goes: the branch, or held off it (`as commit`, `as unattached
    /// branch`), which the confirm bar says. A stored query's text is the server's, so it is
    /// taken to publish.
    pub(crate) publication: Publication,
    /// Which page of a paged read (`branch diff`) this asks for, from 1; 0 for any other run.
    pub(crate) page: usize,
    /// It asks for a plan (`explain`): only its answer is shown as one, whatever another
    /// read's columns are called.
    pub(crate) explain: bool,
    /// Where it is sent (spec 066): the graph, branch and commit the tab reads.
    pub(crate) context: ReadContext,
}

/// The stored query a tab runs: the server serves it by name and never sends its text, so the
/// tab shows its description and parameters where a query tab shows its text.
struct Stored {
    entry: QueryCatalogEntry,
    /// The graph's catalog no longer lists it.
    gone: bool,
    /// Values for parameters the tab has no input for yet: it opened before the catalog was
    /// read. Each fills its input when the input is made.
    pending: Map<String, Value>,
    /// The saved view (spec 024) this tab is, by id; `None` for the stored query's own tab.
    view: Option<String>,
    /// Whether the tab showed other values than the view as saved when it last said so, so a
    /// keystroke in a parameter redraws the tab only when that changes.
    view_changed: bool,
    /// `entry` is the graph's catalog's own, not the placeholder a tab opened before the catalog
    /// was read holds: only then is it known whether the query changes data and what it takes.
    known: bool,
    /// The parameter a node's key was put in ([`QueryEditor::show_node`]), so the form says
    /// which of several linked to the same type holds it.
    from_node: Option<String>,
}

/// The saved view (spec 024) a file's tab shows: one of its queries, run with the view's values.
struct FileView {
    id: String,
    /// The query's name in the file.
    name: String,
    /// The tab showed other values than the view as saved when it last said so.
    changed: bool,
}

/// A write waiting for the person to confirm it (constitution III, IV, VII).
struct PendingWrite {
    prepared: Prepared,
    branch: String,
    /// What a write Studio cannot put back destroys, in full, and that it cannot be undone
    /// (IV); it is confirmed with ↵ as any write is.
    destroys: Option<String>,
}

/// A file tab's text as a remembered tab brings it back, and a hash of the file's text it was
/// typed over ([`content_hash`]): `None` when the tab was remembered by a build that kept no
/// hash, so whether the file changed since is not known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub text: String,
    pub based_on: Option<String>,
    /// The text was the file's when the tab was remembered: the file is shown when it can be
    /// read, and this only when it cannot (deleted, or gone with a `git switch`), so the text
    /// is not lost with it.
    pub saved: bool,
}

/// The longest text a saved file tab remembers for when its file is gone; a longer one comes
/// back only from its file. An unsaved draft is remembered whole.
const REMEMBERED_SAVED_TEXT: usize = 256 * 1024;

/// A file tab whose file is being read off the main thread: the tab shows it is reading, runs
/// and saves nothing, and keeps what it remembered until the file is in.
struct Loading {
    draft: Option<Draft>,
}

/// A file tab's file that could not be read when the tab came back (deleted, or gone with a
/// `git switch`).
struct GoneFile {
    /// The hash of the file's text the tab's text was typed over ([`Draft::based_on`]), kept
    /// while the file is gone: a file that comes back holding that text, or the tab's own, is
    /// the file as the tab knew it, not one changed elsewhere ([`QueryEditor::file_back`]).
    based_on: Option<String>,
}

/// The file changed on disk after the draft was typed over it (another editor, a `git pull`):
/// the draft is kept and the file is not written over until the person says so.
struct DiskChange {
    /// The hash of the text the draft was typed over, which a remembered tab keeps.
    based_on: Option<String>,
    /// ⌘S was pressed: the bar asks to save over the file or take its text.
    asked: bool,
}

/// Where a save goes.
enum SaveTarget {
    /// The file `path`, written only while it holds what is `expected` of it.
    File {
        path: std::path::PathBuf,
        expected: Expected,
    },
    /// A new file in `dir`, named after `name`, over none already there.
    New {
        dir: std::path::PathBuf,
        name: String,
    },
}

/// What a file must hold for a save to write over it.
enum Expected {
    /// Whatever it holds: a file chosen in the save dialog, or one the person said to save
    /// over.
    Anything,
    /// The text Studio last read or wrote there.
    Text(String),
    /// No file, as it was gone when the tab last read it. One back is compared with what the
    /// tab knew of it before anything is written ([`QueryEditor::file_back`]), even empty: an
    /// empty file is not the tab's text.
    NoFile,
}

/// What a save did, off the main thread.
enum Saved {
    Written(std::path::PathBuf),
    /// The file no longer holds the text Studio last read or wrote: this is what it holds.
    Changed(String),
}

/// A query file's text, read as text: `Ok(None)` when there is no file, an error when it is
/// there but cannot be read as text (not UTF-8, not permitted). A save never takes such a file
/// for one that is gone, and never writes over it.
pub(crate) fn read_text_file(path: &std::path::Path) -> Result<Option<String>, String> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| "it is not UTF-8 text".to_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// A file's text as the editor holds it, every line break `\n`, as its buffer keeps them (a
/// `\r\n` and a lone `\r` alike), and whether the file broke its lines with `\r\n`, which a
/// save writes back.
fn as_edited(disk: String) -> (String, bool) {
    if !disk.contains('\r') {
        return (disk, false);
    }
    let crlf = disk.contains("\r\n");
    (disk.replace("\r\n", "\n").replace('\r', "\n"), crlf)
}

/// What a row's cells show, kept for the frames that draw it: each value's start a cell can
/// show ([`studio_ui::shown_part`]), not the whole of a long text, which the table holds
/// already. Before, a text-heavy answer was held twice.
fn cells_of(values: &[Value]) -> Box<[SharedString]> {
    values
        .iter()
        .map(|value| studio_ui::shown_part(format_value(value).into()))
        .collect()
}

/// A stable hash of a file's text, kept with a remembered draft to tell, after a restart,
/// whether the file changed since the draft was typed over it: FNV-1a over its bytes, with
/// their count, so the same text gives the same hash in every build.
pub fn content_hash(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("fnv1a64:{hash:016x}:{}", text.len())
}

/// One of the server's suggested edits, held in the editor. It is checked against its context,
/// its place with a little text either side, because an insertion's place alone holds no text
/// to check: text typed there, or the whole text replaced (a clean tab taking its file's),
/// leaves an empty place empty.
struct HeldEdit {
    /// The context, anchored in the text as it was run; text typed just outside it stays out.
    context: std::ops::Range<Anchor>,
    /// The context's text as it was run: the edit holds while the context still reads so.
    original: String,
    /// Where the edit is in the context, in bytes.
    within: std::ops::Range<usize>,
    replacement: String,
}

/// How many bytes either side of a held edit its context takes.
const EDIT_CONTEXT: usize = 16;

/// How many of the branch's latest commits the snapshot picker offers.
const PICKER_COMMITS: usize = 15;

static NEXT_NUMBER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

/// The next tab number: "Query 1", "Query 2", ….
pub fn next_number() -> usize {
    NEXT_NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

static NEXT_ARRANGEMENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A number for one arrangement of an answer's rows, to tell the graph made of it from others.
pub(crate) fn next_arrangement() -> u64 {
    NEXT_ARRANGEMENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub struct QueryEditor {
    number: usize,
    session: Entity<GraphSession>,
    /// The `.gq` file this tab edits, and its text as last read or written (spec 007).
    path: Option<std::path::PathBuf>,
    saved_text: Option<String>,
    /// [`content_hash`] of `saved_text`, taken with it ([`Self::set_saved`]): the tab's
    /// remembered state names it, and is compared often.
    saved_hash: Option<String>,
    /// The text differs from `saved_text`: found once per edit, not on every draw of the tab.
    unsaved: bool,
    /// The file broke its lines with `\r\n` when last read, which a save writes back: the
    /// editor holds every line break as `\n`, and `saved_text` with them.
    crlf: bool,
    file_error: Option<String>,
    /// The file's text is being read: the tab says so until it is in.
    loading: Option<Loading>,
    /// The file could not be read when the tab came back: the tab holds the text it
    /// remembered, and a bar says the file is gone and offers Save As.
    file_gone: Option<GoneFile>,
    /// The file changed on disk after the draft was typed over it, and `saved_text` is what
    /// it holds now: the draft stays, and is written over the file only when the person says.
    disk_change: Option<DiskChange>,
    /// A read of the file to see whether it changed elsewhere, made when the editor takes the
    /// keyboard; a save drops it, since it would answer for the text before the save.
    disk_task: Option<Task<()>>,
    /// The bar that says the file changed on disk, which ⌘S moves the keyboard to.
    file_focus: FocusHandle,
    /// The file is being written. A tab writes one at a time, so a second ⌘S neither names
    /// another new file nor lands before the first.
    saving: bool,
    /// Asked for while saving, and done once the write ends: ⌘S (`None`), or a file chosen to
    /// save as.
    save_next: Option<Option<std::path::PathBuf>>,
    /// The run line above each declaration (spec 007): the blocks, the declarations they were
    /// made for, and each declaration's last outcome by name.
    run_lines: Vec<CustomBlockId>,
    run_line_names: Vec<String>,
    /// Where each run line's declaration starts, kept by the text as it is edited.
    run_line_starts: Vec<Anchor>,
    /// Where each problem of the last check is, kept by the text as it is edited: a jump made
    /// before the next check lands where the problem is now.
    problem_places: Vec<Option<std::ops::Range<Anchor>>>,
    /// The problem the keyboard went to ([`NextProblem`]) or that was clicked, which
    /// [`ApplyFix`] fixes; a cursor moved off its place lets it go.
    selected_problem: Option<usize>,
    /// The problems list, scrolled to the problem gone to.
    problems_scroll: UniformListScrollHandle,
    /// The problem ⌘. fixes as the problems list last showed it: the list is drawn again when
    /// the cursor moves into another one's place, not at every key.
    fix_shown: Option<usize>,
    /// The problems list as a view of its own, drawn again only when what it shows changes.
    problems: Entity<Part>,
    /// Where the server's diagnostic shown points in the text, followed through later edits.
    diagnostic_at: Option<Anchor>,
    /// The server's suggested edits for that diagnostic, anchored in the text as it was run,
    /// so they land where they were meant after edits elsewhere.
    diagnostic_edits: Vec<HeldEdit>,
    /// Every one of `diagnostic_edits` still finds the text it was made for, so Apply is
    /// offered; found again at each edit, and the results drawn again when it changes.
    server_fix_holds: bool,
    last_runs: HashMap<String, RunNote>,
    /// The branch's latest commits, for the snapshot picker: id, Unix micros, actor. Read when
    /// the picker opens, and kept until a commit lands on the branch.
    commits: Vec<(String, i64, Option<String>)>,
    /// `commits` is the branch's newest page as of the last commit seen.
    commits_fresh: bool,
    /// The read of `commits` failed: the picker says so.
    commits_failed: bool,
    commits_task: Option<Task<()>>,
    /// The snapshot picker's menu while it is open: it shows the commits when they come.
    picker_menu: Option<WeakEntity<ContextMenu>>,
    /// Reads run at this commit and writes are refused (spec 009); `None` uses the branch.
    at_commit: Option<String>,
    editor: Entity<Editor>,
    /// The editor's focus, held so a part drawn on its own (the problems list) names it
    /// without reading the editor, which would make that part draw again at every key.
    editor_focus: FocusHandle,
    /// The buffer parses as GQ (`syntax`): colours, brackets, indents and folds follow the
    /// syntax tree. Until then the text is plain.
    parsed: bool,
    /// The latest check; it lags the text by `CHECK_DELAY`.
    analysis: Option<Arc<Analysis>>,
    cursor: usize,
    params: HashMap<String, Entity<Editor>>,
    /// The answer shown, who owns it, how it is arranged, the selected cell and what is being
    /// run for it (spec 066). The tab holds a draft; this holds what the draft was run as.
    ws: ResultWorkspace,
    /// The plan row under the pointer; its parts of the query are lit.
    plan_hovered: Option<usize>,
    pending_write: Option<PendingWrite>,
    /// The toolbar's "Link nodes" menu (spec 060).
    link_menu: PopoverMenuHandle<ContextMenu>,
    /// The filter being written, the controls' menus and the bar's width (spec 063).
    arrange_ui: arrange::ArrangeUi,
    writing: bool,
    /// What the selected cell shows in the inspector, as the workspace was last told of it
    /// ([`ItemEvent::Selected`]).
    inspected: Option<Picked>,
    /// The inspector's view of the selected value's row, made when the inspector asks and kept
    /// while that row stays selected.
    row_note: Option<Entity<RowNote>>,
    /// The window is narrow: set as the tab is drawn, and read by the toolbar it draws.
    compact: std::cell::Cell<bool>,
    /// How wide the toolbar was laid out, which decides `compact`.
    toolbar_width: std::rc::Rc<std::cell::Cell<f32>>,
    /// Result columns dragged to a width, by name: they keep it in later results and come back
    /// with the tab.
    column_widths: BTreeMap<String, f32>,
    /// The result column being dragged, by position.
    resizing: Option<ColumnResize<usize>>,
    /// The tab was filled with an example read once; emptied, it stays empty.
    filled_example: bool,
    results_scroll: UniformListScrollHandle,
    /// How far the results are scrolled sideways, for the columns a frame draws.
    results_hscroll: ScrollHandle,
    results_focus: FocusHandle,
    confirm_focus: FocusHandle,
    check_task: Option<Task<()>>,
    /// The source of the view this tab is, a file's query or a scratch query, is shown beside its
    /// answer: Edit source (spec 066). A view's tab shows its answer first, without the editor.
    source_shown: bool,
    /// A stored query's tab (spec 007); `None` for a query written in the editor.
    stored: Option<Stored>,
    /// The saved view of one of the file's queries this tab shows (spec 024).
    file_view: Option<FileView>,
    /// Values for parameters the query has no input for yet, which fill their inputs when they
    /// are made: a file view's, before its file is read and checked.
    view_values: Map<String, Value>,
    /// The result area as a view of its own, drawn again only when what it shows changes
    /// ([`Self::redraw_results`]).
    results: Entity<Part>,
    _subscriptions: Vec<Subscription>,
}

/// What draws a [`Part`]: the tab's function for it.
type Draw = Box<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// A part of the tab drawn as a view of its own, so a keystroke in the query or a check of it
/// draws the toolbar and the text again but leaves the part as it was (`docs/drawing.md`). The
/// tab tells it when what it shows changed; it does not follow every notify of the tab. It draws
/// what the tab's function for it returns and knows nothing else of the tab: the result area
/// ([`QueryEditor::render_results`]) and the problems list
/// ([`QueryEditor::render_problems`]), whose rows are a virtualized list.
struct Part {
    draw: Draw,
    /// How often the part was drawn, for the tests that typing leaves it alone.
    #[cfg(test)]
    renders: usize,
}

impl Part {
    /// Made with the tab, not on its first draw (`docs/drawing.md`).
    fn new(
        cx: &mut App,
        draw: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
    ) -> Entity<Self> {
        cx.new(|_| Part {
            draw: Box::new(draw),
            #[cfg(test)]
            renders: 0,
        })
    }
}

impl Render for Part {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        (self.draw)(window, cx)
    }
}

/// A toolbar narrower than this (in pixels, as laid out: beside a sidebar and the inspector it is
/// far less than the window) shows its text buttons as icons. What still does not fit goes on a
/// line of its own, never off the edge.
const COMPACT_BELOW: f32 = 800.;

/// The most nodes a result hands to its tree and its canvas (spec 061): the rest stay in its
/// table, and the mode's tooltip says how many were left out.
const MAX_RESULT_NODES: usize = 5_000;

/// How many problem rows show before the list scrolls.
const PROBLEM_ROWS: usize = 4;

impl EventEmitter<ItemEvent> for QueryEditor {}

impl Focusable for QueryEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.main_focus(cx)
    }
}

impl Item for QueryEditor {
    /// The result area is drawn cached on its own (`Part`).
    fn caches_its_parts(&self) -> bool {
        true
    }

    /// The commit a query tab opened at a commit reads.
    fn held_at(&self, _cx: &App) -> Option<String> {
        self.at_commit.clone()
    }

    /// The selected cell of the result (spec 020): the node it holds, or its row.
    fn inspected(&mut self, cx: &mut Context<Self>) -> Option<Inspected> {
        match self.picked(cx)? {
            Picked::Node(node) => Some(Inspected::Node(node)),
            Picked::Row(row) => {
                let note = match &self.row_note {
                    Some(note) => note.clone(),
                    None => {
                        let Output::Rows(output) = &self.ws.output else {
                            return None;
                        };
                        let (held, _) = self.rows_read_at(output, cx);
                        let tints = self.session.read(cx).type_tints().clone();
                        let note = RowNote::new(row, &output.table, held, tints)?;
                        let note = cx.new(|_| note);
                        self.row_note = Some(note.clone());
                        note
                    }
                };
                Some(Inspected::View {
                    view: note.into(),
                    scrolls_itself: false,
                })
            }
        }
    }

    fn tab_title(&self, _cx: &App) -> SharedString {
        let name = match (&self.stored, &self.path) {
            (Some(stored), _) => self
                .saved_self(_cx)
                .map(|view| view.name)
                .unwrap_or_else(|| stored.entry.title()),
            // A file or a scratch tab showing a view is named by the view.
            (None, _) if let Some(view) = self.saved_self(_cx) => view.name,
            (None, path) => match path {
                Some(path) => path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("Query {}", self.number)),
                // A scratch tab is called after the query it holds (navigation.md, R4).
                None => match self
                    .analysis
                    .as_ref()
                    .and_then(|analysis| analysis.first_name())
                {
                    Some(name) => name.to_owned(),
                    None => format!("Query {}", self.number),
                },
            },
        };
        match &self.at_commit {
            Some(commit) => format!("{name} @ {}", short_commit_id(commit)).into(),
            None => name.into(),
        }
    }

    /// A file-backed query with changes since it was saved.
    /// A view's tab whose parameters differ from the view as saved.
    fn is_dirty(&self, cx: &App) -> bool {
        self.writing || self.stored.is_none() && self.unsaved || self.view_changed(cx)
    }

    /// The rows shown were read at a commit their branch, the one shown, has moved past.
    fn is_stale(&self, cx: &App) -> bool {
        let branch = &self.session.read(cx).branch;
        matches!(&self.ws.output, Output::Rows(rows)
            if rows.newer && matches!(&rows.read_at, ReadAt::Branch(read) if read == branch))
    }

    /// A query is linked by its text, which the link only fills in and never runs.
    fn link(&self, cx: &App) -> Option<studio_actions::Link> {
        let text = self.editor.read(cx).text(cx);
        (!text.trim().is_empty()).then_some(studio_actions::Link::Query { text })
    }

    fn views(&self, cx: &App) -> Vec<studio_actions::ViewLink> {
        self.result_views(cx)
    }

    fn select_result_node(&mut self, node: &NodeId, window: &mut Window, cx: &mut Context<Self>) {
        self.select_node(node, window, cx);
    }

    fn view_action(
        &self,
        kind: studio_actions::ViewKind,
        cx: &App,
    ) -> Option<Box<dyn gpui::Action>> {
        self.result_view_action(kind, cx)
    }

    fn tab_icon(&self, _cx: &App) -> Option<IconName> {
        Some(if self.stored.is_some() {
            IconName::Server
        } else {
            IconName::FileCode
        })
    }

    fn dedupe_key(&self, _cx: &App) -> Option<SharedString> {
        if let Some(stored) = &self.stored {
            return Some(
                match &stored.view {
                    Some(id) => view_key(id, self.at_commit.as_deref()),
                    None => stored_key(&stored.entry.name, self.at_commit.as_deref()),
                }
                .into(),
            );
        }
        Some(match (&self.path, &self.file_view) {
            // A saved view is its own tab, whichever source it is (spec 066): the file it runs a
            // query of has a tab of its own, and so has every other view of it.
            (_, Some(view)) => view_key(&view.id, self.at_commit.as_deref()).into(),
            (Some(path), None) => file_key(path).into(),
            (None, None) => format!("query:{}", self.number).into(),
        })
    }

    /// A saved view's key, whichever it is the tab of, so a mode chosen in its strip is the
    /// view's (spec 061, 065).
    fn view_family(&self, cx: &App) -> Option<SharedString> {
        match self.view_id() {
            Some(id) if !self.shows_other_answer() => {
                Some(view_key(id, self.at_commit.as_deref()).into())
            }
            // Another query's answer is a result of its own: named by the tab, never the view.
            Some(_) => Some(self.plain_key()),
            None => self.dedupe_key(cx),
        }
    }

    /// The tab's part of the status bar, as the table's: the result's facts on the leading
    /// side, what the keyboard does with it on the trailing side.
    fn status(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Option<ItemStatus> {
        Some(self.status_parts(cx))
    }

    /// The draft comes back after a restart (spec 007: the text is never cleared). It is
    /// written to the workspace file, never to a log. A file tab keeps its text only while it
    /// is unsaved, with the hash of the file's text it was typed over, so a file changed since
    /// is told from the draft; a saved one comes back as the file is then.
    fn serialize(&self, cx: &App) -> Option<SavedItem> {
        if let Some(stored) = &self.stored {
            // The values typed come back with the tab, as a query's text does, and so do
            // those that came before the catalog and wait for their inputs.
            let mut values = stored.pending.clone();
            values.extend(
                self.params
                    .iter()
                    .map(|(name, input)| (name.clone(), Value::String(input.read(cx).text(cx)))),
            );
            return Some(SavedItem {
                kind: "stored_query".into(),
                data: serde_json::json!({
                    "name": stored.entry.name,
                    "view": stored.view,
                    "at_commit": self.at_commit,
                    "values": values,
                    "widths": self.column_widths,
                }),
            });
        }
        let mut data = serde_json::json!({
            "at_commit": self.at_commit,
            "path": self.path.as_ref().map(|path| path.to_string_lossy().into_owned()),
            "widths": self.column_widths,
        });
        if let Some(view) = &self.file_view {
            data["view"] = Value::String(view.id.clone());
            if self.source_shown {
                data["source"] = Value::Bool(true);
            }
        }
        let draft = match (&self.loading, &self.path) {
            // Still being read: what was remembered, as it was.
            (Some(loading), _) => loading.draft.clone(),
            // Saved: the file's text, for the restart that finds the file gone.
            (None, Some(_)) if !self.unsaved => {
                // Measured before it is copied: the workspace asks every few seconds, and a
                // text past the cap is not kept.
                let length = self.editor.read(cx).buffer().read(cx).read(cx).len().0;
                (length <= REMEMBERED_SAVED_TEXT).then(|| {
                    let text = self.editor.read(cx).text(cx);
                    Draft {
                        // The text is the file's.
                        based_on: self
                            .saved_hash
                            .clone()
                            .or_else(|| Some(content_hash(&text))),
                        text,
                        saved: true,
                    }
                })
            }
            (None, Some(_)) => Some(Draft {
                text: self.editor.read(cx).text(cx),
                // While the file is gone `saved_text` is empty, which the text was not typed
                // over: the gone file's record keeps what it was.
                based_on: match (&self.disk_change, &self.file_gone) {
                    (Some(change), _) => change.based_on.clone(),
                    (None, Some(gone)) => gone.based_on.clone(),
                    (None, None) => self.saved_hash.clone(),
                },
                saved: false,
            }),
            (None, None) => Some(Draft {
                text: self.editor.read(cx).text(cx),
                based_on: None,
                saved: false,
            }),
        };
        if let Some(draft) = draft {
            data["text"] = Value::String(draft.text);
            if let Some(based_on) = draft.based_on {
                data["based_on"] = Value::String(based_on);
            }
            if draft.saved {
                data["saved"] = Value::Bool(true);
            }
        }
        Some(SavedItem {
            kind: "query".into(),
            data,
        })
    }
}

impl QueryEditor {
    /// A new query, filled with an example read once the schema is in.
    pub fn new(
        number: usize,
        session: Entity<GraphSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(number, session, None, None, window, cx)
    }

    /// A query with `text` given by whoever opens it (a remembered tab, a link):
    /// kept as it is, even empty, never replaced by the example.
    pub fn with_text(
        number: usize,
        session: Entity<GraphSession>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(number, session, None, Some(text), window, cx)
    }

    /// A tab for the file `path`, whose text is being read: it shows it is reading until
    /// [`Self::file_read`] gives it the text, and keeps `draft`, a remembered tab's unsaved
    /// text, until then.
    pub fn reading(
        number: usize,
        session: Entity<GraphSession>,
        path: std::path::PathBuf,
        draft: Option<Draft>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::build(number, session, None, Some(""), window, cx);
        this.editor
            .update(cx, |editor, _| editor.set_read_only(true));
        this.path = Some(path);
        this.loading = Some(Loading { draft });
        this
    }

    /// A tab for the stored query `entry` (spec 007), with an input for each parameter; with
    /// `view`, the tab of that saved view of it (spec 024).
    pub fn new_stored(
        number: usize,
        session: Entity<GraphSession>,
        entry: QueryCatalogEntry,
        view: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let stored = Stored {
            entry,
            gone: false,
            pending: Map::new(),
            view,
            view_changed: false,
            known: false,
            from_node: None,
        };
        // A restored tab is made before anything asked for the catalog it reads its query from.
        session.update(cx, |session, cx| session.want_stored_queries(cx));
        let mut this = Self::build(number, session, Some(stored), None, window, cx);
        // A view's tab opens arranged as the view says; the stored question's own tab, as it
        // came.
        if let Some(saved) = this.saved_self(cx) {
            this.ws.presentation.own(
                crate::result_workspace::AnswerKey::Query(
                    this.stored_name().unwrap_or_default().to_owned(),
                ),
                saved.arrangement(),
            );
        }
        this.sync_stored_params(window, cx);
        // Opened before the catalog was read, or after the query left it.
        this.catalog_changed(window, cx);
        this
    }

    fn build(
        number: usize,
        session: Entity<GraphSession>,
        stored: Option<Stored>,
        text: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = Editor::multi_line(window, cx);
            let placeholder = match studio_ui::shortcut_text(&Run, cx) {
                Some(keys) => format!("Write a query. {keys} runs the query under the cursor."),
                None => "Write a query, then run the query under the cursor.".to_owned(),
            };
            editor.set_placeholder_text(&placeholder, window, cx);
            editor.set_completion_provider(Some(std::rc::Rc::new(GqCompletionProvider::new(
                session.downgrade(),
            ))));
            editor.set_semantics_provider(Some(std::rc::Rc::new(crate::hover::GqSemantics::new(
                session.downgrade(),
            ))));
            editor
        });
        let editor_focus = editor.focus_handle(cx);
        let subscriptions = vec![
            // The inspector shows the result's selected cell (spec 020).
            cx.observe_self(|this, cx| this.report_selection(cx)),
            cx.subscribe_in(
                &editor,
                window,
                |this, _, event: &EditorEvent, window, cx| match event {
                    EditorEvent::BufferEdited => this.edited(window, cx),
                    EditorEvent::SelectionsChanged { .. } => this.cursor_moved(window, cx),
                    _ => {}
                },
            ),
            // Coming back to a file tab, its file may have changed elsewhere.
            cx.on_focus_in(&editor_focus, window, |this, window, cx| {
                this.check_disk(window, cx)
            }),
            cx.subscribe_in(
                &session,
                window,
                |this, _, event: &SessionEvent, window, cx| match event {
                    // Another writer's schema too: the text is checked against the schema the
                    // session reads under now.
                    SessionEvent::SchemaChanged | SessionEvent::SchemaMoved => {
                        this.set_example(window, cx);
                        this.schedule_check(window, cx);
                    }
                    SessionEvent::BranchChanged => {
                        // A write waiting to be confirmed was for the branch shown when it
                        // was asked for. So are the commits offered to pin to: none until the
                        // new branch's are read, when the picker opens.
                        this.pending_write = None;
                        // So is a read asked for and not yet run: the branch it was asked on is
                        // no longer the tab's, and it is dropped, not run on this one (spec 066).
                        let now = this.read_context(cx);
                        this.ws.execution.held_ask(|ask| ask.context == now);
                        this.commits.clear();
                        this.commits_stale(window, cx);
                        // Rows of the branch left name it in the footer, and offer Refresh
                        // only on their own branch, which Run reads: back on it, they are
                        // compared with the head the session knows for it now.
                        this.compare_rows_with_head(cx);
                        cx.emit(ItemEvent::UpdateTab);
                        // A write still to run says which branch it asks before writing to.
                        this.redraw_expected(cx);
                        cx.notify()
                    }
                    SessionEvent::BranchesChanged => cx.notify(),
                    SessionEvent::Committed { branch }
                        if *branch == this.session.read(cx).branch =>
                    {
                        this.commits_stale(window, cx)
                    }
                    SessionEvent::HeadMoved { branch, head } => this.head_moved(branch, head, cx),
                    SessionEvent::StoredQueriesChanged => this.catalog_changed(window, cx),
                    _ => {}
                },
            ),
            // A view renamed, saved or deleted elsewhere: the tab's name and dot follow it.
            cx.observe_global::<studio_settings::StudioSettings>(|this, cx| {
                if this.view_id().is_some() {
                    this.note_view_changed(cx);
                    cx.emit(ItemEvent::UpdateTab);
                    cx.notify();
                }
            }),
        ];
        let (problems_of, results_of) = (cx.entity().downgrade(), cx.entity().downgrade());
        let mut this = Self {
            number,
            session,
            path: None,
            saved_text: None,
            saved_hash: None,
            unsaved: false,
            crlf: false,
            file_error: None,
            loading: None,
            file_gone: None,
            disk_change: None,
            disk_task: None,
            file_focus: cx.focus_handle(),
            saving: false,
            save_next: None,
            commits: Vec::new(),
            commits_fresh: false,
            commits_failed: false,
            commits_task: None,
            picker_menu: None,
            run_lines: Vec::new(),
            run_line_names: Vec::new(),
            run_line_starts: Vec::new(),
            problem_places: Vec::new(),
            selected_problem: None,
            problems_scroll: UniformListScrollHandle::new(),
            fix_shown: None,
            problems: Part::new(cx, move |_, cx| {
                problems_of
                    .update(cx, |query, cx| query.render_problems(cx))
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| gpui::Empty.into_any_element())
            }),
            diagnostic_at: None,
            diagnostic_edits: Vec::new(),
            server_fix_holds: false,
            last_runs: HashMap::new(),
            at_commit: None,
            editor,
            editor_focus,
            parsed: false,
            analysis: None,
            cursor: 0,
            params: HashMap::new(),
            ws: ResultWorkspace::new(),
            plan_hovered: None,
            pending_write: None,
            link_menu: PopoverMenuHandle::default(),
            arrange_ui: Default::default(),
            writing: false,
            inspected: None,
            row_note: None,
            compact: Default::default(),
            toolbar_width: Default::default(),
            column_widths: BTreeMap::new(),
            resizing: None,
            filled_example: false,
            results_scroll: UniformListScrollHandle::new(),
            results_hscroll: ScrollHandle::new(),
            results_focus: cx.focus_handle(),
            confirm_focus: cx.focus_handle(),
            check_task: None,
            source_shown: false,
            stored,
            file_view: None,
            view_values: Map::new(),
            results: Part::new(cx, move |window, cx| {
                let results = results_of
                    .update(cx, |query, cx| query.render_results(window, cx))
                    .unwrap_or_else(|_| gpui::Empty.into_any_element());
                v_flex().size_full().child(results).into_any_element()
            }),
            _subscriptions: subscriptions,
        };
        this.parse_as_gq(cx);
        match text {
            // Text given, even empty, is the tab's: the example never replaces it.
            Some(text) => this.set_text(text, window, cx),
            None => this.set_example(window, cx),
        }
        this
    }

    /// Gives the editor's buffer the GQ language, so it is parsed with the tree-sitter grammar.
    fn parse_as_gq(&mut self, cx: &mut Context<Self>) {
        let Some(language) = crate::syntax::language(crate::syntax::Syntax::Gq, cx) else {
            return;
        };
        let buffer = self.editor.read(cx).buffer().read(cx).as_singleton();
        if let Some(buffer) = buffer {
            buffer.update(cx, |buffer, cx| buffer.set_language(Some(language), cx));
            self.parsed = true;
        }
    }

    /// The branch's latest commits for the snapshot picker: one page of its history, which
    /// costs only the commits it holds, where the whole list costs every commit the branch has.
    /// An open picker shows them when they come.
    fn load_commits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let read = self.session.update(cx, |session, cx| {
            let branch = session.branch.clone();
            session.commit_page(&branch, PICKER_COMMITS as u32, None, cx)
        });
        self.commits_failed = false;
        self.commits_task = Some(cx.spawn_in(window, async move |this, cx| {
            let page = read.await;
            let Ok(menu) = this.update(cx, |this, cx| {
                this.commits_task = None;
                match page {
                    Ok(page) => {
                        this.commits = page
                            .commits
                            .iter()
                            .map(|c| (c.graph_commit_id.clone(), c.created_at, c.actor_id.clone()))
                            .collect();
                        this.commits_fresh = true;
                    }
                    Err(_) => this.commits_failed = true,
                }
                cx.notify();
                this.picker_menu.as_ref().and_then(WeakEntity::upgrade)
            }) else {
                return;
            };
            // The menu is built from the tab's state, so outside the tab's update.
            if let Some(menu) = menu {
                cx.update(|window, cx| menu.update(cx, |menu, cx| menu.rebuild(window, cx)))
                    .ok();
            }
        }));
    }

    /// A commit landed on the branch, or the branch changed: the commits held are not its
    /// newest any more. An open picker reads them again; a closed one does when it opens.
    fn commits_stale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commits_fresh = false;
        // A read under way answers for what was before.
        self.commits_task = None;
        if self.picker_open() {
            self.load_commits(window, cx);
        }
    }

    fn picker_open(&self) -> bool {
        self.picker_menu
            .as_ref()
            .is_some_and(|menu| menu.upgrade().is_some())
    }

    /// The snapshot picker opened with `menu`: the branch's commits are read unless those held
    /// are its newest.
    fn picker_opened(
        &mut self,
        menu: WeakEntity<ContextMenu>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.picker_menu = Some(menu);
        if !self.commits_fresh && self.commits_task.is_none() {
            self.load_commits(window, cx);
        }
    }

    /// The snapshot picker's menu, built from what the tab holds whenever it is built again.
    fn picker_menu(
        this: WeakEntity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<ContextMenu> {
        ContextMenu::build_persistent(window, cx, move |menu, _, cx| {
            let menu = menu.keep_open_on_confirm(false);
            match this.upgrade() {
                Some(editor) => editor.read(cx).picker_entries(menu, this.clone(), cx),
                None => menu,
            }
        })
    }

    /// The head of the branch, then its latest commits as they were read.
    fn picker_entries(
        &self,
        mut menu: ContextMenu,
        editor: WeakEntity<Self>,
        cx: &App,
    ) -> ContextMenu {
        let branch = self.branch(cx);
        let pinned = self.at_commit.clone();
        let head_editor = editor.clone();
        menu = menu.toggleable_entry(
            format!("Head of {branch}"),
            pinned.is_none(),
            IconPosition::Start,
            None,
            move |_, cx| {
                head_editor.update(cx, |editor, cx| editor.unpin(cx)).ok();
            },
        );
        let waiting =
            (!self.commits_fresh && self.commits.is_empty()).then_some(if self.commits_failed {
                "The latest commits could not be read"
            } else {
                "Reading the latest commits…"
            });
        if !self.commits.is_empty() || waiting.is_some() {
            menu = menu.separator().header("Read at a commit");
        }
        if let Some(waiting) = waiting {
            menu = menu.item(ContextMenuEntry::new(waiting).disabled(true));
        }
        let now = studio_ui::now_micros();
        for (id, at, actor) in self.commits.iter().cloned() {
            let editor = editor.clone();
            let label = format!(
                "{} · {}{}",
                short_commit_id(&id),
                studio_ui::relative_time(at, now),
                actor.map(|a| format!(" · {a}")).unwrap_or_default()
            );
            let checked = pinned.as_deref() == Some(id.as_str());
            menu =
                menu.toggleable_entry(label, checked, IconPosition::Start, None, move |_, cx| {
                    let id = id.clone();
                    editor.update(cx, |editor, cx| editor.pin_to(id, cx)).ok();
                });
        }
        menu
    }

    /// Reads at the branch head again, and writes are allowed again.
    fn unpin(&mut self, cx: &mut Context<Self>) {
        if self.at_commit.take().is_some() {
            cx.emit(ItemEvent::UpdateTab);
            cx.notify();
        }
    }

    /// The toolbar's snapshot picker: the branch head, or one of its latest commits, read
    /// only (spec 007).
    fn render_snapshot_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let branch = self.branch(cx);
        let pinned = self.at_commit.clone();
        let editor = cx.entity().downgrade();
        let label = match &pinned {
            Some(commit) => format!("Read only · {}", short_commit_id(commit)),
            None if self.compact.get() => String::new(),
            None => format!("Head of {branch}"),
        };
        PopoverMenu::new("snapshot-picker")
            .trigger(
                studio_ui::ds::button("snapshot-picker-button", label)
                    .style(ButtonStyle::Subtle)
                    .start_icon(Icon::new(if pinned.is_some() {
                        IconName::GitCommit
                    } else {
                        IconName::GitBranch
                    }))
                    .when(!self.compact.get(), |button| {
                        button.end_icon(Icon::new(IconName::ChevronDown))
                    })
                    .tip(studio_ui::ds::tooltip(match &pinned {
                        Some(commit) => {
                            format!("Reads run at commit {commit}; writes are refused")
                        }
                        None => format!("Reads run at the head of {branch}"),
                    })),
            )
            .menu(move |window, cx| {
                // The commits are read when the picker opens, not when the tab does.
                let menu = Self::picker_menu(editor.clone(), window, cx);
                let opened = menu.downgrade();
                editor
                    .update(cx, |editor, cx| editor.picker_opened(opened, window, cx))
                    .ok();
                Some(menu)
            })
    }

    /// The toolbar's "Link nodes" menu: which node type each result column and each `String`
    /// parameter of this stored query holds the key of (spec 060). Only the person's pick makes
    /// a link, and only types whose key can hold the value are offered.
    fn render_link_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = cx.entity().downgrade();
        let focus = self.main_focus(cx);
        PopoverMenu::new("link-nodes")
            .anchor(gpui::Anchor::TopRight)
            .with_handle(self.link_menu.clone())
            .trigger(
                studio_ui::ds::button(
                    "link-nodes-button",
                    if self.compact.get() { "" } else { "Link nodes" },
                )
                .style(ButtonStyle::Subtle)
                .start_icon(Icon::new(IconName::ArrowUpRight))
                .when(!self.compact.get(), |button| {
                    button.end_icon(Icon::new(IconName::ChevronDown))
                })
                .tip_fn(move |_window, cx| {
                    studio_ui::ds::tooltip_for_action_in_view(
                        "Say which nodes a result column or a parameter holds the key of, \
                             so rows open their node and nodes offer this query",
                        &LinkNodes,
                        &focus,
                        cx,
                    )
                }),
            )
            .menu(move |window, cx| {
                let editor = editor.clone();
                Some(ContextMenu::build_persistent(
                    window,
                    cx,
                    move |menu, _, cx| match editor.upgrade() {
                        Some(this) => this.read(cx).link_entries(menu, editor.clone(), cx),
                        None => menu,
                    },
                ))
            })
    }

    fn link_nodes(&mut self, _: &LinkNodes, window: &mut Window, cx: &mut Context<Self>) {
        if self.stored.is_some() {
            // The menu reads the tab as it opens: after this handler, not inside it.
            let menu = self.link_menu.clone();
            window.defer(cx, move |window, cx| menu.show(window, cx));
        }
    }

    /// The menu's entries: a submenu of the node types for each column and parameter that can
    /// hold a key, the one linked checked.
    fn link_entries(
        &self,
        mut menu: ContextMenu,
        editor: WeakEntity<Self>,
        cx: &App,
    ) -> ContextMenu {
        let Some(stored) = &self.stored else {
            return menu;
        };
        let session = self.session.read(cx);
        let query = stored.entry.name.clone();
        let graph = session.overrides_key();
        if !stored.entry.mutation {
            let links = session.row_nodes(&query, cx);
            menu = menu.header("A result column opens a node");
            let columns: Vec<(String, Vec<String>)> = match &self.ws.output {
                Output::Rows(rows) => rows
                    .table
                    .columns
                    .iter()
                    .enumerate()
                    .filter(|(at, _)| {
                        // Text, never a whole node, which already is one.
                        rows.table.node_types[*at].is_none()
                            && rows
                                .table
                                .rows
                                .iter()
                                .filter_map(|row| row.get(*at))
                                .filter(|value| !value.is_null())
                                .all(Value::is_string)
                    })
                    .map(|(_, column)| {
                        let candidates = session
                            .link_candidates(graph_store::stored_links::column_property(column));
                        (column.clone(), candidates)
                    })
                    .filter(|(_, candidates)| !candidates.is_empty())
                    .collect(),
                _ => Vec::new(),
            };
            if columns.is_empty() {
                menu = menu.item(
                    ContextMenuEntry::new(if matches!(self.ws.output, Output::Rows(_)) {
                        "No column holds a node's key"
                    } else {
                        "Run it to link its columns"
                    })
                    .disabled(true),
                );
            }
            // The text columns that could name the nodes of a linked one (spec 061), and what
            // each linked column is shown as now.
            let text_columns: Vec<String> = match &self.ws.output {
                Output::Rows(rows) => rows
                    .table
                    .columns
                    .iter()
                    .enumerate()
                    .filter(|(at, _)| {
                        rows.table.node_types[*at].is_none()
                            && rows
                                .table
                                .rows
                                .iter()
                                .filter_map(|row| row.get(*at))
                                .filter(|value| !value.is_null())
                                .all(Value::is_string)
                    })
                    .map(|(_, column)| column.clone())
                    .collect(),
                _ => Vec::new(),
            };
            let labels = session.row_label_choices(&query, cx);
            for (column, candidates) in columns {
                let linked = links.get(&column).cloned();
                let names = linked.is_some().then(|| {
                    (
                        text_columns
                            .iter()
                            .filter(|other| **other != column)
                            .cloned()
                            .collect::<Vec<_>>(),
                        labels.get(&column).cloned(),
                    )
                });
                let label = match &linked {
                    Some(type_name) => format!("{column} · {type_name}"),
                    None => column.clone(),
                };
                let (editor, graph, query) = (editor.clone(), graph.clone(), query.clone());
                menu = menu.submenu(label, move |menu, _, _| {
                    type_choices(
                        menu,
                        &candidates,
                        linked.clone(),
                        Link {
                            editor: editor.clone(),
                            graph: graph.clone(),
                            query: query.clone(),
                            name: column.clone(),
                            kind: LinkKind::Column,
                        },
                        names.clone(),
                    )
                });
            }
            menu = menu.separator();
        }
        menu = menu.header("A parameter takes a node's key");
        let links = session.node_params(&query, cx);
        let candidates = session.link_candidates(None);
        let params: Vec<&ParamDescriptor> = stored
            .entry
            .params
            .iter()
            .filter(|param| graph_store::stored_links::can_take_key(param))
            .collect();
        if params.is_empty() || candidates.is_empty() {
            menu = menu.item(ContextMenuEntry::new("No text parameter to link").disabled(true));
        }
        if !candidates.is_empty() {
            for param in params {
                let linked = links.get(&param.name).cloned();
                let label = match &linked {
                    Some(type_name) => format!("{} · {type_name}", param.label()),
                    None => param.label(),
                };
                let (editor, graph, query) = (editor.clone(), graph.clone(), query.clone());
                let (name, candidates) = (param.name.clone(), candidates.clone());
                menu = menu.submenu(label, move |menu, _, _| {
                    type_choices(
                        menu,
                        &candidates,
                        linked.clone(),
                        Link {
                            editor: editor.clone(),
                            graph: graph.clone(),
                            query: query.clone(),
                            name: name.clone(),
                            kind: LinkKind::Param,
                        },
                        None,
                    )
                });
            }
        }
        menu
    }

    /// Puts this tab's saved view in or out of branch review (spec 060). A view of a read only,
    /// and the saved values are what a review runs, not what the tab shows unsaved.
    fn toggle_review_view(
        &mut self,
        _: &ToggleReviewView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.review_view_id(cx) else {
            self.say(
                studio_workspace::ToastKind::Info,
                "Save this question as a view first; a branch review runs saved views.".into(),
                window,
                cx,
            );
            return;
        };
        let graph = self.session.read(cx).overrides_key();
        let on = !studio_settings::StudioSettings::get(cx)
            .view(&graph, &id)
            .is_some_and(|view| view.in_review);
        studio_settings::update(cx, |settings| {
            settings.set_view_in_review(&graph, &id, on);
        });
        cx.notify();
    }

    /// This tab's saved view's id, when it is the view of a stored read.
    fn review_view_id(&self, _cx: &App) -> Option<String> {
        let stored = self
            .stored
            .as_ref()
            .filter(|stored| !stored.entry.mutation)?;
        stored.view.clone()
    }

    /// The toolbar's controls for the answers a stored read keeps (spec 060): Link nodes, and
    /// either Save as view… or the view's place in branch review.
    fn render_workflow_controls(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(stored) = self.stored.as_ref() else {
            // A file's query or a scratch query becomes a view the same way (spec 065); one that
            // already is a view is saved and reverted by its changes' buttons.
            if self.file_view.is_some() || self.compact.get() && self.view_changed(cx) {
                return None;
            }
            let can = matches!(self.ws.output, Output::Rows(_))
                || self
                    .current_query()
                    .is_some_and(|(_, info)| info.is_some_and(|info| !info.is_mutation));
            return can.then(|| {
                studio_ui::ds::button(
                    "save-as-view",
                    if self.compact.get() {
                        ""
                    } else {
                        "Save as view…"
                    },
                )
                .style(ButtonStyle::Subtle)
                .start_icon(Icon::new(IconName::Copy))
                .tip(studio_ui::ds::tooltip(
                    "Keep this query, its values and how its answer is arranged in the sidebar's \
                     views"
                        .to_owned(),
                ))
                .on_click(cx.listener(|this, _, window, cx| this.open_name_view(window, cx)))
                .into_any_element()
            });
        };
        let focus = self.main_focus(cx);
        let mut controls = h_flex().gap(px(space::XS)).child(self.render_link_menu(cx));
        if !stored.entry.mutation {
            controls = match &stored.view {
                Some(id) => {
                    let graph = self.session.read(cx).overrides_key();
                    let on = studio_settings::StudioSettings::get(cx)
                        .view(&graph, id)
                        .is_some_and(|view| view.in_review);
                    controls.child(
                        studio_ui::ds::button(
                            "review-view",
                            match (self.compact.get(), on) {
                                (true, _) => "",
                                (false, true) => "In branch review",
                                (false, false) => "Add to branch review",
                            },
                        )
                        .style(if on {
                            ButtonStyle::Tinted(ui::TintColor::Accent)
                        } else {
                            ButtonStyle::Subtle
                        })
                        .start_icon(Icon::new(IconName::GitBranch))
                        .tip_fn(move |_window, cx| {
                            studio_ui::ds::tooltip_for_action_in_view(
                                if on {
                                    "A branch's review shows how this answer changes between the \
                                     commits reviewed. Click to take it out"
                                } else {
                                    "Show how this answer changes between the commits of a branch \
                                     under review, with the values saved in this view"
                                },
                                &ToggleReviewView,
                                &focus,
                                cx,
                            )
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_review_view(&ToggleReviewView, window, cx)
                        })),
                    )
                }
                None => controls.child(
                    studio_ui::ds::button("save-as-view", "Save as view…")
                        .style(ButtonStyle::Subtle)
                        .tip(studio_ui::ds::tooltip(
                            "Keep this question with the values below in the sidebar's views"
                                .to_owned(),
                        ))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_name_view(window, cx)),
                        ),
                ),
            };
        }
        Some(controls.into_any_element())
    }

    /// Result columns' dragged widths, by name, from a remembered tab.
    pub fn set_column_widths(&mut self, widths: BTreeMap<String, f32>) {
        self.column_widths = widths
            .into_iter()
            .map(|(name, width)| (name, studio_ui::clamp_width(width)))
            .collect();
    }

    /// Pins reads to a commit and refuses writes, for a query opened from History.
    pub fn pin_to(&mut self, commit: String, cx: &mut Context<Self>) {
        self.at_commit = Some(commit);
        // A pinned tab only reads.
        self.pending_write = None;
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// Makes this tab edit `path`, whose text on disk is `saved` (`None` when it could not be
    /// read, so any text counts as changed), as [`Self::file_read`] does for a file read.
    #[cfg(test)]
    pub fn set_file(
        &mut self,
        path: std::path::PathBuf,
        saved: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.path = Some(path);
        self.set_saved(saved.unwrap_or_default());
        self.sync_unsaved(cx);
        self.file_error = None;
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// The file this tab was [`Self::reading`] was read: `disk` is its text, `None` when it
    /// could not be read. A tab that was saved, or remembered nothing, shows the file; a draft
    /// typed over the text the file still holds is kept; a draft over a file that changed
    /// since is kept too, with the bar saying so, and ⌘S asks before writing over the file. A
    /// file that cannot be read leaves the tab with the text it remembered, saved or not, and
    /// a bar saying the file is gone. Returns false when there is nothing to show: nothing
    /// remembered, and no file.
    pub fn file_read(
        &mut self,
        disk: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Loading { draft }) = self.loading.take() else {
            return true;
        };
        let disk = disk.map(|disk| self.read_disk_text(disk));
        self.editor
            .update(cx, |editor, _| editor.set_read_only(false));
        match (draft, disk) {
            (None, None) => return false,
            (None, Some(disk)) | (Some(Draft { saved: true, .. }), Some(disk)) => {
                self.set_saved(disk.clone());
                self.set_text(&disk, window, cx);
            }
            (Some(draft), None) => {
                // Nothing is on disk: the text is the tab's alone, and closing it asks. What it
                // was typed over is kept, for the file coming back.
                self.set_saved(String::new());
                self.file_gone = Some(GoneFile {
                    based_on: draft.based_on,
                });
                self.set_text(&draft.text, window, cx);
            }
            (Some(draft), Some(disk)) => {
                let unchanged = draft.text == disk
                    || draft.based_on.as_deref() == Some(content_hash(&disk).as_str());
                if !unchanged {
                    self.disk_change = Some(DiskChange {
                        based_on: draft.based_on,
                        asked: false,
                    });
                }
                self.set_saved(disk);
                self.set_text(&draft.text, window, cx);
            }
        }
        self.sync_unsaved(cx);
        self.start_file_view(window, cx);
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
        true
    }

    /// Reads the file again, off the main thread, to see whether it changed elsewhere since
    /// Studio last read or wrote it: when the editor takes the keyboard.
    fn check_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if self.loading.is_some() || self.saving || self.disk_task.is_some() {
            return;
        }
        // One that cannot be read as text says nothing: a save refuses to write over it.
        let read = cx.background_spawn(async move { read_text_file(&path).ok().flatten() });
        self.disk_task = Some(cx.spawn_in(window, async move |this, cx| {
            let disk = read.await;
            this.update_in(cx, |this, window, cx| {
                this.disk_task = None;
                this.disk_read(disk, window, cx);
            })
            .ok();
        }));
    }

    /// The file holds `disk` now. A tab with nothing unsaved shows it; one with a draft keeps
    /// the draft and says the file changed. A file gone says nothing until a save writes it,
    /// and one back is compared with what the tab knew of it ([`Self::file_back`]).
    fn disk_read(&mut self, disk: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(disk) = disk else {
            return;
        };
        if self.saving || self.loading.is_some() {
            return;
        }
        let disk = self.read_disk_text(disk);
        if let Some(gone) = self.file_gone.take() {
            self.file_back(gone, disk, cx);
            cx.emit(ItemEvent::UpdateTab);
            cx.notify();
            return;
        }
        let Some(saved) = &self.saved_text else {
            return;
        };
        if disk == *saved {
            return;
        }
        if self.unsaved || self.disk_change.is_some() {
            if self.disk_change.is_none() {
                self.disk_change = Some(DiskChange {
                    based_on: Some(content_hash(saved)),
                    asked: false,
                });
            }
            self.set_saved(disk);
            self.sync_unsaved(cx);
        } else {
            self.set_saved(disk.clone());
            self.set_text(&disk, window, cx);
        }
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// The tab's file was gone and holds `disk` again (a `git switch` back), seen by a read or
    /// by a save. While it was gone the tab compared its text with nothing, so `disk` is
    /// compared with what the tab knew of the file instead: the tab's own text, or the text it
    /// was typed over (`gone.based_on`), is the file as the tab knew it and is taken as the
    /// file's text with no bar, the tab's text unsaved only when it differs from it. Other text
    /// was changed elsewhere, and the bar says so as for any change.
    fn file_back(&mut self, gone: GoneFile, disk: String, cx: &mut Context<Self>) {
        let the_tabs = {
            let buffer = self.editor.read(cx).buffer().read(cx).read(cx);
            let end = buffer.len();
            studio_ui::text::pieces_are(
                end.0,
                buffer.text_for_range(MultiBufferOffset(0)..end),
                &disk,
            )
        };
        let typed_over = gone.based_on.as_deref() == Some(content_hash(&disk).as_str());
        if !the_tabs && !typed_over {
            self.disk_change = Some(DiskChange {
                based_on: gone.based_on,
                asked: false,
            });
        }
        self.set_saved(disk);
        self.sync_unsaved(cx);
    }

    /// The bar's Save over it: the draft is written over the file's newer text.
    fn save_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if self.saving || self.disk_change.is_none() {
            return;
        }
        self.write_to(
            SaveTarget::File {
                path,
                expected: Expected::Anything,
            },
            window,
            cx,
        );
        self.focus_source(window, cx);
    }

    /// The bar's Use the file's text: the draft is replaced by what the file holds now, an
    /// edit ⌘Z takes back.
    fn take_disk_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(disk) = self.saved_text.clone() else {
            return;
        };
        if self.disk_change.take().is_none() {
            return;
        }
        self.set_text(&disk, window, cx);
        self.sync_unsaved(cx);
        self.focus_source(window, cx);
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// `disk`, a file's text as read, as the editor holds it, noting whether the file broke its
    /// lines with `\r\n` ([`as_edited`]). Before, a file with `\r\n` showed unsaved as soon as
    /// it opened, since the editor holds its line breaks as `\n`, so it never took the file's
    /// changes and a save wrote every line's break anew.
    fn read_disk_text(&mut self, disk: String) -> String {
        let (text, crlf) = as_edited(disk);
        self.crlf = crlf;
        text
    }

    /// Takes `text` as the file's text, which the tab's text is compared with.
    fn set_saved(&mut self, text: String) {
        self.saved_hash = Some(content_hash(&text));
        self.saved_text = Some(text);
    }

    /// Whether the editor holds `text`, compared where it lies: nothing is copied.
    fn holds_text(&self, text: &str, cx: &App) -> bool {
        let buffer = self.editor.read(cx).buffer().read(cx).read(cx);
        let end = buffer.len();
        studio_ui::text::pieces_are(
            end.0,
            buffer.text_for_range(MultiBufferOffset(0)..end),
            text,
        )
    }

    /// Whether the text differs from the file's, compared where it lies: a keystroke copies
    /// none of it.
    fn sync_unsaved(&mut self, cx: &App) {
        let Some(saved) = &self.saved_text else {
            self.unsaved = false;
            return;
        };
        self.unsaved = !self.holds_text(saved, cx);
    }

    /// ⌘S: writes the file this tab edits; a new query is saved in this graph's queries folder,
    /// named after its first declaration.
    fn save(
        &mut self,
        _: &studio_actions::query::Save,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_now(window, cx);
    }

    fn save_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A stored query lives on the server; there is no text here to save, so its values are
        // saved into its view, or as a new one (spec 024).
        if self.stored.is_some() {
            if self.saved_self(cx).is_some() {
                self.save_into_view(window, cx);
            } else {
                self.open_name_view(window, cx);
            }
            return;
        }
        // A scratch view's query is the view's, kept in settings: ⌘S saves it there, never to a
        // file, which would make the tab a file's and orphan the view. Save As is the way to a
        // file (spec 066).
        if self.path.is_none() && self.file_view.is_some() {
            self.save_into_view(window, cx);
            return;
        }
        // A file's view without its source shown has no edit of the file to save: ⌘S saves the
        // view (spec 066).
        if self.data_first() && !self.unsaved {
            self.save_into_view(window, cx);
            return;
        }
        // A file still being read has no text yet.
        if self.loading.is_some() {
            return;
        }
        if self.saving {
            // A file chosen to save as meanwhile is where this goes too.
            self.save_next.get_or_insert(None);
            return;
        }
        // The file changed on disk since the draft was typed over it: nothing is written over
        // it until the person says so, in the bar ⌘S moves the keyboard to.
        if let Some(change) = &mut self.disk_change {
            change.asked = true;
            window.focus(&self.file_focus, cx);
            cx.notify();
            return;
        }
        let target = match &self.path {
            Some(path) => SaveTarget::File {
                path: path.clone(),
                expected: match (&self.file_gone, &self.saved_text) {
                    (Some(_), _) => Expected::NoFile,
                    (None, Some(saved)) => Expected::Text(saved.clone()),
                    (None, None) => Expected::Anything,
                },
            },
            None => {
                let graph = self.session.read(cx).overrides_key();
                let name = gq_language::outline(&self.editor.read(cx).text(cx))
                    .declarations
                    .first()
                    .map(|d| d.name.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| format!("query-{}", self.number));
                SaveTarget::New {
                    dir: studio_settings::queries_dir(&graph),
                    name,
                }
            }
        };
        self.write_to(target, window, cx);
    }

    /// ⌘⇧S: writes the query to a file chosen in the system's save dialog.
    fn save_as(
        &mut self,
        _: &studio_actions::query::SaveAs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stored.is_some() {
            self.open_name_view(window, cx);
            return;
        }
        if self.loading.is_some() {
            return;
        }
        let graph = self.session.read(cx).overrides_key();
        let directory = self
            .path
            .as_ref()
            .and_then(|path| path.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| studio_settings::queries_dir(&graph));
        let suggested = self
            .path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "query.gq".to_owned());
        // The dialog opens in the graph's folder, made off the main thread first.
        let made = {
            let directory = directory.clone();
            cx.background_spawn(async move { std::fs::create_dir_all(&directory).ok() })
        };
        cx.spawn_in(window, async move |this, cx| {
            made.await;
            let Ok(chosen) = this.update(cx, |_, cx| {
                cx.prompt_for_new_path(&directory, Some(&suggested))
            }) else {
                return;
            };
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            // The dialog asked before replacing a file: whatever it holds is written over.
            let target = SaveTarget::File {
                path,
                expected: Expected::Anything,
            };
            this.update_in(cx, |this, window, cx| this.write_to(target, window, cx))
                .ok();
        })
        .detach();
    }

    /// Writes the text to `target` off the main thread, one write at a time. A file that no
    /// longer holds the text Studio last read or wrote is left as it is, and the bar says it
    /// changed.
    fn write_to(&mut self, target: SaveTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
        if self.saving {
            match target {
                SaveTarget::File {
                    path,
                    expected: Expected::Anything,
                } => self.save_next = Some(Some(path)),
                _ => {
                    self.save_next.get_or_insert(None);
                }
            }
            return;
        }
        self.saving = true;
        // A read made to see whether the file changed would answer for the text this replaces.
        self.disk_task = None;
        let text = self.editor.read(cx).text(cx);
        let written = if self.crlf {
            text.replace('\n', "\r\n")
        } else {
            text.clone()
        };
        let write = cx.background_spawn(async move {
            let path = match target {
                SaveTarget::File { path, expected } => {
                    // A file gone since is written again; one holding other text is not
                    // written over, nor one back where there was none, whatever it holds.
                    // One there that cannot be read as text is not taken for one gone, and is
                    // not written over. Before, it was, and the save replaced it.
                    let now = match expected {
                        Expected::Anything => None,
                        Expected::Text(_) | Expected::NoFile => read_text_file(&path).map_err(|why| {
                            std::io::Error::other(format!(
                                "{} is there but cannot be read ({why}), so it was not written over",
                                path.display()
                            ))
                        })?,
                    };
                    match (expected, now) {
                        (Expected::Text(expected), Some(now))
                            if as_edited(now.clone()).0 != expected =>
                        {
                            return Ok(Saved::Changed(now));
                        }
                        (Expected::NoFile, Some(now)) => return Ok(Saved::Changed(now)),
                        _ => {}
                    }
                    path
                }
                SaveTarget::New { dir, name } => {
                    return write_unused(&dir, &name, written.as_bytes()).map(Saved::Written);
                }
            };
            studio_settings::write_atomic(&path, written.as_bytes(), studio_settings::Access::Keep)
                .map(|()| Saved::Written(path))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = write.await;
            this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(Saved::Written(path)) => {
                        // A tab saved to another file than its view's is that file's tab, no
                        // longer the view's (spec 066).
                        if this.path.as_ref() != Some(&path) {
                            this.file_view = None;
                            this.ws.presentation.disown();
                        }
                        this.path = Some(path);
                        this.set_saved(text);
                        this.disk_change = None;
                        this.file_gone = None;
                        // Typing while it was written stays unsaved.
                        this.sync_unsaved(cx);
                        this.file_error = None;
                        crate::saved_queries_changed(cx);
                    }
                    Ok(Saved::Changed(now)) => {
                        match (this.read_disk_text(now), this.file_gone.take()) {
                            // The save expected no file and found it back, so nothing was written.
                            // Back as the tab knew it, the save goes on over it; changed elsewhere,
                            // the bar asks.
                            (now, Some(gone)) => {
                                this.file_back(gone, now, cx);
                                if let Some(change) = &mut this.disk_change {
                                    change.asked = true;
                                    this.save_next = None;
                                    window.focus(&this.file_focus, cx);
                                } else if this.unsaved {
                                    this.save_next.get_or_insert(None);
                                }
                            }
                            (now, None) => {
                                // Nothing was written: the draft stays, and the bar asks.
                                this.disk_change = Some(DiskChange {
                                    based_on: this.saved_hash.clone(),
                                    asked: true,
                                });
                                this.set_saved(now);
                                this.sync_unsaved(cx);
                                this.save_next = None;
                                window.focus(&this.file_focus, cx);
                            }
                        }
                    }
                    Err(error) => {
                        this.file_error = Some(format!("Could not save: {error}"));
                    }
                }
                cx.emit(ItemEvent::UpdateTab);
                cx.notify();
                match this.save_next.take() {
                    Some(Some(path)) => this.write_to(
                        SaveTarget::File {
                            path,
                            expected: Expected::Anything,
                        },
                        window,
                        cx,
                    ),
                    Some(None) => this.save_now(window, cx),
                    None => {}
                }
            })
            .ok();
        })
        .detach();
    }

    /// Replaces the draft, as when a remembered tab comes back. Text given is the tab's, even
    /// empty: the example read never replaces it.
    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.filled_example = true;
        self.editor
            .update(cx, |editor, cx| editor.set_text(text, window, cx));
    }

    fn schema(&self, cx: &App) -> Option<Arc<SchemaModel>> {
        self.session.read(cx).schema_model()
    }

    fn branch(&self, cx: &App) -> String {
        self.session.read(cx).branch.clone()
    }

    /// Fills an untouched, empty editor with a read over the schema's first node type.
    fn set_example(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.stored.is_some() || self.filled_example || !self.editor.read(cx).is_empty(cx) {
            return;
        }
        let Some(text) = self.schema(cx).and_then(|s| gq_language::example_read(&s)) else {
            return;
        };
        self.filled_example = true;
        self.editor.update(cx, |editor, cx| {
            editor.set_text(text, window, cx);
            // Put the cursor inside the query, so ⌘↵ runs it straight away.
            let at = gq_language::outline(&editor.text(cx))
                .declarations
                .first()
                .map_or(0, |declaration| declaration.range.start);
            editor.change_selections(SelectionEffects::no_scroll(), window, cx, |s| {
                s.select_ranges([MultiBufferOffset(at)..MultiBufferOffset(at)])
            });
        });
    }

    // ---- editing ----

    fn edited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The write waiting to be confirmed is the text as it was; an edit asks again.
        if self.pending_write.take().is_some() {
            cx.notify();
        }
        if self.saved_text.is_some() {
            // The tab's changed-since-saved dot follows the text: the tab and the window
            // around it draw again when it comes or goes, not at every key.
            let was = self.unsaved;
            self.sync_unsaved(cx);
            if self.unsaved != was {
                cx.emit(ItemEvent::UpdateTab);
            }
        }
        // An edit where the server's suggestion goes takes back its Apply.
        self.sync_server_fix(cx);
        self.schedule_check(window, cx);
        self.cursor_moved(window, cx);
        self.guard_ask(cx);
    }

    fn cursor_moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.current_place();
        let editor = self.editor.read(cx);
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        self.cursor = editor
            .selections
            .newest_anchor()
            .head()
            .to_offset(&snapshot)
            .0;
        self.guard_ask(cx);
        self.sync_params(window, cx);
        // A problem chosen by the keyboard or a click is let go once the cursor leaves it, or
        // moves at all when the problem has no place in the text.
        if let Some(index) = self.selected_problem
            && !self.problem_holds(index, self.cursor, cx)
        {
            self.selected_problem = None;
            self.redraw_problems(cx);
            cx.notify();
        }
        // The problem ⌘. fixes shows the key on its Fix button.
        self.sync_fix_shown(cx);
        // The toolbar and the status bar name the declaration under the cursor, and before
        // a run the result area shows its columns. Only a new declaration notifies: the tab
        // draws again anyway because its editor changed, and a notify on every key would draw
        // the rows again too. Two may share a name, so it is told by its place.
        if self.current_place() != before {
            self.redraw_expected(cx);
            cx.emit(ItemEvent::UpdateTab);
            cx.notify();
        }
    }

    /// The declaration under the cursor as the last check placed it: its name and start.
    fn current_place(&self) -> Option<(String, usize)> {
        let (declaration, _) = self.analysis.as_ref()?.query_at(self.cursor)?;
        Some((declaration.name.clone(), declaration.range.start))
    }

    /// Draws the problems list again: what it shows changed.
    fn redraw_problems(&self, cx: &mut Context<Self>) {
        self.problems.update(cx, |_, cx| cx.notify());
    }

    /// Notes the problem ⌘. fixes now, and draws the list again when it is another one.
    fn sync_fix_shown(&mut self, cx: &mut Context<Self>) {
        let now = self.fix_target(cx);
        if now != self.fix_shown {
            self.fix_shown = now;
            self.redraw_problems(cx);
        }
    }

    /// Where problem `index` is in the text now, when it has a place.
    fn problem_place(&self, index: usize, cx: &App) -> Option<std::ops::Range<usize>> {
        let place = self.problem_places.get(index)?.as_ref()?;
        let snapshot = self.snapshot(cx);
        Some(place.start.to_offset(&snapshot).0..place.end.to_offset(&snapshot).0)
    }

    /// Whether `offset` is in problem `index`'s place, its end included.
    fn problem_holds(&self, index: usize, offset: usize, cx: &App) -> bool {
        self.problem_place(index, cx)
            .is_some_and(|place| place.start <= offset && offset <= place.end)
    }

    /// Draws the result area again: what it shows changed. A notify of the tab alone leaves it
    /// as it was (`Part`).
    fn redraw_results(&self, cx: &mut Context<Self>) {
        self.results.update(cx, |_, cx| cx.notify());
    }

    /// Draws the result area again when it shows what the query under the cursor will return,
    /// which follows the cursor, the check and the branch.
    fn redraw_expected(&self, cx: &mut Context<Self>) {
        if matches!(self.ws.output, Output::Empty) {
            self.redraw_results(cx);
        }
    }

    /// Checks the text after typing pauses, off the main thread.
    fn schedule_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A check under a schema being read again would be replaced when it is in.
        let Some(schema) = self.schema(cx).filter(|_| self.stored.is_none()) else {
            self.check_task = None;
            return;
        };
        self.check_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(CHECK_DELAY).await;
            let Ok(text) = this.update(cx, |this, cx| this.editor.read(cx).text(cx)) else {
                return;
            };
            let checked = schema.clone();
            let analysis = cx
                .background_spawn(async move { Analysis::new(&checked, text) })
                .await;
            this.update_in(cx, |this, window, cx| {
                // Under another schema now: the check that schema scheduled is coming.
                if this
                    .schema(cx)
                    .is_some_and(|now| Arc::ptr_eq(&now, &schema) || now.source == schema.source)
                {
                    this.apply_analysis(Arc::new(analysis), window, cx);
                }
            })
            .ok();
        }));
    }

    fn apply_analysis(
        &mut self,
        analysis: Arc<Analysis>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A check of older text would underline the wrong places and offer the wrong
        // parameters; a newer one is coming.
        if !self.holds_text(&analysis.text, cx) {
            return;
        }
        let error = Color::Error.color(cx);
        let key = HighlightKey::ConsoleAnsiHighlight(DIAGNOSTIC_KEY);
        self.problem_places = self.editor.update(cx, |editor, cx| {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let places: Vec<Option<std::ops::Range<Anchor>>> = analysis
                .problems
                .iter()
                .map(|(_, range)| {
                    let range = range.as_ref()?;
                    Some(
                        snapshot.anchor_after(MultiBufferOffset(range.start))
                            ..snapshot.anchor_before(MultiBufferOffset(range.end)),
                    )
                })
                .collect();
            let ranges: Vec<_> = places.iter().flatten().cloned().collect();
            if ranges.is_empty() {
                editor.clear_highlights(key, cx);
            } else {
                editor.highlight_text(
                    key,
                    ranges,
                    HighlightStyle {
                        underline: Some(UnderlineStyle {
                            thickness: px(1.),
                            color: Some(error),
                            wavy: true,
                        }),
                        ..Default::default()
                    },
                    cx,
                );
            }
            places
        });
        // The problems are this check's: one chosen from the last is another's now. The list
        // is drawn again only when they are not the last check's, so typing that leaves them
        // as they were leaves the list too.
        let chosen = self.selected_problem.take().is_some();
        let same_problems = self
            .analysis
            .as_ref()
            .is_some_and(|before| before.problems == analysis.problems);
        let expected_before = self
            .current_query()
            .map(|(name, info)| (name.to_owned(), info.cloned()));
        // A tab named for the query it holds is renamed as the text is.
        let renamed = self
            .analysis
            .as_ref()
            .and_then(|before| before.first_name())
            != analysis.first_name();
        self.analysis = Some(analysis);
        if renamed {
            cx.emit(ItemEvent::UpdateTab);
        }
        if chosen || !same_problems {
            self.redraw_problems(cx);
        }
        self.sync_fix_shown(cx);
        self.drop_undeclared_params();
        self.sync_params(window, cx);
        self.sync_run_lines(cx);
        self.run_file_view(window, cx);
        // Before a run the result area shows what the declaration under the cursor returns;
        // otherwise a check leaves it alone.
        let expected_now = self
            .current_query()
            .map(|(name, info)| (name.to_owned(), info.cloned()));
        if expected_before != expected_now {
            self.redraw_expected(cx);
        }
        // What the declaration returns, in the status bar, follows the check.
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// Lets go of the input of a parameter no declaration declares any more, once a check read
    /// every declaration: one that does not parse may still declare it, and its value stays.
    fn drop_undeclared_params(&mut self) {
        let Some(analysis) = &self.analysis else {
            return;
        };
        if self.stored.is_some() || !analysis.read_every_declaration() {
            return;
        }
        let declared: collections::HashSet<&str> = analysis
            .queries
            .iter()
            .flatten()
            .flat_map(|info| info.params.iter().map(|(name, ..)| name.as_str()))
            .collect();
        self.params
            .retain(|name, _| declared.contains(name.as_str()));
    }

    /// Puts a run line above each declaration, when the declarations changed since the lines
    /// were placed; anchored to the text, the lines move with edits in between. Lines whose
    /// anchors no longer sit where their declarations start are placed again: text pasted over
    /// them all collapses their anchors to one place, the names unchanged.
    fn sync_run_lines(&mut self, cx: &mut Context<Self>) {
        let Some(analysis) = self.analysis.clone() else {
            return;
        };
        let names: Vec<String> = analysis
            .outline
            .declarations
            .iter()
            .map(|d| d.name.clone())
            .collect();
        // The check is of the text as it is now (`apply_analysis`), so its offsets are this
        // text's.
        let in_place = {
            let snapshot = self.editor.read(cx).buffer().read(cx).snapshot(cx);
            self.run_line_starts
                .iter()
                .map(|at| at.to_offset(&snapshot).0)
                .eq(analysis.outline.declarations.iter().map(|d| d.range.start))
        };
        if names == self.run_line_names && in_place {
            return;
        }
        let this = cx.entity().downgrade();
        let old: collections::HashSet<CustomBlockId> = self.run_lines.drain(..).collect();
        let (lines, starts) = self.editor.update(cx, |editor, cx| {
            editor.remove_blocks(old, None, cx);
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let starts: Vec<Anchor> = analysis
                .outline
                .declarations
                .iter()
                // After: text typed just before a declaration stays above its run line.
                .map(|declaration| {
                    snapshot.anchor_after(MultiBufferOffset(declaration.range.start))
                })
                .collect();
            let blocks: Vec<BlockProperties<editor::Anchor>> = analysis
                .outline
                .declarations
                .iter()
                .zip(&starts)
                .enumerate()
                .map(|(index, (declaration, at))| {
                    let this = this.clone();
                    let name = declaration.name.clone();
                    let at = *at;
                    BlockProperties {
                        placement: BlockPlacement::Above(at),
                        height: Some(1),
                        style: BlockStyle::Flex,
                        priority: 0,
                        render: std::sync::Arc::new(move |block: &mut BlockContext| {
                            let note = this.upgrade().and_then(|editor| {
                                editor.read(block.app).last_runs.get(&name).cloned()
                            });
                            let editor = this.clone();
                            run_line(note, index, block, move |window, cx| {
                                editor
                                    .update(cx, |editor, cx| {
                                        editor.run_declaration(index, window, cx)
                                    })
                                    .ok();
                            })
                        }),
                    }
                })
                .collect();
            (editor.insert_blocks(blocks, None, cx), starts)
        });
        self.run_lines = lines;
        self.run_line_starts = starts;
        self.run_line_names = names;
    }

    /// The run line's click: run the declaration it sits above, where it is now.
    fn run_declaration(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(start) = self
            .run_line_starts
            .get(index)
            .map(|at| self.offset_of(at, cx))
        else {
            return;
        };
        self.jump_to(start, window, cx);
        // The editor reports the moved cursor later; run what the line sits above now.
        self.cursor = start;
        self.run(&Run, window, cx);
    }

    fn note_run(&mut self, name: Option<&str>, note: RunNote) {
        if let Some(name) = name {
            self.last_runs.insert(name.to_owned(), note);
        }
    }

    // ---- stored queries (spec 007) ----

    /// The stored query this tab runs, when it is a stored query's tab.
    /// The saved view this tab is, as settings hold it now; `None` for a stored query's own
    /// tab, a view deleted since, or any other query.
    fn saved_self(&self, cx: &App) -> Option<studio_settings::SavedView> {
        let id = self.view_id()?;
        let graph = self.session.read(cx).overrides_key();
        cx.try_global::<studio_settings::StudioSettings>()?
            .view(&graph, id)
            .cloned()
    }

    /// The stored query and the parameters' values as a view keeps them: each as the run would
    /// send it, an empty optional one left out, and one that does not read as its type as its
    /// text, so the person's typing is kept as it is.
    fn view_query(&self, cx: &App) -> Option<studio_settings::ViewQuery> {
        let Some(stored) = self.stored.as_ref() else {
            let view = self.file_view.as_ref()?;
            return self.file_query(&view.name, cx);
        };
        let mut params = stored.pending.clone();
        for param in &stored.entry.params {
            let Some(input) = self.params.get(&param.name) else {
                continue;
            };
            let text = input.read(cx).text(cx);
            match gq_language::param_value(&param.name, &param_type(param), param.nullable, &text) {
                Ok(Some(value)) => {
                    params.insert(param.name.clone(), value);
                }
                Ok(None) => {}
                Err(_) => {
                    params.insert(param.name.clone(), Value::String(text));
                }
            }
        }
        Some(studio_settings::ViewQuery::stored(stored.entry.name.clone()).with_params(params))
    }

    /// The saved view this tab is, by id: a stored query's view, or a file's.
    fn view_id(&self) -> Option<&str> {
        match (&self.stored, &self.file_view) {
            (Some(stored), _) => stored.view.as_deref(),
            (None, Some(view)) => Some(&view.id),
            (None, None) => None,
        }
    }

    /// The query `name` of this tab and the values its parameters' inputs hold, as a view keeps
    /// them, the way [`Self::view_query`] keeps a stored query's: the file's query when the tab
    /// edits a file, and else the one declaration written here, with what it needs ahead of it
    /// and nothing else of the editor's text (spec 065).
    fn file_params(&self, name: &str, cx: &App) -> Map<String, Value> {
        let mut params = self.view_values.clone();
        let declared = self
            .analysis
            .as_ref()
            .and_then(|analysis| analysis.query_named(name))
            .map(|info| info.params.clone())
            .unwrap_or_default();
        for (param, ty, nullable) in &declared {
            let Some(input) = self.params.get(param) else {
                continue;
            };
            let text = input.read(cx).text(cx);
            match gq_language::param_value(param, ty, *nullable, &text) {
                Ok(Some(value)) if !value.is_null() => {
                    params.insert(param.clone(), value);
                }
                Ok(_) => {
                    params.remove(param);
                }
                Err(_) => {
                    params.insert(param.clone(), Value::String(text));
                }
            }
        }
        params
    }

    /// The query `name` of this tab as a view keeps it: by the file when the tab edits one, else
    /// the declaration itself. `None` when the editor has no such declaration.
    fn file_query(&self, name: &str, cx: &App) -> Option<studio_settings::ViewQuery> {
        let params = self.file_params(name, cx);
        let query = match &self.path {
            Some(path) => {
                studio_settings::ViewQuery::file(path.to_string_lossy().into_owned(), name)
            }
            None => studio_settings::ViewQuery::inline(self.declaration_text(name, cx)?, name),
        };
        Some(query.with_params(params))
    }

    /// The text that runs the query `name` of the editor on its own: its declaration and the
    /// settings ahead of it.
    fn declaration_text(&self, name: &str, cx: &App) -> Option<String> {
        let source = self.editor.read(cx).text(cx);
        let outline = gq_language::outline(&source);
        let declaration = outline.declarations.iter().find(|d| d.name == name)?;
        Some(outline.runnable_text(&source, declaration))
    }

    /// Makes this tab the saved view `id` of the query `name` it holds, with `values` in its
    /// parameters; with `run`, asks for its answer, which runs once the file is read and checked
    /// (spec 024, 065, 066).
    ///
    /// A tab is one view of one thing. It is made the view's, once: showing the view it already
    /// is changes nothing (the person's unsaved changes stay) beyond asking for its answer, and
    /// another view is another tab (`view:<id>`), never this one. Nothing the tab held before it
    /// took its view stays: its answer, selection, values and arrangement.
    pub fn show_view(
        &mut self,
        id: String,
        name: String,
        values: Map<String, Value>,
        run: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(current) = &self.file_view {
            if current.id == id {
                if run {
                    self.show_answer_of_view(window, cx);
                }
                return Ok(());
            }
            return Err(format!(
                "This tab is the view “{}”. Another view opens in a tab of its own.",
                self.saved_self(cx)
                    .map(|view| view.name)
                    .unwrap_or_else(|| current.name.clone())
            ));
        }
        self.pending_write = None;
        let replaced = self.ws.clear();
        if matches!(replaced, Output::Rows(_)) {
            cx.background_spawn(async move { drop(replaced) }).detach();
        }
        self.redraw_results(cx);
        for input in self.params.values() {
            input.update(cx, |input, cx| input.set_text("", window, cx));
        }
        self.view_values.clear();
        // Arranged as the view says, over the answer when it comes (spec 065).
        let graph = self.session.read(cx).overrides_key();
        let arrangement = cx
            .try_global::<studio_settings::StudioSettings>()
            .and_then(|settings| settings.view(&graph, &id))
            .map(|saved| saved.arrangement())
            .unwrap_or_default();
        self.ws.presentation = Presentation::unowned();
        self.ws
            .presentation
            .own(AnswerKey::Query(name.clone()), arrangement);
        self.arrange_ui.draft = None;
        self.file_view = Some(FileView {
            id,
            name,
            changed: false,
        });
        self.fill_params(&values, window, cx);
        if run {
            self.ask_view_answer(cx);
        }
        if self.loading.is_none() {
            self.start_file_view(window, cx);
        }
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
        Ok(())
    }

    /// Asks for the answer of the view this tab is, as the tab stands: it runs when the check
    /// finds the tab so (`run_file_view`) and is dropped if the graph, branch or snapshot, or
    /// the view, has changed by then.
    fn ask_view_answer(&mut self, cx: &App) {
        let Some(view) = &self.file_view else {
            return;
        };
        let ask = Ask {
            what: Asked::View {
                id: view.id.clone(),
                query: view.name.clone(),
            },
            context: self.read_context(cx),
            bound: None,
        };
        self.ws.execution.ask(ask);
    }

    /// The person asked for the answer of the view this tab shows, which was opened only to look:
    /// it runs once, if nothing is shown yet.
    pub fn show_answer_of_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.ws.output, Output::Empty)
            || self.ws.execution.is_running()
            || self.file_view.is_none()
        {
            return;
        }
        self.ask_view_answer(cx);
        // The cursor goes to the view's query, which the check then runs, wherever it was.
        self.start_file_view(window, cx);
    }

    /// The file's text is in: the cursor goes to the view's query, which the next check gives
    /// its parameters and, when the view's answer was asked for, runs.
    fn start_file_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = &self.file_view else {
            return;
        };
        let source = self.editor.read(cx).text(cx);
        let outline = gq_language::outline(&source);
        let Some(declaration) = outline.declarations.iter().find(|d| d.name == view.name) else {
            let text = format!(
                "This file no longer declares the query {}, which the view runs.",
                view.name
            );
            // What was asked for cannot run: drop it rather than keep it for a later query of
            // that name.
            self.ws.execution.held_ask(|_| false);
            self.say(studio_workspace::ToastKind::Error, text, window, cx);
            return;
        };
        let start = declaration.range.start;
        let range = declaration.range.clone();
        self.jump_to(start, window, cx);
        self.cursor = start;
        // A view's ask is for this draft and this declaration, as the person left the inputs:
        // anything after it that moves off them takes the ask back (`guard_ask`).
        let params = self.param_texts(cx);
        self.ws.execution.bind_ask(Bound {
            text: source.into(),
            range,
            params,
        });
        self.schedule_check(window, cx);
    }

    /// A parameter input was edited: an input the ask was not bound with, or one that no longer
    /// holds its text, is the person's, and the ask is taken back.
    fn param_edited(&mut self, name: &str, cx: &App) {
        let text = self.params.get(name).map(|input| input.read(cx).text(cx));
        self.ws.execution.held_ask(|ask| {
            ask.bound
                .as_ref()
                .is_none_or(|bound| bound.params.get(name) == text.as_ref())
        });
    }

    /// Each parameter input's text.
    fn param_texts(&self, cx: &App) -> BTreeMap<String, String> {
        self.params
            .iter()
            .map(|(name, input)| (name.clone(), input.read(cx).text(cx)))
            .collect()
    }

    /// Takes back a bound ask the tab no longer is: the text is not the draft it was made
    /// against, the cursor is outside its declaration, or an input changed. Called at every
    /// edit and cursor move, so a change undone before the check still cancels.
    fn guard_ask(&mut self, cx: &App) {
        let Some(bound) = self.ws.execution.bound().cloned() else {
            return;
        };
        let params = self.param_texts(cx);
        let holds = self.holds_text(&bound.text, cx)
            && (bound.range.start..=bound.range.end).contains(&self.cursor)
            && bound
                .params
                .iter()
                .all(|(name, text)| params.get(name) == Some(text));
        self.ws.execution.held_ask(|_| holds);
    }

    /// After a check: the view's answer, when asked for, runs once the tab is still as it was
    /// asked (the same graph, branch and snapshot, the same view), its query is the one under the
    /// cursor and its parameters have inputs, and only after it is checked to be a read (spec
    /// 065): a view is made of reads, but a file changed since, or a setting edited by hand, can
    /// name a query that writes, and opening a view never asks for a write. An ask the tab no
    /// longer matches is dropped here, not run.
    fn run_file_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = &self.file_view else {
            return;
        };
        let (id, name) = (view.id.clone(), view.name.clone());
        let context = self.read_context(cx);
        let held = self.ws.execution.held_ask(|ask| {
            matches!(&ask.what, Asked::View { id: asked, .. } if *asked == id)
                && ask.context == context
        });
        // An ask not yet bound waits for the text; one bound runs only on its own draft.
        let Some(bound) = held.and_then(|ask| ask.bound) else {
            return;
        };
        if !self.holds_text(&bound.text, cx)
            || self.current_query().map(|(name, _)| name) != Some(name.as_str())
        {
            return;
        }
        self.ws.execution.take_ask();
        // What a scratch view keeps is one read, whatever else its tab holds as a draft: the
        // view's own saved text is checked, and `not_a_read` the one declaration that runs.
        let kept = self
            .saved_self(cx)
            .and_then(|view| match view.query?.source {
                studio_settings::ViewSource::Inline(text) => {
                    gq_language::single_read(&text, &name).err()
                }
                _ => None,
            });
        if let Some(why) = kept.or_else(|| self.not_a_read(&name, cx)) {
            let text = format!("The view was not run: {why}.");
            return self.say(studio_workspace::ToastKind::Error, text, window, cx);
        }
        // Opened to be looked at, it goes to the mode it was last shown in once the rows are in
        // and hold nodes (spec 061).
        self.ws.present = self
            .saved_self(cx)
            .map(|view| view.shape)
            .filter(|shape| *shape != studio_settings::ViewShape::Table)
            .map(|shape| (shape, window.window_handle()));
        self.note_view_changed(cx);
        self.run(&Run, window, cx);
    }

    /// Why the query `name` of this tab is not one read that a view may run, or `None` when it
    /// is: judged from its words, and by the compiler when the check has said (spec 065). A
    /// scratch tab's text must be that one query and nothing else.
    fn not_a_read(&self, name: &str, cx: &App) -> Option<String> {
        let source = self.editor.read(cx).text(cx);
        let text = self.declaration_text(name, cx)?;
        // The one declaration is what a view keeps, whatever else the editor holds.
        if let Err(why) = gq_language::single_read(&text, name) {
            return Some(format!("{name} is not one read ({why})"));
        }
        let checked = self.schema(cx).and_then(|schema| {
            self.analysis
                .as_ref()
                .filter(|analysis| analysis.is_of(&source, &schema))
                .and_then(|analysis| analysis.query_named(name))
                .map(|info| info.is_mutation)
        });
        let mutation = checked.unwrap_or_else(|| gq_language::looks_like_mutation(&text));
        mutation.then(|| format!("{name} changes data, and a view only reads"))
    }

    /// Whether the answer shown was read with other than what the tab holds now: another
    /// query, text or values (spec 065). A view made then would keep what the person sees only
    /// by chance, so saving says to run again first.
    fn answer_differs_from_tab(&self, cx: &App) -> Option<String> {
        let Output::Rows(rows) = &self.ws.output else {
            return None;
        };
        // A tab that cannot be run as it stands differs from what was run: fail closed.
        let live = match self.prepare(false, cx) {
            Ok(live) => live,
            Err(why) => {
                return Some(format!(
                    "This tab cannot be run as it stands ({}), so the answer shown cannot be \
                     checked against it. Fix it, run it again, then save.",
                    why.trim_end_matches('.')
                ));
            }
        };
        (RanFrom::new(&live) != rows.ran).then(|| {
            "The answer shown was read with another query or other values than this tab holds \
             now. Run it again, then save, so the view keeps what you see."
                .to_owned()
        })
    }

    /// Why the answer shown cannot be saved into this view: it is another query's (spec 066).
    fn other_answer_refusal(&self, view: &str) -> Option<String> {
        self.shows_other_answer().then(|| {
            format!(
                "The answer shown is of another query than “{view}”. Run the view's query \
                 again, then save, or save this answer as a new view."
            )
        })
    }

    /// Whether this view's tab shows other values than the view as saved.
    fn view_changed(&self, cx: &App) -> bool {
        self.saved_self(cx).is_some_and(|saved| {
            !match (&saved.query, self.view_query(cx)) {
                (Some(saved), Some(shown)) => saved.same_as(&shown),
                (saved, shown) => saved.is_none() && shown.is_none(),
            } || !saved.arrangement().same_as(&self.ws.presentation.owners())
        })
    }

    /// Redraws the tab when whether it differs from its view changed since it last said so.
    fn note_view_changed(&mut self, cx: &mut Context<Self>) {
        let changed = self.view_changed(cx);
        let shown = match (&mut self.stored, &mut self.file_view) {
            (Some(stored), _) => &mut stored.view_changed,
            (None, Some(view)) => &mut view.changed,
            (None, None) => return,
        };
        if *shown != changed {
            *shown = changed;
            cx.emit(ItemEvent::UpdateTab);
            cx.notify();
        }
    }

    /// What a view saved from this tab does: the tab becomes it, or, for a file's tab, a tab of
    /// the view opens beside it. It runs after the modal that saved it has finished (`defer`), in
    /// the window it was saved in.
    fn becoming_view(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl Fn(String, &mut App) + 'static + use<> {
        let editor = cx.entity().downgrade();
        let handle = window.window_handle();
        move |id, cx| {
            let editor = editor.clone();
            cx.defer(move |cx| {
                handle
                    .update(cx, |_, window, cx| {
                        let opens = editor
                            .update(cx, |editor, cx| editor.become_view(id.clone(), window, cx))
                            .ok()
                            .flatten();
                        // A file's tab stays the file's: its view opens beside it, with the answer
                        // it hands over, once the tab is no longer being changed (the workspace
                        // reads every tab to find the one a key names).
                        if let (Some((path, answer)), Some(workspace)) =
                            (opens, studio_workspace::workspace_for(window))
                        {
                            workspace.update(cx, |workspace, cx| {
                                crate::open_file_view(
                                    workspace,
                                    path,
                                    &id,
                                    None,
                                    false,
                                    false,
                                    Some(answer),
                                    window,
                                    cx,
                                );
                            });
                        }
                    })
                    .ok();
            });
        }
    }

    /// A view was just saved from this tab (spec 066). A stored question's tab and a scratch
    /// tab become it, as before. A file's tab does not: the file stays open as it is, and the view
    /// opens in a tab of its own, `view:<id>`, which takes the answer shown (it is the view's
    /// own) and shows it without reading the graph again. The file is never written.
    fn become_view(
        &mut self,
        id: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(std::path::PathBuf, ResultWorkspace)> {
        if let Some(stored) = &mut self.stored {
            stored.view = Some(id);
            stored.view_changed = false;
            let owner = AnswerKey::Query(stored.entry.name.clone());
            self.ws.presentation.adopt_owner(owner);
        } else {
            let graph = self.session.read(cx).overrides_key();
            let name = cx
                .try_global::<studio_settings::StudioSettings>()
                .and_then(|settings| settings.view(&graph, &id))
                .and_then(|view| view.query.as_ref())
                .map(|query| query.name.clone())
                .unwrap_or_default();
            if let Some(path) = self.path.clone() {
                let handed = self.ws.hand_over();
                self.redraw_results(cx);
                cx.notify();
                return Some((path, handed));
            }
            self.file_view = Some(FileView {
                id,
                name: name.clone(),
                changed: false,
            });
            self.ws.presentation.adopt_owner(AnswerKey::Query(name));
            // The text the person was writing stays in front of them: nothing moves under them
            // (constitution V).
            self.source_shown = true;
        }
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
        None
    }

    /// Takes the answer another tab had of this view's query, with its selection and arrangement:
    /// a view saved from a file's tab shows the answer it was saved from.
    pub(crate) fn adopt_answer(&mut self, handed: ResultWorkspace, cx: &mut Context<Self>) {
        let owner = self
            .file_view
            .as_ref()
            .map(|view| AnswerKey::Query(view.name.clone()));
        self.ws.output = handed.output;
        self.ws.selected = handed.selected;
        self.ws.presentation = handed.presentation;
        if let Some(owner) = owner {
            self.ws.presentation.adopt_owner(owner);
        }
        self.redraw_results(cx);
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// Saves the values this view's tab shows into the view.
    fn save_into_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(saved), Some(query)) = (self.saved_self(cx), self.view_query(cx)) else {
            return;
        };
        // The view keeps what the answer was read with, and a view only reads (spec 065).
        let refusal = self
            .other_answer_refusal(&saved.name)
            .or_else(|| self.answer_differs_from_tab(cx))
            .or_else(|| {
                let name = (!query.name.is_empty()).then_some(query.name.as_str())?;
                self.not_a_read(name, cx)
            });
        if let Some(why) = refusal {
            return self.say(studio_workspace::ToastKind::Info, why, window, cx);
        }
        // The arrangement of the answer shown is the view's own: any other answer was refused.
        let arrangement = self.ws.presentation.owners();
        if saved
            .query
            .as_ref()
            .is_some_and(|saved| saved.same_as(&query))
            && saved.arrangement().same_as(&arrangement)
        {
            return;
        }
        let graph = self.session.read(cx).overrides_key();
        // Only this view takes it: the stored question, and every other view of it, stay as
        // they are (spec 063).
        let shown = studio_settings::SavedView {
            query: Some(query),
            ..saved.clone()
        }
        .arranged(arrangement);
        let id = saved.key();
        studio_settings::update(cx, move |settings| {
            settings.update_view(&graph, &id, &shown);
        });
        self.note_view_changed(cx);
    }

    /// Shows the view's values as they were saved.
    fn revert_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(saved) = self.saved_self(cx).filter(|_| self.view_changed(cx)) else {
            return;
        };
        let arrangement = saved.arrangement();
        let query = saved.query;
        let values = query.as_ref().map(|q| q.params.clone()).unwrap_or_default();
        // A scratch view holds its query: it comes back as saved too.
        if self.path.is_none()
            && let Some(studio_settings::ViewSource::Inline(text)) =
                query.as_ref().map(|query| &query.source)
        {
            self.set_text(text, window, cx);
        }
        self.ws.presentation.set_owners(arrangement);
        self.reproject(cx);
        // A parameter the view keeps no value for is emptied.
        for (name, input) in &self.params {
            if !values.contains_key(name) {
                input.update(cx, |input, cx| input.set_text("", window, cx));
            }
        }
        self.fill_params(&values, window, cx);
        self.note_view_changed(cx);
    }

    /// Asks for a name and saves the stored query with these values as a new view, which this
    /// tab becomes. A stored query that changes data is no view's source.
    pub(crate) fn open_name_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stored) = &self.stored else {
            return self.open_name_file_view(window, cx);
        };
        let Some(workspace) = studio_workspace::workspace_for(window) else {
            return;
        };
        if stored.entry.mutation {
            let name = stored.entry.name.clone();
            workspace.update(cx, |workspace, cx| {
                workspace.show_toast(
                    studio_workspace::ToastKind::Info,
                    format!("{name} changes data, so it cannot be a view; a view only reads."),
                    cx,
                )
            });
            return;
        }
        let Some(query) = self.view_query(cx) else {
            return;
        };
        if let Some(why) = self.answer_differs_from_tab(cx) {
            return self.say(studio_workspace::ToastKind::Info, why, window, cx);
        }
        let arrangement = self.arrangement_in_use();
        let graph = self.session.read(cx).overrides_key();
        let become_view = self.becoming_view(window, cx);
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_modal(window, cx, |window, cx| {
                crate::name_view::NameViewModal::new(
                    graph,
                    query,
                    arrangement,
                    become_view,
                    window,
                    cx,
                )
            });
        });
    }

    /// The query a new view of this tab keeps, or why none can be: the one the answer shown was
    /// read with (never what the editor, the cursor or the inputs hold since), a file's query by
    /// the file when it is saved, and else the declaration itself, held by the view (spec 065).
    fn source_to_keep(&self, cx: &App) -> Result<studio_settings::ViewQuery, String> {
        if self.loading.is_some() {
            return Err("The file is still being read.".into());
        }
        if let Some(why) = self.answer_differs_from_tab(cx) {
            return Err(why);
        }
        let (name, text, params) = match &self.ws.output {
            Output::Rows(rows) => {
                let ran = &rows.ran;
                match (&ran.name, ran.statement) {
                    (Some(name), false) if ran.stored.is_none() => {
                        (name.clone(), ran.text.clone(), ran.params.clone())
                    }
                    _ => {
                        return Err(
                            "Only the answer of a query can be a view, not a statement's or a \
                             plan."
                                .into(),
                        );
                    }
                }
            }
            _ => {
                // Nothing is shown: the declaration under the cursor, as the text says now.
                let source = self.editor.read(cx).text(cx);
                let outline = gq_language::outline(&source);
                let Some(declaration) = outline
                    .declaration_at(self.cursor)
                    .filter(|declaration| !declaration.name.is_empty())
                else {
                    return Err("Put the cursor in the query to save as a view.".into());
                };
                let name = declaration.name.clone();
                let text = outline.runnable_text(&source, declaration);
                (name.clone(), text, self.file_params(&name, cx))
            }
        };
        if let Some(why) = self.not_a_read(&name, cx) {
            return Err(format!("{why}."));
        }
        match &self.path {
            Some(path) => {
                if self.unsaved || self.file_gone.is_some() || self.disk_change.is_some() {
                    return Err(
                        "Save the file first: a view of a file's query runs the file as saved."
                            .into(),
                    );
                }
                Ok(
                    studio_settings::ViewQuery::file(path.to_string_lossy().into_owned(), name)
                        .with_params(params),
                )
            }
            None => Ok(studio_settings::ViewQuery::inline(text, name).with_params(params)),
        }
    }

    /// Asks for a name and saves the query this tab's answer was read with as a new view, which
    /// this tab becomes: a file's query by its file, and a scratch tab's by the query itself, so
    /// it needs no file (spec 065). A query that changes data is no view's source.
    fn open_name_file_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use studio_workspace::ToastKind;
        let query = match self.source_to_keep(cx) {
            Ok(query) => query,
            Err(why) => return self.say(ToastKind::Info, why, window, cx),
        };
        let Some(workspace) = studio_workspace::workspace_for(window) else {
            return;
        };
        let arrangement = self.arrangement_in_use();
        let graph = self.session.read(cx).overrides_key();
        let become_view = self.becoming_view(window, cx);
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_modal(window, cx, |window, cx| {
                crate::name_view::NameViewModal::new(
                    graph,
                    query,
                    arrangement,
                    become_view,
                    window,
                    cx,
                )
            });
        });
    }

    /// This tab is a saved view of a file's query or a scratch query: the views whose source is
    /// text, which Edit source shows.
    fn is_source_view(&self) -> bool {
        self.stored.is_none() && self.file_view.is_some()
    }

    /// The tab shows the view's answer and its controls, and not the text of its query: a saved
    /// view of a file's or a scratch query until Edit source (spec 066). A stored question and a
    /// tab that is no view show what they always did.
    fn data_first(&self) -> bool {
        self.is_source_view() && !self.source_shown
    }

    /// Edit source: shows the view's query beside its answer, or hides it again. What was typed
    /// stays in the tab either way, and a file edited is protected as it is in any file's tab.
    fn toggle_source(&mut self, _: &ToggleSource, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_source_view() {
            return;
        }
        self.source_shown = !self.source_shown;
        let focus = if self.source_shown {
            self.editor_focus.clone()
        } else {
            self.results_focus.clone()
        };
        window.focus(&focus, cx);
        cx.emit(ItemEvent::UpdateTab);
        self.redraw_results(cx);
        cx.notify();
    }

    /// Shows the query of this view beside its answer, as it is restored.
    pub(crate) fn set_source_shown(&mut self, shown: bool) {
        self.source_shown = shown && self.is_source_view();
    }

    /// Save, Save as new view and Revert, while a view's tab shows other values than the view
    /// as saved.
    fn render_view_changes(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.view_changed(cx) {
            return None;
        }
        // Save, Save as new view… and Revert keep their words until the tab is narrow: it is the
        // other buttons that make room for them (`compact`), not these that make room.
        let narrow = studio_ui::ds::compact_toolbar(self.toolbar_width.get(), COMPACT_BELOW);
        let focus = self.main_focus(cx);
        // In a file's tab with its source shown ⌘S saves the file: the view's buttons name no key
        // there.
        let keys = self.stored.is_some() || self.path.is_none() || self.data_first();
        let tip = move |text: &'static str, action: Box<dyn gpui::Action>| {
            let focus = focus.clone();
            move |_: &mut Window, cx: &mut App| {
                if keys {
                    studio_ui::ds::tooltip_for_action_in_view(text, action.as_ref(), &focus, cx)
                } else {
                    studio_ui::ds::tooltip_view(text, cx)
                }
            }
        };
        Some(
            h_flex()
                .gap(px(space::XS))
                .child(
                    studio_ui::ds::button("save-view", "Save")
                        .style(ButtonStyle::Tinted(ui::TintColor::Accent))
                        .tip_fn(tip("Save these values into the view", Box::new(Save)))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.save_into_view(window, cx)),
                        ),
                )
                .child(
                    studio_ui::ds::button(
                        "save-view-as",
                        if narrow { "" } else { "Save as new view…" },
                    )
                    .style(ButtonStyle::Subtle)
                    .start_icon(Icon::new(IconName::Copy))
                    .tip_fn(tip(
                        "Keep the view as it was and save these values as another",
                        Box::new(SaveAs),
                    ))
                    .on_click(cx.listener(|this, _, window, cx| this.open_name_view(window, cx))),
                )
                .child(
                    studio_ui::ds::button("revert-view", if narrow { "" } else { "Revert" })
                        .style(ButtonStyle::Subtle)
                        .start_icon(Icon::new(IconName::RotateCcw))
                        .tip_fn(tip(
                            "Show the view's values as they were saved",
                            Box::new(RevertView),
                        ))
                        .on_click(cx.listener(|this, _, window, cx| this.revert_view(window, cx))),
                )
                .into_any_element(),
        )
    }

    pub fn stored_name(&self) -> Option<&str> {
        self.stored
            .as_ref()
            .map(|stored| stored.entry.name.as_str())
    }

    /// Where the keyboard goes in this tab: the editor; in a stored query's tab its first
    /// parameter, else the results.
    fn main_focus(&self, cx: &App) -> FocusHandle {
        match &self.stored {
            None if self.data_first() => self
                .shown_params()
                .into_iter()
                .flatten()
                .find_map(|(name, _, _)| self.params.get(&name))
                .map(|input| input.focus_handle(cx))
                .unwrap_or_else(|| self.results_focus.clone()),
            None => self.editor.focus_handle(cx),
            Some(stored) => stored
                .entry
                .params
                .iter()
                .find_map(|param| self.params.get(&param.name))
                .map(|input| input.focus_handle(cx))
                .unwrap_or_else(|| self.results_focus.clone()),
        }
    }

    /// An input for each of the stored query's parameters, kept by name like a query's.
    fn sync_stored_params(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stored) = &mut self.stored else {
            return;
        };
        for param in stored.entry.params.clone() {
            if self.params.contains_key(&param.name) {
                continue;
            }
            // What it takes, in words: "a whole number", "a date, like 2026-12-31" (spec 060).
            let placeholder = if param.nullable {
                format!("{}, or leave empty", param.expects())
            } else {
                param.expects().to_owned()
            };
            let placeholder = placeholder.as_str();
            let text = stored
                .pending
                .remove(&param.name)
                .map(|value| gq_language::input::edit_text(&value));
            let input = param_input(placeholder, text, window, cx);
            // A view's tab says when its values differ from the view's.
            let key = param.name.clone();
            self._subscriptions.push(cx.subscribe(
                &input,
                move |this, _, event: &EditorEvent, cx| {
                    if let EditorEvent::BufferEdited = event {
                        this.param_edited(&key, cx);
                        this.note_view_changed(cx);
                    }
                },
            ));
            self.params.insert(param.name, input);
        }
    }

    /// Fills parameters from `values`, a remembered tab's. An input shows its value as the text
    /// a field edits it with (a string as it is), which the input reads back. A parameter with
    /// no input yet, as before the catalog is read, takes its value when its input is made.
    pub fn fill_params(
        &mut self,
        values: &Map<String, Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (name, value) in values {
            match self.params.get(name) {
                Some(input) => {
                    let text = gq_language::input::edit_text(value);
                    input.update(cx, |input, cx| input.set_text(text, window, cx));
                }
                None => match &mut self.stored {
                    Some(stored) => {
                        stored.pending.insert(name.clone(), value.clone());
                    }
                    None => {
                        self.view_values.insert(name.clone(), value.clone());
                    }
                },
            }
        }
        cx.notify();
    }

    /// The graph's catalog was read again: the tab takes its stored query's parameters as they
    /// are now, or says the graph no longer serves it.
    fn catalog_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.stored_name().map(str::to_owned) else {
            return;
        };
        let session = self.session.read(cx);
        if session.stored_queries.loaded().is_none() {
            return;
        }
        let entry = session.stored_query(&name);
        if let Some(stored) = &mut self.stored {
            stored.gone = entry.is_none();
            stored.known = entry.is_some();
            if let Some(entry) = entry {
                stored.entry = entry;
            }
        }
        self.sync_stored_params(window, cx);
        // Before a run, the result area says whether the query writes.
        self.redraw_expected(cx);
        self.show_pending_answer(window, cx);
        cx.notify();
    }

    /// The person asked for this stored query's answer as its tab opened (spec 060). A read
    /// with every value it needs runs now, or as soon as the catalog says it is one. Nothing
    /// runs before the catalog is read, since only it says whether the query changes data;
    /// a query that does is never run from here without its confirm bar, which asks which
    /// branch. A read still missing a value waits for the person, with the keyboard on its
    /// first field.
    pub fn show_when_ready(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(stored) = &self.stored {
            // Asked here, and run when the catalog says it is a read: an ask that no longer
            // matches the graph and branch it was made on is dropped (spec 066).
            let ask = Ask {
                what: Asked::Stored(stored.entry.name.clone()),
                context: self.read_context(cx),
                bound: None,
            };
            self.ws.execution.ask(ask);
        }
        self.ws.present = self
            .saved_self(cx)
            .map(|view| view.shape)
            .filter(|shape| *shape != studio_settings::ViewShape::Table)
            .map(|shape| (shape, window.window_handle()));
        self.show_pending_answer(window, cx);
    }

    fn show_pending_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stored) = &self.stored else {
            return;
        };
        if !stored.known || stored.gone {
            return;
        }
        let (asked, context) = (
            Asked::Stored(stored.entry.name.clone()),
            self.read_context(cx),
        );
        if self
            .ws
            .execution
            .held_ask(|ask| ask.what == asked && ask.context == context)
            .is_none()
        {
            return;
        }
        self.ws.execution.take_ask();
        let Some(stored) = &self.stored else {
            return;
        };
        let ready = self.prepare_stored(stored, false, cx).is_ok();
        if ready {
            self.run(&Run, window, cx);
        } else {
            // Not asked for yet: a later run is the person's own and goes where it likes.
            self.ws.present = None;
            let focus = self.main_focus(cx);
            window.focus(&focus, cx);
        }
    }

    /// Shows the stored query for one node (spec 060): `key` fills `param` and every other
    /// parameter is cleared, so no value of another node, or of an earlier look, stays in the
    /// tab. What the tab showed of an earlier node goes too: its rows, its error and a write
    /// waiting for its confirmation, and a read still out lands nowhere. False, and nothing
    /// changed, while a write is in flight, whose outcome belongs to the values it was sent
    /// with.
    pub fn show_node(
        &mut self,
        param: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.writing {
            return false;
        }
        let Some(stored) = &mut self.stored else {
            return false;
        };
        self.ws.execution.stop();
        self.pending_write = None;
        stored.pending.clear();
        stored.from_node = Some(param.to_owned());
        for (name, input) in &self.params {
            let text = if name == param { key } else { "" };
            input.update(cx, |input, cx| input.set_text(text, window, cx));
        }
        // Before the catalog is read the inputs do not exist yet: the value waits for its own.
        if !self.params.contains_key(param) {
            stored
                .pending
                .insert(param.to_owned(), Value::String(key.to_owned()));
        }
        self.replace_output(Output::Empty, cx);
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
        true
    }

    fn prepare_stored(&self, stored: &Stored, explain: bool, cx: &App) -> Result<Prepared, String> {
        let name = &stored.entry.name;
        if explain {
            return Err(format!(
                "Explain needs a query's text, and the server keeps {name}'s to itself."
            ));
        }
        if stored.gone {
            return Err(format!(
                "This graph no longer serves the stored query {name}."
            ));
        }
        let mut values = Map::new();
        for param in &stored.entry.params {
            let text = self
                .params
                .get(&param.name)
                .map(|input| input.read(cx).text(cx))
                .unwrap_or_default();
            // An empty optional parameter is left out, which the catalog says it may be.
            match gq_language::param_value(&param.name, &param_type(param), param.nullable, &text) {
                Ok(Some(value)) => {
                    values.insert(param.name.clone(), value);
                }
                Ok(None) => {}
                Err(error) => {
                    return Err(format!(
                        "{error}. Fill in the parameters above, then run again."
                    ));
                }
            }
        }
        Ok(Prepared {
            text: String::new(),
            name: Some(name.clone()),
            label: name.clone(),
            write: stored.entry.mutation,
            statement: false,
            params: (!values.is_empty()).then_some(Value::Object(values)),
            columns: None,
            map: SourceMap::default(),
            sent: None,
            stored: Some(name.clone()),
            // The server keeps its text: what it deletes, or whether it is held, is not known
            // here.
            destroys: None,
            publication: Publication::Branch,
            page: 0,
            explain: false,
            context: self.read_context(cx),
        })
    }

    /// Where a read from this tab goes now: the graph, the branch and the pinned commit
    /// (spec 066).
    fn read_context(&self, cx: &App) -> ReadContext {
        let session = self.session.read(cx);
        ReadContext {
            graph: session.overrides_key(),
            branch: session.branch.clone(),
            at_commit: self.at_commit.clone(),
        }
    }

    /// The parameters the form shows, `(name, type, nullable)`: the stored query's, else the
    /// declaration's under the cursor.
    fn shown_params(&self) -> Option<Vec<(String, String, bool)>> {
        match &self.stored {
            Some(stored) => Some(
                stored
                    .entry
                    .params
                    .iter()
                    .map(|param| (param.name.clone(), param_type(param), param.nullable))
                    .collect(),
            ),
            None => {
                let (_, Some(info)) = self.current_query()? else {
                    return None;
                };
                Some(info.params.clone())
            }
        }
    }

    /// What the catalog says about a stored query, under the toolbar that names it: its
    /// description, its instruction, and whether the graph still serves it. Nothing when it
    /// says nothing.
    fn render_stored_about(&self, stored: &Stored, cx: &mut Context<Self>) -> Option<AnyElement> {
        use studio_ui::ds::{self, space};
        let entry = &stored.entry;
        let mut facts = Vec::new();
        if stored.gone {
            facts.push(
                h_flex()
                    .gap(px(space::XS))
                    .child(studio_ui::ds::icon::meta(IconName::Warning).color(Color::Warning))
                    .child(ds::text::meta("This graph no longer serves it"))
                    .into_any_element(),
            );
        }
        if entry.description.is_none() && entry.instruction.is_none() && facts.is_empty() {
            return None;
        }
        Some(
            v_flex()
                .flex_none()
                .px(px(space::EDGE))
                .py(px(space::LG))
                .gap(px(space::XS))
                .border_b_1()
                .border_color(ds::surface::rule(cx))
                .children(entry.description.clone().map(ds::text::body))
                .children(entry.instruction.clone().map(ds::text::muted))
                .when(!facts.is_empty(), |column| {
                    column.child(ds::meta_row(facts))
                })
                .into_any_element(),
        )
    }

    /// The declaration under the cursor and what the last check said about it.
    fn current_query(&self) -> Option<(&str, Option<&QueryInfo>)> {
        let analysis = self.analysis.as_ref()?;
        let (declaration, info) = analysis.query_at(self.cursor)?;
        Some((declaration.name.as_str(), info))
    }

    /// Makes an input for each parameter of the query under the cursor. Inputs are kept by
    /// name, so a value survives edits and moving between queries.
    fn sync_params(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, Some(info))) = self.current_query() else {
            return;
        };
        let missing: Vec<(String, bool)> = info
            .params
            .iter()
            .filter(|(name, ..)| !self.params.contains_key(name))
            .map(|(name, _, nullable)| (name.clone(), *nullable))
            .collect();
        for (name, nullable) in missing {
            let placeholder = if nullable { "empty is null" } else { "value" };
            let text = self
                .view_values
                .remove(&name)
                .map(|value| gq_language::input::edit_text(&value));
            let input = param_input(placeholder, text, window, cx);
            // A view's tab says when its values differ from the view's.
            let key = name.clone();
            self._subscriptions.push(cx.subscribe(
                &input,
                move |this, _, event: &EditorEvent, cx| {
                    if let EditorEvent::BufferEdited = event {
                        this.param_edited(&key, cx);
                        this.note_view_changed(cx);
                    }
                },
            ));
            self.params.insert(name, input);
        }
    }

    fn snapshot(&self, cx: &App) -> MultiBufferSnapshot {
        self.editor.read(cx).buffer().read(cx).snapshot(cx)
    }

    /// Holds where the diagnostic of the output shown points, and its suggested edits,
    /// anchored in the text the run sent (`sent`, else the text now), so a jump to it lands
    /// there, and its edits where they were meant, after any edit.
    fn hold_diagnostic(&mut self, sent: Option<&MultiBufferSnapshot>, cx: &App) {
        let diagnostic = match &self.ws.output {
            Output::Failed(Failure {
                diagnostic: Some(diagnostic),
                ..
            })
            | Output::Written(WriteResult::Refused {
                diagnostic: Some(diagnostic),
                ..
            }) => Some(diagnostic),
            _ => None,
        };
        let byte = diagnostic.and_then(|diagnostic| diagnostic.byte);
        let edits = diagnostic.map_or(&[][..], |diagnostic| diagnostic.edits.as_slice());
        let now = sent.is_none().then(|| self.snapshot(cx));
        let Some(snapshot) = sent.or(now.as_ref()) else {
            return;
        };
        let clip = |byte: usize, bias: Bias| {
            snapshot.clip_offset(MultiBufferOffset(byte.min(snapshot.len().0)), bias)
        };
        self.diagnostic_at = byte.map(|byte| snapshot.anchor_before(clip(byte, Bias::Left)));
        self.diagnostic_edits = edits
            .iter()
            .map(|(range, replacement)| {
                let (start, end) = (clip(range.start, Bias::Left), clip(range.end, Bias::Right));
                let around = clip(start.0.saturating_sub(EDIT_CONTEXT), Bias::Left)
                    ..clip(end.0 + EDIT_CONTEXT, Bias::Right);
                HeldEdit {
                    context: snapshot.anchor_after(around.start)
                        ..snapshot.anchor_before(around.end),
                    original: snapshot.text_for_range(around.clone()).collect(),
                    within: start.0 - around.start.0..end.0 - around.start.0,
                    replacement: replacement.clone(),
                }
            })
            .collect();
        self.server_fix_holds = self.server_fix_place(cx).is_some();
    }

    /// Where the server's suggested edits go in the text now: `None` when there are none, or
    /// when one's context ([`HeldEdit`]) no longer reads as it did, so `()` typed where the
    /// server would insert `()` is not doubled. The compiler's fixes ask the same of the whole
    /// text ([`Self::apply_fix`]); these are held across edits elsewhere, so each asks it of
    /// the text around its own place.
    fn server_fix_place(
        &self,
        cx: &App,
    ) -> Option<Vec<(std::ops::Range<MultiBufferOffset>, String)>> {
        if self.diagnostic_edits.is_empty() || self.stored.is_some() {
            return None;
        }
        let snapshot = self.snapshot(cx);
        self.diagnostic_edits
            .iter()
            .map(|edit| {
                let start = edit.context.start.to_offset(&snapshot);
                let end = edit.context.end.to_offset(&snapshot);
                let holds = start <= end
                    && studio_ui::text::pieces_are(
                        end.0 - start.0,
                        snapshot.text_for_range(start..end),
                        &edit.original,
                    );
                holds.then(|| {
                    (
                        MultiBufferOffset(start.0 + edit.within.start)
                            ..MultiBufferOffset(start.0 + edit.within.end),
                        edit.replacement.clone(),
                    )
                })
            })
            .collect()
    }

    /// Whether Apply is offered changed with an edit: the results say so.
    fn sync_server_fix(&mut self, cx: &mut Context<Self>) {
        if self.diagnostic_edits.is_empty() && !self.server_fix_holds {
            return;
        }
        let holds = self.server_fix_place(cx).is_some();
        if holds != self.server_fix_holds {
            self.server_fix_holds = holds;
            self.redraw_results(cx);
        }
    }

    /// Applies the server's suggested edits, where their anchors are now, while their places
    /// hold the text they were made for.
    fn apply_server_fix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut placed) = self.server_fix_place(cx) else {
            return;
        };
        self.diagnostic_edits.clear();
        self.server_fix_holds = false;
        placed.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
        self.editor.update(cx, |editor, cx| editor.edit(placed, cx));
        self.focus_source(window, cx);
        self.redraw_results(cx);
        cx.notify();
    }

    fn offset_of(&self, anchor: &Anchor, cx: &App) -> usize {
        let snapshot = self.editor.read(cx).buffer().read(cx).snapshot(cx);
        anchor.to_offset(&snapshot).0
    }

    /// Puts the cursor at `offset`, kept within the text and on a character's boundary.
    fn jump_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let offset = MultiBufferOffset(offset.min(snapshot.len().0));
            let offset = snapshot.clip_offset(offset, Bias::Left).0;
            editor.change_selections(
                SelectionEffects::scroll(Autoscroll::center()),
                window,
                cx,
                |s| s.select_ranges([MultiBufferOffset(offset)..MultiBufferOffset(offset)]),
            );
        });
        self.focus_source(window, cx);
    }

    /// The keyboard goes to the query's text, or, while a view shows its answer first (the text
    /// is not drawn), to what is: a focus on a part that is not drawn takes every key away.
    fn focus_source(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = if self.data_first() {
            self.main_focus(cx)
        } else {
            self.editor_focus.clone()
        };
        window.focus(&focus, cx);
    }

    // ---- running ----

    fn prepare(&self, explain: bool, cx: &App) -> Result<Prepared, String> {
        if let Some(stored) = &self.stored {
            return self.prepare_stored(stored, explain, cx);
        }
        let source = self.editor.read(cx).text(cx);
        let outline = gq_language::outline(&source);
        if let Some(statement) = outline.statement {
            if explain {
                return Err("Explain shows the plan of a query, not of a statement.".into());
            }
            if statement.targets_branch()
                && let Some(commit) = &self.at_commit
            {
                return Err(format!(
                    "A load goes to a branch head, and this tab reads commit {}. Open a new \
                     query to load into a branch.",
                    short_commit_id(commit)
                ));
            }
            // The whole statement, on one line: its target can be on a line of its own, and the
            // confirm bar names what runs.
            let label = one_line_label(&source[outline.prefix.end..]);
            let write = statement.writes();
            return Ok(Prepared {
                // Parsing a statement needs no schema, and a statement is a line or two.
                destroys: write
                    .then(|| gq_language::check::statement_destroys(&source))
                    .flatten(),
                publication: gq_language::check::statement_publication(&source),
                // A diff answers a page at a time; this asks for its first.
                page: usize::from(is_branch_diff(&source)),
                explain: statement == gq_language::Statement::ExplainLoad,
                text: source.clone(),
                name: None,
                label,
                write,
                // A load, and the plan of one, go to the request's branch, as a mutation does;
                // the others name their own targets.
                statement: !statement.targets_branch(),
                params: None,
                columns: None,
                // Past the end, so the end itself is a place in the statement.
                map: SourceMap {
                    prefix_len: source.len() + 1,
                    ..Default::default()
                },
                sent: Some(self.snapshot(cx)),
                stored: None,
                context: self.read_context(cx),
            });
        }
        let declaration = outline
            .declaration_at(self.cursor)
            .ok_or("There is no query to run. Write one, for example `query q() { … }`.")?;
        let explained = explain || declaration.explained;
        let text = if explained {
            outline.explain_text(&source, declaration)
        } else {
            outline.runnable_text(&source, declaration)
        };
        // The check held answers for this declaration when it is of this text and schema; else
        // it is checked now (typed within the last `CHECK_DELAY`, or a schema read since).
        let info = self.schema(cx).and_then(|schema| {
            match self
                .analysis
                .as_ref()
                .filter(|analysis| analysis.is_of(&source, &schema))
            {
                Some(analysis) => analysis.query_of(declaration).cloned(),
                None => gq_language::check(&schema, &text)
                    .queries
                    .into_iter()
                    .find(|q| q.name == declaration.name),
            }
        });
        let mutation = info
            .as_ref()
            .map(|q| q.is_mutation)
            .unwrap_or_else(|| gq_language::looks_like_mutation(&text));
        if explained && mutation {
            return Err("Explain shows the plan of a read; this query changes data.".into());
        }
        let params = match &info {
            Some(info) => self.param_values(info, cx).map_err(|error| {
                format!("{error}. Fill in the parameters above, then run again.")
            })?,
            None => None,
        };
        let label = if declaration.name.is_empty() {
            "query".to_owned()
        } else {
            declaration.name.clone()
        };
        let (columns, destroys, publication) = match info {
            Some(info) => (Some(info.columns), info.destroys, info.publication),
            // Unchecked (no schema yet): where it publishes and what it destroys are in its
            // parse alone, so a destructive write still says what it destroys.
            None => {
                let declared = gq_language::check::declared_write(&text, &declaration.name);
                (None, declared.destroys, declared.publication)
            }
        };
        Ok(Prepared {
            text,
            name: (!declaration.name.is_empty()).then(|| declaration.name.clone()),
            label,
            write: mutation,
            statement: false,
            params,
            columns,
            map: SourceMap {
                prefix_len: outline.prefix.end,
                inserted: if explained { "explain ".len() } else { 0 },
                start: declaration.range.start,
            },
            sent: Some(self.snapshot(cx)),
            stored: None,
            destroys,
            publication,
            page: 0,
            explain: explained,
            context: self.read_context(cx),
        })
    }

    fn param_values(&self, info: &QueryInfo, cx: &App) -> Result<Option<Value>, String> {
        if info.params.is_empty() {
            return Ok(None);
        }
        let mut values = Map::new();
        for (name, ty, nullable) in &info.params {
            let text = self
                .params
                .get(name)
                .map(|input| input.read(cx).text(cx))
                .unwrap_or_default();
            let value = gq_language::param_value(name, ty, *nullable, &text)?;
            values.insert(name.clone(), value.unwrap_or(Value::Null));
        }
        Ok(Some(Value::Object(values)))
    }

    fn run(&mut self, _: &Run, window: &mut Window, cx: &mut Context<Self>) {
        if self.writing {
            return;
        }
        // A read still out from an earlier run would land over what this one shows; a read
        // this one sends replaces it.
        self.ws.execution.stop();
        match self.prepare(false, cx) {
            Err(message) => self.replace_output(Output::Failed(Failure::new(message)), cx),
            Ok(prepared) if prepared.write && self.at_commit.is_some() => {
                let commit = self
                    .at_commit
                    .as_deref()
                    .map(short_commit_id)
                    .unwrap_or_default();
                self.replace_output(
                    Output::Failed(Failure::new(format!(
                        "Read-only: this query reads commit {commit}. Open a new query to write to \
                         a branch."
                    ))),
                    cx,
                );
            }
            Ok(prepared) if prepared.write => {
                // A read stopped for it says nothing more.
                if matches!(self.ws.output, Output::Running { .. }) {
                    self.replace_output(Output::Empty, cx);
                }
                // Never on ⌘↵ alone: the person confirms the branch first, with what it
                // destroys said in full when Studio cannot put it back.
                let branch = self.branch(cx);
                let destroys = prepared
                    .destroys
                    .as_ref()
                    .map(|destroys| self.destroys_words(destroys, &branch, cx));
                window.focus(&self.confirm_focus, cx);
                self.pending_write = Some(PendingWrite {
                    prepared,
                    branch,
                    destroys,
                });
            }
            Ok(prepared) => {
                self.pending_write = None;
                self.send_read(prepared, cx);
            }
        }
        // The status bar shows the run.
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// What a destructive write destroys, said in full, and that it cannot be undone
    /// (constitution IV, as a delete Undo cannot restore says in a table).
    fn destroys_words(&self, destroys: &Destroys, branch: &str, cx: &App) -> String {
        let schema = self.schema(cx);
        let is_node = |type_name: &str| {
            schema
                .as_ref()
                .is_none_or(|schema| schema.node(type_name).is_some())
        };
        let what = match destroys {
            Destroys::Branch(name) => {
                format!("Deletes branch {name}, with its commits no other branch holds.")
            }
            Destroys::Commit(id) => format!(
                "Drops the unpublished commit {}, which was never on a branch.",
                short_commit_id(id)
            ),
            Destroys::Overwrite { type_name, edge } => format!(
                "Replaces every {type_name} {} on {branch} with the file's.",
                if *edge { "relationship" } else { "node" }
            ),
            Destroys::Rows(types) => {
                let names = match types.split_last() {
                    Some((last, [])) => last.clone(),
                    Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
                    None => String::new(),
                };
                let relationships = if types.iter().any(|t| is_node(t)) {
                    ", with their relationships"
                } else {
                    ""
                };
                format!("Deletes what its `where` matches of {names} from {branch}{relationships}.")
            }
        };
        format!("{what} This cannot be undone.")
    }

    fn explain(&mut self, _: &Explain, _window: &mut Window, cx: &mut Context<Self>) {
        // A write's outcome stays on screen until it is in, as Run waits for it.
        if self.writing {
            return;
        }
        self.ws.execution.stop();
        match self.prepare(true, cx) {
            Err(message) => self.replace_output(Output::Failed(Failure::new(message)), cx),
            Ok(prepared) => self.send_read(prepared, cx),
        }
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    fn send_read(&mut self, prepared: Prepared, cx: &mut Context<Self>) {
        let branch = self.branch(cx);
        let request = QueryRequest {
            query: prepared.text.clone(),
            name: prepared.name.clone(),
            params: prepared.params.clone(),
            // A statement names its own branches; the server refuses a target with it. A query
            // pinned to a commit reads that snapshot instead of the branch.
            branch: (!prepared.statement && self.at_commit.is_none()).then(|| branch.clone()),
            snapshot: self.at_commit.clone().filter(|_| !prepared.statement),
        };
        // Named by what is sent: a statement goes without the tab's branch or pinned commit,
        // and reads what it names itself.
        let read_at = match (&self.at_commit, prepared.statement) {
            (_, true) => ReadAt::Statement,
            (Some(commit), false) => ReadAt::Commit(commit.clone()),
            (None, false) => ReadAt::Branch(branch),
        };
        let started = Instant::now();
        let task = match &prepared.stored {
            Some(name) => {
                let (params, snapshot) = (prepared.params.clone(), self.at_commit.clone());
                self.session.update(cx, |session, cx| {
                    session.invoke_stored_read(name, params, snapshot, cx)
                })
            }
            None => self
                .session
                .update(cx, |session, cx| session.read_request(request, cx)),
        };
        let label = match prepared.page {
            page if page > 1 => format!("Reading page {page} of {}…", prepared.label),
            _ => format!("Running {}{}…", prepared.label, read_at.suffix()),
        };
        self.replace_output(
            Output::Running {
                label: label.into(),
            },
            cx,
        );
        self.ws.selected = None;
        let schema = self.session.read(cx).schema_model();
        // The head the session knew when the read went: one it learns while the read is out is
        // compared with the commit the answer was read at.
        let head_before = self
            .session
            .read(cx)
            .head(&self.session.read(cx).branch)
            .map(str::to_owned);
        // Replacing the task cancels an earlier read still in flight.
        let task = cx.spawn(async move |this, cx| {
            let result = task.await;
            let elapsed = started.elapsed();
            // The rows are built off the main thread: a large answer would hold up frames.
            let columns = prepared.columns.clone();
            let explain = prepared.explain;
            let answer = cx
                .background_spawn(
                    async move { Answer::of(result, columns.as_deref(), schema, explain) },
                )
                .await;
            let present = this
                .update(cx, |this, cx| {
                    // A new output replaces the plan whose operator lit the text.
                    this.light_plan_parts(None, cx);
                    let sent = prepared.sent.clone();
                    this.show_read(prepared, read_at, answer, elapsed);
                    this.hold_diagnostic(sent.as_ref(), cx);
                    this.rows_against_head(head_before, cx);
                    cx.emit(ItemEvent::UpdateTab);
                    this.ws.execution.finished();
                    this.redraw_results(cx);
                    cx.notify();
                    this.take_presentation(cx)
                })
                .ok()
                .flatten();
            // The mode the view was last shown in, asked for as the strip asks for it.
            if let Some((handle, action)) = present {
                handle
                    .update(cx, |_, window, cx| window.dispatch_action(action, cx))
                    .ok();
            }
        });
        self.ws.execution.start(task);
    }

    /// A read's answer built and shown in one step, as a run does across threads.
    #[cfg(test)]
    fn finish_read(
        &mut self,
        prepared: Prepared,
        read_at: ReadAt,
        result: Result<ReadOutput, ReadError>,
        elapsed: Duration,
        schema: Option<Arc<SchemaModel>>,
    ) {
        let answer = Answer::of(
            result,
            prepared.columns.as_deref(),
            schema,
            prepared.explain,
        );
        self.show_read(prepared, read_at, answer, elapsed);
    }

    /// Shows a read's answer, its rows already built ([`BuiltRows`]).
    fn show_read(&mut self, prepared: Prepared, sent: ReadAt, answer: Answer, elapsed: Duration) {
        let note = match &answer {
            Answer::Plan(output) | Answer::Rows(output, _) => RunNote {
                text: format!(
                    "{} · {}",
                    rows_label(output.row_count),
                    format_elapsed(elapsed)
                ),
                failed: false,
            },
            Answer::Refused(ReadError::TooLarge { .. }) => RunNote {
                text: "Too large · add a limit".into(),
                failed: true,
            },
            Answer::Refused(_) => RunNote {
                text: "Refused".into(),
                failed: true,
            },
        };
        self.note_run(prepared.name.as_deref(), note);
        let ran = RanFrom::new(&prepared);
        let output = match answer {
            Answer::Plan(output) => Some(Output::Plan(PlanOutput {
                name: prepared.name.clone(),
                label: prepared.label,
                items: plan_items(&output.rows),
                elapsed,
                commit: output.graph_commit_id,
            })),
            Answer::Rows(output, built) => {
                let BuiltRows {
                    table,
                    widths,
                    right_aligned,
                    graph,
                    shown,
                } = *built;
                // A width the person dragged a column to wins over the one from its content.
                let widths = widths
                    .into_iter()
                    .zip(&table.columns)
                    .map(|(width, column)| self.column_widths.get(column).copied().unwrap_or(width))
                    .collect();
                // Whether the server says another page follows, read before the output is taken apart.
                let more_pages = output.has_more_pages();
                let to_branch = matches!(sent, ReadAt::Branch(_));
                // A statement's answer names no branch or snapshot of the tab's; a read's names
                // where it read, else it read where it was sent.
                let read_at = match sent {
                    ReadAt::Statement => ReadAt::Statement,
                    sent => match (output.target.branch, output.target.snapshot) {
                        (Some(branch), _) => ReadAt::Branch(branch),
                        (None, Some(commit)) => ReadAt::Commit(commit),
                        (None, None) => sent,
                    },
                };
                // The same statement, continued where the server says this page stops.
                let next = output
                    .page
                    .as_ref()
                    .and_then(|page| page.next_page_token.as_deref())
                    .filter(|_| prepared.page > 0)
                    .and_then(|token| {
                        Some(Prepared {
                            text: diff_page_text(&prepared.text, token)?,
                            page: prepared.page + 1,
                            ..prepared.clone()
                        })
                    });
                // A read of the branch head is read again by Refresh once the branch moves;
                // a statement names its own branches, and a commit never moves.
                let rerun = (to_branch && matches!(read_at, ReadAt::Branch(_)) && !prepared.write)
                    .then(|| prepared.clone());
                // Arranged as its owner says, over the answer as it came (spec 063): the view's own
                // answer as the view is, any other as a plain table of its own (spec 065, 066).
                // A page token means a page, whether or not Studio can ask for the next one.
                let whole = Whole::from_counts(
                    table.rows.len(),
                    output.row_count,
                    more_pages || next.is_some() || prepared.page > 1,
                );
                let label = prepared.label;
                let (row_count, commit, page, ranking) = (
                    output.row_count,
                    output.graph_commit_id,
                    output.page,
                    output.ranking,
                );
                let page_number = prepared.page;
                let fresh = self.ws.arrive_rows(
                    ran.key(),
                    table,
                    whole,
                    move |table, projection, arranged| RowsOutput {
                        label,
                        ran,
                        graph: std::cell::RefCell::new((GraphKey::default(), graph)),
                        table,
                        widths,
                        right_aligned,
                        projection,
                        whole,
                        arranged,
                        shown,
                        row_count,
                        elapsed,
                        read_at,
                        commit,
                        page,
                        ranking,
                        page_number,
                        next,
                        rerun,
                        newer: false,
                        head_seen: None,
                    },
                );
                if fresh {
                    self.arrange_ui.draft = None;
                }
                None
            }
            Answer::Refused(error) => Some(Output::Failed(Failure::from_read(
                &error,
                prepared.map,
                &prepared.text,
            ))),
        };
        if let Some(output) = output {
            self.ws.output = output;
        }
        self.results_scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    /// The rows just shown against the head of their branch: a head the session learned while
    /// the read was out, other than the commit the answer was read at, is a newer one.
    fn rows_against_head(&mut self, head_before: Option<String>, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let Output::Rows(rows) = &mut self.ws.output else {
            return;
        };
        let ReadAt::Branch(branch) = &rows.read_at else {
            return;
        };
        let now = session.head(branch).map(str::to_owned);
        rows.head_seen = now.clone();
        if let (Some(now), Some(commit)) = (now, rows.commit.clone())
            && Some(&now) != head_before.as_ref()
            && now != commit
        {
            let branch = branch.clone();
            self.head_moved(&branch, &now, cx);
        }
    }

    /// The rows against the head the session knows for their branch now, when the session
    /// moves to a branch: a head that is neither the commit they were read at nor the one the
    /// session knew when they were shown is newer. One the session learns later comes as
    /// [`SessionEvent::HeadMoved`].
    fn compare_rows_with_head(&mut self, cx: &mut Context<Self>) {
        let Output::Rows(rows) = &self.ws.output else {
            return;
        };
        let (ReadAt::Branch(branch), Some(commit)) = (&rows.read_at, &rows.commit) else {
            return;
        };
        let Some(head) = self.session.read(cx).head(branch).map(str::to_owned) else {
            return;
        };
        if head != *commit && Some(&head) != rows.head_seen.as_ref() {
            let branch = branch.clone();
            self.head_moved(&branch, &head, cx);
        }
    }

    /// `branch`'s head is now `head`: rows read at the branch at another commit have a newer
    /// one, which the tab offers to read while the branch is the session's (constitution II).
    /// Nothing is read again until the person asks, and a write's outcome is never run again.
    fn head_moved(&mut self, branch: &str, head: &str, cx: &mut Context<Self>) {
        let Output::Rows(rows) = &mut self.ws.output else {
            return;
        };
        let read_here = matches!(&rows.read_at, ReadAt::Branch(read) if read == branch);
        if rows.newer || rows.rerun.is_none() || !read_here || rows.commit.as_deref() == Some(head)
        {
            return;
        }
        rows.newer = true;
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// ⌘R, or Newer data · Refresh: reads the rows shown again at the branch head, as they
    /// were read, and goes on to the workspace, which reads the graph's schema, branches and
    /// counts again. A write is never sent again.
    fn refresh(&mut self, _: &Refresh, _window: &mut Window, cx: &mut Context<Self>) {
        cx.propagate();
        self.refresh_rows(cx);
    }

    fn refresh_rows(&mut self, cx: &mut Context<Self>) {
        if self.writing {
            return;
        }
        // Sent to the session's branch, as Run is: rows of another branch are read again
        // there, once the session is back on it.
        let branch = self.session.read(cx).branch.clone();
        let Some(rerun) = (match &self.ws.output {
            Output::Rows(rows) if matches!(&rows.read_at, ReadAt::Branch(read) if *read == branch) => {
                rows.rerun.clone()
            }
            _ => None,
        }) else {
            return;
        };
        self.ws.execution.stop();
        self.send_read(rerun, cx);
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    /// Reads the next page of a paged result (`branch diff`): the same statement again, from
    /// where the server said this page stops.
    fn next_page(&mut self, _: &NextPage, _window: &mut Window, cx: &mut Context<Self>) {
        // A write's outcome stays on screen until it is in, as Run waits for it.
        if self.writing {
            return;
        }
        let Some(next) = (match &self.ws.output {
            Output::Rows(rows) => rows.next.clone(),
            _ => None,
        }) else {
            return;
        };
        self.ws.execution.stop();
        self.send_read(next, cx);
        cx.emit(ItemEvent::UpdateTab);
        cx.notify();
    }

    fn confirm_write(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let Some(PendingWrite {
            prepared, branch, ..
        }) = self.pending_write.take()
        else {
            return;
        };
        // What would be sent now must be what the bar asked about: a parameter typed, a branch
        // switched or a pin since then sends nothing, and Run asks again.
        let now = self.prepare(false, cx).ok();
        let same = now.as_ref().is_some_and(|now| {
            now.text == prepared.text
                && now.params == prepared.params
                && now.stored == prepared.stored
        }) && self.at_commit.is_none()
            && self.branch(cx) == branch;
        if !same {
            self.replace_output(
                Output::Failed(Failure::new(
                    "The query, its parameters or its branch changed after Run; nothing was \
                     written. Run it again to confirm the write as it is now."
                        .to_owned(),
                )),
                cx,
            );
            let focus = self.main_focus(cx);
            window.focus(&focus, cx);
            cx.notify();
            return;
        }
        let request = ChangeRequest {
            query: prepared.text.clone(),
            name: prepared.name.clone(),
            params: prepared.params.clone(),
            branch: (!prepared.statement).then(|| branch.clone()),
        };
        let description = match &prepared.stored {
            Some(name) => format!("Run stored query {name}"),
            None => format!("Run {}", prepared.label),
        };
        let started = Instant::now();
        // No read precondition: the person confirmed this write against the branch head.
        let task = match &prepared.stored {
            Some(name) => {
                let params = prepared.params.clone();
                let branch = branch.clone();
                self.session.update(cx, |session, cx| {
                    session.invoke_stored_write(name, params, branch, description, cx)
                })
            }
            None => self.session.update(cx, |session, cx| {
                session.write_request(request, None, description, cx)
            }),
        };
        self.writing = true;
        // A read still out would land over the write's outcome.
        self.ws.execution.stop();
        self.replace_output(
            Output::Running {
                label: format!("Writing {} to {branch}…", prepared.label).into(),
            },
            cx,
        );
        let (map, sent) = (prepared.map, prepared.sent.clone());
        let sent_text = prepared.text.clone();
        let name = prepared.name.clone();
        // Detached, not stored: closing the tab must not cancel a write in flight, and the
        // session logs its outcome either way (constitution III).
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let elapsed = started.elapsed();
            this.update(cx, |this, cx| {
                this.writing = false;
                let note = match &outcome {
                    WriteOutcome::Committed(output) => RunNote {
                        text: WriteEffect::of(output)
                            .note(output.affected_nodes, output.affected_edges),
                        failed: false,
                    },
                    WriteOutcome::Refused(_) => RunNote {
                        text: "Refused · nothing written".into(),
                        failed: true,
                    },
                    WriteOutcome::NotSent { .. } => RunNote {
                        text: "Not sent · nothing written".into(),
                        failed: true,
                    },
                    WriteOutcome::Unknown { .. } => RunNote {
                        text: "Outcome unknown · check History".into(),
                        failed: true,
                    },
                };
                this.note_run(name.as_deref(), note);
                cx.emit(ItemEvent::UpdateTab);
                let written = Output::Written(match outcome {
                    WriteOutcome::Committed(output) => WriteResult::Done {
                        effect: WriteEffect::of(&output),
                        // A branch or commit statement moves refs and reports no counts.
                        counts: output
                            .outcome
                            .is_none()
                            .then_some((output.affected_nodes, output.affected_edges)),
                        elapsed,
                    },
                    WriteOutcome::Refused(error) => WriteResult::Refused {
                        status: error.status,
                        diagnostic: error
                            .body
                            .diagnostic
                            .as_ref()
                            .and_then(|d| server_diagnostic(d, &sent_text, map)),
                        message: error.reason().to_owned(),
                    },
                    WriteOutcome::NotSent { reason } => WriteResult::NotSent { reason },
                    WriteOutcome::Unknown { reason } => WriteResult::Unknown { reason },
                });
                this.replace_output(written, cx);
                this.hold_diagnostic(sent.as_ref(), cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        let focus = self.main_focus(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn cancel_write(&mut self, _: &menu::Cancel, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_write = None;
        let focus = self.main_focus(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    // ---- results ----

    /// Where a view of one of the result's nodes reads, as `(held at, read at)`. Rows held at a
    /// commit are read there, as the views they open are. Rows read at the window's branch are
    /// read at the commit they came from, and follow the branch. Rows of a branch the window
    /// has left since, and a statement's, which names its own branches, are shown as they were
    /// read: held at their commit, so nothing is edited from another branch's values.
    fn rows_read_at(&self, output: &RowsOutput, cx: &App) -> (Option<String>, Option<String>) {
        match &output.read_at {
            ReadAt::Commit(commit) => (Some(commit.clone()), None),
            ReadAt::Branch(branch) if *branch == self.session.read(cx).branch => {
                (None, output.commit.clone())
            }
            ReadAt::Branch(_) | ReadAt::Statement => (output.commit.clone(), None),
        }
    }

    /// What the inspector shows of the selected cell: the node it holds, or else its row.
    fn picked(&self, cx: &App) -> Option<Picked> {
        let (row, column) = self.ws.selected?;
        let Output::Rows(output) = &self.ws.output else {
            return None;
        };
        let values = output.table.rows.get(row)?;
        let node = output
            .table
            .node_types
            .get(column)
            .and_then(Option::as_ref)
            .zip(
                values
                    .get(column)
                    .and_then(|value| value.get("@id"))
                    .and_then(Value::as_str),
            );
        Some(match node {
            Some((type_name, id)) => {
                let (at_commit, snapshot) = self.rows_read_at(output, cx);
                Picked::Node(InspectedNode {
                    type_name: type_name.clone(),
                    id: id.to_owned(),
                    at_commit,
                    snapshot,
                })
            }
            None => Picked::Row(row),
        })
    }

    /// Tells the workspace when the selected cell shows another thing in the inspector, or
    /// nothing: called whenever the tab notifies, so every way the selection goes is seen (a
    /// click, an arrow key, a run, which clears it).
    fn report_selection(&mut self, cx: &mut Context<Self>) {
        let picked = self.picked(cx);
        if picked != self.inspected {
            self.inspected = picked;
            self.row_note = None;
            cx.emit(ItemEvent::Selected);
        }
    }

    fn select_cell(
        &mut self,
        row: usize,
        column: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = self.ws.select(row, column);
        window.focus(&self.results_focus, cx);
        if first {
            // The status bar offers copying once a cell is selected.
            cx.emit(ItemEvent::UpdateTab);
        }
        self.redraw_results(cx);
        cx.notify();
    }

    /// Moves the selected cell `rows` rows down and `columns` columns right, within the
    /// result; with nothing selected yet, the first step lands on the first cell.
    fn move_selection(&mut self, rows: isize, columns: isize, cx: &mut Context<Self>) {
        // Steps go among the rows and columns shown, in the order shown (spec 063); the cell
        // selected stays the answer's own row and column.
        let Some((row, column, first)) = self.ws.step(rows, columns) else {
            return;
        };
        self.scroll_row_into_view(row);
        self.scroll_column_into_view(column);
        if first {
            // The status bar offers copying once a cell is selected.
            cx.emit(ItemEvent::UpdateTab);
        }
        self.redraw_results(cx);
        cx.notify();
    }

    /// Scrolls the results sideways so result column `column` is in view, at the widths drawn
    /// (fitted, or dragged); the row numbers scroll with the columns.
    fn scroll_column_into_view(&self, column: usize) {
        let Output::Rows(rows) = &self.ws.output else {
            return;
        };
        let Some(place) = rows.projection.column_place(column) else {
            return;
        };
        let before = &rows.projection.columns[..place];
        let left = px(ROW_NUMBER_WIDTH + before.iter().map(|at| rows.widths[*at]).sum::<f32>());
        let right = left + px(rows.widths[column]);
        let handle = &self.results_hscroll;
        let view = handle.bounds().size.width;
        if view <= px(0.) {
            return;
        }
        let offset = handle.offset();
        let shown = -offset.x;
        // The first column brings the row numbers back with it.
        let left = if place == 0 { px(0.) } else { left };
        if left < shown {
            handle.set_offset(gpui::point(-left, offset.y));
        } else if right > shown + view {
            handle.set_offset(gpui::point(-(right - view), offset.y));
        }
    }

    /// Moves the keyboard to the results, or back to the query from them.
    fn toggle_results_focus(
        &mut self,
        _: &ToggleResultsFocus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.results_focus.is_focused(window) {
            let focus = self.main_focus(cx);
            window.focus(&focus, cx);
        } else if matches!(self.ws.output, Output::Rows(_)) {
            window.focus(&self.results_focus, cx);
            // The first cell is selected, so the keys that copy and move have one to act on.
            if self.ws.selected.is_none() {
                self.move_selection(0, 0, cx);
            }
        }
    }

    /// The node type each column of this stored read holds the key of, by column index, where
    /// the person linked it (spec 060). Nothing for a query written in the editor, whose
    /// columns the compiler already types, and nothing for a write.
    fn linked_columns(&self, table: &ResultTable, cx: &App) -> BTreeMap<usize, String> {
        let Some(stored) = self.stored.as_ref().filter(|stored| !stored.entry.mutation) else {
            return BTreeMap::new();
        };
        let links = self.session.read(cx).row_nodes(&stored.entry.name, cx);
        table
            .columns
            .iter()
            .enumerate()
            .filter_map(|(at, column)| Some((at, links.get(column)?.clone())))
            .collect()
    }

    /// What a saved view opened to see its answer does when the answer is in (spec 061): the
    /// action for the mode it was last shown in, when the answer holds nodes to show there.
    /// Otherwise the tab stays the table, which every answer can be, with nothing said: the
    /// strip says why a mode is not offered.
    fn take_presentation(
        &mut self,
        cx: &App,
    ) -> Option<(gpui::AnyWindowHandle, Box<dyn gpui::Action>)> {
        let (shape, handle) = self.ws.present.take()?;
        let kind = match shape {
            studio_settings::ViewShape::Table => return None,
            studio_settings::ViewShape::Tree => studio_actions::ViewKind::Tree,
            studio_settings::ViewShape::Canvas => studio_actions::ViewKind::Canvas,
        };
        let offered = self
            .result_views(cx)
            .into_iter()
            .any(|link| link.kind == kind && link.disabled.is_none());
        let action = offered
            .then(|| self.result_view_action(kind, cx))
            .flatten()?;
        Some((handle, action))
    }

    /// The result's nodes and the links between those that share a row, for its tree and its
    /// canvas (spec 061): the columns that return whole nodes and the key columns the person
    /// linked to a node type (spec 060), as of now. Built again only when the links change.
    fn result_graph(&self, cx: &App) -> Option<Arc<ResultGraph>> {
        let Output::Rows(rows) = &self.ws.output else {
            return None;
        };
        let linked = self.linked_columns(&rows.table, cx);
        let shown_by = self.shown_columns(&rows.table, &linked, cx);
        let key = GraphKey {
            linked,
            shown_by,
            arranged: rows.arranged,
        };
        let mut cache = rows.graph.borrow_mut();
        if cache.0 != key
            && let Some(schema) = self.session.read(cx).schema_model()
        {
            // The rows a view shows, in the order it shows them, seed its tree and canvas; a
            // hidden column still names its node (spec 063).
            let only = (key.arranged != 0).then_some(rows.projection.rows.as_slice());
            cache.1 = rows
                .table
                .graph_of(only, &schema, &key.linked, &key.shown_by)
                .map(Arc::new);
            cache.0 = key;
        }
        cache.1.clone()
    }

    /// The node the selected cell's row stands for: the cell's own when it holds one.
    fn selected_node(&self, cx: &App) -> Option<NodeId> {
        let (row, column) = self.ws.selected?;
        let Output::Rows(rows) = &self.ws.output else {
            return None;
        };
        let linked = self.linked_columns(&rows.table, cx);
        rows.table.node_of_row(row, Some(column), &linked)
    }

    /// Selects the cell that holds `node`, scrolled into view: the node a tree or a canvas of
    /// this result had selected, when it comes back to the table (spec 061). A node the rows do
    /// not hold leaves the selection as it was.
    fn select_node(&mut self, node: &NodeId, window: &mut Window, cx: &mut Context<Self>) {
        let Output::Rows(rows) = &self.ws.output else {
            return;
        };
        let linked = self.linked_columns(&rows.table, cx);
        // Where the person can see it: a row filtered out or a hidden column holds no node here.
        let projection = &rows.projection;
        let Some((row, column)) = rows.table.find_node_in(
            node,
            &linked,
            |row| projection.shows_row(row),
            |column| projection.shows_column(column),
        ) else {
            return;
        };
        self.select_cell(row, column, window, cx);
        self.scroll_row_into_view(row);
        self.scroll_column_into_view(column);
    }

    /// The modes of the result this tab holds (spec 061): its table, which is this tab, and its
    /// nodes as a tree and as a canvas, each in a tab of its own that shares the walk and
    /// goes back here. Nothing before a read has answered; a mode that cannot show the result
    /// stays, with why.
    fn result_views(&self, cx: &App) -> Vec<studio_actions::ViewLink> {
        use studio_actions::{ViewKind, ViewLink};
        let Output::Rows(rows) = &self.ws.output else {
            return Vec::new();
        };
        let graph = self.result_graph(cx);
        let linked = self.linked_columns(&rows.table, cx);
        let modes = [ViewKind::Tree, ViewKind::Canvas];
        let why = match &graph {
            // Link nodes is a stored question's: another read can only return whole nodes.
            _ if !rows.table.has_node_columns(&linked) => Some(if self.stored.is_some() {
                "This result holds no nodes: return whole nodes, or link a key column with Link nodes"
            } else {
                "This result holds no nodes: return whole nodes, as in `return { $p }`"
            }),
            Some(graph) if graph.0.is_empty() => Some("No row of this result holds a node"),
            None => Some("The nodes of this result can be shown once the schema is read"),
            Some(_) => None,
        };
        let shown = graph
            .as_ref()
            .map_or(0, |graph| graph.0.len().min(MAX_RESULT_NODES));
        let total = graph.as_ref().map_or(0, |graph| graph.0.len());
        let says = |what: &str| {
            if total > shown {
                format!("Show the first {shown} of {total} nodes {what}")
            } else {
                format!(
                    "Show the {} {what}",
                    studio_ui::plural(total, "node", "nodes")
                )
            }
        };
        std::iter::once(ViewLink::current(ViewKind::Table))
            .chain(modes.into_iter().map(|kind| match why {
                Some(reason) => ViewLink::disabled_because(kind, reason),
                None => ViewLink::to(kind).saying(says(if kind == ViewKind::Tree {
                    "as a tree"
                } else {
                    "on a canvas"
                })),
            }))
            .collect()
    }

    /// What opens a mode of this result: its nodes, in the order its rows first name them,
    /// the commit they were read at, the node selected here and this tab's key, which is what
    /// every mode of it is named by.
    fn result_view_action(
        &self,
        kind: studio_actions::ViewKind,
        cx: &App,
    ) -> Option<Box<dyn gpui::Action>> {
        use studio_actions::graph::{ShowResultsOnCanvas, ShowSetInTree};
        let Output::Rows(rows) = &self.ws.output else {
            return None;
        };
        let graph = self.result_graph(cx)?;
        let keep = graph.0.len().min(MAX_RESULT_NODES);
        let nodes: Vec<_> = graph.0[..keep].to_vec();
        let links: Vec<(usize, usize)> = graph
            .1
            .iter()
            .copied()
            .filter(|(from, to)| *from < keep && *to < keep)
            .collect();
        // The result's name: the saved view's, whichever tab shows it, or else the tab's own.
        let from = Item::view_family(self, cx)?.to_string();
        // Named as the tab is, in words: the view's name, or the question's title.
        let name = match &self.stored {
            Some(stored) => self
                .saved_self(cx)
                .map(|view| view.name)
                .unwrap_or_else(|| stored.entry.title()),
            None => rows.label.clone(),
        };
        let title = name;
        let at_commit = rows.held_at().map(str::to_owned);
        let (_, snapshot) = self.rows_read_at(rows, cx);
        let selected = self.selected_node(cx);
        match kind {
            studio_actions::ViewKind::Tree => Some(Box::new(ShowSetInTree {
                title,
                nodes: Some(nodes),
                at_commit,
                snapshot,
                select: selected.as_ref().map(|node| node.id.clone()),
                select_type: selected.map(|node| node.type_name),
                from: Some(from),
                links,
                ..Default::default()
            })),
            studio_actions::ViewKind::Canvas => Some(Box::new(ShowResultsOnCanvas {
                title,
                nodes,
                links,
                at_commit,
                snapshot,
                from: Some(from),
                select: selected,
            })),
            _ => None,
        }
    }

    /// The column that names the nodes of each linked key column, by column index (spec 061):
    /// where the person chose one, and the result still has it, as a text column of its own. A
    /// choice the result no longer holds is ignored and kept, as a link whose type left is.
    fn shown_columns(
        &self,
        table: &ResultTable,
        linked: &BTreeMap<usize, String>,
        cx: &App,
    ) -> BTreeMap<usize, usize> {
        let Some(stored) = self.stored.as_ref().filter(|stored| !stored.entry.mutation) else {
            return BTreeMap::new();
        };
        let graph = self.session.read(cx).overrides_key();
        let Some(chosen) = cx
            .try_global::<studio_settings::StudioSettings>()
            .and_then(|settings| settings.row_label_links(&graph, &stored.entry.name))
        else {
            return BTreeMap::new();
        };
        let column_of = |name: &str| table.columns.iter().position(|column| column == name);
        chosen
            .iter()
            .filter_map(|(key, display)| {
                let (key, display) = (column_of(key)?, column_of(display)?);
                (key != display && linked.contains_key(&key) && table.node_types[display].is_none())
                    .then_some((key, display))
            })
            .collect()
    }

    /// Opens the page of the node the selected row names: through the selected cell when its
    /// column is linked, else the row's first linked column (spec 060). A tab held at a commit
    /// opens the page held at it, so the page and the rows agree.
    fn open_row_node(&mut self, _: &OpenRowNode, window: &mut Window, cx: &mut Context<Self>) {
        let (Output::Rows(rows), Some((row, column))) = (&self.ws.output, self.ws.selected) else {
            return;
        };
        let links = self.linked_columns(&rows.table, cx);
        let Some((column, type_name)) = links
            .get_key_value(&column)
            .or_else(|| links.iter().next())
            .map(|(column, type_name)| (*column, type_name.clone()))
        else {
            return;
        };
        let key = rows
            .table
            .rows
            .get(row)
            .and_then(|values| values.get(column))
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty())
            .map(str::to_owned);
        let held = rows.held_at().map(str::to_owned);
        match key {
            Some(key) => window.dispatch_action(
                Box::new(studio_actions::graph::OpenNodePage::new(
                    type_name, key, held, false,
                )),
                cx,
            ),
            None => self.say(
                studio_workspace::ToastKind::Info,
                "This row has no key in the linked column, so there is no node to open.".into(),
                window,
                cx,
            ),
        }
    }

    /// Scrolls the grid so the answer's row `row` is in view, on the line it is drawn on.
    fn scroll_row_into_view(&self, row: usize) {
        let Output::Rows(rows) = &self.ws.output else {
            return;
        };
        if let Some(line) = rows.projection.line_of_row(row) {
            self.results_scroll
                .scroll_to_item(line, ScrollStrategy::Nearest);
        }
    }

    /// The arrangement the answer shown is under (spec 066): the view's own for the view's own
    /// query, and a plain one of its own for any other answer.
    fn arrangement_in_use(&self) -> studio_settings::Arrangement {
        self.ws.presentation.in_use().clone()
    }

    /// The arrangement the answer shown is under, by reference: the one every control draws
    /// and edits, so none can show a view's arrangement over another query's answer.
    fn arrangement_shown(&self) -> &studio_settings::Arrangement {
        self.ws.presentation.in_use()
    }

    /// The answer shown is of another query than the view this tab is (spec 066): the tab's
    /// own answer, whose arrangement, Save and mode are not the view's.
    fn shows_other_answer(&self) -> bool {
        self.ws.shows_other_answer()
    }

    /// The key of this tab without the view it is: its file's, or the scratch tab's own.
    fn plain_key(&self) -> SharedString {
        match &self.path {
            Some(path) => file_key(path).into(),
            None => format!("query:{}", self.number).into(),
        }
    }

    /// Arranges the answer held as the tab's arrangement says, again. The table is untouched; a
    /// selection the new arrangement does not show is let go, and the tree and canvas made of
    /// the rows shown are made again when next asked for (`result_graph`).
    fn reproject(&mut self, cx: &mut Context<Self>) {
        if !self.ws.reproject() {
            return;
        }
        self.results_scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.emit(ItemEvent::UpdateTab);
        self.redraw_results(cx);
        cx.notify();
    }

    /// Takes `arrangement` as the arrangement of the answer shown, which marks a view's tab
    /// changed when it is the view's own and differs from the view as saved (spec 063).
    fn set_arrangement(
        &mut self,
        arrangement: studio_settings::Arrangement,
        cx: &mut Context<Self>,
    ) {
        if self.ws.arrange(arrangement) {
            self.results_scroll.scroll_to_item(0, ScrollStrategy::Top);
            cx.emit(ItemEvent::UpdateTab);
            self.redraw_results(cx);
            self.note_view_changed(cx);
            cx.notify();
        }
    }

    /// Shows every row and column as the question returns them. A saved view keeps what it
    /// saved until Save: the tab is changed, and Revert brings it back.
    fn reset_arrangement(&mut self, _: &ResetArrangement, _: &mut Window, cx: &mut Context<Self>) {
        self.set_arrangement(studio_settings::Arrangement::default(), cx);
    }

    /// Whether this tab's answer can be arranged: any read's, which has rows.
    fn can_arrange(&self) -> bool {
        matches!(self.ws.output, Output::Rows(_))
    }

    fn copy_cell(&mut self, _: &CopyCell, _: &mut Window, cx: &mut Context<Self>) {
        if let (Output::Rows(rows), Some((row, column))) = (&self.ws.output, self.ws.selected)
            && let Some(value) = rows.table.rows.get(row).and_then(|r| r.get(column))
        {
            cx.write_to_clipboard(ClipboardItem::new_string(value_text(value)));
        }
    }

    fn copy_row(&mut self, _: &CopyRow, _: &mut Window, cx: &mut Context<Self>) {
        if let (Output::Rows(rows), Some((row, _))) = (&self.ws.output, self.ws.selected)
            && let Some(json) = rows.table.row_json(row)
        {
            cx.write_to_clipboard(ClipboardItem::new_string(json));
        }
    }

    /// Says `text` in a toast.
    fn say(&self, kind: studio_workspace::ToastKind, text: String, window: &Window, cx: &mut App) {
        if let Some(workspace) = studio_workspace::workspace_for(window) {
            workspace.update(cx, |workspace, cx| workspace.show_toast(kind, text, cx));
        }
    }

    // ---- rendering ----

    fn status_parts(&self, cx: &mut Context<Self>) -> ItemStatus {
        use studio_ui::ds;
        let mut start = Vec::new();
        let mut end = Vec::new();
        // The editor's keys, then the result's: the status bar lists them behind its keyboard
        // button.
        let editor_focus = self.editor.focus_handle(cx);
        let mut keys = vec![
            KeyHint::new("Run the query under the cursor", &Run, &editor_focus),
            KeyHint::new("Show its plan", &Explain, &editor_focus),
            KeyHint::new("Save", &Save, &editor_focus),
            KeyHint::new("Save as…", &SaveAs, &editor_focus),
        ];
        if self.stored.is_none()
            && self
                .analysis
                .as_ref()
                .is_some_and(|analysis| !analysis.problems.is_empty())
        {
            keys.push(KeyHint::new(
                "Go to the next problem",
                &NextProblem,
                &editor_focus,
            ));
            keys.push(KeyHint::new(
                "Go to the previous problem",
                &PreviousProblem,
                &editor_focus,
            ));
            if self.fix_target(cx).is_some() {
                keys.push(KeyHint::new(
                    "Apply the suggested fix",
                    &ApplyFix,
                    &editor_focus,
                ));
            }
        }
        match &self.ws.output {
            Output::Rows(rows) => {
                // The commit it was read at is the count's tooltip, not a fact of its own.
                start.push(
                    div()
                        .id("read-rows")
                        .when_some(rows.commit.clone(), |fact, commit| {
                            fact.tip(studio_ui::ds::tooltip(format!(
                                "Read at graph commit {commit}"
                            )))
                        })
                        .child(ds::meta(IconName::Hash, rows_label(rows.row_count)))
                        .into_any_element(),
                );
                start.push(
                    ds::meta(IconName::Clock, format_elapsed(rows.elapsed)).into_any_element(),
                );
                if let Some(ranking) = &rows.ranking {
                    let (fact, warning) = ranking_fact(ranking);
                    start.push(ds::meta(IconName::Crosshair, fact).into_any_element());
                    if let Some(warning) = warning {
                        start.push(
                            h_flex()
                                .id("ranking-not-exhaustive")
                                .gap(px(studio_ui::ds::space::XS))
                                .child(
                                    studio_ui::ds::icon::meta(IconName::Warning)
                                        .color(Color::Warning),
                                )
                                .child(
                                    studio_ui::ds::text::meta("Not exhaustive")
                                        .color(Color::Warning)
                                        .single_line(),
                                )
                                .tip(studio_ui::ds::tooltip(warning))
                                .into_any_element(),
                        );
                    }
                }
                // Where the rows were read, when it is not the branch the status bar shows: the
                // branch changed since, and a commit pin is named by the commit itself. A
                // statement read no branch of the tab's; a diff says which commits it compared.
                match &rows.read_at {
                    ReadAt::Branch(branch) if *branch != self.branch(cx) => {
                        start.push(ds::meta(IconName::GitBranch, branch.clone()).into_any_element())
                    }
                    ReadAt::Statement => {
                        if let Some(sides) = rows.page.as_ref().and_then(diff_sides) {
                            start.push(sides);
                        }
                    }
                    _ => {}
                }
                // A paged read says which page it shows and whether more follow.
                if rows.page_number > 0 && (rows.next.is_some() || rows.page_number > 1) {
                    let page = match &rows.next {
                        Some(_) => format!("Page {} · more follow", rows.page_number),
                        None => format!("Page {} · the last", rows.page_number),
                    };
                    start.push(ds::meta(IconName::ListTree, page).into_any_element());
                }
                if rows.next.is_some() {
                    let focus = self.main_focus(cx);
                    end.push(
                        ds::button("result-next-page", "Next page")
                            .style(ButtonStyle::Subtle)
                            .start_icon(Icon::new(IconName::ArrowRight))
                            .key_binding(KeyBinding::for_action_in(&NextPage, &focus, cx))
                            .disabled(self.writing)
                            .tip_fn(move |_window, cx| {
                                studio_ui::ds::tooltip_for_action_in_view(
                                    "Read the changes after this page",
                                    &NextPage,
                                    &focus,
                                    cx,
                                )
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.next_page(&NextPage, window, cx)
                            }))
                            .into_any_element(),
                    );
                    keys.push(KeyHint::new(
                        "Read the next page",
                        &NextPage,
                        &self.main_focus(cx),
                    ));
                }
                keys.push(KeyHint::new(
                    "Move between the query and its results",
                    &ToggleResultsFocus,
                    &editor_focus,
                ));
                if self.ws.selected.is_some() {
                    let focus = &self.results_focus;
                    keys.push(KeyHint::new("Copy cell", &CopyCell, focus));
                    keys.push(KeyHint::new("Copy row", &CopyRow, focus));
                    keys.push(KeyHint::new(
                        "Select the cell to the left",
                        &SelectPreviousColumn,
                        focus,
                    ));
                    keys.push(KeyHint::new(
                        "Select the cell to the right",
                        &SelectNextColumn,
                        focus,
                    ));
                }
            }
            Output::Plan(plan) => {
                start.push(
                    div()
                        .id("plan-of")
                        .when_some(plan.commit.clone(), |fact, commit| {
                            fact.tip(studio_ui::ds::tooltip(format!(
                                "Planned at graph commit {commit}"
                            )))
                        })
                        .child(ds::meta(
                            IconName::ListTree,
                            format!("Plan of {}", plan.label),
                        ))
                        .into_any_element(),
                );
                start.push(
                    ds::meta(IconName::Clock, format_elapsed(plan.elapsed)).into_any_element(),
                );
            }
            Output::Running { label } => {
                start.push(
                    h_flex()
                        .gap(px(ds::space::XS))
                        .items_center()
                        .child(ds::spinner())
                        .child(ds::text::meta(label.clone()))
                        .into_any_element(),
                );
            }
            Output::Empty | Output::Written(_) | Output::Failed(_) => {
                if let (None, Some((name, Some(info)))) = (&self.stored, self.current_query())
                    && !info.is_mutation
                    && !info.columns.is_empty()
                {
                    start.push(
                        ds::meta(
                            IconName::ListTree,
                            match info.columns.len() {
                                1 => format!("{name} returns 1 column"),
                                n => format!("{name} returns {n} columns"),
                            },
                        )
                        .into_any_element(),
                    );
                }
                let focus = self.main_focus(cx);
                end.push(ds::key_hint(&Run, "Run", &focus, cx).into_any_element());
                if self.stored.is_none() {
                    end.push(ds::key_hint(&Explain, "Explain", &focus, cx).into_any_element());
                }
            }
        }
        ItemStatus { start, end, keys }
    }

    /// The page's toolbar, as the table's: what the page runs on the leading side (the query
    /// under the cursor, or the stored query), the commit it reads and its actions on the
    /// trailing side, Run last.
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // Save, Save as new view and Revert take the room the labels would: a view with changes
        // draws the toolbar's other buttons as their icons, so Run stays in reach (spec 063).
        if self.view_changed(cx) {
            self.compact.set(true);
        }
        let focus = self.main_focus(cx);
        let (icon, title, kind): (IconName, Option<String>, Option<&str>) = match &self.stored {
            // Said in words; the technical name is in the tip (spec 060).
            // The tab names it, so the toolbar does not say it again: it says what it is, and
            // gives the name its room.
            Some(stored) => (
                IconName::Server,
                None,
                Some(if stored.entry.mutation {
                    "action · changes data"
                } else {
                    "question"
                }),
            ),
            None => match self.current_query() {
                Some((name, Some(info))) if !name.is_empty() => (
                    IconName::FileCode,
                    Some(name.to_owned()),
                    Some(if info.is_mutation { "writes" } else { "reads" }),
                ),
                Some((name, None)) if !name.is_empty() => {
                    (IconName::FileCode, Some(name.to_owned()), None)
                }
                _ => (IconName::FileCode, None, None),
            },
        };
        let tip = match &self.stored {
            Some(stored) => format!(
                "Stored query {}: the server runs it by name, and its text stays there",
                stored.entry.name
            ),
            None => "The query under the cursor".to_owned(),
        };
        let busy = self.writing;
        let run_tip = match &self.stored {
            Some(stored) => format!("Run {} with the values below", stored.entry.name),
            None => "Run the query under the cursor".to_owned(),
        };
        studio_ui::ds::toolbar_wrapping(cx)
            .relative()
            .child(studio_ui::ds::measure_width(
                self.toolbar_width.clone(),
                cx.entity_id(),
            ))
            .children(studio_workspace::view_strip(Item::views(self, cx), cx))
            // What the tab is, in a word; with no room for it, the strip and the buttons keep
            // theirs, and the tab's title and the tooltips say the rest.
            // A view's Save, Save as and Revert need the room (spec 063).
            .when(!self.compact.get(), |toolbar| {
                toolbar.child(
                    h_flex()
                        .id("query-title")
                        .min_w_0()
                        .gap(px(space::INLINE))
                        .items_center()
                        .tip(studio_ui::ds::tooltip(tip))
                        .child(studio_ui::ds::icon::lead(icon))
                        .children(title.map(|title| {
                            studio_ui::ds::text::title(title).single_line().truncate()
                        }))
                        .children(kind.map(studio_ui::ds::text::muted)),
                )
            })
            .children(
                self.file_error
                    .clone()
                    .map(|error| studio_ui::ds::text::error(error).single_line().truncate()),
            )
            // The rows shown were read at a commit the branch has moved past.
            .when(self.is_stale(cx), |toolbar| {
                let focus = focus.clone();
                toolbar.child(
                    studio_ui::ds::button("newer-rows", "Newer data · Refresh")
                        .style(ButtonStyle::Tinted(ui::TintColor::Accent))
                        .disabled(busy)
                        .tip_fn(move |_window, cx| {
                            studio_ui::ds::tooltip_for_action_in_view(
                                "The branch moved since these rows were read; read them again",
                                &Refresh,
                                &focus,
                                cx,
                            )
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_rows(cx))),
                )
            })
            .children(self.render_view_changes(cx))
            .child(div().flex_1())
            .children(self.render_workflow_controls(cx))
            .child(self.render_snapshot_picker(cx))
            .children(self.render_source_toggle(cx))
            // A stored query's plan needs its text, which the server does not send; a view's
            // answer first shows no query to explain.
            .when(self.stored.is_none() && !self.data_first(), |toolbar| {
                toolbar.child(
                    studio_ui::ds::button("explain", "Explain")
                        .start_icon(Icon::new(IconName::ListTree))
                        .key_binding(KeyBinding::for_action_in(&Explain, &focus, cx))
                        .tip_fn({
                            let focus = focus.clone();
                            move |_window, cx| {
                                studio_ui::ds::tooltip_for_action_in_view(
                                    "Show the plan of the query under the cursor",
                                    &Explain,
                                    &focus,
                                    cx,
                                )
                            }
                        })
                        .on_click(
                            cx.listener(|this, _, window, cx| this.explain(&Explain, window, cx)),
                        ),
                )
            })
            .child(
                studio_ui::ds::button("run", if self.compact.get() { "" } else { "Run" })
                    .style(ButtonStyle::Filled)
                    .start_icon(Icon::new(IconName::PlayFilled))
                    .key_binding(KeyBinding::for_action_in(&Run, &focus, cx))
                    .disabled(busy)
                    .tip_fn({
                        let focus = focus.clone();
                        move |_window, cx| {
                            if busy {
                                studio_ui::ds::tooltip_view(
                                    "A write is in flight; wait for its outcome.",
                                    cx,
                                )
                            } else {
                                studio_ui::ds::tooltip_for_action_in_view(
                                    run_tip.clone(),
                                    &Run,
                                    &focus,
                                    cx,
                                )
                            }
                        }
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.run(&Run, window, cx))),
            )
    }

    /// Edit source / Hide source, for a saved view of text: its answer first, the query one click
    /// away (spec 066).
    fn render_source_toggle(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.is_source_view() {
            return None;
        }
        let focus = self.main_focus(cx);
        let shown = self.source_shown;
        let words = if shown { "Hide source" } else { "Edit source" };
        let label = if self.compact.get() { "" } else { words };
        let compact = self.compact.get();
        let key = KeyBinding::for_action_in(&ToggleSource, &focus, cx);
        Some(
            studio_ui::ds::button("edit-source", label)
                .style(ButtonStyle::Subtle)
                .start_icon(Icon::new(if shown {
                    IconName::EyeOff
                } else {
                    IconName::FileCode
                }))
                .toggle_state(shown)
                // Icon only when narrow: a key beside no label reads as a stray.
                .when(!compact, |button| button.key_binding(key))
                .tip_fn(move |_window, cx| {
                    studio_ui::ds::tooltip_for_action_in_view(
                        if shown {
                            "Hide the query; the view keeps its answer"
                        } else {
                            "Show the query this view runs, to change it"
                        },
                        &ToggleSource,
                        &focus,
                        cx,
                    )
                })
                .on_click(
                    cx.listener(|this, _, window, cx| {
                        this.toggle_source(&ToggleSource, window, cx)
                    }),
                )
                .into_any_element(),
        )
    }

    /// The height the problems list takes: a row each, up to [`PROBLEM_ROWS`], then it scrolls;
    /// `None` when there are none to list. Its view is drawn cached, so it is laid out at this
    /// size rather than measured.
    fn problems_height(&self) -> Option<f32> {
        if self.stored.is_some() {
            return None;
        }
        let count = self.analysis.as_ref()?.problems.len();
        (count > 0).then(|| {
            count.min(PROBLEM_ROWS) as f32 * studio_ui::ds::size::ROW + 2. * space::XS + 1.
        })
    }

    /// The problems list, drawn by its own view ([`Part`]). It reads only what the tab
    /// holds (the check, the problem gone to, the one ⌘. fixes), never the editor, so a key in
    /// the query leaves it as it was.
    fn render_problems(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.problems_height()?;
        let count = self.analysis.as_ref()?.problems.len();
        Some(
            v_flex()
                .size_full()
                .py(px(space::XS))
                .border_t_1()
                .border_color(studio_ui::ds::surface::rule(cx))
                .child(
                    uniform_list(
                        "query-problems",
                        count,
                        cx.processor(|this, range, _window, cx| {
                            this.render_problem_rows(range, cx)
                        }),
                    )
                    .track_scroll(&self.problems_scroll)
                    .flex_1(),
                )
                .into_any_element(),
        )
    }

    fn render_problem_rows(
        &mut self,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(analysis) = self.analysis.clone() else {
            return Vec::new();
        };
        let (hover, selected_bg) = (
            studio_ui::ds::surface::hover(cx),
            studio_ui::ds::surface::selected_document(cx),
        );
        // The problem ⌘. fixes shows the key on its Fix button.
        let fixed_by_key = self.fix_shown;
        let editor_focus = self.editor_focus.clone();
        range
            .filter_map(|index| {
                let (problem, _) = analysis.problems.get(index)?;
                let position = match (problem.line, problem.column) {
                    (Some(line), Some(column)) => format!("{line}:{column}"),
                    _ => String::new(),
                };
                let tip = match &problem.fix {
                    Some(fix) => format!("{} · Fix: {fix}", problem.message),
                    None => problem.message.clone(),
                };
                let row = h_flex()
                    .id(("problem", index))
                    .h(px(studio_ui::ds::size::ROW))
                    .px(px(space::MD))
                    .gap(px(space::MD))
                    .items_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .when(self.selected_problem == Some(index), |row| {
                        row.bg(selected_bg)
                    })
                    .tip(studio_ui::ds::tooltip(tip))
                    .child(studio_ui::ds::icon::meta(IconName::XCircle).color(Color::Error))
                    .child(
                        div()
                            .flex_none()
                            .child(studio_ui::ds::text::meta(problem.code.clone()).single_line()),
                    )
                    .child(
                        h_flex()
                            .min_w_0()
                            .flex_1()
                            .gap(px(space::MD))
                            .overflow_hidden()
                            .child(
                                studio_ui::ds::text::body(problem.message.clone())
                                    .single_line()
                                    .truncate(),
                            )
                            .children(problem.fix.clone().map(|fix| {
                                studio_ui::ds::text::muted(format!("Fix: {fix}"))
                                    .single_line()
                                    .truncate()
                            })),
                    )
                    .when(!problem.edits.is_empty(), |row| {
                        let focus = editor_focus.clone();
                        row.child(
                            studio_ui::ds::row_button(("apply-fix", index), "Fix")
                                .style(ButtonStyle::Tinted(ui::TintColor::Accent))
                                .when(fixed_by_key == Some(index), |button| {
                                    button.key_binding(KeyBinding::for_action_in(
                                        &ApplyFix, &focus, cx,
                                    ))
                                })
                                .tip_fn(move |_window, cx| {
                                    studio_ui::ds::tooltip_for_action_in_view(
                                        "Apply the compiler's suggested edit",
                                        &ApplyFix,
                                        &focus,
                                        cx,
                                    )
                                })
                                // The check held when clicked: the list is not drawn again for
                                // a check that found the same problems in edited text.
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let Some(checked) = this.analysis.clone() else {
                                        return;
                                    };
                                    if let Some((problem, _)) = checked.problems.get(index) {
                                        this.apply_fix(&checked.text, &problem.edits, window, cx)
                                    }
                                })),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .child(studio_ui::ds::text::meta(position).single_line()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_problem(index, window, cx)
                    }));
                Some(row.into_any_element())
            })
            .collect()
    }

    /// Goes to problem `index`: it is the one ⌘. fixes, its row is shown in the list and the
    /// cursor goes to its place when it has one.
    fn select_problem(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(count) = self.analysis.as_ref().map(|a| a.problems.len()) else {
            return;
        };
        if index >= count {
            return;
        }
        self.selected_problem = Some(index);
        self.problems_scroll
            .scroll_to_item(index, ScrollStrategy::Nearest);
        self.redraw_problems(cx);
        match self.problem_place(index, cx) {
            Some(place) => self.jump_to(place.start, window, cx),
            None => window.focus(&self.editor_focus, cx),
        }
        cx.notify();
    }

    /// F8: the next problem after the cursor, or after the one gone to, round to the first.
    fn next_problem(&mut self, _: &NextProblem, window: &mut Window, cx: &mut Context<Self>) {
        self.step_problem(true, window, cx);
    }

    fn previous_problem(
        &mut self,
        _: &PreviousProblem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_problem(false, window, cx);
    }

    fn step_problem(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = match &self.analysis {
            Some(analysis) if self.stored.is_none() && !analysis.problems.is_empty() => {
                analysis.problems.len()
            }
            _ => return,
        };
        let index = match self.selected_problem {
            Some(index) if forward => (index + 1) % count,
            Some(index) => (index + count - 1) % count,
            // From the cursor: problems are in the order of the text, those with no place last.
            None => {
                let starts: Vec<Option<usize>> = (0..count)
                    .map(|index| self.problem_place(index, cx).map(|place| place.start))
                    .collect();
                let cursor = self.cursor;
                if forward {
                    starts
                        .iter()
                        .position(|start| start.is_some_and(|start| start > cursor))
                        .unwrap_or(0)
                } else {
                    starts
                        .iter()
                        .rposition(|start| start.is_some_and(|start| start < cursor))
                        .unwrap_or(count - 1)
                }
            }
        };
        self.select_problem(index, window, cx);
    }

    /// The problem ⌘. fixes: the one gone to, else the one under the cursor, when it has a fix.
    fn fix_target(&self, cx: &App) -> Option<usize> {
        let analysis = self.analysis.as_ref()?;
        let has_fix = |index: usize| {
            analysis
                .problems
                .get(index)
                .is_some_and(|(problem, _)| !problem.edits.is_empty())
        };
        self.selected_problem
            .filter(|&index| has_fix(index))
            .or_else(|| {
                (0..analysis.problems.len())
                    .find(|&index| has_fix(index) && self.problem_holds(index, self.cursor, cx))
            })
    }

    /// ⌘.: applies the compiler's suggested edit for the problem gone to or under the cursor.
    fn apply_fix_action(&mut self, _: &ApplyFix, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(index), Some(analysis)) = (self.fix_target(cx), self.analysis.clone()) else {
            return;
        };
        if let Some((problem, _)) = analysis.problems.get(index) {
            self.apply_fix(&analysis.text, &problem.edits, window, cx);
        }
    }

    /// Applies a suggestion's edits, if the text is still the text they were made for.
    fn apply_fix(
        &mut self,
        checked: &str,
        edits: &[(std::ops::Range<usize>, String)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editor.read(cx).text(cx) != checked {
            return;
        }
        self.editor.update(cx, |editor, cx| {
            editor.edit(
                edits.iter().rev().map(|(range, text)| {
                    (
                        MultiBufferOffset(range.start)..MultiBufferOffset(range.end),
                        text.clone(),
                    )
                }),
                cx,
            )
        });
        let focus = self.editor.focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// The parameters as a field grid: each name, its input and its type.
    fn render_params(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use studio_ui::ds::{self, size, space};
        let params = self.shown_params()?;
        if params.is_empty() {
            return None;
        }
        let node_links = self
            .stored
            .as_ref()
            .map(|stored| self.session.read(cx).node_params(&stored.entry.name, cx))
            .unwrap_or_default();
        Some(
            v_flex()
                .flex_none()
                .px(px(space::EDGE))
                .py(px(space::LG))
                .border_b_1()
                .border_color(ds::surface::rule(cx))
                .child(
                    ds::fields().children(params.iter().filter_map(|(name, ty, nullable)| {
                        let input = self.params.get(name)?.clone();
                        // A stored query's person never sees its code: the parameter is named
                        // in words, and what it takes is the field's hint. A node's key says
                        // which node it is (spec 060).
                        let (label, ty) = match &self.stored {
                            Some(stored) => {
                                let label = stored
                                    .entry
                                    .params
                                    .iter()
                                    .find(|param| param.name == *name)
                                    .map(|param| param.label())
                                    .unwrap_or_else(|| name.clone());
                                let note = match node_links.get(name) {
                                    Some(type_name)
                                        if stored.from_node.as_deref() == Some(name.as_str()) =>
                                    {
                                        format!("{type_name} key · from the node")
                                    }
                                    Some(type_name) => format!("{type_name} key"),
                                    None if *nullable => "optional".to_owned(),
                                    None => String::new(),
                                };
                                (label, note)
                            }
                            None => (
                                format!("${name}"),
                                format!("{ty}{}", if *nullable { "?" } else { "" }),
                            ),
                        };
                        Some(ds::field(
                            label,
                            h_flex()
                                .gap(px(space::MD))
                                .items_center()
                                .child(
                                    ds::field_frame(false, cx)
                                        .flex_1()
                                        .max_w(px(size::INSPECTOR_WIDTH))
                                        .child(ds::field_input(input)),
                                )
                                .child(ds::text::meta(ty).single_line()),
                        ))
                    })),
                )
                .into_any_element(),
        )
    }

    /// "With Slug t-103." for a stored query's values as they will be sent, each parameter by its
    /// label; none for a query written in the editor or one with no values.
    fn stored_values_words(&self, prepared: &Prepared) -> Option<String> {
        let stored = self.stored.as_ref()?;
        let values = prepared.params.as_ref()?.as_object()?;
        let mut words: Vec<String> = stored
            .entry
            .params
            .iter()
            .filter_map(|param| {
                let value = values.get(&param.name)?;
                let mut text = value_text(value);
                if text.chars().count() > 40 {
                    text = text.chars().take(40).collect::<String>() + "…";
                }
                Some(format!("{} {text}", param.label()))
            })
            .collect();
        (!words.is_empty()).then(|| {
            words.truncate(6);
            format!("With {}.", words.join(", "))
        })
    }

    fn render_confirm(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use studio_ui::ds::{self, space};
        let pending = self.pending_write.as_ref()?;
        let (said, button) = confirm_words(&pending.prepared, &pending.branch);
        let mut what = pending.destroys.clone().unwrap_or(said);
        // A stored write names the values it sends, so a person knows which parameter holds
        // which (several can take the same type's key).
        if let Some(values) = self.stored_values_words(&pending.prepared) {
            what = format!("{what} {values}");
        }
        // Two windows can both be on the same branch name: the bar names where this lands.
        let what = format!(
            "{} · {what}",
            self.session.read(cx).write_scope(&pending.branch, cx)
        );
        let confirm_focus = self.confirm_focus.clone();
        // A write Studio cannot put back is marked as one that destroys.
        let variant = if pending.destroys.is_some() {
            ds::Variant::Destructive
        } else {
            ds::Variant::Primary
        };
        Some(
            warning_bar(what, cx)
                .key_context("QueryConfirm")
                .track_focus(&self.confirm_focus)
                .on_action(cx.listener(Self::confirm_write))
                .on_action(cx.listener(Self::cancel_write))
                .child(
                    h_flex()
                        .gap(px(space::XS))
                        .child(
                            ds::button("cancel-write", "Cancel")
                                .key_binding(KeyBinding::for_action_in(
                                    &menu::Cancel,
                                    &confirm_focus,
                                    cx,
                                ))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cancel_write(&menu::Cancel, window, cx)
                                })),
                        )
                        .child(
                            ds::button("confirm-write", button)
                                .variant(variant)
                                .key_binding(KeyBinding::for_action_in(
                                    &menu::Confirm,
                                    &confirm_focus,
                                    cx,
                                ))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_write(&menu::Confirm, window, cx)
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The bar that says the file changed on disk after the draft was typed over it: the draft
    /// is kept, and the person saves it over the file (↵ once ⌘S asked) or takes the file's
    /// text. Nothing is written over the file without it.
    fn render_disk_change(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use studio_ui::ds::{self, space};
        let change = self.disk_change.as_ref()?;
        let name = self.path.as_deref().map(file_name).unwrap_or_default();
        let said = if change.asked {
            format!(
                "{name} changed on disk after this draft was made. Save writes the draft over it; \
                 the file's text is gone then."
            )
        } else {
            format!(
                "{name} changed on disk after this draft was made. The draft is kept; nothing is \
                 written over the file until you choose."
            )
        };
        let focus = self.file_focus.clone();
        Some(
            warning_bar(said, cx)
                .key_context("QueryConfirm")
                .track_focus(&self.file_focus)
                .on_action(
                    cx.listener(|this, _: &menu::Confirm, window, cx| this.save_over(window, cx)),
                )
                .on_action(cx.listener(|this, _: &menu::Cancel, window, cx| {
                    this.focus_source(window, cx);
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .gap(px(space::XS))
                        .child(
                            ds::button("take-disk-text", "Use the file's text")
                                .tip(studio_ui::ds::tooltip(
                                    "Replace the draft with what the file holds now (⌘Z brings \
                                     the draft back)",
                                ))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.take_disk_text(window, cx)
                                })),
                        )
                        .child(
                            ds::button("save-over", "Save over it")
                                .style(ButtonStyle::Filled)
                                .disabled(self.saving)
                                .key_binding(KeyBinding::for_action_in(&menu::Confirm, &focus, cx))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.save_over(window, cx)),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The bar that says the tab's file is gone, so the text it holds is on no disk: Save As
    /// keeps it elsewhere, and Save writes it back where it was.
    fn render_file_gone(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use studio_ui::ds;
        self.file_gone.as_ref()?;
        let name = self.path.as_deref().map(file_name).unwrap_or_default();
        let focus = self.editor_focus.clone();
        let said = format!(
            "{name} is not on disk any more: it was moved or deleted. This is the text the tab \
             last held; Save As keeps it, and Save writes it back where it was."
        );
        Some(
            warning_bar(said, cx)
                .child(
                    ds::button("file-gone-save-as", "Save As…")
                        .style(ButtonStyle::Filled)
                        .disabled(self.saving)
                        .key_binding(KeyBinding::for_action_in(&SaveAs, &focus, cx))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.save_as(&SaveAs, window, cx)),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_results(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let shown = match &self.ws.output {
            Output::Rows(rows) => return self.render_rows(rows, window, cx),
            Output::Empty => self.render_expected(cx),
            Output::Running { .. } => v_flex().flex_1().min_h_0().into_any_element(),
            Output::Plan(plan) => self.render_plan(plan, cx),
            Output::Written(result) => self.render_written(result, cx),
            Output::Failed(failure) => self.render_failure(failure, cx),
        };
        // The keyboard can rest here: a view that shows its answer first puts it on its results,
        // and a focus on a part that is not drawn would take every key and action away.
        v_flex()
            .flex_1()
            .min_h_0()
            .track_focus(&self.results_focus)
            .child(shown)
            .into_any_element()
    }

    /// Before the first run: the columns the query under the cursor will return, or what Run
    /// will do.
    fn render_expected(&self, cx: &mut Context<Self>) -> AnyElement {
        use studio_ui::ds;
        let focus = self.main_focus(cx);
        let run_hint = ds::key_hint(&Run, "Run", &focus, cx);
        let writes = |name: &str, branch: String| {
            ds::empty_state(IconName::Warning, format!("{name} changes data")).child(
                ds::text::meta(format!("Run asks before it writes to {branch}")),
            )
        };
        if let Some(stored) = &self.stored {
            if stored.entry.mutation {
                return v_flex()
                    .flex_1()
                    .min_h_0()
                    .child(writes(&stored.entry.name, self.branch(cx)))
                    .into_any_element();
            }
            return v_flex()
                .flex_1()
                .min_h_0()
                .child(ds::empty_state(IconName::PlayFilled, "Results appear here").child(run_hint))
                .into_any_element();
        }
        match self.current_query() {
            Some((_, Some(info))) if !info.is_mutation && !info.columns.is_empty() => {
                let columns: Vec<GridColumn> = info
                    .columns
                    .iter()
                    // Named as the answer will name them, so a run leaves the headers as
                    // they were.
                    .map(|c| {
                        GridColumn::new(c.column.clone(), c.column.clone())
                            .icon(crate::results::kind_icon(&c.kind, c.node_type.is_some()))
                            .detail(type_label(c))
                            .width(px(crate::results::header_width(
                                &c.column,
                                Some(&type_label(c)),
                                crate::results::kind_icon(&c.kind, c.node_type.is_some()).is_some(),
                            )))
                    })
                    .collect();
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("expected-columns")
                            .overflow_x_scroll()
                            .child(grid_header(&columns, px(ROW_NUMBER_WIDTH), cx)),
                    )
                    .into_any_element()
            }
            Some((name, Some(info))) if info.is_mutation => v_flex()
                .flex_1()
                .min_h_0()
                .child(writes(name, self.branch(cx)))
                .into_any_element(),
            _ => v_flex()
                .flex_1()
                .min_h_0()
                .child(ds::empty_state(IconName::PlayFilled, "Results appear here").child(run_hint))
                .into_any_element(),
        }
    }

    fn render_rows(
        &self,
        rows: &RowsOutput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let places = self.result_places(rows, window);
        let table = &rows.table;
        let projection = &rows.projection;
        let linked = self.linked_columns(table, cx);
        // The columns shown, in the order shown; every index below is the answer's own.
        let columns: Vec<GridColumn> = projection
            .columns
            .iter()
            .map(|&i| (i, &table.columns[i]))
            .map(|(i, name)| {
                let mut column = GridColumn::new(name.clone(), name.clone())
                    .width(px(rows.widths[i]))
                    .align_right(rows.right_aligned[i])
                    .icon(table.column_icon(i));
                let ty = table.types.get(i).cloned().flatten();
                // A ranked read's score columns say so beside their type.
                let score = rows
                    .ranking
                    .as_ref()
                    .is_some_and(|ranking| ranking.score_columns.contains(name));
                match (ty, score) {
                    // A linked column says which node its keys open.
                    _ if linked.contains_key(&i) => {
                        let detail = format!("→ {}", linked[&i]);
                        // Said in the header where it fits beside the name; the links' colour
                        // says it where the column is narrow.
                        if rows.widths[i]
                            >= crate::results::header_width(
                                name,
                                Some(&detail),
                                table.column_icon(i).is_some(),
                            )
                        {
                            column = column.detail(detail)
                        }
                    }
                    (Some(ty), true) => column = column.detail(format!("{ty} · score")),
                    (None, true) => column = column.detail("score"),
                    (Some(ty), false) => column = column.detail(ty),
                    (None, false) => {}
                }
                column
            })
            .collect();
        let total: f32 = ROW_NUMBER_WIDTH
            + projection
                .columns
                .iter()
                .map(|at| rows.widths[*at])
                .sum::<f32>();
        let header = || {
            resizable_grid_header(
                &columns,
                Some(&places),
                px(ROW_NUMBER_WIDTH),
                // With no rows the header is not in the sideways scroller: it starts at 0. With
                // rows, as far as the columns drawn are picked from ([`Self::result_places`]).
                if projection.lines.is_empty() {
                    Pixels::ZERO
                } else {
                    studio_ui::scrolled_within(
                        -self.results_hscroll.offset().x,
                        px(total),
                        // The scroller's own width as last laid out, else the window's.
                        Some(self.results_hscroll.bounds().size.width)
                            .filter(|width| *width > Pixels::ZERO)
                            .unwrap_or(window.viewport_size().width),
                    )
                },
                |index, edge| {
                    let at = projection.columns[index];
                    Some(self.render_resize_handle(at, edge, rows.widths[at], cx))
                },
                |place| {
                    let at = projection.columns[place];
                    self.column_header(rows, place, rows.widths[at], cx)
                },
                cx,
            )
        };
        let body = if table.rows.is_empty() {
            v_flex()
                .flex_1()
                .min_h_0()
                .child(header())
                .child(studio_ui::ds::empty_state(IconName::Hash, "No rows"))
                .into_any_element()
        } else if projection.columns.is_empty() {
            v_flex()
                .flex_1()
                .min_h_0()
                .child(
                    studio_ui::ds::empty_state(IconName::EyeOff, "Every column is hidden")
                        .child(self.reset_button(cx)),
                )
                .into_any_element()
        } else if projection.lines.is_empty() {
            // Zero matches is an answer, with its way back (constitution VII).
            let kept = format!(
                "The filters keep none of the {} this answer holds.",
                studio_ui::plural(projection.total, "row", "rows")
            );
            v_flex()
                .flex_1()
                .min_h_0()
                .child(header())
                .child(
                    studio_ui::ds::empty_state(IconName::Filter, "No rows match")
                        .child(studio_ui::ds::text::meta(kept))
                        .child(self.reset_button(cx)),
                )
                .into_any_element()
        } else {
            div()
                .id("query-results-scroll")
                .flex_1()
                .min_h_0()
                .overflow_x_scroll()
                .track_scroll(&self.results_hscroll)
                .child(
                    v_flex().h_full().w(px(total)).child(header()).child(
                        uniform_list(
                            "query-results",
                            projection.lines.len(),
                            cx.processor(|this, range, window, cx| {
                                this.render_grid_rows(range, window, cx)
                            }),
                        )
                        .track_scroll(&self.results_scroll)
                        .flex_1(),
                    ),
                )
                .into_any_element()
        };
        // Keys typed into the filter's value field are text, not the results': while a filter
        // is being written (`editing`) ↵ adds it and Esc drops it, as in the Data table.
        let mut context = gpui::KeyContext::default();
        context.add("QueryResults");
        if self.draft_takes_keys(window, cx) {
            context.add("editing");
        }
        v_flex()
            .key_context(context)
            .track_focus(&self.results_focus)
            .on_action(cx.listener(Self::add_filter))
            .on_action(cx.listener(Self::clear_filters))
            .on_action(cx.listener(Self::confirm_draft))
            .on_action(cx.listener(Self::cancel_draft))
            .on_action(cx.listener(Self::copy_cell))
            .on_action(cx.listener(Self::copy_row))
            .on_action(cx.listener(Self::open_row_node))
            .on_action(
                cx.listener(|this, _: &menu::SelectNext, _, cx| this.move_selection(1, 0, cx)),
            )
            .on_action(
                cx.listener(|this, _: &menu::SelectPrevious, _, cx| this.move_selection(-1, 0, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectNextColumn, _, cx| this.move_selection(0, 1, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectPreviousColumn, _, cx| this.move_selection(0, -1, cx)),
            )
            // A column's edge dragged anywhere over the results resizes it until released.
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<ColumnDrag>, _, cx| {
                    this.drag_column(event, cx)
                }),
            )
            // Released, by a drop here or elsewhere, or a click that dragged nothing.
            .capture_any_mouse_up(cx.listener(|this, _, _, cx| {
                if this.resizing.take().is_some() {
                    this.redraw_results(cx);
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.resizing.take().is_some() {
                        this.redraw_results(cx);
                    }
                }),
            )
            .flex_1()
            .min_h_0()
            .children(self.render_arrange_bar(rows, window, cx))
            .child(body)
            .children(self.arrange_ui.header_menu())
            .into_any_element()
    }

    /// Clears the arrangement: every row and column, as the question returns them.
    fn reset_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.results_focus.clone();
        studio_ui::ds::button("arrange-clear", "Show every row and column")
            .start_icon(Icon::new(IconName::RotateCcw))
            .style(ButtonStyle::Tinted(ui::TintColor::Accent))
            .tip_fn(move |_window, cx| {
                studio_ui::ds::tooltip_for_action_in_view(
                    "Take the arrangement off the answer; a saved view keeps its own until you save",
                    &ResetArrangement,
                    &focus,
                    cx,
                )
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.reset_arrangement(&ResetArrangement, window, cx)
            }))
    }

    /// The right edge of result column `index`'s header: drag to make the column wider or
    /// narrower, click twice to fit it to its values again.
    fn render_resize_handle(
        &self,
        index: usize,
        edge: ColumnEdge,
        width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let active = self
            .resizing
            .as_ref()
            .is_some_and(|resizing| resizing.column == index);
        let on_start = cx.listener(move |this, event: &MouseDownEvent, _, cx| {
            this.resizing = Some(ColumnResize::new(index, event, width));
            this.redraw_results(cx);
        });
        let on_reset = cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.resizing = None;
            this.resize_column(index, None, cx);
        });
        studio_ui::column_resize_handle(cx.entity_id(), index, edge, active, on_start, on_reset, cx)
            .into_any_element()
    }

    fn drag_column(&mut self, event: &DragMoveEvent<ColumnDrag>, cx: &mut Context<Self>) {
        let Some(resizing) = &self.resizing else {
            return;
        };
        if !ColumnDrag::of(event, cx.entity_id(), cx) {
            return;
        }
        let (index, width) = (resizing.column, resizing.width(event));
        self.resize_column(index, Some(width), cx);
    }

    /// Sets result column `index` to `width`, or fits it to its values again with `None`. The
    /// width holds for that column name in later results.
    fn resize_column(&mut self, index: usize, width: Option<f32>, cx: &mut Context<Self>) {
        let Output::Rows(rows) = &mut self.ws.output else {
            return;
        };
        let Some(name) = rows.table.columns.get(index) else {
            return;
        };
        let width = match width {
            Some(width) => {
                self.column_widths.insert(name.clone(), width);
                width
            }
            None => {
                self.column_widths.remove(name);
                rows.table.column_width(index)
            }
        };
        if rows.widths[index] == width {
            return;
        }
        rows.widths[index] = width;
        cx.emit(ItemEvent::UpdateTab);
        self.redraw_results(cx);
        cx.notify();
    }

    /// The result columns this frame draws: those in the sideways view, one either side, and
    /// the selected cell's (`studio_ui::grid_places`).
    fn result_places(&self, rows: &RowsOutput, window: &Window) -> Vec<GridPlace> {
        // Only the columns shown have a place; a place's index is its place among them.
        let widths: Vec<Pixels> = rows
            .projection
            .columns
            .iter()
            .map(|&at| px(rows.widths[at]))
            .collect();
        // The row numbers scroll with the columns. The view is never wider than the window,
        // whose width is this frame's.
        let width = window.viewport_size().width;
        let content = widths.iter().fold(px(ROW_NUMBER_WIDTH), |sum, w| sum + *w);
        let scrolled = studio_ui::scrolled_within(-self.results_hscroll.offset().x, content, width);
        let start = scrolled - px(ROW_NUMBER_WIDTH);
        let mut drawn = columns_in_view(&widths, start..start + width);
        if let Some(drawn) = self
            .ws
            .selected
            .and_then(|(_, column)| rows.projection.column_place(column))
            .and_then(|place| drawn.get_mut(place))
        {
            *drawn = true;
        }
        grid_places(&drawn, &widths)
    }

    fn render_grid_rows(
        &mut self,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Output::Rows(rows) = &self.ws.output else {
            return Vec::new();
        };
        let places = self.result_places(rows, window);
        let (disabled, default) = (Color::Disabled.color(cx), Color::Default.color(cx));
        let selected = self.ws.selected;
        let linked = self.linked_columns(&rows.table, cx);
        let accent = Color::Accent.color(cx);
        let projection = &rows.projection;
        let count = projection.columns.len();
        range
            .filter_map(|line_at| {
                let (ix, ordinal) = match projection.lines.get(line_at)? {
                    // The head of a group: its value, from the first row that holds it, and
                    // how many rows it gathers (spec 063).
                    Line::Group { first, count } => {
                        let value = projection
                            .grouped
                            .and_then(|column| rows.table.rows.get(*first)?.get(column))?;
                        let missing = studio_ui::projection::is_empty(value);
                        let label = if missing {
                            "No value".to_owned()
                        } else {
                            format_value(value)
                        };
                        return Some(
                            grid_line(false, cx)
                                .id(("arrange-group", line_at))
                                .w_full()
                                .child(grid_gutter(px(ROW_NUMBER_WIDTH), "", cx))
                                .child(
                                    h_flex()
                                        .min_w_0()
                                        .gap(px(space::SM))
                                        .px(px(space::LG))
                                        .items_center()
                                        .child(
                                            studio_ui::ds::text::body(label)
                                                .weight(studio_ui::ds::text::weight::HEADING)
                                                .color(if missing {
                                                    Color::Muted
                                                } else {
                                                    Color::Default
                                                })
                                                .when(missing, |label| label.italic())
                                                .single_line()
                                                .truncate(),
                                        )
                                        .child(
                                            studio_ui::ds::text::meta(studio_ui::plural(
                                                *count, "row", "rows",
                                            ))
                                            .single_line(),
                                        ),
                                )
                                .into_any_element(),
                        );
                    }
                    Line::Row { row, ordinal } => (*row, *ordinal),
                };
                let values = rows.table.rows.get(ix)?;
                let shown = rows.shown.get(ix)?.get_or_init(|| cells_of(values));
                let row_selected = selected.is_some_and(|(row, _)| row == ix);
                Some(
                    grid_line(row_selected, cx)
                        .child(grid_gutter(
                            px(ROW_NUMBER_WIDTH),
                            (ordinal + 1).to_string(),
                            cx,
                        ))
                        .children(places.iter().map(|place| {
                            let place = match *place {
                                GridPlace::Column(place) => place,
                                GridPlace::Gap(width) => {
                                    return div().w(width).flex_none().into_any_element();
                                }
                            };
                            let column = projection.columns[place];
                            let cell_selected = selected == Some((ix, column));
                            let right = rows.right_aligned[column];
                            let is_link =
                                linked.contains_key(&column) && values[column].is_string();
                            let text = studio_ui::cell_text(shown[column].clone(), cx).color(
                                if values[column].is_null() {
                                    disabled
                                } else if is_link {
                                    accent
                                } else {
                                    default
                                },
                            );
                            grid_cell(px(rows.widths[column]), right, place + 1 == count, cx)
                                .child(if right { text.align_end() } else { text })
                                .when(cell_selected, |d| d.child(studio_ui::ds::cell_cursor(cx)))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                        this.select_cell(ix, column, window, cx);
                                        // A double click on a key opens its node, as ↵ does.
                                        if is_link && event.click_count == 2 {
                                            this.open_row_node(&OpenRowNode, window, cx);
                                        }
                                    }),
                                )
                                .into_any_element()
                        }))
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn render_plan(&self, plan: &PlanOutput, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                uniform_list(
                    "query-plan",
                    plan.items.len(),
                    cx.processor(|this, range, _window, cx| this.render_plan_rows(range, cx)),
                )
                .flex_1()
                .py(px(space::XS)),
            )
            .into_any_element()
    }

    /// Shows `output` in place of the output shown. A plan's operator lit in the text goes out
    /// with it, and the rows it replaces are dropped off the main thread, where a large
    /// answer's would hold up a frame.
    fn replace_output(&mut self, output: Output, cx: &mut Context<Self>) {
        self.unlight_plan(cx);
        let replaced = self.ws.replace_output(output);
        if matches!(replaced, Output::Rows(_)) {
            cx.background_spawn(async move { drop(replaced) }).detach();
        }
        self.redraw_results(cx);
    }

    /// Clears the text a plan's operator lit, before the output with the plan is replaced: the
    /// row the pointer was on goes, and with it the hover that would clear it.
    fn unlight_plan(&mut self, cx: &mut Context<Self>) {
        if self.plan_hovered.is_some() {
            self.light_plan_parts(None, cx);
        }
    }

    /// Lights the parts of the query that the plan operator at `ix` stands for, or none
    /// (spec 007). The declaration is found again by name, so edits since the plan was read
    /// move the light with the text.
    fn light_plan_parts(&mut self, ix: Option<usize>, cx: &mut Context<Self>) {
        let key = HighlightKey::ConsoleAnsiHighlight(PLAN_KEY);
        self.plan_hovered = ix;
        let ranges = match (ix, &self.ws.output) {
            (Some(ix), Output::Plan(plan)) => match plan.items.get(ix) {
                Some(PlanItem::Operator { node, detail, .. }) => {
                    let text = self.editor.read(cx).text(cx);
                    let outline = gq_language::outline(&text);
                    plan.name
                        .as_deref()
                        .and_then(|name| outline.declarations.iter().find(|d| d.name == name))
                        .or_else(|| outline.declaration_at(self.cursor))
                        .map(|declaration| {
                            let parts = gq_language::query_parts(&text, declaration.range.clone());
                            gq_language::operator_parts(&parts, node, detail)
                        })
                        .unwrap_or_default()
                }
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        let fill = studio_ui::ds::surface::text_highlight(cx);
        self.editor.update(cx, |editor, cx| {
            if ranges.is_empty() {
                editor.clear_background_highlights(key, cx);
                return;
            }
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let anchors: Vec<_> = ranges
                .iter()
                .map(|range| {
                    snapshot.anchor_after(MultiBufferOffset(range.start))
                        ..snapshot.anchor_before(MultiBufferOffset(range.end))
                })
                .collect();
            editor.highlight_background(key, &anchors, move |_, _| fill, cx);
        });
        // The plan row under the pointer is drawn lit.
        self.redraw_results(cx);
        cx.notify();
    }

    fn render_plan_rows(
        &mut self,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let hover_bg = studio_ui::ds::surface::hover(cx);
        let lit_bg = studio_ui::ds::surface::selected_document(cx);
        let hovered = self.plan_hovered;
        let Output::Plan(plan) = &self.ws.output else {
            return Vec::new();
        };
        range
            .filter_map(|ix| {
                let element = match plan.items.get(ix)? {
                    PlanItem::Header(title) => h_flex()
                        .h(px(PLAN_ROW_HEIGHT))
                        .px(px(space::MD))
                        .child(studio_ui::ds::text::meta(title.clone()))
                        .into_any_element(),
                    PlanItem::Operator {
                        depth,
                        node,
                        facts,
                        detail: _,
                    } => h_flex()
                        .id(("plan-row", ix))
                        .w_full()
                        .h(px(PLAN_ROW_HEIGHT))
                        .pl(px(12. + *depth as f32 * 16.))
                        .pr(px(space::MD))
                        .gap(px(space::MD))
                        .hover(|row| row.bg(hover_bg))
                        .when(hovered == Some(ix), |row| row.bg(lit_bg))
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            if *hovered {
                                this.light_plan_parts(Some(ix), cx);
                            } else if this.plan_hovered == Some(ix) {
                                this.light_plan_parts(None, cx);
                            }
                        }))
                        .child(studio_ui::ds::icon::meta(if *depth == 0 {
                            IconName::ChevronDown
                        } else {
                            IconName::ArrowRight
                        }))
                        .child(studio_ui::ds::text::body(node.clone()))
                        .child(render_facts(facts))
                        .when(!facts.is_empty(), |d| {
                            d.tip(studio_ui::ds::tooltip(facts_tooltip(facts)))
                        })
                        .into_any_element(),
                    PlanItem::Note { name, value } => h_flex()
                        .id(("plan-note", ix))
                        .h(px(PLAN_ROW_HEIGHT))
                        .pl(px(space::LG))
                        .pr(px(space::MD))
                        .gap(px(space::MD))
                        .child(studio_ui::ds::text::meta(name.clone()))
                        .child(
                            studio_ui::ds::text::meta(value.clone())
                                .color(Color::Default)
                                .single_line()
                                .truncate(),
                        )
                        .tip(studio_ui::ds::tooltip(value.clone()))
                        .into_any_element(),
                };
                Some(element)
            })
            .collect()
    }

    fn render_written(&self, result: &WriteResult, cx: &mut Context<Self>) -> AnyElement {
        use studio_ui::ds;
        match result {
            WriteResult::Done {
                effect,
                counts,
                elapsed,
            } => {
                let count = |n: i64, one: &str, many: &str| {
                    studio_ui::plural(usize::try_from(n).unwrap_or(0), one, many)
                };
                let mut facts = Vec::new();
                if let Some((nodes, edges)) = counts {
                    facts.push(
                        ds::meta(
                            IconName::Hash,
                            format!(
                                "{}, {}",
                                count(*nodes, "node", "nodes"),
                                count(*edges, "edge", "edges")
                            ),
                        )
                        .into_any_element(),
                    );
                }
                facts.push(ds::meta(IconName::Clock, format_elapsed(*elapsed)).into_any_element());
                if let WriteEffect::BranchCreated { from, .. } = effect
                    && !from.is_empty()
                {
                    facts.push(
                        ds::meta(IconName::GitBranch, format!("from {from}")).into_any_element(),
                    );
                }
                // The commit is a link to its changes, so a write can be checked against what
                // it was meant to do (spec 033): a click previews its tab, a second keeps it.
                if let Some((commit, what)) = effect.commit() {
                    let id = commit.to_owned();
                    facts.push(
                        div()
                            .id("write-commit")
                            .cursor_pointer()
                            .child(ds::meta_code(
                                IconName::GitCommit,
                                short_commit_id(commit),
                                cx,
                            ))
                            .tip(
                                studio_ui::ds::tooltip(format!("{what} {commit}"))
                                    .meta("Click to see its changes"),
                            )
                            .on_click(move |event, window, cx| {
                                open_write_commit(
                                    id.clone(),
                                    !studio_ui::ds::keeps_tab(event, cx),
                                    window,
                                    cx,
                                )
                            })
                            .into_any_element(),
                    );
                }
                self.render_message(
                    IconName::Check,
                    Color::Success,
                    effect.title(),
                    effect.detail(),
                    facts,
                    None,
                    cx,
                )
            }
            WriteResult::Refused {
                status,
                message,
                diagnostic,
            } => self.render_message(
                IconName::XCircle,
                Color::Error,
                format!("Refused ({status}): {message}"),
                Some(refused_write_hint(*status).into()),
                Vec::new(),
                diagnostic.clone(),
                cx,
            ),
            WriteResult::NotSent { reason } => self.render_message(
                IconName::XCircle,
                Color::Error,
                format!("Not sent: {reason}"),
                Some("Nothing was written.".into()),
                Vec::new(),
                None,
                cx,
            ),
            WriteResult::Unknown { reason } => self.render_message(
                IconName::Warning,
                Color::Warning,
                format!("The outcome is unknown: {reason}"),
                Some(
                    "The write may or may not have landed. Check History before trying again; \
                     Studio does not retry."
                        .into(),
                ),
                Vec::new(),
                None,
                cx,
            ),
        }
    }

    fn render_failure(&self, failure: &Failure, cx: &mut Context<Self>) -> AnyElement {
        self.render_message(
            IconName::XCircle,
            Color::Error,
            failure.title.clone(),
            failure.hint.clone(),
            Vec::new(),
            failure.diagnostic.clone(),
            cx,
        )
    }

    /// An outcome or a failure: its icon and title, then what to do, its facts and the place
    /// in the query the server pointed at.
    #[expect(clippy::too_many_arguments)]
    fn render_message(
        &self,
        icon: IconName,
        color: Color,
        title: String,
        detail: Option<String>,
        facts: Vec<AnyElement>,
        diagnostic: Option<ServerDiagnostic>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use studio_ui::ds::{self, space};
        let fix = diagnostic.as_ref().and_then(|d| d.fix.clone());
        // The server's suggested edit, said in words, and applied here while the tab holds
        // the text it was run with: a stored query's is the server's.
        let suggestion = diagnostic
            .as_ref()
            .filter(|_| self.stored.is_none())
            .and_then(|d| Some((d.suggestion.clone()?, d.review)));
        let (can_apply, applied) = (self.server_fix_holds, self.diagnostic_edits.is_empty());
        v_flex()
            .flex_1()
            .min_h_0()
            .px(px(space::EDGE))
            .py(px(space::LG))
            .child(
                h_flex()
                    .items_start()
                    .gap(px(space::INLINE))
                    .child(
                        div()
                            .pt(px(space::XXS))
                            .child(studio_ui::ds::icon::lead(icon).color(color)),
                    )
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap(px(space::XS))
                            .child(ds::text::body(title))
                            .children(detail.map(ds::text::muted))
                            .when(!facts.is_empty(), |column| {
                                column.child(ds::meta_row(facts))
                            })
                            .children(diagnostic.map(|diagnostic| {
                                // A stored query's text is the server's: no place in this tab.
                                let at = self
                                    .diagnostic_at
                                    .filter(|_| diagnostic.byte.is_some() && self.stored.is_none());
                                let tip = match (&at, &diagnostic.stage) {
                                    (Some(_), _) => "Go to where the server found it".to_owned(),
                                    (None, Some(stage)) => {
                                        format!("Found at the {stage} stage, after parsing")
                                    }
                                    (None, None) => "The server names no place in the text".into(),
                                };
                                ds::button(
                                    "server-diagnostic",
                                    format!("{} · {}", diagnostic.code, diagnostic.message),
                                )
                                .start_icon(Icon::new(IconName::ArrowRight))
                                .disabled(at.is_none())
                                .tip(studio_ui::ds::tooltip(tip))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        if let Some(at) = at {
                                            let at = this.offset_of(&at, cx);
                                            this.jump_to(at, window, cx);
                                        }
                                    },
                                ))
                            }))
                            .children(fix.map(|fix| ds::text::muted(format!("Fix: {fix}"))))
                            .children(suggestion.map(|(said, review)| {
                                h_flex()
                                    .gap(px(space::MD))
                                    .items_center()
                                    .child(ds::text::muted(format!("Suggested edit: {said}")))
                                    .child(
                                        studio_ui::ds::row_button("apply-server-fix", "Apply")
                                            .style(ButtonStyle::Tinted(ui::TintColor::Accent))
                                            .disabled(!can_apply)
                                            .tip(studio_ui::ds::tooltip(match (can_apply, review) {
                                                (false, _) if applied => {
                                                    "Applied; run the query again"
                                                }
                                                (false, _) => {
                                                    "The query changed where this edit goes; run \
                                                     it again for the server's suggestion now"
                                                }
                                                (true, true) => {
                                                    "Apply the server's suggested edit; it asks \
                                                     for a look before you run again"
                                                }
                                                (true, false) => {
                                                    "Apply the server's suggested edit to the query"
                                                }
                                            }))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.apply_server_fix(window, cx)
                                            })),
                                    )
                            })),
                    ),
            )
            .into_any_element()
    }
}

impl Render for QueryEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A narrow tab shows the toolbar's buttons as their icons, each with its tooltip.
        self.compact.set(studio_ui::ds::compact_toolbar(
            self.toolbar_width.get(),
            COMPACT_BELOW,
        ));
        // Recolours the language when the theme has changed since it last coloured it.
        if self.parsed {
            crate::syntax::language(crate::syntax::Syntax::Gq, cx);
        }
        let toolbar = self.render_toolbar(cx).into_any_element();
        // At most one: a file that changed on disk is one that can be read.
        let disk_change = self
            .render_disk_change(cx)
            .or_else(|| self.render_file_gone(cx));
        // Cached, as the results are: a key in the query draws the tab again, and the list
        // only when its problems change. A cached view is laid out at its style's size.
        let data_first = self.data_first();
        let problems = self
            .problems_height()
            .filter(|_| !data_first)
            .map(|height| {
                AnyView::from(self.problems.clone())
                    .cached(StyleRefinement::default().flex_none().h(px(height)))
            });
        let params = self.render_params(cx);
        let confirm = self.render_confirm(cx);
        let results = AnyView::from(self.results.clone())
            .cached(StyleRefinement::default().flex_1().min_h_0());
        let source = match &self.stored {
            Some(stored) => self.render_stored_about(stored, cx),
            // A saved view shows its answer first; its source is one Edit source away.
            None if data_first => None,
            None => Some(
                div()
                    .h(relative(0.42))
                    .min_h(px(studio_ui::ds::size::EDITOR_MIN_HEIGHT))
                    .flex_none()
                    .pt(px(space::XS))
                    .border_b_1()
                    .border_color(studio_ui::ds::surface::rule(cx))
                    .map(|area| match (&self.loading, &self.path) {
                        // Its file's text is not in yet: the tab says so, and shows no empty
                        // editor that reads as an empty file.
                        (Some(_), Some(path)) => area.child(studio_ui::ds::loading_state(format!(
                            "Reading {}…",
                            file_name(path)
                        ))),
                        _ => area.child(self.editor.clone()),
                    })
                    .into_any_element(),
            ),
        };
        v_flex()
            .key_context("QueryEditor")
            .on_action(cx.listener(Self::run))
            .on_action(cx.listener(Self::link_nodes))
            .on_action(cx.listener(Self::toggle_review_view))
            .on_action(cx.listener(Self::reset_arrangement))
            .on_action(cx.listener(Self::toggle_source))
            .on_action(cx.listener(Self::explain))
            .on_action(cx.listener(Self::save))
            .on_action(cx.listener(Self::save_as))
            .on_action(cx.listener(Self::next_page))
            .on_action(cx.listener(Self::toggle_results_focus))
            .on_action(cx.listener(Self::next_problem))
            .on_action(cx.listener(Self::previous_problem))
            .on_action(cx.listener(Self::apply_fix_action))
            .on_action(cx.listener(Self::refresh))
            .on_action(cx.listener(|this, _: &RevertView, window, cx| this.revert_view(window, cx)))
            .size_full()
            .child(toolbar)
            .children(disk_change)
            .children(source)
            .children(problems)
            .children(params)
            .children(confirm)
            .child(results)
    }
}

/// A diff's two sides, as the commits its page compared (`01JA → 01JB`), with the merge base in
/// the tooltip for a branch's diff since it.
fn diff_sides(page: &ReadPageOutput) -> Option<AnyElement> {
    let (from, to) = (page.from_commit_id.as_ref()?, page.to_commit_id.as_ref()?);
    let mut tip = format!("Compared commit {from} with commit {to}");
    if let Some(base) = &page.base_commit_id {
        tip.push_str(&format!(", since their merge base {base}"));
    }
    Some(
        div()
            .id("diff-sides")
            .child(studio_ui::ds::meta(
                IconName::GitCommit,
                format!("{} → {}", short_commit_id(from), short_commit_id(to)),
            ))
            .tip(studio_ui::ds::tooltip(tip))
            .into_any_element(),
    )
}

/// The dedupe key of a tab editing `path`, so a file opens once.
pub fn file_key(path: &std::path::Path) -> String {
    format!("query-file:{}", path.display())
}

/// A file's name as the tab and its bars say it: `people.gq`.
fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// A parameter's input: one line, its text at the size of the labels beside it.
/// Whether a link is for a result column or a parameter.
#[derive(Clone, Copy)]
enum LinkKind {
    Column,
    Param,
}

/// One column or parameter of a stored query that a menu's pick links to a node type.
#[derive(Clone)]
struct Link {
    editor: WeakEntity<QueryEditor>,
    graph: String,
    query: String,
    name: String,
    kind: LinkKind,
}

impl Link {
    /// Keeps the pick in the settings, per graph, and draws the tab again. `None` takes the
    /// link back.
    fn set(&self, type_name: Option<String>, cx: &mut App) {
        studio_settings::update(cx, |settings| match self.kind {
            LinkKind::Column => {
                settings.set_row_node(&self.graph, &self.query, &self.name, type_name)
            }
            LinkKind::Param => {
                settings.set_node_param(&self.graph, &self.query, &self.name, type_name)
            }
        });
        self.editor
            .update(cx, |editor, cx| {
                editor.redraw_results(cx);
                cx.notify();
            })
            .ok();
    }
}

impl Link {
    /// Keeps the column chosen to name the nodes a linked key column holds, or none.
    fn set_label(&self, display: Option<String>, cx: &mut App) {
        studio_settings::update(cx, |settings| {
            settings.set_row_label(&self.graph, &self.query, &self.name, display)
        });
        self.editor
            .update(cx, |editor, cx| {
                editor.redraw_results(cx);
                cx.notify();
            })
            .ok();
    }
}

/// A submenu's entries: each node type that can hold the key, the linked one checked, and a way
/// to take the link back.
fn type_choices(
    mut menu: ContextMenu,
    candidates: &[String],
    linked: Option<String>,
    link: Link,
    names: Option<(Vec<String>, Option<String>)>,
) -> ContextMenu {
    for type_name in candidates {
        let (pick, link) = (type_name.clone(), link.clone());
        menu = menu.toggleable_entry(
            type_name.clone(),
            linked.as_deref() == Some(type_name.as_str()),
            IconPosition::Start,
            None,
            move |_, cx| link.set(Some(pick.clone()), cx),
        );
    }
    // Which column names the nodes in a tree and on a canvas: any other text column of the
    // result, or the key alone. Optional, and the person's: no column is chosen by its name.
    if let Some((columns, shown)) = names.filter(|(columns, _)| !columns.is_empty()) {
        menu = menu.separator().header("Show nodes as");
        menu = menu.toggleable_entry("Key only", shown.is_none(), IconPosition::Start, None, {
            let link = link.clone();
            move |_, cx| link.set_label(None, cx)
        });
        for column in columns {
            let (pick, link) = (column.clone(), link.clone());
            menu = menu.toggleable_entry(
                column.clone(),
                shown.as_deref() == Some(column.as_str()),
                IconPosition::Start,
                None,
                move |_, cx| link.set_label(Some(pick.clone()), cx),
            );
        }
    }
    if linked.is_some() {
        menu = menu
            .separator()
            .entry("Not linked", None, move |_, cx| link.set(None, cx));
    }
    menu
}

fn param_input(
    placeholder: &str,
    text: Option<String>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Editor> {
    cx.new(|cx| {
        let mut editor = Editor::single_line(window, cx);
        editor.set_placeholder_text(placeholder, window, cx);
        editor.set_text_style_refinement(studio_ui::ds::field_text(cx));
        if let Some(text) = text {
            editor.set_text(text, window, cx);
        }
        editor
    })
}

/// The dedupe key of a saved view's tab (spec 024): one per view at the head, and one per view
/// and commit, as a type view's tab is keyed.
pub fn view_key(id: &str, at_commit: Option<&str>) -> String {
    match at_commit {
        Some(commit) => format!("view:{id}@{commit}"),
        None => format!("view:{id}"),
    }
}

/// The dedupe key of the tab running the stored query `name`, so it opens once, and once for
/// each commit it is held at.
pub fn stored_key(name: &str, at_commit: Option<&str>) -> String {
    match at_commit {
        Some(commit) => format!("stored-query:{name}@{commit}"),
        None => format!("stored-query:{name}"),
    }
}

/// The type a stored-query parameter is read as, in the spelling `gq_language::param_value`
/// takes. A 64-bit integer is sent as the text typed (`BigInt` is no spelling it converts), so
/// a value past 2^53, or above the signed maximum, reaches the server exactly; the server reads
/// either form. A kind Studio does not know is sent as text too.
fn param_type(param: &ParamDescriptor) -> String {
    fn scalar(kind: ParamKind) -> &'static str {
        match kind {
            ParamKind::String => "String",
            ParamKind::Bool => "Bool",
            ParamKind::Int => "I64",
            ParamKind::BigInt => "BigInt",
            ParamKind::Float => "F64",
            ParamKind::Date => "Date",
            ParamKind::DateTime => "DateTime",
            ParamKind::Blob => "Blob",
            ParamKind::Vector | ParamKind::List | ParamKind::Other => "Text",
        }
    }
    match param.kind {
        ParamKind::Vector => format!("Vector({})", param.vector_dim.unwrap_or_default()),
        ParamKind::List => format!("[{}]", scalar(param.item_kind.unwrap_or(ParamKind::Other))),
        kind => scalar(kind).to_owned(),
    }
}

/// A bar across the top of the tab that holds it up (a write to confirm, its file changed or
/// gone): the warning icon and what it says; the caller adds its actions at the end.
fn warning_bar(said: impl Into<SharedString>, cx: &App) -> Div {
    use studio_ui::ds::{self, size, space};
    h_flex()
        .flex_none()
        .min_h(px(size::STRIP))
        .px(px(space::EDGE))
        .gap(px(space::INLINE))
        .items_center()
        .bg(ds::surface::warning(cx))
        .border_b_1()
        .border_color(ds::surface::warning_border(cx))
        .child(ds::icon::lead(IconName::Warning).color(Color::Warning))
        .child(div().flex_1().min_w_0().child(ds::text::body(said)))
}

/// Writes `contents` to `dir/name.gq`, or to `dir/name-2.gq` and so on when that is taken,
/// and returns where. Never over a file: one made at the name between the look and the write, by
/// the person or another program, is kept, and the next name is tried. The name is cut to 200
/// bytes on a character's edge: a file system refuses one over 255, and the write's temporary
/// file beside it takes a few more.
fn write_unused(
    dir: &std::path::Path,
    name: &str,
    contents: &[u8],
) -> std::io::Result<std::path::PathBuf> {
    let mut safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    safe.truncate(safe.floor_char_boundary(200));
    for n in 1.. {
        let candidate = match n {
            1 => dir.join(format!("{safe}.gq")),
            n => dir.join(format!("{safe}-{n}.gq")),
        };
        // A name taken (a link to nothing included) is passed over without writing.
        if candidate.symlink_metadata().is_err()
            && studio_settings::write_new(&candidate, contents, studio_settings::Access::Keep)?
        {
            return Ok(candidate);
        }
    }
    unreachable!("a free name is found before the numbers run out")
}

/// A declaration's last outcome, shown on its run line.
#[derive(Debug, Clone)]
struct RunNote {
    text: String,
    failed: bool,
}

/// The line above a declaration: Run, which calls `run`, and how its last run went.
fn run_line(
    note: Option<RunNote>,
    index: usize,
    block: &mut BlockContext,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    h_flex()
        .id(("run-line", index))
        .w_full()
        .pl(block.margins.gutter.full_width())
        .gap(px(space::MD))
        .items_center()
        .child(
            studio_ui::ds::row_button(("run-line-run", index), "Run")
                .style(ButtonStyle::Transparent)
                .color(Color::Muted)
                .start_icon(Icon::new(IconName::PlayFilled))
                .on_click(move |_, window, cx| run(window, cx)),
        )
        .children(note.map(|note| {
            studio_ui::ds::text::meta(note.text).color(if note.failed {
                Color::Error
            } else {
                Color::Muted
            })
        }))
        .into_any_element()
}

/// An operator's facts on one line: each name muted, then its value, the line clipped at the
/// row's end.
fn render_facts(facts: &[(String, String)]) -> impl IntoElement {
    const SHOWN: usize = 48;
    h_flex()
        .min_w_0()
        .flex_1()
        .gap(px(space::LG))
        .overflow_hidden()
        .children(facts.iter().map(|(name, value)| {
            let value = if value.chars().count() > SHOWN {
                format!("{}…", value.chars().take(SHOWN - 1).collect::<String>())
            } else {
                value.clone()
            };
            h_flex()
                .flex_none()
                .gap(px(space::XS))
                .when(!name.is_empty(), |fact| {
                    fact.child(studio_ui::ds::text::meta(name.clone()))
                })
                .child(
                    studio_ui::ds::text::meta(value)
                        .color(Color::Default)
                        .single_line(),
                )
        }))
}

/// An operator's facts in full, one a line.
fn facts_tooltip(facts: &[(String, String)]) -> String {
    facts
        .iter()
        .map(|(name, value)| {
            let value: String = value.chars().take(240).collect();
            if name.is_empty() {
                value
            } else {
                format!("{name}  {value}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A statement's words on one line, at most [`LABEL_CHARS`] characters.
fn one_line_label(statement: &str) -> String {
    const LABEL_CHARS: usize = 200;
    let words = statement.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.chars().count() <= LABEL_CHARS {
        return words;
    }
    let kept: String = words.chars().take(LABEL_CHARS - 1).collect();
    format!("{}…", kept.trim_end())
}

/// What the confirm bar says a write does, and its button: by where its result goes. A write
/// `as commit` is held as a commit made on `branch`'s head and moves nothing until it is
/// published; one `as unattached branch` never publishes; any other changes what it names.
fn confirm_words(prepared: &Prepared, branch: &str) -> (String, String) {
    let label = &prepared.label;
    match (prepared.publication, prepared.statement) {
        (Publication::Held, true) => (
            format!(
                "`{label}` holds the merge as a commit to publish or drop later; no branch changes."
            ),
            "Hold as commit".into(),
        ),
        (Publication::Held, false) => (
            format!(
                "{label} is held as a commit to publish or drop later; {branch} does not change."
            ),
            format!("Hold for {branch}"),
        ),
        (Publication::Unattached, _) => (
            format!(
                "{label} writes an unattached snapshot, which never publishes; {branch} does not change."
            ),
            "Write snapshot".into(),
        ),
        (Publication::Branch, true) => (
            format!("`{label}` changes branches."),
            "Run statement".into(),
        ),
        (Publication::Branch, false) => (
            format!("{label} changes data on {branch}."),
            format!("Run on {branch}"),
        ),
    }
}

/// Opens the commit a write's result names, so the write is checked against what it was meant
/// to do (spec 033): a preview takes the pane's preview slot, not the query's place, since the
/// source tab is never replaced (spec 020), as History keeps itself.
fn open_write_commit(commit_id: String, preview: bool, window: &mut Window, cx: &mut App) {
    if preview && let Some(workspace) = studio_workspace::workspace_for(window) {
        workspace.update(cx, |workspace, cx| workspace.keep_active_tab(cx));
    }
    window.dispatch_action(
        Box::new(studio_actions::graph::OpenCommit { commit_id, preview }),
        cx,
    );
}

/// What to do after a refused write, by what refused it: the query is not at fault when the
/// token may not write, or the server or graph is busy. Nothing was written either way.
fn refused_write_hint(status: u16) -> &'static str {
    match status {
        403 => {
            "Nothing was written. Your token may not make this change here; your query is unchanged."
        }
        429 | 503 => {
            "Nothing was written. The server is busy or the graph is not serving; run it again in a moment."
        }
        _ => "Nothing was written. Your query is unchanged; fix it and run again.",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A refused write says what to do by what refused it: a denial or a busy server is not
    /// the query's fault, anything else asks for the query to be fixed.
    #[test]
    fn a_refused_write_says_what_to_do_next() {
        assert!(refused_write_hint(403).contains("Your token may not"));
        assert!(refused_write_hint(429).contains("in a moment"));
        assert!(refused_write_hint(503).contains("in a moment"));
        assert!(refused_write_hint(400).contains("fix it and run again"));
        for status in [400, 403, 429, 503] {
            assert!(refused_write_hint(status).starts_with("Nothing was written."));
        }
    }

    /// A write's commit, opened from the query's tab as a preview, keeps that tab: a query
    /// previewed in the pane is not replaced by the commit (review of #130).
    #[gpui::test]
    async fn a_writes_commit_keeps_the_querys_tab(cx: &mut gpui::TestAppContext) {
        struct Tab(gpui::FocusHandle);
        impl gpui::Render for Tab {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                gpui::Empty
            }
        }
        impl gpui::Focusable for Tab {
            fn focus_handle(&self, _: &App) -> gpui::FocusHandle {
                self.0.clone()
            }
        }
        impl gpui::EventEmitter<studio_workspace::ItemEvent> for Tab {}
        impl studio_workspace::Item for Tab {
            fn tab_title(&self, _: &App) -> SharedString {
                "query".into()
            }
        }
        cx.update(studio_theme::init_test);
        let (workspace, cx) = cx.add_window_view(studio_workspace::Workspace::new);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace
                .open_item_with::<Tab>("query", true, window, cx, |_, cx| Tab(cx.focus_handle()));
            assert!(workspace.active_tab_is_preview(), "the query is a preview");
        });
        cx.update(|window, cx| open_write_commit("c9".into(), true, window, cx));
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, _| {
            assert!(
                !workspace.active_tab_is_preview(),
                "the query's tab is kept"
            );
        });
    }

    /// A row keeps the start of a long text that a cell shows, not the whole, which the table
    /// holds already; other values as they read.
    #[test]
    fn a_rows_cells_keep_what_a_cell_shows() {
        let long = "word ".repeat(2_000);
        let cells = cells_of(&[json!(long), json!(12), json!("Ada")]);
        assert_eq!(&*cells[0], &long[..512]);
        assert_eq!(&*cells[1], "12");
        assert_eq!(&*cells[2], "Ada");
    }

    /// A new query is written beside the files of its name, never over one: `name.gq` taken,
    /// it goes to `name-2.gq`, and what was there is kept.
    #[test]
    fn a_new_query_is_written_beside_files_of_its_name() {
        let dir = std::env::temp_dir().join(format!("query-editor-unused-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            write_unused(&dir, "top people", b"first").unwrap(),
            dir.join("top_people.gq")
        );
        assert_eq!(
            write_unused(&dir, "top people", b"second").unwrap(),
            dir.join("top_people-2.gq")
        );
        // A query of any name is saved: its file's name is cut to what a file system takes.
        let long = write_unused(&dir, &"週次".repeat(150), b"long").unwrap();
        assert!(long.file_name().unwrap().len() <= 255);
        assert_eq!(std::fs::read(&long).unwrap(), b"long");
        assert_eq!(std::fs::read(dir.join("top_people.gq")).unwrap(), b"first");
        assert_eq!(
            std::fs::read(dir.join("top_people-2.gq")).unwrap(),
            b"second"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The confirm bar names the whole statement, its target included when it is on a line of
    /// its own.
    #[test]
    fn a_statement_is_named_whole_on_one_line() {
        assert_eq!(
            one_line_label("branch merge feature\n    into release\n"),
            "branch merge feature into release"
        );
        let long = one_line_label(&"word ".repeat(100));
        assert!(long.chars().count() <= 200 && long.ends_with('…'), "{long}");
    }

    fn param(kind: ParamKind) -> ParamDescriptor {
        ParamDescriptor {
            name: "p".into(),
            kind,
            item_kind: None,
            vector_dim: None,
            nullable: false,
        }
    }

    fn sent(param: &ParamDescriptor, text: &str) -> Result<Option<Value>, String> {
        gq_language::param_value(&param.name, &param_type(param), param.nullable, text)
    }

    /// Each catalog kind reads the text typed as the server takes it: a 64-bit integer as the
    /// text itself, so a value past the signed maximum stays exact, and an unknown kind as text.
    #[test]
    fn stored_parameters_are_read_by_their_catalog_kind() {
        assert_eq!(sent(&param(ParamKind::Int), " 42 "), Ok(Some(json!(42))));
        assert!(sent(&param(ParamKind::Int), "forty").is_err());
        assert_eq!(
            sent(&param(ParamKind::BigInt), "18446744073709551615"),
            Ok(Some(json!("18446744073709551615")))
        );
        assert_eq!(sent(&param(ParamKind::Float), "1.5"), Ok(Some(json!(1.5))));
        assert_eq!(sent(&param(ParamKind::Bool), "yes"), Ok(Some(json!(true))));
        assert_eq!(
            sent(&param(ParamKind::Date), "2026-10-14"),
            Ok(Some(json!("2026-10-14")))
        );
        assert_eq!(
            sent(&param(ParamKind::Other), "P1D"),
            Ok(Some(json!("P1D")))
        );

        let list = ParamDescriptor {
            item_kind: Some(ParamKind::Int),
            ..param(ParamKind::List)
        };
        assert_eq!(param_type(&list), "[I64]");
        assert_eq!(sent(&list, "1, 2"), Ok(Some(json!([1, 2]))));
        assert_eq!(sent(&list, "[3]"), Ok(Some(json!([3]))));

        let vector = ParamDescriptor {
            vector_dim: Some(2),
            ..param(ParamKind::Vector)
        };
        assert_eq!(param_type(&vector), "Vector(2)");
        assert_eq!(sent(&vector, "0.5, 1"), Ok(Some(json!([0.5, 1.0]))));

        // Empty is no value: refused when the parameter is required, left out when it may be.
        assert!(sent(&param(ParamKind::String), "").is_err());
        let optional = ParamDescriptor {
            nullable: true,
            ..param(ParamKind::Int)
        };
        assert_eq!(sent(&optional, "  "), Ok(None));
    }

    /// What an input shows for a value from a remembered tab, and reads back.
    #[test]
    fn values_show_as_text_the_inputs_read_back() {
        let shown = gq_language::input::edit_text;
        assert_eq!(shown(&json!("Ada")), "Ada");
        assert_eq!(shown(&json!(5)), "5");
        assert_eq!(shown(&json!(["a", "b"])), "a, b");
        assert_eq!(shown(&Value::Null), "");
        let list = ParamDescriptor {
            item_kind: Some(ParamKind::String),
            ..param(ParamKind::List)
        };
        for value in [json!(["a", "b"]), json!(["Smith, John", "x"]), json!([])] {
            assert_eq!(sent(&list, &shown(&value)), Ok(Some(value.clone())));
        }
    }

    /// The confirm bar says where a write's result goes: a declaration `as commit` is held and
    /// one `as unattached branch` is a snapshot, neither moving the branch; a merge `as commit`
    /// is held too; any other changes what it names.
    #[test]
    fn the_confirm_bar_says_where_a_write_goes() {
        let words = |label: &str, statement: bool, publication: Publication| {
            let prepared = Prepared {
                label: label.into(),
                write: true,
                statement,
                publication,
                ..Default::default()
            };
            confirm_words(&prepared, "main")
        };
        let said = |text: &str, button: &str| (text.to_owned(), button.to_owned());
        assert_eq!(
            words("add", false, Publication::Held),
            said(
                "add is held as a commit to publish or drop later; main does not change.",
                "Hold for main"
            )
        );
        assert_eq!(
            words("snap", false, Publication::Unattached),
            said(
                "snap writes an unattached snapshot, which never publishes; main does not change.",
                "Write snapshot"
            )
        );
        assert_eq!(
            words(
                "branch merge f into main as commit",
                true,
                Publication::Held
            ),
            said(
                "`branch merge f into main as commit` holds the merge as a commit to publish or \
                 drop later; no branch changes.",
                "Hold as commit"
            )
        );
        assert_eq!(
            words("add", false, Publication::Branch),
            said("add changes data on main.", "Run on main")
        );
        assert_eq!(
            words("branch delete f", true, Publication::Branch),
            said("`branch delete f` changes branches.", "Run statement")
        );
    }

    /// Headless tests of the tab in a window.
    mod views {
        use gpui::TestAppContext;
        use graph_store::{Connection, ServerEntry, ServerSource};
        use http_client::{AsyncBody, FakeHttpClient, Response};

        use super::*;

        fn session(cx: &mut TestAppContext) -> Entity<GraphSession> {
            served(cx, Vec::new()).0
        }

        const PEOPLE: &str = "node Person {\n  slug: String @key\n  name: String\n}\n";

        /// A session on a fake server: each route is a path's end and the body it answers
        /// with (`/schema` with a `schema_source`, `/commits`, `/query`, `/mutate`); every
        /// other request is answered with the branch list. What was asked for is kept as
        /// `METHOD path`.
        fn served(
            cx: &mut TestAppContext,
            routes: Vec<(&'static str, String)>,
        ) -> (Entity<GraphSession>, Arc<std::sync::Mutex<Vec<String>>>) {
            let asked: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
            let seen = asked.clone();
            let http = FakeHttpClient::create(move |request| {
                let path = request.uri().path().to_owned();
                seen.lock()
                    .unwrap()
                    .push(format!("{} {path}", request.method()));
                let body = routes
                    .iter()
                    .find(|(end, _)| path.ends_with(end))
                    .map(|(_, body)| body.clone())
                    .unwrap_or_else(|| r#"{"branches":["main"]}"#.to_owned());
                async move {
                    Ok(Response::builder()
                        .status(200)
                        .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                        .body(AsyncBody::from(body))
                        .unwrap())
                }
            });
            let server = ServerEntry {
                name: "dev".into(),
                url: "http://127.0.0.1:8787".into(),
                source: ServerSource::Environment,
                cluster: None,
                known_graphs: Vec::new(),
            };
            let connection = cx.new(|_| Connection::new(server, Some("t".into()), http).unwrap());
            let session =
                cx.new(|cx| GraphSession::new(connection, "knowledge".into(), "main".into(), cx));
            (session, asked)
        }

        /// The `/schema` route serving `source`.
        fn schema_route(source: &str) -> (&'static str, String) {
            ("/schema", json!({ "schema_source": source }).to_string())
        }

        fn init(cx: &mut TestAppContext) {
            cx.update(|cx| {
                studio_theme::init_test(cx);
                editor::init(cx);
            });
        }

        /// A read of `columns` run as the query `people`.
        fn people() -> Prepared {
            Prepared {
                name: Some("people".into()),
                label: "people".into(),
                ..Default::default()
            }
        }

        /// A result with `columns`, one row whose values are the column names.
        fn finish(editor: &mut QueryEditor, columns: &[&str]) {
            let row: Map<String, Value> = columns
                .iter()
                .map(|c| ((*c).to_owned(), json!(c)))
                .collect();
            let output: ReadOutput = serde_json::from_value(json!({
                "query_name": "people",
                "target": {"branch": "main"},
                "row_count": 1,
                "columns": columns,
                "rows": [row],
            }))
            .unwrap();
            let at = ReadAt::Branch("main".into());
            editor.finish_read(people(), at, Ok(output), Duration::ZERO, None);
        }

        fn widths(editor: &QueryEditor) -> Vec<f32> {
            match &editor.ws.output {
                Output::Rows(rows) => rows.widths.clone(),
                _ => panic!("no rows"),
            }
        }

        /// A ranked read keeps how the server ranked it, which its results show; an answer
        /// without a ranking (a read in another order, or a 0.14 server's) shows none.
        #[gpui::test]
        async fn a_ranked_read_keeps_its_ranking(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            editor.update(cx, |editor, _| {
                let read = |ranking: Value| -> ReadOutput {
                    let mut output = json!({
                        "query_name": "near",
                        "target": {"branch": "main"},
                        "row_count": 1,
                        "columns": ["slug", "d"],
                        "rows": [{"slug": "a", "d": 0.5}],
                    });
                    if !ranking.is_null() {
                        output["ranking"] = ranking;
                    }
                    serde_json::from_value(output).unwrap()
                };
                let at = || ReadAt::Branch("main".into());
                let ranked = read(json!({ "by": "nearest", "order": "ascending",
                    "exhaustive": false, "score_columns": ["d"] }));
                editor.finish_read(people(), at(), Ok(ranked), Duration::ZERO, None);
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!("rows")
                };
                let ranking = rows.ranking.as_ref().expect("kept");
                assert!(!ranking.exhaustive);
                assert_eq!(ranking.score_columns, ["d"]);
                editor.finish_read(people(), at(), Ok(read(Value::Null)), Duration::ZERO, None);
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!("rows")
                };
                assert!(rows.ranking.is_none(), "none from an answer without one");
            });
        }

        /// Only a run that explained shows its answer as a plan: a read that returns columns
        /// named as `explain`'s are shows them as rows. Before, the column names alone decided,
        /// so such a read's rows were drawn as a plan's operators.
        #[gpui::test]
        async fn only_an_explain_is_shown_as_a_plan(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            editor.update(cx, |editor, _| {
                let output = || -> ReadOutput {
                    serde_json::from_value(json!({
                        "query_name": "people",
                        "target": {"branch": "main"},
                        "row_count": 1,
                        "columns": ["tree", "depth", "node", "detail"],
                        "rows": [{"tree": "logical", "depth": 0, "node": "Scan", "detail": ""}],
                    }))
                    .unwrap()
                };
                let at = || ReadAt::Branch("main".into());
                editor.finish_read(people(), at(), Ok(output()), Duration::ZERO, None);
                assert!(matches!(editor.ws.output, Output::Rows(_)), "a read's rows");
                let explained = Prepared {
                    explain: true,
                    ..people()
                };
                editor.finish_read(explained, at(), Ok(output()), Duration::ZERO, None);
                assert!(
                    matches!(editor.ws.output, Output::Plan(_)),
                    "an explain's plan"
                );
            });
        }

        /// A result column dragged to a width keeps it in the next result that has a column of
        /// that name, wherever it is, and in the saved tab; two clicks fit it again.
        #[gpui::test]
        async fn a_dragged_result_column_keeps_its_width_by_name(cx: &mut TestAppContext) {
            cx.update(|cx| {
                studio_theme::init_test(cx);
                editor::init(cx);
            });
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            editor.update(cx, |editor, cx| {
                finish(editor, &["name", "age"]);
                let fitted = widths(editor);
                editor.resize_column(0, Some(studio_ui::clamp_width(250.4)), cx);
                assert_eq!(widths(editor), vec![250., fitted[1]]);

                finish(editor, &["age", "name"]);
                assert_eq!(widths(editor), vec![fitted[1], 250.]);
                let saved = editor.serialize(cx).unwrap();
                assert_eq!(saved.data["widths"], json!({"name": 250.0}));

                editor.resize_column(1, None, cx);
                assert_eq!(widths(editor), vec![fitted[1], fitted[0]]);
                assert!(editor.column_widths.is_empty());

                // With nothing selected, ↓ lands on the first row, not the second.
                let output: ReadOutput = serde_json::from_value(json!({
                    "query_name": "people",
                    "target": {"branch": "main"},
                    "row_count": 2,
                    "columns": ["name"],
                    "rows": [{"name": "Ada"}, {"name": "Grace"}],
                }))
                .unwrap();
                let at = ReadAt::Branch("main".into());
                editor.finish_read(people(), at, Ok(output), Duration::ZERO, None);
                editor.ws.selected = None;
                editor.move_selection(1, 0, cx);
                assert_eq!(editor.ws.selected, Some((0, 0)));
            });
        }

        /// The confirm bar asks about one write: an edit or a pin since ⌘↵ dismisses it, and a
        /// confirmation of text that no longer matches sends nothing.
        #[gpui::test]
        async fn a_confirmed_write_is_the_one_the_bar_asked_about(cx: &mut TestAppContext) {
            cx.update(|cx| {
                studio_theme::init_test(cx);
                editor::init(cx);
            });
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let pending = |text: &str| PendingWrite {
                prepared: Prepared {
                    text: text.into(),
                    name: Some("w".into()),
                    label: "w".into(),
                    write: true,
                    ..Default::default()
                },
                branch: "main".into(),
                destroys: None,
            };
            let (a, b) = (
                "query w() { insert Person { slug: \"a\" } }",
                "query w() { insert Person { slug: \"b\" } }",
            );
            editor.update_in(cx, |editor, window, cx| {
                editor.pending_write = Some(pending(a));
                editor.edited(window, cx);
                assert!(editor.pending_write.is_none(), "an edit asks again");

                // The text changed without the bar learning of it: confirming sends nothing.
                editor.set_text(b, window, cx);
                editor.pending_write = Some(pending(a));
                editor.confirm_write(&menu::Confirm, window, cx);
                assert!(!editor.writing, "nothing was sent");
                assert!(matches!(editor.ws.output, Output::Failed(_)));

                editor.pending_write = Some(pending(b));
                editor.pin_to("c1".into(), cx);
                assert!(editor.pending_write.is_none(), "a pinned tab only reads");
            });
        }

        /// The tab's unsaved dot follows the text against the file as last read or written.
        #[gpui::test]
        async fn a_file_tab_is_unsaved_while_its_text_differs(cx: &mut TestAppContext) {
            cx.update(|cx| {
                studio_theme::init_test(cx);
                editor::init(cx);
            });
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            // Each edit is heard once the update that made it ends, before the tab draws.
            let type_text = |text: &str, cx: &mut gpui::VisualTestContext| {
                editor.update_in(cx, |editor, window, cx| editor.set_text(text, window, cx));
                editor.read_with(cx, |editor, cx| editor.is_dirty(cx))
            };
            assert!(!type_text("query a() {}", cx), "no file yet");
            editor.update(cx, |editor, cx| {
                editor.set_file("a.gq".into(), Some("query a() {}".into()), cx);
                assert!(!editor.is_dirty(cx));
            });
            assert!(type_text("query b() {}", cx));
            assert!(!type_text("query a() {}", cx), "back to the saved text");
        }

        /// A problem and a run line keep their place in the text edited before the next check.
        #[gpui::test]
        async fn problems_and_run_lines_follow_edits_before_the_next_check(
            cx: &mut TestAppContext,
        ) {
            cx.update(|cx| {
                studio_theme::init_test(cx);
                editor::init(cx);
            });
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let schema = SchemaModel::parse("node Person {\n  slug: String @key\n}\n").unwrap();
            editor.update_in(cx, |editor, window, cx| {
                let text = "query a() { match { $p: Nope } return { $p.slug } }";
                editor.set_text(text, window, cx);
                let analysis = Arc::new(Analysis::new(&schema, text.to_owned()));
                let problem = analysis.problems[0].1.clone().expect("a position").start;
                editor.apply_analysis(analysis, window, cx);
                let note = "// note\n";
                editor.editor.update(cx, |editor, cx| {
                    editor.edit([(MultiBufferOffset(0)..MultiBufferOffset(0), note)], cx)
                });
                let at = editor.problem_place(0, cx).expect("anchored").start;
                assert_eq!(at, problem + note.len());
                assert_eq!(editor.offset_of(&editor.run_line_starts[0], cx), note.len());
            });
        }

        /// Text pasted over every declaration, the names kept, gets its run lines placed again
        /// at the new declarations: the old lines' anchors all collapsed into the paste.
        #[gpui::test]
        async fn run_lines_are_placed_again_when_pasted_over(cx: &mut TestAppContext) {
            cx.update(|cx| {
                studio_theme::init_test(cx);
                editor::init(cx);
            });
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let schema = SchemaModel::parse("node Person {\n  slug: String @key\n}\n").unwrap();
            editor.update_in(cx, |editor, window, cx| {
                let first = "query a() { match { $p: Person } return { $p.slug } }\n\
                             query b() { match { $p: Person } return { $p.slug } }";
                editor.set_text(first, window, cx);
                editor.apply_analysis(
                    Arc::new(Analysis::new(&schema, first.to_owned())),
                    window,
                    cx,
                );
                let revised = "// people\nquery a() { match { $p: Person } return { $p } }\n\n\
                               query b() { match { $p: Person } return { $p.slug } }";
                let end = editor.editor.read(cx).buffer().read(cx).len(cx);
                editor.editor.update(cx, |editor, cx| {
                    editor.edit([(MultiBufferOffset(0)..end, revised)], cx)
                });
                let analysis = Arc::new(Analysis::new(&schema, revised.to_owned()));
                let wanted: Vec<usize> = analysis
                    .outline
                    .declarations
                    .iter()
                    .map(|d| d.range.start)
                    .collect();
                editor.apply_analysis(analysis, window, cx);
                let placed: Vec<usize> = editor
                    .run_line_starts
                    .iter()
                    .map(|at| editor.offset_of(at, cx))
                    .collect();
                assert_eq!(placed, wanted);
            });
        }

        /// A check of text edited since is dropped whole: its underlines, parameters and run
        /// lines would be the old text's.
        #[gpui::test]
        async fn a_check_of_older_text_is_not_kept(cx: &mut TestAppContext) {
            cx.update(|cx| {
                studio_theme::init_test(cx);
                editor::init(cx);
            });
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let schema = SchemaModel::parse("node Person {\n  slug: String @key\n}\n").unwrap();
            editor.update_in(cx, |editor, window, cx| {
                let old = "query a($x: String) { match { $p: Person } return { $p.slug } }";
                editor.set_text(old, window, cx);
                let analysis = Arc::new(Analysis::new(&schema, old.to_owned()));
                editor.set_text(
                    "query b() { match { $p: Person } return { $p.slug } }",
                    window,
                    cx,
                );
                editor.apply_analysis(analysis, window, cx);
                assert!(
                    editor.analysis.as_ref().is_none_or(|kept| kept.text != old),
                    "the older text's check was kept"
                );
            });
        }

        /// A branch read runs at once and names its own branches; the plan of a load is a read
        /// of the tab's branch head, refused on a tab pinned to a commit.
        #[gpui::test]
        async fn statements_are_sent_as_the_server_reads_them(cx: &mut TestAppContext) {
            cx.update(|cx| {
                studio_theme::init_test(cx);
                editor::init(cx);
            });
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            fn kind(
                text: &str,
                editor: &mut QueryEditor,
                window: &mut Window,
                cx: &mut Context<QueryEditor>,
            ) -> Result<(bool, bool), String> {
                editor.set_text(text, window, cx);
                editor
                    .prepare(false, cx)
                    .map(|prepared| (prepared.write, prepared.statement))
            }
            editor.update_in(cx, |editor, window, cx| {
                let load = "explain load csv \"s3://b/p.csv\" into node:Person mode append";
                assert_eq!(
                    kind("branch diff x into main", editor, window, cx),
                    Ok((false, true))
                );
                assert_eq!(
                    kind("branch merge x dry run", editor, window, cx),
                    Ok((false, true))
                );
                assert_eq!(kind("branch merge x", editor, window, cx), Ok((true, true)));
                assert_eq!(kind(load, editor, window, cx), Ok((false, false)));
                editor.pin_to("c1".into(), cx);
                assert!(kind(load, editor, window, cx).is_err(), "a pinned tab");
            });
        }

        /// A result wider than its view draws the columns in view and one gap for the rest, as
        /// wide as they are; scrolled to the end, the last (`docs/drawing.md`).
        #[gpui::test]
        async fn a_wide_result_draws_only_the_columns_in_view(cx: &mut TestAppContext) {
            cx.update(|cx| {
                studio_theme::init_test(cx);
                editor::init(cx);
            });
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let names: Vec<String> = (0..60).map(|i| format!("column_{i:02}")).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            editor.update_in(cx, |editor, window, _| {
                finish(editor, &names);
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!("no rows");
                };
                let places = editor.result_places(rows, window);
                assert!(places.len() < 30, "{places:?}");
                assert_eq!(places.first(), Some(&GridPlace::Column(0)));
                assert!(
                    matches!(places.last(), Some(GridPlace::Gap(_))),
                    "{places:?}"
                );
                let width = |place: &GridPlace| match *place {
                    GridPlace::Column(column) => rows.widths[column],
                    GridPlace::Gap(width) => f32::from(width),
                };
                let drawn: f32 = places.iter().map(width).sum();
                let all: f32 = rows.widths.iter().sum();
                assert!((drawn - all).abs() < 0.5, "{drawn} of {all}");

                let end = px(ROW_NUMBER_WIDTH + all) - window.viewport_size().width;
                editor.results_hscroll.set_offset(gpui::point(-end, px(0.)));
                let places = editor.result_places(rows, window);
                assert_eq!(places.last(), Some(&GridPlace::Column(59)), "{places:?}");
                assert!(
                    matches!(places.first(), Some(GridPlace::Gap(_))),
                    "{places:?}"
                );
            });
        }

        /// Typing in the query, and the check that follows it, draw the text and the toolbar
        /// again but not the rows (`docs/drawing.md`); a notify of the tab alone leaves them
        /// too, and a change of what they show draws them.
        #[gpui::test]
        async fn typing_in_the_query_leaves_the_results_as_they_were(cx: &mut TestAppContext) {
            init(cx);
            let (session, _) = served(cx, vec![schema_route(PEOPLE)]);
            cx.run_until_parked();
            assert!(
                session.read_with(cx, |session, _| session.schema_model().is_some()),
                "the schema is served"
            );
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let renders = |cx: &mut gpui::VisualTestContext| {
                editor.read_with(cx, |editor, cx| editor.results.read(cx).renders)
            };
            let text = "query people() { match { $p: Person } return { $p.name } }";
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text(text, window, cx);
                finish(editor, &["p.name"]);
                editor.redraw_results(cx);
                // The cursor inside the declaration, after `$p.name`.
                let at = text.find("name }").unwrap() + "name".len();
                editor.editor.update(cx, |editor, cx| {
                    editor.change_selections(Default::default(), window, cx, |s| {
                        s.select_ranges(vec![MultiBufferOffset(at)..MultiBufferOffset(at)])
                    });
                });
                window.focus(&editor.editor.focus_handle(cx), cx);
            });
            // The first key also switches GPUI to keyboard input, which draws the whole
            // window once; the keys after it, and their check, are the ones counted.
            cx.simulate_input("s");
            cx.executor().advance_clock(CHECK_DELAY);
            cx.run_until_parked();
            let before = renders(cx);
            assert!(before > 0);
            cx.simulate_input("ake");
            cx.executor().advance_clock(CHECK_DELAY);
            cx.run_until_parked();
            editor.read_with(cx, |editor, cx| {
                assert!(editor.editor.read(cx).text(cx).contains("$p.namesake"));
                let analysis = editor.analysis.as_ref().expect("a check ran");
                assert!(analysis.text.contains("$p.namesake"), "of the text typed");
                assert!(!analysis.problems.is_empty(), "Person has no `namesake`");
            });
            assert_eq!(renders(cx), before, "typing or its check drew the results");

            editor.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            assert_eq!(renders(cx), before, "a notify of the tab drew the results");
            editor.update(cx, |editor, cx| editor.move_selection(1, 0, cx));
            cx.run_until_parked();
            assert_eq!(renders(cx), before + 1);
        }

        /// What the server says a committed write did is what the tab says: a mutation `as
        /// commit` is held as a proposal and moved no branch, which its confirm bar says before
        /// it goes, and its commit is in a detached `__manifest` version, past `i64::MAX`, as the
        /// server numbers it; a `branch delete` says what went, with no counts.
        #[gpui::test]
        async fn a_write_says_what_it_did_from_the_commits_kind_and_the_outcome(
            cx: &mut TestAppContext,
        ) {
            init(cx);
            let proposal = json!({
                "branch": "main", "query_name": "add", "affected_nodes": 1, "affected_edges": 0,
                "commit": {"graph_commit_id": "01JPROPOSALAA",
                           "graph_manifest_version": 10_415_222_161_995_537_841_u64,
                           "graph_branch": null, "parent_commit_id": "c1", "published": false,
                           "created_at": 0, "kind": "unpublished"},
            });
            let (session, asked) = served(
                cx,
                vec![schema_route(PEOPLE), ("/mutate", proposal.to_string())],
            );
            cx.run_until_parked();
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let text = "query add() as commit { insert Person { slug: \"a\", name: \"A\" } }";
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text(text, window, cx);
                editor.cursor = 0;
                editor.run(&Run, window, cx);
                let pending = editor.pending_write.as_ref().expect("a write asks first");
                // Nothing moves main: the bar says the commit is held, not that main changes.
                assert_eq!(
                    confirm_words(&pending.prepared, &pending.branch),
                    (
                        "add is held as a commit to publish or drop later; main does not change."
                            .to_owned(),
                        "Hold for main".to_owned()
                    )
                );
                editor.confirm_write(&menu::Confirm, window, cx);
            });
            cx.run_until_parked();
            assert_eq!(
                asked
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|line| line.ends_with("/mutate"))
                    .count(),
                1,
                "sent once"
            );
            editor.read_with(cx, |editor, _| {
                let Output::Written(WriteResult::Done { effect, counts, .. }) = &editor.ws.output
                else {
                    panic!("no outcome");
                };
                assert!(matches!(effect, WriteEffect::Proposal { .. }), "{effect:?}");
                assert!(!effect.title().contains("Committed"), "{}", effect.title());
                assert_eq!(*counts, Some((1, 0)));
                let note = &editor.last_runs["add"];
                assert!(note.text.starts_with("Held as commit "), "{}", note.text);
            });
        }

        /// A destructive statement says what it destroys and that it cannot be undone, and goes
        /// with ↵, nothing typed. A `delete` written in the tab says so too, also before the
        /// schema is read (this server serves none): what it destroys is in its parse alone.
        #[gpui::test]
        async fn a_destructive_write_says_what_it_destroys_and_goes_with_enter(
            cx: &mut TestAppContext,
        ) {
            init(cx);
            cx.update(|cx| cx.bind_keys([gpui::KeyBinding::new("enter", menu::Confirm, None)]));
            let (session, asked) = served(cx, Vec::new());
            cx.run_until_parked();
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let mutations = || {
                asked
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|line| line.ends_with("/mutate"))
                    .count()
            };
            // The text's own edit settles before Run, as a person's typing does.
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text("branch delete feature", window, cx)
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                editor.run(&Run, window, cx);
                let destroys = editor
                    .pending_write
                    .as_ref()
                    .and_then(|pending| pending.destroys.clone())
                    .expect("says what it destroys");
                assert_eq!(
                    destroys,
                    "Deletes branch feature, with its commits no other branch holds. This cannot \
                     be undone."
                );
            });
            // The bar drawn, so ↵ reaches it as the person's would.
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert_eq!(mutations(), 1, "sent with ↵, nothing typed");

            // A declaration that deletes, checked against no schema.
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.schema(cx).is_none(), "no schema was read");
                editor.set_text(
                    "query purge() {\n  delete Person where slug = \"a\"\n}",
                    window,
                    cx,
                );
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                editor.cursor = 0;
                editor.run(&Run, window, cx);
                let destroys = editor
                    .pending_write
                    .as_ref()
                    .and_then(|pending| pending.destroys.clone())
                    .expect("says what it destroys");
                assert!(
                    destroys.starts_with("Deletes what its `where` matches of Person")
                        && destroys.ends_with("This cannot be undone."),
                    "{destroys}"
                );
            });
            // The bar drawn, so ↵ reaches it as the person's would.
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert_eq!(mutations(), 2, "sent with ↵");

            // A write that destroys nothing Studio cannot put back says nothing of the kind.
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text("branch create feature", window, cx);
                editor.run(&Run, window, cx);
                assert!(
                    editor
                        .pending_write
                        .as_ref()
                        .is_some_and(|pending| pending.destroys.is_none())
                );
            });
        }

        /// An answer over the read's cap is said to be, with what to do; nothing of it shows.
        #[gpui::test]
        async fn an_answer_over_the_cap_says_so_and_shows_nothing(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            editor.update(cx, |editor, _| {
                let at = ReadAt::Branch("main".into());
                let too_large = Err(ReadError::TooLarge {
                    limit: 32 * 1024 * 1024,
                });
                editor.finish_read(people(), at, too_large, Duration::ZERO, None);
                let Output::Failed(failure) = &editor.ws.output else {
                    panic!("no failure");
                };
                assert!(failure.title.contains("over 32 MB"), "{}", failure.title);
                assert!(
                    failure
                        .hint
                        .as_deref()
                        .is_some_and(|hint| hint.contains("`limit`")),
                    "{:?}",
                    failure.hint
                );
                assert!(editor.last_runs["people"].failed);
            });
        }

        /// A statement read names no branch of the tab's; a diff says the commits it compared
        /// and offers its next page, which reads the same statement with the server's token.
        /// A result read at the commit the tab is held at opens its tree and its canvas held
        /// there too, so what they open reads that commit, and still does once the tab lets go
        /// of the commit; a result read at the branch head opens them following the head.
        /// Before, the canvas of a held result read the head, and the tree followed whatever
        /// the tab was pinned to when its button was pressed.
        #[gpui::test]
        async fn a_result_read_at_a_commit_opens_its_views_there(cx: &mut TestAppContext) {
            init(cx);
            for held in [Some("c1"), None] {
                let pairs = json!({
                    "query_name": "pairs",
                    "target": {"branch": held.is_none().then_some("main"), "snapshot": held},
                    "row_count": 1,
                    "columns": ["a", "b"],
                    "rows": [{
                        "a": {"@id": "p1", "slug": "p1", "name": "Ada"},
                        "b": {"@id": "p2", "slug": "p2", "name": "Grace"},
                    }],
                    "graph_commit_id": "c1",
                });
                let (session, _) = served(
                    cx,
                    vec![schema_route(PEOPLE), ("/query", pairs.to_string())],
                );
                let (editor, cx) =
                    cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
                cx.run_until_parked();
                editor.update_in(cx, |editor, window, cx| {
                    editor.set_text(
                        "query pairs() { match { $a: Person $b: Person } return { $a, $b } }",
                        window,
                        cx,
                    );
                    if let Some(commit) = held {
                        editor.pin_to(commit.into(), cx);
                    }
                    editor.run(&Run, window, cx);
                });
                cx.run_until_parked();
                // The result's modes ask for what the tab read, in the commit it read it at.
                let modes = |editor: &QueryEditor, cx: &App| {
                    use studio_actions::ViewKind;
                    use studio_actions::graph::{ShowResultsOnCanvas, ShowSetInTree};
                    let tree = Item::view_action(editor, ViewKind::Tree, cx).expect("a tree");
                    let canvas = Item::view_action(editor, ViewKind::Canvas, cx).expect("a canvas");
                    let tree = tree
                        .as_any()
                        .downcast_ref::<ShowSetInTree>()
                        .cloned()
                        .unwrap();
                    let canvas = canvas
                        .as_any()
                        .downcast_ref::<ShowResultsOnCanvas>()
                        .cloned()
                        .unwrap();
                    (tree, canvas)
                };
                editor.read_with(cx, |editor, cx| {
                    let (tree, canvas) = modes(editor, cx);
                    assert_eq!(tree.nodes.as_ref().map(Vec::len), Some(2));
                    assert_eq!(canvas.links, [(0, 1)], "the two share a row");
                    assert_eq!(tree.at_commit.as_deref(), held, "the tree");
                    assert_eq!(canvas.at_commit.as_deref(), held, "the canvas");
                    // Both name this tab, which is what makes them its modes.
                    let key = Item::dedupe_key(editor, cx).map(|key| key.to_string());
                    assert_eq!(tree.from, key);
                    assert_eq!(canvas.from, key);
                });
                // The tab let go of its commit since: the rows shown are still the commit's,
                // and so are their modes.
                editor.update(cx, |editor, cx| editor.unpin(cx));
                editor.read_with(cx, |editor, cx| {
                    let (tree, canvas) = modes(editor, cx);
                    assert_eq!(tree.at_commit.as_deref(), held, "the tree, unpinned");
                    assert_eq!(canvas.at_commit.as_deref(), held, "the canvas, unpinned");
                });
            }
        }

        /// The inspector shows the result's selected cell (spec 020). A cell holding a whole
        /// node shows that node, read where the rows were: held at the tab's commit, or at the
        /// rows' commit while they follow the window's branch. A value shows its row, every
        /// column in full, in the same view while the row stays selected. A run clears the
        /// selection, and the inspector with it. Before, the inspector read "Nothing selected"
        /// beside a selected cell.
        #[gpui::test]
        async fn the_inspector_shows_a_results_selected_node_or_row(cx: &mut TestAppContext) {
            use std::{cell::Cell, rc::Rc};
            init(cx);
            for held in [Some("c1"), None] {
                let people = json!({
                    "query_name": "people",
                    "target": {"branch": held.is_none().then_some("main"), "snapshot": held},
                    "row_count": 2,
                    "columns": ["p", "name", "slug"],
                    "rows": [
                        {"p": {"@id": "p1", "slug": "p1", "name": "Ada"}, "name": "Ada", "slug": "p1"},
                        {"p": {"@id": "p2", "slug": "p2", "name": "Grace"}, "name": "Grace", "slug": "p2"},
                    ],
                    "graph_commit_id": "c1",
                });
                let (session, _) = served(
                    cx,
                    vec![schema_route(PEOPLE), ("/query", people.to_string())],
                );
                let (editor, cx) =
                    cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
                cx.run_until_parked();
                let run = |cx: &mut gpui::VisualTestContext| {
                    editor.update_in(cx, |editor, window, cx| {
                        editor.set_text(
                            "query people() { match { $p: Person } return { $p, $p.name, $p.slug } }",
                            window,
                            cx,
                        );
                        if let Some(commit) = held {
                            editor.pin_to(commit.into(), cx);
                        }
                        editor.run(&Run, window, cx);
                    });
                    cx.run_until_parked();
                };
                run(cx);
                let told = Rc::new(Cell::new(0));
                let _subscription = cx.update(|_, cx| {
                    let told = told.clone();
                    cx.subscribe(&editor, move |_, event: &ItemEvent, _| {
                        if matches!(event, ItemEvent::Selected) {
                            told.set(told.get() + 1);
                        }
                    })
                });
                let select = |row: usize, column: usize, cx: &mut gpui::VisualTestContext| {
                    editor.update_in(cx, |editor, window, cx| {
                        editor.select_cell(row, column, window, cx)
                    });
                    cx.run_until_parked();
                };
                let inspected =
                    |cx: &mut gpui::VisualTestContext| editor.update(cx, Item::inspected);
                let row_of = |inspected: Option<Inspected>| match inspected {
                    Some(Inspected::View { view, .. }) => view
                        .downcast::<RowNote>()
                        .unwrap_or_else(|_| panic!("a row's note: {held:?}")),
                    _ => panic!("a value shows its row: {held:?}"),
                };
                assert!(inspected(cx).is_none(), "nothing selected yet");

                // The node's own cell: the node, read where the rows were.
                select(0, 0, cx);
                assert_eq!(told.get(), 1);
                let Some(Inspected::Node(node)) = inspected(cx) else {
                    panic!("a node cell shows its node: {held:?}");
                };
                assert_eq!(
                    node,
                    InspectedNode {
                        type_name: "Person".into(),
                        id: "p1".into(),
                        at_commit: held.map(str::to_owned),
                        snapshot: held.is_none().then(|| "c1".to_owned()),
                    }
                );

                // A value: its row, and the same view from another value of the row.
                select(0, 1, cx);
                assert_eq!(told.get(), 2);
                let first = row_of(inspected(cx));
                first.read_with(cx, |note, _| {
                    assert_eq!(note.place(), (1, 2));
                    let said: Vec<(String, String)> = note.read();
                    let said: Vec<(&str, &str)> = said
                        .iter()
                        .map(|(name, value)| (name.as_str(), value.as_str()))
                        .collect();
                    assert_eq!(said, [("p", "Person p1"), ("name", "Ada"), ("slug", "p1")]);
                });
                select(0, 2, cx);
                assert_eq!(told.get(), 2, "the same row says nothing");
                assert_eq!(row_of(inspected(cx)).entity_id(), first.entity_id());

                // Another row is another view.
                select(1, 2, cx);
                assert_eq!(told.get(), 3);
                let second = row_of(inspected(cx));
                assert_ne!(second.entity_id(), first.entity_id());
                second.read_with(cx, |note, _| assert_eq!(note.place(), (2, 2)));

                // A run clears the selection: nothing is shown until a cell is selected again.
                run(cx);
                assert_eq!(told.get(), 4);
                assert!(inspected(cx).is_none());
            }
        }

        #[gpui::test]
        async fn a_branch_diff_names_its_sides_and_reads_its_next_page(cx: &mut TestAppContext) {
            init(cx);
            let diff = json!({
                "query_name": "branch diff",
                "target": {"branch": null, "snapshot": null},
                "row_count": 1,
                "columns": ["kind", "type", "id", "op", "before", "after"],
                "rows": [{"kind": "node", "type": "Person", "id": "p1", "op": "insert"}],
                "page": {"from_commit_id": "01JFROMAAAAA", "to_commit_id": "01JTOAAAAAAA",
                         "next_page_token": "t2"},
            });
            let (session, _) = served(cx, vec![("/query", diff.to_string())]);
            cx.run_until_parked();
            session.update(cx, |session, cx| session.set_branch("dev".into(), cx));
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text("branch diff feature into main limit 1", window, cx);
                editor.run(&Run, window, cx);
                let Output::Running { label } = &editor.ws.output else {
                    panic!("not running");
                };
                assert_eq!(
                    label.as_ref(),
                    "Running branch diff feature into main limit 1…"
                );
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!("no rows");
                };
                assert_eq!(rows.read_at, ReadAt::Statement, "not the tab's branch, dev");
                assert_eq!(rows.page_number, 1);
                let next = rows.next.as_ref().expect("a next page");
                assert_eq!(
                    next.text,
                    "branch diff feature into main after page \"t2\" limit 1"
                );
                assert_eq!(next.page, 2);
                editor.next_page(&NextPage, window, cx);
                let Output::Running { label } = &editor.ws.output else {
                    panic!("not reading the next page");
                };
                assert_eq!(
                    label.as_ref(),
                    "Reading page 2 of branch diff feature into main limit 1…"
                );
            });
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!("no rows");
                };
                assert_eq!(rows.page_number, 2);
            });
        }

        /// The snapshot picker reads the branch's commits when it opens, not when the tab
        /// does; what it read is kept until a commit lands, and read again then only while the
        /// picker is open.
        #[gpui::test]
        async fn commits_are_read_when_the_picker_opens(cx: &mut TestAppContext) {
            init(cx);
            let page = json!({"commits": [{"graph_commit_id": "01JCOMMITAAAA",
                "graph_manifest_version": 2, "created_at": 0, "kind": "published"}]});
            let (session, asked) = served(cx, vec![("/commits", page.to_string())]);
            cx.run_until_parked();
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session.clone(), window, cx));
            let reads = || {
                asked
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|line| line.contains("/commits"))
                    .count()
            };
            cx.run_until_parked();
            assert_eq!(reads(), 0, "opening the tab reads no commits");
            // As the picker's button opens it: the menu built from the tab, then the tab told.
            let open = |cx: &mut gpui::VisualTestContext| {
                let this = editor.downgrade();
                let menu = cx.update(|window, cx| QueryEditor::picker_menu(this, window, cx));
                let opened = menu.downgrade();
                editor.update_in(cx, |editor, window, cx| {
                    editor.picker_opened(opened, window, cx)
                });
                menu
            };
            let menu = open(cx);
            cx.run_until_parked();
            assert_eq!(reads(), 1);
            editor.read_with(cx, |editor, _| assert_eq!(editor.commits.len(), 1));
            drop(menu);
            let menu = open(cx);
            cx.run_until_parked();
            assert_eq!(reads(), 1, "what was read is kept");
            // A commit lands while the picker is open: it reads them again.
            session.update(cx, |_, cx| {
                cx.emit(SessionEvent::Committed {
                    branch: "main".into(),
                })
            });
            cx.run_until_parked();
            assert_eq!(reads(), 2);
            drop(menu);
            cx.run_until_parked();
            // Closed, it waits until it opens.
            session.update(cx, |_, cx| {
                cx.emit(SessionEvent::Committed {
                    branch: "main".into(),
                })
            });
            cx.run_until_parked();
            assert_eq!(reads(), 2);
            let _menu = open(cx);
            cx.run_until_parked();
            assert_eq!(reads(), 3);
        }

        /// The result grid is reached by a key and its cell cursor moves by column too, so a
        /// cell of any column is copied from the keyboard.
        #[gpui::test]
        async fn the_result_grid_is_reached_and_crossed_by_keys(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            editor.update_in(cx, |editor, window, cx| {
                finish(editor, &["name", "title", "born"]);
                window.focus(&editor.editor.focus_handle(cx), cx);
                editor.toggle_results_focus(&ToggleResultsFocus, window, cx);
                assert!(editor.results_focus.is_focused(window));
                assert_eq!(editor.ws.selected, Some((0, 0)));
            });
            editor.update_in(cx, |editor, window, cx| {
                editor.move_selection(0, 1, cx);
                editor.move_selection(0, 1, cx);
                editor.move_selection(0, 1, cx);
                assert_eq!(editor.ws.selected, Some((0, 2)), "held at the last column");
                editor.move_selection(0, -1, cx);
                editor.copy_cell(&CopyCell, window, cx);
            });
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("title".into())
            );
            editor.update_in(cx, |editor, window, cx| {
                editor.toggle_results_focus(&ToggleResultsFocus, window, cx);
                assert!(editor.editor.focus_handle(cx).is_focused(window));
            });
        }

        /// The problems are gone to by key, in the order of the text and round again, and the
        /// suggested fix of the one gone to is applied by key.
        #[gpui::test]
        async fn problems_are_gone_to_and_fixed_by_keys(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let schema = SchemaModel::parse(PEOPLE).unwrap();
            let text = "query people { match { $p: Person } return { $p.name } }";
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text(text, window, cx);
                editor.apply_analysis(Arc::new(Analysis::new(&schema, text.into())), window, cx);
                assert_eq!(editor.analysis.as_ref().unwrap().problems.len(), 1);
                editor.cursor = text.len();
                editor.next_problem(&NextProblem, window, cx);
                assert_eq!(editor.selected_problem, Some(0), "round to the first");
                assert_eq!(editor.fix_target(cx), Some(0));
                editor.apply_fix_action(&ApplyFix, window, cx);
                assert_eq!(
                    editor.editor.read(cx).text(cx),
                    "query people() { match { $p: Person } return { $p.name } }"
                );
            });
        }

        /// A parameter's input goes once no declaration declares it, but not while one that
        /// does not parse may.
        #[gpui::test]
        async fn inputs_of_parameters_no_longer_declared_are_dropped(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let schema = SchemaModel::parse(PEOPLE).unwrap();
            let check = |text: &str,
                         editor: &mut QueryEditor,
                         window: &mut Window,
                         cx: &mut Context<QueryEditor>| {
                editor.set_text(text, window, cx);
                editor.cursor = 0;
                editor.apply_analysis(Arc::new(Analysis::new(&schema, text.into())), window, cx);
            };
            editor.update_in(cx, |editor, window, cx| {
                check(
                    "query a($slug: String) { match { $p: Person { slug: $slug } } return { $p.name } }",
                    editor,
                    window,
                    cx,
                );
                assert!(editor.params.contains_key("slug"));
                check(
                    "query a() { match { $p: Person } return { $p.name } }\nquery b( {",
                    editor,
                    window,
                    cx,
                );
                assert!(editor.params.contains_key("slug"), "kept while one does not parse");
                check(
                    "query a() { match { $p: Person } return { $p.name } }",
                    editor,
                    window,
                    cx,
                );
                assert!(!editor.params.contains_key("slug"));
            });
        }

        /// Run takes what the check of the same text and schema said of the declaration, and
        /// checks the text itself only when that check is of other text.
        #[gpui::test]
        async fn a_run_reuses_the_check_of_the_same_text(cx: &mut TestAppContext) {
            init(cx);
            let (session, _) = served(cx, vec![schema_route(PEOPLE)]);
            cx.run_until_parked();
            let schema = session.read_with(cx, |session, _| session.schema_model().unwrap());
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let text = "query people() { match { $p: Person } return { $p.name } }";
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text(text, window, cx);
                editor.cursor = 0;
                let mut held = Analysis::new(&schema, text.into());
                // Marked, to tell what was held from what a check now would say.
                if let Some(Some(info)) = held.queries.first_mut() {
                    info.columns[0].column = "held".into();
                }
                editor.apply_analysis(Arc::new(held), window, cx);
                let prepared = editor.prepare(false, cx).unwrap();
                assert_eq!(prepared.columns.unwrap()[0].column, "held");

                editor.set_text(&text.replace("$p.name", "$p.slug"), window, cx);
                let prepared = editor.prepare(false, cx).unwrap();
                assert_eq!(
                    prepared.columns.unwrap()[0].column,
                    "p.slug",
                    "checked again"
                );
            });
        }

        /// A scratch folder for one test's files.
        fn scratch(name: &str) -> std::path::PathBuf {
            let dir =
                std::env::temp_dir().join(format!("query-editor-{name}-{}", std::process::id()));
            std::fs::remove_dir_all(&dir).ok();
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }

        /// A remembered file tab meets its file as it is now. Still being read, it runs and
        /// saves nothing and keeps what it remembered. A saved one shows the file and is
        /// remembered without its text; a draft typed over the text the file still holds is
        /// kept; a draft over a file changed since is kept too, the bar says so, and ⌘S writes
        /// nothing until the person saves over the file.
        #[gpui::test]
        async fn a_remembered_draft_meets_its_file_as_it_is_now(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let path = scratch("remembered").join("people.gq");
            let (a, b, c) = ("query a() {}", "query b() {}", "query c() {}");
            std::fs::write(&path, a).unwrap();
            let opened = path.clone();
            let (editor, cx) = cx.add_window_view(move |window, cx| {
                QueryEditor::reading(1, session, opened, None, window, cx)
            });
            let draft = |text: &str, over: Option<&str>| Draft {
                text: text.into(),
                based_on: over.map(content_hash),
                saved: false,
            };
            let reopen = |editor: &mut QueryEditor, draft: Option<Draft>| {
                editor.loading = Some(Loading { draft });
                editor.disk_change = None;
                editor.file_error = None;
            };
            editor.update_in(cx, |editor, window, cx| {
                assert!(!editor.is_dirty(cx));
                assert!(editor.serialize(cx).unwrap().data.get("text").is_none());
                editor.save_now(window, cx);
                assert!(!editor.saving, "nothing is saved while the file is read");
                assert!(editor.file_read(Some(a.into()), window, cx));
                assert_eq!(editor.editor.read(cx).text(cx), a);
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                assert!(!editor.is_dirty(cx));
                let saved = editor.serialize(cx).unwrap();
                assert_eq!(saved.data["path"], json!(path.to_string_lossy()));
                // Its text is kept as the file's, for a restart that finds the file gone.
                assert_eq!(saved.data["saved"], json!(true));
                assert_eq!(saved.data["text"], json!(a));

                // A draft over the text the file still holds is kept, and remembered with it.
                reopen(editor, Some(draft(b, Some(a))));
                assert_eq!(
                    editor.serialize(cx).unwrap().data["text"],
                    json!(b),
                    "kept while the file is read"
                );
                assert!(editor.file_read(Some(a.into()), window, cx));
                assert_eq!(editor.editor.read(cx).text(cx), b);
                assert!(editor.is_dirty(cx) && editor.disk_change.is_none());
                let saved = editor.serialize(cx).unwrap();
                assert_eq!(saved.data["text"], json!(b));
                assert_eq!(saved.data["based_on"], json!(content_hash(a)));

                // The file changed since: the draft stays, and says so.
                reopen(editor, Some(draft(b, Some(a))));
                assert!(editor.file_read(Some(c.into()), window, cx));
                assert_eq!(editor.editor.read(cx).text(cx), b);
                assert!(
                    editor
                        .disk_change
                        .as_ref()
                        .is_some_and(|change| !change.asked)
                );
                assert_eq!(
                    editor.serialize(cx).unwrap().data["based_on"],
                    json!(content_hash(a)),
                    "still what it was typed over"
                );
            });
            std::fs::write(&path, c).unwrap();
            editor.update_in(cx, |editor, window, cx| editor.save_now(window, cx));
            cx.run_until_parked();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                c,
                "⌘S wrote nothing"
            );
            editor.update_in(cx, |editor, window, cx| {
                assert!(
                    editor
                        .disk_change
                        .as_ref()
                        .is_some_and(|change| change.asked)
                );
                assert!(editor.file_focus.is_focused(window), "⌘S went to the bar");
                editor.save_over(window, cx);
            });
            cx.run_until_parked();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), b, "saved over it");
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.disk_change.is_none() && !editor.is_dirty(cx));

                // Remembered by a build that kept no hash: a draft that is the file is the
                // file; any other may be older, and says so.
                reopen(editor, Some(draft(b, None)));
                assert!(editor.file_read(Some(b.into()), window, cx));
                assert!(editor.disk_change.is_none());
                reopen(editor, Some(draft(a, None)));
                assert!(editor.file_read(Some(b.into()), window, cx));
                assert!(editor.disk_change.is_some());
                editor.take_disk_text(window, cx);
                assert_eq!(editor.editor.read(cx).text(cx), b, "the file's text taken");

                // A file that cannot be read keeps the draft; with nothing remembered, there is
                // no tab.
                reopen(editor, Some(draft(a, Some(b))));
                assert!(editor.file_read(None, window, cx));
                assert_eq!(editor.editor.read(cx).text(cx), a);
                assert!(editor.file_gone.is_some());
                editor.file_gone = None;
                reopen(editor, None);
                assert!(!editor.file_read(None, window, cx));
            });
        }

        /// A file changed elsewhere while its tab is open: a tab with nothing unsaved takes
        /// the file's text when the editor takes the keyboard; one with a draft is not written
        /// over by ⌘S, which finds the file holds other text, keeps the draft and asks.
        #[gpui::test]
        async fn an_open_file_changed_elsewhere_is_not_written_over(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let path = scratch("changed").join("people.gq");
            std::fs::write(&path, "query a() {}").unwrap();
            let (editor, cx) = cx.add_window_view(|window, cx| {
                QueryEditor::with_text(1, session, "query a() {}", window, cx)
            });
            editor.update(cx, |editor, cx| {
                editor.set_file(path.clone(), Some("query a() {}".into()), cx)
            });
            std::fs::write(&path, "query b() {}").unwrap();
            editor.update_in(cx, |editor, window, cx| editor.check_disk(window, cx));
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                assert_eq!(editor.editor.read(cx).text(cx), "query b() {}");
                assert!(!editor.is_dirty(cx));
                editor.set_text("query c() {}", window, cx);
            });
            cx.run_until_parked();
            std::fs::write(&path, "query d() {}").unwrap();
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.is_dirty(cx));
                editor.save_now(window, cx);
            });
            cx.run_until_parked();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "query d() {}");
            editor.update_in(cx, |editor, window, cx| {
                assert_eq!(
                    editor.editor.read(cx).text(cx),
                    "query c() {}",
                    "the draft stays"
                );
                assert!(
                    editor
                        .disk_change
                        .as_ref()
                        .is_some_and(|change| change.asked)
                );
                assert_eq!(
                    editor.serialize(cx).unwrap().data["based_on"],
                    json!(content_hash("query b() {}"))
                );
                editor.save_over(window, cx);
            });
            cx.run_until_parked();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "query c() {}");
            editor.read_with(cx, |editor, cx| {
                assert!(editor.disk_change.is_none() && !editor.is_dirty(cx));
            });
        }

        /// A file whose lines end in `\r\n` opens saved, takes a change made elsewhere, and is
        /// written back with its own line breaks. Before, it showed unsaved as soon as it opened
        /// (the editor holds its line breaks as `\n`), so it never took the change, and a save
        /// wrote every line's break anew.
        #[gpui::test]
        async fn a_file_with_crlf_line_breaks_keeps_them(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let path = scratch("crlf").join("people.gq");
            std::fs::write(&path, "query a() {\r\n}\r\n").unwrap();
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::with_text(1, session, "", window, cx));
            editor.update_in(cx, |editor, window, cx| {
                editor.path = Some(path.clone());
                editor.loading = Some(Loading { draft: None });
                assert!(editor.file_read(Some("query a() {\r\n}\r\n".into()), window, cx));
                assert_eq!(editor.editor.read(cx).text(cx), "query a() {\n}\n");
                assert!(!editor.is_dirty(cx), "opens saved");
            });
            std::fs::write(&path, "query b() {\r\n}\r\n").unwrap();
            editor.update_in(cx, |editor, window, cx| editor.check_disk(window, cx));
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                assert_eq!(
                    editor.editor.read(cx).text(cx),
                    "query b() {\n}\n",
                    "takes it"
                );
                editor.set_text("query c() {\n}\n", window, cx);
                editor.save_now(window, cx);
            });
            cx.run_until_parked();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                "query c() {\r\n}\r\n",
                "its line breaks kept"
            );
            editor.read_with(cx, |editor, cx| assert!(!editor.is_dirty(cx)));
        }

        /// A file there that cannot be read as text is not taken for one gone, and a save does
        /// not write over it, whether the tab knew it as gone or as text it read. Before, either
        /// save replaced it.
        #[gpui::test]
        async fn a_file_that_is_not_text_is_not_written_over(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let path = scratch("not-text").join("people.gq");
            let latin1: &[u8] = b"query caf\xe9() {}";
            std::fs::write(&path, latin1).unwrap();
            assert!(read_text_file(&path).is_err(), "there, and not text");
            let (editor, cx) = cx.add_window_view(|window, cx| {
                QueryEditor::with_text(1, session, "query a() {}", window, cx)
            });
            editor.update_in(cx, |editor, window, cx| {
                editor.path = Some(path.clone());
                editor.loading = Some(Loading {
                    draft: Some(Draft {
                        text: "query a() {}".into(),
                        based_on: None,
                        saved: false,
                    }),
                });
                assert!(editor.file_read(None, window, cx));
                assert!(editor.file_gone.is_some());
                editor.save_now(window, cx);
            });
            cx.run_until_parked();
            assert_eq!(std::fs::read(&path).unwrap(), latin1, "not written over");
            editor.update_in(cx, |editor, window, cx| {
                assert!(
                    editor
                        .file_error
                        .as_deref()
                        .is_some_and(|error| error.contains("cannot be read")),
                    "{:?}",
                    editor.file_error
                );
                editor.file_gone = None;
                editor.set_file(path.clone(), Some("query a() {}".into()), cx);
                editor.set_text("query b() {}", window, cx);
                editor.save_now(window, cx);
            });
            cx.run_until_parked();
            assert_eq!(
                std::fs::read(&path).unwrap(),
                latin1,
                "nor over text it read"
            );
        }

        /// A tab given text, even none, keeps it when the schema arrives; only a new query is
        /// filled with the example. An empty file's tab is not changed by it.
        #[gpui::test]
        async fn a_tab_given_no_text_stays_empty_when_the_schema_arrives(cx: &mut TestAppContext) {
            init(cx);
            let (session, _) = served(cx, vec![schema_route(PEOPLE)]);
            assert!(
                session.read_with(cx, |session, _| session.schema_model().is_none()),
                "the schema is not read yet"
            );
            let (fresh_session, file_session) = (session.clone(), session.clone());
            let (emptied, cx) = cx.add_window_view(move |window, cx| {
                QueryEditor::with_text(1, session, "", window, cx)
            });
            let (fresh, file) = emptied.update_in(cx, |_, window, cx| {
                let fresh = cx.new(|cx| QueryEditor::new(2, fresh_session, window, cx));
                let file = cx.new(|cx| {
                    let mut file =
                        QueryEditor::reading(3, file_session, "empty.gq".into(), None, window, cx);
                    file.file_read(Some(String::new()), window, cx);
                    file
                });
                (fresh, file)
            });
            cx.run_until_parked();
            emptied.read_with(cx, |emptied, cx| {
                assert!(emptied.schema(cx).is_some(), "the schema arrived");
                assert_eq!(emptied.editor.read(cx).text(cx), "");
            });
            fresh.read_with(cx, |fresh, cx| {
                assert!(
                    fresh.editor.read(cx).text(cx).contains("query"),
                    "the example"
                );
            });
            file.read_with(cx, |file, cx| {
                assert_eq!(file.editor.read(cx).text(cx), "");
                assert!(!file.is_dirty(cx));
            });
        }

        /// Values a remembered stored-query tab brings back before the graph's catalog is
        /// read wait for their inputs, and are saved with the tab meanwhile; once an input is
        /// made, what it holds is saved.
        #[gpui::test]
        async fn values_waiting_for_the_catalog_are_saved_with_the_tab(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let entry = QueryCatalogEntry {
                name: "people_titled".into(),
                tool_name: None,
                description: None,
                instruction: None,
                mutation: false,
                params: Vec::new(),
            };
            let (editor, cx) = cx.add_window_view(|window, cx| {
                QueryEditor::new_stored(1, session, entry, None, window, cx)
            });
            editor.update_in(cx, |editor, window, cx| {
                let values = json!({"title": "Founder", "limit": 5});
                editor.fill_params(values.as_object().unwrap(), window, cx);
                assert!(editor.params.is_empty(), "no input before the catalog");
                let saved = editor.serialize(cx).unwrap();
                assert_eq!(saved.data["values"], values);

                if let Some(stored) = &mut editor.stored {
                    stored.entry.params = vec![ParamDescriptor {
                        name: "title".into(),
                        ..param(ParamKind::String)
                    }];
                }
                editor.sync_stored_params(window, cx);
                let input = editor.params["title"].clone();
                assert_eq!(input.read(cx).text(cx), "Founder");
                input.update(cx, |input, cx| input.set_text("CEO", window, cx));
                let saved = editor.serialize(cx).unwrap();
                assert_eq!(saved.data["values"], json!({"title": "CEO", "limit": 5}));
            });
        }

        /// A saved view of a stored query (spec 024): its tab is named and keyed by the view,
        /// other values mark it changed, Save puts them into the view, and Revert brings the
        /// view's back.
        #[gpui::test]
        async fn a_stored_query_views_tab_saves_and_reverts_its_values(cx: &mut TestAppContext) {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let session = session(cx);
            let graph = session.read_with(cx, |session, _| session.overrides_key());
            let mut params = Map::new();
            params.insert("title".into(), json!("Founder"));
            let query = studio_settings::ViewQuery::stored("people_titled").with_params(params);
            let id = cx.update(|cx| {
                let mut id = None;
                studio_settings::update(cx, |settings| {
                    id = settings.save_query_view(&graph, "Founders", query.clone());
                });
                id.expect("the view is saved")
            });
            let entry = QueryCatalogEntry {
                name: "people_titled".into(),
                tool_name: None,
                description: None,
                instruction: None,
                mutation: false,
                params: vec![ParamDescriptor {
                    name: "title".into(),
                    ..param(ParamKind::String)
                }],
            };
            let view_id = id.clone();
            let (editor, cx) = cx.add_window_view(move |window, cx| {
                let mut editor =
                    QueryEditor::new_stored(1, session, entry, Some(view_id), window, cx);
                editor.sync_stored_params(window, cx);
                editor.fill_params(&query.params, window, cx);
                editor
            });
            editor.update_in(cx, |editor, window, cx| {
                assert_eq!(editor.tab_title(cx).as_ref(), "Founders");
                assert_eq!(
                    editor.dedupe_key(cx).as_deref(),
                    Some(format!("view:{id}").as_str())
                );
                assert!(!editor.is_dirty(cx), "it shows the view as saved");
                assert_eq!(editor.serialize(cx).unwrap().data["view"], json!(id));

                let input = editor.params["title"].clone();
                input.update(cx, |input, cx| input.set_text("CEO", window, cx));
                assert!(editor.is_dirty(cx), "another value");
                editor.revert_view(window, cx);
                assert_eq!(input.read(cx).text(cx), "Founder");
                assert!(!editor.is_dirty(cx));

                input.update(cx, |input, cx| input.set_text("CEO", window, cx));
                editor.save_now(window, cx);
                assert!(!editor.is_dirty(cx), "saved into the view");
            });
            let graph = editor.read_with(cx, |editor, cx| editor.session.read(cx).overrides_key());
            cx.update(|_, cx| {
                let saved = studio_settings::StudioSettings::get(cx)
                    .view(&graph, &id)
                    .and_then(|view| view.query.clone())
                    .expect("still a query view");
                assert_eq!(saved.params["title"], json!("CEO"));
            });
        }

        /// A file's query saves as a view, which opens in the file's tab, runs with its values,
        /// and says when they differ from the view's.
        #[gpui::test]
        async fn a_files_query_is_a_view_that_runs_with_its_values(cx: &mut TestAppContext) {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, _) = served(cx, vec![schema_route(PEOPLE)]);
            cx.run_until_parked();
            let dir = scratch("file-view");
            let path = dir.join("people.gq");
            let text = "query all() { match { $p: Person } return { $p.name } }\n\
                        query named($name: String) { match { $p: Person { name: $name } } \
                        return { $p.slug } }\n";
            std::fs::write(&path, text).unwrap();
            let graph = session.read_with(cx, |session, _| session.overrides_key());
            let mut params = Map::new();
            params.insert("name".into(), json!("Ada"));
            let query =
                studio_settings::ViewQuery::file(path.to_string_lossy().into_owned(), "named")
                    .with_params(params.clone());
            assert_eq!(query.label(), "named in people.gq");
            let id = cx.update(|cx| {
                let mut id = None;
                studio_settings::update(cx, |settings| {
                    id = settings.save_query_view(&graph, "Adas", query.clone());
                });
                id.expect("the view is saved")
            });
            let tab_path = path.clone();
            let (editor, cx) = cx.add_window_view(move |window, cx| {
                QueryEditor::reading(1, session, tab_path, None, window, cx)
            });
            editor.update_in(cx, |editor, window, cx| {
                editor
                    .show_view(id.clone(), "named".into(), params, true, window, cx)
                    .unwrap();
                assert!(editor.file_read(Some(text.into()), window, cx));
            });
            cx.executor().advance_clock(CHECK_DELAY * 2);
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                assert_eq!(editor.tab_title(cx).as_ref(), "Adas");
                assert!(
                    editor.last_runs.contains_key("named"),
                    "the view ran its query"
                );
                assert_eq!(editor.params["name"].read(cx).text(cx), "Ada");
                assert!(!editor.is_dirty(cx), "it shows the view as saved");
                assert_eq!(editor.serialize(cx).unwrap().data["view"], json!(id));
                let input = editor.params["name"].clone();
                input.update(cx, |input, cx| input.set_text("Bob", window, cx));
                assert!(editor.is_dirty(cx), "another value");
                editor.save_into_view(window, cx);
                assert!(!editor.is_dirty(cx), "saved into the view");
            });
            let graph = editor.read_with(cx, |editor, cx| editor.session.read(cx).overrides_key());
            cx.update(|_, cx| {
                let saved = studio_settings::StudioSettings::get(cx)
                    .view(&graph, &id)
                    .and_then(|view| view.query.clone())
                    .expect("still a query view");
                assert_eq!(saved.params["name"], json!("Bob"));
                assert_eq!(saved.name, "named");
            });
            std::fs::remove_dir_all(&dir).ok();
        }

        /// The Run line above a declaration runs that one, though the one before it lacks its
        /// `}` and runs on to it.
        #[gpui::test]
        async fn the_run_line_runs_the_declaration_below_it(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let schema = SchemaModel::parse(PEOPLE).unwrap();
            let text = "query a() {\n  match { $p: Person }\n  return { $p.name }\n\n\
                        query b() {\n  match { $p: Person }\n  return { $p.slug }\n}\n";
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text(text, window, cx);
                editor.apply_analysis(Arc::new(Analysis::new(&schema, text.into())), window, cx);
                assert_eq!(editor.run_line_names, ["a", "b"]);
                editor.run_declaration(1, window, cx);
                let Output::Running { label } = &editor.ws.output else {
                    panic!("not running");
                };
                assert_eq!(label.as_ref(), "Running b on main…");
            });
        }

        /// A read copied and changed to a delete, its name kept, asks before it writes: it is
        /// checked as itself, not as the read named like it, and nothing goes to `/query`.
        #[gpui::test]
        async fn a_write_named_like_a_read_asks_before_it_writes(cx: &mut TestAppContext) {
            init(cx);
            let (session, asked) = served(cx, vec![schema_route(PEOPLE)]);
            cx.run_until_parked();
            let schema = session.read_with(cx, |session, _| session.schema_model().unwrap());
            // The session reads the graph's counts through `/query` on its own.
            let reads = || {
                asked
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|line| line.ends_with("/query"))
                    .count()
            };
            let before = reads();
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let text = "query people() { match { $p: Person } return { $p.name } }\n\n\
                        query people($slug: String) {\n  delete Person where slug = $slug\n}";
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text(text, window, cx);
                editor.cursor = text.find("delete").unwrap();
                editor.apply_analysis(Arc::new(Analysis::new(&schema, text.into())), window, cx);
                let input = editor.params["slug"].clone();
                input.update(cx, |input, cx| input.set_text("a", window, cx));
                editor.run(&Run, window, cx);
                let pending = editor.pending_write.as_ref().expect("a write asks first");
                assert!(pending.prepared.write);
                assert!(pending.destroys.is_some(), "a delete says what it destroys");
            });
            cx.run_until_parked();
            assert_eq!(reads(), before, "nothing was read");
        }

        /// Typing, and a check after it that finds the same problems, leave the problems list
        /// as it was (`docs/drawing.md`); going to a problem draws it.
        #[gpui::test]
        async fn typing_leaves_the_problems_as_they_were(cx: &mut TestAppContext) {
            init(cx);
            let (session, _) = served(cx, vec![schema_route(PEOPLE)]);
            cx.run_until_parked();
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let renders = |cx: &mut gpui::VisualTestContext| {
                editor.read_with(cx, |editor, cx| editor.problems.read(cx).renders)
            };
            let text = "query people { match { $p: Person } return { $p.name } }";
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text(text, window, cx);
                editor.editor.update(cx, |editor, cx| {
                    editor.change_selections(Default::default(), window, cx, |s| {
                        let end = MultiBufferOffset(text.len());
                        s.select_ranges(vec![end..end])
                    });
                });
                window.focus(&editor.editor.focus_handle(cx), cx);
            });
            // The first key also switches GPUI to keyboard input, which draws the whole
            // window once; the keys after it, and their check, are the ones counted.
            cx.simulate_input(" ");
            cx.executor().advance_clock(CHECK_DELAY);
            cx.run_until_parked();
            let before = renders(cx);
            assert!(before > 0, "the list is drawn");
            cx.simulate_input("// x");
            cx.executor().advance_clock(CHECK_DELAY);
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                let analysis = editor.analysis.as_ref().expect("a check ran");
                assert!(analysis.text.ends_with("// x"), "of the text typed");
                assert_eq!(analysis.problems.len(), 1);
            });
            assert_eq!(renders(cx), before, "typing or its check drew the problems");
            editor.update_in(cx, |editor, window, cx| {
                editor.next_problem(&NextProblem, window, cx)
            });
            cx.run_until_parked();
            assert_eq!(renders(cx), before + 1);
        }

        /// Rows read at the branch head offer Refresh once the head moves past the commit they
        /// were read at, and read nothing by themselves; Refresh reads them again. A head
        /// moving under a write's outcome sends nothing.
        #[gpui::test]
        async fn rows_offer_refresh_when_their_branch_moves(cx: &mut TestAppContext) {
            init(cx);
            let rows = json!({
                "query_name": "people", "target": {"branch": "main"}, "row_count": 1,
                "columns": ["p.name"], "rows": [{"p.name": "Ada"}],
                "graph_commit_id": "01JHEADAAAAA",
            });
            let (session, asked) = served(cx, vec![("/query", rows.to_string())]);
            cx.run_until_parked();
            let moved = |head: &str, branch: &str| SessionEvent::HeadMoved {
                branch: branch.into(),
                head: head.into(),
            };
            let reads = || {
                asked
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|line| line.ends_with("/query"))
                    .count()
            };
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session.clone(), window, cx));
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text(
                    "query people() { match { $p: Person } return { $p.name } }",
                    window,
                    cx,
                );
                editor.cursor = 0;
                editor.run(&Run, window, cx);
            });
            cx.run_until_parked();
            assert_eq!(reads(), 1);
            let newer = |cx: &mut gpui::VisualTestContext| {
                editor.read_with(cx, |editor, cx| {
                    let Output::Rows(rows) = &editor.ws.output else {
                        panic!("no rows");
                    };
                    assert_eq!(rows.newer, editor.is_stale(cx));
                    rows.newer
                })
            };
            assert!(!newer(cx));
            session.update(cx, |_, cx| cx.emit(moved("01JHEADAAAAA", "main")));
            session.update(cx, |_, cx| cx.emit(moved("01JOTHERAAAA", "other")));
            cx.run_until_parked();
            assert!(!newer(cx), "the commit read at, or another branch");
            session.update(cx, |_, cx| cx.emit(moved("01JNEXTAAAAA", "main")));
            cx.run_until_parked();
            assert!(newer(cx), "the branch moved on");
            assert_eq!(reads(), 1, "nothing read by itself");
            editor.update(cx, |editor, cx| editor.refresh_rows(cx));
            cx.run_until_parked();
            assert_eq!(reads(), 2);
            assert!(!newer(cx));

            editor.update(cx, |editor, cx| {
                editor.replace_output(
                    Output::Written(WriteResult::Unknown {
                        reason: "the connection closed".into(),
                    }),
                    cx,
                )
            });
            session.update(cx, |_, cx| cx.emit(moved("01JLASTAAAAA", "main")));
            editor.update(cx, |editor, cx| editor.refresh_rows(cx));
            cx.run_until_parked();
            assert_eq!(reads(), 2, "a write is never sent again");
            editor.read_with(cx, |editor, cx| assert!(!editor.is_stale(cx)));
        }

        /// A refused read's hint says what became of the token, as the Open dialog does:
        /// refused, never received (a proxy dropped it, which another token would not get
        /// past), or none sent. Before, every 401 said the token was refused, and to reconnect
        /// with a valid one.
        #[test]
        fn a_401_hint_says_what_became_of_the_token() {
            let hint = |unauthorized: Unauthorized| {
                let refused = ReadError::Refused(graph_client::ApiErrorSummary {
                    status: 401,
                    message: "unauthorized".into(),
                    code: Some(ErrorCode::Unauthorized),
                    diagnostic: None,
                    change_diff_refusal: None,
                    challenge: None,
                    unauthorized: Some(unauthorized),
                    token_serial: None,
                    disposition: None,
                });
                Failure::from_read(&refused, SourceMap::default(), "")
                    .hint
                    .unwrap()
            };
            assert!(hint(Unauthorized::TokenRefused).starts_with("The server refused the token."));
            for unauthorized in [Unauthorized::TokenNotReceived, Unauthorized::TokenNeeded] {
                assert_eq!(hint(unauthorized), unauthorized.reason());
            }
        }

        /// A refused read's diagnostic in contract 0.14's shape points into the query, and its
        /// suggested edit applies where it was meant after an edit above it.
        #[gpui::test]
        async fn a_refused_reads_suggested_edit_applies_to_the_query(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let text = "query people { match { $p: Person } return { $p.name } }";
            let at = text.find(" {").unwrap();
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text(text, window, cx);
                editor.cursor = 0;
                let prepared = editor.prepare(false, cx).unwrap();
                assert_eq!(prepared.text, text);
                let refused = ReadError::Refused(graph_client::ApiErrorSummary {
                    status: 400,
                    message: "parse error".into(),
                    code: Some(ErrorCode::BadRequest),
                    diagnostic: Some(Box::new(json!({
                        "code": "Q002", "position": {"line": 1, "column": 13, "byte": at},
                        "expected": "a parameter list", "fix": "add `()`",
                        "suggestion": {"applicability": "machine_applicable",
                                       "edits": [{"start": at, "end": at, "replacement": "()"}]},
                    }))),
                    change_diff_refusal: None,
                    challenge: None,
                    unauthorized: None,
                    token_serial: None,
                    disposition: None,
                });
                let sent = prepared.sent.clone();
                let at = ReadAt::Branch("main".into());
                editor.finish_read(prepared, at, Err(refused), Duration::ZERO, None);
                editor.hold_diagnostic(sent.as_ref(), cx);
                let Output::Failed(failure) = &editor.ws.output else {
                    panic!("not refused");
                };
                let diagnostic = failure
                    .diagnostic
                    .as_ref()
                    .expect("the server's diagnostic");
                assert_eq!(diagnostic.code, "Q002");
                assert_eq!(diagnostic.suggestion.as_deref(), Some("insert `()`"));
                editor.editor.update(cx, |editor, cx| {
                    editor.edit(
                        [(MultiBufferOffset(0)..MultiBufferOffset(0), "// people\n")],
                        cx,
                    )
                });
                editor.apply_server_fix(window, cx);
                assert_eq!(
                    editor.editor.read(cx).text(cx),
                    "// people\nquery people() { match { $p: Person } return { $p.name } }"
                );
                assert!(editor.diagnostic_edits.is_empty(), "applied once");
            });
        }

        /// Runs the tab's query and has the server refuse it with a diagnostic whose
        /// suggestion inserts `()` at `at` of the text sent, as a missing parameter list's does.
        fn refused_with_an_insertion(
            editor: &mut QueryEditor,
            at: usize,
            cx: &mut Context<QueryEditor>,
        ) {
            let prepared = editor.prepare(false, cx).unwrap();
            let refused = ReadError::Refused(graph_client::ApiErrorSummary {
                status: 400,
                message: "parse error".into(),
                code: Some(ErrorCode::BadRequest),
                diagnostic: Some(Box::new(json!({
                    "code": "Q002", "position": {"line": 1, "column": 13, "byte": at},
                    "expected": "a parameter list",
                    "suggestion": {"applicability": "machine_applicable",
                                   "edits": [{"start": at, "end": at, "replacement": "()"}]},
                }))),
                change_diff_refusal: None,
                challenge: None,
                unauthorized: None,
                token_serial: None,
                disposition: None,
            });
            let sent = prepared.sent.clone();
            let read_at = ReadAt::Branch("main".into());
            editor.finish_read(prepared, read_at, Err(refused), Duration::ZERO, None);
            editor.hold_diagnostic(sent.as_ref(), cx);
        }

        /// The server's suggested edit applies only while the text around its place reads as
        /// it was run: `()` typed where it would insert `()`, or the whole text replaced (a
        /// clean tab taking its file's text), takes Apply back, and Apply then changes nothing.
        #[gpui::test]
        async fn a_suggested_edit_is_not_applied_over_text_changed_where_it_goes(
            cx: &mut TestAppContext,
        ) {
            init(cx);
            let session = session(cx);
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session, window, cx));
            let text = "query people { match { $p: Person } return { $p.name } }";
            let at = text.find(" {").unwrap();
            let fixed = "query people() { match { $p: Person } return { $p.name } }";
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text(text, window, cx);
                editor.cursor = 0;
                refused_with_an_insertion(editor, at, cx);
                assert!(editor.server_fix_holds, "offered as run");
                editor.editor.update(cx, |editor, cx| {
                    editor.edit([(MultiBufferOffset(at)..MultiBufferOffset(at), "()")], cx)
                });
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                assert!(!editor.server_fix_holds, "`()` was typed where it goes");
                editor.apply_server_fix(window, cx);
                assert_eq!(editor.editor.read(cx).text(cx), fixed, "not `people()()`");

                editor.set_text(text, window, cx);
                refused_with_an_insertion(editor, at, cx);
                assert!(editor.server_fix_holds);
                // The file's newer text replaces the tab's whole.
                editor.set_text(&format!("// from disk\n{text}"), window, cx);
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                assert!(!editor.server_fix_holds, "the text it was made for is gone");
                editor.apply_server_fix(window, cx);
                assert_eq!(
                    editor.editor.read(cx).text(cx),
                    format!("// from disk\n{text}")
                );
            });
        }

        /// Rows older than their branch's head stay so while the session is on another
        /// branch, where they offer no Refresh and read nothing, and offer it again back on
        /// their own; a move of their branch while the session is away is kept too.
        #[gpui::test]
        async fn rows_stay_newer_across_a_branch_switch(cx: &mut TestAppContext) {
            init(cx);
            let rows = json!({
                "query_name": "people", "target": {"branch": "main"}, "row_count": 1,
                "columns": ["p.name"], "rows": [{"p.name": "Ada"}],
                "graph_commit_id": "01JHEADAAAAA",
            });
            let (session, asked) = served(
                cx,
                vec![
                    ("/query", rows.to_string()),
                    (
                        "/branches",
                        json!({"branches": ["main", "dev"]}).to_string(),
                    ),
                ],
            );
            cx.run_until_parked();
            let reads = || {
                asked
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|line| line.ends_with("/query"))
                    .count()
            };
            let moved = |head: &str| SessionEvent::HeadMoved {
                branch: "main".into(),
                head: head.into(),
            };
            let (editor, cx) =
                cx.add_window_view(|window, cx| QueryEditor::new(1, session.clone(), window, cx));
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text(
                    "query people() { match { $p: Person } return { $p.name } }",
                    window,
                    cx,
                );
                editor.cursor = 0;
                editor.run(&Run, window, cx);
            });
            cx.run_until_parked();
            let stale = |cx: &mut gpui::VisualTestContext| {
                editor.read_with(cx, |editor, cx| editor.is_stale(cx))
            };
            session.update(cx, |_, cx| cx.emit(moved("01JNEXTAAAAA")));
            cx.run_until_parked();
            assert!(stale(cx), "main moved past the rows");
            let switch = |branch: &str, cx: &mut gpui::VisualTestContext| {
                session.update(cx, |session, cx| session.set_branch(branch.into(), cx));
                cx.run_until_parked();
            };
            switch("dev", cx);
            assert!(!stale(cx), "no Refresh for main's rows on dev");
            let before = reads();
            editor.update(cx, |editor, cx| editor.refresh_rows(cx));
            cx.run_until_parked();
            assert_eq!(reads(), before, "dev's head is not where they came from");
            switch("main", cx);
            assert!(
                stale(cx),
                "back on main, the rows are still older than its head"
            );

            // Read again; then main moves while the session is on dev.
            editor.update(cx, |editor, cx| editor.refresh_rows(cx));
            cx.run_until_parked();
            assert!(!stale(cx));
            switch("dev", cx);
            session.update(cx, |_, cx| cx.emit(moved("01JLASTAAAAA")));
            cx.run_until_parked();
            assert!(!stale(cx));
            switch("main", cx);
            assert!(stale(cx), "the move while away is kept");
        }

        /// A saved file tab remembers its text for the restart that finds its file gone
        /// (deleted, or gone with a `git switch`): the tab stays, with the text and a bar that
        /// says the file is gone and offers Save As, and Save writes it back. A file that comes
        /// back holding the tab's text, or the text the tab's was typed over, is taken with no
        /// bar, whether the editor taking the keyboard or ⌘S finds it, and ⌘S writes; one
        /// that comes back holding other text, or none, keeps the tab's, and the bar says it
        /// changed: an empty file is not the tab's text either.
        /// One whose file reads shows the file, whatever it remembered; a text past the bound
        /// is not kept.
        #[gpui::test]
        async fn a_saved_tabs_text_outlives_its_file(cx: &mut TestAppContext) {
            init(cx);
            let session = session(cx);
            let path = scratch("gone").join("kept.gq");
            let (kept, draft, other) = ("query kept() {}", "query draft() {}", "query other() {}");
            let remembered = |text: &str| Draft {
                text: text.into(),
                based_on: Some(content_hash(text)),
                saved: true,
            };
            let opened = path.clone();
            let (editor, cx) = cx.add_window_view(move |window, cx| {
                QueryEditor::reading(1, session, opened, Some(remembered(kept)), window, cx)
            });
            // A restart on a branch without the file.
            let restart_gone =
                |editor: &mut QueryEditor, window: &mut Window, cx: &mut Context<QueryEditor>| {
                    editor.loading = Some(Loading {
                        draft: Some(remembered(kept)),
                    });
                    editor.disk_change = None;
                    assert!(editor.file_read(None, window, cx), "the tab stays");
                    assert!(editor.file_gone.is_some());
                };
            let file = || std::fs::read_to_string(&path).unwrap();
            editor.update_in(cx, |editor, window, cx| {
                restart_gone(editor, window, cx);
                assert_eq!(editor.editor.read(cx).text(cx), kept);
                assert!(editor.render_file_gone(cx).is_some());
                assert!(editor.is_dirty(cx), "on no disk: closing asks");
                let saved = editor.serialize(cx).unwrap();
                assert_eq!(saved.data["text"], json!(kept));
                assert_eq!(
                    saved.data["based_on"],
                    json!(content_hash(kept)),
                    "still what it was typed over, not the empty text compared while gone"
                );
                editor.save_now(window, cx);
            });
            cx.run_until_parked();
            assert_eq!(file(), kept);
            editor.update_in(cx, |editor, _, cx| {
                assert!(editor.file_gone.is_none() && !editor.is_dirty(cx));
            });

            // Back as it was, found as the editor takes the keyboard: no bar, and ⌘S writes.
            std::fs::remove_file(&path).unwrap();
            editor.update_in(cx, |editor, window, cx| restart_gone(editor, window, cx));
            std::fs::write(&path, kept).unwrap();
            editor.update_in(cx, |editor, window, cx| editor.check_disk(window, cx));
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.file_gone.is_none() && editor.disk_change.is_none());
                assert!(editor.render_disk_change(cx).is_none() && !editor.is_dirty(cx));
                editor.set_text(draft, window, cx);
                editor.save_now(window, cx);
            });
            cx.run_until_parked();
            assert_eq!(file(), draft, "⌘S wrote");

            // A draft over it, the file back holding what the draft was typed over, found by
            // ⌘S: no bar, and the save goes on over it.
            std::fs::remove_file(&path).unwrap();
            editor.update_in(cx, |editor, window, cx| {
                restart_gone(editor, window, cx);
                editor.set_text(draft, window, cx);
            });
            std::fs::write(&path, kept).unwrap();
            editor.update_in(cx, |editor, window, cx| editor.save_now(window, cx));
            cx.run_until_parked();
            assert_eq!(file(), draft, "written over the text it was typed over");
            editor.update_in(cx, |editor, _, cx| {
                assert!(editor.file_gone.is_none() && editor.disk_change.is_none());
                assert!(!editor.is_dirty(cx));
            });

            // Back holding other text, or empty, found either way: the tab's text stays, the
            // bar says the file changed, and ⌘S writes nothing until the person says.
            for (back, found_by_save) in [(other, false), (other, true), ("", false), ("", true)] {
                std::fs::remove_file(&path).unwrap();
                editor.update_in(cx, |editor, window, cx| restart_gone(editor, window, cx));
                std::fs::write(&path, back).unwrap();
                editor.update_in(cx, |editor, window, cx| match found_by_save {
                    false => editor.check_disk(window, cx),
                    true => editor.save_now(window, cx),
                });
                cx.run_until_parked();
                editor.update_in(cx, |editor, window, cx| {
                    assert_eq!(editor.editor.read(cx).text(cx), kept);
                    assert!(editor.file_gone.is_none() && editor.is_dirty(cx));
                    assert!(editor.render_disk_change(cx).is_some());
                    assert_eq!(
                        editor.serialize(cx).unwrap().data["based_on"],
                        json!(content_hash(kept))
                    );
                    if !found_by_save {
                        editor.save_now(window, cx);
                    }
                    assert!(
                        editor
                            .disk_change
                            .as_ref()
                            .is_some_and(|change| change.asked),
                        "⌘S asks"
                    );
                });
                cx.run_until_parked();
                assert_eq!(file(), back, "⌘S wrote nothing");
            }

            editor.update_in(cx, |editor, window, cx| {
                // The file reads: it is shown, not what was remembered of it.
                editor.loading = Some(Loading {
                    draft: Some(remembered("query old() {}")),
                });
                editor.disk_change = None;
                assert!(editor.file_read(Some("query new() {}".into()), window, cx));
                assert_eq!(editor.editor.read(cx).text(cx), "query new() {}");
                assert!(!editor.is_dirty(cx) && editor.disk_change.is_none());

                let long = format!("// {}", "x".repeat(REMEMBERED_SAVED_TEXT));
                editor.set_text(&long, window, cx);
                editor.set_saved(long);
                editor.unsaved = false;
                assert!(editor.serialize(cx).unwrap().data.get("text").is_none());
            });
        }

        const TASKS: &str =
            "node Task {\n  slug: String @key\n  title: String\n  status: String\n}\n";

        /// The stored queries of the workflow tests: a read with no parameters, a read of one
        /// person's tasks with an optional note, and a write that takes a task's key.
        fn catalog() -> String {
            json!({"queries": [
                {"name": "outstanding_tasks", "description": "Tasks nobody has finished"},
                {"name": "owned_by", "params": [
                    {"name": "owner", "kind": "string"},
                    {"name": "note", "kind": "string", "nullable": true},
                ]},
                {"name": "close_task", "mutation": true,
                 "params": [{"name": "slug", "kind": "string"}]},
            ]})
            .to_string()
        }

        /// A read's answer of the task keys `slugs`.
        fn answer(name: &str, slugs: &[&str]) -> String {
            json!({
                "query_name": name,
                "target": {"branch": "main", "snapshot": null},
                "row_count": slugs.len(),
                "columns": ["t.slug", "t.title"],
                "rows": slugs
                    .iter()
                    .map(|slug| json!({"t.slug": slug, "t.title": format!("Title of {slug}")}))
                    .collect::<Vec<_>>(),
                "graph_commit_id": "c1",
            })
            .to_string()
        }

        /// A session whose graph serves [`catalog`], its catalog read, and the requests asked.
        fn workflow(
            cx: &mut TestAppContext,
        ) -> (Entity<GraphSession>, Arc<std::sync::Mutex<Vec<String>>>) {
            let (session, asked) = served(
                cx,
                vec![
                    schema_route(TASKS),
                    ("/queries", catalog()),
                    (
                        "/queries/outstanding_tasks",
                        answer("outstanding_tasks", &["t-1", "t-2"]),
                    ),
                    ("/queries/owned_by", answer("owned_by", &["t-1"])),
                ],
            );
            session.update(cx, |session, cx| session.want_stored_queries(cx));
            cx.run_until_parked();
            (session, asked)
        }

        /// How many times the stored query `name` was invoked.
        fn invoked(asked: &Arc<std::sync::Mutex<Vec<String>>>, name: &str) -> usize {
            asked
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.starts_with("POST") && request.ends_with(name))
                .count()
        }

        /// The rows a tab shows, as their first cells.
        fn first_cells(editor: &QueryEditor) -> Option<Vec<String>> {
            match &editor.ws.output {
                Output::Rows(rows) => Some(
                    rows.table
                        .rows
                        .iter()
                        .map(|row| value_text(&row[0]))
                        .collect(),
                ),
                _ => None,
            }
        }

        /// Spec 060: opening a ready read on request shows its answer. A tab that only
        /// previews, one restored and one opened before the catalog is read run nothing; the
        /// last runs once the catalog says the query reads. A query that changes data only asks
        /// which branch, and a read missing a value waits for it.
        #[gpui::test]
        async fn a_ready_read_runs_only_when_asked_and_a_write_only_asks(cx: &mut TestAppContext) {
            init(cx);
            let (session, asked) = workflow(cx);
            let entry = |name: &str| session.read_with(cx, |s, _| s.stored_query(name).unwrap());
            let (outstanding, owned_by, close) = (
                entry("outstanding_tasks"),
                entry("owned_by"),
                entry("close_task"),
            );

            // Previewed or restored: nothing is asked of the server.
            let previewed = outstanding.clone();
            let (editor, cx) = cx.add_window_view({
                let session = session.clone();
                move |window, cx| QueryEditor::new_stored(1, session, previewed, None, window, cx)
            });
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(matches!(editor.ws.output, Output::Empty))
            });
            assert_eq!(invoked(&asked, "outstanding_tasks"), 0);

            // Asked for: it runs, once, and shows its rows.
            editor.update_in(cx, |editor, window, cx| editor.show_when_ready(window, cx));
            cx.run_until_parked();
            assert_eq!(invoked(&asked, "outstanding_tasks"), 1);
            editor.read_with(cx, |editor, _| {
                assert_eq!(first_cells(editor), Some(vec!["t-1".into(), "t-2".into()]));
            });

            // A read missing a value runs nothing and leaves the keyboard on its field.
            let (editor, cx) = cx.add_window_view({
                let session = session.clone();
                move |window, cx| QueryEditor::new_stored(2, session, owned_by, None, window, cx)
            });
            editor.update_in(cx, |editor, window, cx| editor.show_when_ready(window, cx));
            cx.run_until_parked();
            assert_eq!(invoked(&asked, "owned_by"), 0, "the owner is not given");
            editor.read_with(cx, |editor, _| {
                assert!(matches!(editor.ws.output, Output::Empty))
            });

            // A write asks which branch; nothing is written until the person confirms.
            let (editor, cx) = cx.add_window_view({
                let session = session.clone();
                move |window, cx| QueryEditor::new_stored(3, session, close, None, window, cx)
            });
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.show_node("slug", "t-1", window, cx));
                editor.show_when_ready(window, cx);
            });
            cx.run_until_parked();
            assert_eq!(
                invoked(&asked, "close_task"),
                0,
                "no write without the confirm bar"
            );
            editor.read_with(cx, |editor, _| {
                let pending = editor.pending_write.as_ref().expect("it asks first");
                assert_eq!(pending.branch, "main");
                // The bar says which parameter holds which value.
                assert_eq!(
                    editor.stored_values_words(&pending.prepared).as_deref(),
                    Some("With Slug t-1.")
                );
                assert_eq!(
                    editor.stored.as_ref().and_then(|s| s.from_node.as_deref()),
                    Some("slug"),
                    "the form says which parameter the node filled"
                );
            });
        }

        /// Spec 060: a tab opened before the catalog is read does not know whether its query
        /// changes data, so it runs nothing; the run it was asked for comes with the catalog.
        #[gpui::test]
        async fn a_tab_opened_before_the_catalog_runs_when_the_catalog_says_it_reads(
            cx: &mut TestAppContext,
        ) {
            init(cx);
            let (session, asked) = served(
                cx,
                vec![
                    schema_route(TASKS),
                    ("/queries", catalog()),
                    (
                        "/queries/outstanding_tasks",
                        answer("outstanding_tasks", &["t-1"]),
                    ),
                ],
            );
            let placeholder = QueryCatalogEntry {
                name: "outstanding_tasks".into(),
                tool_name: None,
                description: None,
                instruction: None,
                mutation: false,
                params: Vec::new(),
            };
            let (editor, cx) = cx.add_window_view({
                let session = session.clone();
                move |window, cx| QueryEditor::new_stored(1, session, placeholder, None, window, cx)
            });
            editor.update_in(cx, |editor, window, cx| editor.show_when_ready(window, cx));
            // The catalog is still being read: no run.
            assert_eq!(invoked(&asked, "outstanding_tasks"), 0);
            cx.run_until_parked();
            assert_eq!(
                invoked(&asked, "outstanding_tasks"),
                1,
                "once the catalog is read"
            );
            editor.read_with(cx, |editor, _| {
                assert_eq!(first_cells(editor), Some(vec!["t-1".into()]));
            });
        }

        /// Spec 060: a node's key fills its parameter and every other value, the rows of an
        /// earlier node and a write waiting for its confirmation go, so nothing of one node
        /// crosses to another; while a write is out the tab is left alone.
        #[gpui::test]
        async fn a_nodes_key_replaces_what_the_tab_held(cx: &mut TestAppContext) {
            init(cx);
            let (session, asked) = workflow(cx);
            let owned_by = session.read_with(cx, |s, _| s.stored_query("owned_by").unwrap());
            let (editor, cx) = cx.add_window_view({
                let session = session.clone();
                move |window, cx| QueryEditor::new_stored(1, session, owned_by, None, window, cx)
            });
            editor.update_in(cx, |editor, window, cx| {
                editor.fill_params(
                    json!({"owner": "someone", "note": "typed by hand"})
                        .as_object()
                        .unwrap(),
                    window,
                    cx,
                );
                assert!(editor.show_node("owner", "ada", window, cx));
                assert_eq!(editor.params["owner"].read(cx).text(cx), "ada");
                assert_eq!(
                    editor.params["note"].read(cx).text(cx),
                    "",
                    "the rest is clear"
                );
                editor.show_when_ready(window, cx);
            });
            cx.run_until_parked();
            assert_eq!(invoked(&asked, "owned_by"), 1);
            editor.update_in(cx, |editor, window, cx| {
                assert!(first_cells(editor).is_some());
                // Another node: the rows and the value of the first are gone.
                assert!(editor.show_node("owner", "grace", window, cx));
                assert!(matches!(editor.ws.output, Output::Empty), "no row of ada's");
                assert_eq!(editor.params["owner"].read(cx).text(cx), "grace");
                // A write still out belongs to the values it was sent with.
                editor.writing = true;
                assert!(!editor.show_node("owner", "alan", window, cx));
                assert_eq!(editor.params["owner"].read(cx).text(cx), "grace");
            });
        }

        /// Spec 060: a result column the person linked to a node type opens that node's page
        /// from the selected row, at the commit a held tab reads; a column linked to a type that
        /// cannot hold it, or not linked, opens nothing.
        #[gpui::test]
        async fn a_linked_result_column_opens_its_nodes_page(cx: &mut TestAppContext) {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, _) = workflow(cx);
            let graph = session.read_with(cx, |s, _| s.overrides_key());
            type Opened = Vec<(String, String, Option<String>)>;
            let opened: Arc<std::sync::Mutex<Opened>> = Arc::default();
            cx.update(|cx| {
                let opened = opened.clone();
                cx.on_action(move |open: &studio_actions::graph::OpenNodePage, _| {
                    opened.lock().unwrap().push((
                        open.type_name.clone(),
                        open.id.clone(),
                        open.at_commit.clone(),
                    ));
                });
            });
            let entry = session.read_with(cx, |s, _| s.stored_query("outstanding_tasks").unwrap());
            let (editor, cx) = cx.add_window_view({
                let session = session.clone();
                move |window, cx| QueryEditor::new_stored(1, session, entry, None, window, cx)
            });
            editor.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();

            // Not linked: ↵ opens nothing.
            editor.update_in(cx, |editor, window, cx| {
                editor.select_cell(1, 0, window, cx);
                editor.open_row_node(&OpenRowNode, window, cx);
            });
            cx.run_until_parked();
            assert!(opened.lock().unwrap().is_empty());

            // Linked to a type the schema lacks: still nothing, and the link says so.
            cx.update(|_, cx| {
                studio_settings::update(cx, |settings| {
                    settings.set_row_node(
                        &graph,
                        "outstanding_tasks",
                        "t.slug",
                        Some("Nope".into()),
                    )
                })
            });
            editor.update_in(cx, |editor, window, cx| {
                editor.open_row_node(&OpenRowNode, window, cx)
            });
            cx.run_until_parked();
            assert!(
                opened.lock().unwrap().is_empty(),
                "a type that cannot hold the key"
            );

            // Linked to Task: the selected row's key is the node's id.
            cx.update(|_, cx| {
                studio_settings::update(cx, |settings| {
                    settings.set_row_node(
                        &graph,
                        "outstanding_tasks",
                        "t.slug",
                        Some("Task".into()),
                    )
                })
            });
            editor.update_in(cx, |editor, window, cx| {
                editor.open_row_node(&OpenRowNode, window, cx)
            });
            cx.run_until_parked();
            assert_eq!(
                *opened.lock().unwrap(),
                [("Task".to_owned(), "t-2".to_owned(), None)]
            );
        }

        /// Spec 061: a linked key is shown by the display column the person chose for it, from the
        /// rows already returned, and by its key otherwise: nothing chosen, a column the result
        /// no longer has, a column taken for another, and a key whose link was taken back all
        /// show the key. The choice is kept per graph and query, and cleared with the link.
        #[gpui::test]
        async fn a_linked_key_is_shown_by_the_column_chosen_for_it(cx: &mut TestAppContext) {
            use studio_actions::ViewKind;
            use studio_actions::graph::ShowSetInTree;
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, asked) = workflow(cx);
            let graph = session.read_with(cx, |s, _| s.overrides_key());
            let entry = session.read_with(cx, |s, _| s.stored_query("outstanding_tasks").unwrap());
            let (editor, cx) = cx.add_window_view({
                let session = session.clone();
                move |window, cx| QueryEditor::new_stored(1, session, entry, None, window, cx)
            });
            editor.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();
            let labels = |editor: &QueryEditor, cx: &App| -> Vec<Option<String>> {
                let tree = Item::view_action(editor, ViewKind::Tree, cx).expect("a tree");
                let tree = tree.as_any().downcast_ref::<ShowSetInTree>().unwrap();
                tree.nodes
                    .iter()
                    .flatten()
                    .map(|n| n.label.clone())
                    .collect()
            };
            let set = |label: Option<&str>, key: &str, cx: &mut gpui::VisualTestContext| {
                let (graph, label, key) = (graph.clone(), label.map(str::to_owned), key.to_owned());
                cx.update(|_, cx| {
                    studio_settings::update(cx, move |settings| {
                        settings.set_row_label(&graph, "outstanding_tasks", &key, label)
                    })
                })
            };
            let link = |type_name: Option<&str>, cx: &mut gpui::VisualTestContext| {
                let (graph, type_name) = (graph.clone(), type_name.map(str::to_owned));
                cx.update(|_, cx| {
                    studio_settings::update(cx, |settings| {
                        settings.set_row_node(&graph, "outstanding_tasks", "t.slug", type_name)
                    })
                })
            };
            link(Some("Task"), cx);
            editor.read_with(cx, |editor, cx| {
                assert_eq!(
                    labels(editor, cx),
                    [None, None],
                    "no column chosen: the key"
                );
            });
            set(Some("t.title"), "t.slug", cx);
            editor.read_with(cx, |editor, cx| {
                assert_eq!(
                    labels(editor, cx),
                    [Some("Title of t-1".into()), Some("Title of t-2".into())],
                    "from the rows already returned"
                );
            });
            // A column the result does not have, or the key itself: the key, and nothing lost.
            set(Some("t.gone"), "t.slug", cx);
            editor.read_with(cx, |editor, cx| {
                assert_eq!(labels(editor, cx), [None, None])
            });
            set(Some("t.slug"), "t.slug", cx);
            editor.read_with(cx, |editor, cx| {
                assert_eq!(labels(editor, cx), [None, None])
            });
            // The choice is kept while the link stands; with the link gone it goes too.
            set(Some("t.title"), "t.slug", cx);
            editor.read_with(cx, |editor, cx| {
                assert_eq!(labels(editor, cx)[0].as_deref(), Some("Title of t-1"))
            });
            link(None, cx);
            cx.update(|_, cx| {
                assert!(
                    studio_settings::StudioSettings::get(cx)
                        .row_label_links(&graph, "outstanding_tasks")
                        .is_none()
                );
            });
            // No request was made for a name: one run, one read.
            assert_eq!(invoked(&asked, "outstanding_tasks"), 1);
        }

        /// Spec 061: a stored read's answer is one result in three modes. Until a column is
        /// linked to a node type nothing in it is a node, whatever it is called, so Tree and
        /// Canvas stay in the strip with why; linking the key column makes its nodes the
        /// result's, each once, and takes them back when the link goes. Each mode names this
        /// tab and the commit the rows were read at; the node selected in the table goes with
        /// it, and the node selected elsewhere is selected here. A saved view that was last
        /// shown as a tree goes there once its answer is in, and stays a table when it has no
        /// nodes to show.
        #[gpui::test]
        async fn a_stored_reads_modes_follow_its_linked_columns(cx: &mut TestAppContext) {
            use studio_actions::graph::{ShowResultsOnCanvas, ShowSetInTree};
            use studio_actions::{NodeId, ViewKind};
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, _) = workflow(cx);
            let graph = session.read_with(cx, |s, _| s.overrides_key());
            let entry = session.read_with(cx, |s, _| s.stored_query("outstanding_tasks").unwrap());
            let (editor, cx) = cx.add_window_view({
                let session = session.clone();
                move |window, cx| QueryEditor::new_stored(1, session, entry, None, window, cx)
            });
            // Nothing answered yet: no modes to choose between.
            editor.read_with(cx, |editor, cx| assert!(Item::views(editor, cx).is_empty()));
            editor.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();
            let modes = |editor: &QueryEditor, cx: &App| -> Vec<(ViewKind, bool, bool)> {
                Item::views(editor, cx)
                    .iter()
                    .map(|link| (link.kind, link.current, link.disabled.is_some()))
                    .collect()
            };
            editor.read_with(cx, |editor, cx| {
                assert_eq!(
                    modes(editor, cx),
                    [
                        (ViewKind::Table, true, false),
                        (ViewKind::Tree, false, true),
                        (ViewKind::Canvas, false, true)
                    ],
                    "no column holds a node until one is linked"
                );
                assert!(Item::view_action(editor, ViewKind::Tree, cx).is_none());
            });
            let link = |type_name: Option<&str>, cx: &mut gpui::VisualTestContext| {
                let (graph, type_name) = (graph.clone(), type_name.map(str::to_owned));
                cx.update(|_, cx| {
                    studio_settings::update(cx, |settings| {
                        settings.set_row_node(&graph, "outstanding_tasks", "t.slug", type_name)
                    })
                })
            };
            link(Some("Task"), cx);
            let key = editor.read_with(cx, |editor, cx| {
                assert_eq!(
                    modes(editor, cx),
                    [
                        (ViewKind::Table, true, false),
                        (ViewKind::Tree, false, false),
                        (ViewKind::Canvas, false, false)
                    ]
                );
                Item::dedupe_key(editor, cx).unwrap().to_string()
            });
            // The node the selected row stands for goes with the mode.
            editor.update_in(cx, |editor, window, cx| {
                editor.select_cell(1, 0, window, cx)
            });
            editor.read_with(cx, |editor, cx| {
                let tree = Item::view_action(editor, ViewKind::Tree, cx).unwrap();
                let tree = tree.as_any().downcast_ref::<ShowSetInTree>().unwrap();
                assert_eq!(tree.from.as_deref(), Some(key.as_str()));
                assert_eq!(tree.select.as_deref(), Some("t-2"));
                assert_eq!(tree.select_type.as_deref(), Some("Task"));
                let ids: Vec<&str> = tree
                    .nodes
                    .iter()
                    .flatten()
                    .map(|node| node.id.as_str())
                    .collect();
                assert!(ids.len() >= 2 && ids.contains(&"t-2"), "{ids:?}");
                let unique: std::collections::BTreeSet<_> = ids.iter().collect();
                assert_eq!(unique.len(), ids.len(), "each node once");
                let canvas = Item::view_action(editor, ViewKind::Canvas, cx).unwrap();
                let canvas = canvas
                    .as_any()
                    .downcast_ref::<ShowResultsOnCanvas>()
                    .unwrap();
                assert_eq!(canvas.from.as_deref(), Some(key.as_str()));
                assert_eq!(canvas.nodes, tree.nodes.clone().unwrap());
            });
            // Back from a tree or a canvas that selected another node: the table selects it.
            editor.update_in(cx, |editor, window, cx| {
                let node = NodeId {
                    type_name: "Task".into(),
                    id: "t-1".into(),
                };
                Item::select_result_node(editor, &node, window, cx);
                let (row, _) = editor.ws.selected.expect("selected");
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!("rows")
                };
                assert_eq!(rows.table.rows[row][0].as_str(), Some("t-1"));
                // A node the rows do not hold leaves the selection where it is.
                let gone = NodeId {
                    type_name: "Task".into(),
                    id: "nowhere".into(),
                };
                let before = editor.ws.selected;
                Item::select_result_node(editor, &gone, window, cx);
                assert_eq!(editor.ws.selected, before);
            });
            // A view last shown as a tree goes there when its answer is in; one with no nodes
            // to show stays a table, with nothing said.
            editor.update_in(cx, |editor, window, cx| {
                editor.ws.present =
                    Some((studio_settings::ViewShape::Tree, window.window_handle()));
                let (_, action) = editor.take_presentation(cx).expect("goes to the tree");
                assert!(action.as_any().downcast_ref::<ShowSetInTree>().is_some());
                assert!(editor.ws.present.is_none(), "asked for once");
            });
            link(None, cx);
            editor.update_in(cx, |editor, window, cx| {
                editor.ws.present =
                    Some((studio_settings::ViewShape::Canvas, window.window_handle()));
                assert!(editor.take_presentation(cx).is_none(), "no node to draw");
                assert!(editor.ws.present.is_none());
            });
            editor.read_with(cx, |editor, cx| {
                assert_eq!(modes(editor, cx)[1], (ViewKind::Tree, false, true));
            });
        }

        /// Five tasks with a number, as a stored read answers them: the rows of the arrangement
        /// tests. `row_count` is the server's count, which the held rows may fall short of.
        fn points_answer(counted: usize) -> String {
            let rows = [
                ("t-1", "Ship", 5, "open"),
                ("t-2", "Fix", 13, "done"),
                ("t-3", "Plan", 2, "open"),
                ("t-4", "Test", 5, "open"),
                ("t-5", "Doc", 8, "blocked"),
            ];
            json!({
                "query_name": "outstanding_tasks",
                "target": {"branch": "main", "snapshot": null},
                "row_count": counted,
                "columns": ["t.slug", "t.title", "t.points", "t.status"],
                "rows": rows.iter().map(|(slug, title, points, status)| {
                    json!({"t.slug": slug, "t.title": title, "t.points": points, "t.status": status})
                }).collect::<Vec<_>>(),
                "graph_commit_id": "c1",
            })
            .to_string()
        }

        fn filter(property: &str, op: &str, value: Value) -> studio_settings::SavedFilter {
            studio_settings::SavedFilter {
                property: property.into(),
                op: op.into(),
                value,
            }
        }

        /// A graph that answers `outstanding_tasks` with [`points_answer`], and the requests asked.
        fn pointed(
            cx: &mut TestAppContext,
            counted: usize,
        ) -> (Entity<GraphSession>, Arc<std::sync::Mutex<Vec<String>>>) {
            let (session, asked) = served(
                cx,
                vec![
                    schema_route(TASKS),
                    ("/queries", catalog()),
                    ("/queries/outstanding_tasks", points_answer(counted)),
                ],
            );
            session.update(cx, |session, cx| session.want_stored_queries(cx));
            cx.run_until_parked();
            (session, asked)
        }

        /// Saves a view of `outstanding_tasks` arranged as `arrangement`, and opens its tab.
        fn open_arranged<'a>(
            session: &Entity<GraphSession>,
            name: &str,
            arrangement: studio_settings::Arrangement,
            cx: &'a mut TestAppContext,
        ) -> (String, Entity<QueryEditor>, &'a mut gpui::VisualTestContext) {
            let graph = session.read_with(cx, |session, _| session.overrides_key());
            let query = studio_settings::ViewQuery::stored("outstanding_tasks");
            let id = cx.update(|cx| {
                let mut id = None;
                studio_settings::update(cx, |settings| {
                    id = settings.save_arranged_view(&graph, name, query, arrangement);
                });
                id.expect("saved")
            });
            let entry = session.read_with(cx, |s, _| s.stored_query("outstanding_tasks").unwrap());
            let (session, view) = (session.clone(), id.clone());
            let (editor, cx) = cx.add_window_view(move |window, cx| {
                QueryEditor::new_stored(1, session, entry, Some(view), window, cx)
            });
            (id, editor, cx)
        }

        fn rows_shown(editor: &QueryEditor) -> Vec<String> {
            let Output::Rows(rows) = &editor.ws.output else {
                panic!("no rows")
            };
            rows.projection
                .rows
                .iter()
                .map(|row| value_text(&rows.table.rows[*row][0]))
                .collect()
        }

        fn columns_shown(editor: &QueryEditor) -> Vec<String> {
            let Output::Rows(rows) = &editor.ws.output else {
                panic!("no rows")
            };
            rows.projection
                .columns
                .iter()
                .map(|column| rows.table.columns[*column].clone())
                .collect()
        }

        /// Spec 063: a saved view arranges the answer it already holds. The rows kept, their
        /// order and the columns shown follow the view; the answer itself, the number of reads,
        /// the selected cell's identity, copying and a hidden column's cells do not change.
        #[gpui::test]
        async fn a_view_arranges_the_answer_it_holds_and_changes_nothing_in_it(
            cx: &mut TestAppContext,
        ) {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, asked) = pointed(cx, 5);
            let arrangement = studio_settings::Arrangement {
                filters: vec![filter("t.points", "ge", json!("5"))],
                sort: Some(studio_settings::SavedSort {
                    property: "t.points".into(),
                    descending: true,
                }),
                hidden: vec!["t.title".into()],
                order: vec!["t.points".into()],
                ..Default::default()
            };
            let (id, editor, cx) = open_arranged(&session, "Big", arrangement, cx);
            editor.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                assert_eq!(rows_shown(editor), ["t-2", "t-5", "t-1", "t-4"]);
                assert_eq!(
                    columns_shown(editor),
                    ["t.points", "t.slug", "t.status"],
                    "ordered, one hidden"
                );
                assert!(!editor.is_dirty(cx), "it shows the view as saved");
                // The answer is as it was read: every row, every column, in the order read.
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!()
                };
                assert_eq!(rows.table.rows.len(), 5);
                assert_eq!(rows.table.columns.len(), 4);
                assert_eq!(rows.table.rows[0][0], json!("t-1"));

                // Arrow keys walk the rows shown, in the order shown, and the selection is the
                // answer's own row: copying a hidden column's row still holds it.
                editor.move_selection(1, 0, cx);
                assert_eq!(
                    editor.ws.selected,
                    Some((1, 2)),
                    "t-2, the first shown, at points"
                );
                editor.move_selection(1, 0, cx);
                assert_eq!(editor.ws.selected, Some((4, 2)), "then t-5");
                editor.move_selection(0, 1, cx);
                assert_eq!(editor.ws.selected, Some((4, 0)));
                editor.copy_row(&CopyRow, window, cx);
                let copied = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap();
                assert!(copied.contains("\"t.title\": \"Doc\""), "{copied}");
                editor.move_selection(0, -1, cx);
                editor.move_selection(0, -1, cx);
                assert_eq!(editor.ws.selected.map(|(_, column)| column), Some(2));
            });
            assert_eq!(
                invoked(&asked, "outstanding_tasks"),
                1,
                "nothing was read again"
            );
            let _ = id;
        }

        /// Spec 063: two views of one shared question are independent. Changing one, saving it
        /// and reverting it never touches the other or the question's own tab, and no write is
        /// made to the shared question.
        #[gpui::test]
        async fn views_of_one_question_are_arranged_independently(cx: &mut TestAppContext) {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, asked) = pointed(cx, 5);
            let graph = session.read_with(cx, |s, _| s.overrides_key());
            let open = studio_settings::Arrangement {
                filters: vec![filter("t.status", "eq", json!("open"))],
                ..Default::default()
            };
            let (first, editor, cx) = open_arranged(&session, "Open", open.clone(), cx);
            editor.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();
            // A second view of the same question, arranged another way, saved from the same list.
            let second = cx.update(|_, cx| {
                let mut id = None;
                studio_settings::update(cx, |settings| {
                    id = settings.save_arranged_view(
                        &graph,
                        "Blocked",
                        studio_settings::ViewQuery::stored("outstanding_tasks"),
                        studio_settings::Arrangement {
                            filters: vec![filter("t.status", "eq", json!("blocked"))],
                            ..Default::default()
                        },
                    );
                });
                id.unwrap()
            });
            editor.update_in(cx, |editor, window, cx| {
                assert_eq!(rows_shown(editor), ["t-1", "t-3", "t-4"]);
                // A change marks only this tab, and says so until it is saved or reverted.
                editor.set_arrangement(
                    studio_settings::Arrangement {
                        filters: vec![filter("t.status", "eq", json!("done"))],
                        ..Default::default()
                    },
                    cx,
                );
                assert_eq!(rows_shown(editor), ["t-2"]);
                assert!(editor.is_dirty(cx));
                editor.revert_view(window, cx);
                assert_eq!(rows_shown(editor), ["t-1", "t-3", "t-4"]);
                assert!(!editor.is_dirty(cx));
                editor.set_arrangement(
                    studio_settings::Arrangement {
                        sort: Some(studio_settings::SavedSort {
                            property: "t.points".into(),
                            descending: false,
                        }),
                        ..open.clone()
                    },
                    cx,
                );
                assert!(editor.is_dirty(cx));
                editor.save_now(window, cx);
                assert!(!editor.is_dirty(cx));
                assert_eq!(rows_shown(editor), ["t-3", "t-1", "t-4"]);
            });
            cx.update(|_, cx| {
                let settings = studio_settings::StudioSettings::get(cx);
                let saved = settings.view(&graph, &first).unwrap();
                assert_eq!(
                    saved.sort.as_ref().map(|s| s.property.as_str()),
                    Some("t.points")
                );
                let other = settings.view(&graph, &second).unwrap();
                assert_eq!(other.sort, None, "the other view is untouched");
                assert_eq!(other.filters[0].value, json!("blocked"));
            });
            assert_eq!(invoked(&asked, "outstanding_tasks"), 1, "never read again");
            // The question's own tab shows the answer as it came, whatever the views hold.
            let entry = session.read_with(cx, |s, _| s.stored_query("outstanding_tasks").unwrap());
            let (plain, cx) = cx.add_window_view({
                let session = session.clone();
                move |window, cx| QueryEditor::new_stored(2, session, entry, None, window, cx)
            });
            plain.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();
            plain.read_with(cx, |editor, _| {
                assert_eq!(rows_shown(editor).len(), 5);
                assert!(editor.ws.presentation.in_use().is_plain());
            });
        }

        /// Spec 063: an answer that is a page or was cut is never filtered, sorted or grouped,
        /// and says why; a filter that cannot be tested (a column the question no longer
        /// returns) is never dropped quietly and never half-applied.
        #[gpui::test]
        async fn a_partial_answer_and_a_drifted_filter_are_said_not_applied(
            cx: &mut TestAppContext,
        ) {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let arrangement = studio_settings::Arrangement {
                filters: vec![filter("t.status", "eq", json!("open"))],
                hidden: vec!["t.title".into()],
                ..Default::default()
            };
            // The server counted 12 rows; five arrived.
            let (session, _) = pointed(cx, 12);
            let (_, editor, cx) = open_arranged(&session, "Open", arrangement.clone(), cx);
            editor.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert_eq!(rows_shown(editor).len(), 5, "every row held, none filtered");
                assert_eq!(columns_shown(editor).len(), 3, "columns still apply");
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!()
                };
                assert_eq!(
                    rows.projection.issues,
                    vec![studio_ui::projection::Issue::Partial {
                        held: 5,
                        of: Some(12)
                    }]
                );
            });
            // A whole answer, with a filter on a column the question lost.
            let (session, _) = pointed(cx, 5);
            let drifted = studio_settings::Arrangement {
                filters: vec![
                    filter("t.status", "eq", json!("open")),
                    filter("t.owner", "eq", json!("ada")),
                ],
                ..Default::default()
            };
            let (_, editor, cx) = open_arranged(&session, "Owned", drifted, cx);
            editor.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();
            editor.read_with(cx, |editor, cx| {
                assert_eq!(rows_shown(editor).len(), 5, "no filter is half applied");
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!()
                };
                assert!(rows.projection.issues[0].words().contains("t.owner"));
                // What was saved stays as saved.
                assert_eq!(editor.ws.presentation.in_use().filters.len(), 2);
                assert!(!editor.is_dirty(cx));
            });
        }

        /// Spec 063: zero matches is an answer with a way back; a filter's rows seed the tree and
        /// canvas, a hidden key column still names its nodes, and choosing a node the filter
        /// removed leaves the selection alone.
        #[gpui::test]
        async fn the_rows_a_view_keeps_seed_its_modes_and_zero_matches_can_be_cleared(
            cx: &mut TestAppContext,
        ) {
            use studio_actions::ViewKind;
            use studio_actions::graph::ShowSetInTree;
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, _) = pointed(cx, 5);
            let graph = session.read_with(cx, |s, _| s.overrides_key());
            cx.update(|cx| {
                studio_settings::update(cx, |settings| {
                    settings.set_row_node(
                        &graph,
                        "outstanding_tasks",
                        "t.slug",
                        Some("Task".into()),
                    )
                })
            });
            let arrangement = studio_settings::Arrangement {
                filters: vec![filter("t.status", "eq", json!("open"))],
                sort: Some(studio_settings::SavedSort {
                    property: "t.points".into(),
                    descending: false,
                }),
                hidden: vec!["t.slug".into()],
                ..Default::default()
            };
            let (_, editor, cx) = open_arranged(&session, "Open", arrangement, cx);
            editor.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                // The key column is hidden; its nodes are still the rows' nodes: t-3, t-1, t-4.
                assert!(!columns_shown(editor).contains(&"t.slug".to_owned()));
                let graph = editor.result_graph(cx).expect("nodes");
                let ids: Vec<_> = graph.0.iter().map(|node| node.id.as_str()).collect();
                assert_eq!(
                    ids,
                    ["t-3", "t-1", "t-4"],
                    "the filtered rows, in the order shown"
                );
                let action = editor.result_view_action(ViewKind::Tree, cx).expect("tree");
                let tree = action.as_any().downcast_ref::<ShowSetInTree>().unwrap();
                assert_eq!(tree.nodes.as_ref().map(Vec::len), Some(3));
                // A node a filter removed is not found in the table: the selection stays.
                let gone = NodeId {
                    type_name: "Task".into(),
                    id: "t-2".into(),
                };
                let before = editor.ws.selected;
                Item::select_result_node(editor, &gone, window, cx);
                assert_eq!(editor.ws.selected, before);

                // A filter that keeps nothing: zero rows, the way back is Reset.
                editor.set_arrangement(
                    studio_settings::Arrangement {
                        filters: vec![filter("t.status", "eq", json!("nothing"))],
                        ..Default::default()
                    },
                    cx,
                );
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!()
                };
                assert_eq!(rows.projection.shown(), 0);
                assert_eq!(rows.projection.total, 5);
                assert!(editor.ws.selected.is_none());
                assert_eq!(editor.result_graph(cx).map(|g| g.0.len()), Some(0));
                editor.reset_arrangement(&ResetArrangement, window, cx);
                assert_eq!(rows_shown(editor).len(), 5);
                assert_eq!(editor.result_graph(cx).map(|g| g.0.len()), Some(5));
            });
        }

        /// The operators a view's filter can test have the keys a table's saved filter uses, so a
        /// filter is one shape wherever it is kept.
        #[test]
        fn a_projections_operators_are_the_filters_operators() {
            for op in studio_ui::projection::Op::ALL {
                assert_eq!(
                    gq_language::FilterOp::from_key(op.key()).map(|op| op.key()),
                    Some(op.key())
                );
            }
        }

        /// Spec 063: a saved filter whose operator cannot test the column as it is (a type
        /// changed under it) is said, never a silent zero, and the rows are all shown; a page
        /// token makes the answer partial even when the counts agree; a valid view still filters.
        #[gpui::test]
        async fn an_untestable_saved_filter_and_a_page_token_are_said(cx: &mut TestAppContext) {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, _) = pointed(cx, 5);
            // "contains" on t.points, which holds numbers.
            let broken = studio_settings::Arrangement {
                filters: vec![filter("t.points", "contains", json!("1"))],
                ..Default::default()
            };
            let (_, editor, cx) = open_arranged(&session, "Broken", broken, cx);
            editor.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();
            editor.read_with(cx, |editor, cx| {
                assert_eq!(rows_shown(editor).len(), 5, "not a silent zero");
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!()
                };
                assert!(matches!(
                    rows.projection.issues.as_slice(),
                    [studio_ui::projection::Issue::FilterKind { .. }]
                ));
                assert!(rows.projection.issues[0].words().contains("t.points"));
                assert!(!editor.is_dirty(cx), "what was saved is kept as saved");
                assert_eq!(rows.table.kinds[2], studio_ui::projection::Kind::Number);
            });
            // The same answer with a next page: partial though 5 of 5 rows came.
            let paged = {
                let mut answer: Value = serde_json::from_str(&points_answer(5)).unwrap();
                answer["page"] = json!({"next_page_token": "p2"});
                answer.to_string()
            };
            let (session, _) = served(
                cx,
                vec![
                    schema_route(TASKS),
                    ("/queries", catalog()),
                    ("/queries/outstanding_tasks", paged),
                ],
            );
            session.update(cx, |session, cx| session.want_stored_queries(cx));
            cx.run_until_parked();
            let open = studio_settings::Arrangement {
                filters: vec![filter("t.status", "eq", json!("open"))],
                ..Default::default()
            };
            let (_, editor, cx) = open_arranged(&session, "Open", open, cx);
            editor.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert_eq!(rows_shown(editor).len(), 5, "a page is not filtered");
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!()
                };
                assert!(matches!(
                    rows.projection.issues.as_slice(),
                    [studio_ui::projection::Issue::Partial { .. }]
                ));
            });
        }

        // ---- spec 063, inline: the Data table's controls over the held answer ----

        use studio_actions::table::{AddFilter, Cancel, ClearFilters, ConfirmEdit};
        use studio_ui::ds::ColumnCommand;
        use studio_ui::projection::Op;

        /// A stored question's tab, run, with nothing arranged.
        fn plain_tab(
            cx: &mut TestAppContext,
            counted: usize,
        ) -> (
            Entity<QueryEditor>,
            Arc<std::sync::Mutex<Vec<String>>>,
            &mut gpui::VisualTestContext,
        ) {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, asked) = pointed(cx, counted);
            let entry = session.read_with(cx, |s, _| s.stored_query("outstanding_tasks").unwrap());
            let (editor, cx) = cx.add_window_view(move |window, cx| {
                QueryEditor::new_stored(1, session, entry, None, window, cx)
            });
            editor.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();
            (editor, asked, cx)
        }

        /// Writes `text` into the draft's value field.
        fn type_value(
            editor: &Entity<QueryEditor>,
            text: &'static str,
            cx: &mut gpui::VisualTestContext,
        ) {
            editor.update_in(cx, |editor, window, cx| {
                let field = editor.arrange_ui.value.clone().expect("a draft's field");
                field.update(cx, |field, cx| field.set_text(text, window, cx));
            });
        }

        /// The Data table's way of writing a filter, over a stored question's rows: the draft is
        /// a pill on the selected column, a typed operator and value add it, a pill edits in
        /// place, Esc leaves it as it was, and nothing is read again.
        #[gpui::test]
        async fn a_filter_is_written_added_edited_and_dropped_as_in_the_data_table(
            cx: &mut TestAppContext,
        ) {
            let (editor, asked, cx) = plain_tab(cx, 5);
            editor.update_in(cx, |editor, window, cx| {
                // On the selected column; none selected, the first shown.
                editor.add_filter(&AddFilter, window, cx);
                assert_eq!(editor.arrange_ui.draft.as_ref().unwrap().column, "t.slug");
                editor.close_draft(window, cx);
                editor.ws.selected = Some((0, 2));
                editor.add_filter(&AddFilter, window, cx);
                let draft = editor.arrange_ui.draft.as_ref().unwrap();
                assert_eq!((draft.column.as_str(), draft.op), ("t.points", Op::Eq));
                editor.set_draft_op(Op::Ge, window, cx);
            });
            type_value(&editor, "5", cx);
            editor.update_in(cx, |editor, window, cx| {
                editor.confirm_draft(&ConfirmEdit, window, cx);
                assert!(editor.arrange_ui.draft.is_none(), "added, so closed");
                assert_eq!(
                    editor.ws.presentation.in_use().filters,
                    [filter("t.points", "ge", json!("5"))]
                );
                assert_eq!(rows_shown(editor), ["t-1", "t-2", "t-4", "t-5"]);
                // Editing puts the pill's filter back in the draft, and ↵ replaces it where it
                // stood, not after.
                editor.edit_filter(0, window, cx);
                let draft = editor.arrange_ui.draft.as_ref().unwrap();
                assert_eq!(draft.replacing, Some(0));
            });
            type_value(&editor, "8", cx);
            editor.update_in(cx, |editor, window, cx| {
                assert_eq!(
                    editor
                        .arrange_ui
                        .value
                        .as_ref()
                        .map(|f| f.read(cx).text(cx)),
                    Some("8".into())
                );
                // Esc drops the draft and the filter it edited is as it was.
                editor.cancel_draft(&Cancel, window, cx);
                assert!(editor.arrange_ui.draft.is_none());
                assert_eq!(
                    editor.ws.presentation.in_use().filters,
                    [filter("t.points", "ge", json!("5"))]
                );
                editor.edit_filter(0, window, cx);
            });
            type_value(&editor, "8", cx);
            editor.update_in(cx, |editor, window, cx| {
                editor.confirm_draft(&ConfirmEdit, window, cx);
                assert_eq!(
                    editor.ws.presentation.in_use().filters,
                    [filter("t.points", "ge", json!("8"))],
                    "replaced in place"
                );
                assert_eq!(rows_shown(editor), ["t-2", "t-5"]);
                // Clear all, as the table's ⌘⌥⌫.
                editor.clear_filters(&ClearFilters, window, cx);
                assert!(editor.ws.presentation.in_use().filters.is_empty());
                assert_eq!(rows_shown(editor).len(), 5);
            });
            assert_eq!(invoked(&asked, "outstanding_tasks"), 1, "never read again");
        }

        /// A filter is checked as the tab will apply it before it is added: a value that does
        /// not read as the column's kind, an empty one, and an operator the column cannot be
        /// tested with are said in the draft, which stays, and add nothing.
        #[gpui::test]
        async fn a_draft_the_answer_cannot_test_says_why_and_stays(cx: &mut TestAppContext) {
            let (editor, _, cx) = plain_tab(cx, 5);
            editor.update_in(cx, |editor, window, cx| {
                editor.ws.selected = Some((0, 2));
                editor.add_filter(&AddFilter, window, cx);
                // Nothing typed.
                editor.confirm_draft(&ConfirmEdit, window, cx);
                let error = editor.arrange_ui.draft.as_ref().unwrap().error.clone();
                assert!(error.unwrap().contains("Give a value"));
            });
            type_value(&editor, "lots", cx);
            editor.update_in(cx, |editor, window, cx| {
                editor.confirm_draft(&ConfirmEdit, window, cx);
                let draft = editor.arrange_ui.draft.as_ref().expect("stays");
                assert_eq!(draft.error.as_deref(), Some("The value is not a number."));
                // Typing again takes the complaint back.
            });
            type_value(&editor, "1", cx);
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.arrange_ui.draft.as_ref().unwrap().error.is_none());
                // "contains" cannot test numbers.
                editor.set_draft_op(Op::Contains, window, cx);
                editor.confirm_draft(&ConfirmEdit, window, cx);
                let error = editor.arrange_ui.draft.as_ref().unwrap().error.clone();
                assert!(error.unwrap().contains("holds numbers"));
                assert!(
                    editor.ws.presentation.in_use().filters.is_empty(),
                    "nothing was added"
                );
                // A test with no value needs none.
                editor.set_draft_op(Op::IsNotEmpty, window, cx);
                assert!(
                    editor.draft_takes_keys(window, cx),
                    "no field: the results take ↵"
                );
                editor.confirm_draft(&ConfirmEdit, window, cx);
                assert_eq!(editor.ws.presentation.in_use().filters.len(), 1);
                assert_eq!(rows_shown(editor).len(), 5);
            });
        }

        /// The keys are the table's: ⌘F opens a draft, the value field takes what is typed, ↵
        /// adds the filter and Esc drops a draft, and the results' own keys wait meanwhile.
        #[gpui::test]
        async fn the_tables_filter_keys_work_in_the_results(cx: &mut TestAppContext) {
            let (editor, _, cx) = plain_tab(cx, 5);
            cx.update(|_, cx| {
                cx.bind_keys([
                    // As the keymap lists them: the more specific context last.
                    gpui::KeyBinding::new("enter", OpenRowNode, Some("QueryResults")),
                    gpui::KeyBinding::new("enter", ConfirmEdit, Some("QueryResults && editing")),
                    gpui::KeyBinding::new("escape", Cancel, Some("QueryResults && editing")),
                ]);
            });
            editor.update_in(cx, |editor, window, cx| {
                editor.ws.selected = Some((0, 3));
                window.focus(&editor.results_focus, cx);
                editor.add_filter(&AddFilter, window, cx);
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                assert!(
                    editor.draft_takes_keys(window, cx),
                    "the field has the keyboard"
                );
            });
            cx.simulate_input("done");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                let text = editor
                    .arrange_ui
                    .value
                    .as_ref()
                    .map(|f| f.read(cx).text(cx));
                let error = editor.arrange_ui.draft.as_ref().map(|d| d.error.clone());
                assert!(editor.arrange_ui.draft.is_none(), "{text:?} {error:?}");
                assert_eq!(
                    editor.ws.presentation.in_use().filters,
                    [filter("t.status", "eq", json!("done"))]
                );
                assert_eq!(rows_shown(editor), ["t-2"]);
                assert!(!editor.draft_takes_keys(window, cx));
                editor.add_filter(&AddFilter, window, cx);
            });
            cx.simulate_keystrokes("escape");
            editor.read_with(cx, |editor, _| {
                assert!(editor.arrange_ui.draft.is_none(), "Esc dropped it");
                assert_eq!(
                    editor.ws.presentation.in_use().filters.len(),
                    1,
                    "and left the filter"
                );
            });
        }

        /// A header orders, as the table's: a click cycles ascending, descending, none; the
        /// column menu's entries set it; rows with no value come last; selection and copying
        /// keep the answer's own cells.
        #[gpui::test]
        async fn a_headers_click_and_menu_order_group_and_filter_by_its_column(
            cx: &mut TestAppContext,
        ) {
            let (editor, asked, cx) = plain_tab(cx, 5);
            editor.update_in(cx, |editor, window, cx| {
                let order = |editor: &QueryEditor| rows_shown(editor);
                editor.run_column_command("t.points", ColumnCommand::CycleSort, window, cx);
                assert_eq!(order(editor), ["t-3", "t-1", "t-4", "t-5", "t-2"]);
                editor.run_column_command("t.points", ColumnCommand::CycleSort, window, cx);
                assert_eq!(order(editor), ["t-2", "t-5", "t-1", "t-4", "t-3"]);
                editor.run_column_command("t.points", ColumnCommand::CycleSort, window, cx);
                assert_eq!(order(editor), ["t-1", "t-2", "t-3", "t-4", "t-5"]);
                assert!(editor.ws.presentation.in_use().sort.is_none());
                // Another column's click starts at ascending; the menu sets a direction.
                editor.run_column_command("t.title", ColumnCommand::CycleSort, window, cx);
                assert_eq!(order(editor), ["t-5", "t-2", "t-3", "t-1", "t-4"]);
                editor.run_column_command("t.title", ColumnCommand::Sort(true), window, cx);
                assert_eq!(order(editor), ["t-4", "t-1", "t-3", "t-2", "t-5"]);
                // Group by the column, and stop.
                editor.run_column_command("t.status", ColumnCommand::Group(true), window, cx);
                assert_eq!(
                    editor.ws.presentation.in_use().group_by.as_deref(),
                    Some("t.status")
                );
                editor.run_column_command("t.status", ColumnCommand::Group(false), window, cx);
                assert_eq!(editor.ws.presentation.in_use().group_by, None);
                // "Filter…" writes a draft on the column.
                editor.run_column_command("t.status", ColumnCommand::Filter, window, cx);
                assert_eq!(editor.arrange_ui.draft.as_ref().unwrap().column, "t.status");
            });
            assert_eq!(invoked(&asked, "outstanding_tasks"), 1, "never read again");
        }

        /// Columns move, hide and come back as in the table, with the same two lists: a menu step
        /// walks the shown ones, a drop puts a column in another's place, the last shown column
        /// stays, "Show all" undoes it, and a name the answer lacks is kept as saved.
        #[gpui::test]
        async fn columns_move_hide_and_show_all_as_in_the_data_table(cx: &mut TestAppContext) {
            let (editor, _, cx) = plain_tab(cx, 5);
            editor.update_in(cx, |editor, window, cx| {
                {
                    let mut arrangement = editor.arrangement_in_use();
                    arrangement.order = vec!["gone".into()];
                    editor.ws.arrange(arrangement);
                }
                editor.run_column_command("t.title", ColumnCommand::Hide, window, cx);
                assert_eq!(columns_shown(editor), ["t.slug", "t.points", "t.status"]);
                editor.run_column_command("t.slug", ColumnCommand::Move(1), window, cx);
                assert_eq!(columns_shown(editor), ["t.points", "t.slug", "t.status"]);
                assert!(
                    editor
                        .ws
                        .presentation
                        .in_use()
                        .order
                        .contains(&"gone".to_owned()),
                    "a name the answer lacks stays where it was saved"
                );
                editor.run_column_command(
                    "t.status",
                    ColumnCommand::MoveOnto {
                        dragged: "t.points".into(),
                    },
                    window,
                    cx,
                );
                assert_eq!(columns_shown(editor), ["t.slug", "t.status", "t.points"]);
                // Hide all but one: the last stays.
                for name in ["t.slug", "t.status"] {
                    editor.run_column_command(name, ColumnCommand::Hide, window, cx);
                }
                editor.run_column_command("t.points", ColumnCommand::Hide, window, cx);
                assert_eq!(
                    columns_shown(editor),
                    ["t.points"],
                    "the last one shown stays"
                );
                editor.run_column_command("t.points", ColumnCommand::ShowAll, window, cx);
                assert_eq!(
                    columns_shown(editor),
                    ["t.slug", "t.title", "t.points", "t.status"]
                );
                assert!(
                    editor.ws.presentation.in_use().hidden.is_empty()
                        && editor.ws.presentation.in_use().order.is_empty()
                );
            });
        }

        /// A partial answer (a page, a cut, fewer rows than the server counted) keeps its columns
        /// but takes no filter, order or grouping, by any path: the chips, the key, the headers
        /// and their menu, the draft. Each says why, and what it holds is left as it was.
        #[gpui::test]
        async fn a_partial_answer_refuses_filters_order_and_groups_by_every_path(
            cx: &mut TestAppContext,
        ) {
            let (editor, asked, cx) = plain_tab(cx, 12);
            editor.update_in(cx, |editor, window, cx| {
                let why = editor.rows_limit().expect("a partial answer says why");
                assert!(why.contains("5 of 12 rows"), "{why}");
                assert!(
                    why.contains("cannot be filtered, sorted or grouped"),
                    "{why}"
                );
                assert!(why.contains("Columns can still"), "{why}");
                // The key, the chip's own call, a column's menu and its header.
                editor.ws.selected = Some((0, 2));
                editor.add_filter(&AddFilter, window, cx);
                for command in [
                    ColumnCommand::Filter,
                    ColumnCommand::CycleSort,
                    ColumnCommand::Sort(false),
                    ColumnCommand::Sort(true),
                    ColumnCommand::Group(true),
                ] {
                    editor.run_column_command("t.points", command, window, cx);
                }
                editor.set_sort(Some(("t.points".into(), false)), cx);
                editor.cycle_sort("t.points".into(), cx);
                editor.set_group(Some("t.status".into()), cx);
                editor.start_filter_on("t.points".into(), window, cx);
                assert!(editor.arrange_ui.draft.is_none(), "no draft opens");
                assert!(
                    editor.ws.presentation.in_use().is_plain(),
                    "nothing was set"
                );
                assert_eq!(rows_shown(editor).len(), 5);
                // The menu leaves out what it cannot do, and the header does not order.
                let menu = editor.header_spec("t.points").unwrap();
                assert_eq!((menu.sort, menu.group, menu.filter), (None, None, false));
                assert!(menu.moves.is_some() && menu.hide.is_some());
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!()
                };
                let (header, _) = editor.column_header(rows, 0, 100., cx).unwrap();
                assert!(!header.sortable);
                // Columns still apply.
                editor.run_column_command("t.title", ColumnCommand::Hide, window, cx);
                editor.run_column_command("t.slug", ColumnCommand::Move(1), window, cx);
                assert_eq!(columns_shown(editor), ["t.points", "t.slug", "t.status"]);
            });
            assert_eq!(invoked(&asked, "outstanding_tasks"), 1, "never read again");
        }

        /// What a view saved before the answer turned partial is kept as saved, shown unapplied
        /// and said so; it can be taken off one piece at a time or all at once, which no
        /// control on a partial answer can put back until every row is read.
        #[gpui::test]
        async fn saved_filters_on_a_partial_answer_stay_unapplied_and_can_be_cleared(
            cx: &mut TestAppContext,
        ) {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, asked) = pointed(cx, 12);
            let saved = studio_settings::Arrangement {
                filters: vec![
                    filter("t.status", "eq", json!("open")),
                    filter("t.points", "ge", json!("5")),
                ],
                sort: Some(studio_settings::SavedSort {
                    property: "t.points".into(),
                    descending: true,
                }),
                group_by: Some("t.status".into()),
                hidden: vec!["t.title".into()],
                ..Default::default()
            };
            let (_, editor, cx) = open_arranged(&session, "Open", saved.clone(), cx);
            editor.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                // Not applied, and nothing lost: the rows as read, the columns as arranged, the
                // view as saved (not changed), the reason up front.
                assert_eq!(rows_shown(editor), ["t-1", "t-2", "t-3", "t-4", "t-5"]);
                assert_eq!(columns_shown(editor), ["t.slug", "t.points", "t.status"]);
                assert!(editor.ws.presentation.in_use().same_as(&saved));
                assert!(!editor.is_dirty(cx));
                assert!(editor.rows_limit().is_some());
                // A saved filter cannot be edited, but goes with its ×.
                editor.edit_filter(0, window, cx);
                assert!(editor.arrange_ui.draft.is_none());
                editor.remove_filter(0, cx);
                assert_eq!(editor.ws.presentation.in_use().filters.len(), 1);
                assert!(
                    editor.is_dirty(cx),
                    "taking one off is a change to the view"
                );
                // The order and the grouping come off, and cannot go back on.
                editor.set_sort(None, cx);
                editor.set_group(None, cx);
                assert!(
                    editor.ws.presentation.in_use().sort.is_none()
                        && editor.ws.presentation.in_use().group_by.is_none()
                );
                editor.set_sort(Some(("t.points".into(), true)), cx);
                assert!(
                    editor.ws.presentation.in_use().sort.is_none(),
                    "not put back"
                );
                editor.clear_filters(&ClearFilters, window, cx);
                assert!(editor.ws.presentation.in_use().filters.is_empty());
                // Reset shows everything, and Revert brings the view back as saved.
                editor.reset_arrangement(&ResetArrangement, window, cx);
                assert!(editor.ws.presentation.in_use().is_plain());
                editor.revert_view(window, cx);
                assert!(editor.ws.presentation.in_use().same_as(&saved));
            });
            assert_eq!(invoked(&asked, "outstanding_tasks"), 1, "never read again");
        }

        /// A draft left open while the answer turns partial (the question read again as a page)
        /// adds nothing: it says why and stays to be dropped.
        #[gpui::test]
        async fn a_draft_open_as_the_answer_turns_partial_adds_nothing(cx: &mut TestAppContext) {
            let (editor, _, cx) = plain_tab(cx, 5);
            editor.update_in(cx, |editor, window, cx| {
                editor.ws.selected = Some((0, 3));
                editor.add_filter(&AddFilter, window, cx);
                assert!(editor.arrange_ui.draft.is_some());
                let Output::Rows(rows) = &mut editor.ws.output else {
                    panic!()
                };
                rows.whole = Whole::No { of: Some(12) };
            });
            type_value(&editor, "open", cx);
            editor.update_in(cx, |editor, window, cx| {
                editor.confirm_draft(&ConfirmEdit, window, cx);
                assert!(editor.ws.presentation.in_use().filters.is_empty());
                let error = editor.arrange_ui.draft.as_ref().unwrap().error.clone();
                assert!(error.unwrap().contains("5 of 12 rows"));
                editor.cancel_draft(&Cancel, window, cx);
                assert!(editor.arrange_ui.draft.is_none());
            });
        }

        /// The chips leave their labels out in a narrow bar, as the table's do, and keep them
        /// until the bar has been measured.
        #[gpui::test]
        async fn the_chips_are_icons_in_a_narrow_bar(cx: &mut TestAppContext) {
            let (editor, _, cx) = plain_tab(cx, 5);
            editor.read_with(cx, |editor, _| {
                assert!(!editor.arrange_compact() || editor.arrange_ui.width.get() > 0.);
            });
            editor.update(cx, |editor, _| {
                editor.arrange_ui.width.set(0.);
                assert!(!editor.arrange_compact(), "not before it is measured");
                editor.arrange_ui.width.set(500.);
                assert!(editor.arrange_compact());
                editor.arrange_ui.width.set(1100.);
                assert!(!editor.arrange_compact());
            });
        }

        // ---- spec 065: every read with rows is a view of its answer ----

        const NAMES: &str = "query all() {\n  match { $p: Person }\n  return { $p.slug, $p.name }\n}\n\
                             query other() {\n  match { $p: Person }\n  return { $p.slug }\n}\n";

        /// The answer of `all`: three people.
        fn names_answer() -> ReadOutput {
            serde_json::from_value(json!({
                "query_name": "all",
                "target": {"branch": "main"},
                "row_count": 3,
                "columns": ["p.slug", "p.name"],
                "rows": [
                    {"p.slug": "a", "p.name": "Ada"},
                    {"p.slug": "b", "p.name": "Zoe"},
                    {"p.slug": "c", "p.name": "Max"},
                ],
                "graph_commit_id": "c1",
            }))
            .unwrap()
        }

        /// A scratch tab holding [`NAMES`], whose `all` was run: its answer shown, as a run
        /// shows it.
        fn scratch_with_answer(
            cx: &mut TestAppContext,
        ) -> (Entity<QueryEditor>, &mut gpui::VisualTestContext) {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, _) = served(cx, vec![schema_route(PEOPLE)]);
            cx.run_until_parked();
            let (editor, cx) = cx.add_window_view(move |window, cx| {
                QueryEditor::with_text(1, session, NAMES, window, cx)
            });
            cx.executor().advance_clock(CHECK_DELAY * 2);
            cx.run_until_parked();
            editor.update_in(cx, |editor, _, cx| {
                editor.cursor = 0;
                let prepared = editor.prepare(false, cx).expect("all is prepared");
                editor.show_read(
                    prepared,
                    ReadAt::Branch("main".into()),
                    Answer::of(Ok(names_answer()), None, None, false),
                    Duration::ZERO,
                );
            });
            (editor, cx)
        }

        /// A read written in a scratch tab, with no file and no catalog, is arranged as the
        /// Data table's controls arrange a table, and the answer it holds does not change.
        #[gpui::test]
        async fn a_scratch_reads_answer_is_arranged_like_a_stored_ones(cx: &mut TestAppContext) {
            let (editor, cx) = scratch_with_answer(cx);
            editor.update(cx, |editor, cx| {
                assert!(editor.can_arrange(), "a scratch read's answer arranges");
                editor.set_arrangement(
                    studio_settings::Arrangement {
                        sort: Some(studio_settings::SavedSort {
                            property: "p.name".into(),
                            descending: true,
                        }),
                        hidden: vec!["p.slug".into()],
                        ..Default::default()
                    },
                    cx,
                );
                assert_eq!(rows_shown(editor), ["b", "c", "a"], "by name, last first");
                assert_eq!(columns_shown(editor), ["p.name"]);
                let Output::Rows(rows) = &editor.ws.output else {
                    panic!()
                };
                assert_eq!(rows.table.rows[0][1], json!("Ada"), "the answer is as read");
            });
            // Another query's answer starts plain: an arrangement is of the query it was made for.
            editor.update_in(cx, |editor, _, cx| {
                editor.cursor = NAMES.find("query other").unwrap();
                let prepared = editor.prepare(false, cx).expect("other is prepared");
                assert_eq!(prepared.name.as_deref(), Some("other"));
                let output: ReadOutput = serde_json::from_value(json!({
                    "query_name": "other", "target": {"branch": "main"}, "row_count": 1,
                    "columns": ["p.slug"], "rows": [{"p.slug": "a"}], "graph_commit_id": "c1",
                }))
                .unwrap();
                editor.show_read(
                    prepared,
                    ReadAt::Branch("main".into()),
                    Answer::of(Ok(output), None, None, false),
                    Duration::ZERO,
                );
                assert!(
                    editor.ws.presentation.in_use().is_plain(),
                    "another query, plain"
                );
                assert_eq!(columns_shown(editor), ["p.slug"]);
            });
        }

        /// A scratch tab's read is saved as a view with no file: the view holds that one
        /// declaration as the answer ran, not the editor's other text; the tab becomes the view,
        /// is not changed by it, and its mode is the view's.
        #[gpui::test]
        async fn a_scratch_read_is_saved_as_a_view_without_a_file(cx: &mut TestAppContext) {
            let (editor, cx) = scratch_with_answer(cx);
            let (query, graph) = editor.update(cx, |editor, cx| {
                editor.set_arrangement(
                    studio_settings::Arrangement {
                        hidden: vec!["p.slug".into()],
                        order: vec!["p.name".into(), "p.slug".into()],
                        ..Default::default()
                    },
                    cx,
                );
                (
                    editor.source_to_keep(cx).expect("a read is kept"),
                    editor.session.read(cx).overrides_key(),
                )
            });
            assert_eq!(query.name, "all");
            let studio_settings::ViewSource::Inline(held) = &query.source else {
                panic!("a scratch read is held by the view: {:?}", query.source)
            };
            assert!(held.contains("query all"), "{held}");
            assert!(!held.contains("other"), "nothing the editor holds besides");
            let id = cx.update(|_, cx| {
                let (mut id, arrangement) = (None, editor.read(cx).arrangement_in_use());
                studio_settings::update(cx, |settings| {
                    id = settings.save_arranged_view(&graph, "Names", query.clone(), arrangement)
                });
                id.expect("saved")
            });
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.file_view.is_none());
                editor.become_view(id.clone(), window, cx);
                assert_eq!(editor.tab_title(cx).as_ref(), "Names");
                assert_eq!(
                    Item::dedupe_key(editor, cx).unwrap().to_string(),
                    view_key(&id, None)
                );
                assert_eq!(
                    Item::view_family(editor, cx).unwrap().to_string(),
                    view_key(&id, None),
                    "a mode chosen here is the view's"
                );
                assert!(!editor.view_changed(cx), "it shows the view as saved");
                assert_eq!(editor.serialize(cx).unwrap().data["view"], json!(id));
                // Arranged again: the view is changed, and Revert brings back what was saved.
                editor.set_arrangement(studio_settings::Arrangement::default(), cx);
                assert!(editor.view_changed(cx));
            });
            editor.update_in(cx, |editor, window, cx| {
                editor.revert_view(window, cx);
                assert!(!editor.view_changed(cx));
                assert_eq!(columns_shown(editor), ["p.name"]);
            });
            // Save as a view of a duplicate keeps it a view of its own.
            cx.update(|_, cx| {
                studio_settings::update(cx, |settings| {
                    settings.duplicate_view(&graph, &id);
                });
                let views = studio_settings::StudioSettings::get(cx).graph_views(&graph);
                assert_eq!(views.len(), 2);
                assert_eq!(views[0].query, views[1].query);
                assert_eq!(views[0].arrangement(), views[1].arrangement());
            });
        }

        /// What a view keeps is the answer shown, never the editor, the cursor or the values it
        /// holds since, and never a write.
        #[gpui::test]
        async fn a_view_keeps_the_answer_shown_not_what_the_tab_holds_since(
            cx: &mut TestAppContext,
        ) {
            let (editor, cx) = scratch_with_answer(cx);
            // The cursor went to another query: the answer shown is of `all`.
            editor.update(cx, |editor, cx| {
                editor.cursor = NAMES.find("query other").unwrap();
                let why = editor.source_to_keep(cx).expect_err("not what is shown");
                assert!(why.contains("Run it again"), "{why}");
                editor.cursor = 0;
                assert!(editor.source_to_keep(cx).is_ok());
            });
            // The text of the query was edited since it ran.
            editor.update_in(cx, |editor, window, cx| {
                let edited = NAMES.replace("$p.name }", "$p.name, $p.slug as again }");
                editor.set_text(&edited, window, cx);
                editor.cursor = 0;
                let why = editor.source_to_keep(cx).expect_err("edited since");
                assert!(why.contains("Run it again"), "{why}");
            });
            // A write is no view's source.
            editor.update_in(cx, |editor, window, cx| {
                editor.set_text(
                    "query add() { insert Person { slug: \"z\", name: \"Z\" } }\n",
                    window,
                    cx,
                );
                editor.ws.output = Output::Empty;
                editor.cursor = 0;
                let why = editor.source_to_keep(cx).expect_err("a write");
                assert!(
                    why.contains("only reads") || why.contains("changes data"),
                    "{why}"
                );
            });
        }

        /// A file's query is a view by its file only when the file is saved: a dirty file
        /// would be run as it is not, so saving says to save the file first.
        #[gpui::test]
        async fn a_dirty_files_query_is_kept_only_once_the_file_is_saved(cx: &mut TestAppContext) {
            let (editor, cx) = scratch_with_answer(cx);
            let dir = scratch("dirty-view");
            let path = dir.join("names.gq");
            std::fs::write(&path, NAMES).unwrap();
            editor.update(cx, |editor, cx| {
                editor.set_file(path.clone(), Some(NAMES.to_owned()), cx);
                let kept = editor.source_to_keep(cx).expect("a saved file's query");
                assert_eq!(
                    kept.source,
                    studio_settings::ViewSource::File(path.to_string_lossy().into_owned()),
                    "the file holds the text"
                );
                editor.unsaved = true;
                let why = editor
                    .source_to_keep(cx)
                    .expect_err("the file is not saved");
                assert!(why.contains("Save the file first"), "{why}");
            });
            std::fs::remove_dir_all(&dir).ok();
        }

        /// Opening a saved view of a scratch read runs only a read: one that was edited by hand
        /// into a write, a second query or a statement runs nothing and says why; a read runs,
        /// arranged as saved.
        #[gpui::test]
        async fn a_scratch_view_is_checked_to_be_one_read_before_it_runs(cx: &mut TestAppContext) {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, asked) = served(cx, vec![schema_route(PEOPLE)]);
            cx.run_until_parked();
            let graph = session.read_with(cx, |s, _| s.overrides_key());
            let save = |cx: &mut TestAppContext, name: &str, text: &str| {
                let query = studio_settings::ViewQuery::inline(text, "all");
                let arrangement = studio_settings::Arrangement {
                    hidden: vec!["p.slug".into()],
                    ..Default::default()
                };
                let graph = graph.clone();
                cx.update(|cx| {
                    let mut id = None;
                    studio_settings::update(cx, |settings| {
                        id = settings.save_arranged_view(&graph, name, query, arrangement)
                    });
                    id.expect("saved")
                })
            };
            let read = "query all() { match { $p: Person } return { $p.slug, $p.name } }\n";
            let cases = [
                ("A read", read, true),
                (
                    "A write",
                    "query all() { insert Person { slug: \"z\", name: \"Z\" } }\n",
                    false,
                ),
                (
                    "Two",
                    "query all() { match { $p: Person } return { $p.slug } }\nquery b() { match { $p: Person } return { $p.slug } }\n",
                    false,
                ),
                ("A load", "load csv \"x.csv\" into Person\n", false),
            ];
            for (name, text, runs) in cases {
                let id = save(cx, name, text);
                let session = session.clone();
                let (editor, vcx) = cx.add_window_view(move |window, cx| {
                    QueryEditor::with_text(1, session, text, window, cx)
                });
                editor.update_in(vcx, |editor, window, cx| {
                    editor
                        .show_view(id.clone(), "all".into(), Map::new(), true, window, cx)
                        .unwrap();
                    assert_eq!(
                        editor.ws.presentation.in_use().hidden,
                        ["p.slug"],
                        "{name}: arranged as saved"
                    );
                });
                vcx.executor().advance_clock(CHECK_DELAY * 2);
                vcx.run_until_parked();
                editor.update(vcx, |editor, _| {
                    let ran = editor.last_runs.contains_key("all");
                    assert_eq!(ran, runs, "{name}");
                    if !runs {
                        assert!(editor.pending_write.is_none(), "{name}: no confirm bar");
                        assert!(matches!(editor.ws.output, Output::Empty), "{name}");
                    }
                });
            }
            assert!(
                !asked.lock().unwrap().iter().any(|r| r.contains("/mutate")),
                "nothing wrote"
            );
        }

        /// A result with no node column stays a table in a scratch tab: the other modes are in
        /// the strip, off, and say why.
        #[gpui::test]
        async fn a_scratch_answer_without_nodes_stays_a_table(cx: &mut TestAppContext) {
            use studio_actions::ViewKind;
            let (editor, cx) = scratch_with_answer(cx);
            editor.read_with(cx, |editor, cx| {
                let links = Item::views(editor, cx);
                assert_eq!(links.len(), 3, "the strip is there");
                assert!(links[0].current);
                assert!(links[1..].iter().all(|link| link.disabled.is_some()));
                assert!(Item::view_action(editor, ViewKind::Tree, cx).is_none());
            });
        }

        /// A saved view of a scratch read round-trips through the settings as it was written.
        #[gpui::test]
        async fn a_scratch_view_is_restored_with_its_tab(cx: &mut TestAppContext) {
            let (editor, cx) = scratch_with_answer(cx);
            let (id, saved) = {
                let graph = editor.read_with(cx, |e, cx| e.session.read(cx).overrides_key());
                let query = editor.read_with(cx, |e, cx| e.source_to_keep(cx).unwrap());
                let id = cx.update(|_, cx| {
                    let mut id = None;
                    studio_settings::update(cx, |s| {
                        id = s.save_query_view(&graph, "Roundtrip", query.clone())
                    });
                    id.unwrap()
                });
                (id, query)
            };
            let json = serde_json::to_value(&saved).unwrap();
            assert!(json.get("file").is_none() && json.get("stored").is_none());
            assert!(json["text"].as_str().unwrap().contains("query all"));
            let back: studio_settings::ViewQuery = serde_json::from_value(json).unwrap();
            assert_eq!(back, saved);
            editor.update_in(cx, |editor, window, cx| {
                editor.become_view(id.clone(), window, cx);
                let data = editor.serialize(cx).unwrap().data;
                assert_eq!(data["view"], json!(id));
                assert!(data["path"].is_null(), "no file");
                assert_eq!(data["text"], json!(NAMES), "the draft as it was left");
            });
        }

        /// What the file tests below share: a file of two queries, three saved views (A and B of
        /// it, C of another file), and a window with a graph open, as the app opens one.
        struct Files {
            window: gpui::WindowHandle<studio_workspace::Workspace>,
            asked: Arc<std::sync::Mutex<Vec<String>>>,
            path: std::path::PathBuf,
            dir: std::path::PathBuf,
            text: &'static str,
            a: String,
            b: String,
            elsewhere: String,
            arranged_a: studio_settings::Arrangement,
            arranged_b: studio_settings::Arrangement,
            session: Entity<GraphSession>,
        }

        const TWO_QUERY_FILE: &str = "query all() { match { $p: Person } return { $p.slug, $p.name } }\n\
             query named($name: String) { match { $p: Person { name: $name } } \
             return { $p.slug, $p.name } }\n";

        fn files(cx: &mut TestAppContext, name: &str) -> Files {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
                crate::init(cx);
            });
            let rows = json!({
                "query_name": "all",
                "target": {"branch": "main"},
                "row_count": 3,
                "columns": ["p.slug", "p.name"],
                "rows": [
                    {"p.slug": "a", "p.name": "Ada"},
                    {"p.slug": "b", "p.name": "Zoe"},
                    {"p.slug": "c", "p.name": "Max"},
                ],
                "graph_commit_id": "c1",
            });
            let (session, asked) =
                served(cx, vec![schema_route(PEOPLE), ("/query", rows.to_string())]);
            cx.run_until_parked();
            let dir = scratch(name);
            let path = dir.join("people.gq");
            let other = dir.join("other.gq");
            std::fs::write(&path, TWO_QUERY_FILE).unwrap();
            let graph = session.read_with(cx, |session, _| session.overrides_key());
            let file = path.to_string_lossy().into_owned();
            let mut ada = Map::new();
            ada.insert("name".into(), json!("Ada"));
            let arranged_a = studio_settings::Arrangement {
                hidden: vec!["p.slug".into()],
                ..Default::default()
            };
            let arranged_b = studio_settings::Arrangement {
                sort: Some(studio_settings::SavedSort {
                    property: "p.name".into(),
                    descending: true,
                }),
                ..Default::default()
            };
            let (a, b, elsewhere) = cx.update(|cx| {
                let mut ids = Vec::new();
                studio_settings::update(cx, |settings| {
                    for (name, query, arrangement) in [
                        (
                            "A",
                            studio_settings::ViewQuery::file(file.clone(), "all"),
                            arranged_a.clone(),
                        ),
                        (
                            "B",
                            studio_settings::ViewQuery::file(file.clone(), "named")
                                .with_params(ada.clone()),
                            arranged_b.clone(),
                        ),
                        (
                            "C",
                            studio_settings::ViewQuery::file(
                                other.to_string_lossy().into_owned(),
                                "all",
                            ),
                            Default::default(),
                        ),
                    ] {
                        ids.push(
                            settings
                                .save_arranged_view(&graph, name, query, arrangement)
                                .expect("saved"),
                        );
                    }
                });
                let c = ids.pop().unwrap();
                let b = ids.pop().unwrap();
                (ids.pop().unwrap(), b, c)
            });
            let opened = session.clone();
            let window = cx.add_window(move |window, cx| {
                let mut workspace = studio_workspace::Workspace::new(window, cx);
                workspace.start_with_no_saved_tabs();
                workspace.set_session(opened, window, cx);
                workspace
            });
            Files {
                window,
                asked,
                path,
                dir,
                text: TWO_QUERY_FILE,
                a,
                b,
                elsewhere,
                arranged_a,
                arranged_b,
                session,
            }
        }

        impl Files {
            /// Dispatches `OpenQueryFile` as the sidebar and the Queries panel do, and lets the
            /// file be read and checked, and what was asked for run.
            fn open(&self, view: Option<&str>, run: bool, cx: &mut TestAppContext) {
                let open = studio_actions::graph::OpenQueryFile {
                    path: Some(self.path.to_string_lossy().into_owned()),
                    view: view.map(str::to_owned),
                    preview: false,
                    run,
                };
                self.window
                    .update(cx, |_, window, cx| {
                        window.dispatch_action(Box::new(open), cx)
                    })
                    .unwrap();
                self.settle(cx);
            }

            fn settle(&self, cx: &mut TestAppContext) {
                for _ in 0..3 {
                    cx.run_until_parked();
                    cx.executor().advance_clock(CHECK_DELAY * 2);
                }
                cx.run_until_parked();
                // Drawn, so the next action finds the tab that took the keyboard.
                self.window
                    .update(cx, |_, window, _| window.refresh())
                    .unwrap();
                cx.run_until_parked();
            }

            /// The tabs, by key, as the window holds them.
            fn keys(&self, cx: &mut TestAppContext) -> Vec<String> {
                self.window
                    .update(cx, |workspace, _, cx| {
                        workspace
                            .items()
                            .iter()
                            .filter_map(|tab| tab.dedupe_key(cx))
                            .map(|key| key.to_string())
                            .collect()
                    })
                    .unwrap()
            }

            /// The query tab held under `key`.
            fn tab(&self, key: &str, cx: &mut TestAppContext) -> Entity<QueryEditor> {
                self.window
                    .update(cx, |workspace, _, cx| {
                        workspace
                            .items()
                            .iter()
                            .find(|tab| tab.dedupe_key(cx).as_deref() == Some(key))
                            .unwrap_or_else(|| panic!("no tab {key}"))
                            .to_any()
                            .downcast::<QueryEditor>()
                            .unwrap()
                    })
                    .unwrap()
            }

            /// Does `change` to `tab` in the window, as an action of the person would.
            fn with<R>(
                &self,
                tab: &Entity<QueryEditor>,
                cx: &mut TestAppContext,
                change: impl FnOnce(&mut QueryEditor, &mut Window, &mut Context<QueryEditor>) -> R,
            ) -> R {
                self.window
                    .update(cx, |_, window, cx| {
                        tab.update(cx, |tab, cx| change(tab, window, cx))
                    })
                    .unwrap()
            }

            fn reads(&self) -> usize {
                self.asked
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|line| line.ends_with("/query"))
                    .count()
            }
        }

        /// Several saved views of one file are several tabs at once (spec 066), each keyed by its
        /// view, beside the file's own tab, each with its own answer, arrangement and edits. A
        /// click only looks; a double click reads once; opening a view again shows the tab open;
        /// a view of another file is not opened here. A restart brings every one back as it was,
        /// none run.
        #[gpui::test]
        async fn several_views_of_one_file_open_together_beside_the_file(cx: &mut TestAppContext) {
            let files = files(cx, "views-of-a-file");
            files.open(None, false, cx);
            // What the session reads on its own, before any tab runs a view.
            let base = files.reads();
            files.open(Some(&files.a.clone()), true, cx);
            files.open(Some(&files.b.clone()), true, cx);
            let (file_key, a_key, b_key) = (
                file_key(&files.path),
                view_key(&files.a, None),
                view_key(&files.b, None),
            );
            let toasts = files
                .window
                .update(cx, |workspace, _, _| workspace.toast_messages())
                .unwrap();
            assert_eq!(
                files.keys(cx),
                vec![file_key.clone(), a_key.clone(), b_key.clone()],
                "{toasts:?}"
            );
            assert_eq!(
                files.reads() - base,
                2,
                "each view read once, the file none"
            );
            // Opening a view again shows its tab; nothing is opened or read.
            files.open(Some(&files.a.clone()), false, cx);
            assert_eq!(files.keys(cx).len(), 3);
            assert_eq!(files.reads() - base, 2);

            let (file, a, b) = (
                files.tab(&file_key, cx),
                files.tab(&a_key, cx),
                files.tab(&b_key, cx),
            );
            file.read_with(cx, |file, cx| {
                assert!(file.file_view.is_none(), "the file is the file's");
                assert!(matches!(file.ws.output, Output::Empty), "and ran nothing");
                assert!(!file.data_first());
                assert_eq!(file.tab_title(cx).as_ref(), "people");
            });
            a.read_with(cx, |a, cx| {
                assert_eq!(a.tab_title(cx).as_ref(), "A");
                assert!(a.data_first(), "the answer first");
                assert!(matches!(a.ws.output, Output::Rows(_)));
                assert_eq!(*a.ws.presentation.in_use(), files.arranged_a);
                assert_eq!(a.params.len(), 0, "all() takes none");
            });
            b.read_with(cx, |b, cx| {
                assert_eq!(b.tab_title(cx).as_ref(), "B");
                assert!(matches!(b.ws.output, Output::Rows(_)));
                assert_eq!(*b.ws.presentation.in_use(), files.arranged_b);
                assert_eq!(b.params["name"].read(cx).text(cx), "Ada");
            });

            // A's layout and selection are A's: arranging it further, and selecting in it, move
            // nothing of B's, and mark only A changed.
            files.with(&a, cx, |a, _, cx| {
                let mut more = a.arrangement_in_use();
                more.order = vec!["p.name".into(), "p.slug".into()];
                a.set_arrangement(more, cx);
                a.ws.select(1, 1);
            });
            a.read_with(cx, |a, cx| assert!(a.view_changed(cx) && a.is_dirty(cx)));
            b.read_with(cx, |b, cx| {
                assert!(!b.view_changed(cx) && !b.is_dirty(cx));
                assert_eq!(*b.ws.presentation.in_use(), files.arranged_b);
                assert!(b.ws.selected.is_none());
            });
            file.read_with(cx, |file, cx| assert!(!file.is_dirty(cx)));
            // Unsaved edits are a tab's own too: the text B holds is not A's.
            files.with(&a, cx, |a, window, cx| {
                a.set_text(
                    "query all() { match { $p: Person } return { $p.slug } }\n",
                    window,
                    cx,
                )
            });
            b.read_with(cx, |b, cx| {
                assert!(b.editor.read(cx).text(cx).contains("named"));
            });

            // The person puts A back, so every tab can be closed without a question.
            files.with(&a, cx, |a, window, cx| {
                a.set_text(TWO_QUERY_FILE, window, cx);
                a.revert_view(window, cx);
            });
            files.settle(cx);
            a.read_with(cx, |a, cx| assert!(!a.is_dirty(cx), "A is as saved again"));
            // A restart: each tab is kept as it stands and comes back as itself, none run.
            let saved: Vec<_> = files
                .window
                .update(cx, |workspace, _, cx| {
                    workspace
                        .items()
                        .iter()
                        .filter_map(|tab| tab.serialize(cx))
                        .collect()
                })
                .unwrap();
            assert_eq!(saved.len(), 3);
            assert_eq!(saved[1].data["view"], json!(files.a));
            assert_eq!(saved[2].data["view"], json!(files.b));
            assert!(saved[0].data.get("view").is_none());
            files
                .window
                .update(cx, |workspace, window, cx| {
                    for _ in 0..3 {
                        workspace.close_item(0, window, cx);
                    }
                })
                .unwrap();
            cx.run_until_parked();
            assert!(files.keys(cx).is_empty(), "{:?}", files.keys(cx));
            let before = files.reads();
            files
                .window
                .update(cx, |workspace, window, cx| {
                    for item in &saved {
                        workspace.reopen_saved(item, window, cx);
                    }
                })
                .unwrap();
            files.settle(cx);
            let keys = files.keys(cx);
            for key in [&file_key, &a_key, &b_key] {
                assert!(keys.contains(key), "{key} is back in {keys:?}");
            }
            assert_eq!(files.reads(), before, "a restored tab never runs");
            let b = files.tab(&b_key, cx);
            b.read_with(cx, |b, cx| {
                assert!(matches!(b.ws.output, Output::Empty));
                assert!(b.data_first());
                assert_eq!(*b.ws.presentation.in_use(), files.arranged_b);
                assert_eq!(b.params["name"].read(cx).text(cx), "Ada");
            });
            // A view of another file opens nothing here, and says so.
            let none = files.window.update(cx, |workspace, window, cx| {
                crate::open_file_view(
                    workspace,
                    files.path.clone(),
                    &files.elsewhere,
                    None,
                    false,
                    false,
                    None,
                    window,
                    cx,
                )
                .is_none()
            });
            assert!(none.unwrap());
            std::fs::remove_dir_all(&files.dir).ok();
        }

        /// A view saved from a file's tab opens in a tab of its own, beside the file (spec 066):
        /// the file's tab stays the file's, with the key it had and nothing written to the file,
        /// and the view's tab takes the answer shown, with its selection and arrangement, without
        /// reading the graph again.
        #[gpui::test]
        async fn a_view_saved_from_a_file_opens_beside_it_with_its_answer(cx: &mut TestAppContext) {
            let files = files(cx, "view-from-file");
            files.open(None, false, cx);
            let file_key = file_key(&files.path);
            let file = files.tab(&file_key, cx);
            // The cursor in `all`, the first query.
            files.with(&file, cx, |file, window, cx| file.jump_to(0, window, cx));
            files.settle(cx);
            files.with(&file, cx, |file, window, cx| file.run(&Run, window, cx));
            files.settle(cx);
            let arranged = studio_settings::Arrangement {
                hidden: vec!["p.name".into()],
                ..Default::default()
            };
            files.with(&file, cx, |file, _, cx| {
                file.set_arrangement(arranged.clone(), cx);
                file.ws.select(2, 0);
                assert!(
                    matches!(file.ws.output, Output::Rows(_)),
                    "{}",
                    match &file.ws.output {
                        Output::Failed(failure) => failure.title.clone(),
                        _ => "not rows".to_owned(),
                    }
                );
            });
            let reads = files.reads();
            // What the Save as new view… dialog does once the person names it.
            let (query, graph) = file.read_with(cx, |file, cx| {
                (
                    file.source_to_keep(cx)
                        .expect("the file is saved, and the answer its query's"),
                    file.session.read(cx).overrides_key(),
                )
            });
            let id = cx.update(|cx| {
                let mut id = None;
                studio_settings::update(cx, |settings| {
                    id = settings.save_arranged_view(&graph, "Mine", query, arranged.clone())
                });
                id.expect("saved")
            });
            let become_view =
                files.with(&file, cx, |file, window, cx| file.becoming_view(window, cx));
            cx.update(|cx| become_view(id.clone(), cx));
            files.settle(cx);

            let keys = files.keys(cx);
            assert_eq!(keys.len(), 2, "{keys:?}");
            assert!(keys.contains(&file_key), "the file keeps its tab: {keys:?}");
            let view = files.tab(&view_key(&id, None), cx);
            file.read_with(cx, |file, cx| {
                assert!(
                    file.file_view.is_none(),
                    "the file's tab is still the file's"
                );
                assert!(
                    matches!(file.ws.output, Output::Empty),
                    "the answer went with the view"
                );
                assert!(!file.is_dirty(cx));
            });
            view.read_with(cx, |view, cx| {
                assert_eq!(view.tab_title(cx).as_ref(), "Mine");
                assert!(
                    matches!(view.ws.output, Output::Rows(_)),
                    "its answer, as it was"
                );
                assert_eq!(*view.ws.presentation.in_use(), arranged);
                assert_eq!(view.ws.selected, Some((2, 0)));
                assert!(!view.view_changed(cx), "shown as saved");
                assert!(view.data_first());
            });
            assert_eq!(
                files.reads(),
                reads,
                "the answer was handed over, not read again"
            );
            assert_eq!(
                std::fs::read_to_string(&files.path).unwrap(),
                files.text,
                "the file was not written"
            );
            std::fs::remove_dir_all(&files.dir).ok();
        }

        /// A view's Save writes the view and never the file, and in a view's tab with its source
        /// hidden ⌘S is that Save. With the source shown and edited, ⌘S is the file's save, under
        /// the disk-change rule every file tab has: a file changed elsewhere is not written over.
        #[gpui::test]
        async fn saving_a_view_never_writes_its_file_and_edits_meet_the_disk_rule(
            cx: &mut TestAppContext,
        ) {
            let files = files(cx, "view-save");
            let a_key = view_key(&files.a, None);
            files.open(Some(&files.a.clone()), true, cx);
            let a = files.tab(&a_key, cx);
            let before = std::fs::metadata(&files.path).unwrap().modified().unwrap();
            let more = studio_settings::Arrangement {
                hidden: vec!["p.name".into()],
                ..Default::default()
            };
            files.with(&a, cx, |a, window, cx| {
                a.set_arrangement(more.clone(), cx);
                assert!(a.view_changed(cx));
                // ⌘S, with the source hidden: this is the view's save.
                a.save_now(window, cx);
                assert!(!a.view_changed(cx), "saved into the view");
                assert!(!a.saving, "no file write started");
            });
            files.settle(cx);
            cx.update(|cx| {
                let graph = files.session.read(cx).overrides_key();
                let saved = studio_settings::StudioSettings::get(cx)
                    .view(&graph, &files.a)
                    .unwrap()
                    .arrangement();
                assert_eq!(saved, more);
            });
            assert_eq!(std::fs::read_to_string(&files.path).unwrap(), files.text);
            assert_eq!(
                std::fs::metadata(&files.path).unwrap().modified().unwrap(),
                before
            );

            // Edit source: the text is the tab's own to change, and the file is the file's.
            files.with(&a, cx, |a, window, cx| {
                a.toggle_source(&ToggleSource, window, cx);
                assert!(!a.data_first());
                a.set_text(
                    "query all() { match { $p: Person } return { $p.slug } }\n",
                    window,
                    cx,
                );
            });
            files.settle(cx);
            a.read_with(cx, |a, cx| {
                assert!(a.is_dirty(cx), "an edit of the file is an unsaved change");
            });
            // Another writer changes the file meanwhile.
            std::fs::write(
                &files.path,
                "query other() { match { $p: Person } return { $p.name } }\n",
            )
            .unwrap();
            files.with(&a, cx, |a, window, cx| a.save_now(window, cx));
            files.settle(cx);
            assert_eq!(
                std::fs::read_to_string(&files.path).unwrap(),
                "query other() { match { $p: Person } return { $p.name } }\n",
                "a file changed elsewhere is not written over"
            );
            a.read_with(cx, |a, cx| {
                assert!(a.disk_change.as_ref().is_some_and(|change| change.asked));
                assert!(
                    a.editor.read(cx).text(cx).contains("$p.slug"),
                    "the draft stays"
                );
                assert_eq!(a.serialize(cx).unwrap().data["source"], json!(true));
            });
            files.with(&a, cx, |a, window, cx| a.save_over(window, cx));
            files.settle(cx);
            assert!(
                std::fs::read_to_string(&files.path)
                    .unwrap()
                    .contains("$p.slug")
            );
            std::fs::remove_dir_all(&files.dir).ok();
        }

        /// A saved view of text shows its answer first, with Run and the parameters; Edit source
        /// reveals the editor and hides it again; neither moves the keyboard to a part that is
        /// not drawn, and a stored question or a plain file's tab has no such toggle.
        #[gpui::test]
        async fn a_view_is_data_first_and_edit_source_reveals_the_query(cx: &mut TestAppContext) {
            let files = files(cx, "data-first");
            files.open(None, false, cx);
            files.open(Some(&files.b.clone()), false, cx);
            let file = files.tab(&file_key(&files.path), cx);
            let b = files.tab(&view_key(&files.b, None), cx);
            file.read_with(cx, |file, _| {
                assert!(!file.data_first() && !file.is_source_view());
            });
            b.read_with(cx, |b, cx| {
                assert!(b.data_first());
                assert!(matches!(b.ws.output, Output::Empty), "a click only looks");
                assert_eq!(
                    b.params["name"].read(cx).text(cx),
                    "Ada",
                    "its value is there to change"
                );
                assert_eq!(
                    b.main_focus(cx),
                    b.params["name"].focus_handle(cx),
                    "the keyboard is on what is drawn"
                );
            });
            files.with(&b, cx, |b, window, cx| {
                b.toggle_source(&ToggleSource, window, cx);
                assert!(!b.data_first());
                assert!(b.editor.focus_handle(cx).is_focused(window));
                b.toggle_source(&ToggleSource, window, cx);
                assert!(b.data_first());
                assert!(!b.editor.focus_handle(cx).is_focused(window));
            });
            // The tab remembers whether its source was open.
            files.with(&b, cx, |b, window, cx| {
                b.toggle_source(&ToggleSource, window, cx);
            });
            b.read_with(cx, |b, cx| {
                assert_eq!(b.serialize(cx).unwrap().data["source"], json!(true));
            });
            std::fs::remove_dir_all(&files.dir).ok();
        }

        /// What was asked for runs only while the tab is still as it was asked: the graph's
        /// branch, a snapshot the tab was pinned to since, or the view being another makes the
        /// ask lapse, and nothing runs later by an old flag (spec 066).
        #[gpui::test]
        async fn a_pending_run_is_dropped_when_the_tab_no_longer_matches_it(
            cx: &mut TestAppContext,
        ) {
            let files = files(cx, "lapsed-ask");
            // Opened to look, so nothing is asked for yet.
            files.open(Some(&files.a.clone()), false, cx);
            let a = files.tab(&view_key(&files.a, None), cx);
            let base = files.reads();
            files.with(&a, cx, |a, window, cx| {
                a.show_answer_of_view(window, cx);
                assert!(a.ws.execution.asked().is_some(), "asked, not yet run");
                // Pinned to a commit before the check finds it: not what was asked for.
                a.pin_to("c1".into(), cx);
            });
            files.settle(cx);
            a.read_with(cx, |a, _| {
                assert!(a.ws.execution.asked().is_none(), "the ask lapsed");
                assert!(matches!(a.ws.output, Output::Empty), "and nothing ran");
            });
            assert_eq!(files.reads(), base, "no read was sent");
            // A new ask, made as the tab stands, is the one that runs.
            files.with(&a, cx, |a, window, cx| a.show_answer_of_view(window, cx));
            files.settle(cx);
            a.read_with(cx, |a, _| assert!(matches!(a.ws.output, Output::Rows(_))));
            assert_eq!(files.reads(), base + 1);
            assert_eq!(
                a.read_with(cx, |a, _| a
                    .ws
                    .rows()
                    .unwrap()
                    .ran
                    .context
                    .at_commit
                    .clone()),
                Some("c1".to_owned()),
                "the answer says where it was read"
            );
            std::fs::remove_dir_all(&files.dir).ok();
        }

        /// Table, Tree and Canvas are one answer (spec 066): the same rows the arrangement keeps,
        /// in the order it shows them, and the same selected node, each handed to the mode as it
        /// is. Moving between modes reads nothing again, and a node chosen in a mode comes back
        /// as the table's selection.
        #[gpui::test]
        async fn table_tree_and_canvas_show_one_filtered_answer_and_selection(
            cx: &mut TestAppContext,
        ) {
            use studio_actions::ViewKind;
            use studio_actions::graph::{ShowResultsOnCanvas, ShowSetInTree};
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, asked) = pointed(cx, 5);
            let graph = session.read_with(cx, |s, _| s.overrides_key());
            cx.update(|cx| {
                studio_settings::update(cx, |settings| {
                    settings.set_row_node(
                        &graph,
                        "outstanding_tasks",
                        "t.slug",
                        Some("Task".into()),
                    )
                })
            });
            let arrangement = studio_settings::Arrangement {
                filters: vec![filter("t.status", "eq", json!("open"))],
                sort: Some(studio_settings::SavedSort {
                    property: "t.points".into(),
                    descending: false,
                }),
                ..Default::default()
            };
            let (_, editor, cx) = open_arranged(&session, "Open", arrangement, cx);
            editor.update_in(cx, |editor, window, cx| editor.run(&Run, window, cx));
            cx.run_until_parked();
            let reads = |asked: &Arc<std::sync::Mutex<Vec<String>>>| {
                asked
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|r| r.contains("outstanding_tasks"))
                    .count()
            };
            let read = reads(&asked);
            assert_eq!(read, 1);
            editor.update_in(cx, |editor, _, cx| {
                // Select the first row shown.
                let first = editor.ws.rows().unwrap().projection.rows[0];
                editor.ws.select(first, 0);
                let table = rows_shown(editor);
                let selected = editor.selected_node(cx).expect("a node is selected");
                let tree = editor.result_view_action(ViewKind::Tree, cx).unwrap();
                let tree = tree.as_any().downcast_ref::<ShowSetInTree>().unwrap();
                let canvas = editor.result_view_action(ViewKind::Canvas, cx).unwrap();
                let canvas = canvas
                    .as_any()
                    .downcast_ref::<ShowResultsOnCanvas>()
                    .unwrap();
                let ids = |nodes: &[studio_actions::graph::ResultNode]| {
                    nodes.iter().map(|n| n.id.clone()).collect::<Vec<_>>()
                };
                let in_tree = ids(tree.nodes.as_deref().unwrap());
                assert_eq!(in_tree, ids(&canvas.nodes), "one set of nodes for both");
                assert_eq!(in_tree, table, "the rows the table shows, in its order");
                assert_eq!(in_tree.len(), 3, "the filter's rows, not the answer's five");
                assert_eq!(tree.select.as_deref(), Some(selected.id.as_str()));
                assert_eq!(canvas.select.as_ref(), Some(&selected));
                assert_eq!(tree.from, canvas.from, "one result, named once");
                assert_eq!(tree.links, canvas.links);
            });
            // A node chosen in a mode is the table's selection again, nothing read.
            editor.update_in(cx, |editor, window, cx| {
                let node = NodeId {
                    type_name: "Task".into(),
                    id: rows_shown(editor).last().cloned().unwrap(),
                };
                Item::select_result_node(editor, &node, window, cx);
                assert_eq!(editor.selected_node(cx).as_ref(), Some(&node));
                // A mode asked for again carries the new selection.
                let canvas = editor.result_view_action(ViewKind::Canvas, cx).unwrap();
                let canvas = canvas
                    .as_any()
                    .downcast_ref::<ShowResultsOnCanvas>()
                    .unwrap();
                assert_eq!(canvas.select.as_ref(), Some(&node));
            });
            assert_eq!(reads(&asked), read, "no mode read the graph");
        }

        /// Another read's modes never hint at Link nodes, which only a stored question has.
        #[gpui::test]
        async fn a_scratch_reads_mode_hint_does_not_offer_link_nodes(cx: &mut TestAppContext) {
            let (editor, cx) = scratch_with_answer(cx);
            editor.read_with(cx, |editor, cx| {
                let links = Item::views(editor, cx);
                let hint = links[1].disabled.expect("no nodes here");
                assert!(hint.contains("return whole nodes"), "{hint}");
                assert!(!hint.contains("Link nodes"), "{hint}");
            });
        }

        // ---- spec 066: a view's tab and the answer it shows ----

        /// A scratch tab holding `text`, checked, with nothing run.
        fn scratch_tab<'a>(
            cx: &'a mut TestAppContext,
            text: &'static str,
        ) -> (Entity<QueryEditor>, &'a mut gpui::VisualTestContext) {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, _) = served(cx, vec![schema_route(PEOPLE)]);
            cx.run_until_parked();
            let (editor, cx) = cx.add_window_view(move |window, cx| {
                QueryEditor::with_text(1, session, text, window, cx)
            });
            cx.executor().advance_clock(CHECK_DELAY * 2);
            cx.run_until_parked();
            (editor, cx)
        }

        /// Shows the answer of the query under the cursor as a run shows it: of `all` the
        /// three people, of any other `slug`s only.
        fn show_answer(editor: &mut QueryEditor, cx: &mut Context<QueryEditor>) {
            let prepared = editor.prepare(false, cx).expect("prepared");
            let output = if prepared.name.as_deref() == Some("all") {
                names_answer()
            } else {
                serde_json::from_value(json!({
                    "query_name": prepared.name, "target": {"branch": "main"}, "row_count": 1,
                    "columns": ["p.slug"], "rows": [{"p.slug": "a"}], "graph_commit_id": "c1",
                }))
                .unwrap()
            };
            editor.show_read(
                prepared,
                ReadAt::Branch("main".into()),
                Answer::of(Ok(output), None, None, false),
                Duration::ZERO,
            );
        }

        /// Saves what `editor` shows as the view `name` and makes the tab it.
        fn become_saved_view(
            editor: &Entity<QueryEditor>,
            cx: &mut gpui::VisualTestContext,
            name: &str,
        ) -> String {
            let (query, arrangement, graph) = editor.read_with(cx, |editor, cx| {
                (
                    editor.source_to_keep(cx).expect("a read is kept"),
                    editor.arrangement_in_use(),
                    editor.session.read(cx).overrides_key(),
                )
            });
            let id = cx.update(|_, cx| {
                let mut id = None;
                studio_settings::update(cx, |settings| {
                    id = settings.save_arranged_view(&graph, name, query, arrangement)
                });
                id.expect("saved")
            });
            editor.update_in(cx, |editor, window, cx| {
                editor.become_view(id.clone(), window, cx)
            });
            id
        }

        fn saved(
            editor: &QueryEditor,
            id: &str,
            cx: &App,
        ) -> (
            studio_settings::Arrangement,
            Option<studio_settings::ViewQuery>,
        ) {
            let graph = editor.session.read(cx).overrides_key();
            let view = studio_settings::StudioSettings::get(cx)
                .view(&graph, id)
                .cloned()
                .expect("the view is saved");
            (view.arrangement(), view.query)
        }

        /// Finding 1: the answer of another query, run in a view's tab, is not the view's. It
        /// starts plain, its arrangement is never the view's, Save is refused and writes nothing,
        /// the tab's mode is not named for the view, and the view's own arrangement is back
        /// when its query is run again.
        #[gpui::test]
        async fn another_querys_answer_in_a_views_tab_is_not_the_views(cx: &mut TestAppContext) {
            let (editor, cx) = scratch_with_answer(cx);
            let arranged = studio_settings::Arrangement {
                hidden: vec!["p.slug".into()],
                ..Default::default()
            };
            editor.update(cx, |editor, cx| {
                editor.set_arrangement(arranged.clone(), cx)
            });
            let id = become_saved_view(&editor, cx, "Names");
            let before = editor.read_with(cx, |editor, cx| saved(editor, &id, cx));
            editor.update_in(cx, |editor, window, cx| {
                editor.cursor = NAMES.find("query other").unwrap();
                show_answer(editor, cx);
                assert!(
                    editor.arrangement_in_use().is_plain(),
                    "another query, plain"
                );
                assert_eq!(
                    columns_shown(editor),
                    ["p.slug"],
                    "not the view's hidden column"
                );
                assert!(!editor.view_changed(cx), "nothing of the view changed");
                // Sorted by a column of the other query's answer, then Save.
                editor.set_arrangement(
                    studio_settings::Arrangement {
                        sort: Some(studio_settings::SavedSort {
                            property: "p.slug".into(),
                            descending: true,
                        }),
                        ..Default::default()
                    },
                    cx,
                );
                assert!(!editor.view_changed(cx), "the view is as saved");
                editor.save_into_view(window, cx);
                assert_eq!(saved(editor, &id, cx), before, "Save wrote nothing");
                assert_ne!(
                    Item::view_family(editor, cx).unwrap().to_string(),
                    view_key(&id, None),
                    "a mode chosen here is not the view's"
                );
            });
            editor.update(cx, |editor, cx| {
                editor.cursor = 0;
                show_answer(editor, cx);
                assert_eq!(
                    editor.arrangement_in_use(),
                    arranged,
                    "the view's own, back"
                );
                assert_eq!(columns_shown(editor), ["p.name"]);
                assert!(!editor.view_changed(cx));
                assert_eq!(
                    Item::view_family(editor, cx).unwrap().to_string(),
                    view_key(&id, None)
                );
            });
        }

        const TWO_QUERIES: &str = "query all() { match { $p: Person } return { $p.slug, $p.name } }\n\
                                   query named($name: String?) { match { $p: Person { name: $name } } \
                                   return { $p.slug, $p.name } }\n";

        /// A tab on a file with two queries, `all` and `named`, read and checked, and a saved
        /// view of `named` that holds no value for `name`.
        fn file_tab_with_view<'a>(
            cx: &'a mut TestAppContext,
            tag: &str,
        ) -> (
            Entity<QueryEditor>,
            String,
            std::path::PathBuf,
            &'a mut gpui::VisualTestContext,
        ) {
            init(cx);
            cx.update(|cx| {
                studio_settings::init_test(cx);
                studio_settings::keep_changes_in_memory(cx);
            });
            let (session, _) = served(cx, vec![schema_route(PEOPLE)]);
            cx.run_until_parked();
            let dir = scratch(tag);
            let path = dir.join("people.gq");
            std::fs::write(&path, TWO_QUERY_FILE).unwrap();
            let graph = session.read_with(cx, |session, _| session.overrides_key());
            let file = path.to_string_lossy().into_owned();
            let id = cx.update(|cx| {
                let mut id = None;
                studio_settings::update(cx, |settings| {
                    id = settings.save_arranged_view(
                        &graph,
                        "Berlin",
                        studio_settings::ViewQuery::file(file, "named"),
                        studio_settings::Arrangement {
                            hidden: vec!["p.slug".into()],
                            ..Default::default()
                        },
                    );
                });
                id.expect("saved")
            });
            let tab_path = path.clone();
            let (editor, cx) = cx.add_window_view(move |window, cx| {
                QueryEditor::reading(1, session, tab_path, None, window, cx)
            });
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.file_read(Some(TWO_QUERIES.into()), window, cx));
            });
            cx.executor().advance_clock(CHECK_DELAY * 2);
            cx.run_until_parked();
            (editor, id, dir, cx)
        }

        /// Finding 2: a tab that holds an answer and inputs of its own and takes a saved view
        /// keeps none of them: the view starts empty, as saved, not changed.
        #[gpui::test]
        async fn a_tab_that_takes_a_view_keeps_nothing_it_held(cx: &mut TestAppContext) {
            let (editor, id, dir, cx) = file_tab_with_view(cx, "takes-view");
            editor.update_in(cx, |editor, window, cx| {
                editor.cursor = TWO_QUERIES.find("query named").unwrap();
                let mut paris = Map::new();
                paris.insert("name".into(), json!("Paris"));
                editor.fill_params(&paris, window, cx);
                show_answer(editor, cx);
                assert!(matches!(editor.ws.output, Output::Rows(_)));
                editor
                    .show_view(id.clone(), "named".into(), Map::new(), false, window, cx)
                    .unwrap();
                assert!(
                    matches!(editor.ws.output, Output::Empty),
                    "Paris's rows are gone"
                );
                assert_eq!(editor.params["name"].read(cx).text(cx), "", "and its value");
                assert!(editor.view_values.is_empty());
                assert!(!editor.view_changed(cx), "the view is as saved");
                assert!(editor.ws.selected.is_none());
            });
            std::fs::remove_dir_all(&dir).ok();
        }

        /// Finding 3: a scratch view whose tab holds two declarations is asked for its answer.
        #[gpui::test]
        async fn a_scratch_view_among_two_queries_gives_its_answer(cx: &mut TestAppContext) {
            let (editor, cx) = scratch_with_answer(cx);
            let _id = become_saved_view(&editor, cx, "Names");
            editor.update_in(cx, |editor, window, cx| {
                editor.ws.output = Output::Empty;
                editor.last_runs.clear();
                editor.cursor = 0;
                editor.show_answer_of_view(window, cx);
            });
            cx.executor().advance_clock(CHECK_DELAY * 2);
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(editor.last_runs.contains_key("all"), "all was asked for");
            });
        }

        /// Finding 4: Save in a scratch view's tab keeps the view; it writes no file and the
        /// tab stays the view's.
        #[gpui::test]
        async fn save_in_a_scratch_views_tab_never_writes_a_file(cx: &mut TestAppContext) {
            let (editor, cx) = scratch_with_answer(cx);
            let id = become_saved_view(&editor, cx, "Names");
            editor.update_in(cx, |editor, window, cx| {
                let edited = NAMES.replace("$p.name }", "$p.name, $p.slug as again }");
                editor.set_text(&edited, window, cx);
                editor.cursor = 0;
                show_answer(editor, cx);
                editor.save_now(window, cx);
            });
            cx.run_until_parked();
            editor.read_with(cx, |editor, cx| {
                assert!(editor.path.is_none(), "no file was made");
                assert_eq!(editor.view_id(), Some(id.as_str()), "still the view's tab");
                assert_eq!(
                    Item::dedupe_key(editor, cx).unwrap().to_string(),
                    view_key(&id, None)
                );
                let (_, query) = saved(editor, &id, cx);
                let Some(studio_settings::ViewSource::Inline(text)) = query.map(|q| q.source)
                else {
                    panic!("the view stays a scratch view")
                };
                assert!(
                    text.contains("again"),
                    "the view holds the edited query: {text}"
                );
                assert!(!editor.view_changed(cx));
            });
        }

        /// Finding 5: asking for a view's answer with the cursor in another query runs the
        /// view's query once and leaves nothing armed.
        #[gpui::test]
        async fn asking_for_a_views_answer_from_another_query_runs_it_once(
            cx: &mut TestAppContext,
        ) {
            let (editor, id, dir, cx) = file_tab_with_view(cx, "ask-from-elsewhere");
            editor.update_in(cx, |editor, window, cx| {
                editor
                    .show_view(id.clone(), "named".into(), Map::new(), false, window, cx)
                    .unwrap();
            });
            cx.executor().advance_clock(CHECK_DELAY * 2);
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                let elsewhere = TWO_QUERIES.find("query all").unwrap();
                editor.jump_to(elsewhere, window, cx);
                editor.cursor = elsewhere;
                editor.last_runs.clear();
                editor.show_answer_of_view(window, cx);
            });
            cx.executor().advance_clock(CHECK_DELAY * 2);
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(
                    editor.last_runs.contains_key("named"),
                    "the view's query ran"
                );
                assert!(!editor.last_runs.contains_key("all"), "and no other");
                assert!(editor.ws.execution.asked().is_none(), "nothing stays armed");
            });
            std::fs::remove_dir_all(&dir).ok();
        }

        /// An ask is for the draft and declaration it was made against: what the person does
        /// before the check, then undoes, still takes it back, and the check runs nothing.
        async fn ask_then_disturb(
            cx: &mut TestAppContext,
            name: &str,
            disturb: impl Fn(&mut QueryEditor, &mut Window, &mut Context<QueryEditor>),
        ) {
            let (editor, id, dir, cx) = file_tab_with_view(cx, name);
            editor.update_in(cx, |editor, window, cx| {
                editor
                    .show_view(id.clone(), "named".into(), Map::new(), false, window, cx)
                    .unwrap();
            });
            cx.executor().advance_clock(CHECK_DELAY * 2);
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                editor.last_runs.clear();
                editor.show_answer_of_view(window, cx);
                assert!(editor.ws.execution.asked().is_some(), "the ask is made");
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| disturb(editor, window, cx));
            cx.run_until_parked();
            cx.executor().advance_clock(CHECK_DELAY * 2);
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(editor.last_runs.is_empty(), "nothing ran");
                assert!(
                    editor.ws.execution.asked().is_none(),
                    "and nothing is armed"
                );
            });
            std::fs::remove_dir_all(&dir).ok();
        }

        #[gpui::test]
        async fn an_ask_is_dropped_when_the_cursor_moves_away_before_the_check(
            cx: &mut TestAppContext,
        ) {
            ask_then_disturb(cx, "ask-move-away", |editor, window, cx| {
                // Away: the cursor-moved event is delivered, then the person moves back (below).
                editor.jump_to(TWO_QUERIES.find("query all").unwrap(), window, cx);
            })
            .await;
        }

        #[gpui::test]
        async fn an_ask_is_dropped_when_the_cursor_moves_away_and_the_check_finds_it_back(
            cx: &mut TestAppContext,
        ) {
            let (editor, id, dir, cx) = file_tab_with_view(cx, "ask-move-and-back");
            editor.update_in(cx, |editor, window, cx| {
                editor
                    .show_view(id.clone(), "named".into(), Map::new(), false, window, cx)
                    .unwrap();
            });
            cx.executor().advance_clock(CHECK_DELAY * 2);
            cx.run_until_parked();
            let (away, back) = (
                TWO_QUERIES.find("query all").unwrap(),
                TWO_QUERIES.find("query named").unwrap(),
            );
            editor.update_in(cx, |editor, window, cx| {
                editor.last_runs.clear();
                editor.show_answer_of_view(window, cx);
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| editor.jump_to(away, window, cx));
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| editor.jump_to(back, window, cx));
            cx.run_until_parked();
            cx.executor().advance_clock(CHECK_DELAY * 2);
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(
                    editor.last_runs.is_empty(),
                    "moving off the query took it back"
                );
                assert!(editor.ws.execution.asked().is_none());
            });
            std::fs::remove_dir_all(&dir).ok();
        }

        #[gpui::test]
        async fn an_ask_is_dropped_when_the_person_types_then_undoes_before_the_check(
            cx: &mut TestAppContext,
        ) {
            ask_then_disturb(cx, "ask-type-undo", |editor, window, cx| {
                editor.set_text(&format!("{TWO_QUERIES} "), window, cx);
                editor.set_text(TWO_QUERIES, window, cx);
            })
            .await;
        }

        #[gpui::test]
        async fn an_ask_is_dropped_when_a_same_named_query_changes_before_the_check(
            cx: &mut TestAppContext,
        ) {
            ask_then_disturb(cx, "ask-same-name", |editor, window, cx| {
                let changed = TWO_QUERIES.replacen("query named", "query named ", 1);
                editor.set_text(&changed, window, cx);
            })
            .await;
        }

        #[gpui::test]
        async fn an_ask_is_dropped_when_a_parameter_is_typed_before_the_check(
            cx: &mut TestAppContext,
        ) {
            ask_then_disturb(cx, "ask-param", |editor, window, cx| {
                let input = editor.params["name"].clone();
                input.update(cx, |input, cx| input.set_text("Paris", window, cx));
            })
            .await;
        }

        /// Finding 6: when the tab cannot be prepared (a value that is not its type), a view is
        /// not saved from an answer read with other values: it says so and writes nothing.
        #[gpui::test]
        async fn a_tab_that_cannot_be_prepared_saves_nothing(cx: &mut TestAppContext) {
            const COUNTED: &str =
                "query all($n: I64) {\n  match { $p: Person }\n  return { $p.slug, $p.name }\n}\n";
            let (editor, cx) = scratch_tab(cx, COUNTED);
            editor.update_in(cx, |editor, window, cx| {
                let mut three = Map::new();
                three.insert("n".into(), json!("3"));
                editor.fill_params(&three, window, cx);
                editor.cursor = 0;
                show_answer(editor, cx);
            });
            let id = become_saved_view(&editor, cx, "Counted");
            let before = editor.read_with(cx, |editor, cx| saved(editor, &id, cx));
            editor.update_in(cx, |editor, window, cx| {
                let edited = COUNTED.replace("$p.name }", "$p.name, $p.slug as again }");
                editor.set_text(&edited, window, cx);
                let mut bad = Map::new();
                bad.insert("n".into(), json!("abc"));
                editor.fill_params(&bad, window, cx);
                assert!(editor.prepare(false, cx).is_err(), "abc is no I64");
                assert!(
                    editor.answer_differs_from_tab(cx).is_some(),
                    "so it says so"
                );
                editor.save_into_view(window, cx);
                assert_eq!(saved(editor, &id, cx), before, "nothing was saved");
            });
        }
    }
}
