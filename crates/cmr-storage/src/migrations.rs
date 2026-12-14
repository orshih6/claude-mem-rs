//! Schema migrations.
//!
//! Every migration is a numbered SQL script. They run in order inside one
//! transaction each, and each applied version is recorded in
//! `schema_migrations` and in `PRAGMA user_version`. A database written by a
//! newer build (a version this build does not know) is refused instead of
//! being opened and silently damaged.
//!
//! Rules for later steps: never edit a migration that has shipped. Add a new
//! one at the end of [`MIGRATIONS`].

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{Error, Result};

/// One numbered schema change.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

/// All migrations this build knows, oldest first.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "initial",
        sql: V1_INITIAL,
    },
    Migration {
        version: 2,
        name: "user_prompts_source_key",
        sql: V2_USER_PROMPTS_SOURCE_KEY,
    },
    Migration {
        version: 3,
        name: "observation_reinforcement",
        sql: V3_OBSERVATION_REINFORCEMENT,
    },
    Migration {
        version: 4,
        name: "fts_porter_stemming",
        sql: V4_FTS_PORTER_STEMMING,
    },
    Migration {
        version: 5,
        name: "observation_expiry",
        sql: V5_OBSERVATION_EXPIRY,
    },
    Migration {
        version: 6,
        name: "observation_entities",
        sql: V6_OBSERVATION_ENTITIES,
    },
];

/// The newest schema version this build can read and write.
pub fn latest_version() -> i64 {
    MIGRATIONS.last().map(|m| m.version).unwrap_or(0)
}

/// Brings the database up to [`latest_version`]. Returns the versions applied.
pub fn migrate(conn: &mut Connection) -> Result<Vec<i64>> {
    migrate_with(conn, MIGRATIONS)
}

/// Same as [`migrate`] with an explicit list. Used by tests to check that
/// migrations apply step by step.
pub fn migrate_with(conn: &mut Connection, migrations: &[Migration]) -> Result<Vec<i64>> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at_epoch INTEGER NOT NULL
        );",
    )?;
    let current = current_version(conn)?;
    let known = migrations.last().map(|m| m.version).unwrap_or(0);
    if current > known {
        return Err(Error::SchemaTooNew {
            found: current,
            supported: known,
        });
    }
    let mut applied = Vec::new();
    for m in migrations.iter().filter(|m| m.version > current) {
        let tx = conn.transaction()?;
        tx.execute_batch(m.sql)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_epoch) VALUES (?1, ?2, ?3)",
            params![m.version, m.name, crate::now_ms()],
        )?;
        tx.pragma_update(None, "user_version", m.version)?;
        tx.commit()?;
        applied.push(m.version);
    }
    Ok(applied)
}

/// The highest applied version, or 0 for an empty database.
pub fn current_version(conn: &Connection) -> Result<i64> {
    let has_table: Option<String> = conn
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if has_table.is_none() {
        return Ok(0);
    }
    let v: Option<i64> = conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
        r.get(0)
    })?;
    Ok(v.unwrap_or(0))
}

/// Version 1. Column names follow claude-mem (schema v77) wherever the data is
/// the same, so the importer maps rows almost one to one. See
/// `docs/DESIGN.md`, section "Storage", for the mapping.
const V1_INITIAL: &str = r#"
-- One row per agent session (claude-mem: sdk_sessions).
CREATE TABLE sessions (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    content_session_id  TEXT NOT NULL,
    memory_session_id   TEXT NOT NULL UNIQUE,
    platform_source     TEXT NOT NULL DEFAULT 'claude',
    project             TEXT NOT NULL,
    cwd                 TEXT,
    user_prompt         TEXT,
    custom_title        TEXT,
    status              TEXT NOT NULL DEFAULT 'active'
                        CHECK (status IN ('active', 'completed', 'failed')),
    prompt_counter      INTEGER NOT NULL DEFAULT 0,
    started_at_epoch    INTEGER NOT NULL,
    completed_at_epoch  INTEGER,
    extra               TEXT,
    UNIQUE (platform_source, content_session_id)
);
CREATE INDEX idx_sessions_project_recent ON sessions (project COLLATE NOCASE, started_at_epoch DESC, id DESC);
CREATE INDEX idx_sessions_status ON sessions (status);

