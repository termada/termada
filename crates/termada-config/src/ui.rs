//! The `[ui]` section: the sidebar, tab bar, toasts and sounds.

use super::*;

/// `[ui]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiConfig {
    /// Sidebar width in columns, its separator included, within
    /// `sidebar_min_width` and `sidebar_max_width`.
    pub sidebar_width: u16,
    /// The narrowest the sidebar goes, also by dragging its edge.
    pub sidebar_min_width: u16,
    /// The widest the sidebar goes; `None` for half the screen or 36,
    /// whichever is wider.
    pub sidebar_max_width: Option<u16>,
    /// A window with no remembered sidebar starts with it hidden.
    pub sidebar_start_collapsed: bool,
    /// What shows in the hidden sidebar's place.
    pub sidebar_collapsed_mode: SidebarCollapsed,
    /// Capture the mouse for Termada's own clicks.
    pub mouse_capture: bool,
    /// Load this file again, in every window, soon after it changes.
    pub reload_on_change: bool,
    /// Copy text as soon as it is selected with the mouse.
    pub copy_on_select: bool,
    /// Held with a right click, sends it to the program instead of a menu.
    pub right_click_passthrough_modifier: Option<Mods>,
    /// Lines one wheel notch scrolls.
    pub mouse_scroll_lines: u16,
    /// Ask before closing a workspace.
    pub confirm_close: bool,
    /// Ask for a name before creating a tab.
    pub prompt_new_tab_name: bool,
    /// Ask for a name before making a workspace, from New project or a
    /// folder New chat opens. On by default, so a stray click on `new`
    /// makes nothing.
    pub prompt_new_workspace_name: bool,
    /// How the focused pane's cursor shows.
    pub host_cursor: HostCursor,
    /// Draw the whole window again when the host terminal window regains
    /// focus, over anything another program left on it.
    pub redraw_on_focus_gained: bool,
    /// Lines around panes.
    pub pane_borders: PaneBorders,
    /// A scrollbar down each pane's right edge on the normal screen, its
    /// thumb showing where the view is in the history.
    pub pane_scrollbars: bool,
    /// Box split panes apart, a blank cell between the boxes, instead of
    /// one line between them.
    pub pane_gaps: bool,
    /// Lines along the panes' outer edges; without them `always` leaves a
    /// lone pane bare and draws lines only between split panes.
    pub pane_outer_borders: bool,
    /// The agent's name on a split pane's border when it has no name.
    pub show_agent_labels_on_pane_borders: bool,
    /// Hide the tab line when a workspace has one tab.
    pub hide_tab_bar_when_single_tab: bool,
    /// Where the tab line goes.
    pub tab_bar_position: TabBarPosition,
    /// What the tab row shows on its right, in order.
    pub tab_bar_right: Vec<TabBarEntry>,
    /// `[ui.sidebar.agents]`: the agents list's rows laid out by hand;
    /// `None` keeps Termada's own.
    pub sidebar_agents: Option<RowLayout>,
    /// `[ui.sidebar.spaces]`: the spaces list's rows laid out by hand.
    pub sidebar_spaces: Option<RowLayout>,
    /// Put between the entries that have a value.
    pub tab_bar_right_separator: String,
    /// The host window's title; empty leaves it alone. `{needs}` is
    /// `● N · ` while N agents need you, `{name}` the focused pane's
    /// sidebar name; also `{hostname}`, `{workspace}`, `{tab}`, `{pane}`
    /// and `{terminal_title}`.
    pub window_title: String,
    /// `[ui.toast]`.
    pub toast: ToastConfig,
    /// `[ui.sound]`.
    pub sound: SoundConfig,
    /// Minutes a working agent may go without output or reports before its
    /// row says "quiet"; 0 turns the marker off.
    pub quiet_after_minutes: u32,
    /// How agent states are drawn: dots or symbols.
    pub status_indicators: StatusIndicators,
    /// Which font draws icons such as the bell.
    pub icons: Icons,
    /// At this width or narrower the header and its switcher replace the
    /// sidebar: below 110 columns the sidebar would crowd an agent's 80.
    pub mobile_width_threshold: u16,
    /// The order the agents list starts in; the window can change it.
    pub agent_panel_sort: AgentPanelSort,
}

