//! Reranking: a cross-encoder reads the query and one candidate together
//! and scores how well the candidate answers it (mem0's optional reranker
//! step). It sees both texts at once, so it judges relevance better than
//! comparing two separate vectors, but it is too slow to run on every
//! record: search runs it on its top candidates only.

/// Scores candidates for a query.
pub trait Reranker: Send + Sync {
    fn model_id(&self) -> &str;
    /// One score per passage, in order. Higher is more relevant.
    fn score(&self, query: &str, passages: &[&str]) -> Result<Vec<f32>, String>;
}

/// A reranker for tests: the number of query words (lower case, 3 letters
/// or more) a passage contains.
#[derive(Debug, Clone, Default)]
pub struct FakeReranker;

impl Reranker for FakeReranker {
    fn model_id(&self) -> &str {
        "fake-reranker"
    }

    fn score(&self, query: &str, passages: &[&str]) -> Result<Vec<f32>, String> {
        let words = |t: &str| -> Vec<String> {
            t.split(|c: char| !c.is_alphanumeric())
                .filter(|w| w.chars().count() >= 3)
                .map(str::to_lowercase)
                .collect()
        };
        let q = words(query);
        Ok(passages
            .iter()
            .map(|p| {
                let p = words(p);
                q.iter().filter(|w| p.contains(w)).count() as f32
            })
            .collect())
    }
}
