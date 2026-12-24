//! The controller: every key, menu item, palette entry, and drag becomes an
//! [`Action`], and this one function turns an action into client state
//! changes plus [`Effect`]s, so no input path can drift from another. Pure:
//! the app runs the effects.

mod actions;
mod archive;
mod bell;
mod briefing;
mod card;
pub(crate) mod checks;
pub(crate) mod chooser;
pub(crate) mod custom;
mod dispatch;
mod files;
mod git;
mod groups;
mod jumps;
mod keys;
mod mouse;
mod navigator;
mod new_chat;
mod panel;
mod plugins;
mod pr;
mod processes;
mod saving;
mod scope;
mod search;
pub(crate) mod settings;
mod storage;
mod undo;
mod worktrees;

pub use plugins::browsed;

use std::path::PathBuf;

use ratatui::layout::{Position, Rect};
use termada_proto::attention::{Attention, Filter, Sort, navigator as attention_order, rank};
use termada_proto::{
    Command, CommandError, DiffScope, Direction, FilesAt, InputEvent, KeyCode, KeyInput, Mods,
    MoveTarget, PaneId, PaneStatus, Query, QueryReply, SessionId, SplitDirection, Steer, TabId,
    TurnId, UiPrompt, UiPromptAnswer, UiPromptKind, WorkspaceId,
};

pub use archive::recovery_key;
pub use briefing::{show as show_briefing, tick as briefing_tick};
pub use card::{card_lost, card_tick, toggle as toggle_card};
pub use custom::edit_file;
pub use git::argv as git_argv;
pub use jumps::tick as jump_tick;
pub use mouse::mouse;
pub use new_chat::NewChatJob;
pub use new_chat::{
    added as machine_added, clone_failed, listed as folders_listed, machines_found, recent_found,
};
pub use panel::shown_top;
pub use panel::{
    REFRESH_MS, comment_note, panel_event, panel_tick, put_back_prompt, refresh_panel,
    restore_question,
};
pub use pr::{on_merge_done as pr_merge_done, pr_list};
pub use scope::{AUTOMATIC, MenuRow, base_rows, latest_turn, menu_rows};
pub use search::{asked as search_asked, lost as search_lost};
pub use storage::storage_done;
pub use undo::{UNDO_MS, status_text as undo_text, undo_tick};
pub use worktrees::{has_choice as worktree_choice, name as worktree_name};

use crate::action::{Action, Sizing, Step};
use crate::copy::{self, CopyOutcome, CopyState, Landing};
use crate::draw::{self, navigator as nav_draw};
use crate::keymap::{KeyOutcome, PrefixState};
use crate::layout::{self, WidthClass};
use crate::links::{self, Link};
use crate::menu::{self, MenuItem, MenuTarget};
use crate::view::{ClientView, Confirmed, Overlay, Prompt, TextTarget, Undoable};
use crate::{palette, select};
pub use dispatch::{
    chat_beside_others, closes_off_screen, dispatch, focused_cwd, open_script_prompt,
    screen_after_close, steer, step_index,
};
use dispatch::{
    command, dispatch_plugin_action, folder_name, longer_side, move_beside, new_tab, new_workspace,
    plugin_action, still_wanted,
};
use keys::{choose, confirmed};
pub use keys::{key, reveal_new};

/// How far one resize-mode step moves a divider, in thousandths.
pub const RESIZE_STEP: u16 = 50;

/// What the move picker opens the palette with: every pane move matches.
const MOVE_PICKER_QUERY: &str = "move pane to ";

/// What to do when a command's reply arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    /// Show the pane the reply names.
    Reveal,
    /// Show the pane the reply names, alone.
    RevealZoomed,
    /// Show the pane the reply names floating over its tab, at this
    /// width and height.
    RevealFloating(
        Option<termada_config::PopupSize>,
        Option<termada_config::PopupSize>,
    ),
    /// Show the pane the reply names once it is in this tab: a moved
    /// pane's reply can come before the news of its move.
    RevealIn(TabId),
    /// Ask for the review panel's diff again once it succeeds.
    RefreshPanel,
    /// Show the recovery key the reply holds; then ask to archive the
    /// session, if one was asked for.
    RecoveryKey(Option<SessionId>),
    /// Put this turn's prompt back in its agent's input once it succeeds.
    PutBackPrompt(TurnId),
    /// Nothing beyond reporting errors.
    Nothing,
}

