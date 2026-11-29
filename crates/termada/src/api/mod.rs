//! The API: newline JSON requests on `<runtime>/api.sock`, one per
//! connection, in the shape of Herdr's socket API, so its plugins and
//! scripts run against Termada unchanged.
//!
//! The daemon binds the socket once it holds its lock and runs [`serve`]
//! on a thread of its own. Each request gets a command-line connection to
//! the daemon and is answered from its model, commands and queries.

pub(crate) mod events;
pub(crate) mod info;
mod layouts;
mod methods;
mod plugin_panes;
mod plugins;
mod worktrees;

use std::io::{BufRead, BufReader, Read, Write};
use std::time::Duration;
use termada_support::local::{self, Listener, Stream};

use serde::Deserialize;
use termada_api::schema::{ErrorBody, ErrorResponse, Method, Request, SuccessResponse};
use termada_core::Paths;

use crate::client::{Client, running_daemon_for};

/// How long a reply may take to write before the caller is given up on.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a request waits for the daemon to take connections, as it
/// does once it has started.
const DAEMON_WAIT: Duration = Duration::from_secs(10);

/// Why a request failed, in the API's words.
#[derive(Debug)]
pub(crate) struct Fail {
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl Fail {
    pub(crate) fn new(code: &'static str, message: impl std::fmt::Display) -> Self {
        Self {
            code,
            message: message.to_string(),
        }
    }
}

/// Answers requests on `listener` until the process ends.
pub(crate) fn serve(paths: Paths, listener: Listener) {
    loop {
        match listener.accept() {
            Ok(stream) => {
                let paths = paths.clone();
                let spawned = std::thread::Builder::new()
                    .name("termada-api-request".into())
                    .spawn(move || answer(&paths, stream));
                if let Err(e) = spawned {
                    tracing::warn!(error = %e, "cannot start an API request thread");
                }
            }
            Err(e) => tracing::warn!(error = %e, "API connection failed"),
        }
    }
}

/// A connection to this daemon for the process `caller` that asked,
/// waiting for it to take connections.
fn connect(paths: &Paths, caller: Option<u32>) -> Result<Client, Fail> {
    let start = std::time::Instant::now();
    let caller = caller.map(termada_proto::scope::Caller::Process);
    loop {
        if let Some(client) = running_daemon_for(paths, "termada-api", caller.clone()) {
            return Ok(client);
        }
        if start.elapsed() >= DAEMON_WAIT {
            return Err(Fail::new(
                "server_unavailable",
                "the daemon is not answering",
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Reads one request from `stream` and writes its answer.
fn answer(paths: &Paths, stream: Stream) {
    if let Err(e) = stream.set_write_timeout(Some(WRITE_TIMEOUT)) {
        tracing::debug!(error = %e, "API write timeout unavailable");
    }
    let mut line = String::new();
    let read = stream
        .try_clone()
        .and_then(|s| BufReader::new(s).read_line(&mut line));
    if let Err(e) = read {
        tracing::debug!(error = %e, "API request unreadable");
        return;
    }
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    let caller = termada_agents::peer_pid(&stream);
    if method_of(line).is_some_and(|m| reported(&m)) {
        write_line(&stream, &report(paths, line));
        return;
    }
    let reply = match serde_json::from_str::<Request>(line) {
        Ok(request) => {
            let id = request.id;
            let method = request.method.name();
            let answered = match request.method {
                Method::EventsSubscribe(params) => {
                    // A stream writes its own lines.
                    match events::subscribe(paths, &stream, id.clone(), params) {
                        Ok(()) => return,
                        Err(fail) => Err(fail),
                    }
                }
                method => connect(paths, caller)
                    .and_then(|mut client| methods::answer(paths, &mut client, method, caller)),
            };
            match answered {
                Ok(result) => serde_json::to_string(&SuccessResponse { id, result }),
                Err(fail) => {
                    let fail = scoped(fail);
                    tracing::debug!(method, code = fail.code, message = %fail.message, "API request failed");
                    serde_json::to_string(&error(id, fail))
                }
            }
        }
        Err(e) => serde_json::to_string(&error(request_id(line), unparsed(line, &e))),
    };
    match reply {
        Ok(reply) => {
            write_line(&stream, &reply);
        }
        Err(e) => tracing::warn!(error = %e, "API reply could not be written as JSON"),
    }
}

/// Writes `line` and a newline; false when the caller went away, which is
/// not an error.
pub(crate) fn write_line(mut stream: &Stream, line: &str) -> bool {
    let written = stream
        .write_all(line.as_bytes())
        .and_then(|()| stream.write_all(b"\n"))
        .and_then(|()| stream.flush());
    if let Err(e) = &written {
        tracing::debug!(error = %e, "API caller went away");
    }
    written.is_ok()
}

/// The caller closed its end: a read that would not wait finds the end of
/// the stream. Anything it sent after its request is ignored.
pub(crate) fn closed(mut stream: &Stream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return true;
    }
    let mut byte = [0u8; 64];
    let read = stream.read(&mut byte);
    let ended = match read {
        Ok(0) => true,
        Ok(_) => false,
        Err(e) => e.kind() != std::io::ErrorKind::WouldBlock,
    };
    ended || stream.set_nonblocking(false).is_err()
}

fn error(id: String, fail: Fail) -> ErrorResponse {
    ErrorResponse {
        id,
        error: ErrorBody {
            code: fail.code.to_owned(),
            message: fail.message,
        },
    }
}

/// `fail` with the `out_of_scope` code when scoped control refused it,
/// whichever method's command it was.
fn scoped(fail: Fail) -> Fail {
    if fail.message.contains(termada_proto::scope::OUT_OF_SCOPE) {
        Fail {
            code: "out_of_scope",
            ..fail
        }
    } else {
        fail
    }
}

/// Whether the report socket answers `method`: agents' and plugins'
/// reports about a pane, Herdr's and Termada's own, and the two that end a
/// reporter's say over it.
fn reported(method: &str) -> bool {
    (method.starts_with("pane.report_") && method != "pane.report_pr")
        || matches!(method, "pane.release_agent" | "pane.clear_agent_authority")
}

/// The request's `method`, when the line is an object with one.
fn method_of(line: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Named {
        method: String,
    }
    serde_json::from_str::<Named>(line).ok().map(|n| n.method)
}

/// Hands a report line to the daemon's report socket, which reads Herdr's
/// report lines, and returns its reply with an error code added, as the
/// API's errors carry one.
fn report(paths: &Paths, line: &str) -> String {
    let relayed = local::connect(&paths.pane_sock()).and_then(|mut sock| {
        sock.set_read_timeout(Some(WRITE_TIMEOUT))?;
        sock.write_all(line.as_bytes())?;
        sock.write_all(b"\n")?;
        let mut reply = String::new();
        BufReader::new(sock).read_line(&mut reply)?;
        Ok(reply)
    });
    let fallback = |message: String| {
        serde_json::to_string(&error(
            request_id(line),
            Fail::new("report_failed", message),
        ))
        .unwrap_or_default()
    };
    match relayed.map(|r| serde_json::from_str::<serde_json::Value>(&r)) {
        Ok(Ok(mut reply)) => {
            if let Some(error) = reply.get_mut("error").and_then(|e| e.as_object_mut()) {
                error
                    .entry("code")
                    .or_insert_with(|| "report_failed".into());
            }
            reply.to_string()
        }
        Ok(Err(e)) => fallback(format!(
            "the report socket answered with something else: {e}"
        )),
        Err(e) => fallback(format!("the report socket is not answering: {e}")),
    }
}

/// The request's `id`, when the line is an object with a string one.
fn request_id(line: &str) -> String {
    #[derive(Deserialize)]
    struct Id {
        id: String,
    }
    serde_json::from_str::<Id>(line)
        .map(|r| r.id)
        .unwrap_or_default()
}

/// Why `line` is not a request: a method this API does not have, or a
/// malformed request.
fn unparsed(line: &str, e: &serde_json::Error) -> Fail {
    match method_of(line) {
        Some(method) if !termada_api::schema::Method::NAMES.contains(&method.as_str()) => {
            Fail::new("unknown_method", format!("unknown method: {method}"))
        }
        _ => Fail::new("invalid_request", format!("invalid request: {e}")),
    }
}
