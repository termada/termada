//! The view picker: a plain `termada` lists the views no window shows,
//! newest first. Enter takes the top one, `n` starts a new view, `x`
//! forgets one.

use std::path::Path;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use crate::app::{ClientError, restore_terminal, setup_terminal};
use crate::navigator::age;
use crate::views::{self, Listed, ViewId};

/// What the person picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Show this view.
    Take(ViewId),
    /// Start a new view.
    New,
    /// Start nothing.
    Quit,
}

const HELP: &str = "enter open · n new window · x forget · esc quit";

/// Shows the views in `dir` that no window shows, and `marked` when another
/// window shows it, until the person picks.
pub fn choose(dir: &Path, marked: Option<&ViewId>) -> Result<Choice, ClientError> {
    let mut caps = crate::term_caps::TermCaps::from_env();
    let (mut term, _) = setup_terminal(&mut caps)?;
    let result = pick(&mut term, dir, marked);
    drop(term);
    restore_terminal();
    result
}

fn pick<B: ratatui::backend::Backend>(
    term: &mut ratatui::Terminal<B>,
    dir: &Path,
    marked: Option<&ViewId>,
) -> Result<Choice, ClientError>
where
    ClientError: From<B::Error>,
{
    let mut cursor = 0;
    loop {
        let all = views::list(dir);
        let held = marked.and_then(|m| all.iter().find(|l| &l.id == m && l.held).cloned());
        let open: Vec<Listed> = all.into_iter().filter(|l| !l.held).collect();
        cursor = cursor.min(open.len().saturating_sub(1));
        let now = crate::app::now_ms();
        term.draw(|f| {
            let area = f.area();
            draw(f.buffer_mut(), area, &open, held.as_ref(), cursor, now);
        })?;
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => cursor = cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => cursor += 1,
            KeyCode::Enter => {
                return Ok(open
                    .get(cursor)
                    .map_or(Choice::New, |l| Choice::Take(l.id.clone())));
            }
            KeyCode::Char('n') => return Ok(Choice::New),
            KeyCode::Char('x') => {
                if let Some(l) = open.get(cursor)
                    && let Ok(claim) = views::claim(dir, &l.id)
                {
                    let _ = claim.forget();
                }
            }
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Ok(Choice::Quit);
            }
            KeyCode::Esc | KeyCode::Char('q') => return Ok(Choice::Quit),
            _ => {}
        }
    }
}

/// One line for a view: its workspace, machine, and when it was shown.
pub fn line(listed: &Listed, now_ms: i64) -> String {
    let r = &listed.record;
    let label = if r.label.is_empty() { "-" } else { &r.label };
    format!("{label}  {}  {}", r.machine_name, age(now_ms, r.shown_ms))
}

/// Draws the list with `cursor` on one of `open`, and `held` above it.
pub fn draw(
    buf: &mut Buffer,
    area: Rect,
    open: &[Listed],
    held: Option<&Listed>,
    cursor: usize,
    now_ms: i64,
) {
    let mut y = area.y;
    let mut put = |text: &str, style: Style| {
        if y < area.bottom() {
            buf.set_stringn(
                area.x + 1,
                y,
                text,
                usize::from(area.width.saturating_sub(2)),
                style,
            );
            y += 1;
        }
    };
    put(
        "Windows to return to",
        Style::new().add_modifier(Modifier::BOLD),
    );
    put("", Style::new());
    if let Some(h) = held {
        let text = format!("  {}  (showing in another window)", line(h, now_ms));
        put(&text, Style::new().add_modifier(Modifier::DIM));
    }
    for (i, l) in open.iter().enumerate() {
        let (mark, style) = if i == cursor {
            ("›", Style::new().add_modifier(Modifier::REVERSED))
        } else {
            (" ", Style::new())
        };
        put(&format!("{mark} {}", line(l, now_ms)), style);
    }
    if open.is_empty() {
        put("  no other windows; enter starts a new one", Style::new());
    }
    put("", Style::new());
    put(HELP, Style::new().add_modifier(Modifier::DIM));
}
