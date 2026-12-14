//! Where each table and column of a claude-mem database goes on import.
//!
//! The importer (step 4) follows this map. A test checks it against the real
//! claude-mem v77 schema (`tests/fixtures/claude-mem-v77-schema.sql`), so a
//! table or column that claude-mem adds later is noticed instead of lost:
//!
//! - a table listed as [`Target::Typed`] goes to one of our tables; the
//!   columns in its map are copied, every other column is kept as JSON in
//!   the row's `extra` column;
//! - a table listed as [`Target::Legacy`] is kept row by row, verbatim, in
//!   `legacy_rows`;
//! - a table listed as [`Target::Derived`] is rebuilt from other data and
//!   not copied;
//! - a table this map does not know is treated as `Legacy`, so nothing is
//!   ever dropped silently.

/// What happens to one source table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Typed {
        table: &'static str,
        /// (claude-mem column, our column). Ids that point to other rows
        /// (`session_db_id`, `observation_id`) are remapped by the importer.
        columns: &'static [(&'static str, &'static str)],
    },
    Legacy,
    Derived,
}

/// The map, one entry per known claude-mem table.
pub const TABLES: &[(&str, Target)] = &[
    (
        "sdk_sessions",
        Target::Typed {
            table: "sessions",
            columns: &[
                ("content_session_id", "content_session_id"),
                ("memory_session_id", "memory_session_id"),
                ("platform_source", "platform_source"),
                ("project", "project"),
                ("cwd", "cwd"),
                ("user_prompt", "user_prompt"),
                ("custom_title", "custom_title"),
                ("status", "status"),
                ("prompt_counter", "prompt_counter"),
                ("started_at_epoch", "started_at_epoch"),
                ("completed_at_epoch", "completed_at_epoch"),
            ],
        },
    ),
    (
        "observations",
        Target::Typed {
            table: "observations",
            columns: &[
                ("memory_session_id", "memory_session_id"),
                ("project", "project"),
                ("merged_into_project", "merged_into_project"),
                ("type", "type"),
                ("title", "title"),
                ("subtitle", "subtitle"),
                ("narrative", "narrative"),
                ("text", "text"),
                ("facts", "facts"),
                ("concepts", "concepts"),
                ("files_read", "files_read"),
                ("files_modified", "files_modified"),
                ("prompt_number", "prompt_number"),
                ("discovery_tokens", "discovery_tokens"),
                ("content_hash", "content_hash"),
                ("generated_by_model", "generated_by"),
                ("agent_type", "agent_type"),
                ("agent_id", "agent_id"),
                ("metadata", "metadata"),
                ("occurrence_count", "occurrence_count"),
                ("relevance_count", "relevance_count"),
                ("created_at_epoch", "created_at_epoch"),
                ("reinforcement_dates", "reinforcement_dates"),
                ("last_reinforced", "last_reinforced"),
            ],
        },
    ),
    (
        "session_summaries",
        Target::Typed {
            table: "summaries",
            columns: &[
                ("memory_session_id", "memory_session_id"),
                ("project", "project"),
                ("merged_into_project", "merged_into_project"),
                ("request", "request"),
                ("investigated", "investigated"),
                ("learned", "learned"),
                ("completed", "completed"),
                ("next_steps", "next_steps"),
                ("notes", "notes"),
                ("files_read", "files_read"),
                ("files_edited", "files_edited"),
                ("prompt_number", "prompt_number"),
                ("discovery_tokens", "discovery_tokens"),
                ("created_at_epoch", "created_at_epoch"),
            ],
        },
    ),
    (
        "user_prompts",
        Target::Typed {
            table: "user_prompts",
            columns: &[
                ("session_db_id", "session_id"),
                ("content_session_id", "content_session_id"),
                ("prompt_number", "prompt_number"),
                ("prompt_text", "prompt_text"),
                ("created_at_epoch", "created_at_epoch"),
            ],
        },
    ),
    (
        // Turns whose prompt was entirely <private>: kept as user_prompts
        // rows with is_private = 1 and no text.
        "private_prompt_turns",
        Target::Typed {
            table: "user_prompts",
            columns: &[
                ("session_db_id", "session_id"),
                ("prompt_number", "prompt_number"),
                ("created_at_epoch", "created_at_epoch"),
            ],
        },
    ),
    (
        "tool_uses",
        Target::Typed {
            table: "tool_events",
            columns: &[
                ("session_db_id", "session_id"),
                ("project", "project"),
                ("tool_use_id", "tool_use_id"),
                ("tool_name", "tool_name"),
                ("tool_input", "tool_input"),
                ("tool_response", "tool_response"),
                ("cwd", "cwd"),
                ("prompt_number", "prompt_number"),
                ("agent_type", "agent_type"),
                ("agent_id", "agent_id"),
                ("observation_id", "observation_id"),
                ("created_at_epoch", "created_at_epoch"),
            ],
        },
    ),
    // Rebuilt from observations.files_read / files_modified.
    ("observation_files", Target::Derived),
    // claude-mem's own migration bookkeeping.
    ("schema_versions", Target::Derived),
    ("sqlite_sequence", Target::Derived),
    // Legacy queue rows. Kept for the record, never replayed.
    ("pending_messages", Target::Legacy),
    // Cloud sync, media, notifications, deliverables, work state, dedup and
    // other features this rewrite does not have (see docs/DESIGN.md).
    ("sync_state", Target::Legacy),
    ("sync_outbox", Target::Legacy),
    ("sync_recovery_jobs", Target::Legacy),
    ("sync_recovery_items", Target::Legacy),
    ("sync_recovery_receipts", Target::Legacy),
    ("sync_entity_heads", Target::Legacy),
    ("sync_content_outbox", Target::Legacy),
    ("sync_dead_letter", Target::Legacy),
    ("sync_pull_quarantine", Target::Legacy),
    ("sync_launch_exclusions", Target::Legacy),
    ("committed_observation_tool_uses", Target::Legacy),
    ("deleted_content_sessions", Target::Legacy),
    ("deleted_memory_sessions", Target::Legacy),
    ("telegram_wrapups", Target::Legacy),
    ("token_df", Target::Legacy),
    ("dedup_meta", Target::Legacy),
    ("observation_dedup_candidates", Target::Legacy),
    ("advisor_calls", Target::Legacy),
    ("work_state_entries", Target::Legacy),
    ("remote_deliverable_reviews", Target::Legacy),
    ("deliverables", Target::Legacy),
    ("deliverable_review_files", Target::Legacy),
    ("deliverable_review_backfill", Target::Legacy),
    ("hook_spool_consumed", Target::Legacy),
    ("workspace_prompt_sources", Target::Legacy),
    ("history_replay_receipts", Target::Legacy),
    ("media_events", Target::Legacy),
    ("media_attachments", Target::Legacy),
    ("media_event_refs", Target::Legacy),
    ("observation_media_links", Target::Legacy),
    ("media_cleanup_jobs", Target::Legacy),
    ("media_event_results", Target::Legacy),
    ("media_cloud_deletions", Target::Legacy),
];

/// Where a source table goes. FTS indexes (and their shadow tables) are
/// rebuilt; unknown tables are kept as legacy rows.
pub fn classify(table: &str) -> Target {
    if let Some((_, t)) = TABLES.iter().find(|(name, _)| *name == table) {
        return *t;
    }
    if table.contains("_fts") {
        return Target::Derived;
    }
    Target::Legacy
}

/// True when `table` is listed explicitly (not only by the fallback rule).
pub fn is_known(table: &str) -> bool {
    TABLES.iter().any(|(name, _)| *name == table)
}
