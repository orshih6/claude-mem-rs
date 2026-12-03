use rusqlite::{params, OptionalExtension, Row};

use crate::{
    now_ms, Db, Error, NewSession, ProjectScope, Result, Session, SessionStatus, DEFAULT_PLATFORM,
};

const COLUMNS: &str = "id, content_session_id, memory_session_id, platform_source, project, cwd, \
     user_prompt, custom_title, status, prompt_counter, started_at_epoch, completed_at_epoch";

fn from_row(r: &Row<'_>) -> rusqlite::Result<Session> {
    let status: String = r.get(8)?;
    Ok(Session {
        id: r.get(0)?,
        content_session_id: r.get(1)?,
        memory_session_id: r.get(2)?,
        platform_source: r.get(3)?,
        project: r.get(4)?,
        cwd: r.get(5)?,
        user_prompt: r.get(6)?,
        custom_title: r.get(7)?,
        status: SessionStatus::parse(&status).unwrap_or(SessionStatus::Active),
        prompt_counter: r.get(9)?,
        started_at_epoch: r.get(10)?,
        completed_at_epoch: r.get(11)?,
    })
}

impl Db<'_> {
    /// Returns the session for (platform, content session id), creating it if
    /// needed. The bool is true when it was created by this call. An existing
    /// session keeps its project and first prompt.
    pub fn get_or_create_session(&self, new: &NewSession) -> Result<(Session, bool)> {
        if new.content_session_id.trim().is_empty() {
            return Err(Error::Invalid("empty content_session_id".into()));
        }
        if new.project.trim().is_empty() {
            return Err(Error::Invalid("empty project".into()));
        }
        let platform = new.platform_source.as_deref().unwrap_or(DEFAULT_PLATFORM);
        let memory_id = new
            .memory_session_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let changed = self.conn.execute(
            "INSERT INTO sessions (content_session_id, memory_session_id, platform_source, project, cwd, user_prompt, started_at_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (platform_source, content_session_id) DO NOTHING",
            params![
                new.content_session_id,
                memory_id,
                platform,
                new.project,
                new.cwd,
                new.user_prompt,
                new.started_at_epoch.unwrap_or_else(now_ms),
            ],
        )?;
        let session = self
            .session_by_content_id(platform, &new.content_session_id)?
            .ok_or_else(|| Error::NotFound(new.content_session_id.clone()))?;
        Ok((session, changed == 1))
    }

    pub fn session(&self, id: i64) -> Result<Option<Session>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM sessions WHERE id = ?1"),
                [id],
                from_row,
            )
            .optional()?)
    }

    pub fn session_by_content_id(
        &self,
        platform_source: &str,
        content_session_id: &str,
    ) -> Result<Option<Session>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM sessions WHERE platform_source = ?1 AND content_session_id = ?2"
                ),
                params![platform_source, content_session_id],
                from_row,
            )
            .optional()?)
    }

    pub fn session_by_memory_id(&self, memory_session_id: &str) -> Result<Option<Session>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM sessions WHERE memory_session_id = ?1"),
                [memory_session_id],
                from_row,
            )
            .optional()?)
    }

    /// Raises the session's prompt counter and returns the new prompt number.
    pub fn next_prompt_number(&self, session_id: i64) -> Result<i64> {
        self.conn
            .query_row(
                "UPDATE sessions SET prompt_counter = prompt_counter + 1 WHERE id = ?1 RETURNING prompt_counter",
                [session_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("session {session_id}")))
    }

    /// Marks a session completed or failed (or active again).
    pub fn set_session_status(
        &self,
        session_id: i64,
        status: SessionStatus,
        at_epoch: i64,
    ) -> Result<()> {
        let completed = match status {
            SessionStatus::Active => None,
            _ => Some(at_epoch),
        };
        let n = self.conn.execute(
            "UPDATE sessions SET status = ?2, completed_at_epoch = ?3 WHERE id = ?1",
            params![session_id, status.as_str(), completed],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("session {session_id}")));
        }
        Ok(())
    }

    pub fn set_session_title(&self, session_id: i64, title: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET custom_title = ?2 WHERE id = ?1",
            params![session_id, title],
        )?;
        Ok(())
    }

    /// Sessions in scope, newest first. `before_epoch` pages backwards.
    pub fn recent_sessions(
        &self,
        scope: &ProjectScope,
        limit: usize,
        before_epoch: Option<i64>,
    ) -> Result<Vec<Session>> {
        let mut params: Vec<String> = Vec::new();
        let cond = scope.sql("s", false, &mut params);
        let before = before_epoch.unwrap_or(i64::MAX);
        let sql = format!(
            "SELECT {COLUMNS} FROM sessions s WHERE {cond} AND s.started_at_epoch < {before}
             ORDER BY s.started_at_epoch DESC, s.id DESC LIMIT {limit}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Distinct project keys with their latest activity, newest first.
    pub fn projects(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT project, MAX(started_at_epoch) AS last FROM sessions
             GROUP BY project COLLATE NOCASE ORDER BY last DESC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Deletes a session and, through foreign keys, everything stored for it.
    pub fn delete_session(&self, session_id: i64) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM sessions WHERE id = ?1", [session_id])?
            == 1)
    }
}
