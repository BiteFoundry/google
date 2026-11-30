//! `gdocs` binary entry point.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    gdocs_cli::run().await
}
