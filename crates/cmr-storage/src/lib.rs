//! Storage for claude-mem-rs.
//!
//! One SQLite file (bundled SQLite, WAL, FTS5) holds sessions, observations,
//! summaries, user prompts, raw tool events, the work queue, local embedding
//! vectors and any rows imported from claude-mem that have no typed table.
//!
//! [`Store`] owns the connection. [`Db`] is a borrowed view with every typed
//! operation; it works the same on a plain connection and inside
//! [`Store::transaction`], so callers can make several writes atomic (for
//! example "store the observation and remove its queue item").

mod delete;
mod embeddings;
pub mod entities;
mod error;
mod fts;
pub mod import_map;
mod legacy;
pub mod migrations;
mod model;
mod observations;
mod project;
mod prompts;
pub mod queue;
pub mod reinforce;
mod sessions;
mod summaries;
mod tool_events;

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, TransactionBehavior};

pub use delete::DeleteReport;
pub use error::{Error, Result};
pub use fts::{FtsHit, FtsQuery, MatchMode};
pub use legacy::ExtraTable;
pub use model::*;
pub use observations::{not_expired_sql, observation_content_hash, parse_expiry};
pub use project::ProjectScope;
pub use queue::{
    EnqueueOutcome, NewWork, QueueStats, RecoveryReport, RetryPolicy, WorkItem, WorkKind,
    WorkStatus,
};

/// How long a writer waits for a lock held by another connection.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Milliseconds since the Unix epoch, the unit of every `*_epoch` column.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// An open, migrated database.
pub struct Store {
    conn: Connection,
    path: Option<PathBuf>,
}

impl Store {
    /// Opens (or creates) the database at `path` and migrates it to the
    /// latest schema. Parent directories are created with the file.
    pub fn open(path: impl AsRef<Path>) -> Result<Store> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Self::init(conn, Some(path.to_path_buf()))
    }

    /// A private in-memory database, for tests and dry runs.
    pub fn open_in_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(mut conn: Connection, path: Option<PathBuf>) -> Result<Store> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        // WAL lets the viewer and the MCP server read while the worker writes.
        // In-memory databases ignore it and answer "memory".
        let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA synchronous = NORMAL;
             PRAGMA journal_size_limit = 67108864;",
        )?;
        check_fts5(&conn)?;
        migrations::migrate(&mut conn)?;
        Ok(Store { conn, path })
    }

    /// The file this store was opened from, if any.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// A view for typed reads and single writes.
    pub fn db(&self) -> Db<'_> {
        Db { conn: &self.conn }
    }

    /// Runs `f` in one write transaction (BEGIN IMMEDIATE). It commits when
    /// `f` returns `Ok` and rolls back otherwise.
    pub fn transaction<T>(&mut self, f: impl FnOnce(&Db<'_>) -> Result<T>) -> Result<T> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out = f(&Db { conn: &tx })?;
        tx.commit()?;
        Ok(out)
    }

    /// The applied schema version.
    pub fn schema_version(&self) -> Result<i64> {
        migrations::current_version(&self.conn)
    }

    /// Direct access for maintenance code (importer, integrity checks).
    pub fn connection(&self) -> &Connection {
        &self.conn
    }
}

/// A borrowed view of the database. All typed operations live here.
#[derive(Clone, Copy)]
pub struct Db<'c> {
    conn: &'c Connection,
}

impl<'c> Db<'c> {
    /// Wraps an existing connection. The caller must have run the migrations.
    pub fn new(conn: &'c Connection) -> Self {
        Db { conn }
    }

    pub fn connection(&self) -> &'c Connection {
        self.conn
    }

    /// Runs `f` atomically: in a new transaction when the connection is in
    /// autocommit mode, or as part of the caller's transaction otherwise.
    pub(crate) fn atomic<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        if self.conn.is_autocommit() {
            // BEGIN IMMEDIATE: take the write lock at once. A deferred
            // transaction that reads first and another connection writes
            // under fails at its first write with "database is locked"
            // instead of waiting for the lock.
            let tx =
                rusqlite::Transaction::new_unchecked(self.conn, TransactionBehavior::Immediate)?;
            let out = f()?;
            tx.commit()?;
            Ok(out)
        } else {
            f()
        }
    }
}

fn check_fts5(conn: &Connection) -> Result<()> {
    let ok = conn
        .execute_batch(
            "CREATE VIRTUAL TABLE temp.fts5_probe USING fts5(x); DROP TABLE temp.fts5_probe;",
        )
        .is_ok();
    if ok {
        Ok(())
    } else {
        Err(Error::NoFts5)
    }
}

/// Serializes a list of strings for a JSON array column.
pub(crate) fn json_list(items: &[String]) -> String {
    serde_json::to_string(items).unwrap_or_else(|_| "[]".to_string())
}

/// Reads a JSON array column. A value that is not a JSON array of strings is
/// read as a single item, like claude-mem's `parseFileList`
/// (`src/services/sqlite/observations/files.ts`).
pub fn parse_list(value: Option<String>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    if value.trim().is_empty() {
        return Vec::new();
    }
    match serde_json::from_str::<serde_json::Value>(&value) {
        Ok(serde_json::Value::Array(items)) => items
            .into_iter()
            .map(|v| match v {
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            })
            .collect(),
        Ok(serde_json::Value::Null) => Vec::new(),
        Ok(serde_json::Value::String(s)) => vec![s],
        _ => vec![value],
    }
}
