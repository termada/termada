//! The review panel's keys, clicks, answers, and refreshes.

use ratatui::layout::{Position, Rect};
use std::path::{Path, PathBuf};

use termada_proto::{
    Command, CommandError, CommentStatus, DiffFile, DiffLine, DiffScope, DiffSide, Event,
    FileTones, KeyCode, KeyInput, KeyKind, LineKind, LineRange, Mods, MouseButton, MouseKind,
    PaneId, Query, QueryReply, RestorePlan, Staged, TurnId, Withheld,
};

use super::{After, Effect, QueryFor};
use crate::card::GitAction;
use crate::draw::{self, panel as panel_draw, panel::Tool};
use crate::layout::WidthClass;
use crate::panel::{
    DiffMode, Panel, PanelRow, PanelTab, fingerprint, gap_above, same_place, wanted,
};
use crate::view::{ClientView, CommentTarget, Confirmed, Overlay, Prompt};

mod clicks;
pub(super) use clicks::*;

mod comments;
pub use comments::*;

mod refresh;
pub(super) use refresh::*;

mod keys;
pub(super) use keys::*;

/// How often an open panel asks again.
pub const REFRESH_MS: i64 = 2_000;

/// How many times as long as its last answer took an open panel waits
/// before asking again, so a huge worktree is not compared without pause.
const REST: i64 = 10;

/// How long an unanswered query holds back the next one, and the longest
/// wait between questions.
const STALE_MS: i64 = 10_000;

/// Columns one sideways step moves.
const SIDEWAYS: u16 = 8;

/// Rows one wheel step scrolls.
pub(super) const WHEEL: usize = 3;

/// Rows from the top of the body whose files get tones asked for, and
/// whose lines are wanted first: more than any screen is tall, so it holds
/// without knowing the screen.
const ASK_ROWS: usize = 200;

/// Rows from the top shown that count as on screen when a file there has
/// no lines yet: as tall as any screen the panel is drawn on.
const SCREEN_ROWS: usize = 120;

/// The review key: opens the panel on the focused pane at the latest
/// turn (or uncommitted changes), focuses an open panel, or closes a
/// focused one. An unfocused panel on another pane than the focused one moves to
/// the focused pane, so it always reviews the agent beside it.
pub(super) fn toggle(view: &mut ClientView) -> Vec<Effect> {
    let focused = view.focused();
    match view.panel_mut() {
        Some(panel) if panel.focused => {
            view.set_panel(None);
            Vec::new()
        }
        Some(panel) if focused.is_none_or(|f| f == panel.pane) => {
            panel.focused = true;
            Vec::new()
        }
        _ => match focused {
            Some(pane) => open_following(view, pane),
            None => Vec::new(),
        },
    }
}

/// Opens the panel on `pane` following its latest turn, or on its
/// uncommitted changes before its first turn.
pub(super) fn open_following(view: &mut ClientView, pane: PaneId) -> Vec<Effect> {
    let latest = super::scope::latest_turn(view, pane, None);
    let effects = open(
        view,
        pane,
        latest.map_or(DiffScope::Uncommitted, DiffScope::Turn),
    );
    if let Some(panel) = view.panel_mut() {
        panel.follow = latest.is_some();
    }
    effects
}

/// Opens the panel on `pane` at `scope`, focused, and asks for its diff.
pub(super) fn open(view: &mut ClientView, pane: PaneId, scope: DiffScope) -> Vec<Effect> {
    let mut panel = Panel::new(pane, scope);
    panel.focused = true;
    panel.mode = DiffMode::of_split(view.review_split);
    panel.wrap = view.review_wrap;
    panel.all_open = view.review_all_open;
    view.set_panel(Some(panel));
    ask(view)
}

/// Opens every file in every panel, or closes them all; kept.
fn toggle_all_open(view: &mut ClientView, page: usize) {
    let Some(all_open) = view.panel().map(|p| !p.all_open) else {
        return;
    };
    view.review_all_open = all_open;
    for panel in view.panels.values_mut() {
        panel.set_all_open(all_open);
    }
    if let Some(panel) = view.panel_mut() {
        keep_in_sight(panel, page);
    }
}

