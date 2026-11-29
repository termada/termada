//! Database schema, migrated forward by `PRAGMA user_version`.

use rusqlite::Connection;

/// Each entry upgrades the schema by one version, in order.
const MIGRATIONS: &[&str] = &[
    // Version 1: the event log and its tables, plus projections and a small key-value table.
    "CREATE TABLE events (
        seq        INTEGER PRIMARY KEY AUTOINCREMENT,
        at_ms      INTEGER NOT NULL,
        kind       TEXT    NOT NULL,
        entity     TEXT    NOT NULL,
        command_id TEXT,
        body       BLOB    NOT NULL
    );
    CREATE INDEX events_at ON events(at_ms);
    CREATE TABLE command_receipts (
        command_id TEXT PRIMARY KEY,
        accepted   INTEGER NOT NULL,
        result     BLOB    NOT NULL,
        at_ms      INTEGER NOT NULL
    );
    CREATE TABLE projections (
        entity TEXT PRIMARY KEY,
        kind   TEXT NOT NULL,
        body   BLOB NOT NULL
    );
    CREATE TABLE meta (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );",
];

/// Bring the database to the latest schema. Refuses a database written by a
/// newer Termada rather than guessing at it.
pub(crate) fn migrate(conn: &mut Connection) -> Result<(), super::StoreError> {
    let current: usize = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if current > MIGRATIONS.len() {
        return Err(super::StoreError::NewerSchema {
            found: current,
            supported: MIGRATIONS.len(),
        });
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", index + 1)?;
        tx.commit()?;
    }
    Ok(())
}
