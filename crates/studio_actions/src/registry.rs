//! Studio's action registry (spec 055): one entry per GPUI action, under its GPUI name, holding
//! what GPUI does not know of it. GPUI holds the rest, the description (the doc comment) and the
//! argument schema, and the registry reads them from GPUI rather than keeping copies.
//!
//! A Studio action declares its entry where the action is declared: after a colon in Studio's
//! `actions!`, or with `entry!` after its struct (`studio_actions.rs`). An action
//! Studio links from Zed is its owner's row in [`ZED_OWNERS`], and only the person runs it.
//!
//! The palette lists by [`palette`] and [`is_available`], the keymap test reads
//! [`Entry::key`], and [`dispatch`] runs an action by name. None keeps a list of its own.

use std::collections::HashMap;
use std::sync::OnceLock;

use gpui::{Action, App, Global, Window};

/// The most an action changes when it runs. An action made for a write has that write's
/// effect even when it asks first, or stops at a draft that the person saves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Effect {
    /// Only what a window shows: its tabs, panes and docks, focus, selection, what it reads,
    /// and drafts that are not saved.
    Window,
    /// Studio's saved views (spec 024).
    Views,
    /// Something else that is not a graph: Studio's settings, files and graph list, the
    /// clipboard, another app or service (the browser, the file manager, a model), or Studio
    /// itself (quit, update).
    Outside,
    /// A graph: a commit, a branch made or deleted, a merge.
    Graph,
}

/// The effects that an action offered to agents can have. None writes a graph, and none reaches
/// outside the window except to saved views. An action that agents reach is written
///
/// ```
/// use studio_actions::registry::{AgentEffect, Reach};
/// let _ = Reach::Agents(AgentEffect::Window);
/// ```
///
/// and there is no way to write one that writes a graph:
///
/// ```compile_fail
/// use studio_actions::registry::{Effect, Reach};
/// let _ = Reach::Agents(Effect::Graph);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentEffect {
    /// Only what a window shows.
    Window,
    /// Studio's saved views.
    Views,
}

impl From<AgentEffect> for Effect {
    fn from(effect: AgentEffect) -> Self {
        match effect {
            AgentEffect::Window => Effect::Window,
            AgentEffect::Views => Effect::Views,
        }
    }
}

/// Who may run an action, with what it changes. The two are declared together, and `Agents`
/// takes only an [`AgentEffect`], so an action that writes a graph cannot reach agents however
/// it is declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reach {
    /// The person alone: keys, menus, the palette and the views.
    Person(Effect),
    /// Agents too, through the control socket (spec 055, step 3), as well as the person.
    Agents(AgentEffect),
}

impl Reach {
    /// What the action changes, whoever runs it.
    pub fn effect(self) -> Effect {
        match self {
            Reach::Person(effect) => effect,
            Reach::Agents(effect) => effect.into(),
        }
    }
}

/// Whether the command palette lists an action where it is available.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Palette {
    /// Listed where it is available.
    Listed,
    /// Never listed: the palette's own toggle, a menu's own keys, and Zed's actions that
    /// belong to Zed's own workspace.
    Internal,
}

/// Whether an action has a default key in `assets/keymaps/`, on every platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// A binding on every platform.
    Default,
    /// No binding on any platform, as in Zed: rare, destructive enough that a key would be
    /// pressed by accident, or reached with arguments from a view, a link or a menu. One the
    /// palette can build without arguments is listed there.
    Unbound,
}

/// When an action can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Available {
    /// Wherever GPUI's dispatch reaches one of its handlers: the focused element's, its
    /// window's, or the app's (`Window::is_action_available`).
    Focus,
    /// As `Focus`, and only while a condition holds. The crate that handles the action gives
    /// the condition at start ([`when`]). The text says why it is unavailable when the
    /// condition does not hold.
    When(&'static str),
}

/// What an action offered to agents is for: the groups `omnigraph-studio actions` and the
/// skill list them under, in this order (agent stress test, 2026-12-17: in name order, the
/// actions an agent needs first came past the first screen).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// A type's rows: its table or cards, under filters, and saved views of them.
    Rows,
    /// One node: its page, tree, canvas, history and text.
    Node,
    /// Walking a canvas: the nodes it expands, selects, hides and pins, and where it looks.
    Canvas,
    /// A graph of the person's, a link, a branch, a commit.
    Graph,
    /// The schema, and queries.
    Schema,
    /// The window's tabs: which is in front, closing one, back and forward.
    Tabs,
}

impl Purpose {
    /// Its heading where actions are listed.
    pub fn heading(self) -> &'static str {
        match self {
            Purpose::Rows => "A type's rows",
            Purpose::Node => "One node",
            Purpose::Canvas => "Walking a canvas",
            Purpose::Graph => "Graphs, links and branches",
            Purpose::Schema => "The schema and queries",
            Purpose::Tabs => "Tabs",
        }
    }
}

