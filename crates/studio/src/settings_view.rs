//! The settings tab (spec 002): a left nav of sections and, for the chosen one, a row per
//! setting with a title, a one-line description, a control and Reset. Rows and controls are
//! generated from the settings schema (`studio_settings::fields`); nothing here names a
//! setting but one: with a graph open, "Node names" lists that graph's types and the property
//! each one's nodes are named by, which only its schema can offer. A search across every
//! section replaces the section while it has text. With a graph open, a scope switch shows
//! that graph's own values for the settings a graph may override (`graphs` in
//! `settings.json`). Changes write `settings.json` and apply at once.

use std::rc::Rc;
use std::sync::Arc;

use crate::connections_page::ConnectionsPage;
use crate::graph_pages::{GraphPages, Page};
use editor::{Editor, EditorEvent};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Global, HighlightStyle, Render,
    SharedString, StyledText, Subscription, Task, WeakEntity, Window, canvas,
};
use gq_language::SchemaModel;
use graph_store::{GraphSession, SessionEvent};
use serde_json::Value;
use studio_settings::{FieldKind, Scope, SettingField, SettingsValues, StudioSettings, TypeNaming};
use studio_ui::ds::Tipped;
use studio_ui::ds::menu::ContextMenu;
use studio_ui::ds::{self, Dotted as _, space};
use studio_workspace::models::{KeyState, Models};
use studio_workspace::{Item, ItemEvent, SavedItem, ToastKind, Workspace, WorkspaceEvent};
use theme::ThemeRegistry;
use ui::prelude::*;
use ui::{PopoverMenu, Severity};

/// Says what did not happen, in a window if there is one. The app hands the tab its own way of
/// saying so, as a link that does not open is said: the tab knows no window but its own.
pub(crate) type Tell = fn(&mut App, ToastKind, String);

pub struct SettingsView {
    search: Entity<Editor>,
    /// The section chosen, by name: the sections listed change with the scope and with "Node
    /// names". `None` is the first.
    section: Option<&'static str>,
    /// The open graph's settings key and name, when there is one.
    graph: Option<(String, String)>,
    /// That graph's session, whose schema lists the types "Node names" offers.
    session: Option<WeakEntity<GraphSession>>,
    scope: Scope,
    /// A field for each text setting, made with the tab.
    text_inputs: Vec<TextInput>,
    /// The OpenRouter key being typed (spec 019): stored in the keychain on Store, never shown
    /// again.
    key_editor: Entity<Editor>,
    /// What the last Store, Remove or Test said.
    key_notice: Option<String>,
    /// The connection test under way (spec 019).
    key_test: Option<Task<()>>,
    /// The settings as values, read again when they change rather than at every frame.
    values: SettingsValues,
    /// Omnigraph Cloud's sign-in, under its address (spec 021).
    cloud: Entity<crate::cloud_settings::CloudPage>,
    /// Every source of graphs, with its sign-in, token and graphs (spec 068).
    sources: Entity<ConnectionsPage>,
    /// The hidden graphs, the end of the Connections page, and the Storage page (clearing a
    /// graph's local workspace), spec 067.
    connections: Entity<GraphPages>,
    storage: Entity<GraphPages>,
    /// The window's graph changing, which the tab follows.
    _workspace_subscription: Option<Subscription>,
    /// How a file the tab could not write is said ([`Tell`]).
    tell: Tell,
    /// The session's schema changing, which "Node names" lists the types of.
    _session_subscription: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

/// The `graphs` key and name a graph is offered as a scope by.
pub fn graph_scope(session: &Entity<GraphSession>, cx: &App) -> (String, String) {
    let session = session.read(cx);
    (session.overrides_key(), session.graph_id.clone())
}

/// The most choices a setting shows side by side as a segmented control: three fit the
/// narrowest control column ([`ds::size::SETTING_CONTROL_MIN`]), four do not.
const SEGMENTED_CHOICES: usize = 3;

/// What storing an OpenRouter key lets Studio send, said on Store (spec 019, "What is sent is
/// said once, in Settings"): each task's input, and nothing without a key.
const KEY_SENDS: &str = "Lets Studio send a task's input to OpenRouter: a filter's sentence and \
                         the type's property names, a summary's changed titles and property \
                         names, a fill's chosen cells. Nothing is sent without a key.";

/// A dropdown's choices: each label and the value it sets.
type Options = Rc<[(SharedString, Value)]>;

/// The section of the server connection's settings, which leads with every source of graphs and
/// ends with the hidden ones (specs 067 and 068).
pub(crate) const CONNECTION: &str = "Connections";

/// The section of what Studio keeps on this computer for a graph (spec 067).
pub(crate) const STORAGE: &str = "Storage";

/// Narrower than this the sections are chips above the page, not a column beside it.
const COMPACT_BELOW: f32 = 480.;

/// The section naming each type's nodes (spec 002, "Node names"), offered with a graph open.
const NODE_NAMES: &str = "Node names";

/// The section of the Omnigraph Cloud address, which also shows its sign-in (spec 021, The
/// settings pages).
pub(crate) const CLOUD: &str = "Omnigraph Cloud";

/// A text setting's field. It writes when the person presses Enter or leaves it, not on every
/// key, and when the tab closes or Studio quits with typing in it; it shows the setting's value
/// again whenever it changes elsewhere, unless it holds typing not yet written.
struct TextInput {
    field: &'static SettingField,
    editor: Entity<Editor>,
    /// The text the field last showed or wrote; other text in it is typing not yet written.
    shown: String,
}

impl TextInput {
    fn edited(&self, cx: &App) -> bool {
        self.editor.read(cx).text(cx) != self.shown
    }
}

impl EventEmitter<ItemEvent> for SettingsView {}

/// Opening the tab puts the cursor in the search box, so typing searches at once.
impl Focusable for SettingsView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

impl Item for SettingsView {
    /// Settings read nothing from a graph's server.
    fn reads_graph(&self) -> bool {
        false
    }

    fn tab_title(&self, _cx: &App) -> SharedString {
        "Settings".into()
    }

    fn tab_icon(&self, _cx: &App) -> Option<IconName> {
        Some(IconName::Settings)
    }

    fn dedupe_key(&self, _cx: &App) -> Option<SharedString> {
        Some("settings".into())
    }

