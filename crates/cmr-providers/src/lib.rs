//! Compressors: turn a tool event into observations and a session into a
//! summary.
//!
//! - [`none::NoneProvider`]: no model, deterministic, always works.
//! - [`openai::OpenAiCompatible`]: any `/v1/chat/completions` endpoint
//!   (Ollama, llama.cpp `llama-server`, LM Studio, vLLM).
//! - [`claude_cli::ClaudeCli`]: the user's own `claude -p`.
//!
//! The model providers share [`ModelCompressor`]: build the prompt, ask the
//! model, parse the XML, and ask once more with the schema restated when the
//! reply does not parse (claude-mem: retry once in a fresh generation).

pub mod claude_cli;
pub mod none;
pub mod openai;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use cmr_core::config::{Config, ProviderConfig};
use cmr_core::jobs::{ObservationJob, SummaryJob};
use cmr_core::parser::{
    parse_agent_xml, parse_duplicate_refs, ParseResult, ParsedObservation, ParsedSummary,
};
use cmr_core::prompts::{observation_prompt, summary_prompt, Prompt};
use cmr_core::Mode;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ProviderError {
    /// Connection refused, binary missing, model unknown: try the next
    /// provider in the chain.
    #[error("unavailable: {0}")]
    Unavailable(String),
    #[error("rate limited")]
    RateLimited { retry_after: Option<Duration> },
    /// Out of quota or credit: pause or discard (config).
    #[error("quota: {0}")]
    Quota(String),
    #[error("authentication: {0}")]
    Auth(String),
    /// The reply did not parse, even after one retry.
    #[error("bad output: {0}")]
    BadOutput(String),
    #[error("timed out")]
    Timeout,
    #[error("{0}")]
    Other(String),
}

