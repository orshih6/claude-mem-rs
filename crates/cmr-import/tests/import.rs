//! The importer against a database built by claude-mem's own code
//! (`tests/fixtures/claude-mem-v77-seeded.sql`, made by
//! `scripts/fixtures/make-claude-mem-fixture.sh`).

use std::path::{Path, PathBuf};

use cmr_import::{import, settings_suggestions, Options};
use cmr_storage::{ExtraTable, ProjectScope, Store};
use rusqlite::Connection;
use sha2::{Digest, Sha256};

const SEEDED: &str = include_str!("fixtures/claude-mem-v77-seeded.sql");

/// A claude-mem data directory with the seeded database.
fn claude_mem_dir(root: &Path) -> PathBuf {
    let dir = root.join("claude-mem-data");
    std::fs::create_dir_all(&dir).unwrap();
    let conn = Connection::open(dir.join("claude-mem.db")).unwrap();
    conn.execute_batch(SEEDED).unwrap();
    drop(conn);
    dir
}

/// Hashes of every file in a directory, to prove the source is untouched.
fn snapshot(dir: &Path) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            let bytes = std::fs::read(e.path()).unwrap();
            (
                e.file_name().to_string_lossy().to_string(),
                hex::encode(Sha256::digest(&bytes)),
            )
        })
        .collect();
    out.sort();
    out
}

fn count(store: &Store, sql: &str) -> i64 {
    store.connection().query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn imports_everything_once_and_never_touches_the_source() {
    let tmp = tempfile::tempdir().unwrap();
    let src = claude_mem_dir(tmp.path());
    let before = snapshot(&src);
    let mut store = Store::open(tmp.path().join("cmr/memory.db")).unwrap();

    let r = import(
        &mut store,
        &src,
        &Options {
            dry_run: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r.source_schema, Some(77));
    assert_eq!(r.tables["sdk_sessions"].imported, 2);
    assert_eq!(r.tables["observations"].imported, 4);
    assert_eq!(r.tables["session_summaries"].imported, 1);
    assert_eq!(r.tables["user_prompts"].imported, 3);
    assert_eq!(r.tables["private_prompt_turns"].imported, 1);
    assert_eq!(r.tables["tool_uses"].imported, 1);
    assert_eq!(r.tables["pending_messages"].imported, 1);
    assert_eq!(r.placeholder_sessions, 0);
    assert!(r.notes.is_empty(), "{:?}", r.notes);
    assert_eq!(snapshot(&src), before, "the source changed");

    // Rows and their content.
    assert_eq!(count(&store, "SELECT COUNT(*) FROM sessions"), 2);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM observations"), 4);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM summaries"), 1);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM user_prompts"), 4);
    assert_eq!(
        count(&store, "SELECT COUNT(*) FROM user_prompts WHERE is_private = 1 AND prompt_text IS NULL AND prompt_number = 2"),
        1
    );
    let db = store.db();
    let shop = ProjectScope::one("shop");
    let obs = db.recent_observations(&shop, &[], 10, None).unwrap();
    assert_eq!(obs.len(), 3);
    let fix = obs
        .iter()
        .find(|o| o.title.as_deref() == Some("Raised the session cookie max-age to one hour"))
        .unwrap();
    assert_eq!(fix.obs_type, "bugfix");
    assert_eq!(fix.files_modified, vec!["src/login.rs".to_string()]);
    assert_eq!(fix.concepts, vec!["problem-solution".to_string()]);
    assert_eq!(fix.generated_by.as_deref(), Some("claude-haiku"));
    assert_eq!(fix.discovery_tokens, 800);
    assert_eq!(fix.memory_session_id, "mem-session-a");
    // Unmapped columns are kept in `extra`, with the source id.
    let extra = db.extra(ExtraTable::Observations, fix.id).unwrap().unwrap();
    assert_eq!(extra["source"], "claude-mem");
    assert!(extra["claude_mem_id"].is_i64());
    assert!(extra["created_at"].is_string());
    // The file index is rebuilt.
    assert_eq!(
        db.observations_for_file(&shop, "src/login.rs", 10)
            .unwrap()
            .len(),
        2
    );
    // The tool use is linked to its imported observation.
    let events = db.tool_events_for_observation(fix.id).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].tool_use_id, "toolu_01");
    // Projects stay apart.
    assert_eq!(
        db.recent_observations(&ProjectScope::one("blog"), &[], 10, None)
            .unwrap()
            .len(),
        1
    );
    // Keyword search works on imported rows (FTS kept by triggers).
    let hits = count(
        &store,
        "SELECT COUNT(*) FROM observations_fts WHERE observations_fts MATCH 'cookie'",
    );
    assert_eq!(hits, 3);
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM summaries_fts WHERE summaries_fts MATCH 'regression'"
        ),
        1
    );
    // Legacy rows are kept verbatim.
    let legacy = db.legacy_rows("pending_messages").unwrap();
    assert_eq!(legacy.len(), 1);
    assert_eq!(legacy[0].1["tool_name"], "Read");
    // Nothing is queued: imported records are already compressed.
    assert_eq!(count(&store, "SELECT COUNT(*) FROM pending_work"), 0);

    // A second run adds nothing.
    let again = import(
        &mut store,
        &src,
        &Options {
            dry_run: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(again.imported_total(), 0, "{:?}", again.tables);
    assert_eq!(again.tables["observations"].existing, 4);
    assert_eq!(again.tables["pending_messages"].existing, 1);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM observations"), 4);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM user_prompts"), 4);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM legacy_rows"), 1);
    assert_eq!(snapshot(&src), before, "the source changed");
}

