use cmem_storage::migrations::{self, Migration};
use cmem_storage::{Error, Store};
use rusqlite::Connection;

const TABLES: &[&str] = &[
    "schema_migrations",
    "sessions",
    "observations",
    "observation_files",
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
