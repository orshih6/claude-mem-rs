//! Imports a claude-mem database into a cmr store.
//!
//! - **Read-only on the source.** A rollback-journal database is opened
//!   read-only. A WAL database (claude-mem's normal mode) is copied, with
//!   its `-wal` file, to a new private temporary directory (random name,
//!   mode 0700, removed afterwards) and the copy is read (copied
//!   again if either file changed during the copy, then `quick_check`ed),
//!   because SQLite creates `-wal` and `-shm` files next to a WAL database
//!   even for a read-only reader. Nothing is ever written next to the
//!   source.
//! - **Driven by the import map** (`cmr_storage::import_map`): typed tables
//!   go to our tables with their mapped columns, every other column of the
//!   row is kept as JSON in the row's `extra` column (with the source row's
//!   `id`), legacy tables are kept verbatim in `legacy_rows`, derived tables
//!   (`observation_files`, FTS) are rebuilt.
//! - **Safe to run twice.** Each row is matched on its natural key before it
//!   is inserted: sessions on (platform, content session id), observations
//!   on (session, content hash), summaries on (session, time, turn), prompts
//!   on their source row (or, for a row with no source key that has not
//!   absorbed a source row yet, the same turn and text), tool events on (session, tool_use_id), legacy rows
//!   on (table, primary key). A second run adds nothing.
//! - **Cleaned like hooked text.** Every content text value is run through
//!   the same privacy-tag stripping and secret redaction the hooks apply
//!   (`cmr_core::privacy::Redactor`, from the store's `[privacy]` config)
//!   before it is written. Keys and identifiers (`id`, `*_id`, `*_epoch`,
//!   hashes, project, platform, status, type, tool name, cwd, timestamps;
//!   see `is_identifier_column`) are left as they are, as the hooks leave
//!   them, so records stay under their project and a second run matches.
//!   An identifier an earlier build redacted is restored from the source
//!   when the row is found again (`repair_identifiers`).
//! - **All or nothing.** The whole import is one `BEGIN IMMEDIATE`
//!   transaction.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use cmr_core::config::PrivacyConfig;
use cmr_core::privacy::{has_redaction_marker, Redactor};
use cmr_storage::import_map::{self, Target};
use cmr_storage::{observation_content_hash, parse_list, Db, Store};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Map, Value};

/// claude-mem's database file name inside its data directory.
pub const DB_FILENAME: &str = "claude-mem.db";

/// Platform used for a placeholder session (an observation whose session
/// row is missing in the source).
const ORPHAN_PLATFORM: &str = "claude-mem-import";

/// Key in a stored prompt's `extra` naming the claude-mem row that a prompt
/// without a source key (cmr's own capture) absorbed on import. Each such
/// row absorbs at most one source row.
const ABSORBED_KEY: &str = "claude_mem_source_key";

#[derive(Debug)]
pub enum ImportError {
    NotFound(PathBuf),
    NotClaudeMem(String),
    Source(String),
    Target(String),
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::NotFound(p) => write!(f, "no claude-mem database at {}", p.display()),
            ImportError::NotClaudeMem(m) => write!(f, "not a claude-mem database: {m}"),
            ImportError::Source(m) => write!(f, "reading the source: {m}"),
            ImportError::Target(m) => write!(f, "writing the store: {m}"),
        }
    }
}

impl std::error::Error for ImportError {}

fn src_err(e: impl std::fmt::Display) -> ImportError {
    ImportError::Source(e.to_string())
}

fn dst_err(e: impl std::fmt::Display) -> ImportError {
    ImportError::Target(e.to_string())
}

/// Counts for one source table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableCount {
    /// Rows written by this run.
    pub imported: usize,
    /// Rows that were already in the store (an earlier import, or the same
    /// record captured by cmr itself).
    pub existing: usize,
    /// Rows that could not be placed (the reason is in `ImportReport::notes`).
    pub skipped: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ImportReport {
    pub source: PathBuf,
    /// claude-mem's schema version, from its `schema_versions` table.
    pub source_schema: Option<i64>,
    /// Per source table, in import order.
    pub tables: BTreeMap<String, TableCount>,
    /// Placeholder sessions made for observations whose session row was
    /// missing in the source.
    pub placeholder_sessions: usize,
    pub notes: Vec<String>,
    /// Text values of written rows that lost a privacy-tag block or had a
    /// secret redacted on the way in.
    pub redacted: usize,
    /// Rows of an earlier import whose identifiers (project, platform,
    /// type, tool name, cwd and the like) an earlier build had redacted,
    /// restored from the source by this run.
    pub repaired: usize,
    /// True when nothing was written (a dry run).
    pub dry_run: bool,
}

impl ImportReport {
    pub fn imported_total(&self) -> usize {
        self.tables.values().map(|c| c.imported).sum()
    }
}

/// Finds the database: a file is used as it is; a directory must hold
/// `claude-mem.db`.
pub fn resolve_source(path: &Path) -> Result<PathBuf, ImportError> {
    let p = if path.is_dir() {
        path.join(DB_FILENAME)
    } else {
        path.to_path_buf()
    };
    if p.is_file() {
        Ok(p)
    } else {
        Err(ImportError::NotFound(p))
    }
}

/// A read-only handle on the source. Holds the temporary copy, if one was
/// needed, for as long as it is read; the directory is removed on drop.
struct Source {
    conn: Connection,
    _copy: Option<tempfile::TempDir>,
}

