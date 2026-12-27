//! Insert-row and delete-row dialogs (spec 004), for nodes and edges. Each names the branch it
//! writes to; a delete lists everything it removes, is confirmed with ↵ and offers Undo, or says
//! plainly that it cannot be undone (constitution IV). None retries; a refused or unknown outcome
//! keeps the form. An insert never replaces: Omnigraph takes an insert of a key that exists as
//! that row's replacement, so a keyed insert is sent only once its key was read as free at the
//! head of its branch, bound to the commit of that read ([`insert_if_free`]).

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use editor::{Editor, EditorEvent};
use gpui::{
    App, AsyncApp, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Render,
    Subscription, Task, WeakEntity, Window,
};
use gq_language::{BuiltQuery, Property, ScalarKind, SchemaModel, builder};
use graph_store::deletes::{self, DeletePlan, UNDO_CAP};
use graph_store::{DraftKey, FollowUp, GraphSession, Loadable, ServerFeature};
use serde_json::{Map, Value};
use ui::prelude::*;

use crate::model::{Notice, SaveResult, TableKind, Tone, parse_input, save_result};
use crate::offers::Offers;
use crate::suggest;
use crate::write::{KeyRead, branch_moved, edge_taken_message, key_unread_notice, read_key};
use studio_actions::table::{SelectNextSuggestion, SelectPreviousSuggestion};
use studio_ui::ds::{
    ModalHeader, Variant, action_button, cancel_button, modal, modal_body, modal_footer,
    write_target,
};
use studio_workspace::{ModalView, Workspace};

/// What a dialog tells the table it was opened from (spec 004): its writes going out and
/// coming back, and the view the table's tab becomes once it is saved as one.
pub(crate) enum Told<'a> {
    /// A write on the table's behalf is going out (a dialog's insert or delete).
    SaveStarted,
    /// A write on the table's behalf came back and its outcome is applied.
    SaveFinished,
    /// A write bound to the table's pin was refused because the branch moved.
    BranchMoved,
    /// A row the table's insert dialog inserted on `branch` committed in `commit`.
    RowInserted {
        branch: &'a str,
        key: Option<String>,
        values: Map<String, Value>,
        commit: &'a str,
        parent: Option<&'a str>,
    },
    /// The table's delete of `ids` on `branch` was sent.
    RowsDeleting { branch: &'a str, ids: &'a [String] },
    /// The table's delete of `ids` on `branch` committed in `commit`.
    RowsDeleted {
        branch: &'a str,
        ids: &'a [String],
        commit: &'a str,
        parent: Option<&'a str>,
    },
    /// The table's delete of `ids` was not made, or, `unknown`, may not have been.
    DeleteNotMade { ids: &'a [String], unknown: bool },
    /// The table's delete of `ids` found none of them at the head of the branch.
    DeleteFoundNothing { ids: &'a [String], several: bool },
    /// The table's tab was saved as the view `id`, and is that view now.
    BecameView(String),
}

/// The table a dialog was opened from, as the dialogs know it: where to tell it what their
/// writes did ([`Told`]), and the workspace it is in. The dialogs sit below the table: it opens
/// them and hands them this, and they know nothing else of it. Once the table is gone, it is
/// told nothing and has no workspace.
#[derive(Clone)]
pub struct TableLink {
    workspace: Rc<WorkspaceOf>,
    tell: Rc<Tell>,
}

/// The workspace the table is in, while it is open.
type WorkspaceOf = dyn Fn(&App) -> WeakEntity<Workspace>;

/// Tells the table, while it is open.
type Tell = dyn for<'a> Fn(Told<'a>, &mut App);

impl TableLink {
    pub(crate) fn new(
        workspace: impl Fn(&App) -> WeakEntity<Workspace> + 'static,
        tell: impl for<'a> Fn(Told<'a>, &mut App) + 'static,
    ) -> Self {
        TableLink {
            workspace: Rc::new(workspace),
            tell: Rc::new(tell),
        }
    }

    /// A link to no table, as one to a table that closed: for the dialogs' tests.
    #[cfg(test)]
    pub(crate) fn none() -> Self {
        TableLink::new(|_| WeakEntity::new_invalid(), |_, _| {})
    }

    /// The workspace the table is in, for a dialog's outcome that comes after it closed.
    fn workspace(&self, cx: &App) -> WeakEntity<Workspace> {
        (self.workspace)(cx)
    }

    fn tell(&self, told: Told<'_>, cx: &mut App) {
        (self.tell)(told, cx)
    }
}

struct Field {
    property: Property,
    editor: Entity<Editor>,
    error: Option<String>,
}

/// What the insert dialogs share: property fields that let go of their error as they are
/// edited, and a write whose outcome closes the dialog or says why nothing landed.
trait InsertForm: EventEmitter<DismissEvent> + Sized + 'static {
    fn fields_mut(&mut self) -> &mut Vec<Field>;
    /// Whether its write is under way, and why the last one did not land.
    fn outcome_mut(&mut self) -> (&mut bool, &mut Option<Notice>);
    /// Whether the key it inserts is being read first, and that read ([`insert_if_free`]).
    fn key_read_mut(&mut self) -> (&mut bool, &mut Option<Task<()>>);
    /// What the form holds, field by field: an insert is of the form as it was when its key
    /// was read.
    fn typed(&self, cx: &App) -> Vec<String>;
    /// Says, where the form shows its key, that the row `id` already holds it on the branch.
    fn key_taken(&mut self, id: String, cx: &App);
    /// The node that holds the key the form names, as (type, id), while the form says so: the
    /// dialog offers to open it.
    fn holder(&self) -> Option<(String, String)> {
        None
    }
    /// A field of the key was edited: what the form said of the key it held is no longer so.
    fn key_edited(&mut self) {}
    /// The dialog's title: "New" and the type.
    fn title(&self) -> String;
    /// The branch the insert writes to.
    fn branch(&self) -> &str;
    fn session(&self) -> &Entity<GraphSession>;
    /// The table the dialog was opened from.
    fn table(&self) -> &TableLink;
    /// Why nothing can be inserted here (the credential may not write), if so.
    fn blocked(&self) -> Option<&str>;
    /// Inserts what the form holds.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Tab and shift-tab move between the form's fields.
    fn focus_step(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>);

    /// ↵: inserts, unless the form takes it first.
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.submit(window, cx);
    }

    /// Closes the dialog, unless its write is under way: its outcome shows here.
    fn cancel(&mut self, cx: &mut Context<Self>) {
        let (saving, _) = self.outcome_mut();
        if !*saving {
            cx.emit(DismissEvent);
        }
    }

    /// Whether the last write's outcome is unknown and the form has not changed since: sent
    /// again as it is, an insert may land twice, so Insert waits and the dialog offers History.
    fn held_back(&mut self) -> bool {
        let (_, shown) = self.outcome_mut();
        shown
            .as_ref()
            .is_some_and(|notice| notice.tone == Tone::Unknown)
    }

    /// Drops the read of the key, when one is out: nothing is sent for it.
    fn stop_key_read(&mut self) {
        let (reading, read) = self.key_read_mut();
        if std::mem::take(reading) {
            *read = None;
        }
    }

    /// The form changed: an unknown outcome no longer holds Insert back.
    fn form_changed(&mut self) {
        let (_, shown) = self.outcome_mut();
        if shown
            .as_ref()
            .is_some_and(|notice| notice.tone == Tone::Unknown)
        {
            *shown = None;
        }
    }
}

/// The properties of `owner` a dialog takes (a Blob or a Vector is not typed in), the key
/// first then required ones when `key_first`, and why it cannot insert at all when a required
/// one is among those left out.
fn form_properties(
    owner: &str,
    mut properties: Vec<Property>,
    key_first: bool,
) -> (Vec<Property>, Option<String>) {
    let blocked = properties
        .iter()
        .find(|p| !p.nullable && !p.projectable())
        .map(|p| {
            format!(
                "{owner} needs a {} value for {}; insert it with a query.",
                p.base_type, p.name
            )
        });
    properties.retain(Property::projectable);
    properties.sort_by_key(|p| (key_first && !p.is_key, p.nullable));
    (properties, blocked)
}

/// A field for each of `properties`, which lets go of its error as it is edited.
fn property_fields<T: InsertForm>(
    properties: Vec<Property>,
    subscriptions: &mut Vec<Subscription>,
    window: &mut Window,
    cx: &mut Context<T>,
) -> Vec<Field> {
    properties
        .into_iter()
        .map(|property| {
            let editor = cx.new(|cx| {
                let mut editor = Editor::single_line(window, cx);
                editor.set_placeholder_text(&placeholder(&property), window, cx);
                editor
            });
            subscriptions.push(cx.subscribe(
                &editor,
                |this: &mut T, editor, event: &EditorEvent, cx| {
                    if let EditorEvent::BufferEdited = event {
                        let mut key = false;
                        for field in this.fields_mut() {
                            if field.editor == editor {
                                field.error = None;
                                key = field.property.is_key;
                            }
                        }
                        if key {
                            this.key_edited();
                        }
                        this.form_changed();
                        cx.notify();
                    }
                },
            ));
            Field {
                property,
                editor,
                error: None,
            }
        })
        .collect()
}

/// The fields' values, parsed for their types, an empty one left out; `None` when one does
/// not parse, which then shows why.
fn field_values(fields: &mut [Field], cx: &App) -> Option<Vec<(String, Value)>> {
    let mut values = Vec::new();
    let mut valid = true;
    for field in fields {
        let text = field.editor.read(cx).text(cx);
        match parse_input(&field.property, &text) {
            Ok(Value::Null) => {}
            Ok(value) => values.push((field.property.name.clone(), value)),
            Err(error) => {
                field.error = Some(error);
                valid = false;
            }
        }
    }
    valid.then_some(values)
}

/// What an insert dialog sends, and how it reads back.
struct Insert {
    query: BuiltQuery,
    description: String,
    /// The row the table shows where it sorts once the insert commits: its key and values.
    row: (Option<String>, Map<String, Value>),
    /// Why an insert that matched nothing inserted nothing.
    no_match: &'static str,
    /// What the dialog inserts, as its notices name it: a row, a relationship.
    what: &'static str,
}

/// Sends `insert` so that it never replaces a row (spec 004). Omnigraph takes an insert of a
/// key that exists as that row's replacement: the row keeps its id and its relationships and
/// loses every value the insert does not name. So `check`, the read of the key the insert
/// names, goes first, at the head of the branch the dialog was opened on, while the dialog
/// waits:
///
/// - a row holds the key: nothing is sent, and the form says so where it shows the key;
/// - the read did not say (it failed, was refused, named no commit): nothing is sent, and the
///   form says why;
/// - the key is free: the insert goes, bound to the commit the read was answered at, so a row
///   that takes the key in between moves the branch and the server refuses the insert.
///
/// Without a `check` (a type with no key, whose every insert is a new row with an id the
/// server gives it) the insert goes at once, unbound. Closing the dialog while the key is read
/// drops the read, and a form changed meanwhile is not the one whose key was read: either way
/// nothing is sent, and the next ↵ reads again.
fn insert_if_free<F: InsertForm + ModalView>(
    this: &mut F,
    check: Option<BuiltQuery>,
    insert: Insert,
    window: &mut Window,
    cx: &mut Context<F>,
) {
    let (session, table) = (this.session().clone(), this.table().clone());
    let branch = this.branch().to_owned();
    let Some(check) = check else {
        send_insert(&session, table, branch, insert, None, window, cx);
        return;
    };
    let read = read_key(&session, &branch, &check, cx);
    let typed = this.typed(cx);
    let task = cx.spawn_in(window, async move |this, cx| {
        let read = read.await;
        this.update_in(cx, |this, window, cx| {
            *this.key_read_mut().0 = false;
            cx.notify();
            if this.typed(cx) != typed {
                return;
            }
            match read {
                KeyRead::Free(commit) => {
                    send_insert(&session, table, branch, insert, Some(commit), window, cx)
                }
                KeyRead::Taken(id) => this.key_taken(id, cx),
                KeyRead::Unread(why) => {
                    *this.outcome_mut().1 = Some(key_unread_notice(&branch, &why))
                }
            }
        })
        .ok();
    });
    let (reading, kept) = this.key_read_mut();
    *reading = true;
    *kept = Some(task);
    cx.notify();
}

/// Sends an insert on `branch`, the branch the dialog was opened on, which its checks read,
/// and closes the dialog: the person goes on while the write is out (spec 004). `if_commit` is
/// the commit its key was read as free at, which it is bound to ([`insert_if_free`]).
/// Committed, the table shows the row where it sorts. Not made, or of unknown outcome, the same
/// dialog comes back with what was typed and why, as soon as no other dialog is open, so
/// nothing typed is lost (constitution III). A bound insert the server refused because the
/// branch moved (a 412, after any commit to the branch since the key was read, whatever it
/// changed) says so, and that inserting again reads the key again: nothing is sent again here.
fn send_insert<F: InsertForm + ModalView>(
    session: &Entity<GraphSession>,
    table: TableLink,
    branch: String,
    insert: Insert,
    if_commit: Option<String>,
    window: &mut Window,
    cx: &mut Context<F>,
) {
    let Insert {
        query,
        description,
        row: (key, values),
        no_match,
        what,
    } = insert;
    let bound = if_commit.is_some();
    let write = session.update(cx, |session, cx| {
        session.write_on(&branch, &query, if_commit, description, None, cx)
    });
    table.tell(Told::SaveStarted, cx);
    let workspace = table.workspace(cx);
    // The dialog is kept while its write is out, to come back if it is not made.
    let dialog = cx.entity();
    cx.emit(DismissEvent);
    cx.spawn_in(window, async move |_, cx| {
        let outcome = write.await;
        let result = save_result(&outcome, &branch);
        AsyncApp::update(cx, |cx| {
            if let SaveResult::Saved { commit, parent } = &result {
                let inserted = Told::RowInserted {
                    branch: &branch,
                    key,
                    values,
                    commit,
                    parent: parent.as_deref(),
                };
                table.tell(inserted, cx);
            }
            table.tell(Told::SaveFinished, cx);
        });
        let notice = match result {
            SaveResult::Saved { .. } => return,
            SaveResult::NoMatch => Notice::new(Tone::Refused, no_match),
            SaveResult::Refused(_) if bound && branch_moved(&outcome) => Notice::new(
                Tone::Conflict,
                format!(
                    "Nothing was written: {branch} changed while the {what} was being inserted. \
                     Insert again to check the key again."
                ),
            ),
            SaveResult::Refused(notice) | SaveResult::Unknown(notice) => notice,
        };
        dialog.update(cx, |dialog, cx| {
            *dialog.outcome_mut().1 = Some(notice);
            cx.notify();
        });
        // Back once no other dialog is open: one the person opened meanwhile is theirs.
        loop {
            let shown = workspace.update_in(cx, |workspace, window, cx| {
                workspace.show_modal_again(dialog.clone(), window, cx)
            });
            if !matches!(shown, Ok(false)) {
                break;
            }
            cx.background_executor().timer(DIALOG_BACK_AFTER).await;
        }
    })
    .detach();
}