/// One action's entry: what GPUI does not know of it. Build one with [`person`] or [`agents`],
/// then [`internal`](Entry::internal), [`unbound`](Entry::unbound) and
/// [`when`](Entry::when) where it differs from the usual; an action offered to agents says what
/// it is for ([`purpose`](Entry::purpose)) and whether it is one of the few an agent needs most
/// ([`common`](Entry::common)), which order every list of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    reach: Reach,
    palette: Palette,
    key: Key,
    available: Available,
    purpose: Option<Purpose>,
    common: Option<u8>,
}

/// An entry the person alone may run. It is listed in the palette, has a default key, and is
/// available wherever GPUI's dispatch reaches it.
pub const fn person(effect: Effect) -> Entry {
    Entry::new(Reach::Person(effect))
}

/// An entry that agents may run as well as the person.
pub const fn agents(effect: AgentEffect) -> Entry {
    Entry::new(Reach::Agents(effect))
}

impl Entry {
    const fn new(reach: Reach) -> Self {
        Self {
            reach,
            palette: Palette::Listed,
            key: Key::Default,
            available: Available::Focus,
            purpose: None,
            common: None,
        }
    }

    /// What an action offered to agents is for, which groups it where they are listed. Every
    /// one says (a test holds it).
    pub const fn purpose(mut self, purpose: Purpose) -> Self {
        self.purpose = Some(purpose);
        self
    }

    /// One of the few actions an agent needs most, `rank`th among them: listed first, in that
    /// order, in `--help`, `actions` and at the front of the skill. No two share a rank (a test
    /// holds it).
    pub const fn common(mut self, rank: u8) -> Self {
        self.common = Some(rank);
        self
    }

    /// Never listed in the palette.
    pub const fn internal(mut self) -> Self {
        self.palette = Palette::Internal;
        self
    }

    /// Without a default key.
    pub const fn unbound(mut self) -> Self {
        self.key = Key::Unbound;
        self
    }

    /// Available only while a condition holds, which [`when`] gives at start; `reason` says why
    /// it is not.
    pub const fn when(mut self, reason: &'static str) -> Self {
        self.available = Available::When(reason);
        self
    }

    pub fn reach(&self) -> Reach {
        self.reach
    }

    pub fn effect(&self) -> Effect {
        self.reach.effect()
    }

    pub fn palette(&self) -> Palette {
        self.palette
    }

    pub fn key(&self) -> Key {
        self.key
    }

    pub fn available(&self) -> Available {
        self.available
    }

    pub fn what_for(&self) -> Option<Purpose> {
        self.purpose
    }

    /// Its rank among the actions an agent needs most ([`Entry::common`]); none for the rest.
    pub fn common_rank(&self) -> Option<u8> {
        self.common
    }
}

/// The owners of the Zed actions that Studio links (the part of an action's name before `::`),
/// each with the palette's rule for its actions. Only the person runs them. A Zed pin that
/// brings a new owner fails the registry test (`crates/studio/tests/registry.rs`) until the
/// owner has a row here. An owner that has only old names, kept for keymaps, has no row.
pub const ZED_OWNERS: &[(&str, Palette)] = &[
    ("action", Palette::Listed),
    ("agent", Palette::Listed),
    ("agents_sidebar", Palette::Listed),
    ("assistant", Palette::Listed),
    ("auto_update", Palette::Listed),
    ("buffer_search", Palette::Listed),
    ("call_hierarchy", Palette::Listed),
    ("client", Palette::Listed),
    ("collab", Palette::Listed),
    ("command_palette", Palette::Listed),
    ("context_server", Palette::Listed),
    ("debug_panel", Palette::Listed),
    ("debugger", Palette::Listed),
    ("dev", Palette::Listed),
    ("editor", Palette::Listed),
    ("feedback", Palette::Listed),
    ("file_finder", Palette::Listed),
    ("git", Palette::Listed),
    ("git_panel", Palette::Listed),
    ("go_to_line", Palette::Listed),
    ("icon_theme_selector", Palette::Listed),
    ("markdown", Palette::Listed),
    // A menu's own keys: ↑, ↓, ↵ and Esc in a list.
    ("menu", Palette::Internal),
    ("multi_workspace", Palette::Listed),
    ("notebook", Palette::Listed),
    ("outline", Palette::Listed),
    ("pane", Palette::Listed),
    ("project_panel", Palette::Listed),
    ("project_symbols", Palette::Listed),
    ("projects", Palette::Listed),
    ("remote_debug", Palette::Listed),
    ("search", Palette::Listed),
    ("settings_profile_selector", Palette::Listed),
    ("svg", Palette::Listed),
    ("task", Palette::Listed),
    ("terminal", Palette::Listed),
    ("text_finder", Palette::Listed),
    ("theme", Palette::Listed),
    ("theme_selector", Palette::Listed),
    ("toast", Palette::Listed),
    ("vim", Palette::Listed),
    ("welcome", Palette::Listed),
    // The global handlers that Zed's `editor::init` installs for Zed's own workspace:
    // `workspace::NewFile` and `workspace::NewWindow` read Zed's `AppState`, which Studio does
    // not have.
    ("workspace", Palette::Internal),
    ("zed", Palette::Internal),
    ("zed_predict_onboarding", Palette::Listed),
];

