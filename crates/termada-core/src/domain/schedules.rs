//! Prompts given later: keeping, dropping and running a schedule.

use termada_proto::{Schedule, name_refusal};

use super::*;

/// The shortest time between runs.
const EVERY_LEAST_MS: i64 = 60_000;

/// The longest prompt a schedule keeps.
const PROMPT_LIMIT: usize = 16 * 1024;

pub(super) fn set(
    model: &Model,
    schedule: &Schedule,
    now_ms: i64,
) -> Result<Decision, CommandError> {
    if let Some(refusal) = name_refusal(&schedule.name, "a schedule") {
        return Err(invalid(refusal));
    }
    non_empty(&schedule.prompt, "prompt")?;
    if schedule.prompt.len() > PROMPT_LIMIT {
        return Err(invalid(format!(
            "the prompt is over {} KB",
            PROMPT_LIMIT / 1024
        )));
    }
    if let Some(by) = schedule.by {
        pane(model, by)?;
    }
    if let Some(every) = &schedule.every {
        let span: jiff::Span = every
            .parse()
            .map_err(|e| invalid(format!("every is not a length of time, such as 1h: {e}")))?;
        let after = jiff::Timestamp::from_millisecond(now_ms)
            .ok()
            .and_then(|now| {
                now.to_zoned(jiff::tz::TimeZone::system())
                    .checked_add(span)
                    .ok()
            })
            .map(|then| then.timestamp().as_millisecond());
        if after.is_none_or(|then| then - now_ms < EVERY_LEAST_MS) {
            return Err(invalid("every must be a minute or more"));
        }
    }
    Ok(done(vec![Event::ScheduleSet {
        schedule: schedule.clone(),
    }]))
}

pub(super) fn delete(model: &Model, name: &str) -> Result<Decision, CommandError> {
    if !model.schedules.contains_key(name) {
        return Err(invalid(format!("no schedule is called {name:?}")));
    }
    Ok(done(vec![Event::ScheduleDeleted {
        name: name.to_owned(),
    }]))
}

/// Records that the schedule called `name` ran; one with no next run is
/// done and dropped.
pub(super) fn ran(
    model: &Model,
    name: &str,
    next_ms: Option<i64>,
) -> Result<Decision, CommandError> {
    if !model.schedules.contains_key(name) {
        return Err(invalid(format!("no schedule is called {name:?}")));
    }
    let name = name.to_owned();
    Ok(done(vec![match next_ms {
        Some(next_ms) => Event::ScheduleRan { name, next_ms },
        None => Event::ScheduleDeleted { name },
    }]))
}
