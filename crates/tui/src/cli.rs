//! Clap command-line interface for the `opencode-rs` binary.
//!
//! Surface (T2.E1):
//!
//! ```text
//! opencode-rs [tui]                               # `tui` is the default with no subcommand
//! opencode-rs run "<prompt>" [--continue|-c | --session <uuid>]
//!                 [--agent <name>] [--model <id>] [--mode <build|plan>] [--yes] [--json]
//! opencode-rs sessions [--json] [--search <query>] [--limit <n>]
//! opencode-rs undo [--session <uuid>] [--json]
//! opencode-rs redo [--session <uuid>] [--json]
//! opencode-rs export [session] [-o <file>] [--json]
//! opencode-rs import <file> [--json]
//! opencode-rs review [session] [--source session|uncommitted|branch] [--base <ref>] [--json]
//! opencode-rs mcp list [--json]
//! opencode-rs mcp auth <server> [--no-browser] [--timeout <seconds>]
//! opencode-rs mcp logout <server>
//! opencode-rs agents list [--json]
//! opencode-rs commands list [--json]
//! opencode-rs doctor [--json]
//! opencode-rs models [--json]
//! opencode-rs auth set <provider>
//! opencode-rs auth list [--json]
//! opencode-rs auth remove <provider>
//! ```
//!
//! `run` drives the shared [`crate::runtime::Runtime`] and prints the
//! turn's [`AgentEvent`] stream: with `--json` exactly one compact JSON object
//! per line on stdout (and nothing else), otherwise streamed text deltas,
//! concise tool progress on stderr and a final summary on stdout. Errors are
//! always written to stderr. Tracing logs go to
//! `${XDG_STATE_HOME:-~/.local/state}/opencode-rs/debug.log`, never stdout.
//!
//! T93 adds terminal continuation and credential management: `run --continue`
//! (most recently updated top-level session in the current workspace) or
//! `run --session <uuid>` (a specific persisted session of this workspace)
//! loads the stored history through the same runtime/runner path as a fresh
//! run, appends the new user prompt, runs the turn, and touches the session's
//! `updated_at`; `--agent <name>` selects a loaded custom primary agent for
//! the turn (persisted in the `session_agents` sidecar like the desktop) and
//! `--model`/`--mode` override the session's recorded model/mode. `mcp auth`
//! runs the real T67 authorization-code + PKCE OAuth flow from the terminal
//! (`--no-browser` prints the URL instead of opening the system browser) and
//! `mcp logout` revokes best-effort then deletes the local tokens. `auth
//! list`/`auth remove` inspect and manage stored provider keys without ever
//! printing key material.
//!
//! Exit codes for `run`: `0` success (`Completed` / `MaxSteps`), `1` runtime /
//! provider / config / auth errors, `2` any permission denial, `130`
//! cancelled by Ctrl+C.
//!
//! The read-only/inspection and session-maintenance subcommands (`sessions`,
//! `export`, `import`, `review`, `mcp list`, `agents list`, `commands list`,
//! `doctor`, `models`, `undo`, `redo`) never start an agent turn and do not
//! need a provider API key. They exit `0` on success and `1` on a clean error written
//! to stderr; malformed CLI arguments are Clap's exit code `2`. `undo`/`redo`
//! use the durable CLI history in [`history`] (hidden-Git redo points stored in
//! a small per-workspace sidecar; the T58 in-memory history remains TUI/desktop
//! only). `export`/`import` use the T20/T58 `SessionExport` wire format in
//! [`transfer`]; `sessions --search` uses the T24 rules in [`search`].
//!
//! # Environment
//!
//! All state is resolved through [`opencode_integrations::config::ConfigPaths`]
//! (`XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME` on Unix;
//! `APPDATA`/`LOCALAPPDATA`/`USERPROFILE` on Windows). Setting
//! `OPENCODE_RS_MODELS` to a `models.toml` path overrides the bundled model
//! catalog (used by tests to point providers at a loopback mock server).

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use tokio::sync::broadcast;
use tokio::sync::Notify;
use uuid::Uuid;

use opencode_core::agent::TurnOutcome;
use opencode_core::event::{AgentEvent, TurnStopReason};
use opencode_core::mode::AgentMode;
use opencode_core::model::{ModelCatalog, ModelSpec, ProviderSpec};
use opencode_core::normalize_path;
use opencode_core::permission::engine::PermissionMode;
use opencode_core::snapshot::SnapshotError;
use opencode_integrations::config::{
    catalog_for, load_config, ConfigError, ConfigLoader, ConfigPaths, MissingApiKey,
};
use opencode_integrations::mcp::{McpServerOutcome, OAuthError};
use opencode_storage::git_review::review_git_changes;
use opencode_storage::repository::{SessionRecord, SqliteRepository, StorageError};
use opencode_storage::review::{ReviewFileStatus, ReviewSource, SessionReview};
use opencode_storage::snapshots::GitSnapshotManager;

use crate::runtime::{
    self, Runtime, RuntimeError, RuntimeOptions, EXIT_ERROR, EXIT_PERMISSION_DENIED, EXIT_SUCCESS,
};
use crate::tui::{self, TuiError, TuiOptions};

pub mod auth;
pub mod doctor;
pub mod history;
pub mod inventory;
pub mod mcp_auth;
pub mod search;
pub mod secrets;
pub mod transfer;

/// Binary name used by Clap help/version output.
pub const BIN_NAME: &str = "opencode-rs";

/// Top-level Clap command. `command` is `None` for a bare `opencode-rs`
/// invocation, which runs the default [`Command::Tui`].
#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(
    name = BIN_NAME,
    version,
    about = "Local AI coding agent: headless runner and terminal UI",
    long_about = "opencode-rs is a native local AI coding agent.\n\nRun a single prompt with `opencode-rs run \"<prompt>\"`, inspect sessions, review changes, undo/redo snapshots, export or import session JSON, inspect MCP servers, agents and commands, list models or store provider API keys. With no subcommand the interactive TUI is started."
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
    /// List persisted sessions, most recently updated first (or search transcripts).
    Sessions(SessionsArgs),
    /// Undo the latest still-undoable workspace snapshot of a session.
    Undo(UndoArgs),
    /// Redo the most recently undone workspace snapshot of a session.
    Redo(UndoArgs),
    /// Export a persisted session as deterministic T20 JSON (stdout or a file).
    Export(ExportArgs),
    /// Import an exported session JSON file as a new session in this workspace.
    Import(ImportArgs),
    /// Review changed files (session snapshots, uncommitted work or a branch).
    Review(ReviewArgs),
    /// Inspect configured MCP servers or sign in/out with OAuth.
    Mcp(McpArgs),
    /// Inspect built-in and custom agents.
    Agents(AgentsArgs),
    /// Inspect built-in and custom slash commands.
    Commands(CommandsArgs),
    /// Check workspace, config, model/provider, storage and MCP configuration (offline).
    Doctor(DoctorArgs),
    /// List models from the model catalog.
    Models(ModelsArgs),
    /// Manage provider credentials (store, list or remove API keys).
    Auth(AuthArgs),
    /// Manage write-only env secrets injected into shell commands (T107).
    Secrets(SecretsArgs),
}

