//! HTTP client for talking to the upstream trusty-search daemon.
//!
//! Why: trusty-analyzer doesn't own a chunk store — every analysis pass starts
//! by fetching pages of chunks from the running trusty-search daemon over its
//! REST API. Centralising the client (URL resolution + pagination) keeps the
//! handlers small and lets us swap transports later.
//!
//! What: `TrustySearchClient` resolves the daemon URL from
//! `~/Library/Application Support/trusty-search/daemon_addr` (or the
//! `TRUSTY_SEARCH_URL` env var override), then exposes `fetch_all_chunks` which
//! pages through `GET /indexes/:id/chunks` until exhaustion.
//!
//! Test: `tests::resolve_url_prefers_env_override` is the only unit-testable
//! path; full client behavior is exercised by service-level tests with a stub
//! axum server.

use anyhow::{anyhow, Context, Result};

use crate::chunk::{ChunksPage, UpstreamChunk};

/// Page size used by `fetch_all_chunks`. Matches the daemon's documented
/// `MAX_CHUNKS_LIMIT` so each page is one round-trip.
const PAGE_SIZE: usize = 1_000;

/// Client wrapper around `reqwest::Client` with a resolved base URL.
#[derive(Clone)]
pub struct TrustySearchClient {
    http: reqwest::Client,
    base_url: String,
}

impl TrustySearchClient {
    /// Construct a client that talks to the daemon URL produced by
    /// [`resolve_url`]. Fails if neither the lockfile nor the env override is
    /// present (in which case the analyzer should surface a 503 to the
    /// caller).
    pub fn from_env() -> Result<Self> {
        let base_url = resolve_url()?;
        let http = trusty_common::server::daemon_http_client()?;
        Ok(Self { http, base_url })
    }

    /// Explicit constructor for tests and integrators that already know the
    /// upstream URL.
    pub fn with_base_url(base_url: impl Into<String>) -> Result<Self> {
        let http = trusty_common::server::daemon_http_client()?;
        Ok(Self {
            http,
            base_url: base_url.into(),
        })
    }

    /// Page through `GET /indexes/:id/chunks` until every chunk has been
    /// retrieved. Concatenates pages in stable `(file, start_line)` order
    /// (already enforced by the upstream handler).
    pub async fn fetch_all_chunks(&self, index_id: &str) -> Result<Vec<UpstreamChunk>> {
        let mut offset = 0usize;
        let mut out: Vec<UpstreamChunk> = Vec::new();
        loop {
            let url = format!(
                "{}/indexes/{}/chunks?offset={}&limit={}",
                self.base_url, index_id, offset, PAGE_SIZE
            );
            let resp = self
                .http
                .get(&url)
                .send()
                .await
                .with_context(|| format!("GET {url}"))?;
            if !resp.status().is_success() {
                return Err(anyhow!("upstream {url} returned {}", resp.status()));
            }
            let page: ChunksPage = resp.json().await.context("decode chunks page")?;
            let page_len = page.chunks.len();
            out.extend(page.chunks);
            if page_len < PAGE_SIZE || out.len() >= page.total {
                break;
            }
            offset += PAGE_SIZE;
        }
        Ok(out)
    }
}

/// Resolve the trusty-search daemon URL. Lookup order:
/// 1. `TRUSTY_SEARCH_URL` env var (explicit override for tests/dev).
/// 2. `trusty_common::read_daemon_addr("trusty-search")` (lockfile written by
///    the daemon at startup; format is `host:port`).
pub fn resolve_url() -> Result<String> {
    if let Ok(url) = std::env::var("TRUSTY_SEARCH_URL") {
        if !url.is_empty() {
            return Ok(url);
        }
    }
    let addr = trusty_common::read_daemon_addr("trusty-search")
        .context("read trusty-search daemon_addr")?
        .ok_or_else(|| anyhow!("trusty-search daemon not running (no daemon_addr lockfile)"))?;
    Ok(format!("http://{addr}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_url_prefers_env_override() {
        // SAFETY: serial-ish env mutation. The env var is set/unset within
        // this single test; concurrent tests in the same process would see
        // the override briefly but won't corrupt their own state because
        // `resolve_url` reads at call time only.
        // Note: in production, use std::sync::Mutex for safe env access.
        unsafe {
            std::env::set_var("TRUSTY_SEARCH_URL", "http://example.test:9999");
        }
        let url = resolve_url().expect("env override resolves");
        assert_eq!(url, "http://example.test:9999");
        unsafe {
            std::env::remove_var("TRUSTY_SEARCH_URL");
        }
    }
}
