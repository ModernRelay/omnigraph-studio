//! Studio's action registry (spec 055) holds every action the app has: each of Studio's own
//! actions has an entry, and each of Zed's has its owner's row. Every condition an entry
//! declares is given at start. Each action's argument schema is complete. The palette leaves
//! out what it left out before the registry.
//!
//! `harness = false`: the macOS platform must be created on the main thread.

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use gpui::{App, HeadlessAppContext};
use serde_json::{Map, Value, json};
use studio_actions::registry::{self, Available, Palette, ZED_OWNERS};

fn main() {
    let data = std::env::temp_dir().join(format!("studio-registry-{}", std::process::id()));
    std::fs::create_dir_all(&data).unwrap();
    // This binary is the only reader of the environment while it runs.
    unsafe { std::env::set_var("OMNIGRAPH_STUDIO_DATA", &data) };
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(
        text_system,
        Arc::new(studio_theme::Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(studio::init);
    cx.update(|cx| {
        every_action_has_an_entry_or_its_owners_row(cx);
        println!("test every_action_has_an_entry_or_its_owners_row ... ok");
        every_declared_condition_is_given(cx);
        println!("test every_declared_condition_is_given ... ok");
        the_palette_leaves_out_what_it_left_out_before(cx);
        println!("test the_palette_leaves_out_what_it_left_out_before ... ok");
        every_arguments_schema_is_complete(cx);
        println!("test every_arguments_schema_is_complete ... ok");
        no_action_offered_to_agents_is_handled_app_wide(cx);
        println!("test no_action_offered_to_agents_is_handled_app_wide ... ok");
    });
    std::fs::remove_dir_all(&data).ok();
}

/// An action offered to agents is handled where a window's dispatch reaches it, never by a
/// handler the app registers for every window, which would act in whichever window it liked
/// (spec 055). With no window open, GPUI says an action is available only when the app
/// handles it; the control socket's check that an action reaches the window it names rests on this.
fn no_action_offered_to_agents_is_handled_app_wide(cx: &mut App) {
    assert!(cx.windows().is_empty(), "no window is open");
    for description in registry::offered() {
        let action = cx
            .build_action(description.name, Some(description.example.clone()))
            .unwrap_or_else(|error| panic!("{}: {error}", description.name));
        assert!(
            !cx.is_action_available(action.as_ref()),
            "{} has an app-wide handler",
            description.name
        );
    }
}

/// Every action's name, without the old names kept for people's keymaps.
fn actions(cx: &App) -> Vec<&'static str> {
    let renamed = cx.deprecated_actions_to_preferred_actions();
    cx.all_action_names()
        .iter()
        .copied()
        .filter(|name| !renamed.contains_key(name))
        .collect()
}

/// Studio's actions have entries and Zed's have their owner's row, so a new action is never
/// listed, bound or offered without a decision. An entry or a row that names no action fails
/// too.
fn every_action_has_an_entry_or_its_owners_row(cx: &App) {
    let names = actions(cx);
    let mut owners = HashSet::new();
    for name in &names {
        let entry = registry::entry(name);
        let owner = registry::zed_owner(name);
        if name.starts_with("studio") {
            assert!(entry.is_some(), "{name}, Studio's, has no entry");
        } else {
            assert!(
                owner.is_some(),
                "{name}: Zed's owner `{}` has no row in ZED_OWNERS",
                name.split("::").next().unwrap_or(name)
            );
        }
        assert!(
            entry.is_none() || owner.is_none(),
            "{name} has an entry and an owner's row"
        );
        if owner.is_some() {
            owners.insert(name.split("::").next().unwrap());
        }
    }
    for (name, _) in registry::entries() {
        assert!(names.contains(&name), "the entry {name} names no action");
    }
    for (owner, _) in ZED_OWNERS {
        assert!(owners.contains(owner), "the row {owner} names no action");
    }
}

/// An entry that declares a condition has it from the crate that handles the action, once
/// Studio starts: the three update actions, whose conditions `studio_actions::offered` held
/// before the registry.
fn every_declared_condition_is_given(cx: &App) {
    let conditional: BTreeSet<&str> = registry::entries()
        .filter(|(_, entry)| matches!(entry.available(), Available::When(_)))
        .map(|(name, _)| name)
        .collect();
    assert_eq!(
        conditional,
        BTreeSet::from([
            "studio_update::CheckForUpdates",
            "studio_update::DownloadUpdate",
            "studio_update::RestartToUpdate",
        ])
    );
    for name in conditional {
        assert!(registry::has_condition(name, cx), "{name} has no condition");
    }
}

/// The palette leaves out its own toggle, a menu's keys and Zed's `workspace::` and `zed::`
/// actions, and lists every other action where it is available: the names its `hidden`
/// matched before the registry (spec 055), now each entry's or owner's `palette`.
fn the_palette_leaves_out_what_it_left_out_before(cx: &App) {
    let before = |name: &str| {
        name == "studio::ToggleCommandPalette"
            || name.starts_with("menu::")
            || name.starts_with("workspace::")
            || name.starts_with("zed::")
    };
    for name in actions(cx) {
        assert_eq!(
            registry::palette(name) == Palette::Internal,
            before(name),
            "{name}"
        );
    }
}

/// Each of Studio's actions takes the arguments its schema says: an object with exactly its
/// required fields builds, one without any of them does not, and every object in the schema is
/// closed (`additionalProperties: false`). An action without arguments has `{}` and builds from
/// nothing.
fn every_arguments_schema_is_complete(cx: &App) {
    let mut with_arguments = 0;
    for (name, _) in registry::entries() {
        let schema = registry::args(name).unwrap_or_else(|| panic!("{name}: no schema"));
        if schema == json!({}) {
            assert!(
                cx.build_action(name, None).is_ok(),
                "{name} needs arguments"
            );
            continue;
        }
        with_arguments += 1;
        let definitions = schema.get("$defs").cloned().unwrap_or(json!({}));
        closed(name, &schema);
        assert_eq!(schema["type"], "object", "{name}");
        let required: Vec<&str> = schema
            .get("required")
            .and_then(Value::as_array)
            .map(|names| names.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let properties = schema["properties"].as_object().unwrap();
        for field in &required {
            assert!(
                properties.contains_key(*field),
                "{name}: {field} is required but not named"
            );
        }
        let least = least(&schema, &definitions);
        if let Err(error) = cx.build_action(name, Some(least.clone())) {
            panic!("{name}: its required fields alone do not build it ({least}): {error}");
        }
        for field in &required {
            let mut without = least.clone();
            without.as_object_mut().unwrap().remove(*field);
            assert!(
                cx.build_action(name, Some(without)).is_err(),
                "{name} builds without {field}, which its schema requires"
            );
        }
    }
    assert!(
        with_arguments > 40,
        "{with_arguments} actions take arguments"
    );
}

/// Every object schema in `schema` refuses a property it does not name.
fn closed(name: &str, schema: &Value) {
    match schema {
        Value::Object(map) => {
            if map.contains_key("properties") && map.get("type") == Some(&json!("object")) {
                assert_eq!(
                    map.get("additionalProperties"),
                    Some(&json!(false)),
                    "{name}: an object is open: {schema}"
                );
            }
            map.values().for_each(|value| closed(name, value));
        }
        Value::Array(items) => items.iter().for_each(|value| closed(name, value)),
        _ => {}
    }
}

/// The least value of `schema`: an object of its required fields alone, each its least value.
fn least(schema: &Value, definitions: &Value) -> Value {
    if let Some(path) = schema.get("$ref").and_then(Value::as_str) {
        let name = path.trim_start_matches("#/$defs/");
        return least(&definitions[name], definitions);
    }
    if let Some(first) = schema
        .get("anyOf")
        .or_else(|| schema.get("oneOf"))
        .and_then(Value::as_array)
        .and_then(|choices| choices.iter().find(|choice| choice["type"] != "null"))
    {
        return least(first, definitions);
    }
    let kind = match &schema["type"] {
        Value::String(kind) => kind.as_str(),
        Value::Array(kinds) => kinds
            .iter()
            .filter_map(Value::as_str)
            .find(|kind| *kind != "null")
            .unwrap_or("null"),
        _ => "any",
    };
    match kind {
        "object" => {
            let mut object = Map::new();
            for field in schema["required"].as_array().into_iter().flatten() {
                let field = field.as_str().unwrap();
                object.insert(
                    field.to_owned(),
                    least(&schema["properties"][field], definitions),
                );
            }
            Value::Object(object)
        }
        "array" => match schema.get("prefixItems").and_then(Value::as_array) {
            Some(items) => items.iter().map(|item| least(item, definitions)).collect(),
            None => json!([]),
        },
        "string" => json!("x"),
        "integer" | "number" => json!(0),
        "boolean" => json!(false),
        "null" => Value::Null,
        _ => json!({}),
    }
}