/// How often a dialog whose insert was not made looks again for its turn to come back, while
/// another dialog is open.
const DIALOG_BACK_AFTER: Duration = Duration::from_millis(250);

/// "Open history", after an unknown outcome: where whether the write landed is read
/// (constitution III). The dialog stays, its values with it.
fn open_history_button(id: &'static str) -> impl IntoElement {
    studio_ui::ds::button(id, "Open history").on_click(|_, window, cx| {
        window.dispatch_action(Box::new(studio_actions::graph::OpenHistory), cx)
    })
}

/// "Open existing Person", while the form says a node already holds the key it names: that
/// node's page, in a tab. The dialog stays, its values with it, and keeps the keys: the page
/// takes the focus as it opens, and the dialog takes it back, so ⎋ still closes it.
fn open_holder_button<V: InsertForm>(
    type_name: String,
    id: String,
    cx: &mut Context<V>,
) -> impl IntoElement {
    let label = format!("Open existing {type_name}");
    studio_ui::ds::button("insert-open-existing", label).on_click(cx.listener(
        move |_, _, window, cx| {
            let node = studio_actions::graph::OpenNode {
                type_name: type_name.clone(),
                id: id.clone(),
            };
            let focused = window.focused(cx);
            window.dispatch_action(Box::new(node), cx);
            cx.defer_in(window, move |_, window, cx| {
                if let Some(focused) = &focused {
                    window.focus(focused, cx);
                }
            });
        },
    ))
}

/// `names` as a sentence lists them: "alpha", "alpha and zeta", "alpha, beta and zeta".
fn all_of(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn field_box(editor: &Entity<Editor>, invalid: bool, cx: &App) -> impl IntoElement {
    studio_ui::ds::field_frame(invalid, cx).child(studio_ui::ds::field_input(editor.clone()))
}

/// The form for a new node, generated from the node's shape: the key first, then required
/// properties, then optional ones. Blob and Vector values are not entered here. On a server
/// that checks `@card` minimums on every write (Omnigraph 0.15,
/// [`ServerFeature::CardMinimumOnEveryWrite`]), it also asks for each edge the node must have,
/// and saves the node with them in one mutation; a 0.14 server takes the node alone.
pub struct InsertRowModal {
    table: TableLink,
    session: Entity<GraphSession>,
    schema: Arc<SchemaModel>,
    type_name: String,
    branch: String,
    fields: Vec<Field>,
    /// The edges the new node must have, one field per edge its minimum asks for.
    required: Vec<Required>,
    blocked: Option<String>,
    notice: Option<Notice>,
    saving: bool,
    /// The key is being read at the head of the branch, before the insert goes.
    reading_key: bool,
    /// The node found holding the key, while the key's field says so.
    holder: Option<String>,
    focus_handle: FocusHandle,
    _key_read: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// One edge a new node must be saved with: its type, and the node at its other end.
struct Required {
    edge: String,
    endpoint: Endpoint,
}

impl EventEmitter<DismissEvent> for InsertRowModal {}

impl InsertForm for InsertRowModal {
    fn fields_mut(&mut self) -> &mut Vec<Field> {
        &mut self.fields
    }

    fn outcome_mut(&mut self) -> (&mut bool, &mut Option<Notice>) {
        (&mut self.saving, &mut self.notice)
    }

    fn key_read_mut(&mut self) -> (&mut bool, &mut Option<Task<()>>) {
        (&mut self.reading_key, &mut self._key_read)
    }

    fn typed(&self, cx: &App) -> Vec<String> {
        let fields = self.fields.iter().map(|field| &field.editor);
        let ends = self.required.iter().map(|r| &r.endpoint.editor);
        fields.chain(ends).map(|e| e.read(cx).text(cx)).collect()
    }

    /// Under the key's field, the last of a composite key's: what holds the key, that nothing
    /// was inserted, and what to do.
    fn key_taken(&mut self, id: String, _cx: &App) {
        let members: Vec<String> = self
            .fields
            .iter()
            .filter(|field| field.property.is_key)
            .map(|field| field.property.name.clone())
            .collect();
        let advice = match members.as_slice() {
            [one] => format!("Enter another {one}."),
            _ => "Change one of them.".to_owned(),
        };
        let message = format!(
            "{} already has a {} with this {}. Nothing was inserted. {advice}",
            self.branch,
            self.type_name,
            all_of(&members),
        );
        if let Some(field) = self.fields.iter_mut().rfind(|field| field.property.is_key) {
            field.error = Some(message);
        }
        self.holder = Some(id);
    }

    fn holder(&self) -> Option<(String, String)> {
        let id = self.holder.clone()?;
        Some((self.type_name.clone(), id))
    }

    fn key_edited(&mut self) {
        if self.holder.take().is_some() {
            for field in self.fields.iter_mut().filter(|field| field.property.is_key) {
                field.error = None;
            }
        }
    }

    fn title(&self) -> String {
        format!("New {}", self.type_name)
    }

    fn branch(&self) -> &str {
        &self.branch
    }

    fn session(&self) -> &Entity<GraphSession> {
        &self.session
    }

    fn table(&self) -> &TableLink {
        &self.table
    }

    fn blocked(&self) -> Option<&str> {
        self.blocked.as_deref()
    }

    /// ↵ picks the highlighted node in a relationship's field, and inserts otherwise.
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.confirm_pick(window, cx) {
            self.submit(window, cx);
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.reading_key || self.blocked.is_some() || self.held_back() {
            return;
        }
        let values = field_values(&mut self.fields, cx);
        let mut ends = Vec::new();
        let mut valid = values.is_some();
        for required in &mut self.required {
            let id = required.endpoint.editor.read(cx).text(cx).trim().to_owned();
            if id.is_empty() {
                required.endpoint.error = Some(format!("Pick a {}.", required.endpoint.type_name));
                valid = false;
            } else if ends.contains(&(required.edge.clone(), id.clone())) {
                // A minimum above 1 counts distinct edges: the same end twice is one edge (or
                // two parallel ones), so it would not meet the minimum.
                required.endpoint.error = Some(format!(
                    "Pick another {}: each {} needs its own.",
                    required.endpoint.type_name, required.edge
                ));
                valid = false;
            }
            ends.push((required.edge.clone(), id));
        }
        let Some(values) = values.filter(|_| valid) else {
            cx.notify();
            return;
        };
        let key_name = self
            .schema
            .node(&self.type_name)
            .and_then(|node| node.key.clone());
        let key_value = key_name
            .as_ref()
            .and_then(|key| values.iter().find(|(name, _)| name == key))
            .map(|(_, value)| value.clone());
        let built = (|| {
            let mut parts = vec![builder::insert_node(
                &self.schema,
                &self.type_name,
                &values,
            )?];
            if !ends.is_empty() {
                // The new node is named by its key's value, which the form requires.
                let id = match &key_value {
                    Some(Value::String(id)) => id.clone(),
                    Some(other) => other.to_string(),
                    None => {
                        return Err(gq_language::builder::BuildError::NoValues(
                            self.type_name.clone(),
                        ));
                    }
                };
                for (edge, to) in &ends {
                    parts.push(builder::insert_edge(&self.schema, edge, &id, to, &[])?);
                }
            }
            Ok(graph_store::fixes::compose("studio_insert", parts))
        })();
        // The whole key, read before the insert goes ([`insert_if_free`]). The edges saved with
        // the node start at it, so where the read finds no such node none of them is there to
        // replace either, and the one mutation, bound to that read, covers them.
        let built = built.and_then(|query| {
            let check = builder::node_key_taken(&self.schema, &self.type_name, &values)?;
            Ok((query, check))
        });
        let (query, check) = match built {
            Ok(built) => built,
            Err(error) => {
                self.notice = Some(Notice::new(Tone::Invalid, error.to_string()));
                cx.notify();
                return;
            }
        };
        let key = key_value
            .as_ref()
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut description = match &key {
            Some(key) => format!("Insert {} {key}", self.type_name),
            None => format!("Insert {}", self.type_name),
        };
        if !ends.is_empty() {
            let with: Vec<String> = ends
                .iter()
                .map(|(edge, to)| format!("{edge} → {to}"))
                .collect();
            description = format!("{description} with {}", with.join(", "));
        }
        // Not `saving`: the dialog closes as the write goes ([`send_insert`]).
        self.notice = None;
        let insert = Insert {
            query,
            description,
            row: (key, values.into_iter().collect()),
            no_match: "Nothing was inserted.",
            what: "row",
        };
        // What the form said of the key the last time it was read is read again now.
        self.key_edited();
        insert_if_free(self, check, insert, window, cx);
    }

    /// Tab and shift-tab move through the properties, then the relationships.
    fn focus_step(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let mut handles: Vec<FocusHandle> = self
            .fields
            .iter()
            .map(|f| f.editor.focus_handle(cx))
            .collect();
        handles.extend(
            self.required
                .iter()
                .map(|r| r.endpoint.editor.focus_handle(cx)),
        );
        if handles.is_empty() {
            return;
        }
        let current = handles
            .iter()
            .position(|handle| handle.is_focused(window))
            .unwrap_or(0) as isize;
        let next = (current + step).rem_euclid(handles.len() as isize) as usize;
        window.focus(&handles[next], cx);
    }
}

impl ModalView for InsertRowModal {
    /// Closed while its key is read: the read is dropped, and nothing is sent.
    fn on_before_dismiss(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        self.stop_key_read();
        true
    }
}

impl Focusable for InsertRowModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.fields
            .first()
            .map(|field| field.editor.focus_handle(cx))
            .unwrap_or_else(|| self.focus_handle.clone())
    }
}

impl NodeFields for InsertRowModal {
    type Slot = usize;

    fn slots(&self) -> Vec<usize> {
        (0..self.required.len()).collect()
    }

    fn endpoint(&self, slot: usize) -> &Endpoint {
        &self.required[slot].endpoint
    }

    fn endpoint_mut(&mut self, slot: usize) -> &mut Endpoint {
        &mut self.required[slot].endpoint
    }

    fn slot_id(slot: usize) -> usize {
        slot
    }

    fn searched(&self) -> (Entity<GraphSession>, Option<String>) {
        (self.session.clone(), None)
    }

    fn after_pick(&self, slot: usize, cx: &App) -> Option<FocusHandle> {
        self.required
            .get(slot + 1)
            .map(|next| next.endpoint.editor.focus_handle(cx))
    }
}

impl InsertRowModal {
    pub fn new(
        table: TableLink,
        session: Entity<GraphSession>,
        schema: Arc<SchemaModel>,
        type_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let branch = session.read(cx).branch.clone();
        let node = schema.node(&type_name);
        let properties: Vec<Property> =
            node.map(|node| node.properties.clone()).unwrap_or_default();
        let (properties, blocked) = form_properties(&type_name, properties, true);
        let checks_card = session
            .read(cx)
            .features(cx)
            .has(ServerFeature::CardMinimumOnEveryWrite);
        let (needed, card_blocked) = if checks_card {
            required_relationships(&schema, &type_name)
        } else {
            (Vec::new(), None)
        };
        let mut subscriptions = Vec::new();
        let fields = property_fields(properties, &mut subscriptions, window, cx);
        let required = needed
            .into_iter()
            .enumerate()
            .map(|(slot, (edge, target))| Required {
                endpoint: new_endpoint(slot, target, &mut subscriptions, window, cx),
                edge,
            })
            .collect();
        Self {
            table,
            session,
            schema,
            type_name,
            branch,
            fields,
            required,
            blocked: blocked.or(card_blocked),
            notice: None,
            saving: false,
            reading_key: false,
            holder: None,
            focus_handle: cx.focus_handle(),
            _key_read: None,
            _subscriptions: subscriptions,
        }
    }
}

