[![Crates.io](https://img.shields.io/crates/v/trusty-analyzer.svg)](https://crates.io/crates/trusty-analyzer)
[![CI](https://github.com/bobmatnyc/trusty-analyzer/actions/workflows/ci.yml/badge.svg)](https://github.com/bobmatnyc/trusty-analyzer/actions/workflows/ci.yml)

# trusty-analyzer

Code analysis sidecar daemon for [trusty-search](https://github.com/bobmatnyc/trusty-search).
trusty-search owns retrieval (hybrid BM25 + vector + KG); trusty-analyzer owns
analysis (cyclomatic complexity, code smells, facts store, git blame).

## Install

```bash
cargo install trusty-analyzer
```

## Usage

```bash
trusty-analyzer serve [--port N]    # Boot the HTTP daemon
```

## Architecture

trusty-analyzer is a **pure consumer** of trusty-search's `GET /indexes/:id/chunks`
endpoint. It owns the facts store; trusty-search no longer does.

```
trusty-search daemon            trusty-analyzer daemon
    ┌──────────────┐                ┌────────────────────┐
    │ /indexes/:id │  ── chunks ──▶ │ /analyze/:id/...   │
    │   /chunks    │   over HTTP    │ /facts             │
    └──────────────┘                └────────────────────┘
                                          │
                                          ▼
                                    facts.redb
```

## HTTP API

| Method | Path                                          | Description                           |
|--------|-----------------------------------------------|---------------------------------------|
| GET    | `/health`                                     | `{ status, version, uptime_secs }`    |
| GET    | `/analyze/:id/complexity_hotspots?top_n=N`    | Top-N chunks by cyclomatic complexity |
| GET    | `/analyze/:id/smells`                         | Chunks with at least one smell        |
| GET    | `/analyze/:id/quality`                        | Aggregate: avg cyclomatic, %A, smells |
| GET    | `/facts?subject=&predicate=&object=`          | Query facts (any filter optional)     |
| POST   | `/facts`                                      | Upsert a `(subject, predicate, object)` |
| DELETE | `/facts/:id`                                  | Delete a fact by u64 id               |

## License

MIT