/// `opencode-rs run "<prompt>" [--continue|-c | --session <uuid>] [--agent <name>] [--model <id>] [--mode <build|plan>] [--yes] [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct RunArgs {
    /// Prompt to send to the agent (a new user message when continuing a session).
    pub prompt: String,
    /// Continue the most recently updated top-level session in this workspace.
    #[arg(short = 'c', long = "continue", conflicts_with = "session")]
    pub continue_session: bool,
    /// Continue a specific persisted session UUID (must belong to this workspace).
    #[arg(long, value_name = "UUID", conflicts_with = "continue_session")]
    pub session: Option<Uuid>,
    /// Model catalog id to use instead of the configured mode model.
    ///
    /// For a continued session, omitting `--model` keeps the model recorded on
    /// the session (falling back to the configured mode model when it is no
    /// longer in the catalog). An explicit `--model` is persisted to the
    /// session for later continuations.
    #[arg(long, value_name = "ID")]
    pub model: Option<String>,
    /// Agent mode: `build` (default for new sessions) or `plan` (read-only).
    ///
    /// For a continued session, omitting `--mode` keeps the session's recorded
    /// mode; an explicit `--mode` switches and persists it for this turn.
    #[arg(long, value_enum)]
    pub mode: Option<CliMode>,
    /// Custom primary agent name from `.opencode/agents/*.md` (`build` = default).
    ///
    /// For a continued session, omitting `--agent` reuses the agent persisted
    /// in the session sidecar (falling back to `build` when it is gone). An
    /// explicit `--agent` is persisted to the sidecar. A custom agent's own
    /// `model` override wins over `--model`, matching desktop semantics.
    #[arg(long, value_name = "NAME")]
    pub agent: Option<String>,
    /// Auto-approve `ask` permission requests (explicit `deny` rules still win).
    #[arg(long)]
    pub yes: bool,
    /// Emit exactly one `AgentEvent` JSON object per line on stdout.
    #[arg(long)]
    pub json: bool,
}

/// `opencode-rs sessions [--json] [--search <query>] [--limit <n>]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct SessionsArgs {
    /// Emit the session list as a JSON array.
    #[arg(long)]
    pub json: bool,
    /// Search session titles and transcripts (case-insensitive, at least 2 characters).
    #[arg(long, value_name = "QUERY")]
    pub search: Option<String>,
    /// Maximum number of sessions shown (search: default 50, max 100; plain list: all by default).
    #[arg(long, value_name = "N")]
    pub limit: Option<u32>,
}

/// `opencode-rs undo|redo [--session <uuid>] [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct UndoArgs {
    /// Session to operate on (undo default: most recently updated session with
    /// a snapshot; redo default: the session undone most recently).
    #[arg(long, value_name = "UUID")]
    pub session: Option<Uuid>,
    /// Emit the undo/redo result as one JSON object.
    #[arg(long)]
    pub json: bool,
}

/// `opencode-rs export [session] [-o <file>] [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ExportArgs {
    /// Session UUID to export (default: the most recently updated session in
    /// the current workspace).
    pub session: Option<Uuid>,
    /// Write the export atomically to this file instead of stdout.
    #[arg(short = 'o', long = "output", value_name = "FILE")]
    pub output: Option<PathBuf>,
    /// With -o, print a JSON result summary instead of a human confirmation
    /// (stdout exports are always the export JSON itself).
    #[arg(long)]
    pub json: bool,
}

/// `opencode-rs import <file> [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ImportArgs {
    /// Path to a `.json` session export (relative to the current directory or absolute).
    pub file: PathBuf,
    /// Emit the imported session metadata as one JSON object.
    #[arg(long)]
    pub json: bool,
}

/// `opencode-rs review [session] [--source session|uncommitted|branch] [--base <ref>] [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ReviewArgs {
    /// Session UUID to review (session source default: the most recently
    /// updated session with a snapshot in this workspace; for git sources it is
    /// validated and carried into the JSON `session_id`).
    pub session: Option<Uuid>,
    /// What to compare: session snapshots (default), the Git working tree, or
    /// the current branch since a base ref.
    #[arg(long, value_enum, default_value_t = CliReviewSource::Session)]
    pub source: CliReviewSource,
    /// Base ref for `--source branch` (default: auto-detected main branch).
    #[arg(long, value_name = "REF")]
    pub base: Option<String>,
    /// Emit the full SessionReview JSON, including bounded unified diffs.
    #[arg(long)]
    pub json: bool,
}

/// CLI spelling of the T68 review sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliReviewSource {
    /// Earliest session snapshot baseline → current workspace (T30).
    Session,
    /// Git working tree (staged + unstaged + untracked) vs HEAD (T68).
    Uncommitted,
    /// Git working tree vs the merge base of a base ref and HEAD (T68).
    Branch,
}

impl CliReviewSource {
    /// Wire/storage spelling (`session`, `uncommitted`, `branch`).
    pub const fn as_str(self) -> &'static str {
        match self {
            CliReviewSource::Session => "session",
            CliReviewSource::Uncommitted => "uncommitted",
            CliReviewSource::Branch => "branch",
        }
    }

    const fn as_storage_source(self) -> ReviewSource {
        match self {
            CliReviewSource::Session => ReviewSource::Session,
            CliReviewSource::Uncommitted => ReviewSource::Uncommitted,
            CliReviewSource::Branch => ReviewSource::Branch,
        }
    }
}

/// `opencode-rs mcp <command>`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct McpArgs {
    /// MCP action to perform.
    #[command(subcommand)]
    pub command: McpCommand,
}