/// What a compressor made of a tool event.
#[derive(Debug, Clone, PartialEq)]
pub enum Observed {
    Observations(Vec<ParsedObservation>),
    /// The model (or the fallback) judged the event noise.
    Skipped(Option<String>),
    /// The event only repeats existing memories: their numbers in the
    /// job's `similar_memories`, from 1 (`<duplicate_of id="N" />`).
    Duplicates(Vec<u32>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Summarized {
    Summary(ParsedSummary),
    Skipped(Option<String>),
}

#[async_trait]
pub trait Compressor: Send + Sync {
    /// For logs and the `generated_by` column, e.g. `ollama:qwen2.5-coder:7b`.
    fn id(&self) -> String;
    async fn observe(&self, job: &ObservationJob) -> Result<Observed, ProviderError>;
    async fn summarize(&self, job: &SummaryJob) -> Result<Summarized, ProviderError>;
}

/// A model that answers a prompt with text.
#[async_trait]
pub trait TextModel: Send + Sync {
    fn id(&self) -> String;
    async fn complete(&self, prompt: &Prompt) -> Result<String, ProviderError>;
}

/// Turns a [`TextModel`] into a [`Compressor`] with claude-mem's prompts
/// and parser.
pub struct ModelCompressor<M: TextModel> {
    pub model: M,
    pub mode: Mode,
}

#[async_trait]
impl<M: TextModel> Compressor for ModelCompressor<M> {
    fn id(&self) -> String {
        self.model.id()
    }

    async fn observe(&self, job: &ObservationJob) -> Result<Observed, ProviderError> {
        let types = self.mode.type_ids();
        let first = self.mode.first_type().to_string();
        let mut job = job.clone();
        for attempt in 0..2 {
            job.restate_schema = attempt > 0;
            let reply = self
                .model
                .complete(&observation_prompt(&job, &self.mode))
                .await?;
            // Numbers that name a shown memory. New observations win over
            // them: a reply with both stores the observations.
            let refs: Vec<u32> = if job.similar_memories.is_empty() {
                Vec::new()
            } else {
                parse_duplicate_refs(&reply)
                    .into_iter()
                    .filter(|n| (1..=job.similar_memories.len() as u32).contains(n))
                    .collect()
            };
            match parse_agent_xml(&reply, &types, &first) {
                ParseResult::Observations(o) => return Ok(Observed::Observations(o)),
                _ if !refs.is_empty() => return Ok(Observed::Duplicates(refs)),
                ParseResult::Skip(r) => return Ok(Observed::Skipped(r)),
                ParseResult::Summary(_) | ParseResult::Invalid => continue,
            }
        }
        Err(ProviderError::BadOutput(
            "no <observation> or <skip_summary/> after one retry".into(),
        ))
    }

    async fn summarize(&self, job: &SummaryJob) -> Result<Summarized, ProviderError> {
        let types = self.mode.type_ids();
        let first = self.mode.first_type().to_string();
        let prompt = summary_prompt(job, &self.mode);
        for _ in 0..2 {
            let reply = self.model.complete(&prompt).await?;
            match parse_agent_xml(&reply, &types, &first) {
                ParseResult::Summary(s) if s.has_progress() => return Ok(Summarized::Summary(s)),
                // claude-mem does not store a summary without progress.
                ParseResult::Summary(_) => {
                    return Ok(Summarized::Skipped(Some("no progress".into())))
                }
                ParseResult::Skip(r) => return Ok(Summarized::Skipped(r)),
                ParseResult::Observations(_) | ParseResult::Invalid => continue,
            }
        }
        Err(ProviderError::BadOutput(
            "no <summary> or <skip_summary/> after one retry".into(),
        ))
    }
}

/// One provider of the chain, with its config name.
pub struct ChainEntry {
    pub name: String,
    pub compressor: Arc<dyn Compressor>,
}

/// The provider chain from config, plus notes for status output (for
/// example "claude not found, using none").
pub struct Chain {
    pub entries: Vec<ChainEntry>,
    pub notes: Vec<String>,
}

/// Builds the chain. A `claude-cli` provider whose command is not found is
/// left out with a note. If nothing usable is left, the chain is `none`, so
/// there is always a provider that works.
pub fn build_chain(config: &Config, mode: &Mode) -> Chain {
    let mut entries = Vec::new();
    let mut notes = Vec::new();
    let default_timeout = Duration::from_secs(config.provider.timeout_secs.max(1));
    for name in &config.provider.chain {
        let Some(pc) = config.provider.resolve(name) else {
            notes.push(format!("provider {name:?} is not configured; skipped"));
            continue;
        };
        let timeout = pc
            .timeout_secs
            .map(Duration::from_secs)
            .unwrap_or(default_timeout);
        let c: Arc<dyn Compressor> = match pc.kind.as_str() {
            "none" => Arc::new(none::NoneProvider::new(mode.clone())),
            "openai-compatible" => match openai::OpenAiCompatible::new(name, &pc, timeout) {
                Ok(m) => Arc::new(ModelCompressor {
                    model: m,
                    mode: mode.clone(),
                }),
                Err(e) => {
                    notes.push(format!("provider {name:?}: {e}; skipped"));
                    continue;
                }
            },
            "claude-cli" => {
                let m = claude_cli::ClaudeCli::new(name, &pc, timeout);
                if !m.command_exists() {
                    notes.push(format!(
                        "provider {name:?}: command {:?} not found on PATH; using the next provider",
                        m.command()
                    ));
                    continue;
                }
                Arc::new(ModelCompressor {
                    model: m,
                    mode: mode.clone(),
                })
            }
            other => {
                notes.push(format!(
                    "provider {name:?}: unknown kind {other:?}; skipped"
                ));
                continue;
            }
        };
        entries.push(ChainEntry {
            name: name.clone(),
            compressor: c,
        });
    }
    if entries.is_empty() {
        notes.push("no configured provider is usable; using none".into());
        entries.push(ChainEntry {
            name: "none".into(),
            compressor: Arc::new(none::NoneProvider::new(mode.clone())),
        });
    }
    Chain { entries, notes }
}

/// The resolved config of a provider (re-exported for the CLI).
pub fn describe(config: &Config, name: &str) -> Option<ProviderConfig> {
    config.provider.resolve(name)
}
