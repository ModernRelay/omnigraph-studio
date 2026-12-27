//! The one way to make a view (spec 061): from a node type or from a stored question, chosen in
//! a searchable list. The list holds every choice the graph offers and scrolls inside a bounded
//! window, grouped by source when nothing is typed (Questions, then Types) and ranked when
//! something is, so an exact match is first whatever it is. Choosing makes the view, named as the
//! type or the question is, and opens it to be looked at; it is renamed in the sidebar like any
//! other.

use editor::{Editor, EditorEvent};
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render,
    ScrollStrategy, Subscription, UniformListScrollHandle, WeakEntity, Window, uniform_list,
};
use graph_client::api::QueryCatalogEntry;
use graph_store::{GraphSession, Loadable, SessionEvent};
use studio_actions::graph::OpenSavedView;
use studio_settings::{SavedView, StudioSettings, ViewQuery};
use studio_ui::ds::Tipped as _;
use studio_ui::ds::{ModalHeader, SidebarRow, modal, modal_body};
use studio_workspace::{ModalView, Workspace};
use ui::prelude::*;

/// How many rows the list shows at once; the rest scroll.
const VISIBLE_ROWS: usize = 8;
/// One row of the list, a choice or a heading.
const ROW: f32 = studio_ui::ds::size::SIDEBAR_ROW;

/// What a view can be made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Choice {
    /// A node type's table: its rows, as filters and columns will narrow them.
    Type(String),
    /// A stored question: a read the graph serves by name. A question that changes data is
    /// never a view's source (spec 024).
    Question {
        name: String,
        title: String,
        description: Option<String>,
    },
}

impl Choice {
    /// What the choice is called in words: a type's name, a question's title.
    fn title(&self) -> &str {
        match self {
            Choice::Type(name) => name,
            Choice::Question { title, .. } => title,
        }
    }

    fn is_question(&self) -> bool {
        matches!(self, Choice::Question { .. })
    }

    /// What a search looks through: the title, then a question's technical name and description.
    fn haystack(&self) -> String {
        match self {
            Choice::Type(name) => name.to_lowercase(),
            Choice::Question {
                name,
                title,
                description,
            } => format!(
                "{} {} {}",
                title.to_lowercase(),
                name.to_lowercase(),
                description.as_deref().unwrap_or_default().to_lowercase()
            ),
        }
    }

    /// How well the text found it, best first: the whole title or the technical name (0), the
    /// start of the title (1), a word of the title (2), the title holding it (3), anything else
    /// the search looks through (4). Nothing typed ranks all alike.
    fn rank(&self, text: &str) -> u8 {
        if text.is_empty() {
            return 0;
        }
        let title = self.title().to_lowercase();
        let name = match self {
            Choice::Question { name, .. } => name.to_lowercase(),
            Choice::Type(_) => title.clone(),
        };
        if title == text || name == text {
            0
        } else if title.starts_with(text) {
            1
        } else if title.split_whitespace().any(|word| word.starts_with(text)) {
            2
        } else if title.contains(text) {
            3
        } else {
            4
        }
    }
}

/// Which source the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    All,
    Questions,
    Types,
}

impl Source {
    const ALL: [Source; 3] = [Source::All, Source::Questions, Source::Types];

    fn label(self) -> &'static str {
        match self {
            Source::All => "All",
            Source::Questions => "Questions",
            Source::Types => "Types",
        }
    }

    fn next(self) -> Source {
        match self {
            Source::All => Source::Questions,
            Source::Questions => Source::Types,
            Source::Types => Source::All,
        }
    }

    fn includes(self, choice: &Choice) -> bool {
        match self {
            Source::All => true,
            Source::Questions => choice.is_question(),
            Source::Types => !choice.is_question(),
        }
    }
}

/// One row of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Entry {
    /// A source's heading, with how many choices it holds under the text.
    Heading {
        source: Source,
        count: usize,
    },
    Choice(Choice),
}

