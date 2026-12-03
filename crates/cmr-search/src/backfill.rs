//! Filling in vectors: for new records after the worker stores them, and
//! for every existing record when a model is first enabled.
//!
//! Two phases, so the caller can hold the database only briefly: read the
//! texts that need a vector, embed them (slow, no database), store them.

use cmr_storage::{Db, DocKind, Embedding, ProjectScope};

use crate::embed::{observation_text, prompt_text, summary_text, text_hash, Embedder};

/// One record waiting for a vector.
#[derive(Debug, Clone)]
pub struct PendingDoc {
    pub kind: DocKind,
    pub id: i64,
    pub text: String,
}

/// Up to `limit` records of any kind with no vector for `model`.
pub fn pending(db: &Db<'_>, model: &str, limit: usize) -> Result<Vec<PendingDoc>, String> {
    let e = |x: cmr_storage::Error| x.to_string();
    let all = ProjectScope::All;
    let mut out = Vec::new();
    for kind in [DocKind::Observation, DocKind::Summary, DocKind::Prompt] {
        let room = limit.saturating_sub(out.len());
        if room == 0 {
            break;
        }
        let ids = db
            .docs_missing_embedding(kind, model, &all, room)
            .map_err(e)?;
        match kind {
            DocKind::Observation => {
                for o in db.observations_by_ids(&ids, &all).map_err(e)? {
                    out.push(PendingDoc {
                        kind,
                        id: o.id,
                        text: observation_text(&o),
                    });
                }
            }
            DocKind::Summary => {
                for s in db.summaries_by_ids(&ids, &all).map_err(e)? {
                    out.push(PendingDoc {
                        kind,
                        id: s.id,
                        text: summary_text(&s),
                    });
                }
            }
            DocKind::Prompt => {
                for p in db.prompts_by_ids(&ids, &all).map_err(e)? {
                    out.push(PendingDoc {
                        kind,
                        id: p.id,
                        text: prompt_text(&p),
                    });
                }
            }
        }
    }
    Ok(out)
}

/// Embeds the texts (no database access).
pub fn embed_docs(embedder: &dyn Embedder, docs: &[PendingDoc]) -> Result<Vec<Vec<f32>>, String> {
    let texts: Vec<&str> = docs.iter().map(|d| d.text.as_str()).collect();
    let vecs = embedder.embed(&texts)?;
    if vecs.len() != docs.len() {
        return Err("the embedder returned the wrong number of vectors".into());
    }
    Ok(vecs)
}

/// Stores vectors. A record deleted in the meantime is skipped (its
/// vector would be orphaned).
pub fn store_vectors(
    db: &Db<'_>,
    model: &str,
    docs: &[PendingDoc],
    vectors: &[Vec<f32>],
) -> Result<usize, String> {
    let mut n = 0;
    for (d, v) in docs.iter().zip(vectors) {
        let exists = match d.kind {
            DocKind::Observation => db.observation(d.id).map(|x| x.is_some()),
            DocKind::Summary => db.summary(d.id).map(|x| x.is_some()),
            DocKind::Prompt => db.prompt(d.id).map(|x| x.is_some()),
        }
        .map_err(|e| e.to_string())?;
        if !exists {
            continue;
        }
        // A record with no text gets a zero vector of the right size, so
        // it is not picked up again; it never matches (cosine 0).
        let vector = if v.is_empty() {
            vec![0.0; 1]
        } else {
            v.clone()
        };
        db.put_embedding(&Embedding {
            doc_kind: d.kind,
            doc_id: d.id,
            model: model.to_string(),
            vector,
            content_hash: text_hash(d.kind, &d.text),
        })
        .map_err(|e| e.to_string())?;
        n += 1;
    }
    Ok(n)
}

/// Embeds everything missing, in batches, in this thread. For tests and
/// for `cmr models backfill`; the worker uses the phases itself.
pub fn backfill_all(db: &Db<'_>, embedder: &dyn Embedder, batch: usize) -> Result<usize, String> {
    let mut total = 0;
    loop {
        let docs = pending(db, embedder.model_id(), batch.max(1))?;
        if docs.is_empty() {
            return Ok(total);
        }
        let vecs = embed_docs(embedder, &docs)?;
        let stored = store_vectors(db, embedder.model_id(), &docs, &vecs)?;
        if stored == 0 {
            return Ok(total);
        }
        total += stored;
    }
}
