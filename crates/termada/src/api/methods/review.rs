//! API methods on review: the queries and commands the review panel sends.

use termada_api::schema::{
    CommentAddParams, CommentEditParams, CommentLines, CommentSide, CommentTarget, PaneTarget,
    ReviewDiffParams, ReviewFileParams, TurnRestoreParams, TurnRestorePlanParams, TurnTarget,
};
use termada_proto::{
    Comment, CommentId, DiffFile, DiffLine, DiffReply, DiffScope, DiffSide, FilesAt, LineRange,
    SessionId, TurnId,
};

use super::*;

pub(super) fn diff(client: &mut Client, p: ReviewDiffParams) -> Answer {
    let model = client_model(client)?;
    let pane = find_pane(&model, &p.pane_id)?;
    let scope = scope_named(&model, &p.scope)?;
    let review = ask_diff(client, pane, scope, p.worktree, None, p.hide_whitespace)?;
    done(ResponseResult::ReviewDiff {
        review: record(review)?,
    })
}

pub(super) fn file(client: &mut Client, p: ReviewFileParams) -> Answer {
    let model = client_model(client)?;
    let pane = find_pane(&model, &p.pane_id)?;
    let at = match &p.turn_id {
        Some(turn) => FilesAt::Turn(find_turn(&model, turn)?),
        None => FilesAt::Worktree,
    };
    let path = PathBuf::from(p.path);
    let QueryReply::FileText(text) = query(client, Query::FileText { pane, at, path })? else {
        return Err(other_answer());
    };
    done(ResponseResult::ReviewFile {
        lines: text.lines,
        note: text.note,
    })
}

pub(super) fn pull_request(client: &mut Client, p: PaneTarget) -> Answer {
    let pane = find_pane(&client_model(client)?, &p.pane_id)?;
    let QueryReply::PullRequest(reply) = query(client, Query::PullRequest { pane })? else {
        return Err(other_answer());
    };
    done(ResponseResult::ReviewPullRequest {
        pull_request: record(reply)?,
    })
}

pub(super) fn comment_list(client: &mut Client, p: PaneTarget) -> Answer {
    let model = client_model(client)?;
    let session = session_of(&model, &p.pane_id)?;
    done(ResponseResult::CommentList {
        comments: records(model.comments_of(session))?,
    })
}

pub(super) fn comment_add(client: &mut Client, p: CommentAddParams) -> Answer {
    let model = client_model(client)?;
    let pane = find_pane(&model, &p.pane_id)?;
    let session = session_of(&model, &p.pane_id)?;
    let scope = scope_named(&model, &p.scope)?;
    let path = PathBuf::from(&p.path);
    let open = Some(vec![path.clone()]);
    let review = ask_diff(client, pane, scope, p.worktree, open, false)?;
    let top = review
        .top
        .clone()
        .ok_or_else(|| invalid(review.problem.as_deref().unwrap_or("not in a repository")))?;
    let changed = review
        .view
        .files
        .iter()
        .find(|f| f.path == path)
        .ok_or_else(|| invalid(&format!("{} is not in this diff", p.path)))?;
    let lines = p.lines.map(line_range);
    let excerpt = match lines {
        Some(range) => excerpt(changed, range)?,
        None => Vec::new(),
    };
    let reply = command(
        client,
        "comment_add_failed",
        Command::CommentAdd {
            session,
            scope,
            top,
            path,
            lines,
            excerpt,
            text: p.text,
        },
    )?;
    let ReplyBody::Comment { comment } = reply else {
        return Err(unexpected("comment.add", &reply));
    };
    comment_info(client, comment)
}

pub(super) fn comment_edit(client: &mut Client, p: CommentEditParams) -> Answer {
    let comment = find_comment(&client_model(client)?, &p.comment_id)?;
    command(
        client,
        "comment_edit_failed",
        Command::CommentEdit {
            comment,
            text: p.text,
        },
    )?;
    comment_info(client, comment)
}

fn comment_info(client: &mut Client, comment: CommentId) -> Answer {
    let model = client_model(client)?;
    let found = model
        .comments
        .get(&comment)
        .ok_or_else(|| Fail::new("comment_not_found", format!("no comment {comment}")))?;
    done(ResponseResult::CommentInfo {
        comment: record(found)?,
    })
}

pub(super) fn comment_delete(client: &mut Client, p: CommentTarget) -> Answer {
    let comment = find_comment(&client_model(client)?, &p.comment_id)?;
    command(
        client,
        "comment_delete_failed",
        Command::CommentDelete { comment },
    )?;
    ok()
}

