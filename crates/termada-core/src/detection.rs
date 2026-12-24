//! Agent detection for one pane, run on the pane's thread: which agent is in
//! the foreground and, when it has no integration reporting, a best guess at
//! what it is doing from its screen. The core decides what to record.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use termada_agents::{AgentId, IdleHold, Input, ProcessStart};
use termada_proto::{AgentState, PaneId};

/// How often the foreground group is checked.
pub const TICK: Duration = Duration::from_millis(250);
/// How often the job is looked up even when nothing visible changed, to
/// catch a member changing behind the same leader.
const JOB_REFRESH: Duration = Duration::from_secs(2);
/// How long after the user's Esc an idle screen counts as an interrupt.
const ESCAPE_WINDOW: Duration = Duration::from_secs(3);
/// How long an agent typed into a starting shell has to show, while the
/// shell's start-up files run their programs.
pub(crate) const RESUME_WAIT: Duration = Duration::from_secs(30);

/// An attention title can refer to a background question. A live prompt
/// can still need input after that question is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocker {
    Title,
    Prompt,
}

/// What a pane saw, for the core to turn into events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub pane: PaneId,
    /// A different program took the foreground since the last look.
    pub new_occupant: bool,
    /// The agent in the foreground, by label.
    pub agent: Option<String>,
    /// That agent's process.
    pub agent_pid: Option<u32>,
    /// The folder that agent works in, read when it takes the foreground:
    /// one started from a shell after a `cd` works where the pane never
    /// said it went.
    pub cwd: Option<PathBuf>,
    /// The state read off the screen, when an agent is there and the screen
    /// shows its live prompt.
    pub state: Option<AgentState>,
    /// The user pressed Esc in the pane in the last few seconds, so an idle
    /// screen means the agent was interrupted.
    pub after_escape: bool,
    pub blocker: Option<Blocker>,
    /// The agent's dialog gave way to its prompt or to work.
    pub dialog_closed: bool,
}

/// What the foreground looks like: its group and the group leader's name.
type Occupant = (Option<u32>, Option<String>);

/// The screen text and OSC strings detection reads.
#[derive(Debug, Default)]
pub struct ScreenText {
    /// The live bottom rows.
    pub screen: String,
    /// The terminal title.
    pub osc_title: String,
    /// The last progress report.
    pub osc_progress: String,
    /// A new OSC 7501 status, if one arrived since the last look.
    pub program_blocked: Option<bool>,
}

/// One pane's detection state.
#[derive(Debug)]
pub struct Detector {
    pane: PaneId,
    child_pid: u32,
    occupant: Option<Occupant>,
    agent: Option<AgentId>,
    state: Option<AgentState>,
    blocker: Option<Blocker>,
    program_blocked: bool,
    hold: IdleHold,
    next_tick: Instant,
    last_job: Instant,
    screen_changed: bool,
    escaped_at: Option<Instant>,
    /// The agent's process, so it is known again when it comes back.
    agent_process: Option<ProcessStart>,
    /// The agent is alive behind the foreground: stopped with Ctrl+Z, or
    /// behind another program.
    in_background: bool,
    /// An agent typed into the shell, and until when it may take to show.
    expected: Option<(AgentId, Instant)>,
}

impl Detector {
    /// Starts watching a pane whose program is `child_pid`.
    pub fn new(pane: PaneId, child_pid: u32, now: Instant) -> Self {
        Self {
            pane,
            child_pid,
            occupant: None,
            agent: None,
            state: None,
            blocker: None,
            program_blocked: false,
            hold: IdleHold::default(),
            next_tick: now,
            last_job: now,
            screen_changed: true,
            escaped_at: None,
            agent_process: None,
            in_background: false,
            expected: None,
        }
    }

    /// Notes that `agent` was typed into the pane's shell at `now`: until
    /// it shows, or [`RESUME_WAIT`] passes, the programs the shell runs
    /// first do not end its session. One that never shows ends it.
    pub fn expecting(&mut self, agent: AgentId, now: Instant) {
        self.agent = Some(agent);
        self.expected = Some((agent, now + RESUME_WAIT));
    }

