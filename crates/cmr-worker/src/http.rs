//! The worker's HTTP API and the web viewer.
//!
//! Every route except `GET /api/health` needs the token: as
//! `Authorization: Bearer <token>` (hooks, the CLI, remote clients), or as
//! the `cmr_token` cookie the viewer gets when it is opened with the link
//! `cmr viewer` prints (`/?token=...`; the page then drops the token from
//! the address bar). The cookie is `HttpOnly` and `SameSite=Strict`.
//!
//! Browser checks: an `Origin` header must be this server's own origin (the
//! `Host` it was reached at), so another web page cannot call the API; and
//! on a loopback bind the `Host` must be a loopback name, so a DNS
//! rebinding page cannot reach it under another name.

use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path as UrlPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use cmr_core::privacy::Redactor;
use cmr_core::project::{project_for, ProjectContext};
use cmr_hooks::{HookEnv, HookKind, RemoteHints};
use cmr_storage::{now_ms, Store, WorkStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{runner, WorkerState};

const COOKIE: &str = "cmr_token";

pub async fn serve(state: Arc<WorkerState>, listener: tokio::net::TcpListener) {
    let mut rx = state.shutdown.subscribe();
    let protected = Router::new()
        .route("/api/version", get(version))
        .route("/api/admin/shutdown", post(shutdown))
        .route("/api/v1/nudge", post(nudge))
        .route("/api/v1/status", get(status))
        .route("/api/v1/events", post(events))
        .route("/api/v1/mcp", post(mcp))
        .route("/api/context/inject", get(context_inject))
        .route("/assets/app.js", get(app_js))
        .route("/assets/style.css", get(style_css))
        .route("/stream", get(stream))
        .route("/api/v1/viewer/overview", get(v_overview))
        .route("/api/v1/viewer/feed", get(v_feed))
        .route("/api/v1/viewer/sessions", get(v_sessions))
        .route("/api/v1/viewer/session/{id}", get(v_session))
        .route("/api/v1/viewer/record/{id}", get(v_record))
        .route("/api/v1/viewer/search", get(v_search))
        .route("/api/v1/viewer/context", get(v_context))
        .route("/api/v1/viewer/queue", get(v_queue))
        .route("/api/v1/viewer/queue/retry", post(v_retry))
        .route("/api/v1/viewer/settings", get(v_settings))
        .route("/api/v1/viewer/logs", get(v_logs))
        .layer(middleware::from_fn_with_state(state.clone(), auth));
    let app = Router::new()
        .route("/api/health", get(health))
        .route("/", get(index))
        .merge(protected)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            browser_checks,
        ))
        .with_state(state.clone());
    let _ = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            while !*rx.borrow() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn is_loopback_bind(bind: &str) -> bool {
    bind == "localhost"
        || bind
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

fn host_is_loopback(host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    };
    matches!(name, "127.0.0.1" | "localhost" | "[::1]" | "::1")
}

/// Same-origin and Host checks for every route (health included).
async fn browser_checks(
    State(state): State<Arc<WorkerState>>,
    headers: HeaderMap,
    req: Request,
    next: Next,
) -> Response {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if is_loopback_bind(&state.config.worker.bind) && !host.is_empty() && !host_is_loopback(host) {
        return (StatusCode::FORBIDDEN, "host not allowed").into_response();
    }
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let same = !host.is_empty()
            && (origin == format!("http://{host}") || origin == format!("https://{host}"));
        if !same {
            return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
        }
    }
    next.run(req).await
}

/// The token from `Authorization: Bearer` or the viewer's cookie.
fn given_token(headers: &HeaderMap) -> Option<String> {
    if let Some(t) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    {
        return Some(t.trim().to_string());
    }
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v.to_string())
}

fn token_ok(state: &WorkerState, given: Option<&str>) -> bool {
    given.is_some_and(|g| constant_time_eq(g.as_bytes(), state.token.as_bytes()))
}

async fn auth(
    State(state): State<Arc<WorkerState>>,
    headers: HeaderMap,
    req: Request,
    next: Next,
) -> Response {
    if !token_ok(&state, given_token(&headers).as_deref()) {
        return (StatusCode::UNAUTHORIZED, "token required").into_response();
    }
    next.run(req).await
}

async fn health() -> Json<Value> {
    Json(json!({"status": "ok", "version": cmr_core::VERSION, "pid": std::process::id()}))
}

async fn version() -> Json<Value> {
    Json(json!({"version": cmr_core::VERSION}))
}