#[test]
fn dry_run_writes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let src = claude_mem_dir(tmp.path());
    let mut store = Store::open(tmp.path().join("cmr/memory.db")).unwrap();
    let r = import(
        &mut store,
        &src,
        &Options {
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(r.dry_run);
    assert_eq!(r.tables["observations"].imported, 4);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM observations"), 0);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM sessions"), 0);
}

#[test]
fn a_session_cmr_already_has_is_joined_not_duplicated() {
    let tmp = tempfile::tempdir().unwrap();
    let src = claude_mem_dir(tmp.path());
    let mut store = Store::open(tmp.path().join("cmr/memory.db")).unwrap();
    // cmr captured the same Claude Code session under its own memory id.
    let (ours, _) = store
        .db()
        .get_or_create_session(&cmr_storage::NewSession {
            content_session_id: "cc-session-a".into(),
            platform_source: None,
            project: "shop".into(),
            cwd: None,
            user_prompt: None,
            memory_session_id: Some("cmr-own-id".into()),
            started_at_epoch: None,
        })
        .unwrap();
    let r = import(
        &mut store,
        &src,
        &Options {
            dry_run: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r.tables["sdk_sessions"].existing, 1);
    assert_eq!(r.tables["sdk_sessions"].imported, 1);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM sessions"), 2);
    let n: i64 = store
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM observations WHERE memory_session_id = 'cmr-own-id'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 3);
    let prompts = store.db().prompts_for_session(ours.id).unwrap();
    assert_eq!(prompts.len(), 3);
}

#[test]
fn a_database_file_path_works_and_other_files_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let src = claude_mem_dir(tmp.path());
    let mut store = Store::open(tmp.path().join("cmr/memory.db")).unwrap();
    let r = import(
        &mut store,
        &src.join("claude-mem.db"),
        &Options {
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r.tables["observations"].imported, 4);

    let missing = import(
        &mut store,
        &tmp.path().join("nope"),
        &Options {
            dry_run: true,
            ..Default::default()
        },
    );
    assert!(missing.is_err());
    let other = tmp.path().join("other.db");
    Connection::open(&other)
        .unwrap()
        .execute_batch("CREATE TABLE t (x)")
        .unwrap();
    let err = import(
        &mut store,
        &other,
        &Options {
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("not a claude-mem database"),
        "{err}"
    );
}

#[test]
fn a_wal_source_is_read_without_creating_files_next_to_it() {
    let tmp = tempfile::tempdir().unwrap();
    let src = claude_mem_dir(tmp.path());
    // As a running claude-mem leaves it: WAL mode, then closed.
    {
        let c = Connection::open(src.join("claude-mem.db")).unwrap();
        let _: String = c
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .unwrap();
    }
    let before = snapshot(&src);
    let mut store = Store::open(tmp.path().join("cmr/memory.db")).unwrap();
    let r = import(
        &mut store,
        &src,
        &Options {
            dry_run: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r.tables["observations"].imported, 4);
    assert_eq!(
        snapshot(&src),
        before,
        "files appeared or changed next to the source"
    );
}

#[test]
fn settings_that_differ_become_config_commands() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("settings.json"),
        r#"{"CLAUDE_MEM_MODE":"code","CLAUDE_MEM_CONTEXT_OBSERVATIONS":"25",
            "CLAUDE_MEM_EXCLUDED_PROJECTS":"secret-*, scratch","CLAUDE_MEM_SKIP_TOOLS":"Skill,TodoWrite,SlashCommand,AskUserQuestion,ListMcpResourcesTool",
            "CLAUDE_MEM_TELEMETRY":"true"}"#,
    )
    .unwrap();
    let s = settings_suggestions(tmp.path());
    assert_eq!(
        s,
        vec![
            r#"cmr config set capture.excluded_projects '["secret-*", "scratch"]'"#.to_string(),
            "cmr config set context.observations '25'".to_string(),
        ]
    );
}

