//! Termada's config file: `[keys]`, `[[keys.command]]`, `[ui]`,
//! `[ui.toast]`, `[ui.sound]`, `[terminal]`, and `[advanced]`. Keys Termada
//! does not use are listed as warnings and never stop it from starting; a
//! used key with a bad value is an error that names the key.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use termada_proto::{Mods, StatusItem};

pub use termada_proto::PopupSize;
use toml::{Table, Value};

mod archive;
pub mod catalog;
mod edit;
mod layout;
mod read;
mod theme;
mod ui;

pub use archive::{ArchiveConfig, ArchiveRule, StoreConfig, StoreKind};
pub use edit::{Change, add_store, change, remove_store, save, set_reload_on_change};
pub use layout::{
    Arrangement, BUILT_IN_LAYOUT, DEFAULT_LAYOUT, Dock, LayoutChoice, NamedLayout, Node, Side,
    WindowLayout, layout_choice_path, layout_path, load_layout, load_layout_choice, parse_arrange,
    parse_layout, save_layout_choice,
};
pub(crate) use read::{Reader, describe, toml_table};
pub use read::{load, parse};
pub use theme::{
    ROLES, THEME_NAMES, ThemeConfig, canonical_theme, theme_file, theme_files, theme_siblings,
};
pub use ui::*;

/// A setting whose value is one of a few names. The reader takes every
/// name in [`Named::NAMES`]; the first one for a value is the one written.
pub trait Named: Copy + PartialEq + 'static {
    /// Each name and what it means.
    const NAMES: &'static [(&'static str, Self)];

    /// The name written for this value.
    fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|(_, v)| *v == self)
            .map_or("", |(n, _)| n)
    }
}

/// Where the config file lives: `$TERMADA_HOME/config.toml`, else
/// `$XDG_CONFIG_HOME/termada/config.toml`, else
/// `~/.config/termada/config.toml`.
pub fn config_path() -> Option<PathBuf> {
    config_path_from(|name| std::env::var_os(name).filter(|v| !v.is_empty()))
}

/// [`config_path`] with the environment passed in.
pub fn config_path_from(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(home) = env("TERMADA_HOME") {
        return Some(PathBuf::from(home).join("config.toml"));
    }
    let base = env("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("termada").join("config.toml"))
}

/// Termada's folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    /// Durable data: the database.
    pub data: PathBuf,
    /// Sockets and the daemon lock.
    pub runtime: PathBuf,
    /// Log files.
    pub logs: PathBuf,
    /// Small state that is not the record, such as the last boot ID.
    pub state: PathBuf,
}

impl Dirs {
    /// Every folder under `home`.
    pub fn under(home: &Path) -> Self {
        Self {
            data: home.join("data"),
            runtime: home.join("run"),
            logs: home.join("logs"),
            state: home.join("state"),
        }
    }
}

/// The variable naming the session this process belongs to.
pub const SESSION_VAR: &str = "TERMADA_SESSION";

/// Whether `name` can name a session or role, and so a folder or file: a
/// lower-case letter, then up to 23 lower-case letters, digits, `-` or `_`.
pub fn plain_name(name: &str) -> bool {
    name.len() <= 24
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Termada's folders for the session in [`SESSION_VAR`]; `None` without a
/// home folder or with a name [`plain_name`] refuses.
pub fn dirs() -> Option<Dirs> {
    match std::env::var(SESSION_VAR).ok().filter(|n| !n.is_empty()) {
        Some(name) => plain_name(&name).then(|| dirs_in(Some(&name))).flatten(),
        None => dirs_in(None),
    }
}

/// Termada's folders for `session`: all under `TERMADA_HOME` when it is
/// set, else the XDG data and state folders.
pub fn dirs_in(session: Option<&str>) -> Option<Dirs> {
    let base = base_dirs()?;
    Some(match session {
        None => base,
        Some(name) => {
            let state = base.state.join("sessions").join(name);
            Dirs {
                data: base.data.join("sessions").join(name),
                runtime: state.join("run"),
                logs: state.join("logs"),
                state,
            }
        }
    })
}

fn base_dirs() -> Option<Dirs> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(home) = var("TERMADA_HOME") {
        return Some(Dirs::under(&home));
    }
    let home = var("HOME")?;
    let (data, state) = match var("LOCALAPPDATA").filter(|_| cfg!(windows)) {
        Some(local) => (local.join("termada/data"), local.join("termada/state")),
        None => (
            var("XDG_DATA_HOME")
                .unwrap_or_else(|| home.join(".local/share"))
                .join("termada"),
            var("XDG_STATE_HOME")
                .unwrap_or_else(|| home.join(".local/state"))
                .join("termada"),
        ),
    };
    Some(Dirs {
        data,
        // Not $XDG_RUNTIME_DIR: systemd deletes it at the last logout
        // while keepers keep running.
        runtime: state.join("run"),
        logs: state.join("logs"),
        state,
    })
}

