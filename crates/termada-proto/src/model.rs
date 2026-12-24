//! The records the daemon keeps, as every client sees them.
//!
//! The daemon changes these only by applying events. Clients hold a copy built
//! from a snapshot plus the events after it.

mod layout;
mod session;

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::agent_message::{AgentMessage, MessageStatus};
use crate::archive::ArchivedSession;
use crate::comment::Comment;
use crate::ids::{CommentId, MessageId, PaneId, RequestId, SessionId, TabId, TurnId, WorkspaceId};
use crate::plan::Plan;
use crate::request::Request;
use crate::screen::Size;
use crate::turn::Turn;
pub use layout::{Direction, Layout, SplitDirection, split_permille};
pub use session::{Group, Session, Subagent, Usage, task_title};

/// Everything the daemon knows about layout and sessions.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Model {
    /// Workspaces by ID.
    pub workspaces: BTreeMap<WorkspaceId, Workspace>,
    /// Workspace order for the manual sort.
    pub workspace_order: Vec<WorkspaceId>,
    /// Tabs by ID.
    pub tabs: BTreeMap<TabId, Tab>,
    /// Panes by ID.
    pub panes: BTreeMap<PaneId, Pane>,
    /// Sessions by ID.
    pub sessions: BTreeMap<SessionId, Session>,
    /// Requests by ID: open ones, and resolved ones from the last day.
    #[serde(default)]
    pub requests: BTreeMap<RequestId, Request>,
    /// Turns by ID: the newest `TURNS_KEPT` per session, kept after the
    /// session's pane closes.
    #[serde(default)]
    pub turns: BTreeMap<TurnId, Turn>,
    /// Review comments by ID: queued and on their way, and delivered ones
    /// from the last day.
    #[serde(default)]
    pub comments: BTreeMap<CommentId, Comment>,
    /// Messages between agents by ID: waiting and typed ones, and delivered
    /// and failed ones from the last day.
    #[serde(default)]
    pub messages: BTreeMap<MessageId, AgentMessage>,
    /// Prompts given later, by name.
    #[serde(default)]
    pub schedules: BTreeMap<String, crate::Schedule>,
    /// Archived sessions by ID: in a bundle, with their panes closed.
    #[serde(default)]
    pub archived: BTreeMap<SessionId, ArchivedSession>,
    /// The user confirmed they saved the archive's recovery key; until
    /// then nothing is archived.
    #[serde(default)]
    pub archive_key_saved: bool,
    /// When the briefing the user last closed was built; the next one
    /// starts there.
    #[serde(default)]
    pub briefing_seen_ms: Option<i64>,
    /// Devices paired over Termada Link, by key fingerprint.
    #[serde(default)]
    pub peers: BTreeMap<String, crate::peer::Peer>,
    /// The git branch of each workspace's folder, read by the daemon. A
    /// workspace outside a repository has no entry.
    #[serde(default)]
    pub git: BTreeMap<WorkspaceId, WorkspaceGit>,
    /// The branch of each agent pane's folder where it is not its
    /// workspace's, read by the daemon.
    #[serde(default)]
    pub pane_git: BTreeMap<PaneId, String>,
    /// The plugins this machine runs, by id.
    #[serde(default)]
    pub plugins: BTreeMap<String, crate::plugin::Plugin>,
    /// Each plugin's most recent failure, until it is installed again.
    #[serde(default)]
    pub plugin_failures: BTreeMap<String, crate::plugin::PluginFailure>,
    /// The view a plugin set on the agents list, if one is on.
    #[serde(default)]
    pub agent_view: Option<crate::agent_view::AgentView>,
}

impl Model {
    /// The conversation `pane`'s agent resumes when it starts again here:
    /// its own, unless another pane holds it (see [`Self::sharing`]). Of
    /// the panes that name one conversation, the lower ID holds it. `None`
    /// when it has none, or another pane holds it.
    pub fn own_conversation(&self, pane: PaneId) -> Option<&str> {
        let s = self.session_in(pane)?;
        s.agent.as_ref()?;
        let id = s.agent_session_id.as_deref()?;
        let taken = self.sharing(pane).into_iter().any(|other| other < pane);
        (!taken).then_some(id)
    }