/// The edges a new `type_name` must be saved with, as (edge, target type), one for each edge a
/// minimum asks for; and why the dialog cannot save one at all: the node has no single key to
/// name it by in its edges, or a required edge has a property the dialog does not take.
fn required_relationships(
    schema: &SchemaModel,
    type_name: &str,
) -> (Vec<(String, String)>, Option<String>) {
    let required = schema.required_edges(type_name);
    if required.is_empty() {
        return (Vec::new(), None);
    }
    let names = || {
        required
            .iter()
            .map(|edge| edge.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if schema
        .node(type_name)
        .and_then(|node| node.key.as_ref())
        .is_none()
    {
        return (
            Vec::new(),
            Some(format!(
                "Each {type_name} needs {}, saved with it, and has no single key to name it by; \
                 insert it with a query.",
                names()
            )),
        );
    }
    if let Some(edge) = required
        .iter()
        .find(|edge| edge.properties.iter().any(|p| !p.nullable))
    {
        return (
            Vec::new(),
            Some(format!(
                "Each {type_name} needs a {} saved with it, which takes values this dialog does \
                 not; insert it with a query.",
                edge.name
            )),
        );
    }
    let needed = required
        .iter()
        .flat_map(|edge| {
            std::iter::repeat_n((edge.name.clone(), edge.to.clone()), edge.min as usize)
        })
        .collect();
    (needed, None)
}

fn placeholder(property: &Property) -> String {
    if let Some(values) = &property.enum_values {
        return values.join(" · ");
    }
    let example = match property.kind {
        ScalarKind::Date => "YYYY-MM-DD",
        ScalarKind::DateTime => "YYYY-MM-DDTHH:MM:SSZ",
        ScalarKind::Integer => "a whole number",
        ScalarKind::Float => "a number",
        ScalarKind::Bool => "true or false",
        _ => "",
    };
    match (property.list, example.is_empty()) {
        (true, _) => "comma-separated".into(),
        (false, true) => String::new(),
        (false, false) => example.into(),
    }
}

/// One property's label line, input and error.
fn render_field(field: &Field, cx: &App) -> AnyElement {
    let p = &field.property;
    let required = !p.nullable;
    v_flex()
        .gap(px(studio_ui::ds::space::XS))
        .child(
            h_flex()
                .gap(px(studio_ui::ds::space::MD))
                .child(studio_ui::ds::text::body(p.name.clone()))
                .child(studio_ui::ds::text::meta(p.display_type()))
                .when(p.is_key, |d| {
                    d.child(studio_ui::ds::text::meta("key").color(Color::Accent))
                })
                .when(required && !p.is_key, |d| {
                    d.child(studio_ui::ds::text::meta("required"))
                }),
        )
        .child(field_box(&field.editor, field.error.is_some(), cx))
        .children(field.error.clone().map(studio_ui::ds::text::error_note))
        .into_any_element()
}

impl Render for InsertRowModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let required: Vec<AnyElement> = (0..self.required.len())
            .map(|slot| {
                let label = self.required[slot].edge.clone();
                self.render_endpoint(slot, &label, window, cx)
            })
            .collect();
        insert_dialog(self, "InsertRowModal", (Vec::new(), required), cx)
    }
}

/// An insert dialog: its title over the branch it writes to; `leading` (an edge's endpoints),
/// the property fields, then `trailing` (a new node's required relationships); why it cannot
/// insert, and the last write's outcome; and Cancel, History while that outcome is unknown, the
/// node that holds the key while the form says one does, and Insert, which waits while the key
/// is read. `context` is its key context.
fn insert_dialog<V: InsertForm>(
    this: &mut V,
    context: &'static str,
    (leading, trailing): (Vec<AnyElement>, Vec<AnyElement>),
    cx: &mut Context<V>,
) -> Div {
    let fields: Vec<AnyElement> = this
        .fields_mut()
        .iter()
        .map(|field| render_field(field, cx))
        .collect();
    let unknown = this.held_back();
    let (saving, notice) = {
        let (saving, notice) = this.outcome_mut();
        (*saving, notice.clone())
    };
    let reading = *this.key_read_mut().0;
    let holder = this.holder();
    let blocked = this.blocked().map(str::to_owned);
    let insert = match (saving, reading) {
        (true, _) => "Inserting…",
        (false, true) => "Checking the key…",
        (false, false) => "Insert",
    };
    modal(cx)
        .key_context(context)
        .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| this.confirm(window, cx)))
        .on_action(cx.listener(|this, _: &menu::Cancel, _, cx| this.cancel(cx)))
        .on_action(
            cx.listener(|this, _: &menu::SelectNext, window, cx| this.focus_step(1, window, cx)),
        )
        .on_action(
            cx.listener(|this, _: &menu::SelectPrevious, window, cx| {
                this.focus_step(-1, window, cx)
            }),
        )
        .child(
            ModalHeader::new(this.title())
                .meta(write_target(
                    this.session().read(cx).write_scope(this.branch(), cx),
                    cx,
                ))
                .close_disabled(saving)
                .on_close(cx.listener(|this, _, _, cx| this.cancel(cx))),
        )
        .child(
            modal_body()
                .children(leading)
                .children(fields)
                .children(trailing)
                .children(blocked.clone().map(studio_ui::ds::text::error))
                .children(notice.map(|notice| {
                    studio_ui::ds::text::body(notice.message).color(notice.tone.color())
                })),
        )
        .child(
            modal_footer(cx)
                .child(
                    cancel_button("cancel-insert")
                        .disabled(saving)
                        .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                )
                .when(unknown, |footer| {
                    footer.child(open_history_button("insert-history"))
                })
                .children(holder.map(|(type_name, id)| open_holder_button(type_name, id, cx)))
                .child(
                    action_button("insert", insert)
                        .disabled(saving || reading || blocked.is_some() || unknown)
                        .key_binding(ui::KeyBinding::for_action(&menu::Confirm, cx))
                        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                ),
        )
}

/// A field that names a node of `type_name`, searched by id or label while it is typed: an
/// edge's end, or a relationship a new node is saved with.
struct Endpoint {
    type_name: String,
    editor: Entity<Editor>,
    /// The nodes the field offers; the first is highlighted, so ↵ picks it.
    offers: Offers,
    /// The id last picked from the list; typing it again does not search.
    picked: Option<String>,
    /// Counts searches, so an answer for older text is dropped.
    generation: u64,
    search: Option<Task<()>>,
    /// The text `offers` answers; while it differs from the field, a search is out.
    answers: Option<String>,
    error: Option<String>,
}

/// A node field for `slot`, which lets go of its error and searches as it is edited.
fn new_endpoint<T: NodeFields + InsertForm>(
    slot: T::Slot,
    type_name: String,
    subscriptions: &mut Vec<Subscription>,
    window: &mut Window,
    cx: &mut Context<T>,
) -> Endpoint {
    let editor = cx.new(|cx| {
        let mut editor = Editor::single_line(window, cx);
        editor.set_placeholder_text(&format!("A {type_name}, by name or id"), window, cx);
        editor
    });
    subscriptions.push(
        cx.subscribe(&editor, move |this: &mut T, _, event: &EditorEvent, cx| {
            if let EditorEvent::BufferEdited = event {
                this.endpoint_mut(slot).error = None;
                this.form_changed();
                this.search(slot, cx);
            }
        }),
    );
    Endpoint {
        type_name,
        editor,
        offers: Offers::default(),
        picked: None,
        generation: 0,
        search: None,
        // An empty field answers itself: nothing is being looked up.
        answers: Some(String::new()),
        error: None,
    }
}

/// A form with node fields ([`Endpoint`]), each in a slot: search as typed, ↑/↓ through what is
/// offered, ↵ to pick.
trait NodeFields: Sized + 'static {
    type Slot: Copy + PartialEq + 'static;
    fn slots(&self) -> Vec<Self::Slot>;
    fn endpoint(&self, slot: Self::Slot) -> &Endpoint;
    fn endpoint_mut(&mut self, slot: Self::Slot) -> &mut Endpoint;
    /// A number for the slot, for its suggestions' element ids.
    fn slot_id(slot: Self::Slot) -> usize;
    /// The session searches read, and the commit, when the form reads one.
    fn searched(&self) -> (Entity<GraphSession>, Option<String>);
    /// What takes focus once a node is picked in `slot`.
    fn after_pick(&self, slot: Self::Slot, cx: &App) -> Option<FocusHandle>;

    /// The slot whose field has focus.
    fn focused_slot(&self, window: &Window, cx: &App) -> Option<Self::Slot> {
        self.slots().into_iter().find(|slot| {
            self.endpoint(*slot)
                .editor
                .focus_handle(cx)
                .is_focused(window)
        })
    }

    /// ↵ in a node field picks its highlighted node; whether it did. While the field's search
    /// is out it waits, saying it did: the nodes offered were found for earlier text.
    fn confirm_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(slot) = self.focused_slot(window, cx) else {
            return false;
        };
        let endpoint = self.endpoint(slot);
        let typed = endpoint.editor.read(cx).text(cx);
        if endpoint.answers.as_deref() != Some(typed.trim()) {
            return true;
        }
        match endpoint.offers.highlighted() {
            Some(index) => {
                self.pick(slot, index, window, cx);
                true
            }
            None => false,
        }
    }

    /// Searches the slot's type for its text once typing pauses.
    fn search(&mut self, slot: Self::Slot, cx: &mut Context<Self>) {
        let (session, snapshot) = self.searched();
        let endpoint = self.endpoint_mut(slot);
        let text = endpoint.editor.read(cx).text(cx).trim().to_owned();
        endpoint.generation += 1;
        let generation = endpoint.generation;
        if text.is_empty() || endpoint.picked.as_deref() == Some(text.as_str()) {
            endpoint.offers.clear();
            endpoint.search = None;
            endpoint.answers = Some(text);
            cx.notify();
            return;
        }
        endpoint.picked = None;
        let search = suggest::search_nodes(&session, &endpoint.type_name, &text, snapshot, cx);
        endpoint.search = Some(cx.spawn(async move |this, cx| {
            let result = search.await;
            this.update(cx, |this, cx| {
                let endpoint = this.endpoint_mut(slot);
                if endpoint.generation != generation {
                    return;
                }
                // A failed search offers nothing, not what an earlier one found.
                match result {
                    Ok(hits) => endpoint.offers.set(suggest::from_hits(&hits), true),
                    Err(_) => endpoint.offers.clear(),
                }
                endpoint.answers = Some(text);
                cx.notify();
            })
            .ok();
        }));
    }

    /// ↑/↓ in a node field: highlights another node.
    fn move_suggestion(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(slot) = self.focused_slot(window, cx) else {
            return;
        };
        if self.endpoint_mut(slot).offers.step(step) {
            cx.notify();
        }
    }

    /// Puts a node's id in its field and moves to the next field.
    fn pick(
        &mut self,
        slot: Self::Slot,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let endpoint = self.endpoint_mut(slot);
        let Some(suggestion) = endpoint.offers.get(index).cloned() else {
            return;
        };
        endpoint.picked = Some(suggestion.value.clone());
        endpoint.offers.clear();
        let editor = endpoint.editor.clone();
        editor.update(cx, |editor, cx| {
            editor.set_text(suggestion.value, window, cx);
            // Not `move_to_end`: in a single-line editor it only propagates, and the ↵ that
            // picked would then also be typed into the field.
            let end = editor.buffer().read(cx).read(cx).len();
            editor.change_selections(Default::default(), window, cx, |s| {
                s.select_ranges(vec![end..end])
            });
        });
        if let Some(next) = self.after_pick(slot, cx) {
            window.focus(&next, cx);
        }
        cx.notify();
    }

    fn render_endpoint(
        &self,
        slot: Self::Slot,
        label: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let endpoint = self.endpoint(slot);
        let focused = endpoint.editor.focus_handle(cx).is_focused(window);
        let offers = (focused && !endpoint.offers.is_empty()).then(|| {
            let pick = cx.listener(move |this, index: &usize, window, cx| {
                this.pick(slot, *index, window, cx)
            });
            studio_ui::ds::row_list(cx)
                .id(("endpoint-suggestions", Self::slot_id(slot)))
                .max_h(px(studio_ui::ds::size::LIST_MAX_HEIGHT))
                .overflow_y_scroll()
                .children(endpoint.offers.rows(
                    "endpoint-suggestion",
                    Rc::new(move |index, window, cx| pick(&index, window, cx)),
                    cx,
                ))
        });
        v_flex()
            .gap(px(studio_ui::ds::space::XS))
            .child(
                h_flex()
                    .gap(px(studio_ui::ds::space::MD))
                    .child(studio_ui::ds::text::body(label.to_owned()))
                    .child(studio_ui::ds::text::meta(endpoint.type_name.clone()))
                    .child(studio_ui::ds::text::meta("required")),
            )
            .child(
                div()
                    .key_context("EdgeEndpoint")
                    .on_action(cx.listener(|this, _: &SelectNextSuggestion, window, cx| {
                        this.move_suggestion(1, window, cx)
                    }))
                    .on_action(
                        cx.listener(|this, _: &SelectPreviousSuggestion, window, cx| {
                            this.move_suggestion(-1, window, cx)
                        }),
                    )
                    .child(field_box(&endpoint.editor, endpoint.error.is_some(), cx)),
            )
            .children(offers)
            .children(endpoint.error.clone().map(studio_ui::ds::text::error_note))
            .into_any_element()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    From,
    To,
}

/// The form for a new edge: its source and target nodes, picked by search, then its
/// properties. An unkeyed edge gets its id from the engine, so the table shows it after a read.
pub struct InsertEdgeModal {
    table: TableLink,
    session: Entity<GraphSession>,
    schema: Arc<SchemaModel>,
    edge_name: String,
    branch: String,
    snapshot: Option<String>,
    from: Endpoint,
    to: Endpoint,
    fields: Vec<Field>,
    blocked: Option<String>,
    notice: Option<Notice>,
    saving: bool,
    /// The key of a keyed edge is being read at the head of the branch, before the insert goes.
    reading_key: bool,
    _key_read: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DismissEvent> for InsertEdgeModal {}

impl InsertForm for InsertEdgeModal {
    fn fields_mut(&mut self) -> &mut Vec<Field> {
        &mut self.fields
    }

    fn outcome_mut(&mut self) -> (&mut bool, &mut Option<Notice>) {
        (&mut self.saving, &mut self.notice)
    }

    fn key_read_mut(&mut self) -> (&mut bool, &mut Option<Task<()>>) {
        (&mut self.reading_key, &mut self._key_read)
    }

    fn typed(&self, cx: &App) -> Vec<String> {
        let ends = [&self.from.editor, &self.to.editor].into_iter();
        let fields = self.fields.iter().map(|field| &field.editor);
        ends.chain(fields).map(|e| e.read(cx).text(cx)).collect()
    }

    /// An edge's key is its two ends and any property the key names, so the form says it of
    /// all of them at once, under its fields.
    fn key_taken(&mut self, _id: String, cx: &App) {
        let Some(edge) = self.schema.edge(&self.edge_name) else {
            return;
        };
        let (from, to) = (self.from.editor.read(cx), self.to.editor.read(cx));
        let message = edge_taken_message(
            &self.branch,
            edge,
            from.text(cx).trim(),
            to.text(cx).trim(),
            ("Inserting", "inserted"),
        );
        self.notice = Some(Notice::new(
            Tone::Invalid,
            format!("{message} To replace it, delete it first."),
        ));
    }