-- Compressed records of what the agent did (claude-mem: observations).
CREATE TABLE observations (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    memory_session_id   TEXT NOT NULL
                        REFERENCES sessions (memory_session_id) ON DELETE CASCADE ON UPDATE CASCADE,
    project             TEXT NOT NULL,
    merged_into_project TEXT,
    type                TEXT NOT NULL,
    title               TEXT,
    subtitle            TEXT,
    narrative           TEXT,
    text                TEXT,
    facts               TEXT NOT NULL DEFAULT '[]',
    concepts            TEXT NOT NULL DEFAULT '[]',
    files_read          TEXT NOT NULL DEFAULT '[]',
    files_modified      TEXT NOT NULL DEFAULT '[]',
    prompt_number       INTEGER,
    discovery_tokens    INTEGER NOT NULL DEFAULT 0,
    content_hash        TEXT NOT NULL,
    generated_by        TEXT,
    agent_type          TEXT,
    agent_id            TEXT,
    metadata            TEXT,
    occurrence_count    INTEGER NOT NULL DEFAULT 1,
    relevance_count     INTEGER NOT NULL DEFAULT 0,
    created_at_epoch    INTEGER NOT NULL,
    extra               TEXT,
    UNIQUE (memory_session_id, content_hash)
);
CREATE INDEX idx_observations_project_recent ON observations (project COLLATE NOCASE, created_at_epoch DESC);
CREATE INDEX idx_observations_merged_recent ON observations (merged_into_project COLLATE NOCASE, created_at_epoch DESC);
CREATE INDEX idx_observations_type ON observations (type);
CREATE INDEX idx_observations_session ON observations (memory_session_id);

-- File path index for "what do we know about this file" (claude-mem: observation_files).
CREATE TABLE observation_files (
    path            TEXT NOT NULL,
    observation_id  INTEGER NOT NULL REFERENCES observations (id) ON DELETE CASCADE,
    kind            TEXT NOT NULL CHECK (kind IN ('read', 'modified')),
    PRIMARY KEY (path, observation_id, kind)
);
CREATE INDEX idx_observation_files_observation ON observation_files (observation_id);

-- Session summaries (claude-mem: session_summaries).
CREATE TABLE summaries (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    memory_session_id   TEXT NOT NULL
                        REFERENCES sessions (memory_session_id) ON DELETE CASCADE ON UPDATE CASCADE,
    project             TEXT NOT NULL,
    merged_into_project TEXT,
    request             TEXT,
    investigated        TEXT,
    learned             TEXT,
    completed           TEXT,
    next_steps          TEXT,
    notes               TEXT,
    files_read          TEXT NOT NULL DEFAULT '[]',
    files_edited        TEXT NOT NULL DEFAULT '[]',
    prompt_number       INTEGER,
    discovery_tokens    INTEGER NOT NULL DEFAULT 0,
    generated_by        TEXT,
    created_at_epoch    INTEGER NOT NULL,
    extra               TEXT
);
CREATE INDEX idx_summaries_project_recent ON summaries (project COLLATE NOCASE, created_at_epoch DESC);
CREATE INDEX idx_summaries_merged_recent ON summaries (merged_into_project COLLATE NOCASE, created_at_epoch DESC);
CREATE INDEX idx_summaries_session ON summaries (memory_session_id);

-- What the user typed (claude-mem: user_prompts + private_prompt_turns).
-- A prompt that was entirely <private> keeps its turn number with no text.
CREATE TABLE user_prompts (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id          INTEGER NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    content_session_id  TEXT NOT NULL,
    prompt_number       INTEGER NOT NULL,
    prompt_text         TEXT,
    is_private          INTEGER NOT NULL DEFAULT 0 CHECK (is_private IN (0, 1)),
    created_at_epoch    INTEGER NOT NULL,
    extra               TEXT,
    UNIQUE (session_id, prompt_number),
    CHECK (is_private = 1 OR prompt_text IS NOT NULL)
);
CREATE INDEX idx_user_prompts_recent ON user_prompts (created_at_epoch DESC);

-- Raw tool events, already redacted (claude-mem: tool_uses). Optional:
-- the worker writes them only when raw tool capture is on.
CREATE TABLE tool_events (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id          INTEGER NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    project             TEXT NOT NULL,
    tool_use_id         TEXT NOT NULL,
    tool_name           TEXT NOT NULL,
    tool_input          TEXT,
    tool_response       TEXT,
    cwd                 TEXT,
    prompt_number       INTEGER,
    agent_type          TEXT,
    agent_id            TEXT,
    observation_id      INTEGER REFERENCES observations (id) ON DELETE SET NULL,
    created_at_epoch    INTEGER NOT NULL,
    extra               TEXT,
    UNIQUE (session_id, tool_use_id)
);
CREATE INDEX idx_tool_events_project_recent ON tool_events (project COLLATE NOCASE, created_at_epoch DESC);
CREATE INDEX idx_tool_events_observation ON tool_events (observation_id);

