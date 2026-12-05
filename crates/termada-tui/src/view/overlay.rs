//! Offers, prompts and the overlays that sit on top of the window.

use super::*;

/// What the bell offers to do for a machine's agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferKind {
    /// Connect them to Termada.
    Connect,
    /// Update them to the newer version on offer.
    Update,
}

/// A machine's agents that are not connected to Termada, or have a newer
/// version on offer, which the bell offers to connect or update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectOffer {
    /// What it offers.
    pub what: OfferKind,
    /// The machine, by name.
    pub machine: String,
    /// Its agents to connect, in Termada's order.
    pub agents: Vec<Unconnected>,
    /// When it was first offered (Unix milliseconds).
    pub since_ms: i64,
    /// True from Connect or Update until the machine answers.
    pub connecting: bool,
}

/// What the bottom line is asking for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prompt {
    /// A line of text: a new name, a commit message.
    Text {
        /// What the text is for.
        target: TextTarget,
        /// The text so far.
        text: String,
        /// The cells of the name being renamed in place, when it was
        /// double-clicked; `None` asks in a box in the middle.
        at: Option<Rect>,
    },
    /// A yes or no question before closing something.
    Confirm {
        question: String,
        /// What happens on yes.
        on_yes: Confirmed,
    },
    /// A scriptable native UI prompt (`termada prompt`).
    Script {
        /// Daemon prompt ID to answer.
        id: u64,
        /// Machine index that sent the prompt.
        machine: usize,
        /// Heading shown in the box.
        title: String,
        /// Optional explanatory text.
        message: Option<String>,
        /// Confirm, text, or choice.
        kind: termada_proto::UiPromptKind,
        /// Typed text for `UiPromptKind::Text`.
        text: String,
        /// Highlighted choice index for `UiPromptKind::Choice`.
        cursor: usize,
    },
}

/// What a text prompt is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextTarget {
    /// A new tab in this workspace (`prompt_new_tab_name`).
    NewTab(WorkspaceId),
    /// A new workspace (`prompt_new_workspace_name`).
    NewWorkspace,
    /// The project New chat makes for folder `path` on `machine`, which
    /// then runs `argv` (`prompt_new_workspace_name`).
    NewChatFolder {
        /// The machine, by name.
        machine: String,
        /// The folder; `~` is the machine's home.
        path: String,
        /// What the chat runs; empty for a shell.
        argv: Vec<String>,
    },
    /// The name of a new project New chat makes in folder `parent` on
    /// `machine`, which then runs `argv`.
    NewProject {
        /// The machine, by name.
        machine: String,
        /// The folder it goes in; `~` is the machine's home.
        parent: String,
        /// What the chat runs; empty for a shell.
        argv: Vec<String>,
    },
    /// The folder New chat clones `url` into on `machine`, which then runs
    /// `argv`.
    CloneInto {
        /// The machine, by name.
        machine: String,
        /// The repository.
        url: String,
        /// What the chat runs; empty for a shell.
        argv: Vec<String>,
    },
    /// The branch for a new worktree of this workspace's repository.
    NewWorktree(WorkspaceId),
    /// A workspace.
    Workspace(WorkspaceId),
    /// A tab.
    Tab(TabId),
    /// A pane.
    Pane(PaneId),
    /// The commit message for a git step that starts by committing, in
    /// the repository this pane is in.
    Commit(PaneId, GitAction),
    /// Text to find in this workspace's panes, or every pane.
    Search(Option<WorkspaceId>),
    /// A pairing code from `termada machine invite` on another machine.
    PairCode,
}

/// What a confirmed prompt does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirmed {
    /// Close a workspace.
    CloseWorkspace(WorkspaceId),
    /// Close a worktree workspace and remove its checkout.
    RemoveWorktree(WorkspaceId),
    /// Close a tab.
    CloseTab(TabId),
    /// Close a pane.
    ClosePane(PaneId),
    /// Restore a turn's files, as listed when asked.
    RestoreTurn {
        turn: TurnId,
        /// The files the question listed.
        files: Vec<PathBuf>,
        /// The worktree they are in.
        place: Option<PathBuf>,
        /// Then put the turn's prompt back in the agent's input.
        retry: bool,
    },
    /// Undo a turn's restore.
    UndoRestore(TurnId),
    /// Run a git step in the repository this pane is in.
    Git(PaneId, GitAction),
    /// Stop a command running in this pane, by its process ID.
    StopProcess(PaneId, u32),
    /// Archive a session; its pane closes.
    ArchiveSession(SessionId),
    /// Delete an archived session's record.
    DeleteArchived(SessionId),
    /// Remove an archive store and its key.
    RemoveStore(String),
    /// Uninstall a plugin in a pane beside `pane`; its config stays.
    RemovePlugin {
        /// The plugin's id.
        id: String,
        /// The pane the uninstall opens beside.
        pane: PaneId,
    },
    /// Get these agents, which save no transcript, to save their
    /// conversations.
    SaveNotSaving(Vec<PaneId>),
}

