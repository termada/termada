//! Every setting a person may change, described once: the Settings page,
//! `termada config`, the guide's reference and the reader's list of the
//! keys it knows all come from [`SETTINGS`]. A setting's default is its
//! value in `Config::default()`, so no default is written twice. Lists
//! and tables (`tab_bar_right`, sidebar rows, `[[keys.command]]`,
//! `[machines]`, `[review.bases]`, `[theme.custom]`, `[archive]`) and
//! `agents.catalog` are changed in the file.

use std::path::Path;
use std::sync::LazyLock;

use termada_proto::Mods;
use toml::Value;

use crate::{
    AgentPanelSort, AgentRestore, Config, HostCursor, Icons, Listen, Named, NewCwd, PaneBorders,
    ShellMode, SidebarCollapsed, StatusIndicators, THEME_NAMES, TabBarPosition, ToastDelivery,
};

/// Where a setting is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// How the window behaves.
    General,
    /// Colours, marks and lines.
    Look,
    /// The sidebar.
    Sidebar,
    /// The tab line.
    Tabs,
    /// The mouse.
    Mouse,
    /// Notifications and sounds.
    Notifications,
    /// The shell in new panes.
    Terminal,
    /// Agents, worktrees and review.
    Agents,
    /// Other machines and Termada Link.
    Machines,
    /// Releases and the agent catalog.
    Updates,
}

impl Section {
    /// Every section, in the order listed.
    pub const ALL: [Self; 10] = [
        Self::General,
        Self::Look,
        Self::Sidebar,
        Self::Tabs,
        Self::Mouse,
        Self::Notifications,
        Self::Terminal,
        Self::Agents,
        Self::Machines,
        Self::Updates,
    ];

    /// Its name.
    pub fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Look => "Look",
            Self::Sidebar => "Sidebar",
            Self::Tabs => "Tabs",
            Self::Mouse => "Mouse",
            Self::Notifications => "Notifications",
            Self::Terminal => "Terminal",
            Self::Agents => "Agents",
            Self::Machines => "Machines",
            Self::Updates => "Updates",
        }
    }
}

/// What a setting's value is, which says how it is changed.
#[derive(Debug, Clone, Copy)]
pub enum Kind {
    /// On or off.
    Toggle,
    /// One of these names.
    Choice(fn() -> Vec<String>),
    /// A whole number.
    Number,
    /// A line of text.
    Text,
    /// Names, separated by commas.
    List,
}

/// When a change shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applies {
    /// At once.
    Now,
    /// In panes opened after it.
    NewPanes,
    /// When Termada's daemon starts again.
    Restart,
}

impl Applies {
    /// Said under the setting, when not at once.
    pub fn note(self) -> Option<&'static str> {
        match self {
            Self::Now => None,
            Self::NewPanes => Some("applies to new panes"),
            Self::Restart => Some("applies when Termada restarts"),
        }
    }
}

/// One setting.
#[derive(Debug, Clone, Copy)]
pub struct Setting {
    /// Its key in the file, dotted: `ui.sidebar_width`.
    pub key: &'static str,
    /// Where it is listed.
    pub section: Section,
    /// Its name.
    pub title: &'static str,
    /// What it does, in a line or two.
    pub help: &'static str,
    /// What its value is.
    pub kind: Kind,
    /// When a change shows.
    pub applies: Applies,
    /// What an empty value means, as shown: `$SHELL`, `none`.
    pub empty: &'static str,
    /// Older names the reader still takes for it, dropped from the file
    /// when it changes.
    pub older: &'static [&'static str],
    value: fn(&Config) -> Value,
}

impl Setting {
    /// Its value in `config`, as the file writes it.
    pub fn value(&self, config: &Config) -> Value {
        (self.value)(config)
    }

    /// Its value when the file does not set it.
    pub fn default_value(&self) -> Value {
        static DEFAULT: LazyLock<Config> = LazyLock::new(Config::default);
        (self.value)(&DEFAULT)
    }

    /// The table it is in and its name there: `("ui.toast", "delivery")`.
    pub fn place(&self) -> (&'static str, &'static str) {
        self.key.rsplit_once('.').unwrap_or(("", self.key))
    }