/// Imported text gets the same tag stripping and redaction as hooked text:
/// no secret or private block from the source reaches the store's file.
#[test]
fn imported_text_is_stripped_and_redacted() {
    let tmp = tempfile::tempdir().unwrap();
    let src = claude_mem_dir(tmp.path());
    let gh = format!("ghp_{}", "a1B2".repeat(9));
    let ant = format!("sk-ant-api03-{}", "x9Y8".repeat(8));
    {
        let c = Connection::open(src.join("claude-mem.db")).unwrap();
        c.execute(
            "UPDATE observations SET narrative = narrative || ' token ' || ?1 WHERE id = 1",
            [&gh],
        )
        .unwrap();
        c.execute(
            "UPDATE user_prompts SET prompt_text = 'use ' || ?1 || ' <private>hunter2-in-a-tag</private> now' WHERE id = 1",
            [&ant],
        )
        .unwrap();
        c.execute(
            "UPDATE tool_uses SET tool_input = '{\"db_password\":\"correct-horse-battery\"}',
                tool_response = ?1 WHERE id = 1",
            [format!("{{\"stdout\":\"GH={gh}\"}}")],
        )
        .unwrap();
        c.execute(
            "UPDATE session_summaries SET notes = '<private>secret-summary-note</private>' WHERE id = 1",
            [],
        )
        .unwrap();
        c.execute(
            "UPDATE pending_messages SET tool_response = ?1 WHERE id = 1",
            [format!("key {ant}")],
        )
        .unwrap();
    }
    let db = tmp.path().join("cmr/memory.db");
    let mut store = Store::open(&db).unwrap();
    let r = import(&mut store, &src, &Options::default()).unwrap();
    // narrative, prompt text, tool input, tool response, notes, legacy row.
    assert_eq!(r.redacted, 6, "{r:?}");
    let again = import(&mut store, &src, &Options::default()).unwrap();
    assert_eq!(again.imported_total(), 0, "{again:?}");
    assert_eq!(again.redacted, 0);

    let prompt: String = store
        .connection()
        .query_row(
            "SELECT prompt_text FROM user_prompts WHERE prompt_number = 1 AND content_session_id = 'cc-session-a'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(prompt, "use <redacted type='anthropic_key'/>  now");
    drop(store);
    // Nothing secret anywhere in the store's files.
    let mut bytes = Vec::new();
    for e in std::fs::read_dir(db.parent().unwrap()).unwrap() {
        bytes.extend(std::fs::read(e.unwrap().path()).unwrap());
    }
    let all = String::from_utf8_lossy(&bytes);
    for secret in [
        gh.as_str(),
        ant.as_str(),
        "hunter2-in-a-tag",
        "correct-horse-battery",
        "secret-summary-note",
    ] {
        assert!(!all.contains(secret), "{secret} reached the store");
    }
}

/// claude-mem has no uniqueness on (session, turn): two prompts with the
/// same turn number both arrive, and a second run adds nothing.
#[test]
fn prompts_sharing_a_turn_number_are_all_imported() {
    let tmp = tempfile::tempdir().unwrap();
    let src = claude_mem_dir(tmp.path());
    {
        let c = Connection::open(src.join("claude-mem.db")).unwrap();
        c.execute(
            "INSERT INTO user_prompts (session_db_id, content_session_id, prompt_number, prompt_text,
                created_at, created_at_epoch, native_prompt_id)
             VALUES (1, 'cc-session-a', 1, 'And check the remember-me cookie',
                '2026-11-30T10:00:30.000Z', 1796032830000, 'native-2')",
            [],
        )
        .unwrap();
    }
    let mut store = Store::open(tmp.path().join("cmr/memory.db")).unwrap();
    let r = import(&mut store, &src, &Options::default()).unwrap();
    assert_eq!(r.tables["user_prompts"].imported, 4, "{r:?}");
    assert_eq!(r.tables["user_prompts"].existing, 0);
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM user_prompts WHERE content_session_id = 'cc-session-a' AND prompt_number = 1"
        ),
        2
    );
    let again = import(&mut store, &src, &Options::default()).unwrap();
    assert_eq!(again.tables["user_prompts"].imported, 0);
    assert_eq!(again.tables["user_prompts"].existing, 4);
    assert_eq!(again.tables["private_prompt_turns"].existing, 1);
    // The new one is in the full-text index.
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM user_prompts_fts WHERE user_prompts_fts MATCH 'remember'"
        ),
        1
    );
}

