//! Reads the config file: every section goes through [`Reader`], which
//! names the key in each error and collects unused keys as warnings.

use super::*;

mod keys;
mod sections;
mod ui;

/// `text` as TOML; `path` is only used in messages.
pub(crate) fn toml_table(text: &str, path: &Path) -> Result<Table, ConfigError> {
    text.parse()
        .map_err(|e: toml::de::Error| ConfigError::Parse {
            path: path.to_path_buf(),
            message: e.to_string().trim_end().replace('\n', " "),
        })
}

/// Loads `path`; a missing file gives the defaults.
pub fn load(path: &Path) -> Result<Loaded, ConfigError> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text, path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Loaded::default()),
        Err(source) => Err(ConfigError::Read {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Parses config text; `path` is only used in messages.
pub fn parse(text: &str, path: &Path) -> Result<Loaded, ConfigError> {
    let table = toml_table(text, path)?;
    let mut r = Reader {
        path,
        warnings: Vec::new(),
    };
    r.unknown(
        &table,
        "",
        &[
            "keys",
            "ui",
            "terminal",
            "advanced",
            "worktrees",
            "review",
            "archive",
            "machines",
            "link",
            "client",
            "agents",
            "update",
            "naming",
            "theme",
            "server",
            "session",
            "remote",
            "projects",
        ],
    );
    let mut config = Config {
        keys: r.keys(&table)?,
        ui: r.ui(&table)?,
        terminal: r.terminal(&table)?,
        advanced: r.advanced(&table)?,
        worktrees: r.worktrees(&table)?,
        review: r.review(&table)?,
        archive: r.archive(&table)?,
        machines: r.machines(&table)?,
        projects: r.projects(&table)?,
        link: r.link(&table)?,
        client: r.client(&table)?,
        agents: r.agents(&table)?,
        update: r.update(&table)?,
        naming: r.naming(&table)?,
        theme: r.theme(&table)?,
        server: r.server(&table)?,
        session: r.session(&table)?,
        remote: r.remote(&table)?,
    };
    // `[ui] accent` is Herdr's older way to set the accent: it counts where
    // `[theme.custom]` sets none, and its default, "cyan", changes nothing.
    if let Some(ui) = r.table(&table, "", "ui")?
        && let Some(accent) = r.string(ui, "ui", "accent")?
        && accent != "cyan"
    {
        config
            .theme
            .custom
            .entry("accent".to_owned())
            .or_insert(accent);
    }
    Ok(Loaded {
        config,
        warnings: r.warnings,
    })
}

/// Walks the parsed file, collecting warnings for unused keys.
pub(crate) struct Reader<'a> {
    pub(crate) path: &'a Path,
    pub(crate) warnings: Vec<String>,
}

pub(crate) fn dotted(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}.{name}")
    }
}

pub(crate) fn describe(v: &Value) -> String {
    match v {
        Value::String(s) => format!("{s:?}"),
        other => other.to_string(),
    }
}