pub(super) fn comment_send(client: &mut Client, p: PaneTarget) -> Answer {
    let session = session_of(&client_model(client)?, &p.pane_id)?;
    command(
        client,
        "comment_send_failed",
        Command::CommentSend { session },
    )?;
    ok()
}

pub(super) fn restore_plan(client: &mut Client, p: TurnRestorePlanParams) -> Answer {
    let turn = find_turn(&client_model(client)?, &p.turn_id)?;
    let place = p.worktree.map(PathBuf::from);
    let QueryReply::RestorePlan(plan) = query(client, Query::RestorePlan { turn, place })? else {
        return Err(other_answer());
    };
    done(ResponseResult::TurnRestorePlan {
        plan: record(plan)?,
    })
}

pub(super) fn restore(client: &mut Client, p: TurnRestoreParams) -> Answer {
    let turn = find_turn(&client_model(client)?, &p.turn_id)?;
    command(
        client,
        "turn_restore_failed",
        Command::TurnRestore {
            turn,
            files: p.files.into_iter().map(PathBuf::from).collect(),
            place: p.worktree.map(PathBuf::from),
        },
    )?;
    ok()
}

pub(super) fn restore_undo(client: &mut Client, p: TurnTarget) -> Answer {
    let turn = find_turn(&client_model(client)?, &p.turn_id)?;
    command(
        client,
        "turn_restore_undo_failed",
        Command::TurnRestoreUndo { turn },
    )?;
    ok()
}

fn ask_diff(
    client: &mut Client,
    pane: PaneId,
    scope: DiffScope,
    worktree: Option<String>,
    open: Option<Vec<PathBuf>>,
    hide_whitespace: bool,
) -> Result<DiffReply, Fail> {
    let asked = Query::Diff {
        pane,
        scope,
        place: worktree.map(PathBuf::from),
        open,
        hide_whitespace,
    };
    match query(client, asked)? {
        QueryReply::Diff(reply) => Ok(reply),
        _ => Err(other_answer()),
    }
}

fn scope_named(model: &Model, text: &str) -> Result<DiffScope, Fail> {
    match text {
        "uncommitted" => Ok(DiffScope::Uncommitted),
        "branch" => Ok(DiffScope::Branch),
        "session" => Ok(DiffScope::Session),
        turn => find_turn(model, turn).map(DiffScope::Turn),
    }
}

fn find_turn(model: &Model, text: &str) -> Result<TurnId, Fail> {
    crate::turn::find(model, text)
        .map(|turn| turn.id)
        .map_err(|e| Fail::new("turn_not_found", e))
}

fn find_comment(model: &Model, text: &str) -> Result<CommentId, Fail> {
    by_prefix(
        model.comments.iter().map(|(id, c)| (id.to_string(), c)),
        text,
        "comment",
        "termada api comment.list",
    )
    .map(|comment: &Comment| comment.id)
    .map_err(|e| Fail::new("comment_not_found", e))
}

fn session_of(model: &Model, pane: &str) -> Result<SessionId, Fail> {
    let id = find_pane(model, pane)?;
    model
        .session_in(id)
        .map(|session| session.id)
        .ok_or_else(|| Fail::new("agent_not_found", format!("pane {id} runs no agent")))
}

fn line_range(lines: CommentLines) -> LineRange {
    LineRange {
        side: match lines.side {
            CommentSide::New => DiffSide::New,
            CommentSide::Old => DiffSide::Old,
        },
        start: lines.start,
        end: lines.end,
    }
}

/// The diff lines `range` covers, quoted as the panel quotes them.
fn excerpt(file: &DiffFile, range: LineRange) -> Result<Vec<String>, Fail> {
    let number = |line: &DiffLine| match range.side {
        DiffSide::New => line.new,
        DiffSide::Old => line.old,
    };
    let quoted: Vec<String> = file
        .hunks
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .filter(|line| number(line).is_some_and(|n| (range.start..=range.end).contains(&n)))
        .map(DiffLine::quoted)
        .collect();
    if quoted.is_empty() {
        return Err(invalid(&format!("{} is not in this diff", range.place())));
    }
    Ok(quoted)
}

fn invalid(message: &str) -> Fail {
    Fail::new("invalid_params", message)
}

fn other_answer() -> Fail {
    Fail::new("internal_error", "the daemon answered with something else")
}
