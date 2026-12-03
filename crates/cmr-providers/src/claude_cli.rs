//! The user's own `claude -p`, one run per item.
//!
//! Runs `<command> -p --output-format json --model <m> [extra_args]
//! <lockdown flags>` (see [`observer_args`]) with the prompt on stdin, in a
//! fresh temporary directory, with `CMR_INTERNAL=1` set so our hooks inside
//! that run exit at once and the observer's session is never recorded. The
//! child stays in the worker's process group and is killed on timeout and
//! when the worker stops (`kill_on_drop`).
//!
//! The prompt holds tool output of the observed session (web pages, files
//! of a cloned repository, command output), so it may carry a prompt
//! injection. The observer therefore runs with no tools at all, several
//! layers deep, as claude-mem's observer does
//! (`src/sdk/hardened-options.ts`): no built-in tools, an explicit deny
//! list, `dontAsk` permissions, none of the user's settings files, no MCP
//! servers, no slash commands and no saved session. `extra_args` may not
//! change any of that.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use cmr_core::config::ProviderConfig;
use cmr_core::prompts::Prompt;
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::{ProviderError, TextModel};

pub struct ClaudeCli {
    name: String,
    command: String,
    model: String,
    extra_args: Vec<String>,
    timeout: Duration,
}

impl ClaudeCli {
    pub fn new(name: &str, pc: &ProviderConfig, timeout: Duration) -> Self {
        ClaudeCli {
            name: name.to_string(),
            command: pc.command.clone().unwrap_or_else(|| "claude".into()),
            model: pc.model.clone().unwrap_or_else(|| "haiku".into()),
            extra_args: pc.extra_args.clone(),
            timeout,
        }
    }

    pub fn command(&self) -> &str {
        &self.command
    }

    /// The command as a path, or found on `PATH`.
    pub fn resolve_command(&self) -> Option<PathBuf> {
        find_command(&self.command)
    }

    pub fn command_exists(&self) -> bool {
        self.resolve_command().is_some()
    }
}

/// Tools denied by name, as claude-mem's `OBSERVER_DISALLOWED_TOOLS`.
/// `--tools=` already turns every built-in tool off; this list is a second
/// layer in case a CLI version ignores or drops that flag.
pub const OBSERVER_DISALLOWED_TOOLS: &[&str] = &[
    "Bash",
    "Read",
    "Write",
    "Edit",
    "MultiEdit",
    "Grep",
    "Glob",
    "LS",
    "WebFetch",
    "WebSearch",
    "Task",
    "Agent",
    "NotebookEdit",
    "AskUserQuestion",
    "TodoWrite",
    "SendMessage",
    "ListAgents",
    "Skill",
];

/// Flags `extra_args` may not carry, because each could give the observer
/// tools, permissions, settings, MCP servers or directories back.
pub const LOCKED_FLAGS: &[&str] = &[
    "--tools",
    "--allowedTools",
    "--allowed-tools",
    "--disallowedTools",
    "--disallowed-tools",
    "--permission-mode",
    "--permission-prompt-tool",
    "--dangerously-skip-permissions",
    "--allow-dangerously-skip-permissions",
    "--setting-sources",
    "--settings",
    "--mcp-config",
    "--strict-mcp-config",
    "--add-dir",
    "--plugin-dir",
    "--agents",
    "--agent",
    "--max-turns",
    "--continue",
    "--resume",
    "-c",
    "-r",
];

/// The first entry of `extra_args` that would weaken the lockdown.
pub fn locked_extra_arg(extra_args: &[String]) -> Option<&str> {
    extra_args.iter().map(String::as_str).find(|a| {
        LOCKED_FLAGS
            .iter()
            .any(|f| a == f || a.strip_prefix(f).is_some_and(|r| r.starts_with('=')))
    })
}

/// The full argv after the command. The lockdown flags come last and each
/// is one token (`--flag=value`), so a variadic flag in `extra_args` cannot
/// swallow them and none can be overridden by a later flag.
pub fn observer_args(model: &str, extra_args: &[String]) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-p".into(),
        "--output-format".into(),
        "json".into(),
        "--model".into(),
        model.into(),
    ];
    args.extend(extra_args.iter().cloned());
    args.extend([
        "--max-turns=1".to_string(),
        // No built-in tools at all.
        "--tools=".to_string(),
        // Every known tool denied by name too.
        format!("--disallowedTools={}", OBSERVER_DISALLOWED_TOOLS.join(",")),
        // Deny anything that is not approved ahead (nothing is).
        "--permission-mode=dontAsk".to_string(),
        // None of the user's, project's or local settings files: their allow
        // rules, default mode, hooks and MCP servers do not reach here.
        "--setting-sources=".to_string(),
        // No MCP servers (none given with --mcp-config).
        "--strict-mcp-config".to_string(),
        "--disable-slash-commands".to_string(),
        "--no-session-persistence".to_string(),
    ]);
    args
}

pub fn find_command(command: &str) -> Option<PathBuf> {
    let p = Path::new(command);
    if p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(command))
        .find(|c| c.is_file())
}