    /// The other running panes whose agent resumed the same conversation as
    /// `pane`'s. Each writes its own thread into that one conversation, and
    /// an agent resuming it opens only the newest thread, so all but one of
    /// them would lose theirs.
    pub fn sharing(&self, pane: PaneId) -> Vec<PaneId> {
        let Some(s) = self.session_in(pane) else {
            return Vec::new();
        };
        let (Some(agent), Some(id)) = (s.agent.as_deref(), s.agent_session_id.as_deref()) else {
            return Vec::new();
        };
        self.panes
            .values()
            .filter(|other| {
                other.id != pane
                    && matches!(other.status, PaneStatus::Running { .. })
                    && self.sessions.get(&other.session).is_some_and(|o| {
                        o.agent.as_deref() == Some(agent)
                            && o.agent_session_id.as_deref() == Some(id)
                    })
            })
            .map(|other| other.id)
            .collect()
    }

    /// The offer of `source`'s chat to another agent whose pane still runs,
    /// unless `source` did anything since.
    pub fn handoff_from(&self, source: &Session) -> Option<&AgentMessage> {
        self.messages.values().find(|m| {
            m.status != MessageStatus::Failed
                && m.from
                    .as_ref()
                    .is_some_and(|from| from.session == source.id)
                && m.handoff.as_ref().is_some_and(|h| h.current(self, source))
                && self
                    .sessions
                    .get(&m.to)
                    .and_then(|s| self.panes.get(&s.pane))
                    .is_some_and(|p| matches!(p.status, PaneStatus::Running { .. }))
        })
    }

    /// True when nothing of the agent's turn is left to run or to answer, so
    /// another agent can take the chat over. A turn that failed, such as at a
    /// usage limit, is over too.
    pub fn at_rest(&self, session: &Session) -> bool {
        matches!(session.activity, AgentState::Idle | AgentState::Failed)
            && session.pending.is_none()
            && !session.awaits_background()
    }

    /// The newest chat offered to the agent now in `session`.
    pub fn handoff_to(&self, session: &Session) -> Option<&AgentMessage> {
        self.messages_to(session.id).into_iter().rfind(|m| {
            m.status != MessageStatus::Failed
                && m.handoff
                    .as_ref()
                    .is_some_and(|h| session.agent.as_ref() == Some(&h.agent))
        })
    }

    /// The session shown in a pane.
    pub fn session_in(&self, pane: PaneId) -> Option<&Session> {
        self.panes
            .get(&pane)
            .and_then(|p| self.sessions.get(&p.session))
    }

    /// Why `name` cannot name the agent in `pane`: [`name_refusal`]'s
    /// reasons, or another pane's name already. Adapted from Herdr's
    /// `src/app/agents.rs` (`agent_name_conflicts`; Copyright Herdr
    /// contributors, Apache-2.0; see NOTICE).
    pub fn agent_name_refusal(&self, pane: PaneId, name: &str) -> Option<String> {
        if let Some(refusal) = name_refusal(name, "an agent") {
            return Some(refusal);
        }
        self.panes
            .values()
            .find(|o| o.id != pane && o.label.as_deref() == Some(name))
            .map(|other| format!("pane {} is already named {name}", other.id))
    }

    /// The running panes whose agents say they save no transcript.
    pub fn not_saving(&self) -> Vec<PaneId> {
        self.panes
            .values()
            .filter(|p| {
                matches!(p.status, PaneStatus::Running { .. })
                    && self.sessions.get(&p.session).is_some_and(|s| s.not_saving)
            })
            .map(|p| p.id)
            .collect()
    }

    /// The session's requests still waiting or being answered, oldest first.
    pub fn open_requests(&self, session: SessionId) -> impl Iterator<Item = &Request> {
        let mut open: Vec<&Request> = self
            .requests
            .values()
            .filter(|r| r.session == session && r.status.is_open())
            .collect();
        open.sort_by_key(|r| r.opened_ms);
        open.into_iter()
    }

    /// The workspace a pane belongs to.
    pub fn workspace_of(&self, pane: PaneId) -> Option<WorkspaceId> {
        let tab = self.panes.get(&pane)?.tab;
        self.tabs.get(&tab).map(|t| t.workspace)
    }

