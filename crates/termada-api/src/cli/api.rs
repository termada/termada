//! `api` commands. Adapted from Herdr (Copyright Herdr contributors,
//! Apache-2.0; see NOTICE); changed to build the schema from the types,
//! to print it as Markdown, to list and describe methods at runtime, and to
//! send any method with its parameters as JSON.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;

use serde_json::{Map, Value};

use crate::schema::{EmptyParams, Method, Request};

pub(super) fn run_api_command(args: &[String]) -> std::io::Result<i32> {
    let Some(subcommand) = args.first().map(String::as_str) else {
        print_api_help();
        return Ok(2);
    };

    match subcommand {
        "schema" => api_schema(&args[1..]),
        "snapshot" => api_snapshot(&args[1..]),
        "list" => api_list(&args[1..]),
        "describe" => api_describe(&args[1..]),
        "call" => api_call_subcommand(&args[1..]),
        "help" | "--help" | "-h" => {
            print_api_help();
            Ok(0)
        }
        method if Method::NAMES.contains(&method) => api_call(method, &args[1..]),
        other => {
            print_unknown_method(other);
            Ok(2)
        }
    }
}

fn api_list(args: &[String]) -> std::io::Result<i32> {
    let mut json = false;
    let mut prefix: Option<&str> = None;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "help" | "--help" | "-h" => {
                print_api_list_help();
                return Ok(0);
            }
            flag if flag.starts_with('-') => {
                eprintln!("unknown option: {flag}");
                return Ok(2);
            }
            value if prefix.is_none() => prefix = Some(value),
            _ => {
                print_api_list_help();
                return Ok(2);
            }
        }
    }

    let schema = crate::schema::document();
    let entries = collect_methods(&schema, prefix);
    if json {
        let out = serde_json::to_string_pretty(&entries).map_err(std::io::Error::other)?;
        println!("{out}");
    } else {
        print!("{}", format_method_list(&entries));
    }
    Ok(0)
}

fn api_describe(args: &[String]) -> std::io::Result<i32> {
    let mut json = false;
    let mut method: Option<&str> = None;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "help" | "--help" | "-h" => {
                print_api_describe_help();
                return Ok(0);
            }
            flag if flag.starts_with('-') => {
                eprintln!("unknown option: {flag}");
                return Ok(2);
            }
            value if method.is_none() => method = Some(value),
            _ => {
                print_api_describe_help();
                return Ok(2);
            }
        }
    }

    let Some(method) = method else {
        print_api_describe_help();
        return Ok(2);
    };

    let schema = crate::schema::document();
    let Some((params, defs)) = find_method_schema(&schema, method) else {
        print_unknown_method(method);
        return Ok(2);
    };

    if json {
        let doc = describe_json(method, params, defs);
        let text = serde_json::to_string_pretty(&doc).map_err(std::io::Error::other)?;
        println!("{text}");
    } else {
        print!("{}", format_method_description(method, params, defs));
    }
    Ok(0)
}

fn api_call_subcommand(args: &[String]) -> std::io::Result<i32> {
    let Some(method) = args.first().map(String::as_str) else {
        print_api_call_help();
        return Ok(2);
    };
    if matches!(method, "help" | "--help" | "-h") {
        print_api_call_help();
        return Ok(0);
    }
    if !Method::NAMES.contains(&method) {
        print_unknown_method(method);
        return Ok(2);
    }
    api_call(method, &args[1..])
}

fn api_schema(args: &[String]) -> std::io::Result<i32> {
    let schema = crate::schema::document();
    let text = serde_json::to_string_pretty(&schema).map_err(std::io::Error::other)?;
    match args {
        [] => print!("{}", schema_summary_text(&schema)),
        [flag] if flag == "--json" => println!("{text}"),
        [flag] if flag == "--markdown" => print!("{}", super::api_doc::markdown(&schema)),
        [flag, path] if flag == "--output" => {
            std::fs::write(path, format!("{text}\n"))?;
            println!("wrote API schema to {path}");
        }
        [flag] if flag == "--output" => {
            eprintln!("missing value for --output");
            return Ok(2);
        }
        [flag] if matches!(flag.as_str(), "help" | "--help" | "-h") => {
            print_api_schema_help();
        }
        [other] if other.starts_with('-') => {
            eprintln!("unknown option: {other}");
            return Ok(2);
        }
        _ => {
            print_api_schema_help();
            return Ok(2);
        }
    }
    Ok(0)
}

fn api_snapshot(args: &[String]) -> std::io::Result<i32> {
    if !args.is_empty() {
        eprintln!("usage: {} api snapshot", super::program());
        return Ok(2);
    }

    super::print_response(&super::send_request(&Request {
        id: "cli:api:snapshot".into(),
        method: Method::SessionSnapshot(EmptyParams::default()),
    })?)
}

