//! Clap command-line interface for the `opencode-rs` binary.
//!
//! Surface (T2.E1):
//!
//! ```text
//! opencode-rs [tui]                               # `tui` is the default with no subcommand
//! opencode-rs run "<prompt>" [--model <id>] [--mode <build|plan>] [--yes] [--json]
//! opencode-rs sessions [--json]
//! opencode-rs undo [--session <uuid>]
//! opencode-rs models
//! opencode-rs auth set <provider>
//! ```
//!
//! `run` drives the shared [`crate::runtime::Runtime`] and prints the
//! turn's [`AgentEvent`] stream: with `--json` exactly one compact JSON object
//! per line on stdout (and nothing else), otherwise streamed text deltas,
//! concise tool progress on stderr and a final summary on stdout. Errors are
//! always written to stderr. Tracing logs go to
//! `${XDG_STATE_HOME:-~/.local/state}/opencode-rs/debug.log`, never stdout.
//!
//! Exit codes for `run`: `0` success (`Completed` / `MaxSteps`), `1` runtime /
//! provider / config / auth errors, `2` any permission denial, `130`
//! cancelled by Ctrl+C.
//!
//! # Environment
//!
//! All state is resolved through [`opencode_integrations::config::ConfigPaths`]
//! (`XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME` on Unix;
//! `APPDATA`/`LOCALAPPDATA`/`USERPROFILE` on Windows). Setting
//! `OPENCODE_RS_MODELS` to a `models.toml` path overrides the bundled model
//! catalog (used by tests to point providers at a loopback mock server).

use std::io::{self, BufRead, IsTerminal, Write};
use std::sync::Arc;

use clap::{Args, Parser, Subcommand, ValueEnum};
use tokio::sync::broadcast;
use tokio::sync::Notify;
use uuid::Uuid;

use opencode_core::agent::TurnOutcome;
use opencode_core::event::{AgentEvent, TurnStopReason};
use opencode_core::mode::AgentMode;
use opencode_core::model::ModelCatalog;
use opencode_core::permission::engine::PermissionMode;
use opencode_integrations::config::{
    catalog_for, load_config, ConfigError, ConfigPaths, MissingApiKey,
};
use opencode_integrations::mcp::McpServerOutcome;
use opencode_storage::repository::{SessionRecord, SqliteRepository, StorageError};

use crate::runtime::{
    self, Runtime, RuntimeError, RuntimeOptions, EXIT_ERROR, EXIT_PERMISSION_DENIED, EXIT_SUCCESS,
};
use crate::tui::{self, TuiError, TuiOptions};

/// Binary name used by Clap help/version output.
pub const BIN_NAME: &str = "opencode-rs";

/// Top-level Clap command. `command` is `None` for a bare `opencode-rs`
/// invocation, which runs the default [`Command::Tui`].
#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(
    name = BIN_NAME,
    version,
    about = "Local AI coding agent: headless runner and terminal UI",
    long_about = "opencode-rs is a native local AI coding agent.\n\nRun a single prompt with `opencode-rs run \"<prompt>\"`, inspect sessions, undo snapshots, list models or store provider API keys. With no subcommand the interactive TUI is started."
)]
pub struct Cli {
    /// Subcommand to run (defaults to `tui`).
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Available subcommands.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Command {
    /// Launch the interactive terminal UI (default when no subcommand is given).
    Tui,
    /// Run one prompt headlessly and exit with a status code.
    Run(RunArgs),
    /// List persisted sessions, most recently updated first.
    Sessions(SessionsArgs),
    /// Restore the latest workspace snapshot.
    Undo(UndoArgs),
    /// List models from the model catalog.
    Models,
    /// Manage provider credentials.
    Auth(AuthArgs),
}

/// `opencode-rs run "<prompt>" [--model <id>] [--mode <build|plan>] [--yes] [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct RunArgs {
    /// Prompt to send to the agent in a new session.
    pub prompt: String,
    /// Model catalog id to use instead of the configured mode model.
    #[arg(long, value_name = "ID")]
    pub model: Option<String>,
    /// Agent mode: `build` (default) or `plan` (read-only).
    #[arg(long, value_enum, default_value_t = CliMode::Build)]
    pub mode: CliMode,
    /// Auto-approve `ask` permission requests (explicit `deny` rules still win).
    #[arg(long)]
    pub yes: bool,
    /// Emit exactly one `AgentEvent` JSON object per line on stdout.
    #[arg(long)]
    pub json: bool,
}

