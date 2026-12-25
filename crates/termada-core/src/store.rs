//! Termada's system of record: a SQLite event log with command receipts and
//! projections.
//!
//! One writer thread owns the only connection. A command is checked against
//! the current model, and its events, the changed projections, and its receipt
//! are written in one transaction before anyone hears about it. A retried
//! command gets its stored reply and changes nothing.

mod schema;

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use termada_proto::now_ms;
use termada_proto::{Command, CommandError, CommandId, Event, EventEnvelope, Model, ReplyBody};
use tokio::sync::oneshot;

/// Events older than this are deleted when the store opens; projections stay.
const RETENTION: Duration = Duration::from_secs(90 * 24 * 60 * 60);

/// What a command decided: the events to write and the reply to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// What the caller is told.
    pub reply: ReplyBody,
    /// The facts to log.
    pub events: Vec<Event>,
}

/// Checks a command against the model. Pure: no I/O.
pub type DecideFn = fn(&Model, &Command, i64) -> Result<Decision, CommandError>;
/// Applies one event to the model. Pure: no I/O.
pub type ApplyFn = fn(&mut Model, &Event);

/// The outcome of [`Store::execute`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Executed {
    /// The reply, stored with the receipt.
    pub reply: Result<ReplyBody, CommandError>,
    /// The events written; empty for a rejected or repeated command.
    pub events: Vec<EventEnvelope>,
    /// True when this command ID had already been applied.
    pub duplicate: bool,
}

/// Why the store failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// SQLite failed.
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// The database file could not be created or opened.
    #[error("cannot open the database file: {0}")]
    Io(#[from] std::io::Error),
    /// A stored record could not be read.
    #[error("stored record is unreadable: {0}")]
    Corrupt(String),
    /// A record could not be encoded.
    #[error("cannot encode record: {0}")]
    Encode(String),
    /// The database was written by a newer Termada.
    #[error(
        "the database uses schema {found}, but this Termada supports up to {supported}; upgrade Termada"
    )]
    NewerSchema {
        /// Schema found.
        found: usize,
        /// Newest schema this build knows.
        supported: usize,
    },
    /// The writer thread has stopped.
    #[error("the store has shut down")]
    Closed,
    /// Events after `after` were deleted by retention; the caller must start
    /// from the current model instead.
    #[error("events after {after} were deleted by the 90-day retention; start from a snapshot")]
    Pruned {
        /// The seq asked for.
        after: u64,
    },
}

enum Request {
    Execute {
        id: CommandId,
        command: Command,
        reply: oneshot::Sender<Result<Executed, StoreError>>,
    },
    RecordWith {
        command_id: Option<CommandId>,
        build: Build,
        reply: oneshot::Sender<Result<Vec<EventEnvelope>, StoreError>>,
    },
    Retain {
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    EventsAfter {
        seq: u64,
        reply: oneshot::Sender<Result<Vec<EventEnvelope>, StoreError>>,
    },
    EventsOfKindSince {
        kind: String,
        at_ms: i64,
        reply: oneshot::Sender<Result<Vec<EventEnvelope>, StoreError>>,
    },
    EventsAbout {
        entities: [String; 2],
        reply: oneshot::Sender<Result<Vec<EventEnvelope>, StoreError>>,
    },
    Model {
        reply: oneshot::Sender<(Arc<Model>, u64)>,
    },
}

/// Builds observed events from the current model.
type Build = Box<dyn FnOnce(&Model, i64) -> Vec<Event> + Send>;

/// A handle to the writer thread. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Store {
    tx: mpsc::Sender<Request>,
    /// Closes when the writer thread ends, for any reason.
    alive: tokio::sync::watch::Receiver<()>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Request")
    }
}

