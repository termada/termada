//! Termada in Hermes Agent's `config.yaml`, edited line by line so the rest
//! of the file stays as it is: its plugin, `termada-agent-state` in
//! `plugins.enabled` (or in a flat `plugins` list), and its MCP server in
//! `mcp_servers`.
//!
//! The plugin's part is based on Herdr's `update_hermes_enabled_plugin` in
//! `src/integration/config_edit.rs` (Copyright Herdr contributors,
//! Apache-2.0; see NOTICE). Changes: lines Termada creates carry a marker
//! comment and an inserted flow item is cut out as written, so turning the
//! plugin off gives back the file as it was.

use crate::mcp_config::{ARG, SERVER};

/// The plugin's name in Hermes.
pub const PLUGIN: &str = "termada-agent-state";

/// The top-level key of Hermes's MCP servers.
const SERVERS: &str = "mcp_servers";

/// `text` with Termada's server in `mcp_servers`, run as `command mcp`, and
/// whether `mcp_servers` was created. An entry that runs something else is
/// replaced; adding twice changes nothing.
pub fn add_server(text: &str, command: &str) -> Result<(String, bool), String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let Some(at) = top_key(&lines, SERVERS) else {
        let mut out = text.to_owned();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!("{SERVERS}:\n"));
        for line in server_lines(2, command) {
            out.push_str(&line);
            out.push('\n');
        }
        return Ok((out, true));
    };
    if !value(&lines[at]).is_empty() {
        return Err(format!(
            "cannot read `{SERVERS}` in config.yaml; add the {SERVER} server to it yourself"
        ));
    }
    let end = section_end(&lines, at);
    let child = (at + 1..end).find_map(|i| indent(&lines[i])).unwrap_or(2);
    let wanted = server_lines(child, command);
    match server_at(&lines, at, child) {
        Some((start, stop)) if lines[start..stop] == wanted[..] => {}
        Some((start, stop)) => drop(lines.splice(start..stop, wanted)),
        None => drop(lines.splice(at + 1..at + 1, wanted)),
    }
    Ok((join(lines, text), false))
}

/// `text` without Termada's server, and without `mcp_servers` when
/// `created_list` says install added it and nothing else is in it.
pub fn remove_server(text: &str, created_list: bool) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let Some(at) = top_key(&lines, SERVERS) else {
        return text.to_owned();
    };
    let end = section_end(&lines, at);
    let child = (at + 1..end).find_map(|i| indent(&lines[i])).unwrap_or(2);
    let Some((start, stop)) = server_at(&lines, at, child) else {
        return text.to_owned();
    };
    lines.drain(start..stop);
    let emptied = (at + 1..section_end(&lines, at)).all(|i| indent(&lines[i]).is_none());
    if created_list && emptied {
        lines.remove(at);
    }
    join(lines, text)
}

/// Whether `mcp_servers` names Termada's server.
pub fn has_server(text: &str) -> bool {
    let lines: Vec<String> = text.lines().map(str::to_owned).collect();
    top_key(&lines, SERVERS).is_some_and(|at| {
        let end = section_end(&lines, at);
        let child = (at + 1..end).find_map(|i| indent(&lines[i]));
        child.is_some_and(|child| server_at(&lines, at, child).is_some())
    })
}

/// Termada's server entry, its key at `pad` spaces.
fn server_lines(pad: usize, command: &str) -> Vec<String> {
    let key = " ".repeat(pad);
    let field = " ".repeat(pad + 2);
    let quoted = command.replace('\\', "\\\\").replace('"', "\\\"");
    vec![
        format!("{key}{SERVER}:"),
        format!("{field}command: \"{quoted}\""),
        format!("{field}args: [{ARG}]"),
    ]
}

/// The lines of Termada's entry under the servers key at `at`, whose
/// entries are at `child` spaces: from its key to its last line.
fn server_at(lines: &[String], at: usize, child: usize) -> Option<(usize, usize)> {
    let end = section_end(lines, at);
    let start = (at + 1..end).find(|&i| key_at(&lines[i], child) == Some(SERVER))?;
    let stop = (start + 1..section_end_at(lines, start, child))
        .rev()
        .find(|&i| indent(&lines[i]).is_some())
        .map_or(start + 1, |i| i + 1);
    Some((start, stop))
}

