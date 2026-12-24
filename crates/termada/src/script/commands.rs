//! The workspace, pane and tab subcommands.

use super::*;

/// `termada workspace …`.
#[derive(Debug, Subcommand)]
pub enum WorkspaceCmd {
    /// List workspaces with their panes.
    List {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Open a workspace running the login shell. A folder that already has a
    /// workspace gets a new tab in it instead.
    New {
        /// Its name; defaults to the folder's name. Another name than the
        /// folder's workspace has opens a second one.
        #[arg(long)]
        label: Option<String>,
        /// Its folder; defaults to the current one, or with `--machine`
        /// to that machine's home.
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Rename a workspace.
    Rename {
        /// The workspace.
        workspace: String,
        /// Its new name.
        label: String,
    },
    /// Close a workspace and every pane in it.
    Close {
        /// The workspace.
        workspace: String,
    },
    /// Show a workspace in the attached terminal client.
    Focus {
        /// The workspace.
        workspace: String,
    },
}

/// Which way `pane split` places the new pane.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SplitWay {
    /// Beside the pane.
    SideBySide,
    /// Below the pane.
    Stacked,
}

/// A direction for `pane resize`.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Toward {
    /// Left.
    Left,
    /// Right.
    Right,
    /// Up.
    Up,
    /// Down.
    Down,
}

