//! Claude Code hooks.
//!
//! A hook is the `cmr` binary run by Claude Code with the event JSON on
//! stdin. It strips privacy tags and redacts secrets, writes straight to
//! SQLite (the session, the prompt, a queue item), prints a valid envelope
//! and exits 0. It never waits for the worker: after queuing work it starts
//! one if none runs, or nudges the one that does, with a short timeout.
//! SessionStart and PreToolUse read context from SQLite themselves, so a
//! session starts with memory even when no worker runs (DESIGN.md 4.6).
//!
//! Every failure prints the no-op envelope and exits 0, like claude-mem
//! (`src/cli/hook-command.ts`).

pub mod input;
pub mod remote;

use std::path::{Path, PathBuf};
use std::time::Duration;

use cmr_core::config::Config;
use cmr_core::context::{build_context, file_timeline, ContextRequest};
use cmr_core::jobs::{ObservationPayload, SummaryPayload};
use cmr_core::paths::{append_log, DataDir};
use cmr_core::privacy::Redactor;
use cmr_core::project::{is_excluded, project_for, ProjectContext};
use cmr_core::prompts::{strip_image_payloads, truncate_prompt_text};
use cmr_core::{runtime, Mode};
use cmr_storage::{
    now_ms, Db, NewSession, NewToolEvent, NewUserPrompt, NewWork, SessionStatus, Store, WorkKind,
};
use serde_json::{json, Value};

pub use input::{normalize, HookInput, HookKind, RemoteHints};

/// Env switches that turn hooks off before stdin is read (claude-mem has
/// the same set under `CLAUDE_MEM_DISABLE_*`).
pub const DISABLE_ALL_ENV: &str = "CMR_DISABLE_HOOKS";
pub const DISABLE_OBSERVATION_ENV: &str = "CMR_DISABLE_OBSERVATION";
pub const DISABLE_FILE_CONTEXT_ENV: &str = "CMR_DISABLE_FILE_CONTEXT";
pub const DISABLE_SUMMARY_ENV: &str = "CMR_DISABLE_SUMMARY";

/// Payload fields above this many characters of JSON are stored cut (head
/// and tail), as text. Prompts use at most 16,000 per field.
const MAX_STORED_FIELD_CHARS: usize = 32_000;
/// Files smaller than this get no PreToolUse timeline (claude-mem: 1,500 B).
const FILE_CONTEXT_MIN_BYTES: u64 = 1_500;

/// The no-op output for an event, exactly what claude-mem's Claude Code
/// adapter prints: `{}`, and for SessionStart an empty `additionalContext`.
pub fn noop_output(kind: Option<HookKind>) -> Value {
    match kind {
        Some(HookKind::SessionStart) => json!({
            "hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": ""}
        }),
        _ => json!({}),
    }
}

/// What a hook did.
#[derive(Debug, Clone, PartialEq)]
pub struct HookResult {
    pub output: Value,
    /// Work was queued: the caller should make sure a worker runs.
    pub queued: bool,
}

impl HookResult {
    fn noop(kind: HookKind) -> HookResult {
        HookResult {
            output: noop_output(Some(kind)),
            queued: false,
        }
    }
}

/// Everything a hook needs, loaded once per run.
pub struct HookEnv {
    pub data: DataDir,
    pub config: Config,
    pub mode: Mode,
    pub redactor: Redactor,
}

impl HookEnv {
    pub fn load(data: DataDir) -> Result<HookEnv, String> {
        let (config, _) = Config::load(&data).map_err(|e| e.to_string())?;
        let mode = Mode::load(&data, &config.capture.mode);
        let redactor = Redactor::new(&config.privacy);
        Ok(HookEnv {
            data,
            config,
            mode,
            redactor,
        })
    }

    pub fn log(&self, line: &str) {
        append_log(&self.data.hook_log_path(), line);
    }

    fn open_store(&self) -> Result<Store, String> {
        self.data.ensure().map_err(|e| e.to_string())?;
        Store::open(self.data.db_path()).map_err(|e| e.to_string())
    }
}

/// True when the environment turns this hook off.
pub fn disabled_by_env(kind: HookKind) -> bool {
    let set = |k: &str| {
        std::env::var(k)
            .map(|v| !v.is_empty() && v != "0" && v.to_lowercase() != "false")
            .unwrap_or(false)
    };
    if set(cmr_core::INTERNAL_ENV) || set(DISABLE_ALL_ENV) {
        return true;
    }
    match kind {
        HookKind::PostToolUse => set(DISABLE_OBSERVATION_ENV),
        HookKind::PreToolUse => set(DISABLE_FILE_CONTEXT_ENV),
        HookKind::Stop => set(DISABLE_SUMMARY_ENV),
        _ => false,
    }
}