/// What a declaration beside an action names: `use crate::registry::prelude::*`.
pub(crate) mod prelude {
    pub(crate) use super::Effect::{Graph, Outside, Views, Window};
    pub(crate) use super::{AgentEffect, Purpose, agents, person};
}

/// One Studio action's entry as declared beside it, which `inventory` collects.
#[doc(hidden)]
pub struct Declared {
    name: fn() -> &'static str,
    entry: Entry,
}

impl Declared {
    pub const fn new(name: fn() -> &'static str, entry: Entry) -> Self {
        Self { name, entry }
    }
}

inventory::collect!(Declared);

/// Every Studio action's entry, by its GPUI name.
fn declared() -> &'static HashMap<&'static str, Entry> {
    static DECLARED: OnceLock<HashMap<&'static str, Entry>> = OnceLock::new();
    DECLARED.get_or_init(|| {
        let mut declared = HashMap::new();
        for item in inventory::iter::<Declared> {
            let name = (item.name)();
            let first = declared.insert(name, item.entry);
            assert!(first.is_none(), "{name} has two entries");
        }
        declared
    })
}

/// The entry of the Studio action `name`, by its GPUI name.
pub fn entry(name: &str) -> Option<&'static Entry> {
    declared().get(name)
}

/// Every Studio action's name and entry, in no order.
pub fn entries() -> impl Iterator<Item = (&'static str, &'static Entry)> {
    declared().iter().map(|(name, entry)| (*name, entry))
}

/// The row in [`ZED_OWNERS`] of an action that Zed owns.
pub fn zed_owner(name: &str) -> Option<Palette> {
    let (owner, _) = name.split_once("::")?;
    ZED_OWNERS
        .iter()
        .find(|(zed, _)| *zed == owner)
        .map(|(_, palette)| *palette)
}

/// Whether the palette lists the action `name` where it is available: its entry's rule, else
/// its owner's. An action with neither is not listed, since nothing decided that it is.
pub fn palette(name: &str) -> Palette {
    entry(name)
        .map(Entry::palette)
        .or_else(|| zed_owner(name))
        .unwrap_or(Palette::Internal)
}

/// Each GPUI action's schema function and doc comment by name, its old names too, read from
/// the actions GPUI collects at build time. No `App` is needed, so a process that never starts
/// Studio (the `omnigraph-studio` client) describes the registry as the running app does.
fn gpui_actions() -> &'static HashMap<&'static str, GpuiAction> {
    static ACTIONS: OnceLock<HashMap<&'static str, GpuiAction>> = OnceLock::new();
    ACTIONS.get_or_init(|| {
        let mut actions = HashMap::new();
        for data in gpui::generate_list_of_all_registered_actions() {
            let action = GpuiAction {
                schema: data.json_schema,
                documentation: data.documentation,
            };
            for alias in data.deprecated_aliases {
                actions.insert(*alias, action);
            }
            actions.insert(data.name, action);
        }
        actions
    })
}

#[derive(Clone, Copy)]
struct GpuiAction {
    schema: fn(&mut schemars::SchemaGenerator) -> Option<schemars::Schema>,
    documentation: Option<&'static str>,
}

/// The arguments of the action `name` as a JSON Schema that holds its own definitions, or none
/// when no action has the name. It is GPUI's schema for the action with every object closed
/// (`additionalProperties: false`), and `{}` for an action without arguments.
///
/// The registry closes the objects, not serde. An action's fields decode tolerantly, because
/// saved tabs decode through action types and keep keys of their own beside the action's (a
/// Cards tab's `format`). So GPUI's schema leaves its objects open. A caller that checks
/// arguments against this schema refuses a field the action would ignore.
pub fn args(name: &str) -> Option<serde_json::Value> {
    let action = gpui_actions().get(name)?;
    let mut generator = schemars::SchemaGenerator::default();
    let Some(schema) = (action.schema)(&mut generator) else {
        return Some(serde_json::json!({}));
    };
    let mut schema = schema.to_value();
    let definitions = generator.take_definitions(true);
    if !definitions.is_empty()
        && let Some(object) = schema.as_object_mut()
    {
        object.insert("$defs".into(), definitions.into());
    }
    close(&mut schema);
    Some(schema)
}

/// What the registry says of one action: its self-description (spec 055), which the control
/// socket's client prints (`actions --json`, `describe`), parses arguments by, and builds the
/// skill's list from, so none of them is written apart from the binary.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Description {
    pub name: &'static str,
    /// Its doc comment.
    pub description: &'static str,
    /// Its arguments' schema ([`args`]).
    pub args: serde_json::Value,
    /// What it changes.
    pub effect: Effect,
    /// When it can run.
    pub available: Available,
    /// Arguments that build it: each required one, with a placeholder of its type.
    pub example: serde_json::Value,
    /// What it is for, which groups it where actions are listed.
    pub purpose: Option<Purpose>,
    /// Its rank among the few an agent needs most, listed first in that order; none for the
    /// rest.
    pub common: Option<u8>,
}

impl serde::Serialize for Effect {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match self {
            Effect::Window => "window",
            Effect::Views => "views",
            Effect::Outside => "outside",
            Effect::Graph => "graph",
        })
    }
}