    fn title(&self) -> String {
        format!("New {}", self.edge_name)
    }

    fn branch(&self) -> &str {
        &self.branch
    }

    fn session(&self) -> &Entity<GraphSession> {
        &self.session
    }

    fn table(&self) -> &TableLink {
        &self.table
    }

    fn blocked(&self) -> Option<&str> {
        self.blocked.as_deref()
    }

    /// ↵ picks the highlighted node in an endpoint field, and inserts otherwise. While the
    /// field's search is out it waits: the nodes offered were found for earlier text.
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.confirm_pick(window, cx) {
            self.submit(window, cx);
        }
    }
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.reading_key || self.blocked.is_some() || self.held_back() {
            return;
        }
        let mut valid = true;
        let mut ends = Vec::new();
        for end in [End::From, End::To] {
            let endpoint = self.endpoint_mut(end);
            let id = endpoint.editor.read(cx).text(cx).trim().to_owned();
            if id.is_empty() {
                endpoint.error = Some(format!("Pick a {}.", endpoint.type_name));
                valid = false;
            }
            ends.push(id);
        }
        let values = field_values(&mut self.fields, cx);
        let Some(values) = values.filter(|_| valid) else {
            cx.notify();
            return;
        };
        let (from, to) = (ends[0].clone(), ends[1].clone());
        // A keyed edge's key is read before the insert goes, which would replace the edge that
        // holds it; an edge without a key has none to read, and its insert only adds
        // ([`insert_if_free`]).
        let (schema, edge) = (&self.schema, &self.edge_name);
        let built = builder::insert_edge(schema, edge, &from, &to, &values).and_then(|query| {
            let check = builder::edge_key_taken(schema, edge, &from, &to, &values)?;
            Ok((query, check))
        });
        let (query, check) = match built {
            Ok(built) => built,
            Err(error) => {
                self.notice = Some(Notice::new(Tone::Invalid, error.to_string()));
                cx.notify();
                return;
            }
        };
        // Not `saving`: the dialog closes as the write goes ([`send_insert`]).
        self.notice = None;
        let insert = Insert {
            query,
            description: format!("Insert {} {from} → {to}", self.edge_name),
            row: (None, Map::new()),
            no_match: "Nothing was inserted: check that both nodes exist on this branch.",
            what: "relationship",
        };
        insert_if_free(self, check, insert, window, cx);
    }

    /// Tab and shift-tab move through the endpoints, then the properties.
    fn focus_step(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let mut handles = vec![
            self.from.editor.focus_handle(cx),
            self.to.editor.focus_handle(cx),
        ];
        handles.extend(self.fields.iter().map(|f| f.editor.focus_handle(cx)));
        let current = handles
            .iter()
            .position(|handle| handle.is_focused(window))
            .unwrap_or(0) as isize;
        let next = (current + step).rem_euclid(handles.len() as isize) as usize;
        window.focus(&handles[next], cx);
    }
}

impl ModalView for InsertEdgeModal {
    /// Closed while its key is read: the read is dropped, and nothing is sent.
    fn on_before_dismiss(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        self.stop_key_read();
        true
    }
}

impl Focusable for InsertEdgeModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.from.editor.focus_handle(cx)
    }
}

impl InsertEdgeModal {
    pub fn new(
        table: TableLink,
        session: Entity<GraphSession>,
        schema: Arc<SchemaModel>,
        edge_name: String,
        snapshot: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let branch = session.read(cx).branch.clone();
        let edge = schema.edge(&edge_name).cloned();
        let (from_type, to_type) = edge
            .as_ref()
            .map(|edge| (edge.from.clone(), edge.to.clone()))
            .unwrap_or_default();
        let properties: Vec<Property> = edge.map(|edge| edge.properties).unwrap_or_default();
        let (properties, blocked) = form_properties(&edge_name, properties, false);
        let mut subscriptions = Vec::new();
        let from = new_endpoint(End::From, from_type, &mut subscriptions, window, cx);
        let to = new_endpoint(End::To, to_type, &mut subscriptions, window, cx);
        let fields = property_fields(properties, &mut subscriptions, window, cx);
        Self {
            table,
            session,
            schema,
            edge_name,
            branch,
            snapshot,
            from,
            to,
            fields,
            blocked,
            notice: None,
            saving: false,
            reading_key: false,
            _key_read: None,
            _subscriptions: subscriptions,
        }
    }
}

impl NodeFields for InsertEdgeModal {
    type Slot = End;

    fn slots(&self) -> Vec<End> {
        vec![End::From, End::To]
    }

    fn endpoint(&self, slot: End) -> &Endpoint {
        match slot {
            End::From => &self.from,
            End::To => &self.to,
        }
    }

    fn endpoint_mut(&mut self, slot: End) -> &mut Endpoint {
        match slot {
            End::From => &mut self.from,
            End::To => &mut self.to,
        }
    }

    fn slot_id(slot: End) -> usize {
        slot as usize
    }

    fn searched(&self) -> (Entity<GraphSession>, Option<String>) {
        (self.session.clone(), self.snapshot.clone())
    }

    fn after_pick(&self, slot: End, cx: &App) -> Option<FocusHandle> {
        match slot {
            End::From => Some(self.to.editor.focus_handle(cx)),
            End::To => self.fields.first().map(|f| f.editor.focus_handle(cx)),
        }
    }
}

impl Render for InsertEdgeModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let from = self.render_endpoint(End::From, "From", window, cx);
        let to = self.render_endpoint(End::To, "To", window, cx);
        insert_dialog(self, "InsertEdgeModal", (vec![from, to], Vec::new()), cx)
    }
}

/// A row the delete dialog removes: its id, its label when its type has one, and an edge's
/// source and target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteTarget {
    pub id: String,
    pub label: Option<String>,
    pub endpoints: Option<(String, String)>,
}

impl DeleteTarget {
    fn name(&self) -> String {
        match (&self.endpoints, &self.label) {
            (Some((from, to)), _) => format!("{from} → {to}"),
            (None, Some(label)) if !label.is_empty() => label.clone(),
            _ => self.id.clone(),
        }
    }
}

/// How many dependents the dialog names before "and N more".
const DEPENDENTS_NAMED: usize = 6;

/// Deleting rows (spec 004, constitution IV): the picked rows, or the cursor's. Before it is
/// sent the dialog reads what else the delete removes: a node's relationships go with it, and
/// a node that needs one of them (`@card(n..)`) goes too, listed here, all in one commit. The
/// plan reads at the branch's newest commit the session holds, and the delete is not bound to a
/// commit: other writers' commits do not refuse it, and the server refuses one that would leave
/// a node without a relationship it needs (spec 004, 2026-11-13). ↵ deletes. The toast offers
/// Undo when Undo can bring it all back; when it cannot, the dialog says so before it is sent.
pub struct DeleteRowModal {
    table: TableLink,
    session: Entity<GraphSession>,
    schema: Arc<SchemaModel>,
    type_name: String,
    branch: String,
    targets: Vec<DeleteTarget>,
    /// Relationships rather than nodes: nothing depends on them.
    edges: bool,
    /// The commit the plan reads at: the branch's newest the session holds, else the table's.
    plan_at: Option<String>,
    /// What a node delete removes, read before it is offered.
    plan: Loadable<DeletePlan>,
    /// Why Undo could not restore this delete, once known; the dialog then says it cannot be
    /// undone.
    undo_unavailable: Option<String>,
    notice: Option<Notice>,
    focus_handle: FocusHandle,
    _plan: Option<Task<()>>,
    /// How far the plan has got: the reads it sent and those answered, shown while it reads.
    progress: deletes::PlanProgress,
    /// Draws the progress again while the plan reads.
    _progress: Option<Task<()>>,
}

impl EventEmitter<DismissEvent> for DeleteRowModal {}

/// The dialog closes as the delete goes, so no write is ever waiting in it (spec 004): its
/// outcome is the table's and the session's to show.
impl ModalView for DeleteRowModal {}

impl Focusable for DeleteRowModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl DeleteRowModal {
    #[expect(clippy::too_many_arguments)]
    pub fn new(
        table: TableLink,
        session: Entity<GraphSession>,
        schema: Arc<SchemaModel>,
        type_name: String,
        kind: TableKind,
        targets: Vec<DeleteTarget>,
        if_commit: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let branch = session.read(cx).branch.clone();
        // What the delete removes is read where it will be applied: the branch's newest commit.
        // The table's own commit, behind it on a busy branch, would neither find what depends
        // on the rows now nor use the session's totals, which are held at the newest.
        let plan_at = session
            .read(cx)
            .head(&branch)
            .map(str::to_owned)
            .or(if_commit);
        // The table's kind, not the schema's first match: a node type and an edge type may
        // share a name, and the table shows the one it was opened on.
        let edges = kind == TableKind::Edge;
        let mut this = Self {
            table,
            session,
            schema,
            type_name,
            branch,
            targets,
            edges,
            plan_at,
            plan: Loadable::NotLoaded,
            undo_unavailable: None,
            notice: None,
            focus_handle: cx.focus_handle(),
            _plan: None,
            progress: deletes::PlanProgress::default(),
            _progress: None,
        };
        if edges {
            // A relationship delete removes the relationships picked and nothing else, so what
            // Undo would put back is counted here: no more than it puts back in one commit.
            let picked = this.targets.len();
            let past_cap = (picked > UNDO_CAP).then(|| {
                format!(
                    "It removes {} relationships, more than the {} Undo puts back in one commit.",
                    studio_ui::group_digits(picked),
                    studio_ui::group_digits(UNDO_CAP)
                )
            });
            let unrestorable = this.schema.edge(&this.type_name).and_then(|edge| {
                edge.properties.iter().find(|p| !p.projectable()).map(|p| {
                    format!(
                        "{}.{} holds {} values, which Undo cannot restore.",
                        edge.name, p.name, p.base_type
                    )
                })
            });
            this.undo_unavailable = unrestorable.or(past_cap);
        } else {
            this.start_plan(window, cx);
        }
        this
    }