    /// When the next look is due.
    pub fn due(&self) -> Instant {
        self.next_tick
    }

    /// Notes that the screen changed since the last look.
    pub fn screen_changed(&mut self) {
        self.screen_changed = true;
    }

    /// The agent in front, as the last look saw it.
    pub fn agent(&self) -> Option<AgentId> {
        self.agent
    }

    /// True while the agent has the terminal, not one stopped behind another
    /// program or yet to start.
    pub fn chat_in_front(&self) -> bool {
        self.agent.is_some() && !self.in_background && self.expected.is_none()
    }

    /// The name of the program in front, as the last look saw it.
    pub fn front_name(&self) -> Option<&str> {
        self.occupant.as_ref()?.1.as_deref()
    }

    /// Forgets the state read off the screen, so the next look reports it
    /// again.
    pub fn forget_state(&mut self) {
        self.state = None;
        self.screen_changed = true;
    }

    /// The pane's own program: the keeper's child.
    pub fn child_pid(&self) -> u32 {
        self.child_pid
    }

    /// Notes that the user pressed Esc: the next idle reading within
    /// [`ESCAPE_WINDOW`] is reported as an interrupt, even when the screen
    /// read idle already.
    pub fn escaped(&mut self, now: Instant) {
        self.escaped_at = Some(now);
        self.screen_changed = true;
    }

    /// Looks at the pane if a look is due. `read` gives the screen text and
    /// is called only when an agent is in the foreground and something
    /// changed.
    pub fn tick(
        &mut self,
        now: Instant,
        master: termada_keeper::Handle,
        read: impl FnOnce() -> ScreenText,
    ) -> Option<Observation> {
        if now < self.next_tick {
            return None;
        }
        self.next_tick = now + TICK;
        let pgid = front_group(master, self.child_pid);
        self.look(
            now,
            (pgid, pgid.and_then(termada_agents::leader_name)),
            read,
        )
    }