/// `termada pane …`.
#[derive(Debug, Subcommand)]
pub enum PaneCmd {
    /// List panes with what runs in them.
    List {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print a pane's text: its screen, or its last N lines with --lines.
    Read {
        /// The pane.
        pane: String,
        /// How many lines, counting back from the bottom, history included.
        #[arg(long)]
        lines: Option<u32>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Find text in every pane's screen and history, or one workspace's;
    /// all lower case matches any case
    Search {
        /// What to find.
        text: String,
        /// Only this workspace's panes.
        #[arg(long)]
        workspace: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Type text into a pane once the user pauses typing there.
    SendText {
        /// The pane.
        pane: String,
        /// The text; `\n` in it presses Enter.
        text: String,
        /// Refuse unless the pane still shows this session.
        #[arg(long)]
        expect_session: Option<String>,
        /// Type at once instead of waiting for a pause, after any text still waiting.
        #[arg(long)]
        now: bool,
    },
    /// Press keys in a pane: `Enter`, `C-c`, `Up`, `a`.
    SendKeys {
        /// The pane.
        pane: String,
        /// The keys, in order.
        #[arg(required = true)]
        keys: Vec<String>,
        /// Refuse unless the pane still shows this session.
        #[arg(long)]
        expect_session: Option<String>,
    },
    /// Show and focus a pane in the attached terminal client.
    Focus {
        /// The pane.
        pane: String,
    },
    /// Show a pane zoomed in the attached terminal client.
    Zoom {
        /// The pane.
        pane: String,
    },
    /// Type a command into a pane and press Enter, once the user pauses
    /// typing there. With `--wait`, waits for the command to finish, prints
    /// its output (or JSON with `--json`), and exits with its exit status.
    Run {
        /// The pane.
        pane: String,
        /// Wait for the command to finish and return its exit status.
        #[arg(long)]
        wait: bool,
        /// With `--wait`, give up after this many milliseconds.
        #[arg(long, value_name = "MS", requires = "wait")]
        timeout: Option<u64>,
        /// With `--wait`, print JSON (`pane`, `exit_code`, `output`).
        #[arg(long, requires = "wait")]
        json: bool,
        /// Refuse unless the pane still shows this session.
        #[arg(long)]
        expect_session: Option<String>,
        /// The command and its arguments, joined with spaces.
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Wait until a line of a pane's text matches, and print it.
    WaitOutput {
        /// The pane.
        pane: String,
        /// Text the line contains.
        #[arg(
            long = "match",
            conflicts_with = "regex",
            required_unless_present = "regex"
        )]
        text: Option<String>,
        /// A regular expression the line matches.
        #[arg(long)]
        regex: Option<String>,
        /// Look this many lines back, history included, instead of the screen.
        #[arg(long)]
        lines: Option<u32>,
        /// Give up after this many milliseconds; without it, wait until the
        /// pane exits.
        #[arg(long)]
        timeout: Option<u64>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Split a pane, starting the login shell or a program in the new one.
    Split {
        /// The pane to split.
        pane: String,
        /// Where the new pane goes.
        #[arg(long, value_enum)]
        direction: SplitWay,
        /// The new pane's folder; defaults to the split pane's.
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// A program and its arguments, after `--`.
        #[arg(last = true)]
        argv: Vec<String>,
    },
    /// Close a pane, ending its program.
    Close {
        /// The pane.
        pane: String,
    },
    /// Exchange two panes of one tab.
    Swap {
        /// One pane.
        a: String,
        /// The other.
        b: String,
    },
    /// Move the divider nearest a pane.
    Resize {
        /// The pane.
        pane: String,
        /// Which way.
        #[arg(long, value_enum)]
        toward: Toward,
        /// How far, in thousandths of the split; the resize keys' step.
        #[arg(long, default_value_t = termada_tui::control::RESIZE_STEP)]
        step: u16,
    },
    /// Name a pane; an empty name clears it.
    Rename {
        /// The pane.
        pane: String,
        /// Its new name.
        label: String,
    },
    /// Move a pane; its program keeps running.
    Move {
        /// The pane.
        pane: String,
        /// `new-tab`, `new-workspace`, `tab:<id>`, or `workspace:<id>`.
        #[arg(long)]
        to: String,
    },
    /// Continue a copy of a pane's agent conversation in a new tab, with
    /// the agent's own fork; prints the new pane.
    Fork {
        /// The pane.
        pane: String,
    },
    /// Start a pane's agent with a new conversation in a new tab, same
    /// folder; prints the new pane.
    Fresh {
        /// The pane.
        pane: String,
    },
    /// Start a pane's program again in place, as after an upgrade of the
    /// agent: an agent resumes its own conversation. Refused while the
    /// agent is busy.
    Restart {
        /// The panes.
        #[arg(required_unless_present = "idle")]
        panes: Vec<String>,
        /// Every agent here that is idle, instead of naming panes.
        #[arg(long, conflicts_with = "panes")]
        idle: bool,
    },
    /// End a pane's idle agent to free its memory. Its chat keeps its place:
    /// Enter in the pane, `termada pane restart` or a message resumes the
    /// conversation. Refused when anything would be lost.
    Sleep {
        /// The panes.
        #[arg(required = true)]
        panes: Vec<String>,
    },
    /// Get a pane's Claude Code that is not saving its conversation to
    /// save it: saving goes on in its settings, it compacts its
    /// conversation once idle, which saves it as a summary, and starts
    /// again on that. One in Herdr moves here once going live instead.
    Save {
        /// The panes.
        #[arg(required_unless_present = "all")]
        panes: Vec<String>,
        /// Every agent here that is not saving, instead of naming panes.
        #[arg(long, conflicts_with = "panes")]
        all: bool,
    },
    /// Keep a pane's session at the top of its workspace.
    Pin {
        /// The pane.
        pane: String,
        /// Unpin instead.
        #[arg(long)]
        off: bool,
    },
    /// Put a pane's session in a group of related ones, by name; a name no
    /// group has starts one.
    Group {
        /// The pane.
        pane: String,
        /// The group's name.
        #[arg(required_unless_present = "off")]
        name: Option<String>,
        /// Take it out of its group instead.
        #[arg(long, conflicts_with = "name")]
        off: bool,
    },
    /// Rank a pane's session last until its agent works, needs you, or
    /// fails again.
    Settle {
        /// The pane.
        pane: String,
        /// Unsettle instead.
        #[arg(long)]
        off: bool,
    },
    /// Rank a pane's session last for a while; a request still shows.
    Snooze {
        /// The pane.
        pane: String,
        /// `30m`, `1h`, `2d`, `until-needed`, or `off`.
        #[arg(long = "for")]
        duration: String,
    },
    /// Track a GitHub pull request URL on a pane's session.
    ReportPr {
        /// The pane.
        pane: String,
        /// The GitHub pull request URL (`https://github.com/owner/repo/pull/123`).
        url: String,
        /// Optional PR title before the daemon's first live refresh completes.
        #[arg(long)]
        title: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    #[command(flatten)]
    Report(ReportCmd),
}

/// `termada tab …`.
#[derive(Debug, Subcommand)]
pub enum TabCmd {
    /// Open a tab running the login shell.
    New {
        /// The workspace it opens in.
        #[arg(long)]
        workspace: String,
        /// Its name; defaults to its pane's.
        #[arg(long)]
        label: Option<String>,
        /// Its folder; defaults to the workspace's.
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    /// Name a tab; an empty name clears it.
    Rename {
        /// The tab.
        tab: String,
        /// Its new name.
        label: String,
    },
    /// Close a tab and every pane in it.
    Close {
        /// The tab.
        tab: String,
    },
    /// Show a tab in the attached terminal client.
    Focus {
        /// The tab.
        tab: String,
    },
    /// Put a tab at a place among a workspace's tabs.
    Move {
        /// The tab.
        tab: String,
        /// The workspace it ends up in; defaults to its own.
        #[arg(long)]
        workspace: Option<String>,
        /// Its place, counted from 0; past the end means last.
        #[arg(long)]
        index: u32,
    },
    /// Join a tab's panes into another tab, side by side.
    Join {
        /// The tab that goes away.
        tab: String,
        /// The tab that receives its panes.
        #[arg(long)]
        into: String,
    },
}
