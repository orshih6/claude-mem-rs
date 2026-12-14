//! `cmr`: memory across Claude Code sessions.

use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

mod commands;
mod install;

use clap::{Parser, Subcommand};
use cmr_core::paths::DataDir;
use cmr_core::project::project_for;
use cmr_core::runtime::{http_request, worker_is_running, WorkerInfo};
use cmr_core::{Config, Mode};
use cmr_hooks::{HookEnv, HookKind};
use cmr_storage::{now_ms, Store, WorkStatus};
use commands::DeleteTarget;

#[derive(Parser)]
#[command(
    name = "cmr",
    version,
    about = "Memory across Claude Code sessions. Self-hosted, free, no account."
)]
struct Cli {
    /// Data directory (default: $CMR_DATA_DIR, else ~/.cmr).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Hook entry point: reads the event JSON on stdin, prints JSON, exits 0.
    Hook {
        /// `claude-code` (or `raw`, the same JSON shape, for scripts).
        agent: String,
        /// Claude Code event (SessionStart, UserPromptSubmit, PreToolUse,
        /// PostToolUse, PostToolUseFailure, Stop, SubagentStop, SessionEnd).
        event: String,
    },
    /// The background worker.
    Worker {
        #[command(subcommand)]
        cmd: WorkerCmd,
    },
    /// Print what SessionStart would inject for a directory.
    Context {
        /// Working directory (default: the current one).
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    /// Inspect and manage the work queue.
    Queue {
        #[command(subcommand)]
        cmd: QueueCmd,
    },
    /// Show the configuration.
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
    /// Check the data directory, database, worker, providers and search.
    Doctor,
    /// What is stored, the worker, the providers and search.
    Status,
    /// The MCP server on stdin/stdout (Claude Code starts it).
    Mcp,
    /// Search memory (the `search` tool's index).
    Search {
        /// Words to search for. Empty: newest records matching the filters.
        query: Vec<String>,
        /// Project (default: the current directory's).
        #[arg(long)]
        project: Option<String>,
        /// observations, sessions or prompts (comma-separated), or an
        /// observation type.
        #[arg(long = "type")]
        kind: Option<String>,
        /// Observation types, comma-separated (bugfix, feature, ...).
        #[arg(long)]
        obs_type: Option<String>,
        /// Concepts, comma-separated (gotcha, how-it-works, ...).
        #[arg(long)]
        concepts: Option<String>,
        /// File paths or parts of them, comma-separated.
        #[arg(long)]
        files: Option<String>,
        /// From this date (YYYY-MM-DD, ISO time or epoch ms).
        #[arg(long)]
        since: Option<String>,
        /// Up to this date.
        #[arg(long)]
        until: Option<String>,
        /// relevance (default), date_desc or date_asc.
        #[arg(long)]
        order: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Also find observations past their expiry date.
        #[arg(long)]
        include_expired: bool,
    },
    /// Hide observations from search and context after a day, or now.
    /// They stay stored and are still shown by id.
    Expire {
        /// Observation ids.
        #[arg(required = true)]
        ids: Vec<i64>,
        /// Last day they are shown (YYYY-MM-DD, UTC). Default: hidden now.
        #[arg(long, conflicts_with = "never")]
        after: Option<String>,
        /// Clear the expiry: shown again, without end.
        #[arg(long)]
        never: bool,
    },
    /// Records around an anchor (an id, S<id>, or a time) or a query's best hit.
    Timeline {
        anchor: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 5)]
        before: usize,
        #[arg(long, default_value_t = 5)]
        after: usize,
    },
    /// Show one record: 12 (observation), S12 (summary), P12 (prompt).
    Show {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// List sessions, newest first.
    Sessions {
        #[arg(long)]
        project: Option<String>,
        /// Every project.
        #[arg(long)]
        all: bool,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Export records as JSON (default: the current project).
    Export {
        #[arg(long)]
        project: Option<String>,
        /// Every project.
        #[arg(long)]
        all: bool,
        /// Write to this file (mode 0600) instead of stdout.
        #[arg(long, short)]
        out: Option<PathBuf>,
    },
    /// Delete memory. Rows, their search index entries and vectors go.
    Delete {
        #[command(subcommand)]
        what: DeleteCmd,
    },
    /// The local embedding model for vector search (optional).
    Models {
        #[command(subcommand)]
        cmd: ModelsCmd,
    },
    /// Import memory from another tool. Never changes the source.
    Import {
        #[command(subcommand)]
        from: ImportCmd,
    },
    /// Let project INTO also read FROM's records (for example a worktree
    /// that joined its main repository). Rows keep their own project.
    MergeProject { from: String, into: String },
    /// Copy the database to a file (a consistent snapshot, mode 0600).
    Backup {
        /// Where to write it (default: <data>/backups/memory-<time>.db).
        file: Option<PathBuf>,
    },
    /// Print the viewer's link (with its token) and open it in a browser.
    Viewer {
        /// Only print the link.
        #[arg(long)]
        no_open: bool,
    },
    /// Register cmr as a Claude Code plugin in a config directory.
    Install {
        /// Claude Code's config directory, usually ~/.claude (or
        /// $CLAUDE_CONFIG_DIR). Only files under it are written.
        #[arg(long)]
        config_dir: PathBuf,
        /// Print the plugin files instead of writing anything.
        #[arg(long)]
        print: bool,
    },
    /// Remove the plugin from a config directory. Memory is kept unless
    /// --purge is given.
    Uninstall {
        #[arg(long)]
        config_dir: PathBuf,
        /// Also stop the worker and delete the data directory.
        #[arg(long)]
        purge: bool,
    },
}

#[derive(Subcommand)]
enum ImportCmd {
    /// A claude-mem database: its data directory (holding claude-mem.db) or
    /// the .db file. Safe to run twice.
    ClaudeMem {
        path: PathBuf,
        /// Report what would be imported, write nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum DeleteCmd {
    /// One observation by id.
    Observation { id: i64 },
    /// One session summary by id.
    Summary { id: i64 },
    /// One user prompt by id.
    Prompt { id: i64 },
    /// A session (row id or Claude Code session id) and everything in it.
    Session { id: String },
    /// Every record of a project.
    Project {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    /// All memory in this data directory.
    All {
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum ModelsCmd {
    /// Known models and whether they are fetched.
    List,
    /// Download a model (default: search.model; the optional reranker is
    /// ms-marco-MiniLM-L6-v2) from its source, checked against pinned
    /// SHA-256 hashes. The only command that downloads.
    Fetch { name: Option<String> },
    /// Re-check the fetched files' hashes.
    Verify { name: Option<String> },
}

#[derive(Subcommand)]
enum WorkerCmd {
    /// Run in the foreground (what a hook starts in the background).
    Run,
    /// Start in the background if none runs.
    Start,
    /// Ask the running worker to stop, and wait for it.
    Stop,
    /// Show whether a worker runs, its queue and providers.
    Status,
    /// Stop the running worker, then start a new one.
    Restart,
    /// Exit 0 when the worker answers /api/health, 1 when not (for
    /// container health checks).
    Health,
    /// Print the end of the worker log.
    Logs {
        #[arg(long, short = 'n', default_value_t = 50)]
        lines: usize,
        /// Keep printing new lines.
        #[arg(long, short)]
        follow: bool,
    },
}

#[derive(Subcommand)]
enum QueueCmd {
    /// Counts by status.
    Stats,
    /// List items.
    List {
        /// Failed items only.
        #[arg(long)]
        failed: bool,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Put failed items back in the queue.
    Retry {
        /// Item ids (default: all failed items).
        ids: Vec<i64>,
    },
    /// Delete failed items.
    Clear,
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// The effective config and where values came from.
    Show,
    /// The config file path.
    Path,
    /// Write a commented config.toml with the defaults, if none exists.
    Init,
    /// Print one effective setting, e.g. `provider.chain`.
    Get { key: String },
    /// Set one setting in config.toml, e.g. `search.embedder off`.
    Set { key: String, value: String },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let data = DataDir::resolve(cli.data_dir.as_deref());
    match cli.cmd {
        Cmd::Hook { agent, event } => {
            hook(data, &agent, &event);
            ExitCode::SUCCESS
        }
        Cmd::Worker { cmd } => result(worker(data, cmd)),
        Cmd::Context { cwd } => result(context(data, cwd)),
        Cmd::Queue { cmd } => result(queue(data, cmd)),
        Cmd::Config { cmd } => result(config(data, cmd)),
        Cmd::Doctor => result(doctor(data)),
        Cmd::Status => result(commands::status(data)),
        Cmd::Mcp => result(commands::mcp(data)),
        Cmd::Search {
            query,
            project,
            kind,
            obs_type,
            concepts,
            files,
            since,
            until,
            order,
            limit,
            offset,
            include_expired,
        } => result(commands::search(
            data,
            commands::SearchArgs {
                query,
                project,
                kind,
                obs_type,
                concepts,
                files,
                since,
                until,
                order,
                limit,
                offset,
                include_expired,
            },
        )),
        Cmd::Expire { ids, after, never } => result(commands::expire(data, &ids, after, never)),
        Cmd::Timeline {
            anchor,
            query,
            project,
            before,
            after,
        } => result(commands::timeline(
            data, anchor, query, project, before, after,
        )),
        Cmd::Show { id, json } => result(commands::show(data, &id, json)),
        Cmd::Sessions {
            project,
            all,
            limit,
        } => result(commands::sessions(data, project, all, limit)),
        Cmd::Export { project, all, out } => result(commands::export(data, project, all, out)),
        Cmd::Delete { what } => result(match what {
            DeleteCmd::Observation { id } => {
                commands::delete(data, DeleteTarget::Observation(id), true)
            }
            DeleteCmd::Summary { id } => commands::delete(data, DeleteTarget::Summary(id), true),
            DeleteCmd::Prompt { id } => commands::delete(data, DeleteTarget::Prompt(id), true),
            DeleteCmd::Session { id } => commands::delete(data, DeleteTarget::Session(id), true),
            DeleteCmd::Project { name, yes } => {
                commands::delete(data, DeleteTarget::Project(name), yes)
            }
            DeleteCmd::All { yes } => commands::delete(data, DeleteTarget::All, yes),
        }),
        Cmd::Import {
            from: ImportCmd::ClaudeMem { path, dry_run },
        } => result(commands::import_claude_mem(data, &path, dry_run)),
        Cmd::Backup { file } => result(commands::backup(data, file)),
        Cmd::MergeProject { from, into } => result(commands::merge_project(data, &from, &into)),
        Cmd::Viewer { no_open } => result(commands::viewer(data, no_open)),
        Cmd::Install { config_dir, print } => result(install::install(
            &data,
            cli.data_dir.is_some(),
            &config_dir,
            print,
        )),
        Cmd::Uninstall { config_dir, purge } => {
            result(install::uninstall(data, &config_dir, purge))
        }
        Cmd::Models { cmd } => result(match cmd {
            ModelsCmd::List => commands::models_list(data),
            ModelsCmd::Fetch { name } => commands::models_fetch(data, name),
            ModelsCmd::Verify { name } => commands::models_verify(data, name),
        }),
    }
}

fn result(r: Result<(), String>) -> ExitCode {
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cmr: {e}");
            ExitCode::FAILURE
        }
    }
}

fn load(data: &DataDir) -> Result<Config, String> {
    Config::load(data)
        .map(|(c, _)| c)
        .map_err(|e| e.to_string())
}

/// The hook: whatever happens, print one valid JSON line and exit 0, within
/// the deadline.
fn hook(data: DataDir, agent: &str, event: &str) {
    let kind = HookKind::parse(event);
    let printed = Arc::new(AtomicBool::new(false));
    let emit = {
        let printed = printed.clone();
        move |v: &serde_json::Value| {
            if printed
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                println!("{v}");
            }
        }
    };
    {
        let emit = emit.clone();
        std::thread::spawn(move || {
            std::thread::sleep(cmr_hooks::HOOK_DEADLINE);
            emit(&cmr_hooks::noop_output(kind));
            std::process::exit(0);
        });
    }
    let Some(kind) = kind else {
        emit(&cmr_hooks::noop_output(None));
        return;
    };
    if !matches!(agent, "claude-code" | "claude" | "raw") || cmr_hooks::disabled_by_env(kind) {
        emit(&cmr_hooks::noop_output(Some(kind)));
        return;
    }
    let mut stdin = String::new();
    if std::io::stdin().read_to_string(&mut stdin).is_err() {
        emit(&cmr_hooks::noop_output(Some(kind)));
        return;
    }
    let env = match HookEnv::load(data.clone()) {
        Ok(e) => e,
        Err(e) => {
            cmr_core::paths::append_log(&data.hook_log_path(), &format!("config: {e}"));
            emit(&cmr_hooks::noop_output(Some(kind)));
            return;
        }
    };
    // Remote mode: the event goes to the shared server, nothing is stored
    // here.
    match cmr_core::runtime::RemoteWorker::from_config(&env.config) {
        Ok(Some(remote)) => {
            emit(&cmr_hooks::remote::run(&env, &remote, kind, &stdin));
            return;
        }
        Ok(None) => {}
        Err(e) => {
            cmr_core::paths::append_log(&data.hook_log_path(), &format!("worker.url: {e}"));
            emit(&cmr_hooks::noop_output(Some(kind)));
            return;
        }
    }
    let r = cmr_hooks::run(&env, kind, &stdin);
    emit(&r.output);
    if r.queued {
        if let Ok(exe) = std::env::current_exe() {
            cmr_hooks::ensure_worker(&env, &exe);
        }
    }
}

fn worker_call(
    data: &DataDir,
    method: &str,
    path: &str,
    timeout: Duration,
) -> Result<(u16, String), String> {
    let info = WorkerInfo::read(data).ok_or("no worker.json")?;
    let cfg = load(data)?;
    let token = cmr_core::runtime::local_token(data, &cfg).map_err(|e| e.to_string())?;
    http_request(
        &info.connect_host(),
        info.port,
        method,
        path,
        Some(&token),
        None,
        timeout,
    )
    .map_err(|e| e.to_string())
}

fn worker(data: DataDir, cmd: WorkerCmd) -> Result<(), String> {
    match cmd {
        WorkerCmd::Restart => {
            worker(data.clone(), WorkerCmd::Stop)?;
            worker(data, WorkerCmd::Start)
        }
        WorkerCmd::Logs { lines, follow } => commands::worker_logs(data, lines, follow),
        WorkerCmd::Health => {
            let info =
                WorkerInfo::read(&data).ok_or("no worker.json: the worker is not running")?;
            match http_request(
                &info.connect_host(),
                info.port,
                "GET",
                "/api/health",
                None,
                None,
                Duration::from_secs(3),
            ) {
                Ok((200, _)) => {
                    println!("ok");
                    Ok(())
                }
                Ok((c, _)) => Err(format!("HTTP {c}")),
                Err(e) => Err(e.to_string()),
            }
        }
        WorkerCmd::Run => {
            let cfg = load(&data)?;
            match cmr_worker::run(data, cfg) {
                Ok(()) => Ok(()),
                // A second worker is not an error: one already does the job.
                Err(cmr_worker::StartError::AlreadyRunning) => {
                    eprintln!("cmr: a worker already runs for this data directory");
                    Ok(())
                }
                Err(e) => Err(e.to_string()),
            }
        }
        WorkerCmd::Start => {
            if worker_is_running(&data) {
                println!("a worker already runs");
                return Ok(());
            }
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            cmr_hooks::spawn_worker(&data, &exe).map_err(|e| e.to_string())?;
            for _ in 0..50 {
                if worker_is_running(&data) && WorkerInfo::read(&data).is_some() {
                    let info = WorkerInfo::read(&data).expect("checked");
                    println!(
                        "worker started, pid {} on {}:{}",
                        info.pid, info.host, info.port
                    );
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(format!(
                "the worker did not start; see {}",
                data.worker_log_path().display()
            ))
        }
        WorkerCmd::Stop => {
            if !worker_is_running(&data) {
                println!("no worker runs");
                return Ok(());
            }
            worker_call(&data, "POST", "/api/admin/shutdown", Duration::from_secs(2))?;
            for _ in 0..150 {
                if !worker_is_running(&data) {
                    println!("worker stopped");
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err("the worker did not stop within 15 s".into())
        }
        WorkerCmd::Status => {
            if !worker_is_running(&data) {
                println!("worker: not running");
                let cfg = load(&data)?;
                let chain = cmr_providers::build_chain(&cfg, &Mode::load(&data, &cfg.capture.mode));
                let names: Vec<String> = chain.entries.iter().map(|e| e.compressor.id()).collect();
                println!("providers: {}", names.join(" -> "));
                for n in chain.notes {
                    println!("note: {n}");
                }
                if let Ok(store) = Store::open(data.db_path()) {
                    let q = store.db().queue_stats().map_err(|e| e.to_string())?;
                    println!(
                        "queue: {} pending, {} processing, {} failed",
                        q.pending, q.processing, q.failed
                    );
                }
                return Ok(());
            }
            let (code, body) = worker_call(&data, "GET", "/api/v1/status", Duration::from_secs(2))?;
            if code != 200 {
                return Err(format!("status: HTTP {code}"));
            }
            let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
            println!("worker: running, pid {}", v["pid"]);
            let p: Vec<String> = v["providers"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            println!("providers: {}", p.join(" -> "));
            for n in v["notes"].as_array().into_iter().flatten() {
                println!("note: {}", n.as_str().unwrap_or(""));
            }
            if let Some(e) = v["embedder"].as_str().filter(|e| !e.is_empty()) {
                let backlog = v["embed_backlog"].as_i64().unwrap_or(-1);
                if backlog > 0 {
                    println!("embedder: {e}; {backlog} record(s) waiting for a vector");
                } else {
                    println!("embedder: {e}");
                }
            }
            if let Some(map) = v["paused"].as_object() {
                for (k, until) in map {
                    println!(
                        "paused: {k} for {} more s",
                        (until.as_i64().unwrap_or(0) - now_ms()) / 1000
                    );
                }
            }
            let q = &v["queue"];
            println!(
                "queue: {} pending, {} processing, {} failed",
                q["pending"], q["processing"], q["failed"]
            );
            Ok(())
        }
    }
}

fn context(data: DataDir, cwd: Option<PathBuf>) -> Result<(), String> {
    let cwd = match cwd {
        Some(c) => c,
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    let env = HookEnv::load(data)?;
    let store = Store::open(env.data.db_path()).map_err(|e| e.to_string())?;
    let project = project_for(&cwd);
    println!("{}", cmr_hooks::context_text(&env, &store, &project)?);
    Ok(())
}

fn queue(data: DataDir, cmd: QueueCmd) -> Result<(), String> {
    let store = Store::open(data.db_path()).map_err(|e| e.to_string())?;
    let db = store.db();
    match cmd {
        QueueCmd::Stats => {
            let q = db.queue_stats().map_err(|e| e.to_string())?;
            println!(
                "pending {}\nprocessing {}\nfailed {}",
                q.pending, q.processing, q.failed
            );
        }
        QueueCmd::List { failed, limit } => {
            let statuses = if failed {
                vec![WorkStatus::Failed]
            } else {
                vec![
                    WorkStatus::Pending,
                    WorkStatus::Processing,
                    WorkStatus::Failed,
                ]
            };
            for st in statuses {
                for i in db.work_items(st, limit).map_err(|e| e.to_string())? {
                    let what = i.payload["tool_name"]
                        .as_str()
                        .unwrap_or(i.kind.as_str())
                        .to_string();
                    println!(
                        "{}\t{}\t{}\tattempts={}\t{}\t{}",
                        i.id,
                        i.status.as_str(),
                        i.kind.as_str(),
                        i.attempts,
                        what,
                        i.last_error.unwrap_or_default()
                    );
                }
            }
        }
        QueueCmd::Retry { ids } => {
            let ids = if ids.is_empty() {
                db.work_items(WorkStatus::Failed, 100_000)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .map(|i| i.id)
                    .collect()
            } else {
                ids
            };
            let mut n = 0;
            for id in ids {
                if db.retry_failed(id, now_ms()).map_err(|e| e.to_string())? {
                    n += 1;
                }
            }
            println!("{n} item(s) queued again");
            if n > 0 && worker_is_running(&data) {
                cmr_core::runtime::nudge_worker(&data);
            }
        }
        QueueCmd::Clear => {
            let n = db
                .clear_queue(WorkStatus::Failed)
                .map_err(|e| e.to_string())?;
            println!("{n} failed item(s) deleted");
        }
    }
    Ok(())
}

const CONFIG_TEMPLATE: &str = r#"# cmr configuration. Every key is optional; these are the defaults.
# Env variables CMR_<SECTION>_<KEY> override this file.

[capture]
skip_tools = ["ListMcpResourcesTool", "SlashCommand", "Skill", "TodoWrite", "AskUserQuestion"]
skip_subagents = false
excluded_projects = []          # globs on the project name or directory
raw_tool_events = false         # also keep redacted raw tool input and output
mode = "code"

[privacy]
redact = true                   # secrets are replaced before storage and before any model
disabled_patterns = []
custom_patterns = []            # [{ name = "ticket", regex = "TICKET-\\d+" }]

[provider]
# Tried in order. "claude" runs your own `claude -p` (uses your Claude
# subscription quota); if `claude` is not found it is skipped. "none" needs
# no model. Presets: claude, none, ollama, llamacpp, lmstudio, vllm.
chain = ["claude", "none"]
timeout_secs = 180
on_quota = "pause"              # or "discard"
pause_minutes = 30

# [provider.ollama]
# kind = "openai-compatible"
# base_url = "http://127.0.0.1:11434/v1"
# model = "qwen2.5-coder:7b"

[queue]
max_attempts = 3
max_age_hours = 24
concurrency = 2
max_pending = 5000
lease_secs = 300

[context]
observations = 50
full_count = 0
full_field = "narrative"
sessions = 10
show_last_summary = true
max_chars = 10000
file_context = true
banner = true

[search]
# Keyword search always works. Vector search needs the local model:
# run `cmr models fetch` once (all-MiniLM-L6-v2, Apache-2.0, ~90 MB).
embedder = "auto"               # auto (use the model when fetched), onnx, off
model = "all-MiniLM-L6-v2"
recency_days = 90               # vector hits older than this need a date filter
min_similarity = 0.25
entity_boost = 0.5              # lift memories naming the same files or code; 0 = off
# Optional second model that rereads the best candidates with the query:
# `cmr models fetch ms-marco-MiniLM-L6-v2` (Apache-2.0, ~90 MB).
reranker = "auto"               # auto (use it when fetched), onnx, off
rerank_model = "ms-marco-MiniLM-L6-v2"
rerank_candidates = 20          # how many it reads; 0 = off

[worker]
bind = "127.0.0.1"
port = 0                        # 0 = any free port
idle_exit_secs = 600
autostart = true
"#;

fn config(data: DataDir, cmd: ConfigCmd) -> Result<(), String> {
    match cmd {
        ConfigCmd::Path => println!("{}", data.config_path().display()),
        ConfigCmd::Show => {
            let (cfg, src) = Config::load(&data).map_err(|e| e.to_string())?;
            println!(
                "# file: {}",
                src.file.unwrap_or_else(|| format!(
                    "{} (not present; defaults)",
                    data.config_path().display()
                ))
            );
            for e in src.env {
                println!("# env override: {e}");
            }
            print!("{}", cfg.to_toml());
        }
        ConfigCmd::Get { key } => return commands::config_get(data, &key),
        ConfigCmd::Set { key, value } => return commands::config_set(data, &key, &value),
        ConfigCmd::Init => {
            let path = data.config_path();
            if path.exists() {
                return Err(format!("{} already exists", path.display()));
            }
            data.ensure().map_err(|e| e.to_string())?;
            std::fs::write(&path, CONFIG_TEMPLATE).map_err(|e| e.to_string())?;
            println!("wrote {}", path.display());
        }
    }
    Ok(())
}

fn doctor(data: DataDir) -> Result<(), String> {
    println!("data directory: {}", data.root().display());
    let cfg = match Config::load(&data) {
        Ok((c, _)) => {
            println!("config: ok");
            c
        }
        Err(e) => return Err(format!("config: {e}")),
    };
    match Store::open(data.db_path()) {
        Ok(s) => {
            let v = s.schema_version().unwrap_or(0);
            let q = s.db().queue_stats().map_err(|e| e.to_string())?;
            println!(
                "database: ok, schema {v}, queue {} pending / {} failed",
                q.pending, q.failed
            );
        }
        Err(e) => println!("database: ERROR {e}"),
    }
    if worker_is_running(&data) {
        match worker_call(&data, "GET", "/api/version", Duration::from_secs(2)) {
            Ok((200, _)) => println!("worker: running and answering"),
            Ok((c, _)) => println!("worker: running, HTTP {c}"),
            Err(e) => println!("worker: running but not answering: {e}"),
        }
    } else {
        println!("worker: not running (a hook starts it when there is work)");
    }
    let chain = cmr_providers::build_chain(&cfg, &Mode::load(&data, &cfg.capture.mode));
    let names: Vec<String> = chain.entries.iter().map(|e| e.compressor.id()).collect();
    println!("providers: {}", names.join(" -> "));
    for n in chain.notes {
        println!("note: {n}");
    }
    if let Ok(store) = Store::open(data.db_path()) {
        println!("{}", commands::search_line(&data, &cfg, &store));
    }
    let used = [
        cmr_search::models::spec(&cfg.search.model),
        cmr_search::models::spec(&cfg.search.rerank_model),
    ];
    for spec in used.into_iter().flatten() {
        if cmr_search::models::is_installed(&data, spec) {
            match cmr_search::models::verify(&data, spec) {
                Ok(()) => println!("model {}: files match their pinned hashes", spec.name),
                Err(e) => println!(
                    "model {}: ERROR {e} (run `cmr models fetch` again)",
                    spec.name
                ),
            }
        }
    }
    Ok(())
}