/// The comment on keys Termada adds, so disable knows to take them away.
const MARK: &str = "# added by termada";

/// `text` with the plugin enabled. Enabling twice changes nothing.
pub fn enable(text: &str) -> Result<String, String> {
    if enabled(text) {
        return Ok(text.to_owned());
    }
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let Some(plugins) = top_key(&lines, "plugins") else {
        let mut out = text.to_owned();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!(
            "plugins:  {MARK}\n  enabled:  {MARK}\n    - {PLUGIN}\n"
        ));
        return Ok(out);
    };
    let end = section_end(&lines, plugins);
    let first = (plugins + 1..end).find(|&i| indent(&lines[i]).is_some());
    let flat = first.is_some_and(|i| item(&lines[i]).is_some()) || is_flow(&lines[plugins]);
    let (key, key_indent) = if flat {
        (plugins, 0)
    } else {
        let child = first.and_then(|i| indent(&lines[i])).unwrap_or(2);
        match (plugins + 1..end).find(|&i| key_at(&lines[i], child) == Some("enabled")) {
            Some(i) => (i, child),
            None if value(&lines[plugins]).is_empty() => {
                let pad = " ".repeat(child);
                lines.insert(plugins + 1, format!("{pad}enabled:  {MARK}"));
                lines.insert(plugins + 2, format!("{pad}  - {PLUGIN}"));
                return Ok(join(lines, text));
            }
            None => {
                return Err(format!(
                    "cannot read `plugins` in config.yaml; add {PLUGIN} to plugins.enabled yourself"
                ));
            }
        }
    };
    if is_flow(&lines[key]) {
        let line = &lines[key];
        let open = line.find('[').unwrap_or(line.len());
        let empty = line[open + 1..].trim_start().starts_with(']');
        let insert = if empty {
            PLUGIN.to_owned()
        } else {
            format!("{PLUGIN}, ")
        };
        lines[key].insert_str(open + 1, &insert);
        return Ok(join(lines, text));
    }
    if !value(&lines[key]).is_empty() {
        return Err(format!(
            "cannot read the plugin list in config.yaml; add {PLUGIN} to it yourself"
        ));
    }
    let end = section_end_at(&lines, key, key_indent);
    let pad = (key + 1..end)
        .find_map(|i| item(&lines[i]).and(indent(&lines[i])))
        .unwrap_or(key_indent + 2);
    lines.insert(key + 1, format!("{}- {PLUGIN}", " ".repeat(pad)));
    Ok(join(lines, text))
}

/// `text` with the plugin disabled, and the keys enable added removed once
/// they hold nothing else.
pub fn disable(text: &str) -> String {
    if !enabled(text) {
        return text.to_owned();
    }
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    lines.retain(|l| item(l).map(scalar).as_deref() != Some(PLUGIN));
    for line in &mut lines {
        if is_flow(line) {
            for cut in [
                format!("{PLUGIN}, "),
                format!(", {PLUGIN}"),
                PLUGIN.to_owned(),
            ] {
                if let Some(at) = line.find(&cut) {
                    line.replace_range(at..at + cut.len(), "");
                    break;
                }
            }
        }
    }
    // Innermost first: an added `enabled:` with no items, then an added
    // `plugins:` with no children.
    for _ in 0..2 {
        let empty = (0..lines.len()).rev().find(|&i| {
            lines[i].ends_with(MARK) && {
                let own = indent(&lines[i]).unwrap_or(0);
                section_end_at(&lines, i, own) == i + 1
            }
        });
        if let Some(i) = empty {
            lines.remove(i);
        }
    }
    join(lines, text)
}