/// `opencode-rs sessions [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct SessionsArgs {
    /// Emit the session list as a JSON array.
    #[arg(long)]
    pub json: bool,
}

/// `opencode-rs undo [--session <uuid>]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct UndoArgs {
    /// Session whose latest snapshot should be restored (default: most
    /// recently updated session that has a snapshot).
    #[arg(long, value_name = "UUID")]
    pub session: Option<Uuid>,
}

/// `opencode-rs auth <command>`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct AuthArgs {
    /// Auth action to perform.
    #[command(subcommand)]
    pub command: AuthCommand,
}

/// `opencode-rs auth set <provider>`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum AuthCommand {
    /// Store a provider API key in `auth.toml` (read from stdin, never echoed).
    Set {
        /// Provider id from the model catalog (for example `anthropic`).
        provider: String,
    },
}

/// CLI spelling of the runnable agent modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliMode {
    /// Full tool access; mutating tools require permission.
    Build,
    /// Read-only planning mode.
    Plan,
}

impl CliMode {
    /// Map to the core [`AgentMode`].
    pub const fn as_agent_mode(self) -> AgentMode {
        match self {
            CliMode::Build => AgentMode::Build,
            CliMode::Plan => AgentMode::Plan,
        }
    }
}

impl std::fmt::Display for CliMode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            CliMode::Build => "build",
            CliMode::Plan => "plan",
        })
    }
}

/// Errors returned by CLI subcommands (all map to exit code `1`; a permission
/// denial is a successful turn mapped through
/// [`runtime::exit_code_for`], not an error).
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    /// Shared runtime failure.
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
    /// Configuration or model catalog failure for `models` / `auth`.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// SQLite failure for `sessions` / `undo`.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// TUI seam failure.
    #[error(transparent)]
    Tui(#[from] TuiError),
    /// JSON serialization failure.
    #[error("failed to serialize output: {0}")]
    Json(#[from] serde_json::Error),
    /// Terminal I/O failure.
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
    /// Actionable, user-facing error message.
    #[error("{0}")]
    Message(String),
}

/// Run the parsed CLI, printing errors to stderr, and return the process exit code.
pub async fn run(cli: Cli) -> i32 {
    init_logging();
    let command = cli.command.unwrap_or(Command::Tui);
    match dispatch(command).await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error}");
            if let CliError::Runtime(RuntimeError::Config(ConfigError::MissingApiKey(missing))) =
                &error
            {
                print_missing_key_hint(missing);
            }
            EXIT_ERROR
        }
    }
}

async fn dispatch(command: Command) -> Result<i32, CliError> {
    match command {
        Command::Tui => tui_command().await,
        Command::Run(args) => run_command(args).await,
        Command::Sessions(args) => sessions_command(args).await,
        Command::Undo(args) => undo_command(args).await,
        Command::Models => models_command().await,
        Command::Auth(args) => auth_command(args).await,
    }
}

// ---------------------------------------------------------------------------
// Logging (file-only; never stdout)
// ---------------------------------------------------------------------------

/// Install the file-only tracing subscriber at
/// `${XDG_STATE_HOME:-~/.local/state}/opencode-rs/debug.log`.
///
/// Best effort: if the state directory cannot be created or the log file cannot
/// be opened, logging stays disabled rather than failing the command. Logs are
/// never written to stdout (or stderr).
fn init_logging() {
    let Some(state_root) = opencode_storage::snapshots::default_state_root() else {
        return;
    };
    let log_path = state_root.join("opencode-rs").join("debug.log");
    if let Some(parent) = log_path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    else {
        return;
    };
    let filter = tracing_subscriber::EnvFilter::try_from_env("OPENCODE_RS_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_writer(file)
        .with_ansi(false)
        .with_env_filter(filter)
        .try_init();
}

fn print_missing_key_hint(missing: &MissingApiKey) {
    eprintln!(
        "hint: export {}=<key> or run `opencode-rs auth set {}`",
        missing.env_var, missing.provider_id
    );
}

// ---------------------------------------------------------------------------
// `tui`
// ---------------------------------------------------------------------------

async fn tui_command() -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let options = TuiOptions::new(workspace_root);
    let code = tui::run_tui(options).await?;
    Ok(code)
}