    /// A session's title: its pane's name, the agent's task title, its first
    /// prompt, the program's window title when the caller has it, the agent,
    /// then the folder.
    pub fn row_title(&self, session: &Session, screen_title: Option<&str>) -> String {
        let p = self.panes.get(&session.pane);
        p.and_then(|p| p.label.clone())
            .or_else(|| session.title.clone())
            .or_else(|| self.first_prompt_name(session.id))
            .or_else(|| screen_title.and_then(task_title))
            .or_else(|| session.agent.clone())
            .or_else(|| {
                p.and_then(|p| p.cwd.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .unwrap_or_default()
    }

    /// Archived sessions, newest bundle first.
    pub fn archived_newest(&self) -> Vec<&ArchivedSession> {
        let mut all: Vec<&ArchivedSession> = self.archived.values().collect();
        all.sort_by_key(|a| std::cmp::Reverse(a.entry.created_ms));
        all
    }

    /// Bundle copies not yet read back and checked, as (session, store),
    /// oldest archive first.
    pub fn pending_uploads(&self) -> Vec<(SessionId, String)> {
        let mut all: Vec<&ArchivedSession> = self.archived.values().collect();
        all.sort_by_key(|a| (a.entry.created_ms, a.session.id));
        all.into_iter()
            .flat_map(|a| {
                a.uploads
                    .iter()
                    .filter(|(_, u)| u.verified_ms.is_none())
                    .map(|(store, _)| (a.session.id, store.clone()))
            })
            .collect()
    }

    /// The session's oldest kept prompt that is not a slash command.
    pub fn first_prompt(&self, session: SessionId) -> Option<&str> {
        self.turns
            .values()
            .filter(|t| t.session == session)
            .filter_map(|t| Some(((t.number, t.started_ms), t.prompt.as_deref()?)))
            .filter(|(_, prompt)| session::opening_line(prompt).is_some())
            .min_by_key(|(order, _)| *order)
            .map(|(_, prompt)| prompt)
    }

    /// The opening words of the session's first prompt.
    fn first_prompt_name(&self, session: SessionId) -> Option<String> {
        self.first_prompt(session)
            .and_then(session::opening_line)
            .map(session::first_words)
    }

    /// The session's turns, newest first.
    pub fn turns_of(&self, session: SessionId) -> Vec<&Turn> {
        let mut turns: Vec<&Turn> = self
            .turns
            .values()
            .filter(|t| t.session == session)
            .collect();
        turns.sort_by_key(|t| std::cmp::Reverse((t.number, t.started_ms)));
        turns
    }

    /// The session's comments, oldest first.
    pub fn comments_of(&self, session: SessionId) -> Vec<&Comment> {
        let mut comments: Vec<&Comment> = self
            .comments
            .values()
            .filter(|c| c.session == session)
            .collect();
        comments.sort_by_key(|c| (c.created_ms, c.id));
        comments
    }

    /// The messages to the session, oldest first.
    pub fn messages_to(&self, session: SessionId) -> Vec<&AgentMessage> {
        let mut messages: Vec<&AgentMessage> =
            self.messages.values().filter(|m| m.to == session).collect();
        messages.sort_by_key(|m| (m.created_ms, m.id));
        messages
    }

    /// The session's newest turn that has not ended.
    pub fn open_turn(&self, session: SessionId) -> Option<&Turn> {
        self.turns_of(session)
            .into_iter()
            .find(|t| t.ended_ms.is_none())
    }
}

/// A named space with its own tabs, usually one per project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    /// ID.
    pub id: WorkspaceId,
    /// Name shown in the sidebar.
    pub label: String,
    /// Folder new panes start in.
    pub cwd: PathBuf,
    /// Tabs in order.
    pub tabs: Vec<TabId>,
    /// Metadata tokens plugins reported about it.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub tokens: crate::Tokens,
}

/// The git branch a workspace's folder is on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceGit {
    /// The branch, or the short commit when no branch is checked out.
    pub branch: String,
    /// Commits the branch's upstream has that it does not; 0 without one.
    pub behind: u32,
    /// Commits the branch has that its upstream does not; 0 without one.
    #[serde(default)]
    pub ahead: u32,
    /// The URL its repository fetches from, when it has a remote: how the
    /// same project is known on another machine, and where a copy there
    /// is cloned from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Its repository's main checkout, as the machine it is on sees it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<PathBuf>,
    /// The folder is in a linked worktree.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub linked: bool,
}

/// A tab: a layout of panes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tab {
    /// ID.
    pub id: TabId,
    /// The workspace it belongs to.
    pub workspace: WorkspaceId,
    /// Name set by the user, if any.
    pub label: Option<String>,
    /// How its panes are arranged.
    pub layout: Layout,
}