/// Whether the plugin is listed anywhere in the file.
pub fn enabled(text: &str) -> bool {
    text.lines().any(|l| {
        item(l).map(scalar).as_deref() == Some(PLUGIN)
            || (is_flow(l) && flow_items(l).iter().any(|i| i == PLUGIN))
    })
}

fn join(lines: Vec<String>, original: &str) -> String {
    let mut out = lines.join("\n");
    if !out.is_empty() && (original.ends_with('\n') || original.is_empty()) {
        out.push('\n');
    }
    out
}

/// Spaces before a line's content; none for blank and comment lines.
fn indent(line: &str) -> Option<usize> {
    let rest = line.trim_start();
    (!rest.is_empty() && !rest.starts_with('#')).then(|| line.len() - rest.len())
}

/// The key a line sets at exactly `at` spaces.
fn key_at(line: &str, at: usize) -> Option<&str> {
    if indent(line)? != at || item(line).is_some() {
        return None;
    }
    let (key, _) = line.trim_start().split_once(':')?;
    Some(key.trim())
}

/// The top-level `key`'s line.
fn top_key(lines: &[String], key: &str) -> Option<usize> {
    lines.iter().position(|l| key_at(l, 0) == Some(key))
}

/// The line after the top-level key at `start`'s section.
fn section_end(lines: &[String], start: usize) -> usize {
    section_end_at(lines, start, 0)
}

/// The line after the section of the key at `start`, set at `at` spaces:
/// the next line at that indent or less that is not a list item of it.
fn section_end_at(lines: &[String], start: usize, at: usize) -> usize {
    (start + 1..lines.len())
        .find(|&i| {
            indent(&lines[i]).is_some_and(|n| n < at || (n == at && item(&lines[i]).is_none()))
        })
        .unwrap_or(lines.len())
}

/// A list item's value, without the dash.
fn item(line: &str) -> Option<&str> {
    let rest = line.trim().strip_prefix('-')?;
    (rest.is_empty() || rest.starts_with(' ')).then(|| rest.trim())
}

/// A key's value on its own line, without a comment.
fn value(line: &str) -> &str {
    line.split_once(':')
        .map_or("", |(_, v)| strip_comment(v).trim())
}

fn is_flow(line: &str) -> bool {
    value(line).starts_with('[')
}

fn flow_items(line: &str) -> Vec<String> {
    let v = value(line);
    v.trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(scalar)
        .filter(|s| !s.is_empty())
        .collect()
}

/// A scalar without quotes or a trailing comment.
fn scalar(value: &str) -> String {
    let v = strip_comment(value).trim();
    let unquoted = v
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| v.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')));
    unquoted.unwrap_or(v).to_owned()
}

fn strip_comment(value: &str) -> &str {
    match value.find(" #") {
        Some(at) => &value[..at],
        None if value.trim_start().starts_with('#') => "",
        None => value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hermes_enable_round_trip() {
        let cases = [
            "model: m\n",
            "",
            "plugins:\n  enabled:\n    - other # keep\n  disabled:\n    - old\nmodel: m\n",
            "plugins:\n  enabled: [other]\n",
            "plugins:\n  enabled: []\n",
            "plugins:\n  disabled:\n    - old\n",
            "plugins: [a, b]  # flat\n",
            "plugins:\n- a\n",
        ];
        for original in cases {
            let on = enable(original).unwrap();
            assert!(enabled(&on), "{original:?} -> {on:?}");
            assert_eq!(enable(&on).unwrap(), on, "{original:?} twice");
            // Every line holding the plugin is a list item or a flow list.
            for line in on.lines().filter(|l| l.contains(PLUGIN)) {
                assert!(item(line).is_some() || is_flow(line), "{line:?}");
            }
            assert_eq!(disable(&on), original, "{original:?} -> {on:?}");
        }
        assert_eq!(disable("model: m\n"), "model: m\n");
        let on = enable("plugins:\n  enabled:\n    - other\n").unwrap();
        assert_eq!(
            on,
            format!("plugins:\n  enabled:\n    - {PLUGIN}\n    - other\n")
        );
        assert!(enable("plugins: {a: 1}\n").is_err());
    }
}
