//! Reads the remaining sections, one method each.

use super::*;

impl Reader<'_> {
    pub(crate) fn terminal(&mut self, root: &Table) -> Result<TerminalConfig, ConfigError> {
        let mut term = TerminalConfig::default();
        let Some(t) = self.table(root, "", "terminal")? else {
            return Ok(term);
        };
        let p = "terminal";
        self.unknown(t, p, &[]);
        set(&mut term.kitty_graphics, self.bool(t, p, "kitty_graphics")?);
        set(&mut term.track_cli_prs, self.bool(t, p, "track_cli_prs")?);
        set(&mut term.default_shell, self.string(t, p, "default_shell")?);
        set(
            &mut term.shell_mode,
            self.choice(t, p, "shell_mode", ShellMode::NAMES)?,
        );
        if let Some(text) = self.string(t, p, "new_cwd")? {
            term.new_cwd = match text.as_str() {
                "follow" => NewCwd::Follow,
                "home" => NewCwd::Home,
                "current" => NewCwd::Current,
                path if path.starts_with('/') || path.starts_with('~') => {
                    NewCwd::Path(PathBuf::from(path))
                }
                other => {
                    return Err(self.bad(
                        "terminal.new_cwd".into(),
                        format!(
                            "expected \"follow\", \"home\", \"current\", or a folder starting with / or ~, got {other:?}"
                        ),
                    ));
                }
            };
        }
        Ok(term)
    }

    pub(crate) fn advanced(&mut self, root: &Table) -> Result<AdvancedConfig, ConfigError> {
        let mut adv = AdvancedConfig::default();
        let Some(t) = self.table(root, "", "advanced")? else {
            return Ok(adv);
        };
        self.unknown(t, "advanced", &["scrollback_lines"]);
        set(
            &mut adv.saved_output_lines,
            self.number(t, "advanced", "saved_output_lines", 0)?,
        );
        // Herdr reads the old name `scrollback_lines` as bytes too.
        for name in ["scrollback_lines", "scrollback_limit_bytes"] {
            set(
                &mut adv.scrollback_limit_bytes,
                self.number(t, "advanced", name, 0)?,
            );
        }
        Ok(adv)
    }

    pub(crate) fn machines(
        &mut self,
        root: &Table,
    ) -> Result<BTreeMap<String, MachineConfig>, ConfigError> {
        let mut machines = BTreeMap::new();
        let Some(t) = self.table(root, "", "machines")? else {
            return Ok(machines);
        };
        for host in t.keys() {
            let Some(entry) = self.table(t, "machines", host)? else {
                continue;
            };
            let prefix = format!("machines.{host}");
            self.unknown(entry, &prefix, &["termada"]);
            let termada = self
                .string(entry, &prefix, "termada")?
                .filter(|c| !c.trim().is_empty());
            machines.insert(host.clone(), MachineConfig { termada });
        }
        Ok(machines)
    }

    pub(crate) fn projects(
        &mut self,
        root: &Table,
    ) -> Result<BTreeMap<PathBuf, ProjectConfig>, ConfigError> {
        let mut projects = BTreeMap::new();
        let Some(t) = self.table(root, "", "projects")? else {
            return Ok(projects);
        };
        for folder in t.keys() {
            let Some(entry) = self.table(t, "projects", folder)? else {
                continue;
            };
            let prefix = format!("projects.\"{folder}\"");
            if !(folder.starts_with('/') || folder.starts_with('~')) {
                return Err(self.bad(prefix, "expected a folder starting with / or ~".to_owned()));
            }
            self.unknown(entry, &prefix, &["setup", "actions"]);
            let setup = self
                .string(entry, &prefix, "setup")?
                .filter(|c| !c.trim().is_empty());
            let actions = self.actions(entry, &prefix)?;
            projects.insert(PathBuf::from(folder), ProjectConfig { setup, actions });
        }
        Ok(projects)
    }

    pub(crate) fn actions(
        &mut self,
        entry: &Table,
        prefix: &str,
    ) -> Result<Vec<ProjectAction>, ConfigError> {
        let key = format!("{prefix}.actions");
        let tables = match entry.get("actions") {
            None => return Ok(Vec::new()),
            Some(Value::Array(items)) => items,
            Some(other) => {
                let why = format!("expected [[{key}]] tables, got {}", describe(other));
                return Err(self.bad(key, why));
            }
        };
        let mut actions = Vec::new();
        for (i, item) in tables.iter().enumerate() {
            let prefix = format!("{key}[{i}]");
            let Value::Table(a) = item else {
                return Err(self.bad(prefix, format!("expected a table, got {}", describe(item))));
            };
            self.unknown(a, &prefix, &["name", "command", "type", "width", "height"]);
            actions.push(ProjectAction {
                name: self.required(a, &prefix, "name")?,
                command: self.required(a, &prefix, "command")?,
                kind: self.command_kind(a, &prefix, CommandKind::Pane)?,
            });
        }
        Ok(actions)
    }

    pub(crate) fn link(&mut self, root: &Table) -> Result<LinkConfig, ConfigError> {
        let mut link = LinkConfig::default();
        let Some(t) = self.table(root, "", "link")? else {
            return Ok(link);
        };
        self.unknown(t, "link", &[]);
        if let Some(enabled) = self.bool(t, "link", "enabled")? {
            link.enabled = enabled;
        }
        if let Some(port) = self.number(t, "link", "port", 0)? {
            link.port = port;
        }
        if let Some(listen) = self.choice(t, "link", "listen", Listen::NAMES)? {
            link.listen = listen;
        }
        Ok(link)
    }

    pub(crate) fn client(&mut self, root: &Table) -> Result<ClientConfig, ConfigError> {
        let mut client = ClientConfig::default();
        let Some(t) = self.table(root, "", "client")? else {
            return Ok(client);
        };
        self.unknown(t, "client", &[]);
        // A string is split on spaces; a list keeps a path with spaces whole.
        let command = match t.get("terminal_command") {
            Some(Value::String(s)) => Some(s.split_whitespace().map(str::to_owned).collect()),
            _ => self.strings(t, "client", "terminal_command")?,
        };
        if let Some(command) = command.filter(|c: &Vec<String>| !c.is_empty()) {
            client.terminal_command = command;
        }
        Ok(client)
    }

    pub(crate) fn agents(&mut self, root: &Table) -> Result<AgentsConfig, ConfigError> {
        let Some(t) = self.table(root, "", "agents")? else {
            return Ok(AgentsConfig::default());
        };
        self.unknown(t, "agents", &["catalog"]);
        Ok(AgentsConfig {
            catalog: match self.string(t, "agents", "catalog")? {
                Some(off) if off.is_empty() => Some(off),
                _ => self.url(t, "agents", "catalog")?,
            },
            catalog_key: self.public_key(t, "agents", "catalog_key")?,
        })
    }

    pub(crate) fn naming(&mut self, root: &Table) -> Result<NamingConfig, ConfigError> {
        let Some(t) = self.table(root, "", "naming")? else {
            return Ok(NamingConfig::default());
        };
        self.unknown(t, "naming", &[]);
        let namer = match self.string(t, "naming", "model")?.as_deref().map(str::trim) {
            None | Some("" | "auto") => Namer::Auto,
            Some("off") => Namer::Off,
            Some(chosen) => {
                let (agent, model) = chosen
                    .split_once(':')
                    .map_or((chosen, None), |(a, m)| (a, Some(m.trim())));
                if agent.trim().is_empty() || model.is_some_and(str::is_empty) {
                    return Err(self.bad(
                        "naming.model".into(),
                        format!("expected auto, off, an agent or agent:model, got {chosen:?}"),
                    ));
                }
                Namer::Agent {
                    agent: agent.trim().to_owned(),
                    model: model.map(str::to_owned),
                }
            }
        };
        Ok(NamingConfig {
            namer,
            instructions: self
                .string(t, "naming", "instructions")?
                .filter(|s| !s.trim().is_empty()),
        })
    }

    pub(crate) fn update(&mut self, root: &Table) -> Result<UpdateConfig, ConfigError> {
        let Some(t) = self.table(root, "", "update")? else {
            return Ok(UpdateConfig::default());
        };
        let p = "update";
        self.unknown(t, p, &["channel"]);
        // Termada publishes one release feed; `feed` names another.
        if let Some(channel) = self.string(t, p, "channel")?
            && channel != "stable"
        {
            self.warnings.push(format!(
                "update.channel: Termada has no {channel:?} channel; [update] feed names another release feed"
            ));
        }
        let mut update = UpdateConfig {
            feed: self.url(t, p, "feed")?,
            key: self.public_key(t, p, "key")?,
            ..UpdateConfig::default()
        };
        set(&mut update.version_check, self.bool(t, p, "version_check")?);
        set(
            &mut update.manifest_check,
            self.bool(t, p, "manifest_check")?,
        );
        Ok(update)
    }

    pub(crate) fn server(&mut self, root: &Table) -> Result<ServerConfig, ConfigError> {
        let mut server = ServerConfig::default();
        let Some(t) = self.table(root, "", "server")? else {
            return Ok(server);
        };
        let p = "server";
        // `allow_unelevated_clients` is a Windows setting; Herdr ignores it
        // elsewhere too.
        self.unknown(t, p, &["allow_unelevated_clients"]);
        set(
            &mut server.headless_cols,
            self.number(t, p, "headless_cols", 2)?,
        );
        set(
            &mut server.headless_rows,
            self.number(t, p, "headless_rows", 1)?,
        );
        Ok(server)
    }

    pub(crate) fn remote(&mut self, root: &Table) -> Result<RemoteConfig, ConfigError> {
        let mut remote = RemoteConfig::default();
        let Some(t) = self.table(root, "", "remote")? else {
            return Ok(remote);
        };
        self.unknown(t, "remote", &[]);
        set(
            &mut remote.manage_ssh_config,
            self.bool(t, "remote", "manage_ssh_config")?,
        );
        Ok(remote)
    }

    pub(crate) fn session(&mut self, root: &Table) -> Result<SessionConfig, ConfigError> {
        let mut session = SessionConfig::default();
        let Some(t) = self.table(root, "", "session")? else {
            return Ok(session);
        };
        let p = "session";
        self.unknown(t, p, &[]);
        let agents = "resume_agents_on_restore";
        set(
            &mut session.resume_agents_on_restore,
            match t.get(agents) {
                Some(Value::Boolean(true)) => Some(AgentRestore::Auto),
                Some(Value::Boolean(false)) => Some(AgentRestore::Shell),
                _ => self.choice(t, p, agents, AgentRestore::NAMES)?,
            },
        );
        set(
            &mut session.resume_programs_on_restore,
            self.bool(t, p, "resume_programs_on_restore")?,
        );
        set(
            &mut session.startup_per_agent_delay_ms,
            self.number(t, p, "startup_per_agent_delay_ms", 0)?,
        );
        set(
            &mut session.sleep_after_minutes,
            self.number(t, p, "sleep_after_minutes", 0)?,
        );
        Ok(session)
    }

    pub(crate) fn worktrees(&mut self, root: &Table) -> Result<WorktreesConfig, ConfigError> {
        let mut wt = WorktreesConfig::default();
        let Some(t) = self.table(root, "", "worktrees")? else {
            return Ok(wt);
        };
        self.unknown(t, "worktrees", &[]);
        match self.string(t, "worktrees", "directory")? {
            Some(dir) if dir.starts_with('/') || dir.starts_with('~') => {
                wt.directory = PathBuf::from(dir);
            }
            Some(other) => {
                return Err(self.bad(
                    "worktrees.directory".into(),
                    format!("expected a folder starting with / or ~, got {other:?}"),
                ));
            }
            None => {}
        }
        set(&mut wt.copy, self.strings(t, "worktrees", "copy")?);
        Ok(wt)
    }

    pub(crate) fn review(&mut self, root: &Table) -> Result<ReviewConfig, ConfigError> {
        let mut review = ReviewConfig::default();
        let Some(t) = self.table(root, "", "review")? else {
            return Ok(review);
        };
        self.unknown(t, "review", &["bases"]);
        set(
            &mut review.checkpoint_days,
            self.number(t, "review", "checkpoint_days", 1)?,
        );
        set(
            &mut review.checkpoint_max_mb,
            self.number(t, "review", "checkpoint_max_mb", 1)?,
        );
        let Some(bases) = self.table(t, "review", "bases")? else {
            return Ok(review);
        };
        for (folder, base) in bases {
            let Value::String(base) = base else {
                return Err(self.bad(
                    "review.bases".into(),
                    format!(
                        "expected a branch name for {folder:?}, got {}",
                        describe(base)
                    ),
                ));
            };
            if !folder.starts_with('/') && !folder.starts_with('~') {
                return Err(self.bad(
                    "review.bases".into(),
                    format!("expected a folder starting with / or ~, got {folder:?}"),
                ));
            }
            review.bases.insert(PathBuf::from(folder), base.clone());
        }
        Ok(review)
    }
}
