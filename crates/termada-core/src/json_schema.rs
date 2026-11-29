//! The part of JSON Schema a worker's result is checked against: `type`,
//! `properties`, `required`, `additionalProperties`, `items`, `enum` and
//! `const`. Other keywords are not checked.

use serde_json::Value;

/// What in `value` breaks `schema`, one line each, by JSON path; empty
/// when it matches.
pub fn problems(schema: &Value, value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    check(schema, value, "$", &mut out);
    out
}

fn check(schema: &Value, value: &Value, at: &str, out: &mut Vec<String>) {
    let Some(schema) = schema.as_object() else {
        return;
    };
    if let Some(wanted) = schema.get("type") {
        let types: Vec<&str> = match wanted {
            Value::String(t) => vec![t.as_str()],
            Value::Array(ts) => ts.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !types.is_empty() && !types.iter().any(|t| is(value, t)) {
            out.push(format!(
                "{at} is {}, not {}",
                kind(value),
                types.join(" or ")
            ));
            return;
        }
    }
    if let Some(Value::Array(allowed)) = schema.get("enum")
        && !allowed.contains(value)
    {
        out.push(format!(
            "{at} is not one of {}",
            Value::Array(allowed.clone())
        ));
    }
    if let Some(wanted) = schema.get("const")
        && wanted != value
    {
        out.push(format!("{at} is not {wanted}"));
    }
    if let Value::Object(fields) = value {
        let properties = schema.get("properties").and_then(Value::as_object);
        for name in schema
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !fields.contains_key(name) {
                out.push(format!("{at} has no {name}"));
            }
        }
        for (name, field) in fields {
            let path = format!("{at}.{name}");
            match properties.and_then(|p| p.get(name)) {
                Some(inner) => check(inner, field, &path, out),
                None => match schema.get("additionalProperties") {
                    Some(Value::Bool(false)) => out.push(format!("{path} is not allowed")),
                    Some(inner @ Value::Object(_)) => check(inner, field, &path, out),
                    _ => {}
                },
            }
        }
    }
    if let (Value::Array(items), Some(inner)) = (value, schema.get("items")) {
        for (i, item) in items.iter().enumerate() {
            check(inner, item, &format!("{at}[{i}]"), out);
        }
    }
}

fn is(value: &Value, wanted: &str) -> bool {
    match wanted {
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "number" => value.is_number(),
        other => kind(value) == other,
    }
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
