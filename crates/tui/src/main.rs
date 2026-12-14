//! `opencode-rs` binary entry point: parse the Clap CLI and run it.

use clap::Parser;

use opencode_tui::cli::{self, Cli};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    let code = cli::run(cli).await;
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}