/// `d`: lays changed lines side by side, or back in one column, in every
/// panel of the window, keeping each on the line it was on, as far down
/// the panel as it was.
fn toggle_split(view: &mut ClientView) {
    view.review_split = !view.review_split;
    let mode = DiffMode::of_split(view.review_split);
    for panel in view.panels.values_mut() {
        let was = panel.rows.get(panel.cursor).copied();
        let down = panel.cursor.saturating_sub(panel.scroll);
        let file = panel.file;
        panel.set_mode(mode);
        match was.and_then(|row| same_place(&panel.rows, row)) {
            Some(row) => {
                panel.cursor = row;
                panel.scroll = row.saturating_sub(down);
            }
            None => jump_to_file(panel, file),
        }
    }
}

/// Why lines above a hunk show empty.
const NO_GAP_TEXT: &str = "no text for these lines: the file is over 1 MiB, or this machine's \
                           Termada is older; run `termada upgrade` there";

/// The hunk heading the cursor is on, or above the shown line it is on,
/// with its file and hunk, when that hunk has unchanged lines above it.
fn gap_under_cursor(panel: &Panel) -> Option<(usize, usize, usize)> {
    let heading = match panel.rows.get(panel.cursor)? {
        PanelRow::Hunk { .. } => panel.cursor,
        PanelRow::Context { .. } => (0..panel.cursor)
            .rev()
            .find(|i| matches!(panel.rows[*i], PanelRow::Hunk { .. }))?,
        _ => return None,
    };
    let PanelRow::Hunk { file, hunk } = panel.rows[heading] else {
        return None;
    };
    let f = panel.reply.as_ref()?.view.files.get(file)?;
    gap_above(f, hunk).map(|_| (heading, file, hunk))
}

/// Shows the unchanged lines above hunk `hunk` of file `file`, or hides
/// them, with the cursor on the hunk's heading at row `heading`. True when
/// they are now shown and the daemon sent no text for them.
fn toggle_gap(panel: &mut Panel, heading: usize, file: usize, hunk: usize) -> bool {
    panel.toggle_gap(file, hunk);
    panel.cursor = heading;
    panel
        .reply
        .as_ref()
        .and_then(|r| r.view.files.get(file))
        .is_some_and(|f| {
            panel.gap_open(f, hunk)
                && panel
                    .tones
                    .get(&f.path)
                    .is_some_and(|t| t.new_text.is_empty())
        })
}

/// The question that confirms a restore: the files, the first three by
/// name, and warnings; `None` when nothing would change.
pub fn restore_question(plan: &RestorePlan, number: u32) -> Option<String> {
    let n = plan.files.len();
    if n == 0 {
        return None;
    }
    let place = plan.top.file_name().map_or_else(String::new, |name| {
        format!(" in {}", name.to_string_lossy())
    });
    let mut question = format!(
        "restore {n} {}{place} to before turn {number}: {}?",
        files(n),
        named(&plan.files)
    );
    if !plan.edited_since.is_empty() {
        question.push_str(&format!(
            " {} changed since the agent finished.",
            named(&plan.edited_since)
        ));
    }
    if plan.head_moved {
        question.push_str(" HEAD moved since this turn.");
    }
    let big = plan.unrestorable.len();
    if big > 0 {
        let verb = if big == 1 { "is" } else { "are" };
        question.push_str(&format!(
            " {big} {} {verb} too large to restore.",
            files(big)
        ));
    }
    let outside = plan.unreported.len();
    if outside > 0 {
        question.push_str(&format!(" {outside} changed outside its edit tools."));
    }
    let shared = plan.shared.len();
    if shared > 0 {
        question.push_str(&format!(
            " Left as is: {shared} {} another agent may have changed.",
            files(shared)
        ));
    }
    if !plan.ignored.is_empty() {
        question.push_str(&format!(
            " Left as is: {} (ignored by git).",
            named(&plan.ignored)
        ));
    }
    if !plan.elsewhere.is_empty() {
        question.push_str(&format!(
            " {} not restored: press w.",
            worktree_names(&plan.elsewhere)
        ));
    }
    Some(question)
}

/// Up to three of `paths`, then how many more.
fn named(paths: &[PathBuf]) -> String {
    let list = paths
        .iter()
        .take(3)
        .map(|f| f.to_string_lossy())
        .collect::<Vec<_>>()
        .join(", ");
    match paths.len().saturating_sub(3) {
        0 => list,
        more => format!("{list} and {more} more"),
    }
}

