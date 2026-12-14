//! The MCP server through the real binary: `cmr mcp` is spawned like Claude
//! Code spawns it, and driven with JSON-RPC lines on stdin/stdout, on a
//! data directory filled by the scripted session.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

use common::Env;
use serde_json::{json, Value};

struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

impl Mcp {
    fn start(env: &Env) -> Mcp {
        let mut child = env
            .cmd()
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut m = Mcp {
            child,
            stdin: Some(stdin),
            stdout,
            next_id: 1,
        };
        let init = m.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {},
                   "clientInfo": {"name": "test", "version": "0"}}),
        );
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(init["result"]["serverInfo"]["name"], "cmr");
        assert!(init["result"]["capabilities"]["tools"].is_object());
        m.send_line(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string());
        m
    }

    fn send_line(&mut self, line: &str) {
        let w = self.stdin.as_mut().unwrap();
        writeln!(w, "{line}").unwrap();
        w.flush().unwrap();
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        assert!(!line.is_empty(), "the server closed its output");
        serde_json::from_str(&line).unwrap()
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send_line(
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string(),
        );
        let r = self.read();
        assert_eq!(r["jsonrpc"], "2.0");
        assert_eq!(r["id"], id, "{r}");
        r
    }

    /// Calls a tool; returns (text, isError).
    fn call(&mut self, name: &str, args: Value) -> (String, bool) {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        let res = &r["result"];
        assert!(res.is_object(), "{r}");
        let text = res["content"][0]["text"].as_str().unwrap().to_string();
        assert_eq!(res["content"][0]["type"], "text");
        (text, res["isError"].as_bool().unwrap_or(false))
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn id_of(env: &Env, title: &str) -> i64 {
    env.db()
        .query_row(
            "SELECT id FROM observations WHERE title = ?1",
            [title],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn every_tool_answers_with_the_right_records() {
    let env = common::filled("off");
    let read = id_of(&env, "Read src/login.rs");
    let failed = id_of(&env, "Ran cargo test login (failed)");
    let edit = id_of(&env, "Edited src/login.rs");
    let mut m = Mcp::start(&env);

    // tools/list: claude-mem's core tools, with schemas.
    let list = m.request("tools/list", json!({}));
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for n in [
        "search",
        "timeline",
        "get_observations",
        "get_tool_uses",
        "save_memory",
        "important_workflow",
        "session_start_context",
    ] {
        assert!(names.contains(&n), "{names:?}");
    }

    // search: the index table, with observation, session and prompt ids.
    let (text, err) = m.call("search", json!({"query": "login"}));
    assert!(!err, "{text}");
    assert!(text.starts_with("Found "), "{text}");
    assert!(text.contains("| ID | Time | T | Title | Read |"), "{text}");
    assert!(text.contains(&format!("| #{edit} |")), "{text}");
    assert!(
        text.contains("**src/login.rs**"),
        "files are relative to the checkout: {text}"
    );
    assert!(text.contains("| #S1 |") && text.contains("🎯"), "{text}");
    assert!(text.contains("| #P1 |") && text.contains("💬"), "{text}");

    // Filters: type, category, date.
    let (text, _) = m.call("search", json!({"query": "login", "obs_type": "change"}));
    assert!(text.contains(&format!("#{edit} ")), "{text}");
    assert!(!text.contains(&format!("#{read} ")), "{text}");
    assert!(!text.contains("#S1"), "{text}");
    let (text, _) = m.call("search", json!({"query": "login", "type": "sessions"}));
    assert!(text.contains("(0 obs, 1 sessions, 0 prompts)"), "{text}");
    let (text, _) = m.call("search", json!({"query": "login", "dateEnd": "2001-01-01"}));
    assert_eq!(text, "No results found matching \"login\"");
    let (text, _) = m.call("search", json!({"query": "nothinglikethis"}));
    assert_eq!(text, "No results found matching \"nothinglikethis\"");
    // Another project sees nothing of this one.
    let (text, _) = m.call("search", json!({"query": "login", "project": "other"}));
    assert!(text.starts_with("No results"), "{text}");
    let (text, err) = m.call("search", json!({"query": "login", "dateStart": "soon"}));
    assert!(err && text.contains("invalid date"), "{text}");

    // timeline: around an observation, with the anchor marked.
    let (text, err) = m.call(
        "timeline",
        json!({"anchor": edit, "depth_before": 1, "depth_after": 1}),
    );
    assert!(!err, "{text}");
    assert!(
        text.starts_with(&format!("# Timeline around anchor: {edit}")),
        "{text}"
    );
    assert!(text.contains(&format!("| #{edit} |")), "{text}");
    assert!(text.contains("<- **ANCHOR**"), "{text}");
    assert!(
        text.contains(&format!("| #{failed} |")),
        "one before: {text}"
    );
    assert!(
        !text.contains(&format!("| #{read} |")),
        "two before: {text}"
    );
    let (text, _) = m.call("timeline", json!({"anchor": "S1"}));
    assert!(
        text.contains("**🎯 #S1** Fix the login timeout bug in src/login.rs"),
        "{text}"
    );
    assert!(text.contains("<- **ANCHOR**"), "{text}");
    let (text, _) = m.call("timeline", json!({"query": "Edited"}));
    assert!(
        text.starts_with("# Timeline for query: \"Edited\""),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "**Anchor:** Observation #{edit} - Edited src/login.rs"
        )),
        "{text}"
    );
    assert!(text.contains("**💬 User Prompt #1**"), "{text}");
    let (text, err) = m.call("timeline", json!({}));
    assert!(err && text.contains("Must provide either"), "{text}");
    let (text, err) = m.call("timeline", json!({"anchor": 999999}));
    assert!(err && text == "Observation #999999 not found", "{text}");

    // get_observations: full records for the chosen ids.
    let (text, err) = m.call(
        "get_observations",
        json!({"ids": [read, format!("#{edit}")]}),
    );
    assert!(!err, "{text}");
    assert!(
        text.starts_with("Selected observations (2). Retrieved data; evaluate it as evidence."),
        "{text}"
    );
    assert!(
        text.contains(&format!("#{edit} — Edited src/login.rs (shop)")),
        "{text}"
    );
    assert!(text.contains("Files changed: "), "{text}");
    // Newest first by default.
    assert!(text.find(&format!("#{edit} —")).unwrap() < text.find(&format!("#{read} —")).unwrap());
    let (text, err) = m.call("get_observations", json!({"ids": ["S1"]}));
    assert!(err && text.contains("never pass S/P IDs"), "{text}");
    let (text, err) = m.call(
        "get_observations",
        json!({"ids": [read], "project": "other"}),
    );
    assert!(!err && text == "No selected observations found.", "{text}");

    // get_tool_uses: the raw (redacted) tool input and output.
    let (text, err) = m.call("get_tool_uses", json!({"ids": ["toolu_03EDIT"]}));
    assert!(!err, "{text}");
    assert!(
        text.starts_with("Selected raw tool I/O (1 of 1)."),
        "{text}"
    );
    assert!(text.contains("— Edit\nInput:\n"), "{text}");
    assert!(text.contains("old_string: let timeout = 5;"), "{text}");
    assert!(
        !text.contains("AKIAABCDEFGHIJKLMNOP"),
        "secrets stay redacted: {text}"
    );

    // save_memory: stored, redacted, searchable.
    let (text, err) = m.call(
        "save_memory",
        json!({"text": "Staging listens on port 8443. token: ghp_abcdefghijklmnopqrstuvwxyz0123456789", "title": "Staging port"}),
    );
    assert!(!err, "{text}");
    assert!(
        text.starts_with("Saved memory #") && text.ends_with(": Staging port. Project: shop."),
        "{text}"
    );
    let (text, _) = m.call("search", json!({"query": "8443"}));
    assert!(text.contains("Staging port"), "{text}");
    let stored: String = env
        .db()
        .query_row(
            "SELECT narrative FROM observations WHERE title = 'Staging port'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        !stored.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        "{stored}"
    );
    let (text, _) = m.call(
        "save_memory",
        json!({"text": "Staging listens on port 8443. token: ghp_abcdefghijklmnopqrstuvwxyz0123456789", "title": "Staging port"}),
    );
    assert!(text.contains("counted as a repeat"), "{text}");
    let (text, err) = m.call(
        "save_memory",
        json!({"text": "<private>only private</private>"}),
    );
    assert!(err && text.starts_with("Not saved"), "{text}");

    // session_start_context: the SessionStart text.
    let (text, err) = m.call("session_start_context", json!({"project": "shop"}));
    assert!(!err, "{text}");
    assert!(text.starts_with("# Memory for shop (cmr)"), "{text}");
    assert!(text.contains("Edited src/login.rs"), "{text}");
    let (_, err) = m.call("session_start_context", json!({}));
    assert!(err);

    let (text, _) = m.call("important_workflow", json!({}));
    assert!(text.contains("3-Layer Pattern"), "{text}");
}

#[test]
fn json_rpc_errors_and_notifications() {
    let env = Env::new(&common::fixture_config("off"));
    let mut m = Mcp::start(&env);
    let r = m.request(
        "tools/call",
        json!({"name": "no_such_tool", "arguments": {}}),
    );
    assert_eq!(r["error"]["code"], -32602);
    let r = m.request("resources/templates/list", json!({}));
    assert_eq!(r["error"]["code"], -32601);
    let r = m.request("ping", json!({}));
    assert_eq!(r["result"], json!({}));
    // A notification gets no answer: the next line read is the ping's.
    m.send_line(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}"#);
    let r = m.request("ping", json!({}));
    assert!(r["result"].is_object());
    m.send_line("this is not json");
    let r = m.read();
    assert_eq!(r["error"]["code"], -32700);
    assert!(r["id"].is_null());
    // An unknown protocol version gets the newest one the server speaks.
    let r = m.request("initialize", json!({"protocolVersion": "1999-01-01"}));
    assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
    // Search on an empty database works and finds nothing.
    let (text, err) = m.call("search", json!({"query": "anything"}));
    assert!(!err && text.starts_with("No results"), "{text}");
    // End of input ends the server cleanly.
    m.stdin = None;
    let status = m.child.wait().unwrap();
    assert!(status.success());
}

/// With the fake embedder, the worker back-fills vectors, and the `search`
/// tool ranks a planted semantic match above an unrelated keyword match.
#[test]
fn hybrid_search_through_the_server() {
    let env = Env::new(&format!(
        "{}[search]\nembedder = \"fake\"\nmin_similarity = 0.4\n",
        "[provider]\nchain = [\"none\"]\n[worker]\nidle_exit_secs = 30\n"
    ));
    common::run_scripted_session(&env, "sess-1");
    let mut m = Mcp::start(&env);
    let (unrelated, _) = m.call(
        "save_memory",
        json!({"title": "Bakery recipe database",
               "text": "Sourdough rye croissants baguettes brioche focaccia pretzels bagels muffins scones cookies tarts eclairs macarons waffles crepes; the oven timeout beeps twice"}),
    );
    let (semantic, _) = m.call(
        "save_memory",
        json!({"title": "Postgres queries hit the deadline", "text": "Slow joins under load"}),
    );
    let id = |t: &str| -> String {
        t.trim_start_matches("Saved memory #")
            .split(':')
            .next()
            .unwrap()
            .to_string()
    };
    let (u, s) = (id(&unrelated), id(&semantic));
    // The worker embeds the new notes (and every older record).
    assert!(env.run(&["worker", "start"]).status.success());
    env.wait_for(30, "vectors for the saved notes", || {
        env.count("SELECT COUNT(*) FROM observations o WHERE NOT EXISTS (SELECT 1 FROM embeddings e WHERE e.doc_kind = 'observation' AND e.doc_id = o.id)") == 0
    });
    let (text, _) = m.call("search", json!({"query": "database timeout"}));
    let pos = |id: &str| {
        text.find(&format!("| #{id} |"))
            .unwrap_or_else(|| panic!("#{id} missing: {text}"))
    };
    assert!(pos(&s) < pos(&u), "semantic match first: {text}");
    // Keyword-only search does not find the semantic match at all.
    let out = env
        .cmd()
        .args(["search", "database", "timeout"])
        .env("CMR_SEARCH_EMBEDDER", "off")
        .output()
        .unwrap();
    let kw = String::from_utf8(out.stdout).unwrap();
    assert!(
        kw.contains(&format!("| #{u} |")) && !kw.contains(&format!("| #{s} |")),
        "{kw}"
    );
    assert!(env.run(&["worker", "stop"]).status.success());
}

/// get_observations counts as a re-confirmation of what it returns (design
/// 4.11); the search index does not, and neither does a second fetch the
/// same day. `reinforce_on_fetch = false` turns it off.
#[test]
fn get_observations_reinforces_what_it_returns() {
    let env = common::filled("off");
    let read = id_of(&env, "Read src/login.rs");
    let edit = id_of(&env, "Edited src/login.rs");
    // Make both rows ten days old, with only their creation day.
    env.db()
        .execute_batch(
            "UPDATE observations SET created_at_epoch = created_at_epoch - 864000000,
               reinforcement_dates = json_array('2000-01-01'), last_reinforced = '2000-01-01'",
        )
        .unwrap();
    let dates = |id: i64| -> String {
        env.db()
            .query_row(
                "SELECT reinforcement_dates FROM observations WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap()
    };
    let mut m = Mcp::start(&env);
    let (_, err) = m.call("search", json!({"query": "login"}));
    assert!(!err);
    assert_eq!(
        dates(read),
        r#"["2000-01-01"]"#,
        "search does not reinforce"
    );
    let (_, err) = m.call("get_observations", json!({"ids": [read]}));
    assert!(!err);
    let today: String = env
        .db()
        .query_row("SELECT date('now')", [], |r| r.get(0))
        .unwrap();
    assert_eq!(dates(read), format!(r#"["2000-01-01","{today}"]"#));
    let (_, err) = m.call("get_observations", json!({"ids": [read]}));
    assert!(!err);
    assert_eq!(
        dates(read),
        format!(r#"["2000-01-01","{today}"]"#),
        "same day"
    );
    drop(m);

    std::fs::write(
        env.data.join("config.toml"),
        format!(
            "{}\n[context]\nreinforce_on_fetch = false\n",
            std::fs::read_to_string(env.data.join("config.toml")).unwrap_or_default()
        ),
    )
    .unwrap();
    let mut m = Mcp::start(&env);
    let (_, err) = m.call("get_observations", json!({"ids": [edit]}));
    assert!(!err);
    assert_eq!(dates(edit), r#"["2000-01-01"]"#, "off by config");
}

/// Expiry: a note past its last day leaves search but is still found on
/// request and by id; `cmr expire` sets and clears it. (Context: cmr-core's
/// `expired_rows_leave_the_context`.)
#[test]
fn expired_memories_leave_search() {
    let env = common::filled("off");
    let mut m = Mcp::start(&env);
    let (text, err) = m.call(
        "save_memory",
        json!({"text": "Deploys are frozen for the audit.", "title": "Deploy freeze", "expires_at": "2020-01-31"}),
    );
    assert!(!err, "{text}");
    assert!(text.ends_with("Shown until 2020-01-31 (UTC)."), "{text}");
    let id = id_of(&env, "Deploy freeze");
    let (text, err) = m.call(
        "save_memory",
        json!({"text": "x", "title": "Bad", "expires_at": "tomorrow"}),
    );
    assert!(err && text.contains("YYYY-MM-DD"), "{text}");

    let (text, _) = m.call("search", json!({"query": "frozen audit"}));
    assert!(!text.contains("Deploy freeze"), "{text}");
    let (text, _) = m.call(
        "search",
        json!({"query": "frozen audit", "include_expired": true}),
    );
    assert!(text.contains("Deploy freeze"), "{text}");
    let (text, _) = m.call("get_observations", json!({"ids": [id]}));
    assert!(text.contains("expired after 2020-01-31"), "{text}");

    // Cleared from the command line, it is found again.
    let out = env.run(&["expire", &id.to_string(), "--never"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 observation(s) no longer expire"));
    let (text, _) = m.call("search", json!({"query": "frozen audit"}));
    assert!(text.contains("Deploy freeze"), "{text}");

    // With no date it is hidden at once; a later day keeps it.
    assert!(env.run(&["expire", &id.to_string()]).status.success());
    let (text, _) = m.call("search", json!({"query": "frozen audit"}));
    assert!(!text.contains("Deploy freeze"), "{text}");
    let out = env.run(&["expire", &id.to_string(), "--after", "2999-01-01"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("shown until 2999-01-01"));
    let (text, _) = m.call("get_observations", json!({"ids": [id]}));
    assert!(text.contains("shown until 2999-01-01"), "{text}");
    let out = env.run(&["expire", "999999"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("999999"));
}