async fn shutdown(State(state): State<Arc<WorkerState>>) -> Json<Value> {
    state.request_shutdown();
    Json(json!({"ok": true}))
}

async fn nudge(State(state): State<Arc<WorkerState>>) -> Json<Value> {
    state.touch();
    state.wake.notify_waiters();
    state.embed_wake.notify_one();
    Json(json!({"ok": true}))
}

async fn status(State(state): State<Arc<WorkerState>>) -> Response {
    let stats = match runner::with_db(&state, |s| s.db().queue_stats()).await {
        Ok(s) => s,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let providers: Vec<String> = state
        .chain
        .entries
        .iter()
        .map(|e| e.compressor.id())
        .collect();
    Json(json!({
        "pid": std::process::id(),
        "version": cmr_core::VERSION,
        "started_at_epoch": state.started_at,
        "queue": stats,
        "busy": state.busy.load(Ordering::SeqCst),
        "providers": providers,
        "notes": state.chain.notes,
        "paused": runner::paused_snapshot(&state),
        "embedder": state.embed_note.lock().map(|n| n.clone()).unwrap_or_default(),
        "embed_backlog": state.embed_backlog.load(Ordering::SeqCst),
    }))
    .into_response()
}

fn hook_env(state: &WorkerState) -> HookEnv {
    HookEnv {
        data: state.data.clone(),
        config: state.config.clone(),
        mode: state.mode.clone(),
        redactor: Redactor::new(&state.config.privacy),
    }
}

#[derive(Deserialize)]
struct EventBody {
    event: String,
    payload: Value,
}

/// A hook event sent over HTTP (remote hooks, scripts). Runs the same
/// handler as the local hook, including stripping and redaction, and
/// returns the hook's output.
async fn events(State(state): State<Arc<WorkerState>>, Json(body): Json<EventBody>) -> Response {
    state.touch();
    let Some(kind) = HookKind::parse(&body.event) else {
        return (StatusCode::BAD_REQUEST, "unknown event").into_response();
    };
    let env = hook_env(&state);
    let payload = body.payload.to_string();
    let result = tokio::task::spawn_blocking(move || cmr_hooks::run(&env, kind, &payload)).await;
    match result {
        Ok(r) => {
            if r.queued {
                state.wake.notify_waiters();
            }
            Json(r.output).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct McpBody {
    /// The client's working directory (shown in tool output only).
    #[serde(default)]
    cwd: String,
    /// The client's project (`{"primary", "all", "root"}`), named on the
    /// client from its checkout.
    #[serde(default)]
    project: Value,
    /// One JSON-RPC message.
    message: Value,
}

/// One MCP JSON-RPC message from a remote `cmr mcp` (a laptop using a
/// shared server). Returns the JSON-RPC response, or 204 for a
/// notification.
async fn mcp(State(state): State<Arc<WorkerState>>, Json(body): Json<McpBody>) -> Response {
    state.touch();
    let st = state.clone();
    let r = tokio::task::spawn_blocking(move || -> Result<Option<Value>, String> {
        let embedder = st.query_embedder();
        let reranker = st.query_reranker();
        let mut ctx = cmr_mcp::ToolContext::load(st.data.clone(), PathBuf::from(body.cwd))?
            .with_embedder(embedder)
            .with_reranker(reranker);
        ctx.project_override =
            RemoteHints::from_json(&json!({ "project": body.project })).and_then(|h| h.project);
        Ok(cmr_mcp::handle(&ctx, &body.message))
    })
    .await;
    match r {
        Ok(Ok(Some(v))) => Json(v).into_response(),
        Ok(Ok(None)) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct ContextQuery {
    cwd: Option<String>,
}

async fn context_inject(
    State(state): State<Arc<WorkerState>>,
    Query(q): Query<ContextQuery>,
) -> Response {
    state.touch();
    let Some(cwd) = q.cwd.filter(|c| !c.is_empty()) else {
        return (StatusCode::BAD_REQUEST, "cwd is required").into_response();
    };
    let env = hook_env(&state);
    let project = project_for(std::path::Path::new(&cwd));
    let r = runner::with_db(&state, move |s| {
        cmr_hooks::context_text(&env, s, &project).map_err(cmr_storage::Error::Invalid)
    })
    .await;
    match r {
        Ok(text) => text.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

// ---- viewer ----

#[derive(Deserialize)]
struct LoginQuery {
    token: Option<String>,
}

fn no_store(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ),
    );
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    r
}

/// The page. `/?token=...` sets the cookie and redirects to `/`, so the
/// token leaves the address bar and the history.
async fn index(
    State(state): State<Arc<WorkerState>>,
    headers: HeaderMap,
    Query(q): Query<LoginQuery>,
) -> Response {
    if let Some(t) = q.token.as_deref() {
        if !token_ok(&state, Some(t)) {
            return no_store((StatusCode::UNAUTHORIZED, "wrong token").into_response());
        }
        let cookie = format!("{COOKIE}={t}; Path=/; HttpOnly; SameSite=Strict");
        let mut r = (StatusCode::SEE_OTHER, "").into_response();
        r.headers_mut()
            .insert(header::LOCATION, HeaderValue::from_static("./"));
        if let Ok(v) = HeaderValue::from_str(&cookie) {
            r.headers_mut().insert(header::SET_COOKIE, v);
        }
        return no_store(r);
    }
    if !token_ok(&state, given_token(&headers).as_deref()) {
        let page = "<!doctype html><meta charset=utf-8><title>cmr</title>\
            <p>This viewer needs its token. Run <code>cmr viewer</code> on the machine \
            that runs the worker and open the link it prints.</p>";
        return no_store(
            (
                StatusCode::UNAUTHORIZED,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                page,
            )
                .into_response(),
        );
    }
    state.touch();
    no_store(
        (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            cmr_viewer::INDEX_HTML,
        )
            .into_response(),
    )
}

async fn app_js() -> Response {
    no_store(
        (
            [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
            cmr_viewer::APP_JS,
        )
            .into_response(),
    )
}

async fn style_css() -> Response {
    no_store(
        (
            [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
            cmr_viewer::STYLE_CSS,
        )
            .into_response(),
    )
}

/// Runs a read on the worker's store and answers with its JSON.
async fn read_json(
    state: &Arc<WorkerState>,
    f: impl FnOnce(&Store) -> Result<Option<Value>, String> + Send + 'static,
) -> Response {
    let r = runner::with_db(state, move |s| f(s).map_err(cmr_storage::Error::Invalid)).await;
    match r {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, "not found").into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize, Default)]
struct ListQuery {
    project: Option<String>,
    before: Option<i64>,
    limit: Option<usize>,
    q: Option<String>,
    n: Option<usize>,
}

async fn v_overview(State(state): State<Arc<WorkerState>>) -> Response {
    read_json(&state, |s| cmr_viewer::overview(s).map(Some)).await
}

async fn v_feed(State(state): State<Arc<WorkerState>>, Query(q): Query<ListQuery>) -> Response {
    read_json(&state, move |s| {
        cmr_viewer::feed(s, q.project.as_deref(), q.before, q.limit.unwrap_or(50)).map(Some)
    })
    .await
}

async fn v_sessions(State(state): State<Arc<WorkerState>>, Query(q): Query<ListQuery>) -> Response {
    read_json(&state, move |s| {
        cmr_viewer::sessions(s, q.project.as_deref(), q.before, q.limit.unwrap_or(50)).map(Some)
    })
    .await
}

async fn v_session(State(state): State<Arc<WorkerState>>, UrlPath(id): UrlPath<i64>) -> Response {
    read_json(&state, move |s| cmr_viewer::session_detail(s, id)).await
}

async fn v_record(State(state): State<Arc<WorkerState>>, UrlPath(id): UrlPath<String>) -> Response {
    read_json(&state, move |s| cmr_viewer::record(s, &id)).await
}

async fn v_search(State(state): State<Arc<WorkerState>>, Query(q): Query<ListQuery>) -> Response {
    let text = q.q.clone().unwrap_or_default();
    if text.trim().is_empty() {
        return Json(json!({"strategy": null, "items": []})).into_response();
    }
    let st = state.clone();
    let options = cmr_search::SearchOptions {
        recency_days: state.config.search.recency_days,
        min_similarity: state.config.search.min_similarity,
        entity_boost: state.config.search.entity_boost,
        rerank_candidates: state.config.search.rerank_candidates,
    };
    read_json(&state, move |s| {
        let embedder = st.query_embedder();
        let reranker = st.query_reranker();
        cmr_viewer::search(
            s,
            embedder.as_deref(),
            reranker.as_deref(),
            options,
            &text,
            q.project.as_deref(),
            q.limit.unwrap_or(50),
        )
        .map(Some)
    })
    .await
}

async fn v_context(State(state): State<Arc<WorkerState>>, Query(q): Query<ListQuery>) -> Response {
    let Some(p) = q.project.filter(|p| !p.trim().is_empty()) else {
        return (StatusCode::BAD_REQUEST, "project is required").into_response();
    };
    let env = hook_env(&state);
    let project = ProjectContext {
        primary: p.clone(),
        all: vec![p],
        root: PathBuf::new(),
    };
    let r = runner::with_db(&state, move |s| {
        cmr_hooks::context_text(&env, s, &project).map_err(cmr_storage::Error::Invalid)
    })
    .await;
    match r {
        Ok(text) => text.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn v_queue(State(state): State<Arc<WorkerState>>) -> Response {
    read_json(&state, |s| {
        let db = s.db();
        let mut items = Vec::new();
        for st in [
            WorkStatus::Processing,
            WorkStatus::Pending,
            WorkStatus::Failed,
        ] {
            for i in db.work_items(st, 200).map_err(|e| e.to_string())? {
                let what = i.payload["tool_name"]
                    .as_str()
                    .unwrap_or(i.kind.as_str())
                    .to_string();
                items.push(json!({
                    "id": i.id,
                    "status": i.status.as_str(),
                    "kind": i.kind.as_str(),
                    "attempts": i.attempts,
                    "what": what,
                    "last_error": i.last_error,
                }));
            }
        }
        Ok(Some(json!({ "items": items })))
    })
    .await
}

#[derive(Deserialize)]
struct RetryBody {
    ids: Vec<i64>,
}

async fn v_retry(State(state): State<Arc<WorkerState>>, Json(body): Json<RetryBody>) -> Response {
    let r = read_json(&state, move |s| {
        let mut n = 0;
        for id in body.ids.into_iter().take(10_000) {
            if s.db()
                .retry_failed(id, now_ms())
                .map_err(|e| e.to_string())?
            {
                n += 1;
            }
        }
        Ok(Some(json!({ "retried": n })))
    })
    .await;
    state.wake.notify_waiters();
    r
}

async fn v_settings(State(state): State<Arc<WorkerState>>) -> Response {
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        state.config.to_toml(),
    )
        .into_response()
}

async fn v_logs(State(state): State<Arc<WorkerState>>, Query(q): Query<ListQuery>) -> Response {
    let n = q.n.unwrap_or(200).clamp(1, 2000);
    let path = state.data.worker_log_path();
    let text = tokio::task::spawn_blocking(move || tail(&path, n))
        .await
        .unwrap_or_default();
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response()
}

/// The last `n` lines of a file (reads at most the last 1 MB).
fn tail(path: &std::path::Path, n: usize) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(1 << 20)));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Server-sent events: `new_observation`, `new_summary`, `new_prompt` as
/// records are stored (by this worker or by hooks), and
/// `processing_status` when the queue changes. Checked once a second. An
/// open viewer keeps the worker from its idle exit.
async fn stream(State(state): State<Arc<WorkerState>>) -> Response {
    let start = runner::with_db(&state, |s| Ok(cmr_viewer::Cursor::now(s)))
        .await
        .unwrap_or_default();
    struct S {
        state: Arc<WorkerState>,
        cursor: cmr_viewer::Cursor,
        last_queue: Option<Value>,
        pending: std::collections::VecDeque<Event>,
    }
    let init = S {
        state: state.clone(),
        cursor: start,
        last_queue: None,
        pending: Default::default(),
    };
    let events = futures_util::stream::unfold(init, |mut s| async move {
        loop {
            if let Some(ev) = s.pending.pop_front() {
                return Some((Ok::<Event, Infallible>(ev), s));
            }
            if *s.state.shutdown.subscribe().borrow() {
                return None;
            }
            s.state.touch();
            let cursor = s.cursor;
            let r = runner::with_db(&s.state, move |st| {
                let (changes, next) =
                    cmr_viewer::changes_since(st, cursor).map_err(cmr_storage::Error::Invalid)?;
                let q = st.db().queue_stats()?;
                Ok((changes, next, q))
            })
            .await;
            if let Ok((changes, next, q)) = r {
                s.cursor = next;
                for (name, v) in changes {
                    s.pending
                        .push_back(Event::default().event(name).data(v.to_string()));
                }
                let qv = json!(q);
                if s.last_queue.as_ref() != Some(&qv) {
                    s.pending.push_back(
                        Event::default()
                            .event("processing_status")
                            .data(qv.to_string()),
                    );
                    s.last_queue = Some(qv);
                }
            }
            if s.pending.is_empty() {
                let mut rx = s.state.shutdown.subscribe();
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                    _ = rx.changed() => return None,
                }
            }
        }
    });
    no_store(
        Sse::new(events)
            .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
            .into_response(),
    )
}