/// An overlay drawn over the panes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Overlay {
    /// The chat card of `pane`, dropped down from its button.
    Card {
        /// The chat.
        pane: PaneId,
        /// The highlighted row, among those that act.
        cursor: usize,
        /// The row currently under the mouse pointer, among all card rows.
        hover: Option<usize>,
        /// True while the git button's other steps show.
        more: bool,
        /// True while collapsed merged/closed pull requests are expanded.
        settled_prs: bool,
    },
    /// The review panel's key list, for its tab.
    PanelKeys,
    /// The workspace list, with the highlighted row.
    Picker(usize),
    /// The navigator has the keys.
    Navigator,
    /// A right-click menu for `target`, opened at `at`; `cursor` is the
    /// highlighted item at each open level.
    Menu {
        /// What the menu acts on.
        target: MenuTarget,
        /// Where it opened.
        at: Position,
        /// The highlighted item per level.
        cursor: Vec<usize>,
    },
    /// The shown workspace's tabs, with the highlighted row.
    TabPicker(usize),
    /// What a new split of the focused pane opens: a shell or a new agent,
    /// or, with `agents`, which agent from another tab moves in.
    SplitChooser {
        /// Which way the focused pane splits.
        direction: SplitDirection,
        /// True while the agents from other tabs are listed.
        agents: bool,
        /// The highlighted row.
        cursor: usize,
    },
    /// The bell's list, with the highlighted item.
    Bell {
        /// The highlighted item, an index into [`crate::bell::items`].
        cursor: usize,
    },
    /// The command palette.
    Palette {
        /// What was typed.
        query: String,
        /// The highlighted row of the filtered list.
        cursor: usize,
    },
    /// Settings: every setting and key, and the config file.
    Settings(Box<SettingsPage>),
    /// The archive stores and the default rule, with the highlighted store.
    Storage {
        /// The highlighted store.
        cursor: usize,
    },
    /// Adding an archive store.
    StoreForm(StoreForm),
    /// The review panel's scope menu, inside the panel.
    ScopeMenu {
        /// The page shown.
        page: ScopePage,
        /// The highlighted row.
        cursor: usize,
    },
    /// The archive's recovery key, shown until the user says it is
    /// written down.
    RecoveryKey {
        /// The key, in groups.
        key: String,
        /// The session to archive once it is saved.
        then: Option<SessionId>,
    },
    /// What happened since the user last looked, with the highlighted
    /// item.
    Briefing {
        /// The daemon's briefing.
        briefing: Box<Briefing>,
        /// The highlighted item, an index into its items.
        cursor: usize,
        /// When it was last asked for (Unix milliseconds).
        asked_ms: i64,
    },
    /// Lines found by a search of the panes' history.
    Found(Box<Found>),
    /// Writing a review comment.
    Comment {
        /// What it is on, or the comment being edited.
        target: CommentTarget,
        /// What was typed.
        text: String,
    },
    /// Starting a chat: the project, the machine, and the agent.
    NewChat(Box<NewChat>),
    /// The focused machine's plugins, one plugin, or the plugins on
    /// GitHub.
    Plugins(Box<PluginsPage>),
    /// Reviewing and selecting a pull request's failing checks and comments
    /// before sending or queuing them for the agent.
    PrFeedback(Box<PrFeedbackState>),
}

/// State for the pull request feedback triage overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrFeedbackState {
    /// The pane whose branch pull request is being reviewed.
    pub pane: PaneId,
    /// Pull request number.
    pub pr_number: u64,
    /// Pull request title.
    pub pr_title: String,
    /// Pull request web URL, used as fallback when an item has no direct URL.
    pub pr_url: String,
    /// Repository top folder, needed when queuing comments on the branch diff.
    pub top: Option<PathBuf>,
    /// Snapshot of failing checks and comments, in display order.
    pub items: Vec<FeedbackItem>,
    /// Highlighted row index within the currently visible items.
    pub cursor: usize,
    /// When true, include resolved, outdated, and automated bot summary comments.
    pub show_all: bool,
    /// When true, expand collapsed `<details>` blocks in the current comment preview.
    pub expand_details: bool,
    /// Vertical scroll offset in lines for the detail pane.
    pub detail_scroll: usize,
}

