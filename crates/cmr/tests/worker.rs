//! Worker behaviour through the real binary: crash safety, single instance,
//! the HTTP API's token and origin rules, pause on quota, idle exit.

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use common::{none_config, stub_config, Env, StubServer};

fn bash_event(env: &Env, n: usize) -> String {
    serde_json::json!({
        "session_id": "sess-crash",
        "cwd": env.project,
        "hook_event_name": "PostToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": format!("echo step-{n}")},
        "tool_response": {"stdout": format!("step-{n}"), "stderr": ""},
        "tool_use_id": format!("toolu_{n}"),
    })
    .to_string()
}

#[test]
fn killing_the_worker_mid_queue_loses_nothing() {
    // A slow model: each item takes 1.5 s, one at a time.
    let stub = StubServer::start(Duration::from_millis(1500), 200);
    let config = stub_config(&stub.base_url, 1) + "autostart = false\n";
    let env = Env::new(&config);
    for n in 0..5 {
        assert_eq!(
            env.hook_raw("PostToolUse", &bash_event(&env, n)),
            serde_json::json!({})
        );
    }
    assert_eq!(env.open_items(), 5);
    assert!(!env.worker_running(), "autostart is off");

    assert!(env.run(&["worker", "start"]).status.success());
    env.wait_for(10, "the first model call", || {
        stub.calls.load(std::sync::atomic::Ordering::SeqCst) >= 1
    });
    // Kill it hard while an item is in flight.
    env.kill_worker("-9");
    env.wait_for(10, "the worker to die", || !env.worker_running());
    let done = env.count("SELECT COUNT(*) FROM observations");
    assert!(done < 5);
    assert_eq!(
        env.open_items() + done,
        5,
        "every event is stored or still queued"
    );
    assert!(env.count("SELECT COUNT(*) FROM pending_work WHERE status = 'processing'") <= 1);

    // A new worker picks everything up; the in-flight item is stored once.
    assert!(env.run(&["worker", "start"]).status.success());
    env.wait_for(30, "the queue to drain", || env.open_items() == 0);
    assert_eq!(env.count("SELECT COUNT(*) FROM observations"), 5);
    assert_eq!(
        env.count("SELECT COUNT(*) FROM observations WHERE occurrence_count > 1"),
        0
    );
    assert_eq!(env.count("SELECT COUNT(*) FROM pending_work"), 0);
    let log = std::fs::read_to_string(env.data.join("logs/worker.log")).unwrap();
    assert!(log.contains("1 item(s) requeued") || done > 0, "{log}");
    assert!(env.run(&["worker", "stop"]).status.success());
}

fn http(port: u16, method: &str, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: 0\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = String::new();
    s.read_to_string(&mut buf).unwrap();
    let code = buf.split_whitespace().nth(1).unwrap().parse().unwrap();
    (
        code,
        buf.split_once("\r\n\r\n")
            .map(|x| x.1.to_string())
            .unwrap_or_default(),
    )
}