    /// Reads what deleting the nodes takes with them.
    fn start_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.plan = Loadable::Loading;
        self.progress = deletes::PlanProgress::default();
        let ids = self.targets.iter().map(|t| t.id.clone()).collect();
        let plan = deletes::plan_node_delete(
            self.session.clone(),
            self.schema.clone(),
            self.type_name.clone(),
            ids,
            self.plan_at.clone(),
            self.progress.clone(),
            cx,
        );
        // The count of reads answered, drawn again twice a second while the plan reads: a plan
        // on a large graph takes a while, and a line that moves says it is not stuck.
        self._progress = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let reading = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.plan.is_loading()
                    })
                    .unwrap_or(false);
                if !reading {
                    break;
                }
            }
        }));
        self._plan = Some(cx.spawn_in(window, async move |this, cx| {
            let plan = plan.await;
            this.update(cx, |this, cx| {
                match plan {
                    Ok(plan) => {
                        this.undo_unavailable = plan.undo_unavailable.clone();
                        this.plan = Loadable::Loaded(plan);
                    }
                    Err(error) => this.plan = Loadable::Failed(error.to_string()),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn ready(&self) -> bool {
        self.edges || matches!(self.plan, Loadable::Loaded(_))
    }

    /// The deleted rows in a few words: "Acme", "3 Company rows".
    fn what(&self) -> String {
        match self.targets.as_slice() {
            [one] => one.name(),
            many if self.edges => format!("{} {} relationships", many.len(), self.type_name),
            many => format!("{} {} rows", many.len(), self.type_name),
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready() {
            return;
        }
        let ids: Vec<String> = self.targets.iter().map(|t| t.id.clone()).collect();
        let (built, dependents) = match &self.plan {
            Loadable::Loaded(plan) => (plan.query(&self.schema), plan.dependents.len()),
            _ => (
                builder::delete_edges(&self.schema, &self.type_name, &ids),
                0,
            ),
        };
        let query = match built {
            Ok(query) => query,
            Err(error) => {
                self.notice = Some(Notice::new(Tone::Invalid, error.to_string()));
                cx.notify();
                return;
            }
        };
        // Every node the delete removes, for their drafts; the table's own rows leave it.
        let removed: Vec<(String, String)> = match &self.plan {
            Loadable::Loaded(plan) => plan
                .nodes
                .iter()
                .flat_map(|(t, ids)| ids.iter().map(move |id| (t.clone(), id.clone())))
                .collect(),
            _ => Vec::new(),
        };
        let own: Vec<String> = match &self.plan {
            Loadable::Loaded(plan) => plan
                .nodes
                .iter()
                .filter(|(t, _)| *t == self.type_name)
                .flat_map(|(_, ids)| ids.clone())
                .collect(),
            _ => ids,
        };
        let what = match dependents {
            0 => self.what(),
            n => format!("{} and {n} that needed them", self.what()),
        };
        let description = format!("Delete {} {}", self.type_name, what);
        // The outcome's toast offers Undo when Undo can put it all back.
        let follow_up = self
            .undo_unavailable
            .is_none()
            .then_some(FollowUp::UndoDelete);
        let (branch, session) = (self.branch.clone(), self.session.clone());
        // Not bound to a commit: a delete names its nodes, or its relationships, by id, and the
        // server checks every relationship a node needs as it applies it, so a commit of
        // another writer since the plan read changes nothing it relies on.
        let write = self.session.update(cx, |session, cx| {
            session.write_on(&branch, &query, None, description, follow_up, cx)
        });
        let table = self.table.clone();
        // The rows leave the table now and the dialog closes: the person goes on while the
        // write is out, and the rows come back if it is refused (spec 004, constitution III).
        table.tell(Told::SaveStarted, cx);
        let deleting = Told::RowsDeleting {
            branch: &branch,
            ids: &own,
        };
        table.tell(deleting, cx);
        let several = self.targets.len() > 1 || dependents > 0;
        cx.emit(DismissEvent);
        cx.spawn_in(window, async move |_, cx| {
            let outcome = write.await;
            let result = save_result(&outcome, &branch);
            let moved = matches!(&outcome, graph_client::WriteOutcome::Refused(error)
                if error.status == 412 || error.body.precondition_failure.is_some());
            if let SaveResult::Saved { .. } = &result {
                session.update(cx, |session, cx| {
                    // The deleted rows' drafts on the branch they were deleted from, though
                    // the window moved to another branch meanwhile.
                    let keys: Vec<DraftKey> = session
                        .drafts_on(&branch)
                        .filter(|(key, _)| {
                            removed
                                .iter()
                                .any(|(t, id)| key.type_name == *t && key.id == *id)
                        })
                        .map(|(key, _)| key.clone())
                        .collect();
                    for key in &keys {
                        session.remove_draft_on(&branch, key, cx);
                    }
                });
            }
            // A refused or unknown outcome has its toast from the session's log; a delete that
            // found nothing has the table's.
            AsyncApp::update(cx, |cx| {
                let ids = &own;
                match &result {
                    SaveResult::Saved { commit, parent } => {
                        let deleted = Told::RowsDeleted {
                            branch: &branch,
                            ids,
                            commit,
                            parent: parent.as_deref(),
                        };
                        table.tell(deleted, cx);
                    }
                    SaveResult::NoMatch => {
                        table.tell(Told::DeleteFoundNothing { ids, several }, cx)
                    }
                    SaveResult::Refused(_) => {
                        let unknown = false;
                        table.tell(Told::DeleteNotMade { ids, unknown }, cx);
                        if moved {
                            table.tell(Told::BranchMoved, cx);
                        }
                    }
                    SaveResult::Unknown(_) => {
                        let unknown = true;
                        table.tell(Told::DeleteNotMade { ids, unknown }, cx)
                    }
                }
                table.tell(Told::SaveFinished, cx);
            });
        })
        .detach();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    /// The waiting line: what the plan does, then how many of its reads have come back.
    fn progress_text(&self) -> String {
        match self.progress.reads() {
            (0, _) => "Finding what depends on it…".to_owned(),
            (sent, answered) => format!(
                "Finding what depends on it and what Undo would restore… {answered} of {sent} \
                 reads"
            ),
        }
    }

    /// What else goes: "Also deletes 2 nodes that need it:", then their names and the
    /// relationship each needs.
    fn render_plan(&self, cx: &App) -> Option<AnyElement> {
        match &self.plan {
            Loadable::NotLoaded => None,
            Loadable::Loading => Some(
                h_flex()
                    .gap(px(studio_ui::ds::space::MD))
                    .child(studio_ui::ds::spinner())
                    .child(studio_ui::ds::text::muted(self.progress_text()))
                    .into_any_element(),
            ),
            // The plan's own sentence: a read that failed, or a delete too large or too deep.
            Loadable::Failed(error) => {
                Some(studio_ui::ds::text::error(error.clone()).into_any_element())
            }
            Loadable::Loaded(plan) if plan.dependents.is_empty() => None,
            Loadable::Loaded(plan) => {
                let hidden = plan.dependents.len().saturating_sub(DEPENDENTS_NAMED);
                let list = studio_ui::ds::row_list(cx)
                    .children(plan.dependents.iter().take(DEPENDENTS_NAMED).map(|d| {
                        h_flex()
                            .h(px(studio_ui::ds::size::SIDEBAR_ROW))
                            .px(px(studio_ui::ds::space::MD))
                            .gap(px(studio_ui::ds::space::MD))
                            .child(studio_ui::type_swatch(
                                &d.type_name,
                                self.session.read(cx).type_tints(),
                                cx,
                            ))
                            .child(
                                div().min_w_0().flex_1().child(
                                    studio_ui::ds::text::body(
                                        d.label.clone().unwrap_or_else(|| d.id.clone()),
                                    )
                                    .single_line()
                                    .truncate(),
                                ),
                            )
                            .child(
                                studio_ui::ds::text::meta(format!("needs {}", d.edge))
                                    .single_line(),
                            )
                    }))
                    .when(hidden > 0, |list| {
                        list.child(
                            div()
                                .px(px(studio_ui::ds::space::MD))
                                .child(studio_ui::ds::text::meta(format!("and {hidden} more"))),
                        )
                    });
                Some(list.into_any_element())
            }
        }
    }

    /// The dialog's one paragraph: what goes, what else goes with it, and whether Undo can
    /// bring it back. The body holds only what it names (the dependents).
    fn description(&self) -> String {
        let them = self.targets.len() > 1;
        let mut text = match (self.edges, them) {
            (true, false) => format!("Removes it from {}. Its nodes stay.", self.branch),
            (true, true) => format!("Removes them from {}. Their nodes stay.", self.branch),
            (false, false) => format!("Removes it and its relationships from {}.", self.branch),
            (false, true) => format!("Removes them and their relationships from {}.", self.branch),
        };
        if let Loadable::Loaded(plan) = &self.plan
            && !plan.dependents.is_empty()
        {
            let counts: Vec<String> = plan
                .dependent_counts()
                .into_iter()
                .map(|(t, n)| format!("{n} {t}"))
                .collect();
            let counts = match counts.split_last() {
                Some((last, [])) => last.clone(),
                Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
                None => String::new(),
            };
            let it = if them { "them" } else { "it" };
            text.push_str(&format!(
                " Also deletes {counts} that cannot exist without {it}."
            ));
        }
        match &self.undo_unavailable {
            Some(reason) => text.push_str(&format!(" This cannot be undone. {reason}")),
            None if self.ready() => text.push_str(" You can undo this right after."),
            None => {}
        }
        text
    }
}

impl Render for DeleteRowModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.ready();
        let headline = format!("Delete {}", self.what());
        let description = self.description();
        let plan = self.render_plan(cx);
        let notice = self.notice.clone();
        modal(cx)
            .key_context("DeleteRowModal")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| this.submit(window, cx)))
            .on_action(cx.listener(|this, _: &menu::Cancel, _, cx| this.cancel(cx)))
            .child(
                ModalHeader::new(headline)
                    .description(SharedString::from(description))
                    .meta(write_target(
                        self.session.read(cx).write_scope(&self.branch, cx),
                        cx,
                    ))
                    .on_close(cx.listener(|this, _, _, cx| this.cancel(cx))),
            )
            // The body only when it has something: the dependents, or why the delete could not
            // be built.
            .when(plan.is_some() || notice.is_some(), |dialog| {
                dialog.child(modal_body().children(plan).children(notice.map(|notice| {
                    studio_ui::ds::text::body(notice.message).color(notice.tone.color())
                })))
            })
            .child(
                modal_footer(cx)
                    .child(
                        cancel_button("cancel-delete")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    )
                    .child(
                        action_button("delete", "Delete")
                            .variant(Variant::Destructive)
                            .disabled(!ready)
                            .key_binding(ui::KeyBinding::for_action(&menu::Confirm, cx))
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

/// Names the table's filters and order as a view of its type, saved per graph in the
/// settings (spec 004). A name already used for this type is replaced.
pub struct SaveViewModal {
    graph: String,
    view: studio_settings::SavedView,
    taken: Vec<String>,
    /// A view's tab, which becomes the view saved.
    table: Option<TableLink>,
    name: Entity<Editor>,
    _subscription: Subscription,
}

impl EventEmitter<DismissEvent> for SaveViewModal {}

impl ModalView for SaveViewModal {}

impl Focusable for SaveViewModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.name.focus_handle(cx)
    }
}

impl SaveViewModal {
    /// `view` is the table's state without a name; `taken` the names of this type's views.
    pub fn new(
        graph: String,
        view: studio_settings::SavedView,
        taken: Vec<String>,
        table: Option<TableLink>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Name, for example Founders", window, cx);
            editor
        });
        let subscription = cx.subscribe(&name, |_, _, event: &EditorEvent, cx| {
            if let EditorEvent::BufferEdited = event {
                cx.notify();
            }
        });
        Self {
            graph,
            view,
            taken,
            table,
            name,
            _subscription: subscription,
        }
    }

    fn entered(&self, cx: &App) -> String {
        self.name.read(cx).text(cx).trim().to_owned()
    }

    fn submit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let name = self.entered(cx);
        if name.is_empty() {
            return;
        }
        // A name another type's view has is not taken over: views are named once per graph.
        if self.held_by_another_type(&name, cx) {
            return;
        }
        let graph = self.graph.clone();
        let view = studio_settings::SavedView {
            name: name.clone(),
            ..self.view.clone()
        };
        let type_name = view.type_name.clone();
        studio_settings::update(cx, move |settings| settings.save_view(&graph, view));
        let saved = studio_settings::StudioSettings::get(cx)
            .graph_views(&self.graph)
            .iter()
            .find(|view| view.type_name == type_name && view.name == name)
            .map(studio_settings::SavedView::key);
        if let (Some(table), Some(id)) = (self.table.as_ref(), saved) {
            table.tell(Told::BecameView(id), cx);
        }
        cx.emit(DismissEvent);
    }

    /// Whether a view of another type in this graph is named `name`.
    fn held_by_another_type(&self, name: &str, cx: &App) -> bool {
        studio_settings::StudioSettings::get(cx)
            .graph_views(&self.graph)
            .iter()
            .any(|view| view.name == name && view.type_name != self.view.type_name)
    }
}

impl Render for SaveViewModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.entered(cx);
        let elsewhere = self.held_by_another_type(&name, cx);
        let replaces = !elsewhere && self.taken.contains(&name);
        let summary = {
            let filters = self.view.filters.len();
            let filters = match filters {
                0 => "no filters".to_owned(),
                1 => "1 filter".to_owned(),
                n => format!("{n} filters"),
            };
            let mut parts = vec![filters];
            if let Some(sort) = &self.view.sort {
                parts.push(format!(
                    "ordered by {} {}",
                    sort.property,
                    if sort.descending {
                        "descending"
                    } else {
                        "ascending"
                    }
                ));
            }
            if let Some(property) = &self.view.group_by {
                parts.push(format!("grouped by {property}"));
            }
            match self.view.hidden.len() {
                0 => {}
                1 => parts.push("1 hidden column".to_owned()),
                n => parts.push(format!("{n} hidden columns")),
            }
            if !self.view.order.is_empty() {
                parts.push("its column order".to_owned());
            }
            parts.join(", ")
        };
        modal(cx)
            .key_context("SaveViewModal")
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| this.submit(window, cx)))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .child(
                ModalHeader::new(format!("Save a view of {}", self.view.type_name))
                    .description(SharedString::from(format!(
                        "The table's {summary}, kept for this graph in your settings."
                    )))
                    .on_close(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            )
            .child(
                modal_body()
                    .child(field_box(&self.name, false, cx))
                    .when(replaces, |d| {
                        d.child(
                            studio_ui::ds::text::body(format!("Replaces the view “{name}”."))
                                .color(Color::Warning),
                        )
                    })
                    .when(elsewhere, |d| {
                        d.child(
                            studio_ui::ds::text::body(format!(
                                "Another view is named “{name}”. Choose another name."
                            ))
                            .color(Color::Error),
                        )
                    }),
            )
            .child(
                modal_footer(cx)
                    .child(
                        cancel_button("cancel-view")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                    )
                    .child(
                        action_button("save-view", if replaces { "Replace" } else { "Save" })
                            .disabled(name.is_empty() || elsewhere)
                            .key_binding(ui::KeyBinding::for_action(&menu::Confirm, cx))
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::TypeTable;
    use gpui::{KeyBinding, TestAppContext};
    use graph_store::{Connection, ServerEntry, ServerSource};
    use http_client::{AsyncBody, FakeHttpClient, Response};
    use std::cell::Cell;
    use std::rc::Rc;

    /// A server for the dev graph whose every type's name index holds two people.
    fn session(cx: &mut TestAppContext) -> Entity<GraphSession> {
        let http = FakeHttpClient::create(|request| async move {
            let schema = serde_json::json!({
                "schema_source": include_str!("../../../dev/cluster/knowledge.pg")
            })
            .to_string();
            let body = if request.uri().path().ends_with("/schema") {
                schema
            } else if request.uri().path().ends_with("/query") {
                r#"{"query_name":"studio_search_index","target":{"branch":"main","snapshot":null},
                    "row_count":2,"columns":["id","p0"],
                    "rows":[{"id":"person-000000","p0":"Radia Knuth"},
                            {"id":"person-000004","p0":"Radia Lamarr"}],
                    "graph_commit_id":"c1"}"#
                    .to_owned()
            } else {
                r#"{"branches":["main"]}"#.to_owned()
            };
            Ok(Response::builder()
                .status(200)
                .header(
                    graph_client::CONTRACT_HEADER,
                    graph_client::Contract::V0_14.header_value(),
                )
                .body(AsyncBody::from(body))
                .unwrap())
        });
        let server = ServerEntry {
            name: "dev".into(),
            url: "http://127.0.0.1:8787".into(),
            source: ServerSource::Environment,
            cluster: None,
            known_graphs: Vec::new(),
        };
        let connection = cx.new(|_| Connection::new(server, Some("t".into()), http).unwrap());
        cx.new(|cx| GraphSession::new(connection, "knowledge".into(), "main".into(), cx))
    }

    /// ↵ on an offered node puts its id in the field and moves on, and types nothing: the key
    /// that picked must not also reach the field as text.
    #[gpui::test]
    async fn enter_on_an_offered_node_picks_it_and_types_nothing(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            cx.bind_keys([
                KeyBinding::new("enter", menu::Confirm, None),
                KeyBinding::new("down", SelectNextSuggestion, Some("EdgeEndpoint > Editor")),
            ]);
        });
        let session = session(cx);
        let schema = Arc::new(
            SchemaModel::parse(include_str!("../../../dev/cluster/knowledge.pg")).unwrap(),
        );
        let (modal, cx) = cx.add_window_view(|window, cx| {
            InsertEdgeModal::new(
                TableLink::none(),
                session,
                schema,
                "WorksAt".into(),
                None,
                window,
                cx,
            )
        });
        modal.update_in(cx, |modal, window, cx| {
            window.focus(&modal.focus_handle(cx), cx)
        });
        cx.simulate_input("radia");
        cx.executor().advance_clock(suggest::NODE_SEARCH_DELAY);
        cx.run_until_parked();
        modal.read_with(cx, |modal, _| {
            assert_eq!(modal.from.offers.len(), 2);
            assert_eq!(modal.from.offers.highlighted(), Some(0));
        });

        cx.simulate_keystrokes("down enter");
        modal.read_with(cx, |modal, cx| {
            assert_eq!(modal.from.editor.read(cx).text(cx), "person-000004");
            assert!(modal.from.offers.is_empty());
        });
        modal.update_in(cx, |modal, window, cx| {
            assert!(modal.to.editor.focus_handle(cx).is_focused(window));
        });
    }

    /// A node type and an edge type may share a name. The dialog deletes what the table shows:
    /// a `Review` node, with what depends on it read first and Undo judged for nodes, not a
    /// `Review` relationship.
    #[gpui::test]
    async fn a_delete_takes_the_kind_its_table_shows(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
        });
        let schema = Arc::new(
            SchemaModel::parse(
                "node Person {\n  slug: String @key\n}\n\
                 node Review {\n  slug: String @key\n}\n\
                 edge Review: Person -> Person\n",
            )
            .unwrap(),
        );
        assert!(schema.node("Review").is_some() && schema.edge("Review").is_some());
        let target = DeleteTarget {
            id: "r1".into(),
            label: None,
            endpoints: None,
        };
        for (kind, edges) in [(TableKind::Node, false), (TableKind::Edge, true)] {
            let (session, schema, target) = (session(cx), schema.clone(), target.clone());
            let (modal, cx) = cx.add_window_view(|window, cx| {
                DeleteRowModal::new(
                    TableLink::none(),
                    session,
                    schema,
                    "Review".into(),
                    kind,
                    vec![target],
                    Some("c1".into()),
                    window,
                    cx,
                )
            });
            modal.read_with(cx, |modal, _| {
                assert_eq!(modal.edges, edges, "{kind:?}");
                // A node delete reads what depends on it; a relationship's has nothing to read.
                assert_eq!(matches!(modal.plan, Loadable::NotLoaded), edges, "{kind:?}");
            });
        }
    }

    /// On a busy branch the table is behind its head. A delete reads what it removes at the
    /// head the session holds, and is sent bound to no commit: another writer's commit since
    /// the table was read does not refuse it (spec 004, 2026-11-13).
    #[gpui::test]
    async fn a_delete_behind_its_branch_plans_at_the_head_and_is_not_bound(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            editor::init(cx);
        });
        let (session, writer, writes) =
            crate::test_support::session_followed_recording_writes(crate::test_support::PEOPLE, cx);
        cx.run_until_parked();
        writer.commit("c2", Vec::new());
        let head = session.update(cx, |session, cx| session.head_now("main", cx));
        cx.run_until_parked();
        head.await;
        assert_eq!(
            session.read_with(cx, |session, _| session.head("main").map(str::to_owned)),
            Some("c2".to_owned())
        );
        let schema = Arc::new(SchemaModel::parse(crate::test_support::PEOPLE).unwrap());
        let target = DeleteTarget {
            id: "p1".into(),
            label: None,
            endpoints: None,
        };
        let (modal, cx) = cx.add_window_view(|window, cx| {
            DeleteRowModal::new(
                TableLink::none(),
                session.clone(),
                schema,
                "Person".into(),
                TableKind::Node,
                vec![target],
                Some("c1".into()),
                window,
                cx,
            )
        });
        cx.run_until_parked();
        modal.read_with(cx, |modal, _| {
            assert_eq!(
                modal.plan_at.as_deref(),
                Some("c2"),
                "the head, not the table's c1"
            );
            assert!(modal.ready(), "{:?}", modal.plan.is_loading());
        });
        let dismissed = Rc::new(Cell::new(false));
        let _subscription = cx.update({
            let dismissed = dismissed.clone();
            |_, cx| cx.subscribe(&modal, move |_, _: &DismissEvent, _| dismissed.set(true))
        });
        modal.update_in(cx, |modal, window, cx| modal.submit(window, cx));
        // The dialog closes as the delete goes, and the modal layer lets it: one that refused
        // while the write ran stayed open on "Deleting…" for good (2026-11-22).
        assert!(dismissed.get(), "the dialog asked to close");
        assert!(
            modal.update_in(cx, |modal, window, cx| modal.on_before_dismiss(window, cx)),
            "the modal layer may close it"
        );
        cx.run_until_parked();
        let writes = writes.lock().unwrap();
        assert_eq!(writes.len(), 1);
        assert!(
            writes[0].get("if_graph_commit").is_none(),
            "bound to {:?}",
            writes[0].get("if_graph_commit")
        );
    }

    /// More relationships picked than Undo puts back in one commit are deleted with ↵ as any
    /// delete is, and the dialog says first what goes and that it cannot be undone; the toast
    /// offers no Undo. As many as Undo puts back say it can be undone. Nothing is typed.
    #[gpui::test]
    async fn an_edge_delete_past_what_undo_puts_back_says_so_and_goes_with_enter(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            editor::init(cx);
            cx.bind_keys([KeyBinding::new("enter", menu::Confirm, None)]);
        });
        const KNOWS: &str = "node Person {\n  slug: String @key\n}\nedge Knows: Person -> Person\n";
        let schema = Arc::new(SchemaModel::parse(KNOWS).unwrap());
        for (picked, unrestorable) in [(UNDO_CAP, false), (UNDO_CAP + 1, true)] {
            let targets: Vec<DeleteTarget> = (0..picked)
                .map(|i| DeleteTarget {
                    id: format!("e{i}"),
                    label: None,
                    endpoints: Some(("a".into(), "b".into())),
                })
                .collect();
            let (session, writes) = crate::test_support::session_recording_writes(KNOWS, cx);
            let schema = schema.clone();
            let (modal, cx) = cx.add_window_view(|window, cx| {
                DeleteRowModal::new(
                    TableLink::none(),
                    session,
                    schema,
                    "Knows".into(),
                    TableKind::Edge,
                    targets,
                    Some("c1".into()),
                    window,
                    cx,
                )
            });
            modal.read_with(cx, |modal, _| {
                assert_eq!(modal.undo_unavailable.is_some(), unrestorable, "{picked}");
                let description = modal.description();
                assert!(
                    description.starts_with("Removes them from main. Their nodes stay."),
                    "{description}"
                );
                if unrestorable {
                    assert!(
                        description.contains(
                            " This cannot be undone. It removes 20,001 relationships, more than \
                             the 20,000 Undo puts back in one commit."
                        ),
                        "{description}"
                    );
                } else {
                    assert!(
                        description.ends_with("You can undo this right after."),
                        "{description}"
                    );
                }
            });
            let dismissed = Rc::new(Cell::new(false));
            let _subscription = cx.update({
                let dismissed = dismissed.clone();
                |_, cx| cx.subscribe(&modal, move |_, _: &DismissEvent, _| dismissed.set(true))
            });
            modal.update_in(cx, |modal, window, cx| {
                window.focus(&modal.focus_handle(cx), cx)
            });
            cx.simulate_keystrokes("enter");
            assert!(dismissed.get(), "{picked}: ↵ deletes");
            cx.run_until_parked();
            assert_eq!(writes.lock().unwrap().len(), 1, "{picked}: sent once");
        }
    }

    const MEMBERS: &str = "node Team {\n  slug: String @key\n  name: String\n}\n\
        node Member {\n  slug: String @key\n  name: String\n}\n\
        node Note {\n  text: String\n}\n\
        edge MemberOf: Member -> Team @card(1..)\n\
        edge About: Note -> Team @card(1..)\n\
        node Pair {\n  slug: String @key\n}\n\
        edge Joins: Pair -> Team @card(2..)\n";

    /// A new node's required edge: a server that checks `@card` minimums on every write
    /// (Omnigraph 0.15) gets the node and its edge in one mutation, and the dialog asks for the
    /// edge's other end before it sends anything; a 0.14 server, which takes the node alone, gets
    /// the dialog as before. A type with no key to name the node by in its edges cannot be
    /// inserted from the dialog on 0.15.
    #[gpui::test]
    async fn a_new_node_is_saved_with_the_edges_its_minimum_needs(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            editor::init(cx);
        });
        for version in ["0.15.0", "0.14.0"] {
            let (session, sent) = crate::test_support::session_recording_writes(MEMBERS, cx);
            let connection = session.read_with(cx, |session, _| session.connection.clone());
            connection.update(cx, |connection, cx| {
                connection.set_features(graph_store::ServerFeatures::of(Some(version)), cx)
            });
            let (workspace, cx) = cx.add_window_view(studio_workspace::Workspace::new);
            let table = workspace.update_in(cx, |_, window, cx| {
                let workspace = cx.entity().downgrade();
                cx.new(|cx| {
                    TypeTable::new(
                        workspace,
                        session.clone(),
                        "Member".into(),
                        None,
                        window,
                        cx,
                    )
                })
            });
            cx.run_until_parked();
            let link = table.update(cx, |table, cx| table.dialog_link(cx));
            let schema = Arc::new(SchemaModel::parse(MEMBERS).unwrap());
            let open = |type_name: &str, cx: &mut gpui::VisualTestContext| {
                let modal = cx.new_window_entity(|window, cx| {
                    InsertRowModal::new(
                        link.clone(),
                        session.clone(),
                        schema.clone(),
                        type_name.into(),
                        window,
                        cx,
                    )
                });
                cx.run_until_parked();
                modal
            };
            let checks = version == "0.15.0";

            let note = open("Note", cx);
            note.read_with(cx, |note, _| {
                assert_eq!(
                    note.blocked.is_some(),
                    checks,
                    "{version}: {:?}",
                    note.blocked
                );
            });

            // A minimum of two asks for two different ends.
            let pair = open("Pair", cx);
            pair.read_with(cx, |pair, _| {
                assert_eq!(pair.required.len(), if checks { 2 } else { 0 }, "{version}");
            });
            if checks {
                pair.update_in(cx, |pair, window, cx| {
                    pair.fields[0]
                        .editor
                        .update(cx, |editor, cx| editor.set_text("p1", window, cx));
                    for required in &pair.required {
                        required
                            .endpoint
                            .editor
                            .update(cx, |editor, cx| editor.set_text("core", window, cx));
                    }
                });
                cx.run_until_parked();
                pair.update_in(cx, |pair, window, cx| pair.submit(window, cx));
                cx.run_until_parked();
                pair.read_with(cx, |pair, _| {
                    assert_eq!(pair.required[0].endpoint.error, None);
                    assert_eq!(
                        pair.required[1].endpoint.error.as_deref(),
                        Some("Pick another Team: each Joins needs its own.")
                    );
                });
                assert!(
                    sent.lock().unwrap().is_empty(),
                    "nothing sent for the same end twice"
                );
            }

            let modal = open("Member", cx);
            modal.read_with(cx, |modal, _| {
                assert_eq!(modal.required.len(), usize::from(checks), "{version}");
                assert!(modal.blocked.is_none());
            });
            modal.update_in(cx, |modal, window, cx| {
                for (field, text) in modal.fields.iter().zip(["bo", "Bo"]) {
                    field
                        .editor
                        .update(cx, |editor, cx| editor.set_text(text, window, cx));
                }
                modal.submit(window, cx);
            });
            cx.run_until_parked();
            if checks {
                modal.read_with(cx, |modal, _| {
                    assert_eq!(
                        modal.required[0].endpoint.error.as_deref(),
                        Some("Pick a Team."),
                        "asked for before anything is sent"
                    );
                });
                assert!(sent.lock().unwrap().is_empty(), "nothing sent");
                modal.update_in(cx, |modal, window, cx| {
                    modal.required[0]
                        .endpoint
                        .editor
                        .update(cx, |editor, cx| editor.set_text("core", window, cx));
                    modal.submit(window, cx);
                });
                cx.run_until_parked();
            }
            let writes = std::mem::take(&mut *sent.lock().unwrap());
            assert_eq!(writes.len(), 1, "{version}: one mutation");
            // The node and the edges saved with it go bound to the commit the node's key was
            // read as free at, so none of them replaces anything (spec 004, 2026-12-19).
            assert_eq!(writes[0]["if_graph_commit"], "c1", "{version}: bound");
            let query = writes[0]["query"].as_str().unwrap();
            assert!(query.contains("insert Member"), "{query}");
            assert_eq!(
                query.contains("insert MemberOf"),
                checks,
                "{version}: {query}"
            );
            if checks {
                let params = writes[0]["params"].as_object().unwrap();
                let values: Vec<&Value> = params.values().collect();
                assert!(values.contains(&&Value::from("core")), "{params:?}");
                assert!(values.contains(&&Value::from("bo")), "{params:?}");
            }
        }
    }

    /// ↵ in the insert dialog reads the key, then sends the insert and closes the dialog;
    /// refused, the same dialog comes back with what was typed and why, though only once no
    /// other dialog is open (spec 004, constitution III).
    #[gpui::test]
    async fn a_refused_insert_brings_its_dialog_back_with_what_was_typed(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            editor::init(cx);
        });
        let refused = serde_json::json!({ "error": "policy denied", "code": "forbidden", "disposition": { "action": "refresh", "effects": "none" } });
        let (session, _, served, _) = crate::test_support::session_served_writing(
            crate::test_support::PEOPLE,
            two_people,
            move |_| (403, refused.clone()),
            cx,
        );
        let (workspace, cx) = cx.add_window_view(studio_workspace::Workspace::new);
        let table = workspace.update_in(cx, |_, window, cx| {
            let workspace = cx.entity().downgrade();
            cx.new(|cx| {
                TypeTable::new(
                    workspace,
                    session.clone(),
                    "Person".into(),
                    None,
                    window,
                    cx,
                )
            })
        });
        cx.run_until_parked();
        let link = table.update(cx, |table, cx| table.dialog_link(cx));
        let schema = Arc::new(SchemaModel::parse(crate::test_support::PEOPLE).unwrap());
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.toggle_modal(window, cx, |window, cx| {
                InsertRowModal::new(
                    link.clone(),
                    session.clone(),
                    schema.clone(),
                    "Person".into(),
                    window,
                    cx,
                )
            })
        });
        let dialog = || {
            let workspace = workspace.clone();
            move |cx: &mut gpui::VisualTestContext| {
                workspace.read_with(cx, |workspace, _| {
                    workspace.active_modal::<InsertRowModal>()
                })
            }
        };
        let modal = dialog()(cx).expect("open");
        modal.update_in(cx, |modal, window, cx| {
            for (field, text) in modal.fields.iter().zip(["p9", "Hedy"]) {
                field
                    .editor
                    .update(cx, |editor, cx| editor.set_text(text, window, cx));
            }
            modal.submit(window, cx);
        });
        assert!(dialog()(cx).is_some(), "open while its key is read");
        let answer = served.hold_write();
        cx.run_until_parked();
        assert!(dialog()(cx).is_none(), "closed as the insert goes");

        // Another dialog opened meanwhile is the person's: the refused one waits for it.
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.toggle_modal(window, cx, |window, cx| {
                InsertRowModal::new(
                    link.clone(),
                    session.clone(),
                    schema.clone(),
                    "Person".into(),
                    window,
                    cx,
                )
            })
        });
        answer.send(()).ok();
        cx.run_until_parked();
        let other = dialog()(cx).expect("the other dialog");
        assert_ne!(other.entity_id(), modal.entity_id(), "not replaced");
        workspace.update_in(cx, |workspace, window, cx| workspace.hide_modal(window, cx));
        cx.executor().advance_clock(DIALOG_BACK_AFTER * 2);
        cx.run_until_parked();
        let back = dialog()(cx).expect("back");
        assert_eq!(back.entity_id(), modal.entity_id(), "the same dialog");
        back.read_with(cx, |modal, cx| {
            let typed: Vec<String> = modal
                .fields
                .iter()
                .map(|field| field.editor.read(cx).text(cx))
                .collect();
            assert_eq!(typed, ["p9", "Hedy"], "what was typed");
            assert!(modal.notice.is_some(), "and why");
        });
    }

    /// The rows a server holding Ada (`p1`) and Grace (`p2`) answers a read with: the read of
    /// an insert's key by the row that holds it, any other read by both.
    fn two_people(asked: &Value) -> Value {
        let people = serde_json::json!([
            {"n": {"@id": "p1", "slug": "p1", "name": "Ada"}},
            {"n": {"@id": "p2", "slug": "p2", "name": "Grace"}},
        ]);
        match asked["name"].as_str() {
            Some("studio_key_taken") => people
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["n"]["@id"] == asked["params"]["k0"])
                .map(|row| serde_json::json!({ "id": row["n"]["@id"] }))
                .collect(),
            _ => people,
        }
    }

    fn init(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            editor::init(cx);
        });
    }

    /// A new-node dialog for `type_name` of `schema`, opened from no table, with `typed` in
    /// its fields in order; whether it has asked to close since.
    fn new_node<'a>(
        session: &Entity<GraphSession>,
        schema: &str,
        type_name: &str,
        typed: &[&str],
        cx: &'a mut TestAppContext,
    ) -> (
        Entity<InsertRowModal>,
        Rc<Cell<bool>>,
        &'a mut gpui::VisualTestContext,
    ) {
        let schema = Arc::new(SchemaModel::parse(schema).unwrap());
        let (session, type_name) = (session.clone(), type_name.to_owned());
        let (modal, cx) = cx.add_window_view(|window, cx| {
            InsertRowModal::new(TableLink::none(), session, schema, type_name, window, cx)
        });
        let dismissed = Rc::new(Cell::new(false));
        cx.update({
            let dismissed = dismissed.clone();
            |_, cx| {
                cx.subscribe(&modal, move |_, _: &DismissEvent, _| dismissed.set(true))
                    .detach()
            }
        });
        modal.update_in(cx, |modal, window, cx| {
            for (field, text) in modal.fields.iter().zip(typed) {
                field
                    .editor
                    .update(cx, |editor, cx| editor.set_text(*text, window, cx));
            }
        });
        cx.run_until_parked();
        (modal, dismissed, cx)
    }

    fn typed(modal: &Entity<InsertRowModal>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
        modal.read_with(cx, |modal, cx| {
            modal
                .fields
                .iter()
                .map(|field| field.editor.read(cx).text(cx))
                .collect()
        })
    }

    /// Omnigraph takes an insert of a key that exists as that node's replacement (the node
    /// keeps its relationships and loses every value the insert does not name), so the dialog
    /// reads the key first, at the head of its branch, and sends the insert bound to the commit
    /// that read was answered at (spec 004, 2026-12-19). The table behind the dialog was read
    /// at c1 and another writer has since made c2: the read is of the branch, not of c1, and
    /// the insert carries c2. The dialog waits while the key is read, and closes as the insert
    /// goes.
    #[gpui::test]
    async fn an_insert_reads_its_key_at_the_head_and_goes_bound_to_that_read(
        cx: &mut TestAppContext,
    ) {
        init(cx);
        cx.update(|cx| cx.bind_keys([KeyBinding::new("enter", menu::Confirm, None)]));
        let (session, writer, served, sent) = crate::test_support::session_served_writing(
            crate::test_support::PEOPLE,
            two_people,
            |_| (200, crate::test_support::committed("c3", "c2")),
            cx,
        );
        writer.commit("c2", Vec::new());
        let people = crate::test_support::PEOPLE;
        let (modal, dismissed, cx) = new_node(&session, people, "Person", &["p9", "Hedy"], cx);
        let let_go = served.hold(|read| read["name"] == "studio_key_taken");
        modal.update_in(cx, |modal, window, cx| {
            window.focus(&modal.focus_handle(cx), cx)
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();

        // While the key is read the dialog stays and nothing is sent; a second ↵ reads nothing
        // more.
        assert!(modal.read_with(cx, |modal, _| modal.reading_key));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(!dismissed.get(), "open while the key is read");
        assert!(
            sent.lock().unwrap().is_empty(),
            "nothing sent before the read"
        );
        let reads = served.sent("studio_key_taken");
        assert_eq!(reads.len(), 1, "one read a submit: {reads:?}");
        assert_eq!(reads[0]["branch"], "main", "the head of the branch");
        assert!(reads[0].get("snapshot").is_none_or(Value::is_null));
        assert_eq!(reads[0]["params"], serde_json::json!({ "k0": "p9" }));

        let_go.send(()).ok();
        cx.run_until_parked();
        assert!(dismissed.get(), "closed as the insert goes");
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0]["if_graph_commit"], "c2", "the commit of the read");
        assert_eq!(sent[0]["branch"], "main");
        assert!(sent[0]["query"].as_str().unwrap().contains("insert Person"));
    }

    /// A key a node already holds is not sent: the key's field says so, with what to do, the
    /// dialog offers that node, and the form keeps what was typed. Editing the key takes the
    /// message away, and another field leaves it, since the key is still the one read.
    #[gpui::test]
    async fn an_insert_of_a_key_that_exists_sends_nothing_and_says_so_at_the_key(
        cx: &mut TestAppContext,
    ) {
        init(cx);
        let (session, _, served, sent) = crate::test_support::session_served_writing(
            crate::test_support::PEOPLE,
            two_people,
            |_| (200, crate::test_support::committed("c2", "c1")),
            cx,
        );
        let people = crate::test_support::PEOPLE;
        let (modal, dismissed, cx) = new_node(&session, people, "Person", &["p1", "Ada Two"], cx);
        modal.update_in(cx, |modal, window, cx| modal.submit(window, cx));
        cx.run_until_parked();

        assert_eq!(served.sent("studio_key_taken").len(), 1);
        assert!(sent.lock().unwrap().is_empty(), "nothing is sent");
        assert!(!dismissed.get(), "the dialog stays");
        assert_eq!(typed(&modal, cx), ["p1", "Ada Two"], "what was typed");
        modal.read_with(cx, |modal, _| {
            assert_eq!(
                modal.fields[0].error.as_deref(),
                Some(
                    "main already has a Person with this slug. Nothing was inserted. Enter \
                     another slug."
                )
            );
            assert_eq!(modal.fields[1].error, None);
            assert_eq!(modal.notice, None);
            assert_eq!(modal.holder(), Some(("Person".into(), "p1".into())));
            assert!(!modal.reading_key && !modal.saving);
        });

        // The name changed: the key is the one read, and the field still says so.
        modal.update_in(cx, |modal, window, cx| {
            modal.fields[1]
                .editor
                .update(cx, |editor, cx| editor.set_text("Ada Three", window, cx));
        });
        cx.run_until_parked();
        modal.read_with(cx, |modal, _| {
            assert!(modal.fields[0].error.is_some() && modal.holder.is_some());
        });
        // The key changed: nothing is known of the new one until it is read.
        modal.update_in(cx, |modal, window, cx| {
            modal.fields[0]
                .editor
                .update(cx, |editor, cx| editor.set_text("p9", window, cx));
        });
        cx.run_until_parked();
        modal.read_with(cx, |modal, _| {
            assert_eq!(modal.fields[0].error, None);
            assert_eq!(modal.holder(), None);
        });
        modal.update_in(cx, |modal, window, cx| modal.submit(window, cx));
        cx.run_until_parked();
        assert_eq!(served.sent("studio_key_taken").len(), 2, "read again");
        assert_eq!(sent.lock().unwrap().len(), 1, "the free key is inserted");
        assert!(dismissed.get());
    }

    /// A composite key is read by every member of it: `@key(alpha, zeta)` is taken only where
    /// both match, and the form says so under the last of them, naming both.
    #[gpui::test]
    async fn a_composite_key_is_read_whole(cx: &mut TestAppContext) {
        init(cx);
        const PAIRS: &str = "node Pair {\n  alpha: String\n  zeta: String\n  note: String?\n  @key(alpha, zeta)\n}\n";
        let held = |asked: &Value| match asked["name"].as_str() {
            Some("studio_key_taken") if asked["params"]["k1"] == "z" => {
                serde_json::json!([{ "id": "[\"a\",\"z\"]" }])
            }
            _ => serde_json::json!([]),
        };
        let (session, _, served, sent) = crate::test_support::session_served_writing(
            PAIRS,
            held,
            |_| (200, crate::test_support::committed("c2", "c1")),
            cx,
        );
        let (modal, _, cx) = new_node(&session, PAIRS, "Pair", &["a", "z", "second"], cx);
        modal.update_in(cx, |modal, window, cx| modal.submit(window, cx));
        cx.run_until_parked();
        let reads = served.sent("studio_key_taken");
        assert_eq!(
            reads[0]["params"],
            serde_json::json!({ "k0": "a", "k1": "z" })
        );
        assert!(sent.lock().unwrap().is_empty(), "nothing is sent");
        modal.read_with(cx, |modal, _| {
            assert_eq!(modal.fields[0].error, None);
            assert_eq!(
                modal.fields[1].error.as_deref(),
                Some(
                    "main already has a Pair with this alpha and zeta. Nothing was inserted. \
                     Change one of them."
                )
            );
            assert_eq!(
                modal.holder(),
                Some(("Pair".into(), "[\"a\",\"z\"]".into()))
            );
        });
        // The same alpha with another zeta is another key: read, found free, inserted.
        modal.update_in(cx, |modal, window, cx| {
            modal.fields[1]
                .editor
                .update(cx, |editor, cx| editor.set_text("y", window, cx));
        });
        cx.run_until_parked();
        modal.read_with(cx, |modal, _| assert_eq!(modal.fields[1].error, None));
        modal.update_in(cx, |modal, window, cx| modal.submit(window, cx));
        cx.run_until_parked();
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["if_graph_commit"], "c1");
    }

    /// Another writer takes the key between the read and the insert: the branch moved, so the
    /// server refuses the bound insert (412) and nothing is written. The same dialog comes back
    /// with what was typed, saying the branch changed and that inserting again reads the key
    /// again, and nothing is sent again by itself (constitution III). ↵ then reads the key
    /// again, finds the other writer's node, and still sends nothing.
    #[gpui::test]
    async fn an_insert_the_branch_moved_under_comes_back_and_is_not_sent_again(
        cx: &mut TestAppContext,
    ) {
        init(cx);
        let taken = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (session, _, served, sent) = crate::test_support::session_served_writing(
            crate::test_support::PEOPLE,
            {
                let taken = taken.clone();
                move |asked| match asked["name"].as_str() {
                    Some("studio_key_taken") if taken.load(std::sync::atomic::Ordering::SeqCst) => {
                        serde_json::json!([{ "id": "p9" }])
                    }
                    _ => two_people(asked),
                }
            },
            // The other writer's commit landed first: the server finds the branch at c2.
            {
                let taken = taken.clone();
                move |_| {
                    taken.store(true, std::sync::atomic::Ordering::SeqCst);
                    crate::test_support::branch_moved("c1", "c2")
                }
            },
            cx,
        );
        let (workspace, cx) = cx.add_window_view(studio_workspace::Workspace::new);
        let table = workspace.update_in(cx, |_, window, cx| {
            let workspace = cx.entity().downgrade();
            cx.new(|cx| {
                TypeTable::new(
                    workspace,
                    session.clone(),
                    "Person".into(),
                    None,
                    window,
                    cx,
                )
            })
        });
        cx.run_until_parked();
        let link = table.update(cx, |table, cx| table.dialog_link(cx));
        let schema = Arc::new(SchemaModel::parse(crate::test_support::PEOPLE).unwrap());
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.toggle_modal(window, cx, |window, cx| {
                InsertRowModal::new(link, session.clone(), schema, "Person".into(), window, cx)
            })
        });
        let shown = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |workspace, _| {
                workspace.active_modal::<InsertRowModal>()
            })
        };
        let modal = shown(cx).expect("open");
        modal.update_in(cx, |modal, window, cx| {
            for (field, text) in modal.fields.iter().zip(["p9", "Hedy"]) {
                field
                    .editor
                    .update(cx, |editor, cx| editor.set_text(text, window, cx));
            }
            modal.submit(window, cx);
        });
        cx.run_until_parked();

        assert_eq!(sent.lock().unwrap().len(), 1, "sent once");
        assert_eq!(sent.lock().unwrap()[0]["if_graph_commit"], "c1");
        let back = shown(cx).expect("the dialog is back");
        assert_eq!(back.entity_id(), modal.entity_id(), "the same dialog");
        assert_eq!(typed(&back, cx), ["p9", "Hedy"], "what was typed");
        back.read_with(cx, |modal, _| {
            assert_eq!(
                modal.notice,
                Some(Notice::new(
                    Tone::Conflict,
                    "Nothing was written: main changed while the row was being inserted. \
                     Insert again to check the key again."
                ))
            );
        });
        cx.executor().advance_clock(DIALOG_BACK_AFTER * 4);
        cx.run_until_parked();
        assert_eq!(
            sent.lock().unwrap().len(),
            1,
            "nothing is sent again by itself"
        );

        // ↵ again: the key is read again, and the other writer's node holds it now.
        back.update_in(cx, |modal, window, cx| modal.submit(window, cx));
        cx.run_until_parked();
        assert_eq!(served.sent("studio_key_taken").len(), 2, "read again");
        assert_eq!(
            sent.lock().unwrap().len(),
            1,
            "and nothing sent for a taken key"
        );
        back.read_with(cx, |modal, _| {
            assert!(modal.fields[0].error.is_some(), "the key's field says so");
            assert_eq!(modal.notice, None, "the earlier notice is gone");
        });
    }

    /// The read of the key failed, or the server refused it, or its answer named no commit to
    /// bind the insert to: whether the key is free is not known, so nothing is sent, the form
    /// says why, and what was typed stays.
    #[gpui::test]
    async fn an_insert_whose_key_could_not_be_read_sends_nothing_and_says_why(
        cx: &mut TestAppContext,
    ) {
        init(cx);
        for (forbidden, said) in [
            (
                true,
                "Not sent: the key could not be read on main. policy denied the read (403). \
                 Nothing was written.",
            ),
            (
                false,
                "Not sent: the key could not be read on main. the read timed out (400). \
                 Nothing was written.",
            ),
        ] {
            let (session, _, served, sent) = crate::test_support::session_served_writing(
                crate::test_support::PEOPLE,
                move |asked| match (asked["name"].as_str(), forbidden) {
                    (Some("studio_key_taken"), true) => {
                        serde_json::json!({ "refuse": "policy denied the read", "forbidden": true })
                    }
                    (Some("studio_key_taken"), false) => {
                        serde_json::json!({ "refuse": "the read timed out" })
                    }
                    _ => two_people(asked),
                },
                |_| (200, crate::test_support::committed("c2", "c1")),
                cx,
            );
            let people = crate::test_support::PEOPLE;
            let (modal, dismissed, cx) = new_node(&session, people, "Person", &["p9", "Hedy"], cx);
            modal.update_in(cx, |modal, window, cx| modal.submit(window, cx));
            cx.run_until_parked();
            assert_eq!(served.sent("studio_key_taken").len(), 1);
            assert!(sent.lock().unwrap().is_empty(), "nothing is sent");
            assert!(!dismissed.get(), "the dialog stays");
            assert_eq!(typed(&modal, cx), ["p9", "Hedy"]);
            modal.read_with(cx, |modal, _| {
                assert_eq!(modal.notice, Some(Notice::new(Tone::Refused, said)));
                assert!(!modal.reading_key);
                assert_eq!(modal.fields[0].error, None, "not known to be taken");
            });
        }
    }

    /// A type without a key has none to read: every insert of it is a new node with an id the
    /// server gives it, so it goes at once, unbound, as before.
    #[gpui::test]
    async fn an_insert_of_a_type_without_a_key_reads_nothing(cx: &mut TestAppContext) {
        init(cx);
        const LOOSE: &str = "node Loose {\n  text: String\n  more: String?\n}\n";
        let (session, _, served, sent) = crate::test_support::session_served_writing(
            LOOSE,
            |_| serde_json::json!([]),
            |_| (200, crate::test_support::committed("c2", "c1")),
            cx,
        );
        let (modal, dismissed, cx) = new_node(&session, LOOSE, "Loose", &["same"], cx);
        modal.update_in(cx, |modal, window, cx| modal.submit(window, cx));
        assert!(dismissed.get(), "closed at once, as the insert goes");
        cx.run_until_parked();
        assert!(served.sent("studio_key_taken").is_empty(), "no key to read");
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].get("if_graph_commit").is_none(), "unbound");
    }

    /// A dialog writes where it was opened: with the window moved to another branch since, the
    /// key is still read at the head of the dialog's branch, and the insert goes there.
    #[gpui::test]
    async fn an_insert_reads_and_writes_the_branch_its_dialog_opened_on(cx: &mut TestAppContext) {
        init(cx);
        let (session, _, served, sent) = crate::test_support::session_served_writing(
            crate::test_support::PEOPLE,
            two_people,
            |_| (200, crate::test_support::committed("c2", "c1")),
            cx,
        );
        let people = crate::test_support::PEOPLE;
        let (modal, _, cx) = new_node(&session, people, "Person", &["p9", "Hedy"], cx);
        session.update(cx, |session, cx| session.set_branch("fix".into(), cx));
        cx.run_until_parked();
        assert_eq!(
            session.read_with(cx, |session, _| session.branch.clone()),
            "fix"
        );
        modal.update_in(cx, |modal, window, cx| modal.submit(window, cx));
        cx.run_until_parked();
        let reads = served.sent("studio_key_taken");
        assert_eq!(reads.len(), 1);
        assert_eq!(reads[0]["branch"], "main", "read on the dialog's branch");
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["branch"], "main", "written on the dialog's branch");
        assert_eq!(sent[0]["if_graph_commit"], "c1");
    }

    /// Closing the dialog while the key is read drops the read, and a form changed meanwhile
    /// is not the form whose key was read: either way the read's answer sends nothing.
    #[gpui::test]
    async fn a_key_read_dropped_sends_nothing(cx: &mut TestAppContext) {
        init(cx);
        for close in [true, false] {
            let (session, _, served, sent) = crate::test_support::session_served_writing(
                crate::test_support::PEOPLE,
                two_people,
                |_| (200, crate::test_support::committed("c2", "c1")),
                cx,
            );
            let people = crate::test_support::PEOPLE;
            let (modal, _, cx) = new_node(&session, people, "Person", &["p9", "Hedy"], cx);
            let let_go = served.hold(|read| read["name"] == "studio_key_taken");
            modal.update_in(cx, |modal, window, cx| modal.submit(window, cx));
            cx.run_until_parked();
            assert!(modal.read_with(cx, |modal, _| modal.reading_key));
            modal.update_in(cx, |modal, window, cx| {
                if close {
                    assert!(modal.on_before_dismiss(window, cx), "it may close");
                } else {
                    modal.fields[1]
                        .editor
                        .update(cx, |editor, cx| editor.set_text("Hedy L", window, cx));
                }
            });
            cx.run_until_parked();
            assert_eq!(modal.read_with(cx, |modal, _| modal.reading_key), !close);
            let_go.send(()).ok();
            cx.run_until_parked();
            assert!(
                sent.lock().unwrap().is_empty(),
                "close {close}: nothing sent"
            );
            assert!(!modal.read_with(cx, |modal, _| modal.reading_key));
            assert_eq!(typed(&modal, cx)[0], "p9", "the form stays");
        }
    }

    const RATINGS: &str = "node Person {\n  slug: String @key\n  name: String\n}\n\
        edge Rated: Person -> Person {\n  stars: I32?\n  @key(@src, @dst)\n}\n\
        edge Role: Person -> Person {\n  kind: String\n  note: String?\n  @key(@src, @dst, kind)\n}\n\
        edge Knows: Person -> Person {\n  since: String?\n}\n";

    /// A new-relationship dialog for `edge` of [`RATINGS`] from `p1` to `to`, with `typed` in
    /// its property fields; whether it has asked to close since.
    fn new_edge<'a>(
        session: &Entity<GraphSession>,
        edge: &str,
        to: &str,
        typed: &[&str],
        cx: &'a mut TestAppContext,
    ) -> (
        Entity<InsertEdgeModal>,
        Rc<Cell<bool>>,
        &'a mut gpui::VisualTestContext,
    ) {
        let schema = Arc::new(SchemaModel::parse(RATINGS).unwrap());
        let (session, edge) = (session.clone(), edge.to_owned());
        let (modal, cx) = cx.add_window_view(|window, cx| {
            InsertEdgeModal::new(TableLink::none(), session, schema, edge, None, window, cx)
        });
        let dismissed = Rc::new(Cell::new(false));
        cx.update({
            let dismissed = dismissed.clone();
            |_, cx| {
                cx.subscribe(&modal, move |_, _: &DismissEvent, _| dismissed.set(true))
                    .detach()
            }
        });
        modal.update_in(cx, |modal, window, cx| {
            // Picked, so typing the ids searches nothing.
            modal.from.picked = Some("p1".into());
            modal.to.picked = Some(to.to_owned());
            let (from, to_field) = (modal.from.editor.clone(), modal.to.editor.clone());
            from.update(cx, |editor, cx| editor.set_text("p1", window, cx));
            to_field.update(cx, |editor, cx| editor.set_text(to, window, cx));
            for (field, text) in modal.fields.iter().zip(typed) {
                field
                    .editor
                    .update(cx, |editor, cx| editor.set_text(*text, window, cx));
            }
        });
        cx.run_until_parked();
        (modal, dismissed, cx)
    }

    /// The rows a server answers a read with when `p1` already has a `Rated` to `p2` and a
    /// `Role` of kind mentor to `p2`: the read of an edge's key by the edge that holds it.
    fn rated(asked: &Value) -> Value {
        let params = &asked["params"];
        let to_p2 = params["from"] == "p1" && params["to"] == "p2";
        let query = asked["query"].as_str().unwrap_or_default();
        match asked["name"].as_str() {
            Some("studio_edge_key_taken") if to_p2 && query.contains(":rated") => {
                serde_json::json!([{ "id": "[\"p1\",\"p2\"]" }])
            }
            Some("studio_edge_key_taken")
                if to_p2 && query.contains(":role") && params["k0"] == "mentor" =>
            {
                serde_json::json!([{ "id": "[\"p1\",\"p2\",\"mentor\"]" }])
            }
            Some("studio_edge_key_taken") => serde_json::json!([]),
            _ => two_people(asked),
        }
    }

    /// Omnigraph takes an insert of a keyed edge whose key an edge holds as that edge's
    /// replacement, its values with it (measured on 0.18.1, spec 004), so the relationship
    /// dialog reads a keyed edge's whole key first, its two ends and any property the key
    /// names: taken, nothing is sent and the form says which one is there; free, the insert
    /// goes bound to the read. An edge without a key has none: the same pair again is a second
    /// edge, so its insert goes unread and unbound, as before.
    #[gpui::test]
    async fn a_keyed_relationship_is_inserted_only_where_its_key_is_free(cx: &mut TestAppContext) {
        init(cx);
        let cases: [(&str, &str, &[&str], Option<&str>); 6] = [
            (
                "Rated",
                "p2",
                &["1"],
                Some(
                    "main already has a Rated from p1 to p2. Inserting it again would replace \
                     that one, so nothing was inserted. To replace it, delete it first.",
                ),
            ),
            ("Rated", "p3", &["1"], None),
            (
                "Role",
                "p2",
                &["mentor"],
                Some(
                    "main already has a Role from p1 to p2 with this kind. Inserting it again \
                     would replace that one, so nothing was inserted. To replace it, delete it \
                     first.",
                ),
            ),
            // The same pair under another kind is another key.
            ("Role", "p2", &["peer"], None),
            ("Knows", "p2", &[], None),
            ("Knows", "p2", &["1999"], None),
        ];
        for (edge, to, values, refused) in cases {
            let (session, writer, served, sent) = crate::test_support::session_served_writing(
                RATINGS,
                rated,
                |_| (200, crate::test_support::committed("c3", "c2")),
                cx,
            );
            writer.commit("c2", Vec::new());
            let (modal, dismissed, cx) = new_edge(&session, edge, to, values, cx);
            modal.update_in(cx, |modal, window, cx| modal.submit(window, cx));
            cx.run_until_parked();
            let reads = served.sent("studio_edge_key_taken");
            let sent = sent.lock().unwrap();
            let keyed = edge != "Knows";
            assert_eq!(reads.len(), usize::from(keyed), "{edge} {to}: {reads:?}");
            if keyed {
                assert_eq!(reads[0]["branch"], "main", "{edge}: the head of the branch");
                assert_eq!(reads[0]["params"]["from"], "p1");
                assert_eq!(reads[0]["params"]["to"], to);
            }
            match refused {
                Some(said) => {
                    assert!(sent.is_empty(), "{edge} {to}: nothing is sent");
                    assert!(!dismissed.get(), "{edge} {to}: the dialog stays");
                    modal.read_with(cx, |modal, cx| {
                        assert_eq!(modal.notice, Some(Notice::new(Tone::Invalid, said)));
                        assert_eq!(modal.to.editor.read(cx).text(cx), to, "what was typed");
                    });
                }
                None => {
                    assert!(dismissed.get(), "{edge} {to}: closed as the insert goes");
                    assert_eq!(sent.len(), 1, "{edge} {to}");
                    let bound = sent[0].get("if_graph_commit").and_then(Value::as_str);
                    assert_eq!(
                        bound,
                        keyed.then_some("c2"),
                        "{edge} {to}: bound to the read"
                    );
                }
            }
        }
    }
}
