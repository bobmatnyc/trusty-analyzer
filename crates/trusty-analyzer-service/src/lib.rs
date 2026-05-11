//! trusty-analyzer-service — HTTP sidecar daemon.
//!
//! Why: trusty-search owns retrieval; trusty-analyzer owns analysis. This
//! crate exposes the analysis endpoints (`/analyze/:id/complexity_hotspots`,
//! `/analyze/:id/smells`, `/analyze/:id/quality`, `/facts*`) over HTTP. Chunks
//! are fetched from a running trusty-search daemon via `GET /indexes/:id/chunks`.
//!
//! What: axum router + `AnalyzerAppState` holding the facts store and a
//! `TrustySearchClient` for upstream chunk fetches. Bind helpers and port-lock
//! plumbing come from `trusty-common`.
//!
//! Test: `server::tests` boots the router in-process and exercises each
//! endpoint against a stub upstream chunk source.

pub mod chunk;
pub mod client;
pub mod server;

pub use server::{build_router, AnalyzerAppState};