#[test]
fn http_api_needs_the_token_and_one_worker_per_data_dir() {
    let env = Env::new(&none_config());
    assert!(env.run(&["worker", "start"]).status.success());
    let port = env.worker_port().unwrap();
    let token = env.token();
    let bearer = format!("Bearer {token}");

    let (code, body) = http(port, "GET", "/api/health", &[]);
    assert_eq!(code, 200);
    assert!(body.contains("\"ok\""));
    assert_eq!(http(port, "GET", "/api/v1/status", &[]).0, 401);
    assert_eq!(
        http(
            port,
            "GET",
            "/api/v1/status",
            &[("Authorization", "Bearer wrong")]
        )
        .0,
        401
    );
    assert_eq!(
        http(port, "GET", "/api/v1/status", &[("Authorization", &bearer)]).0,
        200
    );
    assert_eq!(
        http(
            port,
            "GET",
            "/api/v1/status",
            &[
                ("Authorization", &bearer),
                ("Origin", "http://evil.example")
            ]
        )
        .0,
        403
    );
    // The token file is private.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(env.data.join("token"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // A second worker on the same data directory exits at once, cleanly.
    let out = env.run(&["worker", "run"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("already runs"));

    // Shutdown through the API: worker.json goes, the lock is free.
    assert!(env.run(&["worker", "stop"]).status.success());
    assert!(!env.data.join("worker.json").exists());
    assert!(!env.worker_running());
}

#[test]
fn events_route_runs_the_hook_and_context_route_renders() {
    let env = Env::new(&none_config());
    assert!(env.run(&["worker", "start"]).status.success());
    let port = env.worker_port().unwrap();
    let token = env.token();
    let body = serde_json::json!({"event": "PostToolUse", "payload": serde_json::from_str::<serde_json::Value>(&bash_event(&env, 1)).unwrap()}).to_string();
    let (code, _) = cmr_core_http(port, &token, "POST", "/api/v1/events", &body);
    assert_eq!(code, 200);
    env.wait_for(15, "the event to be stored", || {
        env.count("SELECT COUNT(*) FROM observations") == 1
    });
    let path = format!("/api/context/inject?cwd={}", env.project.display());
    let (code, text) = cmr_core_http(port, &token, "GET", &path, "");
    assert_eq!(code, 200);
    assert!(text.contains("Ran echo step-1"), "{text}");
    assert!(env.run(&["worker", "stop"]).status.success());
}

fn cmr_core_http(port: u16, token: &str, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = String::new();
    s.read_to_string(&mut buf).unwrap();
    let code = buf.split_whitespace().nth(1).unwrap().parse().unwrap();
    (
        code,
        buf.split_once("\r\n\r\n")
            .map(|x| x.1.to_string())
            .unwrap_or_default(),
    )
}

#[test]
fn non_loopback_bind_needs_a_token() {
    let env = Env::new("[provider]\nchain = [\"none\"]\n[worker]\nbind = \"0.0.0.0\"\n");
    let out = env.run(&["worker", "run"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("refusing to start"));
}

#[test]
fn quota_pauses_the_provider_and_falls_back() {
    // The model answers 402 (out of credit).
    let stub = StubServer::start(Duration::ZERO, 402);
    let base = stub.base_url.clone();

    // With `none` after it, the event is still stored.
    let cfg = stub_config(&base, 1).replace("chain = [\"stub\"]", "chain = [\"stub\", \"none\"]");
    let env = Env::new(&cfg);
    env.hook_raw("PostToolUse", &bash_event(&env, 1));
    env.wait_for(15, "the fallback observation", || {
        env.count("SELECT COUNT(*) FROM observations WHERE generated_by = 'none'") == 1
    });
    // The paused model is not asked again for the next event.
    let calls = stub.calls.load(std::sync::atomic::Ordering::SeqCst);
    env.hook_raw("PostToolUse", &bash_event(&env, 2));
    env.wait_for(15, "the second observation", || {
        env.count("SELECT COUNT(*) FROM observations") == 2
    });
    assert_eq!(stub.calls.load(std::sync::atomic::Ordering::SeqCst), calls);
    let status = String::from_utf8(env.run(&["worker", "status"]).stdout).unwrap();
    assert!(status.contains("paused: stub"), "{status}");
    assert!(env.run(&["worker", "stop"]).status.success());

    // With the model alone, the item waits: released, no attempt counted.
    let env = Env::new(&stub_config(&base, 1));
    env.hook_raw("PostToolUse", &bash_event(&env, 3));
    env.wait_for(15, "the model call", || {
        env.count("SELECT COUNT(*) FROM pending_work WHERE status = 'pending' AND available_at_epoch > strftime('%s','now') * 1000 + 60000") == 1
    });
    assert_eq!(env.count("SELECT attempts FROM pending_work"), 0);
    assert_eq!(env.count("SELECT COUNT(*) FROM observations"), 0);
    let out = env.run(&["worker", "stop"]);
    assert!(
        out.status.success(),
        "{} {}",
        String::from_utf8_lossy(&out.stderr),
        std::fs::read_to_string(env.data.join("logs/worker.log")).unwrap_or_default()
    );
    // Nothing failed; the item is still there for later.
    assert_eq!(env.open_items(), 1);
}

#[test]
fn a_panicking_item_fails_alone_and_the_queue_goes_on() {
    // On 2026-12-04 one item panicked every runner; the worker kept
    // answering, hooks only nudged it, and the queue expired unprocessed.
    let stub = StubServer::start(Duration::ZERO, 200);
    let cfg = stub_config(&stub.base_url, 1).replace("[queue]\n", "[queue]\nmax_attempts = 1\n")
        + "autostart = false\n";
    let mut env = Env::new(&cfg);
    env.extra_env
        .push(("CMR_TEST_PANIC_ON_TOOL".into(), "Explode".into()));
    let mut bad: serde_json::Value = serde_json::from_str(&bash_event(&env, 0)).unwrap();
    bad["tool_name"] = "Explode".into();
    env.hook_raw("PostToolUse", &bad.to_string());
    for n in 1..4 {
        env.hook_raw("PostToolUse", &bash_event(&env, n));
    }
    assert_eq!(env.open_items(), 4);
    assert!(env.run(&["worker", "start"]).status.success());
    env.wait_for(30, "the good items", || {
        env.count("SELECT COUNT(*) FROM observations") == 3
    });
    // The bad item fails with the panic's text; the worker still runs.
    env.wait_for(30, "the bad item to fail", || {
        env.count("SELECT COUNT(*) FROM pending_work WHERE status = 'failed' AND last_error LIKE 'panic: test panic on Explode%'") == 1
    });
    assert!(env.worker_running());
    // And it still works new events.
    env.hook_raw("PostToolUse", &bash_event(&env, 9));
    env.wait_for(30, "a new item", || {
        env.count("SELECT COUNT(*) FROM observations") == 4
    });
    assert!(env.run(&["worker", "stop"]).status.success());
}

#[test]
fn worker_exits_when_idle() {
    let env = Env::new("[provider]\nchain = [\"none\"]\n[worker]\nidle_exit_secs = 1\n");
    env.hook_raw("PostToolUse", &bash_event(&env, 1));
    env.wait_for(15, "the observation", || {
        env.count("SELECT COUNT(*) FROM observations") == 1
    });
    env.wait_for(15, "idle exit", || !env.worker_running());
    assert!(!env.data.join("worker.json").exists());
}

/// mem0-style duplicate check: a later session's event that repeats a
/// memory is answered with `<duplicate_of id="N" />`. The old memory is
/// reinforced and no near-copy is stored; a new event is still recorded.
#[test]
fn a_repeat_from_an_earlier_session_reinforces_instead_of_copying() {
    let stub = StubServer::start_dedup();
    let env = Env::new(&stub_config(&stub.base_url, 1));
    let event = |session: &str, n: usize, cmd: &str| {
        serde_json::json!({
            "session_id": session,
            "cwd": env.project,
            "hook_event_name": "PostToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": cmd},
            "tool_response": {"stdout": "ok", "stderr": ""},
            "tool_use_id": format!("toolu_{session}_{n}"),
        })
        .to_string()
    };
    env.hook_raw("PostToolUse", &event("sess-a", 1, "cargo test -p billing"));
    env.wait_for(20, "the first observation", || {
        env.count("SELECT COUNT(*) FROM observations") == 1
    });
    // Make its history old, so a reinforcement today shows.
    env.db()
        .execute_batch("UPDATE observations SET reinforcement_dates = '[\"2020-01-01\"]'")
        .unwrap();

    // Another session runs the same command: a repeat.
    env.hook_raw("PostToolUse", &event("sess-b", 1, "cargo test -p billing"));
    env.wait_for(20, "the repeat to be handled", || env.open_items() == 0);
    assert_eq!(env.count("SELECT COUNT(*) FROM observations"), 1);
    let dates: String = env
        .db()
        .query_row("SELECT reinforcement_dates FROM observations", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(dates.starts_with("[\"2020-01-01\",\"20"), "{dates}");
    let prompt = stub.prompts.lock().unwrap().last().cloned().unwrap();
    assert!(
        prompt.contains("<existing_memories>\n[1] (discovery) Stub saw Bash cargo test -p billing"),
        "{prompt}"
    );

    // Something new in that session is still recorded.
    env.hook_raw("PostToolUse", &event("sess-b", 2, "cargo build --release"));
    env.wait_for(20, "the new observation", || {
        env.count("SELECT COUNT(*) FROM observations") == 2
    });
    assert_eq!(
        env.count("SELECT COUNT(*) FROM pending_work WHERE status = 'failed'"),
        0
    );

    // With observer.similar_memories = 0 there is no list.
    let stub2 = StubServer::start_dedup();
    let env2 = Env::new(&(stub_config(&stub2.base_url, 1) + "[observer]\nsimilar_memories = 0\n"));
    let e = |s: &str, n| {
        serde_json::json!({"session_id": s, "cwd": env2.project, "hook_event_name": "PostToolUse",
            "tool_name": "Bash", "tool_input": {"command": "make"}, "tool_response": "ok",
            "tool_use_id": format!("t{s}{n}")})
        .to_string()
    };
    env2.hook_raw("PostToolUse", &e("a", 1));
    env2.wait_for(20, "one", || {
        env2.count("SELECT COUNT(*) FROM observations") == 1
    });
    env2.hook_raw("PostToolUse", &e("b", 1));
    env2.wait_for(20, "two", || {
        env2.count("SELECT COUNT(*) FROM observations") == 2
    });
    assert!(!stub2
        .prompts
        .lock()
        .unwrap()
        .iter()
        .any(|p| p.contains("existing_memories")));
    assert!(env.run(&["worker", "stop"]).status.success());
    assert!(env2.run(&["worker", "stop"]).status.success());
}