/// The rows of the list for `text` and `source`: every choice found, none left out. With nothing
/// typed and both sources shown, Questions then Types, each under its heading, in the order the
/// graph lists them. With text, one list ranked by how well the title matches (an exact title or
/// technical name first, so a type is never buried under questions that merely hold its name),
/// questions before types among equals, then as listed. Every word typed must be found in the
/// title, the technical name or the description.
pub(crate) fn listing(all: &[Choice], text: &str, source: Source) -> Vec<Entry> {
    let text = text.trim().to_lowercase();
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut found: Vec<(u8, &Choice)> = all
        .iter()
        .filter(|choice| source.includes(choice))
        .filter(|choice| {
            let haystack = choice.haystack();
            words.iter().all(|word| haystack.contains(word))
        })
        .map(|choice| (choice.rank(&text), choice))
        .collect();
    if !text.is_empty() {
        // Stable: equal matches keep the order they were listed in, questions first.
        found.sort_by_key(|(rank, _)| *rank);
        return found
            .into_iter()
            .map(|(_, choice)| Entry::Choice(choice.clone()))
            .collect();
    }
    if source != Source::All {
        return found
            .into_iter()
            .map(|(_, choice)| Entry::Choice(choice.clone()))
            .collect();
    }
    let mut rows = Vec::new();
    for group in [Source::Questions, Source::Types] {
        let members: Vec<&Choice> = found
            .iter()
            .map(|(_, choice)| *choice)
            .filter(|choice| group.includes(choice))
            .collect();
        if members.is_empty() {
            continue;
        }
        rows.push(Entry::Heading {
            source: group,
            count: members.len(),
        });
        rows.extend(
            members
                .into_iter()
                .map(|choice| Entry::Choice(choice.clone())),
        );
    }
    rows
}

/// The choices of a listing, in order: what ↑ and ↓ walk.
pub(crate) fn choices(rows: &[Entry]) -> Vec<&Choice> {
    rows.iter()
        .filter_map(|row| match row {
            Entry::Choice(choice) => Some(choice),
            Entry::Heading { .. } => None,
        })
        .collect()
}

/// The place in the listing of the `at`th choice, which the list scrolls to.
fn row_of(rows: &[Entry], at: usize) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| matches!(row, Entry::Choice(_)))
        .nth(at)
        .map(|(index, _)| index)
}

/// What tells two choices of one title apart: the technical name of a question whose title is
/// another's too (two stored queries humanize alike), else its description.
fn detail_of(choice: &Choice, all: &[Choice]) -> Option<String> {
    let Choice::Question {
        name,
        title,
        description,
    } = choice
    else {
        return None;
    };
    let alike = all
        .iter()
        .filter(|other| other.title().eq_ignore_ascii_case(title))
        .filter(|other| other.is_question())
        .count();
    if alike > 1 {
        Some(name.clone())
    } else {
        description.clone()
    }
}

/// A view's name that no other view has: the title, then "title 2", "title 3", …
fn free_name(taken: impl Fn(&str) -> bool, title: &str) -> String {
    if !taken(title) {
        return title.to_owned();
    }
    (2..)
        .map(|n| format!("{title} {n}"))
        .find(|name| !taken(name))
        .unwrap_or_else(|| title.to_owned())
}

pub(crate) struct NewViewModal {
    workspace: WeakEntity<Workspace>,
    session: Entity<GraphSession>,
    query: Entity<Editor>,
    source: Source,
    /// The `selected`th choice of the listing.
    selected: usize,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DismissEvent> for NewViewModal {}

impl ModalView for NewViewModal {}

impl Focusable for NewViewModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.query.focus_handle(cx)
    }
}

