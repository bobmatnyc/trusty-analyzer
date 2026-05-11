//! Chunk model deserialized from trusty-search's `GET /indexes/:id/chunks`.
//!
//! Why: trusty-analyzer is a pure consumer of chunks — it does not own the
//! canonical `CodeChunk` Rust type that lives in trusty-search-core. Defining a
//! local mirror keeps the analyzer crate free of any trusty-search-core
//! dependency while letting serde decode the upstream wire format.
//!
//! What: the subset of `CodeChunk` fields the analyzer actually inspects
//! (content for re-computing complexity locally; file/line for blame; the
//! pre-computed `complexity` block if upstream populated it).
//!
//! Test: `tests::deserialize_minimal_chunk` decodes the smallest valid wire
//! payload to make sure field name drift in trusty-search would break this
//! crate's tests before reaching production.

use serde::{Deserialize, Serialize};

use trusty_analyzer_core::complexity::ComplexityMetrics;

/// Mirror of `trusty_search_core::indexer::CodeChunk` over the wire. Extra
/// fields (e.g. embedding metadata) are ignored via `#[serde(default)]` on the
/// optional ones; unknown fields are silently dropped by serde-json's default
/// behavior.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct UpstreamChunk {
    pub id: String,
    pub file: String,
    pub start_line: usize,
    pub end_line: usize,
    pub content: String,
    #[serde(default)]
    pub function_name: Option<String>,
    /// Pre-computed metrics from the upstream indexer. When absent or empty,
    /// the analyzer recomputes from `content` via
    /// [`trusty_analyzer_core::compute_complexity`].
    #[serde(default)]
    pub complexity: ComplexityMetrics,
}

/// Page of chunks returned by `GET /indexes/:id/chunks?offset=&limit=`.
#[derive(Debug, Clone, Deserialize)]
pub struct ChunksPage {
    pub index_id: String,
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
    pub chunks: Vec<UpstreamChunk>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserialize_minimal_chunk() {
        let json = r#"{
            "id": "src/foo.rs:1:10",
            "file": "src/foo.rs",
            "start_line": 1,
            "end_line": 10,
            "content": "fn foo() {}"
        }"#;
        let c: UpstreamChunk = serde_json::from_str(json).expect("decode chunk");
        assert_eq!(c.id, "src/foo.rs:1:10");
        assert_eq!(c.start_line, 1);
        assert_eq!(c.complexity.cyclomatic, 0); // default
    }

    #[test]
    fn deserialize_chunks_page() {
        let json = r#"{
            "index_id": "demo",
            "total": 1,
            "offset": 0,
            "limit": 100,
            "chunks": [{
                "id": "a:1:1",
                "file": "a.rs",
                "start_line": 1,
                "end_line": 1,
                "content": "fn a() {}"
            }]
        }"#;
        let p: ChunksPage = serde_json::from_str(json).expect("decode page");
        assert_eq!(p.total, 1);
        assert_eq!(p.chunks.len(), 1);
    }
}
