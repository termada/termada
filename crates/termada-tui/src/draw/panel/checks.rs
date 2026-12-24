//! Draws one GitHub Actions run in PR Preview: its jobs and steps, then the
//! log of the step selected.

use super::{dim, put, truncate};
use crate::{control::checks::Checks, view::ClientView};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::Style,
};
use termada_proto::{
    PrCheckState as State,
    checks::{Job, Step, StepId},
};
use unicode_width::UnicodeWidthChar;

/// A job's heading, or one of its steps.
struct Row<'a>(&'a Job, Option<&'a Step>);
impl Row<'_> {
    fn id(&self) -> Option<StepId> {
        self.1.map(|s| (self.0.id, s.number))
    }
}

/// The rows that fit in the top half of `area`, around the step selected.
fn rows(c: &Checks, area: Rect) -> Vec<Row<'_>> {
    let mut rows = Vec::new();
    for job in c.run.iter().flat_map(|run| &run.jobs) {
        rows.push(Row(job, None));
        rows.extend(job.steps.iter().map(|step| Row(job, Some(step))));
    }
    let height = usize::from(area.height.saturating_sub(3)) / 2;
    let focus = rows
        .iter()
        .position(|row| row.id() == c.selected)
        .unwrap_or(0);
    let skip = focus
        .saturating_sub(height / 2)
        .min(rows.len().saturating_sub(height));
    rows.into_iter().skip(skip).take(height).collect()
}

/// The step drawn at `at`.
pub(crate) fn hit(c: &Checks, area: Rect, at: Position) -> Option<StepId> {
    let index = usize::from(at.y.checked_sub(area.y)?.checked_sub(1)?);
    rows(c, area).get(index)?.id()
}

/// `text` in lines of at most `width` columns.
fn wrapped(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut line = String::new();
        let mut used = 0;
        for ch in raw.chars() {
            let n = ch.width().unwrap_or(0);
            if used + n > width {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push(ch);
            used += n;
        }
        lines.push(line);
    }
    lines
}

pub(crate) fn draw(buf: &mut Buffer, area: Rect, view: &ClientView, c: &Checks) {
    let p = &view.palette;
    let mut y = area.y;
    let width = usize::from(area.width);
    let mut line = |text: &str, style: Style| {
        if y < area.bottom() {
            put(
                buf,
                Rect::new(area.x, y, area.width, 1),
                0,
                &truncate(text, width),
                style,
            );
            y += 1;
        }
    };
    let status = if c.loading.is_some() {
        "loading…"
    } else if c.run.as_ref().is_some_and(|r| r.active) {
        "live"
    } else {
        "esc back"
    };
    line(
        &format!("Checks · #{} · {status}", c.target.run),
        Style::new().fg(p.yellow),
    );
    let rows = rows(c, area);
    let page = usize::from(area.height).saturating_sub(rows.len() + 2);
    for row in rows {
        let selected = row.id().is_some() && row.id() == c.selected;
        let Row(job, step) = row;
        let (icon, color) = match step.map_or(job.state, |s| s.state) {
            State::Passed => ("✓", p.green),
            State::Failed => ("✗", p.red),
            State::Skipped => ("–", p.overlay0),
            State::Pending => ("●", p.yellow),
        };
        if let Some(step) = step {
            let marker = if selected { "›" } else { " " };
            let duration = step
                .start_ms
                .map(|start| {
                    format!(
                        " {}s",
                        step.end_ms
                            .unwrap_or(view.now_ms)
                            .saturating_sub(start)
                            .max(0)
                            / 1000
                    )
                })
                .unwrap_or_default();
            let name = truncate(&step.name, width.saturating_sub(5 + duration.len()));
            line(
                &format!("{marker}  {icon} {name}{duration}"),
                Style::new().fg(color),
            );
        } else {
            line(&format!("{icon} {}", job.name), Style::new().fg(color));
        }
    }
    if c.confirm {
        line("Rerun failed jobs?  y / n", Style::new().fg(p.yellow));
        return;
    }
    let log = c.run.as_ref().and_then(|r| r.log.as_ref());
    let (body, style) = if let Some(error) = &c.error {
        (error.as_str(), Style::new().fg(p.red))
    } else if let Some(result) = log {
        match result {
            Ok(log) => (log.as_str(), Style::new()),
            Err(error) => (error.as_str(), Style::new().fg(p.red)),
        }
    } else if c.loading.is_some() {
        ("Loading…", dim())
    } else if c.current().is_some_and(|(j, _)| j.state == State::Pending) {
        ("The log is available when the job finishes", dim())
    } else {
        ("↑↓ select step · Enter view log", dim())
    };
    let label = if c.error.is_some() {
        "r retry".to_owned()
    } else if let Some((job, step)) = c.current() {
        format!("{} / {}", job.name, step.name)
    } else {
        "No steps yet".into()
    };
    line(&label, Style::new().fg(p.yellow));
    let lines = wrapped(body, width);
    let skip = lines.len().saturating_sub(page).saturating_sub(c.scroll);
    for text in lines.iter().skip(skip).take(page) {
        line(text, style)
    }
}