/// `d` in whole milliseconds, capped at `i64::MAX`.
fn millis(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

/// Deletes events and command receipts older than [`RETENTION`], and
/// returns the oldest seq left. The newest event always stays, so the
/// highest seq still names the last event written.
fn retain(conn: &Connection) -> Result<u64, StoreError> {
    let cutoff = now_ms().saturating_sub(millis(RETENTION));
    conn.execute(
        "DELETE FROM events WHERE at_ms < ?1 AND seq < (SELECT MAX(seq) FROM events)",
        params![cutoff],
    )?;
    conn.execute(
        "DELETE FROM command_receipts WHERE at_ms < ?1",
        params![cutoff],
    )?;
    Ok(
        conn.query_row("SELECT COALESCE(MIN(seq), 1) FROM events", [], |row| {
            row.get(0)
        })?,
    )
}

fn to_cbor<T: Serialize>(value: &T) -> Result<Vec<u8>, StoreError> {
    let mut out = Vec::new();
    ciborium::into_writer(value, &mut out).map_err(|e| StoreError::Encode(e.to_string()))?;
    Ok(out)
}

fn from_cbor<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, StoreError> {
    ciborium::from_reader(bytes).map_err(|e| StoreError::Corrupt(e.to_string()))
}

/// The projection rows a write changes, by entity key.
#[derive(Debug, Default)]
struct Changes {
    upserts: Vec<(String, &'static str, Vec<u8>)>,
    deletes: Vec<String>,
}

impl Changes {
    /// The rows that take the projections from `before` to `after`: one per
    /// record, one for the workspace order, and one for each setting away
    /// from its default. A record equal in both is not written again.
    fn between(before: &Model, after: &Model) -> Result<Self, StoreError> {
        let mut c = Self::default();
        let id = |id: &dyn std::fmt::Display| id.to_string();
        c.records("workspace", id, &before.workspaces, &after.workspaces)?;
        c.records("tab", id, &before.tabs, &after.tabs)?;
        c.records("pane", id, &before.panes, &after.panes)?;
        c.records("session", id, &before.sessions, &after.sessions)?;
        c.records("request", id, &before.requests, &after.requests)?;
        c.records("turn", id, before.turns.shared(), after.turns.shared())?;
        c.records("comment", id, &before.comments, &after.comments)?;
        c.records("message", id, &before.messages, &after.messages)?;
        c.records(
            "schedule",
            |name| format!("schedule:{name}"),
            &before.schedules,
            &after.schedules,
        )?;
        // An archived session keeps its session ID; the prefix keeps its row
        // apart from the session row it replaces.
        c.records(
            "archived",
            |id| format!("archived:{id}"),
            &before.archived,
            &after.archived,
        )?;
        c.records("peer", |f| format!("peer:{f}"), &before.peers, &after.peers)?;
        c.records(
            "plugin",
            |id| format!("plugin:{id}"),
            &before.plugins,
            &after.plugins,
        )?;
        c.setting("archive_key_saved", "archive_key", (before, after), |m| {
            m.archive_key_saved.then_some(&true)
        })?;
        c.setting("briefing_seen", "briefing_seen", (before, after), |m| {
            m.briefing_seen_ms.as_ref()
        })?;
        c.setting("workspace_order", "order", (before, after), |m| {
            Some(&m.workspace_order)
        })?;
        Ok(c)
    }

    /// One row per record of `kind`, keyed by `key`.
    fn records<K: Ord + std::fmt::Display, V: PartialEq + Serialize>(
        &mut self,
        kind: &'static str,
        key: impl Fn(&dyn std::fmt::Display) -> String,
        before: &BTreeMap<K, V>,
        after: &BTreeMap<K, V>,
    ) -> Result<(), StoreError> {
        for (k, v) in after {
            if before.get(k) != Some(v) {
                self.upserts.push((key(k), kind, to_cbor(v)?));
            }
        }
        self.deletes.extend(
            before
                .keys()
                .filter(|k| !after.contains_key(*k))
                .map(|k| key(k)),
        );
        Ok(())
    }

    /// The row `key` of `kind`, present while `value` gives one.
    fn setting<'m, V: PartialEq + Serialize + 'm>(
        &mut self,
        key: &str,
        kind: &'static str,
        (before, after): (&'m Model, &'m Model),
        value: impl Fn(&'m Model) -> Option<&'m V>,
    ) -> Result<(), StoreError> {
        match (value(before), value(after)) {
            (old, Some(new)) if old != Some(new) => {
                self.upserts.push((key.to_owned(), kind, to_cbor(new)?));
            }
            (Some(_), None) => self.deletes.push(key.to_owned()),
            _ => {}
        }
        Ok(())
    }
}

fn load_model(conn: &Connection) -> Result<Model, StoreError> {
    let mut model = Model::default();
    let mut stmt = conn.prepare("SELECT kind, body FROM projections")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
    })?;
    for row in rows {
        let (kind, body) = row?;
        match kind.as_str() {
            "workspace" => {
                let w: termada_proto::Workspace = from_cbor(&body)?;
                model.workspaces.insert(w.id, w);
            }
            "tab" => {
                let t: termada_proto::Tab = from_cbor(&body)?;
                model.tabs.insert(t.id, t);
            }
            "pane" => {
                let p: termada_proto::Pane = from_cbor(&body)?;
                model.panes.insert(p.id, p);
            }
            "session" => {
                let s: termada_proto::Session = from_cbor(&body)?;
                model.sessions.insert(s.id, s);
            }
            "request" => {
                let r: termada_proto::Request = from_cbor(&body)?;
                model.requests.insert(r.id, r);
            }
            "turn" => {
                let t: termada_proto::Turn = from_cbor(&body)?;
                model.turns.insert(t);
            }
            "comment" => {
                let c: termada_proto::Comment = from_cbor(&body)?;
                model.comments.insert(c.id, c);
            }
            "message" => {
                let m: termada_proto::AgentMessage = from_cbor(&body)?;
                model.messages.insert(m.id, m);
            }
            "schedule" => {
                let s: termada_proto::Schedule = from_cbor(&body)?;
                model.schedules.insert(s.name.clone(), s);
            }
            "archived" => {
                let a: termada_proto::ArchivedSession = from_cbor(&body)?;
                model.archived.insert(a.session.id, a);
            }
            "peer" => {
                let p: termada_proto::Peer = from_cbor(&body)?;
                model.peers.insert(p.fingerprint.clone(), p);
            }
            "plugin" => {
                let p: termada_proto::plugin::Plugin = from_cbor(&body)?;
                model.plugins.insert(p.plugin_id.clone(), p);
            }
            "archive_key" => model.archive_key_saved = from_cbor(&body)?,
            "briefing_seen" => model.briefing_seen_ms = Some(from_cbor(&body)?),
            "herdr_welcomed" | "herdr" | "herdr_stage" | "herdr_found" | "herdr_moved"
            | "herdr_forced" => {}
            "order" => model.workspace_order = from_cbor(&body)?,
            other => {
                return Err(StoreError::Corrupt(format!(
                    "unknown projection kind {other:?}"
                )));
            }
        }
    }
    Ok(model)
}

impl Store {
    /// Open (or create) the database at `path`, migrate it, load the model,
    /// and start the writer thread. Returns the model and the last event's seq.
    pub fn open(
        path: &Path,
        decide: DecideFn,
        apply: ApplyFn,
    ) -> Result<(Self, Arc<Model>, u64), StoreError> {
        // Create the file owner-only before SQLite opens it.
        termada_support::fs::private_file(OpenOptions::new().create(true).append(true))
            .open(path)?;
        let mut conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(Duration::from_secs(5))?;
        schema::migrate(&mut conn)?;
        let oldest = retain(&conn)?;
        let model = load_model(&conn)?;
        let last_seq: u64 =
            conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |row| {
                row.get(0)
            })?;
        let model = Arc::new(model);
        let (tx, rx) = mpsc::channel();
        let mut writer = Writer {
            conn,
            model: Arc::clone(&model),
            last_seq,
            oldest,
            decide,
            apply,
        };
        let (alive_tx, alive) = tokio::sync::watch::channel(());
        std::thread::Builder::new()
            .name("termada-store".into())
            .spawn(move || {
                let _alive = alive_tx;
                writer.run(rx);
            })?;
        Ok((Self { tx, alive }, model, last_seq))
    }

    /// Resolves once the writer thread has ended; every request fails from
    /// then on.
    pub async fn stopped(&self) {
        let mut alive = self.alive.clone();
        while alive.changed().await.is_ok() {}
    }

    async fn ask<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<T>) -> Request,
    ) -> Result<T, StoreError> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(make(reply)).map_err(|_| StoreError::Closed)?;
        rx.await.map_err(|_| StoreError::Closed)
    }

    /// Apply a command once. A repeated `id` returns the stored reply.
    pub async fn execute(&self, id: CommandId, command: Command) -> Result<Executed, StoreError> {
        self.ask(|reply| Request::Execute { id, command, reply })
            .await?
    }

    /// Builds events from the current model and the store's clock (Unix
    /// milliseconds) and records them in one step, so nothing changes between
    /// the read and the write. Nothing is written when `build` returns no
    /// events.
    pub async fn record_with(
        &self,
        build: impl FnOnce(&Model, i64) -> Vec<Event> + Send + 'static,
    ) -> Result<Vec<EventEnvelope>, StoreError> {
        let build: Build = Box::new(build);
        self.ask(|reply| Request::RecordWith {
            command_id: None,
            build,
            reply,
        })
        .await?
    }

    /// [`Store::record_with`] for work a command asked for that ends after
    /// the command is answered, such as a restart: the events carry `id`.
    pub async fn record_asked(
        &self,
        id: CommandId,
        build: impl FnOnce(&Model, i64) -> Vec<Event> + Send + 'static,
    ) -> Result<Vec<EventEnvelope>, StoreError> {
        let build: Build = Box::new(build);
        self.ask(|reply| Request::RecordWith {
            command_id: Some(id),
            build,
            reply,
        })
        .await?
    }

    /// Deletes events and command receipts older than the retention, as
    /// opening the store does; for a daemon that stays up.
    pub async fn retain(&self) -> Result<(), StoreError> {
        self.ask(|reply| Request::Retain { reply }).await?
    }

    /// Every event after `seq`, in order. [`StoreError::Pruned`] when
    /// retention deleted some of them.
    pub async fn events_after(&self, seq: u64) -> Result<Vec<EventEnvelope>, StoreError> {
        self.ask(|reply| Request::EventsAfter { seq, reply })
            .await?
    }

    /// The events of `kind` (such as `pane.exited`) written at or after
    /// `at_ms`, in order; retention may have deleted older ones.
    pub async fn events_of_kind_since(
        &self,
        kind: &str,
        at_ms: i64,
    ) -> Result<Vec<EventEnvelope>, StoreError> {
        self.ask(|reply| Request::EventsOfKindSince {
            kind: kind.to_owned(),
            at_ms,
            reply,
        })
        .await?
    }

    /// The events about either of `entities` (a pane's ID and its
    /// session's, say), in order; retention may have deleted older ones.
    /// Reads the whole log: for looking into one pane, not for every
    /// event.
    pub async fn events_about(
        &self,
        entities: [String; 2],
    ) -> Result<Vec<EventEnvelope>, StoreError> {
        self.ask(|reply| Request::EventsAbout { entities, reply })
            .await?
    }

    /// The current model, shared: the store never changes it in place, so
    /// it stays as it was when asked for.
    pub async fn model(&self) -> Result<Arc<Model>, StoreError> {
        Ok(self.model_at().await?.0)
    }

    /// The current model, shared, and the seq of the last event applied to
    /// it.
    pub async fn model_at(&self) -> Result<(Arc<Model>, u64), StoreError> {
        self.ask(|reply| Request::Model { reply }).await
    }
}

