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
use trusty_analyzer_core::concept_cluster::cluster_concepts_from_contents;
use trusty_analyzer_core::facts::{FactRecord, FactStore};
use trusty_analyzer_core::ner::{extract_doc_comments, NerExtractor};
use trusty_analyzer_core::scip_ingest::{CodeEntityIndex, ScipEdge, ScipEntityRef, ScipIndex};
use trusty_contracts::EdgeKind;
use trusty_embedder::FastEmbedder;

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
    /// Lazily-initialised embedder used by `/analyze/concept-cluster`. We
    /// avoid paying the fastembed model-load cost at boot for daemons that
    /// never hit the concept endpoint; the first call eats the load, all
    /// subsequent calls share the warm model.
    embedder: Arc<tokio::sync::OnceCell<Arc<FastEmbedder>>>,
}

impl AnalyzerAppState {
    pub fn new(facts: Option<FactStore>, upstream: Option<TrustySearchClient>) -> Self {
        Self {
            facts,
            upstream,
            started_at: Instant::now(),
            embedder: Arc::new(tokio::sync::OnceCell::new()),
        }
    }

    /// Return a shared embedder handle, initialising on first call. Errors
    /// from `FastEmbedder::new` are surfaced; subsequent callers see them as a
    /// 503 (initialisation failed) until the daemon restarts.
    async fn embedder(&self) -> Result<Arc<FastEmbedder>, StatusCode> {
        self.embedder
            .get_or_try_init(|| async {
                let e = FastEmbedder::new().await.map_err(|err| {
                    tracing::warn!("failed to init FastEmbedder: {err:#}");
                    StatusCode::SERVICE_UNAVAILABLE
                })?;
                Ok(Arc::new(e))
            })
            .await
            .cloned()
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
        .route(
            "/analyze/concept-cluster",
            axum::routing::post(concept_cluster_handler),
        )
        .route("/analyze/ner", axum::routing::post(ner_handler))
        .route(
            "/analyze/scip-ingest",
            axum::routing::post(scip_ingest_handler),
        )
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

// ---- Analyze endpoints (concept-cluster, NER, SCIP ingest) ----

/// Why: cluster doc-comment themes for a set of file contents without coupling
/// to the search daemon's chunker. Callers pass raw `&str` contents.
/// What: lazily initialises a `FastEmbedder`, then runs `cluster_concepts_from_contents`.
/// Returns 503 if the embedder cannot be initialised (e.g. model download fails).
/// Test: `tests::concept_cluster_handler_responds` smoke-tests the handler
/// shape with an empty contents list (which short-circuits before embedding).
#[derive(Deserialize)]
pub struct ConceptClusterRequest {
    /// Raw chunk source contents. Doc comments (`///` lines) are extracted
    /// from each before clustering.
    pub contents: Vec<String>,
    /// Anchor filename used in emitted entity ids. Defaults to `"unknown"`.
    #[serde(default)]
    pub file: Option<String>,
}

async fn concept_cluster_handler(
    State(state): State<Arc<AnalyzerAppState>>,
    Json(req): Json<ConceptClusterRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let file = req.file.as_deref().unwrap_or("unknown");
    // Cheap short-circuit: when there are no contents, return an empty list
    // without paying the embedder init cost.
    if req.contents.is_empty() {
        return Ok(Json(serde_json::json!({ "clusters": Vec::<()>::new() })));
    }
    let embedder = state.embedder().await?;
    let refs: Vec<&str> = req.contents.iter().map(|s| s.as_str()).collect();
    let clusters = cluster_concepts_from_contents(&refs, embedder.as_ref(), file).await;
    Ok(Json(serde_json::json!({ "clusters": clusters })))
}

/// Why: surface natural-language phrases from doc comments via an optional
/// ONNX NER model. Stays inert (returns empty) unless built with `--features ner`
/// AND the model file is present at `~/.trusty-analyzer/models/ner.onnx`.
/// What: builds a `NerExtractor`, optionally pre-extracts `///`/`//!` doc
/// comments from `text` (when `extract_doc_comments_first` is true), and
/// returns whatever entities the extractor produces.
/// Test: `tests::ner_handler_responds` confirms the disabled path returns
/// an empty entity list without erroring.
#[derive(Deserialize)]
pub struct NerRequest {
    /// Text to run NER over. When `extract_doc_comments_first` is true, this
    /// is treated as raw source and `///` / `//!` lines are pulled out first.
    pub text: String,
    /// Anchor filename for the emitted entities.
    #[serde(default)]
    pub file: Option<String>,
    /// When `true`, pre-process `text` through `extract_doc_comments` before
    /// running NER. Default `false` — callers usually pre-extract themselves.
    #[serde(default)]
    pub extract_doc_comments_first: bool,
}

async fn ner_handler(
    State(_state): State<Arc<AnalyzerAppState>>,
    Json(req): Json<NerRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let file = req.file.as_deref().unwrap_or("unknown");
    let extractor = NerExtractor::try_load();
    let doc_text = if req.extract_doc_comments_first {
        extract_doc_comments(&req.text)
    } else {
        req.text
    };
    let entities = extractor.extract(&doc_text, file);
    Ok(Json(serde_json::json!({
        "enabled": extractor.is_enabled(),
        "entities": entities,
    })))
}

/// Why: accept SCIP-derived entity references/edges from CI pipelines and
/// emit the materialised `RawEntity` / edge representation the analyzer's KG
/// layer consumes. Keeps the parsing concern (SCIP protobuf decode) out of
/// the daemon — callers do the decode and POST the resolved refs.
/// What: builds a `ScipIndex` via `from_refs` and returns its entities and
/// edges as JSON.
/// Test: `tests::scip_ingest_handler_responds` exercises the round-trip with
/// a single ref + edge.
#[derive(Deserialize)]
pub struct ScipIngestRequest {
    #[serde(default)]
    pub refs: Vec<ScipEntityRef>,
    #[serde(default)]
    pub edges: Vec<ScipEdge>,
}

#[derive(Serialize)]
struct ScipEdgeOut {
    from: String,
    kind: EdgeKind,
    to: String,
}

async fn scip_ingest_handler(
    State(_state): State<Arc<AnalyzerAppState>>,
    Json(req): Json<ScipIngestRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let idx = ScipIndex::from_refs(req.refs, req.edges);
    let edges: Vec<ScipEdgeOut> = idx
        .edges()
        .iter()
        .map(|(from, kind, to)| ScipEdgeOut {
            from: from.clone(),
            kind: kind.clone(),
            to: to.clone(),
        })
        .collect();
    Ok(Json(serde_json::json!({
        "entities": idx.entities(),
        "edges": edges,
    })))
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

    #[tokio::test]
    async fn concept_cluster_handler_responds_to_empty_input() {
        // Empty contents short-circuits before the embedder is initialised,
        // so this test runs cleanly without a fastembed model download.
        let state = Arc::new(AnalyzerAppState::new(None, None));
        let req = ConceptClusterRequest {
            contents: vec![],
            file: Some("x.rs".into()),
        };
        let Json(resp) = concept_cluster_handler(State(state), Json(req))
            .await
            .expect("handler must not error on empty input");
        assert_eq!(resp["clusters"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn ner_handler_responds_with_disabled_extractor() {
        // No ner.onnx in the test env → extractor is disabled and the handler
        // returns an empty entity list with `enabled: false`.
        let state = Arc::new(AnalyzerAppState::new(None, None));
        let req = NerRequest {
            text: "/// async runtime hint\nfn f() {}".into(),
            file: Some("x.rs".into()),
            extract_doc_comments_first: true,
        };
        let Json(resp) = ner_handler(State(state), Json(req))
            .await
            .expect("handler must not error");
        assert_eq!(resp["enabled"], serde_json::json!(false));
        assert_eq!(resp["entities"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn scip_ingest_handler_responds() {
        let state = Arc::new(AnalyzerAppState::new(None, None));
        let req = ScipIngestRequest {
            refs: vec![ScipEntityRef {
                symbol: "rust-analyzer cargo foo/Bar#".into(),
                display_name: "Bar".into(),
                file: "src/bar.rs".into(),
                start_line: 10,
                end_line: 20,
                is_definition: true,
            }],
            edges: vec![ScipEdge {
                from_symbol: "rust-analyzer cargo foo/A#".into(),
                to_symbol: "rust-analyzer cargo foo/Bar#".into(),
                kind: EdgeKind::UsesType,
            }],
        };
        let Json(resp) = scip_ingest_handler(State(state), Json(req))
            .await
            .expect("handler must not error");
        assert_eq!(resp["entities"].as_array().unwrap().len(), 1);
        assert_eq!(resp["edges"].as_array().unwrap().len(), 1);
    }
}
