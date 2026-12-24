//! An agent's session and its usage.

use super::*;

/// Whatever runs in a pane: a shell, a server, or an agent conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// ID.
    pub id: SessionId,
    /// The pane showing it.
    pub pane: PaneId,
    /// The agent running, by manifest ID (`claude`, `codex`), if any.
    pub agent: Option<String>,
    /// The agent's own session ID, only ever from its integration's reports.
    pub agent_session_id: Option<String>,
    /// The agent's transcript, when reported.
    pub agent_session_path: Option<PathBuf>,
    /// The command that resumes this conversation, when reported.
    pub resume_argv: Option<Vec<String>>,
    /// What the agent is doing.
    pub activity: AgentState,
    /// What the agent is waiting on, if anything.
    pub pending: Option<Pending>,
    /// Where `activity` came from.
    pub state_source: StateSource,
    /// The integration currently reporting for this session, if any.
    pub report_source: Option<String>,
    /// The task title, from the agent or the terminal title.
    pub title: Option<String>,
    /// The agent's last message at the end of its last turn.
    pub last_summary: Option<String>,
    /// A turn finished and nobody has looked since.
    pub finished_unseen: bool,
    /// When its last turn finished (Unix milliseconds), seen or not.
    #[serde(default)]
    pub last_finished_ms: Option<i64>,
    /// When anything shown on the row last changed (Unix milliseconds).
    pub last_change_ms: i64,
    /// Kept at the top of its workspace in every order.
    #[serde(default)]
    pub pinned: bool,
    /// The group of related chats it is in, if any.
    #[serde(default)]
    pub group: Option<Group>,
    /// Ranked last until this time (Unix milliseconds) unless it needs
    /// the user; `i64::MAX` until it does.
    #[serde(default)]
    pub snoozed_until_ms: Option<i64>,
    /// The user settled it: ranked last until its agent works, needs the
    /// user, or fails again.
    #[serde(default)]
    pub settled: bool,
    /// Termada ended its idle agent to free memory. Its pane waits to
    /// resume, also across restarts, until the user or a message starts it.
    #[serde(default)]
    pub asleep: bool,
    /// Whether its agent starts again by itself, as from a timer it set;
    /// `None` until a turn's end says so.
    #[serde(default)]
    pub wakes_itself: Option<bool>,
    /// The agent's permission mode, in its own words (`default`, `plan`).
    #[serde(default)]
    pub permission_mode: Option<String>,
    /// How much of its context and limits the agent has used, when reported.
    #[serde(default)]
    pub usage: Option<Usage>,
    /// The base the branch review scope compares against, as chosen; `None`
    /// finds one.
    #[serde(default)]
    pub review_base: Option<String>,
    /// What to tell the agent with its next prompt, such as files the user
    /// restored.
    #[serde(default)]
    pub notice: Option<String>,
    /// The agent's current plan, cleared when a new conversation starts.
    #[serde(default)]
    pub plan: Option<Plan>,
    /// Working but silent, no output and no reports, since this time (Unix
    /// milliseconds); set only once the silence passes the configured
    /// threshold.
    #[serde(default)]
    pub quiet_since_ms: Option<i64>,
    /// The session this one was forked from, if any.
    #[serde(default)]
    pub forked_from: Option<SessionId>,
    /// Subagents its agent runs now, oldest first.
    #[serde(default)]
    pub subagents: Vec<Subagent>,
    /// Shells its agent left running in the background, as the agent's
    /// screen counts them.
    #[serde(default)]
    pub background_shells: u16,
    /// Its agent said it saves no transcript of the conversation, until the
    /// pane starts again.
    #[serde(default)]
    pub not_saving: bool,
    /// Its agent saves its conversation again only through a setting
    /// Termada turned on while it ran, which stays until the pane starts
    /// again.
    #[serde(default)]
    pub saving_turned_on: bool,
    /// Metadata tokens plugins reported about its pane.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub tokens: crate::Tokens,
    /// When a turn finished while background work still ran (Unix
    /// milliseconds). The turn counts as finished once that work ends,
    /// unless the agent has started working again by then.
    #[serde(default)]
    pub held_finish_ms: Option<i64>,
    /// Its agent's integration reports its turns, so its activity starts
    /// none, until another agent takes the pane.
    #[serde(default)]
    pub reports_turns: bool,
    /// Pull requests created or touched in this session, persisted across
    /// restarts and refreshed with live state from GitHub.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prs: Vec<crate::TrackedPr>,
    /// Canonical URLs excluded from automatic discovery until explicitly reported.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_prs: Vec<String>,
    /// The chat before this conversation took it over, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<crate::HandoffPart>,
}

/// A group of related chats, across projects and machines. Each chat in it
/// carries it whole, so no machine has to know another's groups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    /// ID.
    pub id: crate::GroupId,
    /// Its name.
    pub name: String,
}

impl Group {
    /// A new group called `name`.
    pub fn new(name: &str) -> Self {
        Self {
            id: crate::GroupId::new(),
            name: name.trim().to_owned(),
        }
    }

    /// Whether it is called `name`, in any case.
    pub fn is_called(&self, name: &str) -> bool {
        self.name.to_lowercase() == name.trim().to_lowercase()
    }

