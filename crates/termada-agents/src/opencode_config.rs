//! Termada's entries in OpenCode's plugin lists: `plugin` in the TUI config
//! (`tui.jsonc` or `tui.json`) and `plugins` in `cli.json`, edited through
//! jsonc-parser's CST so comments and formatting stay as they were.
//!
//! Adapted from Herdr's `src/integration/opencode_config.rs` (Copyright
//! Herdr contributors, Apache-2.0; see NOTICE). Changes: pure functions on
//! the file's text, leaving reading and writing files to the caller.

use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstNode, CstObject, CstRootNode};
use serde_json::Value;

use crate::install::rejoin;

/// The TUI plugin's entry in the TUI config's `plugin` list.
pub const TUI_SPEC: &str = "./termada-tui-session.js";

/// The OpenCode 2 TUI plugin's entry in `cli.json`'s `plugins` list.
pub const CLI_SPEC: &str = "./termada-opencode";

/// `text` with `spec` in the list under `key`, which is created when
/// missing. Text that already lists it comes back unchanged.
pub fn with_plugin(text: &str, key: &str, spec: &str) -> Result<String, String> {
    let root = parse(text)?;
    let object = root_object(&root)?;
    match object.get(key) {
        Some(prop) => {
            let list = prop.array_value().ok_or_else(|| not_a_list(key))?;
            if list.elements().iter().any(|e| names(e, spec)) {
                return Ok(text.to_owned());
            }
            list.append(CstInputValue::String(spec.to_owned()));
        }
        None => {
            object.append(
                key,
                CstInputValue::Array(vec![CstInputValue::String(spec.to_owned())]),
            );
        }
    }
    Ok(root.to_string())
}

/// `text` without `spec` in the list under `key`, and without the list once
/// it is empty. Text that does not list it comes back unchanged.
pub fn without_plugin(text: &str, key: &str, spec: &str) -> Result<String, String> {
    let root = parse(text)?;
    let object = root_object(&root)?;
    let Some(prop) = object.get(key) else {
        return Ok(text.to_owned());
    };
    let list = prop.array_value().ok_or_else(|| not_a_list(key))?;
    let ours: Vec<CstNode> = list
        .elements()
        .into_iter()
        .filter(|e| names(e, spec))
        .collect();
    if ours.is_empty() {
        return Ok(text.to_owned());
    }
    ours.into_iter().for_each(CstNode::remove);
    rejoin(&list);
    if list.elements().is_empty() {
        prop.remove();
    }
    Ok(root.to_string())
}

/// Whether the list under `key` names `spec`.
pub fn has_plugin(text: &str, key: &str, spec: &str) -> bool {
    let Ok(root) = parse(text) else {
        return false;
    };
    root_object(&root)
        .ok()
        .and_then(|o| o.get(key))
        .and_then(|p| p.array_value())
        .is_some_and(|list| list.elements().iter().any(|e| names(e, spec)))
}

fn parse(text: &str) -> Result<CstRootNode, String> {
    CstRootNode::parse(text, &ParseOptions::default()).map_err(|e| e.to_string())
}

fn root_object(root: &CstRootNode) -> Result<CstObject, String> {
    root.value()
        .and_then(|v| v.as_object())
        .ok_or_else(|| "must be a JSON object".to_owned())
}

fn not_a_list(key: &str) -> String {
    format!("`{key}` must be a list")
}

/// An entry names `spec` as a string, as `{ "package": spec }`, or as the
/// first item of `[spec, options]`.
fn names(entry: &CstNode, spec: &str) -> bool {
    let Some(value) = entry.to_serde_value() else {
        return false;
    };
    value.as_str() == Some(spec)
        || value.get("package").and_then(Value::as_str) == Some(spec)
        || value
            .as_array()
            .and_then(|parts| parts.first())
            .and_then(Value::as_str)
            == Some(spec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_in_every_form_count() {
        let text = r#"{"plugins":[{"package":"./termada-opencode","options":{}},"other"]}"#;
        assert!(has_plugin(text, "plugins", CLI_SPEC));
        assert_eq!(with_plugin(text, "plugins", CLI_SPEC).unwrap(), text);
        assert_eq!(
            without_plugin(text, "plugins", CLI_SPEC).unwrap(),
            r#"{"plugins":["other"]}"#
        );
        let tuple = r#"{"plugin":[["./termada-tui-session.js",{"enabled":true}]]}"#;
        assert!(has_plugin(tuple, "plugin", TUI_SPEC));
        assert_eq!(without_plugin(tuple, "plugin", TUI_SPEC).unwrap(), "{}");
        assert!(with_plugin(r#"{"plugin":{}}"#, "plugin", TUI_SPEC).is_err());
        assert!(with_plugin("[1]", "plugin", TUI_SPEC).is_err());
    }
}
