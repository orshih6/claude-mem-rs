//! The web viewer through the real worker: login by link, cookie, the JSON
//! pages, the live stream, and the browser checks.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::time::{Duration, Instant};

use common::*;
use serde_json::Value;

fn started(env: &Env) -> (u16, String) {
    let out = env.run(&["worker", "start"]);
    assert!(out.status.success(), "{out:?}");
    env.wait_for(10, "worker.json", || env.worker_port().is_some());
    (env.worker_port().unwrap(), env.token())
}

fn get_json(port: u16, cookie: &str, path: &str) -> Value {
    let (code, _, body) = http(port, "GET", path, &[("Cookie", cookie)], None);
    assert_eq!(code, 200, "{path}: {body}");
    serde_json::from_str(&body).unwrap_or_else(|e| panic!("{path}: {e}: {body}"))
}

#[test]
fn viewer_pages_and_api() {
    let env = filled("off");
    let (port, token) = started(&env);

    // No token: a page that says how to get in, and no data.
    let (code, _, body) = http(port, "GET", "/", &[], None);
    assert_eq!(code, 401);
    assert!(body.contains("cmr viewer"), "{body}");
    assert_eq!(http(port, "GET", "/?token=wrong", &[], None).0, 401);
    assert_eq!(http(port, "GET", "/assets/app.js", &[], None).0, 401);
    assert_eq!(
        http(port, "GET", "/api/v1/viewer/overview", &[], None).0,
        401
    );
    assert_eq!(http(port, "GET", "/stream", &[], None).0, 401);

    // The link: sets the cookie and drops the token from the address.
    let (code, head, _) = http(port, "GET", &format!("/?token={token}"), &[], None);
    assert_eq!(code, 303);
    let head_l = head.to_ascii_lowercase();
    assert!(head_l.contains("location: ./"), "{head}");
    assert!(head.contains(&format!("cmr_token={token}")), "{head}");
    assert!(
        head_l.contains("httponly") && head_l.contains("samesite=strict"),
        "{head}"
    );
    let cookie = format!("cmr_token={token}");

    let (code, head, body) = http(port, "GET", "/", &[("Cookie", &cookie)], None);
    assert_eq!(code, 200);
    assert!(body.contains("<title>cmr memory</title>"));
    assert!(head
        .to_ascii_lowercase()
        .contains("content-security-policy: default-src 'self'"));
    for asset in ["/assets/app.js", "/assets/style.css"] {
        let (code, _, body) = http(port, "GET", asset, &[("Cookie", &cookie)], None);
        assert_eq!(code, 200, "{asset}");
        assert!(body.len() > 1000, "{asset}");
    }
    // The page loads nothing from the internet.
    for text in [
        cmr_viewer_text(port, &cookie, "/"),
        cmr_viewer_text(port, &cookie, "/assets/app.js"),
    ] {
        assert!(
            !text.contains("http://") && !text.contains("https://"),
            "external URL in the viewer"
        );
    }

    let o = get_json(port, &cookie, "/api/v1/viewer/overview");
    assert_eq!(o["projects"][0]["name"], "shop");
    assert!(o["totals"]["observations"].as_i64().unwrap() >= 3);

    let feed = get_json(port, &cookie, "/api/v1/viewer/feed?project=shop");
    let items = feed["items"].as_array().unwrap();
    let kinds: Vec<&str> = items.iter().filter_map(|i| i["kind"].as_str()).collect();
    for k in ["observation", "summary", "prompt"] {
        assert!(kinds.contains(&k), "{k} missing from the feed: {kinds:?}");
    }
    // Newest first.
    let epochs: Vec<i64> = items.iter().map(|i| i["epoch"].as_i64().unwrap()).collect();
    assert!(epochs.windows(2).all(|w| w[0] >= w[1]));
    // Another project's filter sees nothing of shop.
    let other = get_json(port, &cookie, "/api/v1/viewer/feed?project=elsewhere");
    assert!(other["items"].as_array().unwrap().is_empty());

    let obs = items.iter().find(|i| i["kind"] == "observation").unwrap();
    let rec = get_json(
        port,
        &cookie,
        &format!("/api/v1/viewer/record/{}", obs["id"]),
    );
    assert_eq!(rec["title"], obs["title"]);
    assert!(rec["tool_events"].is_array());
    let sum = items.iter().find(|i| i["kind"] == "summary").unwrap();
    let rec = get_json(
        port,
        &cookie,
        &format!("/api/v1/viewer/record/S{}", sum["id"]),
    );
    assert_eq!(rec["kind"], "summary");
    assert_eq!(
        http(
            port,
            "GET",
            "/api/v1/viewer/record/999999",
            &[("Cookie", &cookie)],
            None
        )
        .0,
        404
    );

    let sessions = get_json(port, &cookie, "/api/v1/viewer/sessions");
    let sid = sessions["sessions"][0]["id"].as_i64().unwrap();
    let detail = get_json(port, &cookie, &format!("/api/v1/viewer/session/{sid}"));
    assert!(!detail["observations"].as_array().unwrap().is_empty());
    assert!(!detail["prompts"].as_array().unwrap().is_empty());

    let found = get_json(port, &cookie, "/api/v1/viewer/search?q=login&project=shop");
    assert_eq!(found["strategy"], "keyword");
    assert!(!found["items"].as_array().unwrap().is_empty());

    let (code, _, ctx) = http(
        port,
        "GET",
        "/api/v1/viewer/context?project=shop",
        &[("Cookie", &cookie)],
        None,
    );
    assert_eq!(code, 200);
    assert!(ctx.contains("shop"), "{ctx}");

    let q = get_json(port, &cookie, "/api/v1/viewer/queue");
    assert!(q["items"].is_array());
    let (code, _, settings) = http(
        port,
        "GET",
        "/api/v1/viewer/settings",
        &[("Cookie", &cookie)],
        None,
    );
    assert_eq!(code, 200);
    assert!(settings.contains("[provider]"));
    let (code, _, logs) = http(
        port,
        "GET",
        "/api/v1/viewer/logs?n=20",
        &[("Cookie", &cookie)],
        None,
    );
    assert_eq!(code, 200);
    assert!(logs.contains("listening on"), "{logs}");
    let status = get_json(port, &cookie, "/api/v1/status");
    assert_eq!(status["providers"][0], "none");

    // The bearer token works as well as the cookie.
    let (code, _, _) = http(
        port,
        "GET",
        "/api/v1/viewer/overview",
        &[("Authorization", &format!("Bearer {token}"))],
        None,
    );
    assert_eq!(code, 200);

    // Browser checks: another origin, or another host name, is refused even
    // with the cookie.
    let evil = [
        ("Cookie", cookie.as_str()),
        ("Origin", "http://evil.example"),
    ];
    assert_eq!(
        http(port, "GET", "/api/v1/viewer/overview", &evil, None).0,
        403
    );
    let rebinding = [("Cookie", cookie.as_str()), ("Host", "evil.example")];
    assert_eq!(
        http(port, "GET", "/api/v1/viewer/overview", &rebinding, None).0,
        403
    );
    let own = format!("http://127.0.0.1:{port}");
    let (code, _, body) = http(
        port,
        "POST",
        "/api/v1/viewer/queue/retry",
        &[
            ("Cookie", &cookie),
            ("Origin", &own),
            ("Content-Type", "application/json"),
        ],
        Some(r#"{"ids":[]}"#),
    );
    assert_eq!(code, 200, "{body}");

    let _ = env.run(&["worker", "stop"]);
}

fn cmr_viewer_text(port: u16, cookie: &str, path: &str) -> String {
    http(port, "GET", path, &[("Cookie", cookie)], None).2
}

#[test]
fn live_stream_shows_new_records() {
    let env = filled("off");
    let (port, token) = started(&env);
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    write!(
        s,
        "GET /stream HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: cmr_token={token}\r\nAccept: text/event-stream\r\n\r\n"
    )
    .unwrap();
    let mut reader = BufReader::new(s);
    let mut seen = String::new();
    let mut prompted = false;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => seen.push_str(&line),
            Err(_) => {}
        }
        if !prompted && seen.contains("processing_status") {
            // A new prompt, written by a hook in another process.
            let stdin = serde_json::json!({
                "hook_event_name": "UserPromptSubmit",
                "session_id": "sess-live",
                "cwd": env.project.display().to_string(),
                "prompt": "Show the live stream please"
            })
            .to_string();
            env.hook_raw("UserPromptSubmit", &stdin);
            prompted = true;
        }
        if seen.contains("event: new_prompt") && seen.contains("Show the live stream please") {
            let _ = env.run(&["worker", "stop"]);
            return;
        }
    }
    panic!("no new_prompt event; got:\n{seen}");
}