// ---------------------------------------------------------------------------
// `run`
// ---------------------------------------------------------------------------

async fn run_command(args: RunArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let permission_mode = if args.yes {
        PermissionMode::AutoApprove
    } else {
        PermissionMode::NonInteractive
    };
    let mut options = RuntimeOptions::new(workspace_root)
        .with_mode(args.mode.as_agent_mode())
        .with_permission_mode(permission_mode);
    if let Some(model) = &args.model {
        options = options.with_model(model.clone());
    }

    let runtime = Runtime::build(options).await?;
    for outcome in &runtime.mcp_outcomes {
        if let McpServerOutcome::Failed { name, error } = outcome {
            eprintln!("warning: MCP server `{name}` was skipped: {error}");
        }
    }

    let result = execute_run(&runtime, &args.prompt, args.json, args.yes).await;
    // T81: a one-shot `run` exits after its turn; stop any background shell the
    // turn left running so no process group outlives the CLI invocation.
    runtime.shutdown_background_shells().await;
    runtime.shutdown().await;
    result
}

/// Run one turn, render its events, and return the exit code.
async fn execute_run(
    runtime: &Runtime,
    prompt: &str,
    json: bool,
    auto_approve: bool,
) -> Result<i32, CliError> {
    let mut receiver = runtime.events.subscribe();
    let session = runtime.create_session()?;
    let runner = runtime.runner_for(&session);
    let ctrl_c = runtime::spawn_ctrl_c_canceller(&runner);

    let turn_done = Arc::new(Notify::new());
    let mut renderer = EventRenderer::new(json);
    let printer = render_events(
        &mut receiver,
        &mut renderer,
        Arc::clone(&turn_done),
        session.id,
    );
    let turn = async {
        let result = runner.run_turn(prompt).await;
        turn_done.notify_one();
        result
    };
    let (turn_result, print_result) = tokio::join!(turn, printer);
    ctrl_c.abort();
    print_result?;

    let outcome = match turn_result {
        Ok(outcome) => outcome,
        Err(error) => return Err(RuntimeError::from(error).into()),
    };

    let denied = runtime.permission_tracker.is_denied();
    let code = runtime::exit_code_for(&outcome, denied);
    renderer.finish(&outcome, denied)?;
    if code == EXIT_PERMISSION_DENIED {
        if auto_approve {
            eprintln!("error: permission denied: an explicit \"deny\" rule blocked a tool action");
        } else {
            eprintln!(
                "error: permission denied; re-run with --yes to auto-approve \"ask\" rules (explicit \"deny\" rules still apply)"
            );
        }
    }
    Ok(code)
}