impl serde::Serialize for Available {
    /// `"focus"`, or `{"when": reason}`.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        match self {
            Available::Focus => serializer.serialize_str("focus"),
            Available::When(reason) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("when", reason)?;
                map.end()
            }
        }
    }
}

/// The description of the Studio action `name`, whoever may run it; none for a name that is not
/// a Studio action's.
pub fn describe(name: &str) -> Option<Description> {
    let (name, entry) = declared().get_key_value(name)?;
    let args = args(name)?;
    let description = gpui_actions()
        .get(name)
        .and_then(|action| action.documentation)
        .unwrap_or_default();
    Some(Description {
        name,
        description,
        example: example(&args, &args),
        args,
        effect: entry.effect(),
        available: entry.available(),
        purpose: entry.what_for(),
        common: entry.common_rank(),
    })
}

/// Every action offered to agents ([`Reach::Agents`]), described: the common ones first, by
/// their rank, then the rest by what they are for ([`Purpose`]), each group by name. The order
/// is the entries' own, so no list kept beside the registry can drift from it.
pub fn offered() -> Vec<Description> {
    let mut offered: Vec<Description> = entries()
        .filter(|(_, entry)| matches!(entry.reach(), Reach::Agents(_)))
        .filter_map(|(name, _)| describe(name))
        .collect();
    offered.sort_by_key(|description| {
        (
            description.common.unwrap_or(u8::MAX),
            description.purpose,
            description.name,
        )
    });
    offered
}

/// A value of `schema`'s shape: an object with each required property, a placeholder string
/// naming what it holds, the first of an enumeration, and the least of a number. `root` holds
/// the definitions a `$ref` names.
fn example(schema: &serde_json::Value, root: &serde_json::Value) -> serde_json::Value {
    use serde_json::{Value, json};
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        let found = reference
            .strip_prefix("#/$defs/")
            .and_then(|name| root.get("$defs")?.get(name));
        return found.map_or(Value::Null, |schema| example(schema, root));
    }
    if let Some(first) = schema
        .get("enum")
        .and_then(Value::as_array)
        .and_then(|values| values.first())
    {
        return first.clone();
    }
    if let Some(constant) = schema.get("const") {
        return constant.clone();
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(choices) = schema.get(key).and_then(Value::as_array) {
            let shaped = choices
                .iter()
                .find(|choice| choice.get("type") != Some(&json!("null")));
            return shaped.map_or(Value::Null, |choice| example(choice, root));
        }
    }
    let kind = match schema.get("type") {
        Some(Value::String(kind)) => kind.as_str(),
        Some(Value::Array(kinds)) => kinds
            .iter()
            .filter_map(Value::as_str)
            .find(|kind| *kind != "null")
            .unwrap_or("null"),
        _ if schema.get("properties").is_some() => "object",
        _ => return json!({}),
    };
    match kind {
        "object" => {
            let required: Vec<&str> = schema
                .get("required")
                .and_then(Value::as_array)
                .map(|names| names.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let properties = schema.get("properties").and_then(Value::as_object);
            let mut object = serde_json::Map::new();
            for name in required {
                let property = properties.and_then(|properties| properties.get(name));
                let value = match property {
                    Some(property) if property.get("type") == Some(&json!("string")) => {
                        json!(format!("<{name}>"))
                    }
                    Some(property) => example(property, root),
                    None => Value::Null,
                };
                object.insert(name.to_owned(), value);
            }
            Value::Object(object)
        }
        "array" => json!([]),
        "string" => json!("<text>"),
        "integer" | "number" => schema.get("minimum").cloned().unwrap_or(json!(0)),
        "boolean" => json!(false),
        _ => Value::Null,
    }
}

