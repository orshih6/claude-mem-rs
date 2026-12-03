//! The scripted session of step 2's "done" criteria, through the real
//! binary: session start, a prompt, several tool uses, stop, session end,
//! then a second session start that must inject what was stored. Run once
//! with the no-LLM provider and once with a stub OpenAI-compatible server.

mod common;

use std::time::Duration;

use common::{none_config, stub_config, Env, StubServer};

const FIXTURES: &[&str] = &[
    "01-session-start.json",
    "02-user-prompt.json",
    "03-pre-read.json",
    "04-post-read.json",
    "05-post-bash-fail.json",
    "06-post-edit.json",
    "07-post-bash-ok.json",
    "08-post-todo.json",
    "09-stop.json",
    "10-session-end.json",
];

/// Runs the first session and waits for the worker (started by the hooks)
/// to finish the queue.
fn first_session(env: &Env) {
    for f in FIXTURES {
        let out = env.hook_fixture(f, "sess-1");
        if *f == "01-session-start.json" {
            let ctx = out["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap();
            assert!(ctx.contains("No previous sessions found."), "{ctx}");
            assert_eq!(out["hookSpecificOutput"]["hookEventName"], "SessionStart");
        } else {
            // Every other event answers with claude-mem's empty envelope.
            assert_eq!(out, serde_json::json!({}), "{f}");
        }
    }
    env.wait_for(30, "the queue to drain and a summary", || {
        env.open_items() == 0 && env.count("SELECT COUNT(*) FROM summaries") >= 1
    });
}

fn check_privacy(env: &Env) {
    // The <private> part of the prompt never reached the database.
    let prompt: String = env
        .db()
        .query_row("SELECT prompt_text FROM user_prompts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(prompt, "Fix the login timeout bug in src/login.rs");
    let db_bytes = std::fs::read(env.data.join("memory.db")).unwrap();
    let wal = std::fs::read(env.data.join("memory.db-wal")).unwrap_or_default();
    for secret in ["hunter2hunter2", "AKIAABCDEFGHIJKLMNOP"] {
        for bytes in [&db_bytes, &wal] {
            assert!(
                !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
                "{secret} was stored"
            );
        }
    }
}

fn second_session(env: &Env) -> String {
    let out = env.hook_fixture("01-session-start.json", "sess-2");
    let ctx = out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(ctx.starts_with("# Memory for shop (cmr)"), "{ctx}");
    assert!(out["systemMessage"]
        .as_str()
        .unwrap()
        .contains("memories for shop"));
    ctx
}

#[test]
fn scripted_session_with_the_none_provider() {
    let env = Env::new(&none_config());
    first_session(&env);
    check_privacy(&env);

    // Read, failed Bash, Edit, Bash; TodoWrite is skipped.
    let titles: Vec<String> = env
        .db()
        .prepare("SELECT title FROM observations ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        titles,
        vec![
            "Read src/login.rs",
            "Ran cargo test login (failed)",
            "Edited src/login.rs",
            "Ran cargo test login"
        ]
    );
    assert_eq!(
        env.count("SELECT COUNT(*) FROM observations WHERE generated_by = 'none'"),
        4
    );
    // One summary: SessionEnd does not add a second one.
    assert_eq!(env.count("SELECT COUNT(*) FROM summaries"), 1);
    assert_eq!(
        env.count("SELECT COUNT(*) FROM sessions WHERE status = 'completed'"),
        1
    );
    // Files are indexed for file context.
    assert!(env.count("SELECT COUNT(*) FROM observation_files WHERE kind = 'modified'") >= 1);

    let ctx = second_session(&env);
    assert!(ctx.contains("✓ Edited src/login.rs"), "{ctx}");
    assert!(ctx.contains("○ Ran cargo test login (failed)"), "{ctx}");
    assert!(
        ctx.contains("S1 Fix the login timeout bug in src/login.rs"),
        "{ctx}"
    );
    assert!(ctx.contains("**Completed**: Edited src/login.rs"), "{ctx}");
    assert!(
        ctx.contains("**Notes**: The login timeout was 5 seconds"),
        "{ctx}"
    );

    // PreToolUse on the edited file shows its history once per session.
    let pre = env.hook_fixture("03-pre-read.json", "sess-2");
    let text = pre["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert_eq!(pre["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert!(text.contains("has prior observations"), "{text}");
    assert!(text.contains("Edited src/login.rs"), "{text}");
    assert_eq!(
        env.hook_fixture("03-pre-read.json", "sess-2"),
        serde_json::json!({})
    );

    // `cmr context` prints the same thing.
    let out = env.run(&["context"]);
    assert!(String::from_utf8(out.stdout)
        .unwrap()
        .contains("Edited src/login.rs"));
    assert!(env.run(&["worker", "stop"]).status.success());
}

#[test]
fn scripted_session_with_a_stub_model() {
    let stub = StubServer::start(Duration::ZERO, 200);
    let env = Env::new(&stub_config(&stub.base_url, 2));
    first_session(&env);
    check_privacy(&env);

    // The two Bash runs give the same title and narrative: stored once,
    // counted twice (claude-mem's content-hash dedup).
    assert_eq!(
        env.count("SELECT COUNT(*) FROM observations WHERE generated_by = 'stub:stub-model'"),
        3
    );
    assert_eq!(
        env.count("SELECT SUM(occurrence_count) FROM observations"),
        4
    );
    assert_eq!(
        env.count("SELECT COUNT(*) FROM summaries WHERE generated_by = 'stub:stub-model'"),
        1
    );
    // Nothing secret was sent to the model either.
    for p in stub.prompts.lock().unwrap().iter() {
        assert!(!p.contains("hunter2hunter2") && !p.contains("AKIAABCDEFGHIJKLMNOP"));
    }
    // The prompts carried the user's request (private part removed).
    assert!(stub
        .prompts
        .lock()
        .unwrap()
        .iter()
        .any(|p| p
            .contains("<user_request>Fix the login timeout bug in src/login.rs</user_request>")));

    let ctx = second_session(&env);
    assert!(ctx.contains("○ Stub saw Edit"), "{ctx}");
    assert!(ctx.contains("S1 Fix the login timeout"), "{ctx}");
    assert!(
        ctx.contains("**Learned**: The timeout was 5 seconds"),
        "{ctx}"
    );
    assert!(
        ctx.contains("**Completed**: Raised the login timeout to 30 seconds"),
        "{ctx}"
    );
    assert!(env.run(&["worker", "stop"]).status.success());
}
