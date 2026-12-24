//! The briefing as lines of text: the same words for `termada
//! briefing` and the client's overlay.

use jiff::tz::TimeZone;
use termada_proto::{
    BriefItem, BriefSection, BriefWhat, Briefing, CheckKind, ExitReason, PendingKind,
    ProjectChanges, TurnBrief,
};

use crate::navigator::{age, clock};

/// One line of a briefing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefLine {
    /// What the line is.
    pub kind: LineKind,
    /// Its text.
    pub text: String,
    /// What goes at the right edge: an item's age.
    pub right: String,
}

/// What a briefing line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// The first line: since when.
    Title,
    /// A section's heading; `None` for changes by project.
    Heading(Option<BriefSection>),
    /// The item at this index of [`Briefing::items`].
    Item(usize),
    /// One project's changes.
    Project,
    /// Words that are not an item, such as "nothing happened".
    Note,
    /// Space between sections.
    Blank,
}

/// The briefing's lines: the title, then each section that has items, then
/// changes by project, with times in `zone`.
pub fn lines(b: &Briefing, zone: &TimeZone) -> Vec<BriefLine> {
    let line = |kind, text: String| BriefLine {
        kind,
        text,
        right: String::new(),
    };
    let mut out = vec![line(
        LineKind::Title,
        format!(
            "While you were away · since {} ({})",
            when(b.since_ms, b.now_ms, zone),
            span(b.now_ms - b.since_ms)
        ),
    )];
    if !b.unreached.is_empty() {
        out.push(line(
            LineKind::Note,
            format!(
                "Not reached, so not in this briefing: {}",
                b.unreached.join(", ")
            ),
        ));
    }
    if b.items.is_empty() && b.projects.is_empty() {
        out.push(line(LineKind::Blank, String::new()));
        out.push(line(
            LineKind::Note,
            "Nothing needs you, and no turns ended.".into(),
        ));
        return out;
    }
    for section in [
        BriefSection::NeedsYou,
        BriefSection::Failed,
        BriefSection::Stopped,
        BriefSection::Finished,
    ] {
        let items: Vec<(usize, &BriefItem)> = b
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.section == section)
            .collect();
        if items.is_empty() {
            continue;
        }
        out.push(line(LineKind::Blank, String::new()));
        out.push(line(
            LineKind::Heading(Some(section)),
            format!("{} ({})", heading(section), items.len()),
        ));
        for (i, item) in items {
            out.push(BriefLine {
                kind: LineKind::Item(i),
                text: format!("{}  {}", item.place, detail(item, b.now_ms, zone)),
                right: age(b.now_ms, item.at_ms),
            });
        }
    }
    if !b.projects.is_empty() {
        out.push(line(LineKind::Blank, String::new()));
        out.push(line(LineKind::Heading(None), "CHANGES BY PROJECT".into()));
        out.extend(
            b.projects
                .iter()
                .map(|p| line(LineKind::Project, project(p))),
        );
    }
    out
}

fn heading(section: BriefSection) -> &'static str {
    match section {
        BriefSection::NeedsYou => "NEEDS YOU",
        BriefSection::Failed => "FAILED",
        BriefSection::Stopped => "STOPPED",
        BriefSection::Finished => "FINISHED",
    }
}

/// What happened, in words.
fn detail(item: &BriefItem, now_ms: i64, zone: &TimeZone) -> String {
    match &item.what {
        BriefWhat::Waiting { kind, text } => {
            let what = match kind {
                PendingKind::Permission => "permission",
                PendingKind::Question => "question",
                PendingKind::Plan => "plan",
                PendingKind::Other => "waiting",
            };
            match text {
                Some(t) => format!("{what}: {}", first_line(t)),
                None => what.to_owned(),
            }
        }
        BriefWhat::Turn(t) => turn(t),
        BriefWhat::Limit { until_ms } => {
            let at = clock(*until_ms, zone).unwrap_or_default();
            if *until_ms > now_ms {
                format!("usage limit until {at}")
            } else {
                format!("usage limit, lifted at {at}")
            }
        }
        BriefWhat::Exited { code, reason } => {
            let why = match (reason, code) {
                (ExitReason::ProcessEnded, Some(code)) => format!("code {code}"),
                (ExitReason::ProcessEnded, None) => "process exited".into(),
                (ExitReason::KeeperGone, _) => "lost its terminal".into(),
                (ExitReason::SpawnFailed, _) => "could not start".into(),
                (ExitReason::WaitingToResume, _) => "waiting to resume".into(),
            };
            format!(
                "exited at {} ({why})",
                clock(item.at_ms, zone).unwrap_or_default()
            )
        }
    }
}

/// `Turn 14 · 6 files +120 −34 · tests passed`, or `Turn 9 failed: …`.
fn turn(t: &TurnBrief) -> String {
    let head = if t.turns > 1 {
        format!("Turn {} ({} turns)", t.number, t.turns)
    } else {
        format!("Turn {}", t.number)
    };
    if t.failed {
        return match &t.summary {
            Some(s) => format!("{head} failed: {}", first_line(s)),
            None => format!("{head} failed"),
        };
    }
    let checks: Vec<String> = t
        .checks
        .iter()
        .map(|(kind, passed)| {
            let what = match kind {
                CheckKind::Test => "tests",
                CheckKind::Lint => "lint",
            };
            format!("{what} {}", if *passed { "passed" } else { "failed" })
        })
        .collect();
    let checks = if checks.is_empty() {
        "no checks".to_owned()
    } else {
        checks.join(", ")
    };
    let changes = if t.changes_unavailable {
        "changes unavailable".to_owned()
    } else {
        let files = count(u64::from(t.files), "file");
        format!("{files} +{} −{}", t.added, t.removed)
    };
    format!("{head} · {changes} · {checks}")
}

fn project(p: &ProjectChanges) -> String {
    format!(
        "{:<18}{}  +{}  −{}   {}",
        p.project,
        count(u64::from(p.files), "file"),
        p.added,
        p.removed,
        count(u64::from(p.turns), "turn")
    )
}

fn count(n: u64, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// `6:10 PM`, with the day when it is a day or more before `now_ms`.
fn when(ms: i64, now_ms: i64, zone: &TimeZone) -> String {
    if now_ms - ms < 86_400_000 {
        return clock(ms, zone).unwrap_or_default();
    }
    jiff::Timestamp::from_millisecond(ms)
        .map(|t| {
            t.to_zoned(zone.clone())
                .strftime("%b %-d %-I:%M %p")
                .to_string()
        })
        .unwrap_or_default()
}

/// `2 h 31 m`, `45 m`, `3 d 4 h`.
fn span(ms: i64) -> String {
    let minutes = ms.max(0) / 60_000;
    match minutes {
        0..60 => format!("{minutes} m"),
        60..1440 if minutes % 60 == 0 => format!("{} h", minutes / 60),
        60..1440 => format!("{} h {} m", minutes / 60, minutes % 60),
        _ if minutes % 1440 < 60 => format!("{} d", minutes / 1440),
        _ => format!("{} d {} h", minutes / 1440, minutes % 1440 / 60),
    }
}