/// A pane: one terminal at a place in a tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pane {
    /// ID.
    pub id: PaneId,
    /// The tab it is in.
    pub tab: TabId,
    /// Name set by the user, if any.
    pub label: Option<String>,
    /// The folder it started in, updated when the program reports a new one (OSC 7).
    pub cwd: PathBuf,
    /// The program it runs; empty means the user's login shell.
    pub argv: Vec<String>,
    /// Whether it is running.
    pub status: PaneStatus,
    /// The session it shows.
    pub session: SessionId,
    /// Closed when its program exits, and never restarted.
    #[serde(default)]
    pub temporary: bool,
    /// A size kept whatever size the typing device shows.
    #[serde(default)]
    pub pinned_size: Option<Size>,
    /// True when a right click goes to its program rather than opening the
    /// pane's menu.
    #[serde(default)]
    pub right_click_to_program: bool,
    /// The scopes it is in, outermost first; a caller in a scope acts
    /// only on the panes in it ([`crate::scope`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<crate::scope::ScopeRoot>,
    /// The agent that started what runs in it, as a worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<crate::Lead>,
    /// Its agent hears when the pull request of its folder's branch
    /// changes: its checks, reviews and comments, and its merge or close.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub watches_pr: bool,
}

/// Whether a pane's program is running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaneStatus {
    /// Its keeper is starting.
    Starting,
    /// Its program runs.
    Running {
        /// The program's process ID.
        child_pid: u32,
    },
    /// Its program ended.
    Exited {
        /// The exit code, when known.
        code: Option<i32>,
        /// Why it ended.
        reason: ExitReason,
    },
    /// Made only by older versions, for an agent running outside Termada;
    /// the daemon closes such a pane when it starts.
    Outside,
}

impl PaneStatus {
    /// The program ended with a failing code, lost its terminal, or never
    /// started. One waiting to resume did not end on its own.
    pub fn ended_unexpectedly(&self) -> bool {
        matches!(
            self,
            Self::Exited { code, reason }
                if *reason != ExitReason::WaitingToResume
                    && (*code != Some(0) || *reason != ExitReason::ProcessEnded)
        )
    }
}

impl Pane {
    /// Its agent or program is to start again (see
    /// [`ExitReason::WaitingToResume`]).
    pub fn waits_to_resume(&self) -> bool {
        matches!(
            self.status,
            PaneStatus::Exited {
                reason: ExitReason::WaitingToResume,
                ..
            }
        )
    }
}

/// Why a pane's program is no longer running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExitReason {
    /// The program exited.
    ProcessEnded,
    /// Its keeper disappeared, so the program was hung up on.
    KeeperGone,
    /// The keeper could not start the program.
    SpawnFailed,
    /// The machine restarted and the pane waits its turn to resume its
    /// agent, or, with `[session] resume_agents_on_restore = "on_demand"`,
    /// until the user starts it. Without that setting, a daemon that starts
    /// while it waits resumes it.
    WaitingToResume,
}

/// What an agent is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AgentState {
    /// Not known (no agent, or no signal yet).
    #[default]
    Unknown,
    /// At its prompt.
    Idle,
    /// Working on a turn.
    Working,
    /// Stopped to ask the user something.
    Blocked,
    /// Its turn failed (API error, usage limit).
    Failed,
}

impl AgentState {
    /// The state in lower case, as scripts read it: `idle`, `working`.
    pub fn word(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Failed => "failed",
        }
    }
}