-- Crash-safe work queue (claude-mem: pending_messages). See queue.rs.
CREATE TABLE pending_work (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id          INTEGER NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    kind                TEXT NOT NULL CHECK (kind IN ('observation', 'summarize')),
    dedup_key           TEXT,
    payload             TEXT NOT NULL,
    status              TEXT NOT NULL DEFAULT 'pending'
                        CHECK (status IN ('pending', 'processing', 'failed')),
    attempts            INTEGER NOT NULL DEFAULT 0,
    available_at_epoch  INTEGER NOT NULL,
    lease_owner         TEXT,
    lease_expires_epoch INTEGER,
    last_error          TEXT,
    created_at_epoch    INTEGER NOT NULL,
    updated_at_epoch    INTEGER NOT NULL
);
CREATE UNIQUE INDEX ux_pending_work_dedup ON pending_work (session_id, dedup_key) WHERE dedup_key IS NOT NULL;
CREATE INDEX idx_pending_work_ready ON pending_work (status, available_at_epoch, id);
CREATE INDEX idx_pending_work_session ON pending_work (session_id, status);

-- Local embedding vectors (replaces claude-mem's Chroma server).
CREATE TABLE embeddings (
    doc_kind            TEXT NOT NULL CHECK (doc_kind IN ('observation', 'summary', 'prompt')),
    doc_id              INTEGER NOT NULL,
    model               TEXT NOT NULL,
    dim                 INTEGER NOT NULL,
    vector              BLOB NOT NULL,
    content_hash        TEXT NOT NULL,
    created_at_epoch    INTEGER NOT NULL,
    PRIMARY KEY (doc_kind, doc_id, model)
);
CREATE TRIGGER embeddings_observation_ad AFTER DELETE ON observations BEGIN
    DELETE FROM embeddings WHERE doc_kind = 'observation' AND doc_id = old.id;
END;
CREATE TRIGGER embeddings_summary_ad AFTER DELETE ON summaries BEGIN
    DELETE FROM embeddings WHERE doc_kind = 'summary' AND doc_id = old.id;
END;
CREATE TRIGGER embeddings_prompt_ad AFTER DELETE ON user_prompts BEGIN
    DELETE FROM embeddings WHERE doc_kind = 'prompt' AND doc_id = old.id;
END;

-- Rows from an imported claude-mem database that this schema does not
-- model (sync, media, deliverables, and so on), kept verbatim as JSON so an
-- import never loses data.
CREATE TABLE legacy_rows (
    source_table        TEXT NOT NULL,
    source_key          TEXT NOT NULL,
    data                TEXT NOT NULL,
    imported_at_epoch   INTEGER NOT NULL,
    PRIMARY KEY (source_table, source_key)
);

-- Small key/value store (instance id, import marks, and so on).
CREATE TABLE kv (
    key     TEXT PRIMARY KEY,
    value   TEXT NOT NULL
);

-- Full-text indexes. External content, kept in step by triggers. Same
-- columns and tokenizer (unicode61) as claude-mem.
CREATE VIRTUAL TABLE observations_fts USING fts5 (
    title, subtitle, narrative, text, facts, concepts,
    content = 'observations', content_rowid = 'id', tokenize = 'unicode61'
);
CREATE TRIGGER observations_fts_ai AFTER INSERT ON observations BEGIN
    INSERT INTO observations_fts (rowid, title, subtitle, narrative, text, facts, concepts)
    VALUES (new.id, new.title, new.subtitle, new.narrative, new.text, new.facts, new.concepts);
END;
CREATE TRIGGER observations_fts_ad AFTER DELETE ON observations BEGIN
    INSERT INTO observations_fts (observations_fts, rowid, title, subtitle, narrative, text, facts, concepts)
    VALUES ('delete', old.id, old.title, old.subtitle, old.narrative, old.text, old.facts, old.concepts);
END;
CREATE TRIGGER observations_fts_au
AFTER UPDATE OF title, subtitle, narrative, text, facts, concepts ON observations BEGIN
    INSERT INTO observations_fts (observations_fts, rowid, title, subtitle, narrative, text, facts, concepts)
    VALUES ('delete', old.id, old.title, old.subtitle, old.narrative, old.text, old.facts, old.concepts);
    INSERT INTO observations_fts (rowid, title, subtitle, narrative, text, facts, concepts)
    VALUES (new.id, new.title, new.subtitle, new.narrative, new.text, new.facts, new.concepts);
END;

CREATE VIRTUAL TABLE summaries_fts USING fts5 (
    request, investigated, learned, completed, next_steps, notes,
    content = 'summaries', content_rowid = 'id', tokenize = 'unicode61'
);
CREATE TRIGGER summaries_fts_ai AFTER INSERT ON summaries BEGIN
    INSERT INTO summaries_fts (rowid, request, investigated, learned, completed, next_steps, notes)
    VALUES (new.id, new.request, new.investigated, new.learned, new.completed, new.next_steps, new.notes);
END;
CREATE TRIGGER summaries_fts_ad AFTER DELETE ON summaries BEGIN
    INSERT INTO summaries_fts (summaries_fts, rowid, request, investigated, learned, completed, next_steps, notes)
    VALUES ('delete', old.id, old.request, old.investigated, old.learned, old.completed, old.next_steps, old.notes);
END;
CREATE TRIGGER summaries_fts_au
AFTER UPDATE OF request, investigated, learned, completed, next_steps, notes ON summaries BEGIN
    INSERT INTO summaries_fts (summaries_fts, rowid, request, investigated, learned, completed, next_steps, notes)
    VALUES ('delete', old.id, old.request, old.investigated, old.learned, old.completed, old.next_steps, old.notes);
    INSERT INTO summaries_fts (rowid, request, investigated, learned, completed, next_steps, notes)
    VALUES (new.id, new.request, new.investigated, new.learned, new.completed, new.next_steps, new.notes);
END;

CREATE VIRTUAL TABLE user_prompts_fts USING fts5 (
    prompt_text,
    content = 'user_prompts', content_rowid = 'id', tokenize = 'unicode61'
);
CREATE TRIGGER user_prompts_fts_ai AFTER INSERT ON user_prompts BEGIN
    INSERT INTO user_prompts_fts (rowid, prompt_text) VALUES (new.id, new.prompt_text);
END;
CREATE TRIGGER user_prompts_fts_ad AFTER DELETE ON user_prompts BEGIN
    INSERT INTO user_prompts_fts (user_prompts_fts, rowid, prompt_text) VALUES ('delete', old.id, old.prompt_text);
END;
CREATE TRIGGER user_prompts_fts_au AFTER UPDATE OF prompt_text ON user_prompts BEGIN
    INSERT INTO user_prompts_fts (user_prompts_fts, rowid, prompt_text) VALUES ('delete', old.id, old.prompt_text);
    INSERT INTO user_prompts_fts (rowid, prompt_text) VALUES (new.id, new.prompt_text);
END;
"#;

/// claude-mem allows two prompts with the same turn number in a session
/// (its only unique index is (session_db_id, native_prompt_id)), so
/// imported prompts may not be keyed on the turn. `source_key` names an
/// imported row's origin (`claude-mem:<table>:<id>`); the one-per-turn rule
/// stays for prompts cmr captured itself (`source_key IS NULL`). SQLite
/// cannot drop a table constraint, so the table is rebuilt with the same
/// ids (the FTS index and embeddings refer to them) and its index and
/// triggers are made again.
const V2_USER_PROMPTS_SOURCE_KEY: &str = r#"
CREATE TABLE user_prompts_v2 (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id          INTEGER NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    content_session_id  TEXT NOT NULL,
    prompt_number       INTEGER NOT NULL,
    prompt_text         TEXT,
    is_private          INTEGER NOT NULL DEFAULT 0 CHECK (is_private IN (0, 1)),
    created_at_epoch    INTEGER NOT NULL,
    extra               TEXT,
    source_key          TEXT,
    CHECK (is_private = 1 OR prompt_text IS NOT NULL)
);
INSERT INTO user_prompts_v2 (id, session_id, content_session_id, prompt_number, prompt_text,
    is_private, created_at_epoch, extra)
SELECT id, session_id, content_session_id, prompt_number, prompt_text,
    is_private, created_at_epoch, extra
FROM user_prompts;
DROP TABLE user_prompts;
ALTER TABLE user_prompts_v2 RENAME TO user_prompts;
CREATE UNIQUE INDEX ux_user_prompts_turn ON user_prompts (session_id, prompt_number)
    WHERE source_key IS NULL;
CREATE UNIQUE INDEX ux_user_prompts_source ON user_prompts (session_id, source_key)
    WHERE source_key IS NOT NULL;
CREATE INDEX idx_user_prompts_recent ON user_prompts (created_at_epoch DESC);
CREATE INDEX idx_user_prompts_session_turn ON user_prompts (session_id, prompt_number);
CREATE TRIGGER embeddings_prompt_ad AFTER DELETE ON user_prompts BEGIN
    DELETE FROM embeddings WHERE doc_kind = 'prompt' AND doc_id = old.id;
END;
CREATE TRIGGER user_prompts_fts_ai AFTER INSERT ON user_prompts BEGIN
    INSERT INTO user_prompts_fts (rowid, prompt_text) VALUES (new.id, new.prompt_text);
END;
CREATE TRIGGER user_prompts_fts_ad AFTER DELETE ON user_prompts BEGIN
    INSERT INTO user_prompts_fts (user_prompts_fts, rowid, prompt_text) VALUES ('delete', old.id, old.prompt_text);
END;
CREATE TRIGGER user_prompts_fts_au AFTER UPDATE OF prompt_text ON user_prompts BEGIN
    INSERT INTO user_prompts_fts (user_prompts_fts, rowid, prompt_text) VALUES ('delete', old.id, old.prompt_text);
    INSERT INTO user_prompts_fts (rowid, prompt_text) VALUES (new.id, new.prompt_text);
END;
"#;

/// ACT-R reinforcement history, the same two columns as claude-mem
/// (`SessionStore.ts`, `reinforcement_dates` / `last_reinforced`): a JSON list
/// of UTC `YYYY-MM-DD` days the observation was re-confirmed, at most 10, and
/// the newest of them. Existing rows keep NULL: the creation day is never
/// counted as a reinforcement, so NULL and `["<creation day>"]` rank the same.
const V3_OBSERVATION_REINFORCEMENT: &str = r#"
ALTER TABLE observations ADD COLUMN reinforcement_dates TEXT;
ALTER TABLE observations ADD COLUMN last_reinforced TEXT;
"#;

/// Keyword search matches word forms: "migrations" finds "migration",
/// "failing" finds "failed". FTS5's `porter` stemmer wraps `unicode61`, so
/// words are split as before and only English (ASCII) words are stemmed;
/// Cyrillic and other scripts are indexed as they were. A tokenizer cannot
/// be changed in place, so each index is made again and rebuilt from its
/// table. The triggers live on the tables and keep working.
const V4_FTS_PORTER_STEMMING: &str = r#"
DROP TABLE observations_fts;
CREATE VIRTUAL TABLE observations_fts USING fts5 (
    title, subtitle, narrative, text, facts, concepts,
    content = 'observations', content_rowid = 'id', tokenize = 'porter unicode61'
);
INSERT INTO observations_fts (observations_fts) VALUES ('rebuild');

DROP TABLE summaries_fts;
CREATE VIRTUAL TABLE summaries_fts USING fts5 (
    request, investigated, learned, completed, next_steps, notes,
    content = 'summaries', content_rowid = 'id', tokenize = 'porter unicode61'
);
INSERT INTO summaries_fts (summaries_fts) VALUES ('rebuild');

DROP TABLE user_prompts_fts;
CREATE VIRTUAL TABLE user_prompts_fts USING fts5 (
    prompt_text,
    content = 'user_prompts', content_rowid = 'id', tokenize = 'porter unicode61'
);
INSERT INTO user_prompts_fts (user_prompts_fts) VALUES ('rebuild');
"#;

/// An observation can carry an expiry date (as mem0's `expiration_date`):
/// the last UTC day, `YYYY-MM-DD`, it is shown in search and context. NULL
/// never expires.
const V5_OBSERVATION_EXPIRY: &str = r#"
ALTER TABLE observations ADD COLUMN expires_at TEXT;
"#;

/// The names each observation is about (file paths, code names, proper
/// names), for search's entity boost (as mem0's entity store). Filled by
/// `Db::index_observation_entities` when a row is stored, and for older
/// rows by the worker. `entities_version` is the rule version a row was
/// indexed with; NULL means not yet.
const V6_OBSERVATION_ENTITIES: &str = r#"
CREATE TABLE observation_entities (
    entity          TEXT NOT NULL,
    observation_id  INTEGER NOT NULL REFERENCES observations (id) ON DELETE CASCADE,
    PRIMARY KEY (entity, observation_id)
) WITHOUT ROWID;
CREATE INDEX idx_observation_entities_observation ON observation_entities (observation_id);
ALTER TABLE observations ADD COLUMN entities_version INTEGER;
"#;

/// The FTS5 tokenizer of the search indexes (migration 4).
pub const FTS_TOKENIZER: &str = "porter unicode61";