/// Runs one hook. Never panics into the caller; any error gives the no-op
/// output (and a line in `logs/hooks.log`).
pub fn run(env: &HookEnv, kind: HookKind, stdin: &str) -> HookResult {
    let raw: Value = match serde_json::from_str::<Value>(stdin.trim()) {
        Ok(v) if v.is_object() => v,
        Ok(_) => {
            env.log(&format!("{kind:?}: stdin is not a JSON object"));
            return HookResult::noop(kind);
        }
        Err(e) => {
            env.log(&format!("{kind:?}: stdin is not JSON: {e}"));
            return HookResult::noop(kind);
        }
    };
    let input = normalize(&raw);
    let started = std::time::Instant::now();
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(env, kind, &input)));
    let out = match result {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            env.log(&format!("{kind:?}: {e}"));
            HookResult::noop(kind)
        }
        Err(p) => {
            env.log(&format!(
                "{kind:?}: panic: {}",
                cmr_core::panic_message(p.as_ref())
            ));
            HookResult::noop(kind)
        }
    };
    let ms = started.elapsed().as_millis();
    if ms > 500 {
        env.log(&format!("{kind:?}: slow hook, {ms} ms"));
    }
    out
}

/// The project of an event, or `None` when it is excluded.
fn project_of(env: &HookEnv, input: &HookInput) -> Option<(ProjectContext, PathBuf)> {
    let cwd = PathBuf::from(input.cwd.clone().unwrap_or_else(|| {
        std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    }));
    let project = input
        .remote
        .as_ref()
        .and_then(|r| r.project.clone())
        .unwrap_or_else(|| project_for(&cwd));
    if is_excluded(
        &env.config.capture.excluded_projects,
        &project.primary,
        &cwd,
    ) {
        return None;
    }
    Some((project, cwd))
}

/// Handles one normalized event.
pub fn handle(env: &HookEnv, kind: HookKind, input: &HookInput) -> Result<HookResult, String> {
    match kind {
        HookKind::SessionStart => session_start(env, input),
        HookKind::UserPromptSubmit => user_prompt(env, input),
        HookKind::PreToolUse => pre_tool_use(env, input),
        HookKind::PostToolUse => post_tool_use(env, input),
        HookKind::Stop => stop(env, input),
        HookKind::SubagentStop => subagent_stop(env, input),
        HookKind::SessionEnd => session_end(env, input),
    }
}

/// The text SessionStart injects for a project (also `cmr context`).
pub fn context_text(
    env: &HookEnv,
    store: &Store,
    project: &ProjectContext,
) -> Result<String, String> {
    let db = store.db();
    let failed = db.queue_stats().map(|s| s.failed).unwrap_or(0);
    let scope = project.scope();
    let built = build_context(
        &db,
        &ContextRequest {
            project: &project.primary,
            scope: &scope,
            mode: &env.mode,
            config: &env.config.context,
            failed_items: failed,
            now_ms: None,
        },
    )
    .map_err(|e| e.to_string())?;
    let _ = db.bump_relevance(&built.observation_ids);
    Ok(built.text)
}

fn session_start(env: &HookEnv, input: &HookInput) -> Result<HookResult, String> {
    // A resumed session keeps its context (and Claude Code's prompt cache).
    if input.source.as_deref() == Some("resume") {
        return Ok(HookResult::noop(HookKind::SessionStart));
    }
    let Some((project, _)) = project_of(env, input) else {
        return Ok(HookResult::noop(HookKind::SessionStart));
    };
    let store = env.open_store()?;
    let text = context_text(env, &store, &project)?;
    let mut out = json!({
        "hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": text}
    });
    if env.config.context.banner {
        let n = store.db().count_observations(&project.scope()).unwrap_or(0);
        out["systemMessage"] = json!(format!("cmr: {n} memories for {} loaded", project.primary));
    }
    Ok(HookResult {
        output: out,
        queued: false,
    })
}

fn session_ref(
    db: &Db<'_>,
    input: &HookInput,
    project: &ProjectContext,
    cwd: &Path,
    first_prompt: Option<String>,
) -> Result<cmr_storage::Session, String> {
    let id = input
        .session_id
        .clone()
        .ok_or_else(|| "event has no session_id".to_string())?;
    let (s, _) = db
        .get_or_create_session(&NewSession {
            content_session_id: id,
            platform_source: Some("claude".into()),
            project: project.primary.clone(),
            cwd: Some(cwd.display().to_string()),
            user_prompt: first_prompt,
            ..Default::default()
        })
        .map_err(|e| e.to_string())?;
    Ok(s)
}