/// What a query's answer is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryFor {
    /// The pixels of a Kitty graphics image on a pane's screen.
    Image {
        pane: PaneId,
        /// The image's number in the pane.
        image: u32,
    },
    /// Start copy mode over a pane shown `height` rows high.
    CopyMode {
        pane: PaneId,
        /// Its rows on screen.
        height: u16,
        /// The search result to open at, if any.
        at: Option<Landing>,
    },
    /// Open a pane's history in an editor.
    EditScrollback { pane: PaneId },
    /// Show a diff in the review panel, if it still shows this pane,
    /// scope and worktree.
    Diff {
        pane: PaneId,
        /// What was compared.
        scope: DiffScope,
        /// The worktree picked; `None` following the agent.
        place: Option<PathBuf>,
        /// Whether it left out whitespace changes.
        hide_whitespace: bool,
    },
    /// Colour a file in the review panel, if it still shows this pane
    /// and scope and the file's diff is what it was when asked.
    Highlight {
        pane: PaneId,
        /// What was compared.
        scope: DiffScope,
        /// The file.
        path: PathBuf,
        /// [`crate::panel::fingerprint`] of its diff when asked.
        file: u64,
    },
    /// One machine's part of the briefing.
    Briefing,
    /// The messages in an agent pane's chat, for its message strip.
    Chat { pane: PaneId },
    /// The conversations a machine's agents had lately, for New chat's
    /// Recent.
    Recent {
        /// The machine asked, by name.
        machine: String,
    },
    /// One machine's lines for a search of the panes.
    Search {
        /// What was searched for.
        query: String,
        /// The machine asked, by name.
        machine: String,
    },
    /// Ask to restore a turn, once its plan is known.
    RestorePlan { turn: TurnId },
    /// Ask to restore a turn and put its prompt back, once its plan is
    /// known.
    RetryPlan { turn: TurnId },
    /// List files in the Files tab, if it still shows this pane and place.
    Files {
        pane: PaneId,
        /// Where they were read.
        at: FilesAt,
    },
    /// Show a file in the Files tab, if it is still open there.
    FileText {
        pane: PaneId,
        /// Where it was read.
        at: FilesAt,
        /// The file.
        path: PathBuf,
    },
    /// Fill the Files tab's history.
    History { pane: PaneId },
    /// The chat card's branch of this pane.
    Branch { pane: PaneId },
    /// The chat card's commands of this pane.
    Processes { pane: PaneId },
    /// The chat card's pull request of this pane.
    PullRequest { pane: PaneId },
    /// Full pull request details fetched by URL for an open tracked PR.
    TrackedPullRequest { pane: PaneId, url: String },
    /// Full pull request diff for the PR Preview `Code` sub-tab.
    PullRequestDiff { pane: PaneId, url: String },
    /// The GitHub Actions run looked into; the ID tells an old answer apart.
    PrChecks(termada_proto::CommandId),
    /// Open the review base picker.
    Branches { pane: PaneId },
    /// Open the link under a ctrl+click.
    OpenLink {
        pane: PaneId,
        /// Column in the pane.
        x: u16,
        /// Row in the pane.
        y: u16,
    },
}

impl QueryFor {
    /// True when asking the same again makes the earlier answer stale:
    /// the daemon answers questions as each finishes, so only the newest
    /// answer to a diff, a listing or a file is kept.
    pub fn newest_only(&self) -> bool {
        matches!(
            self,
            Self::Diff { .. }
                | Self::Highlight { .. }
                | Self::Files { .. }
                | Self::FileText { .. }
                | Self::History { .. }
                | Self::Branch { .. }
                | Self::Processes { .. }
                | Self::PullRequest { .. }
                | Self::TrackedPullRequest { .. }
                | Self::PullRequestDiff { .. }
                | Self::Branches { .. }
        )
    }
}

/// A program the client starts detached, for a `shell` custom command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnSpec {
    /// The shell command line, run on the panes' machine with its shell.
    pub command: String,
    /// Variables added to the daemon's environment.
    pub env: Vec<(String, String)>,
    /// Where it starts.
    pub cwd: PathBuf,
    /// What the status line calls it if it fails.
    pub label: String,
}

