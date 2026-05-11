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
pub mod facts;

pub use blame::{blame_chunk, temporal_decay, ChunkBlame, DEFAULT_LAMBDA};
pub use complexity::{compute_complexity, CodeSmell, ComplexityGrade, ComplexityMetrics};
pub use facts::{fact_hash, FactRecord, FactStore};