fn user_prompt(env: &HookEnv, input: &HookInput) -> Result<HookResult, String> {
    let noop = HookResult::noop(HookKind::UserPromptSubmit);
    let Some((project, cwd)) = project_of(env, input) else {
        return Ok(noop);
    };
    let text = input
        .prompt
        .as_deref()
        .map(|p| env.redactor.clean_text(p))
        .unwrap_or_default();
    let mut store = env.open_store()?;
    store
        .transaction(|db| {
            let first = Some(text.clone()).filter(|t| !t.trim().is_empty());
            let s = session_ref(db, input, &project, &cwd, first)
                .map_err(cmr_storage::Error::Invalid)?;
            let n = db.next_prompt_number(s.id)?;
            db.insert_prompt(&NewUserPrompt {
                session_id: s.id,
                prompt_number: n,
                prompt_text: Some(text.clone()),
                created_at_epoch: None,
            })?;
            if s.status != SessionStatus::Active {
                db.set_session_status(s.id, SessionStatus::Active, now_ms())?;
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    Ok(noop)
}

/// Our own tools are never observed.
fn is_own_tool(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("cmr") && n.starts_with("mcp__")
}

/// Cleans a tool payload: tags, secrets, images; then bounds its size.
fn clean_payload(env: &HookEnv, v: &Value) -> Value {
    let v = env.redactor.clean_json(&strip_image_payloads(v));
    let text = serde_json::to_string(&v).unwrap_or_default();
    if text.chars().count() <= MAX_STORED_FIELD_CHARS {
        return v;
    }
    let pretty = serde_json::to_string_pretty(&v).unwrap_or(text);
    Value::String(truncate_prompt_text(&pretty, MAX_STORED_FIELD_CHARS))
}

fn enqueue_guarded(env: &HookEnv, db: &Db<'_>, work: &NewWork) -> Result<bool, cmr_storage::Error> {
    let stats = db.queue_stats()?;
    if stats.pending + stats.processing >= env.config.queue.max_pending {
        env.log(&format!(
            "queue full ({} items, max_pending {}); event dropped",
            stats.pending + stats.processing,
            env.config.queue.max_pending
        ));
        return Ok(false);
    }
    Ok(!db.enqueue(work)?.duplicate)
}

fn post_tool_use(env: &HookEnv, input: &HookInput) -> Result<HookResult, String> {
    let noop = HookResult::noop(HookKind::PostToolUse);
    let Some(tool) = input.tool_name.clone() else {
        return Ok(noop);
    };
    if env.config.capture.skip_tools.iter().any(|t| t == &tool) || is_own_tool(&tool) {
        return Ok(noop);
    }
    if env.config.capture.skip_subagents && input.agent_id.is_some() {
        return Ok(noop);
    }
    let Some((project, cwd)) = project_of(env, input) else {
        return Ok(noop);
    };
    let tool_input = clean_payload(env, &input.tool_input);
    let tool_response = clean_payload(env, &input.tool_response);
    let mut store = env.open_store()?;
    let queued = store
        .transaction(|db| {
            let s = session_ref(db, input, &project, &cwd, None)
                .map_err(cmr_storage::Error::Invalid)?;
            let turn = (s.prompt_counter > 0).then_some(s.prompt_counter);
            // A private turn (the whole prompt was in <private>) is not
            // observed.
            if let Some(n) = turn {
                if db.prompt_for_turn(s.id, n)?.is_some_and(|p| p.is_private) {
                    return Ok(false);
                }
            }
            let now = now_ms();
            if env.config.capture.raw_tool_events {
                if let Some(id) = &input.tool_use_id {
                    db.insert_tool_event(&NewToolEvent {
                        session_id: s.id,
                        project: project.primary.clone(),
                        tool_use_id: id.clone(),
                        tool_name: tool.clone(),
                        tool_input: Some(tool_input.to_string()),
                        tool_response: Some(tool_response.to_string()),
                        cwd: Some(cwd.display().to_string()),
                        prompt_number: turn,
                        agent_type: input.agent_type.clone(),
                        agent_id: input.agent_id.clone(),
                        created_at_epoch: Some(now),
                    })?;
                }
            }
            let payload = ObservationPayload {
                tool_name: tool.clone(),
                tool_use_id: input.tool_use_id.clone(),
                tool_input: tool_input.clone(),
                tool_response: tool_response.clone(),
                failed: input.failed,
                cwd: Some(cwd.display().to_string()),
                prompt_number: turn,
                occurred_at_epoch: now,
                agent_id: input.agent_id.clone(),
                agent_type: input.agent_type.clone(),
            };
            enqueue_guarded(
                env,
                db,
                &NewWork {
                    session_id: s.id,
                    kind: WorkKind::Observation,
                    dedup_key: input.tool_use_id.clone(),
                    payload: serde_json::to_value(&payload)?,
                    now_epoch: now,
                },
            )
        })
        .map_err(|e| e.to_string())?;
    Ok(HookResult {
        output: noop.output,
        queued,
    })
}

fn stop(env: &HookEnv, input: &HookInput) -> Result<HookResult, String> {
    let noop = HookResult::noop(HookKind::Stop);
    // Subagents do not summarize (claude-mem: summarize.ts).
    if input.agent_id.is_some() {
        return Ok(noop);
    }
    let Some((project, cwd)) = project_of(env, input) else {
        return Ok(noop);
    };
    let last = input
        .last_assistant_message
        .clone()
        .or_else(|| {
            input
                .transcript_path
                .as_deref()
                .and_then(input::last_assistant_from_transcript)
        })
        .map(|m| env.redactor.clean_text(&m))
        .filter(|m| !m.trim().is_empty());
    let mut store = env.open_store()?;
    let queued = store
        .transaction(|db| {
            let s = session_ref(db, input, &project, &cwd, None)
                .map_err(cmr_storage::Error::Invalid)?;
            let turn = (s.prompt_counter > 0).then_some(s.prompt_counter);
            if let Some(n) = turn {
                if db.prompt_for_turn(s.id, n)?.is_some_and(|p| p.is_private) {
                    return Ok(false);
                }
            }
            let payload = SummaryPayload {
                last_assistant_message: last.clone(),
                prompt_number: turn,
                reason: "stop".into(),
            };
            enqueue_guarded(
                env,
                db,
                &NewWork {
                    session_id: s.id,
                    kind: WorkKind::Summarize,
                    dedup_key: Some(format!("summary:{}", turn.unwrap_or(0))),
                    payload: serde_json::to_value(&payload)?,
                    now_epoch: now_ms(),
                },
            )
        })
        .map_err(|e| e.to_string())?;
    Ok(HookResult {
        output: noop.output,
        queued,
    })
}

fn subagent_stop(env: &HookEnv, input: &HookInput) -> Result<HookResult, String> {
    let noop = HookResult::noop(HookKind::SubagentStop);
    let (Some(agent), Some(sid)) = (&input.agent_id, &input.session_id) else {
        return Ok(noop);
    };
    let Some((project, cwd)) = project_of(env, input) else {
        return Ok(noop);
    };
    let store = env.open_store()?;
    let db = store.db();
    let s = session_ref(&db, input, &project, &cwd, None)?;
    // A light marker: the last subagent seen in the session.
    let _ = db.kv_set(
        &format!("session:{}:last_subagent", s.id),
        &json!({"agent_id": agent, "agent_type": input.agent_type, "content_session_id": sid, "at": now_ms()})
            .to_string(),
    );
    Ok(noop)
}

fn session_end(env: &HookEnv, input: &HookInput) -> Result<HookResult, String> {
    let noop = HookResult::noop(HookKind::SessionEnd);
    let Some(sid) = &input.session_id else {
        return Ok(noop);
    };
    let mut store = env.open_store()?;
    let queued = store
        .transaction(|db| {
            let Some(s) = db.session_by_content_id("claude", sid)? else {
                return Ok(false);
            };
            db.set_session_status(s.id, SessionStatus::Completed, now_ms())?;
            // Write a final summary if the session has work but none yet.
            let has_summary = !db.summaries_for_session(&s.memory_session_id)?.is_empty();
            let summary_queued = db.open_work_for_session(s.id, Some(WorkKind::Summarize))? > 0;
            let has_work = !db
                .observations_for_session(&s.memory_session_id)?
                .is_empty()
                || db.open_work_for_session(s.id, Some(WorkKind::Observation))? > 0;
            if has_summary || summary_queued || !has_work {
                return Ok(false);
            }
            let payload = SummaryPayload {
                last_assistant_message: None,
                prompt_number: (s.prompt_counter > 0).then_some(s.prompt_counter),
                reason: "session-end".into(),
            };
            enqueue_guarded(
                env,
                db,
                &NewWork {
                    session_id: s.id,
                    kind: WorkKind::Summarize,
                    dedup_key: Some("summary:final".into()),
                    payload: serde_json::to_value(&payload)?,
                    now_epoch: now_ms(),
                },
            )
        })
        .map_err(|e| e.to_string())?;
    Ok(HookResult {
        output: noop.output,
        queued,
    })
}

fn pre_tool_use(env: &HookEnv, input: &HookInput) -> Result<HookResult, String> {
    let noop = HookResult::noop(HookKind::PreToolUse);
    if !env.config.context.file_context {
        return Ok(noop);
    }
    let mut paths: Vec<String> = Vec::new();
    if let Some(list) = input.tool_input.get("filePaths").and_then(Value::as_array) {
        paths.extend(
            list.iter()
                .filter_map(Value::as_str)
                .take(10)
                .map(str::to_string),
        );
    }
    if paths.is_empty() {
        if let Some(p) = input
            .tool_input
            .get("file_path")
            .or_else(|| input.tool_input.get("notebook_path"))
            .and_then(Value::as_str)
        {
            paths.push(p.to_string());
        }
    }
    if paths.is_empty() {
        return Ok(noop);
    }
    let Some((project, cwd)) = project_of(env, input) else {
        return Ok(noop);
    };
    let db_path = env.data.db_path();
    if !db_path.exists() {
        return Ok(noop);
    }
    let store = env.open_store()?;
    let db = store.db();
    let scope = project.scope();
    let mut parts = Vec::new();
    for p in paths {
        let abs = if Path::new(&p).is_absolute() {
            PathBuf::from(&p)
        } else {
            cwd.join(&p)
        };
        let size = match input.remote.as_ref() {
            Some(r) => r.file_sizes.get(&p).copied().unwrap_or(0),
            None => std::fs::metadata(&abs).map(|m| m.len()).unwrap_or(0),
        };
        if size < FILE_CONTEXT_MIN_BYTES {
            continue;
        }
        let mut lookups = vec![abs.display().to_string(), p.clone()];
        for base in [&project.root, &cwd] {
            if let Ok(r) = abs.strip_prefix(base) {
                lookups.push(r.display().to_string());
            }
        }
        lookups.dedup();
        let Some((text, newest)) =
            file_timeline(&db, &scope, &env.mode, &p, &lookups).map_err(|e| e.to_string())?
        else {
            continue;
        };
        // Once per session and file, again only when a newer observation
        // landed (claude-mem: file-context-dedupe.ts).
        let key = format!(
            "filectx:{}:{}",
            input.session_id.as_deref().unwrap_or("-"),
            abs.display()
        );
        let seen = db
            .kv_get(&key)
            .ok()
            .flatten()
            .and_then(|v| v.parse::<i64>().ok());
        if seen.is_some_and(|s| s >= newest) {
            continue;
        }
        let _ = db.kv_set(&key, &newest.to_string());
        parts.push(text);
    }
    if parts.is_empty() {
        return Ok(noop);
    }
    Ok(HookResult {
        output: json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": parts.join("\n\n---\n\n"),
            }
        }),
        queued: false,
    })
}