/// Where the session's state came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum StateSource {
    /// No agent signal.
    #[default]
    None,
    /// The agent's integration reported it.
    Report,
    /// Read off the screen by a detection manifest: a best guess.
    ScreenGuess,
}

/// What kind of answer an agent is waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PendingKind {
    /// Permission to use a tool.
    Permission,
    /// A question.
    Question,
    /// A plan to approve.
    Plan,
    /// Something else that needs the user.
    Other,
}

/// An agent waiting on the user. Separate from activity, so a report that the
/// agent is working never hides a question it asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    /// What it waits for.
    pub kind: PendingKind,
    /// The agent's own words, when reported.
    pub message: Option<String>,
    /// When it started waiting (Unix milliseconds).
    pub since_ms: i64,
}

/// Why `name` cannot name `what`, such as "an agent": it is not a letter
/// then up to 39 letters, digits, `-`, `_` or single spaces. Adapted from
/// Herdr's `src/app/agents.rs` (`valid_agent_name`; Copyright Herdr
/// contributors, Apache-2.0; see NOTICE).
pub fn name_refusal(name: &str, what: &str) -> Option<String> {
    let mut chars = name.chars();
    let valid = chars.next().is_some_and(char::is_alphabetic)
        && name.chars().count() <= 40
        && !name.ends_with(' ')
        && !name.contains("  ")
        && chars.all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'));
    (!valid).then(|| {
        format!(
            "{name:?} cannot name {what}: use a letter, then up to 39 letters, digits, -, _ or \
             single spaces"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: Antigravity reports its prompts but puts no task in its
    /// window title, so its chats were listed by the agent's own name.
    #[test]
    fn a_chat_its_agent_has_not_named_shows_its_first_prompt() {
        let mut model = Model::default();
        let mut session = Session::new(SessionId::new(), PaneId::new(), 0);
        session.agent = Some("agy".into());
        let turn = |number: u32, prompt: &str| Turn {
            id: TurnId::new(),
            session: session.id,
            number,
            agent_turn_id: None,
            prompt: Some(prompt.into()),
            started_ms: i64::from(number),
            ended_ms: None,
            outcome: None,
            summary: None,
            places: Vec::new(),
            authored: Vec::new(),
            checks: Vec::new(),
            changes_unavailable: false,
            restored: None,
            source: crate::TurnSource::Report,
        };
        for t in [
            turn(1, "/model fast"),
            turn(
                2,
                "\n  analyze this repository and let me know your thoughts",
            ),
            turn(3, "now fix the tests"),
        ] {
            model.turns.insert(t.id, t);
        }
        assert_eq!(
            model.row_title(&session, None),
            "analyze this repository and let me…"
        );
        session.title = Some("Repository Review".into());
        assert_eq!(model.row_title(&session, None), "Repository Review");
    }

    #[test]
    fn split_then_remove_returns_to_one_pane() {
        let (p1, p2) = (PaneId::new(), PaneId::new());
        let layout = Layout::Pane(p1)
            .split(p1, p2, SplitDirection::SideBySide)
            .unwrap();
        assert_eq!(layout.panes(), vec![p1, p2]);
        assert_eq!(layout.without(p2), Some(Layout::Pane(p1)));
        assert_eq!(Layout::Pane(p1).without(p1), None);
    }

    #[test]
    fn resize_moves_the_nearest_matching_divider_and_clamps() {
        let (p1, p2, p3) = (PaneId::new(), PaneId::new(), PaneId::new());
        let layout = Layout::Pane(p1)
            .split(p1, p2, SplitDirection::SideBySide)
            .unwrap()
            .split(p2, p3, SplitDirection::Stacked)
            .unwrap();
        let grown = layout.resized(p3, Direction::Left, 100);
        let Layout::Split { ratio_permille, .. } = &grown else {
            panic!("split expected")
        };
        assert_eq!(*ratio_permille, 400);
        let clamped = (0..20).fold(layout, |l, _| l.resized(p1, Direction::Right, 100));
        let Layout::Split { ratio_permille, .. } = &clamped else {
            panic!("split expected")
        };
        assert_eq!(*ratio_permille, 900);
    }
}