/// Closes every object schema in `schema`: a property it does not name is refused.
fn close(schema: &mut serde_json::Value) {
    match schema {
        serde_json::Value::Object(map) => {
            let object = match map.get("type") {
                Some(serde_json::Value::String(kind)) => kind == "object",
                Some(serde_json::Value::Array(kinds)) => kinds.iter().any(|kind| kind == "object"),
                _ => false,
            };
            if object && map.contains_key("properties") {
                map.entry("additionalProperties").or_insert(false.into());
            }
            map.values_mut().for_each(close);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(close),
        _ => {}
    }
}

/// The conditions that the crates handling actions gave at start, by the action's name.
#[derive(Default)]
struct Conditions(HashMap<&'static str, fn(&App) -> bool>);

impl Global for Conditions {}

/// Gives the condition of `A`, which its entry declares with [`Entry::when`]. An action whose
/// entry declares none takes none.
pub fn when<A: Action>(holds: fn(&App) -> bool, cx: &mut App) {
    let name = A::name_for_type();
    assert!(
        entry(name).is_some_and(|entry| matches!(entry.available(), Available::When(_))),
        "{name}'s entry declares no condition"
    );
    cx.default_global::<Conditions>().0.insert(name, holds);
}

/// Whether the condition of the action `name` was given ([`when`]).
pub fn has_condition(name: &str, cx: &App) -> bool {
    cx.try_global::<Conditions>()
        .is_some_and(|conditions| conditions.0.contains_key(name))
}

/// Whether `action` is available now, as its entry says: always, or while its condition holds.
/// An action whose condition was not given is not available. Whether GPUI's dispatch reaches
/// it where the person is, GPUI says (`Window::available_actions`).
pub fn is_available(action: &dyn Action, cx: &App) -> bool {
    unavailable(action, cx).is_none()
}

/// Why `action` is not available now, as its entry says, or none when it is. Whether GPUI's
/// dispatch reaches it where the person is, GPUI says.
pub fn unavailable(action: &dyn Action, cx: &App) -> Option<&'static str> {
    let name = action.name();
    let Available::When(reason) = entry(name)?.available() else {
        return None;
    };
    let holds = cx
        .try_global::<Conditions>()
        .and_then(|conditions| conditions.0.get(name))
        .is_some_and(|holds| holds(cx));
    (!holds).then_some(reason)
}

/// What an action that ran tells the one caller listening ([`listen`]) beyond what the workspace
/// snapshot describes: why it declined in its window, what it left out of what it was asked, and
/// the work it holds the answer for. The control socket runs an action for an agent and answers
/// with these (spec 055).
#[derive(Default)]
struct Told {
    listening: bool,
    reason: Option<String>,
    left_out: Vec<String>,
    pending: Vec<String>,
    holds: Vec<(std::rc::Weak<()>, String)>,
}

impl Global for Told {}

/// Says that the action running declined, with the reason it also gives the person in its
/// window (a toast, a notice). Only the first reason is kept; with no caller listening, it is
/// the person's alone.
pub fn decline(reason: impl Into<String>, cx: &mut App) {
    if !cx.has_global::<Told>() {
        return;
    }
    let told = cx.global_mut::<Told>();
    if told.listening && told.reason.is_none() {
        told.reason = Some(reason.into());
    }
}

/// Says that the action running did what it was asked without `what`, a field of what it was
/// given that the view it opened cannot show (cards show no grouping): done, and said, never
/// dropped unsaid. With no caller listening, the person sees the tab.
pub fn leave_out(what: impl Into<String>, cx: &mut App) {
    if !cx.has_global::<Told>() {
        return;
    }
    let told = cx.global_mut::<Told>();
    let what = what.into();
    if told.listening && !told.left_out.contains(&what) {
        told.left_out.push(what);
    }
}

/// Says that what the action running started may still change what `view` describes after its
/// caller is answered (the person is asked first, and may agree): the call is answered with it
/// as `pending`, never `declined`, which means nothing will change. With no caller listening,
/// it is the person's alone.
pub fn pending(why: impl Into<String>, cx: &mut App) {
    if !cx.has_global::<Told>() {
        return;
    }
    let told = cx.global_mut::<Told>();
    let why = why.into();
    if told.listening && !told.pending.contains(&why) {
        told.pending.push(why);
    }
}

/// What the action run since [`listen`] said may still land ([`pending`]), in the order it said
/// so.
pub fn take_pending(cx: &mut App) -> Vec<String> {
    if !cx.has_global::<Told>() {
        return Vec::new();
    }
    std::mem::take(&mut cx.global_mut::<Told>().pending)
}

/// The work an action holds its caller's answer for while it is out: a read whose answer decides
/// whether the action does anything (a node that may not exist). Dropping it lets the answer go.
#[must_use]
pub struct Hold {
    _held: Option<std::rc::Rc<()>>,
}

/// Holds the caller's answer for `why` until the [`Hold`] is dropped, so a decline or a change
/// that a read decides is in the answer; past the caller's time, `why` is answered as pending
/// ([`held`]). With no caller listening, it holds nothing.
pub fn hold(why: impl Into<String>, cx: &mut App) -> Hold {
    if !cx.has_global::<Told>() || !cx.global::<Told>().listening {
        return Hold { _held: None };
    }
    let held = std::rc::Rc::new(());
    let told = cx.global_mut::<Told>();
    told.holds.push((std::rc::Rc::downgrade(&held), why.into()));
    Hold { _held: Some(held) }
}

/// Why the action run since [`listen`] still holds its answer: the work out, in words, each once.
pub fn held(cx: &mut App) -> Vec<String> {
    if !cx.has_global::<Told>() {
        return Vec::new();
    }
    let told = cx.global_mut::<Told>();
    told.holds.retain(|(hold, _)| hold.strong_count() > 0);
    let mut why: Vec<String> = Vec::new();
    for (_, reason) in &told.holds {
        if !why.contains(reason) {
            why.push(reason.clone());
        }
    }
    why
}

/// The work an action held its caller's answer for ([`hold`]), as it was when asked: who answers
/// the call keeps it to know when that work lands, after the answer went as `pending`.
#[derive(Clone, Default)]
pub struct HeldWork(Vec<(std::rc::Weak<()>, String)>);

impl HeldWork {
    /// What is still out, in words, each once; empty once it has all landed.
    pub fn out(&self) -> Vec<String> {
        let mut why: Vec<String> = Vec::new();
        for (hold, reason) in &self.0 {
            if hold.strong_count() > 0 && !why.contains(reason) {
                why.push(reason.clone());
            }
        }
        why
    }
}

/// The work the action run since [`listen`] still holds, to watch after its caller is answered.
pub fn held_work(cx: &App) -> HeldWork {
    cx.try_global::<Told>()
        .map(|told| HeldWork(told.holds.clone()))
        .unwrap_or_default()
}

/// Whether a program's call is running: an action now runs for the caller listening, not for the
/// person. What the person does alone is never undone by it: a tab the call did not name is not
/// replaced (`studio_workspace`'s preview).
pub fn runs_for_a_program(cx: &App) -> bool {
    cx.try_global::<Told>().is_some_and(|told| told.listening)
}

/// Listens for an action to decline ([`decline`]), leave out ([`leave_out`]) or hold ([`hold`])
/// until [`declined`] is asked.
pub fn listen(cx: &mut App) {
    cx.set_global(Told {
        listening: true,
        ..Told::default()
    });
}

/// Why the action run since [`listen`] declined, if it did; stops listening. What it left out
/// stays for [`left_out`].
pub fn declined(cx: &mut App) -> Option<String> {
    if !cx.has_global::<Told>() {
        return None;
    }
    let told = cx.global_mut::<Told>();
    told.listening = false;
    told.holds.clear();
    told.reason.take()
}

/// What the action run since [`listen`] left out of what it was asked ([`leave_out`]), in the
/// order it said so.
pub fn left_out(cx: &mut App) -> Vec<String> {
    if !cx.has_global::<Told>() {
        return Vec::new();
    }
    std::mem::take(&mut cx.global_mut::<Told>().left_out)
}

/// Why [`dispatch`] ran nothing.
#[derive(Debug)]
pub enum Refused {
    /// No action has this name.
    Unknown(String),
    /// The arguments do not build the action.
    Arguments(String),
    /// The action is not available now; the entry's reason.
    Unavailable(&'static str),
}

/// Runs the action `name` with `args` in `window`, as the palette runs one: built by GPUI from
/// its name and JSON arguments, and only while it is available. GPUI's dispatch is deferred and
/// reaches the window's focused element, so its effects land when the app's effects flush.
pub fn dispatch(
    name: &str,
    args: Option<serde_json::Value>,
    window: &mut Window,
    cx: &mut App,
) -> Result<(), Refused> {
    let action = cx.build_action(name, args).map_err(|error| match error {
        gpui::ActionBuildError::NotFound { name } => Refused::Unknown(name.into()),
        error => Refused::Arguments(error.to_string()),
    })?;
    if let Some(reason) = unavailable(action.as_ref(), cx) {
        return Err(Refused::Unavailable(reason));
    }
    window.dispatch_action(action, cx);
    Ok(())
}

/// Runs the action `name` with `args` as [`dispatch`] does, from the element `focus` tracks
/// rather than from the window's keyboard: what the keyboard there would reach, without moving
/// it. That element must have been drawn in the window's last frame; one not drawn (a tab behind
/// another in its pane) reaches nothing.
pub fn dispatch_from(
    name: &str,
    args: Option<serde_json::Value>,
    focus: &gpui::FocusHandle,
    window: &mut Window,
    cx: &mut App,
) -> Result<(), Refused> {
    let action = cx.build_action(name, args).map_err(|error| match error {
        gpui::ActionBuildError::NotFound { name } => Refused::Unknown(name.into()),
        error => Refused::Arguments(error.to_string()),
    })?;
    if let Some(reason) = unavailable(action.as_ref(), cx) {
        return Err(Refused::Unavailable(reason));
    }
    focus.dispatch_action(action.as_ref(), window, cx);
    Ok(())
}

/// An action's title, made from its name: what the palette lists it as and the control
/// socket's status item names it by (spec 055), so no list of labels is kept beside the
/// registry. `studio_graph::OpenType` → `Graph: open type`; `studio::ToggleSidebar` → `Studio: toggle
/// sidebar`; `editor::SelectAll` → `Editor: select all`. Acronyms stay one word
/// (`editor::OpenURL` → `Editor: open url`).
pub fn title(name: &str) -> String {
    let (namespace, action) = match name.rsplit_once("::") {
        Some((namespace, action)) => (namespace, action),
        None => ("", name),
    };
    let namespace = namespace.replace("::", " ");
    let namespace = namespace
        .strip_prefix("studio_")
        .unwrap_or(&namespace)
        .replace('_', " ");
    let words = split_words(action).join(" ");
    if namespace.is_empty() {
        capitalize(&words)
    } else {
        format!("{}: {words}", capitalize(&namespace))
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Splits `CamelCase`, `snake_case` and `ACRONYMWords` into lowercase words.
fn split_words(action: &str) -> Vec<String> {
    let chars: Vec<char> = action.chars().collect();
    let mut words = Vec::new();
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c == '_' || c == ' ' {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        if c.is_uppercase() && !current.is_empty() {
            let previous = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if previous.is_lowercase()
                || previous.is_ascii_digit()
                || (previous.is_uppercase() && next_lower)
            {
                words.push(std::mem::take(&mut current));
            }
        }
        current.extend(c.to_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every action offered to agents says what it is for, the common ones have one rank each,
    /// and the list of them is in the order those columns give: the common ones by rank, then
    /// the rest by purpose and name. No list kept beside the registry orders them.
    #[test]
    fn every_action_offered_to_agents_says_what_it_is_for_and_lists_by_it() {
        let offered = offered();
        assert!(!offered.is_empty());
        for description in &offered {
            assert!(
                description.purpose.is_some(),
                "{} says not what it is for (Entry::purpose)",
                description.name
            );
        }
        let ranks: Vec<u8> = offered.iter().filter_map(|d| d.common).collect();
        let mut unique = ranks.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), ranks.len(), "two common actions share a rank");
        assert_eq!(ranks, unique, "the common ones come first, by rank");
        let rest: Vec<_> = offered
            .iter()
            .skip(ranks.len())
            .map(|d| (d.purpose, d.name))
            .collect();
        let mut ordered = rest.clone();
        ordered.sort();
        assert_eq!(rest, ordered, "then by purpose and name");
        assert_eq!(offered[0].name, "studio_graph::OpenType");
    }
    use crate::graph::{OpenAsCards, OpenSavedView};
    use crate::update::{CheckForUpdates, RestartToUpdate, ViewReleaseNotes};
    use crate::workspace::ToggleCommandPalette;

    /// An entry says who may run its action and what it changes, and the palette's, the key's
    /// and availability's usual values unless it says otherwise.
    #[test]
    fn an_entry_is_read_by_its_gpui_name() {
        use gpui::Action as _;
        let open = entry(OpenSavedView::name_for_type()).unwrap();
        assert_eq!(open.reach(), Reach::Agents(AgentEffect::Window));
        assert_eq!(open.effect(), Effect::Window);
        assert_eq!(open.key(), Key::Unbound);
        assert_eq!(open.palette(), Palette::Listed);
        assert_eq!(open.available(), Available::Focus);
        assert_eq!(
            entry("studio::ToggleCommandPalette").map(Entry::palette),
            Some(Palette::Internal)
        );
        assert_eq!(
            entry(OpenAsCards::name_for_type()).map(Entry::reach),
            Some(Reach::Agents(AgentEffect::Window))
        );
        assert!(entry("studio::NoSuchAction").is_none());
    }

    /// Step 4 (spec 055, Tab state): agents reach a tab's view, a tab by its id and the canvas,
    /// each changing only what the window shows; the canvas's person-only actions stay so.
    #[test]
    fn agents_reach_a_tabs_view_a_tab_and_the_canvas() {
        for name in [
            "studio_graph::OpenView",
            "studio_graph::ShowView",
            "studio::ActivateTab",
            "studio_canvas::SelectNode",
            "studio_canvas::ExpandNeighbourhood",
            "studio_canvas::CollapseNodes",
            "studio_canvas::ShowMore",
            "studio_canvas::HideNodes",
            "studio_canvas::ShowHidden",
            "studio_canvas::PinNodes",
            "studio_canvas::UnpinNodes",
            "studio_canvas::FocusNode",
            "studio_canvas::FollowFrom",
            "studio_canvas::ZoomTo",
            "studio_canvas::ZoomIn",
            "studio_canvas::ZoomOut",
            "studio_canvas::FitToWindow",
            "studio_canvas::ResetLayout",
        ] {
            assert_eq!(
                entry(name).map(Entry::reach),
                Some(Reach::Agents(AgentEffect::Window)),
                "{name}"
            );
        }
        for name in [
            "studio_canvas::ExpandNode",
            "studio_canvas::FocusSelected",
            "studio_canvas::FollowRelationship",
            "studio_canvas::RerootHere",
            "studio_table::AddFilter",
            "studio_table::ClearFilters",
        ] {
            assert!(
                matches!(entry(name).map(Entry::reach), Some(Reach::Person(_))),
                "{name}: the person's key, whose addressed form agents run"
            );
        }
        // The addressed forms need their target, so the palette lists the keys' forms alone.
        for name in [
            "studio_canvas::FocusNode",
            "studio_canvas::FollowFrom",
            "studio_canvas::ZoomTo",
            "studio_graph::ShowView",
            "studio_graph::OpenView",
            "studio::ActivateTab",
        ] {
            let required = args(name).unwrap()["required"].clone();
            assert!(
                required.as_array().is_some_and(|fields| !fields.is_empty()),
                "{name}: {required}"
            );
        }
    }

    /// No entry that agents reach writes a graph, or reaches outside the window but to saved
    /// views. The types already rule it out; this reads it back from every entry.
    #[test]
    fn no_entry_that_agents_reach_writes_a_graph() {
        let mut agents = 0;
        for (name, entry) in entries() {
            if let Reach::Agents(_) = entry.reach() {
                agents += 1;
                assert!(
                    matches!(entry.effect(), Effect::Window | Effect::Views),
                    "{name}"
                );
            }
        }
        assert!(agents > 0);
    }

    /// The palette lists an action by its entry, else its Zed owner's row, and leaves out one
    /// with neither.
    #[test]
    fn the_palette_reads_the_entry_then_the_owner() {
        use gpui::Action as _;
        assert_eq!(
            palette(ToggleCommandPalette::name_for_type()),
            Palette::Internal
        );
        assert_eq!(palette(OpenSavedView::name_for_type()), Palette::Listed);
        assert_eq!(palette("editor::Copy"), Palette::Listed);
        assert_eq!(palette("menu::Confirm"), Palette::Internal);
        assert_eq!(palette("workspace::NewFile"), Palette::Internal);
        assert_eq!(palette("zed::Quit"), Palette::Internal);
        assert_eq!(palette("nobody::Something"), Palette::Internal);
    }

    /// An action that declares a condition is available only while it holds, and not before
    /// it is given; one that declares none is always available.
    #[gpui::test]
    fn an_action_with_a_condition_is_available_while_it_holds(cx: &mut gpui::TestAppContext) {
        #[derive(Default)]
        struct Ready(bool);
        impl Global for Ready {}
        cx.update(|cx| {
            assert!(!is_available(&RestartToUpdate, cx), "no condition given");
            assert!(!has_condition("studio_update::RestartToUpdate", cx));
            when::<RestartToUpdate>(|cx| cx.try_global::<Ready>().is_some_and(|r| r.0), cx);
            assert!(has_condition("studio_update::RestartToUpdate", cx));
            assert!(!is_available(&RestartToUpdate, cx));
            cx.set_global(Ready(true));
            assert!(is_available(&RestartToUpdate, cx));
            assert!(
                !is_available(&CheckForUpdates, cx),
                "another action's condition is its own"
            );
            assert!(is_available(&ViewReleaseNotes, cx), "it declares none");
        });
    }

    /// Only an entry that declares a condition takes one.
    #[gpui::test]
    #[should_panic(expected = "declares no condition")]
    fn a_condition_needs_its_entry_to_declare_one(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| when::<ViewReleaseNotes>(|_| true, cx));
    }

    /// The arguments' schema closes every object, its definitions' too, and is `{}` for an
    /// action without arguments.
    #[test]
    fn the_arguments_schema_is_closed() {
        let open = args("studio_graph::OpenSavedView").unwrap();
        assert_eq!(open["additionalProperties"], false);
        assert_eq!(open["required"], serde_json::json!(["id"]));
        let hide = args("studio_canvas::HideNodes").unwrap();
        assert_eq!(hide["additionalProperties"], false);
        assert_eq!(hide["$defs"]["NodeId"]["additionalProperties"], false);
        assert_eq!(args("studio::GoBack").unwrap(), serde_json::json!({}));
        assert!(args("studio::NoSuchAction").is_none());
    }

    /// The registry describes the actions offered to agents without an `App`, each with its doc
    /// comment, closed schema, effect, availability and arguments that build it.
    #[gpui::test]
    fn the_registry_describes_what_it_offers(cx: &mut gpui::TestAppContext) {
        let offered = offered();
        let mut names: Vec<_> = offered.iter().map(|d| d.name).collect();
        names.sort();
        assert!(
            names.windows(2).all(|pair| pair[0] < pair[1]),
            "each action once"
        );
        let close = offered
            .iter()
            .find(|description| description.name == "studio::CloseTab")
            .expect("CloseTab is offered");
        assert!(close.description.starts_with("Close one tab by its id"));
        assert_eq!(close.effect, Effect::Window);
        assert_eq!(close.available, Available::Focus);
        assert_eq!(close.example, serde_json::json!({"tab": "<tab>"}));
        let json = serde_json::to_value(close).unwrap();
        assert_eq!(json["effect"], "window");
        assert_eq!(json["available"], "focus");
        assert!(
            offered
                .iter()
                .all(|d| matches!(d.effect, Effect::Window | Effect::Views))
        );
        assert!(
            offered.iter().all(|d| d.name != "studio::Quit"),
            "the person's alone"
        );
        assert_eq!(
            describe("studio::Quit").map(|d| d.effect),
            Some(Effect::Outside)
        );
        assert!(
            describe("editor::Copy").is_none(),
            "Zed's actions have no entry"
        );
        cx.update(|cx| {
            for description in &offered {
                assert!(
                    cx.build_action(description.name, Some(description.example.clone()))
                        .is_ok(),
                    "{}'s example builds it: {}",
                    description.name,
                    description.example
                );
            }
        });
    }

    /// The one way to run an action by name builds it from JSON and runs it only while it is
    /// available.
    #[gpui::test]
    fn dispatch_builds_by_name_and_refuses_what_is_unavailable(cx: &mut gpui::TestAppContext) {
        let window = cx.add_empty_window();
        window.update(|window, cx| {
            assert!(matches!(
                dispatch("studio::NoSuchAction", None, window, cx),
                Err(Refused::Unknown(_))
            ));
            assert!(matches!(
                dispatch("studio_graph::OpenSavedView", None, window, cx),
                Err(Refused::Arguments(_))
            ));
            assert!(matches!(
                dispatch("studio_update::RestartToUpdate", None, window, cx),
                Err(Refused::Unavailable("No update is ready to install."))
            ));
            assert!(dispatch("studio::GoBack", None, window, cx).is_ok());
        });
    }
}
