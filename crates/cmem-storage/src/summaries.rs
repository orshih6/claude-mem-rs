use rusqlite::{params, OptionalExtension, Row};

use crate::{json_list, now_ms, parse_list, Db, NewSummary, ProjectScope, Result, Summary};

const COLUMNS: &str = "s.id, s.memory_session_id, s.project, s.merged_into_project, s.request, \
     s.investigated, s.learned, s.completed, s.next_steps, s.notes, s.files_read, s.files_edited, \
     s.prompt_number, s.discovery_tokens, s.generated_by, s.created_at_epoch";

fn from_row(r: &Row<'_>) -> rusqlite::Result<Summary> {
    Ok(Summary {
        id: r.get(0)?,
        memory_session_id: r.get(1)?,
        project: r.get(2)?,
        merged_into_project: r.get(3)?,
        request: r.get(4)?,
        investigated: r.get(5)?,
        learned: r.get(6)?,
        completed: r.get(7)?,
        next_steps: r.get(8)?,
        notes: r.get(9)?,
        files_read: parse_list(r.get(10)?),
        files_edited: parse_list(r.get(11)?),
        prompt_number: r.get(12)?,
        discovery_tokens: r.get(13)?,
        generated_by: r.get(14)?,
        created_at_epoch: r.get(15)?,
    })
}

impl Db<'_> {
    /// Stores a session summary. A session may have several (one per Stop).
    pub fn insert_summary(&self, new: &NewSummary) -> Result<i64> {
        Ok(self.conn.query_row(
            "INSERT INTO summaries (memory_session_id, project, request, investigated, learned, completed,
                next_steps, notes, files_read, files_edited, prompt_number, discovery_tokens, generated_by,
                created_at_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             RETURNING id",
            params![
                new.memory_session_id,
                new.project,
                new.request,
                new.investigated,
                new.learned,
                new.completed,
                new.next_steps,
                new.notes,
                json_list(&new.files_read),
                json_list(&new.files_edited),
                new.prompt_number,
                new.discovery_tokens,
                new.generated_by,
                new.created_at_epoch.unwrap_or_else(now_ms),
            ],
            |r| r.get(0),
        )?)
    }

    pub fn summary(&self, id: i64) -> Result<Option<Summary>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM summaries s WHERE s.id = ?1"),
                [id],
                from_row,
            )
            .optional()?)
    }

    /// Summaries by id within scope, in the order given.
    pub fn summaries_by_ids(&self, ids: &[i64], scope: &ProjectScope) -> Result<Vec<Summary>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut params: Vec<String> = Vec::new();
        let cond = scope.sql("s", true, &mut params);
        let id_list = ids
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM summaries s WHERE s.id IN ({id_list}) AND {cond}"
        ))?;
        let rows: Vec<Summary> = stmt
            .query_map(rusqlite::params_from_iter(params.iter()), from_row)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ids
            .iter()
            .filter_map(|id| rows.iter().find(|s| s.id == *id).cloned())
            .collect())
    }

    /// Newest summaries in scope.
    pub fn recent_summaries(
        &self,
        scope: &ProjectScope,
        limit: usize,
        before_epoch: Option<i64>,
    ) -> Result<Vec<Summary>> {
        let mut params: Vec<String> = Vec::new();
        let cond = scope.sql("s", true, &mut params);
        let before = before_epoch.unwrap_or(i64::MAX);
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM summaries s WHERE {cond} AND s.created_at_epoch < {before}
             ORDER BY s.created_at_epoch DESC, s.id DESC LIMIT {limit}"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn summaries_for_session(&self, memory_session_id: &str) -> Result<Vec<Summary>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM summaries s WHERE s.memory_session_id = ?1
             ORDER BY s.created_at_epoch, s.id"
        ))?;
        let rows = stmt.query_map([memory_session_id], from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_summary(&self, id: i64) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM summaries WHERE id = ?1", [id])?
            == 1)
    }
}