/// A new private directory for the copy of the source: random name, made
/// fresh (never one that already exists), mode 0700 on Unix, so other
/// local users can neither read the unredacted copy nor swap it.
fn private_copy_dir(base: &Path) -> Result<tempfile::TempDir, ImportError> {
    let mut b = tempfile::Builder::new();
    b.prefix("cmr-import-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        b.permissions(std::fs::Permissions::from_mode(0o700));
    }
    b.tempdir_in(base)
        .map_err(|e| ImportError::Source(format!("temporary directory: {e}")))
}

fn open_ro(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.pragma_update(None, "query_only", true)?;
    // Fails here, not later, when the file cannot be read this way.
    conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    })?;
    Ok(conn)
}

/// True when the file is a WAL database (header bytes 18 and 19 are 2).
/// SQLite creates `-wal` and `-shm` files next to a WAL database even for a
/// read-only reader, so such a source is read from a copy.
fn is_wal(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 20];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .map(|_| head[18] == 2 || head[19] == 2)
        .unwrap_or(false)
}

/// How often a WAL source is copied before the import gives up because
/// claude-mem keeps writing.
const COPY_TRIES: usize = 5;

fn open_source(path: &Path) -> Result<Source, ImportError> {
    open_source_in(path, &std::env::temp_dir())
}

/// `open_source`, with the copy (if one is needed) in a new private
/// directory under `tmp_base`.
fn open_source_in(path: &Path, tmp_base: &Path) -> Result<Source, ImportError> {
    let wal = PathBuf::from(format!("{}-wal", path.display()));
    if !is_wal(path) && !wal.exists() {
        if let Ok(conn) = open_ro(path) {
            return Ok(Source { conn, _copy: None });
        }
    }
    // Copy the database (and its WAL, if any) and read the copy.
    let guard = private_copy_dir(tmp_base)?;
    let dir = guard.path();
    let copy = dir.join(DB_FILENAME);
    let copy_wal = dir.join(format!("{DB_FILENAME}-wal"));
    // Two plain copies can tear while claude-mem writes (a checkpoint
    // rewrites pages of the main file). Copy until neither file changed
    // during the copy. A torn tail of the WAL alone is safe: SQLite ignores
    // frames after the last whole commit.
    let stamp = |p: &Path| {
        std::fs::metadata(p)
            .ok()
            .map(|m| (m.len(), m.modified().ok()))
    };
    let mut steady = false;
    for _ in 0..COPY_TRIES {
        let before = (stamp(path), stamp(&wal));
        std::fs::copy(path, &copy).map_err(src_err)?;
        let _ = std::fs::remove_file(&copy_wal);
        if wal.is_file() {
            std::fs::copy(&wal, &copy_wal).map_err(src_err)?;
        }
        if (stamp(path), stamp(&wal)) == before {
            steady = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    if !steady {
        return Err(ImportError::Source(
            "the database kept changing while it was copied; stop claude-mem's worker and try again"
                .into(),
        ));
    }
    let conn = Connection::open(&copy).map_err(src_err)?;
    conn.pragma_update(None, "query_only", true)
        .map_err(src_err)?;
    let check: String = conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(src_err)?;
    if check != "ok" {
        return Err(ImportError::Source(format!(
            "the copy of the database is damaged ({check}); stop claude-mem's worker and try again"
        )));
    }
    Ok(Source {
        conn,
        _copy: Some(guard),
    })
}

type Row = BTreeMap<String, SqlValue>;

fn read_rows(conn: &Connection, table: &str) -> Result<Vec<Row>, ImportError> {
    let mut stmt = conn
        .prepare(&format!("SELECT * FROM \"{table}\""))
        .map_err(src_err)?;
    let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
    let rows = stmt
        .query_map([], |r| {
            let mut row = Row::new();
            for (i, n) in names.iter().enumerate() {
                row.insert(n.clone(), r.get::<_, SqlValue>(i)?);
            }
            Ok(row)
        })
        .map_err(src_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(src_err)
}

fn tables(conn: &Connection) -> Result<Vec<String>, ImportError> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .map_err(src_err)?;
    let rows = stmt.query_map([], |r| r.get(0)).map_err(src_err)?;
    rows.collect::<Result<Vec<String>, _>>().map_err(src_err)
}

fn primary_key(conn: &Connection, table: &str) -> Result<Vec<String>, ImportError> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT name FROM pragma_table_info('{table}') WHERE pk > 0 ORDER BY pk"
        ))
        .map_err(src_err)?;
    let rows = stmt.query_map([], |r| r.get(0)).map_err(src_err)?;
    rows.collect::<Result<Vec<String>, _>>().map_err(src_err)
}

fn to_json(v: &SqlValue) -> Value {
    match v {
        SqlValue::Null => Value::Null,
        SqlValue::Integer(i) => json!(i),
        SqlValue::Real(f) => json!(f),
        SqlValue::Text(s) => json!(s),
        SqlValue::Blob(b) => {
            json!({ "hex": b.iter().map(|x| format!("{x:02x}")).collect::<String>() })
        }
    }
}

fn text(row: &Row, col: &str) -> Option<String> {
    match row.get(col)? {
        SqlValue::Text(s) => Some(s.clone()),
        SqlValue::Integer(i) => Some(i.to_string()),
        SqlValue::Real(f) => Some(f.to_string()),
        _ => None,
    }
}

