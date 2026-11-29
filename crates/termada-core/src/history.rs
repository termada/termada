//! What happened to a pane's program and its agent's conversation, from
//! the log (`Query::AgentHistory`): the trail to read when an agent comes
//! back on the wrong conversation, or none.

use termada_proto::{Event, EventEnvelope, ExitReason, HistoryLine};

/// The most of a reply shown for a run of finished turns.
const REPLY_SHOWN: usize = 100;

/// `events`, about one pane and its session, oldest first, as lines;
/// what changes nothing about its program or conversation is left out,
/// and a run of finished turns is one line.
pub fn lines(events: &[EventEnvelope]) -> Vec<HistoryLine> {
    let mut out: Vec<HistoryLine> = Vec::new();
    let mut turns: Option<(i64, u32, Option<String>)> = None;
    for env in events {
        if let Event::SessionTurnFinished { summary, .. } = &env.event {
            let (at, count, _) = turns.take().unwrap_or((env.at_ms, 0, None));
            turns = Some((at, count + 1, summary.clone()));
            continue;
        }
        let Some(what) = describe(&env.event) else {
            continue;
        };
        if let Some(run) = turns.take() {
            out.push(turn_run(run));
        }
        out.push(HistoryLine {
            at_ms: env.at_ms,
            what,
            asked: env.command_id.is_some(),
            said: None,
        });
    }
    out.extend(turns.map(turn_run));
    out
}

/// A run of `count` finished turns from `at_ms`, the last ending with
/// `reply`.
fn turn_run((at_ms, count, reply): (i64, u32, Option<String>)) -> HistoryLine {
    let turns = if count == 1 {
        "1 turn".to_owned()
    } else {
        format!("{count} turns")
    };
    HistoryLine {
        at_ms,
        what: format!("{turns} finished"),
        asked: false,
        said: reply.as_deref().map(cut),
    }
}

/// `event` in words, when it changes the pane's program or conversation.
fn describe(event: &Event) -> Option<String> {
    Some(match event {
        Event::PaneCreated { pane, .. } if pane.argv.is_empty() => {
            "opened, running the login shell".into()
        }
        Event::PaneCreated { pane, .. } => format!("opened, running {}", pane.argv.join(" ")),
        Event::PaneRestarted {
            typed: Some(argv), ..
        } => {
            format!(
                "started again: the shell, then `{}` typed into it",
                argv.join(" ")
            )
        }
        Event::PaneRestarted { argv, .. } if argv.is_empty() => {
            "started again: the login shell".into()
        }
        Event::PaneRestarted { argv, .. } => format!("started again: {}", argv.join(" ")),
        Event::PaneExited { code, reason, .. } => match (reason, code) {
            (ExitReason::ProcessEnded, Some(0)) => "its program quit".into(),
            (ExitReason::ProcessEnded, Some(code)) => format!("its program ended with code {code}"),
            (ExitReason::ProcessEnded, None) => "its program was ended by a signal".into(),
            (ExitReason::KeeperGone, _) => "its program was lost: its keeper ended".into(),
            (ExitReason::SpawnFailed, _) => "its program could not start".into(),
            (ExitReason::WaitingToResume, _) => {
                "waits to start again after a restart of the machine".into()
            }
        },
        Event::PaneClosed { .. } => "closed".into(),
        Event::SessionAgentChanged {
            agent: Some(agent), ..
        } => format!("{agent} started"),
        Event::SessionAgentChanged { agent: None, .. } => "its agent ended".into(),
        Event::SessionIdentified {
            agent_session_id: Some(id),
            ..
        } => format!("its agent is on conversation {id}"),
        Event::SessionNotSaving { .. } => "its agent said it is not saving its conversation".into(),
        Event::SessionSaving { .. } => "its agent saves its conversation again".into(),
        _ => return None,
    })
}

/// `text` on one line, cut to [`REPLY_SHOWN`] characters.
fn cut(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(REPLY_SHOWN) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}
