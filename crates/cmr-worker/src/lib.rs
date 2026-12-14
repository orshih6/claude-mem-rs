//! The worker: one per data directory.
//!
//! Start-up: take the lock (a second worker exits 0), open and migrate the
//! store, recover the queue (items left `processing` by a dead worker go
//! back to `pending`; items past `max_age` are marked failed), bind the HTTP
//! API, write `worker.json`, start N queue runners.
//!
//! Stop: SIGTERM or SIGINT, `POST /api/admin/shutdown`, or idle exit (no
//! open queue items and no requests for `idle_exit_secs`). Runners stop
//! taking work; an item in progress is released back to the queue and its
//! provider child (a `claude -p` run) is killed. `worker.json` is removed;
//! the OS drops the lock.

mod embed;
mod http;
pub mod runner;

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cmr_core::paths::DataDir;
use cmr_core::runtime::{try_take_worker_lock, WorkerInfo};
use cmr_core::{Config, Mode};
use cmr_providers::{build_chain, Chain};
use cmr_storage::{now_ms, RetryPolicy, Store};
use tokio::sync::{watch, Notify};

pub(crate) fn log(line: &str) {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    eprintln!("{ts} worker[{}] {line}", std::process::id());
}

pub struct WorkerState {
    pub data: DataDir,
    pub config: Config,
    pub mode: Mode,
    pub db: Arc<Mutex<Store>>,
    pub chain: Chain,
    pub token: String,
    pub port: AtomicUsize,
    /// Wakes idle runners (a hook's nudge, a new event).
    pub wake: Notify,
    pub shutdown: watch::Sender<bool>,
    pub paused: Mutex<HashMap<String, i64>>,
    pub last_activity: AtomicI64,
    pub busy: AtomicUsize,
    pub started_at: i64,
    /// Wakes the embedding task (a result was stored, a nudge came).
    pub embed_wake: Notify,
    /// Records still waiting for a vector; -1 when vectors are off.
    pub embed_backlog: AtomicI64,
    /// What the embedder is, or why there is none (for status).
    pub embed_note: Mutex<String>,
    /// The embedder for query vectors (remote MCP calls, viewer search),
    /// loaded on first use.
    pub query_embedder: std::sync::OnceLock<Option<Arc<dyn cmr_search::Embedder>>>,
    pub query_reranker: std::sync::OnceLock<Option<Arc<dyn cmr_search::rerank::Reranker>>>,
}

impl WorkerState {
    pub fn touch(&self) {
        self.last_activity.store(now_ms(), Ordering::SeqCst);
    }

    pub fn pause(&self, provider: &str, until: i64) {
        self.paused
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(provider.to_string(), until);
    }

    pub fn retry_policy(&self) -> RetryPolicy {
        RetryPolicy {
            max_attempts: self.config.queue.max_attempts.max(1),
            ..Default::default()
        }
    }

    /// The query embedder. Loads the model the first time (about 1 s); call
    /// it off the async threads.
    pub fn query_embedder(&self) -> Option<Arc<dyn cmr_search::Embedder>> {
        self.query_embedder
            .get_or_init(|| {
                cmr_search::models::load_embedder(&self.data, &self.config.search).embedder
            })
            .clone()
    }

    /// The reranker, if its model was fetched. Loads it the first time;
    /// call it off the async threads.
    pub fn query_reranker(&self) -> Option<Arc<dyn cmr_search::rerank::Reranker>> {
        self.query_reranker
            .get_or_init(|| {
                let choice = cmr_search::models::load_reranker(&self.data, &self.config.search);
                log(&choice.note);
                choice.reranker
            })
            .clone()
    }

    pub fn request_shutdown(&self) {
        let _ = self.shutdown.send(true);
        self.wake.notify_waiters();
    }
}

#[derive(Debug)]
pub enum StartError {
    AlreadyRunning,
    Refused(String),
    Io(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::AlreadyRunning => {
                write!(f, "a worker already runs for this data directory")
            }
            StartError::Refused(m) => write!(f, "refusing to start: {m}"),
            StartError::Io(m) => write!(f, "{m}"),
        }
    }
}

