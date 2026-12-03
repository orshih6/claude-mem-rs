use rusqlite::{params, OptionalExtension, Row};

use crate::{now_ms, Db, Error, NewUserPrompt, ProjectScope, Result, UserPrompt};

const COLUMNS: &str = "p.id, p.session_id, p.content_session_id, p.prompt_number, p.prompt_text, \
     p.is_private, p.created_at_epoch";

fn from_row(r: &Row<'_>) -> rusqlite::Result<UserPrompt> {
    Ok(UserPrompt {
        id: r.get(0)?,
        session_id: r.get(1)?,
        content_session_id: r.get(2)?,
        prompt_number: r.get(3)?,
        prompt_text: r.get(4)?,
        is_private: r.get::<_, i64>(5)? == 1,
        created_at_epoch: r.get(6)?,
    })
}

impl Db<'_> {
    /// Stores a user prompt. A prompt whose text is empty (it was entirely
    /// private) is kept as a private turn with no text. Storing the same
    /// (session, prompt number) twice returns the first row's id. (Imported
    /// prompts carry a `source_key` and are not held to one per turn.)
    pub fn insert_prompt(&self, new: &NewUserPrompt) -> Result<i64> {
        let text = new.prompt_text.as_deref().filter(|t| !t.trim().is_empty());
        let private = text.is_none();
        self.atomic(|| {
            let content_id: String = self
                .conn
                .query_row(
                    "SELECT content_session_id FROM sessions WHERE id = ?1",
                    [new.session_id],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or_else(|| Error::NotFound(format!("session {}", new.session_id)))?;
            self.conn.execute(
                "INSERT INTO user_prompts (session_id, content_session_id, prompt_number, prompt_text, is_private, created_at_epoch)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (session_id, prompt_number) WHERE source_key IS NULL DO NOTHING",
                params![
                    new.session_id,
                    content_id,
                    new.prompt_number,
                    text,
                    private as i64,
                    new.created_at_epoch.unwrap_or_else(now_ms),
                ],
            )?;
            Ok(self.conn.query_row(
                "SELECT id FROM user_prompts WHERE session_id = ?1 AND prompt_number = ?2 AND source_key IS NULL",
                params![new.session_id, new.prompt_number],
                |r| r.get(0),
            )?)
        })
    }

    pub fn prompt(&self, id: i64) -> Result<Option<UserPrompt>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM user_prompts p WHERE p.id = ?1"),
                [id],
                from_row,
            )
            .optional()?)
    }

    /// The prompt for one turn of a session.
    pub fn prompt_for_turn(
        &self,
        session_id: i64,
        prompt_number: i64,
    ) -> Result<Option<UserPrompt>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM user_prompts p WHERE p.session_id = ?1 AND p.prompt_number = ?2"
                ),
                params![session_id, prompt_number],
                from_row,
            )
            .optional()?)
    }

    pub fn prompts_for_session(&self, session_id: i64) -> Result<Vec<UserPrompt>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM user_prompts p WHERE p.session_id = ?1 ORDER BY p.prompt_number"
        ))?;
        let rows = stmt.query_map([session_id], from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Newest prompts in scope (scoped through their session's project).
    pub fn recent_prompts(&self, scope: &ProjectScope, limit: usize) -> Result<Vec<UserPrompt>> {
        let mut params: Vec<String> = Vec::new();
        let cond = scope.sql("s", false, &mut params);
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM user_prompts p JOIN sessions s ON s.id = p.session_id
             WHERE {cond} ORDER BY p.created_at_epoch DESC, p.id DESC LIMIT {limit}"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Prompts by id within scope (through their session's project), in the
    /// order given. Private turns (no text) are included; callers skip them.
    pub fn prompts_by_ids(&self, ids: &[i64], scope: &ProjectScope) -> Result<Vec<UserPrompt>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut params: Vec<String> = Vec::new();
        let cond = scope.sql("s", false, &mut params);
        let id_list = ids
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM user_prompts p JOIN sessions s ON s.id = p.session_id
             WHERE p.id IN ({id_list}) AND {cond}"
        ))?;
        let rows: Vec<UserPrompt> = stmt
            .query_map(rusqlite::params_from_iter(params.iter()), from_row)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ids
            .iter()
            .filter_map(|id| rows.iter().find(|p| p.id == *id).cloned())
            .collect())
    }
}
