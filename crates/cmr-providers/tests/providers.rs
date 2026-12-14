//! Provider tests against a local stub HTTP server and a stub `claude`
//! script. No network, no API key, never the real `claude`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use cmr_core::config::ProviderConfig;
use cmr_core::jobs::{ObservationJob, SummaryJob};
use cmr_core::Mode;
use cmr_providers::claude_cli::ClaudeCli;
use cmr_providers::openai::OpenAiCompatible;
use cmr_providers::{Compressor, ModelCompressor, Observed, ProviderError, Summarized};
use serde_json::{json, Value};

const GOOD_OBS: &str = "<observation><type>feature</type><title>Login uses PKCE</title><narrative>Added PKCE.</narrative><concepts><concept>how-it-works</concept></concepts><files_modified><file>src/auth.rs</file></files_modified></observation>";
const GOOD_SUMMARY: &str =
    "<summary><request>Fix login</request><completed>Login fixed</completed></summary>";

#[derive(Clone)]
struct Stub {
    replies: Arc<Vec<(u16, String)>>,
    calls: Arc<AtomicUsize>,
    last_body: Arc<std::sync::Mutex<Value>>,
    delay: Duration,
}

async fn handler(State(s): State<Stub>, Json(body): Json<Value>) -> Response {
    let n = s.calls.fetch_add(1, Ordering::SeqCst);
    *s.last_body.lock().unwrap() = body;
    tokio::time::sleep(s.delay).await;
    let (status, content) = s.replies[n.min(s.replies.len() - 1)].clone();
    if status != 200 {
        return (StatusCode::from_u16(status).unwrap(), content).into_response();
    }
    Json(json!({"choices": [{"message": {"role": "assistant", "content": content}}]}))
        .into_response()
}