    /// `value` as the Settings page shows it.
    pub fn show(&self, value: &Value) -> String {
        match value {
            Value::Boolean(true) => "on".into(),
            Value::Boolean(false) => "off".into(),
            Value::String(s) if s.is_empty() => self.empty.into(),
            Value::String(s) => s.clone(),
            Value::Array(items) if items.is_empty() => self.empty.into(),
            Value::Array(items) => items
                .iter()
                .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
                .collect::<Vec<_>>()
                .join(", "),
            other => other.to_string(),
        }
    }

    /// `value` as typed into a box to change it.
    pub fn typed(&self, value: &Value) -> String {
        match value {
            Value::String(s) => s.clone(),
            _ => self.show(value),
        }
    }

    /// Reads `text`, as typed or given to `termada config set`, as a value
    /// of this kind. Whether the value is allowed is the reader's to say.
    pub fn parse(&self, text: &str) -> Result<Value, String> {
        let text = text.trim();
        match self.kind {
            Kind::Toggle => match text.to_ascii_lowercase().as_str() {
                "on" | "true" | "yes" => Ok(Value::Boolean(true)),
                "off" | "false" | "no" => Ok(Value::Boolean(false)),
                _ => Err(format!("{}: expected on or off, got {text:?}", self.key)),
            },
            Kind::Choice(names) => {
                let names = names();
                names
                    .iter()
                    .find(|n| n.eq_ignore_ascii_case(text))
                    .map(|n| Value::String(n.clone()))
                    .ok_or_else(|| {
                        let listed: Vec<&str> = names
                            .iter()
                            .map(String::as_str)
                            .filter(|n| !n.is_empty())
                            .collect();
                        format!(
                            "{}: expected one of {}, got {text:?}",
                            self.key,
                            listed.join(", ")
                        )
                    })
            }
            // Nothing typed is the default, which the file then leaves out.
            Kind::Number if text.is_empty() => Ok(self.default_value()),
            Kind::Number => text
                .parse::<i64>()
                .map(Value::Integer)
                .map_err(|_| format!("{}: expected a whole number, got {text:?}", self.key)),
            Kind::Text => Ok(Value::String(text.to_owned())),
            Kind::List => Ok(Value::Array(
                text.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| Value::String(s.to_owned()))
                    .collect(),
            )),
        }
    }
}

/// The setting with `key`.
pub fn find(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.key == key)
}

/// The names of the settings in `table`, for the reader's known keys.
pub(crate) fn names_in(table: &str) -> impl Iterator<Item = &'static str> + '_ {
    SETTINGS
        .iter()
        .map(Setting::place)
        .filter(move |(t, _)| *t == table)
        .map(|(_, name)| name)
}

fn on(v: bool) -> Value {
    Value::Boolean(v)
}

fn number(v: impl TryInto<i64>) -> Value {
    Value::Integer(v.try_into().unwrap_or(i64::MAX))
}

fn text(v: &str) -> Value {
    Value::String(v.to_owned())
}

fn maybe(v: Option<&str>) -> Value {
    text(v.unwrap_or_default())
}

fn path(v: Option<&Path>) -> Value {
    text(&v.map(|p| p.display().to_string()).unwrap_or_default())
}

fn named<T: Named>(v: T) -> Value {
    text(v.name())
}

