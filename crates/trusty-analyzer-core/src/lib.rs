//! trusty-analyzer-core — code analysis primitives.
//!
//! Why: extracted from trusty-search (issue #40) so analysis can evolve
//! independently of the retrieval pipeline. trusty-analyzer consumes chunks
//! over HTTP from a running trusty-search daemon and runs these passes on
//! demand.
//!
//! What: re-exports the three analysis modules used by the sidecar daemon and
//! MCP server.
//!
//! Test: each submodule ships its own `#[cfg(test)]` block covering the public
//! surface used by the service layer.

pub mod blame;
pub mod complexity;
pub mod concept_cluster;
pub mod facts;
pub mod ner;
pub mod scip_ingest;

pub use blame::{blame_chunk, temporal_decay, ChunkBlame, DEFAULT_LAMBDA};
pub use complexity::{compute_complexity, CodeSmell, ComplexityGrade, ComplexityMetrics};
pub use facts::{fact_hash, FactRecord, FactStore};

/// Cosine similarity between two equal-length f32 vectors.
///
/// Why: Both `concept_cluster` (cluster labeling) and any future entity-level
/// nearest-neighbour helpers need this small primitive. Inlining it here
/// avoids pulling in trusty-search-core's `mmr` module just for one helper.
/// What: standard dot-product / (norm × norm). Returns 0.0 on length mismatch,
/// empty input, or zero-norm vectors (degenerate cases the embedder shouldn't
/// produce, but we'd rather return a benign 0 than NaN).
/// Test: covered indirectly via the `concept_cluster` tests.
pub(crate) fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0_f32;
    let mut na = 0.0_f32;
    let mut nb = 0.0_f32;
    for (x, y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    dot / (na.sqrt() * nb.sqrt())
}
