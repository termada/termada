//! Questions and text entry in a box in the middle of the screen, with
//! buttons a click can press, instead of a line on the mode bar.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::Line;
use unicode_width::UnicodeWidthChar;

use super::bars::{boxed, popup_content, popup_rect};
use super::{popup, put, wrap};
use crate::layout;
use crate::view::{ClientView, Confirmed, Prompt, TextTarget};

/// The box's narrowest and widest content.
const WIDTHS: (u16, u16) = (44, 72);

/// The prompt's box and its two buttons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptBox {
    /// The whole box.
    pub outer: Rect,
    /// `ok` or `yes`: Enter, or `y`.
    pub yes: Rect,
    /// `cancel` or `no`: Esc.
    pub no: Rect,
    /// Clickable choice rows `(option_index, row_rect)` for `Prompt::Script` choices.
    pub choices: Vec<(usize, Rect)>,
    title: String,
    /// Rendered body rows.
    body: Vec<BodyRow>,
    /// The buttons' words; a question with one button has no `no`.
    labels: (String, String),
    /// Footer key hint.
    hint: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BodyRow {
    Plain(Line<'static>),
    Dim(String),
    Field(String),
    Choice {
        index: usize,
        label: String,
        selected: bool,
    },
}

/// What a text prompt asks for, and a hint under the field.
fn title(target: &TextTarget) -> (&'static str, Option<&'static str>) {
    match target {
        TextTarget::Workspace(_) => ("Rename project", Some("empty uses the folder's name")),
        TextTarget::Tab(_) => ("Rename tab", None),
        TextTarget::Pane(_) => ("Rename pane", None),
        TextTarget::NewTab(_) => ("New tab", Some("empty uses the next number")),
        TextTarget::NewWorkspace => ("New project", Some("empty uses the folder's name")),
        TextTarget::NewChatFolder { .. } => {
            ("Name the project", Some("empty uses the folder's name"))
        }
        TextTarget::NewProject { .. } => ("New project", Some("its folder's name")),
        TextTarget::CloneInto { .. } => ("Clone into", Some("a new folder; ~ is the home folder")),
        TextTarget::NewWorktree(_) => ("New worktree", Some("a branch; empty makes up a name")),
        TextTarget::Commit(..) => ("Commit message", None),
        TextTarget::PairCode => (
            "Pair with a machine",
            Some("the code `termada machine invite` shows there"),
        ),
        TextTarget::Search(Some(_)) => ("Search this project's panes", None),
        TextTarget::Search(None) => ("Search every pane", None),
    }
}

/// A question's title and its two buttons.
fn asking(on_yes: &Confirmed) -> (String, (String, String)) {
    match on_yes {
        Confirmed::PrAction { action, .. } => {
            use termada_proto::PrLifecycleAction as A;
            let verb = match action {
                A::Ready => "mark ready",
                A::ConvertToDraft => "convert",
                A::UpdateBranch => "update",
                A::DisableAutoMerge => "disable",
                A::Close => "close PR",
                A::Reopen => "reopen",
            };
            (action.label().into(), (verb.into(), "cancel".into()))
        }
        Confirmed::PrResolveConflicts { .. } => (
            "Resolve merge conflicts".into(),
            ("ask agent".into(), "cancel".into()),
        ),
        _ => ("Are you sure?".into(), ("yes".into(), "no".into())),
    }
}

/// The end of `text` that fits `width` columns with the cursor after it.
fn tail(text: &str, width: usize) -> String {
    let room = width.saturating_sub(1);
    let mut used = 0;
    let mut start = text.len();
    for (i, ch) in text.char_indices().rev() {
        used += ch.width().unwrap_or(0);
        if used > room {
            break;
        }
        start = i;
    }
    format!("{}█", &text[start..])
}

/// The narrowest a name typed in place gets.
const FIELD_MIN: u16 = 20;

/// Where a name renamed in place is typed: over the name, at least
/// `FIELD_MIN` columns wide, kept on `screen`. `None` while no prompt
/// is open or it asks in the middle.
pub fn field(view: &ClientView, screen: Rect) -> Option<Rect> {
    let Some(Prompt::Text { at: Some(at), .. }) = &view.prompt else {
        return None;
    };
    let width = at.width.max(FIELD_MIN).min(screen.width);
    Some(Rect {
        x: at.x.min(screen.right().saturating_sub(width)),
        y: at.y.min(screen.bottom().saturating_sub(1)),
        width,
        height: 1,
    })
}

fn wrap_paragraphs(text: &str, width: usize) -> Vec<String> {
    text.split('\n')
        .flat_map(|p| {
            let lines = wrap(p, width);
            if lines.is_empty() {
                vec![String::new()]
            } else {
                lines
            }
        })
        .collect()
}

/// The open prompt's box on `screen`, if a prompt is open in the middle.
pub fn layout(view: &ClientView, screen: Rect) -> Option<PromptBox> {
    if field(view, screen).is_some() {
        return None;
    }
    let room = screen.width.saturating_sub(6).clamp(1, WIDTHS.1);
    let (title, width, mut body, labels, hint) = match view.prompt.as_ref()? {
        Prompt::Text { target, text, .. } => {
            let (title, hint) = title(target);
            let width = (layout::cols(title) + 2).max(WIDTHS.0).min(room);
            let mut body = vec![BodyRow::Field(tail(
                text,
                usize::from(width.saturating_sub(4)),
            ))];
            body.extend(hint.map(|h| BodyRow::Dim(h.to_owned())));
            (
                title.to_owned(),
                width,
                body,
                ("ok".into(), "cancel".into()),
                "enter · esc",
            )
        }
        Prompt::Confirm { question, on_yes } => {
            let (title, labels) = asking(on_yes);
            let width = (layout::cols(question) + 4).max(WIDTHS.0).min(room);
            let body = wrap_paragraphs(question, usize::from(width.saturating_sub(4)))
                .into_iter()
                .map(|l| BodyRow::Plain(Line::raw(l)))
                .collect();
            (title, width, body, labels, "y · n")
        }
        Prompt::PrMerge {
            number,
            title,
            methods,
            cursor,
            auto,
            auto_allowed,
            warning,
            ..
        } => {
            let heading = if *auto {
                format!("Auto-merge pull request #{number}")
            } else {
                format!("Merge pull request #{number}")
            };
            let mut wanted = (layout::cols(&heading) + 4)
                .max(layout::cols(title) + 4)
                .max(WIDTHS.0);
            if let Some(warn) = warning {
                wanted = wanted.max(layout::cols(warn) + 4);
            }
            for (i, m) in methods.iter().enumerate() {
                let row = format!("{}. {}", i + 1, m.label());
                wanted = wanted.max(layout::cols(&row) + 6);
            }
            if *auto_allowed {
                wanted = wanted.max(layout::cols("[✓] Auto-merge when checks pass (a)") + 6);
            }
            let width = wanted.min(room);
            let inner_cols = usize::from(width.saturating_sub(4));
            let mut body: Vec<BodyRow> = wrap_paragraphs(title, inner_cols)
                .into_iter()
                .map(|l| BodyRow::Plain(Line::raw(l)))
                .collect();
            if let Some(warn) = warning {
                body.extend(
                    wrap_paragraphs(warn, inner_cols)
                        .into_iter()
                        .map(BodyRow::Dim),
                );
            }
            for (i, m) in methods.iter().enumerate() {
                let key_hint = match m {
                    termada_proto::PrMergeMethod::Squash => "s",
                    termada_proto::PrMergeMethod::Merge => "m",
                    termada_proto::PrMergeMethod::Rebase => "b",
                };
                body.push(BodyRow::Choice {
                    index: i,
                    label: format!("{}. {} ({key_hint})", i + 1, m.label()),
                    selected: i == *cursor,
                });
            }
            if *auto_allowed {
                let box_mark = if *auto { "✓" } else { " " };
                body.push(BodyRow::Choice {
                    index: methods.len(),
                    label: format!("[{box_mark}] Auto-merge when checks pass (a)"),
                    selected: false,
                });
            }
            let yes_label = if *auto { "auto-merge" } else { "merge" };
            let hint = if *auto_allowed {
                "↑↓ · enter confirm · a auto-merge · esc cancel"
            } else {
                "↑↓ · enter confirm · esc cancel"
            };
            (
                heading,
                width,
                body,
                (yes_label.into(), "cancel".into()),
                hint,
            )
        }
        Prompt::Script {
            title,
            message,
            kind,
            text,
            cursor,
            ..
        } => {
            let mut wanted = layout::cols(title) + 4;
            if let Some(msg) = message {
                wanted = wanted.max(layout::cols(msg) + 4);
            }
            if let termada_proto::UiPromptKind::Choice { options } = kind {
                for (i, opt) in options.iter().enumerate() {
                    let row = format!("{}. {opt}", i + 1);
                    wanted = wanted.max(layout::cols(&row) + 6);
                }
            }
            let width = wanted.max(WIDTHS.0).min(room);
            let inner_cols = usize::from(width.saturating_sub(4));
            let mut body = Vec::new();
            match kind {
                termada_proto::UiPromptKind::Confirm => {
                    if let Some(msg) = message {
                        body.extend(
                            wrap_paragraphs(msg, inner_cols)
                                .into_iter()
                                .map(|l| BodyRow::Plain(Line::raw(l))),
                        );
                    }
                    (
                        title.clone(),
                        width,
                        body,
                        ("yes".into(), "no".into()),
                        "y · n",
                    )
                }
                termada_proto::UiPromptKind::Text { .. } => {
                    body.push(BodyRow::Field(tail(text, inner_cols)));
                    if let Some(msg) = message {
                        body.extend(
                            wrap_paragraphs(msg, inner_cols)
                                .into_iter()
                                .map(BodyRow::Dim),
                        );
                    }
                    (
                        title.clone(),
                        width,
                        body,
                        ("ok".into(), "cancel".into()),
                        "enter · esc",
                    )
                }
                termada_proto::UiPromptKind::Choice { options } => {
                    if let Some(msg) = message {
                        body.extend(
                            wrap_paragraphs(msg, inner_cols)
                                .into_iter()
                                .map(|l| BodyRow::Plain(Line::raw(l))),
                        );
                    }
                    let max_choice_rows = usize::from(screen.height.saturating_sub(10)).max(3);
                    let start = if *cursor >= max_choice_rows {
                        cursor + 1 - max_choice_rows
                    } else {
                        0
                    };
                    for (i, opt) in options.iter().enumerate().skip(start).take(max_choice_rows) {
                        let prefix = if i < 9 {
                            format!("{}. ", i + 1)
                        } else {
                            "   ".to_owned()
                        };
                        body.push(BodyRow::Choice {
                            index: i,
                            label: format!("{prefix}{opt}"),
                            selected: i == *cursor,
                        });
                    }
                    (
                        title.clone(),
                        width,
                        body,
                        ("ok".into(), "cancel".into()),
                        "↑↓ · enter · esc",
                    )
                }
            }
        }
    };
    // The body, a gap, the buttons.
    let outer = popup_rect(screen, (width, layout::cells(body.len()).saturating_add(5)));
    let content = popup_content(outer);
    // On a short screen the body gives up its last lines, so the buttons
    // stay in the box.
    let rows = layout::cells(body.len()).min(content.height.saturating_sub(2));
    body.truncate(usize::from(rows));
    let mut choices = Vec::new();
    for (y, row) in (0u16..).zip(&body) {
        if let BodyRow::Choice { index, .. } = row {
            choices.push((
                *index,
                Rect {
                    x: content.x + 1,
                    y: content.y + y,
                    width: content.width.saturating_sub(2),
                    height: 1,
                },
            ));
        }
    }
    let buttons = content.y + rows + 1;
    let button = |x: u16, label: &str| Rect {
        x,
        y: buttons,
        width: layout::cols(label) + 4,
        height: 1,
    };
    let yes = button(content.x + 1, &labels.0);
    let no = if labels.1.is_empty() {
        Rect { width: 0, ..yes }
    } else {
        button(yes.right() + 2, &labels.1)
    };
    Some(PromptBox {
        outer,
        yes,
        no,
        choices,
        title,
        body,
        labels,
        hint,
    })
}

/// Draws the open prompt, if any.
pub fn draw(buf: &mut Buffer, screen: Rect, view: &ClientView) {
    if let (Some(at), Some(Prompt::Text { text, .. })) = (field(view, screen), &view.prompt) {
        let style = popup::styles(&view.palette).base.bg(view.palette.surface0);
        super::fill(buf, at, " ", style);
        put(buf, at, 0, &tail(text, usize::from(at.width)), style);
        return;
    }
    let Some(b) = layout(view, screen) else {
        return;
    };
    let p = view.palette;
    let s = popup::styles(&p);
    let inner = boxed(
        buf,
        screen,
        (
            b.outer.width.saturating_sub(2),
            b.outer.height.saturating_sub(1),
        ),
        &b.title,
        &p,
    );
    for (y, item) in (0u16..).zip(&b.body) {
        let row = Rect {
            y: inner.y + y,
            height: 1,
            ..inner
        };
        match item {
            BodyRow::Field(text) => {
                let field = Rect {
                    x: row.x + 1,
                    width: row.width.saturating_sub(2),
                    ..row
                };
                super::fill(buf, field, " ", s.base.bg(p.surface0));
                put(buf, field, 1, text, s.base.bg(p.surface0));
            }
            BodyRow::Dim(text) => {
                put(buf, row, 2, text, s.dim);
            }
            BodyRow::Plain(line) => {
                let at = Rect {
                    x: row.x + 1,
                    width: row.width.saturating_sub(1),
                    ..row
                };
                buf.set_line(at.x, at.y, &line.clone().patch_style(s.base), at.width);
            }
            BodyRow::Choice {
                label, selected, ..
            } => {
                let style = if *selected { s.selected } else { s.base };
                let at = Rect {
                    x: row.x + 1,
                    width: row.width.saturating_sub(2),
                    ..row
                };
                super::fill(buf, at, " ", style);
                put(buf, at, 1, label, style);
            }
        }
    }
    put(buf, b.yes, 0, &format!("[ {} ]", b.labels.0), s.selected);
    if b.no.width > 0 {
        put(buf, b.no, 0, &format!("[ {} ]", b.labels.1), s.base);
    }
    let row = Rect {
        y: b.yes.y,
        height: 1,
        ..inner
    };
    let hint_cols = layout::cols(b.hint);
    let right_of_buttons = if b.no.width > 0 {
        b.no.right()
    } else {
        b.yes.right()
    };
    let hint_x = row.width.saturating_sub(hint_cols + 1);
    if row.x + hint_x > right_of_buttons + 1 {
        put(buf, row, hint_x, b.hint, s.dim);
    }
}
