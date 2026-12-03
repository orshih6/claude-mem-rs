//! Hook envelopes and the "never block, never break" rules, through the
//! real binary.
//!
//! Parity: the expected envelopes are claude-mem's, read from its source
//! (`src/cli/hook-command.ts` buildNoOpResult and
//! `src/cli/adapters/claude-code.ts` formatOutput): `{}` for every event,
//! and `{"hookSpecificOutput":{"hookEventName":"SessionStart",
//! "additionalContext":""}}` for SessionStart. They were not recorded with
//! rust-anything; see DESIGN.md 6.

mod common;

use common::{none_config, Env};
use serde_json::json;

const EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
    "SubagentStop",
    "SessionEnd",
];

fn noop(event: &str) -> serde_json::Value {
    if event == "SessionStart" {
        json!({"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": ""}})
    } else {
        json!({})
    }
}

#[test]
fn bad_input_gives_the_noop_envelope_and_exit_0() {
    let env = Env::new(&none_config());
    for event in EVENTS {
        for stdin in ["", "not json", "{", "[]", "{}"] {
            let out = env.hook_raw(event, stdin);
            if *event == "SessionStart" && stdin == "{}" {
                // A SessionStart with no session id still gets context.
                assert_eq!(out["hookSpecificOutput"]["hookEventName"], "SessionStart");
                continue;
            }
            assert_eq!(out, noop(event), "{event} with {stdin:?}");
        }
    }
    // Unknown events and agents are no-ops too.
    assert_eq!(env.hook_raw("Bogus", "{}"), json!({}));
    let out = env
        .cmd()
        .args(["hook", "some-agent", "Stop"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "{}");
}

#[test]
fn resume_keeps_its_context() {
    let env = Env::new(&none_config());
    let input = json!({"session_id": "s", "cwd": env.project, "source": "resume"}).to_string();
    assert_eq!(env.hook_raw("SessionStart", &input), noop("SessionStart"));
}

#[test]
fn internal_runs_are_never_recorded() {
    let env = Env::new(&none_config());
    let input = json!({"session_id": "s", "cwd": env.project, "prompt": "hello"}).to_string();
    let mut child = env
        .cmd()
        .env("CMR_INTERNAL", "1")
        .args(["hook", "claude-code", "UserPromptSubmit"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "{}");
    assert!(!env.data.join("memory.db").exists());
}

#[test]
fn excluded_projects_and_private_turns_are_not_captured() {
    let env = Env::new("[provider]\nchain = [\"none\"]\n[capture]\nexcluded_projects = [\"sho*\"]\n[worker]\nautostart = false\n");
    let p = json!({"session_id": "s", "cwd": env.project, "prompt": "hello"}).to_string();
    env.hook_raw("UserPromptSubmit", &p);
    let t = json!({"session_id": "s", "cwd": env.project, "tool_name": "Bash", "tool_input": {"command": "ls"}, "tool_response": {"stdout": "a"}, "tool_use_id": "t1"}).to_string();
    env.hook_raw("PostToolUse", &t);
    assert!(!env.data.join("memory.db").exists());

    let env = Env::new("[provider]\nchain = [\"none\"]\n[worker]\nautostart = false\n");
    let p =
        json!({"session_id": "s", "cwd": env.project, "prompt": "<private>all of it</private>"})
            .to_string();
    env.hook_raw("UserPromptSubmit", &p);
    let t = json!({"session_id": "s", "cwd": env.project, "tool_name": "Bash", "tool_input": {"command": "ls"}, "tool_response": {"stdout": "a"}, "tool_use_id": "t1"}).to_string();
    env.hook_raw("PostToolUse", &t);
    env.hook_raw(
        "Stop",
        &json!({"session_id": "s", "cwd": env.project, "last_assistant_message": "x"}).to_string(),
    );
    assert_eq!(
        env.count("SELECT COUNT(*) FROM user_prompts WHERE is_private = 1 AND prompt_text IS NULL"),
        1
    );
    assert_eq!(env.count("SELECT COUNT(*) FROM pending_work"), 0);
}

#[test]
fn duplicate_tool_use_is_queued_once_and_own_tools_are_skipped() {
    let env = Env::new("[provider]\nchain = [\"none\"]\n[worker]\nautostart = false\n");
    let t = json!({"session_id": "s", "cwd": env.project, "tool_name": "Bash", "tool_input": {"command": "ls"}, "tool_response": {"stdout": "a"}, "tool_use_id": "t1"}).to_string();
    env.hook_raw("PostToolUse", &t);
    env.hook_raw("PostToolUse", &t);
    let own = json!({"session_id": "s", "cwd": env.project, "tool_name": "mcp__plugin_cmr_cmr__search", "tool_input": {"query": "x"}, "tool_response": {}, "tool_use_id": "t2"}).to_string();
    env.hook_raw("PostToolUse", &own);
    assert_eq!(env.count("SELECT COUNT(*) FROM pending_work"), 1);
}

#[test]
fn a_full_queue_drops_new_events() {
    let env = Env::new(
        "[provider]\nchain = [\"none\"]\n[queue]\nmax_pending = 2\n[worker]\nautostart = false\n",
    );
    for n in 0..4 {
        let t = json!({"session_id": "s", "cwd": env.project, "tool_name": "Bash", "tool_input": {"command": format!("ls {n}")}, "tool_response": {}, "tool_use_id": format!("t{n}")}).to_string();
        assert_eq!(env.hook_raw("PostToolUse", &t), json!({}));
    }
    assert_eq!(env.count("SELECT COUNT(*) FROM pending_work"), 2);
}

#[test]
fn hooks_are_fast() {
    let env = Env::new("[provider]\nchain = [\"none\"]\n[worker]\nautostart = false\n");
    let t = json!({"session_id": "s", "cwd": env.project, "tool_name": "Bash", "tool_input": {"command": "ls"}, "tool_response": {}, "tool_use_id": "t0"}).to_string();
    env.hook_raw("PostToolUse", &t); // creates and migrates the database
    let start = std::time::Instant::now();
    for n in 1..=10 {
        let t = t.replace("\"t0\"", &format!("\"t{n}\""));
        env.hook_raw("PostToolUse", &t);
    }
    let per_hook = start.elapsed() / 10;
    // Generous bound for debug builds on a busy CI machine.
    assert!(
        per_hook < std::time::Duration::from_millis(500),
        "{per_hook:?}"
    );
}

/// Runs a hook and checks the "never block" rule: exit 0, one valid JSON
/// line (checked by `hook_raw`), well within the deadline.
fn hook_within_deadline(env: &Env, event: &str, stdin: &str) -> serde_json::Value {
    let start = std::time::Instant::now();
    let out = env.hook_raw(event, stdin);
    let took = start.elapsed();
    // HOOK_DEADLINE is 10 s; allow for a slow debug build.
    assert!(
        took < std::time::Duration::from_secs(12),
        "{event} took {took:?}"
    );
    out
}

/// A locked database (another process holds the write lock) makes the hook
/// give up quietly: exit 0, the no-op envelope, within the deadline.
#[test]
fn a_locked_database_never_blocks_a_hook() {
    let env = Env::new("[provider]\nchain = [\"none\"]\n[worker]\nautostart = false\n");
    let cwd = env.project.display().to_string();
    let tool = |id: &str| {
        json!({"session_id": "locked", "cwd": cwd, "tool_name": "Bash",
               "tool_input": {"command": "ls"}, "tool_response": {}, "tool_use_id": id})
        .to_string()
    };
    env.hook_raw("PostToolUse", &tool("t0")); // creates the database
    let before = env.count("SELECT COUNT(*) FROM pending_work");

    let lock = env.db();
    lock.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let prompt = json!({"session_id": "locked", "cwd": cwd, "prompt": "hello"}).to_string();
    for (event, stdin) in [
        ("PostToolUse", tool("t1")),
        ("UserPromptSubmit", prompt.clone()),
        (
            "Stop",
            json!({"session_id": "locked", "cwd": cwd}).to_string(),
        ),
    ] {
        let out = hook_within_deadline(&env, event, &stdin);
        assert_eq!(out, noop(event), "{event} under a lock");
    }
    lock.execute_batch("ROLLBACK").unwrap();
    drop(lock);
    // Nothing was half-written while the lock was held.
    assert_eq!(env.count("SELECT COUNT(*) FROM pending_work"), before);
}

/// A remote worker that accepts the connection and never answers: the hook
/// still answers within its deadline with the no-op envelope, exit 0.
#[test]
fn a_silent_remote_worker_never_blocks_a_hook() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let held = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    {
        let held = held.clone();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                // Keep the socket open, read nothing, write nothing.
                held.lock().unwrap().push(s);
            }
        });
    }
    let mut env = Env::new(&format!(
        "[provider]\nchain = [\"none\"]\n[worker]\nurl = \"http://127.0.0.1:{port}\"\ntoken_env = \"CMR_SERVER_TOKEN\"\n"
    ));
    env.extra_env
        .push(("CMR_SERVER_TOKEN".into(), "a-token-of-sixteen-chars".into()));
    let cwd = env.project.display().to_string();
    for (event, stdin) in [
        (
            "SessionStart",
            json!({"session_id": "r", "cwd": cwd, "source": "startup"}).to_string(),
        ),
        (
            "PostToolUse",
            json!({"session_id": "r", "cwd": cwd, "tool_name": "Bash",
                   "tool_input": {"command": "ls"}, "tool_response": {}, "tool_use_id": "t1"})
            .to_string(),
        ),
    ] {
        let out = hook_within_deadline(&env, event, &stdin);
        assert_eq!(out, noop(event), "{event} against a silent server");
    }
    assert!(
        !held.lock().unwrap().is_empty(),
        "the hook never connected to the stub"
    );
    // The laptop stored nothing of its own.
    assert!(!env.data.join("memory.db").exists());
}