fn is_loopback(bind: &str) -> bool {
    bind == "localhost"
        || bind
            .parse::<IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

/// Runs the worker until it is told to stop. Blocks the calling thread.
pub fn run(data: DataDir, config: Config) -> Result<(), StartError> {
    data.ensure().map_err(|e| StartError::Io(e.to_string()))?;
    let lock = try_take_worker_lock(&data).map_err(|e| StartError::Io(e.to_string()))?;
    let Some(lock) = lock else {
        return Err(StartError::AlreadyRunning);
    };
    // A non-loopback bind needs a token the operator chose.
    let token = if is_loopback(&config.worker.bind) {
        data.token().map_err(|e| StartError::Io(e.to_string()))?
    } else {
        let env = config.worker.token_env.trim();
        let t = (!env.is_empty())
            .then(|| std::env::var(env).ok())
            .flatten()
            .filter(|t| t.len() >= 16);
        match t {
            Some(t) => t,
            None => {
                return Err(StartError::Refused(format!(
                    "worker.bind = {:?} is not a loopback address; set worker.token_env to an env variable holding a token of 16+ characters",
                    config.worker.bind
                )))
            }
        }
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| StartError::Io(e.to_string()))?;
    let out = rt.block_on(serve(data.clone(), config, token));
    // Leave nothing behind: remove worker.json, then drop the lock.
    let _ = std::fs::remove_file(data.worker_json_path());
    drop(lock);
    rt.shutdown_timeout(Duration::from_secs(2));
    out
}

async fn serve(data: DataDir, config: Config, token: String) -> Result<(), StartError> {
    let mut store = Store::open(data.db_path()).map_err(|e| StartError::Io(e.to_string()))?;
    let max_age = config.queue.max_age_hours.max(1) * 3_600_000;
    let report = store
        .transaction(|db| db.recover_queue(now_ms(), max_age))
        .map_err(|e| StartError::Io(e.to_string()))?;
    log(&format!(
        "starting: {} item(s) requeued, {} expired",
        report.requeued, report.expired
    ));
    let mode = Mode::load(&data, &config.capture.mode);
    let chain = build_chain(&config, &mode);
    for note in &chain.notes {
        log(note);
    }
    let names: Vec<&str> = chain.entries.iter().map(|e| e.name.as_str()).collect();
    log(&format!("provider chain: {}", names.join(" -> ")));

    let listener = tokio::net::TcpListener::bind((config.worker.bind.as_str(), config.worker.port))
        .await
        .map_err(|e| {
            StartError::Io(format!(
                "bind {}:{}: {e}",
                config.worker.bind, config.worker.port
            ))
        })?;
    let addr = listener
        .local_addr()
        .map_err(|e| StartError::Io(e.to_string()))?;
    let (tx, _) = watch::channel(false);
    let state = Arc::new(WorkerState {
        data: data.clone(),
        config,
        mode,
        db: Arc::new(Mutex::new(store)),
        chain,
        token,
        port: AtomicUsize::new(addr.port() as usize),
        wake: Notify::new(),
        shutdown: tx,
        paused: Mutex::new(HashMap::new()),
        last_activity: AtomicI64::new(now_ms()),
        busy: AtomicUsize::new(0),
        started_at: now_ms(),
        embed_wake: Notify::new(),
        embed_backlog: AtomicI64::new(-1),
        embed_note: Mutex::new(String::new()),
        query_embedder: std::sync::OnceLock::new(),
        query_reranker: std::sync::OnceLock::new(),
    });
    WorkerInfo {
        pid: std::process::id(),
        host: state.config.worker.bind.clone(),
        port: addr.port(),
        version: cmr_core::VERSION.into(),
        started_at_epoch: state.started_at,
    }
    .write(&data)
    .map_err(|e| StartError::Io(e.to_string()))?;
    log(&format!("listening on {addr}"));

    let mut runners = Vec::new();
    for n in 0..state.config.queue.concurrency {
        runners.push(watched(
            &state,
            format!("runner {n}"),
            runner::run_loop(state.clone(), n),
        ));
    }
    runners.push(watched(
        &state,
        "embedder".into(),
        embed::run_loop(state.clone()),
    ));
    runners.push(watched(
        &state,
        "entities".into(),
        index_entities(state.clone()),
    ));
    let server = tokio::spawn(http::serve(state.clone(), listener));
    tokio::spawn(idle_monitor(state.clone()));
    tokio::spawn(signals(state.clone()));

    let mut rx = state.shutdown.subscribe();
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            break;
        }
    }
    log("stopping");
    // Runners release in-flight items; give them 10 s.
    let all = futures_join(runners);
    let _ = tokio::time::timeout(Duration::from_secs(10), all).await;
    server.abort();
    log("stopped");
    Ok(())
}