impl PrFeedbackState {
    /// Indices into `self.items` that are currently visible.
    pub fn visible_indices(&self) -> Vec<usize> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| self.show_all || !item.is_settled())
            .map(|(i, _)| i)
            .collect()
    }

    /// The currently highlighted item, if any.
    pub fn current(&self) -> Option<&FeedbackItem> {
        let visible = self.visible_indices();
        let idx = *visible.get(self.cursor.min(visible.len().saturating_sub(1)))?;
        self.items.get(idx)
    }

    /// Number of checked items among currently visible items.
    pub fn checked_visible_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.checked && (self.show_all || !item.is_settled()))
            .count()
    }

    /// Number of hidden resolved, outdated, or automated bot comments when
    /// `show_all` is false.
    pub fn settled_count(&self) -> usize {
        self.items.iter().filter(|item| item.is_settled()).count()
    }

    /// True when any hidden item is an automated bot summary comment.
    pub fn has_automated_hidden(&self) -> bool {
        self.items.iter().any(|item| {
            matches!(
                item.kind,
                FeedbackKind::Conversation {
                    automated: true,
                    ..
                }
            )
        })
    }
}

/// What kind of item is listed in [`PrFeedbackState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedbackKind {
    /// A failing CI check.
    Check { name: String },
    /// An inline review comment on a file and optional line.
    Inline {
        author: String,
        path: PathBuf,
        line: Option<u32>,
        hunk: Vec<String>,
        resolved: bool,
        outdated: bool,
    },
    /// A PR review body or general conversation comment.
    Conversation { author: String, automated: bool },
}

/// One failing check or review comment shown in the PR feedback overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedbackItem {
    /// Whether this item is a check, inline comment, or general comment.
    pub kind: FeedbackKind,
    /// Full body text (or failure summary for a check).
    pub body: String,
    /// When written (Unix milliseconds), or 0 for checks.
    pub at_ms: i64,
    /// Direct web URL for opening in the browser.
    pub url: Option<String>,
    /// True when selected for Send or Queue.
    pub checked: bool,
}

impl FeedbackItem {
    /// True when the item is hidden by default (resolved/outdated thread or
    /// automated bot timeline summary).
    pub fn is_settled(&self) -> bool {
        matches!(
            self.kind,
            FeedbackKind::Inline { resolved: true, .. }
                | FeedbackKind::Inline { outdated: true, .. }
                | FeedbackKind::Conversation {
                    automated: true,
                    ..
                }
        )
    }
}

/// The Settings page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SettingsPage {
    /// The highlighted area, in `settings::areas()`.
    pub area: usize,
    /// The highlighted row of the area, or of the search's matches.
    pub cursor: usize,
    /// The rows have the keys, not the areas.
    pub on_rows: bool,
    /// What is typed after `/`, while searching every area.
    pub search: Option<String>,
    /// Letters go to the search, not to the highlighted row.
    pub typing: bool,
    /// Opened on Keys to find a key: Esc closes the page from the search.
    pub keys_first: bool,
    /// What the highlighted row is doing.
    pub mode: SettingsMode,
}

/// What the Settings page's highlighted row is doing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SettingsMode {
    /// Nothing: keys move and choose.
    #[default]
    Browse,
    /// Choosing one of its choices.
    Pick {
        /// The highlighted choice.
        cursor: usize,
    },
    /// Typing its value.
    Type {
        /// What is typed.
        text: String,
    },
    /// Waiting for the keys to give an action.
    Record {
        /// Add them to its keys, instead of replacing them.
        add: bool,
        /// The prefix was pressed: the next key follows it.
        after_prefix: bool,
    },
    /// Asking whether to take keys from the action that has them.
    Take {
        /// The keys the action will have.
        keys: Vec<String>,
        /// The key taken.
        key: String,
        /// The config name of the action that has it.
        from: &'static str,
    },
}

/// The Plugins page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginsPage {
    /// What it shows.
    pub at: PluginsAt,
    /// The highlighted row.
    pub cursor: usize,
    /// What Browse found, kept while the page is open.
    pub browse: Browse,
}

/// What the Plugins page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginsAt {
    /// Every plugin, under a row that opens Browse.
    List,
    /// One plugin, by id: its details and what can be done with it.
    Plugin(String),
    /// The plugins published on GitHub.
    Browse,
}

/// Where Browse's search stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Browse {
    /// Not asked yet.
    NotAsked,
    /// Asked; the machine is searching.
    Asking,
    /// What the search found, most starred first.
    Found(Vec<termada_proto::plugin::PluginListing>),
    /// Why the search failed.
    Failed(String),
}

/// A popup's pane, drawn floating over the other panes of its tab,
/// centred, at its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Floating {
    pub pane: PaneId,
    /// Its width, border included; half the panes' when `None`.
    pub width: Option<PopupSize>,
    /// Its height, border included; half the panes' when `None`.
    pub height: Option<PopupSize>,
}