    fn serialize(&self, _cx: &App) -> Option<SavedItem> {
        Some(SavedItem {
            kind: "settings".into(),
            data: serde_json::Value::Null,
        })
    }
}

impl SettingsView {
    /// `graph` is the open graph's settings key and name, offered as a scope; `tell` says a file
    /// the tab could not write.
    pub fn new(
        graph: Option<(String, String)>,
        tell: Tell,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| field_editor("Search settings", window, cx));
        let mut subscriptions = vec![
            cx.subscribe(&search, |_, _, event: &EditorEvent, cx| {
                if let EditorEvent::BufferEdited = event {
                    cx.notify();
                }
            }),
            cx.observe_global_in::<StudioSettings>(window, |this, window, cx| {
                this.values = SettingsValues::of(StudioSettings::get(cx));
                this.show_text_values(window, cx)
            }),
            // Typing a field holds when the tab closes, or Studio quits, is written: the field
            // hears no loss of focus then. At quit it is written before the last writes are
            // waited for, as the windows close only after.
            cx.on_release(|this, cx| this.commit_typing(cx)),
            cx.on_app_quit(|this, cx| {
                this.commit_typing(cx);
                studio_settings::writes_done();
                async {}
            }),
            // The font fields offer the system's fonts once they are listed.
            cx.observe_global::<FontChoices>(|_, cx| cx.notify()),
        ];
        read_fonts(cx);
        let mut text_inputs = Vec::new();
        for field in studio_settings::fields() {
            if !matches!(field.kind, FieldKind::Text { .. }) {
                continue;
            }
            let editor = cx.new(|cx| field_editor("Not set", window, cx));
            let index = text_inputs.len();
            subscriptions.push(cx.subscribe_in(
                &editor,
                window,
                move |this, _, event: &EditorEvent, window, cx| {
                    if let EditorEvent::Blurred = event
                        && this.text_inputs[index].edited(cx)
                    {
                        this.write_text(index, window, cx);
                    }
                },
            ));
            text_inputs.push(TextInput {
                field,
                editor,
                shown: String::new(),
            });
        }
        let key_editor = cx.new(|cx| {
            let mut editor = field_editor("sk-or-…", window, cx);
            editor.set_masked(true, cx);
            editor
        });
        if let Some(models) = Models::try_global(cx) {
            subscriptions.push(cx.observe(&models, |_, _, cx| cx.notify()));
        }
        let mut this = Self {
            search,
            section: None,
            graph,
            session: None,
            scope: Scope::All,
            text_inputs,
            key_editor,
            key_notice: None,
            key_test: None,
            values: SettingsValues::of(StudioSettings::get(cx)),
            cloud: cx.new(crate::cloud_settings::CloudPage::new),
            sources: cx.new(|cx| ConnectionsPage::new(window, cx)),
            connections: cx.new(|cx| GraphPages::new(Page::Connections, cx)),
            storage: cx.new(|cx| GraphPages::new(Page::Storage, cx)),
            _workspace_subscription: None,
            tell,
            _session_subscription: None,
            _subscriptions: subscriptions,
        };
        this.show_text_values(window, cx);
        this
    }

    /// Each text field shows its setting's value in the current scope, unless it holds typing
    /// not yet written: a control pressed while a field has focus draws the values before the
    /// field hears it lost focus and writes.
    fn show_text_values(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in &mut self.text_inputs {
            if input.edited(cx) {
                continue;
            }
            let text = studio_ui::value_text(self.values.value_in(&self.scope, input.field));
            if input.editor.read(cx).text(cx) != text {
                input
                    .editor
                    .update(cx, |editor, cx| editor.set_text(text.clone(), window, cx));
            }
            input.shown = text;
        }
    }

    /// Shows Settings › Connections, as the picker and a link ask for it, with `plane`'s row
    /// marked as asking.
    pub fn show_connections(
        &mut self,
        plane: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A tab scoped to one graph lists only that graph's sections: Connections is in the
        // first, so it is the whole tab's that is shown.
        self.set_scope(Scope::All, window, cx);
        self.section = Some(CONNECTION);
        self.search
            .update(cx, |search, cx| search.set_text("", window, cx));
        self.sources
            .update(cx, |sources, cx| sources.show(plane, cx));
        cx.notify();
    }

