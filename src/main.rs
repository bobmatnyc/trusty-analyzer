//! trusty-analyzer CLI binary.
//!
//! Why: parity with `trusty-search` — a single installable command that boots
//! the analyzer daemon and exposes simple subcommands for local diagnostics.
//!
//! What: today only the `serve` subcommand is implemented (boots the HTTP
//! sidecar). `analyze`, `facts`, and `status` are reserved.
//!
//! Test: smoke-tested by `cargo build` and a manual `trusty-analyzer serve`
//! against a running trusty-search daemon. The serve handler itself is covered
//! by `trusty-analyzer-service::server::tests`.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::net::SocketAddr;

use trusty_analyzer_core::facts::FactStore;
use trusty_analyzer_service::client::TrustySearchClient;
use trusty_analyzer_service::{build_router, AnalyzerAppState};

#[derive(Parser)]
#[command(name = "trusty-analyzer")]
#[command(about = "Code analysis sidecar daemon for trusty-search", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Boot the HTTP sidecar daemon. Binds 127.0.0.1 on an auto-selected port
    /// and writes the chosen address to the trusty-analyzer port.lock.
    Serve {
        /// Optional explicit port. When omitted, the OS picks a free one.
        #[arg(long)]
        port: Option<u16>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    trusty_common::init_tracing(0);
    let cli = Cli::parse();
    match cli.command {
        Command::Serve { port } => serve(port).await,
    }
}

/// Boot the daemon: open the facts store, attempt to construct an upstream
/// client (best-effort — analysis endpoints will 503 until trusty-search is
/// running), bind to a TCP port, and run axum to completion.
async fn serve(port: Option<u16>) -> Result<()> {
    let facts = open_facts_store();
    let upstream = match TrustySearchClient::from_env() {
        Ok(c) => Some(c),
        Err(e) => {
            tracing::warn!(
                "trusty-search upstream unavailable: {e:#}; analysis endpoints will return 503"
            );
            None
        }
    };

    let state = AnalyzerAppState::new(facts, upstream);
    let router = build_router(state);

    let bind: SocketAddr = format!("127.0.0.1:{}", port.unwrap_or(0))
        .parse()
        .context("parse bind addr")?;
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("bind {bind}"))?;
    let actual = listener.local_addr().context("local_addr")?;

    // Best-effort: write the chosen address so other tools can discover us.
    if let Err(e) = trusty_common::write_daemon_addr("trusty-analyzer", &actual.to_string()) {
        tracing::warn!("could not write daemon_addr: {e:#}");
    }

    tracing::info!("trusty-analyzer listening on http://{actual}");
    eprintln!("trusty-analyzer listening on http://{actual}");

    axum::serve(listener, router).await.context("axum serve")?;
    Ok(())
}

/// Open the canonical facts store under `~/Library/Application Support/trusty-analyzer/`.
fn open_facts_store() -> Option<FactStore> {
    let dir = dirs::data_local_dir()?.join("trusty-analyzer");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!("could not create facts dir {}: {e}", dir.display());
        return None;
    }
    match FactStore::open(&dir.join("facts.redb")) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!("could not open facts store: {e:#}");
            None
        }
    }
}