    /// The group called `name` that a chat of `model` is in.
    pub fn named(model: &Model, name: &str) -> Option<Self> {
        model
            .sessions
            .values()
            .filter_map(|s| s.group.as_ref())
            .find(|g| g.is_called(name))
            .cloned()
    }

    /// The group `lead` is in, else a new one named after it.
    pub fn of(model: &Model, lead: &Session) -> Self {
        lead.group.clone().unwrap_or_else(|| {
            let title = model.row_title(lead, None);
            Self::new(if title.trim().is_empty() {
                "Group"
            } else {
                &title
            })
        })
    }
}

/// A subagent a session's agent started. It has no pane or session of its
/// own; it shows under its parent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subagent {
    /// The agent's own ID for it.
    pub id: String,
    /// What kind it is, in the agent's words (`Explore`).
    pub kind: Option<String>,
    /// Its own git worktree, when it works in one the parent is not in.
    pub worktree: Option<PathBuf>,
    /// When it was first seen (Unix milliseconds).
    pub started_ms: i64,
}

/// How much of its context and limits an agent has used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Tokens in the context now.
    pub context_used: Option<u64>,
    /// The model's context window, in tokens.
    pub context_window: Option<u64>,
    /// When the usage limit resets (Unix milliseconds).
    pub limit_resets_at: Option<i64>,
}

impl Session {
    /// A session with no agent signal yet.
    pub fn new(id: SessionId, pane: PaneId, now_ms: i64) -> Self {
        Self {
            id,
            pane,
            agent: None,
            agent_session_id: None,
            agent_session_path: None,
            resume_argv: None,
            activity: AgentState::Unknown,
            pending: None,
            state_source: StateSource::None,
            report_source: None,
            title: None,
            last_summary: None,
            finished_unseen: false,
            last_finished_ms: None,
            last_change_ms: now_ms,
            pinned: false,
            group: None,
            snoozed_until_ms: None,
            settled: false,
            asleep: false,
            wakes_itself: None,
            permission_mode: None,
            usage: None,
            review_base: None,
            notice: None,
            plan: None,
            quiet_since_ms: None,
            forked_from: None,
            subagents: Vec::new(),
            background_shells: 0,
            not_saving: false,
            saving_turned_on: false,
            tokens: crate::Tokens::default(),
            held_finish_ms: None,
            reports_turns: false,
            prs: Vec::new(),
            removed_prs: Vec::new(),
            history: Vec::new(),
        }
    }

    /// True while work its agent started in the background still runs:
    /// subagents, or shells. Closing or restarting the pane now would stop
    /// it.
    pub fn busy_in_background(&self) -> bool {
        self.agent.is_some() && (!self.subagents.is_empty() || self.background_shells > 0)
    }

    /// True while subagents its agent started still run: they report back
    /// and the agent goes on, so its turn is not finished yet. Shells it
    /// left running, such as a dev server, may run for good and do not
    /// hold the turn open.
    pub fn awaits_background(&self) -> bool {
        self.agent.is_some() && !self.subagents.is_empty()
    }

    /// True while its agent works, waits on the user, or has work running
    /// in the background: a restart now would cut something off.
    pub fn busy(&self) -> bool {
        matches!(self.activity, AgentState::Working | AgentState::Blocked)
            || self.pending.is_some()
            || self.busy_in_background()
    }
}

/// The most words of a prompt a name keeps.
const PROMPT_NAME_WORDS: usize = 6;

/// A prompt's first line with text, or `None` for an empty prompt or a
/// slash command.
pub(super) fn opening_line(prompt: &str) -> Option<&str> {
    prompt
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .filter(|l| !l.starts_with('/'))
}

/// The first words of `line`, with an ellipsis when it goes on.
pub(super) fn first_words(line: &str) -> String {
    let words: Vec<&str> = line.split_whitespace().collect();
    let name = words[..words.len().min(PROMPT_NAME_WORDS)].join(" ");
    if words.len() > PROMPT_NAME_WORDS {
        format!("{name}…")
    } else {
        name
    }
}

/// Glyphs an agent may put before its task in the window title while it
/// works.
pub(super) const ACTIVITY_GLYPHS: &str = "·✢✳✶✻✽◐◓◑◒";

/// The task in a program's window title: the title without the one
/// spinner glyph an agent puts first (a braille dot or one of
/// `ACTIVITY_GLYPHS`), or `None` when nothing is left.
///
/// Adapted from Herdr 0.9.3 (`src/terminal/title.rs`,
/// `stripped_terminal_title`; Apache-2.0).
pub fn task_title(raw: &str) -> Option<String> {
    let title = raw.trim();
    let mut chars = title.chars();
    let first = chars.next()?;
    let rest = chars.as_str();
    let spinner = matches!(first, '\u{2800}'..='\u{28ff}') || ACTIVITY_GLYPHS.contains(first);
    let task = if spinner && rest.chars().next().is_none_or(char::is_whitespace) {
        rest.trim()
    } else {
        title
    };
    (!task.is_empty()).then(|| task.to_owned())
}