    /// The section shown, for a test.
    #[cfg(test)]
    pub(crate) fn section(&self) -> Option<&'static str> {
        self.section
    }

    /// The graph whose scope the tab offers: the window's, which can change while the tab is
    /// open. A scope of the graph no longer offered goes back to all graphs.
    pub fn set_graph(
        &mut self,
        graph: Option<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.graph == graph {
            return;
        }
        let key = graph.as_ref().map(|(key, _)| key.clone());
        self.graph = graph;
        if matches!(&self.scope, Scope::Graph(shown) if Some(shown) != key.as_ref()) {
            self.set_scope(Scope::All, window, cx);
        }
        cx.notify();
    }

    /// The open graph's session, whose types "Node names" lists: drawn again when its schema
    /// loads or changes, as the tab is drawn cached.
    pub fn set_session(
        &mut self,
        session: Option<WeakEntity<GraphSession>>,
        cx: &mut Context<Self>,
    ) {
        self._session_subscription =
            session
                .as_ref()
                .and_then(WeakEntity::upgrade)
                .map(|session| {
                    cx.subscribe(&session, |_, _, event: &SessionEvent, cx| {
                        if matches!(
                            event,
                            SessionEvent::SchemaChanged | SessionEvent::SchemaMoved
                        ) {
                            cx.notify();
                        }
                    })
                });
        self.session = session;
        cx.notify();
    }

    /// Follows the graph `workspace` shows: a tab opened with no graph, or before another was
    /// shown, offers the one shown now.
    pub fn follow(
        &mut self,
        workspace: &Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self._workspace_subscription = Some(cx.subscribe_in(
            workspace,
            window,
            |this, workspace, event: &WorkspaceEvent, window, cx| {
                if !matches!(event, WorkspaceEvent::SessionChanged) {
                    return;
                }
                let session = workspace.read(cx).session().cloned();
                let graph = session.as_ref().map(|session| graph_scope(session, cx));
                this.set_graph(graph, window, cx);
                this.set_session(session.map(|session| session.downgrade()), cx);
            },
        ));
    }

    /// The open graph's session and schema, when its schema is read.
    fn named_graph(&self, cx: &App) -> Option<(Entity<GraphSession>, Arc<SchemaModel>)> {
        self.graph.as_ref()?;
        let session = self.session.as_ref()?.upgrade()?;
        let schema = session.read(cx).schema_model()?;
        Some((session, schema))
    }

    /// The rows of "Node names" for the types `query` finds (all of them without one): each
    /// type, what names its nodes now, and the properties that can.
    fn node_name_rows(
        &self,
        session: &Entity<GraphSession>,
        schema: &SchemaModel,
        query: &str,
        cx: &App,
    ) -> Vec<AnyElement> {
        let section_found = NODE_NAMES.to_lowercase().contains(query);
        let names: Vec<TypeNaming> = schema
            .nodes
            .iter()
            .filter(|node| section_found || node.name.to_lowercase().contains(query))
            .filter_map(|node| session.read(cx).type_naming(&node.name))
            .collect();
        let count = names.len();
        names
            .into_iter()
            .enumerate()
            .map(|(index, names)| {
                let reset = names.chosen.is_some().then(|| {
                    let names = names.clone();
                    Box::new(move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                        names.choose(None, cx)
                    }) as _
                });
                let row = ds::setting_row(
                    SharedString::from(format!("node-name-{}", names.type_name)),
                    names.type_name.clone(),
                    format!("Automatically its {}", names.default),
                    node_name_dropdown(names),
                    reset,
                );
                if index + 1 < count {
                    div().child(row).border_b_1().dotted(cx).into_any_element()
                } else {
                    row.into_any_element()
                }
            })
            .collect()
    }

    /// Shows another scope's values, after writing any typing to the scope it was typed in.
    fn set_scope(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_typing(cx);
        self.scope = scope;
        self.show_text_values(window, cx);
        cx.notify();
    }

    /// Writes text field `index` to its setting, then shows the value as the settings hold it,
    /// trimmed or refused.
    fn write_text(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_text(index, cx);
        self.show_text_values(window, cx);
    }

    /// Writes every field's typing not yet written to its setting, in the scope it was typed in.
    fn commit_typing(&mut self, cx: &mut App) {
        for index in 0..self.text_inputs.len() {
            if self.text_inputs[index].edited(cx) {
                self.commit_text(index, cx);
            }
        }
    }

    /// Writes text field `index`'s text to its setting, when it differs: empty is unset where
    /// the setting may be. Every way a field is written comes here.
    fn commit_text(&mut self, index: usize, cx: &mut App) {
        let Some(input) = self.text_inputs.get(index) else {
            return;
        };
        let typed = input.editor.read(cx).text(cx);
        let text = typed.trim().to_owned();
        let value = match input.field.kind {
            FieldKind::Text { nullable: true } if text.is_empty() => Value::Null,
            _ => Value::String(text),
        };
        let target = Target {
            scope: self.scope.clone(),
            field: input.field,
        };
        if *SettingsValues::of(StudioSettings::get(cx)).value_in(&target.scope, target.field)
            != value
        {
            target.set(value, cx);
        }
        self.text_inputs[index].shown = typed;
    }

    /// The OpenRouter key row's control (spec 019): a field to store a key, which fills the
    /// control column and says at its end whether the keychain holds one; under it one line of
    /// buttons of one size, a dialog's ([`ds::button`]): Store, Test and Remove, and where
    /// provider keys are set; then what the last Store, Remove or Test said. Store's tooltip
    /// says what a key lets Studio send, where the person gives it.
    fn key_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = Models::try_global(cx).map(|models| models.read(cx).key_state());
        let (status, color) = match state {
            Some(KeyState::Stored) => ("Stored", Color::Success),
            Some(KeyState::Reading) => ("Reading the keychain…", Color::Muted),
            Some(KeyState::None) | None => ("None stored", Color::Muted),
        };
        let stored = state == Some(KeyState::Stored);
        let typing = !self.key_editor.read(cx).text(cx).trim().is_empty();
        let button = |id: &'static str, label: &'static str| {
            ds::button(id, label).style(ButtonStyle::Outlined)
        };
        v_flex()
            .w_full()
            .gap(px(space::SM))
            .child(
                ds::field_frame(false, cx)
                    .w_full()
                    .key_context("SettingsField")
                    .on_action(
                        cx.listener(|this, _: &menu::Confirm, window, cx| {
                            this.store_key(window, cx)
                        }),
                    )
                    .child(ds::field_input(self.key_editor.clone()))
                    .child(
                        div()
                            .flex_none()
                            .child(ds::text::muted(status).color(color).single_line()),
                    ),
            )
            .child(
                h_flex()
                    .debug_selector(|| "key-actions".into())
                    .flex_wrap()
                    .gap(px(space::SM))
                    .items_center()
                    .child(
                        button("store-key", "Store")
                            .disabled(!typing)
                            .tip(studio_ui::ds::tooltip(KEY_SENDS))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.store_key(window, cx)),
                            ),
                    )
                    .when(stored, |row| {
                        row.child(
                            button("test-key", "Test")
                                .disabled(self.key_test.is_some())
                                .tip(studio_ui::ds::tooltip(
                                    "Ask the fast model for one word, with this key",
                                ))
                                .on_click(cx.listener(|this, _, _, cx| this.test_key(cx))),
                        )
                        .child(
                            button("remove-key", "Remove")
                                .on_click(cx.listener(|this, _, _, cx| this.remove_key(cx))),
                        )
                    })
                    .child(
                        button("provider-keys", "Provider keys…")
                            .tip(studio_ui::ds::tooltip(
                                "Your own Anthropic, OpenAI or Google key, set in your OpenRouter \
                                 workspace, is used for that provider's models and billed to that \
                                 account. Studio never holds one.",
                            ))
                            .on_click(|_, _, cx| {
                                cx.open_url("https://openrouter.ai/settings/integrations")
                            }),
                    ),
            )
            .children(self.key_notice.clone().map(ds::text::muted))
            .into_any_element()
    }

    fn store_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.key_editor.read(cx).text(cx);
        if key.trim().is_empty() {
            return;
        }
        self.key_editor
            .update(cx, |editor, cx| editor.clear(window, cx));
        self.put_key(key, cx);
    }

    /// The smallest call there is, with the stored key and the fast model: says the model and
    /// the time, or why it failed.
    fn test_key(&mut self, cx: &mut Context<Self>) {
        let Some(models) = Models::try_global(cx) else {
            return;
        };
        let call = models.read(cx).test_connection(cx);
        self.key_notice = Some("Testing…".to_owned());
        self.key_test = Some(cx.spawn(async move |this, cx| {
            let answer = call.await;
            this.update(cx, |this, cx| {
                this.key_notice = Some(match answer {
                    Ok(answer) => format!(
                        "Connected: {} answered in {:.1} s.",
                        answer.model,
                        answer.elapsed.as_secs_f32()
                    ),
                    Err(error) => format!("Not connected: {error}"),
                });
                this.key_test = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn remove_key(&mut self, cx: &mut Context<Self>) {
        self.put_key(String::new(), cx);
    }

    fn put_key(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(models) = Models::try_global(cx) else {
            return;
        };
        let removing = key.trim().is_empty();
        // A test under way was of the key before: its answer would read as this one's.
        self.key_test = None;
        let written = models.update(cx, |models, cx| models.set_key(key, cx));
        cx.spawn(async move |this, cx| {
            let result = written.await;
            this.update(cx, |this, cx| {
                this.key_notice = Some(match (result, removing) {
                    (Ok(()), false) => "Stored in the keychain.".to_owned(),
                    (Ok(()), true) => "Removed.".to_owned(),
                    (Err(error), false) => {
                        format!("Kept for this run; the keychain did not keep it: {error}")
                    }
                    (Err(error), true) => format!("The keychain did not remove it: {error}"),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Text field `index`'s control: the field, which Enter writes.
    fn text_control(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        ds::field_frame(false, cx)
            .key_context("SettingsField")
            .w_full()
            .on_action(cx.listener(move |this, _: &menu::Confirm, window, cx| {
                this.write_text(index, window, cx)
            }))
            .child(ds::field_input(self.text_inputs[index].editor.clone()))
            .into_any_element()
    }
}

/// One setting in one scope: what a control reads and writes.
#[derive(Clone)]
struct Target {
    scope: Scope,
    field: &'static SettingField,
}

impl Target {
    fn set(&self, value: Value, cx: &mut App) {
        let target = self.clone();
        studio_settings::update(cx, move |settings| {
            if let Ok(next) = settings.with_value_in(&target.scope, target.field, value) {
                *settings = next;
            }
        });
    }

    fn id(&self, part: &str) -> SharedString {
        format!("{}-{part}", self.field.path.join(".")).into()
    }
}

/// A stepper within the field's range, in a segmented control's track, so it is as tall as the
/// other settings' controls and shows the edge they line up on.
fn stepper(
    cx: &App,
    target: &Target,
    value: f64,
    min: f64,
    max: f64,
    step: f64,
    integer: bool,
) -> AnyElement {
    let shown = if integer {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    };
    let to_value = move |next: f64| -> Value {
        if integer {
            Value::from(next as i64)
        } else {
            serde_json::Number::from_f64(next).map_or(Value::Null, Value::Number)
        }
    };
    let (down, up) = (target.clone(), target.clone());
    ds::segmented_track(cx)
        .child(
            studio_ui::ds::icon_button(target.id("down"), IconName::Dash)
                .disabled(value <= min)
                .on_click(move |_, _, cx| {
                    down.set(to_value((value - step).max(min)), cx);
                }),
        )
        .child(
            div()
                .w(px(ds::size::STEPPER_VALUE))
                .flex()
                .justify_center()
                .child(ds::text::body(shown)),
        )
        .child(
            studio_ui::ds::icon_button(target.id("up"), IconName::Plus)
                .disabled(value >= max)
                .on_click(move |_, _, cx| {
                    up.set(to_value((value + step).min(max)), cx);
                }),
        )
        .into_any_element()
}

/// A menu of named values, its trigger showing the current one's name; the current one is
/// checked.
fn dropdown(target: &Target, current: Value, options: Options) -> AnyElement {
    let shown = options
        .iter()
        .find(|(_, value)| *value == current)
        .map(|(label, _)| label.clone())
        .unwrap_or_else(|| current.as_str().unwrap_or_default().to_owned().into());
    let trigger = studio_ui::ds::select_trigger(target.id("trigger"), shown, None);
    menu_of(target, current, options, trigger)
}

/// A menu of named values under `trigger`, filling the control column; the current one is
/// checked.
fn menu_of(
    target: &Target,
    current: Value,
    options: Options,
    trigger: studio_ui::ds::Button,
) -> AnyElement {
    let target = target.clone();
    PopoverMenu::new(target.id("menu"))
        .full_width(true)
        .trigger(trigger)
        .menu(move |window, cx| {
            let options = options.clone();
            let current = current.clone();
            let target = target.clone();
            Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                for (label, value) in options.iter() {
                    let target = target.clone();
                    let checked = *value == current;
                    let value = value.clone();
                    menu =
                        menu.toggleable_entry(label.clone(), checked, IconPosition::Start, None, {
                            move |_, cx| target.set(value.clone(), cx)
                        });
                }
                menu
            }))
        })
        .anchor(gpui::Anchor::TopRight)
        .into_any_element()
}

/// A model picker (spec 019): the models OpenRouter lists that take a schema, with their
/// prices, and the one set when the list does not hold it. Its trigger shows the model's name
/// without its provider, cut short where the column is narrow, and its price whole after it,
/// since the price is what a person chooses by; the full name, id and price are its tooltip.
fn model_control(target: &Target, values: &SettingsValues, cx: &App) -> AnyElement {
    let current = values.value_in(&target.scope, target.field).clone();
    let choices = Models::try_global(cx)
        .map(|models| models.read(cx).choices())
        .unwrap_or_default();
    let mut options: Vec<(SharedString, Value)> = choices
        .iter()
        .map(|choice| {
            (
                SharedString::from(choice.label()),
                Value::from(choice.id.clone()),
            )
        })
        .collect();
    if let Some(id) = current.as_str()
        && !options.iter().any(|(_, value)| value == &current)
    {
        options.insert(0, (SharedString::from(id.to_owned()), current.clone()));
    }
    let id = target.id("trigger");
    let trigger = match choices
        .iter()
        .find(|choice| current.as_str() == Some(choice.id.as_str()))
    {
        Some(choice) => studio_ui::ds::select_trigger(
            id,
            choice.short_name().to_owned(),
            Some(
                format!(
                    "{} ({}) · {} per million tokens",
                    choice.name,
                    choice.id,
                    choice.price()
                )
                .into(),
            ),
        )
        .detail(choice.price()),
        None => {
            studio_ui::ds::select_trigger(id, current.as_str().unwrap_or_default().to_owned(), None)
        }
    };
    menu_of(target, current, Rc::from(options), trigger)
}

/// A single-line field's editor at the field text's size (`ds::field_text`), as every field in
/// Studio has it: Settings makes each of its fields here, so none is left at the editor's own,
/// larger size.
fn field_editor(placeholder: &str, window: &mut Window, cx: &mut Context<Editor>) -> Editor {
    let mut editor = Editor::single_line(window, cx);
    editor.set_placeholder_text(placeholder, window, cx);
    editor.set_text_style_refinement(ds::field_text(cx));
    editor
}

/// The choice of the property that names a type's nodes, as the canvas and the table offer it.
fn node_name_dropdown(names: TypeNaming) -> AnyElement {
    let id = names.type_name.clone();
    PopoverMenu::new(SharedString::from(format!("node-name-menu-{id}")))
        .full_width(true)
        .trigger(studio_ui::ds::select_trigger(
            SharedString::from(format!("node-name-trigger-{id}")),
            studio_ui::node_names::shown(&names),
            None,
        ))
        .menu(move |window, cx| {
            let names = names.clone();
            Some(ContextMenu::build(window, cx, move |menu, _, _| {
                studio_ui::node_names::add_to(menu, &names)
            }))
        })
        .anchor(gpui::Anchor::TopRight)
        .into_any_element()
}

/// The font choices, listed from the system once for every Settings tab: "Default", then every
/// font by name. `None` while they are listed.
#[derive(Default)]
struct FontChoices {
    options: Option<Options>,
}

impl Global for FontChoices {}

/// Lists the system's fonts off the main thread, once, when the first Settings tab opens: the
/// platform enumerates every face it has, too slow for a frame (Zed's `FontFamilyCache`
/// prefetches them in the background for the same reason).
fn read_fonts(cx: &mut App) {
    if cx.has_global::<FontChoices>() {
        return;
    }
    cx.set_global(FontChoices::default());
    let text_system = cx.text_system().clone();
    let listing = cx.background_spawn(async move {
        let mut fonts = text_system.all_font_names();
        fonts.sort();
        fonts.dedup();
        fonts.retain(|name| !name.starts_with('.'));
        fonts
    });
    cx.spawn(async move |cx| {
        let fonts = listing.await;
        let options: Options = std::iter::once(("Default".into(), Value::Null))
            .chain(
                fonts
                    .into_iter()
                    .map(|name| (name.clone().into(), Value::from(name))),
            )
            .collect();
        cx.update(|cx| {
            cx.update_global::<FontChoices, _>(|fonts, _| fonts.options = Some(options))
        });
    })
    .detach();
}

/// The font choices once they are listed.
fn font_choices(cx: &App) -> Option<Options> {
    cx.try_global::<FontChoices>()?.options.clone()
}

/// A font field's choices while the system's fonts are listed: "Default" and the font chosen,
/// so the field shows its value.
fn fonts_being_read(current: &Value) -> Options {
    std::iter::once(("Default".into(), Value::Null))
        .chain(
            current
                .as_str()
                .map(|name| (SharedString::from(name.to_owned()), current.clone())),
        )
        .collect()
}

fn control(
    target: &Target,
    values: &SettingsValues,
    fonts: Option<&Options>,
    cx: &App,
) -> AnyElement {
    let current = values.value_in(&target.scope, target.field).clone();
    match &target.field.kind {
        // Up to three choices side by side, which the narrowest control column holds
        // (`ds::size::SETTING_CONTROL_MIN`); more are a menu.
        FieldKind::Choice(choices) if choices.len() <= SEGMENTED_CHOICES => {
            let mut segments = ds::segmented_track(cx);
            for choice in choices {
                let choice_target = target.clone();
                let value = Value::from(choice.value.clone());
                let selected = current == value;
                segments = segments.child(
                    ds::segment(target.id(&choice.value), choice.label.clone(), selected, cx)
                        .when_some(choice.description.clone(), |segment, description| {
                            segment.tip(studio_ui::ds::tooltip(description))
                        })
                        .on_click(move |_, _, cx| choice_target.set(value.clone(), cx)),
                );
            }
            segments.into_any_element()
        }
        FieldKind::Choice(choices) => dropdown(
            target,
            current,
            choices
                .iter()
                .map(|c| (c.label.clone().into(), Value::from(c.value.clone())))
                .collect(),
        ),
        FieldKind::Number {
            min,
            max,
            step,
            integer,
        } => stepper(
            cx,
            target,
            current.as_f64().unwrap_or_default(),
            *min,
            *max,
            *step,
            *integer,
        ),
        FieldKind::Toggle => {
            let on = current.as_bool().unwrap_or_default();
            let switch_target = target.clone();
            ds::switch(target.id("switch"), on.into(), cx)
                .on_click(move |state, _, cx| {
                    switch_target.set(Value::Bool(*state == ToggleState::Selected), cx)
                })
                .into_any_element()
        }
        FieldKind::Custom(kind) if kind == "theme" => {
            let names = ThemeRegistry::global(cx).list_names();
            dropdown(
                target,
                current,
                names
                    .into_iter()
                    .map(|name| (name.clone(), Value::from(name.to_string())))
                    .collect(),
            )
        }
        FieldKind::Custom(kind) if kind == "font" => {
            let options = fonts.cloned().unwrap_or_else(|| fonts_being_read(&current));
            dropdown(target, current, options)
        }
        FieldKind::Custom(_) | FieldKind::Text { .. } => {
            let shown = match &current {
                Value::Null => "Not set".to_owned(),
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            ds::text::muted(shown)
                .single_line()
                .truncate()
                .into_any_element()
        }
    }
}

impl SettingsView {
    /// The scope switch, when a graph is open: the shared values, or this graph's own.
    fn render_scope(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (key, name) = self.graph.clone()?;
        let all = self.scope == Scope::All;
        Some(
            ds::segmented_track(cx)
                .child(
                    ds::segment("scope-all", "All graphs", all, cx)
                        .tip(studio_ui::ds::tooltip("Settings for every graph"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_scope(Scope::All, window, cx)
                        })),
                )
                .child(
                    ds::segment("scope-graph", name.clone(), !all, cx)
                        .tip(studio_ui::ds::tooltip(format!(
                            "Values for {name} only, over those for all graphs"
                        )))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.set_scope(Scope::Graph(key.clone()), window, cx)
                        })),
                ),
        )
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).text(cx).to_lowercase();
        let query = query.trim();
        let searching = !query.is_empty();
        let scope = self.scope.clone();
        let in_scope = |field: &&'static SettingField| scope == Scope::All || field.per_graph;
        let mut sections: Vec<&'static str> = studio_settings::sections()
            .into_iter()
            .filter(|section| {
                studio_settings::fields()
                    .iter()
                    .filter(in_scope)
                    .any(|f| f.section == *section)
            })
            .collect();
        // A page that is no setting's field: shown whatever the scope, which it ignores.
        sections.push(STORAGE);
        let named = self.named_graph(cx);
        if named.is_some() {
            sections.push(NODE_NAMES);
        }
        let chosen = self
            .section
            .filter(|section| sections.contains(section))
            .or_else(|| sections.first().copied())
            .unwrap_or_default();
        let shown: Vec<&'static SettingField> = studio_settings::fields()
            .iter()
            .filter(in_scope)
            .filter(|field| {
                if searching {
                    field.title.to_lowercase().contains(query)
                        || field.description.to_lowercase().contains(query)
                        || field.path.join(".").contains(query)
                } else {
                    field.section == chosen
                }
            })
            .collect();
        let fonts = font_choices(cx);
        let values = &self.values;
        let path = studio_settings::settings_path();
        let settings_problems = studio_settings::settings_problems(cx);
        let keymap_problems = studio_settings::keymap_problems(cx).to_vec();
        let tell = self.tell;
        let rule = ds::surface::rule(cx);
        let changed_word = if scope == Scope::All {
            "changed"
        } else {
            "own"
        };

        // The tab's width, kept for the next frame when it changes. Narrower than the nav and a
        // readable page, the sections are chips above the page instead of a column beside it.
        let width = window.use_keyed_state("settings-width", cx, |_, _| None::<Pixels>);
        let compact = (*width.read(cx)).is_some_and(|width| width < px(COMPACT_BELOW));
        let measure = {
            let width = width.clone();
            canvas(
                move |bounds, _, cx| {
                    let now = bounds.size.width;
                    if *width.read(cx) != Some(now) {
                        width.update(cx, |kept, cx| {
                            *kept = Some(now);
                            cx.notify();
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
        };
        let chip_names: Vec<&'static str> = sections.clone();
        // The chips keep their height up to half the tab, and scroll past it, so a short tab
        // always leaves the page room.
        let chips = h_flex()
            .id("settings-chips")
            .debug_selector(|| "settings-chips".into())
            .flex_none()
            .max_h_1_2()
            .overflow_y_scroll()
            .flex_wrap()
            .gap(px(space::XS))
            .px(px(space::PAGE))
            .pt(px(space::MD))
            .children(chip_names.into_iter().enumerate().map(|(index, section)| {
                ds::button(("settings-chip", index), section)
                    .style(if !searching && section == chosen {
                        ButtonStyle::Filled
                    } else {
                        ButtonStyle::Subtle
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.section = Some(section);
                        this.search
                            .update(cx, |search, cx| search.clear(window, cx));
                        cx.notify();
                    }))
            }));
        let nav = v_flex()
            .id("settings-nav")
            .debug_selector(|| "settings-nav".into())
            .w(px(ds::size::NAV))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .pt(px(space::PAGE))
            .gap(px(space::WITHIN))
            .border_r_1()
            .border_color(rule)
            .children(
                sections
                    .iter()
                    .copied()
                    .enumerate()
                    .map(|(index, section)| {
                        let count = match (&self.graph, section == NODE_NAMES) {
                            (Some((key, _)), true) => StudioSettings::get(cx).labels_for(key).len(),
                            _ => studio_settings::fields()
                                .iter()
                                .filter(in_scope)
                                .filter(|f| {
                                    f.section == section && !values.is_default_in(&scope, f)
                                })
                                .count(),
                        };
                        ds::SidebarRow::new(("settings-section", index), section)
                            .selected(!searching && section == chosen)
                            .when(count > 0, |row| {
                                row.end(ds::sidebar_count(format!("{count} {changed_word}")))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.section = Some(section);
                                this.search
                                    .update(cx, |search, cx| search.clear(window, cx));
                                cx.notify();
                            }))
                    }),
            );

        // While searching, the matches are grouped by section under a label each.
        let mut groups: Vec<(&str, Vec<&'static SettingField>)> = Vec::new();
        for field in shown {
            match groups.last_mut() {
                Some((section, fields)) if *section == field.section => fields.push(field),
                _ => groups.push((&field.section, vec![field])),
            }
        }
        // The graph's types, for "Node names" or a search that finds them.
        let node_names = named
            .as_ref()
            .filter(|_| searching || chosen == NODE_NAMES)
            .map(|(session, schema)| {
                let rows =
                    self.node_name_rows(session, schema, if searching { query } else { "" }, cx);
                (
                    self.graph.clone().map(|(_, name)| name).unwrap_or_default(),
                    rows,
                )
            })
            .filter(|(_, rows)| !rows.is_empty());
        let scoped = scope_applies(chosen, searching, &scope);
        // Omnigraph Cloud's sign-in shows under its address.
        let cloud_shown = !searching && chosen == CLOUD;
        // The picker's sources and hidden graphs follow the connection's settings, and are found
        // by a search for them.
        let connections_shown = if searching {
            Page::Connections.found_by(query)
        } else {
            chosen == CONNECTION
        };
        let storage_shown = if searching {
            Page::Storage.found_by(query)
        } else {
            chosen == STORAGE
        };
        let empty = groups.is_empty()
            && node_names.is_none()
            && !cloud_shown
            && !connections_shown
            && !storage_shown;
        // The sources lead their page; a search finds them among the settings it lists.
        let sources_first = connections_shown && !searching;
        let body = v_flex()
            .debug_selector(|| "settings-body".into())
            .w_full()
            .max_w(px(ds::size::READING_WIDTH))
            .gap(px(space::BETWEEN))
            .when(sources_first, |body| body.child(self.sources.clone()))
            .children(groups.into_iter().map(|(section, fields)| {
                let count = fields.len();
                v_flex()
                    .gap(px(space::SM))
                    .when(searching, |group| group.child(ds::text::meta(section)))
                    .child(ds::card(cx).px(px(space::XL)).children(
                        fields.into_iter().enumerate().map(|(index, field)| {
                            let target = Target {
                                scope: scope.clone(),
                                field,
                            };
                            let overridden = !values.is_default_in(&scope, field);
                            let reset = overridden.then(|| {
                                let target = target.clone();
                                Box::new(
                                    move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                                        let target = target.clone();
                                        studio_settings::update(cx, move |s| {
                                            *s = s.reset_in(&target.scope, target.field)
                                        });
                                    },
                                ) as _
                            });
                            // In a graph's scope, an own value says what every other graph uses.
                            let description = match (&scope, overridden) {
                                (Scope::Graph(_), true) => format!(
                                    "{} All graphs: {}.",
                                    field.description,
                                    studio_ui::format_value(values.at(&field.path))
                                ),
                                _ => field.description.clone(),
                            };
                            let text_input = self
                                .text_inputs
                                .iter()
                                .position(|input| std::ptr::eq(input.field, field));
                            let control = match (text_input, &field.kind) {
                                (Some(index), _) => self.text_control(index, cx),
                                (None, FieldKind::Custom(kind)) if kind == "openrouter-key" => {
                                    self.key_control(cx)
                                }
                                (None, FieldKind::Custom(kind)) if kind == "model" => {
                                    model_control(&target, values, cx)
                                }
                                _ => control(&target, values, fonts.as_ref(), cx),
                            };
                            let row = ds::setting_row(
                                target.id("row"),
                                field.title.clone(),
                                description,
                                control,
                                reset,
                            );
                            let row = v_flex().child(row);
                            if index + 1 < count {
                                row.border_b_1().dotted(cx)
                            } else {
                                row
                            }
                        }),
                    ))
            }))
            .children(node_names.map(|(graph, rows)| {
                v_flex()
                    .gap(px(space::SM))
                    .when(searching, |group| group.child(ds::text::meta(NODE_NAMES)))
                    .child(ds::text::muted(format!(
                        "The property that names each type's nodes in {graph}: on the canvas, in \
                         the tree, the inspector and tables."
                    )))
                    .child(ds::card(cx).px(px(space::XL)).children(rows))
            }))
            .when(cloud_shown, |body| body.child(self.cloud.clone()))
            .when(connections_shown && searching, |body| {
                body.child(self.sources.clone())
            })
            .when(connections_shown, |body| {
                body.child(self.connections.clone())
            })
            .when(storage_shown, |body| body.child(self.storage.clone()))
            .when(empty, |body| {
                body.child(
                    div()
                        .pt(px(space::XXXL))
                        .child(ds::text::muted(format!("No setting matches “{query}”"))),
                )
            });

        let page = v_flex()
            .id("settings-page")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_y_scroll()
            .px(px(if compact {
                space::PAGE
            } else {
                space::PAGE + space::MD
            }))
            .py(px(space::PAGE))
            .gap(px(space::XL))
            .child(
                h_flex()
                    .w_full()
                    .max_w(px(ds::size::READING_WIDTH))
                    .flex_wrap()
                    .items_center()
                    .gap(px(space::CONTROLS))
                    .child(ds::text::heading(if searching {
                        SharedString::from("Search")
                    } else {
                        SharedString::from(chosen)
                    }))
                    .child(div().flex_1())
                    .children(self.render_scope(cx).filter(|_| scoped))
                    // The search takes what the line leaves, between a least and its usual width,
                    // so it never shrinks to a stub: the buttons wrap below it instead.
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(ds::size::SEARCH_MIN))
                            .max_w(px(ds::size::FIELD))
                            .child(ds::search_field(self.search.clone(), cx).w_full()),
                    )
                    // The two file buttons wrap together, never one alone.
                    .child(
                        h_flex()
                            .gap(px(space::CONTROLS))
                            .child(
                                studio_ui::ds::icon_button("reveal-settings", IconName::Folder)
                                    .tip(studio_ui::ds::tooltip(format!(
                                        "Show settings.json · {}",
                                        path.display()
                                    )))
                                    .on_click(move |_, _, cx| cx.reveal_path(&path)),
                            )
                            .child(
                                studio_ui::ds::icon_button("reveal-keymap", IconName::Keyboard)
                                    .tip(studio_ui::ds::tooltip(format!(
                                        "Show keymap.json, your shortcuts · {}",
                                        studio_settings::keymap_path().display()
                                    )))
                                    .on_click(move |_, _, cx| show_keymap_file(tell, cx)),
                            ),
                    ),
            )
            .children(file_problems(
                "settings.json",
                settings_problems,
                |cx| cx.reveal_path(&studio_settings::settings_path()),
                cx,
            ))
            .children(file_problems(
                "keymap.json",
                keymap_problems,
                move |cx| show_keymap_file(tell, cx),
                cx,
            ))
            .child(body);
        div()
            .id("settings")
            .relative()
            .size_full()
            .child(measure)
            .child(if compact {
                v_flex()
                    .size_full()
                    .child(chips)
                    .child(page)
                    .into_any_element()
            } else {
                // `h_flex` centres its children across; the page and the section list take the
                // tab's height, or the page is as tall as its content and never scrolls.
                h_flex()
                    .size_full()
                    .items_stretch()
                    .child(nav)
                    .child(page)
                    .into_any_element()
            })
    }
}

/// Whether the scope switch shows: where it changes something, a section with a setting a graph
/// may override, a search, or a graph's scope already chosen, to switch back from.
fn scope_applies(section: &str, searching: bool, scope: &Scope) -> bool {
    searching
        || *scope != Scope::All
        || studio_settings::fields()
            .iter()
            .any(|field| field.per_graph && field.section == section)
}

/// Shows `keymap.json`, written first with a starting point when the person has none, off the
/// main thread (the write is synced to disk). One that cannot be written is said in a toast
/// with its path and why ([`Tell`]), as the button would otherwise do nothing.
fn show_keymap_file(tell: Tell, cx: &mut App) {
    let written = cx.background_spawn(async { crate::keymaps::user_keymap_file() });
    cx.spawn(async move |cx| {
        let written = written.await;
        cx.update(|cx| match written {
            Ok(path) => cx.reveal_path(&path),
            Err(error) => {
                let message = format!(
                    "keymap.json could not be written at {}: {error}",
                    studio_settings::keymap_path().display()
                );
                log::error!("{message}");
                tell(cx, ToastKind::Error, message);
            }
        });
    })
    .detach();
}

/// A file's problems, one line each, with a button that shows the file. Nothing when there
/// are none.
fn file_problems(
    file: &'static str,
    problems: Vec<String>,
    show: impl Fn(&mut App) + 'static,
    cx: &App,
) -> Option<impl IntoElement> {
    let title = match problems.len() {
        0 => return None,
        1 => format!("A problem in {file}"),
        count => format!("{count} problems in {file}"),
    };
    Some(
        div().w_full().max_w(px(ds::size::READING_WIDTH)).child(
            studio_ui::ds::callout(Severity::Warning, title)
                .description_slot(
                    v_flex()
                        .gap(px(space::XS))
                        .children(problems.iter().map(|problem| problem_text(problem, cx))),
                )
                .actions_slot(
                    ds::button(
                        SharedString::from(format!("show-{file}")),
                        format!("Show {file}"),
                    )
                    .on_click(move |_, _, cx| show(cx)),
                ),
        ),
    )
}

/// A problem as the tab shows it: muted text, each `code` span in the text colour on a faint
/// fill, its backticks dropped.
fn problem_text(problem: &str, cx: &App) -> impl IntoElement {
    let mut text = String::with_capacity(problem.len());
    let mut spans = Vec::new();
    let mut open = None;
    for c in problem.chars() {
        if c == '`' {
            match open.take() {
                Some(start) => spans.push(start..text.len()),
                None => open = Some(text.len()),
            }
        } else {
            text.push(c);
        }
    }
    let code = HighlightStyle {
        color: Some(Color::Default.color(cx)),
        background_color: Some(ds::surface::tag(cx)),
        ..HighlightStyle::default()
    };
    div()
        .text_size(ds::text::body_size(cx))
        .text_color(Color::Muted.color(cx))
        .child(StyledText::new(text).with_highlights(spans.into_iter().map(|span| (span, code))))
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    /// The scope switch shows only where a graph's own value can be set.
    #[test]
    fn the_scope_switch_shows_where_a_graph_may_override() {
        assert!(scope_applies("Browsing", false, &Scope::All));
        assert!(!scope_applies(CLOUD, false, &Scope::All));
        assert!(!scope_applies("Appearance", false, &Scope::All));
        assert!(
            scope_applies(CLOUD, true, &Scope::All),
            "a search spans every section"
        );
        assert!(
            scope_applies("Browsing", false, &Scope::Graph("k".into())),
            "a graph's scope keeps the switch to leave it"
        );
    }

    /// Settings draws the design system's controls at the heights the rest of Studio draws
    /// them: a menu or a button at a button's height, as the inspector's menus and a dialog's
    /// buttons are; a field, a segmented choice and a stepper at a control's, as a dialog's
    /// fields and the table toolbar's view switch are. The key row's actions are one line of
    /// buttons that height.
    #[gpui::test]
    fn every_setting_control_takes_its_kinds_height(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            studio_settings::init_test(cx);
        });
        let (view, cx): (_, &mut VisualTestContext) =
            cx.add_window_view(|window, cx| SettingsView::new(None, crate::tell, window, cx));
        let menu = ds::size::BAR_BUTTON;
        let control = ds::size::CONTROL;
        let mut measured = 0;
        for section in studio_settings::sections() {
            view.update(cx, |view, cx| {
                view.section = Some(section);
                cx.notify();
            });
            cx.run_until_parked();
            for field in studio_settings::fields()
                .iter()
                .filter(|f| f.section == section)
            {
                let expected = match &field.kind {
                    FieldKind::Choice(choices) if choices.len() <= SEGMENTED_CHOICES => control,
                    FieldKind::Choice(_) => menu,
                    FieldKind::Number { .. } | FieldKind::Text { .. } => control,
                    FieldKind::Custom(kind) if kind == "openrouter-key" => continue,
                    FieldKind::Custom(_) => menu,
                    FieldKind::Toggle => continue,
                };
                let id = format!("setting-control {}-row", field.path.join("."));
                let bounds = cx
                    .debug_bounds(Box::leak(id.clone().into_boxed_str()))
                    .unwrap_or_else(|| panic!("{id} was not drawn"));
                assert_eq!(bounds.size.height, px(expected), "{id}");
                measured += 1;
            }
        }
        assert!(measured > 15, "{measured} controls measured");
        view.update(cx, |view, cx| {
            view.section = Some("Models");
            cx.notify();
        });
        cx.run_until_parked();
        let actions = cx
            .debug_bounds("key-actions")
            .expect("the key row's actions");
        assert_eq!(
            actions.size.height,
            px(menu),
            "one line of buttons at a button's height"
        );
    }

    /// A tab narrower than a nav and a readable page shows its sections as chips above the page,
    /// and its header keeps the search a usable width with the file buttons together beneath it;
    /// a wide tab keeps the column. Nothing is clipped at the tab's edge either way.
    #[gpui::test]
    fn a_narrow_tab_shows_chips_and_keeps_the_search_usable(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            studio_settings::init_test(cx);
            graph_store::ConnectionRegistry::init_for_tests(cx);
        });
        let (view, cx): (_, &mut VisualTestContext) =
            cx.add_window_view(|window, cx| SettingsView::new(None, crate::tell, window, cx));
        for (width, chips) in [(900., false), (400., true)] {
            cx.simulate_resize(gpui::size(px(width), px(700.)));
            view.update(cx, |view, cx| {
                view.section = Some(CONNECTION);
                cx.notify();
            });
            cx.run_until_parked();
            cx.run_until_parked();
            assert_eq!(
                cx.debug_bounds("settings-chips").is_some(),
                chips,
                "{width}"
            );
            assert_eq!(cx.debug_bounds("settings-nav").is_some(), !chips, "{width}");
            let page = cx.debug_bounds("add-connection").expect("the add button");
            assert!(
                page.right() <= px(width) && page.left() >= px(0.),
                "the button is inside the tab at {width}: {page:?}"
            );
        }
    }

    fn plane_field(view: &SettingsView) -> usize {
        view.text_inputs
            .iter()
            .position(|input| input.field.path.join(".") == "default_control_plane")
            .expect("the control plane's address is a text setting")
    }

    /// A value drawn again while a field holds typing not yet written (a control pressed
    /// before the field hears it lost focus) leaves the typing; a field without any shows the
    /// new value, focused or not. Nothing here writes the settings file.
    #[gpui::test]
    fn typing_not_yet_written_outlives_the_values_drawn_again(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            studio_settings::init_test(cx);
        });
        let (view, cx): (_, &mut VisualTestContext) = cx.add_window_view(|window, cx| {
            SettingsView::new(Some(("k".into(), "Graph".into())), crate::tell, window, cx)
        });
        let index = view.read_with(cx, |view, _| plane_field(view));
        let editor = view.read_with(cx, |view, _| view.text_inputs[index].editor.clone());
        let section = view.read_with(cx, |view, _| view.text_inputs[index].field.section.clone());
        assert_eq!(section, CLOUD);
        // The Omnigraph Cloud section of an active window, where the field is drawn and hears
        // its focus come and go.
        cx.update(|window, _| window.activate_window());
        view.update(cx, |view, cx| {
            view.section = Some(CLOUD);
            cx.notify();
        });
        cx.run_until_parked();
        let text = |cx: &mut VisualTestContext| editor.read_with(cx, |editor, cx| editor.text(cx));

        // Focused without typing: a change elsewhere shows.
        cx.update(|window, cx| window.focus(&editor.focus_handle(cx), cx));
        let settings = StudioSettings {
            default_control_plane: "https://control.example".into(),
            ..StudioSettings::default()
        };
        cx.update(|_, cx| cx.set_global(settings));
        cx.run_until_parked();
        assert_eq!(text(cx), "https://control.example");

        // Typing; then a control is pressed, which moves the focus and draws the values before
        // the field hears it lost focus.
        editor.update_in(cx, |editor, window, cx| {
            editor.move_to_end(&Default::default(), window, cx)
        });
        cx.simulate_input("2");
        cx.run_until_parked();
        let search = view.read_with(cx, |view, _| view.search.clone());
        let kept = cx.update(|window, cx| {
            window.focus(&search.focus_handle(cx), cx);
            view.update(cx, |view, cx| view.show_text_values(window, cx));
            editor.read(cx).text(cx)
        });
        assert_eq!(kept, "https://control.example2", "the typing stays");
        // The field then writes; this test's settings refuse every write, so it shows the
        // value they hold.
        cx.run_until_parked();
        assert_eq!(text(cx), "https://control.example");
    }

    /// A key stored while a test of the key before is out drops that test: its answer, about
    /// the key before, would read as this one's. Before, a slow "Not connected" landed after
    /// "Stored in the keychain." and read as the new key's.
    #[gpui::test]
    fn storing_a_key_drops_the_test_of_the_one_before(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            studio_settings::init_test(cx);
        });
        // A model service that never answers: the test stays out.
        let http = http_client::FakeHttpClient::create(|_| std::future::pending());
        cx.update(|cx| Models::init_for_tests(http, Some("old-key"), cx));
        let (view, cx): (_, &mut VisualTestContext) = cx.add_window_view(|window, cx| {
            SettingsView::new(Some(("k".into(), "Graph".into())), crate::tell, window, cx)
        });
        view.update(cx, |view, cx| {
            view.test_key(cx);
            assert!(view.key_test.is_some(), "testing the old key");
            view.put_key("new-key".into(), cx);
            assert!(view.key_test.is_none(), "its test dropped");
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.key_notice.as_deref(), Some("Stored in the keychain."));
        });
    }

    /// The system's fonts are listed off the main thread when a tab opens, once for every tab;
    /// until they are in, a font field offers the font chosen, so it shows its value.
    #[gpui::test]
    fn fonts_are_listed_off_the_main_thread(cx: &mut TestAppContext) {
        cx.update(|cx| {
            read_fonts(cx);
            assert!(
                font_choices(cx).is_none(),
                "listed in the background, not here"
            );
            read_fonts(cx);
        });
        cx.run_until_parked();
        let listed = cx
            .update(|cx| font_choices(cx))
            .expect("the fonts are listed");
        let default = (SharedString::from("Default"), Value::Null);
        assert_eq!(listed[0], default);

        let chosen = Value::from("Iosevka");
        assert_eq!(
            fonts_being_read(&chosen).to_vec(),
            [default.clone(), (SharedString::from("Iosevka"), chosen)]
        );
        assert_eq!(fonts_being_read(&Value::Null).to_vec(), [default]);
    }

    /// Typing a field holds when the tab closes is written then: the field hears no loss of
    /// focus as it goes. Written once, not again by anything after.
    #[gpui::test]
    fn typing_is_written_when_the_tab_closes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            studio_settings::init_test(cx);
        });
        let (view, cx): (_, &mut VisualTestContext) =
            cx.add_window_view(|window, cx| SettingsView::new(None, crate::tell, window, cx));
        // This test's settings refuse a write by setting their values again, which counts it.
        let writes = Rc::new(std::cell::Cell::new(0));
        let _counted = cx.update(|_, cx| {
            let writes = writes.clone();
            cx.observe_global::<StudioSettings>(move |_| writes.set(writes.get() + 1))
        });
        let index = view.read_with(cx, |view, _| plane_field(view));
        let editor = view.read_with(cx, |view, _| view.text_inputs[index].editor.clone());
        editor.update_in(cx, |editor, window, cx| {
            editor.set_text("https://control.example", window, cx)
        });
        cx.run_until_parked();
        assert_eq!(writes.get(), 0, "typing alone writes nothing");

        // The tab goes with its window; the update that closes it releases the view.
        drop(view);
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        assert_eq!(writes.get(), 1);
    }

    /// Scrolls the wheel by `dy` (negative moves the content up) at `at`.
    fn wheel(at: gpui::Point<Pixels>, dy: f32, cx: &mut VisualTestContext) {
        cx.simulate_event(gpui::ScrollEvent {
            position: at,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(dy))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        cx.run_until_parked();
    }

    /// A settings page taller than the tab scrolls with the wheel, top to bottom and back, at the
    /// widest and at the compact width, in a tab too short to hold it: the page takes the tab's
    /// height, so the wheel has something to scroll and its end is reachable. The section list
    /// (a column, or chips) scrolls too where the tab is short, so no section is out of reach.
    #[gpui::test]
    fn a_tall_page_scrolls_top_to_bottom_and_back(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            studio_settings::init_test(cx);
            graph_store::ConnectionRegistry::init_for_tests(cx);
        });
        let (view, cx): (_, &mut VisualTestContext) =
            cx.add_window_view(|window, cx| SettingsView::new(None, crate::tell, window, cx));
        for (width, height) in [
            (1000., 320.),
            (400., 320.),
            (1000., 200.),
            (400., 240.),
            (400., 160.),
        ] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            view.update(cx, |view, cx| {
                view.section = Some(CONNECTION);
                cx.notify();
            });
            cx.run_until_parked();
            cx.run_until_parked();
            let at = gpui::point(px(width - 60.), px(height - 40.));
            let start = cx.debug_bounds("add-connection").expect("drawn").top();
            let body = cx.debug_bounds("settings-body").expect("the page body");
            assert!(
                body.bottom() > px(height),
                "{width}x{height}: the page is taller than the tab"
            );
            // Down, past the end.
            for _ in 0..30 {
                wheel(at, -400., cx);
            }
            let moved = cx.debug_bounds("add-connection").map(|b| b.top());
            assert!(
                moved.is_none_or(|top| top < start),
                "{width}x{height}: the wheel moved the page ({start:?} → {moved:?})"
            );
            let body = cx.debug_bounds("settings-body").expect("the page body");
            assert!(
                body.bottom() <= px(height),
                "{width}x{height}: the end of the page is reachable ({:?})",
                body.bottom()
            );
            // And back to the top.
            for _ in 0..30 {
                wheel(at, 400., cx);
            }
            let back = cx.debug_bounds("add-connection").expect("drawn").top();
            assert_eq!(back, start, "{width}x{height}: back at the top");
        }
    }

    /// Connections, asked for while the tab is scoped to the open graph (whose sections lack
    /// it), shows the whole tab's Connections page, not the first section the scope has.
    #[gpui::test]
    fn connections_is_shown_from_a_tab_scoped_to_a_graph(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            editor::init(cx);
            studio_settings::init_test(cx);
            graph_store::ConnectionRegistry::init_for_tests(cx);
        });
        let graph = Some(("server:https://a.test/g".to_owned(), "g".to_owned()));
        let (view, cx): (_, &mut VisualTestContext) =
            cx.add_window_view(move |window, cx| SettingsView::new(graph, crate::tell, window, cx));
        cx.simulate_resize(gpui::size(px(1000.), px(700.)));
        view.update_in(cx, |view, window, cx| {
            view.set_scope(Scope::Graph("server:https://a.test/g".into()), window, cx)
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("add-connection").is_none(),
            "not there in the graph's scope"
        );
        view.update_in(cx, |view, window, cx| {
            view.show_connections(None, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.scope.clone()), Scope::All);
        assert_eq!(
            view.read_with(cx, |view, _| view.section()),
            Some(CONNECTION)
        );
        assert!(
            cx.debug_bounds("add-connection").is_some(),
            "the Connections page is drawn"
        );
    }
}
