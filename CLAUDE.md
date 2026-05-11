# trusty-analyzer

Code analysis sidecar daemon, extracted from `trusty-search` (issue #40).
trusty-search owns retrieval (hybrid BM25 + vector + KG); trusty-analyzer owns
analysis (cyclomatic complexity, code smells, facts store, git blame).

## Why this split

- **Single responsibility.** Search hot path stays free of analysis cost.
- **Independent evolution.** Analysis grows new metrics without disturbing the
  search wire contract.
- **Lighter installs.** Users who only want code search don't pay for the
  analyzer's redb facts store and (future) tree-sitter/SCIP machinery.

## Architecture

```
trusty-search daemon            trusty-analyzer daemon
    ┌──────────────┐                ┌────────────────────┐
    │ /indexes/:id │  ── chunks ──▶ │ /analyze/:id/...   │
    │   /chunks    │   over HTTP    │ /facts             │
    └──────────────┘                └────────────────────┘
                                          │
                                          ▼
                                    facts.redb
                                    (~/Library/Application Support
                                     /trusty-analyzer/)
```

trusty-analyzer is a **pure consumer** of trusty-search's `GET /indexes/:id/chunks`
endpoint. It owns the facts store; trusty-search no longer does.

## HTTP API

All endpoints serve loopback only. Resolve the live port from
`~/Library/Application Support/trusty-analyzer/daemon_addr` (macOS) or
`$XDG_DATA_HOME/trusty-analyzer/daemon_addr` (Linux).

| Method | Path                                            | Description                              |
|--------|-------------------------------------------------|------------------------------------------|
| GET    | `/health`                                       | `{ status, version, uptime_secs }`       |
| GET    | `/analyze/:id/complexity_hotspots?top_n=N`      | Top-N chunks by cyclomatic complexity    |
| GET    | `/analyze/:id/smells`                           | Chunks with at least one detected smell  |
| GET    | `/analyze/:id/quality`                          | Aggregate: avg cyclomatic, %A, smells    |
| GET    | `/facts?subject=&predicate=&object=`            | Query facts (any filter optional)        |
| POST   | `/facts`                                        | Upsert a `(subject, predicate, object)`  |
| DELETE | `/facts/:id`                                    | Delete a fact by u64 id                  |

All analyze endpoints return **503** when no upstream trusty-search daemon is
detected (lockfile absent), and **502** when the upstream returns a non-2xx.
Facts endpoints return **503** when the facts store can't be opened.

## CLI

```bash
trusty-analyzer serve [--port N]    # Boot the HTTP daemon
```

## Workspace layout

```
trusty-analyzer/
├── Cargo.toml                          workspace + bin manifest
├── CLAUDE.md                           this file
├── crates/
│   ├── trusty-analyzer-core/           ComplexityMetrics, ChunkBlame, FactStore
│   ├── trusty-analyzer-service/        axum router, upstream client, chunk model
│   └── trusty-analyzer-mcp/            MCP server (stub; TODO)
└── src/main.rs                         CLI binary
```

## Dependencies

- `axum` 0.8, `tokio` (full), `serde`/`serde_json`, `anyhow`/`thiserror`,
  `tracing`, `reqwest` (rustls-tls), `redb` 2.6 (facts), `sha2` (fact_hash),
  `chrono` (blame dates), `dirs`, `fs4`
- `trusty-common` 0.1.2 from crates.io — `daemon_http_client`,
  `with_standard_middleware`, `read_daemon_addr`, `write_daemon_addr`,
  `init_tracing`

No path dependency on trusty-search. The two daemons communicate over HTTP
only.

## What was moved out of trusty-search (issue #40)

Modules:
- `trusty_search_core::facts` → `trusty_analyzer_core::facts`
- `trusty_search_core::complexity` → `trusty_analyzer_core::complexity`
- `trusty_search_core::blame` → `trusty_analyzer_core::blame`

HTTP endpoints (moved off trusty-search-service):
- `GET /indexes/:id/complexity_hotspots` → `GET /analyze/:id/complexity_hotspots`
- `GET /indexes/:id/smells`              → `GET /analyze/:id/smells`
- `GET /indexes/:id/quality`             → `GET /analyze/:id/quality`
- `GET|POST|DELETE /facts*`              → same paths on the analyzer daemon

MCP tools (moved off trusty-search-mcp):
- `complexity_hotspots`, `find_smells`, `analyze_quality` → trusty-analyzer-mcp
  (stub; full wiring is TODO)

## Installation

```bash
cargo install trusty-analyzer
```

## Open follow-ups

- Port `concept_cluster`, `ner`, and `scip_ingest` once the upstream
  `EntityType` / `EdgeKind` / `RawEntity` types are factored into a shared
  contracts crate (they currently live in `trusty-search-core::entity` which
  pulls in tree-sitter).
- Replace the in-progress `complexity` / `blame` fields on
  `trusty_search_core::CodeChunk` with optional metadata once trusty-analyzer
  owns the canonical computation. Until then trusty-search keeps populating
  them at index time so the wire format stays compatible.
- Wire up `trusty-analyzer-mcp` (stdio + HTTP/SSE) following the
  `trusty-search-mcp` blueprint.