/// After work was queued: start a worker if none runs (detached, its own
/// process group, output to the log), or nudge the running one. Returns
/// without waiting either way.
pub fn ensure_worker(env: &HookEnv, exe: &Path) {
    if runtime::worker_is_running(&env.data) {
        runtime::nudge_worker(&env.data);
        return;
    }
    if !env.config.worker.autostart {
        return;
    }
    if let Err(e) = spawn_worker(&env.data, exe) {
        env.log(&format!("could not start the worker: {e}"));
    }
}

/// Starts `cmr worker run` detached from the caller.
pub fn spawn_worker(data: &DataDir, exe: &Path) -> std::io::Result<()> {
    data.ensure()?;
    // The worker writes its log through stdout and stderr; it is rotated
    // here, each time a worker starts.
    cmr_core::paths::rotate_log(&data.worker_log_path());
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data.worker_log_path())?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--data-dir")
        .arg(data.root())
        .args(["worker", "run"])
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own process group: Claude Code ending the hook's group does not
        // take the worker with it. The worker's own children stay in this
        // group and die with it.
        cmd.process_group(0);
    }
    let child = cmd.spawn()?;
    // Reap it in the background if it exits while we still run, so it is
    // never a zombie of this (short-lived) process.
    std::thread::spawn(move || {
        let mut child = child;
        let _ = child.wait();
    });
    Ok(())
}

/// Hook deadline: past this the hook prints the no-op envelope and exits.
pub const HOOK_DEADLINE: Duration = Duration::from_secs(10);
