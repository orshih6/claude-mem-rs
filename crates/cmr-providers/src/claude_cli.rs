//! The user's own `claude -p`, one run per item.
//!
//! Runs `<command> -p --output-format json --model <m> --max-turns 1
//! --strict-mcp-config [extra_args]` with the prompt on stdin, in a fresh
//! temporary directory, with `CMR_INTERNAL=1` set so our hooks inside that
//! run exit at once and the observer's session is never recorded. The child
//! stays in the worker's process group and is killed on timeout and when
//! the worker stops (`kill_on_drop`).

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
        let workdir = std::env::temp_dir().join(format!("cmr-observer-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&workdir);
        let mut child = tokio::process::Command::new(cmd)
            .args([
                "-p",
                "--output-format",
                "json",
                "--model",
                &self.model,
                "--max-turns",
                "1",
                "--strict-mcp-config",
            ])
            .args(&self.extra_args)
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
    fn missing_command() {
        assert!(find_command("cmr-definitely-not-a-command").is_none());
    }
}