fn schema_summary_text(schema: &Value) -> String {
    let program = super::program();
    let schemas = schema["schemas"]
        .as_object()
        .map(|schemas| schemas.keys().cloned().collect::<Vec<_>>().join(", "))
        .unwrap_or_default();
    format!(
        "API schema\nprotocol: {}\nschema_version: {}\nschemas: {schemas}\n\nUse `{program} api list` to browse methods, `{program} api describe METHOD` for parameters, or `{program} api schema --json` for the full schema.\n",
        schema["protocol"], schema["schema_version"],
    )
}

/// Sends `method` with its parameters given as one JSON object, `-` to read
/// JSON from stdin, or `{}` when none are given, and prints the reply.
fn api_call(method: &str, args: &[String]) -> std::io::Result<i32> {
    let raw = match args {
        [] => None,
        [json] if json == "-" => {
            let mut buf = String::new();
            std::io::stdin().read_to_string(&mut buf)?;
            Some(buf)
        }
        [json] => Some(json.clone()),
        _ => {
            eprintln!(
                "usage: {} api call {method} [PARAMS_JSON | -]",
                super::program()
            );
            return Ok(2);
        }
    };
    let params = match raw {
        None => serde_json::json!({}),
        Some(text) if text.trim().is_empty() => serde_json::json!({}),
        Some(text) => match serde_json::from_str::<Value>(&text) {
            Ok(params) => params,
            Err(e) => {
                eprintln!("params are not JSON: {e}");
                return Ok(2);
            }
        },
    };
    let request = serde_json::json!({ "id": "cli:api", "method": method, "params": params });
    match serde_json::from_value::<Request>(request) {
        Ok(request) => super::print_response(&super::send_request(&request)?),
        Err(e) => {
            eprintln!("invalid params for {method}: {e}");
            eprintln!(
                "Run `{} api describe {method}` to inspect its parameters.",
                super::program()
            );
            Ok(2)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
struct MethodSummary {
    method: String,
    area: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

fn collect_methods(schema: &Value, prefix: Option<&str>) -> Vec<MethodSummary> {
    let request = &schema["schemas"]["request"];
    let defs = &request["$defs"];
    let mut rows = Vec::new();
    for variant in request["oneOf"].as_array().into_iter().flatten() {
        let Some(method) = variant["properties"]["method"]["const"].as_str() else {
            continue;
        };
        if let Some(filter) = prefix
            && !method.starts_with(filter)
        {
            continue;
        }
        let params = super::api_doc::resolve(defs, &variant["properties"]["params"]);
        let area = method.split('.').next().unwrap_or(method).to_owned();
        let description = params["description"]
            .as_str()
            .map(first_sentence)
            .filter(|s| !s.is_empty());
        rows.push(MethodSummary {
            method: method.to_owned(),
            area,
            description,
        });
    }
    rows.sort_by(|a, b| a.method.cmp(&b.method));
    rows
}

fn format_method_list(entries: &[MethodSummary]) -> String {
    let width = entries
        .iter()
        .map(|entry| entry.method.len())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for entry in entries {
        if let Some(desc) = &entry.description {
            out.push_str(&format!("{:<width$}  {desc}\n", entry.method));
        } else {
            out.push_str(&format!("{}\n", entry.method));
        }
    }
    out
}

fn find_method_schema<'a>(schema: &'a Value, method: &str) -> Option<(&'a Value, &'a Value)> {
    let request = &schema["schemas"]["request"];
    let defs = &request["$defs"];
    for variant in request["oneOf"].as_array().into_iter().flatten() {
        if variant["properties"]["method"]["const"].as_str() == Some(method) {
            let params = super::api_doc::resolve(defs, &variant["properties"]["params"]);
            return Some((params, defs));
        }
    }
    None
}

fn describe_json(method: &str, params: &Value, defs: &Value) -> Value {
    let mut referenced = BTreeSet::new();
    collect_refs(params, defs, &mut referenced);
    let mut used_defs = Map::new();
    for name in referenced {
        if let Some(def) = defs.get(&name) {
            used_defs.insert(name, def.clone());
        }
    }
    let area = method.split('.').next().unwrap_or(method);
    let mut obj = Map::new();
    obj.insert("method".into(), Value::String(method.to_owned()));
    obj.insert("area".into(), Value::String(area.to_owned()));
    if let Some(desc) = params["description"].as_str() {
        obj.insert("description".into(), Value::String(desc.to_owned()));
    }
    obj.insert("params".into(), params.clone());
    if !used_defs.is_empty() {
        obj.insert("$defs".into(), Value::Object(used_defs));
    }
    Value::Object(obj)
}

fn collect_refs(node: &Value, defs: &Value, seen: &mut BTreeSet<String>) {
    match node {
        Value::Object(map) => {
            if let Some(name) = map
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|r| r.strip_prefix("#/$defs/"))
                && seen.insert(name.to_owned())
                && let Some(def) = defs.get(name)
            {
                collect_refs(def, defs, seen);
            }
            for value in map.values() {
                collect_refs(value, defs, seen);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_refs(item, defs, seen);
            }
        }
        _ => {}
    }
}

fn format_method_description(method: &str, params: &Value, defs: &Value) -> String {
    let mut out = format!("{method}\n");
    if let Some(about) = params["description"].as_str() {
        out.push('\n');
        out.push_str(&about.replace('\n', " "));
        out.push('\n');
    }
    out.push_str("\nParameters:\n");
    out.push_str(&super::api_doc::parameters(defs, params));

    let example = example_params(params);
    let program = super::program();
    out.push_str("\nExample:\n");
    if example.is_empty() {
        out.push_str(&format!("  {program} api call {method}\n"));
    } else {
        let json = serde_json::to_string(&example).unwrap_or_else(|_| "{}".to_owned());
        out.push_str(&format!("  {program} api call {method} '{json}'\n"));
    }
    out
}

fn example_params(params: &Value) -> BTreeMap<String, Value> {
    let mut map = BTreeMap::new();
    let Some(fields) = params["properties"].as_object() else {
        return map;
    };
    let required: BTreeSet<&str> = params["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    for (name, field) in fields {
        if !required.contains(name.as_str()) {
            continue;
        }
        let sample = match field["type"].as_str() {
            Some("string") => Value::String(format!("<{name}>")),
            Some("integer" | "number") => Value::from(0),
            Some("boolean") => Value::Bool(false),
            Some("array") => Value::Array(Vec::new()),
            Some("object") => Value::Object(Map::new()),
            _ => Value::String(format!("<{name}>")),
        };
        map.insert(name.clone(), sample);
    }
    map
}

fn first_sentence(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match collapsed.find(". ") {
        Some(idx) => collapsed[..=idx].to_owned(),
        None => collapsed,
    }
}

fn closest_methods(input: &str) -> Vec<&'static str> {
    let area = input.split('.').next().unwrap_or(input);
    let mut matches: Vec<&'static str> = Method::NAMES
        .iter()
        .copied()
        .filter(|name| name.contains(input) || (!area.is_empty() && name.starts_with(area)))
        .take(5)
        .collect();
    matches.sort_unstable();
    matches
}

fn print_unknown_method(method: &str) {
    let program = super::program();
    eprintln!("unknown API method: {method}");
    let hints = closest_methods(method);
    if !hints.is_empty() {
        eprintln!("similar methods: {}", hints.join(", "));
    }
    eprintln!("Run `{program} api list` to see every method.");
}

fn print_api_help() {
    let program = super::program();
    eprintln!("{program} api commands:");
    eprintln!("  {program} api list [PREFIX] [--json]       list every API method");
    eprintln!(
        "  {program} api describe METHOD [--json]     show parameters and schema for one method"
    );
    eprintln!(
        "  {program} api call METHOD [PARAMS_JSON|-]  invoke any API method (or omit `call`)"
    );
    eprintln!("  {program} api snapshot                     print the live session snapshot");
    eprintln!("  {program} api schema [--json | --markdown | --output PATH]");
}

fn print_api_list_help() {
    eprintln!("usage: {} api list [PREFIX] [--json]", super::program());
}

fn print_api_describe_help() {
    eprintln!("usage: {} api describe METHOD [--json]", super::program());
}

fn print_api_call_help() {
    eprintln!(
        "usage: {} api call METHOD [PARAMS_JSON | -]",
        super::program()
    );
}

fn print_api_schema_help() {
    eprintln!(
        "usage: {} api schema [--json | --markdown | --output PATH]",
        super::program()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_list_collects_every_method_and_filters_by_prefix() {
        let schema = crate::schema::document();
        let all = collect_methods(&schema, None);
        assert_eq!(all.len(), Method::NAMES.len());
        assert!(all.iter().any(|m| m.method == "pane.list"));

        let panes = collect_methods(&schema, Some("pane."));
        assert!(!panes.is_empty());
        assert!(panes.iter().all(|m| m.method.starts_with("pane.")));
    }

    #[test]
    fn api_describe_resolves_parameters_and_referenced_defs() {
        let schema = crate::schema::document();
        let (params, defs) =
            find_method_schema(&schema, "pane.send_text").expect("pane.send_text is in the schema");
        let doc = describe_json("pane.send_text", params, defs);
        assert_eq!(doc["method"], "pane.send_text");
        assert_eq!(doc["area"], "pane");
        assert!(doc["params"]["properties"]["text"].is_object());

        let text = format_method_description("pane.send_text", params, defs);
        assert!(text.contains("pane.send_text"));
        assert!(text.contains("Parameters:"));
        assert!(text.contains("Example:"));
    }

    #[test]
    fn api_unknown_method_suggests_same_area_methods() {
        let hints = closest_methods("pane.nonexistent");
        assert!(!hints.is_empty());
        assert!(hints.iter().all(|m| m.starts_with("pane.")));
    }
}