fn int(row: &Row, col: &str) -> Option<i64> {
    match row.get(col)? {
        SqlValue::Integer(i) => Some(*i),
        SqlValue::Real(f) => Some(*f as i64),
        SqlValue::Text(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// The row's columns the map does not copy, as a JSON object for `extra`.
/// The source `id` is kept as `claude_mem_id`; nulls are left out.
fn extra_of(row: &Row, mapped: &[(&str, &str)]) -> Option<String> {
    let mut m = Map::new();
    m.insert("source".into(), json!("claude-mem"));
    for (k, v) in row {
        if mapped.iter().any(|(from, _)| from == k) || matches!(v, SqlValue::Null) {
            continue;
        }
        let key = if k == "id" {
            "claude_mem_id"
        } else {
            k.as_str()
        };
        m.insert(key.to_string(), to_json(v));
    }
    Some(Value::Object(m).to_string())
}

fn columns_of(table: &str) -> &'static [(&'static str, &'static str)] {
    match import_map::classify(table) {
        Target::Typed { columns, .. } => columns,
        _ => &[],
    }
}

fn json_list_col(row: &Row, col: &str) -> String {
    let items = parse_list(text(row, col));
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".into())
}

/// State carried between tables: source ids to ours.
#[derive(Default)]
struct Maps {
    /// claude-mem sdk_sessions.id -> our sessions.id
    session_id: HashMap<i64, i64>,
    /// claude-mem memory_session_id -> ours (differs when the session was
    /// already in the store under another memory id).
    memory_id: HashMap<String, String>,
    /// claude-mem content_session_id -> our sessions.id
    content_id: HashMap<String, i64>,
    /// claude-mem observations.id -> ours
    observation_id: HashMap<i64, i64>,
}

#[derive(Default)]
pub struct Options {
    /// Roll back at the end instead of committing.
    pub dry_run: bool,
    /// Tag stripping and redaction for imported text, as for hooked text.
    pub privacy: PrivacyConfig,
}

/// Columns that are keys, not content: never rewritten, so matching on a
/// second run still works.
fn is_key_column(col: &str) -> bool {
    col == "id" || col == "content_hash" || col.ends_with("_id") || col.ends_with("_epoch")
}

/// Columns that name or classify a record instead of holding what was
/// said or done: projects, platforms, statuses, types, tool and model
/// names, working directories, timestamps, revisions and hashes. The hooks
/// never redact these (they clean only the prompt, tool input and output
/// and the last message), so the importer leaves them alone too: a privacy
/// pattern that matches a project name must not move the session to
/// another project or change its natural key. Any other text column,
/// including one this list does not know, is content and is cleaned.
fn is_identifier_column(col: &str) -> bool {
    const NAMES: &[&str] = &[
        "project",
        "merged_into_project",
        "platform_source",
        "status",
        "type",
        "kind",
        "lane",
        "tool_name",
        "cwd",
        "observed_billing",
        "sync_rev",
        "workspace_sync_account",
        "epoch",
        "seq",
        "k",
    ];
    const SUFFIXES: &[&str] = &[
        "_at", "_ms", "_type", "_status", "_source", "_model", "_rev", "_sha256", "_hash",
    ];
    is_key_column(col) || NAMES.contains(&col) || SUFFIXES.iter().any(|s| col.ends_with(s))
}

/// One text value cleaned as a hook cleans it. JSON text (tool input,
/// metadata, lists) is cleaned value by value, so a secret under a key
/// such as `"password"` is redacted too; unchanged JSON keeps its form.
fn clean_value(redactor: &Redactor, text: &str) -> String {
    let t = text.trim_start();
    if t.starts_with('{') || t.starts_with('[') {
        if let Ok(v) = serde_json::from_str::<Value>(text) {
            let cleaned = redactor.clean_json(&v);
            return if cleaned == v {
                text.to_string()
            } else {
                cleaned.to_string()
            };
        }
    }
    redactor.clean_text(text)
}

/// The row with every content text value cleaned (identifiers are left as
/// they are), and how many changed.
fn clean_row(redactor: &Redactor, row: &Row) -> (Row, usize) {
    let mut changed = 0;
    let out = row
        .iter()
        .map(|(k, v)| {
            let v = match v {
                SqlValue::Text(s) if !is_identifier_column(k) => {
                    let c = clean_value(redactor, s);
                    if c != *s {
                        changed += 1;
                    }
                    SqlValue::Text(c)
                }
                other => other.clone(),
            };
            (k.clone(), v)
        })
        .collect();
    (out, changed)
}

/// Imports the claude-mem database at `source` (a file, or a data directory
/// holding `claude-mem.db`) into `store`.
pub fn import(
    store: &mut Store,
    source: &Path,
    opts: &Options,
) -> Result<ImportReport, ImportError> {
    let path = resolve_source(source)?;
    let src = open_source(&path)?;
    let src_tables = tables(&src.conn)?;
    for needed in ["sdk_sessions", "observations"] {
        if !src_tables.iter().any(|t| t == needed) {
            return Err(ImportError::NotClaudeMem(format!("no {needed} table")));
        }
    }
    let mut report = ImportReport {
        source: path.clone(),
        dry_run: opts.dry_run,
        ..Default::default()
    };
    if src_tables.iter().any(|t| t == "schema_versions") {
        report.source_schema = src
            .conn
            .query_row("SELECT MAX(version) FROM schema_versions", [], |r| r.get(0))
            .optional()
            .map_err(src_err)?
            .flatten();
    }

    let redactor = Redactor::new(&opts.privacy);
    let conn = store.connection();
    // BEGIN IMMEDIATE: take the write lock before the first read, so a
    // running cmr worker cannot write in between and fail the import with
    // SQLITE_BUSY_SNAPSHOT; it waits (busy timeout) instead.
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(dst_err)?;
    let db = Db::new(&tx);
    let mut maps = Maps::default();

    // Typed tables, in dependency order.
    let order = [
        "sdk_sessions",
        "observations",
        "session_summaries",
        "user_prompts",
        "private_prompt_turns",
        "tool_uses",
    ];
    for table in order {
        if !src_tables.iter().any(|t| t == table) {
            continue;
        }
        let rows = read_rows(&src.conn, table)?;
        let mut count = TableCount::default();
        for raw in &rows {
            let (cleaned, changed) = clean_row(&redactor, raw);
            let row = &cleaned;
            let outcome = match table {
                "sdk_sessions" => import_session(&db, row, &mut maps, &mut report),
                "observations" => import_observation(&db, row, &mut maps, &mut report),
                "session_summaries" => import_summary(&db, row, &mut maps, &mut report),
                "user_prompts" => import_prompt(&db, row, &maps, false),
                "private_prompt_turns" => import_prompt(&db, row, &maps, true),
                "tool_uses" => import_tool_use(&db, row, &maps, &mut report),
                _ => unreachable!(),
            }
            .map_err(dst_err)?;
            match outcome {
                Outcome::Imported => {
                    count.imported += 1;
                    report.redacted += changed;
                }
                Outcome::Existing => count.existing += 1,
                Outcome::Skipped(why) => {
                    count.skipped += 1;
                    report.notes.push(format!("{table}: {why}"));
                }
            }
        }
        report.tables.insert(table.to_string(), count);
    }

    // Legacy tables: kept verbatim.
    for table in &src_tables {
        if import_map::classify(table) != Target::Legacy {
            continue;
        }
        if !import_map::is_known(table) {
            report.notes.push(format!(
                "{table}: unknown to this build, kept as legacy rows"
            ));
        }
        let pk = primary_key(&src.conn, table)?;
        let rows = read_rows(&src.conn, table)?;
        let mut count = TableCount::default();
        for raw in &rows {
            let (cleaned, changed) = clean_row(&redactor, raw);
            let row = &cleaned;
            let key = if pk.is_empty() {
                // No declared key: the row's content is its key.
                let all: Vec<Value> = row.values().map(to_json).collect();
                Value::Array(all).to_string()
            } else {
                let parts: Vec<String> = pk
                    .iter()
                    .map(|c| row.get(c).map(to_json).unwrap_or(Value::Null).to_string())
                    .collect();
                parts.join("|")
            };
            let existed: bool = tx
                .query_row(
                    "SELECT 1 FROM legacy_rows WHERE source_table = ?1 AND source_key = ?2",
                    params![table, key],
                    |_| Ok(true),
                )
                .optional()
                .map_err(dst_err)?
                .unwrap_or(false);
            let data: Map<String, Value> =
                row.iter().map(|(k, v)| (k.clone(), to_json(v))).collect();
            db.put_legacy_row(table, &key, &Value::Object(data))
                .map_err(dst_err)?;
            if existed {
                count.existing += 1;
            } else {
                count.imported += 1;
                report.redacted += changed;
            }
        }
        if !rows.is_empty() {
            report.tables.insert(table.clone(), count);
        }
    }

    // The FTS indexes follow the rows through their triggers; check them.
    db.fts_integrity_check().map_err(dst_err)?;
    let summary = json!({
        "source": path.display().to_string(),
        "source_schema": report.source_schema,
        "at_epoch": cmr_storage::now_ms(),
        "imported": report.imported_total(),
    });
    db.kv_set("import.claude-mem.last", &summary.to_string())
        .map_err(dst_err)?;
    if opts.dry_run {
        tx.rollback().map_err(dst_err)?;
    } else {
        tx.commit().map_err(dst_err)?;
    }
    Ok(report)
}

enum Outcome {
    Imported,
    Existing,
    Skipped(String),
}

type R = cmr_storage::Result<Outcome>;

/// SQL that is true when `col` holds a redaction marker (as
/// `has_redaction_marker`).
fn marker_sql(col: &str) -> String {
    format!("(instr({col}, '<redacted type=''') > 0 OR instr({col}, '&lt;redacted type=') > 0)")
}

/// Restores identifier columns of a row an earlier import wrote. A build
/// before identifiers were kept redacted them too, so a custom pattern that
/// matched a project or platform left `<redacted type='...'/>` there. Only
/// a stored value that holds a redaction marker is replaced, with the
/// source's value, and only when the source value holds none: a row cmr
/// captured itself, or one imported by a later build, is never changed.
/// Counts the row in `report.repaired` when it changed.
fn repair_identifiers(
    db: &Db<'_>,
    table: &str,
    id: i64,
    cols: &[(&str, Option<String>)],
    report: &mut ImportReport,
) -> cmr_storage::Result<()> {
    let mut changed = false;
    for (col, value) in cols {
        let Some(v) = value.as_deref().filter(|v| !has_redaction_marker(v)) else {
            continue;
        };
        let n = db.connection().execute(
            &format!(
                "UPDATE {table} SET {col} = ?1 WHERE id = ?2 AND {}",
                marker_sql(col)
            ),
            params![v, id],
        )?;
        changed |= n > 0;
    }
    if changed {
        report.repaired += 1;
    }
    Ok(())
}

fn import_session(db: &Db<'_>, row: &Row, maps: &mut Maps, report: &mut ImportReport) -> R {
    let conn = db.connection();
    let Some(content) = text(row, "content_session_id").filter(|s| !s.is_empty()) else {
        return Ok(Outcome::Skipped(
            "a session without content_session_id".into(),
        ));
    };
    let platform = text(row, "platform_source").unwrap_or_else(|| "claude".into());
    let src_id = int(row, "id").unwrap_or(-1);
    let src_memory = text(row, "memory_session_id");
    let existing: Option<(i64, String)> = conn
        .query_row(
            "SELECT id, memory_session_id FROM sessions WHERE platform_source = ?1 AND content_session_id = ?2",
            params![platform, content],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    // Not found by its natural key: an earlier build may have redacted the
    // platform. Find the session by its memory session id, which was never
    // redacted, or by its content session id with a redacted platform.
    let damaged = if existing.is_some() {
        None
    } else {
        conn.query_row(
            &format!(
                "SELECT id, memory_session_id FROM sessions
                 WHERE memory_session_id = ?1
                    OR (content_session_id = ?2 AND {})
                 ORDER BY memory_session_id IS ?1 DESC, id LIMIT 1",
                marker_sql("platform_source")
            ),
            params![src_memory, content],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
    };
    if let Some((id, memory)) = existing.or(damaged) {
        repair_identifiers(
            db,
            "sessions",
            id,
            &[
                ("platform_source", Some(platform.clone())),
                ("project", text(row, "project")),
                ("cwd", text(row, "cwd")),
            ],
            report,
        )?;
        maps.session_id.insert(src_id, id);
        maps.content_id.insert(content, id);
        if let Some(m) = src_memory {
            maps.memory_id.insert(m, memory);
        }
        return Ok(Outcome::Existing);
    }
    // claude-mem leaves memory_session_id empty until its observer starts;
    // ours is required, so derive a stable one.
    let memory = src_memory
        .clone()
        .unwrap_or_else(|| format!("cm-{platform}-{content}"));
    let mapped = columns_of("sdk_sessions");
    let status = text(row, "status")
        .filter(|s| matches!(s.as_str(), "active" | "completed" | "failed"))
        .unwrap_or_else(|| "completed".into());
    conn.execute(
        "INSERT INTO sessions (content_session_id, memory_session_id, platform_source, project, cwd,
            user_prompt, custom_title, status, prompt_counter, started_at_epoch, completed_at_epoch, extra)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            content,
            memory,
            platform,
            text(row, "project").unwrap_or_else(|| "unknown".into()),
            text(row, "cwd"),
            text(row, "user_prompt"),
            text(row, "custom_title"),
            status,
            int(row, "prompt_counter").unwrap_or(0),
            int(row, "started_at_epoch").unwrap_or(0),
            int(row, "completed_at_epoch"),
            extra_of(row, mapped),
        ],
    )?;
    let id = conn.last_insert_rowid();
    maps.session_id.insert(src_id, id);
    maps.content_id.insert(content, id);
    if let Some(m) = src_memory {
        maps.memory_id.insert(m.clone(), m);
    }
    Ok(Outcome::Imported)
}

/// Our memory session id for a claude-mem one. A memory id with no session
/// in the source gets a placeholder session, so the record is not lost.
fn our_memory_id(
    db: &Db<'_>,
    src_memory: &str,
    project: &str,
    created: i64,
    maps: &mut Maps,
    report: &mut ImportReport,
) -> cmr_storage::Result<String> {
    if let Some(m) = maps.memory_id.get(src_memory) {
        return Ok(m.clone());
    }
    let conn = db.connection();
    let exists: Option<String> = conn
        .query_row(
            "SELECT memory_session_id FROM sessions WHERE memory_session_id = ?1",
            [src_memory],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_some() {
        let id: i64 = conn.query_row(
            "SELECT id FROM sessions WHERE memory_session_id = ?1",
            [src_memory],
            |r| r.get(0),
        )?;
        repair_identifiers(
            db,
            "sessions",
            id,
            &[("project", Some(project.to_string()))],
            report,
        )?;
    } else {
        conn.execute(
            "INSERT INTO sessions (content_session_id, memory_session_id, platform_source, project,
                status, started_at_epoch, extra)
             VALUES (?1, ?1, ?2, ?3, 'completed', ?4, ?5)",
            params![
                src_memory,
                ORPHAN_PLATFORM,
                project,
                created,
                json!({"source": "claude-mem", "placeholder": true}).to_string()
            ],
        )?;
        report.placeholder_sessions += 1;
    }
    maps.memory_id
        .insert(src_memory.to_string(), src_memory.to_string());
    Ok(src_memory.to_string())
}

fn import_observation(db: &Db<'_>, row: &Row, maps: &mut Maps, report: &mut ImportReport) -> R {
    let conn = db.connection();
    let Some(src_memory) = text(row, "memory_session_id") else {
        return Ok(Outcome::Skipped("an observation without a session".into()));
    };
    let project = text(row, "project").unwrap_or_else(|| "unknown".into());
    let created = int(row, "created_at_epoch").unwrap_or(0);
    let memory = our_memory_id(db, &src_memory, &project, created, maps, report)?;
    let title = text(row, "title");
    let narrative = text(row, "narrative");
    let hash = text(row, "content_hash")
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| {
            observation_content_hash(&memory, title.as_deref(), narrative.as_deref())
        });
    let src_id = int(row, "id").unwrap_or(-1);
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM observations WHERE memory_session_id = ?1 AND content_hash = ?2",
            params![memory, hash],
            |r| r.get(0),
        )
        .optional()?;
    let obs_type = text(row, "type")
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "discovery".into());
    if let Some(id) = existing {
        maps.observation_id.insert(src_id, id);
        repair_identifiers(
            db,
            "observations",
            id,
            &[
                ("project", Some(project)),
                ("merged_into_project", text(row, "merged_into_project")),
                ("type", Some(obs_type)),
                ("generated_by", text(row, "generated_by_model")),
                ("agent_type", text(row, "agent_type")),
            ],
            report,
        )?;
        return Ok(Outcome::Existing);
    }
    let files_read = json_list_col(row, "files_read");
    let files_modified = json_list_col(row, "files_modified");
    conn.execute(
        "INSERT INTO observations (memory_session_id, project, merged_into_project, type, title, subtitle,
            narrative, text, facts, concepts, files_read, files_modified, prompt_number, discovery_tokens,
            content_hash, generated_by, agent_type, agent_id, metadata, occurrence_count, relevance_count,
            created_at_epoch, extra, reinforcement_dates, last_reinforced)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
        params_from_iter([
            SqlValue::Text(memory),
            SqlValue::Text(project),
            opt(text(row, "merged_into_project")),
            SqlValue::Text(obs_type),
            opt(title),
            opt(text(row, "subtitle")),
            opt(narrative),
            opt(text(row, "text")),
            SqlValue::Text(json_list_col(row, "facts")),
            SqlValue::Text(json_list_col(row, "concepts")),
            SqlValue::Text(files_read.clone()),
            SqlValue::Text(files_modified.clone()),
            opt_i(int(row, "prompt_number")),
            SqlValue::Integer(int(row, "discovery_tokens").unwrap_or(0)),
            SqlValue::Text(hash),
            opt(text(row, "generated_by_model")),
            opt(text(row, "agent_type")),
            opt(text(row, "agent_id")),
            opt(text(row, "metadata").filter(|m| serde_json::from_str::<Value>(m).is_ok())),
            SqlValue::Integer(int(row, "occurrence_count").unwrap_or(1).max(1)),
            SqlValue::Integer(int(row, "relevance_count").unwrap_or(0)),
            SqlValue::Integer(created),
            opt(extra_of(row, columns_of("observations"))),
            opt(reinforcement_of(row)),
            opt(text(row, "last_reinforced")),
        ]),
    )?;
    let id = conn.last_insert_rowid();
    maps.observation_id.insert(src_id, id);
    let read: Vec<String> = serde_json::from_str(&files_read).unwrap_or_default();
    let modified: Vec<String> = serde_json::from_str(&files_modified).unwrap_or_default();
    db.index_observation_files(id, &read, &modified)?;
    if let Some(o) = db.observation(id)? {
        db.index_observation_entities(&o)?;
    }
    Ok(Outcome::Imported)
}

