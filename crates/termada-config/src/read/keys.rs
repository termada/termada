//! Reads `[keys]` and its commands.

use super::*;

impl Reader<'_> {
    pub(crate) fn keys(&mut self, root: &Table) -> Result<KeysConfig, ConfigError> {
        let mut keys = KeysConfig::default();
        let Some(t) = self.table(root, "", "keys")? else {
            return Ok(keys);
        };
        if let Some(prefix) = self.string(t, "keys", "prefix")? {
            keys.prefix = prefix;
        }
        for (name, _) in t.iter() {
            if matches!(name.as_str(), "prefix" | "command" | "indexed") {
                continue;
            }
            if let Some(list) = self.strings(t, "keys", name)? {
                keys.bindings.insert(name.clone(), list);
            }
        }
        if let Some(indexed) = self.table(t, "keys", "indexed")? {
            self.unknown(indexed, "keys.indexed", &["tabs", "workspaces", "agents"]);
            for (old, new) in [
                ("tabs", "switch_tab"),
                ("workspaces", "switch_workspace"),
                ("agents", "focus_agent"),
            ] {
                if let Some(list) = self.strings(indexed, "keys.indexed", old)? {
                    keys.bindings.entry(new.into()).or_insert(list);
                }
            }
        }
        match t.get("command") {
            None => {}
            Some(Value::Array(items)) => {
                for (i, item) in items.iter().enumerate() {
                    let prefix = format!("keys.command[{i}]");
                    let Value::Table(c) = item else {
                        return Err(self.bad(prefix, "expected a table".into()));
                    };
                    keys.command.push(self.command(c, &prefix)?);
                }
            }
            Some(other) => {
                return Err(self.bad(
                    "keys.command".into(),
                    format!("expected [[keys.command]] tables, got {}", describe(other)),
                ));
            }
        }
        Ok(keys)
    }

    pub(crate) fn command(
        &mut self,
        c: &Table,
        prefix: &str,
    ) -> Result<CommandKeyConfig, ConfigError> {
        self.unknown(
            c,
            prefix,
            &["key", "command", "type", "description", "width", "height"],
        );
        Ok(CommandKeyConfig {
            key: self.required(c, prefix, "key")?,
            command: self.required(c, prefix, "command")?,
            kind: self.command_kind(c, prefix, CommandKind::Shell)?,
            description: self.string(c, prefix, "description")?,
        })
    }

    /// A string that must be there and not empty.
    pub(crate) fn required(
        &self,
        t: &Table,
        prefix: &str,
        name: &str,
    ) -> Result<String, ConfigError> {
        self.string(t, prefix, name)?
            .filter(|s| !s.is_empty())
            .ok_or_else(|| self.bad(dotted(prefix, name), "is required".into()))
    }

    /// Where a command runs, from its `type` and a popup's `width` and
    /// `height`; `default` without a `type`.
    pub(crate) fn command_kind(
        &mut self,
        c: &Table,
        prefix: &str,
        default: CommandKind,
    ) -> Result<CommandKind, ConfigError> {
        let popup = CommandKind::Popup {
            width: self.popup_size(c, prefix, "width")?,
            height: self.popup_size(c, prefix, "height")?,
        };
        let kind = self
            .choice(
                c,
                prefix,
                "type",
                &[
                    ("shell", CommandKind::Shell),
                    ("pane", CommandKind::Pane),
                    ("popup", popup),
                    ("plugin_action", CommandKind::PluginAction),
                ],
            )?
            .unwrap_or(default);
        if !matches!(kind, CommandKind::Popup { .. }) {
            for size in ["width", "height"] {
                if c.contains_key(size) {
                    self.warnings.push(format!(
                        "{}: only a popup takes a size",
                        dotted(prefix, size)
                    ));
                }
            }
        }
        Ok(kind)
    }

    /// A popup's `width` or `height`: a whole number of cells, or a
    /// percentage string such as `"80%"`.
    pub(crate) fn popup_size(
        &self,
        t: &Table,
        prefix: &str,
        name: &str,
    ) -> Result<Option<PopupSize>, ConfigError> {
        let expected = |got: String| {
            self.bad(
                dotted(prefix, name),
                format!("expected a number of cells or a percentage like \"80%\", got {got}"),
            )
        };
        match t.get(name) {
            None => Ok(None),
            Some(Value::Integer(n)) => u16::try_from(*n)
                .ok()
                .filter(|n| *n > 0)
                .map(|n| Some(PopupSize::Cells(n)))
                .ok_or_else(|| expected(n.to_string())),
            Some(Value::String(s)) => PopupSize::parse(s.trim())
                .ok()
                .filter(|size| matches!(size, PopupSize::Percent(_)))
                .map(Some)
                .ok_or_else(|| expected(format!("{s:?}"))),
            Some(other) => Err(expected(describe(other))),
        }
    }
}
