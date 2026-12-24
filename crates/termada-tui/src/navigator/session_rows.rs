//! One sidebar row for a session and its subagents.

use super::*;

/// One session's row; `fork` marks it as a fork of the row above it, and
/// `level` counts the headings it is under.
pub(super) fn session_row(
    view: &ClientView,
    (pane, session, fork): (PaneId, &Session, bool),
    (level, shape): (u16, Shape),
    now_ms: i64,
) -> NavRow {
    let title = title(view, pane, session);
    let workspace = view.model.workspace_of(pane);
    let status = session_status(session, now_ms);
    let wakes = (section_of(session, now_ms) == Section::Snoozed)
        .then_some(session.snoozed_until_ms)
        .flatten()
        .map(|until| wakes(now_ms, until));
    NavRow::Session {
        pane,
        status,
        aged: wakes.is_none() && !session.asleep,
        word: wakes.unwrap_or_else(|| {
            if status == Status::Working && taking_over(view, session).is_some() {
                "Taking over".into()
            } else {
                state_word(session, status)
            }
        }),
        title,
        at_ms: changed_at(session),
        unread: matches!(
            rank(session, now_ms),
            Attention::NeedsYou | Attention::Failed | Attention::FinishedUnseen
        ),
        machine: workspace.and_then(|w| view.machine_of.get(&w)).cloned(),
        workspace: workspace
            .map(|w| crate::projects::name(view, w))
            .unwrap_or_default(),
        level,
        shape,
        agent: session.agent.clone(),
        fork,
        branch: view.model.pane_git.get(&pane).cloned().or_else(|| {
            let git = view.model.git.get(&workspace?)?;
            git.linked.then(|| git.branch.clone())
        }),
    }
}

/// When a snooze ending at `until_ms` wakes the agent: `wakes 45m`, or
/// `until needed` for a snooze with no end.
pub(super) fn wakes(now_ms: i64, until_ms: i64) -> String {
    const MONTH_MS: i64 = 30 * 86_400_000;
    if until_ms.saturating_sub(now_ms) > MONTH_MS {
        return "until needed".into();
    }
    // The time left, rounded up, as an age would read it.
    let left = until_ms.saturating_sub(now_ms).saturating_add(59_999);
    format!("wakes {}", age(now_ms.saturating_add(left), now_ms))
}

/// The subagents a session runs, one row each, under its row, which is
/// `level` headings deep.
pub(super) fn subagent_rows(pane: PaneId, session: &Session, level: u16) -> Vec<NavRow> {
    session
        .subagents
        .iter()
        .map(|a| {
            let kind = a.kind.as_deref().unwrap_or("subagent");
            let title = match a.worktree.as_deref().and_then(|w| w.file_name()) {
                Some(tree) => format!("↳ {kind} · worktree {}", tree.to_string_lossy()),
                None => format!("↳ {kind}"),
            };
            NavRow::Subagent { pane, title, level }
        })
        .collect()
}

/// `quiet 12m` while a working agent is silent.
pub(super) fn quiet(session: &Session, now_ms: i64) -> Option<String> {
    session
        .quiet_since_ms
        .map(|since| format!("quiet {}", age(now_ms, since)))
}

/// The agent's permission mode, unless it is the default, and how full its
/// context is: `plan ctx 62%`, or `ctx 120k` when the window is unknown.
/// While a usage limit holds, when it lifts in `zone` replaces the context:
/// `limit until 3:00 PM`. A working agent gone silent shows only how long:
/// `quiet 12m`.
pub fn mode_and_context(session: &Session, now_ms: i64, zone: &TimeZone) -> Option<String> {
    if let Some(text) = quiet(session, now_ms) {
        return Some(text);
    }
    let mode = session
        .permission_mode
        .as_deref()
        .filter(|m| *m != "default")
        .map(|m| match m {
            "bypassPermissions" => "bypass".to_owned(),
            "acceptEdits" => "auto".to_owned(),
            other => other.to_owned(),
        });
    let ctx = session.usage.as_ref().and_then(|u| {
        if let Some(until) = u.limit_resets_at.filter(|t| *t > now_ms) {
            return Some(format!("limit until {}", clock(until, zone)?));
        }
        let used = u.context_used?;
        Some(match u.context_window.filter(|w| *w > 0) {
            Some(window) => format!("ctx {}%", (used * 100 + window / 2) / window),
            None => format!("ctx {}k", (used + 500) / 1000),
        })
    });
    match (mode, ctx) {
        (Some(m), Some(c)) => Some(format!("{m} {c}")),
        (m, c) => m.or(c),
    }
}

/// A time of day in `zone`, such as `3:00 PM`.
pub fn clock(ms: i64, zone: &TimeZone) -> Option<String> {
    let at = jiff::Timestamp::from_millisecond(ms)
        .ok()?
        .to_zoned(zone.clone());
    Some(at.strftime("%-I:%M %p").to_string())
}

/// A session's title: its pane's name, the agent's task title, its first
/// prompt, the program's window title, the agent, then the folder. A shell, listed
/// for the screen it opens, takes that screen's name first, and an agent
/// taking over a chat, that chat's title.
pub fn title(view: &ClientView, pane: PaneId, session: &Session) -> String {
    let tab_name = view
        .model
        .panes
        .get(&pane)
        .filter(|p| p.label.is_none() && session.agent.is_none())
        .and_then(|p| view.model.tabs.get(&p.tab)?.label.clone());
    if let Some(name) = tab_name {
        return name;
    }
    let session = taking_over(view, session).unwrap_or(session);
    let screen = view
        .screens
        .get(&session.pane)
        .and_then(|s| s.title.as_deref());
    view.model.row_title(session, screen)
}

pub(super) fn matches(view: &ClientView, pane: PaneId, session: &Session, query: &str) -> bool {
    [
        Some(title(view, pane, session)),
        Some(view.pane_label(pane)),
        session.title.clone(),
        session.agent.clone(),
    ]
    .into_iter()
    .flatten()
    .any(|text| text.to_lowercase().contains(query))
}

/// `text` cut to `width` display columns by dropping its middle:
/// `Analyt…Email`.
pub fn shorten_middle(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let room = width - 1;
    let take = |chars: &mut dyn Iterator<Item = char>, limit: usize| {
        let mut used = 0;
        let mut out = Vec::new();
        for c in chars {
            let w = c.width().unwrap_or(0);
            if used + w > limit {
                break;
            }
            used += w;
            out.push(c);
        }
        out
    };
    let start = take(&mut text.chars(), room.div_ceil(2));
    let mut end = take(&mut text.chars().rev(), room / 2);
    end.reverse();
    start
        .into_iter()
        .chain(std::iter::once('…'))
        .chain(end)
        .collect()
}

/// How long ago `then_ms` was: `now`, `4m`, `2h`, `1d`.
pub fn age(now_ms: i64, then_ms: i64) -> String {
    let secs = now_ms.saturating_sub(then_ms).max(0) / 1000;
    match secs {
        0..60 => "now".into(),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

/// How long before `now_ms` `then_ms` was, in words: `just now`, `4m ago`.
pub fn ago(now_ms: i64, then_ms: i64) -> String {
    match age(now_ms, then_ms).as_str() {
        "now" => "just now".to_owned(),
        age => format!("{age} ago"),
    }
}
