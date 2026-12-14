//! What a hook puts in the queue, and what the worker hands a provider.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Queue payload of an `observation` item. Already stripped and redacted.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ObservationPayload {
    pub tool_name: String,
    pub tool_use_id: Option<String>,
    pub tool_input: Value,
    pub tool_response: Value,
    /// PostToolUseFailure.
    #[serde(default)]
    pub failed: bool,
    pub cwd: Option<String>,
    pub prompt_number: Option<i64>,
    pub occurred_at_epoch: i64,
    pub agent_id: Option<String>,
    pub agent_type: Option<String>,
}

/// Queue payload of a `summarize` item.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SummaryPayload {
    pub last_assistant_message: Option<String>,
    pub prompt_number: Option<i64>,
    /// `stop` or `session-end`.
    pub reason: String,
}

/// One tool event to compress. Self-contained: replaying it is correct.
#[derive(Debug, Clone, Default)]
pub struct ObservationJob {
    pub project: String,
    pub user_request: Option<String>,
    pub tool_name: String,
    pub tool_input: Value,
    pub tool_response: Value,
    pub failed: bool,
    pub cwd: Option<String>,
    pub occurred_at_epoch: i64,
    /// Titles of the session's latest observations, so the model can skip
    /// what it already recorded (claude-mem keeps a conversation for this).
    pub recent_titles: Vec<String>,
    /// Files this session already read (the `none` provider skips re-reads).
    pub files_already_read: Vec<String>,
    /// One line per memory from earlier sessions that looks like this event
    /// (`(type) title: subtitle`). The prompt numbers them from 1, and the
    /// model may answer `<duplicate_of id="N" />` instead of a copy.
    pub similar_memories: Vec<String>,
    /// Ask the model to restate the schema (after a reply that drifted).
    pub restate_schema: bool,
}

/// A session (or turn) summary to write.
#[derive(Debug, Clone, Default)]
pub struct SummaryJob {
    pub project: String,
    pub user_request: Option<String>,
    pub last_assistant_message: Option<String>,
    /// `(type, title)` of the session's observations, oldest first.
    pub observations: Vec<(String, String)>,
    pub files_read: Vec<String>,
    pub files_modified: Vec<String>,
}
