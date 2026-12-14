//! Test harness: runs the real `cmr` binary with a temporary HOME and data
//! directory, a PATH without `claude`, and an explicit provider chain. Any
//! worker a test starts is killed when the harness is dropped.

#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

pub const BIN: &str = env!("CARGO_BIN_EXE_cmr");

pub struct Env {
    pub tmp: tempfile::TempDir,
    pub home: PathBuf,
    pub data: PathBuf,
    pub project: PathBuf,
    /// Extra environment for every command (remote-mode tokens).
    pub extra_env: Vec<(String, String)>,
}

impl Env {
    /// A fresh environment with a git-like project directory and `config`
    /// as config.toml. The config must set `provider.chain`.
    pub fn new(config: &str) -> Env {
        assert!(
            config.contains("chain"),
            "tests must set the provider chain"
        );
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let data = tmp.path().join("data");
        let project = tmp.path().join("work").join("shop");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(project.join("src")).unwrap();
        // Big enough for PreToolUse file context (1,500 bytes).
        std::fs::write(project.join("src/login.rs"), "// login\n".repeat(300)).unwrap();
        std::fs::write(data.join("config.toml"), config).unwrap();
        Env {
            tmp,
            home,
            data,
            project,
            extra_env: Vec::new(),
        }
    }

    pub fn cmd(&self) -> Command {
        let mut c = Command::new(BIN);
        c.env_clear()
            .env("HOME", &self.home)
            .env("CLAUDE_CONFIG_DIR", self.home.join(".claude"))
            .env("CMR_DATA_DIR", &self.data)
            // No `claude` here, ever.
            .env("PATH", "/usr/bin:/bin")
            .env("TZ", "UTC")
            .envs(self.extra_env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .current_dir(&self.project);
        c
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }

    /// Runs a hook with `stdin`, checks exit 0 and one JSON line, returns it.
    pub fn hook_raw(&self, event: &str, stdin: &str) -> Value {
        let mut child = self
            .cmd()
            .args(["hook", "claude-code", event])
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
        assert!(out.status.success(), "hook {event} exited {:?}", out.status);
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(text.lines().count(), 1, "hook {event} printed {text:?}");
        serde_json::from_str(text.trim()).unwrap()
    }

    /// Runs a fixture from tests/fixtures/session with placeholders filled.
    pub fn hook_fixture(&self, file: &str, session: &str) -> Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/session")
            .join(file);
        let text = std::fs::read_to_string(path).unwrap();
        let text = text
            .replace("{{CWD}}", &self.project.display().to_string())
            .replace("{{SESSION}}", session)
            .replace(
                "{{TRANSCRIPT}}",
                &self
                    .tmp
                    .path()
                    .join("transcript.jsonl")
                    .display()
                    .to_string(),
            );
        let v: Value = serde_json::from_str(&text).unwrap();
        let event = v["hook_event_name"].as_str().unwrap().to_string();
        self.hook_raw(&event, &text)
    }