impl NewViewModal {
    pub(crate) fn new(
        workspace: WeakEntity<Workspace>,
        session: Entity<GraphSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The catalog is read once a view wants it, and the list takes it when it arrives.
        session.update(cx, |session, cx| session.want_stored_queries(cx));
        let query = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Search types and stored questions…", window, cx);
            editor
        });
        let subscriptions = vec![
            cx.subscribe(&query, |this, _, event: &EditorEvent, cx| {
                if let EditorEvent::BufferEdited = event {
                    this.select(0, cx);
                }
            }),
            cx.subscribe(&session, |_, _, event: &SessionEvent, cx| {
                if matches!(
                    event,
                    SessionEvent::StoredQueriesChanged | SessionEvent::SchemaChanged
                ) {
                    cx.notify();
                }
            }),
        ];
        Self {
            workspace,
            session,
            query,
            source: Source::All,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    /// Every choice the graph offers now: its stored reads, then its node types.
    fn all(&self, cx: &App) -> Vec<Choice> {
        let session = self.session.read(cx);
        let questions = session
            .stored_queries
            .loaded()
            .into_iter()
            .flat_map(|queries| queries.iter())
            .filter(|query| !query.mutation)
            .map(question_choice);
        let types = session
            .schema_model()
            .into_iter()
            .flat_map(|schema| {
                schema
                    .nodes
                    .iter()
                    .map(|node| node.name.clone())
                    .collect::<Vec<_>>()
            })
            .map(Choice::Type);
        questions.chain(types).collect()
    }

    fn rows(&self, cx: &App) -> Vec<Entry> {
        let text = self.query.read(cx).text(cx);
        listing(&self.all(cx), &text, self.source)
    }

    /// Puts the selection on the `at`th choice and brings its row into the window.
    fn select(&mut self, at: usize, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let count = choices(&rows).len();
        self.selected = at.min(count.saturating_sub(1));
        if let Some(row) = row_of(&rows, self.selected) {
            // A first choice brings its heading with it.
            let row = if self.selected == 0 { 0 } else { row };
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = choices(&self.rows(cx)).len();
        if count == 0 {
            return;
        }
        let at = (self.selected as isize + by).rem_euclid(count as isize) as usize;
        self.select(at, cx);
    }

    fn show(&mut self, source: Source, cx: &mut Context<Self>) {
        self.source = source;
        self.select(0, cx);
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        if let Some(choice) = choices(&rows).get(self.selected).map(|c| (*c).clone()) {
            self.make(choice, window, cx);
        }
    }

    /// Makes the view and opens it to be looked at. Nothing is written but the view, in the
    /// person's settings; a question runs only because they chose to see its answer.
    fn make(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        let graph = self.session.read(cx).overrides_key();
        let title = choice.title().to_owned();
        let taken = |name: &str| StudioSettings::get(cx).view_name_taken(&graph, name, None);
        let name = free_name(taken, &title);
        let id = match choice {
            Choice::Type(type_name) => {
                let view = SavedView {
                    id: studio_settings::new_view_id(),
                    name,
                    type_name,
                    ..SavedView::default()
                };
                let id = view.id.clone();
                let graph = graph.clone();
                studio_settings::update(cx, move |settings| settings.save_view(&graph, view));
                id
            }
            Choice::Question { name: stored, .. } => {
                let query = ViewQuery {
                    stored,
                    ..ViewQuery::default()
                };
                let mut id = None;
                let graph = graph.clone();
                studio_settings::update(cx, |settings| {
                    id = settings.save_query_view(&graph, &name, query);
                });
                match id {
                    Some(id) => id,
                    None => return,
                }
            }
        };
        cx.emit(DismissEvent);
        let open = OpenSavedView {
            id,
            preview: false,
            run: true,
        };
        if let Some(workspace) = self.workspace.upgrade() {
            window.defer(cx, move |window, cx| {
                window.dispatch_action(Box::new(open), cx);
                drop(workspace);
            });
        }
    }

    /// What the stored questions are, said as it is: being read, failed (with why and a way to
    /// try again), or none to offer. Types are always listed once the schema is.
    fn catalog_note(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self.session.read(cx);
        match &session.stored_queries {
            Loadable::NotLoaded | Loadable::Loading => {
                Some(studio_ui::ds::text::meta("Reading the stored questions…").into_any_element())
            }
            Loadable::Failed(error) => {
                let session = self.session.clone();
                Some(
                    h_flex()
                        .gap(px(studio_ui::ds::space::SM))
                        .items_center()
                        .child(
                            div().min_w_0().flex_1().child(
                                studio_ui::ds::text::error(format!(
                                    "The stored questions could not be read: {error}"
                                ))
                                .truncate(),
                            ),
                        )
                        .child(
                            studio_ui::ds::button("retry-questions", "Try again")
                                .style(ButtonStyle::Subtle)
                                .on_click(move |_, _, cx| {
                                    session
                                        .update(cx, |session, cx| session.retry_stored_queries(cx))
                                }),
                        )
                        .into_any_element(),
                )
            }
            Loadable::Loaded(_) => None,
        }
    }
}

fn question_choice(query: &QueryCatalogEntry) -> Choice {
    Choice::Question {
        name: query.name.clone(),
        title: query.title(),
        description: query.description.clone(),
    }
}

impl Render for NewViewModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let all = self.all(cx);
        let text = self.query.read(cx).text(cx);
        let rows = listing(&all, &text, self.source);
        let picks = choices(&rows).len();
        let selected = self.selected.min(picks.saturating_sub(1));
        let selected_row = row_of(&rows, selected);
        let questions = all.iter().filter(|choice| choice.is_question()).count();
        let types = all.len() - questions;
        let empty_note = (rows.is_empty()
            && !matches!(
                self.session.read(cx).stored_queries,
                Loadable::NotLoaded | Loadable::Loading
            ))
        .then(|| {
            if text.trim().is_empty() {
                "This graph has no types or stored reads to make a view from.".to_owned()
            } else {
                "Nothing matches. A view is made from a node type or a stored question that \
                 only reads."
                    .to_owned()
            }
        });
        let catalog_note = self.catalog_note(cx);
        let count = rows.len();
        let list_rows = rows.clone();
        let list_all = all.clone();
        let entity = cx.entity().downgrade();
        modal(cx)
            .key_context("NewViewModal")
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| this.confirm(window, cx)))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_action(cx.listener(|this, _: &menu::SelectNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &menu::SelectPrevious, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &menu::SelectFirst, _, cx| this.select(0, cx)))
            .on_action(cx.listener(|this, _: &menu::SelectLast, _, cx| {
                let last = choices(&this.rows(cx)).len().saturating_sub(1);
                this.select(last, cx)
            }))
            // Tab goes round the sources, as the chips do, with the keyboard still in the field.
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "tab" && !event.keystroke.modifiers.modified() {
                    let source = this.source.next();
                    this.show(source, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                ModalHeader::new("New view")
                    .description(SharedString::from(
                        "A view keeps a table's filters, or a question's values, in the \
                         sidebar. Choose what it shows.",
                    ))
                    .on_close(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            )
            .child(
                modal_body()
                    .child(
                        studio_ui::ds::field_frame(false, cx)
                            .child(studio_ui::ds::field_input(self.query.clone())),
                    )
                    .child(
                        h_flex()
                            .gap(px(studio_ui::ds::space::SM))
                            .items_center()
                            .child(studio_ui::ds::segmented_track(cx).children(
                                Source::ALL.into_iter().enumerate().map(|(ix, source)| {
                                    let label = match source {
                                        Source::All => format!("All {}", questions + types),
                                        Source::Questions => {
                                            format!("Questions {questions}")
                                        }
                                        Source::Types => format!("Types {types}"),
                                    };
                                    studio_ui::ds::segment(
                                        ("source", ix),
                                        label,
                                        source == self.source,
                                        cx,
                                    )
                                    .tip(studio_ui::ds::tooltip(format!(
                                        "Show {} (Tab goes to the next)",
                                        source.label().to_lowercase()
                                    )))
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.show(source, cx)),
                                    )
                                }),
                            )),
                    )
                    .child(
                        uniform_list("new-view-choices", count, move |range, _window, _cx| {
                            range
                                .map(|ix| {
                                    let entity = entity.clone();
                                    match &list_rows[ix] {
                                        Entry::Heading { source, count } => {
                                            studio_ui::ds::section_label(format!(
                                                "{} · {count}",
                                                source.label()
                                            ))
                                            .pt(px(0.))
                                            .h(px(ROW))
                                            .flex()
                                            .items_center()
                                            .into_any_element()
                                        }
                                        Entry::Choice(choice) => {
                                            let (icon, kind) = match choice {
                                                Choice::Type(_) => (IconName::Table, "type"),
                                                Choice::Question { .. } => {
                                                    (IconName::Server, "question")
                                                }
                                            };
                                            let row = SidebarRow::new(
                                                ("choice", ix),
                                                choice.title().to_owned(),
                                            )
                                            .icon(icon)
                                            .selected(selected_row == Some(ix))
                                            .end(studio_ui::ds::text::meta(kind));
                                            let row = match detail_of(choice, &list_all) {
                                                Some(detail) => row.detail(detail),
                                                None => row,
                                            };
                                            let choice = choice.clone();
                                            div()
                                                .h(px(ROW))
                                                .child(row.on_click(move |_, window, cx| {
                                                    entity
                                                        .update(cx, |this, cx| {
                                                            this.make(choice.clone(), window, cx)
                                                        })
                                                        .ok();
                                                }))
                                                .into_any_element()
                                        }
                                    }
                                })
                                .collect()
                        })
                        .track_scroll(&self.scroll)
                        .h(px(ROW * VISIBLE_ROWS as f32)),
                    )
                    .children(empty_note.map(studio_ui::ds::text::meta))
                    .children(catalog_note),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(name: &str, title: &str, description: Option<&str>) -> Choice {
        Choice::Question {
            name: name.into(),
            title: title.into(),
            description: description.map(str::to_owned),
        }
    }

    /// A graph with a hundred questions and a few types, the last of them late in any list.
    fn graph() -> Vec<Choice> {
        let mut all: Vec<Choice> = (0..100)
            .map(|n| question(&format!("report_{n}"), &format!("Report {n}"), None))
            .collect();
        all.push(question(
            "outstanding_tasks",
            "Outstanding tasks",
            Some("Tasks not done yet"),
        ));
        all.extend(["Person", "Company", "Task", "Zebra"].map(|n| Choice::Type(n.into())));
        all
    }

    fn titles(rows: &[Entry]) -> Vec<&str> {
        choices(rows).into_iter().map(Choice::title).collect()
    }

    /// Nothing typed lists both sources, each under its heading with its count, and every choice
    /// is in the list: a hundred questions do not hide the types after them, which the list
    /// reaches by scrolling and by the keys.
    #[test]
    fn nothing_typed_lists_both_sources_and_every_choice() {
        let all = graph();
        let rows = listing(&all, "", Source::All);
        assert_eq!(
            rows[0],
            Entry::Heading {
                source: Source::Questions,
                count: 101
            }
        );
        assert_eq!(rows.len(), 101 + 4 + 2, "two headings");
        assert_eq!(choices(&rows).len(), all.len());
        let types_at = rows
            .iter()
            .position(|row| {
                matches!(
                    row,
                    Entry::Heading {
                        source: Source::Types,
                        ..
                    }
                )
            })
            .expect("the types have their heading");
        assert_eq!(types_at, 102);
        // The keys reach the last type, and a row of it is the one to scroll to.
        let last = choices(&rows).len() - 1;
        assert_eq!(choices(&rows)[last].title(), "Zebra");
        assert_eq!(row_of(&rows, last), Some(rows.len() - 1));
        assert_eq!(row_of(&rows, 0), Some(1), "after the first heading");
        // One source alone is a plain list.
        let types = listing(&all, "", Source::Types);
        assert_eq!(titles(&types), ["Person", "Company", "Task", "Zebra"]);
        assert_eq!(listing(&all, "", Source::Questions).len(), 101);
    }

    /// An exact title comes first, a type among questions that hold its name too; then titles
    /// that begin with the text, then words, then what merely holds it.
    #[test]
    fn an_exact_match_is_first_whatever_it_is() {
        let mut all = graph();
        // Questions that hold "task" more than once and come before the type in the graph.
        all.insert(0, question("tasks_of", "Tasks of a person", None));
        let rows = listing(&all, "task", Source::All);
        assert_eq!(
            titles(&rows)[0],
            "Task",
            "the type is not buried: {:?}",
            titles(&rows)
        );
        assert_eq!(
            titles(&rows)[1..],
            ["Tasks of a person", "Outstanding tasks"],
            "then the title that begins with it, then one that holds it"
        );
        // A question's technical name is exact too.
        let rows = listing(&all, "outstanding_tasks", Source::All);
        assert_eq!(titles(&rows), ["Outstanding tasks"]);
        // A late type is found by typing and by its source alone.
        assert_eq!(titles(&listing(&all, "zebra", Source::All)), ["Zebra"]);
        assert!(listing(&all, "zebra", Source::Questions).is_empty());
        // Every word, in the title, the name or the description.
        assert_eq!(listing(&all, "not done", Source::All).len(), 1);
        assert!(listing(&all, "zzz", Source::All).is_empty());
    }

    /// Two questions that humanize to one title are told apart by their technical names; a
    /// question that is alone says what its description says.
    #[test]
    fn two_questions_of_one_title_show_their_names() {
        let all = vec![
            question("open_tasks", "Open tasks", Some("one")),
            question("open-tasks", "Open tasks", Some("two")),
            question("people", "People", Some("everyone")),
            Choice::Type("People".into()),
        ];
        assert_eq!(detail_of(&all[0], &all).as_deref(), Some("open_tasks"));
        assert_eq!(detail_of(&all[1], &all).as_deref(), Some("open-tasks"));
        assert_eq!(detail_of(&all[2], &all).as_deref(), Some("everyone"));
        assert_eq!(detail_of(&all[3], &all), None);
    }

    /// A name no other view has: the title, then "title 2".
    #[test]
    fn a_new_view_is_named_as_what_it_shows_and_never_as_another() {
        let taken = ["Outstanding tasks", "Outstanding tasks 2"];
        let is_taken = |name: &str| taken.contains(&name);
        assert_eq!(free_name(is_taken, "People count"), "People count");
        assert_eq!(
            free_name(is_taken, "Outstanding tasks"),
            "Outstanding tasks 3"
        );
    }
}