/// claude-mem's `reinforcement_dates`, kept only if it reads as a history
/// (the ranking tolerates anything, but a stored value should be clean).
fn reinforcement_of(row: &Row) -> Option<String> {
    let raw = text(row, "reinforcement_dates")?;
    let dates = cmr_storage::reinforce::parse_dates(Some(&raw));
    if dates.is_empty() {
        return None;
    }
    serde_json::to_string(&dates).ok()
}

fn opt(v: Option<String>) -> SqlValue {
    v.map(SqlValue::Text).unwrap_or(SqlValue::Null)
}

fn opt_i(v: Option<i64>) -> SqlValue {
    v.map(SqlValue::Integer).unwrap_or(SqlValue::Null)
}

fn import_summary(db: &Db<'_>, row: &Row, maps: &mut Maps, report: &mut ImportReport) -> R {
    let conn = db.connection();
    let Some(src_memory) = text(row, "memory_session_id") else {
        return Ok(Outcome::Skipped("a summary without a session".into()));
    };
    let project = text(row, "project").unwrap_or_else(|| "unknown".into());
    let created = int(row, "created_at_epoch").unwrap_or(0);
    let memory = our_memory_id(db, &src_memory, &project, created, maps, report)?;
    let prompt_number = int(row, "prompt_number");
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM summaries WHERE memory_session_id = ?1 AND created_at_epoch = ?2
               AND COALESCE(prompt_number, -1) = COALESCE(?3, -1)",
            params![memory, created, prompt_number],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = existing {
        repair_identifiers(
            db,
            "summaries",
            id,
            &[
                ("project", Some(project)),
                ("merged_into_project", text(row, "merged_into_project")),
            ],
            report,
        )?;
        return Ok(Outcome::Existing);
    }
    conn.execute(
        "INSERT INTO summaries (memory_session_id, project, merged_into_project, request, investigated,
            learned, completed, next_steps, notes, files_read, files_edited, prompt_number,
            discovery_tokens, created_at_epoch, extra)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            memory,
            project,
            text(row, "merged_into_project"),
            text(row, "request"),
            text(row, "investigated"),
            text(row, "learned"),
            text(row, "completed"),
            text(row, "next_steps"),
            text(row, "notes"),
            json_list_col(row, "files_read"),
            json_list_col(row, "files_edited"),
            prompt_number,
            int(row, "discovery_tokens").unwrap_or(0),
            created,
            extra_of(row, columns_of("session_summaries")),
        ],
    )?;
    Ok(Outcome::Imported)
}

