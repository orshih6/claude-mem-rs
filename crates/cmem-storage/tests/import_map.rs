//! Checks the import map against the real claude-mem v77 schema.

use std::collections::BTreeSet;

use cmem_storage::import_map::{self, Target};
use cmem_storage::Store;
use rusqlite::Connection;

const V77: &str = include_str!("fixtures/claude-mem-v77-schema.sql");

fn columns(conn: &Connection, table: &str) -> BTreeSet<String> {
    let mut stmt = conn
        .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn tables(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn every_claude_mem_table_and_column_has_a_place() {
    let src = Connection::open_in_memory().unwrap();
    src.execute_batch(V77).unwrap();
    let ours = Store::open_in_memory().unwrap();

    let src_tables = tables(&src);
    assert!(src_tables.len() > 40, "fixture loaded");
    for table in &src_tables {
        assert!(
            import_map::is_known(table),
            "claude-mem table {table} is not in the import map"
        );
        if let Target::Typed {
            table: target,
            columns: map,
        } = import_map::classify(table)
        {
            let src_cols = columns(&src, table);
            let our_cols = columns(ours.connection(), target);
            assert!(our_cols.contains("extra"), "{target} needs an extra column");
            for (from, to) in map {
                assert!(
                    src_cols.contains(*from),
                    "{table}.{from} does not exist in v77"
                );
                assert!(our_cols.contains(*to), "{target}.{to} does not exist here");
            }
        }
    }
}

#[test]
fn unknown_tables_are_kept_and_fts_is_rebuilt() {
    assert_eq!(import_map::classify("some_future_table"), Target::Legacy);
    assert_eq!(import_map::classify("observations_fts"), Target::Derived);
    assert_eq!(
        import_map::classify("observations_fts_data"),
        Target::Derived
    );
    assert_eq!(import_map::classify("pending_messages"), Target::Legacy);
}
