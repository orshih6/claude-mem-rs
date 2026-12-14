//! The CLI for people, on a data directory filled by the scripted session:
//! status, search, show, timeline, sessions, export, config get/set,
//! models, worker logs, and delete (rows, FTS entries and vectors).

mod common;

use common::Env;
use serde_json::Value;

fn out(env: &Env, args: &[&str]) -> String {
    let o = env.run(args);
    assert!(
        o.status.success(),
        "cmr {args:?} failed: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap()
}

fn fails(env: &Env, args: &[&str]) -> String {
    let o = env.run(args);
    assert!(!o.status.success(), "cmr {args:?} should fail");
    String::from_utf8(o.stderr).unwrap()
}

fn obs_id(env: &Env, title: &str) -> i64 {
    env.db()
        .query_row(
            "SELECT id FROM observations WHERE title = ?1",
            [title],
            |r| r.get(0),
        )
        .unwrap()
}

fn fts_hits(env: &Env, table: &str, word: &str) -> i64 {
    env.count(&format!(
        "SELECT COUNT(*) FROM {table} WHERE {table} MATCH '\"{word}\"'"
    ))
}

fn integrity(env: &Env) {
    let db = env.db();
    for t in ["observations_fts", "summaries_fts", "user_prompts_fts"] {
        db.execute(
            &format!("INSERT INTO {t} ({t}) VALUES ('integrity-check')"),
            [],
        )
        .unwrap();
    }
}

#[test]
fn reading_commands_with_no_model() {
    let env = common::filled("off");
    let edit = obs_id(&env, "Edited src/login.rs");

    let s = out(&env, &["status"]);
    assert!(
        s.contains("memory: 1 session(s), 4 observation(s), 1 summary(ies), 1 prompt(s)"),
        "{s}"
    );
    assert!(s.contains("this project: shop (4 observation(s))"), "{s}");
    assert!(s.contains("search: keyword only"), "{s}");
    assert!(s.contains("worker: not running"), "{s}");

    // Keyword search works with nothing downloaded.
    let s = out(&env, &["search", "login", "timeout"]);
    assert!(s.starts_with("Found "), "{s}");
    assert!(s.contains("#S1"), "{s}");
    let s = out(&env, &["search", "edited", "--obs-type", "change"]);
    assert!(s.contains(&format!("| #{edit} |")), "{s}");
    let s = out(&env, &["search", "--type", "prompts"]);
    assert!(
        s.contains("(0 obs, 0 sessions, 1 prompts)"),
        "filters alone: {s}"
    );
    assert!(fails(&env, &["search", "x", "--order", "sideways"]).contains("orderBy"));

    let s = out(&env, &["show", &edit.to_string()]);
    assert!(
        s.contains(&format!("#{edit} — Edited src/login.rs (shop)")),
        "{s}"
    );
    let s = out(&env, &["show", "S1"]);
    assert!(
        s.contains("Request: Fix the login timeout bug in src/login.rs"),
        "{s}"
    );
    let v: Value = serde_json::from_str(&out(&env, &["show", "P1", "--json"])).unwrap();
    assert_eq!(
        v["prompt_text"],
        "Fix the login timeout bug in src/login.rs"
    );
    assert!(fails(&env, &["show", "999"]).contains("no such record"));

    let s = out(
        &env,
        &[
            "timeline",
            &edit.to_string(),
            "--before",
            "1",
            "--after",
            "1",
        ],
    );
    assert!(s.contains("<- **ANCHOR**"), "{s}");

    let s = out(&env, &["sessions"]);
    assert!(s.contains("\tshop\tcompleted\t4\t"), "{s}");
    let s = out(&env, &["sessions", "--project", "other"]);
    assert_eq!(s.trim(), "no sessions");

    // Export: one JSON document, written 0600.
    let file = env.tmp.path().join("export.json");
    out(&env, &["export", "--out", file.to_str().unwrap()]);
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(v["format"], "cmr-export");
    assert_eq!(v["observations"].as_array().unwrap().len(), 4);
    assert_eq!(v["summaries"].as_array().unwrap().len(), 1);
    assert_eq!(v["prompts"].as_array().unwrap().len(), 1);
    assert_eq!(v["sessions"].as_array().unwrap().len(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let v: Value = serde_json::from_str(&out(&env, &["export", "--project", "other"])).unwrap();
    assert!(v["observations"].as_array().unwrap().is_empty());

    let s = out(&env, &["models", "list"]);
    assert!(
        s.contains("all-MiniLM-L6-v2\tembedder\tApache-2.0\tnot fetched"),
        "{s}"
    );
    assert!(
        s.contains("ms-marco-MiniLM-L6-v2\treranker\tApache-2.0\tnot fetched"),
        "{s}"
    );
    let s = out(&env, &["worker", "logs", "-n", "5"]);
    assert!(s.contains("worker["), "{s}");
    let s = out(&env, &["doctor"]);
    assert!(s.contains("search: keyword only"), "{s}");
}

#[test]
fn config_get_and_set() {
    let env = common::filled("off");
    assert_eq!(
        out(&env, &["config", "get", "search.recency_days"]).trim(),
        "90"
    );
    assert_eq!(
        out(&env, &["config", "get", "search.embedder"]).trim(),
        "off"
    );
    out(&env, &["config", "set", "search.recency_days", "30"]);
    assert_eq!(
        out(&env, &["config", "get", "search.recency_days"]).trim(),
        "30"
    );
    // A string value needs no quotes; lists are TOML.
    out(&env, &["config", "set", "search.embedder", "auto"]);
    out(
        &env,
        &[
            "config",
            "set",
            "capture.skip_tools",
            "[\"Read\", \"Grep\"]",
        ],
    );
    assert!(out(&env, &["config", "get", "capture.skip_tools"]).contains("Grep"));
    // The existing file keeps its other settings.
    let text = std::fs::read_to_string(env.data.join("config.toml")).unwrap();
    assert!(text.contains("raw_tool_events = true"), "{text}");
    // An invalid result is refused and nothing is written.
    let before = std::fs::read_to_string(env.data.join("config.toml")).unwrap();
    assert!(fails(&env, &["config", "set", "provider.chain", "[\"nope\"]"]).contains("not saved"));
    assert!(
        fails(&env, &["config", "set", "search.recency_days", "\"soon\""]).contains("not saved")
    );
    assert!(fails(&env, &["config", "set", "search.no_such_key", "1"]).contains("not saved"));
    assert_eq!(
        before,
        std::fs::read_to_string(env.data.join("config.toml")).unwrap()
    );
    assert!(fails(&env, &["config", "get", "search.nothing"]).contains("no setting"));
}

/// Deletes remove the rows, their FTS entries and their vectors.
#[test]
fn delete_removes_rows_fts_entries_and_vectors() {
    let env = common::filled("fake");
    let vectors = |kind: &str| {
        env.count(&format!(
            "SELECT COUNT(*) FROM embeddings WHERE doc_kind = '{kind}'"
        ))
    };
    assert_eq!(vectors("observation"), 4);
    assert_eq!(vectors("summary"), 1);
    assert_eq!(vectors("prompt"), 1);
    let s = out(&env, &["status"]);
    assert!(
        s.contains("search: hybrid with the fake test embedder; 6 vector(s), 0 waiting"),
        "{s}"
    );

    // One observation.
    let edit = obs_id(&env, "Edited src/login.rs");
    assert_eq!(fts_hits(&env, "observations_fts", "Edited"), 1);
    let s = out(&env, &["delete", "observation", &edit.to_string()]);
    assert!(
        s.contains("1 observation(s)") && s.contains("1 vector(s)"),
        "{s}"
    );
    assert_eq!(
        env.count(&format!(
            "SELECT COUNT(*) FROM observations WHERE id = {edit}"
        )),
        0
    );
    assert_eq!(fts_hits(&env, "observations_fts", "Edited"), 0);
    assert_eq!(vectors("observation"), 3);
    assert_eq!(
        env.count(&format!(
            "SELECT COUNT(*) FROM observation_files WHERE observation_id = {edit}"
        )),
        0
    );
    // Searching no longer finds it.
    assert!(!out(&env, &["search", "edited"]).contains(&format!("#{edit} ")));
    assert!(fails(&env, &["delete", "observation", &edit.to_string()]).contains("nothing matched"));
    integrity(&env);

    // The session (by Claude Code's id): summary, prompt, tool events,
    // observations, their FTS entries and vectors, and kv marks.
    assert!(env.count("SELECT COUNT(*) FROM tool_events") > 0);
    // A PreToolUse that shows the file's history leaves a dedup mark.
    env.hook_fixture("03-pre-read.json", "sess-1");
    assert!(env.count("SELECT COUNT(*) FROM kv WHERE key LIKE 'filectx:sess-1:%'") > 0);
    let s = out(&env, &["delete", "session", "sess-1"]);
    assert!(
        s.contains("1 session(s), 3 observation(s), 1 summary(ies), 1 prompt(s)"),
        "{s}"
    );
    for t in [
        "sessions",
        "observations",
        "summaries",
        "user_prompts",
        "tool_events",
        "embeddings",
        "observation_files",
        "pending_work",
    ] {
        assert_eq!(env.count(&format!("SELECT COUNT(*) FROM {t}")), 0, "{t}");
    }
    assert_eq!(
        env.count("SELECT COUNT(*) FROM kv WHERE key LIKE 'filectx:sess-1:%'"),
        0
    );
    assert_eq!(fts_hits(&env, "observations_fts", "login"), 0);
    assert_eq!(fts_hits(&env, "summaries_fts", "login"), 0);
    assert_eq!(fts_hits(&env, "user_prompts_fts", "login"), 0);
    integrity(&env);
}

#[test]
fn delete_a_project_and_everything() {
    let env = common::filled("fake");
    // A second project's session, so a project delete has something to keep.
    let other = env.tmp.path().join("work").join("cafe");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    let start = format!(
        r#"{{"session_id":"s-cafe","cwd":"{}","hook_event_name":"UserPromptSubmit","prompt":"Brew the espresso config"}}"#,
        other.display()
    );
    env.hook_raw("UserPromptSubmit", &start);
    assert_eq!(env.count("SELECT COUNT(*) FROM sessions"), 2);

    assert!(fails(&env, &["delete", "project", "shop"]).contains("--yes"));
    let s = out(&env, &["delete", "project", "shop", "--yes"]);
    assert!(
        s.contains("1 session(s), 4 observation(s), 1 summary(ies), 1 prompt(s)"),
        "{s}"
    );
    assert!(s.contains("database compacted"), "{s}");
    assert_eq!(
        env.count("SELECT COUNT(*) FROM sessions WHERE project = 'shop'"),
        0
    );
    assert_eq!(env.count("SELECT COUNT(*) FROM observations"), 0);
    assert_eq!(
        env.count("SELECT COUNT(*) FROM embeddings WHERE doc_kind != 'prompt'"),
        0
    );
    assert_eq!(fts_hits(&env, "observations_fts", "login"), 0);
    // The other project stays.
    assert_eq!(
        env.count("SELECT COUNT(*) FROM sessions WHERE project = 'cafe'"),
        1
    );
    assert_eq!(fts_hits(&env, "user_prompts_fts", "espresso"), 1);
    integrity(&env);

    assert!(fails(&env, &["delete", "all"]).contains("--yes"));
    out(&env, &["delete", "all", "--yes"]);
    for t in [
        "sessions",
        "observations",
        "summaries",
        "user_prompts",
        "embeddings",
        "kv",
        "legacy_rows",
    ] {
        assert_eq!(env.count(&format!("SELECT COUNT(*) FROM {t}")), 0, "{t}");
    }
    integrity(&env);
    // Deleted text is gone from the files too (secure_delete, VACUUM and a
    // WAL checkpoint).
    let db = std::fs::read(env.data.join("memory.db")).unwrap();
    let wal = std::fs::read(env.data.join("memory.db-wal")).unwrap_or_default();
    for needle in ["Edited src/login.rs", "Brew the espresso config"] {
        for bytes in [&db, &wal] {
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle.as_bytes()),
                "{needle} is still in the file"
            );
        }
    }
    // The database still works.
    assert!(out(&env, &["search", "login"]).starts_with("No results"));
}
