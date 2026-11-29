//! `api schema --markdown`: every method and its parameters as a Markdown
//! page, built from the same JSON Schema as `api schema --json`, so the
//! guide's API page is printed rather than written.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::Value;

/// The page for `schema`, the document `crate::schema::document` builds.
pub(super) fn markdown(schema: &Value) -> String {
    let request = &schema["schemas"]["request"];
    let defs = &request["$defs"];
    let mut areas: BTreeMap<&str, Vec<(&str, &Value)>> = BTreeMap::new();
    for variant in request["oneOf"].as_array().into_iter().flatten() {
        let Some(method) = variant["properties"]["method"]["const"].as_str() else {
            continue;
        };
        let params = resolve(defs, &variant["properties"]["params"]);
        let area = method.split('.').next().unwrap_or(method);
        areas.entry(area).or_default().push((method, params));
    }
    let mut out = String::new();
    let _ = write!(
        out,
        "# API methods\n\n\
         Printed by `termada api schema --markdown` for protocol {}; do not edit by hand.\n\n\
         Discover and invoke methods directly from the CLI:\n\
         - `termada api list [PREFIX] [--json]` lists available methods.\n\
         - `termada api describe METHOD [--json]` prints one method's parameter schema.\n\
         - `termada api call METHOD [PARAMS_JSON|-]` (or `termada api METHOD '{{...}}'`) calls a method.\n\
         - `termada api schema --json` prints the full JSON Schema (requests, replies, and events).\n\n\
         You can also send one JSON line directly on the socket in `TERMADA_API_SOCKET`:\n\
         `{{\"id\": \"1\", \"method\": \"pane.list\", \"params\": {{}}}}`.\n\
         The answer is one line with the same `id` and a `result` or an `error`.\n",
        schema["protocol"]
    );
    for (area, methods) in &areas {
        let _ = write!(out, "\n## {area}\n");
        for (method, params) in methods {
            let _ = write!(out, "\n### `{method}`\n\n");
            if let Some(about) = params["description"].as_str() {
                let _ = writeln!(out, "{}\n", about.replace('\n', " "));
            }
            out.push_str(&parameters(defs, params));
        }
    }
    out
}

/// The parameters of `params` as a list, required ones first.
pub(super) fn parameters(defs: &Value, params: &Value) -> String {
    let Some(fields) = params["properties"].as_object().filter(|f| !f.is_empty()) else {
        return "No parameters.\n".to_owned();
    };
    let required: Vec<&str> = params["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut names: Vec<&String> = fields.keys().collect();
    names.sort_by_key(|n| !required.contains(&n.as_str()));
    let mut out = String::new();
    for name in names {
        let field = &fields[name];
        let need = if required.contains(&name.as_str()) {
            "required"
        } else {
            "optional"
        };
        let _ = write!(out, "- `{name}` ({}, {need})", kind(defs, field));
        if let Some(about) = field["description"].as_str() {
            let _ = write!(out, ": {}", about.replace('\n', " "));
        }
        out.push('\n');
    }
    out
}

/// The definition `value` refers to, or `value` itself.
pub(super) fn resolve<'v>(defs: &'v Value, value: &'v Value) -> &'v Value {
    value["$ref"]
        .as_str()
        .and_then(|r| r.strip_prefix("#/$defs/"))
        .map_or(value, |name| &defs[name])
}

/// A field's type in a few words: `string`, `integer or null`, a list's
/// items, a choice of constant values, or the name of the type it refers
/// to.
fn kind(defs: &Value, field: &Value) -> String {
    if let Some(name) = field["$ref"]
        .as_str()
        .and_then(|r| r.strip_prefix("#/$defs/"))
    {
        let def = &defs[name];
        let values = constants(def);
        return if values.is_empty() {
            name.to_owned()
        } else {
            values.join(" | ")
        };
    }
    if let Some(choices) = field["anyOf"].as_array().or(field["oneOf"].as_array()) {
        let parts: Vec<String> = choices.iter().map(|c| kind(defs, c)).collect();
        return parts.join(" or ");
    }
    let values = constants(field);
    if !values.is_empty() {
        return values.join(" | ");
    }
    match &field["type"] {
        Value::String(t) if t == "array" => format!("list of {}", kind(defs, &field["items"])),
        Value::String(t) => t.clone(),
        Value::Array(types) => types
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" or "),
        _ => "value".to_owned(),
    }
}

/// The constant values a type allows, quoted, when it is a choice of them.
fn constants(def: &Value) -> Vec<String> {
    let listed = def["enum"].as_array().cloned().unwrap_or_else(|| {
        def["oneOf"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.get("const").cloned())
            .collect()
    });
    listed
        .iter()
        .filter_map(Value::as_str)
        .map(|v| format!("`{v}`"))
        .collect()
}
