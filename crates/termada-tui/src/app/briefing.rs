//! "While you were away" across machines: each connected machine builds
//! its own briefing from its own log; the client asks them all, shows
//! them as one, and marks each seen with its own time.

use std::time::{Duration, Instant};

use termada_proto::{
    Briefing, ClientMsg, Command, CommandError, CommandId, Query, QueryReply, merge_briefings,
};

use super::App;
use crate::control::{self, After, QueryFor};
use crate::view::Overlay;

/// How long the briefing waits on a machine before it opens without it.
const BRIEFING_WAIT: Duration = Duration::from_secs(5);

/// Briefings being gathered.
#[derive(Debug)]
pub(super) struct Gathering {
    since: Instant,
    /// Machines asked that have not answered.
    waiting: Vec<usize>,
    /// The answers, by machine.
    parts: Vec<(usize, Briefing)>,
    /// Machines left out, by name.
    unreached: Vec<String>,
    /// Asked for while the briefing is open: the answer replaces it, and
    /// is dropped if it was closed meanwhile.
    refresh: bool,
}

impl App {
    /// Asks every connected machine for its briefing; it opens once all
    /// have answered, one drops, or [`BRIEFING_WAIT`] passes.
    pub(super) fn gather_briefing(&mut self) {
        if self.gathering.is_some() {
            return;
        }
        let mut gathering = Gathering {
            since: Instant::now(),
            waiting: Vec::new(),
            parts: Vec::new(),
            unreached: Vec::new(),
            refresh: matches!(self.view.overlay, Some(Overlay::Briefing { .. })),
        };
        for at in 0..self.machines.len() {
            if self.machines[at].conn.is_none() {
                gathering
                    .unreached
                    .push(self.machines[at].name().to_owned());
                continue;
            }
            let id = CommandId::new();
            self.queries.insert(id, QueryFor::Briefing);
            let query = Query::Briefing { since_ms: None };
            self.send_to(at, &ClientMsg::Query { id, query });
            gathering.waiting.push(at);
        }
        self.gathering = Some(gathering);
        self.briefing_ready();
    }

    /// Machine `at` answered.
    pub(super) fn briefing_part(&mut self, at: usize, result: Result<QueryReply, CommandError>) {
        let name = self.machines[at].name().to_owned();
        let Some(gathering) = &mut self.gathering else {
            return;
        };
        gathering.waiting.retain(|w| *w != at);
        match result {
            Ok(QueryReply::Briefing(part)) => gathering.parts.push((at, part)),
            _ => gathering.unreached.push(name),
        }
        self.briefing_ready();
    }

    /// Machine `at` dropped: the briefing goes on without it.
    pub(super) fn briefing_lost(&mut self, at: usize) {
        let name = self.machines[at].name().to_owned();
        if let Some(gathering) = &mut self.gathering
            && gathering.waiting.contains(&at)
        {
            gathering.waiting.retain(|w| *w != at);
            gathering.unreached.push(name);
            self.briefing_ready();
        }
    }

    /// Machines that have not answered in time are left out.
    pub(super) fn briefing_expired(&mut self) {
        let late: Vec<usize> = match &self.gathering {
            Some(g) if g.since.elapsed() >= BRIEFING_WAIT => g.waiting.clone(),
            _ => return,
        };
        for at in late {
            self.briefing_lost(at);
        }
    }

    /// Opens the briefing once no machine is still awaited.
    fn briefing_ready(&mut self) {
        if self
            .gathering
            .as_ref()
            .is_none_or(|g| !g.waiting.is_empty())
        {
            return;
        }
        let Some(gathering) = self.gathering.take() else {
            return;
        };
        if gathering.refresh && !matches!(self.view.overlay, Some(Overlay::Briefing { .. })) {
            return;
        }
        self.briefing_seen_at = gathering
            .parts
            .iter()
            .map(|(at, part)| (*at, part.now_ms))
            .collect();
        let parts = gathering
            .parts
            .into_iter()
            .map(|(at, part)| (self.machines[at].name().to_owned(), part))
            .collect();
        let merged = merge_briefings(parts, gathering.unreached);
        control::show_briefing(&mut self.view, merged);
    }

    /// The briefing closed: each machine's next one starts where its part
    /// of this one ended.
    pub(super) fn briefing_seen(&mut self) {
        for (at, at_ms) in std::mem::take(&mut self.briefing_seen_at) {
            if self.machines.get(at).is_some_and(|m| m.conn.is_some()) {
                self.command_on(at, Command::BriefingSeen { at_ms }, After::Nothing);
            }
        }
    }
}