struct Writer {
    conn: Connection,
    model: Arc<Model>,
    last_seq: u64,
    /// The oldest seq retention kept; seqs are contiguous from here.
    oldest: u64,
    decide: DecideFn,
    apply: ApplyFn,
}

impl Writer {
    fn run(&mut self, rx: mpsc::Receiver<Request>) {
        // Replies are dropped silently when the asker went away; nothing to do then.
        for request in rx {
            match request {
                Request::Execute { id, command, reply } => {
                    let _ = reply.send(self.execute(id, &command));
                }
                Request::RecordWith {
                    command_id,
                    build,
                    reply,
                } => {
                    let events = build(&self.model, now_ms());
                    let result = if events.is_empty() {
                        Ok(Vec::new())
                    } else {
                        self.write(command_id, events, None)
                    };
                    let _ = reply.send(result);
                }
                Request::Retain { reply } => {
                    let _ = reply.send(retain(&self.conn).map(|oldest| self.oldest = oldest));
                }
                Request::EventsAfter { seq, reply } => {
                    let _ = reply.send(self.events_after(seq));
                }
                Request::EventsOfKindSince { kind, at_ms, reply } => {
                    let _ = reply.send(self.events_of_kind_since(&kind, at_ms));
                }
                Request::EventsAbout { entities, reply } => {
                    let _ = reply.send(self.events_about(&entities));
                }
                Request::Model { reply } => {
                    let _ = reply.send((Arc::clone(&self.model), self.last_seq));
                }
            }
        }
    }

