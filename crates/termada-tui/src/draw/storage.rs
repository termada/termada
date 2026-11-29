//! The Archive storage screen and its add form.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use termada_config::{ArchiveRule, StoreKind};

use super::bars::boxed;
use super::{popup, put};
use crate::layout;
use crate::theme::Palette;
use crate::view::{ClientView, FormField, FormStatus, StoreForm};

const WIDTH: u16 = 84;

/// The stores, the default rule, and the keys, with the store at `cursor`
/// highlighted.
pub fn list(buf: &mut Buffer, screen: Rect, view: &ClientView, cursor: usize) {
    let archive = &view.config.config.archive;
    let mut lines: Vec<(String, Style)> = Vec::new();
    let st = popup::styles(&view.palette);
    let base = st.base;
    if archive.stores.is_empty() {
        lines.push(("No stores: archives stay on this machine.".into(), st.dim));
    }
    for (i, s) in archive.stores.iter().enumerate() {
        let key = match (&s.profile, s.kind) {
            (_, StoreKind::Machine) => "paired over Termada Link".to_owned(),
            (Some(p), _) => format!("AWS profile {p}"),
            (None, _) => "key in the secret store".to_owned(),
        };
        let style = if i == cursor { st.selected } else { base };
        lines.push((
            format!("{:<14}{:<8}{:<24}{key}", s.name, s.kind.name(), s.place()),
            style,
        ));
    }
    lines.push((String::new(), base));
    lines.push((rule_line(&archive.default), st.key));
    if !archive.projects.is_empty() {
        lines.push((
            format!(
                "{} project rule{} in the config file",
                archive.projects.len(),
                if archive.projects.len() == 1 { "" } else { "s" }
            ),
            st.dim,
        ));
    }
    lines.push((String::new(), base));
    lines.push((
        "a add · p probe · d remove · ↑↓ choose · esc close".into(),
        st.dim,
    ));
    draw_lines(buf, screen, ("Archive storage", &view.palette), &lines);
}

/// The default rule in one line.
fn rule_line(rule: &ArchiveRule) -> String {
    let mut parts = vec![if rule.stores.is_empty() {
        "Default: keep archives on this machine".to_owned()
    } else {
        format!("Default: send to {}", rule.stores.join(" and "))
    }];
    if let Some(days) = rule.keep_local_days {
        parts.push(format!("keep the local copy {days} days"));
    }
    if rule.free_transcripts {
        parts.push("free transcripts".into());
    }
    if let Some(days) = rule.auto_archive_days {
        parts.push(format!("archive after {days} idle days"));
    }
    if rule.auto_archive_merged {
        parts.push("archive when the pull request merges".into());
    }
    parts.join(", ")
}

/// The add form: one line per field the kind asks for, the secret as
/// dots, and where the form stands.
pub fn form(buf: &mut Buffer, screen: Rect, form: &StoreForm, p: &Palette) {
    let st = popup::styles(p);
    let base = st.base;
    let mut lines: Vec<(String, Style)> = form
        .fields()
        .iter()
        .map(|&field| {
            let value = match field {
                FormField::Kind => format!("< {} >", form.kind.name()),
                FormField::Secret => "•".repeat(form.text(field).chars().count()),
                _ => form.text(field).to_owned(),
            };
            let style = if field == form.focus {
                st.selected
            } else {
                base
            };
            (format!("{:<16}{value}", label(field)), style)
        })
        .collect();
    lines.push((String::new(), base));
    lines.push(match &form.status {
        FormStatus::Editing => (
            "tab next · ←→ kind · enter on the last field or ctrl-s to test and save · esc back"
                .into(),
            st.dim,
        ),
        FormStatus::Testing => (
            "testing the store: write, read back, list, delete…".into(),
            st.warn,
        ),
        FormStatus::Failed(reason) => (reason.clone(), st.error),
    });
    draw_lines(buf, screen, ("Add a store", p), &lines);
}

fn label(field: FormField) -> &'static str {
    match field {
        FormField::Name => "name",
        FormField::Kind => "kind",
        FormField::Bucket => "bucket",
        FormField::Region => "region",
        FormField::Endpoint => "endpoint",
        FormField::Account => "account",
        FormField::Profile => "AWS profile",
        FormField::KeyId => "access key ID",
        FormField::Secret => "secret key",
        FormField::Machine => "paired machine",
    }
}

fn draw_lines(
    buf: &mut Buffer,
    screen: Rect,
    (title, p): (&str, &Palette),
    lines: &[(String, Style)],
) {
    let height = layout::cells(lines.len()).saturating_add(3);
    let inner = boxed(buf, screen, (WIDTH, height), title, p);
    for (y, (text, style)) in lines.iter().enumerate() {
        let Ok(y) = u16::try_from(y) else { break };
        if y >= inner.height {
            break;
        }
        let line = Rect {
            y: inner.y + y,
            height: 1,
            ..inner
        };
        put(buf, line, 0, text, *style);
    }
}
