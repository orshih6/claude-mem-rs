//! The end-to-end test (run it with `scripts/e2e.sh`).
//!
//! On a temporary HOME, with no `claude` on PATH and no config file (so the
//! default provider chain falls back to `none`), it:
//!
//! 1. installs the plugin into a temporary Claude Code config directory;
//! 2. runs the scripted session by executing the installed hook commands
//!    with `/bin/sh -c`, as Claude Code does;
//! 3. searches through the installed MCP server and through the CLI;
//! 4. opens the viewer's API with the link `cmr viewer` prints;
//! 5. imports a claude-mem database built by claude-mem's own code;
//! 6. uninstalls (memory kept), then uninstalls with `--purge`;
//! 7. checks that nothing is left: no worker process, nothing in the
//!    config directory, nothing in HOME, no entry at all left in the
//!    temporary directory every child process uses (`TMPDIR`, its own
//!    empty directory, compared before and after), nothing new named
//!    `cmr*` in the system temporary directory, and the real `~/.cmr`
//!    untouched.
//!
//! Needs only the Rust toolchain: HTTP and JSON-RPC are spoken here.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_cmr");
const SEEDED: &str = include_str!("../../cmr-import/tests/fixtures/claude-mem-v77-seeded.sql");
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/session");

struct World {
    _root: tempfile::TempDir,
    home: PathBuf,
    config: PathBuf,
    data: PathBuf,
    project: PathBuf,
    transcript: PathBuf,
    /// `TMPDIR` of every child process.
    tmp: PathBuf,
}

