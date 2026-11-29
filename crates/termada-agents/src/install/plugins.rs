//! Agents that load a plugin file instead of running hook commands.

use super::*;

/// Installs a plugin: its files in the plugin folder, and its name in the
/// agent's list of enabled plugins when it keeps one.
pub(super) fn install_plugin(
    target: &Target,
    settings: &Path,
    (files, enable_in): PluginFiles,
    created_dirs: Vec<PathBuf>,
) -> Result<InstallRecord, InstallError> {
    let folder = settings.parent().unwrap_or_else(|| Path::new("."));
    let config = enable_file(target, settings, enable_in);
    let enabled = match &config {
        Some(path) => {
            let (text, created) = match fs::read_to_string(path) {
                Ok(text) => (text, false),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (String::new(), true),
                Err(e) => return Err(io_err("read", path)(e)),
            };
            let updated = hermes_config::enable(&text).map_err(|reason| shape_err(path, reason))?;
            Some((path.clone(), text, updated, created))
        }
        None => None,
    };
    for dir in &created_dirs {
        fs::create_dir(dir).map_err(io_err("create", dir))?;
    }
    for (name, text) in files {
        write_if_changed(&folder.join(name), &plugin_text(target, text))?;
    }
    let mut created_settings = false;
    if let Some((path, text, updated, created)) = enabled {
        if updated != text {
            write_atomic(&path, &updated)?;
        }
        created_settings = created;
    }
    Ok(InstallRecord {
        agent: target.agent.to_owned(),
        settings: settings.to_path_buf(),
        script: settings.to_path_buf(),
        created_settings,
        created_hooks: false,
        created_dirs,
        hooks: Vec::new(),
        features: None,
        created_files: Vec::new(),
        hooks_line: None,
        mcp: None,
    })
}

/// Removes a plugin's files and folders, and its name from the enabled
/// list; a YAML file install created and that is now empty is deleted.
pub(super) fn remove_plugin(
    target: &Target,
    record: &InstallRecord,
    (files, enable_in): PluginFiles,
) -> Result<(), InstallError> {
    let folder = record.settings.parent().unwrap_or_else(|| Path::new("."));
    for (name, _) in files {
        let path = folder.join(name);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err("remove", &path)(e)),
        }
    }
    if let Some(path) = enable_file(target, &record.settings, enable_in) {
        match fs::read_to_string(&path) {
            Ok(text) => {
                let rest = hermes_config::disable(&text);
                if record.created_settings && rest.trim().is_empty() {
                    fs::remove_file(&path).map_err(io_err("remove", &path))?;
                } else if rest != text {
                    write_atomic(&path, &rest)?;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err("read", &path)(e)),
        }
    }
    for dir in record.created_dirs.iter().rev() {
        let _ = fs::remove_dir(dir);
    }
    Ok(())
}

/// OpenCode's TUI configs, the one install creates first.
pub(super) const OPENCODE_TUI_CONFIGS: [&str; 2] = ["tui.jsonc", "tui.json"];

