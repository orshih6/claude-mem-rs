//! `config.toml` and env overrides.
//!
//! Every key is optional; a missing file means all defaults. An env variable
//! `CMR_<SECTION>_<KEY>` (for example `CMR_QUEUE_MAX_ATTEMPTS=5` or
//! `CMR_PROVIDER_CHAIN=ollama,none`) overrides the file. Values are read as
//! TOML when they parse (`5`, `true`, `["a", "b"]`), as a comma-separated
//! list where the key is a list, and as a string otherwise.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::paths::DataDir;

pub const ENV_PREFIX: &str = "CMR_";

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("reading {0}: {1}")]
    Io(String, std::io::Error),
    #[error("parsing {0}: {1}")]
    Parse(String, String),
    #[error("invalid config: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub capture: CaptureConfig,
    pub privacy: PrivacyConfig,
    pub provider: ProviderSection,
    pub queue: QueueConfig,
    pub context: ContextConfig,
    pub observer: ObserverConfig,
    pub search: SearchConfig,
    pub worker: WorkerConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CaptureConfig {
    /// Tools never observed (claude-mem: CLAUDE_MEM_SKIP_TOOLS).
    pub skip_tools: Vec<String>,
    /// Do not observe tool calls made by subagents.
    pub skip_subagents: bool,
    /// Glob patterns on the project name or the working directory.
    pub excluded_projects: Vec<String>,
    /// Also keep the redacted raw tool input and output (`tool_events`).
    pub raw_tool_events: bool,
    /// Mode name: `code` is built in, others load from `<data>/modes/<name>.json`.
    pub mode: String,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        CaptureConfig {
            skip_tools: [
                "ListMcpResourcesTool",
                "SlashCommand",
                "Skill",
                "TodoWrite",
                "AskUserQuestion",
            ]
            .map(String::from)
            .to_vec(),
            skip_subagents: false,
            excluded_projects: Vec::new(),
            raw_tool_events: false,
            mode: "code".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrivacyConfig {
    /// Redact secrets before anything is stored or sent (on by default).
    pub redact: bool,
    /// Built-in pattern names to turn off.
    pub disabled_patterns: Vec<String>,
    /// Extra patterns, Rust regex syntax.
    pub custom_patterns: Vec<CustomPattern>,
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        PrivacyConfig {
            redact: true,
            disabled_patterns: Vec::new(),
            custom_patterns: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomPattern {
    pub name: String,
    pub regex: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnQuota {
    /// Skip the provider for `pause_minutes`; items wait or go to the next
    /// provider in the chain. Nothing is lost.
    Pause,
    /// Mark the item failed (claude-mem's behaviour: no replay of paid work).
    Discard,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderSection {
    /// Providers tried in order. `none` always succeeds.
    pub chain: Vec<String>,
    pub timeout_secs: u64,
    pub on_quota: OnQuota,
    pub pause_minutes: u64,
    /// Named provider blocks, `[provider.<name>]`.
    #[serde(flatten)]
    pub named: BTreeMap<String, ProviderConfig>,
}

impl Default for ProviderSection {
    fn default() -> Self {
        ProviderSection {
            // Owner decision (DESIGN.md 8.2): claude -p first, no-LLM fallback.
            chain: vec!["claude".into(), "none".into()],
            timeout_secs: 180,
            on_quota: OnQuota::Pause,
            pause_minutes: 30,
            named: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProviderConfig {
    /// `openai-compatible`, `claude-cli` or `none`.
    pub kind: String,
    pub base_url: Option<String>,
    pub model: Option<String>,
    /// Name of an env variable holding the key. Never the key itself.
    pub api_key_env: Option<String>,
    /// For `claude-cli`: the command to run.
    pub command: Option<String>,
    /// For `claude-cli`: extra arguments after the defaults.
    pub extra_args: Vec<String>,
    /// For `claude-cli`: a file holding an OAuth token (`claude
    /// setup-token`), passed to the child as `CLAUDE_CODE_OAUTH_TOKEN`. For
    /// a `claude` whose own stored login is not the one to use. `~/` is
    /// the home directory. The token is never logged or stored by cmr.
    pub oauth_token_file: Option<String>,
    pub timeout_secs: Option<u64>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
}

impl ProviderSection {
    /// The config for a provider name: a `[provider.<name>]` block, else a
    /// built-in preset (`claude`, `none`, `ollama`, `llamacpp`, `lmstudio`,
    /// `vllm`).
    pub fn resolve(&self, name: &str) -> Option<ProviderConfig> {
        if let Some(p) = self.named.get(name) {
            let mut p = p.clone();
            if p.kind.is_empty() {
                p.kind = preset(name)
                    .map(|x| x.kind)
                    .unwrap_or_else(|| "openai-compatible".into());
            }
            if let Some(pre) = preset(name) {
                p.base_url = p.base_url.or(pre.base_url);
                p.model = p.model.or(pre.model);
                p.command = p.command.or(pre.command);
            }
            return Some(p);
        }
        preset(name)
    }
}

fn preset(name: &str) -> Option<ProviderConfig> {
    let oa = |url: &str, model: &str| ProviderConfig {
        kind: "openai-compatible".into(),
        base_url: Some(url.into()),
        model: Some(model.into()),
        ..Default::default()
    };
    Some(match name {
        "none" => ProviderConfig {
            kind: "none".into(),
            ..Default::default()
        },
        "claude" => ProviderConfig {
            kind: "claude-cli".into(),
            command: Some("claude".into()),
            // An alias, never a dated model id: it follows the newest model.
            model: Some("haiku".into()),
            ..Default::default()
        },
        "ollama" => oa("http://127.0.0.1:11434/v1", "qwen2.5-coder:7b"),
        "llamacpp" => oa("http://127.0.0.1:8080/v1", "default"),
        "lmstudio" => oa("http://127.0.0.1:1234/v1", "default"),
        "vllm" => oa("http://127.0.0.1:8000/v1", "default"),
        _ => return None,
    })
}

/// How a tool event is compressed into observations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ObserverConfig {
    /// Memories from earlier sessions of the project, most similar to the
    /// tool event, shown to the model so it can point at one instead of
    /// writing it again (like mem0's existing memories). 0 turns it off.
    pub similar_memories: usize,
}

impl Default for ObserverConfig {
    fn default() -> Self {
        ObserverConfig {
            similar_memories: 8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QueueConfig {
    pub max_attempts: i64,
    pub max_age_hours: i64,
    /// Queue runners in the worker (claude-mem: CLAUDE_MEM_MAX_CONCURRENT_AGENTS).
    pub concurrency: usize,
    /// Items waiting at most. A hook drops new events past this, so an
    /// outage can never build an unbounded backlog.
    pub max_pending: i64,
    pub lease_secs: i64,
}

impl Default for QueueConfig {
    fn default() -> Self {
        QueueConfig {
            max_attempts: 3,
            max_age_hours: 24,
            concurrency: 2,
            max_pending: 5_000,
            lease_secs: 300,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContextConfig {
    pub observations: usize,
    pub full_count: usize,
    /// `narrative` or `facts`.
    pub full_field: String,
    pub sessions: usize,
    pub show_last_summary: bool,
    /// Hard limit of the injected text, in characters (claude-mem: 10,000,
    /// what Claude Code passes through without moving it to a file).
    pub max_chars: usize,
    pub file_context: bool,
    pub semantic_inject: bool,
    /// A one-line `systemMessage` banner at session start.
    pub banner: bool,
    /// ACT-R reinforcement weight for the session-start selection
    /// (claude-mem: `CLAUDE_MEM_REINFORCE_ALPHA`). 0 is off: the N newest
    /// observations. Above 0, older observations that keep being re-confirmed
    /// can take the place of newer ones (`cmr_storage::reinforce`).
    pub reinforce_alpha: f64,
    /// Count an observation as re-confirmed when Claude fetches it with
    /// `get_observations`. Not in claude-mem, which re-confirms only on a
    /// duplicate write. Being shown in context never counts.
    pub reinforce_on_fetch: bool,
}

impl Default for ContextConfig {
    fn default() -> Self {
        ContextConfig {
            observations: 50,
            full_count: 0,
            full_field: "narrative".into(),
            sessions: 10,
            show_last_summary: true,
            max_chars: 10_000,
            file_context: true,
            semantic_inject: false,
            banner: true,
            reinforce_alpha: 0.0,
            reinforce_on_fetch: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SearchConfig {
    /// "auto" (the model when fetched), "onnx", "fake" (tests), "off".
    pub embedder: String,
    pub model: String,
    /// Vector hits older than this are left out unless a date filter is set.
    pub recency_days: u32,
    /// Vector hits below this cosine similarity are left out.
    pub min_similarity: f32,
    /// How much a shared name (file, code name, proper name) between the
    /// query and an observation lifts it, from 0 (off) to 1. At 0.5 a match
    /// is worth half a first place in one ranked list (mem0's weight).
    pub entity_boost: f32,
    /// "auto" (the reranker model when fetched), "onnx", "fake" (tests),
    /// "off".
    pub reranker: String,
    pub rerank_model: String,
    /// How many of the best candidates the reranker reads, 0 (off) to 100.
    pub rerank_candidates: usize,
}

impl Default for SearchConfig {
    fn default() -> Self {
        SearchConfig {
            embedder: "auto".into(),
            model: "all-MiniLM-L6-v2".into(),
            recency_days: 90,
            min_similarity: 0.25,
            entity_boost: 0.5,
            reranker: "auto".into(),
            rerank_model: "ms-marco-MiniLM-L6-v2".into(),
            rerank_candidates: 20,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkerConfig {
    pub bind: String,
    /// 0 = any free port; the worker writes the one it got to worker.json.
    pub port: u16,
    /// Exit after this many seconds with an empty queue and no requests.
    /// 0 = never.
    pub idle_exit_secs: u64,
    /// Start the worker from a hook when work was queued and none runs.
    pub autostart: bool,
    /// A remote worker (shared server). Empty = local.
    pub url: String,
    /// Required to bind a non-loopback address. Read from this env variable.
    pub token_env: String,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        WorkerConfig {
            bind: "127.0.0.1".into(),
            port: 0,
            idle_exit_secs: 600,
            autostart: true,
            url: String::new(),
            token_env: String::new(),
        }
    }
}

/// Where each effective value came from, for `cmr config show`.
#[derive(Debug, Clone, Default)]
pub struct ConfigSources {
    pub file: Option<String>,
    pub env: Vec<String>,
}

impl Config {
    /// Loads `<data>/config.toml` (if present) and applies env overrides.
    pub fn load(data: &DataDir) -> Result<(Config, ConfigSources), ConfigError> {
        let env: Vec<(String, String)> = std::env::vars()
            .filter(|(k, _)| k.starts_with(ENV_PREFIX))
            .collect();
        Self::load_from(&data.config_path(), &env)
    }

    pub fn load_from(
        path: &Path,
        env: &[(String, String)],
    ) -> Result<(Config, ConfigSources), ConfigError> {
        let mut sources = ConfigSources::default();
        let mut value = toml::Value::try_from(Config::default())
            .map_err(|e| ConfigError::Invalid(e.to_string()))?;
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let file: toml::Value = toml::from_str(&text)
                    .map_err(|e| ConfigError::Parse(path.display().to_string(), e.to_string()))?;
                merge(&mut value, file);
                sources.file = Some(path.display().to_string());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(ConfigError::Io(path.display().to_string(), e)),
        }
        for (k, v) in env {
            if apply_env(&mut value, k, v) {
                sources.env.push(k.clone());
            }
        }
        let cfg: Config = value.try_into().map_err(|e: toml::de::Error| {
            ConfigError::Parse(path.display().to_string(), e.to_string())
        })?;
        cfg.validate()?;
        Ok((cfg, sources))
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.provider.chain.is_empty() {
            return Err(ConfigError::Invalid("provider.chain is empty".into()));
        }
        for name in &self.provider.chain {
            let Some(p) = self.provider.resolve(name) else {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?} in provider.chain has no [provider.{name}] block and is not a preset"
                )));
            };
            if !matches!(p.kind.as_str(), "openai-compatible" | "claude-cli" | "none") {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}: unknown kind {:?}",
                    p.kind
                )));
            }
        }
        let alpha = self.context.reinforce_alpha;
        if !alpha.is_finite() || alpha < 0.0 {
            return Err(ConfigError::Invalid(format!(
                "context.reinforce_alpha must be a number of 0 or more, not {alpha}"
            )));
        }
        if !(0.0..=1.0).contains(&self.search.entity_boost) {
            return Err(ConfigError::Invalid(format!(
                "search.entity_boost must be from 0 to 1, not {}",
                self.search.entity_boost
            )));
        }
        if self.search.rerank_candidates > 100 {
            return Err(ConfigError::Invalid(format!(
                "search.rerank_candidates must be from 0 to 100, not {}",
                self.search.rerank_candidates
            )));
        }
        if self.observer.similar_memories > 30 {
            return Err(ConfigError::Invalid(format!(
                "observer.similar_memories must be from 0 to 30, not {}",
                self.observer.similar_memories
            )));
        }
        if self.queue.concurrency == 0 {
            return Err(ConfigError::Invalid(
                "queue.concurrency must be at least 1".into(),
            ));
        }
        Ok(())
    }

    /// The effective config as TOML.
    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }
}

fn merge(base: &mut toml::Value, over: toml::Value) {
    match (base, over) {
        (toml::Value::Table(b), toml::Value::Table(o)) => {
            for (k, v) in o {
                match b.get_mut(&k) {
                    Some(existing) if existing.is_table() && v.is_table() => merge(existing, v),
                    _ => {
                        b.insert(k, v);
                    }
                }
            }
        }
        (b, o) => *b = o,
    }
}

const SECTIONS: &[&str] = &[
    "capture", "privacy", "provider", "queue", "context", "observer", "search", "worker",
];

/// Applies `CMR_<SECTION>_<KEY>`. Returns false for variables that are not
/// config keys (for example `CMR_DATA_DIR`).
fn apply_env(value: &mut toml::Value, key: &str, raw: &str) -> bool {
    let Some(rest) = key.strip_prefix(ENV_PREFIX) else {
        return false;
    };
    let rest = rest.to_ascii_lowercase();
    for section in SECTIONS {
        let Some(field) = rest.strip_prefix(&format!("{section}_")) else {
            continue;
        };
        let Some(table) = value.get_mut(*section).and_then(|t| t.as_table_mut()) else {
            return false;
        };
        let Some(existing) = table.get(field) else {
            return false;
        };
        let parsed = parse_env_value(raw, existing);
        table.insert(field.to_string(), parsed);
        return true;
    }
    false
}

fn parse_env_value(raw: &str, existing: &toml::Value) -> toml::Value {
    if let Ok(t) = toml::from_str::<toml::Table>(&format!("v = {raw}")) {
        if let Some(v) = t.get("v") {
            if std::mem::discriminant(v) == std::mem::discriminant(existing)
                || (existing.is_float() && v.is_integer())
            {
                return v.clone();
            }
        }
    }
    if existing.is_array() {
        return toml::Value::Array(
            raw.split(',')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(|s| toml::Value::String(s.to_string()))
                .collect(),
        );
    }
    toml::Value::String(raw.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_without_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let (cfg, src) = Config::load_from(&dir.path().join("config.toml"), &[]).unwrap();
        assert_eq!(cfg, Config::default());
        assert!(src.file.is_none());
        assert_eq!(cfg.provider.chain, vec!["claude", "none"]);
    }

    #[test]
    fn file_and_env_override() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            r#"
[queue]
max_attempts = 7
[provider]
chain = ["local", "none"]
[provider.local]
kind = "openai-compatible"
base_url = "http://127.0.0.1:9/v1"
model = "m"
"#,
        )
        .unwrap();
        let env = vec![
            ("CMR_QUEUE_CONCURRENCY".to_string(), "4".to_string()),
            ("CMR_CAPTURE_SKIP_TOOLS".to_string(), "A, B".to_string()),
            ("CMR_DATA_DIR".to_string(), "/x".to_string()),
        ];
        let (cfg, src) = Config::load_from(&path, &env).unwrap();
        assert_eq!(cfg.queue.max_attempts, 7);
        assert_eq!(cfg.queue.concurrency, 4);
        assert_eq!(cfg.capture.skip_tools, vec!["A", "B"]);
        assert_eq!(cfg.provider.chain, vec!["local", "none"]);
        let local = cfg.provider.resolve("local").unwrap();
        assert_eq!(local.base_url.as_deref(), Some("http://127.0.0.1:9/v1"));
        assert_eq!(src.env.len(), 2);
    }

    #[test]
    fn unknown_provider_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[provider]\nchain = [\"nope\"]\n").unwrap();
        assert!(Config::load_from(&path, &[]).is_err());
    }

    #[test]
    fn reranker_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let c = Config::load_from(&path, &[]).unwrap().0;
        assert_eq!(c.search.reranker, "auto");
        assert_eq!(c.search.rerank_candidates, 20);
        std::fs::write(&path, "[search]\nrerank_candidates = 101\n").unwrap();
        assert!(Config::load_from(&path, &[]).is_err());
        std::fs::write(
            &path,
            "[search]\nreranker = \"off\"\nrerank_candidates = 0\n",
        )
        .unwrap();
        assert!(Config::load_from(&path, &[]).is_ok());
    }

    #[test]
    fn unknown_key_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[queue]\nmax_atempts = 2\n").unwrap();
        assert!(Config::load_from(&path, &[]).is_err());
    }
}
