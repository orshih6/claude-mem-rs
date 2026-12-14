//! The search itself: keyword, vector and their fusion, per kind of record.
//!
//! - No query text: records passing the filters, newest first.
//! - Query and no embedder: keyword search only (always available).
//! - Query and an embedder: hybrid. Keyword hits (all words, then any word)
//!   and vector hits (cosine >= `min_similarity`, within the recency window
//!   unless a date filter is given) are merged by reciprocal rank fusion,
//!   k = 60, ties to the newer record. Date orders take the union and sort
//!   it by date. Same as claude-mem's Chroma path, with a local model.
//! - Entity boost (mem0's, relevance order, observations): a candidate that
//!   shares a name with the query (a file, a code name, a proper name) gets
//!   up to `entity_boost` of a first place in one list added to its score.
//!   A name many memories share lifts each of them less. It reorders the
//!   candidates and never adds one.
//! - Reranker (mem0's, optional, relevance order): a cross-encoder reads the
//!   query with each of the best `rerank_candidates` records. Its order and
//!   the order above are fused by RRF, so it reorders those records and
//!   never drops or adds one. Records past them keep their places.

use std::collections::{HashMap, HashSet};

use cmr_storage::{now_ms, Db, DocKind, Observation, Summary, UserPrompt};

use crate::embed::{cosine, observation_text, prompt_text, summary_text, Embedder};
use crate::filters::{Categories, Filters, OrderBy};
use crate::keyword::{self, Hit, KeywordMode};
use crate::rerank::Reranker;

/// RRF constant, as claude-mem (`src/shared/reciprocal-rank-fusion.ts`).
pub const RRF_K: f64 = 60.0;
/// Keyword candidates fed to fusion, as claude-mem (top 100).
pub const FUSION_CANDIDATES: usize = 100;
/// Most names taken from one query (mem0: 8).
pub const QUERY_ENTITIES: usize = 8;

#[derive(Debug, Clone)]
pub struct SearchRequest {
    pub query: Option<String>,
    pub filters: Filters,
    pub categories: Categories,
    pub order: OrderBy,
    pub limit: usize,
    pub offset: usize,
}