fn worktree_names(tops: &[PathBuf]) -> String {
    tops.iter()
        .map(|top| super::worktrees::name(top))
        .collect::<Vec<_>>()
        .join(", ")
}

fn files(n: usize) -> &'static str {
    if n == 1 { "file" } else { "files" }
}

/// Why a restore plan with no files has nothing to do.
fn nothing_to_restore(plan: &RestorePlan) -> String {
    if !plan.ignored.is_empty() {
        format!(
            "nothing to restore: git ignores {}, so no copy was kept",
            named(&plan.ignored)
        )
    } else if !plan.shared.is_empty() {
        "nothing to restore: another agent worked here too".into()
    } else if !plan.unrestorable.is_empty() {
        format!(
            "nothing to restore: {} too large",
            named(&plan.unrestorable)
        )
    } else if !plan.elsewhere.is_empty() {
        format!(
            "nothing to restore here: it changed {}, press w",
            worktree_names(&plan.elsewhere)
        )
    } else {
        "nothing to restore: the agent's files match before this turn".into()
    }
}

/// Where `plan`'s turn is already restored, when that is another worktree:
/// a turn holds one restore, so that one is undone first.
fn restored_elsewhere(view: &ClientView, plan: &RestorePlan) -> Option<String> {
    let top = &view
        .model
        .turns
        .get(&plan.turn)?
        .restored
        .as_ref()?
        .point
        .top;
    (!plan.top.as_os_str().is_empty() && *top != plan.top).then(|| {
        format!(
            "this turn is restored in {}: press U to undo that first",
            super::worktrees::name(top)
        )
    })
}

/// Asks the user to confirm the restore `plan` describes.
pub(super) fn on_restore_plan(view: &mut ClientView, plan: RestorePlan) {
    if let Some(refusal) = restored_elsewhere(view, &plan) {
        view.message = Some(refusal);
        return;
    }
    let number = view.model.turns.get(&plan.turn).map_or(0, |t| t.number);
    match restore_question(&plan, number) {
        Some(question) => {
            let place = (!plan.top.as_os_str().is_empty()).then(|| plan.top.clone());
            view.prompt = Some(Prompt::Confirm {
                question,
                on_yes: Confirmed::RestoreTurn {
                    turn: plan.turn,
                    files: plan.files,
                    place,
                    retry: false,
                },
            });
        }
        None => view.message = Some(nothing_to_restore(&plan)),
    }
}

/// Asks to restore what `plan` covers and put the turn's prompt back in
/// the agent's input; with nothing to restore, puts it back at once.
pub(super) fn on_retry_plan(view: &mut ClientView, plan: RestorePlan) -> Vec<Effect> {
    let turn = plan.turn;
    if let Some(refusal) = restored_elsewhere(view, &plan) {
        view.message = Some(refusal);
        return Vec::new();
    }
    let number = view.model.turns.get(&turn).map_or(0, |t| t.number);
    match restore_question(&plan, number) {
        Some(question) => {
            let place = (!plan.top.as_os_str().is_empty()).then(|| plan.top.clone());
            view.prompt = Some(Prompt::Confirm {
                question: format!("{question} Its prompt goes back in the agent's input."),
                on_yes: Confirmed::RestoreTurn {
                    turn,
                    files: plan.files,
                    place,
                    retry: true,
                },
            });
            Vec::new()
        }
        None => {
            view.message = Some(format!(
                "{}; its prompt is back in the input",
                nothing_to_restore(&plan)
            ));
            put_back_prompt(view, turn)
        }
    }
}

/// Types `turn`'s prompt into its agent, unsent, and hands the keys to the
/// agent so it can be edited.
pub fn put_back_prompt(view: &mut ClientView, turn: TurnId) -> Vec<Effect> {
    let Some(t) = view.model.turns.get(&turn) else {
        return Vec::new();
    };
    let (Some(text), Some(pane)) = (
        t.prompt.clone(),
        view.model.sessions.get(&t.session).map(|s| s.pane),
    ) else {
        return Vec::new();
    };
    let expect_session = Some(t.session);
    if let Some(panel) = view.panel_mut() {
        panel.focused = false;
    }
    vec![Effect::Command(
        Command::PaneSendText {
            pane,
            text,
            expect_session,
            now: true,
        },
        After::Nothing,
    )]
}

