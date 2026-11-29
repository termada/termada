//! Reads `[ui]`, its toasts and sounds, and `[theme]`.

use super::*;

impl Reader<'_> {
    pub(crate) fn ui(&mut self, root: &Table) -> Result<UiConfig, ConfigError> {
        let mut ui = UiConfig::default();
        let Some(t) = self.table(root, "", "ui")? else {
            return Ok(ui);
        };
        let p = "ui";
        self.unknown(
            t,
            p,
            &["accent", "tab_bar_right", "toast", "sound", "sidebar"],
        );
        set(
            &mut ui.status_indicators,
            self.choice(t, p, "status_indicators", StatusIndicators::NAMES)?,
        );
        set(&mut ui.icons, self.choice(t, p, "icons", Icons::NAMES)?);
        set(
            &mut ui.mobile_width_threshold,
            self.number(t, p, "mobile_width_threshold", 0)?,
        );
        set(
            &mut ui.agent_panel_sort,
            self.choice(t, p, "agent_panel_sort", AgentPanelSort::NAMES)?,
        );
        set(
            &mut ui.quiet_after_minutes,
            self.number(t, p, "quiet_after_minutes", 0)?,
        );
        set(
            &mut ui.sidebar_min_width,
            self.number(t, p, "sidebar_min_width", 2)?,
        );
        ui.sidebar_max_width = self.number(t, p, "sidebar_max_width", 2)?;
        if let Some(max) = ui.sidebar_max_width
            && max < ui.sidebar_min_width
        {
            return Err(self.bad(
                "ui.sidebar_max_width".into(),
                format!(
                    "{max} is less than sidebar_min_width, {}",
                    ui.sidebar_min_width
                ),
            ));
        }
        // Narrower than the least the window draws would be widened
        // without a word.
        let least = i64::from(ui.sidebar_min_width);
        set(
            &mut ui.sidebar_width,
            self.number(t, p, "sidebar_width", least)?,
        );
        set(
            &mut ui.sidebar_start_collapsed,
            self.bool(t, p, "sidebar_start_collapsed")?,
        );
        set(
            &mut ui.sidebar_collapsed_mode,
            self.choice(t, p, "sidebar_collapsed_mode", SidebarCollapsed::NAMES)?,
        );
        set(&mut ui.mouse_capture, self.bool(t, p, "mouse_capture")?);
        set(
            &mut ui.reload_on_change,
            self.bool(t, p, "reload_on_change")?,
        );
        set(&mut ui.copy_on_select, self.bool(t, p, "copy_on_select")?);
        if let Some(text) = self.string(t, p, "right_click_passthrough_modifier")? {
            ui.right_click_passthrough_modifier = self.modifier(&text)?;
        }
        set(
            &mut ui.mouse_scroll_lines,
            self.number(t, p, "mouse_scroll_lines", 1)?,
        );
        set(&mut ui.confirm_close, self.bool(t, p, "confirm_close")?);
        set(
            &mut ui.prompt_new_tab_name,
            self.bool(t, p, "prompt_new_tab_name")?,
        );
        set(
            &mut ui.prompt_new_workspace_name,
            self.bool(t, p, "prompt_new_workspace_name")?,
        );
        // Herdr still reads the old booleans: true is auto, false is off.
        ui.pane_borders = match t.get("pane_borders") {
            Some(Value::Boolean(true)) => PaneBorders::Auto,
            Some(Value::Boolean(false)) => PaneBorders::Off,
            _ => self
                .choice(t, p, "pane_borders", PaneBorders::NAMES)?
                .unwrap_or(ui.pane_borders),
        };
        set(
            &mut ui.host_cursor,
            self.choice(t, p, "host_cursor", HostCursor::NAMES)?,
        );
        set(
            &mut ui.redraw_on_focus_gained,
            self.bool(t, p, "redraw_on_focus_gained")?,
        );
        set(&mut ui.pane_scrollbars, self.bool(t, p, "pane_scrollbars")?);
        set(&mut ui.pane_gaps, self.bool(t, p, "pane_gaps")?);
        set(
            &mut ui.pane_outer_borders,
            self.bool(t, p, "pane_outer_borders")?,
        );
        set(
            &mut ui.show_agent_labels_on_pane_borders,
            self.bool(t, p, "show_agent_labels_on_pane_borders")?,
        );
        set(
            &mut ui.hide_tab_bar_when_single_tab,
            self.bool(t, p, "hide_tab_bar_when_single_tab")?,
        );
        set(
            &mut ui.tab_bar_position,
            self.choice(t, p, "tab_bar_position", TabBarPosition::NAMES)?,
        );
        if let Some(entries) = t.get("tab_bar_right") {
            ui.tab_bar_right = self.tab_bar_right(entries)?;
        }
        set(
            &mut ui.tab_bar_right_separator,
            self.string(t, p, "tab_bar_right_separator")?,
        );
        set(&mut ui.window_title, self.string(t, p, "window_title")?);
        if let Some(sidebar) = self.table(t, p, "sidebar")? {
            self.unknown(sidebar, "ui.sidebar", &["agents", "spaces"]);
            for (name, slot, defaults, tokens) in [
                (
                    "agents",
                    &mut ui.sidebar_agents,
                    DEFAULT_AGENT_ROWS,
                    AGENT_TOKENS,
                ),
                (
                    "spaces",
                    &mut ui.sidebar_spaces,
                    DEFAULT_SPACE_ROWS,
                    SPACE_TOKENS,
                ),
            ] {
                if let Some(layout) = self.table(sidebar, "ui.sidebar", name)? {
                    *slot = self.row_layout(layout, name, tokens)?.filter(|l| {
                        !(l.by_agent.is_empty() && l.row_gap == 0 && l.is_plainly(defaults))
                    });
                }
            }
        }
        if let Some(toast) = self.table(t, p, "toast")? {
            ui.toast = self.toast(toast)?;
        }
        if let Some(sound) = self.table(t, p, "sound")? {
            ui.sound = self.sound(sound)?;
        }
        Ok(ui)
    }

    /// `[ui] tab_bar_right`: an entry that cannot show warns and is left
    /// out, as are those past [`MAX_TAB_BAR_ENTRIES`].
    pub(crate) fn tab_bar_right(&mut self, value: &Value) -> Result<Vec<TabBarEntry>, ConfigError> {
        let p = "ui.tab_bar_right";
        let Value::Array(items) = value else {
            return Err(self.bad(
                p.into(),
                format!("expected a list of tables, got {}", describe(value)),
            ));
        };
        if items.len() > MAX_TAB_BAR_ENTRIES {
            self.warnings.push(format!(
                "{p}: at most {MAX_TAB_BAR_ENTRIES} entries; the rest are left out"
            ));
        }
        let mut entries = Vec::new();
        for (i, item) in items.iter().enumerate().take(MAX_TAB_BAR_ENTRIES) {
            let prefix = format!("{p}[{i}]");
            let Value::Table(e) = item else {
                return Err(self.bad(prefix, "expected a table".into()));
            };
            let kind = self.string(e, &prefix, "type")?.unwrap_or_default();
            let fields: &[&str] = match kind.as_str() {
                "datetime" => &["type", "format"],
                "text" => &["type", "text"],
                "view" => &["type", "view"],
                "command" => &["type", "command", "interval_seconds", "timeout_seconds"],
                _ => &["type"],
            };
            self.unknown(e, &prefix, fields);
            let entry = match kind.as_str() {
                "zoom" => Some(TabBarEntry::Zoom),
                "branch" => Some(TabBarEntry::Branch),
                "view" => match self.string(e, &prefix, "view")? {
                    Some(name) if name.contains('.') => Some(TabBarEntry::View(name)),
                    _ => self.left_out(&prefix, "view is not plugin.view"),
                },
                "hostname" => Some(TabBarEntry::Machine(StatusItem::Hostname)),
                "datetime" => {
                    let format = self
                        .string(e, &prefix, "format")?
                        .unwrap_or_else(|| "%H:%M".to_owned());
                    let epoch = jiff::Timestamp::UNIX_EPOCH.to_zoned(jiff::tz::TimeZone::UTC);
                    match jiff::fmt::strtime::format(format.as_str(), &epoch) {
                        Ok(_) if !format.is_empty() => {
                            Some(TabBarEntry::Machine(StatusItem::Datetime(format)))
                        }
                        Ok(_) => self.left_out(&prefix, "the format is empty"),
                        Err(e) => self.left_out(&prefix, &format!("format {format:?}: {e}")),
                    }
                }
                "text" => Some(TabBarEntry::Text(
                    self.string(e, &prefix, "text")?.unwrap_or_default(),
                )),
                "command" => {
                    let command = self.string(e, &prefix, "command")?.unwrap_or_default();
                    let every: u32 = self.number(e, &prefix, "interval_seconds", 1)?.unwrap_or(5);
                    let timeout: u32 = self.number(e, &prefix, "timeout_seconds", 1)?.unwrap_or(2);
                    if command.trim().is_empty() {
                        self.left_out(&prefix, "the command is empty")
                    } else if every > MAX_COMMAND_INTERVAL {
                        self.left_out(
                            &prefix,
                            &format!("interval_seconds is more than {MAX_COMMAND_INTERVAL}"),
                        )
                    } else if timeout > MAX_COMMAND_TIMEOUT {
                        self.left_out(
                            &prefix,
                            &format!("timeout_seconds is more than {MAX_COMMAND_TIMEOUT}"),
                        )
                    } else {
                        Some(TabBarEntry::Machine(StatusItem::Command {
                            command,
                            every,
                            timeout,
                        }))
                    }
                }
                other => self.left_out(&prefix, &format!("no entry type {other:?}")),
            };
            entries.extend(entry);
        }
        Ok(entries)
    }

    /// `[ui.sidebar.<name>]`, whose tokens are among `tokens` or custom
    /// metadata, which Termada has none of: those warn and show nothing.
    pub(crate) fn row_layout(
        &mut self,
        t: &Table,
        name: &str,
        tokens: &[&str],
    ) -> Result<Option<RowLayout>, ConfigError> {
        let p = format!("ui.sidebar.{name}");
        let fields: &[&str] = if name == "agents" {
            &["rows", "row_gap", "rows_by_agent"]
        } else {
            &["rows", "row_gap"]
        };
        self.unknown(t, &p, fields);
        let mut layout = RowLayout {
            rows: self.rows(t.get("rows"), &format!("{p}.rows"), tokens)?,
            row_gap: self.number(t, &p, "row_gap", 0)?.unwrap_or(0),
            by_agent: BTreeMap::new(),
        };
        if layout.row_gap > MAX_ROW_GAP {
            return Err(self.bad(format!("{p}.row_gap"), format!("at most {MAX_ROW_GAP}")));
        }
        if let Some(by) = self.table(t, &p, "rows_by_agent")? {
            for (agent, rows) in by {
                let rows = self.rows(Some(rows), &format!("{p}.rows_by_agent.{agent}"), tokens)?;
                layout.by_agent.insert(agent.clone(), rows);
            }
        }
        if layout.rows.is_empty() {
            layout.rows = RowLayout::plain(if name == "agents" {
                DEFAULT_AGENT_ROWS
            } else {
                DEFAULT_SPACE_ROWS
            });
        }
        Ok(Some(layout))
    }

    /// A layout's `rows`: lists of tokens, each a name or a table with
    /// `token` and its `fg`, `bold` and `dim`.
    pub(crate) fn rows(
        &mut self,
        value: Option<&Value>,
        p: &str,
        tokens: &[&str],
    ) -> Result<Vec<Vec<RowToken>>, ConfigError> {
        let Some(value) = value else {
            return Ok(Vec::new());
        };
        let not_rows = || format!("expected a list of token lists, got {}", describe(value));
        let Value::Array(rows) = value else {
            return Err(self.bad(p.into(), not_rows()));
        };
        if rows.len() > MAX_LAYOUT_ROWS {
            return Err(self.bad(p.into(), format!("at most {MAX_LAYOUT_ROWS} rows")));
        }
        let mut out = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let Value::Array(row) = row else {
                return Err(self.bad(p.into(), not_rows()));
            };
            if row.len() > MAX_LAYOUT_ROWS {
                return Err(self.bad(
                    format!("{p}[{i}]"),
                    format!("at most {MAX_LAYOUT_ROWS} tokens"),
                ));
            }
            let mut line = Vec::new();
            for (j, item) in row.iter().enumerate() {
                let at = format!("{p}[{i}][{j}]");
                let token = match item {
                    Value::String(name) => RowToken {
                        name: name.clone(),
                        ..RowToken::default()
                    },
                    Value::Table(s) => {
                        self.unknown(s, &at, &["token", "fg", "bold", "dim"]);
                        let fg = self.string(s, &at, "fg")?;
                        if let Some(fg) = fg.as_deref().filter(|c| !hex_colour(c)) {
                            return Err(self.bad(
                                format!("{at}.fg"),
                                format!("{fg:?} is not #RGB or #RRGGBB"),
                            ));
                        }
                        RowToken {
                            name: self.string(s, &at, "token")?.unwrap_or_default(),
                            fg,
                            bold: self.bool(s, &at, "bold")?,
                            dim: self.bool(s, &at, "dim")?,
                        }
                    }
                    other => {
                        return Err(self.bad(
                            at,
                            format!("expected a token name or table, got {}", describe(other)),
                        ));
                    }
                };
                // `$name` shows what a plugin reported under that name.
                if !token.name.starts_with('$') && !tokens.contains(&token.name.as_str()) {
                    return Err(self.bad(at, format!("no token {:?}", token.name)));
                }
                line.push(token);
            }
            out.push(line);
        }
        Ok(out)
    }

    /// Warns that the entry at `prefix` is left out, and why.
    pub(crate) fn left_out<T>(&mut self, prefix: &str, why: &str) -> Option<T> {
        self.warnings.push(format!("{prefix}: {why}; left out"));
        None
    }

    pub(crate) fn sound(&mut self, t: &Table) -> Result<SoundConfig, ConfigError> {
        let p = "ui.sound";
        self.unknown(t, p, &["agents"]);
        let mut sound = SoundConfig::default();
        set(&mut sound.enabled, self.bool(t, p, "enabled")?);
        set(&mut sound.chimes, self.bool(t, p, "chimes")?);
        let folder = self.path.parent().unwrap_or(Path::new(""));
        for (name, slot) in [
            ("path", &mut sound.path),
            ("done_path", &mut sound.done_path),
            ("request_path", &mut sound.request_path),
        ] {
            *slot =
                self.string(t, p, name)?
                    .filter(|s| !s.is_empty())
                    .map(|s| match Path::new(&s) {
                        given if given.is_absolute() || given.starts_with("~") => {
                            given.to_path_buf()
                        }
                        given => folder.join(given),
                    });
        }
        if let Some(agents) = self.table(t, p, "agents")? {
            let options = [
                ("default", AgentSound::Default),
                ("on", AgentSound::On),
                ("off", AgentSound::Off),
            ];
            for name in agents.keys() {
                if let Some(choice) = self.choice(agents, "ui.sound.agents", name, &options)? {
                    sound.agents.insert(name.clone(), choice);
                }
            }
        }
        Ok(sound)
    }

    pub(crate) fn theme(&mut self, root: &Table) -> Result<ThemeConfig, ConfigError> {
        let mut theme = ThemeConfig::default();
        let Some(t) = self.table(root, "", "theme")? else {
            return Ok(theme);
        };
        let p = "theme";
        self.unknown(t, p, &["custom"]);
        for (name, slot) in [
            ("name", &mut theme.name),
            ("dark_name", &mut theme.dark_name),
            ("light_name", &mut theme.light_name),
        ] {
            *slot = self.string(t, p, name)?;
            if let Some(value) = slot.as_deref()
                && canonical_theme(value).is_none()
                && !(name == "name" && theme_file(self.path, value).is_some_and(|f| f.is_file()))
            {
                self.warnings.push(format!(
                    "theme.{name}: no theme {value:?}; the built-in themes are {}",
                    THEME_NAMES.join(", ")
                ));
            }
        }
        set(&mut theme.auto_switch, self.bool(t, p, "auto_switch")?);
        if let Some(custom) = self.table(t, p, "custom")? {
            theme.custom = self.colours(custom, "theme.custom", true)?;
            if let Some(dark) = self.table(custom, "theme.custom", "dark")? {
                theme.custom_dark = self.colours(dark, "theme.custom.dark", false)?;
            }
            if let Some(light) = self.table(custom, "theme.custom", "light")? {
                theme.custom_light = self.colours(light, "theme.custom.light", false)?;
            }
        }
        if let Some(file) = theme
            .name
            .as_deref()
            .and_then(|name| theme_file(self.path, name))
            .filter(|file| file.is_file())
        {
            self.theme_file(&file, &mut theme);
        }
        Ok(theme)
    }

    /// Lays a theme file under `[theme.custom]`. A broken one is a warning,
    /// so the window still starts, in its base theme's colours.
    fn theme_file(&mut self, file: &Path, theme: &mut ThemeConfig) {
        let shown = file.display().to_string();
        let read = std::fs::read_to_string(file)
            .map_err(|source| ConfigError::Read {
                path: file.to_path_buf(),
                source,
            })
            .and_then(|text| toml_table(&text, file));
        let mut table = match read {
            Ok(table) => table,
            Err(e) => {
                self.warnings.push(e.to_string());
                theme.base = Some("catppuccin");
                return;
            }
        };
        let base = table.remove("base");
        let named = base.as_ref().and_then(Value::as_str);
        theme.base = Some(named.and_then(canonical_theme).unwrap_or("catppuccin"));
        if base.is_some() && named.and_then(canonical_theme).is_none() {
            self.warnings.push(format!(
                "{shown}: base is not a built-in theme; the themes are {}",
                THEME_NAMES.join(", ")
            ));
        }
        match self.colours(&table, &shown, false) {
            Ok(colours) => {
                for (role, colour) in colours {
                    theme.custom.entry(role).or_insert(colour);
                }
            }
            Err(e) => self.warnings.push(e.to_string()),
        }
    }

    /// Colours by palette role; `modes` allows the `dark` and `light`
    /// tables beside them.
    pub(crate) fn colours(
        &mut self,
        t: &Table,
        prefix: &str,
        modes: bool,
    ) -> Result<BTreeMap<String, String>, ConfigError> {
        let mut known: Vec<&str> = ROLES.to_vec();
        if modes {
            known.extend(["dark", "light"]);
        }
        self.unknown(t, prefix, &known);
        let mut out = BTreeMap::new();
        for role in ROLES {
            if let Some(colour) = self.string(t, prefix, role)? {
                out.insert(role.to_owned(), colour);
            }
        }
        Ok(out)
    }

    pub(crate) fn modifier(&self, text: &str) -> Result<Option<Mods>, ConfigError> {
        let key = "ui.right_click_passthrough_modifier".to_owned();
        if matches!(text.trim(), "" | "off" | "none" | "disabled") {
            return Ok(None);
        }
        let mut mods = Mods::NONE;
        for part in text.split('+').map(str::trim) {
            mods = mods
                | match part.to_ascii_lowercase().as_str() {
                    "shift" => Mods::SHIFT,
                    "ctrl" | "control" => Mods::CTRL,
                    "alt" | "option" | "meta" => Mods::ALT,
                    "cmd" | "command" | "super" => Mods::SUPER,
                    _ => {
                        return Err(self.bad(
                            key,
                            format!(
                                "{part:?} is not a modifier; use shift, ctrl, alt, or cmd, joined with +"
                            ),
                        ));
                    }
                };
        }
        Ok(Some(mods))
    }

    pub(crate) fn toast(&mut self, t: &Table) -> Result<ToastConfig, ConfigError> {
        let p = "ui.toast";
        self.unknown(t, p, &["clipboard"]);
        if t.contains_key("clipboard") {
            self.warnings
                .push(format!("{}: not used by Termada", dotted(p, "clipboard")));
        }
        let mut toast = ToastConfig::default();
        if let Some(seconds) = self.number::<u64>(t, p, "delay_seconds", 0)? {
            if seconds > MAX_DELAY_SECONDS {
                return Err(self.bad(
                    dotted(p, "delay_seconds"),
                    format!("{seconds} is more than {MAX_DELAY_SECONDS}"),
                ));
            }
            toast.delay_seconds = seconds;
        }
        set(
            &mut toast.delivery,
            self.choice(t, p, "delivery", ToastDelivery::NAMES)?,
        );
        if let Some(seconds) = self.number::<u64>(t, p, "command_after_seconds", 0)? {
            if seconds > MAX_DELAY_SECONDS {
                return Err(self.bad(
                    dotted(p, "command_after_seconds"),
                    format!("{seconds} is more than {MAX_DELAY_SECONDS}"),
                ));
            }
            toast.command_after_seconds = seconds;
        }
        toast.command = self
            .string(t, p, "command")?
            .filter(|c| !c.trim().is_empty());
        if let Some(text) = self.string(t, p, "quiet_hours")? {
            toast.quiet_hours = Some(quiet_hours(&text).ok_or_else(|| {
                self.bad(
                    "ui.toast.quiet_hours".into(),
                    format!("expected \"HH:MM-HH:MM\", got {text:?}"),
                )
            })?);
        }
        set(
            &mut toast.muted_workspaces,
            self.strings(t, p, "muted_workspaces")?,
        );
        Ok(toast)
    }
}