    pub fn db(&self) -> rusqlite::Connection {
        let c = rusqlite::Connection::open(self.data.join("memory.db")).unwrap();
        c.busy_timeout(Duration::from_secs(5)).unwrap();
        c
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.db().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    pub fn open_items(&self) -> i64 {
        self.count("SELECT COUNT(*) FROM pending_work WHERE status IN ('pending','processing')")
    }

    pub fn worker_pid(&self) -> Option<u32> {
        let text = std::fs::read_to_string(self.data.join("worker.json")).ok()?;
        let v: Value = serde_json::from_str(&text).ok()?;
        v["pid"].as_u64().map(|p| p as u32)
    }

    pub fn worker_port(&self) -> Option<u16> {
        let text = std::fs::read_to_string(self.data.join("worker.json")).ok()?;
        let v: Value = serde_json::from_str(&text).ok()?;
        v["port"].as_u64().map(|p| p as u16)
    }

    pub fn token(&self) -> String {
        std::fs::read_to_string(self.data.join("token"))
            .unwrap()
            .trim()
            .to_string()
    }

    pub fn worker_running(&self) -> bool {
        String::from_utf8(self.run(&["worker", "status"]).stdout)
            .unwrap()
            .contains("worker: running")
    }

    /// Waits until `f` is true or panics after `secs`.
    pub fn wait_for(&self, secs: u64, what: &str, mut f: impl FnMut() -> bool) {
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

    pub fn kill_worker(&self, signal: &str) {
        if let Some(pid) = self.worker_pid() {
            let _ = Command::new("/bin/kill")
                .args([signal, &pid.to_string()])
                .status();
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // Never leave a worker behind.
        if let Some(pid) = self.worker_pid() {
            let _ = Command::new("/bin/kill")
                .args(["-9", &pid.to_string()])
                .status();
        }
    }
}

/// A stub OpenAI-compatible server on a random port, in its own thread.
pub struct StubServer {
    pub base_url: String,
    pub calls: Arc<AtomicUsize>,
    pub prompts: Arc<Mutex<Vec<String>>>,
    _rt: std::thread::JoinHandle<()>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Drop for StubServer {
    fn drop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
    }
}

#[derive(Clone)]
struct StubState {
    calls: Arc<AtomicUsize>,
    prompts: Arc<Mutex<Vec<String>>>,
    delay: Duration,
    status: u16,
    /// Answer `<duplicate_of id="N" />` when the prompt lists a memory with
    /// the title this event would get (a model that spots repeats).
    dedup: bool,
}

async fn stub_handler(
    axum::extract::State(s): axum::extract::State<StubState>,
    axum::Json(body): axum::Json<Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    s.calls.fetch_add(1, Ordering::SeqCst);
    let user = body["messages"][1]["content"]
        .as_str()
        .unwrap_or("")
        .to_string();
    s.prompts.lock().unwrap().push(user.clone());
    tokio::time::sleep(s.delay).await;
    if s.status != 200 {
        return (
            axum::http::StatusCode::from_u16(s.status).unwrap(),
            "stub error",
        )
            .into_response();
    }
    let reply = if user.contains("PROGRESS SUMMARY") {
        "<summary><request>Fix the login timeout</request><investigated>src/login.rs</investigated><learned>The timeout was 5 seconds</learned><completed>Raised the login timeout to 30 seconds</completed><next_steps>None</next_steps></summary>".to_string()
    } else {
        let tool = user
            .split("<what_happened>")
            .nth(1)
            .and_then(|s| s.split("</what_happened>").next())
            .unwrap_or("Tool")
            .to_string();
        // Make titles unique per event, so identical events are not
        // merged by the content-hash dedup.
        let arg = user
            .split("\"command\": \"")
            .nth(1)
            .or_else(|| user.split("\"file_path\": \"").nth(1))
            .and_then(|s| s.split('"').next())
            .unwrap_or("")
            .to_string();
        let title = format!("Stub saw {tool} {arg}");
        let listed = user
            .split("<existing_memories>")
            .nth(1)
            .and_then(|s| s.split("</existing_memories>").next())
            .unwrap_or("")
            .lines()
            .find(|l| l.ends_with(&format!(") {title}")))
            .and_then(|l| l.strip_prefix('['))
            .and_then(|l| l.split(']').next())
            .map(str::to_string);
        if let (true, Some(n)) = (s.dedup, listed) {
            return axum::Json(
                serde_json::json!({"choices": [{"message": {"role": "assistant",
                "content": format!("<duplicate_of id=\"{n}\" />")}}]}),
            )
            .into_response();
        }
        format!(
            "<observation><type>discovery</type><title>{title}</title><narrative>The stub model observed {tool}.</narrative><concepts><concept>how-it-works</concept></concepts></observation>"
        )
    };
    axum::Json(
        serde_json::json!({"choices": [{"message": {"role": "assistant", "content": reply}}]}),
    )
    .into_response()
}

impl StubServer {
    pub fn start(delay: Duration, status: u16) -> StubServer {
        Self::start_with(delay, status, false)
    }

    /// A stub that answers `<duplicate_of />` for events it already saw.
    pub fn start_dedup() -> StubServer {
        Self::start_with(Duration::ZERO, 200, true)
    }

    fn start_with(delay: Duration, status: u16, dedup: bool) -> StubServer {
        let calls = Arc::new(AtomicUsize::new(0));
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let state = StubState {
            calls: calls.clone(),
            prompts: prompts.clone(),
            delay,
            status,
            dedup,
        };
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let handle = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let app = axum::Router::new()
                    .route("/v1/chat/completions", axum::routing::post(stub_handler))
                    .with_state(state);
                let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                addr_tx.send(l.local_addr().unwrap()).unwrap();
                axum::serve(l, app)
                    .with_graceful_shutdown(async {
                        let _ = stop_rx.await;
                    })
                    .await
                    .unwrap();
            });
        });
        let addr = addr_rx.recv().unwrap();
        StubServer {
            base_url: format!("http://{addr}/v1"),
            calls,
            prompts,
            _rt: handle,
            stop: Some(stop_tx),
        }
    }
}

