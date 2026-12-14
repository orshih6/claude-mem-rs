use cmr_storage::migrations::{self, Migration};
use cmr_storage::{Error, Store};
use rusqlite::Connection;

const TABLES: &[&str] = &[
    "schema_migrations",
    "sessions",
    "observations",
    "observation_files",
    "observation_entities",
    "summaries",
    "user_prompts",
    "tool_events",
    "pending_work",
    "embeddings",
    "legacy_rows",
    "kv",
    "observations_fts",
    "summaries_fts",
    "user_prompts_fts",
];

fn table_names(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn migrates_an_empty_database_to_latest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/dir/memory.db");
    let store = Store::open(&path).unwrap();
    assert!(path.exists(), "file and parent dirs are created");
    assert_eq!(
        store.schema_version().unwrap(),
        migrations::latest_version()
    );

    let names = table_names(store.connection());
    for t in TABLES {
        assert!(names.iter().any(|n| n == t), "missing table {t}");
    }

    let user_version: i64 = store
        .connection()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(user_version, migrations::latest_version());

    let fk: i64 = store
        .connection()
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fk, 1);

    let mode: String = store
        .connection()
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
}

#[test]
fn reopening_is_idempotent_and_keeps_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    {
        let store = Store::open(&path).unwrap();
        store.db().kv_set("instance", "abc").unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(
        store.db().kv_get("instance").unwrap().as_deref(),
        Some("abc")
    );
    let rows: i64 = store
        .connection()
        .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows as usize, migrations::MIGRATIONS.len());
}

#[test]
fn refuses_a_database_from_a_newer_build() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    {
        let store = Store::open(&path).unwrap();
        store
            .connection()
            .execute(
                "INSERT INTO schema_migrations (version, name, applied_at_epoch) VALUES (999, 'future', 0)",
                [],
            )
            .unwrap();
    }
    match Store::open(&path) {
        Err(Error::SchemaTooNew { found, supported }) => {
            assert_eq!(found, 999);
            assert_eq!(supported, migrations::latest_version());
        }
        Err(e) => panic!("wrong error: {e}"),
        Ok(_) => panic!("a newer schema must be refused"),
    }
}

#[test]
fn applies_only_new_migrations_in_order() {
    const A: Migration = Migration {
        version: 1,
        name: "a",
        sql: "CREATE TABLE a (x INTEGER);",
    };
    const B: Migration = Migration {
        version: 2,
        name: "b",
        sql: "ALTER TABLE a ADD COLUMN y TEXT;",
    };
    const BAD: Migration = Migration {
        version: 3,
        name: "bad",
        sql: "CREATE TABLE c (x INTEGER); THIS IS NOT SQL;",
    };
    let mut conn = Connection::open_in_memory().unwrap();
    assert_eq!(migrations::migrate_with(&mut conn, &[A]).unwrap(), vec![1]);
    assert_eq!(
        migrations::migrate_with(&mut conn, &[A, B]).unwrap(),
        vec![2]
    );
    assert!(migrations::migrate_with(&mut conn, &[A, B])
        .unwrap()
        .is_empty());
    conn.execute("INSERT INTO a (x, y) VALUES (1, 'ok')", [])
        .unwrap();

    // A failing migration rolls back completely and is not recorded.
    assert!(migrations::migrate_with(&mut conn, &[A, B, BAD]).is_err());
    assert_eq!(migrations::current_version(&conn).unwrap(), 2);
    let has_c: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'c'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(has_c, 0);
}

#[test]
fn in_memory_store_works() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(
        store.schema_version().unwrap(),
        migrations::latest_version()
    );
    assert!(store.path().is_none());
}

/// Migration 2 rebuilds user_prompts: rows, ids and the FTS index survive,
/// captured prompts stay one per turn, imported ones (with a source key)
/// may share a turn.
#[test]
fn migration_2_keeps_prompts_and_relaxes_imported_turns() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    migrations::migrate_with(&mut conn, &migrations::MIGRATIONS[..1]).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, content_session_id, memory_session_id, platform_source, project, status, started_at_epoch)
           VALUES (7, 'c', 'm', 'claude', 'p', 'active', 1);
         INSERT INTO user_prompts (id, session_id, content_session_id, prompt_number, prompt_text, created_at_epoch)
           VALUES (42, 7, 'c', 1, 'find the zebra bug', 1);",
    )
    .unwrap();
    assert_eq!(
        migrations::migrate_with(&mut conn, &migrations::MIGRATIONS[..2]).unwrap(),
        vec![2]
    );
    let (id, text): (i64, String) = conn
        .query_row(
            "SELECT p.id, p.prompt_text FROM user_prompts_fts f JOIN user_prompts p ON p.id = f.rowid
             WHERE user_prompts_fts MATCH 'zebra'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((id, text.as_str()), (42, "find the zebra bug"));
    // A second captured prompt for turn 1 is refused.
    assert!(conn
        .execute(
            "INSERT INTO user_prompts (session_id, content_session_id, prompt_number, prompt_text, created_at_epoch)
             VALUES (7, 'c', 1, 'again', 2)",
            [],
        )
        .is_err());
    // Imported prompts for turn 1 are fine, once per source key.
    for key in ["claude-mem:user_prompts:1", "claude-mem:user_prompts:2"] {
        conn.execute(
            "INSERT INTO user_prompts (session_id, content_session_id, prompt_number, prompt_text, created_at_epoch, source_key)
             VALUES (7, 'c', 1, 'imported', 3, ?1)",
            [key],
        )
        .unwrap();
    }
    assert!(conn
        .execute(
            "INSERT INTO user_prompts (session_id, content_session_id, prompt_number, prompt_text, created_at_epoch, source_key)
             VALUES (7, 'c', 1, 'dup', 3, 'claude-mem:user_prompts:1')",
            [],
        )
        .is_err());
    // Delete triggers still keep FTS in step.
    conn.execute("DELETE FROM user_prompts WHERE id = 42", [])
        .unwrap();
    conn.execute(
        "INSERT INTO user_prompts_fts (user_prompts_fts) VALUES ('integrity-check')",
        [],
    )
    .unwrap();
}