    fn execute(&mut self, id: CommandId, command: &Command) -> Result<Executed, StoreError> {
        let stored: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT result FROM command_receipts WHERE command_id = ?1",
                params![id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(bytes) = stored {
            return Ok(Executed {
                reply: from_cbor(&bytes)?,
                events: vec![],
                duplicate: true,
            });
        }
        let now = now_ms();
        match (self.decide)(&self.model, command, now) {
            Ok(decision) => {
                let reply: Result<ReplyBody, CommandError> = Ok(decision.reply);
                let events = self.write(Some(id), decision.events, Some(&reply))?;
                Ok(Executed {
                    reply,
                    events,
                    duplicate: false,
                })
            }
            Err(error) => {
                let reply: Result<ReplyBody, CommandError> = Err(error);
                self.conn.execute(
                    "INSERT INTO command_receipts(command_id, accepted, result, at_ms) VALUES (?1, 0, ?2, ?3)",
                    params![id.to_string(), to_cbor(&reply)?, now],
                )?;
                Ok(Executed {
                    reply,
                    events: vec![],
                    duplicate: false,
                })
            }
        }
    }

    /// Write events (and a receipt, for commands) in one transaction, then
    /// adopt the new model. On any failure nothing is kept.
    fn write(
        &mut self,
        command_id: Option<CommandId>,
        events: Vec<Event>,
        reply: Option<&Result<ReplyBody, CommandError>>,
    ) -> Result<Vec<EventEnvelope>, StoreError> {
        let now = now_ms();
        // Readers may hold the current model, so the events apply to a copy
        // that replaces it once the transaction commits.
        let mut model = Model::clone(&self.model);
        let tx = self.conn.transaction()?;
        let mut written = Vec::with_capacity(events.len());
        for event in events {
            tx.execute(
                "INSERT INTO events(at_ms, kind, entity, command_id, body) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![now, event.kind(), event.entity(), command_id.map(|c| c.to_string()), to_cbor(&event)?],
            )?;
            let seq = u64::try_from(tx.last_insert_rowid())
                .map_err(|_| StoreError::Corrupt("SQLite gave an event a negative seq".into()))?;
            (self.apply)(&mut model, &event);
            written.push(EventEnvelope {
                seq,
                at_ms: now,
                command_id,
                event,
            });
        }
        let changes = Changes::between(&self.model, &model)?;
        for (entity, kind, body) in &changes.upserts {
            tx.execute(
                "INSERT INTO projections(entity, kind, body) VALUES (?1, ?2, ?3)
                 ON CONFLICT(entity) DO UPDATE SET kind = excluded.kind, body = excluded.body",
                params![entity, kind, body],
            )?;
        }
        for entity in &changes.deletes {
            tx.execute("DELETE FROM projections WHERE entity = ?1", params![entity])?;
        }
        if let (Some(id), Some(reply)) = (command_id, reply) {
            tx.execute(
                "INSERT INTO command_receipts(command_id, accepted, result, at_ms) VALUES (?1, 1, ?2, ?3)",
                params![id.to_string(), to_cbor(reply)?, now],
            )?;
        }
        tx.commit()?;
        self.model = Arc::new(model);
        if let Some(last) = written.last() {
            self.last_seq = last.seq;
        }
        Ok(written)
    }

    fn events_after(&self, seq: u64) -> Result<Vec<EventEnvelope>, StoreError> {
        if seq.saturating_add(1) < self.oldest {
            return Err(StoreError::Pruned { after: seq });
        }
        // SQLite's seqs fit in an i64, so nothing comes after a larger one.
        let Ok(after) = i64::try_from(seq) else {
            return Ok(Vec::new());
        };
        self.select(
            "SELECT seq, at_ms, command_id, kind, body FROM events WHERE seq > ?1 ORDER BY seq",
            params![after],
        )
    }

    fn events_of_kind_since(
        &self,
        kind: &str,
        at_ms: i64,
    ) -> Result<Vec<EventEnvelope>, StoreError> {
        self.select(
            "SELECT seq, at_ms, command_id, kind, body FROM events \
             WHERE at_ms >= ?1 AND kind = ?2 ORDER BY seq",
            params![at_ms, kind],
        )
    }

    fn events_about(&self, entities: &[String; 2]) -> Result<Vec<EventEnvelope>, StoreError> {
        self.select(
            "SELECT seq, at_ms, command_id, kind, body FROM events \
             WHERE entity IN (?1, ?2) ORDER BY seq",
            params![entities[0], entities[1]],
        )
    }

    /// The events `sql` selects as `seq, at_ms, command_id, kind, body`.
    fn select(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<EventEnvelope>, StoreError> {
        let mut stmt = self.conn.prepare_cached(sql)?;
        let rows = stmt.query_map(params, |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Vec<u8>>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, at_ms, command_id, kind, body) = row?;
            if kind.starts_with("herdr.") {
                continue;
            }
            let command_id = command_id
                .map(|c| {
                    c.parse::<CommandId>()
                        .map_err(|e| StoreError::Corrupt(e.to_string()))
                })
                .transpose()?;
            out.push(EventEnvelope {
                seq,
                at_ms,
                command_id,
                event: from_cbor(&body)?,
            });
        }
        Ok(out)
    }
}