pub fn none_config() -> String {
    "[provider]\nchain = [\"none\"]\n[worker]\nidle_exit_secs = 30\n".to_string()
}

pub fn stub_config(base_url: &str, concurrency: usize) -> String {
    format!(
        "[provider]\nchain = [\"stub\"]\ntimeout_secs = 20\n[provider.stub]\nkind = \"openai-compatible\"\nbase_url = \"{base_url}\"\nmodel = \"stub-model\"\n[queue]\nconcurrency = {concurrency}\nlease_secs = 30\n[worker]\nidle_exit_secs = 30\n"
    )
}

/// The scripted session of step 2: one prompt, a Read, a failed Bash, an
/// Edit, a passing Bash, a TodoWrite (skipped), Stop and SessionEnd.
pub const FIXTURES: &[&str] = &[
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

/// Runs the scripted session through the real hooks and waits until the
/// worker they start has drained the queue and stored a summary.
/// Returns what the first SessionStart printed.
pub fn run_scripted_session(env: &Env, session: &str) -> Value {
    let mut start = Value::Null;
    for f in FIXTURES {
        let out = env.hook_fixture(f, session);
        if *f == "01-session-start.json" {
            assert_eq!(out["hookSpecificOutput"]["hookEventName"], "SessionStart");
            start = out;
        } else {
            // Every other event answers with claude-mem's empty envelope.
            assert_eq!(out, serde_json::json!({}), "{f}");
        }
    }
    env.wait_for(30, "the queue to drain and a summary", || {
        env.open_items() == 0 && env.count("SELECT COUNT(*) FROM summaries") >= 1
    });
    start
}

/// Config for the shared fixture: no model provider, raw tool events kept
/// (for `get_tool_uses`), and the given embedder (`off` or `fake`).
pub fn fixture_config(embedder: &str) -> String {
    format!(
        "[provider]\nchain = [\"none\"]\n[capture]\nraw_tool_events = true\n[search]\nembedder = \"{embedder}\"\n[worker]\nidle_exit_secs = 30\n"
    )
}

/// A data directory filled by the scripted session (the shared fixture of
/// step 3). With the fake embedder it also waits for every vector. The
/// worker is stopped before returning, so tests see a quiet database.
pub fn filled(embedder: &str) -> Env {
    let env = Env::new(&fixture_config(embedder));
    run_scripted_session(&env, "sess-1");
    if embedder == "fake" {
        env.wait_for(30, "vectors for every record", || {
            env.count("SELECT COUNT(*) FROM embeddings WHERE model = 'fake-64'")
                == env.count("SELECT COUNT(*) FROM observations")
                    + env.count("SELECT COUNT(*) FROM summaries")
                    + env.count("SELECT COUNT(*) FROM user_prompts WHERE is_private = 0")
        });
    }
    let out = env.run(&["worker", "stop"]);
    assert!(out.status.success(), "{out:?}");
    env
}

/// One HTTP/1.1 request with any headers. Returns (status, head, body).
/// The body is read until the server closes the connection.
pub fn http(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, String, String) {
    use std::io::Read;
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let body = body.unwrap_or("");
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        req.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (status, head.to_string(), body.to_string())
}