fn names<T: Named>() -> Vec<String> {
    let mut out: Vec<(&'static str, T)> = Vec::new();
    for (name, value) in T::NAMES {
        if !out.iter().any(|(_, v)| v == value) {
            out.push((name, *value));
        }
    }
    out.into_iter().map(|(n, _)| n.to_owned()).collect()
}

/// No theme, the built-in ones, and the files in the `themes` folder.
fn themes() -> Vec<String> {
    let files = crate::config_path().map_or_else(Vec::new, |path| crate::theme_files(&path));
    std::iter::once("")
        .chain(THEME_NAMES)
        .map(str::to_owned)
        .chain(files)
        .collect()
}

fn mods(v: Option<Mods>) -> Value {
    let Some(m) = v else {
        return text("");
    };
    let words: Vec<&str> = [
        (Mods::CTRL, "ctrl"),
        (Mods::ALT, "alt"),
        (Mods::SHIFT, "shift"),
        (Mods::SUPER, "cmd"),
    ]
    .into_iter()
    .filter(|(bit, _)| m.contains(*bit))
    .map(|(_, w)| w)
    .collect();
    text(&words.join("+"))
}

fn new_cwd(v: &NewCwd) -> Value {
    match v {
        NewCwd::Follow => text("follow"),
        NewCwd::Home => text("home"),
        NewCwd::Current => text("current"),
        NewCwd::Path(p) => path(Some(p)),
    }
}

fn list(v: &[String]) -> Value {
    Value::Array(v.iter().map(|s| text(s)).collect())
}

use Applies::{NewPanes, Now, Restart};
use Kind::{List, Number, Text, Toggle};
use Section::{
    Agents, General, Look, Machines, Mouse, Notifications, Sidebar, Tabs, Terminal, Updates,
};

const fn setting(
    key: &'static str,
    section: Section,
    title: &'static str,
    help: &'static str,
    kind: Kind,
    value: fn(&Config) -> Value,
) -> Setting {
    Setting {
        key,
        section,
        title,
        help,
        kind,
        applies: Now,
        empty: "none",
        older: &[],
        value,
    }
}

impl Setting {
    const fn applies(self, applies: Applies) -> Self {
        Self { applies, ..self }
    }

    const fn empty(self, empty: &'static str) -> Self {
        Self { empty, ..self }
    }

    const fn older(self, older: &'static [&'static str]) -> Self {
        Self { older, ..self }
    }
}

