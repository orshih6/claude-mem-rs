//! Embedders and the text each kind of record is embedded from.

use std::collections::HashMap;

use cmr_storage::{DocKind, Observation, Summary, UserPrompt};
use sha2::{Digest, Sha256};

/// Turns texts into vectors. Implementations must return one vector of
/// [`Embedder::dim`] floats per text, L2-normalized, so a dot product is the
/// cosine similarity.
pub trait Embedder: Send + Sync {
    /// Stored in `embeddings.model`. Vectors of another model are ignored.
    fn model_id(&self) -> &str;
    fn dim(&self) -> usize;
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String>;
}

/// The longest text an embedder is given, in characters. MiniLM reads 256
/// word pieces; this keeps the tokenizer's work bounded.
pub const MAX_EMBED_CHARS: usize = 4_000;

/// The text an observation is embedded from: title, subtitle, narrative and
/// facts joined (claude-mem embeds each field separately in Chroma; one
/// vector per record is enough for ranking and keeps the table small).
pub fn observation_text(o: &Observation) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for f in [&o.title, &o.subtitle, &o.narrative, &o.text]
        .into_iter()
        .flatten()
    {
        if !f.trim().is_empty() {
            parts.push(f);
        }
    }
    let facts = o.facts.join("\n");
    if !facts.trim().is_empty() {
        parts.push(&facts);
    }
    clip(&parts.join("\n"))
}

pub fn summary_text(s: &Summary) -> String {
    let parts: Vec<&str> = [
        &s.request,
        &s.investigated,
        &s.learned,
        &s.completed,
        &s.next_steps,
        &s.notes,
    ]
    .into_iter()
    .flatten()
    .map(String::as_str)
    .filter(|t| !t.trim().is_empty())
    .collect();
    clip(&parts.join("\n"))
}

pub fn prompt_text(p: &UserPrompt) -> String {
    clip(p.prompt_text.as_deref().unwrap_or(""))
}

fn clip(text: &str) -> String {
    match text.char_indices().nth(MAX_EMBED_CHARS) {
        Some((i, _)) => text[..i].to_string(),
        None => text.to_string(),
    }
}

/// Hash stored next to a vector, so a changed record can be re-embedded.
pub fn text_hash(kind: DocKind, text: &str) -> String {
    let mut h = Sha256::new();
    h.update(kind.as_str().as_bytes());
    h.update([0]);
    h.update(text.as_bytes());
    hex::encode(&h.finalize()[..16])
}

/// Dot product of two normalized vectors (cosine similarity). Vectors of
/// different length compare as 0.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

pub fn normalize(v: &mut [f32]) {
    let n: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        for x in v.iter_mut() {
            *x /= n;
        }
    }
}

const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "has", "have", "in", "is",
    "it", "its", "of", "on", "or", "that", "the", "this", "to", "was", "were", "with",
];

/// A deterministic test embedder: a hashed bag of lower-cased words (stop
/// words dropped), 64 dimensions. Words can be grouped as synonyms, so a
/// test can plant a "semantic" match that shares no word with the query.
/// Not useful for real search; selected with `search.embedder = "fake"`.
#[derive(Debug, Clone, Default)]
pub struct FakeEmbedder {
    synonyms: HashMap<String, String>,
}

pub const FAKE_MODEL_ID: &str = "fake-64";
const FAKE_DIM: usize = 64;

impl FakeEmbedder {
    pub fn new() -> Self {
        FakeEmbedder::default()
    }

    /// Each group's words map to the group's first word.
    pub fn with_synonyms(groups: &[&[&str]]) -> Self {
        let mut synonyms = HashMap::new();
        for g in groups {
            if let Some(head) = g.first() {
                for w in *g {
                    synonyms.insert(w.to_lowercase(), head.to_lowercase());
                }
            }
        }
        FakeEmbedder { synonyms }
    }

    /// The synonym groups the binary's `fake` embedder uses, so end-to-end
    /// tests can plant semantic matches through the real `cmr` binary.
    pub fn builtin() -> Self {
        FakeEmbedder::with_synonyms(&[
            &["database", "postgres", "db", "sqlite"],
            &["connection", "connections", "clients", "client"],
            &["exhausted", "limit", "maxed", "saturated"],
            &["timeout", "timed", "deadline", "slow"],
            &["login", "signin", "authentication", "auth"],
        ])
    }

    fn bucket(word: &str) -> usize {
        // FNV-1a: stable across runs and platforms.
        let mut h: u32 = 0x811c_9dc5;
        for b in word.as_bytes() {
            h ^= *b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
        (h as usize) % FAKE_DIM
    }
}

impl Embedder for FakeEmbedder {
    fn model_id(&self) -> &str {
        FAKE_MODEL_ID
    }

    fn dim(&self) -> usize {
        FAKE_DIM
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        Ok(texts
            .iter()
            .map(|t| {
                let mut v = vec![0f32; FAKE_DIM];
                for w in t
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| !w.is_empty())
                {
                    let w = w.to_lowercase();
                    if STOP_WORDS.contains(&w.as_str()) {
                        continue;
                    }
                    let w = self.synonyms.get(&w).cloned().unwrap_or(w);
                    v[Self::bucket(&w)] += 1.0;
                }
                normalize(&mut v);
                v
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_embedder_is_deterministic_and_normalized() {
        let e = FakeEmbedder::new();
        let a = e.embed(&["the login timeout bug"]).unwrap();
        let b = e.embed(&["login timeout bug"]).unwrap();
        assert_eq!(a, b, "stop words are ignored");
        let n: f32 = a[0].iter().map(|x| x * x).sum();
        assert!((n - 1.0).abs() < 1e-5);
        assert!(cosine(&a[0], &b[0]) > 0.999);
    }

    #[test]
    fn synonyms_share_a_bucket() {
        let e = FakeEmbedder::with_synonyms(&[&["database", "postgres"]]);
        let v = e.embed(&["database", "postgres", "kitchen"]).unwrap();
        assert!(cosine(&v[0], &v[1]) > 0.999);
        assert!(cosine(&v[0], &v[2]) < 0.5);
    }

    #[test]
    fn empty_text_is_a_zero_vector() {
        let v = FakeEmbedder::new().embed(&[""]).unwrap();
        assert!(v[0].iter().all(|x| *x == 0.0));
    }
}
