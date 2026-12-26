//! `rewind acp` with a scripted model, for trying a client or the protocol's test kit without a real one:
//! `cargo run -p rw-acp --example fake_agent [data folder]`

#[path = "../tests/common/host.rs"]
mod host;

use rw_llm::scripted::Pace;
use std::path::PathBuf;
use std::sync::Arc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let usual = || std::env::temp_dir().join(format!("rewind-acp-{}", std::process::id()));
    let root = std::env::args_os().nth(1).map_or_else(usual, PathBuf::from);
    let host = host::TestHost::new(&root, Pace::Times(20.0));
    let stop = rw_core::CancellationToken::new();
    rw_acp::serve(
        Arc::new(host),
        tokio::io::stdin(),
        tokio::io::stdout(),
        stop,
    )
    .await
}