/// Asks the user to confirm undoing the shown turn's restore.
fn ask_undo(view: &mut ClientView) {
    let turn = view.panel().and_then(|p| match p.scope {
        DiffScope::Turn(turn) => Some(turn),
        _ => None,
    });
    ask_undo_restore(view, turn);
}

/// The focused chat's last turn: its files go back to before it, after
/// asking; once they have, they come back, after asking.
pub(super) fn undo_last_turn(view: &mut ClientView) -> Vec<Effect> {
    let last = view
        .focused_session()
        .and_then(|s| view.model.turns_of(s.id).first().copied())
        .map(|t| (t.id, t.ended_ms.is_some(), t.restored.is_some()));
    match last {
        None => view.message = Some("this chat has no turns to undo".into()),
        Some((turn, _, true)) => ask_undo_restore(view, Some(turn)),
        Some((_, false, false)) => {
            view.message = Some("the agent is still working on this turn".into());
        }
        Some((turn, true, false)) => {
            return vec![Effect::Query(
                Query::RestorePlan { turn, place: None },
                QueryFor::RestorePlan { turn },
            )];
        }
    }
    Vec::new()
}

/// Asks the user to confirm undoing `turn`'s restore.
fn ask_undo_restore(view: &mut ClientView, turn: Option<TurnId>) {
    let Some((turn, number, n, top)) = turn.and_then(|t| view.model.turns.get(&t)).and_then(|t| {
        let restored = t.restored.as_ref()?;
        Some((t.id, t.number, restored.files.len(), &restored.point.top))
    }) else {
        view.message = Some("nothing to undo".into());
        return;
    };
    let place = super::worktrees::name(top);
    view.prompt = Some(Prompt::Confirm {
        question: format!(
            "undo the restore of {n} {} in {place} from turn {number}?",
            files(n)
        ),
        on_yes: Confirmed::UndoRestore(turn),
    });
}

/// The turns of the pane's session, newest first.
pub(super) fn turns(view: &ClientView, pane: PaneId) -> Vec<TurnId> {
    view.model
        .session_in(pane)
        .map(|s| view.model.turns_of(s.id).iter().map(|t| t.id).collect())
        .unwrap_or_default()
}

/// Asks the daemon for the panel's diff, with the lines of the files it
/// shows open, and takes the session's comments from the model. Before
/// the first answer it knows only the files opened by hand, unless every
/// file opens.
fn ask(view: &mut ClientView) -> Vec<Effect> {
    refresh_comments(view);
    let now = view.now_ms;
    let Some(panel) = view.panel_mut() else {
        return Vec::new();
    };
    panel.loading = true;
    panel.stale = false;
    panel.asked_ms = now;
    let open = match &panel.reply {
        Some(_) => Some(wanted(panel, ASK_ROWS)),
        None if panel.all_open => None,
        None => Some(panel.opened.iter().cloned().collect()),
    };
    panel.asked_lines.clone_from(&open);
    let (pane, scope, place) = (panel.pane, panel.scope, panel.place.clone());
    let hide_whitespace = view.review_hide_whitespace;
    vec![Effect::Query(
        Query::Diff {
            pane,
            scope,
            place: place.clone(),
            open,
            hide_whitespace,
        },
        QueryFor::Diff {
            pane,
            scope,
            place,
            hide_whitespace,
        },
    )]
}

/// Asks again at once when an open file on screen has no lines yet and
/// the last question did not ask for them: one the cursor or the wheel
/// just reached, or one whose diff changed. One the daemon held back
/// though asked for waits for the next refresh, so this never loops.
fn ask_lines(view: &mut ClientView) -> Vec<Effect> {
    let waiting = view.panel().is_some_and(|p| {
        let Some(reply) = p
            .reply
            .as_ref()
            .filter(|_| p.tab == PanelTab::Diff && !p.loading)
        else {
            return false;
        };
        let asked = |path: &Path| {
            p.asked_lines
                .as_ref()
                .is_none_or(|asked| asked.iter().any(|a| a == path))
        };
        p.rows
            .get(p.cursor)
            .into_iter()
            .chain(p.rows.iter().skip(p.scroll).take(SCREEN_ROWS))
            .filter_map(|r| reply.view.files.get(r.file()))
            .any(|f| f.withheld == Some(Withheld::NotSent) && !p.is_folded(f) && !asked(&f.path))
    });
    if waiting { ask(view) } else { Vec::new() }
}