/// Our session for a prompt or tool use: by claude-mem's session row id,
/// else by its content session id.
fn session_for(db: &Db<'_>, row: &Row, maps: &Maps) -> cmr_storage::Result<Option<i64>> {
    if let Some(id) = int(row, "session_db_id").and_then(|s| maps.session_id.get(&s)) {
        return Ok(Some(*id));
    }
    if let Some(content) = text(row, "content_session_id") {
        if let Some(id) = maps.content_id.get(&content) {
            return Ok(Some(*id));
        }
        return Ok(db
            .connection()
            .query_row(
                "SELECT id FROM sessions WHERE content_session_id = ?1 ORDER BY id LIMIT 1",
                [content],
                |r| r.get(0),
            )
            .optional()?);
    }
    Ok(None)
}

fn import_prompt(db: &Db<'_>, row: &Row, maps: &Maps, private: bool) -> R {
    let conn = db.connection();
    let Some(session) = session_for(db, row, maps)? else {
        return Ok(Outcome::Skipped(
            "a prompt whose session is not in the source".into(),
        ));
    };
    let Some(number) = int(row, "prompt_number") else {
        return Ok(Outcome::Skipped("a prompt without a turn number".into()));
    };
    let content: String = conn.query_row(
        "SELECT content_session_id FROM sessions WHERE id = ?1",
        [session],
        |r| r.get(0),
    )?;
    let table = if private {
        "private_prompt_turns"
    } else {
        "user_prompts"
    };
    let prompt_text = if private {
        None
    } else {
        text(row, "prompt_text").filter(|t| !t.is_empty())
    };
    let source_key = format!(
        "claude-mem:{}:{}",
        if private {
            "private_prompt_turns"
        } else {
            "user_prompts"
        },
        text(row, "id").unwrap_or_default()
    );
    // Already here: this source row (an earlier import, or a row without a
    // source key that absorbed it before), or, for a row with no source key
    // (cmr's own capture of that session, or an import made before source
    // keys existed) that has absorbed no source row yet, the same turn with
    // the same text. A row with a different source key is another
    // claude-mem prompt, even with the same turn and text ("continue"
    // twice), so it never matches.
    let absorbed =
        format!("CASE WHEN json_valid(extra) THEN json_extract(extra, '$.{ABSORBED_KEY}') END");
    let existing: Option<i64> = conn
        .query_row(
            &format!(
                "SELECT id FROM user_prompts WHERE session_id = ?1
                   AND (source_key = ?2 OR (source_key IS NULL AND {absorbed} = ?2))
                 LIMIT 1"
            ),
            params![session, source_key],
            |r| r.get(0),
        )
        .optional()?;
    if existing.is_some() {
        return Ok(Outcome::Existing);
    }
    let fallback: Option<i64> = conn
        .query_row(
            &format!(
                "SELECT id FROM user_prompts WHERE session_id = ?1
                   AND source_key IS NULL AND {absorbed} IS NULL
                   AND prompt_number = ?2 AND prompt_text IS ?3 AND is_private = ?4
                 ORDER BY id LIMIT 1"
            ),
            params![
                session,
                number,
                prompt_text,
                (private || prompt_text.is_none()) as i64
            ],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = fallback {
        // The row absorbs this source row and no other. Its source_key stays
        // NULL, so it keeps its place in the one-per-turn rule that cmr's
        // own capture relies on (`insert_prompt` upserts on it); the
        // absorbed key is kept in `extra` instead.
        conn.execute(
            &format!(
                "UPDATE user_prompts SET extra = CASE
                    WHEN json_valid(extra) AND json_type(extra) = 'object'
                        THEN json_set(extra, '$.{ABSORBED_KEY}', ?2)
                    WHEN extra IS NULL THEN json_object('{ABSORBED_KEY}', ?2)
                    ELSE json_object('{ABSORBED_KEY}', ?2, 'extra', extra) END
                 WHERE id = ?1"
            ),
            params![id, source_key],
        )?;
        return Ok(Outcome::Existing);
    }
    // claude-mem allows several prompts per turn number, so imported rows
    // are keyed on their source row, not on (session, turn).
    conn.execute(
        "INSERT INTO user_prompts (session_id, content_session_id, prompt_number, prompt_text,
            is_private, created_at_epoch, extra, source_key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            session,
            content,
            number,
            prompt_text,
            (private || prompt_text.is_none()) as i64,
            int(row, "created_at_epoch").unwrap_or(0),
            extra_of(row, columns_of(table)),
            source_key,
        ],
    )?;
    Ok(Outcome::Imported)
}