/// `opencode-rs mcp auth <server> [--no-browser] [--timeout <seconds>]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct McpAuthArgs {
    /// Configured Streamable HTTP MCP server name (from the global config).
    pub server: String,
    /// Print the authorization URL and wait instead of opening the system browser.
    #[arg(long)]
    pub no_browser: bool,
    /// Seconds to wait for the browser callback before timing out (default 300).
    #[arg(long, value_name = "SECONDS", default_value_t = 300)]
    pub timeout: u64,
}

/// `opencode-rs mcp logout <server>`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct McpLogoutArgs {
    /// Configured MCP server name to sign out of.
    pub server: String,
}

/// `opencode-rs mcp <command>`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum McpCommand {
    /// List configured MCP servers, connecting enabled ones for live counts.
    List(ListArgs),
    /// Sign in to a remote HTTP MCP server with OAuth 2.1 (authorization code + PKCE).
    Auth(McpAuthArgs),
    /// Sign out of an MCP server: best-effort token revocation, then delete local tokens.
    Logout(McpLogoutArgs),
}

/// `opencode-rs agents <command>`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct AgentsArgs {
    /// Agent action to perform.
    #[command(subcommand)]
    pub command: AgentsCommand,
}

/// `opencode-rs agents list [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum AgentsCommand {
    /// List the built-in agents and custom `.opencode/agents/*.md` definitions.
    List(ListArgs),
}

/// `opencode-rs commands <command>`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct CommandsArgs {
    /// Command action to perform.
    #[command(subcommand)]
    pub command: CommandsCommand,
}

/// `opencode-rs commands list [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum CommandsCommand {
    /// List built-in slash commands and custom `.opencode/commands/*.md` files.
    List(ListArgs),
}

/// Shared `--json` flag for the `list` subcommands.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ListArgs {
    /// Emit the listing as JSON.
    #[arg(long)]
    pub json: bool,
}

/// `opencode-rs doctor [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct DoctorArgs {
    /// Emit the full doctor report as JSON (never includes secrets).
    #[arg(long)]
    pub json: bool,
}

/// `opencode-rs models [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ModelsArgs {
    /// Emit the catalog as JSON.
    #[arg(long)]
    pub json: bool,
}

/// `opencode-rs auth <command>`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct AuthArgs {
    /// Auth action to perform.
    #[command(subcommand)]
    pub command: AuthCommand,
}

/// `opencode-rs auth <set|list|remove>`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum AuthCommand {
    /// Store a provider API key in `auth.toml` (read from stdin, never echoed).
    Set {
        /// Provider id from the model catalog (for example `anthropic`).
        provider: String,
    },
    /// List catalog providers and key presence/source (never prints key values).
    List(ListArgs),
    /// Remove a stored provider API key from `auth.toml` (environment keys are untouched).
    Remove {
        /// Provider id from the model catalog (for example `anthropic`).
        provider: String,
    },
}

/// `opencode-rs secrets <command>` (T107): manage the write-only env-secret
/// store shared with the desktop Settings → Secrets page and the TUI/CLI
/// runtime. Values are read from stdin (prompted with echo disabled on a
/// terminal), stored in the `0600` secrets file and never printed or listed.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct SecretsArgs {
    /// Secrets action to perform.
    #[command(subcommand)]
    pub command: SecretsCommand,
}

