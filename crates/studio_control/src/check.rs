//! Arguments checked against an action's schema (spec 055, A call, step 3), as the registry
//! gives it (`registry::args`): every object closed, its definitions under `$defs`. It reads
//! the part of JSON Schema that `schemars` writes for Rust types (`type`, `properties`,
//! `required`, `additionalProperties`, `items`, `$ref`, `anyOf`, `oneOf`, `allOf`, `enum`,
//! `const`, `minimum`, `maximum`, `minLength`, `maxLength`, `minItems`, `maxItems`), and names
//! the first argument that does not fit.

use serde_json::Value;

/// Where arguments do not fit their schema, and how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mismatch {
    /// The argument, as `view.filters[0].op`; empty for the arguments as a whole.
    pub field: String,
    pub message: String,
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.field.is_empty() {
            write!(f, "{}", self.message)
        } else {
            write!(f, "`{}` {}", self.field, self.message)
        }
    }
}

/// Whether `value` fits `schema`; the first argument that does not, when it does not.
pub fn check(value: &Value, schema: &Value) -> Result<(), Mismatch> {
    at(value, schema, schema, "")
}

fn fail(path: &str, message: impl Into<String>) -> Result<(), Mismatch> {
    Err(Mismatch {
        field: path.to_owned(),
        message: message.into(),
    })
}

fn joined(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

fn at(value: &Value, schema: &Value, root: &Value, path: &str) -> Result<(), Mismatch> {
    let Some(schema) = schema.as_object() else {
        // `true`, or a schema with nothing to say.
        return match schema {
            Value::Bool(false) => fail(path, "is not taken"),
            _ => Ok(()),
        };
    };
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        let defined = reference
            .strip_prefix("#/$defs/")
            .or_else(|| reference.strip_prefix("#/definitions/"))
            .and_then(|name| {
                root.get("$defs")
                    .or_else(|| root.get("definitions"))?
                    .get(name)
            });
        match defined {
            Some(defined) => at(value, defined, root, path)?,
            None => return fail(path, format!("names {reference}, which the schema lacks")),
        }
    }
    if let Some(all) = schema.get("allOf").and_then(Value::as_array) {
        for part in all {
            at(value, part, root, path)?;
        }
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(choices) = schema.get(key).and_then(Value::as_array) {
            let mut nearest = None;
            for choice in choices {
                match at(value, choice, root, path) {
                    Ok(()) => {
                        nearest = None;
                        break;
                    }
                    // The mismatch deepest in the value says most about what was meant.
                    Err(mismatch) => {
                        let deeper = nearest
                            .as_ref()
                            .is_none_or(|n: &Mismatch| mismatch.field.len() > n.field.len());
                        if deeper {
                            nearest = Some(mismatch);
                        }
                    }
                }
            }
            if let Some(mismatch) = nearest {
                return Err(mismatch);
            }
        }
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.contains(value)
    {
        let listed: Vec<String> = allowed.iter().map(Value::to_string).collect();
        return fail(path, format!("is one of {}", listed.join(", ")));
    }
    if let Some(constant) = schema.get("const")
        && constant != value
    {
        return fail(path, format!("is {constant}"));
    }
    if let Some(kind) = schema.get("type") {
        let kinds: Vec<&str> = match kind {
            Value::String(kind) => vec![kind.as_str()],
            Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !kinds.is_empty() && !kinds.iter().any(|kind| is_kind(value, kind)) {
            return fail(
                path,
                format!("is {}, not {}", kinds.join(" or "), kind_of(value)),
            );
        }
    }
    match value {
        Value::Object(object) => {
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                for name in required.iter().filter_map(Value::as_str) {
                    if !object.contains_key(name) {
                        return fail(&joined(path, name), "is required");
                    }
                }
            }
            let properties = schema.get("properties").and_then(Value::as_object);
            for (key, item) in object {
                let field = joined(path, key);
                match properties.and_then(|properties| properties.get(key)) {
                    Some(property) => at(item, property, root, &field)?,
                    None => match schema.get("additionalProperties") {
                        Some(Value::Bool(false)) => {
                            let mut names: Vec<&str> = properties
                                .map(|properties| properties.keys().map(String::as_str).collect())
                                .unwrap_or_default();
                            names.sort_unstable();
                            let taken = if names.is_empty() {
                                "it takes none".to_owned()
                            } else {
                                format!("it takes {}", names.join(", "))
                            };
                            return fail(&field, format!("is not an argument here: {taken}"));
                        }
                        Some(additional @ Value::Object(_)) => at(item, additional, root, &field)?,
                        _ => {}
                    },
                }
            }
        }
        Value::Array(items) => {
            let count = items.len() as u64;
            if let Some(least) = schema.get("minItems").and_then(Value::as_u64)
                && count < least
            {
                return fail(path, format!("holds at least {least} items"));
            }
            if let Some(most) = schema.get("maxItems").and_then(Value::as_u64)
                && count > most
            {
                return fail(path, format!("holds at most {most} items"));
            }
            if let Some(item_schema) = schema.get("items") {
                for (index, item) in items.iter().enumerate() {
                    at(item, item_schema, root, &format!("{path}[{index}]"))?;
                }
            }
        }
        Value::String(text) => {
            let length = text.chars().count() as u64;
            if let Some(least) = schema.get("minLength").and_then(Value::as_u64)
                && length < least
            {
                return fail(path, format!("is at least {least} characters"));
            }
            if let Some(most) = schema.get("maxLength").and_then(Value::as_u64)
                && length > most
            {
                return fail(path, format!("is at most {most} characters"));
            }
        }
        Value::Number(number) => {
            let number = number.as_f64().unwrap_or_default();
            if let Some(least) = schema.get("minimum").and_then(Value::as_f64)
                && number < least
            {
                return fail(path, format!("is at least {least}"));
            }
            if let Some(most) = schema.get("maximum").and_then(Value::as_f64)
                && number > most
            {
                return fail(path, format!("is at most {most}"));
            }
        }
        Value::Bool(_) | Value::Null => {}
    }
    Ok(())
}

fn is_kind(value: &Value, kind: &str) -> bool {
    match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "number" => value.is_number(),
        "integer" => value.is_i64() || value.is_u64(),
        _ => true,
    }
}

fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Object(_) => "an object",
        Value::Array(_) => "a list",
        Value::String(_) => "text",
        Value::Bool(_) => "true or false",
        Value::Null => "null",
        Value::Number(number) if number.is_f64() => "a number with a fraction",
        Value::Number(_) => "a number",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use studio_actions::registry;

    use super::*;

    fn mismatch(value: Value, name: &str) -> Mismatch {
        let schema = registry::args(name).unwrap();
        check(&value, &schema).expect_err("does not fit")
    }

    /// A filter missing a field is refused by the action's schema, at that field, before
    /// anything runs: never taken as a filter with nothing in it, nor dropped with the others.
    #[test]
    fn a_filter_missing_a_field_is_refused_by_the_schema() {
        for (filter, field) in [
            (
                json!({"property": "status", "op": "eq"}),
                "filters[0].value",
            ),
            (
                json!({"property": "status", "value": "active"}),
                "filters[0].op",
            ),
            (
                json!({"op": "eq", "value": "active"}),
                "filters[0].property",
            ),
        ] {
            let args = json!({"title": "Projects", "type_name": "Project", "filters": [filter]});
            for name in ["studio_graph::ShowSetInCards", "studio_graph::OpenType"] {
                let args = if name == "studio_graph::OpenType" {
                    json!({"type_name": "Project", "filters": args["filters"]})
                } else {
                    args.clone()
                };
                let refused = mismatch(args, name);
                assert_eq!(refused.field, field, "{name}");
                assert_eq!(refused.message, "is required");
            }
        }
    }

    /// Every action offered to agents takes its own example, and each mismatch names the
    /// argument at fault.
    #[test]
    fn arguments_are_checked_field_by_field() {
        for description in registry::offered() {
            assert_eq!(
                check(&description.example, &description.args),
                Ok(()),
                "{}",
                description.name
            );
        }
        let missing = mismatch(json!({}), "studio::CloseTab");
        assert_eq!(missing.field, "tab");
        assert_eq!(missing.message, "is required");
        let extra = mismatch(json!({"tab": "tab:1", "force": true}), "studio::CloseTab");
        assert_eq!(extra.field, "force");
        assert!(extra.message.contains("it takes tab"), "{}", extra.message);
        let kind = mismatch(json!({"tab": 1}), "studio::CloseTab");
        assert_eq!(
            (kind.field.as_str(), kind.message.as_str()),
            ("tab", "is string, not a number")
        );
        let index = mismatch(json!({"index": -1}), "studio::OpenViewAt");
        assert_eq!(index.field, "index");
        let deep = mismatch(
            json!({
                "graph": "server:http://127.0.0.1:8787/dev",
                "view": {"name": "No owner", "type": "Project", "filters": [{"property": "owner", "op": "eq", "value": "x", "colour": "red"}]}
            }),
            "studio_graph::CreateView",
        );
        assert_eq!(deep.field, "view.filters[0].colour", "{deep}");
        // The live check's agent wrote a filter as a saved view does; the cards' filters now
        // say that shape, and an operator Studio does not read is refused where it is.
        let cards = |op: &str| {
            json!({
                "title": "Active projects", "type_name": "Project",
                "filters": [{"property": "status", "op": op, "value": "active"}]
            })
        };
        let schema = registry::args("studio_graph::ShowSetInCards").unwrap();
        assert_eq!(check(&cards("eq"), &schema), Ok(()));
        let op = mismatch(cards("equals"), "studio_graph::ShowSetInCards");
        assert_eq!(op.field, "filters[0].op", "{op}");
        let not_an_object = mismatch(json!([1]), "studio::CloseTab");
        assert_eq!(not_an_object.field, "");
        assert_eq!(not_an_object.to_string(), "is object, not a list");
    }
}