fn import_tool_use(db: &Db<'_>, row: &Row, maps: &Maps, report: &mut ImportReport) -> R {
    let conn = db.connection();
    let Some(session) = session_for(db, row, maps)? else {
        return Ok(Outcome::Skipped(
            "a tool use whose session is not in the source".into(),
        ));
    };
    let Some(tool_use_id) = text(row, "tool_use_id").filter(|t| !t.is_empty()) else {
        return Ok(Outcome::Skipped("a tool use without tool_use_id".into()));
    };
    let observation = int(row, "observation_id").and_then(|o| maps.observation_id.get(&o).copied());
    let changed = conn.execute(
        "INSERT INTO tool_events (session_id, project, tool_use_id, tool_name, tool_input, tool_response,
            cwd, prompt_number, agent_type, agent_id, observation_id, created_at_epoch, extra)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT (session_id, tool_use_id) DO NOTHING",
        params![
            session,
            text(row, "project").unwrap_or_else(|| "unknown".into()),
            tool_use_id,
            text(row, "tool_name").unwrap_or_else(|| "unknown".into()),
            text(row, "tool_input"),
            text(row, "tool_response"),
            text(row, "cwd"),
            int(row, "prompt_number"),
            text(row, "agent_type"),
            text(row, "agent_id"),
            observation,
            int(row, "created_at_epoch").unwrap_or(0),
            extra_of(row, columns_of("tool_uses")),
        ],
    )?;
    if changed == 1 {
        return Ok(Outcome::Imported);
    }
    let id: i64 = conn.query_row(
        "SELECT id FROM tool_events WHERE session_id = ?1 AND tool_use_id = ?2",
        params![session, tool_use_id],
        |r| r.get(0),
    )?;
    repair_identifiers(
        db,
        "tool_events",
        id,
        &[
            ("project", text(row, "project")),
            ("tool_name", text(row, "tool_name")),
            ("cwd", text(row, "cwd")),
            ("agent_type", text(row, "agent_type")),
        ],
        report,
    )?;
    Ok(Outcome::Existing)
}

