//! Hooks that send their events to a remote worker (`worker.url`, the
//! shared server of the Docker image).
//!
//! The laptop does what only it can do, and what must happen before data
//! leaves it: tags are stripped and secrets redacted here (the server does
//! it again, which changes nothing), excluded projects are dropped here,
//! the project is named from the local checkout, the last assistant
//! message is read from the local transcript, and the sizes of local files
//! are sent for the PreToolUse file timeline. The server runs the same
//! handler and returns the hook output, which is printed as it is.

use std::path::{Path, PathBuf};
use std::time::Duration;

use cmr_core::project::{is_excluded, project_for};
use cmr_core::runtime::RemoteWorker;
use serde_json::{json, Value};

use crate::input::{last_assistant_from_transcript, RemoteHints};
use crate::{noop_output, HookEnv, HookKind};

/// How long a remote call may take. Context hooks wait longer than the
/// fire-and-forget ones; all stay under the hook deadline.
fn timeout_for(kind: HookKind) -> Duration {
    match kind {
        HookKind::SessionStart | HookKind::UserPromptSubmit | HookKind::PreToolUse => {
            Duration::from_secs(5)
        }
        _ => Duration::from_secs(3),
    }
}

/// The payload to send, or `None` when the event stays on the laptop
/// (excluded project, input that is not a JSON object).
pub fn prepare(env: &HookEnv, kind: HookKind, stdin: &str) -> Option<Value> {
    let mut raw: Value = serde_json::from_str(stdin.trim()).ok()?;
    let obj = raw.as_object_mut()?;
    let cwd = obj
        .get("cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    let project = project_for(&cwd);
    if is_excluded(
        &env.config.capture.excluded_projects,
        &project.primary,
        &cwd,
    ) {
        return None;
    }
    // Stop: the server cannot read the local transcript.
    if kind == HookKind::Stop {
        let has = obj
            .get("last_assistant_message")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if !has {
            if let Some(m) = obj
                .get("transcript_path")
                .and_then(Value::as_str)
                .and_then(last_assistant_from_transcript)
            {
                obj.insert("last_assistant_message".into(), json!(m));
            }
        }
    }
    obj.remove("transcript_path");
    obj.remove("transcriptPath");
    // Everything a person or a tool wrote is cleaned before it leaves.
    for key in [
        "prompt",
        "userPrompt",
        "tool_input",
        "toolInput",
        "tool_response",
        "toolResponse",
        "toolResult",
        "error",
        "last_assistant_message",
        "lastAssistantMessage",
    ] {
        if let Some(v) = obj.get(key) {
            let cleaned = env.redactor.clean_json(v);
            obj.insert(key.into(), cleaned);
        }
    }
    let mut hints = RemoteHints {
        project: Some(project),
        ..Default::default()
    };
    if kind == HookKind::PreToolUse {
        for p in file_paths(obj.get("tool_input").unwrap_or(&Value::Null)) {
            let abs = if Path::new(&p).is_absolute() {
                PathBuf::from(&p)
            } else {
                cwd.join(&p)
            };
            if let Ok(m) = std::fs::metadata(&abs) {
                hints.file_sizes.insert(p, m.len());
            }
        }
    }
    obj.insert("cmr_remote".into(), hints.to_json());
    Some(raw)
}

fn file_paths(tool_input: &Value) -> Vec<String> {
    if let Some(list) = tool_input.get("filePaths").and_then(Value::as_array) {
        return list
            .iter()
            .filter_map(Value::as_str)
            .take(10)
            .map(str::to_string)
            .collect();
    }
    tool_input
        .get("file_path")
        .or_else(|| tool_input.get("notebook_path"))
        .and_then(Value::as_str)
        .map(|p| vec![p.to_string()])
        .unwrap_or_default()
}

/// Sends one event to the remote worker and returns the hook output. Any
/// failure gives the no-op output (and a log line); the event is not kept
/// on the laptop, as there is no local store in remote mode.
pub fn run(env: &HookEnv, remote: &RemoteWorker, kind: HookKind, stdin: &str) -> Value {
    let Some(payload) = prepare(env, kind, stdin) else {
        return noop_output(Some(kind));
    };
    let body = json!({"event": kind.event_name(), "payload": payload}).to_string();
    match remote.request("POST", "/api/v1/events", Some(&body), timeout_for(kind)) {
        Ok((200, text)) => match serde_json::from_str::<Value>(&text) {
            Ok(v) if v.is_object() => v,
            _ => {
                env.log(&format!(
                    "{kind:?}: remote worker sent a body that is not JSON"
                ));
                noop_output(Some(kind))
            }
        },
        Ok((code, text)) => {
            env.log(&format!(
                "{kind:?}: remote worker answered HTTP {code}: {}",
                text.chars().take(200).collect::<String>()
            ));
            noop_output(Some(kind))
        }
        Err(e) => {
            env.log(&format!(
                "{kind:?}: remote worker {}:{} unreachable: {e}",
                remote.host, remote.port
            ));
            noop_output(Some(kind))
        }
    }
}
