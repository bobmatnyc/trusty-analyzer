//! axum router for trusty-analyzer's HTTP surface.
//!
//! Why: the search daemon (trusty-search) owns retrieval; the analyzer owns
//! analysis. Splitting along this boundary keeps each daemon's hot path
//! focused, and lets analysis evolve (new metrics, new endpoints) without
//! disturbing the search side.
//!
//! What: routes implementing issue #40's contract:
//!   - `GET  /health`
//!   - `GET  /analyze/:id/complexity_hotspots?top_n=N`
//!   - `GET  /analyze/:id/smells`
//!   - `GET  /analyze/:id/quality`
//!   - `GET|POST|DELETE /facts`
//!
//! Test: `tests::router_builds` smoke-tests router composition. Endpoint
//! behavior is covered by future integration tests using a stub upstream.

use std::sync::Arc;
use std::time::Instant;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::Json,
    routing::{delete, get},
    Router,
};
use serde::{Deserialize, Serialize};

use trusty_analyzer_core::complexity::{compute_complexity, ComplexityGrade, ComplexityMetrics};
use trusty_analyzer_core::facts::{FactRecord, FactStore};

use crate::chunk::UpstreamChunk;
use crate::client::TrustySearchClient;

/// Shared state injected into every analyzer handler.
#[derive(Clone)]
pub struct AnalyzerAppState {
    /// Optional canonical facts store. `None` keeps the daemon usable when the
    /// data dir is read-only; `/facts*` endpoints return 503 in that case.
    pub facts: Option<FactStore>,
    /// Upstream client. Constructed lazily by handlers so the daemon can boot
    /// even when trusty-search isn't running yet — analysis endpoints will
    /// return 503 in that window but `/health` and `/facts*` stay green.
    pub upstream: Option<TrustySearchClient>,
    pub started_at: Instant,
}

impl AnalyzerAppState {
    pub fn new(facts: Option<FactStore>, upstream: Option<TrustySearchClient>) -> Self {
        Self {
            facts,
            upstream,
            started_at: Instant::now(),
        }
    }
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    version: &'static str,
    uptime_secs: u64,
}

/// Build the axum router with the shared analyzer state.
pub fn build_router(state: AnalyzerAppState) -> Router {
    let router = Router::new()
        .route("/health", get(health_handler))
        .route(
            "/analyze/{id}/complexity_hotspots",
            get(complexity_hotspots_handler),
        )
        .route("/analyze/{id}/smells", get(smells_handler))
        .route("/analyze/{id}/quality", get(quality_handler))
        .route("/facts", get(list_facts_handler).post(upsert_fact_handler))
        .route("/facts/{id}", delete(delete_fact_handler))
        .with_state(Arc::new(state));
    trusty_common::server::with_standard_middleware(router)
}

async fn health_handler(State(state): State<Arc<AnalyzerAppState>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        uptime_secs: state.started_at.elapsed().as_secs(),
    })
}

#[derive(Deserialize)]
pub struct HotspotsParams {
    #[serde(default = "default_hotspots_top_n")]
    pub top_n: usize,
}

fn default_hotspots_top_n() -> usize {
    20
}

/// Materialize the full chunk list for an index, applying `compute_complexity`
/// to any chunk whose upstream metrics are empty (cyclomatic == 0). Returns
/// 503 when no upstream is configured.
async fn fetch_with_complexity(
    state: &AnalyzerAppState,
    index_id: &str,
) -> Result<Vec<UpstreamChunk>, StatusCode> {
    let client = state
        .upstream
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let mut chunks = client
        .fetch_all_chunks(index_id)
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    for c in &mut chunks {
        if c.complexity.cyclomatic == 0 && c.complexity.smells.is_empty() {
            c.complexity = compute_complexity(&c.content);
        }
    }
    Ok(chunks)
}