/// A live WAL source (claude-mem still open, commits only in the -wal
/// file) is copied whole, and the import waits for a cmr writer instead
/// of failing.
#[test]
fn a_live_wal_source_and_a_busy_store() {
    let tmp = tempfile::tempdir().unwrap();
    let src = claude_mem_dir(tmp.path());
    let live = Connection::open(src.join("claude-mem.db")).unwrap();
    let _: String = live
        .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
        .unwrap();
    live.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    live.execute(
        "UPDATE observations SET title = 'Only in the WAL' WHERE id = 4",
        [],
    )
    .unwrap();
    assert!(src.join("claude-mem.db-wal").exists());

    let db = tmp.path().join("cmr/memory.db");
    let mut store = Store::open(&db).unwrap();
    // Another writer (the worker) holds the store's write lock briefly.
    let other = Connection::open(&db).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let holder = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        other.execute_batch("COMMIT").unwrap();
    });
    let r = import(&mut store, &src, &Options::default()).unwrap();
    holder.join().unwrap();
    assert_eq!(r.tables["observations"].imported, 4);
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM observations WHERE title = 'Only in the WAL'"
        ),
        1
    );
    drop(live);
}

/// Two distinct claude-mem prompts with the same turn and the same text
/// ("continue" twice) are two rows, not one counted as "existing". The
/// text fallback only matches rows without a source key.
#[test]
fn identical_prompts_in_one_turn_are_both_imported() {
    let tmp = tempfile::tempdir().unwrap();
    let src = claude_mem_dir(tmp.path());
    {
        let c = Connection::open(src.join("claude-mem.db")).unwrap();
        for (epoch, native) in [
            (1796033500000_i64, "native-c1"),
            (1796033560000, "native-c2"),
        ] {
            c.execute(
                "INSERT INTO user_prompts (session_db_id, content_session_id, prompt_number, prompt_text,
                    created_at, created_at_epoch, native_prompt_id)
                 VALUES (1, 'cc-session-a', 4, 'continue', '2026-11-30T10:11:40.000Z', ?1, ?2)",
                rusqlite::params![epoch, native],
            )
            .unwrap();
        }
    }
    let mut store = Store::open(tmp.path().join("cmr/memory.db")).unwrap();
    let r = import(&mut store, &src, &Options::default()).unwrap();
    assert_eq!(r.tables["user_prompts"].imported, 5, "{r:?}");
    assert_eq!(r.tables["user_prompts"].existing, 0);
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM user_prompts WHERE prompt_number = 4 AND prompt_text = 'continue'"
        ),
        2
    );
    let again = import(&mut store, &src, &Options::default()).unwrap();
    assert_eq!(again.imported_total(), 0, "{again:?}");
    assert_eq!(again.tables["user_prompts"].existing, 5);
}

/// A prompt cmr captured itself (no source key) is still recognised by
/// its turn and text, so the import does not duplicate it.
#[test]
fn a_prompt_cmr_captured_itself_is_matched_by_turn_and_text() {
    let tmp = tempfile::tempdir().unwrap();
    let src = claude_mem_dir(tmp.path());
    let mut store = Store::open(tmp.path().join("cmr/memory.db")).unwrap();
    let r = import(&mut store, &src, &Options::default()).unwrap();
    assert_eq!(r.tables["user_prompts"].imported, 3, "{r:?}");
    // As if cmr's own hooks had captured them: no source key.
    store
        .connection()
        .execute("UPDATE user_prompts SET source_key = NULL", [])
        .unwrap();
    let again = import(&mut store, &src, &Options::default()).unwrap();
    assert_eq!(again.imported_total(), 0, "{again:?}");
    assert_eq!(again.tables["user_prompts"].existing, 3);
    assert_eq!(again.tables["private_prompt_turns"].existing, 1);
}

