//! The one way to make a view (spec 061): from a node type or from a stored question, chosen in
//! a searchable list that never shows more than a few rows, so a graph with a hundred stored
//! queries is a search, not a list in the sidebar. Choosing makes the view, named as the type or
//! the question is, and opens it to be looked at; it is renamed in the sidebar like any other.

use editor::{Editor, EditorEvent};
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render, Subscription,
    WeakEntity, Window,
};
use graph_client::api::QueryCatalogEntry;
use graph_store::{GraphSession, Loadable, SessionEvent};
use studio_actions::graph::OpenSavedView;
use studio_settings::{SavedView, StudioSettings, ViewQuery};
use studio_ui::ds::{ModalHeader, SidebarRow, modal, modal_body};
use studio_workspace::{ModalView, Workspace};
use ui::prelude::*;

/// How many choices the list shows: the rest are found by typing.
const SHOWN: usize = 7;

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

    /// What a search looks through: the title first, then a question's technical name and
    /// description.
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
}

/// The choices a search finds, best first, and how many there were in all. Every word typed must
/// be found; a title that begins with the text comes before one that merely holds it, questions
/// before types. With no text, the first of each.
pub(crate) fn find(all: &[Choice], text: &str, limit: usize) -> (Vec<Choice>, usize) {
    let text = text.trim().to_lowercase();
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut found: Vec<(usize, &Choice)> = all
        .iter()
        .filter(|choice| {
            let haystack = choice.haystack();
            words.iter().all(|word| haystack.contains(word))
        })
        .map(|choice| {
            let title = choice.title().to_lowercase();
            let rank = if words.is_empty() || title.starts_with(&text) {
                0
            } else if title.contains(&text) {
                1
            } else {
                2
            };
            (rank, choice)
        })
        .collect();
    // Stable: equal matches keep the order they were listed in (questions, then types, each as
    // the graph lists them).
    found.sort_by_key(|(rank, _)| *rank);
    let total = found.len();
    let shown = found
        .into_iter()
        .take(limit)
        .map(|(_, choice)| choice.clone())
        .collect();
    (shown, total)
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
    selected: usize,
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
                    this.selected = 0;
                    cx.notify();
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
            selected: 0,
            _subscriptions: subscriptions,
        }
    }

    /// Every choice the graph offers now: its stored reads, then its node types.
    fn choices(&self, cx: &App) -> Vec<Choice> {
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

    fn shown(&self, cx: &App) -> (Vec<Choice>, usize) {
        let text = self.query.read(cx).text(cx);
        find(&self.choices(cx), &text, SHOWN)
    }

    fn move_selection(&mut self, by: isize, cx: &mut Context<Self>) {
        let (shown, _) = self.shown(cx);
        if shown.is_empty() {
            return;
        }
        self.selected = (self.selected as isize + by).rem_euclid(shown.len() as isize) as usize;
        cx.notify();
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (shown, _) = self.shown(cx);
        if let Some(choice) = shown.get(self.selected).cloned() {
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
        let (shown, total) = self.shown(cx);
        let selected = self.selected.min(shown.len().saturating_sub(1));
        let catalog = &self.session.read(cx).stored_queries;
        let reading = matches!(catalog, Loadable::NotLoaded | Loadable::Loading);
        let note = if shown.is_empty() {
            Some(if reading {
                "Reading the stored questions…".to_owned()
            } else {
                "Nothing matches. A view is made from a node type or a stored question that only reads."
                    .to_owned()
            })
        } else if total > shown.len() {
            Some(format!("{} more: type to find them", total - shown.len()))
        } else if reading {
            Some("Reading the stored questions…".to_owned())
        } else {
            None
        };
        modal(cx)
            .key_context("NewViewModal")
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| this.confirm(window, cx)))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_action(cx.listener(|this, _: &menu::SelectNext, _, cx| this.move_selection(1, cx)))
            .on_action(
                cx.listener(|this, _: &menu::SelectPrevious, _, cx| this.move_selection(-1, cx)),
            )
            .child(
                ModalHeader::new("New view")
                    .description(SharedString::from(
                        "A view keeps a table's filters, or a question's values, in the sidebar. \
                         Choose what it shows.",
                    ))
                    .on_close(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            )
            .child(
                modal_body()
                    .child(
                        studio_ui::ds::field_frame(false, cx)
                            .child(studio_ui::ds::field_input(self.query.clone())),
                    )
                    .child(v_flex().id("new-view-choices").children(
                        shown.into_iter().enumerate().map(|(ix, choice)| {
                            let (icon, kind, detail) = match &choice {
                                Choice::Type(_) => (IconName::Table, "type", None),
                                Choice::Question { description, .. } => {
                                    (IconName::Server, "question", description.clone())
                                }
                            };
                            let row = SidebarRow::new(("choice", ix), choice.title().to_owned())
                                .icon(icon)
                                .selected(ix == selected)
                                .end(studio_ui::ds::text::meta(kind))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.make(choice.clone(), window, cx)
                                }));
                            match detail {
                                Some(detail) => row.detail(detail),
                                None => row,
                            }
                        }),
                    ))
                    .children(note.map(studio_ui::ds::text::meta)),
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

    fn graph() -> Vec<Choice> {
        let mut all = vec![
            question(
                "outstanding_tasks",
                "Outstanding tasks",
                Some("Tasks not done yet"),
            ),
            question("tasks_of", "Tasks of a person", None),
            question(
                "people_count",
                "People count",
                Some("how many people there are"),
            ),
        ];
        all.extend((0..30).map(|n| Choice::Type(format!("Kind{n}"))));
        all.push(Choice::Type("Task".into()));
        all
    }

    /// A graph with many questions and types shows a few rows and says how many are left; typing
    /// finds the rest, by the words of the title, the technical name and the description.
    #[test]
    fn a_search_shows_a_few_and_says_how_many_more() {
        let all = graph();
        let (shown, total) = find(&all, "", SHOWN);
        assert_eq!((shown.len(), total), (SHOWN, all.len()));
        assert!(
            matches!(&shown[0], Choice::Question { name, .. } if name == "outstanding_tasks"),
            "questions come first"
        );
        // A title begun by the text comes before one that holds it.
        let (shown, _) = find(&all, "task", SHOWN);
        let titles: Vec<&str> = shown.iter().map(Choice::title).collect();
        assert_eq!(titles, ["Tasks of a person", "Task", "Outstanding tasks"]);
        // Every word, in any order, in the title, the technical name or the description.
        assert_eq!(find(&all, "not done", SHOWN).1, 1);
        assert_eq!(
            find(&all, "people_count", SHOWN).0[0].title(),
            "People count"
        );
        assert_eq!(find(&all, "zzz", SHOWN).1, 0);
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
