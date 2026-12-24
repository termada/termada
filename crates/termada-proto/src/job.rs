//! Work a client asks of the machine its panes run on: anything that reads
//! or writes that machine's files or starts its programs. The client may be
//! on another machine, so it never does this work itself.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ids::{PaneId, WorkspaceId};

/// One piece of machine work, answered by [`JobDone`] or a reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Job {
    /// Check out `branch` (or a generated one) of the repository the
    /// workspace's folder is in, under `[worktrees] directory`.
    WorktreeNew {
        /// The workspace whose repository it is.
        workspace: WorkspaceId,
        /// The branch; none for a generated name.
        branch: Option<String>,
    },
    /// Close a worktree's workspace and remove its checkout.
    WorktreeRemove {
        /// The worktree's workspace.
        workspace: WorkspaceId,
        /// Remove it even with changes.
        force: bool,
    },
    /// Clone `url` into `dest`.
    Clone {
        /// The repository.
        url: String,
        /// The new folder.
        dest: PathBuf,
    },
    /// Save a pane's history where only this user can read it.
    SaveText {
        /// The pane it came from.
        pane: PaneId,
        text: String,
    },
    /// Find a file a pane printed: `~` is the machine's home, a relative
    /// path is from the pane's folder.
    ResolveFile {
        /// The pane it was clicked in.
        pane: PaneId,
        /// The path as printed.
        path: PathBuf,
    },
    /// The machine's config file, created empty when missing, for editing
    /// in a pane.
    ConfigFile,
    /// Run a custom shell command with no terminal; answered when it ends.
    Spawn {
        /// Its folder.
        cwd: PathBuf,
        /// The shell command line.
        command: String,
        /// Variables set for it.
        env: Vec<(String, String)>,
    },
    /// Open a Termada Link invitation for another device.
    Invite {
        /// The device may only look.
        view: bool,
    },
    /// Keep a file a device sent, such as a pasted image, in the pane's
    /// session folder; answered with its path.
    PutAttachment {
        /// The pane it is for.
        pane: PaneId,
        /// Its file name; anything but letters, digits, `.`, `_`, and `-`
        /// is dropped.
        name: String,
        /// Its bytes.
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    /// Run a plugin action on the machine; answered by `JobDone::Ran` once
    /// it has started, or why it could not.
    PluginAction(crate::plugin::ActionRun),
    /// Where each agent's detection rules come from; with `check`, after
    /// checking the signed catalog now.
    Rules {
        /// Check the catalog first.
        check: bool,
    },
    /// Whether a build other than the running one is installed on the
    /// machine; answered by `JobDone::Installed`.
    UpdateCheck,
    /// One piece of a build sent to the machine, in order from offset 0.
    /// Each but the last is answered by `JobDone::Ran`; the last, once the
    /// whole file checks and runs and is installed in place of the
    /// machine's, by `JobDone::Installed`. Switching to it is `Update`.
    InstallPart(InstallPart),
    /// The machine's values for the tab row's right side, in order;
    /// answered by `JobDone::Status`. A command runs when it is due, with
    /// `env` and in `cwd`, and its last answer stands until then.
    Status {
        /// The values.
        items: Vec<StatusItem>,
        /// Variables each command gets.
        env: Vec<(String, String)>,
        /// Where commands run; the home folder when none.
        cwd: Option<PathBuf>,
    },
    /// Restart the machine's Termada from the build installed there,
    /// keeping every pane; answered once that has started.
    Update,
    /// The agents on the machine that `termada connect` would connect or
    /// bring up to date, less those the user said not now to; answered by
    /// `JobDone::Unconnected`.
    Unconnected,
    /// Connect these agents, as `termada connect` does; answered by a
    /// notice.
    Connect {
        /// The agents, such as `claude`.
        agents: Vec<String>,
    },
    /// Stop offering to connect these agents; answered by
    /// `JobDone::Unconnected` with the rest.
    NotNow { agents: Vec<String> },
    /// Run `termada triage` for this pane: an agent in a pane beside it
    /// works through what went wrong with the user; answered by a notice
    /// once the agent has its playbook.
    Triage {
        /// The pane in trouble.
        pane: crate::PaneId,
    },
    /// Hand the chat in this pane to another agent in its own tab; answered
    /// by `JobDone::Handed` once that agent has the offer. Daemons from
    /// [`crate::HANDOFF_JOB_MINOR`] take it.
    Handoff {
        /// The chat's pane.
        pane: PaneId,
        /// The agent to take over, such as `claude`.
        agent: String,
    },
    /// The folders in `dir`, where `~` is the machine's home; answered by
    /// `JobDone::Folders`.
    Folders {
        /// The folder to list.
        dir: PathBuf,
    },
    /// Make the folder `path` and its parents, where `~` is the machine's
    /// home; answered by `JobDone::Open`.
    MakeFolder {
        /// The new folder.
        path: PathBuf,
    },
    /// Make the new folder `path`, where `~` is the machine's home, with a
    /// git repository in it; answered by `JobDone::Open`. Daemons from
    /// [`crate::NEW_PROJECT_MINOR`] take it.
    NewProject {
        /// The new folder, which must not be there yet.
        path: PathBuf,
    },
    /// Each agent Termada can install or update on the machine, as it is
    /// there; with `latest`, also the newest version on offer, which asks
    /// the network. Answered by `JobDone::Tools`.
    Tools {
        /// Ask what the newest version is.
        latest: bool,
    },
    /// The plugins published on GitHub under the `termada-plugin` topic,
    /// most starred first, as the machine finds them; answered by
    /// `JobDone::PluginListings`.
    PluginListings,
    /// Install `agent` on the machine for the user; answered by a notice.
    ToolInstall {
        /// The agent, such as `codex`.
        agent: String,
    },
    /// Update these agents on the machine, each the way it was installed,
    /// or with none, every one a newer version is on offer for; their
    /// chats start again on the new version once idle. Answered by a
    /// notice.
    ToolUpdate {
        /// The agents, such as `claude`.
        agents: Vec<String>,
    },
    /// A piece of the build this machine runs, from `offset`, for another
    /// machine on the same system and processor; answered by
    /// `JobDone::BuildPiece`. Daemons from [`crate::RELAY_MINOR`] take it.
    ReadBuild {
        /// Where the piece starts in the file.
        offset: u64,
    },
    /// Merge a pull request through `gh pr merge` on the pane's machine;
    /// answered by `JobDone::Notice`. Daemons from [`crate::PR_PREVIEW_MINOR`]
    /// take it.
    PrMerge {
        /// The pane associated with the pull request.
        pane: PaneId,
        /// The pull request's canonical URL.
        url: String,
        /// Whether to squash, create a merge commit, or rebase.
        method: crate::PrMergeMethod,
        /// Enable GitHub auto-merge (`--auto`) instead of merging immediately.
        #[serde(default)]
        auto: bool,
        /// Expected head commit SHA (`--match-head-commit`), rejecting the
        /// merge if new commits landed after the preview loaded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_head_oid: Option<String>,
    },
    /// Run a pull request lifecycle action (`gh pr ready`, `--undo`,
    /// `update-branch`, `merge --disable-auto`, `close`, `reopen`) on the
    /// pane's machine; answered by `JobDone::Notice`.
    PrAction {
        /// The pane associated with the pull request.
        pane: PaneId,
        /// The pull request's canonical URL.
        url: String,
        /// Which lifecycle action to run.
        action: crate::PrLifecycleAction,
    },
    /// Rerun the failed jobs of a pull request's GitHub Actions run (`gh run
    /// rerun --failed`); answered by `JobDone::Notice`. Daemons from
    /// [`crate::PR_CHECKS_MINOR`] take it.
    PrRerun {
        /// The pane associated with the pull request.
        pane: PaneId,
        /// A check of the run.
        target: crate::checks::Target,
    },
}