impl SearchRequest {
    pub fn new(query: Option<String>, filters: Filters) -> SearchRequest {
        SearchRequest {
            query: query.filter(|q| !q.trim().is_empty()),
            filters,
            categories: Categories::ALL,
            order: OrderBy::Relevance,
            limit: 20,
            offset: 0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SearchOptions {
    /// Vector hits older than this many days are left out unless the
    /// request has a date filter (claude-mem: 90-day window).
    pub recency_days: u32,
    /// Vector hits below this cosine similarity are left out.
    pub min_similarity: f32,
    /// Entity boost weight, 0 (off) to 1.
    pub entity_boost: f32,
    /// How many of the best records the reranker reads (0 = none).
    pub rerank_candidates: usize,
}

impl Default for SearchOptions {
    fn default() -> Self {
        SearchOptions {
            recency_days: 90,
            min_similarity: 0.25,
            entity_boost: 0.5,
            rerank_candidates: 20,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    FilterOnly,
    Keyword,
    Hybrid,
}

impl Strategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Strategy::FilterOnly => "filter",
            Strategy::Keyword => "keyword",
            Strategy::Hybrid => "hybrid",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SearchResults {
    pub observations: Vec<Observation>,
    pub summaries: Vec<Summary>,
    pub prompts: Vec<UserPrompt>,
    pub strategy: Option<Strategy>,
    pub keyword_mode: Option<KeywordMode>,
    /// True when the reranker reordered the results.
    pub reranked: bool,
}

impl SearchResults {
    pub fn total(&self) -> usize {
        self.observations.len() + self.summaries.len() + self.prompts.len()
    }
}

pub struct Searcher<'a> {
    pub db: Db<'a>,
    pub embedder: Option<&'a dyn Embedder>,
    /// Optional; set it after [`Searcher::new`].
    pub reranker: Option<&'a dyn Reranker>,
    pub options: SearchOptions,
}

/// Reciprocal rank fusion of ranked lists. Ties go to the record with the
/// higher vector similarity (`sims`, when known), then to the newer one.
pub fn rrf(lists: &[&[Hit]], sims: &HashMap<i64, f32>) -> Vec<Hit> {
    rrf_boosted(lists, sims, &HashMap::new())
}

/// [`rrf`] with an extra score per record (the entity boost). Records that
/// are in no list are not added.
pub fn rrf_boosted(
    lists: &[&[Hit]],
    sims: &HashMap<i64, f32>,
    boosts: &HashMap<i64, f64>,
) -> Vec<Hit> {
    let mut score: HashMap<i64, (f64, i64)> = HashMap::new();
    for list in lists {
        for (rank, h) in list.iter().enumerate() {
            let e = score
                .entry(h.id)
                .or_insert((boosts.get(&h.id).copied().unwrap_or(0.0), h.epoch));
            e.0 += 1.0 / (RRF_K + rank as f64 + 1.0);
        }
    }
    let sim = |id: &i64| sims.get(id).copied().unwrap_or(f32::MIN);
    let mut out: Vec<(i64, f64, i64)> = score.into_iter().map(|(id, (s, e))| (id, s, e)).collect();
    out.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                sim(&b.0)
                    .partial_cmp(&sim(&a.0))
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(b.2.cmp(&a.2))
            .then(b.0.cmp(&a.0))
    });
    out.into_iter()
        .map(|(id, _, epoch)| Hit { id, epoch })
        .collect()
}

impl<'a> Searcher<'a> {
    pub fn new(db: Db<'a>, embedder: Option<&'a dyn Embedder>) -> Self {
        Searcher {
            db,
            embedder,
            reranker: None,
            options: SearchOptions::default(),
        }
    }

    /// Cosine similarity of every vector of one kind in scope.
    pub fn similarities(
        &self,
        kind: DocKind,
        query_vec: &[f32],
        filters: &Filters,
    ) -> Result<HashMap<i64, f32>, String> {
        let Some(e) = self.embedder else {
            return Ok(HashMap::new());
        };
        Ok(self
            .db
            .embeddings_in_scope(kind, e.model_id(), &filters.scope)
            .map_err(|e| e.to_string())?
            .iter()
            .map(|(id, v)| (*id, cosine(query_vec, v)))
            .collect())
    }

    /// Vector hits of one kind, best first: similarity at least
    /// `min_similarity`, passing the filters, within the recency window
    /// unless the filters have a date range.
    pub fn vector_hits(
        &self,
        kind: DocKind,
        sims: &HashMap<i64, f32>,
        filters: &Filters,
        limit: usize,
    ) -> Result<Vec<Hit>, String> {
        let mut scored: Vec<(i64, f32)> = sims
            .iter()
            .map(|(id, s)| (*id, *s))
            .filter(|(_, s)| *s >= self.options.min_similarity)
            .collect();
        scored.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.0.cmp(&a.0))
        });
        scored.truncate(limit.max(1) * 4);
        let since = (!filters.has_date() && self.options.recency_days > 0)
            .then(|| now_ms() - self.options.recency_days as i64 * 86_400_000);
        let ids: Vec<i64> = scored.iter().map(|(id, _)| *id).collect();
        let mut hits = keyword::retain_filtered(&self.db, kind, filters, &ids, since)?;
        hits.truncate(limit);
        Ok(hits)
    }

    /// Entity boosts for these candidates, in RRF units: up to
    /// `entity_boost / (RRF_K + 1)` each, the best name a record shares
    /// with the query. A name linked to `n` memories in scope weighs
    /// `1 / (1 + 0.001 (n - 1)^2)`, as mem0, so a name every memory has
    /// lifts none of them much.
    pub fn entity_boosts(
        &self,
        query: &str,
        filters: &Filters,
        candidates: &HashSet<i64>,
    ) -> Result<HashMap<i64, f64>, String> {
        let w = self.options.entity_boost as f64;
        let mut out = HashMap::new();
        if w <= 0.0 || candidates.is_empty() {
            return Ok(out);
        }
        let mut names = cmr_storage::entities::extract(query, true);
        names.truncate(QUERY_ENTITIES);
        if names.is_empty() {
            return Ok(out);
        }
        let links = self
            .db
            .entity_links(&names, &filters.scope)
            .map_err(|e| e.to_string())?;
        let mut count: HashMap<&str, usize> = HashMap::new();
        for (n, _) in &links {
            *count.entry(n.as_str()).or_default() += 1;
        }
        for (n, id) in &links {
            if !candidates.contains(id) {
                continue;
            }
            let shared = count.get(n.as_str()).copied().unwrap_or(1) as f64;
            let weight = 1.0 / (1.0 + 0.001 * (shared - 1.0).powi(2));
            let b = w * weight / (RRF_K + 1.0);
            let e = out.entry(*id).or_insert(0.0);
            if b > *e {
                *e = b;
            }
        }
        Ok(out)
    }

    fn boosts_for(
        &self,
        kind: DocKind,
        req: &SearchRequest,
        query: &str,
        lists: &[&[Hit]],
    ) -> Result<HashMap<i64, f64>, String> {
        if kind != DocKind::Observation || req.order != OrderBy::Relevance {
            return Ok(HashMap::new());
        }
        let ids: HashSet<i64> = lists.iter().flat_map(|l| l.iter().map(|h| h.id)).collect();
        self.entity_boosts(query, &req.filters, &ids)
    }

    /// Ranked hits for one kind.
    fn kind_hits(
        &self,
        kind: DocKind,
        req: &SearchRequest,
        query_vec: Option<&[f32]>,
        want: usize,
    ) -> Result<(Vec<Hit>, Strategy, Option<KeywordMode>), String> {
        let Some(query) = req.query.as_deref() else {
            let hits = keyword::filter_only(&self.db, kind, &req.filters, req.order, want)?;
            return Ok((hits, Strategy::FilterOnly, None));
        };
        let Some(qv) = query_vec else {
            // With the boost on, rank a wider pool so it can lift a record
            // from below the page.
            let boosting = kind == DocKind::Observation
                && req.order == OrderBy::Relevance
                && self.options.entity_boost > 0.0;
            let n = if boosting {
                want.max(FUSION_CANDIDATES)
            } else {
                want
            };
            let (hits, mode) =
                keyword::search(&self.db, kind, query, &req.filters, req.order, n, false)?;
            let boosts = self.boosts_for(kind, req, query, &[&hits])?;
            let mut hits = if boosts.is_empty() {
                hits
            } else {
                rrf_boosted(&[&hits], &HashMap::new(), &boosts)
            };
            hits.truncate(want);
            return Ok((hits, Strategy::Keyword, Some(mode)));
        };
        let n = want.max(FUSION_CANDIDATES);
        let (kw, mode) = keyword::search(
            &self.db,
            kind,
            query,
            &req.filters,
            OrderBy::Relevance,
            n,
            true,
        )?;
        let sims = self.similarities(kind, qv, &req.filters)?;
        let vec = self.vector_hits(kind, &sims, &req.filters, n)?;
        let boosts = self.boosts_for(kind, req, query, &[&kw, &vec])?;
        let mut merged = rrf_boosted(&[&kw, &vec], &sims, &boosts);
        match req.order {
            OrderBy::Relevance => {}
            OrderBy::DateDesc => merged.sort_by(|a, b| b.epoch.cmp(&a.epoch).then(b.id.cmp(&a.id))),
            OrderBy::DateAsc => merged.sort_by(|a, b| a.epoch.cmp(&b.epoch).then(a.id.cmp(&b.id))),
        }
        merged.truncate(want);
        Ok((merged, Strategy::Hybrid, Some(mode)))
    }

    /// The text the reranker reads for each record, by id.
    fn texts(
        &self,
        kind: DocKind,
        ids: &[i64],
        filters: &Filters,
    ) -> Result<HashMap<i64, String>, String> {
        let e = |x: cmr_storage::Error| x.to_string();
        let scope = &filters.scope;
        Ok(match kind {
            DocKind::Observation => self
                .db
                .observations_by_ids(ids, scope)
                .map_err(e)?
                .iter()
                .map(|o| (o.id, observation_text(o)))
                .collect(),
            DocKind::Summary => self
                .db
                .summaries_by_ids(ids, scope)
                .map_err(e)?
                .iter()
                .map(|s| (s.id, summary_text(s)))
                .collect(),
            DocKind::Prompt => self
                .db
                .prompts_by_ids(ids, scope)
                .map_err(e)?
                .iter()
                .map(|p| (p.id, prompt_text(p)))
                .collect(),
        })
    }

    /// Reorders the best `rerank_candidates` hits: RRF of their current
    /// order and the reranker's, ties to the higher reranker score. If the
    /// reranker fails, the order is kept.
    fn rerank(
        &self,
        reranker: &dyn Reranker,
        kind: DocKind,
        query: &str,
        filters: &Filters,
        mut hits: Vec<Hit>,
    ) -> Result<Vec<Hit>, String> {
        let n = hits.len().min(self.options.rerank_candidates);
        if n < 2 {
            return Ok(hits);
        }
        let ids: Vec<i64> = hits[..n].iter().map(|h| h.id).collect();
        let texts = self.texts(kind, &ids, filters)?;
        let passages: Vec<&str> = ids
            .iter()
            .map(|id| texts.get(id).map(String::as_str).unwrap_or(""))
            .collect();
        let Ok(scores) = reranker.score(query, &passages) else {
            return Ok(hits);
        };
        if scores.len() != n {
            return Ok(hits);
        }
        let mut by_score: Vec<usize> = (0..n).collect();
        by_score.sort_by(|a, b| {
            scores[*b]
                .partial_cmp(&scores[*a])
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.cmp(b))
        });
        let mut rr_rank = vec![0usize; n];
        for (rank, i) in by_score.iter().enumerate() {
            rr_rank[*i] = rank;
        }
        let fused =
            |i: usize| 1.0 / (RRF_K + i as f64 + 1.0) + 1.0 / (RRF_K + rr_rank[i] as f64 + 1.0);
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|a, b| {
            fused(*b)
                .partial_cmp(&fused(*a))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(
                    scores[*b]
                        .partial_cmp(&scores[*a])
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
                .then(a.cmp(b))
        });
        let head: Vec<Hit> = order.iter().map(|i| hits[*i]).collect();
        hits.splice(..n, head);
        Ok(hits)
    }

    /// Runs a search and loads the records.
    pub fn search(&self, req: &SearchRequest) -> Result<SearchResults, String> {
        let query_vec = match (req.query.as_deref(), self.embedder) {
            (Some(q), Some(e)) => e.embed(&[q])?.into_iter().next(),
            _ => None,
        };
        let want = req.offset + req.limit.max(1);
        let reranker = self
            .reranker
            .filter(|_| req.order == OrderBy::Relevance && self.options.rerank_candidates > 0);
        // The reranker reads the best `rerank_candidates`, even for a
        // shorter page.
        let pool = match (reranker, req.query.as_deref()) {
            (Some(_), Some(_)) => want.max(self.options.rerank_candidates),
            _ => want,
        };
        let mut out = SearchResults::default();
        let page = |hits: Vec<Hit>| -> Vec<i64> {
            hits.into_iter()
                .skip(req.offset)
                .take(req.limit.max(1))
                .map(|h| h.id)
                .collect()
        };
        let scope = &req.filters.scope;
        for kind in [DocKind::Observation, DocKind::Summary, DocKind::Prompt] {
            if !req.categories.includes(kind) {
                continue;
            }
            let (mut hits, strategy, mode) =
                self.kind_hits(kind, req, query_vec.as_deref(), pool)?;
            if let (Some(r), Some(q)) = (reranker, req.query.as_deref()) {
                hits = self.rerank(r, kind, q, &req.filters, hits)?;
                out.reranked = true;
            }
            hits.truncate(want);
            out.strategy = Some(strategy);
            if kind == DocKind::Observation || out.keyword_mode.is_none() {
                out.keyword_mode = mode.or(out.keyword_mode);
            }
            let ids = page(hits);
            match kind {
                DocKind::Observation => {
                    out.observations = self
                        .db
                        .observations_by_ids(&ids, scope)
                        .map_err(|e| e.to_string())?
                }
                DocKind::Summary => {
                    out.summaries = self
                        .db
                        .summaries_by_ids(&ids, scope)
                        .map_err(|e| e.to_string())?
                }
                DocKind::Prompt => {
                    out.prompts = self
                        .db
                        .prompts_by_ids(&ids, scope)
                        .map_err(|e| e.to_string())?
                }
            }
        }
        if out.strategy.is_none() {
            out.strategy = Some(if req.query.is_none() {
                Strategy::FilterOnly
            } else if query_vec.is_some() {
                Strategy::Hybrid
            } else {
                Strategy::Keyword
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rrf_rewards_agreement_and_breaks_ties_to_newer() {
        let a = [Hit { id: 1, epoch: 10 }, Hit { id: 2, epoch: 20 }];
        let b = [Hit { id: 3, epoch: 30 }, Hit { id: 2, epoch: 20 }];
        let out: Vec<i64> = rrf(&[&a, &b], &HashMap::new())
            .into_iter()
            .map(|h| h.id)
            .collect();
        // 2 is second in both lists and wins; 1 and 3 are first in one
        // list each and tie, so the newer one (3) goes first.
        assert_eq!(out, vec![2, 3, 1]);
        // With similarities known, the closer record wins the tie.
        let sims: HashMap<i64, f32> = [(1, 0.9), (3, 0.1)].into_iter().collect();
        let out: Vec<i64> = rrf(&[&a, &b], &sims).into_iter().map(|h| h.id).collect();
        assert_eq!(out, vec![2, 1, 3]);
    }
}