/// Render every event of the turn to stdout/stderr until `TurnFinished` (or
/// until the turn future completes and the bus is drained).
async fn render_events(
    receiver: &mut broadcast::Receiver<AgentEvent>,
    renderer: &mut EventRenderer,
    turn_done: Arc<Notify>,
    parent_session_id: Uuid,
) -> io::Result<()> {
    // One pinned `Notified` future for the whole loop: a `notify_one` that
    // races with an event is never lost by dropping a freshly created waiter.
    let notified = turn_done.notified();
    tokio::pin!(notified);
    'events: loop {
        tokio::select! {
            biased;
            received = receiver.recv() => {
                match received {
                    Ok(event) => {
                        renderer.handle(&event)?;
                        // A General/Explore subagent emits its own TurnFinished
                        // on the shared event bus. Only the parent session's
                        // finish ends the headless render loop — child finishes
                        // must not truncate the parent's tool result/final text.
                        if matches!(
                            event,
                            AgentEvent::TurnFinished { session_id, .. } if session_id == parent_session_id
                        ) {
                            break 'events;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        eprintln!("warning: event stream lagged; {skipped} events were dropped");
                    }
                    Err(broadcast::error::RecvError::Closed) => break 'events,
                }
            }
            _ = notified.as_mut() => {
                // The turn future finished: drain whatever is still buffered.
                loop {
                    match receiver.try_recv() {
                        Ok(event) => {
                            renderer.handle(&event)?;
                            if matches!(event, AgentEvent::TurnFinished { .. }) {
                                break 'events;
                            }
                        }
                        Err(broadcast::error::TryRecvError::Lagged(skipped)) => {
                            eprintln!("warning: event stream lagged; {skipped} events were dropped");
                        }
                        Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed) => {
                            break 'events;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Renders `AgentEvent`s as either NDJSON (`--json`) or a human-readable stream.
struct EventRenderer {
    json: bool,
    streamed_text: bool,
    text_ends_with_newline: bool,
    input_tokens: u32,
    output_tokens: u32,
    cost_usd: f64,
}

impl EventRenderer {
    fn new(json: bool) -> Self {
        Self {
            json,
            streamed_text: false,
            text_ends_with_newline: false,
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0,
        }
    }

    fn handle(&mut self, event: &AgentEvent) -> io::Result<()> {
        if self.json {
            // Exactly one compact JSON object per line; nothing else on stdout.
            let line = serde_json::to_string(event)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            let mut stdout = io::stdout().lock();
            stdout.write_all(line.as_bytes())?;
            stdout.write_all(b"\n")?;
            stdout.flush()
        } else {
            self.render_human(event)
        }
    }

    fn render_human(&mut self, event: &AgentEvent) -> io::Result<()> {
        match event {
            AgentEvent::SessionCreated {
                session_id,
                mode,
                model_id,
                ..
            } => {
                eprintln!("session {session_id} ({mode}, {model_id})");
            }
            AgentEvent::TextDelta { delta, .. } => {
                let mut stdout = io::stdout().lock();
                stdout.write_all(delta.as_bytes())?;
                stdout.flush()?;
                self.streamed_text = true;
                self.text_ends_with_newline = delta.ends_with('\n');
            }
            AgentEvent::ToolCallStarted {
                name, arguments, ..
            } => {
                eprintln!("tool {name} {arguments}");
            }
            AgentEvent::ToolCallCompleted {
                name,
                is_error,
                output,
                ..
            } => {
                if *is_error {
                    let first = output.lines().next().unwrap_or_default();
                    eprintln!("tool {name} failed: {}", truncate_chars(first.trim(), 200));
                } else {
                    eprintln!("tool {name} ok");
                }
            }
            AgentEvent::StepFinished {
                usage, cost_usd, ..
            } => {
                self.input_tokens = self.input_tokens.saturating_add(usage.input_tokens);
                self.output_tokens = self.output_tokens.saturating_add(usage.output_tokens);
                self.cost_usd += *cost_usd;
            }
            // Fatal errors are returned from `run_turn` and printed by `run`;
            // only non-fatal warnings are rendered from the event stream here.
            AgentEvent::Error {
                message,
                fatal: false,
                ..
            } => {
                eprintln!("warning: {message}");
            }
            _ => {}
        }
        Ok(())
    }

    /// Finish the human-readable output: trailing newline plus a final summary.
    /// No-op in `--json` mode (stdout stays pure event JSON lines).
    fn finish(&mut self, outcome: &TurnOutcome, denied: bool) -> io::Result<()> {
        if self.json {
            return Ok(());
        }
        let mut stdout = io::stdout().lock();
        if self.streamed_text && !self.text_ends_with_newline {
            stdout.write_all(b"\n")?;
        }
        if self.streamed_text {
            stdout.write_all(b"\n")?;
        }
        let reason = stop_reason_label(outcome.reason);
        let permission = if denied { " | permission denied" } else { "" };
        writeln!(
            stdout,
            "session {} | {reason} | {} steps | {} in / {} out tokens | ${:.6}{permission}",
            outcome.session_id, outcome.steps, self.input_tokens, self.output_tokens, self.cost_usd
        )?;
        stdout.flush()
    }
}

fn stop_reason_label(reason: TurnStopReason) -> &'static str {
    match reason {
        TurnStopReason::Completed => "completed",
        TurnStopReason::MaxSteps => "max_steps",
        TurnStopReason::Cancelled => "cancelled",
        TurnStopReason::Error => "error",
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut truncated: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        truncated.push_str("...");
    }
    truncated
}

// ---------------------------------------------------------------------------
// `sessions`
// ---------------------------------------------------------------------------

async fn sessions_command(args: SessionsArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    let repository = SqliteRepository::open(runtime::database_path(&paths))?;
    let sessions = repository.list_sessions()?;
    if args.json {
        println!("{}", serde_json::to_string(&sessions)?);
        return Ok(EXIT_SUCCESS);
    }
    if sessions.is_empty() {
        println!("No sessions yet. Run `opencode-rs run \"<prompt>\"` to create one.");
        return Ok(EXIT_SUCCESS);
    }
    print!("{}", format_sessions_table(&sessions));
    io::stdout().flush()?;
    Ok(EXIT_SUCCESS)
}

fn format_sessions_table(sessions: &[SessionRecord]) -> String {
    let headers = ["ID", "MODE", "MODEL", "UPDATED", "TITLE"];
    let rows: Vec<Vec<String>> = sessions
        .iter()
        .map(|session| {
            vec![
                short_id(session.id),
                session.mode.as_str().to_owned(),
                session.model_id.clone(),
                format_utc_millis(session.updated_at),
                if session.title.trim().is_empty() {
                    "(untitled)".to_owned()
                } else {
                    session.title.clone()
                },
            ]
        })
        .collect();
    render_table(&headers, &rows)
}

fn short_id(id: Uuid) -> String {
    id.to_string().chars().take(8).collect()
}

/// Format Unix epoch milliseconds as `YYYY-MM-DD HH:MM:SSZ` (UTC).
fn format_utc_millis(millis: i64) -> String {
    let seconds = millis.div_euclid(1_000);
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days algorithm (1970-01-01 is day 0).
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}Z")
}

// ---------------------------------------------------------------------------
// `undo`
// ---------------------------------------------------------------------------

async fn undo_command(args: UndoArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let report = runtime::undo(&workspace_root, args.session).await?;
    println!(
        "Restored snapshot {} for session {}:",
        short_id(report.snapshot.id),
        short_id(report.session_id)
    );
    if report.restored_files.is_empty() {
        println!("  (the snapshot recorded no files)");
    } else {
        for file in &report.restored_files {
            println!("  {file}");
        }
    }
    Ok(EXIT_SUCCESS)
}

// ---------------------------------------------------------------------------
// `models`
// ---------------------------------------------------------------------------

async fn models_command() -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    let catalog = catalog_for(&paths)?;
    let config = load_config(&paths)?;
    let default_model = config.model_id_for_mode(AgentMode::Build);
    print!("{}", format_models_table(&catalog, default_model));
    io::stdout().flush()?;
    Ok(EXIT_SUCCESS)
}

fn format_models_table(catalog: &ModelCatalog, default_model: Option<&str>) -> String {
    if catalog.models.is_empty() {
        return String::from("No models found in the model catalog.\n");
    }
    let headers = [
        "DEFAULT",
        "MODEL",
        "PROVIDER",
        "CONTEXT",
        "OUTPUT",
        "THINKING",
        "CACHING",
        "INPUT $/MTOK",
        "OUTPUT $/MTOK",
    ];
    let rows: Vec<Vec<String>> = catalog
        .models
        .iter()
        .map(|model| {
            vec![
                if default_model == Some(model.id.as_str()) {
                    "*".to_owned()
                } else {
                    String::new()
                },
                model.id.clone(),
                model.provider.clone(),
                model.context_window.to_string(),
                model.max_output.to_string(),
                yes_no(model.supports_thinking).to_owned(),
                yes_no(model.supports_caching).to_owned(),
                format!("{:.2}", model.input_cost_per_mtok),
                format!("{:.2}", model.output_cost_per_mtok),
            ]
        })
        .collect();
    let mut output = render_table(&headers, &rows);
    match default_model {
        Some(model) => output.push_str(&format!("\nDefault for build mode: {model}\n")),
        None => output.push_str("\nNo default model configured.\n"),
    }
    output
}

fn yes_no(flag: bool) -> &'static str {
    if flag {
        "yes"
    } else {
        "no"
    }
}

/// Render a left-aligned plain-text table. Columns are separated by at least
/// two spaces; the last column is not padded.
fn render_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let column_count = headers.len();
    let mut widths: Vec<usize> = headers
        .iter()
        .map(|header| header.chars().count())
        .collect();
    for row in rows {
        for (index, cell) in row.iter().enumerate().take(column_count) {
            widths[index] = widths[index].max(cell.chars().count());
        }
    }
    let mut output = String::new();
    let header_cells: Vec<&str> = headers.to_vec();
    output.push_str(&format_row(&header_cells, &widths));
    output.push('\n');
    for row in rows {
        let cells: Vec<&str> = row.iter().map(String::as_str).collect();
        output.push_str(&format_row(&cells, &widths));
        output.push('\n');
    }
    output
}

fn format_row(cells: &[&str], widths: &[usize]) -> String {
    let mut line = String::new();
    let last = cells.len().saturating_sub(1);
    for (index, cell) in cells.iter().enumerate() {
        line.push_str(cell);
        if index != last {
            let padding = widths
                .get(index)
                .copied()
                .unwrap_or_default()
                .saturating_sub(cell.chars().count())
                + 2;
            for _ in 0..padding {
                line.push(' ');
            }
        }
    }
    line
}

// ---------------------------------------------------------------------------
// `auth set`
// ---------------------------------------------------------------------------

async fn auth_command(args: AuthArgs) -> Result<i32, CliError> {
    match args.command {
        AuthCommand::Set { provider } => auth_set(&provider).await,
    }
}

async fn auth_set(provider: &str) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths: ConfigPaths = runtime::config_paths(&workspace_root)?;
    let catalog = catalog_for(&paths)?;
    if catalog.provider(provider).is_none() {
        let mut available: Vec<&str> = catalog
            .providers
            .iter()
            .map(|spec| spec.id.as_str())
            .collect();
        available.sort_unstable();
        let available = if available.is_empty() {
            "none".to_owned()
        } else {
            available.join(", ")
        };
        return Err(CliError::Message(format!(
            "unknown provider `{provider}`: not present in the model catalog (available: {available})"
        )));
    }

    let stdin = io::stdin();
    let interactive = stdin.is_terminal();
    if interactive {
        eprint!("API key for provider `{provider}`: ");
        io::stderr().flush()?;
    }
    let raw = if interactive {
        let key = read_secret_line()?;
        eprintln!();
        key
    } else {
        let mut line = String::new();
        stdin.lock().read_line(&mut line)?;
        line
    };
    let key = raw.trim();
    if key.is_empty() {
        return Err(CliError::Message(format!(
            "no API key provided for provider `{provider}`: input was empty"
        )));
    }

    let auth_store = paths.auth_store();
    auth_store.save_api_key(provider, key)?;
    // Never print the key itself: only where it was stored.
    println!(
        "Saved API key for provider `{provider}` to {}",
        auth_store.path().display()
    );
    Ok(EXIT_SUCCESS)
}