/// Default sidebar agent rows; an explicit layout of just these keeps the built-in rendering.
pub(crate) const DEFAULT_AGENT_ROWS: &[&[&str]] =
    &[&["state_icon", "machine", "workspace", "tab"], &["agent"]];
/// Default sidebar workspace rows.
pub(crate) const DEFAULT_SPACE_ROWS: &[&[&str]] =
    &[&["state_icon", "workspace"], &["branch", "git_status"]];
/// The tokens agents rows take, besides `$` metadata.
pub(crate) const AGENT_TOKENS: &[&str] = &[
    "state_icon",
    "state_text",
    "machine",
    "workspace",
    "tab",
    "pane",
    "agent",
    "terminal_title",
    "terminal_title_stripped",
];
/// The tokens spaces rows take.
pub(crate) const SPACE_TOKENS: &[&str] = &[
    "state_icon",
    "state_text",
    "workspace",
    "branch",
    "git_status",
];
/// The most rows a layout has, and tokens a row has.
pub(crate) const MAX_LAYOUT_ROWS: usize = 16;
/// The most blank lines between rows.
pub(crate) const MAX_ROW_GAP: u16 = 8;

/// Sidebar rows laid out by hand, Herdr's `[ui.sidebar.*]`: each entry
/// draws a line per row that has a value, then `row_gap` blank lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowLayout {
    pub rows: Vec<Vec<RowToken>>,
    /// Blank lines after each entry.
    pub row_gap: u16,
    /// Rows for one agent's sessions instead, by agent name.
    pub by_agent: BTreeMap<String, Vec<Vec<RowToken>>>,
}

impl RowLayout {
    /// The rows of `names`, each token in its usual style.
    pub(crate) fn plain(names: &[&[&str]]) -> Vec<Vec<RowToken>> {
        names
            .iter()
            .map(|row| {
                row.iter()
                    .map(|n| RowToken {
                        name: (*n).to_owned(),
                        ..RowToken::default()
                    })
                    .collect()
            })
            .collect()
    }

    /// True when the rows are `names`, unstyled.
    pub(crate) fn is_plainly(&self, names: &[&[&str]]) -> bool {
        self.rows == Self::plain(names)
    }

    /// The rows for a session of `agent`.
    pub fn rows_for(&self, agent: Option<&str>) -> &[Vec<RowToken>] {
        agent
            .and_then(|a| self.by_agent.get(a))
            .unwrap_or(&self.rows)
    }
}

/// One token in a sidebar row, with what it changes of its usual style.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowToken {
    /// The token, such as `workspace`, or `$name` for metadata.
    pub name: String,
    /// `#RGB` or `#RRGGBB` for all its text.
    pub fg: Option<String>,
    /// Bold, or not, whatever it usually is.
    pub bold: Option<bool>,
    /// Dim, or not.
    pub dim: Option<bool>,
}

/// True for `#RGB` and `#RRGGBB`.
pub(crate) fn hex_colour(text: &str) -> bool {
    text.strip_prefix('#')
        .is_some_and(|h| matches!(h.len(), 3 | 6) && h.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The most entries `[ui] tab_bar_right` shows.
pub const MAX_TAB_BAR_ENTRIES: usize = 16;
/// The longest a status command's interval may be: a year, in seconds.
pub(crate) const MAX_COMMAND_INTERVAL: u32 = 31_536_000;
/// The longest a status command may run, in seconds.
pub(crate) const MAX_COMMAND_TIMEOUT: u32 = 3600;

/// One entry on the tab row's right side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabBarEntry {
    /// `ZOOM` while the shown tab has a pane zoomed.
    Zoom,
    /// Fixed text.
    Text(String),
    /// A value the machine whose tab shows works out.
    Machine(StatusItem),
    /// The shown workspace's git branch.
    Branch,
    /// The first row of the plugin view `plugin.view`.
    View(String),
}

/// `ui.host_cursor`: how the focused pane's cursor shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostCursor {
    /// Drawn under WSL, where the terminal's own cursor jumps about while
    /// output streams; the terminal's own elsewhere.
    Auto,
    /// The host terminal's own cursor, with its shape and blinking.
    Native,
    /// A steady block drawn in the cell, the terminal's cursor hidden there
    /// for input methods.
    Drawn,
}

