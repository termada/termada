//! The JSON shape of one hook entry in an agent's settings.

use super::*;

/// A hook entry in the target's shape.
pub(super) fn entry(
    shape: &Shape,
    matcher: Option<&str>,
    timeout: u32,
    command: &str,
) -> CstInputValue {
    let text = |v: &str| CstInputValue::String(v.into());
    let number = |n: u32| CstInputValue::Number(n.to_string());
    let handler = || {
        vec![
            ("type".into(), text("command")),
            ("command".into(), text(command)),
            ("timeout".into(), number(timeout)),
        ]
    };
    // `{ "matcher": …, "hooks": [handler] }`.
    let group = |inner| {
        let mut fields = Vec::new();
        if let Some(m) = matcher {
            fields.push(("matcher".into(), text(m)));
        }
        fields.push((
            "hooks".into(),
            CstInputValue::Array(vec![CstInputValue::Object(inner)]),
        ));
        CstInputValue::Object(fields)
    };
    match shape {
        Shape::Nested { .. }
        | Shape::OwnFile
        | Shape::TomlBlock
        | Shape::Plugin { .. }
        | Shape::OpenCode => {
            let mut inner = handler();
            if matches!(shape, Shape::Nested { quiet: true }) {
                inner.push(("quiet".into(), CstInputValue::Bool(true)));
            }
            group(inner)
        }
        Shape::Direct => CstInputValue::Object(vec![
            ("type".into(), text("command")),
            ("bash".into(), text(command)),
            ("timeoutSec".into(), number(timeout)),
        ]),
        Shape::Simple => CstInputValue::Object(vec![("command".into(), text(command))]),
        Shape::Flat => {
            let mut fields = handler();
            if let Some(m) = matcher {
                fields.push((
                    "matcher".into(),
                    CstInputValue::Object(vec![("tool_name".into(), text(m))]),
                ));
            }
            fields.push(("description".into(), text(FLAT_DESCRIPTION)));
            CstInputValue::Object(fields)
        }
        // Antigravity runs a tool event's hooks only in a group.
        Shape::Named(_) if matcher.is_some() => group(handler()),
        Shape::Named(_) => CstInputValue::Object(handler()),
    }
}

/// Sets the timeout on `entry`'s handler that runs `command`; true when it
/// changed. An install from an older Termada may have a different one.
pub(super) fn set_timeout(entry: &CstNode, shape: &Shape, command: &str, timeout: u32) -> bool {
    let key = match shape {
        Shape::Direct => "timeoutSec",
        Shape::Simple => return false,
        Shape::Nested { .. }
        | Shape::Flat
        | Shape::Named(_)
        | Shape::OwnFile
        | Shape::TomlBlock
        | Shape::Plugin { .. }
        | Shape::OpenCode => "timeout",
    };
    let mut changed = false;
    for handler in handlers(entry, shape) {
        let Some(handler) = handler
            .as_object()
            .filter(|_| handler_runs(&handler, &|c| c == command))
        else {
            continue;
        };
        let wanted = CstInputValue::Number(timeout.to_string());
        match handler.get(key) {
            Some(prop) => {
                let current = prop
                    .value()
                    .and_then(|v| v.to_serde_value())
                    .and_then(|v| v.as_u64());
                if current != Some(u64::from(timeout)) {
                    prop.set_value(wanted);
                    changed = true;
                }
            }
            None => {
                handler.append(key, wanted);
                changed = true;
            }
        }
    }
    changed
}

/// The handlers in an entry: the `hooks` list of a nested entry, or of a
/// named block's group, else the entry itself.
pub(super) fn handlers(entry: &CstNode, shape: &Shape) -> Vec<CstNode> {
    let grouped = || {
        entry
            .as_object()
            .and_then(|o| o.get("hooks"))
            .and_then(|p| p.array_value())
            .map(|a: CstArray| a.elements())
    };
    match shape {
        Shape::Nested { .. }
        | Shape::OwnFile
        | Shape::TomlBlock
        | Shape::Plugin { .. }
        | Shape::OpenCode => grouped().unwrap_or_default(),
        Shape::Named(_) => grouped().unwrap_or_else(|| vec![entry.clone()]),
        Shape::Direct | Shape::Simple | Shape::Flat => vec![entry.clone()],
    }
}

/// Whether a hook entry runs a command `wanted` accepts.
pub(super) fn runs(entry: &CstNode, shape: &Shape, wanted: &dyn Fn(&str) -> bool) -> bool {
    handlers(entry, shape)
        .iter()
        .any(|h| handler_runs(h, wanted))
}

/// Whether a handler's command (`command`, or Copilot's `bash`) is one
/// `wanted` accepts.
pub(super) fn handler_runs(handler: &CstNode, wanted: &dyn Fn(&str) -> bool) -> bool {
    handler.to_serde_value().is_some_and(|v| {
        ["command", "bash"]
            .iter()
            .filter_map(|k| v.get(*k)?.as_str())
            .any(wanted)
    })
}

/// The folders from the outermost missing one down to `dir`.
pub(crate) fn missing_dirs(dir: Option<&Path>) -> Result<Vec<PathBuf>, InstallError> {
    let mut missing = Vec::new();
    let mut at = dir;
    while let Some(d) = at.filter(|d| !d.as_os_str().is_empty()) {
        match fs::metadata(d) {
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::NotFound => missing.push(d.to_path_buf()),
            Err(e) => return Err(io_err("check", d)(e)),
        }
        at = d.parent();
    }
    missing.reverse();
    Ok(missing)
}

pub(super) fn write_if_changed(path: &Path, content: &str) -> Result<(), InstallError> {
    if fs::read_to_string(path).is_ok_and(|old| old == content) {
        return Ok(());
    }
    write_atomic(path, content)
}

/// Writes `content` whole or not at all; see [`termada_support::fs::write`]. A new
/// settings file is readable only by its owner.
pub(crate) fn write_atomic(path: &Path, content: &str) -> Result<(), InstallError> {
    termada_support::fs::write(path, content.as_bytes(), 0o600).map_err(io_err("write", path))
}
