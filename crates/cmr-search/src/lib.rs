//! Search for cmr: keyword (FTS5) that always works, local vectors with an
//! optional in-process model, hybrid ranking, and claude-mem's layered
//! search (index, timeline, full records) in its text formats.

pub mod backfill;
pub mod embed;
pub mod engine;
pub mod filters;
pub mod format;
pub mod keyword;
pub mod models;
#[cfg(feature = "onnx")]
pub mod onnx;
pub mod rerank;
pub mod timeline;
pub mod tokenizer;

pub use embed::{Embedder, FakeEmbedder};
pub use engine::{SearchOptions, SearchRequest, SearchResults, Searcher, Strategy};
pub use filters::{Categories, Filters, OrderBy};
pub use format::{Anchor, TimelineItem};
