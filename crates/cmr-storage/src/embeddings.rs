//! Local embedding vectors, stored as little-endian f32 blobs.
//!
//! Similarity search (brute force over a project's vectors) lives in the
//! search crate; this module only stores and loads.

use rusqlite::{params, OptionalExtension};

use crate::{now_ms, Db, DocKind, Embedding, Error, ProjectScope, Result};

fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn from_blob(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect()
}

impl Db<'_> {
    /// Stores (or replaces) the vector for one document and model.
    pub fn put_embedding(&self, e: &Embedding) -> Result<()> {
        if e.vector.is_empty() {
            return Err(Error::Invalid("empty vector".into()));
        }
        self.conn.execute(
            "INSERT INTO embeddings (doc_kind, doc_id, model, dim, vector, content_hash, created_at_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (doc_kind, doc_id, model) DO UPDATE SET
               dim = excluded.dim, vector = excluded.vector,
               content_hash = excluded.content_hash, created_at_epoch = excluded.created_at_epoch",
            params![
                e.doc_kind.as_str(),
                e.doc_id,
                e.model,
                e.vector.len() as i64,
                to_blob(&e.vector),
                e.content_hash,
                now_ms(),
            ],
        )?;
        Ok(())
    }

    pub fn embedding(&self, kind: DocKind, doc_id: i64, model: &str) -> Result<Option<Embedding>> {
        Ok(self
            .conn
            .query_row(
                "SELECT vector, content_hash FROM embeddings WHERE doc_kind = ?1 AND doc_id = ?2 AND model = ?3",
                params![kind.as_str(), doc_id, model],
                |r| {
                    let blob: Vec<u8> = r.get(0)?;
                    Ok(Embedding {
                        doc_kind: kind,
                        doc_id,
                        model: model.to_string(),
                        vector: from_blob(&blob),
                        content_hash: r.get(1)?,
                    })
                },
            )
            .optional()?)
    }

    /// Every vector of one kind and model whose document is in scope.
    pub fn embeddings_in_scope(
        &self,
        kind: DocKind,
        model: &str,
        scope: &ProjectScope,
    ) -> Result<Vec<(i64, Vec<f32>)>> {
        let mut params: Vec<String> = vec![model.to_string()];
        let sql = match kind {
            DocKind::Observation | DocKind::Summary => {
                let table = if kind == DocKind::Observation {
                    "observations"
                } else {
                    "summaries"
                };
                let cond = scope.sql("t", true, &mut params);
                format!(
                    "SELECT e.doc_id, e.vector FROM embeddings e JOIN {table} t ON t.id = e.doc_id
                     WHERE e.doc_kind = '{}' AND e.model = ?1 AND {cond}",
                    kind.as_str()
                )
            }
            DocKind::Prompt => {
                let cond = scope.sql("s", false, &mut params);
                "SELECT e.doc_id, e.vector FROM embeddings e JOIN user_prompts p ON p.id = e.doc_id
                 JOIN sessions s ON s.id = p.session_id
                 WHERE e.doc_kind = 'prompt' AND e.model = ?1 AND "
                    .to_string()
                    + &cond
            }
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |r| {
            let blob: Vec<u8> = r.get(1)?;
            Ok((r.get(0)?, from_blob(&blob)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Observation ids in scope that have no vector for `model` yet, oldest
    /// first. The worker embeds these in the background.
    pub fn observations_missing_embedding(
        &self,
        model: &str,
        scope: &ProjectScope,
        limit: usize,
    ) -> Result<Vec<i64>> {
        let mut params: Vec<String> = vec![model.to_string()];
        let cond = scope.sql("o", true, &mut params);
        let mut stmt = self.conn.prepare(&format!(
            "SELECT o.id FROM observations o
             WHERE {cond} AND NOT EXISTS (
                SELECT 1 FROM embeddings e WHERE e.doc_kind = 'observation' AND e.doc_id = o.id AND e.model = ?1)
             ORDER BY o.id LIMIT {limit}"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Removes every vector made by `model` (after switching models).
    pub fn delete_embeddings_for_model(&self, model: &str) -> Result<usize> {
        Ok(self
            .conn
            .execute("DELETE FROM embeddings WHERE model = ?1", [model])?)
    }

    /// Documents of one kind in scope that have no vector for `model` yet,
    /// oldest first. Private prompt turns (no text) are never embedded.
    pub fn docs_missing_embedding(
        &self,
        kind: DocKind,
        model: &str,
        scope: &ProjectScope,
        limit: usize,
    ) -> Result<Vec<i64>> {
        let mut params: Vec<String> = vec![model.to_string()];
        let (from, cond) = match kind {
            DocKind::Observation => ("observations t", scope.sql("t", true, &mut params)),
            DocKind::Summary => ("summaries t", scope.sql("t", true, &mut params)),
            DocKind::Prompt => (
                "user_prompts t JOIN sessions s ON s.id = t.session_id",
                format!(
                    "t.is_private = 0 AND {}",
                    scope.sql("s", false, &mut params)
                ),
            ),
        };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT t.id FROM {from}
             WHERE {cond} AND NOT EXISTS (
                SELECT 1 FROM embeddings e WHERE e.doc_kind = '{}' AND e.doc_id = t.id AND e.model = ?1)
             ORDER BY t.id LIMIT {limit}",
            kind.as_str()
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// How many documents of every kind still need a vector for `model`.
    pub fn count_missing_embeddings(&self, model: &str) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT
               (SELECT COUNT(*) FROM observations t WHERE NOT EXISTS (SELECT 1 FROM embeddings e
                  WHERE e.doc_kind = 'observation' AND e.doc_id = t.id AND e.model = ?1))
             + (SELECT COUNT(*) FROM summaries t WHERE NOT EXISTS (SELECT 1 FROM embeddings e
                  WHERE e.doc_kind = 'summary' AND e.doc_id = t.id AND e.model = ?1))
             + (SELECT COUNT(*) FROM user_prompts t WHERE t.is_private = 0 AND NOT EXISTS (SELECT 1 FROM embeddings e
                  WHERE e.doc_kind = 'prompt' AND e.doc_id = t.id AND e.model = ?1))",
            [model],
            |r| r.get(0),
        )?)
    }

    /// Number of stored vectors per model.
    pub fn embedding_counts(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT model, COUNT(*) FROM embeddings GROUP BY model ORDER BY model")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
