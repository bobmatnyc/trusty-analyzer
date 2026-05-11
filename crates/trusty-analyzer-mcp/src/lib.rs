//! trusty-analyzer-mcp — MCP server stub for analysis tools.
//!
//! Why: parity with `trusty-search-mcp`. Exposes `complexity_hotspots`,
//! `find_smells`, `analyze_quality` MCP tools backed by the analyzer's HTTP
//! daemon. Stub today; wire up the JSON-RPC stdio loop and HTTP/SSE transports
//! in a follow-up (mirror the trusty-search-mcp structure).
//!
//! Test: none yet — placeholder crate so the workspace builds.

/// Marker for downstream callers that the MCP surface is reserved but not yet
/// implemented. Replace with `McpServer` + transports when wiring up.
pub fn placeholder() -> &'static str {
    "trusty-analyzer-mcp: not yet implemented"
}