/// Shows another scope from its top, and asks for it.
pub(super) fn set_scope(view: &mut ClientView, scope: DiffScope) -> Vec<Effect> {
    if let Some(panel) = view.panel_mut() {
        panel.rescope(scope);
    }
    ask(view)
}

/// Shows another worktree, `None` following the agent, in a view that has
/// something to show there, and asks for it.
pub(super) fn set_place(view: &mut ClientView, place: Option<PathBuf>) -> Vec<Effect> {
    let Some(panel) = view.panel() else {
        return Vec::new();
    };
    let (scope, follow) = fitting_scope(view, panel, place.as_deref());
    if let Some(panel) = view.panel_mut() {
        panel.rescope(scope);
        panel.place = place;
        panel.follow = follow;
    }
    ask(view)
}

/// The view, and whether it follows newer turns, that `panel` takes in
/// `place`. A turn of the agent that did nothing there would show an
/// empty panel. Following the agent's latest turn: its newest turn that
/// changed files there; with none, the worktree's whole change against
/// its base (the agent's uncommitted changes when following it), still
/// following, so the next worktree with a turn of it shows that turn.
/// On one turn: that turn while it worked there, else as following. The
/// uncommitted and branch views fit anywhere and stay, as does every turn
/// while the agent's session worked there.
fn fitting_scope(view: &ClientView, panel: &Panel, place: Option<&Path>) -> (DiffScope, bool) {
    let latest = super::scope::latest_turn(view, panel.pane, place);
    let whole = match place {
        Some(_) => DiffScope::Branch,
        None => DiffScope::Uncommitted,
    };
    let following = (latest.map_or(whole, DiffScope::Turn), true);
    if panel.follow {
        return following;
    }
    match panel.scope {
        DiffScope::Uncommitted | DiffScope::Branch => (panel.scope, false),
        DiffScope::Session => match latest {
            Some(_) => (DiffScope::Session, false),
            None => (whole, false),
        },
        DiffScope::Turn(turn) => {
            let worked = place.is_some_and(|top| {
                view.model
                    .turns
                    .get(&turn)
                    .and_then(|t| t.place_of(top).map(|p| t.work_in(p) > 0))
                    .unwrap_or(false)
            });
            match worked {
                true => (panel.scope, false),
                false => following,
            }
        }
    }
}

/// The worktree the panel's answer is from, else the one picked.
pub fn shown_top(panel: &Panel) -> Option<PathBuf> {
    panel
        .reply
        .as_ref()
        .and_then(|r| r.top.clone())
        .or_else(|| panel.place.clone())
}

/// The panel's rect and its parts.
fn where_drawn(view: &ClientView, area: Rect) -> Option<(Rect, panel_draw::Parts)> {
    let rect = draw::regions(view, area).panel?;
    let panel = view.panel()?;
    Some((rect, panel_draw::parts(view, panel, rect)))
}

/// Asks for the panel's diff again after a command changed it.
pub fn refresh_panel(view: &mut ClientView) -> Vec<Effect> {
    match view.panel() {
        Some(p) if p.tab == PanelTab::Diff => ask(view),
        _ => Vec::new(),
    }
}

/// `e`: the file under the cursor in the editor, at its new line (its old
/// line for a removed line).
fn edit(panel: &Panel) -> Option<Effect> {
    let reply = panel.reply.as_ref()?;
    let row = *panel.rows.get(panel.cursor)?;
    let file = reply.view.files.get(row.file())?;
    let lines = |hunk: usize| &file.hunks[hunk].lines;
    let line = match row {
        PanelRow::Line { hunk, line, .. } => {
            let l = &lines(hunk)[line];
            if l.kind == LineKind::Removed {
                l.old
            } else {
                l.new
            }
        }
        PanelRow::Pair { hunk, old, new, .. } => new
            .and_then(|i| lines(hunk)[i].new)
            .or_else(|| old.and_then(|i| lines(hunk)[i].old)),
        PanelRow::Hunk { hunk, .. } => lines(hunk).iter().find_map(|l| l.new),
        PanelRow::Context { new, .. } => Some(new),
        PanelRow::File(_) | PanelRow::Note(_) | PanelRow::Comment { .. } => None,
    };
    let path = reply
        .top
        .as_ref()
        .map_or_else(|| file.path.clone(), |top| top.join(&file.path));
    Some(Effect::OpenPath {
        pane: panel.pane,
        path,
        line,
    })
}