/// Something the app does for the controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Send a command to the daemon.
    Command(Command, After),
    /// Send input to the focused pane.
    Forward(InputEvent),
    /// Leave the client; panes keep running.
    Quit,
    /// Leave the client and forget its view.
    Forget,
    /// Read the config file again and hand it to [`ClientView::set_config`].
    ReloadConfig,
    /// Switch each machine with a newer Termada installed to it.
    Update,
    /// Switch to the next layout.
    NextLayout,
    /// Go back to Termada's own window.
    ResetLayout,
    /// Show a layout stack's next view.
    NextStackView,
    /// Keep the layout choice on disk.
    SaveLayoutChoice,
    /// Try to reach this machine now, by its place in the window's
    /// machines, and say why if it still does not answer.
    TryMachine(usize),
    /// Connect, or update, the agents the bell offers on this machine, by
    /// name.
    Connect(String, crate::view::OfferKind),
    /// Stop offering what the bell offers on this machine, by name.
    NotNow(String, crate::view::OfferKind),
    /// Start `termada triage` for a pane on its machine.
    Triage(PaneId),
    /// Hand the chat in a pane to this agent.
    HandOff(PaneId, termada_agents::AgentId),
    /// Run a plugin action on the machine of the pane it names, else the
    /// focused machine.
    PluginAction(termada_proto::plugin::ActionRun),
    /// This client changed the config file: read it again, keeping the
    /// message shown unless the file has problems.
    ConfigChanged,
    /// Turn reloading the config when it changes on or off.
    ReloadOnChange(bool),
    /// Take mouse events from the host terminal, or leave them to it, as
    /// `mouse_capture` now says.
    MouseCapture,
    /// Ask the daemon something; the answer goes to [`on_query`].
    Query(Query, QueryFor),
    /// Put text on the host's clipboard (OSC 52).
    Clipboard(String),
    /// Send input to a pane, at the size this client shows it.
    Input(PaneId, InputEvent),
    /// Scroll a pane's history by lines (up is positive).
    Scroll(PaneId, i32),
    /// Start a program detached and report a failed exit.
    Spawn(SpawnSpec),
    /// Hand a URL to the host's opener.
    Open(String),
    /// Open a link clicked in `pane`: a localhost link from another
    /// machine's pane opens through a tunnel to that machine.
    OpenLink {
        pane: PaneId,
        /// The link.
        url: String,
    },
    /// Open a port a program in `pane` listens on, here or through a
    /// tunnel from its machine.
    OpenPort {
        pane: PaneId,
        port: termada_proto::Port,
    },
    /// Open the config file in the editor, creating it empty if missing.
    EditConfig(PathBuf),
    /// Make these changes to the config file and load it again.
    SaveSettings(Vec<(String, termada_config::Change)>),
    /// Open a file in the editor beside `pane`, if it exists; a relative
    /// path is taken from the pane's folder.
    OpenPath {
        /// The pane clicked.
        pane: PaneId,
        /// The file as written.
        path: PathBuf,
        /// The line to open at.
        line: Option<u32>,
    },
    /// Save a pane's history to a file and open it with
    /// [`edit_file`].
    EditScrollback {
        pane: PaneId,
        /// Its history.
        text: String,
    },
    /// Send the user's answer to a scriptable UI prompt (`termada prompt`).
    PromptAnswer {
        /// Which machine's daemon asked.
        machine: usize,
        /// Daemon prompt ID.
        id: u64,
        /// The user's answer or cancellation.
        answer: UiPromptAnswer,
    },
    /// Run git for a worktree away from the screen thread.
    Worktree(WorktreeJob),
    /// Add, test, or remove an archive store away from the screen thread.
    Storage(StorageJob),
    /// Ask every connected machine for its briefing and show them as one.
    Briefing,
    /// The briefing closed: mark each machine's part of it seen.
    BriefingSeen,
    /// Find text in one workspace's panes, or every machine's panes, and
    /// hand the answers to [`search_asked`] and [`on_query`].
    SearchText {
        /// What to find.
        query: String,
        /// The workspace, or none for every pane.
        workspace: Option<WorkspaceId>,
    },
    /// New chat's machine work: folders, projects, clones, and pairing.
    NewChat(NewChatJob),
    /// Ask the focused machine for the plugins on GitHub, for the Plugins
    /// page's Browse.
    BrowsePlugins,
    /// Merge (or arm auto-merge on) a pull request on `pane`'s machine via `gh pr merge`.
    PrMerge {
        /// The pane associated with the pull request.
        pane: PaneId,
        /// Canonical PR URL.
        url: String,
        /// Merge method (`Squash`, `Merge`, or `Rebase`).
        method: termada_proto::PrMergeMethod,
        /// Enable GitHub auto-merge (`--auto`) instead of merging immediately.
        auto: bool,
        /// Expected head commit SHA (`--match-head-commit`), when known.
        expected_head_oid: Option<String>,
    },
    /// Run a pull request lifecycle action on `pane`'s machine
    /// (`ready`, `draft`, `update-branch`, `disable-auto`, `close`, `reopen`).
    PrAction {
        /// The pane associated with the pull request.
        pane: PaneId,
        /// Canonical PR URL.
        url: String,
        /// Lifecycle action to execute.
        action: termada_proto::PrLifecycleAction,
    },
    /// Rerun the failed jobs of a pull request's run on `pane`'s machine.
    PrRerun {
        /// The pane associated with the pull request.
        pane: PaneId,
        /// A check of the run.
        target: termada_proto::checks::Target,
    },
}

