//! Keyword search over the FTS5 indexes.
//!
//! This module only finds and scores matches (bm25). Merging with vector
//! search, fallbacks and result formatting belong to the search crate.

use crate::{Db, DocKind, ProjectScope, Result};

/// How the words of a query combine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchMode {
    /// Every word must match (claude-mem's default).
    All,
    /// Any word may match (claude-mem's fallback when All finds nothing).
    Any,
}

/// A safe FTS5 MATCH expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtsQuery(String);

impl FtsQuery {
    /// Builds a query from free text. Every word is quoted, so characters
    /// that mean something to FTS5 (`"`, `*`, `:`, `-`, `NEAR`, ...) are
    /// searched as text and never cause a syntax error. Returns `None` when
    /// the text has no words.
    pub fn from_text(text: &str, mode: MatchMode) -> Option<FtsQuery> {
        let words: Vec<String> = text
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|w| !w.is_empty())
            .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
            .collect();
        if words.is_empty() {
            return None;
        }
        let joiner = match mode {
            MatchMode::All => " AND ",
            MatchMode::Any => " OR ",
        };
        Some(FtsQuery(words.join(joiner)))
    }

    /// A raw FTS5 expression, for advanced users. It may fail to parse;
    /// the error comes back from the search call.
    pub fn raw(expr: impl Into<String>) -> FtsQuery {
        FtsQuery(expr.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One keyword match.
#[derive(Debug, Clone, PartialEq)]
pub struct FtsHit {
    pub kind: DocKind,
    pub id: i64,
    /// Higher is better (negated bm25).
    pub score: f64,
    pub project: String,
    pub created_at_epoch: i64,
}

impl Db<'_> {
    /// Keyword search in one kind of document, best matches first.
    pub fn fts_search(
        &self,
        kind: DocKind,
        query: &FtsQuery,
        scope: &ProjectScope,
        limit: usize,
    ) -> Result<Vec<FtsHit>> {
        let mut params: Vec<String> = vec![query.as_str().to_string()];
        let sql = match kind {
            DocKind::Observation => {
                let cond = scope.sql("t", true, &mut params);
                format!(
                    "SELECT t.id, -bm25(observations_fts), t.project, t.created_at_epoch
                     FROM observations_fts JOIN observations t ON t.id = observations_fts.rowid
                     WHERE observations_fts MATCH ?1 AND {cond}
                     ORDER BY bm25(observations_fts), t.created_at_epoch DESC LIMIT {limit}"
                )
            }
            DocKind::Summary => {
                let cond = scope.sql("t", true, &mut params);
                format!(
                    "SELECT t.id, -bm25(summaries_fts), t.project, t.created_at_epoch
                     FROM summaries_fts JOIN summaries t ON t.id = summaries_fts.rowid
                     WHERE summaries_fts MATCH ?1 AND {cond}
                     ORDER BY bm25(summaries_fts), t.created_at_epoch DESC LIMIT {limit}"
                )
            }
            DocKind::Prompt => {
                let cond = scope.sql("s", false, &mut params);
                format!(
                    "SELECT p.id, -bm25(user_prompts_fts), s.project, p.created_at_epoch
                     FROM user_prompts_fts JOIN user_prompts p ON p.id = user_prompts_fts.rowid
                     JOIN sessions s ON s.id = p.session_id
                     WHERE user_prompts_fts MATCH ?1 AND {cond}
                     ORDER BY bm25(user_prompts_fts), p.created_at_epoch DESC LIMIT {limit}"
                )
            }
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |r| {
            Ok(FtsHit {
                kind,
                id: r.get(0)?,
                score: r.get(1)?,
                project: r.get(2)?,
                created_at_epoch: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Checks the FTS indexes against their tables ("integrity-check").
    pub fn fts_integrity_check(&self) -> Result<()> {
        for t in ["observations_fts", "summaries_fts", "user_prompts_fts"] {
            self.conn.execute(
                &format!("INSERT INTO {t} ({t}) VALUES ('integrity-check')"),
                [],
            )?;
        }
        Ok(())
    }

    /// Rebuilds every FTS index from its table. Used after an import.
    pub fn fts_rebuild(&self) -> Result<()> {
        for t in ["observations_fts", "summaries_fts", "user_prompts_fts"] {
            self.conn
                .execute(&format!("INSERT INTO {t} ({t}) VALUES ('rebuild')"), [])?;
        }
        Ok(())
    }
}