/// Spawns a background loop. If it ever panics the worker stops, so the
/// next hook starts a fresh one: a worker that answers but no longer works
/// its queue would make hooks wait on it until every item expires.
fn watched(
    state: &Arc<WorkerState>,
    name: String,
    fut: impl std::future::Future<Output = ()> + Send + 'static,
) -> tokio::task::JoinHandle<()> {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(e) = tokio::spawn(fut).await {
            if e.is_panic() {
                let msg = cmr_core::panic_message(e.into_panic().as_ref());
                log(&format!("{name} panicked ({msg}); stopping the worker"));
                state.request_shutdown();
            }
        }
    })
}

/// Indexes the names of observations stored before the entity index
/// existed (or by older rules), in small batches so hooks and runners keep
/// getting the database, then ends. New rows are indexed when stored. A
/// failed batch (another process holding the database) is tried again
/// after a pause, up to 20 times in a row.
async fn index_entities(state: Arc<WorkerState>) {
    const BATCH: usize = 200;
    const MAX_FAILURES: u32 = 20;
    let mut shutdown = state.shutdown.subscribe();
    let mut done = 0;
    let mut failures = 0;
    loop {
        if *shutdown.borrow() {
            break;
        }
        match runner::with_db(&state, |s| s.db().index_missing_entities(BATCH)).await {
            Ok(0) => break,
            Ok(n) => {
                done += n;
                failures = 0;
            }
            Err(e) => {
                failures += 1;
                if failures >= MAX_FAILURES {
                    log(&format!(
                        "entities: indexing failed {failures} times, stopping until the next start: {e}"
                    ));
                    break;
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    _ = shutdown.changed() => {}
                }
            }
        }
        tokio::task::yield_now().await;
    }
    if done > 0 {
        log(&format!("entities: indexed {done} observation(s)"));
    }
}

async fn futures_join(handles: Vec<tokio::task::JoinHandle<()>>) {
    for h in handles {
        let _ = h.await;
    }
}

async fn idle_monitor(state: Arc<WorkerState>) {
    let idle = state.config.worker.idle_exit_secs;
    if idle == 0 {
        return;
    }
    let mut rx = state.shutdown.subscribe();
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            _ = rx.changed() => return,
        }
        let quiet_ms = now_ms() - state.last_activity.load(Ordering::SeqCst);
        if quiet_ms < idle as i64 * 1000
            || state.busy.load(Ordering::SeqCst) > 0
            || state.embed_backlog.load(Ordering::SeqCst) > 0
        {
            continue;
        }
        let open = runner::with_db(&state, |s| s.db().queue_stats())
            .await
            .map(|q| q.pending + q.processing)
            .unwrap_or(1);
        if open == 0 {
            log(&format!("idle for {}s, exiting", quiet_ms / 1000));
            state.request_shutdown();
            return;
        }
    }
}

async fn signals(state: Arc<WorkerState>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(_) => return,
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    log("signal received");
    state.request_shutdown();
}