fn classify_failure(text: &str) -> ProviderError {
    let lower = text.to_lowercase();
    let short: String = text.chars().take(300).collect();
    if lower.contains("usage limit")
        || lower.contains("rate limit")
        || lower.contains("quota")
        || lower.contains("credit balance")
        || lower.contains("limit reached")
    {
        ProviderError::Quota(short)
    } else if lower.contains("login")
        || lower.contains("log in")
        || lower.contains("authenticat")
        || lower.contains("api key")
        || lower.contains("401")
    {
        ProviderError::Auth(short)
    } else {
        ProviderError::Other(short)
    }
}

#[async_trait]
impl TextModel for ClaudeCli {
    fn id(&self) -> String {
        format!("{}:{}", self.name, self.model)
    }

    async fn complete(&self, prompt: &Prompt) -> Result<String, ProviderError> {
        let Some(cmd) = self.resolve_command() else {
            return Err(ProviderError::Unavailable(format!(
                "{} not found",
                self.command
            )));
        };
        if let Some(bad) = locked_extra_arg(&self.extra_args) {
            return Err(ProviderError::Unavailable(format!(
                "extra_args may not contain {bad}: it would loosen the observer's no-tools lockdown"
            )));
        }
        let workdir = std::env::temp_dir().join(format!("cmr-observer-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&workdir);
        let mut child = tokio::process::Command::new(cmd)
            .args(observer_args(&self.model, &self.extra_args))
            .current_dir(&workdir)
            .env(cmr_core::INTERNAL_ENV, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| ProviderError::Unavailable(format!("{}: {e}", self.command)))?;
        let input = prompt.joined();
        let mut stdin = child.stdin.take().expect("piped stdin");
        let run = async move {
            let _ = stdin.write_all(input.as_bytes()).await;
            drop(stdin);
            child.wait_with_output().await
        };
        let out = match tokio::time::timeout(self.timeout, run).await {
            Ok(r) => r.map_err(|e| ProviderError::Other(e.to_string()))?,
            // Dropping the future drops the child, which kills it.
            Err(_) => return Err(ProviderError::Timeout),
        };
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        let parsed: Option<Value> = serde_json::from_str(stdout.trim()).ok();
        if let Some(v) = &parsed {
            let is_error = v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
            let result = v.get("result").and_then(Value::as_str).unwrap_or("");
            if is_error || !out.status.success() {
                return Err(classify_failure(&format!("{result} {stderr}")));
            }
            return Ok(result.to_string());
        }
        if !out.status.success() {
            return Err(classify_failure(&format!("{stdout} {stderr}")));
        }
        // Not JSON (an older CLI or `--output-format text` in extra_args).
        Ok(stdout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies() {
        assert!(matches!(
            classify_failure("Claude AI usage limit reached"),
            ProviderError::Quota(_)
        ));
        assert!(matches!(
            classify_failure("Invalid API key · Please run /login"),
            ProviderError::Auth(_)
        ));
        assert!(matches!(classify_failure("boom"), ProviderError::Other(_)));
    }

    #[test]
    fn observer_argv_is_locked_down() {
        let a = observer_args("haiku", &[]);
        assert_eq!(
            &a[..5],
            ["-p", "--output-format", "json", "--model", "haiku"]
        );
        for want in [
            "--max-turns=1",
            "--tools=",
            "--permission-mode=dontAsk",
            "--setting-sources=",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-session-persistence",
        ] {
            assert!(a.iter().any(|x| x == want), "missing {want} in {a:?}");
        }
        let deny = a
            .iter()
            .find_map(|x| x.strip_prefix("--disallowedTools="))
            .expect("deny list");
        for t in [
            "Bash",
            "Read",
            "Write",
            "Edit",
            "Grep",
            "Glob",
            "WebFetch",
            "WebSearch",
            "Task",
            "SendMessage",
            "ListAgents",
        ] {
            assert!(deny.split(',').any(|x| x == t), "{t} not denied");
        }
        // No bare `--tools` whose empty value a shell or spawner could drop.
        assert!(!a.iter().any(|x| x == "--tools"));
    }

    #[test]
    fn extra_args_come_before_the_lockdown() {
        let extra = vec!["--fallback-model".to_string(), "sonnet".to_string()];
        let a = observer_args("haiku", &extra);
        let at = a.iter().position(|x| x == "sonnet").unwrap();
        let lock = a.iter().position(|x| x == "--tools=").unwrap();
        assert!(at < lock);
        assert_eq!(locked_extra_arg(&extra), None);
    }

    #[test]
    fn extra_args_cannot_unlock() {
        for bad in [
            "--tools",
            "--tools=Bash",
            "--allowedTools=Read",
            "--permission-mode",
            "--dangerously-skip-permissions",
            "--setting-sources=user",
            "--settings",
            "--mcp-config=x.json",
            "--add-dir",
        ] {
            let extra = vec![bad.to_string()];
            assert_eq!(locked_extra_arg(&extra), Some(bad), "{bad} allowed");
        }
        // A flag that only shares a prefix is fine.
        assert_eq!(locked_extra_arg(&["--toolsy".to_string()]), None);
    }

    #[test]
    fn missing_command() {
        assert!(find_command("cmr-definitely-not-a-command").is_none());
    }
}
