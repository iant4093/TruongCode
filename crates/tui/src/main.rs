//! `opencode-rs` binary entry point: parse the Clap CLI and run it.

use opencode_tui::cli;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = match cli::wizard::parse() {
        Ok(Some(cli)) => cli,
        Ok(None) => return std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            return std::process::ExitCode::from(2);
        }
    };
    let code = cli::run(cli).await;
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}
