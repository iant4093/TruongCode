//! `opencode-rs` binary entry point: parse the Clap CLI and run it.

use opencode_tui::{cli, tui::terminal};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let code = match terminal::command_status(command()).await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            return std::process::ExitCode::from(2);
        }
    };
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}

async fn command() -> Result<i32, &'static str> {
    Ok(match cli::wizard::parse()? {
        Some(cli) => cli::run(cli).await,
        None => 0,
    })
}