/// Every setting, in the order listed.
pub static SETTINGS: &[Setting] = &[
    setting(
        "ui.reload_on_change",
        General,
        "Reload when the file changes",
        "Every window loads the config again soon after it changes; off, only when asked (prefix R).",
        Toggle,
        |c| on(c.ui.reload_on_change),
    ),
    setting(
        "ui.confirm_close",
        General,
        "Ask before closing a workspace",
        "Closing a workspace asks first.",
        Toggle,
        |c| on(c.ui.confirm_close),
    ),
    setting(
        "ui.prompt_new_tab_name",
        General,
        "Name new tabs",
        "Ask for a name before creating a tab.",
        Toggle,
        |c| on(c.ui.prompt_new_tab_name),
    ),
    setting(
        "ui.prompt_new_workspace_name",
        General,
        "Name new projects",
        "Ask for a name before making a project, from New project or a new folder in New chat.",
        Toggle,
        |c| on(c.ui.prompt_new_workspace_name),
    ),
    setting(
        "ui.window_title",
        General,
        "Window title",
        "The terminal window's title. {needs} is \"● N · \" while N agents need you, {name} the focused pane's name; also {hostname}, {workspace}, {tab}, {pane} and {terminal_title}.",
        Text,
        |c| text(&c.ui.window_title),
    )
    .empty("left alone"),
    setting(
        "keys.prefix",
        General,
        "Prefix key",
        "Pressed before a key to give a command, as in prefix+s for Settings; pressed twice it goes to the pane.",
        Text,
        |c| text(&c.keys.prefix),
    ),
    setting(
        "ui.mobile_width_threshold",
        General,
        "Phone layout up to",
        "At this many columns or fewer the window uses the phone layout: a header and its switcher in place of the sidebar.",
        Number,
        |c| number(c.ui.mobile_width_threshold),
    ),
    setting(
        "ui.redraw_on_focus_gained",
        General,
        "Redraw on focus",
        "Draw the whole window again when the terminal window comes back into focus, over anything another program left on it.",
        Toggle,
        |c| on(c.ui.redraw_on_focus_gained),
    ),
    setting(
        "theme.name",
        Look,
        "Theme",
        "A built-in theme, or a file in the themes folder. With none, the window takes its colours from the terminal it runs in.",
        Kind::Choice(themes),
        |c| maybe(c.theme.name.as_deref()),
    )
    .empty("the terminal's colours"),
    setting(
        "theme.auto_switch",
        Look,
        "Follow light and dark",
        "Pick the dark or light theme below by the terminal's background.",
        Toggle,
        |c| on(c.theme.auto_switch),
    ),
    setting(
        "theme.dark_name",
        Look,
        "Dark theme",
        "The theme used on a dark terminal while following light and dark.",
        Kind::Choice(themes),
        |c| maybe(c.theme.dark_name.as_deref()),
    )
    .empty("the theme's own"),
    setting(
        "theme.light_name",
        Look,
        "Light theme",
        "The theme used on a light terminal while following light and dark.",
        Kind::Choice(themes),
        |c| maybe(c.theme.light_name.as_deref()),
    )
    .empty("the theme's own"),
    setting(
        "ui.status_indicators",
        Look,
        "Agent state marks",
        "dots: ● for every state but idle ○. symbols: ! needs you, ? a question, ≡ a plan, × failed, ◐ working, ✓ done.",
        Kind::Choice(names::<StatusIndicators>),
        |c| named(c.ui.status_indicators),
    ),
    setting(
        "ui.icons",
        Look,
        "Icons",
        "auto: Nerd Font icons where built in (Ghostty, WezTerm), plain elsewhere. nerd: always Nerd Font. plain: any font.",
        Kind::Choice(names::<Icons>),
        |c| named(c.ui.icons),
    ),
    setting(
        "ui.host_cursor",
        Look,
        "Cursor",
        "native: the terminal's own cursor. drawn: a steady block drawn in the cell. auto: drawn under WSL, native elsewhere.",
        Kind::Choice(names::<HostCursor>),
        |c| named(c.ui.host_cursor),
    ),
    setting(
        "ui.pane_borders",
        Look,
        "Pane borders",
        "auto: a thin line between split panes and a name row on each. always: a box around every pane. off: none.",
        Kind::Choice(names::<PaneBorders>),
        |c| named(c.ui.pane_borders),
    ),
    setting(
        "ui.pane_outer_borders",
        Look,
        "Outer borders",
        "Lines along the panes' outer edges; off, a lone pane is bare and lines show only between split panes.",
        Toggle,
        |c| on(c.ui.pane_outer_borders),
    ),
    setting(
        "ui.pane_gaps",
        Look,
        "Gaps between panes",
        "Box split panes apart with a blank cell between them, instead of one line.",
        Toggle,
        |c| on(c.ui.pane_gaps),
    ),
    setting(
        "ui.pane_scrollbars",
        Look,
        "Scrollbars",
        "A scrollbar down each pane's right edge, showing where the view is in its history.",
        Toggle,
        |c| on(c.ui.pane_scrollbars),
    ),
    setting(
        "ui.show_agent_labels_on_pane_borders",
        Look,
        "Agent names on borders",
        "The agent's name on a split pane's border when the pane has no name.",
        Toggle,
        |c| on(c.ui.show_agent_labels_on_pane_borders),
    ),
    setting(
        "ui.sidebar_width",
        Sidebar,
        "Width",
        "The sidebar's width in columns, its edge included.",
        Number,
        |c| number(c.ui.sidebar_width),
    ),
    setting(
        "ui.sidebar_min_width",
        Sidebar,
        "Narrowest",
        "The narrowest the sidebar goes, also when its edge is dragged.",
        Number,
        |c| number(c.ui.sidebar_min_width),
    ),
    setting(
        "ui.sidebar_max_width",
        Sidebar,
        "Widest",
        "The widest the sidebar goes.",
        Number,
        |c| c.ui.sidebar_max_width.map_or_else(|| text(""), number),
    )
    .empty("half the screen, or 36"),
    setting(
        "ui.sidebar_start_collapsed",
        Sidebar,
        "Start hidden",
        "A new window starts with the sidebar hidden.",
        Toggle,
        |c| on(c.ui.sidebar_start_collapsed),
    ),
    setting(
        "ui.sidebar_collapsed_mode",
        Sidebar,
        "While hidden",
        "compact: a two-line header with the workspace switcher. hidden: nothing; the panes take the whole width.",
        Kind::Choice(names::<SidebarCollapsed>),
        |c| named(c.ui.sidebar_collapsed_mode),
    ),
    setting(
        "ui.agent_panel_sort",
        Sidebar,
        "Agents in order of",
        "spaces: grouped by space. priority: blocked first, then done, working and idle.",
        Kind::Choice(names::<AgentPanelSort>),
        |c| named(c.ui.agent_panel_sort),
    ),
    setting(
        "ui.quiet_after_minutes",
        Sidebar,
        "Quiet after minutes",
        "Minutes a working agent may go without output before its row says quiet; 0 turns it off.",
        Number,
        |c| number(c.ui.quiet_after_minutes),
    ),
    setting(
        "ui.tab_bar_position",
        Tabs,
        "Tab line",
        "Where the tab line goes: top or bottom.",
        Kind::Choice(names::<TabBarPosition>),
        |c| named(c.ui.tab_bar_position),
    ),
    setting(
        "ui.hide_tab_bar_when_single_tab",
        Tabs,
        "Hide with one tab",
        "Hide the tab line while a workspace has one tab.",
        Toggle,
        |c| on(c.ui.hide_tab_bar_when_single_tab),
    ),
    setting(
        "ui.tab_bar_right_separator",
        Tabs,
        "Right-side separator",
        "Put between the entries on the tab line's right; the entries themselves are set in the file (tab_bar_right).",
        Text,
        |c| text(&c.ui.tab_bar_right_separator),
    ),
    setting(
        "ui.mouse_capture",
        Mouse,
        "Use the mouse",
        "Termada takes clicks, drags and the wheel; off, the terminal does.",
        Toggle,
        |c| on(c.ui.mouse_capture),
    ),
    setting(
        "ui.copy_on_select",
        Mouse,
        "Copy on select",
        "Copy text as soon as it is selected with the mouse.",
        Toggle,
        |c| on(c.ui.copy_on_select),
    ),
    setting(
        "ui.right_click_passthrough_modifier",
        Mouse,
        "Right click to the program with",
        "Held with a right click, sends the click to the program instead of opening a menu: shift, ctrl, alt or cmd, joined with +.",
        Text,
        |c| mods(c.ui.right_click_passthrough_modifier),
    )
    .empty("off"),
    setting(
        "ui.mouse_scroll_lines",
        Mouse,
        "Lines per wheel notch",
        "How far one notch of the wheel scrolls.",
        Number,
        |c| number(c.ui.mouse_scroll_lines),
    ),
    setting(
        "ui.toast.delivery",
        Notifications,
        "Notifications",
        "terminal: desktop notifications, through the terminal. system: the system's own, which show the pane when clicked. status: on Termada's status line. off: none.",
        Kind::Choice(names::<ToastDelivery>),
        |c| named(c.ui.toast.delivery),
    ),
    setting(
        "ui.toast.delay_seconds",
        Notifications,
        "Wait seconds",
        "Seconds a notification waits before it shows; one no longer true by then is dropped.",
        Number,
        |c| number(c.ui.toast.delay_seconds),
    ),
    setting(
        "ui.toast.quiet_hours",
        Notifications,
        "Quiet hours",
        "No notifications between these times, as HH:MM-HH:MM; it may cross midnight.",
        Text,
        |c| {
            c.ui.toast.quiet_hours.map_or_else(
                || text(""),
                |q| {
                    let hm = |m: u16| format!("{:02}:{:02}", m / 60, m % 60);
                    text(&format!("{}-{}", hm(q.start_min), hm(q.end_min)))
                },
            )
        },
    ),
    setting(
        "ui.toast.muted_workspaces",
        Notifications,
        "Muted workspaces",
        "Workspaces, by name and separated by commas, that never notify.",
        List,
        |c| list(&c.ui.toast.muted_workspaces),
    ),
    setting(
        "ui.toast.command",
        Notifications,
        "Notice command",
        "A shell command the daemon runs for each notification, window open or not, with TERMADA_TITLE and TERMADA_BODY set: to reach a phone.",
        Text,
        |c| text(c.ui.toast.command.as_deref().unwrap_or("")),
    )
    .empty("none"),
    setting(
        "ui.toast.command_after_seconds",
        Notifications,
        "Command wait seconds",
        "Seconds before the notice command runs; a notification no longer true by then runs none.",
        Number,
        |c| number(c.ui.toast.command_after_seconds),
    ),
    setting(
        "ui.sound.enabled",
        Notifications,
        "Sound",
        "Play a sound with notifications.",
        Toggle,
        |c| on(c.ui.sound.enabled),
    ),
    setting(
        "ui.sound.chimes",
        Notifications,
        "Chimes",
        "With no sound file, play Termada's own chimes; off rings the terminal's bell.",
        Toggle,
        |c| on(c.ui.sound.chimes),
    ),
    setting(
        "ui.sound.path",
        Notifications,
        "Sound file",
        "An mp3 or wav played with every notification instead of the chimes.",
        Text,
        |c| path(c.ui.sound.path.as_deref()),
    )
    .empty("the chimes"),
    setting(
        "ui.sound.done_path",
        Notifications,
        "Sound when done",
        "Played instead of the sound file when an agent finishes.",
        Text,
        |c| path(c.ui.sound.done_path.as_deref()),
    )
    .empty("the sound file"),
    setting(
        "ui.sound.request_path",
        Notifications,
        "Sound when needed",
        "Played instead of the sound file when an agent needs you.",
        Text,
        |c| path(c.ui.sound.request_path.as_deref()),
    )
    .empty("the sound file"),
    setting(
        "terminal.default_shell",
        Terminal,
        "Shell",
        "The program new panes run.",
        Text,
        |c| text(&c.terminal.default_shell),
    )
    .applies(NewPanes)
    .empty("$SHELL"),
    setting(
        "terminal.shell_mode",
        Terminal,
        "Login shell",
        "auto and login: start it as a login shell. non_login: a plain interactive shell.",
        Kind::Choice(names::<ShellMode>),
        |c| named(c.terminal.shell_mode),
    )
    .applies(NewPanes),
    setting(
        "terminal.new_cwd",
        Terminal,
        "New panes start in",
        "follow: the focused pane's folder. home: the home folder. current: where the window was started. Or a folder starting with / or ~.",
        Text,
        |c| new_cwd(&c.terminal.new_cwd),
    ),
    setting(
        "terminal.kitty_graphics",
        Terminal,
        "Images in panes",
        "Programs may show images with the Kitty graphics protocol, where the terminal can draw them.",
        Toggle,
        |c| on(c.terminal.kitty_graphics),
    )
    .applies(NewPanes),
    setting(
        "terminal.track_cli_prs",
        Terminal,
        "Track CLI pull requests",
        "Attach pull requests created with `gh pr create` inside a pane directly to that session via a transparent `gh` shim on PATH.",
        Toggle,
        |c| on(c.terminal.track_cli_prs),
    )
    .applies(NewPanes),
    setting(
        "advanced.scrollback_limit_bytes",
        Terminal,
        "Scrollback bytes",
        "How much history each pane keeps, in bytes.",
        Number,
        |c| number(c.advanced.scrollback_limit_bytes),
    )
    .applies(NewPanes)
    .older(&["advanced.scrollback_lines"]),
    setting(
        "advanced.saved_output_lines",
        Terminal,
        "Saved lines",
        "Lines of each pane's output saved to disk and shown again after a restart; 0 saves nothing.",
        Number,
        |c| number(c.advanced.saved_output_lines),
    ),
    setting(
        "server.headless_cols",
        Terminal,
        "New pane columns",
        "Columns a pane starts at before a window gives it its size.",
        Number,
        |c| number(c.server.headless_cols),
    )
    .applies(NewPanes),
    setting(
        "server.headless_rows",
        Terminal,
        "New pane rows",
        "Rows a pane starts at before a window gives it its size.",
        Number,
        |c| number(c.server.headless_rows),
    )
    .applies(NewPanes),
    setting(
        "session.resume_agents_on_restore",
        Agents,
        "Resume agents",
        "After a restart. auto: each agent resumes its conversation. on_demand: it waits until you press Enter in its pane. shell: its pane gets a shell.",
        Kind::Choice(names::<AgentRestore>),
        |c| named(c.session.resume_agents_on_restore),
    )
    .applies(Restart),
    setting(
        "session.resume_programs_on_restore",
        Terminal,
        "Resume programs",
        "After a restart, a program that said how it resumes is started again; off, none is.",
        Toggle,
        |c| on(c.session.resume_programs_on_restore),
    )
    .applies(NewPanes),
    setting(
        "session.startup_per_agent_delay_ms",
        Agents,
        "Milliseconds between resumes",
        "The wait between one agent's resume and the next.",
        Number,
        |c| number(c.session.startup_per_agent_delay_ms),
    )
    .applies(Restart),
    setting(
        "session.sleep_after_minutes",
        Agents,
        "Sleep after minutes",
        "Minutes an agent stays idle before Termada ends it to free memory. Enter in its pane, or a message, resumes its conversation. 0 never does.",
        Number,
        |c| number(c.session.sleep_after_minutes),
    ),
    setting(
        "naming.model",
        Agents,
        "Chat names by",
        "Who names each chat from its first prompt: auto for the first agent here that can, an agent (claude), an agent and its model (claude:haiku), or off.",
        Text,
        |c| text(&c.naming.namer.to_string()),
    ),
    setting(
        "naming.instructions",
        Agents,
        "Naming instructions",
        "What to add to the rules chats are named by, such as \"two or three words; client name first\".",
        Text,
        |c| maybe(c.naming.instructions.as_deref()),
    )
    .empty("none"),
    setting(
        "worktrees.directory",
        Agents,
        "Worktrees folder",
        "Where new worktrees go, as <folder>/<repository>/<branch>; starting with / or ~.",
        Text,
        |c| text(&c.worktrees.directory.display().to_string()),
    ),
    setting(
        "worktrees.copy",
        Agents,
        "Files new worktrees get",
        "Ignored files copied from the main checkout into a new worktree, such as .env; a .worktreeinclude in the repository wins.",
        List,
        |c| list(&c.worktrees.copy),
    ),
    setting(
        "review.checkpoint_days",
        Agents,
        "Keep checkpoints days",
        "Days each turn's checkpoints are kept.",
        Number,
        |c| number(c.review.checkpoint_days),
    ),
    setting(
        "review.checkpoint_max_mb",
        Agents,
        "Checkpoints megabytes",
        "The most all checkpoints may take; the oldest go first.",
        Number,
        |c| number(c.review.checkpoint_max_mb),
    ),
    setting(
        "link.enabled",
        Machines,
        "Termada Link",
        "Listen for paired devices while one is paired or an invitation is open.",
        Toggle,
        |c| on(c.link.enabled),
    ),
    setting(
        "link.port",
        Machines,
        "Link port",
        "The UDP port Termada Link listens on; 0 picks a free one.",
        Number,
        |c| number(c.link.port),
    )
    .applies(Restart),
    setting(
        "link.listen",
        Machines,
        "Link answers",
        "tailnet: the tailnet and this machine. lan: those and private networks. all: any address.",
        Kind::Choice(names::<Listen>),
        |c| named(c.link.listen),
    ),
    setting(
        "remote.manage_ssh_config",
        Machines,
        "Keep ssh alive",
        "Add keepalives where your ssh config sets none; off leaves ssh to your config.",
        Toggle,
        |c| on(c.remote.manage_ssh_config),
    ),
    setting(
        "client.terminal_command",
        Machines,
        "Open windows with",
        "The command that opens a terminal window for termada restore, before \"termada attach\".",
        Text,
        |c| text(&c.client.terminal_command.join(" ")),
    ),
    setting(
        "update.version_check",
        Updates,
        "Check for releases",
        "Look for a newer Termada every six hours; the window says when one is out.",
        Toggle,
        |c| on(c.update.version_check),
    ),
    setting(
        "update.manifest_check",
        Updates,
        "Check agent rules",
        "Look for newer agent detection rules.",
        Toggle,
        |c| on(c.update.manifest_check),
    ),
    setting(
        "update.feed",
        Updates,
        "Release feed",
        "Where updates come from: the https:// or file:// URL of a release.toml.",
        Text,
        |c| maybe(c.update.feed.as_deref()),
    )
    .empty("the published releases"),
    setting(
        "update.key",
        Updates,
        "Release key",
        "The public key, in hex, the release feed must be signed with.",
        Text,
        |c| maybe(c.update.key.as_deref()),
    )
    .empty("the release key"),
    setting(
        "agents.catalog_key",
        Updates,
        "Catalog key",
        "The public key, in hex, the agent catalog must be signed with.",
        Text,
        |c| maybe(c.agents.catalog_key.as_deref()),
    )
    .empty("the catalog key"),
];
