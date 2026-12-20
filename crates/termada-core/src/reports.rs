//! The report socket accepts one report, a hook, or a JSON-line request.

use std::time::Duration;

use termada_agents::report_json;
use termada_proto::{
    PaneReport, ReportAck, ReportBody, ReportFrame, read_frame_async, write_frame_async,
};
use termada_support::local::{AsyncListener, AsyncStream};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

use crate::pane_actor::{Fact, Facts};

/// How long a reporter may take to send its report. Hooks send at once; this
/// only stops a stuck connection from holding a task.
pub(crate) const READ_LIMIT: Duration = Duration::from_secs(2);

/// Accepts reports until the listener fails.
pub async fn serve(listener: AsyncListener, facts: Facts) {
    loop {
        match listener.accept().await {
            Ok(stream) => {
                tokio::spawn(one(stream, facts.clone()));
            }
            Err(e) => tracing::warn!(error = %e, "report accept failed"),
        }
    }
}

async fn one(mut stream: AsyncStream, facts: Facts) {
    // JS/TS/Python integrations send a JSON line; Termada's CLI sends a frame, whose
    // big-endian length under 16 MiB never starts with `{`.
    let mut first = [0u8; 1];
    match tokio::time::timeout(READ_LIMIT, stream.read_exact(&mut first)).await {
        Ok(Ok(_)) => {}
        _ => return,
    }
    if first[0] == b'{' {
        return json_line(stream, facts).await;
    }
    let mut reader = (&first[..]).chain(&mut stream);
    let ReportFrame {
        first: report,
        hook_tail,
    }: ReportFrame = match tokio::time::timeout(READ_LIMIT, read_frame_async(&mut reader)).await {
        Ok(Ok(report)) => report,
        Ok(Err(e)) => {
            tracing::debug!(error = %e, "unreadable report");
            return;
        }
        Err(_) => return,
    };
    let waits = held(&report.body);
    if let Some(tail) = hook_tail {
        if !valid_hook(&report.body, &tail) {
            tracing::debug!(count = tail.len() + 1, "invalid hook report group");
            let _ = write_frame_async(&mut stream, &[ReportAck::Failed]).await;
            return;
        }
        let (ack, pending) = oneshot::channel();
        let _ = facts.send(Fact::Hook {
            first: Box::new(report),
            tail,
            ack,
        });
        let Ok(pending) = pending.await else { return };
        let mut replies = Vec::with_capacity(pending.len());
        for answer in pending {
            replies.push(answer.await.unwrap_or(ReportAck::Failed));
        }
        if waits && let [ReportAck::Opened(request)] = replies.as_slice() {
            return hold(stream, facts, *request).await;
        }
        let _ = write_frame_async(&mut stream, &replies).await;
        return;
    }
    match submit(report, &facts).await {
        ReportAck::Opened(request) if waits => hold(stream, facts, request).await,
        ack => {
            let _ = write_frame_async(&mut stream, &ack).await;
        }
    }
}

fn held(body: &ReportBody) -> bool {
    matches!(
        body,
        ReportBody::Request {
            wait_s: Some(_),
            ..
        }
    )
}

/// A waiting request owns its connection. Ordinary hooks emit a handful of
/// reports plus at most 32 PR candidates. Question and answer batches grow
/// with the user's questions and already have the frame's byte limit.
fn valid_hook(first: &ReportBody, tail: &[ReportBody]) -> bool {
    if tail.is_empty() {
        return true;
    }
    let mut bodies = std::iter::once(first).chain(tail);
    if bodies.clone().any(held) {
        return false;
    }
    let candidates = bodies
        .clone()
        .filter(|b| matches!(b, ReportBody::PrCandidate(_)))
        .count();
    (candidates <= 32 && tail.len() + 1 - candidates <= 8)
        || bodies.clone().all(|body| {
            matches!(
                body,
                ReportBody::Request {
                    kind: termada_proto::RequestKind::Question,
                    ..
                }
            )
        })
        || bodies.all(|body| matches!(body, ReportBody::RequestResolved { .. }))
}

/// Hands a report to the core and waits for its answer.
async fn submit(report: PaneReport, facts: &Facts) -> ReportAck {
    let (ack, answer) = oneshot::channel();
    if facts
        .send(Fact::Reported {
            report: Box::new(report),
            ack,
        })
        .is_err()
    {
        return ReportAck::Failed;
    }
    answer.await.unwrap_or(ReportAck::Failed)
}

/// One report in JSON line format, whose `{` is already read, and its reply.
async fn json_line(mut stream: AsyncStream, facts: Facts) {
    let mut rest = String::new();
    let mut lines = BufReader::new(&mut stream);
    let read = lines.read_line(&mut rest);
    if !matches!(tokio::time::timeout(READ_LIMIT, read).await, Ok(Ok(_))) {
        return;
    }
    drop(lines);
    let line = format!("{{{rest}");
    let reply = match report_json::parse_line(line.trim_end(), now_ns()) {
        Ok((id, report)) => {
            let result = match submit(report, &facts).await {
                ReportAck::UnknownPane => Err("no such pane".to_owned()),
                ReportAck::Failed => {
                    Err("the daemon could not save the report; send it again".to_owned())
                }
                _ => Ok(()),
            };
            report_json::reply(&id, result)
        }
        Err(e) => report_json::reply(&e.id, Err(e.message)),
    };
    let _ = stream.write_all(reply.as_bytes()).await;
}

fn now_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

/// Keeps the connection open until the request ends, then sends the
/// answer. The integration hanging up releases the request.
async fn hold(mut stream: AsyncStream, facts: Facts, request: termada_proto::RequestId) {
    let (decision, answer) = oneshot::channel();
    if facts.send(Fact::Hold { request, decision }).is_err() {
        return;
    }
    let mut probe = [0u8; 1];
    tokio::select! {
        answer = answer => {
            let ack = ReportAck::Decision(answer.unwrap_or(None));
            let _ = write_frame_async(&mut stream, &ack).await;
        }
        // End of file, or anything sent after the report: the integration
        // is not waiting any more.
        _ = stream.read(&mut probe) => {
            let _ = facts.send(Fact::Unhold { request });
        }
    }
}