/// When a session checkpoints or summarizes a turn, or chooses a base,
/// its panels are out of date: the shown one asks again at once, the
/// others when they show. A turn starting or ending moves panels that
/// follow the latest turn.
pub fn panel_event(view: &mut ClientView, event: &Event) -> Vec<Effect> {
    let mut effects = match event {
        Event::TurnStarted { .. }
        | Event::TurnAuthored { .. }
        | Event::TurnEnded { .. }
        | Event::TurnCheckpointed { .. }
        | Event::TurnSummarized { .. }
        | Event::TurnChangesUnavailable { .. } => super::scope::follow_latest(view),
        Event::SessionPrUpdated { session, pr } => super::pr::on_pr_event(view, *session, None, pr),
        Event::SessionPrRedirected {
            session,
            from_url,
            pr,
        } => super::pr::on_pr_event(view, *session, Some(from_url), pr),
        Event::SessionPrRemoved { session, url } => {
            super::pr::on_pr_removed(view, *session, url);
            Vec::new()
        }
        _ => Vec::new(),
    };
    let changed = match event {
        Event::TurnCheckpointed { turn, .. }
        | Event::TurnSummarized { turn, .. }
        | Event::TurnChangesUnavailable { turn } => view.model.turns.get(turn).map(|t| t.session),
        Event::SessionBaseChosen { session, .. } => Some(*session),
        Event::CommentAdded { .. }
        | Event::CommentEdited { .. }
        | Event::CommentDeleted { .. }
        | Event::CommentsSending { .. }
        | Event::CommentsSent { .. }
        | Event::CommentsDelivered { .. }
        | Event::CommentsReturned { .. } => {
            refresh_comments(view);
            None
        }
        _ => None,
    };
    let Some(session) = changed else {
        return effects;
    };
    for panel in view.panels.values_mut() {
        if view.model.session_in(panel.pane).map(|s| s.id) == Some(session) {
            panel.stale = true;
        }
    }
    let shown = view
        .panel()
        .is_some_and(|p| p.stale && !p.loading && p.tab == PanelTab::Diff);
    if shown {
        effects.extend(ask(view));
    }
    effects
}

/// Asks again every [`REFRESH_MS`], or less often when answers are slow
/// ([`REST`]), while the panel is drawn in `area`,
/// unless a query is still out or the turn shown has ended (its
/// checkpoints never change). A panel hidden over the panes waits until it
/// shows again.
pub fn panel_tick(view: &mut ClientView, area: Rect) -> Vec<Effect> {
    if draw::regions(view, area).panel.is_none() {
        return Vec::new();
    }
    let Some(panel) = view.panel() else {
        return Vec::new();
    };
    match panel.tab {
        PanelTab::Diff => {}
        PanelTab::Files => return super::files::tick(view),
        // The chat card's tick keeps the running process list fresh.
        PanelTab::Processes => return Vec::new(),
        PanelTab::PullRequest => return super::pr::tick(view),
    }
    let since = view.now_ms - panel.asked_ms;
    // An ended turn's snapshots do not change, nor do the session's while
    // none of its turns runs.
    let ended = |t: &termada_proto::Turn| t.ended_ms.is_some() && !t.counting();
    let settled = panel.reply.is_some()
        && !panel.stale
        && match panel.scope {
            DiffScope::Turn(id) => view.model.turns.get(&id).is_some_and(ended),
            DiffScope::Session => view
                .model
                .session_in(panel.pane)
                .is_some_and(|s| view.model.turns_of(s.id).into_iter().all(ended)),
            _ => false,
        };
    let every = (panel.took_ms * REST).clamp(REFRESH_MS, STALE_MS);
    let due = since >= every && (!panel.loading || since >= STALE_MS);
    if due && !settled {
        ask(view)
    } else {
        Vec::new()
    }
}