/// This machine's short host name, or `localhost`.
pub fn host_name() -> String {
    #[cfg(windows)]
    if let Some(name) = termada_support::process::node_name().filter(|n| !n.is_empty()) {
        return name;
    }
    std::process::Command::new("hostname")
        .arg("-s")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "localhost".into())
}

/// Where a window writes the shot asked for as `id`.
pub fn shot_path(id: &str) -> Option<PathBuf> {
    id.chars()
        .all(|c| c.is_ascii_alphanumeric())
        .then(|| dirs().map(|d| d.state.join("shots").join(format!("{id}.txt"))))
        .flatten()
}

/// The folder of agent manifest overrides, beside the config file.
pub fn manifests_dir() -> Option<PathBuf> {
    config_path()?.parent().map(|d| d.join("manifests"))
}

/// The folder of each plugin's own config folder, beside the config file.
pub fn plugins_config_dir() -> Option<PathBuf> {
    config_path()?.parent().map(|d| d.join("plugins"))
}

/// Where the settings in use are read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// Termada's own file; while it does not exist, the defaults.
    Termada(PathBuf),
}

impl Source {
    /// The file read.
    pub fn file(&self) -> &Path {
        match self {
            Self::Termada(path) => path,
        }
    }

    /// Where Termada's own file is, or would go.
    pub fn termada(&self) -> &Path {
        match self {
            Self::Termada(path) => path,
        }
    }
}

/// Where the settings come from now: Termada's file (or the defaults when absent).
pub fn source() -> Option<Source> {
    source_from(|name| std::env::var_os(name).filter(|v| !v.is_empty()))
}

/// [`source`] with the environment passed in.
pub fn source_from(env: impl Fn(&str) -> Option<OsString>) -> Option<Source> {
    Some(Source::Termada(config_path_from(&env)?))
}

/// Loads the settings from `source`.
pub fn load_source(source: &Source) -> Result<Loaded, ConfigError> {
    match source {
        Source::Termada(path) => load(path),
    }
}

/// The settings in use, from [`source`]; the defaults when no folder is
/// known. A file that cannot be used is an error.
pub fn current() -> Result<Loaded, ConfigError> {
    source().map_or_else(|| Ok(Loaded::default()), |s| load_source(&s))
}

/// The `[update]` settings in use, read apart from the rest of the file,
/// so a key elsewhere that this build cannot use does not stop the update
/// that may accept it.
pub fn update_settings() -> Result<UpdateConfig, ConfigError> {
    let Some(source) = source() else {
        return Ok(UpdateConfig::default());
    };
    let Source::Termada(path) = &source;
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(UpdateConfig::default());
        }
        Err(source) => {
            return Err(ConfigError::Read {
                path: path.clone(),
                source,
            });
        }
    };
    Reader {
        path,
        warnings: Vec::new(),
    }
    .update(&toml_table(&text, path)?)
}

/// Writes `text` as a new config file at `path`, readable by this user
/// only. A file there already, even one made meanwhile, stays as it is;
/// gives whether it wrote.
pub fn write_new(path: &Path, text: &str) -> Result<bool, ConfigError> {
    let failed = |source| ConfigError::Write {
        path: path.to_path_buf(),
        source,
    };
    // Written beside it, then linked into place: linking fails rather than
    // replace a file made meanwhile.
    let partial = path.with_extension("toml.new");
    save(&partial, text).map_err(failed)?;
    let linked = std::fs::hard_link(&partial, path);
    let _ = std::fs::remove_file(&partial);
    match linked {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(failed(e)),
    }
}

/// A loaded config and what in it was not used.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Loaded {
    /// The settings.
    pub config: Config,
    /// Keys and sections Termada ignored, one line each.
    pub warnings: Vec<String>,
}