/// Installs OpenCode's plugins: the files, the TUI plugin in a TUI config's
/// `plugin` list (unless one names it already), and the OpenCode 2 plugin
/// in `cli.json`. OpenCode moves `tui.json` and its state's `kv.json` into
/// `cli.json` only while `cli.json` is missing, so a missing one is left
/// for OpenCode to create while those exist.
pub(super) fn install_opencode(
    target: &Target,
    settings: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
    mut created_dirs: Vec<PathBuf>,
) -> Result<InstallRecord, InstallError> {
    let home = agent_home(target, settings).unwrap_or_else(|| Path::new("."));
    let mut edits = Vec::new();
    let named = OPENCODE_TUI_CONFIGS.iter().any(|name| {
        fs::read_to_string(home.join(name))
            .is_ok_and(|t| opencode_config::has_plugin(&t, "plugin", opencode_config::TUI_SPEC))
    });
    if !named {
        edits.push((
            home.join(OPENCODE_TUI_CONFIGS[0]),
            "plugin",
            opencode_config::TUI_SPEC,
        ));
    }
    let cli = home.join("cli.json");
    let migrating = home.join("tui.json").is_file()
        || opencode_state_dir(env).is_some_and(|d| d.join("kv.json").is_file());
    if cli.is_file() || !migrating {
        edits.push((cli, "plugins", opencode_config::CLI_SPEC));
    }
    let mut writes = Vec::new();
    let mut created_files = Vec::new();
    for (path, key, spec) in edits {
        let (text, created) = match fs::read_to_string(&path) {
            Ok(text) => (text, false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (EMPTY.to_owned(), true),
            Err(e) => return Err(io_err("read", &path)(e)),
        };
        let updated = opencode_config::with_plugin(&text, key, spec)
            .map_err(|reason| shape_err(&path, reason))?;
        if created {
            created_files.push(path.clone());
        }
        if updated != text || created {
            writes.push((path, updated));
        }
    }
    for (name, _) in &OPENCODE_FILES[1..] {
        for dir in missing_dirs(home.join(name).parent())? {
            if !created_dirs.contains(&dir) {
                created_dirs.push(dir);
            }
        }
    }
    for dir in &created_dirs {
        fs::create_dir(dir).map_err(io_err("create", dir))?;
    }
    for (name, text) in OPENCODE_FILES {
        write_if_changed(&home.join(name), &plugin_text(target, text))?;
    }
    for (path, text) in writes {
        write_atomic(&path, &text)?;
    }
    Ok(InstallRecord {
        agent: target.agent.to_owned(),
        settings: settings.to_path_buf(),
        script: settings.to_path_buf(),
        created_settings: false,
        created_hooks: false,
        created_dirs,
        hooks: Vec::new(),
        features: None,
        created_files,
        hooks_line: None,
        mcp: None,
    })
}

/// OpenCode's state folder: `$XDG_STATE_HOME/opencode`, else
/// `~/.local/state/opencode`.
pub(super) fn opencode_state_dir(env: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let var = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    match var("XDG_STATE_HOME") {
        Some(dir) => Some(dir.join("opencode")),
        None => Some(var("HOME")?.join(".local/state/opencode")),
    }
}

/// Removes OpenCode's plugin files, Termada's entries in every config list,
/// the config files install created once they hold nothing else, and the
/// folders it created.
pub(super) fn remove_opencode(target: &Target, record: &InstallRecord) -> Result<(), InstallError> {
    let home = agent_home(target, &record.settings).unwrap_or_else(|| Path::new("."));
    for (name, _) in OPENCODE_FILES {
        let path = home.join(name);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err("remove", &path)(e)),
        }
    }
    let lists = OPENCODE_TUI_CONFIGS
        .map(|name| (name, "plugin", opencode_config::TUI_SPEC))
        .into_iter()
        .chain([("cli.json", "plugins", opencode_config::CLI_SPEC)]);
    for (name, key, spec) in lists {
        let path = home.join(name);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(io_err("read", &path)(e)),
        };
        let rest = opencode_config::without_plugin(&text, key, spec)
            .map_err(|reason| shape_err(&path, reason))?;
        if record.created_files.contains(&path) && same_json(&parse(&rest, &path)?, EMPTY) {
            fs::remove_file(&path).map_err(io_err("remove", &path))?;
        } else if rest != text {
            write_atomic(&path, &rest)?;
        }
    }
    // The OpenCode 2 plugin's folder is Termada's own, so it goes once
    // empty even without a record; shared folders only when Termada made
    // them.
    let _ = fs::remove_dir(home.join(opencode_config::CLI_SPEC));
    for dir in record.created_dirs.iter().rev() {
        let _ = fs::remove_dir(dir);
    }
    Ok(())
}
