//! Hook events and their input, after claude-mem's
//! `src/cli/adapters/claude-code.ts`.

use serde_json::Value;

/// The Claude Code hook points cmr handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookKind {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    Stop,
    SubagentStop,
    SessionEnd,
}

impl HookKind {
    /// Accepts Claude Code's event names and claude-mem's handler names
    /// (`context`, `session-init`, `file-context`, `observation`,
    /// `summarize`, `subagent-stop`, `session-end`), any case.
    pub fn parse(name: &str) -> Option<HookKind> {
        let n = name.trim().to_ascii_lowercase().replace('_', "-");
        Some(match n.as_str() {
            "sessionstart" | "session-start" | "context" => HookKind::SessionStart,
            "userpromptsubmit" | "user-prompt-submit" | "session-init" | "prompt" => {
                HookKind::UserPromptSubmit
            }
            "pretooluse" | "pre-tool-use" | "file-context" => HookKind::PreToolUse,
            "posttooluse"
            | "post-tool-use"
            | "posttoolusefailure"
            | "post-tool-use-failure"
            | "observation" => HookKind::PostToolUse,
            "stop" | "summarize" => HookKind::Stop,
            "subagentstop" | "subagent-stop" => HookKind::SubagentStop,
            "sessionend" | "session-end" => HookKind::SessionEnd,
            _ => return None,
        })
    }

    /// The name Claude Code uses in `hookSpecificOutput.hookEventName`.
    pub fn event_name(self) -> &'static str {
        match self {
            HookKind::SessionStart => "SessionStart",
            HookKind::UserPromptSubmit => "UserPromptSubmit",
            HookKind::PreToolUse => "PreToolUse",
            HookKind::PostToolUse => "PostToolUse",
            HookKind::Stop => "Stop",
            HookKind::SubagentStop => "SubagentStop",
            HookKind::SessionEnd => "SessionEnd",
        }
    }
}

/// One hook event, normalized.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HookInput {
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub source: Option<String>,
    pub prompt: Option<String>,
    pub tool_name: Option<String>,
    pub tool_input: Value,
    pub tool_response: Value,
    pub tool_use_id: Option<String>,
    pub transcript_path: Option<String>,
    pub last_assistant_message: Option<String>,
    pub agent_id: Option<String>,
    pub agent_type: Option<String>,
    /// The event was PostToolUseFailure.
    pub failed: bool,
    /// `hook_event_name` from the payload, if any.
    pub hook_event_name: Option<String>,
    /// Set when a laptop's hook sent the event to a remote worker: what the
    /// laptop knows and the server cannot see (the project from the local
    /// checkout, sizes of local files).
    pub remote: Option<RemoteHints>,
}

/// The `cmr_remote` object of an event sent to a remote worker.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteHints {
    pub project: Option<cmr_core::project::ProjectContext>,
    pub file_sizes: std::collections::HashMap<String, u64>,
}

impl RemoteHints {
    pub fn from_json(v: &Value) -> Option<RemoteHints> {
        let obj = v.as_object()?;
        let project = obj.get("project").and_then(|p| {
            let primary = p.get("primary")?.as_str()?.to_string();
            if primary.is_empty() {
                return None;
            }
            let mut all: Vec<String> = p
                .get("all")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            if all.first() != Some(&primary) {
                all.retain(|x| x != &primary);
                all.insert(0, primary.clone());
            }
            let root = p.get("root").and_then(Value::as_str).unwrap_or("");
            Some(cmr_core::project::ProjectContext {
                primary,
                all,
                root: root.into(),
            })
        });
        let file_sizes = obj
            .get("file_sizes")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_u64().map(|n| (k.clone(), n)))
                    .collect()
            })
            .unwrap_or_default();
        Some(RemoteHints {
            project,
            file_sizes,
        })
    }

    pub fn to_json(&self) -> Value {
        let mut m = serde_json::Map::new();
        if let Some(p) = &self.project {
            m.insert(
                "project".into(),
                serde_json::json!({"primary": p.primary, "all": p.all, "root": p.root.display().to_string()}),
            );
        }
        m.insert(
            "file_sizes".into(),
            serde_json::to_value(&self.file_sizes).unwrap_or_default(),
        );
        Value::Object(m)
    }
}