/// Read one line from an interactive terminal with echo disabled (raw mode),
/// so the API key is never echoed to the screen. Restores cooked mode on drop.
fn read_secret_line() -> io::Result<String> {
    use crossterm::event::{read, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
    use crossterm::terminal::{disable_raw_mode, enable_raw_mode};

    struct RawModeGuard;
    impl Drop for RawModeGuard {
        fn drop(&mut self) {
            let _ = disable_raw_mode();
        }
    }

    enable_raw_mode()?;
    let _guard = RawModeGuard;
    let mut value = String::new();
    loop {
        match read()? {
            Event::Key(KeyEvent {
                code: KeyCode::Enter,
                kind: KeyEventKind::Press | KeyEventKind::Repeat,
                ..
            }) => break,
            Event::Key(KeyEvent {
                code: KeyCode::Char(character),
                kind: KeyEventKind::Press | KeyEventKind::Repeat,
                modifiers,
                ..
            }) => {
                if modifiers.contains(KeyModifiers::CONTROL) {
                    if character == 'c' || character == 'd' {
                        return Err(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "API key input cancelled",
                        ));
                    }
                } else {
                    value.push(character);
                }
            }
            Event::Key(KeyEvent {
                code: KeyCode::Backspace,
                kind: KeyEventKind::Press | KeyEventKind::Repeat,
                ..
            }) => {
                value.pop();
            }
            Event::Key(KeyEvent {
                code: KeyCode::Esc, ..
            }) => {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "API key input cancelled",
                ));
            }
            _ => {}
        }
    }
    Ok(value)
}
