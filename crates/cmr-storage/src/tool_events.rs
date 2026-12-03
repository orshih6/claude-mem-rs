use rusqlite::{params, Row};

use crate::{now_ms, Db, NewToolEvent, ProjectScope, Result, ToolEvent};

const COLUMNS: &str =
    "id, session_id, project, tool_use_id, tool_name, tool_input, tool_response, cwd, \
     prompt_number, agent_type, agent_id, observation_id, created_at_epoch";

fn from_row(r: &Row<'_>) -> rusqlite::Result<ToolEvent> {
    Ok(ToolEvent {
        id: r.get(0)?,
        session_id: r.get(1)?,
        project: r.get(2)?,
        tool_use_id: r.get(3)?,
        tool_name: r.get(4)?,
        tool_input: r.get(5)?,
        tool_response: r.get(6)?,
        cwd: r.get(7)?,
        prompt_number: r.get(8)?,
        agent_type: r.get(9)?,
        agent_id: r.get(10)?,
        observation_id: r.get(11)?,
        created_at_epoch: r.get(12)?,
    })
}

impl Db<'_> {
    /// Stores a raw tool event (input and response must already be
    /// redacted). The same (session, tool_use_id) is stored once; the id of
    /// the existing row is returned on a repeat.
    pub fn insert_tool_event(&self, new: &NewToolEvent) -> Result<i64> {
        self.atomic(|| {
            self.conn.execute(
                "INSERT INTO tool_events (session_id, project, tool_use_id, tool_name, tool_input, tool_response,
                    cwd, prompt_number, agent_type, agent_id, created_at_epoch)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT (session_id, tool_use_id) DO NOTHING",
                params![
                    new.session_id,
                    new.project,
                    new.tool_use_id,
                    new.tool_name,
                    new.tool_input,
                    new.tool_response,
                    new.cwd,
                    new.prompt_number,
                    new.agent_type,
                    new.agent_id,
                    new.created_at_epoch.unwrap_or_else(now_ms),
                ],
            )?;
            Ok(self.conn.query_row(
                "SELECT id FROM tool_events WHERE session_id = ?1 AND tool_use_id = ?2",
                params![new.session_id, new.tool_use_id],
                |r| r.get(0),
            )?)
        })
    }

    /// Links tool events to the observation made from them.
    pub fn link_tool_events(
        &self,
        session_id: i64,
        tool_use_ids: &[String],
        observation_id: i64,
    ) -> Result<usize> {
        self.atomic(|| {
            let mut stmt = self.conn.prepare_cached(
                "UPDATE tool_events SET observation_id = ?3 WHERE session_id = ?1 AND tool_use_id = ?2",
            )?;
            let mut n = 0;
            for id in tool_use_ids {
                n += stmt.execute(params![session_id, id, observation_id])?;
            }
            Ok(n)
        })
    }

    pub fn tool_events_for_session(&self, session_id: i64) -> Result<Vec<ToolEvent>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM tool_events WHERE session_id = ?1 ORDER BY created_at_epoch, id"
        ))?;
        let rows = stmt.query_map([session_id], from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn tool_events_for_observation(&self, observation_id: i64) -> Result<Vec<ToolEvent>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM tool_events WHERE observation_id = ?1 ORDER BY created_at_epoch, id"
        ))?;
        let rows = stmt.query_map([observation_id], from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Tool events by numeric id or by `tool_use_id`, within scope, in the
    /// order given (claude-mem's `get_tool_uses` accepts both).
    pub fn tool_events_by_refs(
        &self,
        refs: &[String],
        scope: &ProjectScope,
        limit: usize,
    ) -> Result<Vec<ToolEvent>> {
        let mut out: Vec<ToolEvent> = Vec::new();
        for r in refs {
            if out.len() >= limit {
                break;
            }
            let mut params: Vec<String> = vec![r.trim().trim_start_matches('#').to_string()];
            let cond = scope.sql("t", false, &mut params);
            let by = if params[0].chars().all(|c| c.is_ascii_digit()) && !params[0].is_empty() {
                "CAST(t.id AS TEXT) = ?1"
            } else {
                "t.tool_use_id = ?1"
            };
            let cols = COLUMNS
                .split(", ")
                .map(|c| format!("t.{}", c.trim()))
                .collect::<Vec<_>>()
                .join(", ");
            let mut stmt = self.conn.prepare(&format!(
                "SELECT {cols} FROM tool_events t WHERE {by} AND {cond} ORDER BY t.id"
            ))?;
            let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), from_row)?;
            for row in rows {
                let row = row?;
                if !out.iter().any(|x| x.id == row.id) {
                    out.push(row);
                }
            }
        }
        out.truncate(limit);
        Ok(out)
    }
}