async fn complexity_hotspots_handler(
    State(state): State<Arc<AnalyzerAppState>>,
    Path(id): Path<String>,
    Query(params): Query<HotspotsParams>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let mut chunks = fetch_with_complexity(&state, &id).await?;
    chunks.sort_by(|a, b| b.complexity.cyclomatic.cmp(&a.complexity.cyclomatic));
    chunks.truncate(params.top_n);
    Ok(Json(serde_json::json!({
        "index_id": id,
        "top_n": params.top_n,
        "hotspots": chunks,
    })))
}

async fn smells_handler(
    State(state): State<Arc<AnalyzerAppState>>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let chunks = fetch_with_complexity(&state, &id).await?;
    let filtered: Vec<_> = chunks
        .into_iter()
        .filter(|c| !c.complexity.smells.is_empty())
        .collect();
    Ok(Json(serde_json::json!({
        "index_id": id,
        "count": filtered.len(),
        "chunks": filtered,
    })))
}

async fn quality_handler(
    State(state): State<Arc<AnalyzerAppState>>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let chunks = fetch_with_complexity(&state, &id).await?;
    let chunk_count = chunks.len();
    let (sum_cyclo, grade_a, smell_count) =
        chunks.iter().fold((0u64, 0usize, 0usize), |(s, a, sm), c| {
            let a_inc = if c.complexity.grade == ComplexityGrade::A {
                1
            } else {
                0
            };
            (
                s + c.complexity.cyclomatic as u64,
                a + a_inc,
                sm + c.complexity.smells.len(),
            )
        });
    let avg_cyclomatic = if chunk_count == 0 {
        0.0_f32
    } else {
        sum_cyclo as f32 / chunk_count as f32
    };
    let pct_grade_a = if chunk_count == 0 {
        0.0_f32
    } else {
        grade_a as f32 / chunk_count as f32
    };
    Ok(Json(serde_json::json!({
        "index_id": id,
        "chunk_count": chunk_count,
        "avg_cyclomatic": avg_cyclomatic,
        "pct_grade_a": pct_grade_a,
        "smell_count": smell_count,
    })))
}

#[derive(Deserialize)]
pub struct FactQueryParams {
    pub subject: Option<String>,
    pub predicate: Option<String>,
    pub object: Option<String>,
}

#[derive(Deserialize)]
pub struct UpsertFactRequest {
    pub subject: String,
    pub predicate: String,
    pub object: String,
    pub index_id: String,
    #[serde(default = "default_confidence")]
    pub confidence: f32,
    #[serde(default)]
    pub provenance: Vec<String>,
}

fn default_confidence() -> f32 {
    1.0
}

async fn list_facts_handler(
    State(state): State<Arc<AnalyzerAppState>>,
    Query(params): Query<FactQueryParams>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let store = state
        .facts
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let hits = store
        .query(
            params.subject.as_deref(),
            params.predicate.as_deref(),
            params.object.as_deref(),
        )
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let count = hits.len();
    Ok(Json(serde_json::json!({
        "facts": hits,
        "count": count,
    })))
}

async fn upsert_fact_handler(
    State(state): State<Arc<AnalyzerAppState>>,
    Json(req): Json<UpsertFactRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let store = state
        .facts
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let mut fact = FactRecord::new(req.subject, req.predicate, req.object, req.index_id)
        .with_confidence(req.confidence);
    fact.provenance = req.provenance;
    let id = fact.id;
    store
        .upsert(fact)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "id": id, "upserted": true })))
}

async fn delete_fact_handler(
    State(state): State<Arc<AnalyzerAppState>>,
    Path(id): Path<u64>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let store = state
        .facts
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let removed = store
        .delete(id)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(serde_json::json!({ "id": id, "removed": removed })))
}

// Suppress unused import warnings while the analyzer surface stabilizes.
#[allow(dead_code)]
fn _unused_marker() {
    let _ = ComplexityMetrics::default();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn router_builds_without_panic() {
        let state = AnalyzerAppState::new(None, None);
        let _router = build_router(state);
    }

    #[tokio::test]
    async fn health_handler_returns_ok() {
        let state = Arc::new(AnalyzerAppState::new(None, None));
        let Json(resp) = health_handler(State(state)).await;
        assert_eq!(resp.status, "ok");
    }
}