/// Every setting Termada reads.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Config {
    /// `[keys]`.
    pub keys: KeysConfig,
    /// `[ui]`.
    pub ui: UiConfig,
    /// `[terminal]`.
    pub terminal: TerminalConfig,
    /// `[advanced]`.
    pub advanced: AdvancedConfig,
    /// `[worktrees]`.
    pub worktrees: WorktreesConfig,
    /// `[review]`.
    pub review: ReviewConfig,
    /// `[archive]`.
    pub archive: ArchiveConfig,
    /// `[machines.<host>]`: how to reach other machines with
    /// `termada --remote <host>`.
    pub machines: BTreeMap<String, MachineConfig>,
    /// `[projects."<folder>"]`: each repository's own settings, by its
    /// main checkout's folder as written.
    pub projects: BTreeMap<PathBuf, ProjectConfig>,
    /// `[link]`.
    pub link: LinkConfig,
    /// `[client]`.
    pub client: ClientConfig,
    /// `[agents]`.
    pub agents: AgentsConfig,
    /// `[update]`.
    pub update: UpdateConfig,
    /// `[naming]`.
    pub naming: NamingConfig,
    /// `[theme]`.
    pub theme: ThemeConfig,
    /// `[server]`.
    pub server: ServerConfig,
    /// `[session]`.
    pub session: SessionConfig,
    /// `[remote]`.
    pub remote: RemoteConfig,
}

/// `[remote]`: ssh to other machines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteConfig {
    /// Add keepalives where the user's ssh config sets none; `false`
    /// leaves ssh to that config alone.
    pub manage_ssh_config: bool,
}

impl Default for RemoteConfig {
    fn default() -> Self {
        Self {
            manage_ssh_config: true,
        }
    }
}

/// `[server]`: the daemon with no window attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerConfig {
    /// Columns a new pane starts at, until a window gives it its size.
    pub headless_cols: u16,
    /// Rows a new pane starts at, until a window gives it its size.
    pub headless_rows: u16,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            headless_cols: 80,
            headless_rows: 24,
        }
    }
}

/// What becomes of each agent's pane after a reboot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRestore {
    /// Its agent resumes, one at a time.
    Auto,
    /// It waits until the user starts its agent again.
    OnDemand,
    /// It gets a login shell, and forgets the agent.
    Shell,
}

impl Named for AgentRestore {
    const NAMES: &'static [(&'static str, Self)] = &[
        ("auto", Self::Auto),
        ("on_demand", Self::OnDemand),
        ("shell", Self::Shell),
    ];
}

/// `[session]`: programs and agents when the daemon restores panes after a
/// reboot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionConfig {
    /// When each agent resumes its conversation. The file may also say
    /// `true` for `auto` and `false` for `shell`.
    pub resume_agents_on_restore: AgentRestore,
    /// Give panes a token for programs to report how they resume (OSC
    /// 7577), and resume them; `false` gives neither.
    pub resume_programs_on_restore: bool,
    /// Milliseconds between one agent's resume and the next; the first
    /// starts at once.
    pub startup_per_agent_delay_ms: u64,
    /// Minutes an agent may be idle, with its chat not on screen, before
    /// Termada ends it until its chat is resumed or messaged; 0 never does.
    pub sleep_after_minutes: u32,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            resume_agents_on_restore: AgentRestore::Auto,
            resume_programs_on_restore: true,
            startup_per_agent_delay_ms: 3_000,
            sleep_after_minutes: 0,
        }
    }
}

/// `[agents]`: where updated detection rules come from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentsConfig {
    /// The signed catalog's `index.toml`, an `https://` or `file://` URL;
    /// `None` for the published one, `""` to never check.
    pub catalog: Option<String>,
    /// The Ed25519 public key the catalog must be signed with, in hex;
    /// `None` for the published catalog's key.
    pub catalog_key: Option<String>,
}

/// `[naming]`: how Termada names chats.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamingConfig {
    /// Who names them.
    pub namer: Namer,
    /// What the user adds to the naming rules, in their own words.
    pub instructions: Option<String>,
}

/// Who names chats: `[naming] model`, written `auto`, `off`, an agent
/// (`claude`), or an agent and its model (`claude:haiku`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Namer {
    /// The first agent here that can be asked, with its own model.
    #[default]
    Auto,
    /// No agent: a chat keeps its first prompt as its name.
    Off,
    /// This agent, with this model or its own.
    Agent {
        /// The agent, by manifest ID.
        agent: String,
        /// The model, when not the agent's own.
        model: Option<String>,
    },
}

impl std::fmt::Display for Namer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auto => f.write_str("auto"),
            Self::Off => f.write_str("off"),
            Self::Agent { agent, model: None } => f.write_str(agent),
            Self::Agent {
                agent,
                model: Some(model),
            } => write!(f, "{agent}:{model}"),
        }
    }
}

/// `[update]`: where `termada update` looks for a new release, and what
/// the daemon checks for in the background.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateConfig {
    /// The release feed's `release.toml`, an `https://` or `file://` URL;
    /// `None` for the published one.
    pub feed: Option<String>,
    /// The Ed25519 public key the feed must be signed with, in hex; `None`
    /// for the release key.
    pub key: Option<String>,
    /// The daemon checks the feed for a newer release, which the window
    /// then names.
    pub version_check: bool,
    /// The daemon checks the agent catalog for newer detection rules.
    pub manifest_check: bool,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            feed: None,
            key: None,
            version_check: true,
            manifest_check: true,
        }
    }
}