/// Git work for a worktree workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeJob {
    /// Check out `branch` (or a generated one) of the repository the
    /// workspace's folder is in, and open it as a workspace.
    New {
        /// The workspace whose repository it is.
        workspace: WorkspaceId,
        /// The branch; none for a generated name.
        branch: Option<String>,
        /// What runs there; empty for a shell.
        argv: Vec<String>,
    },
    /// Close the workspace and remove its checkout.
    Remove {
        /// The worktree's workspace.
        workspace: WorkspaceId,
        /// Remove it even with changes.
        force: bool,
    },
}

/// Archive store work, run in this process so a key never crosses the
/// daemon's socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageJob {
    /// Probe `store`, then save it and its key.
    Add {
        store: Box<termada_config::StoreConfig>,
        /// Its key; `None` takes it from the store's AWS profile.
        key: Option<termada_archive::store::Credentials>,
    },
    /// Test a saved store again.
    Probe(String),
    /// Remove a store and its key.
    Remove(String),
}

/// How a [`StorageJob`] came out, for [`storage_done`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageDone {
    /// A store add, by name.
    Added {
        /// The store.
        name: String,
        /// Saved, or why not.
        outcome: Result<(), String>,
    },
    /// A probe, by store name.
    Probed {
        /// The store.
        name: String,
        /// Passed, or why not.
        outcome: Result<(), String>,
    },
    /// A removal, by store name.
    Removed {
        /// The store.
        name: String,
        /// Removed, or why not.
        outcome: Result<(), String>,
    },
}

/// Pasted text goes to whatever has the keys: a text field of an overlay
/// or prompt, else the focused pane. With a list, a confirm question, copy
/// mode, or a focused review panel up, it goes nowhere, so it is never typed
/// into the pane behind them nor read as keys.
pub fn paste(view: &mut ClientView, text: String) -> Vec<Effect> {
    view.jump = None;
    let refuse = |view: &mut ClientView| {
        view.message = Some("close this first to paste".into());
        Vec::new()
    };
    if view.copy.is_some() {
        return refuse(view);
    }
    match view.overlay.as_mut() {
        Some(Overlay::StoreForm(form)) => {
            let form = form.clone();
            storage::paste(view, form, &text);
            return Vec::new();
        }
        Some(Overlay::NewChat(nc)) => {
            let nc = (**nc).clone();
            return new_chat::paste(view, nc, &text);
        }
        Some(
            Overlay::Palette { query, cursor }
            | Overlay::ScopeMenu {
                page: crate::view::ScopePage::Bases { query, .. },
                cursor,
            },
        ) => {
            query.push_str(&one_line(&text));
            *cursor = 0;
            return Vec::new();
        }
        Some(Overlay::Comment { text: typed, .. }) => {
            typed.extend(
                unix_lines(&text)
                    .chars()
                    .filter(|c| *c == '\n' || !c.is_control()),
            );
            return Vec::new();
        }
        Some(Overlay::Navigator) if view.nav.typing => {
            view.nav
                .search
                .get_or_insert_default()
                .push_str(&one_line(&text));
            view.nav.cursor = 0;
            return Vec::new();
        }
        Some(_) => return refuse(view),
        None => {}
    }
    match view.prompt.as_mut() {
        Some(Prompt::Text { text: typed, .. }) => {
            typed.push_str(&one_line(&text));
            return Vec::new();
        }
        Some(Prompt::Script {
            kind: UiPromptKind::Text { .. },
            text: typed,
            ..
        }) => {
            typed.push_str(&one_line(&text));
            return Vec::new();
        }
        Some(Prompt::Confirm { .. } | Prompt::Script { .. }) => {
            return refuse(view);
        }
        None => {}
    }
    if view.panel().is_some_and(|p| p.focused) {
        return refuse(view);
    }
    vec![Effect::Forward(InputEvent::Paste(text))]
}

