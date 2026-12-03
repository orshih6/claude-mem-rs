use thiserror::Error;

/// Errors from the storage layer.
#[derive(Debug, Error)]
pub enum Error {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("json: {0}")]
    Json(#[from] serde_json::Error),

    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    /// The database was written by a newer build.
    #[error("database schema version {found} is newer than this build supports ({supported}); upgrade claude-mem-rs")]
    SchemaTooNew { found: i64, supported: i64 },

    /// SQLite was built without FTS5. The bundled build always has it.
    #[error("this SQLite build has no FTS5 support")]
    NoFts5,

    #[error("not found: {0}")]
    NotFound(String),

    /// A queue item was claimed by someone else, or its lease ran out and it
    /// was handed to another worker.
    #[error("lease lost for work item {0}")]
    LeaseLost(i64),

    #[error("invalid input: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, Error>;