/// How agent states are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusIndicators {
    /// `●` for every state but idle `○` and unknown `·`.
    Dots,
    /// `!` needs you, `?` a question, `≡` a plan, `×` failed, `◐` working,
    /// `✓` done, `○` idle, `·` unknown.
    Symbols,
}

/// Which font draws icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icons {
    /// Automatic: Nerd Font icons in terminals with built-in Nerd Font symbols
    /// (Ghostty, WezTerm), clean universal Unicode elsewhere.
    Auto,
    /// A Nerd Font: a line bell with a rounded badge.
    Nerd,
    /// Any font: `⍾` and a square badge.
    Plain,
}

/// The agents list's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentPanelSort {
    /// Grouped by space, in the spaces list's order.
    Spaces,
    /// Blocked first, then done, working, and idle.
    Priority,
}

/// `ui.sidebar_collapsed_mode`: what shows while the sidebar is hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarCollapsed {
    /// A two-line header with the workspace switcher.
    Compact,
    /// Nothing: the panes and the tab line take the whole width.
    Hidden,
}

impl Named for StatusIndicators {
    const NAMES: &'static [(&'static str, Self)] =
        &[("dots", Self::Dots), ("symbols", Self::Symbols)];
}

impl Named for Icons {
    const NAMES: &'static [(&'static str, Self)] = &[
        ("auto", Self::Auto),
        ("nerd", Self::Nerd),
        ("plain", Self::Plain),
    ];
}

impl Named for AgentPanelSort {
    const NAMES: &'static [(&'static str, Self)] =
        &[("spaces", Self::Spaces), ("priority", Self::Priority)];
}

impl Named for SidebarCollapsed {
    const NAMES: &'static [(&'static str, Self)] =
        &[("compact", Self::Compact), ("hidden", Self::Hidden)];
}

impl Named for PaneBorders {
    const NAMES: &'static [(&'static str, Self)] = &[
        ("auto", Self::Auto),
        ("always", Self::Always),
        ("off", Self::Off),
    ];
}

impl Named for HostCursor {
    const NAMES: &'static [(&'static str, Self)] = &[
        ("auto", Self::Auto),
        ("native", Self::Native),
        ("drawn", Self::Drawn),
    ];
}

impl Named for TabBarPosition {
    const NAMES: &'static [(&'static str, Self)] = &[("top", Self::Top), ("bottom", Self::Bottom)];
}

impl Named for ToastDelivery {
    const NAMES: &'static [(&'static str, Self)] = &[
        ("off", Self::Off),
        ("status", Self::Status),
        ("terminal", Self::Terminal),
        ("system", Self::System),
    ];
}

impl Named for ShellMode {
    const NAMES: &'static [(&'static str, Self)] = &[
        ("auto", Self::Auto),
        ("login", Self::Login),
        ("non_login", Self::NonLogin),
        ("non-login", Self::NonLogin),
    ];
}

impl Named for Listen {
    const NAMES: &'static [(&'static str, Self)] = &[
        ("tailnet", Self::Tailnet),
        ("lan", Self::Lan),
        ("all", Self::All),
    ];
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            sidebar_width: 30,
            sidebar_min_width: 18,
            sidebar_max_width: None,
            sidebar_start_collapsed: false,
            sidebar_collapsed_mode: SidebarCollapsed::Compact,
            mouse_capture: true,
            reload_on_change: true,
            copy_on_select: true,
            right_click_passthrough_modifier: None,
            mouse_scroll_lines: 3,
            confirm_close: true,
            prompt_new_tab_name: true,
            prompt_new_workspace_name: true,
            host_cursor: HostCursor::Auto,
            redraw_on_focus_gained: true,
            pane_borders: PaneBorders::Auto,
            pane_scrollbars: false,
            pane_gaps: false,
            pane_outer_borders: true,
            show_agent_labels_on_pane_borders: false,
            hide_tab_bar_when_single_tab: false,
            tab_bar_position: TabBarPosition::Top,
            tab_bar_right: Vec::new(),
            sidebar_agents: None,
            sidebar_spaces: None,
            tab_bar_right_separator: " ".to_owned(),
            window_title: "{needs}{workspace} · {name}".into(),
            toast: ToastConfig::default(),
            sound: SoundConfig::default(),
            quiet_after_minutes: 10,
            status_indicators: StatusIndicators::Dots,
            icons: Icons::Auto,
            mobile_width_threshold: 109,
            agent_panel_sort: AgentPanelSort::Spaces,
        }
    }
}