impl World {
    fn new() -> World {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let config = home.join(".claude");
        let project = root.path().join("work").join("shop");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src/login.rs"), "// login\n".repeat(300)).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        let tmp = root.path().join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        World {
            tmp,
            data: home.join(".cmr"),
            transcript: root.path().join("transcript.jsonl"),
            _root: root,
            home,
            config,
            project,
        }
    }

    fn env(&self, c: &mut Command) {
        c.env_clear()
            .env("HOME", &self.home)
            .env("CLAUDE_CONFIG_DIR", &self.config)
            .env("PATH", "/usr/bin:/bin")
            .env("TZ", "UTC")
            // std::env::temp_dir() and mktemp follow TMPDIR, so every
            // temporary file a child makes lands where the test can see
            // all of it.
            .env("TMPDIR", &self.tmp)
            .current_dir(&self.project);
    }

    fn cmr(&self, args: &[&str]) -> String {
        let mut c = Command::new(BIN);
        self.env(&mut c);
        let out = c.args(args).output().unwrap();
        assert!(
            out.status.success(),
            "cmr {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// Runs a hook command the way Claude Code does: through the shell,
    /// event JSON on stdin, one JSON object expected on stdout, exit 0.
    fn run_hook(&self, command: &str, stdin: &str) -> Value {
        let mut c = Command::new("/bin/sh");
        self.env(&mut c);
        let mut child = c
            .args(["-c", command])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "hook exited {:?}", out.status);
        assert!(out.stderr.is_empty(), "hook wrote to stderr");
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(text.lines().count(), 1, "{text:?}");
        serde_json::from_str(text.trim()).unwrap()
    }

    fn db_count(&self, sql: &str) -> i64 {
        let c = rusqlite::Connection::open(self.data.join("memory.db")).unwrap();
        c.busy_timeout(Duration::from_secs(5)).unwrap();
        c.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn wait_for(&self, secs: u64, what: &str, mut f: impl FnMut() -> bool) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(secs) {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let log = std::fs::read_to_string(self.data.join("logs/worker.log")).unwrap_or_default();
        panic!("timed out waiting for {what}\nworker log:\n{log}");
    }
}

fn files_under(root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.insert(p.strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    out
}

/// Every entry of a directory, by name.
fn entries(dir: &Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect()
}

/// Entries of the system temporary directory named like ours. Other
/// processes on the machine use that directory too, so only these can be
/// compared there; the full comparison is on the children's own TMPDIR.
fn system_tmp_cmr_entries() -> BTreeSet<String> {
    entries(&std::env::temp_dir())
        .into_iter()
        .filter(|n| n.starts_with("cmr"))
        .collect()
}

fn pid_alive(pid: u32) -> bool {
    Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn http(port: u16, path: &str, cookie: Option<&str>) -> (u16, String, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let cookie = cookie
        .map(|c| format!("Cookie: {c}\r\n"))
        .unwrap_or_default();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{cookie}Connection: close\r\n\r\n"
    )
    .unwrap();
    let mut buf = String::new();
    let _ = s.read_to_string(&mut buf);
    let (head, body) = buf.split_once("\r\n\r\n").unwrap_or((&buf, ""));
    let code = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (code, head.to_string(), body.to_string())
}

#[test]
fn end_to_end() {
    let real_cmr = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cmr"));
    let real_cmr_before = real_cmr.as_ref().map(|p| {
        std::fs::metadata(p)
            .ok()
            .map(|m| (m.len(), m.modified().ok()))
    });
    let system_tmp_before = system_tmp_cmr_entries();
    // The default chain is ["claude", "none"]; with no `claude` on this
    // PATH it must fall back to `none`. Never run a real `claude`.
    assert!(
        !Path::new("/usr/bin/claude").exists() && !Path::new("/bin/claude").exists(),
        "a `claude` binary on /usr/bin or /bin would be used; refusing to run"
    );

    let w = World::new();
    let tmp_before = entries(&w.tmp);

    // 1. Install.
    let out = w.cmr(&["install", "--config-dir", w.config.to_str().unwrap()]);
    assert!(out.contains("installed the cmr plugin"), "{out}");
    let installed: Value = serde_json::from_str(
        &std::fs::read_to_string(w.config.join("plugins/installed_plugins.json")).unwrap(),
    )
    .unwrap();
    let plugin = PathBuf::from(
        installed["plugins"]["cmr@cmr"][0]["installPath"]
            .as_str()
            .unwrap(),
    );
    let hooks: Value =
        serde_json::from_str(&std::fs::read_to_string(plugin.join("hooks/hooks.json")).unwrap())
            .unwrap();
    let command_for = |event: &str, tool: Option<&str>, source: Option<&str>| -> Option<String> {
        for group in hooks["hooks"][event].as_array()? {
            let matcher = group["matcher"].as_str().unwrap_or("*");
            let subject = tool.or(source).unwrap_or("");
            let hit =
                matcher == "*" || matcher.is_empty() || matcher.split('|').any(|m| m == subject);
            if hit {
                return group["hooks"][0]["command"].as_str().map(String::from);
            }
        }
        None
    };

    // 2. The scripted session through the installed hook commands.
    let mut names: Vec<PathBuf> = std::fs::read_dir(FIXTURES)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    names.sort();
    assert_eq!(names.len(), 10);
    let mut ran = 0;
    for path in &names {
        let text = std::fs::read_to_string(path)
            .unwrap()
            .replace("{{CWD}}", &w.project.display().to_string())
            .replace("{{SESSION}}", "e2e-session")
            .replace("{{TRANSCRIPT}}", &w.transcript.display().to_string());
        let v: Value = serde_json::from_str(&text).unwrap();
        let event = v["hook_event_name"].as_str().unwrap();
        let Some(cmd) = command_for(event, v["tool_name"].as_str(), v["source"].as_str()) else {
            continue;
        };
        let out = w.run_hook(&cmd, &text);
        if event == "SessionStart" {
            assert_eq!(out["hookSpecificOutput"]["hookEventName"], "SessionStart");
        }
        ran += 1;
    }
    assert_eq!(ran, 10, "every fixture matched an installed hook");
    w.wait_for(60, "the worker to drain the queue and summarize", || {
        w.data.join("memory.db").exists()
            && w.db_count(
                "SELECT COUNT(*) FROM pending_work WHERE status IN ('pending','processing')",
            ) == 0
            && w.db_count("SELECT COUNT(*) FROM summaries") >= 1
    });
    assert!(w.db_count("SELECT COUNT(*) FROM observations") >= 3);
    let status = w.cmr(&["worker", "status"]);
    assert!(status.contains("providers: none"), "{status}");
    assert!(
        status.contains("not found"),
        "the fallback is explained: {status}"
    );

    // A second session starts with the first one's memory.
    let start = command_for("SessionStart", None, Some("startup")).unwrap();
    let out = w.run_hook(
        &start,
        &json!({"hook_event_name": "SessionStart", "session_id": "e2e-2", "source": "startup",
                "cwd": w.project.display().to_string()})
        .to_string(),
    );
    let ctx = out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(ctx.contains("shop"), "{ctx}");

    // 3. Search through the CLI and through the installed MCP server.
    let found = w.cmr(&["search", "login"]);
    assert!(found.contains("Found"), "{found}");
    let mcp: Value =
        serde_json::from_str(&std::fs::read_to_string(plugin.join(".mcp.json")).unwrap()).unwrap();
    let server = &mcp["mcpServers"]["cmr"];
    let mut c = Command::new(server["command"].as_str().unwrap());
    w.env(&mut c);
    let mut child = c
        .args(
            server["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap()),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut rpc = |msg: Value| -> Value {
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let init = rpc(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "cmr");
    let tools = rpc(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for t in ["search", "timeline", "get_observations", "save_memory"] {
        assert!(names.contains(&t), "{t}");
    }
    let r = rpc(
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "search", "arguments": {"query": "login"}}}),
    );
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Found"), "{text}");
    drop(rpc);
    drop(stdin);
    let _ = child.wait();

    // 4. The viewer's API, through the link `cmr viewer` prints.
    let link = w.cmr(&["viewer", "--no-open"]);
    let url = link.lines().next().unwrap();
    let rest = url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, query) = rest.split_once('/').unwrap();
    let port: u16 = port.parse().unwrap();
    let (code, head, _) = http(port, &format!("/{query}"), None);
    assert_eq!(code, 303, "{head}");
    let cookie = head
        .lines()
        .find_map(|l| {
            l.strip_prefix("set-cookie: ")
                .or(l.strip_prefix("Set-Cookie: "))
        })
        .and_then(|c| c.split(';').next())
        .unwrap()
        .to_string();
    let (code, _, body) = http(port, "/api/v1/viewer/overview", Some(&cookie));
    assert_eq!(code, 200, "{body}");
    let o: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(o["projects"][0]["name"], "shop");
    let (code, _, page) = http(port, "/", Some(&cookie));
    assert_eq!(code, 200);
    assert!(page.contains("cmr memory"));
    assert_eq!(http(port, "/api/v1/viewer/overview", None).0, 401);

    // 5. Import a claude-mem database built by claude-mem's own code.
    let cm = w.home.join("old-claude-mem");
    std::fs::create_dir_all(&cm).unwrap();
    rusqlite::Connection::open(cm.join("claude-mem.db"))
        .unwrap()
        .execute_batch(SEEDED)
        .unwrap();
    let out = w.cmr(&["import", "claude-mem", cm.to_str().unwrap()]);
    assert!(out.contains("observations: 4 new"), "{out}");
    let out = w.cmr(&["import", "claude-mem", cm.to_str().unwrap()]);
    assert!(out.contains("observations: 0 new"), "{out}");
    let found = w.cmr(&["search", "cookie", "--project", "shop"]);
    assert!(found.contains("cookie"), "{found}");
    std::fs::remove_dir_all(&cm).unwrap();

    // 6. Uninstall: the plugin goes, memory stays; --purge removes memory.
    let pid: u32 = serde_json::from_str::<Value>(
        &std::fs::read_to_string(w.data.join("worker.json")).unwrap(),
    )
    .unwrap()["pid"]
        .as_u64()
        .unwrap() as u32;
    w.cmr(&["uninstall", "--config-dir", w.config.to_str().unwrap()]);
    assert!(w.data.join("memory.db").exists());
    w.cmr(&[
        "uninstall",
        "--config-dir",
        w.config.to_str().unwrap(),
        "--purge",
    ]);

    // 7. Nothing left behind.
    assert!(!w.data.exists(), "the data directory was purged");
    let start = Instant::now();
    while pid_alive(pid) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!pid_alive(pid), "the worker (pid {pid}) is still running");
    let left: BTreeSet<String> = files_under(&w.home);
    let expected: BTreeSet<String> = [
        ".claude/settings.json",
        ".claude/plugins/installed_plugins.json",
        ".claude/plugins/known_marketplaces.json",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    assert_eq!(left, expected, "files left in HOME");
    for f in &expected {
        let text = std::fs::read_to_string(w.home.join(f)).unwrap();
        assert!(!text.contains("cmr"), "{f} still names cmr: {text}");
    }
    assert_eq!(
        entries(&w.tmp),
        tmp_before,
        "entries left in the children's temporary directory"
    );
    assert_eq!(
        system_tmp_cmr_entries(),
        system_tmp_before,
        "cmr entries left in the system temp dir"
    );
    let real_cmr_after = real_cmr.as_ref().map(|p| {
        std::fs::metadata(p)
            .ok()
            .map(|m| (m.len(), m.modified().ok()))
    });
    assert_eq!(real_cmr_before, real_cmr_after, "the real ~/.cmr changed");
}