/// Migration 3 adds the reinforcement columns; existing rows keep NULL and
/// read as an empty history.
#[test]
fn migration_3_adds_reinforcement_columns() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrations::migrate_with(&mut conn, &migrations::MIGRATIONS[..2]).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, content_session_id, memory_session_id, platform_source, project, status, started_at_epoch)
           VALUES (1, 'c', 'm', 'claude', 'p', 'active', 1);
         INSERT INTO observations (memory_session_id, project, type, title, content_hash, created_at_epoch)
           VALUES ('m', 'p', 'change', 'old row', 'h', 1);",
    )
    .unwrap();
    assert_eq!(
        migrations::migrate_with(&mut conn, &migrations::MIGRATIONS[..3]).unwrap(),
        vec![3]
    );
    let (dates, last): (Option<String>, Option<String>) = conn
        .query_row(
            "SELECT reinforcement_dates, last_reinforced FROM observations",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((dates, last), (None, None));
}

#[test]
fn migration_4_rebuilds_the_search_indexes_with_stemming() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrations::migrate_with(&mut conn, &migrations::MIGRATIONS[..3]).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, content_session_id, memory_session_id, platform_source, project, status, started_at_epoch)
           VALUES (1, 'c', 'm', 'claude', 'p', 'active', 1);
         INSERT INTO observations (memory_session_id, project, type, title, content_hash, created_at_epoch)
           VALUES ('m', 'p', 'change', 'Ran the migrations', 'h', 1);
         INSERT INTO summaries (memory_session_id, project, request, created_at_epoch)
           VALUES ('m', 'p', 'Fixing failed builds', 1);
         INSERT INTO user_prompts (session_id, content_session_id, prompt_number, prompt_text, created_at_epoch)
           VALUES (1, 'c', 1, 'why are the tests failing', 1);",
    )
    .unwrap();
    let hits = |conn: &Connection, table: &str, q: &str| -> i64 {
        conn.query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE {table} MATCH ?1"),
            [q],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(hits(&conn, "observations_fts", "migration"), 0);
    assert_eq!(
        migrations::migrate_with(&mut conn, &migrations::MIGRATIONS[..4]).unwrap(),
        vec![4]
    );
    // Rows written before the migration are found by other word forms.
    assert_eq!(hits(&conn, "observations_fts", "migration"), 1);
    assert_eq!(hits(&conn, "summaries_fts", "fix build"), 1);
    assert_eq!(hits(&conn, "user_prompts_fts", "test failed"), 1);
    // The triggers still feed the new indexes.
    conn.execute_batch(
        "INSERT INTO observations (memory_session_id, project, type, title, content_hash, created_at_epoch)
           VALUES ('m', 'p', 'change', 'Deploying the worker', 'h2', 2);",
    )
    .unwrap();
    assert_eq!(hits(&conn, "observations_fts", "deployed"), 1);
    for t in ["observations_fts", "summaries_fts", "user_prompts_fts"] {
        conn.execute(
            &format!("INSERT INTO {t} ({t}) VALUES ('integrity-check')"),
            [],
        )
        .unwrap();
    }
}

#[test]
fn migration_5_adds_an_empty_expiry() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrations::migrate_with(&mut conn, &migrations::MIGRATIONS[..4]).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, content_session_id, memory_session_id, platform_source, project, status, started_at_epoch)
           VALUES (1, 'c', 'm', 'claude', 'p', 'active', 1);
         INSERT INTO observations (memory_session_id, project, type, title, content_hash, created_at_epoch)
           VALUES ('m', 'p', 'change', 'old row', 'h', 1);",
    )
    .unwrap();
    assert_eq!(
        migrations::migrate_with(&mut conn, &migrations::MIGRATIONS[..5]).unwrap(),
        vec![5]
    );
    let e: Option<String> = conn
        .query_row("SELECT expires_at FROM observations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(e, None);
}

#[test]
fn migration_6_leaves_old_rows_to_be_indexed() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrations::migrate_with(&mut conn, &migrations::MIGRATIONS[..5]).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, content_session_id, memory_session_id, platform_source, project, status, started_at_epoch)
           VALUES (1, 'c', 'm', 'claude', 'p', 'active', 1);
         INSERT INTO observations (memory_session_id, project, type, title, content_hash, created_at_epoch)
           VALUES ('m', 'p', 'change', 'Set oauth_token_file', 'h', 1);",
    )
    .unwrap();
    assert_eq!(migrations::migrate(&mut conn).unwrap(), vec![6]);
    let (v, n): (Option<i64>, i64) = conn
        .query_row(
            "SELECT entities_version, (SELECT count(*) FROM observation_entities) FROM observations",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((v, n), (None, 0));
    // Deleting an observation takes its names with it.
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         INSERT INTO observation_entities (entity, observation_id) VALUES ('oauth_token_file', 1);
         DELETE FROM observations;",
    )
    .unwrap();
    let n: i64 = conn
        .query_row("SELECT count(*) FROM observation_entities", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 0);
}
