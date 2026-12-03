//! Remote mode: a laptop's hooks and MCP server use a shared worker
//! (`worker.url`), as with the Docker image. Here the "server" is a worker
//! on loopback in its own data directory, and the "laptop" has no store.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;

use common::*;
use serde_json::{json, Value};

/// The server: no model, and no redaction of its own, so the test can see
/// that the laptop redacted before sending.
fn server() -> Env {
    let env = Env::new(
        "[provider]\nchain = [\"none\"]\n[privacy]\nredact = false\n[worker]\nidle_exit_secs = 60\n",
    );
    let out = env.run(&["worker", "start"]);
    assert!(out.status.success(), "{out:?}");
    env.wait_for(10, "worker.json", || env.worker_port().is_some());
    env
}

fn laptop_env(server: &Env, extra: &str) -> Env {
    let port = server.worker_port().unwrap();
    let mut env = Env::new(&format!(
        "[provider]\nchain = [\"none\"]\n[worker]\nurl = \"http://127.0.0.1:{port}\"\ntoken_env = \"CMR_SERVER_TOKEN\"\n{extra}"
    ));
    env.extra_env
        .push(("CMR_SERVER_TOKEN".into(), server.token()));
    env
}

fn mcp_call(env: &Env, name: &str, args: Value) -> String {
    let mut child = env
        .cmd()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut send = |v: Value| {
        writeln!(stdin, "{v}").unwrap();
        stdin.flush().unwrap();
    };
    send(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
    );
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    assert!(line.contains("\"serverInfo\""), "{line}");
    send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    send(
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": name, "arguments": args}}),
    );
    line.clear();
    out.read_line(&mut line).unwrap();
    drop(stdin);
    let _ = child.wait();
    let v: Value = serde_json::from_str(&line).unwrap();
    v["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{line}"))
        .to_string()
}