/// `opencode-rs secrets <set|list|remove>`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum SecretsCommand {
    /// Store or rotate one env secret (value read from stdin; one trailing newline stripped; never echoed when typed on a terminal).
    Set {
        /// Environment variable name (`[A-Z][A-Z0-9_]{0,63}`, e.g. `DEPLOY_TOKEN`).
        name: String,
        /// Store in the global scope (every workspace) instead of this project.
        #[arg(long)]
        global: bool,
        /// Project workspace root for the project scope (default: the current directory).
        #[arg(long, value_name = "PATH")]
        workspace: Option<PathBuf>,
    },
    /// List secret metadata (name, scope, updated) — never values.
    List(ListArgs),
    /// Remove one secret from the project (default) or global scope.
    Remove {
        /// Environment variable name to remove.
        name: String,
        /// Remove from the global scope instead of this project.
        #[arg(long)]
        global: bool,
        /// Project workspace root for the project scope (default: the current directory).
        #[arg(long, value_name = "PATH")]
        workspace: Option<PathBuf>,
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
    /// Durable CLI undo/redo history failure.
    #[error(transparent)]
    History(#[from] history::HistoryError),
    /// Session export/import failure.
    #[error(transparent)]
    Transfer(#[from] transfer::TransferError),
    /// JSON serialization failure.
    #[error("failed to serialize output: {0}")]
    Json(#[from] serde_json::Error),
    /// MCP OAuth sign-in/token store failure (`mcp auth` / `mcp logout`).
    #[error(transparent)]
    OAuth(#[from] OAuthError),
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
        Command::Redo(args) => redo_command(args).await,
        Command::Export(args) => export_command(args).await,
        Command::Import(args) => import_command(args).await,
        Command::Review(args) => review_command(args).await,
        Command::Mcp(args) => mcp_command(args).await,
        Command::Agents(args) => agents_command(args).await,
        Command::Commands(args) => commands_command(args).await,
        Command::Doctor(args) => doctor_command(args).await,
        Command::Models(args) => models_command(args).await,
        Command::Auth(args) => auth_command(args).await,
        Command::Secrets(args) => secrets::secrets_command(args).await,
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
    let workspace_key = normalize_path(&workspace_root);
    let paths = runtime::config_paths(&workspace_root)?;
    let repository = SqliteRepository::open(runtime::database_path(&paths))?;

    // Resolve the session to continue before building the runtime so an
    // unknown id, a cross-workspace session or "nothing to continue" fails
    // fast without starting MCP servers or touching the database.
    let existing = resolve_continued_session(&repository, &workspace_key, &args)?;

    let permission_mode = if args.yes {
        PermissionMode::AutoApprove
    } else {
        PermissionMode::NonInteractive
    };
    // T93: a new session defaults to Build; a continued session keeps its
    // recorded mode unless `--mode` is given explicitly.
    let mode = match (existing.as_ref(), args.mode) {
        (Some(session), None) => session.mode,
        (_, Some(mode)) => mode.as_agent_mode(),
        (None, None) => AgentMode::Build,
    };
    let options = RuntimeOptions::new(workspace_root)
        .with_mode(mode)
        .with_permission_mode(permission_mode)
        .with_paths(paths)
        .with_repository(repository);
    let (runtime, model_note) = build_run_runtime(options, &args, existing.as_ref()).await?;

    let result = run_with_runtime(&runtime, &args, existing, mode, model_note).await;
    // T81: a one-shot `run` exits after its turn; stop any background shell the
    // turn left running so no process group outlives the CLI invocation.
    runtime.shutdown_background_shells().await;
    runtime.shutdown().await;
    result
}

/// Resolve `--session` / `--continue` against the workspace's persisted
/// top-level sessions. `None` means a new session.
fn resolve_continued_session(
    repository: &SqliteRepository,
    workspace_key: &str,
    args: &RunArgs,
) -> Result<Option<SessionRecord>, CliError> {
    if let Some(id) = args.session {
        let Some(session) = repository.get_session(id)? else {
            return Err(RuntimeError::SessionNotFound(id).into());
        };
        if session.workspace_path != workspace_key {
            return Err(CliError::Message(format!(
                "session `{id}` belongs to a different workspace (`{}`); the current workspace is `{workspace_key}`",
                session.workspace_path
            )));
        }
        return Ok(Some(session));
    }
    if args.continue_session {
        // Child sessions created by the `subagent` tool are internal: `--continue`
        // picks the most recently updated *top-level* session of this workspace.
        let sessions = repository.list_sessions_for_workspace(workspace_key, None)?;
        return match sessions
            .into_iter()
            .find(|session| session.parent_id.is_none())
        {
            Some(session) => Ok(Some(session)),
            None => Err(CliError::Message(format!(
                "no sessions to continue in this workspace (`{workspace_key}`); run `opencode-rs run \"<prompt>\"` to start a new session"
            ))),
        };
    }
    Ok(None)
}

/// Build the runtime for a `run`: an explicit `--model` wins; for a continued
/// session the recorded model is preferred and an unknown/removed model falls
/// back (with a warning) to the configured mode model, like the desktop.
async fn build_run_runtime(
    options: RuntimeOptions,
    args: &RunArgs,
    existing: Option<&SessionRecord>,
) -> Result<(Runtime, Option<String>), CliError> {
    if let Some(model) = &args.model {
        return Ok((
            Runtime::build(options.with_model(model.clone())).await?,
            None,
        ));
    }
    let Some(session) = existing else {
        return Ok((Runtime::build(options).await?, None));
    };
    match Runtime::build(options.clone().with_model(session.model_id.clone())).await {
        Ok(runtime) => Ok((runtime, None)),
        Err(RuntimeError::Config(
            ConfigError::UnknownModel { .. } | ConfigError::UnknownProvider { .. },
        )) => {
            let note = format!(
                "session `{}` was recorded with model `{}`, which is no longer in the model catalog; using the configured mode model instead",
                session.id, session.model_id
            );
            Ok((Runtime::build(options).await?, Some(note)))
        }
        Err(error) => Err(error.into()),
    }
}

/// Validate an explicit `--agent` value against the runtime's loaded custom
/// primary agents. `Ok(None)` selects the default Build agent.
fn resolve_requested_agent(runtime: &Runtime, requested: &str) -> Result<Option<String>, CliError> {
    let requested = requested.trim();
    if requested.is_empty() {
        return Err(CliError::Message(
            "agent name must not be empty (use `--agent build` for the default agent)".to_owned(),
        ));
    }
    if requested == "build" {
        return Ok(None);
    }
    if runtime.custom_primary_agent(requested).is_some() {
        return Ok(Some(requested.to_owned()));
    }
    let mut available = vec!["build".to_owned()];
    available.extend(
        runtime
            .primary_agents()
            .iter()
            .map(|custom| custom.definition.name.clone()),
    );
    let available = available.join(", ");
    if runtime
        .custom_agents
        .iter()
        .any(|custom| custom.definition.name == requested)
    {
        return Err(CliError::Message(format!(
            "agent `{requested}` is a subagent and cannot be selected as the main agent (available primary agents: {available})"
        )));
    }
    Err(CliError::Message(format!(
        "unknown agent `{requested}`: not a loaded custom primary agent (available primary agents: {available})"
    )))
}

/// Apply `--agent` / model / mode handling for the run, print non-fatal
/// warnings, then drive one turn through [`execute_run`].
async fn run_with_runtime(
    runtime: &Runtime,
    args: &RunArgs,
    existing: Option<SessionRecord>,
    mode: AgentMode,
    model_note: Option<String>,
) -> Result<i32, CliError> {
    for outcome in &runtime.mcp_outcomes {
        if let McpServerOutcome::Failed { name, error } = outcome {
            eprintln!("warning: MCP server `{name}` was skipped: {error}");
        }
    }
    if let Some(note) = &model_note {
        eprintln!("warning: {note}");
    }

    // Validate `--agent` before any session mutation: an invalid name must
    // never clear or rewrite the persisted sidecar.
    let explicit_agent: Option<Option<String>> = match args.agent.as_deref() {
        Some(requested) => Some(resolve_requested_agent(runtime, requested)?),
        None => None,
    };

    let (existing, agent) = match existing {
        Some(mut session) => {
            // --- agent selection: explicit wins, otherwise reuse the sidecar ---
            let agent = match &explicit_agent {
                Some(selected) => {
                    runtime
                        .repository
                        .set_session_agent(session.id, selected.as_deref())?;
                    selected.clone()
                }
                None => match runtime.repository.get_session_agent(session.id)? {
                    Some(stored) if runtime.custom_primary_agent(&stored).is_some() => Some(stored),
                    Some(stale) => {
                        eprintln!(
                            "warning: session `{}` was using agent `{stale}`, which is no longer loaded; continuing with the build agent",
                            session.id
                        );
                        if let Err(error) = runtime.repository.set_session_agent(session.id, None) {
                            tracing::warn!(%error, "failed to clear the stale session agent");
                        }
                        None
                    }
                    None => None,
                },
            };
            // --- model / mode overrides are persisted on the session row ---
            if session.model_id != runtime.model.id {
                session = runtime
                    .repository
                    .update_session_model(session.id, runtime.model.id.clone())?;
            }
            if session.mode != mode {
                session = runtime.repository.update_session_mode(session.id, mode)?;
            }
            (Some(session), agent)
        }
        None => (None, explicit_agent.flatten()),
    };
    if let (Some(explicit_model), Some(agent_name)) = (args.model.as_deref(), agent.as_deref()) {
        if let Some(custom) = runtime.custom_primary_agent(agent_name) {
            if custom
                .definition
                .model
                .as_deref()
                .is_some_and(|configured| configured != explicit_model)
                && custom.model.id != runtime.model.id
            {
                eprintln!(
                    "warning: agent `{agent_name}` defines model `{}`; it takes precedence over --model `{explicit_model}` for this turn",
                    custom.model.id
                );
            }
        }
    }
    execute_run(runtime, existing, agent, &args.prompt, args.json, args.yes).await
}

/// Run one turn, render its events, and return the exit code.
///
/// `existing` is `Some` for a continued session (`--continue` / `--session`):
/// its persisted history is loaded by the runner, the title is left alone, and
/// the session's `updated_at` is touched after the attempt. `agent` is the
/// custom primary agent selected for this session (`None` = Build).
async fn execute_run(
    runtime: &Runtime,
    existing: Option<SessionRecord>,
    agent: Option<String>,
    prompt: &str,
    json: bool,
    auto_approve: bool,
) -> Result<i32, CliError> {
    let mut receiver = runtime.events.subscribe();
    let resumed = existing.is_some();
    let session = match existing {
        Some(session) => {
            if json {
                // Re-announce the continued session as the first NDJSON event so
                // machine consumers see the session id/metadata they are resuming.
                // No new session row is created.
                runtime.announce_session(&session);
            }
            session
        }
        None => {
            let session = runtime.create_session()?;
            if let Some(agent) = &agent {
                if let Err(error) = runtime
                    .repository
                    .set_session_agent(session.id, Some(agent))
                {
                    // Never leave an empty orphan session behind when the
                    // sidecar write fails.
                    let _ = runtime.repository.delete_session(session.id);
                    return Err(error.into());
                }
            }
            session
        }
    };
    let effective_mode = session.mode;
    if resumed {
        eprintln!(
            "Continuing session {} ({}, {}, agent {})",
            session.id,
            effective_mode,
            session.model_id,
            agent.as_deref().unwrap_or("build")
        );
    }
    let runner = runtime.runner_for_agent(&session, agent.as_deref());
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

    // T93: touch `sessions.updated_at` after every attempted turn so a later
    // `run --continue` picks the conversation that was most recently active
    // (both fresh and continued runs go through this path). `update_session_mode`
    // with the effective mode preserves the mode and bumps `updated_at`.
    if let Err(error) = runtime
        .repository
        .update_session_mode(session.id, effective_mode)
    {
        tracing::warn!(%error, session = %session.id, "failed to touch the session updated_at");
    }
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

    if let Some(query) = args.search.as_deref() {
        let normalized = search::normalize_query(query);
        let hits = search::search_sessions(&repository, &sessions, query, args.limit)
            .map_err(CliError::Message)?;
        if args.json {
            println!("{}", serde_json::to_string(&hits)?);
            return Ok(EXIT_SUCCESS);
        }
        if normalized.chars().count() < search::SEARCH_MIN_QUERY_CHARS {
            println!("Search needs at least 2 characters.");
            return Ok(EXIT_SUCCESS);
        }
        if hits.is_empty() {
            println!("No sessions matched `{normalized}`.");
            return Ok(EXIT_SUCCESS);
        }
        print!("{}", format_search_hits(&hits));
        io::stdout().flush()?;
        return Ok(EXIT_SUCCESS);
    }

    let had_sessions = !sessions.is_empty();
    let sessions: Vec<SessionRecord> = match args.limit {
        Some(limit) => sessions
            .into_iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .collect(),
        None => sessions,
    };
    if args.json {
        println!("{}", serde_json::to_string(&sessions)?);
        return Ok(EXIT_SUCCESS);
    }
    if sessions.is_empty() {
        if had_sessions {
            println!(
                "No sessions shown (--limit {}).",
                args.limit.unwrap_or_default()
            );
        } else {
            println!("No sessions yet. Run `opencode-rs run \"<prompt>\"` to create one.");
        }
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

/// Human-readable search result blocks: one header line, a metadata line and
/// up to two indented snippets per hit.
fn format_search_hits(hits: &[search::SessionSearchHit]) -> String {
    let mut output = String::new();
    for (index, hit) in hits.iter().enumerate() {
        if index > 0 {
            output.push('\n');
        }
        let title = if hit.session.title.trim().is_empty() {
            "(untitled)".to_owned()
        } else {
            hit.session.title.clone()
        };
        output.push_str(&format!("{}  {}\n", short_id(hit.session.id), title));
        output.push_str(&format!(
            "  {} · {} · {} match{} ({} title, {} message, {} tool) · {}\n",
            hit.session.mode.as_str(),
            format_utc_millis(hit.session.updated_at),
            hit.match_count,
            if hit.match_count == 1 { "" } else { "es" },
            hit.title_matches,
            hit.message_matches,
            hit.tool_matches,
            hit.session.workspace_path,
        ));
        for snippet in &hit.snippets {
            output.push_str(&format!(
                "  [{}] {}\n",
                snippet.source.as_str(),
                snippet.text
            ));
        }
    }
    output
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
// `undo` / `redo`
// ---------------------------------------------------------------------------

/// JSON result shared by `undo --json` and `redo --json`.
#[derive(Debug, Serialize)]
struct HistoryJson<'a> {
    action: &'a str,
    session_id: Uuid,
    snapshot_id: Uuid,
    restored_files: &'a [String],
    undo_available: usize,
    redo_available: usize,
}

async fn undo_command(args: UndoArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let outcome = history::undo(&workspace_root, args.session).await?;
    print_history_outcome("undo", "Restored", &outcome, args.json)?;
    Ok(EXIT_SUCCESS)
}

async fn redo_command(args: UndoArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let outcome = history::redo(&workspace_root, args.session).await?;
    print_history_outcome("redo", "Redid", &outcome, args.json)?;
    Ok(EXIT_SUCCESS)
}

fn print_history_outcome(
    action: &str,
    human_verb: &str,
    outcome: &history::HistoryOutcome,
    json: bool,
) -> Result<(), CliError> {
    if json {
        let payload = HistoryJson {
            action,
            session_id: outcome.session_id,
            snapshot_id: outcome.snapshot_id,
            restored_files: &outcome.restored_files,
            undo_available: outcome.undo_available,
            redo_available: outcome.redo_available,
        };
        println!("{}", serde_json::to_string(&payload)?);
        return Ok(());
    }
    println!(
        "{human_verb} snapshot {} for session {}:",
        short_id(outcome.snapshot_id),
        short_id(outcome.session_id)
    );
    if outcome.restored_files.is_empty() {
        println!("  (the snapshot recorded no files)");
    } else {
        for file in &outcome.restored_files {
            println!("  {file}");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// `models`
// ---------------------------------------------------------------------------

async fn models_command(args: ModelsArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    let catalog = catalog_for(&paths)?;
    let config = load_config(&paths)?;
    let default_model = config.model_id_for_mode(AgentMode::Build);
    if args.json {
        let payload = ModelsJson {
            default_model,
            models: catalog
                .models
                .iter()
                .map(|model| ModelJson {
                    is_default: default_model == Some(model.id.as_str()),
                    model,
                })
                .collect(),
            providers: &catalog.providers,
        };
        println!("{}", serde_json::to_string(&payload)?);
        return Ok(EXIT_SUCCESS);
    }
    print!("{}", format_models_table(&catalog, default_model));
    io::stdout().flush()?;
    Ok(EXIT_SUCCESS)
}

/// `models --json` payload: the resolved default model id, every catalog model
/// (with cost/capability fields and an `is_default` flag) and the provider
/// definitions (ids, kinds, base URLs and API-key environment variable names —
/// never key values).
#[derive(Debug, Serialize)]
struct ModelsJson<'a> {
    default_model: Option<&'a str>,
    models: Vec<ModelJson<'a>>,
    providers: &'a [ProviderSpec],
}

/// One catalog model in `models --json`; the model fields are flattened so
/// each entry has the same keys as the catalog (`id`, `provider`,
/// `context_window`, `max_output`, `supports_thinking`, `supports_caching`,
/// `input_cost_per_mtok`, `output_cost_per_mtok`) plus `is_default`.
#[derive(Debug, Serialize)]
struct ModelJson<'a> {
    #[serde(flatten)]
    model: &'a ModelSpec,
    is_default: bool,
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
// `export`
// ---------------------------------------------------------------------------

/// JSON result of `export -o <file> --json`.
#[derive(Debug, Serialize)]
struct ExportJson<'a> {
    session_id: Uuid,
    title: &'a str,
    path: String,
    messages: usize,
    bytes: usize,
}

async fn export_command(args: ExportArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let workspace_key = opencode_core::normalize_path(&workspace_root);
    let paths = runtime::config_paths(&workspace_root)?;
    let repository = SqliteRepository::open(runtime::database_path(&paths))?;
    let session = match args.session {
        Some(id) => repository
            .get_session(id)?
            .ok_or_else(|| CliError::Message(format!("session `{id}` was not found")))?,
        None => {
            let mut chosen = None;
            for candidate in repository.list_sessions()? {
                if candidate.workspace_path == workspace_key {
                    chosen = Some(candidate);
                    break;
                }
            }
            chosen.ok_or_else(|| {
                CliError::Message(
                    "no sessions in this workspace to export: pass a session id or run a turn first"
                        .to_owned(),
                )
            })?
        }
    };
    let payload = transfer::export_session_json(&repository, &session)?;
    match &args.output {
        None => {
            // stdout exports are always the T20 JSON payload, with or without --json.
            print!("{payload}");
            io::stdout().flush()?;
        }
        Some(path) => {
            transfer::write_export_atomic(path, &payload)?;
            let message_count = repository.load_messages(session.id)?.len();
            if args.json {
                let summary = ExportJson {
                    session_id: session.id,
                    title: &session.title,
                    path: path.display().to_string(),
                    messages: message_count,
                    bytes: payload.len(),
                };
                println!("{}", serde_json::to_string(&summary)?);
            } else {
                let title = if session.title.trim().is_empty() {
                    "(untitled)"
                } else {
                    session.title.trim()
                };
                println!(
                    "Exported session {} \"{title}\" ({message_count} messages) to {}",
                    session.id,
                    path.display()
                );
            }
        }
    }
    Ok(EXIT_SUCCESS)
}

// ---------------------------------------------------------------------------
// `import`
// ---------------------------------------------------------------------------

/// JSON result of `import --json`.
#[derive(Debug, Serialize)]
struct ImportJson<'a> {
    session_id: Uuid,
    title: &'a str,
    mode: &'a str,
    model_id: &'a str,
    workspace_path: &'a str,
    messages: usize,
    parts: usize,
}

async fn import_command(args: ImportArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let workspace_key = opencode_core::normalize_path(&workspace_root);
    // Validate the file before opening SQLite or loading any other state, so a
    // bad import is a pure read error and never leaves a database row behind.
    let json = transfer::read_import_file(&args.file)?;
    let parsed = transfer::parse_session_import(&json)?;
    let paths = runtime::config_paths(&workspace_root)?;
    let loaded = ConfigLoader::new(paths).load()?;
    let repository = SqliteRepository::open(runtime::database_path(&loaded.paths))?;
    let result = transfer::import_into_workspace(&repository, &workspace_key, &loaded, parsed)?;
    if args.json {
        let payload = ImportJson {
            session_id: result.session.id,
            title: &result.session.title,
            mode: result.session.mode.as_str(),
            model_id: &result.session.model_id,
            workspace_path: &result.session.workspace_path,
            messages: result.message_count,
            parts: result.part_count,
        };
        println!("{}", serde_json::to_string(&payload)?);
    } else {
        println!("Imported session {}", result.session.id);
        println!("  title: {}", result.session.title);
        println!(
            "  messages: {} ({} parts)",
            result.message_count, result.part_count
        );
        println!(
            "  mode: {} · model: {}",
            result.session.mode.as_str(),
            result.session.model_id
        );
    }
    Ok(EXIT_SUCCESS)
}

// ---------------------------------------------------------------------------
// `review`
// ---------------------------------------------------------------------------

async fn review_command(args: ReviewArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let workspace_key = opencode_core::normalize_path(&workspace_root);
    let paths = runtime::config_paths(&workspace_root)?;
    let db_path = runtime::database_path(&paths);

    if args.base.is_some() && args.source != CliReviewSource::Branch {
        return Err(CliError::Message(
            "`--base` can only be used with `--source branch`".to_owned(),
        ));
    }
    if args
        .base
        .as_deref()
        .is_some_and(|base| base.trim().is_empty())
    {
        return Err(CliError::Message("`--base` must not be empty".to_owned()));
    }

    let repository = SqliteRepository::open(&db_path)?;
    let explicit = match args.session {
        Some(id) => {
            let session = repository
                .get_session(id)?
                .ok_or_else(|| CliError::Message(format!("session `{id}` was not found")))?;
            if session.workspace_path != workspace_key {
                return Err(CliError::Message(format!(
                    "session `{}` belongs to a different workspace (`{}`)",
                    session.id, session.workspace_path
                )));
            }
            Some(session)
        }
        None => None,
    };

    let review = match args.source {
        CliReviewSource::Session => {
            let session = match explicit {
                Some(session) => session,
                None => {
                    let mut chosen = None;
                    for candidate in repository.list_sessions()? {
                        if candidate.workspace_path == workspace_key
                            && repository.latest_snapshot(candidate.id)?.is_some()
                        {
                            chosen = Some(candidate);
                            break;
                        }
                    }
                    chosen.ok_or_else(|| {
                        CliError::Message(
                            "no session with a snapshot to review in this workspace: pass a session id or run a turn that edits a file"
                                .to_owned(),
                        )
                    })?
                }
            };
            let manager =
                GitSnapshotManager::with_default_state_dir(workspace_root.clone(), db_path.clone())
                    .map_err(|error| {
                        clean_snapshot_error("failed to open the snapshot store", error)
                    })?;
            manager
                .review_session(session.id)
                .await
                .map_err(|error| clean_snapshot_error("failed to review session changes", error))?
        }
        CliReviewSource::Uncommitted | CliReviewSource::Branch => {
            let source = args.source.as_storage_source();
            let session_id = explicit
                .as_ref()
                .map(|session| session.id)
                .unwrap_or_else(Uuid::nil);
            let base = args.base.as_deref().map(str::trim).map(str::to_owned);
            let root = workspace_root.clone();
            let joined = tokio::task::spawn_blocking(move || {
                review_git_changes(&root, session_id, source, base.as_deref())
            })
            .await
            .map_err(|error| CliError::Message(format!("failed to review changes: {error}")))?;
            joined.map_err(|error| clean_snapshot_error("failed to review changes", error))?
        }
    };

    if args.json {
        println!("{}", serde_json::to_string(&review)?);
    } else {
        print!("{}", format_review(&review, args.source, args.session));
        io::stdout().flush()?;
    }
    Ok(EXIT_SUCCESS)
}

/// Map a snapshot/git review error to a clean CLI error: `Other` messages
/// (for example "Not a git repository.") are already user-facing, everything
/// else gets the operation context.
fn clean_snapshot_error(context: &str, error: SnapshotError) -> CliError {
    match error {
        SnapshotError::Other(message) => CliError::Message(message),
        other => CliError::Message(format!("{context}: {other}")),
    }
}

/// Human-readable review summary: source/baseline header, changed-file table
/// with status and +/- line counts, flags, totals and truncation notice.
/// Unified diffs are only emitted by `--json`.
fn format_review(
    review: &SessionReview,
    source: CliReviewSource,
    explicit_session: Option<Uuid>,
) -> String {
    let mut output = String::new();
    match source {
        CliReviewSource::Session => {
            output.push_str(&format!(
                "Review source: session {}\n",
                short_id(review.session_id)
            ));
            match &review.baseline {
                Some(baseline) => output.push_str(&format!(
                    "Baseline: snapshot {} ({} snapshot{})\n",
                    short_id(baseline.snapshot_id),
                    baseline.snapshots,
                    if baseline.snapshots == 1 { "" } else { "s" }
                )),
                None => {
                    output.push_str("Baseline: none (no snapshots are recorded for this session)\n")
                }
            }
        }
        CliReviewSource::Uncommitted | CliReviewSource::Branch => {
            let default_label = match source {
                CliReviewSource::Uncommitted => "Working tree",
                CliReviewSource::Branch => "vs base",
                CliReviewSource::Session => "Session",
            };
            let label = review
                .label
                .clone()
                .unwrap_or_else(|| default_label.to_owned());
            let branch = match review.current_branch.as_deref() {
                Some(branch) => format!("branch {branch}"),
                None => "detached HEAD".to_owned(),
            };
            let mut fields = vec![source.as_str().to_owned(), label, branch];
            if let Some(base) = &review.base {
                fields.push(format!("base {base}"));
            }
            if let Some(session) = explicit_session {
                fields.push(format!("session {}", short_id(session)));
            }
            output.push_str(&format!("Review source: {}\n", fields.join(" · ")));
        }
    }
    output.push('\n');

    if review.files.is_empty() {
        output.push_str("No changes.\n");
    } else {
        let headers = ["STATUS", "ADDED", "DELETED", "PATH", "FLAGS"];
        let rows: Vec<Vec<String>> = review
            .files
            .iter()
            .map(|file| {
                let status = match file.status {
                    ReviewFileStatus::Added => "added",
                    ReviewFileStatus::Modified => "modified",
                    ReviewFileStatus::Deleted => "deleted",
                    ReviewFileStatus::Renamed => "renamed",
                };
                let path = match &file.old_path {
                    Some(old) => format!("{old} -> {}", file.path),
                    None => file.path.clone(),
                };
                let mut flags: Vec<&str> = Vec::new();
                if file.binary {
                    flags.push("binary");
                }
                if file.truncated {
                    flags.push("truncated");
                }
                vec![
                    status.to_owned(),
                    format!("+{}", file.additions),
                    format!("-{}", file.deletions),
                    path,
                    if flags.is_empty() {
                        "-".to_owned()
                    } else {
                        flags.join(", ")
                    },
                ]
            })
            .collect();
        output.push_str(&render_table(&headers, &rows));
    }
    output.push_str(&format!(
        "\nTotals: {} file{}, +{} -{}\n",
        review.totals.files,
        if review.totals.files == 1 { "" } else { "s" },
        review.totals.additions,
        review.totals.deletions
    ));
    if review.totals.truncated {
        output.push_str(
            "Truncated: yes — the review hit its bounds (at most 200 files, 64 KiB per diff, 512 KiB total).\n",
        );
    }
    if !review.files.is_empty() {
        output.push_str(
            "Unified diffs are omitted here; use `--json` for the bounded per-file patches.\n",
        );
    }
    output
}

// ---------------------------------------------------------------------------
// `mcp list`, `agents list`, `commands list`
// ---------------------------------------------------------------------------

async fn mcp_command(args: McpArgs) -> Result<i32, CliError> {
    match args.command {
        McpCommand::List(list) => mcp_list_command(list).await,
        McpCommand::Auth(auth) => mcp_auth::auth_command(auth).await,
        McpCommand::Logout(logout) => mcp_auth::logout_command(logout).await,
    }
}

async fn mcp_list_command(args: ListArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    let list = inventory::mcp_list(&paths).await?;
    if args.json {
        println!("{}", serde_json::to_string(&list)?);
        return Ok(EXIT_SUCCESS);
    }
    if list.servers.is_empty() {
        println!(
            "No MCP servers configured in the global config ({}).",
            paths.global_config.display()
        );
        return Ok(EXIT_SUCCESS);
    }
    let headers = [
        "NAME",
        "TRANSPORT",
        "ENABLED",
        "CONNECTED",
        "STATUS",
        "AUTH",
        "TOOLS",
        "PROMPTS",
        "RESOURCES",
        "TEMPLATES",
    ];
    let rows: Vec<Vec<String>> = list
        .servers
        .iter()
        .map(|server| {
            vec![
                server.name.clone(),
                server.transport.clone(),
                yes_no(server.enabled).to_owned(),
                yes_no(server.connected).to_owned(),
                server.status.clone(),
                server.auth.state.clone(),
                server.tools.to_string(),
                server.prompts.to_string(),
                server.resources.to_string(),
                server.resource_templates.to_string(),
            ]
        })
        .collect();
    print!("{}", render_table(&headers, &rows));
    let errors: Vec<&inventory::McpServerRow> = list
        .servers
        .iter()
        .filter(|server| server.error.is_some())
        .collect();
    if !errors.is_empty() {
        println!("\nErrors:");
        for server in errors {
            if let Some(error) = &server.error {
                println!("  {}: {error}", server.name);
            }
        }
    }
    let auth_notes: Vec<&inventory::McpServerRow> = list
        .servers
        .iter()
        .filter(|server| server.auth.message.is_some())
        .collect();
    if !auth_notes.is_empty() {
        println!("\nAuth notes:");
        for server in auth_notes {
            if let Some(message) = &server.auth.message {
                println!("  {}: {message}", server.name);
            }
        }
    }
    println!(
        "\n`mcp list` connects enabled servers (10s startup timeout each) to report live counts; disabled servers are never spawned. Sign in to a remote HTTP server with `opencode-rs mcp auth <server>` or sign out with `opencode-rs mcp logout <server>`; stored OAuth tokens are refreshed silently."
    );
    io::stdout().flush()?;
    Ok(EXIT_SUCCESS)
}

async fn agents_command(args: AgentsArgs) -> Result<i32, CliError> {
    match args.command {
        AgentsCommand::List(list) => agents_list_command(list).await,
    }
}

async fn agents_list_command(args: ListArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    let loaded = inventory::agents_list(&paths)?;
    if args.json {
        println!("{}", serde_json::to_string(&loaded)?);
        return Ok(EXIT_SUCCESS);
    }
    let headers = ["NAME", "MODE", "SCOPE", "MODEL", "TOOLS", "DESCRIPTION"];
    let rows: Vec<Vec<String>> = loaded
        .agents
        .iter()
        .map(|agent| {
            vec![
                agent.name.clone(),
                agent.mode.clone(),
                agent.scope.clone(),
                agent
                    .model
                    .clone()
                    .unwrap_or_else(|| "automatic".to_owned()),
                agent.tools.clone(),
                if agent.description.trim().is_empty() {
                    "(no description)".to_owned()
                } else {
                    agent.description.clone()
                },
            ]
        })
        .collect();
    print!("{}", render_table(&headers, &rows));
    println!(
        "\nBuilt-ins: `build` (main chat), `explore` and `general` (subagent tool). `automatic` model = the selected chat model; custom agents live in `.opencode/agents/*.md` (project) and the global agents directory."
    );
    io::stdout().flush()?;
    print_notices(&loaded.notices);
    Ok(EXIT_SUCCESS)
}

async fn commands_command(args: CommandsArgs) -> Result<i32, CliError> {
    match args.command {
        CommandsCommand::List(list) => commands_list_command(list).await,
    }
}

async fn commands_list_command(args: ListArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    let loaded = inventory::commands_list(&paths)?;
    if args.json {
        println!("{}", serde_json::to_string(&loaded)?);
        return Ok(EXIT_SUCCESS);
    }
    let headers = ["NAME", "SCOPE", "HINT", "DESCRIPTION"];
    let rows: Vec<Vec<String>> = loaded
        .commands
        .iter()
        .map(|command| {
            let scope = if command.shadowed {
                format!("{} (shadowed)", command.scope)
            } else if command.overrides_global {
                format!("{} (overrides global)", command.scope)
            } else {
                command.scope.clone()
            };
            vec![
                command.name.clone(),
                scope,
                command.hint.clone().unwrap_or_else(|| "-".to_owned()),
                command
                    .description
                    .clone()
                    .filter(|description| !description.trim().is_empty())
                    .unwrap_or_else(|| "(no description)".to_owned()),
            ]
        })
        .collect();
    print!("{}", render_table(&headers, &rows));
    println!(
        "\nBuilt-ins are TUI slash commands. Custom commands are `.opencode/commands/*.md` files (project overrides global); use `--json` for hints and prompt templates."
    );
    io::stdout().flush()?;
    print_notices(&loaded.notices);
    Ok(EXIT_SUCCESS)
}

fn print_notices(notices: &[String]) {
    for notice in notices {
        eprintln!("warning: {notice}");
    }
}

// ---------------------------------------------------------------------------
// `doctor`
// ---------------------------------------------------------------------------

async fn doctor_command(args: DoctorArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    let report = doctor::build_report(&workspace_root, &paths);
    if args.json {
        println!("{}", serde_json::to_string(&report)?);
    } else {
        print!("{}", doctor::format_report(&report));
        io::stdout().flush()?;
    }
    Ok(if report.ok { EXIT_SUCCESS } else { EXIT_ERROR })
}

// ---------------------------------------------------------------------------
// `auth set`
// ---------------------------------------------------------------------------

async fn auth_command(args: AuthArgs) -> Result<i32, CliError> {
    match args.command {
        AuthCommand::Set { provider } => auth_set(&provider).await,
        AuthCommand::List(list) => auth::list_command(list).await,
        AuthCommand::Remove { provider } => auth::remove_command(&provider).await,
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
pub(crate) fn read_secret_line() -> io::Result<String> {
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