async fn stub(replies: Vec<(u16, &str)>, delay: Duration) -> (String, Stub) {
    let s = Stub {
        replies: Arc::new(
            replies
                .into_iter()
                .map(|(c, t)| (c, t.to_string()))
                .collect(),
        ),
        calls: Arc::new(AtomicUsize::new(0)),
        last_body: Arc::new(std::sync::Mutex::new(Value::Null)),
        delay,
    };
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(s.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/v1"), s)
}

fn compressor(base: &str, timeout: Duration) -> ModelCompressor<OpenAiCompatible> {
    let pc = ProviderConfig {
        kind: "openai-compatible".into(),
        base_url: Some(base.into()),
        model: Some("stub-model".into()),
        ..Default::default()
    };
    ModelCompressor {
        model: OpenAiCompatible::new("stub", &pc, timeout).unwrap(),
        mode: Mode::code(),
    }
}

fn job() -> ObservationJob {
    ObservationJob {
        tool_name: "Edit".into(),
        tool_input: json!({"file_path": "src/auth.rs"}),
        tool_response: json!("ok"),
        occurred_at_epoch: 1_700_000_000_000,
        ..Default::default()
    }
}

#[tokio::test]
async fn openai_success() {
    let (base, s) = stub(vec![(200, GOOD_OBS)], Duration::ZERO).await;
    let c = compressor(&base, Duration::from_secs(5));
    assert_eq!(c.id(), "stub:stub-model");
    match c.observe(&job()).await.unwrap() {
        Observed::Observations(o) => {
            assert_eq!(o[0].title.as_deref(), Some("Login uses PKCE"));
            assert_eq!(o[0].files_modified, vec!["src/auth.rs"]);
        }
        other => panic!("{other:?}"),
    }
    let body = s.last_body.lock().unwrap().clone();
    assert_eq!(body["model"], "stub-model");
    assert_eq!(body["messages"][0]["role"], "system");
    assert!(body["messages"][1]["content"]
        .as_str()
        .unwrap()
        .contains("<what_happened>Edit</what_happened>"));
}

#[tokio::test]
async fn openai_bad_output_retried_once() {
    let (base, s) = stub(vec![(200, "Skipping."), (200, GOOD_OBS)], Duration::ZERO).await;
    let c = compressor(&base, Duration::from_secs(5));
    assert!(matches!(
        c.observe(&job()).await.unwrap(),
        Observed::Observations(_)
    ));
    assert_eq!(s.calls.load(Ordering::SeqCst), 2);
    // The retry restates the schema.
    let body = s.last_body.lock().unwrap().clone();
    assert!(body["messages"][1]["content"]
        .as_str()
        .unwrap()
        .contains("Your previous reply used tags"));

    let (base, s) = stub(vec![(200, "nope")], Duration::ZERO).await;
    let c = compressor(&base, Duration::from_secs(5));
    assert!(matches!(
        c.observe(&job()).await,
        Err(ProviderError::BadOutput(_))
    ));
    assert_eq!(s.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn openai_skip_and_summary() {
    let (base, _) = stub(
        vec![(200, "<skip_summary reason=\"noise\" />")],
        Duration::ZERO,
    )
    .await;
    let c = compressor(&base, Duration::from_secs(5));
    assert_eq!(
        c.observe(&job()).await.unwrap(),
        Observed::Skipped(Some("noise".into()))
    );

    let (base, _) = stub(vec![(200, GOOD_SUMMARY)], Duration::ZERO).await;
    let c = compressor(&base, Duration::from_secs(5));
    match c.summarize(&SummaryJob::default()).await.unwrap() {
        Summarized::Summary(s) => assert_eq!(s.completed.as_deref(), Some("Login fixed")),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn openai_errors() {
    let (base, _) = stub(vec![(429, "slow down")], Duration::ZERO).await;
    assert!(matches!(
        compressor(&base, Duration::from_secs(5))
            .observe(&job())
            .await,
        Err(ProviderError::RateLimited { .. })
    ));
    let (base, _) = stub(vec![(401, "bad key")], Duration::ZERO).await;
    assert!(matches!(
        compressor(&base, Duration::from_secs(5))
            .observe(&job())
            .await,
        Err(ProviderError::Auth(_))
    ));
    let (base, _) = stub(vec![(200, GOOD_OBS)], Duration::from_secs(3)).await;
    assert!(matches!(
        compressor(&base, Duration::from_millis(300))
            .observe(&job())
            .await,
        Err(ProviderError::Timeout)
    ));
    // Nothing listens on port 9 of localhost.
    assert!(matches!(
        compressor("http://127.0.0.1:9/v1", Duration::from_secs(5))
            .observe(&job())
            .await,
        Err(ProviderError::Unavailable(_))
    ));
}

#[cfg(unix)]
fn stub_script(dir: &std::path::Path, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("claude-stub");
    std::fs::write(&path, format!("#!/bin/sh\ncat > \"$(dirname \"$0\")/stdin.txt\"\nprintf '%s\\n' \"$@\" > \"$(dirname \"$0\")/args.txt\"\necho \"$CMR_INTERNAL\" > \"$(dirname \"$0\")/env.txt\"\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.display().to_string()
}

#[cfg(unix)]
fn cli(command: String, timeout: Duration) -> ModelCompressor<ClaudeCli> {
    let pc = ProviderConfig {
        kind: "claude-cli".into(),
        command: Some(command),
        model: Some("haiku".into()),
        ..Default::default()
    };
    ModelCompressor {
        model: ClaudeCli::new("claude", &pc, timeout),
        mode: Mode::code(),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn claude_cli_stub_success() {
    let dir = tempfile::tempdir().unwrap();
    let reply =
        serde_json::to_string(&json!({"type": "result", "is_error": false, "result": GOOD_OBS}))
            .unwrap();
    let script = stub_script(dir.path(), &format!("cat <<'EOF'\n{reply}\nEOF"));
    let c = cli(script, Duration::from_secs(10));
    assert!(matches!(
        c.observe(&job()).await.unwrap(),
        Observed::Observations(_)
    ));
    let args = std::fs::read_to_string(dir.path().join("args.txt")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(
        &args[..5],
        ["-p", "--output-format", "json", "--model", "haiku"]
    );
    // The observer's lockdown reaches the child's argv (each flag one token).
    for want in [
        "--tools=",
        "--permission-mode=dontAsk",
        "--setting-sources=",
        "--strict-mcp-config",
        "--max-turns=1",
    ] {
        assert!(args.contains(&want), "child argv lacks {want}: {args:?}");
    }
    assert!(args
        .iter()
        .any(|a| a.starts_with("--disallowedTools=") && a.contains("Bash") && a.contains("Read")));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("env.txt"))
            .unwrap()
            .trim(),
        "1"
    );
    let stdin = std::fs::read_to_string(dir.path().join("stdin.txt")).unwrap();
    assert!(stdin.contains("<what_happened>Edit</what_happened>"));
}

/// The observer runs in a fresh 0700 directory that is gone after the run,
/// whether the run succeeded, failed or timed out.
#[cfg(unix)]
#[tokio::test]
async fn claude_cli_workdir_is_private_and_removed() {
    let reply =
        serde_json::to_string(&json!({"type": "result", "is_error": false, "result": GOOD_OBS}))
            .unwrap();
    // The stub records its working directory and that directory's mode in
    // one file, written whole (a temporary file, then a rename), before its
    // body runs: the record is either complete or absent.
    // GNU stat is tried first: on Linux `stat -f` means the file system and
    // succeeds with other output, while BSD stat rejects `-c` and falls through.
    let record = |body: &str| {
        format!(
            "d=\"$(dirname \"$0\")\"\n{{ pwd -P; stat -c %a . 2>/dev/null || stat -f %Lp .; }} > \"$d/record.tmp\" && mv \"$d/record.tmp\" \"$d/record.txt\"\n{body}"
        )
    };
    for (body, timed_out) in [
        (format!("cat <<'EOF'\n{reply}\nEOF"), false),
        ("echo boom >&2; exit 1".to_string(), false),
        ("sleep 30".to_string(), true),
    ] {
        let mut timeout = if timed_out {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(60)
        };
        // On a loaded machine the timeout can kill the child before it has
        // written its record. Such a run must still have timed out (checked
        // on every try); it is then repeated with twice the timeout until
        // the record is there.
        let (_dir, record_text) = loop {
            let dir = tempfile::tempdir().unwrap();
            let script = stub_script(dir.path(), &record(&body));
            let result = cli(script, timeout).observe(&job()).await;
            if timed_out {
                assert!(matches!(result, Err(ProviderError::Timeout)), "{result:?}");
            }
            match std::fs::read_to_string(dir.path().join("record.txt")) {
                Ok(r) => break (dir, r),
                Err(_) if timed_out && timeout < Duration::from_secs(60) => timeout *= 2,
                Err(e) => panic!("the stub wrote no record after {body:?}: {e}"),
            }
        };
        let mut lines = record_text.lines();
        let cwd = std::path::PathBuf::from(lines.next().unwrap_or_default().trim());
        let mode = lines.next().unwrap_or_default().trim();
        let name = cwd.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("cmr-observer-"), "{cwd:?}");
        // Not the old predictable cmr-observer-<pid>.
        assert_ne!(name, format!("cmr-observer-{}", std::process::id()));
        assert_eq!(mode, "700", "mode of {cwd:?}");
        // Give a killed child a moment; the directory is removed by then.
        for _ in 0..50 {
            if !cwd.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!cwd.exists(), "{cwd:?} left behind after {body:?}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn claude_cli_stub_errors() {
    let dir = tempfile::tempdir().unwrap();
    let script = stub_script(
        dir.path(),
        "echo '{\"is_error\": true, \"result\": \"Claude AI usage limit reached\"}'; exit 1",
    );
    assert!(matches!(
        cli(script, Duration::from_secs(10)).observe(&job()).await,
        Err(ProviderError::Quota(_))
    ));
    let dir = tempfile::tempdir().unwrap();
    let script = stub_script(dir.path(), "sleep 30");
    let t = std::time::Instant::now();
    assert!(matches!(
        cli(script, Duration::from_millis(500))
            .observe(&job())
            .await,
        Err(ProviderError::Timeout)
    ));
    assert!(t.elapsed() < Duration::from_secs(5));
    // extra_args that would give tools back are refused, and the child is
    // never started.
    // `--` would make every lockdown flag after it a prompt operand, and
    // flags such as `--chrome` add tools without naming a locked flag.
    for extra in [
        vec!["--permission-mode", "bypassPermissions"],
        vec!["--"],
        vec!["--effort", "low", "--"],
        vec!["--chrome"],
        vec!["--worktree"],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let script = stub_script(dir.path(), "echo should-not-run");
        let pc = ProviderConfig {
            kind: "claude-cli".into(),
            command: Some(script),
            extra_args: extra.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        let c = ModelCompressor {
            model: ClaudeCli::new("claude", &pc, Duration::from_secs(5)),
            mode: Mode::code(),
        };
        match c.observe(&job()).await {
            Err(ProviderError::Unavailable(m)) => assert!(m.contains("extra_args refused"), "{m}"),
            other => panic!("{extra:?} not refused: {:?}", other.map(|_| ())),
        }
        assert!(
            !dir.path().join("args.txt").exists(),
            "{extra:?} started the child"
        );
    }
    assert!(matches!(
        cli("/nonexistent/claude".into(), Duration::from_secs(1))
            .observe(&job())
            .await,
        Err(ProviderError::Unavailable(_))
    ));
}

#[test]
fn chain_skips_missing_claude() {
    let mut cfg = cmr_core::Config::default();
    cfg.provider.named.insert(
        "claude".into(),
        ProviderConfig {
            command: Some("/nonexistent/claude".into()),
            ..Default::default()
        },
    );
    let chain = cmr_providers::build_chain(&cfg, &Mode::code());
    let names: Vec<_> = chain.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["none"]);
    assert!(chain.notes[0].contains("not found"));
}

/// `oauth_token_file`: the token reaches the child as
/// CLAUDE_CODE_OAUTH_TOKEN (trimmed); a missing or empty file is an auth
/// error and the child is not run.
#[cfg(unix)]
#[tokio::test]
async fn claude_cli_passes_the_oauth_token_file() {
    let dir = tempfile::tempdir().unwrap();
    let reply =
        serde_json::to_string(&json!({"type": "result", "is_error": false, "result": GOOD_OBS}))
            .unwrap();
    let script = stub_script(
        dir.path(),
        &format!(
            "printf '%s' \"$CLAUDE_CODE_OAUTH_TOKEN\" > \"$(dirname \"$0\")/token.txt\"\ncat <<'EOF'\n{reply}\nEOF"
        ),
    );
    let token_file = dir.path().join("oauth-token");
    std::fs::write(&token_file, "sk-ant-oat01-test\n").unwrap();
    let with = |file: String| {
        let pc = ProviderConfig {
            kind: "claude-cli".into(),
            command: Some(script.clone()),
            model: Some("haiku".into()),
            oauth_token_file: Some(file),
            ..Default::default()
        };
        ModelCompressor {
            model: ClaudeCli::new("claude", &pc, Duration::from_secs(10)),
            mode: Mode::code(),
        }
    };
    let c = with(token_file.display().to_string());
    assert!(matches!(
        c.observe(&job()).await.unwrap(),
        Observed::Observations(_)
    ));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("token.txt")).unwrap(),
        "sk-ant-oat01-test"
    );

    std::fs::remove_file(dir.path().join("token.txt")).unwrap();
    for bad in ["missing-token", "empty-token"] {
        if bad == "empty-token" {
            std::fs::write(dir.path().join(bad), " \n").unwrap();
        }
        let c = with(dir.path().join(bad).display().to_string());
        assert!(
            matches!(c.observe(&job()).await, Err(ProviderError::Auth(_))),
            "{bad}"
        );
    }
    assert!(!dir.path().join("token.txt").exists(), "child not run");

    // Without the option, the child gets no token from cmr.
    let c = cli(script.clone(), Duration::from_secs(10));
    c.observe(&job()).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("token.txt")).unwrap(),
        ""
    );
}

/// mem0-style duplicates: with similar memories shown, `<duplicate_of />`
/// names them; numbers outside the list are ignored; new observations win;
/// without a list the tag means nothing (asked again, then bad output).
#[tokio::test]
async fn duplicate_of_names_a_shown_memory() {
    let with_list = || ObservationJob {
        similar_memories: vec!["(discovery) A".into(), "(change) B".into()],
        ..job()
    };
    let (base, s) = stub(vec![(200, "<duplicate_of id=\"2\" />")], Duration::ZERO).await;
    let c = compressor(&base, Duration::from_secs(5));
    assert_eq!(
        c.observe(&with_list()).await.unwrap(),
        Observed::Duplicates(vec![2])
    );
    let prompt = s.last_body.lock().unwrap()["messages"][1]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(prompt
        .contains("<existing_memories>\n[1] (discovery) A\n[2] (change) B\n</existing_memories>"));
    assert!(prompt.contains("or <duplicate_of id=\"N\" /> if it only repeats"));

    // A number not in the list is not a duplicate; with a skip it skips.
    let (base, _) = stub(
        vec![(
            200,
            "<duplicate_of id=\"7\" /><skip_summary reason=\"noise\" />",
        )],
        Duration::ZERO,
    )
    .await;
    assert_eq!(
        compressor(&base, Duration::from_secs(5))
            .observe(&with_list())
            .await
            .unwrap(),
        Observed::Skipped(Some("noise".into()))
    );

    // Observations and a duplicate tag together: the observations count.
    let both = format!("<duplicate_of id=\"1\" />{GOOD_OBS}");
    let (base, _) = stub(vec![(200, both.as_str())], Duration::ZERO).await;
    assert!(matches!(
        compressor(&base, Duration::from_secs(5))
            .observe(&with_list())
            .await
            .unwrap(),
        Observed::Observations(_)
    ));

    // No list: the tag is not an answer, and the prompt has no list.
    let (base, s) = stub(vec![(200, "<duplicate_of id=\"1\" />")], Duration::ZERO).await;
    assert!(matches!(
        compressor(&base, Duration::from_secs(5))
            .observe(&job())
            .await,
        Err(ProviderError::BadOutput(_))
    ));
    let prompt = s.last_body.lock().unwrap()["messages"][1]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!prompt.contains("existing_memories") && !prompt.contains("duplicate_of"));
}
