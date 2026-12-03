//! The worker's HTTP API.
//!
//! Every route except `GET /api/health` needs `Authorization: Bearer
//! <token>` (the token file of the data directory, or the operator's token
//! for a non-loopback bind). A request with an `Origin` header from
//! anything but this worker's own loopback address is refused, so a web
//! page in a browser cannot read memory.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use cmr_core::privacy::Redactor;
use cmr_core::project::project_for;
use cmr_hooks::{HookEnv, HookKind};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{runner, WorkerState};

pub async fn serve(state: Arc<WorkerState>, listener: tokio::net::TcpListener) {
    let mut rx = state.shutdown.subscribe();
    let protected = Router::new()
        .route("/api/version", get(version))
        .route("/api/admin/shutdown", post(shutdown))
        .route("/api/v1/nudge", post(nudge))
        .route("/api/v1/status", get(status))
        .route("/api/v1/events", post(events))
        .route("/api/context/inject", get(context_inject))
        .layer(middleware::from_fn_with_state(state.clone(), auth));
    let app = Router::new()
        .route("/api/health", get(health))
        .merge(protected)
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

async fn auth(
    State(state): State<Arc<WorkerState>>,
    headers: HeaderMap,
    req: Request,
    next: Next,
) -> Response {
    if let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) {
        let port = state.port.load(Ordering::SeqCst);
        let allowed = [
            format!("http://127.0.0.1:{port}"),
            format!("http://localhost:{port}"),
        ];
        if !allowed.iter().any(|a| a == origin) {
            return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
        }
    }
    let given = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !constant_time_eq(given.as_bytes(), state.token.as_bytes()) {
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