/// Lines around panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneBorders {
    /// A thin line between split panes and a name row on each.
    Auto,
    /// A box around every pane, a lone one too.
    Always,
    /// None.
    Off,
}

/// Where the tab line goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabBarPosition {
    /// Above the panes.
    Top,
    /// Below the panes.
    Bottom,
}

/// `[ui.toast]`: notifications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastConfig {
    /// How they are shown.
    pub delivery: ToastDelivery,
    /// When none are shown, by local time.
    pub quiet_hours: Option<QuietHours>,
    /// Workspaces, by name, that never notify.
    pub muted_workspaces: Vec<String>,
    /// Seconds a notification waits before it shows, dropped when what it
    /// says is no longer so by then: an agent that finished and started
    /// again at once does not notify.
    pub delay_seconds: u64,
    /// A shell command the daemon runs for each notification, whether a
    /// window is open or not, with `TERMADA_TITLE`, `TERMADA_BODY`,
    /// `TERMADA_KIND`, `TERMADA_PANE` and `TERMADA_WORKSPACE` set: to
    /// reach a phone through ntfy, Pushover or Slack.
    pub command: Option<String>,
    /// Seconds a notification waits before `command` runs, dropped when it
    /// is no longer so by then.
    pub command_after_seconds: u64,
}

impl ToastConfig {
    /// False when `notice` falls in the quiet hours at `minute_of_day`,
    /// the local time when known, or in a muted workspace.
    pub fn lets_through(
        &self,
        notice: &termada_proto::notice::Notice,
        model: &termada_proto::Model,
        minute_of_day: Option<u16>,
    ) -> bool {
        if let (Some(q), Some(m)) = (self.quiet_hours, minute_of_day)
            && q.holds(m)
        {
            return false;
        }
        !termada_proto::notice::workspace_label(model, notice.pane)
            .is_some_and(|w| self.muted_workspaces.contains(&w))
    }
}

/// The longest `[ui.toast] delay_seconds`.
pub(crate) const MAX_DELAY_SECONDS: u64 = 3600;

impl Default for ToastConfig {
    fn default() -> Self {
        Self {
            delivery: ToastDelivery::Terminal,
            quiet_hours: None,
            muted_workspaces: Vec::new(),
            delay_seconds: 0,
            command: None,
            command_after_seconds: 0,
        }
    }
}

/// How notifications are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastDelivery {
    /// Not at all.
    Off,
    /// On Termada's status line.
    Status,
    /// As a desktop notification, through the host terminal.
    Terminal,
    /// As a notification of the system the window runs on, which shows
    /// the pane when clicked; through the host terminal over ssh.
    System,
}

/// A daily quiet period, which may cross midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietHours {
    /// Start, in minutes after midnight.
    pub start_min: u16,
    /// End, in minutes after midnight.
    pub end_min: u16,
}

impl QuietHours {
    /// True when `minute_of_day` falls in the period. A period that starts
    /// and ends at the same minute is empty.
    pub fn holds(self, minute_of_day: u16) -> bool {
        let (start, end, m) = (self.start_min, self.end_min, minute_of_day);
        if start <= end {
            start <= m && m < end
        } else {
            m >= start || m < end
        }
    }
}

/// `[ui.sound]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundConfig {
    /// Sound with notifications.
    pub enabled: bool,
    /// With no sound file, Termada's own chimes play; off, the host
    /// terminal's bell rings.
    pub chimes: bool,
    /// An mp3 file played with every notification instead of the host
    /// terminal's bell. A relative path is from the config file's folder;
    /// a leading `~` is the home folder.
    pub path: Option<PathBuf>,
    /// Played instead of `path` when an agent finished.
    pub done_path: Option<PathBuf>,
    /// Played instead of `path` when an agent needs you.
    pub request_path: Option<PathBuf>,
    /// Agents, by name, that sound whatever `enabled` says, or never.
    pub agents: BTreeMap<String, AgentSound>,
}

/// `[ui.sound.agents]`: one agent's sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentSound {
    /// As `[ui.sound] enabled` says.
    Default,
    /// Always.
    On,
    /// Never.
    Off,
}

impl Default for SoundConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            chimes: true,
            path: None,
            done_path: None,
            request_path: None,
            agents: BTreeMap::new(),
        }
    }
}