    /// Looks at the pane, whose foreground is `occupant`.
    fn look(
        &mut self,
        now: Instant,
        occupant: Occupant,
        read: impl FnOnce() -> ScreenText,
    ) -> Option<Observation> {
        let pgid = occupant.0;
        // A program that has not taken the terminal yet shows no
        // foreground. The first look waits for it, so the program taking
        // the terminal is not taken for a new occupant.
        if pgid.is_none() && self.occupant.is_none() {
            return None;
        }
        let occupant_moved = self.occupant.as_ref() != Some(&occupant);
        let after_escape = self
            .escaped_at
            .is_some_and(|t| now.duration_since(t) < ESCAPE_WINDOW);
        if !after_escape {
            self.escaped_at = None;
        }
        // A held idle change keeps looking every tick, so it is published
        // once confirmed rather than at the next job refresh.
        if !occupant_moved
            && !self.screen_changed
            && !self.hold.pending()
            && !after_escape
            && now.duration_since(self.last_job) < JOB_REFRESH
        {
            return None;
        }
        self.screen_changed = false;
        self.last_job = now;
        let job = pgid.and_then(|g| termada_agents::foreground_job(self.child_pid, g));
        let found = job
            .as_ref()
            .and_then(termada_agents::agent_process)
            .map(|(agent, process)| (agent, process.pid));
        let agent = found.map(|(agent, _)| agent);
        let agent_pid = found.map(|(_, pid)| pid);
        if let Some((expected, until)) = self.expected {
            if agent != Some(expected) && now < until {
                self.occupant = Some(occupant);
                return None;
            }
            self.expected = None;
        }
        let first_look = self.occupant.is_none();
        // An agent job control moved out of the foreground keeps its name and
        // conversation until it exits.
        if agent.is_none() && self.agent.is_some() && !first_look && self.behind(pgid) {
            self.occupant = Some(occupant);
            self.in_background = true;
            return None;
        }
        let returned = self.in_background
            && agent == self.agent
            && agent_pid.and_then(termada_agents::process_start) == self.agent_process;
        let agent_changed = agent != self.agent;
        let new_occupant = !first_look && !returned && (occupant_moved || agent_changed);
        let cwd = (first_look || new_occupant)
            .then(|| agent_pid.and_then(termada_agents::cwd))
            .flatten();
        let (state, blocker) = if let Some(a) = agent {
            let text = read();
            self.program_blocked = text
                .program_blocked
                .unwrap_or(!new_occupant && self.program_blocked);
            let mut detection = termada_agents::detect(
                a,
                Input {
                    screen: &text.screen,
                    osc_title: &text.osc_title,
                    osc_progress: &text.osc_progress,
                },
            );
            detection.visible_blocker |= self.program_blocked;
            let previous = self.state.unwrap_or_default();
            if detection.skip_state_update
                || self.hold.hold(previous, &detection, agent_changed, now)
            {
                (self.state, self.blocker)
            } else if detection.visible_blocker {
                let source = if self.program_blocked || detection.screen_blocker {
                    Blocker::Prompt
                } else {
                    Blocker::Title
                };
                (Some(AgentState::Blocked), Some(source))
            } else {
                (Some(detection.state), None)
            }
        } else {
            (None, None)
        };
        let dialog_closed = !new_occupant
            && self.blocker.is_some()
            && blocker.is_none()
            && matches!(state, Some(AgentState::Idle | AgentState::Working));
        let interrupted = after_escape && state == Some(AgentState::Idle);
        if interrupted {
            self.escaped_at = None;
        }
        let changed = first_look
            || new_occupant
            || agent_changed
            || state != self.state
            || blocker != self.blocker
            || interrupted;
        if new_occupant || self.in_background || agent_pid != self.agent_process.map(|p| p.pid) {
            self.agent_process = agent_pid.and_then(termada_agents::process_start);
        }
        self.in_background = false;
        self.occupant = Some(occupant);
        self.agent = agent;
        self.state = state;
        self.blocker = blocker;
        changed.then(|| Observation {
            pane: self.pane,
            new_occupant,
            agent: agent.map(|a| a.as_str().to_owned()),
            agent_pid,
            cwd,
            state,
            after_escape: interrupted,
            blocker,
            dialog_closed,
        })
    }
}

/// The process group in front in the pane whose program is `child`.
#[cfg(unix)]
pub(crate) fn front_group(master: termada_keeper::Handle, _child: u32) -> Option<u32> {
    termada_keeper::foreground_pgid(master)
}

/// Windows consoles have no foreground group, so this reads the process tree.
#[cfg(windows)]
pub(crate) fn front_group(_master: termada_keeper::Handle, child: u32) -> Option<u32> {
    termada_agents::foreground_group(child)
}

impl Detector {
    /// The agent's process is alive on the pane's terminal in a job other
    /// than the pane's program and the foreground `pgid`.
    ///
    /// Adapted from Herdr's `src/pane/background_agent.rs` (Copyright Herdr
    /// contributors, Apache-2.0; see NOTICE).
    fn behind(&self, pgid: Option<u32>) -> bool {
        self.agent_process
            .and_then(|p| termada_agents::live_group(self.child_pid, p))
            .is_some_and(|group| group != self.child_pid && Some(group) != pgid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: a pane looked at before its program took the terminal
    /// showed no foreground, so the program taking it read as a new
    /// occupant, which cleared the agent and conversation Herdr reported
    /// for a mirrored pane. Going live then started a shell in its place.
    #[test]
    fn a_program_taking_the_terminal_is_not_a_new_occupant() {
        let now = Instant::now();
        let mut detector = Detector::new(PaneId::new(), std::process::id(), now);
        let _ = detector.look(now, (None, None), ScreenText::default);
        let first = detector.look(
            now + TICK,
            (Some(std::process::id()), Some("termada".into())),
            ScreenText::default,
        );
        assert!(first.is_some_and(|o| !o.new_occupant));
    }
}