#[test]
fn hooks_and_mcp_reach_the_server_and_nothing_stays_on_the_laptop() {
    let server = server();
    let laptop = laptop_env(&server, "");

    // The scripted session, through the laptop's hooks.
    for f in FIXTURES {
        let out = laptop.hook_fixture(f, "remote-1");
        if *f == "01-session-start.json" {
            assert_eq!(out["hookSpecificOutput"]["hookEventName"], "SessionStart");
        } else {
            assert_eq!(out, json!({}), "{f}");
        }
    }
    server.wait_for(30, "the server to store the session", || {
        server.open_items() == 0 && server.count("SELECT COUNT(*) FROM summaries") >= 1
    });
    assert!(server.count("SELECT COUNT(*) FROM observations") >= 3);
    // The project is named on the laptop (its checkout), not on the server.
    assert_eq!(
        server.count("SELECT COUNT(*) FROM sessions WHERE project = 'shop'"),
        1
    );
    // The laptop keeps no memory of its own.
    assert!(!laptop.data.join("memory.db").exists());

    // A secret typed in a prompt is redacted on the laptop (the server has
    // redaction off).
    let secret = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let stdin = json!({
        "hook_event_name": "UserPromptSubmit",
        "session_id": "remote-2",
        "cwd": laptop.project.display().to_string(),
        "prompt": format!("use the token {secret} for the deploy <private>and this</private>")
    })
    .to_string();
    laptop.hook_raw("UserPromptSubmit", &stdin);
    let stored: String = server
        .db()
        .query_row(
            "SELECT p.prompt_text FROM user_prompts p JOIN sessions s ON s.id = p.session_id WHERE s.content_session_id = 'remote-2'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!stored.contains(secret), "{stored}");
    assert!(stored.contains("<redacted"), "{stored}");
    assert!(!stored.contains("and this"), "{stored}");

    // A new session on the laptop starts with the server's memory.
    let stdin = json!({
        "hook_event_name": "SessionStart", "session_id": "remote-3", "source": "startup",
        "cwd": laptop.project.display().to_string()
    })
    .to_string();
    let out = laptop.hook_raw("SessionStart", &stdin);
    let ctx = out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(ctx.contains("shop"), "{ctx}");

    // PreToolUse file context uses the laptop's file sizes.
    let stdin = json!({
        "hook_event_name": "PreToolUse", "session_id": "remote-4", "tool_name": "Read",
        "cwd": laptop.project.display().to_string(),
        "tool_input": {"file_path": laptop.project.join("src/login.rs").display().to_string()}
    })
    .to_string();
    let out = laptop.hook_raw("PreToolUse", &stdin);
    assert_eq!(
        out["hookSpecificOutput"]["hookEventName"], "PreToolUse",
        "{out}"
    );

    // MCP through the laptop: searches the server's memory, in the laptop's
    // project.
    let text = mcp_call(&laptop, "search", json!({"query": "login"}));
    assert!(text.contains("Found"), "{text}");
    let saved = mcp_call(
        &laptop,
        "save_memory",
        json!({"text": "Deploys need DB_PASSWORD=hunter2hunter2 set", "title": "Deploy note"}),
    );
    assert!(saved.contains("Saved memory"), "{saved}");
    let note: String = server
        .db()
        .query_row(
            "SELECT narrative FROM observations WHERE title = 'Deploy note'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!note.contains("hunter2"), "{note}");
    assert!(!laptop.data.join("memory.db").exists());
}

#[test]
fn excluded_projects_never_leave_the_laptop_and_errors_never_block() {
    let server = server();
    let laptop = laptop_env(&server, "[capture]\nexcluded_projects = [\"shop\"]\n");
    let stdin = json!({
        "hook_event_name": "UserPromptSubmit", "session_id": "x-1",
        "cwd": laptop.project.display().to_string(), "prompt": "secret project work"
    })
    .to_string();
    assert_eq!(laptop.hook_raw("UserPromptSubmit", &stdin), json!({}));
    assert_eq!(server.count("SELECT COUNT(*) FROM user_prompts"), 0);

    // Wrong token: the hook still answers at once with the no-op envelope.
    let mut bad = laptop_env(&server, "");
    bad.extra_env = vec![("CMR_SERVER_TOKEN".into(), "wrong-token-wrong-token".into())];
    let stdin = json!({
        "hook_event_name": "SessionStart", "session_id": "x-2", "source": "startup",
        "cwd": bad.project.display().to_string()
    })
    .to_string();
    let out = bad.hook_raw("SessionStart", &stdin);
    assert_eq!(out["hookSpecificOutput"]["additionalContext"], "");
    let log = std::fs::read_to_string(bad.data.join("logs/hooks.log")).unwrap();
    assert!(log.contains("HTTP 401"), "{log}");

    // No token at all: same, and the log says why.
    let mut none = laptop_env(&server, "");
    none.extra_env.clear();
    let out = none.hook_raw("SessionStart", &stdin);
    assert_eq!(out["hookSpecificOutput"]["hookEventName"], "SessionStart");
    let log = std::fs::read_to_string(none.data.join("logs/hooks.log")).unwrap();
    assert!(log.contains("CMR_SERVER_TOKEN"), "{log}");
}

/// The Docker image's set-up, from env variables only (Dockerfile `ENV`):
/// all interfaces, the token from CMR_TOKEN, no idle exit.
#[test]
fn docker_style_worker_uses_the_operator_token() {
    let mut env = Env::new("[provider]\nchain = [\"none\"]\n");
    for (k, v) in [
        ("CMR_WORKER_BIND", "0.0.0.0"),
        ("CMR_WORKER_PORT", "0"),
        ("CMR_WORKER_IDLE_EXIT_SECS", "0"),
        ("CMR_WORKER_AUTOSTART", "false"),
        ("CMR_WORKER_TOKEN_ENV", "CMR_TOKEN"),
    ] {
        env.extra_env.push((k.into(), v.into()));
    }
    // Without the token it refuses to start.
    let out = env.run(&["worker", "run"]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("token"),
        "{out:?}"
    );

    let token = "docker-token-0123456789abcdef";
    env.extra_env.push(("CMR_TOKEN".into(), token.into()));
    let out = env.run(&["worker", "start"]);
    assert!(out.status.success(), "{out:?}");
    env.wait_for(10, "worker.json", || env.worker_port().is_some());
    let port = env.worker_port().unwrap();
    let out = env.run(&["worker", "health"]);
    assert!(out.status.success(), "{out:?}");
    // The CLI in the same environment uses the operator's token.
    let status = String::from_utf8(env.run(&["worker", "status"]).stdout).unwrap();
    assert!(status.contains("worker: running"), "{status}");
    // No token file is made or used on a non-loopback bind.
    assert!(!env.data.join("token").exists());
    let (code, _, _) = http(
        port,
        "GET",
        "/api/v1/status",
        &[("Authorization", "Bearer some-other-token-0123456789")],
        None,
    );
    assert_eq!(code, 401);
    let (code, _, _) = http(
        port,
        "GET",
        "/api/v1/status",
        &[("Authorization", &format!("Bearer {token}"))],
        None,
    );
    assert_eq!(code, 200);
    // Reached under another name (a server's LAN address), the viewer works:
    // the Host check applies to loopback binds only.
    let (code, _, _) = http(
        port,
        "GET",
        "/api/health",
        &[
            ("Host", "mem.lan:37777"),
            ("Origin", "http://mem.lan:37777"),
        ],
        None,
    );
    assert_eq!(code, 200);
    let out = env.run(&["worker", "stop"]);
    assert!(out.status.success(), "{out:?}");
}
