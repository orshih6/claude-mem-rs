//! Deleting memory: one record, a session, a project, or everything.
//!
//! Every delete goes through the tables, so the FTS triggers remove the
//! index entries and the embedding triggers remove the vectors. Sessions
//! cascade to their observations, summaries, prompts, tool events and queue
//! items. `secure_delete` is turned on for the delete, so freed pages are
//! overwritten with zeros instead of keeping the old text on disk.

use rusqlite::params;

use crate::{Db, Result};

/// What a delete removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeleteReport {
    pub sessions: usize,
    pub observations: usize,
    pub summaries: usize,
    pub prompts: usize,
    pub tool_events: usize,
    pub queue_items: usize,
    pub embeddings: usize,
}

impl DeleteReport {
    pub fn total(&self) -> usize {
        self.sessions
            + self.observations
            + self.summaries
            + self.prompts
            + self.tool_events
            + self.queue_items
            + self.embeddings
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Counts {
    sessions: i64,
    observations: i64,
    summaries: i64,
    prompts: i64,
    tool_events: i64,
    queue_items: i64,
    embeddings: i64,
}

impl Db<'_> {
    fn counts(&self) -> Result<Counts> {
        let c = |t: &str| -> Result<i64> {
            Ok(self
                .conn
                .query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))?)
        };
        Ok(Counts {
            sessions: c("sessions")?,
            observations: c("observations")?,
            summaries: c("summaries")?,
            prompts: c("user_prompts")?,
            tool_events: c("tool_events")?,
            queue_items: c("pending_work")?,
            embeddings: c("embeddings")?,
        })
    }

    /// Runs `f` with secure_delete on and reports what disappeared.
    fn counted_delete(&self, f: impl FnOnce() -> Result<()>) -> Result<DeleteReport> {
        self.conn.pragma_update(None, "secure_delete", "ON")?;
        let out = self.atomic(|| {
            let before = self.counts()?;
            f()?;
            let after = self.counts()?;
            let d = |a: i64, b: i64| (a - b).max(0) as usize;
            Ok(DeleteReport {
                sessions: d(before.sessions, after.sessions),
                observations: d(before.observations, after.observations),
                summaries: d(before.summaries, after.summaries),
                prompts: d(before.prompts, after.prompts),
                tool_events: d(before.tool_events, after.tool_events),
                queue_items: d(before.queue_items, after.queue_items),
                embeddings: d(before.embeddings, after.embeddings),
            })
        });
        let _ = self.conn.pragma_update(None, "secure_delete", "OFF");
        out
    }

    /// Deletes one observation (FTS entry, vector, file index and the link
    /// from its tool events go with it).
    pub fn delete_observation_report(&self, id: i64) -> Result<DeleteReport> {
        self.counted_delete(|| {
            self.conn
                .execute("DELETE FROM observations WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    pub fn delete_summary_report(&self, id: i64) -> Result<DeleteReport> {
        self.counted_delete(|| {
            self.conn
                .execute("DELETE FROM summaries WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    pub fn delete_prompt(&self, id: i64) -> Result<DeleteReport> {
        self.counted_delete(|| {
            self.conn
                .execute("DELETE FROM user_prompts WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    /// Deletes sessions and everything stored for them, plus their `kv`
    /// marks (file-context dedup, subagent markers).
    fn delete_sessions_where(&self, cond: &str, args: &[&dyn rusqlite::ToSql]) -> Result<()> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, content_session_id FROM sessions WHERE {cond}"
        ))?;
        let rows: Vec<(i64, String)> = stmt
            .query_map(args, |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, content_id) in rows {
            // The file-context key embeds the session id and a path; escape
            // LIKE wildcards in the id.
            let esc = content_id
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            self.conn.execute(
                "DELETE FROM kv WHERE key LIKE ?1 ESCAPE '\\' OR key LIKE ?2 ESCAPE '\\'",
                params![format!("session:{id}:%"), format!("filectx:{esc}:%")],
            )?;
            self.conn
                .execute("DELETE FROM sessions WHERE id = ?1", [id])?;
        }
        Ok(())
    }

    /// Deletes one session (by row id) and everything stored for it.
    pub fn delete_session_report(&self, session_id: i64) -> Result<DeleteReport> {
        self.counted_delete(|| self.delete_sessions_where("id = ?1", &[&session_id]))
    }

    /// Deletes every session of a project (case-insensitive key) and any
    /// observation or summary stored under that project. Rows of other
    /// projects that were merged into it keep their own project and stay.
    pub fn delete_project(&self, project: &str) -> Result<DeleteReport> {
        self.counted_delete(|| {
            self.delete_sessions_where("project = ?1 COLLATE NOCASE", &[&project])?;
            self.conn.execute(
                "DELETE FROM observations WHERE project = ?1 COLLATE NOCASE",
                [project],
            )?;
            self.conn.execute(
                "DELETE FROM summaries WHERE project = ?1 COLLATE NOCASE",
                [project],
            )?;
            self.conn.execute(
                "DELETE FROM tool_events WHERE project = ?1 COLLATE NOCASE",
                [project],
            )?;
            Ok(())
        })
    }

    /// Deletes all memory: every session and what hangs off it, imported
    /// legacy rows, the `kv` store and any orphaned vectors. The schema and
    /// its migration record stay.
    pub fn delete_everything(&self) -> Result<DeleteReport> {
        self.counted_delete(|| {
            self.conn.execute_batch(
                "DELETE FROM pending_work;
                 DELETE FROM tool_events;
                 DELETE FROM observations;
                 DELETE FROM summaries;
                 DELETE FROM user_prompts;
                 DELETE FROM sessions;
                 DELETE FROM embeddings;
                 DELETE FROM legacy_rows;
                 DELETE FROM kv;",
            )?;
            Ok(())
        })
    }

    /// Rebuilds the FTS indexes and reclaims free pages. Run after a large
    /// delete so the file shrinks and no old page keeps deleted text.
    pub fn compact(&self) -> Result<()> {
        for t in ["observations_fts", "summaries_fts", "user_prompts_fts"] {
            self.conn
                .execute(&format!("INSERT INTO {t} ({t}) VALUES ('optimize')"), [])?;
        }
        self.conn.execute_batch("VACUUM;")?;
        // Old page images can sit in the WAL until a checkpoint.
        let _: (i64, i64, i64) =
            self.conn
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
        Ok(())
    }
}
