//! Commands on the record of the work: requests, comments, messages and turns.

use termada_proto::DiffScope;

use crate::domain::*;

/// Decides a command `decide_command` routes here.
pub(in crate::domain) fn decide(
    model: &Model,
    command: &Command,
    now_ms: i64,
) -> Result<Decision, CommandError> {
    match command {
        Command::WorkspaceGit { found } => Ok(done(
            found
                .iter()
                .filter(|(id, git)| {
                    model.workspaces.contains_key(id) && model.git.get(id) != git.as_ref()
                })
                .map(|(id, git)| Event::WorkspaceGit {
                    id: *id,
                    git: git.clone(),
                })
                .collect(),
        )),
        Command::PaneGit { found } => Ok(done(
            found
                .iter()
                .filter(|(pane, branch)| {
                    model.panes.contains_key(pane) && model.pane_git.get(pane) != branch.as_ref()
                })
                .map(|(pane, branch)| Event::PaneGit {
                    pane: *pane,
                    branch: branch.clone(),
                })
                .collect(),
        )),
        Command::BriefingSeen { at_ms } => {
            if model.briefing_seen_ms.is_some_and(|seen| seen >= *at_ms) {
                return Ok(done(Vec::new()));
            }
            Ok(done(vec![Event::BriefingSeen { at_ms: *at_ms }]))
        }
        Command::RequestAnswer {
            request,
            answer,
            surface,
            device,
        } => answer_request(model, *request, answer, surface, device.as_ref(), now_ms),
        Command::CommentAdd {
            session,
            scope,
            top,
            path,
            lines,
            excerpt,
            text,
        } => {
            let s = find_session(model, *session)?;
            let text = non_empty(text, "comment")?;
            if let DiffScope::Turn(turn) = scope
                && model.turns.get(turn).is_some_and(|t| t.session != *session)
            {
                return Err(CommandError::Invalid {
                    reason: "a comment on a turn goes to that turn's agent".into(),
                });
            }
            if lines.is_some_and(|l| l.start == 0 || l.start > l.end) {
                return Err(CommandError::Invalid {
                    reason: "a comment's lines must count from 1 and end at or after they start"
                        .into(),
                });
            }
            let comment = Comment {
                id: CommentId::new(),
                session: *session,
                conversation: s.agent_session_id.clone(),
                scope: *scope,
                top: top.clone(),
                path: path.clone(),
                lines: *lines,
                excerpt: excerpt.clone(),
                text,
                status: CommentStatus::Queued,
                reason: None,
                created_ms: now_ms,
                changed_ms: now_ms,
            };
            Ok(decision(
                ReplyBody::Comment {
                    comment: comment.id,
                },
                vec![Event::CommentAdded { comment }],
            ))
        }
        Command::CommentEdit { comment, text } => {
            queued_comment(model, *comment)?;
            let text = non_empty(text, "comment")?;
            Ok(done(vec![Event::CommentEdited {
                comment: *comment,
                text,
                at_ms: now_ms,
            }]))
        }
        Command::CommentDelete { comment } => {
            queued_comment(model, *comment)?;
            Ok(done(vec![Event::CommentDeleted { comment: *comment }]))
        }
        Command::CommentSend { session } => send_comments(model, *session, now_ms),
        Command::MessageSend {
            to,
            from,
            far,
            text,
            mode,
            result_schema,
        } => send_message(
            model,
            *to,
            *from,
            far.as_deref(),
            text,
            *mode,
            result_schema.as_deref(),
            now_ms,
        ),
        Command::MessagesAck { pane, messages } => ack_messages(model, *pane, messages, now_ms),
        Command::MessageResult { pane, result } => give_result(model, *pane, result, now_ms),
        Command::ScheduleSet { schedule } => schedules::set(model, schedule, now_ms),
        Command::ScheduleDelete { name } => schedules::delete(model, name),
        Command::ScheduleRan { name, next_ms } => schedules::ran(model, name, *next_ms),
        // The files are written after this, on the checkpoint worker.
        Command::TurnRestore { turn, files, place } => {
            let allowed = restorable(model, *turn, place.as_deref())?;
            not_working(model, *turn)?;
            if files.is_empty() {
                return Err(invalid("nothing to restore"));
            }
            if files
                .iter()
                .any(|f| allowed.files.binary_search(f).is_err())
            {
                return Err(invalid("only files this turn changed can be restored"));
            }
            let earlier = model
                .turns
                .get(turn)
                .and_then(|t| t.restored.as_ref())
                .map(|r| &r.point.top);
            if earlier.is_some_and(|top| *top != allowed.start.top) {
                return Err(invalid(
                    "this turn has a restore in another worktree: undo it first",
                ));
            }
            Ok(done(Vec::new()))
        }
        // The process is found and signalled after this, off the core.
        Command::ProcessStop { pane, .. } => {
            if !model.panes.contains_key(pane) {
                return Err(CommandError::not_found("pane", pane));
            }
            Ok(done(Vec::new()))
        }
        // Git runs after this, off the core.
        Command::GitStage { pane, paths, .. } => {
            if !model.panes.contains_key(pane) {
                return Err(CommandError::not_found("pane", pane));
            }
            if paths.is_empty() {
                return Err(invalid("nothing to stage"));
            }
            for path in paths {
                crate::review::inside(path)?;
            }
            Ok(done(Vec::new()))
        }
        Command::TurnRestoreUndo { turn } => {
            let t = model
                .turns
                .get(turn)
                .ok_or_else(|| CommandError::not_found("turn", turn))?;
            if t.restored.is_none() {
                return Err(invalid("nothing to undo"));
            }
            not_working(model, *turn)?;
            Ok(done(Vec::new()))
        }
        _ => Err(misrouted()),
    }
}