impl Reader<'_> {
    pub(crate) fn bad(&self, key: String, message: String) -> ConfigError {
        ConfigError::Value {
            path: self.path.to_path_buf(),
            key,
            message,
        }
    }

    /// Warns of each key in `table` that is neither a setting in the
    /// catalog nor one of `others`: tables, older names, and what is
    /// changed only in the file.
    pub(crate) fn unknown(&mut self, table: &Table, prefix: &str, others: &[&str]) {
        let known = |k: &str| others.contains(&k) || catalog::names_in(prefix).any(|n| n == k);
        for name in table.keys().filter(|k| !known(k)) {
            self.warnings
                .push(format!("{}: not used by Termada", dotted(prefix, name)));
        }
    }

    pub(crate) fn table<'t>(
        &self,
        parent: &'t Table,
        prefix: &str,
        name: &str,
    ) -> Result<Option<&'t Table>, ConfigError> {
        match parent.get(name) {
            None => Ok(None),
            Some(Value::Table(t)) => Ok(Some(t)),
            Some(other) => Err(self.bad(
                dotted(prefix, name),
                format!("expected a table, got {}", describe(other)),
            )),
        }
    }

    pub(crate) fn bool(
        &self,
        t: &Table,
        prefix: &str,
        name: &str,
    ) -> Result<Option<bool>, ConfigError> {
        match t.get(name) {
            None => Ok(None),
            Some(Value::Boolean(b)) => Ok(Some(*b)),
            Some(other) => Err(self.bad(
                dotted(prefix, name),
                format!("expected true or false, got {}", describe(other)),
            )),
        }
    }

    pub(crate) fn string(
        &self,
        t: &Table,
        prefix: &str,
        name: &str,
    ) -> Result<Option<String>, ConfigError> {
        match t.get(name) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(other) => Err(self.bad(
                dotted(prefix, name),
                format!("expected a string, got {}", describe(other)),
            )),
        }
    }

    /// A string that must be an `https://` or `file://` URL.
    pub(crate) fn url(
        &self,
        t: &Table,
        prefix: &str,
        name: &str,
    ) -> Result<Option<String>, ConfigError> {
        match self.string(t, prefix, name)? {
            Some(url) if !(url.starts_with("https://") || url.starts_with("file://")) => Err(self
                .bad(
                    dotted(prefix, name),
                    format!("expected an https:// or file:// URL, got {url:?}"),
                )),
            url => Ok(url),
        }
    }

    /// A string that must be an Ed25519 public key in hex.
    pub(crate) fn public_key(
        &self,
        t: &Table,
        prefix: &str,
        name: &str,
    ) -> Result<Option<String>, ConfigError> {
        match self.string(t, prefix, name)? {
            Some(key) if key.len() != 64 || !key.chars().all(|c| c.is_ascii_hexdigit()) => {
                Err(self.bad(
                    dotted(prefix, name),
                    "expected an Ed25519 public key as 64 hex characters".into(),
                ))
            }
            key => Ok(key),
        }
    }

    pub(crate) fn strings(
        &self,
        t: &Table,
        prefix: &str,
        name: &str,
    ) -> Result<Option<Vec<String>>, ConfigError> {
        let Some(v) = t.get(name) else {
            return Ok(None);
        };
        let key = dotted(prefix, name);
        let expected = |got: &Value| {
            format!(
                "expected a string or a list of strings, got {}",
                describe(got)
            )
        };
        match v {
            Value::String(s) => Ok(Some(
                Some(s.clone())
                    .filter(|s| !s.is_empty())
                    .into_iter()
                    .collect(),
            )),
            Value::Array(items) => items
                .iter()
                .filter(|i| !matches!(i, Value::String(s) if s.is_empty()))
                .map(|i| match i {
                    Value::String(s) => Ok(s.clone()),
                    other => Err(self.bad(key.clone(), expected(other))),
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Some),
            other => Err(self.bad(key, expected(other))),
        }
    }

    pub(crate) fn number<T: TryFrom<i64>>(
        &self,
        t: &Table,
        prefix: &str,
        name: &str,
        min: i64,
    ) -> Result<Option<T>, ConfigError> {
        match t.get(name) {
            None => Ok(None),
            Some(Value::Integer(n)) if *n >= min => T::try_from(*n)
                .map(Some)
                .map_err(|_| self.bad(dotted(prefix, name), format!("{n} is too large"))),
            Some(other) => Err(self.bad(
                dotted(prefix, name),
                format!(
                    "expected a whole number of at least {min}, got {}",
                    describe(other)
                ),
            )),
        }
    }

    pub(crate) fn choice<T: Copy>(
        &self,
        t: &Table,
        prefix: &str,
        name: &str,
        options: &[(&str, T)],
    ) -> Result<Option<T>, ConfigError> {
        let Some(v) = t.get(name) else {
            return Ok(None);
        };
        if let Value::String(s) = v
            && let Some((_, value)) = options.iter().find(|(o, _)| o == s)
        {
            return Ok(Some(*value));
        }
        let names: Vec<String> = options.iter().map(|(o, _)| format!("{o:?}")).collect();
        let listed = match names.split_last() {
            Some((last, [])) => last.clone(),
            Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
            None => String::new(),
        };
        Err(self.bad(
            dotted(prefix, name),
            format!("expected {listed}, got {}", describe(v)),
        ))
    }
}

pub(super) fn set<T>(slot: &mut T, value: Option<T>) {
    if let Some(v) = value {
        *slot = v;
    }
}

/// Parses `"22:00-07:00"`.
pub(super) fn quiet_hours(text: &str) -> Option<QuietHours> {
    let minutes = |hm: &str| -> Option<u16> {
        let (h, m) = hm.trim().split_once(':')?;
        let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    };
    let (start, end) = text.split_once('-')?;
    Some(QuietHours {
        start_min: minutes(start)?,
        end_min: minutes(end)?,
    })
}