/// Pasted text with every line break as `\n`; terminals send a pasted
/// break as `\r`.
fn unix_lines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Pasted text for a one-line field: lines joined with spaces, the last
/// line break dropped, and no control characters.
fn one_line(text: &str) -> String {
    unix_lines(text)
        .trim_end_matches('\n')
        .lines()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

/// Handles a query's answer.
pub fn on_query(
    view: &mut ClientView,
    what: QueryFor,
    result: Result<QueryReply, CommandError>,
) -> Vec<Effect> {
    match (what, result) {
        (
            QueryFor::Diff {
                pane,
                scope,
                place,
                hide_whitespace,
            },
            result,
        ) => {
            if hide_whitespace != view.review_hide_whitespace {
                return Vec::new();
            }
            return panel::on_diff(view, (pane, scope, place), result);
        }
        (
            QueryFor::Highlight {
                pane,
                scope,
                path,
                file,
            },
            result,
        ) => return panel::on_highlight(view, (pane, scope), path, file, result),
        (QueryFor::Files { pane, at }, result) => files::on_files(view, pane, &at, result),
        (QueryFor::FileText { pane, at, path }, result) => {
            files::on_file_text(view, pane, &at, &path, result);
        }
        (QueryFor::History { pane }, result) => files::on_history(view, pane, result),
        (QueryFor::Chat { pane }, result) => jumps::on_chat(view, pane, result),
        (
            purpose @ (QueryFor::Branch { .. }
            | QueryFor::Processes { .. }
            | QueryFor::PullRequest { .. }
            | QueryFor::TrackedPullRequest { .. }),
            result,
        ) => {
            card::on_reply(view, purpose, result);
        }
        (QueryFor::PrChecks(id), result) => return checks::reply(view, id, result),
        (QueryFor::PullRequestDiff { pane, url }, result) => {
            pr::on_diff_reply(view, pane, &url, result);
        }
        (QueryFor::Branches { pane }, Ok(QueryReply::Branches(branches))) => {
            scope::on_branches(view, pane, branches);
        }
        (QueryFor::RestorePlan { .. }, Ok(QueryReply::RestorePlan(plan))) => {
            panel::on_restore_plan(view, plan);
        }
        (QueryFor::RetryPlan { .. }, Ok(QueryReply::RestorePlan(plan))) => {
            return panel::on_retry_plan(view, plan);
        }
        (QueryFor::Recent { machine }, Ok(QueryReply::Sessions { hits, .. })) => {
            new_chat::recent_found(view, machine, hits);
        }
        (QueryFor::Search { query, machine }, result) => {
            search::on_found(view, &query, machine, result);
        }
        (QueryFor::CopyMode { pane, height, at }, Ok(QueryReply::Text(text))) => {
            let mut state = CopyState::new(pane, &text, usize::from(height));
            if let Some(at) = &at {
                state.land(at);
            }
            view.copy = Some(state);
        }
        (QueryFor::OpenLink { pane, x, y }, Ok(QueryReply::Text(uri))) => {
            let row = view
                .screens
                .get(&pane)
                .and_then(|s| s.rows.get(usize::from(y)))
                .and_then(|row| {
                    let (text, starts) = select::row_text(row);
                    Some((text, starts.iter().rposition(|s| *s <= x)?))
                });
            // A plugin's link handler takes the link first: the program's
            // own link, else what the click is on, whatever its scheme.
            let clicked = Some(uri.clone()).filter(|u| !u.is_empty()).or_else(|| {
                row.as_ref()
                    .and_then(|(text, col)| links::word_at(text, *col))
            });
            if let Some(run) =
                clicked.and_then(|c| crate::plugin_actions::link(&view.model, pane, &c))
            {
                return vec![Effect::PluginAction(run)];
            }
            if !uri.is_empty() {
                return vec![Effect::OpenLink { pane, url: uri }];
            }
            let link = row.and_then(|(text, col)| links::link_at(&text, col));
            return match link {
                Some(Link::Url(url)) => vec![Effect::OpenLink { pane, url }],
                Some(Link::Path { path, line, .. }) => vec![Effect::OpenPath { pane, path, line }],
                None => Vec::new(),
            };
        }
        (QueryFor::EditScrollback { pane }, Ok(QueryReply::Text(text))) => {
            // The screen's empty rows below the last output are not history.
            let text = format!("{}\n", text.trim_end());
            return vec![Effect::EditScrollback { pane, text }];
        }
        (_, Ok(other)) => view.message = Some(format!("unexpected answer: {other:?}")),
        (_, Err(e)) => view.message = Some(e.to_string()),
    }
    Vec::new()
}