/// Only content is redacted. A custom pattern that matches a project
/// name, a platform, a status or a type leaves those identifiers alone
/// (so the session stays under its project and a second run matches),
/// while content that matches is still redacted.
#[test]
fn identifiers_are_never_redacted_only_content() {
    let tmp = tempfile::tempdir().unwrap();
    let src = claude_mem_dir(tmp.path());
    {
        let c = Connection::open(src.join("claude-mem.db")).unwrap();
        c.execute(
            "UPDATE observations SET narrative = narrative || ' see ACME-42 in shop' WHERE id = 1",
            [],
        )
        .unwrap();
    }
    let opts = Options {
        privacy: cmr_core::config::PrivacyConfig {
            custom_patterns: vec![cmr_core::config::CustomPattern {
                name: "client".into(),
                regex: r"\b(shop|claude|active|discovery|Edit)\b|ACME-\d+".into(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let mut store = Store::open(tmp.path().join("cmr/memory.db")).unwrap();
    let r = import(&mut store, &src, &opts).unwrap();
    assert!(r.notes.is_empty(), "{:?}", r.notes);
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM sessions WHERE project = 'shop' AND platform_source = 'claude' AND status = 'active'"
        ),
        1
    );
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM observations WHERE project = 'shop' AND type = 'discovery'"
        ),
        1
    );
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM tool_events WHERE project = 'shop' AND tool_name = 'Edit'"
        ),
        1
    );
    for sql in [
        "SELECT COUNT(*) FROM sessions WHERE project LIKE '%<redacted%' OR platform_source LIKE '%<redacted%'",
        "SELECT COUNT(*) FROM observations WHERE project LIKE '%<redacted%' OR type LIKE '%<redacted%'",
        "SELECT COUNT(*) FROM tool_events WHERE project LIKE '%<redacted%' OR tool_name LIKE '%<redacted%'",
    ] {
        assert_eq!(count(&store, sql), 0, "{sql}");
    }
    // Content is still cleaned.
    let narrative: String = store
        .connection()
        .query_row(
            "SELECT narrative FROM observations WHERE narrative LIKE '%see %'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        narrative.ends_with("see <redacted type='client'/> in <redacted type='client'/>"),
        "{narrative}"
    );
    // A second run matches every row and fails on nothing.
    let again = import(&mut store, &src, &opts).unwrap();
    assert_eq!(again.imported_total(), 0, "{again:?}");
}

/// A store imported by an earlier build that also redacted identifiers:
/// a custom pattern that matched the platform or the project left
/// `<redacted type='client'/>` there. A new import finds those rows by keys
/// redaction never touched, restores the identifiers from the source,
/// duplicates nothing and says how many rows it repaired.
#[test]
fn a_reimport_repairs_identifiers_an_earlier_build_redacted() {
    const M: &str = "<redacted type='client'/>";
    // (what the earlier build redacted, rows expected to be repaired)
    let cases: [(&str, usize); 2] = [
        (
            // Platform and project: the session's natural key is gone.
            // Only values the source has: a NULL was never redacted.
            "UPDATE sessions SET platform_source = ?1, project = ?1,
                 cwd = CASE WHEN cwd IS NULL THEN NULL ELSE ?1 END;
             UPDATE observations SET project = ?1, type = ?1;
             UPDATE summaries SET project = ?1;
             UPDATE tool_events SET project = ?1, tool_name = ?1, cwd = ?1;",
            2 + 4 + 1 + 1,
        ),
        (
            // Project only: the import ran, but records stayed out of reach.
            "UPDATE sessions SET project = ?1;
             UPDATE observations SET project = ?1;",
            2 + 4,
        ),
    ];
    for (damage, expected) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let src = claude_mem_dir(tmp.path());
        let mut store = Store::open(tmp.path().join("cmr/memory.db")).unwrap();
        import(&mut store, &src, &Options::default()).unwrap();
        let tables = ["sessions", "observations", "summaries", "tool_events"];
        let before: Vec<i64> = tables
            .iter()
            .map(|t| count(&store, &format!("SELECT COUNT(*) FROM {t}")))
            .collect();
        for stmt in damage.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            store.connection().execute(stmt, [M]).unwrap();
        }
        assert!(
            count(
                &store,
                "SELECT COUNT(*) FROM sessions WHERE project LIKE '%<redacted%'"
            ) > 0
        );

        let r = import(&mut store, &src, &Options::default()).unwrap();
        assert_eq!(r.repaired, expected, "{damage}: {r:?}");
        assert_eq!(r.imported_total(), 0, "{damage}: {r:?}");
        let after: Vec<i64> = tables
            .iter()
            .map(|t| count(&store, &format!("SELECT COUNT(*) FROM {t}")))
            .collect();
        assert_eq!(after, before, "{damage}: nothing duplicated");
        for sql in [
            "SELECT COUNT(*) FROM sessions WHERE project LIKE '%<redacted%' OR platform_source LIKE '%<redacted%' OR cwd LIKE '%<redacted%'",
            "SELECT COUNT(*) FROM observations WHERE project LIKE '%<redacted%' OR type LIKE '%<redacted%'",
            "SELECT COUNT(*) FROM summaries WHERE project LIKE '%<redacted%'",
            "SELECT COUNT(*) FROM tool_events WHERE project LIKE '%<redacted%' OR tool_name LIKE '%<redacted%' OR cwd LIKE '%<redacted%'",
        ] {
            assert_eq!(count(&store, sql), 0, "{damage}: {sql}");
        }
        assert_eq!(
            count(
                &store,
                "SELECT COUNT(*) FROM sessions WHERE content_session_id = 'cc-session-a'
                   AND platform_source = 'claude' AND project = 'shop'"
            ),
            1
        );
        assert_eq!(
            count(
                &store,
                "SELECT COUNT(*) FROM observations WHERE project = 'shop' AND type = 'discovery'"
            ),
            1
        );
        assert_eq!(
            count(
                &store,
                "SELECT COUNT(*) FROM tool_events WHERE project = 'shop' AND tool_name = 'Edit' AND cwd = '/work/shop'"
            ),
            1
        );
        // Repaired once; a further run finds nothing to repair or add.
        let again = import(&mut store, &src, &Options::default()).unwrap();
        assert_eq!(again.repaired, 0, "{again:?}");
        assert_eq!(again.imported_total(), 0, "{again:?}");
    }
}