/// claude-mem settings that have a cmr equivalent, as `cmr config set`
/// commands, for the values that differ from cmr's defaults. Read from
/// `settings.json` in claude-mem's data directory; nothing is written.
pub fn settings_suggestions(data_dir: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(data_dir.join("settings.json")) else {
        return Vec::new();
    };
    let Ok(Value::Object(s)) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let get = |k: &str| -> Option<String> {
        match s.get(k)? {
            Value::String(v) => Some(v.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        }
    };
    let list = |v: &str| -> String {
        let items: Vec<String> = v
            .split(',')
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(|x| format!("{x:?}"))
            .collect();
        format!("[{}]", items.join(", "))
    };
    // (claude-mem key, cmr key, cmr default, is a list)
    const MAP: &[(&str, &str, &str, bool)] = &[
        (
            "CLAUDE_MEM_SKIP_TOOLS",
            "capture.skip_tools",
            "ListMcpResourcesTool,SlashCommand,Skill,TodoWrite,AskUserQuestion",
            true,
        ),
        (
            "CLAUDE_MEM_EXCLUDED_PROJECTS",
            "capture.excluded_projects",
            "",
            true,
        ),
        ("CLAUDE_MEM_MODE", "capture.mode", "code", false),
        (
            "CLAUDE_MEM_CONTEXT_OBSERVATIONS",
            "context.observations",
            "50",
            false,
        ),
        (
            "CLAUDE_MEM_CONTEXT_FULL_COUNT",
            "context.full_count",
            "0",
            false,
        ),
        (
            "CLAUDE_MEM_CONTEXT_SESSION_COUNT",
            "context.sessions",
            "10",
            false,
        ),
        (
            "CLAUDE_MEM_SKIP_SUBAGENT_OBSERVATIONS",
            "capture.skip_subagents",
            "false",
            false,
        ),
    ];
    let mut out = Vec::new();
    for (from, to, default, is_list) in MAP {
        let Some(v) = get(from) else { continue };
        let normalized = |x: &str| {
            let mut parts: Vec<&str> = x
                .split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .collect();
            parts.sort();
            parts.join(",")
        };
        let same = if *is_list {
            normalized(&v) == normalized(default)
        } else {
            v == *default
        };
        if same || v.is_empty() && !*is_list {
            continue;
        }
        let value = if *is_list {
            list(&v)
        } else if v.parse::<f64>().is_ok() || v == "true" || v == "false" {
            v.clone()
        } else {
            format!("{v:?}")
        };
        out.push(format!("cmr config set {to} '{value}'"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wal_source(root: &Path) -> PathBuf {
        let path = root.join(DB_FILENAME);
        let c = Connection::open(&path).unwrap();
        let _: String = c
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .unwrap();
        c.execute_batch("CREATE TABLE t (x TEXT); INSERT INTO t VALUES ('secret');")
            .unwrap();
        path
    }

    /// The copy of a WAL source lives in a new directory of its own, owner
    /// only, and the directory is gone once the source is dropped.
    #[test]
    fn a_wal_copy_is_private_and_removed() {
        let root = tempfile::tempdir().unwrap();
        let src = wal_source(root.path());
        // A world-readable source file: the copy keeps that mode.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let base = root.path().join("tmp");
        std::fs::create_dir(&base).unwrap();
        let s = open_source_in(&src, &base).unwrap();
        let dir = s._copy.as_ref().expect("a WAL source is copied").path();
        assert_eq!(dir.parent(), Some(base.as_path()));
        let name = dir.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("cmr-import-"), "{name}");
        assert!(
            !name.contains(&std::process::id().to_string()),
            "a predictable name: {name}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "copy directory mode {mode:o}");
        }
        let x: String = s
            .conn
            .query_row("SELECT x FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(x, "secret");
        drop(s);
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 0);
    }

    /// A copy that fails its check leaves no directory behind.
    #[test]
    fn a_failed_copy_is_removed() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join(DB_FILENAME);
        // WAL header bytes, the rest is not a database.
        let mut bytes = b"SQLite format 3\0".to_vec();
        bytes.resize(4096, 0xAB);
        bytes[18] = 2;
        bytes[19] = 2;
        std::fs::write(&src, bytes).unwrap();
        let base = root.path().join("tmp");
        std::fs::create_dir(&base).unwrap();
        assert!(open_source_in(&src, &base).is_err());
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 0);
    }
}