/// `[client]`: this device's terminal client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    /// The command, before `termada attach --view <id>`, that opens a
    /// terminal window for `termada restore`.
    pub terminal_command: Vec<String>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        let command: &[&str] = if cfg!(target_os = "macos") {
            &["open", "-na", "Ghostty.app", "--args", "-e"]
        } else {
            &["ghostty", "-e"]
        };
        Self {
            terminal_command: command.iter().map(|&s| s.to_owned()).collect(),
        }
    }
}

/// `[link]`: Termada Link, QUIC from paired devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkConfig {
    /// Listen while a device is paired or an invitation is open (default on).
    pub enabled: bool,
    /// The UDP port (default 47610; 0 picks a free one).
    pub port: u16,
    /// Which networks may reach it.
    pub listen: Listen,
}

impl Default for LinkConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            port: 47610,
            listen: Listen::Tailnet,
        }
    }
}

/// `[link] listen`: the source addresses Termada Link answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listen {
    /// The tailnet (100.64.0.0/10 and fd7a:115c:a1e0::/48) and loopback.
    Tailnet,
    /// The tailnet, loopback, and private LAN ranges.
    Lan,
    /// Any address.
    All,
}

/// `[projects."<folder>"]`: one repository's settings, for its main
/// checkout and every worktree of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectConfig {
    /// A shell command run in each new worktree before it opens, such as
    /// installing dependencies, with `TERMADA_ROOT_PATH` set to the main
    /// checkout. When it fails the worktree does not open.
    pub setup: Option<String>,
    /// `[[projects."<folder>".actions]]`: commands the palette and the
    /// project's menu offer as "Run: `<name>`", in file order.
    pub actions: Vec<ProjectAction>,
}

/// One `[[projects."<folder>".actions]]` entry, such as a dev server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectAction {
    /// What the palette and menu call it.
    pub name: String,
    /// The shell command.
    pub command: String,
    /// Where it runs (TOML `type`): a pane beside the focused one by
    /// default.
    pub kind: CommandKind,
}

impl Config {
    /// The settings of the repository whose main checkout is `main`, the
    /// folder git names, matched against `[projects]` keys with `~`
    /// expanded and links followed.
    pub fn project(&self, main: &Path) -> Option<&ProjectConfig> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        self.projects.iter().find_map(|(key, project)| {
            let key = match &home {
                Some(home) => expand_home(key, home),
                None => key.clone(),
            };
            let key = termada_support::fs::canonical(&key).unwrap_or(key);
            (key == main).then_some(project)
        })
    }
}

/// `[machines.<host>]`: one machine reached over ssh.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MachineConfig {
    /// The command that runs `termada` there, such as
    /// `/opt/termada/bin/termada`; by default it is found on the `PATH` or
    /// in `~/.local/bin`.
    pub termada: Option<String>,
}

/// `[review]`: how review diffs are made and how long checkpoints stay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewConfig {
    /// `[review.bases]`: each repository folder, as written (absolute or
    /// starting with `~`), to the base its branch scope compares against.
    pub bases: BTreeMap<PathBuf, String>,
    /// Days a turn's checkpoints are kept.
    pub checkpoint_days: u32,
    /// Megabytes all checkpoints may take; the oldest go first past it.
    pub checkpoint_max_mb: u64,
}

impl Default for ReviewConfig {
    fn default() -> Self {
        Self {
            bases: BTreeMap::new(),
            checkpoint_days: 30,
            checkpoint_max_mb: 2048,
        }
    }
}

/// `[keys]`: the prefix, bindings by Herdr action name, and custom commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeysConfig {
    /// The prefix chord.
    pub prefix: String,
    /// Bindings by action name (`split_vertical`); empty unbinds it.
    pub bindings: BTreeMap<String, Vec<String>>,
    /// `[[keys.command]]` entries, in file order.
    pub command: Vec<CommandKeyConfig>,
}

impl Default for KeysConfig {
    fn default() -> Self {
        Self {
            prefix: "ctrl+b".into(),
            bindings: BTreeMap::new(),
            command: Vec::new(),
        }
    }
}

/// One `[[keys.command]]` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandKeyConfig {
    /// The key that runs it.
    pub key: String,
    /// The shell command.
    pub command: String,
    /// Where it runs (TOML `type`).
    pub kind: CommandKind,
    /// A name for the palette.
    pub description: Option<String>,
}