/// A prompt cmr captured itself (no source key) absorbs at most one
/// claude-mem prompt. With "continue" captured once at turn 4 and two
/// "continue" prompts at turn 4 in claude-mem, the first is matched and
/// the second is imported; a further run adds nothing.
#[test]
fn a_captured_prompt_absorbs_only_one_source_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let src = claude_mem_dir(tmp.path());
    {
        let c = Connection::open(src.join("claude-mem.db")).unwrap();
        for (epoch, native) in [
            (1796033500000_i64, "native-c1"),
            (1796033560000, "native-c2"),
        ] {
            c.execute(
                "INSERT INTO user_prompts (session_db_id, content_session_id, prompt_number, prompt_text,
                    created_at, created_at_epoch, native_prompt_id)
                 VALUES (1, 'cc-session-a', 4, 'continue', '2026-11-30T10:11:40.000Z', ?1, ?2)",
                rusqlite::params![epoch, native],
            )
            .unwrap();
        }
    }
    let mut store = Store::open(tmp.path().join("cmr/memory.db")).unwrap();
    import(&mut store, &src, &Options::default()).unwrap();
    // As if cmr's hooks had captured "continue" at turn 4 themselves, once.
    store
        .connection()
        .execute_batch(
            "DELETE FROM user_prompts WHERE prompt_number = 4 AND prompt_text = 'continue';
             INSERT INTO user_prompts (session_id, content_session_id, prompt_number, prompt_text,
                 is_private, created_at_epoch)
             SELECT id, content_session_id, 4, 'continue', 0, 1796033500000
               FROM sessions WHERE content_session_id = 'cc-session-a';",
        )
        .unwrap();
    let continues =
        "SELECT COUNT(*) FROM user_prompts WHERE prompt_number = 4 AND prompt_text = 'continue'";
    assert_eq!(count(&store, continues), 1);

    let r = import(&mut store, &src, &Options::default()).unwrap();
    assert_eq!(r.tables["user_prompts"].imported, 1, "{r:?}");
    assert_eq!(r.tables["user_prompts"].existing, 4, "{r:?}");
    assert_eq!(count(&store, continues), 2);
    // The captured row keeps its place in the one-per-turn rule.
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM user_prompts WHERE prompt_number = 4 AND source_key IS NULL"
        ),
        1
    );

    let again = import(&mut store, &src, &Options::default()).unwrap();
    assert_eq!(again.imported_total(), 0, "{again:?}");
    assert_eq!(again.tables["user_prompts"].existing, 5);
    assert_eq!(count(&store, continues), 2);
}