fn first_str(r: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| r.get(*k).and_then(Value::as_str).filter(|s| !s.is_empty()))
        .map(str::to_string)
}

fn first_val(r: &Value, keys: &[&str]) -> Value {
    keys.iter()
        .find_map(|k| r.get(*k).filter(|v| !v.is_null()))
        .cloned()
        .unwrap_or(Value::Null)
}

fn agent_field(r: &Value, keys: &[&str]) -> Option<String> {
    first_str(r, keys).filter(|s| s.len() <= 128)
}

/// Claude Code's stdin JSON (also accepts camelCase spellings, as
/// claude-mem's adapter does). The `raw` adapter is the same shape.
pub fn normalize(raw: &Value) -> HookInput {
    let hook_event_name = first_str(raw, &["hook_event_name", "hookEventName"]);
    let failed = hook_event_name.as_deref() == Some("PostToolUseFailure");
    let mut tool_response = first_val(raw, &["tool_response", "toolResponse", "toolResult"]);
    if failed && tool_response.is_null() {
        tool_response = serde_json::json!({
            "is_error": true,
            "error": raw.get("error").cloned().unwrap_or(Value::Null),
            "is_interrupt": raw.get("is_interrupt").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    let source = first_str(raw, &["source"])
        .filter(|s| matches!(s.as_str(), "startup" | "resume" | "clear" | "compact"));
    HookInput {
        session_id: first_str(raw, &["session_id", "sessionId", "id"]),
        cwd: first_str(raw, &["cwd"]),
        source,
        prompt: first_str(raw, &["prompt", "userPrompt"]),
        tool_name: first_str(raw, &["tool_name", "toolName"]),
        tool_input: first_val(raw, &["tool_input", "toolInput"]),
        tool_response,
        tool_use_id: first_str(raw, &["tool_use_id", "toolUseId"]),
        transcript_path: first_str(raw, &["transcript_path", "transcriptPath"]),
        last_assistant_message: first_str(raw, &["last_assistant_message", "lastAssistantMessage"]),
        agent_id: agent_field(raw, &["agent_id", "agentId"]),
        agent_type: agent_field(raw, &["agent_type", "agentType", "subagentType"]),
        failed,
        hook_event_name,
        remote: raw.get("cmr_remote").and_then(RemoteHints::from_json),
    }
}

/// The last assistant message in a Claude Code transcript (JSONL), for a
/// Stop event that did not carry `last_assistant_message`. Reads at most
/// the last 4 MB.
pub fn last_assistant_from_transcript(path: &str) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(4 * 1024 * 1024);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    for line in text.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v.get("type").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let content = v.pointer("/message/content");
        let text = match content {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => continue,
        };
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn event_names() {
        assert_eq!(
            HookKind::parse("SessionStart"),
            Some(HookKind::SessionStart)
        );
        assert_eq!(HookKind::parse("context"), Some(HookKind::SessionStart));
        assert_eq!(
            HookKind::parse("PostToolUseFailure"),
            Some(HookKind::PostToolUse)
        );
        assert_eq!(HookKind::parse("summarize"), Some(HookKind::Stop));
        assert_eq!(HookKind::parse("nope"), None);
    }

    #[test]
    fn failure_response() {
        let i = normalize(&json!({
            "hook_event_name": "PostToolUseFailure",
            "session_id": "s", "tool_name": "Bash", "tool_input": {"command": "x"},
            "error": "exit 1", "is_interrupt": false
        }));
        assert!(i.failed);
        assert_eq!(i.tool_response["error"], "exit 1");
        assert_eq!(i.tool_response["is_error"], true);
    }

    #[test]
    fn transcript_fallback() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("t.jsonl");
        std::fs::write(
            &p,
            [
                json!({"type": "user", "message": {"content": "hi"}}).to_string(),
                json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Done: fixed it."}, {"type": "tool_use"}]}}).to_string(),
                json!({"type": "assistant", "message": {"content": [{"type": "tool_use"}]}}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        assert_eq!(
            last_assistant_from_transcript(p.to_str().unwrap()).as_deref(),
            Some("Done: fixed it.")
        );
    }
}