/// The most bytes of a build a single job carries.
pub const BUILD_PIECE: usize = 4 * 1024 * 1024;

/// A piece of a build sent to a machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallPart {
    /// The system and processor the build is for, as [`crate::target`]
    /// names them; a machine on others refuses it.
    pub target: String,
    /// The whole file's size in bytes.
    pub total: u64,
    /// The whole file's SHA-256, in hex.
    pub sha256: String,
    /// Where this piece starts in the file.
    pub offset: u64,
    /// The piece.
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
}

/// What a finished [`Job`] gives back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobDone {
    /// A folder to open as a workspace.
    Open {
        /// The folder.
        path: PathBuf,
        /// The workspace's name; none for the folder's name.
        label: Option<String>,
        /// How many local files a new worktree got from its main
        /// checkout; older daemons leave it out.
        #[serde(default)]
        copied: usize,
    },
    /// Something to tell the user.
    Notice(String),
    /// A file on the machine.
    File(PathBuf),
    /// The command ended successfully.
    Ran,
    /// The pane of the agent that a chat was offered to.
    Handed(PaneId),
    /// An open invitation.
    Invited {
        /// The code as shown, `XXXX-XXXX-XXXX-XXXX-XXXX`.
        code: String,
        /// The UDP port the machine listens on.
        port: u16,
        /// When it closes (Unix milliseconds).
        until_ms: i64,
    },
    /// Each agent's detection rules.
    Rules(RulesReport),
    /// What `Job::UpdateCheck` found.
    Installed {
        /// A build other than the running one is installed and ready.
        ready: bool,
        /// That build's name, when it gives one.
        build: Option<String>,
        /// A published release newer than the running build, by version,
        /// while the daemon checks for one; older daemons leave it out.
        #[serde(default)]
        released: Option<String>,
    },
    /// What `Job::Status` found: each item's value, none when it has
    /// none yet or its command failed.
    Status(Vec<Option<String>>),
    /// The agents to offer to connect.
    Unconnected(Vec<Unconnected>),
    /// What `Job::Folders` found.
    Folders {
        /// The folder listed, as asked.
        dir: PathBuf,
        /// The names of the folders in it, sorted; at most
        /// [`FOLDERS_LIMIT`].
        names: Vec<String>,
        /// It is not a folder there.
        missing: bool,
        /// The folders in it that are git repositories.
        #[serde(default)]
        repos: Vec<Repo>,
        /// Why it could not be read, when it is a folder that could not.
        #[serde(default)]
        unreadable: Option<String>,
    },
    /// What `Job::Tools` found, in Termada's order.
    Tools(Vec<Tool>),
    /// What `Job::PluginListings` found, most starred first.
    PluginListings(Vec<crate::plugin::PluginListing>),
    /// A piece of this machine's build.
    BuildPiece {
        /// The whole file's size in bytes.
        total: u64,
        /// The whole file's SHA-256, in hex, on the first piece.
        sha256: Option<String>,
        /// The piece.
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
}