/// Where a custom command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    /// Detached in the background.
    Shell,
    /// In a pane beside the focused one, closed when it exits.
    Pane,
    /// In a pane floating over the panes, centred, closed when it exits.
    Popup {
        /// Its width, border included; half the panes' by default.
        width: Option<PopupSize>,
        /// Its height, border included; half the panes' by default.
        height: Option<PopupSize>,
    },
    /// The plugin action `command` names, as `plugin.action` or an action
    /// id only one plugin has.
    PluginAction,
}

/// `[terminal]`: how new panes start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalConfig {
    /// The shell; empty means `$SHELL`, then `/bin/sh`.
    pub default_shell: String,
    /// Whether the shell starts as a login shell.
    pub shell_mode: ShellMode,
    /// The folder new panes start in.
    pub new_cwd: NewCwd,
    /// Programs in panes may show images with the Kitty graphics
    /// protocol: new panes read them, and windows draw them where the
    /// terminal can.
    pub kitty_graphics: bool,
    /// Record pull requests created with `gh pr create` inside panes on the
    /// session that created them, via a transparent `gh` shim on `PATH`.
    pub track_cli_prs: bool,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            default_shell: String::new(),
            shell_mode: ShellMode::default(),
            new_cwd: NewCwd::default(),
            kitty_graphics: true,
            track_cli_prs: true,
        }
    }
}

/// Whether a pane's shell starts as a login shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShellMode {
    /// A login shell.
    #[default]
    Auto,
    /// A login shell.
    Login,
    /// A plain interactive shell.
    NonLogin,
}

/// The folder new panes, tabs, and workspaces start in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum NewCwd {
    /// The focused pane's folder.
    #[default]
    Follow,
    /// The home folder.
    Home,
    /// The folder the client was started in.
    Current,
    /// A fixed folder.
    Path(PathBuf),
}

/// `[advanced]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvancedConfig {
    /// Scrollback kept per pane, in bytes.
    pub scrollback_limit_bytes: usize,
    /// Lines of each pane's output saved to disk, shown again when the
    /// pane starts after a restart; 0 saves nothing.
    pub saved_output_lines: usize,
}

impl Default for AdvancedConfig {
    fn default() -> Self {
        Self {
            scrollback_limit_bytes: 10_000_000,
            saved_output_lines: 10_000,
        }
    }
}

/// `[worktrees]`: where new git worktrees go, and what they get from the
/// main checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreesConfig {
    /// The folder, as written: absolute or starting with `~`. A worktree
    /// goes in `<directory>/<repository>/<branch>`.
    pub directory: PathBuf,
    /// Patterns, in `.gitignore` syntax, of the ignored files a new
    /// worktree gets copied from the main checkout, such as `.env`. A
    /// `.worktreeinclude` at the repository's root is used instead.
    pub copy: Vec<String>,
}

impl Default for WorktreesConfig {
    fn default() -> Self {
        Self {
            directory: PathBuf::from("~/.termada/worktrees"),
            copy: vec![".env*".to_owned()],
        }
    }
}

impl WorktreesConfig {
    /// The folder with `~` expanded from `$HOME`; none when it starts with
    /// `~` and `HOME` is not set.
    pub fn folder(&self) -> Option<PathBuf> {
        match std::env::var_os("HOME") {
            Some(home) => Some(expand_home(&self.directory, Path::new(&home))),
            None => (!self.directory.starts_with("~")).then(|| self.directory.clone()),
        }
    }
}

/// `path` with a leading `~` replaced by `home`.
pub fn expand_home(path: &Path, home: &Path) -> PathBuf {
    match path.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => path.to_path_buf(),
    }
}

/// Why the config could not be used.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// No folder for the config file is known.
    #[error("cannot find the config folder: set HOME or TERMADA_HOME")]
    NoFolder,
    /// A config file could not be written.
    #[error("cannot write {}: {source}. Check its folder's permissions.", path.display())]
    Write {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file exists but could not be read.
    #[error("cannot read {}: {source}. Check its permissions.", path.display())]
    Read {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not valid TOML.
    #[error("{} is not valid TOML: {message} Fix it there.", path.display())]
    Parse {
        /// The file.
        path: PathBuf,
        /// The parser's message.
        message: String,
    },
    /// A key Termada uses has a value it cannot use.
    #[error("{key}: {message}. Fix it in {}.", path.display())]
    Value {
        /// The file.
        path: PathBuf,
        /// The dotted key, such as `ui.tab_bar_position`.
        key: String,
        /// What is wrong.
        message: String,
    },
}
