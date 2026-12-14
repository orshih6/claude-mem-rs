//! Row types.

use serde::{Deserialize, Serialize};

/// Where a session came from (claude-mem: `platform_source`).
pub const DEFAULT_PLATFORM: &str = "claude";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    Active,
    Completed,
    Failed,
}

impl SessionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionStatus::Active => "active",
            SessionStatus::Completed => "completed",
            SessionStatus::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "active" => Some(SessionStatus::Active),
            "completed" => Some(SessionStatus::Completed),
            "failed" => Some(SessionStatus::Failed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: i64,
    pub content_session_id: String,
    pub memory_session_id: String,
    pub platform_source: String,
    pub project: String,
    pub cwd: Option<String>,
    pub user_prompt: Option<String>,
    pub custom_title: Option<String>,
    pub status: SessionStatus,
    pub prompt_counter: i64,
    pub started_at_epoch: i64,
    pub completed_at_epoch: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct NewSession {
    pub content_session_id: String,
    /// Defaults to [`DEFAULT_PLATFORM`].
    pub platform_source: Option<String>,
    pub project: String,
    pub cwd: Option<String>,
    pub user_prompt: Option<String>,
    /// Generated (UUID v4) when absent. The importer passes claude-mem's.
    pub memory_session_id: Option<String>,
    pub started_at_epoch: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub id: i64,
    pub memory_session_id: String,
    pub project: String,
    pub merged_into_project: Option<String>,
    #[serde(rename = "type")]
    pub obs_type: String,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub narrative: Option<String>,
    pub text: Option<String>,
    pub facts: Vec<String>,
    pub concepts: Vec<String>,
    pub files_read: Vec<String>,
    pub files_modified: Vec<String>,
    pub prompt_number: Option<i64>,
    pub discovery_tokens: i64,
    pub content_hash: String,
    pub generated_by: Option<String>,
    pub agent_type: Option<String>,
    pub agent_id: Option<String>,
    pub metadata: Option<serde_json::Value>,
    pub occurrence_count: i64,
    pub relevance_count: i64,
    pub created_at_epoch: i64,
    /// ACT-R reinforcement history: UTC days the row was re-confirmed
    /// (see `reinforce`). Empty for rows written before migration 3.
    #[serde(default)]
    pub reinforcement_dates: Vec<String>,
    /// Last UTC day (`YYYY-MM-DD`) the row is shown in search and context;
    /// `None` never expires (migration 5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

impl Observation {
    /// True when the expiry day is before `today` (`YYYY-MM-DD`, UTC).
    pub fn is_expired_on(&self, today: &str) -> bool {
        self.expires_at.as_deref().is_some_and(|d| d < today)
    }
}

impl crate::reinforce::Rankable for Observation {
    fn created_at_epoch(&self) -> i64 {
        self.created_at_epoch
    }
    fn reinforcement_dates(&self) -> &[String] {
        &self.reinforcement_dates
    }
}

#[derive(Debug, Clone, Default)]
pub struct NewObservation {
    pub memory_session_id: String,
    pub project: String,
    pub obs_type: String,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub narrative: Option<String>,
    pub text: Option<String>,
    pub facts: Vec<String>,
    pub concepts: Vec<String>,
    pub files_read: Vec<String>,
    pub files_modified: Vec<String>,
    pub prompt_number: Option<i64>,
    pub discovery_tokens: i64,
    /// Provider and model that wrote it, or `none` for the no-LLM fallback.
    pub generated_by: Option<String>,
    pub agent_type: Option<String>,
    pub agent_id: Option<String>,
    pub metadata: Option<serde_json::Value>,
    pub created_at_epoch: Option<i64>,
    /// Last UTC day it is shown (`YYYY-MM-DD`); `None` never expires.
    pub expires_at: Option<String>,
}

/// Result of storing an observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredObservation {
    pub id: i64,
    /// False when an identical observation (same session, title and
    /// narrative) already existed; its `occurrence_count` was raised instead.
    pub inserted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub id: i64,
    pub memory_session_id: String,
    pub project: String,
    pub merged_into_project: Option<String>,
    pub request: Option<String>,
    pub investigated: Option<String>,
    pub learned: Option<String>,
    pub completed: Option<String>,
    pub next_steps: Option<String>,
    pub notes: Option<String>,
    pub files_read: Vec<String>,
    pub files_edited: Vec<String>,
    pub prompt_number: Option<i64>,
    pub discovery_tokens: i64,
    pub generated_by: Option<String>,
    pub created_at_epoch: i64,
}

#[derive(Debug, Clone, Default)]
pub struct NewSummary {
    pub memory_session_id: String,
    pub project: String,
    pub request: Option<String>,
    pub investigated: Option<String>,
    pub learned: Option<String>,
    pub completed: Option<String>,
    pub next_steps: Option<String>,
    pub notes: Option<String>,
    pub files_read: Vec<String>,
    pub files_edited: Vec<String>,
    pub prompt_number: Option<i64>,
    pub discovery_tokens: i64,
    pub generated_by: Option<String>,
    pub created_at_epoch: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserPrompt {
    pub id: i64,
    pub session_id: i64,
    pub content_session_id: String,
    pub prompt_number: i64,
    /// `None` when the whole prompt was private.
    pub prompt_text: Option<String>,
    pub is_private: bool,
    pub created_at_epoch: i64,
}

#[derive(Debug, Clone, Default)]
pub struct NewUserPrompt {
    pub session_id: i64,
    pub prompt_number: i64,
    /// Text after private tags were removed. `None` or empty means the whole
    /// prompt was private: only the turn number is kept.
    pub prompt_text: Option<String>,
    pub created_at_epoch: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolEvent {
    pub id: i64,
    pub session_id: i64,
    pub project: String,
    pub tool_use_id: String,
    pub tool_name: String,
    pub tool_input: Option<String>,
    pub tool_response: Option<String>,
    pub cwd: Option<String>,
    pub prompt_number: Option<i64>,
    pub agent_type: Option<String>,
    pub agent_id: Option<String>,
    pub observation_id: Option<i64>,
    pub created_at_epoch: i64,
}

#[derive(Debug, Clone, Default)]
pub struct NewToolEvent {
    pub session_id: i64,
    pub project: String,
    pub tool_use_id: String,
    pub tool_name: String,
    pub tool_input: Option<String>,
    pub tool_response: Option<String>,
    pub cwd: Option<String>,
    pub prompt_number: Option<i64>,
    pub agent_type: Option<String>,
    pub agent_id: Option<String>,
    pub created_at_epoch: Option<i64>,
}

/// The kinds of searchable documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocKind {
    Observation,
    Summary,
    Prompt,
}

impl DocKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DocKind::Observation => "observation",
            DocKind::Summary => "summary",
            DocKind::Prompt => "prompt",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "observation" => Some(DocKind::Observation),
            "summary" => Some(DocKind::Summary),
            "prompt" => Some(DocKind::Prompt),
            _ => None,
        }
    }
}

/// A stored embedding vector.
#[derive(Debug, Clone, PartialEq)]
pub struct Embedding {
    pub doc_kind: DocKind,
    pub doc_id: i64,
    pub model: String,
    pub vector: Vec<f32>,
    pub content_hash: String,
}