/// The most folder names `Job::Folders` gives back.
pub const FOLDERS_LIMIT: usize = 500;

/// A folder that is a git repository, as `Job::Folders` found it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repo {
    /// The folder's name.
    pub name: String,
    /// The branch it is on; `None` when it is on no branch.
    pub branch: Option<String>,
    /// When its git state last changed, in milliseconds since 1970.
    pub changed_ms: Option<i64>,
}

/// An agent on the machine that is not connected to Termada, or is
/// connected by an older Termada.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unconnected {
    /// The agent, such as `claude`.
    pub agent: String,
    /// Its name for people, such as "Claude Code".
    pub name: String,
    /// Connected by an older Termada; connecting updates it.
    pub outdated: bool,
}

/// An agent Termada can install or update, as it is on one machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tool {
    /// The agent, such as `claude`.
    pub agent: String,
    /// Its name for people, such as "Claude Code".
    pub name: String,
    /// It is on the machine.
    pub installed: bool,
    /// The version there, when it says one.
    pub version: Option<String>,
    /// What installed it, such as "mise" or "npm"; none when that is not
    /// known.
    pub by: Option<String>,
    /// The newest version on offer, when asked for and known.
    pub latest: Option<String>,
    /// Termada can install it here: it is missing and an installer it
    /// needs is on the machine.
    pub can_install: bool,
    /// Termada can update it here, the way it was installed.
    pub can_update: bool,
    /// What Termada would install it with here, such as "npm", while it
    /// is missing and can be installed.
    #[serde(default)]
    pub how: Option<String>,
    /// Why Termada cannot install it here, while it is missing.
    #[serde(default)]
    pub why_not: Option<String>,
    /// An install of it is running here.
    #[serde(default)]
    pub installing: bool,
}

impl Tool {
    /// A newer version than the one there is on offer.
    pub fn behind(&self) -> bool {
        match (&self.version, &self.latest) {
            (Some(have), Some(latest)) => self.can_update && newer_version(latest, have),
            _ => false,
        }
    }
}

/// Whether dotted version `a` is newer than `b` (`1.10 > 1.9`,
/// `1.0 == 1`); a part that is not a number counts as 0.
pub fn newer_version(a: &str, b: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> {
        let mut p: Vec<u64> = v.split('.').map(|s| s.parse().unwrap_or(0)).collect();
        while p.last() == Some(&0) {
            p.pop();
        }
        p
    };
    parts(a) > parts(b)
}

/// Where each agent's detection rules come from, and the last catalog check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesReport {
    /// When the catalog was last checked (Unix milliseconds).
    pub checked_ms: Option<i64>,
    /// What came of that check, in a sentence.
    pub outcome: Option<String>,
    /// Each agent, in catalog order.
    pub agents: Vec<AgentRules>,
}

/// One agent's detection rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRules {
    /// The agent, such as `claude`.
    pub agent: String,
    /// The manifest's version, when it has one.
    pub version: Option<String>,
    /// Where they come from.
    pub from: RulesFrom,
}

/// Where an agent's detection rules come from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RulesFrom {
    /// Built into this Termada.
    BuiltIn,
    /// The signed catalog.
    Catalog,
    /// A local manifest file.
    File(PathBuf),
}

/// A value on the tab row's right side that the machine works out.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StatusItem {
    /// The machine's host name.
    Hostname,
    /// The machine's local time, in this strftime format.
    Datetime(String),
    /// The last line a shell command printed.
    Command {
        /// Run with `sh -lc`.
        command: String,
        /// Seconds between runs; a run never overlaps the one before.
        every: u32,
        /// Seconds a run may take before it is stopped and the value
        /// cleared.
        timeout: u32,
    },
}
