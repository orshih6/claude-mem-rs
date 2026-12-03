//! Verbatim rows from an imported claude-mem database, and a small key/value
//! store.

use rusqlite::{params, OptionalExtension};

use crate::{now_ms, Db, Result};

impl Db<'_> {
    /// Keeps one row of a claude-mem table that has no typed table here.
    /// `source_key` is the row's primary key as text. Importing the same row
    /// again replaces it.
    pub fn put_legacy_row(
        &self,
        source_table: &str,
        source_key: &str,
        data: &serde_json::Value,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO legacy_rows (source_table, source_key, data, imported_at_epoch)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (source_table, source_key) DO UPDATE SET
               data = excluded.data, imported_at_epoch = excluded.imported_at_epoch",
            params![
                source_table,
                source_key,
                serde_json::to_string(data)?,
                now_ms()
            ],
        )?;
        Ok(())
    }

    /// All kept rows of one source table, by key.
    pub fn legacy_rows(&self, source_table: &str) -> Result<Vec<(String, serde_json::Value)>> {
        let mut stmt = self.conn.prepare(
            "SELECT source_key, data FROM legacy_rows WHERE source_table = ?1 ORDER BY source_key",
        )?;
        let rows = stmt.query_map([source_table], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (k, v) = row?;
            out.push((k, serde_json::from_str(&v)?));
        }
        Ok(out)
    }

    /// Stores columns of an imported row that the typed table has no column
    /// for, as a JSON object in that row's `extra` column.
    pub fn set_extra(&self, table: ExtraTable, id: i64, extra: &serde_json::Value) -> Result<()> {
        self.conn.execute(
            &format!("UPDATE {} SET extra = ?2 WHERE id = ?1", table.name()),
            params![id, serde_json::to_string(extra)?],
        )?;
        Ok(())
    }

    pub fn extra(&self, table: ExtraTable, id: i64) -> Result<Option<serde_json::Value>> {
        let raw: Option<Option<String>> = self
            .conn
            .query_row(
                &format!("SELECT extra FROM {} WHERE id = ?1", table.name()),
                [id],
                |r| r.get(0),
            )
            .optional()?;
        match raw.flatten() {
            Some(s) => Ok(Some(serde_json::from_str(&s)?)),
            None => Ok(None),
        }
    }

    pub fn kv_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn kv_set(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }
}

/// Tables with an `extra` column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtraTable {
    Sessions,
    Observations,
    Summaries,
    UserPrompts,
    ToolEvents,
}

impl ExtraTable {
    fn name(self) -> &'static str {
        match self {
            ExtraTable::Sessions => "sessions",
            ExtraTable::Observations => "observations",
            ExtraTable::Summaries => "summaries",
            ExtraTable::UserPrompts => "user_prompts",
            ExtraTable::ToolEvents => "tool_events",
        }
    }
}
